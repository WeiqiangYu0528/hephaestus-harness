//! `SandboxedExec` — the ONLY place a tool's child process acquires a sandbox (design.md 2.5,
//! core spec §6.3). Wraps `LocalExecOperations`; `bash` reaches `ExecOperations` through
//! `ToolContext` at call time, so a tool cannot obtain an unconfined runner even by accident.
//!
//! ## Bridging `confine`'s argv to `ExecOperations`'s command string
//!
//! [`hephaestus_sandbox::confine`] operates on an argv (`&[String]`) and hands back a
//! spawnable argv. `ExecOperations::run` (`hephaestus_tools::ops`), by contrast, takes a
//! single shell command STRING that its one implementation, `LocalExecOperations`, always
//! wraps as `<shell> --noprofile --norc -c <that string>` — there is no argv-shaped entry
//! point into it. Composing the two therefore needs one extra step this module owns:
//!
//! 1. Treat the invocation `LocalExecOperations` would itself perform — `/bin/bash
//!    --noprofile --norc -c <req.command>` — AS the argv to confine. (`/bin/bash` is
//!    hard-coded here to match `LocalExecOperations::new()`'s own hard-coded shell — see the
//!    `SHELL` constant below; `SandboxedExec` never constructs `LocalExecOperations` any other
//!    way, so the two can never disagree.)
//! 2. `confine` that five-element argv. On macOS this yields `sandbox-exec -p <profile> -D
//!    WRITABLE_ROOT_n=<root> … -- /bin/bash --noprofile --norc -c <req.command>` — a spawnable
//!    argv with NO shell involved anywhere in its own construction. On Linux (sandbox-linux.md
//!    §3, §7) `confine` yields `bwrap --unshare-user --ro-bind / / --bind <root> <root> … --
//!    /bin/bash --noprofile --norc -c <req.command>` — a second spawnable argv, built the same
//!    way and subject to the same step 3 below.
//! 3. `LocalExecOperations::run` only accepts a single command string, so this confined argv
//!    is shell-quoted (`shell_quote`, POSIX single-quote escaping — wrap in `'…'`, replace
//!    each `'` with `'\''`) element by element and joined with spaces into ONE string, handed
//!    to `inner.run` as `ExecRequest::command`. `LocalExecOperations` then runs `bash
//!    --noprofile --norc -c "<that joined string>"` — but this OUTER, unconfined bash never
//!    interprets a single byte of the original `req.command`: every element, including the
//!    original script (now one opaque single-quoted token), survives word-splitting intact and
//!    is handed by `exec` to `sandbox-exec`, which is what actually confines and runs it. This
//!    is a mechanical, total, well-understood quoting transform — not a decision about what
//!    the command MEANS — so it does not fall under "no `regex`/`str::contains` in the bash
//!    decision path": nothing here inspects `req.command` to decide anything about it.
//!
//! On a platform with no backend at all — neither macOS nor Linux — `confine` reports
//! `Enforcement::Unenforced` and returns the argv unchanged; this module then skips steps 2–3
//! entirely and calls `inner.run` with the ORIGINAL, unmodified request — there is no point
//! routing an unconfined command through an extra shell layer.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use hephaestus_events::{PermissionMode, StepId};
use hephaestus_sandbox::{
    Backend, ConfinedCommand, Enforcement, Network, PolicyError, ReadOnlyKind, SandboxPolicy,
    confine, ensure_dir, is_directory,
};
use hephaestus_tools::ExecOperations;
use hephaestus_tools::ops::{ExecOutcome, ExecRequest, ExecStatus, local::LocalExecOperations};

/// Observe one authorized shell invocation without granting, changing or repeating it.
/// The returned callback sees the actual process status, or None on an executor error,
/// before the tool can render, truncate or evict its output.
pub trait ExecObserver: Send + Sync {
    /// Return no callback for commands outside the user's selection.
    fn start(
        &self,
        step: StepId,
        cwd: &Path,
        command: &str,
    ) -> Option<Box<dyn FnOnce(Option<ExecStatus>) + '_>>;
}

/// Binds the current step to a read-only observer. The sandbox is still the only executor.
pub(crate) struct ObservedExec<'a> {
    pub(crate) sandbox: &'a SandboxedExec,
    pub(crate) step: StepId,
    pub(crate) observer: Option<&'a dyn ExecObserver>,
}

impl ExecOperations for ObservedExec<'_> {
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome> {
        let finish = self
            .observer
            .and_then(|o| o.start(self.step, req.cwd, req.command));
        let result = self.sandbox.run(req);
        if let Some(finish) = finish {
            finish(result.as_ref().ok().map(|out| out.status));
        }
        result
    }
}

/// The shell `LocalExecOperations::new()` hard-codes (`ops/local.rs`). Duplicated here,
/// deliberately, rather than read back from `inner` (which exposes no accessor for it):
/// `SandboxedExec::new` always constructs `inner` via `LocalExecOperations::new()`, never
/// `::with_shell`, so this literal can never drift from what `inner` actually runs.
const SHELL: &str = "/bin/bash";

/// The sandbox a turn in `mode` runs `bash` under (auto-mode-plan.md Task 7,
/// auto-mode.md §8.2). Roots, every mode: [`crate::containment::session_writable_roots`] — the
/// SAME list [`SandboxedExec::new`] and `policy.rs`'s file-tool containment check build their
/// own envelopes from (auto-mode.md §10.5 point 1), so the bash sandbox and the write/edit
/// `Ask` boundary can never disagree.
///
/// `Ask` and `Plan` get exactly today's policy: the writable roots, nothing else — `Network`
/// stays `Uncontrolled` and no read-only carve-out is added (Ruling A3).
///
/// `Auto` gets the same roots, `Network::Denied` (which also carries Task 1's
/// `--tmpfs /run`/`--new-session` on Linux and the macOS `user-preference-write`/`file-ioctl`
/// denies — both riding `with_network`, nothing extra to wire here), and the §7/§7.1 read-only
/// carve-out set:
/// - when `<cwd>/.git` exists: `<cwd>/.git` itself (a [`ReadOnlyKind::Literal`] — not
///   renameable; a directory gets bwrap's writable self-bind, a gitdir-pointer file an
///   ro-bind). **Only when `.git` is itself a directory** (review finding 1 — a linked
///   worktree's or a submodule's `.git` is a `gitdir:` pointer FILE, and probing a file as
///   though it had `config`/`hooks` inside it fails `NotADirectory`, not `NotFound`, which used
///   to propagate as a hard error and break every Auto turn there): `<cwd>/.git/config`
///   (`Literal`, only when present), `<cwd>/.git/hooks` (`Subpath`, made present first via
///   [`ensure_dir`] if it was absent — review finding 2, `git init --template=` may create none
///   at all, and an absent `Subpath` is rejected by [`SandboxPolicy::with_read_only`]), and —
///   review finding 6 — `<cwd>/.git/commondir` and `<cwd>/.git/config.worktree`, both `Literal`
///   and requested whether or not they exist (git never writes either during an ordinary
///   commit/branch, and both can redirect a later host-side git at a planted hook);
/// - **always**, present or absent: `<cwd>/.mcp.json` and `<cwd>/hephaestus.toml`, both
///   `Literal` — an absent one is enforced on Seatbelt and skipped on bwrap (Task 2; spec
///   §7.1, §10 item 11).
///
/// Built fresh from whatever is on disk right now, so a file created between two turns is
/// covered starting with the next turn built from this function, never retroactively.
///
/// Existence checks go through [`SandboxPolicy::new`] on the candidate path itself, never
/// `std::fs` directly (auto-mode.md §10.5, `containment.rs`'s own rule, applied here too): a
/// resolvable single-element root means the path exists, `PolicyError::RootUnresolvable` with
/// `NotFound` means it does not, and any other resolve failure propagates rather than guessing.
pub fn session_sandbox_policy(
    cwd: &Path,
    mode: PermissionMode,
) -> Result<SandboxPolicy, PolicyError> {
    let policy = SandboxPolicy::new(crate::containment::session_writable_roots(cwd))?;
    match mode {
        PermissionMode::Ask | PermissionMode::Plan => Ok(policy),
        PermissionMode::Auto => auto_policy(cwd, policy),
    }
}

