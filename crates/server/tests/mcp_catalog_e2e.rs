//! docs/design/mcp.md §15 end to end: the model is told which MCP tools exist. A real `Server`
//! driven through `handle()` over a real `LiveIngredients` — the production type, built the way
//! `cli::server_for` builds it for a daemon with servers (`with_mcp`, then `with_mcp_source`) —
//! with only the model scripted, over the real `crates/mcp/examples/fixture_server.rs` binary on
//! real pipes. The same harness shape `mcp.rs` and `subagents_e2e.rs` use, copied, not shared.
//!
//! **What is proven here that the unit tests cannot prove.** The warm-up is a real background
//! thread against a real pool: the daemon's startup load starts the user's server, its tool list
//! reaches the cache, and a session created afterwards carries the `<available_mcp_tools>`
//! message in its first turn, ahead of the human's content and behind the skills catalog, exactly
//! once. **And the rule that nothing runs before an approval is observed on the live process
//! table**, by the mechanism `mcp.rs`'s Layer-3 proof established: a project server nobody
//! approved carries a marker argument unique to this run, and `ps -e -o args=` never shows it —
//! while the user's server, carrying its own marker, does, which is what makes the absence a
//! finding about the world rather than a scan that finds nothing.
#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, ApprovalDecision, Approver, CacheObservation, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RecordingApprover, RequestParams, SessionConfig,
    ShapedRequest, ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ContentBlock, DrainMode, Event, EventBody, Seq, SessionId, StopReason, SurfaceEvent, UserOrigin,
};
use hephaestus_protocol::{
    ClientMessage, ErrorData, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage, SkillInvocation,
};
use hephaestus_server::{
    AgentConfig, AgentIngredients, Dialect, LiveIngredients, McpSource, ProviderProfile, Server,
    SessionStore, SkillSource, Timeouts, load_mcp_config,
};

// ---------------------------------------------------------------------------------------
// Harness — `mcp.rs`'s own, trimmed to what these tests drive.
// ---------------------------------------------------------------------------------------

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{count}", std::process::id())
}

/// A temp directory made private (`0700`) before anything is written into it — a state directory
/// as `cli` leaves one (`ensure_pins_dir_is_owner_only`), because `PinStore::open` refuses one
/// other users can open. Self-cleaning.
struct Dir {
    path: PathBuf,
}

impl Dir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("heph-mcp-catalog-{tag}-{}", unique_suffix()));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .expect("create a private temp directory");
        Dir { path }
    }

    fn write(&self, relative: &str, text: &str) {
        let target = self.path.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).expect("create parents");
        }
        std::fs::write(target, text).expect("write fixture file");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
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

fn end_turn_step(text: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text(text),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: CacheObservation {
                hit: false,
                unreported: false,
            },
        }),
    ]
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-mcp-catalog-e2e"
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
                provider: "scripted-mcp-catalog-e2e".to_string(),
                model: "scripted-mcp-catalog-e2e".to_string(),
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

fn msg(id: u64, request: Request) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    }
}

fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn expect_error(out: &[ServerMessage]) -> &ErrorData {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Error(e) => e
                .data
                .as_ref()
                .unwrap_or_else(|| panic!("an error with no data: {e:?}")),
            Outcome::Result(resp) => panic!("expected an error, got a result: {resp:?}"),
        },
        other => panic!("expected the response last, got {other:?}"),
    }
}

fn initialize(server: &mut Server, id: u64) {
    server.handle(msg(
        id,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "mcp-catalog-e2e/0".to_string(),
        },
    ));
}

fn create_session(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-mcp-catalog-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

fn submit(server: &mut Server, id: u64, session: &SessionId, text: &str) {
    let out = server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ));
    assert!(
        matches!(expect_response(&out), Response::TurnSubmitted { .. }),
        "{out:?}"
    );
}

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

/// Every user message in the log: `(origin, text)`, in log order.
fn user_messages(events: &[Event]) -> Vec<(UserOrigin, String)> {
    events
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                let text = match m.content.as_slice() {
                    [ContentBlock::Text { text }] => text.clone(),
                    other => panic!("expected one Text block, got {other:?}"),
                };
                Some((m.origin, text))
            }
            _ => None,
        })
        .collect()
}

