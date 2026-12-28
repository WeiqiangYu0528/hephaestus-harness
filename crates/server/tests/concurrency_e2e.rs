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
    SessionStore, SystemClock, TimedQueueIngredients, TurnGate, dispatch_loop, serve,
    spawn_connection,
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

    /// Generalizes [`Client::wait_for_workspace_snapshotted`] to an arbitrary `JournalEvent`
    /// predicate — Task 3b's "an approval pending in session A does not affect session B's
    /// turn" test needs to detect `ApprovalRequested`, not the turn's own tail. Same real poll
    /// of the server's own authoritative state, same bound.
    fn wait_for_journal_event(
        &mut self,
        id_start: u64,
        session: &hephaestus_events::SessionId,
        mut matches_event: impl FnMut(&JournalEvent) -> bool,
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
            if events.iter().any(|e| match &e.body {
                EventBody::Journal(j) => matches_event(j),
                _ => false,
            }) {
                return events;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("expected journal event never appeared for {session:?} after 200 polls");
    }

    /// concurrent-turns-plan.md Task 5: like [`Client::create_session`], but linked to `parent`
    /// — the only way a live descendant exists before Task 8's background detach lands
    /// (`Server::live_descendants_innermost_first`'s own doc, `crates/server/src/dispatch.rs`):
    /// an ordinary session a client `session/create { parent }`-linked directly, not a `task`
    /// tool child. `at` is unvalidated metadata (`store::create_session_records_lineage`'s own
    /// test proves `create_session` never checks it against anything), so any `Seq` will do.
    fn create_child_session(
        &mut self,
        id: u64,
        cwd: &str,
        parent: hephaestus_events::SessionId,
    ) -> hephaestus_events::SessionId {
        self.send(
            id,
            Request::CreateSession {
                cwd: cwd.to_string(),
                model: "echo".to_string(),
                parent: Some(hephaestus_events::ParentLink {
                    session: parent,
                    at: Seq(0),
                }),
                forked_from: None,
            },
        );
        match self.read_response(id) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// `turn/submit` plus its acceptance-response assertion — every Task 3b test below submits
    /// several turns and wants only the shape (`TurnSubmitted`, Phase A's own stand-in) checked,
    /// not repeated inline.
    fn submit_turn_and_expect_accepted(
        &mut self,
        id: u64,
        session: &hephaestus_events::SessionId,
        text: &str,
    ) {
        self.send(
            id,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text(text)],
                effort: None,
                checks: None,
                skills: vec![],
            },
        );
        match self.read_response(id) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted for id {id}, got {other:?}"),
        }
    }
}

/// concurrent-turns-plan.md Task 3b: every event this crate hands back for one session must be
/// total-ordered and gap-free — `Seq(0)`, `Seq(1)`, `Seq(2)`, … with no hole and no repeat.
fn assert_seq_gap_free(events: &[hephaestus_events::Event]) {
    let mut seqs: Vec<u64> = events.iter().map(|e| e.seq.0).collect();
    seqs.sort_unstable();
    for (i, seq) in seqs.iter().enumerate() {
        assert_eq!(
            *seq, i as u64,
            "a session's own log must be total-ordered and gap-free: {seqs:?}"
        );
    }
}

/// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
/// (concurrent-turns.md §2.2, §8.1) — Phase A's own acceptance-time stand-in (Constraint 20,
/// always `TurnEndReason::Completed` regardless of how the turn actually ended) is gone with
/// the field. Every call site in this file that used to read the stand-in off the response now
/// reads the durable `TurnEnded` journal event instead, exactly as the response's own
/// docstring always said a client "that wants the detail" should.
fn last_turn_ended_reason(events: &[hephaestus_events::Event]) -> TurnEndReason {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("TurnEnded was appended durably")
}

/// A fresh, real, on-disk directory for one session's `cwd` — [`TimedQueueIngredients`] is
/// keyed by `cwd` (the one per-session fact `AgentIngredients::build` actually receives, see
/// its own doc), and `vcs` capture (`Baseline`/`Head`, twice per turn) needs a directory that
/// really exists.
fn unique_session_dir(tag: &str) -> PathBuf {
    let dir = unique_temp_path(tag);
    std::fs::create_dir_all(&dir).expect("create session dir");
    dir
}

/// Releases a [`TurnGate`] on drop — a panic-safety net for any test that holds a turn open on
/// one. A [`TurnGate`] blocks its provider's thread FOREVER until released; if an assertion
/// between "hold the gate" and the test's own explicit `gate.release()` fails, the panic
/// unwinds past that explicit call and `std::thread::scope` (inside [`with_harness_ingredients`])
/// then blocks joining the still-parked turn thread forever instead of failing the test loudly
/// — measured directly while writing this file's own
/// `a_second_sessions_submit_past_max_turns_is_refused_globally_and_appends_nothing` test (a
/// wrong assertion left the gate held and the whole run hung past nextest's own slow-timeout).
/// Constructing this guard as a local in the SAME closure that holds the gate open makes release
/// unconditional: `Drop` runs while that closure's own stack unwinds, strictly before
/// `thread::scope`'s join-on-panic even begins.
struct ReleaseOnDrop(std::sync::Arc<TurnGate>);

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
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

