//! End-to-end tests: real `Server`, real `std::io::pipe()`, a temp-file database
//! (docs/plans/cli-crate-plan.md Task 6, tests 10-15).
//!
//! Everything in `crates/cli/src/repl.rs`'s own `#[cfg(test)]` module scripts a fake
//! `Connection` — fast, deterministic, but it can never prove the wire itself is real: that
//! `serve`, `read_message`/`write_message`, and the `-32700..-32602` classification table
//! behave in production exactly as they do under test. These tests are what proves that,
//! wiring the exact topology `main.rs` builds (`hephaestus_cli::repl::{handshake, run}` driving
//! a `Connection` over a `Server` running on a spawned thread, connected by two real
//! `std::io::pipe()` pairs) and asserting on what actually came back over them.

use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_cli::connection::{ClientError, Connection};
use hephaestus_cli::repl;
use hephaestus_cli::session::{Clock, FixedClock, ReplState, preamble_draft};
use hephaestus_events::{
    ContentBlock, EventBody, JournalEvent, SessionId, StepId, StopReason, SurfaceEvent, Timestamp,
    ToolCallId, ToolCallRef, TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_protocol::EventDraft;
use hephaestus_server::{Server, SessionStore, SystemClock, serve};

/// A real server, on a real pipe pair, at a real (temp-file) database — the exact shape
/// `main.rs`'s `run_repl` builds.
struct Harness {
    conn: Connection<BufReader<std::io::PipeReader>, std::io::PipeWriter>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
}

fn start_server(db_path: &Path) -> Harness {
    let store =
        SessionStore::open(db_path, Box::new(SystemClock)).expect("open a fresh temp-file store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    let server_thread = std::thread::spawn(move || {
        let mut server = Server::new(store);
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    let conn = Connection::new(BufReader::new(b_read), a_write);
    Harness {
        conn,
        server_thread,
    }
}

/// Drops the client's writer (EOFs the server's reader, exactly as `main.rs` does on `quit`),
/// then joins the server thread and asserts it exited cleanly — the shape of test 15,
/// factored out so every other test proves the same shutdown property for free.
fn shut_down_and_assert_clean(harness: Harness) {
    drop(harness.conn);
    let joined = harness
        .server_thread
        .join()
        .expect("server thread must not panic");
    assert!(joined.is_ok(), "server thread exited with {joined:?}");
}

/// A fresh, collision-free temp-file db path — no `tempfile` dependency (`cli`'s external
/// allowlist is `serde_json` alone; Global Constraint 6). Uniqueness comes from the process id,
/// the wall clock, and a per-process atomic counter, same as `hephaestus_server::store`'s own
/// session-id minting scheme (belt and suspenders: any one alone already can't collide within
/// a single test binary run, which is all these tests need).
fn unique_temp_path(label: &str, extension: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "hephaestus-cli-e2e-{label}-{}-{now_ns}-{n}.{extension}",
        std::process::id()
    ))
}

/// Best-effort cleanup of the db file and SQLite's WAL/SHM siblings. Failures are ignored: a
/// leftover temp file is not a test failure, and a prior failed assertion must not be masked
/// by a cleanup error.
fn remove_db(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

/// Runs one script of REPL input against `harness`, appending everything printed to `output`
/// (so a test can run several scripts in sequence — e.g. `new`, learn the minted session id via
/// `state.session()`, then script a follow-up that names it — while keeping one growing
/// transcript to assert against).
fn run_step(
    harness: &mut Harness,
    state: &mut ReplState,
    clock: &dyn Clock,
    script: &str,
    output: &mut Vec<u8>,
) -> Result<(), ClientError> {
    repl::run(
        &mut harness.conn,
        state,
        clock,
        Cursor::new(script.as_bytes().to_vec()),
        output,
    )
}

/// Test 10 (brief): the spec §8 transcript — `new`, `say`, `context`, `seq`, `export`, `quit` —
/// over the real topology. Asserts the context output contains the said text and the export
/// file exists with the line count the REPL itself reported.
#[test]
fn full_session_over_real_pipes() {
    let db_path = unique_temp_path("full-session", "db");
    let export_path = unique_temp_path("full-session-export", "jsonl");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!(
        "new /w/hephaestus claude-opus-5\nsay fix the failing test\ncontext\nseq 4\nexport {}\nquit\n",
        export_path.display()
    );
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("fix the failing test"), "{text}");
    assert!(text.contains("exported "), "{text}");

    // Substring search, not a per-line prefix match: the REPL's own `\n> ` prompt shares a
    // line with the command's output (there is no newline between the prompt and whatever the
    // command prints), so the literal line is `"> exported N events..."`, not `"exported
    // N events..."`.
    let exported_events: u64 = text
        .find("exported ")
        .map(|at| &text[at + "exported ".len()..])
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|count| count.parse().ok())
        .unwrap_or_else(|| panic!("missing an `exported N events -> path` line: {text}"));
    let export_contents = std::fs::read_to_string(&export_path).expect("export file exists");
    assert_eq!(
        export_contents.lines().count() as u64,
        exported_events,
        "export file line count must match what the REPL reported: {text}"
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
    let _ = std::fs::remove_file(&export_path);
}

