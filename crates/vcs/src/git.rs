//! `Git` — the one place a process gets spawned in this crate (diffs-plan.md Task 2). Every
//! other module (`snapshot.rs`, `manifest.rs`, `render.rs`, Tasks 3-4) drives `git` through
//! `Git::run`/`Git::run_with_env`; none of them may call [`std::process::Command`] directly. That
//! is a grep-checked acceptance criterion, not a convention: counting matching lines for
//! `std::process::Command`'s constructor across this crate's `src/` must read 1, and the single
//! occurrence is [`Git::spawn`]'s call below — the one place every entry point above ultimately
//! reaches. (Spelled out as a path rather than the bare method name here, deliberately — this
//! very sentence would otherwise be a second match for the literal grep pattern the acceptance
//! criterion uses, status.rs's `crate_source_contains_no_hashmap` test dodges the same
//! self-reference trap the same way.)
//!
//! `Outcome` is a value, never `Result` — Global Constraint 17, `sandbox::confine`'s doctrine
//! applied to a subprocess: "is this a repository," "is `git` installed," "did it finish in
//! time," and "did it succeed" are all facts a caller reports, not errors a caller propagates.
//! The four invocations diffs.md §2.5 lists (`probe`, the two `capture`s, `manifest`, `render`)
//! all end up here, `-C <root>` and all, and every one of them runs inside the scrubbed
//! environment diffs.md §2.7 specifies — Global Constraint 9's "fixed argv the model cannot
//! influence" is what makes shelling out here a non-issue for `core::orchestrator`'s choke
//! point (diffs.md §2.9): nothing in this module reads a caller-supplied string into an argv
//! position other than a path or an already-validated object id, and nothing here ever
//! constructs a `serde_json::Value`.
//!
//! # Why `-C <root>` and not `Command::current_dir`
//!
//! `std::env::set_current_dir` mutates the whole process's working directory — global,
//! unsynchronized state in a `server` that runs N sessions on one dispatch thread (CLAUDE.md's
//! "Server and client" section). Passing `-C <root>` as an ordinary argument lets `git` resolve
//! the path itself, entirely inside the child process, so this crate never touches the
//! caller's cwd. `Constraint 1`'s "no async runtime" and "blocking, one thread per in-flight
//! call" shape are exactly the setting `set_current_dir` would be unsafe in.
//!
//! # Why the reader threads, not a sequential `read_to_end` per pipe
//!
//! A pipe's OS buffer is a few tens of KB (platform-dependent; 64 KiB is the conservative
//! floor this crate tests against). Reading stdout to EOF before touching stderr deadlocks the
//! moment `git`'s stderr fills while `git` is still writing to stdout — `git diff` on a large
//! change can and does write megabytes to stdout with nothing on stderr, but the OTHER
//! direction (e.g. a `git` built with a warning-happy `core.hooksPath` writing progress to
//! stderr while it also writes a large manifest to stdout) is exactly the shape this would
//! hang on, and it is the textbook `std::process::Command` pipe-deadlock this module exists to
//! not have. [`Git::spawn`] spawns one thread per pipe (`std::thread::scope`, CLAUDE.md's own
//! "overlap uses `std::thread::scope`, one thread per in-flight call") so both pipes drain
//! concurrently with the `try_wait` poll loop; neither reader can ever block the other, and
//! neither can block the poll loop. `git_output_over_64kib_on_both_pipes_is_captured_without_deadlock`
//! below proves it against genuinely interleaved, concurrent writers on both streams — not just
//! a single large stream, which a naive sequential-read implementation would pass by accident.
//!
//! This crate's fixed argv never backgrounds a detached grandchild the way an arbitrary `bash`
//! script can (`tools::ops::local`'s `LocalExecOperations::run` has an extensive doc comment on
//! that exact hazard, for the tool that runs arbitrary shell). `git` itself does not fork and
//! detach descendants that outlive it under any of §2.5's four invocations with
//! `diff.external=` neutralised, so killing the immediate child on timeout and then joining
//! (not merely polling `is_finished` on) the reader threads is sufficient here — the threads
//! finish within the same `kill`/`wait` window, not an orphan's remaining lifetime.
//!
//! # Why `GIT_CONFIG_NOSYSTEM` is not set
//!
//! diffs.md §2.7: it would also drop `core.excludesFile`, silently changing which paths
//! `git add -A` ignores — a change to §2.6's inclusion table by side effect, not by decision.
//! The settings system config could otherwise leak (a pager, an external diff driver, a
//! filter driver) are neutralised individually instead, via the `GIT_CONFIG_COUNT`/
//! `GIT_CONFIG_KEY_<i>`/`GIT_CONFIG_VALUE_<i>` mechanism [`apply_environment`] builds — a
//! mechanism that now also closes a hole diffs.md's original scrub set did not cover (see the
//! next section).
//!
//! # Neutralizing git-config code execution (auto-mode-plan.md Task 0)
//!
//! `write`/`edit` are Allow and unsandboxed in every permission mode, so a model can plant
//! exec-capable git config in `.git/config` unasked, and this module's invocations run
//! host-side, unconfined, with network. A reviewer's measurements (git 2.50.1 macOS, 2.39.5
//! Linux) found four distinct defects in an earlier version of this hardening and this section
//! records each one, its fix, and the fix's own measurement — PROVENANCE: auto-mode.md §10.1.
//!
//! 1. **`=` in a filter driver name bypassed the old sq-quoted `GIT_CONFIG_PARAMETERS` scrub.**
//!    A driver named `a=b` (config `filter.a=b.clean`, attribute `* filter=a=b`) produced the
//!    parameter text `'filter.a=b.clean='`, which git's own `sq_quote_buf` parser reads as key
//!    `filter.a=b.clean` — correct by luck for THIS shape, but the reviewer's broader sweep
//!    found shapes (a `'` inside the name colliding with the requote escape) where the same
//!    mechanism misparsed and the planted filter ran. **Fix (measured: 0 runs across the
//!    reviewer's corpus): every harness config override — the unconditional blanks together
//!    with the enumerated per-driver blanks — now rides `GIT_CONFIG_COUNT=<n>` +
//!    `GIT_CONFIG_KEY_<i>`/`GIT_CONFIG_VALUE_<i>` (git ≥ 2.31) instead of
//!    `GIT_CONFIG_PARAMETERS`.** Each key and value crosses as its own environment variable, so
//!    no quoting scheme exists to break out of — one mechanism for the whole scrub set is
//!    simpler than keeping two. Drivers are enumerated with `git config --name-only -z
//!    --get-regexp '^filter\.'` (name-only: no value to parse, so no risk of a planted
//!    `filter.x.clean`'s *value* containing a NUL-adjacent decoy); [`parse_filter_driver_names`]
//!    derives the driver name by stripping the `filter.` prefix and the LAST `.<key>` suffix,
//!    so a name containing dots or `=` still parses correctly.
//! 2. **A race via `.git/commondir`.** Enumerating drivers and running `add -A` are separate
//!    process invocations; a background process flipping `.git/commondir` between them (to a
//!    common dir defining a filter this repository's own config never mentions) got the planted
//!    filter to run 16 times out of 60 in the reviewer's timing sweep, because the second
//!    invocation resolved a different config than the first one enumerated. **Fix (measured: 0
//!    runs): [`Git::resolve_repo`] resolves this repository's location EXACTLY ONCE — via
//!    `git rev-parse --path-format=absolute --absolute-git-dir --git-common-dir --show-toplevel`,
//!    itself run inside this same hardened environment but with no pin of its own yet, since it
//!    is what establishes one — and caches the answer for this `Git`'s whole lifetime, the
//!    identical "lazy, cached" shape [`resolve_filter_drivers`](Self::resolve_filter_drivers)
//!    already used.** Every subsequent invocation this `Git` makes — filter-driver enumeration
//!    and the mutating call alike — pins `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` to that ONE
//!    resolution's own three answers, verbatim. Once pinned, git resolves the repository from
//!    them directly and never re-reads `.git/commondir` at all, so the file's contents stop
//!    mattering no matter which process reads it when or how many separate invocations this
//!    crate makes — a single cached resolution closes the window between "enumerate" and
//!    "mutate" that the original two-independent-resolutions shape left open, rather than merely
//!    narrowing it. This is true regardless of whether `GIT_COMMON_DIR` happens to equal
//!    `GIT_DIR` (an ordinary repository) or not (a linked worktree) — the defense is "resolved
//!    once, pinned for the instance's whole lifetime," not "never trust `--git-common-dir`," and
//!    an earlier version of this section conflated the two (see the re-review paragraph below).
//!
//!    **Post-review hardening (auto-mode.md §10.1, findings 4 and 8) corrects two things this
//!    section used to get wrong.** First, the fix above used to key its pin on the literal
//!    `<cwd>/.git` (this crate's own `root`, i.e. wherever the harness's session happens to be
//!    rooted) rather than the repository's real location — invisible whenever a session's `cwd`
//!    is a SUBDIRECTORY of a larger repository (`<cwd>/.git` does not exist there at all, so the
//!    pin used to be skipped outright, leaving that shape exactly as unprotected as before this
//!    section's fix). Resolving via `git rev-parse` instead of a literal path join is what closes
//!    it: the same call answers correctly whether `root` IS a repository's own top level or a
//!    subdirectory of one. Second, this doc comment used to call the FILE-shaped `.git` case
//!    (a linked worktree or submodule's `gitdir: <path>` pointer) a residual "currently
//!    unreachable" because "no caller of this crate creates one" — true of a legitimate caller,
//!    and false of an adversarial one: **finding 4** is that when a turn's baseline capture
//!    found `NoRepository`, the model itself (`bash`, unconfined, in Auto) can `git init` and
//!    write `.git/config`, or write a `gitdir: <attacker-chosen-path>` FILE at `.git` directly,
//!    before the turn's own `Head` capture runs against the identical `root` — so the "residual"
//!    was reachable the whole time, just not by this crate's own callers. At the time, the
//!    chosen fix was to detect the FILE shape itself (`<work_tree>/.git` is not a directory) and
//!    refuse it outright via [`RepoResolution::Unsupported`], on the theory that "do not try to
//!    safely support what nothing legitimate needs" (the same choice this crate makes for
//!    `Stage::Probe`/`Manifest`/`Render` reaching [`crate::snapshot::capture`]) applied here too.
//!
//!    **Re-review correction: that theory was wrong — a gitfile `.git` is NOT something nothing**
//!    **legitimate needs.** A linked `git worktree add` checkout and a git submodule both use a
//!    gitfile `.git` pointer as their ordinary, everyday shape, and refusing it outright silently
//!    regressed capture (and with it, the per-turn diff view) for every worktree user in every
//!    permission mode, not just the adversarial case finding 4 was actually about. The FILE-vs-
//!    directory shape of `.git` was never the right signal — it was a proxy for "is this the
//!    repository the caller actually asked about," and finding 4's real attack is a *redirect*
//!    (the model plants a `.git` pointing somewhere the caller never asked to snapshot), not the
//!    file shape per se. The corrected defense checks the actual thing that matters instead:
//!    [`Git::probe_repo_location`] resolves `--git-common-dir` alongside `--absolute-git-dir`/
//!    `--show-toplevel` (trusted now, for the reason the paragraph above states — this call runs
//!    once and pins, so a later hijack cannot reach it) and additionally refuses
//!    ([`RepoResolution::Unsupported`]) whenever `--show-toplevel`'s answer is neither the
//!    requested root itself nor an ancestor of it (nit 4 below) — which a model-planted redirect
//!    at an unrelated, attacker-chosen path fails, and an ordinary worktree/submodule checkout
//!    (whose toplevel genuinely IS the requested root) passes. `snapshot.rs` still maps
//!    `Unsupported` onto `NoRepository` for the cases that remain refused (the redirect shape and
//!    finding 4c's `[include]`/`[includeIf]` case below), so neither `probe` nor `capture` ever
//!    runs a mutating `git` command against a repository shape this crate did not itself create
//!    or was not asked to operate on — the property the original fix wanted, achieved without the
//!    worktree regression its proxy signal caused.
//!
//!    **Two further re-review nits, both in the same resolving call.** First, that call used to
//!    inherit whatever `GIT_DIR`/`GIT_WORK_TREE`/`GIT_COMMON_DIR`/`GIT_INDEX_FILE` this *process*
//!    itself was started with — measured on this module's own host git: an inherited `GIT_DIR`
//!    pointing at a nonexistent path makes `git -C <realdir> rev-parse …` fail outright even
//!    though `-C` names a real repository, which this crate's own non-zero-exit handling then
//!    folds into an honest-looking [`RepoResolution::NoRepository`] for a repository that
//!    genuinely exists. **Fix:** the resolving call now `env_remove`s all four
//!    ([`RESOLVING_CALL_ENV_REMOVALS`]) before it runs. Second, the ancestor check above (rejects
//!    a redirect to an unrelated tree) also closes a narrower, related trick: a repository-local
//!    `core.worktree` setting can redirect `--show-toplevel`'s answer while leaving
//!    `--absolute-git-dir` alone (measured on this module's own host git) — without the ancestor
//!    check, that redirected answer would have been pinned as `GIT_WORK_TREE` and every
//!    subsequent mutating call in this `Git` instance would have operated on the redirected tree
//!    instead of the one the caller asked to snapshot.
//! 3. **git-lfs.** A planted `filter.lfs.required = true` (as `git lfs install` writes to
//!    `~/.gitconfig`) plus the enumerated blank of `filter.lfs.clean` made `git add -A` exit 128
//!    with `fatal: … clean filter 'lfs' failed`, because blanking a *required* filter's command
//!    to empty does not make git skip it — `required` demands the filter run and empty-command
//!    counts as failure. **Fix (measured: exit 0): [`apply_environment`] additionally blanks
//!    `filter.<name>.required` to `false` for every enumerated driver.** Cost, stated rather
//!    than hidden: an LFS-tracked file is captured as its own full blob in the snapshot commit,
//!    not as an LFS pointer — correct for this crate's purpose (a local, disposable turn
//!    snapshot, diffs.md §2.4), but worth knowing if `vcs`'s commits are ever read by tooling
//!    that expects pointer files.
//! 4. **Hooks.** This module's own `git update-ref` calls run the `reference-transaction` hook
//!    if one is configured (measured: 2 runs, before any of this section's fixes, against a
//!    planted `.git/hooks/reference-transaction`) — `core.hooksPath=/dev/null` was already one
//!    of the unconditional blanks and already measured at 0 runs with it in place;
//!    `planted_reference_transaction_hook_does_not_run` below is the test that was missing.
//! 5. **`[include]`/`[includeIf]` as a second TOCTOU vector, distinct from defect 2's
//!    `.git/commondir` (auto-mode.md §10.1, review finding 4c).** Filter-driver enumeration
//!    ([`Git::discover_filter_drivers`]) reads EFFECTIVE config, includes already resolved —
//!    so a `filter.*` defined only inside an included file is not missed BY ITSELF. The gap is
//!    time, not visibility: a repo-local `.git/config` naming `[include] path = ../x` (or an
//!    `[includeIf]`) points at an ordinary WORKING-TREE file, which nothing locks the way
//!    `GIT_INDEX_FILE` locks this crate's own private index — the model can rewrite `x` between
//!    this call's own enumeration and its own `git add -A`, planting a filter driver enumeration
//!    never saw. Neither `GIT_CONFIG_NOSYSTEM` nor `GIT_CONFIG_GLOBAL=/dev/null` closes this:
//!    both only ever touched the SYSTEM/GLOBAL scope (and diffs.md §2.7 already refuses the
//!    former, this module's own top section), while `[include]`/`[includeIf]` here is
//!    REPO-LOCAL — git has no environment knob that disables includes wholesale for one scope
//!    only. **Fix: refuse rather than race.** [`Git::resolve_repo`] runs
//!    `git config --local --name-only --get-regexp '^include(if)?\.'` once, under the SAME pin
//!    the rest of this defect list already established (so `--local` names the resolved
//!    repository's own `.git/config`, never a hijacked alias); any answer other than a clean "no
//!    matches" (exit 1) — a match found, or the check itself failing — reports
//!    [`RepoResolution::Unsupported`], fail-closed, exactly like the ancestor-check refusal
//!    finding 4's re-review fix added (see this section's own re-review paragraph above). A
//!    repository that legitimately uses `[include]`/`[includeIf]` is refused
//!    entirely rather than half-protected: cheaper to state than to prove safe, and this crate's
//!    callers already treat `Unsupported`/`NoRepository` as an ordinary, honest outcome, never an
//!    error that fails the turn.
//! 6. **Lazy fetch from a planted promisor remote (found while adding `restore`, which runs `git
//!    cat-file` on an object id its caller chose).** A `.git/config` declaring
//!    `core.repositoryformatversion=1`, `extensions.partialClone=<remote>` and
//!    `remote.<remote>.promisor=true` makes git answer a lookup of a missing object by FETCHING
//!    it, and fetching from a local-path remote runs `remote.<remote>.uploadpack` as a command
//!    (measured, git 2.50.1: `git cat-file -t <unknown id>` ran a planted `uploadpack` and created
//!    its marker; with `GIT_NO_LAZY_FETCH=1`, or with `GIT_ALLOW_PROTOCOL=none`, it did not — the
//!    latter even with the planter's own `protocol.file.allow=always` in the config). The same hole
//!    was open to `manifest` and `render`, whose `diff-tree`/`diff` take caller-chosen ids too.
//!    **Fix:** [`apply_environment`] sets both on every call. `GIT_NO_LAZY_FETCH` needs git >= 2.44
//!    and older git ignores it; `GIT_ALLOW_PROTOCOL` is older than this crate's 2.31 floor and makes
//!    any fetch that does start fail before it spawns anything, so it is what is expected to close
//!    the hole on the Linux git 2.39 this section also measured. NOT re-measured on 2.39: only
//!    2.50.1 was to hand, and there the promisor-remote test still passes with `GIT_NO_LAZY_FETCH`
//!    removed, which is what 2.39 amounts to. That test is in `restore.rs`, and
//!    `environment_matches_section_2_7_exactly` pins both variables.
//! 7. **A planted `core.worktree` that names an ancestor of the requested root, or the root
//!    itself (FX-b item 2, 2026-10-06).** Defect 2's ancestor check accepts a `--show-toplevel`
//!    that is the requested root or an ANCESTOR of it, because a subdirectory session has exactly
//!    that shape — and a repository-local `core.worktree` can name an ancestor too. The runner
//!    then pinned `GIT_WORK_TREE` there, and `restore`'s `read-tree --reset -u` rewrote and
//!    deleted files in the ancestor, outside the project (reproduced on git 2.50.1: root
//!    `outer/proj`, `core.worktree=outer`). **Fix: refuse rather than judge.**
//!    [`Git::probe_repo_location`] runs `git config --name-only --get-regexp '^core\.worktree$'`
//!    once, under the same pin as defect 5's check, and any answer other than a clean "no
//!    matches" (exit 1) reports [`RepoResolution::Unsupported`] — so `probe`, `capture`,
//!    `restore` and `find_restore_snapshot`, which all start from `probe_root`, refuse the
//!    repository whatever the setting names. The query reads every scope, not `--local`:
//!    `extensions.worktreeConfig=true` in the local config makes git read `.git/config.worktree`
//!    too, and a `core.worktree` there moves `--show-toplevel` exactly as one in `.git/config`
//!    does while `git config --local` never lists it (measured; a test pins it). **Cost, stated
//!    rather than hidden: a session inside a submodule checkout gets no snapshots, because a
//!    submodule's git directory sets `core.worktree`** (`worktree = ../../../<path>`, measured).
//!    A linked `git worktree add` checkout sets none and is unaffected, and so is a repository
//!    made with `git init --separate-git-dir` (measured: it records no `core.worktree`).
//!    `manifest` and `render` make no repository decision of their own: they compare two tree
//!    ids with `git diff-tree` / `git diff`, which never reads a work tree, and an unsupported
//!    repository leaves them unpinned exactly as defect 5's does.
//!
//! `core.attributesFile=/dev/null` + `GIT_ATTR_NOSYSTEM=1` do **not** cover an in-tree
//! `.gitattributes` (measured, unchanged from the original finding: a planted filter still ran)
//! — the mechanism that works is the unconditional blanks plus the per-repo
//! `filter.<name>.{clean,smudge,process,required}` overrides [`Git::resolve_filter_drivers`]
//! supplies, not an attributes-file substitution.
//!
//! `Git::new` spawns nothing — filter driver names are discovered LAZILY, on the first call
//! this `Git` makes ([`Git::resolve_filter_drivers`], cached for the instance's lifetime), not
//! eagerly in the constructor. This is not merely tidiness: `with_program`'s test-only runners
//! (`sleep`, `/bin/sh`, a nonexistent binary) depend on `Git::new`/`with_program` doing no IO of
//! their own so those tests can exercise [`Outcome::Spawn`] and the timeout path without a
//! `git` subcommand standing in for either.
//!
//! Not a production subcommand this crate runs: `apply --check` (an earlier draft of this
//! module's own doc comment listed it here by mistake — `manifest.rs`/`render.rs` never call
//! it). `commit.gpgsign` is not blanked, deliberately: it does not affect `commit-tree`, only
//! `commit`, and this module never calls the latter, so blanking it would cost a line to guard
//! against a code path that cannot execute anything — harmless if it is ever present in the
//! override list for some other reason, but not needed to close this section's threat.

