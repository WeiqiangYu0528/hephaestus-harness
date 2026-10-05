//! The `McpOperations` adapter over a live `hephaestus_mcp::pool::Pool` (mcp-plan.md Task 11,
//! docs/design/mcp.md §1.1, §2.5, §5.1).
//!
//! This is the crate's `sandboxed.rs`: `crates/core::sandboxed::SandboxedExec` is the only
//! place `hephaestus_sandbox`'s types become `hephaestus_tools`' types, and this module is the
//! identical shape one boundary over — the only place `hephaestus_mcp`'s types become
//! `hephaestus_tools`' types. [`map_server_entry`]/[`map_tool_entry`]/[`map_call_result`] are
//! written as full struct/enum destructures with **no `_` arm**: a field or a variant added to
//! either crate's shape is a compile error here, not a silently-dropped value.
//!
//! `hephaestus_events::McpStatus` itself needs no mapping at all — both `mcp::pool::ServerEntry`
//! and `hephaestus_tools::ServerEntry` carry the identical `events::McpStatus` type (mcp.md
//! §1.1's anti-duplication argument, `EXTERNAL`/`ALLOWED` comments in
//! `scripts/check_boundaries.py`), so it passes through by identity; this module's own
//! `mcp_status_census_is_exhaustive_and_passes_through_unchanged` test still pins that fact
//! against all nine variants, by name, with no `_` arm, so a tenth variant fails to compile
//! here before it could pass through unnoticed.

use std::sync::Arc;
use std::time::Duration;

use hephaestus_core::{CallOutcome, McpOperations, Roster, ServerEntry, ToolEntry};
use hephaestus_mcp::pool::Pool;

/// Wraps `Arc<mcp::Pool>` behind `hephaestus_tools::McpOperations` — the seam `core::Agent`
/// dispatches `mcp_search`/`mcp_call` through (`Agent::set_mcp`). `&self`-only, mirroring
/// `Pool::roster`/`Pool::call`'s own signature: any interior mutability lives in `Pool` itself,
/// never added here.
///
/// **concurrent-turns-plan.md Task 1's audit #1 — is a concurrent `mcp_call` against one stdio
/// child serialized correctly, or is there a race? Answer: mostly yes, with one confirmed,
/// filed TOCTOU gap.** Read against `hephaestus_mcp::pool::Pool` (`crates/mcp/src/pool.rs`) as
/// it stands today:
///
/// - **The protocol-corruption question is answered yes.** `Pool`'s only interior mutability is
///   one `connections: Mutex<BTreeMap<String, Connection>>` guarding *every* server, not one
///   mutex per server. `Pool::touch` (used by both `roster` and `call`'s ensure-a-connection
///   path) holds that single guard for its ENTIRE body, including the blocking
///   `list_tools_on`/`connect` round trip, and `Pool::call`'s own use-phase holds the guard
///   across `call_on`'s blocking write-then-read on the child's stdin/stdout too. So two
///   concurrent `mcp_call`s — even against *different* configured servers — cannot interleave
///   writes onto one child's stdio stream: the whole pool serializes behind one lock for the
///   duration of each in-flight call. That is coarser than it needs to be (a call to server A
///   blocks a call to server B for up to `call`'s own `timeout`, priced but not fixed here —
///   see `docs/design/concurrent-turns.md` §2.4's "N turns means N provider connections… and N
///   sandboxed `bash` children", the same shape of cost), but it is not a race.
/// - **There IS a real, narrow TOCTOU race, filed as a gap rather than fixed.**
///   `Pool::call` (`crates/mcp/src/pool.rs`, `fn call`) checks `connections.contains_key(server)`
///   under one lock acquisition, `drop`s the guard, calls `self.touch(..)` (a SECOND, separate
///   acquisition) to ensure a live connection when absent, and THEN re-acquires the lock a
///   THIRD time to fetch the connection and run `call_on`. Between the second and third
///   acquisitions the lock is not held at all, so a concurrent caller against the SAME server
///   can observe the connection die (`call_on` failing further down its own body) and
///   `connections.remove(server)` it before this thread's third acquisition runs — at which
///   point `connections.get_mut(server).expect("just ensured a live connection is present")`
///   **panics** instead of returning a typed `McpStatus`/`CallOutcome`. This is unreachable
///   today (`server` runs exactly one turn at a time, so at most one `mcp_call` is ever in
///   flight), which is exactly why it was never observed. **Trigger to close it:**
///   concurrent-turns-plan.md Task 3 onward, the first time two turn-runner threads can each
///   call `mcp_call` against the same configured MCP server close enough in time that one's
///   ensure-phase (`touch`) and use-phase (`get_mut().expect(..)`) straddle the other's
///   `connections.remove` — the fix belongs to whichever task first makes that interleaving
///   reachable, and is a `mcp` crate change (hold one lock across `Pool::call`'s whole
///   ensure-then-use sequence, mirroring `touch`'s own discipline, or replace the `.expect()`
///   with a one-shot retry), not a `server`-crate one — `McpAdapter` itself adds no mutable
///   state of its own and has nothing to fix on this side of the seam.
pub struct McpAdapter {
    pool: Arc<Pool>,
}

