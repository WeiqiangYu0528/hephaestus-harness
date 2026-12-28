//! End-to-end proof of the fork/rewind brief (user rulings 2026-10-06): `session/fork` starts a new
//! session holding an existing session's conversation up to a chosen point, optionally putting the
//! workspace files back as they were first (a rewind), and `workspace/undoRestore` puts them back
//! the way the rewind found them.
//!
//! Two harnesses, as in the suites this one mirrors. The bare one is `diffs_e2e.rs`'s: pure
//! `Server::handle()` calls over a scripted provider and a REAL `git init`'d temp directory (`git`
//! is required and must fail loudly, never skip, Global Constraint 21). The threaded one is
//! `concurrency_e2e.rs`'s, because "a live turn" only exists on a daemon that runs turns on
//! threads: a real `spawn_connection`/`dispatch_loop` pair over a pipe, with one session parked on
//! an approval wait for as long as the test needs it live.
//!
//! Turn numbers: the brief counts turns from one, the wire from zero. "Turn 1" below is
//! `TurnId(0)`.

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ChangeStatus, ContentBlock, DrainMode, Event, EventBody, EventLog, JournalEvent, ParentLink,
    Seq, SessionEndReason, SessionId, ShadowCause, StopReason, SurfaceEvent, Timestamp, ToolCallId,
    ToolCallRef, ToolOutcome, TurnEndReason, TurnId, TurnTrigger, VcsStatus,
};
use hephaestus_protocol::{
    ClientMessage, ContextView, ErrorData, EventDraft, HiddenFilter, JsonRpcVersion,
    NoSnapshotReason, Outcome, PROTOCOL_VERSION, Request, RequestId, Response, RestoreSummary,
    RpcError, ServerMessage, SessionSummary, codes,
};
use hephaestus_server::{
    AgentIngredients, ConnectionId, CoreSystemClock, Server, SessionStore, SystemClock,
    TimedQueueIngredients, dispatch_loop, spawn_connection,
};

/// The injected clock's first reading. A restore's label is the clock's milliseconds, so every
/// label below is an exact, computable string.
const START_MS: u64 = 1_700_000_000_000;

// ---------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-fork-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git must be on PATH for this suite (Global Constraint 21)");
    assert!(
        output.status.success(),
        "git {args:?} failed in fixture at {dir:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git output is UTF-8")
}

/// A `git init`'d temp directory holding `files`, uncommitted: the snapshots need no commit.
fn repo(files: &[(&str, &str)]) -> PathBuf {
    let dir = unique_temp_dir("repo");
    run_git(&dir, &["init", "--quiet"]);
    for (path, content) in files {
        write(&dir, path, content);
    }
    dir
}

fn write(dir: &Path, path: &str, content: &str) {
    std::fs::write(dir.join(path), content).expect("write fixture file");
}

fn read(dir: &Path, path: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(path)).ok()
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

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

/// A turn that calls the real `write` tool once per `(call id, path, content)` — one call per
/// step, as `diffs_e2e.rs` does — and then ends normally.
fn writes_turn(writes: &[(&str, &str, &str)]) -> TurnScript {
    let mut steps: TurnScript = writes
        .iter()
        .map(|(call_id, path, content)| {
            vec![
                Ok(ProviderEvent::ToolCallParsed {
                    block: 0,
                    call: ToolCallRef {
                        id: ToolCallId::new(*call_id),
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
            ]
        })
        .collect();
    steps.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]);
    steps
}

fn plain_turn() -> TurnScript {
    writes_turn(&[])
}

struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-fork-e2e"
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
                provider: "scripted-fork-e2e".to_string(),
                model: "scripted-fork-e2e".to_string(),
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

/// Hands each `turn/submit` the next per-turn script off one shared queue — the real tool
/// catalog (so the real `write` runs), the real `AllowlistPolicy::v1`, and a `DenyingApprover`.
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
                    model: "scripted-fork-e2e".to_string(),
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

    /// `build` pops a scripted turn, so the trait's default `context_window` (which reuses it)
    /// would drain one on every `session/create` and `session/fork`: answer directly.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// The server's injected clock, shared with the test so it can move time between a rewind and
/// the undo that follows: a restore's label is the clock's milliseconds, and `restore` refuses a
/// label it has already used.
struct SharedClock(Arc<hephaestus_core::FixedClock>);

impl hephaestus_core::Clock for SharedClock {
    fn now(&self) -> Timestamp {
        self.0.now()
    }

    fn sleep(&self, d: Duration) {
        self.0.sleep(d);
    }
}

// ---------------------------------------------------------------------------------------
// The bare harness
// ---------------------------------------------------------------------------------------

struct Bare {
    server: Server,
    clock: Arc<hephaestus_core::FixedClock>,
    next_id: u64,
}

impl Bare {
    fn new(turns: Vec<TurnScript>) -> Self {
        Self::over(Path::new(":memory:"), turns)
    }

    /// A server over the database at `db` — a file, when a test reopens the store.
    fn over(db: &Path, turns: Vec<TurnScript>) -> Self {
        let clock = Arc::new(hephaestus_core::FixedClock::new(START_MS));
        let server = Server::with_ingredients(
            SessionStore::open(db, Box::new(SystemClock)).expect("open store"),
            Box::new(QueueIngredients {
                turns: Mutex::new(turns.into_iter().collect()),
            }),
            Box::new(SharedClock(Arc::clone(&clock))),
        );
        let mut harness = Bare {
            server,
            clock,
            next_id: 0,
        };
        let out = harness.call(Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "fork-rewind-e2e/0".to_string(),
        });
        assert!(matches!(
            expect_response(&out),
            Response::Initialized { .. }
        ));
        harness
    }

    fn call(&mut self, request: Request) -> Vec<ServerMessage> {
        self.next_id += 1;
        self.server.handle(ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(self.next_id)),
            request,
        })
    }

    fn create_session(&mut self, cwd: &Path) -> SessionId {
        let out = self.call(Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-fork-e2e".to_string(),
            parent: None,
            forked_from: None,
        });
        match expect_response(&out) {
            Response::SessionCreated { summary } => summary.id.clone(),
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    fn submit(&mut self, session: &SessionId, text: &str) {
        let out = self.call(Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
            effort: None,
            checks: None,
            skills: vec![],
        });
        assert!(
            matches!(expect_response(&out), Response::TurnSubmitted { .. }),
            "turn/submit was not accepted: {out:?}"
        );
    }

    fn events(&mut self, session: &SessionId) -> Vec<Event> {
        let out = self.call(Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: 100_000,
            kinds: None,
        });
        match expect_response(&out) {
            Response::Events { events, .. } => events.clone(),
            other => panic!("expected Events, got {other:?}"),
        }
    }

    fn fork(
        &mut self,
        session: &SessionId,
        before_turn: Option<u32>,
        restore_files: bool,
    ) -> Vec<ServerMessage> {
        self.call(Request::ForkSession {
            session: session.clone(),
            before_turn: before_turn.map(TurnId),
            restore_files,
        })
    }

    fn undo(&mut self, session: &SessionId, label: &str) -> Vec<ServerMessage> {
        self.call(Request::UndoRestore {
            session: session.clone(),
            label: label.to_string(),
        })
    }

    /// How many sessions the daemon holds, deleted ones included.
    fn session_count(&mut self) -> usize {
        let out = self.call(Request::ListSessions {
            limit: 1000,
            cwd: None,
            hidden: HiddenFilter::Include,
        });
        match expect_response(&out) {
            Response::Sessions { sessions } => sessions.len(),
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    fn context_of(&mut self, session: &SessionId) -> ContextView {
        let out = self.call(Request::GetContext {
            session: session.clone(),
        });
        match expect_response(&out) {
            Response::Context { context } => context.clone(),
            other => panic!("expected Context, got {other:?}"),
        }
    }

    fn summary_of(&mut self, session: &SessionId) -> SessionSummary {
        let out = self.call(Request::ListSessions {
            limit: 1000,
            cwd: None,
            hidden: HiddenFilter::Include,
        });
        match expect_response(&out) {
            Response::Sessions { sessions } => sessions
                .iter()
                .find(|summary| &summary.id == session)
                .cloned()
                .unwrap_or_else(|| panic!("{session:?} is not listed")),
            other => panic!("expected Sessions, got {other:?}"),
        }
    }
}

/// The response of the LAST frame in `out`. Panics with the frame on anything else.
fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}"),
    }
}

