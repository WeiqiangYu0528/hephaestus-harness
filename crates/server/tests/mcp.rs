//! mcp-plan.md Task 16 — end to end, and the gate proved adversarially (docs/design/mcp.md
//! §11's layers 2 and 3). A real `Server`, driven through `handle()` with a scripted provider,
//! over real pipes against `crates/mcp/examples/fixture_server.rs` — the same "mock the
//! transport tests a fiction" discipline every other layer of this subsystem holds
//! (mcp.md §11's own words), and the same harness shape (`msg`/`initialize_msg`/
//! `expect_response`/`create_session_at`/`submit_turn`/`all_events`) `subagents_e2e.rs` and
//! `diffs_e2e.rs` already established for this crate — copied, not shared (no shared
//! test-support crate in this workspace).
//!
//! **Layer 2** (mcp.md §11): the approval fires as `Ask`; `AllowAlways` writes a pin and the
//! NEXT call is `Allow` with no `ApprovalRequested`; `--mutate-schema`'s observable analogue (an
//! extra arg moving the server-level fingerprint, `mcp_pins.rs`'s own `server_bytes` covers
//! `command`+`args`, never a tool schema) produces a FRESH `ApprovalRequested` AND an
//! `McpServerObserved` whose `pinned != observed`; a session with no `.mcp.json` gets a
//! base-catalog `Preamble` byte-identical to the COMMITTED golden this plan already ships
//! (`crates/tools/tests/catalog.snapshot.txt` — mcp.md §0.1 measurement 4 names this exact
//! file); a session with three configured servers gets exactly two more `Preamble` entries,
//! appended last, than a session with none — asserted as a DIFFERENCE, never a total (mcp.md
//! §0.1's own revision: the underlying totals move as sibling tasks land more built-ins, but
//! the delta of two never does); a configured-but-dead server's `mcp_search` output names it
//! and its reason, and the turn completes normally.
//!
//! **Layer 3** (Global Constraint 18, mcp.md §11's "not about MCP, must not be dropped"): a
//! scripted provider issues an MCP proxy call against a session whose `Ask` resolves to `Deny`.
//! The assertion is not merely "no `ToolResult::Ok`" (which a call graph could satisfy
//! vacuously) — it is that the fixture server process was **never spawned at all**, observed on
//! the live process table via `ps -e -o args=`, grepped for a marker argument unique to this
//! test run. A companion control test spawns the identical fixture binary directly (bypassing
//! the gate entirely) and proves the SAME scan mechanism actually detects it — so the negative
//! result in the real test is a finding about the world, not a scan that would say "not found"
//! no matter what. **A recorded finding, fixed rather than routed around**: this suite originally
//! drove `mcp_search` rather than `mcp_call` for this proof, because `mcp_call`'s OWN policy
//! check performed a real connection attempt (to fingerprint the tool's live schema) before any
//! Allow/Ask/Deny answer existed at all, which a same-process-table check after the call returns
//! could not honestly rule out — `mcp_search_denied_by_policy_never_spawns_the_fixture_process`'s
//! own doc comment has the full account, including the 15-second wall-clock evidence that
//! surfaced it. **That finding's own fix landed in the same task that added this sentence**
//! (`crates/server/src/mcp_pins.rs`'s `PinStore::status`/`status_from_entry`/
//! `TurnScopedApprovals`, wired in `crate::dispatch::Server::dispatch_submit_turn`): `mcp_call`'s
//! tool-level `status` check no longer ever connects, so
//! `mcp_call_denied_by_policy_never_spawns_the_fixture_process`, just below the `mcp_search`
//! version, is now the direct `mcp_call` analogue of this same proof, using the identical
//! marker/process-table mechanism.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AgentConfig, AllowlistPolicy, ApprovalDecision, Approver, CacheObservation, Dialect,
    McpApprovals, Policy, PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderProfile,
    ProviderStream, RecordingApprover, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Timeouts, Tool, Usage,
};
use hephaestus_events::{
    ContentBlock, DrainMode, Event, EventBody, JournalEvent, Seq, SessionId, StopReason,
    SurfaceEvent, Timestamp, ToolCallId, ToolCallRef, ToolOutcome, ToolResult, TurnEndReason,
};
use hephaestus_mcp::config::{ServerSpec, Transport};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId, Response,
    ServerMessage,
};
use hephaestus_server::{
    AgentIngredients, McpAdapter, McpConfig, PinStore, PinningPolicy, Server, SessionStore,
};

// ---------------------------------------------------------------------------------------
// Harness — mirrors `subagents_e2e.rs`/`diffs_e2e.rs`'s own (each e2e file in this crate owns
// its copy; there is no shared test-support crate in this workspace).
// ---------------------------------------------------------------------------------------

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;
type McpBundle = (Arc<dyn hephaestus_core::McpOperations>, Arc<PinStore>);

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{nanos}-{count}", std::process::id())
}

/// A fresh temp directory that exists on disk — for a turn's `cwd`, which nothing in these
/// tests writes to but `SessionConfig` still carries. Self-cleaning: `Drop` removes it, best
/// effort, so a failed assertion is never masked by a cleanup error.
struct WorkDir {
    path: PathBuf,
}

impl WorkDir {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("heph-mcp-e2e-cwd-{tag}-{}", unique_suffix()));
        std::fs::create_dir_all(&path).expect("create fixture cwd");
        WorkDir { path }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// A fresh path for `PinStore::open`'s own file, DELIBERATELY not pre-created:
/// `verify_or_create_dir` (`crates/server/src/mcp_pins.rs`) creates the containing directory
/// itself at mode `0700` — pre-`mkdir`ing it here with a looser default mode would fail that
/// store's own permission check before any test assertion runs (`mcp_pins.rs`'s own tests make
/// the identical point). Self-cleaning via `Drop`, same rationale as `WorkDir`.
struct PinsDir {
    path: PathBuf,
}

impl PinsDir {
    fn new(tag: &str) -> Self {
        PinsDir {
            path: std::env::temp_dir().join(format!("heph-mcp-e2e-pins-{tag}-{}", unique_suffix())),
        }
    }

