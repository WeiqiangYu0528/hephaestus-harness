//! `scripted_daemon` — the deterministic test daemon (web-client-plan.md Task 2, spec §10.2).
//!
//! Exists because `EchoIngredients` never issues a tool call
//! (`crates/tui/tests/end_to_end.rs:1125`), so an approval — the flow the Playwright/Rust
//! integration suites exist to drive — cannot arise against it; a live provider is
//! non-deterministic, costs money, and CI cannot hold a key (spec §10.2). This binary is an
//! `example`, not a `[[bin]]`: `cargo build --release` produces no artifact containing it, and
//! it ships in no release artifact.
//!
//! Two modes (spec §10.2), selected by exactly one of `--echo` / `--plan FILE`:
//! - `--echo`: the real `EchoIngredients`, constructed via `Server::with_ingredients` — which
//!   is what makes `initialize` honestly advertise `v1_without_loop` (construction decides the
//!   advertisement, server-crate.md §6.4.6): `EchoIngredients` never issues a tool call, so no
//!   served `Approvals` path could ever be exercised against it anyway.
//! - `--plan FILE`: a JSON-described [`TurnPlan`] queue, one popped per `turn/submit`, served by
//!   [`QueueIngredients`] over the REAL tool catalog (`hephaestus_core::catalog()`) and the REAL
//!   `AllowlistPolicy::v1()`, constructed via `Server::with_controls` — advertising
//!   `v1_with_controls` (Steering + Approvals served).
//!
//! Everything else is real: a real `TcpListener` (via [`hephaestus_gateway::Listener`]), a real
//! `SessionStore` over a real SQLite file, the real fence and the real per-boot secret, and the
//! real turn loop. Only the model is scripted — which is what the TUI's own layer-2 suite does
//! (`crates/tui/tests/end_to_end.rs` section 7), generalized here from in-test constants to a
//! JSON plan file so a Rust or Playwright test can hand this process a fresh script per run.
//!
//! ## Flags
//!
//! `--db PATH --listen ws://127.0.0.1:PORT [--plan FILE] [--echo] [--protocol-version N]
//! [--method-log PATH] [--assets DIR]`
//!
//! ## Two flags accepted but not yet wired — reported, not invented
//!
//! `--protocol-version N` and `--method-log PATH` are PARSED and VALIDATED so a caller's argv
//! never fails for using them, but neither changes this process's behavior yet:
//!
//! - What `initialize` reports as `protocol_version` is decided entirely inside
//!   `hephaestus_server::dispatch::initialize_at_seam` (`pub(crate)`), which hardcodes
//!   `hephaestus_protocol::PROTOCOL_VERSION`. No public method on `Server` overrides it (the
//!   nearest precedent, `Server::set_approval_timeout`, has no analogue here).
//! - Which methods this process *receives* is decided entirely inside
//!   `Listener::run`'s own accept/handshake/dispatch wiring — the one piece of this crate that
//!   turns an admitted `TcpStream` into the `(WsReader, WsWriter)` pair
//!   `server::transport::spawn_connection` consumes. That wiring lives behind private helpers
//!   (`handshake`, `HandshakeContext`, `fence::decide`, `auth::check`, `ws::upgrade`) that a
//!   caller outside this crate — this file included, since an `example` links the crate the
//!   same way an external consumer does — cannot see or wrap.
//!
//! Both are PROVENANCE: NONE placeholders for a seam Task 2's own file list (`crates/gateway/
//! examples/scripted_daemon.rs`, `crates/gateway/tests/scripted_daemon.rs`,
//! `crates/gateway/Cargo.toml`, `scripts/check_boundaries.py`) does not include a way to add:
//! making either flag work needs either a new `crates/server` public method (out of this
//! task's `crates/gateway/**` scope) or a nontrivial change to `Listener::run`'s own internal
//! wiring, which several rounds of adversarial security review have already hardened and which
//! this task's brief did not ask this change to touch. Reported to the coordinator rather than
//! guessed at (Global Constraint 26) — see the Task 2 completion report for the two candidate
//! fixes.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, PrefixWitness, Policy,
    Provider, ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig,
    ShapedRequest, ShapingDiagnostics, Tool, catalog,
};
use hephaestus_events::{
    BlobSource, ContentBlock, DrainMode, ModelContext, StopReason, ToolCallId, ToolCallRef,
};
use hephaestus_gateway::listen::Endpoint;
use hephaestus_gateway::{GatewayConfig, Listener, config, listen, registry};
use hephaestus_protocol::ModelProfileView;
use hephaestus_server::{AgentIngredients, CoreSystemClock, EchoIngredients, Server, SessionStore, SystemClock};
use serde::Deserialize;
use serde_json::json;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(message) = run(&args) {
        eprintln!("scripted_daemon: {message}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let db = flag_value(args, "--db").ok_or_else(|| "--db PATH is required".to_string())?;
    let listen_value =
        flag_value(args, "--listen").ok_or_else(|| "--listen ws://IP:PORT is required".to_string())?;
    let plan_path = flag_value(args, "--plan");
    let echo = has_flag(args, "--echo");
    let assets_dir = flag_value(args, "--assets").map(PathBuf::from);

    // Accepted for argv compatibility with the Task 2 flag grammar; not yet wired to an
    // effect. See this file's own doc comment for exactly why and what would need to change.
    if let Some(raw) = flag_value(args, "--protocol-version") {
        raw.parse::<u32>()
            .map_err(|_| format!("--protocol-version {raw:?} must be a whole number"))?;
    }
    let _method_log = flag_value(args, "--method-log"); // validated as present, unused — see doc above.

    if echo == plan_path.is_some() {
        return Err("exactly one of --echo or --plan FILE is required".to_string());
    }

    let bind = match listen::parse(&listen_value) {
        Ok(Endpoint::Ws(addr)) => addr,
        Ok(Endpoint::Stdio) => {
            return Err("--listen stdio:// is not supported by this example".to_string());
        }
        Err(e) => return Err(e.to_string()),
    };

    let cwd = std::env::current_dir()
        .map_err(|e| format!("resolving the current directory: {e}"))?
        .canonicalize()
        .map_err(|e| format!("canonicalizing the current directory: {e}"))?;
    let db_abs = absolute_path(&cwd, Path::new(&db));
    let state_dir = resolve_state_dir()?;

    let config = GatewayConfig {
        bind,
        cwd: cwd.clone(),
        db: db_abs.clone(),
        state_dir: state_dir.clone(),
        assets_dir,
        dev_origin: None,
        idle_shutdown: Some(config::IDLE_SHUTDOWN),
    };

    let mut listener = Listener::bind(config).map_err(|e| e.to_string())?;

    // `Listener::bind` deliberately exposes no getter for the secret it minted (Global
    // Constraint 6 — a getter here is a leak waiting for a `dbg!`). Read it back the same way
    // `crates/gateway/tests/gateway_e2e.rs`'s own `read_published_secret` helper does: straight
    // off the just-published registry FILE, never through `registry::discover`. `discover`
    // performs a live `/healthz` probe (spec §6.4), and at this point in `main` the socket
    // `bind` opened is not yet being serviced — `run` (which starts the accept thread) has not
    // been called — so a probe here always observes `Discovery::Stale`, not `Live`; this is
    // Amendment A2's own documented window ("a client that connects in between waits in the
    // kernel's listen backlog rather than being refused") applied to a probe instead of a
    // plain connect.
    let cwd_string = cwd.to_string_lossy().into_owned();
    let record_path = state_dir
        .join("daemons")
        .join(format!("{}.json", registry::key_for_cwd(&cwd_string)));
    let raw = std::fs::read(&record_path).map_err(|e| {
        format!(
            "reading back the registry record `bind` just published at {}: {e}",
            record_path.display()
        )
    })?;
    let record: registry::DaemonRecord = serde_json::from_slice(&raw)
        .map_err(|e| format!("parsing the registry record `bind` just published: {e}"))?;
    let secret_hex = record.secret;

    // Amendment 5: the one machine-readable line this example ever writes to stdout, printed
    // exactly once, flushed, before `run` starts accepting.
    println!(
        "{}",
        json!({"listening": listener.local_addr().to_string(), "secret": secret_hex})
    );
    std::io::stdout()
        .flush()
        .map_err(|e| format!("flushing stdout: {e}"))?;

    let store = SessionStore::open(&db_abs, Box::new(SystemClock))
        .map_err(|e| format!("opening {}: {e}", db_abs.display()))?;

    let mut server = if echo {
        Server::with_ingredients(store, Box::new(EchoIngredients), Box::new(CoreSystemClock))
    } else {
        let plan_path = plan_path.expect("validated above: exactly one of --echo/--plan is set");
        let turns = load_plan(Path::new(&plan_path))?;
        Server::with_controls(
            store,
            Box::new(QueueIngredients::new(turns)),
            Box::new(CoreSystemClock),
        )
    };
    server.set_workspace(cwd);

    listener.run(&mut server).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------------------
// Bare argv parsing (no `clap`, matching `cli`'s own bare-scan discipline)
// ---------------------------------------------------------------------------------------

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == name
            && let Some(value) = rest.next()
        {
            return Some(value.clone());
        }
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn absolute_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// `$HEPH_STATE_DIR` (default `$HOME/.hephaestus`) — mirrors `cli::resolve_state_dir`'s own
/// rules (an empty value is treated as unset; a relative value is rejected) without depending
/// on `cli`, which this crate may not (`ALLOWED["gateway"]` names `server`/`protocol`/`events`
/// only).
fn resolve_state_dir() -> Result<PathBuf, String> {
    match std::env::var("HEPH_STATE_DIR") {
        Ok(value) if !value.is_empty() => {
            let path = PathBuf::from(&value);
            if !path.is_absolute() {
                return Err(format!("HEPH_STATE_DIR must be an absolute path, got {value:?}"));
            }
            Ok(path)
        }
        _ => {
            let home = std::env::var("HOME")
                .map_err(|_| "HOME is not set and HEPH_STATE_DIR is not set".to_string())?;
            Ok(PathBuf::from(home).join(".hephaestus"))
        }
    }
}

// ---------------------------------------------------------------------------------------
// The plan file format and its runtime translation
// ---------------------------------------------------------------------------------------

/// `--plan FILE`'s top-level shape: one [`TurnPlan`] per `turn/submit`, popped in file order.
#[derive(Deserialize)]
struct PlanFile {
    turns: Vec<TurnPlanSpec>,
}

#[derive(Deserialize)]
struct TurnPlanSpec {
    #[serde(default)]
    steps: Vec<StepSpec>,
    #[serde(default)]
    when_exhausted: WhenExhaustedSpec,
}

#[derive(Deserialize)]
struct StepSpec {
    /// Zero or more assistant text blocks, rendered before any tool call in this step.
    #[serde(default)]
    blocks: Vec<String>,
    /// Zero or more tool calls this step's `AssistantMessage` proposes.
    #[serde(default)]
    tool_calls: Vec<ToolCallSpec>,
    stop_reason: StopReasonSpec,
}

#[derive(Deserialize)]
struct ToolCallSpec {
    id: String,
    name: String,
    args: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum StopReasonSpec {
    EndTurn,
    ToolUse,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum WhenExhaustedSpec {
    #[default]
    Panic,
    KeepPolling {
        #[serde(default)]
        end_when_context_mentions: Option<String>,
    },
}

fn load_plan(path: &Path) -> Result<Vec<TurnPlan>, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("reading plan file {}: {e}", path.display()))?;
    let file: PlanFile = serde_json::from_slice(&bytes)
        .map_err(|e| format!("parsing plan file {}: {e}", path.display()))?;
    Ok(file.turns.into_iter().map(turn_plan).collect())
}

fn turn_plan(spec: TurnPlanSpec) -> TurnPlan {
    TurnPlan {
        steps: spec.steps.into_iter().map(step_script).collect(),
        when_exhausted: match spec.when_exhausted {
            WhenExhaustedSpec::Panic => WhenExhausted::Panic,
            WhenExhaustedSpec::KeepPolling {
                end_when_context_mentions,
            } => WhenExhausted::KeepPolling {
                end_when_context_mentions,
            },
        },
    }
}

fn step_script(spec: StepSpec) -> StepScript {
    let mut events: StepScript = Vec::new();
    let mut block = 0u32;
    for text in spec.blocks {
        events.push(Ok(ProviderEvent::BlockFinished {
            block,
            content: ContentBlock::text(text),
        }));
        block += 1;
    }
    for (slot, call) in spec.tool_calls.into_iter().enumerate() {
        events.push(Ok(ProviderEvent::ToolCallParsed {
            block,
            call: ToolCallRef {
                id: ToolCallId::new(call.id),
                slot: u16::try_from(slot).unwrap_or(u16::MAX),
                name: call.name,
                args: call.args,
            },
        }));
        block += 1;
    }
    let stop_reason = match spec.stop_reason {
        StopReasonSpec::EndTurn => StopReason::EndTurn,
        StopReasonSpec::ToolUse => StopReason::ToolUse,
    };
    events.push(Ok(ProviderEvent::Finished {
        stop_reason,
        usage: None,
        cache: CacheObservation {
            hit: false,
            unreported: true,
        },
    }));
    events
}

// ---------------------------------------------------------------------------------------
// ScriptedProvider / QueueIngredients — ported in shape from
// `crates/tui/tests/end_to_end.rs`'s section 7 (`ScriptedProvider`, `QueueIngredients`,
// `TurnPlan`, `WhenExhausted`, `poll_step`, `end_turn_script`), generalized from in-test Rust
// literals to this file's JSON plan format. Not a byte-for-byte copy: the packet handed to this
// task's implementer did not carry that section's source verbatim (a brief defect reported
// separately), so this is a from-scratch, shape-equivalent port built from the fields
// `QueueIngredients::build`'s own call site names (`steps`, `when_exhausted`,
// `context_mentions_needle`, `next_poll`) and from `hephaestus_core::catalog()` /
// `AllowlistPolicy::v1()` / `DrainMode::OneAtATime`, which Task 2's own text specifies.
// ---------------------------------------------------------------------------------------

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;

enum WhenExhausted {
    /// Running out of scripted steps is a defect in the plan, not a case — panics the turn
    /// thread loudly rather than silently returning something a real turn never would.
    Panic,
    /// Keeps the turn open with an improvised, always-allowlisted `bash echo` step, one
    /// boundary poll after another, until `end_when_context_mentions` (if given) appears in
    /// the model context — the mechanism a `turn/interrupt` or `turn/steer` test drives against
    /// (Task 2 test 4; tui-crate-plan.md's Playwright mechanism 2).
    KeepPolling {
        end_when_context_mentions: Option<String>,
    },
}

struct TurnPlan {
    steps: Vec<StepScript>,
    when_exhausted: WhenExhausted,
}

/// One improvised keep-the-turn-open step: an ALLOWLISTED `bash echo` call (so it runs without
/// an approval — nothing here steals the single approval a plan test may already have pending)
/// and `ToolUse`, so the turn takes another boundary poll.
fn poll_step(call_id: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("still working"),
        }),
        Ok(ProviderEvent::ToolCallParsed {
            block: 1,
            call: ToolCallRef {
                id: ToolCallId::new(call_id),
                slot: 0,
                name: "bash".to_string(),
                args: json!({ "command": "echo still-working" }),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: None,
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        }),
    ]
}

