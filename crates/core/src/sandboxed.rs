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
use std::path::Path;
use std::sync::Mutex;

use hephaestus_sandbox::{
    Backend, ConfinedCommand, Enforcement, PolicyError, SandboxPolicy, confine,
};
use hephaestus_tools::ExecOperations;
use hephaestus_tools::ops::{ExecOutcome, ExecRequest, ExecStatus, local::LocalExecOperations};

/// The shell `LocalExecOperations::new()` hard-codes (`ops/local.rs`). Duplicated here,
/// deliberately, rather than read back from `inner` (which exposes no accessor for it):
/// `SandboxedExec::new` always constructs `inner` via `LocalExecOperations::new()`, never
/// `::with_shell`, so this literal can never drift from what `inner` actually runs.
const SHELL: &str = "/bin/bash";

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
    pub fn new(cwd: &Path) -> Result<Self, PolicyError> {
        let policy = SandboxPolicy::new(crate::containment::session_writable_roots(cwd))?;
        let inner = LocalExecOperations::new().expect(
            "/bin/bash must exist: a missing shell breaks every tool call in the session \
             (tools spec §8.4), not just this one, so it is a fatal startup precondition here \
             rather than a policy decision this function's Result<_, PolicyError> can carry",
        );
        Ok(Self {
            inner,
            policy,
            last_enforcement: Mutex::new(None),
        })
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
}
