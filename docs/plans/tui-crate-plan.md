# Implementation Plan — `hephaestus-tui`

Executable by implementer subagents working test-first. Ten tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text. The **v2 UX addendum**
(Tasks 11–16, appended 2026-08-21) follows the same rules: spec §5 is its ruling. The
**`/model` addendum** (Tasks 17–21, same date) likewise: spec §5.8 and provider-wiring spec
§3.8 are its ruling. The **discovery addendum** (Task 22, same date) likewise: provider-wiring
spec §3.9 and the amended spec §5.7 are its ruling.

Spec: [docs/design/tui-crate.md](../design/tui-crate.md). Upstream:
[cli-crate.md](../design/cli-crate.md), [server-crate.md](../design/server-crate.md) (both
merged). Parent decisions: [docs/design.md](../design.md). Hard rules:
[AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the TUI row's hypothesis is binding
and Task 10 records its measurement.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited — preconditions, not suggestions

1. **The TUI goes through the wire.** Never call `Server::handle` or open a `SessionStore` from
   `tui` — the crate speaks NDJSON over a `BufRead`/`Write` pair and depends on neither
   `server` nor `rusqlite` (spec §2.1). The binary topology lives in `cli::main`, unchanged.
2. **One request in flight at a time** (spec §3.1). The server's `serve` loop is
   single-threaded, and its doc comment (`crates/server/src/transport.rs`) names the deadlock a
   pipelining client causes on OS pipe buffers. Pending state is an
   `Option<(RequestId, Pending)>`, never a map; while a request is outstanding, input submits
   queue and slash commands refuse with a notice. The reader thread exists for live
   notifications and repainting, not for pipelining.
3. **`Seq` and `SessionId` are the server's to mint.** The TUI sends `EventDraft`s (`say`
   fallback arm only) and renders what comes back; there is no client-side context state
   (model-visible ⟺ logged). The TUI never fabricates a `Preamble` — the server authors it in
   `session/create` (spec §5.2) — and never tracks `next_turn`.
4. **Capability gating** (spec §4): an affordance for `Steering`, `Approvals`, or `Compaction`
   must not render while the handshake reports the capability `not_yet_served`. The status bar
   is where "not yet" is said; nothing else may imply otherwise.
5. **Constants cite provenance** (AGENTS.md). `TICK` is 250 ms and cites the ratatui starter
   template's default tick rate (spec §3.3); any further timeout added carries its own named
   motivation.

### Dependencies — the answer is no

6. **Internal: `hephaestus-protocol`, `hephaestus-events`. External: `ratatui`, `crossterm`,
   `serde`, `serde_json`. Nothing else** (spec §2.1). Both `check_boundaries.py` maps were
   edited in the spec change; until Task 1 lands the crate, the script fails with
   `tui: declared in ALLOWED map but missing from crates/` — that failure is the plan's
   starting state, not a defect, and Task 1 clears it. An unlisted dependency is a plan defect
   to raise, never a constraint to reinterpret. *Amended in Task 9:* the layer-2 suite needs a
   real `Server`, so `server` became a **dev**-dependency of `tui` and `check_boundaries.py`
   gained a documented `DEV_ALLOWED` map (`{"tui": {"server"}}`) — dev edges do not propagate,
   so the shipped library still links `protocol` + `events` alone (spec §2.1).
7. **No async runtime, no `tokio`, no `futures`** (workspace invariant). Exactly two spawned
   threads in the crate: the server-reader thread and the crossterm input thread; the main
   thread owns app state, the terminal, and the write half (spec §3). `cli` keeps its one
   server thread.
8. Name `crossterm` directly in `Cargo.toml` at the version `ratatui` pins (spec §12 Q4) — do
   not reach it through the re-export.

### Engineering conventions

9. **Test-first.** Write the failing test, watch it fail, then implement. Inline
   `#[cfg(test)] mod tests`, except the end-to-end suite in `crates/tui/tests/` (Task 9).
10. **`App::update` is pure**: `(state, AppEvent) → Vec<Effect>`, no IO (spec §7). Only
    `lib.rs::run` touches the terminal or the transport; only `cli::main` touches
    `stdin`/`stdout`. Layer-1 tests drive `update` and assert on `ratatui::backend::TestBackend`
    buffers; no test anywhere needs a tty (spec §9).
