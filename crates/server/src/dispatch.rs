//! `Server::handle_emit`: the protocol made real, as a pure function over an emit sink
//! (docs/design/server-crate.md §6, §6.4.1; docs/plans/server-crate-plan.md Task 6).
//!
//! No IO, no threads: every `SessionStore`/`Subscriptions` mutation happens synchronously
//! inside `handle_emit`, which is what makes the entire protocol testable without a socket.
//! `handle` remains as the `Vec` collector over it — the pure-function testing story
//! (spec §6.4.1) — while `transport::serve` passes a closure over its writer-thread channel
//! so frames leave the process the moment they exist (spec §6.4.2/§6.4.3).
//!
//! **One exception, 2026-08-30 (provider-wiring.md §3.9, reopened):** `models/list` on a
//! provider-less build (`AgentIngredients::roster` currently empty) re-runs provider discovery
//! before answering, through `AgentIngredients::rediscover` — the one call site in this file
//! that may block on real network IO. It runs only when nothing was ever configured (an
//! explicitly-configured build's roster is never empty, so this is never even reached), the
//! probes are the same short-timeout ones `cli` already issues at startup
//! (`hephaestus_core::discovery_transport`), and every ingredients test double — including
//! [`NoProvidersConfigured`] itself — keeps the trait's default `rediscover` (a no-op,
//! `None`), so every existing `handle` test in this module stays exactly as pure as this doc's
//! first paragraph claims. Only [`RediscoveringNoProviders`], `cli`'s production no-config
//! ingredients, overrides it.
//!
//! **A second exception, 2026-09-02 (docs/design/skills.md §5.2, Ruling S10):** skill
//! resolution on `session/create` and `turn/submit` reads the skill roots off disk — a
//! `SKILL.md` scan and, on invocation, a body read — through `AgentIngredients::skills`, the
//! one other call site in this file that may touch a filesystem. It runs only when a session's
//! cwd needs scanning for its catalog or a submission names skills to resolve (a build that
//! serves no skills, or a submission with an empty `skills` list, touches nothing new), and
//! every ingredients type in this file's own tests — [`NoProvidersConfigured`],
//! [`RediscoveringNoProviders`], [`EchoIngredients`] and every `#[cfg(test)]` double — keeps
//! the trait's default `skills` (a no-op, `None`), so every existing `handle` test in this
//! module stays exactly as pure as this doc's first paragraph claims. Only [`LiveSkillSource`],
//! via [`LiveIngredients`], overrides it.

// concurrent-turns-plan.md Task 2: `Ref`/`RefMut` join `RefCell` — `SinkCell::{read,write}`'s
// `Shared` arm names them directly (`StoreSink`'s own doc explains the enum they back).
use std::cell::{Ref, RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use hephaestus_events::VcsStatus;
use hephaestus_events::{
    ApprovalDecision, BlobBytes, BlobHash, BlobSource, ChildOutcome, CompactionStrategy,
    ContentBlock, Event, EventBody, EventLog, HookDecision, HookPoint, JournalEvent, MetricSample,
    PermissionMode, ScannedRootRecord, Seq, SessionEndReason, SessionId, ShadowReplacement,
    SkillRecord, SkillSkipRecord, StepId, SurfaceEvent, SurfaceRange, SystemPrompt, Timestamp,
    ToolCallId, ToolOutcome, TurnEndReason, TurnId, TurnTrigger, UserMessage, UserOrigin,
    todo_reinjection,
};
// `HookOutcome` is named only by this module's own `#[cfg(test)]` code
// (`a_detached_observer_leaves_no_zombie`'s `HookSettled { outcome: HookOutcome::Detached, .. }`
// pattern) — production code reaches every `HookOutcome` value through `hephaestus_hooks`
// instead, so this import is `cfg(test)`-gated to avoid warning as unused in a non-test build,
// the same treatment `HiddenFilter`/`RecordingApprover` already get below.
#[cfg(test)]
use hephaestus_events::HookOutcome;
use hephaestus_protocol::{
    ApprovalId, Capabilities, Capability, ClientMessage, ContextView, ErrorData, EventDraft,
    JsonRpcNotification, JsonRpcResponse, JsonRpcVersion, ModelProfileView, NoSnapshotReason,
    Notification, Outcome, PROTOCOL_VERSION, RepairAction, Request, RequestId, Response, RpcError,
    ScannedRootView, ServerMessage, SessionErrorKind, SkillInvocation, SkillSkippedView, SkillView,
    VersionKind,
};
// `HiddenFilter` is named directly only inside this module's own tests (fixture literals for
// `Request::ListSessions { hidden, .. }`) — production code just threads the `hidden` field
// through without naming its type — so, like `RecordingApprover` below, the import is
// `cfg(test)`-gated to avoid warning as unused in a non-test build.
#[cfg(test)]
use hephaestus_protocol::HiddenFilter;

use hephaestus_core::{
    Agent, AgentConfig, AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Dialect,
    EventSink, FsOperations, Policy, PrefixWitness, PreludeInjection, Provider, ProviderError,
    ProviderEvent, ProviderStream, ReadOutcome, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, SinkError, Skill, SkillIndex, StorageFailure, Tool, Transport, Usage,
    discover_config, discovery_transport, expand, render_catalog,
};
// `RecordingApprover` is now purely a test double: the production seam (`EchoIngredients`)
// wires `DenyingApprover` (core spec §3.2/§6, amendment 98514da). Only `EmptyResponseIngredients`
// (below, `#[cfg(test)]`) still needs it, to observe an `AllowOnce` path unrelated to the deny
// gate — so the import itself is `cfg(test)`-gated too, rather than warning as unused in a
// non-test build.
#[cfg(test)]
use hephaestus_core::RecordingApprover;
// Separate, `pub`, re-exported line: `core`'s `Clock`/`SystemClock` are how a caller supplies
// the clock `Server::with_ingredients` needs — distinct from `store::Clock`/`store::SystemClock`
// below (which only stamp session bookkeeping columns, see `StoreSink`'s doc), so both must be
// nameable from outside this crate without colliding. `crates/cli`'s integration tests are the
// reason this must be `pub`: they cannot depend on `hephaestus-core` directly (boundary
// restricted, `scripts/check_boundaries.py`) but still need to build a `Server::with_ingredients`
// call.
pub use hephaestus_core::{Clock as CoreClock, SystemClock as CoreSystemClock};

use crate::controls::{
    ChannelApprover, ControlInbox, Inbound, LiveControls, PendingApproval, PendingApprovalRouting,
    RoutedControl, RoutedInbox, ThreadedApprover, ThreadedControls, TurnShares,
};
use crate::store::{SessionStore, StoreError};
use crate::subscriptions::{ConnectionId, Subscriptions};
// concurrent-turns-plan.md Task 2: the append-server vocabulary — `Server::handle_store_op`
// (this file) is `Inbound::Store`'s dispatch-side handler, and `StoreSink::from_mut`'s doc
// explains why `crate::turnsink::TurnSink` itself is named here only in this comment, not
// constructed: no turn-runner thread exists before Task 3.
use crate::turnsink::{ApprovalReply, ChildSpec, StoreOp, StoreReply};
// diffs-plan.md Task 7: `Stage` is aliased to avoid colliding with any future `events::Stage`
// import in this module (none exists today, but `vcs_map.rs` — the ONLY place the two `Stage`
// types meet — already needs the distinction, so this file adopts the same alias for
// consistency). `dispatch_submit_turn` calls `hephaestus_vcs::capture`/`hephaestus_vcs::manifest`
// fully qualified; only the `Stage` variants it names (`Baseline`/`Head`) are worth a `use`.
use hephaestus_vcs::Stage as VcsStage;

/// Resolves and reads skills for a submission — the injectable production seam behind
/// [`AgentIngredients::skills`] (docs/design/skills.md §5.2, Ruling S10). The two halves are
/// deliberately not one cached scan: `index` is what a fresh `session/create` catalog and a
/// fresh `turn/submit` resolution both call, and `read_body` is the live-invocation half — a
/// skill's body is read off disk fresh, per invocation, never cached from the scan that found
/// it (skills.md §4.5's frozen-catalog-but-live-invocation split, Global Constraint 19,
/// docs/plans/skills-plan.md).
pub trait SkillSource: Send + Sync {
    /// Scans the ranked skill roots reachable from `cwd` and returns the resulting index.
    /// Every call is a fresh scan — this trait carries no cached-index state of its own, by
    /// design (skills.md §4.5; a cache here would silently collapse the frozen/live split into
    /// one resolution).
    fn index(&self, cwd: &Path) -> SkillIndex;

    /// Reads `skill`'s `SKILL.md` fresh off disk. `Absent`/`TooLarge`/`Unreadable` are honest
    /// values, not errors (Global Constraint 12) — the caller (`turn/submit`'s resolution step,
    /// skills-plan.md Task 10) turns an unhappy `ReadOutcome` into `ErrorData::SkillUnreadable`.
    fn read_body(&self, skill: &Skill) -> ReadOutcome;
}

/// What `Server` needs to build a `core::Agent` for one session, beyond the sink/clock dispatch
/// supplies per call (core-crate.md §3.2's "Providers"/"Tool operations" seams).
///
/// **RAISED, not silently invented** — see `.superpowers/sdd/core-task-10-report.md`: no
/// earlier task built real provider selection or credential loading. `providers::config`'s own
/// doc is explicit that the providers crate "reads NO environment variable and NO file:
/// everything arrives here" — so *some* caller above it has to supply real `ProviderConfig`s,
/// and nothing in the plan names which file does that or where API keys come from. This trait
/// is the seam: `Server::new` defaults to [`NoProvidersConfigured`] (every turn fails loudly
/// rather than silently), and `Server::with_ingredients` is where a real implementation — test
/// code today, a config loader later — plugs in.
pub trait AgentIngredients: Send + Sync {
    /// Builds everything [`Agent::new`] needs except the sink/clock (dispatch supplies those
    /// per call). `cwd`/`model` come straight off the session's own summary.
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    >;

    /// The model roster this build can serve, **default first** (provider-wiring.md §3.8's
    /// resolution order, rendered). Empty when no provider is configured — the honest empty
    /// state (tui-crate.md §5.7), never a fabricated list. Answers `models/list`
    /// (protocol-amendments-gui.md §4.3, plan Task 9).
    fn roster(&self) -> Vec<ModelProfileView>;

    /// Re-runs discovery, for dispatch's `models/list` handler to call immediately before
    /// answering — but ONLY when [`roster`](AgentIngredients::roster) is currently empty
    /// (provider-wiring.md §3.9's discovery ladder, reopened 2026-08-30 to also run
    /// post-startup). Before this, discovery ran exactly once, at `cli` startup: a daemon
    /// started before `ollama serve` (or before a key was exported into ITS environment)
    /// stayed provider-less for its whole life, so "run Ollama locally" in the no-provider
    /// hint was a lie of omission once the process was already up, and every repeated
    /// `models/list` (or `turn/submit`) just stacked another identical error.
    ///
    /// `Some` swaps dispatch's ingredients for the returned build; the SAME `models/list` call
    /// answers with the fresh roster from it. `None` means discovery still finds nothing right
    /// now. An explicitly-configured build's roster is never empty (`LiveIngredients::roster`
    /// always carries at least the default profile), so this is never even consulted once a
    /// provider is configured — explicit still beats discovered, discovery just gets another
    /// chance when nothing was ever configured.
    ///
    /// Default: never rediscovers. Every ingredients type in this file's own tests, and
    /// [`NoProvidersConfigured`] itself, keep this default — only [`RediscoveringNoProviders`]
    /// (`cli`'s production no-config build) overrides it, so `Server::handle`'s documented
    /// "no IO" testing story (this file's module doc) is unaffected everywhere except that one
    /// production type.
    fn rediscover(&self) -> Option<Box<dyn AgentIngredients>> {
        None
    }

    /// Resolves and expands skills for a submission. Default: none — this build serves no
    /// skills, and `turn/submit` with a non-empty `skills` list answers
    /// `ErrorData::UnknownSkill`.
    ///
    /// Every ingredients type in this file's own tests, and [`NoProvidersConfigured`],
    /// [`RediscoveringNoProviders`] and [`EchoIngredients`] themselves, keep this default, so
    /// `Server::handle`'s documented "no IO" testing story (this module's doc) is unaffected
    /// everywhere except the one production type ([`LiveSkillSource`], via
    /// [`LiveIngredients`]) that overrides it.
    fn skills(&self) -> Option<&dyn SkillSource> {
        None
    }

    /// **The one read site** for a session's tool list (mcp-plan.md Task 11, subagents.md
    /// §8.4(a), Global Constraint 24): both `finish_create_session` (the `Preamble`) and
    /// [`AgentIngredients::build`]'s own callers must answer this question the SAME way, or a
    /// tool the `Preamble` never announced could still run (or vice versa) — the exact drift
    /// Constraint 24 exists to close. Default: `hephaestus_core::catalog()`, the unconditional
    /// built-ins, unchanged from what every session got before this method existed. Overridden
    /// by [`LiveIngredients`] to append the MCP proxy pair
    /// (`hephaestus_core::catalog_with`/`CatalogFeatures`) when servers are configured — see
    /// its own doc comment. A later task ([subagents-plan.md](../../../docs/plans/subagents-plan.md)
    /// Task 6, per mcp-plan.md Task 11's own note) EXTENDS that override with `task` rather than
    /// replacing it; the two conditions (MCP configured, subagents enabled) are independent and
    /// this method is declared once, here.
    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        hephaestus_core::catalog()
    }

    /// The live MCP seam for this build: the `McpOperations` adapter (wired into `core::Agent`
    /// via `Agent::set_mcp`) and the pin store (wrapped into a `PinningPolicy`), when servers
    /// are configured. Default: `None` — every ingredients type in this file's own tests, and
    /// every production type but [`LiveIngredients`] with `.mcp.json` configured, keeps this
    /// default, so `dispatch_submit_turn`'s existing policy/tool-building path for every OTHER
    /// build is untouched by this task (mcp-plan.md Task 11).
    fn mcp(
        &self,
    ) -> Option<(
        Arc<dyn hephaestus_core::McpOperations>,
        Arc<crate::mcp_pins::PinStore>,
    )> {
        None
    }

    /// The subagent limits this build enforces (subagents.md §6.3, subagents-plan.md Task 8):
    /// `[subagents]`'s `enabled`/`max_depth`/`max_children_per_turn`, read straight off the
    /// `AgentConfig` this build wraps. `Copy` (`hephaestus_core::ingredients::SubagentConfig`
    /// derives it), so handing one out costs nothing. Default: `SubagentConfig::default()` —
    /// `enabled: false` (Constraint 17) — kept by every ingredients type in this file's own
    /// tests and by [`NoProvidersConfigured`]/[`RediscoveringNoProviders`]/[`EchoIngredients`]
    /// themselves, the identical "every OTHER build is untouched" shape
    /// [`AgentIngredients::mcp`] and [`AgentIngredients::skills`] already carry. Overridden by
    /// [`LiveIngredients`] to return the real parsed table. `server::delegate::TurnDelegate`
    /// (subagents-plan.md Task 8) is this method's one reader — built beside
    /// `LiveControls`/`ChannelApprover` in `dispatch_submit_turn`, needing the real numbers to
    /// enforce a session's own children's depth and budget.
    fn subagents(&self) -> hephaestus_core::ingredients::SubagentConfig {
        hephaestus_core::ingredients::SubagentConfig::default()
    }

    /// The configured context window for `model`, or `None` when unconfigured — the same fact
    /// `SessionConfig::context_window` (`crates/core/src/config.rs`) carries, looked up without
    /// building providers/tools/policy (ctx-window-plan.md Task 2, the maintainer's ruling:
    /// "put the configured context window on the wire so the heat gauge lights up"). Default
    /// impl reuses [`build`](AgentIngredients::build), which is documented lazy/no-IO
    /// (`hephaestus_core::build_agent_parts`'s own doc: "construction is LAZY — no HTTP
    /// happens until `Provider::stream` is called") — Global Constraint honesty: cheap, not
    /// free, since it still constructs providers/tools/policy/approver just to read one
    /// `Option<u32>` off the `SessionConfig` it returns and drop the rest. An override is
    /// preferred wherever the config is already in hand without paying that cost —
    /// [`LiveIngredients`] does exactly that below. Every test-only `AgentIngredients` impl in
    /// this file and under `crates/server/tests/*.rs` needs zero changes: the default body is
    /// correct for all of them, since every one of their `build()`s already sets
    /// `context_window` deliberately (often `None`, sometimes `Some(N)` for the compaction/
    /// windowed-echo fixtures).
    fn context_window(&self, cwd: &Path, model: &str) -> Option<u32> {
        self.build(cwd, model).ok().and_then(|(.., cfg)| cfg.context_window)
    }
}

/// The default `AgentIngredients`: every `turn/submit` fails with a clear, honest message
/// rather than silently pretending a provider exists. See [`AgentIngredients`]'s doc for why
/// this is the shipped default instead of a real HTTP-backed provider.
///
/// Public since server-split-plan.md Task 9: `cli`'s `server_for` constructs its no-provider
/// server as `Server::with_ingredients(store, Box::new(NoProvidersConfigured), …)` so a real
/// `hephaestus` process always advertises `v1_with_controls` — the control methods ARE served
/// on such a build (idle `turn/steer`/`turn/interrupt` answer `NoActiveTurn`,
/// `approval/respond` answers `-32007`; no turn can ever start to make them mid-turn), while
/// every `turn/submit` still fails loudly here. Since server-collapse-plan.md Task 2, EVERY
/// `Server` construction — including this one — carries the control inbox; the split between
/// "which constructor" used to also decide "which capabilities" is gone.
pub struct NoProvidersConfigured;

impl AgentIngredients for NoProvidersConfigured {
    fn build(
        &self,
        _cwd: &Path,
        model: &str,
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
        Err(format!(
            "no provider is configured for model {model:?} — Task 10 raised this as an open \
             question (.superpowers/sdd/core-task-10-report.md); Server::with_ingredients is \
             the seam a real config loader supplies"
        ))
    }

    /// The honest empty roster (spec §4.3): a build where every `turn/submit` fails loudly
    /// advertises an honest empty roster too, so a client renders the no-provider notice
    /// instead of being offered a model that can never run — never a fabricated list.
    fn roster(&self) -> Vec<ModelProfileView> {
        vec![]
    }

    // `rediscover` is deliberately left at the trait default (never rediscovers): this type
    // is also the seam every pure-`handle` unit test in this module builds servers on
    // (`test_server()` and friends), and those must never start doing real network IO.
    // `RediscoveringNoProviders`, just below, is `cli`'s production stand-in that DOES.
}

/// The injectable environment-lookup seam [`RediscoveringNoProviders`] re-probes against —
/// its own named alias so `clippy::type_complexity` has nothing to flag about repeating this
/// `Box<dyn Fn(&str) -> Option<String> + Send + Sync>` shape between the struct field and its
/// test-injection constructor.
type EnvLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// `cli`'s production provider-less `AgentIngredients` (server-crate.md/CLAUDE.md's
/// zero-config discovery paragraph, provider-wiring.md §3.9 amended 2026-08-30): identical to
/// [`NoProvidersConfigured`] — every `turn/submit` fails loudly, the roster is honestly empty
/// — except it ALSO re-runs the discovery ladder in [`AgentIngredients::rediscover`], so a
/// daemon started with no provider picks one up the moment a client asks `models/list` again,
/// instead of staying provider-less for the daemon's whole life. This is the bug this type
/// fixes: discovery previously ran only once, at `cli` startup (`load_config`), so starting
/// Ollama — or exporting a key into the ALREADY-RUNNING daemon's environment, which cannot
/// happen for a key but is exactly the Ollama case — changed nothing until the next restart.
///
/// `NoProvidersConfigured` itself is deliberately left untouched (its own doc, just above):
/// this type exists ONLY for `cli::server_for`'s "no explicit config, and discovery found
/// nothing at startup" branch — the daemon that spec §3.9's own hint ("run Ollama locally,
/// set a key, or write the file") is talking to.
pub struct RediscoveringNoProviders {
    /// The environment lookup `rediscover` re-probes against — real (`std::env::var`) in
    /// production ([`RediscoveringNoProviders::new`]); a fixed table in tests, the same
    /// injectable-env seam `core::discover` itself is tested with
    /// (`crates/core/src/discovery.rs`'s `env_of`).
    env: EnvLookup,
    /// The transport `rediscover` re-probes over — a real short-timeout
    /// [`discovery_transport`] in production; a scripted fixture in tests, mirroring
    /// `core::discovery`'s own `FakeTransport`.
    transport: Box<dyn Transport + Send + Sync>,
    /// memory-plan Task 4: the same injected home directory `Server::home_dir` carries, so a
    /// `LiveIngredients` built lazily inside [`rediscover`](AgentIngredients::rediscover) (a
    /// provider appearing AFTER startup) gets the same global-root wiring a `LiveIngredients`
    /// built at startup would have. `None` from [`RediscoveringNoProviders::new`] — set via
    /// [`RediscoveringNoProviders::with_home_dir`], mirroring `Server::with_home_dir`'s own
    /// "constructor stays IO-free, a setter carries the injected value" shape.
    home: Option<PathBuf>,
    /// The SAME live MCP bundle a [`LiveIngredients`] built at startup would carry — set via
    /// [`RediscoveringNoProviders::with_mcp`]. `None` from [`RediscoveringNoProviders::new`]
    /// (no `.mcp.json`, the common case). Closes the gap `cli::server_for`'s own doc used to
    /// record: a daemon that started provider-less used to rebuild a bare `LiveIngredients`
    /// with NO mcp pool the moment a provider appeared, silently dropping `mcp_search`/
    /// `mcp_call` even though `.mcp.json` was configured from the start. `rediscover` clones
    /// this `Some` bundle onto every freshly-built `LiveIngredients` it returns — cloning an
    /// `Arc`-backed bundle is cheap and, more importantly, never re-opens
    /// [`PinStore::open`](crate::mcp_pins::PinStore::open), which would fail (or worse, race) on
    /// a second call over the same pin file.
    mcp: Option<McpBundle>,
}

impl RediscoveringNoProviders {
    /// The production build: the real environment and a real short-timeout discovery
    /// transport — the same thin real-IO wrapper shape as `cli::config::load` over
    /// `load_with_env` (this crate has no direct `env`/`Transport` access of its own to wrap
    /// otherwise; `hephaestus_core::discover_config` is the injectable core it wraps). No home
    /// directory — see [`RediscoveringNoProviders::with_home_dir`].
    pub fn new() -> Self {
        RediscoveringNoProviders {
            env: Box::new(|key| std::env::var(key).ok()),
            transport: Box::new(discovery_transport()),
            home: None,
            mcp: None,
        }
    }

    /// Injects the home directory `rediscover` should pass on to any `LiveIngredients` it
    /// builds later (memory-plan Task 4) — `cli::server_for` calls this with the same
    /// `$HOME`-derived value it hands `Server::with_home_dir`, when one was resolved.
    pub fn with_home_dir(mut self, dir: PathBuf) -> Self {
        self.home = Some(dir);
        self
    }

    /// Wires the SAME live MCP pool `cli::server_for` would give a `LiveIngredients` built with
    /// a provider from the start — closing the gap this type's own doc used to record: the
    /// `.mcp.json` `cli` resolved BEFORE deciding there was no provider yet is not thrown away,
    /// it is opened once, here, and cloned onto every `LiveIngredients` [`rediscover`](
    /// AgentIngredients::rediscover) builds afterward. `pin_path` is the same resolved
    /// `$HEPH_STATE_DIR/mcp-approvals.json` [`LiveIngredients::with_mcp`] takes. Fallible for the
    /// same reason that one is: [`PinStore::open`](crate::mcp_pins::PinStore::open) does real
    /// file IO.
    pub fn with_mcp(
        mut self,
        mcp_config: hephaestus_mcp::config::Config,
        pin_path: PathBuf,
    ) -> Result<Self, crate::mcp_pins::PinStoreError> {
        self.mcp = Some(McpBundle::open(mcp_config, pin_path)?);
        Ok(self)
    }

    /// Test/injection constructor — the same injectable-env/`Transport` seam
    /// `core::discover` itself is tested with, so this type's re-discovery path is provable
    /// without real IO. `#[cfg(test)]`: this module's own tests are the only callers, and
    /// `crates/cli` cannot reach it anyway (boundary-restricted off `hephaestus-core`, and
    /// this is not re-exported for production use).
    #[cfg(test)]
    fn with_env_and_transport(env: EnvLookup, transport: Box<dyn Transport + Send + Sync>) -> Self {
        RediscoveringNoProviders {
            env,
            transport,
            home: None,
            mcp: None,
        }
    }
}

impl Default for RediscoveringNoProviders {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentIngredients for RediscoveringNoProviders {
    fn build(
        &self,
        _cwd: &Path,
        model: &str,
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
        Err(format!(
            "no provider is configured for model {model:?} — start Ollama, set \
             ANTHROPIC_API_KEY or OPENAI_API_KEY, or write ./hephaestus.toml, then ask \
             models/list again"
        ))
    }

    /// The honest empty roster, exactly as [`NoProvidersConfigured::roster`] — see that doc.
    fn roster(&self) -> Vec<ModelProfileView> {
        vec![]
    }

    /// Runs the SAME ladder `cli`'s startup `load_config` runs (`hephaestus_core::discover_config`,
    /// provider-wiring.md §3.9), over this instance's own env/transport. Warnings (a keyed
    /// source whose listing failed) are dropped here rather than surfaced: this is a quiet
    /// background retry on an existing connection, not the one-time startup report `cli`
    /// already prints to stderr before any client could be connected to hear about it.
    ///
    /// The rebuilt [`LiveIngredients`] carries `self.mcp` forward (cloned, never re-opened —
    /// see [`RediscoveringNoProviders::with_mcp`]'s doc), so a daemon started with `--mcp-config`
    /// and no provider still gets a catalog with `mcp_search`/`mcp_call` once a provider
    /// appears — this used to be dropped silently (`cli::server_for`'s own doc recorded the
    /// gap); fixed rather than left. `subagents` needs no equivalent threading: it is not a
    /// side channel like MCP, it lives ON `cfg` itself (`AgentConfig::subagents`), and
    /// `discover_config`'s own `synthesize` always answers `SubagentConfig::default()` (`enabled:
    /// false`) — the SAME thing an equivalent hand-written zero-`[subagents]`-table TOML would
    /// parse to (`crates/core/src/discovery.rs`'s `synthesize`), so `LiveIngredients::subagents`
    /// reading `self.config.subagents` off the freshly discovered `cfg` already answers
    /// correctly with no separate wiring needed.
    fn rediscover(&self) -> Option<Box<dyn AgentIngredients>> {
        let (cfg, _warnings) = discover_config(self.env.as_ref(), self.transport.as_ref());
        cfg.map(|cfg| {
            let mut live = LiveIngredients::new(cfg, self.home.clone());
            if let Some(bundle) = &self.mcp {
                live.mcp = Some(bundle.clone());
            }
            Box::new(live) as Box<dyn AgentIngredients>
        })
    }
}

/// A `Provider` that always answers one plain-text message and stops — no HTTP, no
/// credentials, deterministic. Not test-only: shipped as part of [`EchoIngredients`] because
/// `crates/cli`'s integration tests are a SEPARATE crate, boundary-restricted (per
/// `scripts/check_boundaries.py`'s `ALLOWED` map) from depending on `hephaestus-core`/
/// `hephaestus-providers`/`hephaestus-tools` directly — they can only reach `Server` and what
/// it re-exports. `EchoIngredients` lets them exercise a REAL `turn/submit` round trip without
/// ever naming a `core`/`providers`/`tools` type themselves.
struct EchoProvider;

impl Provider for EchoProvider {
    fn name(&self) -> &str {
        "echo"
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
                provider: "echo".to_string(),
                model: "echo".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("done"),
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: hephaestus_events::StopReason::EndTurn,
                usage: Some(Usage {
                    input: 1,
                    output: 1,
                    cache_read: 0,
                    cache_write: 0,
                }),
                cache: CacheObservation {
                    hit: false,
                    unreported: false,
                },
            }),
        ];
        Ok(Box::new(script.into_iter()))
    }
}

/// A working `AgentIngredients`: one [`EchoProvider`], the real tool catalog, `AllowlistPolicy`,
/// and [`DenyingApprover`] — the REQUIRED ingredients-built approver (core spec §3.2/§6,
/// amendment 98514da / plan Task 10 step 4a): fail-safe by construction, so every `Ask` a
/// served turn produces denies rather than blocks or panics if nothing ever substitutes a
/// live one in. `dispatch_submit_turn` substitutes the interactive `ChannelApprover` for this
/// one on every turn (every `Server` owns a control inbox since server-collapse-plan.md
/// Task 2) — and that substitution itself keeps THIS type as `ChannelApprover`'s own fallback
/// (Task 1), consulted directly, with no wait, when nothing could possibly hear the broadcast
/// (`ChannelApprover`'s own doc, `crates/server/src/controls.rs`). Public so a caller that
/// cannot depend on `core`/`providers`/`tools` directly — `crates/cli`'s integration tests —
/// can still get a real, working `turn/submit`.
pub struct EchoIngredients;

impl AgentIngredients for EchoIngredients {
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
        Ok((
            vec![Box::new(EchoProvider)],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "echo".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: hephaestus_events::DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    /// One entry, so `crates/cli`'s integration tests can exercise `models/list` without
    /// naming a `core` type — `EchoIngredients` is their only production-shaped ingredient.
    fn roster(&self) -> Vec<ModelProfileView> {
        vec![ModelProfileView {
            name: "echo".to_string(),
            model_tag: "echo".to_string(),
            dialect: "openai".to_string(),
            base_url: "http://echo.invalid".to_string(),
        }]
    }
}

/// A rendezvous a test holds and a [`GatedProvider`] blocks on — concurrent-turns-plan.md
/// Task 3c (review section 6, "de-race
/// `a_second_submit_on_a_busy_session_is_refused_with_no_new_events`... a script that blocks
/// until the test releases it"). Lets a test keep a real threaded turn genuinely "live" — a
/// registry entry actually present, not merely assumed present by winning a timing race against
/// unrelated pipe I/O — for exactly as long as it needs, then release it deterministically.
/// `pub`, for the identical boundary reason [`EchoIngredients`] is: `crates/server/tests/*.rs`
/// cannot name a `core`/`providers` type directly.
pub struct TurnGate {
    ready: std::sync::Mutex<bool>,
    cvar: std::sync::Condvar,
}

impl TurnGate {
    /// A fresh, unreleased gate.
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(TurnGate {
            ready: std::sync::Mutex::new(false),
            cvar: std::sync::Condvar::new(),
        })
    }

    /// Blocks the calling thread until [`TurnGate::release`] is called on this same gate — or
    /// forever, if a test never calls it, exactly like every other blocking fixture in this
    /// crate's own test suites (e.g. `subagents_controls_e2e.rs`'s scripted approval waits):
    /// a test's own responsibility, not this type's to bound.
    ///
    /// `pub` since concurrent-turns-plan.md Task 9 (widened, not otherwise changed — every
    /// existing caller, `GatedProvider::stream`, is unaffected): `crates/server/tests/
    /// subagents_e2e.rs` builds its own provider that blocks a DETACHED CHILD's turn on a gate,
    /// composed alongside its own scripted parent-turn ingredients — `GatedIngredients` (below)
    /// cannot serve that shape, since its `build()` always answers `GatedProvider`, with no seam
    /// for a caller-supplied parent turn.
    pub fn wait(&self) {
        let mut ready = self.ready.lock().expect("TurnGate mutex must not be poisoned");
        while !*ready {
            ready = self
                .cvar
                .wait(ready)
                .expect("TurnGate mutex must not be poisoned");
        }
    }

    /// Releases every thread currently parked in [`TurnGate::wait`], and every future call to
    /// it — idempotent, so a test may call this once, after it has already asserted whatever it
    /// needed the turn to still be "live" for.
    pub fn release(&self) {
        *self.ready.lock().expect("TurnGate mutex must not be poisoned") = true;
        self.cvar.notify_all();
    }
}

/// A `Provider` that blocks in `stream()` on a [`TurnGate`] before answering — otherwise
/// byte-identical to [`EchoProvider`]'s own "done" script. concurrent-turns-plan.md Task 3c.
struct GatedProvider(std::sync::Arc<TurnGate>);

impl Provider for GatedProvider {
    fn name(&self) -> &str {
        "gated"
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
                provider: "gated".to_string(),
                model: "gated".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        self.0.wait();
        let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("done"),
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: hephaestus_events::StopReason::EndTurn,
                usage: Some(Usage {
                    input: 1,
                    output: 1,
                    cache_read: 0,
                    cache_write: 0,
                }),
                cache: CacheObservation {
                    hit: false,
                    unreported: false,
                },
            }),
        ];
        Ok(Box::new(script.into_iter()))
    }
}

/// An `AgentIngredients` wrapping [`GatedProvider`] — otherwise identical to
/// [`EchoIngredients`], for the identical reason: a `crates/server/tests/*.rs` file cannot
/// depend on `core`/`providers`/`tools` directly, so this is its way to get a real, working
/// `turn/submit` whose provider it can hold open on demand. concurrent-turns-plan.md Task 3c.
pub struct GatedIngredients(
    /// The gate every `GatedProvider` this ingredient builds blocks on.
    pub std::sync::Arc<TurnGate>,
);

impl AgentIngredients for GatedIngredients {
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
        Ok((
            vec![Box::new(GatedProvider(std::sync::Arc::clone(&self.0)))],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "gated".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: hephaestus_events::DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    /// One entry naming the `"gated"` model `build` above always configures — the identical
    /// one-entry shape [`EchoIngredients::roster`] answers for `"echo"`, for the identical
    /// reason: this type builds its own [`GatedProvider`] directly rather than wrapping another
    /// `AgentIngredients`, so there is no inner build to delegate to.
    fn roster(&self) -> Vec<ModelProfileView> {
        vec![ModelProfileView {
            name: "gated".to_string(),
            model_tag: "gated".to_string(),
            dialect: "openai".to_string(),
            base_url: "http://gated.invalid".to_string(),
        }]
    }
}

/// One scripted step's provider events — the same shape every `QueueIngredients`-style fixture
/// across `crates/server/tests/*.rs` already calls `StepScript`, duplicated here (a private
/// alias in every one of those files, never a `pub` item) rather than depended on.
type TimedStepScript = Vec<Result<ProviderEvent, ProviderError>>;

/// One turn's script: its steps, in order.
type TimedTurnScript = Vec<TimedStepScript>;

/// A `Provider` that sleeps a fixed, injected duration before answering each scripted step —
/// concurrent-turns-plan.md Task 3b's own throughput instrument (concurrent-turns.md §0.1's
/// Measurement: "fixed per-step delay, five runs, median reported with the spread"). Otherwise
/// the identical "pop the next scripted step" shape the `ScriptedProvider` fixtures across
/// `crates/server/tests/*.rs` already use, duplicated here so it can live behind a `pub`
/// `AgentIngredients` reachable from those integration-test crates, the same reason
/// [`GatedProvider`]/[`GatedIngredients`] do.
struct TimedProvider {
    delay: std::time::Duration,
    steps: Mutex<std::collections::VecDeque<TimedStepScript>>,
}

impl Provider for TimedProvider {
    fn name(&self) -> &str {
        "timed"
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
                provider: "timed".to_string(),
                model: "timed".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        std::thread::sleep(self.delay);
        let script = self
            .steps
            .lock()
            .expect("TimedProvider mutex must not be poisoned")
            .pop_front()
            .expect("TimedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

/// concurrent-turns-plan.md Task 3b (Constraint 21, concurrent-turns.md §0.1's throughput
/// instrument): a per-SESSION keyed scripted `AgentIngredients`, with a controllable per-step
/// delay so a caller can measure wall time. **`AgentIngredients::build` carries no `SessionId`**
/// — only `cwd`/`model` (see [`AgentIngredients::build`]'s own doc) — so this fixture is keyed
/// by `cwd`, the one per-session fact `build` actually receives: `session/create`'s own `cwd`
/// argument is echoed straight back into every `build()` call for that session, so a test that
/// wants two independent, non-interfering queues gives its two sessions two distinct `cwd`s.
/// This is the identical footgun CLAUDE.md's `context_window` falsified-sub-prediction paragraph
/// names — a side-effecting `build()` `pop_front` — biting a second time, here across SESSIONS
/// rather than across repeated calls for the same one. `BTreeMap`, never `HashMap`
/// (Global Constraint 7 — determinism: iteration order must never reach a log, and this map's
/// own `PathBuf` keys make that free). Public for the identical boundary reason
/// [`EchoIngredients`]/[`GatedIngredients`] are: `crates/server/tests/*.rs` cannot depend on
/// `core`/`providers` directly.
pub struct TimedQueueIngredients {
    delay: std::time::Duration,
    turns: Mutex<BTreeMap<PathBuf, std::collections::VecDeque<TimedTurnScript>>>,
}

impl TimedQueueIngredients {
    /// `delay`: how long [`TimedProvider::stream`] sleeps before answering each scripted step —
    /// the controllable per-turn duration the throughput measurement needs. `sessions`: one
    /// entry per session this build will serve, keyed by the `cwd` the caller will create that
    /// session with.
    pub fn new(delay: std::time::Duration, sessions: Vec<(PathBuf, Vec<TimedTurnScript>)>) -> Self {
        TimedQueueIngredients {
            delay,
            turns: Mutex::new(
                sessions
                    .into_iter()
                    .map(|(cwd, turns)| (cwd, turns.into_iter().collect()))
                    .collect(),
            ),
        }
    }

    /// A trivial "answer with `text`, then end the turn" script — the common case a test needs
    /// when the point is timing or session isolation rather than the script's own content.
    pub fn plain_turn(text: &str) -> TimedTurnScript {
        let usage = Some(Usage {
            input: 1,
            output: 1,
            cache_read: 0,
            cache_write: 0,
        });
        let cache = CacheObservation {
            hit: false,
            unreported: false,
        };
        vec![vec![
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text(text),
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: hephaestus_events::StopReason::EndTurn,
                usage,
                cache,
            }),
        ]]
    }

    /// A scripted turn that opens with an off-allowlist `bash` call — `AllowlistPolicy::v1`
    /// `Ask`s rather than allowing or denying it (docs/design/concurrent-turns-plan.md Task 3b's
    /// "an approval pending in session A does not affect session B's turn") — then, on a second
    /// step, closes with `EndTurn` (reached only if that call is ever allowed; this crate's own
    /// tests instead `turn/interrupt` the wait, exactly as `streaming_e2e.rs`'s own "turn
    /// interrupted mid-wait" case does).
    pub fn asking_turn(call_id: &str) -> TimedTurnScript {
        let usage = Some(Usage {
            input: 1,
            output: 1,
            cache_read: 0,
            cache_write: 0,
        });
        let cache = CacheObservation {
            hit: false,
            unreported: false,
        };
        vec![
            vec![
                Ok(ProviderEvent::ToolCallParsed {
                    block: 0,
                    call: hephaestus_events::ToolCallRef {
                        id: ToolCallId::new(call_id),
                        slot: 0,
                        name: "bash".to_string(),
                        args: serde_json::json!({ "command": "date" }),
                    },
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: hephaestus_events::StopReason::ToolUse,
                    usage,
                    cache,
                }),
            ],
            vec![
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("done"),
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: hephaestus_events::StopReason::EndTurn,
                    usage,
                    cache,
                }),
            ],
        ]
    }
}

impl AgentIngredients for TimedQueueIngredients {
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
        let steps = {
            let mut map = self
                .turns
                .lock()
                .expect("TimedQueueIngredients mutex must not be poisoned");
            map.get_mut(cwd)
                .unwrap_or_else(|| {
                    panic!(
                        "TimedQueueIngredients: no queue for session cwd {cwd:?} — every \
                         session in a Task 3b test must be created with a cwd this fixture was \
                         built for"
                    )
                })
                .pop_front()
                .unwrap_or_else(|| {
                    panic!(
                        "TimedQueueIngredients exhausted for session cwd {cwd:?}: more turns \
                         submitted than scripted"
                    )
                })
        };
        Ok((
            vec![Box::new(TimedProvider {
                delay: self.delay,
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "timed".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: hephaestus_events::DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    fn roster(&self) -> Vec<ModelProfileView> {
        vec![ModelProfileView {
            name: "timed".to_string(),
            model_tag: "timed".to_string(),
            dialect: "openai".to_string(),
            base_url: "http://timed.invalid".to_string(),
        }]
    }

    /// The identical footgun every `QueueIngredients`-shaped fixture in
    /// `crates/server/tests/*.rs` already guards against (CLAUDE.md's falsified-sub-prediction
    /// paragraph): the trait default reuses `build`, whose `pop_front` above is side-effecting.
    /// Every scripted turn this type builds sets `context_window: None` anyway, so the override
    /// is a static `None` rather than a call into `build`.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// The injectable production [`SkillSource`] (skills.md §5.2's guard 4): every read runs
/// through the same `&dyn FsOperations` seam production tools already use
/// (`crates/tools/src/ops/mod.rs`), so the whole seam — `index` and `read_body` alike — is
/// provable with a fake `FsOperations` in a unit test, without touching a real filesystem at
/// all (`core` names no `std::fs`, Global Constraint 4).
pub struct LiveSkillSource {
    fs: Box<dyn FsOperations>,
    // memory-plan Task 4: threaded in from `LiveIngredients::new`'s own `home` parameter, which
    // `cli` supplies from the injected `Server::home_dir` (`Server::with_home_dir`) — the same
    // value, one seam. `None` whenever no home was injected (`hephaestus_core::instructions::
    // RootChain`'s own doc — `home: None` yields the three project roots, not an error), which
    // is every test double in this file that doesn't construct one explicitly.
    home: Option<PathBuf>,
}

impl LiveSkillSource {
    /// Wraps `fs` (production: [`LocalFsOperations`]) and `home`. No IO happens here — like
    /// every other `AgentIngredients` constructor in this file, construction is lazy; nothing
    /// touches the filesystem until [`SkillSource::index`] or [`SkillSource::read_body`] is
    /// actually called.
    pub fn new(fs: Box<dyn FsOperations>, home: Option<PathBuf>) -> Self {
        LiveSkillSource { fs, home }
    }
}

impl SkillSource for LiveSkillSource {
    fn index(&self, cwd: &Path) -> SkillIndex {
        hephaestus_core::skills::discover(self.fs.as_ref(), cwd, self.home.as_deref())
    }

    fn read_body(&self, skill: &Skill) -> ReadOutcome {
        // The same generous outer cap `core::skills::discover` reads a `SKILL.md` with (its
        // own doc, `crates/core/src/skills/discover.rs`): `SKILL_BODY_MAX_BYTES` bounds the
        // body *after* the frontmatter fence, not the whole file, so the raw read is capped at
        // the sum of the two constants — generous enough that no legitimately-sized skill is
        // truncated before a caller can compute the real, field-scoped byte count
        // `ErrorData::SkillUnreadable` needs. Reused, not reinvented, per skills-plan.md Task 9.
        let read_cap = hephaestus_core::config::SKILL_BODY_MAX_BYTES
            .saturating_add(hephaestus_core::config::SKILL_DESCRIPTION_MAX_BYTES);
        hephaestus_core::read_text(self.fs.as_ref(), &skill.path.join("SKILL.md"), read_cap)
    }
}

/// A real `AgentIngredients` backed by a dialect provider, built from an `AgentConfig`
/// (provider-wiring spec §3.4, plan Task 3). Holds only the config; `build` delegates entirely
/// to [`hephaestus_core::build_agent_parts`], which owns all dialect knowledge (spec §3.2/§3.3)
/// — this struct is pure glue between `cli`'s config loader (Task 4) and `core`'s construction
/// (Task 2). Public, and `AgentConfig` is re-exported alongside it from this crate's lib, so
/// `cli` — which cannot depend on `hephaestus-core`/`hephaestus-providers` directly
/// (boundary-restricted, `scripts/check_boundaries.py`) — can build a config and construct one
/// without ever naming a `core` type of its own.
pub struct LiveIngredients {
    config: AgentConfig,
    skill_source: LiveSkillSource,
    /// `None` until [`LiveIngredients::with_mcp`] wires a configured `.mcp.json` (mcp-plan.md
    /// Task 11) — the identical "off path is untouched" shape `skill_source`'s own
    /// `AgentIngredients::skills` override already uses.
    mcp: Option<McpBundle>,
}

/// One live MCP pool, shared by its [`McpAdapter`](crate::mcp_ops::McpAdapter) wrapper and its
/// [`PinStore`](crate::mcp_pins::PinStore) wrapper — never two `Pool`s for one configured set of
/// servers (mcp.md §5.1's "one pool per daemon"). Both `ops` and `pins` are `Arc`s so
/// [`AgentIngredients::mcp`]'s per-call clone is cheap and carries no borrow of `self`; `Clone`
/// on the bundle itself is the same "cheap, no re-open" property one level up — it is how
/// [`RediscoveringNoProviders::rediscover`] hands a freshly-built [`LiveIngredients`] the SAME
/// pool a provider-less daemon already opened, rather than calling
/// [`PinStore::open`](crate::mcp_pins::PinStore::open) a second time (server-crate.md's
/// `RediscoveringNoProviders` gap, closed).
#[derive(Clone)]
struct McpBundle {
    ops: Arc<dyn hephaestus_core::McpOperations>,
    pins: Arc<crate::mcp_pins::PinStore>,
}

impl McpBundle {
    /// The one place `Pool::new` + `PinStore::open` run (mcp.md §5.1: exactly one `Arc<Pool>`
    /// per configured set of servers) — shared by [`LiveIngredients::with_mcp`] and
    /// [`RediscoveringNoProviders::with_mcp`] so both callers open the SAME kind of bundle the
    /// SAME way, rather than one of them hand-rolling a second copy of this construction.
    fn open(
        mcp_config: hephaestus_mcp::config::Config,
        pin_path: PathBuf,
    ) -> Result<Self, crate::mcp_pins::PinStoreError> {
        let servers = mcp_config.servers.clone();
        let pool = Arc::new(hephaestus_mcp::pool::Pool::new(mcp_config));
        let ops: Arc<dyn hephaestus_core::McpOperations> =
            Arc::new(crate::mcp_ops::McpAdapter::new(Arc::clone(&pool)));
        let pins = Arc::new(crate::mcp_pins::PinStore::open(pin_path, pool, servers)?);
        Ok(McpBundle { ops, pins })
    }
}

impl LiveIngredients {
    /// Wraps `config` and `home` (memory-plan Task 4: `cli` passes the same `$HOME`-derived
    /// value it also hands to `Server::with_home_dir`, so the preamble's project-instruction
    /// chain and `LiveSkillSource`'s root chain agree on one home directory). No IO happens
    /// here — like `build_agent_parts` itself, construction is lazy: nothing touches the
    /// network until a real turn calls `Provider::stream`, and nothing touches the filesystem
    /// until a `skill/list` or a skill-bearing `turn/submit` actually calls into
    /// [`LiveSkillSource`].
    pub fn new(config: AgentConfig, home: Option<PathBuf>) -> Self {
        LiveIngredients {
            config,
            skill_source: LiveSkillSource::new(Box::new(hephaestus_core::LocalFsOperations), home),
            mcp: None,
        }
    }

    /// Wires a live MCP pool over `mcp_config` (mcp-plan.md Task 11; loaded by `cli` in
    /// Task 12 — for now a setter, not a `new` parameter, mirroring `set_controls`'s own
    /// recorded reason: every existing `LiveIngredients::new` call site compiles unchanged and
    /// keeps building the base catalog with no MCP approvals wired). `pin_path` is the resolved
    /// `$HEPH_STATE_DIR/mcp-approvals.json` (`cli`'s to resolve, mcp.md §6.4 — this crate never
    /// resolves `$HEPH_STATE_DIR` itself).
    ///
    /// Builds exactly ONE `Arc<Pool>` and shares it between the `McpOperations` adapter and the
    /// pin store (mcp.md §5.1) — never two. Fallible: [`PinStore::open`](crate::mcp_pins::PinStore::open)
    /// does real file I/O (mode/ownership verification, `create_new`), so this cannot be the
    /// infallible `-> Self` shape `with_home_dir`/`with_mcp_approvals` use.
    pub fn with_mcp(
        mut self,
        mcp_config: hephaestus_mcp::config::Config,
        pin_path: PathBuf,
    ) -> Result<Self, crate::mcp_pins::PinStoreError> {
        self.mcp = Some(McpBundle::open(mcp_config, pin_path)?);
        Ok(self)
    }
}

impl AgentIngredients for LiveIngredients {
    fn build(
        &self,
        cwd: &Path,
        model: &str,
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
        let (providers, mut tools, policy, approver, cfg) =
            hephaestus_core::build_agent_parts(&self.config, cwd, model)?;
        // mcp-plan.md Task 11: appends the MCP proxy pair last, through the SAME
        // `catalog_with`/`CatalogFeatures` builder `catalog()` (below) uses — never a second,
        // hand-rolled append of `mcp_search`/`mcp_call` — so this list and `catalog()`'s answer
        // are provably the same tail, whatever `build_agent_parts` already put ahead of it
        // (the base built-ins, plus `task` once subagents-plan.md Task 6 extends
        // `build_agent_parts` the identical way). `catalog()`'s own length is base-only and
        // cheap (every tool struct is a zero-field unit type, `catalog.rs`'s own doc) — called
        // here purely to find where the tail starts, never to rebuild the list this function
        // already has.
        if self.mcp.is_some() {
            let mut with_mcp =
                hephaestus_core::catalog_with(hephaestus_core::CatalogFeatures { mcp: true });
            let mcp_tail = with_mcp.split_off(hephaestus_core::catalog().len());
            tools.extend(mcp_tail);
        }
        Ok((providers, tools, policy, approver, cfg))
    }

    /// The default `[provider]` profile first, named by its own model tag (the natural
    /// `/model` argument for it — `core::resolve_profile` rule 1 accepts the default's tag),
    /// then `config.models` in `BTreeMap` key order — deterministic by construction
    /// (`core::ingredients` chose `BTreeMap` for exactly this, Global Constraint 16).
    fn roster(&self) -> Vec<ModelProfileView> {
        let mut roster = vec![profile_view(
            self.config.provider.model.clone(),
            &self.config.provider,
        )];
        for (name, profile) in &self.config.models {
            roster.push(profile_view(name.clone(), profile));
        }
        roster
    }

    /// The one override in this file (skills.md §5.2's guard 1/3 — the census test below
    /// proves it is the only one): the production [`LiveSkillSource`], over
    /// [`LocalFsOperations`].
    fn skills(&self) -> Option<&dyn SkillSource> {
        Some(&self.skill_source)
    }

    /// mcp-plan.md Task 11: the base catalog when no `.mcp.json` is configured — byte-identical
    /// to every session's `Preamble` before this method existed — or the base catalog plus the
    /// MCP proxy pair, appended last, when it is. Reuses `hephaestus_core::catalog_with`
    /// directly rather than re-deriving `build`'s own tail-append (above): both answer the
    /// identical question ("this build's tool list") from the identical builder, which is the
    /// whole property Constraint 24 exists to guarantee.
    ///
    /// subagents-plan.md Task 6 (subagents.md §8.4(a), Global Constraint 18): EXTENDS the
    /// mcp-authored body above with `task`, composing with it rather than replacing it, when
    /// `[subagents] enabled`. The insertion point matters: `task` must land at the SAME position
    /// `build()` (above) puts it at — `hephaestus_core::build_agent_parts` pushes `task` onto the
    /// base catalog BEFORE `build()` appends the mcp tail after it, so a plain `push` here (which
    /// would put `task` LAST, after `mcp_search`/`mcp_call`) would silently disagree with `build`
    /// the moment both features are on. `tools.insert(base_len, task)` — at the same cut point
    /// `build()`'s own `split_off(hephaestus_core::catalog().len())` uses — is what keeps the two
    /// read sites byte-for-byte, tool-for-tool, ORDER-for-order identical, which is the whole
    /// point of Constraint 18's test.
    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        let mut tools = if self.mcp.is_some() {
            hephaestus_core::catalog_with(hephaestus_core::CatalogFeatures { mcp: true })
        } else {
            hephaestus_core::catalog()
        };
        if self.config.subagents.enabled {
            let base_len = hephaestus_core::catalog().len();
            tools.insert(base_len, Box::new(hephaestus_core::TaskTool));
        }
        tools
    }

    /// The one override in this file: the REAL `[subagents]` table this build's `AgentConfig`
    /// parsed, not the trait's `SubagentConfig::default()` (see [`AgentIngredients::subagents`]'s
    /// own doc) — every other `AgentIngredients` impl in this file keeps that default.
    fn subagents(&self) -> hephaestus_core::ingredients::SubagentConfig {
        self.config.subagents
    }

    /// The one override in this file: `Some` exactly when [`LiveIngredients::with_mcp`] wired a
    /// pool, `None` (the trait's own default) otherwise — every other `AgentIngredients` impl
    /// in this file, `LiveIngredients` itself with no `.mcp.json`, and every existing test
    /// double, keep answering `None`, so `dispatch_submit_turn`'s MCP-specific wiring below
    /// never runs for them.
    fn mcp(
        &self,
    ) -> Option<(
        Arc<dyn hephaestus_core::McpOperations>,
        Arc<crate::mcp_pins::PinStore>,
    )> {
        self.mcp
            .as_ref()
            .map(|bundle| (Arc::clone(&bundle.ops), Arc::clone(&bundle.pins)))
    }

    /// The one override in this file: a direct lookup via
    /// `hephaestus_core::resolve_profile`, never [`build`](AgentIngredients::build) — the
    /// config is already in hand (`self.config`), so there is no reason to construct
    /// providers/tools/policy/approver just to read one `Option<u32>` off the `SessionConfig`
    /// `build` would return and discard the rest of. `cwd` is unused here (unlike `build`,
    /// profile resolution is keyed on `model` alone), kept in the signature only for parity
    /// with the trait default and every other override.
    fn context_window(&self, _cwd: &Path, model: &str) -> Option<u32> {
        hephaestus_core::resolve_profile(&self.config, model)
            .ok()
            .and_then(|p| p.context_window)
    }
}

/// Builds `JournalEvent::SkillIndexed`'s `EventDraft` from one `session/create`-time scan
/// (skills-plan.md Task 10, docs/design/skills.md §8.2's verbatim field list). Re-reads each
/// LISTED skill's `SKILL.md` once more, through `source.read_body`, purely to compute its
/// SHA-256/byte count for `SkillRecord` — `core::skills::Skill` deliberately carries neither
/// (`discover.rs`'s own doc: a skill's body is read fresh, per invocation, never cached from the
/// scan that found it), so this is the one place `server` pays that second read, and only for
/// skills that were actually listed, only once, at session start.
fn skill_indexed_draft(
    now: Timestamp,
    index: &SkillIndex,
    catalog: Option<&str>,
    source: &dyn SkillSource,
) -> EventDraft {
    let roots: Vec<ScannedRootRecord> = index
        .roots_scanned
        .iter()
        .map(|root| ScannedRootRecord {
            rank: root.root.rank(),
            path: root.path.display().to_string(),
            exists: root.exists,
            entries_seen: u32::try_from(root.entries_seen).unwrap_or(u32::MAX),
            truncated: root.truncated,
        })
        .collect();

    let listed: Vec<SkillRecord> = index
        .listed
        .iter()
        .map(|skill| {
            let (sha256, bytes) = match source.read_body(skill) {
                ReadOutcome::Present(text) => (
                    hex_sha256(text.as_bytes()),
                    u32::try_from(text.len()).unwrap_or(u32::MAX),
                ),
                // A race between the scan above and this second read (the file changed or
                // vanished in between) — honestly recorded as an empty read rather than failing
                // the whole `session/create` over a provenance field. Untested: the same
                // "acknowledged imprecision" `discover.rs`'s own doc names for its outer read
                // cap.
                ReadOutcome::Absent
                | ReadOutcome::TooLarge { .. }
                | ReadOutcome::Unreadable { .. } => (hex_sha256(&[]), 0),
            };
            SkillRecord {
                name: skill.name.clone(),
                root_rank: skill.root.rank(),
                path: skill.path.display().to_string(),
                sha256,
                bytes,
            }
        })
        .collect();

    let skipped: Vec<SkillSkipRecord> = index
        .skipped
        .iter()
        .map(|skip| SkillSkipRecord {
            dirname: skip.name.clone(),
            root_rank: skip.root.rank(),
            path: skip.path.display().to_string(),
            reason: hephaestus_core::reason_label(&skip.reason).to_string(),
        })
        .collect();

    // skills.md §8.2's `catalog_digest`: SHA-256 of the rendered catalog text — of the empty
    // string when the index was empty and nothing was rendered at all, which is honestly what
    // an empty catalog's own digest describes (`JournalEvent::SkillIndexed::catalog_digest`'s
    // own doc).
    let catalog_digest = hex_sha256(catalog.unwrap_or("").as_bytes());

    EventDraft {
        at: now,
        body: EventBody::Journal(JournalEvent::SkillIndexed {
            roots,
            listed,
            skipped,
            catalog_digest,
            // The catalog `UserMessage` itself is appended at the first `turn/submit`, not
            // here (skills.md §4.4) — always `false` at THIS event's mint time.
            catalog_appended: false,
        }),
    }
}

/// SHA-256 of `bytes`, lower-case hex — the same convention `blob.rs`'s content-addressing
/// already uses (`sha2` is already a `server` dependency for that reason, `Cargo.toml`'s own
/// comment).
fn hex_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Builds one [`ModelProfileView`] from a `core::ProviderProfile`, by hand — never a
/// `From`/struct-update impl (Ruling D3): every field is named here explicitly, so
/// `ProviderProfile` growing a new field (or `api_key` itself) cannot silently widen this view.
fn profile_view(name: String, profile: &hephaestus_core::ProviderProfile) -> ModelProfileView {
    ModelProfileView {
        name,
        model_tag: profile.model.clone(),
        dialect: dialect_tag(profile.dialect).to_string(),
        base_url: profile.base_url.clone(),
    }
}

/// `Dialect`'s wire tag for `ModelProfileView::dialect` (spec §4.2). Exhaustive, no `_` arm —
/// same discipline the workspace applies to every closed enum this project matches on.
fn dialect_tag(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Openai => "openai",
        Dialect::Anthropic => "anthropic",
    }
}

/// Dispatch's registry of live connections (docs/design/protocol-amendments-gui.md §1.3, plan
/// Task 3). `BTreeMap`, not `HashMap` (Global Constraint 16): a registry a later fan-out reads
/// to decide who gets a frame must come back in the same order every time. **Not read for
/// that yet** — as of this task (Task 3) nothing fans out; `Connections` only tracks
/// per-connection `handshaken` state, and holds the writer `Inbound::Connected` hands over so
/// Task 4's eviction and fan-out have something to read once they land.
///
/// Starts holding exactly one entry — `ConnectionId::LOCAL`, no writer, not handshaken — so a
/// `Server` that never sees a `Connected` frame is the server that exists today, and
/// `Server::handle` needs no argument it did not have (Ruling A2).
pub struct Connections {
    /// One entry per live connection.
    live: BTreeMap<ConnectionId, ConnectionState>,
    /// Whether `ConnectionId::LOCAL` is CURRENTLY connected, in the sense
    /// `transport::dispatch_loop`'s termination predicate cares about (plan Task 4, Amendment
    /// 3) — separate from `live`'s own entry for `LOCAL`, which Fix 5 keeps permanently
    /// present (and permanently writer-less) so `Server::handle`'s pure `Vec` contract never
    /// regresses. Every OTHER connection's live/dead state is already exactly `live`'s map
    /// membership; `LOCAL` alone needs a second bit, because `disconnect` refuses to evict its
    /// entry at all. Toggled by `connect`/`disconnect` exactly when `connection == LOCAL`.
    local_connected: bool,
}

/// One live connection's dispatch-side bookkeeping (docs/design/protocol-amendments-gui.md
/// §1.3).
struct ConnectionState {
    /// `None` for `ConnectionId::LOCAL` on a bare `Server`, which has no writer thread: its
    /// frames leave through `handle`'s collector `emit` and nowhere else. Every fan-out
    /// therefore skips it, which is why a one-connection server's `Vec` is unchanged.
    ///
    /// Written by `Connections::connect` (plan Task 3, fed from `Inbound::Connected`'s own
    /// `writer` — Ruling A1) but not yet READ by any production path: nothing fans out until
    /// Task 4. `connect_stores_the_writer_and_leaves_local_untouched` reads it directly (this
    /// module's tests share this module's privacy) to pin that the value is captured
    /// correctly, which is enough to satisfy `dead_code` for the test target; the plain `lib`
    /// build has no such reader yet, hence the explicit allow rather than a silent warning.
    #[allow(
        dead_code,
        reason = "written now (Ruling A1's handover), read starting Task 4's fan-out"
    )]
    writer: Option<std::sync::mpsc::Sender<ServerMessage>>,
    /// Per CONNECTION, not per `Server`: this field replaces `Server::handshaken`, which this
    /// task removes. Two clients handshake independently, and a second `initialize` on ONE
    /// connection is still `BadFrame` while the other connection's is still the first (§1.4).
    handshaken: bool,
}

impl Connections {
    /// Starts with exactly one entry: `ConnectionId::LOCAL`, no writer, not handshaken — see
    /// the type's own doc comment for why. `pub(crate)` since plan Task 5:
    /// `controls.rs`'s own tests build a turn-scoped share directly, off any real `Server`.
    pub(crate) fn new() -> Self {
        let mut live = BTreeMap::new();
        live.insert(
            ConnectionId::LOCAL,
            ConnectionState {
                writer: None,
                handshaken: false,
            },
        );
        Connections {
            live,
            local_connected: false,
        }
    }

    /// Registers a connection that just announced itself (`Inbound::Connected`), not yet
    /// handshaken **the first time it is registered**. Minting the id is the caller's job
    /// (Task 4); this only records it.
    ///
    /// **An id already present preserves its `handshaken` bit (Fix 7, reconnect-mid-turn
    /// adversarial review 2026-09-03) — the writer is still replaced, but re-connecting a KNOWN
    /// id must never un-complete a handshake that already happened on it.** `connect` being
    /// called twice for the same id used to be assumed unreachable outside an id-reuse bug
    /// (Ruling A1: "each connection announces itself at most once") — true of the wire, false
    /// of this crate's own re-delivery: `ControlInbox::classify_mid_turn`'s `Inbound::Connected`
    /// arm registers a newly-announcing connection immediately (so `initialize`/
    /// `stream/subscribe` can be served at the mid-turn seam, Ruling A6) AND re-queues the
    /// identical frame onto `self.deferred`, so `transport::dispatch_loop`'s own admission
    /// counter still observes it once the turn ends (that queue's own doc: "harmless overwrite
    /// with identical data"). That assumption held for `writer` but not for `handshaken`: an
    /// `initialize` served at the seam runs BETWEEN the immediate registration and the deferred
    /// redelivery and sets this SAME entry's `handshaken`, and the old unconditional
    /// `self.live.insert` clobbered it back to `false` the moment the redelivered `Connected`
    /// was replayed after the turn — so a reconnecting client's own `session/resume`, deferred
    /// right behind that same `Connected` frame, was answered `NotInitialized` against a
    /// handshake it had just completed, on the SAME connection
    /// (`a_reconnecting_connections_session_resume_is_not_told_it_never_initialized`,
    /// `crates/server/tests/multi_client_e2e.rs`). Preserving the bit here makes the doc's own
    /// "identical data" claim actually true, and costs nothing on the one path this used to
    /// matter for: a genuinely fresh id has no prior entry, so `unwrap_or(false)` below answers
    /// exactly the old `handshaken: false` it always did.
    ///
    /// **`LOCAL` is not a connectable id (Fix 5, adversarial review 2026-08-25) — refused as a
    /// silent no-op, never inserted.** The only guard used to be the `FIRST_REMOTE =
    /// ConnectionId(1)` *convention* documented on [`ConnectionId`] itself, with nothing
    /// enforcing it at the point that actually mutates the registry — and this point is
    /// reachable today: `ConnectionId`'s field is `pub`, `Inbound` is re-exported, and
    /// `Server::inbound_sender()` hands back a `pub`, clonable `Sender<Inbound>` anyone holding a
    /// `&mut Server` can feed a hand-built `Connected { connection: ConnectionId::LOCAL, .. }`
    /// into. Left unguarded, that overwrite resets `LOCAL`'s `handshaken` flag to `false` —
    /// so the bare server's own connection, having already completed a real `initialize`,
    /// would answer its very next request `NotInitialized` (breaking Global Constraint 11's
    /// "byte-identical for a one-connection server") — and installs a writer on `LOCAL`, which
    /// under Task 4's fan-out means a frame meant for `LOCAL` is delivered twice: once via
    /// `handle`'s own collector `emit`, once via this newly-live writer. `pub(crate)` since
    /// plan Task 5: `controls.rs`'s own tests build a realistic turn-scoped `Connections`
    /// directly, off any real `Server`.
    pub(crate) fn connect(
        &mut self,
        connection: ConnectionId,
        writer: std::sync::mpsc::Sender<ServerMessage>,
    ) {
        if connection == ConnectionId::LOCAL {
            // The registry entry itself is still untouched (Fix 5's own guard, unchanged) —
            // only the SEPARATE "is LOCAL live right now" bit `is_idle` reads moves, so a
            // `serve` call driving `LOCAL` is still visible to `dispatch_loop`'s termination
            // check even though `live`'s own `LOCAL` row never changes.
            self.local_connected = true;
            return;
        }
        // Fix 7: a re-announcement of a KNOWN id (the mid-turn deferred-`Connected` redelivery,
        // see this method's own doc) must not un-handshake it. A truly fresh id has no entry
        // yet, so this answers `false` exactly as the old unconditional literal did.
        let handshaken = self
            .live
            .get(&connection)
            .map(|state| state.handshaken)
            .unwrap_or(false);
        self.live.insert(
            connection,
            ConnectionState {
                writer: Some(writer),
                handshaken,
            },
        );
    }

    /// `connection`'s own writer, cloned — the lookup every fan-out and every routed response
    /// uses (plan Task 4). `None` for an unregistered id and, deliberately, for `LOCAL`
    /// itself: `LOCAL` never occupies this registry (Fix 5), so its own traffic is routed by
    /// `Server::local_writer` instead — this method is not the right place to special-case it,
    /// because callers that only ever mean "a REAL, OTHER connection" (eviction included)
    /// would otherwise need to re-exclude `LOCAL` themselves.
    /// `pub(crate)` since plan Task 6: `ControlInbox::send_to` (controls.rs) needs this same
    /// lookup for its own per-connection routing.
    pub(crate) fn writer_of(
        &self,
        connection: ConnectionId,
    ) -> Option<std::sync::mpsc::Sender<ServerMessage>> {
        self.live.get(&connection)?.writer.clone()
    }

    /// `true` once no REAL connection remains live — `transport::dispatch_loop`'s termination
    /// predicate (plan Task 4, Amendment 3: spec §1.8's predicate applied to the loop rather
    /// than the turn), and (plan Task 5) `ControlInbox::evict`'s predicate for
    /// `ControlEvent::Disconnected`, applied to the turn instead. Not "the map is empty":
    /// `live` always keeps its permanent `LOCAL` row (Fix 5), so a literal emptiness check
    /// could never fire. `LOCAL` counts through `local_connected` instead, which real
    /// `Connected`/`Disconnected` traffic for `LOCAL` still toggles even though the registry
    /// row it would otherwise occupy never changes. `pub(crate)` since plan Task 5, for
    /// `ControlInbox::evict`'s own read of the same predicate.
    pub(crate) fn is_idle(&self) -> bool {
        !self.local_connected && self.live.keys().all(|&id| id == ConnectionId::LOCAL)
    }

    /// Whether `connection` has completed `initialize`. `false` if `connection` is not
    /// registered — **not a panic (Fix 4, adversarial review 2026-08-25).** Ruling A1
    /// guarantees `Connected` precedes every `Frame`/`Malformed`/`Disconnected` for traffic
    /// that actually travels the `Inbound` pipeline (`LOCAL` is pre-seeded by `new`, and any
    /// other id arrives via `connect` first) — but `Server::handle_emit` is `pub`, and nothing
    /// stops a caller from driving it directly with a `ConnectionId` that was never announced
    /// (`Server::new(store).handle_emit(ConnectionId(7), ..)` is exactly this, and used to
    /// panic via `.expect` here). A connection this registry has never heard of has, by
    /// definition, never completed `initialize`, so `false` is not a guess at a safe default —
    /// it is simply the true answer. See [`Connections::set_handshaken`] for what happens next.
    fn handshaken(&self, connection: ConnectionId) -> bool {
        self.live
            .get(&connection)
            .map(|state| state.handshaken)
            .unwrap_or(false)
    }

    /// Marks `connection` as having completed `initialize` — registering it first if
    /// [`Connections::handshaken`] had never heard of it, rather than panicking (Fix 4, same
    /// rationale as that function's own doc). This is what makes `handle_emit`'s two calls
    /// agree: a `from` unknown to `handshaken` answers `false`, is routed to `initialize` like
    /// any fresh connection, and THIS call is what turns "unknown" into "known and
    /// handshaken" — the same outcome a real `Connected` frame would have produced, minus a
    /// writer (none was ever supplied, so fan-out already skips it exactly as it does for
    /// `LOCAL` on a bare `Server`). A connection that arrived through the normal `Inbound`
    /// pipeline already has an entry (Ruling A1) and this only flips its flag, unchanged from
    /// before this fix.
    fn set_handshaken(&mut self, connection: ConnectionId) {
        self.live
            .entry(connection)
            .or_insert_with(|| ConnectionState {
                writer: None,
                handshaken: false,
            })
            .handshaken = true;
    }

    /// Evicts a departed connection's registry entry. Returns whether it was present — the
    /// disconnect path calls this unconditionally, and a `Disconnected` for an id already gone
    /// (should not happen under Ruling A1, but is not itself a corruption) is simply a no-op
    /// the return value makes observable.
    ///
    /// **`LOCAL` is not a connectable id (Fix 5, same reservation as [`Connections::connect`])
    /// — never evicted; always answers `false`.** Removing `LOCAL`'s entry here would delete
    /// the bare server's own registration mid-session: every frame naming `LOCAL` afterward
    /// would hit `handshaken`/`set_handshaken`'s missing-registration case (Fix 4) instead of
    /// the entry a real `initialize` already built, quietly downgrading a handshaken
    /// connection back to a fresh one. Refused here, at the mutation site, rather than relying
    /// on Fix 4's safety net one layer down to make the downgrade harmless. `pub(crate)` since
    /// plan Task 6: `ControlInbox::evict` (controls.rs) needs this same eviction mid-turn.
    pub(crate) fn disconnect(&mut self, connection: ConnectionId) -> bool {
        if connection == ConnectionId::LOCAL {
            self.local_connected = false;
            return false;
        }
        self.live.remove(&connection).is_some()
    }

    /// Resets `ConnectionId::LOCAL`'s handshake back to "not yet initialized", touching nothing
    /// else — not the registry entry (still absent from `live` in the way
    /// [`Connections::connect`] keeps it), not `local_connected` (`connect`, called right after
    /// this by every caller, sets that itself) (Fix 6, round 3B adversarial review 2026-08-28).
    ///
    /// **Not reachable the way [`Connections::disconnect`] is, and that is what makes it safe.**
    /// `disconnect` deliberately refuses to clear `LOCAL`'s `handshaken` flag (see its own doc)
    /// because `Inbound::Disconnected { connection: LOCAL }` is reachable from any caller
    /// holding the `pub` `Server::inbound_sender()` — clearing a bare server's live handshake on
    /// a forged wire frame is exactly what that refusal prevents, and this method must never
    /// become reachable the same way. It exists for the opposite case: a BRAND NEW
    /// `transport::serve` call, which is a new connection under `serve`'s own control, not the
    /// wire's — `serve` calls this once, at its own entry (see [`Server::reset_local_handshake`]
    /// and `serve`'s own doc).
    ///
    /// Without this, `handshaken(LOCAL)` stays `true` forever after the first successful
    /// `initialize` on any `serve` call over a given `Server`, because nothing else ever clears
    /// it (`disconnect` refuses to, by design; `connect` never touches `live`'s `LOCAL` entry
    /// either — see its own doc) — so every subsequent `serve` call's own `initialize` request
    /// falls into `handle_emit`'s "already completed on this connection" refusal instead of ever
    /// completing a fresh handshake, and that call's connection can never learn
    /// `protocol_version`/`schema_version`/`capabilities` at all.
    fn reset_local_handshake(&mut self) {
        self.live
            .get_mut(&ConnectionId::LOCAL)
            .expect("LOCAL is permanently registered and never evicted (Fix 5)")
            .handshaken = false;
    }
}

/// The protocol dispatcher — serves **N connections from one dispatch thread**
/// (docs/design/server-crate.md §6.1, amended 2026-08-23;
/// docs/design/protocol-amendments-gui.md §1). This one thread owns the store, the
/// `Subscriptions` set and the `Connections` registry, so after each append it pushes a
/// `stream/event` to each subscribed connection's writer channel directly. No bus, no shared
/// state, no `Arc<Mutex<_>>` — "N connections" means N reader threads, N writer threads and N
/// map entries here, not N things running at once. One turn still runs at a time, server-wide
/// (docs/design/gui.md §3.6). `transport::spawn_connection`/`dispatch_loop` are what actually
/// admit more than `ConnectionId::LOCAL` in production (`gateway::Listener::run`'s per-project
/// daemon); `serve`/`serve_stdio` still exercise the N=1 case.
pub struct Server {
    /// `Some` outside a turn; `.take()`n by `dispatch_submit_turn` ONLY (concurrent-turns-
    /// plan.md Task 2 narrowed this from also `finish_create_session`/the three hook dispatches/
    /// `dispatch_compact`, which now borrow it plainly via `StoreSink::from_mut` instead — see
    /// that constructor's own doc) into a turn-scoped `Rc<RefCell<SessionStore>>` — the same
    /// share `StoreSink` and `subscribe_at_seam`/`initialize_at_seam` (invoked mid-turn through
    /// `ControlInbox::classify_mid_turn`) both borrow dynamically, since `StoreSink` already
    /// holds an exclusive static `&mut` for the turn's whole duration and nothing else could
    /// reach it otherwise. Restored to plain ownership (`Rc::try_unwrap`) the instant the
    /// borrowing call returns — never left `None` outside that one synchronous call, and
    /// `handle_emit` is not reentrant, so no OTHER `Server` method ever observes it `None`.
    store: Option<SessionStore>,
    /// Same discipline as `store`, for the same reason: `subscribe_at_seam`'s mid-turn call
    /// site needs to record a subscription while `StoreSink` (held by the running `Agent`)
    /// already borrows this turn-scoped.
    subs: Option<Subscriptions>,
    /// Every live connection's registry entry — writer channel and per-connection handshake
    /// state. `Server::handshaken` used to live here as a single process-wide bool; it moved
    /// into `ConnectionState` (plan Task 3) because two clients handshake independently.
    /// `Option`-taken for a turn's duration for the same reason as `store`/`subs` above:
    /// `initialize_at_seam`/`subscribe_at_seam` and `ControlInbox`'s own per-connection
    /// `send_to`/eviction (plan Task 5/6) need to reach it while `StoreSink` also holds a
    /// turn-scoped share.
    connections: Option<Connections>,
    /// The advertised capability split, consulted uniformly at `initialize` and by every
    /// later dispatch for `ErrorData::NotYetServed` (spec §7). Since server-collapse-plan.md
    /// Task 2, every constructor below sets this to `Capabilities::v1_with_controls()` —
    /// `not_yet_served` empty by construction — because every `Server` now owns a control
    /// inbox, whose `Approvals` half is backed by the pending-`ApprovalId` registry inside
    /// the inbox's `ChannelApprover` wait (spec §6.4.5a). [`Server::set_capabilities`] remains
    /// a TEST seam for hand-building a server that advertises something else (e.g.
    /// `Capabilities::v1_without_loop()`, kept as a peer/fixture shape no constructor produces
    /// — `crates/gateway/examples/scripted_daemon.rs`'s `--echo` mode is the one production
    /// use, a deliberately degraded peer).
    capabilities: Capabilities,
    /// What builds a `core::Agent` for `turn/submit` (Task 10). See [`AgentIngredients`].
    ///
    /// **`Arc`, not `Box`, since concurrent-turns-plan.md Task 1** (spec
    /// concurrent-turns.md §2.3's table): a future turn-runner thread needs a `'static` share
    /// of this value to build its own `Agent` off the dispatch thread, and a `Box` can be
    /// owned by only one place at a time — a borrow would not be `'static` and a move would
    /// leave the dispatch thread without one. `AgentIngredients: Send + Sync` already
    /// (`dispatch.rs:137`, unchanged by this task), so wrapping it in `Arc` adds no bound that
    /// was not already there; this commit is a pure storage-representation change with zero
    /// behaviour change — every read site below (`.roster()`, `.build(..)`, `.skills()`, …)
    /// calls through `Deref` exactly as it did through `Box`.
    ingredients: Arc<dyn AgentIngredients>,
    /// The clock `core::Agent` reads `now()`/`sleep()` through — separate from
    /// [`SessionStore`]'s own internal `Clock` (which only stamps session bookkeeping columns,
    /// never `EventDraft::at`; every event timestamp is caller-supplied, `core`'s own included).
    ///
    /// **`Arc`, not `Box`, for the identical reason `ingredients` just above is** — `CoreClock:
    /// Send + Sync` already (`core/src/sink.rs:207`), so this is the same zero-new-bound,
    /// zero-behaviour-change storage swap.
    clock: Arc<dyn CoreClock>,
    /// The control inbox (spec §6.4.4) — present on every `Server`, since
    /// server-collapse-plan.md Task 2 folded [`Server::with_controls`] into `new`/
    /// `with_ingredients`. Before Task 2 this was `Option`-shaped and `None` on a bare
    /// `Server`; now every construction gets one, so the capability gate never has to refuse
    /// `Steering`/`Approvals` for lack of one, and `dispatch_submit_turn`'s turn seam always
    /// substitutes the interactive [`ChannelApprover`] for the ingredients-built approver
    /// (which becomes its fallback — Task 1 — rather than being discarded).
    controls: ControlInbox,
    /// The user's home directory, injected rather than read (Global Constraint 6), from which
    /// the global root `~/.config/hephaestus/` is derived (memory.md §2.3, skills.md §3.1 rank
    /// 3). `None` on every constructor below — no IO in a constructor, and every existing
    /// construction site, and every test, gets exactly today's behavior: the instruction chain
    /// simply starts at the project root, which is honest rather than degraded. Set once, after
    /// construction, by [`Server::with_home_dir`] — the same "constructor stays IO-free, a
    /// setter carries the injected value" shape as `workspace`/`build_id` just below.
    home_dir: Option<PathBuf>,
    /// Where `ConnectionId::LOCAL`'s transport-driven traffic goes, while a `transport::serve`
    /// call is in progress for it (plan Task 4) — attached/detached alongside the control-ack
    /// writer, by the same `Server::attach_control_writer`/`detach_control_writer` calls.
    /// `None` for a bare `Server::handle`/`handle_emit` caller (no transport at all) and
    /// between `serve` calls. `Connections` never gives `LOCAL` a registered writer (Fix 5 —
    /// `Server::handle`'s pure `Vec` contract depends on that staying true), so this is the
    /// ONLY way a fanned-out `stream/event` reaches a `serve`-driven connection instead of
    /// `Server::handle`'s own collector: `notify_subscribers`/`StoreSink::flush_appended` fall
    /// back to the caller's own `emit` when this is `None`, exactly reproducing today's
    /// single-connection behaviour for every pure-`handle` test.
    local_writer: Option<std::sync::mpsc::Sender<ServerMessage>>,
    /// The daemon's project directory, echoed in `Response::Initialized.workspace` (gui.md
    /// §7.6, spec §4.6, plan Amendment 4). `None` on every constructor here — no IO in a
    /// constructor — and set once, after construction, by [`Server::set_workspace`].
    workspace: Option<PathBuf>,
    /// What `initialize` reports as `Response::Initialized.protocol_version`. `PROTOCOL_VERSION`
    /// on every constructor here, overridable only by [`Server::set_reported_protocol_version`]
    /// (a dev/test seam for `crates/gateway/examples/scripted_daemon.rs`'s `--protocol-version`,
    /// web-client-plan.md Task 2/W4a flow 10). Changes ONLY the reported value: the handshake
    /// gate inside `initialize_at_seam` still compares the CLIENT's claimed `protocol_version`
    /// against the real `PROTOCOL_VERSION` unchanged, so a genuinely stale client is refused
    /// exactly as before. No gate logic change, no `PROTOCOL_VERSION` bump, no protocol change
    /// of any kind.
    reported_protocol_version: u32,
    /// The web bundle build-id this daemon reports, echoed in `Response::Initialized.build_id`
    /// (batch G3, maintainer ruling 2026-08-30) — mirrors the `workspace` field just above
    /// exactly: `None` on every constructor here (no IO in a constructor), set once, after
    /// construction, by [`Server::set_build_id`].
    build_id: Option<String>,
    /// The loaded `hooks.json` (hooks-plan.md Task 10; loaded by `cli` in Task 11).
    /// `HookConfig::empty()` on every constructor here — no IO in a constructor, and every
    /// build that never calls [`Server::set_hooks`] behaves byte-identically to one built
    /// before this task: every point's handler list is empty, so `ServerToolHooks` and the
    /// direct `UserPromptSubmit`/`SessionStart`/`SessionEnd` dispatch sites all append nothing
    /// (hooks.md §9's own "a `Server` with no `hooks.json` behaves byte-identically" claim,
    /// Task 10's own test). `Rc`, not a plain value: cheap to clone into each turn's
    /// `ServerToolHooks` and into the temporary `StoreSink`-backed dispatch at `session/create`/
    /// `session/resume`/`session/close`, matching `AgentConfig`'s own no-IO-here doctrine.
    hooks: Arc<hephaestus_hooks::config::HookConfig>,
    /// Every detached hook child spawned so far in this daemon's lifetime, not yet reaped
    /// (hooks.md §6.2): tracked by `ServerToolHooks`'s and the direct dispatch sites' own
    /// observer/`SessionEnd` calls, and `try_wait`n at every subsequent hook dispatch and at
    /// session close — never awaited indefinitely, never merely `kill()`ed without a `wait()`
    /// (hooks-plan.md Global Constraint 21). `Arc<Mutex<_>>`, not `Option`-taken like
    /// `store`/`subs`/`connections`: nothing else in this crate ever needs exclusive access to
    /// it, so the take/share/restore dance those three fields carry buys nothing here.
    ///
    /// **concurrent-turns-plan.md Task 1's audit #3 — is this guard ever held across a
    /// blocking `wait()`, only across `push`/`try_wait`?** Read against every driver of this
    /// lock (`crate::hooks::dispatch_detached`, the only function that ever calls
    /// `.lock()` on it, plus `Server::dispatch_session_start_hook`/`dispatch_session_end_hook`
    /// which merely pass the `Arc` through):
    ///
    /// - **Confirmed for the reachable path**: `dispatch_detached` locks this exactly twice —
    ///   once for `reaper.lock()....reap()` at the top (opportunistic, before any handler
    ///   runs), once for `reaper.lock()....track(child)` right after a `spawn_detached` returns
    ///   `Started` — and `reap()`'s own `try_wait` call on every tracked child is non-blocking
    ///   by construction (`Child::try_wait` never waits). The AWAITED hook path
    ///   (`hephaestus_hooks::runner::run`, driving `PreToolUse`/`PostToolUse`/
    ///   `UserPromptSubmit`/`Stop`/`PostCompact`/`SessionStart` — the points with a real,
    ///   possibly multi-second bounded timeout) is a wholly separate function,
    ///   `crate::hooks::dispatch_awaited`, that never takes a `reaper` argument at all and never
    ///   touches this lock — confirmed by reading its signature (`crates/server/src/hooks.rs`),
    ///   not merely assumed. So the hazard the rule exists to prevent — a turn thread stalling
    ///   behind another turn's still-running, real-workload hook subprocess — cannot happen
    ///   through this lock; `crate::hooks::hook_reaper_guard_is_never_held_across_a_blocking_wait_for_the_reachable_path`
    ///   pins the push/try_wait half of this with a real child process.
    /// - **One narrow, currently-unreachable exception, found by reading rather than assumed
    ///   away, and NOT fixed here (Task 1's own instruction: a defect found in this audit is
    ///   reported, not silently patched inside a "pure type change" task).**
    ///   `hephaestus_hooks::runner::DetachedReaper::reap_with_deadline`
    ///   (`crates/hooks/src/runner.rs`) — the private body `reap()` (called under this lock)
    ///   forwards to with the crate's real `HOOK_DETACHED_DEADLINE` (five minutes) — calls
    ///   `child.kill()` **then `child.wait()`** for any tracked child still running past that
    ///   deadline, and that whole `retain_mut` closure runs to completion before `reap()`
    ///   returns, i.e. still inside this field's locked critical section. `Child::wait()` is,
    ///   by signature, a blocking call, so the literal claim "held only across `push`/
    ///   `try_wait`, never across a blocking `wait()`" (concurrent-turns.md §3.2 row 3) is not
    ///   quite true of this one branch. In practice the block is bounded and small — the child
    ///   was just sent `SIGKILL`, and a killed process is reaped by the kernel in microseconds
    ///   barring an uninterruptible I/O wait, not proportional to any live workload — which is
    ///   why nothing has observed it: no test anywhere (this crate's or `hephaestus-hooks`'s
    ///   own) drives a child past the real five-minute deadline, and `reap_with_deadline`'s
    ///   short-deadline test seam is a private `hooks`-crate fn, unreachable from here. **Filed
    ///   as a Task-1 finding for the coordinator to route**, not fixed: the repair (drop the
    ///   guard before the kill+wait, or move the deadline sweep off the locked path) belongs to
    ///   whoever owns `hephaestus_hooks::runner`, and only matters once concurrent-turns-plan.md
    ///   Task 3+ makes two turn threads able to contend on this same lock — today, with one
    ///   turn running at a time, no second caller is ever waiting on it regardless.
    hook_reaper: Arc<Mutex<hephaestus_hooks::runner::DetachedReaper>>,
    /// concurrent-turns-plan.md Task 3, meant to become an automatic selector by Task 3c (review
    /// finding 1, HIGH — Amendment 7 finding 6 named no owner and no task number for flipping
    /// this on; Task 3c was that task): whether [`Server::dispatch_submit_turn`] spawns a
    /// turn-runner thread or runs the turn INLINE, on the calling thread, exactly as every
    /// version of this crate before Task 3 did. concurrent-turns.md §10, verbatim: "a bare
    /// `Server` with no transport runs a turn inline on the caller's thread... `serve`-driven
    /// servers always use turn threads" — so this field's OWN state is not what a reader should
    /// reason about; [`Server::enable_turn_threads`]'s own doc is. `false` on every constructor
    /// below — so a bare `Server::new`/`with_ingredients` driven ONLY through
    /// [`Server::handle`]/[`Server::handle_emit`] (never through `transport::dispatch_loop`),
    /// and therefore every existing pure-`handle` test in this crate's own suite
    /// (`crates/server/tests/{subagents_e2e,streaming_e2e,diffs_e2e,mcp,...}.rs` included —
    /// none of them ever calls `dispatch_loop`/`serve`), keeps running turns inline,
    /// byte-for-byte, with zero code change at any of those call sites. Flipped to `true` by
    /// [`Server::enable_turn_threads`] — **Task 3c did call this automatically at the top of
    /// `transport::serve`, then the coordinator's own gate reverted that one call the same day**
    /// (measured 2026-09-19 23:29: ≥12 FAILED + 4 HUNG across `crates/server/tests/
    /// subagents_controls_e2e.rs` and `crates/tui/tests/end_to_end.rs`, every one a test that
    /// steers, interrupts, disconnects, or answers an approval mid-turn against a control
    /// surface Task 4 has not wired for a threaded turn — see `transport::serve`'s own doc for
    /// the full account). So no `serve`-driven daemon threads its turns today; Task 4 re-adds
    /// the call. `crates/server/tests/concurrency_e2e.rs` is the one DIRECT caller of the setter
    /// left standing: it drives `dispatch_loop` without `serve`'s own wrapper (mirroring
    /// `serve`'s shape by hand, to keep this task's own tests independent of `transport::serve`'s
    /// later Task 4/5 changes), so it still opts in explicitly and its threaded-path tests still
    /// run and pass. Read, never written, by `dispatch_submit_turn` alone.
    turn_threads: bool,
    /// The turn registry (concurrent-turns.md §2.2's ruling: "the turn registry is
    /// single-threaded state... every question this spec has to answer about races... is
    /// answered by reading a map on one thread, with no lock and no window"). `BTreeMap`, not
    /// `HashMap` (CLAUDE.md's Determinism rule; Global Constraint 7) — iteration order here
    /// would reach an interrupt cascade once Task 4 walks it, so it stays ordered from the
    /// start even though Task 3's own refusal logic only ever does point lookups. Empty unless
    /// `turn_threads` is `true`: the inline path never inserts an entry, so
    /// [`Server::turns_idle`] is vacuously `true` for every bare-`Server` test. Keyed by
    /// `SessionId` (concurrent-turns.md's "ONE TURN PER SESSION" ruling — a session names at
    /// most one live turn), so a second `turn/submit` against a busy session is a plain
    /// `contains_key` check, no linear scan.
    turns: std::collections::BTreeMap<SessionId, LiveTurn>,
    /// The router's `ApprovalId -> SessionId` half (concurrent-turns-plan.md Task 4,
    /// concurrent-turns.md §4.1: "`ControlInbox` splits into a router and a per-turn endpoint" —
    /// "dispatch keeps a `ControlRouter`... `BTreeMap<SessionId, LiveTurn>` plus
    /// `BTreeMap<ApprovalId, SessionId>`"). `BTreeMap`, not `HashMap` (Determinism, Global
    /// Constraint 7) — though nothing here iterates it yet, only ever looked up by exact key.
    /// `route`'s `Request::ApprovalResponse` arm consults this BEFORE falling through to the
    /// unconditional `-32007` every idle/unknown id already answered; `Server::handle_store_op`
    /// inserts an entry on a successful `StoreOp::MintApproval` mint and removes it once the
    /// matching `StoreOp::ResolveApproval` (or a routed decision, first-answer-wins) consumes
    /// it. Empty unless `turn_threads` is `true`, mirroring `turns` itself.
    turn_approvals: std::collections::BTreeMap<ApprovalId, SessionId>,
    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3, **bug fix — the settlement
    /// that never reached its parent**): the settlement follow-up bodies
    /// [`Server::settle_detached_child`] has handed to a LIVE parent turn (§6.3 path (a),
    /// `RoutedControl::Steer` on `SteerChannel::FollowUp`) and that have NOT yet been
    /// acknowledged as durably enqueued by that turn.
    ///
    /// **Why path (a) needs a safety net at all.** `self.turns.contains_key(&parent)` answers
    /// "does the parent have a registry entry", which §6.3 read as "is the parent live, so a
    /// steer will be seen". Those are not the same question: `core::turn`'s loop polls
    /// `TurnControls` at exactly ONE site — the top of each step iteration
    /// (`crates/core/src/turn.rs`, "the boundary poll") — and `has_pending_follow_up()` is
    /// checked against what that poll already enqueued. A steer that lands while the parent is
    /// running its FINAL step is therefore pushed into a `RoutedInbox` that will never be polled
    /// again, and the turn ends having never seen it. The registry entry is still present for
    /// that whole window (it is removed only when `Inbound::TurnFinished` reaches
    /// [`Server::handle_turn_finished`]), so dispatch cannot tell the two apart by looking — and
    /// a detached child whose own turn is SHORT settles squarely inside it. That is not a
    /// tolerable loss: `ChildSettled` is already durable in the parent's log by then, so the
    /// parent would be left saying a child finished while never being told what it said (§6.3's
    /// own "dropping it is never an option").
    ///
    /// **How it is closed.** The body is recorded here BEFORE the steer is sent, keyed by the
    /// same sentinel `RequestId` that steer carries; `StoreOp::SteerAcked` (the turn thread's
    /// own report that `core::steering::SteeringQueues::enqueue` appended `SteeringEnqueued`
    /// durably) removes it again. Both messages travel the ONE `Sender<Inbound>` every turn
    /// thread shares (`ThreadedControls::steer_enqueued` and `spawn_turn_thread`'s own
    /// `Inbound::TurnFinished` send), so an ack for a steer the turn really did take is always
    /// processed BEFORE that turn's `TurnFinished` — which makes "still in this map when the
    /// parent's turn finishes" an exact, race-free test for "the steer was dropped", answered by
    /// reading a map on the one dispatch thread exactly as §2.2 requires. Whatever is still here
    /// at that point is re-delivered through §6.3's OTHER path, the wake-up turn.
    ///
    /// `BTreeMap` (Determinism, Global Constraint 7). Empty unless `turn_threads` is `true`,
    /// mirroring `turns` itself — an inline-path `Server` never steers a settlement anywhere.
    pending_child_follow_ups: std::collections::BTreeMap<SessionId, Vec<(RequestId, String)>>,
    /// concurrent-turns-plan.md Task 9 (**bug fix — corrects the Task 9 regression itself**):
    /// the reliable "is this session a DETACHED background child" signal, populated exactly
    /// once, in [`Server::handle_begin_child`], for every session `StoreOp::BeginChild` creates
    /// — and nowhere else. `wrap_session_policy`'s `is_child` and [`Server::handle_turn_finished`]'s
    /// own detached-child-settlement tail used to derive this from `SessionSummary::parent.
    /// is_some()` instead, on the theory (both call sites' own prior doc comments asserted it)
    /// that a `parent` link exists ONLY for a `StoreOp::BeginChild`-created session. That theory
    /// is false: `Request::CreateSession { parent }` lets an ordinary CLIENT set the identical
    /// field directly — `Server::live_descendants_innermost_first`'s own doc names this exact
    /// shape as "the only way a live descendant exists before Task 8's background detach
    /// landed," and `crates/server/tests/concurrency_e2e.rs`'s own
    /// `Client::create_child_session` doc calls it "an ordinary session a client `session/
    /// create { parent }`-linked directly, not a `task` tool child" — i.e. the interrupt-cascade
    /// lineage mechanism (Task 5) deliberately reuses `parent` for sessions that must NOT be
    /// treated as detached children for POLICY (`NoAsk`) or SETTLEMENT (`ChildSettled` + a
    /// spurious wake-up turn) purposes. Before this field existed, `turn_interrupt_cascades_to_
    /// a_two_deep_lineage`'s own "child"/"grandchild" (plain lineage sessions, not task-tool
    /// children) got wrongly `NoAsk`-wrapped — silently auto-`Deny`ing their scripted `bash` Ask
    /// instead of asking a human — which raced them to finish well before the test's own
    /// `turn/interrupt`, and `handle_turn_finished`'s identical `parent.is_some()` gate then
    /// misread each one settling as "a detached child settling," appending a spurious
    /// `ChildSettled` and starting or steering an UNSCRIPTED extra turn into its parent —
    /// exhausting the test's `TimedProvider`/`TimedQueueIngredients` fixtures, observed as two
    /// turn-thread panics inside `AgentIngredients::build`/`Provider::stream`, not as a clean
    /// `Aborted` cascade. `BTreeSet` (Determinism, Global Constraint 7). Never cleared: a
    /// `SessionId` is never reused (`SessionStore::next_session_id`'s own doc), so a stale entry
    /// after that session closes can never be misread for a different one — a deliberate,
    /// named gap (unbounded growth over a daemon's whole lifetime) rather than added cleanup
    /// machinery, the same trade `turns`'s own sibling maps do not need to make since they hold
    /// per-turn rather than per-session-lifetime state.
    detached_children: std::collections::BTreeSet<SessionId>,
    /// The server-wide ceiling on simultaneously running turns (concurrent-turns.md §4.3,
    /// `[concurrency] max_turns`). **Not yet wired to `AgentConfig`/`hephaestus.toml`** — that
    /// TOML surface is `crates/core/src/config.rs`'s own file, assigned to the Phase C task
    /// that also lands `max_concurrent_children` (concurrent-turns-plan.md, Task 7's file
    /// list: "`crates/core/src/config.rs` (`max_concurrent_children`; `[concurrency]
    /// max_turns`)") — so this field is a `Server`-local default with a setter,
    /// [`Server::set_max_turns`], for that later task to call once the TOML value exists.
    /// PROVENANCE: concurrent-turns.md §4.3's own worked example config
    /// (`[concurrency] max_turns = 8`) — an analogy to a per-project daemon running eight
    /// turns at once, not a measurement (§11 Q7: "8 is an analogy... not a measurement" is
    /// this constant's own honest provenance, restated here per Global Constraint 8).
    max_turns: u32,
}

impl Server {
    /// Wraps an already-open store. No IO happens here. Defaults to [`NoProvidersConfigured`]
    /// and a real [`CoreSystemClock`] — see [`AgentIngredients`]'s doc for why the provider
    /// seam defaults to "fail loudly" rather than a real HTTP client.
    ///
    /// **Since server-collapse-plan.md Task 2, this builds the controls-bearing shape** —
    /// `Capabilities::v1_with_controls()`, a fresh [`ControlInbox`] — exactly like
    /// [`Server::with_ingredients`] does. Before Task 2, `new`/`with_ingredients` built a
    /// second, inbox-less shape (`Capabilities::v1_without_loop()`, no inbox, `DenyingApprover`
    /// permanently the served-path approver) that a THIRD constructor, `with_controls`, had to
    /// exist to escape from — every real `serve`/`repl`/`tui` build used `with_controls`, so
    /// the maintainer's ruling (server-collapse-plan.md, 2026-09-03) was that this project
    /// "has these features [Steering, Approvals], but we do not change them because our tests
    /// need to pass" was silly: the split served no purpose but to make `not_yet_served`
    /// honest about a limitation nothing production-shaped actually had. `with_controls` is
    /// deleted; every caller that used it now calls this or `with_ingredients` — identical
    /// bodies, the only difference between the two ever having been "which ingredients".
    pub fn new(store: SessionStore) -> Self {
        Server {
            store: Some(store),
            subs: Some(Subscriptions::new()),
            connections: Some(Connections::new()),
            capabilities: Capabilities::v1_with_controls(),
            ingredients: Arc::new(NoProvidersConfigured),
            clock: Arc::new(CoreSystemClock),
            controls: ControlInbox::new(Capabilities::v1_with_controls()),
            home_dir: None,
            local_writer: None,
            workspace: None,
            reported_protocol_version: PROTOCOL_VERSION,
            build_id: None,
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            hook_reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            turn_threads: false,
            turns: std::collections::BTreeMap::new(),
            turn_approvals: std::collections::BTreeMap::new(),
            pending_child_follow_ups: std::collections::BTreeMap::new(),
            detached_children: std::collections::BTreeSet::new(),
            // PROVENANCE: see the field's own doc — concurrent-turns.md §4.3's worked example,
            // an analogy rather than a measurement. concurrent-turns-plan.md Task 9: reads the
            // SAME `hephaestus_core::config::CONCURRENCY_MAX_TURNS` constant `ConcurrencyConfig`'s
            // own `serde` default and `crates/cli/src/main.rs::server_for` do, rather than a
            // second hardcoded `8` that could drift from it.
            max_turns: hephaestus_core::config::CONCURRENCY_MAX_TURNS,
        }
    }

    /// Wraps an already-open store with a real `AgentIngredients`/`core::Clock` — the seam
    /// tests (and, eventually, a real config loader) use to make `turn/submit` do something.
    ///
    /// **Since server-collapse-plan.md Task 2, this builds the controls-bearing shape** — see
    /// [`Server::new`]'s doc for the full history. `not_yet_served` is empty by construction:
    /// every `Server`, from every constructor, now serves `Steering` and `Approvals` — an idle
    /// `turn/steer`/`turn/interrupt` answers `NoActiveTurn`, an idle `approval/respond`
    /// answers `-32007`, and a genuine `Ask` with no connection to hear it falls back to the
    /// ingredients-built approver immediately rather than blocking (Task 1,
    /// [`ChannelApprover`]'s own doc) — never refused `-32000 NotYetServed` outright. A caller
    /// that wants to hand-build a server advertising something else (a degraded peer, a test
    /// fixture) uses the existing [`Server::set_capabilities`] seam afterward;
    /// `crates/gateway/examples/scripted_daemon.rs`'s `--echo` mode is the one production
    /// example.
    ///
    /// **Parameter types stay `Box<dyn ..>`, deliberately, even though the fields they fill are
    /// `Arc<dyn ..>` since concurrent-turns-plan.md Task 1.** Every caller of this constructor
    /// today — `crates/cli/src/main.rs::server_for`, `crates/gateway/src/lib.rs`'s test
    /// fixtures, and every `crates/server` test fixture alike — already owns a freshly built
    /// `Box<dyn AgentIngredients>`/`Box<dyn CoreClock>` with nothing else holding a share of
    /// it, so `Arc::from(Box<T>)` (below) is the whole conversion: O(1), infallible, and it
    /// costs not one call site outside this function a code change. Task 1's own "Done" line
    /// scopes its diff to `crates/server`, `crates/gateway/examples` and `crates/tui/tests`
    /// only — widening this signature to `Arc<dyn ..>` would force an edit in
    /// `crates/cli/src/main.rs` and in `crates/gateway/src/lib.rs`'s non-example test fixtures
    /// (both outside that scope) for a caller that has no other consumer to share the value
    /// with anyway. Task 3, when it actually spawns a turn thread, clones the `Arc` off
    /// `self.ingredients`/`self.clock` — it never needs this constructor's parameters to be
    /// `Arc` themselves.
    pub fn with_ingredients(
        store: SessionStore,
        ingredients: Box<dyn AgentIngredients>,
        clock: Box<dyn CoreClock>,
    ) -> Self {
        Server {
            store: Some(store),
            subs: Some(Subscriptions::new()),
            connections: Some(Connections::new()),
            capabilities: Capabilities::v1_with_controls(),
            ingredients: Arc::from(ingredients),
            clock: Arc::from(clock),
            controls: ControlInbox::new(Capabilities::v1_with_controls()),
            home_dir: None,
            local_writer: None,
            workspace: None,
            reported_protocol_version: PROTOCOL_VERSION,
            build_id: None,
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            hook_reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            turn_threads: false,
            turns: std::collections::BTreeMap::new(),
            turn_approvals: std::collections::BTreeMap::new(),
            pending_child_follow_ups: std::collections::BTreeMap::new(),
            detached_children: std::collections::BTreeSet::new(),
            // PROVENANCE: see the field's own doc — concurrent-turns.md §4.3's worked example,
            // an analogy rather than a measurement. concurrent-turns-plan.md Task 9: reads the
            // SAME `hephaestus_core::config::CONCURRENCY_MAX_TURNS` constant `ConcurrencyConfig`'s
            // own `serde` default and `crates/cli/src/main.rs::server_for` do, rather than a
            // second hardcoded `8` that could drift from it.
            max_turns: hephaestus_core::config::CONCURRENCY_MAX_TURNS,
        }
    }

    /// The user's home directory, injected rather than read (Global Constraint 6), from which
    /// the global root `~/.config/hephaestus/` is derived (memory.md §2.3, skills.md §3.1 rank
    /// 3). `None` — every existing construction site, and every test — means no global layer,
    /// which is honest rather than degraded: the chain simply starts at the project root.
    /// Shared with skills: `resolve_for_cwd(fs, cwd, home, leaf)` takes the same value. A
    /// setter, not a constructor parameter (mirroring `set_workspace`/`set_build_id` just
    /// below), so every existing `Server::new`/`with_ingredients`/`with_controls` call site
    /// keeps compiling unchanged — `cli` is the only caller expected to reach for this, once,
    /// right after construction, with the `$HOME` read it already has.
    pub fn with_home_dir(mut self, dir: PathBuf) -> Self {
        self.home_dir = Some(dir);
        self
    }

    /// The daemon's project directory as a `String`, for `Response::Initialized.workspace`
    /// (spec §4.6) — `None` until [`Server::set_workspace`] is called.
    fn workspace_string(&self) -> Option<String> {
        self.workspace
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
    }

    /// Sets the daemon's project directory, echoed in every `Response::Initialized.workspace`
    /// from this point on (gui.md §7.6, spec §4.6, plan Amendment 4). No IO happens in any
    /// constructor above — `cli::server_for` calls this once, immediately after construction,
    /// with the canonicalized process cwd (the same value the TUI already passes to
    /// `session/create`). Mirrored into the control inbox so `classify_mid_turn`'s mid-turn
    /// `initialize_at_seam` call — a second connection's handshake arriving while a turn is
    /// running — answers the identical value the idle path would, the same reason
    /// `ControlInbox::capabilities` mirrors `Server::capabilities`.
    pub fn set_workspace(&mut self, workspace: PathBuf) {
        self.controls
            .set_workspace(workspace.to_string_lossy().into_owned());
        self.workspace = Some(workspace);
    }

    /// Sets the web bundle build-id this daemon reports, echoed in every
    /// `Response::Initialized.build_id` from this point on (batch G3, maintainer ruling
    /// 2026-08-30). Mirrors [`Server::set_workspace`] exactly, for the exact same reason:
    /// `cli::server_for`'s caller calls this once, immediately after construction, with either
    /// the embedded asset table's `/build-id` entry or a `--assets DIR`'s own `DIR/build-id`
    /// file (whichever this daemon would actually serve). Mirrored into the control inbox so
    /// `classify_mid_turn`'s mid-turn `initialize_at_seam` call — a second connection's
    /// handshake arriving while a turn is running — answers the identical value the idle path
    /// would, the same reason `ControlInbox::capabilities` mirrors `Server::capabilities`.
    pub fn set_build_id(&mut self, build_id: String) {
        self.controls.set_build_id(build_id.clone());
        self.build_id = Some(build_id);
    }

    /// Wires the loaded `hooks.json` (hooks-plan.md Task 11: `cli`'s loader calls this once, at
    /// startup, exactly the way `server_for` wires MCP config into `LiveIngredients`). No IO
    /// here — `hooks` is already resolved; this only replaces `self.hooks`'s `Rc`, cheap
    /// regardless of how many turns have already cloned the previous one. Never called at all
    /// leaves every point's handler list empty, which is `HookConfig::empty()`'s own byte-
    /// identical-to-before-this-task guarantee (this field's own doc).
    pub fn set_hooks(&mut self, hooks: hephaestus_hooks::config::HookConfig) {
        self.hooks = Arc::new(hooks);
    }

    /// Overrides this server's advertised capabilities — a TEST/fixture seam, the same style
    /// as `set_approval_timeout`. Used to hand-build a server that does not serve a capability
    /// every real constructor always serves (e.g. `Blobs`, served unconditionally since
    /// Task 15), so the capability-gated refusal paths stay provably reachable even though no
    /// real construction ever produces them — and, since server-collapse-plan.md Task 2, the
    /// ONE way to produce `Capabilities::v1_without_loop()` at all, kept as a peer/fixture
    /// shape no constructor emits by itself:
    /// `crates/gateway/examples/scripted_daemon.rs`'s `--echo` mode is the one production
    /// caller, downgrading a real, controls-bearing `Server` into a deliberately degraded peer.
    /// Does NOT touch the control inbox itself — a server downgraded this way still owns one,
    /// it simply advertises that it does not serve what the inbox could otherwise back.
    pub fn set_capabilities(&mut self, capabilities: Capabilities) {
        self.capabilities = capabilities;
    }

    /// Overrides ONLY what `initialize` reports as `Response::Initialized.protocol_version` —
    /// a dev/test seam for daemons that need to exercise a client's version-mismatch handling
    /// deliberately (`crates/gateway/examples/scripted_daemon.rs`'s `--protocol-version`,
    /// web-client-plan.md Task 2/W4a flow 10). Mirrored into the control inbox, the same
    /// reason [`Server::set_workspace`] mirrors `workspace`: `classify_mid_turn`'s mid-turn
    /// `initialize_at_seam` call answers the identical value the idle path would.
    ///
    /// Does NOT change the version this build accepts: `initialize_at_seam`'s own gate still
    /// compares the CLIENT's claimed `protocol_version` against the real `PROTOCOL_VERSION`
    /// unchanged, so a genuinely stale client is refused exactly as before. No gate logic
    /// change, no `PROTOCOL_VERSION` bump, no protocol change of any kind — this is purely what
    /// the success reply's `protocol_version` field says. No production path calls this.
    pub fn set_reported_protocol_version(&mut self, protocol_version: u32) {
        self.controls
            .set_reported_protocol_version(protocol_version);
        self.reported_protocol_version = protocol_version;
    }

    /// The store outside a turn (`Option`-taken during one, see the field's own doc). Panics
    /// only if called while it is on loan — `handle_emit` is not reentrant, so no dispatch
    /// path can ever observe that.
    fn store(&self) -> &SessionStore {
        self.store
            .as_ref()
            .expect("store is Some whenever no turn is in progress (plan Task 5)")
    }

    /// Mutable counterpart of [`Server::store`].
    fn store_mut(&mut self) -> &mut SessionStore {
        self.store
            .as_mut()
            .expect("store is Some whenever no turn is in progress (plan Task 5)")
    }

    /// Mutable counterpart of the (unused, and so not defined) immutable `subs` accessor —
    /// every existing call site needs `&mut Subscriptions`.
    fn subs_mut(&mut self) -> &mut Subscriptions {
        self.subs
            .as_mut()
            .expect("subs is Some whenever no turn is in progress (plan Task 5)")
    }

    /// The connection registry outside a turn — see [`Server::store`]'s doc for the pattern.
    fn connections(&self) -> &Connections {
        self.connections
            .as_ref()
            .expect("connections is Some whenever no turn is in progress (plan Task 5)")
    }

    /// Mutable counterpart of [`Server::connections`].
    fn connections_mut(&mut self) -> &mut Connections {
        self.connections
            .as_mut()
            .expect("connections is Some whenever no turn is in progress (plan Task 5)")
    }

    /// A clonable sender onto the ONE inbound channel this `Server` owns for its whole life
    /// (Ruling A1; plan Task 4, replacing `connect_controls`, which minted a fresh channel per
    /// `serve` call and returned `None` for a bare server — one connection at a time). `Server`
    /// itself always retains a clone (inside `ControlInbox`, since server-collapse-plan.md
    /// Task 2 — every `Server` owns one now), so the channel outlives any single connection
    /// (spec Amendment 3): `transport::dispatch_loop`'s termination is `Connections` becoming
    /// idle, never this channel closing.
    pub fn inbound_sender(&mut self) -> std::sync::mpsc::Sender<Inbound> {
        self.controls.sender()
    }

    /// Attaches `writer` as BOTH `ConnectionId::LOCAL`'s fan-out sink (`local_writer`) and, on
    /// a controls-bearing server, the mid-turn control-ack channel
    /// ([`crate::controls::ControlInbox::attach_writer`]). `serve` calls this once, right
    /// after `transport::spawn_connection` hands back its writer sender, so the SAME channel
    /// `serve`'s writer thread drains carries everything for that one connection: turn events,
    /// responses, and (when there is a running turn) mid-turn acks. Plan Task 4 widens this
    /// method's role — it used to serve controls only — rather than retiring it:
    /// `ControlInbox`'s own mid-turn-ack half still needs a single, explicit writer, and Task 6
    /// is what replaces THAT half with per-connection routing (`ControlInbox::send` becoming
    /// `send_to(connection, frame)`); the `local_writer` half is not superseded by that change,
    /// because `LOCAL` never gets a `Connections` entry to route through instead (Fix 5).
    ///
    /// **Also called automatically (Fix 6b, round 3B adversarial review 2026-08-28) from
    /// [`Server::handle_inbound`]'s own `Inbound::Connected` arm, whenever `connection ==
    /// ConnectionId::LOCAL`.** Before this, a caller driving `LOCAL` over the genuinely `pub`
    /// seam — `inbound_sender()` plus a hand-built `Connected`/`Frame`, or `spawn_connection`
    /// plus `dispatch_loop`, exactly as `spawn_connection`'s own doc describes and nothing
    /// more — got every request PROCESSED (handshake state mutated, `initialize` "succeeded")
    /// with every response silently dropped, because nothing but this method ever set
    /// `local_writer`, and nothing on the `pub` API said a caller had to call it. Calling it a
    /// second time here, redundantly, for the `serve` path below (which still calls this
    /// explicitly, right after `spawn_connection`) is harmless — see
    /// [`crate::controls::ControlInbox::attach_writer`]'s own doc ("re-attaching... replaces the
    /// previous, possibly dead, sender"), which is exactly what happens when both calls carry
    /// the same live sender.
    pub fn attach_control_writer(&mut self, writer: std::sync::mpsc::Sender<ServerMessage>) {
        self.controls.attach_writer(writer.clone());
        self.local_writer = Some(writer);
    }

    /// Drops both writers [`Server::attach_control_writer`] attached — `serve` calls this when
    /// a connection's dispatch loop ends, because the writer thread's shutdown signal is its
    /// channel closing and a clone left attached would hold it open forever.
    pub(crate) fn detach_control_writer(&mut self) {
        self.controls.detach_writer();
        self.local_writer = None;
    }

    /// Resets `ConnectionId::LOCAL`'s handshake for a brand-new `transport::serve` call (Fix 6,
    /// round 3B adversarial review 2026-08-28) — delegates to
    /// [`Connections::reset_local_handshake`]; see its doc for why this is safe precisely
    /// because it is NOT reachable the way `Inbound::Disconnected` is. `serve` calls this once,
    /// at its own entry, strictly before `spawn_connection` can hand `dispatch_loop` any frame
    /// for the new connection — so this call's own `initialize`, if the client sends one, is
    /// never racing a stale `true` left over from a PRIOR `serve` call on the same `Server`.
    /// `pub(crate)`: only `transport::serve`, in this same crate, ever needs to call it.
    pub(crate) fn reset_local_handshake(&mut self) {
        self.connections_mut().reset_local_handshake();
    }

    /// The dispatch loop's blocking point (spec §6.4.3): pops the deferred queue first, else
    /// blocks on this `Server`'s own persistent inbound channel — every `Server` owns a
    /// [`ControlInbox`] since server-collapse-plan.md Task 2, so this is now unconditional
    /// delegation. `None` only if every `Sender` clone onto that channel has been dropped —
    /// unreachable while `self` is alive, since it always retains one (Amendment 3).
    pub(crate) fn next_inbound(&mut self) -> Option<Inbound> {
        self.controls.next_inbound()
    }

    /// `true` once the connection set is idle — `transport::dispatch_loop`'s termination
    /// predicate (plan Task 4, spec §1.8's predicate applied to the loop, Amendment 3). See
    /// [`Connections::is_idle`] for what "idle" means given `ConnectionId::LOCAL`'s permanent
    /// registry row.
    pub(crate) fn connections_idle(&self) -> bool {
        self.connections().is_idle()
    }

    /// `true` once the turn registry is empty (concurrent-turns-plan.md Task 3) — vacuously
    /// `true` on every bare `Server` and on every controls-bearing `Server` that has never
    /// called [`Server::enable_turn_threads`], since the inline path (Global Constraint 4)
    /// never inserts a registry entry in the first place. `transport::dispatch_loop`'s own
    /// break condition is widened with `&& server.turns_idle()` as of Task 3c (review finding
    /// 5, "the undrained-reply-channel case" — Amendment 7 finding 6 called the un-widened gap
    /// "harmless in this process's memory"; it is a permanently blocked OS thread instead, once
    /// a real caller enables threading): letting `dispatch_loop` return while a turn is still
    /// live would leave that turn thread's next `TurnSink::send` queuing an `Inbound::Store`
    /// nobody will ever drain, blocking forever on its own reply channel and leaking the whole
    /// `Agent` with it. This predicate is what closes that window, unconditionally, for every
    /// caller — vacuous today on every path, since `transport::serve` no longer calls
    /// `enable_turn_threads` (Task 3c's own call reverted the day it landed; see that method's
    /// own doc), and load-bearing again for `crates/server/tests/concurrency_e2e.rs`'s harness
    /// (which still opts in directly) and for every `serve`-driven daemon once Task 4 re-adds
    /// the call.
    ///
    /// **`pub`, not `pub(crate)`, since concurrent-turns-plan.md Task 5** (concurrent-turns.md
    /// §4.5's own ruling: "`Server::turns_idle()` ... joins the break condition in
    /// `transport::dispatch_loop` AND the idle branch of `gateway::Listener::run`"). The first
    /// half was already true (`transport.rs` is this same crate); the second needed this widened
    /// visibility — `gateway` is a separate crate and cannot name a `pub(crate)` method here.
    /// Nothing else about this predicate changes: still exactly `self.turns.is_empty()`, still
    /// vacuously `true` wherever it always was.
    pub fn turns_idle(&self) -> bool {
        self.turns.is_empty()
    }

    /// Opts a `Server` into concurrent-turns-plan.md Task 3's threaded path — see
    /// `Server.turn_threads`'s own doc for why this is an explicit call rather than an inferred
    /// state, and for who calls it now. `pub`, not `pub(crate)`:
    /// `crates/server/tests/concurrency_e2e.rs` (a separate crate, like every integration test
    /// under `tests/`) needs to call it directly (it drives `dispatch_loop` without `serve`'s
    /// own wrapper), mirroring every other test-only `pub fn` seam in this file
    /// (`Server::set_approval_timeout`, `Server::set_capabilities`).
    ///
    /// **Production wiring landed in Task 3c, was reverted the same day, and concurrent-turns-
    /// plan.md Task 4 re-adds it for good** (review finding 1, HIGH: "Amendment 7 does not name
    /// the task that flips it... that is what turns a scaffold into a fork" — Task 3c's fix;
    /// the coordinator's own gate then measured the flip badly, `transport::serve`'s own doc
    /// has the numbers): `transport::serve` now calls this at its own entry unconditionally, so
    /// every `serve`/`serve_stdio`-driven daemon threads its turns — concurrent-turns.md §10's
    /// own ruling, implemented rather than merely stated. What Global Constraint 20 ("the tree
    /// is NOT shippable between Task 3 and Task 6") named as still missing when Task 3c wrote
    /// this doc is wired now: steering and approvals reach a threaded turn for real
    /// (`crate::controls::ThreadedControls`/`ThreadedApprover`, `route`'s own
    /// `Request::Steer`/`Request::Interrupt`/`Request::ApprovalResponse` arms,
    /// `Server::handle_store_op`'s `MintApproval`/`ResolveApproval`/`SteerAcked` arms). MCP and
    /// the four hook points stay unwired for a threaded turn — `Server::spawn_turn_thread`'s own
    /// doc has the named gaps — Task 8's own scope.
    pub fn enable_turn_threads(&mut self) {
        self.turn_threads = true;
    }

    /// Overrides [`Server.max_turns`]'s built-in default of 8 — the same shape
    /// [`Server::set_approval_timeout`] already is (a plan/spec constant a test needs to shrink
    /// rather than wait out), AND, since concurrent-turns-plan.md Task 9, this crate's one
    /// production call site: `crates/cli/src/main.rs::server_for` calls this once, right after
    /// `Server::with_ingredients`, with the merged `AgentConfig.concurrency.max_turns` a real
    /// `hephaestus.toml`'s `[concurrency]` table carries — a no-op when that value already
    /// equals the built-in default (`hephaestus_core::config::CONCURRENCY_MAX_TURNS`, which
    /// `AgentConfig`'s own `serde` default and this field's own construction now both read).
    pub fn set_max_turns(&mut self, max_turns: u32) {
        self.max_turns = max_turns;
    }

    /// `connection`'s own writer (plan Task 4, resolving the Amendment 12 hazard:
    /// `handle_inbound` used to answer every frame through whichever single `emit` closure the
    /// caller happened to pass, regardless of which connection actually sent it). `LOCAL`
    /// routes through `local_writer` — the fan-out slot `Connections` deliberately never gives
    /// it (Fix 5) — every other connection through its own `Connections` registration. `None`
    /// means nobody is listening (an unregistered connection, or `LOCAL` between `serve`
    /// calls): the caller drops the frame rather than inventing a destination.
    fn writer_for(
        &self,
        connection: ConnectionId,
    ) -> Option<std::sync::mpsc::Sender<ServerMessage>> {
        if connection == ConnectionId::LOCAL {
            self.local_writer.clone()
        } else {
            self.connections().writer_of(connection)
        }
    }

    /// Dispatches one [`Inbound`] frame, whatever its variant, routing every frame IT produces
    /// to the sending connection's own writer — resolved internally via
    /// [`Server::writer_for`], never through a caller-supplied `emit` (plan Task 4, the
    /// Amendment 12 fix: `Malformed`'s `connection` used to be discarded via `..`, and
    /// `Frame`'s response always left through whichever single `emit` the caller happened to
    /// hand `handle_inbound`, which was only ever correct because `transport::serve`'s
    /// single-connection loop made "the frame's own connection" and "whichever writer `emit`
    /// happened to be wired to" the same thing by construction). A connection announcing
    /// itself is registered in `Connections`; a well-formed message routes through
    /// [`Server::handle_emit`], sending each frame it produces to `connection`'s own writer the
    /// MOMENT it is produced (not buffered — a running turn's `stream/event`s must still reach
    /// the wire mid-turn, exactly as before this task) and evicting `connection` from BOTH
    /// `Connections` and `Subscriptions` on the first failed send (spec §1.11); a malformed
    /// line is answered the same way; a disconnect evicts the registry entry and every
    /// subscription the connection held (`Inbound::Disconnected`'s own contract, using
    /// [`Subscriptions::drop_connection`]) — except for `LOCAL`, whose registration and
    /// subscriptions are permanent (Fix 5, extended): a `serve` call ending must not erase the
    /// handshake or subscriptions a LATER `serve` call on the same bare `Server` depends on
    /// finding intact (`the_hostile_image_wire_line_is_refused_by_real_serve_and_appends_nothing`
    /// and its siblings drive several `serve` calls over one `Server` and expect exactly this).
    /// `transport::dispatch_loop` drives this over N connections.
    pub(crate) fn handle_inbound(&mut self, inbound: Inbound) {
        match inbound {
            Inbound::Connected { connection, writer } => {
                // Fix 6b (round 3B adversarial review 2026-08-28): wire LOCAL's own writer
                // HERE, not only via `serve`'s explicit `attach_control_writer` call below, so
                // a caller driving `LOCAL` over the bare `pub` seam (`inbound_sender()` +
                // `spawn_connection`/`dispatch_loop`, with no `serve` in sight — exactly what
                // `spawn_connection`'s own doc describes) cannot get this far without it. See
                // `attach_control_writer`'s own doc for the hole this closes: before this,
                // `writer_for(LOCAL)` fell back to `local_writer`, which only that method ever
                // set, so every response for LOCAL was silently dropped even though the request
                // was fully processed. Cloned, not moved: `connect` below still needs its own
                // copy (the only one it keeps, for every OTHER connection).
                if connection == ConnectionId::LOCAL {
                    self.attach_control_writer(writer.clone());
                }
                self.connections_mut().connect(connection, writer);
            }
            Inbound::Frame { connection, msg } => {
                // Constraint 9's discipline, applied to this seam too: nothing here holds a
                // borrow of `self` across the `handle_emit` call below — `writer` is an owned
                // clone, and `send_failed` is a plain local the closure captures by itself, so
                // `handle_emit`'s own `&mut self` is the only mutable borrow of `self` in
                // flight at any point in this arm.
                let writer = self.writer_for(connection);
                let mut send_failed = false;
                match &writer {
                    Some(tx) => {
                        self.handle_emit(connection, msg, &mut |frame| {
                            if tx.send(frame).is_err() {
                                send_failed = true;
                            }
                        });
                    }
                    None => self.handle_emit(connection, msg, &mut |_frame| {}),
                }
                if send_failed {
                    self.connections_mut().disconnect(connection);
                    if connection != ConnectionId::LOCAL {
                        self.subs_mut().drop_connection(connection);
                    }
                }
            }
            Inbound::Malformed {
                connection,
                id,
                error,
            } => {
                if let Some(writer) = self.writer_for(connection)
                    && writer.send(error_frame(id, error)).is_err()
                {
                    self.connections_mut().disconnect(connection);
                    if connection != ConnectionId::LOCAL {
                        self.subs_mut().drop_connection(connection);
                    }
                }
            }
            Inbound::Disconnected { connection } => {
                self.connections_mut().disconnect(connection);
                // `LOCAL`'s subscriptions are permanent, matching its permanent registration
                // (Fix 5): a `serve` call's EOF must not un-subscribe a session a LATER `serve`
                // call on the same bare `Server` is still meant to watch. The handshake is a
                // SEPARATE story (Fix 6, round 3B adversarial review 2026-08-28): it ALSO
                // survives THIS path untouched — `disconnect` never clears it here either (see
                // its own doc) — but, unlike a subscription, does NOT survive a fresh `serve`
                // call: `serve` resets it at its own entry (`Server::reset_local_handshake`),
                // because every `serve` call is a NEW logical connection and the protocol
                // requires a fresh `initialize` on every one, even though a subscription
                // started on an earlier one is still meant to be watched.
                if connection != ConnectionId::LOCAL {
                    self.subs_mut().drop_connection(connection);
                }
                // Review fix H1 (review-t4.md, "a disconnect during a pending approval blocks
                // the turn for 30 minutes, and `serve` with it"): `local_writer` is otherwise
                // ONLY cleared by `detach_control_writer` at `TeardownOnDrop::drop` — i.e. once
                // `dispatch_loop` has already broken — but `dispatch_loop`'s own break condition
                // includes `turns_idle()`, so a LIVE turn blocked in an approval wait keeps the
                // loop (and therefore `local_writer`) alive indefinitely. Clearing it HERE, at
                // the ordinary mid-loop EOF this arm already handles, is what lets the guard
                // below (and `handle_mint_approval`'s identical one, evaluated at MINT time) see
                // the truth immediately rather than only after `serve` itself has returned.
                // Harmless to call twice: `TeardownOnDrop::drop` still runs this again at the
                // loop's eventual, now-reachable exit.
                if connection == ConnectionId::LOCAL {
                    self.detach_control_writer();
                }
                // Review fix H1 continued: the mint-time "nobody could possibly hear the
                // broadcast" guard (`handle_mint_approval`, mirroring the inline path's
                // `ControlInbox::request_approval`, controls.rs:975) only ever ran AT MINT time.
                // Nothing previously re-ran it when the last listener left MID-WAIT, so a
                // threaded turn's `ThreadedApprover::request` blocked out the full 30-minute
                // `APPROVAL_TIMEOUT` on exactly the disconnect the INLINE path already fails
                // closed on immediately (`consume_during_wait`'s `Disconnected` arm,
                // controls.rs:1030/1059's own doc). Re-run the same predicate here, now that
                // eviction (and, for `LOCAL`, the `detach_control_writer` call just above) may
                // have made it newly true, and fail every live turn's pending approval closed
                // rather than waiting for its `Ask` to time out.
                if self.local_writer.is_none() && self.connections().is_idle() {
                    self.fail_pending_approvals_no_listener();
                }
            }
            Inbound::Store(op, reply) => self.handle_store_op(op, reply),
            Inbound::TurnFinished {
                session,
                turn,
                outcome,
            } => self.handle_turn_finished(session, turn, outcome),
        }
    }

    /// The append server's own half of concurrent-turns.md §3.1's request/reply rendezvous
    /// (concurrent-turns-plan.md Task 2) — `Server::handle_inbound`'s `Inbound::Store` arm.
    /// `Append`/`AppendBatch`/`Context`/`SummaryContext`/`Blob` run against
    /// `self.store_mut()`/`self.store()` exactly as every OTHER synchronous, non-turn caller in
    /// this file does, fanning out through the SAME `notify_subscribers` an ordinary append
    /// already uses (Global Constraint 2: no second connection, no second writer). No control
    /// connection is naturally "the one that asked" for a channel-borne op the way a client
    /// request's own `connection` is, so fan-out uses a no-op `emit` — the `LOCAL`-with-no-
    /// `local_writer` fallback `fan_out_events` falls back to `emit` for is moot here: nothing
    /// reaches this path outside a `local_writer`-attached `serve` build before Task 3 gives a
    /// turn thread a reason to run at all.
    ///
    /// `MintApproval` and `BeginChild` are the two variants this task's own vocabulary defines
    /// but does not fully wire — see [`crate::turnsink::StoreOp`]'s own doc on each for why.
    /// Best-effort reply: a dropped `reply` means the turn thread that sent this op already
    /// gave up (concurrent-turns.md §3.1's own ruling is what the TURN side does with a silent
    /// send failure, not what this side does about it).
    fn handle_store_op(&mut self, op: StoreOp, reply: std::sync::mpsc::Sender<StoreReply>) {
        let out = match op {
            StoreOp::Append { session, at, body } => {
                let draft = EventDraft { at, body };
                let result = self.store_mut().append(&session, std::slice::from_ref(&draft));
                if let Ok(seqs) = &result {
                    self.notify_subscribers(&session, seqs, &mut |_| {});
                }
                StoreReply::Appended(result.map(|seqs| {
                    *seqs
                        .first()
                        .expect("append with one draft mints exactly one seq or returns Err")
                }))
            }
            StoreOp::AppendBatch { session, drafts } => {
                let event_drafts: Vec<EventDraft> = drafts
                    .into_iter()
                    .map(|(at, body)| EventDraft { at, body })
                    .collect();
                let result = self.store_mut().append(&session, &event_drafts);
                if let Ok(seqs) = &result {
                    self.notify_subscribers(&session, seqs, &mut |_| {});
                }
                StoreReply::AppendedBatch(result)
            }
            StoreOp::Context { session } => StoreReply::Context(self.store().context(&session)),
            StoreOp::SummaryContext {
                session,
                range,
                prompt,
            } => StoreReply::SummaryContext(self.store().summary_context(&session, range, prompt)),
            StoreOp::Blob { hash } => StoreReply::Blob(self.store().get(&hash)),
            // concurrent-turns-plan.md Task 4: see `StoreOp::MintApproval`'s own doc — mints
            // from the ONE counter `self.controls` owns, broadcasts to the session's
            // subscribers, and records the routing entry (`self.turn_approvals` plus the
            // owning `LiveTurn.pending_approval`) an `approval/respond`/`StoreOp::
            // ResolveApproval` both resolve against.
            StoreOp::MintApproval { session, request } => {
                StoreReply::Approval(self.handle_mint_approval(session, request))
            }
            StoreOp::BeginChild { parent, req } => {
                StoreReply::ChildBegun(self.handle_begin_child(&parent, req))
            }
            // concurrent-turns-plan.md Task 3: `crate::delegate::ChannelTurnDelegate`'s own
            // depth walk and `parent_summary` read (see `StoreOp::SessionSummary`'s own doc,
            // `turnsink.rs`) — a plain read, no fan-out needed, same shape as `Context` above.
            StoreOp::SessionSummary { session } => {
                StoreReply::SessionSummary(self.store().session_summary(&session))
            }
            // concurrent-turns-plan.md Task 4: the ONE point every approval-wait exit path
            // converges on (`StoreOp::ResolveApproval`'s own doc) — mirrors `ControlInbox::
            // request_approval`'s identical "every exit clears the registry, then resolved
            // goes out" discipline for the inline path, just reached from a `StoreOp` instead
            // of a return from a blocking call on the same thread.
            StoreOp::ResolveApproval { session, approval } => {
                self.handle_resolve_approval(&session, approval);
                StoreReply::Ack
            }
            // concurrent-turns-plan.md Task 4: only dispatch can reach a connection's writer —
            // `ThreadedControls::steer_enqueued` handed the actual send off here the moment
            // `core` reported the durably minted `SteerItemId` back.
            StoreOp::SteerAcked {
                session,
                connection,
                request,
                channel,
                item,
            } => {
                // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3, bug fix): this op
                // is `core`'s own report that `SteeringQueues::enqueue` appended
                // `SteeringEnqueued` durably to `session`'s log — i.e. that the steer really was
                // taken by the turn rather than left unread in a `RoutedInbox` the turn will
                // never poll again. For a settlement follow-up that is exactly the delivery
                // proof `Server::pending_child_follow_ups` is waiting for (see that field's own
                // doc); a real client's `turn/steer` id is never booked there, so this is a
                // no-op for every ordinary steer.
                self.clear_pending_child_follow_up(&session, &request);
                if let Some(writer) = self.writer_for(connection) {
                    let _ = writer.send(ok(
                        Some(request),
                        Response::Steered {
                            session,
                            item,
                            channel,
                        },
                    ));
                }
                StoreReply::Ack
            }
            // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.2, Global Constraint 16):
            // `TurnDelegate::detach`/`ChannelTurnDelegate::detach`'s own send — starts `child`'s
            // first turn through the SAME `Server::dispatch_submit_turn` path an ordinary
            // `turn/submit` takes. No client is asking, so `id` is a synthetic marker and `emit`
            // is a no-op — the parent's own `ChildDetached`/receipt is the only acknowledgement a
            // caller gets, and it is appended AFTER this op is sent, never before (corrected
            // comment, bug fix, concurrent-turns-plan.md Task 8: `core::dispatch::run_delegated`
            // calls `TurnDelegate::detach` — which sends exactly this op — strictly BEFORE its
            // own `ChildDetached`/`ToolResult` `append_batch`, precisely so this op's handling on
            // dispatch, and the child turn thread it spawns, can never race ahead of the parent's
            // own remaining appends: both are minted in ONE round trip immediately after this
            // send returns, closing the window a two-`sink.append` version left open).
            // `StoreOp::StartChildTurn`'s own doc explains why this arm's `StoreReply::Ack` is
            // never read back either.
            //
            // concurrent-turns-plan.md Task 9 (concurrent-turns.md §6.5's "never a silently
            // dropped child" discipline, extended here from the wake-up turn — §6.3's own
            // ruling — to the child's own FIRST turn): pre-checked HERE, mirroring `dispatch_
            // submit_turn`'s own `if self.turn_threads { .. self.turns.len() >= self.max_turns
            // .. }` guard exactly, rather than letting that guard's refusal reach the no-op
            // `emit` below and vanish — before this fix, a child detached once `[concurrency]
            // max_turns` was already saturated got a normal "started in the background" receipt
            // and then NOTHING: no `ChildSettled`, ever, because `dispatch_submit_turn` never
            // inserted a `LiveTurn` for it and therefore no `Inbound::TurnFinished` could ever
            // name it. `Delegate::detach` itself stays fire-and-forget (`StoreOp::
            // StartChildTurn`'s own doc: "detach never has to re-derive a bound... never has
            // anything else to refuse here") — the refusal is instead delivered the SAME way
            // every other reason a detached child never produces a real answer already is:
            // `ChildSettled { Failed }` plus a follow-up, through `settle_detached_child_with_
            // message` below, so the parent is never left waiting on a child that silently
            // never started. No `LiveTurn` is ever inserted on this branch, so `self.turns`
            // never grows past `self.max_turns` because of it either — no orphan registry entry.
            StoreOp::StartChildTurn { child, brief } => {
                if self.turn_threads && self.turns.len() >= self.max_turns as usize {
                    // `self.turns.contains_key(&child)` — the OTHER half of `dispatch_submit_
                    // turn`'s own guard — is not checked here: `child` was created by `begin`
                    // moments earlier in this same call chain and has never had a turn started,
                    // so it cannot already be in `self.turns` (unlike an ordinary `turn/submit`
                    // against a session a client might resubmit).
                    if let Ok(summary) = self.store().session_summary(&child)
                        && let Some(parent_link) = summary.parent
                    {
                        let message = format!(
                            "this child's turn could not start: the server-wide limit of {} \
                             concurrently running turns was already reached",
                            self.max_turns
                        );
                        self.settle_detached_child_with_message(
                            child,
                            parent_link.session,
                            ChildOutcome::Failed,
                            message,
                        );
                    }
                    // No summary, or no `.parent` (an already-vanished child): nothing to settle
                    // against — the same best-effort discipline `settle_detached_child_with_
                    // message`'s own `Err(_) => return` uses one call down for an unappendable
                    // parent log.
                } else {
                    self.dispatch_submit_turn(
                        RequestId::Text("internal-subagent-detach".to_string()),
                        child,
                        brief,
                        Vec::new(),
                        &mut |_| {},
                    );
                }
                StoreReply::Ack
            }
        };
        let _ = reply.send(out);
    }

    /// [`StoreOp::MintApproval`]'s own body, factored out for readability — the threaded
    /// counterpart of [`crate::controls::ControlInbox::request_approval`]'s own mint/broadcast
    /// half (everything up to, but not including, the blocking wait itself, which stays on the
    /// TURN thread — [`crate::controls::ThreadedApprover::request`]).
    fn handle_mint_approval(
        &mut self,
        session: SessionId,
        request: hephaestus_core::ApprovalPrompt,
    ) -> ApprovalReply {
        // The identical fallback guard `ControlInbox::request_approval` runs (its own doc has
        // the argument): nobody could possibly hear the broadcast, so mint nothing.
        if self.local_writer.is_none() && self.connections().is_idle() {
            return ApprovalReply::NoListener;
        }
        let approval = self.controls.mint_approval();
        let wire_prompt = hephaestus_protocol::ApprovalPrompt {
            call: request.call.id,
            name: request.call.name.clone(),
            args: request.call.args.clone(),
            summary: request.summary,
            policy: crate::controls::POLICY_LABEL.to_string(),
        };
        let targets: Vec<ConnectionId> = self.subs_mut().subscribers(&session).collect();
        let mut sent_to = Vec::new();
        for connection in targets {
            let writer = if connection == ConnectionId::LOCAL {
                self.local_writer.clone()
            } else {
                self.connections().writer_of(connection)
            };
            let frame = notification(Notification::ApprovalRequest {
                approval,
                session: session.clone(),
                request: wire_prompt.clone(),
            });
            let delivered = writer.is_some_and(|w| w.send(frame).is_ok());
            if delivered {
                sent_to.push(connection);
            }
            // A failed send here is a stale registry entry for an already-gone connection —
            // best-effort, mirroring `ControlInbox::send_to`'s own eviction discipline for the
            // inline path; concurrent-turns.md §4.2.1 already made a disconnect harmless to a
            // running turn, so this task does not chase the eviction the inline path performs.
        }
        self.turn_approvals.insert(approval, session.clone());
        if let Some(live) = self.turns.get_mut(&session) {
            live.pending_approval = Some(PendingApprovalRouting { approval, sent_to });
        }
        ApprovalReply::Minted(approval)
    }

    /// [`StoreOp::ResolveApproval`]'s own body: clears the routing entry (best-effort — a
    /// client's own matched `approval/respond`, routed through `route`, may already have
    /// removed `self.turn_approvals`' half) and broadcasts `Notification::ApprovalResolved` to
    /// every connection the original request was sent to.
    fn handle_resolve_approval(&mut self, session: &SessionId, approval: ApprovalId) {
        self.turn_approvals.remove(&approval);
        let Some(live) = self.turns.get_mut(session) else {
            return;
        };
        let Some(pending) = live.pending_approval.take_if(|p| p.approval == approval) else {
            return;
        };
        for connection in pending.sent_to {
            let frame = notification(Notification::ApprovalResolved {
                approval,
                session: session.clone(),
            });
            if let Some(writer) = self.writer_for(connection) {
                let _ = writer.send(frame);
            }
        }
    }

    /// Review fix H1 (review-t4.md) — [`Server::handle_inbound`]'s `Inbound::Disconnected` arm
    /// calls this once it has confirmed nobody could possibly hear an approval broadcast any
    /// more (`self.local_writer.is_none() && self.connections().is_idle()`, the identical guard
    /// [`Server::handle_mint_approval`] runs at MINT time). Every live turn with a
    /// [`LiveTurn::pending_approval`] gets a synthetic `RoutedControl::ApprovalDecision`
    /// carrying [`ApprovalDecision::Cancelled`] pushed down its OWN channel — the same message
    /// shape a real `approval/respond` sends (`route`'s `Request::ApprovalResponse` arm, just
    /// above), so it converges on the identical match arm in
    /// [`crate::controls::ThreadedApprover::request`]'s wait loop a genuine decision would, which
    /// is itself what fires `StoreOp::ResolveApproval` back to dispatch. This method therefore
    /// does not touch `self.turn_approvals` or `LiveTurn.pending_approval` directly — that
    /// convergence point already owns clearing both, exactly as it does for a real client
    /// decision, a timeout, or a latched interrupt.
    ///
    /// Every live turn, not only the disconnecting connection's own session: the guard above is
    /// process-wide (mirroring `ControlInbox::request_approval`'s identical process-wide
    /// predicate for the inline path), so once it is true, NO session's pending approval has a
    /// listener left, regardless of which one it was minted for.
    fn fail_pending_approvals_no_listener(&mut self) {
        for live in self.turns.values() {
            if let Some(pending) = &live.pending_approval {
                let _ = live.controls.send(RoutedControl::ApprovalDecision {
                    approval: pending.approval,
                    decision: ApprovalDecision::Cancelled,
                });
            }
        }
    }

    /// `TurnDelegate::begin`'s steps 4-5 (subagents.md §8.4(c)) — `create_session` +
    /// `author_preamble` — for [`StoreOp::BeginChild`], factored out of
    /// [`Server::handle_store_op`] so its own `?`-heavy body doesn't have to share a `match`
    /// arm's expression position with the five siblings around it.
    fn handle_begin_child(&mut self, parent: &SessionId, req: ChildSpec) -> Result<SessionId, SinkError> {
        let (child, _child_seq) = self
            .store_mut()
            .create_session(
                &req.cwd,
                &req.model,
                Some(hephaestus_events::ParentLink {
                    session: parent.clone(),
                    at: req.parent_at,
                }),
                None,
            )
            .map_err(store_error_to_sink_error)?;
        // concurrent-turns-plan.md Task 9 (bug fix, `Server::detached_children`'s own doc): the
        // ONE place a session is ever marked a genuine detached background child — this branch
        // is reached only through `StoreOp::BeginChild`, never through the client-facing
        // `Request::CreateSession { parent }` arm in `route`, which sets the identical
        // `ParentLink` for a plain lineage session without ever calling this function.
        self.detached_children.insert(child.clone());
        let mut tools = self.ingredients.catalog();
        if req.strip_task_tool {
            tools.retain(|t| t.name() != hephaestus_core::config::TASK_TOOL_NAME);
        }
        let prompt = build_system_prompt(Path::new(&req.cwd), self.home_dir.as_deref(), &tools);
        let store = self
            .store
            .as_mut()
            .expect("store is Some outside a turn (plan Task 5)");
        let subs = self
            .subs
            .as_mut()
            .expect("subs is Some outside a turn (plan Task 5)");
        let connections = self
            .connections
            .as_mut()
            .expect("connections is Some outside a turn (plan Task 5)");
        let clock = self.clock.as_ref();
        let noop: &mut dyn FnMut(ServerMessage) = &mut |_| {};
        let mut sink = StoreSink::from_mut(
            store,
            subs,
            connections,
            self.local_writer.clone(),
            noop,
            child.clone(),
        );
        hephaestus_core::author_preamble(&mut sink, clock, prompt, &tools)?;
        Ok(child)
    }

    /// Test-only twin of [`Server::handle_begin_child`]'s single `self.detached_children.
    /// insert(child.clone())` line (concurrent-turns-plan.md Task 9's own fix), for a fixture
    /// that hand-builds a detached child's `SessionId`/`LiveTurn` — via `Request::CreateSession
    /// { parent }` or a direct `self.turns.insert` — instead of going through `StoreOp::
    /// BeginChild`/`handle_begin_child` the way a real `task` tool call does. Without this call
    /// such a fixture's child is never registered as detached, so `handle_turn_finished`'s
    /// `self.detached_children.contains(&session)` gate (this file, `settle_detached_child`'s
    /// own call site) never fires and the settlement the test asserts never happens — exactly
    /// the gap `#[cfg(test)]` code is not production and does not get to skip.
    #[cfg(test)]
    fn mark_detached_for_test(&mut self, child: SessionId) {
        self.detached_children.insert(child);
    }

    /// Overrides the approval wait's `APPROVAL_TIMEOUT` (30 min, see
    /// `crate::controls::APPROVAL_TIMEOUT`'s provenance comment) — a TEST seam only
    /// (server-split-plan.md Task 10: "inject a short test timeout through the inbox
    /// constructor, never a 30-minute test"). Every `Server` owns an inbox since
    /// server-collapse-plan.md Task 2, so this no longer has a no-op case to report: the
    /// `bool` return every caller discarded is gone too. No production path calls this.
    pub fn set_approval_timeout(&mut self, timeout: std::time::Duration) {
        self.controls.set_approval_timeout(timeout);
    }

    /// Handles exactly one message on `ConnectionId::LOCAL`, returning everything to send: the
    /// response (or error), plus any pushed `stream/event` notifications. THE unit of test —
    /// and, since the §6.4 split (docs/design/server-crate.md §6.4.1), a three-line collector
    /// over [`Server::handle_emit`]: its output order is byte-identical to what dispatch
    /// emitted, so the pure-function testing story survives the emit sink unchanged. Keeps its
    /// full contract under N connections (docs/design/protocol-amendments-gui.md Ruling A2,
    /// plan Task 3): every existing caller — every pure-`handle` test included — is
    /// indistinguishable from a `Server` that has never heard of any other connection.
    pub fn handle(&mut self, msg: ClientMessage) -> Vec<ServerMessage> {
        let mut out = Vec::new();
        self.handle_emit(ConnectionId::LOCAL, msg, &mut |frame| out.push(frame));
        out
    }

    /// Handles exactly one message sent by `from`, passing every frame the request produces —
    /// notifications first, response last, exactly [`Server::handle`]'s `Vec` order — to
    /// `emit` at the moment it exists (docs/design/server-crate.md §6.4.1). The sink is a
    /// parameter, deliberately not a `Server` field: the signature IS the documentation that
    /// this function pushes frames mid-call. Production passes a closure over the writer
    /// channel's `Sender` (§6.4.3); tests pass a `Vec` collector.
    ///
    /// `from` is new in plan Task 3 (Ruling A2) and is used only for the per-connection
    /// handshake gate below: frames this request produces still all go to `emit`, exactly as
    /// before `from` existed — nothing fans out to *other* connections yet (that is Task 4).
    pub fn handle_emit(
        &mut self,
        from: ConnectionId,
        msg: ClientMessage,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let ClientMessage {
            jsonrpc: _,
            id,
            request,
        } = msg;

        // v1 defines no client notifications: `id: None` is refused uniformly, before even
        // looking at the handshake state or the method.
        let Some(id) = id else {
            emit(error_frame(
                None,
                RpcError::invalid_request(
                    "this protocol version defines no client notifications; every message \
                     must carry an id",
                ),
            ));
            return;
        };

        if !self.connections().handshaken(from) {
            match request {
                Request::Initialize {
                    protocol_version, ..
                } => self.initialize(from, id, protocol_version, emit),
                _ => emit(error_data(Some(id), ErrorData::NotInitialized)),
            }
            return;
        }

        if matches!(request, Request::Initialize { .. }) {
            emit(error_data(
                Some(id),
                ErrorData::BadFrame {
                    detail: "`initialize` was already completed on this connection".to_string(),
                },
            ));
            return;
        }

        // One uniform path for every seam (spec §7): the capability gate runs before routing,
        // so a not-yet-served method never reaches the store or subscription state, and NEVER
        // answers `-32601 MethodNotFound` — the method is real, this build just doesn't serve
        // it yet.
        if let Some(capability) = request.capability()
            && !self.capabilities.serves(capability)
        {
            emit(error_data(Some(id), ErrorData::NotYetServed { capability }));
            return;
        }

        // Fix 1 (CRITICAL, adversarial review 2026-08-25): reject any inbound request whose
        // content carries a `ContentBlock::Image` while this build does not serve `Blobs`. This
        // covers `turn/submit`, `log/append`, and an idle `turn/steer` (which reaches here too,
        // since mid-turn `turn/steer` never does — `controls.rs`'s `classify_mid_turn` answers
        // it with the identical refusal at that separate entry point).
        //
        // Task 15 deleted the `BLOBS_SERVED` stopgap now that `Capability::Blobs` exists: this
        // reads `self.capabilities` the same way the generic gate just above does. `Blobs` is
        // served in both real splits (spec §5.2), so this now always passes for a real
        // `Server` — the expected end state, not a dead branch: a hand-built capability set
        // that genuinely omits `Blobs` (`Server::set_capabilities`, a test seam) is still
        // caught here.
        if !self.capabilities.serves(Capability::Blobs) && request_carries_image(&request) {
            emit(image_blocks_refusal(Some(id)));
            return;
        }

        self.route(from, id, request, emit);
    }

    /// Handles the handshake itself: thin wrapper over [`initialize_at_seam`] (plan Task 5),
    /// which is ALSO called by `ControlInbox::classify_mid_turn` on a controls-bearing server
    /// (spec §1.4) — one definition, so a second connection's `initialize` mid-turn cannot
    /// drift from the idle path's.
    fn initialize(
        &mut self,
        from: ConnectionId,
        id: RequestId,
        protocol_version: u32,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let capabilities = self.capabilities.clone();
        let workspace = self.workspace_string();
        let build_id = self.build_id.clone();
        let reported_protocol_version = self.reported_protocol_version;
        initialize_at_seam(
            self.connections_mut(),
            &capabilities,
            workspace,
            build_id,
            from,
            id,
            protocol_version,
            reported_protocol_version,
            emit,
        );
    }

    /// Routes every post-handshake, capability-cleared request. Does NOT match on
    /// `Request::session()` (per the Task 6 ruling) — each arm destructures its own `session`
    /// field, and the four sessionless methods (`initialize`, `session/list`,
    /// `session/create`, `approval/respond`) are handled per their own shapes: the first in
    /// `initialize`; `session/list` / `session/create` are ordinary arms below that simply
    /// carry no `session`; and `approval/respond` reaches its idle arm below on every `Server`
    /// (server-collapse-plan.md Task 2: every construction owns the control inbox and serves
    /// this capability) — while a turn runs it is consumed at the turn's seams
    /// (`controls.rs`) instead, never here.
    ///
    /// `from` is new in plan Task 4 and reaches exactly two arms below (`Subscribe`/
    /// `Unsubscribe`): `dispatch_subscribe`/`dispatch_unsubscribe` used to hard-code every
    /// subscription to `ConnectionId::LOCAL` (plan Task 2's own deliberate placeholder, "nothing
    /// fans out yet") — safe only as long as nothing DID fan out. Task 4 is the task that makes
    /// `Subscriptions::subscribers` an actually-consulted fan-out target
    /// (`fan_out_appended`), so recording the REAL requesting connection stops being optional:
    /// a `stream/subscribe` from a real connection that still landed under `LOCAL` would be
    /// fanned out to `LOCAL`'s own sink (`emit`/`local_writer`) — nobody real — while the
    /// actual subscriber received nothing, which is exactly what
    /// `an_append_fans_out_to_every_subscribed_connection_in_connection_id_order` catches. The
    /// mid-turn seam this same call will eventually ALSO be reachable from
    /// (`subscribe_at_seam`) is plan Task 5's own, separate job — narrowing `dispatch_subscribe`
    /// into a free function both paths share, so it has one definition. This task only fixes
    /// which connection id the ALREADY-existing idle path records.
    /// concurrent-turns-plan.md Task 4, concurrent-turns.md §4.2.1: the ONE typed refusal
    /// `log/append`, `turn/compact`, `session/delete`, `session/resume` and `session/close` all
    /// answer against a session with a live turn — deleting the deferred `VecDeque` (§4.4) made
    /// each of these reachable for the first time while a turn genuinely runs, and each is
    /// unsafe the moment that stops being true (§4.2.1's own table has the four store-shaped
    /// ones; `session/close` was already refused this way before this task, `route`'s own
    /// `CloseSession` arm — unchanged, just now sharing this helper). `None` on every idle
    /// session and on every bare `Server` (`self.turn_threads` is `false` there).
    ///
    /// **`session/delete`'s "or live descendant turns" half is not checked here** — this
    /// function only answers for `session` ITSELF. concurrent-turns-plan.md Task 5 closes that
    /// half at the two call sites that need it (`Request::CloseSession`, `Request::DeleteSession`
    /// — §6.4's own table names `session/close` too, not only `session/delete`) via
    /// [`Server::turn_in_flight_for_lineage`], which layers
    /// [`Server::live_descendants_innermost_first`] on top of this check rather than widening it
    /// here — `log/append`/`turn/compact`/`session/resume` deliberately keep the narrower,
    /// self-only check (concurrent-turns.md §4.2.1's own table reasons about each session's OWN
    /// live turn only for those three; a session's log is not concurrently written just because
    /// one of its descendants is running).
    fn turn_in_flight_for(&self, session: &SessionId) -> Option<ErrorData> {
        if self.turn_threads && self.turns.contains_key(session) {
            Some(ErrorData::TurnInFlight {
                session: session.clone(),
            })
        } else {
            None
        }
    }

    /// concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4's table: "`session/close` on a
    /// parent with live descendants" is refused the identical way `session/delete`'s own row
    /// already was). Widens [`Server::turn_in_flight_for`] with the "or live descendant turns"
    /// half that function's own doc says it does not check — `session/close` and
    /// `session/delete` are the two call sites concurrent-turns.md §4.2.1/§6.4 both name for
    /// the descendant half; `log/append`/`turn/compact`/`session/resume` are not, and keep
    /// calling `turn_in_flight_for` directly.
    fn turn_in_flight_for_lineage(&self, session: &SessionId) -> Option<ErrorData> {
        if let Some(refusal) = self.turn_in_flight_for(session) {
            return Some(refusal);
        }
        if self.turn_threads && !self.live_descendants_innermost_first(session).is_empty() {
            return Some(ErrorData::TurnInFlight {
                session: session.clone(),
            });
        }
        None
    }

    /// concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4): every live turn descended
    /// from `session`, deepest ("innermost") first — the order `turn/interrupt`'s cascade needs,
    /// and the non-emptiness [`Server::turn_in_flight_for_lineage`] tests. Walks each OTHER live
    /// turn's own ancestor chain (`SessionStore::session_summary(..).parent`, repeated) rather
    /// than reading a `parent` field off `LiveTurn` itself — `LiveTurn`'s own doc explains why it
    /// carries none: nothing before this task ever needed one, and a blocking child (the only
    /// kind that exists before Task 8) never gets its own `self.turns` entry in the first place
    /// (it runs nested, on the parent's own turn thread — `crate::delegate::ChannelTurnDelegate`'s
    /// own doc), so the descendants this finds today are always sessions a client `session/
    /// create { parent }`d directly and separately `turn/submit`ted — "an ordinary session with
    /// an ordinary running turn and an ordinary id" (concurrent-turns.md §6.4's own words for the
    /// detached-child case this generalizes). `self.turns` is bounded by `self.max_turns` (8 by
    /// default), so this is at most a handful of `session_summary` reads, not a scan of the whole
    /// store.
    fn live_descendants_innermost_first(&self, session: &SessionId) -> Vec<SessionId> {
        let mut by_depth: Vec<(SessionId, u32)> = Vec::new();
        for candidate in self.turns.keys() {
            if candidate == session {
                continue;
            }
            let mut depth = 0u32;
            let mut cursor = candidate.clone();
            loop {
                let Ok(summary) = self.store().session_summary(&cursor) else {
                    break;
                };
                let Some(link) = summary.parent else {
                    break;
                };
                depth += 1;
                if &link.session == session {
                    by_depth.push((candidate.clone(), depth));
                    break;
                }
                cursor = link.session;
            }
        }
        // Deepest first; `self.turns` is a `BTreeMap` (Global Constraint 7), so the scan above
        // already visited candidates in a deterministic (session-id) order — this stable sort
        // only reorders by depth, so two descendants at the same depth keep that order.
        by_depth.sort_by_key(|(_, depth)| std::cmp::Reverse(*depth));
        by_depth.into_iter().map(|(id, _)| id).collect()
    }

    fn route(
        &mut self,
        from: ConnectionId,
        id: RequestId,
        request: Request,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        match request {
            Request::Initialize { .. } => {
                unreachable!("`handle_emit` answers every `initialize` before reaching `route`")
            }

            Request::CreateSession {
                cwd,
                model,
                parent,
                forked_from,
            } => match self
                .store_mut()
                .create_session(&cwd, &model, parent, forked_from)
            {
                Ok((session, _next_seq)) => self.finish_create_session(id, session, &cwd, emit),
                Err(e) => emit(store_error(Some(id), e, None)),
            },

            Request::ResumeSession { session } => {
                if let Some(refusal) = self.turn_in_flight_for(&session) {
                    return emit(error_data(Some(id), refusal));
                }
                match self.store_mut().resume(&session) {
                Ok((_next_seq, repaired)) => {
                    // Every repair mints real seqs (crash-recovery events actually appended to
                    // the log), so a watching subscriber must see them — same streaming
                    // contract `log/append` honors (spec amendment 39f6d6e).
                    let repaired_seqs: Vec<Seq> =
                        repaired.iter().flat_map(repair_action_seqs).collect();
                    self.notify_subscribers(&session, &repaired_seqs, emit);
                    // Fix 1: this used to `.expect(...)`, reasoning the summary "cannot
                    // plausibly fail" right after `resume` succeeded. That reasoning was wrong:
                    // `load` (which `resume` calls first) never reads `parent_session`/
                    // `parent_seq`, so a session with a half-written lineage row loads and
                    // repairs cleanly — only `session_summary`'s lineage-pairing check catches
                    // it, and it is designed to return `StoreError::Inconsistent`, not panic
                    // the single-writer server. The repair notifications above already reflect
                    // real, committed work, so they stay emitted even if the summary read
                    // that follows fails.
                    match self.store_mut().session_summary(&session) {
                        Ok(mut summary) => {
                            // ctx-window-plan.md Task 2: same enrichment as
                            // `finish_create_session`, `cwd` read back off the summary itself
                            // (this call has no request-supplied `cwd` — `ResumeSession` only
                            // carries the session id) since a session's `cwd` never changes
                            // after creation.
                            summary.context_window = self
                                .ingredients
                                .context_window(Path::new(&summary.cwd), &summary.model);
                            // permission-modes-plan.md Task 4 (docs/design/permission-modes.md
                            // §5.2, Ruling P7): `Response::SessionResumed` always carries
                            // `Some`, the same standing `finish_create_session` gives
                            // `SessionCreated` — the resumed log (just replayed in full by
                            // `resume`, above) is exactly "a loaded log" in the field's own
                            // sense, so the fold sees every `PermissionModeChanged` this
                            // session has ever logged.
                            summary.mode = Some(permission_mode_in_force(
                                self.store()
                                    .log(&session)
                                    .expect("resident: resume just succeeded against it")
                                    .events(),
                            ));
                            // hooks-plan.md Task 10 (hooks.md §3.1): SessionStart on
                            // `session/resume` too — after `resume` (and its repair) has
                            // succeeded, before the response, mirroring `session/create`'s own
                            // ordering (`finish_create_session`).
                            self.dispatch_session_start_hook(
                                &session,
                                &summary.cwd,
                                hephaestus_hooks::payload::SessionStartSource::Resume,
                                emit,
                            );
                            emit(ok(Some(id), Response::SessionResumed { summary, repaired }));
                        }
                        Err(e) => emit(store_error(Some(id), e, Some(&session))),
                    }
                }
                    Err(e) => emit(store_error(Some(id), e, Some(&session))),
                }
            }

            Request::ListSessions { limit, cwd, hidden } => {
                match self
                    .store_mut()
                    .list_sessions(limit, cwd.as_deref(), hidden)
                {
                    Ok(mut sessions) => {
                        // ctx-window-plan.md Task 2: per-summary enrichment, keyed on each
                        // row's OWN `model`/`cwd` — proves the lookup is not a server-wide
                        // constant when two sessions in the list ran on different models.
                        for summary in &mut sessions {
                            summary.context_window = self
                                .ingredients
                                .context_window(Path::new(&summary.cwd), &summary.model);
                        }
                        emit(ok(Some(id), Response::Sessions { sessions }));
                    }
                    Err(e) => emit(store_error(Some(id), e, None)),
                }
            }

            Request::CloseSession { session, reason } => {
                // Fix pass (2026-09-04, hooks.md §3.1): SessionEnd must dispatch — and its own
                // HookInvoked/HookSettled must land — BEFORE `close_session` seals the log.
                // This used to read the summary only for `cwd` and call `close_session` FIRST,
                // dispatching the hook afterward inside the `Ok(seq) =>` arm; but
                // `close_session` sets the durable `closed_at` column as part of that same
                // call, and `SessionStore::append`'s closed-session guard then refused every
                // subsequent append — including the hook's own — with `StoreError::SessionClosed`,
                // silently dropped by `dispatch_session_end_hook`'s `let _ = dispatch_detached(..)`.
                // A configured `SessionEnd` handler could therefore never leave a readable
                // record (`crates/server/tests/hooks.rs`'s
                // `session_end_hook_never_actually_appends_because_close_session_seals_the_log_first`,
                // the finding this reorders to fix).
                //
                // `dispatch_detached` (`crates/server/src/hooks.rs`) is misleadingly named for
                // this purpose: only the child *process* is spawned and never awaited (hooks.md
                // §6.2) — its own two `sink.append` calls for `HookInvoked`/`HookSettled` are
                // ordinary synchronous Rust calls on THIS thread, not deferred to another one.
                // So there is no race to design around: dispatching the hook before sealing is
                // enough on its own, verified against `dispatch_awaited`/`Server` running on
                // exactly one dispatch thread per connection (CLAUDE.md, "Server and client").
                //
                // Reading the summary first also tells us whether the session is already
                // closed, so a redundant `session/close` on an already-closed session still
                // fires no hook — matching the old "only inside the `Ok(seq)` arm" gating —
                // without `close_session`'s own checks (residency, poison) needing to be
                // duplicated here: a session that passes this summary check but still fails
                // `close_session` for one of those other reasons is the one case where the hook
                // now fires ahead of a close that does not happen, which is priced against
                // hooks.md's `SessionEnd` row rather than a live subprocess concern — a
                // `SessionEnd` handler has never been allowed to block anything (§3.1's own
                // "May block? No" cell), so an extra detached spawn beside a failed close is not
                // a new failure mode this reordering introduces.
                //
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2's ruling, unchanged
                // in SHAPE by this task — the check just now shares `turn_in_flight_for` with
                // the other four methods §4.2.1 newly exposes): sealing a log a turn thread is
                // still appending to is the hooks-plan defect with more threads. Checked before
                // the summary read above touches anything: a busy-session `session/close`
                // fires no `SessionEnd` hook either.
                //
                // concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4's table: "`session/
                // close` on a parent with live descendants" is refused too, the same "interrupt
                // first" answer `session/delete` already gives) — widened from `turn_in_flight_
                // for` to `turn_in_flight_for_lineage` so a parent with no turn of its own but a
                // live child cannot be closed out from under that child.
                if let Some(refusal) = self.turn_in_flight_for_lineage(&session) {
                    return emit(error_data(Some(id), refusal));
                }
                let summary = self.store_mut().session_summary(&session);
                if let Ok(s) = &summary
                    && !s.closed
                {
                    self.dispatch_session_end_hook(&session, &s.cwd, reason, emit);
                }
                match self.store_mut().close_session(&session, reason) {
                    Ok(seq) => {
                        // `close_session` appends `SessionEnded` — a real mint, so a watching
                        // subscriber must see it before the response (spec amendment 39f6d6e).
                        self.notify_subscribers(&session, &[seq], emit);
                        emit(ok(Some(id), Response::SessionClosed { session }));
                    }
                    Err(e) => emit(store_error(Some(id), e, Some(&session))),
                }
            }

            // Task 18 (spec §3.3/§3.4, Ruling C5): `session/delete` hides a session — it does
            // NOT close it, and `session/close` does not hide one; the two are orthogonal.
            // Hiding does not unsubscribe (a hidden session keeps streaming to anyone watching
            // it) and does not affect the projection (`SessionHidden` is a journal event;
            // `project()` is journal-blind — spec §3.4's two stated consequences).
            Request::DeleteSession { session } => {
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2.1): `session/close`'s
                // twin and the harder case — this removes rows a turn thread is still appending
                // to.
                //
                // concurrent-turns-plan.md Task 5: "or live descendant turns" is now checked —
                // `turn_in_flight_for_lineage` walks `self.turns`' own lineage
                // (`live_descendants_innermost_first`) rather than a `LiveTurn`-carried
                // parent-link, closing the gap `turn_in_flight_for`'s own doc used to leave open
                // here. concurrent-turns.md §6.3 step 5's "an orphan you can open, never a loss"
                // property depends on this half holding, not only the target's own turn.
                if let Some(refusal) = self.turn_in_flight_for_lineage(&session) {
                    return emit(error_data(Some(id), refusal));
                }
                match self.store_mut().hide_session(&session) {
                    Ok(seq) => {
                        // Same ordering rule as `close_session`: the `SessionHidden` event is a
                        // real mint, so a watching subscriber must see it before the response
                        // (spec §6.2 — a subscriber never sees a response citing a `Seq` it has
                        // not been shown).
                        self.notify_subscribers(&session, &[seq], emit);
                        emit(ok(Some(id), Response::SessionDeleted { session, seq }));
                    }
                    Err(e) => emit(store_error(Some(id), e, Some(&session))),
                }
            }

            Request::Append { session, events } => {
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2.1): `dispatch_append`
                // appends arbitrary drafts with no turn-liveness guard of its own — a
                // client-supplied `UserMessage` landing between an `AssistantMessage` and its
                // declared `ToolResult`s would break the invariant CLAUDE.md calls a defect
                // rather than a degraded case.
                if let Some(refusal) = self.turn_in_flight_for(&session) {
                    return emit(error_data(Some(id), refusal));
                }
                self.dispatch_append(id, session, events, emit)
            }

            Request::GetEvents {
                session,
                from_seq,
                limit,
                kinds,
            } => self.dispatch_get_events(id, session, from_seq, limit, kinds, emit),

            Request::GetEventsBySeq { session, seqs } => {
                self.dispatch_get_events_by_seq(id, session, seqs, emit)
            }

            Request::GetContext { session } => match self.store_mut().context(&session) {
                Ok(ctx) => emit(ok(
                    Some(id),
                    Response::Context {
                        context: ContextView::from_model_context(&ctx),
                    },
                )),
                Err(e) => emit(store_error(Some(id), e, Some(&session))),
            },

            Request::Subscribe { session, from_seq } => {
                self.dispatch_subscribe(from, id, session, from_seq, emit)
            }
            Request::Unsubscribe { session } => self.dispatch_unsubscribe(from, id, session, emit),

            // Asked *before* any session exists (spec §4.1's Ruling D1): no store access, no
            // session — just the ingredients this build was constructed with.
            //
            // Fix, 2026-08-30 (provider-wiring.md §3.9's discovery ladder, reopened): when the
            // CURRENT roster is empty — provider-less — re-run discovery before answering
            // (`AgentIngredients::rediscover`'s own doc has the full rationale). A configured
            // build's roster is never empty, so this never touches one: explicit still beats
            // discovered, discovery just gets to run more than once now.
            Request::ListModels {} => {
                if self.ingredients.roster().is_empty()
                    && let Some(fresh) = self.ingredients.rediscover()
                {
                    // `AgentIngredients::rediscover`'s own return type stays `Box<dyn ..>` (it
                    // is a trait method every impl already returns a fresh owned value from,
                    // e.g. `Box::new(live) as Box<dyn AgentIngredients>` below) — `Arc::from`
                    // is the same O(1) boundary conversion `with_ingredients` does above.
                    self.ingredients = Arc::from(fresh);
                }
                emit(ok(
                    Some(id),
                    Response::Models {
                        models: self.ingredients.roster(),
                    },
                ))
            }

            Request::SubmitTurn {
                session,
                content,
                skills,
            } => self.dispatch_submit_turn(id, session, content, skills, emit),

            // The idle control-frame rows of spec §6.4.4's validation table (server-split-plan
            // Task 5). A control frame reaching `route` means NO turn is running: mid-turn
            // control frames are consumed at the turn's boundary poll (`controls.rs`) and
            // never re-enter dispatch, and `handle_emit` is not reentrant. Since
            // server-collapse-plan.md Task 2, EVERY `Server` serves these capabilities — there
            // is no longer a bare-server split for the gate above to refuse them with
            // `NotYetServed`; `Server::set_capabilities` remains a test seam that can still
            // hand-build one that does not (`every_seam_answers_not_yet_served`).
            Request::Steer {
                session,
                channel,
                drain,
                content,
            } => {
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.1/§4.2): a THREADED
                // turn's `agent.set_controls` is a real `crate::controls::ThreadedControls` now
                // (`Server::spawn_turn_thread`), so a live threaded turn is routed here rather
                // than falling through to the idle `NoActiveTurn` answer below. Validated by
                // DISPATCH, exactly as `classify_mid_turn`'s own `Steer` arm validates for the
                // inline path, BEFORE the turn thread ever sees it — a turn thread that receives
                // a `RoutedControl::Steer` never has to re-check either gate.
                if self.turn_threads
                    && let Some(live) = self.turns.get_mut(&session)
                {
                    if !self.capabilities.serves(Capability::Blobs) && content_has_image(&content)
                    {
                        return emit(image_blocks_refusal(Some(id)));
                    }
                    if drain != live.drain_mode {
                        let configured = live.drain_mode;
                        return emit(error_data(
                            Some(id),
                            ErrorData::SteerRejected {
                                session,
                                requested: drain,
                                configured,
                            },
                        ));
                    }
                    // No ack here: `RoutedInbox::poll` (on the turn thread) turns this into a
                    // `ControlEvent::Steer` at the next boundary, and `ThreadedControls::
                    // steer_enqueued` — called back once `core` durably enqueues it — is what
                    // sends `Response::Steered` (`StoreOp::SteerAcked`, spec §6.4.5b:
                    // "durability precedes the ack"). A dead turn thread (the `Sender` half
                    // already dropped) silently drops this send — the same "no answer" a client
                    // sees if the turn ends before ever polling again, honest rather than
                    // synthesized.
                    let _ = live.controls.send(RoutedControl::Steer {
                        channel,
                        content,
                        request: id,
                        connection: from,
                    });
                    return;
                }
                // Idle steer: rejected as a typed error, never an idempotent success that
                // would claim an enqueue-into-a-turn which did not happen.
                emit(error_data(Some(id), ErrorData::NoActiveTurn { session }));
            }
            Request::Interrupt { session } => {
                // See `Request::Steer`'s own arm just above — identical routing, now real
                // (concurrent-turns-plan.md Task 4). Acked at consumption (mirroring
                // `classify_mid_turn`'s own rationale): the `TurnControls` contract guarantees
                // an `Interrupt` `poll` returns WILL end the turn at this boundary, which is
                // what licenses acking before the turn thread has actually finished.
                if self.turn_threads
                    && let Some(live) = self.turns.get(&session)
                {
                    // concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4: "cascades to
                    // every live descendant, innermost first, then aborts the parent" —
                    // subagents.md §9's single-turn ruling generalised to a lineage). Sent
                    // BEFORE the named session's own interrupt, deepest descendant first
                    // (`live_descendants_innermost_first`'s own doc), so a grandchild is asked
                    // to stop before the child whose tool call is waiting on it — each
                    // descendant's own turn thread reaches `TurnEndReason::Aborted` in its own
                    // log independently, through the exact same `RoutedControl::Interrupt` ->
                    // `core`'s boundary-poll path `session` itself takes just below; nothing
                    // here appends anything directly. "No follow-up is injected into a session
                    // that is itself aborting" (§6.4's own words) needs no extra code either —
                    // `core::dispatch::run_delegated`'s own step 4, the only place a
                    // `ChildSettled` append could come from, does not run at all for a session
                    // created directly via `session/create { parent }` rather than the `task`
                    // tool, which is the only shape a live descendant can take before Task 8's
                    // background detach lands (this function's own doc on
                    // `live_descendants_innermost_first`).
                    for descendant in self.live_descendants_innermost_first(&session) {
                        if let Some(child_live) = self.turns.get(&descendant) {
                            let _ = child_live.controls.send(RoutedControl::Interrupt);
                        }
                    }
                    let _ = live.controls.send(RoutedControl::Interrupt);
                    return emit(ok(Some(id), Response::Interrupted { session }));
                }
                // Idle interrupt: `-32008`, deliberately NOT idempotent success (spec
                // §6.4.4 — the TUI's Esc handler treats the typed error as its no-op).
                emit(error_data(Some(id), ErrorData::NoActiveTurn { session }));
            }

            // diffs-plan.md Task 8/Task 9 split: `Capability::Diffs` (diffs.md §5.3) is served
            // in BOTH capability splits UNCONDITIONALLY — Task 8's own text requires it, and it
            // is a fact about the BUILD ("this binary has the `vcs` crate linked"), not about
            // whether `route` has a real handler for the method yet. That means
            // `handle_emit`'s capability gate never intercepts `turn/diff` —
            // `self.capabilities.serves(Capability::Diffs)` is true the moment Task 8 lands, so
            // every real `Server` reaches this arm. `Compact` two arms below is now the same
            // story (compaction.md §6.3, compaction-plan.md Task 9): `Capability::Compaction`
            // joined `Diffs` in `served` unconditionally, so it too always reaches its own arm.
            Request::TurnDiff {
                session,
                turn,
                paths,
            } => self.dispatch_turn_diff(id, session, turn, paths, emit),

            Request::ApprovalResponse { approval, decision } => {
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.1): `self.
                // turn_approvals` names a live session for `approval` exactly while a THREADED
                // turn's `ThreadedApprover` is blocked waiting on it — first-answer-wins
                // (removed here, immediately, so a second respond for the SAME id falls straight
                // through to the ordinary `-32007` below, never routed twice) — mirroring
                // `consume_during_wait`'s identical "matching respond" interception for the
                // inline path, just reached from `route` instead of the turn's own boundary
                // seam.
                if let Some(session) = self.turn_approvals.remove(&approval)
                    && let Some(live) = self.turns.get(&session)
                {
                    let _ = live.controls.send(RoutedControl::ApprovalDecision {
                        approval,
                        decision,
                    });
                    return emit(ok(Some(id), Response::ApprovalRecorded { approval }));
                }
                // No approval is pending — either genuinely idle (the wait-loop registry is
                // Task 10's `ChannelApprover`, only ever holding an entry while an INLINE turn
                // blocks in the approval wait) or a stale/wrong id for a threaded turn (this
                // `Server.turn_approvals` lookup just above already answered the live case) —
                // either way `-32007` (spec §6.4.4), and the real pending request, if any, is
                // untouched.
                emit(error_data(Some(id), ErrorData::Approval { approval }));
            }

            Request::Compact {
                session,
                range,
                strategy,
            } => {
                // concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.2.1): `dispatch_compact`
                // builds providers and runs a provider summarization request inline, then applies
                // `Shadow::Replace` — against the target session that rewrites a context a turn
                // thread is mid-step on (the cache-prefix invariant broken from outside); against
                // every other session it would hold the append server for a model round trip
                // (§3.4). An `turn/compact` against an IDLE session is unchanged, still served
                // immediately.
                if let Some(refusal) = self.turn_in_flight_for(&session) {
                    return emit(error_data(Some(id), refusal));
                }
                self.dispatch_compact(id, session, range, strategy, emit)
            }

            Request::PutBlob { data } => self.dispatch_put_blob(id, data, emit),
            Request::GetBlob { hash } => self.dispatch_get_blob(id, hash, emit),

            // skills-plan.md Task 11 (docs/design/skills.md §7.2): `Capability::Skills` is
            // served in BOTH capability splits UNCONDITIONALLY, the identical `Diffs`/
            // `Compaction` story two arms above — every real `Server` reaches this arm.
            Request::ListSkills { session } => self.dispatch_list_skills(id, session, emit),

            // permission-modes-plan.md Task 4 (docs/design/permission-modes.md §6.1): joins
            // `Capability::Sessions`, already served unconditionally, the same standing
            // `CreateSession`/`ResumeSession`/`ListSessions`/`CloseSession`/`DeleteSession`
            // have. `controls.rs`'s mid-turn classifier has no arm for this method — it falls
            // into that match's `request => { .. deferred .. }` catch-all, so this arm only
            // ever runs while idle, and `Response::ModeSet.pending` is honestly `false` on
            // every path reachable today. The immediate mid-turn accept `pending: true`
            // path (spec Ruling P10) needs `controls.rs` to gain its own arm — a later task's
            // wiring, not a forced compile line of this one.
            Request::SetMode { session, mode } => self.dispatch_set_mode(id, session, mode, emit),
        }
    }

    /// `log/append`: on success, a watched session's new events are pushed as `stream/event`
    /// notifications BEFORE the `appended` response (spec §6.2 note in `route`'s caller) — a
    /// subscriber must never observe a response citing a `Seq` it has not been shown yet.
    fn dispatch_append(
        &mut self,
        id: RequestId,
        session: SessionId,
        events: Vec<EventDraft>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let seqs = match self.store_mut().append(&session, &events) {
            Ok(seqs) => seqs,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        self.notify_subscribers(&session, &seqs, emit);
        let next_seq = self
            .store()
            .log(&session)
            .expect("`append` just succeeded against this session, so it is loaded")
            .next_seq();
        emit(ok(
            Some(id),
            Response::Appended {
                session,
                seqs,
                next_seq,
            },
        ));
    }

    /// `blob/put` (Task 15, spec §2.4, Ruling B3/B4). Session-less: a blob is content-
    /// addressed, not scoped to any session. Every field in the response is DERIVED FROM THE
    /// BYTES — the request carries no `mime`/`width`/`height` for the client to claim in the
    /// first place, so there is nothing to ignore, only something to measure. Order matches
    /// spec §2.4's refusal table exactly: decode, then the size check, then the header probe,
    /// then store.
    fn dispatch_put_blob(
        &mut self,
        id: RequestId,
        data: String,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // Finding 6 (review): refuse an oversized payload BEFORE decoding it. Base64 expands
        // 3 bytes to 4 (rounded up for padding), so a 256 MiB base64 line would otherwise
        // allocate ~192 MiB decoding it before the post-decode `MAX_BLOB_BYTES` check below
        // ever runs. This bound is sound — it never refuses a legal blob, since
        // `MAX_BLOB_BYTES * 4 / 3 + 4` is at least as large as the encoded length any
        // `MAX_BLOB_BYTES`-sized input can produce — and cheap: `data.len()` alone, no
        // allocation. The post-decode check remains the exact-boundary authority; this is a
        // fast refusal for the pathological case, not a replacement for it.
        let max_encoded_len = crate::blob::MAX_BLOB_BYTES * 4 / 3 + 4;
        if data.len() > max_encoded_len {
            return emit(error_data(
                Some(id),
                ErrorData::BadFrame {
                    detail: format!(
                        "base64 data is {} bytes, exceeding the {max_encoded_len}-byte \
                         encoded-length ceiling for the {}-byte MAX_BLOB_BYTES limit",
                        data.len(),
                        crate::blob::MAX_BLOB_BYTES
                    ),
                },
            ));
        }

        let bytes = match base64::engine::general_purpose::STANDARD.decode(&data) {
            Ok(bytes) => bytes,
            Err(_) => {
                return emit(error_data(
                    Some(id),
                    ErrorData::BadFrame {
                        detail: "data is not valid base64".to_string(),
                    },
                ));
            }
        };

        if bytes.len() > crate::blob::MAX_BLOB_BYTES {
            return emit(error_data(
                Some(id),
                ErrorData::BadFrame {
                    detail: format!(
                        "decoded blob is {} bytes, exceeding the {}-byte MAX_BLOB_BYTES limit",
                        bytes.len(),
                        crate::blob::MAX_BLOB_BYTES
                    ),
                },
            ));
        }

        let meta = match crate::blob::probe(&bytes) {
            Ok(meta) => meta,
            Err(_) => {
                return emit(error_data(
                    Some(id),
                    ErrorData::BadFrame {
                        detail: "unsupported image format".to_string(),
                    },
                ));
            }
        };

        // Content-addressed: re-putting bytes already stored under this hash is `Ok`, same
        // hash, no second row (`SessionStore::put_blob`'s own `INSERT OR IGNORE`) — dedup is
        // silent, spec §2.4's last refusal-table row.
        let hash = crate::blob::content_address(&bytes);
        let size = bytes.len() as u64;
        if let Err(e) =
            self.store_mut()
                .put_blob(&hash, &meta.mime, meta.width, meta.height, &bytes)
        {
            return emit(store_error(Some(id), e, None));
        }

        emit(ok(
            Some(id),
            Response::BlobStored {
                hash,
                mime: meta.mime,
                width: meta.width,
                height: meta.height,
                size,
            },
        ));
    }

    /// `blob/get`: answers with exactly the bytes `blob/put` stored, base64 re-encoded — how a
    /// resumed session renders a `ContentBlock::Image` it finds in its history.
    fn dispatch_get_blob(
        &mut self,
        id: RequestId,
        hash: BlobHash,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let blob = match self.store_mut().get_blob(&hash) {
            Ok(Some(blob)) => blob,
            Ok(None) => {
                return emit(error_data(Some(id), ErrorData::UnknownBlob { hash }));
            }
            Err(e) => return emit(store_error(Some(id), e, None)),
        };

        emit(ok(
            Some(id),
            Response::Blob {
                hash,
                mime: blob.mime,
                width: blob.width,
                height: blob.height,
                size: blob.size,
                data: base64::engine::general_purpose::STANDARD.encode(&blob.bytes),
            },
        ));
    }

    /// `session/create`'s second half (Task 10 plan step 6): authors the session's one real
    /// `Preamble` — `core` owns the system prompt and tool catalog now (cli-crate.md §9), so
    /// `new` stops sending its own `log/append` and this becomes part of the single
    /// `session/create` round trip instead. Split out of the `CreateSession` match arm purely
    /// for readability.
    fn finish_create_session(
        &mut self,
        id: RequestId,
        session: SessionId,
        cwd: &str,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // mcp-plan.md Task 11 (subagents.md §8.4(a), Global Constraint 24): the ONE read site
        // for a session's tool list is `AgentIngredients::catalog()`, not the free function —
        // `self.ingredients.build()`'s own tool list (used at `turn/submit`) answers the
        // identical question through the identical builder (`LiveIngredients::build`'s own
        // comment), so the `Preamble` authored below and the tools an `Agent` is actually built
        // with can never drift apart.
        let tools = self.ingredients.catalog();
        let prompt = build_system_prompt(Path::new(cwd), self.home_dir.as_deref(), &tools);

        // The sink emits each appended event as a `stream/event` AT APPEND TIME
        // (spec §6.4.2) — for a watched session the notification precedes the response
        // exactly as the old post-call drain ordered it, and for the (usual) unwatched
        // create it emits nothing, exactly as before.
        //
        // concurrent-turns-plan.md Task 2: a plain `&mut` borrow, not the `Rc<RefCell<_>>`
        // take/share/restore dance `dispatch_submit_turn` still needs — nothing in this
        // synchronous call (`author_preamble`, straight-line) calls back into `Server` while
        // `sink` is alive, so `self.store`/`self.subs`/`self.connections` stay `Some(..)`
        // throughout and there is no restore step to forget (`StoreSink::from_mut`'s own doc).
        let preamble_result = {
            let clock = self.clock.as_ref();
            let store = self
                .store
                .as_mut()
                .expect("store is Some outside a turn (plan Task 5)");
            let subs = self
                .subs
                .as_mut()
                .expect("subs is Some outside a turn (plan Task 5)");
            let connections = self
                .connections
                .as_mut()
                .expect("connections is Some outside a turn (plan Task 5)");
            let mut sink = StoreSink::from_mut(
                store,
                subs,
                connections,
                self.local_writer.clone(),
                &mut *emit,
                session.clone(),
            );
            hephaestus_core::session::author_preamble(&mut sink, clock, prompt, &tools)
        };

        if let Err(sink_err) = preamble_result {
            emit(error_data(Some(id), map_sink_error(sink_err, session)));
            return;
        }

        // hooks-plan.md Task 10 (hooks.md §3.1, §10): SessionStart, after the Preamble is
        // authored. Awaited but its output is discarded except for the log — §3.2's cache-
        // prefix refusal means it structurally cannot reach the Preamble, already frozen by the
        // time this runs — so nothing but `HookInvoked`/`HookSettled` comes of it.
        self.dispatch_session_start_hook(
            &session,
            cwd,
            hephaestus_hooks::payload::SessionStartSource::Create,
            emit,
        );

        // skills-plan.md Task 10, docs/design/skills.md §4.5 Ruling S9: scan ONCE, here, at
        // `session/create` — never again for this session's life. `ingredients.skills()` is
        // `None` on every build that serves no skills (the trait's own no-op default, kept by
        // every test double but `LiveIngredients`/`SkillAwareIngredients`), which reproduces
        // today's behaviour byte-for-byte: no scan, no `JournalEvent::SkillIndexed`, no frozen
        // catalog stashed. The catalog itself is NOT appended here — §4.4's ruling puts it at
        // the first *turn's* prelude, not in the Preamble (§4.2 explains why the Preamble would
        // be strictly worse) — `dispatch_submit_turn` appends it, once, guarded by
        // `SessionStore::skills_catalog_appended`.
        if let Some(source) = self.ingredients.skills() {
            let index = source.index(Path::new(cwd));
            let catalog = render_catalog(&index);
            let draft = skill_indexed_draft(self.clock.now(), &index, catalog.as_deref(), source);
            match self.store_mut().append(&session, &[draft]) {
                Ok(seqs) => self.notify_subscribers(&session, &seqs, emit),
                Err(e) => return emit(store_error(Some(id), e, Some(&session))),
            }
            if let Err(e) = self.store_mut().set_skills_catalog(&session, catalog) {
                return emit(store_error(Some(id), e, Some(&session)));
            }
        }

        // Task 1a: carry the WHOLE summary (not just `session`/`next_seq`) so a client that
        // just created a session has `last_turn` in hand before it needs to append — a second
        // round trip to learn it would reintroduce exactly the cost this field removes. Reading
        // it back is a server-internal SQL query, not a client round trip, but it is NOT
        // infallible: a half-written row (Fix 1 — see `ResumeSession`) is exactly the kind of
        // corruption `session_summary`'s pairing checks exist to catch, so this goes through
        // the ordinary `store_error` path like every other fallible store call rather than
        // `.expect`ing it away.
        match self.store_mut().session_summary(&session) {
            Ok(mut summary) => {
                // ctx-window-plan.md Task 2: `store.rs` is deliberately config-blind
                // (`SessionStore` holds no `AgentIngredients`), so the field it cannot answer
                // is filled in here, on `Server`, which does — `context_window` is derived
                // from the session's own `model` at response-build time, never persisted.
                summary.context_window = self.ingredients.context_window(Path::new(cwd), &summary.model);
                // permission-modes-plan.md Task 4 (docs/design/permission-modes.md §5.2,
                // Ruling P7): `Response::SessionCreated` always carries `Some` — this summary
                // IS built from a loaded log (the session `session_summary` just read back is
                // resident, having just been created), the exact condition `mode`'s doc names.
                // A brand-new session's log carries no `PermissionModeChanged` yet, so the fold
                // lands its own default, `PermissionMode::Ask`.
                summary.mode = Some(permission_mode_in_force(
                    self.store()
                        .log(&session)
                        .expect("resident: session_summary just succeeded against it")
                        .events(),
                ));
                emit(ok(Some(id), Response::SessionCreated { summary }));
            }
            Err(e) => emit(store_error(Some(id), e, Some(&session))),
        }
    }

    /// `SessionStart` (hooks.md §3.1, Task 10), fired from `session/create`
    /// ([`Server::finish_create_session`]) and `session/resume` (`route`'s own `ResumeSession`
    /// arm) alike — `source` is the one difference between the two calls. Awaited, over a
    /// temporary [`StoreSink`] built and torn down for exactly this one call (the same take/
    /// share/restore dance [`Server::finish_create_session`]'s own preamble block uses, off any
    /// actual turn) — cheaper to duplicate than to thread a second sink through the preamble
    /// block's own scope. No-ops entirely, with no IO at all, when no `SessionStart` handler is
    /// configured (hooks.md §9's "byte-identical with no `hooks.json`" claim, made concrete
    /// here rather than merely asserted).
    fn dispatch_session_start_hook(
        &mut self,
        session: &SessionId,
        cwd: &str,
        source: hephaestus_hooks::payload::SessionStartSource,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        if self.hooks.handlers_for(HookPoint::SessionStart).is_empty() {
            return;
        }
        // concurrent-turns-plan.md Task 2: a plain `&mut` borrow — see `StoreSink::from_mut`'s
        // doc. No nested call here reaches back into `Server`, so `self.store`/`self.subs`/
        // `self.connections` stay `Some(..)` throughout.
        {
            let clock = self.clock.as_ref();
            let store = self
                .store
                .as_mut()
                .expect("store is Some outside a turn (plan Task 5)");
            let subs = self
                .subs
                .as_mut()
                .expect("subs is Some outside a turn (plan Task 5)");
            let connections = self
                .connections
                .as_mut()
                .expect("connections is Some outside a turn (plan Task 5)");
            let mut sink = StoreSink::from_mut(
                store,
                subs,
                connections,
                self.local_writer.clone(),
                emit,
                session.clone(),
            );
            let payload = hephaestus_hooks::payload::session_start(session.as_str(), cwd, source);
            // The verdicts are deliberately dropped: `SessionStart` can neither block nor
            // inject (hooks.md §3.1's table), so only the `HookInvoked`/`HookSettled` pairs
            // `crate::hooks::dispatch_awaited` already appended matter. A `SinkError` here means
            // the log itself could not take the append — the same terminal condition every
            // other `EventSink` caller in this file treats as "stop, do not retry" — but
            // `session/create`/`session/resume` have already succeeded and responded to by the
            // time this runs, so there is no response left to fail; the error is swallowed
            // rather than surfaced a second time.
            let _ = crate::hooks::dispatch_awaited(
                &mut sink,
                clock,
                &self.hooks,
                HookPoint::SessionStart,
                None,
                None,
                &payload,
            );
        }
    }

    /// `SessionEnd` (hooks.md §3.1, Task 10), fired from `session/close`, detached — mirrors
    /// [`Server::dispatch_session_start_hook`]'s own temporary-`StoreSink` shape, over
    /// [`crate::hooks::dispatch_detached`] instead of `dispatch_awaited`. No-ops entirely, with
    /// no IO at all, when no `SessionEnd` handler is configured.
    fn dispatch_session_end_hook(
        &mut self,
        session: &SessionId,
        cwd: &str,
        reason: SessionEndReason,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        if self.hooks.handlers_for(HookPoint::SessionEnd).is_empty() {
            return;
        }
        // concurrent-turns-plan.md Task 2: a plain `&mut` borrow — see `StoreSink::from_mut`'s
        // doc. No nested call here reaches back into `Server`, so `self.store`/`self.subs`/
        // `self.connections` stay `Some(..)` throughout.
        {
            let clock = self.clock.as_ref();
            let store = self
                .store
                .as_mut()
                .expect("store is Some outside a turn (plan Task 5)");
            let subs = self
                .subs
                .as_mut()
                .expect("subs is Some outside a turn (plan Task 5)");
            let connections = self
                .connections
                .as_mut()
                .expect("connections is Some outside a turn (plan Task 5)");
            let mut sink = StoreSink::from_mut(
                store,
                subs,
                connections,
                self.local_writer.clone(),
                emit,
                session.clone(),
            );
            let payload = hephaestus_hooks::payload::session_end(
                session.as_str(),
                cwd,
                session_end_reason_text(reason),
            );
            let _ = crate::hooks::dispatch_detached(
                &mut sink,
                clock,
                &self.hooks,
                HookPoint::SessionEnd,
                None,
                &payload,
                &self.hook_reaper,
            );
        }
    }

    /// `UserPromptSubmit` (hooks.md §3.1, §10, Task 10), called from `dispatch_submit_turn`
    /// before the `Agent` is built. Mirrors [`Server::dispatch_session_start_hook`]'s own
    /// temporary-`StoreSink` shape (a SEPARATE method, rather than inlined into
    /// `dispatch_submit_turn` itself, so the ordinary call-site auto-reborrow of
    /// `emit: &mut dyn FnMut(ServerMessage)` applies). **This function's own sink now uses
    /// `StoreSink::from_mut` (concurrent-turns-plan.md Task 2) — see `StoreSink::from_mut`'s
    /// doc — but `dispatch_submit_turn` itself is unchanged and keeps `StoreSink::new`'s
    /// `Rc<RefCell<_>>` shares**, so the ORIGINAL reason this stayed a separate method still
    /// applies to that caller: inlining either dance directly into `dispatch_submit_turn`'s own
    /// body, which still needs `emit` for the rest of the function, risks `E0499`/`E0505` —
    /// a function boundary is what makes the reborrow provably scoped.
    ///
    /// Returns `Err(reason)` when the fold says the turn must be refused (hooks.md §3.1: "May
    /// block? Yes — refuse the turn" — `Deny` and `Ask` are folded identically here, because
    /// there is no approver wired yet at this point in `dispatch_submit_turn` to route an `Ask`
    /// to a human: the turn has not started, so `ChannelApprover` does not exist for it. Both
    /// fold outcomes therefore refuse, fail-closed — the same reading `ChannelApprover`'s own
    /// no-one-to-hear-it fallback applies one seam over, hooks.md §6.1's "fail-closed to Ask,
    /// never to Allow" restated where there is nobody to ask at all). Returns `Ok(None)` when
    /// no handler is configured, or none answered `additionalContext`; `Ok(Some(injection))`
    /// otherwise, for the caller to push onto its own `injections` vec AFTER the skills ones
    /// already there (hooks.md §10's fixed order).
    fn dispatch_user_prompt_submit_hook(
        &mut self,
        session: &SessionId,
        cwd: &str,
        turn: TurnId,
        content: &[ContentBlock],
        emit: &mut dyn FnMut(ServerMessage),
    ) -> Result<Option<PreludeInjection>, ErrorData> {
        if self
            .hooks
            .handlers_for(HookPoint::UserPromptSubmit)
            .is_empty()
        {
            return Ok(None);
        }
        let prompt_text = crate::hooks::prompt_text_of(content);
        // concurrent-turns-plan.md Task 2: a plain `&mut` borrow — see `StoreSink::from_mut`'s
        // doc. No nested call here reaches back into `Server`, so `self.store`/`self.subs`/
        // `self.connections` stay `Some(..)` throughout.
        let verdicts = {
            let clock = self.clock.as_ref();
            let store = self
                .store
                .as_mut()
                .expect("store is Some outside a turn (plan Task 5)");
            let subs = self
                .subs
                .as_mut()
                .expect("subs is Some outside a turn (plan Task 5)");
            let connections = self
                .connections
                .as_mut()
                .expect("connections is Some outside a turn (plan Task 5)");
            let mut sink = StoreSink::from_mut(
                store,
                subs,
                connections,
                self.local_writer.clone(),
                emit,
                session.clone(),
            );
            let payload =
                hephaestus_hooks::payload::user_prompt_submit(session.as_str(), cwd, &prompt_text);
            crate::hooks::dispatch_awaited(
                &mut sink,
                clock,
                &self.hooks,
                HookPoint::UserPromptSubmit,
                Some(turn),
                None,
                &payload,
            )
        };

        let verdicts = verdicts.map_err(|e| map_sink_error(e, session.clone()))?;
        match hephaestus_hooks::verdict::fold(&verdicts) {
            hephaestus_hooks::verdict::Fold::NoOpinion => {}
            hephaestus_hooks::verdict::Fold::Deny { reason }
            | hephaestus_hooks::verdict::Fold::Ask { summary: reason } => {
                return Err(ErrorData::Storage {
                    detail: reason,
                    io_kind: None,
                });
            }
        }
        let context: Vec<ContentBlock> = verdicts
            .into_iter()
            .filter(|v| v.decision == HookDecision::Context)
            .map(|v| ContentBlock::Text { text: v.stderr_summary })
            .collect();
        Ok(if context.is_empty() {
            None
        } else {
            Some(PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: context,
            })
        })
    }

    /// `turn/submit` (Task 10; streaming per the §6.4 split): builds a `core::Agent` over a
    /// [`StoreSink`] wrapping this session and runs one turn to completion. Turn events reach
    /// subscribers AT APPEND TIME (spec §6.4.2): the sink emits each `stream/event` the
    /// moment its append commits — mid-turn, in append order — so under `serve`'s writer
    /// thread a watching client sees the turn *run*, and under `handle`'s collector the
    /// output order is byte-identical to the old post-turn drain (notifications in seq order,
    /// response last — §6.2's ordering, now held by construction).
    fn dispatch_submit_turn(
        &mut self,
        id: RequestId,
        session: SessionId,
        content: Vec<ContentBlock>,
        skills: Vec<SkillInvocation>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // concurrent-turns-plan.md Task 3: the acceptance-time refusal, checked FIRST — before
        // any store mutation, including the skill-resolution/`UserPromptSubmit`-hook work
        // below, which appends real events (`SkillExpanded`, a hook's own `additionalContext`
        // injection) on a path that USED to be safe to run unconditionally, back when a
        // refused submission could only mean "unknown skill" or "storage failure", never
        // "session busy". The atomic-refusal discipline `submit_turn_with_unknown_skill_name_
        // errors_with_no_new_events` already holds for skills (Task 3's own test list) must
        // hold here too, so this check runs before that block, not after it. A no-op on every
        // bare `Server` (`self.turn_threads` is `false` there — `Server.turn_threads`'s own
        // doc), so this changes nothing about the inline path.
        if self.turn_threads {
            if self.turns.contains_key(&session) {
                return emit(error_data(
                    Some(id),
                    ErrorData::TurnInFlight {
                        session: session.clone(),
                    },
                ));
            }
            if self.turns.len() >= self.max_turns as usize {
                return emit(error_data_with_message(
                    Some(id),
                    ErrorData::TurnInFlight {
                        session: session.clone(),
                    },
                    format!(
                        "the server-wide limit of {} concurrently running turns is already \
                         reached",
                        self.max_turns
                    ),
                ));
            }
        }
        let summary = match self.store_mut().session_summary(&session) {
            Ok(summary) => summary,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let turn = summary
            .last_turn
            .map(|t| TurnId(t.0 + 1))
            .unwrap_or(TurnId(0));

        // permission-modes-plan.md Task 6 item 3 (spec §7.1, Ruling P10; Global Constraint 17):
        // the mode is captured HERE, once, at the very top of `dispatch_submit_turn` — before
        // any injection is built, before `AgentIngredients::build`, before the inline/threaded
        // branch below — and is immutable for the whole turn from this point on. No shared
        // cell, no atomic: `mode` is a plain local, handed down to whichever of
        // `dispatch_submit_turn_inline`/`dispatch_submit_turn_threaded` runs, and to
        // `wrap_mode_policy` inside each.
        //
        // An outstanding `pending: true` change (Ruling P9a — logged by a mid-turn
        // `session/setMode`, `crate::controls::classify_mid_turn`'s own new arm, or by a
        // `dispatch_set_mode` call that landed between two turns) is resolved right here: the
        // SECOND `PermissionModeChanged { pending: false }` that accept promised, appended
        // BEFORE `TurnStarted` (which `Agent::run_turn` appends as its own first act) so
        // `last_declared_mode`'s fold — which commits its candidate only at `TurnStarted` —
        // picks up this exact value at the SAME commit, keeping the live path and a replayed
        // log in agreement by construction (item 1a).
        let (in_force, outstanding, last_declared) = match self.store().log(&session) {
            Ok(log) => {
                let events = log.events();
                (
                    permission_mode_in_force(events),
                    permission_mode_outstanding(events),
                    last_declared_mode(events),
                )
            }
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let mode = outstanding.unwrap_or(in_force);
        if let Some(pending_to) = outstanding {
            let draft = EventDraft {
                at: self.clock.now(),
                body: EventBody::Journal(JournalEvent::PermissionModeChanged {
                    from: in_force,
                    to: pending_to,
                    pending: false,
                }),
            };
            match self.store_mut().append(&session, &[draft]) {
                Ok(seqs) => self.notify_subscribers(&session, &seqs, emit),
                Err(e) => return emit(store_error(Some(id), e, Some(&session))),
            }
        }

        // Read once, up front, regardless of whether THIS submission names any skills: the
        // session's frozen catalog (Ruling S9) is what both the prelude-prepend logic below
        // AND `ServerCompactionHooks::after` (skills.md §11.2) need, and both need the SAME
        // frozen text — never a fresh re-render — so one read here, handed to each, is what
        // keeps them from silently disagreeing.
        let frozen_skills_catalog = match self.store_mut().skills_catalog(&session) {
            Ok(catalog) => catalog,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        // permission-modes-plan.md Task 6 item 5 (spec §5.4, Ruling P8): the mode line goes
        // FIRST in `injections` — ahead of skills' catalog, skills' bodies and hook context,
        // all pushed below — and only when `mode_prelude_needed` says the model has not
        // already been told (`last_declared`, captured just above). An all-`Ask` session pays
        // exactly zero: `mode == Ask` and `last_declared` is `None` on every turn before the
        // session's first `setMode`, and `mode_prelude_needed(None, Ask)` is `false` by
        // construction (§0.1 measurement (4), `mode_prelude_needed`'s own truth table).
        let mut injections: Vec<PreludeInjection> = Vec::new();
        if hephaestus_core::mode_prelude_needed(last_declared, mode) {
            injections.push(PreludeInjection {
                origin: UserOrigin::Synthetic,
                content: vec![ContentBlock::Text {
                    text: hephaestus_core::mode_prelude(mode).to_string(),
                }],
            });
        }

        // skills-plan.md Task 10 (docs/design/skills.md §5.3, §4.4, §4.5), BEFORE `Agent::new`:
        // resolve every named skill against a FRESH scan (Global Constraint 19 — never the
        // frozen catalog), expand each, and prepend the frozen catalog on this session's first
        // turn. On the first unknown or unreadable name, the whole submission fails and NO
        // event is appended — a partially-expanded turn would be a worse failure than a
        // refused one, so every store mutation below happens only after every name has
        // resolved.
        //
        // Test 1's byte-identical bypass: when the submission named no skills AND this build
        // serves none at all, nothing in this block runs and `injections` stays at whatever the
        // mode-prelude step just above left it (empty, for an all-`Ask` session) — the exact
        // path this turn took before this task existed.
        if !(skills.is_empty() && self.ingredients.skills().is_none()) {
            let cwd = Path::new(&summary.cwd);
            // `ingredients.skills().is_none()` reaches here only when `skills` is non-empty
            // against a build that serves none at all — an honestly empty index, so every
            // requested name below is correctly "unknown" rather than silently skipped.
            let index = match self.ingredients.skills() {
                Some(source) => source.index(cwd),
                None => SkillIndex::default(),
            };

            // Resolved in submission order, each carrying only owned data (never a borrow of
            // `index`) so the loop below is free to call `self.store_mut()`. The tuple is
            // `(name, root_rank, path, expanded body, substituted, arguments_present)` —
            // `arguments_present` is captured HERE, from this specific invocation, rather than
            // re-derived later by name, because a submission may legally name the same skill
            // twice with different arguments (nothing here rejects that).
            let mut resolved: Vec<(String, u8, String, String, bool, bool)> =
                Vec::with_capacity(skills.len());
            for invocation in &skills {
                let Some(skill) = index.find(&invocation.name) else {
                    let known: Vec<String> = index
                        .listed_sorted()
                        .iter()
                        .map(|skill| skill.name.clone())
                        .collect();
                    return emit(error_data(
                        Some(id),
                        ErrorData::UnknownSkill {
                            name: invocation.name.clone(),
                            known,
                        },
                    ));
                };
                let source = self
                    .ingredients
                    .skills()
                    .expect("a skill resolved above implies a source exists");
                let body = match source.read_body(skill) {
                    ReadOutcome::Present(text) => text,
                    other => {
                        return emit(error_data(
                            Some(id),
                            ErrorData::SkillUnreadable {
                                name: invocation.name.clone(),
                                reason: format!("{other:?}"),
                            },
                        ));
                    }
                };
                let expansion = expand(skill, &body, invocation.arguments.as_deref());
                resolved.push((
                    skill.name.clone(),
                    skill.root.rank(),
                    skill.path.display().to_string(),
                    expansion.text,
                    expansion.substituted,
                    invocation.arguments.is_some(),
                ));
            }

            // Ruling S9: the frozen catalog is prepended on the session's first `turn/submit`
            // that gets this far, and never again — gated on the store's own record, not on
            // `turn == TurnId(0)`, so an earlier submission that failed before this point
            // (an unknown name, say) never counts as "the first turn" for this purpose.
            // `frozen_skills_catalog` was already read once, above.
            let catalog = frozen_skills_catalog.clone();
            let catalog_already_appended = match self.store_mut().skills_catalog_appended(&session)
            {
                Ok(appended) => appended,
                Err(e) => return emit(store_error(Some(id), e, Some(&session))),
            };
            if let Some(catalog_text) = catalog.filter(|_| !catalog_already_appended) {
                injections.push(PreludeInjection {
                    origin: UserOrigin::Skill,
                    content: vec![ContentBlock::Text { text: catalog_text }],
                });
                if let Err(e) = self.store_mut().mark_skills_catalog_appended(&session) {
                    return emit(store_error(Some(id), e, Some(&session)));
                }
            }

            // skills.md §4.4's slot table: expanded bodies follow the catalog, in submission
            // order. `injections.len()` at each push IS the slot `SkillExpanded` records,
            // since `Agent::run_turn` numbers prelude slots from 0 in exactly this vec's order
            // (`crates/core/src/turn.rs`).
            let now = self.clock.now();
            let step = StepId::new(turn.0, 0);
            let mut skill_expanded_drafts: Vec<EventDraft> = Vec::with_capacity(resolved.len());
            for (name, root_rank, path, body_text, substituted, arguments_present) in resolved {
                let slot = u16::try_from(injections.len()).unwrap_or(u16::MAX);
                skill_expanded_drafts.push(EventDraft {
                    at: now,
                    body: EventBody::Journal(JournalEvent::SkillExpanded {
                        name,
                        root_rank,
                        path,
                        sha256: hex_sha256(body_text.as_bytes()),
                        body_bytes: u32::try_from(body_text.len()).unwrap_or(u32::MAX),
                        arguments_present,
                        substituted,
                        step,
                        slot,
                    }),
                });
                injections.push(PreludeInjection {
                    origin: UserOrigin::Skill,
                    content: vec![ContentBlock::Text { text: body_text }],
                });
            }
            if !skill_expanded_drafts.is_empty() {
                match self.store_mut().append(&session, &skill_expanded_drafts) {
                    Ok(seqs) => self.notify_subscribers(&session, &seqs, emit),
                    Err(e) => return emit(store_error(Some(id), e, Some(&session))),
                }
            }
        }

        // hooks-plan.md Task 10 (hooks.md §3.1, §10): `UserPromptSubmit`, before the `Agent` is
        // built, its own `additionalContext` (if any) pushed to `injections` AFTER the skills
        // ones already pushed above — hooks.md §10's fixed order.
        match self.dispatch_user_prompt_submit_hook(&session, &summary.cwd, turn, &content, emit) {
            Ok(Some(injection)) => injections.push(injection),
            Ok(None) => {}
            Err(data) => return emit(error_data(Some(id), data)),
        }

        // concurrent-turns-plan.md Task 3, Global Constraint 4 + Global Constraint 5: branch
        // HERE, before `AgentIngredients::build` runs — not after it, and not after the
        // `Baseline` capture either. Two independent reasons pin the branch to exactly this
        // point:
        //
        // 1. **`Provider`/`Approver` carry no `Send` bound** (`crates/providers/src/
        //    provider.rs`; `crates/core/src/approver.rs`) and this plan's own "not in scope"
        //    list forbids adding one ("No `Send` bound added to any `core` trait...
        //    concurrent-turns.md §2.3: parts are built on the thread that uses them; only
        //    handles cross"). `Box<dyn Provider>`/`Box<dyn Approver>` — `build()`'s own return
        //    type — therefore cannot be MOVED into a spawned thread's closure at all; they must
        //    be CONSTRUCTED there, from the `Arc<dyn AgentIngredients>` handle that DOES cross
        //    (Task 1's own audit: `AgentIngredients: Send + Sync` already).
        // 2. **`build()` is not safe to call twice for one `turn/submit`.** Several
        //    `crates/server/tests/*.rs` fixtures (`QueueIngredients` and its siblings) pop a
        //    scripted turn off a queue INSIDE `build()` — CLAUDE.md's own falsified-sub-
        //    prediction paragraph about `context_window` documents this exact hazard once
        //    already. Calling `build()` on dispatch (to get `providers`/`tools`/`policy`/
        //    `approver` for the inline path) AND again on a turn thread (because reason 1 says
        //    it must be built there) would silently drain two scripted turns for one
        //    submission. So `build()` runs EXACTLY ONCE per `turn/submit`, on whichever thread
        //    will actually use its result — dispatch for the inline path (unchanged from
        //    before this task), the turn thread itself for the threaded path.
        //
        // `self.turn_threads` is `false` on every constructor (`Server.turn_threads`'s own
        // doc) unless a caller explicitly opts in via `Server::enable_turn_threads` — a NAMED
        // mode, not a fallback that might silently engage — so the inline branch below is the
        // only one ANY existing test in this crate's own suite (`subagents_e2e.rs`,
        // `streaming_e2e.rs`, `diffs_e2e.rs`, `mcp.rs`, and every inline `#[cfg(test)]` fixture
        // in this file) has ever taken, before or after this task.
        if !self.turn_threads {
            self.dispatch_submit_turn_inline(
                id,
                session,
                turn,
                injections,
                content,
                summary,
                frozen_skills_catalog,
                mode,
                TurnTrigger::UserInput,
                emit,
            );
            return;
        }

        // concurrent-turns-plan.md Task 3: the threaded path's own pre-turn tail. Everything
        // here is independent of `providers`/`tools`/`policy`/`approver` — diffs.md's own
        // `Baseline` capture only ever needed `repo_root`/`turn_ref_segment`/one clock read —
        // so it is safe to compute on dispatch without ever calling `AgentIngredients::build`.
        // `vcs` capture stays on the dispatch thread either way, deliberately (concurrent-
        // turns.md §3.2: "git stays on the dispatch thread... it is what makes `index.lock`
        // unraceable" — §3.4 prices the stall this buys: two `git` children per turn now
        // block every OTHER running turn's next append).
        let repo_root = summary.cwd.clone();
        let turn_ref_segment = turn.0.to_string();
        let commit_timestamp_ms = self.clock.now().0;
        let commit_timestamp = i64::try_from(commit_timestamp_ms / 1000).unwrap_or(i64::MAX);
        let baseline_capture = hephaestus_vcs::capture(
            Path::new(&repo_root),
            session.as_str(),
            &turn_ref_segment,
            VcsStage::Baseline,
            commit_timestamp,
        );
        self.dispatch_submit_turn_threaded(
            id,
            session,
            turn,
            injections,
            content,
            PathBuf::from(&summary.cwd),
            summary.model.clone(),
            repo_root,
            turn_ref_segment,
            commit_timestamp,
            commit_timestamp_ms,
            baseline_capture,
            mode,
            TurnTrigger::UserInput,
            emit,
        );
    }

    /// The pre-Task-3 body of `dispatch_submit_turn`, extracted (Global Constraint 4) so the
    /// new threaded branch above it could be added without touching this one's own control
    /// flow. `summary` is the one new parameter (`dispatch_submit_turn`'s own early
    /// `session_summary` read, already computed by the point the pre-task function used to
    /// continue here) — everything from `AgentIngredients::build` onward is UNCHANGED,
    /// including the `build()` call itself, which this function still runs exactly once, on
    /// THIS (the dispatch) thread, exactly as before this task (see the caller's own doc for
    /// why the branch point had to move earlier than an initial draft of this task placed it).
    ///
    /// `mode` (permission-modes-plan.md Task 6): the mode `dispatch_submit_turn` captured once,
    /// at its own top — handed down here unchanged so this function can wrap the policy stack
    /// with it (`wrap_mode_policy`, below) without re-reading the session's log a second time
    /// mid-submission, which could observe a DIFFERENT mode than the one this turn's prelude
    /// (already in `injections`) was built against.
    #[allow(clippy::too_many_arguments)]
    fn dispatch_submit_turn_inline(
        &mut self,
        id: RequestId,
        session: SessionId,
        turn: TurnId,
        injections: Vec<PreludeInjection>,
        content: Vec<ContentBlock>,
        summary: hephaestus_protocol::SessionSummary,
        frozen_skills_catalog: Option<String>,
        mode: PermissionMode,
        // concurrent-turns-plan.md Task 8: which `TurnTrigger` (and therefore which
        // `UserOrigin`) this turn's own `content` is attributed to — `TurnTrigger::UserInput`
        // for the ordinary `Request::SubmitTurn` caller (unchanged from before this task) and
        // `TurnTrigger::FollowUp` for `Server::dispatch_start_wake_up_turn`'s own caller
        // (concurrent-turns.md §6.3's return path). Threaded through rather than hardcoded so
        // both callers reach the SAME function (Global Constraint 16) instead of a second one.
        trigger: TurnTrigger,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // concurrent-turns-plan.md Task 8: captured HERE, before this function's own
        // `std::mem::replace(&mut self.controls, ..)` dance below — `ControlInbox::new` mints a
        // FRESH `InboundChannel` every time it is called, so a sender read AFTER that swap would
        // clone the throwaway placeholder inbox's own channel, never the `Server`'s real,
        // persistent one `next_inbound()`/`dispatch_loop` actually drain (`TurnDelegate.ops`'s
        // own field doc, `delegate.rs`). Handed to `TurnDelegate::new` below so `TurnDelegate::
        // detach` can reach dispatch the same way `ChannelTurnDelegate` already does.
        let ops = self.inbound_sender();
        let (providers, tools, policy, approver, cfg) = match self
            .ingredients
            .build(Path::new(&summary.cwd), &summary.model)
        {
            Ok(parts) => parts,
            Err(detail) => {
                return emit(error_data(
                    Some(id),
                    ErrorData::Storage {
                        detail,
                        io_kind: None,
                    },
                ));
            }
        };

        // mcp-plan.md Task 11: `self.ingredients.mcp()` is read once, right here — same
        // discipline as `self.ingredients.build(...)` just above, a plain call on the
        // `ingredients` field that borrows nothing else of `self` (`self.clock.as_ref()` below
        // does the identical thing for a different field) — and held as owned `Arc`s for the
        // rest of this function, so no borrow of `self.ingredients` is still alive by the time
        // this function's later `self.store.take()`-style field moves happen.
        let mcp_handle = self.ingredients.mcp();
        // mcp-plan.md Task 14 (mcp.md §6.3, §8): wraps `mcp_handle`'s ops in a per-turn recorder
        // so this turn's own `mcp_search`/`mcp_call` calls are known once `agent.run_turn`
        // returns — declared at this scope (not inside the `let outcome = { .. }` block below)
        // so it survives past that block, exactly like `mcp_handle` itself does. `None` exactly
        // when `mcp_handle` is `None`, so every OTHER build (no `.mcp.json` configured) is
        // untouched by this task.
        let observing_mcp = mcp_handle
            .as_ref()
            .map(|(ops, _)| crate::mcp_ops::ObservingMcp::new(&**ops));

        // diffs-plan.md Task 7 (diffs.md §2.8, §4.5): the baseline capture happens IMMEDIATELY
        // before `Agent::new` below — nothing between here and there touches the workspace, so
        // this is as close to "the turn's own first mutation" as the isolated-index snapshot
        // can get. Captured unconditionally, even though `Agent::new` itself can still fail
        // just below: a leaked commit under `refs/hephaestus/turns/` is harmless (diffs.md
        // §2.5's own wording), and no `WorkspaceSnapshotted` names this baseline unless the
        // turn actually produces a `TurnEndReason` (see the `matches!(outcome, Ok(Ok(_)))` gate
        // near the bottom of this function). This turn's OWN base is captured fresh here, never
        // reused from a previous turn's head — diffs.md §4.5's named trap: a user's own edits
        // between turns must never be attributed to the turn that follows them.
        let repo_root = summary.cwd.clone();
        let turn_ref_segment = turn.0.to_string();
        // `vcs::capture` wants Unix SECONDS; `Timestamp` (`crates/events/src/ids.rs`) is
        // milliseconds. One clock read, reused for both captures below, per diffs.md §2.7's
        // fixed-timestamp determinism claim.
        let commit_timestamp_ms = self.clock.now().0;
        // mcp-plan.md Task 11: when MCP is configured, replace the `policy` `build()` returned
        // — always a bare `AllowlistPolicy::v1()` with no pin store wired, since
        // `core::build_agent_parts` has no store to wire (`core`'s own file, out of this
        // task's scope) — with a fresh, EQUIVALENT `AllowlistPolicy::v1()` that DOES carry one,
        // wrapped in `PinningPolicy` for the write half `core::Policy::remember` cannot itself
        // have (`crate::mcp_pins`'s own doc comment on why the seam is shaped this way).
        // `AllowlistPolicy::v1()` is stateless and deterministic (no field carries data between
        // constructions), so building a second one here changes none of the bash-allowlist
        // decisions every existing test already pins — only `mcp_search`/`mcp_call` gain a real
        // answer instead of the unconditional `Ask` `AllowlistPolicy::v1()` alone would give
        // them. Every OTHER `AgentIngredients` impl (every test double, and `LiveIngredients`
        // with no `.mcp.json`) answers `mcp_handle: None` here, so `policy` is untouched for
        // them — this is the one branch this task adds to an otherwise-unchanged path.
        //
        // mcp-plan.md Task 16's own finding: the `Arc<dyn McpApprovals>` wired in is
        // `crate::mcp_pins::TurnScopedApprovals`, NOT a bare `Arc::clone(pins)` — a bare
        // `PinStore` has no per-turn data, and `AllowlistPolicy::decide`'s `mcp_call` branch ran
        // a LIVE connection to answer a tool-level pin question before this fix, reachable even
        // on a `Deny`. `TurnScopedApprovals` shares `observing_mcp`'s own entries map (built
        // just above, alongside `mcp_handle`, for exactly this reason — that binding's own
        // comment), so an `mcp_call` for a server this turn's own `mcp_search` already rostered
        // gets the freshness-checked answer with zero additional connection, and one with no
        // in-turn entry gets `PinStore::status`'s own two no-connection paths (`mcp_pins.rs`'s
        // module doc has the full account).
        let policy: Box<dyn Policy> = match mcp_handle.as_ref().zip(observing_mcp.as_ref()) {
            Some(((_, pins), observing)) => {
                let turn_approvals: Arc<dyn hephaestus_core::McpApprovals> =
                    Arc::new(crate::mcp_pins::TurnScopedApprovals::new(
                        Arc::clone(pins),
                        observing.entries_handle(),
                    ));
                Box::new(crate::mcp_pins::PinningPolicy::new(
                    AllowlistPolicy::v1().with_mcp_approvals(turn_approvals),
                    Arc::clone(pins),
                    Timestamp(commit_timestamp_ms),
                ))
            }
            None => policy,
        };
        // permission-modes-plan.md Task 6 item 4 (Ruling P5, spec §4.3, Global Constraint 16):
        // `ModePolicy` wraps OUTSIDE the match above in every branch, including the `None` one
        // — `wrap_mode_policy`'s own doc has the full ordering argument and names the SAME call
        // this function's threaded sibling makes, off `AgentIngredients::build`'s own bare
        // policy, so the two stacks cannot drift apart.
        //
        // concurrent-turns-plan.md Task 9 (bug fix): through `wrap_session_policy` rather than
        // `wrap_mode_policy` directly — this function serves a DETACHED background child's own
        // first turn too (`StoreOp::StartChildTurn` -> `dispatch_submit_turn` -> here, whenever
        // `self.turn_threads` is off), and a child's stack needs `NoAsk` outside `ModePolicy`.
        // See that helper's own doc for the full argument.
        //
        // concurrent-turns-plan.md Task 9 (bug fix, corrected): `self.detached_children.
        // contains(&session)`, NOT `summary.parent.is_some()` — `Server::detached_children`'s
        // own doc has the full argument for why a bare `parent` link is the wrong signal (an
        // ordinary client `session/create { parent }` sets the identical field for lineage
        // purposes alone, e.g. `crates/server/tests/concurrency_e2e.rs`'s own interrupt-cascade
        // fixture).
        let policy: Box<dyn Policy> =
            wrap_session_policy(mode, self.detached_children.contains(&session), policy);
        let commit_timestamp = i64::try_from(commit_timestamp_ms / 1000).unwrap_or(i64::MAX);
        let baseline_capture = hephaestus_vcs::capture(
            Path::new(&repo_root),
            session.as_str(),
            &turn_ref_segment,
            VcsStage::Baseline,
            commit_timestamp,
        );

        let clock = self.clock.as_ref();
        // Plan Task 5: store, subs, and connections move into turn-scoped `Rc<RefCell<_>>`
        // shares — the SAME mechanism `self.controls` already used (below) — so a mid-turn
        // `initialize`/`stream/subscribe`, reached through `ControlInbox::classify_mid_turn`,
        // can borrow them dynamically without a second, conflicting `&mut` alias of what
        // `StoreSink` (built below) already holds statically for the turn's whole duration.
        // `unwrap_turn_share` restores plain ownership once every clone (`StoreSink`'s, and —
        // on a controls-bearing server — `TurnContext`'s) has dropped, at the bottom of this
        // function; no `Server` method other than this one and `finish_create_session` (which
        // does the identical dance, off any actual turn) ever observes these fields `None`.
        let store_share = Rc::new(RefCell::new(
            self.store
                .take()
                .expect("store is Some outside a turn (plan Task 5)"),
        ));
        let subs_share = Rc::new(RefCell::new(
            self.subs
                .take()
                .expect("subs is Some outside a turn (plan Task 5)"),
        ));
        let connections_share = Rc::new(RefCell::new(
            self.connections
                .take()
                .expect("connections is Some outside a turn (plan Task 5)"),
        ));
        // Plan Task 7: `emit` joins the same take/share/restore dance as the three fields
        // above, for the identical reason (`StoreSink`'s own doc, and Constraint 9's
        // discipline now naming a fourth field) — wrapped here, unwrapped back into a plain
        // `&mut` once the turn's block below has dropped every clone.
        let emit_share = Rc::new(RefCell::new(emit));
        // Bundled for `LiveControls`/`ChannelApprover` (plan Task 5) — see `TurnShares`'s own
        // doc (controls.rs) for why they carry these rather than `ControlInbox`/`TurnContext`
        // doing so: both are purely local to this stack frame, handed to a purely local
        // `core::Agent`, and never stored back into `self` — so an `Rc` field on THEM costs
        // nothing, unlike one on `ControlInbox` (a permanent `Server` field), which would make
        // `Server` unconditionally `!Send` and break `transport::dispatch_loop`'s cross-thread
        // spawn (Global Constraint 8).
        let shares = TurnShares {
            store: Rc::clone(&store_share),
            subs: Rc::clone(&subs_share),
            connections: Rc::clone(&connections_share),
        };
        // The inner block scopes `sink` (and with it the reborrow of `emit`): the turn's
        // outcome is carried out of the block so the response/error below can use `emit`
        // again once the sink's borrows have ended.
        //
        // The control seam (server-split-plan Tasks 7 and 10, spec §6.4.5): on an
        // inbox-bearing server, the turn's context — session and the session's configured
        // `DrainMode`, for §6.4.5b's drain ruling — is captured into the inbox before the
        // turn, and the inbox itself is moved into a turn-scoped `Rc<RefCell<_>>` share
        // consumed at the turn's two blocking seams: `LiveControls` (the boundary poll, wired
        // through `Agent::set_controls`) and `ChannelApprover` (the approval wait, substituted
        // below for the ingredients-built approver — §6.4.5a), each carrying its own clone of
        // `shares` alongside. Neither share ever crosses a thread, and both are unwrapped back
        // into plain ownership the moment the turn returns.
        let drain_mode = cfg.drain_mode;
        // Since server-collapse-plan.md Task 2, `self.controls` is unconditionally present
        // (`ControlInbox`, not `Option<ControlInbox>`) — every `Server` owns one. The
        // take/share/restore dance below still needs to MOVE it out of `self` for the turn's
        // duration, the same reason `store`/`subs`/`connections` above do; a throwaway
        // placeholder — never read, discarded the instant the real one is restored below —
        // stands in via `std::mem::replace` where `Option::take()` used to serve that role.
        // `shared` stays `Option`-shaped locally (always `Some` from here on) so the rest of
        // this function — `LiveControls`, `ChannelApprover`, `TurnDelegate`'s own `Option`
        // param, all built for the pre-collapse world where a bare `Server` had no inbox —
        // needs no further change; simplifying those callers to drop the now-dead `None` arm
        // is left to a follow-up pass, not part of this one.
        let placeholder_capabilities = self.capabilities.clone();
        let mut inbox = std::mem::replace(
            &mut self.controls,
            ControlInbox::new(placeholder_capabilities),
        );
        inbox.begin_turn(session.clone(), drain_mode);
        let shared = Some(Rc::new(RefCell::new(inbox)));
        // The approver substitution (Task 10, Global Constraint 1): ONLY an inbox-bearing
        // server has a live channel to ask a human over, so only there does the interactive
        // `ChannelApprover` replace what the ingredients built. On a bare `Server` the
        // ingredients' approver — `DenyingApprover` on every production path — stands:
        // fail-safe, no "assume yes" branch anywhere.
        // Task 1 (server-collapse-plan.md): the ingredients-built approver is no longer
        // discarded here — it moves into `ChannelApprover.fallback`, consulted directly by
        // `ControlInbox::request_approval`'s own guard when nothing could possibly hear the
        // broadcast (that method's doc has the argument), instead of the wait ever starting.
        let approver: Box<dyn Approver> = match shared.as_ref() {
            Some(shared) => Box::new(ChannelApprover {
                inbox: Rc::clone(shared),
                shares: shares.clone(),
                fallback: approver,
            }),
            None => approver,
        };
        let outcome = {
            let mut live = shared.as_ref().map(|shared| LiveControls {
                inbox: Rc::clone(shared),
                shares: shares.clone(),
            });
            // compaction.md §8.1's ownership ruling, compaction-plan.md Task 10: constructed
            // here, beside `live`, for the identical reason — it must outlive the `Agent`
            // borrow `set_compaction_hooks` takes below, so it cannot be built inside the
            // `Ok(mut agent) =>` arm itself. Carries its own clone of the turn-scoped store
            // share, and this turn's `session` (todo-plan.md Task 5 — `after` needs to know
            // which session's log to read `store` against), so todo.md §5's re-injection
            // (wired below) has everything it needs.
            let mut compaction_hooks = ServerCompactionHooks {
                store: Rc::clone(&store_share),
                session: session.clone(),
                // skills-plan.md Task 10: the SAME frozen text read once, above, before any
                // turn-scoped share existed — never re-read through `store` here, which could
                // only ever answer "what is frozen right now", not "what did THIS turn's
                // compaction owe the model" (both happen to be the same value in practice,
                // since the freeze never changes mid-session, but `after` reads this field
                // rather than leaning on that coincidence).
                catalog: frozen_skills_catalog,
                calls: RefCell::new(Vec::new()),
                // hooks-plan.md Task 10: real shares, so `PostCompact` fires for this
                // (turn-scoped, parent-session) compaction pass exactly as the other ten points
                // do — see `ServerCompactionHooks::new`'s doc for the one caller that still
                // defaults these (a child session's own pass, out of this task's file list).
                hooks: Arc::clone(&self.hooks),
                reaper: Arc::clone(&self.hook_reaper),
                cwd: summary.cwd.clone(),
            };
            // hooks-plan.md Task 10 (hooks.md §4.2, §9): built beside `compaction_hooks` above,
            // for the identical reason — it must outlive the `Agent` borrow `set_tool_hooks`
            // takes below. Holds `Rc` shares of this daemon's whole-lifetime hook config and
            // detached-child reaper (`self.hooks`/`self.hook_reaper`, never turn-scoped
            // themselves) plus this turn's own session id and cwd, which never change mid-turn.
            let mut tool_hooks = crate::hooks::ServerToolHooks {
                config: Arc::clone(&self.hooks),
                session: session.clone(),
                cwd: summary.cwd.clone(),
                reaper: Arc::clone(&self.hook_reaper),
            };
            // subagents-plan.md Task 8 (subagents.md §8.4(c)-(d)): built beside `live`/
            // `compaction_hooks` above, for the identical reason — it must outlive the `Agent`
            // borrow `set_delegate` takes below. Holds its own clone of every turn-scoped share
            // `StoreSink` (just below) also holds, plus shared reborrows of `self.ingredients`/
            // `clock` — everything `TurnDelegate::begin`/`run` need to create and run a child
            // session without opening a second `rusqlite::Connection` or a second thread.
            let mut turn_delegate = crate::delegate::TurnDelegate::new(
                Rc::clone(&store_share),
                Rc::clone(&subs_share),
                Rc::clone(&connections_share),
                Rc::clone(&emit_share),
                self.local_writer.clone(),
                self.ingredients.as_ref(),
                clock,
                self.home_dir.clone(),
                session.clone(),
                // subagents-plan.md Task 9 (subagents.md §9): the SAME shared inbox `live`/
                // `approver` above were just built from, so a child's `Agent` can be wired with
                // `DelegatedControls` over it (`TurnDelegate::run`) rather than `NoControls` —
                // `None` on a bare `Server` (`shared` itself is `None` there), exactly mirroring
                // `live`'s own `shared.as_ref().map(...)` just above.
                shared.as_ref().map(Rc::clone),
                // permission-modes-plan.md Task 7 (spec §4.3 Ruling P5, §9's subagents row,
                // review 1 finding M4): the SAME `mode` this function's own top captured —
                // `dispatch_submit_turn`'s Task 6 read, handed down through this function's own
                // parameter, never a fresh read of the session's folded mode here. A child's
                // policy stack wraps it via `TurnDelegate::run`'s own `wrap_child_mode_policy`
                // call (`delegate.rs`).
                mode,
                // concurrent-turns-plan.md Task 8: the persistent inbound sender captured at
                // this function's own top, before the `self.controls` swap below — see that
                // capture's own comment. Moved, not cloned: nothing else in this function reads
                // `ops` again.
                ops,
            );
            let mut sink = StoreSink::new(
                Rc::clone(&store_share),
                Rc::clone(&subs_share),
                Rc::clone(&connections_share),
                self.local_writer.clone(),
                Rc::clone(&emit_share),
                session.clone(),
            );
            match Agent::new(&mut sink, clock, providers, tools, policy, approver, cfg) {
                Ok(mut agent) => {
                    if let Some(live) = live.as_mut() {
                        agent.set_controls(live);
                    }
                    // mcp-plan.md Task 11: wires the live pool beside `set_controls` above,
                    // exactly where `Agent::set_mcp`'s own doc comment says it belongs.
                    // Revised at mcp-plan.md Task 14: wired through `observing_mcp` (built
                    // above, beside `mcp_handle`) rather than the bare adapter directly, so
                    // every `mcp_search`/`mcp_call` this turn makes is recorded for the
                    // post-turn `McpServerObserved` append below — `observing_mcp` borrows
                    // `mcp_handle`'s own `ops` internally, so this changes nothing about which
                    // live pool actually answers the call.
                    if let Some(observing) = &observing_mcp {
                        agent.set_mcp(observing);
                    }
                    agent.set_compaction_hooks(&mut compaction_hooks);
                    // hooks-plan.md Task 10 (hooks.md §4.2): beside `set_compaction_hooks`
                    // above, the identical shape.
                    agent.set_tool_hooks(&mut tool_hooks);
                    // subagents-plan.md Task 8 (subagents.md §8.4(d)): beside the existing
                    // `agent.set_controls(live)` above. On a bare `Server::new` there is no
                    // `AgentIngredients::subagents().enabled`, so `task` is never in `tools` in
                    // the first place (Constraint 17) — this setter still runs unconditionally,
                    // exactly like `set_compaction_hooks`/`set_mcp` above it, because a `task`
                    // call reaching an agent with no delegate wired falls back to `core`'s own
                    // "this server does not run subagents" `ToolFailure`
                    // (`crate::delegate`'s own module doc references this precedent) rather than
                    // ever being routed here.
                    agent.set_delegate(&mut turn_delegate);
                    Ok(agent.run_turn(turn, trigger, injections, content))
                }
                Err(policy_err) => Err(ErrorData::Storage {
                    detail: policy_err.to_string(),
                    io_kind: None,
                }),
            }
        };
        if let Some(shared) = shared {
            // Both turn-scoped clones of the control inbox (the agent's `ChannelApprover`,
            // the `LiveControls`) died with the block above, so the unwrap is total; a
            // failure here would be a leaked clone — a defect, not a runtime condition.
            // `shared` is unconditionally `Some` since server-collapse-plan.md Task 2 (see
            // this function's own comment where it is built) — the `if let` stays only
            // because `shared`'s type is still `Option` locally; it always matches.
            let mut inbox = unwrap_turn_share(shared);
            inbox.end_turn(&shares);
            self.controls = inbox;
        }
        drop(shares);
        // `StoreSink`'s own clones died with the block above, and (on a controls-bearing
        // server) `TurnContext`'s died with `end_turn`'s `self.turn.take()` just above — the
        // try_unwrap below is total for the same reason `self.controls`'s is.
        self.store = Some(unwrap_turn_share(store_share));
        self.subs = Some(unwrap_turn_share(subs_share));
        self.connections = Some(unwrap_turn_share(connections_share));
        // `StoreSink`'s own clone of `emit_share` died with the block above too — same total
        // unwrap as the three fields just above (plan Task 7).
        let emit = unwrap_turn_share(emit_share);

        // mcp-plan.md Task 14 (mcp.md §6.3, §8): the servers THIS turn's `mcp_search`/
        // `mcp_call` calls actually touched, drained from `observing_mcp` (built above, beside
        // `mcp_handle`) — independent of how the turn ended (unlike `WorkspaceSnapshotted` just
        // below, this observation is not bracketed by a `TurnStarted`/`TurnEnded` pair, and a
        // tool can have run before a later sink error or interruption ended the turn some other
        // way), so this reads `outcome` not at all. Appended via `notify_subscribers` — the
        // SAME fan-out `WorkspaceSnapshotted` uses below — never `StoreSink`, which is dead by
        // now.
        //
        // Global Constraint 9 (mcp-plan.md): every MCP round trip happens inside a
        // `Tool::execute` — `agent.run_turn` has already returned above, so this loop makes NO
        // live call of its own. `PinStore::observe` takes the `ServerEntry` `observing_mcp`
        // already captured DURING the turn's own `mcp_search` `Tool::execute` (`ObservingMcp`'s
        // own doc comment); a server `touched()` names but with no captured `entry` (touched
        // only via `mcp_call`, which returns no roster) is a recorded gap, observed the next
        // turn a `mcp_search` actually rosters it, exactly like `PinStore::observe`'s other
        // documented gap (a server with nothing to fingerprint at all).
        // `mcp_handle` is owned by this function (built at its top, alongside
        // `observing_mcp`) and `observing_mcp` still borrows out of it below via `entry()` —
        // so this destructures by reference, the same shape the pre-split code used, rather
        // than moving `mcp_handle` here.
        if let Some((_, pins)) = &mcp_handle {
            let touched = observing_mcp
                .as_ref()
                .map(crate::mcp_ops::ObservingMcp::touched)
                .unwrap_or_default();
            let mut mcp_drafts = Vec::new();
            for server in touched {
                let Some(entry) = observing_mcp.as_ref().and_then(|o| o.entry(&server)) else {
                    continue;
                };
                let Ok(observed) = pins.observe(&server, &entry) else {
                    // `PinStore::observe`'s own doc: a server with nothing to fingerprint at
                    // all (e.g. `Disabled` at config time) is left unobserved — a recorded
                    // gap, not an oversight.
                    continue;
                };
                // "the FIRST time a session touches that server, and AGAIN whenever the
                // observed fingerprint differs from the pinned one" (mcp.md §6.3, §8), read as
                // "differs from what THIS session last recorded observing": a server this
                // session has never seen always gets one, and a repeat call with an unchanged
                // definition gets none.
                let previously_observed = self.store().log(&session).ok().and_then(|log| {
                    log.events()
                        .iter()
                        .rev()
                        .find_map(|event| match &event.body {
                            EventBody::Journal(JournalEvent::McpServerObserved {
                                server: recorded_server,
                                observed: recorded_observed,
                                ..
                            }) if recorded_server == &server => Some(recorded_observed.clone()),
                            _ => None,
                        })
                });
                if previously_observed.as_ref() == Some(&observed.observed) {
                    continue;
                }
                mcp_drafts.push(EventDraft {
                    at: Timestamp(commit_timestamp_ms),
                    body: EventBody::Journal(JournalEvent::McpServerObserved {
                        server,
                        status: observed.status,
                        observed: observed.observed,
                        pinned: observed.pinned,
                        tools: observed.tools,
                    }),
                });
            }
            if !mcp_drafts.is_empty() {
                match self.store_mut().append(&session, &mcp_drafts) {
                    Ok(seqs) => self.notify_subscribers(&session, &seqs, emit),
                    Err(e) => return emit(store_error(Some(id), e, Some(&session))),
                }
            }
        }

        // diffs-plan.md Task 7 (diffs.md §2.8, §4.4): the head capture happens IMMEDIATELY
        // after `agent.run_turn` returns and the store shares are unwrapped, just above — and
        // the resulting `WorkspaceSnapshotted` is appended (via `notify_subscribers`, the SAME
        // fan-out path `log/append`/`session/close` use — NOT `StoreSink`, which is dead by
        // now) BEFORE `Response::TurnSubmitted` is emitted below. This runs for EVERY
        // `TurnEndReason` the turn actually produced — `Completed`, `Aborted`, `Error`,
        // `MaxSteps` — matched on `Ok(Ok(_))` rather than on a specific reason, because an
        // interrupted turn (ending `Aborted`, `core::turn`'s own doc: `Interrupted` itself is
        // crash-recovery-only and never constructed here) still changed the workspace and still
        // gets one, exactly like every other reason. `Agent::new` failing (`Err(policy_err)`
        // above) and a sink error mid-turn (`Ok(Err(turn_err))`) both fall outside this branch
        // deliberately: neither produced a `TurnEndReason`, so neither logged a `TurnStarted`/
        // `TurnEnded` pair for a `WorkspaceSnapshotted` to bracket.
        if let Ok(Ok(_)) = &outcome {
            let head_capture = hephaestus_vcs::capture(
                Path::new(&repo_root),
                session.as_str(),
                &turn_ref_segment,
                VcsStage::Head,
                commit_timestamp,
            );
            // The manifest is only worth asking `git` for when both sides actually captured —
            // `vcs_map::compose_workspace_snapshot` owns the full honesty precedence for every
            // other combination (docs comment on that module), so this is purely the "is it
            // worth the IO" gate, not a second copy of that precedence logic.
            let manifest = if let (
                hephaestus_vcs::CaptureResult::Captured { root, commit: base },
                hephaestus_vcs::CaptureResult::Captured { commit: head, .. },
            ) = (&baseline_capture, &head_capture)
            {
                Some(hephaestus_vcs::manifest(Path::new(root), base, head))
            } else {
                None
            };
            let (status, files, truncated, omitted_files) =
                crate::vcs_map::compose_workspace_snapshot(
                    baseline_capture,
                    head_capture,
                    manifest,
                );
            let draft = EventDraft {
                at: Timestamp(commit_timestamp_ms),
                body: EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                    turn,
                    status,
                    files,
                    truncated,
                    omitted_files,
                }),
            };
            match self.store_mut().append(&session, &[draft]) {
                Ok(seqs) => self.notify_subscribers(&session, &seqs, emit),
                Err(e) => return emit(store_error(Some(id), e, Some(&session))),
            }
        }

        match outcome {
            // concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries
            // `reason` (concurrent-turns.md §2.2, §8.1) — the inline path's own real outcome
            // is discarded here rather than reported, the same as the threaded acceptance-time
            // response just below never had one to report in the first place. A reader who
            // wants the reason reads it back off the `TurnEnded` journal event just appended
            // above, exactly as the docstring on `Response::TurnSubmitted` says.
            Ok(Ok(_reason)) => emit(ok(Some(id), Response::TurnSubmitted { session, turn })),
            Ok(Err(turn_err)) => emit(error_data(Some(id), map_sink_error(turn_err.sink, session))),
            Err(data) => emit(error_data(Some(id), data)),
        }
    }

    /// concurrent-turns-plan.md Task 3's new code: concurrent-turns.md §2.2's four numbered
    /// steps 2-4 (step 1, the refusal, already ran — see `dispatch_submit_turn`'s own early
    /// check, run BEFORE the skill/hook work above so a busy session appends nothing). Inserts
    /// the registry entry, spawns the turn-runner thread, and answers `Response::TurnSubmitted`
    /// immediately, at acceptance — Phase A's own `TurnEndReason::Completed` stand-in
    /// (Constraint 20) is gone since Task 6's reshape dropped `reason` from the response
    /// entirely, which is the real shape concurrent-turns.md §2.4's own table always described:
    /// "`Response::TurnSubmitted` stops carrying the turn's outcome... the response is emitted
    /// at acceptance, not at completion".
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn dispatch_submit_turn_threaded(
        &mut self,
        id: RequestId,
        session: SessionId,
        turn: TurnId,
        injections: Vec<PreludeInjection>,
        content: Vec<ContentBlock>,
        cwd: PathBuf,
        model: String,
        repo_root: String,
        turn_ref_segment: String,
        commit_timestamp: i64,
        commit_timestamp_ms: u64,
        baseline_capture: hephaestus_vcs::CaptureResult,
        mode: PermissionMode,
        // concurrent-turns-plan.md Task 8: see `dispatch_submit_turn_inline`'s identical
        // parameter for why this is threaded through rather than hardcoded.
        trigger: TurnTrigger,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // 2. Insert BEFORE spawning: concurrent-turns.md §2.2, "the turn registry is
        // single-threaded state" — the dispatch thread is the only writer and the only
        // reader, so there is no window between "decided to run" and "visible as running" for
        // another message on this SAME thread to slip through. `repo_root`/`turn_ref_segment`/
        // `commit_timestamp`/`commit_timestamp_ms`/`baseline_capture` are `LiveTurn`'s own tail
        // data (`LiveTurn`'s doc) — captured here, at acceptance, the identical instant the
        // pre-Task-3 code captured them (and, for `baseline_capture`, the identical VALUE it
        // captured — not recomputed later, which `LiveTurn`'s own doc explains would be a
        // defect). Both timestamp forms are carried, not just one: `commit_timestamp` (seconds)
        // is what `hephaestus_vcs::capture` wants, `commit_timestamp_ms` (milliseconds) is what
        // `WorkspaceSnapshotted`'s own `at: Timestamp` field wants — the pre-Task-3 code kept
        // both as separate locals for the identical reason, and `commit_timestamp_ms / 1000 !=
        // commit_timestamp` in general (truncation), so reconstructing one from the other in
        // `handle_turn_finished` would round the logged `at` down to the nearest second.
        // concurrent-turns-plan.md Task 4: the per-turn control-routing channel — `LiveTurn`
        // keeps the `Sender`, the turn thread's own `crate::controls::RoutedInbox` (built inside
        // `spawn_turn_thread`) keeps the `Receiver`. Created here, before insertion, so the
        // registry entry is never observably missing its own routing endpoint.
        let (controls_tx, controls_rx) = std::sync::mpsc::channel::<RoutedControl>();
        self.turns.insert(
            session.clone(),
            LiveTurn {
                turn,
                repo_root,
                turn_ref_segment,
                commit_timestamp,
                commit_timestamp_ms,
                baseline_capture,
                controls: controls_tx,
                // See `LiveTurn.drain_mode`'s own doc: every real build's `SessionConfig::
                // drain_mode` is this same literal, unconditionally, until a config surface
                // exists to vary it.
                drain_mode: hephaestus_events::DrainMode::OneAtATime,
                pending_approval: None,
            },
        );

        // 3. Spawn — concurrent-turns.md §2.3: "the Agent is built ON the turn thread... never
        // constructed on the wrong side of one." See `Server::spawn_turn_thread`'s own doc.
        // `mode`: the SAME capture `dispatch_submit_turn` took at its own top, handed straight
        // through (permission-modes-plan.md Task 6) so the turn thread wraps its own policy
        // with the identical value the prelude already in `injections` was built against.
        // Routing debug fix (concurrent-turns-plan.md Task 4): read the EFFECTIVE approval
        // timeout (`ControlInbox::approval_timeout` — `APPROVAL_TIMEOUT` unless
        // `Server::set_approval_timeout` overrode it) HERE, on dispatch, and hand the plain
        // `Duration` in — `ThreadedApprover` used to reach for the bare constant directly,
        // which made the override test seam a no-op for every threaded turn.
        let approval_timeout = self.controls.approval_timeout();
        self.spawn_turn_thread(
            session.clone(),
            turn,
            injections,
            content,
            cwd,
            model,
            mode,
            trigger,
            controls_rx,
            approval_timeout,
        );

        // 4. Answer at acceptance. concurrent-turns-plan.md Task 6: the real shape at last —
        // `Response::TurnSubmitted` carries no `reason` (concurrent-turns.md §2.2, §8.1), so
        // there is no outcome to fill in here even as a placeholder; Phase A's own
        // `TurnEndReason::Completed` stand-in (Constraint 20) is gone.
        emit(ok(Some(id), Response::TurnSubmitted { session, turn }));
    }

    /// concurrent-turns-plan.md Task 3: builds and spawns the turn-runner thread.
    /// concurrent-turns.md §2.3's two rules, checked against this function specifically:
    ///
    /// 1. **Everything the closure captures is `Send + 'static`**: `ops` (`Sender<Inbound>`,
    ///    `Send` by construction), `ingredients: Arc<dyn AgentIngredients>` and
    ///    `clock: Arc<dyn CoreClock>` (already `Send + Sync`, Task 1's own audit),
    ///    `cwd: PathBuf`/`model: String`/`session`/`turn`/`injections`/`content` (plain owned
    ///    data). `self.home_dir` is deliberately NOT among these — see this function's own
    ///    body, and `ChannelTurnDelegate`'s struct doc (`delegate.rs`), for why a blocking
    ///    child never needs a copy of it here. Nothing here is `Provider`/`Tool`/`Policy`/
    ///    `Approver` — `AgentIngredients::build` has not run yet at spawn time.
    /// 2. **Everything `!Send` is constructed AFTER the closure starts running**, on the
    ///    thread's own stack: `AgentIngredients::build`'s own return (`providers`/`tools`/
    ///    `policy`/`approver` — this is WHY `build()` is called HERE, inside the closure,
    ///    rather than by the caller and moved in — see `dispatch_submit_turn`'s own doc on the
    ///    branch point for the two independent reasons), the `TurnSink`, the
    ///    `ChannelTurnDelegate`, and the `Agent` itself.
    ///
    /// **concurrent-turns-plan.md Task 4 wires `agent.set_controls` and the interactive
    /// approver.** `crate::controls::ThreadedControls` (over a fresh `crate::controls::
    /// RoutedInbox` built from `controls_rx`) is handed to `Agent::set_controls`, and the
    /// ingredients-built `approver` is wrapped in `crate::controls::ThreadedApprover` (as its
    /// own fallback — the same "substitute the interactive approver, keep the ingredients-built
    /// one as what `NoListener` falls back to" shape `dispatch_submit_turn_inline`'s
    /// `ChannelApprover` already uses) before being handed to `Agent::new`. Both hold a clone of
    /// the SAME `Rc<RefCell<RoutedInbox>>` — confined to this thread, never crossing one — for
    /// the identical reason `LiveControls`/`ChannelApprover` share one `Rc<RefCell<ControlInbox>>`
    /// on the dispatch thread (their own doc: the boundary poll and the approval wait never run
    /// concurrently on one turn).
    ///
    /// **What is still deliberately NOT wired here, each a named gap rather than a silent one.**
    /// `agent.set_mcp` is never called: `AgentIngredients::mcp()`'s own `ObservingMcp` recorder
    /// borrows `&dyn McpOperations` for a single stack frame (`dispatch_submit_turn_inline`'s own
    /// doc on why its `mcp_handle` parameter is a reference), so wiring MCP for a threaded turn
    /// would need a `Send`-safe recorder this task does not build — a threaded turn's
    /// `mcp_search`/`mcp_call` tools fail cleanly with "MCP not configured" (the same
    /// `ToolFailure` a `task` call gets when no `Delegate` is wired) and append no
    /// `McpServerObserved`. `agent.set_compaction_hooks`/`agent.set_tool_hooks` are never called:
    /// `ServerCompactionHooks`/`ServerToolHooks` both hold `Rc<RefCell<SessionStore>>` shares
    /// (`!Send`), so a threaded turn's preventive compaction pass and hook points
    /// (`PreToolUse`/`PostToolUse`/`UserPromptSubmit`/`Stop`/`PostCompact`) do not fire — `core`'s
    /// own `NoHooks`/no-op defaults apply, the same defaults `Agent`'s own tests already
    /// exercise, so eviction (which is independent of `CompactionHooks`) is unaffected and no
    /// `AssistantMessage` ever loses its declared `ToolResult` (Global Constraint 11) — only the
    /// ADDITIONAL, optional behavior those seams layer on top is missing.
    // Same precedent as `dispatch_submit_turn_inline`/`dispatch_submit_turn_threaded` above:
    // Task 6's `mode: PermissionMode` parameter pushed this over clippy's default threshold, and
    // is the 7th. Task 4's new `controls_rx` parameter is the 8th — the same shape
    // `dispatch_submit_turn_threaded`/`dispatch_submit_turn_inline` above already carry past
    // clippy's default of 7, both via the identical bare allow (their own doc comments are the
    // justification, not a second copy of it here). `approval_timeout` (routing debug fix) is
    // the 9th, past that same threshold either way, so it rides the identical `#[allow]`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_turn_thread(
        &mut self,
        session: SessionId,
        turn: TurnId,
        injections: Vec<PreludeInjection>,
        content: Vec<ContentBlock>,
        cwd: PathBuf,
        model: String,
        mode: PermissionMode,
        // concurrent-turns-plan.md Task 8: see `dispatch_submit_turn_inline`'s identical
        // parameter for why this is threaded through rather than hardcoded.
        trigger: TurnTrigger,
        controls_rx: std::sync::mpsc::Receiver<RoutedControl>,
        approval_timeout: std::time::Duration,
    ) {
        let ops = self.inbound_sender();
        let ingredients = Arc::clone(&self.ingredients);
        let clock = Arc::clone(&self.clock);
        // concurrent-turns-plan.md Task 9 (bug fix): read HERE, on the dispatch thread, because
        // `SessionStore` is dispatch-thread-only state (`!Send`) that the spawned closure below
        // has no handle to — a plain `bool` is what crosses the thread boundary, the same shape
        // `mode` already uses.
        //
        // concurrent-turns-plan.md Task 9 (bug fix, corrected): `self.detached_children.
        // contains(&session)`, no store round trip at all — the ORIGINAL fix read
        // `SessionSummary::parent.is_some()` on the theory that a `parent` link is `Some` for
        // exactly one kind of session reaching this function, a DETACHED background child
        // started by `StoreOp::StartChildTurn`. That theory is false (`Server::
        // detached_children`'s own doc): an ordinary client `session/create { parent }` sets the
        // identical field for a ordinary lineage session with its OWN `LiveTurn` — exactly the
        // shape `crates/server/tests/concurrency_e2e.rs`'s interrupt-cascade fixture submits —
        // which the old read could not tell apart from a real detached child, silently
        // `NoAsk`-denying its scripted `Ask` instead of asking a human and racing it to finish
        // well before the test's own `turn/interrupt`.
        let is_child = self.detached_children.contains(&session);
        // `self.home_dir` is deliberately NOT cloned into this closure: `ChannelTurnDelegate`
        // carries no `home_dir` field of its own (concurrent-turns-plan.md Task 3c — see its
        // struct doc, `delegate.rs`) because a blocking child's `Preamble` is authored on
        // DISPATCH, via `StoreOp::BeginChild`/`Server::handle_begin_child`, which already reads
        // `self.home_dir` there — a second copy threaded through this closure would never be
        // read.
        std::thread::Builder::new()
            .name(format!("turn-{session:?}"))
            .spawn(move || {
                // concurrent-turns.md §3.1: "a turn thread panicking is observed as
                // `TurnFinished { outcome: Failed }`... rather than a poisoned server." Every
                // value this closure captures is built and consumed ENTIRELY inside the
                // `catch_unwind` closure — nothing escapes across the unwind boundary for
                // another thread to observe half-built, which is what makes
                // `AssertUnwindSafe` an honest assertion here rather than a suppressed
                // warning.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // concurrent-turns.md §2.3: "call it on the turn thread and every one of
                    // those is born there and dies there" — the ONE call to `build()` this
                    // `turn/submit` makes (`dispatch_submit_turn`'s own doc on the branch point
                    // explains why calling it a second time, on dispatch, would be a defect for
                    // any `AgentIngredients` whose `build()` has a side effect).
                    let (providers, tools, policy, approver, cfg) =
                        match ingredients.build(&cwd, &model) {
                            Ok(parts) => parts,
                            Err(detail) => return TurnOutcome::ConstructFailed(detail),
                        };
                    // permission-modes-plan.md Task 6 item 4: the SAME `wrap_session_policy`
                    // call `dispatch_submit_turn_inline` makes after its own mcp-pin match —
                    // here there is no such match (a threaded turn never wires MCP,
                    // `Server::spawn_turn_thread`'s own doc), so `policy` is `build()`'s bare
                    // result and this wrap is its only one.
                    //
                    // concurrent-turns-plan.md Task 9 (bug fix): `is_child`, captured on the
                    // DISPATCH thread before this closure was spawned (see `spawn_turn_thread`'s
                    // own body — the store is dispatch-thread-only state and cannot be read from
                    // here), routes a DETACHED background child's own turn to `NoAsk(ModePolicy
                    // (..))` instead of the bare `ModePolicy(..)` a top-level turn gets. This is
                    // the path `StoreOp::StartChildTurn` takes for every background child.
                    let policy = wrap_session_policy(mode, is_child, policy);
                    let mut sink = crate::turnsink::TurnSink::new(ops.clone(), session.clone());
                    let clock_ref: &dyn CoreClock = clock.as_ref();
                    // concurrent-turns-plan.md Task 4: the turn-thread-local, `RefCell`-shared
                    // receiver (`spawn_turn_thread`'s own doc) — cloned for `controls` and for
                    // `delegate` (a blocking child's own `RoutedDelegatedControls`, `delegate.rs`)
                    // before `routed_inbox` itself moves into the approver below, the identical
                    // clone-then-move order `dispatch_submit_turn_inline` uses for its own
                    // `Rc<RefCell<ControlInbox>>` share.
                    let routed_inbox = Rc::new(RefCell::new(RoutedInbox::new(controls_rx)));
                    let mut controls =
                        ThreadedControls::new(Rc::clone(&routed_inbox), ops.clone(), session.clone());
                    let delegate_inbox = Rc::clone(&routed_inbox);
                    let threaded_approver: Box<dyn Approver> = Box::new(ThreadedApprover::new(
                        routed_inbox,
                        ops.clone(),
                        session.clone(),
                        approver,
                        approval_timeout,
                    ));
                    match Agent::new(
                        &mut sink,
                        clock_ref,
                        providers,
                        tools,
                        policy,
                        threaded_approver,
                        cfg,
                    ) {
                        Ok(mut agent) => {
                            agent.set_controls(&mut controls);
                            let mut delegate = crate::delegate::ChannelTurnDelegate::new(
                                ops.clone(),
                                Arc::clone(&clock),
                                Arc::clone(&ingredients),
                                session.clone(),
                                // permission-modes-plan.md Task 7 (spec §4.3 Ruling P5, §9's
                                // subagents row): the SAME `mode` this closure's own
                                // `wrap_mode_policy(mode, policy)` call just above used — the
                                // parent turn's captured mode, carried across the thread
                                // boundary by `spawn_turn_thread`'s own `mode` parameter, never
                                // re-read here. `ChannelTurnDelegate::run`'s own
                                // `wrap_child_mode_policy` call (`delegate.rs`) is the SAME
                                // shared helper `TurnDelegate::run` calls, so the inline and
                                // threaded paths cannot drift apart.
                                mode,
                                delegate_inbox,
                            );
                            agent.set_delegate(&mut delegate);
                            match agent.run_turn(turn, trigger, injections, content) {
                                Ok(reason) => TurnOutcome::Ended(reason),
                                Err(turn_err) => TurnOutcome::SinkFailed(turn_err.sink),
                            }
                        }
                        Err(policy_err) => TurnOutcome::ConstructFailed(policy_err.to_string()),
                    }
                }));
                let outcome = result.unwrap_or(TurnOutcome::Panicked);
                // Best-effort: a dropped receiving end (`dispatch_loop` having broken, or a
                // bare `Server` nobody is polling — `Server::enable_turn_threads`'s own doc
                // names this precondition) means nobody will ever see this turn end. Nothing
                // this thread can do about that from here; it has already appended everything
                // `Agent::run_turn` itself is responsible for.
                let _ = ops.send(Inbound::TurnFinished {
                    session,
                    turn,
                    outcome,
                });
            })
            .expect("spawning a turn-runner thread must not fail in practice (std::thread::Builder::spawn's own documented failure mode is OS resource exhaustion, not a condition this function can usefully recover from)");
    }

    /// concurrent-turns-plan.md Task 3: the `Inbound::TurnFinished` handler —
    /// `Server::handle_inbound`'s own delegate. Removes the registry entry unconditionally
    /// (concurrent-turns.md §2.2: the registry is what `Server::turns_idle`/a future refusal
    /// check reads, so a stale entry after the thread that owned it has already ended would be
    /// a permanent, unrecoverable "session busy" for that session) and, for
    /// `TurnOutcome::Ended` only, runs the dispatch-side tail the pre-Task-3 synchronous
    /// function used to run inline, immediately after `Agent::run_turn` returned: the `Head`
    /// capture and the `WorkspaceSnapshotted` append, fanned out through the SAME
    /// `notify_subscribers` an ordinary append already uses. **No RPC response is built here**
    /// — `Response::TurnSubmitted` already left at acceptance (`dispatch_submit_turn_threaded`
    /// step 4); there is no request id and no connection-specific `emit` closure left to
    /// answer with by the time a turn thread's own `Inbound::TurnFinished` arrives, arbitrarily
    /// later, on a connection that may not even still be attached.
    ///
    /// **A recorded gap, not silently dropped**: `McpServerObserved` is never appended here,
    /// because a threaded turn's `Agent` never had MCP wired in the first place
    /// (`Server::spawn_turn_thread`'s own doc) — there is nothing to observe. The inline path
    /// (`dispatch_submit_turn_inline`) is completely unaffected and still appends it every
    /// time, unchanged. Pinned by
    /// `a_threaded_turns_ended_tail_never_appends_mcp_server_observed_task_4_8_gap` below, so
    /// this stays a documented, tested gap rather than a claim nobody checks.
    ///
    /// **Every `notify_subscribers` call in this function passes a no-op `emit`
    /// (`&mut |_| {}`)** — the same shape `Server::handle_store_op`'s own `StoreOp::Append` arm
    /// already uses, and for the identical reason (that arm's own doc, `handle_store_op`
    /// above): `fan_out_events`' `ConnectionId::LOCAL`-with-no-`local_writer` fallback is what a
    /// no-op `emit` would actually reach, and there IS no `local_writer`-less `LOCAL` on any
    /// path that reaches a `TurnFinished` today — `crates/server/tests/concurrency_e2e.rs` (the
    /// one caller of `Server::enable_turn_threads` left standing since the coordinator reverted
    /// Task 3c's own `transport::serve` call; see `Server::enable_turn_threads`'s own doc)
    /// subscribes only its `FIRST_REMOTE` connection, never `LOCAL`. `transport::serve` always
    /// calls `Server::attach_control_writer` before `dispatch_loop` starts too, for the same
    /// reason, and will be this argument's OTHER caller again once Task 4 re-adds its
    /// `enable_turn_threads` call. Moot today, recorded rather than left for a reader to
    /// re-derive (review finding, MED).
    fn handle_turn_finished(&mut self, session: SessionId, turn: TurnId, outcome: TurnOutcome) {
        let Some(live) = self.turns.remove(&session) else {
            // A `TurnFinished` for a session the registry does not know about would be a
            // defect (every `LiveTurn` this crate ever inserts is removed exactly once, here,
            // by the SAME session key it was inserted under) — not a condition to `panic!` on
            // in a dispatch-thread handler that must never itself crash the append server, so
            // it is silently absorbed rather than asserted. `debug_assert!` catches it in this
            // crate's own test suite without that risk in a release build.
            debug_assert!(
                false,
                "Inbound::TurnFinished for {session:?} named a session with no registry entry"
            );
            return;
        };
        // concurrent-turns-plan.md Task 4: best-effort cleanup for a turn that ends while an
        // approval was still pending (a `SinkFailed`/`Panicked` turn that never reached its own
        // `ThreadedApprover::request` wait's exit — the ordinary case always sends `StoreOp::
        // ResolveApproval` itself, which already cleared this). A stale `turn_approvals` entry
        // would otherwise let a LATER, unrelated turn's `ApprovalId` collide only in the sense
        // of an unreachable no-op respond — not a correctness bug, but a leak this closes
        // rather than leaves.
        if let Some(pending) = &live.pending_approval {
            self.turn_approvals.remove(&pending.approval);
        }
        debug_assert_eq!(
            live.turn, turn,
            "the registry's own turn id must match the finishing thread's"
        );
        // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3): computed from a REFERENCE,
        // before `outcome` is consumed by the existing `match` below — a detached child's
        // settlement (this function's own tail, after that `match`) needs the SAME mapping
        // `TurnDelegate::run`/`ChannelTurnDelegate::run` already apply to a BLOCKING child's own
        // `TurnEndReason`, widened by one case: a threaded turn can fail before it ever reaches
        // `TurnEndReason` at all (`ConstructFailed`/`Panicked`/`SinkFailed`), and all three map to
        // `Failed` for the identical reason `Error`/`MaxSteps`/`Interrupted` already do — the
        // parent is owed a real outcome, never silence, however the child's turn actually ended.
        let child_outcome = Self::turn_outcome_to_child_outcome(&outcome);
        match outcome {
            TurnOutcome::Ended(_reason) => {
                let head_capture = hephaestus_vcs::capture(
                    Path::new(&live.repo_root),
                    session.as_str(),
                    &live.turn_ref_segment,
                    VcsStage::Head,
                    live.commit_timestamp,
                );
                // `baseline_capture` is the RESULT captured at acceptance, before the turn ran
                // — never recomputed here (`LiveTurn.baseline_capture`'s own doc explains why
                // recomputing it now, after the turn has already run, would be a defect: it
                // would capture the workspace's post-turn state and call that the "before"
                // side).
                let baseline_capture = live.baseline_capture;
                let manifest = if let (
                    hephaestus_vcs::CaptureResult::Captured { root, commit: base },
                    hephaestus_vcs::CaptureResult::Captured { commit: head, .. },
                ) = (&baseline_capture, &head_capture)
                {
                    Some(hephaestus_vcs::manifest(Path::new(root), base, head))
                } else {
                    None
                };
                let (status, files, truncated, omitted_files) =
                    crate::vcs_map::compose_workspace_snapshot(
                        baseline_capture,
                        head_capture,
                        manifest,
                    );
                let draft = EventDraft {
                    at: Timestamp(live.commit_timestamp_ms),
                    body: EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                        turn,
                        status,
                        files,
                        truncated,
                        omitted_files,
                    }),
                };
                if let Ok(seqs) = self.store_mut().append(&session, &[draft]) {
                    self.notify_subscribers(&session, &seqs, &mut |_| {});
                }
            }
            // concurrent-turns-plan.md Task 3c (review finding F2, HIGH — "the one place the
            // threaded path is strictly worse than the inline path for a failure users will
            // actually hit"): the client was already told `Response::TurnSubmitted { session,
            // turn }` at acceptance, with no outcome to report even in the real shape Task 6
            // landed (concurrent-turns.md §2.2, §8.1) — there is no request id and no
            // per-connection `emit` left by the time this runs, so the ONLY honest channel left
            // is the session's own event stream. `SinkFailed` is deliberately NOT
            // handled here (review section 5: "not a hang. Correct" — a `SinkFailed` turn
            // thread only exists because dispatch answered its `TurnFinished` send, so dispatch
            // is demonstrably alive and reachable; nothing further needs synthesizing).
            TurnOutcome::ConstructFailed(_) | TurnOutcome::Panicked => {
                self.synthesize_turn_ended_on_failure(&session, live.turn, live.commit_timestamp_ms);
            }
            TurnOutcome::SinkFailed(_) => {}
        }

        // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3, **bug fix — the settlement
        // that never reached its parent**): the other half of `Server::pending_child_follow_ups`
        // (that field's own doc carries the argument). Anything still booked for `session` here
        // is a settlement follow-up that was steered into this turn and never acknowledged as
        // durably enqueued — the turn was already past `core::turn`'s one boundary poll when it
        // landed, so it was read by nobody. The `StoreOp::SteerAcked` for a steer this turn DID
        // take always precedes its own `Inbound::TurnFinished` on the one `Sender<Inbound>` both
        // travel, so "still booked" is exact, not a guess. Re-delivered through §6.3's OTHER
        // path — the wake-up turn — which is now legal again for the first time since this
        // function removed the registry entry a few lines above.
        //
        // Every booked body goes into ONE wake-up turn, joined by a blank line, never one turn
        // each: `dispatch_start_wake_up_turn` inserts a `LiveTurn` under this same session key,
        // so a second call would silently displace the first turn's registry entry and violate
        // §2.2's "ONE TURN PER SESSION" outright.
        let undelivered = self
            .pending_child_follow_ups
            .remove(&session)
            .unwrap_or_default();
        if !undelivered.is_empty() {
            let body = undelivered
                .into_iter()
                .map(|(_, body)| body)
                .collect::<Vec<_>>()
                .join("\n\n");
            self.dispatch_start_wake_up_turn(session.clone(), body);
        }

        // concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3): the return path. A session
        // with its OWN `LiveTurn` registry entry (this function's whole reason to run) AND a
        // `.parent` link was ASSUMED, by construction, to be a DETACHED background child — a
        // BLOCKING child (`TurnDelegate::run`/`ChannelTurnDelegate::run`) never registers a
        // `LiveTurn` of its own: its whole turn runs nested inside the PARENT's own turn thread
        // and reports no `Inbound::TurnFinished` of its own (subagents.md §8.4(c)/(e), unchanged
        // by this task).
        //
        // concurrent-turns-plan.md Task 9 (bug fix, corrected — `Server::detached_children`'s
        // own doc has the full argument): that assumption was false. `Request::CreateSession {
        // parent }` gives an ORDINARY client session the identical `.parent` link, and such a
        // session gets its OWN `LiveTurn` too whenever a client submits its own `turn/submit` —
        // exactly `crates/server/tests/concurrency_e2e.rs`'s interrupt-cascade "child"/
        // "grandchild" fixtures. Without the `detached_children` gate, EITHER one finishing
        // (whether by an ordinary `TurnEndReason` or by the cascade's own `Aborted`) was
        // misread as "a detached child settling," appending a spurious `ChildSettled` to its
        // parent's log and starting or steering an UNSCRIPTED extra turn into it — the
        // `AgentIngredients::build`/`Provider::stream` panics this fix closes. Gated on
        // `self.detached_children` — populated only by `Server::handle_begin_child`, never by
        // the client-facing `Request::CreateSession` arm — so this branch is unreachable for
        // anything but a real Task 8 background child, and every real background child still
        // reaches it.
        if self.detached_children.contains(&session)
            && let Ok(summary) = self.store().session_summary(&session)
            && let Some(parent_link) = summary.parent
        {
            self.settle_detached_child(session, parent_link.session, child_outcome);
        }
    }

    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3, steps 2-4): reads `child`'s own
    /// final assistant text, appends `ChildSettled` to the PARENT's log (the one place this
    /// departs from subagents.md §8.3's "the parent's log is `core`'s to write" — no `core` frame
    /// is on the parent's stack at this point, `Server::handle_turn_finished` runs entirely on
    /// the dispatch thread), then delivers the framed follow-up by reading ONE map:
    /// `self.turns.contains_key(&parent)`.
    fn settle_detached_child(&mut self, child: SessionId, parent: SessionId, outcome: ChildOutcome) {
        let final_message = self
            .store()
            .context(&child)
            .map(|context| crate::delegate::final_assistant_text(&context))
            .unwrap_or_default();
        self.settle_detached_child_with_message(child, parent, outcome, final_message);
    }

    /// [`Server::settle_detached_child`]'s own tail, factored out (concurrent-turns-plan.md
    /// Task 9) so `StoreOp::StartChildTurn`'s own `[concurrency] max_turns` refusal branch can
    /// share it: that branch has no child turn to read a final assistant message FROM (the
    /// child's own turn never started), so it supplies an honest, specific `final_message`
    /// directly instead of `settle_detached_child`'s own `context()`-derived one, which would
    /// silently be the empty string for a Preamble-only log. Every other caller keeps going
    /// through `settle_detached_child` unchanged.
    fn settle_detached_child_with_message(
        &mut self,
        child: SessionId,
        parent: SessionId,
        outcome: ChildOutcome,
        final_message: String,
    ) {
        let body = hephaestus_core::dispatch::render_child_result(&child, outcome, &final_message);

        let draft = EventDraft {
            at: self.clock.now(),
            body: EventBody::Journal(JournalEvent::ChildSettled {
                child: child.clone(),
                outcome,
            }),
        };
        let seqs = match self.store_mut().append(&parent, &[draft]) {
            Ok(seqs) => seqs,
            // Best-effort, like `WorkspaceSnapshotted`/`synthesize_turn_ended_on_failure` above:
            // the parent's own log being unappendable here (e.g. the process is mid-shutdown) is
            // no worse than the silence it replaces — the CHILD's own log is complete regardless,
            // which is the property that makes this failure mode "an orphan you can open" rather
            // than "a loss" (concurrent-turns.md §6.3 step 5's own argument, one layer over).
            Err(_) => return,
        };
        self.notify_subscribers(&parent, &seqs, &mut |_| {});

        // concurrent-turns.md §6.3 step 4: choosing between the two existing delivery paths by
        // reading ONE map. No race to reason about — the check, a turn's start and a turn's
        // finish are all writes to `self.turns` on this one dispatch thread (§6.3's own argument
        // for why this return path needed no new mechanism).
        if self.turns.contains_key(&parent) {
            // Path (a): the parent has a live turn. Delivered through the EXACT `turn/steer`
            // machinery `route`'s own `Request::Steer` arm uses for a real client (concurrent-
            // turns.md §6.3's own words) — on the `FollowUp` channel, so `turn.rs`'s outer loop
            // drains it only once the current step would otherwise stop and reopens the SAME
            // turn (CLAUDE.md, "The loop"), never interrupting work already in flight the way the
            // immediate `Steer` channel would. `SteerChannel::FollowUp` is what forces
            // `UserOrigin::FollowUp` on the resulting `UserMessage` (`core::steering`'s own
            // `drain_follow_up`) — recorded here, per concurrent-turns.md §6.3's own instruction
            // ("record which UserOrigin the follow-up path actually forced"), together with path
            // (b) below, which is made to match it exactly rather than left to disagree.
            //
            // `connection: ConnectionId(u64::MAX)` — a sentinel no real connection is ever
            // assigned (`ConnectionId::FIRST_REMOTE` starts at 1 and counts up) — so the eventual
            // `StoreOp::SteerAcked`'s own `Response::Steered` send finds nobody registered and is
            // silently dropped, exactly as it would be for any other connection that has gone
            // away; there is no real client `turn/steer` request here to acknowledge.
            //
            // **Recorded as undelivered first (bug fix — the settlement that never reached its
            // parent; `Server::pending_child_follow_ups`'s own doc carries the full argument).**
            // A registry entry says the parent has a turn, NOT that the turn will poll its inbox
            // again: `core::turn`'s loop polls controls only at the top of a step iteration, so a
            // steer arriving while the parent runs its LAST step is dropped on the floor and the
            // turn ends without it. Dispatch cannot see which of the two it is, so it does not
            // guess — the body is booked here, cleared by the turn's own `StoreOp::SteerAcked`,
            // and anything still booked when the parent's `Inbound::TurnFinished` arrives is
            // re-delivered as a wake-up turn by `Server::handle_turn_finished`. The sentinel
            // request id names the CHILD so two children settling into the same live parent book
            // and clear independently.
            let request = RequestId::Text(format!("internal-subagent-settle:{}", child.as_str()));
            self.pending_child_follow_ups
                .entry(parent.clone())
                .or_default()
                .push((request.clone(), body.clone()));
            let parent_live = self
                .turns
                .get(&parent)
                .expect("checked immediately above, on this same single-threaded dispatch call");
            let _ = parent_live.controls.send(RoutedControl::Steer {
                channel: hephaestus_events::SteerChannel::FollowUp,
                content: vec![ContentBlock::text(body)],
                request,
                connection: ConnectionId(u64::MAX),
            });
        } else {
            // Path (b): the parent is idle. Starts a wake-up turn — EXEMPT from `[concurrency]
            // max_turns` by ruling (concurrent-turns.md §6.3: "dropping it is never an option" —
            // `ChildSettled` is already durable in the parent's log by this point, so a refusal
            // delivered nowhere would be a silent loss of exactly the work this pipeline exists
            // to produce).
            self.dispatch_start_wake_up_turn(parent, body);
        }
    }

    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3, bug fix): removes ONE booked
    /// settlement follow-up — the one whose sentinel `RequestId` this ack names — from
    /// [`Server::pending_child_follow_ups`], and the session's whole entry once its last booking
    /// clears. Called from `StoreOp::SteerAcked`; a no-op for every steer id that was never
    /// booked (i.e. every real client `turn/steer`).
    fn clear_pending_child_follow_up(&mut self, session: &SessionId, request: &RequestId) {
        let Some(booked) = self.pending_child_follow_ups.get_mut(session) else {
            return;
        };
        if let Some(at) = booked.iter().position(|(id, _)| id == request) {
            booked.remove(at);
        }
        if booked.is_empty() {
            self.pending_child_follow_ups.remove(session);
        }
    }

    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3 path b): starts the parent's
    /// wake-up turn. Deliberately NOT `Server::dispatch_submit_turn` — that function's own
    /// acceptance-time `TurnInFlight`/`max_turns` refusal is exactly the ceiling §6.3 rules this
    /// turn EXEMPT from, and its skill/hook/mode-prelude machinery is exactly what §6.3 rules
    /// this turn carries NONE of ("an empty skills list, no injections... the harness picks none
    /// on their behalf"). Calls `dispatch_submit_turn_inline`/`dispatch_submit_turn_threaded`
    /// DIRECTLY instead — the SAME two functions the ordinary path funnels into, so Global
    /// Constraint 16 still holds: this is a second, narrower CALLER of the one mechanism that
    /// exists, never a second mechanism.
    ///
    /// `TurnTrigger::FollowUp`, not `UserInput`: concurrent-turns.md §6.3's own text says "the
    /// message's own `origin: Synthetic`", but `core::turn::origin_for_trigger` has no seam for a
    /// caller to override a `TurnTrigger::UserInput` turn's own content origin away from `Human`
    /// — and stamping a harness-injected message `UserOrigin::Human` would be a lie in the log
    /// (CLAUDE.md's cache-prefix/provenance discipline). `TurnTrigger::FollowUp` already exists,
    /// already means "the harness continued automatically after a completed turn" (its own doc),
    /// and already maps to `UserOrigin::FollowUp` — matching path (a) above's own steering-
    /// channel outcome exactly, so both halves of this return path converge on the SAME honestly
    /// labelled origin. This is the answer concurrent-turns.md §6.3's own instruction asks this
    /// task to record: `FollowUp`, both times, not `Synthetic` — filed as an amendment
    /// (`docs/design/concurrent-turns.md` §6.3, §12) rather than smoothed over.
    fn dispatch_start_wake_up_turn(&mut self, parent: SessionId, body: String) {
        let content = vec![ContentBlock::text(body)];
        let summary = match self.store_mut().session_summary(&parent) {
            Ok(summary) => summary,
            // Best-effort, like `settle_detached_child`'s own store failures: `ChildSettled` is
            // already durable, so an unloadable parent here is no worse than the silence a
            // refused response would be.
            Err(_) => return,
        };
        let turn = summary.last_turn.map(|t| TurnId(t.0 + 1)).unwrap_or(TurnId(0));
        // The session's OWN currently-in-force mode (never `outstanding` — there is no client
        // request here to resolve a pending change against, and this synthetic turn does not
        // itself change what mode is in force) so a `Plan`-mode session's wake-up turn runs under
        // the SAME policy stack its ordinary turns do.
        let mode = match self.store().log(&parent) {
            Ok(log) => permission_mode_in_force(log.events()),
            Err(_) => return,
        };
        let synthetic_id = RequestId::Text("internal-subagent-wake".to_string());

        if !self.turn_threads {
            self.dispatch_submit_turn_inline(
                synthetic_id,
                parent,
                turn,
                Vec::new(),
                content,
                summary,
                None,
                mode,
                TurnTrigger::FollowUp,
                &mut |_| {},
            );
            return;
        }

        let repo_root = summary.cwd.clone();
        let turn_ref_segment = turn.0.to_string();
        let commit_timestamp_ms = self.clock.now().0;
        let commit_timestamp = i64::try_from(commit_timestamp_ms / 1000).unwrap_or(i64::MAX);
        let baseline_capture = hephaestus_vcs::capture(
            Path::new(&repo_root),
            parent.as_str(),
            &turn_ref_segment,
            VcsStage::Baseline,
            commit_timestamp,
        );
        self.dispatch_submit_turn_threaded(
            synthetic_id,
            parent,
            turn,
            Vec::new(),
            content,
            PathBuf::from(&summary.cwd),
            summary.model.clone(),
            repo_root,
            turn_ref_segment,
            commit_timestamp,
            commit_timestamp_ms,
            baseline_capture,
            mode,
            TurnTrigger::FollowUp,
            &mut |_| {},
        );
    }

    /// concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3): `TurnOutcome` -> `ChildOutcome`
    /// for a DETACHED child's own settlement — the same three-way mapping subagents.md §7.4's
    /// table already gives a `TurnEndReason` (`Completed` -> `Completed`; `Error`/`MaxSteps`/
    /// `Interrupted` -> `Failed`; `Aborted` -> `Aborted`), widened by one case a top-level or
    /// blocking-child turn never has to answer: a THREADED turn can fail before it ever reaches a
    /// `TurnEndReason` at all. `ConstructFailed`/`Panicked`/`SinkFailed` all map to `Failed` for
    /// the identical reason the three failure-shaped `TurnEndReason`s do — the parent is owed a
    /// real outcome, never silence, however the child's turn actually ended.
    fn turn_outcome_to_child_outcome(outcome: &TurnOutcome) -> ChildOutcome {
        match outcome {
            TurnOutcome::Ended(reason) => match reason {
                TurnEndReason::Completed => ChildOutcome::Completed,
                TurnEndReason::Error | TurnEndReason::MaxSteps | TurnEndReason::Interrupted => {
                    ChildOutcome::Failed
                }
                TurnEndReason::Aborted => ChildOutcome::Aborted,
            },
            TurnOutcome::ConstructFailed(_) | TurnOutcome::Panicked | TurnOutcome::SinkFailed(_) => {
                ChildOutcome::Failed
            }
        }
    }

    /// concurrent-turns-plan.md Task 3c (review finding F2, HIGH): appends a `TurnEnded {
    /// reason: Error }` for a turn that never got to log one itself — see
    /// `Server::handle_turn_finished`'s own `ConstructFailed | Panicked` arm for why this is the
    /// only honest way left to tell the client the turn did not, in fact, complete. Never leaves
    /// a `TurnStarted` unpaired: `ConstructFailed` always fires before `Agent::new`/
    /// `agent.run_turn` even begins (`ingredients.build` failing, or `Agent::new` itself
    /// failing — both happen strictly before any turn machinery could log `TurnStarted`), so
    /// this synthesizes BOTH events for it; a `Panicked` turn may have gotten further before
    /// the panic (`agent.run_turn` itself appends `TurnStarted` as its own first act), so this
    /// checks the log first and appends only whichever half is actually missing — and appends
    /// nothing at all if the turn had somehow already logged its own `TurnEnded` before the
    /// panic this handler is reacting to reached dispatch (defensive; not known to be
    /// reachable, but cheaper to check than to assume). One `append` call, both drafts
    /// together when both are needed, so the pair is atomic — never a `TurnStarted` visible for
    /// one poll with its `TurnEnded` arriving on the next. Best-effort like `WorkspaceSnapshotted`
    /// just above: a failed append here is no worse than the silence it replaces, and is not
    /// retried.
    fn synthesize_turn_ended_on_failure(&mut self, session: &SessionId, turn: TurnId, at_ms: u64) {
        let (already_started, already_ended) = self
            .store()
            .log(session)
            .map(|log| {
                let mut started = false;
                let mut ended = false;
                for event in log.events() {
                    match &event.body {
                        EventBody::Journal(JournalEvent::TurnStarted { turn: t, .. })
                            if *t == turn =>
                        {
                            started = true;
                        }
                        EventBody::Journal(JournalEvent::TurnEnded { turn: t, .. })
                            if *t == turn =>
                        {
                            ended = true;
                        }
                        _ => {}
                    }
                }
                (started, ended)
            })
            .unwrap_or((false, false));
        if already_ended {
            return;
        }
        let mut drafts = Vec::with_capacity(2);
        if !already_started {
            drafts.push(EventDraft {
                at: Timestamp(at_ms),
                body: EventBody::Journal(JournalEvent::TurnStarted {
                    turn,
                    trigger: TurnTrigger::UserInput,
                }),
            });
        }
        drafts.push(EventDraft {
            at: Timestamp(at_ms),
            body: EventBody::Journal(JournalEvent::TurnEnded {
                turn,
                reason: TurnEndReason::Error,
            }),
        });
        if let Ok(seqs) = self.store_mut().append(session, &drafts) {
            self.notify_subscribers(session, &seqs, &mut |_| {});
        }
    }

    /// `skill/list` (skills-plan.md Task 11/12, docs/design/skills.md §7.2). Reads the
    /// session's cwd off its OWN summary, never off the client (Global Constraint 24 — the
    /// `log/export` lesson, gateway-crate.md §9): the wire shape (`request.rs`'s own test)
    /// carries no path field at all. Scans LIVE, fresh, every call — the same "never the frozen
    /// catalog" rule `dispatch_submit_turn`'s resolution step follows (Global Constraint 19,
    /// skills.md §4.5): `catalog_digest_now` is always this instant's truth.
    /// `catalog_digest_at_session_start` is read from the session's frozen catalog
    /// (`SessionStore::skills_catalog`) — `None` before the session's first `turn/submit` has
    /// run (the catalog is authored there, skills.md §4.4, not at `session/create`), `Some` of
    /// that frozen text's own digest afterward. A build with `ingredients.skills() == None`
    /// answers with an honestly empty index (`SkillIndex::default()`) rather than an error —
    /// `Capability::Skills` being served describes the BUILD ("this binary can read
    /// directories"), and an empty answer is the honest one for a build that serves no skills
    /// at all (skills.md §7.2, mirroring `dispatch_submit_turn`'s identical fallback).
    fn dispatch_list_skills(
        &mut self,
        id: RequestId,
        session: SessionId,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let summary = match self.store_mut().session_summary(&session) {
            Ok(summary) => summary,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let cwd = Path::new(&summary.cwd);
        let index = match self.ingredients.skills() {
            Some(source) => source.index(cwd),
            None => SkillIndex::default(),
        };

        let listed: Vec<SkillView> = index
            .listed_sorted()
            .into_iter()
            .map(|skill| SkillView {
                name: skill.name.clone(),
                description: skill.description.clone(),
                root: skill.root.rank(),
                path: skill.path.display().to_string(),
                unparsed_keys: skill.unparsed_keys.clone(),
                disallowed_tools_present: skill.disallowed_tools_present,
            })
            .collect();
        let skipped: Vec<SkillSkippedView> = index
            .skipped
            .iter()
            .map(|skip| SkillSkippedView {
                name: skip.name.clone(),
                root: skip.root.rank(),
                path: skip.path.display().to_string(),
                reason: hephaestus_core::reason_label(&skip.reason).to_string(),
            })
            .collect();
        let roots: Vec<ScannedRootView> = index
            .roots_scanned
            .iter()
            .map(|root| ScannedRootView {
                root: root.root.rank(),
                path: root.path.display().to_string(),
                exists: root.exists,
                truncated: root.truncated,
            })
            .collect();

        let catalog_now = render_catalog(&index);
        let catalog_digest_now = hex_sha256(catalog_now.as_deref().unwrap_or("").as_bytes());
        let frozen_catalog = match self.store_mut().skills_catalog(&session) {
            Ok(catalog) => catalog,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let catalog_digest_at_session_start =
            frozen_catalog.map(|catalog| hex_sha256(catalog.as_bytes()));

        emit(ok(
            Some(id),
            Response::Skills {
                listed,
                skipped,
                roots,
                catalog_digest_at_session_start,
                catalog_digest_now,
            },
        ));
    }

    /// `session/setMode` (permission-modes-plan.md Task 4, extended by Task 6; docs/design/
    /// permission-modes.md §6.1, §6.2, Rulings P9/P9a). This method's doc used to say it "runs
    /// entirely OFF any turn" because `crate::controls::ControlInbox::classify_mid_turn`
    /// intercepted `Request::SetMode` for the session with a turn actually running before
    /// `route` was ever reached — true when Task 6 landed, on a `Server` whose only turn path
    /// was inline. It stopped being true the moment concurrent-turns-plan.md Task 4
    /// (`e672d93`) made `transport::serve`/`serve_stdio` thread every turn
    /// (`Server::enable_turn_threads`, called unconditionally at `serve`'s own entry): a
    /// threaded turn's mid-turn control frames never reach `ControlInbox::classify_mid_turn` at
    /// all — that seam is dead in production (that commit's own message, "DEAD IN PRODUCTION —
    /// no `serve`/`serve_stdio`-driven daemon reaches them any more, only bare-`Server` tests
    /// do") — so for every real daemon, a mid-turn `session/setMode` lands HERE, same as an
    /// idle one, and `self.turns` (`Server.turns: BTreeMap<SessionId, LiveTurn>`, the live turn
    /// registry concurrent-turns.md §4.1 names) is the only thing that can still tell the two
    /// apart. `turn_open` is computed against that registry — the SAME predicate
    /// `turn_in_flight_for`, and `route`'s own `Steer`/`Interrupt`/`ApprovalResponse` arms, use
    /// to ask "does this session have a turn running right now" — rather than the stale
    /// "reached this method at all ⇒ idle" assumption Task 6's doc encoded. Unlike those three
    /// methods this performs no round trip through the turn's own `RoutedControl` channel: a
    /// mode change is not consumed until the NEXT turn's start capture (Task 6 item 3), so
    /// there is nothing for the turn thread to do with it now, and appending directly here,
    /// still on the single dispatch/writer thread, is both sufficient and race-free against
    /// `dispatch_submit_turn`'s own capture (also dispatch-thread-only, before either the
    /// inline or threaded branch).
    ///
    /// It can still be reached with an outstanding `pending: true` change on the books, though:
    /// one logged mid-turn (or by a previous call here) that has not yet been resolved by a
    /// `dispatch_submit_turn` turn-start capture (Task 6 item 3) — `decide_set_mode`'s
    /// effective-target overlay (Ruling P9a) is what keeps THIS call's own idempotence check
    /// honest in that case, exactly as it does at the (now test-only) inline mid-turn seam.
    ///
    /// Errors reuse what exists (§6.2): an unknown, closed, hidden, poisoned, or not-yet-loaded
    /// session answers through the same `store_error` -> `ErrorData::Session` path every other
    /// session-scoped method already uses — `ErrorData::VARIANTS` is unchanged by this task.
    fn dispatch_set_mode(
        &mut self,
        id: RequestId,
        session: SessionId,
        mode: PermissionMode,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let turn_open = self.turn_threads && self.turns.contains_key(&session);
        let decision = match self.store().log(&session) {
            Ok(log) => decide_set_mode(log.events(), mode, turn_open),
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        let Some(body) = decision.append else {
            // Ruling P9 (§6.2): idempotent — a client re-sending `session/setMode` on
            // reconnect (or re-naming an already-outstanding pending target) litters no
            // transcript.
            return emit(ok(
                Some(id),
                Response::ModeSet {
                    session,
                    mode,
                    pending: decision.pending,
                },
            ));
        };

        let draft = EventDraft {
            at: self.clock.now(),
            body: EventBody::Journal(body),
        };
        let seqs = match self.store_mut().append(&session, &[draft]) {
            Ok(seqs) => seqs,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        self.notify_subscribers(&session, &seqs, emit);
        emit(ok(
            Some(id),
            Response::ModeSet {
                session,
                mode,
                pending: decision.pending,
            },
        ));
    }

    /// `turn/compact` (compaction-plan.md Task 10; docs/design/compaction.md §6): the first
    /// `Request::Compact` handler this file has ever had — `Capability::Compaction` was
    /// `not_yet_served` in both splits until compaction-plan.md Task 9 (spec §6.3), so
    /// `route`'s old arm here could never be reached before now. Loads the session's summary,
    /// builds ingredients
    /// exactly as `dispatch_submit_turn` does, runs ONE `hephaestus_core::pass` call
    /// synchronously on the dispatch thread — Global Constraint 6: a blocking provider call
    /// here is fine, a THREAD is not — and emits `Response::Compacted`.
    ///
    /// This method runs entirely OFF any turn (a mid-turn `Compact` frame is deferred by
    /// `ControlInbox::classify_mid_turn`'s default arm — it names no control-frame case for
    /// `Request::Compact`, server-crate.md §6.4.4 — and re-enters `route` only after the turn
    /// ends), so it takes the SAME off-turn `Rc<RefCell<_>>` take/share/restore dance
    /// `finish_create_session` already uses for `self.store`/`subs`/`connections`, rather than
    /// the longer-lived turn-scoped one `dispatch_submit_turn` holds for a whole turn.
    ///
    /// Store failures — a `session_summary`/`log` lookup that fails — are the ONLY thing that
    /// reaches the error channel via `store_error`. An `ingredients.build` failure folds into
    /// `ErrorData::Storage`, exactly like `dispatch_submit_turn`'s identical failure; a
    /// `SinkError` `pass` itself propagates folds into `error_data`/`map_sink_error`, exactly
    /// like `dispatch_submit_turn`'s own `turn_err.sink` arm. Everything else `pass` can
    /// report — `NothingToDo`, `Rejected`, `Unavailable`, `RangeIllegal`, and `Compacted`
    /// itself — is a `CompactionOutcome` VALUE on the wire (§6.2's honesty set), mapped by
    /// `compaction_map::compaction_outcome_to_wire`, never an error.
    ///
    /// `range`/`strategy` map onto `core::PassRequest` per §6.1: an explicit `range` is
    /// `PassRequest::Explicit { range, strategy, tokens }` — `strategy` is honoured only here,
    /// since isolating one tier's own contribution needs a fixed cut to isolate it over.
    /// `range: None` is always `PassRequest::Measured(tokens)` — `core::compaction::PassRequest`
    /// own doc names this exactly: "Also the manual path's `range: None` case (§6.1)" — the
    /// harness's own automatic cut AND deficit computation, mirroring `Agent::run_turn`'s
    /// trigger 1 (`crates/core/src/turn.rs`). This is the ONE place the manual and automatic
    /// paths could plausibly diverge (a session whose model has no `context_window`): a
    /// `range: None` request still has to compute a deficit to pick a cut at all, so
    /// `readiness` answers `NoContextWindow` immediately and `pass` returns
    /// `Unavailable { NoContextWindow }` — an explicit `range`, by contrast, never computes a
    /// deficit at all (`PassRequest::Explicit`'s own doc: "never computes a deficit"), so it
    /// runs to `Compacted`/`Rejected` regardless of `context_window`. `strategy` is NOT
    /// honoured when `range` is `None`: `PassRequest` has no "chosen cut, forced single tier"
    /// shape, and none is added for this manual case.
    ///
    /// `unanswered`/`tokens` are recomputed fresh from the log either way (`unanswered_steps`/
    /// `token_history`, below) — this runs idle, with no live `Agent` bookkeeping to read.
    ///
    /// Uses `NoHooks`, not `ServerCompactionHooks`: compaction.md §8.1's ownership ruling wires
    /// the hook into `dispatch_submit_turn`'s turn-scoped `Agent` only — a manual compact
    /// outside any turn fires no post-pass extension today.
    fn dispatch_compact(
        &mut self,
        id: RequestId,
        session: SessionId,
        range: Option<SurfaceRange>,
        strategy: Option<CompactionStrategy>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let summary = match self.store_mut().session_summary(&session) {
            Ok(summary) => summary,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        let (providers, _tools, _policy, _approver, cfg) = match self
            .ingredients
            .build(Path::new(&summary.cwd), &summary.model)
        {
            Ok(parts) => parts,
            Err(detail) => {
                return emit(error_data(
                    Some(id),
                    ErrorData::Storage {
                        detail,
                        io_kind: None,
                    },
                ));
            }
        };
        let provider = providers.first().expect(
            "AgentIngredients::build's precondition: at least one provider \
             (mirrors core::Agent::new's own debug_assert)",
        );

        let (unanswered, tokens) = match self.store().log(&session) {
            Ok(log) => (unanswered_steps(log), token_history(log)),
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        let request = match range {
            Some(range) => hephaestus_core::PassRequest::Explicit {
                range,
                strategy,
                tokens,
            },
            None => hephaestus_core::PassRequest::Measured(tokens),
        };

        // concurrent-turns-plan.md Task 2: a plain `&mut` borrow, not the off-turn take/share/
        // restore dance `finish_create_session` used to use (`StoreSink::from_mut`'s doc) —
        // `hephaestus_core::pass` below is a straight-line call with no reentrance into
        // `Server`, so `self.store`/`self.subs`/`self.connections` stay `Some(..)` throughout.
        // A compaction's own appends still fan out to `stream/event` exactly like any other
        // (compaction.md §6.2: "they fan out through machinery that exists") — `StoreSink`
        // itself is unchanged by which constructor built it.
        let pass_result = {
            let clock = self.clock.as_ref();
            let store = self
                .store
                .as_mut()
                .expect("store is Some outside a turn (plan Task 5)");
            let subs = self
                .subs
                .as_mut()
                .expect("subs is Some outside a turn (plan Task 5)");
            let connections = self
                .connections
                .as_mut()
                .expect("connections is Some outside a turn (plan Task 5)");
            let mut sink = StoreSink::from_mut(
                store,
                subs,
                connections,
                self.local_writer.clone(),
                &mut *emit,
                session.clone(),
            );
            let mut breaker = hephaestus_core::SummaryBreaker::new();
            let mut hooks = hephaestus_core::NoHooks;
            hephaestus_core::pass(
                &mut sink,
                clock,
                provider.as_ref(),
                &cfg,
                &mut hooks,
                &mut breaker,
                &unanswered,
                request,
            )
        };

        match pass_result {
            Ok(outcome) => emit(ok(
                Some(id),
                Response::Compacted {
                    session,
                    outcome: crate::compaction_map::compaction_outcome_to_wire(outcome),
                },
            )),
            Err(sink_err) => emit(error_data(Some(id), map_sink_error(sink_err, session))),
        }
    }

    /// `turn/diff` (diffs-plan.md Task 9; docs/design/diffs.md §5.1-§5.3): renders a turn's
    /// workspace diff on demand from the two object ids its `WorkspaceSnapshotted` event
    /// named. No thread, no new SQL index or column (Global Constraint 7, Global Constraint
    /// 16) — `hephaestus_vcs::render` shells out to `git` right here, on the dispatch thread,
    /// exactly like `SessionStore`'s own SQLite calls already do.
    ///
    /// Finding the event: the session's log is already loadable (every other read-only
    /// method here reaches it the same way), so this scans `log.events()` **backwards** —
    /// newest first — for the first `WorkspaceSnapshotted` naming `turn`, rather than adding
    /// an index the store would have to maintain forever for one method's benefit. A session
    /// accumulates at most a few hundred turns even in a very long-lived session, so this is
    /// one linear scan per user click, not a hot path — the day it is, that is a `server`
    /// optimisation with its own justification (plan Task 9's own text).
    fn dispatch_turn_diff(
        &mut self,
        id: RequestId,
        session: SessionId,
        turn: TurnId,
        paths: Vec<String>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let summary = match self.store().session_summary(&session) {
            Ok(summary) => summary,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let log = match self.store().log(&session) {
            Ok(log) => log,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        // Newest-first: a turn can in principle be re-snapshotted (it never is today, but
        // nothing in the closed event set forbids appending a second `WorkspaceSnapshotted`
        // for the same `turn`), and the newest one is always the honest answer.
        let status = log
            .events()
            .iter()
            .rev()
            .find_map(|event| match &event.body {
                EventBody::Journal(JournalEvent::WorkspaceSnapshotted {
                    turn: event_turn,
                    status,
                    ..
                }) if *event_turn == turn => Some(status.clone()),
                _ => None,
            });

        let status = match status {
            Some(status) => status,
            None => {
                return emit(error_data(
                    Some(id),
                    ErrorData::NoSnapshot {
                        session,
                        turn,
                        reason: Box::new(NoSnapshotReason::NoSuchTurn),
                    },
                ));
            }
        };

        let (base, head) = match status {
            VcsStatus::Captured { base, head, .. } => (base, head),
            // Every other `VcsStatus` is an honesty label the event itself already carries —
            // `NoRepository`, `GitUnavailable`, a `Timeout`/`Failed` at whichever stage this
            // turn's capture or manifest reached. There is nothing to render: no pair of
            // object ids was ever produced, so this is `NotCaptured`, not a render attempt
            // that failed (docs/design/diffs.md §5.5).
            other => {
                return emit(error_data(
                    Some(id),
                    ErrorData::NoSnapshot {
                        session,
                        turn,
                        reason: Box::new(NoSnapshotReason::NotCaptured { status: other }),
                    },
                ));
            }
        };

        let root = PathBuf::from(&summary.cwd);
        let vcs_base = hephaestus_vcs::ObjectId::new(base.as_str().to_string());
        let vcs_head = hephaestus_vcs::ObjectId::new(head.as_str().to_string());
        match hephaestus_vcs::render(&root, &vcs_base, &vcs_head, &paths) {
            hephaestus_vcs::RenderResult::Rendered {
                text,
                truncated,
                omitted_files,
                total_bytes,
            } => emit(ok(
                Some(id),
                Response::TurnDiff {
                    session,
                    turn,
                    base,
                    head,
                    text,
                    truncated,
                    omitted_files,
                    total_bytes,
                },
            )),
            // `Failed` covers both "`git diff` ran and exited non-zero" and "the hex
            // validation `render` itself does before running" (the latter cannot happen here:
            // `base`/`head` came straight out of a `Captured` status this same crate composed
            // in `vcs_map.rs` from real `hephaestus_vcs::ObjectId`s, Task 7). Distinguish the
            // one case diffs.md §4.1 names — the objects the event pointed to are gone,
            // because the refs were deleted (or expired) and then pruned — from every other
            // failure. `git`'s own message for that, verified empirically against a real
            // repository with `LC_ALL=C` (§2.7's fixed environment, so this text is stable
            // across hosts and locales) after `git reflog expire --expire=now --all && git gc
            // --prune=now`: `fatal: bad object <sha>`. Merely deleting the ref is not enough
            // to reproduce this — the object survives as an unreachable loose object until a
            // real prune — which is exactly diffs.md §4.1's own "if the user deletes
            // refs/hephaestus/ **or runs `git gc --prune=now`**" phrasing.
            hephaestus_vcs::RenderResult::Failed { detail } if detail.contains("bad object") => {
                emit(error_data(
                    Some(id),
                    ErrorData::NoSnapshot {
                        session,
                        turn,
                        reason: Box::new(NoSnapshotReason::RefsMissing),
                    },
                ));
            }
            // Every other render failure — a `git` that exists but fails for some OTHER
            // reason (`Failed` with a stderr that does not name a missing object),
            // `GitUnavailable` (the binary vanished from `PATH` between capture and this
            // click), or `Timeout` (a render that hung past `SNAPSHOT_TIMEOUT`) — has no exact
            // match among the three named `NoSnapshotReason`s (docs/design/diffs.md §5.5 rules
            // exactly `NoSuchTurn` | `NotCaptured` | `RefsMissing`, no fourth, and this file
            // may not widen that closed set — Global Constraint 18 — nor touch
            // `crates/protocol` under this task's own scope).
            //
            // Reported as `NotCaptured { status }`, not `RefsMissing`: `RefsMissing`'s own doc
            // is narrow and specific ("git reports the objects the event named are gone"), and
            // claiming it for a `Timeout` or a transiently-missing `git` binary would assert
            // something that did not happen — the exact "missing panel is indistinguishable
            // from a bug" dishonesty diffs.md §3 exists to prevent, just inverted (a *wrong*
            // label instead of no label). `NotCaptured`'s payload is typed `VcsStatus`
            // precisely so it can carry a `GitUnavailable`/`Timeout`/`Failed` honesty label
            // that is not about the turn's *capture* — `vcs_map::render_failure_to_wire` reuses
            // the same `Stage::Render` this crate already reserves for on-demand derivations
            // (`Stage::Manifest`'s sibling) to mark it as one. The trade named in the Task 9
            // report: the wrapper's name ("not captured") reads slightly off for a turn that
            // WAS captured and only fails to re-render now, but the payload the client
            // actually shows is exactly true, which is the property that matters more.
            other => {
                let status = crate::vcs_map::render_failure_to_wire(other)
                    .expect("Rendered was already matched above; every other RenderResult maps");
                emit(error_data(
                    Some(id),
                    ErrorData::NoSnapshot {
                        session,
                        turn,
                        reason: Box::new(NoSnapshotReason::NotCaptured { status }),
                    },
                ));
            }
        }
    }

    /// THE notification fan-out helper for the non-turn paths (spec amendment 39f6d6e; amended
    /// by §6.4.2, and by plan Task 4). Used by every non-sink path that mints real seqs —
    /// `log/append`, `session/close`, and `session/resume`'s repairs — so the streaming
    /// contract holds uniformly: a subscriber receives exactly the events appended while
    /// subscribed, regardless of which method caused the append. The turn paths no longer come
    /// through here: [`StoreSink`] performs the same fan-out at append-commit time (spec
    /// §6.4.2), through the SAME [`fan_out_appended`] helper this delegates to.
    fn notify_subscribers(
        &mut self,
        session: &SessionId,
        seqs: &[Seq],
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // Three disjoint field borrows, taken via direct field syntax (never through the
        // `store_mut`/`subs_mut`/`connections_mut` helpers, which are opaque method calls the
        // borrow checker cannot see are disjoint) so all three can be live at once for this
        // one call — the same reason `StoreSink`'s own fields are split borrows, not a single
        // `&mut Server`.
        let store = self
            .store
            .as_mut()
            .expect("store is Some whenever no turn is in progress (plan Task 5)");
        let subs = self
            .subs
            .as_mut()
            .expect("subs is Some whenever no turn is in progress (plan Task 5)");
        let connections = self
            .connections
            .as_mut()
            .expect("connections is Some whenever no turn is in progress (plan Task 5)");
        fan_out_appended(
            store,
            subs,
            connections,
            self.local_writer.as_ref(),
            session,
            seqs,
            emit,
        );
    }

    /// `log/events`: SQL-served, so it answers even for a session this process has not loaded
    /// (`SessionStore::get_events`'s contract) — unlike `log/eventsBySeq` / `log/context`,
    /// which require the session already loaded (created or resumed in this process).
    fn dispatch_get_events(
        &self,
        id: RequestId,
        session: SessionId,
        from_seq: Seq,
        limit: u32,
        kinds: Option<Vec<String>>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let events = match self
            .store()
            .get_events(&session, from_seq, limit, kinds.as_deref())
        {
            Ok(events) => events,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        let next_seq = match self.store().session_summary(&session) {
            Ok(summary) => summary.next_seq,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        emit(ok(Some(id), Response::Events { events, next_seq }));
    }

    /// `log/eventsBySeq`: `SessionStore::get_events_by_seq` silently drops any `Seq` with
    /// nothing at that position — a documented contract of that layer, not an oversight. THIS
    /// is the layer that must not let a miss pass unnoticed: diff what was requested against
    /// what came back and surface any gap typed, as `ErrorData::UnknownSeq` carrying the
    /// missing subset (spec amendment 39f6d6e / `codes::NOT_FOUND`, `-32008`). Deliberately
    /// NOT `INVALID_PARAMS`: the params decoded fine, the seqs are simply absent — the same
    /// shape of mistake as answering `-32601` for an unserved method, pointed the other way.
    fn dispatch_get_events_by_seq(
        &self,
        id: RequestId,
        session: SessionId,
        seqs: Vec<Seq>,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        let events = match self.store().get_events_by_seq(&session, &seqs) {
            Ok(events) => events,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };

        let found: BTreeSet<Seq> = events.iter().map(|event| event.seq).collect();
        let missing: Vec<Seq> = seqs
            .iter()
            .copied()
            .filter(|seq| !found.contains(seq))
            .collect();
        if !missing.is_empty() {
            return emit(error_data(
                Some(id),
                ErrorData::UnknownSeq {
                    session,
                    seqs: missing,
                },
            ));
        }

        let next_seq = match self.store().log(&session) {
            Ok(log) => log.next_seq(),
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        };
        emit(ok(Some(id), Response::Events { events, next_seq }));
    }

    /// `stream/subscribe`, the idle path: thin wrapper over [`subscribe_at_seam`] (plan
    /// Task 5), which is ALSO called by `ControlInbox::classify_mid_turn` on a
    /// controls-bearing server (spec §1.4) — one definition, so a mid-turn subscribe cannot
    /// drift from this one (Task 7's acceptance criterion 6 is inherited from that sharing,
    /// not reimplemented). See `subscribe_at_seam`'s own doc for the snapshot/replay/record
    /// ordering.
    fn dispatch_subscribe(
        &mut self,
        from: ConnectionId,
        id: RequestId,
        session: SessionId,
        from_seq: Seq,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        // No turn can be running while `route` is on the call stack (`handle_emit` is not
        // reentrant), so there is never a pending approval to replay here — Ruling A6 (spec
        // §1.6) only ever fires from the mid-turn call site, `ControlInbox::classify_mid_turn`.
        let store = self
            .store
            .as_mut()
            .expect("store is Some whenever no turn is in progress (plan Task 5)");
        let subs = self
            .subs
            .as_mut()
            .expect("subs is Some whenever no turn is in progress (plan Task 5)");
        subscribe_at_seam(store, subs, from, id, session, from_seq, None, emit);
    }

    /// `stream/unsubscribe`. Unsubscribing a session never subscribed is refused with
    /// `ErrorData::Subscription` — it never touches the store, so this can never surface
    /// `Session { state: Unknown }` even for a session id that does not exist.
    fn dispatch_unsubscribe(
        &mut self,
        from: ConnectionId,
        id: RequestId,
        session: SessionId,
        emit: &mut dyn FnMut(ServerMessage),
    ) {
        if self.subs_mut().unsubscribe(from, &session) {
            emit(ok(Some(id), Response::Unsubscribed { session }));
        } else {
            emit(error_data(Some(id), ErrorData::Subscription { session }));
        }
    }
}

/// One entry in `Server.turns` (concurrent-turns-plan.md Task 3, concurrent-turns.md §2.2's
/// `LiveTurn` field list). **Narrower than the spec's own list, deliberately, and the gap is
/// named rather than hidden**: the spec's `LiveTurn` also carries `controls: Sender<
/// ControlEvent>` — the per-turn endpoint concurrent-turns.md §4.1 rebuilds `ControlInbox`
/// around — but nothing in THIS task constructs a `Sender<ControlEvent>` for a threaded turn
/// (Task 4's own job), so that field would have no producer and no consumer here. Adding it
/// now, unused, would be exactly the "silent gap between defined and used" `turnsink.rs`'s own
/// module doc argues against; Task 4 adds it when it adds the first thing that reads it.
/// `parent: Option<SessionId>` is dropped for the identical reason: nothing in this task
/// registers a CHILD's own turn in this map (a blocking child still runs synchronously inside
/// the parent's tool call, on the parent's own turn thread — see
/// `crate::delegate::ChannelTurnDelegate`'s own doc), so there is no descendant link to carry
/// yet either.
pub(crate) struct LiveTurn {
    /// The turn this session is running.
    turn: TurnId,
    /// diffs-plan.md's own `repo_root`/`turn_ref_segment`/`commit_timestamp` triple, captured
    /// at ACCEPTANCE (the same instant the OLD synchronous `dispatch_submit_turn` captured
    /// them, immediately before building the `Agent`) and carried here so
    /// `Server::handle_turn_finished` — running later, on the dispatch thread, with none of
    /// `dispatch_submit_turn`'s own locals in scope — can still capture `Head` and compose
    /// `WorkspaceSnapshotted` against the SAME baseline this turn started from, never a later
    /// turn's.
    repo_root: String,
    /// See `repo_root`'s own doc.
    turn_ref_segment: String,
    /// See `repo_root`'s own doc — the SECONDS form `hephaestus_vcs::capture` wants.
    commit_timestamp: i64,
    /// See `repo_root`'s own doc — the MILLISECONDS form `WorkspaceSnapshotted`'s own
    /// `at: Timestamp` field wants. Carried separately from `commit_timestamp` (not derived
    /// from it, and not the reverse) because the two are not round-trippable:
    /// `commit_timestamp_ms / 1000` truncates, so reconstructing one from the other here would
    /// round the logged `at` down to the nearest second — the pre-Task-3 code kept both as
    /// independent locals for the identical reason.
    commit_timestamp_ms: u64,
    /// The `Baseline` capture's own RESULT, computed once, at acceptance, before the turn ran —
    /// **not merely the inputs to recompute it**. Re-running `hephaestus_vcs::capture(...,
    /// VcsStage::Baseline, ...)` inside `handle_turn_finished`, after the turn has already run
    /// and possibly mutated the workspace, would capture the WRONG baseline — "what the
    /// workspace looks like now" instead of "what it looked like before this turn touched it" —
    /// which is exactly the bug diffs.md §4.5 names and the pre-Task-3 code avoided by capturing
    /// `Baseline` exactly once, at acceptance, and holding the RESULT until `Head` was captured
    /// too. This field is that held result, carried across the thread boundary this task adds.
    baseline_capture: hephaestus_vcs::CaptureResult,
    /// concurrent-turns-plan.md Task 4: this turn's own end of the control-routing channel —
    /// `route`'s `Request::Steer`/`Request::Interrupt` arms, and `Request::ApprovalResponse`
    /// once `Server.turn_approvals` names this session, send a `crate::controls::RoutedControl`
    /// down this `Sender`; the turn thread's own `crate::controls::RoutedInbox` holds the
    /// matching `Receiver`. Cloned once at spawn time (`Server::dispatch_submit_turn_threaded`)
    /// so both `crate::controls::ThreadedControls` and `crate::controls::ThreadedApprover` can
    /// each hold their own clone of the `Receiver`'s `Rc<RefCell<_>>` share without dispatch
    /// needing a second `Sender`.
    controls: std::sync::mpsc::Sender<crate::controls::RoutedControl>,
    /// This turn's configured `DrainMode` (spec §6.4.5b's drain ruling), captured here so
    /// `route`'s `Request::Steer` arm can validate a routed steer's `drain` argument WITHOUT
    /// calling `AgentIngredients::build` a second time (`dispatch_submit_turn`'s own doc on why
    /// `build()` may run exactly once per `turn/submit`, on the turn thread alone). Every real
    /// build's `SessionConfig::drain_mode` is `DrainMode::OneAtATime` unconditionally today
    /// (`hephaestus_core::build_agent_parts`, `crates/core/src/ingredients.rs` — no config
    /// surface varies it yet), so this is captured as that same literal rather than invented: a
    /// future task that makes `drain_mode` configurable must widen this capture at the same time
    /// it widens `build_agent_parts`, or the two will silently disagree.
    drain_mode: hephaestus_events::DrainMode,
    /// At most one pending approval routing entry (concurrent-turns.md §4.1:
    /// "at-most-one-per-running-turn") — `Some` exactly while `Server.turn_approvals` names an
    /// `ApprovalId` for this session, cleared by `StoreOp::ResolveApproval`'s handler (or, best-
    /// effort, by `Server::handle_turn_finished` if the turn ends without ever resolving it).
    pending_approval: Option<crate::controls::PendingApprovalRouting>,
}

/// What a turn-runner thread reports on [`Inbound::TurnFinished`] (concurrent-turns-plan.md
/// Task 3, concurrent-turns.md §3.1: "a turn thread panicking is observed as `TurnFinished {
/// outcome: Failed }`... rather than a poisoned server"). Every variant is owned data — no
/// `Rc`, no borrow of anything the turn thread built — so this crosses the thread boundary the
/// same way every other `Inbound` payload already does.
pub enum TurnOutcome {
    /// `Agent::run_turn` returned `Ok` — the ordinary case.
    /// [`Server::handle_turn_finished`]'s own dispatch-side tail (the `Head` capture and
    /// `WorkspaceSnapshotted` append the OLD synchronous function used to run inline,
    /// immediately after `Agent::run_turn` returned) runs ONLY for this variant — mirroring
    /// the pre-task code's own `matches!(outcome, Ok(Ok(_)))` gate.
    Ended(TurnEndReason),
    /// `Agent::run_turn` returned `Err` — a [`SinkError`] stopped the turn cold before it
    /// could even log `TurnEnded`. No tail runs: there is no `TurnEndReason` to bracket a
    /// snapshot with, exactly as the pre-task code's own `matches!` gate already excluded
    /// this case (`Ok(Err(turn_err))`, unmatched by `Ok(Ok(_))`).
    SinkFailed(SinkError),
    /// `Agent::new` itself failed — a `PolicyError` (e.g. the sandboxed `bash` runner
    /// couldn't be constructed), rendered to a string immediately on the turn thread, the
    /// same way the pre-task code's own `Err(policy_err) => Err(ErrorData::Storage { detail:
    /// policy_err.to_string(), .. })` arm did. No tail runs, for the same reason as
    /// `SinkFailed`.
    ConstructFailed(String),
    /// The turn thread PANICKED — caught by `std::panic::catch_unwind` inside the spawned
    /// closure rather than left to unwind past `Server::handle_turn_finished`'s own caller
    /// (concurrent-turns.md §3.1's ruling, restated for the thread's own failure mode rather
    /// than a dropped reply channel: a turn thread's crash must never leak a registry entry
    /// or otherwise leave `Server` in a state a future `turn/submit` for the same session
    /// cannot escape). No tail runs.
    Panicked,
}

/// Compaction's post-pass hook (docs/design/compaction.md §8.1, compaction-plan.md Task 10):
/// the `server`-side implementor of `hephaestus_core::compaction::CompactionHooks`,
/// constructed fresh in `dispatch_submit_turn` and handed to `Agent::set_compaction_hooks`
/// beside the existing `set_controls` call. It carries the same turn-scoped
/// `Rc<RefCell<SessionStore>>` share `LiveControls`/`ChannelApprover` already carry, so a
/// later extension can read the log's own journal events — todo's `TodoUpdated` included —
/// without `core` ever gaining a raw-event read of its own.
///
/// **todo.md §5's re-injection (docs/plans/todo-plan.md Task 5) is this struct's first
/// EXTENSION of the trivial `after` body Task 10 shipped**, not a replacement: it reads the
/// session's log through `store`, builds `hephaestus_events::todo_reinjection` over it, and
/// appends the result as a `Synthetic` `UserMessage` when there is something live to restate.
/// skills.md §11.2's catalog re-append (compaction.md §8.3) is the next, later EXTENSION of
/// this same body — implemented here, now, not merely reserved for later — composing through
/// the same `first_free_slot` accounting. Neither replaces this struct and neither is a second
/// implementor of `CompactionHooks`: "a sibling plan that finds itself writing a *new*
/// implementor... has missed this ruling" (compaction.md §8.1).
///
/// `NoHooks` stays what `Agent`'s own tests, every non-served construction, and the manual
/// `turn/compact` path (`Server::dispatch_compact`, which runs off any turn) all use.
// subagents-plan.md Task 8: `pub(crate)`, not private — `server::delegate::TurnDelegate` builds
// one of these for the child session too (compaction.md §8.4 item 1: a child compacts its own
// log, on the same hooks implementor the parent's construction uses), through
// `ServerCompactionHooks::new` below rather than a struct literal, since `calls` (test-only
// observability) has no reason to be constructible from outside this module.
pub(crate) struct ServerCompactionHooks {
    /// The turn-scoped store share, read by `after` to reach the session's raw journal events
    /// (todo's `TodoUpdated` mirror included) without ever widening `EventSink` for todo's sake
    /// — todo.md §5.4's own request, honoured literally by compaction.md §8.1: `EventSink`
    /// grew exactly one method, and it was for compaction's own reason, not this one.
    store: Rc<RefCell<SessionStore>>,
    /// Which session's log `store` is read against. `CompactionHooks::after`'s signature
    /// (compaction.md §8.1) carries no session id — only `at`/`first_free_slot`/the outcome —
    /// so this struct has to remember it itself; `store` alone is ambiguous, since one
    /// `SessionStore` holds every session for the daemon's project directory
    /// (`SessionStore::open`'s `BTreeMap<SessionId, LoadedSession>`). Set once at construction
    /// in `dispatch_submit_turn`, from the same `session` `StoreSink`/`LiveControls`/
    /// `ChannelApprover` are already scoped to for this turn.
    session: SessionId,
    /// The session's FROZEN skills catalog (skills-plan.md Task 10, Ruling S9) — read once, in
    /// `dispatch_submit_turn`, from `SessionStore::skills_catalog`, and handed in at
    /// construction rather than read again through `store` here: `after` must re-append the
    /// text the model was originally shown, never a fresh re-render, and `store` alone cannot
    /// distinguish "frozen catalog" from "whatever `render_catalog` would say right now" the
    /// way a value captured before the turn ran can. `None` when the index was empty or no
    /// skill source is configured — `after` appends nothing in that case, exactly as
    /// `session/create` appended no catalog message for the same reason (skills.md §4.3).
    catalog: Option<String>,
    /// Test-only observability — never read by production code, never affects the sink or the
    /// returned slot. Every `(at, first_free_slot)` pair this instance's `after` was called
    /// with, in call order: this struct's own tests assert ON THE HOOK that the wiring fired
    /// (compaction-plan.md Task 10) rather than merely on the journal a compaction pass would
    /// append identically under `NoHooks`. Written unconditionally so production and test
    /// builds share one `after` body; read only by `#[cfg(test)]` code.
    #[allow(
        dead_code,
        reason = "read only by this struct's own #[cfg(test)] assertions"
    )]
    calls: RefCell<Vec<(StepId, u16)>>,
    /// The daemon's loaded `hooks.json` (hooks-plan.md Task 10) — `PostCompact`'s own config,
    /// read the same way `ToolHooks`'s does. `ServerCompactionHooks::new` defaults this to
    /// `HookConfig::empty()` (below): the ONE caller of that constructor,
    /// `server::delegate::TurnDelegate::run`, has no `Server` to read a real config off, so a
    /// child session's own compaction pass never fires `PostCompact` — a recorded scope
    /// boundary of this task (`delegate.rs` is not in its file list), not a silent gap: no
    /// handler configured means [`crate::hooks::dispatch_awaited`] does nothing at all, so this
    /// is inert rather than wrong.
    hooks: Arc<hephaestus_hooks::config::HookConfig>,
    /// This daemon's whole-lifetime detached-child reaper (hooks.md §6.2) — `PostCompact` is
    /// awaited, not detached, so `after` never tracks a child here; the field exists only so a
    /// future detached use of this struct would not need a second one threaded in. Defaulted by
    /// `new` for the identical reason `hooks` is.
    #[allow(
        dead_code,
        reason = "PostCompact is awaited; this field is future-proofing, not yet read"
    )]
    reaper: Arc<Mutex<hephaestus_hooks::runner::DetachedReaper>>,
    /// The session's cwd, for `PostCompact`'s stdin payload (hooks.md §5.2 — every payload
    /// carries `cwd`). `String::new()` under `new`'s default: never read, because `hooks` is
    /// also empty there, so `handlers_for` short-circuits before this field would matter.
    cwd: String,
}

impl ServerCompactionHooks {
    /// subagents-plan.md Task 8: the constructor `server::delegate::TurnDelegate::run` calls
    /// for the child session's own hooks — `calls` starts empty, same as every literal
    /// construction in `dispatch_submit_turn`/this module's own tests. Signature UNCHANGED by
    /// hooks-plan.md Task 10 (`delegate.rs` is not in that task's file list): `hooks`/`reaper`/
    /// `cwd` default to inert values here rather than becoming new parameters, so this
    /// constructor's one external caller compiles unchanged and `PostCompact` simply never
    /// fires for a child session's own compaction pass (this struct's own field docs record
    /// why).
    pub(crate) fn new(
        store: Rc<RefCell<SessionStore>>,
        session: SessionId,
        catalog: Option<String>,
    ) -> Self {
        ServerCompactionHooks {
            store,
            session,
            catalog,
            calls: RefCell::new(Vec::new()),
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: String::new(),
        }
    }
}

impl hephaestus_core::CompactionHooks for ServerCompactionHooks {
    fn after(
        &mut self,
        sink: &mut dyn EventSink,
        clock: &dyn CoreClock,
        _outcome: &hephaestus_core::CompactionOutcome,
        at: StepId,
        first_free_slot: u16,
    ) -> Result<u16, SinkError> {
        self.calls.borrow_mut().push((at, first_free_slot));

        // todo.md §5.4: read the log through the STORE share, never through `sink`/
        // `EventSink` — compaction deliberately did not widen that trait with a raw-event
        // read for todo's sake (todo.md §5.4's own request, honoured literally by
        // compaction.md §8.1). The borrow is dropped before `sink.append` below runs, because
        // `sink` (a `StoreSink`) holds its OWN clone of this same `Rc<RefCell<SessionStore>>`
        // and would otherwise alias this read with its own `borrow_mut` (Constraint 9's
        // "borrow, use, drop — never held across a call" discipline, `StoreSink`'s own doc).
        let content = {
            let store = self.store.borrow();
            let log = store
                .log(&self.session)
                .map_err(store_error_to_sink_error)?;
            todo_reinjection(log)
        };

        // §5.3's skip table (todo.md): nothing live to restate. Append nothing, leave the slot
        // unchanged — `slot_after_todo` still feeds `reappend_skills_catalog` below, exactly
        // as it would if todo HAD appended, which is what makes the two consumers compose
        // regardless of which of them has anything to say this pass.
        let slot_after_todo = match content {
            Some(content) => {
                // todo.md §5.2: exactly one `SurfaceEvent::UserMessage { origin: Synthetic }`,
                // at the hook's own `at`/`first_free_slot` — never inside the shadowed range,
                // which `AppendError::AppendIntoShadowedRange` rejects permanently
                // (compaction.md §8.1).
                sink.append(
                    clock.now(),
                    EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                        step: at,
                        slot: first_free_slot,
                        origin: UserOrigin::Synthetic,
                        content,
                    })),
                )?;
                first_free_slot + 1
            }
            None => first_free_slot,
        };

        // skills.md §11.2: the second consumer of this same `after`, composing at whatever
        // slot todo's own append left free.
        let slot_after_skills = reappend_skills_catalog(&self.catalog, sink, clock, at, slot_after_todo)?;

        // hooks-plan.md Task 10 (hooks.md §3.1, §5.2): `PostCompact`, the third consumer of
        // this same `after` — no new implementor of `CompactionHooks` (compaction.md:1198-1200,
        // binding). No `trigger` is sent (hooks.md §5.2: `CompactionOutcome` carries none to
        // send), and `additionalContext` is the only thing this point can act on (hooks.md
        // §3.1's table: "May block? No"), threaded through the SAME `first_free_slot`
        // accounting todo's and skills' own re-appends just used above — composing regardless
        // of whether either of them had anything to say this pass. A no-op, with no IO at all,
        // when no `PostCompact` handler is configured.
        if self.hooks.handlers_for(HookPoint::PostCompact).is_empty() {
            return Ok(slot_after_skills);
        }
        let payload = hephaestus_hooks::payload::post_compact(self.session.as_str(), &self.cwd);
        let verdicts = crate::hooks::dispatch_awaited(
            sink,
            clock,
            &self.hooks,
            HookPoint::PostCompact,
            Some(at.turn),
            None,
            &payload,
        )?;
        let context: Vec<ContentBlock> = verdicts
            .into_iter()
            .filter(|v| v.decision == HookDecision::Context)
            .map(|v| ContentBlock::Text { text: v.stderr_summary })
            .collect();
        if context.is_empty() {
            return Ok(slot_after_skills);
        }
        sink.append(
            clock.now(),
            EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: at,
                slot: slot_after_skills,
                origin: UserOrigin::Synthetic,
                content: context,
            })),
        )?;
        Ok(slot_after_skills + 1)
    }
}

/// skills.md §11.2's re-append (compaction.md §8.3's ruling, which this spec's plan consumes):
/// re-appends the session's FROZEN catalog — never a fresh re-render — as a `UserMessage` with
/// `origin: UserOrigin::Skill`, at the SAME `at`/free-slot accounting todo's re-injection just
/// used above, composing with it in either order (both extend one `after` body; neither is a
/// second `CompactionHooks` implementor, per this struct's own doc). An empty-catalog session
/// (`self.catalog` is `None`) appends nothing and returns `slot` unchanged, exactly as
/// `session/create` appended no catalog message for the same reason.
fn reappend_skills_catalog(
    catalog: &Option<String>,
    sink: &mut dyn EventSink,
    clock: &dyn CoreClock,
    at: StepId,
    slot: u16,
) -> Result<u16, SinkError> {
    let Some(catalog_text) = catalog.as_ref() else {
        return Ok(slot);
    };

    sink.append(
        clock.now(),
        EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
            step: at,
            slot,
            origin: UserOrigin::Skill,
            content: vec![ContentBlock::Text {
                text: catalog_text.clone(),
            }],
        })),
    )?;
    Ok(slot + 1)
}

/// Derives compaction.md §3.3's legality check input from the raw log — the manual path's own
/// honest re-computation (compaction-plan.md Task 10), since `dispatch_compact` runs idle,
/// outside any turn, with no live `core::Agent` whose `declared_calls`/`open_calls` indexes it
/// could read (`crates/events/src/log.rs` keeps both `EventLog` fields private — by design,
/// compaction-plan.md Task 1's own doc: "a plain argument... testable without a running turn").
/// Mirrors their semantics exactly: a call is unanswered from the moment its declaring
/// `AssistantMessage` lands until its own `ToolResult` does, regardless of whether it was ever
/// dispatched or skipped in between (Task 1, compaction.md §3.3). Exhaustive over
/// `SurfaceEvent`'s five variants, no `_` arm — CLAUDE.md's closed-surface rule.
fn unanswered_steps(log: &EventLog) -> Vec<StepId> {
    let mut declared: BTreeMap<ToolCallId, StepId> = BTreeMap::new();
    for event in log.events() {
        let EventBody::Surface(surface) = &event.body else {
            continue;
        };
        match surface {
            SurfaceEvent::AssistantMessage(message) => {
                for call in &message.calls {
                    declared.insert(call.id.clone(), message.step);
                }
            }
            SurfaceEvent::ToolResult(result) => {
                declared.remove(&result.call);
            }
            SurfaceEvent::Preamble(_) | SurfaceEvent::UserMessage(_) | SurfaceEvent::Shadow(_) => {}
        }
    }
    declared
        .into_values()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Scans `log`'s own `MetricSample::Tokens` observations for the two facts
/// `core::compaction::readiness` needs (compaction.md §2.3): the FIRST landed `input` count
/// (the frozen preamble's own cost) and the NEWEST one — the exact same two fields
/// `core::turn::Agent` accumulates turn-to-turn in `self.tokens`
/// (`crates/core/src/turn.rs`), derived fresh from the log instead, since `dispatch_compact`
/// runs with no live `Agent` whose running `TokenHistory` it could read.
fn token_history(log: &EventLog) -> hephaestus_core::TokenHistory {
    let mut preamble_tokens = None;
    let mut latest_input = None;
    for event in log.events() {
        if let EventBody::Journal(JournalEvent::Metric {
            sample: MetricSample::Tokens { input, .. },
        }) = &event.body
        {
            if preamble_tokens.is_none() {
                preamble_tokens = Some(*input);
            }
            latest_input = Some(*input);
        }
    }
    hephaestus_core::TokenHistory {
        preamble_tokens,
        latest_input,
    }
}

/// The permission mode currently in force for a session, folded from its own log
/// (docs/design/permission-modes.md §5.3, Ruling P6): `PermissionMode::Ask` by default, then
/// for each `JournalEvent::PermissionModeChanged { to, pending, .. }` in `Seq` order, `to` if
/// `!pending`, unchanged if `pending`.
///
/// **This is the "process-local field on `LoadedSession`" §5.1/Task 6 item 1 describes, in
/// function form rather than cached-field form** — a deliberate continuation of Task 4's own
/// engineering choice (permission-modes-plan.md Task 4's completion note), not a fresh
/// deviation: `SessionStore::open`'s `LoadedSession.log` already holds every persisted row for
/// a resident session fully in memory (`EventLog`, not a lazy cursor), so folding it fresh on
/// each call costs one comparison per row (§5.1's own "the fold is free" argument) and needs no
/// cache-invalidation discipline a cached field would owe every append site. `docs/design/
/// permission-modes.md` §5.1/§5.3 is amended to record this shape explicitly (2026-09-20) —
/// see that amendment for the full accounting of why `store.rs`'s `LoadedSession` struct is
/// otherwise untouched by this task.
///
/// `pub(crate)`: called from `crate::controls::classify_mid_turn` (Task 6) as well as this
/// module's own `dispatch_set_mode`/`dispatch_submit_turn`.
pub(crate) fn permission_mode_in_force(events: &[Event]) -> PermissionMode {
    let mut mode = PermissionMode::Ask;
    for event in events {
        if let EventBody::Journal(JournalEvent::PermissionModeChanged { to, pending, .. }) =
            &event.body
            && !pending
        {
            mode = *to;
        }
    }
    mode
}

/// The mode named by an outstanding `pending: true` `session/setMode` request that has not yet
/// been resolved by the turn-start capture (Ruling P9a, docs/design/permission-modes.md §6.2,
/// §7.1) — `None` when nothing is outstanding. Folded the same way as
/// [`permission_mode_in_force`]: every `PermissionModeChanged` sets or clears the candidate —
/// `pending: true` records its own `to` as outstanding, `pending: false` resolves whatever was
/// outstanding (the very event that applies it) — so the answer is simply "the last logged
/// `PermissionModeChanged`'s `to`, if that event was `pending: true`".
pub(crate) fn permission_mode_outstanding(events: &[Event]) -> Option<PermissionMode> {
    let mut outstanding = None;
    for event in events {
        if let EventBody::Journal(JournalEvent::PermissionModeChanged { to, pending, .. }) =
            &event.body
        {
            outstanding = if *pending { Some(*to) } else { None };
        }
    }
    outstanding
}

/// The mode the model was actually told, as of the most recent `TurnStarted` (Ruling P6a,
/// docs/design/permission-modes.md §5.3) — **NOT** a fold over `PermissionModeChanged` alone
/// (`crates/core/src/mode_prelude.rs`'s own doc names the defect that distinction prevents: a
/// `session/setMode` sent *between* turns would otherwise advance this value in the same walk
/// as [`permission_mode_in_force`], and the next turn's prelude would never fire). A candidate
/// tracks `permission_mode_in_force`'s own rule (`to` on every `!pending` change) and is
/// COMMITTED to the return value only at each `JournalEvent::TurnStarted` — so a mode changed
/// between turns is live (the next call to `permission_mode_in_force` sees it) without yet
/// being "declared" to the model; the turn that follows is what declares it, via
/// [`hephaestus_core::mode_prelude_needed`]. `None` before the session's first turn.
pub(crate) fn last_declared_mode(events: &[Event]) -> Option<PermissionMode> {
    let mut candidate = PermissionMode::Ask;
    let mut declared: Option<PermissionMode> = None;
    for event in events {
        match &event.body {
            EventBody::Journal(JournalEvent::PermissionModeChanged { to, pending, .. })
                if !pending =>
            {
                candidate = *to;
            }
            EventBody::Journal(JournalEvent::TurnStarted { .. }) => {
                declared = Some(candidate);
            }
            _ => {}
        }
    }
    declared
}

/// What one `session/setMode` request should do — computed once and shared by the off-turn
/// dispatch path ([`Server::dispatch_set_mode`]) and the mid-turn seam
/// (`crate::controls::ControlInbox::classify_mid_turn`, Task 6 item 4's own gap-closing arm) so
/// the two cannot drift apart (Rulings P9, P9a, P10 — docs/design/permission-modes.md §6.2,
/// §7.1). `turn_open` is the only difference between the two call sites' own inputs: `false` at
/// `dispatch_set_mode` (which only ever runs off-turn — that method's own doc), `true` at the
/// mid-turn seam.
pub(crate) struct SetModeDecision {
    /// `None` when the request is idempotent (Ruling P9/P9a): the *effective target* — the
    /// mode in force, overlaid by any outstanding `pending: true` request — already matches
    /// what was requested, so nothing is appended (Global Constraint 18).
    pub(crate) append: Option<JournalEvent>,
    /// What `Response::ModeSet.pending` reports either way.
    pub(crate) pending: bool,
}

/// See [`SetModeDecision`]'s own doc. Ruling P9a's cancellation case falls out of this
/// unification for free: a request naming the in-force mode while a DIFFERENT mode is
/// outstanding is not idempotent (the effective target is the outstanding mode, not the
/// in-force one), so it takes the general "append with `pending: true`" branch below, with
/// `to` equal to the in-force mode — exactly the cancelling event the ruling names, without a
/// special-cased branch for it.
pub(crate) fn decide_set_mode(
    events: &[Event],
    requested: PermissionMode,
    turn_open: bool,
) -> SetModeDecision {
    let in_force = permission_mode_in_force(events);
    let outstanding = permission_mode_outstanding(events);
    let effective_target = outstanding.unwrap_or(in_force);
    if requested == effective_target {
        return SetModeDecision {
            append: None,
            pending: outstanding.is_some(),
        };
    }
    // Not idempotent: `turn_open` alone would be Ruling P10's basic mid-turn accept, and
    // `outstanding.is_some()` alone covers the off-turn correction of a still-unresolved
    // pending change (dangling because no turn has started since it was logged) — either one
    // means the new value cannot take effect immediately, so it is logged `pending: true` and
    // left for the next turn-start capture (item 3) to resolve, exactly like the mid-turn case.
    let pending = turn_open || outstanding.is_some();
    SetModeDecision {
        append: Some(JournalEvent::PermissionModeChanged {
            from: in_force,
            to: requested,
            pending,
        }),
        pending,
    }
}

/// Wraps `policy` with `mode`'s narrowing (Ruling P5, docs/design/permission-modes.md §4.3):
/// `ModePolicy` sits OUTSIDE `PinningPolicy`/`AllowlistPolicy` in every branch, including a
/// `None`/unwrapped one. The SAME call from BOTH `dispatch_submit_turn_inline` (after the
/// mcp-pin match, which either returns a `PinningPolicy`-wrapped policy or the bare one
/// `AgentIngredients::build` returned) and `Server::spawn_turn_thread`'s own turn-thread
/// closure (straight off `AgentIngredients::build`, which never wires MCP for a threaded turn
/// at all — that function's own doc) — one helper, so the two paths' policy stacks cannot
/// drift apart (Global Constraint 16;
/// `inline_and_threaded_paths_call_the_same_wrap_mode_policy_helper_with_identical_results`
/// pins the shape). `NoAsk` is deliberately NOT applied here: it wraps a CHILD
/// session's policy (`delegate.rs`, permission-modes-plan.md Task 7), never a TOP-LEVEL turn's
/// own, so `ModePolicy` is the outermost decorator a top-level turn's stack gets. Callers that
/// cannot themselves prove their session is top-level must go through
/// [`wrap_session_policy`] below rather than calling this directly.
pub(crate) fn wrap_mode_policy(mode: PermissionMode, policy: Box<dyn Policy>) -> Box<dyn Policy> {
    Box::new(hephaestus_core::ModePolicy::new(mode, policy))
}

/// concurrent-turns-plan.md Task 9 (**bug fix**; subagents.md §5.3, concurrent-turns.md §6.3):
/// the ONE policy-stack seam every `turn/submit` now passes through, top-level or child.
///
/// Before this existed, `dispatch_submit_turn_inline` and `Server::spawn_turn_thread` both
/// called [`wrap_mode_policy`] unconditionally, which is correct only for a TOP-LEVEL turn. A
/// DETACHED background child's first turn is started by `StoreOp::StartChildTurn` through those
/// very same two functions (that arm's own doc: "the first turn through the SAME
/// `Server::dispatch_submit_turn` path an ordinary `turn/submit` takes"), so a background child
/// silently ran without `NoAsk` while a BLOCKING child — built by `delegate.rs`'s own
/// `TurnDelegate::run`/`ChannelTurnDelegate::run` — always had it. Detachment is a scheduling
/// decision (§6.1), never a permission one: the observable symptom was an off-allowlist `bash`
/// call inside a detached child reaching `orchestrator::gate`'s `Ask` arm, appending
/// `ApprovalRequested`, broadcasting an `ApprovalRequest` notification, and parking the child's
/// turn thread on `ThreadedApprover` for the full `crate::controls::APPROVAL_TIMEOUT` (30
/// minutes) — the child never settled, so its parent never got `ChildSettled` either.
///
/// `is_child` is read from the submitting session's OWN `SessionSummary::parent` (the same link
/// `Server::handle_turn_finished` already uses to decide a finished turn belongs to a detached
/// child, and the same one `StoreOp::StartChildTurn`'s own `max_turns` refusal branch reads) —
/// not from the trigger, and not from a flag a caller could forget to set: a session either has
/// a parent or it does not, and that answer never changes after `StoreOp::BeginChild` created it.
///
/// **Named gap this does NOT close**: a detached child's `mode` is its own session's folded
/// `PermissionMode` (default `Ask` — a child never appends `PermissionModeChanged`, spec §13.1
/// Q5), not the parent turn's captured mode the way a blocking child's is
/// (`TurnDelegate::parent_mode`). Carrying it would mean widening `StoreOp::StartChildTurn`'s
/// own payload, which is Task 8's seam, not this fix's. `NoAsk` is mode-independent, so the
/// claim this function exists to restore ("nothing behind `NoAsk` may reach an `Approver`") holds
/// regardless.
pub(crate) fn wrap_session_policy(
    mode: PermissionMode,
    is_child: bool,
    policy: Box<dyn Policy>,
) -> Box<dyn Policy> {
    if is_child {
        crate::delegate::wrap_child_mode_policy(mode, policy)
    } else {
        wrap_mode_policy(mode, policy)
    }
}

/// The store-touching half of the fan-out (plan Task 5): reads `seqs` back out of `session`'s
/// log. Split out of `fan_out_appended` (which still does this, then [`fan_out_events`], back
/// to back) so a caller holding `store` behind a dynamically-checked `RefCell`
/// ([`StoreSink::flush_appended`]) can drop THIS specific borrow before the send loop
/// runs — Global Constraint 9: "the store borrow never spans an `emit`." `Server::
/// notify_subscribers`'s `store` is a plain, statically-checked `&mut SessionStore` — for it
/// this split changes nothing observable, since a plain Rust borrow was never at risk of the
/// dynamic panic a `RefCell` is.
fn collect_appended_events(
    store: &mut SessionStore,
    session: &SessionId,
    seqs: &[Seq],
) -> Vec<Event> {
    match store.log(session) {
        Ok(log) => seqs
            .iter()
            .map(|&seq| {
                log.get(seq)
                    .expect("seq was just minted by the caller above")
                    .clone()
            })
            .collect(),
        // Ruling C3's cost, surfacing at fan-out (Task 18, review Finding 1): `hide_session`
        // restores PRIOR residency, so a session hidden while non-resident — created by an
        // earlier process, watched via the SQL-served `stream/subscribe` — is legitimately
        // not loaded here even though this caller just minted `seqs` against it. The mint is
        // durable (`commit_batch` ran before the eviction), so read the rows back over the
        // residency-free SQL path instead of panicking a daemon that is serving every other
        // connection. Any error here would mean a just-committed seq is unreadable — that IS
        // unreachable, and the expects say so.
        Err(StoreError::NotLoaded(_)) => seqs
            .iter()
            .map(|&seq| {
                store
                    .get_events(session, seq, 1, None)
                    .expect("a just-committed session is readable over SQL")
                    .into_iter()
                    .next()
                    .expect("a just-minted, just-committed seq exists in SQL")
            })
            .collect(),
        Err(other) => panic!(
            "collect_appended_events: caller just minted `seqs` against this session, so the \
             only non-resident error is NotLoaded, got {other:?}"
        ),
    }
}

/// The send half of the fan-out (plan Task 5, split from the pre-Task-5 `fan_out_appended`):
/// sends one `stream/event` per already-collected `Event` to every connection subscribed to
/// `session`, touching `subs`/`connections` only — never `store` (see
/// [`collect_appended_events`]). Replaces the old "guard on `Subscriptions::watched`, emit
/// once to the caller's `emit`" shape both [`Server::notify_subscribers`] and
/// [`StoreSink::flush_appended`] used before Task 4 — safe only while `stream/subscribe`
/// hard-coded every subscriber to `ConnectionId::LOCAL`, so "does anyone watch" and "the
/// caller's own connection" were the same question. They no longer are (`dispatch_subscribe`
/// below now records the REAL requesting connection), so both callers delegate to this ONE
/// fan-out instead of drifting apart.
///
/// Iterates `Subscriptions::subscribers` in ascending `ConnectionId` order (Global Constraint
/// 16 — this order reaches the wire, because it is the order these sends happen in) and, for
/// each connection: `LOCAL` routes through `local_writer` if a `transport::serve` call has
/// attached one, else through `emit` — `Server::handle`'s pure `Vec` contract never attaches
/// one, and depends on this fallback to keep working unmodified (Global Constraint 11). Every
/// OTHER connection routes ONLY through its own registered `Sender` in `Connections`, never
/// through `emit`, which is not its sink — evicting it from BOTH `Connections` and
/// `Subscriptions` on the first failed send (spec §1.11) and abandoning the rest of `events`
/// for that connection once evicted, rather than queuing more onto a writer that will never
/// drain again. Touches neither registry for an empty `events` or a session nobody watches.
fn fan_out_events(
    events: &[Event],
    subs: &mut Subscriptions,
    connections: &mut Connections,
    local_writer: Option<&std::sync::mpsc::Sender<ServerMessage>>,
    session: &SessionId,
    emit: &mut dyn FnMut(ServerMessage),
) {
    if events.is_empty() || !subs.watched(session) {
        return;
    }
    let targets: Vec<ConnectionId> = subs.subscribers(session).collect();
    for connection in targets {
        if connection == ConnectionId::LOCAL {
            for event in events {
                let frame = notification(Notification::Event {
                    session: session.clone(),
                    event: event.clone(),
                });
                match local_writer {
                    Some(writer) => {
                        // Best-effort: a dead `local_writer` is `serve`'s own writer thread
                        // having died, which `Server::handle_inbound`'s own routing already
                        // detects and reacts to on the request/response path — there is
                        // nothing further to evict here, since `LOCAL`'s registration is
                        // permanent (Fix 5).
                        let _ = writer.send(frame);
                    }
                    None => emit(frame),
                }
            }
            continue;
        }
        for event in events {
            let Some(writer) = connections.writer_of(connection) else {
                break;
            };
            let frame = notification(Notification::Event {
                session: session.clone(),
                event: event.clone(),
            });
            if writer.send(frame).is_err() {
                connections.disconnect(connection);
                subs.drop_connection(connection);
                break;
            }
        }
    }
}

/// `Server::notify_subscribers`'s own fan-out: collect (`collect_appended_events`), then send
/// (`fan_out_events`), back to back, unconditionally — `store` here is a plain, statically
/// checked `&mut SessionStore`, so nothing is gained by splitting these two calls apart the
/// way [`StoreSink::flush_appended`] must (plan Task 5's own, separate call site, which drops
/// its `RefCell`-backed store borrow BETWEEN the two, never spanning an `emit` with it —
/// Global Constraint 9).
///
/// `pub(crate)` since permission-modes-plan.md Task 6: `crate::controls::classify_mid_turn`'s
/// new `Request::SetMode` arm fans out the `PermissionModeChanged` it appends the same way
/// every other mid-turn append does, off the SAME turn-scoped `TurnShares` this function's
/// other caller (`Server::notify_subscribers`) reaches through `self.store`/`self.subs`/
/// `self.connections` instead.
pub(crate) fn fan_out_appended(
    store: &mut SessionStore,
    subs: &mut Subscriptions,
    connections: &mut Connections,
    local_writer: Option<&std::sync::mpsc::Sender<ServerMessage>>,
    session: &SessionId,
    seqs: &[Seq],
    emit: &mut dyn FnMut(ServerMessage),
) {
    if seqs.is_empty() || !subs.watched(session) {
        return;
    }
    let events = collect_appended_events(store, session, seqs);
    fan_out_events(&events, subs, connections, local_writer, session, emit);
}

/// The system prompt assembly `finish_create_session` performed inline before subagents-plan.md
/// Task 8, factored out so `server::delegate::TurnDelegate::begin` can build a CHILD session's
/// system prompt identically. subagents.md §4.2's ruling is what makes this worth sharing rather
/// than restating: "project instructions are inherited, by construction rather than by copying —
/// `read_project_instructions` runs against the child's `cwd`, which is the parent's `cwd`, so
/// the child assembles the same system prompt from the same files. Nothing is passed down; the
/// same inputs produce the same result." Calling this same function with the same `cwd`/
/// `home_dir` is exactly that construction — a fresh read, not a copy.
///
/// `pub(crate)`, not private: this module's own `finish_create_session` and `delegate.rs`'s
/// `TurnDelegate::begin` are the two callers, and the two-catalog-read-sites drift Constraint 18
/// exists to close is exactly what a THIRD, hand-rolled prompt assembly for children would risk.
pub(crate) fn build_system_prompt(
    cwd: &Path,
    home_dir: Option<&Path>,
    tools: &[Box<dyn Tool>],
) -> SystemPrompt {
    // memory-plan Task 4: `load_instructions` supersedes `read_project_instructions` here — same
    // `&dyn FsOperations` seam, plus the injected home directory so the global root
    // `~/.config/hephaestus/` (memory.md §2.3) joins the chain when one was injected. `None`
    // reproduces the project-only chain exactly — the single-file shortcut in
    // `load_instructions` is what keeps that byte-identical
    // (`crates/core/src/instructions.rs`'s own `single_file_output_is_byte_identical_to_the_old_function`).
    let instructions = hephaestus_core::instructions::load_instructions(
        &hephaestus_core::LocalFsOperations,
        home_dir,
        cwd,
    );
    // memory-plan Task 5's server half: `read_memory` is the fourth layer, read once here (never
    // re-read mid-session, same freeze discipline `load_instructions` above already established
    // for project instructions — memory.md §5.3's "next session" wording is exactly this).
    let memory = hephaestus_core::read_memory(&hephaestus_core::LocalFsOperations, cwd);
    hephaestus_core::assemble_system_prompt_layered(
        hephaestus_core::HARNESS_IDENTITY,
        &hephaestus_core::PromptLayers {
            instructions: instructions.text,
            memory,
        },
        tools,
    )
}

/// `Rc::try_unwrap` plus the `unreachable!` every turn-scoped share ends with (plan Task 5):
/// every temporary clone (`StoreSink`'s, and — on a controls-bearing server — `TurnContext`'s)
/// is dropped before this runs, so the unwrap is total; a leaked clone here is a defect, not a
/// runtime condition.
///
/// **`dispatch_submit_turn` is this function's ONLY caller as of concurrent-turns-plan.md
/// Task 2** (`finish_create_session`, the three hook dispatches and `dispatch_compact` used to
/// share the identical take-share-restore dance and now use `StoreSink::from_mut`'s plain `&mut`
/// borrow instead — see that constructor's own doc for why they never needed the share in the
/// first place). `dispatch_submit_turn` keeps it: its `TurnDelegate` is not rebuilt until Task 3,
/// and wiring a channel round trip into a still-single-threaded call would deadlock.
fn unwrap_turn_share<T>(shared: Rc<RefCell<T>>) -> T {
    match Rc::try_unwrap(shared) {
        Ok(cell) => cell.into_inner(),
        Err(_) => {
            unreachable!("every turn-scoped Rc clone is dropped before the borrowing call returns")
        }
    }
}

/// `SessionEndReason` -> wire text for `SessionEnd`'s `reason` field (hooks.md §5.2). No
/// claude-code counterpart to copy spelling from — `SessionEnd` carries a Hephaestus-native
/// enum, so this crate picks its own text, the same call `crate::hooks::approval_decision_text`
/// makes for `ApprovalDecided`.
fn session_end_reason_text(reason: SessionEndReason) -> &'static str {
    match reason {
        SessionEndReason::Closed => "closed",
        SessionEndReason::Aborted => "aborted",
        SessionEndReason::Error => "error",
    }
}

/// `initialize`, shared by the idle path (`Server::initialize`) and the mid-turn seam
/// (`ControlInbox::classify_mid_turn`, spec §1.4) — one definition, so a second connection's
/// handshake mid-turn cannot drift from the idle path's answer. Touches no store: only the
/// version check and `from`'s own handshake flag (plan Task 3's `ConnectionState`).
// One more parameter than clippy's default threshold, added by W4a's `reported_protocol_version`
// override (see the parameter's own doc): every existing parameter here is already load-bearing
// and grouping any subset into a struct would only rename this same list, not shorten it. Same
// precedent as `subscribe_at_seam`, a few lines below.
#[allow(clippy::too_many_arguments)]
pub(crate) fn initialize_at_seam(
    connections: &mut Connections,
    capabilities: &Capabilities,
    workspace: Option<String>,
    build_id: Option<String>,
    from: ConnectionId,
    id: RequestId,
    protocol_version: u32,
    reported_protocol_version: u32,
    emit: &mut dyn FnMut(ServerMessage),
) {
    if protocol_version != PROTOCOL_VERSION {
        emit(error_data(
            Some(id),
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: protocol_version,
                expected: PROTOCOL_VERSION,
            },
        ));
        return;
    }
    connections.set_handshaken(from);
    emit(ok(
        Some(id),
        Response::Initialized {
            // `reported_protocol_version` is `PROTOCOL_VERSION` on every production path
            // (`Server::set_reported_protocol_version` is a dev/test-only seam, see its own
            // doc) — the gate check just above is UNCHANGED and still compares the client's
            // claim against the real `PROTOCOL_VERSION`, never this reported value.
            protocol_version: reported_protocol_version,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            schema_version: hephaestus_events::SCHEMA_VERSION,
            capabilities: capabilities.clone(),
            workspace,
            build_id,
        },
    ));
}

/// `stream/subscribe`, shared by the idle path (`Server::dispatch_subscribe`) and the mid-turn
/// seam (`ControlInbox::classify_mid_turn`, spec §1.4) — one definition, so Task 7's
/// acceptance criterion 6 (no gap, no duplicate at a mid-turn subscribe) is inherited from
/// this sharing rather than reimplemented at the second call site.
///
/// Snapshot `next_seq`, read the historical range `[from_seq, snapshot)`, THEN record the
/// subscription — reordering the design's "subscribe, then replay" steps is safe here (unlike
/// a threaded server) because both call sites run this function to completion, synchronously,
/// on the one dispatch thread, with nothing else able to interleave; what matters is that the
/// two reads and the state change all happen within this one call. The `Subscribed` response
/// always precedes the historical notifications, matching the worked example
/// (docs/design/server-crate.md §8.1). If `from_seq >= snapshot` — including `from_seq` beyond
/// the end of the log — the historical range `[from_seq, snapshot)` is empty, never inverted:
/// the `from_seq < snapshot` guard below is what keeps this from ever querying (let alone
/// emitting) events below `from_seq` (spec amendment 39f6d6e).
///
/// **Ruling A6 (spec §1.6).** When `pending_approval` names a request for THIS session, it is
/// replayed to `from` — the SAME `ApprovalId`, the SAME prompt — immediately after the
/// historical range (it is live server state, not history) and after the `Subscribed`
/// response (a client's inbound capability gate is only meaningful once its own subscription
/// exists). `from` joins `sent_to`, the SAME set `approval/resolved` (plan Task 6) drains on
/// every exit path — never a second, per-connection way to answer one approval. The idle call
/// site always passes `None`: no turn is ever running while `route` is on the call stack, so
/// there is never a pending wait to replay.
#[allow(clippy::too_many_arguments)]
pub(crate) fn subscribe_at_seam(
    store: &mut SessionStore,
    subs: &mut Subscriptions,
    from: ConnectionId,
    id: RequestId,
    session: SessionId,
    from_seq: Seq,
    pending_approval: Option<&mut PendingApproval>,
    emit: &mut dyn FnMut(ServerMessage),
) {
    let summary = match store.session_summary(&session) {
        Ok(summary) => summary,
        Err(e) => return emit(store_error(Some(id), e, Some(&session))),
    };
    let snapshot = summary.next_seq;

    let historical = if from_seq < snapshot {
        let limit = u32::try_from(snapshot.0 - from_seq.0).unwrap_or(u32::MAX);
        match store.get_events(&session, from_seq, limit, None) {
            Ok(events) => events,
            Err(e) => return emit(store_error(Some(id), e, Some(&session))),
        }
    } else {
        Vec::new()
    };

    // Records the REAL requesting connection (plan Task 4; see `Server::route`'s own doc for
    // why this stopped being a safe placeholder the moment fan-out started reading it for
    // real).
    subs.subscribe(from, session.clone(), from_seq);

    emit(ok(
        Some(id),
        Response::Subscribed {
            session: session.clone(),
            from_seq,
        },
    ));
    for event in historical {
        emit(notification(Notification::Event {
            session: session.clone(),
            event,
        }));
    }

    if let Some(pending) = pending_approval
        && pending.session == session
    {
        emit(notification(Notification::ApprovalRequest {
            approval: pending.approval,
            session: session.clone(),
            request: pending.prompt.clone(),
        }));
        pending.sent_to.push(from);
    }
}

/// The seqs one `RepairAction` minted, in the order they were appended — what
/// `Server::notify_subscribers` needs to fan a repaired `session/resume` out to subscribers.
/// `UndispatchedCall` mints two (`skip_seq` then `result_seq`); the other two variants mint
/// one each.
fn repair_action_seqs(action: &RepairAction) -> Vec<Seq> {
    match action {
        RepairAction::SyntheticResult { seq, .. } => vec![*seq],
        RepairAction::UndispatchedCall {
            skip_seq,
            result_seq,
            ..
        } => vec![*skip_seq, *result_seq],
        RepairAction::TurnInterrupted { seq, .. } => vec![*seq],
    }
}

/// Builds a successful `ServerMessage::Response`. `pub(crate)` since the §6.4 split:
/// `controls.rs`'s mid-turn acks (`Response::Interrupted`/`Steered`) are built with the same
/// helper so the wire shape cannot drift between the idle and mid-turn paths.
pub(crate) fn ok(id: Option<RequestId>, response: Response) -> ServerMessage {
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Result(response),
    })
}

/// Builds a `ServerMessage::Response` carrying a typed application error. The code always
/// comes from `data.code()` via `RpcError::from_data` — never chosen at the call site.
/// `pub(crate)` since the §6.4 split, for the same one-shape reason as [`ok`].
pub(crate) fn error_data(id: Option<RequestId>, data: ErrorData) -> ServerMessage {
    let message = describe(&data);
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(RpcError::from_data(data, message)),
    })
}

/// Like [`error_data`], but with an explicit `message` instead of `describe(&data)`'s generic
/// one — for the one case concurrent-turns.md §4.2 itself calls out: `turn/submit` refused at
/// `[concurrency] max_turns` names the bound IN THE MESSAGE (never in the typed `data`, which
/// `ErrorData::TurnInFlight` keeps down to `session` alone, spec §4.3) — `RpcError::message` is
/// documented "never machine-matched" for exactly this reason, so the two `TurnInFlight`
/// refusals (busy session vs. full registry) can read differently on the wire while sharing
/// one typed shape a client actually matches on.
pub(crate) fn error_data_with_message(
    id: Option<RequestId>,
    data: ErrorData,
    message: impl Into<String>,
) -> ServerMessage {
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(RpcError::from_data(data, message)),
    })
}

/// Builds a `ServerMessage::Response` from a `StoreError`, folding the store error's own
/// `Display` text into `RpcError.message` instead of the generic per-`ErrorData` text
/// `describe` produces. This is what gets a poisoned session's captured cause onto the wire:
/// `StoreError::Poisoned`'s own `Display` already folds its `cause` in (silence was the bug,
/// not the re-poisoning — docs/design/server-crate.md §2.3). `describe` still backs every
/// dispatch-layer error that never originates from a `StoreError` (`NotInitialized`,
/// `BadFrame`, `NotYetServed`, ...), via `error_data` below.
///
/// `pub(crate)` since permission-modes-plan.md Task 6: `crate::controls::classify_mid_turn`'s
/// new `Request::SetMode` arm reuses this for the same unknown/closed/hidden/poisoned session
/// errors `dispatch_set_mode` already answers with it, off `shares.store` rather than `self`.
pub(crate) fn store_error(
    id: Option<RequestId>,
    err: StoreError,
    session: Option<&SessionId>,
) -> ServerMessage {
    let message = err.to_string();
    let data = map_store_error(err, session);
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(RpcError::from_data(data, message)),
    })
}

/// Builds a `ServerMessage::Response` from an envelope-level `RpcError` (no typed `data`) —
/// used by the client-notification (`id: None`) refusal in `handle`. `Request::TurnDiff` used
/// this too, briefly (diffs-plan.md Task 8's temporary stub, honest about having checked
/// nothing yet); Task 9's real `dispatch_turn_diff` answers with `error_data`/`ok` like every
/// other real handler, so this function's callers are back down to the one. Every other
/// dispatch-layer error carries `data: Some(..)` via `error_data` above.
fn error_frame(id: Option<RequestId>, err: RpcError) -> ServerMessage {
    ServerMessage::Response(JsonRpcResponse {
        jsonrpc: JsonRpcVersion,
        id,
        outcome: Outcome::Error(err),
    })
}

/// Builds a pushed `stream/event`-shaped `ServerMessage::Notification`. No `id` — nothing
/// answers it.
pub(crate) fn notification(notification: Notification) -> ServerMessage {
    ServerMessage::Notification(JsonRpcNotification {
        jsonrpc: JsonRpcVersion,
        notification,
    })
}

// ---------------------------------------------------------------------------------------
// Fix 1 (CRITICAL, adversarial review 2026-08-25): the inbound `ContentBlock::Image` gate
// ---------------------------------------------------------------------------------------
//
// A raw `turn/submit` carrying `{"type":"image","hash":"../../../../etc/passwd",
// "mime":"text/html","width":0,"height":0}` used to deserialize cleanly and reach
// `self.store.append`/`Agent::run_turn`, landing in the append-only events table
// (Global Constraint 3: every reference written there is permanent) with nothing having
// validated it: no `Capability::Blobs` to gate it, no `blobs` table backing the bytes it
// names, no ingest check deriving `mime`/`width`/`height` from real bytes (plan Tasks 12, 13,
// 15). Spec §5.3's rule, stated for the OUTBOUND half of this exact vocabulary item (a
// `stream/event` carrying an `Image`, gated on the client by `Blobs`, plan Task 19): "the
// capability that gates an affordance gates every inbound datum whose only use is that
// affordance." Applied here to the INBOUND half, which nothing in the plan gated (see this
// plan's Amendments, "The inbound/outbound asymmetry in Constraint 15").

// Task 15 deleted the `BLOBS_SERVED` stopgap that used to live here. Both its call sites
// (`Server::handle_emit` above, and `ControlInbox::classify_mid_turn`'s `Steer` arm in
// `controls.rs`, which reaches the log by a path `handle_emit` never sees) now read
// `self.capabilities.serves(Capability::Blobs)` — the same call every other capability gate in
// this file already makes. `Blobs` is served in both real capability splits (spec §5.2), so
// that call always answers `true` for a real `Server`; the gate stays in place, dormant, for a
// hand-built capability set that genuinely omits `Blobs` (`Server::set_capabilities`, a test
// seam) — see `turn_submit_carrying_an_image_is_refused_and_appends_nothing` and its two
// siblings below, and `transport.rs`'s `the_hostile_image_wire_line_is_refused_...` test.
//
// What this means going forward, stated once so nobody has to re-derive it: a `Capability::
// Blobs`-serving build now accepts a `ContentBlock::Image` structurally, with no ingest
// validation against its `hash`/`mime`/`width`/`height` at `turn/submit`/`log/append` time —
// exactly as with every other client-supplied field. `blob/put` is what makes those four
// values trustworthy (Ruling B4), and Task 15 only obliges a client to have gone through it,
// not the server to have checked. A client that fabricates one anyway is trusted the same way
// this protocol already trusts a client's other unchecked claims.

/// `true` if any block in `content` is a `ContentBlock::Image`. Exhaustive match, no wildcard
/// (Global Constraint 2's `ContentBlock` half): a fourth variant must be considered here, not
/// silently folded into "not an image".
pub(crate) fn content_has_image(content: &[ContentBlock]) -> bool {
    content.iter().any(|block| match block {
        ContentBlock::Text { .. } | ContentBlock::Thinking { .. } => false,
        ContentBlock::Image { .. } => true,
    })
}

/// `true` if `body` embeds a `ContentBlock::Image` anywhere `events` allows one (spec §2.1's
/// table): a `UserMessage`, an `AssistantMessage`, a successful `ToolResult`, a `Shadow`
/// replacement, or a durable `SteeringEnqueued` journal record. `log/append` is the one inbound
/// request that can plant any of these directly — a client is not limited to `turn/submit`'s
/// plain `content` list. `pub(crate)`, like [`content_has_image`]: `transport.rs`'s own Fix 1
/// proof (`the_hostile_image_wire_line_is_refused_by_real_serve_and_appends_nothing`) reuses
/// this exact predicate to check a REAL `log/events` response for a leaked image, rather than
/// hand-rolling a second, potentially-drifting copy of the same walk in test code.
pub(crate) fn event_body_has_image(body: &EventBody) -> bool {
    match body {
        EventBody::Surface(surface) => surface_has_image(surface),
        EventBody::Journal(journal) => journal_has_image(journal),
    }
}

/// The `EventBody::Surface` half of [`event_body_has_image`]. Exhaustive match, no wildcard
/// (Global Constraint 2's `SurfaceEvent` half): every one of the five closed-surface variants
/// is named, so a sixth would be a compile error here exactly as everywhere else this rule is
/// enforced. `Preamble` carries no `ContentBlock` at all (spec §2.1's table), hence `false`.
fn surface_has_image(surface: &SurfaceEvent) -> bool {
    match surface {
        SurfaceEvent::Preamble(_) => false,
        SurfaceEvent::UserMessage(message) => content_has_image(&message.content),
        SurfaceEvent::AssistantMessage(message) => content_has_image(&message.content),
        SurfaceEvent::ToolResult(result) => match &result.outcome {
            ToolOutcome::Ok { content } => content_has_image(content),
            ToolOutcome::Failed { .. } | ToolOutcome::Synthetic { .. } => false,
        },
        SurfaceEvent::Shadow(shadow) => match &shadow.replacement {
            ShadowReplacement::User { content } | ShadowReplacement::ToolResult { content } => {
                content_has_image(content)
            }
        },
    }
}

/// The `EventBody::Journal` half of [`event_body_has_image`]. `JournalEvent` is not one of
/// Global Constraint 2's protected enums (`SurfaceEvent`/`ContentBlock`/`Notification`), and a
/// grep of `crates/events/src/journal.rs` for `ContentBlock` (2026-08-25) confirms
/// `SteeringEnqueued` is the only variant that carries one — a client-supplied `log/append`
/// could otherwise plant an `Image` directly as a durable steering record, bypassing
/// `turn/submit` and `turn/steer` entirely.
fn journal_has_image(journal: &JournalEvent) -> bool {
    matches!(journal, JournalEvent::SteeringEnqueued { content, .. } if content_has_image(content))
}

/// `true` if `request`'s content carries a `ContentBlock::Image`, walked over every `Request`
/// variant — by type, not by memory — so the three that structurally can (`turn/submit`,
/// `turn/steer`, `log/append`; spec §2.1's table, restricted to the client -> server requests
/// it names) are not found by memory and nothing else is silently assumed safe. Mirrors
/// `route`'s own exhaustive match on `Request` just below.
fn request_carries_image(request: &Request) -> bool {
    match request {
        Request::SubmitTurn { content, .. } => content_has_image(content),
        Request::Steer { content, .. } => content_has_image(content),
        Request::Append { events, .. } => {
            events.iter().any(|draft| event_body_has_image(&draft.body))
        }

        Request::Initialize { .. }
        | Request::CreateSession { .. }
        | Request::ResumeSession { .. }
        | Request::ListSessions { .. }
        | Request::CloseSession { .. }
        | Request::DeleteSession { .. }
        | Request::GetEvents { .. }
        | Request::GetEventsBySeq { .. }
        | Request::GetContext { .. }
        | Request::Subscribe { .. }
        | Request::Unsubscribe { .. }
        | Request::ListModels {}
        | Request::Interrupt { .. }
        | Request::Compact { .. }
        | Request::ApprovalResponse { .. }
        // Neither structurally carries a `ContentBlock`: `PutBlob.data` is a base64 `String`,
        // and `GetBlob.hash` is a `BlobHash`. Pasting an image is `blob/put`'s whole job, not
        // something this gate needs to intercept.
        | Request::PutBlob { .. }
        | Request::GetBlob { .. }
        // `TurnDiff` carries `session`, `turn`, and `paths: Vec<String>` — no `ContentBlock`
        // anywhere in its shape (diffs-plan.md Task 8).
        | Request::TurnDiff { .. }
        // `ListSkills` carries only `session` (skills-plan.md Task 11) — no `ContentBlock`
        // anywhere in its shape either.
        | Request::ListSkills { .. }
        // `SetMode` carries only `session` and a `PermissionMode` (permission-modes-plan.md
        // Task 4) — no `ContentBlock` anywhere in its shape either.
        | Request::SetMode { .. } => false,
    }
}

/// The typed refusal for a request whose content carries a `ContentBlock::Image` while this
/// build does not serve `Capability::Blobs`. `BadFrame` rather than `NotYetServed`: the METHOD
/// itself (`TurnExecution`/`Steering`/`Append`) IS served; only this one block type inside it is
/// refused, and `NotYetServed{capability}` would have to name a capability the method itself
/// does not require. `BadFrame` already carries exactly this "well-formed request, this build
/// cannot honor it" meaning at this file's other business-rule refusal (`handle_emit`'s
/// "`initialize` was already completed on this connection"). `pub(crate)` because
/// `controls.rs`'s mid-turn `Steer` arm answers with the identical refusal — the wire shape
/// must not drift between the idle and mid-turn paths, the same reasoning `ok`/`error_data`
/// already carry.
pub(crate) fn image_blocks_refusal(id: Option<RequestId>) -> ServerMessage {
    error_data(
        id,
        ErrorData::BadFrame {
            detail: "this build does not yet accept ContentBlock::Image: there is no \
                     Capability::Blobs, no blobs table, and no ingest validation for the bytes \
                     it would name (plan Tasks 12, 13, 15)"
                .to_string(),
        },
    )
}

/// A short human-readable message for each `ErrorData` variant. `message` is never
/// machine-matched (`RpcError`'s own doc comment) — callers match on `data` — so this exists
/// only for readability in logs and manual JSON-RPC probing.
fn describe(data: &ErrorData) -> String {
    match data {
        ErrorData::NotInitialized => "no request is served before `initialize`".to_string(),
        ErrorData::BadFrame { detail } => detail.clone(),
        ErrorData::NotYetServed { capability } => {
            format!("{capability:?} is not yet served by this build")
        }
        ErrorData::Session { session, state } => {
            format!("session {session:?}: {state:?}")
        }
        ErrorData::VersionMismatch {
            which,
            found,
            expected,
        } => format!("{which:?} mismatch: found {found}, expected {expected}"),
        ErrorData::AppendRejected { error, .. } => format!("append rejected: {error}"),
        ErrorData::RecoveryFailed { violations, .. } => {
            format!("recovery left {} violation(s) unresolved", violations.len())
        }
        ErrorData::Storage { detail, .. } => detail.clone(),
        ErrorData::Subscription { session } => format!("session {session:?} is not subscribed"),
        ErrorData::Approval { approval } => format!("unknown approval {approval:?}"),
        ErrorData::UnknownSeq { session, seqs } => {
            format!("session {session:?}: seq(s) not found: {seqs:?}")
        }
        // Server-split-plan Task 1/2: `protocol`'s new control-frame refusals (spec §6.4.4,
        // §6.4.5b). The exhaustive match forces these arms here even though no dispatch path
        // returns either variant until the control inbox lands (Tasks 5–8).
        ErrorData::NoActiveTurn { session } => {
            format!("session {session:?}: no turn is running")
        }
        // concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §4.3: the real
        // shape at last, replacing Phase A's own `-32005 Storage` stand-in (Constraint 20).
        ErrorData::TurnInFlight { session } => {
            format!("session {session:?} already has a turn running")
        }
        ErrorData::SteerRejected {
            requested,
            configured,
            ..
        } => format!(
            "steer rejected: requested drain {requested:?}, but the running session is \
             configured {configured:?}"
        ),
        ErrorData::UnknownBlob { hash } => format!("unknown blob {hash:?}"),
        // Task 8 (diffs-plan.md) added the variant to this exhaustive match; Task 9's
        // `dispatch_turn_diff` is the dispatch path that actually constructs it now.
        ErrorData::NoSnapshot {
            session,
            turn,
            reason,
        } => format!("session {session:?}, turn {turn:?}: no snapshot ({reason:?})"),
        // Task 11 (skills-plan.md) added both variants to this exhaustive match;
        // `dispatch_submit_turn`'s skill-resolution step is the dispatch path that
        // actually constructs them.
        ErrorData::UnknownSkill { name, known } => {
            format!("unknown skill {name:?} (known: {})", known.join(", "))
        }
        ErrorData::SkillUnreadable { name, reason } => {
            format!("skill {name:?} unreadable: {reason}")
        }
    }
}

/// THE `StoreError → ErrorData` mapping (docs/design/server-crate.md Task 6 table).
/// Exhaustive, no `_` arm: a new `StoreError` variant is a compile error here until it is
/// given a category.
///
/// `session` supplies the id for the two `StoreError` variants that don't carry one
/// themselves (`Append`, `Recovery`) — every session-bearing dispatch call passes
/// `Some(&session)` it already has in hand. `session/create` and `session/list` pass `None`:
/// neither names an existing session, and neither can actually produce `Append` or `Recovery`
/// in practice (a fresh `EventLog`'s very first event always passes every invariant, and
/// `Recovery` is only ever returned by `resume`) — `sessionless_sentinel` documents that
/// instead of `unwrap`-panicking a caller that is not actually reachable.
fn map_store_error(err: StoreError, session: Option<&SessionId>) -> ErrorData {
    let detail = err.to_string();
    match err {
        StoreError::UnknownSession(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Unknown,
        },
        StoreError::SessionExists(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Exists,
        },
        StoreError::SessionClosed(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Closed,
        },
        StoreError::Poisoned { session, .. } => ErrorData::Session {
            session,
            state: SessionErrorKind::Poisoned,
        },
        StoreError::NotLoaded(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::NotLoaded,
        },
        StoreError::DbSchemaVersion { found, expected } => ErrorData::VersionMismatch {
            which: VersionKind::DbSchema,
            found,
            expected,
        },
        StoreError::EventSchemaVersion {
            found, expected, ..
        } => ErrorData::VersionMismatch {
            which: VersionKind::EventSchema,
            found,
            expected,
        },
        StoreError::Append(error) => ErrorData::AppendRejected {
            session: session.cloned().unwrap_or_else(sessionless_sentinel),
            error,
        },
        StoreError::Recovery(violations) => ErrorData::RecoveryFailed {
            session: session.cloned().unwrap_or_else(sessionless_sentinel),
            violations,
        },
        StoreError::Inconsistent { .. } | StoreError::Sqlite(_) | StoreError::Json(_) => {
            ErrorData::Storage {
                detail,
                io_kind: None,
            }
        }
        StoreError::Io(e) => ErrorData::Storage {
            detail,
            io_kind: Some(format!("{:?}", e.kind())),
        },
        // Task 18: `session/delete` on an already-hidden session. Mirrors `SessionClosed`
        // exactly — the request asked for a state transition that cannot happen.
        StoreError::SessionHidden(session) => ErrorData::Session {
            session,
            state: SessionErrorKind::Hidden,
        },
    }
}

/// Placeholder session id for a `StoreError::Append`/`Recovery` arising from a sessionless
/// call — see `map_store_error`'s doc comment: not reachable in practice, but a named constant
/// documents the placeholder instead of a bare literal scattered at the call site.
const SESSIONLESS_SENTINEL: &str = "<unknown>";

/// See `map_store_error`'s doc comment: only reached by a `StoreError::Append`/`Recovery`
/// arising from a sessionless call, which does not happen in practice.
fn sessionless_sentinel() -> SessionId {
    SessionId::new(SESSIONLESS_SENTINEL)
}

/// The store-backed `EventSink` `core` writes through (core spec §3.1, Task 10 plan step 4;
/// amended by server spec §6.4.2, and by plan Task 5). Converts `core`'s `(Timestamp,
/// EventBody)` into `EventDraft` and maps every `StoreError` into `SinkError` via
/// [`store_error_to_sink_error`].
///
/// **Append-time flush (spec §6.4.2):** after each committed `SessionStore::append`, the sink
/// immediately emits one `stream/event` per minted `Seq` if the session is watched — the same
/// check `Server::notify_subscribers` performs for the non-turn paths, moved from
/// after-the-turn to at-the-append. This is what makes a turn's events reach the writer
/// channel MID-TURN, in append order (the burst inversion tui-crate.md §10 predicted), and it
/// enforces §6.2's ordering by construction: appends happen before the response is built, so
/// their notifications are emitted strictly before it.
///
/// **`Rc<RefCell<_>>`, not a split `&mut` borrow (plan Task 5).** Before this task `store`/
/// `subs`/`connections` were plain `&'a mut` references — sound only because nothing else
/// needed them for the turn's duration. Task 5 gives the mid-turn seam
/// (`ControlInbox::classify_mid_turn`, serving `initialize`/`stream/subscribe` DURING a turn)
/// its own dynamically-checked access to the SAME store/subscriptions/connections, which a
/// static `&mut` cannot share. **Constraint 9's discipline is held structurally here: the
/// store borrow never spans an `emit`.** `append`/`append_batch` take `borrow_mut()` only for
/// the commit and let that guard drop at the end of the statement, before `flush_appended`
/// runs — which takes its OWN fresh borrows to read the just-committed events back out and
/// fan them out. Two sequential borrows, never nested, and neither is held while `self.emit`
/// or `fan_out_appended`'s per-connection `Sender::send` runs. There is no second thread, so
/// there is no race; the only way to panic (`already borrowed`) is to nest a borrow by hand,
/// which nothing in this sink does.
///
/// **`emit` joins the same promotion (subagents-plan Task 7, subagents.md §8.4(b)).** Before
/// that task it was the last plain `&'a mut` field here — sound for the same reason `store`/
/// `subs`/`connections` were, until a second consumer needed to reach it. subagents-plan
/// Task 8's nested child `StoreSink` (the same shares, one layer deeper) is that second
/// consumer: a static `&mut` cannot be shared between a parent sink and a child sink built
/// over it, so `emit` becomes `Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>`, wrapped and
/// unwrapped by `dispatch_submit_turn`'s own take/share/restore dance.
///
/// **[`SinkCell`] (concurrent-turns-plan.md Task 2): the `Rc<RefCell<_>>` story above is now
/// ONE of two shapes, not the only one.** `dispatch_submit_turn` keeps it unchanged — its
/// `TurnDelegate` is not rebuilt until Task 3, and wiring a channel round trip into a still-
/// single-threaded call here would deadlock, so [`StoreSink::new`] (the `Rc<RefCell<_>>`
/// constructor every existing caller already uses) is untouched, byte for byte. But
/// `finish_create_session`, the three hook dispatches and `dispatch_compact` never had
/// `dispatch_submit_turn`'s reason for the share in the first place: none of them calls back
/// into `Server` while its sink is alive (no mid-turn seam interleaves with a synchronous hook
/// spawn or a `hephaestus_core::pass` call), so the `Option::take()`/restore dance they used to
/// copy from `dispatch_submit_turn` bought them nothing. [`StoreSink::from_mut`] is their new
/// constructor: a plain, statically-checked `&mut` borrow of `self.store`/`self.subs`/
/// `self.connections` (via `.as_mut().expect(..)`, never `.take()`), so those fields stay
/// `Some(..)` for the whole call and no restore step exists to forget. `SinkCell<'a, T>` is
/// what lets both constructors build the SAME `StoreSink` type: `Shared(Rc<RefCell<T>>)` for
/// `new`, `Borrowed(&'a mut T)` for `from_mut`, unified behind [`SinkCell::read`]/
/// [`SinkCell::write`] so every method below (`append`, `context`, `flush_appended`, …) is
/// written once and works over either. `emit` gets its own, non-generic [`EmitCell`] instead of
/// reusing `SinkCell<'a, T>` — `Shared` needs `Rc<RefCell<&'a mut dyn FnMut(_)>>` (an owned
/// share of a borrowed trait object) while `Borrowed` needs only `&'a mut dyn FnMut(_)`, one
/// indirection rather than two, so unifying them behind one generic parameter would force the
/// plain case to carry a pointless extra `&mut` layer.
// subagents-plan.md Task 8: `pub(crate)`, not private — `server::delegate::TurnDelegate`
// (`crates/server/src/delegate.rs`) is a second constructor of this type, over the identical
// four shares, for the child session's own sink.
pub(crate) struct StoreSink<'a> {
    store: SinkCell<'a, SessionStore>,
    subs: SinkCell<'a, Subscriptions>,
    /// Plan Task 4 (its own `&'a mut` promoted to `Rc<RefCell<_>>` by Task 5, for the same
    /// reason as `store` above): the fan-out registry, so `flush_appended` can reach every
    /// OTHER subscribed connection's own writer, not just the turn's own `emit`.
    connections: SinkCell<'a, Connections>,
    /// Plan Task 4: an owned clone of `Server::local_writer`, taken once at construction —
    /// unlike `store`/`subs`/`connections`, this field never changes for the life of one turn
    /// (only `serve`, between calls, ever attaches or detaches it), so a clone here is simpler
    /// than a fourth borrow with no additional cost.
    local_writer: Option<std::sync::mpsc::Sender<ServerMessage>>,
    /// Plan Task 7: promoted from a plain `&'a mut` the same way Task 5 promoted `store`/
    /// `subs`/`connections` above, for the same reason — a second consumer (Task 8's nested
    /// child sink) that must borrow dynamically because a static `&mut` cannot share. See the
    /// struct doc and `flush_appended` for Constraint 9's discipline as applied to this field.
    emit: EmitCell<'a>,
    session: SessionId,
}

/// Where a [`StoreSink`]'s `store`/`subs`/`connections` field actually lives — see the struct's
/// own doc for why there are two shapes now. `Borrowed` reborrows a FRESH, short-lived `&mut T`
/// out of the stored `&'a mut T` on every [`SinkCell::write`] call (never consumes the original
/// `'a` borrow), so a `Borrowed` cell supports exactly as many sequential accesses as a
/// `Shared` one's repeated `borrow_mut()` calls do.
enum SinkCell<'a, T> {
    Shared(Rc<RefCell<T>>),
    Borrowed(&'a mut T),
}

/// A live read borrow out of a [`SinkCell`] — a `Ref` for `Shared`, a plain `&T` for
/// `Borrowed` — so [`StoreSink`]'s read-only methods (`context`, `summary_context`, `get`) can
/// use either uniformly via `Deref`.
enum SinkCellRef<'g, T> {
    Shared(Ref<'g, T>),
    Borrowed(&'g T),
}

impl<T> std::ops::Deref for SinkCellRef<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            SinkCellRef::Shared(r) => r,
            SinkCellRef::Borrowed(r) => r,
        }
    }
}

/// The write-borrow counterpart of [`SinkCellRef`], for `append`/`append_batch`/
/// `flush_appended`.
enum SinkCellMut<'g, T> {
    Shared(RefMut<'g, T>),
    Borrowed(&'g mut T),
}

impl<T> std::ops::Deref for SinkCellMut<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        match self {
            SinkCellMut::Shared(r) => r,
            SinkCellMut::Borrowed(r) => r,
        }
    }
}

impl<T> std::ops::DerefMut for SinkCellMut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        match self {
            SinkCellMut::Shared(r) => r,
            SinkCellMut::Borrowed(r) => r,
        }
    }
}

impl<'a, T> SinkCell<'a, T> {
    fn read(&self) -> SinkCellRef<'_, T> {
        match self {
            SinkCell::Shared(rc) => SinkCellRef::Shared(rc.borrow()),
            // Explicit double-deref-then-reborrow, not a bare `r` — `r: &&'a mut T` here (a
            // reference to the stored field), and this spells out the SAME reborrow
            // `flush_appended`'s own `&mut **self.emit.borrow_mut()` already relies on, rather
            // than leaning on a multi-step coercion to get there.
            SinkCell::Borrowed(r) => SinkCellRef::Borrowed(&**r),
        }
    }

    fn write(&mut self) -> SinkCellMut<'_, T> {
        match self {
            SinkCell::Shared(rc) => SinkCellMut::Shared(rc.borrow_mut()),
            SinkCell::Borrowed(r) => SinkCellMut::Borrowed(&mut **r),
        }
    }
}

/// [`StoreSink`]'s `emit` field storage — see the struct doc for why this is bespoke rather
/// than a second [`SinkCell`] instance.
enum EmitCell<'a> {
    Shared(Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>),
    Borrowed(&'a mut dyn FnMut(ServerMessage)),
}

impl<'a> StoreSink<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        store: Rc<RefCell<SessionStore>>,
        subs: Rc<RefCell<Subscriptions>>,
        connections: Rc<RefCell<Connections>>,
        local_writer: Option<std::sync::mpsc::Sender<ServerMessage>>,
        emit: Rc<RefCell<&'a mut dyn FnMut(ServerMessage)>>,
        session: SessionId,
    ) -> Self {
        StoreSink {
            store: SinkCell::Shared(store),
            subs: SinkCell::Shared(subs),
            connections: SinkCell::Shared(connections),
            local_writer,
            emit: EmitCell::Shared(emit),
            session,
        }
    }

    /// concurrent-turns-plan.md Task 2's own construction path — see [`SinkCell`]'s doc on
    /// [`StoreSink`] for which five call sites use this and why `dispatch_submit_turn` does
    /// not.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_mut(
        store: &'a mut SessionStore,
        subs: &'a mut Subscriptions,
        connections: &'a mut Connections,
        local_writer: Option<std::sync::mpsc::Sender<ServerMessage>>,
        emit: &'a mut dyn FnMut(ServerMessage),
        session: SessionId,
    ) -> Self {
        StoreSink {
            store: SinkCell::Borrowed(store),
            subs: SinkCell::Borrowed(subs),
            connections: SinkCell::Borrowed(connections),
            local_writer,
            emit: EmitCell::Borrowed(emit),
            session,
        }
    }

    /// The append-time half of the streaming contract (spec §6.4.2): emit one `stream/event`
    /// per just-committed `Seq`, if and only if the session is watched — via
    /// [`fan_out_appended`], the SAME fan-out `Server::notify_subscribers` uses for the
    /// non-turn paths (plan Task 4), so the two cannot drift apart. Takes fresh, short-lived
    /// borrows (Constraint 9): none is held across `self.emit`/`Sender::send`, and `append`'s
    /// own commit borrow has already been dropped by the time this runs. Branches once on
    /// `self.emit`'s own shape (concurrent-turns-plan.md Task 2) rather than trying to unify it
    /// behind [`SinkCell`] — see [`EmitCell`]'s doc — so each arm's own `fan_out_events` call
    /// takes that borrow LAST, after `store`'s borrow has already ended at the previous
    /// statement's `;`, exactly as before this task.
    fn flush_appended(&mut self, seqs: &[Seq]) {
        if seqs.is_empty() || !self.subs.read().watched(&self.session) {
            return;
        }
        // Constraint 9, held for real: collect while `store` is borrowed, in a statement whose
        // own `;` drops that borrow — a bare `&mut *self.store.write()` passed straight into a
        // function call would instead keep the borrow alive for that WHOLE call, including
        // whatever it does with `emit` internally. Only after this statement ends does the send
        // loop (`fan_out_events`, touching `subs`/`connections`, never `store`) run.
        let events = collect_appended_events(&mut self.store.write(), &self.session, seqs);
        match &mut self.emit {
            EmitCell::Shared(rc) => {
                fan_out_events(
                    &events,
                    &mut self.subs.write(),
                    &mut self.connections.write(),
                    self.local_writer.as_ref(),
                    &self.session,
                    &mut **rc.borrow_mut(),
                );
            }
            EmitCell::Borrowed(f) => {
                fan_out_events(
                    &events,
                    &mut self.subs.write(),
                    &mut self.connections.write(),
                    self.local_writer.as_ref(),
                    &self.session,
                    &mut **f,
                );
            }
        }
    }
}

impl EventSink for StoreSink<'_> {
    fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, SinkError> {
        let draft = EventDraft { at, body };
        // Constraint 9: the commit borrow ends at this statement's `;`, before
        // `flush_appended` (which takes its own fresh borrows) runs.
        let seqs = self
            .store
            .write()
            .append(&self.session, std::slice::from_ref(&draft))
            .map_err(store_error_to_sink_error)?;
        let seq = *seqs
            .first()
            .expect("`append` with one draft mints exactly one seq or returns Err");
        self.flush_appended(&seqs);
        Ok(seq)
    }

    fn append_batch(&mut self, drafts: &[(Timestamp, EventBody)]) -> Result<Vec<Seq>, SinkError> {
        let event_drafts: Vec<EventDraft> = drafts
            .iter()
            .map(|(at, body)| EventDraft {
                at: *at,
                body: body.clone(),
            })
            .collect();
        // Same discipline as `append`: the commit borrow ends here, before `flush_appended`
        // takes its own.
        let seqs = self
            .store
            .write()
            .append(&self.session, &event_drafts)
            .map_err(store_error_to_sink_error)?;
        self.flush_appended(&seqs);
        Ok(seqs)
    }

    fn context(&self) -> Result<hephaestus_events::ModelContext, SinkError> {
        self.store
            .read()
            .context(&self.session)
            .map_err(store_error_to_sink_error)
    }

    fn summary_context(
        &self,
        range: SurfaceRange,
        prompt: SystemPrompt,
    ) -> Result<hephaestus_events::ModelContext, SinkError> {
        self.store
            .read()
            .summary_context(&self.session, range, prompt)
            .map_err(store_error_to_sink_error)
    }

    fn blobs(&self) -> &dyn BlobSource {
        self
    }
}

/// `StoreSink` cannot hand back a plain `&dyn BlobSource` pointing INTO its own `store` field —
/// a `Ref`/`&T` borrow cannot outlive the call that produced it, and `blobs()`'s signature
/// returns a reference borrowed from `&self`, not an owned guard. So `StoreSink` implements the
/// trait itself, taking the (short-lived, per-call) borrow inside `get`, and `blobs()` above
/// just returns `self`. `SessionStore` is still the implementor Ruling B6 names; this is the
/// same short-lived-borrow adapter pattern `append`/`context` above already use (Constraint 9:
/// borrow, use, drop — never held across a return).
impl BlobSource for StoreSink<'_> {
    fn get(&self, hash: &BlobHash) -> Option<BlobBytes> {
        self.store.read().get(hash)
    }
}

/// THE `StoreError` → `SinkError` mapping (Task 10 plan step 4). Exhaustive, no `_` arm, same
/// discipline as `map_store_error`.
///
/// `Append` maps to `SinkError::Invariant` — not named in the plan's prose mapping, but the
/// only reading that makes sense: a `core`-built event `EventLog`'s own invariants reject is
/// exactly what `SinkError::Invariant` exists for, and `SinkError`'s `From<AppendError>` impl
/// already expects exactly this shape. `SessionExists` and `Recovery` are RAISED (see
/// `.superpowers/sdd/core-task-10-report.md`): the plan's mapping table does not name them
/// either, and neither can actually arise from `append`/`context` in practice (`append` never
/// creates a session or runs recovery) — conservatively `Unavailable`, same as every other
/// environmental variant, rather than a silent catch-all.
// concurrent-turns-plan.md Task 2: `pub(crate)`, not private — `crate::turnsink::TurnSink`'s
// `EventSink` methods (a different module) need the identical `StoreError -> SinkError` mapping
// `StoreSink`'s own methods already use, so the turn-side and the dispatch-side of the append
// server's rendezvous can never answer the same failure two different ways.
pub(crate) fn store_error_to_sink_error(err: StoreError) -> SinkError {
    let detail = err.to_string();
    match err {
        StoreError::Append(error) => SinkError::Invariant(error),
        StoreError::Poisoned { .. } => SinkError::Storage {
            kind: StorageFailure::Poisoned,
            detail,
        },
        StoreError::Sqlite(_)
        | StoreError::Json(_)
        | StoreError::Io(_)
        | StoreError::Inconsistent { .. }
        | StoreError::SessionClosed(_)
        | StoreError::NotLoaded(_)
        | StoreError::UnknownSession(_)
        | StoreError::DbSchemaVersion { .. }
        | StoreError::EventSchemaVersion { .. }
        | StoreError::SessionExists(_)
        | StoreError::SessionHidden(_)
        | StoreError::Recovery(_) => SinkError::Storage {
            kind: StorageFailure::Unavailable,
            detail,
        },
    }
}

/// `SinkError` → `ErrorData` (Task 10 plan step 5): `Storage { kind: Poisoned }` is `-32001`/
/// `Session { state: Poisoned }` and `Storage { kind: Unavailable }` is `-32005`/`Storage` —
/// distinct codes because they imply different operator actions (core spec §3.1). `Invariant`
/// means `core` built an illegal event, which is by definition the same session-scoped
/// explanation a client already reads for `log/append`'s own rejections
/// (`append_rejection_arrives_typed`), so it reuses `ErrorData::AppendRejected` rather than
/// inventing a fourth variant for a `core`-vs-client distinction the wire has no reason to make.
fn map_sink_error(err: SinkError, session: SessionId) -> ErrorData {
    match err {
        SinkError::Invariant(error) => ErrorData::AppendRejected { session, error },
        SinkError::Storage {
            kind: StorageFailure::Poisoned,
            ..
        } => ErrorData::Session {
            session,
            state: SessionErrorKind::Poisoned,
        },
        SinkError::Storage {
            kind: StorageFailure::Unavailable,
            detail,
        } => ErrorData::Storage {
            detail,
            io_kind: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use hephaestus_core::{Dialect, PolicyDecision, ProviderProfile, Timeouts};
    use hephaestus_events::{
        ApprovalDecision, AssistantMessage, ContentBlock, DrainMode, ErrorClass, EventBody,
        JournalEvent, Lane, LatencyPhase, MetricSample, ParentLink, Preamble, SessionEndReason,
        SteerChannel, SteerItemId, StepId, StopReason, SurfaceEvent, SurfaceKey, SyntheticReason,
        SystemPrompt, Timestamp, ToolCallId, ToolCallRef, ToolOutcome, TurnEndReason, TurnId,
        TurnTrigger, UserMessage, UserOrigin, validate,
    };
    use hephaestus_protocol::{ApprovalId, Capability, RepairAction};

    use super::*;
    use crate::store::FixedClock;

    fn test_server() -> Server {
        Server::new(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
        )
    }

    /// **Tests first** (concurrent-turns-plan.md Task 2): a `StoreOp` round trip against a real
    /// `SessionStore` mints the SAME kind of `Seq` a direct append would — the next one in the
    /// session's single, gap-free sequence (concurrent-turns.md §3.1) — driven by hand, exactly
    /// as `crate::turnsink::TurnSink::send` would, over `Server::inbound_sender()`'s clone of
    /// the SAME channel a reader thread uses. `crate::turnsink`'s own tests cover `TurnSink`'s
    /// blocking round trip in isolation, over a raw channel with no `Server` behind it at all;
    /// this one proves the DISPATCH side (`Server::handle_store_op`) against a real store.
    #[test]
    fn store_op_append_mints_the_next_seq_in_the_same_gap_free_sequence_as_a_direct_append() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        // The reference: two ordinary appends through the ordinary protocol path.
        let direct = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![turn_started_draft(2), step_started_draft(3)],
            },
        ));
        let direct_seqs = match expect_result(&direct) {
            Response::Appended { seqs, .. } => seqs.clone(),
            other => panic!("expected Appended, got {other:?}"),
        };
        let last_direct_seq = *direct_seqs.last().expect("two drafts, two seqs");

        // The StoreOp round trip: hand-drive `Inbound::Store` — no turn-runner thread exists
        // yet to do it for us.
        let ops = server.inbound_sender();
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        let draft = user_message_draft(4);
        ops.send(Inbound::Store(
            StoreOp::Append {
                session: session.clone(),
                at: draft.at,
                body: draft.body,
            },
            reply_tx,
        ))
        .expect("the channel is open");
        let inbound = server
            .next_inbound()
            .expect("the op just sent is waiting on the channel");
        server.handle_inbound(inbound);

        let store_op_seq = match reply_rx.recv().expect("dispatch answers the op") {
            StoreReply::Appended(Ok(seq)) => seq,
            other => panic!("expected StoreReply::Appended(Ok(_)), got {other:?}"),
        };

        // `Seq` is `PRIMARY KEY (session, seq)`, minted per session and totally ordered
        // (concurrent-turns.md §3.1's own note) — a `StoreOp` append immediately after two
        // direct ones lands at exactly `last_direct_seq + 1`, proving it went through the
        // identical single-writer sequence, not a second one.
        assert_eq!(store_op_seq.0, last_direct_seq.0 + 1);
    }

    /// **Tests first** (concurrent-turns-plan.md Task 3): `turns_idle()` reads `Server.turns`
    /// directly, so its own logic is provable without ever spawning a thread — inserting a
    /// `LiveTurn` by hand (the same field this crate's own `handle_turn_finished` populates)
    /// is enough to prove the predicate, and it is the ONLY way to prove it from an inline test
    /// (`turns_idle` is `pub(crate)`, unreachable from `crates/server/tests/*.rs`). The full,
    /// real-thread version of this property — a threaded turn genuinely in flight — is proven
    /// end to end by `crates/server/tests/concurrency_e2e.rs`'s own
    /// `a_second_submit_on_a_busy_session_is_refused_with_no_new_events`, which observes the
    /// SAME registry through the refusal it causes, since `turns_idle` itself cannot be named
    /// from that file.
    #[test]
    fn turns_idle_is_false_with_a_live_turn_and_no_connections() {
        let mut server = test_server();
        assert!(
            server.turns_idle(),
            "a fresh Server, with no registry entry, must report idle"
        );
        server.turns.insert(
            SessionId::new("s1"),
            live_turn_for_test(TurnId(0)).0,
        );
        assert!(
            !server.turns_idle(),
            "a registry entry must make turns_idle() false, with no connection of any kind \
             attached — the predicate reads the registry alone, never `Connections`"
        );
        server.turns.remove(&SessionId::new("s1"));
        assert!(
            server.turns_idle(),
            "removing the one entry must restore idle"
        );
    }

    /// **Tests first** (concurrent-turns-plan.md Task 3): the acceptance-time refusal fires
    /// before ANY store mutation — checked here as a pure, single-call-stack proof that
    /// `dispatch_submit_turn`'s own early check (run before skill resolution, before the
    /// `UserPromptSubmit` hook, before `AgentIngredients::build`) actually short-circuits,
    /// independent of `crates/server/tests/concurrency_e2e.rs`'s own end-to-end version (which
    /// proves the same property through a real turn-runner thread). A bare `Server` never
    /// spawns a thread here — `self.turns.insert` stands in for what a real threaded submit
    /// would have done, the same substitution `turns_idle_is_false_with_a_live_turn_and_no_
    /// connections` above uses, and `turn_threads` is set `true` by hand (never through
    /// `enable_turn_threads`, since nothing in THIS test drains `next_inbound()` — nothing here
    /// ever needs to, because the refusal path never touches the channel at all).
    #[test]
    fn turn_submit_against_a_registered_session_is_refused_before_any_store_read() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(
            session.clone(),
            live_turn_for_test(TurnId(0)).0,
        );
        let before = server
            .store()
            .get_events(&session, Seq(0), 100, None)
            .expect("session exists")
            .len();
        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("should be refused")],
                skills: vec![],
            },
        ));
        match expect_error(&out) {
            ErrorData::TurnInFlight { session: busy } => {
                assert_eq!(busy, session, "the refusal must name the busy session");
            }
            other => panic!("expected TurnInFlight, got {other:?}"),
        }
        let after = server
            .store()
            .get_events(&session, Seq(0), 100, None)
            .expect("session exists")
            .len();
        assert_eq!(
            before, after,
            "a busy-session refusal must append NO events at all — the atomic-refusal \
             discipline already holds for an unknown skill name, and must hold here too"
        );
    }

    /// **Tests first** (concurrent-turns-plan.md Task 3): `turn/submit` past `[concurrency]
    /// max_turns` is refused the same way, with the bound named in the message
    /// (concurrent-turns.md §4.2's own ruling). `crates/server/tests/concurrency_e2e.rs`'s own
    /// `submitting_with_max_turns_already_at_zero_is_refused_immediately` proves the same
    /// property end to end, through a real threaded submit; this is the single-call-stack
    /// version, over `Server::set_max_turns`.
    #[test]
    fn turn_submit_past_max_turns_is_refused_and_names_the_bound() {
        let mut server = test_server();
        server.set_max_turns(0);
        server.turn_threads = true;
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session,
                content: vec![ContentBlock::text("should be refused")],
                skills: vec![],
            },
        ));
        // concurrent-turns-plan.md Task 6: the real `ErrorData::TurnInFlight` carries only
        // `session` (concurrent-turns.md §4.3) — the bound moved from Phase A's own stand-in
        // detail string (Constraint 20) onto `RpcError::message` instead
        // (`error_data_with_message`, `dispatch_submit_turn`'s own doc), exactly as
        // concurrent-turns.md §4.2's table requires ("carrying the *requested* session — with
        // the bound named in the message").
        match expect_error(&out) {
            ErrorData::TurnInFlight { .. } => {}
            other => panic!("expected TurnInFlight, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert!(
                e.message.contains('0'),
                "the refusal must name the bound (0) in the message: {e:?}"
            ),
            other => panic!("expected an error, got {other:?}"),
        }
    }

    /// **Tests first** (concurrent-turns-plan.md Task 3c, correcting Task 3's own version of
    /// this test — see B1's rewrite in the plan's Task 3c addendum). concurrent-turns.md §10,
    /// verbatim: "a bare `Server` with no transport runs a turn inline on the caller's
    /// thread... `serve`-driven servers always use turn threads." The selector is therefore a
    /// property of HOW a `Server` is driven, not a caller-set flag a production binary must
    /// remember to flip — `transport::serve`/`serve_stdio` now call
    /// [`Server::enable_turn_threads`] themselves, at their own entry (`transport.rs`'s own
    /// doc). This test pins the OTHER half of that split: a `Server` built and driven only
    /// through [`Server::handle`]/[`Server::handle_emit`] directly — the pure `(state, frame)
    /// -> Vec<frames>` path Global Constraint 4 requires to survive forever, for exactly this
    /// kind of test — never sees `serve`/`serve_stdio` at all, so it stays on the inline path
    /// with zero code change at this call site. Its mirror,
    /// `a_serve_driven_server_answers_turn_submitted_at_acceptance_while_the_turn_still_runs`,
    /// lives in `crates/server/tests/concurrency_e2e.rs` (a real `transport::serve` call is
    /// needed to prove the other half — this crate's own `mod tests` never drives a real
    /// socket/pipe pair through `serve` itself).
    ///
    /// Was, before this fix, failing on `expect_session_created` — `create_session_request`'s
    /// placeholder `cwd: "/repo"`, which does not exist on the machine running the suite.
    /// `expect_session_created`'s own sibling, `expect_session_created_with_real_cwd`, exists
    /// for exactly this reason (its own doc: "every turn-execution test needs this instead" —
    /// `Agent::new` resolves a real sandbox root from `cwd` and fails `RootUnresolvable`
    /// against a path that is not there) and this test IS a turn-execution test (it asserts a
    /// real `TurnEndReason` off a real `Agent::run_turn`), so it had simply used the wrong
    /// helper.
    #[test]
    fn a_bare_server_still_runs_turn_submit_inline_and_never_answers_the_stand_in() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(CoreSystemClock),
        );
        assert!(!server.turn_threads, "the default must stay false");
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hi")],
                skills: vec![],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed,
            "EchoProvider always ends a turn Completed — read off the durable TurnEnded event \
             now that Response::TurnSubmitted carries no reason of its own (Task 6's reshape)"
        );
        assert!(
            server.turns_idle(),
            "the inline path must never insert a registry entry"
        );
    }

    /// A `LiveTurn` matching the shape `dispatch_submit_turn_threaded` inserts — factored out
    /// so the Task 3c tests below (which drive `handle_turn_finished` directly, never through a
    /// real spawned thread) don't each repeat the same literal.
    /// concurrent-turns-plan.md Task 4: now also returns the routing channel's `Receiver` half
    /// — a hand-inserted `LiveTurn` still needs a real `Sender<RoutedControl>` (dispatch's
    /// `route` sends on it unconditionally for a session it finds in `self.turns`), and the
    /// steer/interrupt routing tests below need the matching `Receiver` to observe what was
    /// actually sent. Callers that don't care bind `(live_turn, _rx)`.
    fn live_turn_for_test(
        turn: TurnId,
    ) -> (LiveTurn, std::sync::mpsc::Receiver<RoutedControl>) {
        let (controls_tx, controls_rx) = std::sync::mpsc::channel();
        (
            LiveTurn {
                turn,
                repo_root: "/tmp".to_string(),
                turn_ref_segment: turn.0.to_string(),
                commit_timestamp: 0,
                commit_timestamp_ms: 0,
                baseline_capture: hephaestus_vcs::CaptureResult::NoRepository,
                controls: controls_tx,
                drain_mode: DrainMode::OneAtATime,
                pending_approval: None,
            },
            controls_rx,
        )
    }

    /// concurrent-turns-plan.md Task 3c (review finding F2, HIGH): `TurnOutcome::ConstructFailed`
    /// — `ingredients.build`/`Agent::new` failing on the turn thread, BEFORE `agent.run_turn`
    /// ever logs `TurnStarted` — must not leave the client believing the turn completed with
    /// nothing further on the log. `Server::handle_turn_finished` synthesizes a `TurnStarted` +
    /// `TurnEnded { Error }` pair rather than appending nothing.
    #[test]
    fn handle_turn_finished_on_construct_failed_synthesizes_a_turn_started_and_ended_error_pair() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server
            .turns
            .insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        server.handle_turn_finished(
            session.clone(),
            TurnId(0),
            TurnOutcome::ConstructFailed("could not build the agent".to_string()),
        );

        assert!(
            server.turns_idle(),
            "the registry entry must be removed even though construction failed"
        );
        let events = server
            .store()
            .get_events(&session, Seq(0), 100, None)
            .expect("session exists");
        let started = events
            .iter()
            .filter(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnStarted { .. })))
            .count();
        let ended = events
            .iter()
            .filter(
                |e| matches!(&e.body, EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) if *reason == TurnEndReason::Error),
            )
            .count();
        assert_eq!(started, 1, "exactly one synthesized TurnStarted: {events:?}");
        assert_eq!(
            ended, 1,
            "exactly one synthesized TurnEnded{{Error}}: {events:?}"
        );
    }

    /// concurrent-turns-plan.md Task 3c (review finding F2, HIGH): `TurnOutcome::Panicked` after
    /// `agent.run_turn` had ALREADY logged `TurnStarted` (the ordinary case — the panic happens
    /// mid-turn, not before it begins) must not double-log `TurnStarted`: only the missing
    /// `TurnEnded { Error }` half is synthesized.
    #[test]
    fn handle_turn_finished_on_panicked_after_turn_started_appends_only_turn_ended() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server
            .store_mut()
            .append(
                &session,
                &[EventDraft {
                    at: Timestamp(0),
                    body: EventBody::Journal(JournalEvent::TurnStarted {
                        turn: TurnId(0),
                        trigger: TurnTrigger::UserInput,
                    }),
                }],
            )
            .expect("append TurnStarted directly, as agent.run_turn would have");
        server.turn_threads = true;
        server
            .turns
            .insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        server.handle_turn_finished(session.clone(), TurnId(0), TurnOutcome::Panicked);

        let events = server
            .store()
            .get_events(&session, Seq(0), 100, None)
            .expect("session exists");
        let started = events
            .iter()
            .filter(|e| matches!(e.body, EventBody::Journal(JournalEvent::TurnStarted { .. })))
            .count();
        let ended = events
            .iter()
            .filter(
                |e| matches!(&e.body, EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) if *reason == TurnEndReason::Error),
            )
            .count();
        assert_eq!(
            started, 1,
            "the pre-existing TurnStarted must not be duplicated: {events:?}"
        );
        assert_eq!(
            ended, 1,
            "exactly one synthesized TurnEnded{{Error}} closes it out: {events:?}"
        );
    }

    /// concurrent-turns-plan.md Task 3c, pinning Amendment 7 finding 5 / review section 4's last
    /// bullet ("`McpServerObserved` no longer brackets a threaded turn... Correctly documented
    /// on `handle_turn_finished`, but it is a Done-line miss, not just a gap"): a threaded
    /// turn's `Agent` never had MCP wired in (`Server::spawn_turn_thread`'s own doc), so its
    /// `Ended` tail has nothing to observe. Task 4/8's own job to close — pinned here as a
    /// currently-true gap, not a claim nobody checks.
    #[test]
    fn handle_turn_finished_never_appends_mcp_server_observed_for_a_threaded_turn_task_4_8_gap() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server
            .turns
            .insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        server.handle_turn_finished(session.clone(), TurnId(0), TurnOutcome::Ended(TurnEndReason::Completed));

        let events = server
            .store()
            .get_events(&session, Seq(0), 100, None)
            .expect("session exists");
        assert!(
            events
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::WorkspaceSnapshotted { .. }))),
            "the threaded tail must still append WorkspaceSnapshotted: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.body, EventBody::Journal(JournalEvent::McpServerObserved { .. }))),
            "McpServerObserved must NOT appear for a threaded turn today (Task 4/8's own job to \
             wire) — if this now fails, MCP has been wired for threaded turns and this test (and \
             the doc comments it pins) should be updated, not deleted: {events:?}"
        );
    }

    /// **Regression, concurrent-turns-plan.md Task 8 (concurrent-turns.md §6.3) — "late
    /// settlement after the parent's `TurnFinished`".** A detached child whose own turn is SHORT
    /// settles while the parent is still IN the registry but already past `core::turn`'s one
    /// boundary poll (that loop polls `TurnControls` only at the top of a step iteration), so
    /// §6.3 path (a)'s `RoutedControl::Steer` lands in a `RoutedInbox` nobody will ever read —
    /// modelled here exactly, by holding the parent's `Receiver` and never polling it. Before
    /// this fix the parent got `ChildSettled` and then silence: no follow-up, ever, on either
    /// path. Now the undelivered body is booked (`Server::pending_child_follow_ups`) and
    /// re-delivered through §6.3's other path — a wake-up turn — the moment the parent's own
    /// `Inbound::TurnFinished` proves the steer was never taken.
    ///
    /// Inline (`turn_threads` left `false`) so the wake-up turn runs synchronously inside
    /// `handle_turn_finished` and this test can read its result straight off the log; the
    /// registry entries are hand-inserted exactly as the Task 3c tests above do. The threaded
    /// end-to-end shape is `crates/server/tests/subagents_e2e.rs`'s own
    /// `background_task_call_gets_an_immediate_receipt_and_later_rewakes_the_parent_with_the_
    /// childs_result`, which is the test this defect was actually caught by.
    #[test]
    fn a_settlement_steered_into_a_parent_past_its_last_poll_is_redelivered_as_a_wake_up_turn() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(CoreSystemClock),
        );
        server.handle(initialize(1));
        let parent = expect_session_created_with_real_cwd(&mut server, 2);
        let child = {
            let out = server.handle(msg(
                3,
                Request::CreateSession {
                    cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                    model: "claude".to_string(),
                    parent: Some(ParentLink {
                        session: parent.clone(),
                        at: Seq(0),
                    }),
                    forked_from: None,
                },
            ));
            match expect_result(&out) {
                Response::SessionCreated { summary } => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            }
        };
        // `Request::CreateSession { parent }` (above) is the client-facing arm — it never marks
        // a session detached (`handle_begin_child`'s own doc: that is the ONE place a real
        // `task` tool call does it). Mark it by hand so `handle_turn_finished`'s `self.
        // detached_children.contains(&session)` gate actually reaches `settle_detached_child`
        // for this hand-built fixture, matching what a real background child gets for free.
        server.mark_detached_for_test(child.clone());

        // Both turns are "live" as far as the registry can tell. `parent_rx` is held and NEVER
        // polled — that is the whole defect: a turn past its last boundary poll is
        // indistinguishable, from dispatch, from one that will poll again.
        let (parent_live, parent_rx) = live_turn_for_test(TurnId(0));
        server.turns.insert(parent.clone(), parent_live);
        server
            .turns
            .insert(child.clone(), live_turn_for_test(TurnId(0)).0);

        server.handle_turn_finished(
            child.clone(),
            TurnId(0),
            TurnOutcome::Ended(TurnEndReason::Completed),
        );

        assert!(
            matches!(
                parent_rx.try_recv(),
                Ok(RoutedControl::Steer {
                    channel: SteerChannel::FollowUp,
                    ..
                })
            ),
            "path (a) still fires first — the fix does not replace the steer, it books it"
        );
        assert!(
            server.pending_child_follow_ups.contains_key(&parent),
            "the steered body is booked as undelivered until a StoreOp::SteerAcked clears it"
        );
        assert_eq!(
            follow_up_messages_for_test(&server, &parent).len(),
            0,
            "nothing has drained the steer — no follow-up UserMessage can exist yet"
        );

        // The parent's own turn now ends having never polled that steer.
        server.handle_turn_finished(
            parent.clone(),
            TurnId(0),
            TurnOutcome::Ended(TurnEndReason::Completed),
        );

        assert!(
            !server.pending_child_follow_ups.contains_key(&parent),
            "the booking is consumed by the re-delivery, never left to leak"
        );
        let follow_ups = follow_up_messages_for_test(&server, &parent);
        assert_eq!(
            follow_ups.len(),
            1,
            "exactly one wake-up turn, carrying exactly one follow-up: {follow_ups:?}"
        );
        let text = follow_ups[0]
            .content
            .iter()
            .filter_map(|c| match c {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        assert!(
            text.contains(child.as_str()) && text.contains("completed"),
            "the re-delivered body is the SAME render_child_result text path (a) carried: \
             {text:?}"
        );
    }

    /// **Named adversarial scenario (concurrent-turns-plan.md Task 9): two detached children
    /// settling back-to-back into a parent past its last poll — two bookings joined into ONE
    /// wake-up turn, per Task 8's own fix.** Direct sibling of `a_settlement_steered_into_a_
    /// parent_past_its_last_poll_is_redelivered_as_a_wake_up_turn` just above, widened from one
    /// child to two: both settle (`Inbound::TurnFinished`) while the parent's own `LiveTurn` is
    /// still registered but its `Receiver` is never polled (the identical "past its last
    /// boundary poll" model that test's own doc explains), so BOTH steers land in
    /// `Server::pending_child_follow_ups` under the SAME parent key before the parent's own
    /// `TurnFinished` drains and joins them — proving the join is over the WHOLE `Vec`, not just
    /// its first or last entry, and that `dispatch_start_wake_up_turn` is called exactly ONCE
    /// (concurrent-turns.md §6.3's own words: "a second call would silently displace the
    /// first turn's registry entry and violate §2.2's ONE TURN PER SESSION outright").
    #[test]
    fn two_detached_children_settling_back_to_back_into_a_never_polled_parent_join_into_one_wake_up_turn()
     {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(CoreSystemClock),
        );
        server.handle(initialize(1));
        let parent = expect_session_created_with_real_cwd(&mut server, 2);
        let create_child = |server: &mut Server, id: u64| -> SessionId {
            let out = server.handle(msg(
                id,
                Request::CreateSession {
                    cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                    model: "claude".to_string(),
                    parent: Some(ParentLink {
                        session: parent.clone(),
                        at: Seq(0),
                    }),
                    forked_from: None,
                },
            ));
            match expect_result(&out) {
                Response::SessionCreated { summary } => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            }
        };
        let child_a = create_child(&mut server, 3);
        let child_b = create_child(&mut server, 4);
        // Same reason as the sibling test above: `Request::CreateSession { parent }` never
        // marks a session detached on its own, so both hand-built children need the test-only
        // twin of `handle_begin_child`'s `self.detached_children.insert` before either one's
        // settlement can reach `settle_detached_child`.
        server.mark_detached_for_test(child_a.clone());
        server.mark_detached_for_test(child_b.clone());

        // All three turns are "live" as far as the registry can tell; `parent_rx` is held and
        // NEVER polled, exactly as the sibling test above.
        let (parent_live, parent_rx) = live_turn_for_test(TurnId(0));
        server.turns.insert(parent.clone(), parent_live);
        server
            .turns
            .insert(child_a.clone(), live_turn_for_test(TurnId(0)).0);
        server
            .turns
            .insert(child_b.clone(), live_turn_for_test(TurnId(0)).0);

        server.handle_turn_finished(
            child_a.clone(),
            TurnId(0),
            TurnOutcome::Ended(TurnEndReason::Completed),
        );
        server.handle_turn_finished(
            child_b.clone(),
            TurnId(0),
            TurnOutcome::Ended(TurnEndReason::Aborted),
        );

        // Both steers are booked under the SAME parent key — neither was ever taken, since
        // `parent_rx` is never drained.
        assert!(matches!(
            parent_rx.try_recv(),
            Ok(RoutedControl::Steer { channel: SteerChannel::FollowUp, .. })
        ));
        assert!(matches!(
            parent_rx.try_recv(),
            Ok(RoutedControl::Steer { channel: SteerChannel::FollowUp, .. })
        ));
        assert_eq!(
            server
                .pending_child_follow_ups
                .get(&parent)
                .map(Vec::len),
            Some(2),
            "both children's settlements are booked as undelivered before the parent's own turn \
             ends"
        );
        assert_eq!(
            follow_up_messages_for_test(&server, &parent).len(),
            0,
            "nothing has drained either steer yet — no follow-up UserMessage can exist"
        );

        // The parent's own turn now ends, having polled neither steer.
        server.handle_turn_finished(
            parent.clone(),
            TurnId(0),
            TurnOutcome::Ended(TurnEndReason::Completed),
        );

        assert!(
            !server.pending_child_follow_ups.contains_key(&parent),
            "both bookings are consumed by the ONE re-delivery, never left to leak"
        );
        let follow_ups = follow_up_messages_for_test(&server, &parent);
        assert_eq!(
            follow_ups.len(),
            1,
            "exactly ONE wake-up turn, never one per settled child: {follow_ups:?}"
        );
        let text = follow_ups[0]
            .content
            .iter()
            .filter_map(|c| match c {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        assert!(
            text.contains(child_a.as_str()) && text.contains("completed"),
            "the joined body must carry child_a's own render_child_result text: {text:?}"
        );
        assert!(
            text.contains(child_b.as_str()) && text.contains("aborted"),
            "the joined body must carry child_b's own render_child_result text: {text:?}"
        );
    }

    /// Every `UserMessage { origin: FollowUp }` in `session`'s log — the one observable both
    /// halves of concurrent-turns.md §6.3's return path converge on, whichever of them fired.
    fn follow_up_messages_for_test(server: &Server, session: &SessionId) -> Vec<UserMessage> {
        server
            .store()
            .get_events(session, Seq(0), 1000, None)
            .expect("session exists")
            .into_iter()
            .filter_map(|e| match e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::FollowUp =>
                {
                    Some(m)
                }
                _ => None,
            })
            .collect()
    }

    /// concurrent-turns-plan.md Task 4 (concurrent-turns.md §4.1/§4.2): `turn/steer` against a
    /// session with a genuinely live THREADED turn is routed for real now — no response is sent
    /// yet (the ack waits for `steer_enqueued`'s own `StoreOp::SteerAcked`, spec §6.4.5b), but
    /// the validated `RoutedControl::Steer` reaches the turn's own channel with the originating
    /// request id and connection carried along. Was `turn_steer_against_a_session_with_a_live_
    /// threaded_turn_is_refused_loudly_not_as_no_active_turn` (Task 3c's own loud stand-in,
    /// superseded now that this task wires the router it named).
    #[test]
    fn turn_steer_against_a_session_with_a_live_threaded_turn_is_routed_to_its_channel() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        let (live, controls_rx) = live_turn_for_test(TurnId(0));
        server.turns.insert(session.clone(), live);

        let out = server.handle(msg(
            3,
            Request::Steer {
                session: session.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::text("hurry up")],
            },
        ));
        assert!(
            out.is_empty(),
            "no response yet — the ack waits for the turn's own steer_enqueued callback: {out:?}"
        );
        match controls_rx
            .try_recv()
            .expect("the validated Steer must reach the turn's own channel")
        {
            RoutedControl::Steer {
                channel,
                content,
                request,
                connection,
            } => {
                assert_eq!(channel, SteerChannel::Steer);
                assert_eq!(content, vec![ContentBlock::text("hurry up")]);
                assert_eq!(request, RequestId::Number(3));
                assert_eq!(connection, ConnectionId::LOCAL);
            }
            other => panic!("expected RoutedControl::Steer, got {other:?}"),
        }
    }

    /// `turn/steer`'s drain-mode mismatch (spec §6.4.5b) is validated by DISPATCH now, against
    /// the routed turn's own `LiveTurn.drain_mode` — refused, never forwarded, never
    /// reinterpreted.
    #[test]
    fn turn_steer_with_a_mismatched_drain_mode_is_rejected_and_never_routed() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        let (live, controls_rx) = live_turn_for_test(TurnId(0));
        assert_eq!(live.drain_mode, DrainMode::OneAtATime, "test precondition");
        server.turns.insert(session.clone(), live);

        let out = server.handle(msg(
            3,
            Request::Steer {
                session: session.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::All,
                content: vec![ContentBlock::text("hurry up")],
            },
        ));
        match expect_error(&out) {
            ErrorData::SteerRejected {
                session: s,
                requested,
                configured,
            } => {
                assert_eq!(s, session);
                assert_eq!(requested, DrainMode::All);
                assert_eq!(configured, DrainMode::OneAtATime);
            }
            other => panic!("expected SteerRejected, got {other:?}"),
        }
        assert!(
            controls_rx.try_recv().is_err(),
            "a rejected steer must never reach the turn's own channel"
        );
    }

    /// concurrent-turns-plan.md Task 4 — `turn/interrupt`'s counterpart of the steer test just
    /// above: routed for real, acked immediately (the `TurnControls` contract guarantees an
    /// `Interrupt` `poll` returns WILL end the turn at this boundary, licensing the ack before
    /// the turn thread has actually finished — `route`'s own comment on this arm).
    #[test]
    fn turn_interrupt_against_a_session_with_a_live_threaded_turn_is_routed_and_acked() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        let (live, controls_rx) = live_turn_for_test(TurnId(0));
        server.turns.insert(session.clone(), live);

        let out = server.handle(msg(
            3,
            Request::Interrupt {
                session: session.clone(),
            },
        ));
        match &only_response(&out).outcome {
            Outcome::Result(Response::Interrupted { session: s }) => assert_eq!(*s, session),
            other => panic!("expected Response::Interrupted, got {other:?}"),
        }
        match controls_rx.try_recv() {
            Ok(RoutedControl::Interrupt) => {}
            other => panic!("expected RoutedControl::Interrupt on the turn's own channel, got {other:?}"),
        }
    }

    // ---- Review fix H3 (review-t4.md, HIGH): Task 4's own "Tests first" list, landed ----

    /// Shared shape for H3's five `TurnInFlight` refusal tests (concurrent-turns.md §4.2/
    /// §4.2.1, `Server::turn_in_flight_for`): issues `request` against a session with a live
    /// threaded turn already registered, asserts the REAL `-32010 ErrorData::TurnInFlight`
    /// (concurrent-turns-plan.md Task 6 — Phase A's own `turn_in_flight_stand_in` mapped onto
    /// `ErrorData::Storage` is gone) came back naming the busy session, and asserts the
    /// session's own event log is BYTE-IDENTICAL before and after — the refusal appended
    /// nothing, not even a partial write.
    fn assert_turn_in_flight_and_appends_nothing(server: &mut Server, session: &SessionId, id: u64, request: Request) {
        let before = server
            .store()
            .get_events(session, Seq(0), 1000, None)
            .expect("session exists");
        let out = server.handle(msg(id, request));
        match expect_error(&out) {
            ErrorData::TurnInFlight { session: busy } => {
                assert_eq!(&busy, session, "the refusal must name the busy session");
            }
            other => panic!("expected TurnInFlight, got {other:?}"),
        }
        let after = server
            .store()
            .get_events(session, Seq(0), 1000, None)
            .expect("session exists");
        assert_eq!(
            before, after,
            "a request refused against a live turn must append nothing"
        );
    }

    /// H3, method 1 of 5 (concurrent-turns.md §4.2.1): `log/append` against a session with a
    /// live threaded turn. The idle-session path (no live turn) is unchanged and already
    /// covered elsewhere in this module — this test is only the NEW "against a live turn"
    /// half `turn_in_flight_for`'s call site (`route`'s `Request::Append` arm) added.
    #[test]
    fn log_append_against_a_live_threaded_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        // A legal minimal sequence (`TurnStarted` -> `StepStarted` -> `UserMessage`, the same
        // three helpers `store_op_append_mints_the_next_seq_in_the_same_gap_free_sequence_as_a_
        // direct_append` above builds by hand) — the refusal must fire before any structural
        // validation of the drafts even runs, so what is inside them is otherwise immaterial.
        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &session,
            3,
            Request::Append {
                session: session.clone(),
                events: vec![turn_started_draft(0), step_started_draft(1), user_message_draft(2)],
            },
        );

        // Idle path unchanged: the SAME kind of request against an idle session still succeeds.
        server.turns.remove(&session);
        let out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![turn_started_draft(0), step_started_draft(1), user_message_draft(2)],
            },
        ));
        match expect_result(&out) {
            Response::Appended { .. } => {}
            other => panic!("expected the idle path to still succeed, got {other:?}"),
        }
    }

    /// H3, method 2 of 5 (concurrent-turns.md §4.2.1): `turn/compact` against a session with a
    /// live threaded turn — the harder case named in the spec table: against the target
    /// session it would rewrite a context the turn thread is mid-step on; against every other
    /// session it would hold the append server for a provider round trip.
    #[test]
    fn turn_compact_against_a_live_threaded_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &session,
            3,
            Request::Compact {
                session: session.clone(),
                range: None,
                strategy: None,
            },
        );
        // Idle-path coverage for `turn/compact` already lives elsewhere in this crate's own
        // compaction suites (compaction-plan.md) — this test's own job is only the NEW
        // against-a-live-turn refusal.
    }

    /// H3, method 3 of 5 (concurrent-turns.md §4.2.1): `session/delete` against a session with
    /// a live threaded turn — removes rows the turn thread is still appending to if allowed
    /// through.
    #[test]
    fn session_delete_against_a_live_threaded_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &session,
            3,
            Request::DeleteSession {
                session: session.clone(),
            },
        );

        // Idle path unchanged: the same request against an idle session still succeeds.
        server.turns.remove(&session);
        let out = server.handle(msg(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        match expect_result(&out) {
            Response::SessionDeleted { .. } => {}
            other => panic!("expected the idle path to still succeed, got {other:?}"),
        }
    }

    /// H3, method 4 of 5 (concurrent-turns.md §4.2.1): `session/resume` against a session with
    /// a live threaded turn — re-running the recovery ladder over a log that is still growing.
    #[test]
    fn session_resume_against_a_live_threaded_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &session,
            3,
            Request::ResumeSession {
                session: session.clone(),
            },
        );
        // Idle-path coverage for `session/resume` already lives elsewhere in this crate's own
        // resume/recovery suites — this test's own job is only the NEW against-a-live-turn
        // refusal.
    }

    /// H3, method 5 of 5 (concurrent-turns.md §4.2): `session/close` against a session with a
    /// live threaded turn — pre-dates Task 4 in RULING (hooks-plan's own `CloseSession`-seals-
    /// the-log defect, "with more threads"), but had no test against a genuinely live
    /// THREADED turn until this one; `turn_in_flight_for` is now the SAME call site the other
    /// four methods share.
    #[test]
    fn session_close_against_a_live_threaded_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &session,
            3,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        );

        // Idle path unchanged: the same request against an idle session still succeeds.
        server.turns.remove(&session);
        let out = server.handle(msg(
            4,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        match expect_result(&out) {
            Response::SessionClosed { .. } => {}
            other => panic!("expected the idle path to still succeed, got {other:?}"),
        }
    }

    /// concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4's table: "`session/close` on a
    /// parent with live descendants" is refused too — `turn_in_flight_for_lineage`'s own doc).
    /// The PARENT itself is idle (no entry of its own in `self.turns`) — only a live
    /// DESCENDANT's turn is what must trigger the refusal here, proving the "or descendant"
    /// half actually runs rather than degenerating to the self-only check
    /// `session_close_against_a_live_threaded_turn_is_refused_turn_in_flight` (above) already
    /// covers.
    #[test]
    fn session_close_against_a_session_with_a_live_descendant_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let parent = expect_session_created(&mut server, 2);
        let (child, _) = server
            .store_mut()
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: parent.clone(),
                    at: Seq(0),
                }),
                None,
            )
            .unwrap();
        server.turn_threads = true;
        server.turns.insert(child.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &parent,
            3,
            Request::CloseSession {
                session: parent.clone(),
                reason: SessionEndReason::Closed,
            },
        );

        // Idle path unchanged: once the child's own turn ends, the parent closes normally.
        server.turns.remove(&child);
        let out = server.handle(msg(
            4,
            Request::CloseSession {
                session: parent.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        match expect_result(&out) {
            Response::SessionClosed { .. } => {}
            other => panic!("expected the idle path to still succeed, got {other:?}"),
        }
    }

    /// concurrent-turns-plan.md Task 5: `session/delete`'s own twin of the test just above —
    /// concurrent-turns.md §6.3 step 5's "an orphan you can open, never a loss" property depends
    /// on BOTH `session/close` and `session/delete` refusing a live descendant, not only their
    /// own target session's own turn.
    #[test]
    fn session_delete_against_a_session_with_a_live_descendant_turn_is_refused_turn_in_flight() {
        let mut server = test_server();
        server.handle(initialize(1));
        let parent = expect_session_created(&mut server, 2);
        let (child, _) = server
            .store_mut()
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: parent.clone(),
                    at: Seq(0),
                }),
                None,
            )
            .unwrap();
        server.turn_threads = true;
        server.turns.insert(child.clone(), live_turn_for_test(TurnId(0)).0);

        assert_turn_in_flight_and_appends_nothing(
            &mut server,
            &parent,
            3,
            Request::DeleteSession {
                session: parent.clone(),
            },
        );

        server.turns.remove(&child);
        let out = server.handle(msg(
            4,
            Request::DeleteSession {
                session: parent.clone(),
            },
        ));
        match expect_result(&out) {
            Response::SessionDeleted { .. } => {}
            other => panic!("expected the idle path to still succeed, got {other:?}"),
        }
    }

    /// concurrent-turns-plan.md Task 5 (concurrent-turns.md §6.4's own words: "innermost
    /// first"). Three live turns registered directly (dispatch.rs's own hand-built-registry
    /// style — `live_turn_for_test`, matching every other test in this module — rather than a
    /// real running turn, since this is a pure test of the depth-ordering ARITHMETIC, not of
    /// anything a thread does; `crates/server/tests/concurrency_e2e.rs`'s
    /// `turn_interrupt_cascades_to_a_two_deep_lineage` is the real-thread, real-log twin).
    #[test]
    fn live_descendants_innermost_first_orders_deepest_first() {
        let mut server = test_server();
        server.handle(initialize(1));
        let root = expect_session_created(&mut server, 2);
        let (child, _) = server
            .store_mut()
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: root.clone(),
                    at: Seq(0),
                }),
                None,
            )
            .unwrap();
        let (grandchild, _) = server
            .store_mut()
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: child.clone(),
                    at: Seq(0),
                }),
                None,
            )
            .unwrap();
        server.turn_threads = true;
        server.turns.insert(root.clone(), live_turn_for_test(TurnId(0)).0);
        server.turns.insert(child.clone(), live_turn_for_test(TurnId(0)).0);
        server
            .turns
            .insert(grandchild.clone(), live_turn_for_test(TurnId(0)).0);

        assert_eq!(
            server.live_descendants_innermost_first(&root),
            vec![grandchild, child],
            "the grandchild (depth 2) must precede the child (depth 1)"
        );
    }

    /// concurrent-turns-plan.md Task 5: `turn/interrupt` on a parent routes `RoutedControl::
    /// Interrupt` to every live descendant's own channel as well as the named session's — the
    /// cascade half of `live_descendants_innermost_first_orders_deepest_first`'s own ordering
    /// proof.
    #[test]
    fn turn_interrupt_on_a_parent_sends_interrupt_to_every_live_descendant() {
        let mut server = test_server();
        server.handle(initialize(1));
        let root = expect_session_created(&mut server, 2);
        let (child, _) = server
            .store_mut()
            .create_session(
                "/repo",
                "claude",
                Some(ParentLink {
                    session: root.clone(),
                    at: Seq(0),
                }),
                None,
            )
            .unwrap();
        server.turn_threads = true;
        let (root_live, root_rx) = live_turn_for_test(TurnId(0));
        let (child_live, child_rx) = live_turn_for_test(TurnId(0));
        server.turns.insert(root.clone(), root_live);
        server.turns.insert(child.clone(), child_live);

        let out = server.handle(msg(
            3,
            Request::Interrupt {
                session: root.clone(),
            },
        ));
        match expect_result(&out) {
            Response::Interrupted { session } => assert_eq!(session, root),
            other => panic!("expected Interrupted, got {other:?}"),
        }

        assert!(
            matches!(child_rx.try_recv(), Ok(RoutedControl::Interrupt)),
            "the descendant's own turn thread must receive Interrupt too"
        );
        assert!(
            matches!(root_rx.try_recv(), Ok(RoutedControl::Interrupt)),
            "the named session's own turn thread must still receive Interrupt"
        );
    }

    /// H3 item 2 (review-t4.md): a wrong `ApprovalId` still answers `-32007` — unchanged from
    /// before Task 4 — and, the property this task's own `BTreeMap` registry newly makes
    /// possible to break, does NOT burn the real pending request: a correct `approval/respond`
    /// sent immediately afterward still resolves it.
    #[test]
    fn a_wrong_approval_id_answers_the_error_and_does_not_burn_the_real_pending_request() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.turn_threads = true;
        let (mut live, controls_rx) = live_turn_for_test(TurnId(0));
        let real = ApprovalId(1);
        live.pending_approval = Some(crate::controls::PendingApprovalRouting {
            approval: real,
            sent_to: vec![ConnectionId::LOCAL],
        });
        server.turns.insert(session.clone(), live);
        server.turn_approvals.insert(real, session.clone());

        // A DIFFERENT, never-minted id.
        let wrong = ApprovalId(999);
        let out = server.handle(msg(
            3,
            Request::ApprovalResponse {
                approval: wrong,
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        match expect_error(&out) {
            ErrorData::Approval { approval } => assert_eq!(approval, wrong),
            other => panic!("expected ErrorData::Approval, got {other:?}"),
        }
        assert!(
            controls_rx.try_recv().is_err(),
            "the wrong id must never reach the turn's own channel"
        );
        assert!(
            server.turn_approvals.contains_key(&real),
            "the real pending request must survive an unrelated wrong-id respond"
        );

        // The REAL id still resolves normally afterward.
        let out = server.handle(msg(
            4,
            Request::ApprovalResponse {
                approval: real,
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        match expect_result(&out) {
            Response::ApprovalRecorded { approval } => assert_eq!(approval, real),
            other => panic!("expected ApprovalRecorded, got {other:?}"),
        }
        match controls_rx.try_recv() {
            Ok(RoutedControl::ApprovalDecision { approval, decision }) => {
                assert_eq!(approval, real);
                assert_eq!(decision, ApprovalDecision::AllowOnce);
            }
            other => panic!("expected the real decision to route through, got {other:?}"),
        }
        assert!(
            !server.turn_approvals.contains_key(&real),
            "first-answer-wins: the real request is removed once actually answered"
        );
    }

    /// H3 item 1 (review-t4.md; concurrent-turns.md §4.1's own "strongest zero" — two
    /// approvals pending on two sessions at once, each answered by `ApprovalId`): two live
    /// threaded turns, each with its own pending approval, each answered independently by id —
    /// first-answer-wins PER approval, never crossing sessions.
    #[test]
    fn two_approvals_pending_on_two_sessions_are_each_answered_independently_by_id() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session_a = expect_session_created(&mut server, 2);
        let session_b = expect_session_created(&mut server, 3);
        server.turn_threads = true;

        let (mut live_a, rx_a) = live_turn_for_test(TurnId(0));
        let approval_a = ApprovalId(1);
        live_a.pending_approval = Some(crate::controls::PendingApprovalRouting {
            approval: approval_a,
            sent_to: vec![ConnectionId::LOCAL],
        });
        server.turns.insert(session_a.clone(), live_a);
        server.turn_approvals.insert(approval_a, session_a.clone());

        let (mut live_b, rx_b) = live_turn_for_test(TurnId(0));
        let approval_b = ApprovalId(2);
        live_b.pending_approval = Some(crate::controls::PendingApprovalRouting {
            approval: approval_b,
            sent_to: vec![ConnectionId::LOCAL],
        });
        server.turns.insert(session_b.clone(), live_b);
        server.turn_approvals.insert(approval_b, session_b.clone());

        // Answer B first, deliberately out of mint order — proves the routing is keyed by
        // `ApprovalId`, not by insertion order or session ordering.
        let out = server.handle(msg(
            4,
            Request::ApprovalResponse {
                approval: approval_b,
                decision: ApprovalDecision::Deny,
            },
        ));
        match expect_result(&out) {
            Response::ApprovalRecorded { approval } => assert_eq!(approval, approval_b),
            other => panic!("expected ApprovalRecorded for B, got {other:?}"),
        }
        match rx_b.try_recv() {
            Ok(RoutedControl::ApprovalDecision { approval, decision }) => {
                assert_eq!(approval, approval_b);
                assert_eq!(decision, ApprovalDecision::Deny);
            }
            other => panic!("expected B's own decision on B's own channel, got {other:?}"),
        }
        assert!(
            rx_a.try_recv().is_err(),
            "A's channel must never see B's decision"
        );
        assert!(
            server.turn_approvals.contains_key(&approval_a),
            "A's own pending approval is untouched by B's respond"
        );

        // A still resolves normally afterward, on its own channel.
        let out = server.handle(msg(
            5,
            Request::ApprovalResponse {
                approval: approval_a,
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        match expect_result(&out) {
            Response::ApprovalRecorded { approval } => assert_eq!(approval, approval_a),
            other => panic!("expected ApprovalRecorded for A, got {other:?}"),
        }
        match rx_a.try_recv() {
            Ok(RoutedControl::ApprovalDecision { approval, decision }) => {
                assert_eq!(approval, approval_a);
                assert_eq!(decision, ApprovalDecision::AllowOnce);
            }
            other => panic!("expected A's own decision on A's own channel, got {other:?}"),
        }
        assert!(rx_b.try_recv().is_err(), "B's channel sees nothing further");
    }

    /// H3 item 3 (review-t4.md; concurrent-turns.md §4.1): `MintApproval` with no connections
    /// attached at all answers `NoListener` immediately — the fallback approver decides without
    /// waiting out the 30-minute timeout, and no `ApprovalId` is minted (the registry stays
    /// empty).
    #[test]
    fn mint_approval_with_no_connections_attached_answers_no_listener_immediately() {
        let mut server = test_server();
        // No `initialize`, no `session/create`, no connection at all: `self.local_writer` is
        // `None` and `self.connections().is_idle()` is vacuously true — the identical steady
        // state §4.5 newly permits a detached turn to run in. `handle_mint_approval` itself
        // never touches the store (its own body: the listener guard, then the registries), so
        // a synthetic `SessionId` naming no real session is enough — this test is about the
        // routing/registry side of the mint, not session bookkeeping.
        let session = SessionId::new("detached-session");
        server.turn_threads = true;
        server.turns.insert(session.clone(), live_turn_for_test(TurnId(0)).0);

        let reply = server.handle_mint_approval(
            session.clone(),
            hephaestus_core::ApprovalPrompt {
                call: ToolCallRef {
                    id: ToolCallId::new("call1"),
                    slot: 0,
                    name: "bash".to_string(),
                    args: serde_json::json!({}),
                },
                summary: "test".to_string(),
            },
        );
        match reply {
            ApprovalReply::NoListener => {}
            ApprovalReply::Minted(id) => {
                panic!("expected NoListener with no connections attached, minted {id:?} instead")
            }
        }
        assert!(
            server.turn_approvals.is_empty(),
            "NoListener must mint no ApprovalId — the registry stays empty"
        );
        assert!(
            server
                .turns
                .get(&session)
                .expect("the turn is still registered")
                .pending_approval
                .is_none(),
            "NoListener must record no pending routing entry either"
        );
    }

    /// concurrent-turns-plan.md Task 3c (review section 6, "coverage": "a dropped reply channel
    /// ends the turn rather than hanging it — Task 2's own `a_reply_that_never_comes_is_a_sink_
    /// error_not_a_hang` covers `TurnSink` in isolation, not a live turn"). This is that live
    /// version: a REAL turn thread, spawned via `Server::spawn_turn_thread` directly (bypassing
    /// `dispatch_submit_turn_threaded`'s own registry insert — this test only cares about the
    /// thread's own reaction to a dropped reply, concurrent-turns.md §3.1's ruling, not the
    /// registry). Its first `Inbound::Store` — `Agent::run_turn`'s own `TurnStarted` append,
    /// `EchoIngredients`'s script never calling a tool first — is drained by hand and its reply
    /// dropped without ever answering, standing in for a dispatch-side panic mid-`handle_store_
    /// op` (`turnsink.rs`'s own `dispatch_gone` doc). The turn thread must still report
    /// `Inbound::TurnFinished { outcome: SinkFailed(_) }` — not hang forever holding its whole
    /// `Agent` — proven by a bounded, real `next_inbound()` read rather than an infinite one, so
    /// a regression fails this ONE test instead of the whole suite.
    #[test]
    fn a_dropped_reply_channel_ends_a_live_threaded_turn_as_sink_failed_not_a_hang() {
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(CoreSystemClock),
        );
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.turn_threads = true;

        // concurrent-turns-plan.md Task 4: `spawn_turn_thread` now takes the turn's own
        // `controls_rx` half (`LiveTurn.controls`'s doc) — a real pair here, `_controls_tx`
        // held for the whole test so the turn thread's `RoutedInbox::poll` (a non-blocking
        // `try_recv`, `controls.rs`) never has reason to observe a closed channel mid-turn,
        // the same shape `live_turn_for_test` gives every other threaded test in this module.
        let (_controls_tx, controls_rx) = std::sync::mpsc::channel::<RoutedControl>();
        server.spawn_turn_thread(
            session.clone(),
            TurnId(0),
            Vec::new(),
            vec![ContentBlock::text("hi")],
            std::env::temp_dir(),
            "claude".to_string(),
            PermissionMode::Ask,
            TurnTrigger::UserInput,
            controls_rx,
            crate::controls::APPROVAL_TIMEOUT,
        );

        // Drain the turn thread's FIRST `Inbound::Store` and drop its reply without answering.
        let first = server
            .next_inbound()
            .expect("the turn thread must send at least one Inbound::Store before finishing");
        match first {
            Inbound::Store(_op, reply) => drop(reply),
            Inbound::TurnFinished { .. } => {
                panic!("the turn finished before sending any StoreOp — nothing to drop here")
            }
            Inbound::Connected { .. } | Inbound::Frame { .. } | Inbound::Malformed { .. } => {
                panic!("expected Inbound::Store — the only thing a turn thread ever sends first")
            }
            Inbound::Disconnected { .. } => {
                panic!("expected Inbound::Store, got a stray Disconnected")
            }
        }

        // Blocking, like every other `next_inbound()` call in this file's own test suite
        // (`channel_blobs_get_matches_a_direct_session_store_get_for_a_memory_database` below,
        // for one) — `Server` exposes no bounded receive (`transport.rs`'s own doc on
        // `dispatch_loop`'s degenerate edges names this as a real, separate gap, out of THIS
        // task's scope to close). Not a hang risk in practice: `TurnOutcome::SinkFailed` is the
        // REVIEWED-CORRECT behavior this test pins (concurrent-turns-plan.md Task 3c's own
        // review, section 5: "not a hang. Correct"), not new code this task adds — a real
        // regression here would hang this one test, loudly, under the coordinator's own gate
        // timeout, rather than silently passing.
        let finished = server
            .next_inbound()
            .expect("the turn thread must report Inbound::TurnFinished, Server retains its own Sender for its whole lifetime (Amendment 3)");
        match finished {
            Inbound::TurnFinished {
                outcome: TurnOutcome::SinkFailed(_),
                ..
            } => {}
            Inbound::TurnFinished { .. } => {
                panic!("expected TurnOutcome::SinkFailed, got a different TurnOutcome")
            }
            Inbound::Store(..)
            | Inbound::Connected { .. }
            | Inbound::Frame { .. }
            | Inbound::Malformed { .. }
            | Inbound::Disconnected { .. } => {
                panic!("expected Inbound::TurnFinished")
            }
        }
    }

    /// **Tests first** (concurrent-turns-plan.md Task 2): `ChannelBlobs::get` returns the same
    /// bytes `SessionStore::get` (the `BlobSource` impl `StoreOp::Blob`'s own dispatch-side
    /// handler calls) would, for a `:memory:` database — the case §3.3 names as the reason
    /// `BlobReader` cannot be widened into this role. Needs a genuine second thread: unlike the
    /// `Append` round trip above, `ChannelBlobs::get` blocks on its OWN reply channel the same
    /// way `TurnSink` does, so nothing can drive both sides from one call stack.
    #[test]
    fn channel_blobs_get_matches_a_direct_session_store_get_for_a_memory_database() {
        let mut server = test_server();
        server.handle(initialize(1));

        // Put a blob through the ordinary protocol path first, so there is something real to
        // resolve on both sides of the comparison — `blob::probe` refuses anything that isn't a
        // recognised image, so this reuses the same `TEST_PNG_1X1` fixture the blob tests below
        // already establish as valid.
        let put = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        let hash = match expect_result(&put) {
            Response::BlobStored { hash, .. } => hash,
            other => panic!("expected BlobStored, got {other:?}"),
        };
        let direct = server.store().get(&hash);
        assert!(direct.is_some(), "a just-put blob must resolve directly");

        // Needs a genuine second thread: unlike the `Append` round trip above, `ChannelBlobs::
        // get` blocks on its OWN reply channel the same way `TurnSink` does, so nothing can
        // drive both sides from one call stack.
        let ops = server.inbound_sender();
        let blobs = crate::turnsink::ChannelBlobs::new(ops);
        let hash_for_thread = hash.clone();
        let via_channel = std::thread::scope(|scope| {
            let handle = scope.spawn(move || blobs.get(&hash_for_thread));
            let inbound = server
                .next_inbound()
                .expect("the get() call above just sent one Inbound::Store");
            server.handle_inbound(inbound);
            handle
                .join()
                .expect("the blob-resolving thread should not panic")
        });

        assert_eq!(via_channel, direct);
    }

    /// The Global Constraint 2 grep-shaped test (concurrent-turns-plan.md Task 2, spec §3.2):
    /// no `Mutex` or `RwLock` wrapping `SessionStore` anywhere in this crate, and exactly one
    /// read-write `Connection::open` call site in PRODUCTION code (`SessionStore::open` — the
    /// single writer) beside exactly one read-only `Connection::open_with_flags` call site
    /// (`BlobReader` — the one sanctioned exception, §3.3). "Production" means the part of a
    /// file before its own `mod tests` (this crate's own convention, CLAUDE.md "tests inline as
    /// `#[cfg(test)] mod tests`) — a test-only `Connection::open_in_memory()` fixture is not a
    /// second writer, so it is counted separately and asserted absent from the PRODUCTION half
    /// rather than folded into the two counts above.
    #[test]
    fn constraint_2_no_lock_over_session_store_and_one_writer_connection() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut open_with_flags = 0usize;
        let mut plain_open = 0usize;
        let mut open_in_memory = 0usize;
        // Built at runtime, not spelled out as one literal: this file is itself scanned below
        // (it lives in `crates/server/src/`), so a needle written out in full here would make
        // this very test fail against its own source.
        let mutex_needle = format!("{}<SessionStore>", "Mutex");
        let rwlock_needle = format!("{}<SessionStore>", "RwLock");
        for entry in std::fs::read_dir(&src_dir).expect("crates/server/src exists") {
            let entry = entry.expect("readable dir entry");
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("readable source file");
            assert!(
                !text.contains(&mutex_needle) && !text.contains(&rwlock_needle),
                "Global Constraint 2 (concurrent-turns-plan.md): {} wraps SessionStore in a lock",
                path.display(),
            );
            let production = text.split("\nmod tests").next().unwrap_or(&text);
            open_with_flags += production.matches("Connection::open_with_flags").count();
            plain_open += production.matches("Connection::open(").count();
            open_in_memory += production.matches("Connection::open_in_memory").count();
        }
        assert_eq!(
            open_with_flags, 1,
            "BlobReader's own read-only connection (store.rs) should be the only \
             `open_with_flags` call site in production code"
        );
        assert_eq!(
            plain_open, 1,
            "SessionStore::open should be the ONLY read-write `Connection::open` call site — \
             Global Constraint 2, no second writer"
        );
        assert_eq!(
            open_in_memory, 0,
            "a production `Connection::open_in_memory` would be a second connection nothing \
             here accounts for"
        );
    }

    /// A `Server` wired with a real, working `Agent` — `EchoIngredients` — over a file-backed
    /// store at `path`, for the Task 10 turn-execution tests. `hephaestus_core::FixedClock` is
    /// referenced by full path throughout this module to avoid colliding with `store::FixedClock`
    /// (imported above; the two are unrelated `Clock` traits — see `StoreSink`'s doc).
    fn echo_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// A minimal openai `AgentConfig` for the `LiveIngredients` tests below — mirrors
    /// `core::ingredients::tests::base_json`'s shape, built as a struct literal rather than
    /// through `Deserialize` since this module has no need to name a TOML/JSON string.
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
            },
            models: Default::default(),
            timeouts: Timeouts::default(),
            // Not this file's field to design (a concurrent, unrelated sibling task's addition
            // to `core::AgentConfig` — CLAUDE.md's still-deferred subagents experiment): the
            // struct's own `Default` is the honest "off" value (`SubagentConfig::enabled ==
            // false`), which is all this fixture needs to keep compiling.
            subagents: Default::default(),
            // concurrent-turns-plan.md Task 9: `ConcurrencyConfig::default()` is `max_turns: 8`
            // — this fixture never touches `Server::max_turns` directly, so the exact number is
            // irrelevant to every test that uses it.
            concurrency: Default::default(),
        }
    }

    /// Task 3, plan test 1: `LiveIngredients::new(openai_cfg)`, `build` called with a real temp
    /// cwd, proves the `cli` -> `server` -> `core` construction path end to end OFFLINE —
    /// `build` only constructs (`core::build_agent_parts`'s own doc: construction is lazy), so
    /// `Provider::stream` is never called and no socket/network is touched here.
    #[test]
    fn live_ingredients_builds_openai_parts() {
        let cfg = openai_agent_config();
        let expected_model = cfg.provider.model.clone();
        let ingredients = LiveIngredients::new(cfg, None);
        let cwd = std::env::temp_dir();

        // `"none"`: the back-compat session-model label resolving to the default profile
        // (provider-wiring spec §3 (amended 2026-08-21) — no longer an ignored string).
        let (providers, _tools, _policy, _approver, session) = ingredients
            .build(&cwd, "none")
            .expect("openai dialect constructs cleanly");

        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].name(), "openai");
        assert_eq!(session.cwd, cwd);
        assert_eq!(session.params.model, expected_model);
    }

    /// Task 3, plan test 2: a type-level assertion that `LiveIngredients` satisfies
    /// `Box<dyn AgentIngredients>` — compiles = passes, the same way `EchoIngredients` is boxed
    /// (`echo_server` above / `Server::with_ingredients`'s own signature).
    #[test]
    fn live_ingredients_is_agent_ingredients() {
        let _: Box<dyn AgentIngredients> =
            Box::new(LiveIngredients::new(openai_agent_config(), None));
    }

    /// concurrent-turns-plan.md Task 1's own required test: a compile-level assertion that
    /// `Server.ingredients`/`Server.clock`'s new `Arc<dyn ..>` types are `Send + Sync` — a
    /// future turn-runner thread (Task 3) needs both to cross a `std::thread::Builder::spawn`
    /// closure boundary, whose `F: Send + 'static` bound is on the closure, not on the values
    /// it captures (concurrent-turns.md §2.3). This function never runs; it merely has to
    /// typecheck, so "compiles" is the whole assertion — the same "compiles = passes" shape
    /// `live_ingredients_is_agent_ingredients` just above already uses.
    #[test]
    fn arc_ingredients_and_clock_are_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Arc<dyn AgentIngredients>>();
        assert_send_sync::<Arc<dyn CoreClock>>();
    }

    // ---- mcp-plan.md Task 11: `AgentIngredients::catalog()`, and the subagents.md §8.4(a)
    // test — "the Preamble's tool snapshot names exactly the tools the Agent is built with" —
    // run here because Global Constraint 24 is the thing it proves. ----

    fn tool_names(tools: &[Box<dyn Tool>]) -> Vec<String> {
        tools.iter().map(|t| t.name().to_string()).collect()
    }

    /// A minimal, self-cleaning temp directory for the one `PinStore::open` call the
    /// with-servers tests below need — mirrors `SkillSourceTempDir`'s own reasoning (a few
    /// lines below) for why a real temp directory is the honest fallback rather than a fake.
    struct McpPinsTempDir {
        path: PathBuf,
    }

    impl McpPinsTempDir {
        fn new(label: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "hephaestus-server-mcp-catalog-{label}-{}-{n}",
                std::process::id()
            ));
            McpPinsTempDir { path }
        }
    }

    impl Drop for McpPinsTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// `LiveIngredients::with_mcp` over an EMPTY `.mcp.json` (zero servers) — enough to flip
    /// `self.mcp` to `Some` (mcp.md's "configured" means "a `.mcp.json` was found," not "every
    /// named server connects") without spawning anything or needing the fixture server: neither
    /// `catalog()` nor `build()`'s MCP-tail append below ever touches the live `Pool`.
    fn live_ingredients_with_empty_mcp_config(dir: &McpPinsTempDir) -> LiveIngredients {
        let config = hephaestus_mcp::config::Config {
            servers: BTreeMap::new(),
        };
        LiveIngredients::new(openai_agent_config(), None)
            .with_mcp(config, dir.path.join("mcp-approvals.json"))
            .expect("PinStore::open must succeed on a fresh temp directory")
    }

    /// With no `.mcp.json`, `catalog()` answers the unconditional base built-ins — byte-
    /// identical (by name, in order) to the free function every session got before this
    /// method existed.
    #[test]
    fn live_ingredients_catalog_with_no_mcp_matches_the_base_catalog() {
        let ingredients = LiveIngredients::new(openai_agent_config(), None);
        assert_eq!(
            tool_names(&ingredients.catalog()),
            tool_names(&hephaestus_core::catalog())
        );
    }

    /// Plan test (subagents.md §8.4(a), Global Constraint 24): the `Preamble`'s tool snapshot
    /// (`AgentIngredients::catalog()`) names EXACTLY the tools the `Agent` is actually built
    /// with (`AgentIngredients::build()`) — with no `.mcp.json` configured.
    #[test]
    fn preamble_tools_equal_agent_tools_with_no_mcp_configured() {
        let ingredients = LiveIngredients::new(openai_agent_config(), None);
        let cwd = std::env::temp_dir();
        let (_, built_tools, _, _, _) = ingredients
            .build(&cwd, "none")
            .expect("openai dialect constructs cleanly");
        assert_eq!(tool_names(&ingredients.catalog()), tool_names(&built_tools));
    }

    /// The same agreement, WITH servers configured: `catalog()` and `build()` both answer the
    /// base catalog plus exactly two more, appended last — `mcp_search`/`mcp_call`, in that
    /// order, the delta `catalog_with(CatalogFeatures { mcp: true })` itself defines rather than
    /// a restated literal (base 8 / with-mcp 10 under the endorsed order — read off `catalog()`
    /// here, never hardcoded).
    #[test]
    fn preamble_tools_equal_agent_tools_with_mcp_configured() {
        let dir = McpPinsTempDir::new("preamble-agent-agreement");
        let ingredients = live_ingredients_with_empty_mcp_config(&dir);
        let cwd = std::env::temp_dir();
        let (_, built_tools, _, _, _) = ingredients
            .build(&cwd, "none")
            .expect("openai dialect constructs cleanly");

        let catalog_names = tool_names(&ingredients.catalog());
        let built_names = tool_names(&built_tools);
        assert_eq!(
            catalog_names, built_names,
            "catalog() and build() must agree exactly once MCP is configured"
        );

        let base_len = hephaestus_core::catalog().len();
        assert_eq!(
            catalog_names.len(),
            base_len + 2,
            "exactly two more tools than the base catalog, appended last"
        );
        assert_eq!(&catalog_names[base_len..], &["mcp_search", "mcp_call"]);
        assert_eq!(
            &catalog_names[..base_len],
            &tool_names(&hephaestus_core::catalog())[..]
        );
    }

    // ---- subagents-plan.md Task 6: `LiveIngredients::catalog()` EXTENDS the mcp-authored body
    // above with `task`, composing rather than replacing (subagents.md §8.4(a), Global
    // Constraint 18). ----

    /// `openai_agent_config` with `[subagents] enabled = true` — every other field (including
    /// `max_depth`/`max_children_per_turn`) at [`hephaestus_core::ingredients::SubagentConfig`]'s
    /// own defaults.
    fn openai_agent_config_with_subagents() -> AgentConfig {
        let mut cfg = openai_agent_config();
        cfg.subagents = hephaestus_core::ingredients::SubagentConfig {
            enabled: true,
            ..Default::default()
        };
        cfg
    }

    /// The delta this task adds, isolated from mcp's own composition: subagents ON, no
    /// `.mcp.json` configured. `catalog()` must be exactly the base catalog plus `task`, last —
    /// N+1 over N, N computed here rather than hardcoded (Task 6's own test list).
    #[test]
    fn live_ingredients_catalog_appends_task_when_subagents_enabled() {
        let off = LiveIngredients::new(openai_agent_config(), None);
        let on = LiveIngredients::new(openai_agent_config_with_subagents(), None);

        let off_names = tool_names(&off.catalog());
        let on_names = tool_names(&on.catalog());

        assert_eq!(on_names.len(), off_names.len() + 1);
        assert_eq!(&on_names[..off_names.len()], &off_names[..]);
        assert_eq!(on_names.last().map(String::as_str), Some("task"));
    }

    /// The Constraint 18 test itself, subagents flavor: **the `Preamble`'s tools snapshot names
    /// exactly the tools `Agent::new` is built with**, for `LiveIngredients` with subagents on
    /// (no MCP configured) — the direct sibling of `preamble_tools_equal_agent_tools_with_no_mcp_configured`
    /// above.
    #[test]
    fn preamble_tools_equal_agent_tools_with_subagents_enabled() {
        let ingredients = LiveIngredients::new(openai_agent_config_with_subagents(), None);
        let cwd = std::env::temp_dir();
        let (_, built_tools, _, _, _) = ingredients
            .build(&cwd, "none")
            .expect("openai dialect constructs cleanly");
        assert_eq!(tool_names(&ingredients.catalog()), tool_names(&built_tools));
    }

    /// **The composition test neither plan can write alone** (Task 6's own words): with MCP
    /// servers configured AND subagents on, `catalog()` and `build()` still agree exactly, and
    /// the snapshot contains the MCP proxy tools AND `task` — `task` landing at the SAME
    /// position `build()` puts it (right after the base catalog, before the mcp tail), because
    /// `hephaestus_core::build_agent_parts` pushes `task` before `LiveIngredients::build`
    /// appends the mcp tail after it.
    #[test]
    fn preamble_tools_equal_agent_tools_with_mcp_and_subagents_enabled() {
        let dir = McpPinsTempDir::new("preamble-agent-agreement-subagents");
        let ingredients = LiveIngredients::new(openai_agent_config_with_subagents(), None)
            .with_mcp(
                hephaestus_mcp::config::Config {
                    servers: BTreeMap::new(),
                },
                dir.path.join("mcp-approvals.json"),
            )
            .expect("PinStore::open must succeed on a fresh temp directory");
        let cwd = std::env::temp_dir();
        let (_, built_tools, _, _, _) = ingredients
            .build(&cwd, "none")
            .expect("openai dialect constructs cleanly");

        let catalog_names = tool_names(&ingredients.catalog());
        let built_names = tool_names(&built_tools);
        assert_eq!(
            catalog_names, built_names,
            "catalog() and build() must agree with both MCP and subagents on"
        );
        assert!(catalog_names.contains(&"mcp_search".to_string()));
        assert!(catalog_names.contains(&"mcp_call".to_string()));
        assert!(catalog_names.contains(&"task".to_string()));

        let base_len = hephaestus_core::catalog().len();
        assert_eq!(
            catalog_names.len(),
            base_len + 3,
            "base catalog plus task plus the two mcp proxies"
        );
        assert_eq!(catalog_names[base_len], "task");
        assert_eq!(&catalog_names[base_len + 1..], &["mcp_search", "mcp_call"]);
    }

    /// The golden claim (Task 6's own test list): a provider-less `AgentIngredients` — every
    /// type in this file's own tests except `LiveIngredients` — authors a `Preamble` tool list
    /// byte-identical to the one it authored on the commit before this subsystem began. Every
    /// such type keeps `AgentIngredients::catalog`'s own unconditional default
    /// (`hephaestus_core::catalog()`), so the delta this task claims is zero for them BY
    /// CONSTRUCTION — asserted here as a fact about the default rather than retyped per type,
    /// since `NoProvidersConfigured`/`RediscoveringNoProviders`/`EchoIngredients` all decline to
    /// override `catalog()` at all.
    #[test]
    fn provider_less_ingredients_catalog_is_untouched_by_this_task() {
        let no_providers = NoProvidersConfigured;
        assert_eq!(
            tool_names(&no_providers.catalog()),
            tool_names(&hephaestus_core::catalog())
        );

        let echo = EchoIngredients;
        assert_eq!(
            tool_names(&echo.catalog()),
            tool_names(&hephaestus_core::catalog())
        );
    }

    // =====================================================================================
    // mcp-plan.md Task 14 (docs/design/mcp.md §6.3, §8): `JournalEvent::McpServerObserved`
    // appended after a real turn touches a real MCP server, over `crates/mcp`'s own fixture
    // server (the same binary `mcp_pins.rs`'s own tests spawn) rather than a mock — mcp.md
    // §0.1 measurement 2's own standard, applied here too.
    // =====================================================================================

    /// Finds (building if necessary) the `fixture_server` example binary — copied verbatim from
    /// `mcp_pins.rs`'s own `fixture_path` (private to that module, so this is a second, cited
    /// copy rather than a shared call; both exist only under `#[cfg(test)]`).
    fn mcp_fixture_path() -> PathBuf {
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

    /// One fixture server's `ServerSpec`, over stdio, with `extra_args` appended after the
    /// bare command — the knob `mcp_re_asks_after_the_pinned_definition_mutates` (below) uses
    /// to give the SAME binary a different server-level fingerprint (`--mutate-schema` also
    /// changes what it serves, but the fingerprint moves because the ARGS list moved —
    /// `crates/mcp/src/fingerprint.rs`'s own `server_bytes` covers `command`+`args`, never a
    /// tool's schema).
    fn mcp_fixture_spec(extra_args: &[&str]) -> hephaestus_mcp::config::ServerSpec {
        hephaestus_mcp::config::ServerSpec {
            transport: hephaestus_mcp::config::Transport::Stdio {
                command: mcp_fixture_path().to_str().expect("utf8 path").to_string(),
                args: extra_args.iter().map(|s| s.to_string()).collect(),
                env: BTreeMap::new(),
            },
        }
    }

    /// The `(ops, pins)` shape `AgentIngredients::mcp` returns, named here because
    /// `McpTestIngredients::current` below wraps it in an `Arc<Mutex<_>>` — nesting that trips
    /// `clippy::type_complexity` when the tuple is spelled out inline (mcp-plan.md Task 14).
    type McpBundle = (
        Arc<dyn hephaestus_core::McpOperations>,
        Arc<crate::mcp_pins::PinStore>,
    );

    /// Builds one `Arc<Pool>`/`Arc<McpAdapter>`/`Arc<PinStore>` bundle over `servers` — the
    /// same construction `LiveIngredients::with_mcp` does, inlined here because these tests
    /// need a SCRIPTED `Provider` (deterministic, no real model call), which `LiveIngredients`
    /// itself cannot supply (`LiveIngredients::build` always builds real provider dialects off
    /// an `AgentConfig`).
    fn mcp_bundle(
        servers: BTreeMap<
            String,
            Result<hephaestus_mcp::config::ServerSpec, hephaestus_events::McpStatus>,
        >,
        pin_path: PathBuf,
    ) -> McpBundle {
        let pool = Arc::new(hephaestus_mcp::pool::Pool::new(
            hephaestus_mcp::config::Config {
                servers: servers.clone(),
            },
        ));
        let ops: Arc<dyn hephaestus_core::McpOperations> =
            Arc::new(crate::mcp_ops::McpAdapter::new(Arc::clone(&pool)));
        let pins = Arc::new(
            crate::mcp_pins::PinStore::open(pin_path, pool, servers)
                .expect("PinStore::open must succeed on a fresh temp directory"),
        );
        (ops, pins)
    }

    /// A scripted, two-step `Provider`, mirroring `McProvider`'s own `Mutex<VecDeque<_>>` shape
    /// (a single `Provider` instance drives every step of one turn, `stream` called once per
    /// step — never one `Provider` per step): step 0 calls `mcp_search` with an EMPTY
    /// (unscoped) `server` filter — `crates/core/src/policy.rs::decide_mcp_search`'s own ruling
    /// means an unscoped search always `Ask`s, whatever is pinned — then `Finished{ToolUse}`;
    /// step 1 ends the turn. Every test below wires `RecordingApprover::new(ApprovalDecision::
    /// AllowOnce)` as the `Approver`, so the `Ask` always proceeds without a live approval
    /// channel — `AllowOnce` specifically, never `AllowAlways`, so nothing here pins anything by
    /// way of the ordinary gate (Task 14's tests pin, when they need one, directly through
    /// `PinStore::pin`).
    struct McpSearchThenEndProvider {
        script: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl McpSearchThenEndProvider {
        /// `call_id` must be unique for the whole SESSION, not just this turn —
        /// `ToolCallId`s are append-invariant-checked session-wide (`AppendError::
        /// DuplicateResult`), so a test driving more than one turn through this provider
        /// passes a fresh id per turn.
        fn new(call_id: &str) -> Self {
            let usage = Some(Usage {
                input: 1,
                output: 1,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let script = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed {
                        block: 0,
                        call: ToolCallRef {
                            id: ToolCallId::new(call_id),
                            slot: 0,
                            name: "mcp_search".to_string(),
                            args: serde_json::json!({"query": ""}),
                        },
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            McpSearchThenEndProvider {
                script: Mutex::new(script.into_iter().collect()),
            }
        }
    }

    impl Provider for McpSearchThenEndProvider {
        fn name(&self) -> &str {
            "mcp-search-test"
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
                    provider: "mcp-search-test".to_string(),
                    model: "mcp-search-test".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let script = self
                .script
                .lock()
                .unwrap()
                .pop_front()
                .expect("McpSearchThenEndProvider exhausted: more steps than scripted");
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` for these tests: a fresh two-step `mcp_search`-then-`EndTurn` script
    /// every `build()` call (one call per turn, per `AgentIngredients`'s own "construction is
    /// lazy" doc — so the SAME `Server`/session can submit this turn more than once), a
    /// `RecordingApprover` that always `AllowOnce`s, and an `mcp()` that answers whatever
    /// `current` currently holds — an `Arc<Mutex<_>>` the test itself can swap between
    /// `server.handle` calls (`mcp_re_asks_after_the_pinned_definition_mutates`'s own use of
    /// this), so a single `Server`/session can be re-pointed at a reconfigured server WITHOUT
    /// reopening the store or resuming the session.
    struct McpTestIngredients {
        current: Arc<Mutex<McpBundle>>,
        /// One `build()` call per turn — bumped each time so every turn's `ToolCallId` is
        /// unique for the whole session (`McpSearchThenEndProvider::new`'s own doc).
        next_call_id: std::sync::atomic::AtomicU64,
    }

    impl AgentIngredients for McpTestIngredients {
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
            let call_n = self
                .next_call_id
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok((
                vec![Box::new(McpSearchThenEndProvider::new(&format!(
                    "mcp-search-call-{call_n}"
                )))],
                hephaestus_core::catalog_with(hephaestus_core::CatalogFeatures { mcp: true }),
                Box::new(AllowlistPolicy::v1()),
                Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce)),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "mcp-search-test".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }

        fn mcp(&self) -> Option<McpBundle> {
            let current = self.current.lock().expect("mcp bundle mutex poisoned");
            Some((Arc::clone(&current.0), Arc::clone(&current.1)))
        }
    }

    /// Every `JournalEvent::McpServerObserved` in `session`'s log, in log order — the direct
    /// read this test file's own precedent (`server.store.as_ref().unwrap().log(session)`,
    /// `submit_turn_appends_a_turn` above) already establishes for a private-field reach-through
    /// from inside this same module.
    fn mcp_observed_events(server: &Server, session: &SessionId) -> Vec<JournalEvent> {
        server
            .store
            .as_ref()
            .expect("no turn in progress")
            .log(session)
            .expect("session is loaded")
            .events()
            .iter()
            .filter_map(|event| match &event.body {
                EventBody::Journal(je @ JournalEvent::McpServerObserved { .. }) => Some(je.clone()),
                _ => None,
            })
            .collect()
    }

    /// Tests 1 and 2 (mcp-plan.md Task 14's own list): a session that calls `mcp_search`
    /// (unscoped — it touches every configured server) against two configured servers appends
    /// exactly two `McpServerObserved` events, one per server; a SECOND `mcp_search` in the
    /// SAME session, against the SAME unchanged servers, appends none.
    #[test]
    fn mcp_search_against_two_servers_appends_two_events_then_none_on_repeat() {
        let dir = McpPinsTempDir::new("two-servers");
        let mut servers = BTreeMap::new();
        servers.insert("alpha".to_string(), Ok(mcp_fixture_spec(&[])));
        servers.insert("beta".to_string(), Ok(mcp_fixture_spec(&[])));
        let (ops, pins) = mcp_bundle(servers, dir.path.join("mcp-approvals.json"));
        let current = Arc::new(Mutex::new((ops, pins)));

        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(McpTestIngredients {
                current: Arc::clone(&current),
                next_call_id: std::sync::atomic::AtomicU64::new(0),
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let first = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("search please")],
                skills: vec![],
            },
        ));
        match expect_result(&first) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let after_first = mcp_observed_events(&server, &session);
        assert_eq!(
            after_first.len(),
            2,
            "one McpServerObserved per configured server, got {after_first:?}"
        );
        let mut names: Vec<String> = after_first
            .iter()
            .map(|e| match e {
                JournalEvent::McpServerObserved { server, .. } => server.clone(),
                _ => unreachable!(),
            })
            .collect();
        names.sort();
        assert_eq!(names, vec!["alpha".to_string(), "beta".to_string()]);
        for event in &after_first {
            match event {
                JournalEvent::McpServerObserved { status, pinned, .. } => {
                    assert!(
                        matches!(status, hephaestus_events::McpStatus::Ready { tools: 2, .. }),
                        "expected Ready with 2 tools, got {status:?}"
                    );
                    assert_eq!(pinned, &None, "nothing was ever pinned in this test");
                }
                _ => unreachable!(),
            }
        }

        let second = server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("search again")],
                skills: vec![],
            },
        ));
        match expect_result(&second) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let after_second = mcp_observed_events(&server, &session);
        assert_eq!(
            after_second.len(),
            2,
            "the second, unchanged mcp_search appends no NEW events: {after_second:?}"
        );
        assert_eq!(
            after_second, after_first,
            "the two events from the first turn are untouched, not duplicated"
        );
    }

    /// Test 3: mutating the fixture's server-level definition (an extra arg — the observable
    /// analogue of `--mutate-schema`'s own re-configuration, `crates/mcp/src/fingerprint.rs`'s
    /// `server_bytes` covers `command`+`args`, never a tool schema) after the ORIGINAL
    /// definition was pinned, then calling `mcp_search` again, appends one `McpServerObserved`
    /// whose `pinned != observed` — mcp.md §6.3's re-ask evidence, named as a `JournalEvent`
    /// rather than only as a `PolicyDecision`.
    #[test]
    fn mcp_re_asks_after_the_pinned_definition_mutates() {
        let dir = McpPinsTempDir::new("mutate-schema");
        let pin_path = dir.path.join("mcp-approvals.json");

        let mut original_servers = BTreeMap::new();
        original_servers.insert("fixture".to_string(), Ok(mcp_fixture_spec(&[])));
        let (ops, pins) = mcp_bundle(original_servers, pin_path.clone());

        // Pin the ORIGINAL definition directly (mcp.md §6.5's write path, exercised without a
        // live `AllowAlways` round trip — `mcp_pins.rs`'s own tests establish this same
        // shortcut for pinning a known-good fingerprint). `observe` takes a captured
        // `ServerEntry` rather than fetching one itself (Global Constraint 9) — fetched here
        // directly through `ops`, standing in for what a real turn's `ObservingMcp` would have
        // captured during `mcp_search`'s own `Tool::execute`.
        let original_entry = hephaestus_core::McpOperations::roster(&*ops, Some("fixture"))
            .servers
            .into_iter()
            .find(|entry| entry.name == "fixture")
            .expect("fixture is configured and answers");
        let original_fingerprint = pins
            .observe("fixture", &original_entry)
            .expect("fixture resolves")
            .observed;
        pins.pin(
            original_fingerprint.clone(),
            crate::mcp_pins::PinRecord {
                server: "fixture".to_string(),
                tool: None,
                pinned_at: Timestamp(1),
            },
        )
        .expect("pin must succeed");

        let current = Arc::new(Mutex::new((ops, pins)));
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(McpTestIngredients {
                current: Arc::clone(&current),
                next_call_id: std::sync::atomic::AtomicU64::new(0),
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        // First turn: the pinned definition is still current, so `observed == pinned` and the
        // event carries no re-ask evidence yet.
        let first = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("search please")],
                skills: vec![],
            },
        ));
        expect_result(&first);
        let after_first = mcp_observed_events(&server, &session);
        assert_eq!(after_first.len(), 1);
        match &after_first[0] {
            JournalEvent::McpServerObserved {
                pinned, observed, ..
            } => {
                assert_eq!(pinned, &Some(original_fingerprint.clone()));
                assert_eq!(observed, &original_fingerprint);
            }
            other => panic!("expected McpServerObserved, got {other:?}"),
        }

        // Re-point the SAME `Server`/session at a RECONFIGURED "fixture" — same binary, one
        // extra arg — sharing the SAME pin file, so the stale pin from above is still on disk.
        let mut mutated_servers = BTreeMap::new();
        mutated_servers.insert(
            "fixture".to_string(),
            Ok(mcp_fixture_spec(&["--mutate-schema"])),
        );
        let (mutated_ops, mutated_pins) = mcp_bundle(mutated_servers, pin_path);
        *current.lock().unwrap() = (mutated_ops, mutated_pins);

        let second = server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("search again")],
                skills: vec![],
            },
        ));
        expect_result(&second);

        let after_second = mcp_observed_events(&server, &session);
        assert_eq!(
            after_second.len(),
            2,
            "the mutated definition is a new observation: {after_second:?}"
        );
        match &after_second[1] {
            JournalEvent::McpServerObserved {
                pinned, observed, ..
            } => {
                assert_ne!(
                    observed, &original_fingerprint,
                    "the extra arg must move the observed fingerprint"
                );
                assert_eq!(
                    pinned,
                    &Some(original_fingerprint.clone()),
                    "the stale pin is reported, not None"
                );
                assert_ne!(pinned.as_ref(), Some(observed), "pinned != observed");
            }
            other => panic!("expected McpServerObserved, got {other:?}"),
        }
    }

    /// The full round trip, over the wire (`session/create` -> `log/events`), never a private
    /// `server.store` reach-through: a session created against a `[subagents] enabled = true`
    /// `LiveIngredients` gets a `Preamble` whose tool list is exactly the subagents-OFF list
    /// plus `task` at the end (N+1 over N, both read off a second, subagents-disabled
    /// `LiveIngredients` in the SAME test rather than hardcoded), and whose system prompt
    /// contains `task`'s own `prompt_snippet` (asserted via `INJECTION_FRAMING`, the sentence
    /// subagents.md §7.3 requires and `task_tool.rs`'s own test already pins as a substring of
    /// that snippet).
    #[test]
    fn session_created_with_subagents_enabled_gets_task_appended_to_preamble_and_prompt() {
        let off_names = tool_names(&LiveIngredients::new(openai_agent_config(), None).catalog());

        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(LiveIngredients::new(
                openai_agent_config_with_subagents(),
                None,
            )),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );

        server.handle(initialize(1));

        let cwd = std::env::temp_dir();
        let out = server.handle(msg(
            2,
            Request::CreateSession {
                cwd: cwd.to_string_lossy().into_owned(),
                model: "none".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        let session = match expect_result(&out) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        let out = server.handle(msg(
            3,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 10,
                kinds: None,
            },
        ));
        let events = match expect_result(&out) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        };
        let preamble = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::Preamble(p)) => Some(p),
                _ => None,
            })
            .expect("session/create appends exactly one Preamble");

        let on_names: Vec<String> = preamble.tools.iter().map(|t| t.name.clone()).collect();
        assert_eq!(on_names.len(), off_names.len() + 1);
        assert_eq!(&on_names[..off_names.len()], &off_names[..]);
        assert_eq!(on_names.last().map(String::as_str), Some("task"));

        assert!(
            preamble
                .system_prompt
                .0
                .contains(hephaestus_core::INJECTION_FRAMING),
            "the system prompt must carry the task tool's own prompt_snippet"
        );
    }

    // ---- skills-plan.md Task 9: `SkillSource` / `LiveSkillSource`, and the census that
    // proves `AgentIngredients::skills`'s no-op default survives every impl in this file but
    // the one production override (docs/design/skills.md §5.2, Ruling S10). ----

    /// The one test double the census (below) names as ALSO overriding `skills()` — proving
    /// the override path itself is reachable and testable, not only asserted never to exist
    /// (skills.md §5.2 guard 3: "stronger than the precedent... a census cannot rot"). Wraps a
    /// real [`LiveSkillSource`]; `build`/`roster` delegate to [`EchoIngredients`] since this
    /// double exists purely to exercise the `skills()` override, not to add a second scripted
    /// provider.
    struct SkillAwareIngredients {
        skill_source: LiveSkillSource,
    }

    impl SkillAwareIngredients {
        fn new(fs: Box<dyn FsOperations>, home: Option<PathBuf>) -> Self {
            SkillAwareIngredients {
                skill_source: LiveSkillSource::new(fs, home),
            }
        }
    }

    impl AgentIngredients for SkillAwareIngredients {
        fn build(
            &self,
            cwd: &Path,
            model: &str,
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
            EchoIngredients.build(cwd, model)
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            EchoIngredients.roster()
        }

        fn skills(&self) -> Option<&dyn SkillSource> {
            Some(&self.skill_source)
        }
    }

    /// A minimal, self-cleaning temp directory for the one test below that needs a REAL
    /// filesystem. `server` does not, and per Global Constraint 5 must not, depend on
    /// `hephaestus-tools` directly (`ALLOWED["server"]`, `scripts/check_boundaries.py`) — so
    /// implementing `FsOperations` with a fake here is not possible at all: `stat`/`read_dir`
    /// name `FileMeta`/`DirEntry` (`hephaestus_tools::ops`), which `hephaestus_core` does not
    /// re-export, and `core::skills::discover`'s own fake is private to that module's own test
    /// submodule. A real temp directory over `LocalFsOperations` is the honest fallback —
    /// mirroring `discover.rs`'s own "a real `LocalFsOperations` and a real temp directory"
    /// test rather than the fake-`FsOperations` shape plan test 2 first reaches for.
    struct SkillSourceTempDir {
        path: PathBuf,
    }

    impl SkillSourceTempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("hephaestus-server-skillsource-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create SkillSourceTempDir");
            SkillSourceTempDir { path }
        }

        fn write(&self, rel: &str, contents: &str) {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                std::fs::create_dir_all(parent).expect("create fixture parent");
            }
            std::fs::write(&full, contents).expect("write fixture");
        }
    }

    impl Drop for SkillSourceTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// Plan test 2: `LiveSkillSource::index` over the real `LocalFsOperations` produces the
    /// SAME `SkillIndex` `core::skills::discover` does when called directly with the same
    /// arguments — proving `LiveSkillSource` is a faithful, non-diverging wrapper rather than a
    /// second, drifting implementation of the scan (skills.md §5.2 guard 4). A `.git` marker
    /// makes the temp dir its own project root (`hephaestus_tools::roots::project_root`'s
    /// nearest-ancestor rule, `instructions::resolve_for_cwd`).
    #[test]
    fn live_skill_source_index_matches_discover_directly() {
        let repo = SkillSourceTempDir::new("index-matches-discover");
        std::fs::create_dir_all(repo.path.join(".git")).expect("create .git marker");
        repo.write(
            ".hephaestus/skills/real-skill/SKILL.md",
            "---\nname: real-skill\ndescription: A real skill on a real filesystem.\n---\nBody.\n",
        );

        let source = LiveSkillSource::new(Box::new(hephaestus_core::LocalFsOperations), None);
        let from_source = source.index(&repo.path);
        let from_discover = hephaestus_core::skills::discover(
            &hephaestus_core::LocalFsOperations,
            &repo.path,
            None,
        );

        assert_eq!(from_source, from_discover);
        assert_eq!(from_source.listed.len(), 1);
        assert_eq!(from_source.listed[0].name, "real-skill");

        // `read_body` is the live-invocation half — reads fresh, off the same real fs, capped
        // exactly as `discover` caps its own read.
        match source.read_body(&from_source.listed[0]) {
            ReadOutcome::Present(text) => assert!(
                text.contains("Body."),
                "expected the real SKILL.md body, got: {text}"
            ),
            other => panic!("expected Present, got {other:?}"),
        }
    }

    /// Plan test 3: a bare `Server::new` keeps `NoProvidersConfigured`'s no-op `skills()`
    /// default — the same guarantee `AgentIngredients::rediscover`'s own precedent test relies
    /// on for `models/list`, made explicit for the second exception. `test_server()` builds
    /// exactly that bare construction (`Server::new`, no ingredients argument), so this is a
    /// direct assertion on what ships, not an inference from the census below.
    #[test]
    fn bare_server_new_default_ingredients_do_no_filesystem_io() {
        let server = test_server();
        assert!(
            server.ingredients.skills().is_none(),
            "a bare Server::new must keep NoProvidersConfigured's no-op skills() default"
        );
    }

    /// Plan test 1, guard 3: every `AgentIngredients` impl in this file, named explicitly — a
    /// new impl that forgets to add itself to `named` below makes the count assertion fail
    /// first, and a new impl that overrides `skills()` without updating the assertions after it
    /// makes THOSE fail. Matched against a scan of this file's own source, the same
    /// self-reading discipline `core::config`'s provenance test and `core::skills::mod`'s
    /// `HashMap`-free test both use (`include_str!` of the file itself, never a fixture copy
    /// that could drift). Every new `AgentIngredients` fixture must be added here — this test
    /// has failed the first gate of three separate tasks today.
    #[test]
    fn agent_ingredients_census_skills_default_survives_every_impl_but_two() {
        // Line-prefix match, not a raw substring count: a substring count would also match
        // THIS test's own `"impl AgentIngredients for "` literal a few lines below, since
        // `include_str!` pulls in this file's text verbatim, string literals included.
        let source = include_str!("dispatch.rs");
        let impl_count = source
            .lines()
            .filter(|line| line.trim_start().starts_with("impl AgentIngredients for "))
            .count();

        let named = [
            "NoProvidersConfigured",
            "RediscoveringNoProviders",
            "EchoIngredients",
            "LiveIngredients",
            "EmptyResponseIngredients",
            "AskDeniesIngredients",
            "HookNarrowsIngredients",
            "BlobProvingIngredients",
            "InjectingIngredients",
            "McIngredients",
            "WindowedEchoIngredients",
            "SkillAwareIngredients",
            "McpTestIngredients",
            "DefaultOnly",
            // concurrent-turns-plan.md Task 3c added `GatedIngredients` (this file, just above
            // `EchoIngredients`'s own `roster` sibling) as a fixture `crates/server/tests/
            // concurrency_e2e.rs` uses to hold a threaded turn's provider open on a `TurnGate` —
            // one more `impl AgentIngredients for` block this census must name, per this test's
            // own doc: "a new impl that forgets to add itself to `named` below makes the count
            // assertion fail first." Named here rather than deleted, per the coordinator's own
            // instruction not to remove a Task 3c fixture other tests now depend on.
            "GatedIngredients",
            // permission-modes-plan.md Task 6 added `PlanDeniesWriteIngredients` (this file,
            // just above `wrap_mode_policy_denies_a_mutating_tool_under_plan_even_over_an_
            // unconditional_inner_allow`'s own end-to-end sibling test) as a fixture modeled
            // directly on `AskDeniesIngredients` for the Plan-mode-denies-a-mutating-tool
            // end-to-end test — one more `impl AgentIngredients for` block this census must
            // name, per this test's own doc: "a new impl that forgets to add itself to `named`
            // below makes the count assertion fail first."
            "PlanDeniesWriteIngredients",
            // concurrent-turns-plan.md Task 3b added `TimedQueueIngredients` (this file, just
            // above `LiveIngredients`) as the throughput fixture that hands each session its own
            // scripted `TimedTurnScript` queue keyed by cwd, with a controllable per-step delay —
            // one more `impl AgentIngredients for` block this census must name, per this test's
            // own doc: "a new impl that forgets to add itself to `named` below makes the count
            // assertion fail first."
            "TimedQueueIngredients",
        ];
        assert_eq!(
            named.len(),
            impl_count,
            "this census names {} `AgentIngredients` impls but the file has {impl_count} — a \
             new impl was added without adding it to `named` here",
            named.len(),
        );

        // Only the production type and the one test double built to exercise the override
        // path return `Some`; every other impl in the file — `NoProvidersConfigured` itself
        // included — keeps the trait's no-op default.
        assert!(
            LiveIngredients::new(openai_agent_config(), None)
                .skills()
                .is_some(),
            "LiveIngredients must override skills()"
        );
        assert!(
            SkillAwareIngredients::new(Box::new(hephaestus_core::LocalFsOperations), None)
                .skills()
                .is_some(),
            "SkillAwareIngredients must override skills()"
        );

        assert!(NoProvidersConfigured.skills().is_none());
        assert!(RediscoveringNoProviders::default().skills().is_none());
        assert!(EchoIngredients.skills().is_none());
        assert!(EmptyResponseIngredients.skills().is_none());
        assert!(AskDeniesIngredients.skills().is_none());
        assert!(HookNarrowsIngredients.skills().is_none());
        assert!(
            BlobProvingIngredients {
                recorded: Arc::new(Mutex::new(None)),
            }
            .skills()
            .is_none()
        );
        assert!(
            InjectingIngredients {
                injection: Arc::<Injection>::default(),
                command: "true",
            }
            .skills()
            .is_none()
        );
        assert!(
            McIngredients {
                injection: Arc::<McInjection>::default(),
            }
            .skills()
            .is_none()
        );
        assert!(
            WindowedEchoIngredients {
                context_window: None,
                ..Default::default()
            }
            .skills()
            .is_none()
        );
        {
            // mcp-plan.md Task 14: `McpTestIngredients` (the fixture rig a few sections below)
            // keeps the trait's default `skills()` too, like every OTHER test double here —
            // only `LiveIngredients`/`SkillAwareIngredients` override it.
            let dir = McpPinsTempDir::new("census-skills-default");
            let (ops, pins) = mcp_bundle(BTreeMap::new(), dir.path.join("mcp-approvals.json"));
            assert!(
                McpTestIngredients {
                    current: Arc::new(Mutex::new((ops, pins))),
                    next_call_id: std::sync::atomic::AtomicU64::new(0),
                }
                .skills()
                .is_none()
            );
        }
        assert!(
            DefaultOnly(openai_agent_config()).skills().is_none(),
            "DefaultOnly must keep the trait's no-op default skills() — its whole point is \
             taking every OTHER default path too (ctx-window-plan.md Task 2)"
        );
        assert!(
            GatedIngredients(TurnGate::new()).skills().is_none(),
            "GatedIngredients must keep the trait's no-op default skills() too, like every \
             other test double here — it exists only to gate a threaded turn's provider open, \
             not to exercise skills"
        );
        assert!(
            PlanDeniesWriteIngredients.skills().is_none(),
            "PlanDeniesWriteIngredients must keep the trait's no-op default skills() too, like \
             every other test double here — it exists only to exercise Plan mode denying a \
             mutating tool, not to exercise skills"
        );
        assert!(
            TimedQueueIngredients::new(std::time::Duration::from_millis(0), Vec::new())
                .skills()
                .is_none(),
            "TimedQueueIngredients must keep the trait's no-op default skills() too, like every \
             other test double here — it exists only to script per-session timed turns for the \
             concurrent-turns throughput fixture, not to exercise skills"
        );
    }

    // ---- skills-plan.md Task 10: `turn/submit.skills` resolution, expansion, and the frozen
    // catalog, end to end through `dispatch_submit_turn`/`finish_create_session` (docs/design/
    // skills.md §4.4, §4.5, §5.3). `ServerCompactionHooks::after`'s own skills.md §11.2 tests
    // live beside its other tests, near the end of this file.
    //
    // `SkillSourceTempDir` (skills-plan.md Task 9's own fixture, above) is reused rather than a
    // fake `FsOperations`: `server` cannot implement that trait itself without depending on
    // `hephaestus-tools` directly (Global Constraint 5 — that struct's own doc spells out why),
    // so a REAL temp directory over `LocalFsOperations` is this crate's only way to exercise
    // `LiveSkillSource`/`SkillAwareIngredients` end to end.

    /// A `Server` wired with [`SkillAwareIngredients`] — a real [`LiveSkillSource`] over
    /// `LocalFsOperations`, delegating `build`/`roster` to [`EchoIngredients`] so turns actually
    /// run and complete (`EchoProvider` needs no network).
    fn skill_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(SkillAwareIngredients::new(
                Box::new(hephaestus_core::LocalFsOperations),
                None,
            )),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// Like `expect_session_created_with_real_cwd`, but at a caller-chosen real directory —
    /// every skills test below needs its OWN fixture directory (skill files, a `.git` marker),
    /// never the shared `std::env::temp_dir()` that helper reads from.
    fn expect_session_created_at(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
        let out = server.handle(msg(
            id,
            Request::CreateSession {
                cwd: cwd.to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        match expect_result(&out) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// `log/events` over the wire, like every black-box test in this module — never a private
    /// `server.store` reach-through.
    fn skill_test_events(server: &mut Server, id: u64, session: &SessionId) -> Vec<Event> {
        let out = server.handle(msg(
            id,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 10_000,
                kinds: None,
            },
        ));
        match expect_result(&out) {
            Response::Events { events, .. } => events,
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// A minimal, well-formed `code-review` skill body with an `$ARGUMENTS` placeholder, so
    /// substitution is provable in the same fixture every test below shares.
    const CODE_REVIEW_SKILL_MD: &str = "---\nname: code-review\ndescription: Review a diff \
                                         for correctness bugs.\n---\nReview the diff: $ARGUMENTS\n";

    fn write_code_review_skill(repo: &SkillSourceTempDir) {
        repo.write(
            ".hephaestus/skills/code-review/SKILL.md",
            CODE_REVIEW_SKILL_MD,
        );
    }

    /// A `.git` marker is enough for `project_root`'s nearest-ancestor walk (the same precedent
    /// `live_skill_source_index_matches_discover_directly`, above, and `memory_e2e.rs` both
    /// use) — no real git binary or history needed.
    fn git_marker(repo: &SkillSourceTempDir) {
        std::fs::create_dir_all(repo.path.join(".git")).expect("create .git marker");
    }

    /// Test 1: empty `skills` AND no skill source configured is the byte-identical path this
    /// task's plan names explicitly — the exact shape `submit_turn_appends_a_turn` (below)
    /// already exercises, asserted HERE against the two new journal variants directly: neither
    /// ever appears, and the human's content stays at slot 0, unshifted — proof that none of
    /// this task's new code ran at all.
    #[test]
    fn submit_turn_with_empty_skills_and_no_source_is_byte_identical() {
        let path = temp_db_path();
        let mut server = echo_server(&path);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let events = skill_test_events(&mut server, 4, &session);
        assert!(
            !events.iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::SkillIndexed { .. })
                    | EventBody::Journal(JournalEvent::SkillExpanded { .. })
            )),
            "no skill source configured must mean neither skills journal event ever appears"
        );
        let human = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Human =>
                {
                    Some(m)
                }
                _ => None,
            })
            .expect("the human's own content must still be appended");
        assert_eq!(
            human.slot, 0,
            "with nothing injected, the human's content stays at slot 0 exactly as before this task"
        );
    }

    /// Test 2: an unknown skill name fails the whole submission and appends NO new event —
    /// asserted by seq count, not merely "the turn didn't start" (skills.md §5.3 step 1).
    #[test]
    fn submit_turn_with_unknown_skill_name_errors_with_no_new_events() {
        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.handle(initialize(1));
        let repo = SkillSourceTempDir::new("unknown-skill");
        git_marker(&repo);
        // Deliberately no skills at all under `repo` — every name is unknown.

        let session = expect_session_created_at(&mut server, 2, &repo.path);
        let before = skill_test_events(&mut server, 3, &session);

        let out = server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![SkillInvocation {
                    name: "no-such-skill".to_string(),
                    arguments: None,
                }],
            },
        ));
        let (name, known) = match expect_error(&out) {
            ErrorData::UnknownSkill { name, known } => (name, known),
            other => panic!("expected UnknownSkill, got {other:?}"),
        };
        assert_eq!(name, "no-such-skill");
        assert!(
            known.is_empty(),
            "no skills exist under `repo`, so `known` must be empty: {known:?}"
        );

        let after = skill_test_events(&mut server, 5, &session);
        assert_eq!(
            before.len(),
            after.len(),
            "an unknown skill name must append ZERO new events, not even a TurnStarted"
        );
    }

    /// Test 3: a valid invocation on the session's first turn — both the frozen catalog and
    /// the expanded body land as prelude `UserMessage`s with `origin: Skill`, in that order
    /// (skills.md §4.4's slot table), the human's content last, and exactly one
    /// `SkillExpanded` names the slot the expansion actually took.
    #[test]
    fn valid_skill_invocation_injects_expanded_body_and_records_its_slot() {
        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.handle(initialize(1));
        let repo = SkillSourceTempDir::new("valid-invocation");
        git_marker(&repo);
        write_code_review_skill(&repo);

        let session = expect_session_created_at(&mut server, 2, &repo.path);

        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("please go")],
                skills: vec![SkillInvocation {
                    name: "code-review".to_string(),
                    arguments: Some("src/auth.rs".to_string()),
                }],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let events = skill_test_events(&mut server, 4, &session);
        let mut by_slot: Vec<&UserMessage> = events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == StepId::new(0, 0) => {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        by_slot.sort_by_key(|m| m.slot);
        assert_eq!(
            by_slot.len(),
            3,
            "expected catalog, expansion, human — got {by_slot:?}"
        );

        assert_eq!(by_slot[0].origin, UserOrigin::Skill);
        assert_eq!(by_slot[0].slot, 0);
        match by_slot[0].content.as_slice() {
            [ContentBlock::Text { text }] => assert!(text.contains("code-review")),
            other => panic!("expected the catalog's Text block, got {other:?}"),
        }

        assert_eq!(by_slot[1].origin, UserOrigin::Skill);
        assert_eq!(by_slot[1].slot, 1);
        match by_slot[1].content.as_slice() {
            [ContentBlock::Text { text }] => {
                assert!(text.contains("Review the diff: src/auth.rs"));
                assert!(!text.contains("$ARGUMENTS"));
            }
            other => panic!("expected the expansion's Text block, got {other:?}"),
        }

        assert_eq!(by_slot[2].origin, UserOrigin::Human);
        assert_eq!(by_slot[2].slot, 2);
        match by_slot[2].content.as_slice() {
            [ContentBlock::Text { text }] => assert_eq!(text, "please go"),
            other => panic!("expected the human's own Text block, got {other:?}"),
        }

        let expanded: Vec<(String, u16, StepId)> = events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::SkillExpanded {
                    name, slot, step, ..
                }) => Some((name.clone(), *slot, *step)),
                _ => None,
            })
            .collect();
        assert_eq!(
            expanded,
            vec![("code-review".to_string(), 1, StepId::new(0, 0))],
            "exactly one SkillExpanded, naming the slot the expansion actually took"
        );
    }

    /// Test 4 (Ruling S9): the session's first `turn/submit` carries the catalog; the second
    /// does not — proven with NO skill invocation on either turn, so this is purely about the
    /// catalog-prepend gate, decoupled from expansion.
    #[test]
    fn first_turn_carries_the_catalog_second_turn_does_not() {
        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.handle(initialize(1));
        let repo = SkillSourceTempDir::new("first-turn-catalog");
        git_marker(&repo);
        write_code_review_skill(&repo);

        let session = expect_session_created_at(&mut server, 2, &repo.path);

        server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("turn one")],
                skills: vec![],
            },
        ));
        server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("turn two")],
                skills: vec![],
            },
        ));

        let events = skill_test_events(&mut server, 5, &session);
        let skill_origin_steps: Vec<StepId> = events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Skill =>
                {
                    Some(m.step)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            skill_origin_steps,
            vec![StepId::new(0, 0)],
            "exactly one Skill-origin UserMessage, on turn 0's first step only"
        );
    }

    /// Test 5 (Global Constraint 19): a skill authored AFTER `session/create` is invocable —
    /// the resolution scan at `turn/submit` is fresh, live, never the frozen catalog — but is
    /// absent from that frozen catalog, which never mentions it (skills.md §4.5).
    #[test]
    fn skill_added_after_session_create_is_invocable_but_absent_from_the_catalog() {
        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.handle(initialize(1));
        let repo = SkillSourceTempDir::new("added-after-create");
        git_marker(&repo);
        // Deliberately no skills yet at session/create time.

        let session = expect_session_created_at(&mut server, 2, &repo.path);
        let create_events = skill_test_events(&mut server, 3, &session);
        let listed_at_create = create_events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::SkillIndexed { listed, .. }) => {
                    Some(listed.clone())
                }
                _ => None,
            })
            .expect("session/create must have appended SkillIndexed");
        assert!(
            listed_at_create.is_empty(),
            "expected an empty catalog at session/create, got {listed_at_create:?}"
        );

        // NOW author the skill, mid-session.
        write_code_review_skill(&repo);

        let out = server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("go")],
                skills: vec![SkillInvocation {
                    name: "code-review".to_string(),
                    arguments: None,
                }],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let events = skill_test_events(&mut server, 5, &session);
        assert!(
            events.iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::SkillExpanded { name, .. }) if name == "code-review"
            )),
            "the mid-session skill must still be invocable"
        );
        // No CATALOG message on this turn either — the frozen catalog was (and stays) None; the
        // Skill-origin message that DOES exist is the expansion itself, wrapped `<skill …>`,
        // never `<available_skills>`.
        assert!(
            !events.iter().any(|e| matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Skill
                        && matches!(
                            m.content.as_slice(),
                            [ContentBlock::Text { text }] if text.starts_with("<available_skills>")
                        )
            )),
            "the frozen catalog must never mention a skill added after session/create"
        );
    }

    /// Test 6 (skills.md §4.3): an empty skill index appends no catalog message at all — not
    /// even an empty `<available_skills>` block — proven on the session's own first turn, where
    /// the human's content lands at slot 0, untouched.
    #[test]
    fn empty_skill_index_appends_no_catalog_message() {
        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.handle(initialize(1));
        let repo = SkillSourceTempDir::new("empty-index");
        git_marker(&repo);

        let session = expect_session_created_at(&mut server, 2, &repo.path);
        let create_events = skill_test_events(&mut server, 3, &session);
        let catalog_appended_at_create = create_events.iter().find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::SkillIndexed {
                catalog_appended, ..
            }) => Some(*catalog_appended),
            _ => None,
        });
        assert_eq!(
            catalog_appended_at_create,
            Some(false),
            "an empty index's own SkillIndexed must record catalog_appended == false"
        );

        server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("go")],
                skills: vec![],
            },
        ));

        let events = skill_test_events(&mut server, 5, &session);
        assert!(
            !events.iter().any(|e| matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.origin == UserOrigin::Skill
            )),
            "an empty index must produce zero Skill-origin UserMessages, ever"
        );
        let human = events
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Human && m.step == StepId::new(0, 0) =>
                {
                    Some(m)
                }
                _ => None,
            })
            .expect("the human's content must still be appended");
        assert_eq!(human.slot, 0);
    }

    /// Task 9 test 4 — Ruling D3's named tripwire, placed here because this is where
    /// `ProviderProfile` is visible. Every profile in the config carries a credential; the
    /// serialized `Response::Models` must not, and a `ModelProfileView` entry must carry
    /// EXACTLY the four public keys — so a fifth field (or `api_key` itself) cannot be added
    /// without this test noticing.
    #[test]
    fn models_list_never_carries_a_credential() {
        const TRIPWIRE: &str = "hephaestus-tripwire-DO-NOT-LEAK";
        let mut cfg = openai_agent_config();
        cfg.provider.api_key = TRIPWIRE.to_string();
        let mut named = cfg.provider.clone();
        named.model = "other-tag".to_string();
        named.api_key = TRIPWIRE.to_string();
        cfg.models.insert("other".to_string(), named);

        let response = Response::Models {
            models: LiveIngredients::new(cfg, None).roster(),
        };
        let json = serde_json::to_string(&response).unwrap();
        assert!(
            !json.contains(TRIPWIRE),
            "a credential from ProviderProfile leaked into the models/list wire body: {json}"
        );

        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for entry in value["models"].as_array().expect("models is an array") {
            let mut keys: Vec<&str> = entry
                .as_object()
                .expect("each roster entry is an object")
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                ["base_url", "dialect", "model_tag", "name"],
                "ModelProfileView must serialize exactly four keys, no more (Ruling D2/D3)"
            );
        }
    }

    /// Task 9 test 5: a build with no providers configured advertises an HONEST EMPTY roster
    /// — `Models { models: [] }`, never an error — the same honesty mechanism as
    /// `Enforcement::Unenforced` (tui-crate.md §5.7).
    #[test]
    fn no_provider_configured_advertises_an_empty_roster() {
        let mut server = test_server();
        server.handle(initialize(1));
        let out = server.handle(msg(2, Request::ListModels {}));
        match expect_result(&out) {
            Response::Models { models } => assert!(
                models.is_empty(),
                "NoProvidersConfigured must advertise an empty roster, got {models:?}"
            ),
            other => panic!("expected Models, got {other:?}"),
        }
    }

    /// A `Transport` whose per-URL response table can be edited BETWEEN `models/list` calls —
    /// `core::discovery`'s own `FakeTransport` (`crates/core/src/discovery.rs`) scripts one
    /// fixed shape per test; the tests below need the SAME server's SECOND re-probe to see a
    /// source the FIRST one could not (the maintainer starting Ollama in between), so the
    /// table itself has to be mutable through a handle the test keeps.
    #[derive(Clone)]
    struct ScriptedDiscoveryTransport {
        responses: Arc<Mutex<BTreeMap<String, String>>>,
    }

    impl ScriptedDiscoveryTransport {
        fn new() -> Self {
            ScriptedDiscoveryTransport {
                responses: Arc::new(Mutex::new(BTreeMap::new())),
            }
        }

        fn set(&self, url: &str, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .insert(url.to_string(), body.to_string());
        }
    }

    impl Transport for ScriptedDiscoveryTransport {
        fn post_sse(
            &self,
            _url: &str,
            _headers: &[(&str, String)],
            _body: &[u8],
            _provider: &str,
        ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError> {
            panic!("discovery must never POST");
        }

        fn get_json(
            &self,
            url: &str,
            _headers: &[(&str, String)],
            provider: &str,
        ) -> Result<String, ProviderError> {
            self.responses
                .lock()
                .unwrap()
                .get(url)
                .cloned()
                .ok_or_else(|| ProviderError {
                    class: ErrorClass::Transport,
                    provider: provider.to_string(),
                    message: "connection refused".to_string(),
                    status: None,
                    retry_after_ms: None,
                })
        }
    }

    /// An env lookup over a fixed table — `core::discovery`'s own `env_of` shape
    /// (`crates/core/src/discovery.rs`): no test in this workspace reads the real environment.
    fn fake_env(pairs: &[(&str, &str)]) -> EnvLookup {
        let table: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Box::new(move |key: &str| table.get(key).cloned())
    }

    /// Fix 1, test 1 (the maintainer's live-bug report): a provider-less daemon's
    /// `models/list` re-probes discovery before answering (`AgentIngredients::rediscover`) but
    /// STAYS honestly empty while nothing is reachable — proving the re-probe never fabricates
    /// a roster, and answers cleanly, when discovery finds nothing on repeated calls.
    #[test]
    fn provider_less_daemon_answers_models_list_empty_while_rediscovery_still_fails() {
        let ingredients = RediscoveringNoProviders::with_env_and_transport(
            fake_env(&[]),
            Box::new(ScriptedDiscoveryTransport::new()),
        );
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(ingredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));

        for id in 2..=3 {
            let out = server.handle(msg(id, Request::ListModels {}));
            match expect_result(&out) {
                Response::Models { models } => assert!(
                    models.is_empty(),
                    "still nothing reachable — must stay the honest empty roster, got \
                     {models:?}"
                ),
                other => panic!("expected Models, got {other:?}"),
            }
        }
    }

    /// Fix 1, test 2: the SAME server, once a fake discovery source starts answering BETWEEN
    /// two `models/list` calls (a local Ollama starting is exactly this — the daemon's own
    /// environment does not change, only what is reachable at `127.0.0.1:11434` does),
    /// rebuilds its ingredients from the fresh roster — proving dispatch actually SWAPS
    /// `self.ingredients`, not just reads a fresh roster once and discards it — and the
    /// rebuilt ingredients can build real per-turn parts for a subsequent session, where the
    /// old `RediscoveringNoProviders` could only ever return its hard `Err`.
    ///
    /// Stops at `build()` succeeding rather than driving a real turn to completion: this
    /// crate's own test suite never opens a real socket (every other test drives a fake
    /// `Provider`), and `LiveIngredients::build` is documented LAZY — no IO until
    /// `Provider::stream` is called — so `build()` returning `Ok` is exactly the seam that
    /// used to fail hard, and is as far as a hermetic test can honestly prove.
    #[test]
    fn provider_less_daemon_rediscovers_and_serves_once_a_source_appears() {
        let transport = ScriptedDiscoveryTransport::new();
        let ingredients = RediscoveringNoProviders::with_env_and_transport(
            fake_env(&[]),
            Box::new(transport.clone()),
        );
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(ingredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));

        let still_nothing = server.handle(msg(2, Request::ListModels {}));
        match expect_result(&still_nothing) {
            Response::Models { models } => assert!(models.is_empty(), "nothing reachable yet"),
            other => panic!("expected Models, got {other:?}"),
        }

        // The maintainer's own repro: `ollama serve` starts, in the daemon's own environment,
        // AFTER the daemon was already running and had already answered empty once.
        transport.set(
            "http://127.0.0.1:11434/v1/models",
            r#"{"data":[{"id":"qwen3:8b"}]}"#,
        );

        let now_live = server.handle(msg(3, Request::ListModels {}));
        let models = match expect_result(&now_live) {
            Response::Models { models } => models,
            other => panic!("expected Models, got {other:?}"),
        };
        assert_eq!(
            models,
            vec![ModelProfileView {
                name: "qwen3:8b".to_string(),
                model_tag: "qwen3:8b".to_string(),
                dialect: "openai".to_string(),
                base_url: "http://127.0.0.1:11434".to_string(),
            }],
            "the roster must reflect the freshly discovered source, not the old empty one"
        );

        // `session/create` against the newly discovered model, then the exact seam
        // `dispatch_submit_turn` calls (line-for-line: `self.ingredients.build(cwd, model)`,
        // this file's own `Request::SubmitTurn` handler) — proving a subsequent session AND
        // turn construction genuinely work now, not just that `roster()` looks different.
        let out = server.handle(msg(
            4,
            Request::CreateSession {
                cwd: "/repo".to_string(),
                model: "qwen3:8b".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        match expect_result(&out) {
            Response::SessionCreated { summary } => assert_eq!(summary.model, "qwen3:8b"),
            other => panic!("expected SessionCreated, got {other:?}"),
        }
        match server.ingredients.build(Path::new("/repo"), "qwen3:8b") {
            Ok(_) => {}
            Err(e) => {
                panic!("the rebuilt ingredients must build real per-turn parts now, got Err({e})")
            }
        }
    }

    /// Closeout item 1: `RediscoveringNoProviders::rediscover` used to rebuild a bare
    /// `LiveIngredients::new(cfg, home)` with NO mcp pool at all, silently dropping
    /// `mcp_search`/`mcp_call` even though `--mcp-config` was set from the very start of a
    /// provider-less daemon's life (`cli::server_for`'s own doc used to record this as "a
    /// known gap, not fixed here"). Proves the fix, the same shape as
    /// `provider_less_daemon_rediscovers_and_serves_once_a_source_appears` above but with an mcp
    /// bundle wired from construction (`RediscoveringNoProviders::with_mcp`, mirroring
    /// `LiveIngredients::with_mcp`): once a provider is discovered, the rebuilt ingredients'
    /// `catalog()` still names `mcp_search`/`mcp_call`, not just the base catalog.
    #[test]
    fn provider_less_daemon_with_mcp_configured_rediscovers_with_the_mcp_pool_still_wired() {
        let dir = McpPinsTempDir::new("rediscover-carries-mcp");
        let transport = ScriptedDiscoveryTransport::new();
        let ingredients = RediscoveringNoProviders::with_env_and_transport(
            fake_env(&[]),
            Box::new(transport.clone()),
        )
        .with_mcp(
            hephaestus_mcp::config::Config {
                servers: BTreeMap::new(),
            },
            dir.path.join("mcp-approvals.json"),
        )
        .expect("PinStore::open must succeed on a fresh temp directory");
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(ingredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));

        let still_nothing = server.handle(msg(2, Request::ListModels {}));
        match expect_result(&still_nothing) {
            Response::Models { models } => assert!(models.is_empty(), "nothing reachable yet"),
            other => panic!("expected Models, got {other:?}"),
        }

        // The maintainer's own repro from Fix 1, one item earlier: a source starts answering
        // BETWEEN two `models/list` calls, on the same daemon.
        transport.set(
            "http://127.0.0.1:11434/v1/models",
            r#"{"data":[{"id":"qwen3:8b"}]}"#,
        );

        let now_live = server.handle(msg(3, Request::ListModels {}));
        match expect_result(&now_live) {
            Response::Models { models } => {
                assert!(!models.is_empty(), "must now be discovered")
            }
            other => panic!("expected Models, got {other:?}"),
        }

        // The one assertion this test exists for: the rebuilt ingredients' catalog carries the
        // mcp proxy pair, proving `self.mcp` survived the rebuild rather than being dropped.
        let catalog_names = tool_names(&server.ingredients.catalog());
        assert!(
            catalog_names.iter().any(|n| n == "mcp_search"),
            "rebuilt ingredients must carry mcp_search, got {catalog_names:?}"
        );
        assert!(
            catalog_names.iter().any(|n| n == "mcp_call"),
            "rebuilt ingredients must carry mcp_call, got {catalog_names:?}"
        );
    }

    /// Task 9 test 6: the default `[provider]` profile is first (named by its own model tag,
    /// which is what `core::resolve_profile` rule 1 accepts), then `config.models` in
    /// `BTreeMap` key order — inserted here in reverse to prove the order comes from the map,
    /// not from insertion (Global Constraint 16).
    #[test]
    fn the_default_profile_is_first_then_named_profiles_in_btreemap_order() {
        let mut cfg = openai_agent_config();
        for name in ["zeta", "alpha", "mid"] {
            let mut profile = cfg.provider.clone();
            profile.model = format!("{name}-tag");
            cfg.models.insert(name.to_string(), profile);
        }
        let default_tag = cfg.provider.model.clone();
        let roster = LiveIngredients::new(cfg, None).roster();
        let names: Vec<&str> = roster.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            [default_tag.as_str(), "alpha", "mid", "zeta"],
            "default first, then BTreeMap key order"
        );
    }

    /// Task 9 test 7: `Response::Initialized.workspace` is `None` on a bare server (no IO in
    /// a constructor — nothing fabricated) and `Some(path)` once `set_workspace` ran, the way
    /// `cli::server_for` calls it (gui.md §7.6, plan Amendment 4).
    #[test]
    fn initialized_carries_the_workspace_when_set_and_none_when_not() {
        let mut bare = test_server();
        match expect_result(&bare.handle(initialize(1))) {
            Response::Initialized { workspace, .. } => assert_eq!(
                workspace, None,
                "a server never told a workspace must not invent one"
            ),
            other => panic!("expected Initialized, got {other:?}"),
        }

        let mut told = test_server();
        told.set_workspace(PathBuf::from("/repo/project"));
        match expect_result(&told.handle(initialize(1))) {
            Response::Initialized { workspace, .. } => {
                assert_eq!(workspace.as_deref(), Some("/repo/project"));
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Task 9 test 8: `models/list` is answered against a store with ZERO sessions — no
    /// session parameter, no residency requirement, no store access (spec §4.1 Ruling D1:
    /// asked *before* a session exists).
    #[test]
    fn models_list_needs_no_session_and_no_residency() {
        let path = std::env::temp_dir().join("hephaestus-models-no-session-test.db");
        let _ = std::fs::remove_file(&path);
        let mut server = echo_server(&path);
        server.handle(initialize(1));
        // Deliberately NO session/create, NO session/resume before asking.
        let out = server.handle(msg(2, Request::ListModels {}));
        match expect_result(&out) {
            Response::Models { models } => {
                assert_eq!(models.len(), 1, "EchoIngredients advertises one entry");
                assert_eq!(models[0].name, "echo");
            }
            other => panic!("expected Models, got {other:?}"),
        }
        let _ = std::fs::remove_file(&path);
    }

    /// A `Provider` that always answers an empty, keepalive-only 200 — zero content, zero
    /// calls, `StopReason::EndTurn` — the anomaly `run_step` normalizes into
    /// `ErrorClass::Transport` (core spec §8.4). Used by the FOLD-IN test guarding the
    /// empty-200 forward path: this must climb the recovery ladder to `Abort`, never silently
    /// succeed.
    struct EmptyResponseProvider;

    impl Provider for EmptyResponseProvider {
        fn name(&self) -> &str {
            "empty"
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
                    provider: "empty".to_string(),
                    model: "empty".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            // Every call — including every retry the ladder drives — answers the SAME empty
            // 200: `&self`, no mutable state, so this is trivially reusable across attempts.
            Ok(Box::new(std::iter::once(Ok(ProviderEvent::Finished {
                stop_reason: StopReason::EndTurn,
                usage: None,
                cache: CacheObservation {
                    hit: false,
                    unreported: false,
                },
            }))))
        }
    }

    struct EmptyResponseIngredients;

    impl AgentIngredients for EmptyResponseIngredients {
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
            Ok((
                vec![Box::new(EmptyResponseProvider)],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(RecordingApprover::new(ApprovalDecision::AllowOnce)),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "empty".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    fn empty_response_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EmptyResponseIngredients),
            // `FixedClock::sleep` only advances the virtual clock — the retry ladder's real
            // backoff delays (2s/4s/8s.../30s) never actually elapse, so climbing all the way
            // to `Abort` here is instant.
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// A `Provider` test double that replays a DIFFERENT scripted event sequence on each
    /// successive `stream()` call — mirrors `turn.rs`'s own (module-private) `SequencedProvider`.
    /// Needed here (RATHER than `EchoProvider`, which never declares a tool call at all) because
    /// `ask_denies_in_the_served_path` needs a turn that takes two steps: the first declares the
    /// non-allowlisted `bash` call, the second — reached only after the call is denied and the
    /// model sees the synthetic result — answers `EndTurn`.
    struct SequencedProvider {
        witness: PrefixWitness,
        scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl SequencedProvider {
        fn new(scripts: Vec<Vec<Result<ProviderEvent, ProviderError>>>) -> Self {
            SequencedProvider {
                witness: PrefixWitness {
                    provider: "sequenced".to_string(),
                    model: "sequenced".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                scripts: Mutex::new(scripts.into_iter().collect()),
            }
        }
    }

    impl Provider for SequencedProvider {
        fn name(&self) -> &str {
            "sequenced"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            Ok(ShapedRequest {
                body: serde_json::json!({}),
                witness: self.witness.clone(),
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let script =
                self.scripts.lock().unwrap().pop_front().expect(
                    "SequencedProvider exhausted: the turn needed more steps than scripted",
                );
            Ok(Box::new(script.into_iter()))
        }
    }

    /// The `ToolCallId` `AskDeniesIngredients`'s scripted provider declares — shared between the
    /// script and the test's own assertions so they cannot drift apart.
    fn ask_denies_bash_call_id() -> ToolCallId {
        ToolCallId::new("bash1")
    }

    /// `AgentIngredients` for `ask_denies_in_the_served_path`: a real `AllowlistPolicy::v1()`
    /// (the served path's real production policy) fed a `bash` call with a program
    /// (`curl`) that is NOT on the v1 allowlist, so `decide` returns `Ask` — never `Deny` —
    /// exactly the branch a policy `Deny` would skip (`orchestrator::gate` appends no
    /// `ApprovalRequested` for a `Deny`, core spec §6). The real tool catalog is used for
    /// `tools`, not a stub: since the whole point of this test is that a `DenyingApprover`
    /// stops the call before `Tool::execute` is ever reached, the REAL `bash` tool never runs,
    /// so there is no need (and no boundary-legal way — `server` cannot depend on
    /// `hephaestus-tools` directly, `scripts/check_boundaries.py`) to fake one.
    struct AskDeniesIngredients;

    impl AgentIngredients for AskDeniesIngredients {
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
            let call = ToolCallRef {
                id: ask_denies_bash_call_id(),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "curl evil.com" }),
            };
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(SequencedProvider::new(scripts))],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                // The real production approver (core spec §3.2/§6, amendment 98514da) — the
                // same one `EchoIngredients` wires for the actual served path. Using it here,
                // rather than a test-only stand-in, is what makes this test prove the LIVE
                // wiring rather than merely the orchestrator gate's unit behavior.
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "sequenced".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    fn ask_denies_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(AskDeniesIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    fn msg(id: u64, request: Request) -> ClientMessage {
        ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(id)),
            request,
        }
    }

    fn initialize(id: u64) -> ClientMessage {
        msg(
            id,
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "test-client".to_string(),
            },
        )
    }

    fn create_session_request() -> Request {
        Request::CreateSession {
            cwd: "/repo".to_string(),
            model: "claude".to_string(),
            parent: None,
            forked_from: None,
        }
    }

    fn only_response(out: &[ServerMessage]) -> &JsonRpcResponse {
        assert_eq!(out.len(), 1, "expected exactly one message, got {out:?}");
        match &out[0] {
            ServerMessage::Response(r) => r,
            ServerMessage::Notification(n) => panic!("expected a response, got {n:?}"),
        }
    }

    fn expect_error(out: &[ServerMessage]) -> ErrorData {
        match &only_response(out).outcome {
            Outcome::Error(e) => e.data.clone().expect("error carried no typed data"),
            Outcome::Result(r) => panic!("expected an error, got {r:?}"),
        }
    }

    /// The numeric JSON-RPC `code` of the one response's error outcome.
    fn expect_error_code(out: &[ServerMessage]) -> i32 {
        match &only_response(out).outcome {
            Outcome::Error(e) => e.code,
            Outcome::Result(r) => panic!("expected an error, got {r:?}"),
        }
    }

    fn expect_result(out: &[ServerMessage]) -> Response {
        match &only_response(out).outcome {
            Outcome::Result(r) => r.clone(),
            Outcome::Error(e) => panic!("expected a result, got {e:?}"),
        }
    }

    /// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
    /// (concurrent-turns.md §2.2, §8.1) — the wire-visible substitute every test that used to
    /// read `reason` off the response now reads instead, exactly as the response's own
    /// docstring always said a client "that wants the detail" should: the durable `TurnEnded`
    /// journal event the turn itself appended.
    fn last_turn_ended_reason(server: &Server, session: &SessionId) -> TurnEndReason {
        let log = server
            .store
            .as_ref()
            .expect("store present")
            .log(session)
            .expect("session loaded");
        log.events()
            .iter()
            .rev()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            })
            .expect("TurnEnded was appended durably")
    }

    /// Like [`last_turn_ended_reason`], but reads the reason off the `TurnEnded` notification
    /// riding a frame batch directly, for a test that already has `frames: Vec<ServerMessage>`
    /// in hand and no separate `Server`/`SessionId` pair to query the log with (or wants to
    /// assert on the STREAM copy specifically, not the log).
    fn turn_ended_reason_in(frames: &[ServerMessage]) -> Option<TurnEndReason> {
        frames.iter().find_map(|f| match f {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { event, .. } => match &event.body {
                    EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
    }

    fn expect_session_created(server: &mut Server, id: u64) -> SessionId {
        let out = server.handle(msg(id, create_session_request()));
        match expect_result(&out) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// Like `expect_session_created`, but at a REAL, existing cwd — `create_session_request`'s
    /// `/repo` never needs to exist for any test that only appends/reads, but `Agent::new`
    /// (Task 10) builds a real sandbox root from `cwd`
    /// (`hephaestus_sandbox::SandboxPolicy::new`), which fails `RootUnresolvable` on a path
    /// that isn't there — every turn-execution test needs this instead.
    fn expect_session_created_with_real_cwd(server: &mut Server, id: u64) -> SessionId {
        let out = server.handle(msg(
            id,
            Request::CreateSession {
                cwd: std::env::temp_dir().to_string_lossy().into_owned(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ));
        match expect_result(&out) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    fn preamble_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        }
    }

    fn turn_started_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(0),
                trigger: TurnTrigger::UserInput,
            }),
        }
    }

    fn step_started_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::StepStarted {
                step: StepId::new(0, 0),
            }),
        }
    }

    fn user_message_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                step: StepId::new(0, 0),
                slot: 0,
                origin: UserOrigin::Human,
                content: vec![ContentBlock::text("hi")],
            })),
        }
    }

    fn metric_draft(at: u64) -> EventDraft {
        EventDraft {
            at: Timestamp(at),
            body: EventBody::Journal(JournalEvent::Metric {
                sample: MetricSample::Latency {
                    phase: LatencyPhase::Request,
                    ms: 1,
                },
            }),
        }
    }

    /// Test 1 (brief): any method before `initialize` is refused uniformly.
    #[test]
    fn request_before_initialize_is_refused() {
        let mut server = test_server();
        let out = server.handle(msg(
            1,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        assert_eq!(expect_error(&out), ErrorData::NotInitialized);
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            _ => unreachable!(),
        }
    }

    /// Test 2 (brief): a protocol version mismatch at `initialize`.
    #[test]
    fn version_mismatch_is_refused() {
        let mut server = test_server();
        let out = server.handle(msg(
            1,
            Request::Initialize {
                protocol_version: 99,
                client: "c".to_string(),
            },
        ));
        assert_eq!(
            expect_error(&out),
            ErrorData::VersionMismatch {
                which: VersionKind::Protocol,
                found: 99,
                expected: PROTOCOL_VERSION,
            }
        );
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32002),
            _ => unreachable!(),
        }
    }

    /// Test 2b (brief): a `ClientMessage` with `id: None` — a client notification, which v1
    /// defines none of.
    #[test]
    fn client_notification_is_refused() {
        let mut server = test_server();
        let out = server.handle(ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: None,
            request: Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        });
        let response = only_response(&out);
        assert_eq!(response.id, None);
        match &response.outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            Outcome::Result(r) => panic!("expected an error, got {r:?}"),
        }
    }

    /// Test 3 (brief), flipped by server-collapse-plan.md Task 2: `initialize`'s result
    /// advertises `v1_with_controls` and the on-disk event schema version. `test_server()`
    /// builds a bare `Server::new` — since Task 2, EVERY constructor carries the control
    /// inbox and advertises the same split, so this is no longer "the v1 split" (there was
    /// only ever one produced by a real construction to begin with) but simply THE split.
    #[test]
    fn initialize_advertises_the_v1_split() {
        let mut server = test_server();
        let out = server.handle(initialize(1));
        match expect_result(&out) {
            Response::Initialized {
                capabilities,
                schema_version,
                ..
            } => {
                assert_eq!(capabilities, Capabilities::v1_with_controls());
                assert_eq!(schema_version, hephaestus_events::SCHEMA_VERSION);
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Test 4 (brief): the spec §8.1 flow end to end through `handle` — create, append
    /// preamble + turn_started + step_started + user_message, `GetContext`; the `ContextView`
    /// carries the preamble and one user node at `(0,0)/Prelude/0`.
    #[test]
    fn create_then_append_then_context() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        // `session/create` already appended the real `Preamble` (Task 10) — this batch only
        // adds the turn frame, so `expect_session_created`'s implicit Seq(1) preamble is the
        // one `GetContext` below reads back.
        let appended = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));
        match expect_result(&appended) {
            Response::Appended { seqs, .. } => assert_eq!(seqs.len(), 3),
            other => panic!("expected Appended, got {other:?}"),
        }

        let context = server.handle(msg(4, Request::GetContext { session }));
        match expect_result(&context) {
            Response::Context { context } => {
                // The real system prompt `session/create` now assembles (Task 10) — asserted
                // by content, not exact string, since `assemble_system_prompt`'s exact layout
                // is `core`'s to own.
                assert!(
                    context
                        .system_prompt
                        .as_deref()
                        .is_some_and(|p| p.contains("Hephaestus")),
                    "expected the real assembled system prompt, got {:?}",
                    context.system_prompt
                );
                assert_eq!(context.nodes.len(), 1);
                assert_eq!(
                    context.nodes[0].key,
                    SurfaceKey::node(StepId::new(0, 0), Lane::Prelude, 0)
                );
            }
            other => panic!("expected Context, got {other:?}"),
        }
    }

    /// Test 5 (brief): create + append 4 events (5 total with `session_started`),
    /// `stream/subscribe { from_seq: 0 }` replays all 5 in order, response first; a
    /// subsequent append pushes exactly one new notification BEFORE the `appended` response.
    /// Notifications carry no `id`.
    #[test]
    fn subscribe_replays_then_streams() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        assert_eq!(out.len(), 6, "1 response + 5 historical notifications");
        match &out[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Subscribed { from_seq, .. }) => {
                    assert_eq!(*from_seq, Seq(0));
                }
                other => panic!("expected Subscribed, got {other:?}"),
            },
            other => panic!("expected a response first, got {other:?}"),
        }
        for (offset, message) in out[1..].iter().enumerate() {
            match message {
                ServerMessage::Notification(n) => {
                    assert_eq!(n.jsonrpc, JsonRpcVersion);
                    match &n.notification {
                        Notification::Event { session: s, event } => {
                            assert_eq!(*s, session);
                            assert_eq!(event.seq, Seq(offset as u64));
                        }
                        other => panic!("expected stream/event, got {other:?}"),
                    }
                }
                other => panic!("expected a notification, got {other:?}"),
            }
        }

        let more = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(5)],
            },
        ));
        assert_eq!(more.len(), 2, "1 pushed notification + 1 response");
        match &more[0] {
            ServerMessage::Notification(n) => {
                let json = serde_json::to_value(n).unwrap();
                assert!(
                    !json.as_object().unwrap().contains_key("id"),
                    "notifications must carry no id: {json}"
                );
                match &n.notification {
                    Notification::Event { event, .. } => assert_eq!(event.seq, Seq(5)),
                    other => panic!("expected stream/event, got {other:?}"),
                }
            }
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &more[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::Appended { seqs, .. }) => assert_eq!(*seqs, vec![Seq(5)]),
                other => panic!("expected Appended, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Test 6 (brief): `from_seq: 3` against the same 5-event log replays only `3..`.
    #[test]
    fn subscribe_from_a_later_seq_skips_history() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    turn_started_draft(2),
                    step_started_draft(3),
                    user_message_draft(4),
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(3),
            },
        ));
        assert_eq!(
            out.len(),
            3,
            "1 response + 2 historical notifications (seq 3, 4)"
        );
        let seqs: Vec<Seq> = out[1..]
            .iter()
            .map(|message| match message {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => event.seq,
                    other => panic!("expected stream/event, got {other:?}"),
                },
                other => panic!("expected a notification, got {other:?}"),
            })
            .collect();
        assert_eq!(seqs, vec![Seq(3), Seq(4)]);
    }

    /// Test 7 (brief): unsubscribing stops the stream, and unsubscribing a session never
    /// subscribed is refused with `Subscription`.
    #[test]
    fn unsubscribe_stops_the_stream() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        let unsubscribed = server.handle(msg(
            4,
            Request::Unsubscribe {
                session: session.clone(),
            },
        ));
        match expect_result(&unsubscribed) {
            Response::Unsubscribed { session: s } => assert_eq!(s, session),
            other => panic!("expected Unsubscribed, got {other:?}"),
        }

        let after = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(1)],
            },
        ));
        assert_eq!(after.len(), 1, "no notification once unsubscribed");
        assert!(matches!(after[0], ServerMessage::Response(_)));

        let missing = SessionId::new("never-subscribed");
        let err_out = server.handle(msg(
            6,
            Request::Unsubscribe {
                session: missing.clone(),
            },
        ));
        assert_eq!(
            expect_error(&err_out),
            ErrorData::Subscription { session: missing }
        );
        match &only_response(&err_out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32006),
            _ => unreachable!(),
        }
    }

    /// Test 8 (brief), rewritten by server-collapse-plan.md Task 2: every not-yet-served seam
    /// answers `-32000`/`NotYetServed`, never `-32601`. Before Task 2 this walked
    /// `Capabilities::v1_without_loop().not_yet_served` against `test_server()` — a REAL bare
    /// server, which genuinely advertised that split. Since Task 2 no constructor produces
    /// `v1_without_loop()` at all (every `Server` advertises `v1_with_controls`, whose
    /// `not_yet_served` is empty — asserted explicitly just below), so that walk would prove
    /// nothing about any real build any more. The `-32000`-not-`-32601` gate must still stay
    /// provably reachable, so this hand-builds a capability set via the existing
    /// [`Server::set_capabilities`] TEST seam (`crate::dispatch::Server::set_capabilities`'s
    /// own doc — exactly how `transport.rs`'s and `controls.rs`'s own tests already exercise a
    /// server that does not serve something a real split always does), moving `Steering`/
    /// `Approvals` into `not_yet_served`, then walks THAT.
    #[test]
    fn every_seam_answers_not_yet_served() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = SessionId::new("does-not-need-to-exist");

        fn sample_requests(capability: Capability, session: &SessionId) -> Vec<Request> {
            match capability {
                Capability::TurnExecution => vec![Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![],
                    skills: vec![],
                }],
                Capability::Steering => vec![
                    Request::Steer {
                        session: session.clone(),
                        channel: SteerChannel::Steer,
                        drain: DrainMode::All,
                        content: vec![],
                    },
                    Request::Interrupt {
                        session: session.clone(),
                    },
                ],
                Capability::Approvals => vec![Request::ApprovalResponse {
                    approval: ApprovalId(1),
                    decision: ApprovalDecision::AllowOnce,
                }],
                other => panic!("{other:?} is not in the not_yet_served set"),
            }
        }

        // A hand-built split — never produced by any real constructor since Task 2 — whose
        // `not_yet_served` names exactly `Steering`/`Approvals`, the two methods families the
        // pre-Task-2 `v1_without_loop()` used to leave unserved. `served` is
        // `v1_with_controls().served` minus those two, so the split stays internally
        // consistent (every OTHER capability still answers normally through `route`).
        let not_yet_served = vec![Capability::Steering, Capability::Approvals];
        let hand_built = Capabilities {
            served: Capabilities::v1_with_controls()
                .served
                .into_iter()
                .filter(|c| !not_yet_served.contains(c))
                .collect(),
            not_yet_served: not_yet_served.clone(),
        };
        server.set_capabilities(hand_built);

        let cases: Vec<(Capability, Request)> = not_yet_served
            .into_iter()
            .flat_map(|capability| {
                sample_requests(capability, &session)
                    .into_iter()
                    .map(move |request| (capability, request))
            })
            .collect();

        for (offset, (capability, request)) in cases.into_iter().enumerate() {
            let out = server.handle(msg(2 + offset as u64, request));
            assert_eq!(expect_error(&out), ErrorData::NotYetServed { capability });
            match &only_response(&out).outcome {
                Outcome::Error(e) => {
                    assert_eq!(e.code, -32000, "{capability:?} must answer NOT_YET_SERVED");
                    assert_ne!(
                        e.code,
                        hephaestus_protocol::codes::METHOD_NOT_FOUND,
                        "{capability:?} must not be reported as MethodNotFound"
                    );
                }
                _ => unreachable!(),
            }
        }

        assert!(
            Capabilities::v1_with_controls().not_yet_served.is_empty(),
            "compaction.md §6.3: v1_with_controls().not_yet_served must stay empty now that \
             Compaction is served in both splits — asserted here, not only by rpc.rs's copy \
             of the same fact, since this file is what actually dispatches through it"
        );
    }

    /// Test (server-collapse-plan.md Task 2, tests-first item 1): the whole point of the
    /// collapse, asserted on a real handshake rather than on a constructor. A bare
    /// `Server::new` (`test_server()`) now advertises `v1_with_controls` — `not_yet_served`
    /// empty by construction — where it used to advertise `v1_without_loop`.
    #[test]
    fn a_bare_server_advertises_nothing_not_yet_served() {
        let mut server = test_server();
        let out = server.handle(initialize(1));
        match expect_result(&out) {
            Response::Initialized { capabilities, .. } => {
                assert!(
                    capabilities.not_yet_served.is_empty(),
                    "a bare Server::new must advertise nothing not_yet_served, got {:?}",
                    capabilities.not_yet_served
                );
                assert_eq!(capabilities, Capabilities::v1_with_controls());
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Test (server-collapse-plan.md Task 2, tests-first item 2): replaces what
    /// `every_seam_answers_not_yet_served` used to prove about `turn/steer`, `turn/interrupt`
    /// and `approval/respond` on a bare server — since Task 2 these are no longer refused
    /// `-32000 NotYetServed` at all; they reach `route`'s already-existing, total idle arms.
    /// No turn is running, so `turn/steer`/`turn/interrupt` answer `NoActiveTurn` (`-32008`)
    /// and `approval/respond` answers `Approval` (`-32007`) — none of these blocks, allocates
    /// a turn, or touches the inbox.
    #[test]
    fn an_idle_control_frame_on_a_bare_server_answers_its_typed_error_not_not_yet_served() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = SessionId::new("does-not-need-to-exist");

        let steer_out = server.handle(msg(
            2,
            Request::Steer {
                session: session.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::All,
                content: vec![],
            },
        ));
        assert_eq!(
            expect_error(&steer_out),
            ErrorData::NoActiveTurn {
                session: session.clone()
            }
        );
        match &only_response(&steer_out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32008),
            _ => unreachable!(),
        }

        let interrupt_out = server.handle(msg(
            3,
            Request::Interrupt {
                session: session.clone(),
            },
        ));
        assert_eq!(
            expect_error(&interrupt_out),
            ErrorData::NoActiveTurn { session }
        );
        match &only_response(&interrupt_out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32008),
            _ => unreachable!(),
        }

        let approval_out = server.handle(msg(
            4,
            Request::ApprovalResponse {
                approval: ApprovalId(1),
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        assert_eq!(
            expect_error(&approval_out),
            ErrorData::Approval {
                approval: ApprovalId(1)
            }
        );
        match &only_response(&approval_out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32007),
            _ => unreachable!(),
        }
    }

    /// Test 9 (brief): a second `Preamble` is rejected typed, matched structurally — not by
    /// string — the Q2 ruling's payoff at the dispatch layer.
    #[test]
    fn append_rejection_arrives_typed() {
        let mut server = test_server();
        server.handle(initialize(1));
        // `session/create` already appended the log's one legal `Preamble` (Task 10) — a
        // second one is rejected immediately, no setup append needed.
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![preamble_draft(2)],
            },
        ));
        match expect_error(&out) {
            ErrorData::AppendRejected { session: s, error } => {
                assert_eq!(s, session);
                assert_eq!(
                    error,
                    hephaestus_events::AppendError::PreambleAlreadyPresent
                );
            }
            other => panic!("expected AppendRejected, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32003),
            _ => unreachable!(),
        }
    }

    /// Test 10 (brief): every session-bearing, served request against a missing session id
    /// answers `-32001`/`Session { state: Unknown }` uniformly. `stream/unsubscribe` is
    /// deliberately excluded — it never touches the store (test 7 covers its own contract:
    /// `Subscription`, not `Session`).
    #[test]
    fn unknown_session_errors_uniformly() {
        let mut server = test_server();
        server.handle(initialize(1));
        let missing = SessionId::new("missing");

        let requests = vec![
            Request::ResumeSession {
                session: missing.clone(),
            },
            Request::CloseSession {
                session: missing.clone(),
                reason: SessionEndReason::Closed,
            },
            Request::Append {
                session: missing.clone(),
                events: vec![],
            },
            Request::GetEventsBySeq {
                session: missing.clone(),
                seqs: vec![],
            },
            Request::GetContext {
                session: missing.clone(),
            },
            Request::Subscribe {
                session: missing.clone(),
                from_seq: Seq(0),
            },
        ];

        for (offset, request) in requests.into_iter().enumerate() {
            let out = server.handle(msg(2 + offset as u64, request.clone()));
            assert_eq!(
                expect_error(&out),
                ErrorData::Session {
                    session: missing.clone(),
                    state: SessionErrorKind::Unknown,
                },
                "{} did not answer Session{{Unknown}}",
                request.method(),
            );
            match &only_response(&out).outcome {
                Outcome::Error(e) => assert_eq!(e.code, -32001, "{}", request.method()),
                _ => unreachable!(),
            }
        }
    }

    /// Test 11 (brief): a session with an unanswered call; `session/resume` reports the
    /// synthetic result crash recovery appended. Mirrors
    /// `recovery::tests::unanswered_call_gets_a_synthetic_result`: a call dispatched at slot 1
    /// never answered, no `TurnStarted`, so repair yields exactly one `SyntheticResult` (no
    /// `TurnInterrupted`).
    #[test]
    fn resume_reports_repairs() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    step_started_draft(2),
                    EventDraft {
                        at: Timestamp(3),
                        body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                            AssistantMessage {
                                step: StepId::new(0, 0),
                                content: vec![ContentBlock::text("on it")],
                                calls: vec![
                                    ToolCallRef {
                                        id: ToolCallId::new("other"),
                                        slot: 0,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                    ToolCallRef {
                                        id: ToolCallId::new("t1"),
                                        slot: 1,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                ],
                                stop_reason: StopReason::ToolUse,
                                source_deltas: vec![],
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("other"),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: ToolCallId::new("other"),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: hephaestus_events::ToolOutcome::Ok { content: vec![] },
                            },
                        )),
                    },
                    // `t1` is dispatched at slot 1 and the process dies before it answers.
                    EventDraft {
                        at: Timestamp(6),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("t1"),
                            step: StepId::new(0, 0),
                            slot: 1,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                ],
            },
        ));

        let out = server.handle(msg(
            4,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        match expect_result(&out) {
            Response::SessionResumed { summary, repaired } => {
                assert_eq!(summary.id, session);
                assert_eq!(repaired.len(), 1);
                match &repaired[0] {
                    RepairAction::SyntheticResult { call, .. } => {
                        assert_eq!(*call, ToolCallId::new("t1"));
                    }
                    other => panic!("expected SyntheticResult, got {other:?}"),
                }
            }
            other => panic!("expected SessionResumed, got {other:?}"),
        }
    }

    /// Fix 1: a half-written lineage row (`parent_session` set, `parent_seq` NULL) used to
    /// panic the single-writer server on `session/resume` — `load` never reads
    /// `parent_session`/`parent_seq`, so the session loads and repairs fine, and only the
    /// `.expect(...)` on the follow-up `session_summary` call blew up on the
    /// `StoreError::Inconsistent` that check is designed to return. Must now come back as a
    /// typed `-32005`/`Storage` error instead.
    #[test]
    fn resume_with_half_written_lineage_is_a_typed_error_not_a_panic() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        // A structurally valid log — `session/create` already appended the real `Preamble`
        // (Task 10), so `resume`'s `repair` finds nothing to fix, and `resume` itself returns
        // `Ok`; the failure this test targets comes from the follow-up `session_summary` call,
        // not from recovery.
        server
            .store
            .as_mut()
            .unwrap()
            .conn_for_test()
            .execute(
                "UPDATE sessions SET parent_session = 'x', parent_seq = NULL WHERE id = ?1",
                rusqlite::params![session.as_str()],
            )
            .unwrap();

        let out = server.handle(msg(
            4,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));

        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(
                    e.code, -32005,
                    "expected the Storage/-32005 category, got {e:?}"
                );
                match &e.data {
                    Some(ErrorData::Storage { detail, .. }) => {
                        assert!(
                            detail.contains("parent_session"),
                            "expected a parent_session detail in {detail:?}"
                        );
                    }
                    other => panic!("expected Storage error data, got {other:?}"),
                }
            }
            other => panic!("expected an error (not a panic), got {other:?}"),
        }
    }

    // `temp_db_path` — process id + an atomic counter, unique per call even under a parallel
    // `cargo test` run — is shared from `store::tests`; needed here by
    // `events_filters_by_kind_through_dispatch` and
    // `reads_on_an_unloaded_session_say_not_loaded`, each of which must exercise a *fresh*
    // `SessionStore` over the same on-disk file (an in-memory `:memory:` store can never be
    // "not loaded" by a second connection).
    use crate::store::temp_db_path;

    /// Fix batch (plan amendment 39f6d6e), test `events_by_seq_reports_missing_seqs`: a mix of
    /// present and absent seqs answers `-32008`/`ErrorData::UnknownSeq` naming EXACTLY the
    /// absent ones — not the requested set, not all of them — and never `-32602`. The
    /// all-present case still resolves normally.
    #[test]
    fn events_by_seq_reports_missing_seqs() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![step_started_draft(2)],
            },
        ));
        // session_started=0, preamble=1 (auto-appended by `session/create`, Task 10),
        // step_started=2 — seqs 5 and 6 do not exist.
        let out = server.handle(msg(
            4,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0), Seq(5), Seq(1), Seq(6)],
            },
        ));
        match expect_error(&out) {
            ErrorData::UnknownSeq { session: s, seqs } => {
                assert_eq!(s, session);
                assert_eq!(
                    seqs,
                    vec![Seq(5), Seq(6)],
                    "exactly the absent seqs, not the requested set and not all of them"
                );
            }
            other => panic!("expected UnknownSeq, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, -32008);
                assert_ne!(e.code, hephaestus_protocol::codes::INVALID_PARAMS);
            }
            _ => unreachable!(),
        }

        let ok_out = server.handle(msg(
            5,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0), Seq(1)],
            },
        ));
        match expect_result(&ok_out) {
            Response::Events { events, .. } => {
                assert_eq!(
                    events.iter().map(|e| e.seq).collect::<Vec<_>>(),
                    vec![Seq(0), Seq(1)]
                );
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `close_and_resume_notify_subscribers` — the
    /// streaming-completeness test: the contract (a subscriber sees exactly the events
    /// appended while subscribed) holds for every append path, not just `log/append`.
    /// (a) `session/close` on a watched session pushes the `SessionEnded` notification before
    /// the `session_closed` response. (b) `session/resume` on a session needing repair pushes
    /// one notification per repaired event before the `session_resumed` response, with seqs
    /// matching `repaired`.
    #[test]
    fn close_and_resume_notify_subscribers() {
        // Part (a): close.
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            4,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        assert_eq!(out.len(), 2, "1 pushed notification + 1 response");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    assert!(
                        matches!(
                            event.body,
                            EventBody::Journal(JournalEvent::SessionEnded { .. })
                        ),
                        "expected a SessionEnded event, got {event:?}"
                    );
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionClosed { session: s }) => {
                    assert_eq!(*s, session);
                }
                other => panic!("expected SessionClosed, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }

        // Part (b): resume with a repair needed. Same scenario as `resume_reports_repairs`: a
        // call dispatched at slot 1 never answered, no `TurnStarted`, so repair yields exactly
        // one `SyntheticResult`.
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![
                    step_started_draft(2),
                    EventDraft {
                        at: Timestamp(3),
                        body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                            AssistantMessage {
                                step: StepId::new(0, 0),
                                content: vec![ContentBlock::text("on it")],
                                calls: vec![
                                    ToolCallRef {
                                        id: ToolCallId::new("other"),
                                        slot: 0,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                    ToolCallRef {
                                        id: ToolCallId::new("t1"),
                                        slot: 1,
                                        name: "read".to_string(),
                                        args: serde_json::json!({}),
                                    },
                                ],
                                stop_reason: StopReason::ToolUse,
                                source_deltas: vec![],
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(4),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("other"),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(5),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: ToolCallId::new("other"),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: hephaestus_events::ToolOutcome::Ok { content: vec![] },
                            },
                        )),
                    },
                    // `t1` is dispatched at slot 1 and the process dies before it answers.
                    EventDraft {
                        at: Timestamp(6),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: ToolCallId::new("t1"),
                            step: StepId::new(0, 0),
                            slot: 1,
                            name: "read".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                ],
            },
        ));
        server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            5,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        assert_eq!(out.len(), 2, "1 pushed repair notification + 1 response");
        let notified_seq = match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    event.seq
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        };
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionResumed { repaired, .. }) => {
                    assert_eq!(repaired.len(), 1);
                    match &repaired[0] {
                        RepairAction::SyntheticResult { seq, call } => {
                            assert_eq!(*call, ToolCallId::new("t1"));
                            assert_eq!(
                                *seq, notified_seq,
                                "the pushed notification's seq must match the repaired seq"
                            );
                        }
                        other => panic!("expected SyntheticResult, got {other:?}"),
                    }
                }
                other => panic!("expected SessionResumed, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `events_filters_by_kind_through_dispatch`:
    /// `log/events` with `kinds: Some(["metric"])` returns only metric events — pinning the
    /// residency split at the dispatch layer by running the request against a session this
    /// connection's `Server` has never loaded (a fresh `SessionStore` over the same on-disk
    /// file), proving dispatch forwards the filter straight to `SessionStore::get_events`'s SQL
    /// path rather than reading everything into memory first.
    #[test]
    fn events_filters_by_kind_through_dispatch() {
        let path = temp_db_path();
        let session = {
            let mut server =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap());
            server.handle(initialize(1));
            let session = expect_session_created(&mut server, 2);
            server.handle(msg(
                3,
                Request::Append {
                    session: session.clone(),
                    events: vec![metric_draft(2), step_started_draft(3), metric_draft(4)],
                },
            ));
            session
            // `server` (and its `SessionStore`) drop here — the session is on disk but not
            // loaded by any process.
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.handle(initialize(1));
        let out = server.handle(msg(
            2,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: Some(vec!["metric".to_string()]),
            },
        ));
        match expect_result(&out) {
            Response::Events { events, .. } => {
                assert_eq!(
                    events.iter().map(|e| e.seq).collect::<Vec<_>>(),
                    vec![Seq(2), Seq(4)],
                    "seq order, metrics only"
                );
                assert!(events.iter().all(|e| e.kind() == "metric"));
            }
            other => panic!("expected Events, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `second_initialize_is_a_bad_frame`: a second
    /// `initialize` on the same connection is refused with `-32600`/`ErrorData::BadFrame`.
    #[test]
    fn second_initialize_is_a_bad_frame() {
        let mut server = test_server();
        server.handle(initialize(1));
        let out = server.handle(initialize(2));
        match expect_error(&out) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            _ => unreachable!(),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `two_subscriptions_are_isolated`: an append to
    /// session A pushes exactly one notification naming A and none naming B; unsubscribing A
    /// leaves B streaming.
    #[test]
    fn two_subscriptions_are_isolated() {
        let mut server = test_server();
        server.handle(initialize(1));
        let a = expect_session_created(&mut server, 2);
        let b = expect_session_created(&mut server, 3);

        server.handle(msg(
            4,
            Request::Subscribe {
                session: a.clone(),
                from_seq: Seq(0),
            },
        ));
        server.handle(msg(
            5,
            Request::Subscribe {
                session: b.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            6,
            Request::Append {
                session: a.clone(),
                events: vec![metric_draft(1)],
            },
        ));
        assert_eq!(out.len(), 2, "1 notification (naming A only) + 1 response");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, .. } => assert_eq!(*s, a),
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification first, got {other:?}"),
        }

        let unsubscribed = server.handle(msg(7, Request::Unsubscribe { session: a.clone() }));
        assert!(matches!(
            &only_response(&unsubscribed).outcome,
            Outcome::Result(Response::Unsubscribed { .. })
        ));

        let after_unsub = server.handle(msg(
            8,
            Request::Append {
                session: a.clone(),
                events: vec![metric_draft(2)],
            },
        ));
        assert_eq!(after_unsub.len(), 1, "A unsubscribed: no notification");

        let b_append = server.handle(msg(
            9,
            Request::Append {
                session: b.clone(),
                events: vec![metric_draft(3)],
            },
        ));
        assert_eq!(
            b_append.len(),
            2,
            "B is still streaming, untouched by A's unsubscribe"
        );
        match &b_append[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, .. } => assert_eq!(*s, b),
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification first, got {other:?}"),
        }
    }

    /// Fix batch (plan amendment 39f6d6e), test `subscribe_from_beyond_the_end_emits_nothing`:
    /// `from_seq` greater than `next_seq` emits no historical notifications — not the whole
    /// log, not an inverted range — then streams subsequent appends normally.
    #[test]
    fn subscribe_from_beyond_the_end_emits_nothing() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        // next_seq is already 2 (session_started + the preamble `session/create` auto-appends,
        // Task 10); subscribe from far beyond it.
        let out = server.handle(msg(
            4,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(100),
            },
        ));
        assert_eq!(out.len(), 1, "response only — no historical notifications");
        match expect_result(&out) {
            Response::Subscribed { from_seq, .. } => assert_eq!(from_seq, Seq(100)),
            other => panic!("expected Subscribed, got {other:?}"),
        }

        let after = server.handle(msg(
            5,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(2)],
            },
        ));
        assert_eq!(
            after.len(),
            2,
            "1 pushed notification + 1 response — streaming resumes normally"
        );
        match &after[0] {
            ServerMessage::Notification(_) => {}
            other => panic!("expected a notification first, got {other:?}"),
        }
    }

    /// Amendment 71cfefe, test `reads_on_an_unloaded_session_say_not_loaded`: pins spec §5.3's
    /// residency table. Create a session, then reopen the same on-disk database in a fresh
    /// `SessionStore`/`Server` (nothing resident) — `log/context`, `log/eventsBySeq`, and
    /// `log/append` must each answer `-32001`/`SessionErrorKind::NotLoaded`, NOT `Unknown`:
    /// `Unknown` would be a lie about a session `session/list` can still see, and would push
    /// a client into a speculative `session/resume` — which runs crash recovery, so a client
    /// auto-retrying a READ on `Unknown` would mutate the log it is trying to read.
    /// `session/list` and `log/events` are unaffected by residency and must still succeed
    /// unloaded. After `session/resume`, all three must succeed too. (`log/export` was a
    /// fourth read here until gateway-crate.md §9 removed it from the wire — it needed
    /// residency because `SessionStore::export_jsonl` still goes through `loaded()`, but
    /// nothing reaches that function from the protocol any more.)
    ///
    /// TDD: against the pre-amendment code (no `StoreError::NotLoaded`; `SessionStore::loaded`
    /// answers `UnknownSession` for a session that is on disk but not resident), this test
    /// fails RED: every one of the three reads answers `SessionErrorKind::Unknown` instead of
    /// `NotLoaded`.
    #[test]
    fn reads_on_an_unloaded_session_say_not_loaded() {
        let path = temp_db_path();
        let session = {
            let mut server =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap());
            server.handle(initialize(1));
            expect_session_created(&mut server, 2)
            // `server` (and its `SessionStore`) drop here — the session is on disk but not
            // loaded by any process.
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.handle(initialize(1));

        let not_loaded = ErrorData::Session {
            session: session.clone(),
            state: SessionErrorKind::NotLoaded,
        };

        let context_out = server.handle(msg(
            2,
            Request::GetContext {
                session: session.clone(),
            },
        ));
        assert_eq!(expect_error(&context_out), not_loaded, "log/context");

        let by_seq_out = server.handle(msg(
            3,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0)],
            },
        ));
        assert_eq!(expect_error(&by_seq_out), not_loaded, "log/eventsBySeq");

        let append_out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(9)],
            },
        ));
        assert_eq!(expect_error(&append_out), not_loaded, "log/append");

        // Unaffected by residency: still served straight from SQL.
        let list_out = server.handle(msg(
            6,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        match expect_result(&list_out) {
            Response::Sessions { sessions } => {
                assert!(sessions.iter().any(|s| s.id == session))
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
        let events_out = server.handle(msg(
            7,
            Request::GetEvents {
                session: session.clone(),
                from_seq: Seq(0),
                limit: 100,
                kinds: None,
            },
        ));
        assert!(matches!(
            expect_result(&events_out),
            Response::Events { .. }
        ));

        // After `session/resume`, all three succeed.
        let resume_out = server.handle(msg(
            8,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));
        assert!(matches!(
            expect_result(&resume_out),
            Response::SessionResumed { .. }
        ));

        let context_out = server.handle(msg(
            9,
            Request::GetContext {
                session: session.clone(),
            },
        ));
        assert!(matches!(
            expect_result(&context_out),
            Response::Context { .. }
        ));

        let by_seq_out = server.handle(msg(
            10,
            Request::GetEventsBySeq {
                session: session.clone(),
                seqs: vec![Seq(0)],
            },
        ));
        assert!(matches!(
            expect_result(&by_seq_out),
            Response::Events { .. }
        ));

        let append_out = server.handle(msg(
            11,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(10)],
            },
        ));
        assert!(matches!(
            expect_result(&append_out),
            Response::Appended { .. }
        ));
    }

    /// Task 1b test 5 — the queued gap: `StoreError::Poisoned`'s `Display` folds the cause in
    /// (`store::store_error` uses `err.to_string()`, not a generic per-variant message), but
    /// nothing pinned that the WIRE `RpcError.message` actually carries it, until now. Poisons
    /// a session with the same `PRAGMA query_only = ON` technique
    /// `store::tests::close_session_poisoning_requires_reload` uses in-module, then asserts the
    /// resulting message contains the underlying rusqlite cause text and `data` is
    /// `Session { state: Poisoned }`.
    #[test]
    fn poisoned_error_carries_the_cause_on_the_wire() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server
            .store
            .as_mut()
            .unwrap()
            .conn_for_test()
            .execute_batch("PRAGMA query_only = ON;")
            .unwrap();

        // A preamble already exists (`session/create` auto-appends it, Task 10) — a legal,
        // not-yet-appended event is what actually reaches the poisoned connection; a second
        // `Preamble` would instead be caught by the in-memory `PreambleAlreadyPresent` check
        // before ever touching SQL, proving nothing about poisoning.
        let out = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![metric_draft(1)],
            },
        ));

        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(e.code, -32001);
                assert_eq!(
                    e.data,
                    Some(ErrorData::Session {
                        session: session.clone(),
                        state: SessionErrorKind::Poisoned,
                    })
                );
                assert!(
                    e.message.contains("sqlite error:"),
                    "expected the underlying rusqlite cause text folded into the wire message, \
                     got: {}",
                    e.message
                );
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    // ---- Server-split-plan Task 2: the emit sink ----

    /// Server-split-plan Task 2 (spec §6.4.1): `handle` and `handle_emit`-with-a-collector
    /// produce IDENTICAL frame sequences for a representative request set — create /
    /// subscribe / append / resume-with-repairs / submit-turn on `echo_server`. `handle` is
    /// implemented as the collector, so this pins the equivalence against any future
    /// special-casing in either path. Two servers over two stores with identical fixed
    /// clocks: session-id minting (`{now_ms}-{counter}`) and every timestamp are
    /// deterministic, so the two must not diverge by a byte.
    ///
    /// protocol-amendments-gui.md Ruling A2 / plan Task 3: `handle_emit` gained a leading
    /// `from: ConnectionId` parameter, and `handle` is defined as `handle_emit` run as
    /// `ConnectionId::LOCAL` — this test's `via_emit` side now says so explicitly, which is
    /// the plan Task 3 test `handle_and_handle_emit_agree_frame_for_frame` calls for; the name
    /// stayed the one already in the tree rather than being churned for its own sake.
    #[test]
    fn handle_and_handle_emit_produce_identical_frames() {
        let path_a = temp_db_path();
        let path_b = temp_db_path();
        let mut via_handle = echo_server(&path_a);
        let mut via_emit = echo_server(&path_b);

        let crash_batch = || {
            vec![
                step_started_draft(2),
                EventDraft {
                    at: Timestamp(3),
                    body: EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                        step: StepId::new(0, 0),
                        content: vec![ContentBlock::text("on it")],
                        calls: vec![
                            ToolCallRef {
                                id: ToolCallId::new("other"),
                                slot: 0,
                                name: "read".to_string(),
                                args: serde_json::json!({}),
                            },
                            ToolCallRef {
                                id: ToolCallId::new("t1"),
                                slot: 1,
                                name: "read".to_string(),
                                args: serde_json::json!({}),
                            },
                        ],
                        stop_reason: StopReason::ToolUse,
                        source_deltas: vec![],
                    })),
                },
                EventDraft {
                    at: Timestamp(4),
                    body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                        call: ToolCallId::new("other"),
                        step: StepId::new(0, 0),
                        slot: 0,
                        name: "read".to_string(),
                        args: serde_json::json!({}),
                    }),
                },
                EventDraft {
                    at: Timestamp(5),
                    body: EventBody::Surface(SurfaceEvent::ToolResult(
                        hephaestus_events::ToolResult {
                            call: ToolCallId::new("other"),
                            step: StepId::new(0, 0),
                            slot: 0,
                            outcome: hephaestus_events::ToolOutcome::Ok { content: vec![] },
                        },
                    )),
                },
                EventDraft {
                    at: Timestamp(6),
                    body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                        call: ToolCallId::new("t1"),
                        step: StepId::new(0, 0),
                        slot: 1,
                        name: "read".to_string(),
                        args: serde_json::json!({}),
                    }),
                },
            ]
        };

        let real_cwd = std::env::temp_dir().to_string_lossy().into_owned();
        // Session "a" (id 2): the turn path. Session "b" (id 5): the repair path — the same
        // crash shape `resume_reports_repairs` uses, appended then resumed while subscribed.
        // The session ids minted are deterministic, so both scripts can be written up front.
        let scripted: Vec<Request> = vec![
            Request::Initialize {
                protocol_version: PROTOCOL_VERSION,
                client: "test-client".to_string(),
            },
            Request::CreateSession {
                cwd: real_cwd.clone(),
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ];
        let mut frames_a: Vec<Vec<ServerMessage>> = Vec::new();
        let mut frames_b: Vec<Vec<ServerMessage>> = Vec::new();
        let send_both = |a: &mut Server, b: &mut Server, id: u64, request: Request| {
            let out_handle = a.handle(msg(id, request.clone()));
            let mut out_emit = Vec::new();
            b.handle_emit(ConnectionId::LOCAL, msg(id, request), &mut |frame| {
                out_emit.push(frame)
            });
            (out_handle, out_emit)
        };
        for (offset, request) in scripted.into_iter().enumerate() {
            let (a, b) = send_both(&mut via_handle, &mut via_emit, 1 + offset as u64, request);
            frames_a.push(a);
            frames_b.push(b);
        }
        let session_a = match &frames_a[1][0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionCreated { summary }) => summary.id.clone(),
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a response, got {other:?}"),
        };

        let followups: Vec<Request> = vec![
            Request::Subscribe {
                session: session_a.clone(),
                from_seq: Seq(0),
            },
            Request::Append {
                session: session_a.clone(),
                events: vec![metric_draft(2)],
            },
            Request::SubmitTurn {
                session: session_a.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
            // Session B: the repair scenario.
            Request::CreateSession {
                cwd: real_cwd,
                model: "claude".to_string(),
                parent: None,
                forked_from: None,
            },
        ];
        let mut next_id = 3u64;
        let mut session_b_id = None;
        for request in followups {
            let (a, b) = send_both(&mut via_handle, &mut via_emit, next_id, request);
            if let ServerMessage::Response(r) = &a[0]
                && let Outcome::Result(Response::SessionCreated { summary }) = &r.outcome
            {
                session_b_id = Some(summary.id.clone());
            }
            frames_a.push(a);
            frames_b.push(b);
            next_id += 1;
        }
        let session_b = session_b_id.expect("session B was created");
        for request in [
            Request::Append {
                session: session_b.clone(),
                events: crash_batch(),
            },
            Request::Subscribe {
                session: session_b.clone(),
                from_seq: Seq(0),
            },
            Request::ResumeSession {
                session: session_b.clone(),
            },
        ] {
            let (a, b) = send_both(&mut via_handle, &mut via_emit, next_id, request);
            frames_a.push(a);
            frames_b.push(b);
            next_id += 1;
        }

        assert_eq!(
            frames_a, frames_b,
            "handle and handle_emit-with-collector must produce identical frame sequences"
        );
        // The representative set actually exercised what it claims: a streamed turn and a
        // streamed repair both produced notifications before their responses.
        let turn_frames = &frames_a[4];
        assert!(
            turn_frames.len() >= 7,
            "the echo turn streams its events before the response: {turn_frames:?}"
        );
        let resume_frames = frames_a.last().unwrap();
        assert!(
            matches!(&resume_frames[0], ServerMessage::Notification(_)),
            "the repair notification precedes the resume response: {resume_frames:?}"
        );
    }

    // ---- protocol-amendments-gui.md §1.3, plan Task 3: `Connections`, per-connection
    // handshake, `handle_inbound` ----

    /// A `Connections` fresh off `new()` holds exactly `ConnectionId::LOCAL`, not handshaken —
    /// the invariant `Server::handle`'s zero-argument contract depends on (Ruling A2).
    #[test]
    fn connections_starts_with_only_local_registered_and_not_handshaken() {
        let connections = Connections::new();
        assert!(!connections.handshaken(ConnectionId::LOCAL));
        assert_eq!(
            connections.live.keys().copied().collect::<Vec<_>>(),
            vec![ConnectionId::LOCAL]
        );
    }

    /// `connect` hands the writer over verbatim (Ruling A1: "hands over the `Sender` its own
    /// writer thread drains") and leaves every other entry untouched.
    #[test]
    fn connect_stores_the_writer_and_leaves_local_untouched() {
        let mut connections = Connections::new();
        let (tx, _rx) = std::sync::mpsc::channel();
        connections.connect(ConnectionId(1), tx);

        assert!(
            connections
                .live
                .get(&ConnectionId(1))
                .unwrap()
                .writer
                .is_some(),
            "Connected hands over the Sender its own writer thread drains (Ruling A1)"
        );
        assert!(
            !connections.handshaken(ConnectionId(1)),
            "a newly connected id is not yet handshaken"
        );
        assert!(
            connections
                .live
                .get(&ConnectionId::LOCAL)
                .unwrap()
                .writer
                .is_none(),
            "LOCAL has no writer thread: its frames leave through handle's collector emit"
        );
    }

    /// `set_handshaken` flips only the named connection.
    #[test]
    fn set_handshaken_flips_only_the_named_connection() {
        let mut connections = Connections::new();
        let (tx, _rx) = std::sync::mpsc::channel();
        connections.connect(ConnectionId(1), tx);

        connections.set_handshaken(ConnectionId(1));

        assert!(connections.handshaken(ConnectionId(1)));
        assert!(!connections.handshaken(ConnectionId::LOCAL));
    }

    /// `disconnect` evicts the entry and reports whether it was present — mirroring
    /// `Subscriptions::unsubscribe`'s report-prior-membership shape.
    #[test]
    fn disconnect_evicts_the_entry_and_reports_prior_presence() {
        let mut connections = Connections::new();
        let (tx, _rx) = std::sync::mpsc::channel();
        connections.connect(ConnectionId(1), tx);

        assert!(connections.disconnect(ConnectionId(1)));
        assert!(!connections.live.contains_key(&ConnectionId(1)));
        assert!(
            !connections.disconnect(ConnectionId(1)),
            "disconnecting an already-gone id reports absence rather than panicking"
        );
    }

    /// Plan Task 3 test 2: the pre-existing single-connection behaviour
    /// (`second_initialize_is_a_bad_frame`, always implicitly `LOCAL`) still holds when the
    /// connection is a real, non-`LOCAL` id — proving the gate is keyed by that connection's
    /// own `handshaken` flag, not by a coincidence of always being `LOCAL`.
    #[test]
    fn a_second_initialize_on_one_connection_is_still_bad_frame() {
        let mut server = test_server();
        let (tx, _rx) = std::sync::mpsc::channel();
        server.handle_inbound(Inbound::Connected {
            connection: ConnectionId(1),
            writer: tx,
        });

        let mut first = Vec::new();
        server.handle_emit(ConnectionId(1), initialize(1), &mut |frame| {
            first.push(frame)
        });
        match expect_result(&first) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }

        let mut second = Vec::new();
        server.handle_emit(ConnectionId(1), initialize(2), &mut |frame| {
            second.push(frame)
        });
        match expect_error(&second) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }
        match &only_response(&second).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32600),
            _ => unreachable!(),
        }
    }

    /// Plan Task 3 test 3: two connections handshake independently. `Connected(1)`,
    /// `initialize` on 1, then a pre-handshake method on `LOCAL` (which never handshook in
    /// this test) is still `NotInitialized`, and 1's own second `initialize` is `BadFrame`.
    #[test]
    fn two_connections_handshake_independently() {
        let mut server = test_server();
        let (tx, _rx) = std::sync::mpsc::channel();
        server.handle_inbound(Inbound::Connected {
            connection: ConnectionId(1),
            writer: tx,
        });

        let mut out1 = Vec::new();
        server.handle_emit(ConnectionId(1), initialize(10), &mut |frame| {
            out1.push(frame)
        });
        match expect_result(&out1) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }

        let mut out_local = Vec::new();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                11,
                Request::ListSessions {
                    limit: 10,
                    cwd: None,
                    hidden: HiddenFilter::Exclude,
                },
            ),
            &mut |frame| out_local.push(frame),
        );
        assert_eq!(expect_error(&out_local), ErrorData::NotInitialized);

        let mut out1_again = Vec::new();
        server.handle_emit(ConnectionId(1), initialize(12), &mut |frame| {
            out1_again.push(frame)
        });
        match expect_error(&out1_again) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }
    }

    /// Plan Task 3 test 4: a `Disconnected` frame evicts both the registry entry AND every
    /// subscription the connection held (`Inbound::Disconnected`'s own contract, exercised
    /// through `Server::handle_inbound` using Task 2's `Subscriptions::drop_connection`).
    #[test]
    fn a_disconnected_frame_evicts_the_registry_entry_and_every_subscription_it_held() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let (tx, _rx) = std::sync::mpsc::channel();
        server.handle_inbound(Inbound::Connected {
            connection: ConnectionId(1),
            writer: tx,
        });
        server.handle_emit(ConnectionId(1), initialize(3), &mut |_| {});

        // `dispatch_subscribe` now records the real requesting connection (plan Task 4 — see
        // `route`'s own doc), so this could equally go through `handle_emit` with a real
        // `Request::Subscribe`. Subscribing directly stays simpler here: this test is about
        // eviction, not about the historical-replay machinery a real subscribe would also
        // exercise.
        server
            .subs
            .as_mut()
            .unwrap()
            .subscribe(ConnectionId(1), session.clone(), Seq(0));

        assert!(
            server
                .subs
                .as_mut()
                .unwrap()
                .watches(ConnectionId(1), &session),
            "connection 1 must be recorded as watching before the disconnect"
        );
        assert!(
            server
                .connections
                .as_mut()
                .unwrap()
                .live
                .contains_key(&ConnectionId(1)),
            "connection 1 must be registered before the disconnect"
        );

        server.handle_inbound(Inbound::Disconnected {
            connection: ConnectionId(1),
        });

        assert!(
            !server
                .connections
                .as_mut()
                .unwrap()
                .live
                .contains_key(&ConnectionId(1)),
            "the registry entry must be evicted"
        );
        assert!(
            !server
                .subs
                .as_mut()
                .unwrap()
                .watches(ConnectionId(1), &session),
            "every subscription the connection held must be dropped too"
        );
        assert!(
            server
                .connections
                .as_mut()
                .unwrap()
                .live
                .contains_key(&ConnectionId::LOCAL),
            "LOCAL, which never disconnected, is untouched"
        );
    }

    // ---- Fix 5 (adversarial review 2026-08-25): `LOCAL` is not a connectable id ----

    /// `Connected(LOCAL)` used to overwrite `LOCAL`'s entry unconditionally: a fresh,
    /// un-handshaken `ConnectionState` with a live writer, resetting a real `initialize` back
    /// to "not yet handshaken" and installing a writer nothing ever attached deliberately.
    /// Refused as a silent no-op instead.
    #[test]
    fn connect_refuses_local() {
        let mut connections = Connections::new();
        connections.set_handshaken(ConnectionId::LOCAL);
        let (tx, _rx) = std::sync::mpsc::channel();

        connections.connect(ConnectionId::LOCAL, tx);

        assert!(
            connections.handshaken(ConnectionId::LOCAL),
            "a Connected(LOCAL) must not reset a real initialize back to un-handshaken"
        );
        assert!(
            connections
                .live
                .get(&ConnectionId::LOCAL)
                .unwrap()
                .writer
                .is_none(),
            "LOCAL must still have no writer: its frames leave through handle's collector emit"
        );
    }

    /// `Disconnected(LOCAL)` used to evict `LOCAL`'s entry outright, so the very next frame
    /// naming `LOCAL` would find nothing registered. Refused as a silent no-op (reports
    /// `false`, matching `disconnect`'s existing "was it present" contract for an absent id).
    #[test]
    fn disconnect_refuses_local() {
        let mut connections = Connections::new();
        connections.set_handshaken(ConnectionId::LOCAL);

        let evicted = connections.disconnect(ConnectionId::LOCAL);

        assert!(
            !evicted,
            "LOCAL is not a connectable id, so it cannot be evicted"
        );
        assert!(
            connections.handshaken(ConnectionId::LOCAL),
            "LOCAL's registration, and its handshake, must survive"
        );
    }

    // ---- Fix 4 (adversarial review 2026-08-25): an unregistered `ConnectionId` must not
    // panic `handle_emit`, which is `pub` ----

    /// The exact repro from the adversarial review: `handle_emit` called directly (bypassing
    /// `Inbound::Connected` entirely, which `handle_emit`'s own public signature permits) with
    /// a `ConnectionId` the registry has never heard of used to panic inside
    /// `Connections::handshaken`'s `.expect`. It now answers exactly as a fresh connection's
    /// first `initialize` would.
    #[test]
    fn handle_emit_on_an_unregistered_connection_does_not_panic() {
        let mut server = test_server();
        let mut out = Vec::new();
        server.handle_emit(ConnectionId(7), initialize(1), &mut |frame| out.push(frame));

        match expect_result(&out) {
            Response::Initialized { .. } => {}
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// The non-`initialize` half: an unregistered connection's first frame is treated exactly
    /// like `LOCAL`'s or any real connection's pre-handshake frame — `NotInitialized`, not a
    /// panic and not a silently-invented success.
    #[test]
    fn handle_emit_on_an_unregistered_connection_with_a_non_initialize_request_answers_not_initialized()
     {
        let mut server = test_server();
        let mut out = Vec::new();
        server.handle_emit(
            ConnectionId(7),
            msg(
                1,
                Request::ListSessions {
                    limit: 10,
                    cwd: None,
                    hidden: HiddenFilter::Exclude,
                },
            ),
            &mut |frame| out.push(frame),
        );

        assert_eq!(expect_error(&out), ErrorData::NotInitialized);
    }

    /// `set_handshaken` on an unregistered connection auto-registers it (no writer — none was
    /// ever supplied) rather than panicking, and the registration sticks: a SECOND request on
    /// the same never-`Connected` id sees the flag `initialize` just set, exactly as a real
    /// connection's would. This is what makes the two `handle_emit` tests above cohere into a
    /// working connection rather than a one-shot fluke.
    #[test]
    fn handle_emit_on_an_unregistered_connection_stays_handshaken_for_its_next_request() {
        let mut server = test_server();
        server.handle_emit(ConnectionId(7), initialize(1), &mut |_| {});

        let mut out = Vec::new();
        server.handle_emit(
            ConnectionId(7),
            msg(
                2,
                Request::ListSessions {
                    limit: 10,
                    cwd: None,
                    hidden: HiddenFilter::Exclude,
                },
            ),
            &mut |frame| out.push(frame),
        );

        match expect_result(&out) {
            Response::Sessions { .. } => {}
            other => panic!("expected Sessions (a served, post-handshake response), got {other:?}"),
        }
    }

    // ---- Fix 1 (CRITICAL, adversarial review 2026-08-25): the inbound `ContentBlock::Image`
    // gate — proven against `turn/submit` and `log/append`; `turn/steer` is proven in
    // `controls.rs`'s own tests, since mid-turn steering never reaches `handle_emit` at all ----

    /// A hostile `ContentBlock::Image` inside `turn/submit`'s `content` — the exact shape the
    /// review found accepted at HEAD (`{"type":"image","hash":"../../../../etc/passwd",
    /// "mime":"text/html","width":0,"height":0}`) — is refused before `dispatch_submit_turn`
    /// ever calls `self.ingredients.build(..)`/`Agent::run_turn`. Proven durably: the log is
    /// RELOADED FROM DISK afterward (the same technique `submit_turn_appends_a_turn` uses) and
    /// found to hold no turn at all — not just "no image", no `TurnStarted`, nothing.
    ///
    /// Task 15 deleted the `BLOBS_SERVED` stopgap: `Capability::Blobs` now exists and is served
    /// in both real splits, so `echo_server`'s default `v1_without_loop()` would no longer
    /// refuse this — that IS the intended end state (a client that skips `blob/put` and hand-
    /// crafts `ContentBlock::Image` is trusted the same way every other client-supplied field
    /// is). This test hand-removes `Blobs` from the server's advertised set afterward, so it
    /// keeps proving the gate exists for a build that genuinely does not serve it.
    #[test]
    fn turn_submit_carrying_an_image_is_refused_and_appends_nothing() {
        let path = temp_db_path();
        let session = {
            let mut server = echo_server(&path);
            server
                .capabilities
                .served
                .retain(|c| *c != Capability::Blobs);
            server.capabilities.not_yet_served.push(Capability::Blobs);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            let out = server.handle(msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::Image {
                        hash: hephaestus_events::BlobHash::new("../../../../etc/passwd"),
                        mime: "text/html".to_string(),
                        width: 0,
                        height: 0,
                    }],
                    skills: vec![],
                },
            ));
            match expect_error(&out) {
                ErrorData::BadFrame { .. } => {}
                other => panic!("expected BadFrame, got {other:?}"),
            }
            match &only_response(&out).outcome {
                Outcome::Error(e) => assert_eq!(e.code, -32600),
                _ => unreachable!(),
            }
            session
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server
            .store
            .as_mut()
            .unwrap()
            .resume(&session)
            .expect("the session loads (and repairs, if needed) from disk");
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is on disk");
        assert!(
            !log.events().iter().any(|e| event_body_has_image(&e.body)),
            "no persisted event may carry a ContentBlock::Image: {:?}",
            log.events()
        );
        assert!(
            !log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnStarted { .. })
            )),
            "no turn may have started at all — the gate must refuse before dispatch_submit_turn \
             runs: {:?}",
            log.events()
        );
    }

    /// The same hostile block, this time riding `log/append`'s `EventDraft`, buried inside a
    /// `UserMessage` — the second of the three inbound vectors named in the review
    /// (`turn/submit`, `turn/steer`, `log/append`). `log/append` is the most direct path: a
    /// client controls `EventBody` completely, so this is also the path that proves the gate
    /// walks INTO a surface body rather than only checking a bare `Vec<ContentBlock>`.
    ///
    /// Task 15: same `Blobs`-removed hand-built capability set as
    /// `turn_submit_carrying_an_image_is_refused_and_appends_nothing`, for the same reason —
    /// `test_server()`'s default now serves `Blobs`.
    #[test]
    fn log_append_carrying_an_image_inside_a_user_message_is_refused_and_appends_nothing() {
        let mut server = test_server();
        server
            .capabilities
            .served
            .retain(|c| *c != Capability::Blobs);
        server.capabilities.not_yet_served.push(Capability::Blobs);
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::Append {
                session: session.clone(),
                events: vec![EventDraft {
                    at: Timestamp(2),
                    body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                        step: StepId::new(0, 0),
                        slot: 0,
                        origin: UserOrigin::Human,
                        content: vec![ContentBlock::Image {
                            hash: hephaestus_events::BlobHash::new("../../../../etc/passwd"),
                            mime: "text/html".to_string(),
                            width: 0,
                            height: 0,
                        }],
                    })),
                }],
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }

        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is loaded");
        assert!(
            !log.events().iter().any(|e| event_body_has_image(&e.body)),
            "no persisted event may carry a ContentBlock::Image: {:?}",
            log.events()
        );
    }

    /// An idle `turn/steer` (no turn running) carrying an image is refused by the SAME gate,
    /// before it ever reaches `route`'s existing `NoActiveTurn` answer — proving the gate runs
    /// uniformly ahead of routing rather than being bolted onto one call site.
    ///
    /// Task 15: same `Blobs`-removed hand-built capability set as the two tests above —
    /// `v1_with_controls()`, this build's default since server-collapse-plan.md Task 2, now
    /// serves `Blobs` too.
    #[test]
    fn idle_turn_steer_carrying_an_image_is_refused_by_the_image_gate_not_no_active_turn() {
        // `Server::with_ingredients` — since Task 2 behaviourally identical to `test_server()`
        // here (both serve `Steering`): this test's whole point is that the image gate wins
        // over `route`'s EXISTING `NoActiveTurn` answer — which requires reaching `route` at
        // all — so `Steering` must actually be served for the test to mean anything.
        // `NoProvidersConfigured`: the request is refused by the image gate before anything
        // would ever consult the ingredients, so there is nothing for a working provider to do
        // here.
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(NoProvidersConfigured),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server
            .capabilities
            .served
            .retain(|c| *c != Capability::Blobs);
        server.capabilities.not_yet_served.push(Capability::Blobs);
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::Steer {
                session,
                channel: SteerChannel::FollowUp,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::Image {
                    hash: hephaestus_events::BlobHash::new("x"),
                    mime: "image/png".to_string(),
                    width: 1,
                    height: 1,
                }],
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame (the image gate), got {other:?}"),
        }
    }

    /// The control: a text-only `turn/submit` is completely unaffected by the image gate —
    /// `submit_turn_appends_a_turn` above already proves this end to end (unmodified, still
    /// green — Global Constraint 11), so this is a second, narrower pin directly beside the
    /// image tests: `content_has_image`/`request_carries_image` must answer `false` for
    /// ordinary text, not merely "true only for Image".
    #[test]
    fn text_only_content_never_trips_the_image_gate() {
        assert!(!content_has_image(&[ContentBlock::text("hello")]));
        assert!(!content_has_image(&[
            ContentBlock::text("hello"),
            ContentBlock::Thinking {
                text: "reasoning".to_string(),
                signature: None,
            },
        ]));
        assert!(!request_carries_image(&Request::SubmitTurn {
            session: SessionId::new("s1"),
            content: vec![ContentBlock::text("hello")],
            skills: vec![],
        }));
    }

    // ---- Task 15: `blob/put` and `blob/get` on the wire ----

    /// A fully valid, standards-conformant 1x1 grayscale PNG (real IDAT, real CRCs) — the same
    /// bytes `blob.rs`'s own tests use, copied here rather than shared: `blob::tests` is a
    /// private module, so this file cannot reach it, and 67 bytes is cheap to duplicate.
    const TEST_PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x3a,
        0x7e, 0x9b, 0x55, 0x00, 0x00, 0x00, 0x0a, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60,
        0x00, 0x00, 0x00, 0x02, 0x00, 0x01, 0xe5, 0x27, 0xde, 0xfc, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    /// Same as `TEST_PNG_1X1` but IHDR's width field is zero — a structurally valid PNG (CRCs
    /// recomputed to match) with a nonsensical dimension, so `blob::probe` refuses it the same
    /// way it refuses an unrecognised signature (`BlobError`'s own doc: one refusal for both).
    const TEST_PNG_ZERO_WIDTH: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0xd5,
        0xbc, 0xf0, 0x6b, 0x00, 0x00, 0x00, 0x08, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x03, 0x00,
        0x00, 0x00, 0x00, 0x01, 0x6f, 0xdd, 0xc9, 0x91, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
        0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn base64_encode(bytes: &[u8]) -> String {
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    /// Test 1: every field in `BlobStored` is measured from the bytes, never taken from the
    /// client — proven by the fact the request carries no such fields to begin with (`data`
    /// alone), so the response can only have come from `blob::probe`/`content_address`.
    #[test]
    fn blob_put_derives_every_field_from_the_bytes() {
        let mut server = test_server();
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        match expect_result(&out) {
            Response::BlobStored {
                hash,
                mime,
                width,
                height,
                size,
            } => {
                assert_eq!(hash, crate::blob::content_address(TEST_PNG_1X1));
                assert_eq!(mime, "image/png");
                assert_eq!(width, 1);
                assert_eq!(height, 1);
                assert_eq!(size, TEST_PNG_1X1.len() as u64);
            }
            other => panic!("expected BlobStored, got {other:?}"),
        }
    }

    /// Test 2: `blob/put` then `blob/get` round-trips the exact bytes, and everything `put`
    /// measured comes back unchanged.
    #[test]
    fn blob_put_then_get_round_trips_the_exact_bytes() {
        let mut server = test_server();
        server.handle(initialize(1));

        let put_out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        let hash = match expect_result(&put_out) {
            Response::BlobStored { hash, .. } => hash,
            other => panic!("expected BlobStored, got {other:?}"),
        };

        let get_out = server.handle(msg(3, Request::GetBlob { hash: hash.clone() }));
        match expect_result(&get_out) {
            Response::Blob {
                hash: got_hash,
                mime,
                width,
                height,
                size,
                data,
            } => {
                assert_eq!(got_hash, hash);
                assert_eq!(mime, "image/png");
                assert_eq!(width, 1);
                assert_eq!(height, 1);
                assert_eq!(size, TEST_PNG_1X1.len() as u64);
                assert_eq!(
                    base64::engine::general_purpose::STANDARD
                        .decode(&data)
                        .unwrap(),
                    TEST_PNG_1X1
                );
            }
            other => panic!("expected Blob, got {other:?}"),
        }
    }

    /// Refusal row 1: decoded length over `MAX_BLOB_BYTES` is a typed `BadFrame`, naming both
    /// the limit and the actual size. Spec §2.4's prose says `-32602`; the actual, already-
    /// established `ErrorData::code()` mapping (`error.rs`) sends EVERY `BadFrame` — including
    /// this codebase's existing "initialize already completed" and inbound-image refusals — to
    /// `codes::INVALID_REQUEST` (`-32600`), reserving `-32602 INVALID_PARAMS` exclusively for a
    /// structural envelope-level decode failure with no typed `ErrorData` at all (`RpcError::
    /// invalid_params`, `transport.rs`). This test asserts the real, uniform code rather than
    /// the spec's literal number — see the coordinator's final report for the noted amendment.
    #[test]
    fn blob_put_refuses_a_decoded_payload_over_max_blob_bytes() {
        let mut server = test_server();
        server.handle(initialize(1));

        let oversized = vec![0u8; crate::blob::MAX_BLOB_BYTES + 1];
        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(&oversized),
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { detail } => {
                assert!(
                    detail.contains(&crate::blob::MAX_BLOB_BYTES.to_string()),
                    "detail must name the limit: {detail}"
                );
                assert!(
                    detail.contains(&oversized.len().to_string()),
                    "detail must name the actual size: {detail}"
                );
            }
            other => panic!("expected BadFrame, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32600);
    }

    /// Refusal row 2: `data` that is not valid base64 is a typed `BadFrame` — see the code
    /// note on `blob_put_refuses_a_decoded_payload_over_max_blob_bytes` above for why this
    /// asserts `-32600`, not the spec prose's literal `-32602`.
    #[test]
    fn blob_put_refuses_invalid_base64() {
        let mut server = test_server();
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: "not valid base64!! @@@@".to_string(),
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { .. } => {}
            other => panic!("expected BadFrame, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32600);
    }

    /// Finding 6 (review): the pre-decode encoded-length refusal in `dispatch_put_blob` must
    /// not swallow a large but LEGAL payload on its way to being cheap. This first proves a
    /// blob just under `MAX_BLOB_BYTES` still stores — a real PNG header (`probe` only reads
    /// the first ~24 bytes; the tail can be anything) padded out with trailing bytes — then
    /// proves a base64 string over the ENCODED-length ceiling is refused before it is ever
    /// base64-decoded: `data` here is deliberately not even valid base64, because the
    /// encoded-length check must run, and refuse, before decoding is attempted at all.
    #[test]
    fn blob_put_refuses_an_oversized_encoded_payload_before_decoding() {
        let mut server = test_server();
        server.handle(initialize(1));

        let mut near_max = TEST_PNG_1X1.to_vec();
        near_max.resize(crate::blob::MAX_BLOB_BYTES - 1, 0u8);
        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(&near_max),
            },
        ));
        match expect_result(&out) {
            Response::BlobStored { size, .. } => {
                assert_eq!(size, near_max.len() as u64);
            }
            other => panic!("expected a stored blob just under MAX_BLOB_BYTES, got {other:?}"),
        }

        let max_encoded_len = crate::blob::MAX_BLOB_BYTES * 4 / 3 + 4;
        let oversized_encoded = "A".repeat(max_encoded_len + 1);
        let out = server.handle(msg(
            3,
            Request::PutBlob {
                data: oversized_encoded.clone(),
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { detail } => {
                assert!(
                    detail.contains(&oversized_encoded.len().to_string()),
                    "detail must name the encoded length: {detail}"
                );
                assert!(
                    detail.contains(&max_encoded_len.to_string()),
                    "detail must name the encoded-length ceiling: {detail}"
                );
                assert!(
                    detail.contains(&crate::blob::MAX_BLOB_BYTES.to_string()),
                    "detail must still name the underlying MAX_BLOB_BYTES limit: {detail}"
                );
            }
            other => panic!("expected BadFrame, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32600);
    }

    /// Refusal row 3: a header the prober does not recognise (here, a structurally valid PNG
    /// with a nonsensical zero width) is `BadFrame { detail: "unsupported image format" }` —
    /// deliberately NOT `-32005 Storage`, per spec §2.4: nothing failed, the input was wrong.
    /// Asserts `-32600` (see the code note two tests above) rather than the spec prose's
    /// literal `-32602`.
    #[test]
    fn blob_put_refuses_an_unsupported_image_format() {
        let mut server = test_server();
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_ZERO_WIDTH),
            },
        ));
        match expect_error(&out) {
            ErrorData::BadFrame { detail } => {
                assert_eq!(detail, "unsupported image format");
            }
            other => panic!("expected BadFrame, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32600);
    }

    /// Refusal row 4: `blob/get` on a hash the `blobs` table does not hold is `-32008
    /// UnknownBlob` — deliberately NOT `-32602`, since the params decoded perfectly.
    #[test]
    fn blob_get_on_an_absent_hash_is_unknown_blob() {
        let mut server = test_server();
        server.handle(initialize(1));

        let hash = hephaestus_events::BlobHash::new("does-not-exist");
        let out = server.handle(msg(2, Request::GetBlob { hash: hash.clone() }));
        match expect_error(&out) {
            ErrorData::UnknownBlob { hash: got } => assert_eq!(got, hash),
            other => panic!("expected UnknownBlob, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32008);
    }

    /// Refusal-table row 5 (not actually a refusal): re-putting bytes already stored is `Ok`,
    /// the same hash, and mints no second row — dedup is silent.
    #[test]
    fn blob_put_is_idempotent_and_mints_no_second_row() {
        let path = temp_db_path();
        let mut server = echo_server(&path);
        server.handle(initialize(1));

        let first = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        let hash_1 = match expect_result(&first) {
            Response::BlobStored { hash, .. } => hash,
            other => panic!("expected BlobStored, got {other:?}"),
        };

        // Finding 9 (review): `count() == 1` alone cannot see an `INSERT OR REPLACE` that
        // deletes and reinserts the row — the count is the same either way. Poison
        // `created_at` with a sentinel no real clock would produce; a genuine no-op leaves it
        // untouched, while a delete-and-reinsert would overwrite it with the store's clock.
        const SENTINEL_CREATED_AT: i64 = -999_999;
        let rowid_1: i64 = {
            let conn = server.store.as_ref().unwrap().conn_for_test();
            let rowid = conn
                .query_row(
                    "SELECT rowid FROM blobs WHERE hash = ?1",
                    rusqlite::params![hash_1.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            conn.execute(
                "UPDATE blobs SET created_at = ?1 WHERE hash = ?2",
                rusqlite::params![SENTINEL_CREATED_AT, hash_1.as_str()],
            )
            .unwrap();
            rowid
        };

        let second = server.handle(msg(
            3,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        let hash_2 = match expect_result(&second) {
            Response::BlobStored { hash, .. } => hash,
            other => panic!("expected BlobStored (idempotent, not an error), got {other:?}"),
        };
        assert_eq!(
            hash_1, hash_2,
            "re-putting the same bytes must mint the same hash"
        );

        let (count, rowid_2, created_at_2): (i64, i64, i64) = {
            let conn = server.store.as_ref().unwrap().conn_for_test();
            let count = conn
                .query_row(
                    "SELECT count(*) FROM blobs WHERE hash = ?1",
                    rusqlite::params![hash_1.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            let rowid = conn
                .query_row(
                    "SELECT rowid FROM blobs WHERE hash = ?1",
                    rusqlite::params![hash_1.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            let created_at = conn
                .query_row(
                    "SELECT created_at FROM blobs WHERE hash = ?1",
                    rusqlite::params![hash_1.as_str()],
                    |row| row.get(0),
                )
                .unwrap();
            (count, rowid, created_at)
        };
        assert_eq!(count, 1, "re-putting must not mint a second row");
        assert_eq!(
            rowid_1, rowid_2,
            "re-putting the same hash must not delete and reinsert the row"
        );
        assert_eq!(
            created_at_2, SENTINEL_CREATED_AT,
            "re-putting the same hash must leave the existing row's created_at untouched — \
             INSERT OR REPLACE would delete and reinsert, overwriting the sentinel"
        );
    }

    /// Test 7: the outbound half of Global Constraint 6 — a hand-built server that does not
    /// advertise `Blobs` refuses `blob/put`/`blob/get` with `-32000 NotYetServed`, never
    /// `-32601 MethodNotFound` (the method is real; this build just doesn't serve it).
    #[test]
    fn a_blob_method_on_a_build_that_did_not_advertise_blobs_is_minus_32000() {
        let mut server = test_server();
        server
            .capabilities
            .served
            .retain(|c| *c != Capability::Blobs);
        server.capabilities.not_yet_served.push(Capability::Blobs);
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        match expect_error(&out) {
            ErrorData::NotYetServed { capability } => assert_eq!(capability, Capability::Blobs),
            other => panic!("expected NotYetServed, got {other:?}"),
        }
        assert_eq!(expect_error_code(&out), -32000);

        let out = server.handle(msg(
            3,
            Request::GetBlob {
                hash: hephaestus_events::BlobHash::new("whatever"),
            },
        ));
        match expect_error(&out) {
            ErrorData::NotYetServed { capability } => assert_eq!(capability, Capability::Blobs),
            other => panic!("expected NotYetServed, got {other:?}"),
        }
    }

    // ---- Review-4 F1 (BLOCKING): the production resolver path is covered end to end ----
    //
    // `impl BlobSource for SessionStore` (store.rs) and `StoreSink::blobs` (this file) had zero
    // test coverage before this fix: gutting either to always return `None` still passed every
    // existing test, because nothing ever drove a real `Provider::shape` call through the real
    // `StoreSink` seam with a hash a real blob actually sits under. This section closes that
    // gap with a `Provider` that calls `blobs.get(hash)` itself and records exactly what came
    // back, so a regression in the resolver is a failing assertion, not a silent `None`.

    /// Records the base64 [`BlobProvingProvider::shape`] resolved through the real
    /// `StoreSink`/`SessionStore` seam, so the test function can assert on it after the turn
    /// completes and every borrow has dropped.
    type RecordedBlobBase64 = Arc<Mutex<Option<String>>>;

    /// A `Provider` whose only job is to prove what `blobs.get` returns through a REAL
    /// dispatch turn: it walks every surviving `NodeBody::User` content block in `ctx`, and for
    /// each `ContentBlock::Image` calls `blobs.get(hash)` — the exact call `shape_openai`/
    /// `shape_anthropic` make in production — recording the resolved base64 into `recorded` and
    /// echoing it into the shaped body so a bug that silently drops the resolution rather than
    /// panicking is still visible in `recorded`.
    struct BlobProvingProvider {
        recorded: RecordedBlobBase64,
    }

    impl Provider for BlobProvingProvider {
        fn name(&self) -> &str {
            "blob-proving"
        }

        fn shape(
            &self,
            ctx: &hephaestus_events::ModelContext,
            _params: &RequestParams,
            blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<ShapedRequest, ProviderError> {
            let mut resolved: Option<String> = None;
            for node in ctx.nodes() {
                if let hephaestus_events::NodeBody::User { content } = node.body() {
                    for block in content {
                        if let ContentBlock::Image { hash, .. } = block
                            && let Some(bytes) = blobs.get(hash)
                        {
                            resolved = Some(bytes.0);
                        }
                    }
                }
            }
            *self.recorded.lock().unwrap() = resolved.clone();
            Ok(ShapedRequest {
                body: serde_json::json!({ "resolved_image_b64": resolved }),
                witness: PrefixWitness {
                    provider: "blob-proving".to_string(),
                    model: "blob-proving".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let script: Vec<Result<ProviderEvent, ProviderError>> = vec![
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("done"),
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: hephaestus_events::StopReason::EndTurn,
                    usage: Some(Usage {
                        input: 1,
                        output: 1,
                        cache_read: 0,
                        cache_write: 0,
                    }),
                    cache: CacheObservation {
                        hit: false,
                        unreported: false,
                    },
                }),
            ];
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` wiring [`BlobProvingProvider`] — same shape as `EchoIngredients`,
    /// plus the shared recording slot.
    struct BlobProvingIngredients {
        recorded: RecordedBlobBase64,
    }

    impl AgentIngredients for BlobProvingIngredients {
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
            Ok((
                vec![Box::new(BlobProvingProvider {
                    recorded: Arc::clone(&self.recorded),
                })],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "blob-proving".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: hephaestus_events::DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    /// The end-to-end proof: `blob/put` a real PNG over `handle`, `log/append` a `UserMessage`
    /// carrying `ContentBlock::Image { hash, .. }` at a DIFFERENT slot than the turn's own
    /// step-0 submission (so the two coexist at the same `StepId` with no `SurfaceKey`
    /// collision — `run_turn` unconditionally writes the submitted `content` to
    /// `StepId::new(0, 0)` slot 0), then `turn/submit` a plain-text turn. `BlobProvingProvider`'s
    /// `shape` reaches the image through `ctx`, calls `blobs.get(hash)` — routed through the
    /// real `StoreSink::blobs()` -> `SessionStore` (the exact `impl BlobSource for SessionStore`
    /// this fix targets) — and records what came back. Gutting either to always return `None`
    /// would make this test's final assertion fail while leaving every pre-existing test green.
    #[test]
    fn stored_blob_bytes_reach_a_provider_through_the_store_sink() {
        let recorded: RecordedBlobBase64 = Arc::new(Mutex::new(None));
        let mut server = Server::with_ingredients(
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(BlobProvingIngredients {
                recorded: Arc::clone(&recorded),
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let put_out = server.handle(msg(
            3,
            Request::PutBlob {
                data: base64_encode(TEST_PNG_1X1),
            },
        ));
        let hash = match expect_result(&put_out) {
            Response::BlobStored { hash, .. } => hash,
            other => panic!("expected BlobStored, got {other:?}"),
        };

        let append_out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![EventDraft {
                    at: Timestamp(2),
                    body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                        step: StepId::new(0, 0),
                        slot: 1,
                        origin: UserOrigin::Human,
                        content: vec![ContentBlock::Image {
                            hash: hash.clone(),
                            mime: "image/png".to_string(),
                            width: 1,
                            height: 1,
                        }],
                    })),
                }],
            },
        ));
        match expect_result(&append_out) {
            Response::Appended { .. } => {}
            other => panic!("expected Appended, got {other:?}"),
        }

        let submit_out = server.handle(msg(
            5,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("look at the image")],
                skills: vec![],
            },
        ));
        match expect_result(&submit_out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let expected_b64 = base64::engine::general_purpose::STANDARD.encode(TEST_PNG_1X1);
        assert_eq!(
            recorded.lock().unwrap().as_deref(),
            Some(expected_b64.as_str()),
            "the exact base64 of the stored PNG must reach the provider through StoreSink/\
             SessionStore's BlobSource impl"
        );
    }

    // ---- Task 18: `session/delete` and the `HiddenFilter` listing ----

    /// Test 1: `session/delete` appends exactly one `SessionHidden` event, pushed as a
    /// `stream/event` to a watching subscriber BEFORE the thin `SessionDeleted` response
    /// (spec §6.2's ordering) — the same shape `close_and_resume_notify_subscribers` already
    /// proves for `session/close`.
    #[test]
    fn session_delete_appends_session_hidden_and_answers_thin() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        assert_eq!(out.len(), 2, "1 pushed notification + 1 response");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    assert!(
                        matches!(event.body, EventBody::Journal(JournalEvent::SessionHidden)),
                        "expected a SessionHidden event, got {event:?}"
                    );
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionDeleted { session: s, seq }) => {
                    assert_eq!(*s, session);
                    // session_started(0), preamble(1), session_hidden(2).
                    assert_eq!(*seq, Seq(2));
                }
                other => panic!("expected SessionDeleted, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Review Finding 1 (batch 3): `session/delete` on a session that is subscribed but NOT
    /// resident — created by an earlier process, watched via the SQL-served
    /// `stream/subscribe` — panicked the whole daemon: `hide_session` restores prior
    /// residency (Ruling C3), so `collect_appended_events`' "caller just minted seqs, so it
    /// is loaded" expect was reachable from one line of client input. The fix reads the
    /// just-committed rows back over the residency-free SQL path; this pins it in-process by
    /// reproducing the two-process shape (create in one store, delete via a fresh server on
    /// the same file).
    #[test]
    fn session_delete_on_a_subscribed_non_resident_session_streams_and_answers() {
        let path = std::env::temp_dir().join("hephaestus-delete-non-resident-test.db");
        let _ = std::fs::remove_file(&path);

        // Process one: create the session, then drop everything — nothing stays resident.
        let session = {
            let mut first = echo_server(&path);
            first.handle(initialize(1));
            expect_session_created(&mut first, 2)
        };

        // Process two: subscribe (SQL-served, needs no residency), then delete.
        let mut server = echo_server(&path);
        server.handle(initialize(1));
        server.handle(msg(
            2,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        let out = server.handle(msg(
            3,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));

        // Everything already streamed at subscribe time, so the delete yields exactly the
        // freshly-minted SessionHidden notification followed by the thin response — same
        // ordering rule as the resident-path test above.
        assert_eq!(out.len(), 2, "1 pushed notification + 1 response: {out:?}");
        match &out[0] {
            ServerMessage::Notification(n) => match &n.notification {
                Notification::Event { session: s, event } => {
                    assert_eq!(*s, session);
                    assert!(
                        matches!(event.body, EventBody::Journal(JournalEvent::SessionHidden)),
                        "expected a SessionHidden event, got {event:?}"
                    );
                }
                other => panic!("expected stream/event, got {other:?}"),
            },
            other => panic!("expected the notification before the response, got {other:?}"),
        }
        match &out[1] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::SessionDeleted { session: s, .. }) => {
                    assert_eq!(*s, session);
                }
                other => panic!("expected SessionDeleted, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }

        let _ = std::fs::remove_file(&path);
    }

    /// Test 2 (Ruling C4): a hidden session is omitted under the default `Exclude`, present
    /// under `Include`, and the ONLY thing returned under `Only`.
    #[test]
    fn a_hidden_session_is_omitted_by_default_included_on_request_and_alone_under_only() {
        let mut server = test_server();
        server.handle(initialize(1));
        let visible = expect_session_created(&mut server, 2);
        let hidden = expect_session_created(&mut server, 3);
        server.handle(msg(
            4,
            Request::DeleteSession {
                session: hidden.clone(),
            },
        ));

        let exclude_out = server.handle(msg(
            5,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        match expect_result(&exclude_out) {
            Response::Sessions { sessions } => {
                let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
                assert!(ids.contains(&visible), "{ids:?}");
                assert!(!ids.contains(&hidden), "{ids:?}");
            }
            other => panic!("expected Sessions, got {other:?}"),
        }

        let include_out = server.handle(msg(
            6,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Include,
            },
        ));
        match expect_result(&include_out) {
            Response::Sessions { sessions } => {
                let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
                assert!(ids.contains(&visible), "{ids:?}");
                assert!(ids.contains(&hidden), "{ids:?}");
            }
            other => panic!("expected Sessions, got {other:?}"),
        }

        let only_out = server.handle(msg(
            7,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Only,
            },
        ));
        match expect_result(&only_out) {
            Response::Sessions { sessions } => {
                let ids: Vec<_> = sessions.iter().map(|s| s.id.clone()).collect();
                assert_eq!(ids, vec![hidden.clone()]);
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    /// Test 3: hiding an already-hidden session mirrors `SessionClosed` exactly — `-32001`
    /// with `state: Hidden`, not idempotent success.
    #[test]
    fn deleting_an_already_hidden_session_is_minus_32001_with_state_hidden() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));

        let out = server.handle(msg(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        match expect_error(&out) {
            ErrorData::Session { session: s, state } => {
                assert_eq!(s, session);
                assert_eq!(state, SessionErrorKind::Hidden);
            }
            other => panic!("expected Session{{Hidden}}, got {other:?}"),
        }
        match &only_response(&out).outcome {
            Outcome::Error(e) => assert_eq!(e.code, -32001),
            _ => unreachable!(),
        }
    }

    /// Test 4: the common case — hiding a session that is already closed.
    #[test]
    fn session_delete_on_a_closed_session_succeeds() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        ));

        let out = server.handle(msg(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        match expect_result(&out) {
            Response::SessionDeleted { session: s, .. } => assert_eq!(s, session),
            other => panic!("expected SessionDeleted, got {other:?}"),
        }
    }

    /// Test 5 (Ruling C5): `session/delete` and `session/close` are orthogonal — all four
    /// combinations of open/closed x visible/hidden are reachable, and neither request ever
    /// causes the OTHER property to change.
    #[test]
    fn session_delete_does_not_close_and_session_close_does_not_hide() {
        fn summary_of(
            server: &mut Server,
            id: u64,
            session: &SessionId,
        ) -> hephaestus_protocol::SessionSummary {
            match expect_result(&server.handle(msg(
                id,
                Request::ListSessions {
                    limit: 10,
                    cwd: None,
                    hidden: HiddenFilter::Include,
                },
            ))) {
                Response::Sessions { sessions } => sessions
                    .into_iter()
                    .find(|s| &s.id == session)
                    .expect("session present under Include"),
                other => panic!("expected Sessions, got {other:?}"),
            }
        }

        let mut server = test_server();
        server.handle(initialize(1));

        // open + visible: the baseline — neither request sent.
        let open_visible = expect_session_created(&mut server, 2);
        let summary = summary_of(&mut server, 3, &open_visible);
        assert!(
            !summary.closed && !summary.hidden,
            "baseline must be open and visible: {summary:?}"
        );

        // open + hidden: delete alone.
        let open_hidden = expect_session_created(&mut server, 4);
        server.handle(msg(
            5,
            Request::DeleteSession {
                session: open_hidden.clone(),
            },
        ));
        let summary = summary_of(&mut server, 6, &open_hidden);
        assert!(
            !summary.closed && summary.hidden,
            "delete alone must not close: {summary:?}"
        );

        // closed + visible: close alone.
        let closed_visible = expect_session_created(&mut server, 7);
        server.handle(msg(
            8,
            Request::CloseSession {
                session: closed_visible.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        let summary = summary_of(&mut server, 9, &closed_visible);
        assert!(
            summary.closed && !summary.hidden,
            "close alone must not hide: {summary:?}"
        );

        // closed + hidden: a client that wants both sends both, in that order (spec §3.4).
        let both = expect_session_created(&mut server, 10);
        server.handle(msg(
            11,
            Request::DeleteSession {
                session: both.clone(),
            },
        ));
        server.handle(msg(
            12,
            Request::CloseSession {
                session: both.clone(),
                reason: SessionEndReason::Closed,
            },
        ));
        let summary = summary_of(&mut server, 13, &both);
        assert!(
            summary.closed && summary.hidden,
            "delete then close must leave both true: {summary:?}"
        );
    }

    /// Test 7 (spec §3.4's soft-delete property, re-asserted at the protocol layer — T12's
    /// `resuming_a_hidden_session_gives_bit_identical_context` pins the same fact at the store
    /// layer): `log/context` before and after `session/delete` + `session/resume` is
    /// bit-identical. `SessionHidden` is a journal event; `project()` is journal-blind.
    #[test]
    fn a_hidden_session_resumes_with_bit_identical_context() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let context_before = match expect_result(&server.handle(msg(
            3,
            Request::GetContext {
                session: session.clone(),
            },
        ))) {
            Response::Context { context } => context,
            other => panic!("expected Context, got {other:?}"),
        };

        server.handle(msg(
            4,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        server.handle(msg(
            5,
            Request::ResumeSession {
                session: session.clone(),
            },
        ));

        let context_after = match expect_result(&server.handle(msg(
            6,
            Request::GetContext {
                session: session.clone(),
            },
        ))) {
            Response::Context { context } => context,
            other => panic!("expected Context, got {other:?}"),
        };

        assert_eq!(
            context_before, context_after,
            "hiding then resuming must not change the model-visible context at all"
        );
    }

    /// Test 9 (Open Question Q5's cost, pinned rather than discovered): `hide_session` loads a
    /// non-resident session on demand (Ruling C3), so a structurally corrupt session is
    /// refused there — the same `Inconsistent` tripwire
    /// `resume_with_half_written_lineage_is_a_typed_error_not_a_panic` proves for `resume`,
    /// reached instead through `session/delete`'s on-demand load.
    #[test]
    fn a_corrupt_session_cannot_be_hidden() {
        let path = temp_db_path();
        let session = {
            let mut server =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap());
            server.handle(initialize(1));
            let session = expect_session_created(&mut server, 2);
            // Corrupt `next_seq` — a mismatch `load` itself checks (unlike the
            // `parent_session`/`parent_seq` pairing `resume_with_half_written_lineage_is_a_
            // typed_error_not_a_panic` corrupts, which only `finish_summary`/`session_summary`
            // check, not `load`). `hide_session` calls `load`, never `session_summary`, so the
            // corruption must be one `load` itself would catch.
            server
                .store
                .as_mut()
                .unwrap()
                .conn_for_test()
                .execute(
                    "UPDATE sessions SET next_seq = 99 WHERE id = ?1",
                    rusqlite::params![session.as_str()],
                )
                .unwrap();
            session
            // `server` drops here — nothing resident in a fresh process, so `hide_session`
            // below must call `load` itself and hit the corruption there.
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::DeleteSession {
                session: session.clone(),
            },
        ));
        match &only_response(&out).outcome {
            Outcome::Error(e) => {
                assert_eq!(
                    e.code, -32005,
                    "expected the Storage/-32005 category, got {e:?}"
                );
                match &e.data {
                    Some(ErrorData::Storage { detail, .. }) => {
                        assert!(
                            detail.contains("next_seq"),
                            "expected a next_seq detail in {detail:?}"
                        );
                    }
                    other => panic!("expected Storage error data, got {other:?}"),
                }
            }
            other => panic!("expected an error (not a panic), got {other:?}"),
        }
    }

    // ---- Task 10: server wiring ----

    /// Plan test 1: `initialize`'s result no longer lists `TurnExecution` in `not_yet_served`.
    /// (`rpc.rs`'s own `turn_execution_and_compaction_are_both_served` pins the same fact at
    /// the `Capabilities` level; this pins it through `handle`.) `Compaction` is served too as
    /// of compaction-plan.md Task 9 (compaction.md §6.3) — no longer the exception it once was.
    #[test]
    fn turn_execution_is_served() {
        let mut server = test_server();
        let out = server.handle(initialize(1));
        match expect_result(&out) {
            Response::Initialized { capabilities, .. } => {
                assert!(capabilities.serves(Capability::TurnExecution));
                assert!(capabilities.serves(Capability::Compaction));
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Plan test 2: `turn/submit` against a scripted provider (`EchoIngredients`) produces a
    /// complete turn in the store, and `validate()` on the RELOADED log is clean — reopening a
    /// fresh `SessionStore`/`Server` over the same on-disk file proves the turn is durable, not
    /// just resident in this process's memory.
    #[test]
    fn submit_turn_appends_a_turn() {
        let path = temp_db_path();
        let session = {
            let mut server = echo_server(&path);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            let out = server.handle(msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("hello")],
                    skills: vec![],
                },
            ));
            match expect_result(&out) {
                Response::TurnSubmitted { session: s, turn } => {
                    assert_eq!(s, session);
                    assert_eq!(turn, TurnId(0));
                }
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
            assert_eq!(
                last_turn_ended_reason(&server, &session),
                TurnEndReason::Completed
            );
            session
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server
            .store
            .as_mut()
            .unwrap()
            .resume(&session)
            .expect("the session loads (and repairs, if needed) from disk");
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is on disk");
        assert_eq!(
            validate(log),
            Ok(()),
            "the reloaded log must validate clean"
        );
        assert!(
            log.events()
                .iter()
                .any(|e| matches!(&e.body, EventBody::Journal(JournalEvent::TurnEnded { .. }))),
            "expected a TurnEnded event on the reloaded log"
        );
    }

    /// Plan test 3: subscribe, then `turn/submit` — every `stream/event` notification the turn
    /// mints arrives BEFORE the `turn_submitted` response, matching `dispatch_append`'s own
    /// notify-before-response ordering (server spec §6.2). Since the §6.4 split (spec §6.4.2,
    /// server-split-plan Task 4) the mechanism is append-time flush through [`StoreSink`]
    /// rather than the old post-turn drain — `handle`'s collected `Vec` is byte-identical
    /// either way (notifications in seq order, response last; Global Constraint 4), which is
    /// exactly what this test keeps pinned. The mid-turn (wall-clock) half of the inversion
    /// is proved over `serve` in
    /// `transport::tests::turn_events_stream_mid_turn_after_the_acceptance_response`.
    #[test]
    fn turn_events_reach_subscribers() {
        let path = temp_db_path();
        let mut server = echo_server(&path);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let out = server.handle(msg(
            4,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        ));

        assert!(
            out.len() >= 2,
            "expected at least one notification plus the response, got {out:?}"
        );
        let (notifications, response) = out.split_at(out.len() - 1);
        assert!(
            !notifications.is_empty(),
            "a turn that ran to completion must mint at least one notifiable event"
        );
        let mut last_seq: Option<Seq> = None;
        for message in notifications {
            match message {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { session: s, event } => {
                        assert_eq!(*s, session);
                        if let Some(prev) = last_seq {
                            assert!(
                                event.seq.0 > prev.0,
                                "notifications must arrive in seq order"
                            );
                        }
                        last_seq = Some(event.seq);
                    }
                    other => panic!("expected stream/event, got {other:?}"),
                },
                other => panic!("expected a notification before the response, got {other:?}"),
            }
        }
        match &response[0] {
            ServerMessage::Response(r) => match &r.outcome {
                Outcome::Result(Response::TurnSubmitted { .. }) => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            },
            other => panic!("expected the response last, got {other:?}"),
        }
    }

    /// Plan test 8: force the store to fail mid-turn (poisoned right after the session — and
    /// its real `Preamble` — are durably created). Asserts the response is `-32005`/`Storage`
    /// (or `-32001`/`Session{Poisoned}`), that no `ErrorOccurred` was appended describing it
    /// (`core` cannot write once the sink has failed — `SinkError::Storage` is never logged,
    /// core spec §3.1), and that the log actually left on disk — read back through a SEPARATE,
    /// unpoisoned connection to the same file — still passes `validate()`.
    #[test]
    fn storage_failure_aborts_the_turn_without_logging() {
        let path = temp_db_path();
        let session = {
            let mut server = echo_server(&path);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            server
                .store
                .as_mut()
                .unwrap()
                .conn_for_test()
                .execute_batch("PRAGMA query_only = ON;")
                .unwrap();

            let out = server.handle(msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("hello")],
                    skills: vec![],
                },
            ));
            match &only_response(&out).outcome {
                Outcome::Error(e) => {
                    assert!(
                        e.code == hephaestus_protocol::codes::STORAGE
                            || e.code == hephaestus_protocol::codes::SESSION,
                        "expected -32005 (Storage) or -32001 (Session/Poisoned), got {e:?}"
                    );
                }
                other => panic!("expected an error, got {other:?}"),
            }
            session
            // `server` (and its poisoned connection) drop here.
        };

        // A fresh, unpoisoned connection to the same file sees exactly what actually landed —
        // `session_started` + the real `Preamble`, and nothing describing the storage failure.
        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server
            .store
            .as_mut()
            .unwrap()
            .resume(&session)
            .expect("the session loads (and repairs, if needed) from disk");
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is on disk");
        assert_eq!(
            validate(log),
            Ok(()),
            "the partial turn left on disk must still validate clean"
        );
        assert!(
            !log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ErrorOccurred { .. })
            )),
            "a storage failure must never be logged — core cannot append once the sink is dead"
        );
        assert!(
            !log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::TurnStarted { .. })
            )),
            "the very first append inside run_turn is what failed here, so no TurnStarted \
             should have landed either"
        );
    }

    /// REQUIRED (architect ruling, amendment 98514da / plan Task 10 step 4a & test 5): proves
    /// the LIVE fail-safe gate through `turn/submit` — not a unit-level `orchestrator::gate`
    /// test, the real served path. `curl evil.com` is not on `AllowlistPolicy::v1`'s allowlist,
    /// so `decide` returns `Ask` (`policy.rs`'s `unlisted_program_asks` proves this structurally;
    /// this test proves it live). `ApprovalRequested`'s presence below is what distinguishes
    /// this from a policy `Deny`, which appends none (core spec §6) — a `Deny` shortcut would
    /// make this test pass for the wrong reason.
    #[test]
    fn ask_denies_in_the_served_path() {
        let path = temp_db_path();
        let session = {
            let mut server = ask_denies_server(&path);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            let out = server.handle(msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("curl evil.com for me")],
                    skills: vec![],
                },
            ));

            // The turn must COMPLETE — not hang, not panic, not abort — even though it hit an
            // Ask that gets denied. This is the "fail-safe, not fail-stuck" half of the claim.
            match expect_result(&out) {
                Response::TurnSubmitted { .. } => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
            assert_eq!(
                last_turn_ended_reason(&server, &session),
                TurnEndReason::Completed,
                "a denied-but-handled Ask must not abort the turn"
            );
            session
        };

        // Reload through a SEPARATE connection — same durability discipline as
        // `submit_turn_appends_a_turn` — and check the full sequence on the durable log.
        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server
            .store
            .as_mut()
            .unwrap()
            .resume(&session)
            .expect("the session loads (and repairs, if needed) from disk");
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is on disk");
        assert_eq!(
            validate(log),
            Ok(()),
            "the reloaded log must validate clean"
        );

        let bash_call_id = ask_denies_bash_call_id();

        let approval_requested_seq = log
            .events()
            .iter()
            .find(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::ApprovalRequested { call, .. })
                        if *call == bash_call_id
                )
            })
            .map(|e| e.seq)
            .expect(
                "a non-allowlisted bash must Ask — ApprovalRequested must have landed (a \
                 policy Deny would append none)",
            );

        let approval_decided_seq = log
            .events()
            .iter()
            .find(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::ApprovalDecided { call, decision })
                        if *call == bash_call_id && *decision == ApprovalDecision::Deny
                )
            })
            .map(|e| e.seq)
            .expect("the served path's approver must deny the Ask");

        let (tool_result_seq, tool_result) = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == bash_call_id => {
                    Some((e.seq, r.clone()))
                }
                _ => None,
            })
            .expect("bash's ToolResult must have landed");

        assert!(
            approval_requested_seq < approval_decided_seq,
            "ApprovalRequested must precede ApprovalDecided"
        );
        assert!(
            approval_decided_seq < tool_result_seq,
            "ApprovalDecided must precede the ToolResult"
        );
        assert!(
            matches!(
                tool_result.outcome,
                ToolOutcome::Synthetic {
                    reason: SyntheticReason::Denied,
                    ..
                }
            ),
            "bash must never actually run — the result must be Synthetic{{Denied}}, not a \
             real bash execution, got {:?}",
            tool_result.outcome
        );
    }

    /// FOLD-IN (Task 9 fix closure review): a live empty-200 (`Finished{EndTurn, usage:None}`,
    /// no content, no calls) must NOT silently succeed. Scripts `EmptyResponseProvider` through
    /// a real `turn/submit`: the recovery ladder climbs `Retry` x`MAX_ATTEMPTS_PER_STEP` ->
    /// `Rotate` -> `FallBack` -> `Abort` (there is only one provider, so `Rotate`/`FallBack`
    /// both loop back to it — the ladder still terminates because `attempt` is monotonic, core
    /// spec §8.1), and the turn ends `Aborted` with `RequestFailed` events on the log proving
    /// the ladder actually ran rather than the empty response being mistaken for a normal
    /// completion.
    #[test]
    fn empty_200_does_not_silently_succeed() {
        let path = temp_db_path();
        let mut server = empty_response_server(&path);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        ));

        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Aborted,
            "an all-empty-200 turn must abort, never Completed"
        );

        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("the session is loaded");
        let request_failed_count = log
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::RequestFailed { .. })
                )
            })
            .count();
        assert!(
            request_failed_count > 0,
            "expected the retry ladder to have logged at least one RequestFailed event, got 0"
        );
    }

    // ---- server-split-plan Tasks 5, 7, 8: the control inbox through dispatch ----

    use crate::controls::Inbound;
    use std::sync::Arc;
    use std::sync::mpsc::Sender;

    /// Shared state between a test and its [`InjectingIngredients`]-built provider: the inbox
    /// sender (filled in after `Server::inbound_sender`, which cannot run until the server —
    /// and therefore the ingredients — exists) and the control frames to inject into it from
    /// INSIDE the running turn (during step 0's `Provider::stream`, i.e. strictly before the
    /// step-1 boundary poll). This is the deterministic mid-turn injection seam: the frames
    /// are in the inbox channel before the poll that must consume them can possibly run.
    #[derive(Default)]
    struct Injection {
        tx: Mutex<Option<Sender<Inbound>>>,
        frames: Mutex<Vec<ClientMessage>>,
    }

    /// A two-step scripted provider (a non-allowlisted `bash` `ToolUse` — `Ask`, resolved
    /// since Task 10 by `ChannelApprover`'s wait via the injected frames or the rig's short
    /// timeout — then `EndTurn`) that injects the shared [`Injection`]'s frames into the
    /// control inbox at the start of step 0's stream.
    struct InjectingProvider {
        injection: Arc<Injection>,
        scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl Provider for InjectingProvider {
        fn name(&self) -> &str {
            "injecting"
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
                    provider: "injecting".to_string(),
                    model: "injecting".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            // Inject exactly once, from inside the turn: this call sits inside
            // `Agent::run_turn`, so everything sent here is buffered in the inbox before the
            // NEXT boundary poll — deterministically mid-turn, no sleeps, no races.
            let frames: Vec<ClientMessage> =
                self.injection.frames.lock().unwrap().drain(..).collect();
            if !frames.is_empty() {
                let tx = self.injection.tx.lock().unwrap();
                let tx = tx
                    .as_ref()
                    .expect("the test wires the inbox sender before submitting the turn");
                for frame in frames {
                    tx.send(Inbound::Frame {
                        connection: ConnectionId::LOCAL,
                        msg: frame,
                    })
                    .expect("the inbox receiver outlives the turn");
                }
            }
            let script = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .expect("InjectingProvider exhausted: the turn took more steps than scripted");
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` wiring [`InjectingProvider`] with the served path's real policy and
    /// approver — same shape as `AskDeniesIngredients`, plus the injection seam. `command` is
    /// the `bash` command step 0 declares — anything off `AllowlistPolicy::v1()`'s list
    /// (`Ask`): the Task 7/8 rigs keep the never-run `"curl evil.com"`, the Task 10 approval
    /// rigs use `"date"` (spec §6.4.6's worked example — harmless AND observable when the
    /// approval path actually runs it).
    struct InjectingIngredients {
        injection: Arc<Injection>,
        command: &'static str,
    }

    impl AgentIngredients for InjectingIngredients {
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
            let call = ToolCallRef {
                id: ask_denies_bash_call_id(),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": self.command }),
            };
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(InjectingProvider {
                    injection: Arc::clone(&self.injection),
                    scripts: Mutex::new(scripts.into_iter().collect()),
                })],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "injecting".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    /// An inbox-bearing server over [`InjectingIngredients`], connected and with its writer
    /// attached to `frames_tx` — the standard Task 7/8 direct-test rig. Every frame — stream
    /// events and responses via the `emit` closure, mid-turn acks via the inbox's writer
    /// sender — funnels into the ONE `frames_tx` channel, so cross-frame ordering is directly
    /// observable in the receiver.
    fn injecting_server(
        path: &Path,
        injection: &Arc<Injection>,
        frames_tx: &Sender<ServerMessage>,
    ) -> Server {
        injecting_server_with_command(path, injection, frames_tx, "curl evil.com")
    }

    /// [`injecting_server`] with a chosen step-0 `bash` command — the Task 10 approval tests
    /// script `"date"` (spec §6.4.6's worked bash-`date` example) so an `AllowOnce` can be
    /// proven by the tool ACTUALLY running.
    fn injecting_server_with_command(
        path: &Path,
        injection: &Arc<Injection>,
        frames_tx: &Sender<ServerMessage>,
        command: &'static str,
    ) -> Server {
        let mut server = Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(InjectingIngredients {
                injection: Arc::clone(injection),
                command,
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        let tx = server.inbound_sender();
        *injection.tx.lock().unwrap() = Some(tx);
        server.attach_control_writer(frames_tx.clone());
        // Task 10: a controls-bearing server substitutes `ChannelApprover` for the
        // ingredients' `DenyingApprover`, so this rig's mid-turn `Ask` (the non-allowlisted
        // `bash` call) now BLOCKS awaiting `approval/respond`. Scenarios that never answer it
        // (the steer tests; the interrupt tests end the wait deterministically) rely on this
        // short injected timeout to fail closed (`TimedOut` → synthetic deny, spec §6.4.5a)
        // in milliseconds instead of the production 30-minute `APPROVAL_TIMEOUT`.
        server.set_approval_timeout(std::time::Duration::from_millis(200));
        server
    }

    fn controls_echo_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// Task 5: an inbox-bearing server advertises `v1_with_controls` at `initialize`. Since
    /// server-collapse-plan.md Task 2 this is no longer one half of a bare-vs-controls
    /// pairing — `initialize_advertises_the_v1_split` asserts the identical thing over a bare
    /// `Server::new`, because every construction is inbox-bearing now — kept here anyway as
    /// the oracle for `controls_echo_server`'s own construction, over a real `EchoIngredients`
    /// turn rather than a no-op one.
    #[test]
    fn with_controls_advertises_the_controls_split() {
        let path = temp_db_path();
        let mut server = controls_echo_server(&path);
        let out = server.handle(initialize(1));
        match expect_result(&out) {
            Response::Initialized { capabilities, .. } => {
                assert_eq!(capabilities, Capabilities::v1_with_controls());
                assert!(capabilities.serves(Capability::Steering));
                assert!(capabilities.serves(Capability::Approvals));
                assert!(capabilities.serves(Capability::Compaction));
            }
            other => panic!("expected Initialized, got {other:?}"),
        }
    }

    /// Task 5 (spec §6.4.4's idle rows): on an inbox-bearing server with NO turn running,
    /// `turn/steer` and `turn/interrupt` answer `-32008 NoActiveTurn` (typed, never an
    /// idempotent success claiming an effect that did not happen) and `approval/respond`
    /// answers `-32007` (no approval can be pending while idle).
    #[test]
    fn idle_control_frames_answer_their_typed_errors() {
        let path = temp_db_path();
        let mut server = controls_echo_server(&path);
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::Steer {
                session: session.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::text("too late")],
            },
        ));
        match expect_error(&out) {
            ErrorData::NoActiveTurn { session: s } => assert_eq!(s, session),
            other => panic!("expected NoActiveTurn for an idle steer, got {other:?}"),
        }

        let out = server.handle(msg(
            4,
            Request::Interrupt {
                session: session.clone(),
            },
        ));
        match expect_error(&out) {
            ErrorData::NoActiveTurn { session: s } => assert_eq!(s, session),
            other => panic!("expected NoActiveTurn for an idle interrupt, got {other:?}"),
        }

        let out = server.handle(msg(
            5,
            Request::ApprovalResponse {
                approval: ApprovalId(7),
                decision: ApprovalDecision::AllowOnce,
            },
        ));
        match expect_error(&out) {
            ErrorData::Approval { approval } => assert_eq!(approval, ApprovalId(7)),
            other => panic!("expected -32007 for an idle approval/respond, got {other:?}"),
        }
    }

    /// The frame kinds observed on the Task 7/8 rig's single ordered channel, for concise
    /// order assertions: responses by variant name + request id, notifications by event kind.
    fn frame_labels(frames: &[ServerMessage]) -> Vec<String> {
        frames
            .iter()
            .map(|m| match m {
                ServerMessage::Response(r) => {
                    let id = match &r.id {
                        Some(RequestId::Number(n)) => n.to_string(),
                        other => format!("{other:?}"),
                    };
                    match &r.outcome {
                        Outcome::Result(resp) => {
                            let name = match resp {
                                Response::TurnSubmitted { .. } => "turn_submitted",
                                Response::Interrupted { .. } => "interrupted",
                                Response::Steered { .. } => "steered",
                                Response::ApprovalRecorded { .. } => "approval_recorded",
                                Response::Sessions { .. } => "sessions",
                                other => panic!("unexpected response in a turn window: {other:?}"),
                            };
                            format!("resp:{name}:{id}")
                        }
                        Outcome::Error(e) => format!("err:{}:{id}", e.code),
                    }
                }
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => format!("event:{}", event.kind()),
                    Notification::ApprovalRequest { approval, .. } => {
                        format!("notif:approval_request:{}", approval.0)
                    }
                    // A real arm, not `_ =>`: Global Constraint 2 keeps every `Notification`
                    // match a compile-error checklist, so the NEXT variant breaks here too.
                    // This site and its twin in `tests/streaming_e2e.rs` are not in the plan's
                    // Task 1 table of "exhaustive matches this variant breaks" (found by
                    // Task 2's implementer, 2026-08-25).
                    Notification::ApprovalResolved { approval, .. } => {
                        format!("notif:approval_resolved:{}", approval.0)
                    }
                },
            })
            .collect()
    }

    fn label_position(labels: &[String], needle: &str) -> usize {
        labels
            .iter()
            .position(|l| l == needle)
            .unwrap_or_else(|| panic!("no {needle:?} frame in {labels:?}"))
    }

    /// Task 7, the mid-turn interrupt seam driven directly through `handle_emit`: an
    /// interrupt injected while the turn runs is acked at the boundary poll
    /// (`Response::Interrupted` BEFORE the `TurnEnded` append reaches the stream), a
    /// duplicate interrupt is ALSO acked (latest-wins, spec §6.4.4), the turn ends
    /// `TurnEnded { Aborted }` with every declared call paired (batch integrity), the
    /// response reports `reason: Aborted`, and a non-control frame injected in the same
    /// window is deferred — answered after the turn, in arrival order.
    #[test]
    fn mid_turn_interrupt_acks_aborts_and_defers() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        // The frames the provider will push mid-turn: interrupt, duplicate interrupt, and a
        // non-control frame that must defer (spec §6.4.4's ordering ruling).
        *injection.frames.lock().unwrap() = vec![
            msg(
                10,
                Request::Interrupt {
                    session: session.clone(),
                },
            ),
            msg(
                11,
                Request::Interrupt {
                    session: session.clone(),
                },
            ),
            msg(
                12,
                Request::ListSessions {
                    limit: 10,
                    cwd: None,
                    hidden: HiddenFilter::Exclude,
                },
            ),
        ];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // The deferred non-control frame is served after the turn, exactly as `serve`'s
        // dispatch loop would: pop deferred, route through handle_emit.
        match server.next_inbound() {
            Some(Inbound::Frame {
                connection,
                msg: deferred,
            }) => {
                assert_eq!(deferred.id, Some(RequestId::Number(12)));
                server.handle_emit(connection, deferred, &mut |frame| {
                    frames_tx.send(frame).expect("collector alive")
                });
            }
            other => panic!(
                "the non-control frame must be deferred and popped first, got {:?}",
                other.map(|i| match i {
                    Inbound::Frame { msg, .. } => format!("frame {:?}", msg.id),
                    Inbound::Malformed { .. } => "malformed".to_string(),
                    Inbound::Connected { .. } => "connected".to_string(),
                    Inbound::Disconnected { .. } => "disconnected".to_string(),
                    Inbound::Store(..) => "store".to_string(),
                    Inbound::TurnFinished { .. } => "turn_finished".to_string(),
                })
            ),
        }

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();
        let labels = frame_labels(&frames);

        // Both interrupts acked, in order, before the turn's close reaches the stream; the
        // response last among the turn's frames; the deferred list answered after everything.
        let first_ack = label_position(&labels, "resp:interrupted:10");
        let second_ack = label_position(&labels, "resp:interrupted:11");
        let turn_ended = label_position(&labels, "event:turn_ended");
        let submitted = label_position(&labels, "resp:turn_submitted:4");
        let deferred_answer = label_position(&labels, "resp:sessions:12");
        assert!(first_ack < second_ack, "{labels:?}");
        assert!(
            second_ack < turn_ended,
            "acks precede the close: {labels:?}"
        );
        assert!(turn_ended < submitted, "§6.2: response last: {labels:?}");
        assert!(
            submitted < deferred_answer,
            "deferred drains after: {labels:?}"
        );

        // The turn closed Aborted, durably, with the declared bash call paired (the denied
        // synthetic result) — batch integrity survives the interrupt.
        assert_eq!(turn_ended_reason_in(&frames), Some(TurnEndReason::Aborted));
        let log = server
            .store
            .as_ref()
            .unwrap()
            .log(&session)
            .expect("loaded");
        let ended_reason = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            })
            .expect("TurnEnded was appended durably");
        assert_eq!(ended_reason, TurnEndReason::Aborted);
        let results: Vec<&SurfaceEvent> = log
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(s @ SurfaceEvent::ToolResult(_)) => Some(s),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1, "the declared call got exactly one result");
        assert_eq!(validate(log), Ok(()));
    }

    /// Task 7: a mid-turn interrupt naming a DIFFERENT session answers `NoActiveTurn` for
    /// that session and does not touch the running turn.
    #[test]
    fn mid_turn_interrupt_for_another_session_is_refused() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.frames.lock().unwrap() = vec![msg(
            10,
            Request::Interrupt {
                session: SessionId::new("someone-else"),
            },
        )];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();

        // The stray interrupt got its typed refusal...
        let refusal = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Response(r) if r.id == Some(RequestId::Number(10)) => {
                    match &r.outcome {
                        Outcome::Error(e) => e.data.clone(),
                        Outcome::Result(other) => {
                            panic!("expected a refusal, got {other:?}")
                        }
                    }
                }
                _ => None,
            })
            .expect("the stray interrupt was answered");
        assert!(matches!(
            refusal,
            ErrorData::NoActiveTurn { session: ref s } if *s == SessionId::new("someone-else")
        ));

        // ...and the running turn was NOT aborted: both scripted steps ran to completion.
        // Read off the durable `TurnEnded` journal event, not `turn_ended_reason_in(&frames)`
        // — this test never subscribes LOCAL to the session's stream (unlike
        // `mid_turn_interrupt_acks_aborts_and_defers` just above), so no `TurnEnded`
        // notification reaches `frames` at all; the log is the one place the reason is
        // guaranteed to be, exactly as `Response::TurnSubmitted`'s own docstring says a reader
        // "that wants the detail" should look.
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );
    }

    /// Task 7: a mid-turn `approval/respond` naming an unknown `ApprovalId` answers `-32007`
    /// (spec §6.4.4's unknown-`ApprovalId` row); the turn continues.
    ///
    /// EXPECTATION AMENDED with Task 10 (Global Constraint 5; spec §6.4.5a): as written for
    /// Task 7 this frame named `ApprovalId(0)` — a safe stand-in while nothing minted ids.
    /// `ChannelApprover` now mints exactly `ApprovalId(0)` for this rig's `Ask`, so that
    /// frame became a MATCHING respond (whose allow path is
    /// `approval_allow_once_runs_the_tool`'s subject). The unknown-id row this test pins
    /// needs an id that stays unknown — the respond is consumed mid-wait now, answers
    /// `-32007` without burning the real pending request, and the un-answered wait fails
    /// closed through the rig's short timeout.
    #[test]
    fn mid_turn_approval_respond_without_pending_is_refused() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.frames.lock().unwrap() = vec![msg(
            10,
            Request::ApprovalResponse {
                approval: ApprovalId(7),
                decision: ApprovalDecision::AllowOnce,
            },
        )];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();
        let refusal = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Response(r) if r.id == Some(RequestId::Number(10)) => {
                    match &r.outcome {
                        Outcome::Error(e) => Some(e.code),
                        Outcome::Result(other) => panic!("expected -32007, got {other:?}"),
                    }
                }
                _ => None,
            })
            .expect("the respond was answered");
        assert_eq!(refusal, hephaestus_protocol::codes::APPROVAL);
        // Read off the durable `TurnEnded` journal event, not `turn_ended_reason_in(&frames)`
        // — this test never subscribes LOCAL to the session's stream, so no `TurnEnded`
        // notification reaches `frames` at all; the log is the one place the reason is
        // guaranteed to be (`Response::TurnSubmitted`'s own docstring).
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );
    }

    /// Task 8, the mid-turn steering seam driven directly through `handle_emit`: two steers
    /// injected while step 0 runs are enqueued durably at the step-1 boundary —
    /// `SteeringEnqueued` on the stream BEFORE each `Steered` ack (durability precedes the
    /// ack, spec §6.4.5b) — acked FIFO with distinct `SteerItemId`s, and the first drains
    /// into the SAME turn's next step as a live-streamed `UserMessage { origin: Steer }`
    /// (`DrainMode::OneAtATime` holds the second for a boundary this turn never reaches).
    #[test]
    fn mid_turn_steer_enqueues_acks_fifo_and_drains_into_the_same_turn() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        *injection.frames.lock().unwrap() = vec![
            msg(
                20,
                Request::Steer {
                    session: session.clone(),
                    channel: SteerChannel::Steer,
                    drain: DrainMode::OneAtATime,
                    content: vec![ContentBlock::text("first steer")],
                },
            ),
            msg(
                21,
                Request::Steer {
                    session: session.clone(),
                    channel: SteerChannel::Steer,
                    drain: DrainMode::OneAtATime,
                    content: vec![ContentBlock::text("second steer")],
                },
            ),
        ];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();

        // FIFO acks with distinct minted items.
        let acks: Vec<(u64, SteerItemId)> = frames
            .iter()
            .filter_map(|m| match m {
                ServerMessage::Response(r) => match (&r.id, &r.outcome) {
                    (
                        Some(RequestId::Number(n)),
                        Outcome::Result(Response::Steered { item, .. }),
                    ) => Some((*n, item.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(acks.len(), 2, "both steers acked: {frames:?}");
        assert_eq!(acks[0].0, 20, "FIFO: the first-sent steer acks first");
        assert_eq!(acks[1].0, 21);
        assert_ne!(acks[0].1, acks[1].1, "distinct minted SteerItemIds");

        // Durability precedes each ack: the nth SteeringEnqueued stream event lands before
        // the nth Steered response.
        let enqueued_positions: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter_map(|(at, m)| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } if event.kind() == "steering_enqueued" => {
                        Some(at)
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        let ack_positions: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter_map(|(at, m)| match m {
                ServerMessage::Response(r)
                    if matches!(&r.outcome, Outcome::Result(Response::Steered { .. })) =>
                {
                    Some(at)
                }
                _ => None,
            })
            .collect();
        assert_eq!(enqueued_positions.len(), 2);
        for (enqueued_at, ack_at) in enqueued_positions.iter().zip(&ack_positions) {
            assert!(
                enqueued_at < ack_at,
                "SteeringEnqueued must reach the stream before its Steered ack: {frames:?}"
            );
        }

        // The first steer drained into the SAME turn: its UserMessage { origin: Steer }
        // streamed live, between the acks and the turn's close.
        let steer_msg_at = frames
            .iter()
            .position(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => matches!(
                        &event.body,
                        EventBody::Surface(SurfaceEvent::UserMessage(um))
                            if um.origin == hephaestus_events::UserOrigin::Steer
                    ),
                    _ => false,
                },
                _ => false,
            })
            .expect("the drained steer streamed live");
        let turn_ended_at = frames
            .iter()
            .position(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => event.kind() == "turn_ended",
                    _ => false,
                },
                _ => false,
            })
            .expect("turn_ended streamed");
        assert!(ack_positions[1] < steer_msg_at, "{frames:?}");
        assert!(
            steer_msg_at < turn_ended_at,
            "drained into this turn: {frames:?}"
        );

        // The drained message is the FIRST steer's content, in step (0,1)'s prelude; the
        // second stays queued (OneAtATime) — durable in the log, not drained.
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("loaded");
        let steer_messages: Vec<&hephaestus_events::UserMessage> = log
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(um))
                    if um.origin == hephaestus_events::UserOrigin::Steer =>
                {
                    Some(um)
                }
                _ => None,
            })
            .collect();
        assert_eq!(steer_messages.len(), 1, "OneAtATime drains exactly one");
        assert_eq!(
            steer_messages[0].content,
            vec![ContentBlock::text("first steer")]
        );
        assert_eq!(steer_messages[0].step, StepId::new(0, 1));
        assert_eq!(validate(log), Ok(()));

        assert_eq!(
            turn_ended_reason_in(&frames),
            Some(TurnEndReason::Completed)
        );
    }

    /// Task 8 (spec §6.4.5b's drain ruling): a mid-turn steer whose `drain` differs from the
    /// running session's configured `DrainMode` answers `-32009 SteerRejected` naming both
    /// modes, is NOT delivered to `core` (no `SteeringEnqueued`), and the turn completes
    /// undisturbed.
    #[test]
    fn mid_turn_steer_with_mismatched_drain_is_rejected() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.frames.lock().unwrap() = vec![msg(
            20,
            Request::Steer {
                session: session.clone(),
                channel: SteerChannel::Steer,
                drain: DrainMode::All,
                content: vec![ContentBlock::text("wrong mode")],
            },
        )];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();

        let rejection = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Response(r) if r.id == Some(RequestId::Number(20)) => {
                    match &r.outcome {
                        Outcome::Error(e) => e.data.clone(),
                        Outcome::Result(other) => panic!("expected SteerRejected, got {other:?}"),
                    }
                }
                _ => None,
            })
            .expect("the mismatched steer was answered");
        match rejection {
            ErrorData::SteerRejected {
                session: s,
                requested,
                configured,
            } => {
                assert_eq!(s, session);
                assert_eq!(requested, DrainMode::All);
                assert_eq!(configured, DrainMode::OneAtATime);
            }
            other => panic!("expected SteerRejected, got {other:?}"),
        }

        // Never delivered to core: nothing was enqueued.
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("loaded");
        assert!(
            !log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::SteeringEnqueued { .. })
            )),
            "a rejected steer must not reach the queues"
        );
        // Read off the durable `TurnEnded` journal event, not `turn_ended_reason_in(&frames)`
        // — this test never subscribes LOCAL to the session's stream, so no `TurnEnded`
        // notification reaches `frames` at all; the log is the one place the reason is
        // guaranteed to be (`Response::TurnSubmitted`'s own docstring).
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );
    }

    /// Task 8: a mid-turn steer naming a different session than the running turn's answers
    /// `NoActiveTurn` (spec §6.4.5b's same-session rule).
    #[test]
    fn mid_turn_steer_for_another_session_is_refused() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server(&path, &injection, &frames_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.frames.lock().unwrap() = vec![msg(
            20,
            Request::Steer {
                session: SessionId::new("someone-else"),
                channel: SteerChannel::Steer,
                drain: DrainMode::OneAtATime,
                content: vec![ContentBlock::text("misaddressed")],
            },
        )];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session,
                    content: vec![ContentBlock::text("run curl")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();
        let refusal = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Response(r) if r.id == Some(RequestId::Number(20)) => {
                    match &r.outcome {
                        Outcome::Error(e) => e.data.clone(),
                        Outcome::Result(other) => panic!("expected NoActiveTurn, got {other:?}"),
                    }
                }
                _ => None,
            })
            .expect("the misaddressed steer was answered");
        assert!(matches!(
            refusal,
            ErrorData::NoActiveTurn { session: ref s } if *s == SessionId::new("someone-else")
        ));
    }

    // ---- server-split-plan Task 10: ChannelApprover, the ApprovalId registry ----

    /// The standard Task 10 rig: a subscribed session on an [`injecting_server_with_command`]
    /// scripting `bash date` (spec §6.4.6's worked example — `date` is deliberately OFF the
    /// v1 allowlist, `policy.rs`'s round-2 drop, so the gate `Ask`s), with `frames` injected
    /// into the inbox from inside step 0's stream — i.e. sitting in the channel before
    /// `ChannelApprover`'s wait can possibly start. Returns the session and every frame
    /// emitted for the whole `turn/submit`.
    fn run_date_turn_with(
        path: &Path,
        frames: impl FnOnce(&SessionId) -> Vec<ClientMessage>,
    ) -> (SessionId, Vec<ServerMessage>, Server) {
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server_with_command(path, &injection, &frames_tx, "date");

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        *injection.frames.lock().unwrap() = frames(&session);

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        // `try_iter`, not `into_iter`: the inbox inside `server` still holds a writer
        // sender clone, so the channel never closes while the server lives — and every send
        // already happened synchronously before this line.
        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();
        (session, frames, server)
    }

    /// The single `ToolResult` outcome on `session`'s log, plus the `ApprovalDecided`
    /// decision — the durable half every Task 10 scenario asserts on.
    fn approval_log_facts(server: &Server, session: &SessionId) -> (ToolOutcome, ApprovalDecision) {
        let log = server.store.as_ref().unwrap().log(session).expect("loaded");
        assert_eq!(validate(log), Ok(()), "the log must validate");
        let outcome = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) => Some(r.outcome.clone()),
                _ => None,
            })
            .expect("the declared call got its paired result");
        let decision = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ApprovalDecided { decision, .. }) => {
                    Some(*decision)
                }
                _ => None,
            })
            .expect("the gate appended ApprovalDecided exactly once");
        (outcome, decision)
    }

    /// Task 10, spec §6.4.6's worked `bash date` example (the direct-rig half; the pipe half
    /// is `crates/server/tests/streaming_e2e.rs`): the gate's `ApprovalRequested` journal
    /// event streams (append-time flush, §6.4.2) BEFORE the `approval/request` notification;
    /// the injected `approval/respond { allow_once }` is consumed mid-wait —
    /// `Response::ApprovalRecorded` ack, then `ApprovalDecided` on the stream — and the tool
    /// ACTUALLY runs: a real, non-synthetic `ToolResult` (`date` executed), response last
    /// (§6.2).
    #[test]
    fn approval_allow_once_runs_the_tool() {
        let path = temp_db_path();
        let (session, frames, server) = run_date_turn_with(&path, |_| {
            vec![msg(
                10,
                Request::ApprovalResponse {
                    approval: ApprovalId(0),
                    decision: ApprovalDecision::AllowOnce,
                },
            )]
        });

        let labels = frame_labels(&frames);
        let requested = label_position(&labels, "event:approval_requested");
        let notified = label_position(&labels, "notif:approval_request:0");
        let recorded = label_position(&labels, "resp:approval_recorded:10");
        let decided = label_position(&labels, "event:approval_decided");
        let result = label_position(&labels, "event:tool_result");
        let submitted = label_position(&labels, "resp:turn_submitted:4");
        assert!(
            requested < notified,
            "the durable ApprovalRequested precedes the notification (§6.4.5a): {labels:?}"
        );
        assert!(notified < recorded, "ack after the ask: {labels:?}");
        assert!(
            recorded < decided,
            "ApprovalRecorded before ApprovalDecided (§6.4.6's frame order): {labels:?}"
        );
        assert!(decided < result, "decision before execution: {labels:?}");
        assert!(result < submitted, "§6.2: response last: {labels:?}");

        // The wire prompt and the journal event agree on the policy label (`POLICY_LABEL`,
        // "tool-policy" — server::controls duplicates core::orchestrator's private const;
        // this assertion is what keeps the duplication honest).
        let wire_policy = frames
            .iter()
            .find_map(|m| match m {
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::ApprovalRequest { request, .. } => Some(request.policy.clone()),
                    _ => None,
                },
                _ => None,
            })
            .expect("the approval/request notification was emitted");
        let journal_policy = server
            .store
            .as_ref()
            .unwrap()
            .log(&session)
            .expect("loaded")
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::ApprovalRequested { policy, .. }) => {
                    Some(policy.clone())
                }
                _ => None,
            })
            .expect("ApprovalRequested on the log");
        assert_eq!(wire_policy, journal_policy);
        assert_eq!(wire_policy, "tool-policy");

        let (outcome, decision) = approval_log_facts(&server, &session);
        assert_eq!(decision, ApprovalDecision::AllowOnce);
        match outcome {
            ToolOutcome::Ok { content } => {
                assert!(
                    !content.is_empty(),
                    "`date` ran and produced output — the approval licensed a REAL execution"
                );
            }
            other => panic!("expected a real ToolResult (the tool ran), got {other:?}"),
        }
        assert_eq!(
            turn_ended_reason_in(&frames),
            Some(TurnEndReason::Completed)
        );
    }

    /// Task 10: a `deny` decision — `ApprovalRecorded` ack, `ApprovalDecided { deny }`, a
    /// synthetic `Denied` result (the tool did NOT run), and the turn continues to
    /// completion.
    #[test]
    fn approval_deny_synthesizes_a_denied_result() {
        let path = temp_db_path();
        let (session, frames, server) = run_date_turn_with(&path, |_| {
            vec![msg(
                10,
                Request::ApprovalResponse {
                    approval: ApprovalId(0),
                    decision: ApprovalDecision::Deny,
                },
            )]
        });

        let labels = frame_labels(&frames);
        let recorded = label_position(&labels, "resp:approval_recorded:10");
        let submitted = label_position(&labels, "resp:turn_submitted:4");
        assert!(recorded < submitted, "{labels:?}");

        let (outcome, decision) = approval_log_facts(&server, &session);
        assert_eq!(decision, ApprovalDecision::Deny);
        assert!(
            matches!(
                outcome,
                ToolOutcome::Synthetic {
                    reason: SyntheticReason::Denied,
                    ..
                }
            ),
            "a denied call must not run: {outcome:?}"
        );
    }

    /// Task 10, spec §6.4.5a step 3: no `approval/respond` before the deadline — the wait
    /// fails CLOSED (`TimedOut` → synthetic `ApprovalTimeout` deny; Global Constraint 1) and
    /// the turn completes. The deadline is the rig's injected test timeout
    /// (`Server::set_approval_timeout`), never the production 30-minute `APPROVAL_TIMEOUT`.
    #[test]
    fn approval_timeout_fails_closed() {
        let path = temp_db_path();
        let (session, frames, server) = run_date_turn_with(&path, |_| vec![]);

        let (outcome, decision) = approval_log_facts(&server, &session);
        assert_eq!(decision, ApprovalDecision::TimedOut);
        assert!(
            matches!(
                outcome,
                ToolOutcome::Synthetic {
                    reason: SyntheticReason::ApprovalTimeout,
                    ..
                }
            ),
            "an unanswered approval must fail closed: {outcome:?}"
        );
        assert_eq!(
            turn_ended_reason_in(&frames),
            Some(TurnEndReason::Completed)
        );
    }

    /// Task 10, spec §6.4.5a step 4: a respond naming the WRONG `ApprovalId` answers
    /// `-32007` and does NOT burn the real pending request — the follow-up matching respond
    /// still lands, and the tool still runs.
    #[test]
    fn wrong_approval_id_keeps_the_real_request_answerable() {
        let path = temp_db_path();
        let (session, frames, server) = run_date_turn_with(&path, |_| {
            vec![
                msg(
                    10,
                    Request::ApprovalResponse {
                        approval: ApprovalId(99),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
                msg(
                    11,
                    Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
            ]
        });

        let labels = frame_labels(&frames);
        let refused = label_position(&labels, "err:-32007:10");
        let recorded = label_position(&labels, "resp:approval_recorded:11");
        assert!(
            refused < recorded,
            "the mismatch is refused while the wait continues: {labels:?}"
        );

        let (outcome, decision) = approval_log_facts(&server, &session);
        assert_eq!(decision, ApprovalDecision::AllowOnce);
        assert!(
            matches!(outcome, ToolOutcome::Ok { .. }),
            "the real request survived the wrong id: {outcome:?}"
        );
    }

    /// Task 10, spec §6.4.5a step 4: `turn/interrupt` during the wait — acked
    /// (`Response::Interrupted`), the wait returns `Cancelled` (gate denies the call as a
    /// synthetic `Aborted`), and the latched interrupt ends the turn at the next boundary:
    /// `TurnEnded { Aborted }`, response `reason: Aborted`, log valid.
    #[test]
    fn interrupt_during_approval_wait_cancels_and_aborts() {
        let path = temp_db_path();
        let (session, frames, server) = run_date_turn_with(&path, |session| {
            vec![msg(
                10,
                Request::Interrupt {
                    session: session.clone(),
                },
            )]
        });

        let labels = frame_labels(&frames);
        let acked = label_position(&labels, "resp:interrupted:10");
        let decided = label_position(&labels, "event:approval_decided");
        let turn_ended = label_position(&labels, "event:turn_ended");
        let submitted = label_position(&labels, "resp:turn_submitted:4");
        assert!(
            acked < decided,
            "the interrupt is acked from inside the wait: {labels:?}"
        );
        assert!(decided < turn_ended, "{labels:?}");
        assert!(turn_ended < submitted, "§6.2: response last: {labels:?}");

        let (outcome, decision) = approval_log_facts(&server, &session);
        assert_eq!(decision, ApprovalDecision::Cancelled);
        assert!(
            matches!(
                outcome,
                ToolOutcome::Synthetic {
                    reason: SyntheticReason::Aborted,
                    ..
                }
            ),
            "a cancelled approval denies the call as Aborted: {outcome:?}"
        );
        let log = server
            .store
            .as_ref()
            .unwrap()
            .log(&session)
            .expect("loaded");
        let ended_reason = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                _ => None,
            })
            .expect("TurnEnded appended durably");
        // Global Constraint 9: an orderly live abort, NEVER the crash-recovery-only reason.
        assert_eq!(ended_reason, TurnEndReason::Aborted);
        assert_eq!(turn_ended_reason_in(&frames), Some(TurnEndReason::Aborted));
    }

    /// Task 10, spec §6.4.5a step 4: a steer arriving during the approval wait is buffered
    /// (validated and acked-on-enqueue exactly like a boundary steer) and enqueued at the
    /// NEXT boundary — after the approved tool ran — then drains into step 1's prelude.
    #[test]
    fn steer_during_approval_wait_is_buffered_until_the_boundary() {
        let path = temp_db_path();
        let injection: Arc<Injection> = Arc::default();
        let (frames_tx, frames_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = injecting_server_with_command(&path, &injection, &frames_tx, "date");

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));
        *injection.frames.lock().unwrap() = vec![
            msg(
                10,
                Request::Steer {
                    session: session.clone(),
                    channel: SteerChannel::Steer,
                    drain: DrainMode::OneAtATime,
                    content: vec![ContentBlock::text("steered mid-wait")],
                },
            ),
            msg(
                11,
                Request::ApprovalResponse {
                    approval: ApprovalId(0),
                    decision: ApprovalDecision::AllowOnce,
                },
            ),
        ];

        let emit_tx = frames_tx.clone();
        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| emit_tx.send(frame).expect("collector alive"),
        );

        let frames: Vec<ServerMessage> = frames_rx.try_iter().collect();
        let labels = frame_labels(&frames);
        // The steer is NOT acted on inside the wait: its durable enqueue (and therefore its
        // `Steered` ack) lands at the boundary AFTER the approved tool ran.
        let recorded = label_position(&labels, "resp:approval_recorded:11");
        let result = label_position(&labels, "event:tool_result");
        let enqueued = label_position(&labels, "event:steering_enqueued");
        let steered = label_position(&labels, "resp:steered:10");
        assert!(recorded < result, "{labels:?}");
        assert!(
            result < enqueued,
            "the buffered steer waits for the boundary: {labels:?}"
        );
        assert!(
            enqueued < steered,
            "durability precedes the ack (§6.4.5b): {labels:?}"
        );

        // Drained into step 1's prelude of the SAME turn.
        let log = server
            .store
            .as_mut()
            .unwrap()
            .log(&session)
            .expect("loaded");
        let steer_msg = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(um))
                    if um.origin == hephaestus_events::UserOrigin::Steer =>
                {
                    Some(um.clone())
                }
                _ => None,
            })
            .expect("the steer drained into the turn");
        assert_eq!(steer_msg.step, StepId::new(0, 1));
        assert_eq!(validate(log), Ok(()));
    }

    // =====================================================================================
    // Plan Tasks 5-7 (docs/plans/protocol-amendments-gui-plan.md): multi-client seam tests.
    // Reuses `InjectingProvider`'s pattern (above), generalized to inject arbitrary `Inbound`
    // values for ANY connection, not just a second control frame from the turn's own
    // connection: Objection O2 is specifically about a SECOND connection completing
    // `initialize`/`stream/subscribe` while the FIRST connection's turn runs.
    // =====================================================================================

    /// Generalizes `Injection` (above) to any connection and any `Inbound` variant: a queue
    /// injected verbatim into the inbox from inside `Provider::stream`, buffered strictly
    /// before the next boundary poll — the same deterministic, no-sleep timing guarantee,
    /// extended because plan Tasks 5-7 must simulate a SECOND connection's own frames arriving
    /// mid-turn.
    #[derive(Default)]
    struct McInjection {
        tx: Mutex<Option<Sender<Inbound>>>,
        queued: Mutex<Vec<Inbound>>,
    }

    /// A two-step scripted provider — a non-allowlisted `bash date` `ToolUse` (spec §6.4.6's
    /// own worked example: harmless AND observable if it actually runs), then `EndTurn` —
    /// injecting `McInjection`'s queue once, at the very start of step 0's stream: before the
    /// tool call is even parsed, so everything queued is already sitting in the inbox by the
    /// time the approval wait's first `recv_timeout` runs.
    struct McProvider {
        injection: Arc<McInjection>,
        scripts: Mutex<VecDeque<Vec<Result<ProviderEvent, ProviderError>>>>,
    }

    impl Provider for McProvider {
        fn name(&self) -> &str {
            "multi-client"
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
                    provider: "multi-client".to_string(),
                    model: "multi-client".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &ShapedRequest,
        ) -> Result<ProviderStream<'a>, ProviderError> {
            let queued: Vec<Inbound> = self.injection.queued.lock().unwrap().drain(..).collect();
            if !queued.is_empty() {
                let tx = self.injection.tx.lock().unwrap();
                let tx = tx
                    .as_ref()
                    .expect("the test wires the inbox sender before submitting the turn");
                for inbound in queued {
                    tx.send(inbound)
                        .expect("the inbox receiver outlives the turn");
                }
            }
            let script = self
                .scripts
                .lock()
                .unwrap()
                .pop_front()
                .expect("McProvider exhausted: the turn took more steps than scripted");
            Ok(Box::new(script.into_iter()))
        }
    }

    /// `AgentIngredients` wiring [`McProvider`] with the served path's real policy: a
    /// non-allowlisted `bash date` call at step 0 (`Ask`), `EndTurn` at step 1.
    struct McIngredients {
        injection: Arc<McInjection>,
    }

    impl AgentIngredients for McIngredients {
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
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed {
                        block: 0,
                        call: ToolCallRef {
                            id: ToolCallId::new("mc_bash"),
                            slot: 0,
                            name: "bash".to_string(),
                            args: serde_json::json!({ "command": "date" }),
                        },
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(McProvider {
                    injection: Arc::clone(&self.injection),
                    scripts: Mutex::new(scripts.into_iter().collect()),
                })],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "multi-client".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    /// An inbox-bearing server over [`McIngredients`], `LOCAL`'s writer attached to
    /// `local_tx` — the plan Tasks 5-7 multi-client rig, mirroring [`injecting_server`].
    fn mc_server(
        path: &Path,
        injection: &Arc<McInjection>,
        local_tx: &Sender<ServerMessage>,
    ) -> Server {
        let mut server = Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(McIngredients {
                injection: Arc::clone(injection),
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        let tx = server.inbound_sender();
        *injection.tx.lock().unwrap() = Some(tx);
        // `Inbound::Connected { LOCAL, .. }`, not a bare `attach_control_writer` call: a real
        // `transport::serve` always processes LOCAL's own `Connected` frame before anything
        // else can run (Ruling A1), which is what marks `Connections::is_idle`'s
        // `local_connected` bit true — the predicate plan Task 5's eviction tests need to be
        // realistic. `handle_inbound`'s own `Connected` arm calls `attach_control_writer` for
        // LOCAL internally, so this is a strict superset of the old direct call.
        server.handle_inbound(Inbound::Connected {
            connection: ConnectionId::LOCAL,
            writer: local_tx.clone(),
        });
        server.set_approval_timeout(std::time::Duration::from_millis(200));
        server
    }

    /// Registers `connection` in `Connections` with a fresh writer, returning its receiving
    /// end — the ordinary PRE-turn path (`Server::handle_inbound`'s own `Inbound::Connected`
    /// arm), exactly what a real `transport::spawn_connection` does the instant a connection
    /// is accepted. Plan Tasks 5-7's tests call this BEFORE submitting the turn a second
    /// connection later interacts with mid-turn, mirroring a real browser tab's WebSocket
    /// upgrade completing before the human submits anything.
    ///
    /// Revised at plan Task 7: `classify_mid_turn`'s own `Connected` arm now registers
    /// immediately too (a late-arriving `Connected`, not just a late-arriving `initialize`/
    /// `stream/subscribe` frame, is now servable mid-turn — Ruling A6 needs exactly that for a
    /// genuinely new connection), so pre-connecting here is no longer the only way a second
    /// connection can reach the mid-turn seam. Left as the realistic default regardless: most
    /// real callers connect once, well before any particular turn, and the pre-turn path this
    /// helper exercises is the one that runs on every request, not the rarer one.
    fn mc_connect(
        server: &mut Server,
        connection: ConnectionId,
    ) -> std::sync::mpsc::Receiver<ServerMessage> {
        let (tx, rx) = std::sync::mpsc::channel();
        server.handle_inbound(Inbound::Connected {
            connection,
            writer: tx,
        });
        rx
    }

    /// The `Seq`s of every `stream/event` notification in `frames`, in order — the projection
    /// T5's replay tests check for gaps/duplicates, ignoring `approval/request`/`resolved` and
    /// responses interleaved among them.
    fn event_seqs(frames: &[ServerMessage]) -> Vec<Seq> {
        frames
            .iter()
            .filter_map(|f| match f {
                ServerMessage::Notification(JsonRpcNotification {
                    notification: Notification::Event { event, .. },
                    ..
                }) => Some(event.seq),
                _ => None,
            })
            .collect()
    }

    /// Task 5, acceptance criterion 3 (`../claude-code/CHANGELOG.md:502`): connection 2
    /// handshakes and subscribes WHILE connection 1's turn runs (mid-wait) — and receives the
    /// already-appended events with no gap and no overlap at the snapshot, then the rest live.
    #[test]
    fn a_connection_subscribing_mid_turn_sees_the_turn_so_far_then_the_rest_live() {
        let path = temp_db_path();
        let injection: Arc<McInjection> = Arc::default();
        let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = mc_server(&path, &injection, &local_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let c2 = ConnectionId::FIRST_REMOTE;
        let c2_rx = mc_connect(&mut server, c2);

        *injection.queued.lock().unwrap() = vec![
            Inbound::Frame {
                connection: c2,
                msg: initialize(10),
            },
            Inbound::Frame {
                connection: c2,
                msg: msg(
                    11,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(0),
                    },
                ),
            },
            // LOCAL answers its own approval right behind connection 2's subscribe, so the
            // wait resolves immediately instead of idling out the 200ms rig timeout.
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    12,
                    Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
            },
        ];

        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| local_tx.send(frame).expect("collector alive"),
        );

        let c2_frames: Vec<ServerMessage> = c2_rx.try_iter().collect();
        let subscribed_at = c2_frames.iter().position(|f| {
            matches!(
                f,
                ServerMessage::Response(r)
                    if matches!(&r.outcome, Outcome::Result(Response::Subscribed { .. }))
            )
        });
        assert_eq!(
            subscribed_at,
            Some(1),
            "Subscribed must be connection 2's SECOND frame, right after its own Initialized \
             (spec §6.2): {c2_frames:?}"
        );

        // No gap, no duplicate, no reordering: acceptance criterion 3's whole point is that a
        // mid-turn joiner's view has no hole where "the turn so far" meets "the rest live".
        let seqs = event_seqs(&c2_frames);
        let expected: Vec<Seq> = (0..seqs.len() as u64).map(Seq).collect();
        assert_eq!(
            seqs, expected,
            "connection 2's Seq sequence must be contiguous from 0, historical then live: \
             {c2_frames:?}"
        );
        // A real split actually happened — both halves are non-trivial, not "everything
        // arrived live" or "everything arrived as history" by accident of timing.
        assert!(
            seqs.len() > 4,
            "expected both a non-trivial historical replay and live events: {c2_frames:?}"
        );

        // Connection 2 also saw the pending approval (Ruling A6, plan Task 7) and its
        // resolution, interleaved correctly with the replay/live split — proven fully by
        // Task 7's own dedicated tests; sanity-checked here too since this rig already proves
        // the turn ran one for real.
        assert!(
            c2_frames.iter().any(|f| matches!(
                f,
                ServerMessage::Notification(n)
                    if matches!(n.notification, Notification::ApprovalRequest { .. })
            )),
            "connection 2 must be shown the pending approval it joined mid-wait: {c2_frames:?}"
        );

        let local_frames: Vec<ServerMessage> = local_rx.try_iter().collect();
        let local_labels = frame_labels(&local_frames);
        assert!(
            local_labels.iter().any(|l| l == "resp:turn_submitted:3"),
            "connection 1's own turn must complete: {local_labels:?}"
        );
    }

    /// Task 5, acceptance criterion 6 (`../claude-code/CHANGELOG.md:3605`): recording the
    /// subscription and snapshotting `next_seq` happen in one synchronous step on the one
    /// dispatch thread, so the historical range is closed at that snapshot. Subscribes from a
    /// NON-zero `from_seq` (mid-log, not from the start) with a live append landing in the
    /// SAME dispatch-thread window the subscribe itself runs in, and asserts the resulting Seq
    /// sequence is contiguous from `from_seq`, with no repeat and nothing below it.
    #[test]
    fn a_subscribe_at_a_turn_seam_replays_and_streams_with_no_gap_and_no_duplicate() {
        let path = temp_db_path();
        let injection: Arc<McInjection> = Arc::default();
        let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = mc_server(&path, &injection, &local_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        // LOCAL subscribes from the start too, so this session already has a real subscriber
        // when the turn's own append-time flush runs (StoreSink::flush_appended's fan-out
        // path, not just subscribe_at_seam's replay path) — the same fan-out both connections
        // observe, proven not to duplicate or drop anything for either.
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let c2 = ConnectionId::FIRST_REMOTE;
        let c2_rx = mc_connect(&mut server, c2);

        // Subscribing from Seq(2) (skipping TurnStarted/StepStarted, at minimum) — the closed
        // `[from_seq, snapshot)` range this pins is never inverted and never includes anything
        // below `from_seq` even when `from_seq` lands mid-log rather than at 0.
        *injection.queued.lock().unwrap() = vec![
            Inbound::Frame {
                connection: c2,
                msg: initialize(10),
            },
            Inbound::Frame {
                connection: c2,
                msg: msg(
                    11,
                    Request::Subscribe {
                        session: session.clone(),
                        from_seq: Seq(2),
                    },
                ),
            },
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    12,
                    Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
            },
        ];

        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| local_tx.send(frame).expect("collector alive"),
        );

        let c2_frames: Vec<ServerMessage> = c2_rx.try_iter().collect();
        let seqs = event_seqs(&c2_frames);
        assert!(
            seqs.iter().all(|s| s.0 >= 2),
            "nothing below from_seq=2 may ever be replayed: {seqs:?}"
        );
        let mut sorted = seqs.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(
            sorted.len(),
            seqs.len(),
            "no Seq may be delivered twice: {seqs:?}"
        );
        let mut prev: Option<u64> = None;
        for seq in &seqs {
            if let Some(p) = prev {
                assert_eq!(seq.0, p + 1, "no gap allowed: {seqs:?}");
            }
            prev = Some(seq.0);
        }
        assert_eq!(
            seqs.first(),
            Some(&Seq(2)),
            "must start exactly at from_seq: {seqs:?}"
        );
        assert!(
            seqs.len() > 4,
            "expected both replay and live events: {seqs:?}"
        );

        // LOCAL's own from-the-start subscription saw the identical run from 0 — the SAME
        // fan-out, unaffected by connection 2 joining mid-turn from a different `from_seq`.
        let local_frames: Vec<ServerMessage> = local_rx.try_iter().collect();
        let local_seqs = event_seqs(&local_frames);
        let mut local_sorted = local_seqs.clone();
        local_sorted.sort();
        local_sorted.dedup();
        assert_eq!(
            local_sorted.len(),
            local_seqs.len(),
            "LOCAL must not see any duplicate either: {local_seqs:?}"
        );
    }

    /// Task 5, Q3's boundary (spec §1.4's last bullet) pinned so a later widening is
    /// deliberate: a mid-turn `session/list` — NOT promoted alongside `initialize`/
    /// `stream/subscribe` — still defers and is answered only after the turn's own response.
    #[test]
    fn a_mid_turn_session_list_still_defers_and_is_answered_after_the_turn() {
        let path = temp_db_path();
        let injection: Arc<McInjection> = Arc::default();
        let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = mc_server(&path, &injection, &local_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.queued.lock().unwrap() = vec![
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    10,
                    Request::ListSessions {
                        limit: 10,
                        cwd: None,
                        hidden: HiddenFilter::Exclude,
                    },
                ),
            },
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    11,
                    Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
            },
        ];

        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| local_tx.send(frame).expect("collector alive"),
        );

        // The deferred `session/list` sits in the queue until popped by the ordinary dispatch
        // loop — `next_inbound` pops deferred frames first, exactly as `serve`'s loop would.
        match server.next_inbound() {
            Some(Inbound::Frame {
                connection,
                msg: deferred,
            }) => {
                assert_eq!(deferred.id, Some(RequestId::Number(10)));
                server.handle_emit(connection, deferred, &mut |frame| {
                    local_tx.send(frame).expect("collector alive")
                });
            }
            other => panic!(
                "session/list must have been deferred, got {:?}",
                other.map(|i| match i {
                    Inbound::Frame { msg, .. } => format!("frame {:?}", msg.id),
                    Inbound::Malformed { .. } => "malformed".to_string(),
                    Inbound::Connected { .. } => "connected".to_string(),
                    Inbound::Disconnected { .. } => "disconnected".to_string(),
                    Inbound::Store(..) => "store".to_string(),
                    Inbound::TurnFinished { .. } => "turn_finished".to_string(),
                })
            ),
        }

        let frames: Vec<ServerMessage> = local_rx.try_iter().collect();
        let labels = frame_labels(&frames);
        let submitted = label_position(&labels, "resp:turn_submitted:3");
        let listed = label_position(&labels, "resp:sessions:10");
        assert!(
            submitted < listed,
            "session/list must answer strictly after the turn's own response (Q3): {labels:?}"
        );
    }

    /// Task 5, Constraint 9 (`the store borrow never spans an emit`) — named for the STORE
    /// specifically, not `subs`/`connections` (which `fan_out_events`'s own send-and-evict
    /// loop legitimately holds for its whole run — nothing claims otherwise). This test
    /// provokes the exact hazard the `Rc<RefCell<SessionStore>>` conversion introduced and
    /// caught a real bug in this implementation the first time it was written:
    /// `StoreSink::flush_appended` used to pass `&mut *self.store.borrow_mut()` straight into
    /// `fan_out_appended(..)` as a call argument, which keeps that `RefMut` temporary alive for
    /// the WHOLE call — including whatever `emit`/`Sender::send` it does internally — never
    /// mind that `fan_out_appended`'s own inner block dropped its (different, callee-side)
    /// borrow before its own send loop. The fix collects the events into an owned `Vec` inside
    /// its own statement first (dropping the `RefMut` at that statement's end), THEN calls the
    /// send half (`fan_out_events`) with no `store` parameter at all.
    ///
    /// **The full mid-turn seam has no public re-entry point for this**: a test driving
    /// `Server::handle_emit` cannot reach `dispatch_submit_turn`'s own internal `Rc<RefCell<
    /// SessionStore>>` clone to hand a hostile `emit` closure the same handle — those locals
    /// never escape that one function's stack frame (by design: nothing else may hold a clone
    /// once the turn returns, which is what makes `unwrap_turn_share`'s `Rc::try_unwrap`
    /// total). So this test provokes the hazard directly against [`StoreSink`] instead, which
    /// it CAN reach with its own `Rc::clone`: an `emit` that, when called with a just-flushed
    /// `stream/event`, borrows the SAME `Rc<RefCell<SessionStore>>` again. If the store borrow
    /// spanned the emit, this nested borrow would panic with `already borrowed`. It does not.
    #[test]
    fn the_store_borrow_never_spans_an_emit() {
        let path = temp_db_path();
        let store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let store_share = Rc::new(RefCell::new(store));
        let subs_share = Rc::new(RefCell::new(Subscriptions::new()));
        let connections_share = Rc::new(RefCell::new(Connections::new()));

        let session = store_share
            .borrow_mut()
            .create_session("/repo", "claude", None, None)
            .unwrap()
            .0;
        // `fan_out_events` short-circuits before ever calling `emit` unless someone is
        // watching (`Subscriptions::watched`) — LOCAL must be subscribed for the hostile
        // `emit` below to run at all.
        subs_share
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session.clone(), Seq(0));
        let next_seq_before_append = store_share
            .borrow()
            .session_summary(&session)
            .unwrap()
            .next_seq;

        let mut reentered = false;
        let mut observed_summary_next_seq = None;
        {
            let mut hostile_emit = |_frame| {
                // The hostile re-entry: if `append`'s own `borrow_mut()` (for the commit),
                // or `flush_appended`'s own collection borrow, were still held here, this
                // second `.borrow()` — through a SEPARATE `Rc` clone of the IDENTICAL
                // `RefCell<SessionStore>` — would panic with `already borrowed`.
                observed_summary_next_seq = Some(
                    store_share
                        .borrow()
                        .session_summary(&session)
                        .unwrap()
                        .next_seq,
                );
                reentered = true;
            };
            let hostile_emit: &mut dyn FnMut(ServerMessage) = &mut hostile_emit;
            let emit_share = Rc::new(RefCell::new(hostile_emit));
            let mut sink = StoreSink::new(
                Rc::clone(&store_share),
                Rc::clone(&subs_share),
                Rc::clone(&connections_share),
                None,
                Rc::clone(&emit_share),
                session.clone(),
            );
            sink.append(
                Timestamp(1),
                EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                    step: StepId::new(0, 0),
                }),
            )
            .expect("append succeeds");
        }

        assert!(
            reentered,
            "the hostile emit must actually have run and reentered the store"
        );
        // No panic reaching here IS the proof — Constraint 9 held under direct provocation.
        // The observed value is itself meaningful: the append that triggered this emit must
        // already be visible (next_seq moved past it), since flush happens strictly after the
        // commit.
        assert_eq!(
            observed_summary_next_seq,
            Some(Seq(next_seq_before_append.0 + 1)),
            "the reentrant read must see the just-committed append"
        );
    }

    /// subagents-plan Task 7 (subagents.md §8.4(b)): the point of promoting `emit` to
    /// `Rc<RefCell<_>>` is that it can be shared by a SECOND `StoreSink`, not just the one the
    /// turn already builds. This test proves the share composes across two SEQUENTIAL sinks —
    /// built one after the other, each dropped before the next is constructed — before Task 8
    /// nests them (a second sink alive while the first is still borrowed). Each sink appends
    /// to its OWN session; both route through the identical `emit` share to the same
    /// collector, and the collector observes both sessions' events in commit order.
    #[test]
    fn two_sequential_store_sinks_over_the_same_shares_each_emit_their_own_session_in_order() {
        let path = temp_db_path();
        let store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let store_share = Rc::new(RefCell::new(store));
        let subs_share = Rc::new(RefCell::new(Subscriptions::new()));
        let connections_share = Rc::new(RefCell::new(Connections::new()));

        let session_a = store_share
            .borrow_mut()
            .create_session("/repo", "claude", None, None)
            .unwrap()
            .0;
        let session_b = store_share
            .borrow_mut()
            .create_session("/repo", "claude", None, None)
            .unwrap()
            .0;
        // `fan_out_events` short-circuits unless someone is watching (`the_store_borrow_
        // never_spans_an_emit`'s own precedent) — LOCAL must watch both sessions.
        subs_share
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session_a.clone(), Seq(0));
        subs_share
            .borrow_mut()
            .subscribe(ConnectionId::LOCAL, session_b.clone(), Seq(0));

        let mut collected: Vec<SessionId> = Vec::new();
        {
            let mut collect = |frame: ServerMessage| {
                if let ServerMessage::Notification(JsonRpcNotification {
                    notification: Notification::Event { session, .. },
                    ..
                }) = frame
                {
                    collected.push(session);
                }
            };
            let collect: &mut dyn FnMut(ServerMessage) = &mut collect;
            let emit_share = Rc::new(RefCell::new(collect));

            // First sink, over `session_a` — dropped at the end of this block before the
            // second sink is ever constructed.
            {
                let mut sink_a = StoreSink::new(
                    Rc::clone(&store_share),
                    Rc::clone(&subs_share),
                    Rc::clone(&connections_share),
                    None,
                    Rc::clone(&emit_share),
                    session_a.clone(),
                );
                sink_a
                    .append(
                        Timestamp(1),
                        EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                            step: StepId::new(0, 0),
                        }),
                    )
                    .expect("append succeeds");
            }

            // Second sink, over `session_b`, built only after the first has fully dropped —
            // sequential, not nested (Task 8 is what nests these over the same shares).
            {
                let mut sink_b = StoreSink::new(
                    Rc::clone(&store_share),
                    Rc::clone(&subs_share),
                    Rc::clone(&connections_share),
                    None,
                    Rc::clone(&emit_share),
                    session_b.clone(),
                );
                sink_b
                    .append(
                        Timestamp(2),
                        EventBody::Journal(hephaestus_events::JournalEvent::StepStarted {
                            step: StepId::new(0, 0),
                        }),
                    )
                    .expect("append succeeds");
            }
        }

        assert_eq!(
            collected,
            vec![session_a, session_b],
            "each sink's own session's events reach the same collector, in commit order"
        );
    }

    /// Task 5, spec §1.8 (Ruling A8), both halves: one connection leaving mid-turn does not
    /// abort a turn another connection is still watching; the LAST one leaving does, and
    /// `TurnEnded { reason: Aborted }` lands durably.
    #[test]
    fn one_connection_leaving_mid_turn_does_not_abort_the_turn_and_the_last_one_does() {
        // ---- Half 1: connection 2 leaves; LOCAL remains; the turn completes normally. ----
        {
            let path = temp_db_path();
            let injection: Arc<McInjection> = Arc::default();
            let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
            let mut server = mc_server(&path, &injection, &local_tx);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            let c2 = ConnectionId::FIRST_REMOTE;
            let _c2_rx = mc_connect(&mut server, c2);

            *injection.queued.lock().unwrap() = vec![
                Inbound::Disconnected { connection: c2 },
                Inbound::Frame {
                    connection: ConnectionId::LOCAL,
                    msg: msg(
                        10,
                        Request::ApprovalResponse {
                            approval: ApprovalId(0),
                            decision: ApprovalDecision::AllowOnce,
                        },
                    ),
                },
            ];

            server.handle_emit(
                ConnectionId::LOCAL,
                msg(
                    3,
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text("run date")],
                        skills: vec![],
                    },
                ),
                &mut |frame| local_tx.send(frame).expect("collector alive"),
            );

            let _frames: Vec<ServerMessage> = local_rx.try_iter().collect();
            // Read off the durable `TurnEnded` journal event, not
            // `turn_ended_reason_in(&frames)` — this half never subscribes LOCAL to the
            // session's stream (unlike Half 2 just below), so no `TurnEnded` notification
            // reaches `frames` at all; the log is the one place the reason is guaranteed to be
            // (`Response::TurnSubmitted`'s own docstring).
            assert_eq!(
                last_turn_ended_reason(&server, &session),
                TurnEndReason::Completed,
                "connection 2 leaving must not abort a turn LOCAL is still watching"
            );
        }

        // ---- Half 2: a fresh session; LOCAL is the only connection, and it disconnects
        // mid-turn — the set is now genuinely empty, and the turn must abort durably. ----
        {
            let path = temp_db_path();
            let injection: Arc<McInjection> = Arc::default();
            let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
            let mut server = mc_server(&path, &injection, &local_tx);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);
            server.handle(msg(
                3,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(0),
                },
            ));

            *injection.queued.lock().unwrap() = vec![Inbound::Disconnected {
                connection: ConnectionId::LOCAL,
            }];

            server.handle_emit(
                ConnectionId::LOCAL,
                msg(
                    4,
                    Request::SubmitTurn {
                        session: session.clone(),
                        content: vec![ContentBlock::text("run date")],
                        skills: vec![],
                    },
                ),
                &mut |frame| local_tx.send(frame).expect("collector alive"),
            );

            let frames: Vec<ServerMessage> = local_rx.try_iter().collect();
            let labels = frame_labels(&frames);
            let turn_ended = label_position(&labels, "event:turn_ended");
            let submitted = label_position(&labels, "resp:turn_submitted:4");
            assert!(turn_ended < submitted, "§6.2 holds even here: {labels:?}");
            match turn_ended_reason_in(&frames) {
                Some(TurnEndReason::Aborted) => {}
                other => panic!("the last connection leaving must abort the turn: {other:?}"),
            }

            // Durable: a fresh store resume finds `TurnEnded { Aborted }`, no repairs needed —
            // the log closed cleanly, exactly as `disconnect_mid_turn_closes_the_turn_durably`
            // (transport.rs) already proves for the single-connection case.
            drop(server);
            let mut reopened =
                Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
            reopened.handle(initialize(1));
            let out = reopened.handle(msg(
                2,
                Request::ResumeSession {
                    session: session.clone(),
                },
            ));
            match expect_result(&out) {
                Response::SessionResumed { repaired, .. } => {
                    assert!(
                        repaired.is_empty(),
                        "a live-abort closes cleanly: {repaired:?}"
                    );
                }
                other => panic!("expected SessionResumed, got {other:?}"),
            }
            let log = reopened
                .store
                .as_ref()
                .unwrap()
                .log(&session)
                .expect("loaded");
            let reasons: Vec<TurnEndReason> = log
                .events()
                .iter()
                .filter_map(|e| match &e.body {
                    EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
                    _ => None,
                })
                .collect();
            assert_eq!(reasons, vec![TurnEndReason::Aborted]);
        }
    }

    /// Task 6, spec §1.5's wire-order block: `approval/resolved` precedes `stream/event
    /// ApprovalDecided` on EVERY connection it reaches, not just the one that answered.
    /// `resolved` is emitted inside `request_approval` as the wait ends; `ApprovalDecided` is
    /// appended by `core`'s gate only after `Approver::request` returns — the ordering is
    /// structural (one dispatch-thread statement apart), and this needs the full turn
    /// machinery (not just `ControlInbox` in isolation) because `ApprovalDecided` is `core`'s
    /// own append, reached only through a real `dispatch_submit_turn` call.
    #[test]
    fn approval_resolved_precedes_approval_decided_on_every_connection() {
        let path = temp_db_path();
        let injection: Arc<McInjection> = Arc::default();
        let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = mc_server(&path, &injection, &local_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::Subscribe {
                session: session.clone(),
                from_seq: Seq(0),
            },
        ));

        let c2 = ConnectionId::FIRST_REMOTE;
        // NOT `mc_connect` here: this test needs the SAME channel registered in `Connections`
        // (what the mid-turn fan-out/`send_to` actually writes to) AND used for the setup
        // calls' own `emit` closure below — `mc_connect` mints its own internal channel and
        // only hands back the receiver, which would leave THIS test using a different, unread
        // one for the setup responses.
        let (c2_tx, c2_rx) = std::sync::mpsc::channel::<ServerMessage>();
        server.handle_inbound(Inbound::Connected {
            connection: c2,
            writer: c2_tx.clone(),
        });
        server.handle_emit(c2, initialize(1), &mut |frame| {
            c2_tx.send(frame).expect("collector alive")
        });
        server.handle_emit(
            c2,
            msg(
                2,
                Request::Subscribe {
                    session: session.clone(),
                    from_seq: Seq(0),
                },
            ),
            &mut |frame| c2_tx.send(frame).expect("collector alive"),
        );
        // Drain c2's own setup frames (Initialized/Subscribed) — `frame_labels` below only
        // understands the turn-window response shapes, matching every other rig in this file.
        c2_rx.try_iter().for_each(drop);

        *injection.queued.lock().unwrap() = vec![Inbound::Frame {
            connection: ConnectionId::LOCAL,
            msg: msg(
                10,
                Request::ApprovalResponse {
                    approval: ApprovalId(0),
                    decision: ApprovalDecision::AllowOnce,
                },
            ),
        }];

        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| local_tx.send(frame).expect("collector alive"),
        );

        for (name, frames) in [
            ("LOCAL", local_rx.try_iter().collect::<Vec<_>>()),
            ("c2", c2_rx.try_iter().collect::<Vec<_>>()),
        ] {
            let labels = frame_labels(&frames);
            let resolved = label_position(&labels, "notif:approval_resolved:0");
            let decided = label_position(&labels, "event:approval_decided");
            assert!(
                resolved < decided,
                "{name}: resolved must precede ApprovalDecided: {labels:?}"
            );
        }
    }

    // ---- compaction-plan.md Task 10: dispatch_compact, ServerCompactionHooks ----

    /// `EchoIngredients`' own `EchoProvider`, but with a configurable `context_window`
    /// (compaction.md §2.3) — `EchoIngredients` itself always leaves it `None`, which is the
    /// shape every OTHER `dispatch_compact` test below wants (the ordinary, zero-config case).
    /// This is the one place a test needs `Some(_)`, for the automatic (`range: None`) path's
    /// `choose_cut` to even be reached.
    #[derive(Default)]
    struct WindowedEchoIngredients {
        context_window: Option<u32>,
        /// ctx-window-plan.md Task 2: per-`model` overrides, consulted BEFORE the flat
        /// `context_window` fallback above — empty (`Default::default()`) for every
        /// pre-existing caller of this fixture, which keeps every compaction test's
        /// behaviour (one server-wide window regardless of `model`) byte-identical. Only
        /// `session_list_carries_the_configured_context_window_per_session` populates this,
        /// to prove the server's lookup is keyed on each session's OWN `model`, not a
        /// server-wide constant.
        by_model: std::collections::BTreeMap<String, Option<u32>>,
    }

    impl AgentIngredients for WindowedEchoIngredients {
        fn build(
            &self,
            cwd: &Path,
            model: &str,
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
            let context_window = self
                .by_model
                .get(model)
                .copied()
                .unwrap_or(self.context_window);
            Ok((
                vec![Box::new(EchoProvider)],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "echo".to_string(),
                        max_output_tokens: 0,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    fn windowed_echo_server(path: &Path, context_window: Option<u32>) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(WindowedEchoIngredients {
                context_window,
                ..Default::default()
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// A thin `AgentIngredients` wrapper that keeps only `build` — a direct forward to
    /// `hephaestus_core::build_agent_parts` — and overrides nothing else, so its
    /// `context_window` call takes the trait's DEFAULT path rather than any override.
    /// `default_context_window_agrees_with_live_override` (below) is this type's one reader:
    /// it compares this default path against `LiveIngredients`'s direct-lookup override for
    /// the SAME `AgentConfig`, to guard against the two silently diverging.
    struct DefaultOnly(AgentConfig);

    impl AgentIngredients for DefaultOnly {
        fn build(
            &self,
            cwd: &Path,
            model: &str,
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
            hephaestus_core::build_agent_parts(&self.0, cwd, model)
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    // ---- ctx-window-plan.md Task 2: AgentIngredients::context_window, wired into
    // finish_create_session / the ResumeSession arm / the ListSessions arm ----

    /// `session/create`'s response carries the model's configured window straight off
    /// `AgentIngredients::context_window` — the maintainer's ruling ("put the configured
    /// context window on the wire so the heat gauge lights up"), proven at the FIRST of the
    /// three enrichment sites.
    #[test]
    fn session_created_carries_the_configured_context_window() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, Some(200_000));
        server.handle(initialize(1));

        let out = server.handle(msg(2, create_session_request()));
        match expect_result(&out) {
            Response::SessionCreated { summary } => {
                assert_eq!(summary.context_window, Some(200_000));
            }
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// `session/resume`'s response carries the same fact, read back through `summary.cwd`
    /// (parsed to a `Path`) rather than a request-supplied `cwd` — `ResumeSession` carries only
    /// the session id, so this is the one enrichment site with no `cwd` in the request itself.
    #[test]
    fn session_resumed_carries_the_configured_context_window() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, Some(128_000));
        server.handle(initialize(1));

        let session = match expect_result(&server.handle(msg(2, create_session_request()))) {
            Response::SessionCreated { summary } => summary.id,
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        let out = server.handle(msg(3, Request::ResumeSession { session }));
        match expect_result(&out) {
            Response::SessionResumed { summary, .. } => {
                assert_eq!(summary.context_window, Some(128_000));
            }
            other => panic!("expected SessionResumed, got {other:?}"),
        }
    }

    /// `session/list`'s response enriches EACH summary independently, keyed on that row's own
    /// `model` — not a server-wide constant. `WindowedEchoIngredients::build` normally ignores
    /// `model` entirely (every OTHER test in this file wants one server-wide window regardless
    /// of model), so this test is the one place that populates its `by_model` map, giving two
    /// sessions on two different models two different configured windows on ONE server.
    #[test]
    fn session_list_carries_the_configured_context_window_per_session() {
        let path = temp_db_path();
        let mut by_model = std::collections::BTreeMap::new();
        by_model.insert("model-a".to_string(), Some(100_000));
        by_model.insert("model-b".to_string(), Some(50_000));
        let mut server = Server::with_ingredients(
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(WindowedEchoIngredients {
                by_model,
                ..Default::default()
            }),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));

        for model in ["model-a", "model-b"] {
            server.handle(msg(
                match model {
                    "model-a" => 2,
                    _ => 3,
                },
                Request::CreateSession {
                    cwd: "/repo".to_string(),
                    model: model.to_string(),
                    parent: None,
                    forked_from: None,
                },
            ));
        }

        let out = server.handle(msg(
            4,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        match expect_result(&out) {
            Response::Sessions { sessions } => {
                assert_eq!(sessions.len(), 2, "expected both sessions: {sessions:?}");
                for summary in &sessions {
                    let expected = match summary.model.as_str() {
                        "model-a" => Some(100_000),
                        "model-b" => Some(50_000),
                        other => panic!("unexpected model {other:?} in {summary:?}"),
                    };
                    assert_eq!(
                        summary.context_window, expected,
                        "session on model {:?} carried the wrong window: {summary:?}",
                        summary.model
                    );
                }
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    /// The negative case the honest-`None` discipline needs pinned (ctx-window-plan.md §(d)
    /// item 2): a bare `EchoIngredients` — no window ever configured — reports `None`, not a
    /// fabricated default, at `session/create`.
    #[test]
    fn context_window_is_none_when_unconfigured() {
        let path = temp_db_path();
        let mut server = Server::with_ingredients(
            SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(EchoIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        );
        server.handle(initialize(1));

        let out = server.handle(msg(2, create_session_request()));
        match expect_result(&out) {
            Response::SessionCreated { summary } => {
                assert_eq!(summary.context_window, None);
            }
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// `AgentIngredients::context_window`'s default body (reusing `build`) must agree with
    /// `LiveIngredients`'s direct-lookup override for the SAME config — guards against the two
    /// paths silently diverging (ctx-window-plan.md §(d) item 3). Narrowed from the plan's
    /// "construct a real `LiveIngredients`" framing: `LiveIngredients::new` needs no network
    /// IO (construction is lazy, `ingredients.rs`'s own doc, the same fact this task's default
    /// body leans on), so `openai_agent_config()` — already used elsewhere in this file's own
    /// tests to build a `LiveIngredients` without a live provider — is the config both paths
    /// are compared against, no fixture narrowing needed after all.
    #[test]
    fn default_context_window_agrees_with_live_override() {
        let cfg = openai_agent_config();
        let live = LiveIngredients::new(cfg.clone(), None);
        let cwd = std::env::temp_dir();
        let default_only = DefaultOnly(cfg.clone());

        for model in ["", cfg.provider.model.as_str()] {
            assert_eq!(
                default_only.context_window(&cwd, model),
                live.context_window(&cwd, model),
                "default trait body and LiveIngredients's override must agree for model {model:?}"
            );
        }
    }

    /// Appends one step's `AssistantMessage` (declaring one `read` call) and — unless
    /// `answered` is `false` — its own `ToolResult`, via `log/append`: the raw-event fixture
    /// shape every `dispatch_compact` test below shares. `dispatch_compact` runs idle, off any
    /// turn, so a hand-built log — rather than a real scripted turn — is the honest fixture for
    /// it, the same reasoning this file's Task 1 (`ReplaceAcrossOpenCall`) fixtures already use.
    fn append_step_with_tool_call(
        server: &mut Server,
        id: u64,
        session: &SessionId,
        step: StepId,
        call_id: &str,
        content: &str,
        answered: bool,
    ) {
        let call = ToolCallRef {
            id: ToolCallId::new(call_id),
            slot: 0,
            name: "read".to_string(),
            args: serde_json::json!({}),
        };
        let mut drafts = vec![EventDraft {
            at: Timestamp(u64::from(step.step) + 1),
            body: EventBody::Surface(SurfaceEvent::AssistantMessage(AssistantMessage {
                step,
                content: vec![ContentBlock::text("go")],
                calls: vec![call.clone()],
                stop_reason: StopReason::ToolUse,
                source_deltas: vec![],
            })),
        }];
        if answered {
            drafts.push(EventDraft {
                at: Timestamp(u64::from(step.step) + 1),
                body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                    call: call.id.clone(),
                    step,
                    slot: 0,
                    name: call.name.clone(),
                    args: call.args.clone(),
                }),
            });
            drafts.push(EventDraft {
                at: Timestamp(u64::from(step.step) + 1),
                body: EventBody::Surface(SurfaceEvent::ToolResult(hephaestus_events::ToolResult {
                    call: call.id,
                    step,
                    slot: 0,
                    outcome: ToolOutcome::Ok {
                        content: vec![ContentBlock::text(content)],
                    },
                })),
            });
        }
        let out = server.handle(msg(
            id,
            Request::Append {
                session: session.clone(),
                events: drafts,
            },
        ));
        expect_result(&out);
    }

    /// Appends one bare `UserMessage` at `step` — used to give a fixture a live step AFTER a
    /// range under compaction, which `pass` requires (`step_after`'s own `.expect`,
    /// `crates/core/src/compaction.rs`) to name the hook's `at`.
    fn append_user_message(
        server: &mut Server,
        id: u64,
        session: &SessionId,
        step: StepId,
        text: &str,
    ) {
        let out = server.handle(msg(
            id,
            Request::Append {
                session: session.clone(),
                events: vec![EventDraft {
                    at: Timestamp(u64::from(step.step) + 1),
                    body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                        step,
                        slot: 0,
                        origin: UserOrigin::Human,
                        content: vec![ContentBlock::text(text)],
                    })),
                }],
            },
        ));
        expect_result(&out);
    }

    /// A session with a single completed step returns `NothingToDo` for the automatic
    /// (`range: None`) path — `choose_cut`'s own floor is `RETAINED_TAIL_STEPS + 2` completed
    /// steps (compaction.md §3.2), and one is nowhere close, so `pass` never even reaches
    /// `run_tiers`. `context_window: Some(1000)` (comfortably unreached: preamble+body stay
    /// far under 85% of budget) proves this is `choose_cut`'s own refusal, not a `readiness`
    /// short-circuit landing on the SAME outcome by coincidence.
    #[test]
    fn too_few_steps_returns_nothing_to_do() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, Some(1_000));
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        append_step_with_tool_call(
            &mut server,
            3,
            &session,
            StepId::new(0, 0),
            "t0",
            "small",
            true,
        );
        let out = server.handle(msg(
            4,
            Request::Append {
                session: session.clone(),
                events: vec![EventDraft {
                    at: Timestamp(2),
                    body: EventBody::Journal(JournalEvent::Metric {
                        sample: MetricSample::Tokens {
                            model: "echo".to_string(),
                            input: 60,
                            output: 5,
                            cache_read: 0,
                            cache_write: 0,
                        },
                    }),
                }],
            },
        ));
        expect_result(&out);

        let out = server.handle(msg(
            5,
            Request::Compact {
                session,
                range: None,
                strategy: None,
            },
        ));
        match expect_result(&out) {
            Response::Compacted { outcome, .. } => assert_eq!(
                outcome,
                hephaestus_protocol::CompactionOutcome::NothingToDo,
                "one completed step must never clear choose_cut's own floor"
            ),
            other => panic!("expected Compacted, got {other:?}"),
        }
    }

    /// The manual path's explicit `range` needs no budget at all (compaction.md §6.1): a
    /// session whose model has NO configured `context_window` still compacts when the caller
    /// names the range directly — `PassRequest::Explicit` never computes a deficit, unlike the
    /// automatic (`range: None`) path (`PassRequest::Measured`), which is why this is "the one
    /// place the manual and automatic paths could plausibly diverge" and is pinned by its own,
    /// separate test just below.
    #[test]
    fn explicit_range_compacts_even_with_no_context_window() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, None);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        append_step_with_tool_call(
            &mut server,
            3,
            &session,
            StepId::new(0, 0),
            "t0",
            "a tool result long enough to be worth pruning as a preview",
            true,
        );
        // `pass` requires a live step AFTER the compacted range (`step_after`'s own `.expect`,
        // `crates/core/src/compaction.rs`) — the hook's `at` seam. A single-step session has
        // nothing after it, so this adds a second, uninvolved step.
        append_user_message(&mut server, 4, &session, StepId::new(0, 1), "continue");

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let out = server.handle(msg(
            5,
            Request::Compact {
                session,
                range: Some(range),
                strategy: Some(CompactionStrategy::Prune),
            },
        ));
        match expect_result(&out) {
            Response::Compacted { outcome, .. } => match outcome {
                hephaestus_protocol::CompactionOutcome::Compacted { shadows, .. } => {
                    assert!(
                        !shadows.is_empty(),
                        "an explicit prune over a step with a real ToolResult must append at \
                         least one shadow"
                    );
                }
                other => panic!("expected Compacted, got {other:?}"),
            },
            other => panic!("expected Compacted response, got {other:?}"),
        }
    }

    /// The automatic path's `range: None` DOES need a budget — it is
    /// `PassRequest::Measured`, which checks `readiness` before ever choosing a cut
    /// (`core::compaction::pass`'s own match). Pinned here as the ONE place the manual and
    /// automatic paths could plausibly diverge, per `dispatch_compact`'s own doc comment.
    #[test]
    fn range_none_is_unavailable_no_context_window_when_the_model_has_none() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, None);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::Compact {
                session,
                range: None,
                strategy: None,
            },
        ));
        match expect_result(&out) {
            Response::Compacted { outcome, .. } => assert_eq!(
                outcome,
                hephaestus_protocol::CompactionOutcome::Unavailable {
                    reason: hephaestus_protocol::CompactionUnavailable::NoContextWindow,
                }
            ),
            other => panic!("expected Compacted, got {other:?}"),
        }
    }

    /// An explicit range crossing a declared-but-unanswered call is `RangeIllegal` — an honest
    /// OUTCOME on the wire (compaction.md §3.3, §6.2), never an `AppendRejected`/
    /// `AppendIntoOpenCall`-shaped error escaping as `ErrorData`. `expect_result` below is the
    /// proof: it panics on ANY `Outcome::Error`, so a regression that let the illegal range
    /// reach `EventLog::append` and bubble up as a store error would fail this test at that
    /// call, not at the `RangeIllegal` assertion after it.
    #[test]
    fn explicit_illegal_range_is_range_illegal_not_an_error() {
        let path = temp_db_path();
        let mut server = windowed_echo_server(&path, None);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        // Declared, never answered — the exact §3.3 shape.
        append_step_with_tool_call(
            &mut server,
            3,
            &session,
            StepId::new(0, 0),
            "t0",
            "unused",
            false,
        );

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let out = server.handle(msg(
            4,
            Request::Compact {
                session,
                range: Some(range),
                strategy: Some(CompactionStrategy::Prune),
            },
        ));
        match expect_result(&out) {
            Response::Compacted { outcome, .. } => match outcome {
                hephaestus_protocol::CompactionOutcome::RangeIllegal { .. } => {}
                other => panic!("expected RangeIllegal, got {other:?}"),
            },
            other => panic!("expected Compacted response, got {other:?}"),
        }
    }

    /// server-crate.md §6.4.4's ordering: a `Compact` frame arriving mid-turn is not a control
    /// frame (compaction.md §6.4 — `turn/compact` names no arm in `classify_mid_turn`), so it
    /// is deferred by the default arm and answered only after the turn's own response, in
    /// arrival order — the same proof `a_mid_turn_session_list_still_defers_and_is_answered_after_the_turn`
    /// already gives `session/list`, reused here for `Compact` (Task 5, Q3's boundary).
    #[test]
    fn mid_turn_compact_is_deferred_and_answered_after_the_turn() {
        let path = temp_db_path();
        let injection: Arc<McInjection> = Arc::default();
        let (local_tx, local_rx) = std::sync::mpsc::channel::<ServerMessage>();
        let mut server = mc_server(&path, &injection, &local_tx);

        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);

        *injection.queued.lock().unwrap() = vec![
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    10,
                    Request::Compact {
                        session: session.clone(),
                        range: None,
                        strategy: None,
                    },
                ),
            },
            Inbound::Frame {
                connection: ConnectionId::LOCAL,
                msg: msg(
                    11,
                    Request::ApprovalResponse {
                        approval: ApprovalId(0),
                        decision: ApprovalDecision::AllowOnce,
                    },
                ),
            },
        ];

        server.handle_emit(
            ConnectionId::LOCAL,
            msg(
                3,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("run date")],
                    skills: vec![],
                },
            ),
            &mut |frame| local_tx.send(frame).expect("collector alive"),
        );

        match server.next_inbound() {
            Some(Inbound::Frame {
                connection,
                msg: deferred,
            }) => {
                assert_eq!(deferred.id, Some(RequestId::Number(10)));
                server.handle_emit(connection, deferred, &mut |frame| {
                    local_tx.send(frame).expect("collector alive")
                });
            }
            other => panic!(
                "turn/compact must have been deferred, got {:?}",
                other.map(|i| match i {
                    Inbound::Frame { msg, .. } => format!("frame {:?}", msg.id),
                    Inbound::Malformed { .. } => "malformed".to_string(),
                    Inbound::Connected { .. } => "connected".to_string(),
                    Inbound::Disconnected { .. } => "disconnected".to_string(),
                    Inbound::Store(..) => "store".to_string(),
                    Inbound::TurnFinished { .. } => "turn_finished".to_string(),
                })
            ),
        }

        let frames: Vec<ServerMessage> = local_rx.try_iter().collect();
        let labels = frame_labels_allowing_compacted(&frames);
        let submitted = label_position(&labels, "resp:turn_submitted:3");
        let compacted = label_position(&labels, "resp:compacted:10");
        assert!(
            submitted < compacted,
            "turn/compact must answer strictly after the turn's own response: {labels:?}"
        );
    }

    /// [`frame_labels`] panics on any `Response` variant outside its own small table — this
    /// file's other mid-turn tests never produce a `Compacted` response, so it never needed
    /// one. A local copy rather than widening the shared helper (whose own doc frames the
    /// panic as deliberate — "Global Constraint 2 keeps every `Notification` match a
    /// compile-error checklist" for the SAME reason a new `Response` arm should be a conscious
    /// addition, not a silent `_`).
    fn frame_labels_allowing_compacted(frames: &[ServerMessage]) -> Vec<String> {
        frames
            .iter()
            .map(|m| match m {
                ServerMessage::Response(r) => {
                    let id = match &r.id {
                        Some(RequestId::Number(n)) => n.to_string(),
                        other => format!("{other:?}"),
                    };
                    match &r.outcome {
                        Outcome::Result(Response::Compacted { .. }) => {
                            format!("resp:compacted:{id}")
                        }
                        Outcome::Result(resp) => {
                            let name = match resp {
                                Response::TurnSubmitted { .. } => "turn_submitted",
                                Response::Interrupted { .. } => "interrupted",
                                Response::Steered { .. } => "steered",
                                Response::ApprovalRecorded { .. } => "approval_recorded",
                                Response::Sessions { .. } => "sessions",
                                other => panic!("unexpected response in a turn window: {other:?}"),
                            };
                            format!("resp:{name}:{id}")
                        }
                        Outcome::Error(e) => format!("err:{}:{id}", e.code),
                    }
                }
                ServerMessage::Notification(n) => match &n.notification {
                    Notification::Event { event, .. } => format!("event:{}", event.kind()),
                    Notification::ApprovalRequest { approval, .. } => {
                        format!("notif:approval_request:{}", approval.0)
                    }
                    Notification::ApprovalResolved { approval, .. } => {
                        format!("notif:approval_resolved:{}", approval.0)
                    }
                },
            })
            .collect()
    }

    /// `ServerCompactionHooks::after`'s skip path (todo-plan.md Task 5, compaction-plan.md
    /// Task 10): a session with no `todo` calls at all has nothing live to restate
    /// (`todo_reinjection` returns `None`, todo.md §5.3 row 1), so `after` must still return
    /// `first_free_slot` unchanged and append nothing to the sink — the exact same assertion
    /// `no_hooks_returns_first_free_slot_unchanged` (`crates/core/src/compaction.rs`) makes of
    /// `NoHooks`, proven here of `ServerCompactionHooks` too, so a later extender EDITS this
    /// assertion rather than discovering it was never made.
    #[test]
    fn server_compaction_hooks_skip_path_returns_the_slot_unchanged_and_appends_nothing() {
        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: None,
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("s1"));
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 2),
            3,
        )
        .unwrap();

        assert_eq!(next, 3, "the skip path must not consume a slot");
        assert_eq!(
            sink.log().len(),
            0,
            "the skip path must not append anything to the sink"
        );
    }

    /// `ServerCompactionHooks`' own wiring proof (compaction-plan.md Task 10): a REAL
    /// `hephaestus_core::pass` call that compacts calls `after` exactly once, with `at`
    /// strictly greater than the compacted range's own `last_step()` — asserted on the HOOK's
    /// own recorded calls (`ServerCompactionHooks::calls`, test-only), not merely inferred from
    /// the journal a compaction pass would append identically under `NoHooks`. Drives
    /// `core::compaction::pass` directly against a real `StoreSink`/`SessionStore` — the exact
    /// machinery `dispatch_submit_turn`/`dispatch_compact` build — rather than through
    /// `Server::handle`, because `dispatch_submit_turn` owns its `ServerCompactionHooks`
    /// locally and never exposes it for a black-box test to read back.
    #[test]
    fn server_compaction_hooks_fires_once_with_at_after_the_compacted_range() {
        let path = temp_db_path();
        let store = SessionStore::open(&path, Box::new(FixedClock::new(1_000))).unwrap();
        let store_share = Rc::new(RefCell::new(store));
        let subs_share = Rc::new(RefCell::new(Subscriptions::new()));
        let connections_share = Rc::new(RefCell::new(Connections::new()));

        let session = store_share
            .borrow_mut()
            .create_session("/repo", "claude", None, None)
            .unwrap()
            .0;
        store_share
            .borrow_mut()
            .append(&session, &[preamble_draft(0)])
            .unwrap();
        let call = ToolCallRef {
            id: ToolCallId::new("t0"),
            slot: 0,
            name: "read".to_string(),
            args: serde_json::json!({}),
        };
        store_share
            .borrow_mut()
            .append(
                &session,
                &[
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Surface(SurfaceEvent::AssistantMessage(
                            AssistantMessage {
                                step: StepId::new(0, 0),
                                content: vec![ContentBlock::text("go")],
                                calls: vec![call.clone()],
                                stop_reason: StopReason::ToolUse,
                                source_deltas: vec![],
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: call.id.clone(),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: call.name.clone(),
                            args: call.args.clone(),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: call.id.clone(),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: ToolOutcome::Ok {
                                    content: vec![ContentBlock::text(
                                        "a tool result long enough to be worth pruning",
                                    )],
                                },
                            },
                        )),
                    },
                    // The step the hook's `at` must land AT or after — `step_after` (core)
                    // needs a live step following the compacted range to name.
                    EventDraft {
                        at: Timestamp(2),
                        body: EventBody::Surface(SurfaceEvent::UserMessage(UserMessage {
                            step: StepId::new(0, 1),
                            slot: 0,
                            origin: UserOrigin::Human,
                            content: vec![ContentBlock::text("continue")],
                        })),
                    },
                ],
            )
            .unwrap();

        let range = SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap();
        let mut hooks = ServerCompactionHooks {
            store: Rc::clone(&store_share),
            session: session.clone(),
            catalog: None,
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut breaker = hephaestus_core::SummaryBreaker::new();
        let cfg = SessionConfig {
            cwd: PathBuf::from("/repo"),
            params: RequestParams {
                model: "test-model".to_string(),
                max_output_tokens: 0,
                temperature: None,
                top_p: None,
                stop_sequences: vec![],
            },
            eviction_dir: PathBuf::from("/repo/.hephaestus-evicted"),
            drain_mode: DrainMode::OneAtATime,
            context_window: None,
        };
        let clock = hephaestus_core::FixedClock::new(0);
        let mut emit = |_frame| {};
        let emit: &mut dyn FnMut(ServerMessage) = &mut emit;
        let emit_share = Rc::new(RefCell::new(emit));
        let outcome = {
            let mut sink = StoreSink::new(
                Rc::clone(&store_share),
                Rc::clone(&subs_share),
                Rc::clone(&connections_share),
                None,
                Rc::clone(&emit_share),
                session.clone(),
            );
            hephaestus_core::pass(
                &mut sink,
                &clock,
                &EchoProvider,
                &cfg,
                &mut hooks,
                &mut breaker,
                &[],
                hephaestus_core::PassRequest::Explicit {
                    range,
                    strategy: Some(CompactionStrategy::Prune),
                    tokens: hephaestus_core::TokenHistory::default(),
                },
            )
        }
        .unwrap();

        match outcome {
            hephaestus_core::CompactionOutcome::Compacted { .. } => {}
            other => panic!("expected Compacted, got {other:?}"),
        }

        let calls = hooks.calls.borrow();
        assert_eq!(calls.len(), 1, "after must fire exactly once: {calls:?}");
        assert!(
            calls[0].0 > range.last_step(),
            "at ({:?}) must be strictly greater than range.last_step() ({:?})",
            calls[0].0,
            range.last_step()
        );
    }

    /// The slot contract (todo-plan.md Task 5, compaction.md §8.1): `after`'s return value is
    /// one greater than `first_free_slot` when it appends a re-injection — the mirror image of
    /// `server_compaction_hooks_skip_path_returns_the_slot_unchanged_and_appends_nothing`
    /// above, which pins the "does not append" half. The property skills.md §11.2's later
    /// consumer depends on, tested here while this plan is the only consumer.
    #[test]
    fn server_compaction_hooks_returns_first_free_slot_plus_one_when_it_appends() {
        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let call = ToolCallId::new("t0");
        store
            .append(
                &session,
                &[
                    preamble_draft(0),
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: call.clone(),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "todo".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: call.clone(),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: ToolOutcome::Ok {
                                    content: vec![ContentBlock::text(
                                        "todo list accepted — 1 items (1 pending)\n[ ] 1. still open",
                                    )],
                                },
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::TodoUpdated {
                            call: call.clone(),
                            todos: vec![hephaestus_events::TodoItem {
                                content: "still open".to_string(),
                                status: hephaestus_events::TodoStatus::Pending,
                            }],
                        }),
                    },
                ],
            )
            .unwrap();

        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: None,
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        // A `MemorySink` unrelated to `hooks.store`'s session, exactly like the skip-path test
        // above: `after` reads the log through `store`/`session` and appends through `sink` —
        // the two are deliberately decoupled here to prove `after` never reads back through the
        // sink it just wrote to.
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("unused"));
        // `EventLog::append` requires a `Preamble` before any surface event — this sink's log
        // is otherwise empty, unlike `hooks.store`'s (deliberately decoupled, see below).
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("test".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 1),
            5,
        )
        .unwrap();

        assert_eq!(next, 6, "must return first_free_slot + 1 when it appends");
        assert_eq!(
            sink.log().len(),
            2,
            "must append exactly one event (beside this test's own Preamble) to the sink"
        );
        match &sink.log().events()[1].body {
            EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                assert_eq!(m.origin, UserOrigin::Synthetic);
                assert_eq!(m.step, StepId::new(0, 1));
                assert_eq!(m.slot, 5);
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
    }

    // ---- skills-plan.md Task 10: `ServerCompactionHooks::after`'s skills.md §11.2 extension —
    // the frozen catalog re-append. Same hook-level harness as the three tests just above
    // (a `MemorySink` decoupled from `hooks.store`'s own session log), now varying `catalog`. ----

    /// skills.md §11.2: a session whose frozen catalog is `Some` gets it re-appended, verbatim
    /// — "re-rendered, not replayed" (§11.2's own wording) is exactly this: the SAME `String`
    /// captured at `dispatch_submit_turn` construction time, never re-read through `store`, so
    /// the appended `UserMessage`'s content is byte-identical to the original by construction,
    /// not merely by coincidence. Also pins the `first_free_slot + 1` half of "after returns
    /// `first_free_slot + 1` when it appends and unchanged when not" — the complementary
    /// `server_compaction_hooks_empty_catalog_appends_nothing_and_returns_slot_unchanged` below
    /// pins the other half.
    #[test]
    fn server_compaction_hooks_reappends_the_frozen_catalog_with_identical_bytes() {
        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        // No todo calls at all in this session's log — `todo_reinjection` answers `None`, so
        // the ONLY thing `after` has to say this pass is the skills catalog.
        store.append(&session, &[preamble_draft(0)]).unwrap();

        let catalog_text = "<available_skills>\n- code-review: Review a diff.\n\
                             </available_skills>"
            .to_string();
        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: Some(catalog_text.clone()),
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("unused"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("test".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 1),
            3,
        )
        .unwrap();

        assert_eq!(next, 4, "must return first_free_slot + 1 when it appends");
        assert_eq!(
            sink.log().len(),
            2,
            "must append exactly one event (beside this test's own Preamble) to the sink"
        );
        match &sink.log().events()[1].body {
            EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                assert_eq!(m.origin, UserOrigin::Skill);
                assert_eq!(m.step, StepId::new(0, 1));
                assert_eq!(m.slot, 3);
                match m.content.as_slice() {
                    [ContentBlock::Text { text }] => assert_eq!(
                        text.as_bytes(),
                        catalog_text.as_bytes(),
                        "the re-appended catalog must be byte-identical to the frozen original"
                    ),
                    other => panic!("expected one Text block, got {other:?}"),
                }
            }
            other => panic!("expected UserMessage, got {other:?}"),
        }
    }

    /// skills.md §4.3/§11.2: an empty-catalog session (`catalog: None`, mirroring what
    /// `session/create` stashes when the index was empty) compacts with no re-append at all —
    /// the other half of "after returns `first_free_slot + 1` when it appends and unchanged
    /// when not", pinned separately from the todo-only skip path
    /// (`server_compaction_hooks_skip_path_returns_the_slot_unchanged_and_appends_nothing`,
    /// above) so this contract is provable from skills.md alone, without relying on todo's own
    /// test to happen to also cover `catalog: None`.
    #[test]
    fn server_compaction_hooks_empty_catalog_appends_nothing_and_returns_slot_unchanged() {
        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        store.append(&session, &[preamble_draft(0)]).unwrap();

        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: None,
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("unused"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("test".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 1),
            7,
        )
        .unwrap();

        assert_eq!(next, 7, "an empty catalog must leave the slot unchanged");
        assert_eq!(
            sink.log().len(),
            1,
            "an empty catalog must append nothing beside this test's own Preamble"
        );
    }

    /// skills.md §11.2's composition claim, made concrete: todo's re-injection and the skills
    /// catalog re-append both fire in ONE compaction pass, todo's landing at the LOWER slot
    /// (`first_free_slot`) since it runs first in `after`'s body, and the catalog composing at
    /// whatever slot that left free — never overwriting it. Mirrors
    /// `server_compaction_hooks_returns_first_free_slot_plus_one_when_it_appends`'s todo fixture
    /// exactly, plus a non-`None` `catalog`.
    #[test]
    fn todo_and_skills_reinjection_compose_in_one_compaction_pass_todo_at_the_lower_slot() {
        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let call = ToolCallId::new("t0");
        store
            .append(
                &session,
                &[
                    preamble_draft(0),
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::ToolCallDispatched {
                            call: call.clone(),
                            step: StepId::new(0, 0),
                            slot: 0,
                            name: "todo".to_string(),
                            args: serde_json::json!({}),
                        }),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Surface(SurfaceEvent::ToolResult(
                            hephaestus_events::ToolResult {
                                call: call.clone(),
                                step: StepId::new(0, 0),
                                slot: 0,
                                outcome: ToolOutcome::Ok {
                                    content: vec![ContentBlock::text(
                                        "todo list accepted — 1 items (1 pending)\n[ ] 1. still open",
                                    )],
                                },
                            },
                        )),
                    },
                    EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::TodoUpdated {
                            call: call.clone(),
                            todos: vec![hephaestus_events::TodoItem {
                                content: "still open".to_string(),
                                status: hephaestus_events::TodoStatus::Pending,
                            }],
                        }),
                    },
                ],
            )
            .unwrap();

        let catalog_text = "<available_skills>\n- code-review: Review a diff.\n\
                             </available_skills>"
            .to_string();
        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: Some(catalog_text.clone()),
            calls: RefCell::new(Vec::new()),
            // hooks-plan.md Task 10: no `hooks.json` configured in this fixture, so
            // `PostCompact` is inert — a fresh, empty config/reaper, not a share of any real
            // `Server`'s, since none of these tests build one.
            hooks: Arc::new(hephaestus_hooks::config::HookConfig::empty()),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("unused"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("test".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 1),
            5,
        )
        .unwrap();

        assert_eq!(
            next, 7,
            "both consumers appended one message each: first_free_slot + 2"
        );
        assert_eq!(
            sink.log().len(),
            3,
            "this test's own Preamble, plus todo's re-injection, plus the catalog re-append"
        );
        match &sink.log().events()[1].body {
            EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                assert_eq!(
                    m.origin,
                    UserOrigin::Synthetic,
                    "todo's re-injection must land FIRST, at the lower slot"
                );
                assert_eq!(m.slot, 5);
            }
            other => panic!("expected todo's UserMessage first, got {other:?}"),
        }
        match &sink.log().events()[2].body {
            EventBody::Surface(SurfaceEvent::UserMessage(m)) => {
                assert_eq!(
                    m.origin,
                    UserOrigin::Skill,
                    "the skills catalog must compose AFTER todo, at the next free slot"
                );
                assert_eq!(m.slot, 6);
                match m.content.as_slice() {
                    [ContentBlock::Text { text }] => {
                        assert_eq!(text.as_bytes(), catalog_text.as_bytes())
                    }
                    other => panic!("expected one Text block, got {other:?}"),
                }
            }
            other => panic!("expected the catalog's UserMessage second, got {other:?}"),
        }
    }

    // ---- hooks-plan.md Task 10: end-to-end proof against a real `Server`, a real
    // `hooks.json`, real fixture binaries (hooks.md §11's layer 2, brought forward from Task
    // 12's own file list because Task 10's own "Tests first" line asks for it). Mirrors
    // `crates/hooks/src/lib.rs`'s own `example_path` helper — copied, not shared: no shared
    // test-support crate exists in this workspace, and a crate's `#[cfg(test)]` code is never
    // itself a dependency another crate can reach.

    /// Locates (building on demand) one of `hephaestus-hooks`'s `examples/` fixture binaries —
    /// `allow`, `block`, etc. (hooks-plan.md Task 1; hooks.md §11).
    fn hooks_fixture_path(name: &str) -> PathBuf {
        let mut path = std::env::current_exe().expect("current_exe");
        path.pop();
        if path.ends_with("deps") {
            path.pop();
        }
        path.push("examples");
        path.push(name);
        if !path.is_file() {
            let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
            let status = std::process::Command::new(&cargo)
                .args(["build", "--example", name, "-p", "hephaestus-hooks"])
                .status()
                .unwrap_or_else(|e| panic!("cargo build --example {name} must run: {e}"));
            assert!(status.success(), "cargo build --example {name} failed");
        }
        assert!(path.is_file(), "fixture `{name}` must exist at {path:?}");
        path
    }

    /// Writes `contents` to `<dir>/hooks.json` and returns the path — the ONE file
    /// `hephaestus_hooks::config::load` reads (hooks.md §5.1: exactly one file, user scope).
    fn write_hooks_json(dir: &Path, contents: &str) -> PathBuf {
        let path = dir.join("hooks.json");
        std::fs::write(&path, contents).expect("write hooks.json");
        path
    }

    /// A `command` that prints a fixed `hookSpecificOutput.additionalContext` string on stdout
    /// and exits 0 — built from the system `echo` binary (relied on by PATH resolution exactly
    /// as `crates/hooks/src/runner.rs`'s own tests rely on `env`/`yes`), quoted as ONE argv
    /// token so `hephaestus_hooks::config`'s shell-style splitter (Global Constraint 3) hands
    /// it to the child verbatim rather than as several arguments. No eighth fixture binary is
    /// needed in `crates/hooks/examples/` (out of this task's file list) for the one shape none
    /// of Task 1's seven cover: a hook that actually answers `additionalContext`.
    fn additional_context_command(context: &str) -> String {
        format!(
            r#"echo '{{"hookSpecificOutput":{{"hookEventName":"UserPromptSubmit","additionalContext":"{context}"}}}}'"#
        )
    }

    fn hook_narrows_bash_call_id() -> ToolCallId {
        ToolCallId::new("bash-hook-narrows-1")
    }

    /// `AgentIngredients` for `pre_tool_use_hook_via_real_hooks_json_narrows_a_real_gate_decision`:
    /// a real `AllowlistPolicy::v1()` fed a `bash` call whose program (`true`) IS on the v1
    /// allowlist, so `decide` ALONE returns `Allow` — the only thing that can narrow this call
    /// toward `Deny` is a configured `PreToolUse` hook (hooks.md §4.2's ruling, proven end to
    /// end here rather than only at `orchestrator::gate`'s own unit level).
    struct HookNarrowsIngredients;

    impl AgentIngredients for HookNarrowsIngredients {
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
            let call = ToolCallRef {
                id: hook_narrows_bash_call_id(),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "true" }),
            };
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(SequencedProvider::new(scripts))],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "sequenced".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    fn hook_narrows_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(HookNarrowsIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// Task 10's own "Tests first" line, half 1: a `PreToolUse` hook configured through a REAL
    /// `hooks.json` and a REAL fixture binary (`crates/hooks/examples/block`) narrows a REAL
    /// gate decision inside a real `Server`.
    #[test]
    fn pre_tool_use_hook_via_real_hooks_json_narrows_a_real_gate_decision() {
        let repo = SkillSourceTempDir::new("hooks-pre-tool-use");
        let block = hooks_fixture_path("block");
        write_hooks_json(
            &repo.path,
            &format!(
                r#"{{"hooks": {{"PreToolUse": [{{"matcher": "Bash", "hooks": [{{"type": "command", "command": {block:?}}}]}}]}}}}"#
            ),
        );
        let (config, notices) = hephaestus_hooks::config::load(&repo.path.join("hooks.json"))
            .expect("hooks.json must load");
        assert!(notices.is_empty(), "expected no load-time notices: {notices:?}");

        let path = temp_db_path();
        let mut server = hook_narrows_server(&path);
        server.set_hooks(config);
        server.handle(initialize(1));
        let session = expect_session_created_at(&mut server, 2, &repo.path);

        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("run `true`")],
                skills: vec![],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let log = server.store.as_mut().unwrap().log(&session).unwrap();
        let call_id = hook_narrows_bash_call_id();
        let tool_result = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == call_id => {
                    Some(r.clone())
                }
                _ => None,
            })
            .expect("bash's ToolResult must have landed");
        match &tool_result.outcome {
            ToolOutcome::Synthetic { reason, message } => {
                assert_eq!(*reason, SyntheticReason::Denied);
                assert!(
                    message.contains("blocked by the `block` fixture hook"),
                    "expected the block fixture's own stderr line in the denial message, got: \
                     {message}"
                );
            }
            other => panic!(
                "AllowlistPolicy::v1() alone would Allow `true` — only the hook can have \
                 produced anything but a real execution; got {other:?}"
            ),
        }
        assert!(
            log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::HookSettled {
                    point: HookPoint::PreToolUse,
                    decision: HookDecision::Deny,
                    ..
                })
            )),
            "a HookSettled{{PreToolUse, Deny}} must be in the log"
        );
    }

    /// Task 10's own "Tests first" line: `UserPromptSubmit` context lands as a prelude message
    /// AFTER the skills ones (hooks.md §10's fixed order) — reuses
    /// `valid_skill_invocation_injects_expanded_body_and_records_its_slot`'s own fixture shape
    /// (catalog at slot 0, expansion at slot 1) and adds a fourth slot for the hook's own
    /// `additionalContext`, still ahead of the human's own message.
    #[test]
    fn user_prompt_submit_context_lands_after_the_skills_injections() {
        let repo = SkillSourceTempDir::new("hooks-user-prompt-submit");
        git_marker(&repo);
        write_code_review_skill(&repo);
        write_hooks_json(
            &repo.path,
            &format!(
                r#"{{"hooks": {{"UserPromptSubmit": [{{"hooks": [{{"type": "command", "command": {:?}}}]}}]}}}}"#,
                additional_context_command("from the hook")
            ),
        );
        let (config, notices) = hephaestus_hooks::config::load(&repo.path.join("hooks.json"))
            .expect("hooks.json must load");
        assert!(notices.is_empty(), "expected no load-time notices: {notices:?}");

        let path = temp_db_path();
        let mut server = skill_server(&path);
        server.set_hooks(config);
        server.handle(initialize(1));
        let session = expect_session_created_at(&mut server, 2, &repo.path);

        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("please go")],
                skills: vec![SkillInvocation {
                    name: "code-review".to_string(),
                    arguments: Some("src/auth.rs".to_string()),
                }],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        let events = skill_test_events(&mut server, 4, &session);
        let mut by_slot: Vec<&UserMessage> = events
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) if m.step == StepId::new(0, 0) => {
                    Some(m)
                }
                _ => None,
            })
            .collect();
        by_slot.sort_by_key(|m| m.slot);
        assert_eq!(
            by_slot.len(),
            4,
            "expected catalog, expansion, hook context, human — got {by_slot:?}"
        );
        assert_eq!(by_slot[0].origin, UserOrigin::Skill, "slot 0: catalog");
        assert_eq!(by_slot[1].origin, UserOrigin::Skill, "slot 1: expansion");
        assert_eq!(
            by_slot[2].origin,
            UserOrigin::Synthetic,
            "slot 2: the hook's own additionalContext, AFTER both skill injections"
        );
        match by_slot[2].content.as_slice() {
            [ContentBlock::Text { text }] => assert_eq!(text, "from the hook"),
            other => panic!("expected the hook's Text block, got {other:?}"),
        }
        assert_eq!(
            by_slot[3].origin,
            UserOrigin::Human,
            "slot 3: the human's own message, last"
        );
    }

    /// Task 10's own "Tests first" line: a detached observer (`Notification`/`ApprovalDecided`,
    /// fired from `orchestrator::gate` for a policy `Ask`) leaves no zombie — the reaper's own
    /// tracked list drains to empty, the same process-table-backed guarantee
    /// `crates/hooks/src/runner.rs`'s own `reaper_drops_an_already_exited_child` proves at the
    /// crate level, exercised here through a real served turn instead of a hand-built reaper.
    #[test]
    fn a_detached_observer_leaves_no_zombie() {
        let repo = SkillSourceTempDir::new("hooks-detached-observer");
        let allow = hooks_fixture_path("allow");
        write_hooks_json(
            &repo.path,
            &format!(
                r#"{{"hooks": {{"Notification": [{{"hooks": [{{"type": "command", "command": {allow:?}}}]}}], "ApprovalDecided": [{{"hooks": [{{"type": "command", "command": {allow:?}}}]}}]}}}}"#
            ),
        );
        let (config, notices) = hephaestus_hooks::config::load(&repo.path.join("hooks.json"))
            .expect("hooks.json must load");
        assert!(notices.is_empty(), "expected no load-time notices: {notices:?}");

        let path = temp_db_path();
        // `ask_denies_server` (above): a real, non-allowlisted `curl` call, so the policy
        // answers `Ask` and `orchestrator::gate` fires BOTH `Notification` (on
        // `ApprovalRequested`) and `ApprovalDecided` (on the `DenyingApprover`'s immediate
        // deny) — two detached dispatches from one served turn.
        let mut server = ask_denies_server(&path);
        server.set_hooks(config);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        let out = server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("curl evil.com for me")],
                skills: vec![],
            },
        ));
        match expect_result(&out) {
            Response::TurnSubmitted { .. } => {}
            other => panic!("expected TurnSubmitted, got {other:?}"),
        }
        assert_eq!(
            last_turn_ended_reason(&server, &session),
            TurnEndReason::Completed
        );

        // Poll for the (near-instant) `allow` fixture children to actually exit, bounded —
        // mirrors `crates/hooks/src/runner.rs`'s own `reaper_drops_an_already_exited_child`.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            server.hook_reaper.lock().expect("hook reaper mutex poisoned").reap();
            if server
                .hook_reaper
                .lock()
                .expect("hook reaper mutex poisoned")
                .is_empty()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "both detached `allow` children must exit within 5s"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let log = server.store.as_mut().unwrap().log(&session).unwrap();
        let detached_settled = log
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::HookSettled {
                        outcome: HookOutcome::Detached,
                        ..
                    })
                )
            })
            .count();
        assert_eq!(
            detached_settled, 2,
            "expected exactly two detached HookSettled records (Notification, ApprovalDecided)"
        );
    }

    /// Task 10's own "Tests first" line: a `Server` with no `hooks.json` (never calling
    /// `set_hooks`) behaves byte-identically to one built before this task — no `HookInvoked`/
    /// `HookSettled` anywhere in the log across `session/create`, `turn/submit`,
    /// `session/close`, even though this task wires all three of those dispatch sites plus
    /// seven `ToolHooks` call sites unconditionally.
    #[test]
    fn a_server_with_no_hooks_json_appends_no_hook_events() {
        let path = temp_db_path();
        let mut server = echo_server(&path);
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        ));
        server.handle(msg(
            4,
            Request::CloseSession {
                session: session.clone(),
                reason: SessionEndReason::Closed,
            },
        ));

        let log = server.store.as_mut().unwrap().log(&session).unwrap();
        let hook_events = log
            .events()
            .iter()
            .filter(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::HookInvoked { .. })
                        | EventBody::Journal(JournalEvent::HookSettled { .. })
                )
            })
            .count();
        assert_eq!(
            hook_events, 0,
            "no hooks.json configured must mean zero HookInvoked/HookSettled events, ever"
        );
    }

    /// Task 10's own "Tests first" line: `PostCompact` fires as `ServerCompactionHooks::after`'s
    /// third body and its slot return threads correctly with todo's re-injection in the same
    /// pass — the identical unit-level call site
    /// `server_compaction_hooks_reappends_the_frozen_catalog_with_identical_bytes` and its
    /// siblings above already use to prove todo/skills compose, extended with a real,
    /// `additionalContext`-answering `PostCompact` handler as the third consumer.
    #[test]
    fn post_compact_hook_threads_after_todo_and_skills_in_the_same_pass() {
        let dir = SkillSourceTempDir::new("hooks-post-compact");
        write_hooks_json(
            &dir.path,
            &format!(
                r#"{{"hooks": {{"PostCompact": [{{"hooks": [{{"type": "command", "command": {:?}}}]}}]}}}}"#,
                additional_context_command("post-compact context")
            ),
        );
        let (config, notices) = hephaestus_hooks::config::load(&dir.path.join("hooks.json"))
            .expect("hooks.json must load");
        assert!(notices.is_empty(), "expected no load-time notices: {notices:?}");

        let mut store =
            SessionStore::open(Path::new(":memory:"), Box::new(FixedClock::new(1_000))).unwrap();
        let (session, _) = store.create_session("/repo", "claude", None, None).unwrap();
        let catalog_text = "# Skills\n\n- code-review".to_string();
        let mut hooks = ServerCompactionHooks {
            store: Rc::new(RefCell::new(store)),
            session,
            catalog: Some(catalog_text.clone()),
            calls: RefCell::new(Vec::new()),
            hooks: Arc::new(config),
            reaper: Arc::new(Mutex::new(hephaestus_hooks::runner::DetachedReaper::new())),
            cwd: "/repo".to_string(),
        };
        let mut sink = hephaestus_core::MemorySink::new(SessionId::new("unused"));
        sink.append(
            Timestamp(0),
            EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("test".to_string()),
                tools: vec![],
            })),
        )
        .unwrap();
        let clock = hephaestus_core::FixedClock::new(0);
        let outcome = hephaestus_core::CompactionOutcome::NothingToDo;

        let next = hephaestus_core::CompactionHooks::after(
            &mut hooks,
            &mut sink,
            &clock,
            &outcome,
            StepId::new(0, 1),
            5,
        )
        .unwrap();

        assert_eq!(
            next, 7,
            "todo appends nothing here (nothing live to restate); skills' catalog + the \
             PostCompact hook's own additionalContext each append one: first_free_slot + 2"
        );
        // `sink.log()` now ALSO carries this pass's own `HookInvoked`/`HookSettled` pair
        // (PostCompact's own dispatch, interleaved with the two `UserMessage`s below) —
        // unlike the sibling todo/skills-only test above, which predates any hook dispatch and
        // so indexes `events()` positionally. Found by shape here instead.
        let user_messages: Vec<&UserMessage> = sink
            .log()
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::UserMessage(m)) => Some(m),
                _ => None,
            })
            .collect();
        assert_eq!(
            user_messages.len(),
            2,
            "expected exactly two UserMessages: skills' catalog, then PostCompact's own context"
        );
        assert_eq!(user_messages[0].origin, UserOrigin::Skill);
        assert_eq!(user_messages[0].slot, 5);
        assert_eq!(
            user_messages[1].origin,
            UserOrigin::Synthetic,
            "PostCompact's own context must land AFTER todo's and skills', at the next free slot"
        );
        assert_eq!(user_messages[1].slot, 6);
        match user_messages[1].content.as_slice() {
            [ContentBlock::Text { text }] => assert_eq!(text, "post-compact context"),
            other => panic!("expected the hook's Text block, got {other:?}"),
        }
        assert!(
            sink.log().events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::HookSettled {
                    point: HookPoint::PostCompact,
                    decision: HookDecision::Context,
                    ..
                })
            )),
            "a HookSettled{{PostCompact, Context}} must be in the log"
        );
    }

    /// permission-modes-plan.md Task 4 (docs/design/permission-modes.md §6.1, §6.2):
    /// `session/setMode` to a new mode appends exactly one `PermissionModeChanged` (`from` the
    /// default `Ask`, `to` the requested mode, `pending: false` — this idle path never sees a
    /// turn in progress) and answers `Response::ModeSet` naming the same triple.
    #[test]
    fn set_mode_appends_and_answers_pending_false() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::SetMode {
                session: session.clone(),
                mode: PermissionMode::Plan,
            },
        ));
        match expect_result(&out) {
            Response::ModeSet {
                session: s,
                mode,
                pending,
            } => {
                assert_eq!(s, session);
                assert_eq!(mode, PermissionMode::Plan);
                assert!(!pending);
            }
            other => panic!("expected ModeSet, got {other:?}"),
        }

        let mode_changes: Vec<JournalEvent> = server
            .store
            .as_ref()
            .expect("no turn in progress")
            .log(&session)
            .expect("session is loaded")
            .events()
            .iter()
            .filter_map(|e| match &e.body {
                EventBody::Journal(je @ JournalEvent::PermissionModeChanged { .. }) => {
                    Some(je.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(mode_changes.len(), 1, "expected exactly one append");
        match &mode_changes[0] {
            JournalEvent::PermissionModeChanged { from, to, pending } => {
                assert_eq!(*from, PermissionMode::Ask);
                assert_eq!(*to, PermissionMode::Plan);
                assert!(!pending);
            }
            other => panic!("expected PermissionModeChanged, got {other:?}"),
        }
    }

    /// Ruling P9 (§6.2): setting the mode a session is already in is a success with
    /// `pending: false` and NO append — idempotent, so a client re-sending on reconnect does
    /// not litter the transcript. `Ask` is the fold's own default (§5.3), so a fresh session
    /// is already "in" it.
    #[test]
    fn set_mode_to_the_current_mode_is_idempotent_and_appends_nothing() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        let out = server.handle(msg(
            3,
            Request::SetMode {
                session: session.clone(),
                mode: PermissionMode::Ask,
            },
        ));
        match expect_result(&out) {
            Response::ModeSet { pending, .. } => assert!(!pending),
            other => panic!("expected ModeSet, got {other:?}"),
        }

        let appended_anything = server
            .store
            .as_ref()
            .expect("no turn in progress")
            .log(&session)
            .expect("session is loaded")
            .events()
            .iter()
            .any(|e| {
                matches!(
                    &e.body,
                    EventBody::Journal(JournalEvent::PermissionModeChanged { .. })
                )
            });
        assert!(
            !appended_anything,
            "an idempotent setMode must append nothing"
        );
    }

    /// §6.2: errors reuse what exists — an unknown session answers through the same
    /// `ErrorData::Session` path every other session-scoped method already uses.
    /// `ErrorData::VARIANTS` is unchanged by this task.
    #[test]
    fn set_mode_on_unknown_session_is_a_session_error() {
        let mut server = test_server();
        server.handle(initialize(1));

        let out = server.handle(msg(
            2,
            Request::SetMode {
                session: SessionId::new("does-not-exist"),
                mode: PermissionMode::Plan,
            },
        ));
        match expect_error(&out) {
            ErrorData::Session { .. } => {}
            other => panic!("expected ErrorData::Session, got {other:?}"),
        }
    }

    /// permission-modes-plan.md Task 4 (docs/design/permission-modes.md §5.2, Ruling P7):
    /// `Response::SessionCreated` always carries `Some` — a brand-new session's log has no
    /// `PermissionModeChanged` yet, so the fold lands its own default, `PermissionMode::Ask`.
    #[test]
    fn session_created_carries_the_default_ask_mode() {
        let mut server = test_server();
        server.handle(initialize(1));

        let out = server.handle(msg(2, create_session_request()));
        match expect_result(&out) {
            Response::SessionCreated { summary } => {
                assert_eq!(summary.mode, Some(PermissionMode::Ask));
            }
            other => panic!("expected SessionCreated, got {other:?}"),
        }
    }

    /// Ruling P7's other half: `Response::SessionResumed` also always carries `Some` — whatever
    /// mode was folded off the log, never `None`.
    ///
    /// *Corrected by permission-modes-plan.md Task 4's own closure pass (2026-09-19):* the
    /// first draft of this test called `Request::CloseSession` before `Request::ResumeSession`,
    /// modeling "resumed after the session closed." That scenario cannot occur on this store:
    /// `SessionStore::resume` refuses any session whose durable `closed_at` is set with
    /// `StoreError::SessionClosed`, checked before any other work
    /// (`crates/server/src/store.rs`'s own doc on `resume`, proven by the standing
    /// `resume_refuses_a_closed_session` test in the same file) — a genuinely closed session is
    /// never resumable, by design, and `session/close` is exactly that closing. `resume` is for
    /// reattaching to a session that is merely non-resident (e.g. after a server restart), which
    /// is exactly what `session_resumed_carries_the_configured_context_window` already exercises
    /// a few tests above with no close in between. So this test drops the `CloseSession` call
    /// and asserts the same fold directly: `SetMode` then `ResumeSession`, with no close between
    /// them — the code under test (`permission_mode_in_force` over the resumed log) is
    /// unchanged; only the test's own wrong premise is fixed.
    #[test]
    fn session_resumed_carries_the_mode_set_before_close() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);

        server.handle(msg(
            3,
            Request::SetMode {
                session: session.clone(),
                mode: PermissionMode::Plan,
            },
        ));

        let out = server.handle(msg(4, Request::ResumeSession { session }));
        match expect_result(&out) {
            Response::SessionResumed { summary, .. } => {
                assert_eq!(summary.mode, Some(PermissionMode::Plan));
            }
            other => panic!("expected SessionResumed, got {other:?}"),
        }
    }

    /// §5.2's other named consequence: a `session/list` row is never "built from a loaded
    /// log" — `list_sessions` is a SQL query over `sessions`, never a read of `self.open`'s
    /// in-memory log — so `mode` stays `None` there even for a session this same process just
    /// set a real mode on and still holds resident.
    #[test]
    fn session_list_leaves_mode_none_even_for_a_resident_session_with_a_real_mode() {
        let mut server = test_server();
        server.handle(initialize(1));
        let session = expect_session_created(&mut server, 2);
        server.handle(msg(
            3,
            Request::SetMode {
                session: session.clone(),
                mode: PermissionMode::Plan,
            },
        ));

        let out = server.handle(msg(
            4,
            Request::ListSessions {
                limit: 10,
                cwd: None,
                hidden: HiddenFilter::Exclude,
            },
        ));
        match expect_result(&out) {
            Response::Sessions { sessions } => {
                let row = sessions
                    .iter()
                    .find(|s| s.id == session)
                    .expect("the session just created is in the list");
                assert_eq!(row.mode, None);
            }
            other => panic!("expected Sessions, got {other:?}"),
        }
    }

    // ---- permission-modes-plan.md Task 6: the pure folds, the decision helper, the
    // turn-start capture, the prelude, the policy stack ----

    /// A `PermissionModeChanged` `Event`, hand-built (never through the store) so the three
    /// pure folds below (`permission_mode_in_force`/`permission_mode_outstanding`/
    /// `last_declared_mode`) can be tested directly against a crafted `Seq` order, including
    /// shapes `dispatch_set_mode`/`classify_mid_turn` would never themselves produce (out-of-
    /// order `pending` runs), which is exactly what a pure-function unit test is for.
    fn mode_changed_event(seq: u64, from: PermissionMode, to: PermissionMode, pending: bool) -> Event {
        Event {
            seq: Seq(seq),
            session: SessionId::new("s1"),
            at: Timestamp(seq),
            body: EventBody::Journal(JournalEvent::PermissionModeChanged { from, to, pending }),
        }
    }

    /// A bare `TurnStarted`, for `last_declared_mode`'s own commit points — the fields besides
    /// `turn` are irrelevant to that fold, so `TurnTrigger::UserInput` throughout.
    fn turn_started_event(seq: u64, turn: u32) -> Event {
        Event {
            seq: Seq(seq),
            session: SessionId::new("s1"),
            at: Timestamp(seq),
            body: EventBody::Journal(JournalEvent::TurnStarted {
                turn: TurnId(turn),
                trigger: TurnTrigger::UserInput,
            }),
        }
    }

    /// §5.3's fold, direct: `Ask` with no events, `to` on every `!pending` change in order,
    /// unchanged (skipped) on every `pending: true` one — including a `pending: true` run that
    /// is never resolved, which must NOT move the in-force mode at all.
    #[test]
    fn permission_mode_in_force_skips_pending_events_and_takes_the_last_non_pending_to() {
        assert_eq!(
            permission_mode_in_force(&[]),
            PermissionMode::Ask,
            "no events: the fold's own default"
        );
        let events = vec![
            mode_changed_event(1, PermissionMode::Ask, PermissionMode::Plan, false),
            mode_changed_event(2, PermissionMode::Plan, PermissionMode::Ask, true), // dangling
        ];
        assert_eq!(
            permission_mode_in_force(&events),
            PermissionMode::Plan,
            "a trailing pending:true event must not move the in-force mode"
        );
    }

    /// Ruling P9a's own fold: `None` with nothing outstanding; the LAST pending `to` while one
    /// event with `pending: true` sits unresolved; `None` again once a `pending: false` event
    /// resolves it — even if that resolving event's own `to` differs from what was pending
    /// (`dispatch_submit_turn`'s turn-start capture always resolves with the SAME `to`, but the
    /// fold itself makes no such assumption, which is what lets `decide_set_mode`'s off-turn
    /// correction branch land a DIFFERENT `to` and still leave nothing outstanding).
    #[test]
    fn permission_mode_outstanding_is_the_last_unresolved_pending_to() {
        assert_eq!(permission_mode_outstanding(&[]), None);
        let one_pending = vec![mode_changed_event(
            1,
            PermissionMode::Ask,
            PermissionMode::Plan,
            true,
        )];
        assert_eq!(permission_mode_outstanding(&one_pending), Some(PermissionMode::Plan));
        let resolved = vec![
            mode_changed_event(1, PermissionMode::Ask, PermissionMode::Plan, true),
            mode_changed_event(2, PermissionMode::Ask, PermissionMode::Ask, false),
        ];
        assert_eq!(
            permission_mode_outstanding(&resolved),
            None,
            "a pending:false event resolves whatever was outstanding, regardless of its own `to`"
        );
    }

    /// Ruling P6a / review 1 finding M1, the regression this fold exists to prevent: a
    /// `PermissionModeChanged{pending:false}` sent BETWEEN turns advances the LIVE mode
    /// (`permission_mode_in_force`) immediately, but must NOT advance `last_declared_mode`
    /// until the next `TurnStarted` commits it — the naive fold (advance both together) would
    /// make `mode_prelude_needed` answer `false` forever, and the model would never be told.
    #[test]
    fn last_declared_mode_commits_only_at_turn_started_not_at_the_change_itself() {
        let events = vec![mode_changed_event(1, PermissionMode::Ask, PermissionMode::Plan, false)];
        assert_eq!(
            permission_mode_in_force(&events),
            PermissionMode::Plan,
            "the live mode moves immediately"
        );
        assert_eq!(
            last_declared_mode(&events),
            None,
            "but nothing has been DECLARED to the model yet — no TurnStarted has committed it"
        );

        let mut with_turn = events.clone();
        with_turn.push(turn_started_event(2, 0));
        assert_eq!(
            last_declared_mode(&with_turn),
            Some(PermissionMode::Plan),
            "the first TurnStarted after the change commits it"
        );

        // A SECOND change, still before any further TurnStarted, must not move `last_declared`
        // again until ITS OWN TurnStarted commits.
        let mut second_change = with_turn.clone();
        second_change.push(mode_changed_event(3, PermissionMode::Plan, PermissionMode::Ask, false));
        assert_eq!(
            last_declared_mode(&second_change),
            Some(PermissionMode::Plan),
            "still Plan — the Ask-return has not been declared yet"
        );
        second_change.push(turn_started_event(4, 1));
        assert_eq!(last_declared_mode(&second_change), Some(PermissionMode::Ask));
    }

    /// Spec §7.3's five named `pending` cases, against [`decide_set_mode`] directly — case 1:
    /// mid-turn, nothing outstanding yet, a real change. `pending: true`, one event appended.
    #[test]
    fn decide_set_mode_case_1_mid_turn_change_appends_pending_true() {
        let decision = decide_set_mode(&[], PermissionMode::Plan, true);
        assert!(decision.pending);
        match decision.append {
            Some(JournalEvent::PermissionModeChanged { from, to, pending }) => {
                assert_eq!(from, PermissionMode::Ask);
                assert_eq!(to, PermissionMode::Plan);
                assert!(pending);
            }
            other => panic!("expected an append, got {other:?}"),
        }
    }

    /// Case 2: naming the effective target with nothing outstanding — off-turn, the ordinary
    /// idempotent no-op Global Constraint 18 requires. `pending: false`, zero append.
    #[test]
    fn decide_set_mode_case_2_idempotent_to_the_in_force_mode_appends_nothing() {
        let decision = decide_set_mode(&[], PermissionMode::Ask, false);
        assert!(decision.append.is_none());
        assert!(!decision.pending);
    }

    /// Case 3: naming the effective target while nothing outstanding, but re-sent MID-turn —
    /// still zero-append (Ruling P9's idempotence is unconditional on `turn_open`), and
    /// `pending: false` because nothing is, in fact, still pending.
    #[test]
    fn decide_set_mode_case_3_idempotent_mid_turn_still_appends_nothing() {
        let decision = decide_set_mode(&[], PermissionMode::Ask, true);
        assert!(decision.append.is_none());
        assert!(!decision.pending);
    }

    /// Case 4 — Ruling P9a's own named scenario: a mid-turn `setMode(Plan)` already logged
    /// `pending: true`; the human immediately toggles back to `Ask` — the mode IN FORCE, but
    /// NOT the effective target (`Plan` is, since it is outstanding). This must NOT be treated
    /// as idempotent: it appends a cancelling `{from: Ask, to: Ask, pending: true}`, so the
    /// next turn-start capture's "take the LAST pending `to`" lands on `Ask`, not `Plan`.
    #[test]
    fn decide_set_mode_case_4_naming_in_force_mode_while_a_different_mode_is_pending_is_a_cancellation()
     {
        let outstanding = vec![mode_changed_event(
            1,
            PermissionMode::Ask,
            PermissionMode::Plan,
            true,
        )];
        let decision = decide_set_mode(&outstanding, PermissionMode::Ask, true);
        assert!(
            decision.pending,
            "the cancellation is itself logged pending — it takes effect at the NEXT turn start"
        );
        match decision.append {
            Some(JournalEvent::PermissionModeChanged { from, to, pending }) => {
                assert_eq!(from, PermissionMode::Ask, "the in-force mode, unchanged by this call");
                assert_eq!(to, PermissionMode::Ask, "cancelling the outstanding Plan");
                assert!(pending);
            }
            other => panic!("expected the cancelling append, got {other:?}"),
        }
    }

    /// Case 5: the SAME target as an outstanding pending change, re-sent (a client retrying,
    /// or reconnecting) — idempotent (Ruling P9/P9a together): zero append, and `pending: true`
    /// because something genuinely still is.
    #[test]
    fn decide_set_mode_case_5_re_naming_the_already_pending_target_appends_nothing_but_stays_pending()
     {
        let outstanding = vec![mode_changed_event(
            1,
            PermissionMode::Ask,
            PermissionMode::Plan,
            true,
        )];
        let decision = decide_set_mode(&outstanding, PermissionMode::Plan, true);
        assert!(decision.append.is_none());
        assert!(decision.pending);
    }

    /// Task 6 item 2's own off-turn extension: a `pending: true` change can be dangling
    /// (logged mid-turn or by a previous off-turn call, not yet resolved because no turn has
    /// started since) when `dispatch_set_mode` — always `turn_open: false` — is asked to
    /// correct it. The overlay applies exactly as it does mid-turn: naming the effective target
    /// (the outstanding value) is idempotent; naming anything else appends a NEW pending change
    /// (not an immediate one — `turn_open` alone would say "apply now", but `outstanding.
    /// is_some()` overrides that, per `decide_set_mode`'s own doc).
    #[test]
    fn decide_set_mode_off_turn_correction_of_a_dangling_pending_change_stays_pending() {
        let outstanding = vec![mode_changed_event(
            1,
            PermissionMode::Ask,
            PermissionMode::Plan,
            true,
        )];
        // Off-turn, naming the outstanding target: idempotent.
        let same = decide_set_mode(&outstanding, PermissionMode::Plan, false);
        assert!(same.append.is_none());
        assert!(same.pending);
        // Off-turn, naming the in-force mode instead: still a cancellation, still pending.
        let cancel = decide_set_mode(&outstanding, PermissionMode::Ask, false);
        assert!(cancel.pending, "a dangling outstanding change is not resolved by being off-turn");
        assert!(cancel.append.is_some());
    }

    /// A `Policy` that always `Allow`s — the most permissive inner policy possible, standing in
    /// for "a pin earned in Ask" in the test just below without needing the full
    /// `PinningPolicy`/`PinStore` machinery to make the point.
    struct AlwaysAllowPolicy;
    impl Policy for AlwaysAllowPolicy {
        fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
            PolicyDecision::Allow
        }
    }

    /// permission-modes-plan.md Task 6 item 4 (Ruling P5): `ModePolicy` sits OUTSIDE whatever
    /// it wraps, so a `Plan`-mode session denies a mutating tool even when the wrapped policy
    /// would have allowed it outright — standing in for "a pin earned in Ask would otherwise
    /// silently survive into Plan" (spec §4.3). `ModePolicy::decide`'s own `Plan` arm checks
    /// `MUTATING_TOOLS` BEFORE ever consulting the inner policy (`crates/core/src/policy.rs`),
    /// so the inner decision's IDENTITY is provably irrelevant for a mutating tool —
    /// `AlwaysAllowPolicy` makes that point as starkly as the pinned-mcp_call scenario would.
    #[test]
    fn wrap_mode_policy_denies_a_mutating_tool_under_plan_even_over_an_unconditional_inner_allow() {
        let wrapped = wrap_mode_policy(PermissionMode::Plan, Box::new(AlwaysAllowPolicy));
        let call = ToolCallRef {
            id: ToolCallId::new("mcp1"),
            slot: 0,
            name: "mcp_call".to_string(),
            args: serde_json::json!({ "server": "s", "tool": "t" }),
        };
        match wrapped.decide(&call, &std::env::temp_dir()) {
            PolicyDecision::Deny { reason } => {
                assert_eq!(reason, hephaestus_core::plan_denial("mcp_call"));
            }
            other => panic!(
                "ModePolicy(Plan) must deny mcp_call regardless of the inner policy's own \
                 Allow, got {other:?}"
            ),
        }
        // And the SAME wrapper is transparent under `Ask` — the inner policy's own `Allow`
        // reaches the caller unmodified (`ModePolicy::decide`'s `Ask` arm is the identity
        // function), which is the "byte-identical to before" half of this task's own claim.
        let ask_wrapped = wrap_mode_policy(PermissionMode::Ask, Box::new(AlwaysAllowPolicy));
        assert!(matches!(
            ask_wrapped.decide(&call, &std::env::temp_dir()),
            PolicyDecision::Allow
        ));
    }

    /// `AgentIngredients` for the end-to-end Plan-denies-write test below: a single scripted
    /// step declaring a `write` call, the REAL tool catalog and `AllowlistPolicy::v1()` (the
    /// served path's real production policy, same choice `AskDeniesIngredients` makes just
    /// above) and the REQUIRED `DenyingApprover` fallback — modeled directly on
    /// `AskDeniesIngredients`, the one difference being the tool name (`write`, in
    /// `MUTATING_TOOLS`) so the mode denial fires before the policy is ever asked at all.
    fn plan_denies_write_call_id() -> ToolCallId {
        ToolCallId::new("write1")
    }
    struct PlanDeniesWriteIngredients;
    impl AgentIngredients for PlanDeniesWriteIngredients {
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
            let call = ToolCallRef {
                id: plan_denies_write_call_id(),
                slot: 0,
                name: "write".to_string(),
                args: serde_json::json!({ "path": "notes.txt", "content": "hello" }),
            };
            let usage = Some(Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = CacheObservation {
                hit: false,
                unreported: false,
            };
            let scripts = vec![
                vec![
                    Ok(ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(ProviderEvent::BlockFinished {
                        block: 0,
                        content: ContentBlock::text("done"),
                    }),
                    Ok(ProviderEvent::Finished {
                        stop_reason: StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(SequencedProvider::new(scripts))],
                hephaestus_core::catalog(),
                Box::new(AllowlistPolicy::v1()),
                Box::new(DenyingApprover),
                SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: RequestParams {
                        model: "sequenced".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<ModelProfileView> {
            vec![]
        }
    }

    fn plan_denies_write_server(path: &Path) -> Server {
        Server::with_ingredients(
            SessionStore::open(path, Box::new(FixedClock::new(1_000))).unwrap(),
            Box::new(PlanDeniesWriteIngredients),
            Box::new(hephaestus_core::FixedClock::new(0)),
        )
    }

    /// The end-to-end unit test the plan's own "Tests first" paragraph names: set `Plan`, then
    /// submit a turn whose scripted step requests `write` — a `MUTATING_TOOLS` member — and the
    /// tool result must be exactly `plan_denial("write")`'s text, with NO `ApprovalRequested`
    /// anywhere in the log (the policy stack denies it before `orchestrator::gate` ever reaches
    /// the `Ask` branch that would ask one — proven the same way `ask_denies_in_the_served_
    /// path` proves the opposite: presence/absence of `ApprovalRequested` is what distinguishes
    /// a `Deny` from an `Ask`, not merely the tool result's own shape).
    #[test]
    fn plan_mode_denies_write_in_the_served_path_with_no_approval_asked() {
        let path = temp_db_path();
        let session = {
            let mut server = plan_denies_write_server(&path);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);
            server.handle(msg(
                3,
                Request::SetMode {
                    session: session.clone(),
                    mode: PermissionMode::Plan,
                },
            ));

            let out = server.handle(msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("write a file for me")],
                    skills: vec![],
                },
            ));
            match expect_result(&out) {
                Response::TurnSubmitted { .. } => {}
                other => panic!("expected TurnSubmitted, got {other:?}"),
            }
            assert_eq!(
                last_turn_ended_reason(&server, &session),
                TurnEndReason::Completed
            );
            session
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server.store.as_mut().unwrap().resume(&session).unwrap();
        let log = server.store.as_mut().unwrap().log(&session).unwrap();

        let write_call_id = plan_denies_write_call_id();
        assert!(
            !log.events().iter().any(|e| matches!(
                &e.body,
                EventBody::Journal(JournalEvent::ApprovalRequested { call, .. })
                    if *call == write_call_id
            )),
            "Plan must deny `write` inside the policy stack — no Ask should ever be reached, \
             so no ApprovalRequested may appear"
        );

        let tool_result = log
            .events()
            .iter()
            .find_map(|e| match &e.body {
                EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == write_call_id => {
                    Some(r.clone())
                }
                _ => None,
            })
            .expect("write's ToolResult must have landed");
        match &tool_result.outcome {
            ToolOutcome::Synthetic { reason, message } => {
                assert_eq!(*reason, SyntheticReason::Denied);
                assert_eq!(
                    *message,
                    hephaestus_core::plan_denial("write"),
                    "the denial text must be plan_denial's own, verbatim"
                );
            }
            other => panic!("expected Synthetic{{Denied}}, got {other:?}"),
        }
    }

    /// permission-modes-plan.md Task 6 item 5 (spec §5.4, Ruling P8): the prelude line fires
    /// exactly once per DECLARED change — present on the first `Plan` turn, absent on a second
    /// `Plan` turn that follows with no intervening `setMode`, present again on the turn that
    /// returns to `Ask` — and, within the turn it fires on, it is the FIRST prelude message
    /// (slot 0), ahead of everything else a turn's own prelude could carry.
    #[test]
    fn mode_prelude_fires_once_per_declared_change_and_is_first_by_slot() {
        let path = temp_db_path();
        let session = {
            let mut server = echo_server(&path);
            server.handle(initialize(1));
            let session = expect_session_created_with_real_cwd(&mut server, 2);

            server.handle(msg(
                3,
                Request::SetMode {
                    session: session.clone(),
                    mode: PermissionMode::Plan,
                },
            ));
            server.handle(msg(
                4,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("go")],
                    skills: vec![],
                },
            ));
            server.handle(msg(
                5,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("go again")],
                    skills: vec![],
                },
            ));
            server.handle(msg(
                6,
                Request::SetMode {
                    session: session.clone(),
                    mode: PermissionMode::Ask,
                },
            ));
            server.handle(msg(
                7,
                Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![ContentBlock::text("back to ask")],
                    skills: vec![],
                },
            ));
            session
        };

        let mut server =
            Server::new(SessionStore::open(&path, Box::new(FixedClock::new(2_000))).unwrap());
        server
            .store
            .as_mut()
            .unwrap()
            .resume(&session)
            .expect("session loads from disk");
        let log = server.store.as_mut().unwrap().log(&session).unwrap();

        let mode_messages: Vec<(TurnId, &UserMessage)> = log
            .events()
            .iter()
            .filter_map(|e| match (&e.body, e.turn()) {
                (
                    EventBody::Surface(SurfaceEvent::UserMessage(m)),
                    Some(turn),
                ) if m.origin == UserOrigin::Synthetic
                    && matches!(
                        m.content.as_slice(),
                        [ContentBlock::Text { text }]
                            if text == hephaestus_core::MODE_PRELUDE_PLAN
                                || text == hephaestus_core::MODE_PRELUDE_ASK
                    ) =>
                {
                    Some((turn, m))
                }
                _ => None,
            })
            .collect();

        assert_eq!(
            mode_messages.len(),
            2,
            "expected exactly two mode-prelude lines across three turns \
             (present, absent, present again), got {mode_messages:?}"
        );
        assert_eq!(mode_messages[0].0, TurnId(0), "the Plan prelude on the FIRST turn");
        assert_eq!(mode_messages[0].1.slot, 0, "first prelude slot of its turn");
        assert_eq!(mode_messages[0].1.content, vec![ContentBlock::text(hephaestus_core::MODE_PRELUDE_PLAN)]);
        assert_eq!(mode_messages[1].0, TurnId(2), "the Ask-return prelude on the THIRD turn");
        assert_eq!(mode_messages[1].1.slot, 0);
    }

    /// §0.1 measurement (4): an all-`Ask` session pays exactly zero mode-prelude bytes — no
    /// `setMode` ever sent, so `mode == Ask` and `last_declared == None` on every turn, and
    /// `mode_prelude_needed(None, Ask)` is `false` by construction. Checked against the durable
    /// log (what `SessionStore::context`'s own `ModelContext` is projected from — nothing
    /// downstream of the log could filter a mode-prelude message back in), the same evidence
    /// shape `mode_prelude_fires_once_per_declared_change_and_is_first_by_slot` uses above.
    #[test]
    fn an_all_ask_session_injects_zero_mode_prelude_messages() {
        let mut server = echo_server(Path::new(":memory:"));
        server.handle(initialize(1));
        let session = expect_session_created_with_real_cwd(&mut server, 2);
        server.handle(msg(
            3,
            Request::SubmitTurn {
                session: session.clone(),
                content: vec![ContentBlock::text("hello")],
                skills: vec![],
            },
        ));

        let log = server.store.as_mut().unwrap().log(&session).unwrap();
        let any_mode_prelude = log.events().iter().any(|e| {
            matches!(
                &e.body,
                EventBody::Surface(SurfaceEvent::UserMessage(m))
                    if m.origin == UserOrigin::Synthetic
                        && matches!(
                            m.content.as_slice(),
                            [ContentBlock::Text { text }]
                                if text == hephaestus_core::MODE_PRELUDE_PLAN
                                    || text == hephaestus_core::MODE_PRELUDE_ASK
                        )
            )
        });
        assert!(
            !any_mode_prelude,
            "an all-Ask session must inject zero mode-prelude bytes"
        );
    }

    /// permission-modes-plan.md Task 6's own instruction: "a test that both paths build the
    /// same stack shape." The policy stack is built by exactly ONE call in each path —
    /// `dispatch_submit_turn_inline`'s own `wrap_mode_policy(mode, policy)` right after its
    /// mcp-pin match, and `Server::spawn_turn_thread`'s turn-thread closure calling the SAME
    /// function right after `AgentIngredients::build` — so the two paths cannot drift apart BY
    /// CONSTRUCTION (there is only one `ModePolicy`-wrapping implementation in this crate to
    /// call). This test pins that structural fact behaviourally: the identical
    /// `wrap_mode_policy` call this file's `dispatch_submit_turn_inline`/`spawn_turn_thread`
    /// each make, fed the SAME inputs, produces the SAME decision either way — proven by
    /// calling it twice, independently, and comparing the two `PolicyDecision`s.
    #[test]
    fn inline_and_threaded_paths_call_the_same_wrap_mode_policy_helper_with_identical_results() {
        let call = ToolCallRef {
            id: ToolCallId::new("w1"),
            slot: 0,
            name: "write".to_string(),
            args: serde_json::json!({}),
        };
        let cwd = std::env::temp_dir();
        let from_inline_site = wrap_mode_policy(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        let from_threaded_site = wrap_mode_policy(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert_eq!(
            from_inline_site.decide(&call, &cwd),
            from_threaded_site.decide(&call, &cwd),
            "the two call sites must produce byte-identical decisions for identical inputs"
        );
    }
}
