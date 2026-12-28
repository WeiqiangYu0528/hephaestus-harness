# Reviewing a turn on the desktop

## Experiment

A reviewer should be able to locate a failing assertion, identify which files
changed and see the model input for the corresponding step without scanning a
complete transcript. Each action should have one outcome even across a reconnect.
Measure this with two-file diffs, a denied command replay, and a request fixture
before and after a context replacement. Verify that looking at evidence sends
no model request and cannot change the recorded verdict.

A local browser check should let a person verify a visible change using a
fresh profile and an accessibility target. Use an explicit local origin,
compare the sidebar with the viewport in both appearances and after resize,
and repeat with deliberate spacing to demonstrate a failure. A screenshot
alone cannot establish a pass. Keep tests local and separate from tool grants,
session credentials and the model's capabilities.

Protocol 34 adds two read requests for the desktop. The event schema, model
tools and approval policy are unchanged. Rebuild both ends of the connection
together.

## Reviewing work in progress

**Review edits** on a pending approval and each live file in Bench request
`turn/preview` for that session and turn. The server checks that the turn
is still active. It renders a Git comparison of the captured starting tree
against the worktree when the user opens the view. This includes concurrent
edits by other writers. The view is a point-in-time preview. Close it and
reopen to refresh. Its response never populates the saved `turn/diff` cache.

The read-only dialog selects the requested file, scrolls to the first changed
line and keeps the command visible. With no available Git comparison, it
labels a bounded excerpt of the last successful write or edit for each file.
Those excerpts do not prove the final state of the filesystem. The dialog
does not accept permission shortcuts. Escape closes the review.

A command matches a check only if the server sees that session’s exact
selected command as the sole argument of `bash`. The label grants no access
and predicts no result. Approval still requires the usual decision.

Bench opens for the current session. It puts actual changes first and keeps
empty panels inside one disclosure. Context links tool results and their
replacement excerpts to paths using the step and call ID. Visible turns
start at 1. Event IDs retain the original sequence numbers.

## Finding sessions

The sidebar immediately filters titles and project names. After typing
settles it requests `session/search` in batches of up to 100 session IDs from
the current roster. A literal query can contain up to 128 characters. The
server uses the event-kind index to look through human prompts and saved
workspace manifests, including earlier names of renamed files. The sidebar
shows a short matching excerpt. An exact filename wins over a prompt that
mentioned it. Assistant responses and tool output are outside this search.

The runtime associates replies with the original request. Clearing the field,
changing the search or switching away from a live review supersedes that read.
A failed search leaves the local matches available and displays a warning.
Client and server both prefer a whole word within the 50-character title limit.

## Check suggestions and elapsed time

At connection time the server looks for a single recognized test command in
the workspace’s `README.md`. It skips symlinks and files over 64 KiB. Clicking
the suggestion adds editable text to the checks for that session. When the
user expands the regression comparison, one newly added Python unittest
method or Rust integration test in the selected file may supply the editable
test name. Ambiguous or incomplete patches leave the field blank. Only
**Run both checks** starts a comparison.

The header clock spans `turn_started` to `turn_ended` across model calls,
retries and tools. It includes the displayed human wait time. Overlapping
approval intervals count once. The `ask_user` tool interval approximates time
spent answering a question. Trace retains the per-request timings. Completed
tool cards and patches mark suspicious control characters while reserving
the general non-ASCII approval warning for pending decisions.

## Changes

Open **View diff** on a captured turn. The recorded checks stay visible above
the patch. Use the file picker, Previous and Next (`[` and `]`), or the first
test (`t`) and first implementation file (`i`). Those two shortcuts use naming
conventions. The file picker lists every file present in the patch.

**Failing line** (`f`) looks up the source location in the recorded check
output. **Original failure** uses the earlier run of a reproduced regression.
[The index](../../web/src/ui/reviewLines.ts) counts both sides of each Git
hunk and recognizes Python traceback frames, Cargo panic locations and
file-line-column diagnostics. It only links a location that appears in the
displayed new file. Truncated patches and checks without a matching location
can leave the jump unavailable.

Click a line number to write, edit or delete a note. The
[review dialog](../../web/src/ui/DiffPanel.tsx) keys notes by project root,
base and head Git IDs, turn, file, side and line. They live in session
storage in this window. Closing and reopening the diff preserves them.
Closing the window can discard them. Notes never enter the project, the
agent's input, the event log or a verification decision.

## Action history

[The transcript](../../web/src/projection/chat.ts) keeps a card for the
tool call in its session. It pairs the result by turn, step, slot and call ID.
When only a call ID is available, the approval journal updates the corresponding
card. A client acknowledgement retires the pending response. Replaying the
journal restores the recorded decision. Approval notifications are scoped to
the session as well as the approval ID.

**Declined** requires a recorded refusal. A policy or hook can produce
**Blocked** without anyone seeing a prompt. Expand **Reason** on a skipped
call. Interruptions, timeouts and unavailable actions have their own labels.
For executed shell commands the card uses the process result, including
nonzero exits. Trace and log export retain the underlying events.

## Model input

Open **Trace → Context** while idle. Choose a request by turn, step and
event. The [client](../../web/src/runtime/reducer.ts) pages through
`log/events` up to that request's start, validates continuity and session,
and rejects incomplete pages. It drops a late response after dismissal.
Normal transcript replay retains request markers without building a second
copy of the entire input for each model step.

[Reconstruction](../../web/src/projection/requestContext.ts) applies
replacements, pruning and compaction in log order, then orders surviving
messages by turn, step, lane and slot. It connects a skill expansion to its
recorded source and digest. Tool excerpts replace the original bodies when
the log says they did. The view omits thinking text and shows references for
images. It cannot establish the provider's final serialization, cache state
or receipt of a request.

The [inspector](../../web/src/ui/RequestInspector.tsx) shows the recorded
system prompt. Instruction and memory headings are plain text, so the full
prompt is the reference if a heading is ambiguous. The short SHA-256 on
project memory identifies the displayed prompt excerpt. Edits on disk do
not rewrite a session's opening prompt. An explicit later correction can
still appear in a message or tool result.

## Local page checks

Use the desktop menu **View → Check Local Page…** with a trusted local
development server. Enter its HTTP URL, an accessibility role and, if
needed, the exact accessible name. An optional named button is clicked once
per appearance. A missing or ambiguous match cannot pass.

[The runner](../../electron/src/localCheck.js) starts a temporary Chromium
profile for each appearance, loads the page at 1280 × 800 and resizes it to
1024 × 700 while preserving page state. It looks up the target in Chromium's
accessibility tree. The visibility check requires a non-empty element that
intersects the viewport and passes the browser's CSS visibility check. The
edge check also requires zero top and left offsets and a bottom edge at the
viewport height. Each row exposes the measurement and a screenshot for
inspection. Screenshots stay in the results window unless saved.

The [input and request rules](../../electron/src/checkSpec.js) accept
localhost, 127.0.0.1 or [::1] on a separate port from the app. The initial
URL cannot contain credentials, a query or a fragment. The runner filters
network requests to same-origin GET and HEAD, denies permissions, redirects,
downloads and popups, and exposes no desktop bridge to the page. Use only
trusted projects. The local page runs its own JavaScript and a click can
change page state. This is a manual check with a separate result. It
grants no tool permission and cannot certify an agent turn.
