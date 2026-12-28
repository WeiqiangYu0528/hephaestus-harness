//! End-to-end proof of todo-plan.md Task 4's layer-2 half: a scripted turn issuing a `todo`
//! call appends the `ToolResult` and its `JournalEvent::TodoUpdated` mirror adjacent to each
//! other in the persisted log (docs/design/todo.md §4.3, §4.4), and a call that fails Task 2's
//! validation yields a `Failed` `ToolResult` with no mirror at all. Task 5 extends this file
//! with the re-injection half.
//!
//! Pure `Server::handle()` calls throughout — no real sockets or threads
//! (`Server::with_ingredients`, the bare/uncontrolled construction, server-crate.md §6.4.6).
//! `todo` never needs operator approval under `AllowlistPolicy::v1`: only `bash` consults it at
//! all (`crates/core/src/policy.rs`'s `decide`), so there is no approval wait to script around.
//! Read entirely off `log/events` (`Request::GetEvents`) — a black-box proof, like every other
//! e2e file in this crate — never by reaching into `Server`'s private `SessionStore`.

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
    AppendError, ContentBlock, Delta, DrainMode, Event, EventBody, EventLog, JournalEvent,
    NodeBody, Preamble, Seq, SessionId, Shadow, ShadowCause, ShadowOp, ShadowReplacement, StepId,
    StopReason, SurfaceEvent, SurfaceRange, SystemPrompt, TODO_REINJECTION_HEADER, Timestamp,
    TodoItem, TodoStatus, ToolCallId, ToolCallRef, ToolOutcome, TurnEndReason, UserMessage,
    UserOrigin, render_todo_list,
};
use hephaestus_protocol::{
    ClientMessage, ContextView, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore};

// ---------------------------------------------------------------------------------------
// Harness: a bare (uncontrolled) `Server` over a real temp directory — no git needed, `todo`
// touches no filesystem beyond `core`'s own event log (`diffs_e2e.rs`'s harness is the closest
// precedent; this one drops everything git-specific since `todo` has nothing to do with it).
// ---------------------------------------------------------------------------------------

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
        "heph-todo-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script — the
/// same shape `diffs_e2e.rs`/`streaming_e2e.rs`'s own `ScriptedProvider` use.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-todo-e2e"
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
                provider: "scripted-todo-e2e".to_string(),
                model: "scripted-todo-e2e".to_string(),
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
/// real catalog (so the real `todo` tool runs), real `AllowlistPolicy::v1` (todo.md §1.4: it
/// answers `Allow` unconditionally for every non-`bash` name, zero policy code changed), and
/// `DenyingApprover` (never consulted: `todo` never asks).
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
                    model: "scripted-todo-e2e".to_string(),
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

