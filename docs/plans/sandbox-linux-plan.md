# Implementation Plan — the Linux backend for `hephaestus-sandbox`

Executable by implementer subagents working test-first. Six tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/sandbox-linux.md](../design/sandbox-linux.md). Parent spec:
[docs/design/sandbox-crate.md](../design/sandbox-crate.md). Parent plan (its Global Constraints
are inherited verbatim): [docs/plans/sandbox-crate-plan.md](sandbox-crate-plan.md). Parent
decisions: [docs/design.md](../design.md) 2.6, 2.5, 4.2, 4.3. Hard rules:
[AGENTS.md](../../AGENTS.md), [CLAUDE.md](../../CLAUDE.md). Prior art: `reports/codex.md`,
`reports/deepseek-harness.md`.

**There is no Linux host.** Tasks 1–3 and 6 are fully verifiable on the maintainer's macOS
machine. Task 4 is verifiable on macOS. Task 5 is the only one that needs a container, and §9 of
the spec is its recipe.

**Why six tasks and not the five the brief named.** The brief's task 3 was "`confine` wiring".
That wiring spans two crates with two different scoped gates and two different failure modes, and
the `core` half is the **one pre-registered prediction this experiment gets wrong** (spec §0,
§8.2). Folding it into Task 3 would bury the falsification inside a task whose headline is a
success. It is Task 4, with its own name.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited verbatim from `sandbox-crate-plan.md`

Constraints **1–16** of the parent plan are in force unchanged and are not restated. The four
that this item stresses hardest, with what they mean here:

- **2 — zero external dependencies.** `EXTERNAL["sandbox"]` is `set()` and **stays** `set()`.
  This is falsifier clause 2 of the hypothesis (spec §0): a task that wants a crate has
  discovered a design failure and must report it, not add the crate.
- **3 — this crate never spawns outside `#[cfg(test)]`.** No `std::process::Command` in `src/`.
  This is why availability is not probed here (spec §4).
- **4 — no filesystem IO except `canonicalize` in `SandboxPolicy::new`.** No `Path::exists()` on
  `/usr/bin/bwrap`, anywhere, for any reason.
- **7a — no public path to a spawnable argv without an `Enforcement`.** `bwrap_argv` is
  `pub(crate)` and is **not** re-exported, for the same two reasons `seatbelt_argv` is not.

### New, specific to this item