11. **Determinism**: no `HashMap`/`HashSet` anywhere iteration order reaches a rendered cell —
    `Vec`/`BTreeMap` (workspace invariant). **No wildcard match arms on `SurfaceEvent`** (spec
    §6) — a census test pins coverage against `SurfaceEvent::VARIANTS`.
12. **Crate lints**: `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`; edition 2024,
    default `cargo fmt`.
13. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-tui
    cargo test --workspace                # task 9 touches cli
    cargo clippy --all-targets -- -D warnings
    python3 scripts/check_boundaries.py
    ```
14. **Do not implement outside the task's listed files.** A type needed from a later task is a
    plan bug — report it rather than inventing it.

---

## Task 1: Crate scaffold and boundary wiring

**Files:** `crates/tui/Cargo.toml`, `crates/tui/src/lib.rs`, workspace `Cargo.toml`.

Create `hephaestus-tui` as a library crate: lints, crate docs citing the spec, the dependency
set of Constraint 5 and nothing else, workspace membership. `lib.rs` exposes only a doc comment
and empty module skeletons — no logic yet.

**Tests first:** none meaningful yet; the gate is the toolchain. **Done:** `cargo check
--workspace` green; `python3 scripts/check_boundaries.py` returns to green (Constraint 6's
transient failure ends here); `cargo doc -p hephaestus-tui` builds without missing-docs errors.

## Task 2: `Client` — frame codec, the single in-flight slot, the handshake

**Files:** `crates/tui/src/client.rs`.

The transport edge (spec §3.1, Constraint 2): serialize a `Request` under a fresh id to an
NDJSON line on `W`; hold `pending: Option<(RequestId, Pending)>`; refuse a send while the slot
is occupied (queueing is the app layer's job, Task 4). Unlike `cli::Connection` it never blocks
reading for an answer — decoded frames are fed to it (by Task 3's reader thread via the
channel) and routing is a pure function: matching response empties the slot, notification
passes through, stray id classified. Plus `handshake`: one `initialize` before any thread
exists, returning `TuiError::Handshake` on an unexpected reply — **a typed error, never a
panic** (spec §3.2; the REPL's panic is recorded debt, cli spec §9, not an inheritance).

**Tests first (canned frames):** (1) a send while the slot is occupied is refused with a typed
error, nothing written to `W`; (2) notifications pass through untouched in arrival order, on
either side of the response — both real shapes covered: notifications-then-response
(`log/append`) and response-then-notifications (`stream/subscribe` replay, spec §3.1); (3) a
response with an unknown id yields the stray-id outcome, not a panic; (4) id minting is
sequential and never reused; (5) `handshake` against a canned error reply returns
`Err(TuiError::Handshake)` — no panic. **Done:** no `HashMap`; no blocking read outside the
handshake path (amended in Task 10: "anywhere in the module" contradicted this task's own
blocking `handshake`, which reads exactly one reply before any thread exists).

## Task 3: `AppEvent` and the reader thread

**Files:** `crates/tui/src/app_event.rs`.

The `AppEvent` enum exactly as spec §3 lists it, plus
`spawn_reader<R: BufRead + Send + 'static>(reader: R, tx: Sender<AppEvent>)`: one line → one
`Frame`, an undecodable line → `BadFrame { line, error }` (never silently dropped), EOF →
`ServerClosed`, then return.

**Tests first:** drive the thread with a `Vec<u8>` reader (and once with a real
`std::io::pipe()` writer dropped mid-test): (1) frames arrive on the channel in write order;
(2) a garbage line yields `BadFrame` and the thread continues; (3) EOF yields exactly one
`ServerClosed` and the join handle returns. **Done:** the thread holds only `R` and the sender;
no app state crosses into it.

## Task 4: `App` state and the update loop

**Files:** `crates/tui/src/app.rs`, `crates/tui/src/transcript.rs`.