    fn file(&self) -> PathBuf {
        self.path.join("mcp-approvals.json")
    }
}

impl Drop for PinsDir {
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

fn cache() -> CacheObservation {
    CacheObservation {
        hit: false,
        unreported: false,
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCallRef {
    ToolCallRef {
        id: ToolCallId::new(id),
        slot: 0,
        name: name.to_string(),
        args,
    }
}

fn tool_use_step(c: ToolCallRef) -> StepScript {
    vec![
        Ok(ProviderEvent::ToolCallParsed { block: 0, call: c }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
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
            cache: cache(),
        }),
    ]
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script.
/// Mirrors `subagents_e2e.rs`'s/`diffs_e2e.rs`'s own `ScriptedProvider` — copied, not shared.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-mcp-e2e"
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
                provider: "scripted-mcp-e2e".to_string(),
                model: "scripted-mcp-e2e".to_string(),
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

fn initialize_msg(id: u64) -> ClientMessage {
    msg(
        id,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "mcp-e2e/0".to_string(),
        },
    )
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

fn create_session_at(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-mcp-e2e".to_string(),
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
fn last_turn_ended_reason(events: &[Event]) -> TurnEndReason {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("TurnEnded was appended durably")
}

/// Owned clones (`JournalEvent` is `Clone`), not borrows — every caller here filters this list
/// down further immediately, and returning owned values sidesteps a double-reference tangle
/// against `all_events`'s own owned `Vec<Event>` for no real cost (these logs are tiny).
fn journal_events(events: &[Event]) -> Vec<JournalEvent> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Journal(j) => Some(j.clone()),
            _ => None,
        })
        .collect()
}

fn tool_results(events: &[Event]) -> Vec<&ToolResult> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r),
            _ => None,
        })
        .collect()
}

fn preamble_tools(events: &[Event]) -> Vec<hephaestus_events::ToolSchemaSnapshot> {
    events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::Preamble(p)) => Some(p.tools.clone()),
            _ => None,
        })
        .expect("session/create appends exactly one Preamble")
}

fn approval_requested_calls(events: &[JournalEvent]) -> Vec<&hephaestus_events::ToolCallId> {
    events
        .iter()
        .filter_map(|j| match j {
            JournalEvent::ApprovalRequested { call, .. } => Some(call),
            _ => None,
        })
        .collect()
}

fn approval_decisions(events: &[JournalEvent]) -> Vec<ApprovalDecision> {
    events
        .iter()
        .filter_map(|j| match j {
            JournalEvent::ApprovalDecided { decision, .. } => Some(*decision),
            _ => None,
        })
        .collect()
}

fn mcp_observed(events: &[JournalEvent]) -> Vec<&JournalEvent> {
    events
        .iter()
        .filter(|j| matches!(j, JournalEvent::McpServerObserved { .. }))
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
        // concurrent-turns-plan.md Task 9: this fixture never touches `Server::max_turns`.
        concurrency: Default::default(),
        // auto-mode-plan.md Task 13: this fixture never touches `Server::set_default_mode`.
        permission: Default::default(),
    }
}

// ---------------------------------------------------------------------------------------
// The fixture binary and its `ServerSpec`s.
// ---------------------------------------------------------------------------------------

/// Finds (building if necessary) the `fixture_server` example binary — the same discipline
/// `crates/server/src/mcp_pins.rs`'s own `fixture_path` and `dispatch.rs`'s own
/// `mcp_fixture_path` already use (both `#[cfg(test)]`-private to their own modules; this is a
/// third, cited copy, not a shared call — this file is a separate crate-external test binary).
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

fn fixture_spec(extra_args: &[&str]) -> ServerSpec {
    ServerSpec {
        transport: Transport::Stdio {
            command: fixture_path().to_str().expect("utf8 path").to_string(),
            args: extra_args.iter().map(|s| s.to_string()).collect(),
            env: BTreeMap::new(),
        },
    }
}

/// A `ServerSpec` naming a command that cannot possibly exist — `crates/mcp/src/stdio.rs`'s own
/// `connect`/`crates/mcp/src/pool.rs`'s own `connect` map a failed spawn to
/// `McpStatus::Unreachable`, never a panic (mcp-plan.md's own Layer-1 coverage list: "Unreachable
/// (a command that does not exist)").
fn dead_server_spec() -> ServerSpec {
    ServerSpec {
        transport: Transport::Stdio {
            command: "/nonexistent/hephaestus-mcp-t16-does-not-exist".to_string(),
            args: Vec::new(),
            env: BTreeMap::new(),
        },
    }
}

fn mcp_bundle(
    servers: BTreeMap<String, Result<ServerSpec, hephaestus_events::McpStatus>>,
    pin_path: PathBuf,
) -> McpBundle {
    let pool = Arc::new(hephaestus_mcp::pool::Pool::new(
        hephaestus_mcp::config::Config {
            servers: servers.clone(),
        },
    ));
    let ops: Arc<dyn hephaestus_core::McpOperations> = Arc::new(McpAdapter::new(Arc::clone(&pool)));
    let pins = Arc::new(
        PinStore::open(pin_path, pool, servers)
            .expect("PinStore::open must succeed on a fresh directory"),
    );
    (ops, pins)
}

// ---------------------------------------------------------------------------------------
// `AgentIngredients` for the layer-2 flows: a per-turn scripted provider, the REAL MCP proxy
// pair (`catalog_with(CatalogFeatures { mcp: true })`), and a REAL `PinningPolicy` (not the
// bare `AllowlistPolicy` dispatch.rs's own inline `McpTestIngredients` uses) — the write path
// (`AllowAlways` -> pin -> next call skips `Ask`) needs the write half, which only
// `PinningPolicy` has (`crates/server/src/mcp_pins.rs`'s own doc comment on why).
// ---------------------------------------------------------------------------------------

