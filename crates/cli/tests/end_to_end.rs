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

use std::io::{BufRead, BufReader, Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::{ChildStdout, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hephaestus_cli::connection::{ClientError, Connection};
use hephaestus_cli::repl;
use hephaestus_cli::session::{Clock, FixedClock, ReplState};
use hephaestus_cli::state;
use hephaestus_events::{
    ContentBlock, EventBody, JournalEvent, Preamble, SessionId, StepId, StopReason, SurfaceEvent,
    SystemPrompt, Timestamp, ToolCallId, ToolCallRef, TurnId, TurnTrigger, UserMessage, UserOrigin,
};
use hephaestus_gateway::auth::Secret;
use hephaestus_gateway::client;
use hephaestus_gateway::config as gateway_config;
use hephaestus_gateway::registry as gateway_registry;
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
            Server::with_ingredients(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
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
///
/// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20, concurrent-turns.md §2.2, §4.1,
/// §4.2, §8.1):* `turn/submit` now answers `Response::TurnSubmitted` at ACCEPTANCE, before the
/// turn's own append even lands (Task 3/4's own acceptance-time response, reachable here for
/// the first time now that this harness's `serve` threads every turn —
/// `Server::enable_turn_threads`'s own doc). `say` immediately followed by `context` used to
/// work because dispatch answered `turn/submit` only once the turn genuinely finished; today
/// that guarantee is gone, and `context` sent right after would race the turn thread's own
/// store round trips rather than prove anything about the FINISHED turn (`crates/server/src/
/// transport.rs`'s own `dispatch_loop` answers every non-control request immediately, with
/// nothing left to defer it behind — concurrent-turns.md §4.4). The fix `watch`es the session
/// before `say`, then blocks on real `wait` frames (`Connection::wait_notifications`, one
/// notification at a time, no hardcoded count — `subscription_notifications_arrive_after_the_
/// acceptance_response`'s own docstring makes the identical "core's event count, not this
/// test's" argument) until the durable `journal/turn_ended` line actually streams, and only
/// THEN runs `context`/`seq`/`export` — on the very same connection, so no reconnect and no
/// risk of the still-running turn being aborted by this connection disconnecting early (spec
/// §1.8 Ruling A8: the *last* connection leaving mid-turn aborts it).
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
        "new {} claude-opus-5\nwatch\nsay fix the failing test\n",
        std::env::temp_dir().display(),
    );
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    // Drain real `wait` frames, one notification at a time, until the turn's own durable close
    // streams — the ordering property `subscription_notifications_arrive_after_the_acceptance_
    // response` pins from the other side, used here as the synchronization primitive it implies
    // rather than merely asserted on. Bounded, not an infinite loop: `core`'s own event list for
    // a one-step echo turn is small and fixed (TurnStarted/StepStarted/UserMessage/
    // AssistantMessage/StepEnded/TurnEnded/a latency Metric, per that same test's own doc), so
    // 20 is generous headroom, not a guess at the exact count.
    let mut waited = 0;
    while !String::from_utf8_lossy(&output).contains("journal/turn_ended") {
        assert!(
            waited < 20,
            "the turn never closed after {waited} notifications: {}",
            String::from_utf8_lossy(&output)
        );
        let result = run_step(&mut harness, &mut state, &clock, "wait\n", &mut output);
        assert!(result.is_ok(), "{result:?}");
        waited += 1;
    }

    // Only now — the turn durably over — does asking for its context/seq/export mean anything.
    let script = format!("context\nseq 4\nexport {}\nquit\n", export_path.display());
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

/// A minimal, structurally valid 1x1 PNG — the same bytes `server::dispatch`'s own
/// `blob/put` tests use, so this crate's e2e round trip proves the same real ingest path
/// (`server::blob::probe`) rather than a byte string this crate invented and hoped would pass.
const TEST_PNG_1X1: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x3a, 0x7e, 0x9b,
    0x55, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60, 0x00, 0x00, 0x00,
    0x02, 0x00, 0x01, 0xe5, 0x27, 0xde, 0xfc, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
    0x42, 0x60, 0x82,
];

/// Task 19 test 4: `blob put <path>` then `blob get <hash>`, over the real topology (a real
/// `Server`, a real temp-file `SessionStore`) — the REPL is the conformance tool for a `Blobs`
/// method the TUI never calls (Ruling B3a), so this is the one place in the whole workspace
/// that proves `blob/put`'s stored hash actually resolves via `blob/get` end to end, through
/// this crate's own base64 encoder (`repl::base64_encode`) and the server's real decoder.
#[test]
fn repl_blob_put_then_get_round_trips_over_the_wire() {
    let db_path = unique_temp_path("blob-round-trip", "db");
    let image_path = unique_temp_path("blob-round-trip-image", "png");
    std::fs::write(&image_path, TEST_PNG_1X1).expect("write the fixture image");

    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    assert!(
        capabilities.serves(hephaestus_protocol::Capability::Blobs),
        "this harness's server advertises Blobs served, like every real build does"
    );
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!("blob put {}\nquit\n", image_path.display());
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).expect("utf8 output");
    assert!(
        text.contains("stored ") && text.contains("image/png 1x1"),
        "expected a `stored <hash> — image/png 1x1, N bytes` line: {text}"
    );
    let hash = text
        .find("stored ")
        .map(|at| &text[at + "stored ".len()..])
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("missing the stored hash in: {text}"))
        .to_string();
    let stored_size: u64 = text
        .find("image/png 1x1, ")
        .map(|at| &text[at + "image/png 1x1, ".len()..])
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("missing the byte count in: {text}"));
    assert_eq!(
        stored_size,
        TEST_PNG_1X1.len() as u64,
        "the server-reported size must match the fixture's real byte length: {text}"
    );

    shut_down_and_assert_clean(harness);

    // A SECOND connection against the SAME database — `blob/get` fetches by content address,
    // not by session, so the hash from the `put` above must resolve here even though nothing
    // ties this connection to the one that stored it (spec §2.3: blobs are content-addressed,
    // not scoped to any one session).
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();
    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let script = format!("blob get {hash}\nquit\n");
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).expect("utf8 output");
    // Ruling B3a: the metadata and the byte count, never the bytes — the fixture's own base64
    // (`aGVsbG8=`-style short strings never appear at this size, but the point stands
    // structurally) must not appear anywhere in this output.
    assert!(
        text.contains(&format!("blob {hash} — image/png 1x1, {stored_size} bytes")),
        "expected the SAME metadata `blob/put` reported: {text}"
    );
    // Ruling B3a: the metadata and the byte count, never the bytes. Checked against the
    // fixture's OWN known base64 encoding (computed independently, not via this crate's
    // encoder) rather than a generic "data" substring check, which would misfire on an
    // unrelated word like "database".
    const TEST_PNG_1X1_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR42mNgAAAAAgAB5Sfe/AAAAABJRU5ErkJggg==";
    assert!(
        !text.contains(TEST_PNG_1X1_BASE64),
        "the REPL must never print the base64 payload for `blob get`: {text}"
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
    let _ = std::fs::remove_file(&image_path);
}

/// Test 11 (brief): `watch` then `say` — the `··` notification lines for the turn's appended
/// events must appear in the output AFTER the `turn submitted` response line now.
///
/// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20, concurrent-turns.md §4.1, §4.2,
/// §8.1):* the exact inverse of this test's original claim. `turn/submit` now answers
/// `Response::TurnSubmitted` at ACCEPTANCE (Task 3/4's own acceptance-time response, reachable
/// here for the first time now that this harness's `serve` threads every turn —
/// `Server::enable_turn_threads`'s own doc), so the response is the FIRST frame this
/// connection reads for `say`, strictly before the turn's own live events stream at all — a
/// subscriber now sees the acceptance response BEFORE any `Seq` from the turn it accepted, the
/// mirror image of the old claim. Renamed from `subscription_notifications_arrive_before_the_
/// response`; the substance this test pins is unchanged (the turn's own `TurnStarted`/
/// `TurnEnded` still stream, in order, over the SAME subscription) — only the ordering
/// relative to the response inverts, exactly the correction `crates/server/src/transport.rs`'s
/// `turn_events_stream_mid_turn_after_the_acceptance_response` (née `..._before_the_response`)
/// made for the server-side sibling of this same claim. The exact event count is still `core`'s
/// to decide — this checks the two named anchors (`TurnStarted`, `TurnEnded`) rather than a
/// hardcoded seq range, same discipline as before.
///
/// *Sequencing fix (2026-09-20):* the drain loop below now runs through `journal/
/// workspace_snapshotted`, not `journal/turn_ended` — see the loop's own comment. Stopping at
/// `turn_ended` left the turn's own trailing tail (`journal/metric`, then
/// `journal/workspace_snapshotted`, appended by dispatch reacting to `Inbound::TurnFinished`)
/// still in flight when `shut_down_and_assert_clean` dropped the client's reader, which could
/// lose the race and fail `serve` with a documented, ordinary broken-pipe `ServeError` — a test
/// sequencing gap, not a `transport::serve` defect (see `crates/server/tests/streaming_e2e.rs`'s
/// `full_lifecycle_streams_controls_and_closes_cleanly`, which already drained this exact tail).
#[test]
fn subscription_notifications_arrive_after_the_acceptance_response() {
    let db_path = unique_temp_path("notif-order", "db");
    let mut harness = start_server(&db_path);
    let mut output: Vec<u8> = Vec::new();

    let capabilities = repl::handshake(&mut harness.conn, &mut output).expect("handshake");
    let mut state = ReplState::new(capabilities);
    let clock = FixedClock::new(1_700_000_000_000);

    let script = format!(
        "new {} none\nwatch\nsay fix the failing test\n",
        std::env::temp_dir().display()
    );
    let result = run_step(&mut harness, &mut state, &clock, &script, &mut output);
    assert!(result.is_ok(), "{result:?}");

    let submitted_at = String::from_utf8_lossy(&output)
        .find("turn submitted")
        .unwrap_or_else(|| {
            panic!(
                "missing 'turn submitted' line: {}",
                String::from_utf8_lossy(&output)
            )
        });

    // Drain real `wait` frames, one notification at a time, until the turn's own durable close
    // streams — see `full_session_over_real_pipes`'s identical loop for why this is bounded,
    // not a hardcoded count: `core`'s own event list for a one-step echo turn is small and
    // fixed, and 20 is generous headroom, not a guess at the exact count.
    //
    // `journal/turn_ended` is NOT the last frame this turn owes the connection — two more are
    // still in flight once it streams, the same tail `crates/server/tests/streaming_e2e.rs`'s
    // `full_lifecycle_streams_controls_and_closes_cleanly` names and drains explicitly:
    // `journal/metric` (`core::turn::run_turn` appends `Latency{TurnTotal}` immediately after
    // `TurnEnded`, over the turn thread's own append) and `journal/workspace_snapshotted`
    // (appended by DISPATCH itself, reacting to that same turn thread's `Inbound::TurnFinished`
    // — `Server::handle_turn_finished`'s `TurnOutcome::Ended` arm, `crates/server/src/
    // dispatch.rs`). Stopping the drain at `turn_ended` — as this test did before — leaves that
    // tail still in flight when `shut_down_and_assert_clean` below drops the client's reader:
    // dispatch's own `WorkspaceSnapshotted` append (or the writer thread's attempt to write it)
    // can lose the race against the now-closed pipe and fail with a broken-pipe `ServeError`,
    // which is real, documented `serve` behavior (`ServeError::Io`'s own doc: a write racing a
    // disconnected reader surfaces here, for `main` to map to a clean exit) rather than a defect
    // in `transport::serve` — the fix belongs in this test's own sequencing, draining the SAME
    // tail `full_lifecycle_streams_controls_and_closes_cleanly` does before ending the
    // connection. Draining through `workspace_snapshotted` (the later of the two) proves both
    // arrived, since one dispatch thread preserves send order.
    let mut waited = 0;
    while !String::from_utf8_lossy(&output).contains("journal/workspace_snapshotted") {
        assert!(
            waited < 20,
            "the turn's own trailing tail never streamed after {waited} notifications: {}",
            String::from_utf8_lossy(&output)
        );
        let result = run_step(&mut harness, &mut state, &clock, "wait\n", &mut output);
        assert!(result.is_ok(), "{result:?}");
        waited += 1;
    }
    let result = run_step(&mut harness, &mut state, &clock, "quit\n", &mut output);
    assert!(result.is_ok(), "{result:?}");

    let text = String::from_utf8(output).unwrap();
    let turn_started_at = text
        .find("journal/turn_started")
        .unwrap_or_else(|| panic!("missing a 'journal/turn_started' notification line: {text}"));
    let turn_ended_at = text
        .find("journal/turn_ended")
        .unwrap_or_else(|| panic!("missing a 'journal/turn_ended' notification line: {text}"));
    // The turn's own close streamed only once — `wait`'s own loop above already proved it
    // arrived at all; this proves where, relative to the response and to its own start.
    assert!(
        turn_started_at > submitted_at,
        "'journal/turn_started' at {turn_started_at} must follow 'turn submitted' at \
         {submitted_at}: {text}"
    );
    assert!(
        turn_ended_at > turn_started_at,
        "'journal/turn_ended' at {turn_ended_at} must follow 'journal/turn_started' at \
         {turn_started_at}: {text}"
    );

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

// =============================================================================================
// `hephaestus serve --listen ws://…` (gateway-crate.md §8.1, §6.5; plan Task 14, tests 3-5).
//
// Everything above this point drives `repl`/`Connection` directly against `hephaestus_cli`'s
// LIBRARY (this crate's own doc: "needs this crate compiled as a library to reach
// repl::run/repl::handshake directly rather than shelling out to the built binary"). The tests
// below are the "shelling out" half that doc names: `main.rs`'s `run_serve`/`spawn_daemon` are
// private to the `[[bin]]` target and therefore invisible here (a `tests/*.rs` file links only
// the library target) — process-level behavior (real exit codes, a real registry file, a real
// two-daemon race) can only be observed by running the actual compiled `hephaestus` binary as a
// subprocess, via Cargo's own `CARGO_BIN_EXE_hephaestus` (documented to be set for integration
// tests; verified empirically while designing this suite that it is NOT set for a bin target's
// own inline `#[cfg(test)]` module, which is why `main.rs`'s own test 6 uses a different
// technique — see that test's doc). This file's existing tests above are untouched by this
// task (plan Task 14's own "byte-identical" completion criterion): only this section is new.
// =============================================================================================

/// Blocks on `reader.read_line`, bounded by `deadline` (Global Constraint 15 / this crate's
/// own `crates/tui/tests/end_to_end.rs`-stated discipline: "loud deadlines instead of silent
/// hangs" — no `thread::sleep`, no polling anywhere). `ChildStdout` has no `set_read_timeout`
/// the way `TcpStream` does, so a background thread plus `mpsc::Receiver::recv_timeout` is the
/// std-only way to bound the read at all. Every caller below expects the daemon to print its
/// ready line, so a timeout, an I/O error, or an EOF with no line up front IS the test failure
/// — panicking here (rather than returning an `Option`) is what makes that failure loud
/// instead of silently swallowed. Hands the SAME `BufReader` back on success so a caller can
/// keep reading from exactly where this call left off, with no byte ever at risk of being
/// dropped inside an intermediate buffer that gets thrown away.
fn read_ready_line_or_panic(
    reader: BufReader<ChildStdout>,
    deadline: Duration,
) -> (String, BufReader<ChildStdout>) {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = reader;
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|n| (n, line));
        let _ = tx.send((result, reader));
    });
    match rx.recv_timeout(deadline) {
        Ok((Ok((n, line)), reader)) if n > 0 => (line, reader),
        Ok((Ok(_), _)) => panic!("the daemon closed stdout (EOF) before printing a ready line"),
        Ok((Err(e), _)) => panic!("reading the daemon's ready line failed: {e}"),
        Err(_) => panic!("timed out after {deadline:?} waiting for the daemon's ready line"),
    }
}

