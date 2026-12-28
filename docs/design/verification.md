# Verified completion

**Question** — Did the commands I chose succeed on the patch I am reviewing?

A turn can stop normally after a failing test. A passing test can also describe an
earlier version of a file. The web and desktop clients place the check summary above the final
model response, or next to the diff if the turn ended without an answer. Failed
checks appear first. **Reuse checks** preserves the original execution order.
The same summary appears in Changes. A green verification mark means the turn completed and
every selected check passed on the observed final Git tree. It makes no claim about
requirements outside that list.

## User control

`turn/submit` accepts an optional `checks` array. Only a client can set it. Omitting the
field or submitting an empty list leaves ordinary turns unchanged. A list can contain
up to eight distinct, single-line commands of 1–1,024 bytes each. The limits bound
the extra prompt and event payload. The composer drops blank lines and trims outside
whitespace. The server rejects invalid lists before any event is appended.

The server includes the request in `UserPromptSubmit` and appends the instructions as
a synthetic prelude user message before the original human message. This keeps the
user's draft intact on echo and rewind. The model receives a request to run one
exact command per step after editing. A steer, a skill, a tool result or a child
cannot add checks. The selection expires after this turn. **Reuse checks** stages the
commands for user review, without sending a request. Commands are logged in clear
text, so keep secrets out of them.

## Evidence

1. The existing tool gate, approval system and sandbox govern every execution.
   The observer receives the original command, cwd and step, then the structured
   process result before the bash tool formats or truncates its output. A nonzero
   exit is still a successful tool invocation under the [tool contract](tools-crate.md).
2. The server observes the workspace immediately before and after an exact match in
   the session cwd. Both observations reuse the [diff algorithm](diffs.md) with a
   unique temporary Git index. The tool worker writes trees only. Dispatch retains
   ownership of baseline and head commits, refs and journal appends. There is no
   extra Git work for an unselected command or a turn without checks.
3. On completion the server compares tree IDs against the tree already produced by
   the turn's head capture. It logs the latest matching execution for each command,
   in selection order, in `WorkspaceSnapshotted.verification`. The client pairs it with
   the same turn's `TurnEnded`. Aborts, errors, interruptions and step limits keep their
   own labels even when every command exited zero.

| Observation | Result |
|---|---|
| A command was skipped, rewritten or denied, a retry never ran, or execution produced no status | Unavailable |
| A snapshot is missing, the root changed, the before and after trees differ, another turn overlapped the same worktree, or the check shared a tool batch | Unavailable, with the reason |
| The check ran on a stable tree and a later edit changed the final tree | Stale, with the original process result |
| The tree stayed the same and the process failed, timed out or received a signal | Failed |
| The tree stayed the same and the process exited zero | Passed |

The card is historical. A new turn removes the previous green mark. Coverage is the
same as the turn diff, including untracked, non-ignored files. These samples cannot
see edits that were reverted between observations, ignored build products, external
services or edits made after the turn. Overlap detection covers turns registered in
one daemon and conservatively treats even read-only peers as potential writers.
Large worktrees pay for two additional private-index scans per matching invocation.

## Command results and timing

Every spawned tool worker records its own start time and elapsed milliseconds.
A per-call observer records the shell's exit, signal, timeout or execution error.
The worker and verification observer share the same process status conversion.
The server writes `ToolCallFinished` immediately before `ToolResult` in one batch.
Only the latter reaches the model. Output formatting, preview truncation, eviction
and a command that prints a fake exit code cannot affect the recorded outcome.

For a shell command, a green check requires exit 0 and successful delivery.
A missing process status leaves the card neutral. Approval wait runs from
`ApprovalRequested` to `ApprovalDecided`. A denied call has no execution time.
Worker time includes any verification tree observations inside the tool call.
It excludes approval and waiting for other workers to report in slot order.
During execution the Changes panel can show a [live preview](diffs.md#desktop-amendment--live-workspace-preview).
The final assessment still waits for the corresponding snapshot, including
the interval after `TurnEnded`.

## Approving a selected check

A pending shell call carries a `check_mismatch` when a turn has checks and the
call differs from every selection. The server looks up that turn's checks on the
owning session. Bash runs in the session directory. A `cd` prefix, extra argument
or redirection changes the invocation. The observer also checks the real working
directory at execution. A call can still be useful when it earns no verification
credit.

The approval dialog shows the proposed arguments alongside the selected commands
and directory. **Deny and stage checks for next turn** rejects the pending call
and merges the original checks into that session's draft. It preserves existing
draft text, sends no new turn, and grants no approval. A stale dialog cannot
stage checks for a different request. The [draft lifecycle](stop-and-drafts.md#drafts)
keeps both fields together when the user switches sessions.

## Testing a regression against two revisions

Open **Would this test catch the bug?** on a completed turn with Git snapshots,
a passing selected check, a changed test file and at least one other changed
file. Choose the file and command, enter a test name and select **Run both checks**.
The client sends `turn/compare` with the session, turn, path, command and test
name. The server resolves the revisions from the journal and checks the selection
again. A closed, busy, child or plan-only session cannot start the comparison.

The server exports the base and head through private Git indexes. It copies the
selected file from the final snapshot onto the base, then runs the same command
in the corresponding session directory of each copy. This tests the candidate
test file against both implementations. It cannot isolate the effect of any one
implementation edit. Each snapshot must contain only ordinary files and fit
within 25,000 entries and 256 MiB. Ignored files and live edits are absent.
Cleanup runs when the comparison exits.

**Run both checks** confirms the specific check in both copies. Each invocation
passes through policy and hooks and requires an enforcing sandbox. Writes are
limited to the temporary working directory, network access is denied and the
process receives a restricted environment. Rust builds use separate target
directories. The sandbox permits reads outside the copy. Use trusted test code.
Dependencies must already be available.

| Runner | Evidence required |
|---|---|
| `python3 -B -m unittest -v`, also `python` or without `-B` | Exit 1 with a single named assertion failure in the selected `test*.py` file, followed by exit 0, the same test identity marked `ok` and a successful suite. |
| `cargo test`, also with `--locked` or `--offline` | Exit 101 with one named failed integration test and an assertion at the selected file under `tests/`, followed by exit 0 and the matching name marked `ok`. Include the module path when applicable. |

The result describes observed runner output. Unrecognized output, skipped tests,
setup failures, timeouts and a pass on both sides yield inconclusive evidence.
The server evaluates the complete output and returns up to 16,384 characters
per run plus exit information. The client keeps the latest comparison in memory
for that connection. It never modifies the journal, final-tree verdict or model
context. A runner that fabricates output or a flaky test can mislead the parser.

## Compatibility and evaluation

Verification introduced event schema 11 and protocol 30. The worker start time
and process status in `ToolCallFinished` move these to schema 12 and protocol 31.
Desktop activity adds protocol 32. Protocol 33 adds the optional approval
mismatch field and the `turn/compare` and `models/warm` controls. Both versions
retain event schema 12. Upgrade the daemon and client together.
The SQLite schema and model-visible event vocabulary stay the same. The bash
description and the selected-check instructions explain that only exit 0 passes.
The pre-1.0 version checks reject older sessions on resume and older clients at
initialization. This change performs no migration.

The regression tests exercise real processes, tree comparisons, refusals, overlapping
sessions, timeouts and the browser rerun flow. To evaluate usefulness, sample comparable
coding turns with and without checks. Count follow-up questions asking whether tests ran
and manually audit any green mark against the recorded command and final tree. Compare
turn duration as well, especially in large worktrees. This release adds no telemetry.