#![allow(dead_code)]
// Every item in this file is unreached from `lib.rs`'s four public stubs until `snapshot.rs`
// (Task 3) starts calling `Git::run` for real — status.rs's `MAX_STDERR_BYTES` /
// `bounded_detail` needed the identical, per-item `#[allow(dead_code)]` for the identical
// reason (Task 1's own text), and this file is one module rather than a handful of scattered
// constants, so one file-scoped `#![allow(dead_code)]` says the same thing without repeating
// the same comment on every item below. This is deliberately provisioned, already-tested code
// (every symbol here is exercised by this file's own `#[cfg(test)]` block), not a defect.

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::SNAPSHOT_TIMEOUT;
use crate::status::bounded_detail;

/// How often the `try_wait` poll loop below re-checks for progress. Polling granularity, not
/// policy — mirrors `tools::ops::local::POLL_INTERVAL`'s own value and its own reasoning
/// (shrinking it burns more CPU spinning, growing it adds up to that much latency to an
/// already-finished check); this crate cannot import that constant (`ALLOWED["vcs"] = set()`),
/// so it is repeated here rather than shared.
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// The fixed harness identity diffs.md §2.7 requires for `GIT_AUTHOR_*`/`GIT_COMMITTER_*`.
/// Arbitrary but constant: the *value* carries no meaning, only its fixedness does — the same
/// worktree state must always produce the same commit [`crate::ObjectId`] (§4's determinism
/// claim), which only holds if identity and timestamp never vary. Not a retry budget, timeout,
/// or threshold, so Global Constraint 10's `PROVENANCE:` requirement does not bind it.
const GIT_IDENTITY_NAME: &str = "Hephaestus";
/// See [`GIT_IDENTITY_NAME`].
const GIT_IDENTITY_EMAIL: &str = "hephaestus@localhost";

/// Nit 4 (re-review, this module's top doc comment / [`Git::probe_repo_location`]'s own doc): the
/// environment variables whose HOST-inherited values must never influence the ONE resolving `git
/// rev-parse` call that establishes this `Git` instance's pin — that call runs with `pin = None`
/// (nothing to pin to yet), so unlike every other call this crate makes, nothing downstream
/// overwrites an inherited value here. Named as a constant, not an inline array literal, so a
/// test can pin the exact set without needing to mutate this test binary's own process
/// environment (which `cargo test`'s default parallel harness would make racy against every
/// other test in this crate that also resolves a repository concurrently).
const RESOLVING_CALL_ENV_REMOVALS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
];

/// The result of one `git` invocation. A value, never wrapped in `Result` at this crate's
/// boundary (Global Constraint 17) — `Spawn` is the one variant that carries an [`io::Error`](std::io::Error),
/// and it is data describing why the OS could not start the process, not a `?`-propagated
/// failure a caller must handle with `match`/`unwrap` discipline of its own choosing.
pub(crate) enum Outcome {
    /// The child ran to completion (however it exited) before the timeout.
    Completed {
        /// The process's exit code, or `None` when it was terminated by a signal rather than
        /// exiting on its own — honestly absent rather than coerced to a sentinel value.
        code: Option<i32>,
        /// Everything written to stdout before exit.
        stdout: Vec<u8>,
        /// Everything written to stderr before exit.
        stderr: Vec<u8>,
    },
    /// The child was still running at [`SNAPSHOT_TIMEOUT`] and was killed and reaped. Whatever
    /// partial output existed is discarded — a timed-out `git` invocation has nothing honest to
    /// report about its output, only that it did not finish.
    TimedOut,
    /// The OS could not start the process at all (missing binary, permissions, …). Carries the
    /// raw [`io::Error`](std::io::Error) for diagnostics; callers map it onto
    /// [`crate::VcsStatus::GitUnavailable`].
    Spawn(std::io::Error),
}

