# Implementation Plan — `hephaestus-sandbox`

Executable by implementer subagents working test-first. Five tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/sandbox-crate.md](../design/sandbox-crate.md). Parent decisions:
[docs/design.md](../design.md) 2.6, 2.5, 4.2, 4.3. Hard rules:
[AGENTS.md](../../AGENTS.md). Prior art: `reports/codex.md`, `reports/deepseek-harness.md`.

This crate has **no upstream crate dependency**, so it can be built entirely in parallel with
`core`, `tools`, and `providers`. Nothing here blocks on them and nothing here unblocks them
except by existing.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited — preconditions, not suggestions

1. **Zero internal dependencies, forever.** `crates/sandbox/Cargo.toml` names no
   `hephaestus-*` crate. `ALLOWED["sandbox"]` is the empty set and this plan does not edit it.
   If a task feels like it needs `events` (to log a label, say), that is the seam being crossed
   in the wrong direction — `core` composes, this crate computes (spec §1).
2. **Zero external dependencies.** `EXTERNAL["sandbox"]` is `set()` today and stays that way.
   The entire mechanism is a generated `String` and a `Vec<String>` argv; `std` covers it. An
   unlisted dependency is a plan defect to report, never a constraint to reinterpret —
   EXTERNAL-map discipline (AGENTS.md) means the map is edited deliberately in the same change
   or not at all, and no task here edits it.
3. **This crate never spawns a process outside `#[cfg(test)]`.** No `std::process::Command` in
   `src/`. `confine` is pure; the only spawns in the crate are the layer-2 tests in Task 5.
4. **This crate performs no filesystem IO except `canonicalize` in `SandboxPolicy::new`.** No
   temp files, no profile written to disk, no reads. The one exception is named because
   spec §3.1 forces it and the alternative is a correctness bug.
5. **Constants cite their motivation** (AGENTS.md). `SANDBOX_EXEC`, the `/dev` carve-out list,
   and the caveat set each carry a comment naming the concrete measurement or incident behind
   them. "No unexplained magic numbers" applies to magic strings too.
6. **No stubs for unimplemented backends** (spec §6). No `landlock.rs`, no `todo!()`, no trait
   with one implementor. An unimplemented platform is an `Enforcement::Unenforced` value, not a
   function that returns its input unchanged under a security-sounding name.

### Honesty rules specific to this crate

7. **There is no way to obtain the argv without the label.** `ConfinedCommand` exposes
   `into_parts() -> (Vec<String>, Enforcement)` and no accessor returning the argv alone. Adding
   one — even "just for tests" — defeats the crate's reason to exist (spec §5.3).
7a. **The rule binds every path to a spawnable argv, not just `ConfinedCommand`'s accessors.**
   A free function that builds an argv is the same hole with a different name, so
   `seatbelt_argv` is `pub(crate)` and is **not** re-exported (spec §5.3). The test for a new
   public item is not "is it harmful in isolation" but "can a caller reach a spawnable argv
   through it without an `Enforcement` in the same expression". `seatbelt_profile` passes that
   test — a profile is an inert `String`, and rendering one for a policy without confining
   anything is a legitimate thing for `core` to want (config introspection, design.md 4.1).
8. **No path is ever interpolated into profile text.** Writable roots reach `sandbox-exec`
   exclusively as `-D KEY=value`. There is no escaping function in this crate, and adding one
   means the design was violated somewhere upstream of it (spec §4.3).
9. **`SandboxPolicy` has no "off" variant and `confine` has no bypass** (spec §2.1). Running
   unconfined is `core` not calling this crate.
10. **Every honesty type is `#[non_exhaustive]`.** `Enforcement`, `Backend`, `Caveat`,
    `Unenforced`, `Network`, `Reads`, `PolicyError`. Downstream `match`es must keep compiling
    when a caveat is added; a caveat that cannot be added without breaking the world will not
    be added, and that is the failure mode.
10a. **Every `Enforcement` variant that *claims* enforcement is additionally
    `#[non_exhaustive]` at the variant level** — `Full` and `Partial`, not `Unenforced`.
    Type-level `#[non_exhaustive]` blocks exhaustive matching but **not** construction
    (RFC 2008), and `Backend` is public, so without this a downstream crate can write
    `Enforcement::Full { backend: MacosSeatbelt }` and log a label this design says nothing may
    honestly produce. Verified on the workspace toolchain: variant-level `#[non_exhaustive]`
    makes downstream construction an `E0639`, leaves in-crate construction working, and
    composes with the type-level attribute (downstream `match` still needs its wildcard).
    Rationale and the deliberate `Unenforced` asymmetry: spec §5.5.

### Engineering conventions

11. **Test-first.** Write the failing test, watch it fail, then implement. Unit tests live
    inline as `#[cfg(test)] mod tests`; only Task 5's real-`sandbox-exec` suite lives in
    `crates/sandbox/tests/`.
12. **Crate-level lints in `lib.rs`:** `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`.
13. **Rust edition 2024**, `cargo fmt` default style. Deterministic output everywhere: no
    `HashMap`/`HashSet` anywhere near profile or argv generation — roots are a sorted `Vec`.
14. **Platform gating is `cfg(target_os = "macos")` and appears in exactly two places in
    non-test code**: the backend arm in `lib.rs` (Task 4) and the `#![cfg(...)]` at the top of
    the Task 5 test file. Tests asserting a platform-specific *outcome* carry their own gate
    (Task 4 tests 3, 3b, 5, 6) — but a gated test must have a counterpart asserting the other
    platform's behaviour, never a silent skip. Profile generation is **not** gated at all — it
    is a pure string function and its tests run everywhere (spec §8).

    **This constraint stands unamended**, and a `cfg_attr(not(target_os = "macos"), allow(…))`
    was declined rather than sanctioned as a third site (spec §5.6). Recorded because the
    dead-code problem it would have solved is real and the next person to hit it will reach for
    exactly that: the fix is to give the item an unconditional consumer, not to gate the lint.
15. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-sandbox
    python3 scripts/check_boundaries.py
    ```
    Task 5 additionally runs `cargo test -p hephaestus-sandbox --test seatbelt_enforcement` on
    macOS and must show a non-zero test count there (a suite that silently compiles to nothing
    is the same failure as a sandbox that silently confines nothing).
16. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan bug — report it rather than inventing the type.

---

## Task 1: `policy.rs` — the vocabulary

**Files:** `crates/sandbox/src/policy.rs` (new), `crates/sandbox/src/lib.rs` (edit: lints,
`mod`, re-exports).

**Depends on:** nothing.

### Goal

The type that says what a sandbox can be asked for — and, just as importantly, what it cannot.
Everything fallible about this crate lives here so `confine` can be total (spec §2).

### API — verbatim

```rust
use std::path::{Path, PathBuf};

