//! `scripted_daemon` — the deterministic test daemon (web-client-plan.md Task 2, spec §10.2).
//!
//! Exists because `EchoIngredients` never issues a tool call
//! (`crates/tui/tests/end_to_end.rs:1125`), so an approval — the flow the Playwright/Rust
//! integration suites exist to drive — cannot arise against it; a live provider is
//! non-deterministic, costs money, and CI cannot hold a key (spec §10.2). This binary is an
//! `example`, not a `[[bin]]`: `cargo build --release` produces no artifact containing it, and
//! it ships in no release artifact.
//!
//! Two modes (spec §10.2), selected by exactly one of `--echo` / `--plan FILE`:
//! - `--echo`: the real `EchoIngredients`, constructed via `Server::with_ingredients` — since
//!   server-collapse-plan.md Task 2 that alone would advertise `v1_with_controls` like every
//!   other construction, so this mode now downgrades EXPLICITLY, right after construction, via
//!   `server.set_capabilities(Capabilities::v1_without_loop())` (the same test/fixture seam
//!   `crates/server`'s own tests already use to hand-build a degraded split). The downgrade is
//!   deliberate, not a side effect of which constructor was called: `EchoIngredients` never
//!   issues a tool call, so no served `Approvals` path could ever be exercised against it
//!   anyway, and this mode exists precisely to give the web/TUI clients a real, live peer that
//!   genuinely does not serve Steering/Approvals (`gateway/tests/scripted_daemon.rs`'s
//!   `echo_mode_advertises_v1_without_loop_...` test, `web/tests/e2e/steering.spec.ts`'s echo
//!   flow).
//! - `--plan FILE`: a JSON-described [`TurnPlan`] queue, one popped per `turn/submit`, served by
//!   [`QueueIngredients`] over the REAL tool catalog (`hephaestus_core::catalog()`) and the REAL
//!   `AllowlistPolicy::v1()`, constructed via `Server::with_ingredients` — advertising
//!   `v1_with_controls` (Steering + Approvals served), the same as every other construction now.
//!
//! Everything else is real: a real `TcpListener` (via [`hephaestus_gateway::Listener`]), a real
//! `SessionStore` over a real SQLite file, the real fence and the real per-boot secret, and the
//! real turn loop. Only the model is scripted — which is what the TUI's own layer-2 suite does
//! (`crates/tui/tests/end_to_end.rs` section 7), generalized here from in-test constants to a
//! JSON plan file so a Rust or Playwright test can hand this process a fresh script per run.
//!
//! ## Flags
//!
//! `--db PATH --listen ws://127.0.0.1:PORT [--plan FILE] [--echo] [--protocol-version N]
//! [--method-log PATH] [--assets DIR] [--git-init] [--compaction-window N] [--subagents]`
//!
//! ## Two flags, wired through deliberate seams (web-client-plan.md Task 2/W4a)
//!
//! Task 2 landed both flags PARSED and VALIDATED but not yet wired (see this file's git
//! history for that report). W4a added the two seams they needed:
//!
//! - `--protocol-version N` overrides only what `initialize` reports, via
//!   [`hephaestus_server::Server::set_reported_protocol_version`] — a dev/test-only setter
//!   that does NOT touch the handshake gate: a stale client is still refused against the real
//!   `PROTOCOL_VERSION`, unchanged.
//! - `--method-log PATH` records every method this process *receives*, via
//!   [`hephaestus_gateway::Listener::set_method_log`] — an observer `Listener::run`'s
//!   connection-admission relay thread clones into every `server::transport::spawn_connection`
//!   call it makes, so it sees every frame every admitted connection's reader thread parses,
//!   in that connection's own arrival order.
//!
//! ## `build_id`, wired with no new flag (batch G3, maintainer ruling 2026-08-30)
//!
//! `--assets DIR` already existed (Task 2); this batch reads `build_id` off it (or, absent
//! `--assets`, off the embedded `ASSETS` table) via [`hephaestus_gateway::assets::build_id`]
//! and reports it through [`hephaestus_server::Server::set_build_id`] — the same seam shape as
//! `--protocol-version`/`set_reported_protocol_version` above, minus the flag: nothing about
//! WHICH bundle this example would serve is configurable beyond `--assets` already being that
//! knob.
//!
//! ## `--git-init` (diffs-plan.md Task 13)
//!
//! A bare flag, no value. When present, this process `git init`s its own working directory
//! (`std::env::current_dir()` — the same `cwd` that becomes `SessionConfig.cwd` and therefore
//! `hephaestus_vcs`'s snapshot root, diffs.md §2.3) and configures a fixed fixture identity in
//! it, before the listener starts accepting. This is what lets `web/tests/e2e/diff.spec.ts`
//! drive a turn whose scripted `write` tool call lands in a REAL repository, so
//! `WorkspaceSnapshotted` captures `Captured` rather than `NoRepository`.
//!
//! This is plumbing for the example only, not a `hephaestus-vcs` call: `crates/gateway` does
//! not depend on `vcs` (`ALLOWED["gateway"]` names `server`/`protocol`/`events` only — a `vcs`
//! edge would be a `check_boundaries.py` failure), so `init_fixture_repo` below shells out to
//! the `git` binary directly via `std::process::Command`, exactly the way `crates/vcs`'s own
//! test fixtures (`crates/vcs/src/git.rs`'s `init_repo`) `git init` a fixture directory — the
//! difference is only that this file has no `Git::run` of its own to reuse, since it never
//! links the crate that owns one.
//!
//! The identity this configures (`git config user.name`/`user.email`) is never read by a
//! capture: `hephaestus_vcs::git::Git::run` overrides `GIT_AUTHOR_*`/`GIT_COMMITTER_*` via env
//! on every invocation it makes (diffs.md §2.7), unconditionally. It exists only so an ordinary
//! `git log`/`git commit` a human runs by hand against this fixture (e.g. while debugging a
//! failing e2e run locally) does not immediately hit git's own "Please tell me who you are"
//! refusal.
//!
//! ## `--compaction-window N` (compaction-plan.md Task 14)
//!
//! `--plan`-only (an error alongside `--echo`, mirroring the existing `--echo`/`--plan`
//! exclusivity). Two modes fall out of ONE flag, not two:
//!
//! - **Present:** `SessionConfig::context_window` becomes `Some(N)` and `RequestParams`'s own
//!   reserve (`max_output_tokens`) drops to `0` — compaction.md §2.4's `reserve =
//!   max_output_tokens`, so a real reserve would eat most of a deliberately SMALL demo window
//!   before the preventive trigger (compaction.md §2.2 rule 1) has anything left to measure.
//!   `ScriptedProvider`'s `Finished` events report a real, growing `usage.input` when the plan
//!   file's own steps ask for one (`StepSpec::usage_input`, new below) — the one fact
//!   compaction.md §2.3 says the preventive trigger cannot fire without.
//! - **Absent:** every existing `--plan` invocation, unchanged — `context_window` stays `None`,
//!   the ordinary zero-config state (compaction.md §2.3's own "always, on the zero-config
//!   discovery path"), so `turn/compact`'s automatic path answers `Unavailable {
//!   NoContextWindow }` — `web/tests/e2e/compaction.spec.ts`'s flow (b), the manual path on a
//!   daemon that was never told a window.
//!
//! **The tier 2 discriminator.** A compaction pass that escalates to tier 2
//! (`core::compaction::summarize`, compaction.md §4.5) issues its summarization request through
//! the SAME `Provider` an ordinary turn step uses — a narrowed `ModelContext` whose system
//! prompt is `hephaestus_core::SUMMARIZER_PROMPT` and whose tool set is empty. Popping that
//! request off the SAME per-turn `steps` queue an ordinary step is still waiting on would
//! corrupt the plan (wrong script, or `ScriptedProvider exhausted` on the very next real step).
//! `ScriptedProvider::shape` — the one method that sees the request's `ModelContext` — marks the
//! request via `context_mentions(ctx, summarizer_needle())` (the same needle-in-`Debug`
//! technique `WhenExhausted::KeepPolling` already uses, over a newline-free EXCERPT of
//! `SUMMARIZER_PROMPT` rather than the whole constant — `summarizer_needle`'s own doc has the
//! bug this avoids: `{ctx:?}` escapes a `String` field's newlines, so a needle containing a raw
//! one can never match); `stream` answers it from a fixed, non-consuming script
//! (`summary_response_script`) instead of touching `steps` at all. Global Constraint 1 (every
//! provider call on this session is blocking and sequential) is what makes a plain `AtomicBool`
//! — set in `shape`, read in `stream` — safe here, the identical split `context_mentions_needle`
//! already relies on.
//!
//! `summary_response_script` also sleeps briefly before answering: tier 2's own round trip is
//! the ONE genuinely blocking provider call a compaction pass makes (tier 1, `Prune`, calls no
//! provider at all — compaction.md §4.2, "no model call, no network, no cost" — so it has no
//! honest place to add latency, and it does not get one). A real summarizer takes real
//! wall-clock time; without an artificial delay here, this local, in-process daemon would answer
//! so fast that `compaction.spec.ts`'s "the compacting state appears" assertion
//! (`data-chat-kind="compacting"`, compaction.md §9.1 item 3) would usually poll past it before
//! Playwright's DOM read ever lands — `web/tests/e2e/chat.spec.ts`'s own header doc records the
//! identical race for its "echo appears before any frame leaves" claim, and this file avoids it
//! deliberately rather than shipping a flaky assertion.
//!
//! ## The `todo` tool (todo-plan.md Task 8), and why this file needed no new flag or mode
//!
//! `web/tests/e2e/todo.spec.ts` drives `todo` calls through this binary with **zero** changes to
//! `ToolCallSpec`, `step_script`, or `QueueIngredients::build` below: a plan's `tool_calls[].name`
//! and `.args` were already an arbitrary `String` and `serde_json::Value` (Task 2 of this plan,
//! long before the `todo` tool existed), and `QueueIngredients::build` already hands every turn
//! the REAL `hephaestus_core::catalog()` — which has carried `Todo`, appended last, since
//! todo-plan.md Task 3 landed (docs/design/todo.md §1.4). A plan file can therefore script a
//! `todo` call the identical way `write-file.json` scripts a `write` call: no example-code change
//! was needed here beyond this paragraph, which is what `todo-plan.md` Task 8's own text means by
//! "gains a scripted turn" — the turn is new, the mechanism serving it is not. This is also why
//! adding it costs no `scripts/check_boundaries.py` edit: `hephaestus_core` was already a
//! `DEV_ALLOWED` edge for this crate (see that script's own comment on the `"gateway": {"core"}`
//! row above this file's own module doc), for the unrelated reason that `AgentIngredients`'s
//! signature names `core` types `server` does not re-export — the `todo` tool rides an edge that
//! already existed, not a new one.
//!
//! `web/tests/plans/todo-turns.json` is the fixture: THREE separate turns, one `todo` call each
//! — three pending items, then the same three with the first marked `completed`, then an empty
//! list — rather than three calls inside one turn, deliberately: `todo.spec.ts`'s own flow
//! asserts the panel's state (and the method log) BETWEEN calls, and a `turn/submit` round trip
//! per call is what gives Playwright a real boundary to assert against instead of racing three
//! step-boundary events that a fast, local, in-process daemon could otherwise emit back to back
//! with nothing to poll between them (contrast `SUMMARIZE_DELAY` above, which exists because
//! compaction's own flow has no such natural per-call boundary to lean on). Each call is answered
//! by the real `Todo::execute`/`Todo::journal_mirror` (todo.md §2.3, §4.4), so every `ToolResult`
//! and every `JournalEvent::TodoUpdated` mirror on the wire is the real tool's real output, not a
//! stand-in — the same "only the model is scripted" discipline this file's own top-of-file doc
//! states for every other plan-driven flow.
//!
//! ## Skills (skills-plan.md Task 17), and why this file needed no new flag either
//!
//! `QueueIngredients::skills` overrides `AgentIngredients::skills`'s no-op default (skills.md
//! §5.2, Ruling S10) unconditionally — no `--skills-dir` flag, no mode switch — the same "reuse
//! what's already there" shape the `todo` tool paragraph above documents. `LiveIngredients`
//! (`crates/server/src/dispatch.rs`) is the production type this ports: `LiveSkillSource::new`
//! over `LocalFsOperations`, `home: None`. `home: None` is the deliberate choice, not an
//! oversight — `LiveSkillSource`'s own doc records that a `None` home yields the three
//! PROJECT-scoped roots only (`<project_root(cwd)>/.hephaestus|.claude|.agents/skills/`),
//! never the three global ones under `$HOME` (`core::instructions::RootChain`'s own doc). This
//! process's real `$HOME` may hold a real person's real `~/.claude/skills/` (this is a shared
//! dev machine, not a container); leaking that into a scripted, deterministic test daemon would
//! make the catalog depend on whoever's laptop CI happens to run on. Every `SkillSource::index`
//! call this file's `dispatch_submit_turn`/`dispatch_list_skills` (`crates/server/src/
//! dispatch.rs`) makes resolves against `summary.cwd` — which is always THIS process's own
//! `cwd` (`Server::set_workspace`, this file's own `run`, above) — so a Playwright test seeds
//! `<cwd>/.hephaestus/skills/<name>/SKILL.md` before spawning (`web/tests/harness.ts`'s new
//! `cwd` option, `web/tests/e2e/skills.spec.ts`) and the daemon needs no awareness that it is
//! being tested for skills at all: `index`/`read_body` scan whatever is really on disk, fresh,
//! exactly as `LiveSkillSource`'s own doc promises.
//!
//! This is safe for every OTHER plan-driven spec unchanged: `REPO_ROOT` (this checkout's own
//! working tree, `web/tests/harness.ts`'s default `daemonCwd`) has no `.hephaestus/skills/`,
//! `.claude/skills/` or `.agents/skills/` directory, and neither does any `workspace: "git"` /
//! `"plain"` fixture directory `spawnDaemon` mints fresh per call — so `index` always returns an
//! honestly empty `SkillIndex` for them, `render_catalog` appends no prelude message at all
//! (skills.md §4.3's "when the index is empty, no catalog message is appended" rule), and every
//! existing turn's own event sequence is byte-for-byte what it was before this override existed.
//!
//! ## `--subagents` (subagents-plan.md Task 11), and why the JSON plan needed no new shape
//!
//! A bare, `--plan`-only flag (an error alongside `--echo`, mirroring `--compaction-window`'s own
//! exclusivity check) — no value, the same shape as `--git-init`. It changes exactly two things
//! `QueueIngredients` answers, mirroring `LiveIngredients`'s own production split
//! (`crates/server/src/dispatch.rs`, subagents.md §8.4(a)/Constraint 17) member for member:
//! `catalog()` appends [`hephaestus_core::TaskTool`] iff the flag was given, and `subagents()`
//! reports [`SubagentConfig::enabled`] to match. **Absent (the default) is a bare
//! `SubagentConfig::default()` in every OTHER field too, except one deliberate departure**: this
//! file pairs `enabled: false` with `max_depth: 0, max_children_per_turn: 0`, not the library's
//! own defaults (`max_depth: 1`). `server::delegate::TurnDelegate::begin` (the production
//! `Delegate` every controls-bearing server wires unconditionally, `crates/server/src/
//! dispatch.rs`) has no SEPARATE `cfg.enabled` check of its own — `enabled` gates the catalog
//! and nothing else; depth and budget are independent numbers, so a TOML that merely omits
//! `[subagents]` (`enabled: false, max_depth: 1` — the library default) would let a scripted
//! call that bypasses the catalog gate (which is exactly what `web/tests/e2e/subagent.spec.ts`'s
//! negative flow deliberately does, to prove the gate is real) actually succeed at spawning a
//! child, depth 1 not exceeding a default max of 1 — the opposite of what that flow tests.
//! Zeroing both numbers here closes that gap for THIS fixture only (no `core`/`server` line
//! changes anywhere): `TurnDelegate::begin`'s own, unmodified depth check (step 1, subagents.md
//! §6.1) is what actually refuses the call, naming the limit it hit
//! (`DelegateRefusal::DepthExceeded::render`), which is exactly the deterministic `Failed`
//! result subagents-plan.md line 613's "Constraint 17 proof" needs.
//!
//! No new `PlanFile`/`StepSpec` shape, and no dedicated "subagent mode": a `task` call is an
//! ordinary `tool_calls` entry (`{"name": "task", "args": {"description", "prompt"}}`) like any
//! other tool, and `QueueIngredients::build`'s existing `turns` queue already serves whatever
//! calls `AgentIngredients::build` in whatever order they arrive — `dispatch_submit_turn`'s own
//! call for the parent's turn, then (only once a scripted `task` call actually spawns a child)
//! `TurnDelegate::begin`'s validation call and `TurnDelegate::run`'s real one, exactly the shape
//! `crates/server/tests/subagents_e2e.rs`'s own `SubagentQueueIngredients` already proved at the
//! `server`-crate layer — so a plan file that wants one delegated child queues THREE `turns`
//! entries (the parent's own two-step turn, one throwaway single-step turn for the discarded
//! validation build, then the child's own turn) for what is still exactly ONE client
//! `turn/submit` round trip; a plan whose scripted call is refused before any child exists
//! (`DepthExceeded`, above) queues only the parent's own turn, because `begin` returns before
//! ever calling `ingredients.build` a second time.
//!
//! ## `--mcp` (mcp-plan.md Task 16), and why this file needed no `hephaestus-mcp` edge
//!
//! A bare, `--plan`-only flag (an error alongside `--echo`, the same shape as `--subagents`/
//! `--git-init`). When present, `run` writes a REAL `.mcp.json` at the daemon process's own `cwd`
//! — two servers, `"fixture"` (pointing at THIS repo's `crates/mcp/examples/fixture_server.rs`,
//! built via `cargo build --example fixture_server -p hephaestus-mcp` if not already present next
//! to this binary) and `"dead"` (a command that cannot exist, `McpStatus::Unreachable` once
//! touched) — then wires a real `McpAdapter`/`PinStore` bundle over it. This crate's own
//! `DEV_ALLOWED` row is `{"core"}` only (this file's own header note on `--subagents`), and stays
//! that way: `setup_mcp` below never names `hephaestus_mcp` — it builds the bundle through a
//! THROWAWAY `hephaestus_server::LiveIngredients::with_mcp(...).mcp()` call, the one public seam
//! that produces `(Arc<dyn McpOperations>, Arc<PinStore>)` without this crate ever seeing
//! `hephaestus_mcp::pool::Pool` (which `hephaestus_server` alone depends on and does not
//! re-export) — no boundary edit, mcp-plan.md Task 16's own file list.
//!
//! `QueueIngredients::catalog`/`build`/`mcp` extend the SAME composition
//! `LiveIngredients::catalog` uses (`catalog_with(CatalogFeatures { mcp: true })`'s tail, with
//! `task` INSERTED ahead of it, at the base-catalog cut point, when both are on — base, `task`,
//! `mcp_search`, `mcp_call`) — `build`'s own tools list now reads `self.catalog()` rather than
//! the bare free function, so the two stay provably the same list Global Constraint 24 requires,
//! mirroring `LiveIngredients`'s own precedent exactly.
//!
//! `dispatch_submit_turn` (`crates/server/src/dispatch.rs`, mcp-plan.md Task 11's own comment
//! there) unconditionally REPLACES whatever `Policy` `AgentIngredients::build` returned with a
//! fresh `PinningPolicy`-wrapped `AllowlistPolicy` whenever `AgentIngredients::mcp()` answers
//! `Some` — so `QueueIngredients::build`'s own `Box::new(AllowlistPolicy::v1())` is exactly right
//! (real approval/pin behaviour is wired centrally, not duplicated here), the identical shape
//! `crates/server/tests/mcp.rs`'s own `McpFixtureIngredients` relies on.
//!
//! `QueueIngredients::pins` answers that same bundle's `PinStore` (the T2b brief): the store also
//! holds the bash prefixes and web hosts an "Allow always" remembers, and `approval/remembered` reads
//! `AgentIngredients::pins()` alone, so `--mcp` is also what gives a scripted daemon something for
//! Settings to list (`web/tests/e2e/remembered-approvals.spec.ts`). Without `--mcp` there is no store
//! and that method answers an empty list.
//!
//! ## `--hooks` (hooks-plan.md Task 13), and why this file needed no `hephaestus-hooks` edge
//!
//! A bare, `--plan`-only flag (an error alongside `--echo`, the pattern `--mcp` uses). When
//! present, `run` writes a REAL `hooks.json` at **`state_dir.join("hooks.json")`** — NOT this
//! process's own `cwd`, which is where `--mcp`'s `.mcp.json` goes: `.mcp.json` is *project*
//! scope, `hooks.json` is *user* scope (hooks.md §5.1), `$HEPH_STATE_DIR/hooks.json`, exactly
//! where Task 11's `cli` loader reads it. A daemon started with the file at `cwd` would load no
//! hooks at all, with no diagnosis — the exact failure this sentence exists to prevent.
//!
//! Two `PreToolUse` handlers, both `crates/hooks/examples/`'s own fixture binaries (built via
//! `cargo build --example NAME -p hephaestus-hooks` if not already present next to this one —
//! the same on-demand build [`fixture_server_path`] already does for `--mcp`'s own fixture):
//! `matcher: "Bash"` → `block` (a fixed exit 2 with a fixed stderr line), always denying a real
//! `bash` call; `matcher: "Read"` → `slow` (sleeps past `HOOK_TIMEOUT_DEFAULT`), narrowing a
//! `read` call — which `AllowlistPolicy` allows unconditionally, hooks.md §5.4's own translated
//! wire names for both — into `HookNarrowing::ToAsk` (hooks.md §6.1's fail-to-`Ask` ruling: a
//! timed-out `PreToolUse` handler degrades to a real approval, never a silent `Allow` and never
//! a bricked session). `web/tests/e2e/hooks.spec.ts` selects between the two by tool choice
//! alone — a `bash` call for the first, a `read` call for the second — never by editing this
//! file's own fixed `hooks.json` content.
//!
//! This crate's own `DEV_ALLOWED` row stays `{"core"}` (this file's own header note on
//! `--subagents`/`--mcp`): `setup_hooks` below never names `hephaestus_hooks` — it reaches the
//! loaded config only through `hephaestus_server::{HookConfig, load_hooks_config}`,
//! hooks-plan.md Global Constraint 5's own re-export and the identical seam `cli`'s own loader
//! uses — so no `scripts/check_boundaries.py` edit is needed.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