/// A turn that calls the real `todo` tool once with `args`, then ends normally. The model's own
/// text ahead of the call keeps §8.4's empty-response normalization from mistaking this for the
/// zero-content anomaly, matching `diffs_e2e.rs`'s `write_turn_script`.
fn todo_turn_script(call_id: &str, args: serde_json::Value) -> TurnScript {
    vec![
        vec![
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "updating the plan".to_string(),
                },
            }),
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("updating the plan"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new(call_id),
                    slot: 0,
                    name: "todo".to_string(),
                    args,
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

// ---------------------------------------------------------------------------------------
// Task 5's own harness half: a session that also crosses compaction's preventive threshold,
// so `ServerCompactionHooks::after` (crates/server/src/dispatch.rs) actually fires —
// `compaction_e2e.rs`'s own `scripted_growth_turn`/`GrowthIngredients` pattern, with the very
// first step's `read` call swapped for a `todo` call (or left as `read`, for the "never
// called" skip case) so the SAME proven growth arithmetic (window=200, reserve=0 via
// `max_output_tokens: 0`, preamble=20, `RETAINED_TAIL_STEPS + 3` steps) still crosses the
// threshold.
// ---------------------------------------------------------------------------------------

fn finished_with_usage(
    stop_reason: StopReason,
    input: u64,
) -> Result<ProviderEvent, ProviderError> {
    Ok(ProviderEvent::Finished {
        stop_reason,
        usage: Some(Usage {
            input,
            output: 5,
            cache_read: 0,
            cache_write: 0,
        }),
        cache: cache(),
    })
}

/// One turn's script: `RETAINED_TAIL_STEPS + 3` steps of usage growing by 20/step
/// (`compaction_e2e.rs`'s own proven `scripted_growth_turn` arithmetic), with step 0 either a
/// `todo` call (`todo_call: Some((call_id, args))`) or an ordinary `read` call
/// (`todo_call: None`, the "the tool was never called" skip case) — both report the SAME
/// baseline usage (`input_for(0)`), so the growth curve, and therefore whether/when the
/// preventive threshold fires, is identical either way. `tag` uniquifies the `read` calls'
/// `ToolCallId`s: two turns in the SAME session (the "two passes do not accumulate" test)
/// would otherwise both mint `r1`, `r2`, ... and the second turn's would be rejected as a
/// `DuplicateResult`.
///
/// No buffer scripts for tier 2's own possible provider call, unlike
/// `compaction_e2e.rs::scripted_growth_turn`: `latest_input` never resets between compaction
/// passes here, so once crossed the preventive check (`turn.rs`, run at EVERY step boundary)
/// can re-fire many times before a turn's natural end, and each escalation to tier 2 needs its
/// OWN extra provider call — an unpredictable number, interleaved at an unpredictable position
/// in the ordinary per-step queue. `CompactionAwareProvider` (below) answers the summarizer's
/// calls out of band instead, so this script only ever needs to cover ordinary turn steps.
fn growth_turn(
    tag: &str,
    fixture_path: &str,
    todo_call: Option<(&str, serde_json::Value)>,
    input_for: impl Fn(u32) -> u64,
) -> TurnScript {
    let steps = hephaestus_core::config::RETAINED_TAIL_STEPS + 3;
    let mut scripts = Vec::new();

    let step0 = match todo_call {
        Some((call_id, args)) => vec![
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "updating the plan".to_string(),
                },
            }),
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("updating the plan"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new(call_id),
                    slot: 0,
                    name: "todo".to_string(),
                    args,
                },
            }),
            finished_with_usage(StopReason::ToolUse, input_for(0)),
        ],
        None => vec![
            Ok(ProviderEvent::ToolCallParsed {
                block: 0,
                call: ToolCallRef {
                    id: ToolCallId::new(format!("{tag}-r0")),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({ "path": fixture_path }),
                },
            }),
            finished_with_usage(StopReason::ToolUse, input_for(0)),
        ],
    };
    scripts.push(step0);

    for k in 1..(steps - 1) {
        scripts.push(vec![
            Ok(ProviderEvent::ToolCallParsed {
                block: 0,
                call: ToolCallRef {
                    id: ToolCallId::new(format!("{tag}-r{k}")),
                    slot: 0,
                    name: "read".to_string(),
                    args: serde_json::json!({ "path": fixture_path }),
                },
            }),
            finished_with_usage(StopReason::ToolUse, input_for(k)),
        ]);
    }
    scripts.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        finished_with_usage(StopReason::EndTurn, input_for(steps - 1)),
    ]);
    scripts
}

/// A `Provider` that answers compaction tier 2's own summarizer request OUT OF BAND, instead
/// of popping it off the same queue ordinary turn steps use. `summarize()`
/// (`crates/core/src/compaction.rs`) always shapes its request with `tools: vec![]` and
/// `SUMMARIZER_PROMPT` as the system prompt (compaction.md §4.4); `shape()` here recognises
/// that and `stream()` answers it with a fixed, always-accepted canned summary — terminal,
/// no tool calls, non-empty, and far smaller than anything it could be asked to replace.
///
/// Without this, the preventive check re-firing on every step boundary once crossed
/// (`turn.rs`) can trigger an unpredictable number of tier-2 escalations, each needing its own
/// extra `provider.stream()` call interleaved at an unpredictable point in the ordinary
/// per-step script queue — which a flat, pre-built list of "buffer" scripts cannot reliably
/// line up with (verified empirically: a second escalation ends up consuming an ordinary
/// step's `read` script, so the audit sees `stop_reason: ToolUse` and rejects it).
struct CompactionAwareProvider {
    steps: Mutex<VecDeque<StepScript>>,
    pending_is_summarizer: Mutex<bool>,
}