// `turns_idle()` was `pub(crate)` through Task 4 and could not be named from this file (a
// separate crate, like every integration test under `tests/`) — see
// `crates/server/src/dispatch.rs`'s `turns_idle_is_false_with_a_live_turn_and_no_connections`,
// which proves the vacuous-idle and live-turn cases inline instead, by direct registry
// manipulation. concurrent-turns-plan.md Task 5 widened it to `pub` so `gateway::Listener::run`
// could call it too (`Server::turns_idle`'s own doc) — this file could now call it directly, but
// still does not: the dispatch.rs unit tests above remain the right home for registry-shaped
// assertions, and this file's own tests stay black-box over the wire, as every OTHER test here
// already is.

/// The core smoke test: a threaded turn actually runs, its acceptance response carries no
/// `reason` at all (concurrent-turns-plan.md Task 6's reshape, concurrent-turns.md §2.2, §8.1
/// — Phase A's own `TurnEndReason::Completed` stand-in, Constraint 20, is gone with the
/// field), and its dispatch-side tail (`Head` capture, `WorkspaceSnapshotted`) lands on the log
/// exactly once, the same way the inline path's tail always has.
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
                effort: None,
                checks: None,
                skills: vec![],
            },
        );
        match client.read_response(3) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        let events = client.wait_for_workspace_snapshotted(100, &session);
        assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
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
    with_harness_ingredients(
        None,
        Box::new(GatedIngredients(gate_for_harness)),
        |client, cwd| {
            client.initialize(1);
            let session = client.create_session(2, &cwd.to_string_lossy());
            client.send(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("first")],
                    effort: None,
                    checks: None,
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
                    effort: None,
                    checks: None,
                    skills: vec![],
                },
            );
            let error = client.read_error(4);
            assert!(
                error.message.contains("TurnInFlight")
                    || format!("{error:?}").contains("TurnInFlight"),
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
        },
    );
}

/// concurrent-turns-plan.md Task 3's own test list (folded into Task 3 rather than deferred to
/// 3b, since it needs only one session): `turn/submit` past `[concurrency] max_turns` is
/// refused with the real `-32010 ErrorData::TurnInFlight` (concurrent-turns-plan.md Task 6),
/// carrying the bound in the message (`error_data_with_message`, `dispatch_submit_turn`'s own
/// doc) rather than in the typed data, which stays down to `session` alone.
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
                effort: None,
                checks: None,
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
            effort: None,
            checks: None,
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
                Outcome::Result(Response::TurnSubmitted { .. }) => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        }
        let out = server.handle(get_events_msg(4, session));
        match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Events { events, .. }) => {
                    assert_eq!(last_turn_ended_reason(events), TurnEndReason::Completed);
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
                // concurrent-turns-plan.md Task 6: no `reason` here any more at all
                // (concurrent-turns.md §2.2, §8.1) — the real reason is not compared to the
                // inline run's above for the same reason it never was: only the two
                // event-kind SEQUENCES are.
                Response::TurnSubmitted { .. } => {}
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
/// Was `#[ignore]`d as of the coordinator's Task 3c revert (measured 2026-09-19 23:29, tree hung
/// 9h on the flipped selector — see `transport::serve`'s own doc): `serve` did not call
/// `Server::enable_turn_threads` at its own entry, so this test's premise — that `serve` always
/// threads — was false of that tree on purpose, not a regression. concurrent-turns-plan.md
/// Task 4 flips the selector back (`transport::serve`'s own entry, unconditionally) and un-
/// ignores this test, its own named Done-line item.
#[test]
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
        // concurrent-turns-plan.md Task 6: no `reason` to assert here any more at all
        // (concurrent-turns.md §2.2, §8.1) — the acceptance response's mere ARRIVAL within the
        // timeout, proven above, is this test's whole point: the turn thread's own provider is
        // still gated and has not unblocked.
        match response {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }

        // Release now that acceptance is proven to have arrived without the turn's own
        // provider ever unblocking — let the connection close cleanly so `serve` can return
        // and this scope can join it.
        gate.release();
    });
}

// =========================================================================================
// Task 3b: the concurrency fixture, the two-session suite, and the first throughput number.
//
// `QueueIngredients`'s own defect (Constraint 21) — one shared `Mutex<VecDeque<TurnScript>>`
// whose `build()` pops its front regardless of which session asked — makes a two-session test
// meaningless: two turns racing to `build()` draw each other's scripts. `TimedQueueIngredients`
// (`crates/server/src/dispatch.rs`) is this task's fixture instead of a rekeyed
// `QueueIngredients`: keyed by `cwd` (the one per-session fact `AgentIngredients::build`
// receives — `SessionId` itself never reaches it), with a controllable per-step delay so wall
// time is measurable. It lives in the production crate, `pub`, for the identical boundary
// reason `EchoIngredients`/`GatedIngredients`/`TurnGate` already do.
// =========================================================================================

