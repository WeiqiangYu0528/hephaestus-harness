//! concurrent-turns-plan.md Task 3: turn-runner threads, the turn registry, and acceptance-time
//! `turn/submit`. Single-session only (Constraint 21 — `QueueIngredients`-style scripted
//! fixtures are not yet keyed by session, so a two-session test here would be meaningless; Task
//! 3b owns those). Real `spawn_connection`/`dispatch_loop` over a real `std::io::pipe()` pair —
//! the same proven shape `multi_client_e2e.rs` already uses — with `Server::enable_turn_threads`
//! called before the loop starts, so `dispatch_submit_turn` takes the threaded branch this task
//! adds rather than the inline one every OTHER e2e suite in this crate still takes (none of them
//! ever calls that seam — `Server.turn_threads`'s own doc).

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_events::{ContentBlock, EventBody, JournalEvent, Seq, TurnEndReason};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId, Response,
    ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, ConnectionId, CoreSystemClock, EchoIngredients, GatedIngredients, Server,
    SessionStore, SystemClock, TurnGate, dispatch_loop, serve, spawn_connection,
};

fn unique_temp_path(tag: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "heph-concurrency-e2e-{tag}-{}-{nanos}-{count}.db",
        std::process::id()
    ))
}

/// One real connection over a real `std::io::pipe()` pair, driven by a genuine
/// `spawn_connection`/`dispatch_loop` pair — mirrors `multi_client_e2e.rs`'s own `Client`/
/// `spawn_client`, trimmed to the single connection every test in this file needs (Constraint
/// 21's own instruction: this task's tests are single-session).
struct Client {
    writer: std::io::PipeWriter,
    reader: BufReader<std::io::PipeReader>,
}

impl Client {
    fn send(&mut self, id: u64, request: Request) {
        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            request,
        };
        let line = format!("{}\n", serde_json::to_string(&msg).unwrap());
        self.writer.write_all(line.as_bytes()).expect("write line");
        self.writer.flush().expect("flush line");
    }

    fn read_frame(&mut self) -> Option<ServerMessage> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("read line");
        if n == 0 {
            return None;
        }
        Some(
            serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad frame {line:?}: {e}")),
        )
    }

    fn read_response(&mut self, id: u64) -> Response {
        match self.read_frame() {
            Some(ServerMessage::Response(r)) if r.id == Some(RequestId::Number(id)) => {
                match r.outcome {
                    Outcome::Result(response) => response,
                    Outcome::Error(e) => panic!("expected a result for id {id}, got error {e:?}"),
                }
            }
            other => panic!("expected a response for id {id}, got {other:?}"),
        }
    }

    fn read_error(&mut self, id: u64) -> hephaestus_protocol::RpcError {
        match self.read_frame() {
            Some(ServerMessage::Response(r)) if r.id == Some(RequestId::Number(id)) => {
                match r.outcome {
                    Outcome::Error(e) => e,
                    Outcome::Result(response) => {
                        panic!("expected an error for id {id}, got a result: {response:?}")
                    }
                }
            }
            other => panic!("expected a response for id {id}, got {other:?}"),
        }
    }

    fn initialize(&mut self, id: u64) {
        self.send(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "concurrency-e2e/0".to_string(),
            },
        );
        match self.read_response(id) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    fn create_session(&mut self, id: u64, cwd: &str) -> hephaestus_events::SessionId {
        self.send(
            id,
            Request::CreateSession {
                cwd: cwd.to_string(),
                model: "echo".to_string(),
                parent: None,
                forked_from: None,
            },
        );
        match self.read_response(id) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// Polls `log/events` until `WorkspaceSnapshotted` (the threaded tail's own last append,
    /// `Server::handle_turn_finished`'s doc) appears, or panics after a bounded number of
    /// attempts — a real poll of the server's own authoritative state, not a blind sleep: the
    /// server always answers `log/events` truthfully and promptly (it never blocks on the turn
    /// thread — that is this whole task's point), so this terminates as soon as the turn
    /// thread's own `Inbound::TurnFinished` has been processed, and reports a real failure
    /// (rather than hanging) if it never is.
    fn wait_for_workspace_snapshotted(
        &mut self,
        id_start: u64,
        session: &hephaestus_events::SessionId,
    ) -> Vec<hephaestus_events::Event> {
        for attempt in 0..200u64 {
            self.send(
                id_start + attempt,
                Request::GetEvents {
                    session: session.clone(),
                    from_seq: Seq(0),
                    limit: 1000,
                    kinds: None,
                },
            );
            let events = match self.read_response(id_start + attempt) {
                Response::Events { events, .. } => events,
                other => panic!("expected Events, got {other:?}"),
            };
            if events.iter().any(|e| {
                matches!(
                    e.body,
                    EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. })
                )
            }) {
                return events;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("WorkspaceSnapshotted never appeared for {session:?} after 200 polls");
    }
}