fn expect_rpc_error(out: &[ServerMessage]) -> &RpcError {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Error(e) => e,
            Outcome::Result(resp) => panic!("expected an error, got a result: {resp:?}"),
        },
        other => panic!("expected the response last, got {other:?}"),
    }
}

/// The typed `data` of the error in `out`.
fn expect_error_data(out: &[ServerMessage]) -> &ErrorData {
    expect_rpc_error(out)
        .data
        .as_ref()
        .unwrap_or_else(|| panic!("the error carried no typed data: {out:?}"))
}

/// A refusal as `-32602`: bad parameters, no typed data.
fn expect_bad_params(out: &[ServerMessage]) -> &RpcError {
    let error = expect_rpc_error(out);
    assert_eq!(error.code, codes::INVALID_PARAMS, "{error:?}");
    assert!(error.data.is_none(), "{error:?}");
    error
}

fn expect_forked(out: &[ServerMessage]) -> (SessionSummary, Option<RestoreSummary>) {
    match expect_response(out) {
        Response::SessionForked { summary, restored } => (summary.clone(), restored.clone()),
        other => panic!("expected SessionForked, got {other:?}"),
    }
}

fn expect_restored(out: &[ServerMessage]) -> RestoreSummary {
    match expect_response(out) {
        Response::WorkspaceRestored { restored } => restored.clone(),
        other => panic!("expected WorkspaceRestored, got {other:?}"),
    }
}

/// The index of `TurnStarted { turn }` in `events`.
fn turn_started_at(events: &[Event], turn: u32) -> usize {
    events
        .iter()
        .position(|event| {
            matches!(
                &event.body,
                EventBody::Journal(JournalEvent::TurnStarted { turn: t, .. }) if *t == TurnId(turn)
            )
        })
        .unwrap_or_else(|| panic!("no TurnStarted for turn {turn}"))
}

fn has_turn_started(events: &[Event], turn: u32) -> bool {
    events.iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Journal(JournalEvent::TurnStarted { turn: t, .. }) if *t == TurnId(turn)
        )
    })
}

/// Asserts `forked` is `source` through `Seq(at)`, seq for seq — body and timestamp — after the
/// fork's own `SessionStarted`, which must name `forked_from`.
fn assert_prefix_of(forked: &[Event], source: &[Event], source_id: &SessionId, at: u64) {
    assert_eq!(
        forked.len() as u64,
        at + 1,
        "SessionStarted, then Seq(1)..=Seq({at})"
    );
    match &forked[0].body {
        EventBody::Journal(JournalEvent::SessionStarted {
            parent,
            forked_from,
            ..
        }) => {
            assert_eq!(*parent, None);
            assert_eq!(
                *forked_from,
                Some(ParentLink {
                    session: source_id.clone(),
                    at: Seq(at),
                })
            );
        }
        other => panic!("expected the fork's own SessionStarted at Seq(0), got {other:?}"),
    }
    for seq in 1..=at as usize {
        assert_eq!(forked[seq].seq, source[seq].seq, "Seq({seq})");
        assert_eq!(forked[seq].at, source[seq].at, "timestamp of Seq({seq})");
        assert_eq!(forked[seq].body, source[seq].body, "body of Seq({seq})");
    }
}

// ---------------------------------------------------------------------------------------
// Tests 1-4: the fork itself
// ---------------------------------------------------------------------------------------

/// Test 1. Two scripted turns; a fork before the second holds exactly the source through the
/// end of the first, seq for seq, bodies and timestamps; its `Seq(0)` names `forked_from`; and
/// it contains nothing of the second turn. The source is untouched.
#[test]
fn a_fork_before_turn_two_holds_the_source_through_turn_one_seq_for_seq() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![
        writes_turn(&[("c1", "a.txt", "a1\n")]),
        writes_turn(&[("c2", "a.txt", "a2\n")]),
    ]);
    let source = h.create_session(&dir);
    h.submit(&source, "first");
    h.submit(&source, "second");
    let before = h.events(&source);
    let second_start = turn_started_at(&before, 1);

    let out = h.fork(&source, Some(1), false);
    let (summary, restored) = expect_forked(&out);
    assert!(restored.is_none(), "a plain fork restores nothing");

    // The boundary, by the log's own account: the last event kept is the previous turn's
    // workspace snapshot, which the server appends after `TurnEnded`.
    let at = second_start as u64 - 1;
    assert!(
        matches!(
            &before[at as usize].body,
            EventBody::Journal(JournalEvent::WorkspaceSnapshotted { turn, .. }) if *turn == TurnId(0)
        ),
        "the cut is right after turn 1's snapshot, got {:?}",
        before[at as usize].body
    );
    assert_eq!(
        summary.forked_from,
        Some(ParentLink {
            session: source.clone(),
            at: Seq(at),
        })
    );
    assert_eq!(summary.parent, None);
    assert_eq!(summary.cwd, dir.to_string_lossy());

    let forked = h.events(&summary.id);
    assert_prefix_of(&forked, &before, &source, at);
    assert!(
        !has_turn_started(&forked, 1),
        "nothing of turn 2 is in the fork"
    );
    assert!(
        forked
            .iter()
            .all(|event| !matches!(event.body, EventBody::Journal(JournalEvent::TurnEnded { turn, .. }) if turn == TurnId(1))),
        "nor its end"
    );
    assert_eq!(h.events(&source), before, "the source is exactly as it was");
    // A fork leaves the files alone.
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("a2\n"));
}

/// Test 2. The fork's projected context is the source's as of the end of turn 1; a new turn in
/// the fork runs and lands only in the fork; the source is byte-identical before and after.
#[test]
fn the_forks_context_is_the_sources_as_of_turn_one_and_a_new_turn_runs_in_the_fork_alone() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![
        writes_turn(&[("c1", "a.txt", "a1\n")]),
        writes_turn(&[("c2", "a.txt", "a2\n")]),
        writes_turn(&[("c3", "c.txt", "c3\n")]),
    ]);
    let source = h.create_session(&dir);
    h.submit(&source, "first");
    h.submit(&source, "second");
    let before = h.events(&source);
    let source_listed = h.summary_of(&source);
    let second_start = turn_started_at(&before, 1);

    let (summary, _) = expect_forked(&h.fork(&source, Some(1), false));
    let fork = summary.id.clone();

    // The model-visible context: the source's log as of the cut, through `project()`.
    let expected = {
        let mut log = EventLog::new(source.clone());
        for event in &before[..second_start] {
            log.append_event(event.clone()).expect("a legal prefix");
        }
        ContextView::from_model_context(&hephaestus_events::project(&log))
    };
    assert_eq!(h.context_of(&fork), expected);

    // A turn submitted in the fork runs, continues the numbering, and is appended only there.
    h.submit(&fork, "third, in the fork");
    let forked_after = h.events(&fork);
    assert!(
        has_turn_started(&forked_after, 1),
        "the fork's next turn is turn 2 (TurnId(1)): its numbering came from the copy"
    );
    assert!(
        forked_after.iter().any(|event| matches!(
            &event.body,
            EventBody::Surface(SurfaceEvent::UserMessage(message))
                if message.content == vec![ContentBlock::text("third, in the fork")]
        )),
        "the new prompt is in the fork"
    );
    assert_eq!(h.events(&source), before, "the source is byte-identical");
    assert_eq!(h.summary_of(&source), source_listed);
    assert_eq!(
        read(&dir, "c.txt").as_deref(),
        Some("c3\n"),
        "the fork's turn really ran, against the shared workspace"
    );
}