17. **Platform gating is `cfg!(target_os = …)` inside `confine`, and nowhere else in non-test
    `src/`.** `bwrap.rs` carries **no** `cfg(target_os = …)` of its own — exactly as
    `seatbelt.rs` does not — so it type-checks, lints and unit-tests on macOS. The parent's
    Global Constraint 14 counted two gating sites; there are still two (the `confine` branch and
    the integration test's file-level `#![cfg]`), one of which now names two platforms.
18. **Every task runs the cross-target gate, not only the host gate.** `cargo test` on macOS
    compiles the Linux arm's *callee* but proves nothing about the Linux arm itself. The two
    commands in the gate block below are the real check and are measured to work on this host
    (spec §1.4).
19. **No caveat ships unmeasured.** `Backend::LinuxBubblewrap.caveats()` may not contain an item
    that Task 5 does not reproduce as a passing test, and must contain any gap Task 5 finds.
    Task 2 writes the predicted list; **Task 5 is licensed to delete from it and obliged to add
    to it**, and Task 6 records whichever happened. A caveat list is a claim (spec §5).
19a. **The rule extends to the runner signature, for the same reason.**
    `Backend::LinuxBubblewrap.runner_error_prefix()` (`"bwrap: "`) and
    `runner_failure_exit_codes()` (`&[1]`) are **[predicted]** — bwrap was never run from this
    host (spec §1.5) — and they are a claim of exactly the caveat kind: `core` decides *"the
    sandbox broke"* versus *"the policy denied it"* on them, and a wrong table sends the model a
    denial that never happened (spec §8.2). So Task 5 must observe a real bwrap **setup** failure
    in the container — the cheapest is a bind of a path that does not exist, e.g.
    `--bind /nonexistent/x /nonexistent/x` — and record the true prefix and exit code, deleting or
    correcting the pair if they differ. The exit code carries more weight here than on macOS:
    Seatbelt's `&[64, 65]` are rare values, whereas bwrap's `1` is the commonest exit code there
    is, so the prefix is doing **all** the discriminating on the Linux half (spec §6.1).
    *Paid 2026-09-23 (Task 5):* both rules were exercised. 19 deleted one predicted caveat
    (`DeviceNodeWrites`, refuted) and kept the other (`HardLinkTraversal`, reproduced). 19a
    confirmed the pair: `"bwrap: "`, exit `1`. See Task 5's RESULT block.
20. **No stub, restated because this is exactly the moment it gets violated.** There is no
    `landlock.rs`, no `todo!()`, no `SandboxBackend` trait. If Task 5 finds bwrap unworkable, the
    correct outcome is *reverting to `Unenforced`* and recording why — not a Linux arm that
    returns its input under a security-sounding name (parent spec §6).
21. **No workspace-wide cargo command in any task.** Each task's gate names its crate with `-p`.
    The one workspace gate (`cargo nextest run --workspace`) belongs to the coordinator, once,
    after the batch.

### The gate

Every task ends green on **all** of:

```bash
# host, scoped to the crate the task touched
cargo nextest run -p <crate>
cargo clippy -p <crate> --all-targets -- -D warnings

# cross-target: the only way to check the Linux arm from this host   [measured: 13.2 s / 27.4 s]
cargo check  --target x86_64-unknown-linux-gnu -p hephaestus-sandbox
cargo clippy --target x86_64-unknown-linux-gnu -p hephaestus-sandbox --all-targets -- -D warnings

python3 scripts/check_boundaries.py
```

`--all-targets` is not optional on either clippy line. Task 5 Step 0 item 1 of the parent plan
exists because `cargo test` hides dead-code failures on *every* platform (a `#[cfg(test)]`
consumer counts as a use), and this item adds a second platform for that to hide on.

---

## Task 1: `bwrap.rs` — the argv builder

**LANDED 2026-09-19, commit `df546b6`** (with Tasks 2 and 3, one commit).

**Files:** `crates/sandbox/src/bwrap.rs` (new), `crates/sandbox/src/lib.rs` (edit: `mod bwrap;`
and the `pub use` for `BWRAP` only).

**Depends on:** nothing.

**Gate crate:** `hephaestus-sandbox`.

### Goal

Turn a `SandboxPolicy` into the exact argv that confines a command under bubblewrap. Pure string
work, gated on nothing, testable in full on macOS — the mirror of `seatbelt.rs`.

### API — verbatim

```rust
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

/// The full argv to spawn: `bwrap --unshare-user --ro-bind / / [--bind R R]… -- <command…>`.
///
/// `pub(crate)`, not `pub` — Global Constraint 7a, for both of `seatbelt_argv`'s reasons: it is
/// a spawnable argv with no `Enforcement` beside it, and being ungated it would hand a macOS
/// caller a `/usr/bin/bwrap …` argv for a binary that is not there. `confine` is the only
/// sanctioned caller.
pub(crate) fn bwrap_argv(command: &[String], policy: &SandboxPolicy) -> Vec<String>;
```

### The emitted argv, exactly

For roots `R0 … Rn` in the policy's normalized order:

```
[0] /usr/bin/bwrap
[1] --unshare-user            ; mechanically required: no mount ns without a user ns (spec §3.1)
[2] --ro-bind
[3] /
[4] /                         ; Reads::Unrestricted AND deny-by-default-for-writes, one flag
[5] --bind
[6] <R0>
[7] <R0>                      ; writable roots AFTER the ro-bind: later binds overlay earlier
    …
[n] --
    <command…>
```

Each constant carries a comment naming its motivation (parent Global Constraint 5). **No other
flag is emitted** — `--dev`, `--proc`, `--tmpfs`, `--die-with-parent`, `--new-session`,
`--unshare-pid|ipc|net|uts|cgroup`, `--uid`/`--gid` and **`--unshare-user-try`** are each declined
with a reason in spec §3.5/§3.1, and a task that adds one is amending the spec, not implementing it.

`--unshare-user-try` is called out by name because it is the one an implementer reaches for by
accident: it is the flag that makes a host with unprivileged user namespaces disabled *appear* to
work, by silently proceeding with no user namespace — hence no mount namespace, hence no
`--ro-bind`, hence no confinement — while `confine` goes on reporting `Partial`. That is the silent
no-op parent §6 exists to forbid. `no_flag_beyond_the_sanctioned_set` (test 6) is what catches it.

`--` is emitted always, for the parent §4.4 reason, and bwrap recognizes it as the end-of-options
terminator in the option position. A writable root whose path begins `--` is nonetheless safe,
because bwrap consumes `--bind`'s two operands **positionally** without re-examining them for a
leading `-` (spec §3.4) — the guard is bwrap's grammar, not a check this crate performs, and test 4
pins the argv shape that relies on it. An empty `command` produces the argv with nothing after
`--`; bwrap then fails with no command to run — fail-closed, no new error type.

Both of those bwrap behaviours are **[predicted]** (spec §1.5: bwrap was never run), which is why
the tests below assert on *the argv this crate emits* and never on what bwrap does with it. Task 5
is where bwrap's side is observed.

*Amended 2026-09-23 (Task 5).* The argv Task 1 specified was incomplete. The measured argv adds
`--dev /dev` right after `--ro-bind / /`: `bwrap --unshare-user --ro-bind / / --dev /dev
[--bind R R]... -- cmd`. Without it every device node, `/dev/null` included, was refused. See
Task 5's RESULT block. The lib test `confine_is_pure` gained `/dev` in its allow-list of argv
elements that must be existing paths.

### Tests — inline `#[cfg(test)] mod tests`, **ungated**, all run on macOS

1. `argv_matches_expected_text` — full `assert_eq!` against a literal `Vec<String>` for a
   one-root policy. Written out, **not** reconstructed from the code's own pieces.
2. `two_roots_are_bound_in_policy_order` — the two `--bind` pairs appear in `writable_roots()`
   order, after the `--ro-bind`, before the `--`.
3. `read_only_emits_no_bind` — `SandboxPolicy::read_only()` yields exactly
   `[BWRAP, --unshare-user, --ro-bind, /, /, --, …command]`. The zero-root posture is real.
4. `root_is_its_own_argv_element_verbatim` — the §3.4 property, the Linux twin of the parent
   §4.3 hostile-spelling test. Build roots spelled `we"ird (dir)`, `a=b`, and one containing a
   newline; assert each appears **byte-identical as a single argv element**, twice. There is no
   escaping function in this module and this test is what says so.
5. `command_elements_pass_through_unaltered` — every element of `command`, including one with a
   space and one with a single quote, appears verbatim after the `--`, in order.
6. `no_flag_beyond_the_sanctioned_set` — collect every argv element beginning `--` and assert the
   set is exactly `{--unshare-user, --ro-bind, --bind, --}`. This is the executable form of spec
   §3.5, and it fails the day someone adds `--die-with-parent` without amending the spec.
7. `interpreter_is_absolute_and_first` — `argv[0] == BWRAP` and `BWRAP.starts_with('/')`.

### Acceptance criteria

- `grep -n 'cfg(target_os' crates/sandbox/src/bwrap.rs` returns **nothing**.
- `grep -n 'bwrap_argv' crates/sandbox/src/lib.rs` shows no `pub use` line for it.
- `grep -rn 'Command::\|fs::' crates/sandbox/src/bwrap.rs` returns nothing.
- Every test above runs and passes on macOS — a suite that compiles to nothing here would leave
  the whole task unverified until someone finds a Linux box.
- The gate block, all six commands.

---

## Task 2: `honesty.rs` — a second backend in the vocabulary

**LANDED 2026-09-19, commit `df546b6`.** The predicted caveat pair and the predicted bwrap
runner signature both shipped **[predicted]**, as Global Constraints 19/19a require — and Task 5
never ran, so they are still predicted. See sandbox-linux.md §0.1.

*Superseded 2026-09-23 by Task 5's measurement.* The runner signature was confirmed. The caveat
pair was **not**: `DeviceNodeWrites` was refuted and deleted, so `LINUX_BUBBLEWRAP_CAVEATS` is
now `&[Caveat::HardLinkTraversal]`. The code blocks below are the Task 2 prediction as written,
kept for the record. In the tree today: the `DeviceNodeWrites` variant, its reason string and
its `ALL_CAVEATS` entry are gone; test 3 is renamed `linux_caveats_are_the_measured_set`; test 4
(`macos_does_not_claim_the_linux_caveat`) is deleted, since there is no Linux-only caveat left to
be absent; and the lib test's Linux label arm asserts `"hard links"` only.

**Files:** `crates/sandbox/src/honesty.rs` (edit).

**Depends on:** Task 1 (for `BWRAP`, consumed by `Backend::interpreter()`).

**Gate crate:** `hephaestus-sandbox`.

### Goal

Say, in the type system, what the Linux backend is and what it does not enforce — on **every**
platform, because a fact about a backend is true whether or not the host can run it (parent
§5.6).

### API — verbatim

```rust
#[non_exhaustive]
pub enum Backend {
    MacosSeatbelt,
    /// `/usr/bin/bwrap` with a generated argv (sandbox-linux.md §3). Id: `"linux-bubblewrap"`.
    LinuxBubblewrap,
}

impl Backend {
    pub fn id(self) -> &'static str;              // + "linux-bubblewrap"
    pub fn caveats(self) -> &'static [Caveat];    // + LINUX_BUBBLEWRAP_CAVEATS

    /// The interpreter this backend prefixes onto an argv, pinned absolutely and never resolved
    /// through `PATH`. This is what an embedder's startup availability probe stats
    /// (sandbox-linux.md §4) — this crate never stats it itself (Global Constraint 4).
    pub fn interpreter(self) -> &'static str;

    /// The prefix this backend's **own** diagnostics carry. Distinguishing "the policy denied
    /// it" from "the sandbox itself broke" is `core`'s job and this is the fact it needs
    /// (parent §4.5). `"sandbox-exec: "` / `"bwrap: "`.
    ///
    /// A method on `Backend`, not a `match` in `core`, for §5.6's exact reason: `Backend` is
    /// `#[non_exhaustive]`, so a downstream match needs a `_` arm, and a **third** backend would
    /// silently inherit whatever that arm returns with no compile error anywhere. Here the same
    /// match is exhaustive and a new arm is a build failure.
    pub fn runner_error_prefix(self) -> &'static str;

    /// The exit codes that, **together with** that prefix, mean the runner failed and the
    /// command never ran. `&[64, 65]` for Seatbelt (64 is the no-command usage case, measured by
    /// the sandbox lane and recorded in parent §4.5); `&[1]` for bwrap, whose setup failures all
    /// exit 1.
    pub fn runner_failure_exit_codes(self) -> &'static [i32];
}

#[non_exhaustive]
pub enum Caveat {
    HardLinkTraversal,
    /// A read-only mount refuses writes to regular files, directories and symlinks — it does
    /// **not** refuse writes to character or block device nodes. So every device node the
    /// invoking user can open stays writable, outside every writable root. The macOS backend
    /// carves out nine device paths explicitly (parent §4.2); this one needs no carve-out and
    /// pays for it with a larger hole. **[predicted]** — `device_node_write_is_not_blocked`
    /// (Task 5) is the reproduction, and Global Constraint 19 says this variant is deleted if
    /// that test cannot be written.
    DeviceNodeWrites,
}

