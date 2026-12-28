# Diffs — Design Spec

The subsystem [gui.md](gui.md) §7.3 called "*a subsystem, not a method, and the largest single
item in this document*", and §8 sequenced **ninth** behind its own spec. This is that spec.

Parent decision record: **[gui.md](gui.md)** — §7.1 (the pre-registered `turn/diff` row), §7.3
(the standing ruling: *the server computes the diff and publishes it as a snapshot, not as
deltas*), §7.5 (what was deliberately not added), §8 item 9. Sibling specs, all merged and
shipped: [server-crate.md](server-crate.md) (§2.3 the single writer, §5 the protocol, §6.4 the
reader/writer split), [protocol-amendments-gui.md](protocol-amendments-gui.md) (§2 the image
amendment — the closest structural precedent to this one, §5 the capability audit, §6 the
version accounting), [web-client.md](web-client.md) (§11.1 the client-side seam, deliberately
unbuilt), [gateway-crate.md](gateway-crate.md) (§4.2 the route table, §1.2 the `EXTERNAL`
discipline), [tools-crate.md](tools-crate.md) (§5 the operations seam, §5.2 the gitignore
ruling), [sandbox-crate.md](sandbox-crate.md) (the honesty-label doctrine this spec copies
wholesale), [events-crate.md](events-crate.md) (§3 the closed surface, §4 journal events, §8.2
the schema version).

Evidence base, cited by file and section throughout: **`reports/`** — the ten harness
deep-research reports one directory above this repo — plus the repos themselves, read directly
where a report summarises rather than quotes.

Status: agreed design, pre-implementation. Decided 2026-08-30.

---

## Desktop amendment · Live workspace preview

Protocol 32 adds an optional, transient `turn/progress` notification. A completed
`write` or `edit` can immediately show a path, even outside Git. Proposed and denied
calls do not count as writes. With a Git baseline the server also compares the
worktree to the tree captured at turn start. A background worker checks after a
potentially mutating call and at two-second intervals while it runs. It pauses
polling for calls waiting for approval. Git uses a private index and the same
file selection as verification. The preview is limited to 64 paths, statuses,
line counts and an omitted count. Concurrent edits in that workspace can appear.

A comparison supersedes confirmed writes only through its event sequence. This
allows reverted paths to disappear and preserves later edits. Each subscriber
receives the latest observations after event replay, scoped to the active turn.
Model residency for the current request uses the same channel. The server drops
stale observations. They have no effect on the journal, model input, verification
or the final diff. `workspace_snapshotted` replaces the preview and is the sole
source of the reviewable turn diff and its historical record.

### Reviewing a saved patch

For a captured turn with changes, **View diff** opens a wide dialog from the
transcript or Bench. Both use the same `turn/diff` result for that session and
turn. Expanding the file summary alone needs no fetch. The dialog pairs the patch
with the turn’s recorded verification result when available. **Show Git IDs**
reveals Git index headers. Source lines, truncation notices and warnings remain
visible either way. Escape closes the dialog, returns focus to its opener and
leaves any underlying approval or question pending.

## 0. What this document decides, and what it does not

gui.md §7.3 ruled the **shape** of the answer (a snapshot, not deltas) and named the three
harnesses to copy from. It did not rule any of the following, and every one of them has to be
ruled before a line is written:

| Question | Ruled in |
|---|---|
| Where git integration lives in the crate graph | §1 |
| Whether to hand-roll git plumbing, link `gix`/`git2`, or drive the `git` binary | §1.3 |
| What is snapshotted, by what mechanism, and at which boundary | §2 |
| How a workspace with no git degrades | §3 |
| What the log records — the text, or the identity of the text | §4 |
| The wire shape: a method, a notification, or both; and its capability | §5 |
| What the web client renders first, and what is deferred with reasons | §6 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact | §7 |

**What it does not decide.** Revert/undo (t3code's `thread.checkpoint.revert` restores *both*
the workspace and the conversation — `reports/t3code.md` §7). Per-step snapshots (§2.3, deferred
with a trigger). A TUI diff view (§10 Q10). Anything about `fs/*` — gui.md §7.5 refuses a file
API and this spec does not reopen it.

*Note 2026-10-06: revert/undo is now decided, outside this spec. A turn-level restore exists:
`session/fork` with `restore_files`, and `workspace/undoRestore` ([rewind.md](rewind.md)). It restores a
turn's `base` snapshot, which §2.5 already captures at every turn, so none of this document's decisions
changed. Per-step snapshots are still deferred (§2.3).*

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. gui.md §0's hypothesis is *"the protocol additions are exactly those enumerated in
§7, no more."* This item's share of that claim is one table row: `turn/diff` **(or a
`turn/diff/updated` notification)**.