use std::collections::VecDeque;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hephaestus_core::ingredients::SubagentConfig;
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, CatalogFeatures, DenyingApprover,
    LocalFsOperations, Policy, PrefixWitness, Provider, ProviderError, ProviderEvent,
    ProviderStream, RequestParams, SUMMARIZER_PROMPT, SessionConfig, ShapedRequest,
    ShapingDiagnostics, TaskTool, Tool, Usage, catalog, catalog_with,
};
use hephaestus_events::{
    BlobSource, ContentBlock, Delta, DrainMode, ModelContext, StopReason, ToolCallId, ToolCallRef,
};
use hephaestus_gateway::listen::Endpoint;
use hephaestus_gateway::{GatewayConfig, Listener, config, listen, registry};
use hephaestus_protocol::{Capabilities, ModelProfileView};
use hephaestus_server::{
    AgentConfig, AgentIngredients, CoreSystemClock, Dialect, EchoIngredients, HookConfig,
    LiveIngredients, LiveSkillSource, PinStore, Server, SessionStore, SkillSource, SystemClock,
    Timeouts, load_hooks_config, load_mcp_config,
};
use serde::Deserialize;
use serde_json::json;

/// The `(McpOperations adapter, pin store)` pair `AgentIngredients::mcp` hands `dispatch_submit_
/// turn` — this file's own header doc (the `--mcp` section) explains why it is built through a
/// throwaway `LiveIngredients` rather than this crate naming `hephaestus_mcp` directly.
type McpBundle = (Arc<dyn hephaestus_core::McpOperations>, Arc<PinStore>);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(message) = run(&args) {
        eprintln!("scripted_daemon: {message}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let db = flag_value(args, "--db").ok_or_else(|| "--db PATH is required".to_string())?;
    let listen_value = flag_value(args, "--listen")
        .ok_or_else(|| "--listen ws://IP:PORT is required".to_string())?;
    let plan_path = flag_value(args, "--plan");
    let echo = has_flag(args, "--echo");
    let assets_dir = flag_value(args, "--assets").map(PathBuf::from);
    // batch G3 (maintainer ruling 2026-08-30): computed before `assets_dir` moves into
    // `config` below, the same "no new flag" wiring as the real daemon's `server_for`
    // (`crates/cli/src/main.rs`) -- honors the same embedded-vs-configured split
    // `hephaestus_gateway::assets::build_id` implements for the production path.
    let build_id = hephaestus_gateway::assets::build_id(assets_dir.as_deref());

    let reported_protocol_version = match flag_value(args, "--protocol-version") {
        Some(raw) => Some(
            raw.parse::<u32>()
                .map_err(|_| format!("--protocol-version {raw:?} must be a whole number"))?,
        ),
        None => None,
    };
    let method_log_path = flag_value(args, "--method-log").map(PathBuf::from);
    let git_init = has_flag(args, "--git-init");
    // subagents-plan.md Task 11 (this file's own header doc has the full rationale): a bare,
    // `--plan`-only flag, the same shape as `--git-init`.
    let subagents = has_flag(args, "--subagents");
    // mcp-plan.md Task 16 (this file's own header doc has the full rationale): a bare,
    // `--plan`-only flag, the same shape as `--subagents`/`--git-init`.
    let mcp = has_flag(args, "--mcp");
    // hooks-plan.md Task 13 (this file's own header doc has the full rationale): a bare,
    // `--plan`-only flag, the pattern `--mcp` uses.
    let hooks = has_flag(args, "--hooks");
    // compaction-plan.md Task 14 (this file's own header doc has the full rationale): one flag,
    // two modes — `Some(N)` here, or `None` for every pre-existing `--plan` invocation.
    let compaction_window = match flag_value(args, "--compaction-window") {
        Some(raw) => Some(
            raw.parse::<u32>()
                .map_err(|_| format!("--compaction-window {raw:?} must be a whole number"))?,
        ),
        None => None,
    };

    if echo == plan_path.is_some() {
        return Err("exactly one of --echo or --plan FILE is required".to_string());
    }
    if echo && compaction_window.is_some() {
        return Err("--compaction-window requires --plan, not --echo".to_string());
    }
    if echo && subagents {
        return Err("--subagents requires --plan, not --echo".to_string());
    }
    if echo && mcp {
        return Err("--mcp requires --plan, not --echo".to_string());
    }
    if echo && hooks {
        return Err("--hooks requires --plan, not --echo".to_string());
    }

    let bind = match listen::parse(&listen_value) {
        Ok(Endpoint::Ws(addr)) => addr,
        Ok(Endpoint::Stdio) => {
            return Err("--listen stdio:// is not supported by this example".to_string());
        }
        Err(e) => return Err(e.to_string()),
    };

    let cwd = std::env::current_dir()
        .map_err(|e| format!("resolving the current directory: {e}"))?
        .canonicalize()
        .map_err(|e| format!("canonicalizing the current directory: {e}"))?;
    if git_init {
        init_fixture_repo(&cwd)?;
    }

    let db_abs = absolute_path(&cwd, Path::new(&db));
    let state_dir = resolve_state_dir()?;
    // mcp-plan.md Task 16 (this file's own header doc has the full rationale): writes a real
    // `.mcp.json` at `cwd` and wires a real `McpAdapter`/`PinStore` bundle over it, before the
    // listener starts accepting — the same "before any request could possibly arrive" ordering
    // `--git-init`'s own `init_fixture_repo` call above uses.
    let mcp_bundle = if mcp {
        Some(setup_mcp(&cwd, &state_dir)?)
    } else {
        None
    };
    // hooks-plan.md Task 13 (this file's own header doc has the full rationale): writes a real
    // `hooks.json` at `state_dir` — user scope, hooks.md §5.1 — never `cwd`, before the
    // listener starts accepting, the same "before any request could possibly arrive" ordering
    // `setup_mcp`'s own call immediately above uses.
    let hooks_config = if hooks {
        Some(setup_hooks(&state_dir)?)
    } else {
        None
    };

    let config = GatewayConfig {
        bind,
        cwd: cwd.clone(),
        db: db_abs.clone(),
        state_dir: state_dir.clone(),
        assets_dir,
        dev_origin: None,
        idle_shutdown: Some(config::IDLE_SHUTDOWN),
    };

    let mut listener = Listener::bind(config).map_err(|e| e.to_string())?;

    if let Some(path) = method_log_path {
        listener.set_method_log(method_log_observer(path)?);
    }

    // `Listener::bind` deliberately exposes no getter for the secret it minted (Global
    // Constraint 6 — a getter here is a leak waiting for a `dbg!`). Read it back the same way
    // `crates/gateway/tests/gateway_e2e.rs`'s own `read_published_secret` helper does: straight
    // off the just-published registry FILE, never through `registry::discover`. `discover`
    // performs a live `/healthz` probe (spec §6.4), and at this point in `main` the socket
    // `bind` opened is not yet being serviced — `run` (which starts the accept thread) has not
    // been called — so a probe here always observes `Discovery::Stale`, not `Live`; this is
    // Amendment A2's own documented window ("a client that connects in between waits in the
    // kernel's listen backlog rather than being refused") applied to a probe instead of a
    // plain connect.
    let cwd_string = cwd.to_string_lossy().into_owned();
    let record_path = state_dir
        .join("daemons")
        .join(format!("{}.json", registry::key_for_cwd(&cwd_string)));
    let raw = std::fs::read(&record_path).map_err(|e| {
        format!(
            "reading back the registry record `bind` just published at {}: {e}",
            record_path.display()
        )
    })?;
    let record: registry::DaemonRecord = serde_json::from_slice(&raw)
        .map_err(|e| format!("parsing the registry record `bind` just published: {e}"))?;
    let secret_hex = record.secret;

    // Amendment 5: the one machine-readable line this example ever writes to stdout, printed
    // exactly once, flushed, before `run` starts accepting.
    println!(
        "{}",
        json!({"listening": listener.local_addr().to_string(), "secret": secret_hex})
    );
    std::io::stdout()
        .flush()
        .map_err(|e| format!("flushing stdout: {e}"))?;

    let store = SessionStore::open(&db_abs, Box::new(SystemClock))
        .map_err(|e| format!("opening {}: {e}", db_abs.display()))?;

    let mut server = if echo {
        let mut server =
            Server::with_ingredients(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
        // server-collapse-plan.md Task 2: `with_ingredients` alone now advertises
        // `v1_with_controls`, like every construction — `--echo`'s whole point is a
        // deliberately degraded peer, so the downgrade is explicit here rather than a side
        // effect of which constructor was called (this file's own module doc has the
        // argument).
        server.set_capabilities(Capabilities::v1_without_loop());
        server
    } else {
        let plan_path = plan_path.expect("validated above: exactly one of --echo/--plan is set");
        let turns = load_plan(Path::new(&plan_path))?;
        Server::with_ingredients(
            store,
            Box::new(QueueIngredients::new(
                turns,
                compaction_window,
                subagents,
                mcp_bundle,
            )),
            Box::new(CoreSystemClock),
        )
    };
    server.set_workspace(cwd);
    if let Some(protocol_version) = reported_protocol_version {
        server.set_reported_protocol_version(protocol_version);
    }
    if let Some(build_id) = build_id {
        server.set_build_id(build_id);
    }
    // hooks-plan.md Task 13: wired once at startup, `cli`'s own `server_for` shape
    // (`Server::set_hooks`'s own doc) — `hooks_config` is already resolved by `setup_hooks`
    // above, so this is no IO.
    if let Some(hooks_config) = hooks_config {
        server.set_hooks(hooks_config);
    }

    listener.run(&mut server).map_err(|e| e.to_string())
}

/// Builds `--method-log PATH`'s observer: opens (creates/truncates) `path` once, then appends
/// one line per received method, flushing after every write so the harness can read the file
/// back immediately after driving frames (Task 2 test 6's own requirement). The `Mutex<File>`
/// is what makes this safe to hand to `Listener::set_method_log`, which may call it from
/// several connections' reader threads concurrently (`Listener::set_method_log`'s own doc).
fn method_log_observer(path: PathBuf) -> Result<impl Fn(&str) + Send + Sync + 'static, String> {
    let file = std::fs::File::create(&path)
        .map_err(|e| format!("creating --method-log file {}: {e}", path.display()))?;
    let file = Mutex::new(file);
    Ok(move |method: &str| {
        let mut file = file.lock().expect("the method-log mutex is never poisoned");
        // Best-effort, matching this file's other fire-and-forget IO (e.g. `handle_upgrade`'s
        // own `admitted_tx.send`): a write failure here must not take a connection's reader
        // thread down mid-parse.
        let _ = writeln!(file, "{method}");
        let _ = file.flush();
    })
}

/// `--git-init`'s implementation (this file's own header doc has the full rationale): `git
/// init`s `dir` and configures a fixed fixture identity. Fails loudly (never silently) — a
/// broken fixture repository must not quietly downgrade every turn's capture to
/// `VcsStatus::NoRepository`, which would make `diff.spec.ts`'s "real repository" flow pass for
/// the wrong reason.
fn init_fixture_repo(dir: &Path) -> Result<(), String> {
    run_git(dir, &["init", "--quiet"])?;
    run_git(dir, &["config", "user.name", "Hephaestus Fixture"])?;
    run_git(dir, &["config", "user.email", "fixture@localhost"])?;
    Ok(())
}

/// One `git` invocation for fixture setup only — never on the hot path a real capture takes
/// (that path is entirely `hephaestus_vcs::git::Git::run`'s, which this file does not, and may
/// not, call: see `init_fixture_repo`'s doc for why this crate has no such function to reuse).
fn run_git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            format!(
                "spawning `git {}` in {}: {e}",
                args.join(" "),
                dir.display()
            )
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "`git {}` in {} failed: {stderr}",
            args.join(" "),
            dir.display()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// `--mcp` (mcp-plan.md Task 16, this file's own header doc has the full rationale)
// ---------------------------------------------------------------------------------------

/// Finds the `fixture_server` example binary next to this one — `cargo build --example
/// scripted_daemon -p hephaestus-gateway` and `cargo build --example fixture_server -p
/// hephaestus-mcp` land in the SAME `target/<profile>/examples/` directory — building it first
/// if it is not already there (`web/tests/harness.ts`'s own build step, or a bare `cargo build
/// --workspace`, will usually have done this already; this is the honest fallback for whoever
/// runs this binary directly).
fn fixture_server_path() -> Result<PathBuf, String> {
    let mut path =
        std::env::current_exe().map_err(|e| format!("resolving this binary's own path: {e}"))?;
    path.pop();
    path.push("fixture_server");
    if !path.is_file() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = std::process::Command::new(cargo)
            .args([
                "build",
                "--example",
                "fixture_server",
                "-p",
                "hephaestus-mcp",
            ])
            .status()
            .map_err(|e| format!("spawning `cargo build --example fixture_server`: {e}"))?;
        if !status.success() {
            return Err("cargo build --example fixture_server failed".to_string());
        }
    }
    if !path.is_file() {
        return Err(format!("fixture_server must exist at {}", path.display()));
    }
    Ok(path)
}