#[non_exhaustive]
pub enum Unenforced {
    UnsupportedPlatform { os: &'static str },
    /// A backend exists for this platform, but its interpreter is not installed on this host.
    ///
    /// **Minted by the embedder's startup probe, never by `confine`**, which does no IO
    /// (sandbox-linux.md §4). This is the parent §5.5 asymmetry working one caller later: a
    /// variant that *disclaims* enforcement is anyone's to build, and `core` needs this one
    /// because its only alternative — `UnsupportedPlatform { os: "linux" }` — is **false**. The
    /// platform is supported; the package is missing.
    ///
    /// **Nothing constructs this today.** No startup probe exists for either backend, and this
    /// item does not add one (sandbox-linux.md §4.3) — the same deliberate shape as
    /// `Enforcement::Full`, and pinned the same way, by
    /// `confine_never_mints_backend_unavailable`. Its trigger is the probe's own task, whose
    /// policy §10 Q5 rules: `core` starts, emits one loud notice, and lets each call fail closed.
    BackendUnavailable { backend: Backend },
}
```

Plus the constant, mirroring `MACOS_SEATBELT_CAVEATS` including its doc comment's reason for
existing (`Backend::caveats()` is its unconditional consumer, so no `cfg` and no `allow`):

```rust
pub(crate) const LINUX_BUBBLEWRAP_CAVEATS: &[Caveat] =
    &[Caveat::HardLinkTraversal, Caveat::DeviceNodeWrites];
```

> **`HardLinkTraversal` is reused, not duplicated.** Its reason string is already
> backend-neutral, and the mechanism is predicted to be identical under a writable bind mount
> (spec §5.1). This is the parent §6's *"macOS-specific in its phrasing, not its existence"*
> sharpened — and it means `Caveat` grows by **one**, not two.

`Caveat::reason()` and `Unenforced::reason()` gain one arm each:

- `DeviceNodeWrites` → `"writes to device nodes outside a writable root are not blocked"`
- `BackendUnavailable` → `"a sandbox backend exists for this platform but its interpreter is not
  installed on this host; the command ran with the full authority of the invoking user"`

`Display for Enforcement`'s `Unenforced` arm currently destructures
`Unenforced::UnsupportedPlatform { os }` to get the `os` for the `(…)` slot (`honesty.rs`, the
`let os = match reason { … }` inside `fmt`). With a second variant there is no `os` to destructure.

**Rule: the slot becomes `backend.id()` for `BackendUnavailable` and stays the carried `os` for
`UnsupportedPlatform`** — so the two lines read `unenforced (linux-bubblewrap): …` and
`unenforced (linux): …`. `Display`'s own doc comment already defines that slot as
*"`<backend id or os>`"*, so this uses the contract rather than widening it (spec §6).

Two reasons, and the second is the one that decides it. `BackendUnavailable` **carries a
`Backend`**, and `std::env::consts::OS` would read that field nowhere — leaving a field nothing
consumes and an operator told the interpreter is missing with no way to learn which one. And
`std::env::consts::OS` is the *host*, so a `BackendUnavailable { LinuxBubblewrap }` constructed on
a mac — exactly what parent §5.5 licenses the variant's constructibility for — would render
`unenforced (macos)`, which is true of the host and false of everything the reader cares about.

### Tests — inline, **ungated**, all run on macOS

1. `every_backend_has_a_distinct_id` — ids are `"macos-seatbelt"` and `"linux-bubblewrap"`, and
   no two backends share one.
2. `every_backend_reports_caveats_and_none_is_empty` — walk both arms; both lists are non-empty.
   This is the executable form of *"a backend may report `Full` only when this is empty"*:
   nothing can report `Full` while this passes.
3. `linux_caveats_are_the_predicted_pair` — exact `assert_eq!` on `LINUX_BUBBLEWRAP_CAVEATS`.
   **Task 5 may change this assertion; nobody else may.**
4. `macos_does_not_claim_the_linux_caveat` — `Backend::MacosSeatbelt.caveats()` does **not**
   contain `DeviceNodeWrites`. This is the ungated counterpart Global Constraint 14 requires for
   Task 5's Linux-only reproduction: the caveat's *absence* from the other backend is assertable
   on every platform even when its presence is not.
5. `every_backend_pins_an_absolute_interpreter` — both `interpreter()` values start with `/`.
6. `runner_signatures_differ_per_backend` — the prefixes differ and the exit-code sets differ.
   The test that would have caught §8.2's bug if it had existed.
7. `backend_unavailable_renders_without_a_policy_clause` — build
   `Enforcement::Unenforced { reason: BackendUnavailable { backend: LinuxBubblewrap } }`,
   render it, and assert the line starts `unenforced (`, contains the vocabulary clause
   (`reads unrestricted; network uncontrolled`), and contains `interpreter is not installed`.
8. `unenforced_variants_render_the_same_shape` — both `Unenforced` arms produce a line matching
   `unenforced (<slot>): reads unrestricted; network uncontrolled; <reason>`, with `<slot>` the
   carried `os` for `UnsupportedPlatform` and `backend.id()` for `BackendUnavailable`. Pins the
   slot rule above, including that the two arms differ there.
9. `confine_never_mints_backend_unavailable` — new, ungated, the sibling of
   `no_backend_reports_full` (lib.rs) and the thing that keeps §4.3's honesty claim checkable.
   Walk `confine`'s output on whatever platform the test runs on and assert it is never
   `Unenforced { reason: BackendUnavailable { .. } }`. `confine` does no IO and cannot know
   whether an interpreter exists, so the only honest producer of that variant is a probe that
   does not exist yet; this test is what says so in code rather than only in prose. It may be
   deleted the day the probe lands **inside** this crate — which it never will, per Global
   Constraint 3.

### Three existing tests this task must extend, named so they are not discovered as failures

These live in `crates/sandbox/src/honesty.rs` and are **compile-time** exhaustiveness checks, so
they break the build rather than the suite — which is the design working, but only if the task
knows to budget for them:

- `caveat_list_is_complete` — carries an exhaustive `match` over **both** `Caveat` **and**
  `Unenforced`. Two new arms, not one.
- `ALL_CAVEATS` (the test-local const `caveat_list_is_complete` and
  `every_caveat_has_a_nonempty_reason` both read) — gains `DeviceNodeWrites`. Note
  `every_caveat_has_a_nonempty_reason` also asserts no reason string contains `;`, which the new
  reason satisfies.
- `full_is_only_legitimate_when_backend_caveats_is_empty` — hard-codes
  `let backend = Backend::MacosSeatbelt;` rather than walking arms. Test 2 above is its
  generalization; fold this one into that walk rather than leaving a single-backend assertion
  beside a two-backend enum.

### Acceptance criteria

- `grep -n 'allow(dead_code)' crates/sandbox/src/` returns nothing.
- `LINUX_BUBBLEWRAP_CAVEATS`'s only non-test consumer is `Backend::caveats()`.
- No `Enforcement` variant was added — the count stays **3**. If a task felt it needed a fourth,
  that is a plan bug to report (this plan's **Version accounting** table depends on it;
  the spec has no §12 — the accounting lives here).
- The gate block, all six commands. The cross-target clippy line is the one that proves the new
  constant is not dead on a Linux build.

---

## Task 3: `confine` — the second arm

**LANDED 2026-09-19, commit `df546b6`.**

**Files:** `crates/sandbox/src/lib.rs` (edit).

**Depends on:** Tasks 1, 2.

**Gate crate:** `hephaestus-sandbox`.

### Goal

Wire the backend in, without touching the seam, the return type, or any of the parent's honesty
machinery.

### The change

`confine` gains one `else if cfg!(target_os = "linux")` arm, verbatim as spec §7 writes it:
`argv` from `bwrap::bwrap_argv`, `enforcement` `Partial { LinuxBubblewrap, Backend::LinuxBubblewrap.caveats() }`,
`profile: None`, `writable_root_count` unchanged.

**`cfg!()`, not `#[cfg]`** — the existing doc comment on `confine` already explains at length why,
and that explanation now covers two callees instead of one. Extend it by one sentence naming
`bwrap_argv`; do not rewrite it.

**`profile()` returns `None` on Linux** and its doc comment is corrected from *"`None` off
macOS"* to name the reason: the bwrap policy has no out-of-band text — it **is** the argv, which
`core` can already log (spec §3.4).

**`lib.rs`'s `pub use` gains `BWRAP` only.** `bwrap_argv` stays out, with the same comment
`seatbelt_argv` carries.

### Tests — inline, in `lib.rs`'s existing `mod tests`

1. `no_backend_reports_full` — **unchanged, not edited.** It already walks `confine`'s output on
   whatever platform it runs on. Recorded here so a task does not "update" a test that needs no
   update.
2. `label_states_the_vocabulary_on_every_platform` — gains a `#[cfg(target_os = "linux")]` arm
   asserting the label contains `"hard links"` **and** `"device nodes"`. The existing macOS and
   `not(macos)` arms become macOS / Linux / other, with the third still asserting
   `"no sandbox backend is implemented"`. Three arms, no silent skip (parent Global Constraint 14).
3. `label_names_the_root_count` — its `#[cfg(target_os = "macos")]` becomes
   `#[cfg(any(target_os = "macos", target_os = "linux"))]`. The root-count clause is a policy
   fact and does not vary by backend.
4. `linux_confine_returns_no_profile` — new, `#[cfg(target_os = "linux")]`, with the macOS
   counterpart asserting `profile().is_some()`. Both arms, neither skipped.
5. `confine_is_pure` — extend the parent's Step-0-item-3 assertions to the Linux arm: the
   **absence** of a profile element and the presence of `BWRAP` as `argv[0]`. Its "no argv
   element names an existing filesystem path" assertion must now allow `--ro-bind`'s two `/`
   elements alongside `BWRAP` and the root values; that widening is deliberate and gets a comment
   saying so, or the next reader will read it as a weakened test.

### Acceptance criteria

- `grep -c 'cfg!(target_os' crates/sandbox/src/lib.rs` shows the branch is still the **only**
  non-test platform gate in `src/`.
- `crates/sandbox/src/seatbelt.rs` is **unchanged by this task** — `git diff --stat` on it is
  empty. The macOS backend does not move when a second one arrives; if it had to, the seam was
  wrong.
- `EXTERNAL["sandbox"]` and `ALLOWED["sandbox"]` are both still empty sets, and
  `cargo tree -p hephaestus-sandbox -e normal` is still **1 line**. This is falsifier clause 2 and
  it is checkable in one command.
- The gate block, all six commands.

---

## Task 4: `core` — the denial classifier, which is where the hypothesis breaks

**LANDED 2026-09-19, commit `a679364`.** The pre-registered break is confirmed: `SandboxedExec::run`'s
production body changed by **0** executable lines (two comment-only hunks) and `is_runner_failure`
changed completely. `crates/core/src/lib.rs` needed no edit after all — its `pub use` names items,
not signatures.

**Files:** `crates/core/src/sandboxed.rs` (edit), `crates/core/src/lib.rs` (edit: the re-export
line only).

**Depends on:** Task 2 (for `Backend::runner_error_prefix` / `runner_failure_exit_codes`).

**Gate crate:** `hephaestus-core`.

### Goal

Repair the one thing a second backend genuinely breaks in a caller, and record honestly that it
broke — this is spec §0's pre-registered falsification, not an incidental fix.

### What is **not** changed, and why that is the headline

`SandboxedExec::run`'s production body changes by **zero lines**. It branches on
`enforcement.is_enforced()`, never on the platform or the backend, so the moment Linux returns
`Partial` it takes the shell-quoting branch and runs
`bwrap … -- /bin/bash --noprofile --norc -c <script>` correctly, unedited. **Confirm this by
reading before changing anything**, and if it turns out false, stop and report — the hypothesis
depends on it.

### What is changed

**1. `is_runner_failure` becomes backend-driven.**

```rust
pub fn is_runner_failure(backend: Backend, status: ExecStatus, stderr: &str) -> bool {
    let codes = backend.runner_failure_exit_codes();
    matches!(status, ExecStatus::Exited { code } if codes.contains(&code))
        && stderr.starts_with(backend.runner_error_prefix())
}
```

Today it hard-codes `RUNNER_ERROR_PREFIX` (`"sandbox-exec: "`) and exit 64/65, so on Linux it
returns `false` for **every** bwrap runner failure and `core` would hand the model a denial that
never happened — the exact confusion parent §4.5 exists to prevent.

> **Record the severity accurately, in the doc comment and in Task 6's write-up: this is a
> *latent* bug, not a live one.** `is_runner_failure` is `pub use`d from `crates/core/src/lib.rs`
> and has **no non-test caller anywhere in the workspace** (`grep -rn 'is_runner_failure'
> crates/` — verify this is still true before writing the sentence). It is specced (parent §4.5,
> §7) and exported and unwired, the same shape of gap CLAUDE.md records for hooks' child
> `ToolHooks`. Overstating it as a live bug would be as dishonest as missing it.

The retained comment about `RUNNER_ERROR_PREFIX` + exit 65 missing the exit-64 usage signature
stays — it is provenance for why Seatbelt's code list is `&[64, 65]`, and it now lives beside the
data it explains.

**2. The module doc comment is amended.** Lines saying *"Off macOS, `confine` reports
`Enforcement::Unenforced` and returns the argv unchanged"* are false on Linux. Replace with the
two-backend statement and name what the Linux argv looks like, mirroring the existing macOS
sentence. **Doc-comment lines only** — a non-zero line count at a zero behavioural cost, and
Task 6 reports it that way.

**2b. Two *inline* comments inside `impl ExecOperations for SandboxedExec` are falsified too, and
they must be corrected rather than preserved by a criterion.** They are:

- in the `!is_enforced()` branch, `// (test: on non-macOS, the argv actually run is unchanged)`
  — after this task, "non-macOS" is not the condition; "unenforced" is, and on Linux the branch is
  not taken at all;
- above the quoting branch, `// macOS: argv is the sandbox-exec invocation described in the module
  doc comment.` — after this task the branch serves both backends.

Rewrite both to name the *enforcement* condition instead of the platform, which is what the code
has always actually branched on. **This is prose, not behaviour**: zero executable lines change,
and spec §0's falsifier clause 3 was amended to say so explicitly, on the same distinction the
observability item drew when `crates/events`' whole delta was a 10-line docstring correction at a
zero version cost. A criterion that forbade this edit would be a criterion for leaving two false
comments in the one file this item is about.

**3. `exec_is_confined`'s `#[cfg(not(target_os = "macos"))]` arm splits** into a Linux arm
expecting `Some(Enforcement::Partial { .. })` and an other-Unix arm keeping
`Some(Enforcement::Unenforced { .. })`. Three arms, no silent skip.

**4. `is_runner_failure`'s tests gain a bwrap half**, ungated: `Backend::LinuxBubblewrap` with
`"bwrap: cannot create new namespace"` and exit 1 is a runner failure; the same stderr with exit
65 is not; `"sandbox-exec: …"` with exit 1 is not. Both backends' tables are exercised on macOS,
which is the point of putting the table in `sandbox`.

### Acceptance criteria

- `git diff crates/core/src/sandboxed.rs` shows **no change inside `impl ExecOperations for
  SandboxedExec`**. If it does, report rather than proceed.
- Every `is_runner_failure` call site compiles with the new first argument; the `pub use` in
  `crates/core/src/lib.rs` is unchanged in shape.
- `cargo nextest run -p hephaestus-core` green;
  `cargo clippy -p hephaestus-core --all-targets -- -D warnings` clean;
  `python3 scripts/check_boundaries.py` green. **No workspace cargo command.**
- The cross-target pair from the gate block still passes for `hephaestus-sandbox` (this task does
  not touch it, and proving that costs 40 seconds).

---

## Task 5: the enforcement suite, re-pointed — the measurement

*Historical, 2026-09-19: NOT RUN — blocked on the Docker daemon.* Docker Desktop on the
maintainer's macOS host started, answered one command, then exited and lost its socket. Task 6
closed the docs with this task open (Amendment 2). The RESULT block below replaces that status.

**RESULT — MEASURED 2026-09-23. 13/13 in the container. One prediction refuted, and the fix it
forced is now in the argv.**

*Setup.* Docker Desktop, image `rust:1-bookworm`, bubblewrap 0.8.0, kernel `6.12.76-linuxkit`,
`--security-opt seccomp=unconfined`. The spec §9 Layer B recipe ran **verbatim**. The daemon
failure of 2026-09-19 did not recur. Cost: image pull ~10 min (first time, ~1.5 GB), `apt-get
install bubblewrap` a few seconds, compile 12 s, suite 0.01 s.

*First run: 10 of 13 passed.* Three failures:

| Test | What happened | Cause |
|---|---|---|
| 7 `dev_null_write_succeeds` | `cannot create /dev/null: Permission denied` | the `/dev` mount is `nodev` (below) |
| 12 `device_node_write_is_not_blocked` | same error, on `/dev/full` | same |
| 11 `multi_root_pairing_each_root_writable_outside_denied` | expected `"Operation not permitted"`, got `Read-only file system` | a **fourth** hard-coded macOS denial string; the correction below counted three |

*What was predicted, and what happened.* Spec §5.2 predicted that a read-only mount does not
gate device nodes, so `/dev/null` would stay writable and every other device node would be a
hole (`Caveat::DeviceNodeWrites`). **The opposite happened.** The recursive `--ro-bind / /`
carries the host's `/dev` into the new user namespace, and there it shows as `ro,nosuid,nodev`
(`/proc/self/mountinfo`: `/dev ro,nosuid,nodev - tmpfs`). `nodev` means "refuse to open any
device node on this mount". So every device node was refused, for root and for an unprivileged
user alike. There was no hole — but `echo x 2>/dev/null` would have failed in every confined
command. That is a production breakage the prediction would have shipped.

*What changed.*

- **The argv gained `--dev /dev`.** It is now `bwrap --unshare-user --ro-bind / / --dev /dev
  [--bind R R]... -- cmd`. `--dev` mounts a fresh, private tmpfs at `/dev` holding only a fixed
  set of pseudo-devices: `core fd full null ptmx pts random shm stderr stdin stdout tty urandom
  zero`. With it, writes to `/dev/null` succeed, `/dev/full` opens (its write fails `ENOSPC`, as
  it should), `/etc` is still denied with `Read-only file system`, and the writable binds still
  work. Where `--dev` sits relative to the binds made no difference.
- **`Caveat::DeviceNodeWrites` was deleted** (Global Constraint 19). The Linux caveat list is
  exactly `[HardLinkTraversal]`, the same as macOS. The two backends are now symmetric: each
  allows a fixed set of pseudo-devices (macOS through its nine-entry carve-out, Linux through
  `--dev`).
- **Test 12 was replaced** by `dev_is_a_fresh_minimal_devtmpfs`. It asserts `/dev/full` opens
  without a denial, and that `ls /dev` lists nothing outside the set above.
- **Test 11 takes the same one-token `EXPECT.denial_signature` substitution** as tests 2, 3
  and 5.
- **Lib test `confine_is_pure`** gained `/dev` in its allow-list of argv elements that are
  existing paths.

*What was confirmed as predicted.*

- **`HardLinkTraversal` is shared.** Test 6 `hard_link_out_of_root_is_not_blocked` passes on
  Linux unchanged. The stronger prediction (shared, not replaced) held.
- **Denial signature** `Read-only file system` (`EROFS`) on tests 2, 3, 5 and 11.
- **Symlink out of a root is denied** (test 5).
- **Runner signature** (test 13). A bwrap setup failure prints `bwrap: Can't find source path
  /nonexistent/x: No such file or directory` and exits 1. `runner_error_prefix()` `"bwrap: "`
  and `runner_failure_exit_codes()` `&[1]` stand.

*Final.* `cargo test --locked -p hephaestus-sandbox` passes lib unit tests **50/50** and the
enforcement suite **13/13** in the container, run both as **root** and as an **unprivileged
user** — same result both ways. macOS: `cargo nextest run -p hephaestus-sandbox` **62/62**,
clippy clean. (62, down from 63: Task 2's test 4 `macos_does_not_claim_the_linux_caveat` went
with the caveat it guarded.)

*Not probed by this run, and still [predicted]:* the nested-user-namespace remount (spec §5.3).

*Measured separately, 2026-09-23:* writes into the new private `/dev` tmpfs (for example
`/dev/shm`) — `echo x > /dev/shm/probe` and `echo y > /dev/newfile` both succeed as an
unprivileged user inside `bwrap --unshare-user --ro-bind / / --dev /dev`, and neither file
exists on the host afterward. The sandbox's `/dev` is a private tmpfs discarded on exit.

**Files:** `crates/sandbox/tests/seatbelt_enforcement.rs` → **renamed**
`crates/sandbox/tests/enforcement.rs` (edit), `crates/sandbox/src/honesty.rs` (edit, **only** if
Global Constraint 19 requires a caveat added or deleted).

**Depends on:** Task 3.

**Gate crate:** `hephaestus-sandbox`, plus the container recipe.

### Goal

Prove the Linux backend actually sandboxes, against a real `/usr/bin/bwrap`, on real files — and
prove it with **the same test bodies** that prove it on macOS, because "the same suite passes" is
the pre-registered measurement and two files that drift would make it unfalsifiable. dsh shares
one `writableRoots()` derivation between its fence and its profile for exactly this reason
(`reports/deepseek-harness.md:65`).

### 5a. The re-point

`#![cfg(any(target_os = "macos", target_os = "linux"))]` at the top. Exactly **two** facts are
parameterized; every test body is otherwise untouched, and `git diff -M` on the rename is the
evidence for that claim.

```rust
/// The two facts that genuinely differ between backends.
struct Expect {
    backend: Backend,
    caveats: &'static [Caveat],
    /// Substring an out-of-policy denial's stderr must contain. Seatbelt denies with `EPERM`
    /// ("Operation not permitted"); bwrap's read-only bind denies with `EROFS`
    /// ("Read-only file system"). **[predicted]** for the Linux half — test 2 is what measures
    /// it, and if the string is wrong the first container run says so immediately.
    denial_signature: &'static str,
}
```

> **`Expect` carries a `Backend` and a caveat slice, not an `Enforcement` — and this is forced,
> not stylistic.** `Enforcement::Partial` is variant-level `#[non_exhaustive]` (parent Global
> Constraint 10a), so an integration test, being a downstream crate, **cannot construct one**
> (`E0639`). The suite therefore asserts through the public accessors `enforcement.backend()` and
> `enforcement.caveats()`. This is §5.5 working exactly as designed, discovered by writing the
> test that tries to forge the thing it was designed to make unforgeable. Record it in a comment
> so the next reader does not "fix" it by widening the type.

Test-by-test disposition, all eleven, stated so nothing is quietly dropped.

> **Correction to the pre-registration, found by reading the suite rather than by running it:
> THREE tests hard-code `"Operation not permitted"`, not one.** An earlier draft of this table
> parameterized test 2 alone and marked tests 3 and 5 *"unchanged"*. They are not:
> `crates/sandbox/tests/seatbelt_enforcement.rs` asserts
> `stderr.contains("Operation not permitted")` at **:129** (`read_only_denies_every_write`) and
> **:180** (`symlink_out_of_root_is_denied`) as well as at **:108**
> (`out_of_policy_write_is_denied`). All three deny by `EROFS` under bwrap's read-only bind, so
> all three would fail in the container and the pre-registered measurement would be unachievable
> as written. All three read `EXPECT.denial_signature`; the honest accounting is **three bodies
> touched by a one-token substitution, one body (test 10) rewritten** — not "one body changed".
> This matters beyond bookkeeping: tests 3 and 5 are the `read_only()` posture and the symlink
> asymmetry, i.e. two of the three results this backend most needs to reproduce.
>
> **Corrected again 2026-09-23, by running the suite: FOUR, not three.** Test 11
> (`multi_root_pairing_each_root_writable_outside_denied`) also asserted
> `"Operation not permitted"`, at **:342** of the old file. Reading missed it; the first container
> run caught it (`Read-only file system`). It takes the same one-token substitution. The honest
> count is **four bodies touched by a one-token substitution (tests 2, 3, 5, 11), one body
> rewritten (test 10)**, plus test 12 replaced (see the RESULT block).

| # | Test | Disposition |
|---|---|---|
| 1 | `in_policy_write_succeeds` | unchanged |
| 2 | `out_of_policy_write_is_denied` | body unchanged except that its stderr assertion reads `EXPECT.denial_signature`. **The filesystem assertion — the target does not exist — is the primary signal and is untouched.** |
| 3 | `read_only_denies_every_write` | **same substitution as test 2** (`:129`). Its filesystem assertion (`!target.exists()`) is likewise the primary signal. |
| 4 | `reads_outside_the_roots_still_work` | unchanged. The uncomfortable one stays. |
| 5 | `symlink_out_of_root_is_denied` | **same substitution as test 2** (`:180`). Its real assertion — the pointed-at file still reads `"ORIGINAL\n"` — is untouched, and on Linux it passes for a *different reason* than on macOS: Seatbelt resolves the link before matching a `subpath` filter, while bwrap resolves it onto the read-only mount (spec §5.1). Same outcome, two mechanisms; the comment should say so. |
| 6 | `hard_link_out_of_root_is_not_blocked` | **unchanged, and expected to pass on Linux** (spec §5.1). The experiments row predicted this test's caveat would be *replaced*; predicting it is *shared* is a stronger claim and this is where it is tested. |
| 7 | `dev_null_write_succeeds` | unchanged, and it now measures two different things: on macOS the nine-entry carve-out, on Linux that a read-only mount does not gate device nodes at all (spec §5.2). **Refuted 2026-09-23:** on Linux it failed (`Permission denied`) until the argv gained `--dev /dev`; it now measures that fresh `/dev`. Body still unchanged. |
| 8 | `child_exit_code_passes_through` | unchanged |
| 9 | `stdout_reaches_the_parent` | unchanged |
| 10 | `label_is_partial_with_the_hard_link_caveat` | **renamed** `label_is_partial_with_the_backends_caveats`; asserts `matches!(enf, Enforcement::Partial { .. })`, `enf.backend() == Some(EXPECT.backend)`, `enf.caveats() == EXPECT.caveats`. The one test whose body is **rewritten** rather than substituted into, because it is the one test that was backend-specific by name. |
| 11 | `multi_root_pairing_each_root_writable_outside_denied` | unchanged — **wrong, found 2026-09-23**: same substitution as test 2 (old `:342`). |

### 5b. The new Linux-only test

12. `device_node_write_is_not_blocked` — `#[cfg(target_os = "linux")]`. `sh -c 'echo x >
    /dev/full'` with a policy whose only root is the temp dir. Assert the write **was not refused
    by the mount**: it fails with `ENOSPC` ("No space left on device"), not `EROFS`/`EPERM`.
    `/dev/full` discards everything written to it, so this reproduces the caveat while writing
    nowhere. Its ungated counterpart is Task 2's test 4 (macOS does not claim the caveat) — a
    caveat's absence from the other backend is assertable on every platform even when its
    presence is not.

*Outcome 2026-09-23: it could not, because there was no gap.* The write was refused with
`Permission denied` (the `/dev` mount is `nodev`). The branch below was taken: the caveat was
deleted, and the test was replaced by `dev_is_a_fresh_minimal_devtmpfs`, which checks the
`--dev /dev` fix instead. See the RESULT block.

If this test cannot be made to demonstrate the gap, **delete `Caveat::DeviceNodeWrites`** and
Task 2's test 3 assertion with it (Global Constraint 19). If the container run reveals a gap not
on the list — probe the nested-user-namespace remount named in spec §5.3 explicitly — **add it**,
with its own reproduction, before this task is done.

13. `bwrap_runner_failure_signature_is_what_the_table_claims` — `#[cfg(target_os = "linux")]`,
    and Global Constraint 19a is why it exists. Provoke a real bwrap **setup** failure and
    observe, rather than assume, the two values Task 2 predicted. The cheapest provocation is a
    bind of a path that does not exist, which this crate will not emit — so this test builds the
    argv by hand (`[BWRAP, "--unshare-user", "--ro-bind", "/", "/", "--bind",
    "/nonexistent/x", "/nonexistent/x", "--", "/bin/true"]`) rather than going through
    `bwrap_argv`, and says in a comment that it is *deliberately* not using the builder: it is
    testing bubblewrap's diagnostics, not this crate's argv.

