//! End-to-end proof of diffs-plan.md Task 7: `dispatch_submit_turn` captures a turn's workspace
//! baseline immediately before `Agent::new` and its head immediately after `agent.run_turn`
//! returns, then appends exactly one `JournalEvent::WorkspaceSnapshotted` via the ordinary
//! `notify_subscribers` fan-out path — before `Response::TurnSubmitted` is emitted — for every
//! `TurnEndReason` a live turn actually produces (docs/design/diffs.md §4.4, §2.8).
//!
//! Pure `Server::handle()` calls throughout — no real sockets or threads (`Server::with_ingredients`,
//! the bare/uncontrolled construction, server-crate.md §6.4.6). `write` never needs operator
//! approval under `AllowlistPolicy::v1`: only `bash` consults it at all
//! (`crates/core/src/policy.rs`'s `decide`), so there is no approval wait to script around, and
//! the whole suite still runs through the exact same synchronous dispatch path production does
//! (Global Constraint 7: `vcs`'s `git` calls are IO on the dispatch thread, not a second thread).
//!
//! Global Constraint 21: `git` is required by this suite and must fail loudly, never skip
//! silently — `init_repo` below `.expect()`s a clean `git init` rather than skipping the test.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ChangeStatus, ContentBlock, Delta, DrainMode, Event, EventBody, JournalEvent, Seq, SessionId,
    StopReason, ToolCallId, ToolCallRef, VcsStatus,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId, Response,
    ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore};

// ---------------------------------------------------------------------------------------
// Harness: a bare (uncontrolled) `Server` over a real, `git init`'d temp directory.
// ---------------------------------------------------------------------------------------