/// What a confined command may write, and an explicit statement of everything this
/// vocabulary does not cover.
///
/// Deny-by-default for writes: a path not under one of `writable_roots` is not writable.
/// Reads and network are **not** covered — see [`Reads`] and [`Network`], which are markers
/// rather than settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    /// Canonical, absolute, sorted, de-duplicated, non-nested. Private because those
    /// invariants are established in `new` and must not be edited away.
    writable_roots: Vec<WritableRoot>,
    /// Not a setting. See [`Network`].
    pub network: Network,
    /// Not a setting. See [`Reads`].
    pub reads: Reads,
}

impl SandboxPolicy {
    /// Writes are permitted under these roots and nowhere else.
    ///
    /// Every root is canonicalized. This is not tidiness: on macOS `/tmp` is a symlink to
    /// `/private/tmp`, and Seatbelt matches the *resolved* path being written against the
    /// *literal* text of a `subpath` filter — so an unresolved root matches nothing at all,
    /// including itself (spec §3.1).
    pub fn new(writable_roots: impl IntoIterator<Item = PathBuf>) -> Result<Self, PolicyError>;

    /// No writable roots: every file write is denied. Identical to `new([])`, named because
    /// "read only" is the intent and an empty vector does not say so.
    pub fn read_only() -> Self;

    /// The normalized roots, in the order they appear in a generated profile.
    pub fn writable_roots(&self) -> &[WritableRoot];
}

/// A canonical, absolute directory under which writes are permitted.
///
/// Constructible only through [`SandboxPolicy::new`], so a value of this type is a promise
/// that canonicalization happened.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WritableRoot(PathBuf);

impl WritableRoot {
    pub fn as_path(&self) -> &Path;
}

/// What this policy says about the network. One variant, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Network {
    /// v1 does not control the network. A confined command may open any socket the invoking
    /// user may open. This is not a default that can be changed — it is the boundary of what
    /// the sandbox vocabulary covers (docs/design.md 2.6, spec §3.4).
    Uncontrolled,
}

/// What this policy says about reads. One variant, deliberately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Reads {
    /// v1 does not restrict reads at all. Every file the invoking user can read, the confined
    /// command can read — including credentials, SSH keys, and shell history (spec §3.3).
    Unrestricted,
}

/// Why a policy could not be built. Carries `io::ErrorKind` rather than `io::Error` so the
/// type stays `Clone + PartialEq` and a test can compare it without contortion.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PolicyError {
    /// A relative root is accepted by `sandbox-exec` without complaint and matches nothing.
    /// Checked explicitly, before canonicalization, because canonicalizing it against the
    /// process cwd would produce a different wrong answer rather than an error.
    RootNotAbsolute { root: PathBuf },
    /// `canonicalize` failed — the root does not exist, or a component is not a directory.
    RootUnresolvable { root: PathBuf, kind: std::io::ErrorKind },
}

impl std::fmt::Display for PolicyError { /* … */ }
impl std::error::Error for PolicyError {}
```

### Normalization, in order

`new` performs exactly these steps, in this order:

1. For each root: reject with `RootNotAbsolute` unless `Path::is_absolute`.
2. `std::fs::canonicalize`; on error, `RootUnresolvable { kind: e.kind() }`.
3. Sort (`Ord` on `PathBuf`), then `dedup`.
4. Drop any root that `starts_with` an earlier retained root. Because step 3 sorted them, a
   parent always precedes its children, so one forward pass suffices.

Steps 3 and 4 are what make profile generation deterministic (Task 2 pins full-text equality)
and what stop a nested root from emitting a rule granting nothing new. Both are observable, so
both are tested rather than assumed.

`read_only()` is infallible: `SandboxPolicy { writable_roots: Vec::new(), network:
Network::Uncontrolled, reads: Reads::Unrestricted }`.

### Tests

All inline in `policy.rs`. Use a helper that creates a unique directory under
`std::env::temp_dir()` (process id + an atomic counter, following the `temp_db_path` precedent
in `server`) and removes it on drop.

1. `relative_root_is_rejected` — `new(["relative/dir"])` → `RootNotAbsolute`. Assert the
   variant, not just `is_err`.
2. `missing_root_is_rejected` — an absolute path that does not exist → `RootUnresolvable` with
   `kind == std::io::ErrorKind::NotFound`.
3. `root_is_canonicalized` — create a real directory, create a symlink to it, build a policy
   from the **symlink** path, and assert `writable_roots()[0].as_path()` equals the
   canonicalized target, not the symlink. **This is the test that would have caught the
   silently-empty sandbox** (spec §3.1); it needs no `sandbox-exec` and runs on any platform
   with symlinks.
4. `roots_are_sorted_and_deduplicated` — pass `[b, a, b]` (all real) → exactly `[a, b]`.
5. `nested_root_is_dropped` — pass a directory and a subdirectory of it, in both orders → only
   the parent survives, both times.
6. `read_only_has_no_roots` — `read_only().writable_roots().is_empty()`.
7. `markers_are_fixed` — every constructor yields `Network::Uncontrolled` and
   `Reads::Unrestricted`. Trivial today; it fails loudly the day someone adds a second variant
   and wires it up without deciding to.
8. `policy_error_is_comparable` — two `PolicyError`s from the same bad input are `==`. Pins the
   `ErrorKind`-not-`Error` decision against a future "simplification".

### Acceptance criteria

- `writable_roots` is private; the only way to get a `WritableRoot` is through `new`.
- `SandboxPolicy` has **no** field or variant meaning "no sandbox", and no `readable_roots`
  field (Global Constraints 9, spec §3.3).
- `Network` and `Reads` each have exactly one variant and are `#[non_exhaustive]`.
- Test 3 present and passing — it is the one that justifies the whole canonicalization step.
- No `std::process` anywhere; the only IO is `canonicalize`.
- `cargo test -p hephaestus-sandbox` green; `python3 scripts/check_boundaries.py` green.

---

## Task 2: `honesty.rs` — the label

**Files:** `crates/sandbox/src/honesty.rs` (new), `crates/sandbox/src/lib.rs` (edit: `mod`,
re-exports).

**Depends on:** Task 1 (for the marker types named in `Display`).

### Goal

The reported fact, per invocation, that answers "was this actually sandboxed, and how
completely?" — plus the one-line rendering `core` logs and may hand to the model.

### API — verbatim