impl McpAdapter {
    /// Wraps `pool`. Spawns and contacts nothing on its own — construction is exactly as lazy
    /// as `Pool::new`'s own (mcp.md §5.1).
    #[must_use]
    pub fn new(pool: Arc<Pool>) -> Self {
        McpAdapter { pool }
    }
}

impl McpOperations for McpAdapter {
    fn roster(&self, filter: Option<&str>) -> Roster {
        map_roster(self.pool.roster(filter))
    }

    fn call(
        &self,
        server: &str,
        tool: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> CallOutcome {
        map_call_result(self.pool.call(server, tool, args, timeout))
    }
}

/// `mcp::pool::Roster` -> `tools::Roster`, field for field.
fn map_roster(roster: hephaestus_mcp::pool::Roster) -> Roster {
    let hephaestus_mcp::pool::Roster { servers } = roster;
    Roster {
        servers: servers.into_iter().map(map_server_entry).collect(),
    }
}

/// `mcp::pool::ServerEntry` -> `tools::ServerEntry`. Full struct destructure, no `..` — a field
/// added to either side fails to compile here rather than silently vanishing. `status` passes
/// through by identity (this module's own doc comment); `tools` recurses into
/// [`map_tool_entry`].
fn map_server_entry(entry: hephaestus_mcp::pool::ServerEntry) -> ServerEntry {
    let hephaestus_mcp::pool::ServerEntry {
        name,
        status,
        tools,
    } = entry;
    ServerEntry {
        name,
        status,
        tools: tools.into_iter().map(map_tool_entry).collect(),
    }
}

/// `mcp::pool::ToolEntry` -> `tools::ToolEntry`. `tools::ToolEntry::description` is a plain
/// `String` (never `Option`, mcp-plan.md Task 8's own choice) — an absent server-side
/// description becomes an empty string, never an invented one (mcp.md §2.6): this is the one
/// place that presence tag is deliberately dropped, and it is dropped in the direction that
/// loses no information a caller could act on (`mcp_search`'s own renderer already treats an
/// absent and an empty description identically, tools-crate.md's rendering rule).
fn map_tool_entry(entry: hephaestus_mcp::pool::ToolEntry) -> ToolEntry {
    let hephaestus_mcp::pool::ToolEntry {
        name,
        description,
        input_schema,
    } = entry;
    ToolEntry {
        name,
        description: description.unwrap_or_default(),
        input_schema,
    }
}

/// `mcp::pool::CallResult` (`Result<jsonrpc::CallToolResult, McpStatus>`) -> `tools::CallOutcome`.
/// Two arms, no `_`: a third `Result` variant does not exist for this to miss, but the compiler
/// still checks both named ones explicitly rather than folding through a wildcard.
fn map_call_result(result: hephaestus_mcp::pool::CallResult) -> CallOutcome {
    match result {
        Ok(hephaestus_mcp::jsonrpc::CallToolResult { content, is_error }) => CallOutcome::Ok {
            // mcp.md §7: `structuredContent` is deferred, so the whole of what a caller gets is
            // the content re-rendered as its own JSON text — the same choice
            // `jsonrpc::CallToolResult`'s own doc comment already states for this field.
            content: content.to_string(),
            is_error,
        },
        Err(status) => CallOutcome::Failed(status),
    }
}

/// Wraps another [`McpOperations`] implementation and additionally records the name of every
/// server a `roster`/`call` touched, PLUS the last `ServerEntry` any `roster` call actually
/// returned for it — the per-turn bookkeeping `dispatch_submit_turn` needs (mcp-plan.md Task
/// 14, docs/design/mcp.md §6.3/§8) to know which servers to consider for
/// `JournalEvent::McpServerObserved`, and what to say about each, once `agent.run_turn`
/// returns. Built fresh per turn (`crate::dispatch::Server::dispatch_submit_turn` constructs
/// one beside `mcp_handle`, the SAME per-turn-construction shape `PinningPolicy` already uses)
/// and wired into `Agent` via `Agent::set_mcp` in place of the bare adapter — never shared
/// across sessions or turns, so neither field can ever mix two turns' worth of observations.
/// `&self`-only, like `McpAdapter` itself: the interior mutability lives in the two fields that
/// need it.
///
/// **Why `entries` exists at all, and why it is filled here and nowhere later:** mcp-plan.md
/// Global Constraint 9 (core's Global Constraint 18, restated) — *"every MCP round trip
/// happens inside a `Tool::execute` that `core::step` dispatched after `orchestrator::gate`
/// returned `Proceed`"* — is unweakened by this task. `dispatch_submit_turn`'s post-turn append
/// runs strictly AFTER `agent.run_turn` has already returned: no `Tool::execute` is on the
/// stack there, so it may not itself call `Pool::roster`/`Pool::call` (directly or through
/// `PinStore`) to learn a server's live status and tools — that would be a second, un-gated MCP
/// round trip with no entry in CLAUDE.md's dispatch-thread IO exceptions list, and mcp-plan.md
/// Global Constraint 7 revised that list to gain exactly one entry for this whole plan (Task
/// 17's pool IO, scoped to inside a `Tool::execute`), not two. Capturing each `roster` call's
/// own `ServerEntry` HERE — inside `mcp_search`'s own gated `Tool::execute`, the one place this
/// data is legitimately being fetched anyway — is what lets the post-turn code answer honestly
/// with zero IO of its own.
pub struct ObservingMcp<'a> {
    inner: &'a dyn McpOperations,
    /// Every server name `roster`/`call` touched since construction. A `BTreeSet`, never a
    /// `HashSet` (CLAUDE.md's determinism rule) — `touched()` below hands back a sorted,
    /// reproducible list rather than one whose order depends on hashing.
    touched: std::sync::Mutex<std::collections::BTreeSet<String>>,
    /// The last `ServerEntry` a `roster` call actually returned for each server it named, keyed
    /// by name — see this struct's own doc comment for why. `call()` does NOT populate this (a
    /// `tools/call` response carries no roster): a server touched only via `mcp_call` this turn
    /// has no entry here, which `dispatch_submit_turn`'s post-turn loop treats as a recorded
    /// gap (that server is observed the next time a `roster` call — i.e. `mcp_search` — touches
    /// it), never as a reason to fetch one itself. A `BTreeMap`, for the same determinism reason
    /// `touched` is a `BTreeSet`.
    ///
    /// **`Arc`-wrapped, not a bare `Mutex`, since mcp-plan.md Task 16's own finding** —
    /// `crate::mcp_pins::TurnScopedApprovals` (`AllowlistPolicy::with_mcp_approvals`'s own
    /// per-turn wrapper, wired in `crate::dispatch::Server::dispatch_submit_turn`) needs to read
    /// the SAME map an in-flight `mcp_search` is still populating, from `Policy::decide` calls
    /// that run on the identical stack, interleaved with this turn's own tool dispatch — see
    /// [`Self::entries_handle`]'s own doc.
    entries: Arc<std::sync::Mutex<std::collections::BTreeMap<String, ServerEntry>>>,
}

