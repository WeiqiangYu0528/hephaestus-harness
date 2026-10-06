# Fork and rewind — a new session from any message, with the files put back if you ask

Status: **LANDED 2026-10-06** on branch `gui-design`. The git half is `9b5d2db` (`vcs::restore`), the server
half `a866752` (`PROTOCOL_VERSION` 28), the web client `66ce736`. Fixes: `d24dfee` (`core.worktree` is
refused) and "FX-c, 2026-10-06" (a rewind works only inside the daemon's project, §7). Parent decisions:
[diffs.md](diffs.md) §0, §2.2–§2.5 (the snapshots a rewind restores from), [server-crate.md](server-crate.md) §2.3.

---

## 1. What it is

Fork and rewind are one mechanism with one optional step.

- **Fork** starts a new session that holds the source session's conversation up to a chosen message. It has
  the source's folder and model. It touches no file and runs no `git`. The source is never changed.
- **Rewind** is a fork that first puts the project's files back to how they were when that message was
  sent. It saves the current state before it writes anything, so a rewind can be undone.

A rewind changes every file the snapshots cover (§5), whoever changed it: the agent, a `bash` side effect or
the person. It never changes files `.gitignore` ignores, the repository's real index, `HEAD`, the branch,
refs outside `refs/hephaestus/`, any session's log, or the inside of a nested repository. It needs a git
repository; in any other project the person gets fork only.

## 2. The rulings, and what the peers do

**The user's rulings, 2026-10-06 (binding):** where the rewind continues, then what it restores.

> "New session: files are restored, then you continue in a new session holding the conversation up to
> that message. The old session stays in the sidebar, complete."
>
> "Everything since then: every file changed after that message, whoever changed it: the agent's edits,
> bash side effects and your own edits … The current state is snapshotted first, so a rewind has an Undo.
> Files ignored by .gitignore are left alone. Needs a git repo; other projects get fork only."

The peers split. Claude Code's `/rewind` (`reports/claude-code.md`) and OpenCode's `revert`
(`opencode/packages/opencode/src/session/revert.ts`) work on the session you are in. Codex's backtrack forks
before the chosen prompt and puts it back in the composer (`codex/codex-rs/tui/src/app_backtrack.rs`); it
restores no file. Hephaestus takes Codex's shape and adds the file restore. The snapshots are t3code's
mechanism (diffs.md §2.1–§2.3). `design.md` 4.4 (branching only through the replay runner) is amended.

## 3. Forking a log

`SessionStore::fork_session(source, at)` (`crates/server/src/store.rs`) builds the new session. It reads the
source's events from disk, so the source need not be loaded and may be closed.

1. The new log starts with its own `SessionStarted` at `Seq(0)`: the source's `cwd` and model, `parent:
   None`, `forked_from: { session: source, at }`.
2. Every source event with `0 < seq <= at` is appended in order with its original timestamp, through the
   ordinary validated `EventLog::append`. A prefix that is not a legal log is refused here, not found later.
3. After each append the store checks that the event landed on the `Seq` it had in the source.

**Why every event keeps its `Seq`.** Events point at each other by `Seq`, an event's number in its log: an
`AssistantMessage` lists the
`StreamDelta` events it was built from (`source_deltas`), and `fork_session`'s doc adds that a `Shadow` and
every other pointer into the log must keep meaning what it meant.

**One transaction** writes the `sessions` row and every event row, so after any failure nothing of the fork
exists. The fork is then **loaded like any stored session** (`SessionStore::load`), so every fold (the todo
list, the permission mode) comes from the code that already computes it, and `load` checks the row's cached
`next_seq`, `last_turn` and `last_step` against the log. If that load fails, the fork's rows are deleted.
A copy holding `SessionEnded` or `SessionHidden`, or a source from another event schema, is refused.

**The `Preamble`, the session's fixed system prompt, is copied byte for byte.** It is the one per session
(CLAUDE.md, "Cache-prefix stability"), and an identical prefix is what lets a provider's prompt cache hit
on the fork's first request.
So a fork keeps the source's project instructions and memory as they were when the source began.

## 4. Where a fork may cut

A fork ends at a turn boundary, never inside a turn. `fork_point(events, before_turn)`
(`crates/server/src/fork.rs`) turns "before turn T" into the `Seq` of the last event the fork keeps.

| `before_turn` | The fork keeps |
|---|---|
| `Some(T)` | everything through the previous turn's last event, and everything logged between the two turns: the previous turn's `WorkspaceSnapshotted`, a `session/setMode` made while idle, a `SessionStart` hook, a client's own `log/append` |
| `None` | the whole log, less a trailing run of `SessionEnded` and `SessionHidden` |

For `Some(T)` it drops what the *submission* of T appended ahead of `TurnStarted { T }`: the
`PermissionModeChanged` that applied a mode change asked for during the previous turn, one `SkillExpanded`
per skill the prompt named, and the `UserPromptSubmit` hook's two events. The cut walks back from
`TurnStarted` over exactly those kinds (`permission_mode_outstanding` tells a mode change the submission
applied from an idle `session/setMode`, which is kept).

**An unsettled background child refuses the cut.** If the kept part holds a `ChildSpawned` with no
`ChildSettled`, the answer is `-32602`. The child belongs to the source and may still run, and resuming
the fork would run crash recovery over it (`SessionStore::resume`), closing someone else's live turn.

**Turn ids.** A turn is named by its `TurnId`, a number per session, found by its `TurnStarted`. A turn the
session never started is `-32602`. The fork goes on from the source's numbering at the cut, so its next turn
gets the id the source's next turn had. Snapshot refs are keyed by session as well, so they do not collide.
Oversized tool outputs did, and FX-c gave each session its own folder (state-dir.md §7.3).

## 5. Restoring files

`hephaestus_vcs::restore(root, target, session, label, ts)` (`crates/vcs/src/restore.rs`) is the one entry
point in the crate that writes the user's files. It runs through the hardened `git` runner `capture` uses
(diffs.md §2.7), in this order:

1. Resolve and pin the repository, as `capture` does. A repository the crate refuses answers `NoRepository`.
2. Check that `target` is a commit in this repository (`git cat-file -t`). Nothing exists yet.
3. **Take the safety snapshot** of the current worktree with `capture`'s own steps (`commit_worktree`: a
   private index (not the real one), `add -A`, `write-tree`, `commit-tree` with no parent). Anchor it at
   `refs/hephaestus/restores/<session>/<label>`. The ref is create-only, so a retry after a half-finished
   restore cannot overwrite the only copy of the files it started from. That commit is `before`.
4. **Rewrite the worktree:** `GIT_INDEX_FILE=<private index> git read-tree --reset -u
   --no-recurse-submodules <target>`. The private index is the one step 3 just built, so it holds exactly
   the current worktree, and `read-tree -u` updates the worktree by the difference: changed files are
   rewritten, files `target` lacks are deleted (and the directories that leaves empty), files it has and the
   worktree lacks are created. A guard removes the private index on every path out.

**Never touched:** the real index, `HEAD`, the branch and every other ref. The only index `git` sees is the
private one, and `read-tree` writes no refs. (`checkout` and `reset --hard` would move `HEAD` or the real
index and run `post-checkout`.) Ignored files are in neither tree, so they stay as they are.
`--no-recurse-submodules` is there because, with `submodule.recurse=true`, `read-tree` moved a nested
repository's `.git` and deleted its worktree; with the flag it stays one gitlink, as the snapshots see it.

**The failure contract.** `RestoreResult::Failed { detail, before }` has `before: Some(..)` exactly when the
safety snapshot was taken and anchored before the failure. `Timeout`, `NoRepository`, `GitUnavailable`,
`UnknownTarget` and a `Failed` with no `before` mean the worktree was never touched. Any failure after the
safety snapshot, a timeout at the write step included, is `Failed { before: Some(..) }`: the tree may be
part-restored, and `before` is where the files are. Each `git` call has the 5-second `SNAPSHOT_TIMEOUT`.

## 6. The wire — `PROTOCOL_VERSION` 28

| Name (`crates/protocol`) | Shape |
|---|---|
| `session/fork`, `Request::ForkSession` | `{session, before_turn?, restore_files?}`. No `before_turn` means the whole log. No `restore_files` means false, and true needs `before_turn`. `Capability::Sessions`. |
| `workspace/undoRestore`, `Request::UndoRestore` | `{session, label}`, the two strings of a `RestoreSummary`. `Capability::Diffs`. |
| `Response::SessionForked` | `{summary, restored}`. `summary.forked_from` names the source and the last `Seq` copied. `restored` is a `RestoreSummary` exactly when `restore_files` was true, else an explicit `null`. |
| `Response::WorkspaceRestored` | `{restored}`. Its `label` names the safety snapshot this call took, so the undo can be undone. |
| `RestoreSummary` | `{session, label, files, truncated, omitted_files}`. `session` is the source, whose namespace holds the ref. `label` is the injected clock's milliseconds in decimal. `files` is `manifest(before, target)`, at most 1000. If the list cannot be computed it is empty, `truncated` is true and `omitted_files` is 0: the restore still happened. |

| Error | When |
|---|---|
| `-32001` `Session` | the source is unknown, or deleted (`Hidden`) |
| `-32010` `TurnInFlight { session }` | a fork: the source has a live turn. A rewind or an undo: any session of the daemon has one, and `session` names it |
| `-32602` | `restore_files` without `before_turn`; a turn the session never had; a cut inside a background task's life; a rewind or an undo outside the daemon's project (§7); an undo naming no saved restore point |
| `-32008` `NoSnapshot { reason }` | `no_such_turn`: no `WorkspaceSnapshotted` for the turn. `not_captured { status }`: it was not `Captured`. `refs_missing`: the commit is gone from the repository. Exactly as `turn/diff` answers |
| `-32005` `Storage` | no repository, no `git`, `git` timed out, or the restore failed (no fork is created). A part-way failure names `refs/hephaestus/restores/<session>/<label>` |
| the store's own | the store fails after a restore: the message says the files were restored and how to undo that |

## 7. The three rules the server enforces

1. **A client never names a git object.** It sends back the `session` and `label` it was given, and
   `find_restore_snapshot` reads `refs/hephaestus/restores/<s>/<l>` after validating both as ref-name
   segments, nothing outside that prefix. A rewind's own target comes from the turn's `WorkspaceSnapshotted`
   in the log. Reason: `restore` writes the tree of any commit it is given, so no client id is trusted.
2. **A restore is refused while any session has a live turn** (`any_turn_in_flight`). Reason: every session
   of the daemon shares one working tree, so a restore would pull files out from under that turn.
3. **A rewind works only for a session inside the daemon's own project** (FX-c, 2026-10-06;
   `rewind_scope_refusal`). Reason: a session's `cwd` is whatever its creator sent to `session/create`, and a
   restore rewrites and deletes files. The `cwd` must be the daemon's workspace or inside it, compared as
   canonical paths, so a `..`, a symlink that leads out and a path that cannot be resolved are all refused.
   The check runs before any `git` does, for a rewind and for an undo. A plain fork is not limited.

## 8. No event was added

`events::SCHEMA_VERSION` stays 10 and `DB_SCHEMA_VERSION` stays 2. A new event would bump
`SCHEMA_VERSION`, and a bump makes every existing session refuse `session/resume`: pre-1.0 there are no
migrations. A fork copies existing events, and a restore is not journalled.

**The consequence:** a restore is recorded only by its git ref. A page that reloads cannot learn the label,
so the web client offers Undo until the page reloads (§9). The refs stay in the repository.

## 9. The web client

- **Where.** A human message that opened a turn has a round ⋯ button beside its pill, shown on hover or
  keyboard focus, with "Fork from here" and "Rewind to here…" (the chat projection stamps such a message with
  its `turn`; an echo or a steer gets no button). The header's ⋯ menu has "Fork session" (whole conversation).
- **When disabled** (`ui/rewindModel.ts`). While this session has a running turn, both items are disabled:
  "Wait for the turn to finish". With the turn idle, fork is enabled, and rewind needs a captured snapshot
  the client already holds for that turn, else it is disabled: "No snapshot for this turn. The project is
  not a git repository, or the turn did not finish."
- **The dialog** (`ui/RewindDialog.tsx`). "Rewind to this message?", then: "Every file changed since this
  message goes back to how it was then: the agent's edits, command side effects and your own edits. Files
  ignored by .gitignore are left alone. The current state is saved first, so you can undo. You continue in a
  new session; this one stays in the sidebar." If the snapshot's root is not the session's folder it adds
  "This covers the whole repository at <root>, not only this folder." Cancel has focus. While the request
  runs, Escape and the scrim do nothing, and a refusal stays in the dialog.
- **The banner** (`ui/RestoreBanner.tsx`), above a rewound fork's composer: "N files restored to how they
  were before this message." with **Undo**, a "Show files" list (the first 20, then "+M more") and a dismiss
  button. Undo sends `workspace/undoRestore`. The banner then reads "Undone: N files put back." with
  **Redo**, the same call with the label of the answer, and it keeps toggling. It lives in tab memory
  (`runtime/forks.ts`). Dismissing stops this tab showing it and undoes nothing.
- **The fork.** It joins the roster and is switched to as after `session/create`; the fork is made first and
  the source unsubscribed after, so a refused fork leaves the live transcript alone. A fork before a message
  seeds the composer with that message's text. Its sidebar card shows a branch icon, "Forked from <title>",
  and its transcript a divider after the last copied event: "Forked from <title> · everything above was
  copied".
- Both methods are `SLOT_BOUND`: they share the one request slot and are refused, never queued, while it is
  busy. The TUI has no command for either, only one forced `Response` arm.

## 10. Version cost

`PROTOCOL_VERSION` 27 → 28. `Request::METHODS` +2 (27 → 29), `Response::VARIANTS` +2 (26 → 28);
`Notification::METHODS`, `Capability` arms, `ErrorData::VARIANTS`, `events::SCHEMA_VERSION`,
`DB_SCHEMA_VERSION` and `catalog()` +0. No new crate, no new dependency in either language, no
`check_boundaries.py` change. `crates/tui` +5 lines (the arm). One dispatch-thread IO entry (CLAUDE.md,
entry 6). `web/tests/e2e/fork-rewind.spec.ts` was written without being run; its header records the first
run, 2026-10-06: flows 1 to 4 passed, and flow 5 moved to a fixture that can hold a turn open.

## 11. Known gaps

- **The restore covers the whole repository**, not only the session's folder: snapshots are repository-wide
  (diffs.md §2.6), so a rewind from `crates/vcs/` also rewinds a sibling crate. The dialog says so.
- **It is not atomic.** `read-tree` writes file by file, and a read-only file or a full disk leaves a
  part-restored tree; Undo from `before` puts it back. A file edited between the safety snapshot and the
  write is overwritten, and no copy of that edit exists.
- **A path ignored now but tracked in the snapshot is overwritten without a copy.** A snapshot never holds
  an ignored file, so `before` does not hold the old bytes.
- **A session inside a submodule checkout gets no snapshots**, so no rewind: a submodule's git directory
  sets `core.worktree`, which `d24dfee` refuses. A linked `git worktree add` checkout is unaffected.
- **Undo is offered only until the page reloads** (§8). **Nothing deletes a restore ref:** each rewind and
  each undo leaves one commit and one ref.
- **A fork copies the whole log on the dispatch thread, with no bound.** That thread owns the store and
  serves every request. The copy reads the source twice and checks every event twice. No test times it;
  the nearest evidence is `load_budget.rs` (50,000 events loaded cold in under 2 s, debug build).
- **A fork cut before the first turn has no frozen skills catalog** to show on its first turn: `load`'s own
  limit (`LoadedSession::skills_catalog`). **The fork does not fire the `SessionStart` hook**; one fires
  when the fork is resumed.
