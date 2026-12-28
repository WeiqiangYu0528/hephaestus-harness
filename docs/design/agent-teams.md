# Agent teams in Hephaestus

**26 December 2026** · [Product research and sources](agent-teams-research.md) · [Rust scheduler](../../crates/server/src/team.rs) · [Runnable example](../../crates/server/examples/team.rs)

## Use a team

Choose **Settings → Agent teams**. **Hybrid** is selected on first use. Click the two-person **Team** icon beside Send to apply that choice to one message. Click the mode name to change it, or click the icon again to return to ordinary chat. The saved preference survives app restarts in the same project.

Give a new team a self-contained goal. To reuse prior findings, choose **Continue team** in **Agents**. Participants see the current message, their own session and any messages delivered to them. Previous parent messages and attachments stay outside the team. The optional `task` tool keeps its existing behavior.

Choose **Discuss** for a text question, **Inspect** to search and read project files or **Edit** to change existing files and request a review. The composer resets to Discuss on the next team turn. In Edit, use **Add checks** to select the commands the reviewer should run. Plan mode disables Edit.

| Mode | Starts the work | Worker communication | Result |
| --- | --- | --- | --- |
| Centralized | Lead writes a common brief | Workers share the goal, brief and workspace board. Only the lead receives reports | One synthesis |
| Swarm | User goal goes to all peers | Each worker can send directly to any other member. No lead is created | Each peer's latest report |
| Hybrid | Lead writes a common brief | Peers can exchange messages before the lead sees their latest reports | One synthesis |

```mermaid
flowchart TB
  subgraph C["Centralized"]
    direction TB
    CL[Lead] <-->|brief and report| CA[Analyst]
    CL <-->|brief and report| CR[Reviewer]
  end
  subgraph S["Swarm"]
    direction TB
    SG[User goal] --> SA[Analyst]
    SG --> SR[Reviewer]
    SA <-->|direct messages| SR
  end
  subgraph H["Hybrid"]
    direction TB
    HL[Lead] <--> HA[Analyst]
    HL <--> HR[Reviewer]
    HA <-->|direct messages| HR
  end
```

The server always enforces permissions, budgets and delivery rules. It can schedule a swarm without another language model deciding whom to call. The scheduler never writes a synthesis for the swarm.

## Try it

Run from the Hephaestus repository. The first three commands use the same scripted case offline. The last command sends just the supplied problem and team messages to local Ollama.

```sh
cargo run --locked -p hephaestus-server --example team -- centralized
cargo run --locked -p hephaestus-server --example team -- swarm
cargo run --locked -p hephaestus-server --example team -- hybrid --seed 7

cargo run --locked -p hephaestus-server --example team -- hybrid \
  --ollama qwen4:35b-a3b-nvfp4 \
  'Consider a reservation from 10:00 to 11:00. The current conflict check is start <= booked_end and booked_start <= end. Adjacent bookings must be legal. Give the corrected Python condition and one boundary test. Answer concisely.'
```

The example fixes the roster to `analyst` and `reviewer`. The library accepts two to eight named workers. `--turns N` limits total activations, including planning and synthesis. The example defaults to eight. `--seed N` chooses a reproducible pseudo-random order among ready workers. Omitting it uses round robin. The same seed reproduces scheduling for the same roster and replies. Model outputs may change between runs.

The output JSON contains `trace`, `reports` and `synthesis`. Each trace entry pairs an activation with its reply. Swarm returns `null` for synthesis. The trace contains the actual message text, so handle it like a transcript.

### What happened on the local Mac

I ran the booking question above once per mode on `qwen4:35b-a3b-nvfp4` using round robin. Each participant had a separate Hephaestus session log. The agent loop made progress with one active participant at a time.

| Mode | Sessions | Participant turns | Explicit peer messages | Observed order |
| --- | ---: | ---: | ---: | --- |
| Centralized | 3 | 4 | 0 | Lead → analyst → reviewer → lead |
| Swarm | 2 | 3 | 2 | Analyst → reviewer → analyst |
| Hybrid | 3 | 5 | 2 | Lead → analyst → reviewer → analyst → lead |

All three produced `start < booked_end and booked_start < end`. In the swarm the reviewer sent feedback to the analyst, who revised the report. The hybrid lead received the revised report. The models also spent time discussing invalid and zero-length intervals outside the requested example. This is a reason to keep briefs and output budgets tight. [Recorded routing and answer checks](../experiments/agent-teams-qwen.json)