/// Test 11 (brief): `watch` then `say` — the `··` notification lines for the five appended
/// events must appear in the output BEFORE the `appended` line. Pins the server's streaming
/// contract (server spec §6.2) from the client side.
#[test]
fn subscription_notifications_arrive_before_the_response() {
    let db_path = unique_temp_path("notif-order", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = "new /w/proj none\nwatch\nsay fix the failing test\nquit\n";
    let result = run_step(&mut harness, &mut state, &clock, script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    let appended_at = text
        .find("appended 5 events")
        .unwrap_or_else(|| panic!("missing 'appended 5 events' line: {text}"));
    let last_notification_at = text
        .rmatch_indices("·· ")
        .next()
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("missing any '··' notification line: {text}"));
    assert!(
        last_notification_at < appended_at,
        "the last notification (at {last_notification_at}) must precede the response \
         (at {appended_at}): {text}"
    );
    // All five surface/journal notifications from this `say` (seq 2..6) precede the response —
    // not just the last one. (The subscribe itself replays seq 0/1 too — `session_started` and
    // `preamble`, predating `watch` — so the total notification count before this point is 7,
    // not 5; only the five new ones from THIS `say` are asserted here.)
    for seq in 2..=6 {
        let marker = format!("·· seq {seq}");
        let at = text
            .find(&marker)
            .unwrap_or_else(|| panic!("missing {marker:?}: {text}"));
        assert!(
            at < appended_at,
            "{marker:?} must precede the response: {text}"
        );
    }

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// Test 12 (brief): a session whose log has an unanswered call (built by appending directly
/// through a second `SessionStore` on the same file: an `AssistantMessage` declares a tool call
/// that is never dispatched — the process died in the approval/dispatch gap, recovery.rs's
/// case (b)) reports its repair when `resume`d through the REPL.
#[test]
fn resume_reports_repairs_end_to_end() {
    let db_path = unique_temp_path("resume-repairs", "db");
    let session = seed_undispatched_call(&db_path);

    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!("resume {}\nquit\n", session.as_str());
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("resumed"), "{text}");
    assert!(text.contains("repaired:"), "{text}");
    assert!(text.contains("undispatched_call"), "{text}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// Builds, via a second `SessionStore` on `db_path`: `SessionStarted` + `Preamble` (through
/// `create_session`/`preamble_draft`, exactly as `new` would), a `TurnStarted`/`StepStarted`, a
/// `UserMessage`, then an `AssistantMessage` that DECLARES a tool call and stops there — no
/// `ToolCallDispatched`/`ToolCallSkipped`, no `ToolResult`. `validate()` reports this as
/// `LogViolation::UnansweredCall` regardless of whether the turn/step ever closes (unlike
/// `UnclosedTurn`, which exempts the log's own last-started turn — see
/// `crates/events/src/validate.rs` — so a single open turn on its own, session.rs's
/// `say_drafts` minus its `TurnEnded`, would NOT reproduce a repair here). `recovery::repair`'s
/// case (b) heals this with two appends — a synthetic `ToolCallSkipped` then a synthetic
/// `ToolResult` — reported as `RepairAction::UndispatchedCall`.
fn seed_undispatched_call(db_path: &Path) -> SessionId {
    let mut store =
        SessionStore::open(db_path, Box::new(SystemClock)).expect("open store for seeding");
    let (session, _next_seq) = store
        .create_session("/w/proj", "none", None, None)
        .expect("create session");
    store
        .append(&session, &[preamble_draft(Timestamp(1))])
        .expect("append preamble");

    let step = StepId::new(0, 0);
    let drafts = vec![
        EventDraft {
            at: Timestamp(2),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        },
        EventDraft {
            at: Timestamp(2),
            body: EventBody::Journal(JournalEvent::StepStarted { step }),
        },
        EventDraft {
            at: Timestamp(2),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step,
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("run the tests")],
            })),
        },
        EventDraft {
            at: Timestamp(3),
            body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                hephaestus_events::AssistantMessage {
                    step,
                    content: vec![],
                    calls: vec![ToolCallRef {
                        id: ToolCallId::new("toolu_1"),
                        slot: 0,
                        name: "run_tests".to_string(),
                        args: serde_json::Value::Null,
                    }],
                    stop_reason: StopReason::ToolUse,
                    source_deltas: vec![],
                },
            )),
        },
    ];
    store
        .append(&session, &drafts)
        .expect("append the declared-but-undispatched call");
    session
}

