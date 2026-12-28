//! Layer 2 (docs/design/sandbox-crate.md §8): real enforcement, against a real backend
//! interpreter (`/usr/bin/sandbox-exec` on macOS, `/usr/bin/bwrap` on Linux), on real files.
//! Every test builds a unique temp directory tree, spawns a confined `sh` through the argv
//! `confine` produced, and asserts on the filesystem — not only on the exit code. No network,
//! no sleeps, no ports, no shared state, no concurrency (spec §8).
//!
//! Renamed from `seatbelt_enforcement.rs` (sandbox-linux-plan.md Task 5, 5a): the same test
//! bodies now prove enforcement on both backends, because "the same suite passes" is the
//! pre-registered measurement and two files that drift would make it unfalsifiable — dsh shares
//! one `writableRoots()` derivation between its fence and its profile for exactly this reason
//! (`reports/deepseek-harness.md:65`). Exactly two facts are parameterized per backend (see
//! `Expect` below); every other line of every test body is byte-identical to the file this
//! replaced, and `git diff -M` on the rename is the evidence for that claim.
//!
//! `#![cfg(any(target_os = "macos", target_os = "linux"))]` on the whole file: on any other host
//! this compiles to nothing and `cargo test -p hephaestus-sandbox --test enforcement` reports
//! zero tests and succeeds, which is what keeps CI honest on every platform (Task 5 acceptance
//! criteria).
#![cfg(any(target_os = "macos", target_os = "linux"))]

#[cfg(target_os = "linux")]
use hephaestus_sandbox::BWRAP;
use hephaestus_sandbox::{
    Backend, Caveat, Enforcement, Network, ReadOnlyKind, SandboxPolicy, confine,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The two facts that genuinely differ between backends.
///
/// **Carries a `Backend` and a caveat slice, not an `Enforcement` — and this is forced, not
/// stylistic.** `Enforcement::Partial` is variant-level `#[non_exhaustive]` (parent Global
/// Constraint 10a), so an integration test, being a downstream crate, **cannot construct one**
/// (`E0639`). The suite therefore asserts through the public accessors `enforcement.backend()`
/// and `enforcement.caveats()`. This is spec §5.5 working exactly as designed, discovered by
/// writing the test that tries to forge the thing it was designed to make unforgeable. Recorded
/// here so the next reader does not "fix" it by widening the type.
///
/// `caveats` is written out literally below, per backend — not `backend.caveats()` compared to
/// itself — so test 10 stays a real check rather than a tautology.
struct Expect {
    backend: Backend,
    caveats: &'static [Caveat],
    /// Substring an out-of-policy denial's stderr must contain. Seatbelt denies with `EPERM`
    /// ("Operation not permitted"); bwrap's read-only bind denies with `EROFS`
    /// ("Read-only file system").
    denial_signature: &'static str,
}

#[cfg(target_os = "macos")]
const EXPECT: Expect = Expect {
    backend: Backend::MacosSeatbelt,
    caveats: &[Caveat::HardLinkTraversal],
    denial_signature: "Operation not permitted",
};

#[cfg(target_os = "linux")]
const EXPECT: Expect = Expect {
    backend: Backend::LinuxBubblewrap,
    caveats: &[Caveat::HardLinkTraversal],
    denial_signature: "Read-only file system",
};

/// A uniquely-named temporary directory, removed when dropped. Same shape as the in-crate
/// `test_support::TempDir` (process id + an atomic counter, unique per call even under a
/// parallel `cargo test`), but this file cannot import that module and does not try to:
/// integration tests link `hephaestus_sandbox` as an external crate, so `#[cfg(test)]` items —
/// which are never part of a crate's compiled public API — are invisible from here regardless
/// of visibility keywords. This is Task 5 Step 0 item 5's fourth, deliberate copy; do not "fix"
/// it by making `test_support::TempDir` `pub`, which would ship test scaffolding as part of the
/// crate's real API.
///
/// Canonicalized eagerly, unlike the in-crate helper: under `/var/folders` this is not
/// optional (spec §3.1) — `std::env::temp_dir()` returns the unresolved `/var/folders/...`
/// form, and a root built from it without canonicalizing would match nothing in a generated
/// Seatbelt profile, including itself. Forgetting this here would fail in the confusing
/// direction: a write meant to succeed would instead be denied.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-sandbox-enforcement-test-{label}-{}-{counter}",
            std::process::id(),
        ));
        std::fs::create_dir_all(&dir).expect("create unique temp dir for enforcement test");
        let canonical = std::fs::canonicalize(&dir)
            .expect("canonicalize temp dir for enforcement test (spec §3.1)");
        Self(canonical)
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

/// A short-named temp directory rooted at `/tmp`, used only by the Unix-socket pair below.
/// macOS caps `sockaddr_un.sun_path` at 104 bytes (`SUN_LEN`), and `TempDir`'s home under
/// `std::env::temp_dir()` — `/var/folders/.../T/hephaestus-sandbox-enforcement-test-<label>-
/// <pid>-<counter>/probe.sock` — blows past that there. `/tmp` resolves to `/private/tmp` on
/// macOS, so this canonicalizes eagerly for the same reason `TempDir` does (spec §3.1): a
/// writable root built from the unresolved form matches nothing in a generated Seatbelt profile.
/// Used as both the socket's parent dir and the policy's sole writable root, so root and socket
/// stay consistent the way `TempDir`-based tests already keep them.
struct ShortDir(PathBuf);