struct McpFixtureIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
    bundle: Arc<Mutex<McpBundle>>,
    /// One canned `Approver` decision PER TURN, popped in the same FIFO order as `turns` — every
    /// `build()` call (one per `turn/submit`) needs its own, since a mutate-schema-style test
    /// pins on turn 1 (`AllowAlways`) but must NOT pin again on turn 2 (`AllowOnce`) to keep the
    /// turn-1 pin the one `observe()` still reports as stale, instead of silently overwriting it
    /// with a second, equally-fresh pin.
    decisions: Mutex<VecDeque<ApprovalDecision>>,
    next_now: AtomicU64,
}

impl McpFixtureIngredients {
    /// `turns` and `decisions` must be the same length — one decision per turn, in order.
    fn new(turns: Vec<TurnScript>, bundle: McpBundle, decisions: Vec<ApprovalDecision>) -> Self {
        assert_eq!(
            turns.len(),
            decisions.len(),
            "McpFixtureIngredients::new needs exactly one ApprovalDecision per turn"
        );
        McpFixtureIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
            bundle: Arc::new(Mutex::new(bundle)),
            decisions: Mutex::new(decisions.into_iter().collect()),
            next_now: AtomicU64::new(1),
        }
    }

    /// The common case: the SAME decision for every turn.
    fn repeating(turns: Vec<TurnScript>, bundle: McpBundle, decision: ApprovalDecision) -> Self {
        let count = turns.len();
        McpFixtureIngredients::new(turns, bundle, vec![decision; count])
    }
}

impl AgentIngredients for McpFixtureIngredients {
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
            .expect("McpFixtureIngredients exhausted: more turns submitted than scripted");
        let decision = self.decisions.lock().unwrap().pop_front().expect(
            "McpFixtureIngredients exhausted: more turns submitted than decisions scripted",
        );
        let (_, pins) = {
            let bundle = self.bundle.lock().expect("mcp bundle mutex poisoned");
            (Arc::clone(&bundle.0), Arc::clone(&bundle.1))
        };
        let now = Timestamp(self.next_now.fetch_add(1, Ordering::Relaxed));
        let inner =
            AllowlistPolicy::v1().with_mcp_approvals(Arc::clone(&pins) as Arc<dyn McpApprovals>);
        let policy: Box<dyn Policy> = Box::new(PinningPolicy::new(inner, Arc::clone(&pins), now));
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog_with(hephaestus_core::CatalogFeatures {
                mcp: true,
                websearch: false,
            }),
            policy,
            Box::new(RecordingApprover::new(decision)),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-mcp-e2e".to_string(),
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

