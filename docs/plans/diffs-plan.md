# Implementation Plan — diffs (`hephaestus-vcs`, the event, the method, the panel)

Executable by implementer subagents working test-first. **Fourteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end.

Spec: **[docs/design/diffs.md](../design/diffs.md)** (2026-08-30) — **authoritative**. Its
rulings are decided; this plan sequences them and does not re-open them. Where implementing one
surfaces a contradiction with a sibling spec, it goes in
[Amendments this plan requires](#amendments-this-plan-requires) rather than being patched
silently.

Parent decision record: **[docs/design/gui.md](../design/gui.md)** — §0 (the hypothesis and its
measurement, binding), §7.1 (the pre-registered `turn/diff` row), §7.3 (the snapshot ruling),
§7.5 (no `fs/*`), §8 item 9. Siblings, all merged and shipped:
[server-crate.md](../design/server-crate.md) §2.3, §5, §6.4;
[protocol-amendments-gui.md](../design/protocol-amendments-gui.md) §2 (the closest structural
precedent — a vocabulary change across `events`/`protocol`/`server`), §5 (the capability audit),
§6 (version accounting); [web-client.md](../design/web-client.md) §3, §5, §9, §10, §11.1;
[gateway-crate.md](../design/gateway-crate.md) §4.2; [tools-crate.md](../design/tools-crate.md)
§5.2; [sandbox-crate.md](../design/sandbox-crate.md) (the honesty doctrine).

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **GUI client (web + daemon)** row's
hypothesis is binding and **Task 14 records its measurement for gui.md §8 item 9**.

Form and closest content precedent: [protocol-amendments-gui-plan.md](protocol-amendments-gui-plan.md)
(a vocabulary change landing across four crates with two version constants moving) and
[gateway-crate-plan.md](gateway-crate-plan.md) (a new crate arriving with its own boundary rows).

---

## What this plan owns

gui.md §8 orders ten items. **This plan owns exactly one: item 9.**

| gui.md §8 item | Owner |
|---|---|
| 1–8 | shipped; see the three result blocks in docs/experiments/README.md |
| **9 — diffs** | **this plan, Tasks 1–14** |
| 10 — Electron shell | a later plan, unstarted |

**Not in scope, by ruling, and a task that seems to need one is a plan defect to raise rather
than a scope to reinterpret:**

- **No revert, no checkpoint restore, no staging.** diffs.md §0. A write path is a different
  subsystem with a different risk profile.
- **No per-step snapshots.** diffs.md §2.3, deferred with `turn/revert` named as its trigger.
- **No `fs/*` file API.** gui.md §7.5 refuses one and this plan does not reopen it.
- **No HTTP route.** diffs.md §5.4. `gateway` is untouched by this plan — zero files, zero
  boundary rows, zero route-table entries.
- **No TUI diff view.** diffs.md §7 predicts `crates/tui/` changes by zero lines and §10 Q10
  records the asymmetry. A `git diff --stat` proving it is Task 14's measurement.
- **No new external Rust dependency, anywhere.** diffs.md §1.3.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `core`'s and `gateway`'s do ("Global Constraint 11").

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, or `futures`, transitively included. Every
   `git` invocation is a blocking `std::process::Command`; the timeout is hand-rolled polling
   (`try_wait` + a bounded sleep), because `wait_timeout` is not in std and a crate for it would
   violate Constraint 3.
2. **No `HashMap`/`HashSet` anywhere iteration order can reach an event, a serialized value, or
   a rendered string** (CLAUDE.md, Determinism). `Vec`/`BTreeMap`. This bites in `manifest.rs`,
   where the natural shape is a path-keyed map — use a `Vec<FileChange>` in `git`'s own output
   order, which is stable and sorted, and which is also the order §5.6's truncation depends on.
3. **`EXTERNAL["vcs"] = set()`.** The crate takes no external dependency. Not `similar`, not
   `gix`, not `git2`, not `tempfile`, not `wait-timeout`. diffs.md §1.3 argues this at length; a
   task that believes it needs one has found a spec defect and must raise it, not add it. The
   temp index path is built from `std::env::temp_dir` + a name derived from the session and turn
   ids, and removed by the same function that created it.
4. **`ALLOWED["vcs"] = set()`.** `vcs` depends on no `hephaestus-` crate — not even `events`.
   Object ids leave as `String`, paths as `String`, counts as `u32`; `server` maps them into
   event bodies. A `vcs` → `events` edge is a spec defect to raise (diffs.md §1.1).
5. **`server` is the only consumer.** `ALLOWED["server"]` gains `"vcs"`; no other row changes.
   `core`, `tools`, `providers`, `sandbox`, `gateway`, `tui` and `cli` gain nothing.
6. **`SessionStore` stays the single writer** (server-crate.md §2.3). This plan opens no database
   connection, adds no table, and does not touch `DB_SCHEMA_VERSION`. If a task appears to need a
   second connection, that is diffs.md §4.1 being violated — raise it.
7. **`Server::handle` stays a pure `(state, frame) -> Vec<frames>` function.** `turn/diff`'s
   handler shells out to `git`, which is IO — and it runs on the dispatch thread inside `handle`,
   exactly as `SessionStore`'s SQLite calls already do. "Pure" in server-crate.md's sense means
   no threads and no sockets, not no syscalls. Stated because it looks like a violation and is
   not; a task that adds a *thread* here is one.
8. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5. No task may add a
   surface variant, and `project()` continues to ignore every `JournalEvent` (diffs.md §4.3).
9. **Every `Approver`/`Policy` path is untouched.** `vcs` runs a fixed argv the model cannot
   influence (diffs.md §2.9). No task may accept a `serde_json::Value` into `crates/vcs`, and no
   argv element may be built from a caller string that is not a path or a validated hex object id.
10. **Constants cite provenance.** `crates/vcs/src/config.rs` carries every `pub const` with a
    `PROVENANCE:` comment and a self-reading test, copied from `crates/core/src/config.rs`
    including its `include_str!` mechanism. "Seemed reasonable" is not provenance;
    `PROVENANCE: NONE — an invented bound, flagged as such` is (diffs.md §5.6).
11. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` on the new crate. Edition
    2024, default `cargo fmt`.
12. **Test-first**, inline `#[cfg(test)] mod tests` unless the task says otherwise (end-to-end
    suites live in `crates/*/tests/`).