> **Hypothesis.** The whole diff subsystem costs **one** new protocol method, **one** new
> capability, **one** new `JournalEvent` variant, **zero** new notifications, **zero** changes to
> `DB_SCHEMA_VERSION`, **zero** new external Rust dependencies, and **zero** lines changed in
> `core`, `tools`, `providers`, `sandbox` or `gateway`. The event-sourced core absorbs a
> workspace-state subsystem by recording the *identity* of a snapshot and deriving its text,
> exactly as `ModelContext` is derived rather than stored.
>
> **Measurement.** (1) The counts above are the pre-registered prediction; each is checkable by
> `git diff --stat` and by the census constants (`JournalEvent::VARIANTS`, `Request::METHODS`,
> `Notification::METHODS`, `Capability`'s arm count). Any excess is a recorded gap written up
> before it is implemented, the way tui-crate.md §12 records Q5/Q6. (2) A Playwright end-to-end
> flow against a real daemon in a **real git repository** created by the harness, asserting a
> real file change made by a real `write` tool call renders as a real diff. (3) The honesty
> states of §3 are proven, not asserted: a non-git workspace is a passing test, not a paragraph.
>
> **Known before starting.** `SCHEMA_VERSION` must bump, which makes every existing local
> session unresumable (§7, and protocol-amendments-gui.md §6's own correction about what
> "unreadable" actually means). The capture runs on the dispatch thread inside gui.md §3.6's
> one-turn-at-a-time bottleneck, so it is latency the user pays directly (§2.8). And the
> subsystem is structurally blind to changes an ignored path receives (§2.6).

---

## 1. Where the code lives

### 1.1 The candidates, against the boundary map

`scripts/check_boundaries.py`'s `ALLOWED` map is the architecture's enforcement mechanism
(design.md 4.2), so "where does it live" is answered by asking which row it would have to edit.

| Candidate | What it costs | Verdict |
|---|---|---|
| **`tools`** | Tools are "stateless functions of `(args, ToolContext, world)`" holding no policy (CLAUDE.md). A workspace snapshotter is stateful across a turn, is never called by the model, and has no schema. It would also put a second process-spawning site next to `ExecOperations` with a different contract | **No** |
| **`core`** | `core` owns the turn loop, which is the boundary being snapshotted — attractive. But `core` "holds no `EventLog`, opens no database" and reaches the world only through `FsOperations`/`ExecOperations` (CLAUDE.md, Seams). Snapshotting means a *new seam on `core`* (a `Workspace` trait beside `Clock`), a new implementor in `server`, and a change to `Agent::run_turn`'s signature — for a capture that `server` can perform on either side of the very call it already makes | **No, in v1** — and §2.3 names the trigger that changes this answer |
| **`server`** | `server` already brackets the turn: `handle_submit_turn` builds the `StoreSink`, calls `agent.run_turn`, and takes its stores back afterwards (`crates/server/src/dispatch.rs`). It is the natural caller. But `server` is the crate that owns the single SQLite writer, and gui.md §3.4 already refused to give it a third job for exactly this reason ("*adding a listener, an auth path and an embedded asset store would give it three jobs*") | **Caller, not owner** |
| **New crate** | One deliberate `ALLOWED` row, following the precedent gui.md §3.4 set for `gateway` eight items earlier | **Yes** |

> **Ruling: a new crate, `hephaestus-vcs` (`crates/vcs`), depending on nothing.**
> `ALLOWED["vcs"] = set()` and `EXTERNAL["vcs"] = set()`. `server` gains `vcs`
> (`ALLOWED["server"] = {"core", "protocol", "events", "vcs"}`) and is its only consumer.

**Why `vcs` and not `diff`.** The crate's product is a diff; its subject is version control. A
crate named `diff` would have to grow a misleading name the first time it is asked for a base
object id, a status, or a revert — and t3code, the only harness in the corpus that made this
seam explicit, named it `VcsDriver` with a `VcsCheckpointOps` capability
(`reports/t3code.md` §5), not `DiffDriver`. Naming the seam after the subject is what let them
add checkpoint capture, turn diffs, and revert behind one interface.

**Why it depends on nothing, not even `events`.** This is `sandbox`'s exact shape:
`ALLOWED["sandbox"] = set()`, `EXTERNAL["sandbox"] = set()`, one total function
(`confine(argv, policy) -> ConfinedCommand`) returning a value carrying an honesty label. `vcs`
returns plain owned data — object ids as `String`, paths as `String`, counts as `u32` — and
`server` maps them into event bodies. The alternative (a `vcs` → `events` edge so `vcs` could
build a `JournalEvent` directly) would put log vocabulary inside a crate whose entire job is to
know about git, and would make `events` a dependency of a subsystem that must remain usable
from a test with no log at all. `Enforcement` reaches nothing in `events` today either
(`crates/core/src/sandboxed.rs` holds it in a `Mutex<Option<Enforcement>>` and it never lands in
an event body) — the same direction, held.

### 1.2 What this crate is not

- **Not a tool.** Nothing in `tools::catalog` gains a seventh entry; the model never issues a
  `git` call through this crate. design.md 3.3's six-tool catalog is untouched.
- **Not a policy or a sandbox client.** `vcs` runs `git` *as the harness*, not as the model, so
  `orchestrator.rs`'s choke point (CLAUDE.md: "no `tool.execute` is reachable without a
  preceding `Policy::decide`") is not being routed around — nothing here is a `tool.execute`.
  This is stated because it is the first process this workspace spawns outside `tools::ops` and
  `cli`, and "the agent got a shell without an approval" is exactly the failure the choke point
  exists to prevent. §2.9 carries the argument in full.
- **Not a store.** No SQLite, no `rusqlite`, no `DB_SCHEMA_VERSION` participation (§7).
- **Not async.** CLAUDE.md's no-async invariant applies unchanged; every call is blocking, and
  the one concurrency primitive used is `std::process::Child::wait_timeout`-shaped polling
  written by hand (§2.8), because `wait_timeout` is not in std.

### 1.3 The dependency question — `EXTERNAL["vcs"] = set()`

This is the decision the repo's own `EXTERNAL` map discipline demands be argued rather than
defaulted. Three ways to read a git repository:

| Option | What it buys | What it costs |
|---|---|---|
| **`gix` (gitoxide)** | Pure Rust, blocking by default, no C toolchain, `#![forbid(unsafe_code)]`-friendly at our layer | The largest dependency tree any crate in this workspace would carry — larger than `ratatui`'s 50 and `tungstenite`'s tree, which `check_boundaries.py`'s own comment already calls "the second-largest external tree in the workspace." And it buys a *second implementation* of a format whose canonical implementation is already installed |
| **`git2` (libgit2)** | The reference C implementation's semantics, one crate | A C toolchain in the build for every contributor and every CI runner, `-sys` linkage, and a native library that `#![forbid(unsafe_code)]` cannot bound. `gateway`'s reasoning for accepting `tungstenite` turned on `forbid(unsafe_code)` bounding the blast radius "to a panic or a memory blow-up rather than RCE" — that argument runs the wrong way here |
| **Hand-rolled plumbing** | Zero dependencies | Reading loose and packed objects, zlib, pack indexes, delta chains, and the index format. This is the `sha2` mistake: a format where getting it subtly wrong is silent corruption, with a correct implementation a `Command` away |
| **Drive the `git` binary** | Zero Rust dependencies; exact semantics by construction; the same program the user's own `git diff` runs | A process spawn per operation; a runtime dependency on `git` being installed; output parsing |

> **Ruling: drive the `git` binary. `EXTERNAL["vcs"] = set()` — the second crate in the
> workspace, after `sandbox`, with an empty external row.**

The argument, in the repo's own precedent style:

- **`sha2` and `base64` were taken because there was nothing correct to call.** `check_boundaries.py`'s
  comment on `server`'s row says it plainly: "this workspace hand-rolls a word-wrapper and a
  U+2028 escape but should not hand-roll a cryptographic primitive," and base64 because "getting
  padding or the URL-safe alphabet wrong is a silent corruption at exactly the boundary this
  amendment exists to cross." Both are *primitives with no reference implementation on the host*.
  Git is the opposite: the reference implementation is installed, is the exact program whose
  output the user compares against, and is the one every peer harness in this corpus actually
  invokes.
- **`tungstenite` was taken because hand-rolling RFC 6455 is "~500 lines of security-sensitive
  byte handling" reachable "in the one crate a browser can reach."** `vcs` is reachable only from
  `server`'s turn boundary, over paths and object ids the harness itself produced. It is not the
  hostile-input surface `gateway` is, and `server::blob::probe` — this workspace's *other*
  hostile-input parser — was hand-rolled for that reason.
- **Every harness in the corpus that snapshots a workspace drives the binary, not a library.**
  t3code captures "via an isolated temporary Git index" behind `VcsDriver` (`reports/t3code.md`
  §5, §7); opencode's `snapshot.ts` "records a tree hash at each `step-start`"
  (`reports/opencode.md` §6); hermes's `tools/checkpoint_manager.py` takes "transparent shadow-git
  snapshots" (`reports/hermes-agent.md` §4). Three independent teams, three languages, the same
  choice. The one harness that does **not** shell out — codex — does not read git at all for this
  purpose (§2.4).
- **What it costs, named rather than glossed.** `git` must be on `PATH`. That is a runtime
  dependency on a program this design already assumes ("Commit as you go by default" is in
  jcode's 34-line prompt; every studied harness assumes a repo), and when it is absent the answer
  is §3's honest label, not a failure. Output parsing is bounded: exactly three commands, each
  with a `--porcelain`-class stable format, listed in §2.5 and pinned by tests.

**Rejected in passing:** vendoring a minimal object reader (all of hand-rolling's risk plus a
maintenance burden), and making the git integration an *extension-protocol* subprocess
(design.md 2.8) — the extension protocol is a deferred experiment with no activation, and
routing a v1 subsystem through an unbuilt one is how a deferral becomes a dependency.

### 1.4 Module map

```
crates/vcs/
  src/lib.rs        the public surface: `probe`, `capture`, `manifest`, `render`, `restore`,
                    `find_restore_snapshot`
  src/git.rs        the `Git` runner: argv construction, env scrubbing, timeouts, exit handling
  src/snapshot.rs   isolated-index capture -> ObjectId; the private ref namespace; `commit_worktree`,
                    the capture steps `restore` shares
  src/restore.rs    `restore` (rewrite the worktree to a snapshot) and `find_restore_snapshot`
  src/manifest.rs   `--numstat`/`--name-status` parsing -> Vec<FileChange>
  src/render.rs     the unified-diff render, and file-boundary truncation
  src/status.rs     `VcsStatus` — the honesty label (§3)
  src/config.rs     the constants and their provenance, with the provenance test
```

*Amended 2026-10-06 ([rewind.md](rewind.md) §5): `restore.rs` and its two entry points are new.
`restore` is the one entry point that writes the user's files; the other five only read them.
`snapshot.rs`'s capture steps became one function, `commit_worktree`, which `restore` runs for its
safety snapshot.*

`config.rs` copies `core::config` exactly, including its self-reading test: every `pub const` in
the file carries a comment containing the literal `PROVENANCE:`, and
`every_constant_has_a_provenance_comment` reads the file's own source via `include_str!` and
fails the build otherwise. CLAUDE.md's constants rule is enforceable in exactly one other place
in this workspace; this makes two.

---

## 2. What is snapshotted, and when

### 2.1 The three mechanisms in the corpus

| Harness | Mechanism | What it captures |
|---|---|---|
| **codex** | `TurnDiffTracker` (`codex/codex-rs/core/src/turn_diff_tracker.rs`) tracks baseline and current *content per path*, fed by `apply_patch` deltas, and renders with the `similar` crate. Its own doc says: "*Tracks the net text diff for the current turn from committed apply_patch mutations, **without rereading the workspace filesystem***" | Only what the patch tool did |
| **opencode** | `snapshot.ts` "records a tree hash at each `step-start` and emits `patch` parts listing changed files" (`reports/opencode.md` §6), backing `revert`/`undo` | The whole worktree, per step |
| **t3code** | "Every turn is bracketed by checkpoints stored as **hidden Git refs** under `refs/t3/checkpoints`, captured via an isolated temporary Git index" (`reports/t3code.md` §5) | The whole worktree, per turn |
| **hermes** | Shadow-git snapshots before file-mutating operations into `~/.hermes/checkpoints/store/` — "*This is NOT a tool — the LLM never sees it*" (`reports/hermes-agent.md` §4) | The whole worktree, out of tree |

### 2.2 The ruling

> **Ruling: capture the whole worktree with `git`'s own plumbing into an isolated index, at the
> turn boundary, as a commit under a private ref namespace `refs/hephaestus/turns/`. Baseline
> before the turn's first step, head after `TurnEnded`.**

t3code's mechanism, and t3code's own stated lesson for it: "*Use git for workspace state instead
of inventing a snapshot format. Hidden refs under a private namespace give exact diffs, exact
reverts, and zero new garbage-collection surface*" (`reports/t3code.md` §9 item 8).

### 2.3 Why the turn boundary, and not the step boundary

opencode captures per `step-start`. This spec captures per turn, and the reason is not cost
alone:

- **Per-step capture exists to power per-step revert**, which is what opencode uses it for
  (`revert`/`undo` backed by git snapshots, `reports/opencode.md` §6). This repo has no revert:
  design.md 4.4 rules that "branching exists in the log from day one but is exposed only via the
  replay runner." Capturing 50 tree hashes (`core::config::MAX_STEPS_PER_TURN`) to render one
  turn-level diff buys nothing anything renders.
- **gui.md §7.3's own ruling is turn-level**, quoting codex: "*the up-to-date snapshot of the
  turn-level unified diff*."
- **Cost is real and lands on the critical path.** `git add -A` walks the worktree; on a repo
  with a large untracked tree that is the dominant cost of a fast turn, and gui.md §3.6 says the
  server runs one turn at a time server-wide, so it is latency every client feels.

> **Deferred, with its trigger named: per-step capture lands the day a `turn/revert` or
> `step/revert` method is specced, and not before.** That method is the thing that makes a
> per-step tree hash worth its cost, and it is also the thing that would move this subsystem's
> home from `server` to a `core` seam (§1.1) — because a per-step hook has to run *inside*
> `run_turn`, where only `core` is.

*Note 2026-10-06: a turn-level restore now exists, under other names: `session/fork` with
`restore_files`, and `workspace/undoRestore` ([rewind.md](rewind.md)). It restores a turn's `base`, the
Baseline capture §2.5 already takes at every turn. So the trigger above has not fired: per-step capture
is still not needed, and still deferred. A step-level rewind ("back to just after this tool call") would
be the trigger now.*

[Verified completion](verification.md) adds two tree observations around a shell command
selected by the user. These use the same private index algorithm as §2.5. They create no
commits, refs or step-level restore points. An ordinary turn keeps its two existing captures.

### 2.4 Why not codex's content tracker

codex's `TurnDiffTracker` is the most attractive option on paper: no subprocess, no git
dependency, works in a non-git directory, and it is the harness gui.md §7.3 names as the
precedent for the wire shape. It is rejected on one structural fact.

> **codex's tracker is fed by `apply_patch` deltas and never rereads the filesystem. This repo's
> `bash` tool means an equivalent tracker would be blind to most real changes.**

design.md 3.3 gives the model `bash`. `sed -i`, `cargo fmt`, `npm install`, `rm`, a build script
that writes a generated file — every one of them is a workspace change with no `write`/`edit`
event behind it, and a content tracker reports nothing for all of them. codex's own code is
honest about the boundary: `track_delta` calls `self.invalidate()` the moment
`!delta.is_exact()`, discarding the whole turn's diff rather than reporting a wrong one. That is
the right instinct and it is §3's instinct — but the *frequency* differs: for codex, an
inexact patch is an edge case; for us, a `bash` call is the ordinary case.

A second, smaller reason: this repo's `write` tool already reads the previous file (for its
"was N lines, now M" note, `crates/tools/src/tools/write.rs`) and **discards it**. Feeding a
tracker would mean propagating before-content out of every mutating tool, through `ToolOutcome`,
into the log — which is a change to the closed surface's neighbourhood for a rendering feature.
The `bash` hole makes it not worth pricing.

**Recorded, because it is a real cost of this ruling:** the content tracker works in a directory
with no git at all, and the git snapshot does not. §3 is the whole answer to that, and it is a
worse answer than "it just works." It is chosen because "it just works, for the subset of
changes that happened to go through two of the six tools" is a worse property than an honest
label.

### 2.5 The plumbing, exactly

Four invocations, all run with `-C <cwd>` and the environment of §2.7:

1. **Probe** (once per session, at capture time — see §3.3):
   `git rev-parse --show-toplevel` → the repository root, or a non-zero exit meaning "not a
   repository."
2. **Capture** (twice per turn):
   ```
   GIT_INDEX_FILE=<tmp>  git add -A --                # stage the whole worktree into a private index
   GIT_INDEX_FILE=<tmp>  git write-tree               # -> tree ObjectId
                         git commit-tree <tree> -m …  # -> commit ObjectId, NO parent
                         git update-ref refs/hephaestus/turns/<session>/<turn>/{base,head} <commit>
   ```
3. **Manifest** (once per turn, at head capture):
   `git diff-tree -r -M --numstat --name-status -z --no-ext-diff --no-textconv <base> <head>`
4. **Render** (on demand, per `turn/diff` — §5):
   `git diff --no-ext-diff --no-textconv --no-color -M --find-renames <base> <head> -- <paths…>`

> *Amended 2026-09-01, diffs-plan.md Task 4 (implementation finding, empirically verified):
> step 3 as written above is not what the implementation runs. Combining `--numstat` with
> `--name-status` in one `git diff-tree` invocation silently drops the `--numstat` block — git's
> `diff_flush()` treats `DIFF_FORMAT_NAME_STATUS` as the format for the whole call, so the
> `--numstat` counts never print and nothing errors about the loss. `crates/vcs/src/manifest.rs`
> instead runs two invocations — `git diff-tree -r -M --name-status -z` and
> `git diff-tree -r -M --numstat -z` — and zips their per-file records positionally, since both
> walk the same two trees in the same order. A count mismatch between the two outputs fails
> loudly (`VcsStatus::Failed`) rather than silently misaligning a rename against the wrong line
> count. Cited: `crates/vcs/src/manifest.rs`.*

> *Amended 2026-10-06, [rewind.md](rewind.md) §5: a fifth entry point, **restore**, joins these four,
> and it is the only one that writes the user's files. In order: the probe above; `git cat-file -t` on
> the target (it must be a commit); a **safety snapshot**, step 2's own commands, now one function
> (`commit_worktree`) shared with `capture`, anchored at `refs/hephaestus/restores/<session>/<label>` by
> `git update-ref <ref> <commit> <all-zero id>`, which creates the ref and fails if it exists; then
> `GIT_INDEX_FILE=<that same private index> git read-tree --reset -u --no-recurse-submodules <target>`.
> The real index, `HEAD` and every other ref are untouched. The file list a restore reports is step 3,
> run from the safety snapshot to the target. A sixth entry point, `find_restore_snapshot`, reads one ref
> back with `git rev-parse --verify --quiet <ref>^{commit}`.*

**Why `commit-tree` and a ref, when a bare tree id would do.** A tree object with nothing
pointing at it is unreachable and `git gc` will drop it, which would make a diff evaporate
between the turn ending and the user clicking. A commit under a ref is reachable, which is the
entire mechanism t3code's hidden refs provide. The commit has **no parent** deliberately: a
parent chain would make these snapshots look like history and would keep every ancestor
reachable forever.

**Why an isolated index (`GIT_INDEX_FILE`).** `git add -A` against the user's real
`.git/index` would stage their working tree — silently rewriting what `git status` and `git
commit` do next. t3code isolates for exactly this reason (`CheckpointStore.ts`, via
`reports/t3code.md` §5). The temp index lives under the session's own scratch area and is
removed after each capture; a leaked one is harmless, since it is only ever read back by the
same two commands in the same call.

**Why `-z` on the manifest.** Paths with spaces, quotes, or newlines are legal and `git`'s
default output quotes them with C-style escapes that would then need un-escaping. `-z` gives
NUL-separated raw bytes and removes a parser.

### 2.6 What is included, and what is not

| | Included? | Why |
|---|---|---|
| Tracked file modified | yes | |
| New untracked file | **yes** | `git add -A` stages it. This is what a user means by "what changed" |
| Deleted file | yes | `-A` records deletions |
| Rename | yes, as a rename | `-M` on both manifest and render |
| **`.gitignore`d path** | **no** | `git add -A` honours ignore rules. Including them would sweep `target/`, `node_modules/`, and every build artifact into every diff — gigabytes, per turn. **The cost is real and named: a change the agent makes to an ignored file is invisible in the diff.** t3code makes the same trade by using git at all |
| File mode change | yes | Trees record mode; `100644` → `100755` shows as a mode line |
| Symlink | yes, as a link | Recorded as mode `120000` with the target as content |
| Submodule | **gitlink only** | The tree records the submodule's commit id; the submodule's *own* diff is not captured. A known gap, §10 Q4 |
| Binary file | yes, as `Binary files … differ` | Honest; §5.6 does not special-case it |
| Change outside `cwd` but inside the repo | **yes** | `rev-parse --show-toplevel` scopes to the repository, not to `cwd`. Recorded because it can surprise: a session in `crates/vcs/` shows a sibling crate's change too. The alternative — scoping to `cwd` — hides real changes the agent made, which is worse |

`tools-crate.md` §5.2 rules "**No `.gitignore` awareness in v1**" for the `grep`/`glob` tools.
That is a *different* statement about a different crate and is not contradicted here: `tools`
does not consult ignore rules; `vcs` gets them for free from `git` and could not avoid them
without `--force`, which §2.6's table rejects on size. Cross-referenced so the two lines do not
read as a conflict.

### 2.7 Environment, and reproducibility

Every invocation runs with a scrubbed, deterministic environment (CLAUDE.md's determinism rule
extended to a subprocess):

- `GIT_CONFIG_PARAMETERS` carrying `core.quotepath=false`, `diff.external=`, `core.pager=cat`
- `GIT_TERMINAL_PROMPT=0` — never block on credentials
- `GIT_OPTIONAL_LOCKS=0` — never take `index.lock`; a concurrent `git` in the user's own terminal
  must not fail because of us
- `GIT_AUTHOR_*`/`GIT_COMMITTER_*` set to a fixed harness identity and a fixed timestamp derived
  from the injected `Clock` — so the same worktree state produces the same commit `ObjectId`,
  which is what makes §4's "the identity determines the text" claim literally true
- `LC_ALL=C`, `TZ=UTC`
- **`GIT_CONFIG_NOSYSTEM` is deliberately NOT set.** It would also drop `core.excludesFile`,
  silently changing which paths are ignored — a change to §2.6's table by side effect. The two
  settings that actually matter for claude-code's raw-blob rule are neutralised by explicit
  flags instead (§5.7)

*Amended 2026-09-25 (auto-mode.md §10.1; auto-mode-plan.md Task 0 and implementation review 1).*
The first bullet is superseded. **A planted repo config used to run code host-side on the next
capture** [measured: a `.git/config` filter driver with an in-tree `.gitattributes`, and
`core.fsmonitor`, both executed on `git add -A`]. Every invocation now neutralizes config-driven
code execution:
- every override rides `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_<n>`/`GIT_CONFIG_VALUE_<n>` (the old
  `GIT_CONFIG_PARAMETERS` quoting was bypassed by a driver name containing `=`);
- `core.fsmonitor=`, `core.hooksPath=/dev/null` (load-bearing: `update-ref` runs the
  `reference-transaction` hook), plus `core.sshCommand=`, `credential.helper=`, `core.editor=`,
  `core.askPass=`;
- filter drivers are **enumerated per capture** (`git config --name-only -z --get-regexp
  '^filter\.'`) and each gets blank `clean`/`smudge`/`process` and `required=false`. Cost: an
  LFS-tracked file is snapshotted as its full blob, not as a pointer;
- the repo is resolved **once**, by a clean `git rev-parse --absolute-git-dir --git-common-dir
  --show-toplevel` with inherited `GIT_*` removed. The toplevel must be the root or its ancestor.
  Every later call pins `GIT_DIR`/`GIT_COMMON_DIR`/`GIT_WORK_TREE` to that answer, so a planted
  `.git/commondir` cannot redirect it. Linked worktrees work;
- a repo whose **local** config has `[include]`/`[includeIf]` is refused and reported as having
  no repository, so it gets no per-turn diff view;
- the Head capture is skipped when the Baseline found no repository, so a repo created mid-turn
  is never captured.

`GIT_CONFIG_NOSYSTEM` is still not set, for the reason above: the exec keys are now neutralized
explicitly instead.

*Amended 2026-10-06 (`9b5d2db` and `d24dfee`; `crates/vcs/src/git.rs`'s module doc, defects 6 and 7).*
Two more variables are set on every call, and one more repository shape is refused:
- `GIT_NO_LAZY_FETCH=1` and `GIT_ALLOW_PROTOCOL=none`. A planted promisor remote
  (`extensions.partialClone` and `remote.<name>.promisor=true`) made `git cat-file -t <unknown id>` fetch
  the object by running `remote.<name>.uploadpack` as a command. `restore` runs that on an id its caller
  chose, and `manifest` and `render` take caller-chosen ids too. The first variable turns the on-demand
  fetch off (git 2.44 and later). The second makes any fetch that does start fail before it spawns
  anything, on every git. Measured on git 2.50.1 only, not re-measured on 2.39;
- a repository whose config, in any scope, sets `core.worktree` is refused, as one with `[include]` is. A
  `core.worktree` that names an ancestor of the root passes the ancestor check above (a subdirectory
  session looks the same), and `restore`'s `read-tree` then rewrote and deleted files outside the project
  (reproduced on git 2.50.1). The query has no `--local`: with `extensions.worktreeConfig=true`, a
  `core.worktree` in `.git/config.worktree` moves the toplevel the same way. Cost: a session inside a
  submodule checkout gets no snapshots, because a submodule's git directory sets `core.worktree`. A linked
  `git worktree add` checkout is unaffected.

**In Auto, earlier-turn `turn/diff` can be lost** (auto-mode.md §7, §12 Q5). A sandboxed
`rm -rf .git` deletes `refs/hephaestus/turns/*` with the rest of history (measured, both
backends). `turn/diff` for those turns then fails. This is an accepted consequence of Q5: local
history is not protected in Auto.

### 2.8 Where it runs, and what it costs

Capture happens in `server::dispatch`'s `handle_submit_turn`: the baseline immediately before
`Agent::new`, the head immediately after `agent.run_turn` returns and before the
`Response::TurnSubmitted` is emitted. Nothing in `core` changes; `run_turn`'s signature is
untouched.

That is the dispatch thread, inside gui.md §3.6's one-turn-at-a-time window, so the cost is
paid by the user twice per turn. Two bounds:

- **`SNAPSHOT_TIMEOUT`** — a wall-clock budget per `git` invocation. On expiry the child is
  killed and the capture reports `VcsStatus::Timeout`, which is a §3 honesty state and not an
  error. `PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up`
  (`core::config::MAX_STEPS_PER_TURN`'s own wording). The principled replacement is a measured
  number from the maintainer's own repositories, and §10 Q5 is the question that gets it.
- **The render is not on the turn path at all.** §4's ruling means `turn/diff` renders on demand,
  so the expensive part (`git diff` over a large change) never blocks a turn.

codex's own constant is the closest peer number and is quoted for calibration rather than
copied, because it bounds a different operation (an in-process text diff, not a subprocess):
`DIFF_TIMEOUT: Duration = Duration::from_millis(100)`, commented "*Normal edits finish well
within 100 ms; pathological inputs fall back to a coarse, content-exact diff without stalling
tool completion*" (`codex/codex-rs/core/src/turn_diff_tracker.rs`).

### 2.9 The orchestrator question, answered before it is asked

`core::orchestrator` is "the single choke point — no `tool.execute` is reachable without a
preceding `Policy::decide`" (CLAUDE.md). This subsystem spawns processes without passing through
it, and that has to be argued rather than assumed:

> **The choke point governs *model-authored* execution. `vcs` executes a fixed argv the model
> cannot influence.**

Every argument in every invocation of §2.5 is either a literal, a path the harness canonicalized
itself, or an object id `git` produced. No model output reaches an argv, and `--` terminates
option parsing before any path in `git add -A --`. The one model-influenced value anywhere near
this surface is the *set of paths in the render's pathspec* (§5.6), and it is derived from the
manifest `git` itself produced, not from the client. This is the same standing this workspace
already grants `cli`'s own `std::process::Command` uses (`open`/`xdg-open` in `hephaestus gui`,
gateway-crate.md §8.2) — the harness running a fixed program on the user's behalf, not the model
running one.

Recorded as a rule the plan enforces by test: **no function in `crates/vcs` accepts a
`serde_json::Value`, and no argv element in `git.rs` is built from a caller-supplied string
other than a path or an object id that has been validated as 40/64 lowercase hex.**

---

## 3. Honest degradation

### 3.1 The doctrine, borrowed intact

`sandbox`'s `confine` is "total: an unsupported platform is *reported* as
`Enforcement::Unenforced`, never an `Err`, so no caller can route around the honesty label"
(CLAUDE.md, Seams). design.md 2.6 calls these "enforcement honesty labels" and dsh is the cited
source. This spec applies the identical shape to a workspace that is not a git repository.

> **Ruling: every `vcs` entry point is total. There is no `Result` on the "is this a repository"
> axis. Absence, unavailability, and timeout are *reported values*, never errors, and they ride
> the log and the wire so a client renders the reason instead of a blank panel.**

### 3.2 `VcsStatus` — the closed set

```rust
pub enum VcsStatus {
    /// A snapshot was taken.
    Captured { root: String, base: ObjectId, head: ObjectId },
    /// The workspace is not inside a git repository.
    NoRepository,
    /// `git` is not on PATH, or is older than the floor (§10 Q11).
    GitUnavailable { detail: String },
    /// A `git` invocation exceeded `SNAPSHOT_TIMEOUT`.
    Timeout { stage: Stage },
    /// `git` ran and failed. Carries the stage and the trimmed stderr.
    Failed { stage: Stage, detail: String },
}
```

`Stage` is `Probe | Baseline | Head | Manifest | Render`. Exhaustive matches, no `_` arm, per
CLAUDE.md's invariant applied to a new closed set. `detail` is trimmed to a bounded length and
carries `git`'s stderr verbatim inside it — a diagnostic a user can paste, which is what makes
`Failed` actionable rather than decorative.

There is **no `Full`-style variant that nothing constructs** here, unlike `Enforcement::Full`:
`Captured` is genuinely reachable, so the vocabulary has no aspirational member.

### 3.3 Capability and availability are different questions

web-client.md §11.1 item 1 rules the affordance "capability-gated: a `Diffs` capability
advertised at `initialize`. The affordance appears only when served." That is right and is kept.
But it answers *"does this build compute diffs"*, and it cannot answer *"does this workspace
have a git repository"* — a per-session fact the handshake happens before knowing.

> **Ruling: two gates, and they are not the same gate.**
> **(a)** `Capability::Diffs` at `initialize` says this build has the subsystem. It is a property
> of the binary. **(b)** `VcsStatus` in the per-turn event says what happened in this workspace.
> It is a property of the turn. A client that has (a) but sees (b) as `NoRepository` renders the
> reason, not an empty diff.

This is an amendment to how §11.1 reads and is raised as one in the plan, not folded in
silently: as written, §11.1's single gate implies the affordance's presence is the whole answer.

### 3.4 What each state renders

| `VcsStatus` | What the client shows |
|---|---|
| `Captured`, files non-empty | The changed-file list from the manifest; a control that fetches the text |
| `Captured`, files empty | "No file changes this turn." A positive statement, not an absent panel |
| `NoRepository` | "Diffs need a git repository. This workspace (`<root>`) is not one." No control |
| `GitUnavailable` | "`git` was not found on PATH, so changes cannot be shown." No control |
| `Timeout` | "Capturing this turn's changes took longer than `<N>`s and was stopped." No control |
| `Failed` | The stage and `git`'s own stderr, in a monospace block, unaltered |

The instinct is tui-crate.md §5.7's, applied again the way gui.md §3.6 applies it: **honesty
over silence.** A missing panel is indistinguishable from a bug.

---

## 4. The event — identity, not text

### 4.1 The ruling

> **Ruling: the log records the *identity* of the snapshot — the two commit object ids and a
> bounded per-file manifest. The unified diff text is never stored. It is derived on demand from
> the ids, which fully determine it (§2.7's fixed environment is what makes "fully" true).**

This is the same move the architecture already makes one level down. `ModelContext` "has no
public constructor and no `Deserialize` impl. `project()` is the only way to obtain one"
(CLAUDE.md) — the model-visible context is *derived* from the log, never stored beside it. A
turn's diff is a projection over the workspace state the log names, and storing the text would
be storing a projection.

Three concrete reasons it is also the cheap answer:

1. **`events.body` is a `TEXT` column in a `STRICT` table.** gui.md §7.2 rejected inline base64
   images on exactly this ground: "an inline base64 screenshot becomes several megabytes of JSON
   riding every projection and every `log/events` page." A large refactor's unified diff is the
   same object with a different MIME type.
2. **The `blobs` table cannot take it without a lie or a migration.** `blobs` is
   `(hash, mime, width, height, size, bytes, created_at)` with `width`/`height` `NOT NULL`
   (`crates/server/src/schema.rs`), and `blob/put` derives `mime` by *probing an image header* and
   refuses a format it cannot read (`crates/server/src/blob.rs`). Storing a diff there means
   either fabricating `width: 0, height: 0` — a lie in the store, permanently — or a
   `DB_SCHEMA_VERSION` bump, which is "strictly worse" than the other two constants
   (protocol-amendments-gui.md §6).
3. **`DB_SCHEMA_VERSION` stays at 2.** That is the win, and it is worth stating as one: the
   constant whose bump "destroys the whole local database" is untouched by an entire subsystem.

The precedent this most resembles in the corpus is opencode's, which records "*a tree hash at
each `step-start`*" (`reports/opencode.md` §6) rather than a stored patch — the identity, and the
diff derived from it.

**What it costs.** If the user deletes `refs/hephaestus/` or runs `git gc --prune=now` after
expiring the refs, an old turn's diff becomes underivable while its manifest remains in the log.
That is not corruption — the manifest still says which files changed and by how many lines — and
§5.5 gives it a typed error rather than a silent empty string. It is the same bargain design.md
makes everywhere: the log is the truth about *what the harness did*, the filesystem is the truth
about *what the files are*, and this design does not pretend the second is append-only.

### 4.2 The variant

One new `JournalEvent` variant — the 30th (`JournalEvent::VARIANTS` 29 → 30):

```rust
/// What the workspace looked like on either side of one turn (docs/design/diffs.md §4).
/// Appended by `server` exactly once per turn, after `TurnEnded`. Never model-visible.
WorkspaceSnapshotted {
    /// The turn this snapshot brackets.
    turn: TurnId,
    /// What happened. `Captured` carries the two object ids that determine the diff text;
    /// every other variant is an honest label, never an error (spec §3).
    status: VcsStatus,
    /// The per-file manifest, bounded by `MAX_MANIFEST_FILES`. Empty for every non-`Captured`
    /// status, and empty for a turn that changed nothing.
    files: Vec<FileChange>,
    /// `true` when the change set exceeded `MAX_MANIFEST_FILES` and `files` is a prefix.
    /// The count that was elided rides `omitted_files` rather than being inferable.
    truncated: bool,
    /// How many files the manifest could not carry. `0` unless `truncated`.
    omitted_files: u32,
}
```

with, in `events`:

```rust
/// A git object id: lowercase hex, 40 (SHA-1) or 64 (SHA-256) characters. Opaque here —
/// `events` never hashes anything and never resolves one. Same standing as `BlobHash`.
#[serde(transparent)]
pub struct ObjectId(String);

pub struct FileChange {
    /// Repository-relative, forward slashes, exactly as `git` reported it.
    pub path: String,
    /// `Some` only for a rename or a copy; the path the change came from.
    pub previous_path: Option<String>,
    pub status: ChangeStatus,       // Added | Modified | Deleted | Renamed | Copied | TypeChanged
    /// `None` for a binary file — `git --numstat` reports `-`, and reporting `0` would be a lie.
    pub added: Option<u32>,
    pub removed: Option<u32>,
}
```

`ObjectId` is a `#[serde(transparent)]` newtype over `String`, branded in TypeScript exactly as
`BlobHash` is — `check_boundaries.py`'s own note that "`BlobHash` is an opaque string in both" is
the precedent, and it is why this adds no dependency to `events`.

`added`/`removed` as `Option<u32>` rather than `u32` is deliberate and is the §3 instinct at
field granularity: `git --numstat` prints `-` for a binary file, and a client that renders `0`
for it has been told something false.

### 4.3 The hard-constraint check: is this a sixth surface variant?

protocol-amendments-gui.md §2.1 asks this question of every event-vocabulary change, and CLAUDE.md
makes it a stop condition: "Do not add a sixth surface variant; if a change seems to need one,
stop and report."

> **It is not. `WorkspaceSnapshotted` is a `JournalEvent`, and nothing about it wants to be
> model-visible.** `project()` ignores every `JournalEvent` (events-crate.md §4). The model does
> not need to be told what it just changed — it issued the calls — and putting a diff on the
> surface would spend context on a restatement of the turn it just ran, which is precisely the
> waste design.md 2.7's frozen-prefix rule exists to prevent. `SurfaceEvent::VARIANTS` stays at
> **5** and `surface_set_is_closed` does not move, which is a pinned assertion in the plan's
> final task, exactly as protocol-amendments-gui.md's own measurement recorded it for images.

A future experiment could want the opposite — telling the model its own diff before a
self-review step. That is a *projection* question (a `Shadow`-free, append-only user message,
design.md 2.7's rule for all dynamic content), not a sixth surface variant, and it is recorded in
§10 Q6 so the door is a door rather than a hole.

### 4.4 Where it is appended, and by whom

`server::dispatch::handle_submit_turn`, after `agent.run_turn` returns and after the store shares
are unwrapped back into `self`, via the same `notify_subscribers` path `log/append` and
`session/close` already use — **not** through `StoreSink`, which dies with the turn. One append,
one `Seq`, one `stream/event` per subscribed connection, through machinery that already exists.

Ordering, which matters for the client: the event is appended **after** `TurnEnded` (which
`core` appends inside `run_turn`) and **before** the `Response::TurnSubmitted` frame. So a
client sees `TurnEnded`, then the snapshot, then its slot frees — which is exactly the order
§6.3 needs.

**One event per turn, not two.** A baseline event at turn start and a head event at turn end
would be symmetric with `TurnStarted`/`TurnEnded`, and it is rejected: two variants cost two
entries in every census, two keys in the web client's total record, and two rows in the drift
test, to buy one property — that a *crashed* turn still names a diffable baseline. That property
is real and it is recorded as §10 Q1 rather than paid for pre-emptively (design.md 1.7: additions
must earn their place).

### 4.5 Staleness and identity

**Which turn a snapshot names** is not ambiguous: `turn: TurnId`, and `TurnId` is a `u32` minted
per session (`crates/events/src/ids.rs`). The snapshot's own `Seq` orders it against everything
else in the log. A client keys its diff panel on `(SessionId, TurnId)`.

Three staleness cases, each with a stated answer:

1. **The user edits files after the turn ends.** The snapshot does not change — it is a commit,
   frozen. `turn/diff` keeps returning what the turn did, which is the honest answer to "what did
   the agent change" and is why a *snapshot* was ruled rather than a live `git diff HEAD`.
2. **The user commits, rebases, or checks out mid-session.** Irrelevant to a captured turn: both
   ids are reachable via our own refs, so the diff survives a branch change. This is precisely
   the bug claude-code's changelog records having to fix in the live-diff design ("*Fixed the
   `/diff` panel not refreshing when you switch branches or commit outside the session*",
   `claude-code/CHANGELOG.md:1398`) — a snapshot cannot have it.
3. **The refs are gone.** §5.5's typed error. The manifest in the log still stands.

A **second** turn in the same session gets its own base, captured fresh at that turn's start —
not the previous turn's head. They are usually identical; when they are not, the difference is
the user's own edits between turns, and attributing those to the agent would be a lie. Stated
because it is the kind of thing an implementation quietly optimises into a bug.

---

## 5. The wire

### 5.1 The ruling: a method, plus an event that is not a notification

gui.md §7.1 pre-registered "`turn/diff` (or a `turn/diff/updated` notification)". This spec takes
neither reading exactly, and the difference is the interesting part:

> **Ruling: one new method, `turn/diff`. Zero new notifications. The live half is carried by
> `stream/event` — the snapshot manifest is an ordinary `JournalEvent`, so it fans out to every
> subscribed connection through machinery that already exists, and rehydrates through
> `log/events` for free.**

Why this is better than codex's `turn/diff/updated`, on this architecture specifically:

- **A new notification would need a new capability gate in both directions**
  (protocol-amendments-gui.md §5.3's "both directions" rule, learned the hard way), a new entry in
  `Notification::METHODS` (3 → 4), and a new arm in the web client's total record. An event needs
  none of those: `stream/event` already carries every `JournalEvent`, and the client's
  29-variant `JournalEvent` dispatch table becomes a 30-variant one — which is a `tsc` error until
  someone names it, i.e. the mechanism working.
- **Rehydration is free.** web-client.md §4.6's cursor replays `log/events` after a reconnect. A
  notification-only design would leave a client that reconnected after a turn ended with no way to
  learn the turn had a diff, which is the exact failure claude-code's changelog records for
  approvals ("*not showing a pending permission prompt … to viewers that connected after it
  appeared*", quoted in gui.md §5.3).
- **The final snapshot remains a turn-boundary event.** The desktop amendment above
  adds a provisional file list while a turn is running.

This is a **partial confirmation** of gui.md §7's pre-registered list and must be recorded as one
(§7): the method was predicted; the notification was predicted as an alternative and turned out
not to be needed at all; the `JournalEvent` variant was **not** on §7.1's list and is a recorded
gap of the same kind as `Capability::Blobs` and `ErrorData::UnknownBlob` — supporting vocabulary
a ruled addition could not be built without.

### 5.2 The method

```rust
Request::TurnDiff {
    session: SessionId,
    turn: TurnId,
    /// Restrict to these repository-relative paths. Empty means every path in the manifest.
    /// Present in v1 because it is the escape hatch for a change set too large to return
    /// whole (§5.6), not because a UI ships path filtering.
    paths: Vec<String>,
}
```

```rust
Response::TurnDiff {
    session: SessionId,
    turn: TurnId,
    base: ObjectId,
    head: ObjectId,
    /// The unified diff, raw. Never post-processed by the client (web-client.md §11.1 item 3).
    text: String,
    /// `true` when whole files were dropped to fit `MAX_DIFF_BYTES`. The text is still a
    /// VALID unified diff — §5.6.
    truncated: bool,
    /// Files dropped by truncation. `0` unless `truncated`.
    omitted_files: u32,
    /// The full render's byte length, so a client can say how much it is not showing.
    total_bytes: u64,
}
```

`Request::METHODS` 20 → 21, `"turn/diff"` inserted after `"turn/interrupt"` and before
`"turn/compact"` (declaration order is the census's order).

### 5.3 The capability

`Capability::Diffs`, the eleventh member.

> **Served in BOTH construction splits, unconditionally** — `Capabilities::v1_without_loop` and
> `Capabilities::v1_with_controls` alike, joining `Models` and `Blobs` as the third such
> capability.

*Amended 2026-09-04 (server-collapse-plan.md Task 2): "both construction splits" now survives
only because `v1_without_loop` survives as a fixture value — no `Server` constructor produces
it any more, every one produces `v1_with_controls` (server-crate.md §6.4.6). The claim above
was never about which constructor you call, only about which capability values `Diffs` sits in;
it is unaffected by the collapse and stays true for that reason alone.*

The rule server-crate.md §6.4.6 sets is that *what a `Server` serves is decided by how it was
constructed*, and the axis is the control inbox. `turn/diff` needs no inbox: it reads two object
ids out of a stored event and shells out. A bare `Server::new` can answer it as honestly as a
`Server::with_controls` can. The comment on `Capability::Blobs` states the test — "a build with
the `blobs` table (i.e. any build …) can serve them" — and the equivalent here is "a build with
the `vcs` crate linked", which is every build.

**`Request::capability()` gains an arm**, exhaustively, with no `_`:
`Request::TurnDiff { .. } => Some(Capability::Diffs)`. `None` stays reserved for `initialize`
alone, per the `Models` comment's own argument that widening that hole "would make 'every method
is gated' false."

### 5.4 Why not a `GET /diff/…` HTTP route

`gateway`'s route table (gateway-crate.md §4.2) gained `GET /blob/{hash}` as a *browser
accelerator* — because an `<img src>` cannot be a JSON-RPC call. A diff has no such forcing
function: it is text, rendered into DOM the client already builds from wire types.

> **Ruling: no HTTP route. `turn/diff` on the existing socket, and nothing is reserved in the
> route table.**

Rejected explicitly so the absence is a decision: an HTTP route would need its own read seam into
the store (the `BlobReader` problem gateway-crate.md §4.2 spent a whole batch resolving), its own
auth carrier, its own caching story, and its own reservation from the SPA fallback — for a
payload the socket carries fine.

### 5.5 Errors

One new `ErrorData` variant, and no new numeric code:

```rust
/// `turn/diff` naming a turn with no derivable snapshot: the turn has no
/// `WorkspaceSnapshotted` event, its status was not `Captured`, or the refs it names are gone
/// (spec §4.1's named cost). Carries WHICH, so the client renders a reason rather than a blank.
NoSnapshot {
    session: SessionId,
    turn: TurnId,
    reason: NoSnapshotReason,   // NoSuchTurn | NotCaptured { status } | RefsMissing
},
```

Coded `codes::NOT_FOUND` (`-32008`) — "the session exists; the thing asked for inside it does
not," which is that code's charter verbatim and is the standing that `NoActiveTurn` and
`UnknownBlob` already take. **Not** `-32602`: the params decoded perfectly.

`ErrorData::VARIANTS` 14 → 15.

### 5.6 Size, limits, truncation

Three numbers, and one rule about *how* to truncate that matters more than any of them.

| Constant | Value | Provenance |
|---|---|---|
| `MAX_MANIFEST_FILES` | 1000 | **PROVENANCE: NONE — an invented bound, flagged as such.** It exists to keep one event body small; the manifest for a 1000-file change is already past what any UI lists. Replacement: a measured p99 from the maintainer's own turns (§10 Q5) |
| `MAX_DIFF_BYTES` | 4 MiB | Derived, not invented: `server::transport::MAX_FRAME_BYTES` is 20 MB and one response must fit in one frame with its envelope; `server::blob::MAX_BLOB_BYTES` is 12 MiB and is the largest payload this protocol already carries. 4 MiB sits below both with room, and above any diff a human reads. **The behaviour at the cap, not the cap, is the design** |
| `MAX_STDERR_BYTES` | 4 KiB | The `Failed { detail }` bound. `cli::MAX_LOGGED_MESSAGE_BYTES` is 4096 for the same reason — a diagnostic, not a payload |

> **Ruling: truncation happens at *file boundaries*, never mid-hunk. `turn/diff` renders whole
> per-file diffs in manifest order until the next one would exceed `MAX_DIFF_BYTES`, then stops
> and reports `omitted_files` and `total_bytes`.**

The reason is not aesthetics: a unified diff cut mid-hunk is not a unified diff. Its header
claims a line count the body does not deliver, so `git apply` rejects it and any client-side
parser that trusts hunk headers mis-renders it. Returning a *valid, shorter* patch keeps the
one property that makes raw text worth returning at all. A single file whose own diff exceeds the
budget is returned alone, truncated at a hunk boundary within it, with `truncated: true` — and if
even one hunk exceeds the budget the response is the file's header plus a `Binary files differ`-
shaped notice, because at that point there is nothing honest left to show.

The `paths` parameter (§5.2) is what makes a truncated response recoverable: a client that wants
the omitted files asks for them by name. v1's client does not build that UI (§6.2); the parameter
exists so the wire is not the thing that has to change when it does.

**t3code is the measured evidence that a big diff is a real client cost, not a hypothetical**:
their web app renders diffs "through `@pierre/diffs` in a worker pool" (`reports/t3code.md` §8) —
a dedicated worker pool, for diff rendering alone.

*Amended 2026-09-01, diffs-plan.md Task 4: making truncated output "still a VALID unified diff"
for a binary record needs one more flag than this section's own invocations show — `--full-index`
— because `git apply --check` otherwise rejects a truncated binary hunk outright. §5.7 carries
the finding and cites the file.*

### 5.7 Raw blob content — the exact mechanism

gui.md §7.3: "claude-code switched `/diff` to raw git blob content, *ignoring the user's
configured diff drivers and textconv* — copy that." The changelog entry
(`claude-code/CHANGELOG.md:769`; gui.md cites `:243`, correct when written — the changelog grows
at the top) reads: "*Improved the `/diff` view, the Remote Control workspace diff, and file-edit
diffs in Claude Code on the web sessions to use raw git blob content, ignoring workspace-
configured diff drivers and textconv.*"

> **Ruling: `--no-ext-diff --no-textconv` on every diff-producing invocation, plus
> `diff.external=` in `GIT_CONFIG_PARAMETERS` (§2.7) as the belt to that suspenders.**

- `--no-ext-diff` disables `diff.external` and any `diff.<driver>.command` a `.gitattributes`
  selects.
- `--no-textconv` disables `diff.<driver>.textconv`, the hook that turns a `.docx` or a PNG into
  prose before diffing.

Why copy it: a diff driver is *arbitrary repository-controlled command execution* selected by a
`.gitattributes` file, and a cloned repository is untrusted input. Running one to render a review
panel would let a repository choose what the human reviewing it sees — and execute code to do so.
That is a stronger reason than claude-code's changelog gives, and it is why this is a **security
ruling** in this spec, not a fidelity preference.

**The cost, stated:** a repository that configures a textconv driver precisely so its binary
assets diff readably gets the raw-bytes rendering instead. Correct trade, and the client's
obligation is "not to undo it by post-processing" (web-client.md §11.1 item 3).

> *Amended 2026-09-01, diffs-plan.md Task 4 (implementation finding, empirically verified):
> `--full-index` is required in addition to `--no-ext-diff --no-textconv` for the render's output
> to survive §5.6's file-boundary truncation and still pass `git apply --check` on a binary
> record. Without it, `git apply --check` rejects a truncated binary diff hunk outright — "cannot
> apply binary patch to 'X' without full index line" — even though the record is `git`'s own
> unmodified output, because a truncated binary patch has no other way to recover the pre-image.
> `crates/vcs/src/render.rs`'s render invocation is therefore `git diff --no-ext-diff
> --no-textconv --no-color -M --find-renames --full-index <base> <head> -- <paths…>`, one flag
> more than §2.5 step 4's literal text. Cited: `crates/vcs/src/render.rs`.*

---

## 6. What the web client renders, and what waits

### 6.1 The first slice

web-client.md §11.1 said "the client's share of the diff work is a day." This is that day, and
it is deliberately not more.

1. **The manifest renders from the event, with no request.** `WorkspaceSnapshotted` arrives on
   `stream/event` at turn end. Its `files` become a collapsed **"N files changed, +A −R"** row in
   the transcript, at the turn's end — one `ChatItem`, projected in `web/src/projection/chat.ts`
   like everything else, with the projection staying pure (web-client.md §5.1).
2. **Expanding the row lists the files** — path, status letter, `+A −R` — still with no request.
   This is the affordance that earns its place cheaply: a user who only wants "what did it touch"
   never fetches a byte.
3. **A "View diff" control issues `turn/diff`** and renders `text` as monospace lines with
   per-line classes for `+`/`-`/`@@`/header. `truncated` renders one honest line naming
   `omitted_files` and `total_bytes`.
4. **Every §3.4 honesty state renders its sentence.** Non-`Captured` statuses produce the row and
   the reason, and no control.

**No HTML sink, and the same lint enforces it.** The diff renderer builds React elements from a
line array. `dangerouslySetInnerHTML` stays banned (web-client.md §7.3 S6), and a syntax
highlighter that emits markup is banned by the same rule that bans `anser`'s HTML mode — "a parser
that emits markup is an HTML sink wearing a library's name" (web-client.md §11.2).

**The sanitizer applies.** Diff text is repository-controlled, so it is exactly the input
web-client.md §7.3 and gui.md §4.6 exist for: bidi overrides, zero-width characters and
look-alikes are neutralized before display. A diff panel is a *review* surface — the place where
a hidden bidi override does the most damage, since the whole point is that a human decides
something based on what they read.

### 6.2 What is deferred, each with a reason

| Deferred | Reason |
|---|---|
| **Side-by-side view** | Doubles the layout work and needs intra-line alignment. gui.md §1.4's thin-slice discipline: the unified view is what `git diff` produces and what the snapshot ruling delivers |
| **Syntax highlighting** | A grammar set, a tokenizer, and an HTML-or-elements decision — the exact shape web-client.md §11.2 refused for markdown. It is also the thing that makes a diff renderer need a worker pool (t3code) |
| **Virtualisation** | Already a committed `NOT_PORTED` row for the transcript (web-client.md §9). A diff panel inherits it: `MAX_DIFF_BYTES` bounds the DOM, which is why the cap and this deferral are one decision |
| **Word-level intra-line diff** | Pure presentation over data we do not have; `git`'s `--word-diff` is a different render, not a refinement of this one |
| **Per-file lazy fetch** | The `paths` parameter exists (§5.2) and the UI does not use it. Building the UI before a diff is measured too large is scaffolding for a need that has not spoken (design.md 1.7) |
| **Staging, reverting, editing from the panel** | A write path. §0 scopes this to review; revert is t3code's `checkpoint.revert` and is a different subsystem with a different risk profile |
| **Live diff text** | The live workspace preview lists files and counts. Unified diff text uses the final snapshot. |
| **Diffing binary/image files visually** | `Binary files … differ` is what git says and what we show |

Each becomes a `NOT_PORTED`-style committed row with its reason string, in the same table
web-client.md §9 already enforces, so the absence stays a reviewed decision rather than drift.

### 6.3 The slot, and why the ordering works

`turn/diff` is an **ordinary** request: it goes in `SLOT_BOUND` in
`web/src/runtime/methods.ts`'s three-way partition (web-client.md §10.4), **not** in `CONTROL`.
The three control methods bypass the slot because an approval that waited for the slot would
deadlock on the `turn/submit` occupying it (web-client.md §4.3); nothing about a diff fetch has
that shape.

The consequence is that a diff cannot be fetched while a turn runs — and it does not need to be.
§4.4's ordering gives: `TurnEnded` → `WorkspaceSnapshotted` (manifest on screen) →
`Response::TurnSubmitted` (slot frees) → user clicks → `turn/diff`. The manifest, which is the
part that wants to be live, arrives on the notification path that has no slot at all.

Bucketing it is not optional: the partition "fails until someone buckets it deliberately"
(CLAUDE.md), so the day `turn/diff` joins `Request::METHODS` the web client's own check goes red.
That is the mechanism working, and the plan sequences the bucketing with the codegen rather than
after it.

---

## 7. Version accounting

Following protocol-amendments-gui.md §6's table shape and its one-bump-per-commit rule.

| Constant | Today | After | Cost of the bump |
|---|---|---|---|
| `events::SCHEMA_VERSION` | 2 | **3** | Every existing session refuses `session/resume` with `-32002`. Per protocol-amendments-gui.md §6's own correction: `log/events` and `stream/subscribe` are **ungated** and will hand a v3 client v2 bodies with no signal. This delta is purely additive (one new variant), so a v2 body decodes fine under v3 types — the same standing the image bump had, and the same open question (§10 Q9) |
| `protocol::PROTOCOL_VERSION` | 10 | **11, or 12** | 11 if the event vocabulary and the method land in one commit; 12 if two, because `Event` rides the wire so the event change is itself a protocol change. §6.2's rule is one bump per commit that changes the vocabulary, never batched ahead. The plan (Tasks 6 and 8) lands them separately and therefore predicts **12** |
| `server::DB_SCHEMA_VERSION` | 2 | **2 — unchanged** | Nothing is stored in SQLite. §4.1's ruling buys this outright |

**The `SCHEMA_VERSION` bump should not be batched with anything, because there is nothing to batch
with.** protocol-amendments-gui.md §6.2's batching ruling existed because two amendments both
touched the constant and were adjacent in the order of work. Item 9 is alone at its position;
batching it with item 10 (Electron) is meaningless, since Electron touches no vocabulary.

**Everything downstream of a vocabulary change, enumerated so no task discovers it late:**

- `JournalEvent::VARIANTS` 29 → 30 and `JournalEvent::NAMES` gains `"workspace_snapshotted"`.
- `Request::METHODS` 20 → 21; `Notification::METHODS` **unchanged at 3** — the prediction §0.1
  makes and §5.1 earns.
- `Capability` gains `Diffs` (10 → 11 arms); both `Capabilities::v1_*` constructors gain it in
  `served`; `every_seam_answers_not_yet_served`'s table-driven test is unaffected because
  `Diffs` is never in `not_yet_served`.
- `ErrorData::VARIANTS` 14 → 15.
- `ts-rs` regeneration under `web/src/wire/generated/`, the drift test in `crates/protocol/tests/`,
  and `web/src/wire/kinds.ts`'s runtime census.
- `web/`'s total records: the `JournalEvent` dispatch table (missing key = `tsc` error), the
  `ErrorData` table, the `Response` table, and `methods.ts`'s partition.
- `crates/tui/` — **nothing**. The no-wildcard invariant covers `SurfaceEvent` alone (CLAUDE.md);
  `crates/tui/src/app.rs` already carries `_` arms on `Response` and ignores journal variants it
  does not render, so a new `Response` variant and a 30th `JournalEvent` compile against it
  untouched. §10 Q10 asks whether the TUI *should* get a diff view; this spec does not build one.

  *Amended 2026-09-01, diffs-plan.md Task 14 (measurement, falsified): this claim was already
  stale when written. `crates/tui/src/app.rs`'s match on `Response` and `crates/tui/src/render.rs`'s
  match on `ErrorData` and on `Capability` are each exhaustive with no `_` arm — every prior
  amendment landed by name, not by wildcard — so `Response::TurnDiff`, `ErrorData::NoSnapshot`
  and `Capability::Diffs` each forced a compile-time arm, 23 lines across the two files
  (`git diff --stat 16e6782..HEAD -- crates/tui`). The `JournalEvent` half of the claim holds —
  nothing renders `WorkspaceSnapshotted` — and the TUI still issues no `turn/diff` request; only
  the "compiles against it untouched" half was wrong.*
- `crates/cli/` — **nothing required**, on the same mechanism (`repl.rs` has a `_` arm on
  `Response`). Whether the REPL — the *conformance* client, cli-crate.md §4.1 — should gain a
  `turn/diff` command is a real question with a real answer ("a method no client exercises is a
  method no test covers"), and it is deliberately not answered here: it is the REPL's spec's
  call, not this subsystem's.

  *Amended 2026-09-01, diffs-plan.md Task 14 (measurement, falsified in the same shape as the
  `crates/tui/` note above): "nothing required" held for the `Response` match `repl.rs` owns, but
  `crates/cli/src/render.rs`'s separate matches on `Capability` and `ErrorData` are exhaustive
  with no `_` arm, so `Capability::Diffs` and `ErrorData::NoSnapshot` each forced a compile-time
  arm there too — 11 lines (`git diff --stat 16e6782..HEAD -- crates/cli`). Not part of §0.1's
  pre-registered zero-line list (`cli` was never named in it), but recorded here for the same
  reason the `tui` finding is: a claim this section makes by name, checked and corrected.*
- `scripts/check_boundaries.py`: `ALLOWED["vcs"] = set()`, `EXTERNAL["vcs"] = set()`,
  `ALLOWED["server"]` gains `"vcs"`.
- `CLAUDE.md`'s crate table gains a row; **design.md 4.2's crate list is amended** — see the
  plan's amendment list, where it is raised as a defect that predates this item.

---

## 8. Testing

Three layers, mirroring the discipline tui-crate.md §9 set and web-client.md §10 ported.

**Layer 1 — `vcs`, against real temporary repositories.** `crates/vcs` tests create real repos in
`TempDir`s and run real `git`. This is not an integration-test smell: the crate's entire contract
is "what `git` does," so mocking `git` would test a fiction. The suite covers every row of §2.6's
table, every `VcsStatus` variant including `NoRepository` (a bare `TempDir`) and `GitUnavailable`
(a `Git` runner pointed at a nonexistent binary), the `-z` path parser against paths with spaces,
quotes and newlines, and §5.6's file-boundary truncation asserted by **piping the truncated output
through `git apply --check`** — a validity proof, not a length assertion.

**A repository-free CI must not silently skip this.** If `git` is absent the suite fails loudly
rather than passing vacuously, following the live-provider-test precedent inverted: those skip
loudly because they cost money and need a key; this one has neither excuse.

**Layer 2 — `server`, end to end.** A real `Server` over real pipes in a real repo: submit a turn
whose scripted provider issues a `write` call, assert the `WorkspaceSnapshotted` event lands with
`Captured` and the right file, assert `turn/diff` returns text containing the change, assert a
second turn gets its own base, and assert a non-git workspace produces `NoRepository` and a
`turn/diff` answering `NoSnapshot { NotCaptured }`. `crates/server/tests/` already has the shape.

**Layer 3 — Playwright, against a real daemon in a real repository.** `scripted_daemon` gains a
mode that runs in a git repo the harness `git init`s, so the flow is: submit → tool card → turn
ends → "1 file changed" row appears from the event → click → real diff text on screen. This is
§0.1's measurement (3) and it is the only layer that proves the manifest arrived without a
request, because that is a statement about which frames crossed the wire.

**One assertion that is not a test of this subsystem but must not be dropped:**
`SurfaceEvent::VARIANTS == 5` and `surface_set_is_closed` unchanged, re-asserted in the closure
task. §4.3 makes the claim; the plan proves it the way protocol-amendments-gui.md's own
measurement did.

---

## 9. Worked example

A session in `~/proj` (a git repo, clean). The user asks for a rename; the model issues one
`edit` and one `bash` call (`cargo fmt`).

```
seq  body
---  ------------------------------------------------------------------
 …   Journal(TurnStarted { turn: 3, trigger: UserInput })
 …   Surface(UserMessage { … })
 …   Journal(StepStarted { step: (3,0) })
 …   Surface(AssistantMessage { calls: [edit, bash] })
 …   Journal(ToolCallDispatched { call: "c1", name: "edit", … })
 …   Journal(ToolCallDispatched { call: "c2", name: "bash", … })
 …   Surface(ToolResult { call: "c1", … })
 …   Surface(ToolResult { call: "c2", … })
 …   Journal(StepEnded { step: (3,0) })
 …   Journal(TurnEnded { turn: 3, reason: Completed })
 42  Journal(WorkspaceSnapshotted {
        turn: 3,
        status: Captured { root: "/home/u/proj", base: 4f3a…, head: 9c17… },
        files: [
          { path: "src/lib.rs",  status: Modified, added: Some(12), removed: Some(9)  },
          { path: "src/main.rs", status: Modified, added: Some(3),  removed: Some(3)  },
        ],
        truncated: false, omitted_files: 0,
     })
```

`src/main.rs` was touched only by `cargo fmt` — no `write`/`edit` event names it anywhere in the
log, and it is in the diff because the snapshot reads the *worktree*, not the tool record. That is
§2.4's argument as a concrete line.

The client renders **"2 files changed, +15 −12"** at the end of turn 3, from `seq 42` alone. The
user clicks; the client sends `turn/diff { session, turn: 3, paths: [] }`; the server runs
`git diff --no-ext-diff --no-textconv --no-color -M 4f3a… 9c17…` and returns ~2 KB of text.
Nothing was stored twice, and `DB_SCHEMA_VERSION` never moved.

---

## 10. Open questions

**Q1 — Should the baseline be logged at turn start, so a crashed turn is still diffable?**
§4.4 rules one event at turn end. A process killed mid-turn leaves a `refs/hephaestus/…/base`
that no event names, and crash recovery's synthesized `TurnEnded { Aborted }` has no snapshot
beside it. A second variant (or an `Option<ObjectId>` on `TurnStarted`, which would be a *field*
change to an existing variant and therefore cheaper) would fix it. **Revisit trigger:** the first
time a maintainer wants to see what a crashed turn did. Not paid for pre-emptively.

**Q2 — Per-step capture, and what actually triggers it.** §2.3 names `turn/revert` as the trigger.
Open: whether revert is worth building at all here, given design.md 4.4's linear-session ruling
and that the replay runner already exists for the log half. t3code's lesson — "reverting the
workspace and the conversation together is what users actually mean by 'undo'"
(`reports/t3code.md` §9) — is the argument for; gui.md §3.6's one-turn-at-a-time is the argument
that the demand has not arrived.

**Q3 — Who prunes `refs/hephaestus/`, and when?** Two refs per turn accumulate forever in the
user's own repository, keeping their objects alive against `git gc`. design.md's standing instinct
is "deletion of the file remains the user's, with `rm`" (gui.md §7.4), and the ref equivalent is a
one-line `git for-each-ref … | git update-ref -d`. Open: whether the daemon should expire refs
older than N days on idle shutdown (gateway-crate.md §6.6 already has an idle hook), and whether
that counts as "deleting truth." Compare hermes, which sidesteps this entirely with an out-of-tree
deduplicated store (`reports/hermes-agent.md` §4) at the cost of its own GC.

**Q4 — Submodules, worktrees, sparse checkouts, and `$GIT_DIR` oddities.** §2.6 records submodules
as gitlink-only. Untested and unruled: a session whose `cwd` is a linked worktree, a sparse
checkout where `git add -A` sees a partial tree, and a repository with `core.bare = true`. Each is
a real configuration; none is v1's.

**Q5 — The measured cost of capture, and the constants that depend on it.**
`SNAPSHOT_TIMEOUT` and `MAX_MANIFEST_FILES` both carry `PROVENANCE: NONE`. The measurement is the
maintainer's own repositories over a week of ordinary use: p50/p99 of each `git` invocation, and
the file-count distribution of a real turn. Until then both are invented bounds flagged as such,
and neither may be cited as validated.

**Q6 — Should the model ever see its own diff?** §4.3 rules it is not a surface variant. It could
still enter the projection the way every other dynamic content does — an append-only user message
(design.md 2.7) — as a self-review step. That is an experiment with its own hypothesis
(docs/experiments/README.md), not a change to this subsystem, and it is recorded here so the
option is not lost.

**Q7 — Non-UTF-8 paths and non-UTF-8 diff content.** `git` emits raw bytes; `events` and
`protocol` carry `String`. v1 lossily converts and does not say so. Open: whether a path that
cannot round-trip should be reported as a distinct `ChangeStatus`-adjacent honesty state, or
whether `String::from_utf8_lossy` with a per-file flag is enough. This is the same class of
question `server::blob::probe` answered for bytes and is deliberately not answered here.

**Q8 — A workspace that becomes a repository mid-session.** §3.3 makes availability a per-turn
fact rather than a per-session one, so `git init` between turns is handled by construction: turn 4
captures where turn 3 reported `NoRepository`. Open: whether the *client* handles a status that
changes mid-session gracefully, or renders a confusing history. A UI question, deliberately left
to first contact.

**Q9 — The ungated `log/events` / `stream/subscribe` schema gap, inherited.**
protocol-amendments-gui.md §6's own correction found that these two paths hand a client
older-schema bodies with no version signal. This bump is additive so nothing misreads today, but
this is the second consecutive additive bump relying on that, and the first non-additive one turns
a refusal into a silent misread. Same question as protocol-amendments-gui.md Q11; recorded here so
it is not counted once and forgotten.

**Q10 — Does the TUI get a diff view?** §7 says `crates/tui` changes by zero lines, which means
the TUI silently ignores `WorkspaceSnapshotted`. That is honest but asymmetric, and gui.md §4.3's
`NOT_PORTED` discipline runs the other way (the GUI's losses are tracked; the TUI's are not).
Open, and a candidate first row of a `NOT_PORTED` table pointing the other direction.

> *Second instance, 2026-09-01: [todo.md](todo.md) §6.3 refuses a TUI todo panel for the same
> reason and records it as [todo.md](todo.md) §11 Q4. The asymmetry gui.md §4.3's `NOT_PORTED`
> discipline creates — the GUI's losses are tracked, the TUI's are not — now has two instances and
> no mechanism. The next capability that renders in one client and not the other should rule it
> rather than adding a third.*

**Q11 — A `git` version floor.** `-z` on `diff-tree`, `--no-textconv`, `GIT_OPTIONAL_LOCKS` and
`GIT_CONFIG_PARAMETERS` are all long-standing, but "long-standing" is not a version number, and
`VcsStatus::GitUnavailable { detail }` currently covers "absent" and "too old" with the same
variant. Open: what the floor is, whether to probe it once per session with `git --version`, and
whether a too-old git deserves its own honesty state.

**Q12 — Concurrent external git activity.** `GIT_OPTIONAL_LOCKS=0` keeps us from taking
`index.lock`, so we do not break the user's terminal — but the reverse is untested: a `git
checkout` running in another terminal *during* our capture yields a snapshot of a half-swapped
worktree. Bounded in damage (a wrong diff, not a wrong repository), unruled in behaviour.

**Q13 — Should the REPL gain a `turn/diff` command?** §7 records that `cli` needs no change to
compile. But cli-crate.md §4.1 rules the REPL's job is *conformance*, and tui-crate.md §11's
coverage checklist exists because a method no client exercises is a method no test covers on the
wire. The web client covers `turn/diff` at layer 3 (§8), so the gap is narrower than it looks —
but it is the first method in this protocol whose only Rust-side exercise is a test rather than a
client. Left to cli-crate.md, not answered here.
