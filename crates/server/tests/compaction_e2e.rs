//! Layer 3 (docs/design/compaction.md §10; compaction-plan.md Task 10): a real `Server`, driven
//! through `handle()` with a scripted provider whose `shape()` genuinely digests the context
//! (mirroring `crates/core/src/step.rs`'s own `DigestingProvider` — server cannot depend on
//! `hephaestus-providers` directly, `scripts/check_boundaries.py`'s `ALLOWED["server"]`, so this
//! file writes its own copy rather than sharing one) — end-to-end proof of the automatic path.
//!
//! Two things this subsystem's own `events`/`core` tests cannot prove on their own: (1) that a
//! compaction pass' journal events reach a subscribed connection as `stream/event`,
//! `CompactionStarted` -> `Shadow`(s) -> `CompactionCompleted`, strictly before the NEXT
//! `RequestStarted` (compaction.md §5.3's cache-break instrumentation claim, made an assertion
//! here rather than left as a comment); and (2) that the very next request after a compaction
//! pass really does see `MetricSample::CachePrefix { break_reason: Some(HistoryRewritten) }` —
//! an instrumentation path (`crates/providers/src/cache.rs`'s `attribute_cache_break`) that
//! ships correct and unexercised until a test drives it (compaction.md §0.1 measurement 2).
//!
//! Also covers the three other Layer-3 assertions compaction.md §10 names: a bare `Server::new`
//! serves `turn/compact` (the both-splits claim); a session whose model has no configured
//! `context_window` answers `Unavailable { NoContextWindow }` for the automatic (`range: None`)
//! path.
//!
//! No real network, no threads: `Server::with_ingredients`/`Server::new` (the bare, pure-`handle`
//! testing path, server-crate.md §6.4.6) — the same shape every other e2e file in this crate
//! uses. `read` is the one real tool exercised (side-effect-free, real filesystem, the same
//! precedent `diffs_e2e.rs`'s real `write` tool sets): `server` cannot depend on
//! `hephaestus-tools` directly, so a hand-written test `Tool` is not an option here — only
//! `hephaestus_core::catalog()`'s real tools are nameable from this crate.

use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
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
    CacheBreakReason, ContentBlock, DrainMode, Event, EventBody, JournalEvent, MetricSample,
    ModelContext, SessionId, StopReason, ToolCallId, ToolCallRef,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Notification, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore};

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-compaction-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