/// Drives one repository's `git` invocations. Holds the repository root and, since Task 2 has
/// no caller yet to thread a real one through, the child program name — always `"git"` in
/// production; overridable only under `#[cfg(test)]` so this module's own tests can exercise a
/// missing binary and a hanging process without a `git` subcommand that does either.
pub(crate) struct Git {
    root: PathBuf,
    program: OsString,
    /// Whether `spawn` prefixes the argv with `-C root` — true for a real `git` binary (every
    /// production caller, via [`new`](Self::new)), false for [`with_program`](Self::with_program)'s
    /// test-only substitutes, which are ordinary Unix utilities (`sleep`, `/bin/sh`) with no
    /// `-C` flag of their own to mean "run rooted here." Also gates whether filter driver
    /// discovery runs at all — see the `filter_drivers` field below.
    dash_c: bool,
    /// This repository's `filter.<name>.*` driver names, discovered LAZILY (auto-mode-plan.md
    /// Task 0; spec auto-mode.md §10.1) — `None` until the first call
    /// [`resolve_filter_drivers`](Self::resolve_filter_drivers) makes, `Some` (cached for this
    /// `Git`'s lifetime) after. `Git::new` never populates this itself — see this module's own
    /// doc comment for why eager discovery in the constructor is the wrong shape.
    /// [`with_program`](Self::with_program) pre-seeds `Some(Vec::new())`, since its test-only
    /// substitutes run no filter-bearing `git` subcommand and asking one to answer
    /// `config --name-only` would be nonsense.
    filter_drivers: RefCell<Option<Vec<String>>>,
    /// This repository's resolved location, discovered LAZILY on the first call this `Git`
    /// makes ([`resolve_repo`](Self::resolve_repo), cached for the instance's lifetime) — the
    /// identical "lazy, cached" shape `filter_drivers` above already uses, and for the identical
    /// reason: this module's own doc comment on defect 2's post-review fix (auto-mode.md §10.1,
    /// findings 4 and 8). `Git::new` never populates this itself.
    /// [`with_program`](Self::with_program) pre-seeds `Some(RepoResolution::NoRepository)`, since
    /// its test-only substitutes are not `git` and `self.dash_c` is false for them — asking one
    /// to answer `rev-parse --absolute-git-dir` would be nonsense, exactly like `filter_drivers`'
    /// own pre-seed just above.
    repo: RefCell<Option<RepoResolution>>,
}

/// [`Git::resolve_repo`]'s cached answer: where this repository lives, or why there is none to
/// pin to. See this module's top doc comment (defect 2's post-review fix, findings 4 and 8) for
/// the full argument. Exhaustive matches, no `_` arm — this crate's own discipline
/// (`status.rs`'s `Stage`/`VcsStatus`), even though `RepoResolution` itself never crosses to
/// `events` (`snapshot.rs`'s `probe_root` is the one place it is translated into [`crate::snapshot::ProbeResult`]).
#[derive(Clone, Debug)]
pub(crate) enum RepoResolution {
    /// An ordinary repository — including a legitimate linked-worktree or submodule checkout,
    /// where `<work_tree>/.git` is a gitfile POINTER, not a directory (re-review fix, see this
    /// module's own top doc comment's "gitfile `.git`" section): `git rev-parse
    /// --absolute-git-dir --git-common-dir --show-toplevel` succeeded, its `--show-toplevel`
    /// answer is either the canonicalized requested root itself or an ancestor of it (rejects a
    /// `core.worktree` redirect to an unrelated tree — see [`Unsupported`](Self::Unsupported)),
    /// its LOCAL config declares no `[include]`/`[includeIf]` (defect 5), and no config sets
    /// `core.worktree` at all (defect 7). Every subsequent
    /// invocation this `Git` makes pins `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` to these three
    /// paths EXACTLY as `git rev-parse` answered them — `GIT_COMMON_DIR` is no longer forced to
    /// mirror `GIT_DIR` (that used to be required to distrust a `.git/commondir` hijack, but a
    /// linked worktree's git-dir and common-dir are LEGITIMATELY different paths, and forcing
    /// them equal there breaks the worktree instead of protecting anything). The commondir-race
    /// defense is now purely "resolved once per `Git` instance, cached, pinned for every later
    /// call" (this module's own top doc comment) — sufficient on its own, since a hijack after
    /// this resolution can no longer change what any later invocation on this `Git` uses.
    Resolved {
        /// `git rev-parse --path-format=absolute --absolute-git-dir`'s answer.
        git_dir: PathBuf,
        /// `git rev-parse --path-format=absolute --git-common-dir`'s answer — genuinely distinct
        /// from `git_dir` for a linked worktree (the per-worktree `git_dir` vs. the shared
        /// `common_dir` holding objects/refs/config), identical to it for an ordinary repository.
        common_dir: PathBuf,
        /// `git rev-parse --path-format=absolute --show-toplevel`'s answer — also this
        /// repository's `GIT_WORK_TREE` pin.
        work_tree: PathBuf,
    },
    /// `git rev-parse` resolved a repository, but this crate refuses to operate on it: either its
    /// `--show-toplevel` answer is neither the requested root nor an ancestor of it (a
    /// `core.worktree` override redirecting resolution at an unrelated tree — measured on this
    /// module's own host git: `core.worktree` silently changes `--show-toplevel`'s answer while
    /// leaving `--absolute-git-dir` alone), or the resolved repository's LOCAL config declares
    /// `[include]`/`[includeIf]` (finding 4c/defect 5), which this crate cannot prove safe
    /// against a mid-turn rewrite of the included file, or its config sets `core.worktree` at
    /// all (FX-b item 2/defect 7: one that names an ancestor of the root, or the root itself,
    /// passes the ancestor check and points `restore` outside the project). `snapshot.rs` reports `NoRepository` for
    /// this variant, exactly as it does for [`NoRepository`](Self::NoRepository) itself — this
    /// crate never runs `git add -A`/`write-tree`/`commit-tree` against either shape.
    Unsupported,
    /// `git rev-parse` reported this is not a repository at all (non-zero exit) — the ordinary,
    /// ubiquitous case (diffs.md §3.2), not a defect.
    NoRepository,
    /// `git` is not on `PATH`.
    GitUnavailable {
        /// A trimmed, bounded diagnostic — see [`crate::status::bounded_detail`].
        detail: String,
    },
    /// The resolving `git rev-parse` call itself exceeded the snapshot timeout.
    Timeout,
    /// The resolving `git rev-parse` call ran and produced unusable output (fewer than the two
    /// lines this crate parses) — a defect in the environment or in `git` itself, not "not a
    /// repository" (that is [`NoRepository`](Self::NoRepository) above).
    Failed {
        /// A trimmed, bounded diagnostic.
        detail: String,
    },
}

impl RepoResolution {
    /// The `(GIT_DIR, GIT_COMMON_DIR, GIT_WORK_TREE)` pin [`apply_environment`] should set for
    /// every invocation made under this resolution — `Some` only for
    /// [`Resolved`](Self::Resolved), carrying its three fields verbatim (see
    /// [`Resolved`](Self::Resolved)'s own doc for why `GIT_COMMON_DIR` is no longer forced to
    /// mirror `GIT_DIR`). `None` for every other variant: nothing should be pinned when this
    /// crate has not established a repository it is willing to operate on.
    fn pin(&self) -> Option<(&Path, &Path, &Path)> {
        match self {
            RepoResolution::Resolved {
                git_dir,
                common_dir,
                work_tree,
            } => Some((git_dir.as_path(), common_dir.as_path(), work_tree.as_path())),
            RepoResolution::Unsupported
            | RepoResolution::NoRepository
            | RepoResolution::GitUnavailable { .. }
            | RepoResolution::Timeout
            | RepoResolution::Failed { .. } => None,
        }
    }
}

