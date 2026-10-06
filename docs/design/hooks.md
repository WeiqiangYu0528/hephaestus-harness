# Hooks / the extension API proper — Design Spec

design.md **2.8** ("*Extension backbone — Subprocess/RPC: one versioned protocol for everything
external (custom tools, hooks, future plugins)*") has had two thirds of its scope unbuilt since
the design table was written. [mcp.md](mcp.md) built one third and amended 2.8 to say so:

> *Hooks, 2.8's other half, are **not** built: a hook that rewrites a tool call's arguments in
> place (jcode's `with_updated_hook_input`, claude-code's `updatedInput`) has no MCP shape, so
> hooks will share this transport and need request shapes of their own. That is the trigger for
> the extension API proper.* — `docs/design.md:35`, row 2.8

This is that trigger's spec. It is written to **test** the sentence above rather than to implement
it: §5 rules that hooks need **no** request shapes of their own, and §0.1 pre-registers that as a
falsifiable claim whose failure is the interesting outcome. mcp.md §9.2's prediction is this
document's null hypothesis, not its premise.

Parent decision records: **design.md 2.8** (the row this completes), **3.6** (there is no
Hephaestus extension API today; hooks define the first one), **1.7** (additions earn their place),
**2.5** (the orchestrator owns policy), **2.7** (cache-prefix stability), **2.4** (steer vs.
follow-up, and paired synthetic results), **3.3** (the tool catalog, cited by identity not by
count), **4.1** (config precedence and the state-directory/config-directory split), **4.2** (the
crate list).

Sibling specs, all merged and shipped — each of these is **binding**, not advisory:
[mcp.md](mcp.md) (§1.1 the new-crate argument, §3.2 the child and the timeout, §4.3 JSON in a TOML
codebase, §5.2/§5.3 the honesty-state doctrine, §6.2 fail-closed-to-`Ask`, §6.5 `Policy::remember`,
§7 the sampling refusal, §8 the version-accounting form, §9 the amendment this spec answers);
[compaction.md](compaction.md) (**§8.1 `CompactionHooks`, §8.5 "do not invent a second hook" —
the hardest constraint on this document**);
[subagents.md](subagents.md) (§5.3 the `NoAsk` decorator, §12.1 the `Box<dyn Policy>` contract);
[skills.md](skills.md) (Ruling S12, the inert-body rule that a project-scope hook file collides
with head-on); [tools-crate.md](tools-crate.md) (§1 no policy in `tools`, §5 the operations seam);
[core-crate.md](core-crate.md) (§6 the gate); [events-crate.md](events-crate.md) (§3 the closed
surface, §4 journal events, §8.2 the schema version); [server-crate.md](server-crate.md) (§5 the
envelope, §6.4 the reader/writer split); [diffs.md](diffs.md) (§3 the honesty states — the form).

Evidence base, cited by file and line throughout: **`reports/`** — the ten harness deep-research
reports one directory above this repo — plus the repos themselves. Every corpus citation in §2 was
re-read against the checked-out tree while this document was written.

Status: agreed design, pre-implementation. Decided 2026-09-04. **Six of this document's rulings
are marked "ruled by default, awaiting ratification" (§13.1) — the maintainer is away, the
defaults are taken so the work is not blocked, and each carries the evidence against it as well as
for it.**

---

## 0. What this document decides, and what it does not

| Question | Ruled in |
|---|---|
| Where the hook runner lives in the crate graph, and which boundary rows change | §1 |
| Which lifecycle points exist, what each may do, and which are refused outright | §3 |
| How the gating half composes with `Policy` / `Approver` / `gate` — and why the obvious `Policy` decorator is wrong | §4 |
| Where hook config lives, in what file, in what shape, and which handler kinds run | §5.1 |
| The wire contract: what a hook reads on stdin, what its exit code and stdout mean | §5.2, §5.3 |
| How a tool's name reaches a hook, and why that decides whether interop is real | §5.4 |
| What a failing hook does — at the gate, and away from it | §6 |
| The two new `JournalEvent`s, and how the two clients render them | §7 |
| `SCHEMA_VERSION` / `PROTOCOL_VERSION` / `DB_SCHEMA_VERSION` impact, as deltas | §8 |
| What is excluded, and what each exclusion's trigger is | §3.2 |
| The experiments-README row this item answers | §14 |

**What it does not decide.**

- **Where a compaction hook fires.** [compaction.md](compaction.md) §8.5 already decided that, and
  it is quoted in §3.1 rather than re-argued. This spec implements `CompactionHooks`; it does not
  own the seam.
- **Project-scope hooks.** v1 is **user scope only** (§13.1 Q2). The trust mechanism a project
  scope would need is *named* — codex's per-handler `trusted_hash`, dcode's `hooks_trust.json`,
  pi's `defaultProjectTrust` — and choosing among the three is the trigger, not a follow-up.
- **Plugins, bundles, or a marketplace.** design.md 2.8 lists "future plugins" as a third thing.
  Nothing here builds one, and a hook is not one.
- **Argument rewriting (`updatedInput`).** Parsed, logged, warned, **not honored** (§7.2, §13.1
  Q5). Its absence is a pre-registered *result* about mcp.md §9.2's claim, not a deferral.
- **Hephaestus as an MCP server.** mcp.md §13 Q9, still open, still a different problem.

### 0.1 The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. `docs/experiments/README.md`'s **Hooks + extension API** row carries a stub, not a
hypothesis; §14 replaces it with the text below, and this section is that text's argument.

> **Hypothesis, and it can be wrong on either half.**
>
> **Half 1 — the contract.** Every hook point Hephaestus wants can be served by **one** request
> shape — a JSON object on a child process's stdin — and **one** response shape — an exit code
> plus optional structured stdout — i.e. **claude-code's contract, adopted unchanged**, with
> **zero** Hephaestus-specific request shapes, **zero** new wire methods, and **zero** dependency
> on `crates/mcp`. If that holds, mcp.md §9.2's prediction that hooks *"will need request shapes
> of their own"* is **falsified**, and design.md 2.8's "one protocol" stays one.
>
> **Half 2 — the seam.** The whole gating half fits behind the **existing** orchestrator choke
> point as a `ToolHooks` stage inside `orchestrator::gate` — a `core` trait with a `NoToolHooks`
> default, in `TurnControls`/`CompactionHooks`' exact shape — with **zero** change to `Policy`,
> **zero** change to `Approver`, **zero** new `PolicyDecision` arm, **zero** new `SyntheticReason`
> variant, and `GateOutcome::Proceed` still the only signal that licenses dispatch (Global
> Constraint 18 unweakened). Compaction hooks are an **implementation of `CompactionHooks`**
> extending `ServerCompactionHooks`, never a second mechanism (compaction.md §8.5, binding).
>
> **Two costs half 2 did not originally predict, pre-registered here because they were found
> before implementation rather than during it.** (a) The trait needs **eight** methods, not three:
> four of the eleven points (`Notification`, `ApprovalDecided`, `SubagentStart`, `SubagentStop`)
> are minted by `core` through `EventSink` at seams `server` cannot observe, so each needs an
> observer method with no return channel rather than a `dispatch.rs` call site (§4.2). (b) One
> point — `PostToolUse` — **does** need a new line in the turn loop: its `additionalContext` cannot
> be injected where the hook runs, because the step it would land on does not exist yet and the
> slot it would take is claimed unconditionally by `steering::drain_queue` (§4.2.1). Half 2 is
> therefore "no new *mechanism*", not "no new line"; if the write-up finds a third such cost, the
> claim is weaker than stated and the write-up says so.
>
> **Measurement.**
>
> **(1) The census**, pre-registered as **deltas** against whatever the tree carries when this
> lands, never absolutes (§8 has the table and the argument for every zero).
>
> **(2) The interop measurement, which is the actual hypothesis.** A hook written for
> **claude-code** — `claude-code/examples/hooks/bash_command_validator_example.py`, which rewrites
> nothing and blocks with exit 2 — runs under Hephaestus **byte-unmodified** and blocks a `bash`
> call, observed as a `ToolResult { outcome: Synthetic { reason: Denied } }` at the declared slot
> carrying the hook's stderr as the message. **If it needs one edit, half 1 is falsified and the
> edit is the finding.** §5.4 is the ruling this measurement turns on, and it is the ruling this
> spec is least confident about.
>
> **This measurement deliberately excludes plugin-scope hooks, and that exclusion is stated here
> rather than discovered in the write-up.** `bash_command_validator_example.py` is a standalone
> script with no `hooks.json` of its own — the one hook artifact in the whole corpus that neither
> of §3.2's two refusals can touch. Choosing it and stopping there would be this spec answering an
> easier question than the one it asks. It is still the right *first* measurement (it is the only
> corpus artifact that exercises the wire contract end to end, which is what half 1 is about), but
> it is not the whole of it, so:
>
> **(2b) The plugin-scope measurement, whose result is pre-registered as a negative.** Take a real
> shipped file — `claude-code/plugins/hookify/hooks/hooks.json`, four handlers across
> `PreToolUse`, `PostToolUse`, `Stop` and `UserPromptSubmit` — copy it byte-for-byte to
> `$HEPH_STATE_DIR/hooks.json`, and run a turn. **The pre-registered result is "loads, warns, does
> not fire":** the file parses (it is the `{"hooks": {…}}` wrapper this spec adopted), the
> handlers register, and every one of them fails to run because its `command` contains
> `${CLAUDE_PLUGIN_ROOT}`, which §3.2 refuses to interpolate — 13 of 13 shipped commands across
> all five plugin files do. This is an **honest negative pre-registered as such**: it is not a bug
> to be fixed before landing, it is the measured price of "user scope only, no interpolation", and
> the write-up states it as a number (13/13 load, 0/13 fire) beside measurement (2)'s pass. The
> assertion the test makes is on the *warning*, by handler id — so a later build that silently
> started interpolating would fail this test rather than quietly improve.
>
> **(3) The rewrite question, answered by measurement rather than assumption.** `updatedInput` is
> **not implemented**: it is parsed, recorded in `HookSettled`, and warned — dsh's exact
> disposition. The measurement is a census, over the shipped points, of how many hooks a real user
> writes actually need it; the pre-registered prediction is **zero**, and a single real need is
> the trigger for one `JournalEvent` (`ToolArgsRewritten`), not for a second protocol.
>
> **(4) The speculation cost, measured not asserted.** Configuring any `PreToolUse` hook makes
> `speculation_safe` answer `false` (§4.4). The measurement is the existing overlap assertion in
> `crates/core`: with hooks configured, the speculative `read` must be observed **not** to have
> started before the `AssistantMessage` landed — the mirror image of what that test asserts today.
>
> **(5) The honesty states are tests, not paragraphs** (mcp.md §5.3's precedent). A hook binary
> that does not exist, one that times out, one that exits 2 with empty stderr, and one that prints
> invalid JSON on stdout are each a passing test producing a *named* outcome (§6.3).
>
> **Known before starting.** `events::SCHEMA_VERSION` bumps by exactly one, which makes every
> existing local session unresumable — the same cost diffs, todo, skills and MCP each paid, and
> the **fifth** consecutive additive bump relying on the gap mcp.md §13 Q8 counts. **A gate hook
> that fails resolves to `Ask`** — not `Allow`, not `Deny` (§6.1); the corpus majority is
> fail-open and this codebase's own precedents are fail-closed, and `Ask` is the third arm that
> satisfies both, available only because this harness has one. **A project-scope `hooks.json`
> executes code without passing the `ToolOrchestrator` choke point**, which AGENTS.md names as
> *"the one thing the permission design exists to make impossible"* — so v1 ships **user scope
> only** (§13.1 Q2). A `prompt`-type or `agent`-type hook is **refused, not deferred**, on
> mcp.md §7's sampling reasoning verbatim.

**Answered 2026-09-04 (hooks-plan.md Task 14).** Every item above is answered item by item in
`docs/experiments/README.md`'s **Hooks + extension API** row, which §14 replaced in full and whose
result block carries the measurements — including the counts that came out other than predicted,
named as falsified sub-predictions rather than smoothed over, and the one pre-registered *negative*
that was itself falsified before it was fixed (measurement (2b)).

---

## 1. Where the code lives

### 1.1 The ruling

> **Ruling: a new crate, `hephaestus-hooks`, at `crates/hooks`.**
> `ALLOWED["hooks"] = {"events"}`, `EXTERNAL["hooks"] = {"serde", "serde_json"}`,
> `ALLOWED["server"]` gains `"hooks"`, and **no other row changes**. `server` is its only
> internal consumer. design.md 4.2's crate count moves **+1**, read off that cell rather than
> assumed.

mcp.md:131-135 pre-authorized the choice and deferred it explicitly:

> **Why `mcp` and not `extension`.** … **When hooks arrive they get their own module or their own
> crate, argued then.**

Argued now, in four points.

1. **It keeps `std::process::Command` out of `crates/server`'s shipped code.** That name appears
   in `server` today exactly twice, both test-only (`crates/server/src/dispatch.rs`,
   `crates/server/src/mcp_pins.rs`). A hook runner is a process driver; putting it in `server`
   makes the daemon's request-handling crate a process driver, which `vcs` and `mcp` were both
   created to avoid.
2. **It matches the two crates that already do this exact job.** `vcs` drives `git`
   (`ALLOWED["vcs"] = set()`); `mcp` drives child servers (`ALLOWED["mcp"] = {"events"}`). A hook
   runner is the third instance of the same shape, and shipping it as a module would make the
   third instance the odd one.
3. **It makes `check_boundaries.py` police the dependency set on purpose**, which design.md 4.2
   says is *"the property this row actually asserts."*
4. **It gives the fixture hook binaries a home** (`crates/hooks/examples/`), on `crates/mcp`'s
   `examples/fixture_server.rs` precedent.

**The counter-argument, recorded rather than dismissed.** design.md 4.2 also says the crate count
*"is a consequence of the seams rather than a target"*, and one could argue the hook runner is an
implementation detail of `server`'s turn wiring, where `ServerCompactionHooks` and `PinningPolicy`
already live. Twelve → thirteen is a decision record either way, and §13.1 Q6 carries it.

### 1.2 What this crate is not

- **Not a dependency on `crates/mcp`, and not a consumer of its transport.** §5 rules the wire
  contract is subprocess-per-invocation; the three mechanisms worth taking from
  `crates/mcp/src/stdio.rs` are **patterns to copy, not code to import** — exactly as that file
  copied them from `crates/vcs/src/git.rs` and said so in its own module doc:
  the reader-thread-per-pipe deadlock fix (`stdio.rs:13-29`), the hand-rolled `try_wait` poll that
  notices a dead child before the deadline (`stdio.rs:31-38`), and the kill-**and**-reap on expiry
  — *"a leaked zombie is a defect"*. `ALLOWED["hooks"] = {"events"}` makes importing them
  impossible, which is the point.
- **Not a policy.** `crates/hooks` produces a `HookVerdict`; it never decides whether a call runs.
  mcp.md §6.6's one-check rule applies verbatim: a task that adds a refusal path here has built
  the "second, weaker check" tools-crate.md §1 exists to prevent.
- **Not an owner of the compaction hook point.** compaction.md §8.5 owns it (§3.1).
- **Not a `tools` consumer.** It cannot be: `ALLOWED["hooks"] = {"events"}`. The tool-name table
  of §5.4 therefore lives here as static data, and the test proving it *partitions* the real
  catalog lives in `server`, which sees both crates.

### 1.3 Module map

| Module | Contents |
|---|---|
| `lib.rs` | Crate doc (the three copied mechanisms, named with their source), the module declarations and re-exports. **Corrected 2026-09-04 (closure):** this cell said `HookRunner`, and **no such type was ever built** — Task 4 shipped free functions instead (`runner::run`, `runner::spawn_detached`) plus the `DetachedReaper` struct, and `server`'s `ServerToolHooks` is what composes them. A struct that only holds a config and forwards to two functions is a name, not a seam; the citation is repaired rather than the code |
| `config.rs` | `hooks.json`: the object shape, handler triage (§5.1), the load-time warning list |
| `payload.rs` | The eleven stdin payload builders — **the fourth vocabulary, translated at this crate's boundary**, exactly as mcp.md:1123-1128 describes MCP's third one |
| `names.rs` | §5.4's tool-name table, as a `&'static [(&str, &str)]` — no `HashMap` (CLAUDE.md, Determinism) |
| `runner.rs` | Spawn, stdin write, reader threads, `try_wait` poll, kill-and-reap, the detached-observer reaper |
| `verdict.rs` | Exit code + stdout → `HookVerdict`; the `Deny > Ask > Allow` fold, as a pure function |
| `constants.rs` | Every `pub const` with a `PROVENANCE:` comment plus the `include_str!` self-test copied from `crates/mcp/src/constants.rs:148-215` (`every_constant_has_a_provenance_comment`) |
| `examples/` | Six fixture hook binaries, one per outcome (§11) |

---

## 2. Corpus survey

### 2.1 The table

| Harness | Hook points | Invocation | Contract: block / mutate / observe | Config scope | Citations |
|---|---|---|---|---|---|
| **claude-code** | **Nine, per its own schema validator** — `plugins/plugin-dev/skills/hook-development/scripts/validate-hook-schema.sh:41`'s `VALID_EVENTS` is `PreToolUse PostToolUse UserPromptSubmit Stop SubagentStop SessionStart SessionEnd PreCompact Notification`, matching that skill's nine sections and `plugins/plugin-dev/README.md:63`'s own list. The CHANGELOG records **more than twenty others** added over time (`SubagentStart` `:5115`, `PostCompact` `:3774`, `PermissionRequest` `:103`, `WorktreeCreate`/`WorktreeRemove` `:4062`, `TeammateIdle`/`TaskCompleted` `:4061`, …) that the shipped validator does **not** accept — so "~30 events" is the changelog's number and **nine** is the number a portable `hooks.json` can rely on. Both are stated because §3.1's interop claim turns on which one you measure against | **Subprocess per invocation**, JSON on stdin. Three handler kinds: `command` (shell), `args` (exec form), **`prompt`** (LLM-evaluated). Per-handler `timeout`, **in seconds** | Exit 0 allows; **exit 2 blocks, stderr fed to the model**; other = non-blocking error. Or structured stdout `{"hookSpecificOutput": {"permissionDecision": "allow\|deny\|ask", "updatedInput": {…}, "additionalContext": "…"}}`; `continue:false` halts. A hook `ask` **floors** the decision at a prompt. **8-consecutive-block cap on `Stop`** | user / project / local `settings.json`; plugin `hooks/hooks.json` (the `{"hooks": {…}}` wrapper); MDM `managed-settings.json` | `examples/hooks/bash_command_validator_example.py:56-79`; `plugins/plugin-dev/skills/hook-development/SKILL.md`; `plugins/security-guidance/hooks/security_reminder_hook.py:2047-2071, 2175-2186`; `plugins/hookify/core/rule_engine.py:74-76, 226-228`; `CHANGELOG.md:2276` |
| **codex** | **Exactly 12**, claude-code-compatible names | Two handler kinds: `command`, **and `mcp_tool`** — a call on an already-connected MCP server whose text output is *"interpreted using ordinary command-hook output semantics"* | Exit 2 blocks. stdout JSON may `deny`/`ask`/rewrite `updatedInput`/append `additionalContext`. **`permissionDecision:"allow"` is explicitly unsupported and fails open.** Competing rewrites resolved by *completion order* | `hooks.json` in a config layer, or a `[hooks]` table in that layer's `config.toml`. Per-handler trust identity `{source}:{event}:{group}:{handler}` + `trusted_hash`; `HookTrustStatus = Managed \| Untrusted \| Trusted \| Modified` | `codex-rs/hooks/src/lib.rs:22-52`; `hooks/src/mcp.rs:7-24`; `hooks/src/events/pre_tool_use.rs:142-166`; `config/src/hook_config.rs:159-196`; `protocol/src/protocol.rs:1612-1619`; `core/src/tools/registry.rs:146, 609` |
| **jcode** | **Six**: `turn_start`, `turn_end`, `session_start`, `session_end`, `pre_tool`, `post_tool` | Subprocess; command line parsed shell-style and **executed directly, no shell**. Observers spawned **detached, fire-and-forget**; only `pre_tool` is awaited. Metadata in `JCODE_HOOK_*` env vars | `pre_tool` only: exit 0 allows, **exit 2 blocks with stderr (≤2000 chars) fed to the model**, *"anything else fails open"*. **No mutation of any kind.** First Block wins | `[hooks]` in `~/.jcode/config.toml`; `JCODE_HOOKS_DISABLED=1` always exported as a recursion guard | `jcode/docs/HOOKS.md:18, 76`; `crates/jcode-base/src/hooks.rs:263-380`; `crates/jcode-config-types/src/lib.rs:879, 891` (**`pre_tool_timeout_ms: 5000`**) |
| **opencode** | ~25 plugin hooks incl. `tool.execute.before`/`.after`, `permission.ask`, `tool.definition` | **In-process JS/TS module**, dynamically imported | **Mutate-the-output-object**: `(input, output) => Promise<void>`. `tool.execute.before` mutates `output.args`. **No timeout, no isolation, no fail-open/fail-closed distinction** | `plugin: [...]` in config; `.opencode/plugin(s)` auto-discovery | `packages/plugin/src/index.ts:220-335`; `packages/opencode/src/session/tools.ts:104-127` |
| **openclaw** | **42 compile-time-asserted typed events**, plus a second `HOOK.md` operator-hook system | In-process TypeScript from `extensions/`, with a fixed origin precedence | Decision handlers run sequentially by descending priority; observers in parallel. **Per-hook failure policy**: `before_tool_call` is **fail-closed at 15 s**; `gateway_stop` fails open at 5 s | bundled / global / workspace / config, trust differing by origin | `src/plugins/hook-types.ts:100-187`; `src/plugins/hooks.ts:170-193`; `src/plugins/hook-runner-global.ts:42-50` |
| **deepseek-harness (dsh)** | Hooks are **bridges**: `hooks-claude-code` maps 7 of ~30 CC events, `hooks-codex` 5 of 10. The native surface is Cordis waterfalls | Subprocess through the shared `dsh-shell` executor. **Only `command` runs; `http`, `mcp_tool`, `prompt`, `agent` are skipped with a warning** | Exit 2 blocks; **any other exit is a non-blocking failure**. **`deny > ask > allow` most-restrictive fold, order-independent**; first `continue:false` is sticky. **`updatedInput` is parsed, logged and warned — and deliberately NOT honored** | whatever scope the bridge is pointed at | `packages/hooks/hook-protocol/README.md`; `hooks-claude-code/README.md:58-64, 174-180` |
| **deepagents / dcode** | **Hooks v2**, 12 events split client-owned / server-owned | Subprocess: shell command, or `argv` for direct exec, JSON on stdin | Exit 2 denies; stdout JSON injects `additionalContext` or a `permissionDecision`. **"Precedence decides whose answer wins, not who runs"** — all matching handlers run | user / project / plugin. **Project hooks require workspace trust in `~/.deepagents/.state/hooks_trust.json`; headless needs `--trust-project-hooks`** | `reports/deepagents.md:87, 91` |
| **pi** | 11 harness `HookName`s; ~36 shipped extension events | **In-process TypeScript loaded with jiti** — the mechanism design.md 2.8's provenance cell refuses by name | `tool_call` returns `{ block?, reason?, terminate? }`; **argument mutation is `event.input` mutated in place** | `~/.pi/agent/extensions/`, `.pi/extensions/` — **trust-gated, `defaultProjectTrust: "ask"`, decisions in `~/.pi/agent/trust.json`** | `packages/coding-agent/src/core/extensions/types.ts:1125-1134` |
| **hermes-agent** | 6 plugin lifecycle hooks, plus shell hooks | In-process Python plugins | Signature-inspected callbacks | user dir / project dir / entry points; shell hooks gated by `~/.hermes/shell-hooks-allowlist.json` | `reports/hermes-agent.md:47, 85` |
| **t3code** | **None.** `hook.*` are provider-runtime events observing *another* harness's hooks | n/a | Observe-only | n/a | `reports/t3code.md:99` |

### 2.2 Six things the corpus agrees on

1. **Subprocess + JSON-on-stdin + exit-code-2-blocks is the interoperable standard.** claude-code,
   codex, jcode, dsh (both bridges) and dcode all implement it. codex adopted claude-code's *event
   names* wholesale; dsh built two bridges rather than a native format. Inventing a
   Hephaestus-shaped hook wire would be the mistake mcp.md:617-625 argued against for `.mcp.json`.
2. **Everyone who has a real gate puts hooks *at* it, not beside it.** dsh maps `PreToolUse` onto
   its existing `tools/pre-execute` waterfall; codex runs hooks inside `ToolRegistry::execute`;
   jcode's is inside `Registry::execute`. Nobody built a second orchestrator — the same finding
   mcp.md:798-801 recorded for MCP.
3. **Most-restrictive fold, `deny > ask > allow`, is the composition rule** (dsh, explicitly;
   openclaw by priority order; jcode's first-Block-wins as the degenerate case).
4. **Fail-open is the majority for the gate, and it is argued rather than assumed** — jcode:
   *"a broken policy script should degrade to 'no policy' rather than brick every session."*
   **openclaw is the counterexample and it is per-hook**, which is the precedent for §6's split.
5. **Argument rewriting is real but contested — 2 of 8.** codex and claude-code ship it; dsh built
   the bridge and declined to forward it; pi and opencode achieve it by in-process object mutation,
   which a subprocess design cannot have; jcode does not have it.
6. **Trust is a first-class subsystem wherever project-scope hooks exist.** codex hashes each
   handler; dcode persists `hooks_trust.json`; pi's `defaultProjectTrust: "ask"`; claude-code
   requires workspace trust for agent-frontmatter hooks. **No harness ships project hooks
   untrusted by default** — which is §13.1 Q2's whole argument.

### 2.3 The one piece of evidence that decides the mechanism

**codex built both mechanisms, side by side, in one crate**, and the shape of what it built is the
answer to the row's question. `HookHandlerConfig` (`codex-rs/config/src/hook_config.rs:159-196`)
has a `command` variant *and* an `mcp_tool` variant, and the MCP one is defined as executing
*"already-connected MCP tools on behalf of hooks"* whose output is *"text that is interpreted
using ordinary command-hook output semantics"* (`codex-rs/hooks/src/mcp.rs:18-24`).

**The MCP path is a handler kind, not a replacement for the contract.** The contract stayed
exit-code-and-stdout in both cases. That is the empirical answer to the experiments row's question
*"whether the request shapes hooks need can be added to the existing envelope without a second
contract"*: the one harness that tried found it did not need to add any, because an MCP
`tools/call` already carries a JSON blob in and a text blob out.

---

## 3. The hook points

### 3.1 The eleven, and what each may do

Every point below sits on a seam that **already exists** in the event vocabulary. **Ten of the
eleven** required no new event, no new lane, and no new place in the loop for anything but the hook
call itself — which is half 2 of §0.1's hypothesis stated as a table.

**The eleventh is `PostToolUse`, and its exception is stated here rather than buried.** Its
*invocation* sits on an existing seam (the batch drain); its *injection* does not — there is no
existing place in the loop that can append a `UserMessage` for a step that has not opened yet, and
§4.2.1 rules that the injection moves to `turn.rs`'s step boundary and says exactly why. That is
still no new event and no new lane, but it **is** one new line in the loop, and half 2's write-up
must count it. The first draft of this table claimed no point needed one; that claim was wrong for
this row and the correction is the finding.

| Point | The seam it sits on | Where | May block? | May inject context? | Awaited? |
|---|---|---|---|---|---|
| **`PreToolUse`** | Between `ToolCallDispatched` and the `ToolResult` | `crates/core/src/orchestrator.rs`, inside `gate`, immediately after `policy.decide` (`orchestrator.rs:63`) — `ToolHooks::pre_tool_use` (§4.2) | **Yes — to `Ask` or to `Deny` only. Never to `Allow`** (§4.2) | No | Yes |
| **`PostToolUse`** | After the paired `ToolResult` | **Two places, and they are different files.** The hook *runs* in `crates/core/src/step.rs`'s batch drain (`ToolHooks::post_tool_use`); its `additionalContext` is *injected* one file over, at `crates/core/src/turn.rs`'s step boundary (§4.2's deferred-injection ruling) | **No.** It observes a completed, logged fact | **Yes** — one `UserMessage { origin: Synthetic }` on the **next step that actually opens**, at `next_prelude_slot` computed live, **after** that step's own steer/follow-up drain. Never "at the following step" guessed from inside the drain (§4.2) | Yes |
| **`UserPromptSubmit`** | Before `TurnStarted { trigger: UserInput }` | `crates/server/src/dispatch.rs::dispatch_submit_turn`, before the `Agent` is built | **Yes** — refuse the turn. **Ruled at implementation (2026-09-04, Task 10) and recorded as a seventh §13.1 default awaiting ratification:** this cell said only "may block", and the fold has two blocking shapes. **No approver is reachable at this point** — the `Agent`, and with it `ChannelApprover`, does not exist yet — so `Ask` has nobody to ask. Both `Ask` and `Deny` therefore fold to the **same** outcome, a turn refusal carried by the existing `ErrorData::Storage`; **no new `ErrorData` variant**, which is what kept §8's `ErrorData::VARIANTS` **+0** true against the one point that could have broken it. The alternative — minting an `ApprovalId` with no turn to attach it to — was not taken | **Yes** — as a `PreludeInjection { origin: Synthetic }`, beside the skills ones already pushed there | Yes |
| **`SessionStart`** | After `SessionStarted`, after the one `Preamble` is authored | `crates/server/src/dispatch.rs`, `session/create` and `session/resume` | **No** | **No — and structurally cannot** (§3.2) | Yes (bounded), but its output is discarded except for the log |
| **`Stop`** | At the point `run_turn` decides the turn is `Completed` | `crates/core/src/turn.rs:576`, immediately before the `has_pending_follow_up()` check | **Yes, and only in the shape the loop already has**: a block **enqueues a follow-up** through `SteeringQueues::enqueue` (`steering.rs:69-96`), and the outer loop reopens the *same* turn (design.md 2.4, CLAUDE.md's loop section). No new mechanism, no new event. **Gap 2 below records what that costs in attribution** | via the follow-up's own text | Yes |
| **`PostCompact`** | After `CompactionCompleted` | `crates/core/src/compaction.rs:1260` — **through `CompactionHooks::after`, as a third body inside `ServerCompactionHooks::after` (`crates/server/src/dispatch.rs:3596`)**. Reached only from `compaction::pass`'s turn-scoped call site; **Gap 1 below records the path that is not reached** | **No** | Yes, through the existing `first_free_slot` threading | Yes |
| **`Notification`** | `ApprovalRequested` | `crates/core/src/orchestrator.rs:75`, inside `gate`, immediately after that append — `ToolHooks::on_approval_requested` (§4.2) | **No** | **No** | **No — detached** |
| **`ApprovalDecided`** | `ApprovalDecided` | `crates/core/src/orchestrator.rs:89`, inside `gate`, immediately after that append — `ToolHooks::on_approval_decided` (§4.2) | **No** | **No** | **No — detached** |
| **`SessionEnd`** | `SessionEnded` | `crates/server/src/dispatch.rs`, `session/close` | **No** | **No** | **No — detached** |
| **`SubagentStart`** | `ChildSpawned` (`crates/events/src/journal.rs:259`) | `crates/core/src/dispatch.rs::run_delegated`, step 2 of its own five-step doc — **not** `crates/server/src/delegate.rs`, which mints the child and appends nothing: *"nothing else appends to the PARENT's log between here and `core::dispatch::run_delegated`'s own `sink.append(ChildSpawned)`"* (`crates/server/src/delegate.rs:207-209`). `ToolHooks::on_subagent_start` (§4.2) | **No for v1** | **No** | **No — detached** |
| **`SubagentStop`** | `ChildSettled` (`crates/events/src/journal.rs:266`) | same function, step 4 — `ToolHooks::on_subagent_stop` | **No for v1** | **No** | **No — detached** |

**Every point sits inside `core` or inside `server`, and the "Where" column says which.** Four of
the eleven were originally written against the wrong file, and the corrections above are the
review's, kept rather than smoothed: `Notification`/`ApprovalDecided` are minted by `core` through
`EventSink` and `dispatch.rs` never observes them, so they are `ToolHooks` methods reached from
`gate`, not `server`-side dispatches; `ChildSpawned`/`ChildSettled` are `core::dispatch`'s appends,
not `server::delegate`'s; and `PostToolUse`'s injection cannot happen where the hook runs.

**Fix pass (2026-09-04), `SessionEnd` row.** The implementation of `session/close`
(`crates/server/src/dispatch.rs`'s `Request::CloseSession` arm) originally called
`close_session` — which durably seals the log — **before** dispatching the `SessionEnd` hook, so
the hook's own `HookInvoked`/`HookSettled` append was refused by `StoreError::SessionClosed` and
silently dropped: a configured `SessionEnd` handler could never leave a readable record. The arm
now dispatches `SessionEnd` first and seals second, so both events land, for the same handler,
strictly before the `SessionEnded` mint that closes the log (`crates/server/tests/hooks.rs`'s
`session_end_hook_appends_before_close_session_seals_the_log`). Nothing about the row above
changes: `SessionEnd` is still fire-and-forget on the child process (§6.2) — only the two
synchronous `sink.append` calls that were racing the seal move earlier.

**Four of these eleven names are not claude-code hook events, and all four divergences are
recorded rather than glossed.** The corpus's own closed list is its schema validator,
`claude-code/plugins/plugin-dev/skills/hook-development/scripts/validate-hook-schema.sh:41`:

> `VALID_EVENTS=("PreToolUse" "PostToolUse" "UserPromptSubmit" "Stop" "SubagentStop" "SessionStart" "SessionEnd" "PreCompact" "Notification")`

Nine names, matching that skill's own nine sections. Measured against it:

- **`Notification` is claude-code's own name** for a point that fires when the harness wants a
  human's attention; here the only such moment is `ApprovalRequested`, so that is what it carries.
  **On the list.**
- **`ApprovalDecided` has no claude-code counterpart.** claude-code splits `PermissionRequest` /
  `PermissionDenied` (`CHANGELOG.md:103, 2367`); Hephaestus has one `ApprovalDecided` journal event
  carrying the decision, so the point is named after the event rather than after a foreign
  vocabulary. **Not on the list.**
- **`PostCompact` is a real claude-code event** (`CHANGELOG.md:3774`, *"Added `PostCompact` hook
  that fires after compaction completes"*) that the corpus's own validator does not accept. **Not
  on the list** — so a `hooks.json` written for claude-code and validated by claude-code's own
  script cannot name it.
- **`SubagentStart` is a real claude-code event** (`CHANGELOG.md:5115`) the validator likewise
  rejects. **Not on the list.**
- **`PreCompact` is on the list and Hephaestus does not have it** (§13.1 Q4 declines it). The one
  compaction event a portable `hooks.json` can name is the one this spec refuses; the one it
  cannot name is the one this spec ships.

**That is the honest shape of the interop claim for this table**: a hooks.json written elsewhere
has no handler for three of these eleven points, and may carry a handler for one point that never
fires. It costs nothing at load — an unknown event key is warned and skipped (§5.1) — but it is
four names of divergence, not two, and §0.1's write-up must say four.

**Two recorded gaps in this table, each with its trigger.**

**Gap 1 — `PostCompact` never fires on a manual `turn/compact`.** `dispatch_compact`
(`crates/server/src/dispatch.rs:3090`) runs the pass on `hephaestus_core::NoHooks`
(`dispatch.rs:3171`) by compaction.md §8.1's own written ruling, quoted in that function's doc:
*"Uses `NoHooks`, not `ServerCompactionHooks`: compaction.md §8.1's ownership ruling wires the
hook into `dispatch_submit_turn`'s turn-scoped `Agent` only — a manual compact outside any turn
fires no post-pass extension today"* (`dispatch.rs:3087-3089`). So `PostCompact` fires on the
preventive, in-turn pass and on nothing else. **This spec does not change that**, because changing
it means wiring a second `ServerCompactionHooks` into an idle, turn-less code path — which is
compaction.md §8.1's ownership question, not this spec's. *Trigger: a user or a subsystem that
wants a post-pass extension on the manual path, which is an amendment to compaction.md §8.1 owned
by that spec, not a task in this plan.*

**Gap 2 — a `Stop` block's text is attributed to a human.** `SteeringQueues::enqueue` →
`has_pending_follow_up()` (`turn.rs:576`) → `drain_follow_up` (`turn.rs:533`) is the mechanism, and
it composes correctly — but `drain_follow_up` stamps `UserOrigin::FollowUp` (`steering.rs:136`),
whose doc reads *"A follow-up the human sent after a turn completed."* Harness-generated hook text
therefore arrives attributed to a human keystroke. §8's `UserOrigin` **+0** row is still
numerically right, and no variant is added — adding one would be a sixth-surface-variant question
(§8.1) for a labelling problem. *Trigger: a second harness-generated writer of the follow-up
channel, at which point `UserOrigin` gains one arm for both of them at once and the two callers
share the cost. One caller does not earn a variant (design.md 1.7).* Recorded here because the
`Stop` row's "via the follow-up's own text" cell is otherwise read as free.

> **The trigger fired 2026-09-21, and the answer it produced is the OPPOSITE of what this gap
> predicted — recorded rather than smoothed over.** The second harness-generated writer of the
> follow-up channel arrived exactly as this paragraph anticipated: a detached subagent's
> settlement, delivered into the parent as a follow-up
> ([concurrent-turns.md](concurrent-turns.md) §6.3, concurrent-turns-plan.md Task 8), through
> **both** of that section's delivery paths — a `SteerChannel::FollowUp` steer into a live parent
> turn, and a `TurnTrigger::FollowUp` wake-up turn for an idle one. So there are two callers now,
> and by this gap's own arithmetic `UserOrigin` should have gained an arm and the two should have
> shared the cost.
>
> **It did not, and the reason is worth more than the prediction was.** The variant would have
> labelled *provenance* — "the harness wrote this, not a human" — and `UserOrigin::Synthetic`
> already means exactly that, while `FollowUp` labels a *channel*. §6.3 first ruled `Synthetic`
> for the wake-up turn and then reversed itself at implementation: `core::turn::origin_for_trigger`
> offers no seam to override a turn's content origin, path (a)'s steer produces `FollowUp`
> regardless, and forcing the two halves of one return path to disagree about their own origin
> would have been worse than either label. **Both halves converge on `FollowUp`, and the docstring
> is amended instead of the enum** — which is the same repair this gap named as the alternative it
> declined. §8's `UserOrigin` **+0** row is still numerically right, for a better reason than
> "one caller does not earn a variant": two callers arrived and the variant still would not have
> been the right shape.
>
> **What is OWED, and it is why this gap is not closed:** the replacement docstring is written in
> concurrent-turns.md §6.3 and **has not landed in the code**.
> `crates/events/src/surface.rs`'s `UserOrigin::FollowUp` still reads *"A follow-up the human sent
> after a turn completed."* verbatim — concurrent-turns-plan.md's Global Constraint 13 made its
> Task 6 the only task licensed to open `crates/events/src/`, and that task did not make the edit.
> **So this gap's complaint is still literally true of the tree, and now for two writers instead of
> one.** Trigger, narrowed to a one-line change: the next commit that opens
> `crates/events/src/surface.rs` for any reason.

**`PostCompact` is not this document's decision to make**, and that is the load-bearing sentence
of this section. compaction.md §8.5 (`docs/design/compaction.md:1340-1345`) is binding:

> **When the extension protocol activates, its compaction hooks must be an *implementation* of
> `CompactionHooks`, out of process — not a second, parallel hook mechanism.** design.md 2.8's
> whole ruling is "build one protocol, not four extension systems"; the in-process seam defined
> here is the shape the out-of-process one wraps.

and compaction.md:1198-1200 is equally binding on *how*:

> **Later pipelines EXTEND that struct; they do not replace it and they do not add a second one.**
> … A sibling plan that finds itself writing a *new* implementor of `CompactionHooks` has missed
> this ruling.

> **Ruling: `PostCompact` is a third body appended to `ServerCompactionHooks::after`
> (the struct at `crates/server/src/dispatch.rs:3541`, its `after` at `:3596`), after todo's
> re-injection and skills' catalog re-append, threading `first_free_slot` through exactly as they
> do. No new implementor of `CompactionHooks` is written by this spec, and `crates/hooks` never
> names that trait.**
>
> **And `PostCompact` carries no `trigger` field.** `CompactionHooks::after`'s whole input is
> `outcome`, `at`, `first_free_slot` (`crates/core/src/compaction.rs:1018-1029`), and
> `CompactionOutcome::Compacted` (`compaction.rs:626-638`) carries `strategy`, `range`, `shadows`,
> `tokens_before`, `tokens_after` — **no trigger discriminator**. The trigger lives in
> `PassRequest`, which `after` never sees. Adding it would be a `core` change to a trait §3.1's
> own ruling forbids this spec from touching. See §5.2 for the payload consequence and §3.2 for
> the interop row it earns.

### 3.2 Deliberately excluded, with reasons and triggers

Following mcp.md §7's table form. **A "Refused" row is not a queue position.**

| Excluded | Peer that has it | Status | Why not, here — and what would change it |
|---|---|---|---|
| A hook that adds, renames, or re-describes a tool | opencode `tool.definition`, pi `registerTool` | **Refused** | `AGENTS.md`'s "No model-facing string in `tools` is a runtime value" rule (added 2026-09-03, mcp.md §2.2(c)) forbids it outright. A tool whose advertised text varies per run breaks design.md 2.7 silently, with no test to catch it |
| `SessionStart` contributing to the `Preamble` | claude-code (`reloadSkills`, `CLAUDE_ENV_FILE`) | **Refused** | design.md 2.7's cache-prefix invariant: exactly one `Preamble` per session, authored at session start, enforced structurally by the one-`Preamble`-per-log check. Hook-injected context enters as an append-only user message or not at all |
| `prompt`- and `agent`-type handlers (LLM-evaluated) | claude-code, codex | **Refused** | mcp.md §7's sampling reasoning, verbatim: *"It lets a configured third party spend the user's provider budget through a path `Policy::decide` cannot model: there is no `PolicyDecision` shape for 'a tool call that issues a model request', and the token accounting would land in a session's metrics attributed to nothing."* A `prompt` handler is that, with the third party being a checked-in file. Refused with the same reason at the same weight |
| `updatedInput` (argument rewriting) | claude-code, codex | **Parsed, logged, warned, not honored** | §7.2. This is the *measurement*, not a gap (§13.1 Q5) |
| `mcp_tool` handler kind | codex | **Deferred, trigger named** | It is the one place where hooks and MCP genuinely touch, and §2.3 shows it is a delivery detail rather than a contract. Trigger: a user with a hook they want to write as an MCP tool call, i.e. a real second handler kind wanted by a real person — not by symmetry |
| `http` handler kind | dsh (skips it) | **Warned and skipped** | dsh's exact disposition. It is in the file format and is not implemented, and saying so at load is cheaper than pretending the key is unknown |
| `PreCompact` / `CompactionHooks::before` | claude-code, opencode | **Declined for v1, trigger named — and it is the one compaction event a portable `hooks.json` can name** (§3.1) | compaction.md:1163-1168 deferred the `before` half *with* its trigger — *"`before` lands the day a subsystem actually wants the range before it disappears"* — **and also wrote the rule that declines it**: *"A trait method with **zero** consumers is exactly what design.md 1.7 refuses."* A `PreCompact` hook nobody has written is zero consumers wearing a costume (§13.1 Q4). Trigger: a written `PreCompact` handler, or the evicted-content archive compaction.md §12 Q6 names |
| `PermissionRequest` as a point distinct from `PreToolUse` | claude-code, codex, dcode | **Refused** | `orchestrator::gate` has exactly one `Ask` path. Two hook points on one seam is the "per-surface special case" the experiments row exists to avoid |
| `MessageDisplay`, `StatusLine`, `CwdChanged`, `FileChanged`, `WorktreeCreate` | claude-code | **Refused** | Client concerns. There is no event for any of them and inventing one is a UI decision this spec has no standing to take |
| Project-scope `hooks.json` | codex, dcode, pi, claude-code — all trust-gated | **Deferred, trigger named** | §13.1 Q2. Trigger: choosing among codex's `trusted_hash`, dcode's `hooks_trust.json` and pi's `defaultProjectTrust`, which is a maintainer decision with a written argument, not a scheduling one |
| Regex matchers | claude-code (`"Write\|Edit"`), codex | **Partially supported; the rest warned** | Exact name, `*`, and `\|`-separated alternation of exact names are matched (§5.1). Anything else is loaded, never matches, and is named once at load. A regex crate is a new external dependency `EXTERNAL["hooks"]` forbids. Trigger: a real hooks.json needing a real regex |
| `${CLAUDE_PLUGIN_ROOT}` / `$CLAUDE_PROJECT_DIR` interpolation in `command` | claude-code | **Refused for v1 — and this is the largest interop gap in the spec, measured** | There are no plugins, and `cwd` is on stdin. ~~A `command` containing `${…}` is loaded, never rewritten, and warned once at load naming the unsupported variable — rather than silently executing a literal `${…}` path.~~ **Fix pass (2026-09-04): the handler is refused — not registered — not merely warned.** A real binary resolved off `$PATH` (`bash`, `python3`, …) still spawns against the literal, un-interpolated `${…}` text, and a script that exits nonzero because the path does not exist reads as `Deny` exactly like one that deliberately blocked — for `UserPromptSubmit` that silently refuses the whole turn (`crates/server/tests/hooks.rs`'s Task 12 interop test, which found this the hard way and now pins the fix: `hookify_hooks_json_wired_into_a_real_turn_runs_because_the_refused_handlers_never_registered`). So a `command` containing `${…}` now loses its handler at load, the same as a shell-metacharacter refusal: the notice (handler id, variable name) is the only trace it leaves; it can neither spawn nor deny anything. **The measurement, over claude-code's five shipped `plugins/*/hooks/hooks.json`: `${CLAUDE_PLUGIN_ROOT}` appears in 13 of 13 `type:"command"` strings** — every one, in `explanatory-output-style`, `hookify`, `learning-output-style`, `ralph-wiggum` and `security-guidance`. So under this loader **100% of claude-code's shipped plugin hooks load, warn, are refused, and never fire.** That is what "user scope only" costs when the corpus's real hook population is plugin-scope, and §0.1's measurement (2b) pre-registers it as a result rather than leaving it as prose. Trigger: plugin scope, which is §13.1 Q2's project-scope trust question arriving under a second name — a plugin root is a checked-in directory |
| Shell execution of `command` | claude-code (`type: "command"` is a shell string) | **Refused; argv split shell-style, executed directly** | jcode's rule. `/bin/sh -c` on a user string is a second, unparsed execution path beside the `bash` tool, whose entire policy design is *parse the tree, never match the string* (design.md 3.5). A `command` containing `\|`, `>`, `&&`, `;` or `$(` is **refused at load with a named line**, not silently mis-split and not silently shelled. **Measured, and it is cheaper than it looks: 0 of 13 shipped `type:"command"` strings in claude-code's five `plugins/*/hooks/hooks.json` contain any of those five metacharacters.** This spec originally billed this as its largest interop gap; the measurement says it is close to free, and the billing moved to the `${CLAUDE_PLUGIN_ROOT}` row above. What the splitter must get right instead is **quote removal**: 6 of those 13 embed double quotes for space-safe paths (`security-guidance/hooks/hooks.json:9, 20, 30, 39, 47, 62`, all of the form `bash "${…}/sg-python.sh" "${…}/hook.py"`), so a splitter that refuses metacharacters but hands `"…"` through with its quotes attached breaks every one of them |
| `JCODE_HOOK_*`-style environment metadata | jcode | **Refused** | Two channels for one payload is two things to keep in sync. stdin JSON is the one channel; the env is scrubbed (§5.5) |
| `continueOnBlock`, `async` handlers, `additionalContextLimit` | claude-code, codex | **Deferred** | Each is a refinement of a contract v1 has not yet run once. Trigger: a measurement showing the plain contract is insufficient |
| Blocking `SubagentStart`/`SubagentStop` | claude-code | **Deferred, trigger named** | A child already cannot ask a human (subagents.md §5.3's `NoAsk`, `Ask → Deny`). A blocking child hook would need its own ruling about what "block" even means one level down. Trigger: subagents.md §13 Q1's lift of the `NoAsk` constraint |
| A `hook/list` protocol method | — (by analogy to `skill/list`) | **Declined, trigger named** | `skill/list` exists because a human *invokes* a skill from a composer; nobody invokes a hook. Trigger: a client that wants to render hook status, which is mcp.md §13 Q4's question about what `Capability` is, arriving a second time |

---

## 4. The seam: `ToolHooks` inside `gate`

### 4.1 Why the obvious answer — a `Policy` decorator — is wrong

`Policy` is deliberately kept wrappable (mcp-plan.md Global Constraint 25: *"`Policy` stays
`Box<dyn Policy>`-shaped and wrappable"*) and subagents already ships a decorator,
`NoAsk(Box<dyn Policy>)` (subagents.md §5.3). A `HookPolicy(Box<dyn Policy>)` whose `decide` folds
hook verdicts into the inner decision would need **zero** change to `gate` and would inherit
`NoAsk` composition for free. It is the shape this codebase has already blessed twice.

**It is wrong, and the reason is a binding invariant with no test that would catch the violation.**
`crates/core/src/step.rs:241-243` calls `policy.decide` **bare, mid-stream, on the speculative
path**, before the `AssistantMessage` has landed:

```rust
if !invalidated
    && speculation_safe(&call.name)
    && matches!(policy.decide(&call, tool_ctx.cwd), PolicyDecision::Allow)
```

A `HookPolicy` there spawns hook child processes for a call that `ToolBatchInvalidated` may void.
CLAUDE.md:180-182: *"**Speculation safety.** Only the side-effect-free tools (`read`, `grep`,
`glob`) may start before the `AssistantMessage` lands. A voided batch (`ToolBatchInvalidated`)
must never have already mutated the world."* **A hook subprocess is a world-mutation** — that is
the entire reason people write hooks. So a `Policy`-decorator design breaks speculation safety
silently: nothing in the type system objects, and the existing overlap tests pass.

***Amended 2026-09-20 — the scope of this refusal, measured rather than argued***
([permission-modes.md](permission-modes.md) §4.1, §0.2; permission-modes-plan.md Amendment 4).
**This section's refusal is about EFFECTS, not about the decorator shape**, and a later item took
the shape on exactly that reading and was right to. `permission-modes.md` §4.1 argues that the
sentence above turns entirely on *"a hook subprocess is a world-mutation"* — `step.rs`'s bare
speculative `policy.decide` is fatal for a decorator that spawns a child process and **free** for
one that reads an enum — and ships `ModePolicy(PermissionMode, Box<dyn Policy>)` beside `NoAsk`
with a purity constraint (no IO, no process, no clock) as the whole of what makes the difference.
**The measurement went the decorator's way and the numbers are worth keeping beside this
paragraph**: `ModePolicy` cost **0** forced call-site lines in `crates/core`, **0** changes to
`Policy`, `Approver`, `PolicyDecision`, `gate`, `speculation_safe` and `run_step` — against the
**44** forced lines across four signatures this spec's own §8 records — and its purity is pinned by
a test proving zero FS/exec calls on a denied decision, not by review. So the two rulings stand
together rather than one superseding the other: **a `Policy` decorator is the right seam for a pure
narrowing and the wrong seam for anything that touches the world**, and that is the rule to cite,
not "decorators are wrong."

### 4.2 The ruling

> **Ruling: a `core`-defined `ToolHooks` trait with a `NoToolHooks` no-op default, wired by a
> separate `Agent::set_tool_hooks` setter — `TurnControls`/`CompactionHooks`' exact shape — and a
> single new *decision* stage inside `orchestrator::gate`, between `policy.decide` and the
> existing `Ask` branch, plus **four observer-only calls at seams that already append**.
> `Policy` and `Approver` are unchanged.**
>
> **The four observers exist because `dispatch.rs` cannot reach these points.** `ApprovalRequested`
> and `ApprovalDecided` are minted by `core` through `EventSink`, inside `gate`
> (`orchestrator.rs:75`, `:89`); `ChildSpawned` and `ChildSettled` are minted by
> `core::dispatch::run_delegated` (`crates/core/src/dispatch.rs:124, 126`, the function's own
> five-step doc). `server` never observes any of the four. An observer method takes `&mut self` and
> returns `Result<(), SinkError>`; it may spawn a detached child and append its own
> `HookInvoked`/`HookSettled`, and it **cannot** change any decision — there is no return channel
> for one, which is the type-level restatement of §3.1's "May block? No" for those rows.

```rust
/// What a `PreToolUse` hook batch may do to a `PolicyDecision`. There is deliberately no
/// `ToAllow` variant: a hook may make a call MORE restricted and may never license one
/// (Global Constraint 18). The narrow-only rule is a property of this type, not of the
/// function that consumes it — the same reason `sandbox::Enforcement` is a return value
/// rather than a convention.
pub enum HookNarrowing {
    /// No hook had an opinion, or none was configured.
    Unchanged,
    /// Floor the decision at a prompt. claude-code's "a hook `ask` floors the decision",
    /// expressed in the arm this codebase already has.
    ToAsk { summary: String },
    /// Refuse the call. `reason` reaches the model in the paired `Synthetic` `ToolResult`.
    ToDeny { reason: String },
}

pub trait ToolHooks {
    /// The `PreToolUse` batch. Appends its own `HookInvoked`/`HookSettled` pairs.
    ///
    /// No `turn` parameter: `StepId` IS `{ turn: TurnId, step: u32 }`
    /// (`crates/events/src/ids.rs:157-163`), and `gate` already receives `step: StepId`, so
    /// `step.turn` is the turn. A separate `turn` argument would be a second copy of a fact the
    /// first argument already carries, and two copies of one fact is a thing to keep in sync.
    fn pre_tool_use(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        call: &ToolCallRef, cwd: &Path, step: StepId,
    ) -> Result<HookNarrowing, SinkError>;

    /// The `PostToolUse` batch, after the paired `ToolResult` has landed. **Appends nothing to
    /// the surface**: it returns the handlers' `additionalContext`, and `turn.rs` injects it at
    /// the next step boundary (the deferred-injection ruling below). Its own
    /// `HookInvoked`/`HookSettled` pairs are appended here, where the hook actually ran.
    fn post_tool_use(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        call: &ToolCallRef, outcome: &ToolOutcome, at: StepId,
    ) -> Result<Vec<ContentBlock>, SinkError>;

    /// The `Stop` batch, at the point `run_turn` decides the turn is `Completed`
    /// (`crates/core/src/turn.rs:576`, immediately before `has_pending_follow_up()`). A block
    /// enqueues a follow-up through the EXISTING `SteeringQueues::enqueue`; see §3.1 Gap 2 for
    /// what that costs in attribution.
    fn stop(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        turn: TurnId, stop_hook_active: bool,
    ) -> Result<Option<Vec<ContentBlock>>, SinkError>;

    // ---- observers. No return channel for a decision, by construction (§3.1). ----

    /// `Notification`. Called from `gate` immediately after the `ApprovalRequested` append
    /// (`orchestrator.rs:75`), detached and not awaited (§6.2).
    fn on_approval_requested(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        call: &ToolCallRef, summary: &str, step: StepId,
    ) -> Result<(), SinkError>;

    /// `ApprovalDecided`. Called from `gate` immediately after the `ApprovalDecided` append
    /// (`orchestrator.rs:89`), detached.
    fn on_approval_decided(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        call: &ToolCallRef, decision: ApprovalDecision, step: StepId,
    ) -> Result<(), SinkError>;

    /// `SubagentStart`. Called from `core::dispatch::run_delegated` immediately after its
    /// `ChildSpawned` append (step 2 of that function's own doc), detached.
    fn on_subagent_start(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        child: &SessionId, call: &ToolCallId, step: StepId,
    ) -> Result<(), SinkError>;

    /// `SubagentStop`. Called from `core::dispatch::run_delegated` immediately after its
    /// `ChildSettled` append (step 4), detached.
    fn on_subagent_stop(
        &mut self, sink: &mut dyn EventSink, clock: &dyn Clock,
        child: &SessionId, outcome: &ChildOutcome, step: StepId,
    ) -> Result<(), SinkError>;

    /// Whether any `PreToolUse` handler is configured. `false` for `NoToolHooks`, and the one
    /// thing `step.rs`'s speculative branch consults (§4.4).
    fn gates_pre_tool_use(&self) -> bool;
}
```

`NoToolHooks` implements every method as a no-op: `Unchanged`, an empty `Vec`, `None`, `Ok(())`,
`false`. There are **no defaulted trait methods** — Global Constraint 17's reasoning applied to a
trait rather than a match: an implementor that forgets `on_subagent_stop` must be a compile error,
not a silent no-op that looks like a configured hook that never fires.

`gate` gains one parameter and one stage:

```rust
let decision = policy.decide(call, cwd);
let decision = match hooks.pre_tool_use(sink, clock, call, cwd, step)? {
    HookNarrowing::Unchanged => decision,
    HookNarrowing::ToAsk { summary } => match decision {
        PolicyDecision::Allow => PolicyDecision::Ask { summary },
        other => other,                      // Ask stays Ask; Deny absorbs
    },
    HookNarrowing::ToDeny { reason } => PolicyDecision::Deny { reason },
};
match decision {
    // … the existing arms, byte-for-byte unchanged …
```

**One line of the existing code does change, and saying "byte-for-byte unchanged" about the whole
match would be false.** `orchestrator.rs:63` today is `match policy.decide(call, cwd) {` — an
expression match with no binding. The scrutinee becomes the `decision` local above. **The arms are
untouched; the scrutinee line is not**, and the plan's task text says the same rather than
promising a zero-line diff it cannot deliver.

**A recorded loss on the `other => other` path.** When `policy.decide` already returned
`Ask { summary }` and a hook answers `ask` with its own summary, the fold keeps the policy's
summary and drops the hook's. The *decision* is right — `Ask` is `Ask`, and the lattice is
order-independent — but the human is shown the policy's sentence rather than the hook's reason,
which on this one path makes the hook invisible in the approval prompt. v1 accepts that rather
than concatenating two summaries into one prompt string, and the hook's own reason is still in
`HookSettled.stderr_summary` in the log. *Trigger: a second writer of that summary — i.e. any
future stage that also wants to explain an `Ask` — at which point the prompt gains a structured
list of reasons instead of one string, and both callers pay for it once.*

Four properties fall out, and each is a test rather than a claim:

- **Global Constraint 18 is literally unweakened.** `orchestrator.rs:10-15`'s sentence *"There is
  no third path, and no branch in this function starts a tool"* stays true; `GateOutcome::Proceed`
  is still the only licence; and no hook path can produce `Allow` because `HookNarrowing` has no
  variant that means it.
- **Result pairing is unchanged.** A hook-denied call gets exactly one
  `ToolResult { outcome: Synthetic { reason: Denied, message } }` at its declared slot, appended by
  `gate`'s **existing** `deny()` helper (`orchestrator.rs:143-161`). **No new `SyntheticReason`
  variant** — `Denied` already reads *"A human or policy denied the call"*
  (`crates/events/src/surface.rs:292-293`), and a hook acting through this seam **is** a policy.
- **The `Approver` is not the seam, deliberately.** An `Approver` stage sees only calls the
  `Policy` already routed to `Ask`, so a hook there could never block an allowlisted `cat`. Hooks
  belong on the policy side of the gate and the human belongs on the approver side.
- **`NoAsk` composition is untouched.** A child's `Policy` is still the parent's wrapped in `NoAsk`
  (subagents.md §5.3, §12.1 contract 2); hooks are a *separate* stage, so a hook `ToAsk` inside a
  child becomes `Ask` and then meets `DenyingApprover` — fail-closed, which is the correct reading
  and is recorded in §10 rather than discovered.

### 4.2.1 Where `PostToolUse`'s `additionalContext` actually lands

This spec's first draft said the context lands *"at the following step, `first_free_slot`-threaded
exactly as `CompactionHooks::after` does."* **That is not implementable, and the reason is worth
writing down here rather than discovering it in hooks-plan.md's Task 6.**

The compaction threading works because `after` is called from `compaction::pass` at the turn
loop's one step-boundary seam (`crates/core/src/turn.rs:493-496`), *before* the next step exists,
with `first_free_slot` computed live off the post-pass projection —
`next_prelude_slot(&post, at)`, `crates/core/src/compaction.rs:1259`. At `post_tool_use` time,
inside `run_step`'s batch drain, step N+1 does **not** exist yet, so there is no projection to
compute a free slot against and no `at` to hand a hook.

And the slot it would have to guess is already taken. `steering::drain_queue`
(`crates/core/src/steering.rs:160-203`) — the shared body behind `drain_steer` and
`drain_follow_up` — numbers unconditionally from zero:

```rust
let mut seqs = Vec::with_capacity(count * 2);
for slot in 0..count {
```

despite that same function's own doc comment one line above claiming *"each becoming a
`UserMessage` at the next free slot in `step`'s prelude"* (`steering.rs:158`). `turn.rs`'s module
doc states the consequence as an invariant: *"A step's prelude is drained from exactly one of the
three sources … never more than one: [`drain_steer`] and [`drain_follow_up`] both number their
`UserMessage`s from slot 0, so draining two sources into the same step would collide on slot 0"*
(`turn.rs:49-53`; the arm it collides with is `AppendError::KeyOccupied`,
`crates/events/src/log.rs:523`, which that module doc calls `DuplicateSlot`). A hook writing
Prelude slot 0 at step N+1 is exactly the fourth source that comment says cannot exist.

> **Ruling: `post_tool_use` appends no `UserMessage`. It returns the handlers' `additionalContext`
> as `Vec<ContentBlock>`; `run_step` accumulates them onto `StepOutcome`; and `turn.rs` injects
> them at its own step boundary — on the next step that actually opens, **after** that step's
> `injections`/`drain_steer`/`drain_follow_up` have run, at `next_prelude_slot(&ctx, step)`
> computed live. That is `CompactionHooks::after`'s existing mechanism reached from the one place
> in the loop where it works, rather than imitated from a place where it does not.**

Three consequences, each recorded rather than inferred:

- **`next_prelude_slot` becomes `pub(crate)`** in `crates/core/src/compaction.rs` (it is a private
  `fn` today, `:1118`). One visibility change, registered in §8's `crates/core` row.
- **`StepOutcome` gains one field** (`hook_context: Vec<ContentBlock>`), which is a struct-literal
  exhaustiveness cost inside `crates/core` only — `StepOutcome` is constructed in exactly one place
  (`run_step`'s own return) and matched nowhere exhaustively.
- **A `PostToolUse` hook on a turn's last step never reaches the model, and that is a recorded
  gap.** If the turn ends before another step opens, the accumulated context is dropped: its
  `HookSettled` is already in the log with `decision: Context`, so the log is honest, but the text
  is not injected. Injecting it anyway would mean either appending to a step that never runs (an
  orphan the projection would render) or reopening the turn — and reopening a turn is `Stop`'s
  mechanism, which is a different point with a different ruling. *Trigger: a measured count of
  dropped contexts, which `HookSettled` already makes countable without a script — the same shape
  §0.1(3) uses for `updated_input_ignored`.*

`Policy::remember` (`crates/core/src/policy.rs:28-42`) is the precedent for where the write-side
work lives: *"read-side policy in `core`, write-side persistence in `server`."* Hooks follow it
exactly — the trait and the fold are `core`'s, and the process spawning is not.

### 4.3 The fold

> **Ruling: `Deny > Ask > Allow`, order-independent (dsh's rule,
> `packages/hooks/hook-protocol/README.md`), over **every** matched handler — none is
> short-circuited.**

- **All matched handlers run, even after a `deny`.** dcode's rule, in its words: *"Precedence
  decides whose answer wins, not who runs."* Short-circuiting would make one hook's side effects
  (a log line, a desktop notification) depend on another hook's verdict, which is the least
  predictable thing a hook system can do. The cost is latency, and it is priced in §0.1(4).
- **Order decides text, not outcome.** The fold is associative and commutative, so the *decision*
  does not depend on order; the **first** `deny` in declaration order supplies the reason and the
  **first** `ask` supplies the summary, so the rendered string is deterministic.
- **Declaration order is a `Vec` derived from a `BTreeMap` walk**, never a `HashMap` (CLAUDE.md,
  Determinism). With user scope as the only scope in v1, that is file order.
- **`continue: false` is sticky and folds to `ToDeny`**, dsh's rule. It halts nothing else in v1:
  there is no "halt the session" shape in this codebase, and inventing one is a loop change.
- **`permissionDecision: "allow"` is honored as `Unchanged`, never as `Allow`.** codex reaches the
  identical conclusion from the identical constraint — *"`permissionDecision:"allow"` is
  explicitly unsupported and fails open"* — and here the reason is Global Constraint 18 rather
  than caution.

### 4.4 Speculation

> **Ruling (by default, awaiting ratification — §13.1 Q1): configuring **any** `PreToolUse`
> handler makes `speculation_safe` answer `false`, for every tool. The signature becomes
> `speculation_safe(tool_name: &str, hooks: &dyn ToolHooks) -> bool`.**

The hole this closes is real and silent. A speculatively-started call **skips `gate` entirely** —
`step.rs:363-369` says so in its own comment (the `if !started_ids.contains(&call.id)` it guards is
`:362`, and the `gate` call it precedes is `:370`) — so a hook wired into `gate` never sees a
`read`/`grep`/`glob` that started early. A user's hook that blocks `read` on `.env` (claude-code's
own documented example) would be bypassed with no error, no log line, and no test that fails.

The two alternatives were both rejected, and the reasons are the argument:

- **Wrap `Policy` so the speculative `decide` also consults hooks** — that is §4.1's design, and it
  breaks speculation safety.
- **Keep speculation and accept the hole with a written warning** — a permission mechanism whose
  documented failure mode is "sometimes it does not run" is not a permission mechanism.

**The signature change is deliberate, not incidental.** Passing `hooks` in means a call site that
forgets the check cannot compile, which is the same reason `sandbox::confine` returns an
`Enforcement` rather than logging one.

**The cost is about forty-four forced lines, not one, and the count is the prediction.** The first
draft of this section predicted *"one forced fixture line in `speculation_safe_is_false_for_task`"*
(`crates/core/src/step.rs:3086`). That test is real and does take a line, but it is one of **four**
compounding call-site sets, counted off the tree at `6eb3caa`:

| Signature that changes | Call sites | Where |
|---|---|---|
| `speculation_safe(&str)` → `(&str, &dyn ToolHooks)` | **3** | `step.rs:242` (the speculative branch), `step.rs:1281`, `step.rs:3086` |
| `gate(...)` gains `hooks: &mut dyn ToolHooks` | **11** | `step.rs:370`; `orchestrator.rs:281, 308, 349, 384, 413, 449, 484` (its own tests); `eviction.rs:1291`; `crates/core/tests/mcp_remember.rs:121, 171` |
| `run_step(...)` gains `hooks: &mut dyn ToolHooks` — forced, because `gate` is called *from* `run_step` | **29** | `turn.rs:627`, plus **28** in `step.rs`'s own `#[cfg(test)] mod tests` |
| `run_delegated(...)` gains it — forced, because `on_subagent_*` fire there (§4.2) | **1** | `step.rs:430` |

**≈44 lines, of which ≈41 are test fixtures**, all inside `crates/core` plus one integration-test
file. That is the number §8's row registers and the closure task re-counts. **Re-counted off the
landed diff (Task 5, `83ac122`, 2026-09-04): 3 + 11 + 29 + 1 = 44 — every one of the four
sub-counts exact, not merely the total.** The ≈ was doing no work. This is precisely the
class of sub-prediction this project records rather than smooths over — the first draft's "one"
understated the blast radius by a factor of forty, and the correction is the finding, not the
embarrassment.

**And it is a performance regression paid by everyone who configures one hook.** That is why it is
Q1 and not a footnote.

---

## 5. The wire contract

**This section is half 1 of the hypothesis.** Every ruling in it is "adopt claude-code's, unchanged",
and every place it cannot is named as an interop gap with a trigger — because those are the
findings, and a spec that hid them would answer the experiments row dishonestly.

### 5.1 Configuration

> **Ruling (by default, awaiting ratification — §13.1 Q3): one file,
> `$HEPH_STATE_DIR/hooks.json` (default `~/.hephaestus/hooks.json`), in claude-code's exact
> object shape. User scope only. Only `"type": "command"` is honored.**

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          { "type": "command",
            "command": "python3 /Users/me/hooks/bash_command_validator_example.py",
            "timeout": 5 }
        ]
      }
    ],
    "Stop": [
      { "matcher": "*",
        "hooks": [ { "type": "command", "command": "/Users/me/hooks/tests-must-pass.sh" } ] }
    ]
  }
}
```

- **JSON, not TOML, in a TOML codebase** — mcp.md §4.3's argument at the same weight: the format is
  not ours to choose, because the file's whole value is that it already exists. design.md 4.1's
  *"Format uniformity loses to interoperability exactly once, for exactly this file"* is now
  **twice, for exactly these two files**, and §12's amendment says so rather than letting the
  sentence quietly become false.
- **`$HEPH_STATE_DIR`, not `~/.config/hephaestus/`** — a file naming which third-party processes
  may run is daemon-read machine state, and it belongs beside `gateway`'s registry and
  `mcp-approvals.json`. skills.md §3.1's argument for why user-*authored* content lives elsewhere
  cuts the other way here: this file is read by the daemon on every turn, and the daemon's
  permission discipline (`0700` on the state dir, mcp.md §6.4) is what protects it.
- **The wrapper shape, not `settings.json`'s direct shape.** claude-code has both; the
  `{"hooks": {…}}` wrapper is the one its plugin format uses and is self-describing. A file whose
  top level is a bare `{"PreToolUse": …}` is **rejected at load with a message naming the wrapper**
  — never silently reinterpreted. Recorded interop gap; trigger is a user pasting a `settings.json`
  fragment, which the error message anticipates by name.
- **`timeout` is in seconds**, claude-code's unit — not jcode's milliseconds — because the unit
  travels with the file. The *default* is jcode's, converted: `HOOK_TIMEOUT_DEFAULT = 5_000 ms`,
  `PROVENANCE: jcode's pre_tool_timeout_ms default (jcode/crates/jcode-config-types/src/lib.rs:891,
  jcode/docs/HOOKS.md:18)`. A named peer default is provenance; five seconds chosen by feel is not
  (CLAUDE.md, "Constants cite provenance").
- **Matchers**: `"*"`, an empty string, or a missing key match every tool; an exact name matches
  that tool; `"A|B"` matches either. Any other regex metacharacter makes the matcher **never
  match**, named once at load. §3.2 has the trigger.
- **Handler triage**, dsh's exact disposition (`hooks-claude-code/README.md:58-64`):

| `"type"` | v1 |
|---|---|
| `"command"` | **Honored.** The only kind that runs |
| `"prompt"`, `"agent"` | **Refused at load, named in the message** — mcp.md §7's sampling reasoning (§3.2) |
| `"http"`, `"mcp_tool"`, anything else | **Warned and skipped**, dsh's rule: the key is recognised, the reason is printed once, the session continues |

- **`command` is split shell-style and executed directly, with no shell** (jcode's rule). A
  `command` containing `|`, `>`, `&&`, `;` or `$(` is **refused at load**, deliberately: a shelled
  user string is a second unparsed execution path beside the tool whose entire policy design is
  "parse, never string-match". **Measured against the corpus this costs almost nothing — 0 of 13
  shipped `type:"command"` strings in claude-code's five `plugins/*/hooks/hooks.json` contain any
  of the five** — so §3.2 no longer bills this as the spec's largest interop gap; the
  `${CLAUDE_PLUGIN_ROOT}` row is, at 13 of 13.
- **The splitter must do quote removal, and that is the part that gets subtly wrong.** 6 of those
  13 shipped commands embed double quotes for space-safe paths
  (`plugins/security-guidance/hooks/hooks.json:9, 20, 30, 39, 47, 62`), e.g.
  `bash "${CLAUDE_PLUGIN_ROOT}/hooks/sg-python.sh" "${CLAUDE_PLUGIN_ROOT}/hooks/handler.py"`. A
  splitter that refuses metacharacters but hands `"…"` through with its quotes attached passes
  `"/path with spaces/x.sh"` — quotes included — as `argv[1]`, and every one of those six breaks
  with a file-not-found the user cannot read. So the ~thirty hand-written lines hooks-plan.md's
  Global Constraint 3 budgets cover **three** jobs, not two: split on unquoted whitespace, honor `'`/`"` grouping, **and strip
  the grouping quotes**. Its test table carries a quoted-path case for each of the six shapes
  above.
- **Unknown keys are ignored, and that is a ruling rather than a parser accident.** claude-code's
  own shipped files carry keys this spec does not model: a top-level `description` in **5 of 5**,
  and per-handler `if`, `asyncRewake`, `rewakeMessage` and `rewakeSummary`
  (`plugins/security-guidance/hooks/hooks.json:35-55`). A file carrying them **loads**, and each
  distinct unknown key is named once at load with the sentence "recognised, not implemented" —
  never a parse error, because the whole value of adopting this format is that files written
  elsewhere already work. The three refusals above (`prompt`/`agent` handlers, shell
  metacharacters, the settings-shaped wrapper) stay refusals precisely because they are *not*
  unknown keys: each is a key this spec understands and declines.
- **A `hooks.json` that exists but does not parse is a hard stop at load**, exactly as a broken
  `./hephaestus.toml` or `.mcp.json` is (`crates/cli/src/config.rs:16-25`). A **missing** file is
  never an error. No `ErrorData` variant is added: this is a startup failure, not a wire error
  (§8).

### 5.2 What a hook reads on stdin

One JSON object, written to the child's stdin, which is then closed. Field names are **adopted
from claude-code verbatim**, read off its own shipped hooks rather than off documentation:
`session_id`, `cwd`, `hook_event_name`, `tool_name`, `tool_input`, `tool_response` — see
`plugins/security-guidance/hooks/security_reminder_hook.py:2047, 913` and
`examples/hooks/bash_command_validator_example.py:64-69`.

Common to every point:

```json
{ "session_id": "…", "cwd": "/abs/path", "hook_event_name": "PreToolUse" }
```

| Point | Additional fields |
|---|---|
| `PreToolUse` | `tool_name` (§5.4), `tool_input` (the call's `args`, verbatim) |
| `PostToolUse` | `tool_name`, `tool_input`, `tool_response` |
| `UserPromptSubmit` | `prompt`, **and `user_prompt` with the same value** — see below |
| `SessionStart` | `source`: `"create"` \| `"resume"` |
| `Stop` | `stop_hook_active` (true while a previous `Stop` block is still being worked off) |
| `PostCompact` | **None.** See below — `trigger` is not derivable and is not sent |
| `Notification` | `message` (the approval summary) |
| `ApprovalDecided` | `tool_name`, `decision` |
| `SessionEnd` | `reason` |
| `SubagentStart` / `SubagentStop` | `child_session_id`, and for `SubagentStop`, `outcome` |

**`PostCompact` sends no `trigger`, and that is a ruling with a cost.** claude-code's own
`PreCompact` payload carries a trigger discriminator, and this spec's first draft copied it as
`"threshold" | "overflow" | "manual"`. It is **underivable at the hook's own call site**:
`CompactionHooks::after` receives `outcome`, `at`, `first_free_slot` and nothing else
(`crates/core/src/compaction.rs:1018-1029`), and `CompactionOutcome::Compacted`
(`compaction.rs:626-638`) carries `strategy`, `range`, `shadows`, `tokens_before`, `tokens_after`
— no trigger. The trigger lives in `PassRequest`, which `after` never sees. Adding it means adding
a field to `CompactionOutcome`, which is a `core` change §3.1 forbids this spec from making and
§8 does not register. **And one of the three values would be unreachable anyway**: `"manual"`
cannot occur, because the manual path runs on `NoHooks` (§3.1 Gap 1). So the field is dropped
rather than sent with a guessed value. *Recorded interop gap; trigger: `CompactionOutcome` gaining
a trigger discriminator for some other reason, at which point this field costs one line.*

**`PostToolUse` sends `tool_response`, not `tool_result`, and the corpus disagrees with itself
here too.** `plugins/plugin-dev/skills/hook-development/SKILL.md:316` documents
`tool_name, tool_input, tool_result` for `PreToolUse`/`PostToolUse`, while every shipped hook that
actually reads the field reads `tool_response`
(`plugins/security-guidance/hooks/security_reminder_hook.py`). v1 sends `tool_response` — the one
the running code uses — and does **not** duplicate it, because unlike `prompt`/`user_prompt` below
there is no second reader in the corpus to serve. Named here because it is the same class of
corpus self-disagreement the duplicate key below pays for, and a reader who finds only one of the
two treatments would reasonably wonder why.

**Two fields claude-code sends that Hephaestus does not, named rather than omitted silently:**
`transcript_path` (there is no transcript file — the log is SQLite, and handing a hook a path into
the single-writer database would be a correctness hazard, not a convenience) and `permission_mode`
(there are no modes; `Policy` is the seam, and mcp.md §6.2 already ruled that a mode-shaped
concept is not this codebase's vocabulary). A hook that reads either gets `None`/`""` from its own
`.get()`, which is what every hook in the corpus does with a missing key.

**One field is emitted twice, and that is a recorded interop tax rather than a design.**
`UserPromptSubmit`'s field is **`user_prompt`** everywhere in the checked-out corpus, four times:
`plugins/plugin-dev/skills/hook-development/SKILL.md:317`,
`plugins/plugin-dev/skills/hook-development/scripts/test-hook.sh:79`,
`plugins/hookify/README.md:256`, and `plugins/hookify/core/rule_engine.py:226-228` (*not*
`:74-76`, which this spec first cited in error — those lines are the
`permissionDecision: "deny"` shape). **A bare `prompt` is never a stdin key in the corpus at all**;
every `"prompt"` occurrence there is the `type: "prompt"` handler's own prompt *text*. So the
honest statement is narrower than "claude-code's artifacts disagree": the corpus agrees on
`user_prompt`, and `prompt` is what claude-code's *published* hook documentation uses — a source
this spec cannot verify against the tree and therefore does not cite as if it had. v1 emits
**both keys with the same value** anyway: `user_prompt` because the corpus proves hooks read it,
`prompt` because a hook written against the public docs would otherwise silently no-op, and the
duplication costs bytes. Recorded here so it is a decision rather than a hedge; the trigger for
dropping one is claude-code's own convergence.

### 5.3 What a hook answers

**Exit codes**, claude-code's, unchanged:

| Exit | Meaning |
|---|---|
| `0` | No objection. stdout, if it is valid structured JSON, is honored (below); otherwise ignored |
| `2` | **Block.** stderr — trimmed, capped at `HOOK_STDERR_CAP = 2000` bytes (`PROVENANCE: jcode/docs/HOOKS.md:76`) — is the reason, and reaches the model in the `Synthetic` `ToolResult` |
| anything else | A non-blocking failure at an observer; **an `Ask` at the gate** (§6.1) |

**Structured stdout**, claude-code's shape, unchanged:

```json
{ "hookSpecificOutput": { "hookEventName": "PreToolUse",
                          "permissionDecision": "deny",
                          "additionalContext": "…",
                          "updatedInput": { … } },
  "systemMessage": "…",
  "continue": false,
  "stopReason": "…" }
```

**Every key above is cited from the checked-out corpus, and one key the first draft carried is
gone.** `hookSpecificOutput`/`hookEventName`:
`plugins/security-guidance/hooks/security_reminder_hook.py:2175-2177`; `permissionDecision`:
`plugins/hookify/core/rule_engine.py:74-76`; `additionalContext`: `security_reminder_hook.py:2177,
2185`; `updatedInput`: `plugins/plugin-dev/skills/hook-development/SKILL.md:149`; `systemMessage`:
`SKILL.md:151`; `suppressOutput`: `SKILL.md:285`; `continue`: `SKILL.md:284`; `stopReason`:
`CHANGELOG.md:4061`; the `Stop` `decision`/`reason` shape: `SKILL.md:204-208`.

**`permissionDecisionReason` is dropped.** The first draft treated it as claude-code's shape
adopted unchanged, and this document's own preamble claims *"Every corpus citation in §2 was
re-read against the checked-out tree."* It has **zero occurrences** anywhere in
`harness-research/claude-code`, `CHANGELOG.md` included — so it could not be cited from the tree,
and it is not cited from claude-code's published docs either, because this spec's discipline is to
cite what it can re-read. The reason text therefore comes from where §5.3 already provides it:
stderr on exit 2, then `systemMessage`, then a generated sentence naming the handler id. *Trigger:
seeing the key in a real hook's output, which `HookSettled.stderr_summary` will show.*

| Key | v1 |
|---|---|
| `permissionDecision: "deny"` | → `HookNarrowing::ToDeny` |
| `permissionDecision: "ask"` | → `HookNarrowing::ToAsk` |
| `permissionDecision: "allow"` | → `Unchanged`, never `Allow` (§4.3) |
| `decision: "deny"` + `reason` (on `PreToolUse`) | → `HookNarrowing::ToDeny`, `reason` carried verbatim — **and it arrives on stderr, not stdout.** claude-code's own `PreToolUse` teaching examples are three `echo '{"decision": "deny", "reason": "…"}' >&2` lines followed by `exit 2` (`plugins/plugin-dev/skills/hook-development/SKILL.md:442, 456, 462`). Under the exit-code contract alone that JSON blob would reach the model verbatim as the denial message. v1 therefore parses stderr on exit 2: if it is exactly this object, `reason` is the message; otherwise stderr is the message unchanged. One extra parse, and it is what stops the corpus's own documented pattern rendering as `{"decision": "deny", …}` in a transcript |
| `additionalContext` | Honored on `PostToolUse` and `UserPromptSubmit` (§3.1); **ignored with a named `HookSettled` record** on every other point, because those points have no injection site |
| `updatedInput` | **Parsed, recorded (`updated_input_ignored: true`), warned, not honored** (§7.2) |
| `systemMessage` | Recorded in `HookSettled.stderr_summary`'s place when stderr is empty; never model-visible on its own |
| `continue: false` | Folds to `ToDeny` at the gate, sticky; ignored elsewhere (§4.3) |
| `stopReason` | The documented companion to `continue: false` (`CHANGELOG.md:4061`). Supplies the `ToDeny` reason when `continue: false` is what produced it, ahead of stderr; recorded in `HookSettled.stderr_summary` otherwise |
| `suppressOutput` | Accepted and ignored — there is no transcript echo to suppress |
| `decision: "approve" \| "block"` + `reason` (the `Stop` shape) | Honored **only** on `Stop`, and `block` enqueues a follow-up (§3.1) |

**Invalid JSON on stdout is one of the four honesty states** (§6.3) and is never treated as
"no output": at the gate it resolves to `Ask`.

### 5.4 The tool name, and why the interop claim turns on it

This is the ruling this document is least confident about, and it is stated first because §0.1's
measurement (2) is meaningless without it.

`claude-code/examples/hooks/bash_command_validator_example.py:64-66` reads:

```python
tool_name = input_data.get("tool_name", "")
if tool_name != "Bash":
    sys.exit(0)
```

Hephaestus's tool is named `bash`. **Sent verbatim, that script exits 0 without reading the
command, and the "byte-unmodified blocks a bash call" measurement fails on a capitalization** —
which would be recorded as falsifying half 1 while telling us nothing about whether the *contract*
generalizes. That is the wrong finding to buy.

> **Ruling: `tool_name` on the wire carries claude-code's spelling for every built-in that has a
> claude-code counterpart, through a static table in `crates/hooks/src/names.rs`; every other tool
> passes through under its own name. `matcher` is matched against the **translated** name.**

| Hephaestus | On the wire |
|---|---|
| `read` / `write` / `edit` / `bash` / `grep` / `glob` | `Read` / `Write` / `Edit` / `Bash` / `Grep` / `Glob` |
| `webfetch` (added to `MAPPED` by webfetch-plan.md Task 13, [webfetch.md](webfetch.md) §9.1) | `WebFetch`. claude-code has a counterpart, so its spelling is the honest one. The arguments travel as written, so a claude-code hook that reads `tool_input.url` works unchanged |
| `websearch` (added to `MAPPED` with the tool, [websearch.md](websearch.md), 2026-10-03) | `WebSearch`, for the same reason. `tool_input.query` is claude-code's own field name |
| `todo`, `memory`, `ask_user`, `task`, `mcp_search`, `mcp_call` | unchanged — no claude-code counterpart exists, and inventing one would be a lie about compatibility. `ask_user` is a namesake, not a counterpart (added 2026-10-06, [ask-user.md](ask-user.md)): claude-code's `AskUserQuestion` takes different arguments (ours has `multiple`, theirs `multiSelect`), so a hook written for that tool must not match this one by name |

**This is not a per-surface special case; it is the same move mcp.md already made and named.**
mcp.md:1123-1128: *"MCP's own types … are a **third** vocabulary, translated at `crates/mcp`'s
boundary."* The hook event payload is a **fourth** vocabulary, translated at `crates/hooks`'
boundary, and `names.rs` is that translation. What would be a special case is a translation that
leaked past the boundary — so it does not: `tools` is untouched, the model never sees a translated
name, and `AGENTS.md`'s "no model-facing string in `tools` is a runtime value" rule is not
approached, let alone weakened.

**The table is a partition, not a map with a default.** A test in `server` — the one crate that
sees both `hooks` and `tools` — asserts every entry of `catalog_with(all features)` plus `task` is
in exactly one of `MAPPED` / `PASS_THROUGH`, so a new tool is a compile-or-test failure until
someone buckets it deliberately. That is `web/src/runtime/methods.ts`'s partition trick
(CLAUDE.md's "parity and reach are proven, not asserted" bullet), in Rust.

**Recorded honestly: this makes the interop measurement partly a measurement of this table.** If
half 1 holds, the write-up must say that it holds *given a six-row name table*, and that the table
is a cost the row's hypothesis did not predict. *(Added 2026-10-06: the two rows for `webfetch` and
`websearch` above came later, so `MAPPED` in `crates/hooks/src/names.rs` has eight entries and
`PASS_THROUGH` six. The measurement was made with six.)*

### 5.5 The child's environment

Copied from mcp.md §3.2's ruling (`crates/mcp/src/stdio.rs:40-49`), with its justification
restated because it is **weaker** here and saying so is the point.

> **Ruling: the child's environment is cleared, then set to exactly `PATH`, `HOME`, `LC_ALL=C`,
> `TZ=UTC`, and `HEPH_HOOKS_DISABLED=1`. No `env` table in the config, no interpolation.**

An MCP server is third-party code; a user-scope hook is the user's own. So the security argument is
weaker — but two arguments survive intact: a hook is a script the user may have written a year ago
and forgotten, and handing every such script `ANTHROPIC_API_KEY` by inheritance is a leak with no
upside; and `LC_ALL`/`TZ` pinned to literals is determinism, which is a project invariant rather
than a security posture.

**`HEPH_HOOKS_DISABLED=1` is jcode's recursion guard** (`jcode/docs/HOOKS.md`), adopted by name and
by behaviour: a hook that shells out to `hephaestus` must not re-enter the hook system. `crates/cli`
honors it by loading no hooks at all when it is set.

---

## 6. Failure semantics

### 6.1 The gate fails to `Ask`

> **Ruling: a `PreToolUse` handler that times out, crashes, cannot be spawned, or prints invalid
> JSON resolves to `HookNarrowing::ToAsk`. Not `Allow`, and not `Deny`.**

This is the corpus minority **on purpose**, and it is available only because this harness has a
third arm the harnesses that argued fail-open do not.

- **What the corpus says.** jcode argues fail-open well: *"a broken policy script should degrade to
  'no policy' rather than brick every session. If you need fail-closed semantics, make the hook
  itself robust (it is your trust boundary, not jcode)"* (`jcode/docs/HOOKS.md`). dsh agrees; codex
  fails open on an unsupported decision. **openclaw is the counterexample and it is per-hook**:
  `before_tool_call` is `fail-closed` at 15 s while `gateway_stop` fails open at 5 s
  (`src/plugins/hook-runner-global.ts:42-50`) — which is the precedent that a *split* is normal.
- **What this codebase says**, four times: mcp.md:826 — *"anything the pin store cannot answer →
  `Ask` — **fail-closed to `Ask`, never to `Allow`**"*; `crates/core/src/approver.rs:46-55`'s
  `DenyingApprover`, *"an un-approvable command is denied, never prompted, never run … no 'assume
  yes' branch anywhere"*; server-crate.md:185's *"Two version gates, both fail-closed"*; CLAUDE.md:248's
  30-minute fail-closed approval timeout.
- **`Ask` satisfies both.** It does not brick the session — jcode's objection — and it does not
  silently license a call the user's policy script was meant to inspect. It reuses mcp.md §6.2's
  ruling and its exact phrasing, one subsystem over.

### 6.2 Observers fail open, detached

`Notification`, `ApprovalDecided`, `SessionEnd`, `SubagentStart` and `SubagentStop` are spawned
**detached and never awaited** (jcode's rule for its non-`pre_tool` hooks). Their failure changes
nothing, and their success changes nothing either — they exist for side effects the harness has no
opinion about.

**Four of those five are reached through `ToolHooks`' observer methods, not through `dispatch.rs`**
(§4.2): `Notification` and `ApprovalDecided` from inside `gate`, `SubagentStart` and `SubagentStop`
from inside `core::dispatch::run_delegated`. Only `SessionEnd` is `server`'s own. "Detached" is a
property of what the implementor does with the child, not of where the call site is — the observer
methods return `Result<(), SinkError>` precisely so the *append* of `HookInvoked`/`HookSettled`
is still error-checked while the *process* is not waited on. `HookOutcome::Detached` is the value
that records the difference.

**But a detached child is still reaped.** `DetachedReaper` keeps the `Child` handles in a `Vec` and
`try_wait`s them at every subsequent hook dispatch and at session close, killing anything past
`HOOK_DETACHED_DEADLINE`. mcp.md §3.2's sentence applies unchanged: *"the child is killed **and**
reaped (`wait()`, not merely `kill()`) — a leaked zombie is a defect."* jcode's fire-and-forget
does not reap; this is the one place this spec knowingly does more than the harness it copies, and
the reason is that Hephaestus's daemon outlives a CLI invocation.

`SessionStart` is awaited (it is bounded and cheap, and its `HookSettled` record is worth having
before the first turn) but its output is discarded except for the log, because §3.2 refuses it an
injection site.

### 6.3 The four honesty states, as tests

mcp.md §5.3's doctrine — honesty states are *values*, never errors, and each is a passing test
rather than a paragraph — applied to the four ways a hook goes wrong.

| State | `HookOutcome` | At the gate | At an observer |
|---|---|---|---|
| The binary does not exist | `MissingBinary` | `ToAsk`, summary names the handler id and the missing path | logged, nothing else |
| It runs past its deadline | `TimedOut` | `ToAsk`; child killed **and reaped** | killed and reaped |
| It exits 2 with **empty** stderr | `Exited { code: 2 }`, decision `Deny` | `ToDeny` with a generated reason naming the handler id — never an empty message, because an empty `Synthetic` message is a broken transcript | n/a |
| It prints invalid JSON on stdout | `Exited { code }`, decision `Unparseable` | `ToAsk`, summary names the parse failure | logged, nothing else |

No function in `crates/hooks` returns `Result<_, HookIsBroken>`. `HookOutcome` is the return
channel for absence, misconfiguration, timeout and protocol failure — `sandbox::confine`'s exact
shape, mcp.md §5.2's exact rule.

---

## 7. What the log records

### 7.1 The two `JournalEvent`s

Adopted from dsh's `hook/invoked` / `hook/result` pair **with its rule**: *log-only records (like
`compaction/*`; NOT a SurfaceEventType, carries no surfaceOp)*, paired by handler id.

```rust
/// One hook handler was dispatched. Paired with exactly one `HookSettled` carrying the same
/// `handler`. Appended by `server`'s `ToolHooks`/`CompactionHooks` implementor through the
/// `EventSink` `core` hands it — so the bytes are `server`'s, and four of the eleven call sites
/// are inside `core` (§4.2's observers). Never model-visible.
HookInvoked {
    /// The open turn, when there is one. `None` for exactly `SessionStart` and `SessionEnd`,
    /// which fire outside any turn; `Some` for the other nine points — asserted by a total
    /// match over `HookPoint` with no `_` arm, so a later point must be bucketed deliberately.
    turn: Option<TurnId>,
    point: HookPoint,
    handler: HookHandlerId,
    /// The configured matcher, verbatim, so a log reader can see WHY this handler fired.
    matcher: String,
},

/// What that handler answered. Appended by `server`. Never model-visible.
HookSettled {
    turn: Option<TurnId>,
    point: HookPoint,
    handler: HookHandlerId,
    /// What the process did (§6.3).
    outcome: HookOutcome,
    /// What the harness took from it. The fold (§4.3) is a pure function of these.
    decision: HookDecision,
    /// `None` when the child never exited (missing binary, spawn failure, timeout, detached).
    exit_code: Option<i32>,
    /// stderr, trimmed and capped at `HOOK_STDERR_CAP`. Never model-visible on its own — the
    /// model sees it only inside the `Synthetic` `ToolResult` a `Deny` produces.
    stderr_summary: String,
    /// **§0.1 measurement (3), on the wire.** `true` when the handler printed an
    /// `updatedInput` this build deliberately did not honor (§7.2). Counting these is the
    /// measurement; a field is how it gets counted without anybody writing a script.
    updated_input_ignored: bool,
    duration_ms: u64,
},
```

with, in `events`: `HookPoint` (11 variants, §3.1), `HookOutcome` (`Exited { code }`,
`MissingBinary`, `SpawnFailed`, `TimedOut`, `Detached`), `HookDecision` (`NoOpinion`, `Ask`,
`Deny`, `Context`, `Halt`, `Unparseable`), and `HookHandlerId` — a `#[serde(transparent)]` newtype
over `String`, branded in TypeScript exactly as `McpFingerprint`, `BlobHash` and `ObjectId` are.

**The handler id's shape is codex's, adopted deliberately.** codex's per-handler trust identity is
`{source}:{event}:{group}:{handler}` (`codex-rs/protocol/src/protocol.rs:1612-1619`); here it is
`"user:PreToolUse:0:0"` — scope, event, group index, handler index. It is stable across runs for an
unchanged file, which is exactly the property a trust record needs, so §13.1 Q2's deferred project
scope inherits an identity it does not have to invent.

**Turn-enclosure, stated exactly rather than approximately.** The two events are appended strictly
between `TurnStarted` and `TurnEnded` for the nine in-turn points. For `SessionStart` and
`SessionEnd` no turn is open, so `turn` is `None` — a refinement of the "turn-enclosed" rule
recorded here rather than fudged, and pinned by the total match above.

### 7.2 `updatedInput`: parsed, recorded, warned, not honored

`step.rs:350-360` appends `ToolCallDispatched { call, step, slot, name, args }` **before** `gate`
runs (`:370`). A hook that rewrote `args` inside `gate` would produce a log in which the dispatched
args and the executed args differ, **with no event recording the substitution** — and under
CLAUDE.md's central claim (the model-visible context is a projection over the log; nothing rewrites
history) that is a correctness break, not a feature. Fixing it needs one of:

- **(a)** move the `ToolCallDispatched` append after the gate — which reverses CLAUDE.md:177-179's
  "Overlap vs. causal order" rule and is a change to the loop, not to hooks;
- **(b)** a new `JournalEvent` (`ToolArgsRewritten { call, by, before_digest, after }`) appended
  between dispatch and execution — one variant, and the projection ignores it;
- **(c)** don't ship it, which is dsh's explicit choice.

> **Ruling: (c), with (b) named as its trigger. `updatedInput` is parsed, recorded as
> `HookSettled.updated_input_ignored`, warned once per handler per session, and not honored.**

**Its absence is a pre-registered result, not a deferral** (§13.1 Q5). The experiments row's own
opening argument is that argument rewriting is *why* hooks need request shapes of their own. It is
implemented by **2 of 8** harnesses that have hooks, and the one harness that built a compatibility
bridge for it chose not to forward it. So the cheapest honest way to test the row's claim is to
build everything *except* the operation that supposedly forces a second protocol, and see whether
anything else does. If nothing does, the write-up is: *mcp.md §9.2's structural argument for a
second contract rested on an operation two of eight harnesses implement and this one did not need.*

### 7.3 What the clients render

**`web/`** — the `JournalEvent` total record in `web/src/projection/chat.ts` gains **two** keys, a
`tsc` error until someone names them (CLAUDE.md:290-303), plus two `kinds.ts` census entries:

- `hook_invoked: "hidden"` — the same "logged but not re-rendered" bucket `tool_call_dispatched`,
  `todo_updated`, `skill_indexed` and `skill_expanded` are in, and for the same reason: everything
  it says is said again by its pair.
- `hook_settled: "shown"` — **one row per settled hook, form copied from the `mcp_server_observed`
  row** (`web/src/ui/Transcript.tsx:552-563`): a `META`-class `role="listitem"` div with a
  `data-chat-kind` attribute and a status-tag data attribute — **shipped as `data-hook-decision`,
  carrying the `HookDecision` kind string; this spec left the attribute's name generic and Task 9
  chose it, recorded here so the Playwright spec's selector has a written home** — a first line
  `<handler>: <outcome sentence>` through `sanitize(…, "strict")`, and — only when the hook
  actually changed the outcome (`decision` is `Deny` or `Ask`) — a second `role="alert"` line
  carrying the reason, exactly as `mcpDefinitionChangedText`'s ⚠ line does. Everything a hook
  writes is third-party text reaching a render surface, so mcp-plan.md Constraint 20's sanitizer
  rule applies verbatim and `dangerouslySetInnerHTML` stays banned.

**A Task 7 omission this section's client work caught (2026-09-04).** `HookSettled.duration_ms`
shipped from Task 7 with no `#[ts(type = ...)]`, so `ts-rs` generated it as a bare TypeScript
`bigint` — every other duration on the wire is a branded `number`, and the two by-value web tests
had to write `5n`/`7n` to compile. It was branded `#[ts(type = "number")]` in the Task 13 batch
(`JournalEvent.ts` regenerated, the two literals back to `5`/`7`, `SCHEMA_VERSION` and
`PROTOCOL_VERSION` untouched — a generated-binding change, not a wire change). Recorded as a Task
7 omission found by the web client rather than by the Rust suite, because nothing in `crates/`
can see it.

**`crates/tui`** — predicted **zero lines**. The TUI renders no `McpServerObserved` row today and
ignores `JournalEvent` variants it does not render; this item adds no `Response`, `Capability` or
`ErrorData` variant, which is the mechanism that falsified diffs.md's and skills.md's identical
predictions. If the prediction holds, this is the **third** instance of mcp.md §13 Q10's recorded
web/TUI asymmetry, and §13.2 says so: at three it is a pattern with a name, not an incident.

---

## 8. Version accounting

Following mcp.md §8's table shape and its one-bump-per-commit rule. **Deltas, not absolutes.** The
third column is read off `6eb3caa` for orientation; **no test asserts a derived absolute**, and the
values in it will be re-read off the tree at landing time.

| Constant | Delta | At `6eb3caa` | Derived after | Cost of the bump, and the argument |
|---|---|---|---|---|
| `events::SCHEMA_VERSION` (`crates/events/src/lib.rs:87`) | **+1** | 6 | 7 | Two variants in one commit → one bump. Every existing session refuses `session/resume` with `-32002`. Purely additive, so an older body decodes under the newer types — the **fifth** consecutive additive bump relying on the gap mcp.md §13 Q8 counts, and that streak is now worth stating in the row |
| `JournalEvent::VARIANTS` (`crates/events/src/journal.rs:399`) | **+2** | 34 | 36 | `HookInvoked`, `HookSettled`. `NAMES` gains `"hook_invoked"`, `"hook_settled"` in declaration order |
| `crates/events` — new public types | **+4**, and **+0** to every version constant | — | — | `HookPoint` (11 arms), `HookOutcome` (5), `HookDecision` (6), `HookHandlerId` (§7.1). Registered as a row of their own because they land **before** the two `JournalEvent` variants do (`crates/hooks` names all four from its config module onward, which is what `ALLOWED["hooks"] = {"events"}` is for) and because **adding a type no `JournalEvent` names changes nothing on the wire**: no `SCHEMA_VERSION` bump, no `PROTOCOL_VERSION` bump, no `ts-rs` export until the variants arrive. A row that says "+4 types, +0 constants" is the kind of zero this section exists to make someone state |
| `protocol::PROTOCOL_VERSION` (`crates/protocol/src/lib.rs:177`) | **+1** | 18 | 19 | One bump, not two: the events ride the wire inside `EventBody`, and no method, notification, capability or `ErrorData` variant is added. Exactly MCP's accounting |
| `server::DB_SCHEMA_VERSION` (`crates/server/src/schema.rs:21`) | **+0** | 2 | 2 | Nothing enters SQLite. A hook *trust* record, if §13.1 Q2's project scope ever lands, is a plain file beside `mcp-approvals.json` — the pin store's exact precedent |
| `Request::METHODS` (`crates/protocol/src/request.rs:391`) | **+0** | 22 | 22 | No `hook/list`, declined with its trigger (§3.2) |
| `Response::VARIANTS` (`crates/protocol/src/response.rs:349`) | **+0** | 21 | 21 | Follows from no new method |
| `Capability` arms (`crates/protocol/src/rpc.rs:250`) | **+0** | 12 | 12 | `Capability` gates *methods*; this subsystem adds none. mcp.md §8.2's argument, restated |
| `Notification::METHODS` (`crates/protocol/src/rpc.rs:189`) | **+0** | 3 | 3 | Hook activity reaches clients as `stream/event` carrying the two new `JournalEvent`s, and rehydrates through `log/events` for free — exactly as `McpServerObserved` does |
| `ErrorData::VARIANTS` (`crates/protocol/src/error.rs:239`) | **+0** | 17 | 17 | **Registered explicitly.** The skills row's one unregistered cost was this constant; naming a zero is what stops that recurring. A malformed `hooks.json` is a hard stop at load, like a broken `hephaestus.toml`, not a wire error (§5.1) |
| `SurfaceEvent::VARIANTS` (`crates/events/src/surface.rs:34`) | **+0** | 5 | 5 | The closed surface does not move. `project()` ignores both new variants. `surface_set_is_closed` unchanged, re-asserted in the closure task as diffs and MCP each did |
| `UserOrigin` variants (`crates/events/src/surface.rs:119-135`) | **+0** | **6** | 6 | Hook-injected context is `UserOrigin::Synthetic`, whose doc — *"Generated by the harness itself, attributed to no human keystroke"* — already describes it. *(The research dossier for this item recorded 7; the enum has 6, counted at `6eb3caa`. Corrected here rather than inherited.)* |
| `SyntheticReason` variants (`crates/events/src/surface.rs:287-305`) | **+0** | **5** | 5 | A hook-denied call is `Denied` — *"A human or policy denied the call"*. A hook acting through the `Policy` seam is a policy. *(Dossier recorded 6; the enum has 5. Corrected.)* |
| `tools::catalog()` entries | **+0** | 8 / 10 with MCP | unchanged | Hooks advertise no tool, and `AgentIngredients::catalog()` (mcp-plan.md Constraint 24) is untouched |
| New crates / `check_boundaries.py` rows | **+1** | 12 | 13 | `ALLOWED["hooks"] = {"events"}`, `EXTERNAL["hooks"] = {"serde", "serde_json"}`, `ALLOWED["server"]` gains `"hooks"`. No other row. **design.md 4.2's crate count +1**, read off the cell |
| New external Rust dependencies | **0** | — | — | `serde` + `serde_json` are workspace-wide; the timeout is hand-rolled `try_wait` polling. No `wait-timeout`, no regex crate, no runtime |
| `crates/core` — the seam | 1 trait (**8 methods**) + 1 no-op impl + 1 setter | — | — | `ToolHooks` / `NoToolHooks` / `Agent::set_tool_hooks`. Eight methods, not three: `pre_tool_use`, `post_tool_use`, `stop`, the four observers `on_approval_requested` / `on_approval_decided` / `on_subagent_start` / `on_subagent_stop`, and `gates_pre_tool_use` (§4.2). The four observers are the correction that made `Notification`, `ApprovalDecided`, `SubagentStart` and `SubagentStop` implementable at all — `server` cannot see any of the four seams. **No `EventSink` widening** — the implementor carries the turn-scoped store share, as `ServerCompactionHooks` already does |
| `crates/core` — forced signature changes | **4 signatures, ≈44 call-site lines** | — | — | `gate` +1 parameter (11 sites); `speculation_safe` +1 parameter (3 sites); **`run_step` +1 parameter (29 sites: `turn.rs:627` plus 28 in `step.rs`'s own tests)** — forced, because `gate` is called from `run_step`; **`run_delegated` +1 parameter (1 site)** — forced, because the two `on_subagent_*` observers fire at its `ChildSpawned`/`ChildSettled` appends. ≈41 of the ≈44 are test fixtures. §4.4 has the table and the argument; the first draft of that section predicted **one** and is corrected here rather than at implementation time |
| `crates/core` — public API | **1 re-export's signature changes** | — | — | **Registered explicitly, because it is a break and not a parameter.** `crates/core/src/lib.rs:116` is `pub use step::{StepError, StepOutcome, run_step, speculation_safe};` — so `speculation_safe`'s and `run_step`'s new parameters are changes to `hephaestus-core`'s **public surface**, not internal plumbing. Pre-1.0, no compatibility promise, and `server`/`cli` are the only consumers — but a public-API change recorded as an internal one is exactly the kind of unregistered cost §8 exists to catch. `StepOutcome` also gains one field (`hook_context`, §4.2.1), which is public too |
| `crates/core` — visibility | **1** | — | — | `compaction::next_prelude_slot` (`crates/core/src/compaction.rs:1118`) goes from private `fn` to `pub(crate)`, so `turn.rs` can compute the injection slot for `PostToolUse` context the same way `compaction::pass` already does (§4.2.1). No new function, no duplicated logic |
| `crates/cli` | **non-zero, predicted rather than zero** — **FALSIFIED: 0 forced literal lines** | — | — | Config discovery for `hooks.json`, plus the `env_only_config` struct-literal exhaustiveness tax that caught compaction (+1 in `gateway`) and subagents (+9 in `cli`). Predicted here rather than falsified a third time — *and it was falsified anyway, in the other direction, at Task 11 (`682229c`): the tax cost **zero** lines. `HookConfig` is not an `AgentConfig` field, so no struct literal grew; hooks are toggled by the presence of `$HEPH_STATE_DIR/hooks.json`, discovered beside `load_mcp` through `server`'s re-export. The crate does change (the loader, the startup notices, the `HEPH_HOOKS_DISABLED=1` guard) — what came out zero is the **forced** half this row was actually predicting. A prediction made because the same tax had bitten twice, wrong for a structural reason worth writing down.* |
| `crates/tui`, `crates/cli/src/render.rs` | predicted **0**, deliberately | — | — | Made on mcp.md §8.3's terms: this item adds no `Response`/`Capability`/`ErrorData` variant, which is the mechanism that broke diffs' and skills' identical predictions and left MCP's intact |
| `web/` | **JournalEvent total record +2 keys**, +2 census entries, 1 new shown row, **2 by-value test literals** | — | — | A compile error by construction (CLAUDE.md:298-305) and a budgeted cost, not a surprise. The two literals are `web/src/projection/chat.test.ts:1054-1055`, which assert `HIDDEN_JOURNAL_COUNT === 21` and `SHOWN_JOURNAL_COUNT === 13` **by value** and become **22** and **14**; only `:1056` is the sum-equals-census check, so a task that updates the sum alone leaves two assertions red |
| `crates/providers`, `crates/sandbox`, `crates/vcs`, `crates/mcp`, `crates/gateway` (shipped code) | **0 lines** | — | — | Named so the closure task can prove it with `git diff --stat` |

### 8.1 Is this a sixth surface variant?

CLAUDE.md makes this a stop condition. **It is not.** Both new variants are `JournalEvent`s;
`project()` ignores every `JournalEvent`; and nothing about either wants to be model-visible. What
a hook makes model-visible is (i) a `Synthetic` `ToolResult` at a denied call's declared slot, using
the **existing** `SyntheticReason::Denied`, and (ii) an append-only
`UserMessage { origin: Synthetic }` for `additionalContext`, using the **existing** `UserOrigin`
arm. `SurfaceEvent::VARIANTS` stays **5**.

### 8.2 Why no method, no notification, no capability

Everything a client needs is in the two events, which fan out through `stream/event` to every
subscribed connection and rehydrate through `log/events` — mcp.md §8.2's argument, unchanged, and
diffs.md §5.1's before it. A notification-only design leaves a reconnecting client with no way to
learn what it missed; an event does not. And `Capability` gates *methods*: a capability no method
names would make "every method is gated" true only vacuously.

---

## 9. Dispatch-thread IO — entry 4

CLAUDE.md carries a numbered list of narrow dispatch-thread IO exceptions to
`Server::handle`'s purity, *"open for appending: a later subsystem that takes dispatch-thread IO
adds an entry here, with its own date and production type, rather than re-deciding the doctrine."*

> **This spec appends exactly one entry**: hook subprocess IO on `session/create`, `session/resume`,
> `turn/submit` and `session/close` (`hephaestus_hooks::runner::{run, spawn_detached}` +
> `DetachedReaper`, composed by `server`'s `ServerToolHooks`, 2026-09-04) — a configured
> hook's child-process spawn, stdin write and bounded wait, on the same standing `SessionStore`'s
> SQLite calls, `vcs`'s `git` child and `mcp`'s pool already have.

**Two corrections from the implementation, recorded at closure (2026-09-04) rather than left as
drift.**

1. **There is no `HookRunner`.** This section, §1.3 and CLAUDE.md's own entry 4 all named a type
   Task 4 did not build: the crate ships `runner::run` (spawn, stdin write, reader threads,
   `try_wait` poll, kill-and-reap) and `runner::spawn_detached` as free functions, plus the
   `DetachedReaper` struct that owns the fire-and-forget children. `ServerToolHooks`
   (`crates/server/src/hooks.rs`) is the only composer of them. Every citation is corrected in
   place; nothing about the behaviour described here changes.
2. **`ServerToolHooks` shares its state with `Arc`, not `Rc` — and that is a real difference from
   `ServerCompactionHooks`, not a stylistic one.** `Server` as a whole is moved into a dedicated
   OS thread per connection, so the turn-scoped shares a hook implementor holds must be `Send`:
   `Arc<HookConfig>` for the config and `Arc<Mutex<DetachedReaper>>` for the reaper, where
   `ServerCompactionHooks` holds `Rc<RefCell<SessionStore>>` because it is constructed and
   consumed entirely inside one `dispatch_submit_turn` call. This spec described the implementor
   as being in `ServerCompactionHooks`' shape and never mentioned the difference; it is recorded
   here because the next `server`-side extension will hit it.

A task that lands hook IO without that append has left the hard rules' own list stale, which is the
failure that list's shape exists to prevent — **so this one append is made by the task that lands
`ServerToolHooks`, not by the closure task that applies every other amendment.** Deferring it would
have put seven tasks between the IO and its record, each one a tree in which the hard rules' own
list is false; hooks-plan.md's Global Constraint 7 and its Amendment 7 both say so. **A task that adds a thread to `Server::handle` is a
defect**, and the reader threads a hook child needs live inside `crates/hooks`, joined before the
runner returns, exactly as `crates/vcs/src/git.rs` does it.

---

## 10. Interactions with the shipped subsystems

| Subsystem | The interaction | Ruled |
|---|---|---|
| **compaction** | `PostCompact` | A third body on `ServerCompactionHooks::after`, threading `first_free_slot`. No new implementor (§3.1, compaction.md §8.5 binding) |
| **subagents** | A child's hooks | **NOT WIRED — recorded at closure (2026-09-04) as an open gap, not as done.** The ruling below stands as the design; the implementation does not have it. `crates/server/src/delegate.rs` mints the child `Agent` and **never calls `Agent::set_tool_hooks`**, and it constructs its `ServerCompactionHooks` with no hook config, so a child today runs on `NoToolHooks` and its `PostCompact` is inert. Task 10's file list did not reach `delegate.rs` and the omission was found by the implementing agent rather than by a test. *Trigger: the next subagents pass, which owns that file.* The ruling, unchanged, for when it is wired: the child's `Agent` gets the **same** `ToolHooks` as the parent. A hook `ToAsk` in a child becomes `PolicyDecision::Ask`, which `NoAsk` does not see (hooks are a separate stage) and which therefore meets `DenyingApprover` — **fail-closed**, and the correct reading: a child cannot ask a human, so a hook that wants a human cannot be satisfied there. Recorded rather than discovered; §13.2 carries the residual. ***Trigger FIRED and the gap HANDED BACK, 2026-09-20*** ([permission-modes.md](permission-modes.md) §9, §13.2 Q4; permission-modes-plan.md Task 7, Amendment 4): the next subagents-adjacent pass arrived — permission-modes-plan.md Task 7 opened `crates/server/src/delegate.rs`, the exact file this row names, to add `wrap_child_mode_policy` — and **deliberately did not repair this gap**. The reason is written down rather than left to inference: there is no hook test in that plan's suite, and a different subsystem's repair landing in passing, by an agent briefed on permission modes, is how an untested fix lands. The gap's own named test (`channel_turn_delegate_run_does_not_wire_controls_mcp_compaction_or_tool_hooks_task_4_8_gap`) is **unmodified and still passing**, which is its own proof that `Agent::set_tool_hooks` is still uncalled for a child. **The gap is still open and still owned by subagents; the trigger has now fired without producing an owner, which is the thing to fix next time a trigger is written as "the next pass."** |
| **mcp** | `mcp_call` under a `PreToolUse` hook | An `mcp_call` is an ordinary tool call and passes the same gate, so a hook sees `tool_name: "mcp_call"` and the server/tool in `tool_input`. mcp.md §6's pin store is consulted first (it is `Policy`); a hook may narrow a pinned `Allow` to `Ask` or `Deny`, which is the correct direction and is the answer to "can a hook re-tighten a pin" |
| **skills** | `UserPromptSubmit` and skill expansion | Both push a `PreludeInjection` into the same `Vec` in `dispatch_submit_turn`. Order is: skills' catalog, skills' expanded body, then hook context — hook context last so it is nearest the human's own message, and fixed in code rather than left to insertion accident |
| **todo** | `PostToolUse` context and todo's re-injection | They do **not** collide, and the reason is §4.2.1's ruling rather than shared threading: todo's re-injection runs inside `ServerCompactionHooks::after` on a compaction pass and threads `first_free_slot`; `PostToolUse` context is injected by `turn.rs` at the step boundary, at `next_prelude_slot` recomputed **after** any compaction pass on that same boundary has already returned its slot. Same seam, same live computation, strictly ordered — which is what compaction.md §8.1 built `next_prelude_slot` for. The first draft said "both thread `first_free_slot`", which was true of only one of them |

---

## 11. Testing

Three layers, mirroring mcp.md §11 exactly.

**Layer 1 — `crates/hooks`, against real hook binaries.** `crates/hooks/examples/` ships six
dependency-free hook programs, one per outcome: `allow` (exit 0, silent), `block` (exit 2 with
stderr), `structured_deny` (exit 0, `hookSpecificOutput.permissionDecision: "deny"`), `slow`
(sleeps past any deadline), `crash` (exit 1), `garbage` (exit 0, invalid JSON on stdout). Plus one
`rewrite` (prints `updatedInput`) for §7.2's assertion. Mocking a process would test a fiction; the
whole contract is "what a process does."

**These fixtures are required by the suite and must fail loudly when absent** — never skipped.
diffs.md §8's inversion of the live-provider-test precedent applies verbatim: those skip loudly
because they cost money and need a key; these have neither excuse.

The suite covers **every `HookOutcome` and every `HookDecision` variant**, the `Deny > Ask > Allow`
fold as a pure function over every ordering of a three-handler batch, the matcher grammar including
each unsupported form, handler triage for each `"type"`, and the load-time hard stop.

**Two loader cases the corpus forces, and they are tests rather than prose (§5.1):**

- **Quote removal.** Six shipped commands are `bash "<path>" "<path>"`
  (`plugins/security-guidance/hooks/hooks.json:9, 20, 30, 39, 47, 62`). The splitter's table
  carries a quoted-path case for each shape, asserting `argv[1]` has **no** surrounding quotes —
  the failure mode a metacharacter-refusing splitter gets subtly wrong.
- **Unknown keys load.** A `hooks.json` carrying a top-level `description` plus per-handler `if`,
  `asyncRewake`, `rewakeMessage` and `rewakeSummary` (`security-guidance/hooks/hooks.json:35-55`'s
  literal shape) parses, registers its handlers, and produces one notice per distinct unknown key
  — never a parse error.

**Layer 2 — `server`, end to end.** A real `Server` over real pipes:

- **The interop measurement (§0.1(2)):** `claude-code/examples/hooks/bash_command_validator_example.py`,
  **copied byte-for-byte into `crates/server/tests/fixtures/` with a comment naming its origin and
  its upstream hash**, wired through a real `hooks.json` with `"matcher": "Bash"`, blocks a real
  `grep foo` bash call — observed as a `ToolResult { outcome: Synthetic { reason: Denied } }` at
  the declared slot whose message contains the script's own "Use 'rg' (ripgrep) instead of 'grep'"
  stderr line. The test asserts **byte-identity with the upstream file**, so an edit to make it pass
  is a test failure rather than a quiet fix.
- a `PreToolUse` `Ask` produces `ApprovalRequested` → `ApprovalDecided`, and the call runs on allow;
- a hook `ToAsk` on a call the `Policy` already `Deny`s stays `Deny` (the narrowing lattice);
- `PostToolUse` `additionalContext` lands as exactly one `UserMessage { origin: Synthetic }`, and
  `SurfaceEvent::VARIANTS` is still 5;
- a `Stop` block enqueues a follow-up and the **same** turn reopens; nine consecutive blocks end
  the turn with a warning after the eighth (`HOOK_STOP_BLOCK_CAP = 8`, `PROVENANCE:
  claude-code/CHANGELOG.md:2276` — *"the turn now ends with a warning after 8 consecutive blocks
  (override via `CLAUDE_CODE_STOP_HOOK_BLOCK_CAP`)"*. The constant's comment names the override
  too: it is the same line's evidence that 8 is a **default** rather than a limit, which is what
  makes it citable provenance rather than a copied number, and Hephaestus ships no override of its
  own in v1);
- every `HookInvoked` has exactly one `HookSettled` with the same `handler`, over a session
  exercising all eleven points;
- a session with no `hooks.json` produces a log byte-identical to one built without the feature;
- **the plugin-scope measurement (§0.1(2b)), whose expected result is a negative.**
  `claude-code/plugins/hookify/hooks/hooks.json`, copied byte-for-byte to the session's
  `$HEPH_STATE_DIR/hooks.json`, **loads** (four handlers register, with the expected handler ids)
  and **fires nothing**, because each `command` carries `${CLAUDE_PLUGIN_ROOT}`. The assertion is
  on the load-time notice, by handler id and by variable name — so a later build that silently
  began interpolating fails this test rather than quietly "fixing" it. The completion note records
  the pair of numbers: **13 of 13 shipped plugin commands load, 0 of 13 fire.**

**Layer 3 — the gate, adversarially, and it must not be dropped.** Two tests that are not about
hooks:

- a scripted provider issuing a `read` on a session **with** a `PreToolUse` hook configured: the
  read must be observed **not** to have started before the `AssistantMessage` landed (§0.1(4)) —
  the mirror image of the existing overlap assertion;
- a hook that prints `permissionDecision: "allow"` against a `Policy` that returns `Deny`: the call
  is denied and **the tool process is never spawned**, observed on the process table rather than
  inferred from a call graph. That is Global Constraint 18 as an observation about the world, and
  it is the single test that proves §4.2's "no `ToAllow` variant" claim empirically.

**One assertion that is not a test of this subsystem:** `SurfaceEvent::VARIANTS == 5` and
`surface_set_is_closed` unchanged, re-asserted in the closure task.

---

## 12. Worked example

`$HEPH_STATE_DIR/hooks.json`:

```json
{
  "hooks": {
    "PreToolUse": [
      { "matcher": "Bash",
        "hooks": [ { "type": "command",
                     "command": "python3 /Users/me/hooks/bash_command_validator_example.py",
                     "timeout": 5 } ] }
    ],
    "PostToolUse": [
      { "matcher": "Write|Edit",
        "hooks": [ { "type": "command", "command": "/Users/me/hooks/fmt-reminder.sh" } ] }
    ],
    "Stop": [
      { "matcher": "*",
        "hooks": [ { "type": "command", "command": "/Users/me/hooks/tests-must-pass.sh" } ] }
    ]
  }
}
```

The model issues `bash { "command": "grep TODO src" }`. `step.rs` appends `ToolCallDispatched`
(the call is not speculation-safe — a `PreToolUse` hook is configured, §4.4), then calls `gate`.
`policy.decide` says `Allow` (`grep` is allowlisted). The hook stage appends
`HookInvoked { turn: Some(t), point: PreToolUse, handler: "user:PreToolUse:0:0", matcher: "Bash" }`,
spawns `python3 …validator.py`, writes
`{"session_id":"…","cwd":"/repo","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"grep TODO src"}}`
on its stdin, and waits at most 5 s. The script exits 2 with
`• Use 'rg' (ripgrep) instead of 'grep' …` on stderr. `HookSettled { outcome: Exited { code: 2 },
decision: Deny, exit_code: Some(2), stderr_summary: "• Use 'rg' …", updated_input_ignored: false,
duration_ms: 41 }` is appended, the fold yields `ToDeny`, `Allow` becomes `Deny`, and `gate`'s
existing `deny()` helper appends one
`ToolResult { outcome: Synthetic { reason: Denied, message: "• Use 'rg' …" } }` at slot 0.

The model reads its own denial with the reason, and rewrites the call as `rg TODO src`. **Nothing
in that paragraph is new machinery** — that is half 2 of the hypothesis, told as a story.

---

## 13. Open questions

### 13.1 Ruled by default, awaiting ratification

**Closure status, 2026-09-04 (hooks-plan.md Task 14): NONE of the six has been ratified,
reversed, or seen.** The maintainer has not reviewed any of them. All six are therefore recorded
as **NOT YET RATIFIED** — still binding on the implementation, still reversible by ratification,
and none of them silently promoted to a settled ruling by having shipped. **A seventh joins them,
minted at implementation rather than at spec time**: at `UserPromptSubmit` no approver exists, so
a hook's `Ask` and its `Deny` both fold to a turn refusal through the existing
`ErrorData::Storage` (§3.1's row carries the argument). It is a coordinator default under the
same terms as the six.

**These six were the maintainer's to rule. The maintainer is away; the coordinator took the default
in each so the work is not blocked. Each is binding on the implementation and reversible by
ratification — the evidence *against* each default is recorded beside the evidence for it, so
reversing one is a decision with a written basis rather than a re-litigation.**

**Q1 — Does a `PreToolUse` hook disable speculative execution?** **Ruled: yes** (§4.4).
*For:* a speculatively-started call skips `gate` entirely (`step.rs:363-369`), so a hook that wants
to block `Read(.env)` is silently bypassed; the alternative wraps `Policy` and spawns a subprocess
on a call `ToolBatchInvalidated` may void, breaking CLAUDE.md:180-182. *Against:* it is a
performance regression — lost stream/execute overlap — **paid by everyone who configures one hook,
on every tool call**, including the ten calls a session makes that no hook matches. A per-matcher
refinement ("disable speculation only for tools some `PreToolUse` matcher can match") is the
obvious mitigation and is deliberately **not** taken in v1, because it makes the speculation
predicate depend on matcher parsing, and a wrong matcher parse then reopens the hole silently.
*Ratification would change:* §4.4's ruling and `speculation_safe`'s signature.

**Q2 — Is there a project scope, and if so what trust mechanism?** **Ruled: user scope only in
v1.** *For:* AGENTS.md names *"let a checked-in file execute code without passing the
`ToolOrchestrator` choke point"* as the one thing the permission design exists to make impossible,
and a project `hooks.json` is precisely that; **no harness in the corpus ships project hooks
untrusted by default** (§2.2(6)). *Against, and it is real:* the entire interop value of adopting
claude-code's format is that the file already exists in users' repositories — **at project scope**.
`.mcp.json` faced the identical trade and the maintainer ruled for interop once (design.md 4.1,
*"Format uniformity loses to interoperability exactly once, for exactly this file"*). Asking
whether hooks are the second exception is a maintainer question. **The trigger is named rather than
left to judgement: project scope lands when one of codex's per-handler `trusted_hash` +
`HookTrustStatus::Modified` (`codex-rs/protocol/src/protocol.rs:1612-1619`), dcode's
`~/.deepagents/.state/hooks_trust.json` + `--trust-project-hooks`, or pi's
`defaultProjectTrust: "ask"` + `~/.pi/agent/trust.json` is chosen with a written argument.** §7.1's
handler id is already shaped to carry the first of the three.

**Q3 — Where does the config live, and in what format?** **Ruled: `$HEPH_STATE_DIR/hooks.json`, in
claude-code's exact object shape; only `type: "command"` honored; `prompt`/`agent` refused;
everything else warned and skipped** (§5.1). *For:* mcp.md §4.3's three-way argument, one file over
— JSON because the format is not ours to choose, `$HEPH_STATE_DIR` because a file naming which
third-party processes may run is daemon-read machine state. *Against:* `[subagents]` went in
`hephaestus.toml`, and a `[hooks]` table there would be one fewer file — which is exactly what
codex offers (`hooks.json` **or** a `[hooks]` table in the layer's `config.toml`,
`codex-rs/config/src/hook_config.rs:10-25`). Two peers, two answers. *Ratification would change:*
§5.1's path and shape — **and two things downstream of it, which the first draft wrongly said were
none.** The `cli` loader resolves `$HEPH_STATE_DIR/hooks.json` by that path, and the Playwright
fixture writes a real file there; both are named in hooks-plan.md by task, and both change if the
path does. Nothing *structural* depends on it — no seam, no event, no wire shape — which is what
the first draft meant and should have said.

**Q4 — Ship `CompactionHooks::before`, or decline `PreCompact`?** **Ruled: decline `PreCompact`;
`PostCompact` only, as an extension of `ServerCompactionHooks::after`** (§3.1, §3.2). *For:*
compaction.md:1163-1168's own rule — *"A trait method with **zero** consumers is exactly what
design.md 1.7 refuses"* — and a `PreCompact` handler nobody has written is zero consumers.
*Against:* the same section deferred `before` **with its trigger named** (*"the day a subsystem
actually wants the range before it disappears"*), and an out-of-process `PreCompact` hook is
arguably that subsystem arriving; it is one method on an existing trait, as that section promised.
*The trigger, named:* a written `PreCompact` handler, or compaction.md §12 Q6's evicted-content
archive — whichever comes first, and `before` lands then as one method, never as a second
mechanism.

**Q5 — Does `updatedInput` ship, and what does its absence mean?** **Ruled: it does not ship, and
its absence is a pre-registered RESULT about mcp.md §9.2's claim, not a deferral** (§7.2). *For:*
2-of-8 in the corpus; dsh built the bridge and declined to forward it; and here it would make the
dispatched args and the executed args differ with no event recording the substitution. *Against:*
the experiments row's opening argument is *about* this operation, so shipping without it can be
read as answering an easier question than the one asked. **The counter to that counter, and it is
why the ruling stands:** building everything except the operation that supposedly forces a second
protocol is the only way to find out whether anything *else* does, and `HookSettled
.updated_input_ignored` makes the demand for it countable rather than anecdotal. *Ratification
would change:* nothing structural — honoring it later costs one `JournalEvent`
(`ToolArgsRewritten`), which is exactly the trigger §7.2 names.

**Q6 — New crate, or a module in `server`?** **Ruled: new crate, `hephaestus-hooks`** (§1.1).
*For:* mcp.md:131-135 pre-authorized both; a crate keeps `std::process::Command` out of `server`'s
shipped code, matches `vcs` and `mcp`, and makes `check_boundaries.py` police the dependency set.
*Against:* design.md 4.2's own clause — the crate count *"is a consequence of the seams rather than
a target"* — and one could argue the hook runner is an implementation detail of `server`'s turn
wiring, where `ServerCompactionHooks` and `PinningPolicy` already live. Twelve → thirteen is a
decision record either way.

### 13.2 Genuinely open

**Closure disposition, 2026-09-04 (hooks-plan.md Task 14): of the five, one is closed in its
predicted direction, one is *started and not finished*, and three stay open.**

- **Q7 — open, and unchanged.** The table is still six rows; nothing in the implementation asked
  it to grow, and the standing answer (no foreign name for a tool with no foreign counterpart)
  was never tested because nobody wanted `mcp_call` matched.
- **Q8 — open, and not this spec's to close.** `Stop` fires in children today; whether it should
  is jointly owned with subagents.md. It is now entangled with a second fact: a child does not
  currently get the parent's `ToolHooks` at all (§10's gap), so the question is unmeasurable
  until that is wired.
- **Q9 — STARTED, NOT FINISHED, and saying so is the answer.** Task 4 shipped
  `HOOK_DETACHED_DEADLINE` and `HOOK_POLL_INTERVAL` carrying `PROVENANCE: NONE`, and
  `crates/hooks/src/constants.rs` has a test asserting that **exactly two** constants carry that
  marker *and* cite this question by name — so the debt is machine-checked rather than
  remembered. What does not exist is the measurement: p50/p99 of a real hook's cold start on the
  critical path, over ordinary use. Neither constant may be cited as validated. Same standing as
  mcp.md §13 Q6.
- **Q10 — CLOSED in the predicted direction, and the pattern now has three instances.**
  `crates/tui` changed by **zero lines from this item** (the +1297 in that crate over the same
  commit range is observability's `trace_stats.rs`, `9bc2a87`), so the TUI ignores both new
  variants while the web client renders one. Whether that should become a written rule with a
  `NOT_PORTED` row is still a question about `NOT_PORTED`'s meaning — but it is now countable
  rather than anecdotal, which is what this question asked for.
- **Q11 — open, unchanged, and now counted three times.** v1 still converts a hook's non-UTF-8
  stderr lossily and still does not say so, exactly as diffs.md Q7 and mcp.md Q5 record for git
  paths and MCP server output.

**Q7 — Is the tool-name table (§5.4) a translation or a compatibility shim that will grow?**
Six rows today. Every new built-in forces a bucketing decision, and a claude-code hook written
against a tool Hephaestus does not have simply never matches. Open: whether the table should ever
gain a row for a tool with **no** claude-code counterpart (i.e. whether `mcp_call` should be sent
as something else), and the standing answer is no — inventing a foreign name for a tool that has no
foreign counterpart is a lie about compatibility. Recorded because the first person to want
`mcp_call` matched by an existing hooks.json will ask.

**Q8 — What does a `Stop` hook mean inside a child session?** A child's turn runs inside the
parent's tool call (subagents.md §2.2). A `Stop` hook that enqueues a follow-up in a child extends
the parent's blocking wait — the same latency compaction.md §8.4 already names, one level down.
v1 fires `Stop` in children; whether it should is open, and the cap (§11) is what keeps it bounded.

**Q9 — The measured cost of a hook invocation, and the constants that depend on it.**
`HOOK_TIMEOUT_DEFAULT` cites jcode; `HOOK_STDERR_CAP` cites jcode; `HOOK_STOP_BLOCK_CAP` cites
claude-code; **`HOOK_DETACHED_DEADLINE` and `HOOK_POLL_INTERVAL` carry `PROVENANCE: NONE — an
invented bound, flagged as such`.** The measurement is real hooks over real use: p50/p99 of a
Python hook's cold start on the critical path with speculation disabled. Until measured, neither
may be cited as validated. mcp.md §13 Q6's question, arriving a second time in the same shape.

**Q10 — The third instance of the web/TUI asymmetry.** §7.3 predicts `crates/tui` changes by zero
lines, which means the TUI silently ignores both new variants while the web client renders one.
diffs.md Q10 recorded this for `WorkspaceSnapshotted`, mcp.md Q10 for `McpServerObserved`; this is
the third. Open: whether "the TUI does not render journal events the web client does" should become
a written rule with a `NOT_PORTED` row, rather than three separately-recorded incidents.

**Q11 — Non-UTF-8 output from a hook.** A child may write invalid UTF-8 on stderr, and that text
reaches the model inside a `Synthetic` `ToolResult`. v1 converts lossily and does not say so — the
same gap diffs.md Q7 records for git's paths and mcp.md Q5 for server output, in the same words,
for the same reason, and recorded here so it is counted three times rather than forgotten once.

---

## 14. The experiments-README row, verbatim

**Ready to paste.** It replaces `docs/experiments/README.md`'s current **Hooks + extension API**
row (line 13) in full, including the evidence-trail cell — the current trail reads
`reports/jcode.md, reports/claude-code.md, reports/pi.md`, and **codex** (the only 12-event Rust
implementation, the only `mcp_tool` handler kind, and the only actual `with_updated_hook_input`),
**deepseek-harness** (the only harness that wrote down a merge rule and a log-event pairing) and
**openclaw** (the only per-hook failure-policy map) are load-bearing here and belong in it.

> | Hooks + extension API | **Hypothesis (structural, and it can be wrong on either half).** *Half 1 — the contract.* Every hook point Hephaestus wants can be served by **one** request shape — a JSON object on a child's stdin — and **one** response shape — an exit code plus optional structured stdout — i.e. **claude-code's contract, adopted unchanged**, with **zero** Hephaestus-specific request shapes, **zero** new wire methods, and **zero** dependency on `crates/mcp`. If true, [mcp.md](../design/mcp.md) §9.2's prediction that hooks *"will need request shapes of their own"* is **falsified**, and design.md 2.8's "one protocol" stays one. *Half 2 — the seam.* The whole gating half fits behind the **existing** orchestrator choke point as a `ToolHooks` stage inside `orchestrator::gate` (a `core` trait with a `NoToolHooks` default, `TurnControls`/`CompactionHooks`' shape), with **zero** change to `Policy`, **zero** change to `Approver`, **zero** new `PolicyDecision` arm, **zero** new `SyntheticReason` variant, and `GateOutcome::Proceed` still the only signal that licenses dispatch (Global Constraint 18 unweakened). Compaction hooks are an **implementation of `CompactionHooks`** extending `ServerCompactionHooks`, never a second mechanism ([compaction.md](../design/compaction.md) §8.5, binding). **Two costs half 2 did not originally predict, pre-registered because they were found before implementation rather than during it:** (a) the trait needs **eight** methods, not three — four of the eleven points (`Notification`, `ApprovalDecided`, `SubagentStart`, `SubagentStop`) are minted by `core` through `EventSink` at seams `server` cannot observe, so each needs an observer method with no return channel rather than a `dispatch.rs` call site; and (b) `PostToolUse` **does** need one new line in the turn loop, because its `additionalContext` cannot be injected where the hook runs — the step it would land on does not exist yet and the slot it would take is claimed unconditionally by `steering::drain_queue`. Half 2 is therefore "no new *mechanism*", not "no new line". **Measurement.** (1) **The census**, pre-registered as **deltas** against whatever the tree carries when this lands, never absolutes: `events::SCHEMA_VERSION` **+1**; `JournalEvent::VARIANTS` **+2** (`HookInvoked`, `HookSettled` — dsh's `hook/invoked`/`hook/result` pair, adopted with its rule that they are log-only, paired by handler id, and carry no surface op); `protocol::PROTOCOL_VERSION` **+1** (the events ride the wire inside `EventBody`; no method); `DB_SCHEMA_VERSION` **+0**; `Request::METHODS` **+0**; `Response::VARIANTS` **+0**; `Capability` arms **+0**; `Notification::METHODS` **+0**; `ErrorData::VARIANTS` **+0** *(registered explicitly, because the skills row's one unregistered cost was exactly this constant)*; `SurfaceEvent::VARIANTS` **+0**; `UserOrigin` **+0** (`Synthetic` already exists and its doc already describes hook-injected context); `SyntheticReason` **+0** (`Denied` already reads *"A human or policy denied the call"*, and a hook acting through the `Policy` seam is a policy); `tools::catalog()` **+0**; new external Rust dependencies **0**; new crates **+1** (`hephaestus-hooks`, `ALLOWED = {"events"}`, `EXTERNAL = {"serde", "serde_json"}`, `server` its only consumer) and therefore design.md 4.2's crate count **+1**; `crates/core` **1 trait of 8 methods + 1 no-op impl + 1 setter, 4 forced signature changes over ≈44 call-site lines** (`gate` 11, `speculation_safe` 3, `run_step` 29, `run_delegated` 1 — ≈41 of them test fixtures), 1 public re-export whose signature changes (`crates/core/src/lib.rs:116`), 1 `StepOutcome` field and 1 `pub(crate)` visibility change (`compaction::next_prelude_slot`) — **registered as costs rather than as plumbing, after a first draft that predicted "one forced fixture line"**; `crates/cli` **non-zero, predicted rather than zero** (the `env_only_config` struct-literal tax that caught compaction and subagents, predicted here rather than falsified a third time); `crates/tui` and `crates/cli/src/render.rs` **0**, predicted on mcp.md §8.3's terms; `web/`'s `JournalEvent` total record **+2 keys**; lines changed in `crates/providers`, `crates/sandbox`, `crates/vcs`, `crates/mcp` and `crates/gateway`'s shipped code **0**. Any excess is a recorded gap written up before it is implemented. (2) **The interop measurement, which is the actual hypothesis.** `claude-code/examples/hooks/bash_command_validator_example.py` — which rewrites nothing and blocks with exit 2 — runs **byte-unmodified** (byte-identity with upstream asserted by the test itself) and blocks a `bash` call, observed as a `ToolResult { outcome: Synthetic { reason: Denied } }` at the declared slot with the hook's stderr as the message. **If it needs one edit, half 1 is falsified and the edit is the finding.** It turns on [hooks.md](../design/hooks.md) §5.4's six-row tool-name table (`bash` → `Bash`), which is a cost this hypothesis did not originally predict and which the write-up must name. **This measurement deliberately excludes plugin-scope hooks**, and says so: the chosen script is the one artifact in the corpus with no `hooks.json` of its own, i.e. the one neither of hooks.md §3.2's refusals can touch, so measuring only it would answer an easier question than the row asks. (2b) **The plugin-scope measurement, pre-registered as an honest negative.** `claude-code/plugins/hookify/hooks/hooks.json`, copied byte-for-byte to `$HEPH_STATE_DIR/hooks.json`, **loads, warns, and fires nothing** — every one of its four `command` strings carries `${CLAUDE_PLUGIN_ROOT}`, which v1 refuses to interpolate. Across claude-code's five shipped plugin hook files that is **13 of 13 commands loaded and 0 of 13 fired**, versus **0 of 13** containing any refused shell metacharacter — so the interop gap this spec first billed as largest (shell metacharacters) costs nothing measured, and the one it billed as a footnote (`${CLAUDE_PLUGIN_ROOT}`) costs everything. The assertion is on the warning, by handler id, so a build that silently started interpolating fails rather than quietly improves. (3) **The rewrite question, answered by measurement rather than assumption.** `updatedInput` is **not implemented**: parsed, recorded as `HookSettled.updated_input_ignored`, and warned — dsh's exact disposition. The measurement is a census of how many hooks a real user writes actually need it; the pre-registered prediction is **zero**, and a single real need is the trigger for one `JournalEvent` (`ToolArgsRewritten`) rather than for a second protocol. (4) **The speculation cost, measured not asserted.** Configuring any `PreToolUse` hook makes `speculation_safe` answer `false`, because a speculatively-started call skips `gate` entirely (`crates/core/src/step.rs:363-369`) and a hook subprocess is a world-mutation `CLAUDE.md`'s speculation-safety rule forbids on a voidable batch. The measurement is the existing overlap test in `crates/core`: with hooks configured, the speculative `read` must be observed **not** to have started before the `AssistantMessage` landed. (5) **The honesty states are tests, not paragraphs** (mcp.md §5.3's precedent): a hook binary that does not exist, one that times out, one that exits 2 with empty stderr, and one that prints invalid JSON on stdout are each a passing test producing a *named* outcome. **Known before starting.** **Four of the eleven point names diverge from claude-code**, measured against its own schema validator's nine-name `VALID_EVENTS` list (`plugins/plugin-dev/skills/hook-development/scripts/validate-hook-schema.sh:41`): `ApprovalDecided` has no counterpart, `PostCompact` and `SubagentStart` are real claude-code events that its own validator rejects, and `PreCompact` — the one compaction event a portable `hooks.json` *can* name — is the one this spec declines. `events::SCHEMA_VERSION` bumps by exactly one, which makes every existing local session unresumable — the same cost diffs, todo, skills and MCP each paid, and the **fifth** consecutive additive bump relying on mcp.md §13 Q8's inherited gap. **A gate hook that fails resolves to `Ask`, not `Allow` and not `Deny`** — the corpus majority is fail-open (jcode: *"a broken policy script should degrade to 'no policy' rather than brick every session"*) and this codebase's own precedents are fail-closed (`DenyingApprover`, both version gates, mcp.md §6.2's *"fail-closed to `Ask`, never to `Allow`"*); `Ask` is the third arm that satisfies both, and it is available only because this harness has one. **A project-scope `hooks.json` executes code without passing the `ToolOrchestrator` choke point**, which `AGENTS.md` names as *"the one thing the permission design exists to make impossible"* — so v1 ships **user scope only**, and the project scope is a separate ruling whose trigger is choosing among codex's per-handler `trusted_hash`, dcode's `hooks_trust.json` and pi's `defaultProjectTrust: "ask"`. A `prompt`-type or `agent`-type hook is **refused, not deferred**, on mcp.md §7's sampling reasoning verbatim: it spends the user's provider budget through a path `Policy::decide` cannot model. **Six of the spec's rulings were taken as coordinator defaults with the maintainer away and are marked "awaiting ratification" (hooks.md §13.1); each records the evidence against it as well as for it.** **Fixture:** `crates/hooks/examples/` — one hook binary per outcome (allow, block-with-stderr, structured-deny, timeout, crash, invalid-JSON, rewrite), required by the suite and **failing loudly when absent**, never skipped. | reports/codex.md, reports/claude-code.md, reports/jcode.md, reports/deepseek-harness.md, reports/openclaw.md, reports/pi.md |

---

## 15. The amendments this spec requires

Listed here so they are decided rather than discovered; **[hooks-plan.md](../plans/hooks-plan.md)'s
closure task applies every one**, and this spec writes none of those files. The plan's "Amendments
this plan requires" section carries the full text of each, including the three corrections it
**inherits rather than causes** — **five sites across four files**: `docs/design.md:35`,
`docs/design/mcp.md:1134` **and `:1156`**, `CLAUDE.md:433` (**not** `:426`, which is the MCP
paragraph's first line) and `docs/experiments/README.md:13` all attribute
`with_updated_hook_input` to **jcode**, and the
only occurrence of that identifier anywhere in the corpus is
`codex/codex-rs/core/src/tools/registry.rs:146` (called at `:609`). jcode's hooks have no rewrite
capability at all. The *claim* those four sentences make survives; the citation does not, and
correcting it is a provenance repair under CLAUDE.md's own "Constants cite provenance" discipline
applied to prose.

| Target | What changes |
|---|---|
| `docs/design.md:35` (2.8) | The row's amendment note gains the result, and its `with_updated_hook_input` attribution is corrected from jcode to codex |
| `docs/design.md:96-99` | The deferred list reads *"extension-protocol activation (incl. MCP)"* and never says "hooks". MCP left it in substance and the line was never repaired; this item's closure repairs it and removes the whole entry |
| `docs/design.md:59` (4.1) | *"Format uniformity loses to interoperability exactly once, for exactly this file"* becomes **twice, for exactly these two files** |
| `docs/design.md:47` (3.6) | *"the first one will be defined by hooks"* resolves — with the finding that it was defined by **adopting** one rather than authoring one |
| `docs/design.md:60` (4.2) | Crate count +1, read off the cell rather than assumed |
| `docs/design/mcp.md:1134` | §9.2's citation corrected the same way; §9.2's prediction gets its answer |
| `CLAUDE.md` | Crate table gains a `hooks` row; `server`'s "May depend on" cell gains it; the deferred-capabilities paragraph; the `:433` citation correction. **Entry 4 of the dispatch-thread IO list (§9) is NOT deferred to the closure task** — it is appended by the task that lands the IO, because §9's own sentence makes a task that lands hook IO without it a defect on the day it lands, not at closure |
| `docs/experiments/README.md:13` | Replaced in full by §14, evidence trail included |
| `docs/design/compaction.md` §8.5 | Gains the record that its ruling was followed: `PostCompact` is a third body on `ServerCompactionHooks::after`, and no second mechanism was built |
| `scripts/check_boundaries.py` | Two new rows plus one edited row (§8) |
