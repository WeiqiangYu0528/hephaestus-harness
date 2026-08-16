//! Session state and the minimal legal append (docs/design/cli-crate.md §3).
//!
//! This is the task the whole crate is really about: the REPL is the first client that has to
//! satisfy all sixteen append checks and the whole-log legality pass without a loop behind it
//! (Global Constraint 3). `ReplState` is what the REPL remembers between commands;
//! `preamble_draft` and `say_drafts` are the draft builders that make every append legal.
//!
//! **Discipline rule (plan Task 5, "the events dependency"):** this module uses
//! `hephaestus-events` for *vocabulary* only — constructing drafts and test fixtures. The
//! in-memory log type, the model-visible projection, and the whole-log legality pass are the
//! server's to own, and this module must not reach for any of the three outside its test
//! module — see `mod tests` below, the one place all three earn their keep proving the batch
//! both legal and minimal.
//!
//! `repl.rs`/`main.rs` are real callers as of Task 6 (`ReplState`, `preamble_draft`,
//! `say_drafts`, `next_turn_from`, `Clock`/`SystemClock`/`FixedClock` all wire up) — the
//! blanket `#![allow(dead_code)]` that covered Tasks 2-5 is gone.

use hephaestus_events::{
    ContentBlock, JournalEvent, Preamble, StepId, SurfaceEvent, SystemPrompt, Timestamp,
    TurnEndReason, TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_events::{EventBody, SessionId};
use hephaestus_protocol::{Capabilities, EventDraft, SessionSummary};

/// The placeholder system prompt a pre-`core` session appends (docs/design/cli-crate.md §3.1).
/// Not a stub standing in for something real — the session genuinely has no system prompt yet,
/// and this says so out loud rather than fabricating one silently.
pub const PLACEHOLDER_SYSTEM_PROMPT: &str =
    "(placeholder: no system prompt before `core` — cli-crate.md §3)";

/// What the REPL knows between commands: which session is current, what this build can do, and
/// which turn ordinal `say` opens next.
pub struct ReplState {
    capabilities: Capabilities,
    session: Option<SessionId>,
    next_turn: u32,
    watching: bool,
}

impl ReplState {
    /// Starts with no current session, `next_turn` at 0, and not watching.
    pub fn new(capabilities: Capabilities) -> Self {
        Self {
            capabilities,
            session: None,
            next_turn: 0,
            watching: false,
        }
    }

    /// The current session, if one is open.
    pub fn session(&self) -> Option<&SessionId> {
        self.session.as_ref()
    }

    /// Makes `session` current and sets the turn ordinal `say` opens next — the value
    /// `next_turn_from` derives from a `session/create` or `session/resume` summary (§3.4).
    ///
    /// Resets `watching` to `false` (Task 6 whole-branch review, Fix 2 step 2): this changes
    /// session identity, and a subscription is a fact about the PREVIOUS session, not this one
    /// — carrying it forward would make `watching()` claim a session this call never
    /// subscribed to. Callers that are switching identity while a subscription is live must
    /// unsubscribe from the OUTGOING session BEFORE calling this (see `repl.rs`'s `New`/
    /// `Resume` handlers) — this reset only keeps the flag truthful, it does not by itself tell
    /// the server anything. A caller that only wants to correct `next_turn` after a rejected
    /// append — the session never actually changed — must use `rewind_turn` instead, which
    /// touches neither `session` nor `watching`.
    pub fn set_session(&mut self, session: SessionId, next_turn: u32) {
        self.session = Some(session);
        self.next_turn = next_turn;
        self.watching = false;
    }

    /// Rewinds `next_turn` back to `turn` without touching `session` or `watching` — unlike
    /// `set_session`, which now resets `watching` because it means the session identity itself
    /// changed. Backs `repl.rs`'s failed-`say` rollback (Task 6 Fix 4, retargeted onto this
    /// method by the Task 6 whole-branch review's Fix 2): a rejected append never actually
    /// landed a turn on the log, so the ordinal `take_next_turn` already claimed must be given
    /// back — but the session the REPL is talking to, and whether it is being watched, are both
    /// unchanged facts that a pure counter correction must not disturb.
    pub fn rewind_turn(&mut self, turn: u32) {
        self.next_turn = turn;
    }

    /// Drops the current session. `next_turn` resets to 0 and any subscription is forgotten —
    /// both are meaningless without a session to be a fact about.
    pub fn clear_session(&mut self) {
        self.session = None;
        self.next_turn = 0;
        self.watching = false;
    }

    /// What this build serves, as advertised at `initialize`.
    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// Whether the REPL is currently subscribed to server notifications.
    pub fn watching(&self) -> bool {
        self.watching
    }

    /// Records the `watch`/`unwatch` state.
    pub fn set_watching(&mut self, on: bool) {
        self.watching = on;
    }

    /// The turn ordinal the next `say` will open, then increments so the next call returns the
    /// next one.
    pub fn take_next_turn(&mut self) -> u32 {
        let turn = self.next_turn;
        self.next_turn += 1;
        turn
    }
}

/// The placeholder preamble a pre-`core` session needs before any other surface event
/// (docs/design/cli-crate.md §3.1). `tools` is empty because there genuinely is no tool
/// catalog yet — not a stub.
pub fn preamble_draft(at: Timestamp) -> EventDraft {
    EventDraft {
        at,
        body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt(PLACEHOLDER_SYSTEM_PROMPT.to_string()),
            tools: Vec::new(),
        })),
    }
}