`App`: current screen, session summary, `Connected` (capabilities plus the server-reported
versions, from Task 2's handshake), turn
state (`Idle | Running { turn, since }`), the queued-submit slot (Constraint 2), the `Client`,
and the transcript model — `Vec<Block>` in seq order, append-only (spec §6).
`update(AppEvent) → Vec<Effect>` with `Effect` naming requests to send and terminal actions
(Constraint 10).

**Tests first (scripted `AppEvent`s, no rendering):** (1) `turn/submit` effect moves state to
`Running`, and the `TurnSubmitted { session, turn, reason }` response — destructured, all three
fields — returns it to `Idle` for exactly that `turn`, surfacing `reason`; (2) a `stream/event`
notification appends exactly one block, in seq order; (3) a submit while a request is in flight
produces no send effect, and the queued line is sent when the slot frees; a slash command in
the same state yields the refusal notice (spec §3.1); (4) `ServerClosed` moves to the
terminal-error state, no panic; (5) `Tick` while `Running` advances the spinner frame and does
nothing while `Idle`; (6) capabilities with `Approvals` unserved produce no approval effect for
any key (Constraint 4). **Done:** `app.rs` has no `use ratatui` and no IO.

## Task 5: Event rendering — every variant named

**Files:** `crates/tui/src/render.rs`.

`SurfaceEvent` → styled `Line`s: all five variants — `Preamble`, `UserMessage`,
`AssistantMessage`, `ToolResult`, `Shadow` — matched by name, no wildcard arm (Constraint 11);
journal events, `ContextView`, `RpcError` (keeping the cli spec §5.3 recovery-hint rendering),
and the status bar. The visual vocabulary follows cli `render.rs` conceptually; no code is
shared (spec §6).

**Tests first:** (1) census — a match over `SurfaceEvent` in a test asserts against
`SurfaceEvent::VARIANTS` so a sixth variant breaks this crate's build; (2) one `TestBackend`
snapshot per variant; (3) a `Shadow` block *describes* the shadowing and the shadowed block's
lines are untouched; (4) `RpcError` for `session/not_loaded` renders the `resume` hint.
**Done:** `grep -n '_ =>' crates/tui/src/render.rs` finds nothing on `SurfaceEvent`.

## Task 6: The session picker

**Files:** `crates/tui/src/screens/picker.rs`, edits to `app.rs`.

Spec §5.1: `session/list` as a table; `↑`/`↓`/`Enter`/`n`/`c`/`q`; create prompts for cwd and
model; resume renders repairs as blocks. Entering a session issues
`stream/subscribe { from_seq: 0 }` (one request after the other — Constraint 2 — not
pipelined). `n` issues `session/create` **alone** in every capability configuration: the server
authors the `Preamble` (spec §5.2, Constraint 3), and a client-side placeholder would now be a
`PreambleAlreadyPresent` rejection, not an honest stand-in.

**Tests first:** (1) `TestBackend` snapshot of three listed sessions with one selected; (2)
`Enter` emits resume, then — only after the resume response — subscribe; (3) `n` emits exactly
one protocol call, `session/create`, and **no** `log/append`, under both a served and an
unserved `TurnExecution` capability set; (4) repairs from a canned `SessionResumed` render; (5)
the subscribe replay arriving *after* the `subscribed` response (spec §3.1's inverted ordering)
still fills the scrollback in seq order. **Done:** picker logic lives in the screen module;
`app.rs` only routes.

## Task 7: The session screen — transcript, viewport, line editor

**Files:** `crates/tui/src/screens/session.rs`, `crates/tui/src/editor.rs`,
`crates/tui/src/input.rs`.

The transcript viewport with key-driven scrollback, the status bar, and the line editor of spec
§5.2 (cursor movement, word-wise motion, kill-to-end, in-process history). `input.rs` defines
`InputSource` with `CrosstermInput` (the real thread, detached per spec §3.3) and
`ScriptedInput` for tests.

**Tests first:** (1) editor unit tests — insert mid-line, `Home`/`End`, `Alt-b`, kill-to-end,
history up/down at line boundaries; (2) snapshot: transcript scrolled to bottom follows a new
block, scrolled up it does not jump; (3) snapshot: `Running` state shows spinner and elapsed
time in the status bar; (4) plain-text `Enter` with `TurnExecution` served emits `turn/submit`;
unserved, the five-draft `log/append` and the notice (cli spec §3.2/§3.3 preserved). **Done:**
no test constructs a real terminal; `CrosstermInput` is the only file naming
`crossterm::event::read`.

## Task 8: Slash commands

**Files:** `crates/tui/src/command.rs`, edits to `screens/session.rs`.

Spec §5.3's table: `/context`, `/log`, `/seq`, `/export`, `/wire`, `/help`, `/quit` — a `match`
on `&str`, no `clap` (same reasoning as cli spec §4). Results render as transcript blocks;
`/wire` toggles dim frame-trace lines; `/seq` output honours the cli spec §5.2 provenance
contract (more than the line the user came from).

**Tests first:** (1) parser table — every command plus an unknown `/verb` (local error block,
nothing sent) and a bare `/` ; (2) `/context` renders a canned `ContextView`; (3) `/wire on`
then any request produces trace blocks in both directions, `/wire` again stops them; (4)
`/quit` emits the teardown effect exactly once. **Done:** plain text still reaches `say` —
test 4 of Task 7 still green.

## Task 9: `hephaestus tui` — wiring and end-to-end

**Files:** `crates/cli/src/main.rs`, `crates/tui/src/lib.rs` (`run`),
`crates/tui/tests/end_to_end.rs`.

`run<R: BufRead + Send + 'static, W: Write>` assembles the machine: terminal setup, thread
spawns, the `recv_timeout(TICK)` loop, teardown in the reverse order (terminal restored before
the write half drops). `cli::main` gains the `tui` arm reusing the `repl` topology verbatim —
store, two pipes, server thread — and its `--help` line.

**Tests first (real `Server`, real `std::io::pipe()`, temp database, `ScriptedInput` +
`TestBackend`):** (1) full session: pick, create, say (through the real turn path or the
fallback, whichever the build serves), `/context`, `/export` — assert the export file and the
snapshot; (2) subscription replay: resume a pre-populated session and assert the scrollback
holds its events from seq 0; (3) **the burst assertion** — every turn event renders only after
the turn completes, with the comment naming spec §10's retirement paragraph (it inverts when
the server split lands); (4) shutdown — `/quit` returns, the server thread joins `Ok(())`,
no leaked join handle except the documented input thread; (5) **the coverage checklist** (spec
§11.2): a test walking every protocol method the REPL exercises, asserting each is reachable
from a TUI code path. **Done:** `cargo test --workspace` green; `main.rs` still the only file
in `cli` naming `stdin`/`stdout`.

## Task 10: Documentation closure and the experiment record

**Files:** `docs/experiments/README.md`, `docs/design/tui-crate.md` (§12),
`CLAUDE.md`, `crates/tui/src/lib.rs` docs.

Take the measurement the experiment charter demands: record in the TUI row (and spec §12, if
new gaps surfaced) whether the layer-2 suite passed against the unchanged server, the checklist
outcome, and every protocol gap found — including confirming or striking the §12 Q5
`session/delete` candidate. Update CLAUDE.md's status wording for the TUI from in-progress to
implemented; verify the crate-table row and "Running the binary" lines (edited with the spec)
still match reality.

**Done:** the experiments row reads as a result, not a stub; no doc references a task or
behaviour that shipped differently; `cargo test --workspace`, clippy, and
`check_boundaries.py` all green.

---

## After Task 10

Not part of this plan:

- **The server reader/writer split** (server-crate.md §6.1): flips `Steering`/`Approvals` to
  served, at which point spec §10's list executes — streaming falls out, the burst test
  inverts, and the approval/steering affordances are built behind the gate that already exists.
- **Windowed transcript rendering** (spec §12 Q1): waits for a measured slow session.
- **Interactive tree navigation** (design.md 4.4): a later TUI phase; this crate is its
  prerequisite.

---

## v2 UX addendum (2026-08-21)

Tasks 1–10 shipped and the experiment held (spec §11) — then the v1 presentation was rejected
on first real use by the maintainer, the same day. Spec §5 records the v2 UX ruling; these six
tasks implement it. The Global Constraints above apply unchanged — **v2 is presentation-layer
only**, and a task here that seems to need a `protocol` or `server` change is a plan defect to
raise, never a reinterpretation. Task numbering continues from 10.

## Task 11: The chat-item projection and card rendering

**Files:** `crates/tui/src/transcript.rs`, `crates/tui/src/render.rs`.

Spec §5.6: derive chat items from the event stream — user text, assistant text with thinking
dimmed, one **card** per declared tool call (name; args summary: `bash` → the command line,
`read`/`write`/`edit` → the path, otherwise compact truncated JSON; status glyph; short result
preview), matched to its `ToolResult` by call id and updated **in place**. Journal events are
hidden except non-`Completed` `TurnEnded`, the error family as warning lines, and `Shadow` as
a dim compaction/eviction notice; `Preamble` renders as one dim `session started · N tools`
line. v1's `render_event` path is kept **verbatim** and re-pointed at the `/wire` view. The
projection is presentation state — it never reaches back into the log — and the census
discipline holds: every `SurfaceEvent` variant and journal kind matched by name, no wildcard
(Constraint 11).

**Tests first:** (1) projecting a canned turn burst yields user text, assistant text, and
cards in order; (2) a `ToolResult` for a known call id flips exactly that card's glyph and
attaches the preview — and the `/wire` block list is untouched by the mutation; (3) a failed
and a synthetic result render `✗` + message and `⊘` + reason; (4) hidden journal kinds produce
no chat item, and a non-`Completed` `TurnEnded` produces its warning line; (5) the census test
extends to the projection: every variant maps to an item or an explicitly ruled hidden
rendering. **Done:** the chat-view snapshot contains no `seq`, lane/slot, or `origin` text;
the `/wire` snapshots from Tasks 5 and 8 pass unchanged.

## Task 12: Chat-first entry and `--continue`

**Files:** `crates/tui/src/lib.rs` (`run`), `crates/tui/src/app.rs`, `crates/cli/src/main.rs`.

Spec §5.1: after the handshake, issue `session/create` with the canonicalized process cwd and
the configured model, subscribe from seq 0, land in the session screen with the composer
focused. `hephaestus tui --continue` instead issues `session/list`, filters client-side by
cwd, resumes the most recent non-closed match, and falls back to create when none exists —
every request sequential (Constraint 2). No code path prompts for cwd or model; the v1
picker's prompt states are deleted.

**Tests first:** (1) the startup effect sequence is exactly create → subscribe — no list, no
prompt, no picker state; (2) `--continue` with a cwd match: list → resume → subscribe; with
none: list → create → subscribe; (3) a closed session in the list is never the `--continue`
target. **Done:** `hephaestus tui` against an empty database reaches a usable composer with
zero keystrokes of ceremony; `main.rs --help` documents `--continue`.

## Task 13: The `/sessions` overlay

**Files:** `crates/tui/src/screens/picker.rs` (demoted to the overlay), `command.rs`,
`app.rs`.

Spec §5.1: a modal overlay above the session screen. `↑`/`↓` select, `Enter` switches
(`stream/unsubscribe` → `session/resume` → `stream/subscribe`, sequential), `n` creates in the
process cwd, `c` closes the selected session (carried from v1 — spec §11's coverage checklist
keeps `session/close` reachable), `Esc` closes the overlay. Rows show relative updated time,
turn count, cwd basename, and the short id — never a bare id column, never "model none";
closed sessions dimmed. `/new` is the command form of `n`.

**Tests first:** (1) snapshot — the overlay above a live transcript, three rows, one selected,
one closed-and-dimmed; (2) `Enter` on another session emits the three requests in order,
nothing pipelined; (3) no row's rendered text contains a full session id or the word "model";
(4) `Esc` closes the overlay leaving the session and subscription untouched. **Done:** Task
12's entry flow has no dependency on this module — the overlay is reachable only via
`/sessions`.

## Task 14: Minimal status bar and `/status`

**Files:** `crates/tui/src/render.rs`, `command.rs`.

Spec §5.4: the bar is turn state (`idle` / spinner + `turn N · 12s`), model name or
`no provider`, short session id, token totals when `Metric` events supply them, and a `/help`
hint — nothing else. `/status` prints the capability roster (served / not yet), the protocol
and schema versions, and the server version, all from `Connected` (spec §3.2).

**Tests first:** (1) snapshots — idle, running-with-spinner, and no-provider bars; (2) each
bar state fits one line at 80 columns; (3) `/status` output covers the capability set and all
three version facts by set-equality against `Connected`, not substring spot-checks. **Done:**
no capability name renders anywhere outside `/status` output and the §4 gating logic.

## Task 15: The no-provider notice

**Files:** `crates/tui/src/render.rs`, `app.rs`.

Spec §5.7: the specific `-32005` "no provider is configured" failure renders as a friendly
inline notice — what happened, that the session and its log remain valid, how to configure a
provider — while every other `RpcError` keeps the cli spec §5.3 recovery-hint rendering. If
the error's code alone cannot discriminate the no-provider case, raise it as a finding rather
than blanket-matching the code.

**Tests first:** (1) a canned no-provider error yields the notice block and returns the app to
`Idle` with the composer usable; (2) a different storage-class error still takes the generic
rendering; (3) snapshot — the notice in the transcript above the `no provider` bar. **Done:**
submitting a turn on a providerless build reads as information, not failure.

## Task 16: Test migration and documentation closure

**Files:** `crates/tui/tests/end_to_end.rs`, layer-1 snapshot baselines,
`docs/design/tui-crate.md` (§12, if new gaps), `docs/experiments/README.md`, `CLAUDE.md`.

Re-baseline every layer-1 snapshot against the chat projection (the `/wire` baselines stay
v1-shaped by design); rewrite the e2e suite's entry steps for chat-first startup (no picker
step); keep the burst assertion and the coverage-checklist set-equality test green — v2 adds a
`session/list` use for `--continue` but **no new protocol method**, and the checklist is where
that claim is proven. Strike or amend any spec sentence the implementation contradicted, in
the same change.