/// Writes a real `.mcp.json` at `cwd` — one healthy server ("fixture", the real
/// `fixture_server` binary) and one deliberately unreachable one ("dead", a command that
/// cannot exist — `McpStatus::Unreachable` once touched, the same shape
/// `crates/server/tests/mcp.rs`'s own dead-server test uses) — then wires a real
/// `McpAdapter`/`PinStore` bundle over it (this file's own header doc explains why through a
/// throwaway `LiveIngredients` rather than this crate naming `hephaestus_mcp` directly).
fn setup_mcp(cwd: &Path, state_dir: &Path) -> Result<McpBundle, String> {
    let fixture = fixture_server_path()?;
    let mcp_json = json!({
        "mcpServers": {
            "fixture": { "command": fixture.to_string_lossy() },
            "dead": { "command": "/nonexistent/hephaestus-scripted-daemon-mcp-dead-server" }
        }
    });
    let bytes =
        serde_json::to_vec_pretty(&mcp_json).expect("a literal .mcp.json shape always serializes");
    std::fs::write(cwd.join(".mcp.json"), bytes)
        .map_err(|e| format!("writing {}/.mcp.json: {e}", cwd.display()))?;

    // The real, production loader (`hephaestus_mcp::config::load`, re-exported): no scope this
    // process itself needs to skip — `state_dir/mcp.json` (the user scope) simply does not
    // exist for a fresh, per-test `HEPH_STATE_DIR`, and this binary takes no `--mcp-config`
    // flag of its own, so `flag: None`. `env` is the real process environment — `${VAR}`
    // interpolation (mcp.md §4.4) has nothing to resolve in either server definition above, so
    // this is a faithful "no env needed" read rather than a stubbed one.
    let config = load_mcp_config(cwd, state_dir, None, &|name| std::env::var(name).ok());

    // A throwaway `AgentConfig`/`LiveIngredients` — never `build()`-called, never advertised as
    // this daemon's own provider: it exists ONLY to reach `LiveIngredients::with_mcp`, the one
    // public seam that opens exactly one `Pool`/`PinStore` pair (mcp.md §5.1's "one pool per
    // daemon") without this crate naming `hephaestus_mcp::pool::Pool` itself.
    let placeholder = AgentConfig {
        provider: hephaestus_server::ProviderProfile {
            dialect: Dialect::Openai,
            base_url: "http://127.0.0.1:0".to_string(),
            model: "scripted-daemon".to_string(),
            api_key: String::new(),
            max_output_tokens: 1,
            temperature: None,
            top_p: None,
            stop_sequences: vec![],
            context_window: None,
            reasoning_efforts: Vec::new(),
            reasoning_effort: None,
            reported_effort_default: None,
        },
        models: std::collections::BTreeMap::new(),
        timeouts: Timeouts::default(),
        subagents: SubagentConfig {
            enabled: false,
            max_depth: 0,
            max_children_per_turn: 0,
            // concurrent-turns-plan.md Task 9 — mechanical consequence of widening
            // `SubagentConfig` by one field, recorded rather than smoothed over: this file is
            // outside this task's own scope (`crates/core/` and `crates/server/` only), but a
            // struct literal that names every field breaks the workspace build otherwise.
            max_concurrent_children: 0,
        },
        concurrency: Default::default(),
        // auto-mode-plan.md Task 13 — mechanical consequence of widening `AgentConfig` by one
        // field, same as `concurrency`'s own comment just above: this fixture never touches
        // `Server::set_default_mode` directly, so `default_mode: None` is all it needs.
        permission: Default::default(),
    };
    // A SUBDIRECTORY of `state_dir`, not `state_dir.join("mcp-approvals.json")` directly (the
    // literal path mcp.md §6.4 names, and what `crates/cli/src/main.rs` actually uses in
    // production) — a REAL FINDING, flagged rather than silently worked around: `PinStore::
    // open`'s `verify_or_create_dir` refuses a containing directory that carries any group/
    // other permission bit, but `state_dir` itself (`$HEPH_STATE_DIR`, here a fresh per-test
    // directory the harness `mkdirSync`s) is created with the process's ordinary umask-derived
    // mode (0755 under this machine's own umask 022) — group/other-readable, so a bare
    // `state_dir.join("mcp-approvals.json")` refuses to open on a FRESH state dir. Production
    // `cli` (`ensure_daemons_dir_exists`, `crates/cli/src/main.rs`) creates that same
    // `state_dir` via a plain `create_dir_all` too, with no `mode(0o700)` of its own — only
    // `daemons/` (a CHILD of it) gets the restrictive mode — so this is reproducible outside
    // this fixture, not an artifact of the test harness. A dedicated `mcp/` subdirectory sidesteps
    // it HERE: `verify_or_create_dir`'s own `NotFound` branch creates a fresh directory at
    // `mode(0o700)` regardless of its parent's mode, so this is stable independent of `state_dir`'s
    // own permissions either way.
    let pin_dir = state_dir.join("mcp");
    let ingredients = LiveIngredients::new(placeholder, None)
        .with_mcp(config, pin_dir.join("mcp-approvals.json"))
        .map_err(|e| format!("opening the MCP pin store: {e}"))?;
    ingredients
        .mcp()
        .ok_or_else(|| "LiveIngredients::with_mcp must wire an mcp() bundle".to_string())
}