/// Builds a one-connection harness: a fresh `Server` (real `EchoIngredients`/`CoreSystemClock`
/// — Global Constraint 4's boundary: no `core`/`providers` types named directly here, only
/// `hephaestus_server`'s own public re-exports, mirroring every other e2e suite in this crate),
/// `Server::enable_turn_threads` called BEFORE `dispatch_loop` starts (never after — see that
/// seam's own doc on why spawning a turn thread against a `Server` nobody is polling yet would
/// deadlock), and a real `spawn_connection`/`dispatch_loop` pair over a real pipe, run inside
/// `std::thread::scope` so the harness can join it at the end of every test.
fn with_harness<F: FnOnce(&mut Client, &std::path::Path)>(max_turns: Option<u32>, test: F) {
    with_harness_ingredients(max_turns, Box::new(EchoIngredients), test);
}

/// Like [`with_harness`], but over an arbitrary `AgentIngredients` — concurrent-turns-plan.md
/// Task 3c's own addition, so `a_second_submit_on_a_busy_session_is_refused_with_no_new_events`
/// can hold the first turn open on a [`TurnGate`] (below) rather than racing its completion
/// against unrelated pipe I/O (review section 6's own de-race instruction: "a script that
/// blocks until the test releases it").
fn with_harness_ingredients<F: FnOnce(&mut Client, &std::path::Path)>(
    max_turns: Option<u32>,
    ingredients: Box<dyn AgentIngredients>,
    test: F,
) {
    let db_path = unique_temp_path("db");
    let store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("open store");
    let mut server = Server::with_ingredients(store, ingredients, Box::new(CoreSystemClock));
    if let Some(max_turns) = max_turns {
        server.set_max_turns(max_turns);
    }
    server.enable_turn_threads();

    let pending = AtomicUsize::new(0);
    let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
    let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");
    let cwd = std::env::temp_dir();

    std::thread::scope(|scope| {
        let inbound_tx = server.inbound_sender();
        spawn_connection(
            scope,
            ConnectionId::FIRST_REMOTE,
            inbound_tx,
            &pending,
            BufReader::new(server_read),
            server_write,
            None,
        );
        let pending_ref = &pending;
        let dispatch = scope.spawn(move || dispatch_loop(&mut server, pending_ref));

        let mut client = Client {
            writer: client_write,
            reader: BufReader::new(client_read),
        };
        test(&mut client, &cwd);
        drop(client);

        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once the connection disconnects");
    });
}

// `turns_idle()` is `pub(crate)` and cannot be named from this file (a separate crate, like
// every integration test under `tests/`) — see `Server::turns_idle`'s own doc and
// `crates/server/src/dispatch.rs`'s `turns_idle_is_false_with_a_live_turn_and_no_connections`,
// which proves the vacuous-idle and live-turn cases inline instead, by direct registry
// manipulation, and names this file as the reason it has to.

/// The core smoke test: a threaded turn actually runs, its acceptance response carries the
/// Phase A `TurnEndReason::Completed` stand-in (Constraint 20 — corrected by Task 6), and its
/// dispatch-side tail (`Head` capture, `WorkspaceSnapshotted`) lands on the log exactly once,
/// the same way the inline path's tail always has.
#[test]
fn a_threaded_turn_completes_and_appends_workspace_snapshotted() {
    with_harness(None, |client, cwd| {
        client.initialize(1);
        let session = client.create_session(2, &cwd.to_string_lossy());
        client.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        );
        match client.read_response(3) {
            Response::TurnSubmitted { reason, .. } => {
                // Phase A's own stand-in (concurrent-turns-plan.md Constraint 20): the real
                // outcome is not known at acceptance, so this is a lie the wire carries until
                // Task 6 reshapes `Response::TurnSubmitted` to stop carrying a reason at all —
                // asserted here so a reader of this test sees the stand-in's own shape, not
                // just its existence.
                assert_eq!(
                    reason,
                    TurnEndReason::Completed,
                    "Phase A's stand-in always answers Completed, regardless of how the turn \
                     actually ends"
                );
            }
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        let events = client.wait_for_workspace_snapshotted(100, &session);
        assert!(
            events
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnStarted { .. }))),
            "the threaded turn must still log TurnStarted"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. }))),
            "the threaded turn must still log TurnEnded"
        );
    });
}