impl Provider for CompactionAwareProvider {
    fn name(&self) -> &str {
        "compaction-aware-todo-e2e"
    }

    fn shape(
        &self,
        ctx: &hephaestus_events::ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        let is_summarizer = ctx
            .system_prompt()
            .is_some_and(|p| p.0 == hephaestus_core::SUMMARIZER_PROMPT);
        *self.pending_is_summarizer.lock().unwrap() = is_summarizer;
        Ok(ShapedRequest {
            body: serde_json::json!({}),
            witness: PrefixWitness {
                provider: "compaction-aware-todo-e2e".to_string(),
                model: "compaction-aware-todo-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        if *self.pending_is_summarizer.lock().unwrap() {
            let canned: StepScript = vec![
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("summary"),
                }),
                finished_with_usage(StopReason::EndTurn, 1),
            ];
            return Ok(Box::new(canned.into_iter()));
        }
        let script = self.steps.lock().unwrap().pop_front().expect(
            "CompactionAwareProvider exhausted: the turn took more ordinary steps than scripted",
        );
        Ok(Box::new(script.into_iter()))
    }
}

/// The SAME growth curve `compaction_e2e.rs`'s headline test proves crosses the preventive
/// threshold: window=200, reserve=0, preamble=20, growing 20/step. `CompactionAwareProvider`
/// answers tier 2's own escalations out of band, so however many times the preventive check
/// re-fires before this turn's natural end no longer needs tuning around.
fn growth_input_for(k: u32) -> u64 {
    20 + 20 * u64::from(k)
}

/// `AgentIngredients` for the compacting tests: the REAL tool catalog (so both `todo` and
/// `read` run for real), and a configurable `context_window` — the one field
/// `QueueIngredients` above always leaves `None`, and `max_output_tokens: 0` so
/// `compaction_e2e.rs`'s reserve=0 arithmetic applies unchanged.
struct CompactingQueueIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
    context_window: u32,
}

impl AgentIngredients for CompactingQueueIngredients {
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
            .expect("CompactingQueueIngredients exhausted: more turns submitted than scripted");
        Ok((
            vec![Box::new(CompactionAwareProvider {
                steps: Mutex::new(steps.into_iter().collect()),
                pending_is_summarizer: Mutex::new(false),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-todo-e2e".to_string(),
                    max_output_tokens: 0,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: Some(self.context_window),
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
    /// silently consume a scripted entry early. Answering directly off `self.context_window`
    /// (what `build` would return anyway, wrapped in `Some`) is a discovered cost of the
    /// default body's own doc ("cheap, not free"), not a change to this fixture's scripting.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        Some(self.context_window)
    }
}

fn server_with_compacting_turns(turns: Vec<TurnScript>) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(CompactingQueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
            context_window: 200,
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
            client: "todo-e2e/0".to_string(),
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
            model: "scripted-todo-e2e".to_string(),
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

/// Reads the session's model-visible projection over the ordinary protocol (`log/context`) —
/// Task 5's own wiring proof needs to show the re-injection survives PROJECTION, not merely
/// that it is present somewhere in the raw log (todo.md §5.5).
fn get_context(server: &mut Server, id: u64, session: &SessionId) -> ContextView {
    let out = server.handle(msg(
        id,
        Request::GetContext {
            session: session.clone(),
        },
    ));
    match expect_response(&out) {
        Response::Context { context } => context.clone(),
        other => panic!("expected Context, got {other:?}"),
    }
}

/// `true` for a `ContentBlock::Text` beginning with `TODO_REINJECTION_HEADER` — the shared
/// check every wiring test below uses to spot a synthetic re-injection among ordinary content.
fn is_reinjection_text(block: &ContentBlock) -> bool {
    matches!(block, ContentBlock::Text { text } if text.starts_with(TODO_REINJECTION_HEADER))
}

/// Every `SurfaceEvent::UserMessage { origin: Synthetic }` in the raw log whose content is a
/// todo re-injection (todo.md §5.2/§5.3), in log order.
fn synthetic_reinjections(events: &[Event]) -> Vec<&UserMessage> {
    events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::UserMessage(m))
                if m.origin == UserOrigin::Synthetic
                    && m.content.iter().any(is_reinjection_text) =>
            {
                Some(m)
            }
            _ => None,
        })
        .collect()
}

/// The range of the LAST `Shadow::Replace` in the log — the range `hooks.after`'s `at` was
/// actually computed from. Not the first `CompactionStarted`: tier 1 (prune) always runs
/// first, over `prunable` (compaction.md §2.3's larger candidate range), and only becomes the
/// pass's final answer when tier 2 does NOT itself compact; when tier 2 (summarize) DOES
/// compact, its own `Compacted` outcome — over the smaller `summarizable` range — always wins
/// (`run_tiers`, `crates/core/src/compaction.rs`: "`CompactionOutcome::Compacted { .. } =>
/// Ok(tier2)`"), and its `Shadow` is the LAST one appended. So the last `Shadow::Replace`'s
/// range is always the one the final outcome — and therefore `at` — was built from, regardless
/// of which tier won.
fn compaction_range(events: &[Event]) -> SurfaceRange {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::Shadow(Shadow {
                op: ShadowOp::Replace { range },
                ..
            })) => Some(*range),
            _ => None,
        })
        .expect("no Shadow::Replace in the log — the scripted growth must trigger a pass")
}