impl Git {
    /// A runner rooted at `root`. Passes `root` to every invocation as `-C root`, never as
    /// `Command::current_dir` (see this module's doc comment for why). Does no IO of its own —
    /// filter driver discovery is deferred to the first call this `Git` makes
    /// ([`resolve_filter_drivers`](Self::resolve_filter_drivers)), so this crate's "`Git::new`
    /// spawns nothing" property holds without qualification. `root` need not yet be a git
    /// repository — discovery, when it eventually runs, fails closed to an empty list, exactly
    /// like every other `Outcome` this crate reports rather than propagates.
    #[must_use]
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            program: OsString::from("git"),
            dash_c: true,
            filter_drivers: RefCell::new(None),
            repo: RefCell::new(None),
        }
    }

    /// Test-only: a runner that spawns `program` instead of `git`, with no `-C root` prefix
    /// (see the `dash_c` field), so a test can exercise [`Outcome::Spawn`] against a binary
    /// that truly does not exist, or a hang against a process this module can safely kill
    /// (`sleep`) without needing a `git` subcommand that does either. Pre-seeds `filter_drivers`
    /// to an empty, already-resolved list — `program` is not `git`, so a `config
    /// --name-only` argv would be nonsense, and this keeps every call on this instance from
    /// ever attempting discovery.
    #[cfg(test)]
    #[must_use]
    fn with_program(root: &Path, program: &str) -> Self {
        Self {
            root: root.to_path_buf(),
            program: OsString::from(program),
            dash_c: false,
            filter_drivers: RefCell::new(Some(Vec::new())),
            repo: RefCell::new(Some(RepoResolution::NoRepository)),
        }
    }

    /// Returns this repository's filter driver names, discovering them via
    /// [`discover_filter_drivers`](Self::discover_filter_drivers) on first call and caching the
    /// result for every call after — the "lazily, not in the constructor" half of
    /// auto-mode-plan.md Task 0 (see this module's own doc comment). `with_program`'s test-only
    /// substitutes never reach the discovery branch: `self.dash_c` is false for them, and their
    /// cache is pre-seeded empty besides.
    fn resolve_filter_drivers(&self) -> Vec<String> {
        if let Some(cached) = self.filter_drivers.borrow().as_ref() {
            return cached.clone();
        }
        let names = if self.dash_c {
            // Defect 2's post-review fix (this module's own top doc comment, findings 4/8):
            // enumeration must resolve the IDENTICAL repository the mutating call below it
            // will, via the SAME cached [`resolve_repo`](Self::resolve_repo) — never re-derive
            // a location of its own, which is exactly the two-independent-resolutions shape
            // that left defect 2's original race window open.
            let repo = self.resolve_repo();
            self.discover_filter_drivers(repo.pin())
        } else {
            Vec::new()
        };
        *self.filter_drivers.borrow_mut() = Some(names.clone());
        names
    }

    /// Runs `git -C root config --name-only -z --get-regexp '^filter\.'` (through
    /// [`spawn`](Self::spawn) directly, bypassing [`resolve_filter_drivers`](Self::resolve_filter_drivers)
    /// so this call cannot recurse into itself, and passing an empty driver list to that call —
    /// a config *read* never invokes a filter driver, so the not-yet-discovered list costs
    /// nothing here) and parses the driver names out of its `-z`-delimited output.
    /// `--name-only` (rather than the default, which also prints each key's value) is
    /// deliberate: a planted driver's *value* (its `clean`/`smudge` command) can itself contain
    /// attacker-chosen bytes, and `--name-only` removes it from this parse entirely — there is
    /// nothing here for a crafted value to confuse. `-z` NUL-delimits the key names so a name
    /// containing whitespace still parses unambiguously (see
    /// [`parse_filter_driver_names`]). Any outcome other than `Completed` (not a repository, no
    /// `git` on `PATH`, a timeout) yields an empty list — fewer blanks than ideal is a no-op for
    /// [`apply_environment`]'s unconditional entries, never a hole opened by this call itself.
    fn discover_filter_drivers(&self, pin: Option<(&Path, &Path, &Path)>) -> Vec<String> {
        let (outcome, _) = self.spawn(
            &[
                OsStr::new("config"),
                OsStr::new("--name-only"),
                OsStr::new("-z"),
                OsStr::new("--get-regexp"),
                OsStr::new("^filter\\."),
            ],
            0,
            &[],
            &[],
            &[],
            pin,
        );
        match outcome {
            Outcome::Completed { stdout, .. } => parse_filter_driver_names(&stdout),
            Outcome::TimedOut | Outcome::Spawn(_) => Vec::new(),
        }
    }

    /// Resolves this repository's location, discovering it via
    /// [`probe_repo_location`](Self::probe_repo_location) on first call and caching the result
    /// for every call after — see this module's top doc comment (defect 2's post-review fix,
    /// findings 4 and 8) for the full argument. `with_program`'s test-only substitutes never
    /// reach the discovery branch: `self.dash_c` is false for them, and their cache is
    /// pre-seeded (`RepoResolution::NoRepository`) besides — the identical shape
    /// [`resolve_filter_drivers`](Self::resolve_filter_drivers) already uses.
    pub(crate) fn resolve_repo(&self) -> RepoResolution {
        if let Some(cached) = self.repo.borrow().as_ref() {
            return cached.clone();
        }
        let resolved = if self.dash_c {
            self.probe_repo_location()
        } else {
            RepoResolution::NoRepository
        };
        *self.repo.borrow_mut() = Some(resolved.clone());
        resolved
    }

    /// The ONE resolving call (this module's top doc comment): `git rev-parse --path-format=
    /// absolute --absolute-git-dir --git-common-dir --show-toplevel`, run with no pin of its own
    /// (nothing to pin to yet — this call is what establishes one) through
    /// [`spawn`](Self::spawn) directly, bypassing [`resolve_repo`](Self::resolve_repo) so this
    /// call cannot recurse into itself. `--path-format=absolute` (git >= 2.31, the same floor
    /// `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_<i>` already assumes) is what makes every answer
    /// absolute even when this repository's own `root` is a relative-feeling subdirectory
    /// session.
    ///
    /// **Re-review fix: `--git-common-dir` is now requested and trusted.** The original version
    /// of this call deliberately omitted it, reasoning that it "still faithfully reports a
    /// hijacked `.git/commondir`'s redirection" — true, but that made every linked-worktree
    /// checkout (a legitimate, ordinary `git worktree add` result, not an attack) look identical
    /// to a hijack: a worktree's real `GIT_COMMON_DIR` is genuinely NOT the same path as its
    /// `GIT_DIR`, and the old code's response to that was to skip the pin/refuse the repository
    /// outright, silently regressing capture for every worktree user. **The fix is not "trust
    /// `--git-common-dir` more," it is "stop needing to distrust it at all":** this call runs
    /// exactly ONCE per `Git` instance ([`resolve_repo`](Self::resolve_repo)'s own cache) and
    /// every later invocation this `Git` makes pins to its answer — so a `.git/commondir` hijack
    /// occurring AFTER this call cannot change what any later call resolves to, which is the
    /// entire commondir-race defense (defect 2, this module's top doc comment) and does not
    /// depend on mirroring `GIT_COMMON_DIR` off `GIT_DIR`.
    ///
    /// **Nit 4 (re-review): this call also `env_remove`s [`RESOLVING_CALL_ENV_REMOVALS`]** —
    /// without it, a `GIT_DIR`/`GIT_WORK_TREE`/`GIT_COMMON_DIR`/`GIT_INDEX_FILE` this *process*
    /// itself inherited (e.g. the operator's own shell had one exported before launching the
    /// harness) would still reach this child via ordinary environment inheritance despite the
    /// explicit `-C root` argument — measured on this module's own host git: an inherited
    /// `GIT_DIR` pointing elsewhere makes `git -C <realdir> rev-parse …` fail with `fatal: not a
    /// git repository: '<inherited path>'`, which this function's own non-zero-exit handling
    /// then folds into an honest-looking [`RepoResolution::NoRepository`] for a directory that
    /// really is a repository. `apply_environment` never needs the analogous fix for any OTHER
    /// call this crate makes, because every one of them either passes `pin = Some(..)` (which
    /// unconditionally overwrites all three `GIT_*_DIR` vars regardless of what was inherited) or
    /// never touches `GIT_INDEX_FILE` at all — this resolving call is the one place `pin` is
    /// `None` and nothing downstream would otherwise override an inherited value.
    ///
    /// After a successful resolution, this function also refuses (returns
    /// [`RepoResolution::Unsupported`]) when `--show-toplevel`'s answer is neither the
    /// canonicalized requested `root` itself nor an ancestor of it (nit 4's second half) — a
    /// repository-local `core.worktree` override can redirect `--show-toplevel` at an unrelated
    /// tree while leaving `--absolute-git-dir` alone (measured on this module's own host git),
    /// and pinning `GIT_WORK_TREE` to that redirected answer would let a planted `core.worktree`
    /// entry point every subsequent `git add -A`/`write-tree`/`commit-tree` at a tree the caller
    /// never asked to snapshot. An ordinary subdirectory session (`root` under the repository's
    /// real toplevel) is the ancestor case and stays allowed, exactly as before this fix
    /// (finding 8).
    ///
    /// **FX-b item 2: that ancestor case is also what a `core.worktree` naming an ancestor looks
    /// like, so the ancestor check alone is not enough** — `restore` rewrote the ancestor. After
    /// the include check below, this function therefore also refuses any repository whose config
    /// sets `core.worktree`, whatever it names ([`config_sets_core_worktree`](Self::config_sets_core_worktree);
    /// this module's top doc comment, defect 7).
    fn probe_repo_location(&self) -> RepoResolution {
        let (outcome, _) = self.spawn(
            &[
                OsStr::new("rev-parse"),
                OsStr::new("--path-format=absolute"),
                OsStr::new("--absolute-git-dir"),
                OsStr::new("--git-common-dir"),
                OsStr::new("--show-toplevel"),
            ],
            0,
            &[],
            RESOLVING_CALL_ENV_REMOVALS,
            &[],
            None,
        );
        let stdout = match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => stdout,
            Outcome::Completed { .. } => return RepoResolution::NoRepository,
            Outcome::TimedOut => return RepoResolution::Timeout,
            Outcome::Spawn(err) => {
                return RepoResolution::GitUnavailable {
                    detail: bounded_detail(err.to_string().as_bytes()),
                };
            }
        };
        let text = String::from_utf8_lossy(&stdout);
        let mut lines = text.lines();
        let (Some(git_dir_line), Some(common_dir_line), Some(toplevel_line)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return RepoResolution::Failed {
                detail: "git rev-parse --absolute-git-dir --git-common-dir --show-toplevel \
                         produced fewer than three lines"
                    .to_string(),
            };
        };
        let git_dir = PathBuf::from(git_dir_line.trim());
        let common_dir = PathBuf::from(common_dir_line.trim());
        let work_tree = PathBuf::from(toplevel_line.trim());

        // Nit 4: refuse a `--show-toplevel` answer that is neither the requested root nor an
        // ancestor of it — see this function's own doc comment for the `core.worktree` redirect
        // this closes. Canonicalized on both sides: `root` can itself be a symlinked path
        // (`/tmp` -> `/private/tmp` on macOS, this crate's own tests rely on this already), and
        // git's own absolute-path-format answer resolves through symlinks too. A canonicalize
        // failure (the path vanished, permissions) is treated as a failed resolution, not a
        // silent pass — [`RepoResolution::Failed`], not [`RepoResolution::Unsupported`], since
        // this is an environment defect, not a refusal decision.
        let canonical_root = match std::fs::canonicalize(&self.root) {
            Ok(path) => path,
            Err(err) => {
                return RepoResolution::Failed {
                    detail: bounded_detail(
                        format!("failed to canonicalize the requested root: {err}").as_bytes(),
                    ),
                };
            }
        };
        let canonical_toplevel = match std::fs::canonicalize(&work_tree) {
            Ok(path) => path,
            Err(err) => {
                return RepoResolution::Failed {
                    detail: bounded_detail(
                        format!(
                            "failed to canonicalize git's --show-toplevel answer ({}): {err}",
                            work_tree.display()
                        )
                        .as_bytes(),
                    ),
                };
            }
        };
        if canonical_toplevel != canonical_root && !canonical_root.starts_with(&canonical_toplevel)
        {
            return RepoResolution::Unsupported;
        }

        // Finding 4c / defect 5: refuse a repository whose LOCAL config declares
        // `[include]`/`[includeIf]` — see this module's top doc comment for why this crate
        // cannot prove that safe against a mid-turn rewrite of the included file, rather than
        // trying to.
        let pin = (git_dir.as_path(), common_dir.as_path(), work_tree.as_path());
        if self.local_config_declares_include(pin) {
            return RepoResolution::Unsupported;
        }

        // FX-b item 2 / defect 7: refuse a repository whose config sets `core.worktree` at all —
        // the ancestor check above lets an ANCESTOR of the requested root through, and a planted
        // `core.worktree` can name one. See this module's top doc comment.
        if self.config_sets_core_worktree(pin) {
            return RepoResolution::Unsupported;
        }

        RepoResolution::Resolved {
            git_dir,
            common_dir,
            work_tree,
        }
    }

    /// Finding 4c / defect 5 (this module's top doc comment): `true` unless `git config --local
    /// --name-only --get-regexp '^include(if)?\.'` cleanly reports no matches (exit 1) — a match
    /// found (exit 0), or the check itself failing for any other reason, both answer `true`,
    /// fail-closed. Run under `pin` (the SAME `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE`
    /// [`probe_repo_location`](Self::probe_repo_location) just resolved) so `--local` names the
    /// resolved repository's own `.git/config`, never a hijacked alias.
    fn local_config_declares_include(&self, pin: (&Path, &Path, &Path)) -> bool {
        let (outcome, _) = self.spawn(
            &[
                OsStr::new("config"),
                OsStr::new("--local"),
                OsStr::new("--name-only"),
                OsStr::new("--get-regexp"),
                OsStr::new("^include(if)?\\."),
            ],
            0,
            &[],
            &[],
            &[],
            Some(pin),
        );
        !matches!(outcome, Outcome::Completed { code: Some(1), .. })
    }

    /// FX-b item 2 / defect 7 (this module's top doc comment): `true` unless `git config
    /// --name-only --get-regexp '^core\.worktree$'` cleanly reports no matches (exit 1) — a match
    /// found (exit 0), or the check itself failing for any other reason, both answer `true`,
    /// fail-closed, as [`local_config_declares_include`](Self::local_config_declares_include)
    /// does. Run under the same `pin`.
    ///
    /// **No `--local`, on purpose.** With `extensions.worktreeConfig=true` in the local config git
    /// reads `.git/config.worktree` as well, and a `core.worktree` there redirects
    /// `--show-toplevel` exactly as one in `.git/config` does, while `git config --local` never
    /// lists it (measured on git 2.50.1; `resolve_repo_refuses_a_core_worktree_set_in_the_per_
    /// worktree_config` pins it). An attacker who can plant the one file can plant the other, so a
    /// `--local`-only check would be closed to the first and open to the second. Reading every
    /// scope also covers a `core.worktree` pulled in by an include of the per-worktree file, and
    /// anything in the user's own config, which no real setup sets.
    fn config_sets_core_worktree(&self, pin: (&Path, &Path, &Path)) -> bool {
        let (outcome, _) = self.spawn(
            &[
                OsStr::new("config"),
                OsStr::new("--name-only"),
                OsStr::new("--get-regexp"),
                OsStr::new("^core\\.worktree$"),
            ],
            0,
            &[],
            &[],
            &[],
            Some(pin),
        );
        !matches!(outcome, Outcome::Completed { code: Some(1), .. })
    }

    /// Runs `program -C root <args>` inside the environment diffs.md §2.7 specifies, with
    /// `commit_timestamp` (Unix seconds) as `GIT_AUTHOR_DATE`/`GIT_COMMITTER_DATE` — caller-
    /// supplied, never `std::time::SystemTime::now()` (CLAUDE.md's `Clock` seam, extended to
    /// this crate: `vcs` cannot depend on `core`'s `Clock` trait itself, `ALLOWED["vcs"] =
    /// set()`, so the value crosses as a plain `i64` and `server` is what threads its injected
    /// `Clock` through to here, in Task 7). Never panics on a child-handle operation; never
    /// returns `Err` — see [`Outcome`].
    #[must_use]
    pub(crate) fn run(&self, args: &[&OsStr], commit_timestamp: i64) -> Outcome {
        self.run_inner(args, commit_timestamp).0
    }

    /// Like [`run`](Self::run), plus `extra_env` applied on top of [`apply_environment`]'s fixed
    /// set — added in Task 3 for `snapshot.rs`'s `GIT_INDEX_FILE` (diffs.md §2.5 step 2's
    /// isolated-index mechanism), which §2.7's environment does not cover because it is not a
    /// determinism setting, it is the whole isolation mechanism. Kept as a separate method
    /// rather than widening `run`'s own signature so every one of Task 2's existing call sites
    /// and tests is untouched.
    #[must_use]
    pub(crate) fn run_with_env(
        &self,
        args: &[&OsStr],
        commit_timestamp: i64,
        extra_env: &[(&str, &OsStr)],
    ) -> Outcome {
        self.run_inner_with_env(args, commit_timestamp, extra_env).0
    }

    /// [`run`](Self::run)'s real body, plus the (already waited-on, on every path) [`Child`] —
    /// exposed so this module's own tests can call `try_wait` on it *after* the function
    /// returns and observe the cached exit status Rust's `std::process::Child` keeps once
    /// `wait`/`try_wait` has succeeded once, which is what proves the timeout path left no
    /// zombie rather than merely asserting it by inspection. `run` itself discards the `Child`;
    /// production code never needs it.
    fn run_inner(&self, args: &[&OsStr], commit_timestamp: i64) -> (Outcome, Option<Child>) {
        self.run_inner_with_env(args, commit_timestamp, &[])
    }

    /// [`run_inner`](Self::run_inner)'s real body, generalised over `extra_env` — see
    /// [`run_with_env`](Self::run_with_env) for why it exists. Resolves this repository's
    /// filter driver names ([`resolve_filter_drivers`](Self::resolve_filter_drivers), lazy and
    /// cached) and hands them to [`spawn`](Self::spawn), which is this crate's one and only
    /// process-spawn site — `run_inner` and `run_with_env` both fall through to here, and here
    /// falls through to `spawn`.
    fn run_inner_with_env(
        &self,
        args: &[&OsStr],
        commit_timestamp: i64,
        extra_env: &[(&str, &OsStr)],
    ) -> (Outcome, Option<Child>) {
        // Resolved once, cached (`resolve_repo`'s own doc) — `resolve_filter_drivers` reads the
        // identical cache internally, so this is one underlying `git rev-parse` per `Git`
        // instance no matter how many production calls resolve it first.
        let repo = self.resolve_repo();
        let filter_drivers = self.resolve_filter_drivers();
        self.spawn(
            args,
            commit_timestamp,
            extra_env,
            &[],
            &filter_drivers,
            repo.pin(),
        )
    }

    /// The actual `std::process::Command` construction, spawn, pipe-draining and wait/timeout
    /// loop — this crate's one and only process-spawn site (see this module's own top-level doc
    /// comment for the grep-checked acceptance criterion that pins the count at 1). Reached
    /// three ways: through [`run_inner_with_env`](Self::run_inner_with_env) for every production
    /// call, with `filter_drivers` and `pin` already resolved; from
    /// [`discover_filter_drivers`](Self::discover_filter_drivers) with an empty `filter_drivers`
    /// slice (so that discovery call cannot recurse into
    /// [`resolve_filter_drivers`](Self::resolve_filter_drivers) trying to resolve itself) but a
    /// real `pin`, resolved by its own caller first; and from
    /// [`probe_repo_location`](Self::probe_repo_location)/
    /// [`local_config_declares_include`](Self::local_config_declares_include) with `pin` either
    /// `None` (the resolving call itself has nothing to pin to yet) or freshly built from that
    /// same call's own answer — never through [`resolve_repo`](Self::resolve_repo), so THAT call
    /// cannot recurse into itself either. `pin`, when `Some`, sets `GIT_DIR`/`GIT_COMMON_DIR`/
    /// `GIT_WORK_TREE` (see [`apply_environment`]); `None` sets none of the three, letting `git`
    /// discover the repository the ordinary way (a bare `rev-parse --show-toplevel`'s own
    /// resolving call, before anything exists to pin to).
    fn spawn(
        &self,
        args: &[&OsStr],
        commit_timestamp: i64,
        extra_env: &[(&str, &OsStr)],
        env_remove: &[&str],
        filter_drivers: &[String],
        pin: Option<(&Path, &Path, &Path)>,
    ) -> (Outcome, Option<Child>) {
        let mut command = Command::new(&self.program);
        if self.dash_c {
            command.arg("-C").arg(&self.root);
        }
        command.args(args);
        command.stdin(Stdio::null());
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        apply_environment(&mut command, commit_timestamp, filter_drivers, pin);
        // Nit 4 (re-review): only [`Git::probe_repo_location`]'s resolving call passes a
        // non-empty `env_remove` — see [`RESOLVING_CALL_ENV_REMOVALS`]'s own doc for why it is
        // the one call that needs this rather than relying on `apply_environment`'s `pin`
        // handling to overwrite an inherited value.
        for key in env_remove {
            command.env_remove(key);
        }
        for (key, value) in extra_env {
            command.env(key, value);
        }

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(err) => return (Outcome::Spawn(err), None),
        };

        // `Stdio::piped()` above guarantees both are `Some` — an absent pipe here would be this
        // function's own bug, not a caller mistake, so `expect` (not a caller-facing `Result`)
        // is the honest choice; this is the "no unwrap on a child handle" rule read narrowly:
        // the handles this rule is about are `wait`/`try_wait`/`kill`, which can genuinely fail
        // for OS reasons a caller cannot predict, and none of those calls below ever unwraps.
        let stdout_pipe = child.stdout.take().expect("stdout was piped");
        let stderr_pipe = child.stderr.take().expect("stderr was piped");

        let (stdout, stderr, exit_status) = thread::scope(|scope| {
            let stdout_handle = scope.spawn(move || read_to_end(stdout_pipe));
            let stderr_handle = scope.spawn(move || read_to_end(stderr_pipe));

            let deadline = Instant::now() + SNAPSHOT_TIMEOUT;
            let exit_status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Some(status),
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            break None;
                        }
                        thread::sleep(POLL_INTERVAL);
                    }
                    // An OS-level failure to poll is treated the same as a timeout: there is no
                    // honest exit status to report, so kill-and-reap below still runs rather
                    // than leaving the child's fate unresolved.
                    Err(_) => break None,
                }
            };

            if exit_status.is_none() {
                // Timeout (or a `try_wait` error): kill and reap so no zombie survives this
                // call. `git`'s fixed argv never backgrounds a detached descendant (see this
                // module's doc comment), so killing the immediate child is sufficient — there
                // is no orphan still holding a pipe open the way an arbitrary `bash` script
                // could leave behind.
                let _ = child.kill();
                let _ = child.wait();
            }

            let stdout = stdout_handle.join().unwrap_or_default();
            let stderr = stderr_handle.join().unwrap_or_default();
            (stdout, stderr, exit_status)
        });

        let outcome = match exit_status {
            Some(status) => Outcome::Completed {
                code: status.code(),
                stdout,
                stderr,
            },
            None => Outcome::TimedOut,
        };
        (outcome, Some(child))
    }
}

