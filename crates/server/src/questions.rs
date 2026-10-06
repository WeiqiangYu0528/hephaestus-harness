//! `ask_user` on a threaded turn: the [`UserOperations`] a turn thread holds ([`ThreadedUser`]),
//! the dispatch thread's registry of questions still waiting for a human ([`Questions`]), and the
//! one function that checks an answer against the questions it answers ([`validate_answers`]).
//!
//! **The rendezvous is `StoreOp`'s.** A turn thread cannot reach a connection (only dispatch
//! can), so [`ThreadedUser::ask`] sends [`Inbound::Ask`] down the SAME channel every reader thread
//! and every `StoreOp` uses, carrying a fresh, single-purpose reply channel built for this one
//! call (`crate::turnsink`'s module doc explains why per-call and not per-turn), and blocks on it.
//! Dispatch records the question in [`Questions`], broadcasts `question/request` to the session's
//! subscribers — the connections an `approval/request` for that session would reach — and
//! answers on the reply channel when a `question/respond`, an interrupt, a disconnect or the end
//! of the turn settles it. **The dispatch thread never blocks on a question**: it records and
//! returns, and the only thread that waits is the turn thread that asked.
//!
//! **Why the reply carries the id first.** A wait that runs out has to tell dispatch to drop the
//! entry and dismiss the dialogs ([`Inbound::AskTimedOut`]), and only dispatch mints the id, so
//! its first word on the reply channel is [`AskReply::Asked`]. The turn thread waits for that
//! word without a deadline — the `TurnSink::send` ruling: a dispatch thread that is merely slow
//! (a `turn/compact` provider round trip can hold it for a whole model call) is not a reason to
//! abandon a question it has not yet been able to record — and starts the human's clock when it
//! arrives.
//!
//! Peers: codex's `request_user_input` parks the turn on `session.request_user_input(..)` and
//! answers `"was cancelled before receiving a response"` when the channel closes; opencode's
//! `question` tool parks on `question.ask(..)` and rejects when the human dismisses. Neither has
//! a timeout (a person who steps away comes back to the question), and this one does only because
//! an approval does: [`QUESTION_TIMEOUT`].

use std::collections::BTreeMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

use hephaestus_core::{Answer, AskOutcome, Question, UserOperations};
use hephaestus_events::SessionId;
use hephaestus_protocol::{QuestionAnswer, QuestionId, QuestionOption, QuestionPrompt};

use crate::controls::{APPROVAL_TIMEOUT, Inbound};
use crate::subscriptions::ConnectionId;

/// How long [`ThreadedUser::ask`] waits for a human before it gives up as
/// [`AskOutcome::TimedOut`].
///
/// PROVENANCE: [`APPROVAL_TIMEOUT`] — the very same 30 minutes, which is itself openclaw's
/// default exec-approval timeout (reports/openclaw.md §3, exec-approvals). A question is the same
/// kind of wait for the same person, who may step away mid-session and come back, so the two
/// share one number rather than carry two that could drift. Overridable ONLY as a test seam
/// ([`crate::dispatch::Server::set_question_timeout`]) — the timeout test must not sleep 30
/// minutes — and no production construction touches it.
pub const QUESTION_TIMEOUT: Duration = APPROVAL_TIMEOUT;

/// What dispatch tells a turn thread that asked a question, on the reply channel that rode with
/// its [`Inbound::Ask`]. A turn thread reads at most one [`AskReply::Asked`], then exactly one
/// [`AskReply::Outcome`] — or, when dispatch answers at once, just the outcome.
#[derive(Debug)]
pub enum AskReply {
    /// Dispatch recorded the question under this id and put it to the connections that could
    /// hear it. The turn thread names it in [`Inbound::AskTimedOut`] if its wait runs out.
    Asked(QuestionId),
    /// How the question ended. Always the last word on the channel.
    Outcome(AskOutcome),
}

/// The [`UserOperations`] a THREADED turn's `Agent` is wired with (`install_turn_seams`): holds a
/// clone of the inbound sender and the session id, and puts a question to the human through
/// dispatch. Built on the turn thread, beside the turn's other seams, and lives exactly as long
/// as the `Agent` that borrows it.
///
/// `Send + Sync`, as the seam requires (a step runs its tool calls on scoped threads): a
/// `Sender<Inbound>`, a `SessionId` and a `Duration`, with no interior mutability — every `ask`
/// builds its own reply channel.
pub(crate) struct ThreadedUser {
    /// A clone of `Server::inbound_sender()` — the SAME channel [`crate::turnsink::TurnSink`]
    /// sends `StoreOp`s on.
    ops: Sender<Inbound>,
    /// The session whose turn this is: the one whose subscribers hear the question.
    session: SessionId,
    /// How long to wait for a human once the question is recorded — [`QUESTION_TIMEOUT`], or the
    /// test seam's override, read once on dispatch (`TurnSeamInputs::question_timeout`).
    timeout: Duration,
}