/// Test 3. `before_turn: None` copies the whole log.
#[test]
fn a_fork_with_no_turn_copies_the_whole_log() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![
        writes_turn(&[("c1", "a.txt", "a1\n")]),
        writes_turn(&[("c2", "b.txt", "b2\n")]),
    ]);
    let source = h.create_session(&dir);
    h.submit(&source, "first");
    h.submit(&source, "second");
    let before = h.events(&source);
    let last = before.len() as u64 - 1;

    let (summary, restored) = expect_forked(&h.fork(&source, None, false));
    assert!(restored.is_none());
    assert_prefix_of(&h.events(&summary.id), &before, &source, last);
    assert_eq!(
        summary.forked_from,
        Some(ParentLink {
            session: source.clone(),
            at: Seq(last),
        })
    );
    assert_eq!(summary.last_turn, Some(TurnId(1)));
}

/// Test 4. Forking before turn 1 gives a fork with no user message — only what was logged
/// before the first prompt: the `Preamble`, here — and a first turn in it numbers from zero.
#[test]
fn forking_before_turn_one_gives_a_fork_with_no_user_message() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![plain_turn(), plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "the very first message");
    let before = h.events(&source);

    let (summary, _) = expect_forked(&h.fork(&source, Some(0), false));
    let forked = h.events(&summary.id);
    assert!(
        forked
            .iter()
            .any(|event| matches!(event.body, EventBody::Surface(SurfaceEvent::Preamble(_)))),
        "the Preamble was authored before the first turn and is copied"
    );
    assert!(
        forked
            .iter()
            .all(|event| !matches!(event.body, EventBody::Surface(SurfaceEvent::UserMessage(_)))),
        "no user message: {forked:?}"
    );
    assert!(!has_turn_started(&forked, 0));
    assert_prefix_of(
        &forked,
        &before,
        &source,
        turn_started_at(&before, 0) as u64 - 1,
    );
    assert_eq!(summary.last_turn, None);

    // The first turn in the fork is turn 1 again.
    h.submit(&summary.id, "a different first message");
    assert!(has_turn_started(&h.events(&summary.id), 0));
}

// ---------------------------------------------------------------------------------------
// Test 5 and the refusals that need no live turn
// ---------------------------------------------------------------------------------------

/// Test 5, the half that needs no live turn: a turn the session never had is refused as bad
/// parameters, and nothing is created.
#[test]
fn an_unknown_turn_is_refused_and_nothing_is_created() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "only turn");
    let before = h.events(&source);
    let sessions = h.session_count();

    for restore_files in [false, true] {
        let out = h.fork(&source, Some(1), restore_files);
        let error = expect_bad_params(&out);
        assert!(error.message.contains("no turn 1"), "{error:?}");
    }
    assert_eq!(h.session_count(), sessions, "a refusal creates no session");
    assert_eq!(h.events(&source), before);
}

#[test]
fn restore_files_without_a_turn_is_bad_parameters_and_touches_nothing() {
    let dir = repo(&[("a.txt", "kept\n")]);
    let mut h = Bare::new(vec![plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "turn");
    write(&dir, "a.txt", "edited since\n");
    let sessions = h.session_count();

    let out = h.fork(&source, None, true);
    let error = expect_bad_params(&out);
    assert!(error.message.contains("before_turn"), "{error:?}");
    assert_eq!(h.session_count(), sessions);
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("edited since\n"));
}

#[test]
fn an_unknown_source_and_a_deleted_source_are_refused() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "turn");

    let out = h.fork(&SessionId::new("no-such-session"), None, false);
    assert!(matches!(expect_error_data(&out), ErrorData::Session { .. }));

    let out = h.call(Request::DeleteSession {
        session: source.clone(),
    });
    assert!(matches!(
        expect_response(&out),
        Response::SessionDeleted { .. }
    ));
    let sessions = h.session_count();
    let out = h.fork(&source, None, false);
    match expect_error_data(&out) {
        ErrorData::Session { session, .. } => assert_eq!(session, &source),
        other => panic!("expected a Session error, got {other:?}"),
    }
    assert_eq!(h.session_count(), sessions);
}

/// A closed session can be forked — it is its conversation that is copied — into a live one, and
/// the event that closed it does not come along.
#[test]
fn a_closed_source_forks_into_a_live_session_without_its_closing_event() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![plain_turn(), plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "turn");
    let out = h.call(Request::CloseSession {
        session: source.clone(),
        reason: SessionEndReason::Closed,
    });
    assert!(matches!(
        expect_response(&out),
        Response::SessionClosed { .. }
    ));
    let before = h.events(&source);
    let ended = before.len() as u64 - 1;
    assert!(matches!(
        before.last().map(|event| &event.body),
        Some(EventBody::Journal(JournalEvent::SessionEnded { .. }))
    ));

    let (summary, _) = expect_forked(&h.fork(&source, None, false));
    assert!(!summary.closed);
    let forked = h.events(&summary.id);
    assert_prefix_of(&forked, &before, &source, ended - 1);
    h.submit(&summary.id, "the conversation goes on");
}