```rust
/// What confining a command actually achieved. A **reported fact**, never a configured
/// claim (`reports/deepseek-harness.md`).
#[must_use = "the enforcement label is the honest answer to `was this actually sandboxed?`; \
              discarding it is the failure mode this type exists to prevent"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Enforcement {
    /// The backend enforces every rule the policy expresses, with no known gap.
    ///
    /// **No v1 backend returns this.** It is kept in the vocabulary because it is the state a
    /// future backend earns by closing its last caveat; `no_backend_reports_full` (Task 4)
    /// pins that nothing constructs it today, and the variant-level `non_exhaustive` below
    /// stops anything downstream from forging one (Global Constraint 10a, spec §5.5).
    #[non_exhaustive]
    Full { backend: Backend },
    /// The backend enforces the policy with known, enumerated gaps.
    ///
    /// Variant-level `non_exhaustive` for the same reason: a downstream
    /// `Partial { backend, caveats: &[] }` is a quieter forgery of the same kind, claiming
    /// better enforcement than any backend delivers.
    #[non_exhaustive]
    Partial { backend: Backend, caveats: &'static [Caveat] },
    /// Nothing was confined. The command runs exactly as it would have unconfined.
    ///
    /// **No variant-level attribute, deliberately** (spec §5.5): forging a disclaimer can only
    /// under-claim, and `core` needs to construct one to test its unenforced path from a macOS
    /// machine where `confine` will never produce it.
    Unenforced { reason: Unenforced },
}

impl Enforcement {
    /// False for `Unenforced` only. `Partial` is enforcement — with holes.
    pub fn is_enforced(self) -> bool;
    pub fn backend(self) -> Option<Backend>;
    /// Empty for `Full` and `Unenforced`.
    pub fn caveats(self) -> &'static [Caveat];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Backend {
    /// `/usr/bin/sandbox-exec` with a generated profile (spec §4).
    MacosSeatbelt,
}

impl Backend {
    /// Stable identifier for logs and labels: `"macos-seatbelt"`.
    pub fn id(self) -> &'static str;

    /// This backend's known enforcement gaps, independent of any invocation — askable
    /// without confining anything. Distinct from `Enforcement::caveats()`, which reports
    /// what a *particular* invocation had (empty for `Full` and `Unenforced`).
    ///
    /// **A backend may report `Full` only when this is empty** (spec §5.6). Added in Task 5
    /// Step 0; it is also what gives `MACOS_SEATBELT_CAVEATS` a consumer on every platform.
    pub fn caveats(self) -> &'static [Caveat];
}

/// A known, reproducible gap in a backend's enforcement of the policy as written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Caveat {
    /// A hard link inside a writable root, pointing at a file outside every writable root, is
    /// writable through the in-root path. Seatbelt filters on the path presented and a hard
    /// link is a second legitimate name for the same inode. Measured on macOS 26.5.2;
    /// `hard_link_out_of_root_is_not_blocked` (Task 5) is the reproduction. Symlinks are
    /// **not** affected — Seatbelt resolves those before matching (spec §5.2).
    HardLinkTraversal,
}

impl Caveat {
    /// The clause this caveat contributes to a label, e.g.
    /// `"hard links out of a writable root are not blocked"`.
    pub fn reason(self) -> &'static str;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Unenforced {
    /// No backend is implemented for this platform. `os` is `std::env::consts::OS`.
    UnsupportedPlatform { os: &'static str },
}

impl Unenforced {
    /// e.g. `"no sandbox backend is implemented for this platform; the command ran with the
    /// full authority of the invoking user"`.
    pub fn reason(self) -> &'static str;
}

/// The caveat set of the macOS Seatbelt backend. `&'static` because the set is a property of
/// the backend, not of the invocation — fixed at compile time, so `Enforcement` stays `Copy`.
pub(crate) const MACOS_SEATBELT_CAVEATS: &[Caveat] = &[Caveat::HardLinkTraversal];
```

### The rendering

`Display for Enforcement` composes, in this fixed order:

```
<level> (<backend id or os>): reads unrestricted; network uncontrolled[; <caveat reason>…|; <unenforced reason>]
```

The **policy clause** (the writable-root count) is deliberately *not* here — `Enforcement` does
not carry it. Two options were weighed; take the second:

| Option | Verdict |
|---|---|
| Give `Enforcement` a `writable_root_count: usize` | **Rejected.** It is a policy fact, not an enforcement fact, and putting it here means every future backend must remember to populate it correctly or the label lies about something it does not know. |
| **`Display` omits the root count; `ConfinedCommand::label()` (Task 4) appends it** | **Chosen.** `Display for Enforcement` renders everything it actually knows and stays the single composer; Task 4 appends one clause to the *end* of its output. Task 4 must not splice into the middle of it — that would couple `label()` to `Display`'s internal punctuation, which breaks silently the day a clause is added. |

So `Display for Enforcement` produces exactly:

```
partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links out of a writable root are not blocked
```
```
unenforced (linux): reads unrestricted; network uncontrolled; no sandbox backend is implemented for this platform; the command ran with the full authority of the invoking user
```

`reads unrestricted; network uncontrolled` appears in **every** line including `unenforced`,
so a reader who never opens the spec still learns the vocabulary's shape from the label (spec
§5.4). It is a hard-coded clause, correct because `Reads` and `Network` each have one variant;
when either gains a second, the compiler will not catch this string — so the clause carries a
comment saying so, and `markers_are_fixed` (Task 1 test 7) is the tripwire.

> **Amendment (post-implementation).** An earlier draft of this section printed the
> `unenforced` example *without* the vocabulary clause, contradicting both the prose rule above
> and Test 3 below. The implementer resolved it in favour of prose + Test 3 and was right: an
> unenforced label is the one that most needs to state what was never covered, and it is what
> every non-macOS host gets by default. The example above is now the shipped string. Spec §5.4
> and §9 carry the same correction.

### Tests

Inline in `honesty.rs`.

1. `partial_label_names_every_caveat` — `Enforcement::Partial { backend: MacosSeatbelt,
   caveats: MACOS_SEATBELT_CAVEATS }.to_string()` equals the exact string above.
2. `unenforced_label_names_the_platform_and_the_consequence` — exact string for
   `UnsupportedPlatform { os: "linux" }`.
3. `every_label_states_the_vocabulary` — for **each** of `Full`, `Partial`, `Unenforced`, the
   rendered string contains both `"reads unrestricted"` and `"network uncontrolled"`. A table
   test, so a new variant added without a clause fails here rather than shipping a label that
   quietly drops the vocabulary.
4. `every_caveat_has_a_nonempty_reason` — iterate a hand-maintained `const ALL: &[Caveat]` and
   assert each `reason()` is non-empty and does not contain `';'` (it is spliced into a
   `;`-separated line). The hand-maintained list is itself checked by test 5.
5. `caveat_list_is_complete` — `match` exhaustively over `Caveat` inside the test, one arm per
   variant, asserting `ALL.contains(&v)`. This is how a `#[non_exhaustive]` enum still gets a
   compile-time completeness check *within its own crate*: adding a variant breaks this match.
   Same shape for `Unenforced`.