**Done:** `cargo test --workspace`, clippy, and `check_boundaries.py` green; no doc describes
the v1 presentation as current behaviour; the experiments README's TUI row carries the v2
sentence.

---

## `/model` addendum (2026-08-21)

Spec §5.8 records the ruling; the config and resolution half is provider-wiring spec §3.8
(`[models.<name>]` profiles; `build_agent_parts` stops ignoring the session's model — that
work belongs to `core`/`cli`, not this plan). These five tasks are the TUI half, **executed
with the same change that landed the ruling**, alongside the `core`/`cli` work. The Global
Constraints apply unchanged — in particular Constraint 6's dependency answer does not move:
the roster arrives as plain data across `run`'s signature (`RunOptions.models`), never as
config access, and a task here that seems to need `tui` to read `hephaestus.toml` is a plan
defect to raise. Task numbering continues from 16.

## Task 17: Roster plumbing — `ModelChoice`, `RunOptions.models`, `--config` on the tui arm

**Files:** `crates/tui/src/lib.rs`, `crates/cli/src/main.rs`.

`ModelChoice { name, model_tag, endpoint }` and the `models: Vec<ModelChoice>` field are
defined in `tui` (spec §5.8 Ruling 1) and filled by `cli`: the `tui` arm loads the config
once via the existing `config::load`, builds the roster **default profile first**, then the
`[models.<name>]` entries in `BTreeMap` (name) order, and passes it into `run`. The tui arm
gains `--config PATH`, the twin of `repl`/`serve`'s flag; `print_help` says so. An absent or
providerless config yields an empty roster — the §5.7 state, not an error.