impl<'a> ObservingMcp<'a> {
    /// Wraps `inner`. Spawns and contacts nothing on its own — construction is exactly as lazy
    /// as `McpAdapter::new`'s own (mcp.md §5.1), and both `touched` and `entries` start empty.
    #[must_use]
    pub fn new(inner: &'a dyn McpOperations) -> Self {
        ObservingMcp {
            inner,
            touched: std::sync::Mutex::new(std::collections::BTreeSet::new()),
            entries: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        }
    }

    /// Every server name a `roster`/`call` touched since construction, sorted (never a
    /// `HashSet`'s iteration order) — read once, after `agent.run_turn` returns, so
    /// `dispatch_submit_turn` knows exactly which servers to consider observing.
    #[must_use]
    pub fn touched(&self) -> Vec<String> {
        self.touched
            .lock()
            .expect("touched-server mutex poisoned")
            .iter()
            .cloned()
            .collect()
    }

    /// The `ServerEntry` a `roster` call most recently returned for `server`, if any `roster`
    /// call named it since construction — `None` when `server` was only ever touched via
    /// `call`, or not touched at all. See the `entries` field's own doc for why this is a
    /// lookup into already-captured data rather than a fresh live call.
    #[must_use]
    pub fn entry(&self, server: &str) -> Option<ServerEntry> {
        self.entries
            .lock()
            .expect("observed-entry mutex poisoned")
            .get(server)
            .cloned()
    }