6. `is_enforced_is_false_only_for_unenforced` — all three variants.
7. `enforcement_is_copy_and_eq` — a compile-check plus equality of two identically built
   `Partial`s; pins the `&'static [Caveat]` decision against someone switching to `Vec`.

### Acceptance criteria

- `Enforcement` is `#[must_use]` with the message above, `Copy`, and `#[non_exhaustive]`.
- `Full` exists and **nothing in `src/` constructs it** (grep `Enforcement::Full` → matches in
  the type definition and tests only; Task 4 adds the runtime pin).
- Test 3 present: the vocabulary clause is in every label including `unenforced`.
- Tests 5's exhaustive `match` present for both `Caveat` and `Unenforced`.
- `cargo test -p hephaestus-sandbox` green; `python3 scripts/check_boundaries.py` green.

---

## Task 3: `seatbelt.rs` — profile generation, platform-independently

**Files:** `crates/sandbox/src/seatbelt.rs` (new), `crates/sandbox/src/lib.rs` (edit: `mod`,
re-exports), `crates/sandbox/src/honesty.rs` (Step 0 only — three small edits, listed below).

**Depends on:** Task 1. Step 0 additionally touches Task 2's file; do it first, in the same
commit, so `honesty.rs` is not left contradicting the spec while Task 4 is written against it.

### Step 0 — three corrections to `honesty.rs` carried over from the Task 2 review

Each is small and each is a defect that would otherwise mislead the Task 4 implementer, who
will read `honesty.rs` before reading this plan.

1. **Add `#[non_exhaustive]` to the `Full` and `Partial` variants** (Global Constraint 10a,
   spec §5.5). Two attribute lines plus the doc notes in this task's Task 2 API sketch above.
   `Unenforced` is left alone — that asymmetry is the ruling, not an oversight, and its doc
   comment must say so or a later reader will "fix" it.
2. **Fix the `Display` doc comment at `honesty.rs:70`.** It currently reads
   "`ConfinedCommand::label()` (Task 4) splices it in from the policy" — which instructs the
   Task 4 implementer to do the one thing the append-never-splice ruling forbids (spec §5.4).
   Replace "splices it in from the policy" with "appends it, from the policy — never splicing
   into the middle of this output". One line; the contradiction is the whole cost of leaving it.
3. **Leave `#[allow(dead_code)]` on `MACOS_SEATBELT_CAVEATS` in place for now**, and extend its
   comment with `Task 4 removes this attribute when confine consumes the constant.` It is
   genuinely dead until Task 4 exists, so removing it here breaks the build; recording the
   obligation where the attribute lives is what stops it outliving its reason. Task 4's
   acceptance criteria carry the matching requirement.

**Step 0 tests:** no new test is required for item 1 — a downstream forgery is a *compile*
error, which no in-crate test can observe (the crate can always construct its own variants).
State that in a comment on the attribute rather than writing a test that appears to check it
and cannot. Items 2 and 3 are comment-only. Task 2's 15 tests must still pass unchanged.

### Goal

Turn a `SandboxPolicy` into the exact bytes of a Seatbelt profile and the exact argv that feeds
it to `sandbox-exec`. **Not gated on macOS** — it is a pure string function and its tests are
the ones that run everywhere (Global Constraint 14).

### API — verbatim

```rust
use crate::policy::SandboxPolicy;

/// The Seatbelt interpreter, pinned absolutely and never resolved through `PATH`.
///
/// codex pins this for the reason that applies here verbatim: a `PATH` entry the agent can
/// itself write turns the sandbox into a call to whatever it put there
/// (`reports/codex.md` — "path pinned against PATH injection").
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Prefix `sandbox-exec` puts on its own diagnostics. Exported because distinguishing "the
/// policy denied it" from "the sandbox itself broke" is `core`'s job and this is the fact it
/// needs (spec §4.5); a runner failure also exits 65 and runs nothing.
pub const RUNNER_ERROR_PREFIX: &str = "sandbox-exec: ";

/// Generate the profile for `policy`. Pure: same policy in, same bytes out, on every platform.
///
/// No path is ever interpolated — writable roots are referenced as `(param "WRITABLE_ROOT_n")`
/// and supplied out of band by [`seatbelt_argv`]. The output is therefore byte-identical for
/// every policy with the same number of roots, which is what makes escaping a non-problem
/// rather than a solved problem (spec §4.3).
pub fn seatbelt_profile(policy: &SandboxPolicy) -> String;

/// The full argv to spawn: `sandbox-exec -p <profile> -D … -- <command…>`.
///
/// **`pub(crate)`, and not re-exported** — corrected post-implementation, see below.
pub(crate) fn seatbelt_argv(command: &[String], policy: &SandboxPolicy) -> Vec<String>;

/// `"WRITABLE_ROOT_0"`, `"WRITABLE_ROOT_1"`, …
pub(crate) fn writable_root_param(index: usize) -> String;
```

> **Correction (post-implementation).** This sketch originally made `seatbelt_argv` `pub`, and
> it shipped that way and was re-exported from `lib.rs`. That was a plan defect, not an
> implementation one: it hands any `core` author a spawnable argv with no `Enforcement` in the
> expression, which is exactly what Global Constraint 7 and spec §5.3 exist to prevent — and
> because the function is not platform-gated, it yields a `/usr/bin/sandbox-exec …` argv on
> Linux for a binary that is not there. Nothing in this plan needs it public: Task 5 uses
> `confine` + `into_parts`. **Task 5 Step 0 narrows it to `pub(crate)` and drops it from the
> re-export.** `seatbelt_profile`, `SANDBOX_EXEC`, and `RUNNER_ERROR_PREFIX` stay public —
> a profile is inert and the two constants are what `core` needs to classify denials (§4.5).

### The exact output

`seatbelt_profile` for a **two**-root policy, byte for byte, with a trailing newline:

```scheme
(version 1)
;; Generated by hephaestus-sandbox. Do not edit; edit the policy.
;; Vocabulary: file writes only. Reads are unrestricted and the network is
;; uncontrolled, by construction, not by omission (docs/design/sandbox-crate.md §3).
(allow default)
(deny file-write*)
(allow file-write*
  (literal "/dev/null")
  (literal "/dev/zero")
  (literal "/dev/random")
  (literal "/dev/urandom")
  (literal "/dev/stdin")
  (literal "/dev/stdout")
  (literal "/dev/stderr")
  (literal "/dev/tty")
  (subpath "/dev/fd"))
(allow file-write* (subpath (param "WRITABLE_ROOT_0")))
(allow file-write* (subpath (param "WRITABLE_ROOT_1")))
```