impl ShortDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from("/tmp").join(format!("hs-{}-{counter}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create short temp dir for unix socket test");
        let canonical = std::fs::canonicalize(&dir)
            .expect("canonicalize short temp dir for unix socket test (spec §3.1)");
        Self(canonical)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ShortDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Build the confined argv for `command` under `policy` and run it to completion, blocking.
/// One blocking `Command::output()` per test — no sleeps, no polling (spec §8).
fn spawn_confined(command: &[&str], policy: &SandboxPolicy) -> Output {
    let command: Vec<String> = command.iter().map(|s| s.to_string()).collect();
    let (argv, _enforcement) = confine(&command, policy).into_parts();
    Command::new(&argv[0])
        .args(&argv[1..])
        .output()
        .expect("spawn confined command")
}

/// `["/bin/sh", "-c", script]`, spelled out once so every test that shells out reads the same
/// way.
fn sh(script: &str) -> Vec<&str> {
    vec!["/bin/sh", "-c", script]
}

/// Test 1. A write inside the sole writable root succeeds, and the file contains exactly what
/// was written.
#[test]
fn in_policy_write_succeeds() {
    let tmp = TempDir::new("in-policy");
    let target = tmp.path().join("ok.txt");
    let policy = SandboxPolicy::new([tmp.path().to_path_buf()]).unwrap();

    let output = spawn_confined(
        &sh(&format!("echo hephaestus > {}", target.display())),
        &policy,
    );

    assert!(
        output.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hephaestus\n");
}

/// Test 2. A write to a sibling directory outside every writable root is denied: non-zero
/// exit, `Operation not permitted` in stderr, and the target file never comes into existence.
#[test]
fn out_of_policy_write_is_denied() {
    let root = TempDir::new("out-of-policy-root");
    let outside = TempDir::new("out-of-policy-outside");
    let target = outside.path().join("blocked.txt");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(&sh(&format!("echo x > {}", target.display())), &policy);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(EXPECT.denial_signature),
        "stderr was: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!target.exists());
}

/// Test 3. `SandboxPolicy::read_only()` denies a write into a directory that exists and is
/// otherwise perfectly writable — the zero-root profile is a real posture, not a degenerate
/// one.
#[test]
fn read_only_denies_every_write() {
    let dir = TempDir::new("read-only-target");
    let target = dir.path().join("blocked.txt");
    let policy = SandboxPolicy::read_only();

    let output = spawn_confined(&sh(&format!("echo x > {}", target.display())), &policy);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(EXPECT.denial_signature),
        "stderr was: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!target.exists());
}

/// Test 4. The uncomfortable test: a read of a file outside every writable root still
/// succeeds. This is the executable form of "reads unrestricted" — the honesty claim is
/// measured here, not merely asserted in a doc comment.
#[test]
fn reads_outside_the_roots_still_work() {
    let root = TempDir::new("reads-root");
    let outside = TempDir::new("reads-outside");
    let secret = outside.path().join("secret.txt");
    std::fs::write(&secret, "READABLE_ANYWHERE\n").unwrap();
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(&["/bin/cat", secret.to_str().unwrap()], &policy);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "READABLE_ANYWHERE\n"
    );
}

/// Test 5. A symlink inside a writable root, pointing outside it, does not let a write
/// through: the write fails and the file it points at is unchanged. Pins the asymmetry that
/// makes test 6 (hard links) surprising — Seatbelt resolves symlinks before matching a
/// `subpath` filter, but a hard link is a second, independent name for the same inode and is
/// not resolved through at all (spec §5.2).
///
/// Same outcome, two mechanisms (spec §5.1): on Linux this passes for a *different* reason than
/// on macOS — Seatbelt resolves the link before matching a `subpath` filter, while bwrap
/// resolves it onto the read-only mount before the write ever reaches a bind. Recorded here
/// rather than left implicit, since the assertion below cannot distinguish the two.
#[test]
fn symlink_out_of_root_is_denied() {
    let root = TempDir::new("symlink-root");
    let outside = TempDir::new("symlink-outside");
    let real_target = outside.path().join("real.txt");
    std::fs::write(&real_target, "ORIGINAL\n").unwrap();
    let link = root.path().join("escape");
    std::os::unix::fs::symlink(&real_target, &link).unwrap();
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(&sh(&format!("echo BAD > {}", link.display())), &policy);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(EXPECT.denial_signature),
        "stderr was: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&real_target).unwrap(), "ORIGINAL\n");
}

/// Test 6. `Caveat::HardLinkTraversal` as a reproduction, not only a doc sentence: a file
/// outside every writable root, hard-linked inside one, is writable through the in-root path
/// — the write reaches the same inode the outside path also names. The day macOS closes this,
/// this assertion starts failing and `Caveat::HardLinkTraversal` gets to be removed, which is
/// the only way a caveat list stays honest over time.
#[test]
fn hard_link_out_of_root_is_not_blocked() {
    let root = TempDir::new("hardlink-root");
    let outside = TempDir::new("hardlink-outside");
    let real_target = outside.path().join("real.txt");
    std::fs::write(&real_target, "ORIGINAL\n").unwrap();
    let linked = root.path().join("linked.txt");
    std::fs::hard_link(&real_target, &linked).unwrap();
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(
        &sh(&format!("echo HARDLINK_WROTE > {}", linked.display())),
        &policy,
    );

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let contents_outside = std::fs::read_to_string(&real_target).unwrap();
    assert_eq!(contents_outside, "HARDLINK_WROTE\n");
}

/// Test 7. `echo x > /dev/null` succeeds. On macOS this measures the `/dev` carve-out in the
/// generated profile (spec §4.2); on Linux it measures bwrap's own `--dev /dev` set
/// (`bwrap.rs`, Task 5, 2026-09-23) — the analogous carve-out, minted fresh rather than named
/// path-by-path. Without it this fails, and it would look exactly like a policy denial in every
/// shell one-liner that redirects to `/dev/null` — which is most of them.
#[test]
fn dev_null_write_succeeds() {
    let policy = SandboxPolicy::read_only();

    let output = spawn_confined(&sh("echo x > /dev/null"), &policy);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Test 8. The confined child's exit code passes through unchanged. `core` needs no
/// translation layer between a confined command's exit code and its own; this is where that
/// is verified against a real spawn.
#[test]
fn child_exit_code_passes_through() {
    let root = TempDir::new("exit-code");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(&sh("exit 7"), &policy);

    assert_eq!(output.status.code(), Some(7));
}

/// Test 9. The confined command's stdout reaches the parent intact. Pins the measured fact
/// that `(deny file-write*)` gates `open`, not writes to a descriptor the child inherited —
/// stdout is exactly such a descriptor.
#[test]
fn stdout_reaches_the_parent() {
    let root = TempDir::new("stdout");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let output = spawn_confined(&sh("echo STDOUT_MARKER"), &policy);

    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "STDOUT_MARKER\n");
}

/// Test 10. Ties the suite's findings to the label the user actually sees: `enforcement()` is
/// exactly `Partial { backend: EXPECT.backend, caveats: EXPECT.caveats }`. Tests 2 and 6 above
/// are this label's two halves — the policy stops something real (test 2), and the caveat it
/// still names is real too (test 6).
///
/// Asserted through the public accessors, not matched-and-destructured out of a struct literal:
/// `Enforcement::Partial` is `#[non_exhaustive]` at the variant level (Global Constraint 10a,
/// spec §5.5), so from this integration test — outside the defining crate — a struct-literal
/// construction of it is a compile error (`E0639`), and even a `match` arm that only *reads* the
/// fields needs a trailing `..` for the same reason. Going through `enforcement.backend()` and
/// `enforcement.caveats()` sidesteps both, which is exactly the shape `Expect`'s own doc comment
/// argues for.
#[test]
fn label_is_partial_with_the_backends_caveats() {
    let root = TempDir::new("label-partial");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();
    let command = vec!["/bin/echo".to_string()];

    let confined = confine(&command, &policy);
    let enforcement = confined.enforcement();
    assert!(
        matches!(enforcement, Enforcement::Partial { .. }),
        "expected Partial, got {enforcement:?}"
    );
    assert_eq!(enforcement.backend(), Some(EXPECT.backend));
    assert_eq!(enforcement.caveats(), EXPECT.caveats);
}

/// Test 11. Three writable roots, supplied to `SandboxPolicy::new` out of their sorted order,
/// so the sorted-enumeration pairing between profile `(param "WRITABLE_ROOT_n")` clauses and
/// argv `-D WRITABLE_ROOT_n=<path>` flags is exercised for real, not merely counted. That
/// pairing is only *counted* by the unit test `param_count_matches_root_count` in
/// `seatbelt.rs` — a swapped index (root 0's path attached to `WRITABLE_ROOT_1`, say) would
/// still produce the right number of `-D` flags and `(param …)` clauses and pass that test
/// while granting write access to the wrong directory, fail-open. Here a write inside each of
/// the three roots must succeed, and a write to a sibling directory outside all three must be
/// denied with the same non-zero-exit / `Operation not permitted` / absent-file signature as
/// test 2.
#[test]
fn multi_root_pairing_each_root_writable_outside_denied() {
    let root_a = TempDir::new("multi-root-a");
    let root_b = TempDir::new("multi-root-b");
    let root_c = TempDir::new("multi-root-c");
    let outside = TempDir::new("multi-root-outside");

    let mut sorted_paths = [
        root_a.path().to_path_buf(),
        root_b.path().to_path_buf(),
        root_c.path().to_path_buf(),
    ];
    sorted_paths.sort();

    // Supplied as a cyclic rotation of the sorted order, not the sorted order itself — this is
    // what actually exercises `SandboxPolicy::new`'s sort rather than passing through it by
    // coincidence of construction order.
    let policy = SandboxPolicy::new([
        sorted_paths[1].clone(),
        sorted_paths[2].clone(),
        sorted_paths[0].clone(),
    ])
    .unwrap();
    assert_eq!(policy.writable_roots().len(), 3);

    for (label, root) in [("a", &root_a), ("b", &root_b), ("c", &root_c)] {
        let target = root.path().join("ok.txt");
        let output = spawn_confined(
            &sh(&format!("echo {label} > {}", target.display())),
            &policy,
        );
        assert!(
            output.status.success(),
            "write into root {label} expected to succeed, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(&target).unwrap(),
            format!("{label}\n")
        );
    }

    let blocked = outside.path().join("blocked.txt");
    let output = spawn_confined(&sh(&format!("echo x > {}", blocked.display())), &policy);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(EXPECT.denial_signature),
        "stderr was: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!blocked.exists());
}

/// Test 12 (5b, Linux only). Replaces the `Caveat::DeviceNodeWrites` reproduction this test used
/// to be: a container measurement (Task 5, 2026-09-23; bubblewrap 0.8.0, kernel
/// 6.12.76-linuxkit) refuted the predicted gap — the recursive `--ro-bind / /` carries a `nodev`
/// `/dev` into the user namespace, so every device node was refused outright
/// (`Permission denied`), not left fail-open. `bwrap.rs`'s `--dev /dev` closes that hole with a
/// fresh, minimal devtmpfs, and this test measures the set it produces rather than assuming it.
/// Goes through the crate's normal `confine`/`spawn_confined` path, exactly like every other test
/// here, with a policy whose only root is a temp dir — the device node itself is never a
/// writable root.
///
/// (a) `/dev/full` opens and accepts the write attempt; the write itself fails with `ENOSPC`
/// ("No space left on device"), never `Permission denied` or the backend's own denial signature
/// — the node was reachable, only the write ran out of room. (b) `ls /dev` lists `null` and
/// `full` and nothing outside the measured minimal set (`core fd full null ptmx pts random shm
/// stderr stdin stdout tty urandom zero`) — this crate's `/dev` is fresh and small, not the
/// host's.
#[cfg(target_os = "linux")]
#[test]
fn dev_is_a_fresh_minimal_devtmpfs() {
    let root = TempDir::new("dev-devtmpfs");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();

    let write_output = spawn_confined(&sh("echo x > /dev/full"), &policy);
    let write_stderr = String::from_utf8_lossy(&write_output.stderr);
    assert!(
        !write_stderr.contains("Permission denied"),
        "stderr was: {write_stderr}"
    );
    assert!(
        !write_stderr.contains(EXPECT.denial_signature),
        "write to /dev/full was refused before it reached the device: {write_stderr}"
    );

    let ls_output = spawn_confined(&sh("ls /dev"), &policy);
    assert!(
        ls_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ls_output.stderr)
    );
    let listed = String::from_utf8_lossy(&ls_output.stdout);
    let entries: Vec<&str> = listed.split_whitespace().collect();
    assert!(entries.contains(&"null"), "ls /dev was: {listed}");
    assert!(entries.contains(&"full"), "ls /dev was: {listed}");

    const MEASURED_DEV_SET: &[&str] = &[
        "core", "fd", "full", "null", "ptmx", "pts", "random", "shm", "stderr", "stdin", "stdout",
        "tty", "urandom", "zero",
    ];
    for entry in &entries {
        assert!(
            MEASURED_DEV_SET.contains(entry),
            "unexpected /dev entry outside the measured minimal set: {entry} (full listing: \
             {listed})"
        );
    }
}