/// Reads whatever arrives on `reader` until EOF, bounded by `deadline` — used after killing a
/// daemon to prove nothing further was written to stdout after the ready line (test 5). Same
/// bounded-read shape and same "panic rather than swallow" reasoning as
/// [`read_ready_line_or_panic`]: a timeout here must not read as "nothing more arrived" when
/// really the wait just gave up.
fn read_remaining_with_deadline(reader: BufReader<ChildStdout>, deadline: Duration) -> Vec<u8> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = reader;
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx.recv_timeout(deadline)
        .unwrap_or_else(|_| panic!("timed out after {deadline:?} waiting for stdout to close"))
}

/// The exact path `hephaestus_gateway::registry::publish` writes a `cwd`'s record to (spec
/// §6.1) — reconstructed here, rather than exposed by the library, so this test can assert
/// "the winner's record is byte-for-byte untouched" against the very file the daemon wrote.
fn registry_record_path(state_dir: &Path, cwd: &Path) -> PathBuf {
    state_dir.join("daemons").join(format!(
        "{}.json",
        gateway_registry::key_for_cwd(&cwd.to_string_lossy())
    ))
}

/// spec §6.5 step 6's exact ready-line prefix for a loopback-IPv4 daemon (this suite only ever
/// asks for `--listen ws://127.0.0.1:0`) — mirrored from `crates/cli/src/main.rs`'s own
/// `READY_LINE_PREFIX`, but necessarily a SEPARATE definition: this file links
/// `hephaestus_cli`'s LIBRARY target only (this file's own module doc, above), and `main.rs`'s
/// constant lives in the `[[bin]]` target, which has no importable surface from an integration
/// test at all, regardless of visibility keyword. One definition here, read by both of this
/// file's own sites, is the most this crate boundary allows — see `main.rs`'s own doc on
/// `READY_LINE_PREFIX` for the rest of this story.
const DAEMON_READY_PREFIX: &str = "hephaestus-daemon ready ws://127.0.0.1:";

/// Kills the wrapped daemon and best-effort-removes its db/state-dir on drop — including when
/// the drop happens because an assertion panicked partway through the test (a panic unwinds
/// through `Drop` by default; `cargo test`'s harness catches each test's panic rather than
/// aborting the whole process, so without a guard a failing assertion below would leave the
/// daemon it just spawned running forever, still holding its port and its `--db` file — S8,
/// adversarial review 2026-08-24: three were observed alive for over three minutes). Modeled on
/// `crates/gateway/src/lib.rs`'s own `OnDrop` — the same "cleanup happens no matter how this
/// function returns" idea — but written fresh here rather than imported: `cli`'s tests may
/// depend on `gateway`'s public library surface, never its internals, and `OnDrop` there is not
/// even `pub`.
struct DaemonGuard {
    child: std::process::Child,
    db_path: PathBuf,
    state_dir: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove_db(&self.db_path);
        let _ = std::fs::remove_dir_all(&self.state_dir);
    }
}

/// Test 3 (plan Task 14, spec §8.1): an invalid `--listen` value exits `FAILURE` with spec
/// §8.1's own error text on stderr, and — the point of the test — opens no store and binds no
/// socket, so a typo'd `--listen` value can never create a database or publish a registry
/// record. `ws://example.com:80` is spec §8.1's own worked example for the refusal text, and
/// Amendment A23 additionally requires it to name DNS by name.
///
/// *Extended by state-dir.md §4 (state-dir-plan.md T4):* the same refusal must not create the
/// project's state folder either. `projects/` is now what a daemon prepares before it binds, so
/// "a typo must never create a database" (`run_serve`'s own doc) has to cover it too: `--listen`
/// is parsed before anything resolves or prepares a folder, and this pins that ordering.
#[test]
fn invalid_listen_value_opens_no_store_and_no_socket() {
    let db_path = unique_temp_path("bad-listen", "db");
    let state_dir = unique_temp_path("bad-listen-state", "dir");

    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://example.com:80")
        .arg("--db")
        .arg(&db_path)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn hephaestus serve");

    assert_eq!(output.status.code(), Some(1), "{output:?}");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("ws://example.com:80"), "{stderr}");
    assert!(stderr.contains("stdio://"), "{stderr}");
    assert!(stderr.contains("ws://IP:PORT"), "{stderr}");
    assert!(stderr.contains("DNS"), "{stderr}");

    assert!(
        output.stdout.is_empty(),
        "an invalid --listen must never reach the ready line: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !db_path.exists(),
        "an invalid --listen must never create the database file"
    );
    assert!(
        !state_dir.join("daemons").exists(),
        "an invalid --listen must never bind a socket or publish a registry record"
    );
    assert!(
        !state_dir.join("projects").exists(),
        "an invalid --listen must never create the project's state folder (state-dir.md §4)"
    );
}

/// Test 4 (plan Task 14, spec §6.5 step 3): a real two-process race over a shared, temp
/// `HEPH_STATE_DIR` and the ambient test-process cwd (shared by both children by default,
/// since neither `Command` overrides `current_dir` — exactly what makes them collide on the
/// same registry key). The second `serve` for the same cwd exits exactly
/// `EXIT_DAEMON_EXISTS`, prints no ready line, and — the property spec §6.5 step 3 exists for
/// — never touches the first daemon's already-published registry record, compared
/// byte-for-byte before and after. The loser's exit code is read from a real `Child`'s
/// `Output::status` (`Child::wait` under the hood via `Command::output`), not inferred.
#[test]
fn second_serve_for_the_same_cwd_exits_daemon_exists_and_leaves_the_first_record_untouched() {
    let db_path = unique_temp_path("race-db", "db");
    // S2 (adversarial review 2026-08-24): a DISTINCT db for the loser. The registry key is
    // `cwd`-only (`hephaestus_gateway::registry::key_for_cwd`), so this does not weaken the
    // race — both processes still collide on the same `hard_link` — but it makes "the loser
    // must never open SQLite" (spec §6.5 step 3's whole mutual-exclusion guarantee) an
    // observable property instead of an invisible one: reusing the winner's `--db`, as this
    // test did before, means even a loser that DID open the store leaves no trace, because the
    // file already exists either way. Mutation-tested: swapping `open_store` ahead of
    // `Listener::bind` inside `run_serve_ws` left this exact test green when it shared the
    // winner's db, and fails it once the loser has its own.
    let loser_db_path = unique_temp_path("race-db-loser", "db");
    let state_dir = unique_temp_path("race-state", "dir");

    let mut winner = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(&db_path)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the winner");

    let winner_stdout = BufReader::new(winner.stdout.take().expect("piped stdout"));
    // Guards the winner from here on: every assertion below can panic, and without this the
    // daemon it just spawned would keep running with nothing left to kill it (S8).
    let _winner_guard = DaemonGuard {
        child: winner,
        db_path: db_path.clone(),
        state_dir: state_dir.clone(),
    };

    let (ready_line, _reader) =
        read_ready_line_or_panic(winner_stdout, gateway_config::DAEMON_START_TIMEOUT);
    assert!(
        ready_line.starts_with(DAEMON_READY_PREFIX),
        "{ready_line:?}"
    );

    let cwd = std::fs::canonicalize(std::env::current_dir().expect("current dir"))
        .expect("canonicalize current dir");
    let record_path = registry_record_path(&state_dir, &cwd);
    let record_before =
        std::fs::read(&record_path).expect("winner must have published a registry record");

    let loser_output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(&loser_db_path)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn the loser");

    assert_eq!(
        loser_output.status.code(),
        Some(i32::from(gateway_config::EXIT_DAEMON_EXISTS)),
        "stderr: {}",
        String::from_utf8_lossy(&loser_output.stderr)
    );
    assert!(
        loser_output.stdout.is_empty(),
        "the loser must never print a ready line: {:?}",
        String::from_utf8_lossy(&loser_output.stdout)
    );
    assert!(
        !loser_db_path.exists(),
        "spec §6.5 step 3: the loser exits on EEXIST BEFORE opening the store, so its own \
         --db must never be created — {loser_db_path:?}"
    );

    let record_after =
        std::fs::read(&record_path).expect("the winner's record must still be there");
    assert_eq!(
        record_before, record_after,
        "the loser must never touch the winner's registry record"
    );

    remove_db(&loser_db_path);
}

/// Test 5 (plan Task 14, spec §6.5 steps 5-6, Amendment A2/A3): the ready line is exactly one
/// line matching `hephaestus-daemon ready ws://127.0.0.1:<port>`, and nothing further ever
/// arrives on stdout for the rest of the daemon's life — read to EOF with a deadline after
/// killing it, so "silence" is proven (the read actually completes with zero bytes) rather
/// than assumed (a read that simply never returned would be indistinguishable from silence
/// without the deadline forcing the question).
#[test]
fn ready_line_is_exact_and_stdout_stays_silent_for_the_daemons_lifetime() {
    let db_path = unique_temp_path("ready-line-db", "db");
    let state_dir = unique_temp_path("ready-line-state", "dir");

    let mut child = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(&db_path)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the daemon");

    let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
    // Guards the daemon from here on: every assertion below can panic, and without this a
    // failing one would leave it running with nothing left to kill it (S8, adversarial review
    // 2026-08-24).
    let mut guard = DaemonGuard {
        child,
        db_path: db_path.clone(),
        state_dir: state_dir.clone(),
    };

    let (ready_line, reader) =
        read_ready_line_or_panic(stdout, gateway_config::DAEMON_START_TIMEOUT);

    assert_eq!(
        ready_line.matches('\n').count(),
        1,
        "expected exactly one line: {ready_line:?}"
    );
    let port_str = ready_line
        .trim_end_matches('\n')
        .strip_prefix(DAEMON_READY_PREFIX)
        .unwrap_or_else(|| panic!("unexpected ready line shape: {ready_line:?}"));
    port_str
        .parse::<u16>()
        .unwrap_or_else(|_| panic!("ready line's port did not parse: {ready_line:?}"));

    // Deliberate mid-test kill (not cleanup — the guard owns that): stdout must close so the
    // read-to-EOF below can observe silence rather than hang.
    let _ = guard.child.kill();
    let rest = read_remaining_with_deadline(reader, gateway_config::DAEMON_START_TIMEOUT);
    assert!(
        rest.is_empty(),
        "the daemon must never write to stdout again after the ready line: {:?}",
        String::from_utf8_lossy(&rest)
    );
}

