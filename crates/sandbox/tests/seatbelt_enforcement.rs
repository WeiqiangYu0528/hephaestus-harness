//! Layer 2 (docs/design/sandbox-crate.md §8): real enforcement, against the real
//! `/usr/bin/sandbox-exec`, on real files. Every test builds a unique temp directory tree,
//! spawns a confined `sh` through the argv `confine` produced, and asserts on the filesystem —
//! not only on the exit code. No network, no sleeps, no ports, no shared state, no concurrency
//! (spec §8).
//!
//! `#![cfg(target_os = "macos")]` on the whole file: on any other host this compiles to nothing
//! and `cargo test -p hephaestus-sandbox --test seatbelt_enforcement` reports zero tests and
//! succeeds, which is what keeps CI honest on both platforms (Task 5 acceptance criteria).
#![cfg(target_os = "macos")]

use hephaestus_sandbox::{Backend, Caveat, Enforcement, SandboxPolicy, confine};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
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
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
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
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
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

/// Test 7. `echo x > /dev/null` succeeds. Without the `/dev` carve-out in the generated
/// profile (spec §4.2) this fails, and it would look exactly like a policy denial in every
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
/// exactly `Partial { backend: MacosSeatbelt, caveats: &[HardLinkTraversal] }`. Tests 2 and 6
/// above are this label's two halves — the policy stops something real (test 2), and the
/// caveat it still names is real too (test 6).
///
/// Matched rather than constructed: `Enforcement::Partial` is `#[non_exhaustive]` at the
/// variant level (Global Constraint 10a), so from this integration test — outside the defining
/// crate — a struct-literal construction of it is a compile error (E0639) and the match arm
/// below needs a trailing `..` for the same reason.
#[test]
fn label_is_partial_with_the_hard_link_caveat() {
    let root = TempDir::new("label-partial");
    let policy = SandboxPolicy::new([root.path().to_path_buf()]).unwrap();
    let command = vec!["/bin/echo".to_string()];

    let confined = confine(&command, &policy);
    match confined.enforcement() {
        Enforcement::Partial {
            backend, caveats, ..
        } => {
            assert_eq!(backend, Backend::MacosSeatbelt);
            assert_eq!(caveats, &[Caveat::HardLinkTraversal]);
        }
        other => panic!("expected Partial, got {other:?}"),
    }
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
        String::from_utf8_lossy(&output.stderr).contains("Operation not permitted"),
        "stderr was: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!blocked.exists());
}