**Tests first:** (1) roster construction from a config with a default and two named profiles
is default-first then name-ordered; (2) no config → empty roster, `run` still reachable; (3)
`--config PATH` is parsed on the tui arm. **Done:** `tui` still links `protocol` + `events`
alone; no `toml` anywhere in `crates/tui`.

## Task 18: The `/model` picker and direct switch parse

**Files:** `crates/tui/src/command.rs`, `crates/tui/src/screens/picker.rs` (or a sibling
overlay module), `crates/tui/src/app.rs`.

Spec §5.8 Ruling 2: bare `/model` opens a modal overlay in the `/sessions` pattern — roster
rows, active session's model marked, `↑`/`↓`/`Enter`/`Esc`. `/model <name>` resolves against
the roster directly. An unknown name is a **local** error block listing the roster (nothing
sent — the unknown-`/verb` shape of Task 8); an empty roster renders the §5.7 notice instead
of an empty dialog.

**Tests first:** (1) parser — `/model`, `/model gpt`, `/model nope`; (2) snapshot — the
overlay with three roster entries, active one marked; (3) unknown name emits no request and
the error lists every roster name; (4) empty roster: `/model` yields the no-provider notice,
no overlay. **Done:** the overlay is reachable only via `/model`; `Esc` leaves session and
subscription untouched.

