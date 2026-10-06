# `ask_user` — the model asks the human a question, mid-turn

Status: **LANDED 2026-10-06** on branch `gui-design`. The Rust half is `ca64288` (`PROTOCOL_VERSION`
26). The web card is `d8372dd`. The TUI modal is `a66df55` (§7.1). Fixes landed the same day:
`14803ca` and `2d87788` (the tool's text rules, §2) and `bb977e2` (who may answer, §5). Parent
decisions: [subagents.md](subagents.md) §5.3, [permission-modes.md](permission-modes.md) §3.2,
[hooks.md](hooks.md) §5.4.

---

## 1. What it is

`ask_user` is a tool. The model calls it to put one to four multiple-choice questions to the human.
The turn stops until the human answers, and the answers come back as the tool's result.

The idea comes from three harnesses. Claude Code's `AskUserQuestion` supplied the limits. Codex's
`request_user_input` and OpenCode's `question` tool both park the turn on the human's answer and
return it as the tool result. This tool differs in two ways. Each way a question can end without an
answer has its own result text (Codex has one text for all of them), because the model's next move
differs for each. And a question times out after 30 minutes, which neither peer does.

## 2. The tool

Source: `crates/tools/src/tools/ask_user.rs`. It is the last entry of `catalog()`. The one
argument, `questions`, is a list of 1 to 4 entries. Each entry has `question` (required, not
empty), `header` (optional, at most 12 characters), `options` (2 to 4 entries, the recommended one
first) and `multiple` (optional, default false: may the human pick more than one option; `null`
counts as not set). Each option has a `label` (required, not empty, unique within its question, and
named exactly by an answer) and an optional `description`. An unknown argument at any level fails,
and so does any rule above or in the next paragraph. Each failure is `invalid_args`, and a rule
about one question or option names it by its 1-based position. These are the only ways the tool
fails. The human can always type an answer instead of picking an option.

**Every text is trimmed, capped and screened** (`14803ca`, `2d87788`), because what the model writes
reaches a human's screen. Trimming comes first. Every later check, and the `UserOperations` seam, sees
the trimmed text, so `"Yes"` and `"Yes "` are one label, and a `header` or `description` that is empty
once trimmed is absent. The caps count characters: `question` 500, `label` 60, `description` 200 and
`header` 12. The 12 is Claude Code's. The other three are sized to the web card (five lines, one line,
two lines), and no peer sets one. A text may not hold a control character (a line feed is allowed in
`question` and `description`, not in `header` or `label`), a text-direction control (U+061C, U+200E,
U+200F, U+202A to U+202E, U+2066 to U+2069) or an invisible zero-width character (U+200B, U+2060,
U+FEFF). The two joiners, U+200C and U+200D, pass: they join letters in Persian and Indic scripts, and
U+200D builds emoji such as a woman and a laptop. A refusal names the question (and option) by
position, the field and the fault, and names a character by its code point without repeating it.
`input_schema` states each cap as `maxLength`.

Every other ending is a normal result with its own text:

| Outcome | What the model reads |
|---|---|
| Answered | One pair of lines per question, a blank line between pairs: `Q1: <question>`, then `A1: <answer>`. An answer is the picked labels joined by `, `, or the typed text, or `<labels> — <text>` (an em dash) when both are given. |
| Dismissed | `The user dismissed the question without answering. Do not ask it again. Continue with your best judgement and say what you assumed, or stop and explain what you need.` |
| Nobody to ask | `Nobody is available to answer: no client is attached to this session. Continue with your best judgement and say what you assumed.` |
| Timed out | `No answer arrived in time. Continue with your best judgement and say what you assumed.` |
| Cancelled | `The question was cancelled.` |

The tool's own words are plain ASCII, except that em dash.

## 3. The seam

A *seam* is a trait that the tool calls and `server` implements, so `tools` never names the
server. `UserOperations` (`crates/tools/src/user.rs`) has one method, `ask(&self, &[Question]) ->
AskOutcome`. It has the shape of `WebOperations` and is total: every ending is an `AskOutcome`
(`Answered`, `Declined`, `NobodyToAsk`, `TimedOut`, `Cancelled`), never an `Err`. The tool reaches
it through `ToolContext::user`. `NoUser` is the default: it does no IO and answers `NobodyToAsk`.
`Agent::set_user` wires a real seam, and an `Agent` that never calls it uses `NoUser`.

