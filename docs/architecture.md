# Hephaestus architecture

**Hephaestus is a local-first coding agent and a Rust harness for studying how agents work.** Give it a task in a project folder. It can inspect code, propose and make edits, run commands, ask for decisions and show what changed. You can then examine what the model saw, which actions ran and what evidence supports the answer.

[Open the interactive map](architecture.html) in a browser. Choose **One turn** to follow a bug fix. This guide covers the same system in more depth, including features that need configuration.

## The system at a glance

The central design choice is to **record the session once and derive several views from it**. A client can show live progress, the model can get a shorter conversation, and a developer can inspect the original tool output. All three views refer to the same ordered history.

```text
Terminal · Web · Mac app            Instructions + memory + tool definitions
          ↕ requests and events                    ↓ saved in the preamble
    Session server ───── appends events ───► SQLite event log ──► chat and trace
          ↕ turns and events                       ↓ projection
      Agent loop ◄────────────────────────── Model context
          ├──────↔ Model provider
          └──────↔ Permission gate ↔ Tools and optional subagents
                                               ↕
                                      Working directory
                                               ↓
                                      Git diffs and checks
```

A **session** holds a conversation, a working directory and a model. A **turn** starts with one submitted request and ends with a recorded outcome. A **step** is one logical model response and its associated tool calls. A turn can take many steps.

