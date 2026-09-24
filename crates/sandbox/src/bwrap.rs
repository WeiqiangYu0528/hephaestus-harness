//! `bwrap_argv` — turning a [`SandboxPolicy`] into the exact argv that confines a command under
//! `bubblewrap`.
//!
//! Pure string generation, gated on nothing (parent Global Constraint 14; this item's Global
//! Constraint 17 — this module carries no `cfg(target_os = …)` of its own). The platform branch
//! that decides *whether* to call this function belongs to `confine` in `lib.rs` (Task 3), not
//! here. The mirror of `seatbelt.rs`, one module over (sandbox-linux.md §3).

use crate::policy::{Network, Presence, ReadOnlyKind, SandboxPolicy};

/// The bubblewrap interpreter, pinned absolutely and never resolved through `PATH`.
///
/// Pinned for the reason codex pins its own (`reports/codex.md:47`) and the parent spec pins
/// `/usr/bin/sandbox-exec` (§4.4): a `PATH` entry the agent can itself write turns the sandbox
/// into a call to whatever it put there. `/usr/bin/bwrap` is the path the `bubblewrap` package
/// installs on Debian, Ubuntu, Fedora and Alpine alike.
///
/// This crate does **not** check that it exists (Global Constraint 4). A missing interpreter
/// means the command never runs — fail-closed, the same bet the macOS arm already makes
/// (spec §4). Note the failure is *not* an `execve` ENOENT reaching `core`: `SandboxedExec::run`
/// shell-quotes this argv into one string for an outer `bash -c`, so an absent interpreter is
/// reported by that shell as `No such file or directory`, exit 127, matching no backend's runner
/// signature (spec §4.1, §8.2). Fail-closed is unaffected; the classification is the part that is
/// wrong, and it is recorded there rather than papered over here.
pub const BWRAP: &str = "/usr/bin/bwrap";