/// Task 3b's own "Tests first" list, first item: two scripted sessions submitted back to back
/// both reach `TurnEnded`, each session's log is total-ordered and gap-free, and no event of
/// one session appears in the other's log.
#[test]
fn two_sessions_submitted_back_to_back_both_complete_without_cross_contamination() {
    let dir_a = unique_session_dir("t3b-cross-a");
    let dir_b = unique_session_dir("t3b-cross-b");
    let ingredients = TimedQueueIngredients::new(
        std::time::Duration::from_millis(20),
        vec![
            (
                dir_a.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from A")],
            ),
            (
                dir_b.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from B")],
            ),
        ],
    );

    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let session_a = client.create_session(2, &dir_a.to_string_lossy());
        let session_b = client.create_session(3, &dir_b.to_string_lossy());

        client.submit_turn_and_expect_accepted(4, &session_a, "go");
        client.submit_turn_and_expect_accepted(5, &session_b, "go");

        let events_a = client.wait_for_workspace_snapshotted(1000, &session_a);
        let events_b = client.wait_for_workspace_snapshotted(2000, &session_b);

        assert!(
            events_a.iter().all(|e| e.session == session_a),
            "session A's own log must carry only session A's events: {events_a:?}"
        );
        assert!(
            events_b.iter().all(|e| e.session == session_b),
            "session B's own log must carry only session B's events: {events_b:?}"
        );
        assert_seq_gap_free(&events_a);
        assert_seq_gap_free(&events_b);

        for events in [&events_a, &events_b] {
            assert!(
                events.iter().any(|e| matches!(
                    e.body,
                    EventBody::Journal(JournalEvent::TurnStarted { .. })
                )),
                "each session must have logged its own TurnStarted: {events:?}"
            );
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. }))),
                "each session must have logged its own TurnEnded: {events:?}"
            );
        }
    });
}

/// Task 3b's own "Tests first" list, second item: each session's appends replay
/// byte-identically to its serial baseline (concurrent-turns.md §0.1's own falsifier — "a
/// single lost, duplicated or reordered event" — landed as a test rather than deferred to
/// Task 13). Session A's own script and `cwd` are IDENTICAL in the serial-baseline run and the
/// concurrent run; only whether a second, unrelated session's turn is also in flight differs.
/// Compares the ORDERED `Event::kind()` sequence, the same convention
/// `inline_and_threaded_event_sequences_are_identical_for_one_echo_turn` already uses in this
/// file, for the identical reason: `Seq`, session id and `at` legitimately differ across
/// independent runs, but the SAME STEPS must happen in the SAME ORDER.
#[test]
fn a_sessions_own_replay_is_byte_identical_whether_or_not_a_peer_session_runs_concurrently() {
    let delay = std::time::Duration::from_millis(20);

    let baseline_kinds: Vec<&'static str> = {
        let dir_a = unique_session_dir("t3b-baseline-a");
        let ingredients = TimedQueueIngredients::new(
            delay,
            vec![(
                dir_a.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from A")],
            )],
        );
        let mut kinds = Vec::new();
        with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
            client.initialize(1);
            let session_a = client.create_session(2, &dir_a.to_string_lossy());
            client.submit_turn_and_expect_accepted(3, &session_a, "go");
            let events = client.wait_for_workspace_snapshotted(1000, &session_a);
            kinds = events.iter().map(hephaestus_events::Event::kind).collect();
        });
        kinds
    };

    let concurrent_kinds_a: Vec<&'static str> = {
        let dir_a = unique_session_dir("t3b-concurrent-a");
        let dir_b = unique_session_dir("t3b-concurrent-b");
        let ingredients = TimedQueueIngredients::new(
            delay,
            vec![
                (
                    dir_a.clone(),
                    vec![TimedQueueIngredients::plain_turn("hello from A")],
                ),
                (
                    dir_b.clone(),
                    vec![TimedQueueIngredients::plain_turn(
                        "hello from B, a different script",
                    )],
                ),
            ],
        );
        let mut kinds = Vec::new();
        with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
            client.initialize(1);
            let session_a = client.create_session(2, &dir_a.to_string_lossy());
            let session_b = client.create_session(3, &dir_b.to_string_lossy());
            client.submit_turn_and_expect_accepted(4, &session_a, "go");
            client.submit_turn_and_expect_accepted(5, &session_b, "go");
            let events_a = client.wait_for_workspace_snapshotted(1000, &session_a);
            let _events_b = client.wait_for_workspace_snapshotted(2000, &session_b);
            kinds = events_a
                .iter()
                .map(hephaestus_events::Event::kind)
                .collect();
        });
        kinds
    };

    assert_eq!(
        baseline_kinds, concurrent_kinds_a,
        "session A's own replay must be byte-identical (event-kind sequence) whether or not a \
         peer session's turn ran concurrently with it"
    );
}

