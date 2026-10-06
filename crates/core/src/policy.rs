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

use hephaestus_events::{PermissionMode, ToolCallRef};
use hephaestus_sandbox::{Enforcement, Network, SandboxPolicy, confine, probe_backend};
use hephaestus_tools::ASK_USER_TOOL_NAME;

use crate::bash::{Command, approval_prefix, commands_invoked};
use crate::bash_approvals::BashApprovals;
use crate::containment::{self, WriteTarget};
use crate::mcp_approvals::{McpApproval, McpApprovals};
use crate::web_approvals::{WebApproval, WebApprovals, unpinned_search};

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
/// arguments are a language for it to parse. `pub` since the T2a brief ("Allow always" for bash), so
/// `server`'s `PinningPolicy` matches this very constant for the tool whose approval it now
/// remembers, as it does `WEBFETCH_TOOL_NAME`, rather than a copy of the string.
pub const BASH_TOOL_NAME: &str = "bash";

/// `mcp_search`'s tool name (mcp.md §2.5, §6.2). Listing a server's tools is what *spawns the
/// process* — the trust question "should this run at all" is gated exactly like `bash`'s, not
/// waved through as a read.
pub const MCP_SEARCH_TOOL_NAME: &str = "mcp_search";

/// `mcp_call`'s tool name (mcp.md §2.5, §6.2).
pub const MCP_CALL_TOOL_NAME: &str = "mcp_call";

/// `webfetch`'s tool name (webfetch.md §6.2, webfetch-plan.md Task 7). A `pub const` beside
/// `MCP_CALL_TOOL_NAME` so `server`'s `PinningPolicy` matches the very same constant rather than
/// its own copy of the string. `AllowlistPolicy` allows every tool it does not name, so this
/// constant is what makes `webfetch` ask about an unapproved host at all.
pub const WEBFETCH_TOOL_NAME: &str = "webfetch";

/// `websearch`'s tool name (docs/design/websearch.md, user rulings 2026-10-03). A `pub const`
/// beside [`WEBFETCH_TOOL_NAME`] for the same reason: `server`'s `PinningPolicy` matches the very
/// same constant rather than its own copy of the string, and `AllowlistPolicy` allows every tool it
/// does not name, so this constant is what makes `websearch` ask about an unapproved provider at
/// all.
pub const WEBSEARCH_TOOL_NAME: &str = "websearch";

/// `write`'s tool name (auto-mode-plan.md Task 0b, auto-mode.md §10.5). Also the literal used
/// in `MUTATING_TOOLS` below — kept as its own constant here because `decide` (this module)
/// compares it structurally, the same way `BASH_TOOL_NAME` is compared, rather than as a
/// string embedded once in a slice literal.
const WRITE_TOOL_NAME: &str = "write";

/// `edit`'s tool name (auto-mode-plan.md Task 0b, auto-mode.md §10.5).
const EDIT_TOOL_NAME: &str = "edit";

