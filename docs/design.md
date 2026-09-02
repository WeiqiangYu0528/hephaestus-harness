# Hephaestus — Design Decisions

A Rust coding-agent CLI built as a learning + research platform. Every decision below was
made deliberately against the evidence in [reports/](reports/README.md) (10 harness
deep-research reports); provenance notes name the harness each idea was taken from — or
argued against.

Status: agreed design, pre-implementation. Decided 2026-08-15.

---

## 1. Identity

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 1.1 | Species | Coding-agent CLI, layered as library (loop/providers) + app (CLI) | pi's layering keeps SDK & future surfaces open |
| 1.2 | Purpose | Learning first, research platform second | Solo project's edge is trying ideas big harnesses can't ship |
| 1.3 | User at v1 | Author only; no compatibility promises | jcode/pi show how far "own itch" goes without that overhead |
| 1.4 | Language | Rust | codex (~134 crates) and jcode (84 crates) are the reference implementations; TS harnesses are idea sources |
| 1.5 | Loop | Own loop, written from scratch | The loop/steering/recovery machinery *is* the learning payload |
| 1.6 | Providers | Interface designed for N; implement Anthropic + generic OpenAI-compatible | Generic endpoint keeps the abstraction honest and unlocks local models; Responses API is a later third dialect |
| 1.7 | Scope | Full extensibility surface, each subsystem built as a swappable experiment with a written hypothesis | Research method: additions must earn their place (deepagents' eval-driven todo removal) |

## 2. Architecture

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 2.1 | State | Event-sourced: append-only event log is the single source of truth; model-visible history is a projection | dsh's surface projection; opencode's persisted-message loop. Resume/fork/undo/replay fall out of one choice; every context experiment becomes "a different projection over the same log" |
| 2.2 | Topology | Core-as-service behind a small versioned protocol from day one; UI is the first client (may share a binary initially) | codex app-server, opencode HTTP API; makes headless research runs trivial |
| 2.3 | Turn model | Overlapped execution: tool calls dispatched as they finish parsing, execution overlapping the stream | codex's `FuturesOrdered`. Raises the bar on event-vocabulary design — events must be order-independent |
| 2.4 | Steering | First-class dual channels: *steer* (inject after current tool batch) vs *follow-up* (only when agent would stop), with drain modes; skipped tool calls always get paired synthetic results | pi's channels + openclaw's synthetic-results rule; broken transcripts poison the log and the cache |
| 2.5 | Permissions | One `ToolOrchestrator`-style choke point (approve → sandbox → run → escalate) with a *swappable policy*; v1 policy = interactive allowlist | codex's centralization; pluggable policy turns the permissions debate into the experiment matrix |
| 2.6 | Sandboxing | OS sandboxing built in, macOS Seatbelt first (Landlock/bwrap later), behind the orchestrator seam; enforcement honesty labels (`full \| partial`, file-effects only) | codex mechanisms + dsh's honesty rule; direct OS access is a reason to be in Rust |
| 2.7 | System prompt & cache | Minimal layered system prompt, frozen at session start; all dynamic content (project instructions, skills, memory) enters as append-only user messages. **Cache-prefix stability is an invariant**, with instrumentation reporting *why* any cache prefix broke | jcode's 34-line prompt + dsh's user-message rule + openclaw's cache instrumentation. The single most convergent finding across all 10 reports |
| 2.8 | Extension backbone | Subprocess/RPC: one versioned protocol for everything external (custom tools, hooks, future plugins); process isolation is the security story | Rust-idiomatic (no jiti); pi's isolation philosophy; build one protocol, not four extension systems |
| 2.9 | Subagents | Child sessions on the event-sourced core (events nest under a parent); **deferred** until the single-agent loop is solid | claude-code/opencode task model; 2.1 + 2.2 keep peer/swarm and process-spawn models expressible later |

## 3. Subsystems

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 3.1 | Log storage | SQLite, single writer in the core service; **closed-surface invariant**: only a small closed set of event types may modify the model-visible surface ("model-visible ⟺ logged", machine-checkable). `jsonl export` for portability | opencode/t3code storage; dsh invariant |
| 3.2 | Compaction | Composite design: shadow summaries (append a summary event that shadows a range — never mutate; dsh) applied in two-tier order (cheap pruning before expensive summarization; opencode) with audit-before-accept (openclaw safeguard). *Amended 2026-09-01, maintainer ruling: **both tiers ship together**, as an escalation — the deferral of the summary tier was a deferral of policy, not of cost, since `ShadowCause::Summary` and `CompactionStrategy::Summarize` were drawn in the same commit as their pruning counterparts and the tier costs no new vocabulary ([compaction.md](design/compaction.md) §0.1, §0.2). The two tiers act on **different targets** — pruning supersedes old tool-result bodies, summarization replaces a head range — which is what makes "cheap first" coherent and is the only order the log's own append checks permit (compaction.md §4.2).* | Shadowing makes failed compaction experiments free |
| 3.3 | Tool catalog | Six tools: `read`, `write`, `edit`, `bash`, `grep`, `glob`. No todo tool (first planned experiment — deepagents' evals cut it), no web (arrives via extension protocol). Tools own their prompt snippets and renderers | pi's tool-owned prompts/renderers keep the core tool-agnostic |
| 3.4 | Oversized output | Evict to file; return head/tail preview + path + token count. Full output stays in the log, shadowed from the model surface (same mechanism as compaction) | deepagents' eviction + jcode's cost-transparency spirit, without the hard refusal |
| 3.5 | Bash policy grammar | Parse commands with tree-sitter-bash (Rust bindings); match allowlist rules against the parsed form, never raw strings | opencode's parser; claude-code's changelog is a graveyard of string-matching bypasses |
| 3.6 | Protocols | Two protocols sharing one type vocabulary: client API (event stream superset: UI concerns, approvals) and extension API (narrower tool/hook contract, **MCP-compatible from the start** so every MCP server is already a plugin) | jcode's versioned harness API; MCP support becomes a property, not a feature |
| 3.7 | UI | Dumb line-based REPL first (proves the protocol), then ratatui TUI. No hand-rolled rendering | pi's hand-rolled TUI was a passion project, not a lesson |
| 3.8 | Project instructions | `AGENTS.md` first, `CLAUDE.md` fallback, pi-style precedence chain | Where the ecosystem landed |
| 3.9 | Interop | Aggressive: Claude Code session importer early (real transcripts to replay against context experiments); Claude-compatible skill reading (3.11) | codex/jcode's compat stance; replay data is a research superpower |
| 3.10 | Measurement | Metrics are events in the same log (tokens, cache hit/miss + break reason, latency, tool counts) + a **replay runner** (re-run a logged session against a modified harness config). Scored evals when a hypothesis warrants | deepagents' harness-under-eval; replay is what makes every other experiment measurable |
| 3.11 | Skills | Read Claude-compatible `SKILL.md` directories, progressive disclosure, name-only listing in context | pi/opencode both chose this; inherits an ecosystem for free |
| 3.12 | Memory | **Deferred** with a written hypothesis stub | Least-converged subsystem in all 10 reports (three harnesses, three different answers) — great later experiment, bad v1 commitment |

## 4. Repo & Conventions

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 4.1 | Config | TOML; precedence global (`~/.config/hephaestus/`) → project (`.hephaestus/`) → CLI flags; `--dump-config` prints the merged effective config | codex's TOML; dsh's dump-config |
| 4.2 | Crates | *Amended 2026-09-01, diffs-plan.md Amendment 5.* Deliberate crate skeleton mirroring the seams: `events`, `core`, `providers`, `tools`, `sandbox`, `protocol`, `server`, `cli` — plus `tui` (the ratatui client, tui-crate.md §2.1), `gateway` (the network edge, gui.md §3.4) and `vcs` (git integration, diffs.md §1.1), each added by a decision record that argued for it. **Eleven.** Dependency graph enforces boundaries (CI check like jcode's), and the count is a consequence of the seams rather than a target — but every addition is a row in `check_boundaries.py` someone had to write on purpose, which is the property this row actually asserts. | Crate boundaries are the architecture's enforcement mechanism |
| 4.3 | Errors | Central error/retry taxonomy from v1 (retry / rotate / fall back / compress / abort); failures and recoveries are typed events; every retry constant cites its motivating incident in a comment | hermes' `FailoverReason` + jcode's incident-annotated budgets |
| 4.4 | Session UX | v1 is linear: new/resume/approve-deny inline in REPL. Branching exists in the log from day one but is exposed only via the replay runner; interactive tree navigation waits for the TUI phase | pi's `/tree` deferred |
| 4.5 | Name / license / visibility | **Hephaestus**; dual MIT/Apache-2.0; public repo, explicitly pre-1.0 with no compatibility promises | Rust convention; pi's stance; public forces documentation hygiene |

## 5. v1 Cut-Line

Ship, roughly in order (1–3 are the critical path; 8 is what makes it a research platform — cut sandboxing before cutting measurement):

1. Event-sourced core (SQLite, closed-surface invariant) behind a versioned client protocol
2. Agent loop with overlapped tool execution + steer/follow-up channels
3. Anthropic provider (OpenAI-compat stub proving the interface)
4. Six tools, oversized-output eviction, ToolOrchestrator seam with parsed-bash allowlist policy
5. macOS Seatbelt sandboxing with honesty labels
6. Frozen minimal system prompt + AGENTS.md/CLAUDE.md chain, cache-break instrumentation
7. REPL client with inline approvals
8. Metrics-as-events + replay runner + Claude Code session importer
9. Compaction, both tiers: retroactive tool-output pruning and audited shadow-summary
   compaction, on a preventive threshold, a reactive `ContextOverflow` recovery, and a manual
   `turn/compact` ([compaction.md](design/compaction.md), 2026-09-01)

## 6. GUI — web client + local daemon (added 2026-08-23)

The decision record lives in [docs/design/gui.md](design/gui.md): 22 decisions covering the web
client, the `gateway` crate that serves it, multi-client attach, and the pre-registered protocol
additions. Three of those decisions amend rulings made above or in the crate specs, and each
amends its spec in the same commit:

| Amends | What changes |
|---|---|
| server-crate.md §10 Q1 ("one client per process → RULED: one") | Reopened on the revisit trigger it named itself: the TUI and the GUI want to watch one live session at once |
| 3.7 ("dumb REPL first, then ratatui TUI") | A third client joins, and it is the *primary* one. 3.7's "no hand-rolled rendering" spirit survives — the GUI is React, not a renderer we wrote |
| 4.4 ("v1 session UX is linear") | Upheld, not amended: sidebar list, one session on screen, no split panes until turns can run concurrently |

---

**Deferred with hypothesis stubs** (each becomes an experiment when it earns its slot):
subagents · extension-protocol activation (incl. MCP) · skills loading · memory · TUI ·
todo tool · swappable permission-policy experiments (blast-radius classifier, reviewer model) ·
Linux sandboxing · scored evals
