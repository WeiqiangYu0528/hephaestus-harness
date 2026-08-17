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

use hephaestus_events::ToolCallRef;

use crate::bash::{Command, commands_invoked};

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

/// The v1 allowlist policy: parses `bash` command lines against a small, structurally-checked
/// allowlist; every other tool is allowed unconditionally.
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
    pub fn v1() -> Self {
        let allowed = [
            "ls", "cat", "pwd", "echo", "true", "false", "head", "tail", "wc", "diff", "file",
            "grep", "date", "whoami", "uname", "hostname", "printenv",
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
}