Everything above the root lines is one `const PROFILE_PREAMBLE: &str`; each root contributes one
line. A `read_only()` policy emits the preamble and no root lines — the profile then denies
every write, which is exactly what `read_only` means.

Three parts of that text are load-bearing and each carries a comment in the source:

- **`(allow default)` then `(deny file-write*)`, not `(deny default)`.** Measured: under
  `(deny default)`, `uname -a`, `hostname`, `git status`, `echo x > /dev/null`, and every
  network call fail — a surface far larger than "file effects", unaudited and untested here
  (spec §4.1). Rule order itself does not matter (SBPL resolves by filter specificity, also
  measured); deny-then-allow is how the rule is meant to *read*.
- **The `/dev` carve-out is required.** Without it `cmd > /dev/null` fails with `Operation not
  permitted`; `/dev/stdout` and `/dev/stderr` are symlinks into `/dev/fd`, so
  `(subpath "/dev/fd")` is needed as well as the literals (spec §4.2). It is a fixed
  compile-time list — not policy-derived, not configurable.
- **`(param "WRITABLE_ROOT_n")`, never a path.** Global Constraint 8.

`seatbelt_argv(command, policy)` produces:

```
[SANDBOX_EXEC, "-p", <profile>,
 "-D", "WRITABLE_ROOT_0=<root0>", …,
 "--",
 command…]
```

- `--` is emitted always. Measured to be unnecessary for well-formed commands; it costs one
  slot and removes the class where a command's own leading `-` is read as a `sandbox-exec`
  option.
- An empty `command` yields the argv with nothing after `--`. `sandbox-exec` then prints its
  usage and runs nothing — measured. Fail-closed; no extra error type (spec §4.4).
- Root order is the policy's normalized order (Task 1), so argv is deterministic.

### Tests

Inline in `seatbelt.rs`. **None are `cfg`-gated** — they must run on Linux CI too. Roots come
from real temp directories, since Task 1's `new` canonicalizes.

1. `profile_matches_expected_text` — one root, full-text `assert_eq!` against the block above
   minus the second root line. The reference text lives in the test as a raw string, not
   reconstructed from the same constants the implementation uses (a test that rebuilds the
   output from the code's own pieces tests nothing).
2. `profile_is_identical_for_hostile_root_names` — build two policies from directories named
   `we"ird (dir)` and `plain`; assert `seatbelt_profile(a) == seatbelt_profile(b)`. Measured:
   both work in a real sandbox because the path never enters the text (spec §4.3).
3. `profile_never_contains_a_root_path` — for a policy over a temp directory, assert the
   profile does not contain the directory's name. The generalization of test 2, and the
   regression guard for anyone who "simplifies" params into interpolation.
4. `read_only_profile_has_no_root_rules` — no occurrence of `WRITABLE_ROOT`, and the profile
   still ends with the `/dev` block.
5. `profile_is_deterministic_across_input_order` — two policies built from the same set of
   roots in different orders produce identical profiles **and** identical argvs. Depends on
   Task 1's sort; this is where that becomes observable.
6. `argv_shape_is_exact` — one root, `command = ["/bin/echo", "-n", "hi"]`; assert the full
   `Vec<String>` element by element, including `--` before `/bin/echo` and
   `WRITABLE_ROOT_0=<canonical path>`.
7. `argv_for_empty_command_ends_at_the_separator` — last element is `"--"`.
8. `argv_leading_dash_argument_survives` — `command = ["-weird", "x"]` appears verbatim after
   `--`.
9. `param_count_matches_root_count` — for 0, 1, and 3 roots: the number of `-D` flags equals
   the number of roots, and the number of `(param "WRITABLE_ROOT_n")` occurrences in the
   profile equals it too. **A mismatch is the one way to get an unsandboxed-looking failure:**
   measured, a referenced-but-unsupplied param makes `sandbox-exec` exit 65 without running
   anything, which is safe but silent-looking, and the inverse would be worse.
10. `sandbox_exec_path_is_absolute` — `Path::new(SANDBOX_EXEC).is_absolute()`. One line;
    pins Global Constraint 5's motivation against a "use `PATH`, it's more portable" edit.

### Acceptance criteria

- No `cfg(target_os = …)` anywhere in `seatbelt.rs` (Global Constraint 14).
- `seatbelt_profile` contains no `format!` that takes a path — grep for the root path in the
  implementation, not just the output.
- The profile text is `(allow default)` + `(deny file-write*)`, with a source comment citing
  the measurement table (spec §4.1).
- Tests 1, 3, and 9 present. Test 1 uses a literal expected string.
- **Step 0 landed**: `Full` and `Partial` carry variant-level `#[non_exhaustive]` and
  `Unenforced` does not; `honesty.rs`'s `Display` doc comment says "appends", not "splices";
  `MACOS_SEATBELT_CAVEATS`'s `#[allow(dead_code)]` comment names Task 4 as its removal point.
  Task 2's 15 tests still pass unchanged.
- `cargo test -p hephaestus-sandbox` green **on macOS and on Linux**;
  `python3 scripts/check_boundaries.py` green.

---

## Task 4: `confine` — the seam, and the platform branch

**Files:** `crates/sandbox/src/lib.rs` (edit: the public function, `ConfinedCommand`, the
`cfg` branch).

**Depends on:** Tasks 1, 2, 3.

### Goal

The one public function, and the only place in the crate that knows what platform it is on.

### API — verbatim

```rust
/// Transform a command into a confined invocation of the same command.
///
/// Total: every input produces a `ConfinedCommand`. Policy errors were rejected at
/// `SandboxPolicy::new`; an unsupported platform is *reported* as
/// `Enforcement::Unenforced`, not thrown — so a caller cannot route around the label by
/// matching a `None` or an `Err` (spec §2).
pub fn confine(command: &[String], policy: &SandboxPolicy) -> ConfinedCommand;

#[must_use = "a ConfinedCommand that is never spawned confines nothing"]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfinedCommand {
    argv: Vec<String>,
    enforcement: Enforcement,
    profile: Option<String>,
    writable_root_count: usize,
}

impl ConfinedCommand {
    /// The argv to spawn **and** the label describing what confining it achieved.
    ///
    /// There is deliberately no accessor returning the argv alone: a caller that can get the
    /// command without the label will eventually be a caller that spawns without reading it
    /// (spec §5.3). Discarding it requires writing `let (argv, _) =`, which is visible in a
    /// diff and greppable in review — that is the whole of the guarantee, and it is not more.
    pub fn into_parts(self) -> (Vec<String>, Enforcement);

    /// Peek at the label without consuming, for logging before the spawn decision.
    pub fn enforcement(&self) -> Enforcement;

    /// The generated Seatbelt profile, when there is one. `None` off macOS. Present so
    /// `core` can log the exact text that was enforced.
    pub fn profile(&self) -> Option<&str>;

    /// The full one-line honesty label: `Display for Enforcement` (Task 2) with the policy's
    /// root count **appended**. This is the string `core` logs and may return to the model on
    /// a denial, following codex's rule that denials go to the model.
    ///
    /// e.g. `partial (macos-seatbelt): reads unrestricted; network uncontrolled; hard links
    /// out of a writable root are not blocked; file writes confined to 2 roots`
    ///
    /// Two rules, both load-bearing (spec §5.4):
    /// - **Append, never splice.** `format!("{enforcement}; {clause}")`. Inserting the clause
    ///   after the colon would couple this method to `Display`'s internal punctuation.
    /// - **Nothing is appended when `!enforcement.is_enforced()`.** The count describes what
    ///   the policy *asked for*; on an unenforced line nothing was confined, so
    ///   `unenforced (…); file writes confined to 2 roots` would contradict itself inside one
    ///   sentence. `Display`'s reason clause is already the complete statement.
    pub fn label(&self) -> String;
}
```

### The branch

```rust
#[cfg(target_os = "macos")]
{
    // Seatbelt enforces the file-write policy as written, with one measured gap:
    // a hard link inside a writable root reaches the inode outside it (spec §5.2).
    // Hence Partial, never Full — no v1 backend has closed its last caveat.
    ConfinedCommand {
        argv: seatbelt::seatbelt_argv(command, policy),
        enforcement: Enforcement::Partial {
            backend: Backend::MacosSeatbelt,
            caveats: MACOS_SEATBELT_CAVEATS,
        },
        profile: Some(seatbelt::seatbelt_profile(policy)),
        writable_root_count: policy.writable_roots().len(),
    }
}

