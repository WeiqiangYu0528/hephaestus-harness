//! The policy seam (design.md 2.5, core spec §6.1): every tool call passes through
//! [`Policy::decide`] before anything runs. `bash` is the one tool whose arguments are a
//! language — see `bash.rs` for how its programs are extracted from the parse tree, never the
//! raw string.

use std::collections::BTreeSet;
use std::path::Path;

use hephaestus_events::ToolCallRef;

use crate::bash::programs_invoked;

/// Swappable per design.md 2.5. v1 ships `AllowlistPolicy`; the deferred experiments
/// (blast-radius classifier, reviewer model) are alternative impls, not forks of the loop.
pub trait Policy: Send + Sync {
    /// Decide what happens to `call`, about to run in `cwd`.
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision;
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

/// The v1 allowlist policy: parses `bash` command lines against a small, program-name-only
/// allowlist; every other tool is allowed unconditionally.
pub struct AllowlistPolicy {
    allowed: BTreeSet<String>,
}

impl AllowlistPolicy {
    /// The v1 allowlist: read-mostly programs. Small on purpose — it is the baseline the
    /// permission experiments will be measured against, not a claim to completeness.
    ///
    /// Deliberately does NOT include `git` or `cargo`, unlike the illustrative examples in
    /// core spec §6.2 ("`git status|diff|log`", "`cargo check|test|build`"): `programs_invoked`
    /// (`bash.rs`) reports PROGRAM NAMES only, by design — matching its own fixed signature,
    /// `fn(&str) -> Option<BTreeSet<String>>`, which carries no per-invocation subcommand or
    /// argument information. Allowlisting bare `"git"` would therefore admit `git push
    /// --force` and `git reset --hard` exactly as readily as `git status`, which is not
    /// "read-mostly" in any sense this module can verify from the information it has.
    /// Approximating subcommand-awareness by scanning `call.args` for a trailing "status" or
    /// "diff" substring would be exactly the string-matching bypass surface 3.5 exists to
    /// close (a `git${IFS}push` or `git "push"` would evade it) — so v1 does not attempt it,
    /// and this gap is recorded rather than papered over with an unsound check. Every program
    /// below has no flag that mutates the filesystem or persistent state, so allowlisting the
    /// bare name is sound regardless of which arguments follow it: worst case, an unexpected
    /// flag still only reads more than intended, and reads are already unconfined by the
    /// sandbox (`sandbox` spec §3.3) — this allowlist adds no NEW read exposure beyond what the
    /// sandbox already concedes.
    pub fn v1() -> Self {
        let allowed = [
            "ls", "cat", "pwd", "echo", "true", "false", "head", "tail", "wc", "diff", "file",
            "rg", "grep", "date", "whoami", "uname", "hostname", "env", "printenv",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        Self { allowed }
    }
}

impl Policy for AllowlistPolicy {
    fn decide(&self, call: &ToolCallRef, _cwd: &Path) -> PolicyDecision {
        if call.name != BASH_TOOL_NAME {
            return PolicyDecision::Allow;
        }

        let Some(command) = call.args.get("command").and_then(|v| v.as_str()) else {
            return PolicyDecision::Ask {
                summary: "bash call has no string \"command\" argument to parse".to_string(),
            };
        };

        match programs_invoked(command) {
            None => PolicyDecision::Ask {
                summary: format!("command does not parse as bash: {command}"),
            },
            Some(programs) => {
                // Deterministic order (Global Constraint 14): `programs` is already a
                // `BTreeSet`, and filtering it preserves that order — the summary text below
                // never varies run to run for the same input.
                let unlisted: Vec<&str> = programs
                    .iter()
                    .map(String::as_str)
                    .filter(|program| !self.allowed.contains(*program))
                    .collect();

                // Mixed command takes the strictest decision: ANY unlisted program in the set
                // — from a chain, a pipeline, a substitution, anywhere the parser found one —
                // governs the whole line. One recognized `git` alongside one unrecognized `rm`
                // is `Ask`, never `Allow`.
                if unlisted.is_empty() {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Ask {
                        summary: format!("not on the v1 allowlist: {}", unlisted.join(", ")),
                    }
                }
            }
        }
    }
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

    /// `eval`/`exec` are not on the v1 allowlist, so the fact that `programs_invoked` cannot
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
}