/// THE MINIMAL LEGAL APPEND (docs/design/cli-crate.md §3.2). Exactly five events, in this
/// order:
///
/// ```text
/// TurnStarted { turn, UserInput }
/// StepStarted { step: (turn, 0) }
/// UserMessage { step, slot: 0, Human, [Text(text)] }
/// StepEnded   { step }
/// TurnEnded   { turn, Completed }
/// ```
///
/// Do not trim it (Global Constraint 3). Without `TurnStarted`/`StepStarted` the whole-log
/// legality pass reports `UnopenedStep`; without `TurnEnded` the FIRST `say` still passes (an
/// in-flight turn is legal) and the SECOND one leaves turn N unclosed — a failure that surfaces
/// one command
/// after the mistake.
pub fn say_drafts(turn: u32, at: Timestamp, text: &str) -> Vec<EventDraft> {
    let turn_id = TurnId(turn);
    let step = StepId::new(turn, 0);
    vec![
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: turn_id,
                trigger: TurnTrigger::UserInput,
            }),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::StepStarted { step }),
        },
        EventDraft {
            at,
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text(text)],
            })),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::StepEnded { step }),
        },
        EventDraft {
            at,
            body: EventBody::Journal(JournalEvent::TurnEnded {
                turn: turn_id,
                reason: TurnEndReason::Completed,
            }),
        },
    ]
}

/// The turn ordinal a `say` should open next, read straight off the summary that
/// `session/create` and `session/resume` both return (docs/design/cli-crate.md §3.4). No scan,
/// no local bookkeeping across restarts: `None` means the session has no turns yet, so the next
/// one is 0.
pub fn next_turn_from(summary: &SessionSummary) -> u32 {
    summary.last_turn.map(|t| t.0 + 1).unwrap_or(0)
}

/// Supplies the current time to whatever in this crate needs one. `events` never reads a clock
/// and neither does anything pure in this crate — timestamps come from here so tests are
/// deterministic.
pub trait Clock {
    /// Milliseconds since the Unix epoch.
    fn now_ms(&self) -> u64;
}

/// The real clock, for `main`.
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_millis() as u64
    }
}

/// A clock that always reports the same instant, so tests that build drafts get
/// byte-identical output run to run.
pub struct FixedClock {
    now_ms: u64,
}

impl FixedClock {
    /// Fixes the clock at `now_ms`.
    pub fn new(now_ms: u64) -> Self {
        Self { now_ms }
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        self.now_ms
    }
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{AppendError, EventLog, LogViolation, ParentLink, validate};

    use super::*;

    fn fixture_session() -> SessionId {
        SessionId::new("s1")
    }