/// One step's scripted provider events; one turn's script is a sequence of these, mirroring
/// `streaming_e2e.rs`'s identically-named type aliases (each e2e file owns its own copy — there
/// is no shared test-support crate in this workspace, matching `crates/vcs`'s own tests).
type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-diffs-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// `git init`s `dir`. Global Constraint 21: `git` is required by this suite and must fail
/// loudly, never skip silently — the `.expect()` below is that failure, not a `#[ignore]`.
/// No identity is configured here: `hephaestus_vcs::git::Git` sets `GIT_AUTHOR_*`/
/// `GIT_COMMITTER_*` itself on every invocation it makes (diffs.md §2.7), so a captured commit
/// never depends on this fixture's — or the host's — `~/.gitconfig`.
fn init_repo(dir: &Path) {
    let status = std::process::Command::new("git")
        .arg("init")
        .arg("--quiet")
        .current_dir(dir)
        .status()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(status.success(), "git init failed in fixture at {dir:?}");
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script — the
/// same shape `streaming_e2e.rs`'s `ScriptedProvider` uses.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-diffs-e2e"
    }

    fn shape(
        &self,
        _ctx: &hephaestus_events::ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        Ok(ShapedRequest {
            body: serde_json::json!({}),
            witness: PrefixWitness {
                provider: "scripted-diffs-e2e".to_string(),
                model: "scripted-diffs-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let script = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("ScriptedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients` handing each `turn/submit` the next per-turn script off a shared queue —
/// real catalog (so the real `write` tool runs), real `AllowlistPolicy::v1` (irrelevant to
/// `write`, which it allows unconditionally), and `DenyingApprover` (never consulted: `write`
/// never asks).
struct QueueIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
}

impl AgentIngredients for QueueIngredients {
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    > {
        let steps = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .expect("QueueIngredients exhausted: more turns submitted than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-diffs-e2e".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }
}

fn usage() -> Option<Usage> {
    Some(Usage {
        input: 10,
        output: 5,
        cache_read: 0,
        cache_write: 0,
    })
}

fn cache() -> CacheObservation {
    CacheObservation {
        hit: false,
        unreported: false,
    }
}

/// A turn that calls the real `write` tool once (`path`/`content`) and then ends normally.
fn write_turn_script(call_id: &str, path: &str, content: &str) -> TurnScript {
    vec![
        vec![
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: format!("writing {path}"),
                },
            }),
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text(format!("writing {path}")),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new(call_id),
                    slot: 0,
                    name: "write".to_string(),
                    args: serde_json::json!({ "path": path, "content": content }),
                },
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: StopReason::ToolUse,
                usage: usage(),
                cache: cache(),
            }),
        ],
        vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("done"),
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: StopReason::EndTurn,
                usage: usage(),
                cache: cache(),
            }),
        ],
    ]
}

/// A turn with no tool calls at all, ending normally.
fn plain_end_turn_script() -> TurnScript {
    vec![vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("nothing to do"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]]
}

/// A turn whose one step finishes `StopReason::Aborted` — `core::turn::terminal_reason` maps
/// this straight to `TurnEndReason::Aborted` (`crates/core/src/turn.rs`), the same live-interrupt
/// ending `crates/server/tests/streaming_e2e.rs`'s own suite proves over real controls. No
/// controls infrastructure is needed to reach it: a scripted provider can finish this way
/// directly, exactly as it can finish `EndTurn` or `MaxTokens`.
fn aborted_turn_script() -> TurnScript {
    vec![vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("cut short"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::Aborted,
            usage: usage(),
            cache: cache(),
        }),
    ]]
}

fn server_with_turns(turns: Vec<TurnScript>) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(QueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
        }),
        Box::new(hephaestus_core::FixedClock::new(1_700_000_000_000)),
    )
}

fn msg(id: u64, request: Request) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    }
}

fn initialize_msg(id: u64) -> ClientMessage {
    msg(
        id,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "diffs-e2e/0".to_string(),
        },
    )
}

/// The response of the LAST frame in `out` — architecturally always the response, notifications
/// (if any) coming first (server-crate.md §6.2's response-last ordering, held throughout this
/// crate). Panics with the frame on anything else, including a typed error.
fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn create_session_at(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-diffs-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

fn submit_turn(
    server: &mut Server,
    id: u64,
    session: &SessionId,
    text: &str,
) -> Vec<ServerMessage> {
    server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
        },
    ))
}

/// Reads the whole log back over the ordinary protocol (`log/events`) rather than reaching into
/// `Server`'s private `SessionStore` — this suite is a black-box proof, like every other e2e
/// file in this crate.
fn all_events(server: &mut Server, id: u64, session: &SessionId) -> Vec<Event> {
    let out = server.handle(msg(
        id,
        Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: 10_000,
            kinds: None,
        },
    ));
    match expect_response(&out) {
        Response::Events { events, .. } => events.clone(),
        other => panic!("expected Events, got {other:?}"),
    }
}

fn workspace_snapshots(events: &[Event]) -> Vec<&Event> {
    events
        .iter()
        .filter(|e| {
            matches!(
                e.body,
                EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. })
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// (1) A scripted turn that writes a file appends exactly one WorkspaceSnapshotted, Captured,
//     naming that path.
// ---------------------------------------------------------------------------------------

#[test]
fn a_write_turn_appends_exactly_one_captured_snapshot_naming_that_path() {
    let dir = unique_temp_dir("write-turn");
    init_repo(&dir);
    let mut server = server_with_turns(vec![write_turn_script(
        "call-1",
        "hello.txt",
        "hello from the turn",
    )]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "write a file");
    match expect_response(&out) {
        Response::TurnSubmitted { reason, .. } => {
            assert_eq!(*reason, hephaestus_events::TurnEndReason::Completed);
        }
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    let snapshots = workspace_snapshots(&events);
    assert_eq!(
        snapshots.len(),
        1,
        "exactly one WorkspaceSnapshotted per turn, got {snapshots:?}"
    );
    match &snapshots[0].body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
            status,
            files,
            truncated,
            omitted_files,
            ..
        }) => {
            assert!(
                matches!(status, VcsStatus::Captured { .. }),
                "expected Captured, got {status:?}"
            );
            assert!(
                files.iter().any(|f| f.path == "hello.txt"),
                "expected hello.txt among {files:?}"
            );
            assert_eq!(
                files.iter().find(|f| f.path == "hello.txt").unwrap().status,
                ChangeStatus::Added
            );
            assert!(!truncated);
            assert_eq!(*omitted_files, 0);
        }
        other => panic!("expected WorkspaceSnapshotted, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (2) The event's Seq is after TurnEnded's and before the response.
// ---------------------------------------------------------------------------------------

#[test]
fn workspace_snapshotted_seq_is_after_turn_ended_and_before_the_response() {
    let dir = unique_temp_dir("seq-order");
    init_repo(&dir);
    let mut server = server_with_turns(vec![write_turn_script("call-1", "ordered.txt", "content")]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    server.handle(msg(
        3,
        Request::Subscribe {
            session: session.clone(),
            from_seq: Seq(0),
        },
    ));

    // Everything already streamed at subscribe time, so drain that reply before submitting —
    // matching this crate's own `handshake_create_subscribe` precedent (`streaming_e2e.rs`).
    let out = submit_turn(&mut server, 4, &session, "write a file");

    let mut turn_ended_seq: Option<Seq> = None;
    let mut snapshot_seq: Option<Seq> = None;
    let mut response_index: Option<usize> = None;
    for (i, frame) in out.iter().enumerate() {
        match frame {
            ServerMessage::Notification(n) => {
                if let hephaestus_protocol::Notification::Event { event, .. } = &n.notification {
                    match &event.body {
                        EventBody::Journal(JournalEvent::TurnEnded { .. }) => {
                            turn_ended_seq = Some(event.seq);
                        }
                        EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. }) => {
                            snapshot_seq = Some(event.seq);
                        }
                        _ => {}
                    }
                }
            }
            ServerMessage::Response(r) if r.id == Some(RequestId::Number(4)) => {
                response_index = Some(i);
            }
            _ => {}
        }
    }
    let turn_ended_seq = turn_ended_seq.expect("TurnEnded must have streamed");
    let snapshot_seq = snapshot_seq.expect("WorkspaceSnapshotted must have streamed");
    let response_index = response_index.expect("the turn_submit response must be in `out`");

    assert!(
        turn_ended_seq < snapshot_seq,
        "TurnEnded ({turn_ended_seq:?}) must precede WorkspaceSnapshotted ({snapshot_seq:?})"
    );
    let snapshot_index = out
        .iter()
        .position(|f| {
            matches!(
                f,
                ServerMessage::Notification(n)
                    if matches!(&n.notification, hephaestus_protocol::Notification::Event { event, .. }
                        if matches!(&event.body, EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. })))
            )
        })
        .expect("WorkspaceSnapshotted notification must be in `out`");
    assert!(
        snapshot_index < response_index,
        "the WorkspaceSnapshotted notification must arrive before Response::TurnSubmitted \
         (index {snapshot_index} vs {response_index}): {out:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (3) An interrupted (live-Aborted) turn still gets exactly one WorkspaceSnapshotted.
// ---------------------------------------------------------------------------------------

#[test]
fn an_aborted_live_turn_still_gets_one_workspace_snapshot() {
    let dir = unique_temp_dir("aborted-turn");
    init_repo(&dir);
    let mut server = server_with_turns(vec![aborted_turn_script()]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(
        &mut server,
        3,
        &session,
        "start something that gets cut short",
    );
    match expect_response(&out) {
        Response::TurnSubmitted { reason, .. } => {
            assert_eq!(*reason, hephaestus_events::TurnEndReason::Aborted);
        }
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    let snapshots = workspace_snapshots(&events);
    assert_eq!(
        snapshots.len(),
        1,
        "an Aborted turn still changed the workspace and still gets one: {snapshots:?}"
    );
    match &snapshots[0].body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted { status, .. }) => {
            assert!(
                matches!(status, VcsStatus::Captured { .. }),
                "expected Captured (a real repo, no mutation needed to snapshot it), got \
                 {status:?}"
            );
        }
        other => panic!("expected WorkspaceSnapshotted, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (4) A non-git cwd gets one WorkspaceSnapshotted with NoRepository and empty files.
// ---------------------------------------------------------------------------------------

#[test]
fn a_non_git_cwd_gets_no_repository_and_empty_files() {
    let dir = unique_temp_dir("non-git");
    // Deliberately no `init_repo` call — this is the whole point of the test.
    let mut server = server_with_turns(vec![plain_end_turn_script()]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "nothing to write");
    match expect_response(&out) {
        Response::TurnSubmitted { reason, .. } => {
            assert_eq!(*reason, hephaestus_events::TurnEndReason::Completed);
        }
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    let snapshots = workspace_snapshots(&events);
    assert_eq!(snapshots.len(), 1, "got {snapshots:?}");
    match &snapshots[0].body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
            status,
            files,
            truncated,
            omitted_files,
            ..
        }) => {
            assert_eq!(*status, VcsStatus::NoRepository);
            assert!(files.is_empty(), "got {files:?}");
            assert!(!truncated);
            assert_eq!(*omitted_files, 0);
        }
        other => panic!("expected WorkspaceSnapshotted, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (5) A second turn captures its own base, re-captured — not reused from turn 1's head. A user
//     edit made between turns must never be attributed to turn 2 (diffs.md §4.5).
// ---------------------------------------------------------------------------------------

#[test]
fn a_second_turns_baseline_is_recaptured_not_reused_from_turn_ones_head() {
    let dir = unique_temp_dir("recapture");
    init_repo(&dir);
    let mut server = server_with_turns(vec![
        write_turn_script("call-1", "a.txt", "turn one"),
        write_turn_script("call-2", "b.txt", "turn two"),
    ]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    // Turn 1: the agent writes a.txt.
    let out1 = submit_turn(&mut server, 3, &session, "write a.txt");
    match expect_response(&out1) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    // The USER edits the workspace directly, between turns, outside of any turn at all.
    std::fs::write(
        dir.join("user-edit.txt"),
        b"the user's own change, not the agent's",
    )
    .expect("write the user's own file");

    // Turn 2: the agent writes b.txt.
    let out2 = submit_turn(&mut server, 4, &session, "write b.txt");
    match expect_response(&out2) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    let snapshots = workspace_snapshots(&events);
    assert_eq!(snapshots.len(), 2, "one per turn, got {snapshots:?}");

    let turn1_head = match &snapshots[0].body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
            status: VcsStatus::Captured { head, .. },
            ..
        }) => head.clone(),
        other => panic!("turn 1: expected a Captured WorkspaceSnapshotted, got {other:?}"),
    };
    let (turn2_base, turn2_files) = match &snapshots[1].body {
        EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
            status: VcsStatus::Captured { base, .. },
            files,
            ..
        }) => (base.clone(), files),
        other => panic!("turn 2: expected a Captured WorkspaceSnapshotted, got {other:?}"),
    };

    // The property under test: turn 2's OWN base is fresh, not turn 1's head. If it had been
    // (wrongly) reused, `user-edit.txt` would be absent from the real worktree at the moment
    // turn 2's baseline was taken relative to what the log claims, and — more directly
    // observable here — turn 2's base object id would equal turn 1's head object id even
    // though the worktree changed in between.
    assert_ne!(
        turn2_base, turn1_head,
        "turn 2 must re-capture its own baseline, not reuse turn 1's head — the user's edit \
         between turns changed the tree, so the object ids must differ"
    );

    // The user's own out-of-band edit must NOT be attributed to turn 2: it was already present
    // in turn 2's baseline (captured after the edit), so it produces no diff entry at all.
    assert!(
        turn2_files.iter().all(|f| f.path != "user-edit.txt"),
        "the user's own edit between turns must not appear in turn 2's manifest: {turn2_files:?}"
    );
    assert!(
        turn2_files.iter().any(|f| f.path == "b.txt"),
        "turn 2's own write must still appear: {turn2_files:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