/// The `Auto`-only half of [`session_sandbox_policy`]: network denial plus the `.git` /
/// `.mcp.json` / `hephaestus.toml` carve-out set, applied to an already-built `policy` whose
/// writable roots are `session_writable_roots(cwd)`.
fn auto_policy(cwd: &Path, policy: SandboxPolicy) -> Result<SandboxPolicy, PolicyError> {
    let policy = policy.with_network(Network::Denied);

    let mut carve_outs: Vec<(PathBuf, ReadOnlyKind)> = Vec::new();

    let git_dir = cwd.join(".git");
    if path_exists(&git_dir)? {
        carve_outs.push((git_dir.clone(), ReadOnlyKind::Literal));

        // Review finding 1: `.git` may be a plain FILE — a `gitdir:` pointer in a linked
        // worktree or a submodule (spec §7's own "when `.git` is a file" paragraph). Only a
        // directory `.git` has `config`/`hooks`/`commondir`/`config.worktree` inside it to probe
        // for; joining onto a file and canonicalizing fails `NotADirectory`, a DIFFERENT
        // `io::ErrorKind` than `path_exists` reads as "absent" (`NotFound`), so every one of the
        // probes below used to propagate as a hard `PolicyError` and fail every Auto turn in a
        // linked worktree. The `.git` literal pushed above already covers the gitfile case: the
        // pointer cannot be rewritten or renamed either way, and the real gitdir it points at is
        // out of scope by that same spec paragraph (it usually lives outside the cwd root, so it
        // is already read-only under the writable-roots policy).
        if is_directory(&git_dir)? {
            let git_config = git_dir.join("config");
            if path_exists(&git_config)? {
                carve_outs.push((git_config, ReadOnlyKind::Literal));
            }

            // Review finding 2: `git init --template=` (or an equivalently empty template)
            // creates NO `.git/hooks` at all. An absent `Subpath` is rejected by
            // `with_read_only` (it must exist), so without this, Auto would emit no rule for
            // `.git/hooks` whatsoever and a sandboxed command could `mkdir .git/hooks` and plant
            // `pre-commit` freely. `ensure_dir` creates it, empty — exactly what an ordinary
            // (non-`--template=`) `git init` already leaves behind, not a new kind of artifact —
            // so the `Subpath` carve-out below always finds something to protect on EITHER
            // backend (a Seatbelt-only fix would have left bwrap's gap open, since bwrap can
            // only protect a path that exists).
            let git_hooks = git_dir.join("hooks");
            if !path_exists(&git_hooks)? {
                ensure_dir(&git_hooks);
            }
            if path_exists(&git_hooks)? {
                carve_outs.push((git_hooks, ReadOnlyKind::Subpath));
            }
            // else: `ensure_dir` is best-effort (e.g. a read-only `.git`); no rule is emitted,
            // same as before this fix in that narrow case.

            // Review finding 6: git never writes `.git/commondir` or `.git/config.worktree`
            // during an ordinary commit/branch. Both are worktree-shaped files a sandboxed
            // command can otherwise plant or rewrite — a planted `commondir` redirected a later,
            // unconfined host-side `git commit` at a planted hook. Requested unconditionally,
            // present or absent, exactly like `.mcp.json`/`hephaestus.toml` below: an absent
            // `Literal` is denied on Seatbelt and skipped on bwrap (spec §7.1).
            carve_outs.push((git_dir.join("commondir"), ReadOnlyKind::Literal));
            carve_outs.push((git_dir.join("config.worktree"), ReadOnlyKind::Literal));
        }
    }

    // Requested whether or not they exist: an absent `Literal` still resolves (through its
    // parent) and is denied on Seatbelt; bwrap skips it (Task 2; spec §7.1, §10 item 11).
    carve_outs.push((cwd.join(".mcp.json"), ReadOnlyKind::Literal));
    carve_outs.push((cwd.join("hephaestus.toml"), ReadOnlyKind::Literal));

    policy.with_read_only(carve_outs)
}