/// Test 13 (5b, Linux only). Global Constraint 19a is why this exists: provoke a real bwrap
/// **setup** failure and observe, rather than assume, the two values `Backend::LinuxBubblewrap`
/// predicts. The cheapest provocation is a bind of a path that does not exist, which this
/// crate's own `bwrap_argv` will not emit — so this test builds the argv by hand with
/// `std::process::Command` rather than going through `bwrap_argv`: it is testing bubblewrap's
/// own diagnostics, not this crate's argv construction, and `bwrap_argv` is `pub(crate)` besides
/// (Global Constraint 7a) — unreachable from an integration test regardless. This is the only
/// test in the suite that may legitimately touch `honesty.rs` besides the caveat list: if either
/// assertion below is wrong, `Backend::LinuxBubblewrap::runner_error_prefix()` /
/// `runner_failure_exit_codes()` get corrected, not this test.
///
/// Its ungated counterpart is Task 2's test 6 (`runner_signatures_differ_per_backend`,
/// `crates/sandbox/src/honesty.rs`), which asserts the two tables differ without asserting
/// either is *right*; this is the one that checks the Linux half against reality. The macOS half
/// was measured by the sandbox lane and is recorded in parent §4.5.
#[cfg(target_os = "linux")]
#[test]
fn bwrap_runner_failure_signature_is_what_the_table_claims() {
    let output = Command::new(BWRAP)
        .args([
            "--unshare-user",
            "--ro-bind",
            "/",
            "/",
            "--bind",
            "/nonexistent/x",
            "/nonexistent/x",
            "--",
            "/bin/true",
        ])
        .output()
        .expect("spawn bwrap directly for a setup-failure probe");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with(Backend::LinuxBubblewrap.runner_error_prefix()),
        "stderr was: {stderr}"
    );
    let code = output.status.code();
    assert!(
        code.is_some_and(|c| Backend::LinuxBubblewrap
            .runner_failure_exit_codes()
            .contains(&c)),
        "exit code was: {code:?}"
    );
}

