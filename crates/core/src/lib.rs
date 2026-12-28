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
pub mod bash_approvals;
pub mod compaction;
pub mod config;
mod containment;
pub mod controls;
pub mod delegate;
pub mod discovery;
pub mod dispatch;
pub mod eviction;
pub mod hooks;
pub mod ingredients;
pub mod instructions;
pub mod mcp_approvals;
pub mod mcp_catalog;
pub mod mode_prelude;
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
pub mod task_tool;
pub mod turn;
pub mod web_approvals;

pub use approver::{
    ApprovalDecision, ApprovalPrompt, Approver, DenyingApprover, RecordingApprover,
};
// Re-exported so a caller building an `Agent` (Task 10: `server`, per core spec §3.2's
// "Providers"/"Tool operations" seams — "supplied by server/config") never needs its own direct
// dependency on `providers`/`tools`: `crates/server` (and `crates/cli`) are only allowed to
// depend on `core`/`protocol`/`events` (`scripts/check_boundaries.py`'s `ALLOWED` map), yet
// `Agent::new`'s signature is spelled in terms of these exact types. `core` is the one crate
// already permitted to depend on both, so it is the one crate that can honestly re-export them.
pub use bash::{Command, approval_prefix, commands_invoked};
pub use bash_approvals::BashApprovals;
pub use compaction::{
    CompactionHooks, CompactionOutcome, CompactionUnavailable, Cut, NoHooks, PassRequest,
    PruneReport, Readiness, SummaryBreaker, TokenHistory, bytes_per_token, choose_cut,
    deficit_tokens, pass, prune, readiness, should_compact, summarize,
};
pub use config::SessionConfig;
pub use controls::{ControlEvent, NoControls, TurnControls};
pub use delegate::{Delegate, DelegateRefusal, DelegateRequest, DelegateResult, NoDelegate};
pub use discovery::{
    DiscoveredSource, Discovery, OLLAMA_BASE_URL, discover, discover_config, discovery_transport,
};
pub use eviction::{estimate_tokens, record_result};
pub use hephaestus_providers::{
    CacheObservation, PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream,
    RequestParams, ShapedRequest, ShapingDiagnostics, Transport, TurnInterrupt, Usage, digest_json,
    local_ollama_loaded, warm_local_ollama,
};
pub use hooks::{HookNarrowing, NoToolHooks, ToolHooks};
// mcp-plan.md Task 11 (subagents.md §8.4(a), Global Constraint 24): `catalog_with`/
// `CatalogFeatures` join `catalog` on this line rather than staying tools-internal — the ONE
// read site for a session's tool list is `AgentIngredients::catalog()` (`server`), and that
// method's `LiveIngredients` override needs the config-gated builder to answer with, exactly
// as it already needed the unconditional `catalog()` above. `CallOutcome`/`Roster`/
// `ServerEntry`/`ToolEntry` join the same line for the identical reason one level down:
// `server`'s `McpOperations` impl (`crates/server/src/mcp_ops.rs`, mcp-plan.md Task 11) must
// construct and return these exact types — the trait's own associated shapes — and `tools`
// does not re-export a second, `server`-facing copy of them any more than it does of
// `catalog_with`. Server may not depend on `tools` directly (`ALLOWED["server"]` names `core`,
// not `tools`), so `core` — already permitted to depend on both — is the one crate that can
// honestly re-export any of this, the same argument this block's own comment already makes
// for every symbol on it.
//
// webfetch-plan.md Task 8: `WebOperations`, `NoWeb` and the five outcome types (`WebOutcome`,
// `WebPage`, `WebStatus`, `WebRefusal`, `WebFailure`) join the same line for the same reason —
// `server`'s `WebOperations` impl (`crates/server/src/web_ops.rs`, Task 11) must construct and
// return these exact types, and `server` may not depend on `tools` directly. `SearchOutcome` and
// `SearchHit` (docs/design/websearch.md, user rulings 2026-10-03) are what its `search` returns.
//
// The T3a brief (2026-10-06): the user seam — `UserOperations`, `NoUser`, the `Question` and
// `Answer` types and `AskOutcome` — joins the same line for the same reason: `server`'s
// `ThreadedUser` must construct and return these exact types, and `server` may not depend on
// `tools` directly. `ASK_USER_TOOL_NAME` rides with them so `server` leaves the tool out of a
// child's tool list by the one constant, not a copy of the string.
pub use hephaestus_tools::ops::{DirEntry, FileMeta};
pub use hephaestus_tools::{
    ASK_USER_TOOL_NAME, Answer, AskOutcome, CallOutcome, CatalogFeatures, FsOperations,
    LocalFsOperations, McpOperations, NoMcpServers, NoUser, NoWeb, Question, QuestionOption,
    Roster, SearchHit, SearchOutcome, ServerEntry, Tool, ToolEntry, UserOperations, WebFailure,
    WebOperations, WebOutcome, WebPage, WebRefusal, WebStatus, catalog, catalog_with,
};
pub use ingredients::{
    AgentConfig, Dialect, ProviderProfile, Timeouts, build_agent_parts, resolve_profile,
};
pub use instructions::{
    ReadOutcome, ResolvedRoot, Root, RootChain, read_memory, read_text, resolve_for_cwd,
};
pub use mcp_approvals::{McpApproval, McpApprovals};
// docs/design/mcp.md §15.2: the `<available_mcp_tools>` block `server` renders into a session's
// first-turn prelude — `render_catalog`'s sibling, re-exported on the same terms.
pub use hephaestus_tools::ops::ExecStatus;
pub use mcp_catalog::{
    MCP_CATALOG_OPEN_TAG, McpCatalogServer, McpCatalogState, render_mcp_catalog,
};
pub use mode_prelude::{MODE_PRELUDE_ASK, MODE_PRELUDE_PLAN, mode_prelude, mode_prelude_needed};
pub use orchestrator::{GateOutcome, gate};
pub use policy::{
    AllowlistPolicy, BASH_TOOL_NAME, MUTATING_TOOLS, ModePolicy, PLAN_SAFE_COMMANDS, Policy,
    PolicyDecision, WEBFETCH_TOOL_NAME, WEBSEARCH_TOOL_NAME, auto_mode_enforcement,
    auto_mode_unavailable_reason, plan_denial, plan_fetch_denial, plan_safe_bash,
    plan_search_denial,
};
pub use prompt::{
    HARNESS_IDENTITY, PromptLayers, SUMMARIZER_PROMPT, assemble_system_prompt,
    assemble_system_prompt_layered, read_project_instructions,
};
pub use recovery::{
    CONTEXT_OVERFLOW_ABORT_DETAIL, backoff, is_empty_response, recovery_for, void_batch,
};
pub use sandboxed::{
    ExecObserver, SandboxedExec, compare_check, is_runner_failure, session_sandbox_policy,
};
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
pub use task_tool::{INJECTION_FRAMING, TaskTool};
pub use turn::{Agent, PreludeInjection, TurnError};
pub use web_approvals::{WEBSEARCH_APPROVAL_SUMMARY, WebApproval, WebApprovals};
