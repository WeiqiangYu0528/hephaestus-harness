//! The policy seam (design.md 2.5, core spec §6.1): every tool call passes through
//! [`Policy::decide`] before anything runs. `bash` is the one tool whose arguments are a
//! language — see `bash.rs` for how its commands are extracted from the parse tree, never the
//! raw string.
//!
//! Every `Allow` this module grants is decided from a call's parsed STRUCTURE — never from a
//! program's name alone. See `bash.rs`'s module docs and core spec §6.2 for the full ruling
//! (Task 4 review C1–C3/I1): a name-only allowlist is blind to an assignment prefix that rebinds
//! what a name means (`PATH=. cat x`), a write redirection sitting beside an allowlisted program
//! (`echo pwned > src/main.rs`), and an arbitrary executor whose own name is otherwise
//! unremarkable (`env`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use hephaestus_events::ToolCallRef;

use crate::bash::{Command, commands_invoked};
use crate::mcp_approvals::{McpApproval, McpApprovals};

/// Swappable per design.md 2.5. v1 ships `AllowlistPolicy`; the deferred experiments
/// (blast-radius classifier, reviewer model) are alternative impls, not forks of the loop.
pub trait Policy: Send + Sync {
    /// Decide what happens to `call`, about to run in `cwd`.
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision;

    /// Called by `orchestrator::gate` on the `AllowAlways` arm ONLY, strictly after `decide`
    /// (or an `Approver`) already reached `Proceed` (mcp.md §6.5). A defaulted no-op: `decide`'s
    /// RETURN VALUE is the seam (design.md 2.5), and `remember` cannot manufacture a decision —
    /// its return type is `()` — so every existing `impl Policy`, including every test double,
    /// compiles unchanged and behaves exactly as before this method existed. **`AllowlistPolicy`
    /// (this crate, below) never overrides it and never will**: pinning a `remember`ed MCP call
    /// needs a store that can be WRITTEN to, and `McpApprovals` (this module's collaborator,
    /// `mcp_approvals.rs`) only exposes the read side (`status`) — `core` has no seam that opens
    /// or writes a file (Global Constraint 4) and never will, so the write half cannot live here
    /// by construction. It lives one crate up: `crates/server::mcp_pins::PinningPolicy` wraps an
    /// inner `Policy` (`AllowlistPolicy` in production), delegates `decide` to it unchanged, and
    /// overrides ONLY `remember` to persist an `AllowAlways`-shaped pin to the on-disk store
    /// (mcp.md §6.4). This is the intended, permanent split, not a gap: read-side policy in
    /// `core`, write-side persistence in `server`.
    fn remember(&self, _call: &ToolCallRef, _cwd: &Path) {}
}

/// What a `Policy` says about one call.
#[derive(Clone, PartialEq, Debug)]
pub enum PolicyDecision {
    /// Run it.
    Allow,
    /// Ask the operator. `summary` is shown to them, not logged as an error.
    Ask {
        /// Human-readable description of what needs approval and why.
        summary: String,
    },
    /// Never run it. `Deny` never reaches the model as a tool failure — `core` turns it into
    /// `ToolOutcome::Synthetic { reason: Denied, .. }` (core spec §6.1), because the tool did
    /// not run; that mapping belongs to a later task, not to this seam.
    Deny {
        /// Human-readable reason, shown to the operator and (per codex's rule that denials go
        /// to the model) surfaced in the synthetic result.
        reason: String,
    },
}

/// The tool name `Policy::decide` compares against to decide whether to consult the bash
/// grammar at all. Every other tool name is allowed unconditionally by `AllowlistPolicy` —
/// design.md 2.5 makes the ORCHESTRATOR the policy owner, not each tool, but only `bash`'s
/// arguments are a language for it to parse.
const BASH_TOOL_NAME: &str = "bash";

/// `mcp_search`'s tool name (mcp.md §2.5, §6.2). Listing a server's tools is what *spawns the
/// process* — the trust question "should this run at all" is gated exactly like `bash`'s, not
/// waved through as a read.
pub const MCP_SEARCH_TOOL_NAME: &str = "mcp_search";

/// `mcp_call`'s tool name (mcp.md §2.5, §6.2).
pub const MCP_CALL_TOOL_NAME: &str = "mcp_call";