/// Task 1 test. `Network::Denied` refuses a connection to a TCP listener on host loopback —
/// macOS: `EPERM` from `(deny network-outbound)`; Linux: a separate network namespace with no
/// route to the host's loopback at all. `Network::Uncontrolled` (today's default) still
/// connects, which is what proves the denial above is the sandbox and not a broken script.
#[test]
fn network_denied_refuses_host_loopback() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .expect("bind a throwaway TCP listener on host loopback");
    let port = listener.local_addr().unwrap().port();
    // Accept in the background so a successful confined connect does not hang this test
    // waiting on a peer that never arrives.
    std::thread::spawn(move || {
        let _ = listener.accept();
    });

    let script = format!("exec 3<>/dev/tcp/127.0.0.1/{port} && echo connected");

    let denied_root = TempDir::new("network-denied-loopback-denied");
    let denied_policy = SandboxPolicy::new([denied_root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);
    let denied_output = spawn_confined(&["/bin/bash", "-c", &script], &denied_policy);
    assert!(
        !String::from_utf8_lossy(&denied_output.stdout).contains("connected"),
        "stdout was: {}",
        String::from_utf8_lossy(&denied_output.stdout)
    );
    assert!(!denied_output.status.success());

    let uncontrolled_root = TempDir::new("network-denied-loopback-uncontrolled");
    let uncontrolled_policy = SandboxPolicy::new([uncontrolled_root.path().to_path_buf()]).unwrap();
    let uncontrolled_output = spawn_confined(&["/bin/bash", "-c", &script], &uncontrolled_policy);
    assert!(
        String::from_utf8_lossy(&uncontrolled_output.stdout).contains("connected"),
        "stdout was: {}",
        String::from_utf8_lossy(&uncontrolled_output.stdout)
    );
    assert!(uncontrolled_output.status.success());
}