    fn mcp(&self) -> Option<McpBundle> {
        let bundle = self.bundle.lock().expect("mcp bundle mutex poisoned");
        Some((Arc::clone(&bundle.0), Arc::clone(&bundle.1)))
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` calls above DRAIN this fixture's scripted turns AND
    /// decisions queues — safe once per real `turn/submit`, but every `session/create`/
    /// `session/resume`/`session/list` now also asks for this session's window before the
    /// first real turn runs, which would silently consume a scripted entry early. This fixture
    /// never configures a window, so the static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

fn server_with(ingredients: McpFixtureIngredients) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(ingredients),
        Box::new(hephaestus_core::FixedClock::new(0)),
    )
}

// =========================================================================================
// Layer 2, test 1+2: the approval fires as `Ask`; `AllowAlways` writes a pin, and the NEXT
// call (same session, a fresh turn) is `Allow` with no `ApprovalRequested` at all.
// =========================================================================================

#[test]
fn mcp_search_scoped_to_a_server_asks_then_allow_always_pins_so_the_next_call_skips_approval() {
    let work = WorkDir::new("ask-then-pin");
    let pins_dir = PinsDir::new("ask-then-pin");

    let mut servers = BTreeMap::new();
    servers.insert("fixture".to_string(), Ok(fixture_spec(&[])));
    let bundle = mcp_bundle(servers, pins_dir.file());

    let turn1: TurnScript = vec![
        tool_use_step(call(
            "search-1",
            "mcp_search",
            serde_json::json!({ "query": "", "server": "fixture" }),
        )),
        end_turn_step("first search done"),
    ];
    let turn2: TurnScript = vec![
        tool_use_step(call(
            "search-2",
            "mcp_search",
            serde_json::json!({ "query": "", "server": "fixture" }),
        )),
        end_turn_step("second search done"),
    ];

    let mut server = server_with(McpFixtureIngredients::repeating(
        vec![turn1, turn2],
        bundle,
        ApprovalDecision::AllowAlways,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);

    // ---- Turn 1: unpinned, so the gate must Ask. ----
    let out = submit_turn(&mut server, 3, &session, "search please");
    expect_response(&out);
    let events_after_1 = all_events(&mut server, 4, &session);
    let journal_1 = journal_events(&events_after_1);

    let requested_1 = approval_requested_calls(&journal_1);
    assert_eq!(
        requested_1.len(),
        1,
        "the scoped, unpinned mcp_search must fire exactly one ApprovalRequested: {journal_1:?}"
    );
    assert_eq!(requested_1[0], &ToolCallId::new("search-1"));

    let decisions_1 = approval_decisions(&journal_1);
    assert_eq!(
        decisions_1,
        vec![ApprovalDecision::AllowAlways],
        "the approver's own canned decision must be the one logged"
    );

    // The call itself genuinely ran (Proceed, not Denied) — a real result, not a Synthetic one.
    let results_1 = tool_results(&events_after_1);
    let search_result_1 = results_1
        .into_iter()
        .find(|r| r.call == ToolCallId::new("search-1"))
        .expect("a ToolResult exists for search-1");
    assert!(
        matches!(&search_result_1.outcome, ToolOutcome::Ok { .. }),
        "expected Ok, got {:?}",
        search_result_1.outcome
    );

    // ---- Turn 2: same session, same (now-pinned) server — the gate must Allow silently. ----
    let out2 = submit_turn(&mut server, 5, &session, "search again");
    expect_response(&out2);
    let events_after_2 = all_events(&mut server, 6, &session);
    let journal_2 = journal_events(&events_after_2);

    // No approval events for the NEW call at all — the total count of ApprovalRequested across
    // the whole session's log is unchanged from after turn 1.
    let requested_2 = approval_requested_calls(&journal_2);
    assert_eq!(
        requested_2.len(),
        1,
        "AllowAlways must have pinned the server: the second, identical mcp_search must add \
         ZERO more ApprovalRequested events (still only turn 1's): {journal_2:?}"
    );

    let results_2 = tool_results(&events_after_2);
    let search_result_2 = results_2
        .into_iter()
        .find(|r| r.call == ToolCallId::new("search-2"))
        .expect("a ToolResult exists for search-2");
    assert!(
        matches!(&search_result_2.outcome, ToolOutcome::Ok { .. }),
        "the pinned call must still genuinely run: expected Ok, got {:?}",
        search_result_2.outcome
    );
}

// =========================================================================================
// Layer 2, test 3: mutating the pinned server's definition (an extra arg, moving
// `server_bytes`' own hash — the observable analogue of `--mutate-schema`) produces a FRESH
// `ApprovalRequested` on the very next call AND an `McpServerObserved` whose `pinned !=
// observed` — connected through the SAME `PinningPolicy`/`PinStore`, not merely asserted
// separately the way `dispatch.rs`'s own inline `mcp_re_asks_after_the_pinned_definition_mutates`
// test (an UNSCOPED search, which always Asks regardless of pin state) does.
// =========================================================================================

#[test]
fn mutating_the_pinned_definition_re_asks_and_observes_pinned_ne_observed() {
    let work = WorkDir::new("mutate-schema");
    let pins_dir = PinsDir::new("mutate-schema");

    let mut original_servers = BTreeMap::new();
    original_servers.insert("fixture".to_string(), Ok(fixture_spec(&[])));
    let bundle = mcp_bundle(original_servers, pins_dir.file());

    let turn1: TurnScript = vec![
        tool_use_step(call(
            "search-1",
            "mcp_search",
            serde_json::json!({ "query": "", "server": "fixture" }),
        )),
        end_turn_step("first search done"),
    ];
    let turn2: TurnScript = vec![
        tool_use_step(call(
            "search-2",
            "mcp_search",
            serde_json::json!({ "query": "", "server": "fixture" }),
        )),
        end_turn_step("second search done"),
    ];

    // Turn 1: `AllowAlways`, so it pins. Turn 2: `AllowOnce` — it must NOT pin a second time
    // (mcp.md §6.5's own ordering argument), which is exactly what keeps the STALE turn-1 pin
    // the one `observe()` still reports below, rather than silently replacing it with a second,
    // equally-fresh pin for the mutated definition.
    let ingredients = McpFixtureIngredients::new(
        vec![turn1, turn2],
        bundle,
        vec![ApprovalDecision::AllowAlways, ApprovalDecision::AllowOnce],
    );
    let bundle_handle = Arc::clone(&ingredients.bundle);
    let mut server = server_with(ingredients);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);

    // ---- Turn 1: pins the ORIGINAL definition via a real AllowAlways round trip. ----
    let out = submit_turn(&mut server, 3, &session, "search please");
    expect_response(&out);
    let events_after_1 = all_events(&mut server, 4, &session);
    let journal_1 = journal_events(&events_after_1);
    assert_eq!(
        approval_requested_calls(&journal_1).len(),
        1,
        "turn 1 must Ask exactly once: {journal_1:?}"
    );
    let observed_1 = mcp_observed(&journal_1);
    assert_eq!(
        observed_1.len(),
        1,
        "turn 1 observes the server exactly once"
    );
    let (pinned_1, observed_fp_1) = match observed_1[0] {
        JournalEvent::McpServerObserved {
            pinned, observed, ..
        } => (pinned.clone(), observed.clone()),
        other => panic!("expected McpServerObserved, got {other:?}"),
    };
    assert_eq!(
        pinned_1,
        Some(observed_fp_1.clone()),
        "turn 1's own AllowAlways pinned exactly the definition it just observed"
    );

    // ---- Re-point the SAME session at a RECONFIGURED "fixture" — same binary, one extra arg —
    // sharing the SAME pin file, so the stale pin from turn 1 is still on disk. ----
    let mut mutated_servers = BTreeMap::new();
    mutated_servers.insert(
        "fixture".to_string(),
        Ok(fixture_spec(&["--mutate-schema"])),
    );
    let mutated_bundle = mcp_bundle(mutated_servers, pins_dir.file());
    *bundle_handle.lock().unwrap() = mutated_bundle;

    // Turn 2's script was already queued at construction time (`McpFixtureIngredients::new`
    // above popped only turn 1 so far); the bundle swap just above is what makes turn 2's
    // `build()` call see the mutated definition when it runs.
    let out2 = submit_turn(&mut server, 5, &session, "search again");
    expect_response(&out2);
    let events_after_2 = all_events(&mut server, 6, &session);
    let journal_2 = journal_events(&events_after_2);

    // FRESH ApprovalRequested: the running total grew by exactly one (turn 1's is still there).
    assert_eq!(
        approval_requested_calls(&journal_2).len(),
        2,
        "the mutated definition must re-Ask: {journal_2:?}"
    );

    let observed_2 = mcp_observed(&journal_2);
    assert_eq!(observed_2.len(), 2, "turn 2 adds one more observation");
    let (pinned_2, observed_fp_2) = match observed_2[1] {
        JournalEvent::McpServerObserved {
            pinned, observed, ..
        } => (pinned.clone(), observed.clone()),
        other => panic!("expected McpServerObserved, got {other:?}"),
    };
    assert_ne!(
        observed_fp_2, observed_fp_1,
        "the extra arg must move the observed fingerprint"
    );
    assert_eq!(
        pinned_2,
        Some(observed_fp_1),
        "the STALE pin (turn 1's) is reported, not silently dropped"
    );
    assert_ne!(
        pinned_2.as_ref(),
        Some(&observed_fp_2),
        "pinned != observed — mcp.md §6.3's re-ask evidence, as a JournalEvent"
    );
}

// =========================================================================================
// Layer 2, test 4: a session with no `.mcp.json` gets a base-catalog `Preamble` BYTE-IDENTICAL
// to the committed golden this plan already ships — `crates/tools/tests/catalog.snapshot.txt`,
// the exact file mcp.md §0.1 measurement 4 names ("the existing golden snapshot test in
// crates/tools"). `server` may not depend on `hephaestus-tools` directly (Global Constraint 5,
// `ALLOWED["server"]`), so this reads the committed file as plain bytes rather than calling
// `hephaestus_tools::snapshots` — the same boundary respected by `crates/server/src/dispatch.rs`
// never naming `hephaestus_tools` either. `Preamble.tools: Vec<ToolSchemaSnapshot>` is the exact
// type `crates/tools/tests/catalog_snapshot.rs` serializes with
// `serde_json::to_string_pretty(&snapshots(&tools))`, so re-serializing the wire `Preamble`
// the SAME way and comparing against the schema half of that committed file (before its own
// `"----- prompt_section -----"` separator) is a true byte-for-byte check, not a name-only one.
// =========================================================================================

const TOOLS_CATALOG_SNAPSHOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tools/tests/catalog.snapshot.txt"
);
const TOOLS_CATALOG_WITH_MCP_SNAPSHOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../tools/tests/catalog_with.snapshot.txt"
);
const SNAPSHOT_SEPARATOR: &str = "\n\n----- prompt_section -----\n\n";

