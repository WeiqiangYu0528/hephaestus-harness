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
use std::process::{ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hephaestus_cli::connection::{ClientError, Connection};
use hephaestus_cli::repl;
use hephaestus_cli::session::{Clock, FixedClock, ReplState};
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
    let script = format!(
        "context\nseq 4\nexport {}\nquit\n",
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
/// sequentially, in the SAME fresh temp cwd. No `--db`: both default to `./hephaestus.db`
/// relative to that cwd — the ordinary "open this project twice" shape, unlike the `serve` race
/// test above, which deliberately gives the loser a DISTINCT db to prove it never opens SQLite.
/// Here the point is the opposite: both invocations name the SAME project, so they must coalesce
/// onto the SAME daemon and print the SAME URL — the whole reason the registry exists (spec
/// §6.1). `--no-open` keeps this test from trying to launch a real browser.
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
    // Constructed before anything is spawned, precisely so that EVERY assertion below — exit
    // codes, matching URLs, a decodable registry record — can panic without leaking the daemon
    // this test is about to start (see `DaemonPidGuard`'s own doc for why this ordering matters
    // and does not merely look tidy).
    let _guard = DaemonPidGuard {
        state_dir: state_dir.clone(),
        cwd: cwd.clone(),
        project_dir: project_dir.clone(),
        db_path: project_dir.join("hephaestus.db"),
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
    // The exact string `run_gui` itself computes with no `--db` flag (`absolute_path` joining
    // `DEFAULT_DB` onto the canonicalized cwd, `.` normalized away) — the stale fixture's `db`
    // field must match this byte-for-byte or `discover` reads it as `Foreign`, not `Stale`.
    let db_path = cwd.join("hephaestus.db");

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
    let db_path = cwd.join("hephaestus.db");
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
    let db_path = cwd.join("hephaestus.db");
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
#[test]
fn no_daemon_flag_writes_no_registry_entry() {
    let project_dir = unique_temp_path("no-daemon-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let state_dir = unique_temp_path("no-daemon-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
    let db_path = project_dir.join("hephaestus.db");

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
#[test]
fn bare_hephaestus_refuses_a_protocol_version_mismatch_before_connecting() {
    let project_dir = unique_temp_path("attach-version-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-version-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");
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
    // Owns the daemon: killed and reaped on drop, however this test returns (S8-style —
    // every assertion below can panic).
    let _guard = DaemonGuard {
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
/// at the SAME `cwd` refuses, names both `db` values, and leaves the file byte-identical — no
/// real daemon needed at all, since `registry::discover`'s `Foreign` classification is a pure
/// string comparison against `cwd`/`db`, decided before any liveness probe ever runs.
#[test]
fn bare_hephaestus_refuses_a_foreign_record_different_db() {
    let project_dir = unique_temp_path("attach-foreign-db-project", "dir");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let cwd = std::fs::canonicalize(&project_dir).expect("canonicalize project dir");
    let state_dir = unique_temp_path("attach-foreign-db-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");

    let their_db = cwd.join("someone-elses.db");
    let secret = Secret::mint()
        .expect("reading /dev/urandom must succeed on a Unix test host")
        .to_registry_hex();
    let foreign_record = gateway_registry::DaemonRecord {
        cwd: cwd.to_string_lossy().into_owned(),
        db: their_db.to_string_lossy().into_owned(),
        endpoint: "ws://127.0.0.1:1".to_string(),
        secret,
        pid: 1,
        started_at: 1,
        protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
        schema_version: hephaestus_events::SCHEMA_VERSION,
        server_version: "0.0.0-foreign-db-fixture".to_string(),
    };
    gateway_registry::publish(&state_dir, &foreign_record)
        .expect("planting the foreign-db fixture record must succeed");
    let before = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the planted record must exist");

    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .current_dir(&project_dir)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn bare hephaestus");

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
    let our_default_db = cwd.join("hephaestus.db");
    assert!(
        stderr.contains(&our_default_db.to_string_lossy().into_owned()),
        "must name OUR db too: {stderr}"
    );
    assert!(output.stdout.is_empty());

    let after = std::fs::read(registry_record_path(&state_dir, &cwd))
        .expect("the record must still be there");
    assert_eq!(
        before, after,
        "a Foreign refusal must never touch the registered entry"
    );

    let _ = std::fs::remove_dir_all(&project_dir);
    let _ = std::fs::remove_dir_all(&state_dir);
}

/// Test 5, second variant: a `Foreign` record whose `cwd` is a DIFFERENT directory that happens
/// to hash to the SAME registry key (spec §6.1's own named ambiguity — a `-` in a directory
/// name colliding with a `/`) also refuses, names both directories, and — the amendment A38
/// diagnostic `discover_or_start` already carries — notes the key collision explicitly.
#[test]
fn bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd() {
    let parent = unique_temp_path("attach-foreign-cwd-parent", "dir");
    std::fs::create_dir_all(&parent).expect("create parent dir");
    // Canonicalized up front: `their_cwd` below is built by STRING manipulation on `parent`,
    // so it must start from the same (fully-resolved, e.g. macOS's `/tmp` -> `/private/tmp`)
    // form `ours` will independently resolve to via its own `canonicalize`, or the two strings
    // never actually collide.
    let parent = std::fs::canonicalize(&parent).expect("canonicalize parent dir");
    let ours = parent.join("a");
    std::fs::create_dir_all(&ours).expect("create our project dir");
    let ours = std::fs::canonicalize(&ours).expect("canonicalize our project dir");
    let state_dir = unique_temp_path("attach-foreign-cwd-state", "dir");
    std::fs::create_dir_all(&state_dir).expect("create state dir");

    // `key_for_cwd` flattens `/` to `-`: our real cwd is `<parent>/a`, and a record whose own
    // `cwd` is LITERALLY `<parent>-a` (a sibling name with a hyphen where our path has a slash)
    // hashes to the exact same registry file — the collision gateway-crate.md §6.1 names.
    let their_cwd = format!("{}-a", parent.to_string_lossy());
    assert_eq!(
        gateway_registry::key_for_cwd(&their_cwd),
        gateway_registry::key_for_cwd(&ours.to_string_lossy()),
        "test setup: the two cwds must actually collide, or this test proves nothing"
    );
    let their_db = format!("{their_cwd}/hephaestus.db");
    let secret = Secret::mint()
        .expect("reading /dev/urandom must succeed on a Unix test host")
        .to_registry_hex();
    let foreign_record = gateway_registry::DaemonRecord {
        cwd: their_cwd.clone(),
        db: their_db,
        endpoint: "ws://127.0.0.1:1".to_string(),
        secret,
        pid: 1,
        started_at: 1,
        protocol_version: hephaestus_protocol::PROTOCOL_VERSION,
        schema_version: hephaestus_events::SCHEMA_VERSION,
        server_version: "0.0.0-foreign-cwd-fixture".to_string(),
    };
    gateway_registry::publish(&state_dir, &foreign_record)
        .expect("planting the foreign-cwd fixture record must succeed");
    let before = std::fs::read(registry_record_path(&state_dir, &ours))
        .expect("the planted record must exist at our own key");

    let output = Command::new(env!("CARGO_BIN_EXE_hephaestus"))
        .current_dir(&ours)
        .env("HEPH_STATE_DIR", &state_dir)
        .output()
        .expect("spawn bare hephaestus");

    assert_eq!(
        output.status.code(),
        Some(1),
        "a Foreign (key-colliding) entry must refuse: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains(&their_cwd),
        "must name the foreign cwd: {stderr}"
    );
    assert!(
        stderr.contains(&ours.to_string_lossy().into_owned()),
        "must name our own cwd too: {stderr}"
    );
    assert!(
        stderr.contains("flatten to the same registry key"),
        "amendment A38's diagnostic must fire for a genuine key collision: {stderr}"
    );

    let after = std::fs::read(registry_record_path(&state_dir, &ours))
        .expect("the record must still be there");
    assert_eq!(
        before, after,
        "a Foreign refusal must never touch the registered entry"
    );

    let _ = std::fs::remove_dir_all(&parent);
    let _ = std::fs::remove_dir_all(&state_dir);
}