/// A cut that falls inside a background task's life is refused: `session/resume` of a log that
/// spawned a child it never saw settle would run crash recovery over that child, which belongs to
/// the source and may be running.
#[test]
fn a_cut_inside_a_background_tasks_life_is_refused() {
    let dir = repo(&[]);
    let mut h = Bare::new(vec![plain_turn(), plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "first");
    let out = h.call(Request::Append {
        session: source.clone(),
        events: vec![EventDraft {
            at: Timestamp(START_MS),
            body: EventBody::Journal(JournalEvent::ChildSpawned {
                child: SessionId::new("a-child-still-running"),
                call: ToolCallId::new("task-1"),
            }),
        }],
    });
    assert!(matches!(expect_response(&out), Response::Appended { .. }));
    h.submit(&source, "second");
    let sessions = h.session_count();

    // Before turn 2 the child has not settled; before turn 1 it had not been spawned.
    let out = h.fork(&source, Some(1), false);
    let error = expect_bad_params(&out);
    assert!(error.message.contains("a-child-still-running"), "{error:?}");
    assert_eq!(h.session_count(), sessions);
    expect_forked(&h.fork(&source, Some(0), false));
    // The whole log is cut at an unsettled child too.
    expect_bad_params(&h.fork(&source, None, false));
}

// ---------------------------------------------------------------------------------------
// Test 7: a fork is an ordinary stored session
// ---------------------------------------------------------------------------------------

/// Test 7. The fork survives a store reopen and `session/resume`, with no repairs reported.
#[test]
fn a_fork_survives_a_store_reopen_and_session_resume() {
    let dir = repo(&[]);
    let db = unique_temp_dir("db").join("sessions.db");
    let (fork, link, events_before_reopen) = {
        let mut h = Bare::over(&db, vec![plain_turn(), plain_turn()]);
        let source = h.create_session(&dir);
        h.submit(&source, "first");
        h.submit(&source, "second");
        let (summary, _) = expect_forked(&h.fork(&source, Some(1), false));
        let events = h.events(&summary.id);
        (
            summary.id.clone(),
            summary
                .forked_from
                .clone()
                .expect("a fork names its source"),
            events,
        )
    };

    let mut reopened = Bare::over(&db, vec![plain_turn()]);
    let out = reopened.call(Request::ResumeSession {
        session: fork.clone(),
    });
    match expect_response(&out) {
        Response::SessionResumed { summary, repaired } => {
            assert!(repaired.is_empty(), "a fork needs no repair: {repaired:?}");
            assert_eq!(summary.forked_from, Some(link));
            assert_eq!(summary.last_turn, Some(TurnId(0)));
            assert!(!summary.closed);
        }
        other => panic!("expected SessionResumed, got {other:?}"),
    }
    assert_eq!(reopened.events(&fork), events_before_reopen);
    // And it takes a turn after the reopen like any session.
    reopened.submit(&fork, "after the reopen");
    assert!(has_turn_started(&reopened.events(&fork), 1));
}

// ---------------------------------------------------------------------------------------
// Tests 8-9: rewind, and the undo
// ---------------------------------------------------------------------------------------

/// The rewind scenario both tests 8 and 9 use. A repository with a tracked file, an ignored one
/// and a `.gitignore`; turn 1 writes `a.txt`; turn 2 rewrites `a.txt` and creates `b.txt`; then
/// the user edits the tracked file by hand, adds a file of their own and changes the ignored one.
struct Rewind {
    h: Bare,
    dir: PathBuf,
    source: SessionId,
    events_before: Vec<Event>,
    ignored_mtime: SystemTime,
}

fn rewind_scenario() -> Rewind {
    let dir = repo(&[
        (".gitignore", "ignored.log\n"),
        ("tracked.txt", "v0\n"),
        ("ignored.log", "ignore me, v0\n"),
    ]);
    let mut h = Bare::new(vec![
        writes_turn(&[("c1", "a.txt", "a1\n")]),
        writes_turn(&[("c2", "a.txt", "a2\n"), ("c3", "b.txt", "b2\n")]),
    ]);
    let source = h.create_session(&dir);
    h.submit(&source, "turn one");
    h.submit(&source, "turn two");
    // Changes made outside any turn since turn 2 was submitted: the ruling is that a rewind
    // restores EVERYTHING changed since that message, whoever changed it.
    write(&dir, "tracked.txt", "v0, edited by hand\n");
    write(&dir, "user.txt", "made by hand\n");
    write(&dir, "ignored.log", "changed since, and ignored\n");
    let ignored_mtime = std::fs::metadata(dir.join("ignored.log"))
        .and_then(|meta| meta.modified())
        .expect("mtime");
    let events_before = h.events(&source);
    Rewind {
        h,
        dir,
        source,
        events_before,
        ignored_mtime,
    }
}

fn changed(restored: &RestoreSummary) -> Vec<(String, ChangeStatus)> {
    let mut changed: Vec<(String, ChangeStatus)> = restored
        .files
        .iter()
        .map(|file| (file.path.clone(), file.status))
        .collect();
    changed.sort_by(|a, b| a.0.cmp(&b.0));
    changed
}

fn pairs(list: &[(&str, ChangeStatus)]) -> Vec<(String, ChangeStatus)> {
    list.iter()
        .map(|(path, status)| (path.to_string(), *status))
        .collect()
}

/// Test 8. A rewind before turn 2 puts both of turn 2's files back as they were (and the user's
/// own changes since), leaves the ignored file alone, lists what it changed, and the fork exists.
#[test]
fn a_rewind_puts_the_files_back_leaves_ignored_ones_and_creates_the_fork() {
    let Rewind {
        mut h,
        dir,
        source,
        events_before,
        ignored_mtime,
    } = rewind_scenario();
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("a2\n"));
    assert_eq!(read(&dir, "b.txt").as_deref(), Some("b2\n"));
    h.clock.advance(100_000);

    let out = h.fork(&source, Some(1), true);
    let (summary, restored) = expect_forked(&out);

    // Files: back to the workspace as turn 2 was submitted — including the user's edits since.
    assert_eq!(
        read(&dir, "a.txt").as_deref(),
        Some("a1\n"),
        "the edit is undone"
    );
    assert_eq!(
        read(&dir, "b.txt"),
        None,
        "the file the turn created is gone"
    );
    assert_eq!(read(&dir, "tracked.txt").as_deref(), Some("v0\n"));
    assert_eq!(
        read(&dir, "user.txt"),
        None,
        "a file made by hand since is gone too"
    );
    // Ignored files are left alone — content and mtime.
    assert_eq!(
        read(&dir, "ignored.log").as_deref(),
        Some("changed since, and ignored\n")
    );
    assert_eq!(
        std::fs::metadata(dir.join("ignored.log"))
            .and_then(|meta| meta.modified())
            .expect("mtime"),
        ignored_mtime
    );
    assert_eq!(read(&dir, ".gitignore").as_deref(), Some("ignored.log\n"));

    // The answer: which safety snapshot (session + label), and what the restore changed.
    let restored = restored.expect("a rewind reports what it restored");
    assert_eq!(restored.session, source);
    assert_eq!(restored.label, (START_MS + 100_000).to_string());
    assert!(!restored.truncated);
    assert_eq!(restored.omitted_files, 0);
    assert_eq!(
        changed(&restored),
        pairs(&[
            ("a.txt", ChangeStatus::Modified),
            ("b.txt", ChangeStatus::Deleted),
            ("tracked.txt", ChangeStatus::Modified),
            ("user.txt", ChangeStatus::Deleted),
        ])
    );

    // The fork exists, is the source through turn 1, and the source gained nothing: a restore
    // is not journalled — its record is the git ref.
    let at = turn_started_at(&events_before, 1) as u64 - 1;
    assert_eq!(
        summary.forked_from,
        Some(ParentLink {
            session: source.clone(),
            at: Seq(at),
        })
    );
    assert_prefix_of(&h.events(&summary.id), &events_before, &source, at);
    assert_eq!(h.events(&source), events_before);
    let refs = run_git(
        &dir,
        &[
            "for-each-ref",
            "--format=%(refname)",
            &format!("refs/hephaestus/restores/{}/", source.as_str()),
        ],
    );
    assert_eq!(
        refs.lines().collect::<Vec<_>>(),
        vec![format!(
            "refs/hephaestus/restores/{}/{}",
            source.as_str(),
            restored.label
        )]
    );
}

/// Test 9. `workspace/undoRestore` with the returned label puts turn 2's files (and the user's)
/// back, and answers a new label that undoes that in turn.
#[test]
fn undo_restore_puts_the_files_back_and_answers_a_label_that_undoes_it() {
    let Rewind {
        mut h, dir, source, ..
    } = rewind_scenario();
    h.clock.advance(100_000);
    let (_, restored) = expect_forked(&h.fork(&source, Some(1), true));
    let rewind_label = restored.expect("restored").label;
    assert_eq!(read(&dir, "b.txt"), None);

    h.clock.advance(1_000);
    let undone = expect_restored(&h.undo(&source, &rewind_label));
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("a2\n"));
    assert_eq!(read(&dir, "b.txt").as_deref(), Some("b2\n"));
    assert_eq!(
        read(&dir, "tracked.txt").as_deref(),
        Some("v0, edited by hand\n")
    );
    assert_eq!(read(&dir, "user.txt").as_deref(), Some("made by hand\n"));
    assert_eq!(undone.session, source);
    assert_eq!(undone.label, (START_MS + 101_000).to_string());
    assert_ne!(
        undone.label, rewind_label,
        "a NEW label, so this can be undone too"
    );
    assert_eq!(
        changed(&undone),
        pairs(&[
            ("a.txt", ChangeStatus::Modified),
            ("b.txt", ChangeStatus::Added),
            ("tracked.txt", ChangeStatus::Modified),
            ("user.txt", ChangeStatus::Added),
        ])
    );

    // The undo's own label undoes the undo: the rewound workspace again.
    h.clock.advance(1_000);
    let redone = expect_restored(&h.undo(&source, &undone.label));
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("a1\n"));
    assert_eq!(read(&dir, "b.txt"), None);
    assert_eq!(read(&dir, "tracked.txt").as_deref(), Some("v0\n"));
    assert_eq!(read(&dir, "user.txt"), None);
    assert_eq!(redone.label, (START_MS + 102_000).to_string());
}