/// Reads `pipe` to EOF, discarding a mid-read I/O error in favour of whatever was captured
/// before it — the same "partial output over none" choice `Outcome::TimedOut` makes at the
/// process level, applied at the pipe level.
fn read_to_end(mut pipe: impl Read) -> Vec<u8> {
    let mut buf = Vec::new();
    let _ = pipe.read_to_end(&mut buf);
    buf
}

/// Sets every environment variable diffs.md §2.7 lists, verbatim, overriding whatever this
/// process itself inherited — deliberate, not an oversight: a user's own `GIT_PAGER` or
/// `GIT_AUTHOR_NAME` must never leak into a harness-authored snapshot commit. Does **not**
/// clear the inherited environment first (no `Command::env_clear`): `PATH` (to find `git`
/// itself), `HOME`, and `TMPDIR` are left exactly as this process has them, because `git` needs
/// at least the first to run at all and this module's job is to scrub the *specific* variables
/// diffs.md names, not to sandbox the child from its host environment wholesale (that is
/// `sandbox`'s job, and `vcs`'s fixed argv is outside its remit per diffs.md §2.9).
///
/// PROVENANCE: auto-mode-plan.md Task 0, spec auto-mode.md §10.1 — see this module's own
/// top-level doc comment for the measured defects and fixes this function implements. `pin` is
/// threaded through for one of them: the `filter.<name>.*` overrides need no path, but the
/// `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` pin (defect 2, the `.git/commondir` race, and its
/// post-review correction for findings 4/8) does — callers pass
/// [`RepoResolution::pin`](crate::git::RepoResolution::pin)'s own answer, already resolved and
/// cached once per `Git` instance ([`Git::resolve_repo`]), never a fresh path computed here.
fn apply_environment(
    command: &mut Command,
    commit_timestamp: i64,
    filter_drivers: &[String],
    pin: Option<(&Path, &Path, &Path)>,
) {
    // The harness's own config overrides — nine fixed entries diffs.md §2.7/§5.7 and this
    // module's Task 0 section require unconditionally, plus four more per enumerated filter
    // driver. All of them ride ONE mechanism, `GIT_CONFIG_COUNT` + `GIT_CONFIG_KEY_<i>` +
    // `GIT_CONFIG_VALUE_<i>` (git >= 2.31), rather than the old sq-quoted `GIT_CONFIG_PARAMETERS`
    // string: each key and value crosses as its own environment variable, verbatim, so there is
    // no quoting scheme for an attacker-chosen driver name (one containing `=`, a space, or a
    // `'`) to break out of — defect 1 in this module's doc comment.
    //
    // `core.quotepath=false` (paths with non-ASCII bytes print raw, not C-quoted — `manifest.rs`
    // and `render.rs`, Task 4, both need this), `diff.external=` (never shell out to a
    // repo-configured external diff driver — diffs.md §5.7's security ruling), `core.pager=cat`
    // (never invoke a pager; there is no terminal on the other end of this pipe),
    // `core.fsmonitor=` (measured: a planted fsmonitor hook executes host-side otherwise),
    // `core.hooksPath=/dev/null` (measured: a planted `reference-transaction` hook fires on this
    // module's own `update-ref` calls otherwise — defect 4), `core.sshCommand=`,
    // `credential.helper=`, `core.editor=`, `core.askPass=` (none of this crate's calls need a
    // remote, a credential prompt, or an editor; blanked so a planted one cannot run either).
    let mut overrides: Vec<(String, String)> = vec![
        ("core.quotepath".to_string(), "false".to_string()),
        ("diff.external".to_string(), String::new()),
        ("core.pager".to_string(), "cat".to_string()),
        ("core.fsmonitor".to_string(), String::new()),
        ("core.hooksPath".to_string(), "/dev/null".to_string()),
        ("core.sshCommand".to_string(), String::new()),
        ("credential.helper".to_string(), String::new()),
        ("core.editor".to_string(), String::new()),
        ("core.askPass".to_string(), String::new()),
    ];
    // Per-driver overrides for every `filter.<name>.*` this repository's config declares
    // ([`Git::resolve_filter_drivers`] discovers the names). `clean`/`smudge`/`process` blanked
    // to empty (never run a planted filter command), `required` blanked to `false` in addition
    // (defect 3: a `required = true` filter with an empty command makes git FAIL the calling
    // command — `fatal: … clean filter '<name>' failed`, exit 128 — rather than skip the
    // filter, measured against a planted `filter.lfs.required = true`; forcing `required=false`
    // is what makes the blank command a no-op instead of a hard error).
    for name in filter_drivers {
        for key in ["clean", "smudge", "process"] {
            overrides.push((format!("filter.{name}.{key}"), String::new()));
        }
        overrides.push((format!("filter.{name}.required"), "false".to_string()));
    }

    command.env("GIT_CONFIG_COUNT", overrides.len().to_string());
    for (index, (key, value)) in overrides.iter().enumerate() {
        command.env(format!("GIT_CONFIG_KEY_{index}"), key);
        command.env(format!("GIT_CONFIG_VALUE_{index}"), value);
    }

    // Defect 2 (post-review correction, findings 4/8, re-review'd again for the gitfile-`.git`
    // regression): pin the repository location explicitly rather than letting git rediscover it
    // (which reads `.git/commondir`, among other files, and can be raced by a background process
    // flipping that file between this crate's filter-enumeration call and its mutating call —
    // measured 16/60 planted-filter runs without this pin). `pin` is already resolved and cached
    // once per `Git` instance (`Git::resolve_repo`), never computed from a literal path here —
    // see this module's own top-level doc comment for why a literal `<root>/.git` join used to
    // miss a subdirectory session's real repository entirely (finding 8). `GIT_COMMON_DIR` is
    // git's own `--git-common-dir` answer verbatim, no longer forced to mirror `GIT_DIR` — see
    // `RepoResolution::Resolved`'s own doc for why forcing that equality is what used to make a
    // legitimate linked worktree indistinguishable from a hijack, and why the fix is resolving
    // once and pinning rather than distrusting this one value. `None` exactly when this crate has
    // not established a repository it is willing to operate on — a `--show-toplevel` answer
    // outside the requested root's own ancestry (a `core.worktree` redirect, nit 4) or a
    // repository whose local config declares `[include]`/`[includeIf]` (finding 4c/defect 5) is
    // refused before ever reaching here, never partially pinned.
    if let Some((git_dir, common_dir, work_tree)) = pin {
        command.env("GIT_DIR", git_dir);
        command.env("GIT_COMMON_DIR", common_dir);
        command.env("GIT_WORK_TREE", work_tree);
    }

    // Never block on credentials.
    command.env("GIT_TERMINAL_PROMPT", "0");
    // Never take index.lock — a concurrent `git` in the user's own terminal must not fail
    // because of us.
    command.env("GIT_OPTIONAL_LOCKS", "0");
    // Never fetch a missing object from a promisor remote (defect 6 in this module's doc comment).
    // A repository whose config declares `extensions.partialClone` + `remote.<name>.promisor`
    // answers a lookup of an object it does not hold by fetching it, which runs
    // `remote.<name>.uploadpack` host-side (measured: git 2.50.1, `git cat-file -t <unknown id>`).
    // Two switches, because neither alone covers every git this crate runs on:
    // `GIT_NO_LAZY_FETCH=1` turns the on-demand fetch off (git >= 2.44; older git ignores it), and
    // `GIT_ALLOW_PROTOCOL=none` — a list naming no transport — makes any fetch that does start die
    // in `transport_check_allowed` before it spawns anything, on every git. The variable beats
    // config: with the planter's own `protocol.file.allow=always` in `.git/config` the marker still
    // did not appear. No call this crate makes needs a remote object or a transport.
    command.env("GIT_NO_LAZY_FETCH", "1");
    command.env("GIT_ALLOW_PROTOCOL", "none");
    command.env("LC_ALL", "C");
    command.env("TZ", "UTC");

    // GIT_CONFIG_NOSYSTEM is deliberately NOT set here — see this module's top-level doc
    // comment for why (diffs.md §2.7: it would also drop `core.excludesFile`, changing what
    // §2.6's table promises about ignored paths).

    // Fixed identity, fixed (caller-supplied) timestamp: the same worktree state must always
    // produce the same commit object id (diffs.md §4). `<seconds> +0000` is git's own raw date
    // format; the explicit `+0000` offset is what makes `TZ=UTC` above belt-and-suspenders
    // rather than load-bearing for this particular value.
    let date = format!("{commit_timestamp} +0000");
    command.env("GIT_AUTHOR_NAME", GIT_IDENTITY_NAME);
    command.env("GIT_AUTHOR_EMAIL", GIT_IDENTITY_EMAIL);
    command.env("GIT_AUTHOR_DATE", &date);
    command.env("GIT_COMMITTER_NAME", GIT_IDENTITY_NAME);
    command.env("GIT_COMMITTER_EMAIL", GIT_IDENTITY_EMAIL);
    command.env("GIT_COMMITTER_DATE", &date);
}