impl ThreadedUser {
    pub(crate) fn new(ops: Sender<Inbound>, session: SessionId, timeout: Duration) -> Self {
        ThreadedUser {
            ops,
            session,
            timeout,
        }
    }
}

impl UserOperations for ThreadedUser {
    fn ask(&self, questions: &[Question]) -> AskOutcome {
        let (reply_tx, replies) = mpsc::channel();
        let sent = self.ops.send(Inbound::Ask {
            session: self.session.clone(),
            questions: questions.to_vec(),
            reply: reply_tx,
        });
        if sent.is_err() {
            // Dispatch is gone: nobody is left to ask.
            return AskOutcome::NobodyToAsk;
        }

        // Dispatch's first word, awaited without a deadline (this module's doc): the id it
        // recorded the question under, or — nobody could hear it — the outcome at once. A closed
        // channel with no word is a dispatch that dropped this call unanswered: nobody to ask.
        let question = match replies.recv() {
            Ok(AskReply::Asked(question)) => question,
            Ok(AskReply::Outcome(outcome)) => return outcome,
            Err(_) => return AskOutcome::NobodyToAsk,
        };

        // The human's answer, within the wait. A word that is not an outcome cannot arrive twice,
        // so a second `Asked` is ignored rather than trusted.
        let deadline = std::time::Instant::now() + self.timeout;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match replies.recv_timeout(remaining) {
                Ok(AskReply::Outcome(outcome)) => return outcome,
                Ok(AskReply::Asked(_)) => {}
                Err(RecvTimeoutError::Timeout) => {
                    // Tell dispatch so the entry is dropped and every dialog is dismissed; it is
                    // fire-and-forget, nothing here waits for the dismissal.
                    let _ = self.ops.send(Inbound::AskTimedOut { question });
                    return AskOutcome::TimedOut;
                }
                Err(RecvTimeoutError::Disconnected) => return AskOutcome::NobodyToAsk,
            }
        }
    }
}

/// One question set waiting for a human, as the dispatch thread holds it.
pub(crate) struct PendingQuestion {
    /// The session whose turn is parked on it.
    pub(crate) session: SessionId,
    /// What was asked — what `question/respond` is validated against.
    pub(crate) questions: Vec<Question>,
    /// The wire form of `questions`, built once, so a connection that subscribes later is sent
    /// exactly the prompts the first recipients were.
    pub(crate) prompts: Vec<QuestionPrompt>,
    /// The turn thread's reply channel: the one place the outcome is delivered.
    pub(crate) reply: Sender<AskReply>,
    /// Every connection the `question/request` was sent to, in the order they were told
    /// (ascending `ConnectionId` for the original broadcast, a late subscriber appended after),
    /// so `question/resolved` reaches exactly them. A `Vec`, never a `HashSet` (determinism).
    pub(crate) told: Vec<ConnectionId>,
}

/// The dispatch thread's registry of pending questions: the id counter, the test seam's timeout
/// and the entries. Owned by `Server`, touched only on the dispatch thread, so it holds no lock.
pub(crate) struct Questions {
    /// Mints [`QuestionId`]s, strictly increasing for the process's lifetime — the
    /// `ControlInbox::next_approval` rule: the same id is quoted to every subscribed connection
    /// and any of them may answer it, so it is never reset and never per-connection.
    next: u64,
    /// The wait a turn thread gives a human: [`QUESTION_TIMEOUT`] unless a test shrank it.
    timeout: Duration,
    /// Pending questions, by id. A `BTreeMap`, so every walk is in ascending id order.
    pending: BTreeMap<QuestionId, PendingQuestion>,
}

