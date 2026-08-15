# Deferred Experiments

Per the design's scope philosophy (docs/design.md 1.7): every capability beyond the v1
cut-line enters as an experiment with a written hypothesis, measured via the replay
runner and metrics events. Nothing below ships until its hypothesis is tested.

| Experiment | Hypothesis stub | Evidence trail |
|---|---|---|
| Todo/plan tool | A planning tool must improve task completion or efficiency enough to justify its permanent context cost. deepagents' evals led them to *remove* it. | reports/deepagents.md |
| Shadow-summary compaction | Appending an audited summary event that shadows a range beats pruning-only on long sessions, and audit-before-accept (openclaw safeguard) prevents lossy summaries from persisting. | reports/deepseek-harness.md, reports/openclaw.md |
| Subagents | Child sessions nesting under a parent in the event log preserve the closed-surface invariant and beat single-context work on parallelizable tasks. | reports/claude-code.md, reports/opencode.md |
| Extension protocol + MCP | One subprocess/RPC contract can serve tools, hooks, and MCP servers without per-surface special cases. | reports/jcode.md, reports/pi.md |
| Skills loading | Claude-compatible SKILL.md with name-only listing adds capability at near-zero context cost. | reports/pi.md, reports/opencode.md |
| Memory | Least-converged subsystem across all 10 studied harnesses (embedding graph vs curated snapshot vs markdown+SQLite retrieval) — needs its own hypothesis before any commitment. | reports/jcode.md, reports/hermes-agent.md, reports/openclaw.md |
| Permission policies | Behind the ToolOrchestrator seam: blast-radius classifier (jcode) and reviewer-model adjudication (codex Guardian, claude-code auto mode) vs the v1 parsed-bash allowlist. | reports/jcode.md, reports/codex.md, reports/claude-code.md |
| TUI | ratatui client replacing the REPL once the protocol is proven. | reports/codex.md |
| Linux sandboxing | Landlock/bwrap backends behind the same sandbox seam, keeping honesty labels accurate per platform. | reports/codex.md, reports/deepseek-harness.md |
| Scored evals | Behavioral eval suite once a hypothesis warrants scoring (deepagents runs 135). | reports/deepagents.md |

(`reports/` refers to the harness-research reports directory one level above this repo.)