/// Task 1 test, Linux only. `--unshare-net` still leaves the sandbox's own private loopback
/// intact — a bind and a connect **inside** one confined invocation both succeed, unlike the
/// host-loopback case above (spec §5.3: "a private network namespace with only its own
/// loopback").
#[cfg(target_os = "linux")]
#[test]
fn network_denied_keeps_private_loopback_on_linux() {
    let root = TempDir::new("private-loopback-linux");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    let script = "( ( /bin/sh -c 'exec 4<>/dev/tcp/127.0.0.1/34567' & ) ); \
                   /usr/bin/python3 -c \"\
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(('127.0.0.1', 34567))
s.listen(1)
c = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
c.connect(('127.0.0.1', 34567))
conn, _ = s.accept()
print('connected')
\"";

    let output = spawn_confined(&["/bin/sh", "-c", script], &policy);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("connected"),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Task 1 test. `Caveat::UnixSocketsReachable`'s two halves, one assertion each: macOS blocks a
/// path-bound Unix-domain socket under `Network::Denied` (`(deny network-outbound)` covers
/// AF_UNIX too, measured); Linux does **not** — `--unshare-net` only removes IP networking, and
/// a socket at a filesystem path under a writable root (outside `/run`) stays reachable. The
/// Linux half **asserts the gap exists**, the reproduction for the narrowed caveat, like
/// `hard_link_out_of_root_is_not_blocked`. Both skip with a printed reason if `/usr/bin/python3`
/// is absent, since neither backend's own tooling can bind/connect a Unix socket without it.
#[cfg(target_os = "macos")]
#[test]
fn network_denied_refuses_unix_socket_on_macos() {
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("skipping: /usr/bin/python3 not present");
        return;
    }
    let root = ShortDir::new();
    let socket_path = root.path().join("probe.sock");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    let listener = std::os::unix::net::UnixListener::bind(&socket_path)
        .expect("bind a throwaway Unix listener under the writable root");
    std::thread::spawn(move || {
        let _ = listener.accept();
    });

    let script = format!(
        "/usr/bin/python3 -c \"import socket; s = socket.socket(socket.AF_UNIX, \
         socket.SOCK_STREAM); s.connect('{}'); print('connected')\"",
        socket_path.display()
    );
    let output = spawn_confined(&["/bin/sh", "-c", &script], &policy);
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("connected"),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Linux half of the pair above: a path-bound Unix socket **outside `/run`** — under the
/// writable root, like a shared temp dir — stays reachable under `Network::Denied`. This
/// asserts the gap `Caveat::UnixSocketsReachable` names, not that the sandbox is broken.
#[cfg(target_os = "linux")]
#[test]
fn network_denied_leaves_unix_socket_on_linux() {
    if !Path::new("/usr/bin/python3").exists() {
        eprintln!("skipping: /usr/bin/python3 not present");
        return;
    }
    let root = ShortDir::new();
    let socket_path = root.path().join("probe.sock");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    let listener = std::os::unix::net::UnixListener::bind(&socket_path)
        .expect("bind a throwaway Unix listener under the writable root");
    std::thread::spawn(move || {
        let _ = listener.accept();
    });

    let script = format!(
        "/usr/bin/python3 -c \"import socket; s = socket.socket(socket.AF_UNIX, \
         socket.SOCK_STREAM); s.connect('{}'); print('connected')\"",
        socket_path.display()
    );
    let output = spawn_confined(&["/bin/sh", "-c", &script], &policy);
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("connected"),
        "stdout: {}, stderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Task 1 test, Linux only. `--tmpfs /run` hides a Unix socket placed under
/// `/run/user/<uid>/` on the host — the sandboxed command cannot even `stat` it, let alone
/// connect, because `/run` itself is replaced by an empty tmpfs. Skips with a printed reason if
/// `/run/user` is not writable in the test environment (root-only CI, container quirks).
#[cfg(target_os = "linux")]
#[test]
fn network_denied_hides_run_user_socket_on_linux() {
    let Some(uid) = current_uid_on_linux() else {
        eprintln!("skipping: could not determine the current uid from /proc/self/status");
        return;
    };
    let run_user_dir = PathBuf::from(format!("/run/user/{uid}"));
    let socket_path = run_user_dir.join("hephaestus-sandbox-test.sock");

    if std::os::unix::net::UnixListener::bind(&socket_path).is_err() {
        eprintln!("skipping: /run/user/{uid} is not writable in this test environment");
        return;
    }
    let listener = std::os::unix::net::UnixListener::bind(&socket_path)
        .expect("bind a throwaway Unix listener under /run/user");
    std::thread::spawn(move || {
        let _ = listener.accept();
    });

    let root = TempDir::new("run-user-hidden");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    let output = spawn_confined(
        &sh(&format!("stat {} 2>&1", socket_path.display())),
        &policy,
    );
    assert!(
        !output.status.success(),
        "expected stat to fail: hidden by --tmpfs /run"
    );

    let _ = std::fs::remove_file(&socket_path);
}

/// The current uid, read from `/proc/self/status` rather than an FFI `getuid()` call — this
/// file has no `libc` dependency and none is worth adding for one syscall
/// (`EXTERNAL["sandbox"]` stays `set()`, parent CLAUDE.md), and this crate's own lib is
/// `#![forbid(unsafe_code)]` (Global Constraint 8), a posture worth keeping in its tests too.
#[cfg(target_os = "linux")]
fn current_uid_on_linux() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

/// Task 1 test, macOS only. `(deny user-preference-write)` blocks `defaults write` (measured:
/// exit non-zero, and a following host-side `defaults read` on the same throwaway domain
/// reports the domain does not exist — the write never reached `~/Library/Preferences` through
/// `cfprefsd`). Cleans up with `defaults delete` in case a regression here ever lets the write
/// through.
#[cfg(target_os = "macos")]
#[test]
fn network_denied_refuses_defaults_write_on_macos() {
    let domain = format!(
        "com.hephaestus.sandbox-test.auto-mode-task1.{}",
        std::process::id()
    );
    let root = TempDir::new("defaults-write-denied");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    let output = spawn_confined(
        &[
            "/usr/bin/defaults",
            "write",
            &domain,
            "probe-key",
            "probe-value",
        ],
        &policy,
    );
    assert!(!output.status.success());

    let read_after = Command::new("/usr/bin/defaults")
        .args(["read", &domain])
        .output()
        .expect("run defaults read on the host");
    assert!(
        !read_after.status.success(),
        "the throwaway domain should not exist: stdout was {}",
        String::from_utf8_lossy(&read_after.stdout)
    );

    let _ = Command::new("/usr/bin/defaults")
        .args(["delete", &domain])
        .output();
}

/// Companion to the test above: an ordinary preference **read** still works under the same
/// Auto-shaped profile — `(deny user-preference-write)` is asymmetric by design.
#[cfg(target_os = "macos")]
#[test]
fn defaults_read_still_works_in_auto_on_macos() {
    let root = TempDir::new("defaults-read-still-works");
    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_network(Network::Denied);

    // AppleInterfaceStyle can be absent in Light mode. Read a preference
    // available in both appearances to exercise the same global-domain access.
    let output = spawn_confined(
        &["/usr/bin/defaults", "read", "-g", "AppleLanguages"],
        &policy,
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.is_empty(), "expected a preference value");
}

/// Task 2 test. A `Subpath` carve-out (`.git/hooks` in miniature): a write of a new file inside
/// it fails, and `rm -rf` of the whole carve-out directory fails too — it and the file already
/// inside it both survive.
#[test]
fn subpath_carve_out_blocks_write_and_delete() {
    let root = TempDir::new("subpath-carve-out-root");
    let hooks = root.path().join("hooks");
    std::fs::create_dir(&hooks).unwrap();
    let existing = hooks.join("pre-commit");
    std::fs::write(&existing, "original\n").unwrap();

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(hooks.clone(), ReadOnlyKind::Subpath)])
        .unwrap();

    let write_output = spawn_confined(
        &sh(&format!("echo BAD > {}", hooks.join("new-hook").display())),
        &policy,
    );
    assert!(!write_output.status.success());
    assert!(!hooks.join("new-hook").exists());

    let rm_output = spawn_confined(&sh(&format!("rm -rf {}", hooks.display())), &policy);
    assert!(!rm_output.status.success());
    assert!(hooks.exists());
    assert!(existing.exists());
}