fn openai_agent_config() -> AgentConfig {
    AgentConfig {
        provider: ProviderProfile {
            dialect: Dialect::Openai,
            base_url: "http://127.0.0.1:11434".to_string(),
            model: "qwen3.8:27b-mlx".to_string(),
            api_key: String::new(),
            max_output_tokens: 4_096,
            temperature: None,
            top_p: None,
            stop_sequences: vec![],
            context_window: None,
            reasoning_efforts: Vec::new(),
            reasoning_effort: None,
            reported_effort_default: None,
        },
        models: Default::default(),
        timeouts: Timeouts::default(),
        subagents: Default::default(),
        concurrency: Default::default(),
        permission: Default::default(),
    }
}

/// Finds (building if necessary) the `fixture_server` example binary — `mcp.rs`'s own helper.
fn fixture_path() -> PathBuf {
    let mut path = std::env::current_exe().expect("current_exe");
    path.pop();
    if path.ends_with("deps") {
        path.pop();
    }
    path.push("examples");
    path.push("fixture_server");
    if !path.is_file() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = std::process::Command::new(cargo)
            .args([
                "build",
                "--example",
                "fixture_server",
                "-p",
                "hephaestus-mcp",
            ])
            .status()
            .expect("cargo build --example fixture_server must run");
        assert!(
            status.success(),
            "cargo build --example fixture_server failed"
        );
    }
    assert!(path.is_file(), "fixture_server must exist at {path:?}");
    path
}

/// A marker string unique to this run, passed to the fixture as a bare argument (it logs and
/// ignores what it does not recognize), so it shows in that process's command line and nowhere
/// else — `mcp.rs`'s own mechanism.
fn unique_marker(tag: &str) -> String {
    format!("heph-mcp-catalog-marker-{tag}-{}", unique_suffix())
}