// ---------------------------------------------------------------------------------------
// (1) An accepted `todo` call appends its ToolResult and its TodoUpdated mirror adjacent, with
//     the same accepted list in both (docs/design/todo.md §4.3, §4.4).
// ---------------------------------------------------------------------------------------

#[test]
fn a_todo_call_appends_adjacent_tool_result_and_todo_updated_with_the_same_list() {
    let dir = unique_temp_dir("accepted");
    let args = serde_json::json!({
        "todos": [
            {"content": "write the e2e test", "status": "in_progress"},
            {"content": "extend it in Task 5", "status": "pending"},
        ]
    });
    let mut server = server_with_turns(vec![todo_turn_script("call-1", args)]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "update the plan");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Completed
    );

    let tool_result_index = events
        .iter()
        .position(|e| {
            matches!(
                &e.body,
                EventBody::Surface(hephaestus_events::SurfaceEvent::ToolResult(r))
                    if r.call == ToolCallId::new("call-1")
            )
        })
        .expect("the todo call's ToolResult must be in the log");

    let mirror_index = events
        .iter()
        .position(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TodoUpdated { .. })
            )
        })
        .expect("exactly one TodoUpdated must be in the log");

    assert_eq!(
        mirror_index,
        tool_result_index + 1,
        "the mirror must be adjacent to (immediately after) its ToolResult: ToolResult at \
         index {tool_result_index}, TodoUpdated at index {mirror_index}, full log: {events:?}"
    );

    let echoed_text = match &events[tool_result_index].body {
        EventBody::Surface(hephaestus_events::SurfaceEvent::ToolResult(r)) => match &r.outcome {
            ToolOutcome::Ok { content } => match content.as_slice() {
                [ContentBlock::Text { text }] => text.clone(),
                other => panic!("expected a single Text block, got {other:?}"),
            },
            other => panic!("expected Ok, got {other:?}"),
        },
        other => panic!("expected ToolResult, got {other:?}"),
    };

    match &events[mirror_index].body {
        EventBody::Journal(JournalEvent::TodoUpdated { call, todos }) => {
            assert_eq!(*call, ToolCallId::new("call-1"));
            assert_eq!(
                render_todo_list(todos),
                echoed_text,
                "the mirror's list, re-rendered, must equal the ToolResult's echo byte for byte"
            );
        }
        other => panic!("expected TodoUpdated, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (2) A todo call that fails Task 2's validation yields a Failed ToolResult and no mirror at
//     all (docs/design/todo.md §4.3 item 2).
// ---------------------------------------------------------------------------------------

#[test]
fn a_rejected_todo_call_yields_failed_with_no_mirror() {
    let dir = unique_temp_dir("rejected");
    // "todos" must be an array (todo.md §2.3) — a string is rejected before anything is
    // accepted.
    let args = serde_json::json!({ "todos": "not an array" });
    let mut server = server_with_turns(vec![todo_turn_script("call-1", args)]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "update the plan");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert_eq!(
        last_turn_ended_reason(&events),
        hephaestus_events::TurnEndReason::Completed
    );

    let tool_result = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(hephaestus_events::SurfaceEvent::ToolResult(r))
                if r.call == ToolCallId::new("call-1") =>
            {
                Some(r)
            }
            _ => None,
        })
        .expect("the rejected todo call's ToolResult must still be in the log");
    assert!(
        matches!(tool_result.outcome, ToolOutcome::Failed { .. }),
        "a call that fails validation must still produce a Failed ToolResult: {:?}",
        tool_result.outcome
    );

    assert!(
        !events.iter().any(|e| matches!(
            &e.body,
            EventBody::Journal(JournalEvent::TodoUpdated { .. })
        )),
        "todo.md §4.3 item 2: a rejected call leaves no TodoUpdated mirror in the durable log: \
         {events:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// Task 5 — the wiring half: `ServerCompactionHooks::after` (crates/server/src/dispatch.rs)
// actually extends the trivial body compaction-plan.md Task 10 shipped, and door (b)
// (docs/design/todo.md §5.4) really fires. Each test below would fail if `after`'s body were
// left as Task 10's own trivial one.
// ---------------------------------------------------------------------------------------

/// Runs one scripted turn that crosses the preventive threshold, with `todo_call` (if any) as
/// its first step, and returns the whole persisted log — asserting along the way that the
/// growth actually DID trigger a real compaction pass, since every test below depends on that.
fn run_single_compacting_turn(
    tag: &str,
    todo_call: Option<(&str, serde_json::Value)>,
) -> (Vec<Event>, PathBuf) {
    let dir = unique_temp_dir(tag);
    let fixture = dir.join("fixture.txt");
    std::fs::write(&fixture, "hello world\n").expect("write fixture file");

    let script = growth_turn(tag, &fixture.to_string_lossy(), todo_call, growth_input_for);
    let mut server = server_with_compacting_turns(vec![script]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out = submit_turn(&mut server, 3, &session, "keep going");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = all_events(&mut server, 4, &session);
    assert!(
        events.iter().any(|e| matches!(
            &e.body,
            EventBody::Journal(JournalEvent::CompactionCompleted { .. })
        )),
        "the scripted growth must actually trigger a compaction pass: kinds={:?}",
        events.iter().map(Event::kind).collect::<Vec<_>>()
    );
    (events, dir)
}

// ---- the live case ----

/// The headline wiring proof: a live todo list survives an automatic compaction as exactly one
/// `UserMessage { origin: Synthetic }` whose text starts with `TODO_REINJECTION_HEADER` —
/// asserted on BOTH the raw log and the projected context (`log/context`), since surviving the
/// shadow is the whole claim (todo.md §5.5).
#[test]
fn a_live_todo_list_survives_automatic_compaction_as_one_synthetic_reinjection() {
    let todos = vec![TodoItem {
        content: "still open".to_string(),
        status: TodoStatus::Pending,
    }];
    let args = serde_json::json!({
        "todos": [{"content": "still open", "status": "pending"}],
    });
    let (events, dir) = run_single_compacting_turn("live", Some(("call-1", args)));

    let reinjections = synthetic_reinjections(&events);
    assert_eq!(
        reinjections.len(),
        1,
        "exactly one synthetic re-injection in the raw log: {events:?}"
    );
    let text = match reinjections[0].content.as_slice() {
        [ContentBlock::Text { text }] => text,
        other => panic!("expected exactly one Text block, got {other:?}"),
    };
    assert_eq!(
        text,
        &format!("{TODO_REINJECTION_HEADER}\n{}", render_todo_list(&todos)),
        "the model must see the exact same bytes the tool's own echo produced"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// `project()`/`log/context` sees the survivor, driven by re-running the scripted turn against
/// a live `Server` (the previous test only inspected the raw log; `get_context` is a second,
/// server-handled request against the SAME server so this is a genuine black-box read, not a
/// re-derivation of the first test's events).
#[test]
fn the_projected_context_carries_the_surviving_reinjection() {
    let dir = unique_temp_dir("live-context");
    let fixture = dir.join("fixture.txt");
    std::fs::write(&fixture, "hello world\n").expect("write fixture file");
    let args = serde_json::json!({
        "todos": [{"content": "still open", "status": "pending"}],
    });
    let script = growth_turn(
        "live-context",
        &fixture.to_string_lossy(),
        Some(("call-1", args)),
        growth_input_for,
    );
    let mut server = server_with_compacting_turns(vec![script]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    let out = submit_turn(&mut server, 3, &session, "keep going");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let context = get_context(&mut server, 4, &session);
    let survivors: Vec<&NodeBody> = context
        .nodes
        .iter()
        .map(|n| &n.body)
        .filter(
            |b| matches!(b, NodeBody::User { content } if content.iter().any(is_reinjection_text)),
        )
        .collect();
    assert_eq!(
        survivors.len(),
        1,
        "the projected context must carry exactly one surviving re-injection: {:?}",
        context.nodes
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---- the skip cases actually skip ----

#[test]
fn never_calling_todo_yields_zero_synthetic_reinjections_even_when_compaction_fires() {
    let (events, dir) = run_single_compacting_turn("never-called", None);
    assert!(
        synthetic_reinjections(&events).is_empty(),
        "a session that never called the tool must pay zero tokens for it, even across a real \
         compaction pass (todo.md §5.3 row 1): {events:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_newest_empty_list_yields_zero_synthetic_reinjections_even_when_compaction_fires() {
    let args = serde_json::json!({ "todos": [] });
    let (events, dir) = run_single_compacting_turn("empty-list", Some(("call-1", args)));
    assert!(
        synthetic_reinjections(&events).is_empty(),
        "the model cleared its plan on purpose (todo.md §5.3 row 2): {events:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn all_done_or_cancelled_yields_zero_synthetic_reinjections_even_when_compaction_fires() {
    let args = serde_json::json!({
        "todos": [
            {"content": "finished", "status": "completed"},
            {"content": "dropped", "status": "cancelled"},
        ],
    });
    let (events, dir) = run_single_compacting_turn("all-done", Some(("call-1", args)));
    assert!(
        synthetic_reinjections(&events).is_empty(),
        "no outstanding work to remember (todo.md §5.3 row 3): {events:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- the slot/step contracts ----

/// The step contract: the re-injection's own `step` is strictly greater than the compacted
/// range's `last_step()` (compaction.md §8.1's `at` contract) — read straight off the same
/// `CompactionStarted` journal event compaction itself recorded, not re-derived.
#[test]
fn the_reinjections_step_is_strictly_after_the_compacted_range() {
    let args = serde_json::json!({
        "todos": [{"content": "still open", "status": "pending"}],
    });
    let (events, dir) = run_single_compacting_turn("step-contract", Some(("call-1", args)));

    let range = compaction_range(&events);
    let reinjections = synthetic_reinjections(&events);
    assert_eq!(reinjections.len(), 1);
    assert!(
        reinjections[0].step > range.last_step(),
        "the re-injection's step ({:?}) must be strictly greater than the compacted range's \
         last_step ({:?})",
        reinjections[0].step,
        range.last_step()
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Pins the trap `ServerCompactionHooks::after`'s `at` parameter exists to steer around
/// (compaction.md §8.1): an append landing AT a step already inside a `Shadow::Replace`'s
/// range is rejected — permanently, since the shadow's `Seq` is lower — naming the exact error
/// so a future refactor that moves the append site off `at` fails loudly instead of silently
/// mis-placing the re-injection where it can never land.
#[test]
fn appending_a_reinjection_inside_the_shadowed_range_is_append_into_shadowed_range() {
    let mut log = EventLog::new(SessionId::new("s1"));
    log.append(
        Timestamp(0),
        EventBody::Surface(SurfaceEvent::Preamble(Preamble {
            system_prompt: SystemPrompt("test".to_string()),
            tools: vec![],
        })),
    )
    .unwrap();
    log.append(
        Timestamp(1),
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: StepId::new(0, 0),
            slot: 0,
            origin: UserOrigin::Human,
            content: vec![ContentBlock::text("hi")],
        })),
    )
    .unwrap();

    let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
    log.append(
        Timestamp(2),
        EventBody::Surface(SurfaceEvent::Shadow(Shadow {
            op: ShadowOp::Replace { range },
            replacement: ShadowReplacement::User {
                content: vec![ContentBlock::text("<pruned>")],
            },
            cause: ShadowCause::Pruning { nodes_pruned: 1 },
        })),
    )
    .unwrap();

    // An append AT `range.last_step()` — inside the shadowed range — must be rejected, exactly
    // the mistake a re-injection landing at the wrong step would make. `slot: 1`, not `0`:
    // slot 0 of this step's `Prelude` lane is already occupied by the "hi" message above, and
    // this must fail on the SHADOW check, not on an unrelated `KeyOccupied`.
    let err = log
        .append(
            Timestamp(3),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: range.last_step(),
                slot: 1,
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::text("too late")],
            })),
        )
        .unwrap_err();
    assert!(
        matches!(err, AppendError::AppendIntoShadowedRange { .. }),
        "expected AppendError::AppendIntoShadowedRange, got {err:?}"
    );
}

// ---- two passes do not accumulate ----

/// §5.5's claim discharged against the REAL compaction range rather than a hand-built log
/// (`crates/events/tests/todo_reinjection.rs` already proves the hand-built version): compact
/// twice, with the todo list changed between passes, and `project()`/`log/context` must carry
/// exactly one re-injection — the newer one.
#[test]
fn two_compactions_do_not_accumulate_reinjections_project_carries_only_the_newer_one() {
    let dir = unique_temp_dir("two-passes");
    let fixture = dir.join("fixture.txt");
    std::fs::write(&fixture, "hello world\n").expect("write fixture file");

    let todos_a = serde_json::json!({ "todos": [{"content": "item A", "status": "pending"}] });
    let todos_b = serde_json::json!({ "todos": [{"content": "item B", "status": "pending"}] });
    let turn1 = growth_turn(
        "pass1",
        &fixture.to_string_lossy(),
        Some(("call-a", todos_a)),
        growth_input_for,
    );
    let turn2 = growth_turn(
        "pass2",
        &fixture.to_string_lossy(),
        Some(("call-b", todos_b)),
        growth_input_for,
    );

    let mut server = server_with_compacting_turns(vec![turn1, turn2]);
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);

    let out1 = submit_turn(&mut server, 3, &session, "first pass");
    match expect_response(&out1) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted for turn 1, got {other:?}"),
    }
    let out2 = submit_turn(&mut server, 4, &session, "second pass");
    match expect_response(&out2) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted for turn 2, got {other:?}"),
    }

    let events = all_events(&mut server, 5, &session);
    let completed_passes = events
        .iter()
        .filter(|e| {
            matches!(
                &e.body,
                EventBody::Journal(JournalEvent::CompactionCompleted { .. })
            )
        })
        .count();
    assert!(
        completed_passes >= 2,
        "both scripted turns must actually trigger a compaction pass, got {completed_passes}: \
         kinds={:?}",
        events.iter().map(Event::kind).collect::<Vec<_>>()
    );

    let context = get_context(&mut server, 6, &session);
    let survivors: Vec<&NodeBody> = context
        .nodes
        .iter()
        .map(|n| &n.body)
        .filter(
            |b| matches!(b, NodeBody::User { content } if content.iter().any(is_reinjection_text)),
        )
        .collect();
    assert_eq!(
        survivors.len(),
        1,
        "todo.md §5.5 / compaction.md §8.1's theorem: exactly one re-injection must survive \
         projection after two passes: {:?}",
        context.nodes
    );
    match survivors[0] {
        NodeBody::User { content } => {
            let text = match content.first() {
                Some(ContentBlock::Text { text }) => text,
                other => panic!("expected Text, got {other:?}"),
            };
            assert!(
                text.contains("item B"),
                "the surviving re-injection must be the NEWER list (B's): {text}"
            );
            assert!(
                !text.contains("item A"),
                "the older re-injection (A's) must not survive: {text}"
            );
        }
        other => panic!("expected User, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
