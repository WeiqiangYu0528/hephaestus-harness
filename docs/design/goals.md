# Persistent goals

## Experiment

An explicit, bounded goal should reduce the number of times someone has to ask
the agent to continue a partially finished task. Compare normal submissions
with a goal on the same failing test, using the same model and permissions.
Count manual prompts, completed turns, check results on the final files and
tokens. Exercise a false completion claim, a passing check, a denial, a stop,
a restart and a permanently failing task. Any automatic turn after a stop,
any bypass of an approval, or claiming a failed check passed is a failure.

The design follows [Codex goals](https://learn.chatgpt.com/docs/use-cases/follow-goals).
One session owns at most one objective. Each attempt is an ordinary turn.
The initial request, subsequent reminders and evidence summaries are appended
through the usual user message and synthetic prelude paths. The stored control
record never contributes directly to model context. A fork copies history
without inheriting authority to run another attempt.

The dispatcher decides whether to continue after the final workspace snapshot.
A model can report that it finished or that it needs input. A completion claim
requires every selected check to pass on the final tree. Without checks, label
it as a model report. A check proves only its own assertion. For a performance
target, use a benchmark command that exits nonzero when the target is missed.
Never automatically retry a refusal, an interrupted turn or an approval denial.
A restart needs explicit resume and retains the charged attempts.

## Controller

Protocol 39 introduces two requests. `goal/submit` starts a goal or resumes
its latest turn, returning the usual `turn_submitted` response. `goal/control`
reads, pauses or clears it. Pause and clear identify the first turn, so a
late click cannot cancel a replacement goal. Resume names the last attempt.
These requests use the current session's model and ordinary permission rules.
The desktop and web clients use the same controls. Team runs are separate.

One attempt counts as one turn, including all its tool calls. The default
is five turns. The server accepts a limit from one to twenty. The dispatcher
charges each attempt after prompt validation and before starting the worker.
The user can pause or clear a running goal. Neither operation undoes edits.
The stored check list and reasoning effort stay fixed when resuming.

| Evidence from the latest attempt | Decision |
|---|---|
| User interrupts or the server restarts mid-turn | Pause. Keep the spent attempt. |
| Approval denied, missing snapshot evidence, concurrent work or a tool execution error on a check | Block. Require user intervention. |
| Last public reply ends with a line reading `Goal blocked.` | Block. Show the explanation in the transcript. |
| Check failed, never ran or ran before another edit | Include check numbers and outcomes in a follow-up. |
| All selected checks pass and the last public reply ends with `Goal complete.` | Show reported completion with the check results. |
| No checks selected and the agent reports completion | Show reported completion without verification. |
| Remaining work and no attempts left | Stop and show the limit. |

For an unfinished step that needs another turn, the prompt asks the model
to end with `Goal continuing.`. This includes a planning phase followed by
implementation. A normal reply without a recognized status also leaves work
open. The harness ignores private reasoning and tool output when looking for
the final status line.
A model that misses the completion signal can use up the budget. A command that checks
only the test suite cannot establish an unrelated percentage improvement.
See [verified completion](verification.md) for applicability and Git requirements.

## Reproducing the checks

Run `cargo test -p hephaestus-server --test concurrency_e2e goals::` and, from
`web/`, `npm run e2e -- goals.spec.ts`. The scripted browser case deliberately
checks before an edit. One submission must produce a second turn, with the
check rerun on the edited tree. The separate blocked, interrupted and
exhausted paths should never start a new turn without authorization.