#[cfg(not(target_os = "macos"))]
{
    // No stub backend, by design (spec §6): a `landlock_confine` that returns its input is a
    // silent no-op wearing the name of a sandbox. The honest artifact is the absence of a
    // backend plus a label that says so, on the same channel a real backend uses.
    ConfinedCommand {
        argv: command.to_vec(),
        enforcement: Enforcement::Unenforced {
            reason: Unenforced::UnsupportedPlatform { os: std::env::consts::OS },
        },
        profile: None,
        writable_root_count: policy.writable_roots().len(),
    }
}
```

`label()` appends `file writes confined to N root{s}` — or, for `N == 0`, `all file writes
denied`, since "confined to 0 roots" reads like a bug. It appends **nothing** when the
enforcement is `Unenforced`, so the non-macOS branch above produces a label ending at
`…the full authority of the invoking user`. `writable_root_count` is still stored on that
branch: it costs nothing, and a future Linux backend flips the same struct to an enforced
variant without changing how it was built.

### Tests

Inline in `lib.rs`.

1. `no_backend_reports_full` — **the pin.** For a policy with roots and for `read_only()`,
   `matches!(confine(…).enforcement(), Enforcement::Full { .. })` is `false`. Runs on every
   platform. Spec §5.2 and §10 Q5 both rest on this test existing.
2. `label_states_the_vocabulary_on_every_platform` — `confine(…).label()` contains
   `"reads unrestricted"` and `"network uncontrolled"`, ungated. On macOS it additionally
   contains `"hard links"`; on other platforms `"no sandbox backend is implemented"`. Written
   as one test with a `cfg`-selected expectation, so neither platform silently skips it.
3. `label_names_the_root_count` (`cfg(target_os = "macos")`) — two roots → the label **ends
   with** `"; file writes confined to 2 roots"`; one root → `"1 root"` (singular);
   `read_only()` → `"all file writes denied"`. Gated because off macOS there is no policy
   clause at all, which is test 3b's job rather than a `cfg`-selected expectation inside this
   one — the two tests assert opposite things and should not share a body.
3b. `unenforced_label_has_no_policy_clause` (`cfg(not(target_os = "macos"))`) — for a policy
   with two real roots, `label()` does **not** contain `"confined to"` and ends with
   `"the full authority of the invoking user"`. The label must not claim a confinement that
   did not happen (spec §5.4).
4. `into_parts_yields_both` — destructure and assert both halves are usable.
5. `macos_argv_is_the_seatbelt_invocation` (`cfg(target_os = "macos")`) — `argv[0] ==
   SANDBOX_EXEC` and the original command appears as the tail after `--`.
6. `non_macos_argv_is_the_command_unchanged` (`cfg(not(target_os = "macos"))`) —
   `argv == command` exactly, and `profile().is_none()`.
7. `confine_is_pure` — calling `confine` twice with the same inputs yields equal
   `ConfinedCommand`s, and neither creates a file. Pins Global Constraints 3 and 4.
   **Revised in Task 5 Step 0 item 3**: the entry-count assertion is near-vacuous and watches
   shared state; it is replaced by two parallel-safe assertions over the crate's own output.
8. `there_is_no_argv_accessor` — not a runtime test: a comment in the test module plus an
   acceptance-criteria grep. Recorded so the reviewer checks it deliberately.

### Acceptance criteria

- `confine` returns `ConfinedCommand`, not `Result` and not `Option` (spec §2).
- `ConfinedCommand` has no public accessor returning the argv without the enforcement —
  `grep -n 'pub fn' crates/sandbox/src/lib.rs` shows only `into_parts`, `enforcement`,
  `profile`, `label`.
- Exactly one `cfg(target_os = "macos")` in `src/` **outside `#[cfg(test)]`**, in the `confine`
  branch. Tests 3, 3b, 5, and 6 are each platform-specific by nature and carry their own gate.
- No file named `landlock.rs`, `bwrap.rs`, or `linux.rs`; no `todo!()`/`unimplemented!()` in
  `src/` (Global Constraint 6).
- `label()` is `format!("{enforcement}; {clause}")` on an enforced label and `enforcement`'s
  `Display` verbatim on an unenforced one. No `find`/`replace`/`insert_str` against `Display`'s
  output anywhere — the append rule is checkable by reading the one function.