/// A cheap, stable digest — this crate cannot depend on `hephaestus-providers` (which owns the
/// real `fnv1a_64`) directly, so this is a standalone stand-in with the one property this
/// suite needs: the SAME bytes always hash the SAME way, and different bytes (almost) never
/// collide for the handful of distinct node bodies one short test session produces.
fn digest(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// A `Provider` whose `shape()` genuinely digests `ctx` — unlike a canned-witness scripted
/// provider, this is what makes `attribute_cache_break` (`crates/providers/src/cache.rs`) able
/// to observe a REAL `HistoryRewritten` break once compaction rewrites the log out from under
/// it, mirroring `crates/core/src/step.rs`'s own `compaction_never_touches_the_witness_...`
/// test's `DigestingProvider` — the one piece of that proof this file cannot import directly.
///
/// `stream()` pops the next step's canned finish script off a shared queue, exactly like every
/// other e2e file's `ScriptedProvider` — the two concerns (a real per-call witness, a scripted
/// per-step reply) are independent and this type is just their intersection.
struct DigestingScriptedProvider {
    scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
}

impl Provider for DigestingScriptedProvider {
    fn name(&self) -> &str {
        "digesting-scripted"
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        let system_bytes = ctx.system_prompt().map(|p| p.0.clone()).unwrap_or_default();
        let witness = PrefixWitness {
            provider: "digesting-scripted".to_string(),
            model: "digesting-scripted".to_string(),
            system_digest: digest(system_bytes.as_bytes()),
            tools_digest: digest(ctx.tools().len().to_string().as_bytes()),
            params_digest: 1,
            message_digests: ctx
                .nodes()
                .iter()
                .map(|node| digest(format!("{:?}", node.body()).as_bytes()))
                .collect(),
        };
        Ok(ShapedRequest {
            body: serde_json::json!({}),
            witness,
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .expect("DigestingScriptedProvider exhausted: more steps ran than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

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
        cache: CacheObservation {
            hit: false,
            unreported: false,
        },
    })
}

/// Mirrors `crates/core/src/turn.rs`'s own `scripted_growth_turn` (compaction-plan.md Task 8's
/// proven scenario, same constants and the same window=200 arithmetic its own comment works
/// through): `RETAINED_TAIL_STEPS + 3` steps, so the preventive check — which runs at the TOP
/// of the loop, seeing only COMPLETED steps — gets to run at least once past `choose_cut`'s own
/// floor (`RETAINED_TAIL_STEPS + 2` completed steps). Every step but the last continues via
/// `ToolUse` (a real `read` against `fixture_path`, speculation-safe); the last ends the turn.
/// `input_for(k)` picks step `k`'s reported `usage.input`. One buffer script covers tier 2's own
/// possible provider call, for the identical reason core's comment gives: `should_compact`
/// staying `true` (a pass never updates `TokenHistory`) means escalation can only reach tier 2
/// once before the very last step.
fn scripted_growth_turn(
    fixture_path: &str,
    input_for: impl Fn(u32) -> u64,
) -> Vec<Vec<Result<ProviderEvent, ProviderError>>> {
    let steps = hephaestus_core::config::RETAINED_TAIL_STEPS + 3;
    let mut scripts = Vec::new();
    for k in 0..(steps - 1) {
        scripts.push(vec![
            Ok(ProviderEvent::ToolCallParsed {
                block: 0,
                call: ToolCallRef {
                    id: ToolCallId::new(format!("t{k}")),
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
            content: ContentBlock::text("summary"),
        }),
        finished_with_usage(StopReason::EndTurn, 1),
    ]);
    scripts.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        finished_with_usage(StopReason::EndTurn, input_for(steps - 1)),
    ]);
    scripts
}

/// `AgentIngredients` for this file's tests: one [`DigestingScriptedProvider`], the REAL tool
/// catalog (this crate cannot hand-write a `Tool` — this file's own top doc explains why), an
/// `AllowlistPolicy::v1()` that never consults the approver for `read`, and a configurable
/// `context_window` (compaction.md §2.3) — the one field every other ingredients type in this
/// crate leaves `None`.
struct GrowthIngredients {
    scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    context_window: Option<u32>,
}

impl AgentIngredients for GrowthIngredients {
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
        let scripts = std::mem::take(&mut *self.scripts.lock().unwrap());
        Ok((
            vec![Box::new(DigestingScriptedProvider {
                scripts: Mutex::new(scripts),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "digesting-scripted".to_string(),
                    max_output_tokens: 0,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: self.context_window,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `std::mem::take(&mut *self.scripts.lock().unwrap())` above DRAINS
    /// the whole scripted queue into a throwaway provider — safe to call exactly once per real
    /// `turn/submit`, but every `session/create`/`session/resume`/`session/list` now also asks
    /// for this session's window BEFORE the first real turn runs, which would silently exhaust
    /// the queue early and panic the very next scripted `stream()` call. Answering directly off
    /// `self.context_window` (what `build` would return anyway) is a discovered cost of the
    /// default body's own doc ("cheap, not free"), not a change to this fixture's scripting.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        self.context_window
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
            client: "compaction-e2e/0".to_string(),
        },
    )
}

/// The response of the LAST frame in `out` — architecturally always the response, notifications
/// (if any) coming first (server-crate.md §6.2's response-last ordering).
fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

/// The typed error of the LAST frame in `out` — the mirror image of `expect_response`.
fn expect_error(out: &[ServerMessage]) -> &hephaestus_protocol::ErrorData {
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

/// Returns the session id AND `next_seq` — the caller needs the latter to subscribe from THIS
/// point rather than `Seq(0)`, which would replay `session/create`'s own `SessionStarted`/
/// `Preamble` as catch-up notifications AFTER the `Subscribed` response, breaking every other
/// helper's response-last assumption.
fn create_session_at(
    server: &mut Server,
    id: u64,
    cwd: &Path,
) -> (SessionId, hephaestus_events::Seq) {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "digesting-scripted".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => (summary.id.clone(), summary.next_seq),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

fn subscribe(server: &mut Server, id: u64, session: &SessionId, from_seq: hephaestus_events::Seq) {
    let out = server.handle(msg(
        id,
        Request::Subscribe {
            session: session.clone(),
            from_seq,
        },
    ));
    match expect_response(&out) {
        Response::Subscribed { .. } => {}
        other => panic!("expected Subscribed, got {other:?}"),
    }
}

fn submit_turn(server: &mut Server, id: u64, session: &SessionId) -> Vec<ServerMessage> {
    server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("go")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ))
}

/// Every `stream/event` notification's underlying `Event`, in the order the server emitted
/// them. Exhaustive over `Notification`'s variants, no `_` arm — the same discipline
/// `crates/server/src/dispatch.rs`'s own `frame_labels` test helper already applies.
fn streamed_events(frames: &[ServerMessage]) -> Vec<Event> {
    frames
        .iter()
        .filter_map(|frame| match frame {
            ServerMessage::Response(_) => None,
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { event, .. } => Some(event.clone()),
                Notification::ApprovalRequest { .. }
                | Notification::ApprovalResolved { .. }
                | Notification::QuestionRequest { .. }
                | Notification::TurnProgress { .. }
                | Notification::QuestionResolved { .. } => None,
            },
        })
        .collect()
}

fn position(kinds: &[&str], needle: &str) -> usize {
    kinds
        .iter()
        .position(|k| *k == needle)
        .unwrap_or_else(|| panic!("no {needle:?} event among {kinds:?}"))
}

// ---------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------

/// compaction.md §10 Layer 3: a bare `Server::new` serves `turn/compact` — the both-splits
/// claim (compaction.md §6.3, compaction-plan.md Task 9). Proven by absence: the DEFAULT
/// `NoProvidersConfigured` ingredients fail every `turn/submit` AND every `turn/compact` with
/// the SAME `ErrorData::Storage` "no provider is configured" detail (`dispatch_compact` folds
/// an `ingredients.build` failure into `ErrorData::Storage` exactly like `dispatch_submit_turn`
/// does) — so a `Compaction` capability gate refusing the method first would answer
/// `NotYetServed` instead, which this asserts it does NOT.
#[test]
fn a_bare_server_serves_turn_compact() {
    let mut server = Server::new(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
    );
    server.handle(initialize_msg(1));
    let cwd = unique_temp_dir("bare-serves");
    let (session, _next_seq) = create_session_at(&mut server, 2, &cwd);

    let out = server.handle(msg(
        3,
        Request::Compact {
            session,
            range: None,
            strategy: None,
        },
    ));

    match expect_error(&out) {
        hephaestus_protocol::ErrorData::Storage { detail, .. } => {
            assert!(
                detail.contains("no provider is configured"),
                "expected the ingredients-build failure, got: {detail}"
            );
        }
        other => panic!(
            "turn/compact must be DISPATCHED (not gated) on a bare Server::new; \
             expected ErrorData::Storage, got {other:?}"
        ),
    }
}

/// compaction.md §10 Layer 3 / compaction.md §2.3: a session whose model has no configured
/// `context_window` answers `Unavailable { NoContextWindow }` for the automatic (`range: None`)
/// path — pinned here as the ONE place the manual and automatic paths could plausibly diverge
/// (`PassRequest::Measured`'s own doc: "Also the manual path's `range: None` case"). No turn
/// needs to run at all: `readiness` refuses before ever touching the log's steps.
#[test]
fn no_context_window_and_range_none_is_unavailable_no_context_window() {
    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(GrowthIngredients {
            scripts: Mutex::new(VecDeque::new()),
            context_window: None,
        }),
        Box::new(hephaestus_core::FixedClock::new(0)),
    );
    server.handle(initialize_msg(1));
    let cwd = unique_temp_dir("no-window");
    let (session, _next_seq) = create_session_at(&mut server, 2, &cwd);

    let out = server.handle(msg(
        3,
        Request::Compact {
            session,
            range: None,
            strategy: None,
        },
    ));

    match expect_response(&out) {
        Response::Compacted { outcome, .. } => match outcome {
            hephaestus_protocol::CompactionOutcome::Unavailable { reason } => assert_eq!(
                *reason,
                hephaestus_protocol::CompactionUnavailable::NoContextWindow
            ),
            other => panic!("expected Unavailable {{ NoContextWindow }}, got {other:?}"),
        },
        other => panic!("expected Compacted, got {other:?}"),
    }
}

/// compaction.md §10 Layer 3, the headline scenario: a scripted session driven past the
/// preventive threshold, within one turn, emits `CompactionStarted` -> `Shadow`(s) ->
/// `CompactionCompleted` on `stream/event`, all strictly before the NEXT `RequestStarted` —
/// and that next request's own `MetricSample::CachePrefix` carries
/// `break_reason: HistoryRewritten`, proving `attribute_cache_break`
/// (`crates/providers/src/cache.rs`) really does observe a compaction pass' rewrite rather than
/// shipping unexercised (compaction.md §0.1 measurement 2).
#[test]
fn automatic_compaction_streams_in_order_and_the_next_request_sees_history_rewritten() {
    let cwd = unique_temp_dir("growth");
    let fixture = cwd.join("fixture.txt");
    std::fs::write(&fixture, "hello world\n").expect("write fixture file");

    // window=200, reserve=0 (`max_output_tokens: 0`), preamble=20 (step 0's own usage) =>
    // body_budget=180; threshold fires at body_tokens>=153, i.e. latest_input>=173 — growing by
    // 20/step crosses that well before the last of `RETAINED_TAIL_STEPS + 3` steps (13 with
    // this crate's own constants), the exact arithmetic `crates/core/src/turn.rs`'s
    // `preventive_check_fires_once_the_threshold_is_reached` already proves in isolation.
    let scripts = scripted_growth_turn(&fixture.to_string_lossy(), |k| 20 + 20 * u64::from(k));

    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(GrowthIngredients {
            scripts: Mutex::new(scripts.into_iter().collect()),
            context_window: Some(200),
        }),
        Box::new(hephaestus_core::FixedClock::new(0)),
    );
    server.handle(initialize_msg(1));
    let (session, next_seq) = create_session_at(&mut server, 2, &cwd);
    subscribe(&mut server, 3, &session, next_seq);

    let out = submit_turn(&mut server, 4, &session);
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }

    let events = streamed_events(&out);
    let kinds: Vec<&str> = events.iter().map(Event::kind).collect();

    let started = position(&kinds, "compaction_started");
    let shadow = position(&kinds, "shadow");
    let completed = position(&kinds, "compaction_completed");
    assert!(
        started < shadow,
        "CompactionStarted must precede the Shadow(s): {kinds:?}"
    );
    assert!(
        shadow < completed,
        "the Shadow(s) must precede CompactionCompleted: {kinds:?}"
    );

    let next_request = kinds
        .iter()
        .enumerate()
        .skip(completed + 1)
        .find(|(_, k)| **k == "request_started")
        .map(|(i, _)| i)
        .unwrap_or_else(|| panic!("no request_started after compaction_completed among {kinds:?}"));
    assert!(
        completed < next_request,
        "CompactionCompleted must precede the NEXT RequestStarted: {kinds:?}"
    );

    // The next request's own `MetricSample::CachePrefix` — the first one appended after
    // `next_request` — must carry `break_reason: HistoryRewritten` (compaction.md §5.3).
    let break_reason = events[next_request..]
        .iter()
        .find_map(|event| match &event.body {
            EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::CachePrefix { break_reason, .. },
            }) => Some(*break_reason),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no MetricSample::CachePrefix after the next RequestStarted"));
    assert_eq!(
        break_reason,
        Some(CacheBreakReason::HistoryRewritten),
        "the request immediately after a compaction pass must see its own cache prefix broken \
         by the rewrite, not silently attributed to something else"
    );
}
