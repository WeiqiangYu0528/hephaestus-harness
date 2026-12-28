# Agent orchestration research for Hephaestus

**26 December 2026** · [System design and runnable experiment](agent-teams.md)

## Decision

Keep the current single-agent experience for small tasks. Offer **Centralized** for independent assignments, **Swarm** for peer investigations, and **Hybrid** when people want one final answer and specialists need to exchange evidence. Try Hybrid first for a cross-file coding change. Keep the existing permission gate and verified checks responsible for execution and verification.

Three choices explain much of the apparent disagreement between products.

| Question | Choices | Hephaestus decision |
| --- | --- | --- |
| Who owns the answer? | A lead, each peer, or the current owner of a handoff | A lead in Centralized and Hybrid. Separate named reports in Swarm, including disagreement. |
| Who can send what to whom? | Return to caller, private message, broadcast, shared task board, ownership transfer | Private inboxes and explicit results first. Keep task ownership separate from messages. |
| Who runs next? | Ready queue, round robin, random draw, explicit handoff, rules, model selector | Round robin by default. Seeded random selection among ready workers for experiments. |

A fourth setting, **maximum simultaneous model calls**, belongs to the execution environment. A laptop can schedule a dozen turns across three different contexts with only one loaded model.

## What the products actually support

### OpenAI Codex