- ~~**`#[allow(dead_code)]` is removed from `MACOS_SEATBELT_CAVEATS`**~~ — **withdrawn; this
  criterion was wrong.** Deleting the attribute here breaks non-macOS builds outright: the
  constant's only non-test consumer is inside `confine`'s macOS arm, so with that arm compiled
  out `cargo clippy --all-targets -- -D warnings` fails with `constant MACOS_SEATBELT_CAVEATS
  is never used` (reproduced on a gate-flipped copy). `cargo test` masks it on every platform,
  because the `#[cfg(test)]` consumers count as uses — which is why Task 4 could pass its own
  gate with the criterion unmet. **Task 5 Step 0 resolves it properly**, by giving the constant
  an unconditional consumer (`Backend::caveats()`) rather than a louder suppression; spec §5.6
  has the ruling and the two rejected alternatives. Task 4 leaves the attribute in place.
- Tests 1, 3b present and passing. 3b is what stops the label claiming a confinement that a
  non-macOS host never performed.
- `cargo test -p hephaestus-sandbox` green; `python3 scripts/check_boundaries.py` green.

---

## Task 5: Real enforcement, and the deferred-backend record

**Files:** `crates/sandbox/tests/seatbelt_enforcement.rs` (new), `crates/sandbox/src/honesty.rs`,
`crates/sandbox/src/seatbelt.rs`, `crates/sandbox/src/lib.rs`, `crates/sandbox/src/policy.rs`
(Step 0 only), `docs/experiments/README.md` (edit: the Linux sandboxing row), `README.md`
(edit: the `sandbox` row).

**Depends on:** Tasks 1–4.

### Step 0 — six corrections carried over from the Task 3 and Task 4 reviews

Do these first, in one commit, before writing the enforcement suite. Items 1 and 2 are
**plan defects** found by the Task 4 review, not implementation slips; both were verified
broken rather than argued.

**1. `Backend::caveats()`, replacing the withdrawn `dead_code` criterion** (spec §5.6).
Task 4's acceptance criteria told the implementer to delete `#[allow(dead_code)]` from
`MACOS_SEATBELT_CAVEATS`. Doing so breaks non-macOS builds — the constant's only non-test
consumer is inside the macOS arm, so with that arm compiled out
`cargo clippy --all-targets -- -D warnings` fails with `constant MACOS_SEATBELT_CAVEATS is
never used`. Add instead:

```rust
impl Backend {
    /// This backend's known enforcement gaps, independent of any invocation.
    /// Distinct from `Enforcement::caveats()`, which reports what a *particular* invocation
    /// had. **A backend may report `Full` only when this is empty** (spec §5.2, §5.6).
    pub fn caveats(self) -> &'static [Caveat] {
        match self {
            Backend::MacosSeatbelt => MACOS_SEATBELT_CAVEATS,
        }
    }
}
```

…then change `confine`'s macOS arm to `caveats: Backend::MacosSeatbelt.caveats()` and **delete
`#[allow(dead_code)]`** along with the sentence naming Task 4 as its removal point. The public
method is compiled on every platform, so the constant now has an unconditional consumer: no
`cfg`, no `allow`, Global Constraint 14 untouched. Verified on a gate-flipped copy — clippy
clean with `-D warnings` both with the Seatbelt arm in and out, all tests passing.

**2. `seatbelt_argv` becomes `pub(crate)`** and comes out of `lib.rs`'s `pub use` (Global
Constraint 7a, spec §5.3). It currently hands any `core` author a spawnable argv with no
`Enforcement` in the expression — and, being ungated, a `/usr/bin/sandbox-exec …` argv on Linux
for a binary that is not there. `seatbelt_profile`, `SANDBOX_EXEC`, and `RUNNER_ERROR_PREFIX`
stay public and stay re-exported.

**3. Strengthen `confine_is_pure`** (Task 4 test 7). Its filesystem assertion — an unchanged
entry count in a directory — is near-vacuous *and* races other tests if it ever watches a shared
directory. The realistic violation is an implementation that writes the profile to a temp file
and passes `-f <path>`. Replace with two positive assertions over the crate's **own output**,
which observe no shared state and are therefore parallel-safe by construction:

- the profile text appears **verbatim as an argv element** — this is what `-p` means, and a
  `-f` implementation could not satisfy it;
- **no argv element names an existing filesystem path** other than `SANDBOX_EXEC` itself and
  the `-D WRITABLE_ROOT_n=` root values.

**4. An ungated guard test for the unenforced-label rule.** Today only test 3b pins "no policy
clause when `!is_enforced()`", and 3b is `cfg`'d out on macOS — so a macOS developer can delete
the guard in `label()` and watch the suite stay green. Add an **ungated** test that constructs a
`ConfinedCommand` directly in-module (the unit tests share `lib.rs`'s module, so the private
fields are reachable) with `Enforcement::Unenforced` **and a non-zero `writable_root_count`**,
then asserts `label()` contains no `"confined to"`. The non-zero count is the whole point: with
zero, the test passes even if the guard is gone.

**5. One `#[cfg(test)] mod test_support` for the temp-directory helper.** Three copies now exist
(`policy.rs`, `seatbelt.rs`, `lib.rs`); three is the threshold. **The integration test in 5a
cannot use it** — integration tests link the lib as an external crate and cannot see
`#[cfg(test)]` items — so `seatbelt_enforcement.rs` carries its own copy, and that fourth copy
is correct rather than an oversight. Say so in a comment there, or the next reader will "fix" it
by making the helper public, which would ship test scaffolding in the crate's API.

**6. Fold the two corrected items into the doc comments**, not just the code: `seatbelt_argv`'s
comment says why it is `pub(crate)` (a reader who widens it back is undoing Global Constraint
7a), and `MACOS_SEATBELT_CAVEATS`'s says why `Backend::caveats()` is its consumer.

**Step 0 gate:** `cargo test -p hephaestus-sandbox` still 31/31, plus
`cargo clippy --all-targets -- -D warnings` clean — the latter is the check that Task 4's gate
did not have and would have caught item 1.

### Goal

Prove the sandbox actually sandboxes — against the real `/usr/bin/sandbox-exec`, on real files —
and record what the measurements imply for whoever implements Linux, so it is not re-derived.

### 5a. The enforcement suite

`#![cfg(target_os = "macos")]` at the top of the file. Each test:

- builds a unique temp directory tree (`std::env::temp_dir()` + process id + atomic counter),
  **canonicalized** — under `/var/folders` this is not optional (spec §3.1), and a test that
  forgot it would fail in the confusing direction;
- builds a `SandboxPolicy`, calls `confine`, destructures `into_parts`;
- spawns `Command::new(&argv[0]).args(&argv[1..]).output()`;
- asserts on **the filesystem**, not only on the exit code — a write that was denied must leave
  no file, and a write that succeeded must contain what was written;