Each turn runs on its own *turn thread*. One *dispatch thread* owns the server's state and serves
every request. Who installs what:

| Where the turn runs | Installed | Why |
|---|---|---|
| A threaded turn (every real daemon) | `ThreadedUser` (`crates/server/src/questions.rs`), built on the turn thread and installed by `install_turn_seams` | The dispatch thread is free to record the question. |
| The inline path (a bare `Server` driven through `handle`; test only) | `NoUser` | Dispatch runs the turn itself. A `ThreadedUser` would send the question to dispatch and wait for dispatch to answer, and dispatch is the blocked thread. So the tool says "nobody to ask" at once. |
| A child session (a `task` child, blocking or detached) | `NoUser`, and the tool is not offered | A child cannot reach a human: its policy is `NoAsk` and its approver is `DenyingApprover`. A question is a prompt like an approval. |

`delegate::child_tools` removes `ask_user` from a child's tool list wherever one is cut, so the
`Preamble` (the session's fixed system prompt) and the `Agent` agree. A session a client creates
with a `parent` link is not a child.

## 4. Policy

- **Always `Allow`.** `AllowlistPolicy::decide` has an explicit arm for `ask_user`, whatever the
  arguments. Asking the human needs no approval from the human. The arm sits ahead of the generic
  "any other tool is allowed" return, so a test pins the answer instead of it being inherited.
- **Allowed in Plan.** `ask_user` changes nothing in the world, so it is not in `MUTATING_TOOLS`,
  and `ModePolicy` leaves an inner `Allow` for a non-bash tool alone. A test covers Ask, Plan, Auto.
- **Not speculation-safe.** `speculation_safe` keeps its closed list: `read`, `grep`, `glob`. A
  call that starts early and is voided later (`ToolBatchInvalidated`) would already have asked a
  question nobody meant to ask. A test pins `ask_user` out of the list.
- **Never offered to a child session** (§3).

## 5. The wire — `PROTOCOL_VERSION` 26

| Message | Shape | Notes |
|---|---|---|
| `question/request`, notification | `{question, session, questions}` | Sent to every connection subscribed to the session, the set an `approval/request` reaches. Sent again, with the same id, to a connection that subscribes while the question is open. |
| `question/resolved`, notification | `{question, session}` | Sent to every connection that was sent the request, the answerer included. It carries no answer: what the human said is the tool result in the log. |
| `question/respond`, request | `{question, answers}` | A control method, like `approval/respond`: it names no session, the server accepts it while a turn runs, and the existing `Capability::Approvals` gates it. `answers: null` is a dismissal. The response is `question_recorded {question}`. |

`questions` is a list of `QuestionPrompt`, `{question, header | null, options, multiple}`, each
option `{label, description | null}`. `answers` is a list of `QuestionAnswer`, `{selected, text |
null}`: the labels picked, spelled as the prompt spelled them, and the text typed. `question` is a
`QuestionId`, a `u64` the server mints. It is strictly increasing for the process's life and never
reused. Every connection that is shown the question is told the same id, and any of those may answer
it, and no other (below).

| Error | When | The question afterwards |
|---|---|---|
| `-32007`, `ErrorData::Question { question }` | The id is unknown or already resolved. That includes a second answer after the first won, and an answer that arrives after the turn gave up. It is also what a connection gets that was never shown the question. | Gone. For a connection that was never shown it: unchanged, still pending. |
| `-32602`, with a sentence naming the fault | The answers break a rule below. | Still pending, so the client can fix them and resend. |

**Only a connection that was shown a question may answer it** (`bb977e2`, 2026-10-06).
`question/respond` names only a number, and the numbers are sequential. Before this fix any attached
client could answer or dismiss a question it was never shown, and its text then entered that session's
model context. Now `dispatch_question_response` takes the answering connection and accepts it only if it
is in the question's `told` list: the connections `handle_ask` sent the request to, plus each late
subscriber the server re-sent it to (`replay_pending_questions`). A connection that is attached but not
subscribed is not on the list until it subscribes. Anyone else gets the error an unknown id gets, before
the answers are looked at, so the number does not show that a question is live, and the question stays
pending for the connections that can answer. The in-process local connection is an ordinary member of
`told`.

The rules `validate_answers` applies, all of them: one answer per question; each answer has at
least one label or text that is not blank; every label is exactly one of that question's labels,
and none repeats; more than one label only for a question whose `multiple` is true. Blank text
beside a label is dropped, not refused. Other text passes through byte for byte. The first valid
answer wins.

## 6. How the server routes it

Only the turn thread waits. `ThreadedUser::ask` sends `Inbound::Ask` down the channel every
`StoreOp` already uses, with a reply channel made for this one call, and blocks on it. The dispatch
thread records the question in the `Questions` registry (a `BTreeMap` it owns alone, so there is no
lock), sends `question/request`, and returns to its loop. It never waits for a human.

Dispatch's first word on the reply channel is the question's id. The turn thread waits for it with
no deadline, because dispatch can be slow (a `turn/compact` holds it for a whole model call). The
human's 30-minute clock, `QUESTION_TIMEOUT` (the same number as `APPROVAL_TIMEOUT`), starts then.
The last word is the outcome. If nobody can hear (`nobody_can_hear()`: no local control writer and
no live connection), dispatch answers `NobodyToAsk` at once, mints no id and sends nothing.

| How the wait ends | Who settles it | The model reads | Clients told |
|---|---|---|---|
| A valid `question/respond` | dispatch, `dispatch_question_response` | the answers | `question/resolved`; the caller gets `question_recorded` |
| `question/respond` with `answers: null` | dispatch | the dismissed text | the same |
| `turn/interrupt` | dispatch, `cancel_pending_questions`, after the interrupt is queued to the turn; also every live descendant session, innermost first | the cancelled text; the turn then ends `Aborted` at its next step boundary | `question/resolved` |
| 30 minutes pass | the turn thread sends `Inbound::AskTimedOut`; dispatch drops the entry | the timed-out text | `question/resolved` |
| The last listener leaves | dispatch, on `Inbound::Disconnected`, when `nobody_can_hear()` is then true | the nobody-to-ask text | `question/resolved`, best effort |
| The turn ends with the question pending | dispatch, `handle_turn_finished` | nothing: no thread is left to read | `question/resolved` |

The interrupt row exists because `core` polls for an interrupt only at a step boundary (between
two model requests), so a turn parked on a question could not otherwise end before the timeout.
The cancel runs after the interrupt is queued: the reply wakes the turn thread, and the interrupt
must already be waiting, or the turn would take one more step.

## 7. The web card

`ui/QuestionTakeover.tsx` draws it, `ui/questionModel.ts` holds its selection rules and
`runtime/questions.ts` keeps the queue of pending questions.

- **Where.** The card replaces the composer in the composer's own slot, so nothing around it moves.
  `ui/App.tsx` picks what shows: a pending approval first, then the oldest question of the session
  on screen. One card holds all of a request's questions: a header chip, the text, the options
  (radios, or checkboxes when `multiple`) and an "Other" row with a text box. A pending question
  also sets `data-approval`, which the Mac app's dock badge and Approve menu read.
- **Rules.** A single choice replaces the pick. A multiple choice toggles. "Other" is selected
  exactly when its text is not blank, and in a single choice it competes with the options. Answers
  go out in option order, with trimmed text or `null`.
- **Keys.** Radios and checkboxes use the browser's own keys, and Enter submits when Send is
  enabled. The digits 1 to 9 pick that option of the first unanswered question, unless focus is in
  a text field, a modifier is held, the key repeats or an input method is composing. Escape does
  nothing, on purpose: a stray Escape must not throw away the model's question.
- **Send and Skip.** Send stays disabled until every question has an option or text, and sends one
  answer per question. Skip sends `answers: null`. A refusal keeps the card and shows its sentence.
- **State.** One queue entry per id, oldest first (the server re-sends a pending request to a late
  subscriber). `question/respond` is a `CONTROL` method in `runtime/methods.ts`. Transport loss
  clears the queue, and the server's re-send brings the question back.

The TUI has its own modal (§7.1). Both clients draw the call's line in the transcript the same way
(§7.2).

### 7.1 The TUI modal

`crates/tui/src/screens/question.rs` (`a66df55`, 2026-10-06) is the twin of the approval modal. Until
it landed the TUI ignored `question/request`, and a terminal user's turn hung until the 30 minutes ran
out.

- **Where.** It opens over the transcript for a question of the session on screen, and owns the
  keyboard. A pending approval outranks it for keys and screen, and the question's draft waits in its
  own queue entry, so it comes back untouched. Another session's question is not queued, and switching
  session drops the queue: the server sends a question again to a client that subscribes while it is open.
- **What it shows.** One question at a time ("Question 2 of 3", "(+N queued)"): the header, the question
  (line breaks kept, wrapped, never cut), the options numbered from 1 with dimmed descriptions, and a last
  "Other: " row that takes typed text.
- **Keys.** Up and Down move, clamped. A digit 1 to 9 jumps to that row. In a single choice, Enter picks
  the highlighted row and moves on. In a multiple choice, Space toggles and Enter confirms, and Enter
  with nothing toggled and nothing typed says so and waits. On the "Other" row every printable key is
  text, digits and Space included, and Enter confirms a non-blank text. Enter on the last question sends
  every answer. Esc sends `answers: null`, which dismisses the whole set (the web card ignores Escape).
  Answers go out in option order, with trimmed text or none. In a single choice a picked option and typed
  text are rivals, and the pick is what is sent.
- **Sending.** `question/respond` is a control request, so it goes off the single in-flight slot (the
  turn it answers holds the slot). Every key is inert until the server answers. The modal stays up until
  then: `-32602` keeps it and shows the server's message, and `ErrorData::Question` or `question/resolved`
  closes it and opens the next queued question.
- **Gate.** It needs `Capability::Approvals`. A request or a resolved from a server that did not
  advertise it is refused with a banner, and nothing is sent against such a server.

### 7.2 The call's summary line, in both clients

A card for an `ask_user` call shows the first question's text, or `N questions: <first>` when the call
asks several. Whitespace is collapsed and the line is cut at the same 60 characters as every summary
(`args_summary` in `crates/tui/src/chat.rs`, `argsSummary` in `web/src/projection/tools.ts`; `a66df55`).
Before, the generic arm showed JSON cut with an ellipsis, which the web card flags as non-ASCII on every
question. When `questions` is not a list, is empty or its first entry has no question text, both fall back
to that JSON arm.

## 8. Version cost

- `PROTOCOL_VERSION` 25 → 26. `Request::METHODS` +1, `Notification::METHODS` +2,
  `Response::VARIANTS` +1, `ErrorData::VARIANTS` +1, four wire types. No new `Capability` arm.
- `events::SCHEMA_VERSION` and `DB_SCHEMA_VERSION` unchanged. There is no new event: the questions
  live in the assistant message's tool call, and the answers in the tool result.
- No new crate, no new dependency in either language, no `check_boundaries.py` change.
- `catalog()` +1: `ask_user`, appended last, after `webfetch`. Every `catalog_with` set carries it.
- The hooks tool-name table's `PASS_THROUGH` list 5 → 6 (`crates/hooks/src/names.rs`, hooks.md
  §5.4): `AskUserQuestion` is a namesake, not a counterpart, so hooks must not match it by name.