## Task 19: The switch chain — new session, announced

**Files:** `crates/tui/src/app.rs`, edits to the overlay module.

Spec §5.8 Ruling 3: selecting a model (overlay `Enter` or `/model <name>`) emits
`stream/unsubscribe` → `session/create { cwd, model: <roster name> }` → `stream/subscribe`,
sequential (Constraint 2), in the same cwd — and the new transcript opens with a notice that
this is a new session because a session's model is fixed at creation. Entry, `/new`, and the
sessions overlay's `n` now create with the default (first) roster entry's name; an empty
roster keeps creating with the existing no-provider model string.

**Tests first:** (1) the switch emits exactly the three requests in order, nothing pipelined;
(2) the notice block renders in the new session's transcript; (3) `/new` and entry create
with the default roster name; (4) switching to the already-active model is a no-op notice,
not a new session. **Done:** no code path mutates an existing session's model — grep for any
write to the session summary's model outside create finds nothing.

## Task 20: Status bar roster name and `/status` roster listing

**Files:** `crates/tui/src/render.rs`, `crates/tui/src/command.rs`.

Spec §5.8 Ruling 4 amending §5.4: the bar's model segment shows the roster **name** of the
active session's model; `no provider` only when the roster is empty. `/status` appends the
roster — name, tag, endpoint per row — to its capability/version output.