    /// Every `ServerEntry` a `roster` call returned during this turn — the last one for each
    /// server, in name order. What `McpLive::observed` takes after the turn to keep the daemon's
    /// roster cache (docs/design/mcp.md §15.1) in step with what the model was actually shown:
    /// like the post-turn `McpServerObserved` loop it needs no MCP round trip, since these were
    /// fetched inside `mcp_search`'s own gated `Tool::execute`. Empty when no `roster` call ran.
    #[must_use]
    pub fn rostered(&self) -> Vec<ServerEntry> {
        self.entries
            .lock()
            .expect("observed-entry mutex poisoned")
            .values()
            .cloned()
            .collect()
    }

    /// A cheap `Arc` clone of the SAME shared entries map [`Self::entry`] reads from — the seam
    /// `crate::mcp_pins::TurnScopedApprovals` needs (mcp-plan.md Global Constraint 9/18, Task
    /// 16's own finding: `AllowlistPolicy::decide` must never itself connect to the live `Pool`
    /// to answer an `mcp_call`'s tool-level pin question, so it instead reads whatever THIS
    /// TURN's own `mcp_search` already recorded here). `crate::dispatch::Server::
    /// dispatch_submit_turn` calls this once, right after constructing `self`, and hands the
    /// clone to `TurnScopedApprovals::new` — a second recording mechanism was deliberately not
    /// built; both readers share the one map this struct's `roster` already populates.
    #[must_use]
    pub fn entries_handle(
        &self,
    ) -> Arc<std::sync::Mutex<std::collections::BTreeMap<String, ServerEntry>>> {
        Arc::clone(&self.entries)
    }
}