/// A client never names a git object: an unknown pair, a name that cannot be a ref segment and a
/// session the daemon does not have are each refused, and no file changes.
#[test]
fn undo_restore_refuses_names_it_cannot_resolve_and_changes_nothing() {
    let Rewind {
        mut h, dir, source, ..
    } = rewind_scenario();
    h.clock.advance(100_000);
    expect_forked(&h.fork(&source, Some(1), true));
    // Put turn 2's state back by hand so a wrongly-run restore would be visible.
    write(&dir, "a.txt", "edited after the rewind\n");

    for label in ["nope", "", "../turns", "1/../../turns/0/base", "r1.lock"] {
        h.clock.advance(1_000);
        let out = h.undo(&source, label);
        expect_bad_params(&out);
    }
    // The sha of the safety snapshot itself is just another unknown label.
    let sha = run_git(
        &dir,
        &[
            "rev-parse",
            &format!(
                "refs/hephaestus/restores/{}/{}",
                source.as_str(),
                START_MS + 100_000
            ),
        ],
    );
    expect_bad_params(&h.undo(&source, sha.trim()));
    // A turn snapshot's ref is not in the restores namespace, whatever it is called.
    expect_bad_params(&h.undo(&source, "0"));

    let out = h.undo(&SessionId::new("no-such-session"), "1");
    assert!(matches!(expect_error_data(&out), ErrorData::Session { .. }));
    assert_eq!(
        read(&dir, "a.txt").as_deref(),
        Some("edited after the rewind\n"),
        "no refusal touched a file"
    );
}

/// The base commit the server recorded for `turn`'s snapshot.
fn snapshot_base(events: &[Event], turn: u32) -> String {
    events
        .iter()
        .find_map(|event| match &event.body {
            EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                turn: snapshotted,
                status: VcsStatus::Captured { base, .. },
                ..
            }) if *snapshotted == TurnId(turn) => Some(base.as_str().to_string()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Captured snapshot for turn {turn}"))
}

/// A restore that fails after the safety snapshot was taken answers with an error that says where
/// the files as they were are saved; no fork is created. The failure is the one `vcs`'s own tests
/// use: the target commit stays but its tree object is deleted, so the existence check passes and
/// the write step is what fails.
#[test]
fn a_restore_that_fails_part_way_names_where_the_files_are_saved() {
    let Rewind {
        mut h,
        dir,
        source,
        events_before,
        ..
    } = rewind_scenario();
    let base = snapshot_base(&events_before, 1);
    let tree = run_git(&dir, &["rev-parse", &format!("{base}^{{tree}}")]);
    let tree = tree.trim();
    std::fs::remove_file(dir.join(".git/objects").join(&tree[..2]).join(&tree[2..]))
        .expect("delete the target's tree object");
    h.clock.advance(100_000);
    let sessions = h.session_count();

    let out = h.fork(&source, Some(1), true);
    let error = expect_rpc_error(&out);
    assert!(
        matches!(error.data, Some(ErrorData::Storage { .. })),
        "{error:?}"
    );
    let label = (START_MS + 100_000).to_string();
    let refname = format!("refs/hephaestus/restores/{}/{label}", source.as_str());
    assert!(error.message.contains("part-way"), "{error:?}");
    assert!(error.message.contains(&refname), "{error:?}");
    // The ref is real, and the sha the message prints is what it points at.
    let saved = run_git(&dir, &["rev-parse", &refname]);
    assert!(error.message.contains(saved.trim()), "{error:?}");
    // The user's own files are in the safety snapshot, and no fork exists.
    let kept = run_git(&dir, &["show", &format!("{}:tracked.txt", saved.trim())]);
    assert_eq!(kept, "v0, edited by hand\n");
    assert_eq!(h.session_count(), sessions);
    assert_eq!(h.events(&source), events_before);
}

/// The snapshot the rewind goes back to is gone — the refs were deleted and the objects pruned,
/// diffs.md §4.1's named cost: answered `NoSnapshot { RefsMissing }`, as `turn/diff` answers it,
/// with nothing changed and no fork.
#[test]
fn a_rewind_whose_snapshot_was_pruned_is_refs_missing() {
    let Rewind {
        mut h,
        dir,
        source,
        events_before,
        ..
    } = rewind_scenario();
    // Deleting the refs alone leaves the objects resolvable until a real prune runs.
    for refname in run_git(
        &dir,
        &["for-each-ref", "--format=%(refname)", "refs/hephaestus"],
    )
    .lines()
    {
        run_git(&dir, &["update-ref", "-d", refname]);
    }
    run_git(&dir, &["reflog", "expire", "--expire=now", "--all"]);
    run_git(&dir, &["gc", "--prune=now"]);
    let sessions = h.session_count();

    let out = h.fork(&source, Some(1), true);
    match expect_error_data(&out) {
        ErrorData::NoSnapshot {
            session,
            turn,
            reason,
        } => {
            assert_eq!(session, &source);
            assert_eq!(*turn, TurnId(1));
            assert!(
                matches!(reason.as_ref(), NoSnapshotReason::RefsMissing),
                "{reason:?}"
            );
        }
        other => panic!("expected NoSnapshot, got {other:?}"),
    }
    assert_eq!(h.session_count(), sessions);
    assert_eq!(
        read(&dir, "tracked.txt").as_deref(),
        Some("v0, edited by hand\n")
    );
    assert_eq!(read(&dir, "b.txt").as_deref(), Some("b2\n"));
    assert_eq!(h.events(&source), events_before);
}

// ---------------------------------------------------------------------------------------
// Test 10, the half that needs no live turn, and test 11
// ---------------------------------------------------------------------------------------

/// Test 10, no captured snapshot: a session in a directory that is not a repository has a turn
/// whose snapshot is `NoRepository`; a rewind of it is refused exactly as `turn/diff` is, no fork
/// is created and no file changes.
#[test]
fn a_rewind_of_a_turn_with_no_captured_snapshot_is_refused_and_changes_nothing() {
    let dir = unique_temp_dir("not-a-repo");
    write(&dir, "note.txt", "as it is\n");
    let mut h = Bare::new(vec![plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "a turn in a directory with no git");
    let before = h.events(&source);
    let sessions = h.session_count();

    let out = h.fork(&source, Some(0), true);
    match expect_error_data(&out) {
        ErrorData::NoSnapshot {
            session,
            turn,
            reason,
        } => {
            assert_eq!(session, &source);
            assert_eq!(*turn, TurnId(0));
            assert!(
                matches!(
                    reason.as_ref(),
                    NoSnapshotReason::NotCaptured {
                        status: VcsStatus::NoRepository
                    }
                ),
                "{reason:?}"
            );
        }
        other => panic!("expected NoSnapshot, got {other:?}"),
    }
    assert_eq!(h.session_count(), sessions, "no fork is created");
    assert_eq!(h.events(&source), before);
    assert_eq!(read(&dir, "note.txt").as_deref(), Some("as it is\n"));
}

/// A turn the log knows but that has no snapshot event at all is `NoSuchTurn`, the other way
/// `turn/diff` answers.
#[test]
fn a_rewind_of_a_turn_that_was_never_snapshotted_is_no_such_turn() {
    let dir = repo(&[("a.txt", "kept\n")]);
    let mut h = Bare::new(vec![]);
    let source = h.create_session(&dir);
    // A turn written straight into the log, as a client may: it has a start and an end and no
    // `WorkspaceSnapshotted`.
    let out = h.call(Request::Append {
        session: source.clone(),
        events: vec![
            EventDraft {
                at: Timestamp(START_MS),
                body: EventBody::Journal(JournalEvent::TurnStarted {
                    turn: TurnId(0),
                    trigger: TurnTrigger::UserInput,
                }),
            },
            EventDraft {
                at: Timestamp(START_MS + 1),
                body: EventBody::Journal(JournalEvent::TurnEnded {
                    turn: TurnId(0),
                    reason: TurnEndReason::Completed,
                }),
            },
        ],
    });
    assert!(matches!(expect_response(&out), Response::Appended { .. }));
    let sessions = h.session_count();

    let out = h.fork(&source, Some(0), true);
    match expect_error_data(&out) {
        ErrorData::NoSnapshot { reason, .. } => {
            assert!(
                matches!(reason.as_ref(), NoSnapshotReason::NoSuchTurn),
                "{reason:?}"
            );
        }
        other => panic!("expected NoSnapshot, got {other:?}"),
    }
    assert_eq!(h.session_count(), sessions);
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("kept\n"));
}

/// Test 11. A session in a directory that is not a git repository can still be forked, as long
/// as no files are to be restored.
#[test]
fn a_session_in_a_directory_that_is_not_a_repository_can_still_be_forked() {
    let dir = unique_temp_dir("not-a-repo-fork");
    let mut h = Bare::new(vec![plain_turn(), plain_turn()]);
    let source = h.create_session(&dir);
    h.submit(&source, "first");
    h.submit(&source, "second");
    let before = h.events(&source);

    let (summary, restored) = expect_forked(&h.fork(&source, Some(1), false));
    assert!(restored.is_none());
    let at = turn_started_at(&before, 1) as u64 - 1;
    assert_prefix_of(&h.events(&summary.id), &before, &source, at);
    // And the fork works in that directory.
    let (whole, _) = expect_forked(&h.fork(&source, None, false));
    assert_eq!(whole.last_turn, Some(TurnId(1)));
}

// ---------------------------------------------------------------------------------------
// Tests 12-14: a rewind is limited to the daemon's own project
// ---------------------------------------------------------------------------------------

/// Every file directly in `dir` (the fixtures have no subdirectories) with its contents, and the
/// repository's refs: what a refused rewind or undo must leave exactly as it found it.
fn repo_state(dir: &Path) -> (BTreeMap<String, String>, String) {
    let files = std::fs::read_dir(dir)
        .expect("read the fixture directory")
        .map(|entry| entry.expect("directory entry"))
        .filter(|entry| entry.file_name() != ".git" && entry.path().is_file())
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read_to_string(entry.path()).expect("read a fixture file"),
            )
        })
        .collect();
    (files, run_git(dir, &["for-each-ref"]))
}