/// mcp-plan.md Task 16's second finding: a FRESH `HEPH_STATE_DIR` (this test's own — never
/// pre-created, exactly like every other test in this section) plus `--mcp-config` used to
/// refuse to start at all. `hephaestus_gateway::registry`'s own bootstrap (`Listener::bind`,
/// reached before `server_for`'s `PinStore::open`) creates `HEPH_STATE_DIR` with a plain,
/// loose `fs::create_dir_all` — by design, since it only ever needs to tighten its OWN
/// `daemons/` subdirectory — but mcp.md §6.4 puts `mcp-approvals.json` DIRECTLY in that same
/// directory, so `PinStore::open`'s `LoosePermissions` refusal (deliberately unchanged by this
/// task: `crates/server/src/mcp_pins.rs`'s own doc) fired on every real daemon start that also
/// passed `--mcp-config`, on a fresh machine. `server_for`'s new `ensure_pins_dir_is_owner_only`
/// call is the fix under test here — a real subprocess, a real `--listen`, a real
/// `--mcp-config` file, proving the daemon reaches its ready line rather than exiting early.
#[test]
fn a_fresh_state_dir_with_an_mcp_config_starts() {
    let db_path = unique_temp_path("mcp-fresh-state-db", "db");
    let state_dir = unique_temp_path("mcp-fresh-state", "dir");
    assert!(
        !state_dir.exists(),
        "this test's own point is a HEPH_STATE_DIR that does not exist yet: {state_dir:?}"
    );
    let mcp_config_path = unique_temp_path("mcp-fresh-state-config", "json");
    // The server named here is never contacted (`mcp::pool::Pool` is lazy, mcp.md §5.1) — this
    // test is about the STATE DIRECTORY the pin store opens, not about a working MCP server, so
    // a command that does not exist is exactly as good as a real one for this purpose.
    std::fs::write(
        &mcp_config_path,
        r#"{"mcpServers": {"probe": {"command": "does-not-exist-and-is-never-run"}}}"#,
    )
    .expect("write a minimal --mcp-config file");

    let mut child = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(&db_path)
        .arg("--mcp-config")
        .arg(&mcp_config_path)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the daemon");

    let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
    let mut guard = DaemonGuard {
        child,
        db_path: db_path.clone(),
        state_dir: state_dir.clone(),
    };

    // The point of the test: this must NOT time out and must NOT be an early-exit stderr
    // message from a refused `PinStore::open` — it must be the real ready line.
    let (ready_line, _reader) =
        read_ready_line_or_panic(stdout, gateway_config::DAEMON_START_TIMEOUT);
    assert!(
        ready_line.starts_with(DAEMON_READY_PREFIX),
        "expected the real ready line, got: {ready_line:?}"
    );

    // The state directory itself — not a `daemons/` subdirectory — is what `PinStore::open`
    // checks (mcp.md §6.4: the pin file lives directly in it), so THIS is the mode
    // `ensure_pins_dir_is_owner_only` had to bring to `0700` for `PinStore::open` to accept it.
    use std::os::unix::fs::PermissionsExt;
    let state_dir_mode = std::fs::metadata(&state_dir)
        .expect("HEPH_STATE_DIR must exist once the daemon is up")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        state_dir_mode, 0o700,
        "HEPH_STATE_DIR must be owner-only once a PinStore-backed daemon has opened it"
    );
    let pin_file_mode = std::fs::metadata(state_dir.join("mcp-approvals.json"))
        .expect("PinStore::open must have created mcp-approvals.json")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(
        pin_file_mode, 0o600,
        "PinStore::open's own file mode (mcp_pins.rs's doc comment) must be unaffected by this fix"
    );

    let _ = guard.child.kill();
    let _ = std::fs::remove_file(&mcp_config_path);
}

// =============================================================================================
// `hephaestus gui` (gateway-crate.md §8.2, §6.5, §5.6; plan Task 15, test 3).
//
// Same "shelling out to the real binary" reasoning as the `serve --listen` section above:
// `run_gui`/`discover_or_start` are private to the `[[bin]]` target (this task's own decision-
// table tests, covering every branch with an INJECTED `Discovery` sequence, live in `main.rs`'s
// own `#[cfg(test)]` module instead — see that file). What can only be proven by running the
// real compiled binary is the thing this section tests: that two independent OS processes,
// racing on the same `hard_link`, really do converge on one daemon and one printed URL.
// =============================================================================================

/// Reads and decodes the registry record `gui`/`serve --listen` published for `cwd` under
/// `state_dir` — the same path [`registry_record_path`] names, decoded via the real
/// `hephaestus_gateway::registry::DaemonRecord` type (already `pub`, already `Deserialize`)
/// rather than hand-parsing JSON here. Lets a test recover the daemon's `pid` (to kill it in
/// cleanup — a `gui` invocation's own process has already exited by the time this runs, so
/// there is no `Child` handle left to kill it by, only what the registry itself names) without
/// depending on any of `main.rs`'s private items.
fn read_registry_record(state_dir: &Path, cwd: &Path) -> gateway_registry::DaemonRecord {
    let bytes = std::fs::read(registry_record_path(state_dir, cwd))
        .expect("the registry record must exist");
    serde_json::from_slice(&bytes).expect("the registry record must decode as a DaemonRecord")
}

/// [`DaemonGuard`]'s counterpart for a daemon `gui` started rather than one this test spawned
/// directly: `gui`'s own process exits as soon as it has printed the URL (spec §8.2 — it is not
/// the daemon, it only finds or starts one), so by the time a test can observe anything this
/// test process never held a `Child` for the actual long-lived daemon at all — only whatever
/// `pid` its registry record eventually names. Same "cleanup happens no matter how the test
/// returns, panic included" property as `DaemonGuard`, by the same `Drop` mechanism — but
/// constructed BEFORE anything is spawned (every assertion in the test that follows can panic,
/// this task's own failed first draft against the `open_daemons_dir` race below proved it: that
/// draft's guard was built only after several assertions had already run, and the very failure
/// it was reacting to left a daemon running with nothing left to kill it, S8-style) and reads
/// whatever registry record exists at DROP time, not at construction time, so it cleans up
/// correctly regardless of how early the test unwound. Killing by pid rather than by
/// `Child::kill` is safe here specifically because this test process is never the daemon's
/// parent (`gui` was, and by drop time `gui` has already exited), so there is no zombie to reap
/// on this side — the daemon's re-parented owner (init/launchd) reaps it once `kill -9` lands.
struct DaemonPidGuard {
    state_dir: PathBuf,
    cwd: PathBuf,
    project_dir: PathBuf,
    db_path: PathBuf,
}

impl Drop for DaemonPidGuard {
    fn drop(&mut self) {
        // Best-effort: read whatever the registry currently holds for `cwd`, if anything, and
        // kill that pid. A record that never got published (an early panic before either `gui`
        // invocation even started a daemon) or that already decoded successfully is both fine —
        // there is simply nothing to kill in the first case.
        if let Ok(bytes) = std::fs::read(registry_record_path(&self.state_dir, &self.cwd))
            && let Ok(record) = serde_json::from_slice::<gateway_registry::DaemonRecord>(&bytes)
        {
            let _ = Command::new("kill")
                .arg("-9")
                .arg(record.pid.to_string())
                .status();
        }
        remove_db(&self.db_path);
        let _ = std::fs::remove_dir_all(&self.project_dir);
        let _ = std::fs::remove_dir_all(&self.state_dir);
    }
}

/// Test 3 (plan Task 15, spec §6.5): two `hephaestus gui --no-open` invocations, spawned before
/// either is waited on so they genuinely race on the same `hard_link` rather than running
/// sequentially, in the SAME fresh temp cwd. No `--db`: both default to this folder's database
/// in the state folder (`$HEPH_STATE_DIR/projects/<key>/hephaestus.db`, state-dir.md §5) — the
/// ordinary "open this project twice" shape, unlike the `serve` race test above, which
/// deliberately gives the loser a DISTINCT db to prove it never opens SQLite. Here the point is
/// the opposite: both invocations name the SAME project, so they must coalesce onto the SAME
/// daemon and print the SAME URL — the whole reason the registry exists (spec §6.1). `--no-open`
/// keeps this test from trying to launch a real browser. (Since state-dir.md the two spawned
/// daemons also race to prepare `projects/` and `projects/<key>/` before either binds; the
/// loser's `AlreadyExists` on both must read as success, not as a failed start.)
///
/// `state_dir/daemons` is deliberately NOT pre-created: the race starts from a state directory
/// with no `daemons/` in it, which is what a fresh install actually looks like. An earlier draft
/// of this test did pre-create it, to work around a real bug this test found in
/// `hephaestus_gateway::registry::open_daemons_dir` — its `NotFound` arm called
/// `DirBuilder::create`, a plain non-recursive `mkdir`, with no handling for
/// `ErrorKind::AlreadyExists`, so of two racing invocations the loser exited 1 with
/// `<path-to-daemons>: File exists (os error 17)` on the very first run. That bug is now fixed
/// (`open_daemons_dir` retries into its own verification branch, and
/// `registry::tests::concurrent_bootstrap_of_a_missing_daemons_dir_does_not_lose_the_create_race`
/// pins it), so the workaround is gone with it — a test that pre-creates the directory is a test
/// that cannot see the bug, which is exactly how the bug survived to be found here by accident.
///
/// Doubles as a real-binary check of this task's test 4 (the fragment carries the secret, the
/// path is `/`): rather than a synthetic record, this asserts the shape of the URL the real
/// `hephaestus gui` printed, against the real secret the real daemon published.
#[test]
fn two_concurrent_gui_invocations_produce_one_daemon_and_the_same_url() {
    let project_dir = unique_temp_path("gui-race-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("gui-race-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    let cwd_str = cwd.to_string_lossy().into_owned();
    // Constructed before anything is spawned, precisely so that EVERY assertion below — exit
    // codes, matching URLs, a decodable registry record — can panic without leaking the daemon
    // this test is about to start (see `DaemonPidGuard`'s own doc for why this ordering matters
    // and does not merely look tidy).
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: state::default_db_path(&state_dir, &cwd_str),
    };

    let spawn_gui = || {
        Command::new(env!("CARGO_BIN_EXE_hephaestus"))
            .arg("gui")
            .arg("--no-open")
            .current_dir(&project_dir)
            .env("HEPH_STATE_DIR", &state_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn hephaestus gui")
    };

    // Both spawned before either is waited on: a real race, not two sequential runs.
    let child_a = spawn_gui();
    let child_b = spawn_gui();

    let output_a = child_a
        .wait_with_output()
        .expect("wait for gui invocation A");
    let output_b = child_b
        .wait_with_output()
        .expect("wait for gui invocation B");

    assert_eq!(
        output_a.status.code(),
        Some(0),
        "gui A must exit 0; stderr: {}",
        String::from_utf8_lossy(&output_a.stderr)
    );
    assert_eq!(
        output_b.status.code(),
        Some(0),
        "gui B must exit 0; stderr: {}",
        String::from_utf8_lossy(&output_b.stderr)
    );

    let url_a = String::from_utf8(output_a.stdout).expect("gui A stdout is utf8");
    let url_b = String::from_utf8(output_b.stdout).expect("gui B stdout is utf8");
    let url_a = url_a.trim();
    let url_b = url_b.trim();
    assert_eq!(
        url_a, url_b,
        "both invocations must print the SAME daemon's URL"
    );

    let record = read_registry_record(&state_dir, &cwd);

    // Test 4, against the real thing: the fragment carries the secret, and nothing before `#`
    // does — a future refactor that slipped the secret into a query string would fail this.
    let hash = url_a.find('#').expect("the url must carry a fragment");
    assert_eq!(
        &url_a[..hash],
        format!("http://{}/", record.endpoint.strip_prefix("ws://").unwrap()),
        "the path before the fragment must be exactly `/`"
    );
    assert!(
        !url_a[..hash].contains(&record.secret),
        "the secret must never appear before the fragment: {url_a:?}"
    );
    assert!(
        url_a[hash..].contains(&record.secret),
        "the secret must appear in the fragment: {url_a:?}"
    );

    // Exactly one registry record for this project: only the race's winner ever published one,
    // and the loser never overwrote it (spec §6.3's hard_link exclusion) — the `gui` process
    // that lost the race attached to the SAME entry instead (spec §6.5's client loop).
    let daemons_dir = state_dir.join("daemons");
    let record_count = std::fs::read_dir(&daemons_dir)
        .expect("daemons dir exists")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .count();
    assert_eq!(
        record_count, 1,
        "expected exactly one registry record for this project"
    );
}

/// Fix 2 (adversarial review 2026-08-25): `discover_or_start`'s own decision-table tests
/// (`main.rs`'s `#[cfg(test)]` module) inject a FAKE `remove_if_unchanged` closure for every
/// branch, including `Stale` — which proves the function's internal branching is correct but
/// never exercises the one thing [`run_gui`] actually wires together: the REAL
/// `registry::remove_if_unchanged`, bound to the REAL `state_dir`/`cwd_string` `run_gui`
/// itself computed (`crates/cli/src/main.rs`'s `run_gui`, the line binding
/// `|raw| registry::remove_if_unchanged(&state_dir, &cwd_string, raw)`). A wiring bug at
/// exactly that call site — replacing the closure with a no-op (`|_raw| Ok(())`), or swapping
/// which locally-computed string it captures (`&cwd_string` -> `&db_string`, the right
/// function called with the wrong key) — passes every existing test in this crate,
/// `cargo test -p hephaestus-cli` included (185 tests, 0 failures, checked by hand against
/// both mutations before this test existed), and ships a `hephaestus gui` that is
/// PERMANENTLY wedged for any project with a stale record: `discover` reports the identical
/// `Stale` entry on every attempt, `DISCOVERY_ATTEMPTS` (3) exhausts, and the process exits 1
/// forever — three `stale registry entry; removing it and retrying` lines on stderr, then
/// `could not reach or start a daemon … after 3 attempts`. This is the exact scenario
/// Amendment A33 exists for (a daemon whose registry record outlives it), so this test plants
/// that scenario directly — a record that decodes, whose `cwd`/`db` match this project
/// exactly (so `discover` does not classify it `Foreign`), and whose `endpoint` names a
/// definitely-closed port (so the liveness probe fails and it classifies `Stale`) — rather
/// than relying on a real daemon dying first.
#[test]
fn gui_recovers_from_a_genuinely_stale_registry_record() {
    let project_dir = unique_temp_path("gui-stale-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("gui-stale-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    // The exact string `run_gui` itself computes with no `--db` flag: `state::resolve_db`'s
    // default (`$HEPH_STATE_DIR/projects/<key>/hephaestus.db`, state-dir.md §5), passed through
    // `absolute_path`, which leaves an already-absolute, already-normalized path as it is. The
    // stale fixture's `db` field must match this byte-for-byte or `discover` reads it as
    // `Foreign`, not `Stale`.
    let db_path = state::default_db_path(&state_dir, &cwd.to_string_lossy());

    // Constructed before anything is spawned or published, for the same reason
    // `two_concurrent_gui_invocations_produce_one_daemon_and_the_same_url` above does this
    // first: every assertion below can panic, and this guard reads whatever registry record
    // exists at DROP time, not construction time, so it correctly finds and kills the REAL
    // daemon `gui` starts partway through this test regardless of where a panic lands.
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: db_path.clone(),
    };

    // A port nothing is listening on (bind an ephemeral listener, read its port, then drop it
    // immediately — Global Constraint 15's closed-port technique, not a sleep) — this is what
    // makes the probe fail and the planted record classify as `Stale` rather than `Live`.
    let dead_listener =
        std::net::TcpListener::bind("127.0.0.1:0").expect("bind an ephemeral port to name");
    let dead_addr = dead_listener.local_addr().expect("local_addr");
    drop(dead_listener);

    let stale_secret = Secret::mint()
        .expect("reading /dev/urandom must succeed on a Unix test host")
        .to_registry_hex();
    let stale_record = gateway_registry::DaemonRecord {
        cwd: cwd.to_string_lossy().into_owned(),
        db: db_path.to_string_lossy().into_owned(),
        endpoint: format!("ws://{dead_addr}"),
        secret: stale_secret.clone(),
        pid: 1,
        started_at: 1,
        protocol_version: 1,
        schema_version: 1,
        server_version: "0.0.0-stale-fixture".to_string(),
    };
    gateway_registry::publish(&state_dir, &stale_record)
        .expect("planting the stale fixture record must succeed");

    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("gui")
        .arg("--no-open")
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn hephaestus gui");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "gui must recover from a stale record and exit 0, not stay wedged; stderr: {stderr}"
    );

    let url = String::from_utf8(output.stdout).expect("gui stdout is utf8");
    let url = url.trim();
    assert!(
        url.starts_with("http://127.0.0.1:") && url.contains("/#k="),
        "gui must print a URL of the expected shape: {url:?}"
    );
    assert!(
        stderr.contains("stale registry entry"),
        "gui's own retry log should name the stale entry it recovered from -- if this is \
         absent, discover() itself never even saw Stale, which would mean this fixture failed \
         to set the scenario up rather than that recovery worked some other way: {stderr}"
    );

    // The stale record must have been REPLACED, not merely left in place while gui happened
    // to exit 0 some other way (e.g. by reading it back as though it were live).
    let fresh_record = read_registry_record(&state_dir, &cwd);
    assert_ne!(
        fresh_record.secret, stale_secret,
        "the stale record must actually have been replaced by a freshly started daemon"
    );
    assert_ne!(
        fresh_record.endpoint, stale_record.endpoint,
        "the fresh daemon must be listening on a different (live) endpoint than the dead one \
         the stale record named"
    );
    assert!(
        url.contains(&fresh_record.secret),
        "the URL gui printed must carry the FRESH daemon's secret, not the stale one: {url:?}"
    );
}