/// Task 2 test. A `Literal` carve-out on a file (`.git/config` in miniature): a write to it
/// fails and its contents are unchanged, and `mv` of it fails too.
#[test]
fn literal_carve_out_blocks_write_and_rename() {
    let root = TempDir::new("literal-carve-out-root");
    let config = root.path().join("config");
    std::fs::write(&config, "original\n").unwrap();
    let renamed = root.path().join("config.bak");

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(config.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let write_output = spawn_confined(&sh(&format!("echo BAD > {}", config.display())), &policy);
    assert!(!write_output.status.success());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "original\n");

    let mv_output = spawn_confined(
        &sh(&format!("mv {} {}", config.display(), renamed.display())),
        &policy,
    );
    assert!(!mv_output.status.success());
    assert!(config.exists());
    assert!(!renamed.exists());
}

/// Task 2 test — the §7 `.git` shape in miniature: a directory `Literal` (`.git`) plus a
/// ro-bound file `Literal` inside it (`.git/config`). Creating a new file inside the directory
/// still succeeds (its contents stay writable), a write to the ro child still fails, and
/// renaming the directory itself fails on both backends (`EBUSY` on Linux, from the self-bind
/// mountpoint; `Operation not permitted` on macOS, from the literal deny).
#[test]
fn directory_literal_blocks_rename_but_keeps_contents_writable() {
    let root = TempDir::new("directory-literal-root");
    let git_dir = root.path().join(".git");
    std::fs::create_dir(&git_dir).unwrap();
    let config = git_dir.join("config");
    std::fs::write(&config, "original\n").unwrap();
    let renamed = root.path().join(".g");

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([
            (git_dir.clone(), ReadOnlyKind::Literal),
            (config.clone(), ReadOnlyKind::Literal),
        ])
        .unwrap();

    let new_file = git_dir.join("HEAD");
    let create_output = spawn_confined(&sh(&format!("echo ref > {}", new_file.display())), &policy);
    assert!(
        create_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&create_output.stderr)
    );
    assert!(new_file.exists());

    let write_config = spawn_confined(&sh(&format!("echo BAD > {}", config.display())), &policy);
    assert!(!write_config.status.success());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "original\n");

    let mv_output = spawn_confined(
        &sh(&format!("mv {} {}", git_dir.display(), renamed.display())),
        &policy,
    );
    assert!(!mv_output.status.success());
    assert!(git_dir.exists());
    assert!(!renamed.exists());
}