- `crates/tui` and `crates/cli` took compile-forced arms for the new variants. The TUI's were no-ops
  until `a66df55` (§7.1).
- The same-day fixes cost no version. `14803ca` adds four `maxLength` lines to each of the three
  catalog snapshots in `crates/tools/tests/`. `bb977e2` and `a66df55` change no wire type.

## 9. Known gaps

- **On a real gateway daemon, "nobody can hear" is never true.** `gateway` attaches each admitted
  connection's writer as the local control writer, and nothing clears it, because `gateway` never
  uses the local connection id. `nobody_can_hear()` needs that writer to be absent. So a question
  asked while no client is connected waits up to 30 minutes for one to come back, instead of
  answering "nobody to ask" at once, and the last-listener row of §6 never fires. Approvals share
  the test and the gap. The wait has a use: a web page that reloads is sent the pending question
  again, where an instant answer would have decided for the human. It is kept on purpose for the GUI
  clients, and CLAUDE.md's "Server and client" says so (corrected 2026-10-06).
- **The Mac app's Approve menu does nothing while a question is pending.** Its items (Allow Once,
  Allow Always, Deny) are enabled whenever `data-approval` is not `none`, and a question sets it.
  Each item clicks a `data-approval-decision` button, and the question card has none.
- **A half-filled card is reset when the user switches session.** Its drafts live in the card's own
  React state, and the card unmounts when another session is on screen. An approval taking the slot
  does the same.
- **There is no dedicated capability.** `question/respond` rides `Approvals`, so a build cannot
  advertise approvals without questions, or the reverse.
- **The TUI modal cannot go back.** It asks one question at a time and has no key that returns to an
  earlier one. Esc dismisses the whole set. The web card shows every question at once.