impl McpOperations for ObservingMcp<'_> {
    fn roster(&self, filter: Option<&str>) -> Roster {
        let roster = self.inner.roster(filter);
        let mut touched = self.touched.lock().expect("touched-server mutex poisoned");
        let mut entries = self.entries.lock().expect("observed-entry mutex poisoned");
        for entry in &roster.servers {
            touched.insert(entry.name.clone());
            entries.insert(entry.name.clone(), entry.clone());
        }
        roster
    }

    fn call(
        &self,
        server: &str,
        tool: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> CallOutcome {
        self.touched
            .lock()
            .expect("touched-server mutex poisoned")
            .insert(server.to_string());
        self.inner.call(server, tool, args, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::{McpFingerprint, McpStage, McpStatus};

    fn tool(name: &str) -> hephaestus_mcp::pool::ToolEntry {
        hephaestus_mcp::pool::ToolEntry {
            name: name.to_string(),
            description: Some("does a thing".to_string()),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    // ---- map_server_entry/map_tool_entry: field for field ----

    #[test]
    fn server_entry_maps_field_for_field() {
        let entry = hephaestus_mcp::pool::ServerEntry {
            name: "docs".to_string(),
            status: McpStatus::Ready {
                tools: 1,
                server_name: "docs-server".to_string(),
                server_version: "1.0".to_string(),
            },
            tools: vec![tool("search")],
        };
        let mapped = map_server_entry(entry);
        assert_eq!(mapped.name, "docs");
        assert_eq!(
            mapped.status,
            McpStatus::Ready {
                tools: 1,
                server_name: "docs-server".to_string(),
                server_version: "1.0".to_string(),
            }
        );
        assert_eq!(mapped.tools.len(), 1);
        assert_eq!(mapped.tools[0].name, "search");
        assert_eq!(mapped.tools[0].description, "does a thing");
    }

    #[test]
    fn tool_entry_with_no_description_maps_to_an_empty_string_not_an_invented_one() {
        let entry = hephaestus_mcp::pool::ToolEntry {
            name: "search".to_string(),
            description: None,
            input_schema: serde_json::json!({}),
        };
        assert_eq!(map_tool_entry(entry).description, "");
    }

    // ---- every McpStatus variant passes through map_server_entry unchanged, exhaustively,
    // no `_` arm: a tenth variant fails to compile here before it could pass through
    // unnoticed ----

    #[test]
    fn mcp_status_census_is_exhaustive_and_passes_through_unchanged() {
        let samples: Vec<McpStatus> = vec![
            McpStatus::Ready {
                tools: 2,
                server_name: "s".to_string(),
                server_version: "1".to_string(),
            },
            McpStatus::NotConfigured,
            McpStatus::Disabled {
                reason: "r".to_string(),
            },
            McpStatus::NotApproved {
                fingerprint: McpFingerprint::new("fp"),
            },
            McpStatus::Unreachable {
                detail: "d".to_string(),
            },
            McpStatus::HandshakeFailed {
                detail: "d".to_string(),
            },
            McpStatus::UnsupportedTransport {
                detail: "d".to_string(),
            },
            McpStatus::ProtocolError {
                detail: "d".to_string(),
            },
            McpStatus::Timeout {
                stage: McpStage::Spawn,
            },
        ];
        assert_eq!(
            samples.len(),
            9,
            "mcp.md §5.2 names nine McpStatus variants"
        );
        for status in samples {
            // Exhaustive, no `_` arm: adding a tenth `McpStatus` variant fails this match at
            // compile time rather than silently falling through.
            match &status {
                McpStatus::Ready { .. }
                | McpStatus::NotConfigured
                | McpStatus::Disabled { .. }
                | McpStatus::NotApproved { .. }
                | McpStatus::Unreachable { .. }
                | McpStatus::HandshakeFailed { .. }
                | McpStatus::UnsupportedTransport { .. }
                | McpStatus::ProtocolError { .. }
                | McpStatus::Timeout { .. } => {}
            }
            let entry = hephaestus_mcp::pool::ServerEntry {
                name: "s".to_string(),
                status: status.clone(),
                tools: vec![],
            };
            assert_eq!(map_server_entry(entry).status, status);
        }
    }

    // ---- map_call_result: Ok and Err ----

    #[test]
    fn call_result_ok_renders_content_as_json_text() {
        let result: hephaestus_mcp::pool::CallResult =
            Ok(hephaestus_mcp::jsonrpc::CallToolResult {
                content: serde_json::json!([{"type": "text", "text": "5"}]),
                is_error: false,
            });
        match map_call_result(result) {
            CallOutcome::Ok { content, is_error } => {
                assert!(!is_error);
                assert_eq!(content, r#"[{"text":"5","type":"text"}]"#);
            }
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn call_result_ok_carries_the_servers_own_is_error() {
        let result: hephaestus_mcp::pool::CallResult =
            Ok(hephaestus_mcp::jsonrpc::CallToolResult {
                content: serde_json::json!("boom"),
                is_error: true,
            });
        match map_call_result(result) {
            CallOutcome::Ok { is_error, .. } => assert!(is_error),
            other => panic!("expected Ok, got {other:?}"),
        }
    }

    #[test]
    fn call_result_err_maps_to_failed() {
        let result: hephaestus_mcp::pool::CallResult = Err(McpStatus::Unreachable {
            detail: "no such server".to_string(),
        });
        match map_call_result(result) {
            CallOutcome::Failed(McpStatus::Unreachable { detail }) => {
                assert_eq!(detail, "no such server");
            }
            other => panic!("expected Failed(Unreachable), got {other:?}"),
        }
    }

    // ---- McpAdapter itself: roster/call delegate to the wrapped Pool, through the mapping ----

    #[test]
    fn adapter_roster_reports_configured_but_unreachable_server() {
        let mut config = hephaestus_mcp::config::Config {
            servers: std::collections::BTreeMap::new(),
        };
        config.servers.insert(
            "dead".to_string(),
            Err(McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }),
        );
        let pool = Arc::new(Pool::new(config));
        let adapter = McpAdapter::new(pool);
        let roster = adapter.roster(None);
        assert_eq!(roster.servers.len(), 1);
        assert_eq!(roster.servers[0].name, "dead");
        assert_eq!(
            roster.servers[0].status,
            McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }
        );
    }

    #[test]
    fn adapter_call_on_unconfigured_server_is_total() {
        let config = hephaestus_mcp::config::Config {
            servers: std::collections::BTreeMap::new(),
        };
        let pool = Arc::new(Pool::new(config));
        let adapter = McpAdapter::new(pool);
        let outcome = adapter.call(
            "nope",
            "tool",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(matches!(
            outcome,
            CallOutcome::Failed(McpStatus::Unreachable { .. })
        ));
    }

    // ---- ObservingMcp: mcp-plan.md Task 14's per-turn touched-server recorder ----

    fn two_server_config() -> hephaestus_mcp::config::Config {
        let mut servers = std::collections::BTreeMap::new();
        servers.insert(
            "alpha".to_string(),
            Err(McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }),
        );
        servers.insert(
            "beta".to_string(),
            Err(McpStatus::Disabled {
                reason: "no command or url".to_string(),
            }),
        );
        hephaestus_mcp::config::Config { servers }
    }

    #[test]
    fn a_fresh_observing_mcp_has_touched_nothing() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        assert!(observing.touched().is_empty());
        assert_eq!(observing.entry("alpha"), None, "no roster call has run yet");
    }

    #[test]
    fn roster_records_the_name_of_every_server_it_returned() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        let roster = observing.roster(None);
        assert_eq!(
            roster.servers.len(),
            2,
            "the roster call itself still works"
        );
        assert_eq!(
            observing.touched(),
            vec!["alpha".to_string(), "beta".to_string()],
            "both servers the roster returned are recorded, sorted"
        );
    }

    #[test]
    fn roster_records_the_entry_it_returned_for_every_server() {
        // mcp-plan.md Task 14, Global Constraint 9: `entry()` is what lets the post-turn
        // `McpServerObserved` append answer without a second, un-gated MCP round trip of its
        // own — so whatever `roster` legitimately fetched here must be recoverable afterward.
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        let roster = observing.roster(None);
        let alpha_from_roster = roster
            .servers
            .iter()
            .find(|entry| entry.name == "alpha")
            .cloned()
            .expect("alpha is configured");
        assert_eq!(observing.entry("alpha"), Some(alpha_from_roster));
    }

    #[test]
    fn entries_handle_shares_the_same_map_entry_reads_from() {
        // mcp-plan.md Task 16's own finding: `crate::mcp_pins::TurnScopedApprovals` reads
        // through this handle while `roster` is still populating it over the course of the SAME
        // turn — this is the test that pins "shares", not "snapshots".
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        let handle = observing.entries_handle();
        assert!(
            handle.lock().unwrap().is_empty(),
            "nothing has been rostered yet"
        );

        observing.roster(Some("alpha"));

        let alpha_from_entry = observing.entry("alpha").expect("alpha was just rostered");
        assert_eq!(
            handle.lock().unwrap().get("alpha"),
            Some(&alpha_from_entry),
            "the handle taken BEFORE `roster` ran must still see what it wrote"
        );
    }

    #[test]
    fn call_does_not_record_an_entry_for_the_server_it_touched() {
        // `tools/call` carries no roster (this struct's own doc comment) — `call()` records the
        // NAME (`touched()`) but must not invent an `entry()` no live roster call produced.
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        observing.call(
            "alpha",
            "echo",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert_eq!(observing.touched(), vec!["alpha".to_string()]);
        assert_eq!(observing.entry("alpha"), None);
    }

    #[test]
    fn a_filtered_roster_records_only_the_matched_server() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        observing.roster(Some("alpha"));
        assert_eq!(observing.touched(), vec!["alpha".to_string()]);
    }

    #[test]
    fn call_records_its_target_server_even_when_the_call_fails() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        let outcome = observing.call(
            "alpha",
            "echo",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(matches!(outcome, CallOutcome::Failed(_)));
        assert_eq!(observing.touched(), vec!["alpha".to_string()]);
    }

    #[test]
    fn repeated_touches_of_the_same_server_still_record_it_exactly_once() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        observing.roster(Some("alpha"));
        observing.roster(Some("alpha"));
        observing.call(
            "alpha",
            "echo",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert_eq!(observing.touched(), vec!["alpha".to_string()]);
    }

    #[test]
    fn rostered_is_empty_until_a_roster_call_runs_and_ignores_calls() {
        // docs/design/mcp.md §15.1: what `McpLive::observed` takes after a turn. A turn that
        // never called `mcp_search` (or only called `mcp_call`, which returns no roster) hands
        // over nothing.
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        assert!(observing.rostered().is_empty());
        observing.call(
            "alpha",
            "echo",
            serde_json::json!({}),
            Duration::from_secs(1),
        );
        assert!(
            observing.rostered().is_empty(),
            "a tools/call carries no roster"
        );
    }

    #[test]
    fn rostered_is_every_entry_a_roster_call_returned_in_name_order_the_latest_for_each() {
        let pool = Arc::new(Pool::new(two_server_config()));
        let adapter = McpAdapter::new(pool);
        let observing = ObservingMcp::new(&adapter);
        observing.roster(Some("beta"));
        assert_eq!(
            observing
                .rostered()
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["beta"],
            "a filtered roster records only the server it named"
        );
        observing.roster(None);
        observing.roster(Some("alpha"));
        let rostered = observing.rostered();
        assert_eq!(
            rostered
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "beta"],
            "one entry per server, sorted, however many times each was rostered"
        );
        assert_eq!(Some(rostered[0].clone()), observing.entry("alpha"));
        assert_eq!(Some(rostered[1].clone()), observing.entry("beta"));
    }
}