/// The v1 allowlist policy: parses `bash` command lines against a small, structurally-checked
/// allowlist; every other tool is allowed unconditionally — `ask_user` among them, by an explicit
/// arm rather than by inheritance (asking the human a question needs no approval from the human) —
/// except `mcp_search`/`mcp_call`
/// (mcp.md §6.2), which default to `Ask` exactly as `bash` does, via `mcp_approvals`, and
/// `webfetch` (webfetch.md §6.2), which asks about every host the human has not approved with
/// "Allow always", via `web_approvals`, and `websearch`, which asks until the human has approved
/// the search provider with "Allow always", via the same store's `search_status`. `bash` itself
/// also passes a command the allowlist rejects when the human said "Allow always" to its
/// [`approval_prefix`] in this project (the T2a brief, via `bash_approvals`): `git push origin
/// main` remembers `git push`, and a command with a redirect, a variable prefix or a substitution
/// always asks.
///
/// **`remember` (`impl Policy` below) is left at [`Policy::remember`]'s no-op default and stays
/// that way.** This type owns the read half of MCP approvals (`decide`, over `McpApprovals`'s
/// `status`); the write half — persisting an `AllowAlways` pin so a later `decide` sees it —
/// needs real file IO, which `core` never performs (Global Constraint 4). That half is
/// `crates/server::mcp_pins::PinningPolicy`, which wraps an `AllowlistPolicy`, delegates
/// `decide` straight through, and overrides `remember` to do the write. See
/// [`Policy::remember`]'s own doc for the fuller rationale. The same split holds for
/// `WebApprovals` (webfetch.md §6.4): `status` is the read side, here; the host pin is written
/// one crate up. And for `BashApprovals`: `remembered` is the read side, here, and
/// [`AllowlistPolicy::bash_prefixes_to_remember`] says what the write side stores.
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
    /// The web pin store (webfetch.md §6.2), PRIVATE for the reason `mcp_approvals` is —
    /// `AllowlistPolicy` is the only thing that ever consults it, reached only through
    /// `with_web_approvals`, never a public field. `None` (`v1()` sets it) is the correct default
    /// for a build with no approvals wired: `decide` answers `Ask` for every `webfetch` call that
    /// carries a string `url`, without ever calling `status`.
    web_approvals: Option<Arc<dyn WebApprovals>>,
    /// The bash pin store (the "Allow always" for bash brief, T2a), PRIVATE for the reason
    /// `web_approvals` is — `AllowlistPolicy` is the only thing that ever consults it, reached
    /// only through `with_bash_approvals`. `None` (`v1()` sets it) is the correct default for a
    /// build with no approvals wired: nothing is remembered, every command outside the allowlist
    /// asks, and the card says "Allow always" cannot remember it.
    bash_approvals: Option<Arc<dyn BashApprovals>>,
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
            web_approvals: None,
            bash_approvals: None,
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

    /// Wires the web pin store (webfetch.md §6.2, Task 10's on-disk implementor). The
    /// [`Self::with_mcp_approvals`] shape: a builder, not a `v1()` parameter — every existing
    /// `AllowlistPolicy::v1()` call site compiles unchanged and keeps answering `Ask` for every
    /// `webfetch` call that carries a string `url`, which is the correct default for a build with
    /// no approvals wired (fail-closed).
    pub fn with_web_approvals(mut self, approvals: Arc<dyn WebApprovals>) -> Self {
        self.web_approvals = Some(approvals);
        self
    }

    /// Wires the bash pin store (the "Allow always" for bash brief, T2a). The
    /// [`Self::with_web_approvals`] shape: a builder, not a `v1()` parameter — every existing
    /// `AllowlistPolicy::v1()` call site compiles unchanged and keeps asking about every command
    /// outside the allowlist, which is the correct default for a build with no approvals wired
    /// (fail-closed). With a store, a command the allowlist rejects still passes when its
    /// [`approval_prefix`] is remembered for the `cwd` the policy is asked about.
    pub fn with_bash_approvals(mut self, approvals: Arc<dyn BashApprovals>) -> Self {
        self.bash_approvals = Some(approvals);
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

    /// Maps one `WebApproval` to a `PolicyDecision` (webfetch.md §6.2's last three rows).
    /// Exhaustive, no `_` arm (Global Constraint 9 of webfetch-plan.md): a fourth `WebApproval`
    /// variant must be a compile error here. `Malformed` maps to `Allow`, not `Ask` and not
    /// `Deny`: the tool runs the same parser, refuses the URL again before any network, and the
    /// model gets the tool's own argument error rather than a "denied" result.
    fn web_decision(approval: WebApproval) -> PolicyDecision {
        match approval {
            WebApproval::Pinned => PolicyDecision::Allow,
            WebApproval::Unpinned { summary, .. } => PolicyDecision::Ask { summary },
            WebApproval::Malformed { .. } => PolicyDecision::Allow,
        }
    }

    /// `webfetch`'s decision (webfetch.md §6.2's table, in its order): `Allow` for a call with no
    /// string `url` — the tool refuses it (`invalid_args`) and sends nothing, so there is nothing
    /// to ask about, `decide_write_or_edit`'s own precedent for a `write` with no `path`; then
    /// `Ask`, fail-closed, with no approvals wired; otherwise the store's answer for the URL,
    /// mapped by `web_decision`. The `url` goes to `status` byte-for-byte — `core` holds no URL
    /// parser (Global Constraint 15), so nothing here trims, normalizes or rejects it.
    fn decide_webfetch(&self, call: &ToolCallRef) -> PolicyDecision {
        let Some(url) = call.args.get("url").and_then(|v| v.as_str()) else {
            return PolicyDecision::Allow;
        };
        let Some(approvals) = &self.web_approvals else {
            return PolicyDecision::Ask {
                summary: "no web approvals store is wired for this session".to_string(),
            };
        };
        Self::web_decision(approvals.status(url))
    }

    /// Maps one `WebApproval` about the SEARCH provider to a `PolicyDecision`. Exhaustive, no `_`
    /// arm (Global Constraint 9 of webfetch-plan.md). It is [`Self::web_decision`] in every arm
    /// but one: `Malformed` is a URL answer, a search has no URL, and no conforming store returns
    /// it for one — but were one to, `web_decision`'s `Allow` would let a query leave the machine
    /// unasked. Here it is `Ask`, carrying the reason: the fail-closed choice.
    fn search_decision(approval: WebApproval) -> PolicyDecision {
        match approval {
            WebApproval::Pinned => PolicyDecision::Allow,
            WebApproval::Unpinned { summary, .. } => PolicyDecision::Ask { summary },
            WebApproval::Malformed { reason } => PolicyDecision::Ask { summary: reason },
        }
    }

    /// `websearch`'s decision: the store's answer about the search provider, mapped by
    /// `search_decision` — and, with no store wired, the fail-closed answer, `Ask` with the same
    /// card text. **It never looks at the arguments**: the question is whether the human has
    /// approved sending queries to the provider, not what this query says. A call the tool will
    /// refuse as malformed therefore asks like any other, and sends nothing if the human says no.
    fn decide_websearch(&self) -> PolicyDecision {
        let approval = match &self.web_approvals {
            Some(approvals) => approvals.search_status(),
            None => unpinned_search(),
        };
        Self::search_decision(approval)
    }

    /// `true` when `cmd` clears every structural gate: not opaque, no assignment prefix, no
    /// write redirection, not a statement that sets a shell variable (FX-b: `export A=b`, `X=1`,
    /// `for PATH in …` — what they set changes every command after them, so none of them can ever
    /// be allowed, whatever name its entry carries), and a clean literal name that is either
    /// unconditionally allowlisted or — for a program with a subcommand rule — invoked with a
    /// bare, allowlisted subcommand.
    fn command_is_allowed(&self, cmd: &Command) -> bool {
        if cmd.opaque || cmd.has_assignment_prefix || cmd.has_write_redirection || cmd.sets_variable
        {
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
        // First, and apart from the three below: the entry of a statement that sets a variable
        // runs no program, so its `label` is only what the human reads (`export`, `PATH=`,
        // `for i`), never a name to look up on the allowlist.
        if cmd.sets_variable {
            return format!("{label}: sets a shell variable for the commands after it");
        }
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

    /// `true` when the human already said "Allow always" to `cmd`'s [`approval_prefix`] for the
    /// project rooted at `cwd`. Never for a command with no prefix (opaque, an assignment prefix, a
    /// write redirection, a wrapper like `sudo`, a missing subcommand), and never with no store
    /// wired: both are `false` BEFORE the store is asked, so the store only ever hears about
    /// prefixes the brief allows it to remember.
    fn is_remembered(&self, cmd: &Command, cwd: &Path) -> bool {
        let Some(approvals) = &self.bash_approvals else {
            return false;
        };
        approval_prefix(cmd).is_some_and(|prefix| approvals.remembered(cwd, &prefix))
    }

    /// The commands of `commands` that neither the allowlist nor a remembered prefix lets through,
    /// in the order the line has them: what the `Ask` is about, and — through
    /// [`Self::bash_prefixes_to_remember`] — what an "Allow always" would pin. ONE list for both,
    /// which is how the card's sentence and what is stored cannot drift apart.
    fn rejected_commands<'a>(&self, commands: &'a [Command], cwd: &Path) -> Vec<&'a Command> {
        commands
            .iter()
            .filter(|cmd| !self.command_is_allowed(cmd) && !self.is_remembered(cmd, cwd))
            .collect()
    }

    /// The distinct prefixes of `rejected`, each once, in the order the line first has them — and
    /// `None` when ANY of them has no prefix, because "Allow always" then cannot make the whole
    /// line pass, so it remembers nothing of it (the next call would still ask). An empty
    /// `rejected` is `Some(vec![])`.
    fn distinct_prefixes(rejected: &[&Command]) -> Option<Vec<Vec<String>>> {
        let mut prefixes: Vec<Vec<String>> = Vec::new();
        for cmd in rejected {
            let prefix = approval_prefix(cmd)?;
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
        Some(prefixes)
    }

    /// The sentence that ends a bash `Ask`'s summary, and tells the human the truth about the
    /// "Allow always" button next to it. Which form is shown is exactly whether
    /// [`Self::bash_prefixes_to_remember`] would store anything:
    ///
    /// ```text
    /// . "Allow always" approves every later `git push` command in this project.
    /// . "Allow always" approves every later `git push` and `npm run dev` commands in this project.
    /// . "Allow always" cannot remember this command; it will ask again.
    /// ```
    ///
    /// The first two are for a line whose rejected commands ALL have a prefix, with a store wired:
    /// each distinct prefix once, in the order the line has them (three read `a`, `b` and `c`, each
    /// in backticks). The last is every other case. The leading `. ` is part of the sentence: the
    /// summary is the rejection reasons joined by `; `, then this.
    fn allow_always_sentence(&self, rejected: &[&Command]) -> String {
        let prefixes = match (&self.bash_approvals, Self::distinct_prefixes(rejected)) {
            (Some(_), Some(prefixes)) => prefixes,
            _ => return ALLOW_ALWAYS_CANNOT_REMEMBER.to_string(),
        };
        let labels: Vec<String> = prefixes
            .iter()
            .map(|prefix| format!("`{}`", prefix.join(" ")))
            .collect();
        let Some((last, init)) = labels.split_last() else {
            // No rejected command at all: `decide` never asks, so never writes this sentence.
            return ALLOW_ALWAYS_CANNOT_REMEMBER.to_string();
        };
        let (listed, noun) = if init.is_empty() {
            (last.clone(), "command")
        } else {
            (format!("{} and {last}", init.join(", ")), "commands")
        };
        format!(". \"Allow always\" approves every later {listed} {noun} in this project.")
    }

    /// The prefixes an "Allow always" for the bash call `command`, run in `cwd`, remembers: the
    /// distinct prefixes of the commands that would still ask, when EVERY one of them has a prefix
    /// (and a store is wired to answer for them later), else none. `server`'s
    /// `PinningPolicy::remember` stores exactly these, and the card's
    /// [`allow_always_sentence`](Self::allow_always_sentence) is built from the same list, so what
    /// the human is told and what is written cannot disagree.
    ///
    /// Empty for a command that does not parse, that has nothing left to ask about, or when no
    /// store is wired (a pin written where `decide` never looks would promise what the card
    /// denied).
    pub fn bash_prefixes_to_remember(&self, command: &str, cwd: &Path) -> Vec<Vec<String>> {
        if self.bash_approvals.is_none() {
            return Vec::new();
        }
        let Some(commands) = commands_invoked(command) else {
            return Vec::new();
        };
        let rejected = self.rejected_commands(&commands, cwd);
        Self::distinct_prefixes(&rejected).unwrap_or_default()
    }
}

/// The last sentence of a bash `Ask` whose "Allow always" would remember nothing: some rejected
/// command has no [`approval_prefix`], or no bash store is wired.
///
/// PROVENANCE: the T2a brief (2026-10-06), verbatim — "Allow always" cannot remember this command;
/// it will ask again. The same string is the default of an `AllowlistPolicy` with no store.
const ALLOW_ALWAYS_CANNOT_REMEMBER: &str =
    ". \"Allow always\" cannot remember this command; it will ask again.";

/// The auto-mode-plan.md Task 0b check (auto-mode.md §10.5): `write`/`edit` are `Ask` when
/// their target is outside the session's writable envelope or on the protected list, `Allow`
/// otherwise. Returns `None` when `call` carries no string `path` argument — the tool itself
/// refuses such a call and writes nothing, so there is nothing here to classify, and the caller
/// falls through to the ordinary `Allow` every non-`bash` tool gets (this is what keeps
/// `auto_edit_would_be_a_no_op`'s `{}` fixtures `Allow`).
fn decide_write_or_edit(call: &ToolCallRef, cwd: &Path) -> Option<PolicyDecision> {
    let path = call.args.get("path").and_then(|v| v.as_str())?;
    let tool = call.name.as_str();
    Some(match containment::classify_write(cwd, path) {
        WriteTarget::Inside => PolicyDecision::Allow,
        WriteTarget::Outside { lexical, canonical } => {
            let display = hephaestus_tools::path::display_path(&lexical, cwd);
            let resolves = if canonical == lexical {
                String::new()
            } else {
                format!(" (it resolves to {})", canonical.display())
            };
            PolicyDecision::Ask {
                summary: format!(
                    "{tool} to {display} is outside the project{resolves}: file tools write \
                     without asking only inside {} and the temp directory",
                    cwd.display()
                ),
            }
        }
        WriteTarget::Protected { rel } => PolicyDecision::Ask {
            summary: format!(
                "{tool} to {rel} is a protected path: it can make git or hephaestus run code \
                 or change where requests go, so it asks in every mode"
            ),
        },
        WriteTarget::Unresolvable { lexical, detail } => {
            let display = hephaestus_tools::path::display_path(&lexical, cwd);
            PolicyDecision::Ask {
                summary: format!(
                    "{tool} to {display}: cannot resolve the path to check that it is inside \
                     the project ({detail})"
                ),
            }
        }
    })
}

impl Policy for AllowlistPolicy {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
        if call.name == MCP_SEARCH_TOOL_NAME {
            return self.decide_mcp_search(call);
        }
        if call.name == MCP_CALL_TOOL_NAME {
            return self.decide_mcp_call(call);
        }
        if call.name == WEBFETCH_TOOL_NAME {
            // Checked before the `call.name != BASH_TOOL_NAME → Allow` early return below
            // (webfetch.md §6.2): without this arm `webfetch` would fall into that return and be
            // `Allow`ed for every host, the switch-on hazard webfetch-plan.md Global Constraint 10
            // orders the plan around.
            return self.decide_webfetch(call);
        }
        if call.name == WEBSEARCH_TOOL_NAME {
            // Checked before the `call.name != BASH_TOOL_NAME → Allow` early return below, for
            // the reason the `webfetch` arm above is: without it `websearch` would be `Allow`ed
            // and every query would leave the machine unasked.
            return self.decide_websearch();
        }
        if call.name == ASK_USER_TOOL_NAME {
            // `Allow`, whatever the arguments: a question to the human is not something the
            // human needs to approve first, and the arguments are the model's words to the human,
            // not a language this policy parses (a malformed call is the tool's own
            // `invalid_args`). Spelled out, ahead of the `call.name != BASH_TOOL_NAME → Allow`
            // early return below, so that answer is written down and pinned by a test instead of
            // inherited by a fall-through a later arm could change. Not a widening: `ModePolicy`
            // still narrows it, and `Plan` leaves it alone because `ask_user` is not a
            // `MUTATING_TOOLS` member.
            return PolicyDecision::Allow;
        }
        if call.name == WRITE_TOOL_NAME || call.name == EDIT_TOOL_NAME {
            // Checked before the `call.name != BASH_TOOL_NAME → Allow` early return below
            // (auto-mode.md §10.5 point 6): a `None` here (no string `path` argument) falls
            // through into that same early return, which is still `Allow`.
            if let Some(decision) = decide_write_or_edit(call, cwd) {
                return decision;
            }
        }
        if call.name != BASH_TOOL_NAME {
            return PolicyDecision::Allow;
        }

        // The two asks below have no commands to remember, so "Allow always" would write nothing
        // for either: the card says so (T2a) rather than leave the button silent.
        let Some(command) = call.args.get("command").and_then(|v| v.as_str()) else {
            return PolicyDecision::Ask {
                summary: format!(
                    "bash call has no string \"command\" argument to parse{ALLOW_ALWAYS_CANNOT_REMEMBER}"
                ),
            };
        };

        match commands_invoked(command) {
            None => PolicyDecision::Ask {
                summary: format!(
                    "command does not parse as bash: {command}{ALLOW_ALWAYS_CANNOT_REMEMBER}"
                ),
            },
            Some(commands) => {
                // Mixed command takes the strictest decision: ANY command in the line that
                // fails a structural gate — from a chain, a pipeline, a substitution, anywhere
                // the parser found one — governs the whole line. One clean `git status`
                // alongside one unresolved or write-redirected command is `Ask`, never `Allow`.
                //
                // A command the allowlist rejects still passes when the human already said
                // "Allow always" to its `approval_prefix` in this project (T2a). Only a command
                // WITH a prefix can: an opaque name, an assignment prefix, a write redirection
                // or a wrapper like `sudo` has none, so it can never be remembered into an
                // `Allow`, whatever the store holds.
                let rejected = self.rejected_commands(&commands, cwd);

                if rejected.is_empty() {
                    PolicyDecision::Allow
                } else {
                    let reasons: Vec<String> = rejected
                        .iter()
                        .map(|cmd| self.rejection_reason(cmd))
                        .collect();
                    PolicyDecision::Ask {
                        summary: format!(
                            "{}{}",
                            reasons.join("; "),
                            self.allow_always_sentence(&rejected)
                        ),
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
/// never inspects the wrapped policy's type. [`ModePolicy`] is the same shape for the same
/// reason (permission-modes.md §3.2, §4.2), placed beside this type below.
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

/// Tools a `Plan`-mode session may never run, whatever the inner policy said (§3.2 rule a) —
/// **not** `bash` (Global Constraint 20 of permission-modes-plan.md): the shell is narrowed by
/// command, via `PLAN_SAFE_COMMANDS` below, never by banning the tool.
///
/// PROVENANCE: docs/design/permission-modes.md §3.2's table — the `write`/`edit`/`memory` row
/// ("a file write is a file write") and the `mcp_search`/`mcp_call` row ("listing is what spawns
/// the process; a remote tool carries no effect annotation this harness trusts").
///
/// Sorted (Global Constraint 2) and covered by a partition test: every name in
/// `hephaestus_tools::catalog_with(CatalogFeatures { mcp: true, websearch: true })` plus
/// `crate::config::TASK_TOOL_NAME` must be in exactly one of this slice or the read-only set —
/// a newly appended tool is a test failure, never a silent `Allow` in plan mode.
pub const MUTATING_TOOLS: &[&str] = &["edit", "mcp_call", "mcp_search", "memory", "write"];

/// `AllowlistPolicy::v1()`'s bare-name `allowed` set, verbatim, plus exactly two `git`
/// subcommand pairs — the smallest structural answer to §3.2 rule (c), added by review 1 after
/// §0.1 measurement (2)'s original "no bash rule at all" claim was falsified: `git diff
/// --output=<file>` and every allowlisted `cargo` subcommand write the tree even though
/// `command_is_allowed` (this module) admits them under `Ask` semantics.
///
/// PROVENANCE: docs/design/permission-modes.md §3.2, forced by
/// `git diff --output=src/main.rs` (an ordinary `git diff` flag that writes a file —
/// `command_is_allowed` checks only `args.first()`, so the flag is unexamined) and
/// `cargo check`/`build`/`test` (each executes arbitrary code out of the repository via
/// `build.rs`, a proc macro, or a test binary, and each writes `target/`). Both are excluded
/// here even though both are on `AllowlistPolicy::v1()`'s own allowlist under `Ask`.
///
/// A sorted `(program, subcommand)` list, `None` meaning "bare name, no subcommand required" —
/// covered by a second partition test (`plan_safe_commands_partition_the_allowlist`) over every
/// program in `v1()`'s `allowed` set and every pair in its `subcommands` map, so a future
/// allowlist entry is judged here explicitly rather than silently admitted.
pub const PLAN_SAFE_COMMANDS: &[(&str, Option<&str>)] = &[
    ("cat", None),
    ("diff", None),
    ("echo", None),
    ("false", None),
    ("git", Some("log")),
    ("git", Some("status")),
    ("grep", None),
    ("head", None),
    ("ls", None),
    ("printenv", None),
    ("pwd", None),
    ("tail", None),
    ("true", None),
    ("uname", None),
    ("wc", None),
    ("whoami", None),
];

/// `true` when every command `call`'s line invokes is on `PLAN_SAFE_COMMANDS` — the SAME parse
/// `AllowlistPolicy::command_is_allowed` uses (`crate::bash::commands_invoked`), so this is not
/// redundant with the inner policy's own `Allow`: `AllowlistPolicy::decide` answers "may a human
/// be spared the prompt?", this answers "can this change the world?", and the two lists are
/// genuinely different lists (§4.2). No IO, no process, no clock — pure, so `ModePolicy` stays
/// pure (Global Constraint 15). A line that does not parse never reaches this function: the
/// inner policy already answered something other than `Allow`, which rule (b) already denied.
pub fn plan_safe_bash(call: &ToolCallRef) -> bool {
    let Some(command) = call.args.get("command").and_then(|v| v.as_str()) else {
        return false;
    };
    match commands_invoked(command) {
        None => false,
        Some(commands) => commands.iter().all(command_is_plan_safe),
    }
}

/// `true` when `cmd` clears the same structural gates `command_is_allowed` does (not opaque, no
/// assignment prefix, no write redirection, not a statement that sets a shell variable) AND its
/// `(name, args.first())` is on `PLAN_SAFE_COMMANDS` — a bare-name entry (`subcommand: None`)
/// matches regardless of `cmd`'s own arguments, exactly as `AllowlistPolicy`'s `allowed` set
/// does; a subcommand entry matches only a bare, non-flag first argument equal to it, exactly as
/// `AllowlistPolicy`'s `subcommands` map does.
fn command_is_plan_safe(cmd: &Command) -> bool {
    if cmd.opaque || cmd.has_assignment_prefix || cmd.has_write_redirection || cmd.sets_variable {
        return false;
    }
    let Some(name) = &cmd.name else {
        return false;
    };
    PLAN_SAFE_COMMANDS.iter().any(|(program, subcommand)| {
        match (*program == name.as_str(), subcommand) {
            (false, _) => false,
            (true, None) => true,
            (true, Some(sub)) => matches!(
                cmd.args.first(),
                Some(first) if !first.starts_with('-') && first == sub
            ),
        }
    })
}

/// The reason a `Plan`-mode call was denied (§3.2, §4.2) — one function, not a format string at
/// two call sites, so the text `ModePolicy::decide` produces and the text a test pins are
/// provably the same string. Names the mode and says the human leaves it, not the model: this
/// is the model's only standing reminder of the mode after the turn-start prelude line (§5.4)
/// has scrolled out of the visible window.
pub fn plan_denial(tool_name: &str) -> String {
    format!(
        "\"{tool_name}\" is refused: this session is in plan mode, which may not change the \
         world. The human leaves plan mode, not the model."
    )
}

/// The reason a `Plan`-mode `webfetch` the inner policy would `Ask` about (an unpinned host) was
/// denied (webfetch.md §6.5). `plan_denial`'s "may not change the world" is false for a fetch —
/// a `GET` to an unapproved host does not change the world, plan mode simply cannot ask — and its
/// `webfetch` text would tell the model the tool does not work in Plan at all, when a pinned host
/// does. This text says what is true instead: plan mode never asks, a pinned host can still be
/// fetched "on the ports they were approved for" (coordinator ruling R4, 2026-10-02), and the
/// human approves a host or leaves the mode. `summary` is the `WebApprovals` store's own
/// approval-card text (§6.5's two forms), spliced in verbatim so the model reads the host — and
/// the port, when it is not the default — it would have to have approved. One function, like
/// `plan_denial`, so the text `ModePolicy::decide` produces and the text a test pins are provably
/// the same string.
pub fn plan_fetch_denial(summary: &str) -> String {
    format!(
        "\"{WEBFETCH_TOOL_NAME}\" is refused in plan mode, which never asks for approval: \
         {summary}. Hosts already approved with \"Allow always\" can be fetched in plan mode, \
         on the ports they were approved for. The human approves a host or leaves plan mode, \
         not the model."
    )
}

/// The reason a `Plan`-mode `websearch` the inner policy would `Ask` about (the provider is not
/// pinned) was denied — [`plan_fetch_denial`]'s sentence for a provider instead of a host.
/// `plan_denial`'s "may not change the world" is false for a search, and its text would tell the
/// model the tool does not work in Plan at all, when an approved provider does. This text says
/// what is true instead: plan mode never asks, an approved provider can still be searched, and
/// the human approves a provider or leaves the mode. `summary` is the store's own approval-card
/// text, spliced in verbatim so the model reads where its query would go; it ends a sentence
/// already (the spec's text does), and one that does not is given a full stop rather than left
/// to run into the next sentence. One function, like `plan_denial`, so the text
/// `ModePolicy::decide` produces and the text a test pins are provably the same string.
pub fn plan_search_denial(summary: &str) -> String {
    let summary = summary.trim_end();
    let stop = if summary.ends_with(['.', '!', '?']) {
        ""
    } else {
        "."
    };
    format!(
        "\"{WEBSEARCH_TOOL_NAME}\" is refused in plan mode, which never asks for approval: \
         {summary}{stop} A provider already approved with \"Allow always\" can be searched in \
         plan mode. The human approves a provider or leaves plan mode, not the model."
    )
}

/// The label Auto's sandbox would carry on this host (auto-mode.md §4.2, Ruling A1): the same
/// pure `confine` [`crate::sandboxed::SandboxedExec`] calls, on an empty argv, with
/// `Network::Denied`. No IO.
pub fn auto_mode_enforcement() -> Enforcement {
    let policy = SandboxPolicy::read_only().with_network(Network::Denied);
    confine(&[], &policy).enforcement()
}

/// `None` when Auto may be entered on this host; `Some(label)` otherwise — the honest label
/// `ConfinedCommand::label` would attach to an unenforced invocation, for
/// `session/setMode { mode: "auto" }`'s refusal (auto-mode.md §4.2, Ruling A1) to name. A
/// second, otherwise-identical `confine` call for the architecture check: still pure, still no
/// IO.
///
/// **Review fix (Task 7): the architecture check alone is not enough on Linux.** `confine`
/// (hence `auto_mode_enforcement`) decides purely from `cfg!(target_os = "linux")` — it reports
/// `Partial`/enforced on every Linux host, including one where `/usr/bin/bwrap` is missing or
/// user-namespace creation is refused (e.g. Ubuntu 24.04's default
/// `kernel.apparmor_restrict_unprivileged_userns=1`). Left unchecked, such a host sails past
/// this refusal into Auto, and every subsequent `bash` call fails at runner-spawn time with an
/// opaque error instead of a clear, up-front one. So on Linux, once the architecture check
/// passes, this function ALSO consults [`bwrap_probe`] — the one IO this module performs, and
/// the reason it lives in this function rather than in `auto_mode_enforcement`: that function's
/// purity is load-bearing elsewhere (`ModePolicy::new`'s doc, `step.rs`'s speculative path) and
/// stays untouched. `core` has no run-a-process seam of its own (Global Constraint 4); the
/// actual `Command::new` lives in `hephaestus_sandbox::probe_backend`, called from here and
/// cached for the life of the process — a host's user-namespace posture does not change
/// mid-run, and `session/setMode` is not a hot path. macOS is unaffected: no probe runs, exactly
/// as before this fix.
pub fn auto_mode_unavailable_reason() -> Option<String> {
    if !auto_mode_enforcement().is_enforced() {
        let policy = SandboxPolicy::read_only().with_network(Network::Denied);
        return Some(confine(&[], &policy).label());
    }
    if cfg!(target_os = "linux")
        && let Err(reason) = bwrap_probe()
    {
        return Some(reason.clone());
    }
    None
}

/// The one-time bubblewrap capability probe (Linux only), cached in a `std::sync::OnceLock` for
/// the life of the process (Task 7 review fix). Spawns the same argv shape `bwrap.rs` uses to confine a
/// real command, on the harmless `/bin/true`, via `hephaestus_sandbox::probe_backend` — the IO
/// lives in `sandbox`, not here, because `core` has no seam of its own that spawns a process.
/// `Err` carries the human-facing refusal text, built once by [`bwrap_probe_unavailable_reason`]
/// from bwrap's own first stderr line.
fn bwrap_probe() -> &'static Result<(), String> {
    static PROBE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    PROBE.get_or_init(|| {
        probe_backend().map_err(|first_line| bwrap_probe_unavailable_reason(&first_line))
    })
}

/// Turns bubblewrap's own first stderr line into the `session/setMode { mode: "auto" }` refusal
/// text (Task 7 review fix). Pure and separately testable from [`bwrap_probe`]'s IO — this
/// function never spawns anything, only formats a string, so a test can inject an arbitrary
/// stderr line without a real broken host to reproduce.
fn bwrap_probe_unavailable_reason(probe_stderr_first_line: &str) -> String {
    format!(
        "auto mode is unavailable: bubblewrap could not confine this host (bwrap: \
         {probe_stderr_first_line})"
    )
}

/// Applies a session's `PermissionMode` over any [`Policy`] (permission-modes.md §3.2, §4.2).
///
/// **Narrow-only except for Ruling A0's one cell (auto-mode.md §4, §8.3).** In `Ask` and `Plan`,
/// no path through [`ModePolicy::decide`] can produce `Allow` from an inner decision that was
/// not `Allow`, which is Global Constraint 18 restated one layer out: `GateOutcome::Proceed`
/// stays the only signal that licenses dispatch, and nothing here manufactures one. `Auto`
/// widens exactly one cell: a `bash` call the inner policy would `Ask` about becomes `Allow`
/// when this type's own `auto_sandbox` field reports `Enforcement::is_enforced()` true.
/// `auto-mode-plan.md`'s `lattice_auto_widens_exactly_one_cell` counts and pins this at exactly
/// one cell across the whole tool/decision/enforcement lattice — every other combination,
/// `bash` included when `inner` is `Allow`, `Deny`, or the sandbox is `Unenforced` (defense in
/// depth, §4.2), passes `inner` through unchanged.
///
/// A decorator that composes with whatever it wraps, names no concrete implementor, and never
/// inspects the wrapped policy's type — `NoAsk`'s exact shape (subagents.md §12.1 contract 2),
/// placed beside it for the same reason.
///
/// **Pure.** No IO, no process, no clock, no allocation beyond the inner `decide`'s own — this
/// is the whole reason hooks.md §4.1's decorator refusal does not reach this type (§4.1): a
/// speculatively-started call that `ToolBatchInvalidated` later voids sees the world left
/// byte-identical, because reading a `Copy` enum field and comparing a `&str` against a sorted
/// slice has no observable trace. `auto_sandbox` is computed once, at construction, by the same
/// pure `confine` (Ruling A1) — `decide` itself never calls `confine` again.
pub struct ModePolicy {
    mode: PermissionMode,
    inner: Box<dyn Policy>,
    /// Whether Auto's sandbox is actually enforced on this host, computed once at construction
    /// (Ruling A1) and read — never recomputed — by every subsequent `decide` call.
    auto_sandbox: Enforcement,
}

impl ModePolicy {
    /// Wraps `inner` with `mode`'s narrowing. Placed beside [`NoAsk::new`] — same shape, same
    /// crate. Computes `auto_sandbox` via [`auto_mode_enforcement`] regardless of `mode`: the
    /// call is pure and cheap (Ruling A1), so this constructor's cost does not depend on which
    /// mode is passed.
    pub fn new(mode: PermissionMode, inner: Box<dyn Policy>) -> Self {
        Self::with_enforcement(mode, inner, auto_mode_enforcement())
    }

    /// For tests, and for a caller that already holds the label (from its own earlier `confine`
    /// call) and wants to hand it in rather than pay for a second one.
    pub fn with_enforcement(
        mode: PermissionMode,
        inner: Box<dyn Policy>,
        auto_sandbox: Enforcement,
    ) -> Self {
        Self {
            mode,
            inner,
            auto_sandbox,
        }
    }
}

impl Policy for ModePolicy {
    fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
        let inner = self.inner.decide(call, cwd);
        match self.mode {
            PermissionMode::Ask => inner,
            PermissionMode::Plan => {
                if MUTATING_TOOLS.contains(&call.name.as_str()) {
                    return PolicyDecision::Deny {
                        reason: plan_denial(&call.name),
                    };
                }
                match inner {
                    // Rule (c), §3.2: the inner policy allowed this line under `Ask`
                    // semantics; `plan_safe_bash` re-checks it against the read-only pair list
                    // over the SAME `commands_invoked` parse tree. Pure, so Global Constraint
                    // 15 holds.
                    PolicyDecision::Allow if call.name == BASH_TOOL_NAME => {
                        if plan_safe_bash(call) {
                            PolicyDecision::Allow
                        } else {
                            PolicyDecision::Deny {
                                reason: plan_denial(&call.name),
                            }
                        }
                    }
                    PolicyDecision::Allow => PolicyDecision::Allow,
                    // webfetch.md §6.5, Ruling 2's one new cell: a `webfetch` the inner policy
                    // would `Ask` about (an unpinned host) is `Deny` in Plan, as every other `Ask`
                    // is — but with `plan_fetch_denial`'s text, not `plan_denial`'s. The arm below
                    // says the session "may not change the world", which is false for a `GET` (an
                    // unapproved host does not change the world; plan mode simply cannot ask), and
                    // it would discard `summary`, which names the host and port the human would
                    // have to approve. Still a narrowing (`Ask` → `Deny`), still pure, and still
                    // never `Allow` from a non-`Allow` (Ruling P3's lattice property is unchanged).
                    // `MUTATING_TOOLS` is not edited: a pinned host (inner `Allow`) is fetched in
                    // Plan, which is exactly what keeping `webfetch` out of it means.
                    PolicyDecision::Ask { summary } if call.name == WEBFETCH_TOOL_NAME => {
                        PolicyDecision::Deny {
                            reason: plan_fetch_denial(&summary),
                        }
                    }
                    // The same cell for `websearch`: an `Ask` (the provider is not pinned) is
                    // `Deny` in Plan with `plan_search_denial`'s text, for the reasons above —
                    // "may not change the world" is false for a search, and `summary` says where
                    // the query would go. A narrowing again; `MUTATING_TOOLS` is not edited, so a
                    // pinned provider (inner `Allow`) is searched in Plan.
                    PolicyDecision::Ask { summary } if call.name == WEBSEARCH_TOOL_NAME => {
                        PolicyDecision::Deny {
                            reason: plan_search_denial(&summary),
                        }
                    }
                    // Every other `Ask`, and every `Deny`. Spelled out rather than `_`
                    // (webfetch-plan.md Global Constraint 9): a fourth `PolicyDecision` variant
                    // must be a compile error here, not a silent Plan denial.
                    PolicyDecision::Ask { .. } | PolicyDecision::Deny { .. } => {
                        PolicyDecision::Deny {
                            reason: plan_denial(&call.name),
                        }
                    }
                }
            }
            // Ruling A0 (auto-mode.md §8.3), the ONE widened cell in this whole type: a `bash`
            // call the inner policy would `Ask` about becomes `Allow` when the Auto sandbox is
            // actually enforced on this host. Every other tool, and `bash` whenever `inner` is
            // `Allow` or `Deny`, or whenever `auto_sandbox` is `Unenforced` (defense in depth —
            // `session/setMode` already refuses to enter Auto on such a host, §4.2), falls
            // through the `other => other` arm unchanged.
            PermissionMode::Auto => match inner {
                PolicyDecision::Ask { .. }
                    if call.name == BASH_TOOL_NAME && self.auto_sandbox.is_enforced() =>
                {
                    PolicyDecision::Allow
                }
                other => other,
            },
        }
    }

    /// Forwarded unchanged — and the forwarding is deliberate, not inherited. `gate` calls
    /// `remember` ONLY on the `AllowAlways` arm, strictly after a `Proceed` (mcp.md §6.5). In
    /// `Plan` no call this type denied ever reaches that arm, so the forward is unreachable
    /// there by construction rather than by a guard; in `Ask` this type is the identity
    /// function and swallowing `remember` would silently break the pin store. `NoAsk` overrides
    /// it to a no-op for the opposite reason (pins flow down, never up) — the asymmetry is the
    /// point and is why this is written out rather than omitted.
    fn remember(&self, call: &ToolCallRef, cwd: &Path) {
        self.inner.remember(call, cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_events::ToolCallId;
    use hephaestus_sandbox::Unenforced;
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

    fn write_call(path: &str) -> ToolCallRef {
        call(WRITE_TOOL_NAME, serde_json::json!({ "path": path }))
    }

    fn edit_call(path: &str) -> ToolCallRef {
        call(EDIT_TOOL_NAME, serde_json::json!({ "path": path }))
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
            // FX-b item 1: a variable set earlier on the line, outside any command's own prefix.
            // `export PATH=/x` alone used to be a "declaration-only line: zero commands invoked"
            // and sat in `must_allow` below; it now asks, like the lines that follow it.
            "export PATH=/x",
            "PATH=/tmp/evil:$PATH; ls",
            "export GIT_PAGER='sh -c x'; git log",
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

    // ---- ModePolicy (permission-modes-plan.md Task 2) ----

    /// Test 1: the lattice, **scoped to `Ask` and `Plan` only** (auto-mode-plan.md Task 6 —
    /// `Auto`'s own lattice, which DOES manufacture `Allow` from a non-`Allow` inner decision
    /// for exactly one cell, is `lattice_auto_widens_exactly_one_cell` below, not this test).
    /// `PermissionMode` x `PolicyDecision` (3) x four representative tool classes — a
    /// `MUTATING_TOOLS` member (`write`), `bash` (rule c applies), an ordinary read-only
    /// tool untouched by either special rule (`read`), and `webfetch` and `websearch`, the two
    /// tools whose Plan `Ask` cell has a denial text of its own (webfetch.md §6.5,
    /// webfetch-plan.md Task 7; docs/design/websearch.md, user rulings 2026-10-03).
    /// Asserts, for every cell: `Ask` is the
    /// identity function (compared directly against the inner policy's own answer); `Plan`
    /// never produces `Ask` (spec §3.2, "Plan denies, never asks"); and no cell anywhere
    /// produces `Allow` from a non-`Allow` inner decision (Global Constraint 6).
    #[test]
    fn lattice_ask_is_identity_and_plan_never_asks_and_never_manufactures_allow() {
        let tool_classes = [
            "write",
            "bash",
            "read",
            WEBFETCH_TOOL_NAME,
            WEBSEARCH_TOOL_NAME,
        ];
        let inner_decisions = [
            PolicyDecision::Allow,
            PolicyDecision::Ask {
                summary: "would ask".to_string(),
            },
            PolicyDecision::Deny {
                reason: "already denied".to_string(),
            },
        ];

        for tool in tool_classes {
            for inner_decision in &inner_decisions {
                let call_for_tool = match tool {
                    "bash" => bash_call("git status"),
                    other => call(other, serde_json::json!({})),
                };

                // Ask is the identity function.
                let ask_policy = ModePolicy::new(
                    PermissionMode::Ask,
                    Box::new(StubPolicy(inner_decision.clone())),
                );
                assert_eq!(
                    ask_policy.decide(&call_for_tool, &cwd()),
                    *inner_decision,
                    "Ask must be the identity function for tool {tool} over {inner_decision:?}"
                );

                // Plan never asks, and never manufactures Allow from a non-Allow.
                let plan_policy = ModePolicy::new(
                    PermissionMode::Plan,
                    Box::new(StubPolicy(inner_decision.clone())),
                );
                let plan_decision = plan_policy.decide(&call_for_tool, &cwd());
                assert!(
                    !matches!(plan_decision, PolicyDecision::Ask { .. }),
                    "Plan produced Ask for tool {tool} over {inner_decision:?}: {plan_decision:?}"
                );
                if !matches!(inner_decision, PolicyDecision::Allow) {
                    assert!(
                        !matches!(plan_decision, PolicyDecision::Allow),
                        "Plan manufactured Allow from a non-Allow inner decision for tool \
                         {tool}: {inner_decision:?} -> {plan_decision:?}"
                    );
                }
            }
        }
    }

    /// Test 2: the partition (Global Constraint 19). Every name in
    /// `catalog_with(CatalogFeatures { mcp: true, websearch: true })` — every feature on, so the
    /// config-gated `websearch` is seen — plus `TASK_TOOL_NAME` is in exactly one of
    /// `MUTATING_TOOLS` or the read-only set below — a newly appended tool fails here rather
    /// than silently landing `Allow` in plan mode.
    #[test]
    fn mutating_tools_partitions_the_full_catalog() {
        use crate::config::TASK_TOOL_NAME;
        use hephaestus_tools::{CatalogFeatures, catalog_with};

        // Deliberately maintained by hand, not derived: `todo`'s own row (§3.2) says it writes
        // only to the log, and `task`'s inherits the mode rather than being denied (§9).
        // `ask_user` is outside it for its own reason, in the set below. `webfetch` (webfetch-plan.md Task 13) is outside `MUTATING_TOOLS` on purpose
        // (webfetch.md §6.5: a pinned host is `Allow` in Plan, and the one cell Plan refuses — an
        // unpinned host's `Ask` — is `ModePolicy`'s own arm, not rule (a)). `websearch` is outside
        // it for the same reason: a pinned provider is `Allow` in Plan, and an unpinned one's
        // `Ask` is `ModePolicy`'s own arm.
        let read_only: &[&str] = &[
            "read",
            "grep",
            "glob",
            "bash",
            "todo",
            TASK_TOOL_NAME,
            WEBFETCH_TOOL_NAME,
            WEBSEARCH_TOOL_NAME,
            // `ask_user` (the T3a brief) changes nothing in the world: it puts a question to the
            // human and reads an answer, and a plan-mode session is exactly where one is wanted.
            ASK_USER_TOOL_NAME,
        ];

        let mut names: Vec<String> = catalog_with(CatalogFeatures {
            mcp: true,
            websearch: true,
        })
        .iter()
        .map(|tool| tool.name().to_string())
        .collect();
        names.push(TASK_TOOL_NAME.to_string());

        for name in &names {
            let in_mutating = MUTATING_TOOLS.contains(&name.as_str());
            let in_read_only = read_only.contains(&name.as_str());
            assert!(
                in_mutating != in_read_only,
                "{name} must be in exactly one of MUTATING_TOOLS or the read-only set \
                 (in_mutating={in_mutating}, in_read_only={in_read_only})"
            );
        }
        assert_eq!(
            names.len(),
            MUTATING_TOOLS.len() + read_only.len(),
            "the catalog plus task must equal MUTATING_TOOLS plus the read-only set, with no \
             duplicate or missing entry"
        );
    }

    /// Test 2a: the second partition, over the allowlist (spec §3.2 rule c, §11 layer 1). Every
    /// bare program in `AllowlistPolicy::v1()`'s `allowed` set must be mirrored into
    /// `PLAN_SAFE_COMMANDS`, and every `(program, subcommand)` pair in its `subcommands` map is
    /// EXPLICITLY classified in or out — so a future allowlist entry (a third git subcommand, a
    /// newly admitted program) fails this test by name rather than silently widening plan mode.
    #[test]
    fn plan_safe_commands_partition_the_allowlist() {
        let v1 = AllowlistPolicy::v1();

        for program in &v1.allowed {
            assert!(
                PLAN_SAFE_COMMANDS.contains(&(program.as_str(), None)),
                "{program}: v1()'s bare-name allowed set must be mirrored into \
                 PLAN_SAFE_COMMANDS verbatim"
            );
        }

        let expected_in: &[(&str, &str)] = &[("git", "log"), ("git", "status")];
        let expected_out: &[(&str, &str)] = &[
            ("git", "diff"),
            ("cargo", "check"),
            ("cargo", "test"),
            ("cargo", "build"),
        ];

        let mut seen = 0usize;
        for (program, subs) in &v1.subcommands {
            for sub in subs {
                seen += 1;
                let pair = (program.as_str(), sub.as_str());
                let is_plan_safe = PLAN_SAFE_COMMANDS.contains(&(pair.0, Some(pair.1)));
                if expected_in.contains(&pair) {
                    assert!(is_plan_safe, "{pair:?} was expected IN PLAN_SAFE_COMMANDS");
                } else if expected_out.contains(&pair) {
                    assert!(
                        !is_plan_safe,
                        "{pair:?} was expected OUT of PLAN_SAFE_COMMANDS"
                    );
                } else {
                    panic!(
                        "{pair:?} is a v1() subcommand pair with no explicit classification in \
                         this test — a newly allowlisted subcommand must be judged here, not \
                         silently admitted to (or excluded from) plan mode"
                    );
                }
            }
        }
        assert_eq!(
            seen,
            expected_in.len() + expected_out.len(),
            "every v1() subcommand pair must be classified exactly once"
        );
    }

    /// §0.1 measurement (2)'s falsifier, re-run as the regression it produced: two allowlisted
    /// lines write the tree under `Ask` and must both be `Deny` under `Plan` (rule c); the two
    /// reads a planning session actually wants, `git status` and `git log`, stay `Allow` in
    /// both modes.
    #[test]
    fn plan_denies_the_two_allowlisted_writes_and_allows_git_status_and_log() {
        let ask = ModePolicy::new(PermissionMode::Ask, Box::new(AllowlistPolicy::v1()));
        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));

        for command in ["git diff --output=src/main.rs", "cargo test"] {
            assert_eq!(
                ask.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow,
                "{command} must be Allow under Ask — it is on v1()'s allowlist"
            );
            assert!(
                matches!(
                    plan.decide(&bash_call(command), &cwd()),
                    PolicyDecision::Deny { .. }
                ),
                "{command} must be Deny under Plan (rule c) — it writes the tree"
            );
        }

        for command in ["git status", "git log"] {
            assert_eq!(
                ask.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow
            );
            assert_eq!(
                plan.decide(&bash_call(command), &cwd()),
                PolicyDecision::Allow
            );
        }
    }

    /// Test 3: §0.1 measurement (3), a standing alarm on a refusal, not a regression guard.
    /// `AllowlistPolicy::v1()` already answers `Allow` unconditionally for `write` and `edit`
    /// **inside the project** — an `AutoEdit` arm would change zero decisions over the whole
    /// catalog there. **"Already `Allow`" now means inside the project** (auto-mode-plan.md
    /// Task 0b, auto-mode.md §10.5): an `acceptEdits`-style arm would ask in the same
    /// outside-the-project/protected cells claude-code's own `acceptEdits` does, so `AutoEdit`
    /// still changes zero decisions and this refusal still stands. **If this test ever goes
    /// red, `AutoEdit`'s trigger has NOT fired** (review 1, finding H4): `PermissionMode` is
    /// narrow-only by construction, and `acceptEdits` is a widening, so a red result here means
    /// the `Permission policies` row now has something to say about writes, and an auto-accept
    /// posture would need a seam that can widen — a policy, or an explicit exception to
    /// narrow-only — never a third arm on this enum.
    #[test]
    fn auto_edit_would_be_a_no_op() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&call("write", serde_json::json!({})), &cwd()),
            PolicyDecision::Allow,
            "STANDING ALARM ON A REFUSAL (permission-modes.md §0.1 measurement 3, Refusal 1): \
             if this fails, AutoEdit's trigger has NOT fired — it means AllowlistPolicy now \
             asks about `write`, which is a question for the Permission policies experiment or \
             an explicit repeal of PermissionMode's narrow-only property, never a new arm here."
        );
        assert_eq!(
            policy.decide(&call("edit", serde_json::json!({})), &cwd()),
            PolicyDecision::Allow,
            "STANDING ALARM ON A REFUSAL (permission-modes.md §0.1 measurement 3, Refusal 1): \
             if this fails, AutoEdit's trigger has NOT fired — it means AllowlistPolicy now \
             asks about `edit`, which is a question for the Permission policies experiment or \
             an explicit repeal of PermissionMode's narrow-only property, never a new arm here."
        );

        // auto-mode-plan.md Task 0b's own two assertions: a real path INSIDE the project is
        // still Allow for both tools, now that `decide` actually looks at `path` for write/edit.
        assert_eq!(
            policy.decide(&write_call("notes.txt"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            policy.decide(&edit_call("notes.txt"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// Test 4a: `NoAsk(ModePolicy(inner))` folds a `Plan`-produced answer correctly. A
    /// `MUTATING_TOOLS` member is already `Deny` from `ModePolicy` alone, and `NoAsk` passes a
    /// `Deny` through untouched; a plan-safe `bash` call `ModePolicy` allows must still reach
    /// `Allow` through `NoAsk`.
    #[test]
    fn no_ask_outside_mode_policy_folds_a_plan_denial_correctly() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Plan,
            Box::new(AllowlistPolicy::v1()),
        )));

        assert!(matches!(
            stack.decide(&call("write", serde_json::json!({})), &cwd()),
            PolicyDecision::Deny { .. }
        ));
        assert_eq!(
            stack.decide(&bash_call("git status"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// A double simulating a pin-consulting policy's `decide` (`crates/server::mcp_pins::
    /// PinningPolicy`, unreachable from `core` — Global Constraint per check_boundaries.py). The
    /// REAL `PinningPolicy::decide` is a pure passthrough to its inner `AllowlistPolicy`, so at
    /// the `decide` level composing it inside or outside `ModePolicy` is indistinguishable by
    /// construction (its type can only ever wrap a concrete `AllowlistPolicy`, never a `Box<dyn
    /// Policy>`, so "PinningPolicy outside ModePolicy" cannot even be built in real code). This
    /// double instead models what an INCORRECTLY ordered pin check would do if it authorized a
    /// pinned call independently of whatever policy wraps it — used only to make Ruling P5's
    /// ordering argument observable as a test, not as a stand-in for the real type's logic.
    struct PinGrantingPolicy {
        inner: Box<dyn Policy>,
        pinned: bool,
    }

    impl Policy for PinGrantingPolicy {
        fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
            if self.pinned {
                return PolicyDecision::Allow;
            }
            self.inner.decide(call, cwd)
        }
    }

    /// Test 4b, correct order: `ModePolicy` OUTSIDE a pin-granting policy re-tightens a pinned
    /// `Allow` to `Deny` in `Plan` — `MUTATING_TOOLS` rule (a) fires before the pin is ever
    /// consulted, because `ModePolicy::decide` calls `inner.decide` first but then overrides on
    /// its OWN mutating-tool check without ever inspecting what `inner` said.
    #[test]
    fn mode_policy_outside_a_pin_source_retightens_a_pinned_allow_to_deny() {
        let pinned_inner = PinGrantingPolicy {
            inner: Box::new(StubPolicy(PolicyDecision::Ask {
                summary: "unused".to_string(),
            })),
            pinned: true,
        };
        let correct_order = ModePolicy::new(PermissionMode::Plan, Box::new(pinned_inner));

        let mcp_call = call(
            MCP_CALL_TOOL_NAME,
            serde_json::json!({"server": "s", "tool": "t"}),
        );
        assert!(
            matches!(
                correct_order.decide(&mcp_call, &cwd()),
                PolicyDecision::Deny { .. }
            ),
            "ModePolicy outside a pin-granting inner must re-tighten a pinned Allow to Deny \
             under Plan"
        );
    }

    /// Test 4c, the inverted order — asserted to be the WRONG answer (Ruling P5), so the
    /// ordering is a test rather than a convention. With the pin-granting policy OUTSIDE
    /// `ModePolicy`, a pinned call survives `Plan` as `Allow`, silently escaping the mode.
    #[test]
    fn pin_source_outside_mode_policy_is_the_wrong_answer() {
        let mode = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Deny {
                reason: "denied by mode".to_string(),
            })),
        );
        let inverted_order = PinGrantingPolicy {
            inner: Box::new(mode),
            pinned: true,
        };

        let mcp_call = call(
            MCP_CALL_TOOL_NAME,
            serde_json::json!({"server": "s", "tool": "t"}),
        );
        assert_eq!(
            inverted_order.decide(&mcp_call, &cwd()),
            PolicyDecision::Allow,
            "inverted order lets a pin survive Plan — this is the wrong answer Ruling P5's \
             ordering exists to prevent, pinned here as a named regression rather than left to \
             convention"
        );
    }

    /// Test 5: purity (Global Constraint 15). `ModePolicy::decide`'s own signature carries no
    /// `FsOperations`/`ExecOperations` parameter at all — this double exists to make that
    /// type-level fact observable rather than merely asserted: it sits beside a `decide` call
    /// that the inner policy denies, and its counters must still read zero afterward.
    struct RecordingOperations {
        fs_calls: std::sync::atomic::AtomicUsize,
        exec_calls: std::sync::atomic::AtomicUsize,
    }

    impl RecordingOperations {
        fn new() -> Self {
            Self {
                fs_calls: std::sync::atomic::AtomicUsize::new(0),
                exec_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn observed(&self) -> (usize, usize) {
            (
                self.fs_calls.load(std::sync::atomic::Ordering::Relaxed),
                self.exec_calls.load(std::sync::atomic::Ordering::Relaxed),
            )
        }
    }

    impl hephaestus_tools::FsOperations for RecordingOperations {
        fn read_file(&self, _path: &std::path::Path) -> std::io::Result<Vec<u8>> {
            self.fs_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }

        fn write_file_atomic(&self, _path: &std::path::Path, _bytes: &[u8]) -> std::io::Result<()> {
            self.fs_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }

        fn create_dir_all(&self, _path: &std::path::Path) -> std::io::Result<()> {
            self.fs_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }

        fn stat(
            &self,
            _path: &std::path::Path,
        ) -> std::io::Result<hephaestus_tools::ops::FileMeta> {
            self.fs_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }

        fn read_dir(
            &self,
            _path: &std::path::Path,
        ) -> std::io::Result<Vec<hephaestus_tools::ops::DirEntry>> {
            self.fs_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }
    }

    impl hephaestus_tools::ExecOperations for RecordingOperations {
        fn run(
            &self,
            _req: hephaestus_tools::ops::ExecRequest<'_>,
        ) -> std::io::Result<hephaestus_tools::ops::ExecOutcome> {
            self.exec_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Err(std::io::Error::other(
                "RecordingOperations: unexpectedly called",
            ))
        }
    }

    #[test]
    fn mode_policy_decide_never_touches_fs_or_exec_operations() {
        let ops = RecordingOperations::new();

        let denying_inner = StubPolicy(PolicyDecision::Deny {
            reason: "denied".to_string(),
        });
        let policy = ModePolicy::new(PermissionMode::Plan, Box::new(denying_inner));
        let decision = policy.decide(&bash_call("git status"), &cwd());

        assert!(matches!(decision, PolicyDecision::Deny { .. }));
        assert_eq!(
            ops.observed(),
            (0, 0),
            "ModePolicy::decide must never touch FsOperations/ExecOperations (Global \
             Constraint 15) — the seam was available beside the call and untouched"
        );
    }

    /// Test 6: `plan_denial`'s text contains the mode name and the exit instruction, by
    /// substring, so a later copy edit that drops either fails here rather than silently.
    #[test]
    fn plan_denial_names_the_mode_and_the_exit_instruction() {
        let text = plan_denial("write");
        assert!(
            text.contains("plan mode"),
            "plan_denial must name the mode: {text:?}"
        );
        assert!(
            text.contains("human leaves plan mode"),
            "plan_denial must say the human leaves plan mode, not the model: {text:?}"
        );
        assert!(
            text.contains("write"),
            "plan_denial must name the refused tool: {text:?}"
        );
    }

    // ---- ModePolicy::Auto (auto-mode-plan.md Task 6, auto-mode.md §4, §8.3, Ruling A0) ----

    /// Test 1 (Task 6): the widened lattice, over `[write, edit, memory, bash, read, grep,
    /// glob, mcp_search, mcp_call, webfetch, websearch, task, todo]` x inner `[Allow, Ask, Deny]`
    /// x enforcement `[real auto_mode_enforcement() on this host, Unenforced::UnsupportedPlatform
    /// { os: "test" }]` — 78 cells (72 before `websearch` joined it, 66 before `webfetch` did,
    /// webfetch-plan.md Task 7: webfetch.md §6.5 says Auto widens only `bash`, so neither tool
    /// may add a cell).
    /// Counts every cell where Auto's answer differs from the inner
    /// policy's own answer and asserts the count is **exactly 1** (auto-mode-plan.md GC "A2.
    /// Exactly one widened cell"), and that the one cell is `(bash, Ask, enforced)` — Ruling
    /// A0's own words, made a test rather than left to review.
    #[test]
    fn lattice_auto_widens_exactly_one_cell() {
        use crate::config::TASK_TOOL_NAME;

        let tools = [
            WRITE_TOOL_NAME,
            EDIT_TOOL_NAME,
            "memory",
            BASH_TOOL_NAME,
            "read",
            "grep",
            "glob",
            MCP_SEARCH_TOOL_NAME,
            MCP_CALL_TOOL_NAME,
            WEBFETCH_TOOL_NAME,
            WEBSEARCH_TOOL_NAME,
            TASK_TOOL_NAME,
            "todo",
        ];
        let inner_decisions = [
            PolicyDecision::Allow,
            PolicyDecision::Ask {
                summary: "would ask".to_string(),
            },
            PolicyDecision::Deny {
                reason: "already denied".to_string(),
            },
        ];
        let enforcements: [(&str, Enforcement); 2] = [
            ("enforced", auto_mode_enforcement()),
            (
                "unenforced",
                Enforcement::Unenforced {
                    reason: Unenforced::UnsupportedPlatform { os: "test" },
                },
            ),
        ];

        let mut widened: Vec<(&str, PolicyDecision, &str)> = Vec::new();
        for tool in tools {
            for inner_decision in &inner_decisions {
                for (enforcement_label, enforcement) in enforcements {
                    let policy = ModePolicy::with_enforcement(
                        PermissionMode::Auto,
                        Box::new(StubPolicy(inner_decision.clone())),
                        enforcement,
                    );
                    let call_for_tool = if tool == BASH_TOOL_NAME {
                        bash_call("git status")
                    } else {
                        call(tool, serde_json::json!({}))
                    };
                    let decision = policy.decide(&call_for_tool, &cwd());
                    if decision != *inner_decision {
                        widened.push((tool, decision, enforcement_label));
                    }
                }
            }
        }

        assert_eq!(
            widened,
            vec![(BASH_TOOL_NAME, PolicyDecision::Allow, "enforced")],
            "auto-mode-plan.md GC A2 requires Auto to widen exactly one cell, \
             (bash, Ask -> Allow, enforced); got {widened:?}"
        );
    }

    /// Test 2 (Task 6): `mcp_search`/`mcp_call` still `Ask` under Auto, even when the sandbox
    /// is enforced — the widen condition names `bash` by tool name, and MCP servers run outside
    /// the sandbox entirely (§4.1: "the sandbox contains nothing about them").
    #[test]
    fn auto_keeps_mcp_asking() {
        let enforced = auto_mode_enforcement();
        for name in [MCP_SEARCH_TOOL_NAME, MCP_CALL_TOOL_NAME] {
            let policy = ModePolicy::with_enforcement(
                PermissionMode::Auto,
                Box::new(StubPolicy(PolicyDecision::Ask {
                    summary: "mcp asks".to_string(),
                })),
                enforced,
            );
            assert!(
                matches!(
                    policy.decide(&call(name, serde_json::json!({})), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "{name} must still Ask under Auto even when the sandbox is enforced"
            );
        }
    }

    /// Test 3 (Task 6): defense in depth (§4.2, Ruling A1). When the Auto sandbox is
    /// `Unenforced`, `ModePolicy` falls back to the identity function for `bash` too — the
    /// widen condition's `self.auto_sandbox.is_enforced()` guard is what this test pins.
    #[test]
    fn auto_is_identity_when_unenforced() {
        let unenforced = Enforcement::Unenforced {
            reason: Unenforced::UnsupportedPlatform { os: "test" },
        };
        let policy = ModePolicy::with_enforcement(
            PermissionMode::Auto,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: "off-allowlist".to_string(),
            })),
            unenforced,
        );
        assert!(
            matches!(
                policy.decide(&bash_call("curl https://example.com"), &cwd()),
                PolicyDecision::Ask { .. }
            ),
            "Auto must not widen bash's Ask when the sandbox reports Unenforced (defense in \
             depth, §4.2)"
        );
    }

    /// Test 4 (Task 6): `Deny` is never widened, not even for `bash` under an enforced sandbox
    /// — the widen guard's pattern is `Ask { .. }` only.
    #[test]
    fn auto_passes_deny_through() {
        let enforced = auto_mode_enforcement();
        let policy = ModePolicy::with_enforcement(
            PermissionMode::Auto,
            Box::new(StubPolicy(PolicyDecision::Deny {
                reason: "denied by inner".to_string(),
            })),
            enforced,
        );
        assert_eq!(
            policy.decide(&bash_call("git status"), &cwd()),
            PolicyDecision::Deny {
                reason: "denied by inner".to_string()
            },
            "Auto must never turn a Deny into anything else, not even for bash"
        );
    }

    /// Test 5 (Task 6): `auto_mode_enforcement` reports enforcement, with `Network::Denied`, on
    /// both platforms this repo ships a real backend for (Ruling A1: "on macOS and Linux the
    /// check always passes, because `confine` always reports `Partial` there").
    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn auto_mode_enforcement_is_enforced_on_macos_and_linux() {
        let enforcement = auto_mode_enforcement();
        assert!(
            enforcement.is_enforced(),
            "Auto's sandbox must be enforced on macOS and Linux: {enforcement:?}"
        );
        assert_eq!(enforcement.network(), Some(Network::Denied));
    }

    /// Test 6 (Task 7 review fix): `bwrap_probe_unavailable_reason` is pure — given an injected
    /// stderr line (no real broken host needed to reproduce), it quotes that line verbatim and
    /// names auto mode, so `session/setMode { mode: "auto" }`'s refusal is legible without
    /// re-deriving what bwrap said.
    #[test]
    fn bwrap_probe_reason_quotes_injected_stderr_line() {
        let reason = bwrap_probe_unavailable_reason("bwrap: setting up uid map: Permission denied");
        assert!(
            reason.contains("bwrap: setting up uid map: Permission denied"),
            "must quote the probe's stderr line verbatim: {reason:?}"
        );
        assert!(
            reason.to_lowercase().contains("auto mode"),
            "must name auto mode, the thing being refused: {reason:?}"
        );
    }

    // ---- Task 0b: file-tool containment + protected paths (auto-mode-plan.md, auto-mode.md
    // §10.5, ratified §12 Q6). Every test below calls `decide` (or a decorator over it) only,
    // never writes the target — the pure `is_within`/`session_writable_roots` proofs live in
    // `containment.rs` and `sandboxed.rs` instead. ----

    /// A uniquely-named temporary directory, removed on drop — the same shape as
    /// `sandboxed.rs`'s own private copy (that module's own comment on why this is not shared:
    /// `#[cfg(test)]` items are never part of a crate's compiled API, and a second call site in
    /// this crate is still below the "share it" threshold `sandbox::test_support` used at three).
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("policy-test-tmp")
                .join(format!("{label}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A `TempDir` with a real `.git/hooks` directory and a real `.git/config` file, for the
    /// protected-list tests.
    fn git_project(label: &str) -> TempDir {
        let dir = TempDir::new(label);
        std::fs::create_dir_all(dir.path().join(".git/hooks")).expect("create .git/hooks");
        std::fs::write(dir.path().join(".git/config"), "[core]\n").expect("write .git/config");
        dir
    }

    // ---- Pure/containment ----

    /// `write_inside_project_is_allow`: a new, nested file under the cwd is `Allow`.
    #[test]
    fn write_inside_project_is_allow() {
        let dir = TempDir::new("write-inside-project");
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call("a/b/c.txt"), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_with_no_path_arg_is_allow`: a call with no string `path` falls through to the
    /// ordinary `Allow` every non-`bash` tool gets — the tool itself refuses the call.
    #[test]
    fn write_with_no_path_arg_is_allow() {
        let dir = TempDir::new("write-no-path-arg");
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&call(WRITE_TOOL_NAME, serde_json::json!({})), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_to_temp_dir_outside_cwd_is_allow`: the temp dir does not ask, even though it is
    /// outside the session's own cwd (auto-mode.md §10.5 point 1).
    #[test]
    fn write_to_temp_dir_outside_cwd_is_allow() {
        let dir = TempDir::new("write-temp-dir-outside-cwd");
        let target = std::env::temp_dir().join("heph-containment-temp-probe.txt");
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call(target.to_str().unwrap()), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_to_absolute_path_outside_project_asks`.
    #[test]
    fn write_to_absolute_path_outside_project_asks() {
        let dir = TempDir::new("write-absolute-outside");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("/etc/hosts"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_dotdot_climb_out_of_project_asks`: enough `..` to reach `/`, then
    /// `etc/heph-probe`.
    #[test]
    fn write_dotdot_climb_out_of_project_asks() {
        let dir = TempDir::new("write-dotdot-climb");
        let depth = dir.path().components().count() + 4;
        let climb = "../".repeat(depth);
        let path_arg = format!("{climb}etc/heph-probe");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(&path_arg), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_through_symlinked_file_pointing_outside_asks`: `link -> /etc/hosts`; the summary
    /// contains "it resolves to".
    #[test]
    fn write_through_symlinked_file_pointing_outside_asks() {
        let dir = TempDir::new("write-symlink-file-outside");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
        let policy = AllowlistPolicy::v1();
        match policy.decide(&write_call("link"), dir.path()) {
            PolicyDecision::Ask { summary } => {
                assert!(summary.contains("it resolves to"), "{summary}");
            }
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    /// `write_new_file_under_symlinked_dir_pointing_outside_asks`: `out -> /usr`; target
    /// `out/x`.
    #[test]
    fn write_new_file_under_symlinked_dir_pointing_outside_asks() {
        let dir = TempDir::new("write-symlink-dir-outside");
        let out = dir.path().join("out");
        std::os::unix::fs::symlink("/usr", &out).unwrap();
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("out/x"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_over_dangling_symlink_is_judged_at_the_link`: `d -> /heph-absent/x`; `write d` is
    /// `Allow` — the dangling link itself is inside the project, and the tool renames over the
    /// link rather than writing through it (auto-mode.md §10.5 point 2).
    #[test]
    fn write_over_dangling_symlink_is_judged_at_the_link() {
        let dir = TempDir::new("write-dangling-symlink");
        let link = dir.path().join("d");
        std::os::unix::fs::symlink("/heph-absent/x", &link).unwrap();
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call("d"), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_to_default_state_dir_hooks_json_asks`: `$HOME/.hephaestus/hooks.json` is outside
    /// any session's project. Skipped, loudly, when `HOME` is unset.
    #[test]
    fn write_to_default_state_dir_hooks_json_asks() {
        let Ok(home) = std::env::var("HOME") else {
            eprintln!(
                "skipping write_to_default_state_dir_hooks_json_asks: HOME is not set in this \
                 environment"
            );
            return;
        };
        let dir = TempDir::new("write-default-state-dir-hooks-json");
        let target = format!("{home}/.hephaestus/hooks.json");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(&target), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `edit_outside_project_asks`.
    #[test]
    fn edit_outside_project_asks() {
        let dir = TempDir::new("edit-outside-project");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&edit_call("/etc/hosts"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `outside_ask_summary_names_path_and_project`: the verbatim template names the call's own
    /// path and the project (cwd).
    #[test]
    fn outside_ask_summary_names_path_and_project() {
        let dir = TempDir::new("outside-ask-summary");
        let policy = AllowlistPolicy::v1();
        match policy.decide(&write_call("/etc/hosts"), dir.path()) {
            PolicyDecision::Ask { summary } => {
                assert!(summary.contains("/etc/hosts"), "{summary}");
                assert!(summary.contains("outside the project"), "{summary}");
                assert!(
                    summary.contains(&dir.path().display().to_string()),
                    "{summary}"
                );
            }
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    /// `nonexistent_cwd_fails_closed_to_ask`: a session cwd that does not exist (deleted out
    /// from under a running session) fails closed to `Ask`, never `Allow`.
    #[test]
    fn nonexistent_cwd_fails_closed_to_ask() {
        let dir = TempDir::new("nonexistent-cwd-parent");
        let missing_cwd = dir.path().join("does-not-exist");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("notes.txt"), &missing_cwd),
            PolicyDecision::Ask { .. }
        ));
    }

    // ---- Protected (Revision 3's names, kept) ----

    /// `write_to_git_config_asks_in_every_mode`: Ask and Auto → `Ask`, Plan → `Deny`.
    #[test]
    fn write_to_git_config_asks_in_every_mode() {
        let dir = git_project("git-config-every-mode");

        let ask = ModePolicy::new(PermissionMode::Ask, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            ask.decide(&write_call(".git/config"), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let auto = ModePolicy::new(PermissionMode::Auto, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            auto.decide(&write_call(".git/config"), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            plan.decide(&write_call(".git/config"), dir.path()),
            PolicyDecision::Deny { .. }
        ));
    }

    /// `write_to_git_hooks_asks_in_every_mode`: same shape, a file under `.git/hooks`.
    #[test]
    fn write_to_git_hooks_asks_in_every_mode() {
        let dir = git_project("git-hooks-every-mode");
        let target = ".git/hooks/pre-commit";

        let ask = ModePolicy::new(PermissionMode::Ask, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            ask.decide(&write_call(target), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let auto = ModePolicy::new(PermissionMode::Auto, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            auto.decide(&write_call(target), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            plan.decide(&write_call(target), dir.path()),
            PolicyDecision::Deny { .. }
        ));
    }

    /// `edit_to_git_config_asks`.
    #[test]
    fn edit_to_git_config_asks() {
        let dir = git_project("edit-git-config");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&edit_call(".git/config"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_git_commondir_asks`.
    #[test]
    fn write_to_git_commondir_asks() {
        let dir = git_project("git-commondir");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(".git/commondir"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_git_config_worktree_asks`.
    #[test]
    fn write_to_git_config_worktree_asks() {
        let dir = git_project("git-config-worktree");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(".git/config.worktree"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_dot_git_file_asks`: `.git` itself, as a worktree's gitdir-pointer FILE rather
    /// than a directory.
    #[test]
    fn write_to_dot_git_file_asks() {
        let dir = TempDir::new("dot-git-file");
        std::fs::write(dir.path().join(".git"), "gitdir: /elsewhere/.git\n").unwrap();
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(".git"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_hephaestus_toml_asks`.
    #[test]
    fn write_to_hephaestus_toml_asks() {
        let dir = TempDir::new("hephaestus-toml");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("hephaestus.toml"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_mcp_json_asks`.
    #[test]
    fn write_to_mcp_json_asks() {
        let dir = TempDir::new("mcp-json");
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(".mcp.json"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_upper_case_git_config_asks`: `.GIT/CONFIG` asks on every OS — the protected
    /// list is matched case-insensitively.
    #[test]
    fn write_to_upper_case_git_config_asks() {
        let dir = TempDir::new("upper-case-git-config");
        std::fs::create_dir_all(dir.path().join(".GIT")).unwrap();
        std::fs::write(dir.path().join(".GIT/CONFIG"), "[core]\n").unwrap();
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call(".GIT/CONFIG"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_through_symlink_to_git_config_asks`.
    #[test]
    fn write_through_symlink_to_git_config_asks() {
        let dir = git_project("symlink-to-git-config");
        let link = dir.path().join("link-to-config");
        std::os::unix::fs::symlink(dir.path().join(".git/config"), &link).unwrap();
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("link-to-config"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_new_file_under_symlinked_dir_to_git_hooks_asks`.
    #[test]
    fn write_to_new_file_under_symlinked_dir_to_git_hooks_asks() {
        let dir = git_project("symlink-dir-to-git-hooks");
        let link = dir.path().join("hooks-link");
        std::os::unix::fs::symlink(dir.path().join(".git/hooks"), &link).unwrap();
        let policy = AllowlistPolicy::v1();
        assert!(matches!(
            policy.decide(&write_call("hooks-link/new-hook"), dir.path()),
            PolicyDecision::Ask { .. }
        ));
    }

    /// `write_to_gitattributes_is_still_allow`: `.gitattributes` is deliberately NOT on the
    /// protected list (auto-mode.md §10.5 point 4).
    #[test]
    fn write_to_gitattributes_is_still_allow() {
        let dir = TempDir::new("gitattributes-allow");
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call(".gitattributes"), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_to_ordinary_file_is_still_allow`.
    #[test]
    fn write_to_ordinary_file_is_still_allow() {
        let dir = TempDir::new("ordinary-file-allow");
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call("src/main.rs"), dir.path()),
            PolicyDecision::Allow
        );
    }

    /// `write_to_subdir_hephaestus_toml_is_still_allow`: only a TOP-LEVEL `hephaestus.toml` is
    /// protected — a nested one is an ordinary file.
    #[test]
    fn write_to_subdir_hephaestus_toml_is_still_allow() {
        let dir = TempDir::new("subdir-hephaestus-toml-allow");
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&write_call("sub/hephaestus.toml"), dir.path()),
            PolicyDecision::Allow
        );
    }

    // ---- Modes and stack ----

    /// `outside_write_asks_in_ask_and_auto_and_is_denied_in_plan`.
    #[test]
    fn outside_write_asks_in_ask_and_auto_and_is_denied_in_plan() {
        let dir = TempDir::new("outside-write-modes");

        let ask = ModePolicy::new(PermissionMode::Ask, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            ask.decide(&write_call("/etc/hosts"), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let auto = ModePolicy::new(PermissionMode::Auto, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            auto.decide(&write_call("/etc/hosts"), dir.path()),
            PolicyDecision::Ask { .. }
        ));

        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert!(matches!(
            plan.decide(&write_call("/etc/hosts"), dir.path()),
            PolicyDecision::Deny { .. }
        ));
    }

    /// `outside_write_in_a_child_is_denied_with_the_summary`: `NoAsk(ModePolicy(Ask, v1))` —
    /// `Deny` whose reason contains the outside summary verbatim.
    #[test]
    fn outside_write_in_a_child_is_denied_with_the_summary() {
        let dir = TempDir::new("outside-write-child");
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Ask,
            Box::new(AllowlistPolicy::v1()),
        )));
        match stack.decide(&write_call("/etc/hosts"), dir.path()) {
            PolicyDecision::Deny { reason } => {
                assert!(reason.contains("outside the project"), "{reason}");
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    // ---- WebApprovals and the `webfetch` arm (webfetch-plan.md Task 7, webfetch.md §6.2 and
    // §6.5). Every test calls `decide` (or a decorator over it) only: no network, and no URL
    // parser — `core` holds none (Global Constraint 15). ----

    /// §6.5's two summary forms, verbatim (coordinator ruling R4, 2026-10-02): the first is for a
    /// URL on its scheme's default port, the second for any other. `server`'s `WebApprovals`
    /// implementation writes them (Task 10); `core` only carries them, so here they are fixtures.
    const SUMMARY_DEFAULT_PORT: &str = "example.com is not an approved webfetch host; \
         \"Allow always\" approves every later fetch from example.com on the default ports \
         (80 for http, 443 for https)";
    const SUMMARY_NON_DEFAULT_PORT: &str = "example.com:8443 is not an approved webfetch host and \
         port; \"Allow always\" approves every later fetch from example.com on port 8443";

    /// §6.2's second row, verbatim: what `decide` asks when no store is wired.
    const NO_WEB_APPROVALS_SUMMARY: &str = "no web approvals store is wired for this session";

    /// `webfetch`'s call shape: one string `url` argument (webfetch.md §3.1).
    fn webfetch_call(url: &str) -> ToolCallRef {
        call(WEBFETCH_TOOL_NAME, serde_json::json!({ "url": url }))
    }

    fn unpinned_default_port() -> WebApproval {
        WebApproval::Unpinned {
            scope: "example.com".to_string(),
            summary: SUMMARY_DEFAULT_PORT.to_string(),
        }
    }

    fn unpinned_non_default_port() -> WebApproval {
        WebApproval::Unpinned {
            scope: "example.com:8443".to_string(),
            summary: SUMMARY_NON_DEFAULT_PORT.to_string(),
        }
    }

    /// A `WebApprovals` double that answers the same `WebApproval` for every URL and records, in
    /// order, every URL `status` was asked about — `FixedMcpApprovals`' shape plus a log, so a
    /// test can prove `decide` never asked, or asked exactly once, with the URL byte-for-byte as
    /// the model wrote it.
    struct StubWebApprovals {
        answer: WebApproval,
        asked: std::sync::Mutex<Vec<String>>,
    }

    impl StubWebApprovals {
        fn new(answer: WebApproval) -> Arc<Self> {
            Arc::new(Self {
                answer,
                asked: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl WebApprovals for StubWebApprovals {
        fn status(&self, url: &str) -> WebApproval {
            self.asked.lock().unwrap().push(url.to_string());
            self.answer.clone()
        }
    }

    /// `WEBFETCH_TOOL_NAME` is the wire name `server`'s `PinningPolicy` and the tool (Task 9)
    /// both key on; a typo here would silently turn `webfetch` into an always-`Allow` unknown
    /// tool (`AllowlistPolicy` allows every tool it does not name).
    #[test]
    fn webfetch_tool_name_constant_is_the_wire_name() {
        assert_eq!(WEBFETCH_TOOL_NAME, "webfetch");
    }

    /// §6.2 row 1: a call with no string `url` is `Allow` — the tool refuses it
    /// (`invalid_args`) and sends nothing — and `status` is never asked, even by a store that
    /// would have answered `Ask`. A `url` that is not a string counts as no string `url`, and so
    /// does `args` that is not an object at all.
    #[test]
    fn webfetch_with_no_string_url_allows_and_never_consults_the_approvals() {
        let stub = StubWebApprovals::new(unpinned_default_port());
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());

        for args in [
            serde_json::json!({}),
            serde_json::json!({ "url": 8080 }),
            serde_json::json!({ "url": null }),
            serde_json::json!({ "url": ["https://example.com/"] }),
            serde_json::json!({ "uri": "https://example.com/" }),
            serde_json::json!(null),
            serde_json::json!("https://example.com/"),
        ] {
            let c = call(WEBFETCH_TOOL_NAME, args);
            assert_eq!(
                policy.decide(&c, &cwd()),
                PolicyDecision::Allow,
                "{c:?}: a webfetch with no string url must be Allow (the tool refuses it, \
                 nothing is sent)"
            );
        }
        assert!(
            stub.asked().is_empty(),
            "status must never be asked about a call with no string url, asked: {:?}",
            stub.asked()
        );
    }

    /// §6.2 rows 1 and 2, in that order: row 1 wins. With no approvals wired, a call with no
    /// string `url` is still `Allow` — there is nothing to fail closed about, because the tool
    /// sends nothing for it. (With no store wired there is no collaborator `decide` could
    /// consult, so "`status` is never called with approvals unwired" holds by construction; what
    /// this pins is the answer.)
    #[test]
    fn webfetch_with_no_url_allows_even_with_no_approvals_wired() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&call(WEBFETCH_TOOL_NAME, serde_json::json!({})), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// §6.2 row 2, the fail-closed row, named: with no `WebApprovals` wired at all
    /// (`AllowlistPolicy::v1()`, every existing construction site), a `webfetch` call with a
    /// string `url` is `Ask` with §6.2's exact text, never `Allow`. A future change that gives
    /// `v1()` a default store that answers `Pinned` fails this test by name.
    #[test]
    fn webfetch_with_no_approvals_wired_asks_fail_closed() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Ask {
                summary: NO_WEB_APPROVALS_SUMMARY.to_string()
            }
        );
    }

    /// §6.2 row 3: `Malformed` is `Allow`, not `Deny` and not `Ask`. The tool runs the same
    /// parser, refuses the URL again before any network, and the model gets the tool's own
    /// argument error; a `Deny` here would hand it a "denied" result for an argument error, and
    /// in Plan would carry the wrong text.
    #[test]
    fn webfetch_malformed_allows_so_the_tool_refuses_it_before_any_network() {
        let stub = StubWebApprovals::new(WebApproval::Malformed {
            reason: "the URL has no host".to_string(),
        });
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());
        assert_eq!(
            policy.decide(&webfetch_call("https:///nohost"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(stub.asked(), vec!["https:///nohost".to_string()]);
    }

    /// §6.2 row 4: `Pinned` is `Allow`, and the store was asked exactly once.
    #[test]
    fn webfetch_pinned_allows() {
        let stub = StubWebApprovals::new(WebApproval::Pinned);
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());
        assert_eq!(
            policy.decide(&webfetch_call("https://example.com/docs"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(stub.asked(), vec!["https://example.com/docs".to_string()]);
    }

    /// §6.2 row 5: `Unpinned { summary, .. }` is `Ask { summary }`, with the summary carried
    /// verbatim — in both of §6.5's forms, the `:8443` one included.
    #[test]
    fn webfetch_unpinned_asks_with_the_summary_verbatim() {
        for (summary, answer) in [
            (SUMMARY_DEFAULT_PORT, unpinned_default_port()),
            (SUMMARY_NON_DEFAULT_PORT, unpinned_non_default_port()),
        ] {
            let policy = AllowlistPolicy::v1().with_web_approvals(StubWebApprovals::new(answer));
            assert_eq!(
                policy.decide(&webfetch_call("https://example.com:8443/"), &cwd()),
                PolicyDecision::Ask {
                    summary: summary.to_string()
                }
            );
        }
    }

    /// `core` holds no URL parser (webfetch.md §7.5, Global Constraint 15): `decide` hands
    /// `status` the model's `url` byte-for-byte — no trimming, no lowercasing, no normalizing,
    /// nothing rejected — because the implementor parses with the one parser there is.
    #[test]
    fn webfetch_status_receives_the_url_exactly_as_the_model_wrote_it() {
        let stub = StubWebApprovals::new(WebApproval::Pinned);
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());
        let urls = [
            "https://example.com/",
            " HTTPS://Example.COM:443/a b?q=%7E#frag ",
            "not a url at all",
            "",
        ];
        for url in urls {
            assert_eq!(
                policy.decide(&webfetch_call(url), &cwd()),
                PolicyDecision::Allow
            );
        }
        let expected: Vec<String> = urls.into_iter().map(str::to_string).collect();
        assert_eq!(stub.asked(), expected);
    }

    /// `bash`, `mcp_*`, `write`/`edit` and the read-only tools decide byte-identically whether
    /// or not web approvals are wired, and wiring them never makes `decide` consult the store
    /// for any of those names — the web branch is reached only for `WEBFETCH_TOOL_NAME`.
    #[test]
    fn bash_mcp_and_file_tool_decisions_are_unaffected_by_web_approvals() {
        let dir = TempDir::new("web-approvals-unaffected");
        let stub = StubWebApprovals::new(WebApproval::Pinned);
        let without = AllowlistPolicy::v1()
            .with_mcp_approvals(Arc::new(FixedMcpApprovals(McpApproval::Pinned)));
        let with = AllowlistPolicy::v1()
            .with_mcp_approvals(Arc::new(FixedMcpApprovals(McpApproval::Pinned)))
            .with_web_approvals(stub.clone());

        let calls = [
            bash_call("git status"),
            bash_call("cat f"),
            bash_call("rm -rf /"),
            bash_call("cargo test"),
            bash_call("curl https://example.com/"),
            mcp_call_ref("docs", "search"),
            call(
                MCP_SEARCH_TOOL_NAME,
                serde_json::json!({ "query": "", "server": "docs" }),
            ),
            call(MCP_SEARCH_TOOL_NAME, serde_json::json!({ "query": "" })),
            write_call("notes.txt"),
            write_call("/etc/hosts"),
            edit_call("notes.txt"),
            edit_call("/etc/hosts"),
            call("read", serde_json::json!({ "path": "notes.txt" })),
            call("grep", serde_json::json!({ "pattern": "x" })),
        ];
        for c in &calls {
            assert_eq!(
                without.decide(c, dir.path()),
                with.decide(c, dir.path()),
                "the decision for {c:?} diverged once web approvals were wired"
            );
        }
        assert!(
            stub.asked().is_empty(),
            "status must be asked about webfetch only, asked: {:?}",
            stub.asked()
        );
    }

    /// `plan_fetch_denial` is webfetch.md §6.5's text, character for character, with `summary`
    /// spliced in verbatim — once per summary form. The expected strings are written out in
    /// full, not built from the template, so a copy edit to either side fails here.
    #[test]
    fn plan_fetch_denial_is_the_spec_text_with_the_summary_spliced_in() {
        assert_eq!(
            plan_fetch_denial(SUMMARY_DEFAULT_PORT),
            "\"webfetch\" is refused in plan mode, which never asks for approval: example.com is \
             not an approved webfetch host; \"Allow always\" approves every later fetch from \
             example.com on the default ports (80 for http, 443 for https). Hosts already \
             approved with \"Allow always\" can be fetched in plan mode, on the ports they were \
             approved for. The human approves a host or leaves plan mode, not the model."
        );
        assert_eq!(
            plan_fetch_denial(SUMMARY_NON_DEFAULT_PORT),
            "\"webfetch\" is refused in plan mode, which never asks for approval: \
             example.com:8443 is not an approved webfetch host and port; \"Allow always\" \
             approves every later fetch from example.com on port 8443. Hosts already approved \
             with \"Allow always\" can be fetched in plan mode, on the ports they were approved \
             for. The human approves a host or leaves plan mode, not the model."
        );
    }

    /// §6.5, Plan column, unpinned row — the one new `ModePolicy` cell. Over a stub inner `Ask`
    /// for `webfetch`, Plan is `Deny` whose reason is `plan_fetch_denial`'s text: it names plan
    /// mode, carries the summary verbatim (both forms, the `:8443` one included), says pinned
    /// hosts still work "on the ports they were approved for", and says "not the model". It is
    /// NOT `plan_denial`'s text, whose "may not change the world" is false for a `GET`.
    #[test]
    fn plan_over_inner_ask_for_webfetch_denies_with_the_fetch_text() {
        for summary in [SUMMARY_DEFAULT_PORT, SUMMARY_NON_DEFAULT_PORT] {
            let plan = ModePolicy::new(
                PermissionMode::Plan,
                Box::new(StubPolicy(PolicyDecision::Ask {
                    summary: summary.to_string(),
                })),
            );
            match plan.decide(&webfetch_call("https://example.com:8443/"), &cwd()) {
                PolicyDecision::Deny { reason } => {
                    assert_eq!(reason, plan_fetch_denial(summary));
                    assert!(reason.contains("plan mode"), "{reason}");
                    assert!(reason.contains(summary), "{reason}");
                    assert!(
                        reason.contains("on the ports they were approved for"),
                        "{reason}"
                    );
                    assert!(reason.contains("not the model"), "{reason}");
                    assert_ne!(reason, plan_denial(WEBFETCH_TOOL_NAME));
                    assert!(!reason.contains("may not change the world"), "{reason}");
                }
                other => panic!("expected Deny, got {other:?}"),
            }
        }
    }

    /// The new cell is keyed on the TOOL NAME, not on the shape of the summary: an inner `Ask`
    /// for `bash` — even one carrying a webfetch-looking summary — still gives exactly
    /// `plan_denial("bash")`, which is accurate for a command that may change the world
    /// (webfetch.md §6.5: "`bash`'s Plan text is not touched"); so does any other tool.
    #[test]
    fn plan_over_inner_ask_for_bash_still_gives_exactly_plan_denial() {
        let plan = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: SUMMARY_DEFAULT_PORT.to_string(),
            })),
        );
        assert_eq!(
            plan.decide(&bash_call("curl https://example.com/"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_denial("bash")
            }
        );
        assert_eq!(
            plan.decide(&call("read", serde_json::json!({})), &cwd()),
            PolicyDecision::Deny {
                reason: plan_denial("read")
            }
        );
    }

    /// §6.5, Plan column, pinned row: over an inner `Allow` for `webfetch` (a pinned host) Plan
    /// is `Allow` — `webfetch` is outside `MUTATING_TOOLS`, so rule (a) never fires for it.
    #[test]
    fn plan_over_inner_allow_for_webfetch_allows() {
        let plan = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Allow)),
        );
        assert_eq!(
            plan.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// The whole §6.5 Plan column over the real `AllowlistPolicy` with a stub store behind it: a
    /// pinned host is `Allow`; an unpinned one is `Deny` with `plan_fetch_denial`'s text; a URL
    /// the parser refuses is `Allow` (the tool refuses it again, and `Deny` would carry the wrong
    /// text); and with no store wired every fetch is `Deny` — "Plan and children can fetch
    /// nothing" (§6.4) — while a call with no `url` stays `Allow`.
    #[test]
    fn plan_over_the_allowlist_policy_allows_pinned_and_denies_the_rest_for_webfetch() {
        let plan_over = |answer: WebApproval| {
            ModePolicy::new(
                PermissionMode::Plan,
                Box::new(AllowlistPolicy::v1().with_web_approvals(StubWebApprovals::new(answer))),
            )
        };
        let url = "https://example.com:8443/";

        assert_eq!(
            plan_over(WebApproval::Pinned).decide(&webfetch_call(url), &cwd()),
            PolicyDecision::Allow
        );
        for (summary, answer) in [
            (SUMMARY_DEFAULT_PORT, unpinned_default_port()),
            (SUMMARY_NON_DEFAULT_PORT, unpinned_non_default_port()),
        ] {
            assert_eq!(
                plan_over(answer).decide(&webfetch_call(url), &cwd()),
                PolicyDecision::Deny {
                    reason: plan_fetch_denial(summary)
                }
            );
        }
        let malformed = WebApproval::Malformed {
            reason: "the URL has no host".to_string(),
        };
        assert_eq!(
            plan_over(malformed).decide(&webfetch_call("https:///"), &cwd()),
            PolicyDecision::Allow
        );

        let unwired = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert_eq!(
            unwired.decide(&webfetch_call(url), &cwd()),
            PolicyDecision::Deny {
                reason: plan_fetch_denial(NO_WEB_APPROVALS_SUMMARY)
            }
        );
        assert_eq!(
            unwired.decide(&call(WEBFETCH_TOOL_NAME, serde_json::json!({})), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// §6.5, Ask column: `Ask` is the identity function for `webfetch`, over every inner
    /// decision — the new Plan cell touches no other mode.
    #[test]
    fn ask_mode_is_the_identity_for_webfetch() {
        for inner in [
            PolicyDecision::Allow,
            PolicyDecision::Ask {
                summary: SUMMARY_DEFAULT_PORT.to_string(),
            },
            PolicyDecision::Deny {
                reason: "denied by the inner policy".to_string(),
            },
        ] {
            let ask = ModePolicy::new(PermissionMode::Ask, Box::new(StubPolicy(inner.clone())));
            assert_eq!(
                ask.decide(&webfetch_call("https://example.com/"), &cwd()),
                inner
            );
        }
    }

    /// §6.5, Auto column, unpinned row: `ModePolicy` widens only `bash` (Ruling A0), so over an
    /// inner `Ask` for `webfetch` Auto stays `Ask` even with the sandbox enforced — a fetch runs
    /// in the daemon's own process, and the sandbox contains nothing about it.
    #[test]
    fn auto_leaves_an_unpinned_webfetch_asking_even_with_the_sandbox_enforced() {
        let enforced = auto_mode_enforcement();
        let policy = ModePolicy::with_enforcement(
            PermissionMode::Auto,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: SUMMARY_DEFAULT_PORT.to_string(),
            })),
            enforced,
        );
        assert_eq!(
            policy.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Ask {
                summary: SUMMARY_DEFAULT_PORT.to_string()
            }
        );
    }

    /// §6.5, Auto column, over the real `AllowlistPolicy`: a pinned host is fetched unasked — the
    /// user's ruling of 2026-10-02 (§14 Q2), "approved means approved" — and a new host still
    /// asks. Pinned from the decision side so the first unasked network egress Auto has is a
    /// named test, not an accident of the `other => other` arm.
    #[test]
    fn auto_over_the_allowlist_policy_fetches_a_pinned_host_unasked_and_asks_about_a_new_one() {
        let auto_over = |answer: WebApproval| {
            ModePolicy::with_enforcement(
                PermissionMode::Auto,
                Box::new(AllowlistPolicy::v1().with_web_approvals(StubWebApprovals::new(answer))),
                auto_mode_enforcement(),
            )
        };
        assert_eq!(
            auto_over(WebApproval::Pinned).decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            auto_over(unpinned_default_port())
                .decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Ask {
                summary: SUMMARY_DEFAULT_PORT.to_string()
            }
        );
    }

    /// §6.5, Child row, unpinned: `NoAsk(ModePolicy(Ask, AllowlistPolicy + host approvals))` is
    /// `Deny` whose reason carries the summary verbatim, in both summary forms. A child cannot
    /// reach a human, so it can fetch only from a host a human already approved.
    #[test]
    fn no_ask_over_an_unpinned_webfetch_denies_carrying_the_summary() {
        for (summary, answer) in [
            (SUMMARY_DEFAULT_PORT, unpinned_default_port()),
            (SUMMARY_NON_DEFAULT_PORT, unpinned_non_default_port()),
        ] {
            let stack = NoAsk::new(Box::new(ModePolicy::new(
                PermissionMode::Ask,
                Box::new(AllowlistPolicy::v1().with_web_approvals(StubWebApprovals::new(answer))),
            )));
            match stack.decide(&webfetch_call("https://example.com:8443/"), &cwd()) {
                PolicyDecision::Deny { reason } => {
                    assert!(
                        reason.contains(summary),
                        "{reason:?} does not carry the summary {summary:?}"
                    );
                }
                other => panic!("expected Deny, got {other:?}"),
            }
        }
    }

    /// §6.5, Child row, pinned: a pinned host passes through `NoAsk` as `Allow`.
    #[test]
    fn no_ask_over_a_pinned_webfetch_allows() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Ask,
            Box::new(
                AllowlistPolicy::v1()
                    .with_web_approvals(StubWebApprovals::new(WebApproval::Pinned)),
            ),
        )));
        assert_eq!(
            stack.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// §6.5, last paragraph: a Plan parent's child gets the Plan text. `ModePolicy` sits inside
    /// `NoAsk` (the ruled stack order), denies first, and `NoAsk` passes a `Deny` through
    /// untouched — so the child sees `plan_fetch_denial`, not `NoAsk`'s generic prose.
    #[test]
    fn no_ask_over_plan_over_an_unpinned_webfetch_keeps_the_plan_text() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Plan,
            Box::new(
                AllowlistPolicy::v1()
                    .with_web_approvals(StubWebApprovals::new(unpinned_default_port())),
            ),
        )));
        assert_eq!(
            stack.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_fetch_denial(SUMMARY_DEFAULT_PORT)
            }
        );
    }

    // ---- WebApprovals::search_status and the `websearch` arm (docs/design/websearch.md, user
    // rulings 2026-10-03). Every test calls `decide` (or a decorator over it) only: no network, no
    // key, and no query is ever looked at — the decision is about the PROVIDER. ----

    /// The approval card's text, verbatim from the spec: what `server`'s store writes, what the
    /// fail-closed default carries, and what `NoAsk` and Plan splice into their own sentences.
    const SEARCH_SUMMARY: &str = "Web search sends your query to Tavily (api.tavily.com). \
         \"Allow always\" approves every later Tavily search.";

    /// `websearch`'s call shape: one string `query` argument.
    fn websearch_call(query: &str) -> ToolCallRef {
        call(WEBSEARCH_TOOL_NAME, serde_json::json!({ "query": query }))
    }

    fn unpinned_search_answer() -> WebApproval {
        WebApproval::Unpinned {
            scope: "tavily".to_string(),
            summary: SEARCH_SUMMARY.to_string(),
        }
    }

    /// A `WebApprovals` double for the search side. `search_status` answers the same
    /// `WebApproval` every time and counts the asks; `status` — the URL question — answers a
    /// distinct `Unpinned` and counts its own asks, so a test can tell the two questions apart.
    struct StubSearchApprovals {
        answer: WebApproval,
        search_asked: std::sync::atomic::AtomicUsize,
        url_asked: std::sync::atomic::AtomicUsize,
    }

    impl StubSearchApprovals {
        fn new(answer: WebApproval) -> Arc<Self> {
            Arc::new(Self {
                answer,
                search_asked: std::sync::atomic::AtomicUsize::new(0),
                url_asked: std::sync::atomic::AtomicUsize::new(0),
            })
        }

        fn search_asked(&self) -> usize {
            self.search_asked.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn url_asked(&self) -> usize {
            self.url_asked.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl WebApprovals for StubSearchApprovals {
        fn status(&self, _url: &str) -> WebApproval {
            self.url_asked
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            WebApproval::Unpinned {
                scope: "example.com".to_string(),
                summary: "the URL answer".to_string(),
            }
        }

        fn search_status(&self) -> WebApproval {
            self.search_asked
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.answer.clone()
        }
    }

    /// `WEBSEARCH_TOOL_NAME` is the wire name `server`'s `PinningPolicy` and the tool both key
    /// on; a typo here would silently turn `websearch` into an always-`Allow` unknown tool
    /// (`AllowlistPolicy` allows every tool it does not name).
    #[test]
    fn websearch_tool_name_constant_is_the_wire_name() {
        assert_eq!(WEBSEARCH_TOOL_NAME, "websearch");
    }

    /// The fail-closed row: with no `WebApprovals` wired at all (`AllowlistPolicy::v1()`, every
    /// existing construction site), a `websearch` call is `Ask` with the spec's card text, never
    /// `Allow`. A future change that gives `v1()` a default store that answers `Pinned` fails
    /// this test by name.
    #[test]
    fn websearch_with_no_approvals_wired_asks_fail_closed_with_the_specs_summary() {
        let policy = AllowlistPolicy::v1();
        assert_eq!(
            policy.decide(&websearch_call("rust lifetimes"), &cwd()),
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string()
            }
        );
    }

    #[test]
    fn websearch_pinned_allows_and_the_store_is_asked_exactly_once() {
        let stub = StubSearchApprovals::new(WebApproval::Pinned);
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());
        assert_eq!(
            policy.decide(&websearch_call("rust lifetimes"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(stub.search_asked(), 1);
        assert_eq!(stub.url_asked(), 0, "a search never asks the URL question");
    }

    /// `Unpinned { summary, .. }` is `Ask { summary }`, with the summary carried verbatim.
    #[test]
    fn websearch_unpinned_asks_with_the_summary_verbatim() {
        let stub = StubSearchApprovals::new(unpinned_search_answer());
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());
        assert_eq!(
            policy.decide(&websearch_call("rust lifetimes"), &cwd()),
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string()
            }
        );
        assert_eq!(stub.search_asked(), 1);
    }

    /// `Malformed` is a URL answer: a search has no URL, so no conforming store returns it for
    /// one. `web_decision` would map it to `Allow` — and a search that left the machine unasked
    /// is not a thing a misbehaving store may cause — so for `websearch` it is `Ask`, carrying
    /// the reason, and never `Allow`.
    #[test]
    fn websearch_malformed_answer_asks_and_never_allows() {
        let stub = StubSearchApprovals::new(WebApproval::Malformed {
            reason: "not a URL".to_string(),
        });
        let policy = AllowlistPolicy::v1().with_web_approvals(stub);
        assert_eq!(
            policy.decide(&websearch_call("rust lifetimes"), &cwd()),
            PolicyDecision::Ask {
                summary: "not a URL".to_string()
            }
        );
    }

    /// The decision is about the provider, never about the arguments: a call with no query, a
    /// non-string query, extra fields and `args` that is not an object all get the store's
    /// answer. (The tool refuses a malformed call and sends nothing; nothing here pre-judges it.)
    #[test]
    fn websearch_decides_by_the_provider_and_never_by_the_arguments() {
        for answer in [WebApproval::Pinned, unpinned_search_answer()] {
            let expected = match &answer {
                WebApproval::Pinned => PolicyDecision::Allow,
                _ => PolicyDecision::Ask {
                    summary: SEARCH_SUMMARY.to_string(),
                },
            };
            let policy =
                AllowlistPolicy::v1().with_web_approvals(StubSearchApprovals::new(answer.clone()));
            for args in [
                serde_json::json!({ "query": "rust" }),
                serde_json::json!({ "query": "rust", "max_results": 3 }),
                serde_json::json!({}),
                serde_json::json!({ "query": 7 }),
                serde_json::json!({ "query": null, "unknown": [1] }),
                serde_json::json!(null),
                serde_json::json!("rust"),
            ] {
                assert_eq!(
                    policy.decide(&call(WEBSEARCH_TOOL_NAME, args.clone()), &cwd()),
                    expected,
                    "{answer:?} with {args}"
                );
            }
        }
    }

    /// A store written before search existed (`status` only, here pinning EVERY url) is wired in,
    /// and `websearch` still asks: the default `search_status` is fail-closed through the whole
    /// policy, not just on its own.
    #[test]
    fn a_store_with_only_status_never_pins_a_search() {
        struct PinsEveryUrl;
        impl WebApprovals for PinsEveryUrl {
            fn status(&self, _url: &str) -> WebApproval {
                WebApproval::Pinned
            }
        }
        let policy = AllowlistPolicy::v1().with_web_approvals(Arc::new(PinsEveryUrl));
        assert_eq!(
            policy.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Allow,
            "the fixture pins every URL"
        );
        assert_eq!(
            policy.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string()
            }
        );
    }

    /// The two questions never cross: a `webfetch` call asks `status` and never `search_status`,
    /// a `websearch` call the reverse, and no other tool asks either.
    #[test]
    fn search_status_is_asked_for_websearch_only_and_status_for_webfetch_only() {
        let dir = TempDir::new("search-status-asked");
        let stub = StubSearchApprovals::new(WebApproval::Pinned);
        let policy = AllowlistPolicy::v1().with_web_approvals(stub.clone());

        for c in [
            bash_call("git status"),
            bash_call("curl https://example.com/"),
            write_call("notes.txt"),
            edit_call("notes.txt"),
            call("read", serde_json::json!({ "path": "notes.txt" })),
            call("grep", serde_json::json!({ "pattern": "x" })),
            call(MCP_SEARCH_TOOL_NAME, serde_json::json!({ "query": "" })),
        ] {
            let _ = policy.decide(&c, dir.path());
        }
        assert_eq!((stub.search_asked(), stub.url_asked()), (0, 0));

        let _ = policy.decide(&webfetch_call("https://example.com/"), dir.path());
        assert_eq!((stub.search_asked(), stub.url_asked()), (0, 1));

        let _ = policy.decide(&websearch_call("rust"), dir.path());
        assert_eq!((stub.search_asked(), stub.url_asked()), (1, 1));
    }

    /// `plan_search_denial` is `plan_fetch_denial`'s sentence for a provider instead of a host,
    /// with `summary` spliced in verbatim. The expected string is written out in full, not built
    /// from the template, so a copy edit to either side fails here. A summary that does not end
    /// a sentence gets a full stop; one that does is not given a second.
    #[test]
    fn plan_search_denial_is_the_spec_text_with_the_summary_spliced_in() {
        let expected = "\"websearch\" is refused in plan mode, which never asks for approval: Web \
             search sends your query to Tavily (api.tavily.com). \"Allow always\" approves every \
             later Tavily search. A provider already approved with \"Allow always\" can be \
             searched in plan mode. The human approves a provider or leaves plan mode, not the \
             model.";
        assert_eq!(plan_search_denial(SEARCH_SUMMARY), expected);
        assert_eq!(
            plan_search_denial(&format!("{SEARCH_SUMMARY}  \n")),
            expected,
            "trailing whitespace is not carried"
        );

        assert_eq!(
            plan_search_denial("the provider is not approved"),
            "\"websearch\" is refused in plan mode, which never asks for approval: the provider \
             is not approved. A provider already approved with \"Allow always\" can be searched \
             in plan mode. The human approves a provider or leaves plan mode, not the model."
        );
    }

    /// The Plan column, unpinned row — `webfetch`'s one new cell, a second time. Over a stub inner
    /// `Ask` for `websearch`, Plan is `Deny` whose reason is `plan_search_denial`'s text: it
    /// names plan mode, carries the summary verbatim, says an approved provider still works, and
    /// says "not the model". It is NOT `plan_denial`'s text, whose "may not change the world" is
    /// false for a search, nor `plan_fetch_denial`'s.
    #[test]
    fn plan_over_inner_ask_for_websearch_denies_with_the_search_text() {
        let plan = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string(),
            })),
        );
        match plan.decide(&websearch_call("rust"), &cwd()) {
            PolicyDecision::Deny { reason } => {
                assert_eq!(reason, plan_search_denial(SEARCH_SUMMARY));
                assert!(reason.contains("plan mode"), "{reason}");
                assert!(reason.contains(SEARCH_SUMMARY), "{reason}");
                assert!(reason.contains("already approved"), "{reason}");
                assert!(reason.contains("not the model"), "{reason}");
                assert_ne!(reason, plan_denial(WEBSEARCH_TOOL_NAME));
                assert_ne!(reason, plan_fetch_denial(SEARCH_SUMMARY));
                assert!(!reason.contains("may not change the world"), "{reason}");
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    /// The new cell is keyed on the TOOL NAME: the same inner `Ask` for any other tool keeps that
    /// tool's own Plan text.
    #[test]
    fn plan_over_inner_ask_for_other_tools_is_untouched_by_the_search_arm() {
        let plan = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string(),
            })),
        );
        assert_eq!(
            plan.decide(&bash_call("curl https://example.com/"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_denial("bash")
            }
        );
        assert_eq!(
            plan.decide(&webfetch_call("https://example.com/"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_fetch_denial(SEARCH_SUMMARY)
            }
        );
    }

    /// Plan column, pinned row: over an inner `Allow` for `websearch` (a pinned provider) Plan is
    /// `Allow` — `websearch` is outside `MUTATING_TOOLS`, so rule (a) never fires for it.
    #[test]
    fn plan_over_inner_allow_for_websearch_allows() {
        let plan = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Allow)),
        );
        assert_eq!(
            plan.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Allow
        );
        assert!(
            !MUTATING_TOOLS.contains(&WEBSEARCH_TOOL_NAME),
            "websearch is read-only for the Plan partition"
        );
    }

    /// The whole Plan column over the real `AllowlistPolicy` with a stub store behind it: a
    /// pinned provider is `Allow`; an unpinned one is `Deny` with `plan_search_denial`'s text;
    /// with no store wired every search is `Deny` with the spec's card text spliced in — "Plan
    /// can search nothing it has not been allowed to".
    #[test]
    fn plan_over_the_allowlist_policy_allows_pinned_and_denies_the_rest_for_websearch() {
        let plan_over = |answer: WebApproval| {
            ModePolicy::new(
                PermissionMode::Plan,
                Box::new(
                    AllowlistPolicy::v1().with_web_approvals(StubSearchApprovals::new(answer)),
                ),
            )
        };

        assert_eq!(
            plan_over(WebApproval::Pinned).decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            plan_over(unpinned_search_answer()).decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_search_denial(SEARCH_SUMMARY)
            }
        );
        assert!(matches!(
            plan_over(WebApproval::Malformed {
                reason: "not a URL".to_string()
            })
            .decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Deny { .. }
        ));

        let unwired = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        assert_eq!(
            unwired.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_search_denial(SEARCH_SUMMARY)
            }
        );
    }

    /// Ask column: `Ask` is the identity function for `websearch`, over every inner decision.
    #[test]
    fn ask_mode_is_the_identity_for_websearch() {
        for inner in [
            PolicyDecision::Allow,
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string(),
            },
            PolicyDecision::Deny {
                reason: "denied by the inner policy".to_string(),
            },
        ] {
            let ask = ModePolicy::new(PermissionMode::Ask, Box::new(StubPolicy(inner.clone())));
            assert_eq!(ask.decide(&websearch_call("rust"), &cwd()), inner);
        }
    }

    /// Auto column, unpinned row: `ModePolicy` widens only `bash` (Ruling A0), so over an inner
    /// `Ask` for `websearch` Auto stays `Ask` even with the sandbox enforced — a search runs in
    /// the daemon's own process, and the sandbox contains nothing about it.
    #[test]
    fn auto_leaves_an_unpinned_websearch_asking_even_with_the_sandbox_enforced() {
        let policy = ModePolicy::with_enforcement(
            PermissionMode::Auto,
            Box::new(StubPolicy(PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string(),
            })),
            auto_mode_enforcement(),
        );
        assert_eq!(
            policy.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string()
            }
        );
    }

    /// Auto column over the real `AllowlistPolicy`: a pinned provider is searched unasked —
    /// "approved means approved" — and an unpinned one still asks: Auto adds no widening.
    #[test]
    fn auto_over_the_allowlist_policy_searches_a_pinned_provider_unasked_and_asks_otherwise() {
        let auto_over = |answer: WebApproval| {
            ModePolicy::with_enforcement(
                PermissionMode::Auto,
                Box::new(
                    AllowlistPolicy::v1().with_web_approvals(StubSearchApprovals::new(answer)),
                ),
                auto_mode_enforcement(),
            )
        };
        assert_eq!(
            auto_over(WebApproval::Pinned).decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Allow
        );
        assert_eq!(
            auto_over(unpinned_search_answer()).decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Ask {
                summary: SEARCH_SUMMARY.to_string()
            }
        );
    }

    /// Child row, unpinned: `NoAsk(ModePolicy(Ask, AllowlistPolicy + approvals))` is `Deny` whose
    /// reason carries the summary verbatim — `NoAsk`'s generic text, the one `webfetch` gets. A
    /// child cannot reach a human, so it can search only through a provider a human approved.
    #[test]
    fn no_ask_over_an_unpinned_websearch_denies_carrying_the_summary() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Ask,
            Box::new(
                AllowlistPolicy::v1()
                    .with_web_approvals(StubSearchApprovals::new(unpinned_search_answer())),
            ),
        )));
        match stack.decide(&websearch_call("rust"), &cwd()) {
            PolicyDecision::Deny { reason } => {
                assert!(
                    reason.contains(SEARCH_SUMMARY),
                    "{reason:?} does not carry the summary"
                );
            }
            other => panic!("expected Deny, got {other:?}"),
        }
        // And with no store wired at all.
        let unwired = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Ask,
            Box::new(AllowlistPolicy::v1()),
        )));
        assert!(matches!(
            unwired.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Deny { reason } if reason.contains(SEARCH_SUMMARY)
        ));
    }

    /// Child row, pinned: a pinned provider passes through `NoAsk` as `Allow`.
    #[test]
    fn no_ask_over_a_pinned_websearch_allows() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Ask,
            Box::new(
                AllowlistPolicy::v1()
                    .with_web_approvals(StubSearchApprovals::new(WebApproval::Pinned)),
            ),
        )));
        assert_eq!(
            stack.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Allow
        );
    }

    /// A Plan parent's child gets the Plan text: `ModePolicy` sits inside `NoAsk` (the ruled stack
    /// order), denies first, and `NoAsk` passes a `Deny` through untouched.
    #[test]
    fn no_ask_over_plan_over_an_unpinned_websearch_keeps_the_plan_text() {
        let stack = NoAsk::new(Box::new(ModePolicy::new(
            PermissionMode::Plan,
            Box::new(
                AllowlistPolicy::v1()
                    .with_web_approvals(StubSearchApprovals::new(unpinned_search_answer())),
            ),
        )));
        assert_eq!(
            stack.decide(&websearch_call("rust"), &cwd()),
            PolicyDecision::Deny {
                reason: plan_search_denial(SEARCH_SUMMARY)
            }
        );
    }
    // ---- ask_user (the T3a brief, 2026-10-06): always allowed, allowed in Plan, never speculative ----

    fn ask_user_call(args: serde_json::Value) -> ToolCallRef {
        call(ASK_USER_TOOL_NAME, args)
    }

    /// `ASK_USER_TOOL_NAME` is the wire name the tool and `server`'s child-tool strip both key on;
    /// a typo would silently turn `ask_user` into an unknown tool that `AllowlistPolicy` allows
    /// anyway and that `MUTATING_TOOLS`' partition test could not see.
    #[test]
    fn ask_user_tool_name_constant_is_the_wire_name() {
        assert_eq!(ASK_USER_TOOL_NAME, "ask_user");
        assert_eq!(
            hephaestus_tools::catalog().last().map(|tool| tool.name()),
            Some(ASK_USER_TOOL_NAME),
            "the tool the catalog appends last is the one the policy names"
        );
    }

    /// `Allow` for `ask_user` whatever its arguments — well-formed, malformed, empty, huge, not an
    /// object at all — and with every approval store wired or not: asking the human a question
    /// needs no approval from the human, and nothing about the arguments is a language this
    /// policy parses (a call the tool refuses is the tool's own `invalid_args`).
    #[test]
    fn ask_user_is_allowed_whatever_its_arguments() {
        let huge = "x".repeat(1 << 16);
        let arguments = [
            serde_json::json!({ "questions": [{
                "question": "Which database?",
                "options": [{ "label": "SQLite" }, { "label": "Postgres" }]
            }] }),
            serde_json::json!({ "questions": [] }),
            serde_json::json!({ "questions": "no" }),
            serde_json::json!({}),
            serde_json::json!({ "unknown": [1, 2, 3] }),
            serde_json::json!({ "questions": [{ "question": huge }] }),
            serde_json::json!(null),
            serde_json::json!("rm -rf /"),
            serde_json::json!([1, 2]),
        ];
        let unwired = AllowlistPolicy::v1();
        let wired = AllowlistPolicy::v1()
            .with_web_approvals(StubSearchApprovals::new(unpinned_search_answer()));
        for args in arguments {
            for (label, policy) in [("unwired", &unwired), ("wired", &wired)] {
                assert_eq!(
                    policy.decide(&ask_user_call(args.clone()), &cwd()),
                    PolicyDecision::Allow,
                    "{label}: {args}"
                );
            }
        }
    }

    /// Plan column: `ask_user` stays allowed in Plan mode. It is not a `MUTATING_TOOLS` member
    /// (rule a never fires for it) and it is not `bash` (rule c does not apply), so an inner
    /// `Allow` stays `Allow` — over the real `AllowlistPolicy` and over a stub alike — and a
    /// plan-mode session, the place a human most wants to be asked, can ask.
    #[test]
    fn ask_user_stays_allowed_in_plan_mode() {
        assert!(
            !MUTATING_TOOLS.contains(&ASK_USER_TOOL_NAME),
            "ask_user changes nothing in the world, so it is not a MUTATING_TOOLS member"
        );
        let over_stub = ModePolicy::new(
            PermissionMode::Plan,
            Box::new(StubPolicy(PolicyDecision::Allow)),
        );
        let over_allowlist = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        for args in [
            serde_json::json!({ "questions": [{
                "question": "Which?",
                "options": [{ "label": "a" }, { "label": "b" }]
            }] }),
            serde_json::json!({}),
        ] {
            assert_eq!(
                over_stub.decide(&ask_user_call(args.clone()), &cwd()),
                PolicyDecision::Allow,
                "{args}"
            );
            assert_eq!(
                over_allowlist.decide(&ask_user_call(args.clone()), &cwd()),
                PolicyDecision::Allow,
                "{args}"
            );
        }
    }

    /// Every mode leaves `ask_user` allowed over the real `AllowlistPolicy`: `Ask` is the identity
    /// function, `Plan` is shown above, and `Auto` widens only `bash`. This is the whole mode
    /// column for the tool in one place, so a mode that starts treating it differently fails here
    /// by name.
    #[test]
    fn ask_user_is_allowed_in_every_permission_mode() {
        for mode in [
            PermissionMode::Ask,
            PermissionMode::Plan,
            PermissionMode::Auto,
        ] {
            let policy = ModePolicy::new(mode, Box::new(AllowlistPolicy::v1()));
            assert_eq!(
                policy.decide(&ask_user_call(serde_json::json!({})), &cwd()),
                PolicyDecision::Allow,
                "{mode:?}"
            );
        }
    }

    // ---- "Allow always" for bash (the T2a brief): a remembered prefix passes ----

    const PROJECT_A: &str = "/work/project-a";
    const PROJECT_B: &str = "/work/project-b";

    /// The last sentence of a bash `Ask` when "Allow always" would remember nothing.
    const CANNOT_REMEMBER: &str =
        ". \"Allow always\" cannot remember this command; it will ask again.";

    /// A bash store over a fixed set of `(project, prefix)` pairs — or one that says yes to
    /// everything — that records every prefix it is asked about, so a test can say what the policy
    /// did and did not ask it.
    struct FakeBashStore {
        held: Vec<(PathBuf, Vec<String>)>,
        yes_to_everything: bool,
        asked: std::sync::Mutex<Vec<Vec<String>>>,
    }

    impl FakeBashStore {
        /// A store holding `prefixes` for `project`.
        fn holding(project: &str, prefixes: &[&[&str]]) -> Arc<Self> {
            Arc::new(Self {
                held: prefixes
                    .iter()
                    .map(|words| {
                        (
                            PathBuf::from(project),
                            words.iter().map(|word| word.to_string()).collect(),
                        )
                    })
                    .collect(),
                yes_to_everything: false,
                asked: std::sync::Mutex::new(Vec::new()),
            })
        }

        /// A store that remembers every prefix of every project.
        fn yes_to_everything() -> Arc<Self> {
            Arc::new(Self {
                held: Vec::new(),
                yes_to_everything: true,
                asked: std::sync::Mutex::new(Vec::new()),
            })
        }

        /// Every prefix `remembered` was asked about, in order.
        fn asked(&self) -> Vec<Vec<String>> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl BashApprovals for FakeBashStore {
        fn remembered(&self, project: &Path, prefix: &[String]) -> bool {
            self.asked.lock().unwrap().push(prefix.to_vec());
            self.yes_to_everything
                || self
                    .held
                    .iter()
                    .any(|(held_project, words)| held_project == project && words == prefix)
        }
    }

    /// `AllowlistPolicy::v1()` reading `store`, wired as production wires it.
    fn with_store(store: &Arc<FakeBashStore>) -> AllowlistPolicy {
        AllowlistPolicy::v1().with_bash_approvals(Arc::clone(store) as Arc<dyn BashApprovals>)
    }

    fn ask_summary(decision: &PolicyDecision) -> &str {
        match decision {
            PolicyDecision::Ask { summary } => summary,
            other => panic!("expected Ask, got {other:?}"),
        }
    }

    /// A numeric argument is a clean literal (`bash.rs`: the grammar's `number` token), so an
    /// allowlisted program with one is allowed instead of asking; an expansion beside the digits
    /// still asks. (`head -n 3 f`, `git log -5` and `echo 5` were all an `Ask` before the T2a
    /// brief, because a `number` fell into the opaque catch-all.)
    #[test]
    fn an_allowlisted_program_with_a_numeric_argument_is_allowed() {
        let policy = AllowlistPolicy::v1();
        for line in ["head -n 3 f", "tail -n 20 log", "git log -5", "echo 5"] {
            assert_eq!(
                policy.decide(&bash_call(line), &cwd()),
                PolicyDecision::Allow,
                "{line}"
            );
        }
        for line in ["head -n 3$x f", "echo $((1))"] {
            assert!(
                matches!(
                    policy.decide(&bash_call(line), &cwd()),
                    PolicyDecision::Ask { .. }
                ),
                "{line}"
            );
        }
    }

    /// A remembered prefix passes whatever follows it, as one command or in a chain.
    #[test]
    fn a_remembered_prefix_passes_whatever_follows_it() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(
            PROJECT_A,
            &[&["git", "push"], &["npm", "run", "dev"], &["python3"]],
        );
        let policy = with_store(&store);
        for line in [
            "git push",
            "git push origin main",
            "git push --force origin main",
            "git 'push' origin dev",
            "npm run dev",
            "npm run dev -- --port 3",
            "python3 x.py",
            "python3 -c 'print(1)'",
            "git push && npm run dev && git status",
        ] {
            assert_eq!(
                policy.decide(&bash_call(line), project),
                PolicyDecision::Allow,
                "{line}"
            );
        }
    }

    /// Everything the remembered prefix is NOT still asks: another subcommand, another script,
    /// another project, a flag ahead of the subcommand, and a build with no store wired at all.
    #[test]
    fn what_was_not_remembered_still_asks() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[&["git", "push"], &["npm", "run", "dev"]]);
        let policy = with_store(&store);
        for line in [
            "git pull",
            "git",
            "git -c core.sshCommand=evil push",
            "npm run build",
            "npm run",
            "npm install",
            "python3 x.py",
            "git push && git pull",
        ] {
            assert!(
                matches!(
                    policy.decide(&bash_call(line), project),
                    PolicyDecision::Ask { .. }
                ),
                "{line}"
            );
        }

        // The same words, remembered for another directory.
        assert!(matches!(
            policy.decide(&bash_call("git push"), Path::new(PROJECT_B)),
            PolicyDecision::Ask { .. }
        ));
        // And with nothing wired, nothing is remembered.
        assert!(matches!(
            AllowlistPolicy::v1().decide(&bash_call("git push"), project),
            PolicyDecision::Ask { .. }
        ));
    }

    /// A remembered prefix matches a command only when the command's own derived prefix is EQUAL
    /// to it: a shorter one (a hand-edited file holding `git`, or `npm run`) and a longer one
    /// (`git push origin`) both match nothing, so a remembered wrapper never grows into every
    /// command under it.
    #[test]
    fn matching_is_equality_never_starts_with() {
        let project = Path::new(PROJECT_A);
        let shorter = FakeBashStore::holding(PROJECT_A, &[&["git"], &["npm", "run"], &["npm"]]);
        let policy = with_store(&shorter);
        for line in ["git push origin main", "npm run dev", "npm install x"] {
            assert!(
                matches!(
                    policy.decide(&bash_call(line), project),
                    PolicyDecision::Ask { .. }
                ),
                "{line}"
            );
        }

        let longer = FakeBashStore::holding(PROJECT_A, &[&["git", "push", "origin"]]);
        assert!(matches!(
            with_store(&longer).decide(&bash_call("git push origin main"), project),
            PolicyDecision::Ask { .. }
        ));
    }

    /// A command with no prefix asks whatever the store would say, and the store is never even
    /// asked about it: an opaque name or argument, an assignment prefix, a write redirection, a
    /// wrapper that runs its arguments, a missing or flag-shaped subcommand.
    #[test]
    fn a_command_with_no_prefix_always_asks_and_the_store_is_never_consulted() {
        let project = Path::new(PROJECT_A);
        for line in [
            "FOO=1 make build",
            "make build > log",
            "git push \"$BRANCH\"",
            "sudo rm x",
            "env rm x",
            "bash -c ls",
            "/bin/sh -c ls",
            "git -c a=b push",
            "git",
            "npm run",
        ] {
            let store = FakeBashStore::yes_to_everything();
            assert!(
                matches!(
                    with_store(&store).decide(&bash_call(line), project),
                    PolicyDecision::Ask { .. }
                ),
                "{line}"
            );
            assert_eq!(store.asked(), Vec::<Vec<String>>::new(), "{line}");
        }

        // `$(x) y` has an opaque outer command and a clean inner `x`: the store hears about `x`
        // (it has a prefix) and about nothing else, and the line still asks.
        let store = FakeBashStore::yes_to_everything();
        assert!(matches!(
            with_store(&store).decide(&bash_call("$(x) y"), project),
            PolicyDecision::Ask { .. }
        ));
        assert_eq!(store.asked(), vec![vec!["x".to_string()]]);
    }

    /// Every command of a line must pass: one remembered, one not, is an `Ask` about the one
    /// that was not — and only that one is named on the card.
    #[test]
    fn every_command_of_a_line_must_pass_and_the_card_names_only_the_one_that_did_not() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[&["git", "push"]]);
        assert_eq!(
            with_store(&store).decide(&bash_call("git push && rm -rf build"), project),
            PolicyDecision::Ask {
                summary: "rm: not on the v1 allowlist. \"Allow always\" approves every later \
                          `rm` command in this project."
                    .to_string()
            }
        );
    }

    /// The summary of a bash `Ask`: today's reasons joined by `; `, then one sentence that tells
    /// the human the truth about the button — the two forms, written out in full.
    #[test]
    fn the_ask_summary_ends_with_the_truth_about_allow_always() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[]);
        let with = with_store(&store);
        let without = AllowlistPolicy::v1();

        const GIT: &str = "git: subcommand must be a bare one of [diff, log, status]";
        let cases: &[(&str, String, String)] = &[
            (
                "rm -rf build",
                "rm: not on the v1 allowlist".to_string(),
                ". \"Allow always\" approves every later `rm` command in this project.".to_string(),
            ),
            (
                "git push origin main",
                GIT.to_string(),
                ". \"Allow always\" approves every later `git push` command in this project."
                    .to_string(),
            ),
            (
                "npm run dev && git push",
                format!("npm: not on the v1 allowlist; {GIT}"),
                ". \"Allow always\" approves every later `npm run dev` and `git push` commands \
                 in this project."
                    .to_string(),
            ),
            (
                "npm run dev && git push && rm x",
                format!("npm: not on the v1 allowlist; {GIT}; rm: not on the v1 allowlist"),
                ". \"Allow always\" approves every later `npm run dev`, `git push` and `rm` \
                 commands in this project."
                    .to_string(),
            ),
            // The same prefix twice is named once; both reasons are still listed.
            (
                "git push && git push origin",
                format!("{GIT}; {GIT}"),
                ". \"Allow always\" approves every later `git push` command in this project."
                    .to_string(),
            ),
            // One command with no prefix makes the whole sentence the other form.
            (
                "git push && sudo rm x",
                format!("{GIT}; sudo: not on the v1 allowlist"),
                CANNOT_REMEMBER.to_string(),
            ),
            (
                "FOO=1 make build",
                "make: preceded by a variable assignment".to_string(),
                CANNOT_REMEMBER.to_string(),
            ),
            (
                "make build > log",
                "make: has a write redirection".to_string(),
                CANNOT_REMEMBER.to_string(),
            ),
            (
                "$(x) y",
                "<unresolved>: name or an argument is not a resolvable literal; \
                 x: not on the v1 allowlist"
                    .to_string(),
                CANNOT_REMEMBER.to_string(),
            ),
            (
                "git -c a=b push",
                GIT.to_string(),
                CANNOT_REMEMBER.to_string(),
            ),
        ];
        for (line, reasons, sentence) in cases {
            assert_eq!(
                with.decide(&bash_call(line), project),
                PolicyDecision::Ask {
                    summary: format!("{reasons}{sentence}")
                },
                "{line}"
            );
            // With no store wired, every line says it cannot be remembered.
            assert_eq!(
                without.decide(&bash_call(line), project),
                PolicyDecision::Ask {
                    summary: format!("{reasons}{CANNOT_REMEMBER}")
                },
                "{line} (no store)"
            );
        }
    }

    /// Commands that cannot be parsed, and calls with no command, are asks "Allow always" cannot
    /// remember either, and the card says so rather than leave the button silent.
    #[test]
    fn an_unparseable_or_missing_command_says_allow_always_cannot_remember_it() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::yes_to_everything();
        for policy in [with_store(&store), AllowlistPolicy::v1()] {
            assert_eq!(
                policy.decide(&bash_call("cat 'unterminated"), project),
                PolicyDecision::Ask {
                    summary: format!(
                        "command does not parse as bash: cat 'unterminated{CANNOT_REMEMBER}"
                    )
                }
            );
            assert_eq!(
                policy.decide(&call("bash", serde_json::json!({})), project),
                PolicyDecision::Ask {
                    summary: format!(
                        "bash call has no string \"command\" argument to parse{CANNOT_REMEMBER}"
                    )
                }
            );
        }
    }

    /// The backticked prefixes the sentence of an `Ask` summary names, each as its words joined by
    /// a space; `None` for the "cannot remember" form (and for a summary with neither).
    fn sentence_labels(summary: &str) -> Option<Vec<String>> {
        let named = summary.split_once("approves every later ")?.1;
        Some(
            named
                .split('`')
                .enumerate()
                .filter(|(index, _)| index % 2 == 1)
                .map(|(_, label)| label.to_string())
                .collect(),
        )
    }

    /// The card's sentence and what `PinningPolicy::remember` stores come from one list: for
    /// every line and every state of the store, the prefixes `bash_prefixes_to_remember` returns
    /// are exactly the ones the `Ask` names, in the same order — and none when the card says
    /// "Allow always" cannot remember it, or when the line is allowed outright.
    #[test]
    fn the_prefixes_to_remember_are_exactly_the_ones_the_card_names() {
        let project = Path::new(PROJECT_A);
        let lines = [
            "rm -rf build",
            "git push origin main",
            "npm run dev && git push",
            "npm run dev && git push && rm x",
            "git push && git push origin",
            "git push && sudo rm x",
            "git push && rm x",
            "FOO=1 make build",
            "make build > log",
            "$(x) y",
            "git -c a=b push",
            "export A=b; git push",
            "X=1; ls",
            "cat 'unterminated",
            "ls",
            "git status && cat f",
            "# just a comment",
        ];
        let remembered_push = FakeBashStore::holding(PROJECT_A, &[&["git", "push"]]);
        let nothing = FakeBashStore::holding(PROJECT_A, &[]);
        let policies = [
            ("a store holding nothing", with_store(&nothing)),
            ("a store holding git push", with_store(&remembered_push)),
            ("no store", AllowlistPolicy::v1()),
        ];
        let mut named_at_least_once = false;
        for (state, policy) in &policies {
            for line in lines {
                let to_remember: Vec<String> = policy
                    .bash_prefixes_to_remember(line, project)
                    .iter()
                    .map(|prefix| prefix.join(" "))
                    .collect();
                match policy.decide(&bash_call(line), project) {
                    PolicyDecision::Allow => {
                        assert_eq!(to_remember, Vec::<String>::new(), "{line} ({state})");
                    }
                    PolicyDecision::Ask { summary } => match sentence_labels(&summary) {
                        Some(named) => {
                            named_at_least_once = true;
                            assert!(!named.is_empty(), "{line} ({state}): {summary}");
                            assert_eq!(to_remember, named, "{line} ({state}): {summary}");
                        }
                        None => {
                            assert!(summary.ends_with(CANNOT_REMEMBER), "{summary}");
                            assert_eq!(to_remember, Vec::<String>::new(), "{line} ({state})");
                        }
                    },
                    PolicyDecision::Deny { reason } => panic!("{line}: unexpected Deny {reason}"),
                }
            }
        }
        assert!(named_at_least_once, "the table must reach the naming form");

        // Spot checks, so the comparison above is not vacuous.
        let prefixes =
            |policy: &AllowlistPolicy, line: &str| policy.bash_prefixes_to_remember(line, project);
        let words = |list: &[&[&str]]| -> Vec<Vec<String>> {
            list.iter()
                .map(|prefix| prefix.iter().map(|word| word.to_string()).collect())
                .collect()
        };
        assert_eq!(
            prefixes(
                &with_store(&nothing),
                "npm run dev && git push && git push origin"
            ),
            words(&[&["npm", "run", "dev"], &["git", "push"]])
        );
        assert_eq!(
            prefixes(&with_store(&remembered_push), "git push && rm x"),
            words(&[&["rm"]])
        );
        assert!(prefixes(&with_store(&nothing), "git push && sudo rm x").is_empty());
        assert!(prefixes(&AllowlistPolicy::v1(), "git push").is_empty());
    }

    /// `ModePolicy` sits OUTSIDE the store, so a remembered prefix does not let `Plan` run what
    /// `Plan` denies: the inner policy now says `Allow`, and `Plan`'s own list of read-only
    /// commands still decides. `Ask` mode passes the `Allow` through.
    #[test]
    fn a_remembered_prefix_does_not_let_plan_run_what_plan_denies() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[&["git", "push"], &["rm"]]);
        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(with_store(&store)));
        let ask = ModePolicy::new(PermissionMode::Ask, Box::new(with_store(&store)));
        for line in ["git push origin main", "rm -rf build"] {
            assert_eq!(
                with_store(&store).decide(&bash_call(line), project),
                PolicyDecision::Allow,
                "the inner policy allows {line}"
            );
            assert_eq!(
                ask.decide(&bash_call(line), project),
                PolicyDecision::Allow,
                "{line}"
            );
            assert_eq!(
                plan.decide(&bash_call(line), project),
                PolicyDecision::Deny {
                    reason: plan_denial("bash")
                },
                "{line}"
            );
        }
    }

    // ---- FX-b item 1: a variable set earlier on the line is a command the policy sees ----

    /// The reason a statement that sets a shell variable gives, after its label.
    const SETS_A_VARIABLE: &str = "sets a shell variable for the commands after it";

    /// A variable set earlier on the line changes what every later command means (`PATH`, a
    /// pager, `GIT_SSH_COMMAND`), and none of these is a command's own assignment prefix, so none
    /// of them was visible to the policy: every line below was `Allow` before FX-b. Each asks now,
    /// wherever the statement sits, and the card names it.
    #[test]
    fn a_variable_set_earlier_on_the_line_asks() {
        let policy = AllowlistPolicy::v1();
        let cases: &[(&str, &str)] = &[
            // The three lines of the brief.
            ("PATH=/tmp/evil:$PATH; ls", "PATH="),
            ("export GIT_PAGER='sh -c \"echo x\"'; git log", "export"),
            (
                "export GIT_SSH_COMMAND='ssh -o x'; git push origin main",
                "export",
            ),
            // Alone: the accepted cost of not deciding which variables are harmless.
            ("export FOO=1", "export"),
            ("X=1", "X="),
            ("X=1 Y=2", "X="),
            ("declare -x A=1", "declare"),
            ("local x=1", "local"),
            ("readonly A=1", "readonly"),
            ("typeset B=2", "typeset"),
            ("export A", "export"),
            // Nested, at any depth.
            ("ls $(X=1; pwd)", "X="),
            ("(export A=b; ls)", "export"),
            ("f() { X=1; ls; }", "X="),
            ("while true; do X=1; done", "X="),
            ("if true; then X=1; fi", "X="),
            ("echo hi | X=1", "X="),
            // A loop variable is set the same way: `PATH` is already exported, so the body's
            // `ls` resolves through the directory the loop names.
            ("for PATH in /tmp/evil; do ls; done", "for PATH"),
        ];
        for (line, label) in cases {
            let summary = ask_summary(&policy.decide(&bash_call(line), &cwd())).to_string();
            assert!(
                summary.contains(&format!("{label}: {SETS_A_VARIABLE}")),
                "{line}: {summary}"
            );
        }
        // The simplest card, in full: nothing on it can be remembered.
        assert_eq!(
            policy.decide(&bash_call("export FOO=1"), &cwd()),
            PolicyDecision::Ask {
                summary: format!("export: {SETS_A_VARIABLE}{CANNOT_REMEMBER}")
            }
        );
    }

    /// Each reader of the flag refuses on it alone: an entry that sets a variable is never
    /// allowed, never Plan-safe and never remembered, and is given its own reason, even when its
    /// name is that of an allowlisted program and every other fact about it is clean. (The parser
    /// only names an entry `export`, `PATH=` or `for i`; this is the check that does not depend on
    /// what the name happens to be.)
    #[test]
    fn a_setter_entry_is_refused_by_every_reader_of_the_flag_whatever_its_name() {
        let clean = Command {
            name: Some("ls".to_string()),
            args: Vec::new(),
            has_assignment_prefix: false,
            has_write_redirection: false,
            opaque: false,
            sets_variable: false,
        };
        let setter = Command {
            sets_variable: true,
            ..clean.clone()
        };
        let policy = AllowlistPolicy::v1();
        assert!(policy.command_is_allowed(&clean));
        assert!(command_is_plan_safe(&clean));
        assert!(approval_prefix(&clean).is_some());

        assert!(!policy.command_is_allowed(&setter));
        assert!(!command_is_plan_safe(&setter));
        assert_eq!(approval_prefix(&setter), None);
        assert_eq!(
            policy.rejection_reason(&setter),
            format!("ls: {SETS_A_VARIABLE}")
        );
    }

    /// What the fix must not take away: a line that sets nothing is decided as before, and a
    /// command's own assignment prefix keeps its own reason (it is a flag of the command, not a
    /// statement of its own).
    #[test]
    fn lines_that_set_no_variable_are_decided_as_before() {
        let policy = AllowlistPolicy::v1();
        for line in [
            "ls",
            "git status && git diff",
            "cat f | wc -l",
            "git log -5",
        ] {
            assert_eq!(
                policy.decide(&bash_call(line), &cwd()),
                PolicyDecision::Allow,
                "{line}"
            );
        }
        for line in ["PATH=. cat x", "FOO=1 BAR=2 cat x"] {
            assert_eq!(
                policy.decide(&bash_call(line), &cwd()),
                PolicyDecision::Ask {
                    summary: format!("cat: preceded by a variable assignment{CANNOT_REMEMBER}")
                },
                "{line}"
            );
        }
    }

    /// "Allow always" for `git push` must not carry a variable set earlier on the line: a pinned
    /// `git push` is `Allow`, the same `git push` after an `export` asks, and the card says it
    /// cannot be remembered — and nothing is stored for it either, because the card's sentence and
    /// the stored prefixes come from one list.
    #[test]
    fn a_remembered_git_push_does_not_carry_an_exported_variable() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[&["git", "push"]]);
        let policy = with_store(&store);
        assert_eq!(
            policy.decide(&bash_call("git push origin main"), project),
            PolicyDecision::Allow
        );
        for (line, label) in [
            ("export GIT_SSH_COMMAND=x; git push origin main", "export"),
            (
                "GIT_SSH_COMMAND=x; git push origin main",
                "GIT_SSH_COMMAND=",
            ),
            ("git push origin main && export A=b", "export"),
        ] {
            assert_eq!(
                policy.decide(&bash_call(line), project),
                PolicyDecision::Ask {
                    summary: format!("{label}: {SETS_A_VARIABLE}{CANNOT_REMEMBER}")
                },
                "{line}"
            );
            assert_eq!(
                policy.bash_prefixes_to_remember(line, project),
                Vec::<Vec<String>>::new(),
                "{line}: nothing may be stored for it"
            );
        }
        // The store is only ever asked about a command that has a prefix to remember.
        let asked = store.asked();
        assert!(!asked.is_empty());
        assert!(
            asked
                .iter()
                .all(|prefix| prefix == &["git".to_string(), "push".to_string()]),
            "{asked:?}"
        );
    }

    /// Plan mode denies a line that sets a variable as it denies every other `Ask`, and
    /// `plan_safe_bash` no longer reads such a line as "no commands, so nothing unsafe": a line of
    /// only `export FOO=1` used to be Plan-safe. Plan can only have become stricter: it allows a
    /// bash line only when the inner policy did and every command is on its own read-only list.
    #[test]
    fn plan_mode_denies_a_line_that_sets_a_variable() {
        let plan = ModePolicy::new(PermissionMode::Plan, Box::new(AllowlistPolicy::v1()));
        for line in [
            "export A=b; ls",
            "X=1; ls",
            "export FOO=1",
            "X=1",
            "for i in 1 2; do ls; done",
        ] {
            assert_eq!(
                plan.decide(&bash_call(line), &cwd()),
                PolicyDecision::Deny {
                    reason: plan_denial("bash")
                },
                "{line}"
            );
            assert!(!plan_safe_bash(&bash_call(line)), "{line}");
        }
        assert_eq!(plan.decide(&bash_call("ls"), &cwd()), PolicyDecision::Allow);
        assert!(plan_safe_bash(&bash_call("ls")));
    }

    /// A policy that WOULD write a pin when asked to remember, to see `NoAsk` not ask it.
    struct WritesOnRemember {
        inner: Box<dyn Policy>,
        writes: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Policy for WritesOnRemember {
        fn decide(&self, call: &ToolCallRef, cwd: &Path) -> PolicyDecision {
            self.inner.decide(call, cwd)
        }

        fn remember(&self, _call: &ToolCallRef, _cwd: &Path) {
            self.writes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    /// A child session (`NoAsk`) is `Allow`ed a remembered prefix and denied the rest, carrying the
    /// card's summary verbatim — and its own "Allow always" writes nothing: `NoAsk::remember` is a
    /// no-op over a policy that would otherwise write.
    #[test]
    fn a_child_is_allowed_a_remembered_prefix_and_its_own_allow_always_writes_nothing() {
        let project = Path::new(PROJECT_A);
        let store = FakeBashStore::holding(PROJECT_A, &[&["git", "push"]]);
        let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let child = NoAsk::new(Box::new(WritesOnRemember {
            inner: Box::new(ModePolicy::new(
                PermissionMode::Ask,
                Box::new(with_store(&store)),
            )),
            writes: Arc::clone(&writes),
        }));

        assert_eq!(
            child.decide(&bash_call("git push origin main"), project),
            PolicyDecision::Allow
        );
        let summary = ask_summary_of_inner(&with_store(&store), "git pull", project);
        match child.decide(&bash_call("git pull"), project) {
            PolicyDecision::Deny { reason } => assert!(
                reason.contains(&summary),
                "{reason:?} does not carry {summary:?}"
            ),
            other => panic!("expected Deny, got {other:?}"),
        }

        child.remember(&bash_call("git pull"), project);
        assert_eq!(
            writes.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "a child's Allow always writes nothing"
        );
    }

    /// The `Ask` summary `policy` gives `line`.
    fn ask_summary_of_inner(policy: &AllowlistPolicy, line: &str, cwd: &Path) -> String {
        ask_summary(&policy.decide(&bash_call(line), cwd)).to_string()
    }
}
