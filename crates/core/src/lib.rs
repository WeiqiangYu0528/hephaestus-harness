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

pub mod config;
pub mod prompt;
pub mod session;
pub mod sink;

pub use config::SessionConfig;
pub use prompt::{HARNESS_IDENTITY, assemble_system_prompt, read_project_instructions};
pub use session::author_preamble;
pub use sink::{Clock, EventSink, FixedClock, MemorySink, SinkError, StorageFailure, SystemClock};