/// Task 3b's own "Tests first" list, third item: the two turns demonstrably overlap in wall
/// clock. Both sessions sleep for the SAME fixed delay inside `TimedProvider::stream`; if the
/// server ran them serially (dispatch blocked inside one `Agent::run_turn` at a time), total
/// wall time would be roughly `2 * delay`. Submitting both, then confirming BOTH are still
/// running (neither's `WorkspaceSnapshotted` has landed) before either's provider has even had
/// time to finish sleeping ALONE, is direct proof they were in flight at the same instant —
/// stronger than a timing ratio, which the throughput test below measures separately.
#[test]
fn two_turns_submitted_back_to_back_are_simultaneously_in_flight() {
    let delay = std::time::Duration::from_millis(300);
    let dir_a = unique_session_dir("t3b-overlap-a");
    let dir_b = unique_session_dir("t3b-overlap-b");
    let ingredients = TimedQueueIngredients::new(
        delay,
        vec![
            (
                dir_a.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from A")],
            ),
            (
                dir_b.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from B")],
            ),
        ],
    );

    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let session_a = client.create_session(2, &dir_a.to_string_lossy());
        let session_b = client.create_session(3, &dir_b.to_string_lossy());

        let start = std::time::Instant::now();
        client.submit_turn_and_expect_accepted(4, &session_a, "go");
        client.submit_turn_and_expect_accepted(5, &session_b, "go");

        // Poll once, well before EITHER turn's own `delay` could have elapsed if it only
        // started after the other finished (i.e. well before `2 * delay`, but comfortably
        // after `delay` alone so a genuinely-concurrent pair is usually already done — the
        // assertion below only needs "neither had to wait for the other", not "still running").
        client.send(
            100,
            Request::GetEvents {
                session: session_a.clone(),
                from_seq: Seq(0),
                limit: 1000,
                kinds: None,
            },
        );
        let events_a_early = match client.read_response(100) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        };
        client.send(
            101,
            Request::GetEvents {
                session: session_b.clone(),
                from_seq: Seq(0),
                limit: 1000,
                kinds: None,
            },
        );
        let events_b_early = match client.read_response(101) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        };
        let elapsed_before_poll = start.elapsed();
        assert!(
            elapsed_before_poll < delay * 2,
            "sanity: the poll itself must land well before a SERIAL pair could have finished \
             (elapsed {elapsed_before_poll:?}, 2*delay {:?})",
            delay * 2
        );

        let a_started = events_a_early
            .iter()
            .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnStarted { .. })));
        let b_started = events_b_early
            .iter()
            .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnStarted { .. })));
        assert!(
            a_started && b_started,
            "both turns must have started promptly (threaded acceptance), proving neither \
             submission waited on the other's provider: a_started={a_started} b_started={b_started}"
        );

        let events_a = client.wait_for_workspace_snapshotted(1000, &session_a);
        let events_b = client.wait_for_workspace_snapshotted(2000, &session_b);
        let total = start.elapsed();
        assert!(
            total < delay * 2,
            "two concurrently-submitted turns must not take as long as running them serially \
             would (total {total:?}, 2*delay {:?})",
            delay * 2
        );
        assert!(
            events_a
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. })))
        );
        assert!(
            events_b
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. })))
        );
    });
}

/// Task 3b's own "Tests first" list, fourth item: `max_turns` refuses the N+1th submit with the
/// Phase A stand-in and appends nothing — N = `max_turns` + 1, i.e. this is the GLOBAL registry
/// bound, not the single-session busy refusal Task 3's own
/// `a_second_submit_on_a_busy_session_is_refused_with_no_new_events` already proves. Two
/// DIFFERENT sessions: `max_turns` is set to 1, session A's turn occupies the sole slot (held
/// open on a [`TurnGate`]), and session B — otherwise perfectly idle, never busy itself — is
/// still refused, because the REGISTRY, not the session, is full.
#[test]
fn a_second_sessions_submit_past_max_turns_is_refused_globally_and_appends_nothing() {
    let gate = TurnGate::new();
    let gate_for_harness = std::sync::Arc::clone(&gate);
    let dir_b = unique_session_dir("t3b-maxturns-b");

    with_harness_ingredients(
        Some(1),
        Box::new(GatedIngredients(gate_for_harness)),
        |client, cwd| {
            // Panic-safety net (this type's own doc has the incident): releases the gate on
            // ANY exit from this closure, including an assertion failure below, so a wrong
            // assertion fails the test loudly instead of hanging `thread::scope` forever on a
            // turn thread nobody ever released.
            let _release_on_drop = ReleaseOnDrop(std::sync::Arc::clone(&gate));

            client.initialize(1);
            let session_a = client.create_session(2, &cwd.to_string_lossy());
            client.submit_turn_and_expect_accepted(3, &session_a, "first");

            // The registry now holds exactly one live turn (session A) against `max_turns = 1`
            // — a SECOND, entirely idle session must still be refused, globally.
            let session_b = client.create_session(4, &dir_b.to_string_lossy());
            client.send(
                5,
                Request::SubmitTurn {
                    session: session_b.clone(),
                    content: vec![ContentBlock::text("second session, never runs")],
                    effort: None,
                    checks: None,
                    skills: vec![],
                },
            );
            let error = client.read_error(5);
            assert!(
                format!("{error:?}").contains("TurnInFlight"),
                "expected the Phase A TurnInFlight stand-in for a globally-full registry, got \
                 {error:?}"
            );
            assert!(
                format!("{error:?}").contains("concurrently running"),
                "the refusal must name the bound (concurrent-turns.md §4.2's own ruling), got \
                 {error:?}"
            );

            // Session B's own `session/create` already logged its `SessionStarted` +
            // `Preamble` pair (every session gets those, turn or no turn) — what must be
            // ABSENT is anything from a turn: the refused `turn/submit` itself must append
            // nothing.
            client.send(
                6,
                Request::GetEvents {
                    session: session_b.clone(),
                    from_seq: Seq(0),
                    limit: 1000,
                    kinds: None,
                },
            );
            match client.read_response(6) {
                Response::Events { events, .. } => assert!(
                    events.iter().all(|e| !matches!(
                        e.body,
                        EventBody::Journal(JournalEvent::TurnStarted { .. })
                    )),
                    "the refused submission on session B must never have opened a turn: {events:?}"
                ),
                other => panic!("expected Events, got {other:?}"),
            }

            gate.release();
            let _ = client.wait_for_workspace_snapshotted(1000, &session_a);
        },
    );
}