/// Test 12. A rewind and an undo rewrite and delete files, so they run only in this daemon's
/// project: a session whose `cwd` is another repository is refused both, as bad parameters, and
/// nothing in that repository changes — no file, no ref, no fork. A plain fork of the same session
/// restores no file and still works. (With no workspace set, which every other test here relies
/// on, the first rewind below runs as it always did.)
#[test]
fn a_session_outside_the_daemons_project_cannot_be_rewound_or_undo_restored() {
    let Rewind {
        mut h, dir, source, ..
    } = rewind_scenario();
    h.clock.advance(100_000);
    let (_, restored) = expect_forked(&h.fork(&source, Some(1), true));
    let label = restored.expect("a bare server rewinds").label;
    // Turn 2's state back by hand, so a wrongly-run rewind or undo would be visible.
    write(&dir, "a.txt", "edited after the rewind\n");

    // The daemon's project is somewhere else: the session's repository is not in it.
    let workspace = repo(&[("project.txt", "the daemon's own\n")]);
    h.server.set_workspace(workspace);
    let before = repo_state(&dir);
    let sessions = h.session_count();

    h.clock.advance(1_000);
    let refused = h.fork(&source, Some(1), true);
    let message = &expect_bad_params(&refused).message;
    assert!(message.contains("this daemon's project"), "{message}");
    h.clock.advance(1_000);
    let refused = h.undo(&source, &label);
    let message = &expect_bad_params(&refused).message;
    assert!(message.contains("this daemon's project"), "{message}");
    assert_eq!(repo_state(&dir), before, "no file and no ref changed");
    assert_eq!(h.session_count(), sessions, "no fork was created");

    // A plain fork touches no file, so it is not restricted.
    let (summary, restored) = expect_forked(&h.fork(&source, Some(1), false));
    assert!(restored.is_none());
    assert_eq!(
        summary.forked_from.map(|link| link.session),
        Some(source.clone())
    );
    assert_eq!(h.session_count(), sessions + 1);
    assert_eq!(repo_state(&dir), before);
}

/// Test 13. The project is a boundary, not one directory: a session in a subdirectory of the
/// workspace is rewound, and undone, exactly as before.
#[test]
fn a_session_in_a_subdirectory_of_the_workspace_can_still_be_rewound_and_undone() {
    let dir = repo(&[("tracked.txt", "v0\n")]);
    let sub = dir.join("sub");
    std::fs::create_dir(&sub).expect("create the subdirectory");
    let mut h = Bare::new(vec![
        writes_turn(&[("c1", "a.txt", "a1\n")]),
        writes_turn(&[("c2", "a.txt", "a2\n")]),
    ]);
    h.server.set_workspace(dir);
    let source = h.create_session(&sub);
    h.submit(&source, "turn one");
    h.submit(&source, "turn two");
    assert_eq!(read(&sub, "a.txt").as_deref(), Some("a2\n"));

    h.clock.advance(100_000);
    let (_, restored) = expect_forked(&h.fork(&source, Some(1), true));
    assert_eq!(read(&sub, "a.txt").as_deref(), Some("a1\n"), "rewound");
    let label = restored.expect("a rewind reports what it restored").label;

    h.clock.advance(1_000);
    expect_restored(&h.undo(&source, &label));
    assert_eq!(read(&sub, "a.txt").as_deref(), Some("a2\n"), "undone");
}

/// Test 14. "Inside the project" is decided on canonical paths: a session whose `cwd` is a symlink
/// that sits in the workspace but leads to another repository is not in the project, and the
/// rewind that would delete that repository's file is refused.
#[test]
fn a_workspace_symlink_that_leads_out_of_the_project_is_not_inside_it() {
    let outside = repo(&[("tracked.txt", "v0\n")]);
    let workspace = unique_temp_dir("workspace");
    let link = workspace.join("link");
    std::os::unix::fs::symlink(&outside, &link).expect("symlink out of the workspace");
    let mut h = Bare::new(vec![writes_turn(&[("c1", "a.txt", "a1\n")])]);
    h.server.set_workspace(workspace);
    let source = h.create_session(&link);
    h.submit(&source, "turn one");
    assert_eq!(read(&outside, "a.txt").as_deref(), Some("a1\n"));
    let before = repo_state(&outside);

    // Rewinding to before turn 1 would delete `a.txt` from the other repository.
    let refused = h.fork(&source, Some(0), true);
    let message = &expect_bad_params(&refused).message;
    assert!(message.contains("this daemon's project"), "{message}");
    assert_eq!(repo_state(&outside), before, "nothing outside changed");
}

// ---------------------------------------------------------------------------------------
// Tests 15-16: an oversized output is saved under its own session's folder
// ---------------------------------------------------------------------------------------

/// A file whose `read` is over the 50,000-byte eviction threshold: 70 lines of 800 bytes, each
/// naming `marker`, so the bytes say whose they are.
fn big_file(marker: &str) -> String {
    (0..70)
        .map(|line| format!("{marker} {line:03} {}\n", "x".repeat(800)))
        .collect()
}

/// A turn that calls the real `read` tool once per `(call id, path)` — one call per step, as
/// [`writes_turn`] does — and then ends normally.
fn reads_turn(reads: &[(&str, &str)]) -> TurnScript {
    let mut steps: TurnScript = reads
        .iter()
        .map(|(call_id, path)| {
            vec![
                Ok(ProviderEvent::ToolCallParsed {
                    block: 0,
                    call: ToolCallRef {
                        id: ToolCallId::new(*call_id),
                        slot: 0,
                        name: "read".to_string(),
                        args: serde_json::json!({ "path": path }),
                    },
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::ToolUse,
                    usage: usage(),
                    cache: cache(),
                }),
            ]
        })
        .collect();
    steps.push(
        plain_turn()
            .pop()
            .expect("a plain turn is its closing step"),
    );
    steps
}