| Part | What it does | Where to look |
|---|---|---|
| [Clients](#clients) | Compose requests, steer work, review results | [Terminal](../crates/tui/src/), [web](../web/src/ui/), [Mac](../electron/src/main.js) |
| [Server](#server) | Manage sessions, run turns and deliver events | [Dispatch](../crates/server/src/dispatch.rs) |
| [Event log](#event-log) | Preserve what happened and in what order | [Event definitions and log](../crates/events/src/) |
| [Models](#models) | Translate between providers and a common response stream | [Provider interface](../crates/providers/src/provider.rs) |
| [Agent loop](#agent-loop) | Decide when to call the model again or stop | [Turn](../crates/core/src/turn.rs), [step](../crates/core/src/step.rs) |
| [Context](#context) | Build the next model input within a token budget | [Projection](../crates/events/src/projection.rs), [compaction](../crates/core/src/compaction.rs) |
| [Subagents](#subagents) | Delegate a focused job to a separate session | [Task tool](../crates/core/src/task_tool.rs), [server delegation](../crates/server/src/delegate.rs) |
| [Permissions](#permissions) | Decide which actions can run and under what constraints | [Orchestrator](../crates/core/src/orchestrator.rs), [sandbox](../crates/sandbox/src/) |
| [Memory](#memory) | Carry curated project knowledge into new sessions | [Instruction loading](../crates/core/src/instructions.rs), [memory tool](../crates/tools/src/tools/memory.rs) |
| [Tools](#tools) | Inspect and change the project or ask for help | [Tool catalog](../crates/tools/src/catalog.rs) |
| [Extensions](#extensions) | Add workflows, external tools and user policy | [Skills](../crates/core/src/skills/), [MCP](../crates/mcp/src/), [hooks](../crates/hooks/src/) |
| [Git and checks](#git-and-checks) | Review, restore and verify a change | [Git operations](../crates/vcs/src/), [verification](../crates/server/src/verification.rs) |

## One turn

Imagine you send **“Fix empty search results”** in the web app and add `cargo test` under **Checks**.

1. The client submits the request. The server validates the checks, takes a Git baseline when available and starts a worker. An accepted request means work can begin.
2. The loop builds the model input. It includes the session’s instructions and memory, prior conversation, the requested check and your original message.
3. The model requests a search. The harness checks permission, runs the tool and returns the matches. The next model response proposes an edit.
4. The edit goes through policy too. Once allowed, it changes the real project files. A requested `cargo test` goes through the usual shell gate.
5. The server records the process result, compares the observed Git trees and saves the final diff information. The client shows the turn outcome and check evidence together.

**Why keep these outcomes separate?** Suppose the tests pass and the model then edits the search function again. The turn can complete normally while the test result is **stale**. You can see the last change and request the check again.

## Clients

| Entry point | What you can do |
|---|---|
| `hephaestus` or `hephaestus tui` | Chat in the terminal, switch sessions, invoke skills, change permission mode, answer questions and approve actions. |
| `hephaestus gui` or the Mac app | Use the React interface. Inspect tool calls, traces, timing, token usage and file diffs. Attach images, fork a conversation, rewind files or request checks. The Electron app hosts the same interface. |
| `hephaestus serve` | Connect a client over newline-delimited JSON-RPC on standard input and output. `serve --listen` starts a WebSocket daemon. |
| `hephaestus repl` | Exercise the protocol from a simple line-oriented client. |

The [CLI](../crates/cli/src/main.rs) discovers or starts a daemon for the project folder. The terminal also supports an in-process path with `--no-daemon`. The [gateway](../crates/gateway/src/) serves the built web client, checks the connecting host and origin and uses a secret generated at startup. The web client uses [types generated from Rust](../web/src/wire/generated/).

## Server

A typical [protocol](../crates/protocol/src/request.rs) exchange starts with `initialize`, then `session/create` or `session/resume`, then `stream/subscribe` and `turn/submit`. While the worker runs, the client can steer, interrupt, reply to an approval or answer a question.

The [server dispatcher](../crates/server/src/transport.rs) owns the session store and is the single writer. A worker runs a fresh agent for a turn. Its [event sink](../crates/server/src/turnsink.rs) sends events to the dispatcher, which commits them before broadcasting them. This keeps database and connection management out of the loop.

Only one turn runs per session. A daemon can run multiple sessions concurrently, with a default limit of eight turns. **Sessions share the files in their working directory.** An approval can pause one turn while another continues. The [concurrency tests](../crates/server/tests/concurrency_e2e.rs) exercise this separation.

A reconnecting client can subscribe from a sequence number. After a crash, [recovery](../crates/server/src/recovery.rs) can fill missing tool results with an aborted outcome and mark the turn interrupted. A process may already have changed files before the crash. Inspect the workspace before retrying it.

## Event log

Each session has its own append order, recorded as `Seq`. Two kinds of events serve different readers.

- **Surface events** are the only inputs to model context. `Preamble` holds the fixed opening material. `UserMessage`, `AssistantMessage` and `ToolResult` carry the conversation. `Shadow` changes how earlier material appears on the next read.
- **Journal events** record operations such as streaming deltas, approvals, child progress, usage, errors and workspace snapshots. The interface can show these without sending the entire trace to the model.

This division makes a debugging question precise. Use `log/events` to see what happened and `log/context` to see what the model could read. Reopening history reconstructs views from saved events without executing old commands.

## Agent loop

1. **Prepare a step.** Check for interruption and pending input. Compact context if needed, then build the next model request from the log.
2. **Stream a response.** The provider yields text, requested tools and usage. Under limited conditions an already allowed `read`, `grep` or `glob` can start during streaming. A gating pre-tool hook can prevent that early start.
3. **Resolve the batch.** Record the assistant response, evaluate permissions and run eligible calls. Some calls can overlap. Each call has a slot, so the model receives one result per call in request order even if workers finish in a different order. Denied and skipped calls get explicit results.
4. **Continue or finish.** Tool results usually lead to another step. A steer can change direction between batches. A queued follow-up waits until the turn would otherwise finish. A stop hook can also ask the loop to continue a limited number of times.

The default step limit is 50. The [recovery logic](../crates/core/src/recovery.rs) bounds retries for transient failures and can try compaction after a context overflow. A normal finish, user abort, error, step limit and crash interruption have separate outcomes.

## Models

The [provider adapters](../crates/providers/src/) normalize Anthropic and OpenAI-compatible streams. The same loop can use a hosted service or a local endpoint such as Ollama. Session storage is local. The model input goes to the selected endpoint.

Set a default provider or named model profiles in `hephaestus.toml`. Explicit configuration takes precedence over discovery. With no explicit provider, the harness can discover Ollama and providers using configured API keys. Switching with `/model` creates a new session. The web client can offer reasoning effort choices for compatible profiles.

## Memory

It helps to separate four things a user might expect the agent to remember.

| Kind | Lifetime | Example |
|---|---|---|
| Instructions | Read at session creation | “Use the workspace lint command.” |
| Project memory | A human-readable file shared across sessions, captured at session creation | “Search fixtures live under testdata.” |
| Task list | Updated during a session | “Reproduce, patch, run tests.” |
| Conversation | Persisted in that session’s log | The previous search output and edit. |

**Reading.** The loader checks `~/.config/hephaestus/` and then walks from the nearest Git root to the working directory. Outside Git, it uses just the working directory for project instructions. Within each directory it selects the first available file in priority order, `AGENTS.override.md`, `AGENTS.md`, then `CLAUDE.md`. The opening prompt also captures `.hephaestus/MEMORY.md` and the tool definitions.

**Writing.** The `memory` tool rereads the file on every call. It can add a bullet under an optional heading, or replace or remove text that matches exactly once. An ambiguous match fails. The tool writes atomically and enforces limits of 25,000 bytes and 200 entries. A person can edit the Markdown directly.

**When a note becomes visible.** Save the fixtures note in session A. A sees the tool confirmation and can read the file explicitly. Resuming or compacting A keeps its original opening prompt. Session B starts with the new note. This keeps the model’s opening text stable and makes durable knowledge inspectable. There is no automatic semantic search across old chats.

The `todo` tool replaces the current list. Its result informs the model, and a journal event updates the client’s task view. See the [memory tests](../crates/server/tests/memory_e2e.rs) and [task list design](design/todo.md).

## Context

The [projection function](../crates/events/src/projection.rs) builds model input from the log. A `Shadow` can substitute a preview for one result (`Supersede`) or a summary for a range (`Replace`). The earlier events remain available for inspection.

- **One large result.** Above the default 50,000-byte threshold, the harness records the full output and saves a file copy. The model gets a preview and a way to read more.
- **A long conversation.** With a known context window and measured usage, automatic compaction starts at 85% of the working budget and aims for 60%. The budget accounts for opening input and reserved output. The first pass trims older tool results while protecting the latest three steps. A summary can then replace older eligible history while keeping the latest ten steps.
- **Explicit compaction.** `turn/compact` requests compaction directly. The original preamble survives either path.

The trade-off is visible in the [compaction tests](../crates/server/tests/compaction_e2e.rs). A detail can still exist in history after it leaves the model’s current view.

## Goals

A [goal](design/goals.md) gives one conversation a bounded sequence of normal
turns. The [dispatcher](../crates/server/src/dispatch/goals.rs) appends the
objective, the attempt number and feedback on the last checks to the ordinary
message log. It waits for a final workspace snapshot before deciding whether
to start another turn. Each attempt goes through the current permission
policy, prompt hooks and check selection. A denial blocks the goal.

The server stores the current goal and consumed attempts in `session_goals`
in the project database. Only a live turn can continue automatically. A
reopened conversation shows the saved state. An interrupted goal requires
explicit resume. Forking copies conversation history without scheduling work.

## Subagents

Delegation is **off by default**. To let the model call `task`, add this section to `hephaestus.toml`. The numbers shown are the default limits.

```toml
[subagents]
enabled = true
max_depth = 1
max_children_per_turn = 5
max_concurrent_children = 3
```

For the search bug, the parent could ask a child to find the relevant regression tests while it investigates the implementation.

1. **Start.** The parent supplies a description and prompt. It can override the model or set `background = true`. The server creates a child session with its own ID, log and fresh opening context. The child receives the brief and project context. The parent keeps its conversation private to that session.
2. **Constrain.** Both agents use the same working directory. The child has no `ask_user` tool. Actions that would need human approval are denied. At the depth limit the child loses `task` too.
3. **Return.** The loop handles a blocking `task` on the parent’s turn thread. It returns the child’s outcome and final text as a tool result. A background call returns a receipt and the child runs on its own turn thread. When it settles, its result can reach an active parent as a follow-up or wake an idle parent.

The current background limit counts starts within the parent turn. A finished child does not return a slot during that turn. Separate logs make delegation easy to inspect, but two agents editing one file can still conflict. See [subagent behavior](../crates/server/tests/subagents_e2e.rs) and [control tests](../crates/server/tests/subagents_controls_e2e.rs).

The desktop also offers [agent teams](design/agent-teams.md) for discussion, project inspection and guarded edits. **Settings → Agent teams** saves the routing choice in the project database. Hybrid is the default. **Team** sends a goal, routing mode, one-turn access and any selected checks to `team/submit`. The parent turn owns Stop and publishes the active role. The [scheduler](../crates/server/src/team.rs) runs a separate in-memory agent loop for each participant, one model call at a time. Centralized and Hybrid return one lead synthesis. Swarm returns both peer reports. The parent conversation stores the goal, tool events and answer.

[Workspace turns](../crates/server/src/team/workspace.rs) pause the active participant and pass each tool call through the parent’s permissions, hooks and event log. The server claims each board item for one worker before its first model call. The analyst alone can edit an existing file after reading it. A [filesystem guard](../crates/server/src/team/project.rs) checks the content digest again before saving. The [review step](../crates/server/src/team/workspace_review.rs) runs the selected commands, reads back changed files and supplies the evidence to a separate reviewer. The existing [verification pipeline](design/verification.md) determines which commands passed on the final tree.

The sidebar’s **Agents** control combines delegated sessions with [team activity](design/agent-teams.md#inspect-agents). A delegated task opens its own transcript. A team member opens a filtered view of assignments, actions, reports and messages. The server saves display records in `team_activity` and immutable accepted steps in `team_receipts`. **Continue team** gives a member its own prior findings, the shared goal, brief, board and addressed messages in a logged input. **Resume** restores a stopped discussion or inspection by replaying accepted replies through the scheduler. It starts a new turn with a fresh budget. Private model histories, file authorizations and shell approvals stay outside the checkpoint.

The [resource manager](../crates/server/src/team/resources.rs) admits waiting team calls in arrival order for each model on one server. It releases the slot before any tool or approval. Calls are counted at admission. Token and time thresholds are checked between calls, so an individual request can cross a threshold. [Resource settings and recovery](design/agent-teams.md#limits-and-recovery) describe the controls and limitations.

## Permissions

The [tool orchestrator](../crates/core/src/orchestrator.rs) combines mode, tool, path or parsed shell command, approval decisions and applicable hooks. The outcome can allow, ask or deny.

| Mode | Effect |
|---|---|
| **Ask** · default | Recognized safe operations can proceed. Other commands or writes to protected or outside paths may require approval. |
| **Plan** | Blocks file edits, memory changes, MCP discovery and MCP calls. Shell access is limited to a narrower allowed set. |
| **Auto** | Can run additional shell commands without a prompt under a stricter sandbox with network denial and protected paths. This depends on available enforcement. |

Policy decides whether an action is permitted. The [sandbox](design/auto-mode.md) constrains the process using macOS Seatbelt or Linux bubblewrap. Platform support and enforcement differ. The names of the modes alone do not guarantee isolation.

## Tools

| Capability | Tools | Behavior |
|---|---|---|
| Inspect | `read`, `grep`, `glob` | Read content, search text or find paths. |
| Change and execute | `write`, `edit`, `bash` | Modify files or run commands. A successful tool call can report a failing test process. |
| Coordinate | `todo`, `memory`, `ask_user` | Track tasks, curate project notes or pause for answers to one to four questions. |
| Look up information | `webfetch`, optional `websearch` | Fetch a page through the [HTTP client](../crates/fetch/src/) or search when a Tavily key is configured. Fetch returns redirects for review. |
| Delegate or integrate | Optional `task`, `mcp_search`, `mcp_call` | Available according to subagent and MCP configuration. |

**How to read a command card.** The [worker](../crates/core/src/dispatch.rs) records the process exit, signal or timeout and the time spent running the tool. The desktop shows a green check for a shell command only after exit 0. That tells you how the command ended. The [verification summary](#git-and-checks) above the model response tells you whether the selected checks still apply to the final files.

**How to read Trace.** Approval measures time from the permission request to the decision. Tools measures the time when at least one tool was executing. The step total includes both, as well as model and harness work. The Changes panel waits for the turn’s workspace snapshot before reporting which files changed.

## Extensions

- **[Skills](design/skills.md)** package reusable instructions in `SKILL.md`. The catalog is captured for the session. Explicit invocation rereads the skill, substitutes `$ARGUMENTS` and appends a user message. The skill loader executes no embedded commands.
- **[Hooks](design/hooks.md)** are external programs configured at user scope. A pre-tool hook can tighten a decision. It cannot authorize an action denied by policy.
- **[Model Context Protocol (MCP)](design/mcp.md)** connects to tool servers over standard I/O or HTTP. Two built-in proxy tools handle discovery and invocation, so a remote server cannot change the session’s opening tool definitions.

## Git and checks

**Review.** In a supported Git workspace, the server captures before and after snapshots with a temporary index and private refs. They include non-ignored untracked files. The journal records a change manifest. A client can request the [diff](design/diffs.md) for a file on demand.

**Fork or rewind.** A fork copies conversation history up to the chosen point. Files stay where they are. [Rewind](design/rewind.md) can additionally restore the whole repository to a recorded baseline. It requires an eligible workspace and an idle daemon. Hephaestus saves a restore point first. The web client’s Undo action disappears on reload.

**Verify.** In the web or desktop composer, choose up to eight distinct single-line checks for this turn. The agent must request the exact commands through normal permissions. The server records process status before output formatting and compares the Git trees before execution, after execution and at turn end.

| Observation | Verdict |
|---|---|
| Stable tree and zero exit | Passed |
| Stable tree and failure, timeout or signal | Failed |
| The final tree differs from the stable tree tested | Stale |
| Missing execution or snapshot, changes during a check, a shared tool batch or overlapping work | Unavailable |

The client combines `WorkspaceSnapshotted.verification` with `TurnEnded`. A green mark requires a completed turn and every selected check passing on the observed final tree. It covers only those commands and that turn. Ignored files, external services and later changes fall outside that evidence. **Reuse checks** fills a draft for review. See [verified completion](design/verification.md).

## Where state lives

| Location | Contents |
|---|---|
| Project directory | `hephaestus.toml`, `.mcp.json`, `.hephaestus/MEMORY.md` and project skills |
| `$HEPH_STATE_DIR/projects/<key>/` | `hephaestus.db` with sessions, events and image blobs, plus `evicted/<session-id>/` for large outputs |
| `$HEPH_STATE_DIR/` | Daemon registry, credentials, MCP configuration, approval records and user hooks |
| Git refs | `refs/hephaestus/turns/` for snapshots and `refs/hephaestus/restores/` for recovery points |

The [state directory](design/state-dir.md) defaults to `~/.hephaestus`. The project key comes from the canonical working directory. `--db` overrides the database path. This pre-1.0 build uses protocol 31 and event schema 12. It rejects incompatible clients and sessions without migrating them.

For design rationale, start with [the original design](design.md) and the [subsystem notes](design/). For the boundaries between the 14 Rust crates and the layers of the web client, see [the workspace](../Cargo.toml) and [the dependency checks](../scripts/check_boundaries.py).
