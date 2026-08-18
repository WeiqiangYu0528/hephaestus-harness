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
pub mod config;
pub mod dispatch;
pub mod eviction;
pub mod orchestrator;
pub mod policy;
pub mod prompt;
pub mod recovery;
pub mod sandboxed;
pub mod session;
pub mod sink;
pub mod steering;
pub mod step;
pub mod turn;

pub use approver::{ApprovalDecision, ApprovalPrompt, Approver, RecordingApprover};
pub use bash::{Command, commands_invoked};
pub use config::SessionConfig;
pub use eviction::{estimate_tokens, record_result};
pub use orchestrator::{GateOutcome, gate};
pub use policy::{AllowlistPolicy, Policy, PolicyDecision};
pub use prompt::{HARNESS_IDENTITY, assemble_system_prompt, read_project_instructions};
pub use recovery::{
    CONTEXT_OVERFLOW_ABORT_DETAIL, backoff, is_empty_response, recovery_for, void_batch,
};
pub use sandboxed::{SandboxedExec, is_runner_failure};
pub use session::author_preamble;
pub use sink::{Clock, EventSink, FixedClock, MemorySink, SinkError, StorageFailure, SystemClock};
pub use steering::{STEERED_AWAY_MESSAGE, SteeringQueues, skip_unstarted};
pub use step::{StepError, StepOutcome, run_step, speculation_safe};
pub use turn::{Agent, TurnError};
