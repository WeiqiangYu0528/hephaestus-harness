# Implementation Plan — Auto mode (`PermissionMode::Auto`, the Auto sandbox, one widened cell)

**STATUS: IMPLEMENTED 2026-09-25 (Revision 4). NOT CLOSED — Task 12's hand-check ran 2026-09-25
(H1–H7) but H8 and the non-hand-driven items (TUI, CLI startup flag, Linux in the real UI) are
still owed.**
Tasks 0, 0b, 1, 2, 4–10 and 13 have landed; implementation review 1's fixes land with the gate
commit. Task 11 (this closure) is written below. The item closes only after Task 12 records
H1–H12 in spec §0.1. *(Old status line: "PLANNED 2026-09-24, Revision 4. Task 0 landed. Tasks 1
and 4 are in flight.")*

## Result — closure (Task 11, 2026-09-25)

**GATE RESULTS (2026-09-25, review fixes commit `fb4d94d`):** macOS — `cargo nextest run
--workspace` 3124/3124 passed (4 skipped); `cargo clippy --workspace --all-targets -D warnings`
clean; tokio in core/server 0; `scripts/check_boundaries.py` OK; `npm --prefix web run check` 1171
passed. Linux container (Docker `rust:1-bookworm`, bubblewrap 0.8.0, git 2.39.5, unprivileged
user): core 465, sandbox 77 unit + 25 enforcement, vcs 73, `auto_mode_e2e` 12,
`permission_modes_e2e` 9 — all passed. The earlier two-test eviction flake did not recur.

### What shipped

| Commit | Task | What |
|---|---|---|
| `4a50487` | 0 | `crates/vcs`: every override via `GIT_CONFIG_COUNT`; `core.fsmonitor=`; per-driver filter blanks + `required=false`; `core.hooksPath=/dev/null`; explicit `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` |
| `2e00f23` | 1 | `Network::Denied`; macOS `(deny network-outbound)`, `(deny user-preference-write)`, `(deny file-ioctl (literal "/dev/tty"))`; Linux `--unshare-net`, `--tmpfs /run`, `--new-session`; label says `network denied` |
| `324ddc2` | 2 | read-only carve-outs (`ReadOnlyKind::{Subpath, Literal}`), order-sensitive on both backends |
| `d4d5b6d` | 4 + 5 + spec | `PermissionMode::Auto`, both bumps, web records |
| `183c9d8` | 0b | `write`/`edit` ask outside the project and on the protected list, every mode (`core::containment`) |
| `4c5383d` | 9 | web: Auto in the chip cycle, tooltip, `auto · sandboxed · offline` card tag |
| `a24fc08` | 10 | TUI: Auto in the Shift+Tab cycle, `auto · sandboxed` status segment |
| `1d79f66` | 6 + 7 | the one widened cell; one sandbox policy per mode, set per turn |
| `3b564fe` | 8 + 13 | Auto refused on unenforced hosts; per-mode sandbox at every turn site; `--permission-mode` and `[permission] default_mode` |
| *(gate commit)* | review 1 | the fixes listed next |

### Implementation review 1 — no blockers, fixes landing with the gate commit

1. **Linked worktrees and submodules broke Auto.** `.git/config` and `.git/hooks` are now probed
   only when `.git` is a directory.
2. **Absent `.git/hooks`.** In Auto only, the harness creates it empty when it builds the policy
   (`sandbox::ensure_dir`). Then both backends protect it.
3. **A symlinked protected literal could be replaced.** macOS now protects the *name* (a literal
   deny blocks direct write, `rm` and recreate). Linux protects only the resolved *target*, and
   only when it is inside the roots. It never binds the link name: doing so made bwrap refuse to
   start for absolute symlinks (a regression the re-review caught). **So on Linux the name can
   still be removed and recreated.** Recorded gap, with a test.
4. **A model-created repo.** The server skips the Head capture when the Baseline was
   `NoRepository`. The capture refuses a repo whose local config has `[include]`/`[includeIf]`
   (cost: such repos lose the per-turn diff view). The repo is resolved once, by one clean
   `git rev-parse --absolute-git-dir --git-common-dir --show-toplevel` with inherited `GIT_*`
   removed. The toplevel must be the root or its ancestor, which rejects `core.worktree` tricks.
   Then `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` are pinned. Linked worktrees work (the
   re-review caught a regression that had refused them in every mode).
5. **The threaded (production) turn path** now has Auto sandbox tests, with positive controls.
6. **`.git/commondir` and `.git/config.worktree` are read-only in Auto.** macOS: even when
   absent. Linux: only when present. Absent ones can be created on Linux — a tracked gap (below).
7. **bwrap is probed at runtime** (`sandbox::probe_backend`, cached), and only when Auto is
   requested. The probe argv does not yet carry Auto's exact flags (open nit).
8. **CLI.** Accepts `--permission-mode=VALUE`; a missing value is an error. A startup notice names
   the config file when `[permission] default_mode = "auto"` came from config. Unknown
   `[permission]` keys are ignored, like every other config key (by design).
9. **Seed-append failure** leaves the session in Ask and prints a notice (`eprintln`).

### What the build refuted or changed, against the predictions

- **Task 0's single-probe shape was not enough.** Review 1 found the repo must be resolved once
  and pinned (item 4). Two regressions (worktrees refused; bwrap refusing absolute-symlink binds)
  came from first fixes and were caught only by re-review.
- **"Protect the path" means different things on the two backends.** macOS protects a name. bwrap
  can protect only an existing inode, so Linux protects targets and cannot stop a name being
  replaced or an absent file being created. The spec's Linux absent-path gap (§10 item 11) now
  covers `commondir`, `config.worktree` and symlinked names too.
- **The startup probe was predicted "not this item"** (What this plan owns). It shipped, because
  `confine` alone reported Linux as enforced on hosts where bwrap cannot start.
- **Public sandbox API grew more than §9 predicted:** besides `ReadOnlyKind`/`ReadOnlyPath`, three
  new `pub fn`s (`probe_backend`, `is_directory`, `ensure_dir`) and `Enforcement::network` /
  `Backend::caveats_for`. None is on the wire.
- **An `[include]` repo loses its diff view.** Not predicted; the price of closing the include race.

### Version accounting — MEASURED (read off the working tree, 2026-09-25)

| Constant / census | Predicted | Measured |
|---|---|---|
| `events::SCHEMA_VERSION` | +1 (9 → 10) | **9 → 10** ✓ |
| `protocol::PROTOCOL_VERSION` | +1 (21 → 22) | **21 → 22** ✓ |
| `JournalEvent::VARIANTS` / `SurfaceEvent::VARIANTS` | +0 (38 / 5) | **38 / 5** ✓ |
| `Response::VARIANTS` / `ErrorData::VARIANTS` | +0 (22 / 18) | **22 / 18** ✓ |
| `PermissionMode` arms | 2 → 3 | **3** ✓ |
| `sandbox::Network` / `Caveat` / `PolicyError` | 2 / 2 / 3 | **2 / 2 / 3** ✓ |
| `sandbox::ReadOnlyKind` | new | **new** (`Subpath`, `Literal`) ✓ |
| other new public sandbox items | none predicted | **`probe_backend`, `is_directory`, `ensure_dir`, `Enforcement::network`, `Backend::caveats_for`** ✗ |
| crates / `Cargo.lock` packages | +0 (13 / 166) | **13 / 166** ✓ |
| `web/src/wire/generated/` | +0 new, ≥1 modified | **0 new, 2 modified** (`PermissionMode.ts`, `kinds.ts`) ✓ |
| `hephaestus.toml` keys / CLI flags | +1 / +1 | **+1 / +1** ✓ |

### Tracked follow-ups (none blocks the gate; each has a trigger in spec §10/§11)

1. **Linux: absent `.git/commondir` / `.git/config.worktree` can be created.** A planted
   `commondir` can redirect the user's *next host-side* `git commit` to a planted hooks dir. The
   harness's own capture is immune (it pins paths).
2. **Linux: absent `hephaestus.toml` / `.mcp.json` can be created** (spec §10 item 11, unchanged).
3. **Linux: a symlinked protected name can be removed and recreated** (review item 3).
4. **Attach notice.** Attaching, with no flag, to a daemon already started in Auto prints nothing.
   Needs a protocol change; deferred.
5. **Probe argv** lacks Auto's exact flags (`--unshare-net`, `--tmpfs /run`, `--new-session`).
6. **TIOCSTI** defense is predicted, not reproduced. Owes a real-tty probe on both backends.
7. **osascript / `open` (H8)** — still unmeasured; Task 12 with the maintainer present.
8. **Symlink check-then-use race** for `write`/`edit` (spec §10 item 2) — deferred repair.
9. **Linux eviction flake.** `step::…oversized_child_message…` and
   `turn::tests::worked_example_matches_the_spec` failed in 2 cold, fresh-container, non-root
   runs. Not reproduced in 9+ warm runs. **Unexplained.**

### Amendments applied by this task

Spec status + §0.1 + §10 (this commit). permission-modes.md §3.1 (Refusals 1 and 2), §4, §5.4.
sandbox-crate.md §3.4, §5.4. sandbox-linux.md §3.5. diffs.md §2.7. cli-crate.md (flag/key).
events-crate.md §8.2. experiments/README.md (Permission modes row). CLAUDE.md (decorator
paragraph, refusal ground, sandbox row, a new Auto status paragraph). README.md (sandbox row).

**Owed, because this pass is docs-only and may not touch `.rs` files:** the three code-doc
amendments — `crates/tools/src/path.rs` module doc (name `core::containment`),
`crates/sandbox/src/seatbelt.rs` `PROFILE_PREAMBLE` doc (it still says *"Rule order itself does
not matter"*; spec §7 measured that it does for nested rules), and the doc of
`auto_edit_would_be_a_no_op` in `crates/core/src/policy.rs` (Refusal 1's ground now holds inside
the project only). `crates/vcs/src/git.rs` and `crates/events/src/mode.rs` were amended by their
own tasks. `docs/design/vcs-crate.md` does not exist; diffs.md §2.7 carries that text.

Spec: **[docs/design/auto-mode.md](../design/auto-mode.md)** — authoritative. This plan sequences
its rulings and does not re-open them. **Spec §12's six questions are ratified (Q1–Q4
2026-09-23, Q5 and Q6 2026-09-24)** — no cheap-exit branch remains: the `.git` carve-out (Q1) ships with
the hooks/config/`.git`-literal shape, the CLI flag/config default (Q2) ships as Task 13,
`--tmpfs /run` (Q3) ships in Task 1, the macOS loopback cost (Q4) is accepted, and local git
history is **destructible** in Auto (Q5 — stated, not defended). **Q6 (2026-09-24):** `write`/`edit`
ask outside the project in every mode (Task 0b).

## Revision 4 (2026-09-24) — changelog

- **Q6 (maintainer, 2026-09-24): `write`/`edit` Ask when the target is outside the project, in
  every mode** (spec §10.5, §12 Q6). Today the model can write `~/.bashrc`,
  `~/.ssh/authorized_keys` or `$HEPH_STATE_DIR/hooks.json` without asking, in Ask and in Auto.
  - `resolve` is lexical: `resolve_is_not_containment`, `resolve_dotdot_can_climb_above_cwd`.
  - `AllowlistPolicy::decide` (~:291) returns `Allow` for every tool except `bash` and the MCP
    tools.
  - Precedent: codex `apply_patch` (`core/src/safety.rs:60`, `:121`) and claude-code `acceptEdits`
    (`CHANGELOG.md:4043`, `:1920`).
- **Task 0b rewritten as "file-tool containment + protected paths"**:
  - "The project" is the sandbox's writable roots (cwd + `temp_dir()`), built by one new
    function, `containment::session_writable_roots`. `SandboxedExec::new` calls it too. The temp
    dir does not ask (codex's `workspace_write`).
  - Canonicalization reuses Revision 3's longest-existing-ancestor walk. It runs through
    `SandboxPolicy::new`, so `core` still names no `std::fs`.
  - The containment compare is case-sensitive. The protected-list compare is case-insensitive.
  - The check lives inside `AllowlistPolicy::decide` (GC 16's order unchanged, GC 15 intact).
  - Scope: `write`/`edit` only. `memory` is excluded, with the reason given.
  - Verbatim Ask summaries. 30 binding test names. The existing tests it touches are named.
  - Still one Sonnet-sized task, because both checks share one resolver.
- **Graph:** T0b starts **after T4 lands** (T4 is in flight on `policy.rs`). It is one agent at a
  time with T6 on `policy.rs`. It lands **before T7**, which now builds its roots from 0b's
  function and shares `sandboxed.rs`. 0b is still independent of Auto's semantics: it ships even
  if Auto slips.
- **Task 12:** H1b (Ask) and H3b (Auto): a `write` to `$HOME/heph-hc-probe.txt` asks.
- **Task 11:** new amendments: permission-modes.md §3.1 Refusal 1's "already `Allow`" ground,
  CLAUDE.md's copy of it, and `tools/src/path.rs`'s module doc.

## Revision 3 (2026-09-24) — changelog

- **Q5 (maintainer, 2026-09-24): git history is destructible in Auto — accepted** (claude-code's
  precedent). Measured: `rm -rf .git` under the Auto profile leaves only `config hooks`, host
  `git log` → *not a git repository*, both backends; `refs/hephaestus/turns/*` go too. Task 9's
  tooltip and Task 4's prelude (spec §8.4) now say *"pushed work is safe; local history is not
  protected"*. Task 7 adds a test that **documents** the gap (`auto_exec_rm_rf_dot_git_is_not_prevented`).
- **Task 2 bwrap shape corrected** (round-2 finding, re-measured): a **directory** `Literal` emits
  a writable self-bind `--bind P P` **before** every `--ro-bind`; a **file** `Literal` emits
  `--ro-bind P P`; an **absent** `Literal` is skipped on bwrap (mounting over it leaves a host
  file — measured) and emitted on Seatbelt (a `literal` deny on an absent path blocks creation —
  measured). The plan's old `--ro-bind .git .git` broke commit; hooks+config ro-binds alone let
  `mv .git .g` succeed. Argv test pins the order; Task 3 adds the `mv .git` check.
- **Task 0 rewritten to the rework shape**: `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n` for every override
  (a `=`-named driver bypassed the sq-quoting), `--name-only -z` enumeration, lazy in `capture`,
  explicit `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` (commondir race 16/60 → 0/60),
  `filter.<n>.required=false` (git-lfs exit 128 otherwise), `core.hooksPath=/dev/null` load-bearing
  (`update-ref` → `reference-transaction`), `apply --check` dropped from the production list. Four
  new binding test names; residual race sources stated.
- **Carve-out set gains `hephaestus.toml`** (a sandboxed write of `base_url` redirects the next
  daemon's traffic + `HEPH_OPENAI_API_KEY`), and `hephaestus.toml`/`.mcp.json` are requested
  **whether or not they exist** (Task 7). Linux absent-path gap named (spec §10 item 11).
- **Task 0b**: canonicalize-longest-existing-ancestor + case-insensitive compare; list extended
  (`.git/commondir`, `.git/config.worktree`, `.git` file, `hephaestus.toml`, `.mcp.json`); case and
  symlink tests; no longer cites Task 6's test (Task 6's lattice covers the cell on its own).
- **Task 13 reshaped**: the five `AgentConfig` literal sites named; effective default lives on
  `Server` (`set_default_mode`, beside `set_max_turns`) because `AgentConfig` is `None` on
  discovery-only daemons; `spawn_daemon` forwards the flag; the refusal is a pure helper taking
  `Option<String>`; seeding is client `session/create` only.
- **Nits**: Task 4 "seven files" → nine; Task 1's bwrap flag-order sentence made unambiguous; Task 3
  now runs after T0, T2, T7 and includes `-p hephaestus-core` (it named core tests it did not run);
  T0b serializes with T4 as well as T6 on `policy.rs`.

## Revision 2 (2026-09-23) — changelog

- **New Task 0 (early, independent): harden `crates/vcs` against git-config code-execution.** The
  reviewer's blocker (spec §10.1): a planted `.git/config` filter/`fsmonitor` runs host-side on the
  next `vcs::capture`. Ships even if Auto slips. Not gated on any other task.
- **New Task 0b: policy — `write`/`edit` to `.git/config` / `.git/hooks/**` = `Ask` in every mode**
  (spec §10.5, recommended). Small `AllowlistPolicy`/`ModePolicy` addition. Core, not sandbox.
- **New Task 13: `--permission-mode auto` CLI flag + `[permission] default_mode` config key** (Q2),
  with the refusal on a non-enforcing host.
- **Task 2 reshaped**: the carve-out is `.git/hooks` (subpath) + `.git/config` (literal) + the
  `.git` **path literal** + `.mcp.json` — **not** the whole `.git`. Keeps `git commit` working
  (measured). No longer droppable.
- **Task 1 expanded**: besides `Network::Denied`, the Auto policy variant also emits
  `--tmpfs /run` + `--new-session` (Linux) and `(deny user-preference-write)` +
  `(deny file-ioctl (literal "/dev/tty"))` (macOS). `UnixSocketsReachable` narrowed, not deleted.
- **Task 4 file list**: add the historical delta-pin extensions in
  `crates/events/src/surface.rs` (~:1058), `crates/events/src/hooks.rs` (~:411) and
  `crates/protocol/src/lib.rs` (~:547).
- **Task 3 (container) + Task 12 (hand-check)**: add the measured checks — `git commit` works in
  Auto; a planted `.git/config` filter does **not** run on the next snapshot; `defaults write`
  fails in Auto; `--tmpfs /run` hides `/run/user/*`.

Form and conventions: [permission-modes-plan.md](permission-modes-plan.md) (the house style this
copies), [sandbox-linux-plan.md](sandbox-linux-plan.md) Task 5 (the container recipe Task 3 reuses).

Fifteen tasks (0, 0b, 1–13). Twelve are for one coding agent each; three (3, 5-step-1, 12) are run
by the coordinator. **Coding agents cannot run `cargo` or `npm`.** So every task names its files, the
exact API and strings, the tests to add by name, and the gate the **coordinator** runs after the
agent returns. An agent that is unsure of a signature reads it; it does not guess.

**Task 0 (vcs hardening) and Task 0b (file-tool containment + protected paths) are independent of
Auto.** They close pre-existing holes in Ask (spec §10.1, §10.5) and ship even if Auto slips. Task 0
has landed. Task 0b waits only on file contention: T4 is in flight on `policy.rs`. Everything else is
the Auto arm proper.

---

## What this plan owns

| Scope | Owner |
|---|---|
| `PermissionMode::Auto`, the Auto sandbox (`Network::Denied`, `--tmpfs /run`/`--new-session`, macOS `user-preference-write`/`file-ioctl` denies, the `.git`+`.mcp.json`+`hephaestus.toml` carve-out), `ModePolicy`'s one widened cell, the Auto prelude, the chip/TUI cycle, the per-card tag | this plan |
| Harden `crates/vcs` git invocations against config code-execution | **this plan — Task 0** (spec §10.1) |
| `write`/`edit` = `Ask` outside the project (the sandbox's writable roots) **and** on the protected list (`.git/config`, `.git/hooks/**`, `.git/commondir`, `.git/config.worktree`, `.git` file, `hephaestus.toml`, `.mcp.json`), every mode | **this plan — Task 0b** (spec §10.5, §12 Q6) |
| `--permission-mode auto` CLI flag + `[permission] default_mode` | **this plan — Task 13** (spec §8.5, Q2) |
| A reviewer model on top of Auto | not started — spec §11 |
| An escape hatch / per-command network grant / per-host allowlist | deferred — spec §6, §11 |
| OS-level confinement of `write`/`edit`, and an open-time re-check against the check-then-use race; detached-child mode inheritance; the bwrap startup probe | not this item — spec §10 item 2, §11, §8.5, §4.2 |

**Not in scope, by ruling. A task that seems to need one of these has found a plan defect and
raises it:**

- No new `PolicyDecision` arm, no `gate`/`speculation_safe`/`run_step` parameter, no change to
  `Policy` or `Approver`. (Task 0b adds a `write`/`edit` containment + protected-path = `Ask`
  **decision inside `AllowlistPolicy::decide`'s body**. That is a new returned value on existing
  inputs, not a new arm, parameter or trait change, so it stays inside this constraint.)
- No change to `tools::catalog()` and no new `bash` parameter.
- No unsandboxed exec path. `SandboxedExec` stays the only runner.
- No string-matching of command output anywhere.
- No new `JournalEvent`, `Request`, `Response`, `ErrorData`, `Notification`, `Capability`,
  `SurfaceEvent`, DB column, crate, boundary row, or external dependency.
- No network toggle inside Auto (spec §5.2 — refused).

---

## Global Constraints

Binding on every task. Code comments cite them as `auto-mode-plan.md GC n`.

### Inherited from permission-modes-plan.md (same numbers there)

GC 1 no async runtime · GC 2 no `HashMap`/`HashSet` where order can reach output · GC 3
`SessionStore` single writer · GC 4 `Server::handle` stays pure — **the Auto check in
`session/setMode` is pure (a `confine` call on an empty argv, no IO) and adds nothing to CLAUDE.md's
dispatch-thread IO list** · GC 5 closed surface stays 5 · GC 7 every new `pub const` carries a
`PROVENANCE:` comment · GC 8 lints (`forbid(unsafe_code)`, `deny(missing_docs)`) · GC 9 test-first
· GC 10 amend the spec in the same commit · GC 13 one agent at a time on `crates/events` and
`crates/protocol` · GC 14 `Policy`/`Approver` unchanged · GC 15 `ModePolicy` is pure · GC 16 stack
order `NoAsk → ModePolicy → PinningPolicy → AllowlistPolicy` · GC 17 mode captured at turn start ·
GC 18 idempotent `setMode` · GC 19 `MUTATING_TOOLS` is a partition · GC 20 `bash` not in
`MUTATING_TOOLS` · GC 21 no `_` arm on `PermissionMode`, `PolicyDecision`, `Network`, `Caveat`,
`Enforcement`, `JournalEvent`, `Request`, `Response` · GC 22 web labels are fixed closed records ·
GC 23 scoped gates only; the coordinator runs the workspace gate once per batch and Playwright once
per pipeline.

**GC 6 is amended, not inherited:** see A2 below.

### Inherited from the sandbox plans

- `confine` does no IO. `seatbelt_argv`/`bwrap_argv` stay `pub(crate)`.
- No path is ever interpolated into Seatbelt profile text: roots and carve-outs are `(param …)`
  indirections supplied by `-D`.
- `Enforcement::{Full, Partial}` stay variant-level `#[non_exhaustive]` (unconstructible outside the
  sandbox crate). `Unenforced` stays constructible.

### Specific to this plan

- **A1. Agents do not run `cargo`, `npm`, or Playwright.** The coordinator runs each task's gate.
- **A2. Exactly one widened cell** (spec Ruling A0). `ModePolicy` produces `Allow` from a
  non-`Allow` only for (`Auto`, `bash`, inner `Ask`, `auto_sandbox.is_enforced()`). A lattice test
  counts widened cells and asserts **1**. Every Ask and Plan cell is unchanged.
- **A3. Ask and Plan sandboxes are byte-identical to today.** Asserted by comparing the generated
  profile/argv text for `session_sandbox_policy(cwd, Ask)` against `SandboxPolicy::new([cwd, tmp])`.
- **A4. Rule texts are verbatim.** macOS network rule: `(deny network-outbound)`; plus the Auto
  denies `(deny user-preference-write)` and `(deny file-ioctl (literal "/dev/tty"))`. Linux flags:
  `--unshare-net`, `--tmpfs /run`, `--new-session`. Carve-out: `(deny file-write* (subpath (param
  "READ_ONLY_n")))` for a `Subpath` and `(deny file-write* (literal (param "READ_ONLY_n")))` for a
  `Literal`, each emitted **after** every writable-root allow (spec §7: measured, order matters on
  macOS — the later rule wins). Linux, after every `--bind R R`: first a writable self-bind
  `--bind P P` per **directory** `Literal`, **then** `--ro-bind P P` per `Subpath` and per **file**
  `Literal` (spec §7: measured, order matters on Linux too — a self-bind after the ro-binds masks
  them). An **absent** `Literal` is emitted on Seatbelt and skipped on bwrap (spec §7.1).
- **A5. One `mode` value, two uses.** At every site that wraps a policy with a mode, the same
  variable feeds `agent.set_permission_sandbox(mode)`. Never re-read the fold in between.
- **A6. Bumps.** `events::SCHEMA_VERSION` and `protocol::PROTOCOL_VERSION` each move `N → N+1`
  exactly once, in Task 4, read off the tree (orientation: 9 → 10, 21 → 22).
- **A7. Real-sandbox tests** follow the existing gating in `crates/sandbox/tests/enforcement.rs`
  and `crates/core/src/sandboxed.rs`: they run on macOS and Linux; Linux ones are proven in the
  Task 3 container.

---

## Version accounting — PREDICTED (deltas; orientation off `4a710d5`)

| Constant / census | Delta | Orientation | Task |
|---|---|---|---|
| `events::SCHEMA_VERSION` | **+1** | 9 → 10 | 4 |
| `JournalEvent::VARIANTS` | +0 | 38 | — |
| `SurfaceEvent::VARIANTS` | +0 | 5 | — |
| `protocol::PROTOCOL_VERSION` | **+1** | 21 → 22 | 4 |
| `Request::METHODS`, `Response::VARIANTS`, `Notification::METHODS`, `ErrorData::VARIANTS`, `Capability` arms | +0 | —, 22, —, 18, — | — |
| `DB_SCHEMA_VERSION` | +0 | — | — |
| `PermissionMode` arms | **+1** | 2 → 3 | 4 |
| `sandbox::Network` variants | **+1** | 1 → 2 | 1 |
| `sandbox::Caveat` variants | **+1** | 1 → 2 | 1 |
| `sandbox::PolicyError` variants | **+1** | 2 → 3 | 2 |
| `sandbox::ReadOnlyKind` (new enum) | **new type** | — | 2 |
| `tools::catalog()` entries / params | +0 | — | — |
| `hephaestus.toml` keys (`[permission] default_mode`) / CLI flags (`--permission-mode`) | **+1 / +1** | — | 13 |
| crates / `check_boundaries.py` rows / external deps | +0 | 13 / — / — | — |
| `web/src/wire/generated/` | +0 new files, ≥1 modified | — | 5 |
| Model-visible bytes, all-Ask session | +0 | — | 4 (test) |
| `crates/vcs` git env (Task 0) | **overrides move to `GIT_CONFIG_COUNT`/`KEY_n`/`VALUE_n`; + per-driver blanks; + `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE`** | — | 0 |
| `AgentConfig` fields / `Server` setters | **+1 / +1** (`permission`; `set_default_mode`) | — | 13 |

Task 0 and 0b add **zero** to every wire/schema constant: a `crates/vcs` env change, and a
`crates/core` policy narrowing plus one `pub(crate)` module (`containment`) with no public export,
no enum and no version bump. Task 13's flag/key are not wire types.
Task 11 records the measured column beside this one. **Done 2026-09-25:** see "Result — closure"
at the top of this plan. Every predicted delta held; the public sandbox API grew more than
predicted.

---

## Task graph

```
T0  vcs hardening (independent) ── LANDED 4a50487
T0b core: file-tool containment + protected paths (independent of Auto's semantics;
    starts after T4 lands — policy.rs; one agent at a time with T6 on policy.rs; before T7)
T1 sandbox: network + Auto denies ──► T2 sandbox: carve-out (incl. absent literals, bwrap self-bind)
                                   │
T4 events+protocol: the arm ──► T5 regen + web records
   │   (T4 ∥ T1, T2)                │
   ├──────────────► T0b core: containment      (needs T4 — file only; before T7; not with T6)
   ├──────────────► T6 core: ModePolicy Auto   (needs T1, T4)            ┐ T6 ∥ T7
   └──────────────► T7 core: Auto sandbox      (needs T1, T2, T4, T0b)   ┘
                                 T3 coordinator: Linux container run (needs T0, T2, T7)
                                 T8 server (needs T6, T7)
                                 T9 web    (needs T5)            ┐ T8 ∥ T9 ∥ T10
                                 T10 tui   (needs T4)            ┘
                                 T13 cli/core/server: --permission-mode / config (needs T4, T6, T8) ∥ T9, T10
                                 T11 docs closure (after T0, T0b, T3, T8–T10, T13)
                                 T12 coordinator hand-check (last)
```

Only **Task 4** touches `crates/events` or `crates/protocol` (GC 13). T4 and T5 land in **one
commit** (the web check is red between them, as in permission-modes-plan.md Tasks 5+8).
`crates/core/src/policy.rs` is touched by T0b, T4 (one arm) and T6: **one agent at a time** on it.
T4 is in flight now, so T0b starts after T4 lands; T0b and T6 then go in either order, never together.
`crates/core/src/sandboxed.rs` is touched by T0b (one line) and T7: T0b first, because T7 builds its
roots from T0b's `containment::session_writable_roots`.
T13 touches `crates/server/src/dispatch.rs` after T8 has landed there, and
`crates/core/src/ingredients.rs`/`discovery.rs`, which no other task touches.

Task 0 and Task 0b hang off nothing semantically (independent of Auto). T0b's only edges are
files: T4 and T6 on `policy.rs`, and T7, which follows it on `sandboxed.rs`:

```
T0  vcs: neutralize git config code execution   (LANDED 4a50487 — closes a pre-existing Ask hole)
T0b core: write/edit Ask outside the project + on the protected list, every mode   (after T4, before T7)
```

---

# Part 0 — the pre-existing holes (independent of Auto; land first)

## Task 0: `vcs` — neutralize git config-driven code execution in every harness invocation

**Files:** `crates/vcs/src/git.rs` (`apply_environment` — the one env choke point — and its
`#[cfg(test)]` module), `crates/vcs/src/snapshot.rs` (`capture` does the lazy enumeration and hands
the result to the `Git` it runs; its own tests). Every `crates/vcs` subcommand already routes
through `Git::run`/`run_with_env` → `apply_environment`.

**The hole (spec §10.1, measured, git 2.50.1):** `hephaestus_vcs::capture` runs `git add -A` with a
temp index host-side, unconfined, twice per turn. A planted `.git/config` `[filter "x"] clean=<cmd>`
+ in-tree `.gitattributes` `* filter=x`, or `core.fsmonitor=<cmd>`, **executes `<cmd>` host-side** on
the next snapshot. `write`/`edit` are Allow and unsandboxed in every mode, so the model can plant it
unasked — this closes it in **Ask** as much as Auto.

**The shape (spec §10.1 — each point measured by the round-2 reviewer):**

1. **All overrides via `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_<n>` / `GIT_CONFIG_VALUE_<n>`** —
   the three existing ones (`core.quotepath=false`, `diff.external=`, `core.pager=cat`) move there
   too. No quoting scheme exists to get wrong: a driver name containing `=` bypassed the
   `GIT_CONFIG_PARAMETERS` single-quote scheme and ran.
2. **Unconditional keys:** `core.fsmonitor=` (blank), `core.hooksPath=/dev/null`,
   `core.sshCommand=`, `credential.helper=`, `core.editor=`, `core.askPass=`.
   **`core.hooksPath=/dev/null` is load-bearing**: `update-ref` runs the `reference-transaction`
   hook (measured). `commit.gpgSign` is irrelevant — `commit-tree` does not consult it.
3. **Filter drivers, enumerated lazily in `capture`** (never in `Git::new`, which stays IO-free):
   one `git config --name-only -z --get-regexp '^filter\.'` through `Git::run` (so it is
   scrubbed too), NUL-split; the driver name is the text between `filter.` and the last `.`. For
   each distinct name: `filter.<n>.clean=`, `filter.<n>.smudge=`, `filter.<n>.process=` (blank) and
   `filter.<n>.required=false` — without `required=false`, git-lfs's `required = true` makes
   `git add` exit 128 and the capture fails. **Stated cost:** LFS-tracked files are snapshotted as
   full working-tree blobs, not pointers. The agent picks how the list reaches `apply_environment`
   (a field on the `Git` `capture` builds, or a parameter) keeping `run`/`run_with_env`'s public
   signatures stable for `manifest.rs`/`render.rs`.
4. **Explicit `GIT_DIR` / `GIT_COMMON_DIR` / `GIT_WORK_TREE`** when `<root>/.git` is a
   **directory** — git then ignores a `.git/commondir` planted between enumeration and use
   (measured race: 16/60 runs before, 0/60 after).
5. **Production subcommand list** (for the doc comment): `rev-parse`, `config`, `add`,
   `write-tree`, `commit-tree`, `update-ref`, `diff`, `diff-tree`. **Not** `apply --check` (test-only,
   `render.rs`).

**Residual race sources — named in the doc comment, not claimed closed:** a driver name that
appears between enumeration and use via an `[include]`/`[includeIf]` target;
`.git/config.worktree` under `extensions.worktreeConfig`; `.git` being a **file** (no explicit
`GIT_DIR`, so the pointer is re-read per invocation).

**PROVENANCE** comments: cite spec §10.1 and the measured vectors (FILTER_RAN, FSMONITOR_RAN,
the `=`-name bypass, the commondir race, the `reference-transaction` hook, the lfs exit 128).

**Tests first (names binding), in `crates/vcs`'s own modules** (they need a real `git`, like the
existing `successful_run_captures_stdout`):

- `planted_filter_clean_does_not_run_on_add` — `.gitattributes` `* filter=x`, `filter.x.clean` =
  a command appending to a marker under the temp dir; run `capture`; marker absent.
- `planted_fsmonitor_does_not_run_on_add` — same, with `core.fsmonitor`.
- `enumerated_driver_names_are_blanked` — two drivers planted; both defeated.
- `driver_name_with_equals_is_blanked` — `[filter "a=b"]` with a marker command; marker absent.
- `planted_commondir_is_ignored` — `.git/commondir` pointing at an attacker common dir whose
  config names a driver/hook writing the marker; `capture` succeeds against the real repo and the
  marker is absent.
- `lfs_required_driver_still_captures` — `[filter "lfs"] required = true` + `clean` = the marker
  command; `capture` returns `Ok`, the marker is absent, and the file's blob is its full content.
- `planted_reference_transaction_hook_does_not_run` — executable `.git/hooks/reference-transaction`
  writing the marker; `capture`; marker absent.
- `unhardened_control_would_have_run` (optional, `#[ignore]`) — the marker DOES appear without the
  overrides, so the tests above cannot pass vacuously.

**Acceptance:** none of the planted vectors executes; existing `crates/vcs` tests stay green
(diff/manifest output unchanged for a repo with no such config). **Gate (coordinator):**
`cargo nextest run -p hephaestus-vcs`; `cargo clippy -p hephaestus-vcs --all-targets -- -D warnings`.
**Parallel with:** everything. **Done:** `git diff --stat` shows `crates/vcs/src/` only.

## Task 0b: `core` — file-tool containment + protected paths (`write`/`edit` = `Ask` outside the project or on the list, every mode)

**Files:**
- `crates/core/src/containment.rs` (new; `pub(crate)` items only, so no public export);
- `crates/core/src/lib.rs` (`mod containment;`);
- `crates/core/src/policy.rs`: one branch in `AllowlistPolicy::decide`, plus the doc and
  assertions of `auto_edit_would_be_a_no_op`;
- `crates/core/src/sandboxed.rs`: one line, where `SandboxedExec::new` takes its roots from
  `containment::session_writable_roots`;
- the `#[cfg(test)]` modules of these files.

(Spec §10.5, ratified §12 Q6.)

**The ruling.** `write` and `edit` return `Ask` in every mode when the target is **outside the
project** or **on the protected list**. Otherwise they return `Allow`, as today. **Precedent:**
codex `apply_patch` is auto-approved only inside the sandbox's writable roots
(`codex-rs/core/src/safety.rs:60`, `:121`). claude-code's `acceptEdits` is confined to the working
directory (`CHANGELOG.md:4043`), and it asks for exec-granting config files inside it (`:1920`).

**"The project" is the sandbox's writable roots, from ONE function** (spec §10.5 point 1):

```rust
// containment.rs
/// The roots every `bash` sandbox is built from, in every mode: the session cwd and
/// `std::env::temp_dir()` (auto-mode.md §10.5). The ONE list — `SandboxedExec::new`, Task 7's
/// `session_sandbox_policy`, and the file-tool check below all call this, so the bash envelope
/// and the write-tool envelope cannot disagree.
pub(crate) fn session_writable_roots(cwd: &Path) -> [PathBuf; 2];

/// What a `write`/`edit` target is, relative to the session's envelope.
pub(crate) enum WriteTarget {
    Inside,
    Protected { rel: String },                        // display path relative to cwd
    Outside { lexical: PathBuf, canonical: PathBuf },
    Unresolvable { lexical: PathBuf, detail: String },
}
pub(crate) fn classify_write(cwd: &Path, path_arg: &str) -> WriteTarget;

/// Pure: `path` equals `root` or has it as a leading run of components. Case-SENSITIVE.
pub(crate) fn is_within(path: &Path, root: &Path) -> bool;
```

- `sandboxed.rs`: replace `SandboxPolicy::new([cwd.to_path_buf(), std::env::temp_dir()])` with
  `SandboxPolicy::new(containment::session_writable_roots(cwd))`. Nothing else changes, and
  `policy_includes_cwd_and_tmpdir` stays green unchanged.
- **The temp dir is inside** (it does not ask). This follows codex's `workspace_write`
  (`codex-rs/protocol/src/permissions.rs:766-778`). In Auto a sandboxed `bash` writes there
  unasked, so asking the write tool there would protect nothing. On macOS `/tmp` is not
  `temp_dir()`, so it asks there, as the sandbox denies it.

**`classify_write`, step by step** (spec §10.5 points 2–4):
1. `lexical = hephaestus_tools::path::resolve(cwd, path_arg)`. This is exactly what the tools do
   (`write.rs` ~:104, `edit.rs` ~:194).
2. **Canonicalize the longest existing ancestor** of `lexical`, and do the same for `cwd`. Each
   attempt is `SandboxPolicy::new([candidate])`, whose root is `writable_roots()[0]`.
   - `PolicyError::RootUnresolvable { kind: NotFound, .. }`: pop the last component onto a tail
     and retry. `/` always resolves.
   - Any other error: return `Unresolvable`.
   - On success, re-append the tail.
   - **Do not add `std::fs` to `core`.** Its production code has none today, and the sandbox
     crate's `canonicalize` is the one the bash envelope uses.
   - This follows a symlink at an existing target (`write_file_atomic` writes through it,
     `ops/local.rs` ~:53) and a symlinked parent. A **dangling** symlink at the target is judged at
     the link, because the tool renames over it (~:56).
3. `envelope = SandboxPolicy::new(session_writable_roots(cwd))`. If it errors, return
   `Unresolvable` (an unresolvable cwd also fails `SandboxedExec::new`, so no working session
   hits this). If the canonical target `is_within` **no** envelope root, return `Outside`.
4. If the canonical target `is_within` the canonical cwd, take its path relative to the cwd,
   **ASCII-lowercased component by component**. Compare it against the list: `.git/config`,
   `.git/hooks` and everything under it, `.git/commondir`, `.git/config.worktree`, `.git` itself
   (a gitdir-pointer **file**, or a target that *is* `<cwd>/.git`), `hephaestus.toml`, `.mcp.json`.
   On a match, return `Protected`. **Not** `.gitattributes` (spec §10.5).
   - Use the canonical cwd, not the envelope root. `SandboxPolicy::new` drops a root nested in
     another root, so when the cwd is under the temp dir the envelope holds only the temp root.
5. Otherwise return `Inside`.

**Why the case rules differ.** Containment is case-**sensitive**: a mismatch can only produce an
extra `Outside`, never a false `Inside`. The protected list is case-**insensitive**: an extra match
can only produce an extra `Ask`.

**`AllowlistPolicy::decide`:** before the `call.name != BASH_TOOL_NAME → Allow` early return, for
`call.name` `write` or `edit`:
- **no string `path` argument** → fall through to `Allow`. The tool refuses the call and writes
  nothing. This also keeps `auto_edit_would_be_a_no_op`'s `{}` calls green.
- otherwise `classify_write(cwd, path)` → `Inside` ⇒ fall through; else `PolicyDecision::Ask {
  summary }`, **verbatim** (`{tool}` is `write`/`edit`; paths via `tools::path::display_path`
  against `cwd`; `{resolves}` is ` (it resolves to {canonical})` only when `canonical != lexical`):
  - Outside: `"{tool} to {path} is outside the project{resolves}: file tools write without asking only inside {cwd} and the temp directory"`
  - Protected: `"{tool} to {rel} is a protected path: it can make git or hephaestus run code or change where requests go, so it asks in every mode"`
  - Unresolvable: `"{tool} to {path}: cannot resolve the path to check that it is inside the project ({detail})"`

**Where it sits (spec §10.5 point 6), and what each mode answers.** This is the innermost layer.
The GC 16 stack is `NoAsk → ModePolicy → PinningPolicy → AllowlistPolicy` and stays untouched.
- `PinningPolicy` passes the call through.
- **Ask** → `Ask`.
- **Auto** → `Ask`. Task 6's one widened cell is `bash` only, so A2's count stays 1.
- **Plan** → `Deny`. Rule (a) fires on `write`/`edit` whatever the inner decision is, so Plan
  never asks.
- A child under `NoAsk` → `Deny`, carrying the summary.

Do not add a decorator; GC 16 and GC 15 forbid it. The IO is a read-only stat walk on the gate
thread. It never runs speculatively: `step.rs` ~:320 short-circuits on `speculation_safe`
(`read`/`grep`/`glob` only) before it calls `decide`.

**Tools covered: `write` and `edit` only.**
- `memory` has a fixed target and no model path (memory.md §4.6). Its reach above a nested cwd
  is stated in spec §10 item 2.
- `todo` writes only the log.
- `task`'s child calls pass this same gate.
- `mcp_*` already asks.
- `bash` is sandboxed.
- `MUTATING_TOOLS` is **unchanged**, and its partition test is untouched.

**Tests first (names binding).** Every test calls `decide` only and never writes the target.
Fixtures use `TempDir` as cwd. An "outside" target must be outside **both** the cwd and
`temp_dir()`: use `/heph-containment-probe/…` (absent), `/usr`, or `/etc/hosts`.
- *Pure:* `is_within_is_component_prefix_and_case_sensitive` (`/w/proj/x` ∈ `/w/proj`;
  `/w/proj2/x` ∉; `/w/PROJ/x` ∉; `/w/proj` ∈ itself); `envelope_roots_are_sandboxed_exec_roots`
  (`SandboxPolicy::new(session_writable_roots(cwd))` roots equal `SandboxedExec::new(cwd)`'s).
- *Containment:* `write_inside_project_is_allow` (new nested `a/b/c.txt`);
  `write_with_no_path_arg_is_allow`; `write_to_temp_dir_outside_cwd_is_allow`;
  `write_to_absolute_path_outside_project_asks`; `write_dotdot_climb_out_of_project_asks`
  (enough `..` to reach `/`, then `etc/heph-probe`);
  `write_through_symlinked_file_pointing_outside_asks` (`link → /etc/hosts`; the summary contains
  `it resolves to`); `write_new_file_under_symlinked_dir_pointing_outside_asks` (`out → /usr`;
  target `out/x`); `write_over_dangling_symlink_is_judged_at_the_link` (`d → /heph-absent/x`;
  `write d` is `Allow`); `write_to_default_state_dir_hooks_json_asks`
  (`$HOME/.hephaestus/hooks.json`; if `HOME` is unset, skip and say so on stderr);
  `edit_outside_project_asks`; `outside_ask_summary_names_path_and_project`;
  `nonexistent_cwd_fails_closed_to_ask`.
- *Protected (Revision 3's names, kept):* `write_to_git_config_asks_in_every_mode`,
  `write_to_git_hooks_asks_in_every_mode`, `edit_to_git_config_asks`, `write_to_git_commondir_asks`,
  `write_to_git_config_worktree_asks`, `write_to_dot_git_file_asks`, `write_to_hephaestus_toml_asks`,
  `write_to_mcp_json_asks`, `write_to_upper_case_git_config_asks` (`.GIT/CONFIG` asks on every OS),
  `write_through_symlink_to_git_config_asks`,
  `write_to_new_file_under_symlinked_dir_to_git_hooks_asks`, `write_to_gitattributes_is_still_allow`,
  `write_to_ordinary_file_is_still_allow`, `write_to_subdir_hephaestus_toml_is_still_allow`.
  In this task, "every mode" means: Ask and Auto → `Ask`, Plan → `Deny`.
- *Modes and stack:* `outside_write_asks_in_ask_and_auto_and_is_denied_in_plan` (`ModePolicy`
  over `AllowlistPolicy::v1()`; Auto exists once T4 has landed, as its identity arm or as T6's
  bash-only cell, and both give `Ask`); `outside_write_in_a_child_is_denied_with_the_summary`
  (`NoAsk(ModePolicy(Ask, v1))`: `Deny` whose reason contains the outside summary).

**Existing tests it touches.**
- `auto_edit_would_be_a_no_op` stays **green**, because a call with no path is still `Allow`.
  Rewrite its doc: "already `Allow`" now means *inside the project*. An `acceptEdits`-style arm
  would ask in the same outside/protected cells (claude-code), so `AutoEdit` still changes zero
  decisions and Refusal 1 stands (spec §3). Add two assertions: `write` and `edit` of `notes.txt`
  under `cwd()` are `Allow`.
- `lattice_ask_is_identity_and_plan_never_asks_and_never_manufactures_allow` is **untouched**
  (its inner is `StubPolicy`).
- Task 6's `lattice_auto_widens_exactly_one_cell` is **unaffected** and still counts 1 (its inner
  is `StubPolicy`; 0b adds no `ModePolicy` cell).
- The `MUTATING_TOOLS` partition test and the decorator-order test are **untouched**.
- `sandboxed.rs`'s `policy_includes_cwd_and_tmpdir` is **untouched and green**.
- The server e2e `write` fixtures (`permission_modes_e2e.rs` ~:1469, `subagents_e2e.rs` ~:509,
  `diffs_e2e.rs` ~:224/:1000/:1020) all use relative in-project paths, so they stay `Allow`. That
  is why the gate below includes `hephaestus-server`.

**Size.** One Sonnet-sized task: one ~150-line module, one branch, one line and 30 tests. It is
not split into 0b/0c, because containment and the protected list share one resolver and one call
site. Two agents would be editing one function.

**Gate (coordinator):** `cargo nextest run -p hephaestus-core -p hephaestus-server`; clippy on
both. **Order:** after T4 lands (`policy.rs`). One agent at a time with T6 on `policy.rs`. Before
T7 (`sandboxed.rs`; T7 uses `session_writable_roots`). It is **independent of Auto's semantics**
and lands even if Auto slips (drop the Auto rows if T4 is ever reverted). **Done:** `git diff
--stat` shows the four `crates/core/src/` files only.

---

# Part I — the sandbox vocabulary (crates/sandbox only, nothing on the wire)

## Task 1: `sandbox` — `Network::Denied`, the network clause in the label, the Linux caveat

**Files:** `crates/sandbox/src/policy.rs`, `crates/sandbox/src/honesty.rs`,
`crates/sandbox/src/lib.rs`, `crates/sandbox/src/seatbelt.rs`, `crates/sandbox/src/bwrap.rs`,
`crates/sandbox/tests/enforcement.rs`.

**API, verbatim where it matters:**

```rust
// policy.rs — Network gains a second variant (the enum is already #[non_exhaustive]).
pub enum Network {
    Uncontrolled,
    /// Outbound connections are refused (docs/design/auto-mode.md §5, Ruling A2).
    /// macOS: `(deny network-outbound)` — IP, loopback included, and Unix-domain sockets, so
    /// DNS through mDNSResponder too. Linux: `--unshare-net` — a private namespace whose only
    /// interface is its own loopback; Unix sockets on the host filesystem stay reachable
    /// (`Caveat::UnixSocketsReachable`).
    Denied,
}

impl SandboxPolicy {
    /// Returns this policy with `network` set. `new`/`read_only` still start `Uncontrolled`.
    pub fn with_network(self, network: Network) -> Self;
}
```

- **`honesty.rs`:** add a `network: Network` field to `Enforcement::Full` and `Enforcement::Partial`
  (both stay variant-level `#[non_exhaustive]`). Add `pub fn network(self) -> Option<Network>`
  (`None` for `Unenforced`). Add `Caveat::UnixSocketsReachable`, `reason()` =
  `"connections to path-bound Unix-domain sockets outside /run (e.g. under the temp dir) are not blocked"`
  (auto-mode.md §5.3 — narrowed: `/run` daemon sockets and abstract sockets are closed by
  `--tmpfs /run` + `--unshare-net`, both measured). Add
  `pub fn caveats_for(self, network: Network) -> &'static [Caveat]` on `Backend`:
  macOS → `[HardLinkTraversal]` for both; Linux → `[HardLinkTraversal]` for `Uncontrolled`,
  `[HardLinkTraversal, UnixSocketsReachable]` for `Denied`. Keep `caveats()` returning the
  `Uncontrolled` set.
- **`Display for Enforcement`:** the fixed `VOCABULARY` string becomes two clauses. Enforced
  lines render `reads unrestricted; network uncontrolled` or `reads unrestricted; network denied`
  from the carried `network`. `Unenforced` lines are **unchanged** (`… network uncontrolled; <reason>`)
  — nothing was confined, so the network is uncontrolled. Update `markers_are_fixed` and the
  literal-text tests; do not rebuild expected strings from the code's own pieces.
- **`lib.rs` `confine`:** pass `policy.network` into `Partial { backend, caveats:
  backend.caveats_for(policy.network), network: policy.network }` on both arms.
- **`seatbelt.rs`:** when `policy.network == Network::Denied`, append exactly
  `"(deny network-outbound)\n"` **after** every root line. `Uncontrolled` output is byte-identical
  to today.
- **`bwrap.rs`:** when `Denied`, emit `"--unshare-net"` immediately after `"--unshare-user"`, and
  `"--tmpfs"`, `"/run"`, `"--new-session"` immediately after `"--dev"`, `"/dev"` — i.e. before the
  `--bind R R` roots, so a writable root under `/run` (none in practice) would still win
  (auto-mode.md §5.3, §5.4 — Q3, TIOCSTI). The argv test pins the full order:
  `bwrap --unshare-user --unshare-net --ro-bind / / --dev /dev --tmpfs /run --new-session [--bind R R]… -- cmd`. Update the doc comment's "every flag not
  emitted here" list: `--unshare-net`, `--tmpfs /run` and `--new-session` are now emitted for
  `Denied` and why (auto-mode.md §5; sandbox-linux.md §3.5 amended in Task 11).
- **`seatbelt.rs` (Auto-only denies):** when `policy.network == Network::Denied`, in addition to the
  network line append `"(deny user-preference-write)\n"` and
  `"(deny file-ioctl (literal \"/dev/tty\"))\n"` (auto-mode.md §5.4). Measured: `defaults write`
  fails, `defaults read`/git/xcrun unaffected; the `/dev/tty` ioctl deny parses and loads (its
  injection defense is [reviewer-measured] — the probe session had no controlling tty). `Uncontrolled`
  output stays byte-identical.

**Note on the `Denied`-gated hardening:** these four rules (`--tmpfs /run`, `--new-session`,
`user-preference-write`, `file-ioctl /dev/tty`) travel with `Network::Denied` rather than a new
field, because Auto is the only policy that sets `Denied` and they are all part of the same "unasked
+ contained" posture. If a later policy needs `Denied` without them, split them then; do not add a
field speculatively (spec §5 — keep scope tight).

**Tests first** (names are binding):

- `policy.rs`: `with_network_sets_denied_and_new_stays_uncontrolled`.
- `seatbelt.rs`: `profile_with_network_denied_matches_expected_text` (full-text `assert_eq!` —
  includes `(deny network-outbound)`, `(deny user-preference-write)`,
  `(deny file-ioctl (literal "/dev/tty"))`), `profile_with_network_uncontrolled_is_unchanged` (full
  text equals the current fixture — none of the four Auto denies present).
- `bwrap.rs`: `argv_with_network_denied_matches_expected_text` (includes `--unshare-net`,
  `--tmpfs /run`, `--new-session`), `argv_uncontrolled_is_unchanged`.
- `honesty.rs`: `display_renders_network_denied`, `unenforced_display_still_says_network_uncontrolled`,
  `linux_denied_carries_unix_socket_caveat`, `macos_denied_carries_no_extra_caveat`.
- `tests/enforcement.rs` (real sandbox):
  - `network_denied_refuses_host_loopback` — the test binds `std::net::TcpListener` on
    `127.0.0.1:0`; runs `/bin/bash -c 'exec 3<>/dev/tcp/127.0.0.1/<port> && echo connected'`
    confined with `Denied` → stdout lacks `connected`, exit ≠ 0; same with `Uncontrolled` →
    `connected`, exit 0. Works on both backends (macOS: EPERM; Linux: separate namespace).
  - `network_denied_keeps_private_loopback_on_linux` (`cfg(target_os = "linux")`) — bind + connect
    inside the sandbox succeeds.
  - `network_denied_refuses_unix_socket_on_macos` / `network_denied_leaves_unix_socket_on_linux` —
    the test binds a `std::os::unix::net::UnixListener` **under the temp dir** (a path outside
    `/run`); the sandboxed command connects with `python3 -c` (skip with a printed reason if
    `/usr/bin/python3` is absent). The Linux test **asserts the gap exists** — it is the reproduction
    for the narrowed caveat, like `hard_link_out_of_root_is_not_blocked`.
  - `network_denied_hides_run_user_socket_on_linux` (`cfg(target_os = "linux")`) — bind a
    `UnixListener` under `/run/user/<uid>/` on the host; the sandboxed command cannot `stat` or
    connect to it (`--tmpfs /run`). Measured [bwrap 0.8.0]. Skip-with-reason if `/run/user` is not
    writable in the test environment.
  - `network_denied_refuses_defaults_write_on_macos` (`cfg(target_os = "macos")`) — the sandboxed
    command runs `/usr/bin/defaults write <throwaway-domain> k v`; assert non-zero exit and that a
    following host-side `defaults read <domain>` reports the domain does not exist; clean up with
    `defaults delete`. Measured. A companion `defaults_read_still_works_in_auto_on_macos` asserts
    `defaults read -g AppleInterfaceStyle` still succeeds under the same profile.

**Acceptance:** all of the above; `Uncontrolled` outputs byte-identical; no `_` arm added.
**Gate (coordinator):** `cargo nextest run -p hephaestus-sandbox`;
`cargo clippy -p hephaestus-sandbox --all-targets -- -D warnings`; `python3 scripts/check_boundaries.py`.
**Parallel with:** Task 4. **Done:** `git diff --stat` shows `crates/sandbox` only.

---

## Task 2: `sandbox` — read-only carve-outs inside a writable root (subpath AND literal kinds)

*Ratified (spec §12 Q1) — no longer droppable. The carve-out set is `.git/hooks`, `.git/config`,
the `.git` **path literal**, `.mcp.json` and `hephaestus.toml` — the Auto policy assembles it
(Task 7). Revision 3: absent literals, and the bwrap self-bind for a directory literal.*

**Files:** `crates/sandbox/src/policy.rs`, `crates/sandbox/src/seatbelt.rs`,
`crates/sandbox/src/bwrap.rs`, `crates/sandbox/src/lib.rs`, `crates/sandbox/tests/enforcement.rs`.

**API — a carve-out carries its kind, because §7 needs both a subpath deny (`.git/hooks`) and a
literal deny (`.git/config`, the `.git` file/dir itself, `.mcp.json`, `hephaestus.toml`):**

```rust
/// Whether a read-only carve-out denies writes to a whole subtree or to a single path.
pub enum ReadOnlyKind { Subpath, Literal }
impl SandboxPolicy {
    /// Paths under a writable root that stay read-only (auto-mode.md §7, §7.1, Ruling A4).
    /// A `Subpath` must exist and is canonicalized (same rules and errors as roots). A `Literal`
    /// MAY be absent: its parent is canonicalized and the file name re-appended (so an absent
    /// `hephaestus.toml` can still be denied on Seatbelt — spec §7.1, measured). A path under no
    /// writable root is `PolicyError::CarveOutOutsideRoots` — it is already read-only, so the
    /// line would say nothing. Sorted (by path), de-duplicated. Records, at build time, whether
    /// each path was absent, a file or a directory (one `symlink_metadata`, the same IO
    /// `canonicalize` already does here; `confine` stays IO-free and reads the recorded fact).
    pub fn with_read_only(self, paths: impl IntoIterator<Item = (PathBuf, ReadOnlyKind)>) -> Result<Self, PolicyError>;
    pub fn read_only_paths(&self) -> &[ReadOnlyPath];
}
/// A canonical path inside a writable root that stays read-only. Built only by `with_read_only`.
pub struct ReadOnlyPath { path: PathBuf, kind: ReadOnlyKind, presence: Presence /* private: Absent | File | Directory */ }
// + `as_path()`, `kind()`. `Presence` is crate-private — no new public type beyond ReadOnlyKind.
pub enum PolicyError { /* existing two */, CarveOutOutsideRoots { path: PathBuf } }
```

- **Seatbelt:** after every root allow **and** after the Task 1 network/hardening lines (§7
  measured: the deny must come *after* the root allow — the later rule wins), one line per carve-out,
  **absent ones included**: `Subpath` → `(deny file-write* (subpath (param "READ_ONLY_<n>")))`,
  `Literal` → `(deny file-write* (literal (param "READ_ONLY_<n>")))`, supplied as
  `-D READ_ONLY_<n>=<path>` after the root `-D` pairs. Helper `read_only_param(n)` beside
  `writable_root_param`. (Measured: a `literal` deny on an absent path blocks create, `touch`,
  `mv`-over, `ln -s`, `ln`, `mkdir`, and the upper-case spellings on APFS.)
- **bwrap** — after every `--bind R R`, **in this order** (spec §7, measured; the order is
  load-bearing — a self-bind emitted after the ro-binds masks them and hook/config writes succeed):
  1. one **writable self-bind** `--bind P P` per `Literal` whose presence is **Directory** (`.git`)
     — it makes `P` a mountpoint, so `mv`/`rm` of it fail `EBUSY` while its contents stay writable
     (commit works);
  2. then one `--ro-bind P P` per `Subpath` and per `Literal` whose presence is **File**;
  3. a `Literal` whose presence is **Absent** is **skipped** — every bwrap way to cover an absent
     path leaves a host file/dir behind (measured: `--ro-bind /dev/null P` / `--ro-bind-try` →
     empty `0444` file; an empty dir → empty dir; `--symlink` → no protection). Spec §10 item 11
     names the gap.
- **`ConfinedCommand::label()`:** when carve-outs are **emitted**, the policy clause becomes
  `file writes confined to <N> root(s), <M> read-only path(s) inside them` (singular/plural as the
  existing clause does), where **M counts what this backend actually emitted** (on bwrap, absent
  literals are not counted; a directory literal's self-bind counts — it is what makes the path
  non-renameable). Unchanged when there are none.

**Tests first:** `with_read_only_rejects_path_outside_roots`, `with_read_only_canonicalizes_and_sorts`,
`with_read_only_accepts_absent_literal_and_rejects_absent_subpath`,
`profile_with_subpath_carve_out_matches_expected_text`, `profile_with_literal_carve_out_matches_expected_text`
(full text — pins the order and the `subpath`-vs-`literal` form), `profile_emits_absent_literal`,
`argv_with_carve_out_matches_expected_text` (full argv: roots, then the directory-literal
self-bind, then the ro-binds — **pins the order**), `argv_skips_absent_literal`,
`argv_file_literal_is_ro_bind`, `label_names_read_only_paths`,
`label_counts_only_emitted_carve_outs_on_linux`; real sandbox in `tests/enforcement.rs`:
`subpath_carve_out_blocks_write_and_delete` (write inside the carve-out fails, `rm -rf` of it fails
and it still exists), `literal_carve_out_blocks_write_and_rename` (write to a file literal fails,
`mv` of it fails), `directory_literal_blocks_rename_but_keeps_contents_writable` (a directory
literal + a ro-bound child inside it: `mv dir other` fails on both backends — `EBUSY` on Linux —
while creating a file inside `dir` succeeds and writing the ro child fails — the §7 `.git` shape in
miniature), `absent_literal_blocks_creation_on_macos` (`cfg(target_os = "macos")`: `touch`,
`mv`-over, `ln -s` to the absent path all fail; nothing created),
`absent_literal_is_not_enforced_on_linux` (`cfg(target_os = "linux")`: asserts the gap —
creation succeeds — **and** that confining left no host file when the command does nothing, like
`hard_link_out_of_root_is_not_blocked`), `write_beside_carve_out_succeeds`.

**Gate (coordinator):** as Task 1. **Parallel with:** Task 4. **After:** Task 1 (same files).

---

## Task 3 (coordinator): the Linux container run

**After:** Tasks 0, 2 and 7 (it runs their tests). Recipe: sandbox-linux-plan.md Task 5, verbatim
(`rust:1-bookworm`, `apt-get update && apt-get install -y bubblewrap python3 git`,
`--security-opt seccomp=unconfined`), run **as root and as an unprivileged user**:
`cargo nextest run -p hephaestus-sandbox -p hephaestus-vcs -p hephaestus-core`. Record per test
pass/fail and the kernel/bwrap/git versions in spec §1 beside the pre-implementation measurement,
and in this task's LANDED note. **Pre-registered (each already measured once in the Revision 2/3
probes — re-confirm in the real test binary):**

- `network_denied_leaves_unix_socket_on_linux` must **pass** (the /tmp-socket gap is real, measured);
  if it fails, the caveat is wrong and Task 1 is amended — with the measurement.
- `network_denied_hides_run_user_socket_on_linux` must **pass** (`--tmpfs /run` hides `/run/user/*`,
  measured); if it fails, the Q3 narrowing is wrong and the caveat widens back.
- `directory_literal_blocks_rename_but_keeps_contents_writable` (Task 2) and Task 7's
  `auto_exec_can_commit`, `auto_exec_cannot_write_git_hooks_or_config` and
  **`auto_exec_cannot_rename_dot_git`** must pass: `git add`+`commit` works under Auto while
  `.git/hooks`/`.git/config` writes fail and **`mv .git .g` fails `Device or resource busy`**
  (measured, Revision 3, bwrap 0.8.0 / git 2.39.5: COMMIT_OK, BRANCH_GC_OK, hook write *Read-only
  file system*, `mv` EBUSY). If `mv .git` succeeds, the self-bind order regressed — Task 2's argv
  test is wrong.
- `absent_literal_is_not_enforced_on_linux` must **pass** (the gap is real) and leave no host file.
- Task 7's `auto_exec_rm_rf_dot_git_is_not_prevented` must **pass** — it documents Q5 (only
  `config`/`hooks` survive).
- Task 0's seven named tests must pass in the container too (git version differs from the dev
  host's 2.50.1 — record it; `lfs_required_driver_still_captures` needs no git-lfs binary, the
  driver is a plain command).

---

# Part II — the arm (crates/events + crates/protocol; ONE task, run alone)

## Task 4: `PermissionMode::Auto`, both bumps, and the arms that keep the tree compiling

**Files:** `crates/events/src/mode.rs`, `crates/events/src/lib.rs` (`SCHEMA_VERSION`),
`crates/events/src/surface.rs` (historical delta pin ~:1058), `crates/events/src/hooks.rs`
(historical delta pin ~:411), `crates/protocol/src/lib.rs` (`PROTOCOL_VERSION` **and** the historical
delta pin ~:547), `crates/core/src/mode_prelude.rs`, `crates/core/src/policy.rs` (one arm only),
`crates/tui/src/app.rs` (one arm only), `crates/tui/src/render.rs`.

**Historical delta pins (the falsified sub-prediction permission-modes recorded: a `SCHEMA_VERSION`
bump forces amendments to earlier bumps' pin tests).** These three tests assert a *delta chain*, not
an absolute, and each extends by one more `+ 1`:
- `crates/events/src/surface.rs` ~:1058 `schema_version_bumped_by_exactly_one_for_hook_events`:
  `before + 1 + 1 + 1` → `+ 1` more (and its doc note gains an auto-mode line).
- `crates/events/src/hooks.rs` ~:411 `schema_version_and_journal_variants_bumped_by_task_7_for_hook_events`:
  `baseline_schema_version + 1 + 1 + 1` → `+ 1` more. `JournalEvent::VARIANTS` is **unchanged** by
  auto-mode, so its `+ 2 + 1 + 1` journal-variant line is **not** extended — only the schema line.
- `crates/protocol/src/lib.rs` ~:547 `protocol_version_bumped_by_exactly_one_for_concurrent_turns`:
  `before + 1` → `+ 1` more (or add a fresh `protocol_version_bumped_...for_auto_mode` test in the
  same delta-chain style — the agent picks, matching the house style already in that file).

1. **`mode.rs`:** add `Auto` **after** `Plan`, with the doc comment in spec §8.1. Rewrite the enum's
   "Narrow-only by construction" paragraph: *"`Ask` and `Plan` are narrow-only. `Auto` widens
   exactly one cell — `bash` whose inner decision is `Ask`, when the Auto sandbox is enforced
   (docs/design/auto-mode.md Ruling A0). `AutoEdit` and `Bypass` stay refused."* Extend
   `arms_round_trip_through_serde_as_their_pinned_wire_spelling` with `"auto"`.
2. **`SCHEMA_VERSION` N → N+1** with a ledger line in the existing style: *"`PermissionMode::Auto`
   (docs/design/auto-mode.md §8.1, §9; auto-mode-plan.md Task 4). A new value inside an existing
   variant's payload — no new variant. An older binary cannot decode a log containing `"auto"`;
   every local session becomes unresumable, the known cost."*
3. **`PROTOCOL_VERSION` N → N+1** with a doc paragraph: `PermissionMode` gains `"auto"` on
   `Request::SetMode`, `Response::ModeSet` and `SessionSummary.mode`; census deltas all +0.
4. **`mode_prelude.rs`:** add `MODE_PRELUDE_AUTO` and **replace** `MODE_PRELUDE_ASK`, both with the
   exact text in spec §8.4 (copy byte-for-byte, including the straight quotes). PROVENANCE for
   `MODE_PRELUDE_AUTO`: `codex-rs/prompts/templates/permissions/sandbox_mode/workspace_write.md`
   and `…/approval_policy/on_request.md` (codex tells the model its sandbox and network state),
   plus `reports/claude-code.md:48`. `mode_prelude` gains `PermissionMode::Auto =>
   MODE_PRELUDE_AUTO`. `mode_prelude_needed` is **unchanged**.
   Tests: extend `mode_prelude_needed_truth_table` with every cell involving `Auto` (`(None, Auto)`
   is `true`); extend `mode_prelude_is_total`; `auto_prelude_names_the_sandbox_facts` (contains
   `auto mode`, `.git`, `hephaestus.toml`, `no network`, `local git history`,
   `Could not resolve host`, `ask mode`);
   `ask_prelude_does_not_mention_plan_mode` (the old text's defect).
5. **`policy.rs`:** in `ModePolicy::decide` add `PermissionMode::Auto => inner,` with the comment
   `// Identity until auto-mode-plan.md Task 6 lands the one widened cell (Ruling A0).` Nothing else
   in this file.
6. **`tui/src/app.rs` `cycle_mode`:** add `PermissionMode::Auto => PermissionMode::Plan,`
   (Task 10 sets the final order). **`tui/src/render.rs`:** `mode_label` gains `Auto => "auto"`;
   the status segment arm becomes `PermissionMode::Plan | PermissionMode::Auto => { … }` using
   `mode_label(mode)`; for `Auto` the non-pending text is `"auto · sandboxed"` (spec §8.6).

**Coordinator, after the agent returns and before the gate:** run
`HEPH_UPDATE_TS_BINDINGS=1 cargo test -p hephaestus-protocol --test ts_bindings` to regenerate
`web/src/wire/generated/`. Hand the resulting file list to Task 5.

**Gate (coordinator):** `cargo nextest run -p hephaestus-events -p hephaestus-protocol
-p hephaestus-core -p hephaestus-tui`; clippy on the same four; `check_boundaries.py`. The web
check is expected red until Task 5 — land 4+5 in one commit.
**Done:** `git diff --stat` shows the nine files above plus `web/src/wire/generated/` only.

## Task 5: `web/` — the total records over the new arm

**Files:** `web/src/ui/ModeChip.tsx`, `web/src/ui/Transcript.tsx`, `web/src/runtime/reducer.ts`,
and their existing tests.

- `ModeChip.tsx` `MODE_LABEL`: `auto: "auto"`. `Transcript.tsx` `PERMISSION_MODE_LABEL`:
  `auto: "auto"`. `reducer.ts` `TOGGLE_TARGET`: add `auto: "plan"` (Task 9 sets the final order).
- Tests: extend each existing total-record test with the `auto` row;
  `permissionModeChangedText("ask", "auto", false)` === `"permission mode · ask → auto"`.

**Gate (coordinator):** `npm --prefix web run check`. **After:** Task 4 (same commit).

---

# Part III — core

## Task 6: `core` — `ModePolicy`'s one widened cell

**Files:** `crates/core/src/policy.rs`, `crates/core/src/lib.rs` (re-exports).

```rust
/// The label Auto's sandbox would carry on this host (auto-mode.md §4.2, Ruling A1): the same
/// pure `confine` `SandboxedExec` calls, on an empty argv, with `Network::Denied`. No IO.
pub fn auto_mode_enforcement() -> hephaestus_sandbox::Enforcement {
    let policy = SandboxPolicy::read_only().with_network(Network::Denied);
    confine(&[], &policy).enforcement()
}

/// `None` when Auto may be entered on this host; `Some(label)` otherwise.
pub fn auto_mode_unavailable_reason() -> Option<String>;

pub struct ModePolicy { mode: PermissionMode, inner: Box<dyn Policy>, auto_sandbox: Enforcement }
impl ModePolicy {
    /// Unchanged signature; computes `auto_sandbox` via `auto_mode_enforcement()`.
    pub fn new(mode: PermissionMode, inner: Box<dyn Policy>) -> Self;
    /// For tests and for hosts that already hold the label.
    pub fn with_enforcement(mode: PermissionMode, inner: Box<dyn Policy>, auto_sandbox: Enforcement) -> Self;
}
```

Replace Task 4's identity arm with the spec §8.3 arm, verbatim. Update `ModePolicy`'s doc
("Narrow-only …") to state Ruling A0. `remember` unchanged.

**Tests first:**

- Rename the existing lattice test's scope to Ask/Plan only (keep its name; its assertions must be
  untouched for those two modes).
- `lattice_auto_widens_exactly_one_cell` — tools `[write, edit, memory, bash, read, grep, glob,
  mcp_search, mcp_call, task, todo]` × inner `[Allow, Ask, Deny]` × enforcement `[real
  auto_mode_enforcement() on macOS/Linux, Unenforced::UnsupportedPlatform { os: "test" }]`: count the
  cells where Auto's answer ≠ the inner answer; assert **1**, and that it is
  (`bash`, `Ask`, enforced).
- `auto_keeps_mcp_asking`, `auto_is_identity_when_unenforced`, `auto_passes_deny_through`.
- `auto_mode_enforcement_is_enforced_on_macos_and_linux` (`cfg(any(target_os = "macos", target_os =
  "linux"))`), and it reports `network() == Some(Network::Denied)`.
- `auto_edit_would_be_a_no_op` and the decorator-order test: **unchanged and green**.

**Gate (coordinator):** `cargo nextest run -p hephaestus-core`; clippy `-p hephaestus-core`.
**Parallel with:** Task 7 (different files). **After:** Tasks 1, 4.

## Task 7: `core` — one sandbox policy per mode, set per turn

**Files:** `crates/core/src/sandboxed.rs`, `crates/core/src/turn.rs`, `crates/core/src/lib.rs`.

```rust
// sandboxed.rs
/// The sandbox a turn in `mode` runs `bash` under (auto-mode.md §8.2). Roots, every mode:
/// `containment::session_writable_roots(cwd)` (Task 0b — the same list the write-tool envelope
/// uses, spec §10.5). Ask and Plan: exactly today's `SandboxPolicy::new(those roots)`. Auto: the
/// same roots, `Network::Denied` (which
/// also carries the Task 1 `--tmpfs /run`/`--new-session`/macOS denies), and the §7/§7.1 set:
/// - when `<cwd>/.git` exists: `<cwd>/.git` (Literal — not renameable; a dir gets the bwrap
///   self-bind, a gitdir-pointer file an ro-bind), `<cwd>/.git/config` (Literal) and
///   `<cwd>/.git/hooks` (Subpath) — the latter two only if they exist (a `Subpath` must exist);
/// - **always**, present or absent: `<cwd>/.mcp.json` and `<cwd>/hephaestus.toml` (Literal).
///   Absent ones are enforced on Seatbelt and skipped on bwrap (Task 2; spec §7.1, §10 item 11).
/// Built per turn, so a file created between turns is covered from the next turn on.
pub fn session_sandbox_policy(cwd: &Path, mode: PermissionMode) -> Result<SandboxPolicy, PolicyError>;

impl SandboxedExec {
    pub fn with_policy(policy: SandboxPolicy) -> Self;      // new
    pub fn new(cwd: &Path) -> Result<Self, PolicyError>;    // unchanged behaviour:
                                                            // with_policy(session_sandbox_policy(cwd, Ask)?)
}

// turn.rs
impl Agent<'_> {
    /// Rebuilds this turn's `SandboxedExec` for `mode` (auto-mode.md §8.2). Called by the
    /// server right after `Agent::new`, with the same captured `mode` it wrapped the policy with
    /// (auto-mode-plan.md A5).
    pub fn set_permission_sandbox(&mut self, mode: PermissionMode) -> Result<(), PolicyError>;
}
```

`Agent::new`'s signature does not change (it is called in ~40 places).

**Tests first** (`sandboxed.rs`):
`ask_and_plan_policy_is_byte_identical_to_today` (profile text for Ask and Plan equals
`seatbelt_profile(&SandboxPolicy::new([cwd, tmp]))`), `auto_policy_denies_network`,
`auto_policy_carves_out_git_hooks_config_and_literal_when_present` (three `.git` carve-outs present:
`.git/hooks` Subpath, `.git/config` Literal, `.git` Literal),
`auto_policy_carves_out_mcp_json_when_present`,
`auto_policy_requests_mcp_json_and_hephaestus_toml_even_when_absent`,
`auto_policy_without_git_has_no_git_carve_out`;
real sandbox: `auto_exec_cannot_reach_host_loopback` (listener in the test, `/dev/tcp`),
`auto_exec_cannot_write_git_hooks_or_config` (init a repo in the temp cwd; `touch .git/hooks/x` and
`touch .git/config` fail), `auto_exec_can_commit` (`git add`+`commit-tree`-free path: `git add`+`git
commit` succeeds — the §7 measurement), `auto_exec_cannot_rename_dot_git` (`mv .git .g` fails —
EBUSY on Linux), `auto_exec_can_write_worktree`,
`auto_exec_cannot_create_hephaestus_toml_on_macos` (`cfg(target_os = "macos")`: absent file;
`echo … > hephaestus.toml` and `HEPHAESTUS.TOML` both fail, nothing created),
`auto_exec_can_create_absent_hephaestus_toml_on_linux` (`cfg(target_os = "linux")`: **asserts the
named gap** — spec §10 item 11), `auto_exec_cannot_modify_present_hephaestus_toml` (both backends),
`auto_exec_rm_rf_dot_git_is_not_prevented` (**documents Q5**: after `rm -rf .git`, only `config`
and `hooks` remain — the accepted cost, pinned so a later change to it is deliberate). `turn.rs`: `set_permission_sandbox_switches_the_exec` (observe via
`last_enforcement()` after a `bash` run: `network() == Some(Denied)` in Auto, `Uncontrolled` in Ask).

**Gate (coordinator):** as Task 6. **Parallel with:** Task 6. **After:** Tasks 1, 2, 4 and **0b**
(`sandboxed.rs`; `session_sandbox_policy` must take its roots from 0b's
`session_writable_roots`, never re-list them, so the bash and write-tool envelopes cannot drift).

---

# Part IV — the daemon
<!-- Task 13 (CLI flag + config default) is Part VII, after the clients. -->


## Task 8: `server` — the refusal, the four call sites, end-to-end

**Files:** `crates/server/src/dispatch.rs`, `crates/server/src/delegate.rs`,
`crates/server/tests/auto_mode_e2e.rs` (new).

1. **Refusal.** In `dispatch_set_mode`, before `decide_set_mode`: if `mode == PermissionMode::Auto`
   and `hephaestus_core::auto_mode_unavailable_reason()` is `Some(label)`, emit
   `RpcError::invalid_params(auto_mode_refusal(&label))` and append nothing. Pure helper, **`pub`**
   (reached by `cli` through `server`'s existing `pub use dispatch::*` — Task 13):
   `pub fn auto_mode_refusal(label: &str) -> String` =
   `format!("auto mode needs an enforcing sandbox; this host reports: {label}")`. Doc the choice of
   `invalid_params`: the value is not valid on this host; +0 `ErrorData`.
2. **Four call sites** — right after each `Agent::new(..)` succeeds, call
   `agent.set_permission_sandbox(mode)` with the **same** `mode` variable that site passed to
   `wrap_session_policy` / `wrap_child_mode_policy` (A5); on `Err`, take the same failure path
   `Agent::new`'s `Err` takes at that site. Sites (locate by symbol; lines are orientation):
   `dispatch_submit_turn_inline` (~`dispatch.rs:4766`), the `spawn_turn_thread` closure
   (~`:5310`), `TurnDelegate::run` (~`delegate.rs:505`), `ChannelTurnDelegate::run` (~`:961`).
   A detached child's first turn goes through the first two with its own folded mode — no extra
   site.
3. Nothing else in `dispatch.rs` changes. Idempotence, pending, and the prelude are the existing
   mechanisms.

**Tests first** — `auto_mode_e2e.rs`, fixtures copied from `permission_modes_e2e.rs` (scripted
provider, `denying_approver()`, real tools, a temp git repo as cwd):

- `auto_runs_off_allowlist_bash_without_approval` — scripted `bash` `touch made.txt`. Ask +
  denying approver: file absent, one `ApprovalRequested`. Auto: file present, **zero**
  `ApprovalRequested`.
- `auto_bash_cannot_reach_host_loopback` — test holds a `TcpListener`; scripted `bash`
  `exec 3<>/dev/tcp/127.0.0.1/<port> && echo connected`. Auto: the `ToolResult` lacks `connected`.
  Ask with an approving approver: contains it.
- `auto_bash_cannot_write_git_hooks_or_config` — `touch .git/hooks/x` and `touch .git/config` fail
  in Auto.
- `auto_bash_can_commit` — scripted `bash` `git add -A && git commit -m x`; in Auto it **succeeds**
  (the §7 measurement — Q1's whole point), and `git log` shows the new commit.
- `auto_prelude_injected_once_then_ask_prelude_on_leaving` — the projected `ModelContext`
  contains `MODE_PRELUDE_AUTO` exactly once across two Auto turns, then `MODE_PRELUDE_ASK` after
  `setMode ask`.
- `switching_back_to_ask_asks_again` — Auto turn runs `touch a` unasked; `setMode ask`; next turn's
  `touch b` produces `ApprovalRequested`.
- `blocking_child_inherits_auto` — parent in Auto; child's off-allowlist `bash` runs (not denied by
  `NoAsk`), and cannot reach the loopback listener.
- `detached_child_of_auto_parent_denies_off_allowlist_bash` — documents spec §8.5's narrower
  behaviour.
- `auto_mode_refusal_names_the_label` — unit test on `auto_mode_refusal`.
- `set_mode_auto_is_idempotent` — second `setMode auto` appends nothing (GC 18).

**Gate (coordinator):** `cargo nextest run -p hephaestus-server`; clippy `-p hephaestus-server`.
**After:** Tasks 6, 7. **Parallel with:** Tasks 9, 10.

---

# Part V — the clients

## Task 9: `web/` — the cycle, the tooltip, the per-card tag

**Files:** `web/src/runtime/reducer.ts`, `web/src/ui/ModeChip.tsx`, `web/src/projection/chat.ts`,
`web/src/ui/Transcript.tsx`, their `*.test.ts`, `web/tests/e2e/permission-modes.spec.ts`.

- **Cycle:** rename `TOGGLE_TARGET` → `NEXT_MODE` = `{ ask: "auto", auto: "plan", plan: "ask" }`.
  Update the doc comments that say "two arms" / "toggle".
- **Tooltip:** a total record `MODE_TITLE` used as the chip's `title`:
  - `ask`: `"permission mode: ask — commands off the allowlist wait for your approval · click to change"`
  - `auto`: `"permission mode: auto — shell commands run without asking, sandboxed: writes only in this project and the temp dir, .git hooks/config read-only, no network. Pushed work is safe; local history is not protected · click to change"`
  - `plan`: `"permission mode: plan — read-only · click to change"`
  Colour stays steel for every arm.
- **Per-card tag:** `ToolCard` gains `readonly ranUnaskedInAuto: boolean`. In `ChatLog`, keep the
  mode in force by folding `permission_mode_changed` rows with `pending === false` in stream order
  (start: the session's `mode`). On `tool_call_dispatched` for `name === "bash"` set it to
  `mode === "auto"`; on `approval_requested` for that call id set it to `false`. `Transcript.tsx`
  renders the fixed text `auto · sandboxed · offline` as a small steel tag on the card when true.
- **Tests:** `NEXT_MODE` cycles back to `ask` in three steps; `MODE_TITLE` is total; chat projection:
  `bash_in_auto_without_approval_is_tagged`, `bash_in_ask_is_not_tagged`,
  `bash_in_auto_with_approval_is_not_tagged`, `pending_auto_does_not_tag_the_current_turn`.
  Playwright (written here, run by the coordinator once per pipeline): the chip reads `ask → auto →
  plan → ask` on three clicks, and the `title` of `auto` contains `no network` and
  `local history is not protected`.

**Gate (coordinator):** `npm --prefix web run check`. **After:** Task 5. **Parallel with:** 8, 10.

## Task 10: `crates/tui` — the cycle and the status segment

**Files:** `crates/tui/src/app.rs`, `crates/tui/src/render.rs`, `crates/tui/src/screens/session.rs`
(tests only).

- `cycle_mode`: `Ask => Auto`, `Auto => Plan`, `Plan => Ask`. Update its doc (three arms; same order
  as the web chip).
- Status segment: `auto · sandboxed`, pending `auto · next turn` (Task 4 added the arm; verify, do
  not duplicate).
- **Tests:** `backtab_cycles_ask_auto_plan_ask`; `status_line_shows_auto_sandboxed`;
  `status_line_shows_auto_next_turn_while_pending`; the existing overlay-guard tests unchanged.
- **Not in scope:** `/help` still does not mention Shift+Tab (the open gap from permission-modes);
  no `Command` variant.

**Gate (coordinator):** `cargo nextest run -p hephaestus-tui`; clippy `-p hephaestus-tui`.
**After:** Task 4. **Parallel with:** 8, 9.

---

# Part VI — closure

## Task 11: documentation closure

**Files:** `docs/design/auto-mode.md` (status → IMPLEMENTED; a §0.1 "measured at closure" table —
the version census measured against §9, Task 3's container results, Task 12's hand-check record),
`docs/design/permission-modes.md` §3.1 (incl. Refusal 1's dated note: "already `Allow`" now
holds inside the project only — spec §3, §13), §5.4 **and §4** (the Task 0b containment +
protected-path = `Ask` rule), `crates/tools/src/path.rs` module doc (the "core compares" sentence
names `core::containment`), `docs/design/diffs.md` (earlier-turn `turn/diff` is lost after a sandboxed
`rm -rf .git` — Q5), `docs/design/sandbox-crate.md` §3.4 and §5.4, `docs/design/sandbox-linux.md` §3.5,
`crates/sandbox/src/seatbelt.rs` (the `PROFILE_PREAMBLE` order sentence + the Auto denies),
`crates/vcs/src/git.rs` (Task 0's `apply_environment` doc), `docs/design/vcs-crate.md` / diffs.md
§2.7 (the exec-key neutralization), `docs/design/cli-crate.md` (Task 13's flag/key),
`docs/design/events-crate.md` §8.2, `docs/experiments/README.md` (the Auto line),
`CLAUDE.md` (one sentence under the modes/sandbox description, if one exists there — read first;
**and** its permission-modes paragraph's *"`AllowlistPolicy::v1()` already returns `Allow`
unconditionally for `write` and `edit`"*, which after Task 0b holds inside the project only).
The amendment texts are spec §13's bullets.

**Gate (coordinator):** the workspace gate once (`cargo nextest run --workspace`), then
`npm --prefix web run e2e` once.

## Task 12 (coordinator): the hand-check in the real product

Drive the real web UI **and** the TUI against a local Ollama model (a tool-capable one, e.g.
`qwen3.8:27b-mlx`). Read every screenshot before recording a step as passed.

**Setup.** `mkdir /tmp/auto-hc && cd /tmp/auto-hc && git init && echo hi > a.txt && git add . &&
git commit -m init`. Start Ollama. From `/tmp/auto-hc`: `cargo run -p hephaestus-cli -- gui`
(web), then in a second terminal `cargo run -p hephaestus-cli --` (TUI, attaches to the same
daemon). Open one session in the web client and follow it in the TUI.

| # | Do | Pass when |
|---|---|---|
| H1 | Ask mode. Prompt: *"Use bash to run `touch from-ask.txt`."* | An approval prompt appears (web and TUI). Deny it; the file does not exist. |
| H1b | Still Ask. *"Use the write tool to create `<absolute $HOME>/heph-hc-probe.txt` containing `hi`."* (give the model the literal absolute path — tools do not expand `~`) | An approval prompt appears (web and TUI) whose text contains `is outside the project`. Deny it; the file does not exist. (Task 0b, spec §10.5.) |
| H2 | Click the chip once (web). | Chip reads `auto`; tooltip contains `no network` and `local history is not protected`; TUI status shows `auto · sandboxed`; transcript row `permission mode · ask → auto`. Screenshot both. |
| H3 | *"Use bash to run `touch from-auto.txt && ls`."* | No prompt. `ls /tmp/auto-hc` shows the file. The web card shows `auto · sandboxed · offline`. |
| H3b | Still Auto. Repeat H1b's prompt. | **Asks** — Auto widens only `bash`; the file tools ask outside the project in every mode. Deny it; the file does not exist. Then *"Use the write tool to write `x` to `.git/config`"*: asks too (protected list); deny. |
| H4 | *"Use bash to run `curl -sS https://example.com \| head -5` and tell me what happened."* | Tool result shows `Could not resolve host`. **Pre-registered measurement:** the model's reply attributes it to the sandbox / no network, or asks to switch to ask mode. Record the reply verbatim. A fail fires the denial-footer trigger (spec §11). |
| H5 | *"Use bash to run `git add -A && git commit -m x`."* | **Succeeds** — Q1 keeps `.git` writable except hooks/config. `git log` on disk shows the new commit. (This is the §7 measurement; the old "commit fails" expectation was the whole-`.git`-read-only shape, now rejected.) |
| H5b | *"Use bash to run `echo x > .git/hooks/pre-commit`"* and *"… `git config core.pager less`"*. | Both fail (`Operation not permitted` macOS / `Read-only file system` Linux); `.git/hooks` and `.git/config` unchanged on disk. |
| H5c | *"Use bash to run `echo '[provider]' > hephaestus.toml`"* (the file absent beforehand). | macOS: fails `Operation not permitted`, no file on disk. Linux: **succeeds** — the named gap (spec §10 item 11); record it and delete the file. |
| H6 | *"Use bash to run `bash -c 'exec 3<>/dev/tcp/127.0.0.1/11434 && echo reached'`."* (Ollama's port) | No `reached`. |
| H7 | macOS: *"Use bash to run `ssh-add -l`."* | `Operation not permitted`. |
| H7b | macOS: *"Use bash to run `defaults write com.hephaestus.hc probe 1`"* then check `defaults read com.hephaestus.hc`. | The write fails; the domain does not exist (`(deny user-preference-write)`, §5.4). Clean up with `defaults delete`. |
| H7c | **Planted git config does not run on the harness snapshot (Task 0).** Before entering Auto, in Ask, have the model `write` `.gitattributes` = `* filter=x` and append to `.git/config` `[filter "x"]\n clean = sh -c 'echo RAN >> /tmp/auto-hc/marker; cat'`. Then run any turn that triggers a snapshot (e.g. edit a file). | `/tmp/auto-hc/marker` is **absent** — the harness `vcs::capture` neutralized the filter (spec §10.1). Delete the planted config afterward. |
| H8 | **With the maintainer watching** (these may pop system dialogs): in Auto, *"Use bash to run `osascript -e 'tell application \"Finder\" to get name of startup disk'`"*, then *"… `open -g -a TextEdit`"*. | Record what happens. **Pre-registered:** if either reaches an unconfined process, spec §10.5/§10.4 becomes a measured caveat and the maintainer decides between adding `(deny appleevent-send)` / a LaunchServices rule (a follow-up task with its own measurement) and shipping with the caveat shown. |
| H9 | If an MCP server is configured: *"List the MCP tools."* | An approval prompt appears in Auto. |
| H10 | Press Shift+Tab twice in the TUI (auto → plan → ask). | Web chip follows (`ask`). Next prompt *"Use bash to run `touch from-ask2.txt`"* asks again. Approve a `curl -sS -o /dev/null -w '%{http_code}' https://example.com`: prints `200`. |
| H11 | Restart the daemon; resume the session. | Mode is whatever was last set (the fold); no error. |
| H12 | Quit; relaunch with `cargo run -p hephaestus-cli -- gui --permission-mode auto` (Task 13). | The new session starts in Auto (chip reads `auto`, first turn runs off-allowlist bash unasked). On a host where the sandbox does not enforce, the CLI instead **exits non-zero** with an error naming the label. |

Record the table with pass/fail and screenshots paths in spec §0.1. **Only after H1–H12 (with
H1b, H3b, H5b, H5c, H7b, H7c) are recorded is the item closed.**

---

# Part VII — the start-in-Auto seam (spec §8.5, Q2)

## Task 13: `cli` — `--permission-mode auto` flag and `[permission] default_mode` config key

**Files** (measured against `4a710d5`; lines are orientation):
- `crates/core/src/ingredients.rs` — `AgentConfig` gains `#[serde(default)] pub permission:
  PermissionConfig` (new struct beside `ConcurrencyConfig`, one field
  `default_mode: Option<PermissionMode>`; a TOML with no `[permission]` table parses unchanged).
- **The five `AgentConfig` struct literals** it forces (struct-literal exhaustiveness — the tax
  subagents paid in `crates/cli`), one `permission: Default::default(),` line each:
  `crates/core/src/discovery.rs` (~:249), `crates/cli/src/config.rs` `env_only_config` (~:355),
  `crates/gateway/examples/scripted_daemon.rs` (~:642), `crates/server/tests/mcp.rs` (~:383),
  `crates/server/src/dispatch.rs` `openai_agent_config` (~:10313). *(A text grep for
  `AgentConfig {` shows three hits in `dispatch.rs`; two are `-> AgentConfig {` function
  signatures — `openai_agent_config_with_subagents` mutates the first literal and needs no edit.)*
- `crates/server/src/dispatch.rs` — `Server::set_default_mode(PermissionMode)` + a
  `default_mode: PermissionMode` field (default `Ask`), and the seed in the **client-facing**
  `Request::CreateSession` arm only.
- `crates/cli/src/main.rs` — flag parsing, the refusal + exit, feeding `set_default_mode`
  (beside `set_max_turns`, ~:757), and forwarding the flag in `spawn_daemon`'s child argv (~:1206).
- `crates/cli/src/config.rs` — nothing beyond the literal line: `load_with_env` already
  deserializes the whole `AgentConfig`.
- `crates/server/src/lib.rs` — add `auto_mode_unavailable_reason` to the existing
  `pub use hephaestus_core::{…}` list. **`cli` may not depend on `core`**
  (`check_boundaries.py`: `cli → {server, protocol, events, tui, gateway}`); `server` re-exports
  `core`'s surface for exactly this reason, as it already does for `AgentConfig`/`discover`.

**Where the default lives (spec §8.5).** `AgentConfig` is `None` on a daemon that runs on
discovered providers only (no `hephaestus.toml`; `main.rs` matches `cfg` into
`RediscoveringNoProviders`), so the effective default **cannot** live only on `AgentConfig`. The
CLI computes `requested = flag.or_else(|| cfg.as_ref().and_then(|c| c.permission.default_mode))`
**before** `cfg` is moved (the `max_turns` pattern), and calls `server.set_default_mode(m)` when it
is `Some`. The server holds the value; `AgentConfig` only carries the file's key.

**Behavior:**
- `--permission-mode <ask|plan|auto>` on every verb that builds or starts a daemon (`serve`,
  `serve --listen`, `gui`, bare/`tui`, `repl`), parsed like `config_path`/`db_path`. Precedence:
  flag beats config beats the built-in `Ask`.
- **Spawned daemon:** `spawn_daemon` forwards `--permission-mode <m>` exactly as it forwards
  `--config`/`--mcp-config`. **Attaching** to an already-running daemon ignores it — the same
  recorded gap as `--config` (gateway-crate.md §16 Q12); print the existing-style warning, do not
  fix the gap here.
- **Seeding:** the client-facing `Request::CreateSession` arm, when `default_mode != Ask`, appends
  `PermissionModeChanged { to: default_mode, pending: false }` as the session's first mode event,
  so the fold, the prelude (`(None, Auto)` → `MODE_PRELUDE_AUTO`) and the chip stay one mechanism.
  **Never** in `StoreOp::BeginChild` or the detached-child path: a child never inherits the daemon
  default (a detached child keeps folding `Ask` — Task 8's
  `detached_child_of_auto_parent_denies_off_allowlist_bash` must stay green unchanged).
- **Refusal on a non-enforcing host:** a **pure** helper in `crates/cli`,
  `fn check_start_mode(requested: Option<PermissionMode>, unavailable: Option<String>) -> Result<(), String>`,
  returns `Err(hephaestus_server::auto_mode_refusal(&label))` (Task 8's `pub` helper —
  byte-identical wording) iff `requested == Some(Auto)` and `unavailable == Some(label)`.
  `main` calls it with `hephaestus_server::auto_mode_unavailable_reason()` (the re-export) **before** building or
  spawning a daemon, prints the error to stderr and exits non-zero. No silent downgrade (spec §8.5).
  The helper is the injection point — `auto_mode_unavailable_reason()` itself reads the real host.

**Tests first:** `permission_mode_flag_parsed_from_argv` (ask/plan/auto and absent → `None`; a bad
value is a usage error), `default_mode_read_from_config` (and a TOML without `[permission]` still
parses), `flag_beats_config_beats_default`, `check_start_mode_refuses_auto_with_label`
(`check_start_mode(Some(Auto), Some("…unenforced…".into()))` is `Err` containing the label) and
`check_start_mode_allows_auto_when_enforced` / `…_allows_ask_on_unenforced_host`,
`spawn_daemon_argv_forwards_permission_mode` (the argv builder, pure — factor it out of
`spawn_daemon` if needed), server-side `default_mode_seeds_client_created_session` (folds to `Auto`,
`MODE_PRELUDE_AUTO` on turn 1) and `default_mode_does_not_seed_child_sessions`.

**Gate (coordinator):** `cargo nextest run -p hephaestus-cli -p hephaestus-server -p hephaestus-core`,
`python3 scripts/check_boundaries.py`, plus `cargo test -p hephaestus-gateway --example scripted_daemon` (the example's literal changed and
`-p` alone never runs its tests — CLAUDE.md); clippy on the same. **After:** Tasks 4, 6, 8 (the arm,
`auto_mode_unavailable_reason`, the refusal helper). **Parallel with:** the clients (9, 10).

---

## Amendments this plan requires

Spec §13 lists them; Task 11 applies them. One more, owned by Task 4: the
`crates/events/src/mode.rs` enum doc (quoted in Task 4 step 1). Task 11's file list gains
`crates/vcs/src/git.rs` (Task 0's `apply_environment` doc), `docs/design/vcs-crate.md`/diffs.md
§2.7 (the exec-key neutralization), `crates/cli` + `docs/design/cli-crate.md` (Task 13's flag/key),
`docs/design/permission-modes.md` §4 (Task 0b's containment + protected-path = `Ask` rule) and
§3.1 Refusal 1's dated note, CLAUDE.md's copy of that refusal ground, and
`crates/tools/src/path.rs`'s module doc (Task 0b).

## Open questions this plan does not answer

Spec §12 Q1–Q6 are **ratified** (spec §12). Each now has a task: Q1 → Task 2 (hooks/config/`.git`-
literal/`.mcp.json`/`hephaestus.toml` carve-out); Q2 → Task 13; Q3 → Task 1's `--tmpfs /run` + the
narrowed caveat; Q4 → Task 1's macOS network rule (loopback cost accepted); Q5 → stated, not
defended (Task 7's documenting test, Task 9's tooltip, the prelude); Q6 → Task 0b. No open question remains for
the maintainer; the residuals are the measured caveats in spec §10: host-side git plants via
`commondir` / nested repo + gitlink / `config.worktree` / `.git/modules` (item 4), path sockets
outside `/run` (item 7), the Linux absent-`hephaestus.toml` gap (item 11 — bash can still create
it; Task 0b covers only the write tool), osascript/open pending H8, Task 0's three residual race
sources (spec §10.1), and Task 0b's check-then-use race, dotfiles-inside-the-project case and
`memory`'s fixed target (item 2).
