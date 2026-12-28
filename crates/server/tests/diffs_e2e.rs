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
    StopReason, ToolCallId, ToolCallRef, TurnId, VcsStatus,
};
use hephaestus_protocol::{
    ClientMessage, ErrorData, JsonRpcVersion, NoSnapshotReason, Outcome, PROTOCOL_VERSION, Request,
    RequestId, Response, ServerMessage,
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
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted queue — safe once
    /// per real `turn/submit`, but every `session/create`/`session/resume`/`session/list` now
    /// also asks for this session's window before the first real turn runs, which would
    /// silently consume a scripted entry early. This fixture never configures a window, so the
    /// static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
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
            effort: None,
            checks: None,
            skills: vec![],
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

/// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
/// (concurrent-turns.md §2.2, §8.1) — every call site in this file that used to read it off
/// the response now reads the durable `TurnEnded` journal event instead, exactly as the
/// response's own docstring always said a client "that wants the detail" should.
fn last_turn_ended_reason(events: &[Event]) -> hephaestus_events::TurnEndReason {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("TurnEnded was appended durably")
}

/// The typed error of the LAST frame in `out` — the mirror image of `expect_response`. Panics
/// with the frame on anything else, including a successful result.
fn expect_error(out: &[ServerMessage]) -> &ErrorData {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Error(e) => e
                .data
                .as_ref()
                .unwrap_or_else(|| panic!("error had no typed data: {e:?}")),
            Outcome::Result(resp) => panic!("expected an error, got a result: {resp:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn turn_diff(
    server: &mut Server,
    id: u64,
    session: &SessionId,
    turn: TurnId,
    paths: Vec<String>,
) -> Vec<ServerMessage> {
    server.handle(msg(
        id,
        Request::TurnDiff {
            session: session.clone(),
            turn,
            paths,
        },
    ))
}

/// Runs a real `git` subcommand against `dir` — test-only plumbing, distinct from
/// `hephaestus_vcs::git::Git` (which is not reachable from this crate). Panics loudly on
/// failure (Global Constraint 21: `git` is required by this suite).
fn run_git(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(
        status.success(),
        "git {args:?} failed in fixture at {dir:?}"
    );
}

/// Simulates diffs.md §4.1's named cost: deletes every ref this crate ever wrote under
/// `refs/hephaestus/`, then expires the reflog and prunes — verified empirically (diffs-plan.md
/// Task 9) to be the minimum needed to actually make the captured commit objects unreachable
/// and pruned. Deleting the refs alone leaves the objects as loose-but-resolvable-by-hash until
/// a real prune runs, so a test that skipped the `gc --prune=now` step would not reproduce
/// `RefsMissing` at all — it would still render successfully.
fn delete_hephaestus_refs_and_prune(dir: &Path) {
    let output = std::process::Command::new("git")
        .args(["for-each-ref", "--format=%(refname)", "refs/hephaestus"])
        .current_dir(dir)
        .output()
        .expect("git for-each-ref must run");
    assert!(output.status.success(), "git for-each-ref failed");
    let refs = String::from_utf8(output.stdout).expect("ref names are UTF-8");
    let mut deleted_any = false;
    for refname in refs.lines().filter(|l| !l.is_empty()) {
        run_git(dir, &["update-ref", "-d", refname]);
        deleted_any = true;
    }
    assert!(
        deleted_any,
        "expected at least one refs/hephaestus/ ref to delete in {dir:?}"
    );
    run_git(dir, &["reflog", "expire", "--expire=now", "--all"]);
    run_git(dir, &["gc", "--prune=now"]);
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
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Completed
    );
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
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Aborted
    );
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
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Completed
    );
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

// =========================================================================================
// Task 9: `turn/diff` (dispatch.rs's `dispatch_turn_diff`) — reads the turn's
// `WorkspaceSnapshotted` event out of the log and renders on demand via `hephaestus_vcs::render`.
// =========================================================================================