/// concurrent-turns-plan.md Task 3's own test list: "a second `turn/submit` on a busy session
/// is refused and appends no events at all" — the atomic-refusal discipline
/// `submit_turn_with_unknown_skill_name_errors_with_no_new_events` already holds for skills,
/// extended here to session-busy.
///
/// **De-raced in Task 3c (review section 6, MED): synchronizes on the registry's own state,
/// not on timing.** The original version of this test sent `SubmitTurn` #2 immediately after
/// #1's acceptance response, arguing that was enough because the registry entry is inserted
/// before that response is emitted — true, but REMOVAL is asynchronous: with `EchoIngredients`
/// (which completes near-instantly) the echo turn's own `Inbound::TurnFinished` could win the
/// race against frame #2 arriving on the shared inbound channel, clearing the registry entry
/// before frame #2 is even processed and turning this into a flake (a fresh, ACCEPTED turn 1,
/// not the refusal this test means to prove). [`GatedIngredients`] closes that window for real:
/// the first turn's own provider is held open on a [`TurnGate`] the test controls directly, so
/// the registry entry is GUARANTEED still present — not merely assumed present by winning a
/// timing race — for as long as the test needs it to be, and is released only once the busy
/// refusal has already been asserted.
#[test]
fn a_second_submit_on_a_busy_session_is_refused_with_no_new_events() {
    let gate = TurnGate::new();
    let gate_for_harness = std::sync::Arc::clone(&gate);
    with_harness_ingredients(None, Box::new(GatedIngredients(gate_for_harness)), |client, cwd| {
        client.initialize(1);
        let session = client.create_session(2, &cwd.to_string_lossy());
        client.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("first")],
                skills: vec![],
            },
        );
        // Read the FIRST turn's acceptance response before sending the second — proof the
        // registry entry is already visible: acceptance itself only happens after the entry
        // was inserted (`dispatch_submit_turn_threaded`'s own numbered steps 2 then 4). The
        // first turn's own provider is still parked on `gate` at this point — it CANNOT have
        // reached `Inbound::TurnFinished` yet, so the registry entry `SubmitTurn` #2 sees below
        // is real, not a timing assumption.
        match client.read_response(3) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted for the first submit, got {other:?}"),
        }
        client.send(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("second, while busy")],
                skills: vec![],
            },
        );
        let error = client.read_error(4);
        assert!(
            error.message.contains("TurnInFlight") || format!("{error:?}").contains("TurnInFlight"),
            "expected the Phase A TurnInFlight stand-in, got {error:?}"
        );

        // Only now released — the busy refusal above is already durably asserted, so letting
        // the first turn actually finish can no longer race it.
        gate.release();

        // Drain until the first turn's own tail lands, then confirm the SECOND submission
        // appended nothing: every event on the log traces to turn 0 (the first submit), never
        // a turn 1 the refused second submission would have opened.
        let events = client.wait_for_workspace_snapshotted(1000, &session);
        for event in &events {
            if let EventBody::Journal(JournalEvent::TurnStarted { turn, .. }) = &event.body {
                assert_eq!(
                    turn.0, 0,
                    "the refused second submission must never have opened turn 1"
                );
            }
        }
    });
}