// ---------------------------------------------------------------------------------------
// `--hooks` (hooks-plan.md Task 13, this file's own header doc has the full rationale)
// ---------------------------------------------------------------------------------------

/// Finds one of `crates/hooks/examples/`'s fixture hook binaries next to this one —
/// [`fixture_server_path`]'s own shape, one crate over (`hephaestus-hooks` rather than
/// `hephaestus-mcp`): `cargo build --example scripted_daemon -p hephaestus-gateway` and
/// `cargo build --example NAME -p hephaestus-hooks` land in the SAME
/// `target/<profile>/examples/` directory, so this looks there first and builds on demand —
/// hooks-plan.md Global Constraint 23: required by the suite, must fail loudly when absent,
/// never silently skipped.
fn fixture_hook_path(name: &str) -> Result<PathBuf, String> {
    let mut path =
        std::env::current_exe().map_err(|e| format!("resolving this binary's own path: {e}"))?;
    path.pop();
    path.push(name);
    if !path.is_file() {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
        let status = std::process::Command::new(cargo)
            .args(["build", "--example", name, "-p", "hephaestus-hooks"])
            .status()
            .map_err(|e| {
                format!("spawning `cargo build --example {name} -p hephaestus-hooks`: {e}")
            })?;
        if !status.success() {
            return Err(format!(
                "cargo build --example {name} -p hephaestus-hooks failed"
            ));
        }
    }
    if !path.is_file() {
        return Err(format!(
            "fixture hook `{name}` must exist at {}",
            path.display()
        ));
    }
    Ok(path)
}