impl Questions {
    pub(crate) fn new() -> Self {
        Questions {
            next: 0,
            timeout: QUESTION_TIMEOUT,
            pending: BTreeMap::new(),
        }
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// The next id. Called only once dispatch has decided somebody could hear the question, so
    /// the ids a client sees never skip for a question nobody was shown.
    pub(crate) fn mint(&mut self) -> QuestionId {
        let id = QuestionId(self.next);
        self.next += 1;
        id
    }

    pub(crate) fn insert(&mut self, id: QuestionId, pending: PendingQuestion) {
        self.pending.insert(id, pending);
    }

    pub(crate) fn get(&self, id: QuestionId) -> Option<&PendingQuestion> {
        self.pending.get(&id)
    }

    pub(crate) fn take(&mut self, id: QuestionId) -> Option<PendingQuestion> {
        self.pending.remove(&id)
    }

    /// Removes and returns every pending question `selected` picks, in ascending id order.
    pub(crate) fn take_where(
        &mut self,
        mut selected: impl FnMut(&PendingQuestion) -> bool,
    ) -> Vec<(QuestionId, PendingQuestion)> {
        let ids: Vec<QuestionId> = self
            .pending
            .iter()
            .filter(|(_, pending)| selected(pending))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| self.pending.remove(&id).map(|pending| (id, pending)))
            .collect()
    }

    /// Every pending question of `session`, in ascending id order, mutably — for the late
    /// subscriber's re-send, which appends to `told`.
    pub(crate) fn of_session_mut<'a>(
        &'a mut self,
        session: &'a SessionId,
    ) -> impl Iterator<Item = (QuestionId, &'a mut PendingQuestion)> + 'a {
        self.pending
            .iter_mut()
            .filter(move |(_, pending)| &pending.session == session)
            .map(|(id, pending)| (*id, pending))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.pending.len()
    }
}

/// The wire form of `questions`: what a `question/request` carries.
pub(crate) fn prompts_of(questions: &[Question]) -> Vec<QuestionPrompt> {
    questions
        .iter()
        .map(|question| QuestionPrompt {
            question: question.question.clone(),
            header: question.header.clone(),
            options: question
                .options
                .iter()
                .map(|option| QuestionOption {
                    label: option.label.clone(),
                    description: option.description.clone(),
                })
                .collect(),
            multiple: question.multiple,
        })
        .collect()
}