The documented user experience centers on a main thread. It can start parallel subagents, steer, wait, stop, close and collect results. An interactive CLI approval identifies its source thread. Treat the user-visible workflow and the implementation as separate evidence. [Codex subagents](https://learn.chatgpt.com/docs/agent-configuration/subagents)

The local OpenAI reference is commit `f8cc658d46` from 25 December. Its code allows sibling-initiated wakes, attributes messages and distinguishes queued mail, waking a worker and assigning a new task. In the inspected handler, V3 uses worker wake while the other branch queues. The board extension also describes local SQLite channels, subscriptions and connections with different write permissions. These are implementation capabilities. Availability in any particular Codex client depends on the version and configuration. [Target handling](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/core/src/agent/control/spawn.rs#L329) · [Delivery rules](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/core/src/agent/control/delivery.rs#L17-L24) · [Send handler](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/core/src/tools/handlers/multi_agents_v2/send_message.rs#L38-L45) · [Board extension](https://github.com/openai/codex/blob/f8cc658d4616a071489aa0d2d67a04b57cb20412/codex-rs/ext/agent-message-board/README.md) · [Changelog](https://learn.chatgpt.com/docs/changelog?date=2026-09-10&index=2)

**Adopt** explicit sender identity, role-scoped delivery permissions and separate queue and wake semantics. An FYI should not silently buy another inference.

### Anthropic Claude Code

Ordinary named subagents can use `SendMessage` with a sibling roster when the tool is available. Resuming a named worker can preserve its prior context. The experimental Agent Teams feature adds a lead, independent teammate sessions, direct communication and mailboxes. With Task tools, teammates can claim unblocked work from a dependency-aware list. The team lead still owns coordination. [Custom subagents](https://code.claude.com/docs/en/sub-agents) · [Agent teams](https://code.claude.com/docs/en/agent-teams)

**Adopt** named members and direct feedback between a reviewer and an implementer. Store claims and mail in our existing SQLite writer. An agent's ability to send a message should confer no right to approve another agent's tool.

### Google Antigravity

Antigravity documents addressed messages to parents, children and peers with known conversation IDs, including waking an idle subagent. Its `/swarm` uses a shared board, mentions, a coordinator, workers and usually a verifier. A verifier can take findings directly to the author. Idle members can sleep until mentioned. Under our terminology this is **hybrid**. The product name alone doesn’t establish leaderless operation. [Custom subagents](https://antigravity.google/docs/subagents/) · [Swarm](https://antigravity.google/docs/swarm/)

Google also separates model-selected delegation from code-defined parallel and pipeline stages. Teamwork adds milestone reviews. [Dynamic workflows](https://antigravity.google/docs/dynamic-workflows/?tab=cli) · [SDK subagents](https://antigravity.google/docs/sdk/subagents/) · [Teamwork](https://antigravity.google/docs/teamwork/)

**Adopt** an inspectable message history and a verifier that refers to a specific patch. Use a server check for a stalled queue before spending tokens on a dedicated monitor.

### Gemini CLI and Google ADK

Gemini CLI documents specialist subagents and delegation to remote services through Agent2Agent (A2A). Google now points CLI users toward Antigravity. ADK distinguishes calling another agent as a tool from transferring control to it. Remote transport, ownership transfer and shared state are independent options. [Gemini CLI transition](https://geminicli.com/) · [Local subagents](https://geminicli.com/docs/core/subagents/) · [Remote subagents](https://geminicli.com/docs/core/remote-agents/) · [ADK workflows](https://adk.dev/agents/custom-agents/)

**Adopt** typed boundaries now. A remote agent can later use the same work and result envelope as a local agent. Keep remote connections opt-in. Workspace access, secrets and approval rights must remain local decisions.

### LangChain, Deep Agents and LangGraph

LangChain distinguishes supervisor-managed tools, state-driven handoffs, routers that choose one or more specialists, and custom workflows. Deep Agents supports blocking subagents and asynchronous launch, check, update and cancellation. LangGraph allows a deterministic workflow to contain model-driven decisions. [Patterns](https://docs.langchain.com/oss/python/langchain/multi-agent) · [Router](https://docs.langchain.com/oss/python/langchain/multi-agent/router) · [Deep Agents](https://docs.langchain.com/oss/python/deepagents/overview) · [Graph API](https://docs.langchain.com/oss/python/langgraph/graph-api)

**Adopt** explicit steps for work we already know how to sequence. For example, let a model propose a fix, then run the user's chosen checks through Hephaestus and route a failure back to the author.

### Microsoft AutoGen and Agent Framework

The likely source of the remembered **random routing** is AutoGen 0.2. GroupChat offered manual, automatic, random and round-robin speaker selection, plus a custom function. Random selection decides who speaks next. It does not choose the recipient of an already addressed message. [AutoGen 0.2 GroupChat](https://microsoft.github.io/autogen/docs/reference/agentchat/groupchat/) · [Custom speaker selection](https://microsoft.github.io/autogen/0.2/docs/topics/groupchat/customized_speaker_selection/)

Later AutoGen APIs separate model-selected group chat from Swarm. In Swarm, a handoff selects the next speaker in shared conversation history. Core also offers direct messages and publish/subscribe. Microsoft Agent Framework describes sequential, concurrent, handoff, group chat and manager-led Magentic workflows. [Selector group chat](https://microsoft.github.io/autogen/stable/user-guide/agentchat-user-guide/selector-group-chat.html) · [Swarm](https://microsoft.github.io/autogen/stable/user-guide/agentchat-user-guide/swarm.html) · [Core messaging](https://microsoft.github.io/autogen/stable/user-guide/core-user-guide/framework/message-and-communication.html) · [Agent Framework](https://learn.microsoft.com/en-us/agent-framework/workflows/orchestrations/)

**Adopt** reproducible randomized schedules to find order-dependent bugs. Keep private inboxes so a peer can send a three-line finding without everyone receiving the entire tool history.

## Why keep single-agent mode?

A controlled comparison of 180 configurations found coordination useful for decomposable work and costly on sequential tasks. Its four benchmarks cover financial analysis, browsing, planning and tool use. That evidence motivates a coding experiment here. [Kim et al., Towards a Science of Scaling Agent Systems](https://arxiv.org/abs/2512.08296)

A 17 December 2026 preprint compared optimized single- and multi-agent workflows, including SWE-bench Lite. In their tested settings, several stronger models matched team performance when a single context received comparable compute. Some weaker models benefited from fresh contexts. Their models and workloads differ from our Qwen installation. [Ruiz Luyten et al., What Do Additional Agents Buy?](https://arxiv.org/abs/2612.28759)

For our product, the decision metric should be **verified fixes per unit of time and cost**, including the cost of the coordinator. A team can be useful even when it takes longer, for example if independent review catches a regression. The [evaluation plan](agent-teams.md#evaluation) measures both.
