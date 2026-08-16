//! The load-budget test (docs/design/server-crate.md §2.4, the Q10 ruling): loading a session
//! runs all sixteen `EventLog::append_event` checks against every persisted row, with no
//! trusted fast path. The claim that this is affordable — "the checks are `BTreeMap`/
//! `BTreeSet` operations, O(log n) each ... next to a single model round trip it is noise" —
//! is empirical, not a hunch, so the plan mandates this as the evidence: a synthetic 50 000
//! event session, loaded cold, must come in under 2s in debug. This is the number anyone
//! reopening Q10 must argue with.

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_events::{
    AssistantMessage, ContentBlock, EventBody, JournalEvent, Preamble, StepId, StopReason,
    SurfaceEvent, SystemPrompt, Timestamp, ToolCallId, ToolCallRef, ToolOutcome, ToolResult,
    UserMessage, UserOrigin,
};
use hephaestus_protocol::EventDraft;
use hephaestus_server::{FixedClock, SessionStore};

/// Minimal `tempfile`-free tempdir, matching `store.rs`'s test helper: a process- and
/// call-unique directory under `std::env::temp_dir()`.
fn temp_db_path() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "hephaestus-server-load-budget-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("session.db")
}

/// One well-formed turn: `step_started`, `user_message`, `assistant_message` with one call,
/// `dispatch`, `result`, `step_ended` — six events, as specified by the task brief.
fn turn_drafts(at: &mut u64, index: u32) -> Vec<EventDraft> {
    let step = StepId::new(0, index);
    let call = ToolCallId::new(format!("call-{index}"));
    let mut next = || {
        let ts = *at;
        *at += 1;
        Timestamp(ts)
    };

    vec![
        EventDraft {
            at: next(),
            body: EventBody::Journal(JournalEvent::StepStarted { step }),
        },
        EventDraft {
            at: next(),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("go")],
            })),
        },
        EventDraft {
            at: next(),
            body: EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: vec![ContentBlock::text("on it")],
                calls: vec![ToolCallRef {
                    id: call.clone(),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({}),
                }],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        },
        EventDraft {
            at: next(),
            body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                call: call.clone(),
                step,
                slot: 0,
                name: "read".to_string(),
                args: serde_json::json!({}),
            }),
        },
        EventDraft {
            at: next(),
            body: EventBody::Surface(SurfaceEvent::ToolResult(ToolResult {
                call: call.clone(),
                step,
                slot: 0,
                outcome: ToolOutcome::Ok { content: vec![] },
            })),
        },
        EventDraft {
            at: next(),
            body: EventBody::Journal(JournalEvent::StepEnded { step }),
        },
    ]
}

#[test]
fn fifty_thousand_events_load_within_budget() {
    let path = temp_db_path();

    // 1 (session_started, from `create_session`) + 1 (preamble) + 8_333 turns * 6 events
    // = 1 + 1 + 49_998 = 50_000.
    const TURNS: u32 = 8_333;

    let session = {
        let mut store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();

        let mut at = 1u64;
        let mut drafts = Vec::with_capacity(1 + TURNS as usize * 6);
        drafts.push(EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        });
        at += 1;
        for i in 0..TURNS {
            drafts.extend(turn_drafts(&mut at, i));
        }
        assert_eq!(
            drafts.len() + 1,
            50_000,
            "fixture drifted from the intended 50_000 events"
        );

        // One batch: the trial-clone-then-validate cost in `SessionStore::append` is paid
        // once here, not once per turn, so building the fixture stays O(n) rather than O(n^2).
        store.append(&session, &drafts).unwrap();
        session
    };

    // Cold load: a fresh `SessionStore`, fresh connection, nothing cached in memory.
    let mut fresh_store = SessionStore::open(&path, Box::new(FixedClock::new(0))).unwrap();
    let start = Instant::now();
    let log = fresh_store.load(&session).unwrap();
    let elapsed = start.elapsed();

    assert_eq!(log.len(), 50_000);
    assert!(
        elapsed < Duration::from_secs(2),
        "cold load of 50_000 events took {elapsed:?}, over the 2s debug budget from \
         docs/design/server-crate.md §2.4. That budget is the evidence behind \"the checks are \
         not the bottleneck\" — if this genuinely regresses past it, that is grounds to reopen \
         Q10, not to raise the number quietly. If it merely runs slow in a particular CI \
         environment (target: under 30s there), mark this #[ignore] with a comment naming the \
         environment, rather than deleting the evidence."
    );
}