// =============================================================================================
// Bare `hephaestus` attaches to the daemon (gateway-crate.md §8.3, gui.md §8 item 6; gateway
// plan Task 18). Same "shelling out to the real binary" reasoning as the `serve --listen`/`gui`
// sections above: `run_attach`/`version_gate` are private to the `[[bin]]` target — their own
// decision-shaped unit tests live in `main.rs`'s own `#[cfg(test)]` module instead (that file's
// `version_gate_*` tests, and the extended `no_daemon_flag`/`flag_scans_ignore_a_leading_verb`
// tests). What only the REAL compiled binary can prove is exercised here: that a bare
// `hephaestus` really does discover-or-start-then-attach over a real socket, that `--no-daemon`
// really takes the old pipe path with no registry side effect at all, and that a stale/foreign/
// version-mismatched record is handled exactly as the failure table says.
//
// None of the tests below drive the interactive TUI itself — this workspace has no pty
// dependency (see the coordinator's own note on this task), and `hephaestus_tui::run` performs
// its handshake and `models/list` fetch BEFORE it ever calls
// `crossterm::terminal::enable_raw_mode` (`crates/tui/src/lib.rs`), so whether that call
// succeeds in whatever environment runs this suite is not something these tests need to know
// either way: `run_attach`'s discover-or-start-then-version-gate decision is already fully made,
// and its registry side effects are already durable, before a socket is ever opened. Every
// invocation that could reach that call is deadline-guarded
// (`wait_with_deadline_or_kill`) rather than waited on unbounded, so a `crossterm` success in
// some environment turns into a clean, bounded test outcome instead of a hang; the ones that are
// guaranteed BY CONSTRUCTION to refuse before ever reaching `client::connect` (a `Foreign` entry,
// a version mismatch) are waited on directly, the same way `invalid_listen_value_opens_no_
// store_and_no_socket` above waits on a `serve --listen` refusal that is equally guaranteed fast.
// =============================================================================================

/// Waits for `child` to exit, bounded by `deadline` — the same "loud deadline instead of a
/// silent hang" discipline as [`read_ready_line_or_panic`], but for `Child::wait` rather than a
/// stdout line: `std::process::Child` has no built-in `wait_timeout` (no `wait-timeout` crate in
/// this crate's dependency allowlist), so a background thread plus
/// `mpsc::Receiver::recv_timeout` is the std-only way to bound it. On a timeout the child is
/// killed by pid (grabbed before the thread takes ownership of `child`) rather than left
/// running. Killing the INVOCATION's own pid never touches whatever daemon it may have spawned:
/// `spawn_daemon`'s `process_group(0)` (spec §8.5) detaches the daemon from its parent's process
/// group specifically so it survives exactly this — the same property the `gui` tests' own
/// `DaemonPidGuard` doc already relies on.
fn wait_with_deadline_or_kill(
    mut child: std::process::Child,
    deadline: Duration,
) -> Option<std::process::ExitStatus> {
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait());
    });
    match rx.recv_timeout(deadline) {
        Ok(Ok(status)) => Some(status),
        Ok(Err(_)) => None,
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            None
        }
    }
}

/// Generous enough to comfortably exceed `gateway_config::DAEMON_START_TIMEOUT` (10s) plus a
/// real handshake and `models/list` round trip, so a bare invocation that never reaches
/// `crossterm` at all still has time to finish `run_attach`'s own work before being killed as
/// though it had hung.
const BARE_ATTACH_DEADLINE: Duration = Duration::from_secs(20);

/// A bare `hephaestus` invocation, `stdin`/`stdout`/`stderr` all discarded (Task 18's own tests
/// only ever assert on registry-file side effects for these, never on anything the process
/// prints) — factored out since every test below spawns one or more of these against the same
/// `project_dir`/`state_dir` pair.
fn spawn_bare_hephaestus(project_dir: &Path, state_dir: &Path) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .current_dir(project_dir)
        .env("HEPH_STATE_DIR", state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bare hephaestus")
}

/// Test 1 (this task's own test list): a fresh bare `hephaestus` invocation in a fresh project
/// directory discovers-or-starts a daemon for it (spec §6.5), and a SECOND bare invocation in
/// the SAME directory attaches to the SAME daemon rather than starting a second one — "one
/// process, one record".
#[test]
fn bare_hephaestus_second_invocation_attaches_to_the_same_daemon() {
    let project_dir = unique_temp_path("attach-same-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-same-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    // The database the daemon both invocations agree on opens by default (state-dir.md §5):
    // named here only so the guard below can clean it up.
    let db_path = state::default_db_path(&state_dir, &cwd.to_string_lossy());
    // Built before anything is spawned (same reasoning as the `gui` tests' own guards): every
    // assertion below can panic, and this guard reads whatever registry record exists at DROP
    // time, killing the real daemon by the pid it names.
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: db_path.clone(),
    };

    let child_a = spawn_bare_hephaestus(&project_dir, &state_dir);
    wait_with_deadline_or_kill(child_a, BARE_ATTACH_DEADLINE);
    let record_after_a = read_registry_record(&state_dir, &cwd);

    let child_b = spawn_bare_hephaestus(&project_dir, &state_dir);
    wait_with_deadline_or_kill(child_b, BARE_ATTACH_DEADLINE);
    let record_after_b = read_registry_record(&state_dir, &cwd);

    assert_eq!(
        record_after_a.pid, record_after_b.pid,
        "the second invocation must attach to the SAME daemon, not start a second one"
    );
    assert_eq!(record_after_a.secret, record_after_b.secret);
    assert_eq!(record_after_a.endpoint, record_after_b.endpoint);

    let daemons_dir = state_dir.join("daemons");
    let record_count = std::fs::read_dir(&daemons_dir)
        .expect("daemons dir exists")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .count();
    assert_eq!(
        record_count, 1,
        "expected exactly one registry record for this project"
    );

    // `kill -0` (signal 0) checks existence/permission without sending a real signal — the
    // daemon both invocations agreed on must actually still be alive.
    let alive = Command::new("kill")
        .args(["-0", &record_after_b.pid.to_string()])
        .status()
        .expect("run kill -0");
    assert!(
        alive.success(),
        "the attached-to daemon (pid {}) must still be running",
        record_after_b.pid
    );
}

/// Coordinator addendum item 5 (recorded 2026-08-30): a SIGKILL'd daemon leaves its registry
/// hard-link behind — nothing runs its `Drop` to compare-and-delete it (that only happens on
/// `Listener`'s own graceful teardown paths). `discover_or_start`'s probe-fails ->
/// compare-and-delete arm (spec §6.5) is what recovers it; this test plants exactly that
/// scenario against the REAL bare-`hephaestus` attach path — spawn a daemon, SIGKILL it, wait
/// for the OS to actually reap the pid, re-invoke bare `hephaestus`, and assert the
/// re-invocation started a genuinely fresh daemon (different pid/secret/endpoint) rather than
/// staying wedged against the dead entry.
#[test]
fn bare_hephaestus_recovers_from_a_sigkilled_daemons_stale_registry_record() {
    let project_dir = unique_temp_path("attach-stale-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-stale-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    // The default database (state-dir.md §5), named only so the guard below can clean it up.
    let db_path = state::default_db_path(&state_dir, &cwd.to_string_lossy());
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: db_path.clone(),
    };

    let child_a = spawn_bare_hephaestus(&project_dir, &state_dir);
    wait_with_deadline_or_kill(child_a, BARE_ATTACH_DEADLINE);
    let stale_record = read_registry_record(&state_dir, &cwd);

    let killed = Command::new("kill")
        .args(["-9", &stale_record.pid.to_string()])
        .status()
        .expect("run kill -9");
    assert!(killed.success(), "must actually signal the daemon");

    // Bounded poll (Global Constraint 15: a deadline, never a raw `thread::sleep` loop with no
    // exit) for the OS to actually report the pid as gone, so the re-invocation below reliably
    // finds a DEAD socket (probe fails -> Stale) rather than racing a daemon still mid-shutdown.
    let reap_deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let alive = Command::new("kill")
            .args(["-0", &stale_record.pid.to_string()])
            .status()
            .expect("run kill -0");
        if !alive.success() {
            break;
        }
        if std::time::Instant::now() >= reap_deadline {
            panic!(
                "daemon pid {} was not reaped within 5s of SIGKILL",
                stale_record.pid
            );
        }
    }

    let child_b = spawn_bare_hephaestus(&project_dir, &state_dir);
    wait_with_deadline_or_kill(child_b, BARE_ATTACH_DEADLINE);
    let fresh_record = read_registry_record(&state_dir, &cwd);

    assert_ne!(
        fresh_record.pid, stale_record.pid,
        "the re-invocation must have started a genuinely fresh daemon, not stayed wedged"
    );
    assert_ne!(fresh_record.secret, stale_record.secret);
    assert_ne!(fresh_record.endpoint, stale_record.endpoint);
}