/// concurrent-turns-plan.md Task 3's own test list (folded into Task 3 rather than deferred to
/// 3b, since it needs only one session): `turn/submit` past `[concurrency] max_turns` is
/// refused with the same Phase A stand-in, carrying the bound in the message.
#[test]
fn submitting_with_max_turns_already_at_zero_is_refused_immediately() {
    // `set_max_turns(0)` — the degenerate case that needs no second session to observe: the
    // registry is "full" before this test ever submits anything.
    with_harness(Some(0), |client, cwd| {
        client.initialize(1);
        let session = client.create_session(2, &cwd.to_string_lossy());
        client.send(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("never runs")],
                skills: vec![],
            },
        );
        let error = client.read_error(3);
        assert!(
            format!("{error:?}").contains("TurnInFlight"),
            "expected the Phase A TurnInFlight stand-in for a full registry, got {error:?}"
        );
        assert!(
            format!("{error:?}").contains("concurrently running"),
            "the refusal must name the bound, per concurrent-turns.md §4.2's own ruling \
             (\"carrying the requested session — with the bound named in the message\"), got \
             {error:?}"
        );
    });
}

fn init_msg(id: u64) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request: Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "concurrency-e2e/0".to_string(),
        },
    }
}

fn create_session_msg(id: u64, cwd: &str) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request: Request::CreateSession {
            cwd: cwd.to_string(),
            model: "echo".to_string(),
            parent: None,
            forked_from: None,
        },
    }
}

fn submit_turn_msg(id: u64, session: hephaestus_events::SessionId) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request: Request::SubmitTurn {
            session,
            content: vec![ContentBlock::text("hello")],
            skills: vec![],
        },
    }
}

fn get_events_msg(id: u64, session: hephaestus_events::SessionId) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request: Request::GetEvents {
            session,
            from_seq: Seq(0),
            limit: 1000,
            kinds: None,
        },
    }
}

/// concurrent-turns.md §10's own named test, verbatim: "a test asserts the two paths produce
/// identical event sequences for one turn." Runs the SAME scripted, tool-free `EchoIngredients`
/// turn once INLINE (a bare `Server`, driven only through [`Server::handle`] — Global
/// Constraint 4's other half, `turn_threads` at its default `false`) and once THREADED (this
/// file's own harness, over a real pipe and `dispatch_loop`), against the SAME real `cwd`
/// (`std::env::temp_dir()`, on the SAME machine) so `WorkspaceSnapshotted`'s own git-repo
/// status has no reason to differ between the two runs either. Compares the ORDERED sequence of
/// `Event::kind()` — the wire discriminant — rather than full equality: `Seq`, session id and
/// `at` legitimately differ (two independent sessions; the threaded harness runs a real
/// `SystemClock`, the inline run below a fixed one), and the property concurrent-turns.md §10
/// actually asks for is that the SAME STEPS happen in the SAME ORDER, not that two independent
/// runs mint identical timestamps.
#[test]
fn inline_and_threaded_event_sequences_are_identical_for_one_echo_turn() {
    let cwd = std::env::temp_dir();

    let inline_kinds: Vec<&'static str> = {
        let store = SessionStore::open(&unique_temp_path("inline-db"), Box::new(SystemClock))
            .expect("open store");
        let mut server =
            Server::with_ingredients(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
        server.handle(init_msg(1));
        let out = server.handle(create_session_msg(2, &cwd.to_string_lossy()));
        let session = match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };
        let out = server.handle(submit_turn_msg(3, session.clone()));
        match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::TurnSubmitted { reason, .. }) => {
                    assert_eq!(*reason, TurnEndReason::Completed);
                }
                other => panic!("expected TurnSubmitted, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }
        let out = server.handle(get_events_msg(4, session));
        match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Events { events, .. }) => {
                    events.iter().map(hephaestus_events::Event::kind).collect()
                }
                other => panic!("expected Events, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }
    };

    let threaded_kinds: Vec<&'static str> = {
        let mut kinds = Vec::new();
        with_harness(None, |client, harness_cwd| {
            client.initialize(1);
            let session = client.create_session(2, &harness_cwd.to_string_lossy());
            client.send(3, submit_turn_msg(3, session.clone()).request);
            match client.read_response(3) {
                Response::TurnSubmitted { reason, .. } => {
                    // Phase A's own stand-in (Constraint 20) — always `Completed` regardless of
                    // the turn's real outcome, unlike the inline run's REAL `TurnEndReason`
                    // asserted above. Not compared to the inline run's reason for that exact
                    // reason; only the two event-kind SEQUENCES are.
                    let _ = reason;
                }
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
            let events = client.wait_for_workspace_snapshotted(200, &session);
            kinds = events.iter().map(hephaestus_events::Event::kind).collect();
        });
        kinds
    };

    assert_eq!(
        inline_kinds, threaded_kinds,
        "the inline and threaded paths must produce identical event-kind sequences for the \
         same scripted turn (concurrent-turns.md §10)"
    );
    assert!(
        inline_kinds.contains(&"turn_started") && inline_kinds.contains(&"turn_ended"),
        "sanity: a real turn ran on both paths, not an empty log: {inline_kinds:?}"
    );
}