/// The v1 allowlist policy: parses `bash` command lines against a small, structurally-checked
/// allowlist; every other tool is allowed unconditionally — except `mcp_search`/`mcp_call`
/// (mcp.md §6.2), which default to `Ask` exactly as `bash` does, via `mcp_approvals`.
///
/// **`remember` (`impl Policy` below) is left at [`Policy::remember`]'s no-op default and stays
/// that way.** This type owns the read half of MCP approvals (`decide`, over `McpApprovals`'s
/// `status`); the write half — persisting an `AllowAlways` pin so a later `decide` sees it —
/// needs real file IO, which `core` never performs (Global Constraint 4). That half is
/// `crates/server::mcp_pins::PinningPolicy`, which wraps an `AllowlistPolicy`, delegates
/// `decide` straight through, and overrides `remember` to do the write. See
/// [`Policy::remember`]'s own doc for the fuller rationale.
pub struct AllowlistPolicy {
    /// Programs allowlisted regardless of arguments — every one below has no flag capable of
    /// mutating the filesystem or persistent state, so a bare name is sound to allowlist on its
    /// own (this is exactly the property `env`/`rg` do NOT have, see `v1()`).
    allowed: BTreeSet<String>,
    /// Programs allowlisted only for specific, literal, flag-free subcommands (`git`, `cargo`).
    /// A program in this map is NOT also in `allowed` — the whole point is that most of its
    /// surface (`git push --force`, `cargo publish`) is NOT read-mostly, so only the named
    /// subcommands, taken bare, clear the gate.
    subcommands: BTreeMap<String, BTreeSet<String>>,
    /// The MCP pin store (mcp.md §6.2), PRIVATE per Global Constraint 25 of mcp-plan.md —
    /// `AllowlistPolicy` is the only thing that ever consults it, reached only through
    /// `with_mcp_approvals`, never a public field. `None` (every existing construction site —
    /// `v1()` sets it) is the correct default for a build with no approvals wired: `decide`
    /// answers `Ask` for both `MCP_SEARCH_TOOL_NAME` and `MCP_CALL_TOOL_NAME` without ever
    /// calling `status`.
    mcp_approvals: Option<Arc<dyn McpApprovals>>,
}

