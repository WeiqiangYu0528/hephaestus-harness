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
pub mod credentials;
// subagents-plan.md Task 8: crate-private — `TurnDelegate` is `pub(crate)`, built and consumed
// entirely inside `dispatch_submit_turn` (`crates/server/src/dispatch.rs`); no external caller
// needs to name it, the same visibility `compaction_map` above already has.
mod delegate;
pub mod dispatch;
mod progress;
// The fork/rewind brief (2026-10-06): where a fork may cut, plus the small pure helpers
// `session/fork` and `workspace/undoRestore` share — crate-private, the visibility `delegate`/
// `hooks` above have, since `dispatch.rs` is its only caller.
mod fork;
// hooks-plan.md Task 10 (hooks.md §4.2, §9): `ServerToolHooks` and the two shared
// execution/logging functions every hook point runs through — `pub(crate)` throughout, the
// same visibility `delegate`/`compaction_map` above have, since `dispatch.rs` is this module's
// only external caller and nothing outside this crate needs to name `ServerToolHooks` itself.
mod hooks;
// docs/design/mcp.md §14 (Settings-managed servers and live reload): crate-private, the same
// visibility `delegate`/`hooks` above have — `dispatch.rs` is these modules' only caller. What
// crosses the crate boundary is the one type `cli` builds, `McpSource`, re-exported below.
mod mcp_live;
pub mod mcp_ops;
pub mod mcp_pins;
// docs/design/mcp.md §15.1: what the daemon last learned about each server's tools, and the
// background warm-up that learns it — crate-private, the visibility `mcp_live` above has, since
// `McpLive` is its only caller.
mod mcp_roster;
mod mcp_settings;
// The T3a brief (`ask_user`): the MODULE stays crate-private, the visibility `turnsink` above
// has — `AskReply` is `pub` on the TYPE because `controls::Inbound` (`pub`, re-exported below)
// carries it on its `Ask` variant, and a `pub` field may not name a less visible type; nothing
// outside this crate can name `crate::questions::...` or construct one. What crosses the crate
// boundary is the one constant, `QUESTION_TIMEOUT`, re-exported below beside `APPROVAL_TIMEOUT`.
mod questions;
pub mod recovery;
pub mod schema;
pub mod store;
pub mod subscriptions;
pub mod team;
// ui-mac-native-plan.md T1: crate-private, the same visibility `delegate`/`hooks`/`turnsink`
// above have — `dispatch.rs`'s `title_for` is this module's only caller, and nothing outside
// this crate needs to name `crate::title::session_title` or `SESSION_TITLE_MAX_CHARS`
// (`SessionSummary.title` itself, on the wire, is how a client learns the result).
mod title;
pub mod transport;
// concurrent-turns-plan.md Task 2: the MODULE stays crate-private, the same visibility
// `delegate`/`compaction_map` above have — nothing outside this crate ever writes
// `crate::turnsink::...`, since the path itself is unreachable with `mod` (not `pub mod`)
// here. `TurnSink`/`ChannelBlobs` stay `pub(crate)` accordingly: both are consumed entirely by
// `dispatch.rs` and `controls.rs`. `StoreOp`/`StoreReply`/`ApprovalReply`/`ChildSpec` are `pub`
// on the TYPE itself, not on this module path — required because `controls::Inbound` (`pub`,
// re-exported at the crate root) carries a `StoreOp`/`StoreReply` payload on its `Store`
// variant, and `pub enum Inbound { Store(pub(crate) payload) }` is a private-in-public defect
// (clippy's `private_interfaces`: a field of a `pub` item may not be less visible than the
// item). Still unreachable from outside the crate in practice, since the module path is
// private and `ChildSpec`'s own fields stay `pub(crate)` — nothing outside `server` can name
// `crate::turnsink::StoreOp` or construct one, exactly as before this comment's last revision;
// only clippy's bookkeeping about the field's *declared* visibility changed.
mod comparison;
mod turnsink;
mod vcs_map;
mod verification;
// webfetch-plan.md Task 11 (webfetch.md §7.5): `pub`, like `mcp_ops` above — `WebAdapter` is how
// a daemon's `LiveIngredients` reaches the network, and Task 14's end-to-end proof builds the
// production adapter itself, so it has to be nameable from `crates/server/tests/`.
pub mod web_ops;

pub use blob::*;
pub use controls::{APPROVAL_TIMEOUT, ControlInbox, Inbound};
pub use dispatch::LiveIngredients;
pub use dispatch::*;
pub use hephaestus_core::{
    AgentConfig, Dialect, DiscoveredSource, Discovery, ProviderError, ProviderProfile, Timeouts,
    Transport, auto_mode_unavailable_reason, discover, discover_config, discovery_transport,
};
// mcp-plan.md Task 11 (Global Constraint 5): `server` re-exports `mcp`'s config surface so
// `cli` (Task 12) never names `hephaestus_mcp` directly — the identical reason this file
// re-exports `hephaestus_core`'s discovery surface above rather than making `cli` depend on
// `providers` for it.
pub use hephaestus_mcp::config::{
    Config as McpConfig, ServerSpec as McpServerSpec, check_scope_parses as check_mcp_scope_parses,
    load as load_mcp_config,
};
// docs/design/mcp.md §14: where the daemon's MCP configuration is read from, which `cli` builds
// from the values it passes `load_mcp_config` and gives to the ingredients (`with_mcp_source`) —
// the same re-export reason as above: `cli` never names the `mcp` crate.
pub use mcp_live::{McpEnv, McpSource};
// hooks-plan.md Task 11 (Global Constraint 5): `server` re-exports `hooks`'s config surface so
// `cli` never names `hephaestus_hooks` directly — the identical reason the `mcp` re-export just
// above exists, one subsystem earlier.
pub use hephaestus_hooks::config::{HookConfig, load as load_hooks_config};
// webfetch-plan.md Task 11 (webfetch.md §7.5): `server` re-exports `fetch`'s four proxy names so
// that `cli` implements `ProxySource` (Task 12b's `DaemonProxy`) without a `fetch` edge of its own
// — the `AgentConfig` precedent above, one subsystem later: `cli` cannot name `core`, and
// `ALLOWED["cli"]` does not hold `fetch` either (webfetch-plan.md Global Constraint 19: `server`
// and `crates/fetch` receive the proxy only through `ProxySource`, and only `cli` reads the
// environment or runs `scutil`).
pub use hephaestus_fetch::{ProxyEndpoint, ProxySettings, ProxySource, SchemeProxy};
pub use mcp_ops::McpAdapter;
pub use mcp_pins::{
    DirectoryReason as McpPinDirectoryReason, PinRecord, PinStore, PinStoreError, PinningPolicy,
};
pub use questions::QUESTION_TIMEOUT;
pub use recovery::*;
pub use schema::*;
pub use store::*;
pub use subscriptions::*;
pub use transport::*;
// webfetch-plan.md Task 11: `McpAdapter`'s precedent (above) — the production `WebOperations`
// implementation, named at the crate root so Task 14 can build one over a `Fetcher`.
pub use web_ops::WebAdapter;