This was a reasoning exercise. The participants proposed tests and had no tool access to run them. The experiment measures whether the communication paths work. It cannot establish a speedup, a better patch, or a verified fix.

## What exists today

| Building block | Current behavior | Reuse |
| --- | --- | --- |
| [Task tool](../../crates/core/src/task_tool.rs) and [delegation](../../crates/core/src/dispatch.rs#L209) | Optional `task` starts a child with a brief. A blocking call receives a result. A background call gets a receipt | Keep the simple path for one-off jobs |
| [Child construction](../../crates/server/src/delegate.rs) | Fresh session, own log, parent link, same project directory, captured permission mode, no interactive approval from the child | Keep independent histories and the authority ceiling |
| [Turn dispatch](../../crates/server/src/dispatch.rs#L7617) and [concurrent turns](concurrent-turns.md) | A detached child settles into its parent. A result can enter a running parent's follow-up queue or restart an idle parent | Reuse the runner and control path. Generalize the address and provenance |
| [Configuration](../../crates/core/src/ingredients.rs) and [limits](../../crates/core/src/config.rs#L309) | Delegation is off by default. Defaults are depth 1, five child starts per turn, three background children and eight concurrent turns overall | Track team totals and active model slots separately. The existing background cap counts starts within the parent turn |
| [Store](../../crates/server/src/store.rs) and [recovery](../../crates/server/src/recovery.rs) | Single SQLite writer, append-only events, recovery for unpaired child activity | Add recipient delivery records and recover undelivered mail |
| [Bench](../../web/src/ui/BenchPanel.tsx), [Trace](../../web/src/projection/trace.ts) and [verification](verification.md) | Watch children, inspect time and check evidence against a snapshot | Reuse these views and keep evidence bound to the final tree |

Two relationships need separate representations. The **parent link** answers who created a session and what happens on cancellation. **Team membership** answers who may communicate. Making every peer a parent of every other peer would create cycles in recovery, authority inheritance and shutdown.

## Limits and recovery

Open **Settings → Agent teams → Resource limits**. These preferences live in the project database. A running turn keeps its call, token and time budget. Changing simultaneous calls takes effect for queued work. It never cancels an admitted request.

| Setting | Default | Behavior |
| --- | --- | --- |
| Concurrent calls per model | 1 | All desktop teams on this server share a first-in, first-out queue for each model. Each team still runs one member at a time. Ordinary chat has its own admission rules. |
| Model calls per run | 48 | Counts participant requests, including format corrections. Each activation allows up to four operations. A new edit needs room for a writer report, review and any lead synthesis. |
| Reported tokens | Off | Adds reported input and output across participants. If a limit is set and usage is missing, the scheduler stops before the next call. |
| Model time | Off | Counts time inside participant calls. Waiting for a slot, tools and approvals is excluded. |

The [resource manager](../../crates/server/src/team/resources.rs) releases a slot as soon as the participant returns. A running request can exceed the token or time threshold. The next operation checks the budget before starting. A limit ends the run as stopped and records the reason. **Agents** shows the run’s calls, tool requests, reported tokens and model time. A resumed turn counts only its new work.

**Continue team** opens a fresh goal for the selected run in its original chat. Each participant receives the previous goal, shared brief, task board, its latest report, any messages addressed to it and the prior review outcome. This is a bounded handoff from the selected run. Other chat turns and private reasoning stay separate. The original routing mode is retained independently of the current default. The new turn starts in Discuss. Choose Inspect or Edit explicitly when needed.

**Resume** is available for an unfinished Discuss or Inspect run. It reuses the original goal and routing mode with the current resource settings. The scheduler replays accepted replies in memory to reconstruct claims, pending messages and the next activation. An interrupted step starts over and may repeat reads. No participant is launched automatically on app startup. For an interrupted Edit, inspect the saved changes and use Continue team. A resume cannot repeat writes, shell commands or approvals.

### Restart test on local Qwen

A desktop test used a temporary project containing a file with the marker `Kestrel-4837`. Hybrid Inspect reached the four-call limit after the analyst reported. After restarting the app and raising the limit, Resume made three new calls and one file read to finish the review and synthesis. After a second restart, Continue team answered with the exact marker in Discuss using zero tools. This exercises recovery at a completed step and explicit reuse of prior findings. The [browser tests](../../web/tests/e2e/team-resources.spec.ts) also cover changes to the default mode between turns and a budget too small to allow a new edit.

### Storage and scope

The single SQLite writer commits the visible activity row and new accepted steps together. The append-only `team_receipts` key is parent session, turn and activation number. Entry zero identifies the run and its access. Repeated progress snapshots cannot overwrite a committed step. The server reads the original human goal from the parent event log. It looks up a checkpoint only within the submitting session and checks its mode and access. A fork has its own session ID. Legacy history without receipts stays viewable.

A new participant log receives its role-scoped handoff as a synthetic input before the user goal. Restored reports rebuild the pure routing state without replaying tools or model calls. Raw file copies, unfinished operations and private model sessions are never restored from the activity view. Any findings can become stale if the project changes between turns.

## Desktop execution

The desktop reads `team/mode` on first use and when Settings opens. Saving a choice goes through the existing SQLite writer and its `meta` table. A missing row resolves to Hybrid. This adds no startup request to ordinary chats.

`team/submit` captures the mode, goal, session, access, optional continuation link, selected checks and reasoning effort. It uses the existing submit path, turn admission limit, Stop signal and parent transcript. The server runs the analyst and reviewer on the session model, with a lead in Centralized and Hybrid. It schedules one participant at a time in round-robin order. The eight-turn cap includes planning, reports, peer reviews and synthesis. Stop cancels the whole run. To change the goal, stop and send a new team message.

`turn/progress` reports the active role, phase and a snapshot of the public steps. A successful parent turn stores the goal, mode label, step count and answer. Token usage is summed when every activation reports it. Workspace turns include tool requests and results in the parent event log.

## Workspace and review

1. The server prepares two work items. A lead can supply two distinct task titles with the brief. Swarm uses role-based titles. The scheduler claims a task on behalf of its worker before calling the model. A claim is exclusive for the run, and only an accepted report with an observed workspace operation completes a task. Peer messages can trigger follow-up discussion without reopening a claim.
2. Each worker can request `glob`, `grep` and `read` on project-relative paths. The [workspace driver](../../crates/server/src/team/workspace.rs) suspends the active member. The parent runs one requested operation through the existing tool gate. Only a matching committed result resumes the member. Each activation has up to four requested operations. Checks and readbacks are separate. The eight-activation budget stays within the parent’s 50-step cap.
3. In Edit, only the analyst’s initial work phase can use `edit`. A successful read authorizes one exact replacement in that file. The [filesystem guard](../../crates/server/src/team/project.rs) compares SHA-256 digests when preparing and saving the edit. A process-local lock serializes the final comparison and atomic save across team turns. An external editor can still race the final rename. New files, bulk replacements, project escapes and model-selected shell commands are unavailable. Stopping a run leaves earlier edits on disk for review.
4. Once the analyst reports, the [reviewer](../../crates/server/src/team/workspace_review.rs) runs each exact user-selected command through the parent’s normal approval and execution path. The harness reads back each edited file and delivers both the edit preview and fresh tool results to the reviewer in its own session. Large files use the usual paged reads. The reviewer can request changes. There is no further write phase. A review without commands is labeled **Reviewed without tests**. The final [verification card](verification.md) checks exit status, matching tool events and snapshots of the integrated workspace. A reviewer’s opinion cannot override a failed or stale check.

Example with an existing `greeting.txt` containing `hello` on one line. Send “Change hello to welcome in greeting.txt and preserve the newline” in **Edit**. Add `grep -qx welcome greeting.txt` as the check. Open **Agents → Tasks and messages** to inspect the separate read, edit, check and readback steps.

## Inspect agents

Click **Agents** in the sidebar to see team runs and delegated tasks together. Select a role to follow its incoming and outgoing messages or **View messages** for the whole discussion. For workspace runs, **Tasks and messages** opens ownership, action results and the review decision. Select a delegated task to open its session. The two-person **Team** button beside Send starts a run.

The observer records the start of each activation and its validated response. A failed delivery check exposes none of the rejected batch. The inspector shows the lead’s brief, reports, direct sends and synthesis. It identifies a pending message until the recipient takes its next turn. Swarm has no lead.

The SQLite writer keeps a local `team_activity` row per observed parent session and turn. It contains the routing mode, roles, phases, reports, explicit sends and optional workspace snapshots. The board includes task ownership and tool summaries. Full file and command output stays in the parent tool log. The private participant log and model reasoning are excluded. These display records never become parent model input. Live mailboxes expire with the run. The separate checkpoint log lets a read-only run reconstruct pending deliveries after restart.

The read-only `team/activity` request pages four runs at a time and follows the sidebar’s hidden-session setting. The server reads the goal excerpt and outcome from the parent journal. The live turn registry distinguishes an active turn from one interrupted before the terminal event. Only the visible Agents panel requests history. It follows the active session via the event stream and checks other running teams while visible.

## How the scheduler works

1. `Team::run` validates a fixed roster and whole-run budget. A led team creates one brief. In Swarm every worker is initially eligible on the shared user goal.
2. The scheduler selects a ready mailbox. Unvisited workers are ready. Previously visited workers become ready only after someone addresses them. An activation drains all pending mail in delivery order.
3. The desktop and `Team::run_model` share one driver that invokes the existing `Agent::run_turn`. Each participant has its own `MemorySink` and fixed tool-free preamble. The first frame is logged as synthetic input alongside the human goal. Later deliveries are logged follow-ups. Private histories stay in the corresponding session.
4. The driver returns a report and an optional list of addressed messages. For example, the analyst might produce the following reply.

```json
{
  "report": "The overlap check treats a touching boundary as a conflict.",
  "send": [
    { "to": "reviewer", "text": "Check the reverse boundary as well." }
  ]
}
```

5. The runtime supplies the sender. Unknown fields, forbidden recipients, self-delivery, duplicate targets and empty or oversized text fail the run before the batch can reach a peer. No agent can grant itself a new permission. Each report or message is limited to 8 KiB. The library permits at most 64 activations.
6. Once every worker has reported and all mailboxes are empty, the lead receives the latest reports for synthesis. Swarm returns the reports directly. A failed actor or exhausted turn budget returns an error. There is no automatic declaration of success based on silence or a model's choice of words.

This driver is intentionally serial. Each agent retains its own context, which still costs input tokens and memory. There is no guarantee that the provider retains a separate key-value cache for each role. The command-line example keeps logs in memory and runs once. Desktop teams allow one logged format correction per activation after a malformed reply. Further malformed replies end the run. The example prints the accepted trace on success.

## Production integration

The following work would extend activation checkpoints to fully persistent member sessions and asynchronous message delivery.

### 1. Persist membership and messages in the server

Use the existing SQLite writer and per-session event log. Start with a read-only team pilot. Keep the existing `task` schema intact. Design the following records and indexes as a versioned migration.

| Record | Key facts | Invariant |
| --- | --- | --- |
| Team run | ID, initiating user session, mode, routing policy, seed, budgets, lifecycle | A user session owns cancellation even when no lead model exists |
| Member | Team ID, stable member ID, session ID, role, tool ceiling, model profile, state | A display name never authorizes access |
| Message | Team ID, monotonically increasing sequence, unique sender request ID, sender, recipient, kind, reply reference, payload | Derive sender from the authenticated runner. Enforce team scope and delivery policy |
| Delivery | Message ID, recipient ID, state, receiving event sequence | One durable delivery per recipient. Duplicate requests return the original receipt |
| Work item | Task ID, required predecessors, owner, claim generation, current tree, acceptance criteria | Atomic claim. A superseded owner cannot finish another worker's task |
| Evidence | Task ID, artifact or diff, tested tree, command, verdict, originating session | A reviewer’s opinion cannot manufacture a passing check |

A team is one run. The immutable record of each transition lives in the journal. Treat lookup tables as rebuildable projections. Persist the entire validated send batch before acknowledging it. At a turn boundary, append attributed input to the recipient log and mark delivery in the same transaction. A crash before commit leaves it pending. A crash after commit must not inject it again. For a fork, preserve messages already consumed as history and detach the fork from the live team.

Use a typed team-message origin for durable recipient input. Preserve sender, message ID and task in the journal and render a deterministic text envelope through the existing user-message surface. Do not write a peer's text as a new human request, alter the system prompt, or read a mutable mailbox while shaping a provider request. Version the event and client contracts, regenerate bindings, and test replay and compaction before enabling this.

### 2. Separate communication from task ownership

| Operation | Meaning | Wake behavior |
| --- | --- | --- |
| Send | Share information privately with an allowed peer | Queue by default. Optionally wake a worker when action is required |
| Broadcast | Copy one announcement to a bounded explicit audience | No wake by default. Charge once per delivery |
| Handoff | Transfer an unfinished work item and its evidence, subject to an ownership check | Wake the new owner. The old owner loses its claim |
| Claim | Take unblocked work atomically at the current generation | Only the winning claim starts work |
| Report | Submit findings or request review of a named revision | Notify the reviewer or lead, with deduplication |

The scheduler implements addressed messages, automatic wake and reports. Board ownership survives read-only resume. Queue-only mail, reassignment and ownership transfer remain future work. Start with fixed tools such as `team_send` and `team_report`, exposed only in a team session. Keep names, schemas and descriptions static. Append the roster and task brief as logged data. A model can request a delivery. The server decides if it is permitted.

### 3. Schedule fairly on small and large hosts

Current teams share slots by model within one server. If independent member sessions are introduced, retain the same queue discipline at provider admission. A participant waiting on a peer must yield before that peer needs its slot. Never start a blocking child while holding the only permit for its provider.

Default to round robin with per-member mailbox batching. For experiments store the eligible set, seed, choice and actual event order. An explicit handoff takes precedence over a random draw. Dependency rules, budget checks, user Stop and permission restrictions always apply. Add model-selected routing only after deterministic scheduling demonstrates a measurable limitation.

Bound total turns, model tokens, tool calls, delivered bytes and wall time across the team. Separate budgets for active work and human waits keep approvals understandable. If no work can progress, list the unresolved tasks and their blockers. Interrupting the run freezes new dispatch, cancels all member turns, revokes claims and leaves a resumable record of completed work. An idle notification cannot revive a cancelled run.

### 4. Earn write access

Workspace turns now allow one writer and read-only review under the existing tool policy. Child sessions retain the no-interactive-approval ceiling. Route a blocked request to the human-facing owner for a fresh decision on the exact action. A peer response cannot approve the command.

Concurrent writes need separate working copies or enforced ownership at the tool gate. A file claim alone does not constrain arbitrary shell writes. Use worktrees for independent writers, inspect the resulting diffs and integrate explicitly. Run user-selected checks on the final integrated tree. If that tree changes, invalidate the prior pass. A failing assertion should open the existing review view and return a precise file and line to its author.

### 5. Keep the desktop quiet

Keep the current **Team** action and **Agents** inspector. Bench expands into members, current assignment, latest addressed message and evidence. Trace provides the full routing history and timing. Separate **Stop team** from **Stop member**. In Swarm, show each named result and highlight disagreements. Offer an explicit extra synthesis turn if the user wants a combined answer.

### Migration order

| Stage | Acceptance test |
| --- | --- |
| Discussion, available now | Run all three modes on one local model, save the preference across restarts, show each activation and cancel a run |
| Inspect and Edit, available now | Claim distinct tasks, block stale edits, review saved files and retain failed checks even if a reviewer approves |
| Resource limits and checkpoints, available now | Stop at four calls, restart, resume the unfinished work and continue with a tool-free follow-up after a second restart |
| Asynchronous delivery | Inject a crash on either side of delivery commit. Demonstrate one recipient event, no duplicate wake and no cross-team delivery |
| Per-member controls | Watch, steer and stop individual members. Confirm a stopped team stays stopped across reconnect and that one slot cannot deadlock |
| Automatic revision after review | Reviewer returns a concrete failing test to the author. Only a pass on the integrated tree can verify the result |
| Parallel writes and optional A2A | Isolate working copies, surface conflicts and deny remote tools any implicit local authority. Require evidence that the extra concurrency improves results |

## Evaluation

**Hypothesis.** For changes spanning a parser, caller and tests, letting a reviewer contact the implementer before synthesis will catch integration mistakes that isolated reports miss. For a local single-file fix, the extra work is likely to cost more than it saves.

Run the same named model, repository snapshots, prompts, fixtures, verified checks, context limit and total token budget in each condition. Include a single-agent baseline, coordinator with isolated workers, peers and hybrid. Start with one model slot. Test higher concurrency separately. Keep the worker count, instructions and task decomposition constant where possible. Use the same selected verification commands in each coding run.

- Use at least 20 paired cases in each workload group. Include independent reviews, cross-file bugs and sequential fixes. Keep held-out regressions separate from the tests the agents see.
- Score the final answer or patch once per case. For peer mode apply the same predefined scoring rubric to the collected reports, counting contradictory recommendations as unresolved. No extra synthesis call in just one arm.
- Measure held-out passes, elapsed time to verified result, total input and output tokens per success, messages and delivered bytes, duplicate work, conflicting edits, approval waits, unanswered requests and budget stops. Retain failures in the denominator. Repeat seeded orderings on a subset and inspect variance.
- Keep the default unchanged unless the new mode wins on held-out tasks at matched cost. Require zero unauthorized deliveries, false verification claims or lost messages on crash and cancellation tests before enabling writes. Report paired differences and uncertainty. A successful protocol demonstration only establishes feasibility.