**Tests first:** (1) snapshots — bar with a named model, bar with empty roster; (2) a session
whose model string matches a profile's *tag* still renders the profile's name (the
provider-wiring §3.8 resolution order, mirrored); (3) `/status` output covers every roster
entry by set-equality, matching Task 14's discipline. **Done:** the bar still fits one line
at 80 columns in every state.

## Task 21: Test migration and documentation closure

**Files:** `crates/tui/tests/end_to_end.rs`, layer-1 snapshot baselines, `CLAUDE.md`,
`docs/design/tui-crate.md` (§12, if new gaps).

Extend the layer-2 suite with a switch flow (create under the default, `/model` to a named
profile, assert the new session's stored model string and the notice); keep the coverage
checklist's set-equality green — `/model` adds **no new protocol method** (its chain is
`unsubscribe`/`create`/`subscribe`, all already on the list), and the checklist is where that
claim is proven. Re-baseline any snapshot the status-bar change touched. Confirm CLAUDE.md's
tui line carries `[--config PATH] [--continue]` and the `[models.<name>]` sentence.

**Done:** `cargo test --workspace`, clippy, and `check_boundaries.py` green; spec §12 Q6 (the
remote-roster gap) is the only open item this addendum leaves, and it is recorded, not
implied.

---

## Discovery addendum (2026-08-21)

Provider-wiring spec §3.9 records the ruling: with no config file and no `HEPH_OPENAI_*`
overlay, `cli` runs the discovery ladder (local Ollama, then `ANTHROPIC_API_KEY`, then
`OPENAI_API_KEY`) and synthesizes the `AgentConfig` the user would have written — explicit
config always wins. The mechanism (`Transport::get_json` and `list_models` in `providers`,
`discover_config` in `core`, the `server` re-export, the `cli` call site) belongs to those
crates' work, **executed with the same change that landed the ruling**, not to this plan. The
TUI half is deliberately near-nothing, which is the ruling's point: the discovered roster
arrives through the existing `RunOptions.models` plumbing (Task 17) unchanged, and the Global
Constraints — in particular Constraint 6's dependency answer — do not move.

## Task 22: The three-ways-in notice

**Files:** `crates/tui/src/render.rs`, layer-1 snapshot baselines, `CLAUDE.md`.

Spec §5.7 as amended: the no-provider notice now names the three ways in — run Ollama, set a
key (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`), or write `hephaestus.toml` — because the state
is now the *end* of the discovery ladder, not the default first run. No other TUI behaviour
changes: an empty roster still renders this state (Tasks 15/18), never a fabricated list.

**Tests first:** (1) the notice block names all three routes; (2) the Task 15 suite stays
green — the `-32005` handling, the `Idle` return, and the composer's usability are untouched.
**Done:** `cargo test --workspace`, clippy, and `check_boundaries.py` green; CLAUDE.md's
"Running the binary" paragraph leads with zero-config discovery.