/// Writes a real `hooks.json` at `state_dir` — user scope (hooks.md §5.1), never this
/// process's own `cwd`, which is `--mcp`'s `.mcp.json` project-scope location instead (this
/// file's own header doc explains the distinction) — then loads it back through
/// `hephaestus_server::load_hooks_config`, the one re-export hooks-plan.md Global Constraint 5
/// licenses `cli` and this file both to call instead of naming `hephaestus_hooks` directly.
///
/// Two `PreToolUse` handlers, quote-wrapped (`config.rs`'s splitter strips the grouping quotes,
/// hooks.md §5.1, so a path containing whitespace still works — the same shape
/// `crates/server/tests/hooks.rs`'s own `command_handler` helper uses): `matcher: "Bash"` →
/// `block` (a fixed exit 2 with a fixed stderr line), always denying a real `bash` call;
/// `matcher: "Read"` → `slow` (sleeps past `HOOK_TIMEOUT_DEFAULT`), narrowing a `read` call —
/// which `AllowlistPolicy` allows unconditionally — into `HookNarrowing::ToAsk` (hooks.md
/// §6.1's fail-to-`Ask` ruling). `web/tests/e2e/hooks.spec.ts` selects between the two by tool
/// choice alone, never by editing this fixed content.
fn setup_hooks(state_dir: &Path) -> Result<HookConfig, String> {
    let block = fixture_hook_path("block")?;
    let slow = fixture_hook_path("slow")?;
    let hooks_json = json!({
        "hooks": {
            "PreToolUse": [
                {
                    "matcher": "Bash",
                    "hooks": [
                        { "type": "command", "command": format!("\"{}\"", block.display()) }
                    ]
                },
                {
                    "matcher": "Read",
                    "hooks": [
                        { "type": "command", "command": format!("\"{}\"", slow.display()) }
                    ]
                }
            ]
        }
    });
    let bytes = serde_json::to_vec_pretty(&hooks_json)
        .expect("a literal hooks.json shape always serializes");
    let hooks_path = state_dir.join("hooks.json");
    std::fs::write(&hooks_path, bytes)
        .map_err(|e| format!("writing {}: {e}", hooks_path.display()))?;
    let (config, _notices) = load_hooks_config(&hooks_path)
        .map_err(|e| format!("loading {}: {e}", hooks_path.display()))?;
    Ok(config)
}

// ---------------------------------------------------------------------------------------
// Bare argv parsing (no `clap`, matching `cli`'s own bare-scan discipline)
// ---------------------------------------------------------------------------------------

fn flag_value(args: &[String], name: &str) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == name
            && let Some(value) = rest.next()
        {
            return Some(value.clone());
        }
    }
    None
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|arg| arg == name)
}

fn absolute_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// `$HEPH_STATE_DIR` (default `$HOME/.hephaestus`) — mirrors `cli::resolve_state_dir`'s own
/// rules (an empty value is treated as unset; a relative value is rejected) without depending
/// on `cli`, which this crate may not (`ALLOWED["gateway"]` names `server`/`protocol`/`events`
/// only).
fn resolve_state_dir() -> Result<PathBuf, String> {
    match std::env::var("HEPH_STATE_DIR") {
        Ok(value) if !value.is_empty() => {
            let path = PathBuf::from(&value);
            if !path.is_absolute() {
                return Err(format!(
                    "HEPH_STATE_DIR must be an absolute path, got {value:?}"
                ));
            }
            Ok(path)
        }
        _ => {
            let home = std::env::var("HOME")
                .map_err(|_| "HOME is not set and HEPH_STATE_DIR is not set".to_string())?;
            Ok(PathBuf::from(home).join(".hephaestus"))
        }
    }
}

// ---------------------------------------------------------------------------------------
// The plan file format and its runtime translation
// ---------------------------------------------------------------------------------------

/// `--plan FILE`'s top-level shape: one [`TurnPlan`] per `turn/submit`, popped in file order.
#[derive(Deserialize)]
struct PlanFile {
    turns: Vec<TurnPlanSpec>,
}

#[derive(Deserialize)]
struct TurnPlanSpec {
    #[serde(default)]
    steps: Vec<StepSpec>,
    #[serde(default)]
    when_exhausted: WhenExhaustedSpec,
}

#[derive(Deserialize)]
struct StepSpec {
    /// Zero or more assistant text blocks, rendered before any tool call in this step.
    #[serde(default)]
    blocks: Vec<String>,
    /// Zero or more tool calls this step's `AssistantMessage` proposes.
    #[serde(default)]
    tool_calls: Vec<ToolCallSpec>,
    stop_reason: StopReasonSpec,
    /// compaction-plan.md Task 14: the reported `usage.input` on this step's `Finished` event,
    /// or `None` for every plan written before this field existed (`#[serde(default)]`, so
    /// `echo.json`/`write-file.json`/every pre-existing fixture parses unchanged and keeps
    /// reporting no usage at all — `step_script`'s own prior behavior). This is compaction.md
    /// §2.3's own `MetricSample::Tokens { input }` source: the preventive trigger has no other
    /// way to see growth than a provider that actually reports one.
    #[serde(default)]
    usage_input: Option<u64>,
    /// observability-plan.md Task 7: the reported `usage.output` on this step's `Finished`
    /// event, or `None` to keep the pre-existing hardcoded `5` (`#[serde(default)]`, so every
    /// plan written before this field existed parses unchanged and keeps reporting the same
    /// constant `step_script` always has). Folded into `spec.usage_input.map(...)` alongside
    /// `usage_cache_read`/`usage_cache_write` below — all three are ignored (usage stays `None`)
    /// when `usage_input` itself is absent, exactly compaction-plan.md Task 14's own rule for
    /// this field.
    #[serde(default)]
    usage_output: Option<u64>,
    /// observability-plan.md Task 7: the reported `usage.cache_read` on this step's `Finished`
    /// event, or `None` to keep the pre-existing hardcoded `0`. This is also what
    /// `cache` is derived from below (observability.md §3.4): `> 0` yields a real cache hit.
    #[serde(default)]
    usage_cache_read: Option<u64>,
    /// observability-plan.md Task 7: the reported `usage.cache_write` on this step's `Finished`
    /// event, or `None` to keep the pre-existing hardcoded `0`.
    #[serde(default)]
    usage_cache_write: Option<u64>,
    /// observability-plan.md Task 7: streamed text fragments, emitted as `ProviderEvent::Delta`
    /// events before this step's `BlockFinished` blocks, so a scripted step can produce real
    /// `StreamDelta` events, a real TTFT and a real decode interval (`crates/core/src/step.rs`'s
    /// `first_delta_at`, which is `None` — and so never appended as a `TimeToFirstToken`
    /// latency sample — for any step whose plan omits this field, exactly today's behavior).
    #[serde(default)]
    deltas: Vec<String>,
}

#[derive(Deserialize)]
struct ToolCallSpec {
    id: String,
    name: String,
    args: serde_json::Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum StopReasonSpec {
    EndTurn,
    ToolUse,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum WhenExhaustedSpec {
    #[default]
    Panic,
    KeepPolling {
        #[serde(default)]
        end_when_context_mentions: Option<String>,
    },
}

fn load_plan(path: &Path) -> Result<Vec<TurnPlan>, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("reading plan file {}: {e}", path.display()))?;
    let file: PlanFile = serde_json::from_slice(&bytes)
        .map_err(|e| format!("parsing plan file {}: {e}", path.display()))?;
    Ok(file.turns.into_iter().map(turn_plan).collect())
}

fn turn_plan(spec: TurnPlanSpec) -> TurnPlan {
    TurnPlan {
        steps: spec.steps.into_iter().map(step_script).collect(),
        when_exhausted: match spec.when_exhausted {
            WhenExhaustedSpec::Panic => WhenExhausted::Panic,
            WhenExhaustedSpec::KeepPolling {
                end_when_context_mentions,
            } => WhenExhausted::KeepPolling {
                end_when_context_mentions,
            },
        },
    }
}

fn step_script(spec: StepSpec) -> StepScript {
    let mut events: StepScript = Vec::new();
    // observability-plan.md Task 7: every scripted `Delta` lands before this step's
    // `BlockFinished` blocks -- a plan with no `deltas` field emits none, unchanged from
    // today's behavior (`ProviderEvent::Delta` was never emitted at all before this task).
    for text in spec.deltas {
        events.push(Ok(ProviderEvent::Delta {
            block: 0,
            delta: Delta::Text { text },
        }));
    }
    let mut block = 0u32;
    for text in spec.blocks {
        events.push(Ok(ProviderEvent::BlockFinished {
            block,
            content: ContentBlock::text(text),
        }));
        block += 1;
    }
    for (slot, call) in spec.tool_calls.into_iter().enumerate() {
        events.push(Ok(ProviderEvent::ToolCallParsed {
            block,
            call: ToolCallRef {
                id: ToolCallId::new(call.id),
                slot: u16::try_from(slot).unwrap_or(u16::MAX),
                name: call.name,
                args: call.args,
            },
        }));
        block += 1;
    }
    let stop_reason = match spec.stop_reason {
        StopReasonSpec::EndTurn => StopReason::EndTurn,
        StopReasonSpec::ToolUse => StopReason::ToolUse,
    };
    // compaction-plan.md Task 14: `output: 5`/`cache_read: 0`/`cache_write: 0` mirror
    // `crates/core/src/turn.rs`'s own `finished_with_usage` test helper — an arbitrary small
    // constant, not a demo fact; only `input` (compaction.md §2.4's own reserved word) matters
    // to the preventive trigger. observability-plan.md Task 7: `usage_output`/
    // `usage_cache_read`/`usage_cache_write` let a plan override those same three constants,
    // defaulting to the pre-existing `5`/`0`/`0` when absent, so every plan file written before
    // this task exists parses and behaves byte-identically.
    let usage = spec.usage_input.map(|input| Usage {
        input,
        output: spec.usage_output.unwrap_or(5),
        cache_read: spec.usage_cache_read.unwrap_or(0),
        cache_write: spec.usage_cache_write.unwrap_or(0),
    });
    // observability-plan.md Task 7 (mirrors `crates/providers/src/normalize/openai.rs:574-598`
    // deliberately, so this fixture cannot script a usage/cache pair a real provider could not
    // produce): a plan that reports no usage at all reports no cache measurement either --
    // `unreported: true`, byte-identical to this file's pre-existing hardcoded `Finished`. A
    // plan that reports usage derives a real hit/miss from `cache_read`.
    let cache = match &usage {
        None => CacheObservation {
            hit: false,
            unreported: true,
        },
        Some(u) => CacheObservation {
            hit: u.cache_read > 0,
            unreported: false,
        },
    };
    events.push(Ok(ProviderEvent::Finished {
        stop_reason,
        usage,
        cache,
    }));
    events
}