/// The full argv to spawn:
/// `bwrap --unshare-user [--unshare-net] --ro-bind / / --dev /dev [--tmpfs /run --new-session]
/// [--bind R R]… -- <command…>`.
///
/// Every flag not emitted here was considered and rejected — `--proc`, `--die-with-parent`,
/// `--unshare-pid|ipc|uts|cgroup`, `--uid`/`--gid` and **`--unshare-user-try`** most of all —
/// each with a reason recorded in spec §3.5/§3.1. This function does not grow a flag to fix a
/// downstream problem; that is amending the spec, not implementing it.
///
/// **`--unshare-net`, `--tmpfs /run` and `--new-session` are the one exception, and they are
/// gated on `policy.network == Network::Denied`** (auto-mode-plan.md Task 1,
/// docs/design/auto-mode.md §5.3, §5.4, Q3): `--unshare-net` immediately after
/// `--unshare-user` — a private network namespace whose only interface is its own loopback;
/// `--tmpfs /run --new-session` immediately after `--dev /dev` and before the writable `--bind`
/// roots, so a writable root under `/run` (none in practice) would still win. `--tmpfs /run`
/// hides `/run/user/*` daemon sockets (docker, the systemd user bus) while `/var/run → /run`
/// still resolves for ordinary tools, measured [bwrap 0.8.0]. `--new-session` (a fresh session
/// keyring / detached controlling terminal) defeats `TIOCSTI` injection on Linux, the analogue
/// of the macOS `/dev/tty` ioctl deny [predicted]. `Network::Uncontrolled` emits none of the
/// three — the argv is byte-identical to before this task.
///
/// **`--dev /dev` is the one exception, and it is measured, not speculative** (Task 5, a
/// container run: bubblewrap 0.8.0, kernel 6.12.76-linuxkit). The recursive `--ro-bind / /`
/// above carries the host's `/dev` along for the ride, and inside the user namespace that mount
/// comes back `ro,nosuid,nodev` — `nodev` refuses every device-node open underneath it, for root
/// and an unprivileged user alike, so `2>/dev/null` (and anything else that opens a device node)
/// breaks under every writable-root policy including the empty one. `--dev /dev` layers a fresh,
/// minimal devtmpfs over just that path — measured to contain exactly `core fd full null ptmx
/// pts random shm stderr stdin stdout tty urandom zero` — restoring `/dev/null`, `/dev/full` and
/// friends as writable/openable while every other path stays exactly as governed by the
/// `--ro-bind` / `--bind` pairs around it. Emitted unconditionally, immediately after the
/// `--ro-bind / /` pair and before the writable `--bind` roots, so no policy or root count
/// changes whether it appears.
///
/// `--` is emitted always, for the parent §4.4 reason, and bwrap recognizes it as the
/// end-of-options terminator in the option position. A writable root whose path begins `--` is
/// nonetheless safe, because bwrap consumes `--bind`'s two operands **positionally** without
/// re-examining them for a leading `-` (spec §3.4) — the guard is bwrap's grammar, not a check
/// this function performs. An empty `command` produces the argv with nothing after `--`; bwrap
/// then fails with no command to run — fail-closed, no new error type.
///
/// No escaping function, by construction: a root is simply its own argv element, with no parser
/// inside bwrap between this function's output and `execve` (spec §3.4) — stronger than the
/// macOS guarantee, which keeps paths out of profile *text* via `-D` indirection instead.
///
/// `pub(crate)`, not `pub` — Global Constraint 7a, for both of `seatbelt_argv`'s reasons: it is
/// a spawnable argv with no `Enforcement` beside it, and being ungated it would hand a macOS
/// caller a `/usr/bin/bwrap …` argv for a binary that is not there. `confine` is the only
/// sanctioned caller.
///
/// **Read-only carve-outs, after every `--bind R R` (auto-mode-plan.md Task 2, auto-mode.md
/// §7):** in this order, load-bearing, measured —
/// 1. one writable **self-bind** `--bind P P` per [`ReadOnlyKind::Literal`] whose recorded
///    [`Presence`] is `Directory` (`.git`). This makes `P` a mountpoint: `mv`/`rm` of it fail
///    `EBUSY`, while its contents stay writable underneath (so `git commit` still works).
/// 2. then one `--ro-bind P P` per [`ReadOnlyKind::Subpath`] and per `Literal` whose `Presence`
///    is `File`.
///
/// A self-bind emitted *after* the ro-binds masks them — hook/config writes then succeed — so
/// the two passes below are not reorderable (measured, spec §7). A `Literal` whose `Presence`
/// is `Absent` is **skipped**: bwrap can only protect a path by mounting over it, and every way
/// to mount over an absent path creates a host file/dir that outlives the command (spec §7.1) —
/// the caveat this leaves is named there, not hidden here.
///
/// **A `Literal` whose `Presence` is `Symlink` is skipped too — never self-bound, never
/// ro-bound, by name (re-review item A, fixing a regression the earlier "protect the link's own
/// name" fix introduced).** Binding a symlink's own path is what broke: for an ABSOLUTE symlink,
/// bwrap tries to create the bind's mount point by resolving the destination and fails to start
/// AT ALL (`Can't create file at …/hephaestus.toml: No such file or directory`, exit 1) — every
/// Auto bash call in a cwd whose `hephaestus.toml`/`.mcp.json`/`.git` happened to be an absolute
/// symlink was broken by this, not merely under-protected. For a RELATIVE symlink bwrap does
/// start, and a direct write through the link is denied — but only because a SEPARATE entry for
/// the symlink's resolved TARGET (added by `SandboxPolicy::with_read_only`, when that target is
/// inside a writable root) gets its own ro-bind pass 2 emits below; a bind mount aimed at the
/// link's own path lands on whatever the link resolves to, never on the link's directory entry
/// itself, so it was never actually protecting the NAME the way the doc comment above claims for
/// an ordinary literal. **The gap this leaves, recorded exactly like the absent-literal gap
/// above**: `rm link && echo evil > link` still replaces a protected symlink literal on bwrap,
/// because nothing bwrap can bind stops `rm` from unlinking the directory entry and a fresh
/// `echo >` from creating an ordinary, unprotected file at the same name — Seatbelt has no
/// equivalent gap here (`seatbelt.rs` denies by the literal's TEXT, never by mounting, so it
/// never needed this carve-out and is unaffected by this fix). `enforcement.rs`'s Linux-only
/// `literal_carve_out_on_symlink_name_replacement_is_not_enforced_on_linux` is the reproduction.
pub(crate) fn bwrap_argv(command: &[String], policy: &SandboxPolicy) -> Vec<String> {
    let denied = policy.network == Network::Denied;
    let read_only = policy.read_only_paths();
    let mut argv = Vec::with_capacity(
        4 + 1
            + 2
            + if denied { 4 } else { 0 }
            + policy.writable_roots().len() * 2
            + read_only.len() * 2
            + 1
            + command.len(),
    );
    argv.push(BWRAP.to_string());
    argv.push("--unshare-user".to_string());
    if denied {
        argv.push("--unshare-net".to_string());
    }
    argv.push("--ro-bind".to_string());
    argv.push("/".to_string());
    argv.push("/".to_string());
    argv.push("--dev".to_string());
    argv.push("/dev".to_string());
    if denied {
        argv.push("--tmpfs".to_string());
        argv.push("/run".to_string());
        argv.push("--new-session".to_string());
    }
    for root in policy.writable_roots() {
        argv.push("--bind".to_string());
        argv.push(root.as_path().display().to_string());
        argv.push(root.as_path().display().to_string());
    }
    // Pass 1: directory-literal self-binds.
    for carve_out in read_only {
        if carve_out.kind() == ReadOnlyKind::Literal && carve_out.presence() == Presence::Directory
        {
            let path = carve_out.as_path().display().to_string();
            argv.push("--bind".to_string());
            argv.push(path.clone());
            argv.push(path);
        }
    }
    // Pass 2: ro-binds — every Subpath, and a file Literal. An absent OR a symlink Literal is
    // skipped (re-review item A: never bind a symlink literal's own name — see this function's
    // doc comment). A symlink's separately-recorded resolved TARGET, when one exists, is its
    // own `ReadOnlyPath` entry with `Presence::File`/`Directory` and is ro-bound here like any
    // other literal — this loop does not know or need to know that entry came from a symlink.
    for carve_out in read_only {
        let ro_bind = match carve_out.kind() {
            ReadOnlyKind::Subpath => true,
            ReadOnlyKind::Literal => carve_out.presence() == Presence::File,
        };
        if ro_bind {
            let path = carve_out.as_path().display().to_string();
            argv.push("--ro-bind".to_string());
            argv.push(path.clone());
            argv.push(path);
        }
    }
    argv.push("--".to_string());
    argv.extend(command.iter().cloned());
    argv
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::path::Path;

    /// Test 1. Full-text `assert_eq!` against a literal `Vec<String>` — not reconstructed from
    /// the function's own pieces.
    #[test]
    fn argv_matches_expected_text() {
        let tmp = TempDir::new("one-root");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let canonical = std::fs::canonicalize(tmp.path()).unwrap();
        let command = vec!["/bin/echo".to_string(), "-n".to_string(), "hi".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert_eq!(
            argv,
            vec![
                BWRAP.to_string(),
                "--unshare-user".to_string(),
                "--ro-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
                "--dev".to_string(),
                "/dev".to_string(),
                "--bind".to_string(),
                canonical.display().to_string(),
                canonical.display().to_string(),
                "--".to_string(),
                "/bin/echo".to_string(),
                "-n".to_string(),
                "hi".to_string(),
            ]
        );
    }

    /// Task 1 test. Full-text `assert_eq!` for `Network::Denied` — pins the whole order:
    /// `bwrap --unshare-user --unshare-net --ro-bind / / --dev /dev --tmpfs /run --new-session
    /// [--bind R R]… -- cmd`.
    #[test]
    fn argv_with_network_denied_matches_expected_text() {
        let tmp = TempDir::new("network-denied");
        let policy = SandboxPolicy::new([tmp.path().to_path_buf()])
            .unwrap()
            .with_network(Network::Denied);
        let canonical = std::fs::canonicalize(tmp.path()).unwrap();
        let command = vec!["/bin/echo".to_string(), "hi".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert_eq!(
            argv,
            vec![
                BWRAP.to_string(),
                "--unshare-user".to_string(),
                "--unshare-net".to_string(),
                "--ro-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
                "--dev".to_string(),
                "/dev".to_string(),
                "--tmpfs".to_string(),
                "/run".to_string(),
                "--new-session".to_string(),
                "--bind".to_string(),
                canonical.display().to_string(),
                canonical.display().to_string(),
                "--".to_string(),
                "/bin/echo".to_string(),
                "hi".to_string(),
            ]
        );
    }

    /// Task 1 test. `Network::Uncontrolled` output is byte-identical to a policy that never
    /// calls `with_network` at all — the regression guard for the `Denied` branch above.
    #[test]
    fn argv_uncontrolled_is_unchanged() {
        let tmp = TempDir::new("network-uncontrolled");
        let plain = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();
        let explicit = SandboxPolicy::new([tmp.path().to_path_buf()])
            .unwrap()
            .with_network(Network::Uncontrolled);
        let command = vec!["/bin/echo".to_string()];

        assert_eq!(
            bwrap_argv(&command, &plain),
            bwrap_argv(&command, &explicit)
        );
        let argv = bwrap_argv(&command, &plain);
        assert!(!argv.contains(&"--unshare-net".to_string()));
        assert!(!argv.contains(&"--tmpfs".to_string()));
        assert!(!argv.contains(&"--new-session".to_string()));
    }

    /// Test 2. The two `--bind` pairs appear in `writable_roots()` order, after `--ro-bind`,
    /// before `--`.
    #[test]
    fn two_roots_are_bound_in_policy_order() {
        let tmp = TempDir::new("two-roots");
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let policy = SandboxPolicy::new([a, b]).unwrap();
        let command = vec!["/bin/true".to_string()];

        let argv = bwrap_argv(&command, &policy);

        let ro_bind_index = argv.iter().position(|a| a == "--ro-bind").unwrap();
        let separator_index = argv.iter().position(|a| a == "--").unwrap();

        let expected: Vec<String> = policy
            .writable_roots()
            .iter()
            .map(|r| r.as_path().display().to_string())
            .collect();

        let mut seen_roots = Vec::new();
        let mut i = ro_bind_index + 5; // past "--ro-bind", "/", "/", "--dev", "/dev"
        while i < separator_index {
            assert_eq!(argv[i], "--bind");
            seen_roots.push(argv[i + 1].clone());
            assert_eq!(argv[i + 1], argv[i + 2]);
            i += 3;
        }

        assert_eq!(seen_roots, expected);
    }

    /// Test 3. `SandboxPolicy::read_only()` yields exactly
    /// `[BWRAP, --unshare-user, --ro-bind, /, /, --, …command]` — the zero-root posture is real.
    #[test]
    fn read_only_emits_no_bind() {
        let policy = SandboxPolicy::read_only();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert_eq!(
            argv,
            vec![
                BWRAP.to_string(),
                "--unshare-user".to_string(),
                "--ro-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
                "--dev".to_string(),
                "/dev".to_string(),
                "--".to_string(),
                "/bin/echo".to_string(),
            ]
        );
    }

    /// Test 4. The §3.4 property, the Linux twin of the parent §4.3 hostile-spelling test:
    /// roots spelled `we"ird (dir)`, `a=b`, and one containing a newline each appear
    /// byte-identical as a single argv element, twice. There is no escaping function in this
    /// module and this test is what says so.
    #[test]
    fn root_is_its_own_argv_element_verbatim() {
        let tmp = TempDir::new("hostile-parent");
        let hostile = tmp.path().join("we\"ird (dir)");
        let equals = tmp.path().join("a=b");
        let newline = tmp.path().join("with\nnewline");
        std::fs::create_dir(&hostile).unwrap();
        std::fs::create_dir(&equals).unwrap();
        std::fs::create_dir(&newline).unwrap();

        for root in [hostile, equals, newline] {
            let canonical = std::fs::canonicalize(&root).unwrap();
            let policy = SandboxPolicy::new([root]).unwrap();
            let command = vec!["/bin/true".to_string()];

            let argv = bwrap_argv(&command, &policy);

            let bind_index = argv.iter().position(|a| a == "--bind").unwrap();
            let expected = canonical.display().to_string();
            assert_eq!(argv[bind_index + 1], expected);
            assert_eq!(argv[bind_index + 2], expected);
        }
    }

    /// Test 5. Every element of `command`, including one with a space and one with a single
    /// quote, appears verbatim after `--`, in order.
    #[test]
    fn command_elements_pass_through_unaltered() {
        let policy = SandboxPolicy::read_only();
        let command = vec![
            "/bin/echo".to_string(),
            "has space".to_string(),
            "it's got a quote".to_string(),
        ];

        let argv = bwrap_argv(&command, &policy);

        let separator_index = argv.iter().position(|a| a == "--").unwrap();
        assert_eq!(&argv[separator_index + 1..], &command[..]);
    }

    /// Test 6. Collect every argv element beginning `--` and assert the set is exactly
    /// `{--unshare-user, --ro-bind, --bind, --}`. The executable form of spec §3.5; fails the
    /// day someone adds `--die-with-parent` without amending the spec.
    #[test]
    fn no_flag_beyond_the_sanctioned_set() {
        let tmp = TempDir::new("flag-set");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let policy = SandboxPolicy::new([root]).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        let flags: std::collections::BTreeSet<&str> = argv
            .iter()
            .filter(|a| a.starts_with("--"))
            .map(|a| a.as_str())
            .collect();

        let expected: std::collections::BTreeSet<&str> =
            ["--unshare-user", "--ro-bind", "--dev", "--bind", "--"]
                .into_iter()
                .collect();

        assert_eq!(flags, expected);
    }

    /// Test 7. `argv[0] == BWRAP` and `BWRAP.starts_with('/')`.
    #[test]
    fn interpreter_is_absolute_and_first() {
        let policy = SandboxPolicy::read_only();
        let command = vec!["/bin/true".to_string()];
        let argv = bwrap_argv(&command, &policy);

        assert_eq!(argv[0], BWRAP);
        assert!(Path::new(BWRAP).is_absolute());
    }

    /// Task 2 test. Full-text `assert_eq!` pinning the whole order: the writable root, then the
    /// directory-literal self-bind, then the ro-binds (subpath, then file literal) — in that
    /// order because the input carve-outs sort to `[.git, .git/config, .git/hooks]`.
    #[test]
    fn argv_with_carve_out_matches_expected_text() {
        let tmp = TempDir::new("carve-out-argv");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let git_dir = root.join(".git");
        std::fs::create_dir(&git_dir).unwrap();
        let hooks = git_dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        let config = git_dir.join("config");
        std::fs::write(&config, "").unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([
                (hooks.clone(), ReadOnlyKind::Subpath),
                (config.clone(), ReadOnlyKind::Literal),
                (git_dir.clone(), ReadOnlyKind::Literal),
            ])
            .unwrap();
        let canonical_root = std::fs::canonicalize(&root).unwrap();
        let canonical_git = std::fs::canonicalize(&git_dir).unwrap();
        let canonical_config = std::fs::canonicalize(&config).unwrap();
        let canonical_hooks = std::fs::canonicalize(&hooks).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert_eq!(
            argv,
            vec![
                BWRAP.to_string(),
                "--unshare-user".to_string(),
                "--ro-bind".to_string(),
                "/".to_string(),
                "/".to_string(),
                "--dev".to_string(),
                "/dev".to_string(),
                "--bind".to_string(),
                canonical_root.display().to_string(),
                canonical_root.display().to_string(),
                "--bind".to_string(),
                canonical_git.display().to_string(),
                canonical_git.display().to_string(),
                "--ro-bind".to_string(),
                canonical_config.display().to_string(),
                canonical_config.display().to_string(),
                "--ro-bind".to_string(),
                canonical_hooks.display().to_string(),
                canonical_hooks.display().to_string(),
                "--".to_string(),
                "/bin/echo".to_string(),
            ]
        );
    }

    /// Task 2 test. An absent `Literal` carve-out leaves no trace in the argv at all — no
    /// self-bind, no ro-bind — because bwrap cannot cover an absent path without creating a
    /// host file (spec §7.1). The macOS twin, `profile_emits_absent_literal` (`seatbelt.rs`),
    /// asserts the opposite.
    #[test]
    fn argv_skips_absent_literal() {
        let tmp = TempDir::new("absent-literal-argv");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let absent = root.join("hephaestus.toml");

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(absent, ReadOnlyKind::Literal)])
            .unwrap();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert!(
            !argv.iter().any(|a| a.contains("hephaestus.toml")),
            "an absent literal must leave no trace in the argv: {argv:?}"
        );
        let ro_bind_count = argv.iter().filter(|a| *a == "--ro-bind").count();
        assert_eq!(
            ro_bind_count, 1,
            "only the base `--ro-bind / /` should remain: {argv:?}"
        );
        let bind_count = argv.iter().filter(|a| *a == "--bind").count();
        assert_eq!(
            bind_count, 1,
            "only the root bind should remain, no self-bind: {argv:?}"
        );
    }

    /// Task 2 test. A `Literal` carve-out that is a **file** (`.git/config`) gets `--ro-bind`,
    /// never a self-bind — the writable self-bind is reserved for a directory literal (`.git`
    /// itself), because only a directory needs to stay a mountpoint to resist rename/remove
    /// while its contents stay writable.
    #[test]
    fn argv_file_literal_is_ro_bind() {
        let tmp = TempDir::new("file-literal-argv");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("hephaestus.toml");
        std::fs::write(&file, "").unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(file.clone(), ReadOnlyKind::Literal)])
            .unwrap();
        let canonical_file = std::fs::canonicalize(&file).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        let ro_bind_index = argv
            .iter()
            .rposition(|a| a == "--ro-bind")
            .expect("a ro-bind for the file literal");
        assert_eq!(
            argv[ro_bind_index + 1],
            canonical_file.display().to_string()
        );
        assert_eq!(
            argv[ro_bind_index + 2],
            canonical_file.display().to_string()
        );
        let bind_count = argv.iter().filter(|a| *a == "--bind").count();
        assert_eq!(
            bind_count, 1,
            "only the root bind, no self-bind for a file literal: {argv:?}"
        );
    }

    /// Re-review item A. A `Literal` carve-out whose own path is a symlink is never bound BY
    /// NAME on bwrap — neither self-bound (pass 1) nor ro-bound (pass 2) — while its separately
    /// recorded, resolved TARGET (a plain file, inside the writable root) still gets its own
    /// `--ro-bind`. Binding the link's own name is what made bwrap refuse to start at all for an
    /// absolute symlink (`bwrap.rs`'s own doc comment, `Presence::Symlink`'s doc in `policy.rs`)
    /// — this test pins the argv-shape half of that fix; `enforcement.rs`'s
    /// `literal_carve_out_on_symlink_survives_replacement` and its Linux-only sibling pin the
    /// real-sandbox half.
    #[test]
    fn argv_never_binds_a_symlink_literal_by_name() {
        let tmp = TempDir::new("symlink-literal-argv");
        let root = tmp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let target = root.join("real.toml");
        std::fs::write(&target, "").unwrap();
        let link = root.join("hephaestus.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let policy = SandboxPolicy::new([root.clone()])
            .unwrap()
            .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
            .unwrap();
        // The link's own recorded path: every ancestor canonicalized, the final component
        // (`hephaestus.toml`) preserved verbatim and NOT resolved — exactly what
        // `canonicalize_literal` (`policy.rs`) returns as `own_path`.
        let own_link_path = std::fs::canonicalize(&root)
            .unwrap()
            .join("hephaestus.toml")
            .display()
            .to_string();
        let canonical_target = std::fs::canonicalize(&target).unwrap();
        let command = vec!["/bin/echo".to_string()];

        let argv = bwrap_argv(&command, &policy);

        assert!(
            !argv.contains(&own_link_path),
            "the symlink literal's own name must never appear as a bind operand: {argv:?}"
        );
        let bind_count = argv.iter().filter(|a| *a == &"--bind".to_string()).count();
        assert_eq!(
            bind_count, 1,
            "only the root bind — no self-bind for the symlink literal's own name: {argv:?}"
        );
        let ro_bind_index = argv
            .iter()
            .rposition(|a| a == "--ro-bind")
            .expect("a ro-bind for the symlink's resolved target");
        assert_eq!(
            argv[ro_bind_index + 1],
            canonical_target.display().to_string(),
            "the resolved target, not the link's own name, must be the thing bwrap protects: \
             {argv:?}"
        );
    }
}
