//! The MCP approvals seam (docs/design/mcp.md §6.2, mcp-plan.md Task 10): what the pin store
//! says about one `(server, tool?)` pair. `core` defines [`McpApprovals`] so `policy.rs`'s
//! `AllowlistPolicy` can map it to a [`crate::policy::PolicyDecision`]; `server` implements it
//! over the on-disk store (mcp.md §6.4, Task 11). `AllowlistPolicy` is the ONLY thing that maps
//! it — mcp.md §6.2's own doc comment on the trait.
//!
//! **`core` gains no dependency for this.** [`hephaestus_events::McpFingerprint`] is `events`'
//! own type, and `core` already depends on `events` (CLAUDE.md's crate graph) — this module adds
//! no new external or internal edge, just a trait and an enum built from a type `core` already
//! sees.

use hephaestus_events::McpFingerprint;

/// The pin store seam (mcp.md §6.2). `core` never implements this for real — `NoMcpServers`'s
/// analog for "no approvals wired" is `AllowlistPolicy` holding `None` (policy.rs), which answers
/// `Ask` for both MCP tool names without ever calling `status` at all.
pub trait McpApprovals: Send + Sync {
    /// What the store says about `server` (`tool: None`, `mcp_search`'s question about the
    /// server itself) or about one of its tools (`tool: Some(name)`, `mcp_call`'s question).
    fn status(&self, server: &str, tool: Option<&str>) -> McpApproval;
}

/// One answer the pin store can give (mcp.md §6.2's decision table). Exhaustive matches, no `_`
/// arm (Global Constraint 17 of mcp-plan.md): a fourth variant here must be a compile error
/// everywhere this is matched, starting with `AllowlistPolicy::decide`.
#[derive(Clone, PartialEq, Debug)]
pub enum McpApproval {
    /// The fingerprint on file for this pair is pinned — the call may run.
    Pinned,
    /// This pair is not pinned, or its current fingerprint no longer matches the pin on file
    /// (mcp.md §6.3: a server or tool definition that mutated re-asks). Maps to `Ask`, never to
    /// `Allow`.
    Unpinned {
        /// Shown to the operator: the server definition (transport, resolved command/url, args,
        /// and env/header variable *names*, never values) or the call's bounded digest
        /// (mcp.md §6.2's two `Ask` rows).
        summary: String,
        /// What an operator's `AllowAlways` would pin.
        fingerprint: McpFingerprint,
    },
    /// The pin store cannot answer at all for this pair — mcp.md §6.2's last row, "anything the
    /// pin store cannot answer": **fail-closed to `Ask`, never to `Allow`.** `AllowlistPolicy`'s
    /// fail-closed test is named after this variant precisely so a future change that maps it to
    /// `Allow` fails an obviously-named test rather than silently opening the gate.
    Unknown {
        /// Why the store could not answer (e.g. a read failure, or a server/tool this store has
        /// never heard of).
        detail: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `McpApproval` carries no `Ord`/default beyond what's declared — this test exists only so
    /// the module has at least one, exercising `Clone`/`PartialEq`/`Debug` the way every other
    /// `core` vocabulary type's smoke test does.
    #[test]
    fn mcp_approval_variants_are_clone_eq_debug() {
        let pinned = McpApproval::Pinned;
        assert_eq!(pinned.clone(), pinned);

        let unpinned = McpApproval::Unpinned {
            summary: "stdio server \"docs\": command=\"mcp-docs\", args=[]".to_string(),
            fingerprint: McpFingerprint::new("deadbeef"),
        };
        assert_eq!(unpinned.clone(), unpinned);

        let unknown = McpApproval::Unknown {
            detail: "pin store read failed".to_string(),
        };
        assert_eq!(unknown.clone(), unknown);

        assert_ne!(McpApproval::Pinned, unknown);
        let _ = format!("{pinned:?}{unpinned:?}");
    }
}