// observability-plan.md Task 7's own "Tests first" block: `step_script` is a pure
// `StepSpec -> StepScript` function, so these drive it directly rather than through a spawned
// daemon.
#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal `StepSpec`: no blocks, no tool calls, no usage, no deltas, `end_turn`. Each
    /// test overrides only the fields it cares about.
    fn minimal_spec() -> StepSpec {
        StepSpec {
            blocks: Vec::new(),
            tool_calls: Vec::new(),
            stop_reason: StopReasonSpec::EndTurn,
            usage_input: None,
            usage_output: None,
            usage_cache_read: None,
            usage_cache_write: None,
            deltas: Vec::new(),
        }
    }

    /// The `Finished` event is always the last one `step_script` pushes.
    fn finished_of(events: StepScript) -> (Option<Usage>, CacheObservation) {
        match events
            .into_iter()
            .last()
            .expect("step_script always emits at least Finished")
        {
            Ok(ProviderEvent::Finished { usage, cache, .. }) => (usage, cache),
            other => panic!("expected the last event to be Finished, got {other:?}"),
        }
    }

    /// No `usage_*` fields at all: `usage` stays `None` and `cache` is unchanged from this
    /// file's pre-existing hardcoded `{ hit: false, unreported: true }` — the byte-identical
    /// behavior every plan written before this task exists depends on.
    #[test]
    fn no_usage_fields_yields_usage_none_and_cache_unreported() {
        let (usage, cache) = finished_of(step_script(minimal_spec()));
        assert_eq!(usage, None);
        assert_eq!(
            cache,
            CacheObservation {
                hit: false,
                unreported: true,
            }
        );
    }

    /// Only `usage_input` set (compaction-plan.md Task 14's own shape, predating this task):
    /// `output`/`cache_read`/`cache_write` keep their pre-existing hardcoded `5`/`0`/`0`.
    #[test]
    fn only_usage_input_keeps_output_5_0_0() {
        let spec = StepSpec {
            usage_input: Some(42),
            ..minimal_spec()
        };
        let (usage, cache) = finished_of(step_script(spec));
        assert_eq!(
            usage,
            Some(Usage {
                input: 42,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            })
        );
        assert_eq!(
            cache,
            CacheObservation {
                hit: false,
                unreported: false,
            }
        );
    }

    /// `usage_cache_read > 0` derives a real cache hit (observability.md §3.4 state 2).
    #[test]
    fn cache_read_positive_yields_hit() {
        let spec = StepSpec {
            usage_input: Some(100),
            usage_cache_read: Some(64),
            ..minimal_spec()
        };
        let (usage, cache) = finished_of(step_script(spec));
        assert_eq!(
            usage,
            Some(Usage {
                input: 100,
                output: 5,
                cache_read: 64,
                cache_write: 0,
            })
        );
        assert_eq!(
            cache,
            CacheObservation {
                hit: true,
                unreported: false,
            }
        );
    }

    /// Usage present but `usage_cache_read: 0` derives an attributed miss, not "unreported"
    /// (observability.md §3.4's third table row).
    #[test]
    fn cache_read_zero_with_usage_yields_attributed_miss() {
        let spec = StepSpec {
            usage_input: Some(100),
            usage_cache_read: Some(0),
            ..minimal_spec()
        };
        let (usage, cache) = finished_of(step_script(spec));
        assert_eq!(
            usage,
            Some(Usage {
                input: 100,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            })
        );
        assert_eq!(
            cache,
            CacheObservation {
                hit: false,
                unreported: false,
            }
        );
    }

    /// `deltas` produce `ProviderEvent::Delta` events, in order, before this step's
    /// `BlockFinished` blocks.
    #[test]
    fn deltas_precede_block_finished_in_event_order() {
        let spec = StepSpec {
            blocks: vec!["Hello".to_string()],
            deltas: vec!["Hel".to_string(), "lo".to_string()],
            ..minimal_spec()
        };
        let events = step_script(spec);
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match e {
                Ok(ProviderEvent::Delta { .. }) => "delta",
                Ok(ProviderEvent::BlockFinished { .. }) => "block_finished",
                Ok(ProviderEvent::Finished { .. }) => "finished",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["delta", "delta", "block_finished", "finished"]);
        assert_eq!(
            events[0],
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "Hel".to_string(),
                },
            })
        );
        assert_eq!(
            events[1],
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "lo".to_string(),
                },
            })
        );
    }

    /// observability-plan.md Task 7: `web/tests/plans/trace-session.json` -- the fixture
    /// Task 9's Playwright spec drives -- parses as a `PlanFile` and turns into three
    /// [`TurnPlan`]s, exercised here the same way `load_plan` exercises every other plan file
    /// under `web/tests/plans/`.
    #[test]
    fn trace_session_plan_parses_into_three_turns() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/tests/plans/trace-session.json");
        let turns = load_plan(&path).expect("trace-session.json should parse as a PlanFile");
        assert_eq!(turns.len(), 3);
    }

    /// The T3b brief: `web/tests/plans/ask-user.json` -- the scenario
    /// `web/tests/e2e/ask-user.spec.ts` drives -- is ONE turn whose first step calls `ask_user`
    /// with one question and three options and whose second step ends the turn, and it is a plan
    /// this daemon can actually serve. It needs no new flag or mode (the `todo` paragraph of this
    /// file's header): the tool call is an ordinary scripted one, answered by the REAL tool over
    /// the REAL catalog, so what must hold is that the catalog carries `ask_user` (or the call
    /// would be refused as an unknown tool and the spec would wait for a card that never comes) and
    /// that the arguments sit inside the limits `ask_user` enforces on a call (or it would refuse
    /// them). The limits are restated, not imported: `hephaestus_tools::tools::ask_user`'s
    /// `ASK_USER_*` consts are not re-exported through `core`, the only tools-side edge this
    /// crate has.
    #[test]
    fn ask_user_plan_scripts_one_question_with_three_options() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/tests/plans/ask-user.json");
        let turns = load_plan(&path).expect("ask-user.json should parse as a PlanFile");
        assert_eq!(turns.len(), 1, "one turn: the spec submits once per daemon");
        let steps = &turns[0].steps;
        assert_eq!(steps.len(), 2, "one step asks, the next ends the turn");

        let call = steps[0]
            .iter()
            .find_map(|event| match event {
                Ok(ProviderEvent::ToolCallParsed { call, .. }) => Some(call),
                _ => None,
            })
            .expect("the first step proposes a tool call");
        assert_eq!(call.name, hephaestus_core::ASK_USER_TOOL_NAME);
        assert!(
            catalog()
                .iter()
                .any(|tool| tool.name() == hephaestus_core::ASK_USER_TOOL_NAME),
            "the catalog this daemon serves every turn must carry ask_user"
        );
        assert!(
            steps[1].iter().any(|event| matches!(
                event,
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::EndTurn,
                    ..
                })
            )),
            "the second step ends the turn once the answer is in"
        );

        let questions = call.args["questions"]
            .as_array()
            .expect("`questions` is an array");
        assert_eq!(questions.len(), 1, "one question");
        let options = questions[0]["options"]
            .as_array()
            .expect("`options` is an array");
        assert_eq!(options.len(), 3, "three options");
        let labels: Vec<&str> = options
            .iter()
            .map(|option| option["label"].as_str().expect("every option has a label"))
            .collect();
        let mut distinct = labels.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(
            distinct.len(),
            labels.len(),
            "labels are unique: {labels:?}"
        );
        // `ASK_USER_MAX_HEADER_CHARS` (claude-code's `AskUserQuestion` schema: a header fits a
        // 12-character chip).
        let header = questions[0]["header"]
            .as_str()
            .expect("the question carries a header, so the spec can see the chip");
        assert!(header.chars().count() <= 12, "header too long: {header:?}");
    }

    /// The T2b brief: `approval/remembered` answers from `AgentIngredients::pins()`, and
    /// `Server::dispatch_remembered_approvals` — unlike `turn_seam_inputs` — does not fall back to
    /// `mcp()`'s store, so a `--mcp` daemon whose ingredients override `mcp()` alone would list
    /// nothing and refuse every `remove`, and `web/tests/e2e/remembered-approvals.spec.ts` could never
    /// see the command it just approved. `pins()` must answer the SAME `Arc` the bundle holds (never a
    /// second store over the file — webfetch-plan.md Global Constraint 18), and nothing without
    /// `--mcp`, the trait's own default.
    #[test]
    fn pins_answers_the_mcp_bundles_own_store_and_nothing_without_one() {
        let without = QueueIngredients::new(Vec::new(), None, false, None);
        assert!(without.pins().is_none(), "no --mcp, no store");

        // A directory that does not exist yet: `PinStore::open` creates it at mode 0700, which is
        // the one mode it accepts (this file's own `setup_mcp` comment has the finding).
        let dir = std::env::temp_dir().join(format!("scripted-daemon-pins-{}", std::process::id()));
        let store = Arc::new(
            PinStore::open_without_mcp(dir.join("mcp-approvals.json"))
                .expect("a fresh directory opens a pin store"),
        );
        let ops: Arc<dyn hephaestus_core::McpOperations> = Arc::new(hephaestus_core::NoMcpServers);
        let with = QueueIngredients::new(Vec::new(), None, false, Some((ops, Arc::clone(&store))));
        let pins = with
            .pins()
            .expect("--mcp opened a store, so pins() answers it");
        assert!(
            Arc::ptr_eq(&pins, &store),
            "the SAME store the bundle holds, not a second one over the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---------------------------------------------------------------------------------------
// ScriptedProvider / QueueIngredients — ported in shape from
// `crates/tui/tests/end_to_end.rs`'s section 7 (`ScriptedProvider`, `QueueIngredients`,
// `TurnPlan`, `WhenExhausted`, `poll_step`, `end_turn_script`), generalized from in-test Rust
// literals to this file's JSON plan format. Not a byte-for-byte copy: the packet handed to this
// task's implementer did not carry that section's source verbatim (a brief defect reported
// separately), so this is a from-scratch, shape-equivalent port built from the fields
// `QueueIngredients::build`'s own call site names (`steps`, `when_exhausted`,
// `context_mentions_needle`, `next_poll`) and from `hephaestus_core::catalog()` /
// `AllowlistPolicy::v1()` / `DrainMode::OneAtATime`, which Task 2's own text specifies.
// ---------------------------------------------------------------------------------------

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;

enum WhenExhausted {
    /// Running out of scripted steps is a defect in the plan, not a case — panics the turn
    /// thread loudly rather than silently returning something a real turn never would.
    Panic,
    /// Keeps the turn open with an improvised, always-allowlisted `bash echo` step, one
    /// boundary poll after another, until `end_when_context_mentions` (if given) appears in
    /// the model context — the mechanism a `turn/interrupt` or `turn/steer` test drives against
    /// (Task 2 test 4; tui-crate-plan.md's Playwright mechanism 2).
    KeepPolling {
        end_when_context_mentions: Option<String>,
    },
}

struct TurnPlan {
    steps: Vec<StepScript>,
    when_exhausted: WhenExhausted,
}

/// One improvised keep-the-turn-open step: an ALLOWLISTED `bash echo` call (so it runs without
/// an approval — nothing here steals the single approval a plan test may already have pending)
/// and `ToolUse`, so the turn takes another boundary poll.
fn poll_step(call_id: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("still working"),
        }),
        Ok(ProviderEvent::ToolCallParsed {
            block: 1,
            call: ToolCallRef {
                id: ToolCallId::new(call_id),
                slot: 0,
                name: "bash".to_string(),
                args: json!({ "command": "echo still-working" }),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: None,
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        }),
    ]
}