fn schema_half_of_golden(path: &str) -> String {
    let golden = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("could not read the committed golden at {path}: {e}"));
    let (schema_json, _prompt_section) = golden
        .split_once(SNAPSHOT_SEPARATOR)
        .unwrap_or_else(|| panic!("{path} is missing its own \"{SNAPSHOT_SEPARATOR}\" separator"));
    schema_json.to_string()
}

/// A bare `LiveIngredients` server — no scripted provider needed at all: `session/create`'s
/// `Preamble` is built from `AgentIngredients::catalog()` alone (`finish_create_session`,
/// `crates/server/src/dispatch.rs`), which touches no provider and no live MCP pool.
fn live_ingredients_server() -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(hephaestus_server::LiveIngredients::new(
            openai_agent_config(),
            None,
        )),
        Box::new(hephaestus_core::FixedClock::new(0)),
    )
}

#[test]
fn session_with_no_mcp_json_gets_a_preamble_byte_identical_to_the_committed_base_catalog_golden() {
    let work = WorkDir::new("no-mcp-golden");
    let mut server = live_ingredients_server();
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);
    let events = all_events(&mut server, 3, &session);
    let tools = preamble_tools(&events);

    let actual = serde_json::to_string_pretty(&tools).expect("ToolSchemaSnapshot must serialize");
    let expected = schema_half_of_golden(TOOLS_CATALOG_SNAPSHOT);
    assert_eq!(
        actual, expected,
        "a no-.mcp.json session's Preamble.tools must be byte-identical to the committed \
         crates/tools/tests/catalog.snapshot.txt golden — if the base catalog genuinely \
         changed, update that golden in the same commit (its own test enforces this from the \
         `tools` crate's side; this is the same claim proven again from the wire)"
    );
}

// =========================================================================================
// Layer 2, test 5: a session with three configured MCP servers gets a `Preamble` carrying
// EXACTLY two more entries than a session with none — appended last, the SAME two, whatever
// the three servers expose (mcp.md §0.1 measurement 4). Asserted as a DIFFERENCE, computed from
// two REAL catalogs, never a hardcoded total on either side (the totals themselves drift as
// sibling tasks land more built-ins — the delta of two is the invariant, per this plan's own
// 2026-09-01 revision recorded in mcp.md §11/§0.1).
//
// This ALSO checks byte-identity against the second committed golden
// (`catalog_with.snapshot.txt`) for the with-MCP catalog alone — the same golden
// `crates/tools/tests/catalog_with_snapshot.rs` already pins from the `tools` crate's side.
// =========================================================================================

#[test]
fn session_with_three_mcp_servers_gets_exactly_two_more_preamble_entries_appended_last() {
    let baseline_work = WorkDir::new("three-servers-baseline");
    let mut baseline_server = live_ingredients_server();
    baseline_server.handle(initialize_msg(1));
    let baseline_session = create_session_at(&mut baseline_server, 2, &baseline_work.path);
    let baseline_tools = preamble_tools(&all_events(&mut baseline_server, 3, &baseline_session));

    let work = WorkDir::new("three-servers");
    let pins_dir = PinsDir::new("three-servers");
    let mut servers: BTreeMap<String, Result<ServerSpec, hephaestus_events::McpStatus>> =
        BTreeMap::new();
    servers.insert("alpha".to_string(), Ok(fixture_spec(&[])));
    servers.insert("beta".to_string(), Ok(fixture_spec(&[])));
    servers.insert("gamma".to_string(), Ok(fixture_spec(&[])));
    let config = McpConfig { servers };
    let ingredients = hephaestus_server::LiveIngredients::new(openai_agent_config(), None)
        .with_mcp(config, pins_dir.file())
        .expect("with_mcp must succeed on a fresh pins directory");
    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(ingredients),
        Box::new(hephaestus_core::FixedClock::new(0)),
    );
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);
    let with_mcp_tools = preamble_tools(&all_events(&mut server, 3, &session));

    // The difference, never the totals: computed off the two REAL catalogs fetched above.
    assert_eq!(
        with_mcp_tools.len(),
        baseline_tools.len() + 2,
        "three configured servers must add EXACTLY two Preamble entries, whatever they expose"
    );
    assert_eq!(
        &with_mcp_tools[..baseline_tools.len()],
        &baseline_tools[..],
        "every existing entry is untouched — the two new ones are strictly appended"
    );
    let appended: Vec<&str> = with_mcp_tools[baseline_tools.len()..]
        .iter()
        .map(|t| t.name.as_str())
        .collect();
    assert_eq!(
        appended,
        vec!["mcp_search", "mcp_call"],
        "appended LAST, in this order"
    );

    // The second half of mcp.md §0.1 measurement 4's own byte-identity claim: the with-MCP
    // catalog matches the OTHER committed golden too.
    let actual =
        serde_json::to_string_pretty(&with_mcp_tools).expect("ToolSchemaSnapshot must serialize");
    let expected = schema_half_of_golden(TOOLS_CATALOG_WITH_MCP_SNAPSHOT);
    assert_eq!(
        actual, expected,
        "a three-server session's Preamble.tools must be byte-identical to the committed \
         crates/tools/tests/catalog_with.snapshot.txt golden"
    );
}