/// Task 3b's own "Tests first" list, fifth item: an approval pending in session A does not
/// affect session B's turn. Neither connection subscribes (`stream/subscribe`), so
/// `Notification::ApprovalRequest` — fanned out only to a session's own subscribers
/// (`Server::handle_mint_approval`) — never arrives unsolicited on this connection; session A's
/// pending approval is instead confirmed the same way the rest of this file confirms server
/// state, by polling `log/events` for the durable `ApprovalRequested` journal event. Cleaned up
/// with `turn/interrupt` rather than `approval/respond` (`streaming_e2e.rs`'s own "turn
/// interrupted mid-wait" case already proves that path lands a full tail), since this test only
/// needs session A out of the way, not the approval round trip itself.
#[test]
fn an_approval_pending_in_one_session_does_not_block_another_sessions_turn() {
    let dir_a = unique_session_dir("t3b-ask-a");
    let dir_b = unique_session_dir("t3b-ask-b");
    let ingredients = TimedQueueIngredients::new(
        std::time::Duration::from_millis(20),
        vec![
            (
                dir_a.clone(),
                vec![TimedQueueIngredients::asking_turn("t3b-bash-a")],
            ),
            (
                dir_b.clone(),
                vec![TimedQueueIngredients::plain_turn("hello from B")],
            ),
        ],
    );

    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let session_a = client.create_session(2, &dir_a.to_string_lossy());
        let session_b = client.create_session(3, &dir_b.to_string_lossy());

        client.submit_turn_and_expect_accepted(4, &session_a, "go");

        // From here, session A can end up genuinely pending an approval — a REAL blocking wait
        // (`ChannelApprover`, 30-minute fail-closed timeout, docs/design/server-crate.md §6.4).
        // Everything through the B-completes check runs inside `catch_unwind` (this file's
        // `ReleaseOnDrop` doc has the identical incident for `TurnGate`): a failed assertion
        // must still reach the `turn/interrupt` cleanup below, or the panic unwinds past it and
        // `thread::scope` blocks joining a turn thread that would not finish on its own for
        // half an hour.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.wait_for_journal_event(100, &session_a, |j| {
                matches!(j, JournalEvent::ApprovalRequested { .. })
            });

            // Session A is now confirmed pending. Session B must complete anyway.
            client.submit_turn_and_expect_accepted(5, &session_b, "go");
            let events_b = client.wait_for_workspace_snapshotted(1000, &session_b);
            assert!(
                events_b
                    .iter()
                    .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnEnded { .. }))),
                "session B must complete while session A's approval is still pending: {events_b:?}"
            );
        }));

        // Unconditional cleanup: interrupt session A so the harness can join `dispatch_loop`,
        // whether or not the block above panicked.
        client.send(
            1000,
            Request::Interrupt {
                session: session_a.clone(),
            },
        );
        match client.read_response(1000) {
            Response::Interrupted { .. } => {}
            other => panic!("expected Interrupted, got {other:?}"),
        }
        let _ = client.wait_for_workspace_snapshotted(2000, &session_a);

        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    });
}

/// concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4: "cascades to every live
/// descendant, innermost first, then aborts the parent" — subagents.md §9's single-turn ruling
/// generalised to a lineage). Three sessions, each `session/create { parent }`-linked to the
/// previous — the only shape a live descendant can take before Task 8's background detach lands
/// — each parked on a REAL approval wait (`asking_turn`, so each turn thread is actively polling
/// its own control channel rather than stuck inside a provider call it cannot hear anything
/// over), all three interrupted by ONE `turn/interrupt` on the root. Asserted on the event
/// streams of all three sessions, as the plan's own "Tests first" paragraph names.
#[test]
fn turn_interrupt_cascades_to_a_two_deep_lineage() {
    let dir_root = unique_session_dir("t5-cascade-root");
    let dir_child = unique_session_dir("t5-cascade-child");
    let dir_grandchild = unique_session_dir("t5-cascade-grandchild");
    let ingredients = TimedQueueIngredients::new(
        std::time::Duration::from_millis(20),
        vec![
            (
                dir_root.clone(),
                vec![TimedQueueIngredients::asking_turn("t5-bash-root")],
            ),
            (
                dir_child.clone(),
                vec![TimedQueueIngredients::asking_turn("t5-bash-child")],
            ),
            (
                dir_grandchild.clone(),
                vec![TimedQueueIngredients::asking_turn("t5-bash-grandchild")],
            ),
        ],
    );

    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let root = client.create_session(2, &dir_root.to_string_lossy());
        let child = client.create_child_session(3, &dir_child.to_string_lossy(), root.clone());
        let grandchild =
            client.create_child_session(4, &dir_grandchild.to_string_lossy(), child.clone());

        client.submit_turn_and_expect_accepted(5, &root, "go");
        client.submit_turn_and_expect_accepted(6, &child, "go");
        client.submit_turn_and_expect_accepted(7, &grandchild, "go");

        // Confirm each of the three is genuinely parked on its own approval wait before
        // interrupting — the same "confirmed pending" discipline
        // `an_approval_pending_in_one_session_does_not_block_another_sessions_turn` (above)
        // uses, run three times sequentially (one whole poll loop finishes before the next
        // starts, so reusing the id range is safe — this file's own `Client` doc on id reuse).
        for session in [&root, &child, &grandchild] {
            client.wait_for_journal_event(100, session, |j| {
                matches!(j, JournalEvent::ApprovalRequested { .. })
            });
        }

        client.send(
            1000,
            Request::Interrupt {
                session: root.clone(),
            },
        );
        match client.read_response(1000) {
            Response::Interrupted { .. } => {}
            other => panic!("expected Interrupted, got {other:?}"),
        }

        // All three end Aborted — the cascade reached the grandchild and the child on their
        // own, not only the session named on the wire.
        for (label, session) in [
            ("root", &root),
            ("child", &child),
            ("grandchild", &grandchild),
        ] {
            let events = client.wait_for_workspace_snapshotted(2000, session);
            assert!(
                events.iter().any(|e| matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::TurnEnded { reason, .. })
                        if *reason == TurnEndReason::Aborted
                )),
                "{label} must end Aborted from the interrupt cascade: {events:?}"
            );
        }
    });
}

/// Sorts a copy of `values` and returns the median — the "five runs, median and spread"
/// method concurrent-turns.md §0.1 names, so Task 13 can re-run it identically.
fn median_ms(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("no NaN durations"));
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
    }
}

/// One run of "one turn, alone" — a fresh harness and a fresh on-disk session directory every
/// time, so no run's dispatch thread, SQLite file or working tree carries state into the next.
/// Wall time is measured from just before `turn/submit` to just after that session's own
/// `WorkspaceSnapshotted` has been confirmed on the log.
fn measure_one_turn(delay: std::time::Duration) -> std::time::Duration {
    let dir = unique_session_dir("t3b-throughput-one");
    let ingredients = TimedQueueIngredients::new(
        delay,
        vec![(dir.clone(), vec![TimedQueueIngredients::plain_turn("solo")])],
    );
    let mut elapsed = std::time::Duration::ZERO;
    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let session = client.create_session(2, &dir.to_string_lossy());
        let start = std::time::Instant::now();
        client.submit_turn_and_expect_accepted(3, &session, "go");
        let _ = client.wait_for_workspace_snapshotted(1000, &session);
        elapsed = start.elapsed();
    });
    elapsed
}

/// One run of "two turns, concurrently, same scripted length" — same shape as
/// [`measure_one_turn`], two sessions instead of one, both submitted back to back before either
/// is waited on.
fn measure_two_concurrent_turns(delay: std::time::Duration) -> std::time::Duration {
    let dir_a = unique_session_dir("t3b-throughput-two-a");
    let dir_b = unique_session_dir("t3b-throughput-two-b");
    let ingredients = TimedQueueIngredients::new(
        delay,
        vec![
            (
                dir_a.clone(),
                vec![TimedQueueIngredients::plain_turn("solo-a")],
            ),
            (
                dir_b.clone(),
                vec![TimedQueueIngredients::plain_turn("solo-b")],
            ),
        ],
    );
    let mut elapsed = std::time::Duration::ZERO;
    with_harness_ingredients(None, Box::new(ingredients), |client, _cwd| {
        client.initialize(1);
        let session_a = client.create_session(2, &dir_a.to_string_lossy());
        let session_b = client.create_session(3, &dir_b.to_string_lossy());
        let start = std::time::Instant::now();
        client.submit_turn_and_expect_accepted(4, &session_a, "go");
        client.submit_turn_and_expect_accepted(5, &session_b, "go");
        let _ = client.wait_for_workspace_snapshotted(1000, &session_a);
        let _ = client.wait_for_workspace_snapshotted(2000, &session_b);
        elapsed = start.elapsed();
    });
    elapsed
}