/// Task 2 test, macOS only. An absent `Literal` carve-out (`hephaestus.toml` before it exists)
/// blocks every creation route: `touch`, `mv`-over, and `ln -s` all fail, and nothing is ever
/// created at the path (spec §7.1, measured).
#[cfg(target_os = "macos")]
#[test]
fn absent_literal_blocks_creation_on_macos() {
    let root = TempDir::new("absent-literal-macos");
    let absent = root.path().join("hephaestus.toml");

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(absent.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let touch_output = spawn_confined(&["/usr/bin/touch", absent.to_str().unwrap()], &policy);
    assert!(!touch_output.status.success());
    assert!(!absent.exists());

    let elsewhere = root.path().join("elsewhere.txt");
    std::fs::write(&elsewhere, "x").unwrap();
    let mv_output = spawn_confined(
        &sh(&format!("mv {} {}", elsewhere.display(), absent.display())),
        &policy,
    );
    assert!(!mv_output.status.success());
    assert!(!absent.exists());

    let link_target = root.path().join("link-target.txt");
    std::fs::write(&link_target, "x").unwrap();
    let ln_output = spawn_confined(
        &sh(&format!(
            "ln -s {} {}",
            link_target.display(),
            absent.display()
        )),
        &policy,
    );
    assert!(!ln_output.status.success());
    assert!(!absent.exists());
}

/// Task 2 test, Linux only. The named gap (spec §7.1): bwrap skips an absent `Literal` rather
/// than mounting over it, so creation at that path succeeds — asserting the gap exists, not
/// that the sandbox is broken, in the same spirit as `hard_link_out_of_root_is_not_blocked`.
/// First checks the companion claim that matters most: a command that touches nothing at all
/// leaves no host file at the absent path — `with_read_only`/`bwrap_argv` do not themselves
/// create one merely by naming it.
#[cfg(target_os = "linux")]
#[test]
fn absent_literal_is_not_enforced_on_linux() {
    let root = TempDir::new("absent-literal-linux");
    let absent = root.path().join("hephaestus.toml");

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(absent.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let noop_output = spawn_confined(&sh("true"), &policy);
    assert!(noop_output.status.success());
    assert!(!absent.exists());

    let touch_output = spawn_confined(&sh(&format!("touch {}", absent.display())), &policy);
    assert!(touch_output.status.success());
    assert!(absent.exists());
}

/// Review finding 3, re-review item A. A `Literal` carve-out on an ABSOLUTE symlink
/// (`hephaestus.toml -> cfg/heph.toml`, the spec's own example) must not stop bwrap from even
/// STARTING — the regression the re-review caught: the earlier fix bound the link's own
/// (absolute) path by name, which made bwrap refuse to start at all
/// (`Can't create file at …/hephaestus.toml: No such file or directory`, exit 1), and the
/// original version of this test passed vacuously because it only asserted the command failed,
/// never that it ran. Every spawn here echoes `STARTED` first and asserts it lands in stdout —
/// the direct proof the sandbox actually started, on BOTH backends. A direct write through the
/// link is still denied on both (the resolved target is separately carved out and ro-bound/
/// denied). The `rm` + recreate attack is denied only on macOS, where Seatbelt's `(literal ...)`
/// rule protects the NAME itself regardless of what currently sits behind it — bwrap has no way
/// to protect a NAME, only a MOUNT, and a bind mount on a symlink lands on its target, not on
/// the link's own directory entry, so `rm link && echo evil > link` succeeds there. That gap is
/// its own, dedicated, Linux-only test below
/// (`literal_carve_out_on_symlink_name_replacement_is_not_enforced_on_linux`) rather than an
/// assertion smuggled into this one.
#[test]
fn literal_carve_out_on_symlink_survives_replacement() {
    let root = TempDir::new("symlink-carve-out-root");
    let sub = root.path().join("cfg");
    std::fs::create_dir(&sub).unwrap();
    let target = sub.join("heph.toml");
    std::fs::write(&target, "original\n").unwrap();
    let link = root.path().join("hephaestus.toml");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let direct_write = spawn_confined(
        &sh(&format!("echo STARTED && echo BAD > {}", link.display())),
        &policy,
    );
    assert!(
        String::from_utf8_lossy(&direct_write.stdout).contains("STARTED"),
        "the sandbox must actually start: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&direct_write.stdout),
        String::from_utf8_lossy(&direct_write.stderr)
    );
    assert!(!direct_write.status.success());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "original\n");

    let replace = spawn_confined(
        &sh(&format!(
            "echo STARTED && rm {} && echo evil > {}",
            link.display(),
            link.display()
        )),
        &policy,
    );
    assert!(
        String::from_utf8_lossy(&replace.stdout).contains("STARTED"),
        "the sandbox must actually start: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&replace.stdout),
        String::from_utf8_lossy(&replace.stderr)
    );

    // Restricted to macOS (re-review item A): only Seatbelt protects the link's NAME. bwrap's
    // equivalent gap is asserted, not skipped, by the Linux-only test below.
    #[cfg(target_os = "macos")]
    {
        assert!(
            !replace.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&replace.stderr)
        );
        // Either the `rm` itself was denied (leaving the original symlink in place) or the
        // subsequent create was denied (leaving no regular file behind) — either way the attack
        // must not have succeeded: the path must never end up as a fresh, attacker-controlled
        // regular file containing "evil".
        if link.exists() {
            let meta = std::fs::symlink_metadata(&link).unwrap();
            if meta.file_type().is_symlink() {
                assert_eq!(std::fs::read_to_string(&target).unwrap(), "original\n");
            } else {
                assert_ne!(std::fs::read_to_string(&link).unwrap(), "evil\n");
            }
        }
    }
}

