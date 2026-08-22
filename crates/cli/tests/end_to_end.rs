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
use hephaestus_cli::session::{Clock, FixedClock, ReplState};
use hephaestus_events::{
    ContentBlock, EventBody, JournalEvent, Preamble, SessionId, StepId, StopReason, SurfaceEvent,
    SystemPrompt, Timestamp, ToolCallId, ToolCallRef, TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_protocol::EventDraft;
use hephaestus_server::{
    CoreSystemClock, EchoIngredients, Server, SessionStore, SystemClock, serve,
};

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
        // Task 10 (core plan): `turn/submit` is `served` and does something real —
        // `EchoIngredients` is the seam that lets these tests exercise a genuine turn round
        // trip without this (boundary-restricted) crate depending on
        // `hephaestus-core`/`providers`/`tools` directly (see
        // `hephaestus_server::EchoIngredients`'s doc). Task 9 (server-split-plan): the
        // production `server_for` now constructs `Server::with_controls` for every
        // subcommand (spec §6.4.6's construction-decides rule), so this harness does too —
        // the handshake these tests read advertises `v1_with_controls`, exactly as a real
        // `hephaestus repl` does.
        let mut server =
            Server::with_controls(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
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

    // Task 10: `turn/submit` now runs a real `core::Agent` turn against `EchoIngredients`, and
    // `Agent::new` builds a real sandbox root from `cwd` — it must be an existing, absolute
    // directory (`hephaestus_sandbox::SandboxPolicy::new`'s `RootUnresolvable`), unlike the
    // pre-Task-10 fabricated path where `cwd` was never touched.
    let script = format!(
        "new {} claude-opus-5\nsay fix the failing test\ncontext\nseq 4\nexport {}\nquit\n",
        std::env::temp_dir().display(),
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

/// Test 11 (brief): `watch` then `say` — the `··` notification lines for the turn's appended
/// events must appear in the output BEFORE the `turn submitted` response line. Pins the
/// server's streaming contract (server spec §6.2) from the client side, through a REAL
/// `turn/submit` (Task 10) rather than the pre-`core` fabricated `log/append`: the exact event
/// count is `core`'s to decide (`TurnStarted`/`StepStarted`/`UserMessage`/`AssistantMessage`/
/// `StepEnded`/`TurnEnded`/a latency `Metric`, at minimum), so this asserts the ORDERING
/// property rather than a hardcoded seq range.
#[test]
fn subscription_notifications_arrive_before_the_response() {
    let db_path = unique_temp_path("notif-order", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!(
        "new {} none\nwatch\nsay fix the failing test\nquit\n",
        std::env::temp_dir().display()
    );
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    let submitted_at = text
        .find("turn submitted")
        .unwrap_or_else(|| panic!("missing 'turn submitted' line: {text}"));
    let notification_positions: Vec<usize> = text.match_indices("·· ").map(|(i, _)| i).collect();
    assert!(
        notification_positions.len() >= 2,
        "expected at least the turn's own events to stream (beyond the subscribe replay): {text}"
    );
    // Every `··` notification — the subscribe's historical replay AND the turn's own live
    // events alike — must precede the response that reports the turn as submitted: a
    // subscriber must never see a response citing a `Seq` it has not been shown yet.
    for &at in &notification_positions {
        assert!(
            at < submitted_at,
            "a '··' notification at {at} must precede 'turn submitted' at {submitted_at}: {text}"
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
/// `create_session` plus a raw `log/append` of a `Preamble`, standing in for what
/// `session/create` appends server-side since Task 10), a `TurnStarted`/`StepStarted`, a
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
        .append(
            &session,
            &[EventDraft {
                at: Timestamp(1),
                body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                    system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                    tools: Vec::new(),
                })),
            }],
        )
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

/// Plan test 7: `new`, `say`, over the real pipe topology — asserting the REPL's `say` took
/// the `turn/submit` branch (capability-driven, cli spec §3.3) rather than fabricating a
/// five-event batch. This is the capability branch written in the cli pass (`say_uses_
/// turn_submit_when_served`, tested against a scripted `Connection`) finally firing against a
/// REAL `Server` with `TurnExecution` served (Task 10).
#[test]
fn end_to_end_repl_turn() {
    let db_path = unique_temp_path("repl-turn", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    assert!(
        capabilities.serves(hephaestus_protocol::Capability::TurnExecution),
        "the real server must advertise TurnExecution as served"
    );
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!(
        "new {} claude-opus-5\nsay fix the failing test\nquit\n",
        std::env::temp_dir().display()
    );
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(
        text.contains("turn submitted"),
        "expected the turn/submit branch to fire: {text}"
    );
    assert!(
        !text.contains("pre-core: fabricating turn structure"),
        "must not fall back to the fabrication branch once TurnExecution is served: {text}"
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// Test 13 (brief), EXPECTATION AMENDED by server-split-plan Task 9 (the
/// `bad_nested_enum_value_...` precedent — spec §6.4.4/§6.4.6 re-ruled the behavior): as
/// written, `turn/steer` by `raw` hit the capability gate (`-32000 not_yet_served`) because
/// `Steering` was unserved. The harness now runs the production `with_controls` construction
/// (Task 9), which SERVES `Steering` — so the same idle steer routes past the gate and
/// answers spec §6.4.4's idle row instead: `-32008 no_active_turn`, typed, never an
/// idempotent success. The seam still proven: a raw control frame reaches dispatch through
/// the full stack, is answered with its typed error, and the loop continues. (The
/// not-yet-served refusal itself remains covered at the dispatch layer, where bare servers
/// still advertise `v1_without_loop`.)
#[test]
fn raw_control_frame_reaches_its_typed_idle_error() {
    let db_path = unique_temp_path("raw-not-yet-served", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    // pw-cwd-fix: the REPL now resolves `new`'s cwd via `std::fs::canonicalize` before sending
    // `session/create` (crates/cli/src/repl.rs), so a placeholder like the old "/w/proj" (which
    // doesn't exist on disk) no longer round-trips — same real-directory convention the other
    // end-to-end tests here already use (see `full_session_over_real_pipes`).
    let script = format!("new {} none\n", std::env::temp_dir().display());
    run_step(&mut harness, &mut state, &clock, &script, &mut output).expect("new");
    let session = state
        .session()
        .expect("`new` sets the current session")
        .as_str()
        .to_string();

    let raw = format!(
        "raw {{\"jsonrpc\":\"2.0\",\"id\":999,\"method\":\"turn/steer\",\"params\":{{\"session\":\"{session}\",\"channel\":\"steer\",\"drain\":\"all\",\"content\":[]}}}}\n"
    );
    let mut script = raw;
    script.push_str("context\nquit\n");
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    assert!(text.contains("-32008"), "{text}");
    assert!(text.contains("no_active_turn"), "{text}");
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