13. **Amend in the same commit.** When behaviour differs from what a spec says, the spec changes
    in that commit or the change does not land (CLAUDE.md). Amendments this plan already knows it
    needs are listed at the bottom; a new one is raised, not absorbed.

### Specific to this plan

14. **`PROTOCOL_VERSION` bumps by exactly one per commit that changes the wire vocabulary, and is
    never bumped ahead of a change** (protocol-amendments-gui.md §6.2). Task 6 takes it 10 → 11
    (the event rides the wire); Task 8 takes it 11 → 12 (the method). Two bumps, predicted in
    advance — diffs.md §7.
15. **`SCHEMA_VERSION` 2 → 3 happens exactly once, in Task 6, and `SCHEMA_VERSION`'s comment
    gains its own line** in the style events-crate.md §8.2 already shows. Every task before 6
    leaves it alone; every task after 6 must not touch it.
16. **`DB_SCHEMA_VERSION` does not move.** If a task believes it must, diffs.md §4.1 has been
    violated — stop and report.
17. **Honesty states are values, never errors.** No function in `crates/vcs` returns
    `Result<_, NotAGitRepo>`. `VcsStatus` is the return channel for absence, unavailability,
    timeout and failure (diffs.md §3.1, `sandbox::confine`'s exact shape). A task that adds a
    `?` where a `VcsStatus` belongs has broken the doctrine.
18. **No exhaustive match gets a `_` arm** — on `VcsStatus`, `Stage`, `ChangeStatus`,
    `NoSnapshotReason`, `JournalEvent`, `Capability`, `ErrorData`, `Response`, or `Request`.
    Adding a variant must be a compile error.
19. **The web client's total records and partition are part of the deliverable, not follow-up.**
    A task that lands a Rust variant and leaves `npm --prefix web run check` red has not
    finished. `scripts/check_boundaries.py` and `npm --prefix web run check` are gates, not
    suggestions (CLAUDE.md's command list).
20. **Diff text is untrusted input.** It is repository-controlled and reaches a review surface.
    The sanitizer applies (web-client.md §7.3, gui.md §4.6), `dangerouslySetInnerHTML` stays
    banned, and no highlighter that emits markup may be added (diffs.md §6.1).
21. **`git` is required by the test suite and must fail loudly when absent** — never skip
    silently. This inverts the live-provider-test precedent deliberately: those skip because they
    cost money and need a key; this has neither excuse (diffs.md §8).

---

# Part I — the `vcs` crate (no protocol change, no version bump)

Tasks 1–5 add a crate nothing depends on yet. `cargo test --workspace` stays green throughout and
no client, wire type, or constant moves. This is deliberate: the riskiest and least reversible
part of the change (a `SCHEMA_VERSION` bump) does not begin until the subsystem underneath it is
proven.

## Task 1: `crates/vcs` scaffold, the boundary rows, and the honesty vocabulary

**Files:** `crates/vcs/Cargo.toml`, `crates/vcs/src/lib.rs`, `crates/vcs/src/status.rs`,
`Cargo.toml` (workspace members), `scripts/check_boundaries.py`.

Create the crate with **no dependencies at all** — the manifest's `[dependencies]` table is
absent, not empty-with-a-comment. `scripts/check_boundaries.py` gains `ALLOWED["vcs"] = set()`
and `EXTERNAL["vcs"] = set()`, each with a comment in the map's own style naming diffs.md §1.1
and §1.3 and stating what the empty external row costs (a runtime dependency on the `git` binary,
answered by `VcsStatus::GitUnavailable` rather than by a failure). `ALLOWED["server"]` does
**not** gain `"vcs"` yet — that is Task 7, so this task's `check_boundaries.py` run is green with
a crate nothing depends on, which the script already tolerates.

`status.rs` owns `VcsStatus`, `Stage`, and `ObjectId`-as-a-plain-`String`-newtype **local to this
crate** (the `events` newtype is Task 6's; `vcs` may not name it, Constraint 4). Every enum is
exhaustive-matchable and derives `Clone, PartialEq, Eq, Debug`. `Failed { detail }` and
`GitUnavailable { detail }` carry trimmed stderr, bounded by `MAX_STDERR_BYTES` (Task 5's
constant — until then, an inline `const` in this module with its `PROVENANCE:` comment, moved in
Task 5).

`lib.rs` declares the crate doc, the four public entry points as stubs returning
`VcsStatus::GitUnavailable`, and the lints.

**Tests first:** `VcsStatus` and `Stage` round-trip `Debug`; `detail` truncation is at a char
boundary, never mid-UTF-8; the crate has no `HashMap` (`grep`-shaped test, mirroring
gateway's).

**Done:** `python3 scripts/check_boundaries.py` passes; `cargo test --workspace` green;
`cargo tree -p hephaestus-vcs` shows exactly one node.

## Task 2: `git.rs` — the runner, the environment, the timeout

**Files:** `crates/vcs/src/git.rs`.

The one place `std::process::Command` appears in this crate. `Git::new(root: &Path)` and
`Git::run(args: &[&OsStr]) -> Outcome`, where `Outcome` is
`Completed { code, stdout: Vec<u8>, stderr: Vec<u8> } | TimedOut | Spawn(io::Error)` — a value,
never an `Err` at the crate boundary (Constraint 17).

Implements diffs.md §2.7's environment verbatim: `GIT_CONFIG_PARAMETERS` with
`core.quotepath=false diff.external= core.pager=cat`, `GIT_TERMINAL_PROMPT=0`,
`GIT_OPTIONAL_LOCKS=0`, `LC_ALL=C`, `TZ=UTC`, and the fixed author/committer identity with a
caller-supplied timestamp (the injected `Clock`'s, threaded from `server` — never
`SystemTime::now()`, CLAUDE.md's `Clock` seam extended). `GIT_CONFIG_NOSYSTEM` is **not** set and
the reason is a code comment citing §2.7, because its absence looks like an oversight.

The timeout is `try_wait` in a loop with a bounded sleep, killing the child and reaping it on
expiry — a leaked zombie is a defect. `stdout`/`stderr` are read on separate threads or with a
bounded read to avoid the classic pipe-buffer deadlock on a large `git diff`; state which
mechanism in a comment and test it against output larger than a pipe buffer.

**Tests first:** a successful run captures stdout; a failing run captures stderr and a non-zero
code without an `Err`; a nonexistent binary yields `Spawn` and never panics; a sleeping child is
killed at the timeout and produces `TimedOut` with no zombie (assert via `try_wait` after);
output larger than 64 KiB on both pipes is fully captured (the deadlock test); the environment is
exactly what §2.7 lists, asserted by running `git config --get-regexp` shaped probes or `env`
under a fixture.

**Done:** no `unwrap` on a child handle; every `Command` construction goes through one function;
`grep -c 'Command::new' crates/vcs/src` is 1.

## Task 3: `snapshot.rs` — isolated-index capture

**Files:** `crates/vcs/src/snapshot.rs`.

diffs.md §2.5's steps 1 and 2. `probe(root) -> Result-free` returning the repository root or
`NoRepository`; `capture(root, session, turn, side) -> VcsStatus`-carrying result performing
`GIT_INDEX_FILE=<tmp> git add -A --`, `git write-tree`, `git commit-tree` (no parent),
`git update-ref refs/hephaestus/turns/<session>/<turn>/<side>`.

The temp index path is built and removed by this module; a leaked file is harmless but the
removal is unconditional (a `Drop` guard, not a happy-path `remove_file`). The ref name escapes
the session id: `SessionId` is a caller-supplied string (`crates/events/src/ids.rs`), so a
session named `../../HEAD` must not become a ref path — validate to
`[A-Za-z0-9._-]` and percent-escape the rest, or reject to `Failed`. **This is the one place in
this plan where a caller string reaches an argv, and Constraint 9 is why it gets its own test.**

**Tests first:** capture in a fresh repo with one untracked file produces a commit whose tree
contains it; the user's real `.git/index` is **byte-identical before and after** (the isolation
proof — read it, capture, read it again); a repo with no commits at all (no `HEAD`) captures
fine, because `commit-tree` needs no parent; capture in a non-repo yields `NoRepository`; a
session id containing `/`, `..`, or a newline never produces a ref outside
`refs/hephaestus/turns/`; two captures of an unchanged worktree produce the **same** `ObjectId`
(the §2.7 determinism claim, which is what §4.1 rests on).

**Done:** `git for-each-ref refs/hephaestus` in the fixture lists exactly the refs the test made;
no test leaves a temp index behind.

## Task 4: `manifest.rs` and `render.rs` — the two derivations

**Files:** `crates/vcs/src/manifest.rs`, `crates/vcs/src/render.rs`.

`manifest.rs` runs diffs.md §2.5 step 3 and parses `-z` NUL-separated output into
`Vec<FileChange>` (`path`, `previous_path`, `status`, `added: Option<u32>`,
`removed: Option<u32>`). `-` in a `--numstat` column becomes `None`, never `0` — the honesty
rule at field granularity (§4.2). Bounded by `MAX_MANIFEST_FILES` with `truncated` +
`omitted_files` reported, never silently cut.

`render.rs` runs step 4 with `--no-ext-diff --no-textconv --no-color -M` (§5.7) and implements
§5.6's **file-boundary truncation**: whole per-file diffs in manifest order until the next would
exceed `MAX_DIFF_BYTES`, then stop. A single over-budget file is returned alone, truncated at a
hunk boundary, `truncated: true`; a single over-budget *hunk* yields the file header plus a
notice.

**Tests first, and one of them is the point of the task:** the truncated output of a
multi-megabyte synthetic change **passes `git apply --check`** — validity, not length. Plus:
`-z` parsing of paths containing a space, a double quote, a newline, and a non-ASCII byte; a
rename reports `previous_path` and `Renamed`; a binary file reports `None`/`None`; a mode-only
change appears; a `.gitignore`d file does **not** appear (§2.6's table, one test per row); an
external diff driver configured in the fixture's `.git/config` is **not** invoked (§5.7's
security ruling, proven by making the driver write a sentinel file and asserting it does not
exist).

**Done:** every row of diffs.md §2.6's table has a named test; the `git apply --check` assertion
is present and green.

## Task 5: `config.rs` — the constants and the provenance test

**Files:** `crates/vcs/src/config.rs`, and the call sites in Tasks 2–4 that held inline consts.

`SNAPSHOT_TIMEOUT`, `MAX_MANIFEST_FILES`, `MAX_DIFF_BYTES`, `MAX_STDERR_BYTES`, each with the
`PROVENANCE:` comment diffs.md §5.6's table gives, verbatim — including the two that read
`PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up`, with §10 Q5 named
as the measurement that replaces them. `MAX_DIFF_BYTES`'s comment names both
`server::transport::MAX_FRAME_BYTES` (20 MB) and `server::blob::MAX_BLOB_BYTES` (12 MiB) as the
ceilings it sits below, **by value, not by import** (Constraint 4 forbids the edge).

Port `crates/core/src/config.rs`'s `every_constant_has_a_provenance_comment` test wholesale,
including the `include_str!` mechanism.

**Done:** the provenance test is green and would fail on a constant added without a comment
(prove it by adding one in a scratch edit, watching it fail, reverting — record the observation
in the task's completion note, do not commit the failing state).

---

# Part II — the event (`SCHEMA_VERSION` 2 → 3, `PROTOCOL_VERSION` 10 → 11)

## Task 6: `events` — `ObjectId`, `FileChange`, `WorkspaceSnapshotted`, and the two bumps

**Files:** `crates/events/src/ids.rs`, `crates/events/src/journal.rs`,
`crates/events/src/lib.rs`, `crates/protocol/src/lib.rs`.

**This is the expensive task and the one that invalidates local sessions.** Land it in one
commit.

`ids.rs` gains `ObjectId` — a `#[serde(transparent)]` newtype over `String`, `#[ts(type = "string
& { readonly __brand: \"ObjectId\" }")]`, opaque exactly as `BlobHash` is, with a doc comment
saying `events` never hashes and never resolves one (diffs.md §4.2).

`journal.rs` gains `FileChange`, `ChangeStatus`, `VcsStatus` (the *wire* copy — a second
declaration, deliberately, because Constraint 4 forbids `vcs` depending on `events` and
Constraint 5 makes `server` the mapper; a `From` impl cannot exist and the two must be pinned by
a test in `server`, Task 7), and `JournalEvent::WorkspaceSnapshotted` exactly as diffs.md §4.2
writes it. `JournalEvent::VARIANTS` 29 → 30, `NAMES` gains `"workspace_snapshotted"` in
declaration order.

`SCHEMA_VERSION` 2 → 3 with its own comment line in events-crate.md §8.2's style.
`PROTOCOL_VERSION` 10 → 11, because `Event` rides the wire (Constraint 14).

**Tests first:** the census constants match the enum by count and by name; serde round-trips the
new body including every `VcsStatus` variant and a `FileChange` with `None` counts; `project()`
ignores `WorkspaceSnapshotted` (assert a `ModelContext` built over a log containing one is
identical to one built without it — the §4.3 claim, as a test); `SurfaceEvent::VARIANTS == 5` and
`surface_set_is_closed` unchanged; `EventLog::append` accepts the new body with no new
`AppendError` arm.

**Done:** `cargo test --workspace` green; the two version comments name diffs.md §7; a
pre-existing local `hephaestus.db` now refuses `session/resume` with `-32002` and that is the
expected, documented cost.

## Task 7: `server` — capture at the turn boundary, append once

**Files:** `crates/server/Cargo.toml`, `crates/server/src/dispatch.rs`,
`crates/server/src/vcs_map.rs` (new), `scripts/check_boundaries.py`,
`crates/server/tests/` (a new end-to-end file).

`check_boundaries.py`: `ALLOWED["server"]` gains `"vcs"` with a comment in the map's style naming
diffs.md §1.1 and stating that `server` is the *caller* and `vcs` the *owner*, mirroring the
`gateway` row's own "it DRIVES … it does not live inside" phrasing.

`vcs_map.rs` is the only place `hephaestus_vcs`'s types become `hephaestus_events`' types. It
holds the two-way census test Task 6 promised: every `vcs::VcsStatus` variant maps to exactly one
`events::VcsStatus` variant and vice versa, exhaustively, no `_` arm — so a variant added to
either side is a compile error, which is the substitute for the `From` impl the boundary map
forbids.

`dispatch.rs`: in `handle_submit_turn`, capture the baseline immediately before `Agent::new` and
the head immediately after `agent.run_turn` returns and the store shares are unwrapped back into
`self`; then append one `WorkspaceSnapshotted` via the existing `notify_subscribers` path — not
through `StoreSink`, which is dead by then (diffs.md §4.4). The append happens **before** the
`Response::TurnSubmitted` frame is emitted, for every `TurnEndReason` including `Aborted`,
`Error`, `Interrupted` and `MaxSteps`: an interrupted turn still changed the workspace.

The session's repository root comes from `SessionConfig.cwd`. The `Clock` supplies the fixed
commit timestamp (Task 2's parameter).

**Tests first:** a scripted turn that writes a file appends exactly one `WorkspaceSnapshotted`
with `Captured` and that path; the event's `Seq` is after `TurnEnded`'s and before the response;
an interrupted turn still gets one; a non-git `cwd` gets one with `NoRepository` and an empty
`files`; a second turn captures its own base, and that base is **re-captured**, not reused from
turn 1's head (§4.5's "stated because an implementation quietly optimises this into a bug" — the
test is a user edit between turns that must not be attributed to turn 2); the load-budget suite
still passes with the new body in the log.

**Done:** `crates/core/` has zero changed lines (`git diff --stat` in the completion note);
`python3 scripts/check_boundaries.py` green.

---

# Part III — the wire (`PROTOCOL_VERSION` 11 → 12)

## Task 8: `protocol` — `turn/diff`, `Capability::Diffs`, `ErrorData::NoSnapshot`

**Files:** `crates/protocol/src/request.rs`, `crates/protocol/src/response.rs`,
`crates/protocol/src/rpc.rs`, `crates/protocol/src/error.rs`, `crates/protocol/src/lib.rs`.

`Request::TurnDiff { session, turn, paths }` and `Response::TurnDiff { session, turn, base, head,
text, truncated, omitted_files, total_bytes }` exactly as diffs.md §5.2 writes them.
`Request::METHODS` 20 → 21 with `"turn/diff"` between `"turn/interrupt"` and `"turn/compact"`;
`Request::method()` and `Request::capability()` each gain one exhaustive arm.

`Capability::Diffs` (10 → 11 arms), added to `served` in **both** `Capabilities::v1_without_loop`
and `Capabilities::v1_with_controls`, with a comment in `Blobs`'s own style naming the test it
passes ("a build with the `vcs` crate linked, i.e. every build") and diffs.md §5.3.

`ErrorData::NoSnapshot { session, turn, reason: NoSnapshotReason }`, `VARIANTS` 14 → 15, coded
`codes::NOT_FOUND` — **no new numeric code** (diffs.md §5.5).

`PROTOCOL_VERSION` 11 → 12 (Constraint 14).

`Notification::METHODS` **stays at 3.** A task that adds a notification here has contradicted
diffs.md §5.1 and must raise it.

**Tests first:** the method census matches `Request::method()` by calling the accessor, never by
re-typing strings; `capability()` returns `Some(Capability::Diffs)` and `None` is still reachable
only from `initialize`; `not_yet_served_is_not_method_not_found` still holds and `Diffs` never
appears in `not_yet_served` in either split; `NoSnapshot` serializes under `kind:
"no_snapshot"`; `Notification::METHODS.len() == 3`.

**Done:** `every_seam_answers_not_yet_served`'s table-driven test compiles unchanged (it iterates
`not_yet_served`, which `Diffs` never joins).

## Task 9: `server` — `handle_turn_diff`

**Files:** `crates/server/src/dispatch.rs`, `crates/server/tests/` (extending Task 7's file).

Read the session's `WorkspaceSnapshotted` event for the named turn out of the log, take `base`
and `head` from a `Captured` status, and call `vcs::render`. Every other path answers
`ErrorData::NoSnapshot` with the reason that fits: `NoSuchTurn` (no such event),
`NotCaptured { status }` (the turn's status was an honesty state), `RefsMissing` (`git` reports
the objects are gone — diffs.md §4.1's named cost).

Reading the event: the log is already loadable per session; scan backwards for the newest
`WorkspaceSnapshotted` whose `turn` matches. Do **not** add a SQL index or a column for this
(Constraint 16) — one scan per user click is not a hot path, and the day it is, that is a
`server` optimisation with its own justification.

**Tests first:** a captured turn returns text containing the change; a turn with `NoRepository`
returns `NoSnapshot { NotCaptured }`; a turn id no event names returns `NoSnapshot { NoSuchTurn
}`; deleting `refs/hephaestus/` between capture and fetch returns `NoSnapshot { RefsMissing }`
and **not** an empty string; the `paths` parameter narrows the render; a bare `Server::new`
serves the method (the both-splits claim, §5.3).

**Done:** `Server::handle` still returns `Vec<ServerMessage>` and spawns no thread (Constraint 7).

## Task 10: `ts-rs` regeneration, the drift test, and the census

**Files:** `web/src/wire/generated/**` (regenerated), `web/src/wire/kinds.ts`,
`crates/protocol/tests/` (whatever the drift test needs).

Run the generator. The drift test is currently **red** — it has been since Task 6 — and this task
is where it goes green, which is the mechanism doing its only job across two vocabulary changes.
`kinds.ts`'s runtime census gains `workspace_snapshotted`, `turn/diff`, `diffs`, `no_snapshot`.

**Tests first:** the drift test passes; `kinds.ts`'s counts match the Rust census constants; the
generated `ObjectId` is a branded `string`, not a bare one (the landmine `TS::decl()` smoke test
`EXTERNAL["events"]`'s comment describes).

**Done:** `cargo test --workspace` green; `npm --prefix web run check` is red only on the total
records Task 11 fills in, and the completion note says which.

---

# Part IV — the client

## Task 11: `web/` — the wire buckets, the projection, the store action

**Files:** `web/src/runtime/methods.ts`, `web/src/projection/chat.ts`,
`web/src/runtime/store.ts`, plus whatever total records `tsc` names.

`methods.ts`: bucket `"turn/diff"` as **`SLOT_BOUND`** (diffs.md §6.3), with the comment saying
why it is not `CONTROL` — a diff fetch cannot deadlock the way an approval can, and the three
control methods are the only ones that may bypass the slot (web-client.md §4.3).

`chat.ts`: the `JournalEvent` total record gains a `workspace_snapshotted` key. It projects into
one `ChatItem` at the end of its turn carrying the status, the file list, and the aggregate
`+A −R`. The projection stays pure: no React, no IO, no `fetch` (Constraint 14 of
web-client-plan.md, enforced by `check_boundaries.py`'s web half).

`store.ts`: one action that issues `turn/diff` through the ordinary slot and stores the result
keyed by `(session, turn)`; a second fetch of the same turn is served from that store rather than
re-issued.

`ErrorData`'s total record gains `no_snapshot`; `Response`'s gains `turn_diff`.

**Tests first (layer 1, no DOM):** the projection maps every `VcsStatus` variant to a distinct
rendered state; a turn with `files: []` and `Captured` projects the "no file changes" state, not
an absent item; the store dedupes a repeated fetch; a `no_snapshot` response transitions the item
to its reason state and does not clear the manifest.

**Done:** `npm --prefix web run check` green; `python3 scripts/check_boundaries.py` green.

## Task 12: `web/` — the panel

**Files:** `web/src/ui/DiffPanel.tsx`, `web/src/ui/Transcript.tsx`.

diffs.md §6.1, items 1–4. The collapsed row, the expanded file list (no request), the "View diff"
control, the per-line render with classes for `+`/`-`/`@@`/header, the truncation notice, and one
sentence per §3.4 honesty state.

The sanitizer applies to the diff text before render (Constraint 20). No
`dangerouslySetInnerHTML`, no highlighter, no markdown. Wrapping is CSS `pre-wrap` +
`overflow-wrap: anywhere` — **never a JS wrapper**: web-client.md's own scar is that a
`wrap()` helper "silently collapsed tabs, dropped indentation and rewrote U+00A0 — rewriting the
very text a human approves," and a diff is the same kind of surface.

**Tests first (layer 1 where possible, DOM assertions in Task 13):** the line classifier over a
synthetic diff including a `\ No newline at end of file` marker, a `@@` header, and a line
starting with `--` inside a hunk body (which is content, not a header — the classic classifier
bug); the sanitizer fires on a diff carrying U+202E.

**Done:** `grep -rn 'dangerouslySetInnerHTML\|innerHTML' web/src` finds nothing new; the panel
renders every §3.4 state.

## Task 13: the `NOT_PORTED` rows, the partition proof, and the Playwright flow

**Files:** `web/src/notported/**`, `crates/gateway/examples/scripted_daemon.rs`,
`web/tests/e2e/diff.spec.ts`.

`notported/` gains one row per diffs.md §6.2 deferral, each with its reason string and, where it
has one, its expiry condition — the `/model` row's precedent, which "expired exactly as designed"
the moment its condition was met.

`scripted_daemon` gains a mode that `git init`s its working directory and configures a fixture
identity, so the e2e runs against a real repository. **This is an example, not shipped code**, and
it stays inside `gateway`'s existing `DEV_ALLOWED` row — no boundary edit.

`diff.spec.ts` proves the flow end to end: submit a turn whose scripted provider issues a real
`write` call → the tool card → the turn ends → **the "1 file changed" row appears with no request
having been made** (asserted on the wire via the method-log observer, which is what makes it a
statement about frames rather than about React) → click → real diff text containing the change is
on screen. Plus the non-git case: a daemon whose cwd is not a repo renders the `NoRepository`
sentence and shows no control.

**Tests first:** the two flows above; the `PORTED`/`NOT_PORTED` `Exclude` proof still compiles
(overlap and omission both `tsc` errors); `crates/tui/tests/web_parity.rs` unchanged.

**Done:** `npm --prefix web run e2e` green; the wire-side assertion is present and would fail if
the client fetched the manifest instead of reading the event.

## Task 14: documentation closure, the amendments, and the experiment record

**Files:** `docs/design/gui.md`, `docs/design/web-client.md`, `docs/design/diffs.md`,
`docs/design.md`, `CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`,
`docs/plans/diffs-plan.md`.

Apply every amendment below. Then write the experiment result block for gui.md §8 item 9 in the
GUI row, in the form the three existing blocks use, and it must answer §0.1's measurement
honestly — including any count that came out higher than predicted, named as a falsified
sub-prediction rather than smoothed over. The precedent is the 2026-08-29 block's own
`PROTOCOL_VERSION` accounting, which recorded that the table "undercounts by one even on its own
terms."

The measurements this task must actually run and record, not assert:

- `git diff --stat` proving `crates/core/`, `crates/tools/`, `crates/providers/`,
  `crates/sandbox/`, `crates/gateway/` (non-example) and `crates/tui/` changed by **zero lines**.
- `Notification::METHODS.len()` still 3; `SurfaceEvent::VARIANTS` still 5.
- `cargo tree -p hephaestus-vcs` showing one node.
- The final `PROTOCOL_VERSION` (predicted 12) and `DB_SCHEMA_VERSION` (predicted unchanged at 2).
- Which of diffs.md §10's thirteen open questions are closed, and which are not. Q5 in particular
  cannot be closed without a week of use, and saying so is the answer.

**Done:** every citation in every amended section resolves; no spec section depends on an unruled
decision; `docs/design/diffs.md` §0.1's prediction is answered item by item.

---

## After Task 14

- **gui.md §8 item 10 (Electron)** is the only unstarted item.
- **diffs.md §10 Q5's measurement** is owed and is not this plan's to deliver: it needs ordinary
  use, not a test.
- **Q1 (a crash-recoverable baseline)** and **Q2 (per-step capture)** are the two most likely
  first follow-ups, and both are cheap *if* Q2's trigger (`turn/revert`) is ever specced, because
  they land together.

---

## Amendments this plan requires

Each names a section and its replacement or addition. None is applied by an early task; **Task 14
applies them**, and any task that trips over one must cite it rather than working around it.

**Cross-checked against the sibling specs.** Amendment 5 is a defect that **predates this item by
two crates** and is raised here because this is the third crate to trip over it. Amendments 1–3
are this spec's own consequences and are claimed by no sibling.

### Amendment 1 — gui.md §7.1's `turn/diff` row: a method **and an event**, and no notification

**Cause.** §7.1's row reads "`turn/diff` (or a `turn/diff/updated` notification)". diffs.md §5.1
rules neither disjunct exactly: the method lands, the notification does not, and the live half is
carried by an ordinary `JournalEvent` over the existing `stream/event`.

**Replacement text for the row's `Landed?` cell:**

> **Yes — item 9, `PROTOCOL_VERSION` 10 → 12 across two commits.** The method landed as
> `turn/diff`. **The notification did not, and did not need to**: diffs.md §5.1 rules that the
> live half rides `stream/event` as `JournalEvent::WorkspaceSnapshotted`, which fans out through
> machinery that already exists and rehydrates through `log/events` for free.
> `Notification::METHODS` is still 3. What this row did **not** predict, and what is a recorded
> gap of the same kind as `Capability::Blobs` and `ErrorData::UnknownBlob`: the `JournalEvent`
> variant itself, `Capability::Diffs`, `ErrorData::NoSnapshot`, `ObjectId`, `FileChange` and
> `VcsStatus` — the supporting vocabulary the ruled method could not be built without.

### Amendment 2 — gui.md §7.3's honest note is now historical, and the subsystem has a home

**Cause.** §7.3 says "**this has no foundation in the repo yet** — there is no git integration
anywhere." True when written, false after Task 7.

**Text to append to §7.3, after the honest note (the note itself stays — deleting it would erase
the record of the ruling being right about the size of the thing):**

> *Landed 2026-08-30 as gui.md §8 item 9, behind its own spec, [diffs.md](diffs.md). The
> subsystem is a new crate, `hephaestus-vcs`, with `ALLOWED["vcs"] = set()` and
> `EXTERNAL["vcs"] = set()` — it drives the `git` binary and takes no Rust dependency, argued in
> diffs.md §1.3 against this workspace's own `sha2`/`base64`/`tungstenite` precedents. The
> snapshot mechanism is t3code's, not codex's: hidden refs under `refs/hephaestus/turns/`,
> captured through an isolated index at the turn boundary. codex's content tracker was
> **rejected** and the reason is worth carrying up here, because this record named codex as the
> precedent: codex's `TurnDiffTracker` is fed by `apply_patch` deltas and never rereads the
> filesystem, so an equivalent here would be blind to every change made by the `bash` tool —
> which, given design.md 3.3's six-tool catalog, is the ordinary case rather than the edge one.
> codex's* wire shape *was copied exactly, as this ruling always said.*

### Amendment 3 — web-client.md §11.1: the capability gate is one of two gates

**Conflict.** §11.1 item 1 reads: "**Capability-gated.** A `Diffs` capability advertised at
`initialize`. The affordance appears only when served — §7.4's rule, no exceptions, and it is
what lets the client ship before the subsystem does." Correct, and incomplete: it implies the
capability answers "can a diff be shown," which is false in a workspace with no git repository —
a per-session fact the handshake cannot know.

**Replacement text for §11.1 item 1:**

> 1. **Two gates, and they are not the same gate** (diffs.md §3.3). **(a)** `Capability::Diffs`
>    at `initialize` says this *build* has the subsystem — §7.4's rule, no exceptions, and it is
>    what let this client ship before the subsystem did. **(b)** `VcsStatus` on each turn's
>    `WorkspaceSnapshotted` event says what happened in this *workspace*. A client that has (a)
>    and sees (b) as `NoRepository`, `GitUnavailable`, `Timeout` or `Failed` renders that reason
>    as a sentence, not an empty panel — the `Enforcement::Unenforced` instinct, which reports
>    rather than fails so no caller can route around the honesty label.

**Consequential edits, all in web-client.md, all Task 14's:**
- **§11.1's closing line** — "*Nothing above was built*" becomes "*Built 2026-08-30; see
  diffs.md §6 for what shipped and §6.2 for what was deferred with reasons.*" Items 2 and 3 of
  §11.1 (snapshot-shaped, raw blob content) are **upheld unchanged** and diffs.md §5.1/§5.7
  implement them literally.
- **§10.4's declared slot-bound set** gains `turn/diff` — *and the enumerated list in that ruling
  must be restated rather than incremented, because it is already stale by two.* The ruling lists
  **nine** methods; the paragraph four lines below it records that batch G2 re-bucketed
  `blob/put` and `blob/get` from `NEVER` to `SLOT_BOUND` without editing the list, so the real
  set is **eleven** today and **twelve** after this item. The count against the REPL's thirteen
  is left alone — that comparison is about which *affordances* the REPL reaches, not about
  `Request::METHODS`, and the REPL gains no diff command here. The reason string gains: *and
  `turn/diff`, an ordinary read with none of the deadlock shape the three control methods have
  (§4.3) — §4.4's event ordering frees the slot before a user can click.* Raising the staleness
  is deliberate: the partition test is green either way (it checks buckets, not this prose), which
  is exactly why the prose drifted.
- **§3.1's export roots** — add `ObjectId`, `FileChange`, `ChangeStatus`, `VcsStatus`,
  `Capability::Diffs`, `Response::TurnDiff`, `ErrorData::NoSnapshot`, and
  `JournalEvent::WorkspaceSnapshotted`. §3.1's "every variant of `Request`, whatever the census
  currently holds" phrasing already absorbs the method with no edit — Amendment 3 of
  web-client-plan.md made that sentence un-stale-able, and this is the first change to test it.
- **§9's `NOT_PORTED` table** gains the diffs.md §6.2 rows (side-by-side, syntax highlighting,
  word-level diff, per-file lazy fetch, staging/revert, live mid-turn diff, binary visual diff).
  The existing `virtualisation` row's reason string gains the diff panel: `MAX_DIFF_BYTES` is
  what bounds the DOM there, so the cap and the deferral are one decision.
- **§11.2's "no HTML sink" ruling** is cited by the diff panel and needs no text change; the
  panel is added to the list of surfaces it governs.

### Amendment 4 — protocol-amendments-gui.md §6's accounting table gains a row it cannot host

**Cause.** §6/§6.1's tables account for amendments **A–D** only, and §6.2's ruling ("relative,
not absolute, and deliberately so") is what makes a fifth accounting composable without editing
them. This item's accounting therefore lives in **diffs.md §7**, not in §6.1's table.

**Text to append to protocol-amendments-gui.md §6, after the "relative, not absolute" paragraph:**

> *Two later accountings compose onto this one under the same rule and are not folded into the
> table above: gateway-crate.md §9.3's 2 → 3, which this section already names, and
> [diffs.md](diffs.md) §7's `SCHEMA_VERSION` 2 → 3 plus `PROTOCOL_VERSION` 10 → 12 (gui.md §8
> item 9). The latter is the first change since this document to bump `SCHEMA_VERSION`, the
> second consecutive **additive** bump — which is what keeps Q11's ungated `log/events` /
> `stream/subscribe` gap harmless for one more change, and no longer than that.*

### Amendment 5 — design.md 4.2's crate list is stale by two crates, and this makes three

**Conflict, and it predates this plan.** design.md 4.2 reads: "*Deliberate ~8-crate skeleton
mirroring the seams: `events`, `core`, `providers`, `tools`, `sandbox`, `protocol`, `server`,
`cli`.*" The workspace has had **ten** crates since gui.md §3.4 added `gateway`, and `tui` has
been absent from this list since tui-crate.md landed. Neither addition amended 4.2 — gui.md §6's
own amendment table lists three amended rulings and 4.2 is not among them. `vcs` would be the
third silent addition, which is the point at which it stops being an oversight and becomes a
pattern.

**Raised as a named amendment rather than fixed in passing**, because 4.2's *number* is doing
rhetorical work ("deliberate ~8-crate skeleton"), and whether the skeleton is still deliberate at
eleven is a judgement for the maintainer, not for this plan.

**Replacement text for design.md 4.2's Choice cell:**

> Deliberate crate skeleton mirroring the seams: `events`, `core`, `providers`, `tools`,
> `sandbox`, `protocol`, `server`, `cli` — plus `tui` (the ratatui client, tui-crate.md §2.1),
> `gateway` (the network edge, gui.md §3.4) and `vcs` (git integration, diffs.md §1.1), each
> added by a decision record that argued for it. **Eleven.** Dependency graph enforces boundaries
> (CI check like jcode's), and the count is a consequence of the seams rather than a target — but
> every addition is a row in `check_boundaries.py` someone had to write on purpose, which is the
> property this row actually asserts.

**Consequential edit:** `CLAUDE.md`'s crate-graph table gains a `vcs` row (`git snapshot capture
and unified-diff rendering; drives the git binary, depends on nothing` / `—`) and `server`'s
"May depend on" cell gains `vcs`. `AGENTS.md`'s short-form rules gain nothing — no new hard rule.

### Amendment 6 — gui.md §7.5's "v1's diff snapshot covers review" becomes true

**Cause.** §7.5 refuses an `fs/*` file API partly on the grounds that "*v1's diff snapshot covers
review*" — a forward reference to a thing that did not exist, in a section explaining why
something else was not built.

**Text to append to gui.md §7.5:**

> *(The diff-snapshot half of the `fs/*` argument is no longer a forward reference: it landed as
> item 9, [diffs.md](diffs.md). The refusal stands and is now cheaper to defend — a reviewer
> reads `turn/diff`, which returns text derived from two object ids, and never needs a path-taking
> read method on a listener a browser can reach.)*

### Amendment 7 — tools-crate.md §5.2's gitignore ruling gains a cross-reference

**Not a conflict; a collision of wording.** §5.2 rules "**No `.gitignore` awareness in v1**" for
`grep`/`glob`. diffs.md §2.6 records that the snapshot **does** honour ignore rules, because
`git add -A` does and avoiding it would mean `--force` and gigabytes. Two crates, two different
statements, one confusing pair of sentences for the next reader.

**Text to append to tools-crate.md §5.2:**

> *Unrelated to, and not contradicted by, [diffs.md](diffs.md) §2.6: the workspace snapshot
> honours ignore rules because `git add -A` does, and `vcs` could only avoid that with `--force`
> at a cost of gigabytes per turn. This ruling is about what the `grep`/`glob` **tools** consult
> when the model searches; that one is about what `git` stages when the harness snapshots. The
> shared consequence is worth naming once: a change the agent makes to an ignored path is
> invisible in a diff, and `grep` will still find it.*

---

## Open questions this plan does not answer

diffs.md §10 carries thirteen, numbered, and this plan closes none of them by construction. Three
are named here because a task might be tempted to answer one in passing, and must not:

- **Q3 (who prunes `refs/hephaestus/`)** — Task 3 creates refs and nothing deletes them. A task
  that adds expiry has answered a question the spec left open. Raise it.
- **Q5 (measured cost)** — Task 5's two `PROVENANCE: NONE` constants stay flagged. A task that
  replaces one with a number and a confident comment has invented provenance, which Constraint 10
  exists to prevent.
- **Q7 (non-UTF-8 paths)** — Task 4 converts lossily. A task that adds a distinct honesty state
  for it has extended a closed set without a ruling. Raise it.
