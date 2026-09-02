//! The agent loop and ToolOrchestrator (docs/design.md 2.3-2.5).
//!
//! Overlapped tool execution, steer/follow-up channels, the single
//! approve -> sandbox -> run -> escalate choke point with swappable policy,
//! and the central error/retry taxonomy (4.3): every retry constant cites
//! its motivating incident.
//!
//! `core` never calls `server` — everything from above arrives as a trait `core` defines
//! and `server` implements (spec §3.1). `core` holds no `EventLog`, opens no database, and
//! mints no `Seq`: every append and every model-visible context read goes through
//! [`sink::EventSink`].
//!
//! Internal dependencies: events, providers, tools, sandbox.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod approver;
pub mod bash;
pub mod compaction;
pub mod config;
pub mod controls;
pub mod discovery;
pub mod dispatch;
pub mod eviction;
pub mod ingredients;
pub mod instructions;
pub mod orchestrator;
pub mod policy;
pub mod prompt;
pub mod recovery;
pub mod sandboxed;
pub mod session;
pub mod sink;
pub mod skills;
pub mod steering;
pub mod step;
pub mod turn;

pub use approver::{
    ApprovalDecision, ApprovalPrompt, Approver, DenyingApprover, RecordingApprover,
};
// Re-exported so a caller building an `Agent` (Task 10: `server`, per core spec §3.2's
// "Providers"/"Tool operations" seams — "supplied by server/config") never needs its own direct
// dependency on `providers`/`tools`: `crates/server` (and `crates/cli`) are only allowed to
// depend on `core`/`protocol`/`events` (`scripts/check_boundaries.py`'s `ALLOWED` map), yet
// `Agent::new`'s signature is spelled in terms of these exact types. `core` is the one crate
// already permitted to depend on both, so it is the one crate that can honestly re-export them.
pub use bash::{Command, commands_invoked};
pub use compaction::{
    CompactionHooks, CompactionOutcome, CompactionUnavailable, Cut, NoHooks, PassRequest,
    PruneReport, Readiness, SummaryBreaker, TokenHistory, bytes_per_token, choose_cut,
    deficit_tokens, pass, prune, readiness, should_compact, summarize,
};
pub use config::SessionConfig;
pub use controls::{ControlEvent, NoControls, TurnControls};
pub use discovery::{
    DiscoveredSource, Discovery, OLLAMA_BASE_URL, discover, discover_config, discovery_transport,
};
pub use eviction::{estimate_tokens, record_result};
pub use hephaestus_providers::{
    CacheObservation, PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream,
    RequestParams, ShapedRequest, ShapingDiagnostics, Transport, Usage,
};
pub use hephaestus_tools::{FsOperations, LocalFsOperations, Tool, catalog};
pub use ingredients::{
    AgentConfig, Dialect, ProviderProfile, Timeouts, build_agent_parts, resolve_profile,
};
pub use instructions::{ReadOutcome, ResolvedRoot, Root, RootChain, read_text, resolve_for_cwd};
pub use orchestrator::{GateOutcome, gate};
pub use policy::{AllowlistPolicy, Policy, PolicyDecision};
pub use prompt::{
    HARNESS_IDENTITY, SUMMARIZER_PROMPT, assemble_system_prompt, read_project_instructions,
};
pub use recovery::{
    CONTEXT_OVERFLOW_ABORT_DETAIL, backoff, is_empty_response, recovery_for, void_batch,
};
pub use sandboxed::{SandboxedExec, is_runner_failure};
pub use session::author_preamble;
pub use sink::{Clock, EventSink, FixedClock, MemorySink, SinkError, StorageFailure, SystemClock};
pub use skills::frontmatter::{Frontmatter, parse as parse_frontmatter};
// `skills::discover` is deliberately NOT flattened into this top-level re-export list: it would
// collide with `discovery::discover` (provider discovery, above) in the value namespace. Reach
// it as `hephaestus_core::skills::discover` — `pub mod skills;` already makes that path public,
// and `skills::mod.rs`'s own `pub use discover::discover;` is what makes `skills::discover` (as
// opposed to `skills::discover::discover`) the spelling.
pub use skills::{
    Expansion, ScannedRoot, Skill, SkillIndex, SkillRoot, SkillSkipped, SkipReason, expand,
    reason_label, render_catalog,
};
pub use steering::{STEERED_AWAY_MESSAGE, SteeringQueues};
pub use step::{StepError, StepOutcome, run_step, speculation_safe};
pub use turn::{Agent, TurnError};