/// compaction-plan.md Task 14: how long `stream` sleeps before answering a summarization
/// request — this file's own header doc has the full rationale (tier 2's provider round trip is
/// the one genuinely blocking call a compaction pass makes; without an artificial delay this
/// local, in-process daemon answers too fast for `compaction.spec.ts`'s "compacting state
/// appears" assertion to reliably observe it). PROVENANCE: NONE — not a measured real-provider
/// latency; long enough to survive Playwright's default polling interval comfortably, short
/// enough that it does not meaningfully slow the suite.
const SUMMARIZE_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// compaction-plan.md Task 14's tier 2 fixture: the fixed reply `ScriptedProvider::stream`
/// returns for exactly the request `shape` marked `summarizing` — never popped off the ordinary
/// `steps` queue (see `summarizing`'s own doc). Answers compaction.md §4.6's four audit checks
/// on purpose, not by accident: terminal (`StopReason::EndTurn`), tool-free (no
/// `ToolCallParsed`), non-empty (one short text block), and net-smaller than anything this
/// file's own compaction plan ever shadows — every scripted tool call in the fixture this mode
/// is built for reads a path that does not exist, so its `ToolResult` is always at least a real
/// error message's worth of bytes; two is comfortably under any of them. `usage: Some(_)` so the
/// `compacted` row's own token delta (`tokens_before -> tokens_after`, compaction.md §9.1 item
/// 4) has something real to show — `output: 40` is this file's own stand-in for "the summary
/// cost 40 tokens", not a measured fact.
fn summary_response_script() -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("ok"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: Some(Usage {
                input: 300,
                output: 40,
                cache_read: 0,
                cache_write: 0,
            }),
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        }),
    ]
}

/// The step that ends a turn once `KeepPolling`'s needle has been seen.
fn end_turn_script() -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: None,
            cache: CacheObservation {
                hit: false,
                unreported: true,
            },
        }),
    ]
}

/// `true` when `needle` appears anywhere in `ctx`'s `Debug` rendering. `ModelContext` has no
/// public constructor and no `Serialize` impl (events crate invariant: the closed surface
/// crosses no boundary except through `project()`), so `Debug` is the one textual rendering
/// available to a caller outside `events`/`core` — adequate here because every needle this
/// binary's plans use is model-visible text a `Debug` dump necessarily contains.
///
/// **`needle` must carry no newline.** `{ctx:?}`'s `Debug` formatting escapes a `String`
/// field's control characters (a newline becomes the two characters `\`+`n`), so a needle
/// containing a REAL newline byte can never match — see [`summarizer_needle`]'s own doc for the
/// bug this caused and how it is avoided.
fn context_mentions(ctx: &ModelContext, needle: &str) -> bool {
    format!("{ctx:?}").contains(needle)
}

/// compaction-plan.md Task 14's own discriminator needle: `SUMMARIZER_PROMPT`'s first line,
/// computed at runtime rather than duplicated as a second string literal that could drift from
/// it. `SUMMARIZER_PROMPT` (`crates/core/src/prompt.rs`) is multi-paragraph and contains real
/// newline bytes; passing it to [`context_mentions`] directly never matches, because
/// `ModelContext`'s `Debug` rendering escapes those bytes to the two characters `\`+`n` while
/// the needle itself still carries the raw byte — a real bug this file shipped with once,
/// found by `compaction.spec.ts`'s own automatic-pass flow rendering `tokens_after: 5` (every
/// ordinary step's own `output: 5`) instead of `summary_response_script`'s `output: 40`,
/// because `stream` never saw `summarizing = true` and fell through to popping the plan's own
/// final queued step as if it were tier 2's answer. The first line alone has no newline and is
/// still unique to the summarization system prompt — no ordinary session prompt this binary
/// ever constructs contains it.
fn summarizer_needle() -> &'static str {
    SUMMARIZER_PROMPT
        .lines()
        .next()
        .expect("SUMMARIZER_PROMPT is non-empty")
}