/// Checks a human's `answers` against the `questions` they answer, and turns them into the
/// tool's own [`Answer`]s. The rules, all of them:
///
/// - one answer per question;
/// - each answer holds at least one selected label or a text that is not blank;
/// - every selected label is exactly one of that question's option labels, and none is repeated;
/// - more than one label only for a question whose `multiple` is true.
///
/// A text that is blank next to at least one label is dropped (`None`) rather than refused: the
/// human picked something, and an empty text box says nothing more. Any other text is passed
/// through byte for byte. A refusal names the 1-based answer and says what to change — it is the
/// `detail` of a `-32602`, and the question stays pending so the client can correct and resend.
pub(crate) fn validate_answers(
    questions: &[Question],
    answers: &[QuestionAnswer],
) -> Result<Vec<Answer>, String> {
    if answers.len() != questions.len() {
        return Err(format!(
            "question/respond: expected {} answers, one per question, got {}",
            questions.len(),
            answers.len()
        ));
    }
    let mut valid = Vec::with_capacity(answers.len());
    for (index, (question, answer)) in questions.iter().zip(answers).enumerate() {
        let number = index + 1;
        let text = answer
            .text
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .map(str::to_string);
        if answer.selected.is_empty() && text.is_none() {
            return Err(format!(
                "question/respond: answer {number} has no selected option and no text"
            ));
        }
        if answer.selected.len() > 1 && !question.multiple {
            return Err(format!(
                "question/respond: question {number} takes one option, got {}",
                answer.selected.len()
            ));
        }
        for (position, label) in answer.selected.iter().enumerate() {
            if !question.options.iter().any(|option| &option.label == label) {
                return Err(format!(
                    "question/respond: answer {number} selects {label:?}, which is not an option \
                     of question {number}"
                ));
            }
            if answer.selected[..position].contains(label) {
                return Err(format!(
                    "question/respond: answer {number} selects {label:?} more than once"
                ));
            }
        }
        valid.push(Answer {
            selected: answer.selected.clone(),
            text,
        });
    }
    Ok(valid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_core::QuestionOption as CoreOption;

    fn option(label: &str) -> CoreOption {
        CoreOption {
            label: label.to_string(),
            description: None,
        }
    }

    fn question(multiple: bool) -> Question {
        Question {
            question: "Which?".to_string(),
            header: Some("Pick".to_string()),
            options: vec![option("a"), option("b"), option("c")],
            multiple,
        }
    }

    fn answer(selected: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            selected: selected.iter().map(|label| label.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    // ---- the one number, with its provenance ----

    /// `QUESTION_TIMEOUT` is `APPROVAL_TIMEOUT` itself — one number, so the two waits for the
    /// same person cannot drift — and it is the 30 minutes that constant's own provenance names.
    #[test]
    fn the_question_timeout_is_the_approval_timeout() {
        assert_eq!(QUESTION_TIMEOUT, APPROVAL_TIMEOUT);
        assert_eq!(QUESTION_TIMEOUT, Duration::from_secs(30 * 60));
        assert_eq!(Questions::new().timeout(), QUESTION_TIMEOUT);
    }

    #[test]
    fn the_test_seam_overrides_only_the_registrys_own_copy() {
        let mut questions = Questions::new();
        questions.set_timeout(Duration::from_millis(5));
        assert_eq!(questions.timeout(), Duration::from_millis(5));
        assert_eq!(QUESTION_TIMEOUT, Duration::from_secs(30 * 60));
    }

    // ---- validate_answers: every rule, accepted and refused ----

    #[test]
    fn a_valid_set_becomes_the_tools_answers() {
        let questions = [question(false), question(true)];
        let answers = [
            answer(&["a"], None),
            answer(&["b", "c"], Some("  and something else ")),
        ];
        assert_eq!(
            validate_answers(&questions, &answers),
            Ok(vec![
                Answer {
                    selected: vec!["a".to_string()],
                    text: None,
                },
                Answer {
                    selected: vec!["b".to_string(), "c".to_string()],
                    text: Some("  and something else ".to_string()),
                },
            ]),
            "labels and text pass through byte for byte"
        );
    }

    #[test]
    fn free_text_alone_is_a_valid_answer() {
        assert_eq!(
            validate_answers(&[question(false)], &[answer(&[], Some("neither"))]),
            Ok(vec![Answer {
                selected: vec![],
                text: Some("neither".to_string()),
            }])
        );
    }

    #[test]
    fn a_blank_text_next_to_a_label_is_dropped_not_refused() {
        assert_eq!(
            validate_answers(&[question(false)], &[answer(&["a"], Some("  \n"))]),
            Ok(vec![Answer {
                selected: vec!["a".to_string()],
                text: None,
            }])
        );
    }

    #[test]
    fn the_answer_count_must_equal_the_question_count() {
        let questions = [question(false), question(false)];
        for answers in [vec![], vec![answer(&["a"], None)]] {
            let refusal = validate_answers(&questions, &answers).unwrap_err();
            assert!(
                refusal.contains("expected 2 answers")
                    && refusal.contains(&answers.len().to_string()),
                "{refusal}"
            );
        }
        let refusal = validate_answers(
            &questions[..1],
            &[answer(&["a"], None), answer(&["b"], None)],
        )
        .unwrap_err();
        assert!(refusal.contains("expected 1 answers"), "{refusal}");
    }

    #[test]
    fn an_answer_with_neither_a_label_nor_text_is_refused() {
        for empty in [
            answer(&[], None),
            answer(&[], Some("")),
            answer(&[], Some(" \t\n")),
        ] {
            let refusal = validate_answers(&[question(false)], &[empty]).unwrap_err();
            assert!(
                refusal.contains("answer 1") && refusal.contains("no selected option and no text"),
                "{refusal}"
            );
        }
    }

    #[test]
    fn a_label_the_question_does_not_offer_is_refused_by_exact_spelling() {
        for wrong in ["d", "A", "a ", ""] {
            let refusal =
                validate_answers(&[question(false)], &[answer(&[wrong], None)]).unwrap_err();
            assert!(
                refusal.contains("answer 1") && refusal.contains("not an option"),
                "{wrong:?}: {refusal}"
            );
        }
        // The label of a DIFFERENT question's option is not this question's option either.
        let second = Question {
            options: vec![option("x"), option("y")],
            ..question(false)
        };
        let refusal = validate_answers(
            &[question(false), second],
            &[answer(&["a"], None), answer(&["a"], None)],
        )
        .unwrap_err();
        assert!(refusal.contains("answer 2"), "{refusal}");
    }

    #[test]
    fn more_than_one_label_needs_a_multiple_question() {
        let refusal =
            validate_answers(&[question(false)], &[answer(&["a", "b"], None)]).unwrap_err();
        assert!(
            refusal.contains("question 1") && refusal.contains("one option"),
            "{refusal}"
        );
        assert!(validate_answers(&[question(true)], &[answer(&["a", "b", "c"], None)]).is_ok());
    }

    #[test]
    fn a_label_picked_twice_is_refused_even_when_multiple() {
        let refusal =
            validate_answers(&[question(true)], &[answer(&["a", "a"], None)]).unwrap_err();
        assert!(refusal.contains("more than once"), "{refusal}");
    }

    // ---- the registry ----

    fn pending_for(session: &str) -> (PendingQuestion, mpsc::Receiver<AskReply>) {
        let (reply, replies) = mpsc::channel();
        let questions = vec![question(false)];
        (
            PendingQuestion {
                session: SessionId::new(session),
                prompts: prompts_of(&questions),
                questions,
                reply,
                told: vec![ConnectionId::LOCAL],
            },
            replies,
        )
    }

    #[test]
    fn ids_are_minted_in_strictly_increasing_order_and_never_reused() {
        let mut registry = Questions::new();
        let first = registry.mint();
        let (pending, _replies) = pending_for("s1");
        registry.insert(first, pending);
        assert!(registry.take(first).is_some());
        let second = registry.mint();
        assert!(second > first, "a removed id is not handed out again");
    }

    #[test]
    fn take_where_removes_exactly_the_selected_entries_in_id_order() {
        let mut registry = Questions::new();
        let mut keep = Vec::new();
        for session in ["a", "b", "a", "c", "a"] {
            let id = registry.mint();
            let (pending, replies) = pending_for(session);
            keep.push(replies);
            registry.insert(id, pending);
        }
        let taken = registry.take_where(|pending| pending.session == SessionId::new("a"));
        assert_eq!(
            taken.iter().map(|(id, _)| id.0).collect::<Vec<_>>(),
            vec![0, 2, 4]
        );
        assert_eq!(registry.len(), 2);
        assert!(registry.get(QuestionId(1)).is_some());
        assert!(registry.get(QuestionId(3)).is_some());
    }

    #[test]
    fn of_session_mut_walks_one_sessions_entries_in_id_order() {
        let mut registry = Questions::new();
        let mut keep = Vec::new();
        for session in ["a", "b", "a"] {
            let id = registry.mint();
            let (pending, replies) = pending_for(session);
            keep.push(replies);
            registry.insert(id, pending);
        }
        let session = SessionId::new("a");
        let ids: Vec<u64> = registry
            .of_session_mut(&session)
            .map(|(id, _)| id.0)
            .collect();
        assert_eq!(ids, vec![0, 2]);
    }

    #[test]
    fn prompts_carry_every_field_of_every_question() {
        let questions = vec![Question {
            question: "Which?".to_string(),
            header: Some("Pick".to_string()),
            options: vec![
                CoreOption {
                    label: "a".to_string(),
                    description: Some("the first".to_string()),
                },
                option("b"),
            ],
            multiple: true,
        }];
        assert_eq!(
            prompts_of(&questions),
            vec![QuestionPrompt {
                question: "Which?".to_string(),
                header: Some("Pick".to_string()),
                options: vec![
                    QuestionOption {
                        label: "a".to_string(),
                        description: Some("the first".to_string()),
                    },
                    QuestionOption {
                        label: "b".to_string(),
                        description: None,
                    },
                ],
                multiple: true,
            }]
        );
    }

    // ---- ThreadedUser against a hand-driven dispatch ----

    /// Runs `ask` on a thread and hands the test the `Inbound` it sent, so the test plays the
    /// dispatch thread by hand.
    fn start_ask(
        timeout: Duration,
    ) -> (
        std::thread::JoinHandle<AskOutcome>,
        mpsc::Receiver<Inbound>,
        Sender<Inbound>,
    ) {
        let (ops, inbound) = mpsc::channel();
        let user = ThreadedUser::new(ops.clone(), SessionId::new("s1"), timeout);
        let handle = std::thread::spawn(move || user.ask(&[question(false)]));
        (handle, inbound, ops)
    }

    fn expect_ask(
        inbound: &mpsc::Receiver<Inbound>,
    ) -> (SessionId, Vec<Question>, Sender<AskReply>) {
        match inbound
            .recv_timeout(Duration::from_secs(10))
            .expect("the turn thread sends its question")
        {
            Inbound::Ask {
                session,
                questions,
                reply,
            } => (session, questions, reply),
            _ => panic!("expected Inbound::Ask"),
        }
    }

    #[test]
    fn ask_sends_the_session_and_the_questions_and_returns_dispatchs_outcome() {
        let (handle, inbound, _ops) = start_ask(Duration::from_secs(30));
        let (session, questions, reply) = expect_ask(&inbound);
        assert_eq!(session, SessionId::new("s1"));
        assert_eq!(questions, vec![question(false)]);
        reply.send(AskReply::Asked(QuestionId(7))).unwrap();
        let answered = AskOutcome::Answered(vec![Answer {
            selected: vec!["b".to_string()],
            text: None,
        }]);
        reply.send(AskReply::Outcome(answered.clone())).unwrap();
        assert_eq!(handle.join().unwrap(), answered);
    }

    #[test]
    fn an_outcome_with_no_asked_first_is_returned_at_once() {
        let (handle, inbound, _ops) = start_ask(Duration::from_secs(30));
        let (_, _, reply) = expect_ask(&inbound);
        reply
            .send(AskReply::Outcome(AskOutcome::NobodyToAsk))
            .unwrap();
        assert_eq!(handle.join().unwrap(), AskOutcome::NobodyToAsk);
    }

    #[test]
    fn every_outcome_dispatch_can_send_comes_back_unchanged() {
        for outcome in [
            AskOutcome::Declined,
            AskOutcome::NobodyToAsk,
            AskOutcome::TimedOut,
            AskOutcome::Cancelled,
        ] {
            let (handle, inbound, _ops) = start_ask(Duration::from_secs(30));
            let (_, _, reply) = expect_ask(&inbound);
            reply.send(AskReply::Asked(QuestionId(1))).unwrap();
            reply.send(AskReply::Outcome(outcome.clone())).unwrap();
            assert_eq!(handle.join().unwrap(), outcome);
        }
    }

    /// A wait that runs out names its question to dispatch and answers `TimedOut`.
    #[test]
    fn a_wait_that_runs_out_tells_dispatch_which_question_and_returns_timed_out() {
        let (handle, inbound, _ops) = start_ask(Duration::from_millis(20));
        let (_, _, reply) = expect_ask(&inbound);
        reply.send(AskReply::Asked(QuestionId(42))).unwrap();
        assert_eq!(handle.join().unwrap(), AskOutcome::TimedOut);
        match inbound
            .recv_timeout(Duration::from_secs(10))
            .expect("the timeout is reported to dispatch")
        {
            Inbound::AskTimedOut { question } => assert_eq!(question, QuestionId(42)),
            _ => panic!("expected Inbound::AskTimedOut"),
        }
        drop(reply);
    }

    /// The human's clock starts when dispatch has recorded the question, not when it was asked:
    /// a dispatch that is slow to answer does not eat into the wait.
    #[test]
    fn the_wait_starts_when_dispatch_has_recorded_the_question() {
        let (handle, inbound, _ops) = start_ask(Duration::from_millis(300));
        let (_, _, reply) = expect_ask(&inbound);
        std::thread::sleep(Duration::from_millis(350));
        reply.send(AskReply::Asked(QuestionId(1))).unwrap();
        reply.send(AskReply::Outcome(AskOutcome::Declined)).unwrap();
        assert_eq!(
            handle.join().unwrap(),
            AskOutcome::Declined,
            "slow registration is not a timeout"
        );
    }

    #[test]
    fn a_reply_channel_dropped_without_a_word_is_nobody_to_ask() {
        let (handle, inbound, _ops) = start_ask(Duration::from_secs(30));
        let (_, _, reply) = expect_ask(&inbound);
        drop(reply);
        assert_eq!(handle.join().unwrap(), AskOutcome::NobodyToAsk);

        // …and so is one dropped after dispatch said it recorded the question.
        let (handle, inbound, _ops) = start_ask(Duration::from_secs(30));
        let (_, _, reply) = expect_ask(&inbound);
        reply.send(AskReply::Asked(QuestionId(3))).unwrap();
        drop(reply);
        assert_eq!(handle.join().unwrap(), AskOutcome::NobodyToAsk);
    }

    #[test]
    fn a_closed_inbound_channel_is_nobody_to_ask() {
        let (ops, inbound) = mpsc::channel::<Inbound>();
        drop(inbound);
        let user = ThreadedUser::new(ops, SessionId::new("s1"), Duration::from_secs(30));
        assert_eq!(user.ask(&[question(false)]), AskOutcome::NobodyToAsk);
    }

    #[test]
    fn the_seam_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<ThreadedUser>();
    }
}