/// The four scripted turns of tests 15 and 16, in the order they are submitted, over four big
/// files in `dir`: session A's turn 0, session B's turn 0 — the same `(turn, step, slot)` as A's —
/// A's turn 1, and the turn 1 of a fork of A made at that cut, which numbers its turn 1 again.
fn eviction_scenario(dir: &Path) -> Vec<TurnScript> {
    for name in ["one", "two", "three", "four"] {
        write(dir, &format!("{name}.txt"), &big_file(name));
    }
    vec![
        reads_turn(&[("r1", "one.txt")]),
        reads_turn(&[("r2", "two.txt")]),
        reads_turn(&[("r3", "three.txt")]),
        reads_turn(&[("r4", "four.txt")]),
    ]
}

/// One oversized output as a session's log tells it.
struct Evicted {
    /// The turn of the call whose result it was.
    turn: TurnId,
    /// The whole text of the `ToolResult`, which the log keeps in full.
    full: String,
    /// The path the `Shadow` that replaced it names.
    path: String,
}

/// Every oversized output in `events`, in order. Each `ToolResult` here is of a `read` of a big
/// file, so each is followed by its `Shadow`, and the n-th result pairs with the n-th shadow.
fn evicted_outputs(events: &[Event]) -> Vec<Evicted> {
    let text = |content: &[ContentBlock]| -> String {
        content
            .iter()
            .filter_map(|block| {
                if let ContentBlock::Text { text } = block {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect()
    };
    let mut results = Vec::new();
    let mut shadows = Vec::new();
    for event in events {
        let EventBody::Surface(surface) = &event.body else {
            continue;
        };
        if let SurfaceEvent::ToolResult(result) = surface
            && let ToolOutcome::Ok { content } = &result.outcome
        {
            results.push((result.step.turn, text(content)));
        }
        if let SurfaceEvent::Shadow(shadow) = surface
            && let ShadowCause::OversizedOutput { path, .. } = &shadow.cause
        {
            shadows.push(path.clone());
        }
    }
    assert_eq!(results.len(), shadows.len(), "every big result was evicted");
    results
        .into_iter()
        .zip(shadows)
        .map(|((turn, full), path)| Evicted { turn, full, path })
        .collect()
}

/// `session`'s own oversized output of `turn`, whatever else in the same project saved one at the
/// same `(turn, step, slot)`: its `Shadow` names `<base>/<session>/<turn>-0-0.txt`, and the file
/// there holds this result's bytes, all of them. (A `read`'s preview does not name its side-car,
/// so the preview's own path is pinned in `core`, with a tool that does.)
fn assert_saved_in_its_own_folder(
    base: &Path,
    session: &SessionId,
    events: &[Event],
    turn: u32,
    marker: &str,
) {
    let evicted = evicted_outputs(events)
        .into_iter()
        .find(|evicted| evicted.turn == TurnId(turn))
        .unwrap_or_else(|| panic!("{session:?} evicted nothing in turn {turn}"));
    assert!(
        evicted.full.contains(marker),
        "{session:?} turn {turn} did not read the file marked {marker:?}"
    );
    assert_eq!(
        Path::new(&evicted.path),
        base.join(session.as_str())
            .join(format!("{turn}-0-0.txt"))
            .as_path(),
        "{session:?} turn {turn}"
    );
    let on_disk = std::fs::read_to_string(&evicted.path)
        .unwrap_or_else(|e| panic!("{} must exist: {e}", evicted.path));
    assert!(
        on_disk == evicted.full,
        "{session:?} turn {turn}: the file at {} holds other bytes than this session's own result",
        evicted.path
    );
}

/// Test 15. Two sessions in one project that save an oversized output at the same `(turn, step,
/// slot)` keep two files, and so do a session and its fork, which shares the project and numbers
/// its turns on from the cut: each log's `Shadow` names a file in its own session's folder, and the
/// file holds that session's bytes. Nothing lands in the shared folder. (The bare harness runs the
/// inline turn path.)
#[test]
fn oversized_outputs_are_saved_under_each_sessions_own_folder() {
    let dir = unique_temp_dir("evicted");
    let mut h = Bare::new(eviction_scenario(&dir));
    let a = h.create_session(&dir);
    let b = h.create_session(&dir);
    h.submit(&a, "a0");
    h.submit(&b, "b0");
    h.submit(&a, "a1");
    let (fork, _) = expect_forked(&h.fork(&a, Some(1), false));
    h.submit(&fork.id, "f1");

    let base = dir.join(".hephaestus-evicted");
    assert_saved_in_its_own_folder(&base, &a, &h.events(&a), 0, "one 000");
    assert_saved_in_its_own_folder(&base, &b, &h.events(&b), 0, "two 000");
    assert_saved_in_its_own_folder(&base, &a, &h.events(&a), 1, "three 000");
    assert_saved_in_its_own_folder(&base, &fork.id, &h.events(&fork.id), 1, "four 000");

    assert!(
        !base.join("0-0-0.txt").exists(),
        "nothing in the shared folder"
    );
    assert!(
        !base.join("1-0-0.txt").exists(),
        "nothing in the shared folder"
    );
}

/// Test 16. Test 15 on a daemon that runs its turns on threads — the path every real daemon takes,
/// which builds each turn's agent on its own thread.
#[test]
fn a_threaded_daemons_oversized_outputs_are_saved_under_each_sessions_own_folder() {
    let dir = unique_temp_dir("evicted-threaded");
    let ingredients = QueueIngredients {
        turns: Mutex::new(eviction_scenario(&dir).into_iter().collect()),
    };

    with_threaded_daemon(Box::new(ingredients), |client| {
        let ended = |turn: u32| move |journal: &JournalEvent| matches!(journal, JournalEvent::TurnEnded { turn: ended, .. } if *ended == TurnId(turn));
        let events_of = |client: &mut Client, id: u64, session: &SessionId| match client.ok(
            id,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 10_000,
                kinds: None,
            },
        ) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        };

        let a = client.create_session(2, &dir);
        let b = client.create_session(3, &dir);
        client.submit(4, &a);
        client.wait_for(1_000, &a, ended(0));
        client.submit(5, &b);
        client.wait_for(2_000, &b, ended(0));
        client.submit(6, &a);
        client.wait_for(3_000, &a, ended(1));
        let fork = match client.ok(
            7,
            Request::ForkSession {
                session: a.clone(),
                before_turn: Some(TurnId(1)),
                restore_files: false,
            },
        ) {
            Response::SessionForked { summary, .. } => summary.id,
            other => panic!("expected SessionForked, got {other:?}"),
        };
        client.submit(8, &fork);
        client.wait_for(4_000, &fork, ended(1));

        let base = dir.join(".hephaestus-evicted");
        let a_events = events_of(client, 5_000, &a);
        assert_saved_in_its_own_folder(&base, &a, &a_events, 0, "one 000");
        assert_saved_in_its_own_folder(&base, &a, &a_events, 1, "three 000");
        let b_events = events_of(client, 5_001, &b);
        assert_saved_in_its_own_folder(&base, &b, &b_events, 0, "two 000");
        let fork_events = events_of(client, 5_002, &fork);
        assert_saved_in_its_own_folder(&base, &fork, &fork_events, 1, "four 000");
        assert!(
            !base.join("0-0-0.txt").exists(),
            "nothing in the shared folder"
        );
        assert!(
            !base.join("1-0-0.txt").exists(),
            "nothing in the shared folder"
        );
    });
}

// ---------------------------------------------------------------------------------------
// The threaded harness: tests 5 and 10 against a LIVE turn
// ---------------------------------------------------------------------------------------

/// One real connection over a real `std::io::pipe()` pair, as `concurrency_e2e.rs` builds it.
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

    fn read_frame(&mut self) -> ServerMessage {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line).expect("read line");
        assert!(n > 0, "the daemon closed the connection");
        serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("bad frame {line:?}: {e}"))
    }

    fn call(&mut self, id: u64, request: Request) -> Result<Response, RpcError> {
        self.send(id, request);
        match self.read_frame() {
            ServerMessage::Response(r) if r.id == Some(RequestId::Number(id)) => match r.outcome {
                Outcome::Result(response) => Ok(response),
                Outcome::Error(e) => Err(e),
            },
            other => panic!("expected a response for id {id}, got {other:?}"),
        }
    }

    fn ok(&mut self, id: u64, request: Request) -> Response {
        self.call(id, request)
            .unwrap_or_else(|e| panic!("request {id} failed: {e:?}"))
    }

    fn create_session(&mut self, id: u64, cwd: &Path) -> SessionId {
        match self.ok(
            id,
            Request::CreateSession {
                cwd: cwd.to_string_lossy().into_owned(),
                model: "echo".to_string(),
                parent: None,
                forked_from: None,
            },
        ) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    fn submit(&mut self, id: u64, session: &SessionId) {
        match self.ok(
            id,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("go")],
                effort: None,
                checks: None,
                skills: vec![],
            },
        ) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
    }

    fn session_count(&mut self, id: u64) -> usize {
        match self.ok(
            id,
            Request::ListSessions {
                limit: 1000,
                cwd: None,
                hidden: HiddenFilter::Include,
            },
        ) {
            Response::Sessions { sessions } => sessions.len(),
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    /// Polls `log/events` until `matches_event` holds for some journal event — a real poll of
    /// the daemon's own authoritative state, bounded, never a blind sleep.
    fn wait_for(
        &mut self,
        id_start: u64,
        session: &SessionId,
        matches_event: impl Fn(&JournalEvent) -> bool,
    ) {
        for attempt in 0..300u64 {
            let events = match self.ok(
                id_start + attempt,
                Request::GetEvents {
                    session: session.clone(),
                    from_seq: Seq(0),
                    limit: 10_000,
                    kinds: None,
                },
            ) {
                Response::Events { events, .. } => events,
                other => panic!("expected Events, got {other:?}"),
            };
            if events.iter().any(|event| match &event.body {
                EventBody::Journal(journal) => matches_event(journal),
                EventBody::Surface(_) => false,
            }) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the expected journal event never appeared for {session:?}");
    }
}

fn with_threaded_daemon<F: FnOnce(&mut Client)>(ingredients: Box<dyn AgentIngredients>, test: F) {
    let db_path = unique_temp_dir("threaded-db").join("sessions.db");
    let store = SessionStore::open(&db_path, Box::new(SystemClock)).expect("open store");
    let mut server = Server::with_ingredients(store, ingredients, Box::new(CoreSystemClock));
    server.enable_turn_threads();

    let pending = AtomicUsize::new(0);
    let (server_read, client_write) = std::io::pipe().expect("pipe (client -> server)");
    let (client_read, server_write) = std::io::pipe().expect("pipe (server -> client)");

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
        match client.ok(
            1,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "fork-rewind-e2e/threaded".to_string(),
            },
        ) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
        test(&mut client);
        drop(client);

        dispatch
            .join()
            .expect("dispatch_loop must not panic")
            .expect("dispatch_loop must return Ok once the connection disconnects");
    });
}

