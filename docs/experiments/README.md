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
| Linux sandboxing | **Hypothesis:** a Landlock or bwrap backend can enforce the *same* file-write vocabulary (`SandboxPolicy`) behind the same `confine` seam, reporting its own `Enforcement::Partial` caveat set, without changing a single caller.<br>**Measurement:** the Task 5 suite (`crates/sandbox/tests/seatbelt_enforcement.rs`), re-pointed at the Linux backend, must pass tests 1–5 and 7–9 unchanged; test 6's caveat is replaced by whatever the backend's own measured escape is, and `Caveat` gains a variant rather than a footnote.<br>**Known before starting:** Landlock (in the generations codex targets) cannot express network or restricted reads — under this vocabulary that costs nothing, which is a point in favour of the vocabulary; bwrap may be setuid, so `PR_SET_NO_NEW_PRIVS` breaks it and codex re-execs `--apply-seccomp-then-exec` inside the namespace instead of fighting it. | reports/codex.md, reports/deepseek-harness.md |
| Scored evals | Behavioral eval suite once a hypothesis warrants scoring (deepagents runs 135). | reports/deepagents.md |

(`reports/` refers to the harness-research reports directory one level above this repo.)
