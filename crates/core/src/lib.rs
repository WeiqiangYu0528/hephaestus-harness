//! The agent loop and ToolOrchestrator (docs/design.md 2.3-2.5).
//!
//! Overlapped tool execution, steer/follow-up channels, the single
//! approve -> sandbox -> run -> escalate choke point with swappable policy,
//! and the central error/retry taxonomy (4.3): every retry constant cites
//! its motivating incident.
//!
//! Internal dependencies: events, providers, tools, sandbox.
