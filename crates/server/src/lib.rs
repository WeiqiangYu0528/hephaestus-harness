#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Core-as-service: owns the SQLite event log (single writer) and exposes
//! the versioned client protocol (docs/design.md 2.2, 3.1).
//!
//! Internal dependencies: protocol, events. `hephaestus-core` returns once turn execution
//! lands (docs/plans/server-crate-plan.md, Global Constraint 9).

pub mod blob;
mod compaction_map;
pub mod controls;
// subagents-plan.md Task 8: crate-private — `TurnDelegate` is `pub(crate)`, built and consumed
// entirely inside `dispatch_submit_turn` (`crates/server/src/dispatch.rs`); no external caller
// needs to name it, the same visibility `compaction_map` above already has.
mod delegate;
pub mod dispatch;
// hooks-plan.md Task 10 (hooks.md §4.2, §9): `ServerToolHooks` and the two shared
// execution/logging functions every hook point runs through — `pub(crate)` throughout, the
// same visibility `delegate`/`compaction_map` above have, since `dispatch.rs` is this module's
// only external caller and nothing outside this crate needs to name `ServerToolHooks` itself.
mod hooks;
pub mod mcp_ops;
pub mod mcp_pins;
pub mod recovery;
pub mod schema;
pub mod store;
pub mod subscriptions;
pub mod transport;
mod vcs_map;

pub use blob::*;
pub use controls::{APPROVAL_TIMEOUT, ControlInbox, Inbound};
pub use dispatch::LiveIngredients;
pub use dispatch::*;
pub use hephaestus_core::{
    AgentConfig, Dialect, DiscoveredSource, Discovery, ProviderError, ProviderProfile, Timeouts,
    Transport, discover, discover_config, discovery_transport,
};
// mcp-plan.md Task 11 (Global Constraint 5): `server` re-exports `mcp`'s config surface so
// `cli` (Task 12) never names `hephaestus_mcp` directly — the identical reason this file
// re-exports `hephaestus_core`'s discovery surface above rather than making `cli` depend on
// `providers` for it.
pub use hephaestus_mcp::config::{
    Config as McpConfig, ServerSpec as McpServerSpec, load as load_mcp_config,
};
// hooks-plan.md Task 11 (Global Constraint 5): `server` re-exports `hooks`'s config surface so
// `cli` never names `hephaestus_hooks` directly — the identical reason the `mcp` re-export just
// above exists, one subsystem earlier.
pub use hephaestus_hooks::config::{HookConfig, load as load_hooks_config};
pub use mcp_ops::McpAdapter;
pub use mcp_pins::{
    DirectoryReason as McpPinDirectoryReason, PinRecord, PinStore, PinStoreError, PinningPolicy,
};
pub use recovery::*;
pub use schema::*;
pub use store::*;
pub use subscriptions::*;
pub use transport::*;