/// concurrent-turns-plan.md Task 3c (review section 1, HIGH — B1's own mirror of the bare-
/// server test in `dispatch.rs`): concurrent-turns.md §10, "`serve`-driven servers always use
/// turn threads," proven through a REAL `transport::serve` call rather than by inspecting
/// `Server.turn_threads` directly (private to `hephaestus_server::dispatch`, unreachable from
/// this file anyway). [`GatedIngredients`] holds the turn's own provider open on a
/// [`TurnGate`] the test controls: if `serve` still ran this turn INLINE, the single dispatch
/// thread would be blocked inside `Agent::run_turn` — parked on `TurnGate::wait` — and could
/// never even process, let alone answer, the `turn/submit` request itself, so this test would
/// hang until ITS OWN bounded wait fails it. It answers promptly instead, before the gate is
/// ever released — direct proof `serve` selected the threaded path automatically, with no
/// caller ever naming `Server::enable_turn_threads`.
///
/// Ignored as of the coordinator's Task 3c revert (measured 2026-09-19 23:29, tree hung 9h on
/// the flipped selector -- see `transport::serve`'s own doc): `serve` no longer calls
/// `Server::enable_turn_threads` at its own entry, so this test's premise -- that `serve` always
/// threads -- is false of the CURRENT tree on purpose, not a regression. Un-ignore when Task 4
/// flips the selector back (concurrent-turns-plan.md Task 4's own Done line names this test).
#[test]
#[ignore = "concurrent-turns-plan.md Task 4 flips the selector"]
fn a_serve_driven_server_answers_turn_submitted_at_acceptance_while_the_turn_still_runs() {
    let gate = TurnGate::new();
    let db_path = unique_temp_path("serve-selector-db");
    let store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("open store");
    let mut server = Server::with_ingredients(
        store,
        Box::new(GatedIngredients(std::sync::Arc::clone(&gate))),
        Box::new(CoreSystemClock),
    );
    let cwd = std::env::temp_dir();

    let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
    let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");

    std::thread::scope(|scope| {
        scope.spawn(move || serve(&mut server, BufReader::new(server_read), server_write));

        let mut client = Client {
            writer: client_write,
            reader: BufReader::new(client_read),
        };
        client.initialize(1);
        let session = client.create_session(2, &cwd.to_string_lossy());
        client.send(3, submit_turn_msg(3, session).request);

        // A background forwarder, so the main thread can bound the wait (this codebase's own
        // idiom for exactly this shape — `crates/gateway/src/lib.rs`'s
        // `a_controls_bearing_daemon_admits_a_real_client_and_completes_a_turn_without_panicking`).
        // Detached deliberately: if this assertion is ever WRONG (the inline path silently
        // re-engages), the read blocks forever on a gate nobody released — a detached thread
        // fails this ONE test loudly via the timeout below rather than hanging the whole
        // `std::thread::scope` this test's own client thread lives in.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(client.read_response(3));
        });
        let response = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or_else(|_| {
                panic!(
                    "no response within 2s — `serve` appears to be running this turn INLINE \
                     (dispatch blocked in Agent::run_turn, parked on TurnGate::wait), not \
                     threaded; Server::enable_turn_threads must be called at serve's own entry"
                )
            });
        match response {
            Response::TurnSubmitted { reason, .. } => {
                assert_eq!(
                    reason,
                    TurnEndReason::Completed,
                    "Phase A's stand-in always answers Completed at acceptance"
                );
            }
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }

        // Release now that acceptance is proven to have arrived without the turn's own
        // provider ever unblocking — let the connection close cleanly so `serve` can return
        // and this scope can join it.
        gate.release();
    });
}