/// The step that ends a turn once `KeepPolling`'s needle has been seen.
fn end_turn_script() -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: None,
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        }),
    ]
}

/// `true` when `needle` appears anywhere in `ctx`'s `Debug` rendering. `ModelContext` has no
/// public constructor and no `Serialize` impl (events crate invariant: the closed surface
/// crosses no boundary except through `project()`), so `Debug` is the one textual rendering
/// available to a caller outside `events`/`core` — adequate here because every needle this
/// binary's plans use is model-visible text a `Debug` dump necessarily contains.
fn context_mentions(ctx: &ModelContext, needle: &str) -> bool {
    format!("{ctx:?}").contains(needle)
}

/// A per-turn scripted [`Provider`]: each `stream()` call pops the next step's script off a
/// shared queue, or falls back to [`TurnPlan::when_exhausted`] once the queue runs dry.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
    when_exhausted: WhenExhausted,
    context_mentions_needle: AtomicBool,
    next_poll: AtomicU64,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-daemon"
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        _params: &RequestParams,
        _blobs: &dyn BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        if let WhenExhausted::KeepPolling {
            end_when_context_mentions: Some(needle),
        } = &self.when_exhausted
        {
            self.context_mentions_needle
                .store(context_mentions(ctx, needle), Ordering::Relaxed);
        }
        Ok(ShapedRequest {
            body: json!({}),
            witness: PrefixWitness {
                provider: "scripted-daemon".to_string(),
                model: "scripted-daemon".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let scripted = self
            .steps
            .lock()
            .expect("the script mutex is never poisoned")
            .pop_front();
        let script = match scripted {
            Some(script) => script,
            None => match &self.when_exhausted {
                WhenExhausted::Panic => panic!(
                    "ScriptedProvider exhausted: the turn took more steps than the plan scripted"
                ),
                WhenExhausted::KeepPolling { .. } => {
                    if self.context_mentions_needle.load(Ordering::Relaxed) {
                        end_turn_script()
                    } else {
                        poll_step(&format!(
                            "poll-{}",
                            self.next_poll.fetch_add(1, Ordering::Relaxed)
                        ))
                    }
                }
            },
        };
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients` handing each `turn/submit` the next [`TurnPlan`] off a shared queue — the
/// real tool catalog, the real `AllowlistPolicy::v1()` (so `date` genuinely asks and `echo`
/// genuinely does not), and `DrainMode::OneAtATime` (so a steer is not refused).
struct QueueIngredients {
    turns: Mutex<VecDeque<TurnPlan>>,
}

impl QueueIngredients {
    fn new(turns: Vec<TurnPlan>) -> Self {
        QueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
        }
    }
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
        let plan = self
            .turns
            .lock()
            .expect("the plan mutex is never poisoned")
            .pop_front()
            .expect("QueueIngredients exhausted: more turns submitted than the plan scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(plan.steps.into_iter().collect()),
                when_exhausted: plan.when_exhausted,
                context_mentions_needle: AtomicBool::new(false),
                next_poll: AtomicU64::new(0),
            })],
            catalog(),
            Box::new(AllowlistPolicy::v1()),
            // Ignored by a controls-bearing `Server`: `Server::with_controls` substitutes the
            // real, transport-backed `ChannelApprover` regardless of what a build returns here
            // (server-crate.md §6.4.6) — carried only so this type satisfies the trait.
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-daemon".to_string(),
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

    fn roster(&self) -> Vec<ModelProfileView> {
        vec![]
    }
}