// ---------------------------------------------------------------------------------------
// (6) A captured turn's `turn/diff` returns text containing the change.
// ---------------------------------------------------------------------------------------

#[test]
fn a_captured_turns_diff_returns_text_containing_the_change() {
    let dir = unique_temp_dir("turn-diff-captured");
    init_repo(&dir);
    let mut server = server_with_turns(vec![write_turn_script(
        "call-1",
        "hello.txt",
        "hello from the turn",
    )]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "write a file");
    let turn = match expect_response(&out) {
        Response::TurnSubmitted { turn, .. } => *turn,
        other => panic!("expected TurnSubmitted, got {other:?}"),
    };

    let out = turn_diff(&mut server, 4, &session, turn, vec![]);
    match expect_response(&out) {
        Response::TurnDiff {
            session: resp_session,
            turn: resp_turn,
            text,
            truncated,
            omitted_files,
            total_bytes,
            ..
        } => {
            assert_eq!(*resp_session, session);
            assert_eq!(*resp_turn, turn);
            assert!(
                text.contains("hello from the turn"),
                "expected the write's content in the diff text, got {text:?}"
            );
            assert!(
                text.contains("hello.txt"),
                "expected the path, got {text:?}"
            );
            assert!(!truncated);
            assert_eq!(*omitted_files, 0);
            assert!(*total_bytes > 0);
        }
        other => panic!("expected Response::TurnDiff, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (7) A turn whose snapshot is `NoRepository` answers `NoSnapshot { NotCaptured }`.
// ---------------------------------------------------------------------------------------

#[test]
fn a_no_repository_turns_diff_answers_not_captured() {
    let dir = unique_temp_dir("turn-diff-no-repo");
    // Deliberately no `init_repo` — the workspace is not a git repository at all.
    let mut server = server_with_turns(vec![plain_end_turn_script()]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "nothing to write");
    let turn = match expect_response(&out) {
        Response::TurnSubmitted { turn, .. } => *turn,
        other => panic!("expected TurnSubmitted, got {other:?}"),
    };

    let out = turn_diff(&mut server, 4, &session, turn, vec![]);
    match expect_error(&out) {
        ErrorData::NoSnapshot {
            session: err_session,
            turn: err_turn,
            reason,
        } => {
            assert_eq!(*err_session, session);
            assert_eq!(*err_turn, turn);
            match reason.as_ref() {
                NoSnapshotReason::NotCaptured { status } => {
                    assert_eq!(*status, VcsStatus::NoRepository);
                }
                other => panic!("expected NotCaptured, got {other:?}"),
            }
        }
        other => panic!("expected ErrorData::NoSnapshot, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (8) A turn id no `WorkspaceSnapshotted` event names answers `NoSnapshot { NoSuchTurn }`.
// ---------------------------------------------------------------------------------------

#[test]
fn an_unknown_turn_id_answers_no_such_turn() {
    let dir = unique_temp_dir("turn-diff-no-such-turn");
    init_repo(&dir);
    let mut server = server_with_turns(vec![]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    // No `turn/submit` was ever issued, so no `WorkspaceSnapshotted` event exists at all.
    let out = turn_diff(&mut server, 3, &session, TurnId(0), vec![]);
    match expect_error(&out) {
        ErrorData::NoSnapshot {
            session: err_session,
            turn: err_turn,
            reason,
        } => {
            assert_eq!(*err_session, session);
            assert_eq!(*err_turn, TurnId(0));
            assert!(
                matches!(reason.as_ref(), NoSnapshotReason::NoSuchTurn),
                "expected NoSuchTurn, got {reason:?}"
            );
        }
        other => panic!("expected ErrorData::NoSnapshot, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (9) Deleting refs/hephaestus/ (and pruning) between capture and fetch answers
//     `NoSnapshot { RefsMissing }` — NOT an empty string.
// ---------------------------------------------------------------------------------------

#[test]
fn refs_missing_after_capture_answers_refs_missing_not_an_empty_string() {
    let dir = unique_temp_dir("turn-diff-refs-missing");
    init_repo(&dir);
    let mut server = server_with_turns(vec![write_turn_script(
        "call-1",
        "gone.txt",
        "this content will become unreachable",
    )]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "write a file");
    let turn = match expect_response(&out) {
        Response::TurnSubmitted { turn, .. } => *turn,
        other => panic!("expected TurnSubmitted, got {other:?}"),
    };

    // Confirm the diff IS derivable before the refs go away, so the failure below is
    // attributable to the deletion, not to some other misconfiguration.
    let out = turn_diff(&mut server, 4, &session, turn, vec![]);
    match expect_response(&out) {
        Response::TurnDiff { .. } => {}
        other => panic!("expected a derivable diff before deleting refs, got {other:?}"),
    }

    delete_hephaestus_refs_and_prune(&dir);

    let out = turn_diff(&mut server, 5, &session, turn, vec![]);
    match expect_error(&out) {
        ErrorData::NoSnapshot {
            session: err_session,
            turn: err_turn,
            reason,
        } => {
            assert_eq!(*err_session, session);
            assert_eq!(*err_turn, turn);
            assert!(
                matches!(reason.as_ref(), NoSnapshotReason::RefsMissing),
                "expected RefsMissing, got {reason:?}"
            );
        }
        other => panic!(
            "expected ErrorData::NoSnapshot {{ RefsMissing }}, NOT an empty-string success, \
             got {other:?}"
        ),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (10) The `paths` parameter narrows the render.
// ---------------------------------------------------------------------------------------

#[test]
fn the_paths_parameter_narrows_the_render() {
    let dir = unique_temp_dir("turn-diff-paths");
    init_repo(&dir);
    // Two files, each written in its OWN step — the same single-call-per-step shape
    // `write_turn_script` already uses, avoiding any question about how a multi-slot single
    // step's calls are ordered (irrelevant to what this test is proving).
    let mut server = server_with_turns(vec![vec![
        vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("writing a.txt"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new("call-a"),
                    slot: 0,
                    name: "write".to_string(),
                    args: serde_json::json!({ "path": "a.txt", "content": "content of a" }),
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
                content: ContentBlock::text("writing b.txt"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new("call-b"),
                    slot: 0,
                    name: "write".to_string(),
                    args: serde_json::json!({ "path": "b.txt", "content": "content of b" }),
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
    ]]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "write a.txt and b.txt");
    let turn = match expect_response(&out) {
        Response::TurnSubmitted { turn, .. } => *turn,
        other => panic!("expected TurnSubmitted, got {other:?}"),
    };

    // Unnarrowed: both files' diffs are present.
    let out = turn_diff(&mut server, 4, &session, turn, vec![]);
    let full_text = match expect_response(&out) {
        Response::TurnDiff { text, .. } => text.clone(),
        other => panic!("expected Response::TurnDiff, got {other:?}"),
    };
    assert!(full_text.contains("a.txt"), "got {full_text:?}");
    assert!(full_text.contains("b.txt"), "got {full_text:?}");

    // Narrowed to `a.txt` alone: `b.txt`'s diff must not appear.
    let out = turn_diff(&mut server, 5, &session, turn, vec!["a.txt".to_string()]);
    let narrowed_text = match expect_response(&out) {
        Response::TurnDiff { text, .. } => text.clone(),
        other => panic!("expected Response::TurnDiff, got {other:?}"),
    };
    assert!(narrowed_text.contains("a.txt"), "got {narrowed_text:?}");
    assert!(
        !narrowed_text.contains("b.txt"),
        "the paths parameter must narrow the render: got {narrowed_text:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (11) A bare `Server::new` serves `turn/diff` — the both-splits claim (diffs.md §5.3):
//      `Capability::Diffs` is served unconditionally, so the request reaches the real
//      handler (answering a typed `NoSnapshot`) rather than being refused as `NotYetServed`.
// ---------------------------------------------------------------------------------------

#[test]
fn a_bare_server_new_serves_turn_diff() {
    let dir = unique_temp_dir("turn-diff-bare-server");
    init_repo(&dir);
    let mut server = Server::new(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
    );
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    // No turn was ever submitted (a bare `Server::new` defaults to `NoProvidersConfigured`,
    // so `turn/submit` would fail loudly — irrelevant here, since this test is only about
    // whether `turn/diff` itself is served). If the capability gate refused this request,
    // it would come back `ErrorData::NotYetServed { capability: Capability::Diffs }`. Getting
    // `NoSnapshot { NoSuchTurn }` instead proves the request reached `dispatch_turn_diff`.
    let out = turn_diff(&mut server, 3, &session, TurnId(0), vec![]);
    match expect_error(&out) {
        ErrorData::NoSnapshot { reason, .. } => {
            assert!(
                matches!(reason.as_ref(), NoSnapshotReason::NoSuchTurn),
                "expected NoSuchTurn (proving the method IS served), got {reason:?}"
            );
        }
        other => panic!(
            "expected ErrorData::NoSnapshot (NOT NotYetServed) from a bare Server::new, \
             got {other:?}"
        ),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

fn bash_step(id: &str, command: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::ToolCallParsed {
            block: 0,
            call: ToolCallRef {
                id: ToolCallId::new(id),
                slot: 0,
                name: "bash".into(),
                args: serde_json::json!({ "command": command }),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

fn run_checked(
    script: TurnScript,
    commands: &[&str],
    repo: bool,
) -> hephaestus_events::Verification {
    let dir = unique_temp_dir("verification");
    if repo {
        init_repo(&dir);
    }
    let mut server = server_with_turns(vec![script]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    let out = server.handle(msg(
        3,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("make the change")],
            effort: None,
            checks: Some(commands.iter().map(|c| c.to_string()).collect()),
            skills: vec![],
        },
    ));
    assert!(matches!(
        expect_response(&out),
        Response::TurnSubmitted { .. }
    ));
    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Completed
    );
    let messages: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(hephaestus_events::SurfaceEvent::UserMessage(m)) => Some(m),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages.last().unwrap().content,
        vec![ContentBlock::text("make the change")]
    );
    assert!(messages.iter().any(|m| m.origin == hephaestus_events::UserOrigin::Synthetic &&
        matches!(m.content.as_slice(), [ContentBlock::Text { text }] if text.contains(&commands.join("\n")))));
    let EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
        verification: Some(v),
        ..
    }) = &workspace_snapshots(&events)[0].body
    else {
        panic!("no evidence")
    };
    assert_eq!(
        Path::new(&v.cwd).canonicalize().unwrap(),
        dir.canonicalize().unwrap()
    );
    std::fs::remove_dir_all(dir).unwrap();
    *v.clone()
}

#[test]
fn ordinary_commands_record_process_evidence_before_their_tool_results() {
    use hephaestus_events::{CheckProcess, SurfaceEvent, ToolOutcome};

    let dir = unique_temp_dir("ordinary-commands");
    let mut script = vec![
        bash_step("spoof", "echo '[exit 7]'"),
        bash_step("fail", "false"),
    ];
    script.extend(plain_end_turn_script());
    let mut server = server_with_turns(vec![script]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    submit_turn(
        &mut server,
        3,
        &session,
        "run commands without selected checks",
    );
    let events = all_events(&mut server, 4, &session);
    let mut exits = vec![];
    for pair in events.windows(2) {
        let EventBody::Journal(JournalEvent::ToolCallFinished { call, process, .. }) =
            &pair[0].body
        else {
            continue;
        };
        let EventBody::Surface(SurfaceEvent::ToolResult(result)) = &pair[1].body else {
            panic!("worker evidence must be adjacent to the matching result");
        };
        assert_eq!(call, &result.call);
        assert!(matches!(result.outcome, ToolOutcome::Ok { .. }));
        exits.push(*process);
    }
    assert_eq!(
        exits,
        [
            Some(CheckProcess::Exited { code: 0 }),
            Some(CheckProcess::Exited { code: 1 })
        ]
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn verification_measures_shell_status_instead_of_parsing_output_or_trusting_a_tool_success() {
    use hephaestus_events::{CheckProcess, CheckUnavailable, CheckVerdict};
    let spoof = "echo '[exit 7]'";
    let mut script = vec![
        bash_step("pass", spoof),
        bash_step("fail", "false"),
        bash_step("other", "pwd"),
    ];
    script.extend(plain_end_turn_script());
    let v = run_checked(script, &["false", spoof, "pwd -P"], true);
    assert_eq!(v.checks.len(), 3);
    assert_eq!(v.checks[0].process, CheckProcess::Exited { code: 1 });
    assert_eq!(v.checks[0].verdict, CheckVerdict::Failed);
    assert_eq!(v.checks[1].process, CheckProcess::Exited { code: 0 });
    assert_eq!(v.checks[1].verdict, CheckVerdict::Passed);
    assert!(v.head_tree.is_some());
    assert_eq!(v.checks[1].before, v.head_tree);
    assert_eq!(v.checks[1].after, v.head_tree);
    assert_eq!(
        v.checks[2].verdict,
        CheckVerdict::Unavailable {
            reason: CheckUnavailable::NotRun
        }
    );
}

#[test]
fn verification_becomes_stale_on_a_later_edit_and_only_an_exact_rerun_refreshes_it() {
    use hephaestus_events::CheckVerdict;
    let mut script = vec![bash_step("first", "true"), bash_step("second", "pwd")];
    script.push(write_turn_script("edit", "new.txt", "new content").remove(0));
    script.push(bash_step("rerun", "pwd"));
    script.extend(plain_end_turn_script());
    let v = run_checked(script, &["true", "pwd"], true);
    assert_eq!(v.checks[0].verdict, CheckVerdict::Stale);
    assert_ne!(v.checks[0].after, v.head_tree);
    assert_eq!(v.checks[1].verdict, CheckVerdict::Passed);
    assert_eq!(v.checks[1].after, v.head_tree);
}

#[test]
fn verification_never_credits_a_missing_repository_or_a_denied_command() {
    use hephaestus_events::{CheckProcess, CheckUnavailable, CheckVerdict};
    let mut script = vec![
        bash_step("ok", "true"),
        bash_step("denied", "touch disallowed"),
    ];
    script.extend(plain_end_turn_script());
    let v = run_checked(script, &["true", "touch disallowed"], false);
    assert_eq!(v.checks[0].process, CheckProcess::Exited { code: 0 });
    assert_eq!(
        v.checks[0].verdict,
        CheckVerdict::Unavailable {
            reason: CheckUnavailable::MissingSnapshot
        }
    );
    assert_eq!(v.checks[1].process, CheckProcess::NotRun);
    assert_eq!(
        v.checks[1].verdict,
        CheckVerdict::Unavailable {
            reason: CheckUnavailable::NotRun
        }
    );
}

#[test]
fn verification_invalid_selection_does_not_start_a_turn_or_append_events() {
    let dir = unique_temp_dir("invalid-check");
    let mut server = server_with_turns(vec![]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    let before = all_events(&mut server, 3, &session);
    let out = server.handle(msg(
        4,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("edit")],
            effort: None,
            checks: Some(vec!["true\nfalse".into()]),
            skills: vec![],
        },
    ));
    let Some(ServerMessage::Response(response)) = out.last() else {
        panic!("expected refusal")
    };
    assert!(matches!(&response.outcome, Outcome::Error(e) if e.code == -32602));
    assert_eq!(before, all_events(&mut server, 5, &session));
    std::fs::remove_dir_all(dir).unwrap();
}