- removes its tree at the end.

No network, no sleeps, no ports, no shared state, no concurrency (spec §8).

1. `in_policy_write_succeeds` — `sh -c 'echo hephaestus > <root>/ok.txt'`; exit 0 and the file
   reads `hephaestus\n`.
2. `out_of_policy_write_is_denied` — write to a sibling directory outside every root; non-zero
   exit, stderr contains `Operation not permitted`, and the target **does not exist**.
3. `read_only_denies_every_write` — `SandboxPolicy::read_only()`; a write into a directory that
   is otherwise perfectly writable fails. The zero-root profile is a real posture, not a
   degenerate one.
4. `reads_outside_the_roots_still_work` — `cat` a file outside every writable root succeeds.
   The uncomfortable test, and it belongs here: it is the executable form of "reads
   unrestricted", so the honesty claim is measured rather than asserted.
5. `symlink_out_of_root_is_denied` — a symlink inside a root pointing outside it; the write
   fails and the target is unchanged. Pins the asymmetry that makes test 6 surprising.
6. `hard_link_out_of_root_is_not_blocked` — create a file outside every root, hard-link it
   inside a root, write through the in-root path, assert **the outside file changed**. The
   caveat as a test: `assert_eq!(contents_outside, "HARDLINK_WROTE\n")`. The day macOS closes
   this, the test fails and `Caveat::HardLinkTraversal` gets to be removed — which is the only
   way a caveat list stays honest over time.
7. `dev_null_write_succeeds` — `sh -c 'echo x > /dev/null'` exits 0. Without §4.2's carve-out
   this fails, and it would look like a policy denial in every shell one-liner that redirects.
8. `child_exit_code_passes_through` — `sh -c 'exit 7'` → exit code 7. `core` needs no
   translation layer, and this is where that is verified.
9. `stdout_reaches_the_parent` — the confined command's stdout is captured intact. Pins the
   measured fact that `(deny file-write*)` gates `open`, not writes to an inherited descriptor.
10. `label_is_partial_with_the_hard_link_caveat` — `enforcement()` is exactly
    `Partial { backend: MacosSeatbelt, caveats: &[HardLinkTraversal] }`. Ties the suite's
    findings to the label the user sees; tests 2 and 6 are its two halves.

### 5b. The deferred-backend record

Rewrite the **Linux sandboxing** row of `docs/experiments/README.md` so it carries what this
crate learned, per AGENTS.md's "deferred capabilities are experiments" rule. The hypothesis
becomes falsifiable rather than aspirational:

> **Linux sandboxing** — Hypothesis: a Landlock or bwrap backend can enforce the *same*
> file-write vocabulary (`SandboxPolicy`) behind the same `confine` seam, reporting its own
> `Enforcement::Partial` caveat set, without changing a single caller. Measurement: the Task 5
> suite, re-pointed at the Linux backend, must pass tests 1–5 and 7–9 unchanged; test 6's
> caveat is replaced by whatever the backend's own measured escape is, and `Caveat` gains a
> variant rather than a footnote. Evidence: `reports/codex.md`, `reports/deepseek-harness.md`.
> Known before starting: Landlock (in the generations codex targets) cannot express network or
> restricted reads — under this vocabulary that costs nothing, which is a point in favour of
> the vocabulary; bwrap may be setuid, so `PR_SET_NO_NEW_PRIVS` breaks it and codex re-execs
> `--apply-seccomp-then-exec` inside the namespace instead of fighting it.

Also update the `sandbox` row of the repo `README.md` from "Seatbelt (macOS) with honesty
labels" to name the seam and the posture, so the layout table does not overstate:
`confine(argv, policy) → argv' + enforcement label; macOS Seatbelt, file writes only`.

### Acceptance criteria

- `cargo test -p hephaestus-sandbox --test seatbelt_enforcement` reports a **non-zero** test
  count on macOS. A suite that compiles to nothing is the same failure as a sandbox that
  confines nothing (Global Constraint 15).
- On a non-macOS host the same command reports zero tests and **succeeds** — the file-level
  `cfg` is what makes CI honest on both platforms.
- Tests 2 and 6 present: the sandbox stops something real, and the documented hole is real too.
- Test 4 present: the uncomfortable one is not quietly dropped.
- No test touches the network, sleeps, binds a port, or shares a directory with another test.
- `docs/experiments/README.md`'s Linux row states a hypothesis with a measurement, naming the
  Task 5 suite as the instrument.
- **Step 0 landed, all six items.** Specifically checkable:
  - `grep -n 'allow(dead_code)' crates/sandbox/src/` returns nothing, and
    `Backend::caveats()` is the constant's consumer.
  - `grep -n 'seatbelt_argv' crates/sandbox/src/lib.rs` shows the call in `confine` but **not**
    in the `pub use` line.
  - The ungated unenforced-guard test (item 4) uses a **non-zero** `writable_root_count` — with
    zero it passes against a deleted guard and pins nothing.
  - Exactly one `#[cfg(test)] mod test_support` in `src/`; `tests/seatbelt_enforcement.rs` has
    its own helper with a comment saying why it cannot share.
- **`cargo clippy --all-targets -- -D warnings` is clean** — the gate Task 4 lacked. Run it on
  a gate-flipped copy too if touching anything the macOS arm consumes; `cargo test` alone masks
  dead-code failures on every platform because `#[cfg(test)]` consumers count as uses.
- `cargo test -p hephaestus-sandbox` green; `python3 scripts/check_boundaries.py` green;
  `EXTERNAL["sandbox"]` and `ALLOWED["sandbox"]` both still empty sets.

---

## After Task 5

Not part of this plan:

- **`core` composes.** The `ToolOrchestrator` (design.md 2.5) calls `confine`, records the
  label as an event (design.md 3.10), classifies denials using §4.5's signatures, and returns
  them to the model rather than re-prompting the user (codex's `OnRequest` posture). Spec §7
  is that brief; nothing in it belongs in this crate.
- **Root composition.** `core` decides that the writable roots are the workspace cwd plus
  `TMPDIR` — measured: without `TMPDIR` a great many tools fail, and a cold `cargo` build also
  needs `~/.cargo`. This crate takes no position on which paths, only on what a root means.
- **Linux backends** — 5b's experiment entry, when its hypothesis is scheduled.
- **Read restriction and network control** — deliberately outside the vocabulary (spec §3.3,
  §3.4). Either one arriving means a new marker variant and a new caveat set, both of which
  the `#[non_exhaustive]` discipline in Global Constraint 10 was chosen to absorb.
