//! The user seam: the trait `core` hands the `ask_user` tool through
//! [`crate::tool::ToolContext::user`], the plain data types a question and its answer are made
//! of, and this crate's shipped default for every session with nobody to ask.
//!
//! The shape is [`crate::web::WebOperations`]'s: a trait, a total answer (every outcome is a
//! REPORTED [`AskOutcome`], never an `Err`), and a `NoUser` that does no IO. Everything here is
//! owned `String`s and `Vec`s with no protocol type among them: the wire types a client sees
//! (`question/request`) live in `crates/protocol`, and the implementation that puts a question to
//! a connected human lives in `server` (`ThreadedUser`). **This crate never names either.**
//!
//! Provenance for the vocabulary: codex's `request_user_input` handler and opencode's `question`
//! tool both block the turn on a human's answer and hand it back as the tool result; claude-code's
//! `AskUserQuestion` is the schema the limits in [`crate::tools::ask_user`] come from. Unlike
//! codex's handler, which answers `"was cancelled before receiving a response"` as the only
//! non-answer, this seam names each way a question can end without an answer, because the model's
//! next move differs for each (`ask_user`'s bodies say what to do).

/// The user seam. Total: every outcome is a REPORTED [`AskOutcome`], never an `Err` — the
/// [`crate::web::WebOperations`] and `sandbox::confine` doctrine (CLAUDE.md, Seams) applied to the
/// one party that is not a program. `&self`, like [`crate::web::WebOperations::fetch`]: any
/// interior mutability an implementation needs lives in the implementation, never in a `Tool`.
pub trait UserOperations: Send + Sync {
    /// Put `questions` to the human and block until an answer, a dismissal, a timeout or a
    /// cancel. `questions` has already passed the `ask_user` tool's own validation (1 to 4
    /// questions, 2 to 4 distinct non-empty option labels each), so an implementation may rely on
    /// it and need not re-check.
    fn ask(&self, questions: &[Question]) -> AskOutcome;
}

/// The shipped default, reached by every `ToolContext` that has not wired a real seam: nobody is
/// attached to ask, so every question reports [`AskOutcome::NobodyToAsk`]. It does no IO — there
/// is no socket, no channel and no thread anywhere in this type.
pub struct NoUser;

impl UserOperations for NoUser {
    fn ask(&self, _questions: &[Question]) -> AskOutcome {
        AskOutcome::NobodyToAsk
    }
}

/// One question put to the human.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Question {
    /// The question itself. Non-empty.
    pub question: String,
    /// A short label for the question, at most 12 characters, when the model gave one.
    pub header: Option<String>,
    /// The choices, 2 to 4, each label unique within the question. The first is the one the
    /// model recommends.
    pub options: Vec<QuestionOption>,
    /// Whether the human may pick more than one option.
    pub multiple: bool,
}

/// One choice of a [`Question`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct QuestionOption {
    /// What the choice is called. Non-empty and unique within its question: it is also what an
    /// answer's `selected` names.
    pub label: String,
    /// What picking it means, when the model said.
    pub description: Option<String>,
}

/// The human's answer to one [`Question`]: the options they picked, or text they typed, or both.
/// A valid answer has at least one of the two; the free text is always available to the human
/// whatever the options were.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Answer {
    /// The labels of the options picked, in the order the human picked them. More than one only
    /// when the question allowed it.
    pub selected: Vec<String>,
    /// What the human typed, when they typed anything.
    pub text: Option<String>,
}

/// How one [`UserOperations::ask`] ended. Every match on it is exhaustive, with no `_` arm, so a
/// new way to end stops the `ask_user` tool compiling until it is worded.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AskOutcome {
    /// The human answered: one [`Answer`] per question, in question order.
    Answered(Vec<Answer>),
    /// The human dismissed the question without answering.
    Declined,
    /// Nobody was in a position to answer: no client is attached to the session.
    NobodyToAsk,
    /// No answer arrived before the wait ran out.
    TimedOut,
    /// The turn was interrupted while the question was open.
    Cancelled,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_question() -> Vec<Question> {
        vec![Question {
            question: "Which database?".to_string(),
            header: Some("Database".to_string()),
            options: vec![
                QuestionOption {
                    label: "SQLite".to_string(),
                    description: Some("one file".to_string()),
                },
                QuestionOption {
                    label: "Postgres".to_string(),
                    description: None,
                },
            ],
            multiple: false,
        }]
    }

    #[test]
    fn no_user_answers_nobody_to_ask() {
        assert_eq!(NoUser.ask(&one_question()), AskOutcome::NobodyToAsk);
    }

    /// "Total": no input drives `ask` to panic or to anything but the one answer — there is no
    /// `Err` channel to reach, and `NoUser` opens no socket, which is true by inspection of its
    /// one body above.
    #[test]
    fn no_user_never_panics_on_pathological_input() {
        let huge = "a".repeat(1 << 20);
        let weird = Question {
            question: huge.clone(),
            header: Some("\0".to_string()),
            options: vec![
                QuestionOption {
                    label: huge,
                    description: None,
                },
                QuestionOption {
                    label: "\u{202e}rtl".to_string(),
                    description: Some(String::new()),
                },
            ],
            multiple: true,
        };
        for questions in [Vec::new(), one_question(), vec![weird]] {
            assert_eq!(NoUser.ask(&questions), AskOutcome::NobodyToAsk);
        }
    }

    /// The five ways to end are plain owned data: clone, compare and print, pairwise distinct.
    #[test]
    fn outcomes_are_clone_eq_debug_and_distinct() {
        let all = [
            AskOutcome::Answered(vec![Answer {
                selected: vec!["SQLite".to_string()],
                text: None,
            }]),
            AskOutcome::Declined,
            AskOutcome::NobodyToAsk,
            AskOutcome::TimedOut,
            AskOutcome::Cancelled,
        ];
        for (i, a) in all.iter().enumerate() {
            assert_eq!(a.clone(), *a);
            let _ = format!("{a:?}");
            for (j, b) in all.iter().enumerate() {
                assert_eq!(i == j, a == b, "{a:?} vs {b:?}");
            }
        }
    }

    /// The seam is object-safe and `Send + Sync`: `core` holds it as `&dyn UserOperations` and a
    /// tool batch shares it across the threads a step runs its calls on.
    #[test]
    fn the_seam_is_object_safe_send_and_sync() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<dyn UserOperations>();
        assert_send_sync::<NoUser>();
        let _boxed: Box<dyn UserOperations> = Box::new(NoUser);
    }
}