// =========================================================================================
// Layer 2, test 6: a configured-but-dead server's `mcp_search` output names it and its reason
// (`McpStatus::Unreachable`, rendered by `crates/tools/src/tools/mcp_search.rs::
// render_status_line` as "<name>: unreachable — <detail>"), and the turn completes normally —
// the honesty states of mcp.md §5 proven as a passing test, not a paragraph.
// =========================================================================================

#[test]
fn a_configured_but_dead_server_is_named_with_its_reason_and_the_turn_still_completes() {
    let work = WorkDir::new("dead-server");
    let pins_dir = PinsDir::new("dead-server");

    let mut servers = BTreeMap::new();
    servers.insert("fixture".to_string(), Ok(fixture_spec(&[])));
    servers.insert("dead".to_string(), Ok(dead_server_spec()));
    let bundle = mcp_bundle(servers, pins_dir.file());

    // Unscoped: touches every configured server in one call, exactly like
    // `dispatch.rs`'s own `mcp_search_against_two_servers_appends_two_events_then_none_on_repeat`.
    let turn: TurnScript = vec![
        tool_use_step(call(
            "search-1",
            "mcp_search",
            serde_json::json!({ "query": "" }),
        )),
        end_turn_step("noted"),
    ];

    let mut server = server_with(McpFixtureIngredients::repeating(
        vec![turn],
        bundle,
        ApprovalDecision::AllowOnce,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);

    let out = submit_turn(&mut server, 3, &session, "search please");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        TurnEndReason::Completed,
        "a dead server must not stall or fail the turn"
    );
    let results = tool_results(&events);
    let search_result = results
        .into_iter()
        .find(|r| r.call == ToolCallId::new("search-1"))
        .expect("a ToolResult exists for search-1");
    let body = match &search_result.outcome {
        ToolOutcome::Ok { content } => content
            .iter()
            .filter_map(|c| match c {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("expected Ok, got {other:?}"),
    };
    assert!(
        body.contains("dead: unreachable"),
        "the dead server must be named with its status word: {body:?}"
    );
    assert!(
        body.contains("fixture: ready"),
        "the live server must still be reported honestly alongside it: {body:?}"
    );
}

// =========================================================================================
// Layer 3 — the gate, adversarially. Must not be dropped (Global Constraint 18, mcp.md §11).
//
// **A finding, recorded rather than routed around**: mcp.md §11's own text asks for "a scripted
// provider issu[ing] an mcp_call against a Policy that returns Deny". A literal
// `PolicyDecision::Deny` for `mcp_call`/`mcp_search` is architecturally UNREACHABLE the moment a
// real MCP pool is wired: `dispatch_submit_turn` (`crates/server/src/dispatch.rs`, mcp-plan.md
// Task 11's own comment there: "when MCP is configured, replace the `policy` `build()` returned
// ... with a fresh, EQUIVALENT `AllowlistPolicy::v1()` that DOES carry [a pin store], wrapped in
// `PinningPolicy`") unconditionally SUBSTITUTES whatever `Policy` `AgentIngredients::build`
// returned with its own `PinningPolicy`-wrapped `AllowlistPolicy` whenever
// `AgentIngredients::mcp()` answers `Some` — which is required for a REAL, spawnable pool to be
// wired at all (`Agent::set_mcp` reads the same `Some`). And `AllowlistPolicy::decide_mcp_call`/
// `decide_mcp_search` (`crates/core/src/policy.rs`) only ever map to `PolicyDecision::Allow` or
// `PolicyDecision::Ask` — `mcp_decision`'s own three-armed, `_`-free match has no `Deny` arm at
// all, by mcp.md §6.2's own design ("MCP-sourced calls default to Ask"). So the ONLY way a real
// `mcp_call` against a real, live-pool-backed session is ever refused before `Tool::execute` is
// the OTHER half of Global Constraint 18's own sentence: "directly, or via an Ask the Approver
// resolved to AllowOnce/AllowAlways" — meaning every non-Allow decision, `Ask`+`Deny` included,
// is equally a `GateOutcome::Denied` that never reaches `Tool::execute`. That is exactly what
// this test drives, faithfully reusing the SAME production wiring (`McpFixtureIngredients`,
// `dispatch_submit_turn`'s own substitution) every other Layer-2 test in this file does, rather
// than inventing an artificial Policy that could never actually run this way in production.
// =========================================================================================

/// A marker string unique to this test PROCESS and this CALL — passed as a bare positional
/// argv entry to the fixture binary (`fixture_server`'s own flag parser logs, and ignores, any
/// argument it does not recognize — this module doc's own header, `crates/mcp/examples/
/// fixture_server.rs`), so it changes nothing about the fixture's behaviour but appears
/// verbatim in that process's own command line, which is what makes it visible to `ps`.
fn unique_marker(tag: &str) -> String {
    format!("heph-mcp-t16-marker-{tag}-{}", unique_suffix())
}

/// The live process table's full command lines, one per line — `ps -e -o args=` (v1 is
/// Unix-only, CLAUDE.md: this flag pair is available on both the BSD `ps` this dev machine
/// ships and the GNU `ps` a Linux CI runner would). This is the ACTUAL mechanism the
/// never-spawned assertion below rests on: a live OS-level scan, not a call-graph inference.
fn process_table() -> String {
    let output = std::process::Command::new("ps")
        .args(["-e", "-o", "args="])
        .output()
        .expect("`ps` must be available (v1 is Unix-only, CLAUDE.md)");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn process_table_contains(marker: &str) -> bool {
    process_table().contains(marker)
}

/// **Control test — proves the detection mechanism itself works**, independent of the gate:
/// this test bypasses `Pool`/`Server` entirely and spawns the real `fixture_server` binary
/// DIRECTLY (`--hang`, so it stays alive long enough to be observed, plus the marker as a bare
/// argument), then polls `process_table_contains` until the marker appears. If this test ever
/// failed, the negative result in
/// `mcp_call_denied_by_policy_never_spawns_the_fixture_process` below would be meaningless (a
/// scan that can never find anything proves nothing) — this is what makes that test's "not
/// found" a genuine finding about the world rather than a broken assertion passing vacuously.
#[test]
fn process_table_marker_detection_actually_works() {
    let marker = unique_marker("control");
    // `Stdio::piped()`, NOT `Stdio::null()` — a real finding while writing this test:
    // `fixture_server`'s own main loop is `for line in stdin.lock().lines() { ... }`
    // (`crates/mcp/examples/fixture_server.rs`), so `--hang` only suppresses WRITING a
    // response — a closed/`/dev/null` stdin still gives it immediate EOF, breaking that loop
    // and exiting the process almost instantly despite `--hang`, which made this control test
    // flake false-negative (the marker genuinely never made it into a live `ps` scan). Keeping
    // `child`'s own `ChildStdin` open (never `.take()`n) for the polling loop below is what
    // actually keeps the process alive on demand, the same way the real `Pool`'s own stdio
    // transport holds its child's stdin open for the connection's whole lifetime.
    let mut child = std::process::Command::new(fixture_path())
        .arg("--hang")
        .arg(marker.as_str())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fixture_server directly");

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen = false;
    while Instant::now() < deadline {
        if process_table_contains(&marker) {
            seen = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    // Clean up BEFORE asserting, so a failed assertion never leaks a hung child process.
    let _ = child.kill();
    let _ = child.wait();

    assert!(
        seen,
        "the marker never appeared in the live process table — the detection mechanism this \
         suite's Layer-3 proof depends on is broken, independent of any gate behaviour"
    );
}

/// **The Layer-3 proof itself.** A scripted provider issues `mcp_search`, scoped to an unpinned
/// server, and the approver answers `Deny` to the resulting `Ask` — the only reachable denial
/// path this file's own header comment on this section explains. `mcp_search`, not `mcp_call`:
/// a SECOND finding, made while writing this test and recorded rather than routed around.
/// `mcp_call`'s own `decide()` (`AllowlistPolicy::decide_mcp_call`, `PinStore::status` with
/// `tool: Some(_)`) computes the CURRENT tool fingerprint by calling `Pool::roster(Some(server))`
/// — a REAL connection attempt — to learn the tool's live schema, UNCONDITIONALLY, before any
/// Allow/Ask/Deny answer exists at all (`crates/server/src/mcp_pins.rs`'s own `observe`-adjacent
/// doc on `current_fingerprint`: "a tool-level check touches the live Pool ... because a tool's
/// current schema is only known by asking the server"). Confirmed empirically while writing this
/// test: an EARLIER version of it, driving `mcp_call` instead, took exactly
/// `MCP_HANDSHAKE_TIMEOUT` (15s, `crates/mcp/src/constants.rs`) to run, and only PASSED because
/// `StdioConnection`'s own `Drop` kills the hung `--hang` child once the handshake times out —
/// BEFORE this test's post-turn process-table scan ever ran. That is a real spawn attempt,
/// observably real by wall-clock time, that a same-process-table check happening AFTER the call
/// returns cannot see — so it would have been a **false-negative-shaped pass**, not a proof.
/// `mcp_search`'s own server-level check (`decide_mcp_search`'s scoped branch, `tool: None`)
/// hashes the already-resolved `ServerSpec` with no live connection at all, so it is the sound
/// choice for THIS assertion. `mcp_call`'s own live-fingerprint behaviour is real and by design
/// (the cited doc comment), but it means "no connection attempt" is not literally true of a
/// denied `mcp_call` the way it is of a denied `mcp_search` — flagged to the user in this task's
/// own report, not quietly smoothed over here.
///
/// Two independent assertions, both required:
///
/// 1. The call resolves as a `Synthetic` `ToolResult` (`SyntheticReason::Denied`) — the ordinary,
///    already-well-covered half.
/// 2. The fixture process — configured with `--hang` plus a marker unique to this test run, so
///    it would sit there indefinitely and be trivially visible if it were EVER spawned via a
///    REAL pipe (the shape `Pool`'s own stdio transport would hold it with, were the gate ever
///    bypassed) — never appears in the live process table at all, checked immediately after the
///    turn completes. `Tool::execute` — the only caller that could ever open a real pipe to it —
///    is simply never reached.
#[test]
fn mcp_search_denied_by_policy_never_spawns_the_fixture_process() {
    let work = WorkDir::new("layer3-deny");
    let pins_dir = PinsDir::new("layer3-deny");
    let marker = unique_marker("denied");

    let mut servers = BTreeMap::new();
    servers.insert(
        "fixture".to_string(),
        Ok(fixture_spec(&["--hang", marker.as_str()])),
    );
    let bundle = mcp_bundle(servers, pins_dir.file());

    let turn: TurnScript = vec![
        tool_use_step(call(
            "search-1",
            "mcp_search",
            serde_json::json!({ "query": "", "server": "fixture" }),
        )),
        end_turn_step("acknowledged the refusal"),
    ];

    // `McpFixtureIngredients` — the SAME production wiring every Layer-2 test above uses,
    // `mcp()` answering `Some` so a REAL, spawnable pool is wired exactly as `--fixture --hang`
    // would let it (`dispatch_submit_turn`'s own `Agent::set_mcp`) — with `ApprovalDecision::Deny`
    // as the canned decision (this header comment's own finding: the ONLY reachable denial path
    // for a real, live-pool-backed MCP proxy call).
    let mut server = server_with(McpFixtureIngredients::repeating(
        vec![turn],
        bundle,
        ApprovalDecision::Deny,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);

    let out = submit_turn(&mut server, 3, &session, "search please");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    // ---- Assertion 1: the gate genuinely ran — one Ask (unpinned "fixture"), decided Deny —
    // and the result is Synthetic, not Ok. ----
    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        TurnEndReason::Completed,
        "a denied call must not stall the turn"
    );
    let journal = journal_events(&events);
    assert_eq!(
        approval_requested_calls(&journal).len(),
        1,
        "mcp_search scoped to an unpinned server must Ask exactly once: {journal:?}"
    );
    assert_eq!(
        approval_decisions(&journal),
        vec![ApprovalDecision::Deny],
        "the approver's own canned Deny must be the one logged"
    );

    let results = tool_results(&events);
    let search_result = results
        .into_iter()
        .find(|r| r.call == ToolCallId::new("search-1"))
        .expect("a ToolResult exists for search-1");
    match &search_result.outcome {
        ToolOutcome::Synthetic { reason, message } => {
            assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
            assert!(
                message.contains("denied by approver"),
                "orchestrator::gate's own denial wording must reach the ToolResult verbatim: \
                 {message:?}"
            );
        }
        other => panic!("expected Synthetic, got {other:?}"),
    }

    // ---- Assertion 2: Global Constraint 18 itself — observed on the process table, not
    // inferred from a call graph. `Tool::execute` (the only thing that could reach `Pool::call`
    // and spawn the fixture) is provably never invoked for this call: the fixture was
    // configured with `--hang` plus a marker unique to THIS test run, so if it had EVER been
    // spawned it would still be sitting there, indefinitely, trivially visible. ----
    assert!(
        !process_table_contains(&marker),
        "the fixture process was spawned despite the Deny — Global Constraint 18 violated \
         (found marker {marker:?} in the live process table)"
    );
}

/// **The `mcp_call` analogue of the proof just above — Task 16's second finding, now closed.**
/// Before this task's own fix, `AllowlistPolicy::decide_mcp_call` (`crates/core/src/policy.rs`)
/// -> `PinStore::status(server, Some(tool))` (`crates/server/src/mcp_pins.rs`) called
/// `current_fingerprint`'s tool-level arm UNCONDITIONALLY — a real `Pool::roster(Some(server))`
/// connection attempt, made BEFORE any Allow/Ask/Deny answer existed at all, on every single
/// `mcp_call`, `Deny` included. `status`'s tool-level branch no longer does that (this task's
/// own `matches_a_stored_pin`/server-level-fingerprint fallback, `mcp_pins.rs`'s module doc has
/// the full account): with no `mcp_search` run this turn and no prior pin for `(fixture, echo)`,
/// `decide_mcp_call` asks off the SERVER-level fingerprint alone — zero connection — so a `Deny`
/// here must leave the fixture process exactly as unspawned as the `mcp_search` version does.
/// Same mechanism, same two assertions, same `--hang` + unique-marker fixture spec — the ONLY
/// difference from the test above is the tool name and its arguments.
#[test]
fn mcp_call_denied_by_policy_never_spawns_the_fixture_process() {
    let work = WorkDir::new("layer3-call-deny");
    let pins_dir = PinsDir::new("layer3-call-deny");
    let marker = unique_marker("call-denied");

    let mut servers = BTreeMap::new();
    servers.insert(
        "fixture".to_string(),
        Ok(fixture_spec(&["--hang", marker.as_str()])),
    );
    let bundle = mcp_bundle(servers, pins_dir.file());

    // No preceding `mcp_search` in this turn (or any prior turn — a fresh session) on purpose:
    // this is exactly the "no in-turn entry" shape `mcp_pins.rs`'s own `status`'s tool-level
    // branch has to answer with zero connection, the case that was broken before this task.
    let turn: TurnScript = vec![
        tool_use_step(call(
            "call-1",
            "mcp_call",
            serde_json::json!({ "server": "fixture", "tool": "echo", "args": {} }),
        )),
        end_turn_step("acknowledged the refusal"),
    ];

    let mut server = server_with(McpFixtureIngredients::repeating(
        vec![turn],
        bundle,
        ApprovalDecision::Deny,
    ));
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &work.path);

    let out = submit_turn(&mut server, 3, &session, "call please");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    // ---- Assertion 1: the gate genuinely ran — one Ask (unpinned "fixture"/"echo"), decided
    // Deny — and the result is Synthetic, not Ok. ----
    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        TurnEndReason::Completed,
        "a denied call must not stall the turn"
    );
    let journal = journal_events(&events);
    assert_eq!(
        approval_requested_calls(&journal).len(),
        1,
        "mcp_call against an unpinned (server, tool) must Ask exactly once: {journal:?}"
    );
    assert_eq!(
        approval_decisions(&journal),
        vec![ApprovalDecision::Deny],
        "the approver's own canned Deny must be the one logged"
    );

    let results = tool_results(&events);
    let call_result = results
        .into_iter()
        .find(|r| r.call == ToolCallId::new("call-1"))
        .expect("a ToolResult exists for call-1");
    match &call_result.outcome {
        ToolOutcome::Synthetic { reason, message } => {
            assert_eq!(*reason, hephaestus_events::SyntheticReason::Denied);
            assert!(
                message.contains("denied by approver"),
                "orchestrator::gate's own denial wording must reach the ToolResult verbatim: \
                 {message:?}"
            );
        }
        other => panic!("expected Synthetic, got {other:?}"),
    }

    // ---- Assertion 2: Global Constraint 18 itself, for `mcp_call` this time — observed on the
    // process table, not inferred from a call graph. `Tool::execute` (the only thing that could
    // reach `Pool::call` and spawn the fixture) is provably never invoked for this call, AND
    // `PinStore::status`'s own (formerly connecting) tool-level branch never spawned it either
    // on its way to the Ask this test's Assertion 1 just confirmed. ----
    assert!(
        !process_table_contains(&marker),
        "the fixture process was spawned despite the Deny — Global Constraint 18 violated, and \
         Task 16's second finding has regressed (found marker {marker:?} in the live process \
         table)"
    );
}