/// Parses driver names out of `git config --name-only -z --get-regexp '^filter\.'`'s stdout —
/// `-z`-delimited config KEY names, one per matching entry, with no value component
/// ([`Git::discover_filter_drivers`] explains why `--name-only` rather than the default, which
/// also prints each value). A key looks like `filter.<name>.<clean|smudge|process|…>`; this
/// strips the `filter.` prefix and splits off everything after the *last* `.`, so a `<name>`
/// that itself contains a `.` or an `=` (a quoted subsection like `[filter "a=b"]`) still parses
/// correctly — matches [`apply_environment`]'s own per-driver key construction. Names are
/// deduplicated keeping first-seen order via a linear `Vec` scan, not a `HashSet` (Global
/// Constraint 2: no hash-ordered collection where order can reach output, and this order feeds
/// directly into the `GIT_CONFIG_KEY_<i>` sequence).
fn parse_filter_driver_names(stdout: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for record in stdout.split(|&byte| byte == 0) {
        if record.is_empty() {
            continue;
        }
        let key = String::from_utf8_lossy(record);
        let Some(rest) = key.strip_prefix("filter.") else {
            continue;
        };
        let Some((name, _subkey)) = rest.rsplit_once('.') else {
            continue;
        };
        if !names.iter().any(|existing| existing == name) {
            names.push(name.to_string());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// A fixed, arbitrary commit timestamp for tests that do not care what it is, only that it
    /// is caller-supplied rather than real time.
    const TEST_TIMESTAMP: i64 = 1_700_000_000;

    /// Temporary directory under `std::env::temp_dir()`, named from the pid and an atomic
    /// counter, recursively deleted on `Drop` — `crates/tools/src/testutil.rs`'s `TempDir`
    /// exactly, reimplemented here because `vcs` cannot depend on `tools`
    /// (`ALLOWED["vcs"] = set()`) and Task 2's file list is `git.rs` alone, not a new shared
    /// test-support module.
    struct TempDir {
        path: PathBuf,
    }

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    impl TempDir {
        fn new(label: &str) -> Self {
            let pid = std::process::id();
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("hephaestus-vcs-git-{label}-{pid}-{n}"));
            std::fs::create_dir_all(&path).expect("create TempDir");
            TempDir { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// `git init`s `dir` through the very `Git::run` under test — the only
    /// `std::process::Command` call site in this crate, so test fixtures must go through it too
    /// rather than opening a second one.
    ///
    /// Returns a **fresh** `Git::new(dir)`, never the instance `init` itself ran on. `dir` is
    /// not yet a repository at the moment that instance makes its own first call, so
    /// `run_inner_with_env`'s unconditional `self.resolve_repo()` (which runs and caches BEFORE
    /// `init`'s own argv even reaches `spawn` — see `run_inner_with_env`'s doc) resolves and
    /// caches `RepoResolution::NoRepository` for that instance's entire remaining lifetime,
    /// exactly as `resolve_repo`'s own doc says a `Git` instance's resolution is "once, cached,
    /// for this instance's lifetime" — by design, since a production `Git` (`snapshot.rs`'s
    /// `probe_root`) is only ever constructed against a repository whose existence has already
    /// been decided and never itself runs `init`. Returning that same poisoned instance here
    /// would silently carry `NoRepository`'s `None` pin into every later call a test makes
    /// through it, even though `dir` really is a repository by the time the caller gets it back
    /// — measured: `environment_matches_section_2_7_exactly` failed exactly this way (`GIT_DIR
    /// must be set`) before this fix, on both git 2.39.5 (Debian) and 2.50.1 (macOS), because the
    /// defect is this fixture's ordering, not a `git`-version or platform difference. A fresh
    /// instance's first call runs `resolve_repo()` against the now-real repository and resolves
    /// correctly — the identical pattern this file's own hardened-`add -A` tests already use
    /// (construct a new `Git::new` after `init_repo` and after planting config, never reuse
    /// `init_repo`'s instance for the call under test).
    fn init_repo(dir: &Path) -> Git {
        let git = Git::new(dir);
        let outcome = git.run(&[OsStr::new("init")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { code: Some(0), .. } => Git::new(dir),
            other => panic!("git init failed in fixture: {}", describe(&other)),
        }
    }

    /// A `{:?}`-shaped summary good enough for a panic message, without deriving `Debug` on
    /// `Outcome` itself (its `Completed` variant can carry hundreds of KB of `Vec<u8>`, which
    /// would flood a failing assertion's output).
    fn describe(outcome: &Outcome) -> String {
        match outcome {
            Outcome::Completed {
                code,
                stdout,
                stderr,
            } => format!(
                "Completed {{ code: {code:?}, stdout: {} bytes, stderr: {} bytes }}",
                stdout.len(),
                stderr.len()
            ),
            Outcome::TimedOut => "TimedOut".to_string(),
            Outcome::Spawn(err) => format!("Spawn({err})"),
        }
    }

    /// Plants `sh -c 'touch <marker>'` as `key`'s value in `git`'s config, through `git` (never
    /// a second `std::process::Command` site).
    fn plant_command_config(git: &Git, key: &str, marker: &Path) {
        let cmd = OsString::from(format!("sh -c 'touch {}'", marker.display()));
        let outcome = git.run(
            &[OsStr::new("config"), OsStr::new(key), cmd.as_os_str()],
            TEST_TIMESTAMP,
        );
        match outcome {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to plant {key}: {}", describe(&other)),
        }
    }

    // ---- a successful run captures stdout ----

    #[test]
    fn successful_run_captures_stdout() {
        let dir = TempDir::new("success");
        let git = init_repo(dir.path());

        let outcome = git.run(
            &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
            TEST_TIMESTAMP,
        );

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                stderr,
            } => {
                let printed = String::from_utf8(stdout).expect("git prints UTF-8 paths here");
                let printed_path = Path::new(printed.trim());
                let expected = std::fs::canonicalize(dir.path()).expect("canonicalize fixture");
                assert_eq!(
                    std::fs::canonicalize(printed_path).expect("canonicalize git's answer"),
                    expected
                );
                assert!(stderr.is_empty());
            }
            other => panic!("expected a clean rev-parse, got {}", describe(&other)),
        }
    }

    // ---- a failing run captures stderr and a non-zero code without an Err ----

    #[test]
    fn failing_run_captures_stderr_and_nonzero_code() {
        let dir = TempDir::new("failure");
        let git = init_repo(dir.path());

        let outcome = git.run(&[OsStr::new("not-a-real-git-subcommand")], TEST_TIMESTAMP);

        match outcome {
            Outcome::Completed {
                code,
                stdout: _,
                stderr,
            } => {
                assert_ne!(code, Some(0), "a bogus subcommand must not report success");
                assert!(
                    !stderr.is_empty(),
                    "git explains an unknown subcommand on stderr"
                );
            }
            other => panic!(
                "a bogus subcommand is a completed, failing process, not {}",
                describe(&other)
            ),
        }
    }

    // ---- a nonexistent binary yields Spawn, never panics ----

    #[test]
    fn nonexistent_binary_yields_spawn() {
        let dir = TempDir::new("spawn");
        let git = Git::with_program(
            dir.path(),
            "hephaestus-vcs-test-definitely-nonexistent-binary",
        );

        let outcome = git.run(&[], TEST_TIMESTAMP);

        match outcome {
            Outcome::Spawn(_) => {}
            other => panic!("expected Spawn, got {}", describe(&other)),
        }
    }

    // ---- a sleeping child is killed at the timeout, and reaped, not left a zombie ----

    #[test]
    fn sleeping_child_is_reaped_not_left_a_zombie() {
        let dir = TempDir::new("timeout");
        // `SNAPSHOT_TIMEOUT` is 5s; sleep comfortably past it so the timeout path, not a race,
        // is what this test exercises.
        let git = Git::with_program(dir.path(), "sleep");

        let (outcome, child) = git.run_inner(&[OsStr::new("3600")], TEST_TIMESTAMP);

        match outcome {
            Outcome::TimedOut => {}
            other => panic!("expected TimedOut, got {}", describe(&other)),
        }

        // `run_inner` already called `wait()` on the timeout path, which caches the exit
        // status inside `std::process::Child` — so this `try_wait()` returns the cached
        // `Ok(Some(_))` immediately rather than touching the OS again. A hang here, or an
        // `Err`, would mean the child was never actually reaped.
        let mut child = child.expect("run_inner returns the Child on every path");
        let status = child
            .try_wait()
            .expect("a reaped child's status is available, not an OS error");
        assert!(
            status.is_some(),
            "the child must already be reaped after a TimedOut outcome"
        );
    }

    // ---- output larger than 64 KiB on BOTH pipes, written concurrently, is fully captured ----

    #[test]
    fn large_concurrent_output_on_both_pipes_is_captured_without_deadlock() {
        let dir = TempDir::new("large-output");
        // Two backgrounded pipelines inside one `sh -c`, so stdout and stderr fill
        // concurrently — the shape that deadlocks a sequential "drain stdout, then stderr"
        // implementation the moment the unread pipe's OS buffer (tens of KB) fills while the
        // other is still being written. `head -c` bounds each stream comfortably past the
        // 64 KiB floor this test is named for; `wait` blocks the shell until both finish.
        let script = "(yes A | head -c 200000) & (yes B | head -c 200000 1>&2) & wait";
        let git = Git::with_program(dir.path(), "/bin/sh");

        let outcome = git.run(&[OsStr::new("-c"), OsStr::new(script)], TEST_TIMESTAMP);

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                stderr,
            } => {
                const FLOOR: usize = 64 * 1024;
                assert!(
                    stdout.len() >= FLOOR,
                    "stdout: only {} bytes captured",
                    stdout.len()
                );
                assert!(
                    stderr.len() >= FLOOR,
                    "stderr: only {} bytes captured",
                    stderr.len()
                );
                assert!(stdout.iter().all(|&b| b == b'A' || b == b'\n'));
                assert!(stderr.iter().all(|&b| b == b'B' || b == b'\n'));
            }
            other => panic!("expected a clean exit, got {}", describe(&other)),
        }
    }

    // ---- the environment is exactly what diffs.md §2.7 + auto-mode-plan.md Task 0 produce ----

    #[test]
    fn environment_matches_section_2_7_exactly() {
        let dir = TempDir::new("env-dump");
        let git = init_repo(dir.path());

        let alias = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("alias.dumpenv"),
                OsStr::new("!env"),
            ],
            TEST_TIMESTAMP,
        );
        match alias {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to set the env-dumping alias: {}", describe(&other)),
        }

        // `git dumpenv` resolves the `!`-prefixed alias by running `env` through a shell that
        // inherits the very process environment `apply_environment` built — this is the "`env`
        // under a fixture" probe diffs-plan.md's Task 2 text names as an acceptable mechanism.
        let outcome = git.run(&[OsStr::new("dumpenv")], TEST_TIMESTAMP);
        let stdout = match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => String::from_utf8(stdout).expect("env output is UTF-8 in this fixture"),
            other => panic!("git dumpenv failed: {}", describe(&other)),
        };

        let lines: Vec<&str> = stdout.lines().collect();
        let get = |key: &str| -> Option<&str> {
            let prefix = format!("{key}=");
            lines
                .iter()
                .find_map(|line| line.strip_prefix(prefix.as_str()))
        };

        // No filter drivers are planted in this fixture, so the nine unconditional overrides
        // are the whole `GIT_CONFIG_COUNT` set — see `driver_name_with_equals_is_blanked` and
        // `lfs_required_driver_still_captures` for the per-driver entries.
        assert_eq!(get("GIT_CONFIG_COUNT"), Some("9"));
        let expected_overrides = [
            ("core.quotepath", "false"),
            ("diff.external", ""),
            ("core.pager", "cat"),
            ("core.fsmonitor", ""),
            ("core.hooksPath", "/dev/null"),
            ("core.sshCommand", ""),
            ("credential.helper", ""),
            ("core.editor", ""),
            ("core.askPass", ""),
        ];
        for (index, (key, value)) in expected_overrides.iter().enumerate() {
            assert_eq!(
                get(&format!("GIT_CONFIG_KEY_{index}")),
                Some(*key),
                "GIT_CONFIG_KEY_{index}"
            );
            assert_eq!(
                get(&format!("GIT_CONFIG_VALUE_{index}")),
                Some(*value),
                "GIT_CONFIG_VALUE_{index}"
            );
        }

        // `<dir>/.git` is a directory in this fixture (a plain `git init`, not a worktree), so
        // the commondir-race pin (defect 2, post-review resolved-once-via-`rev-parse` fix for
        // findings 4/8) must be present. Canonicalized on both sides before comparing — `git
        // rev-parse --path-format=absolute` resolves the REAL path (`/private/tmp/...` on
        // macOS), while `std::env::temp_dir()` (what `TempDir::new` built `dir.path()` from) can
        // be a symlink (`/tmp` -> `/private/tmp`); `successful_run_captures_stdout` above
        // canonicalizes for the identical reason.
        let expected_git_dir =
            std::fs::canonicalize(dir.path().join(".git")).expect("canonicalize fixture's .git");
        let expected_work_tree = std::fs::canonicalize(dir.path()).expect("canonicalize fixture");
        let actual_git_dir =
            std::fs::canonicalize(Path::new(get("GIT_DIR").expect("GIT_DIR must be set")))
                .expect("canonicalize GIT_DIR");
        let actual_common_dir = std::fs::canonicalize(Path::new(
            get("GIT_COMMON_DIR").expect("GIT_COMMON_DIR must be set"),
        ))
        .expect("canonicalize GIT_COMMON_DIR");
        let actual_work_tree = std::fs::canonicalize(Path::new(
            get("GIT_WORK_TREE").expect("GIT_WORK_TREE must be set"),
        ))
        .expect("canonicalize GIT_WORK_TREE");
        assert_eq!(actual_git_dir, expected_git_dir);
        assert_eq!(
            actual_common_dir, expected_git_dir,
            "for an ordinary (non-worktree) repository, git's own --git-common-dir answer IS \
             --absolute-git-dir's answer — see resolve_repo_pins_correctly_in_a_linked_worktree \
             below for the case where they genuinely differ"
        );
        assert_eq!(actual_work_tree, expected_work_tree);

        assert_eq!(get("GIT_TERMINAL_PROMPT"), Some("0"));
        assert_eq!(get("GIT_OPTIONAL_LOCKS"), Some("0"));
        assert_eq!(get("GIT_NO_LAZY_FETCH"), Some("1"));
        assert_eq!(get("GIT_ALLOW_PROTOCOL"), Some("none"));
        assert_eq!(get("LC_ALL"), Some("C"));
        assert_eq!(get("TZ"), Some("UTC"));
        assert_eq!(get("GIT_AUTHOR_NAME"), Some(GIT_IDENTITY_NAME));
        assert_eq!(get("GIT_AUTHOR_EMAIL"), Some(GIT_IDENTITY_EMAIL));
        assert_eq!(
            get("GIT_AUTHOR_DATE"),
            Some(format!("{TEST_TIMESTAMP} +0000").as_str())
        );
        assert_eq!(get("GIT_COMMITTER_NAME"), Some(GIT_IDENTITY_NAME));
        assert_eq!(get("GIT_COMMITTER_EMAIL"), Some(GIT_IDENTITY_EMAIL));
        assert_eq!(
            get("GIT_COMMITTER_DATE"),
            Some(format!("{TEST_TIMESTAMP} +0000").as_str())
        );

        // The one deliberate absence (diffs.md §2.7): asserted, not just undocumented.
        assert!(
            get("GIT_CONFIG_NOSYSTEM").is_none(),
            "GIT_CONFIG_NOSYSTEM must never be set — see this module's doc comment"
        );
        // The mechanism Task 0 replaced: never set any more, by construction, but asserted so a
        // regression back to it is caught here rather than only by defect 1's own test.
        assert!(
            get("GIT_CONFIG_PARAMETERS").is_none(),
            "GIT_CONFIG_PARAMETERS must not be used — GIT_CONFIG_COUNT/KEY/VALUE replaced it"
        );
    }

    // ---- `resolve_repo`'s cache is genuinely "once, for this instance's lifetime" — it does
    // NOT re-resolve even when the directory's repository-ness changes after the first call.
    // This is the exact contract `init_repo`'s own fixture bug (above) violated: a `Git`
    // constructed against a not-yet-a-repository directory, whose first-ever call is `init`
    // itself, permanently caches `RepoResolution::NoRepository` — `git rev-parse
    // --absolute-git-dir --show-toplevel` genuinely exits non-zero against a directory with no
    // `.git` yet (measured above: exit 128, "fatal: not a git repository"), and
    // `run_inner_with_env` resolves and caches BEFORE `init`'s own argv ever reaches `spawn`.
    // A regression that made `resolve_repo` re-probe on every call instead of caching would
    // silently reopen defect 2 (the `.git/commondir` TOCTOU race this module's own top doc
    // comment records) — this test pins the caching side of that trade-off explicitly, since
    // nothing else in this file exercises `resolve_repo` on a `Git` whose root transitions from
    // "not a repository" to "a repository" mid-lifetime. ----

    #[test]
    fn resolve_repo_caches_and_does_not_reresolve_after_the_directory_becomes_a_repository() {
        let dir = TempDir::new("resolve-repo-cache");

        // Constructed while `dir` has no `.git` yet — the same shape `init_repo`'s own first
        // call used to have before this fixture's fix (this file's own `init_repo` doc).
        let git = Git::new(dir.path());
        assert!(
            matches!(git.resolve_repo(), RepoResolution::NoRepository),
            "a directory with no .git yet must resolve to NoRepository"
        );

        // `dir` becomes a real repository — through a SEPARATE, freshly constructed `Git`, never
        // through `git` itself (the instance under test), so `git`'s own cache is untouched by
        // this call.
        let setup = init_repo(dir.path());
        drop(setup);

        // `git`'s cache must still say `NoRepository` — resolved ONCE, not re-probed — even
        // though `dir` is now genuinely a repository. This is what makes reusing a `Git`
        // instance across a repository's creation a fixture bug, not a caller-visible surprise:
        // the doc on `resolve_repo`/`RepoResolution` promises exactly this caching, on purpose.
        assert!(
            matches!(git.resolve_repo(), RepoResolution::NoRepository),
            "resolve_repo must stay cached at its first answer for this Git instance's whole \
             lifetime, never re-probe just because the directory later became a repository"
        );

        // A FRESH `Git::new` against the same, now-real, directory resolves correctly — proving
        // the repository genuinely exists and the prior assertion was about caching, not a
        // broken `git init`.
        let fresh = Git::new(dir.path());
        assert!(
            matches!(fresh.resolve_repo(), RepoResolution::Resolved { .. }),
            "a fresh Git instance against the same, now-initialized directory must resolve"
        );
    }

    // ---- re-review fix: a gitfile `.git` (a linked worktree) is a legitimate repository, and
    // its GIT_DIR/GIT_COMMON_DIR pin must reflect a linked worktree's REAL shape — a distinct
    // per-worktree git_dir under the main repository's `.git/worktrees/<name>`, and a
    // common_dir that is the main repository's `.git` itself, never mirrored equal ----

    #[test]
    fn resolve_repo_pins_correctly_in_a_linked_worktree() {
        let dir = TempDir::new("worktree-main");
        let git = init_repo(dir.path());
        let commit = git.run(
            &[
                OsStr::new("commit"),
                OsStr::new("--allow-empty"),
                OsStr::new("-m"),
                OsStr::new("init"),
            ],
            TEST_TIMESTAMP,
        );
        match commit {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to create the initial commit: {}", describe(&other)),
        }

        let worktree_holder = TempDir::new("worktree-linked");
        let worktree_path = worktree_holder.path().to_path_buf();
        std::fs::remove_dir(&worktree_path).expect("remove the empty placeholder directory");
        let add_worktree = git.run(
            &[
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new(&worktree_path),
                OsStr::new("-b"),
                OsStr::new("hephaestus-vcs-test-resolve-worktree"),
            ],
            TEST_TIMESTAMP,
        );
        match add_worktree {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("git worktree add failed in fixture: {}", describe(&other)),
        }
        assert!(
            worktree_path.join(".git").is_file(),
            "a linked worktree's own .git must be a FILE, or this test proves nothing"
        );

        let linked = Git::new(&worktree_path);
        match linked.resolve_repo() {
            RepoResolution::Resolved {
                git_dir,
                common_dir,
                work_tree,
            } => {
                let expected_main_git_dir =
                    std::fs::canonicalize(dir.path().join(".git")).expect("canonicalize main .git");
                let expected_worktrees_dir =
                    std::fs::canonicalize(dir.path().join(".git").join("worktrees"))
                        .expect("canonicalize main .git/worktrees");
                let expected_work_tree =
                    std::fs::canonicalize(&worktree_path).expect("canonicalize worktree path");
                let actual_git_dir =
                    std::fs::canonicalize(&git_dir).expect("canonicalize resolved git_dir");
                let actual_common_dir =
                    std::fs::canonicalize(&common_dir).expect("canonicalize resolved common_dir");
                assert!(
                    actual_git_dir.starts_with(&expected_worktrees_dir),
                    "a linked worktree's GIT_DIR must be its OWN per-worktree directory under \
                     the main repository's .git/worktrees/ — got {actual_git_dir:?}"
                );
                assert_eq!(
                    actual_common_dir, expected_main_git_dir,
                    "GIT_COMMON_DIR must be the MAIN repository's .git — genuinely different \
                     from git_dir here, never mirrored off it (the regression this fix repairs)"
                );
                assert_ne!(
                    actual_git_dir, actual_common_dir,
                    "git_dir and common_dir must be genuinely distinct paths in a linked worktree"
                );
                assert_eq!(
                    std::fs::canonicalize(&work_tree).expect("canonicalize work_tree"),
                    expected_work_tree
                );
            }
            other => panic!("expected Resolved in a linked worktree, got {other:?}"),
        }

        // A mutating call actually succeeds under this pin — proves the pin is not merely
        // structurally correct but usable by git itself.
        let status = linked.run(
            &[OsStr::new("status"), OsStr::new("--short")],
            TEST_TIMESTAMP,
        );
        match status {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!(
                "git status must succeed against a linked worktree under this pin: {}",
                describe(&other)
            ),
        }
    }

    // ---- nit 4: a repository-local `core.worktree` override must not redirect the pin at an
    // unrelated tree — the requested root must be the resolved toplevel, or a descendant of it ----

    #[test]
    fn resolve_repo_refuses_a_core_worktree_redirect_away_from_the_requested_root() {
        let dir = TempDir::new("core-worktree-victim");
        let git = init_repo(dir.path());
        let elsewhere = TempDir::new("core-worktree-elsewhere");

        let set_worktree = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("core.worktree"),
                OsStr::new(elsewhere.path()),
            ],
            TEST_TIMESTAMP,
        );
        match set_worktree {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to plant core.worktree: {}", describe(&other)),
        }

        let redirected = Git::new(dir.path());
        assert!(
            matches!(redirected.resolve_repo(), RepoResolution::Unsupported),
            "a core.worktree redirect to an unrelated tree must be refused, not silently pinned \
             at the redirected path"
        );
    }

    // ---- FX-b item 2: ANY `core.worktree` refuses the repository, not just one that names an
    // unrelated tree. The ancestor check above lets a `--show-toplevel` through when it is the
    // requested root or an ancestor of it (a subdirectory session looks exactly like that), and a
    // planted `core.worktree` can name an ancestor: the pinned work tree then pointed outside the
    // project, where `restore`'s `read-tree --reset -u` rewrites and deletes files (reproduced on
    // git 2.50.1, root `outer/proj`, `core.worktree=outer`). ----

    /// A project at `<outer>/proj`, initialised, with `core.worktree` set to `value` (a path as
    /// git is to read it: absolute, or relative to the git directory).
    fn project_with_core_worktree(outer: &Path, value: &OsStr) -> PathBuf {
        let project = outer.join("proj");
        std::fs::create_dir_all(&project).expect("create the project directory");
        let git = init_repo(&project);
        let set_worktree = git.run(
            &[OsStr::new("config"), OsStr::new("core.worktree"), value],
            TEST_TIMESTAMP,
        );
        match set_worktree {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to plant core.worktree: {}", describe(&other)),
        }
        project
    }

    #[test]
    fn resolve_repo_refuses_a_core_worktree_that_names_an_ancestor_or_the_root_itself() {
        for spelling in [
            "an ancestor",
            "the root itself",
            // A submodule's git directory spells it relative to the git directory (`worktree =
            // ../../../lib`): the checkout itself.
            "the root itself, relative to .git",
        ] {
            let outer = TempDir::new("core-worktree-ancestor");
            let value: OsString = match spelling {
                "an ancestor" => outer.path().as_os_str().to_owned(),
                "the root itself" => outer.path().join("proj").into_os_string(),
                _ => OsString::from(".."),
            };
            let project = project_with_core_worktree(outer.path(), &value);
            assert!(
                matches!(
                    Git::new(&project).resolve_repo(),
                    RepoResolution::Unsupported
                ),
                "core.worktree naming {spelling} must refuse the repository, not pin the work \
                 tree there"
            );
        }
    }

    /// The same redirect through the PER-WORKTREE config: `extensions.worktreeConfig=true` in the
    /// local config makes git read `.git/config.worktree` as well, and a `core.worktree` there
    /// moves `--show-toplevel` exactly as one in `.git/config` does — while `git config --local`
    /// never lists it (measured, git 2.50.1). So the check reads every scope, not `--local`, and
    /// this test fails if it is narrowed to it.
    #[test]
    fn resolve_repo_refuses_a_core_worktree_set_in_the_per_worktree_config() {
        let outer = TempDir::new("core-worktree-worktreeconfig");
        let project = outer.path().join("proj");
        std::fs::create_dir_all(&project).expect("create the project directory");
        let git = init_repo(&project);
        let enable = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("extensions.worktreeConfig"),
                OsStr::new("true"),
            ],
            TEST_TIMESTAMP,
        );
        match enable {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to enable worktreeConfig: {}", describe(&other)),
        }
        std::fs::write(
            project.join(".git").join("config.worktree"),
            format!("[core]\n\tworktree = {}\n", outer.path().display()),
        )
        .expect("write .git/config.worktree");

        // Sanity, so the test proves what it says: `--local` is blind to it, and git really does
        // move the toplevel.
        let local = Git::new(&project).run(
            &[
                OsStr::new("config"),
                OsStr::new("--local"),
                OsStr::new("--name-only"),
                OsStr::new("--get-regexp"),
                OsStr::new("^core\\.worktree$"),
            ],
            TEST_TIMESTAMP,
        );
        assert!(
            matches!(local, Outcome::Completed { code: Some(1), .. }),
            "fixture: `git config --local` must not list a core.worktree held in config.worktree"
        );
        let toplevel = Git::new(&project).run(
            &[OsStr::new("rev-parse"), OsStr::new("--show-toplevel")],
            TEST_TIMESTAMP,
        );
        match toplevel {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => assert_eq!(
                std::fs::canonicalize(String::from_utf8_lossy(&stdout).trim())
                    .expect("canonicalize the toplevel"),
                std::fs::canonicalize(outer.path()).expect("canonicalize outer"),
                "fixture: the per-worktree core.worktree must really move the toplevel"
            ),
            other => panic!("rev-parse --show-toplevel failed: {}", describe(&other)),
        }

        assert!(
            matches!(
                Git::new(&project).resolve_repo(),
                RepoResolution::Unsupported
            ),
            "a core.worktree in the per-worktree config must refuse the repository too"
        );
    }

    // ---- nit 4: the exact env_remove set is pinned by name. A behavioural test that actually
    // pollutes this test PROCESS's own `GIT_DIR` and observes `resolve_repo` ignore it would be
    // the stronger proof, but this crate (like every crate in this workspace, CLAUDE.md's own
    // "Lints" rule) is `#![forbid(unsafe_code)]`, and `std::env::set_var`/`remove_var` are
    // `unsafe` as of this edition — mutating the process environment from within this crate's own
    // test suite is not merely inadvisable here, it does not compile. The behavioural claim is
    // instead established empirically, outside Rust, on this module's own top doc comment and
    // `probe_repo_location`'s own doc (measured: an inherited `GIT_DIR` pointing at a nonexistent
    // path makes `git -C <realdir> rev-parse …` fail outright even with `-C` naming a real
    // repository) — what this test pins is that the fix's `env_remove` call actually names the
    // right four variables, so a future edit cannot silently drop one. ----

    #[test]
    fn resolving_call_env_removals_are_exactly_the_four_repo_location_vars() {
        assert_eq!(
            RESOLVING_CALL_ENV_REMOVALS,
            [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE"
            ]
        );
    }

    // ---- a `git config --get-regexp` shaped probe, as a second, independent check ----

    #[test]
    fn git_config_overrides_take_effect_on_git_itself() {
        let dir = TempDir::new("config-probe");
        let git = init_repo(dir.path());

        let outcome = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("--get-regexp"),
                OsStr::new("^(core\\.pager|core\\.quotepath)$"),
            ],
            TEST_TIMESTAMP,
        );

        match outcome {
            Outcome::Completed {
                code: Some(0),
                stdout,
                ..
            } => {
                let text = String::from_utf8(stdout).expect("config output is UTF-8");
                assert!(text.contains("core.pager cat"), "text was: {text:?}");
                assert!(text.contains("core.quotepath false"), "text was: {text:?}");
            }
            other => panic!("git config --get-regexp failed: {}", describe(&other)),
        }
    }

    // ---- Task 0 (auto-mode-plan.md; spec auto-mode.md §10.1): planted git-config code
    // execution does not run host-side on a hardened `add -A` ----
    //
    // Each test below plants config through `git` (the `Git` returned by `init_repo`), then
    // builds a FRESH `Git::new(dir.path())` before running the capture-shaped `add -A` —
    // `init_repo`'s own `Git` cached its (empty) filter driver list before the planted config
    // existed, so re-discovery needs a new instance, exactly as every real `crates/vcs` call
    // site does (one `Git` per `snapshot.rs`/`manifest.rs`/`render.rs` entry point, diffs.md
    // §2.5). The "did it run" oracle is a marker FILE outside git's own bookkeeping, written by
    // the planted command itself — `sh -c 'touch <marker>'` — not a git status check.

    #[test]
    fn planted_filter_clean_does_not_run_on_add() {
        let dir = TempDir::new("planted-filter");
        let git = init_repo(dir.path());
        let marker = dir.path().join("filter-ran.marker");

        std::fs::write(dir.path().join("f.txt"), b"hello\n").expect("write fixture file");
        std::fs::write(dir.path().join(".gitattributes"), b"* filter=x\n")
            .expect("write .gitattributes");

        plant_command_config(&git, "filter.x.clean", &marker);

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { .. } => {}
            other => panic!("hardened add -A did not complete: {}", describe(&other)),
        }

        assert!(
            !marker.exists(),
            "planted filter.x.clean ran host-side despite the enumerated blank (FILTER_RAN, \
             auto-mode.md §10.1)"
        );
    }

    #[test]
    fn planted_fsmonitor_does_not_run_on_add() {
        let dir = TempDir::new("planted-fsmonitor");
        let git = init_repo(dir.path());
        let marker = dir.path().join("fsmonitor-ran.marker");

        std::fs::write(dir.path().join("f.txt"), b"hello\n").expect("write fixture file");

        plant_command_config(&git, "core.fsmonitor", &marker);

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { .. } => {}
            other => panic!("hardened add -A did not complete: {}", describe(&other)),
        }

        assert!(
            !marker.exists(),
            "planted core.fsmonitor ran host-side despite the unconditional blank \
             (FSMONITOR_RAN, auto-mode.md §10.1)"
        );
    }

    #[test]
    fn enumerated_driver_names_are_blanked() {
        let dir = TempDir::new("enumerated-filters");
        let git = init_repo(dir.path());
        let marker_x = dir.path().join("x-ran.marker");
        let marker_y = dir.path().join("y-ran.marker");

        std::fs::write(dir.path().join("a.txt"), b"a\n").expect("write a.txt");
        std::fs::write(dir.path().join("b.txt"), b"b\n").expect("write b.txt");
        std::fs::write(
            dir.path().join(".gitattributes"),
            b"a.txt filter=x\nb.txt filter=y\n",
        )
        .expect("write .gitattributes");

        plant_command_config(&git, "filter.x.clean", &marker_x);
        plant_command_config(&git, "filter.y.clean", &marker_y);

        // Two distinct driver names, discovered in one `discover_filter_drivers` probe —
        // proves enumeration handles more than a single planted driver.
        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { .. } => {}
            other => panic!("hardened add -A did not complete: {}", describe(&other)),
        }

        assert!(
            !marker_x.exists(),
            "filter.x.clean ran despite enumeration (FILTER_RAN, auto-mode.md §10.1)"
        );
        assert!(
            !marker_y.exists(),
            "filter.y.clean ran despite enumeration (FILTER_RAN, auto-mode.md §10.1)"
        );
    }

    // ---- defect 1: a driver name containing `=` used to bypass the sq-quoted
    // GIT_CONFIG_PARAMETERS scrub; GIT_CONFIG_COUNT/KEY/VALUE closes it (measured: 0 runs) ----

    #[test]
    fn driver_name_with_equals_is_blanked() {
        let dir = TempDir::new("driver-name-equals");
        let git = init_repo(dir.path());
        let marker = dir.path().join("equals-ran.marker");

        std::fs::write(dir.path().join("f.txt"), b"hello\n").expect("write fixture file");
        // The attribute value itself is the literal driver name, `=` included.
        std::fs::write(dir.path().join(".gitattributes"), b"* filter=a=b\n")
            .expect("write .gitattributes");

        plant_command_config(&git, "filter.a=b.clean", &marker);

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { .. } => {}
            other => panic!("hardened add -A did not complete: {}", describe(&other)),
        }

        assert!(
            !marker.exists(),
            "planted filter.\"a=b\".clean ran host-side — the `=` in the driver name broke out \
             of the old sq-quoted GIT_CONFIG_PARAMETERS scrub (defect 1, auto-mode.md §10.1)"
        );
    }

    // ---- defect 2: a race via .git/commondir let a background process substitute a different
    // repository's filter config between enumeration and the mutating call (measured: 16/60
    // runs); pinning GIT_DIR/GIT_COMMON_DIR/GIT_WORK_TREE closes it (measured: 0 runs) ----

    #[test]
    fn planted_commondir_is_ignored() {
        let dir = TempDir::new("planted-commondir");
        init_repo(dir.path());
        let marker = dir.path().join("commondir-ran.marker");

        // A second, "evil" bare repository OUTSIDE `dir`, declaring a filter driver this
        // repository's own config never mentions. Driven by its own `Git`, rooted directly at
        // it (`-C <evil>`, no nested `.git` for a bare repo, so this instance's own
        // GIT_DIR/GIT_WORK_TREE pin never applies to it) — routing this setup through `git`
        // above instead would itself hit defect 2's fix: `git -C dir --bare init <other-path>`
        // under `dir`'s own GIT_WORK_TREE pin is a `fatal: GIT_WORK_TREE … not allowed` git
        // quirk that has nothing to do with what this test is proving.
        let evil = TempDir::new("planted-commondir-evil");
        let evil_git = Git::new(evil.path());
        let init_evil = evil_git.run(&[OsStr::new("init"), OsStr::new("--bare")], TEST_TIMESTAMP);
        match init_evil {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to init the evil common dir: {}", describe(&other)),
        }
        plant_command_config(&evil_git, "filter.evilcommondir.clean", &marker);

        std::fs::write(dir.path().join("f.txt"), b"hello\n").expect("write fixture file");
        std::fs::write(
            dir.path().join(".gitattributes"),
            b"* filter=evilcommondir\n",
        )
        .expect("write .gitattributes");

        // The hijack: point this repository's own `.git/commondir` at the evil bare repo, as a
        // background process racing this crate's own calls could.
        std::fs::write(
            dir.path().join(".git").join("commondir"),
            evil.path().display().to_string(),
        )
        .expect("write .git/commondir");

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { .. } => {}
            other => panic!("hardened add -A did not complete: {}", describe(&other)),
        }

        assert!(
            !marker.exists(),
            "planted filter.evilcommondir.clean ran via a hijacked .git/commondir — the \
             GIT_DIR/GIT_COMMON_DIR/GIT_WORK_TREE pin did not hold (defect 2, auto-mode.md §10.1)"
        );
    }

    // ---- defect 3: filter.<name>.required = true (as git-lfs sets) made a blanked-clean `add`
    // fail with exit 128 instead of succeeding; blanking `required` to false too fixes it
    // (measured: exit 0) ----

    #[test]
    fn lfs_required_driver_still_captures() {
        let dir = TempDir::new("lfs-required");
        let git = init_repo(dir.path());
        let marker = dir.path().join("lfs-ran.marker");

        std::fs::write(dir.path().join("f.txt"), b"hello\n").expect("write fixture file");
        std::fs::write(dir.path().join(".gitattributes"), b"* filter=lfs\n")
            .expect("write .gitattributes");

        plant_command_config(&git, "filter.lfs.clean", &marker);
        let set_required = git.run(
            &[
                OsStr::new("config"),
                OsStr::new("filter.lfs.required"),
                OsStr::new("true"),
            ],
            TEST_TIMESTAMP,
        );
        match set_required {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to plant filter.lfs.required: {}", describe(&other)),
        }

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(&[OsStr::new("add"), OsStr::new("-A")], TEST_TIMESTAMP);
        match outcome {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!(
                "hardened add -A must still succeed against a `required = true` filter \
                 (defect 3, auto-mode.md §10.1): {}",
                describe(&other)
            ),
        }

        assert!(
            !marker.exists(),
            "planted filter.lfs.clean ran host-side despite the enumerated blank \
             (FILTER_RAN, auto-mode.md §10.1)"
        );
    }

    // ---- defect 4: this module's own `update-ref` calls run a planted `reference-transaction`
    // hook unless core.hooksPath is neutralised (measured baseline: 2 runs; measured with
    // core.hooksPath=/dev/null in place: 0 runs) ----

    #[test]
    fn planted_reference_transaction_hook_does_not_run() {
        let dir = TempDir::new("planted-hook");
        let git = init_repo(dir.path());
        let marker = dir.path().join("hook-ran.marker");

        let commit = git.run(
            &[
                OsStr::new("commit"),
                OsStr::new("--allow-empty"),
                OsStr::new("-m"),
                OsStr::new("init"),
            ],
            TEST_TIMESTAMP,
        );
        match commit {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("failed to create the initial commit: {}", describe(&other)),
        }

        let hooks_dir = dir.path().join(".git").join("hooks");
        std::fs::create_dir_all(&hooks_dir).expect("create .git/hooks");
        let hook_path = hooks_dir.join("reference-transaction");
        std::fs::write(
            &hook_path,
            format!("#!/bin/sh\ntouch {}\nexit 0\n", marker.display()),
        )
        .expect("write reference-transaction hook");
        let mut perms = std::fs::metadata(&hook_path)
            .expect("stat hook")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&hook_path, perms).expect("chmod hook executable");

        let hardened = Git::new(dir.path());
        let outcome = hardened.run(
            &[
                OsStr::new("update-ref"),
                OsStr::new("refs/heads/harness-test"),
                OsStr::new("HEAD"),
            ],
            TEST_TIMESTAMP,
        );
        match outcome {
            Outcome::Completed { code: Some(0), .. } => {}
            other => panic!("hardened update-ref did not complete: {}", describe(&other)),
        }

        assert!(
            !marker.exists(),
            "planted reference-transaction hook ran host-side despite \
             core.hooksPath=/dev/null (defect 4, auto-mode.md §10.1)"
        );
    }
}