/// A per-turn scripted [`Provider`]: each `stream()` call pops the next step's script off a
/// shared queue, or falls back to [`TurnPlan::when_exhausted`] once the queue runs dry.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
    when_exhausted: WhenExhausted,
    context_mentions_needle: AtomicBool,
    next_poll: AtomicU64,
    /// compaction-plan.md Task 14's tier 2 discriminator (this file's own header doc has the
    /// full rationale): `true` for exactly the one request `shape` most recently saw whose
    /// system prompt is `SUMMARIZER_PROMPT` — `core::compaction::summarize`'s own narrowed
    /// request (compaction.md §4.5), issued through this SAME `Provider`. Set in `shape` (the
    /// only method that sees the request's `ModelContext`), read in `stream` (which does not).
    summarizing: AtomicBool,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-daemon"
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        _params: &RequestParams,
        _blobs: &dyn BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        if let WhenExhausted::KeepPolling {
            end_when_context_mentions: Some(needle),
        } = &self.when_exhausted
        {
            self.context_mentions_needle
                .store(context_mentions(ctx, needle), Ordering::Relaxed);
        }
        // compaction-plan.md Task 14: re-evaluated on EVERY request, so an ordinary turn step
        // that follows a summarization request correctly clears this back to `false` — see
        // `summarizing`'s own doc. `summarizer_needle()`, not `SUMMARIZER_PROMPT` directly —
        // see that function's own doc for the newline-escaping bug this avoids.
        self.summarizing.store(
            context_mentions(ctx, summarizer_needle()),
            Ordering::Relaxed,
        );
        Ok(ShapedRequest {
            body: json!({}),
            witness: PrefixWitness {
                provider: "scripted-daemon".to_string(),
                model: "scripted-daemon".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        // compaction-plan.md Task 14: a summarization request never reaches `steps` — answered
        // from its own fixed script instead, so an ordinary turn step's own script is never
        // stolen out from under it (see `summarizing`'s and `summary_response_script`'s own doc
        // for why this sleeps briefly before answering).
        if self.summarizing.load(Ordering::Relaxed) {
            std::thread::sleep(SUMMARIZE_DELAY);
            return Ok(Box::new(summary_response_script().into_iter()));
        }
        let scripted = self
            .steps
            .lock()
            .expect("the script mutex is never poisoned")
            .pop_front();
        let script = match scripted {
            Some(script) => script,
            None => match &self.when_exhausted {
                WhenExhausted::Panic => panic!(
                    "ScriptedProvider exhausted: the turn took more steps than the plan scripted"
                ),
                WhenExhausted::KeepPolling { .. } => {
                    if self.context_mentions_needle.load(Ordering::Relaxed) {
                        end_turn_script()
                    } else {
                        poll_step(&format!(
                            "poll-{}",
                            self.next_poll.fetch_add(1, Ordering::Relaxed)
                        ))
                    }
                }
            },
        };
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients` handing each `turn/submit` the next [`TurnPlan`] off a shared queue — the
/// real tool catalog, the real `AllowlistPolicy::v1()` (so `date` genuinely asks and `echo`
/// genuinely does not), and `DrainMode::OneAtATime` (so a steer is not refused).
struct QueueIngredients {
    turns: Mutex<VecDeque<TurnPlan>>,
    /// `--compaction-window N`'s own field (compaction-plan.md Task 14, this file's own header
    /// doc): `Some(N)` sets `SessionConfig::context_window` and drops the reserve
    /// (`max_output_tokens`) to `0`; `None` is every OTHER `--plan` invocation, unchanged.
    compaction_window: Option<u32>,
    /// skills-plan.md Task 17 (this file's own header doc has the full rationale): the
    /// production `LiveSkillSource` shape, over `LocalFsOperations` and `home: None` so this
    /// process's real `$HOME` is never consulted. Built once in `new` (construction is lazy —
    /// no IO happens until `SkillSource::index`/`read_body` is actually called, matching every
    /// other `AgentIngredients` field in this file).
    skill_source: LiveSkillSource,
    /// `--subagents`'s own field (subagents-plan.md Task 11, this file's own header doc has the
    /// full rationale): gates both `catalog()`'s `task` append and `subagents()`'s reported
    /// config, mirroring `LiveIngredients`'s own `self.config.subagents.enabled` split
    /// (`crates/server/src/dispatch.rs`) with one deliberate fixture-only departure — see the
    /// header doc for why the disabled case also zeroes `max_depth`/`max_children_per_turn`.
    subagents_enabled: bool,
    /// `--mcp`'s own field (mcp-plan.md Task 16, this file's own header doc has the full
    /// rationale): `Some` gates both `catalog()`'s `mcp_search`/`mcp_call` append and `mcp()`'s
    /// answer, mirroring `LiveIngredients`'s own `self.mcp.is_some()` split
    /// (`crates/server/src/dispatch.rs`).
    mcp_bundle: Option<McpBundle>,
}

impl QueueIngredients {
    fn new(
        turns: Vec<TurnPlan>,
        compaction_window: Option<u32>,
        subagents_enabled: bool,
        mcp_bundle: Option<McpBundle>,
    ) -> Self {
        QueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
            compaction_window,
            skill_source: LiveSkillSource::new(Box::new(LocalFsOperations), None),
            subagents_enabled,
            mcp_bundle,
        }
    }
}

impl AgentIngredients for QueueIngredients {
    // A diagnostic has no model turn and must not consume a scripted step.
    fn comparison_policy(&self, _: &Path, _: &str) -> Result<Box<dyn Policy>, String> {
        Ok(Box::new(AllowlistPolicy::v1()))
    }
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    > {
        let plan = self
            .turns
            .lock()
            .expect("the plan mutex is never poisoned")
            .pop_front()
            .expect("QueueIngredients exhausted: more turns submitted than the plan scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(plan.steps.into_iter().collect()),
                when_exhausted: plan.when_exhausted,
                context_mentions_needle: AtomicBool::new(false),
                next_poll: AtomicU64::new(0),
                summarizing: AtomicBool::new(false),
            })],
            // Reuses `AgentIngredients::catalog` (below) rather than the bare free function, so
            // this list and `catalog()`'s own answer are provably the same tail — the same
            // `LiveIngredients::build` precedent (`crates/server/src/dispatch.rs`) Global
            // Constraint 24 asks every `AgentIngredients` impl to hold to.
            self.catalog(),
            // mcp-plan.md Task 16: `dispatch_submit_turn` unconditionally REPLACES this with a
            // fresh `PinningPolicy`-wrapped `AllowlistPolicy` whenever `AgentIngredients::mcp()`
            // answers `Some` (this file's own header doc has the citation) — so a bare
            // `AllowlistPolicy::v1()` here is exactly right either way, `--mcp` or not.
            Box::new(AllowlistPolicy::v1()),
            // Every `Server` substitutes the real, transport-backed `ChannelApprover` at turn
            // time regardless of what a build returns here (server-crate.md §6.4.6) — this
            // becomes `ChannelApprover`'s own fallback instead (server-collapse-plan.md
            // Task 1), consulted only if nothing could possibly hear the broadcast; carried
            // here only so this type satisfies the trait.
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-daemon".to_string(),
                    // compaction-plan.md Task 14: a zero reserve when `--compaction-window` is
                    // set, matching `crates/core/src/turn.rs`'s own preventive-trigger fixtures
                    // (`compaction_session_config`'s `max_output_tokens: 0`) — compaction.md
                    // §2.4's `reserve = max_output_tokens`, so a real reserve here would eat
                    // most of a deliberately SMALL demo window before the preventive check has
                    // anything left to measure. Every other invocation (`compaction_window:
                    // None`) keeps the pre-Task-14 1024, unchanged.
                    max_output_tokens: if self.compaction_window.is_some() {
                        0
                    } else {
                        1024
                    },
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: self.compaction_window,
            },
        ))
    }

    /// One fixed profile, matching the `model` string `build()` actually uses
    /// (`SessionConfig.params.model`, above -- `build()`'s own `_model` argument is ignored, so
    /// whatever `session/create { model }` names, the session that comes out always reports
    /// `"scripted-daemon"`). Web-client-plan.md Task 10/11's own finding: this was `vec![]`
    /// through Task 2/W4a, which made `models/list` report an empty roster unconditionally in
    /// `--plan` mode -- the ONLY mode `web/tests/harness.ts`'s `spawnDaemon` ever runs. That
    /// silently made the web client's entire chat-first "cold load reaches a composer" flow
    /// (Task 10's flow 1) and "submit -> stream -> tool card" flow (Task 11's flow 2)
    /// UNREACHABLE against this test daemon: Task 10's own entry sequence treats an empty
    /// roster as the honest `no_provider` terminal state and creates no session at all (spec
    /// §8.1, Constraint 10) -- which is the CORRECT client behavior, but it meant no Playwright
    /// spec written against this daemon could ever get past that screen. A one-entry roster is
    /// the minimal fix that makes the daemon's own advertised capability match what it can
    /// actually do (serve a session with the model `build()` unconditionally uses).
    ///
    /// T4b (the thinking-level picker, `web/tests/e2e/thinking-level.spec.ts`): the roster now has
    /// TWO entries. The first, the default every session starts on, lists the thinking levels the
    /// maintainer's own local model reports (`none`, `low`, `medium`, `xhigh`, default `medium` --
    /// the T4b brief's "Default · Medium, Off, Low, Medium, Extra high"), so the composer's chip
    /// has something to show. The second lists none, so the spec can switch to it through the
    /// model chip and see the chip go away. Switching works against this daemon even though
    /// `build()` ignores its model argument: `session/create { model }` stores the name it is given,
    /// and the client reads `SessionSummary::model` back from that, not from `build()`'s config.
    fn roster(&self) -> Vec<ModelProfileView> {
        vec![
            ModelProfileView {
                name: "scripted-daemon".to_string(),
                model_tag: "scripted-daemon".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "http://127.0.0.1:0".to_string(),
                efforts: ["none", "low", "medium", "xhigh"]
                    .into_iter()
                    .map(String::from)
                    .collect(),
                default_effort: Some("medium".to_string()),
            },
            ModelProfileView {
                name: "scripted-plain".to_string(),
                model_tag: "scripted-plain".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "http://127.0.0.1:0".to_string(),
                efforts: Vec::new(),
                default_effort: None,
            },
        ]
    }

    /// skills-plan.md Task 17 (this file's own header doc has the full rationale): always
    /// `Some`, mirroring `LiveIngredients::skills` (`crates/server/src/dispatch.rs`) — the
    /// production override this ports. Never `None`: `dispatch_submit_turn`'s own fallback for
    /// a `None` build (`SkillIndex::default()`, an honestly empty index for every requested
    /// name) exists for a build that serves NO skills at all, which this daemon is not — it can
    /// always read directories, it simply usually finds none (this file's own header doc
    /// explains why that is safe for every other plan-driven spec).
    fn skills(&self) -> Option<&dyn SkillSource> {
        Some(&self.skill_source)
    }

    /// subagents-plan.md Task 11 (this file's own header doc) / mcp-plan.md Task 16: the base
    /// catalog, plus the MCP proxy pair when `--mcp` was given (`catalog_with`'s own tail,
    /// appended first — mirrors `LiveIngredients::catalog`'s own composition order,
    /// `crates/server/src/dispatch.rs`), plus `task` when `--subagents` was given, INSERTED at
    /// the base-catalog cut point rather than pushed last — so `task` lands ahead of
    /// `mcp_search`/`mcp_call` when both are on, byte-for-byte the same position `build()`
    /// (above) puts it at, since it also now reads `self.catalog()`.
    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        let mut tools = if self.mcp_bundle.is_some() {
            catalog_with(CatalogFeatures {
                mcp: true,
                websearch: false,
            })
        } else {
            catalog()
        };
        if self.subagents_enabled {
            let base_len = catalog().len();
            tools.insert(base_len, Box::new(TaskTool));
        }
        tools
    }

    /// subagents-plan.md Task 11: `--subagents`'s own reported config — see this file's header
    /// doc for why the disabled arm zeroes `max_depth`/`max_children_per_turn` rather than
    /// leaving them at `SubagentConfig::default()`'s own numbers.
    fn subagents(&self) -> SubagentConfig {
        if self.subagents_enabled {
            SubagentConfig {
                enabled: true,
                ..SubagentConfig::default()
            }
        } else {
            SubagentConfig {
                enabled: false,
                max_depth: 0,
                max_children_per_turn: 0,
                // concurrent-turns-plan.md Task 9 — see the `placeholder` `AgentConfig` above
                // for why this file (outside this task's own `crates/core`/`crates/server`
                // scope) needed a mechanical touch at all.
                max_concurrent_children: 0,
            }
        }
    }

    /// mcp-plan.md Task 16: `Some` exactly when `--mcp` wired a bundle (`setup_mcp`, above) —
    /// the trait's own `None` default otherwise, mirroring `LiveIngredients::mcp`'s identical
    /// split (`crates/server/src/dispatch.rs`).
    fn mcp(&self) -> Option<McpBundle> {
        self.mcp_bundle
            .as_ref()
            .map(|(ops, pins)| (Arc::clone(ops), Arc::clone(pins)))
    }

    /// The T2b brief: the pin store `--mcp` opened, so `approval/remembered` can list what an "Allow
    /// always" remembered and forget it. `Server::dispatch_remembered_approvals` reads this and
    /// nothing else — unlike `turn_seam_inputs`, it does not fall back to [`mcp`](Self::mcp)'s
    /// store — so without this override a `--mcp` daemon answers an empty list and refuses every
    /// `remove`, and `web/tests/e2e/remembered-approvals.spec.ts` could never see the command it
    /// approved. The SAME `Arc` as `mcp()`'s store, never a second one over the file
    /// (webfetch-plan.md Global Constraint 18); `None` without `--mcp`, the trait's own default,
    /// which is that spec's no-store flow.
    fn pins(&self) -> Option<Arc<PinStore>> {
        self.mcp_bundle.as_ref().map(|(_, pins)| Arc::clone(pins))
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted plan queue —
    /// safe once per real `turn/submit`, but every `session/create`/`session/resume`/
    /// `session/list` now also asks for this session's window before the first real turn
    /// runs, which would silently consume a scripted plan early and desync the whole daemon.
    /// Answering directly off `self.compaction_window` (what `build` would return anyway) is
    /// a discovered cost of the default body's own doc ("cheap, not free"), not a change to
    /// `--compaction-window`'s own behavior.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        self.compaction_window
    }
}