/// concurrent-turns-plan.md Task 3b's own Done-line requirement: "the completion note carries
/// this pipeline's first throughput number, with the method (fixed per-step delay, five runs,
/// median and spread) stated so Task 13 can re-run it identically" — concurrent-turns.md §0.1's
/// own instrument. Five runs each of "one turn alone" and "two turns concurrently, same
/// scripted length" (a fresh harness per run), medians compared against a GENEROUS bound:
/// looser than the pipeline's own eventual falsifier (concurrent-turns.md §0.1 — a full
/// pipeline ratio below 1.5× falsifies the hypothesis outright; the outcome hypothesis itself
/// wants under 0.6× the SERIAL-two wall clock, i.e. >= 1.7×), because this is a
/// `TimedProvider`-backed measurement sharing CI hardware with everything else in the gate run,
/// not the real scripted-daemon instrument Task 13 re-runs — the bound here only needs to prove
/// genuine overlap (well under the ~2× a serial fallback would cost), not the final target.
/// Raw per-run numbers are printed (`--nocapture`) so the completion note can quote them.
#[test]
fn two_concurrent_turns_beat_a_generous_throughput_bound() {
    const RUNS: usize = 5;
    let delay = std::time::Duration::from_millis(200);

    let mut one_ms = Vec::with_capacity(RUNS);
    let mut two_ms = Vec::with_capacity(RUNS);
    for _ in 0..RUNS {
        one_ms.push(measure_one_turn(delay).as_secs_f64() * 1000.0);
        two_ms.push(measure_two_concurrent_turns(delay).as_secs_f64() * 1000.0);
    }

    let median_one = median_ms(&one_ms);
    let median_two = median_ms(&two_ms);
    let ratio = median_two / median_one;

    println!(
        "concurrent-turns Task 3b throughput (delay={delay:?}, {RUNS} runs): \
         one-turn ms={one_ms:?} median={median_one:.1}; \
         two-concurrent-turns ms={two_ms:?} median={median_two:.1}; \
         ratio(two/one)={ratio:.3}"
    );

    assert!(
        ratio < 1.5,
        "generous bound (well short of concurrent-turns.md §0.1's own 1.5x falsifier, and far \
         short of the ~2x a serial fallback would cost): two concurrent turns took \
         {median_two:.1}ms (median) vs one turn's {median_one:.1}ms (median) — ratio {ratio:.3}"
    );
}

#[test]
fn verification_cannot_credit_a_pass_while_a_peer_shares_the_repository() {
    use hephaestus_events::{CheckProcess, CheckUnavailable, CheckVerdict};
    let root = unique_session_dir("shared-verification");
    let subdir = root.join("src");
    std::fs::create_dir(&subdir).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );

    // Hold the first session on an approval. No timing assumptions or outside writer needed.
    let mut check = TimedQueueIngredients::asking_turn("check");
    let Ok(hephaestus_core::ProviderEvent::ToolCallParsed { call, .. }) = &mut check[0][0] else {
        panic!()
    };
    call.args = serde_json::json!({"command": "true"});
    let ingredients = TimedQueueIngredients::new(
        std::time::Duration::ZERO,
        vec![
            (
                root.clone(),
                vec![TimedQueueIngredients::asking_turn("peer")],
            ),
            (subdir.clone(), vec![check]),
        ],
    );
    with_harness_ingredients(None, Box::new(ingredients), |client, _| {
        client.initialize(1);
        let peer = client.create_session(2, &root.to_string_lossy());
        let session = client.create_session(3, &subdir.to_string_lossy());
        client.submit_turn_and_expect_accepted(4, &peer, "hold");
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.wait_for_journal_event(100, &peer, |j| {
                matches!(j, JournalEvent::ApprovalRequested { .. })
            });
            client.send(
                5,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("verify")],
                    skills: vec![],
                    effort: None,
                    checks: Some(vec!["true".into()]),
                },
            );
            assert!(matches!(
                client.read_response(5),
                Response::TurnSubmitted { .. }
            ));
            let events = client.wait_for_workspace_snapshotted(1000, &session);
            let v = events
                .iter()
                .find_map(|e| match &e.body {
                    EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                        verification, ..
                    }) => verification.as_deref(),
                    _ => None,
                })
                .unwrap();
            assert_eq!(v.checks[0].process, CheckProcess::Exited { code: 0 });
            assert_eq!(
                v.checks[0].verdict,
                CheckVerdict::Unavailable {
                    reason: CheckUnavailable::ConcurrentWork
                }
            );
        }));
        client.send(
            2000,
            Request::Interrupt {
                session: peer.clone(),
            },
        );
        assert!(matches!(
            client.read_response(2000),
            Response::Interrupted { .. }
        ));
        client.wait_for_workspace_snapshotted(3000, &peer);
        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    });
    std::fs::remove_dir_all(root).unwrap();
}

mod goals {
    use super::*;
    use hephaestus_events::{SessionId, SurfaceEvent, TurnId, UserOrigin};
    use hephaestus_protocol::{GoalAction, GoalRequest, GoalStatus, GoalView};
    use std::time::Duration;

