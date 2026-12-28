# Stopping a turn and switching drafts

The desktop walkthrough on 26 December 2026 found that an Escape press 380 ms
after sending a checklist still let all twelve items arrive. The desktop also
carried unsent text into another session and discarded its chosen checks.
These decisions supersede the step-only interrupt and shared composer behavior
for the threaded desktop client.

## Stop

The unit of cancellation is one live turn. Dispatch signals its one-way
`TurnInterrupt` and sends the existing control message. Descendants get the
same treatment, deepest first. The queue still wakes approval waits and keeps
steers ordered. A parked question still needs an explicit wake-up.

The OpenAI-compatible and Anthropic transports keep the normal ureq connector,
proxy settings, TLS and original response deadline. They check the flag during
idle reads in at most 50 ms slices, including while waiting for headers.
No extra worker outlives the turn. A stop drops the connection. A provider can
still spend time in connection setup, a blocking write or its own cleanup.
A custom blocking provider must observe the signal to return before its next
event.

Core checks the signal between provider events and before committing the
assistant message. An interrupted read bypasses retries. The journal retains
partial deltas. The client freezes those deltas on replay and removes empty
placeholders. They never become a completed answer in the model context.
After an assistant message commits, every declared call still needs a result.
Calls already started settle with their actual outcomes. Calls stopped before
launch get the existing synthetic aborted result. Stop cannot undo an edit.

The interrupt reply acknowledges receipt. The client shows **Stopping…** until
the terminal event. An orderly stop records `TurnEnded(Aborted)` and appears
as **Stopped** in the transcript and Trace. A real terminal provider error
keeps its warning and failed status. A completed response that wins the race
gets one explanation. A process crash retains the separate interrupted reason.

### The next request

Qwen treated adjacent user messages after three stopped turns as unfinished
assignments. It answered all three again when asked for one number. On the next
submission after an aborted turn, the server now appends a synthetic prelude
before the new human input. It tells the model that previous requests are
history and allows an explicit request to resume. Trace shows the exact text
under **Previous turn stopped**. This preserves the old events and the frozen
system prompt. The instruction guides the model and does not grant permission
to run a tool.

## Drafts

The app holds a message store and a checks store together for each session
ID in the current window. A fresh session starts empty. A deliberate fork
can seed its own message. An approval may temporarily replace the composer
without destroying either field. During catch-up the client keeps staged
checks visible and prevents them from being sent as an unchecked steer.

**Reuse checks** merges commands into the current session. If the text is
empty, the suggested check-only instruction is a placeholder. Send supplies
it only when commands are still selected. Removing the commands leaves the
composer empty. Accepted submissions clear their own pair. Unsent text and
commands stay in memory and expire when the window reloads or closes.

## Regression checks

- Hold a loopback peer silent before headers and between SSE frames. Verify
  that Stop closes the peer connection and that a normal slow stream succeeds.
- Stop before a tool proposal, during approval and with a blocked child.
  Check the event sequence, pairing of calls, and absence of retries.
- Press Escape before text and stop two more answers after prose appears.
  Confirm a frozen partial answer on replay and an exact answer to a new task.
- Switch between two drafts with different checks, visit a pending approval
  and return. Remove reused checks and verify that Send is disabled.