impl AllowlistPolicy {
    /// The v1 allowlist: read-mostly programs, plus `git`/`cargo` for their read-only
    /// subcommands. Small on purpose — it is the baseline the permission experiments will be
    /// measured against, not a claim to completeness.
    ///
    /// **Drops `rg` and `env` versus the pre-amendment allowlist (Task 4 review I1/C1).** `rg`'s
    /// `--pre <cmd>` flag runs an arbitrary preprocessor before searching — allowlisting `rg` by
    /// name allowlists that preprocessor too, and search is `grep`'s job in this harness, not
    /// `bash`'s, so nothing is lost by dropping it here. `env` is not a program with a bounded
    /// effect at all: with no arguments it prints the environment, but with any it becomes
    /// whatever program follows it (`env rm -rf /`) — there is no flag-independent claim to make
    /// about it the way there is for `cat` or `ls`.
    ///
    /// **`git`/`cargo` gain a subcommand rule instead of staying excluded wholesale.** The
    /// pre-amendment allowlist excluded both because `programs_invoked`'s name-only signature
    /// could not carry per-invocation subcommand information, and approximating it with a
    /// substring scan over the raw arguments would reopen the exact string-matching bypass
    /// class design.md 3.5 exists to close. `commands_invoked` (`bash.rs`) now reports each
    /// command's `args` with the same clean-literal-or-opaque discipline it applies to names, so
    /// `decide` can check `args[0]` structurally: a subcommand is only accepted when it is a
    /// clean literal, is on this program's list below, and is not itself a flag (`args[0]`
    /// does not start with `-`) — closing `git -c core.sshCommand=evil status`, where a global
    /// flag ahead of `status` would otherwise let arbitrary config ride along with a "read-only"
    /// invocation.
    ///
    /// **Drops `hostname`, `date`, and `file` versus the round-1 allowlist (round-2 adversarial
    /// review HIGH finding).** `allowed`'s whole soundness argument is that a bare name can be
    /// trusted with NO argument scrutiny — `decide` never inspects a plain `allowed` program's
    /// flags or positionals the way it inspects a subcommand program's `args[0]`. That argument
    /// is false for a program with even one state-mutating flag or positional, and all three
    /// have one: `hostname NAME` sets the system hostname from a bare positional (no flag at
    /// all); `date -s STRING` / `date --set=STRING` sets the system clock; `file -C`/`--compile`
    /// writes a compiled `.mgc` magic file to disk. None of these fits the git/cargo subcommand
    /// shape either (they are FLAGS or bare positionals, not a first-word subcommand), so the
    /// only sound fix is removal — re-adding any of the three would need either argument
    /// scrutiny this allowlist deliberately doesn't do, or a demonstrated absence of any
    /// mutating form, which none of the three has. Every remaining program below was re-audited
    /// against the same question ("can this mutate state or execute code via ANY flag or bare
    /// positional, with no redirection?") and found to have no such form.
    pub fn v1() -> Self {
        let allowed = [
            "ls", "cat", "pwd", "echo", "true", "false", "head", "tail", "wc", "diff", "grep",
            "whoami", "uname", "printenv",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();

        let subcommands = [
            ("git", ["status", "diff", "log"].as_slice()),
            ("cargo", ["check", "test", "build"].as_slice()),
        ]
        .into_iter()
        .map(|(program, subs)| {
            (
                program.to_string(),
                subs.iter().map(|s| s.to_string()).collect(),
            )
        })
        .collect();

        Self {
            allowed,
            subcommands,
            mcp_approvals: None,
        }
    }

    /// Wires the MCP pin store (mcp.md §6.2, Task 11's on-disk implementor). A builder, not a
    /// `v1()` parameter — every existing `AllowlistPolicy::v1()` call site compiles unchanged
    /// and keeps answering `Ask` for both `MCP_SEARCH_TOOL_NAME` and `MCP_CALL_TOOL_NAME`, which
    /// is the correct default for a build with no approvals wired.
    pub fn with_mcp_approvals(mut self, approvals: Arc<dyn McpApprovals>) -> Self {
        self.mcp_approvals = Some(approvals);
        self
    }

    /// Maps one `McpApproval` to a `PolicyDecision` (mcp.md §6.2's table). Exhaustive, no `_`
    /// arm (Global Constraint 17 of mcp-plan.md): a fourth `McpApproval` variant must be a
    /// compile error here. `Unknown` maps to `Ask`, never `Allow` — the fail-closed row.
    fn mcp_decision(approval: McpApproval) -> PolicyDecision {
        match approval {
            McpApproval::Pinned => PolicyDecision::Allow,
            McpApproval::Unpinned { summary, .. } => PolicyDecision::Ask { summary },
            McpApproval::Unknown { detail } => PolicyDecision::Ask { summary: detail },
        }
    }

    /// `mcp_search`'s decision (mcp.md §6.2's first two rows): `Ask` with no approvals wired at
    /// all; `Ask`, unconditionally, for an unscoped search (no `server` argument) — this policy
    /// has no roster to enumerate "every server it would touch" against, and the ruling's own
    /// headline ("MCP-sourced calls default to `Ask`") makes that the fail-closed answer rather
    /// than an unsound `Allow`; otherwise the named server's own pin status, mapped by
    /// `mcp_decision`.
    fn decide_mcp_search(&self, call: &ToolCallRef) -> PolicyDecision {
        let Some(approvals) = &self.mcp_approvals else {
            return PolicyDecision::Ask {
                summary: "no MCP approvals store is wired for this session".to_string(),
            };
        };
        match call.args.get("server").and_then(|v| v.as_str()) {
            None => PolicyDecision::Ask {
                summary: "mcp_search with no \"server\" filter searches every configured \
                          server; this policy cannot confirm every one is pinned"
                    .to_string(),
            },
            Some(server) => Self::mcp_decision(approvals.status(server, None)),
        }
    }

    /// `mcp_call`'s decision (mcp.md §6.2's third/fourth rows): `Ask` with no approvals wired,
    /// or when the call has no string `server`/`tool` to check; otherwise that `(server, tool)`
    /// pair's own pin status, mapped by `mcp_decision`.
    fn decide_mcp_call(&self, call: &ToolCallRef) -> PolicyDecision {
        let Some(approvals) = &self.mcp_approvals else {
            return PolicyDecision::Ask {
                summary: "no MCP approvals store is wired for this session".to_string(),
            };
        };
        let server = call.args.get("server").and_then(|v| v.as_str());
        let tool = call.args.get("tool").and_then(|v| v.as_str());
        match (server, tool) {
            (Some(server), Some(tool)) => Self::mcp_decision(approvals.status(server, Some(tool))),
            _ => PolicyDecision::Ask {
                summary: "mcp_call has no string \"server\"/\"tool\" argument to check".to_string(),
            },
        }
    }

    /// `true` when `cmd` clears every structural gate: not opaque, no assignment prefix, no
    /// write redirection, and a clean literal name that is either unconditionally allowlisted
    /// or — for a program with a subcommand rule — invoked with a bare, allowlisted subcommand.
    fn command_is_allowed(&self, cmd: &Command) -> bool {
        if cmd.opaque || cmd.has_assignment_prefix || cmd.has_write_redirection {
            return false;
        }
        let Some(name) = &cmd.name else {
            return false;
        };
        match self.subcommands.get(name.as_str()) {
            Some(allowed_subcommands) => match cmd.args.first() {
                Some(first) => {
                    !first.starts_with('-') && allowed_subcommands.contains(first.as_str())
                }
                None => false,
            },
            None => self.allowed.contains(name.as_str()),
        }
    }

    /// A short, human-readable reason `cmd` was rejected, for the `Ask` summary. Checked in the
    /// same order `command_is_allowed` checks them, so the FIRST reason that would flip the
    /// decision is the one reported.
    fn rejection_reason(&self, cmd: &Command) -> String {
        let label = cmd
            .name
            .clone()
            .unwrap_or_else(|| "<unresolved>".to_string());
        if cmd.opaque {
            return format!("{label}: name or an argument is not a resolvable literal");
        }
        if cmd.has_assignment_prefix {
            return format!("{label}: preceded by a variable assignment");
        }
        if cmd.has_write_redirection {
            return format!("{label}: has a write redirection");
        }
        match self.subcommands.get(label.as_str()) {
            Some(allowed_subcommands) => format!(
                "{label}: subcommand must be a bare one of [{}]",
                allowed_subcommands
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None => format!("{label}: not on the v1 allowlist"),
        }
    }
}

impl Policy for AllowlistPolicy {
    fn decide(&self, call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        if call.name == MCP_SEARCH_TOOL_NAME {
            return self.decide_mcp_search(call);
        }
        if call.name == MCP_CALL_TOOL_NAME {
            return self.decide_mcp_call(call);
        }
        if call.name != BASH_TOOL_NAME {
            return PolicyDecision::Allow;
        }

        let Some(command) = call.args.get("command").and_then(|v| v.as_str()) else {
            return PolicyDecision::Ask {
                summary: "bash call has no string \"command\" argument to parse".to_string(),
            };
        };

        match commands_invoked(command) {
            None => PolicyDecision::Ask {
                summary: format!("command does not parse as bash: {command}"),
            },
            Some(commands) => {
                // Mixed command takes the strictest decision: ANY command in the line that
                // fails a structural gate — from a chain, a pipeline, a substitution, anywhere
                // the parser found one — governs the whole line. One clean `git status`
                // alongside one unresolved or write-redirected command is `Ask`, never `Allow`.
                let rejected: Vec<String> = commands
                    .iter()
                    .filter(|cmd| !self.command_is_allowed(cmd))
                    .map(|cmd| self.rejection_reason(cmd))
                    .collect();

                if rejected.is_empty() {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Ask {
                        summary: rejected.join("; "),
                    }
                }
            }
        }
    }
}

/// Wraps any [`Policy`] so nothing behind it can ever reach an `Approver` (subagents.md §5.3).
/// `Allow` and `Deny` pass through untouched; `Ask { summary }` becomes `Deny { reason }`
/// carrying `summary` verbatim, so the model is told exactly what it would have had to ask for.
///
/// Three blockers rule out routing a wrapped call's `Ask` to a human instead (subagents.md
/// §5.2): the control path's turn context captures exactly one session, so a child's approval
/// would be announced under the parent's session id, attributed to a transcript that never
/// contains the call (blocker 1 — identity); the approval broadcast set is computed at the
/// instant the request is raised, and a session a client learned about microseconds earlier may
/// have no subscribers yet, stalling the whole daemon for the approval timeout (blocker 2 —
/// routing, a thirty-minute stall); and every harness in the corpus that delegates work denies
/// rather than asks, with no counterexample that did not first build dedicated plumbing
/// (blocker 3 — precedent).
///
/// `NoAsk` is a decorator, never a replacement (Global Constraint 19, subagents.md §12.1
/// contract 2): it composes with whatever `Policy` it wraps, names no concrete implementor, and
/// never inspects the wrapped policy's type.
pub struct NoAsk(Box<dyn Policy>);

impl NoAsk {
    /// Wrap `policy` so nothing behind it can reach an `Approver`.
    pub fn new(policy: Box<dyn Policy>) -> Self {
        Self(policy)
    }
}

impl Policy for NoAsk {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
        match self.0.decide(call, cwd) {
            PolicyDecision::Allow => PolicyDecision::Allow,
            PolicyDecision::Deny { reason } => PolicyDecision::Deny { reason },
            PolicyDecision::Ask { summary } => PolicyDecision::Deny {
                reason: format!(
                    "would have asked an operator for approval, but nobody can be asked on \
                     behalf of a child session (subagents.md §5.2): {summary}"
                ),
            },
        }
    }

    /// Explicit no-op, not just an inherited default: pins flow down, never up (subagents.md
    /// §12.1). A child session's `AllowAlways` must never let it write into the wrapped
    /// policy's approval store — a pin a subagent earned would otherwise silently widen what
    /// its parent (or a sibling) can do unattended next time, which is exactly the capability
    /// escalation `NoAsk` exists to block (see this type's own doc above).
    fn remember(&self, _call: &ToolCallRef, _cwd: &Path) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::ToolCallId;
    use std::path::PathBuf;

    fn call(name: &str, args: serde_json::Value) -> ToolCallRef {
        ToolCallRef {
            id: ToolCallId::new("t1"),
            slot: 0,
            name: name.to_string(),
            args,
        }
    }

    fn bash_call(command: &str) -> ToolCallRef {
        call("bash", serde_json::json!({ "command": command }))
    }

    fn cwd() -> PathBuf {
        std::env::temp_dir()
    }

    /// Test 4a. An allowlisted program is allowed.
    #[test]
    fn allowlisted_program_is_allowed() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&bash_call("cat notes.txt"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// Test 4b. An unlisted program asks.
    #[test]
    fn unlisted_program_asks() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("rm -rf /"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// Test 5. `git status && rm -rf /` — one unlisted program in a chain governs the whole
    /// line: `Ask`, never `Allow`.
    #[test]
    fn mixed_command_takes_the_strictest_decision() {
        let policy = AllowlistPolicy::v1();
        let decision = policy.decide(&bash_call("git status && rm -rf /"), &cwd());
        assert!(!matches!(decision, PolicyDecision::Allow));
        assert!(matches!(
            decision,
            PolicyDecision::Ask { .. } | PolicyDecision::Deny { .. }
        ));
    }

    /// Test 6. An unbalanced quote never resolves to `Allow`.
    #[test]
    fn unparseable_command_asks() {
        let policy = AllowlistPolicy::v1();
        let decision = policy.decide(&bash_call("cat 'unterminated"), &cwd());
        assert!(!matches!(decision, PolicyDecision::Allow));
        assert!(matches!(decision, PolicyDecision::Ask { .. }));
    }

    /// Test 7. `read`/`grep`/`glob` do not consult the bash grammar at all — even arguments
    /// that would fail to parse as bash (or would parse and find `rm`) are irrelevant, because
    /// the policy never looks at them for a non-`bash` tool.
    #[test]
    fn non_bash_tools_are_allowed() {
        let policy = AllowlistPolicy::v1();
        for name in ["read", "grep", "glob"] {
            let decision = policy.decide(
                &call(name, serde_json::json!({ "command": "rm -rf /'" })),
                &cwd(),
            );
            assert_eq!(
                decision,
                PolicyDecision::Allow,
                "tool {name} was not allowed"
            );
        }
    }

    /// `eval`/`exec` are not on the v1 allowlist, so the fact that `commands_invoked` cannot
    /// see inside their string/argument payload (bash.rs) does not matter for safety: the
    /// gating command itself is unrecognized either way.
    #[test]
    fn eval_and_exec_are_not_allowlisted() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call(r#"eval "rm -rf /""#), &cwd()),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            policy.decide(&bash_call("exec rm -rf /"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// A command invoking only allowlisted programs, chained several ways, is allowed.
    #[test]
    fn multiple_allowlisted_programs_are_allowed() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&bash_call("cat a.txt | wc -l && echo done"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// An empty program set (a comment, blank input) is allowed: nothing external was invoked.
    #[test]
    fn empty_command_is_allowed() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&bash_call("# just a comment"), &cwd()),
            PolicyDecision::Allow
        );
    }

    // ---- The 6 mandated regression tests (architect ruling). RED against current code (each
    // asserts `Ask`, which the pre-fix, name-only policy does NOT produce for these inputs —
    // confirmed failing before the structural fix landed); GREEN once `AllowlistPolicy::decide`
    // is rewritten against `commands_invoked`. ----

    /// Test 8. C1: `env` is dropped from v1 and is not an allowlistable executor regardless.
    #[test]
    fn env_is_not_an_allowlisted_executor() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("env rm -rf /"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// Test 9. C2: an assignment prefix forces `Ask` no matter which allowlisted name follows.
    #[test]
    fn assignment_prefix_forces_ask() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("PATH=. cat x"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            policy.decide(&bash_call("FOO=bar cat x"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// Test 10. C3: a write redirection forces `Ask`; a redirection-free allowlisted line stays
    /// `Allow`; a read/dup redirection alone does NOT force `Ask`.
    #[test]
    fn write_redirection_forces_ask() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("echo pwned > src/main.rs"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
        assert!(matches!(
            policy.decide(&bash_call("echo a >> b"), &cwd()),
            PolicyDecision::Ask { .. }
        ));

        // Read/dup redirection alone does not force Ask on that basis.
        assert_eq!(
            policy.decide(&bash_call("echo x 2>&1"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy.decide(&bash_call("cat < in"), &cwd()),
            PolicyDecision::Allow
        );

        // A redirection-free allowlisted line stays Allow.
        assert_eq!(
            policy.decide(&bash_call("echo hi"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// Test 11. I1: `rg` is dropped from v1, so `--pre`'s arbitrary preprocessor never reaches
    /// `Allow` — via the allowlist gate, not a flag-specific check (there is no flag denylist).
    #[test]
    fn allowlisted_program_with_exec_flag_asks() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("rg --pre /tmp/evil.sh foo"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// Test 12. A global flag ahead of `git`'s subcommand must not be mistaken for the bare
    /// subcommand: `-c core.sshCommand=x` can inject arbitrary config, including a command
    /// hook.
    #[test]
    fn global_flag_before_subcommand_asks() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&bash_call("git -c core.sshCommand=x status"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// Test 13. The subcommand rule's positive case: `git status` and `cargo test` are `Allow`.
    #[test]
    fn bare_subcommand_is_allowed() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&bash_call("git status"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy.decide(&bash_call("cargo test"), &cwd()),
            PolicyDecision::Allow
        );
    }

    // ---- Adversarial self-check (task brief) ----

    #[test]
    fn adversarial_self_check_asks() {
        let policy = AllowlistPolicy::v1();
        for command in [
            "env sh -c 'rm x'",
            "ls; env rm x",
            "PATH=/tmp/evil cat x",
            "cat evil > ~/.zshrc",
            "echo a >> b",
            "git -c x=y status",
            "git${IFS}status",
            "$CMD x",
        ] {
            assert!(
                matches!(
                    policy.decide(&bash_call(command), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "expected Ask for {command:?}"
            );
        }
    }

    #[test]
    fn adversarial_self_check_allows() {
        let policy = AllowlistPolicy::v1();
        for command in [
            "ls",
            "cat f",
            "git status",
            "git diff",
            "cargo test",
            "echo hi",
        ] {
            assert_eq!(
                policy.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow,
                "expected Allow for {command:?}"
            );
        }
    }

    // ---- Round-2 adversarial review findings (reviewed by EXECUTING decide()) ----

    /// CRITICAL 1: `n>&word` is bash's documented synonym for `>word 2>&1` — a truncating write
    /// — whenever `word` is not a digit sequence (or `-`). The reviewer proved this executes:
    /// `echo pwned >& src/main.rs` truncated a real file to "pwned" while `decide()` returned
    /// `Allow`. All four forms below must `Ask`.
    #[test]
    fn dup_operator_with_a_file_operand_forces_ask() {
        let policy = AllowlistPolicy::v1();
        for command in [
            "echo pwned >& src/main.rs",
            "echo pwned >&f",
            "cat a >&out",
            "echo x 1>& out",
        ] {
            assert!(
                matches!(
                    policy.decide(&bash_call(command), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "expected Ask for {command:?}"
            );
        }
    }

    /// The benign `>&` forms (a numeric fd dup, or the close-fd form) must stay `Allow` — the
    /// fix must not turn EVERY `>&` into a blanket `Ask`.
    #[test]
    fn dup_operator_with_an_fd_operand_stays_allowed() {
        let policy = AllowlistPolicy::v1();
        for command in ["echo x >&2", "echo x >& 3", "echo x >&-"] {
            assert_eq!(
                policy.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow,
                "expected Allow for {command:?}"
            );
        }
    }

    /// HIGH 2: an allowlisted program's own flags/positional arguments get zero structural
    /// scrutiny (by design — the allowlist is for programs with NO such flag). `hostname` (sets
    /// the system hostname from a bare positional), `date -s`/`--set=` (sets the system clock),
    /// and `file -C`/`--compile` (writes a compiled magic file) each violate that invariant, so
    /// none of the three may remain in `v1()`'s allowlist.
    #[test]
    fn state_mutating_allowlist_candidates_are_not_allowlisted() {
        let policy = AllowlistPolicy::v1();
        for command in [
            "hostname evil",
            "date -s 2020-01-01",
            "date --set=2020-01-01",
            "file -C -m magic.mgc",
        ] {
            assert!(
                matches!(
                    policy.decide(&bash_call(command), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "expected Ask for {command:?}"
            );
        }
    }

    /// The reviewer's full combined probe set (round 1 + round 2), re-run by EXECUTING the real
    /// `decide()` — not read from the code — as the coordinator required before this fix could
    /// be considered closed. Every finding from both review rounds (C1–C3, I1, the round-2
    /// `>&FILE` write and the `hostname`/`date`/`file` allowlist audit) plus the parser-evasion,
    /// subcommand, and assignment cases are covered together, in one place, so a future change
    /// that reopens any one of them fails a single obviously-named test.
    #[test]
    fn full_adversarial_probe_set_is_correct_by_execution() {
        let policy = AllowlistPolicy::v1();

        let must_ask = [
            // C1 / round-2 state-mutator audit.
            "env rm -rf /",
            "env sh -c 'rm x'",
            "ls; env rm x",
            "hostname evil",
            "date -s 2020-01-01",
            "date --set=2020-01-01",
            "file -C -m magic.mgc",
            // C2: assignment prefix.
            "PATH=. cat x",
            "FOO=bar cat x",
            "PATH=/tmp/evil cat x",
            // C3: write redirection, unconditional operators.
            "echo pwned > src/main.rs",
            "echo a >> b",
            "echo a &> b",
            "echo a &>> b",
            "echo a >| b",
            "cat evil > ~/.zshrc",
            // C3 round 2: `>&` with a non-numeric (filename) operand.
            "echo pwned >& src/main.rs",
            "echo pwned >&f",
            "cat a >&out",
            "echo x 1>& out",
            // I1: rg dropped, so --pre never reaches Allow.
            "rg --pre /tmp/evil.sh foo",
            // Subcommand rule: a global flag ahead of the subcommand.
            "git -c core.sshCommand=x status",
            "git -c x=y status",
            // Parser-evasion (design.md 3.5): none of these resolve to a clean, allowlisted
            // name/subcommand.
            r#"g\it status"#,
            "git${IFS}status",
            r#""rm" -rf /"#,
            "echo hi; rm -rf /",
            "$CMD x",
            // Mixed line: one allowlisted command alongside one that must Ask governs the whole
            // line.
            "cat f && hostname evil",
            "git status && rm -rf /",
        ];
        for command in must_ask {
            assert!(
                matches!(
                    policy.decide(&bash_call(command), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "expected Ask for {command:?}, got {:?}",
                policy.decide(&bash_call(command), &cwd())
            );
        }

        let must_allow = [
            // Bare allowlisted programs.
            "ls",
            "cat f",
            "echo hi",
            // Subcommand rule, positive case.
            "git status",
            "git diff",
            "cargo test",
            // Declaration-only line: zero commands invoked.
            "export PATH=/x",
            // Benign redirection: read/dup forms never force Ask on that basis.
            "echo x 2>&1",
            "cat < in",
            "echo a <& 3",
            "cat <<< foo",
            // Benign `>&` forms (round 2): a numeric fd operand, or the close-fd form.
            "echo x >&2",
            "echo x >& 3",
            "echo x >&-",
        ];
        for command in must_allow {
            assert_eq!(
                policy.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow,
                "expected Allow for {command:?}"
            );
        }
    }

    // ---- NoAsk (subagents-plan Task 2, subagents.md §5.3) ----

    /// A test double that always returns the same decision, regardless of the call — used to
    /// prove `NoAsk` works over ANY `Box<dyn Policy>`, not just `AllowlistPolicy` (Global
    /// Constraint 19).
    struct StubPolicy(PolicyDecision);

    impl Policy for StubPolicy {
        fn decide(&self, _call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
            self.0.clone()
        }
    }

    /// `NoAsk` passes `Allow` through untouched.
    #[test]
    fn no_ask_passes_allow_through() {
        let policy = NoAsk::new(Box::new(StubPolicy(PolicyDecision::Allow)));
        assert_eq!(
            policy.decide(&bash_call("cat f"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// `NoAsk` passes `Deny` through untouched — including the reason text.
    #[test]
    fn no_ask_passes_deny_through() {
        let policy = NoAsk::new(Box::new(StubPolicy(PolicyDecision::Deny {
            reason: "already denied by the wrapped policy".to_string(),
        })));
        assert_eq!(
            policy.decide(&bash_call("cat f"), &cwd()),
            PolicyDecision::Deny {
                reason: "already denied by the wrapped policy".to_string()
            }
        );
    }

    /// `NoAsk` maps `Ask { summary }` to `Deny { reason }`, and `reason` contains `summary`
    /// verbatim as a substring — the wrapping prose may change, but the original text must
    /// survive.
    #[test]
    fn no_ask_maps_ask_to_deny_carrying_the_summary_verbatim() {
        let summary = "bash call has no string \"command\" argument to parse";
        let policy = NoAsk::new(Box::new(StubPolicy(PolicyDecision::Ask {
            summary: summary.to_string(),
        })));
        let decision = policy.decide(&bash_call("cat f"), &cwd());
        match decision {
            PolicyDecision::Deny { reason } => {
                assert!(
                    reason.contains(summary),
                    "reason {reason:?} does not contain the original summary {summary:?}"
                );
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    /// Wrapping twice is idempotent: once `Ask` has been collapsed to `Deny` by the inner
    /// `NoAsk`, an outer `NoAsk` has nothing left to map and passes it through unchanged.
    #[test]
    fn wrapping_twice_is_idempotent() {
        let summary = "unlisted program";
        let make_inner = || {
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: summary.to_string(),
            })) as Box<dyn Policy>
        };

        let once = NoAsk::new(make_inner());
        let twice = NoAsk::new(Box::new(NoAsk::new(make_inner())));

        assert_eq!(
            once.decide(&bash_call("cat f"), &cwd()),
            twice.decide(&bash_call("cat f"), &cwd())
        );
    }

    /// `NoAsk(AllowlistPolicy::v1())` allows `git status` (on the allowlist) and denies
    /// `npm install` (not on the allowlist, so the wrapped policy would `Ask` and `NoAsk` turns
    /// that into `Deny`) — the two ends of subagents.md §5.3's named capability loss.
    #[test]
    fn no_ask_over_allowlist_policy_allows_git_status_and_denies_npm_install() {
        let policy = NoAsk::new(Box::new(AllowlistPolicy::v1()));

        assert_eq!(
            policy.decide(&bash_call("git status"), &cwd()),
            PolicyDecision::Allow
        );
        assert!(matches!(
            policy.decide(&bash_call("npm install"), &cwd()),
            PolicyDecision::Deny { .. }
        ));
    }

    // ---- MCP approvals (mcp-plan.md Task 10, mcp.md §6.2) ----

    fn mcp_call_ref(server: &str, tool: &str) -> ToolCallRef {
        call(
            MCP_CALL_TOOL_NAME,
            serde_json::json!({ "server": server, "tool": tool, "args": {} }),
        )
    }

    /// A test double that answers the same `McpApproval` for every `(server, tool)` pair —
    /// mirrors `FixedPolicy` (orchestrator.rs) and `StubPolicy` above: the fixture proves the
    /// mapping, not any particular store's logic.
    struct FixedMcpApprovals(McpApproval);

    impl McpApprovals for FixedMcpApprovals {
        fn status(&self, _server: &str, _tool: Option<&str>) -> McpApproval {
            self.0.clone()
        }
    }

    /// With no `McpApprovals` wired at all (`AllowlistPolicy::v1()`, every existing
    /// construction site), `mcp_call` asks — the "`AllowlistPolicy` with `None` answers `Ask`
    /// for both names" default the plan requires.
    #[test]
    fn mcp_call_with_no_approvals_asks() {
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&mcp_call_ref("docs", "search"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// With no `McpApprovals` wired, `mcp_search` asks too — the plan's "both names" requirement.
    #[test]
    fn mcp_search_with_no_approvals_asks() {
        let policy = AllowlistPolicy::v1();
        let call = call(
            MCP_SEARCH_TOOL_NAME,
            serde_json::json!({ "query": "", "server": "docs" }),
        );
        assert!(matches!(
            policy.decide(&call, &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// A `Pinned` answer maps to `Allow`.
    #[test]
    fn mcp_call_pinned_allows() {
        let policy = AllowlistPolicy::v1()
            .with_mcp_approvals(Arc::new(FixedMcpApprovals(McpApproval::Pinned)));
        assert_eq!(
            policy.decide(&mcp_call_ref("docs", "search"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// An `Unpinned` answer maps to `Ask`, carrying the store's own summary.
    #[test]
    fn mcp_call_unpinned_asks() {
        let policy = AllowlistPolicy::v1().with_mcp_approvals(Arc::new(FixedMcpApprovals(
            McpApproval::Unpinned {
                summary: "server \"docs\", tool \"search\": not yet approved".to_string(),
                fingerprint: hephaestus_events::McpFingerprint::new("deadbeef"),
            },
        )));
        let decision = policy.decide(&mcp_call_ref("docs", "search"), &cwd());
        match decision {
            PolicyDecision::Ask { summary } => {
                assert!(summary.contains("not yet approved"), "{summary}");
            }
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    /// The fail-closed test, named: `McpApproval::Unknown` maps to `Ask`, never `Allow`. A
    /// future change that maps `Unknown` to `Allow` fails this test by name, not just by
    /// assertion — mcp.md §6.2's own requirement ("a test asserts it by name").
    #[test]
    fn mcp_call_unknown_asks_fail_closed() {
        let policy = AllowlistPolicy::v1().with_mcp_approvals(Arc::new(FixedMcpApprovals(
            McpApproval::Unknown {
                detail: "pin store unreachable".to_string(),
            },
        )));
        assert!(
            !matches!(
                policy.decide(&mcp_call_ref("docs", "search"), &cwd()),
                PolicyDecision::Allow
            ),
            "Unknown must never map to Allow"
        );
        assert!(matches!(
            policy.decide(&mcp_call_ref("docs", "search"), &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `mcp_call` missing its `server`/`tool` arguments asks, even with approvals wired — there
    /// is nothing to check `status` for.
    #[test]
    fn mcp_call_missing_arguments_asks() {
        let policy = AllowlistPolicy::v1()
            .with_mcp_approvals(Arc::new(FixedMcpApprovals(McpApproval::Pinned)));
        let call = call(MCP_CALL_TOOL_NAME, serde_json::json!({}));
        assert!(matches!(
            policy.decide(&call, &cwd()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `bash`'s decisions are byte-identical whether or not `mcp_approvals` is wired — the MCP
    /// branch is consulted only for `MCP_SEARCH_TOOL_NAME`/`MCP_CALL_TOOL_NAME`, never for
    /// `bash`, and never changes what `bash` decides.
    #[test]
    fn bash_decisions_unaffected_by_mcp_approvals() {
        let without = AllowlistPolicy::v1();
        let with = AllowlistPolicy::v1()
            .with_mcp_approvals(Arc::new(FixedMcpApprovals(McpApproval::Pinned)));

        for command in ["git status", "cat f", "rm -rf /", "cargo test"] {
            assert_eq!(
                without.decide(&bash_call(command), &cwd()),
                with.decide(&bash_call(command), &cwd()),
                "bash decision diverged for {command:?} depending on mcp_approvals wiring"
            );
        }
    }

    /// `Policy::remember`'s trait default is a no-op that every existing `impl Policy` inherits
    /// without change — exercised here directly over `AllowlistPolicy`, which does not override
    /// it (see `policy.rs`'s own doc on `Policy::remember`): calling it must not panic and must
    /// not change what a subsequent `decide` returns.
    #[test]
    fn allowlist_policy_remember_is_a_harmless_no_op() {
        let policy = AllowlistPolicy::v1();
        let call = bash_call("git status");
        let before = policy.decide(&call, &cwd());
        policy.remember(&call, &cwd());
        assert_eq!(policy.decide(&call, &cwd()), before);
    }
}
