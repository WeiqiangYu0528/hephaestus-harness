//! `bwrap_argv` — turning a [`SandboxPolicy`] into the exact argv that confines a command under
//! `bubblewrap`.
//!
//! Pure string generation, gated on nothing (parent Global Constraint 14; this item's Global
//! Constraint 17 — this module carries no `cfg(target_os = …)` of its own). The platform branch
//! that decides *whether* to call this function belongs to `confine` in `lib.rs` (Task 3), not
//! here. The mirror of `seatbelt.rs`, one module over (sandbox-linux.md §3).

use crate::policy::{Network, SandboxPolicy};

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
pub(crate) fn bwrap_argv(command: &[String], policy: &SandboxPolicy) -> Vec<String> {
    let denied = policy.network == Network::Denied;
    let mut argv = Vec::with_capacity(
        4 + 1
            + 2
            + if denied { 4 } else { 0 }
            + policy.writable_roots().len() * 2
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
}