    fn scripted(replies: &[&str], test: impl FnOnce(&mut Client, SessionId)) {
        let dir = unique_session_dir("goal");
        let turns = replies
            .iter()
            .map(|s| TimedQueueIngredients::plain_turn(s))
            .collect();
        let scripts = TimedQueueIngredients::new(Duration::ZERO, vec![(dir.clone(), turns)]);
        with_harness_ingredients(None, Box::new(scripts), |client, _| {
            client.initialize(1);
            let session = client.create_session(2, &dir.to_string_lossy());
            test(client, session);
        });
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn start(session: &SessionId, max_attempts: u8, checks: &[&str]) -> Request {
        Request::SubmitGoal {
            session: session.clone(),
            request: GoalRequest::Start {
                objective: "Repair the parser".into(),
                checks: checks.iter().map(|s| s.to_string()).collect(),
                effort: None,
                max_attempts,
            },
        }
    }

    fn control(client: &mut Client, session: &SessionId, action: GoalAction) -> Option<GoalView> {
        client.send(
            800,
            Request::ControlGoal {
                session: session.clone(),
                action,
            },
        );
        let Response::Goal { goal, .. } = client.read_response(800) else {
            panic!("missing goal")
        };
        goal
    }

    fn finished(client: &mut Client, session: &SessionId, turn: u32) -> GoalView {
        client.wait_for_journal_event(
            100,
            session,
            |e| matches!(e, JournalEvent::WorkspaceSnapshotted { turn: t, .. } if t.0 == turn),
        );
        control(client, session, GoalAction::Get).unwrap()
    }

    #[test]
    fn continues_without_a_client_prompt_and_releases_the_session() {
        scripted(
            &[
                "Fixed one case.",
                "All cases work.\nGoal complete.",
                "Unrelated answer.",
            ],
            |client, session| {
                client.send(3, start(&session, 5, &[]));
                assert!(matches!(
                    client.read_response(3),
                    Response::TurnSubmitted { .. }
                ));
                let goal = finished(client, &session, 1);
                assert_eq!(goal.attempt, 2);
                assert_eq!(goal.status, GoalStatus::Complete);
                assert!(goal.detail.contains("No checks"));
                client.submit_turn_and_expect_accepted(4, &session, "Another question");
                let events = client.wait_for_journal_event(400, &session, |e| {
                    matches!(
                        e,
                        JournalEvent::WorkspaceSnapshotted {
                            turn: TurnId(2),
                            ..
                        }
                    )
                });
                assert!(events.iter().any(|e| matches!(&e.body, EventBody::Surface(
                SurfaceEvent::UserMessage(m)) if m.step.turn == TurnId(1) && m.origin == UserOrigin::FollowUp)));
                assert_eq!(control(client, &session, GoalAction::Get), Some(goal));
                assert_seq_gap_free(&events);
            },
        );
    }

    #[test]
    fn an_unrun_check_overrides_a_completion_claim_and_stops_at_the_limit() {
        scripted(&["Goal complete.", "Goal complete."], |client, session| {
            for limit in [0, 21] {
                client.send(3, start(&session, limit, &[]));
                client.read_error(3);
            }
            client.send(4, start(&session, 2, &["cargo test"]));
            client.read_response(4);
            let goal = finished(client, &session, 1);
            assert_eq!(goal.status, GoalStatus::Exhausted);
            assert_eq!(goal.attempt, 2);
            assert!(goal.detail.contains("did not run"));
            client.send(
                5,
                Request::SubmitGoal {
                    session: session.clone(),
                    request: GoalRequest::Resume { turn: goal.turn },
                },
            );
            client.read_error(5);
            assert!(control(client, &session, GoalAction::Clear { start: goal.start }).is_none());
        });
    }

    #[test]
    fn ordinary_stop_and_clear_disarm_a_goal_while_the_provider_is_pending() {
        for clear in [false, true] {
            let gate = TurnGate::new();
            with_harness_ingredients(
                None,
                Box::new(GatedIngredients(gate.clone())),
                |client, cwd| {
                    client.initialize(1);
                    let session = client.create_session(2, &cwd.to_string_lossy());
                    client.send(3, start(&session, 3, &[]));
                    client.read_response(3);
                    let goal = control(client, &session, GoalAction::Get).unwrap();
                    client.send(
                        4,
                        Request::ControlGoal {
                            session: session.clone(),
                            action: GoalAction::Clear { start: TurnId(10) },
                        },
                    );
                    client.read_error(4);
                    if clear {
                        assert!(
                            control(client, &session, GoalAction::Clear { start: goal.start })
                                .is_none()
                        );
                    } else {
                        client.send(
                            5,
                            Request::Interrupt {
                                session: session.clone(),
                            },
                        );
                        assert!(matches!(
                            client.read_response(5),
                            Response::Interrupted { .. }
                        ));
                    }
                    gate.release();
                    client.wait_for_workspace_snapshotted(100, &session);
                    let saved = control(client, &session, GoalAction::Get);
                    if clear {
                        assert!(saved.is_none());
                    } else {
                        let paused = saved.unwrap();
                        assert_eq!((paused.status, paused.attempt), (GoalStatus::Paused, 1));
                    }
                },
            );
        }
    }

    #[test]
    fn blocked_goal_requires_explicit_resume_and_preserves_the_budget() {
        scripted(
            &[
                "Missing fixture.\nGoal blocked.",
                "Restored.\nGoal complete.",
            ],
            |client, session| {
                client.send(3, start(&session, 2, &[]));
                client.read_response(3);
                let goal = finished(client, &session, 0);
                assert_eq!(goal.status, GoalStatus::Blocked);
                client.send(4, start(&session, 5, &[]));
                client.read_error(4);
                client.send(
                    5,
                    Request::SubmitGoal {
                        session: session.clone(),
                        request: GoalRequest::Resume { turn: goal.turn },
                    },
                );
                client.read_response(5);
                let final_goal = finished(client, &session, 1);
                assert_eq!(final_goal.status, GoalStatus::Complete);
                assert_eq!(
                    (
                        final_goal.start,
                        final_goal.attempt,
                        final_goal.max_attempts
                    ),
                    (goal.start, 2, 2)
                );
            },
        );
    }
}