fn expect_turn_in_flight(result: Result<Response, RpcError>, busy: &SessionId) {
    let error = result.expect_err("a live turn must refuse this request");
    assert_eq!(
        error.data,
        Some(ErrorData::TurnInFlight {
            session: busy.clone()
        }),
        "{error:?}"
    );
    assert_eq!(error.code, codes::TURN_IN_FLIGHT);
}

/// Tests 5 and 10 against a daemon that really runs turns on threads. Session A is idle, in a
/// repository, with one finished turn and a hand edit since; session B is parked on a real
/// approval wait — a live turn — for as long as the test needs.
///
/// - A source with a live turn is refused (test 5): forking B.
/// - A rewind is refused while ANOTHER session has a live turn (test 10): A's rewind names B as
///   the busy one, creates no fork and changes no file. So is an undo.
/// - The refusal is about the workspace: a plain fork of idle A, which touches no file, is fine.
#[test]
fn a_live_turn_refuses_a_fork_of_its_own_session_and_a_rewind_of_any_other() {
    let dir_a = repo(&[("tracked.txt", "v0\n")]);
    let dir_b = unique_temp_dir("busy");
    let ingredients = TimedQueueIngredients::new(
        Duration::from_millis(5),
        vec![
            (
                dir_a.clone(),
                vec![TimedQueueIngredients::plain_turn("done")],
            ),
            (
                dir_b.clone(),
                vec![TimedQueueIngredients::asking_turn("fork-e2e-bash")],
            ),
        ],
    );

    with_threaded_daemon(Box::new(ingredients), |client| {
        let a = client.create_session(2, &dir_a);
        let b = client.create_session(3, &dir_b);
        client.submit(4, &a);
        client.wait_for(100, &a, |journal| {
            matches!(journal, JournalEvent::WorkspaceSnapshotted { .. })
        });
        // A hand edit since A's turn: a rewind of A would put `v0` back.
        write(&dir_a, "tracked.txt", "v0, edited by hand\n");

        // B parks on its approval; everything from here runs under `catch_unwind` so that a
        // failed assertion still reaches the interrupt below instead of leaving a turn thread
        // that would not finish for half an hour.
        client.submit(5, &b);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.wait_for(1_000, &b, |journal| {
                matches!(journal, JournalEvent::ApprovalRequested { .. })
            });
            let sessions = client.session_count(2_000);
            assert_eq!(sessions, 2);

            // Test 5: the source itself has a live turn.
            expect_turn_in_flight(
                client.call(
                    2_001,
                    Request::ForkSession {
                        session: b.clone(),
                        before_turn: None,
                        restore_files: false,
                    },
                ),
                &b,
            );
            // Test 10: another session has one, so no rewind of A — and no fork, and no change.
            expect_turn_in_flight(
                client.call(
                    2_002,
                    Request::ForkSession {
                        session: a.clone(),
                        before_turn: Some(TurnId(0)),
                        restore_files: true,
                    },
                ),
                &b,
            );
            // An undo is a restore too.
            expect_turn_in_flight(
                client.call(
                    2_003,
                    Request::UndoRestore {
                        session: a.clone(),
                        label: "1".to_string(),
                    },
                ),
                &b,
            );
            assert_eq!(client.session_count(2_004), sessions, "nothing was created");
            assert_eq!(
                read(&dir_a, "tracked.txt").as_deref(),
                Some("v0, edited by hand\n"),
                "no file changed"
            );

            // The refusal is about the shared workspace: a plain fork of idle A is not refused.
            match client.ok(
                2_005,
                Request::ForkSession {
                    session: a.clone(),
                    before_turn: None,
                    restore_files: false,
                },
            ) {
                Response::SessionForked { summary, restored } => {
                    assert!(restored.is_none());
                    assert_eq!(
                        summary.forked_from.map(|link| link.session),
                        Some(a.clone())
                    );
                }
                other => panic!("expected SessionForked, got {other:?}"),
            }
            assert_eq!(client.session_count(2_006), sessions + 1);
        }));

        // Unconditional cleanup: interrupt B so the harness can join the dispatch loop.
        match client.ok(3_000, Request::Interrupt { session: b.clone() }) {
            Response::Interrupted { .. } => {}
            other => panic!("expected Interrupted, got {other:?}"),
        }
        client.wait_for(4_000, &b, |journal| {
            matches!(journal, JournalEvent::WorkspaceSnapshotted { .. })
        });

        if let Err(panic) = outcome {
            std::panic::resume_unwind(panic);
        }
    });
}