    Assert exactly two things and then **record them**: that stderr starts with
    `Backend::LinuxBubblewrap.runner_error_prefix()`, and that the exit code is in
    `runner_failure_exit_codes()`. If either is wrong, **correct `honesty.rs` and this
    assertion** — the table is the prediction and the container is the measurement, in that
    order. Note that this is the only test in the suite that may legitimately touch `honesty.rs`
    besides the caveat list.

    Its ungated counterpart is Task 2's test 6 (`runner_signatures_differ_per_backend`), which
    asserts the two tables differ without asserting either is *right*; this is the one that
    checks the Linux half against reality. The macOS half was measured by the sandbox lane and
    is recorded in parent §4.5.

### 5c. Running it

The recipe is spec §9, Layer B, verbatim. Four things it will not survive without, one of them
measured:

- **`--security-opt seccomp=unconfined`** — Docker's default profile denies `CLONE_NEWUSER`;
  measured here as `unshare: unshare failed: Operation not permitted`, exit 1, on
  `6.12.76-linuxkit`. Without it every test fails and it looks like the backend is broken.
- `apt-get install -y bubblewrap` — not in `rust:1-bookworm`.
- a `CARGO_TARGET_DIR` outside the source mount.
- `--test enforcement`, not `--test seatbelt_enforcement`.
- **`cargo test`, not `cargo nextest run`** — `rust:1-bookworm` ships no `cargo-nextest`, and
  installing it would compile for longer than the suite it would run. nextest is the **host**
  runner (the gate block); `cargo test` is the **container** runner. The acceptance criteria
  below name them separately for that reason and they must not be transposed.
- **`--locked`** — the source mount is `:ro`, and cargo rewriting `Cargo.lock` on a read-only
  mount fails in a way that has nothing to do with the sandbox.

The container run is **unrun as of this plan** (the daemon could not reach Docker Hub on
2026-09-19; spec §1.5). If it still cannot when this task runs, the task is **blocked, not
skipped** — report it, and do not mark a predicted caveat measured. *(Ran 2026-09-23, recipe
verbatim, and it worked. See the RESULT block.)*

### Acceptance criteria

- On macOS: `cargo nextest run -p hephaestus-sandbox --test enforcement` reports a **non-zero**
  count and is green. A suite that compiles to nothing is the same failure as a sandbox that
  confines nothing.
- On a non-macOS, non-Linux Unix host the same command reports zero tests and **succeeds**.
- In the container: `cargo test --locked -p hephaestus-sandbox --test enforcement` (**not**
  nextest — see above) reports a non-zero count and is green, with tests 1–9 passing on bodies
  whose **only** change is the `EXPECT.denial_signature` substitution in tests 2, 3 and 5 —
  `git diff -M` on the rename is the evidence, and it should show exactly three such lines plus
  test 10's rewrite. *(Measured: four such lines — test 11 too — plus test 10's rewrite and test
  12's replacement.)*
- `Backend::LinuxBubblewrap.caveats()` contains exactly what Task 5 measured. Neither more nor
  less (Global Constraint 19).
- `runner_error_prefix()` and `runner_failure_exit_codes()` for `LinuxBubblewrap` contain exactly
  what test 13 observed (Global Constraint 19a). A `[predicted]` tag left on either after a
  successful container run is a documentation defect, the same as one left on a caveat.
- Test 4 is present. Test 6 is present, and its result — passed or failed — is recorded either
  way, because that is the caveat's honesty mechanism over time.
- No test touches the network, sleeps, binds a port, or shares a directory with another test.
- The gate block, all six commands.

---

## Task 6: docs closure

**LANDED 2026-09-19** — this commit. Executed with Task 5 unrun, which changes what it could
honestly do; see the Amendments section for the three acceptance criteria it therefore could not
meet and what was written instead.

**Files:** `docs/design/sandbox-crate.md` (edit), `docs/experiments/README.md` (edit),
`docs/design/sandbox-linux.md` (edit: §5 caveat tags, §1.5, §8.2's predicted runner
signature),
`docs/plans/sandbox-linux-plan.md` (edit: Amendments), `CLAUDE.md` (edit: the deferred-capability
paragraph), `README.md` (edit: the `sandbox` row).

**Depends on:** Tasks 1–5.

**Gate crate:** none — docs only. `python3 scripts/check_boundaries.py` still runs.

### The nine amendments to `sandbox-crate.md`

Apply spec §11's list, all nine, in this task and not before: §5.2's `Full` invariant re-checked
and left standing; §6's title and single-branch ruling; §6's two corrected discovered-knowledge
bullets (setuid bwrap does not bind here; `HardLinkTraversal` is shared, not re-phrased); §9's
false `On Linux …` closing example; §7's `is_runner_failure` correction; §10 Q1's Linux sibling;
**§7's "record the label" bullet gaining its specced-and-not-wired note** (spec §8.4); **§4.5's
classifier table gaining the missing-interpreter row** (exit 127 from `core`'s own outer shell,
matching no backend's signature); and **§4.4's `--` hygiene rule gaining its second instance**
(bwrap consumes `--bind`'s operands positionally, so a writable root beginning `--` is safe for a
different reason than a command argument is).

The last three were added by review rather than by implementation, and two of them are
*corrections to the parent*, not additions from the child — which is the amendment mechanism
working in the direction it was built for.

### The experiments row

Rewrite the **Linux sandboxing** row's *Measurement* clause. The pre-registered text says tests
*"1–5 and 7–9 unchanged; test 6's caveat is replaced by whatever the backend's own measured escape
is"*. Two corrections, both earned by this work rather than by preference:

1. **Tests 2, 3 and 5's stderr assertions were never backend-neutral — three, not one.**
   Seatbelt denies `EPERM`; a read-only bind denies `EROFS`. All three hard-code
   `"Operation not permitted"` (`seatbelt_enforcement.rs:108`, `:129`, `:180`). "Unchanged" must
   mean *the body is unchanged apart from reading a parameterized signature*, with the filesystem
   assertion as the real measurement. Say so, and say **three**: the row as currently written
   corrects test 2 alone and leaves the `read_only()` posture and the symlink asymmetry — two of
   the three results this backend most needs to reproduce — miscounted as untouched.
   *(2026-09-23: it was four. Test 11 at old `:342` was the one reading missed.)*
2. **Test 6 is predicted to pass unchanged, not to be replaced.** `HardLinkTraversal` is predicted
   shared, so `Caveat` gains a variant for a *different* gap (`DeviceNodeWrites`) rather than as a
   substitution. The row's *"`Caveat` gains a variant rather than a footnote"* survives; the
   reason it gains one changes. *(2026-09-23: the first half held — test 6 passes unchanged.
   The second half did not — `DeviceNodeWrites` was refuted, so `Caveat` gains no variant at
   all.)*

Also correct the row's **Known before starting**: *"Landlock … cannot express network"* is true
only of the ABI generations codex targets. **Measured here: ABI 6** on `6.12.76-linuxkit`, and
ABI 4 added TCP bind/connect rules. The sentence's conclusion — that this costs nothing under
this vocabulary — is unchanged and is *strengthened*; the premise has an expiry date and should
say so.

Then add the **result block**: the hypothesis's structural half, the falsifier clauses that held
and the one that did not (§0), and **this plan's** Version accounting table **measured against the tree**
rather than predicted.

### Acceptance criteria

- Every one of spec §11's six amendments is applied; `grep -n 'On Linux the same call returns' docs/design/sandbox-crate.md` returns nothing.
- Every `[predicted]` tag in `sandbox-linux.md` §5 is resolved to `[measured]` or the item is
  deleted. A `[predicted]` left standing after Task 5 ran is a documentation defect.
- `docs/experiments/README.md`'s Linux row carries a result, and its *Measurement* clause matches
  what the suite actually does.
- CLAUDE.md's deferred list no longer names Linux sandboxing among the deferred capabilities, and
  the paragraph records the delta table below with the real numbers.
- `python3 scripts/check_boundaries.py` green.

---

## Version accounting — PREDICTED

Predicted before implementation, deliberately, so Task 6 records which predictions were wrong.
This project's accounting exists to measure deltas, not to be right.

### The zeros, and the argument for each

| Constant / count | Today | PREDICTED | The argument |
|---|---|---|---|
| New crates | — | **+0** | A backend is a `match` arm, not a crate. |
| `ALLOWED["sandbox"]` | `set()` | **unchanged** | Still zero internal dependencies. |
| `EXTERNAL["sandbox"]` | `set()` | **unchanged** | Falsifier clause 2. bwrap is an external *binary*, not an external *crate* — the same relationship `sandbox-exec` has had since day one. |
| `cargo tree -p hephaestus-sandbox -e normal` | **1 line** [measured] | **1 line** | Same. |
| `Cargo.lock` packages | **166** | **+0** | Same. *(Counted off the tree on 2026-09-19: `grep -c '^\[\[package\]\]' Cargo.lock`. An earlier draft of this row said **161**, which was hooks' closing figure in CLAUDE.md and has since moved — a baseline copied from a write-up rather than measured. Task 6 compares against 166.)* |
| `scripts/check_boundaries.py` rows | — | **+0** | No new crate, no new dependency, no new layer. |
| `events::SCHEMA_VERSION` | 7 | **+0** | The enforcement label never reaches the wire as a typed value. `ToolCallDispatched` carries no sandbox field at all, and the one field shaped to carry the label — `ErrorSource::Sandbox { label: String }` (`crates/events/src/error.rs:73`) — is a `String`, so a new `Backend` arm, a new `Caveat` and a new `Unenforced` variant would be *different bytes in an existing field*. **Stronger than that, and corrected from an earlier draft that implied the label flows today: `ErrorSource::Sandbox` is constructed NOWHERE in the workspace, and `SandboxedExec::last_enforcement()` — the accessor that would feed it — has no non-test caller** (spec §8.4). So the label reaches no wire field at all. The zero is unaffected either way; the argument is, and the weaker version was being used to carry it. |
| `protocol::PROTOCOL_VERSION` | 19 | **+0** | Same argument; no method, response or notification is involved. |
| `server::DB_SCHEMA_VERSION` | 2 | **+0** | Nothing new is persisted. |
| `Request::METHODS` / `Response::VARIANTS` / `Notification::METHODS` / `Capability` arms / `ErrorData::VARIANTS` / `SurfaceEvent::VARIANTS` / `JournalEvent::VARIANTS` | 22 / 21 / 3 / 12 / 17 / 5 / 36 | **all +0** | A second sandbox backend is invisible above `core`. |
| `Enforcement` variants | 3 | **+0** | The three levels are about *degree*, not about *backend*. That `Partial` carries `backend` as a **field** rather than there being a `PartialSeatbelt` variant is the parent design anticipating exactly this, and this row is the receipt. |
| `Network` variants | 1 | **+0** | Falsifier clause 4, and the experiment's positive result: the vocabulary did not have to widen to describe Linux. |
| `Reads` variants | 1 | **+0** | Same. |
| `PolicyError` variants | 2 | **+0** | Canonicalization and absoluteness are platform-independent. |
| `crates/events`, `crates/protocol`, `crates/tools`, `crates/providers`, `crates/server`, `crates/vcs`, `crates/mcp`, `crates/hooks`, `crates/tui`, `crates/cli`, `crates/gateway`, `web/` | — | **0 lines each** | **Not a `#[non_exhaustive]` bet, and an earlier draft mis-stated the mechanism.** `hephaestus-sandbox` has exactly **one** dependent in the whole workspace — `crates/core/Cargo.toml` — and `ALLOWED` grants the edge to `core` alone. None of the twelve paths in this row can name `Backend`, `Caveat`, `Enforcement` or `Unenforced` **at all**: not through an exhaustive match, not through a struct literal, not through a `use`. The prediction is therefore structural rather than probabilistic, and the only crate that can take a forced line from this item is `core` (its own row, below, predicts ≈45). The scar tissue this row was written under is real — diffs predicted `tui` +0 and got +23; compaction predicted `gateway` +0 and got +1; subagents predicted `cli` +0 and got +9; ctx-window's per-crate split was off by one — but every one of those bit through a type the crate **could see**, which is exactly the condition absent here. The `#[non_exhaustive]` payoff is real and belongs in the row below: it is what keeps **`core`'s** own matches compiling, and §6.1 moves the two known per-backend facts onto `Backend` so `core` never writes a `_` arm whose answer would be silently wrong for a third backend. |

### The non-zeros

| Count | Today | PREDICTED | Note |
|---|---|---|---|
| `Backend` arms | 1 | **2** (+1) | `LinuxBubblewrap`. |
| `Backend` public methods | 2 | **5** (+3) | `interpreter`, `runner_error_prefix`, `runner_failure_exit_codes` (spec §6.1). |
| `Caveat` variants | 1 | **2** (+1) | `DeviceNodeWrites`. **Not +2** — `HardLinkTraversal` is predicted shared (spec §5.1). This is the single most likely prediction to be wrong, in either direction, and Global Constraint 19 is what makes being wrong cheap. **Measured 2026-09-23: 1 (+0). Wrong, as flagged.** `HardLinkTraversal` is shared; `DeviceNodeWrites` was refuted and deleted (Task 5 RESULT). |
| `Unenforced` variants | 1 | **2** (+1) | `BackendUnavailable` — **and it ships with zero production constructors**, because no startup probe exists for either backend and this item does not add one (spec §4.3). That is the `Enforcement::Full` shape, deliberately, and it is paid for the same way: the spec says so outright, `confine_never_mints_backend_unavailable` (Task 2 test 9) pins it, and §10 Q5's ruling names the trigger. Task 6 reports it as such rather than as a variant in use. |
| Public consts in `sandbox` | 2 | **3** (+1) | `BWRAP`. |
| `crates/sandbox/src/` new files | — | **1** | `bwrap.rs`. |
| `crates/core/src/sandboxed.rs` | — | **≈45 lines** | ≈25 doc comment (falsified prose), ≈8 signature + body of `is_runner_failure`, ≈12 test. **Production `SandboxedExec::run`: 0.** This is falsifier clause 3 holding for the seam and failing for the classifier (spec §0), and the split is the result. |
| `crates/sandbox/tests/` | 1 file | **1 file, renamed** | `seatbelt_enforcement.rs` → `enforcement.rs`; 11 tests → **13** (test 12 `device_node_write_is_not_blocked`, test 13 `bwrap_runner_failure_signature_is_what_the_table_claims`, both `cfg(target_os = "linux")`); **three bodies take a one-token substitution** (tests 2, 3, 5 — all three hard-code `"Operation not permitted"` today, verified at `:108`, `:129`, `:180`) and **one body is rewritten** (test 10). An earlier draft of this row said "11 → 12, one body changed" on both counts. **Measured 2026-09-23: renamed, 13 tests, but test 12 is `dev_is_a_fresh_minimal_devtmpfs`** (it replaced `device_node_write_is_not_blocked` when that caveat was refuted), and **four** bodies take the substitution — tests 2, 3, 5 **and 11** (old `:342`). |

---

## Open questions carried from the spec

§10 Q1 (Landlock's reversal condition, and measuring its dependency tree first), Q2
(`--die-with-parent` / `--new-session` declined on vocabulary-exactness grounds — **re-argued**,
because the "`core` already imposes a timeout" mitigation the first draft cited is false:
`LocalExecOperations::run` kills only the immediate `bash` and never its descendants), Q3 (Ubuntu
24.04's AppArmor userns gate, unmeasurable from this host — its *consequence* is now ruled in
spec §4.2 even though its answer is not), Q4 (the caveat set is predicted and the backend must not
ship until Task 5 measures it, now extended to the runner signature by Global Constraint 19a).

**Q5 is now ruled** (spec §10 Q5): `core` starts, emits one loud startup notice naming the backend
and its interpreter, and lets each call fail closed. It was the only question that blocked
anything, and what it blocked was not a task — it was `Unenforced::BackendUnavailable`, which
this item ships with no production constructor and which without a ruled Q5 would be a variant
with no schedule. **Ruling it does not add work here**: Task 4 still wires only the classifier,
and nobody in this plan writes the startup probe. It is a coordinator default in hooks.md §13.1's
sense — binding, reversible, and the maintainer's to overturn.

---

## After Task 6

Not part of this plan:

- **The startup availability probe itself** (§10 Q5). `core` or `cli` stats
  `Backend::LinuxBubblewrap.interpreter()` once and mints `Unenforced::BackendUnavailable` if it
  is missing. The variant and the accessor ship here; the probe does not — so on the day this
  item lands, `confine_never_mints_backend_unavailable` is the only thing standing between that
  variant and a stub, and this bullet is its schedule. Two things the probe's task inherits and
  should not re-derive: it emits a **notice**, it does not gate (Q5's ruling), and a `stat` can
  see a missing package but **not** a denied user namespace (spec §4.2) — if the maintainer wants
  the latter, the probe becomes a one-child-process spawn and that is `core`'s to own, never this
  crate's.
- **Wiring the label anywhere at all** (spec §8.4). `SandboxedExec::last_enforcement()` has no
  non-test caller and `ErrorSource::Sandbox` is constructed nowhere, so parent §7's *"record the
  label"* has been unmet since the macOS backend landed. Not this item's work — it touches an
  event's contents and nothing about it is backend-specific — but it is the same trigger as the
  probe, since both are "`core` learns to say what the sandbox reported", and a second backend is
  a good moment for someone to notice that neither says anything yet.
- **Windows.** codex has a `WindowsRestrictedToken` backend (`reports/codex.md:40`) and refuses to
  run rather than silently weakening a policy it cannot enforce (`:136`). CLAUDE.md's
  "v1 is Unix-only" stands; this item does not weaken it.
- **Network control and read restriction** — still outside the vocabulary (parent §3.3, §3.4),
  and now with a second backend's worth of evidence that the vocabulary was cut in the right
  place: Landlock could not express them in the generations codex targeted, and bwrap needed no
  new marker to describe what it does.

---

## Amendments

*(Appended during execution. Each entry: what was found, what changed, and which ruling or
prediction it falsifies.)*

None yet — this plan has not been executed.

### Amendment 1 — the `grep -n 'cfg(target_os' bwrap.rs` acceptance check is a false positive (2026-09-19, Task 1 / `df546b6`)

Task 1's acceptance criteria include a literal `grep -n 'cfg(target_os' crates/sandbox/src/bwrap.rs`
expected to return nothing, as the mechanical check on Global Constraint 17. **It returns a hit,
and the constraint holds anyway.** `bwrap.rs`'s module doc comment *names* the constraint —
`` `cfg(target_os = …)` `` in backticks, prose describing why the file carries none — and a
textual grep cannot tell a doc comment from an attribute. There is no `#[cfg]` attribute of any
kind in the file, which is what the constraint actually forbids. Recorded rather than fixed:
the alternative is either a doc comment that cannot name the rule it is explaining, or an
acceptance check that greps for `#[cfg(target_os` (attribute form) instead. **The second is the
correct repair** and is what a future plan of this shape should write; nothing in the tree was
touched to make a grep happier. Found by the Task 1–3 verifier, not by the implementer.

### Amendment 2 — Task 5 did not run, and three of Task 6's acceptance criteria are consequently unmeetable (2026-09-19, Task 6)

The Docker daemon failure (Task 5's header above) leaves Task 6 with acceptance criteria written
on the assumption that the measurement happened. They are **not** waived and **not** quietly
dropped; each is recorded with what was written instead.

| Task 6 acceptance criterion | State | What Task 6 did |
|---|---|---|
| Every one of spec §11's amendments applied; `grep -n 'On Linux the same call returns' docs/design/sandbox-crate.md` returns nothing | **MET** | All nine applied as dated paragraphs; the §9 example replaced (grep returns nothing). Two of the nine assert Linux behaviour and carry **[predicted]** in the parent, which the criterion did not anticipate and which is the honest form. |
| Every `[predicted]` tag in `sandbox-linux.md` §5 resolved to `[measured]` or deleted; *"a `[predicted]` left standing after Task 5 ran is a documentation defect"* | **UNMEETABLE — and the criterion's own precondition is the reason** | Task 5 did not run, so every §5 tag stands. The criterion is conditional on its own clause and was read that way: upgrading a tag here would have been the documentation defect. §5 gains a dated note saying the ruling is **overdue**, not satisfied. |
| The experiments row carries a result, and its *Measurement* clause matches what the suite actually does | **MET, with the Measurement clause's status corrected** | The row carries a **partial** result. Its Measurement clause describes a suite that was never re-pointed, so the clause is now marked as the pre-registration it is, rather than as a description of the tree. |
| CLAUDE.md's deferred list no longer names Linux sandboxing | **DELIBERATELY NOT DONE** | Linux sandboxing **stays** on the deferred list. Its hypothesis is not confirmed (sandbox-linux.md §0.1); graduating a row whose behavioural half has never been observed is exactly the move CLAUDE.md's deferred-capability rule exists to prevent. The paragraph instead records the partial landing, the measured delta table, and the one outstanding task. |
| `python3 scripts/check_boundaries.py` green | **MET** | Unchanged and untouched by this plan; last run green by the coordinator at `a679364`. |

Two further deviations from the written Task 6 file list, both narrowings:

- **`README.md`'s `sandbox` row and CLAUDE.md's crate-table row were not edited.** Both describe
  the crate as *"macOS Seatbelt, file writes only"*. That is now incomplete in the source and
  **still accurate about what has been measured**, and a one-line summary is the worst place to
  carry a `[predicted]` qualifier. They change when Task 5 does.
- **`docs/design.md` was not edited.** Its 2.6 ruling already says *"macOS Seatbelt first,
  Landlock/bwrap later, behind the orchestrator seam"* — nothing in this item contradicts it, and
  no amendment in spec §11 names it.

### Amendment 3 — the Version accounting predictions were all correct, which is itself the finding (2026-09-19, Task 6)

Every row of the PREDICTED table above matched the tree: `Backend` 1 → **2**, `Backend` public
methods 2 → **5**, `Caveat` 1 → **2**, `Unenforced` 1 → **2**, public consts 2 → **3**, one new
file, `Enforcement` / `Network` / `Reads` / `PolicyError` / all three version constants / crates /
boundary rows / external dependencies **+0**, `cargo tree -p hephaestus-sandbox -e normal` still
**1 line**, `Cargo.lock` still **166** packages (the 166-vs-161 baseline correction in the table
above was the right call). `crates/core/src/sandboxed.rs` came in at **+101/−28** against a
predicted **≈45 lines**, which is the one number that missed and it missed by writing more test
and more doc comment than predicted, not more production code — production `SandboxedExec::run`
was **0** as predicted. The twelve-crate zero row held, for the structural reason it gave rather
than by luck: nothing outside `core` can name these types at all.

This series has a history of per-crate zero predictions failing (`tui` +23, `gateway` +1, `cli`
+9), and the row that predicted this one argued it was structural rather than probabilistic. It
was. **The table's predictive record on this item is not evidence that prediction is easy — it is
evidence that the untested half is the behavioural half**, which is precisely the half Task 5
owns and precisely the half that has no numbers in it.

### Amendment 4 — Task 5 ran, and the behavioural half moved one row (2026-09-23, Task 5)

Amendment 3's closing sentence was right. Once the behavioural half was measured, one row
changed: `Caveat` variants is **1**, not 2, because `DeviceNodeWrites` was refuted and deleted.
The row flagged as "the single most likely prediction to be wrong" was the one that was wrong.
The test file's row changed in content, not count: 13 tests, but test 12 is
`dev_is_a_fresh_minimal_devtmpfs` and four bodies (not three) take the denial-string
substitution. `hephaestus-sandbox` on macOS is **62** tests (was 63; the deleted test guarded
the deleted caveat). Every other row stands. Of Amendment 2's open rows: §5's tags are now
resolved, and the experiments row now carries a measured result. The CLAUDE.md deferred list and
the README/CLAUDE.md `sandbox` crate rows, which Amendment 2 said "change when Task 5 does", are
now edited: Linux sandboxing is removed from CLAUDE.md's deferred-capabilities list, its own
CLAUDE.md block states the 13/13 container result (root and unprivileged), `--dev /dev` in the
argv and the `[HardLinkTraversal]`-only caveat set, and both `README.md`'s and CLAUDE.md's
`sandbox` crate-table rows now say "macOS Seatbelt + Linux bubblewrap". **Done.** Details: Task
5's RESULT block.