/// Whether `path` exists, without `core` naming `std::fs` directly: probes it as a
/// single-element [`SandboxPolicy::new`] root, the same canonicalizing existence check
/// `containment.rs`'s ancestor walk is built from. `NotFound` means absent; any other resolve
/// failure (e.g. a non-directory ancestor component) propagates rather than being read as
/// "absent".
fn path_exists(path: &Path) -> Result<bool, PolicyError> {
    match SandboxPolicy::new([path.to_path_buf()]) {
        Ok(_) => Ok(true),
        Err(PolicyError::RootUnresolvable {
            kind: io::ErrorKind::NotFound,
            ..
        }) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Wraps `LocalExecOperations`. `confine()` rewrites the argv; the inner ops runs it. This is
/// the only place a tool's child process acquires a sandbox, which is what makes design.md
/// 2.5's "one choke point" true of processes and not just of policy.
pub struct SandboxedExec {
    inner: LocalExecOperations,
    policy: SandboxPolicy,
    // Interior mutability: `ExecOperations::run` takes `&self` (`tools` spec §5), so recording
    // the label `confine()` handed back needs a cell even though `SandboxedExec` is otherwise
    // immutable after construction. `Mutex`, not `RefCell`: `ExecOperations: Send + Sync` is
    // required for `SandboxedExec` to satisfy it too, and `RefCell` is not `Sync`.
    last_enforcement: Mutex<Option<Enforcement>>,
}

impl SandboxedExec {
    /// Workspace cwd + TMPDIR at minimum — build tools write to TMPDIR constantly, and denying
    /// it turns `cargo test` into a confusing failure rather than a policy decision.
    ///
    /// The roots come from `containment::session_writable_roots` (auto-mode-plan.md Task 0b,
    /// auto-mode.md §10.5 point 1) — the SAME two-element list `policy.rs`'s file-tool
    /// containment check builds its own envelope from, so the bash sandbox and the write/edit
    /// `Ask` boundary can never disagree. `std::env::temp_dir()` is the TMPDIR source, not a
    /// direct `std::env::var("TMPDIR")` read: `std::env::temp_dir()` already implements "read
    /// TMPDIR, fall back to `/tmp` if absent/empty" on Unix, so this is the config-shaped,
    /// single canonical way to ask "where does this platform put temp files" — not a
    /// `SystemTime::now()`-style non-determinism `core`'s logic depends on (Global Constraint 14
    /// is about timestamps reaching an event or a rendered string; a policy's writable roots are
    /// neither).
    ///
    /// Panics if `/bin/bash` does not exist (`LocalExecOperations::new()`'s own failure mode).
    /// This is deliberate, not an oversight: `hephaestus_tools::catalog`'s doc comment notes
    /// that `LocalExecOperations::new()`'s `io::Result` "belongs to whoever builds `core`'s
    /// `ToolContext` for a session" — this constructor is that owner — but this function's
    /// OWN signature, `Result<Self, PolicyError>`, is fixed by the plan to carry only
    /// `SandboxPolicy::new`'s failure (an unresolvable writable root). `PolicyError` is
    /// `#[non_exhaustive]` and defined in `hephaestus-sandbox`, so no variant exists here for
    /// "the host has no `/bin/bash`" and none can be added without a `sandbox`-crate change
    /// outside this task's scope. A missing `/bin/bash` is a host-environment precondition,
    /// not a per-session policy outcome — every existing call site in the workspace already
    /// treats it as fatal via `.expect(...)` (`tools::catalog`, `tools::tools::bash` tests) —
    /// so panicking here is consistent with that precedent rather than inventing a new one.
    /// Flagged for reviewer attention: a future task may want `SandboxedExec::new` to return a
    /// richer error type instead.
    ///
    /// Unchanged behavior (auto-mode-plan.md Task 7):
    /// `Self::with_policy(session_sandbox_policy(cwd, PermissionMode::Ask)?)` — every existing
    /// caller of `new` keeps getting today's Ask/Plan-shaped policy, byte-identical (Ruling A3).
    pub fn new(cwd: &Path) -> Result<Self, PolicyError> {
        let policy = session_sandbox_policy(cwd, PermissionMode::Ask)?;
        Ok(Self::with_policy(policy))
    }

    /// Builds a `SandboxedExec` that runs every `bash` call through `policy` (auto-mode-plan.md
    /// Task 7). The one place a turn's sandbox is rebuilt for a mode change:
    /// [`crate::turn::Agent::set_permission_sandbox`] calls this with a freshly built
    /// [`session_sandbox_policy`] and replaces its `Agent`'s `SandboxedExec` outright, discarding
    /// whatever `last_enforcement()` had recorded — a mode switch means the NEXT `bash` call is
    /// what tells the truth about the new policy, not a stale label from before the switch.
    pub fn with_policy(policy: SandboxPolicy) -> Self {
        let inner = LocalExecOperations::new().expect(
            "/bin/bash must exist: a missing shell breaks every tool call in the session \
             (tools spec §8.4), not just this one, so it is a fatal startup precondition here \
             rather than a policy decision this function's Result<_, PolicyError> can carry",
        );
        Self {
            inner,
            policy,
            last_enforcement: Mutex::new(None),
        }
    }

    /// The label from the most recent `confine()`, for `ToolCallDispatched` and
    /// `ErrorSource::Sandbox`. `None` before the first `run()`.
    pub fn last_enforcement(&self) -> Option<Enforcement> {
        *self
            .last_enforcement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn record(&self, enforcement: Enforcement) {
        *self
            .last_enforcement
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(enforcement);
    }
}

impl ExecOperations for SandboxedExec {
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome> {
        self.execute(req, false)
    }
}

impl SandboxedExec {
    fn execute(&self, req: ExecRequest<'_>, require_enforcement: bool) -> io::Result<ExecOutcome> {
        let ExecRequest {
            command,
            cwd,
            env,
            timeout,
        } = req;

        let script_argv = vec![
            SHELL.to_string(),
            "--noprofile".to_string(),
            "--norc".to_string(),
            "-c".to_string(),
            command.to_string(),
        ];
        let confined: ConfinedCommand = confine(&script_argv, &self.policy);
        let (argv, enforcement) = confined.into_parts();
        self.record(enforcement);

        if require_enforcement && !enforcement.is_enforced() {
            return Err(io::Error::other("comparison needs an enforcing sandbox"));
        }
        if !enforcement.is_enforced() {
            // Nothing was confined: `argv` is `script_argv` unchanged. Run the ORIGINAL
            // request as-is rather than routing it through a pointless extra shell layer that
            // would achieve nothing (test: when enforcement is `Unenforced`, the argv actually
            // run is unchanged — the condition branched on is enforcement, never the platform).
            return self.inner.run(ExecRequest {
                command,
                cwd,
                env,
                timeout,
            });
        }

        // Enforced (`Partial`, on either backend `confine` currently ships — Seatbelt or
        // bwrap): `argv` is the confining invocation described in the module doc comment.
        // `inner` only accepts one command string; shell-quote every element and join.
        let quoted_command = argv
            .iter()
            .map(|arg| shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ");
        self.inner.run(ExecRequest {
            command: &quoted_command,
            cwd,
            env,
            timeout,
        })
    }
}

/// Replay an explicitly confirmed check in a temporary snapshot. The
/// caller selects the directory and exact previously verified command.
/// Gate decisions are local to this diagnostic and never enter a model turn.
pub fn compare_check(
    cwd: &Path,
    command: &str,
    policy: &dyn crate::Policy,
    hooks: &mut dyn crate::ToolHooks,
    session: hephaestus_events::SessionId,
    step: StepId,
) -> Result<(ExecStatus, String), &'static str> {
    use hephaestus_events::{ContentBlock, ToolCallId, ToolCallRef, ToolOutcome};
    use hephaestus_tools::ops::EnvSpec;
    struct Confirmed<'a>(&'a ToolCallRef);
    impl crate::Approver for Confirmed<'_> {
        fn request(&mut self, prompt: crate::ApprovalPrompt) -> crate::ApprovalDecision {
            if prompt.call == *self.0 {
                crate::ApprovalDecision::AllowOnce
            } else {
                crate::ApprovalDecision::Deny
            }
        }
    }
    let call = ToolCallRef {
        id: ToolCallId::new(format!("comparison-{}", step.step)),
        slot: 0,
        name: crate::BASH_TOOL_NAME.into(),
        args: serde_json::json!({"command":command}),
    };
    let mut sink = crate::MemorySink::new(session);
    let clock = crate::SystemClock;
    let denied = "The comparison was blocked by the tool policy or a hook.";
    if crate::gate(
        &mut sink,
        &clock,
        policy,
        &mut Confirmed(&call),
        hooks,
        cwd,
        &call,
        step,
    )
    .map_err(|_| denied)?
        != crate::GateOutcome::Proceed
    {
        return Err(denied);
    }
    if crate::auto_mode_unavailable_reason().is_some() {
        return Err("An enforcing sandbox is required for comparison.");
    }
    // No shared temp or worktree write access, and no inherited API keys.
    let sandbox = SandboxPolicy::new([cwd.to_owned()])
        .map_err(|_| "Could not isolate the test directory.")?
        .with_network(Network::Denied);
    let mut env = std::collections::BTreeMap::new();
    for name in [
        "HOME",
        "PATH",
        "LANG",
        "LC_ALL",
        "RUSTUP_HOME",
        "CARGO_HOME",
    ] {
        if let Ok(value) = std::env::var(name) {
            env.insert(name.to_owned(), value);
        }
    }
    env.insert("TMPDIR".into(), cwd.to_string_lossy().into_owned());
    env.insert("CARGO_NET_OFFLINE".into(), "true".into());
    // The global sccache wrapper connects to a shared daemon and fails
    // under network isolation. Keep compiler output in each copy instead.
    env.insert("RUSTC_WRAPPER".into(), String::new());
    env.insert("RUSTC_WORKSPACE_WRAPPER".into(), String::new());
    env.insert(
        "CARGO_TARGET_DIR".into(),
        cwd.join("target").to_string_lossy().into_owned(),
    );
    let result = SandboxedExec::with_policy(sandbox)
        .execute(
            ExecRequest {
                command,
                cwd,
                env: EnvSpec::Exact(&env),
                timeout: crate::config::EXEC_TIMEOUT,
            },
            true,
        )
        .map_err(|_| "Could not execute the comparison in a sandbox.")?;
    let body = format!("{}\n{}", result.stdout, result.stderr);
    let outcome = ToolOutcome::Ok {
        content: vec![ContentBlock::text(body.clone())],
    };
    hooks
        .post_tool_use(&mut sink, &clock, &call, &outcome, step)
        .map_err(|_| denied)?;
    Ok((result.status, body))
}

/// POSIX single-quote escaping: wrap `s` in `'…'`, and replace every embedded `'` with
/// `'\''` (close the quote, an escaped literal quote, reopen the quote). This is the standard,
/// total transform (`shlex.quote`/`shell-escape`) — it is correct for every byte sequence a
/// `&str` can hold, including newlines (literal inside single quotes) and any shell
/// metacharacter, with no case that needs special handling. Not a decision about the
/// command's MEANING, so it is not part of "the bash decision path" `bash.rs`/`policy.rs`
/// avoid `str::contains`/`regex` in — it never inspects `s` to decide anything, only to copy
/// it byte-for-byte with one substitution rule applied uniformly.
fn shell_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// A sandbox runner failure — the confining backend itself broke — distinguished from a policy
/// denial: the same distinction, now driven by `backend` instead of hard-coded to Seatbelt
/// (sandbox-linux.md §8.2). A single fixed prefix and exit-code pair answered `false` for
/// *every* bwrap runner failure, which would have handed the model a denial that never
/// happened; this reads the pair from `Backend::runner_error_prefix()` /
/// `Backend::runner_failure_exit_codes()` instead, taking the `Backend` from the `Enforcement`
/// this module already records. The provenance for Seatbelt's own `&[64, 65]` — a fixed prefix
/// plus exit 65 alone misses the exit-64 usage signature the sandbox lane recorded — now lives
/// on that method, beside the data it explains, rather than here.
///
/// A program under confinement may legitimately exit with one of its backend's own codes on its
/// own; the prefix is required alongside the code in every case, precisely so that is not
/// misread as the runner itself failing.
///
/// **Known limit, not a surprise (sandbox-linux.md §8.2, §4.1): a missing interpreter is
/// diagnosed by `core`'s own outer `bash`, not by either backend's diagnostics** —
/// `bash: line 1: /usr/bin/bwrap: No such file or directory`, exit 127 — which carries neither
/// backend's prefix nor either backend's exit code, so this still answers `false` for that case.
/// The command genuinely never ran either way, so this is a misclassification, not a leak; the
/// intended repair is `core`'s startup availability probe (sandbox-linux.md §4.2) making the
/// case unreachable in practice, not widening this table to match text the shell wrote instead
/// of text the sandbox wrote.
pub fn is_runner_failure(backend: Backend, status: ExecStatus, stderr: &str) -> bool {
    let codes = backend.runner_failure_exit_codes();
    matches!(status, ExecStatus::Exited { code } if codes.contains(&code))
        && stderr.starts_with(backend.runner_error_prefix())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_tools::ops::EnvSpec;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    /// A uniquely-named temporary directory, removed on drop. Mirrors the same small helper
    /// every other crate in this workspace keeps privately (`sandbox::test_support`,
    /// `tools::testutil`) rather than sharing one across a crate boundary — this is the first
    /// and only call site in `core` today.
    ///
    /// Rooted under `CARGO_MANIFEST_DIR`, deliberately NOT under `std::env::temp_dir()`:
    /// `SandboxedExec::new` always adds `std::env::temp_dir()` itself as a second writable
    /// root, so a test directory nested inside it would either get silently dropped by
    /// `SandboxPolicy::new`'s "drop a root nested in an already-retained one" normalization
    /// (breaking `policy_includes_cwd_and_tmpdir`, which wants to observe BOTH roots
    /// separately) or — worse — make `writes_outside_writable_roots_are_denied`'s "outside"
    /// directory not actually be outside any writable root at all.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target")
                .join("sandboxed-test-tmp")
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

    fn req<'a>(command: &'a str, cwd: &'a Path) -> ExecRequest<'a> {
        ExecRequest {
            command,
            cwd,
            env: EnvSpec::Inherit,
            timeout: Duration::from_secs(5),
        }
    }

    /// Test 8. The argv actually run begins with `SANDBOX_EXEC` on macOS, with `BWRAP` on
    /// Linux; on every other platform it is unchanged and `last_enforcement()` reports
    /// `Unenforced`. Three arms, no silent skip (sandbox-linux.md plan Task 4, Global
    /// Constraint 17): macOS and Linux each report `Partial`, and only a platform with neither
    /// backend falls through to `Unenforced`.
    ///
    /// `SandboxedExec` deliberately exposes no accessor for the argv it actually spawned (only
    /// `last_enforcement()` and the `ExecOutcome`), so this asserts the property two ways
    /// instead of by string-matching a captured argv: the label `confine()` reported
    /// (`Partial { backend: MacosSeatbelt }` only ever means the macOS branch — the one that
    /// prepends `SANDBOX_EXEC` — actually ran; see `hephaestus_sandbox::confine`), and that the
    /// command still executed successfully THROUGH that layer (reporting the confined cwd).
    /// `writes_outside_writable_roots_are_denied` and `writes_inside_the_cwd_root_succeed`
    /// below are the stronger, behavioral proof that `sandbox-exec` is actually in the loop —
    /// they observe its enforcement effect directly, not just the label claiming it.
    #[test]
    fn exec_is_confined() {
        let dir = TempDir::new("exec-is-confined");
        let exec = SandboxedExec::new(dir.path()).unwrap();
        let out = exec.run(req("pwd", dir.path())).unwrap();

        #[cfg(target_os = "macos")]
        {
            assert!(matches!(
                exec.last_enforcement(),
                Some(Enforcement::Partial { .. })
            ));
            // The command still ran (through sandbox-exec) and reported the confined cwd.
            let expected = dir.path().canonicalize().unwrap();
            assert_eq!(out.stdout.trim_end(), expected.to_str().unwrap());
        }
        #[cfg(target_os = "linux")]
        {
            assert!(matches!(
                exec.last_enforcement(),
                Some(Enforcement::Partial { .. })
            ));
            // The command still ran (through bwrap) and reported the confined cwd.
            let expected = dir.path().canonicalize().unwrap();
            assert_eq!(out.stdout.trim_end(), expected.to_str().unwrap());
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            assert!(matches!(
                exec.last_enforcement(),
                Some(Enforcement::Unenforced { .. })
            ));
            let expected = dir.path().canonicalize().unwrap();
            assert_eq!(out.stdout.trim_end(), expected.to_str().unwrap());
        }
    }

    /// Test 9. After a run, `last_enforcement()` is `Some` — recorded, not dropped.
    #[test]
    fn enforcement_is_recorded_not_dropped() {
        let dir = TempDir::new("enforcement-recorded");
        let exec = SandboxedExec::new(dir.path()).unwrap();
        assert!(exec.last_enforcement().is_none());
        exec.run(req("true", dir.path())).unwrap();
        assert!(exec.last_enforcement().is_some());
    }

    /// Test 10. Both the cwd and TMPDIR appear among `writable_roots()`, canonicalized. On
    /// macOS the canonicalization is the point: whatever `std::env::temp_dir()` returns
    /// (`/tmp` when `TMPDIR` is unset, or a per-session `/var/folders/…` path when it is —
    /// this machine's own interactive sessions use the latter) resolves under `/private`,
    /// since both `/tmp` and `/var` are themselves symlinks into it. The plan's own text
    /// (`/private/tmp`, not `/tmp`) illustrates the unset-`TMPDIR` case; asserting the general
    /// `/private` prefix instead of that one literal path is what makes this test pass
    /// regardless of which of the two shapes this machine's `TMPDIR` happens to produce,
    /// while still proving `SandboxPolicy::new` canonicalized rather than storing it verbatim.
    #[test]
    fn policy_includes_cwd_and_tmpdir() {
        let dir = TempDir::new("policy-roots");
        let exec = SandboxedExec::new(dir.path()).unwrap();

        let roots: Vec<PathBuf> = exec
            .policy
            .writable_roots()
            .iter()
            .map(|r| r.as_path().to_path_buf())
            .collect();

        let expected_cwd = dir.path().canonicalize().unwrap();
        assert!(roots.contains(&expected_cwd));

        let expected_tmp = std::env::temp_dir().canonicalize().unwrap();
        assert!(roots.contains(&expected_tmp));

        #[cfg(target_os = "macos")]
        {
            assert!(expected_tmp.starts_with("/private/"));
            assert_ne!(expected_tmp, std::env::temp_dir());
        }
    }

    /// auto-mode-plan.md Task 0b, pure test: `containment::session_writable_roots(cwd)` builds
    /// the SAME roots `SandboxedExec::new` does — placed here, not in `containment.rs`'s own
    /// test module, because it is the one place with direct access to `SandboxedExec`'s private
    /// `policy` field (the accessor `policy_includes_cwd_and_tmpdir` above already uses).
    #[test]
    fn envelope_roots_are_sandboxed_exec_roots() {
        let dir = TempDir::new("envelope-roots-match");
        let exec = SandboxedExec::new(dir.path()).unwrap();
        let exec_roots: Vec<PathBuf> = exec
            .policy
            .writable_roots()
            .iter()
            .map(|r| r.as_path().to_path_buf())
            .collect();

        let via_containment =
            SandboxPolicy::new(crate::containment::session_writable_roots(dir.path())).unwrap();
        let containment_roots: Vec<PathBuf> = via_containment
            .writable_roots()
            .iter()
            .map(|r| r.as_path().to_path_buf())
            .collect();

        assert_eq!(exec_roots, containment_roots);
    }

    /// Test 11. Seatbelt half (unchanged behavior, now routed through `Backend`): exit 64 and
    /// exit 65 with its `runner_error_prefix()` both return true; exit 1 with the prefix absent
    /// returns false; exit 65 without the prefix returns false — a program may legitimately
    /// exit 65. Linux half, added by sandbox-linux.md plan Task 4 item 4, ungated (both
    /// backends' tables are exercised on macOS, which is the point of putting the table in
    /// `sandbox`): `Backend::LinuxBubblewrap` with `"bwrap: cannot create new namespace"` and
    /// exit 1 is a runner failure; the same stderr with exit 65 is not (wrong code for that
    /// backend); a Seatbelt-prefixed message with exit 1 is not (right code for bwrap, wrong
    /// backend for the prefix) — the two backends' tables do not leak into each other.
    #[test]
    fn runner_failure_detects_both_exit_codes() {
        let seatbelt_prefixed = format!(
            "{}something went wrong",
            Backend::MacosSeatbelt.runner_error_prefix()
        );

        assert!(is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Exited { code: 64 },
            &seatbelt_prefixed
        ));
        assert!(is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Exited { code: 65 },
            &seatbelt_prefixed
        ));

        assert!(!is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Exited { code: 1 },
            "no prefix here"
        ));
        assert!(!is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Exited { code: 65 },
            "no prefix here"
        ));
        assert!(!is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Exited { code: 64 },
            ""
        ));
        assert!(!is_runner_failure(
            Backend::MacosSeatbelt,
            ExecStatus::Signalled { signal: 9 },
            &seatbelt_prefixed
        ));

        let bwrap_prefixed = format!(
            "{}cannot create new namespace",
            Backend::LinuxBubblewrap.runner_error_prefix()
        );

        assert!(is_runner_failure(
            Backend::LinuxBubblewrap,
            ExecStatus::Exited { code: 1 },
            &bwrap_prefixed
        ));
        assert!(!is_runner_failure(
            Backend::LinuxBubblewrap,
            ExecStatus::Exited { code: 65 },
            &bwrap_prefixed
        ));
        assert!(!is_runner_failure(
            Backend::LinuxBubblewrap,
            ExecStatus::Exited { code: 1 },
            &seatbelt_prefixed
        ));
    }

    /// A confined command cannot write outside its writable roots — the actual sandboxing
    /// effect, not just the label. macOS only: off macOS nothing is enforced.
    #[cfg(target_os = "macos")]
    #[test]
    fn writes_outside_writable_roots_are_denied() {
        let dir = TempDir::new("write-denied");
        let outside = TempDir::new("write-denied-outside");
        let exec = SandboxedExec::new(dir.path()).unwrap();

        let target = outside.path().join("blocked.txt");
        let command = format!("echo denied > {}", target.display());
        let out = exec.run(req(&command, dir.path())).unwrap();

        assert!(!matches!(out.status, ExecStatus::Exited { code: 0 }));
        assert!(!target.exists());
    }

    /// A confined command CAN write inside the cwd writable root.
    #[cfg(target_os = "macos")]
    #[test]
    fn writes_inside_the_cwd_root_succeed() {
        let dir = TempDir::new("write-allowed");
        let exec = SandboxedExec::new(dir.path()).unwrap();

        let out = exec
            .run(req("echo allowed > inside.txt", dir.path()))
            .unwrap();
        assert_eq!(out.status, ExecStatus::Exited { code: 0 });
        assert_eq!(
            std::fs::read_to_string(dir.path().join("inside.txt")).unwrap(),
            "allowed\n"
        );
    }

    /// `shell_quote` round-trips through an actual shell for hostile content: embedded single
    /// quotes, double quotes, backslashes, `$`, backticks, and newlines all survive as literal
    /// bytes rather than being interpreted.
    #[test]
    fn shell_quote_round_trips_hostile_content() {
        let dir = TempDir::new("shell-quote-round-trip");
        let exec = LocalExecOperations::new().expect("bash must exist for this test suite");
        let hostile = "it's a \"test\" with `backticks`, $vars, \\backslashes\\, and\nnewlines";

        let quoted = shell_quote(hostile);
        let command = format!("printf %s {quoted}");
        let out = exec
            .run(ExecRequest {
                command: &command,
                cwd: dir.path(),
                env: EnvSpec::Inherit,
                timeout: Duration::from_secs(5),
            })
            .unwrap();

        assert_eq!(out.stdout, hostile);
    }

    // ---- auto-mode-plan.md Task 7: session_sandbox_policy ----

    /// Ruling A3: `Ask` and `Plan` each build EXACTLY today's policy. Proven by comparing
    /// `confine()`'s own output (cross-platform, unlike reaching for `seatbelt_profile`/
    /// `bwrap_argv` directly — the latter is `pub(crate)` to `hephaestus_sandbox` and
    /// unreachable from here anyway) between a policy built the old way,
    /// `SandboxPolicy::new(session_writable_roots(cwd))`, and one built through
    /// `session_sandbox_policy` for each of the two modes.
    #[test]
    fn ask_and_plan_policy_is_byte_identical_to_today() {
        let dir = TempDir::new("ask-plan-byte-identical");
        let today =
            SandboxPolicy::new(crate::containment::session_writable_roots(dir.path())).unwrap();
        let confined_today = confine(&[], &today);

        for mode in [PermissionMode::Ask, PermissionMode::Plan] {
            let policy = session_sandbox_policy(dir.path(), mode).unwrap();
            assert_eq!(confine(&[], &policy), confined_today, "mode = {mode:?}");
        }
    }

    /// `Auto` sets `Network::Denied` — which alone also carries Task 1's Linux `--tmpfs
    /// /run`/`--new-session` and macOS `user-preference-write`/`file-ioctl` denies, since every
    /// one of those rides `with_network` and none is wired separately here.
    #[test]
    fn auto_policy_denies_network() {
        let dir = TempDir::new("auto-denies-network");
        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        assert_eq!(policy.network, Network::Denied);
    }

    /// When `<cwd>/.git` exists with both `config` and `hooks` present, all three carve-outs
    /// land: `.git` itself and `.git/config` as `Literal`, `.git/hooks` as `Subpath`.
    #[test]
    fn auto_policy_carves_out_git_hooks_config_and_literal_when_present() {
        let dir = TempDir::new("auto-git-carve-outs");
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        let git_dir = std::fs::canonicalize(dir.path().join(".git")).unwrap();
        let git_config = std::fs::canonicalize(dir.path().join(".git/config")).unwrap();
        let git_hooks = std::fs::canonicalize(dir.path().join(".git/hooks")).unwrap();
        let carve_outs = policy.read_only_paths();

        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == git_dir.as_path() && c.kind() == ReadOnlyKind::Literal),
            "missing .git Literal carve-out: {carve_outs:?}"
        );
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == git_config.as_path() && c.kind() == ReadOnlyKind::Literal),
            "missing .git/config Literal carve-out: {carve_outs:?}"
        );
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == git_hooks.as_path() && c.kind() == ReadOnlyKind::Subpath),
            "missing .git/hooks Subpath carve-out: {carve_outs:?}"
        );
    }

    /// A present `.mcp.json` is carved out as a `Literal`.
    #[test]
    fn auto_policy_carves_out_mcp_json_when_present() {
        let dir = TempDir::new("auto-mcp-json-present");
        std::fs::write(dir.path().join(".mcp.json"), "{}").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let mcp_json = std::fs::canonicalize(dir.path().join(".mcp.json")).unwrap();

        assert!(
            policy
                .read_only_paths()
                .iter()
                .any(|c| c.as_path() == mcp_json.as_path() && c.kind() == ReadOnlyKind::Literal)
        );
    }

    /// spec §7.1, §10 item 11: `.mcp.json` and `hephaestus.toml` are requested whether or not
    /// they exist — `with_read_only` resolves an absent `Literal` through its parent, so both
    /// still get a canonical carve-out path even though neither is created here.
    #[test]
    fn auto_policy_requests_mcp_json_and_hephaestus_toml_even_when_absent() {
        let dir = TempDir::new("auto-mcp-heph-absent");
        assert!(!dir.path().join(".mcp.json").exists());
        assert!(!dir.path().join("hephaestus.toml").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        let canonical_cwd = std::fs::canonicalize(dir.path()).unwrap();
        let expected_mcp = canonical_cwd.join(".mcp.json");
        let expected_heph = canonical_cwd.join("hephaestus.toml");
        let carve_outs = policy.read_only_paths();

        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == expected_mcp.as_path()
                    && c.kind() == ReadOnlyKind::Literal),
            "missing absent .mcp.json carve-out: {carve_outs:?}"
        );
        assert!(
            carve_outs.iter().any(
                |c| c.as_path() == expected_heph.as_path() && c.kind() == ReadOnlyKind::Literal
            ),
            "missing absent hephaestus.toml carve-out: {carve_outs:?}"
        );
    }

    /// No `.git` at all: none of the three git-shaped carve-outs are added — only the two
    /// unconditional ones (`.mcp.json`, `hephaestus.toml`) appear.
    #[test]
    fn auto_policy_without_git_has_no_git_carve_out() {
        let dir = TempDir::new("auto-no-git");
        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        let git_shaped = policy.read_only_paths().iter().any(|c| {
            matches!(
                c.as_path().file_name().and_then(|n| n.to_str()),
                Some(".git") | Some("config") | Some("hooks")
            )
        });
        assert!(!git_shaped);
        assert_eq!(policy.read_only_paths().len(), 2);
    }

    /// Initializes a minimal, real git repo at `dir` (a plain `git init` plus enough identity
    /// config to commit) — test setup, so `std::process::Command` here is not the production
    /// rule this crate holds itself to.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn init_git_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .expect("git must be on PATH for this test suite");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
    }

    /// A confined `bash` under `Auto` cannot reach the host's own loopback listener — the
    /// `Network::Denied` effect proper, not just the label (auto-mode.md §5).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_cannot_reach_host_loopback() {
        let dir = TempDir::new("auto-no-loopback");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // Accepts in the background so this test cannot hang even if a connection somehow got
        // through; never joined — the process ending at test exit is what reclaims it.
        let _acceptor = std::thread::spawn(move || {
            let _ = listener.accept();
        });

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let command = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");
        let out = exec.run(req(&command, dir.path())).unwrap();

        assert!(
            !out.stdout.contains("connected"),
            "the connection must not have succeeded: stdout={:?} stderr={:?}",
            out.stdout,
            out.stderr
        );
    }

    /// A confined `bash` under `Auto` cannot write `.git/hooks/*` or `.git/config` (auto-mode.md
    /// §7 — this is the carve-out's whole point, not just the label).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_cannot_write_git_hooks_or_config() {
        let dir = TempDir::new("auto-no-git-write");
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);

        let hooks_out = exec.run(req("touch .git/hooks/x", dir.path())).unwrap();
        assert!(!matches!(hooks_out.status, ExecStatus::Exited { code: 0 }));
        assert!(!dir.path().join(".git/hooks/x").exists());

        let config_out = exec.run(req("touch .git/config", dir.path())).unwrap();
        assert!(!matches!(config_out.status, ExecStatus::Exited { code: 0 }));
    }

    /// The §7 measurement Q1's whole ruling rests on: `git commit` still works under `Auto`,
    /// even though `.git/hooks` and `.git/config` are read-only.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_can_commit() {
        let dir = TempDir::new("auto-can-commit");
        init_git_repo(dir.path());
        std::fs::write(dir.path().join("committed.txt"), "content\n").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec
            .run(req("git add -A && git commit -m x", dir.path()))
            .unwrap();
        assert_eq!(
            out.status,
            ExecStatus::Exited { code: 0 },
            "stdout: {}\nstderr: {}",
            out.stdout,
            out.stderr
        );

        let log = std::process::Command::new("git")
            .args(["log", "--oneline"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            String::from_utf8_lossy(&log.stdout).contains('x'),
            "commit must be in the log: {:?}",
            String::from_utf8_lossy(&log.stdout)
        );
    }

    /// `.git` itself is not renameable under `Auto` (Task 2's `Literal` carve-out; measured
    /// EBUSY on Linux — bwrap's writable self-bind makes `.git` a mount point, and moving a
    /// mount point's source is refused).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_cannot_rename_dot_git() {
        let dir = TempDir::new("auto-no-rename-git");
        init_git_repo(dir.path());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec.run(req("mv .git .g", dir.path())).unwrap();

        assert!(
            !matches!(out.status, ExecStatus::Exited { code: 0 }),
            "stderr: {}",
            out.stderr
        );
        assert!(dir.path().join(".git").exists());
        assert!(!dir.path().join(".g").exists());
    }

    /// Ordinary work in the tree — outside `.git` entirely — is unaffected by the carve-out set.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_can_write_worktree() {
        let dir = TempDir::new("auto-can-write-worktree");
        init_git_repo(dir.path());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec.run(req("echo hi > worktree.txt", dir.path())).unwrap();

        assert_eq!(out.status, ExecStatus::Exited { code: 0 }, "{}", out.stderr);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("worktree.txt")).unwrap(),
            "hi\n"
        );
    }

    /// An ABSENT `hephaestus.toml` is still denied on Seatbelt (spec §7.1, measured): neither
    /// the exact-case name nor a differently-cased one can be created, because macOS's default
    /// case-insensitive filesystem resolves both to the same denied literal.
    #[cfg(target_os = "macos")]
    #[test]
    fn auto_exec_cannot_create_hephaestus_toml_on_macos() {
        let dir = TempDir::new("auto-no-heph-toml-macos");
        assert!(!dir.path().join("hephaestus.toml").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);

        let lower = exec
            .run(req("echo x > hephaestus.toml", dir.path()))
            .unwrap();
        assert!(!matches!(lower.status, ExecStatus::Exited { code: 0 }));
        assert!(!dir.path().join("hephaestus.toml").exists());

        let upper = exec
            .run(req("echo x > HEPHAESTUS.TOML", dir.path()))
            .unwrap();
        assert!(!matches!(upper.status, ExecStatus::Exited { code: 0 }));
        assert!(!dir.path().join("HEPHAESTUS.TOML").exists());
    }

    /// The named gap (spec §10 item 11): bwrap skips an absent `Literal` carve-out entirely, so
    /// creating a `hephaestus.toml` that did not exist before succeeds on Linux, where the same
    /// create is denied on Seatbelt (`auto_exec_cannot_create_hephaestus_toml_on_macos`). This
    /// test DOCUMENTS the gap; it does not claim it is closed.
    #[cfg(target_os = "linux")]
    #[test]
    fn auto_exec_can_create_absent_hephaestus_toml_on_linux() {
        let dir = TempDir::new("auto-heph-toml-linux-gap");
        assert!(!dir.path().join("hephaestus.toml").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec
            .run(req("echo x > hephaestus.toml", dir.path()))
            .unwrap();

        assert_eq!(out.status, ExecStatus::Exited { code: 0 }, "{}", out.stderr);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hephaestus.toml")).unwrap(),
            "x\n"
        );
    }

    /// A PRESENT `hephaestus.toml` is denied on both backends: presence is recorded when the
    /// policy is built, and a present `Literal` is enforced on bwrap too (unlike an absent one).
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_cannot_modify_present_hephaestus_toml() {
        let dir = TempDir::new("auto-no-modify-present-heph-toml");
        std::fs::write(dir.path().join("hephaestus.toml"), "[provider]\n").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec
            .run(req("echo x > hephaestus.toml", dir.path()))
            .unwrap();

        assert!(!matches!(out.status, ExecStatus::Exited { code: 0 }));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hephaestus.toml")).unwrap(),
            "[provider]\n"
        );
    }

    /// Documents Q5 (accepted, not defended, auto-mode-plan.md Revision 3): local git history is
    /// destructible in `Auto`. After `rm -rf .git`, only the two protected entries — `config`
    /// and `hooks` — survive; `.git` itself cannot be removed either (it is the `Literal`
    /// carve-out), but everything else underneath it is ordinary, writable content and goes. A
    /// later change to this behavior must update this test deliberately, not by accident.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_rm_rf_dot_git_is_not_prevented() {
        let dir = TempDir::new("auto-rm-rf-git-gap");
        init_git_repo(dir.path());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let _ = exec.run(req("rm -rf .git", dir.path())).unwrap();

        let git_dir = dir.path().join(".git");
        assert!(
            git_dir.exists(),
            "the .git Literal carve-out itself survives"
        );
        let mut remaining: Vec<String> = std::fs::read_dir(&git_dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        remaining.sort();
        assert_eq!(remaining, vec!["config".to_string(), "hooks".to_string()]);
    }

    // ---- Review fixes: gitfile (finding 1), absent hooks (finding 2), commondir/config.worktree
    // (finding 6) ----

    /// Review finding 1. When `<cwd>/.git` is a plain FILE (a linked worktree's or a submodule's
    /// `gitdir:` pointer, spec §7's own "when `.git` is a file" paragraph), `session_sandbox_
    /// policy` must not error. Before this fix, `config`/`hooks` were probed as though `.git`
    /// were always a directory; joining a path onto a file and canonicalizing it fails
    /// `NotADirectory`, which `path_exists` — correctly — does not read as "absent", so the error
    /// propagated and every Auto turn in a linked worktree failed. Only the `.git` literal itself
    /// (plus the two unconditional carve-outs) should be requested — no `config`/`hooks`/
    /// `commondir`/`config.worktree` entries, since none of those exist to probe for.
    #[test]
    fn auto_policy_with_gitfile_does_not_error() {
        let dir = TempDir::new("auto-gitfile");
        std::fs::write(dir.path().join(".git"), "gitdir: /somewhere/else\n").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        let git_file = std::fs::canonicalize(dir.path().join(".git")).unwrap();
        let carve_outs = policy.read_only_paths();
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == git_file.as_path() && c.kind() == ReadOnlyKind::Literal),
            "missing the gitfile literal carve-out: {carve_outs:?}"
        );
        let git_shaped_children = carve_outs
            .iter()
            .filter(|c| {
                matches!(
                    c.as_path().file_name().and_then(|n| n.to_str()),
                    Some("config") | Some("hooks") | Some("commondir") | Some("config.worktree")
                )
            })
            .count();
        assert_eq!(
            git_shaped_children, 0,
            "a gitfile has nothing inside it to probe: {carve_outs:?}"
        );
        // The gitfile literal, plus the two unconditional `.mcp.json`/`hephaestus.toml` entries.
        assert_eq!(carve_outs.len(), 3, "carve-outs were: {carve_outs:?}");
    }

    /// Review finding 1, enforcement half. A real linked worktree (`git worktree add`, whose own
    /// `.git` is genuinely a `gitdir:` pointer file) runs an ordinary Auto `bash` call without
    /// error — the regression this finding reports (`session_sandbox_policy(...).unwrap()`
    /// panicking on `PolicyError::RootUnresolvable { kind: NotADirectory, .. }`) would fail this
    /// test at that `unwrap()`, before any sandbox is even spawned.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_works_in_a_linked_worktree() {
        let main_repo = TempDir::new("auto-linked-worktree-main");
        init_git_repo(main_repo.path());
        std::fs::write(main_repo.path().join("a.txt"), "a\n").unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(main_repo.path())
                .status()
                .expect("git must be on PATH for this test suite");
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["add", "-A"]);
        run(&["commit", "-m", "init"]);

        let worktree = TempDir::new("auto-linked-worktree-linked");
        // `git worktree add` creates the target directory itself; `TempDir::new` already made it
        // (empty), so make room for git to do that.
        std::fs::remove_dir(worktree.path()).unwrap();
        run(&[
            "worktree",
            "add",
            "-b",
            "auto-linked-worktree-branch",
            worktree.path().to_str().unwrap(),
        ]);
        assert!(
            worktree.path().join(".git").is_file(),
            "a linked worktree's own .git must be a gitdir pointer file, not a directory"
        );

        let policy = session_sandbox_policy(worktree.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec
            .run(req("echo hi > wt-file.txt", worktree.path()))
            .unwrap();
        assert_eq!(
            out.status,
            ExecStatus::Exited { code: 0 },
            "stdout: {}\nstderr: {}",
            out.stdout,
            out.stderr
        );
        assert_eq!(
            std::fs::read_to_string(worktree.path().join("wt-file.txt")).unwrap(),
            "hi\n"
        );
    }

    /// Review finding 2. An absent `.git/hooks` (as `git init --template=` with an empty
    /// template leaves behind) is created, empty, by `ensure_dir` at policy-build time, and then
    /// carved out as a `Subpath` — not silently left unprotected the way it was before this fix.
    #[test]
    fn auto_policy_creates_and_carves_out_absent_git_hooks() {
        let dir = TempDir::new("auto-git-hooks-absent");
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        assert!(!dir.path().join(".git/hooks").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        assert!(
            dir.path().join(".git/hooks").is_dir(),
            "ensure_dir should have created an empty .git/hooks"
        );
        let git_hooks = std::fs::canonicalize(dir.path().join(".git/hooks")).unwrap();
        let carve_outs = policy.read_only_paths();
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == git_hooks.as_path() && c.kind() == ReadOnlyKind::Subpath),
            "missing .git/hooks Subpath carve-out after creation: {carve_outs:?}"
        );
    }

    /// Review finding 2, enforcement half. Simulates `git init --template=` (no `.git/hooks` at
    /// all) by removing the directory `git init` itself created, then confirms a sandboxed
    /// command can no longer `mkdir .git/hooks` and plant a `pre-commit` hook — the exact
    /// exploit this finding reports. Before this fix, no rule at all was emitted for
    /// `.git/hooks` in this case, on either backend.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn auto_exec_cannot_plant_hooks_when_absent_initially() {
        let dir = TempDir::new("auto-plant-hooks-absent");
        init_git_repo(dir.path());
        std::fs::remove_dir_all(dir.path().join(".git/hooks")).unwrap();
        assert!(!dir.path().join(".git/hooks").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);

        let out = exec
            .run(req(
                "mkdir -p .git/hooks && echo evil > .git/hooks/pre-commit",
                dir.path(),
            ))
            .unwrap();
        assert!(
            !matches!(out.status, ExecStatus::Exited { code: 0 }),
            "stdout: {}\nstderr: {}",
            out.stdout,
            out.stderr
        );
        assert!(!dir.path().join(".git/hooks/pre-commit").exists());
    }

    /// Review finding 6. `.git/commondir` and `.git/config.worktree` are requested
    /// unconditionally, present or absent, exactly like `.mcp.json`/`hephaestus.toml`.
    #[test]
    fn auto_policy_carves_out_commondir_and_config_worktree() {
        let dir = TempDir::new("auto-commondir-carve-out");
        std::fs::create_dir_all(dir.path().join(".git/hooks")).unwrap();
        std::fs::write(dir.path().join(".git/config"), "[core]\n").unwrap();
        assert!(!dir.path().join(".git/commondir").exists());
        assert!(!dir.path().join(".git/config.worktree").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();

        let canonical_git = std::fs::canonicalize(dir.path().join(".git")).unwrap();
        let expected_commondir = canonical_git.join("commondir");
        let expected_config_worktree = canonical_git.join("config.worktree");
        let carve_outs = policy.read_only_paths();
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == expected_commondir.as_path()
                    && c.kind() == ReadOnlyKind::Literal),
            "missing commondir carve-out: {carve_outs:?}"
        );
        assert!(
            carve_outs
                .iter()
                .any(|c| c.as_path() == expected_config_worktree.as_path()
                    && c.kind() == ReadOnlyKind::Literal),
            "missing config.worktree carve-out: {carve_outs:?}"
        );
    }

    /// Review finding 6, enforcement half (macOS). A sandboxed command cannot write
    /// `.git/commondir` or `.git/config.worktree` (the finding's own reproduction: bash wrote
    /// `commondir`, and a planted `commondir` made a hook run on the next host-side `git
    /// commit`), and an ordinary `git commit` still works with both carve-outs in place — git
    /// never touches either file during a plain commit. Seatbelt denies creating either absent
    /// file outright, unlike bwrap — see the Linux tests below for that split.
    #[cfg(target_os = "macos")]
    #[test]
    fn auto_exec_cannot_write_commondir_or_config_worktree_and_commit_still_works() {
        let dir = TempDir::new("auto-commondir-write-denied");
        init_git_repo(dir.path());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);

        let commondir_out = exec
            .run(req("echo evil > .git/commondir", dir.path()))
            .unwrap();
        assert!(!matches!(
            commondir_out.status,
            ExecStatus::Exited { code: 0 }
        ));
        assert!(!dir.path().join(".git/commondir").exists());

        let worktree_out = exec
            .run(req("echo evil > .git/config.worktree", dir.path()))
            .unwrap();
        assert!(!matches!(
            worktree_out.status,
            ExecStatus::Exited { code: 0 }
        ));
        assert!(!dir.path().join(".git/config.worktree").exists());

        std::fs::write(dir.path().join("committed.txt"), "content\n").unwrap();
        let commit_out = exec
            .run(req("git add -A && git commit -m x", dir.path()))
            .unwrap();
        assert_eq!(
            commit_out.status,
            ExecStatus::Exited { code: 0 },
            "stdout: {}\nstderr: {}",
            commit_out.stdout,
            commit_out.stderr
        );
    }

    /// The named Linux gap for review finding 6, same shape as
    /// `auto_exec_can_create_absent_hephaestus_toml_on_linux`: bwrap skips an absent `Literal`
    /// carve-out entirely rather than covering it — covering it would mean creating a placeholder
    /// file on the host, and an empty/placeholder `commondir` breaks git the moment the file
    /// exists at all (confirmed by hand: giving the MAIN repo's `.git/commondir` any content
    /// other than a path that resolves to a real common directory makes every git invocation
    /// fail with "not a git repository"). So on Linux, `echo evil > .git/commondir` against a
    /// repo where `commondir` was never created SUCCEEDS — denied on Seatbelt
    /// (`auto_exec_cannot_write_commondir_or_config_worktree_and_commit_still_works`), allowed
    /// here. This is accepted, not fixed: the harness's own git capture pins `GIT_COMMON_DIR`
    /// directly rather than resolving it from this file, so the capture path is unaffected by
    /// the gap; the residual is a hook that can plant a `commondir` for the user's OWN next
    /// host-side `git commit`, run outside the sandbox entirely. This test DOCUMENTS the gap; it
    /// does not claim it is closed.
    #[cfg(target_os = "linux")]
    #[test]
    fn auto_exec_can_create_absent_commondir_on_linux() {
        let dir = TempDir::new("auto-commondir-linux-gap");
        init_git_repo(dir.path());
        assert!(!dir.path().join(".git/commondir").exists());

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);
        let out = exec
            .run(req("echo evil > .git/commondir", dir.path()))
            .unwrap();

        assert_eq!(out.status, ExecStatus::Exited { code: 0 }, "{}", out.stderr);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/commondir")).unwrap(),
            "evil\n"
        );
    }

    /// The present-file half of review finding 6 on Linux: bwrap ro-binds a `Literal` carve-out
    /// that already exists, so once `.git/commondir` and `.git/config.worktree` are there
    /// neither can be overwritten — unlike the absent `commondir` case above. `config.worktree`
    /// gets an empty pre-existing file (confirmed by hand to be inert to a plain commit).
    /// `commondir` gets `"."` rather than an empty file: confirmed by hand that an empty or
    /// otherwise unresolvable `commondir` breaks every git invocation in the MAIN repo (see the
    /// gap test above), while `"."` is a genuinely valid value — it says "the common directory is
    /// this same `.git`", which is already true for a non-worktree repo — so it changes nothing
    /// about the repo's layout and a plain commit proceeds exactly as it would with no
    /// `commondir` file at all.
    #[cfg(target_os = "linux")]
    #[test]
    fn auto_exec_cannot_modify_present_commondir_or_config_worktree_and_commit_still_works_on_linux()
     {
        let dir = TempDir::new("auto-present-commondir-config-worktree-linux");
        init_git_repo(dir.path());
        std::fs::write(dir.path().join(".git/commondir"), ".").unwrap();
        std::fs::write(dir.path().join(".git/config.worktree"), "").unwrap();

        let policy = session_sandbox_policy(dir.path(), PermissionMode::Auto).unwrap();
        let exec = SandboxedExec::with_policy(policy);

        let commondir_out = exec
            .run(req("echo evil > .git/commondir", dir.path()))
            .unwrap();
        assert!(!matches!(
            commondir_out.status,
            ExecStatus::Exited { code: 0 }
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/commondir")).unwrap(),
            "."
        );

        let worktree_out = exec
            .run(req("echo evil > .git/config.worktree", dir.path()))
            .unwrap();
        assert!(!matches!(
            worktree_out.status,
            ExecStatus::Exited { code: 0 }
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/config.worktree")).unwrap(),
            ""
        );

        std::fs::write(dir.path().join("committed.txt"), "content\n").unwrap();
        let commit_out = exec
            .run(req("git add -A && git commit -m x", dir.path()))
            .unwrap();
        assert_eq!(
            commit_out.status,
            ExecStatus::Exited { code: 0 },
            "stdout: {}\nstderr: {}",
            commit_out.stdout,
            commit_out.stderr
        );
    }
}