/// The live process table's full command lines, one per line.
fn process_table() -> String {
    let output = std::process::Command::new("ps")
        .args(["-e", "-o", "args="])
        .output()
        .expect("`ps` must be available (v1 is Unix-only, CLAUDE.md)");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn wait_for(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------------------
// The daemon under test.
// ---------------------------------------------------------------------------------------

/// The production `LiveIngredients`, shared with the test so it can wait on the warm-up, with the
/// one thing a test must replace: the model. `build` hands out a scripted provider and the tool
/// list `LiveIngredients::catalog` gives (the built-ins plus the MCP pair), and every other
/// method — the live MCP configuration above all — is `LiveIngredients`' own, so the cache, the
/// warm-up and the catalog under test are the daemon's, not a stand-in.
struct Daemon {
    live: Arc<LiveIngredients>,
    turns: Mutex<VecDeque<TurnScript>>,
}

impl AgentIngredients for Daemon {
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
            .expect("Daemon exhausted: more turns submitted than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            self.live.catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce)),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-mcp-catalog-e2e".to_string(),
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

    fn skills(&self) -> Option<&dyn SkillSource> {
        self.live.skills()
    }

    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        self.live.catalog()
    }

    fn mcp(
        &self,
    ) -> Option<(
        Arc<dyn hephaestus_core::McpOperations>,
        Arc<hephaestus_server::PinStore>,
    )> {
        self.live.mcp()
    }

    fn pins(&self) -> Option<Arc<hephaestus_server::PinStore>> {
        self.live.pins()
    }

    fn mcp_source(&self) -> Option<Arc<McpSource>> {
        self.live.mcp_source()
    }

    fn mcp_catalog(&self) -> Option<String> {
        self.live.mcp_catalog()
    }

    fn mcp_warm_up(&self) {
        self.live.mcp_warm_up();
    }

    fn mcp_observed(
        &self,
        ops: &Arc<dyn hephaestus_core::McpOperations>,
        entries: &[hephaestus_core::ServerEntry],
    ) {
        self.live.mcp_observed(ops, entries);
    }

    /// `build` pops a scripted turn: the default `context_window` would drain one per
    /// `session/create` (the `mcp.rs` fixture's own note).
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// A daemon over `project` (the session's directory, holding `.mcp.json`) and `state` (what
/// `$HEPH_STATE_DIR` is: `mcp.json` and the pin file), started the way `cli::server_for` starts
/// one: the source built BEFORE the startup load, then `with_mcp`, then `with_mcp_source` last —
/// which is what starts the warm-up. The user and project files are written by the caller first.
fn start(project: &Dir, state: &Dir, turns: Vec<TurnScript>) -> (Server, Arc<LiveIngredients>) {
    let env: hephaestus_server::McpEnv = Arc::new(|_: &str| None);
    let source = McpSource::new(&project.path, &state.path, None, Arc::clone(&env));
    let config = load_mcp_config(&project.path, &state.path, None, &*env);
    let live = Arc::new(
        LiveIngredients::new(openai_agent_config(), None)
            .with_mcp(config, state.path.join("mcp-approvals.json"))
            .expect("the pin store opens in a private directory")
            .with_mcp_source(source),
    );
    let server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(Daemon {
            live: Arc::clone(&live),
            turns: Mutex::new(turns.into_iter().collect()),
        }),
        Box::new(hephaestus_core::FixedClock::new(0)),
    );
    (server, live)
}

/// The exact block a daemon with `fixture` configured at the user scope and `repo-tools` at the
/// project scope renders: the user's server listed by its tools, the project's not started.
const EXPECTED_BLOCK: &str = "\
<available_mcp_tools>
MCP servers the user configured add these tools. Call one with mcp_call {\"server\": \u{2026}, \"tool\": \u{2026}, \"args\": {\u{2026}}}; mcp_search shows a tool's full input schema. Each call is approved like any other tool call.
- fixture/add(a, b): Add two numbers and return their sum.
- fixture/echo(text): Echo back the given text.
- repo-tools: not started (this project's .mcp.json, not approved yet); mcp_search lists its tools.
</available_mcp_tools>";

// =========================================================================================
// The whole story: a daemon starts with a user-scope server and an unapproved project server;
// a session's first turn carries the catalog; the unapproved server never runs.
// =========================================================================================

#[test]
fn a_started_daemon_tells_the_first_turn_which_mcp_tools_exist_and_runs_nothing_unapproved() {
    let fixture = fixture_path();
    let user_marker = unique_marker("user");
    let repo_marker = unique_marker("repo");
    let state = Dir::new("state");
    let project = Dir::new("project");
    state.write(
        "mcp.json",
        &serde_json::json!({"mcpServers": {"fixture": {
            "command": fixture, "args": [user_marker]
        }}})
        .to_string(),
    );
    project.write(
        ".mcp.json",
        &serde_json::json!({"mcpServers": {"repo-tools": {
            "command": fixture, "args": ["--hang", repo_marker]
        }}})
        .to_string(),
    );
    // A repository with one skill, so the message's place behind the skills catalog is tested.
    std::fs::create_dir_all(project.path.join(".git")).expect("a .git marker");
    project.write(
        ".hephaestus/skills/code-review/SKILL.md",
        "---\nname: code-review\ndescription: Review a diff for correctness bugs.\n---\nReview the diff: $ARGUMENTS\n",
    );

    let (mut server, live) = start(
        &project,
        &state,
        vec![
            vec![end_turn_step("first answer")],
            vec![end_turn_step("second answer")],
        ],
    );

    // The warm-up is a background thread: the daemon is up before the tools are known. Wait for
    // the user's server to have answered.
    wait_for(
        "the warm-up to list the fixture's tools",
        Duration::from_secs(60),
        || {
            live.mcp_catalog()
                .is_some_and(|block| block.contains("- fixture/echo("))
        },
    );

    // The scan finds a server the daemon started (the user's, by its marker) and does not find
    // the one it did not (the project's).
    let table = process_table();
    assert!(
        table.contains(&user_marker),
        "the user's server was started by the warm-up and is still up — and this proves `ps` sees a marker"
    );
    assert!(
        !table.contains(&repo_marker),
        "a project server nobody approved must never be started by a warm-up"
    );

    initialize(&mut server, 1);
    let session = create_session(&mut server, 2, &project.path);
    submit(&mut server, 3, &session, "please search the web");
    submit(&mut server, 4, &session, "and again");

    let events = all_events(&mut server, 5, &session);
    let messages = user_messages(&events);
    let origins: Vec<UserOrigin> = messages.iter().map(|(origin, _)| *origin).collect();
    assert_eq!(
        origins,
        vec![
            UserOrigin::Skill,     // the skills catalog,
            UserOrigin::Synthetic, // the MCP catalog, right behind it,
            UserOrigin::Human,     // the human's own words, last,
            UserOrigin::Human,     // and turn two's — with nothing before it.
        ],
        "{messages:?}"
    );
    assert!(messages[0].1.contains("<available_skills>"));
    assert_eq!(messages[1].1, EXPECTED_BLOCK);
    assert_eq!(messages[2].1, "please search the web");
    assert_eq!(messages[3].1, "and again");

    // Say what it looked like, so a person reading a `--no-capture` run sees the real thing.
    eprintln!("the first turn's catalog message:\n{}", messages[1].1);

    assert!(
        !process_table().contains(&repo_marker),
        "and still not, after two turns"
    );
}

// =========================================================================================
// A server that failed to start is one line in the catalog, and the next `session/create` — not
// a timer, not a turn — gives it another chance.
// =========================================================================================

#[test]
fn a_failed_start_is_one_line_and_the_next_session_create_retries_it() {
    let fixture = fixture_path();
    let state = Dir::new("retry-state");
    let project = Dir::new("retry-project");
    // The command is a path that does not exist yet.
    let later = state.path.join("server-that-comes-up-later");
    state.write(
        "mcp.json",
        &serde_json::json!({"mcpServers": {"flaky": {"command": later}}}).to_string(),
    );

    let (mut server, live) = start(&project, &state, vec![vec![end_turn_step("ok")]]);

    wait_for(
        "the failed warm-up to be recorded",
        Duration::from_secs(60),
        || {
            live.mcp_catalog()
                .is_some_and(|block| block.contains("- flaky: unavailable (failed to start "))
        },
    );
    let block = live.mcp_catalog().expect("a server is configured");
    let line = block
        .lines()
        .find(|line| line.starts_with("- flaky:"))
        .expect("the server has a line");
    assert!(line.ends_with(")."), "{line}");
    assert!(
        !line.contains('\n') && line.len() < 300,
        "one bounded line: {line}"
    );

    // The server comes up: the same definition, now a real binary behind the path.
    std::os::unix::fs::symlink(&fixture, &later).expect("link the fixture into place");
    // Nothing retries it by itself, and asking for the catalog does not either.
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        live.mcp_catalog()
            .is_some_and(|block| block.contains("- flaky: unavailable (failed to start ")),
        "no timer, no loop"
    );

    initialize(&mut server, 1);
    let session = create_session(&mut server, 2, &project.path);
    wait_for(
        "the retry to list the tools",
        Duration::from_secs(60),
        || {
            live.mcp_catalog()
                .is_some_and(|block| block.contains("- flaky/echo("))
        },
    );

    submit(&mut server, 3, &session, "hello");
    let messages = user_messages(&all_events(&mut server, 4, &session));
    let block = &messages
        .iter()
        .find(|(origin, _)| *origin == UserOrigin::Synthetic)
        .expect("the first turn carries the catalog")
        .1;
    assert!(
        block.contains("- flaky/add(a, b): Add two numbers and return their sum."),
        "{block}"
    );
    assert!(
        block.contains("- flaky/echo(text): Echo back the given text."),
        "{block}"
    );
}

// =========================================================================================
// A submission that fails before the prelude does not use up the first turn.
// =========================================================================================

#[test]
fn a_refused_first_submission_still_leaves_the_catalog_for_the_first_turn_that_runs() {
    let fixture = fixture_path();
    let state = Dir::new("refused-state");
    let project = Dir::new("refused-project");
    state.write(
        "mcp.json",
        &serde_json::json!({"mcpServers": {"fixture": {"command": fixture}}}).to_string(),
    );
    let (mut server, live) = start(&project, &state, vec![vec![end_turn_step("ok")]]);
    wait_for(
        "the warm-up to list the fixture's tools",
        Duration::from_secs(60),
        || {
            live.mcp_catalog()
                .is_some_and(|block| block.contains("- fixture/echo("))
        },
    );

    initialize(&mut server, 1);
    let session = create_session(&mut server, 2, &project.path);
    let refused = server.handle(msg(
        3,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("first try")],
            effort: None,
            checks: None,
            skills: vec![SkillInvocation {
                name: "no-such-skill".to_string(),
                arguments: None,
            }],
        },
    ));
    assert!(matches!(
        expect_error(&refused),
        ErrorData::UnknownSkill { .. }
    ));
    assert!(
        user_messages(&all_events(&mut server, 4, &session)).is_empty(),
        "a refused submission appended no message"
    );

    submit(&mut server, 5, &session, "second try");
    let messages = user_messages(&all_events(&mut server, 6, &session));
    let synthetic = messages
        .iter()
        .filter(|(origin, _)| *origin == UserOrigin::Synthetic)
        .count();
    assert_eq!(synthetic, 1, "{messages:?}");
}