/// Test 2 (this task's own test list): `--no-daemon` starts no daemon and writes no registry
/// entry at all — `run_tui`'s in-process pipe topology, verbatim, never calls
/// `discover_or_start`/`registry::publish`/`spawn_daemon`. Deadline-guarded like the tests
/// above, for the same reason (this environment's `crossterm::terminal::enable_raw_mode`
/// behavior is not this test's to assume).
///
/// *Extended by state-dir.md §5 (state-dir-plan.md T4):* the in-process topology opens its
/// database at the default path in the state folder, not beside the project — `run_tui` resolves
/// it through the same `state::resolve_db` the daemon and its clients use — and it still
/// consults no registry, so `daemons/` stays absent even though `projects/` now exists.
#[test]
fn no_daemon_flag_writes_no_registry_entry() {
    let project_dir = unique_temp_path("no-daemon-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("no-daemon-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    let db_path = state::default_db_path(&state_dir, &cwd.to_string_lossy());

    let child = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("--no-daemon")
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn hephaestus --no-daemon");
    wait_with_deadline_or_kill(child, BARE_ATTACH_DEADLINE);

    assert!(
        !state_dir.join("daemons").exists(),
        "--no-daemon must never touch the registry at all"
    );
    assert!(
        db_path.is_file(),
        "--no-daemon must open its database at the default path in the state folder \
         (state-dir.md §5): {db_path:?}"
    );

    remove_db(&db_path);
    let _ = std::fs::remove_dir_all(&project_dir);
    let _ = std::fs::remove_dir_all(&state_dir);
}

/// Test 3 (this task's own test list), narrowed per the coordinator's own instruction: driving
/// `hephaestus_tui::run` far enough to observe `run` itself return cleanly with the terminal
/// restored needs a real terminal (a pty), which has no dependency in this workspace — the
/// narrowest alternative is what this test proves instead: the TRANSPORT half of spec §8.3's
/// "daemon dies mid-session" row, that killing the daemon really does EOF the read half
/// `client::connect` hands back, using the exact same public `hephaestus_gateway::client`
/// surface `run_attach` calls. The TUI-side reaction to that EOF (the reader thread's
/// `AppEvent::ServerClosed`, `run` returning, the terminal being restored) is `crates/tui`'s own
/// already-covered responsibility (tui-crate.md §3.3) and is untouched by this task — proving it
/// again here would need exactly the pty dependency this task's measurement forbids adding.
#[test]
fn daemon_death_mid_session_eofs_the_attach_transport() {
    let project_dir = unique_temp_path("attach-death-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-death-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    // An explicit `--db` (state-dir.md §5: unchanged, relative to the cwd), passed below. This
    // test never discovers through the registry, so it does not depend on where the default
    // lives.
    let db_path = cwd.join("hephaestus.db");

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(&db_path)
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the daemon");
    let stdout = BufReader::new(daemon.stdout.take().expect("piped stdout"));
    let mut guard = DaemonGuard {
        child: daemon,
        db_path: db_path.clone(),
        state_dir: state_dir.clone(),
    };
    let (ready_line, _reader) =
        read_ready_line_or_panic(stdout, gateway_config::DAEMON_START_TIMEOUT);
    assert!(
        ready_line.starts_with(DAEMON_READY_PREFIX),
        "{ready_line:?}"
    );

    let record = read_registry_record(&state_dir, &cwd);
    let secret = Secret::from_registry_hex(&record.secret).expect("registry secret decodes");
    let (mut reader, _writer) =
        client::connect(&record.endpoint, &secret).expect("connect to the real daemon");

    // Kill the daemon mid-"session" (there is no session yet — the point is only that the
    // socket itself dies) and prove the read half observes EOF, bounded by a deadline exactly
    // like every other blocking read in this file.
    let _ = guard.child.kill();
    let _ = guard.child.wait();

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut line = String::new();
        let result = reader.read_line(&mut line);
        let _ = tx.send(result);
    });
    match rx.recv_timeout(gateway_config::DAEMON_START_TIMEOUT) {
        Ok(Ok(0)) => {} // EOF: exactly the read half's reaction to the daemon dying.
        Ok(Ok(n)) => panic!("expected EOF (0 bytes), got {n} bytes instead"),
        Ok(Err(e)) => panic!("expected a clean EOF, got an IO error instead: {e}"),
        Err(_) => panic!("timed out waiting for EOF after killing the daemon"),
    }

    let _ = std::fs::remove_dir_all(&project_dir);
}