/// Test 13 (brief): `raw` reaching a not-yet-served seam. `turn/submit`, sent by hand with a
/// real session id and a real id, prints `-32000 not_yet_served` and the loop continues — the
/// next command still runs.
#[test]
fn raw_reaches_a_not_yet_served_seam() {
    let db_path = unique_temp_path("raw-not-yet-served", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    run_step(
        &mut harness,
        &mut state,
        &clock,
        "new /w/proj none\n",
        &mut output,
    )
    .expect("new");
    let session = state
        .session()
        .expect("`new` sets the current session")
        .as_str()
        .to_string();

    let raw = format!(
        "raw {{\"jsonrpc\":\"2.0\",\"id\":999,\"method\":\"turn/submit\",\"params\":{{\"session\":\"{session}\",\"content\":[]}}}}\n"
    );
    let mut script = raw;
    script.push_str("context\nquit\n");
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("-32000"), "{text}");
    assert!(text.contains("not_yet_served"), "{text}");
    // The loop continued: `context` after the raw probe still produced its own output.
    assert!(text.contains("replace_generation"), "{text}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// Test 14 (brief): `raw` reaching the envelope rejection. `"jsonrpc":"1.0"` prints `-32600`,
/// exercising Task 1's ruling through the full stack (parse -> transport -> `Connection`).
#[test]
fn raw_reaches_the_envelope_rejection() {
    let db_path = unique_temp_path("raw-envelope", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = "raw {\"jsonrpc\":\"1.0\",\"id\":100,\"method\":\"session/list\",\"params\":{\"limit\":10,\"cwd\":null}}\ncontext\nquit\n";
    // `context` here has no session (none was ever created) — it is only present to prove the
    // loop kept running after the raw probe, via its own local "no current session" message
    // rather than a wire round trip.
    let result = run_step(&mut harness, &mut state, &clock, script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("-32600"), "{text}");
    assert!(
        text.contains("bad_frame") || text.contains("JSON-RPC"),
        "{text}"
    );
    assert!(text.contains("no current session"), "{text}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// Test 15 (brief): after the REPL finishes, the joined server thread returns `Ok(())` — no
/// leaked thread, no deadlock on shutdown. Every other test in this file already asserts this
/// via `shut_down_and_assert_clean`; this one isolates the property with the smallest possible
/// script (immediate EOF) so a regression here cannot hide behind a busier scenario.
#[test]
fn server_thread_exits_on_eof() {
    let db_path = unique_temp_path("clean-shutdown", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    // Empty script: `run` hits EOF on its very first read and returns immediately.
    let result = run_step(&mut harness, &mut state, &clock, "", &mut output);
    assert!(result.is_ok(), "{result:?}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}