    /// A log seeded with `SessionStarted` + the preamble draft, both appended — the state
    /// every `say` builds on top of (§3.1).
    fn seeded_log() -> EventLog {
        let mut log = EventLog::new(fixture_session());
        log.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: "/w".to_string(),
                model: "none".to_string(),
                parent: None::<ParentLink>,
                forked_from: None::<ParentLink>,
            }),
        )
        .expect("SessionStarted always appends onto an empty log");
        let preamble = preamble_draft(Timestamp(1));
        log.append(preamble.at, preamble.body)
            .expect("the first surface event may be a Preamble");
        log
    }

    // Test 1 (brief): the five events, in order, with the shape §3.2 specifies.
    #[test]
    fn say_drafts_are_the_five_events_in_order() {
        let drafts = say_drafts(0, Timestamp(42), "fix the failing test");
        assert_eq!(drafts.len(), 5);

        match &drafts[0].body {
            EventBody::Journal(JournalEvent::TurnStarted { turn, trigger }) => {
                assert_eq!(*turn, TurnId(0));
                assert_eq!(*trigger, TurnTrigger::UserInput);
            }
            other => panic!("expected TurnStarted, got {other:?}"),
        }
        match &drafts[1].body {
            EventBody::Journal(JournalEvent::StepStarted { step }) => {
                assert_eq!(*step, StepId::new(0, 0));
            }
            other => panic!("expected StepStarted, got {other:?}"),
        }
        match &drafts[2].body {
            EventBody::Surface(SurfaceEvent::UserMessage(message)) => {
                assert_eq!(message.step, StepId::new(0, 0));
                assert_eq!(message.slot, 0);
                assert_eq!(message.origin, UserOrigin::Human);
                assert_eq!(
                    message.content,
                    vec![ContentBlock::text("fix the failing test")]
                );
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
        match &drafts[3].body {
            EventBody::Journal(JournalEvent::StepEnded { step }) => {
                assert_eq!(*step, StepId::new(0, 0));
            }
            other => panic!("expected StepEnded, got {other:?}"),
        }
        match &drafts[4].body {
            EventBody::Journal(JournalEvent::TurnEnded { turn, reason }) => {
                assert_eq!(*turn, TurnId(0));
                assert_eq!(*reason, TurnEndReason::Completed);
            }
            other => panic!("expected TurnEnded, got {other:?}"),
        }
    }

    // Test 2 (brief): THE LOAD-BEARING TEST. Every append in two consecutive `say` batches
    // succeeds, and the whole log validates clean. Two batches, not one: a single `say` passes
    // even without `TurnEnded` (§3.2), so only the second turn proves the closing event is
    // required.
    #[test]
    fn say_drafts_append_and_validate_clean() {
        let mut log = seeded_log();

        for draft in say_drafts(0, Timestamp(10), "fix the failing test") {
            log.append(draft.at, draft.body)
                .expect("every event in the five-event batch must append cleanly");
        }
        for draft in say_drafts(1, Timestamp(20), "and check the fixtures") {
            log.append(draft.at, draft.body)
                .expect("a second five-event batch must also append cleanly");
        }

        assert_eq!(validate(&log), Ok(()));
    }

    // Test 3 (brief): drop `TurnEnded` from the first batch. The first `say` still validates
    // (an in-flight turn is legal); the second `say` opening turn 1 is what surfaces
    // `UnclosedTurn` for turn 0 — pinning *why* the fifth event exists.
    #[test]
    fn dropping_turn_end_breaks_the_second_say() {
        let mut log = seeded_log();

        let mut first_batch = say_drafts(0, Timestamp(10), "fix the failing test");
        first_batch.pop(); // drop TurnEnded
        for draft in first_batch {
            log.append(draft.at, draft.body).expect("append succeeds");
        }
        for draft in say_drafts(1, Timestamp(20), "and check the fixtures") {
            log.append(draft.at, draft.body).expect("append succeeds");
        }

        let violations = validate(&log).expect_err("turn 0 was never closed");
        assert!(
            violations.contains(&LogViolation::UnclosedTurn { turn: TurnId(0) }),
            "expected UnclosedTurn(0) in {violations:?}"
        );
    }

    // Test 4 (brief): drop `StepStarted` (the second event). `EventLog::append` has no
    // per-event ordering check for journal events (that is exactly what `validate()` exists to
    // catch), so every append still succeeds; `validate()` is what reports `UnopenedStep`.
    #[test]
    fn dropping_step_started_trips_unopened_step() {
        let mut log = seeded_log();

        let mut batch = say_drafts(0, Timestamp(10), "fix the failing test");
        batch.remove(1); // drop StepStarted
        for draft in batch {
            log.append(draft.at, draft.body).expect("append succeeds");
        }

        let violations = validate(&log).expect_err("the step was used before it was opened");
        assert!(
            violations.contains(&LogViolation::UnopenedStep {
                step: StepId::new(0, 0)
            }),
            "expected UnopenedStep((0,0)) in {violations:?}"
        );
    }

    // Test 5 (brief): the preamble draft is a `Preamble` with no tools.
    #[test]
    fn preamble_draft_is_a_surface_preamble_with_no_tools() {
        let draft = preamble_draft(Timestamp(7));
        match draft.body {
            EventBody::Surface(SurfaceEvent::Preamble(preamble)) => {
                assert_eq!(
                    preamble.system_prompt,
                    SystemPrompt(PLACEHOLDER_SYSTEM_PROMPT.to_string())
                );
                assert!(preamble.tools.is_empty());
            }
            other => panic!("expected Preamble, got {other:?}"),
        }
    }

    // Test 6 (brief): appending `say_drafts` before the preamble fails with
    // `AppendError::PreambleMissing`, proving `new`'s two-call sequence (SessionStarted, then
    // the preamble as a separate append) is required before anything else can land.
    #[test]
    fn preamble_must_precede_other_surface_events() {
        let mut log = EventLog::new(fixture_session());
        log.append(
            Timestamp(0),
            EventBody::Journal(JournalEvent::SessionStarted {
                cwd: "/w".to_string(),
                model: "none".to_string(),
                parent: None::<ParentLink>,
                forked_from: None::<ParentLink>,
            }),
        )
        .expect("SessionStarted always appends onto an empty log");

        let mut drafts = say_drafts(0, Timestamp(10), "too early");
        // The first two are journal events (no preamble check applies to them); the third,
        // UserMessage, is the first surface event and is where PreambleMissing must fire.
        let first_two: Vec<_> = drafts.drain(..2).collect();
        for draft in first_two {
            log.append(draft.at, draft.body)
                .expect("journal events never require a preamble");
        }
        let user_message = drafts.remove(0);
        let err = log
            .append(user_message.at, user_message.body)
            .expect_err("a surface event before the preamble must be rejected");
        assert_eq!(err, AppendError::PreambleMissing);
    }

    // Test 7 (brief): `take_next_turn` returns 0, 1, 2, ... incrementing each call.
    #[test]
    fn take_next_turn_increments() {
        let mut state = ReplState::new(Capabilities::v1_without_loop());
        assert_eq!(state.take_next_turn(), 0);
        assert_eq!(state.take_next_turn(), 1);
        assert_eq!(state.take_next_turn(), 2);
    }

    // Task 6 whole-branch review, Fix 2 step 1: `rewind_turn` sets ONLY `next_turn` — it must
    // not touch `session` or `watching`, unlike the `set_session` overload `repl.rs`'s
    // failed-say rollback used to (ab)use for the same purpose. Drives the point home by
    // watching a session first: a rollback that went through `set_session` would now also
    // silently flip `watching` back to `false` (Fix 2 step 2 makes `set_session` do exactly
    // that, since it now means "session identity changed"), which a turn-counter rollback must
    // never do — the session never actually changed.
    #[test]
    fn rewind_turn_only_touches_next_turn() {
        let mut state = ReplState::new(Capabilities::v1_without_loop());
        state.set_session(SessionId::new("s1"), 3);
        state.set_watching(true);
        assert_eq!(state.take_next_turn(), 3); // next_turn now 4

        state.rewind_turn(3);

        assert_eq!(state.take_next_turn(), 3, "next_turn must be back to 3");
        assert_eq!(
            state.session().map(SessionId::as_str),
            Some("s1"),
            "rewind_turn must not touch session identity"
        );
        assert!(
            state.watching(),
            "rewind_turn must not touch watching — only a real session switch does"
        );
    }

    // Test 8 (brief): `next_turn_from` reads `last_turn` straight off the summary.
    #[test]
    fn next_turn_from_summary() {
        assert_eq!(next_turn_from(&sample_summary(None)), 0);
        assert_eq!(next_turn_from(&sample_summary(Some(3))), 4);
    }

    // Test 10 (brief): two `say_drafts` calls through the same `FixedClock` produce
    // byte-identical JSON — the clock is the only source of "now" in this crate.
    #[test]
    fn fixed_clock_makes_drafts_deterministic() {
        let clock = FixedClock::new(1_700_000_000_000);
        let at_a = Timestamp(clock.now_ms());
        let at_b = Timestamp(clock.now_ms());

        let first = say_drafts(0, at_a, "fix the failing test");
        let second = say_drafts(0, at_b, "fix the failing test");

        let first_json = serde_json::to_string(&first).unwrap();
        let second_json = serde_json::to_string(&second).unwrap();
        assert_eq!(first_json, second_json);
    }

    /// Builds a `SessionSummary` from JSON rather than a Rust struct literal, so this file
    /// never has to name the writer-only id type the summary's `next_seq` field carries
    /// (Global Constraint 2: the REPL never fabricates one — it should not even need to spell
    /// its name to build a test fixture).
    fn sample_summary(last_turn: Option<u32>) -> SessionSummary {
        let last_turn_json = match last_turn {
            Some(turn) => turn.to_string(),
            None => "null".to_string(),
        };
        let json = format!(
            r#"{{"id":"s1","cwd":"/w","model":"none","created_at":0,"updated_at":0,
                "next_seq":0,"closed":false,"parent":null,"forked_from":null,
                "last_turn":{last_turn_json},"last_step":null}}"#
        );
        serde_json::from_str(&json).expect("well-formed SessionSummary fixture")
    }
}