/// Test 4 (this task's own test list): a hand-written record whose `protocol_version` is
/// `PROTOCOL_VERSION - 1` is refused BEFORE a socket is opened, and the error names both
/// numbers. The record must classify as `Live` (not `Foreign`/`Stale`) for `run_attach` to ever
/// reach its own version check at all, which means the probe must genuinely succeed — a REAL
/// daemon is spawned first and its own real, correct record read back, then only
/// `protocol_version` is overwritten before the attach attempt (the rest — `pid`, `secret`,
/// `endpoint` — stays the real daemon's own, so `discover`'s cwd/db match and its liveness probe
/// both still succeed).
///
/// *Amended by state-dir.md §11.4 (state-dir-plan.md T4):* the daemon is started WITHOUT `--db`.
/// The bare client below passes none either, so it resolves the default database in the state
/// folder; a daemon started with an explicit `--db` elsewhere (as this test used to) would now
/// read as `Foreign` and the client would refuse there, never reaching `version_gate` at all.
/// Both sides deriving the same default is exactly the identity
/// `a_hand_started_default_daemon_is_live_to_a_default_gui` pins on its own.
#[test]
fn bare_hephaestus_refuses_a_protocol_version_mismatch_before_connecting() {
    let project_dir = unique_temp_path("attach-version-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-version-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    // The default database (state-dir.md §5), named only so the guard below can clean it up.
    let db_path = state::default_db_path(&state_dir, &cwd.to_string_lossy());

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the daemon");
    let stdout = BufReader::new(daemon.stdout.take().expect("piped stdout"));
    // Owns the daemon: killed and reaped on drop, however this test returns (S8-style —
    // every assertion below can panic).
    let _guard = DaemonGuard {
        child: daemon,
        db_path,
        state_dir: state_dir.clone(),
    };
    let (ready_line, _reader) =
        read_ready_line_or_panic(stdout, gateway_config::DAEMON_START_TIMEOUT);
    assert!(
        ready_line.starts_with(DAEMON_READY_PREFIX),
        "{ready_line:?}"
    );

    let mut record = read_registry_record(&state_dir, &cwd);
    let real_protocol_version = record.protocol_version;
    let bogus_protocol_version = real_protocol_version - 1;
    record.protocol_version = bogus_protocol_version;
    let bytes = serde_json::to_vec(&record).expect("DaemonRecord serializes");
    std::fs::write(registry_record_path(&state_dir, &cwd), &bytes)
        .expect("overwrite the record with a bogus protocol_version");

    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn bare hephaestus");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a version mismatch must refuse (ExitCode::FAILURE), not attempt to attach: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&bogus_protocol_version.to_string()),
        "must name the daemon's own (bogus) protocol version: {stderr}"
    );
    assert!(
        stderr.contains(&real_protocol_version.to_string()),
        "must name this build's real protocol version: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "a refused attach must never print anything to stdout"
    );

    // The record must be untouched: `run_attach` refuses BEFORE ever calling
    // `remove_if_unchanged`/`spawn_daemon` — this is a `Live` (if version-mismatched) record,
    // not a `Stale` one, and nothing about the version gate deletes anything.
    let after = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the (bogus) record must still be there, untouched");
    assert_eq!(
        after, bytes,
        "a version-mismatch refusal must leave the record byte-identical"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
}

/// Test 5 (this task's own test list), first variant: a `Foreign` record for a DIFFERENT `--db`
/// at the SAME `cwd` refuses, names both `db` values, and leaves the file byte-identical.
///
/// *Amended by state-dir.md §3.3 and §11.4 (state-dir-plan.md T4):* OUR db is now the default in
/// the state folder (`state::default_db_path`), and because the record's `cwd` is this very
/// folder, the `{note}` slot the retired A38 diagnostic used to fill carries §3.3's same-folder
/// note instead — the user who alternates between `--db ./hephaestus.db` and the default lands
/// exactly here, so the refusal must say whose daemon it is and how to attach to it.
///
/// *Amended 2026-10-02 (state-dir.md §3.3, the fix batch): the other database's daemon must be
/// ALIVE.* This test used to need no real daemon at all: it planted a record naming a closed
/// port and expected the refusal, "since `Foreign` is decided before any liveness probe". That
/// was the defect. A DEAD record for this folder on another database is `Stale` and is replaced
/// (`a_dead_default_daemons_record_does_not_block_an_explicit_legacy_db`, below), and only a
/// LIVE one is refused. So the registered daemon is now a real `serve --listen --db <theirs>`,
/// and the refusal must also leave it running, still the only one.
#[test]
fn bare_hephaestus_refuses_a_foreign_record_different_db() {
    let (project_dir, cwd) = make_project_dir("attach-foreign-db-project");
    let state_dir = unique_temp_path("attach-foreign-db-state", "dir");
    let their_db = unique_temp_path("attach-foreign-db-theirs", "db");

    // A real daemon for this folder on someone else's database. `start_daemon_by_hand` puts it
    // in a `DaemonGuard` before anything can panic, and that guard removes `their_db` and the
    // state directory when it drops.
    let (mut theirs, _their_port, _their_stdout) = start_daemon_by_hand(
        &project_dir,
        &state_dir,
        Some(their_db.as_path()),
        &their_db,
        Stdio::piped(),
    );
    let foreign_record = read_registry_record(&state_dir, &cwd);
    assert_eq!(
        foreign_record.db,
        their_db.to_string_lossy().into_owned(),
        "test setup: the registered daemon must be the one on the other database"
    );
    assert_eq!(
        foreign_record.pid,
        theirs.child.id(),
        "test setup: the record must name the daemon this test started"
    );
    let before = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the live daemon must have published its record");

    // Bare `hephaestus`, no `--db`: our database is the default in the state folder, not theirs.
    let output = run_bounded(&mut hephaestus_in(&project_dir, &state_dir));

    assert_eq!(
        output.status.code(),
        Some(1),
        "a Foreign entry must refuse: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&their_db.to_string_lossy().into_owned()),
        "must name the registered (foreign) db: {stderr}"
    );
    let our_default_db = state::default_db_path(&state_dir, &cwd.to_string_lossy());
    assert!(
        stderr.contains(&our_default_db.to_string_lossy().into_owned()),
        "must name OUR db too: {stderr}"
    );
    // §3.3's exact note (the surrounding sentence is unchanged, so it follows `(db "…")`
    // directly, hence the leading space).
    let same_folder_note = format!(
        " (it is this folder's own daemon, on another database: run with --db {} to attach to \
         it, or stop pid {} first)",
        their_db.display(),
        foreign_record.pid
    );
    assert!(
        stderr.contains(&same_folder_note),
        "a same-folder, other-database Foreign must carry state-dir.md §3.3's note: {stderr}"
    );
    assert!(output.stdout.is_empty());

    let after = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the record must still be there");
    assert_eq!(
        before, after,
        "a Foreign refusal must never touch the registered entry"
    );
    assert!(
        theirs
            .child
            .try_wait()
            .expect("try_wait on the registered daemon")
            .is_none(),
        "a Foreign refusal must leave the registered daemon running, and the only one"
    );
    assert_eq!(
        registry_record_names(&state_dir).len(),
        1,
        "a refusal must start no second daemon"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
}

// =============================================================================================
// The state directory (docs/design/state-dir.md §11.4; docs/plans/state-dir-plan.md T4).
//
// With no `--db`, every process that builds a `Server` now opens
// `$HEPH_STATE_DIR/projects/<key>/hephaestus.db` rather than `./hephaestus.db`, and the attach
// clients (`gui`, bare `hephaestus`) compute that same path so they find the daemon a
// hand-started `serve --listen` registered (§5's client/daemon identity). The tests below pin
// it on the real binary: where the database lands and what stays out of the project folder,
// what the one-line legacy notice does and does NOT touch, the stdout contracts that notice
// must not break, the two folders the old key flattened together, and the one guard the upgrade
// window needs (§3.4).
//
// Every spawn goes through `hephaestus_in`, which sets a temp `HEPH_STATE_DIR`: after this
// change a spawn without one and without `--db` would write into the developer's real
// `~/.hephaestus/projects/` (plan Global Constraint 9).
// =============================================================================================

/// The OLD default database's file name, `./hephaestus.db` (state-dir.md §0). Spelled out here
/// rather than borrowed from `state::DB_FILE_NAME`: it names the file a pre-change build left
/// behind, which stays `hephaestus.db` whatever the new default's file name is.
const LEGACY_DB_FILE_NAME: &str = "hephaestus.db";

/// What the legacy-notice tests plant at `./hephaestus.db`: a fixed byte string that is NOT a
/// SQLite database (state-dir.md §6, "What it never does"). Any accidental open of it fails
/// loudly, because SQLite refuses it with "file is not a database": a clean exit proves the file
/// was never opened, and a byte-for-byte comparison afterwards proves it was never touched.
const LEGACY_DB_BYTES: &[u8] =
    b"this is not a SQLite database - hephaestus must never open, move or delete it\n";

/// A phrase unique to the legacy notice (state-dir.md §6), for counting it wherever it could
/// have been written.
const LEGACY_NOTICE_MARKER: &str = "the default database moved";

/// How long [`run_bounded`] waits for a child to exit. It bounds a hang, not a speed.
///
/// PROVENANCE: `.config/nextest.toml`'s own record of the nine-hour gate run a test that waited
/// on a child forever once blocked; the floor is `gateway_config::DAEMON_START_TIMEOUT` (10 s)
/// plus the in-process provider discovery a `repl`/`serve` run does before it reads its stdin.
const RUN_DEADLINE: Duration = Duration::from_secs(60);

/// A fresh, empty project folder: `(as created, canonicalized)`. The binary keys everything on
/// the canonical form (macOS's `/var` is `/private/var`), so a test computes every expectation
/// from the second element and hands the first to `current_dir`, as the tests above do.
fn make_project_dir(label: &str) -> (PathBuf, PathBuf) {
    let project_dir = unique_temp_path(label, "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    (project_dir, cwd)
}

/// A `hephaestus` invocation in `project_dir` whose `HEPH_STATE_DIR` is `state_dir`: the one way
/// every test in this section spawns the binary, so none of them can forget the temp state
/// directory (plan Global Constraint 9).
fn hephaestus_in(project_dir: &Path, state_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hephaestus"));
    command
        .current_dir(project_dir)
        .env("HEPH_STATE_DIR", state_dir);
    command
}

/// Runs `command` to completion with stdin null (an immediate EOF) and stdout and stderr
/// captured, bounded by [`RUN_DEADLINE`]. `Command::output` has no deadline, and the likelier
/// regression in this section is a process that never exits (a daemon that should have refused
/// to start, a stdio verb that ignores EOF) rather than one that exits wrongly. This turns that
/// into a loud failure that kills the child: the same std-only thread-plus-channel shape as
/// [`wait_with_deadline_or_kill`].
fn run_bounded(command: &mut Command) -> Output {
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hephaestus");
    let pid = child.id();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(RUN_DEADLINE) {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => panic!("waiting for hephaestus (pid {pid}) failed: {e}"),
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
            panic!("hephaestus (pid {pid}) did not exit within {RUN_DEADLINE:?}")
        }
    }
}

/// state-dir.md §6's notice, character for character, for a defaulted database at `new_path`.
/// Written out from the spec's own text rather than built by `state::legacy_db_notice`, so an
/// implementation that drifted from the spec cannot agree with its own test.
fn expected_legacy_notice(new_path: &Path) -> String {
    format!(
        "hephaestus: the default database moved — this folder's is now {}; the older \
         ./hephaestus.db here is untouched and no longer opened by default (run with --db \
         ./hephaestus.db to keep using it)",
        new_path.display()
    )
}

/// state-dir.md §3.4's refusal, character for character, for a live old daemon `pid` serving
/// `db` and registered at `legacy_path` (the full path of its `daemons/<legacy key>.json`).
fn expected_guard_refusal(pid: u32, db: &str, legacy_path: &Path) -> String {
    format!(
        "hephaestus: refusing to start: a daemon from an older hephaestus build (pid {pid}) is \
         still serving {db} for this folder, registered as {}, where this build no longer \
         looks — a second daemon would make two writers on one database; stop it (kill {pid}) \
         and run this again",
        legacy_path.display()
    )
}

/// How many whole lines of `text` are exactly `line`.
fn count_lines_equal(text: &str, line: &str) -> usize {
    text.lines().filter(|candidate| *candidate == line).count()
}

/// Plants the old database in `project_dir`: [`LEGACY_DB_BYTES`] at `./hephaestus.db`.
fn plant_legacy_db(project_dir: &Path) {
    std::fs::write(project_dir.join(LEGACY_DB_FILE_NAME), LEGACY_DB_BYTES)
        .expect("plant the legacy database");
}

/// The names of `dir`'s entries, sorted.
fn dir_entry_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()))
        .map(|entry| {
            entry
                .expect("a directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// The planted old database is exactly as it was left (same bytes, and no `-wal`/`-shm` or
/// anything else beside it), so nothing was moved, deleted or created in the project folder
/// (state-dir.md §6, "What it never does"). `context` names the invocation for the message.
fn assert_legacy_db_untouched(project_dir: &Path, context: &str) {
    let bytes = std::fs::read(project_dir.join(LEGACY_DB_FILE_NAME))
        .unwrap_or_else(|e| panic!("{context}: the old database must still be there: {e}"));
    assert_eq!(
        bytes.as_slice(),
        LEGACY_DB_BYTES,
        "{context}: the old database's bytes changed"
    );
    assert_eq!(
        dir_entry_names(project_dir),
        [LEGACY_DB_FILE_NAME],
        "{context}: the project folder must hold only the old database, with no -wal/-shm or \
         anything else beside it"
    );
}

/// A path's permission bits (`0o700` style, the file-type bits masked off).
fn mode_of(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .unwrap_or_else(|e| panic!("stat {}: {e}", path.display()))
        .permissions()
        .mode()
        & 0o777
}

/// `gui`'s whole stdout contract (gateway-crate.md §8.2, the machine interface the Electron
/// shell reads): exactly one line, `http://127.0.0.1:PORT/#k=<64 lowercase hex digits>`. Returns
/// `(port, secret)` for the caller to compare with the registry record.
fn assert_one_url_line(stdout: &str) -> (u16, String) {
    assert_eq!(
        stdout.matches('\n').count(),
        1,
        "gui's stdout must be exactly one line: {stdout:?}"
    );
    let url = stdout
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("gui's stdout must end in its one newline: {stdout:?}"));
    let rest = url
        .strip_prefix("http://127.0.0.1:")
        .unwrap_or_else(|| panic!("not a loopback http URL: {url:?}"));
    let (port, secret) = rest
        .split_once("/#k=")
        .unwrap_or_else(|| panic!("no `/#k=` fragment after the port: {url:?}"));
    let port: u16 = port
        .parse()
        .unwrap_or_else(|_| panic!("the URL's port did not parse: {url:?}"));
    assert!(
        secret.len() == 64
            && secret
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "the fragment must be the 64-hex-digit secret and nothing else: {url:?}"
    );
    (port, secret.to_string())
}

/// A `gui --no-open` that must have succeeded: exit 0 and exactly one URL line on stdout (see
/// [`assert_one_url_line`]). `what` names the invocation for the message.
fn expect_gui_url(output: &Output, what: &str) -> (u16, String) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{what} must exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_one_url_line(&String::from_utf8_lossy(&output.stdout))
}

/// The names of the published records under `state_dir/daemons/` (`*.json`), sorted. The
/// `.tmp.<pid>` files a publish leaves mid-flight and the `<key>.log` files a spawning client
/// creates are not records.
fn registry_record_names(state_dir: &Path) -> Vec<String> {
    dir_entry_names(&state_dir.join("daemons"))
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect()
}

/// [`DaemonPidGuard`]'s counterpart for a test whose ONE state directory holds several daemons'
/// records: two folders' `gui` daemons, say. `DaemonPidGuard` cannot simply be doubled up. Each
/// instance deletes the shared `state_dir` as it drops, so the second finds no record left to
/// read a pid from, and its daemon outlives the test (the S8 leak). This guard reads EVERY
/// record under `daemons/` first, kills each pid they name, and only then deletes the
/// directories.
struct StateDirDaemonsGuard {
    state_dir: PathBuf,
    project_dirs: Vec<PathBuf>,
}

impl Drop for StateDirDaemonsGuard {
    fn drop(&mut self) {
        // Kill first, delete after: removing `state_dir` first would take the pids with it.
        if let Ok(entries) = std::fs::read_dir(self.state_dir.join("daemons")) {
            for entry in entries.filter_map(|entry| entry.ok()) {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json")
                    && let Ok(bytes) = std::fs::read(&path)
                    && let Ok(record) =
                        serde_json::from_slice::<gateway_registry::DaemonRecord>(&bytes)
                {
                    let _ = Command::new("kill")
                        .arg("-9")
                        .arg(record.pid.to_string())
                        .status();
                }
            }
        }
        for dir in &self.project_dirs {
            let _ = std::fs::remove_dir_all(dir);
        }
        let _ = std::fs::remove_dir_all(&self.state_dir);
    }
}

/// Starts `serve --listen ws://127.0.0.1:0` by hand in `project_dir` (with `--db db` only when
/// one is given), puts the daemon in a [`DaemonGuard`] before anything can panic, and returns
/// once it has printed its ready line: `(guard, the port that line names, the stdout reader)`.
/// Keep the reader bound for as long as the daemon should live: dropping it closes the pipe
/// under the daemon. `cleanup_db` is the database file the guard best-effort-removes, `stderr`
/// where the daemon's stderr goes.
fn start_daemon_by_hand(
    project_dir: &Path,
    state_dir: &Path,
    db: Option<&Path>,
    cleanup_db: &Path,
    stderr: Stdio,
) -> (DaemonGuard, u16, BufReader<ChildStdout>) {
    let mut command = hephaestus_in(project_dir, state_dir);
    command.arg("serve").arg("--listen").arg("ws://127.0.0.1:0");
    if let Some(db) = db {
        command.arg("--db").arg(db);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr)
        .spawn()
        .expect("spawn the daemon");
    let stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
    // Guards the daemon from here on: every assertion a caller makes afterwards can panic, and
    // without this one that did would leave it running with nothing left to kill it (S8,
    // adversarial review 2026-08-24).
    let guard = DaemonGuard {
        child,
        db_path: cleanup_db.to_path_buf(),
        state_dir: state_dir.to_path_buf(),
    };
    let (ready_line, stdout) =
        read_ready_line_or_panic(stdout, gateway_config::DAEMON_START_TIMEOUT);
    let port = ready_line
        .trim_end_matches('\n')
        .strip_prefix(DAEMON_READY_PREFIX)
        .unwrap_or_else(|| panic!("unexpected ready line shape: {ready_line:?}"))
        .parse::<u16>()
        .unwrap_or_else(|_| panic!("ready line's port did not parse: {ready_line:?}"));
    (guard, port, stdout)
}

/// state-dir.md §11.4, new test 1 (state-dir-plan.md T4): the ruling itself, on the real binary.
/// `serve` on stdio with stdin at EOF, in an empty project folder, from a state directory that
/// does not exist yet:
///
/// - the project folder is still empty afterwards: no `hephaestus.db`, no `-wal`/`-shm`, no
///   `.hephaestus-evicted/`;
/// - the database is at `state::default_db_path`, and `projects/` and `projects/<key>/` were
///   made `0700` on the way;
/// - the registry was never consulted: `serve` on stdio neither reads nor writes it
///   (state-dir.md §13.2), and `open_projects_dir` never creates `daemons/`.
#[test]
fn default_db_lands_in_the_state_folder_and_the_project_stays_empty() {
    let (project_dir, cwd) = make_project_dir("default-db-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    // Deliberately not created: `projects/` has to come from the binary, from nothing.
    let state_dir = unique_temp_path("default-db-state", "dir");
    let default_db = state::default_db_path(&state_dir, &cwd_str);
    let key_dir = gateway_registry::project_dir(&state_dir, &cwd_str);

    let output = run_bounded(hephaestus_in(&project_dir, &state_dir).arg("serve"));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "`serve` at stdin EOF must exit cleanly; stderr: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "`serve` with no requests must print nothing on stdout: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        !stderr.contains(LEGACY_NOTICE_MARKER),
        "there is no old database here, so there must be no legacy notice: {stderr}"
    );

    let in_project = dir_entry_names(&project_dir);
    assert!(
        in_project.is_empty(),
        "Hephaestus's own files must not land in the project folder: {in_project:?}"
    );

    assert!(
        default_db.is_file(),
        "the database must be at state::default_db_path: {default_db:?}"
    );
    assert_eq!(
        default_db.parent(),
        Some(key_dir.as_path()),
        "state::default_db_path must sit directly in registry::project_dir"
    );
    assert_eq!(
        dir_entry_names(&state_dir.join("projects")),
        [gateway_registry::key_for_cwd(&cwd_str)],
        "projects/ must hold exactly this folder's key"
    );
    assert_eq!(
        mode_of(&state_dir.join("projects")),
        0o700,
        "projects/ must be owner-only"
    );
    assert_eq!(
        mode_of(&key_dir),
        0o700,
        "projects/<key>/ must be owner-only"
    );
    assert!(
        !state_dir.join("daemons").exists(),
        "`serve` on stdio never consults the registry, so it must not create daemons/"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
    let _ = std::fs::remove_dir_all(&state_dir);
}

/// state-dir.md §6 and §11.4, new test 2 (state-dir-plan.md T4): the legacy notice on the real
/// binary, and everything it must NOT do. An old `./hephaestus.db` sits in the project folder (a
/// fixed non-SQLite byte string, so any open of it would fail loudly) and no `--db` is given:
///
/// - `repl`, `serve` (stdio) and `serve --listen` (a daemon run by hand) each print the notice
///   exactly once on stderr, and never on stdout: `serve`'s stdout stays empty and the daemon's
///   stays its one ready line. A second start in the same state folder prints it again, because
///   no marker file remembers "already told" (§6, how often);
/// - the old file's bytes are unchanged, nothing appears beside it, and the project folder holds
///   nothing else;
/// - with `--db` naming a file elsewhere there is no notice at all. The project's state folder
///   is still prepared, because `evicted/` lives there whatever `--db` says (§4, §7), and the
///   default database is not created.
#[test]
fn legacy_db_notice_prints_once_to_stderr_and_never_touches_the_old_file() {
    let (project_dir, cwd) = make_project_dir("legacy-notice-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    plant_legacy_db(&project_dir);

    // The two stdio verbs, each from its own fresh state folder.
    for verb in ["repl", "serve"] {
        let state_dir = unique_temp_path(&format!("legacy-notice-{verb}-state"), "dir");
        let default_db = state::default_db_path(&state_dir, &cwd_str);
        let expected = expected_legacy_notice(&default_db);

        // Twice, in the same state folder: the notice is per start, not once ever.
        for attempt in 1..=2 {
            let context = format!("`{verb}`, start {attempt}");
            let output = run_bounded(hephaestus_in(&project_dir, &state_dir).arg(verb));
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                output.status.code(),
                Some(0),
                "{context} must exit cleanly; stderr: {stderr}"
            );
            assert_eq!(
                count_lines_equal(&stderr, &expected),
                1,
                "{context}: stderr must carry state-dir.md §6's notice exactly once, as one \
                 line ({expected}): {stderr}"
            );
            assert_eq!(
                stderr.matches(LEGACY_NOTICE_MARKER).count(),
                1,
                "{context}: no second copy of the notice, in any wording: {stderr}"
            );
            assert!(
                !stdout.contains(LEGACY_NOTICE_MARKER),
                "{context}: the notice must never reach stdout: {stdout}"
            );
            if verb == "serve" {
                assert!(
                    stdout.is_empty(),
                    "{context}: `serve`'s stdout is NDJSON, so it must stay empty: {stdout:?}"
                );
            }
            assert_legacy_db_untouched(&project_dir, &context);
        }

        assert!(
            default_db.is_file(),
            "`{verb}` must have opened the default database in the state folder: {default_db:?}"
        );
        // The pin store isn't a notice marker: every daemon opens it since webfetch-plan.md Task 12
        // (webfetch.md §6.4), so its file is expected; the assertion still proves no marker exists.
        assert_eq!(
            dir_entry_names(&state_dir),
            ["mcp-approvals.json", "projects"],
            "`{verb}`: no marker file may remember that the notice was shown (state-dir.md §6)"
        );
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    // `serve --listen`, run by hand, resolves the default itself too (the daemon side of §5's
    // identity), so it prints the notice: before its ready line and on stderr, which keeps that
    // line the one thing on stdout (gateway-crate.md §6.5, Amendment A3). The daemon's stderr
    // goes to a file so it can be read back without a pipe nobody drains.
    {
        let state_dir = unique_temp_path("legacy-notice-listen-state", "dir");
        let stderr_path = unique_temp_path("legacy-notice-listen-stderr", "log");
        let default_db = state::default_db_path(&state_dir, &cwd_str);
        let stderr_file =
            std::fs::File::create(&stderr_path).expect("create the daemon's stderr file");
        let (mut daemon, _port, stdout) = start_daemon_by_hand(
            &project_dir,
            &state_dir,
            None,
            &default_db,
            Stdio::from(stderr_file),
        );
        // Killed rather than asked to stop, so stdout reaches EOF and "nothing after the ready
        // line" is read, not assumed.
        let _ = daemon.child.kill();
        let _ = daemon.child.wait();
        let rest = read_remaining_with_deadline(stdout, gateway_config::DAEMON_START_TIMEOUT);
        assert!(
            rest.is_empty(),
            "the daemon must print nothing to stdout after its one ready line: {:?}",
            String::from_utf8_lossy(&rest)
        );
        let stderr = std::fs::read_to_string(&stderr_path).expect("read the daemon's stderr");
        assert_eq!(
            count_lines_equal(&stderr, &expected_legacy_notice(&default_db)),
            1,
            "`serve --listen`: stderr must carry state-dir.md §6's notice exactly once: {stderr}"
        );
        assert_eq!(
            stderr.matches(LEGACY_NOTICE_MARKER).count(),
            1,
            "`serve --listen`: no second copy of the notice, in any wording: {stderr}"
        );
        assert_legacy_db_untouched(&project_dir, "`serve --listen`");
        let _ = std::fs::remove_file(&stderr_path);
    }

    // `--db` naming a file elsewhere: no notice, whichever verb.
    for verb in ["repl", "serve"] {
        let state_dir = unique_temp_path(&format!("legacy-notice-{verb}-flag-state"), "dir");
        let elsewhere = unique_temp_path(&format!("legacy-notice-{verb}-flag"), "db");
        let default_db = state::default_db_path(&state_dir, &cwd_str);
        let context = format!("`{verb} --db <elsewhere>`");

        let output = run_bounded(
            hephaestus_in(&project_dir, &state_dir)
                .arg(verb)
                .arg("--db")
                .arg(&elsewhere),
        );

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{context} must exit cleanly; stderr: {stderr}"
        );
        assert!(
            !stderr.contains(LEGACY_NOTICE_MARKER) && !stdout.contains(LEGACY_NOTICE_MARKER),
            "{context}: an explicit --db is the notice's own advice, so it must print nothing: \
             {stderr}"
        );
        assert!(
            elsewhere.is_file(),
            "{context} must have opened the database it was given: {elsewhere:?}"
        );
        assert!(
            !default_db.exists(),
            "{context} must not also create the default database: {default_db:?}"
        );
        assert!(
            gateway_registry::project_dir(&state_dir, &cwd_str).is_dir(),
            "{context}: the project's state folder is prepared whatever --db says (§4)"
        );
        assert_legacy_db_untouched(&project_dir, &context);
        remove_db(&elsewhere);
        let _ = std::fs::remove_dir_all(&state_dir);
    }

    let _ = std::fs::remove_dir_all(&project_dir);
}

/// state-dir.md §6 and §11.4, new test 3 (state-dir-plan.md T4): one of the stdout contracts
/// the notice must not break. `gui`'s stdout is a machine interface (gateway-crate.md §8.2: the
/// Electron shell reads it), so with an old `./hephaestus.db` present and no `--db`,
/// `gui --no-open` must still print exactly one URL line, with the notice on stderr, once.
///
/// The daemon `gui` spawns is handed an explicit `--db` by its client, so it never prints the
/// notice itself: a user sees it once per invocation, never twice (§6, where). That is checked
/// by reading the daemon's own log (`daemons/<key>.log`, its stderr).
#[test]
fn gui_stdout_stays_one_url_line_with_a_legacy_db_present() {
    let (project_dir, cwd) = make_project_dir("gui-legacy-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    let state_dir = unique_temp_path("gui-legacy-state", "dir");
    let default_db = state::default_db_path(&state_dir, &cwd_str);
    plant_legacy_db(&project_dir);
    // Constructed before anything is spawned, like every `gui` test's guard (`DaemonPidGuard`'s
    // own doc says why).
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: default_db.clone(),
    };

    let output = run_bounded(
        hephaestus_in(&project_dir, &state_dir)
            .arg("gui")
            .arg("--no-open"),
    );

    let (port, secret) = expect_gui_url(&output, "gui with an old database present");
    let record = read_registry_record(&state_dir, &cwd);
    assert_eq!(
        record.endpoint,
        format!("ws://127.0.0.1:{port}"),
        "the URL must name the daemon the registry holds"
    );
    assert_eq!(record.secret, secret);

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        count_lines_equal(&stderr, &expected_legacy_notice(&default_db)),
        1,
        "gui's stderr must carry state-dir.md §6's notice exactly once: {stderr}"
    );
    assert_eq!(
        stderr.matches(LEGACY_NOTICE_MARKER).count(),
        1,
        "gui: no second copy of the notice, in any wording: {stderr}"
    );
    let daemon_log = std::fs::read_to_string(
        state_dir
            .join("daemons")
            .join(format!("{}.log", gateway_registry::key_for_cwd(&cwd_str))),
    )
    .expect("the daemon gui spawned must have a log");
    assert!(
        !daemon_log.contains(LEGACY_NOTICE_MARKER),
        "the spawned daemon was handed an explicit --db, so it must not print the notice a \
         second time: {daemon_log}"
    );

    assert_eq!(
        record.db,
        default_db.to_string_lossy().into_owned(),
        "gui with no --db must have started its daemon on the default database"
    );
    assert!(
        default_db.is_file(),
        "the daemon must have created the default database in the state folder: {default_db:?}"
    );
    assert_legacy_db_untouched(&project_dir, "gui");
}

/// state-dir.md §5 and §11.4, new test 4 (state-dir-plan.md T4): the client/daemon identity the
/// whole change leans on. `discover` compares a record's `db` with the caller's own string using
/// `!=` (`registry.rs`), so a daemon and its client must derive the default database to the
/// byte. A `serve --listen` started by hand with NO `--db` derives its own default; a
/// `gui --no-open` started with no `--db` derives its own; and the second must find the first
/// `Live`: the same port back, no second daemon, one record. The alternative is reading it as
/// `Foreign` and refusing. (A daemon that `gui` itself spawns is handed `--db <abs>` explicitly,
/// so only a hand-started one can catch the two derivations drifting apart.)
#[test]
fn a_hand_started_default_daemon_is_live_to_a_default_gui() {
    let (project_dir, cwd) = make_project_dir("hand-daemon-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    let state_dir = unique_temp_path("hand-daemon-state", "dir");
    let default_db = state::default_db_path(&state_dir, &cwd_str);

    let (_daemon, daemon_port, _daemon_stdout) =
        start_daemon_by_hand(&project_dir, &state_dir, None, &default_db, Stdio::piped());
    let record = read_registry_record(&state_dir, &cwd);
    let record_bytes_before = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the daemon must have published a record");
    assert_eq!(
        record.db,
        default_db.to_string_lossy().into_owned(),
        "a daemon started with no --db must register state::default_db_path as its db"
    );

    let output = run_bounded(
        hephaestus_in(&project_dir, &state_dir)
            .arg("gui")
            .arg("--no-open"),
    );

    let (gui_port, gui_secret) = expect_gui_url(
        &output,
        "gui with no --db (it must find the hand-started default daemon Live, not refuse it \
         as Foreign)",
    );
    assert_eq!(
        gui_port, daemon_port,
        "gui must print the hand-started daemon's own port"
    );
    assert_eq!(gui_secret, record.secret);
    assert_eq!(
        registry_record_names(&state_dir).len(),
        1,
        "one daemon, one record"
    );
    let record_bytes_after = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the record must still be there");
    assert_eq!(
        record_bytes_before, record_bytes_after,
        "attaching must never touch the daemon's record"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
}

/// state-dir.md §3 and §11.4, new test 5 (state-dir-plan.md T4). It REPLACES
/// `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd`, which planted a
/// record for `<parent>-a` at the key `<parent>/a` flattened to and asserted that bare
/// `hephaestus` refused, naming the collision (amendment A38). That is gateway-crate.md §16 Q11:
/// the second of two such folders was denied `hephaestus gui` permanently. The key is hashed now
/// (§2), so this is the positive pin: `<parent>/a` and `<parent>-a`, which still flatten to one
/// name under the OLD key (checked below, so the setup proves something), each get their own
/// daemon, URL, registry record and database.
#[test]
fn formerly_colliding_folders_each_get_their_own_daemon() {
    let parent = unique_temp_path("collide-parent", "dir");
    let slash_a = parent.join("a");
    // `<parent>-a`: a sibling whose name has a hyphen where the other path has a slash.
    let dash_a = PathBuf::from(format!("{}-a", parent.display()));
    std::fs::create_dir_all(&slash_a).expect("create <parent>/a");
    std::fs::create_dir_all(&dash_a).expect("create <parent>-a");
    let state_dir = unique_temp_path("collide-state", "dir");
    // Constructed before anything is spawned (`StateDirDaemonsGuard`'s doc says why this one
    // and not two `DaemonPidGuard`s).
    let _guard = StateDirDaemonsGuard {
        state_dir: state_dir.clone(),
        project_dirs: vec![parent.clone(), dash_a.clone()],
    };
    // Canonicalized: the binary keys on the canonical path, and `dash_a` was built by string
    // manipulation on `parent`, so both must be in the form the binary will resolve them to
    // (macOS's `/var` is `/private/var`) or the two never collide under the old key at all.
    let slash_a = std::fs::canonicalize(&slash_a).expect("canonicalize <parent>/a");
    let dash_a = std::fs::canonicalize(&dash_a).expect("canonicalize <parent>-a");
    let slash_a_str = slash_a.to_string_lossy().into_owned();
    let dash_a_str = dash_a.to_string_lossy().into_owned();
    assert_eq!(
        gateway_registry::legacy_key_for_cwd(&slash_a_str),
        gateway_registry::legacy_key_for_cwd(&dash_a_str),
        "test setup: the OLD key must flatten the two folders together, or this test proves \
         nothing"
    );
    assert_ne!(
        gateway_registry::key_for_cwd(&slash_a_str),
        gateway_registry::key_for_cwd(&dash_a_str),
        "the hashed key must tell the two folders apart (state-dir.md §2)"
    );

    let output_a = run_bounded(
        hephaestus_in(&slash_a, &state_dir)
            .arg("gui")
            .arg("--no-open"),
    );
    let output_b = run_bounded(
        hephaestus_in(&dash_a, &state_dir)
            .arg("gui")
            .arg("--no-open"),
    );

    let (port_a, secret_a) = expect_gui_url(&output_a, "gui in <parent>/a");
    let (port_b, secret_b) = expect_gui_url(&output_b, "gui in <parent>-a");
    assert_ne!(
        port_a, port_b,
        "two folders, two daemons: they cannot share a port"
    );
    assert_ne!(secret_a, secret_b, "two daemons mint two secrets");

    let records = registry_record_names(&state_dir);
    assert_eq!(
        records.len(),
        2,
        "two folders must publish two registry records: {records:?}"
    );
    let record_a = read_registry_record(&state_dir, &slash_a);
    let record_b = read_registry_record(&state_dir, &dash_a);
    assert_eq!(record_a.cwd, slash_a_str);
    assert_eq!(record_b.cwd, dash_a_str);
    assert_eq!(record_a.endpoint, format!("ws://127.0.0.1:{port_a}"));
    assert_eq!(record_b.endpoint, format!("ws://127.0.0.1:{port_b}"));
    assert_eq!(record_a.secret, secret_a);
    assert_eq!(record_b.secret, secret_b);
    assert_ne!(record_a.pid, record_b.pid, "two folders, two processes");

    // Each daemon opened its own folder's database.
    let db_a = state::default_db_path(&state_dir, &slash_a_str);
    let db_b = state::default_db_path(&state_dir, &dash_a_str);
    assert_ne!(db_a, db_b, "two folders must not share a database");
    assert_eq!(record_a.db, db_a.to_string_lossy().into_owned());
    assert_eq!(record_b.db, db_b.to_string_lossy().into_owned());
    assert!(db_a.is_file(), "missing {db_a:?}");
    assert!(db_b.is_file(), "missing {db_b:?}");
}

/// state-dir.md §3.4 and §11.4, new test 6 (state-dir-plan.md T4): the upgrade window's one
/// guard. A daemon from a build before this change registered under the OLD key
/// (`legacy_key_for_cwd`), a name this build never looks at. Without the guard,
/// `serve --listen --db <the old daemon's own file>`, which is exactly what §6's notice tells a
/// user to type, would find the new key `Absent` and start a SECOND WRITER on the same database.
///
/// Staged with a real daemon on `--db D`, whose record is then renamed to the legacy key's
/// name. After that:
///
/// - the same `--db D` exits `1` (never `EXIT_DAEMON_EXISTS`, which a client reads as a lost
///   race) with §3.4's exact text, publishes nothing at the new key, and leaves the first
///   daemon running as the only one;
/// - a different `--db D2` starts: the guard fires only on the actual hazard.
///
/// Every daemon is a `Child` of this test inside a `DaemonGuard`, killed however it ends.
#[test]
fn a_live_legacy_registered_daemon_on_the_same_db_blocks_a_second_writer() {
    let (project_dir, cwd) = make_project_dir("legacy-guard-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    let state_dir = unique_temp_path("legacy-guard-state", "dir");
    let db_d = unique_temp_path("legacy-guard-d", "db");
    let db_d2 = unique_temp_path("legacy-guard-d2", "db");

    // The "old" daemon: a real one, on `--db D`.
    let (mut first, first_port, _first_stdout) = start_daemon_by_hand(
        &project_dir,
        &state_dir,
        Some(db_d.as_path()),
        &db_d,
        Stdio::piped(),
    );
    let record = read_registry_record(&state_dir, &cwd);
    assert_eq!(record.db, db_d.to_string_lossy().into_owned());
    assert_eq!(record.endpoint, format!("ws://127.0.0.1:{first_port}"));
    assert_eq!(
        record.pid,
        first.child.id(),
        "the record must name the daemon this test started"
    );

    // ...registered, as a pre-change build would have, under the old key's name.
    let new_key_record = registry_record_path(&state_dir, &cwd);
    let legacy_name = format!("{}.json", gateway_registry::legacy_key_for_cwd(&cwd_str));
    let legacy_record = state_dir.join("daemons").join(&legacy_name);
    std::fs::rename(&new_key_record, &legacy_record)
        .expect("rename the record to the legacy key's name");
    let legacy_bytes = std::fs::read(&legacy_record).expect("read the renamed record");
    assert!(
        !new_key_record.exists(),
        "test setup: nothing may be left at the new key"
    );

    // The same `--db`: refused, with §3.4's exact text and exit code 1.
    let refusal = run_bounded(
        hephaestus_in(&project_dir, &state_dir)
            .args(["serve", "--listen", "ws://127.0.0.1:0", "--db"])
            .arg(&db_d),
    );
    let stderr = String::from_utf8_lossy(&refusal.stderr);
    assert_eq!(
        refusal.status.code(),
        Some(1),
        "the guard must exit FAILURE, never EXIT_DAEMON_EXISTS ({}), which a client reads as a \
         lost race; stderr: {stderr}",
        gateway_config::EXIT_DAEMON_EXISTS
    );
    assert!(
        refusal.stdout.is_empty(),
        "a refused daemon must never print a ready line: {:?}",
        String::from_utf8_lossy(&refusal.stdout)
    );
    let expected = expected_guard_refusal(record.pid, &record.db, &legacy_record);
    assert_eq!(
        count_lines_equal(&stderr, &expected),
        1,
        "stderr must carry state-dir.md §3.4's refusal exactly once:\n  expected: {expected}\n  \
         stderr: {stderr}"
    );
    assert!(
        !new_key_record.exists(),
        "a refused start must publish nothing at the new key"
    );
    assert_eq!(
        registry_record_names(&state_dir),
        [legacy_name],
        "the legacy-named record must be the only one"
    );
    assert_eq!(
        std::fs::read(&legacy_record).expect("the legacy record must still be there"),
        legacy_bytes,
        "a refused start must leave the old daemon's record untouched"
    );
    assert!(
        first
            .child
            .try_wait()
            .expect("try_wait on the first daemon")
            .is_none(),
        "the first daemon must still be running, and the only one"
    );

    // A different `--db`: the guard must not fire. It starts, and registers at the new key.
    let (_second, second_port, _second_stdout) = start_daemon_by_hand(
        &project_dir,
        &state_dir,
        Some(db_d2.as_path()),
        &db_d2,
        Stdio::piped(),
    );
    let second_record = read_registry_record(&state_dir, &cwd);
    assert_eq!(second_record.db, db_d2.to_string_lossy().into_owned());
    assert_eq!(
        second_record.endpoint,
        format!("ws://127.0.0.1:{second_port}")
    );
    assert_ne!(
        second_record.pid, record.pid,
        "a different --db is a different daemon"
    );
    assert_eq!(
        std::fs::read(&legacy_record).expect("the legacy record must still be there"),
        legacy_bytes,
        "starting the second daemon must leave the old daemon's record untouched"
    );
    assert!(
        first
            .child
            .try_wait()
            .expect("try_wait on the first daemon")
            .is_none(),
        "the first daemon must still be running"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
}

// =============================================================================================
// A dead daemon's record for THIS folder must not block a start (docs/design/state-dir.md §3.3,
// amended 2026-10-02; the state-dir fix batch).
//
// Found by hand: a default `gui` daemon was stopped with a signal, which leaves its
// `daemons/<key>.json` behind, and the next `gui --db ./hephaestus.db` (the very command §6's
// notice recommends) was refused as `Foreign`, "stop pid N first", although pid N was long dead.
// `registry::discover` classified the record by its `db` before it asked whether the daemon was
// alive, and `Foreign` is never overwritten. It failed both ways round, and the two tests below
// are the two directions.
//
// In each, the daemon whose record is left behind is a real `serve --listen` started by hand,
// then SIGKILLed and reaped (`Child::kill` is SIGKILL on Unix): nothing ran its cleanup, so the
// record is exactly what a crash leaves.
// =============================================================================================

/// The shared body of the two tests below. Stages a real daemon on one of this folder's two
/// databases, SIGKILLs it, then runs `gui --no-open` naming the OTHER one, and checks the start
/// went through: exit 0, exactly one URL line, the dead record replaced by one naming the
/// database that was asked for, and that daemon `Live` to a client naming it.
///
/// `dead_is_default` is the direction. `true`: the dead daemon was on the default database and
/// the next start is `gui --db ./hephaestus.db`. `false`: the mirror, a dead daemon on
/// `./hephaestus.db` and a plain `gui`.
///
/// **Guard order matters.** `start_daemon_by_hand` puts the doomed daemon in a `DaemonGuard`,
/// which removes the whole state directory when it drops. The guard for the daemon `gui` starts
/// afterwards, a [`DaemonPidGuard`], reads whatever record exists AT DROP TIME to learn which
/// pid to kill, so it is declared second and drops first. Declared the other way round, the
/// state directory would already be gone and `gui`'s daemon would outlive the test (the S8
/// leak, and why [`StateDirDaemonsGuard`] exists).
fn assert_gui_replaces_a_dead_daemons_record_on_the_other_database(dead_is_default: bool) {
    let direction = if dead_is_default {
        "a dead default daemon's record, then `gui --db ./hephaestus.db`"
    } else {
        "a dead `--db ./hephaestus.db` daemon's record, then a default `gui`"
    };
    let (project_dir, cwd) = make_project_dir("dead-record-project");
    let cwd_str = cwd.to_string_lossy().into_owned();
    let state_dir = unique_temp_path("dead-record-state", "dir");
    let default_db = state::default_db_path(&state_dir, &cwd_str);
    // `./hephaestus.db` exactly as `gui --db ./hephaestus.db` resolves it: the canonical cwd
    // plus the file name (`absolute_path`'s S1 normalization, pinned in `main.rs`).
    let legacy_db = cwd.join(LEGACY_DB_FILE_NAME);
    let (dead_db, new_db) = if dead_is_default {
        (&default_db, &legacy_db)
    } else {
        (&legacy_db, &default_db)
    };

    // The doomed daemon: a real one, on `dead_db`. `--db` is passed only for `./hephaestus.db`;
    // the default needs none.
    let (mut dead, _dead_port, _dead_stdout) = start_daemon_by_hand(
        &project_dir,
        &state_dir,
        if dead_is_default {
            None
        } else {
            Some(dead_db.as_path())
        },
        dead_db,
        Stdio::piped(),
    );
    // Declared AFTER `dead`, so it drops BEFORE it (see the doc above).
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: default_db.clone(),
    };
    let dead_record = read_registry_record(&state_dir, &cwd);
    assert_eq!(
        dead_record.db,
        dead_db.to_string_lossy().into_owned(),
        "{direction}: test setup: the doomed daemon must be registered on its own database"
    );
    assert_eq!(
        dead_record.pid,
        dead.child.id(),
        "{direction}: test setup: the record must name the daemon this test started"
    );

    dead.child.kill().expect("SIGKILL the doomed daemon");
    dead.child.wait().expect("reap the doomed daemon");
    let record_path = registry_record_path(&state_dir, &cwd);
    let left_behind = std::fs::read(&record_path).unwrap_or_else(|e| {
        panic!("{direction}: SIGKILL runs no cleanup, so the record must still be there: {e}")
    });

    let mut gui = hephaestus_in(&project_dir, &state_dir);
    gui.args(["gui", "--no-open"]);
    if dead_is_default {
        gui.args(["--db", "./hephaestus.db"]);
    }
    let output = run_bounded(&mut gui);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // Exit 0 and exactly one URL line on stdout. Before the fix this was exit 1 and "…registered
    // for this project directory, but for a different project … stop pid N first … refusing to
    // overwrite it; nothing was changed", about a pid that was already dead.
    let (port, secret) = expect_gui_url(
        &output,
        &format!("{direction}: gui must start beside a dead record for this folder"),
    );
    assert!(
        !stderr.contains("refusing to overwrite it"),
        "{direction}: a dead record is not a stranger's, so nothing may refuse over it: {stderr}"
    );
    assert!(
        stderr.contains("stale registry entry"),
        "{direction}: gui's own retry log must name the stale entry it recovered from, or \
         `discover` never classified the record Stale at all: {stderr}"
    );

    // The record is REPLACED: a new daemon, on the database that was asked for.
    let record = read_registry_record(&state_dir, &cwd);
    assert_eq!(
        record.db,
        new_db.to_string_lossy().into_owned(),
        "{direction}: the record must now name the database gui was asked to use"
    );
    assert_eq!(record.endpoint, format!("ws://127.0.0.1:{port}"));
    assert_eq!(record.secret, secret);
    assert_ne!(record.pid, dead_record.pid, "{direction}: a fresh daemon");
    assert_ne!(
        record.secret, dead_record.secret,
        "{direction}: a fresh daemon mints a fresh secret"
    );
    assert_ne!(
        std::fs::read(&record_path).expect("the replacement record"),
        left_behind,
        "{direction}: the dead record must not still be the one on disk"
    );
    assert_eq!(
        registry_record_names(&state_dir).len(),
        1,
        "{direction}: one folder, one record"
    );

    // And that daemon is genuinely live to a client naming the same database.
    match gateway_registry::discover(&state_dir, &cwd_str, &new_db.to_string_lossy()) {
        Ok(gateway_registry::Discovery::Live(live)) => assert_eq!(live, record),
        other => panic!("{direction}: the replacement daemon must read Live, got {other:?}"),
    }
}

/// Direction one of the dead-record defect: the dead record names the DEFAULT database, and the
/// next start is `gui --no-open --db ./hephaestus.db`, the command state-dir.md §6's notice
/// recommends. Expect exit 0, exactly one URL line, and the record now naming the legacy
/// database (see [`assert_gui_replaces_a_dead_daemons_record_on_the_other_database`]).
#[test]
fn a_dead_default_daemons_record_does_not_block_an_explicit_legacy_db() {
    assert_gui_replaces_a_dead_daemons_record_on_the_other_database(true);
}

/// Direction two, the mirror: the dead record names `./hephaestus.db` (a `--db` daemon), and the
/// next start is a plain `gui --no-open`, which resolves the default database. Expect exit 0,
/// exactly one URL line, and the record now naming the default database. (With the dead daemon's
/// `./hephaestus.db` left in the folder, that `gui` also prints state-dir.md §6's legacy notice
/// on stderr; stdout stays the one URL line.)
#[test]
fn a_dead_legacy_db_daemons_record_does_not_block_the_default() {
    assert_gui_replaces_a_dead_daemons_record_on_the_other_database(false);
}