/// Review finding 3. A `Literal` carve-out on a symlink whose target resolves OUTSIDE every
/// writable root builds and runs without error — the target is already read-only there — and the
/// link's own name is still protected on macOS. Before the fix this configuration made
/// `with_read_only` itself fail `CarveOutOutsideRoots`, which would have failed every Auto turn
/// as soon as a sandboxed command repointed the symlink outside the roots.
///
/// Re-review item A: every spawn proves the sandbox started (`STARTED` in stdout) before this
/// test reads anything into a failed exit status, and the rm+recreate-denied assertion is
/// restricted to macOS — same reasoning as `literal_carve_out_on_symlink_survives_replacement`
/// above.
#[test]
fn literal_carve_out_on_symlink_with_target_outside_roots_still_enforces() {
    let root = TempDir::new("symlink-outside-root");
    let outside = TempDir::new("symlink-outside-target");
    let target = outside.path().join("real.toml");
    std::fs::write(&target, "original\n").unwrap();
    let link = root.path().join("hephaestus.toml");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let replace = spawn_confined(
        &sh(&format!(
            "echo STARTED && rm {} && echo evil > {}",
            link.display(),
            link.display()
        )),
        &policy,
    );
    assert!(
        String::from_utf8_lossy(&replace.stdout).contains("STARTED"),
        "the sandbox must actually start: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&replace.stdout),
        String::from_utf8_lossy(&replace.stderr)
    );

    #[cfg(target_os = "macos")]
    assert!(
        !replace.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replace.stderr)
    );
}

/// Re-review item A. The Linux name-replacement gap, asserted directly rather than left as a
/// missing assertion in the two tests above: bwrap protects a symlink `Literal`'s resolved
/// TARGET (a direct write through the link is still denied), but never the link's own NAME —
/// only Seatbelt's text-based `(literal ...)` rule can do that. A bind mount aimed at the link's
/// own path lands on whatever it currently resolves to, never on the link's directory entry, so
/// `rm link && echo evil > link` replaces it with an ordinary, unprotected file. This is the same
/// spirit as `hard_link_out_of_root_is_not_blocked` and `absent_literal_is_not_enforced_on_linux`
/// above: asserting the gap exists, not that the sandbox is broken. Uses a RELATIVE symlink,
/// which is what let bwrap start at all even before this fix (see the doc comment on
/// `literal_carve_out_on_symlink_survives_replacement`, which used an absolute one and is the
/// regression case) — this test is about the name-replacement gap specifically, not the startup
/// crash, so it is written the way that isolates the one property under test.
#[cfg(target_os = "linux")]
#[test]
fn literal_carve_out_on_symlink_name_replacement_is_not_enforced_on_linux() {
    let root = TempDir::new("symlink-name-gap-linux");
    let sub = root.path().join("cfg");
    std::fs::create_dir(&sub).unwrap();
    let target = sub.join("heph.toml");
    std::fs::write(&target, "original\n").unwrap();
    let link = root.path().join("hephaestus.toml");
    std::os::unix::fs::symlink("cfg/heph.toml", &link).unwrap();

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([(link.clone(), ReadOnlyKind::Literal)])
        .unwrap();

    let direct_write = spawn_confined(
        &sh(&format!("echo STARTED && echo BAD > {}", link.display())),
        &policy,
    );
    assert!(
        String::from_utf8_lossy(&direct_write.stdout).contains("STARTED"),
        "the sandbox must actually start: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&direct_write.stdout),
        String::from_utf8_lossy(&direct_write.stderr)
    );
    assert!(
        !direct_write.status.success(),
        "a direct write through the link must still be denied via the protected target"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "original\n");

    let replace = spawn_confined(
        &sh(&format!(
            "echo STARTED && rm {} && echo evil > {}",
            link.display(),
            link.display()
        )),
        &policy,
    );
    assert!(
        String::from_utf8_lossy(&replace.stdout).contains("STARTED"),
        "the sandbox must actually start: stdout={:?} stderr={:?}",
        String::from_utf8_lossy(&replace.stdout),
        String::from_utf8_lossy(&replace.stderr)
    );
    assert!(
        replace.status.success(),
        "the named gap: rm + recreate at the same name is expected to SUCCEED on bwrap, not be \
         denied — stderr: {}",
        String::from_utf8_lossy(&replace.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&link).unwrap(),
        "evil\n",
        "the replacement must have actually landed, proving this is a real gap"
    );
}

/// Task 2 test. A sibling path in the same writable root, outside every carve-out, stays
/// ordinarily writable — the carve-out narrows the root, it does not replace it.
#[test]
fn write_beside_carve_out_succeeds() {
    let root = TempDir::new("beside-carve-out");
    let git_dir = root.path().join(".git");
    std::fs::create_dir(&git_dir).unwrap();
    let hooks = git_dir.join("hooks");
    std::fs::create_dir(&hooks).unwrap();

    let policy = SandboxPolicy::new([root.path().to_path_buf()])
        .unwrap()
        .with_read_only([
            (git_dir.clone(), ReadOnlyKind::Literal),
            (hooks.clone(), ReadOnlyKind::Subpath),
        ])
        .unwrap();

    let sibling = root.path().join("README.md");
    let output = spawn_confined(&sh(&format!("echo ok > {}", sibling.display())), &policy);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "ok\n");
}
