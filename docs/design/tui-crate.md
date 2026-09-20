# `tui` — Design Spec

The ratatui client: the second consumer of the client protocol, and the thing that proves the
protocol is client-agnostic.

Binding parent decisions: [docs/design.md](../design.md) 3.7 (REPL first, then ratatui; no
hand-rolled rendering), 2.2 (core-as-service; the UI may share a binary), 1.7 (additions must
earn their place), 4.4 (linear session UX; interactive tree navigation waits for the TUI phase —
and still waits, see §5.5). Builds on [docs/design/cli-crate.md](cli-crate.md) — this crate is
the "TUI phase" that spec defers to by name in §2.1, §5.4, and §10 Q3 — and on
[docs/design/server-crate.md](server-crate.md) §6, whose notification semantics bound what v1
can show (§4). Contestable points: [§12 Open questions](#12-open-questions).

This crate is the **TUI experiment** in
[docs/experiments/README.md](../experiments/README.md): the hypothesis and measurement recorded
there are binding, and §11's checklist is how the measurement is taken.

Status: implemented; the measurement is recorded in §11 and the experiments README
(2026-08-21). §5 records the **v2 UX ruling** of the same date: the v1 presentation was
rejected on first real use, and §5's rulings replace it. Everything beneath the presentation
(§§2–4, 7, 9–10) stands. Plan: [docs/plans/tui-crate-plan.md](../plans/tui-crate-plan.md),
including the v2 UX addendum.

---

## 1. What this crate is for

cli-crate.md built a deliberately dumb client to make the protocol real. This crate is the
payoff: a client that is *pleasant* — and the test that the protocol survives a consumer with
completely different needs. The REPL reads a line, sends a request, blocks; the TUI repaints a
whole screen on every event while frames arrive whenever they like. If the same protocol serves
both without gaining a method, design.md 2.2's "core-as-service" claim is demonstrated rather
than asserted. If it cannot, the gap gets recorded the way cli-crate.md §10 Q1 recorded
`last_turn` — a found gap is a successful measurement, not a failure.

Three REPL limitations are the concrete targets, each one a ruling the cli spec made *because
it was the REPL* and explicitly forwarded here:

1. **Live notifications** (cli spec §2.1, §10 Q3): the REPL surfaces subscription events only
   at command boundaries. The TUI renders them the moment they arrive (§3).
2. **Line editing** (cli spec §5.4): the REPL shipped none and pointed at `rlwrap`. Real
   editing is this crate's raison d'être and gets built once, here (§5.2).
3. **Turn visibility**: with `TurnExecution` served, a REPL `say` blocks silently until the
   turn completes. The TUI shows an explicit turn-running state — within the honest limits of
   §4.

The parent invariants apply in full and are restated because a UI crate is where each is most
tempting to bend: **no async runtime** — `ratatui` and `crossterm` are used in their blocking
forms, threads are `std::thread`, channels are `std::sync::mpsc`; **determinism** — no
`HashMap`/`HashSet` where iteration order reaches a rendered cell, `BTreeMap`/`Vec` throughout;
**lints** — `#![forbid(unsafe_code)]`, `#![deny(missing_docs)]`, edition 2024; **no wildcard
match arms on `SurfaceEvent`** (§6); **constants cite provenance** — including the tick rate.

---

## 2. Where the code lives — a new crate

> **Ruling: a new crate `crates/tui` (`hephaestus-tui`), a library. The `hephaestus` binary —
> which `cli` owns — gains a `tui` subcommand; `cli` gains an internal dependency on `tui`.**

The forcing fact: cli-crate.md §1 rules that `cli` carries essentially no external
dependencies, and cli-crate-plan.md Global Constraint 6 makes the refusal binding ("an unlisted
dependency is a plan defect to raise, never a constraint to reinterpret"). `ratatui` cannot
land in `cli` without repealing that ruling, and the ruling is correct — the REPL's value as a
conformance tool is exactly that nothing sits between it and the wire.

| Option | Verdict |
|---|---|
| `ratatui` inside `cli` | **Rejected.** Repeals cli-crate.md §1's zero-dependency ruling and drags a rendering stack into the crate whose job is to be transparent. The REPL stays the conformance tool; it cannot do that from underneath a widget tree. |
| `cli` feature flag (`--features tui`) | **Rejected.** The dependency answer would change per build, and `check_boundaries.py` reads manifests, not feature graphs — the boundary check would police the union and enforce nothing. Boundaries are the architecture's enforcement mechanism (design.md 4.2); making them conditional makes them decorative. |
| Second binary (`hephaestus-tui`) | **Rejected.** design.md 2.2 says the UI may share a binary, and the sharing is load-bearing: `main.rs` already owns the store-opening, pipe, and server-thread topology, and a second binary would duplicate all three and let them drift. Two binaries also means two things to install and two `--help`s to keep honest, bought for nothing — the crate boundary already provides the isolation. |
| **New crate, `cli` depends on it** | **Chosen.** `ratatui` lives behind its own boundary; `cli` stays dependency-clean in its own manifest (the graph edge is internal); one binary, one topology, one place that touches `stdin`/`stdout`. |

### 2.1 Dependencies

Internal: **`protocol` + `events`, nothing else.** External: **`ratatui`, `crossterm`,
`serde`, `serde_json`, `unicode-width`.** Both maps in `scripts/check_boundaries.py` are edited
in the same change as this spec, per AGENTS.md.

`unicode-width` was added 2026-08-22 for §5.6's `render::wrap_lines`. Finding a wrap point means
accumulating width character by character; ratatui's `Span::width()`/`Line::width()` measure a
whole `&str`, so reaching per-character width through them costs a `String` per glyph on every
draw — the `str_width` hot path jcode's ratatui TUI profiles (reports/jcode.md §7), which is
also why jcode pins this same crate in its render path. It is the crate ratatui itself measures
with (ratatui 0.29 already depends on unicode-width 0.2, so the lockfile gains an edge, not a
tree), which keeps our arithmetic and the renderer's in agreement by construction.

`tui` does **not** depend on `server`, and the refusal is the design: the TUI never opens a
store, never mints a `Seq`, and never sees a `rusqlite::Connection`. `tui::run` is generic over
the transport —

```rust
pub fn run<R: BufRead + Send + 'static, W: Write>(reader: R, writer: W) -> Result<(), TuiError>
```

— so `cli`'s existing topology from `main.rs` (two `std::io::pipe()` pairs, server on a spawned
thread) is reused unchanged for `hephaestus tui`, and a genuinely out-of-process pairing
(`hephaestus serve` on one end, a `tui::run` caller on the other) stays possible without this
crate knowing the difference. The `Send + 'static` bound exists because the read half moves
onto the reader thread (§3); the write half stays on the main thread and needs neither.

One dev-only edge exists and is declared, not exempted: the layer-2 end-to-end suite (§9)
spawns a real `Server` thread from `crates/tui/tests/`, so `server` is a *dev*-dependency of
this crate, and `check_boundaries.py` gained a documented `DEV_ALLOWED` map
(`{"tui": {"server"}}`) for exactly this shape. Dev-dependencies do not propagate to
dependents, so the shipped library still links `protocol` + `events` alone — the refusal
above is about what the TUI *is*, and its tests are not it.

`serde`/`serde_json` are for frame encode/decode at the transport edge, same as `cli`.
`crossterm` is named explicitly rather than reached through ratatui's re-export: the input
thread (§3) uses `crossterm::event` directly, and an unnamed transitive dependency is exactly
what the `EXTERNAL` map exists to prevent. The version-coupling cost is real and recorded as
§12 Q4.

---

## 3. Threading — three threads, one channel

> **Ruling: a server-reader thread and a crossterm-input thread both feed one
> `std::sync::mpsc` channel of `AppEvent`; the main thread owns the app state, the terminal,
> and the write half, and blocks on `recv_timeout`.**

```
  server-reader thread                         crossterm-input thread
  owns R (read half)                           owns crossterm::event::read()
  NDJSON line → ServerMessage                  KeyEvent / Resize
        │                                            │
        │  AppEvent::Frame(…)          AppEvent::Key(…)
        └───────────────┬────────────────────────────┘
                        ▼  std::sync::mpsc
                  main / UI thread
                  owns App state, terminal, W (write half)
                  recv_timeout(TICK) → AppEvent::Tick when idle
```

```rust
/// Everything that can wake the UI. One channel, one blocking recv, no polling of two sources.
pub enum AppEvent {
    /// A decoded frame from the server (response or notification).
    Frame(ServerMessage),
    /// A line the reader thread could not decode — rendered as an error banner, never dropped.
    BadFrame { line: String, error: String },
    /// The server closed the connection (EOF on the read half).
    ServerClosed,
    /// A key from the input thread.
    Key(KeyEvent),
    /// Terminal resize.
    Resize(u16, u16),
    /// Idle heartbeat, minted by the main thread's own `recv_timeout` — drives the spinner.
    Tick,
}
```

(`crossterm::event::Event::Paste` has no `AppEvent` counterpart: bracketed paste is never
enabled, so the input thread forwards keys and resizes and drops everything else.)

This is the client-side reader thread that cli spec §2.1 deliberately refused and §10 Q3 said
only the TUI phase could justify. The refusal and the adoption are the same reasoning applied
to different facts: concurrent printing into a line a user is typing is a bug in a line
discipline, and a non-event in a framework that repaints the whole screen every frame.

| Option | Verdict |
|---|---|
| Synchronous correlation, no reader thread (cli spec §2.1) | **Rejected here.** Correct for the REPL, fatal for a TUI: a main thread blocked in `read_line` waiting for a response cannot repaint, so every request would freeze the screen, and subscription events would still arrive only at request boundaries — the exact limitation this crate exists to remove. |
| `crossterm::event::poll` on the main thread, no input thread | **Rejected.** Workable — many ratatui apps do it — but it forces the main loop to multiplex two sources (poll the terminal, then try the server channel) with a timeout constant governing both, and input latency becomes a function of frame traffic. Two producers, one channel, one blocking consumer is the simpler machine, and it makes input injectable for tests (§9) instead of needing a terminal. |
| Async runtime with select | **Rejected without a table row's worth of ceremony.** Workspace invariant; not re-arguable per-crate. |
| **Two producer threads, one mpsc, blocking main thread** | **Chosen.** The main thread sees a single total order of causes, which makes the app a deterministic function `(state, AppEvent) → state` — the property every layer-1 test leans on (§9). |

### 3.1 Correlation — one request in flight, still

The reader thread is **not** a licence to pipeline. The server's `serve` loop is
single-threaded (`crates/server/src/transport.rs`), and its doc comment states the
precondition as code: *a client that pipelines many requests before reading any responses can
deadlock* — once both sides' writes fill their OS pipe buffers, the server is blocked writing a
response the client is not reading while the client is blocked writing a request the server is
not reading. That is not a style preference; it is a documented deadlock.

> **Ruling: exactly one outstanding request at a time. Pending state is
> `Option<(RequestId, Pending)>`, where `Pending` names what the answer is for — an `Option`,
> never a map.** While a request is in flight, protocol-issuing actions do not send: an input
> submit is queued and dispatched when the slot frees; a slash command is refused with a
> status-line notice. The UI itself never blocks — scrolling, editing, and repainting continue,
> which is the reader thread's actual job.

| Option | Verdict |
|---|---|
| Correlation map + pipelined requests | **Rejected.** Violates the transport's documented precondition: against today's single-threaded `serve`, pipelining is a deadlock waiting for a full pipe buffer, and no client-side map can fix a server that cannot read while it writes. |
| Synchronous correlation, no reader thread (cli spec §2.1) | **Rejected here** — see the table above; the UI freeze and boundary-only notifications are the problems this crate exists to remove. |
| **Reader thread + single in-flight request** | **Chosen.** The thread buys what it is actually for: live notification delivery (resolving cli spec §10 Q3) and a UI that repaints while a blocking `turn/submit` runs on the server. One-at-a-time requests keep the wire discipline the transport requires. |

Two ordering facts the reader thread absorbs, stated so tests can pin them: for `log/append`,
`turn/submit`, `session/resume`, and `session/close`, the server emits the resulting
notifications **first** and the correlated response after (server spec §6.2). The exception is
`stream/subscribe`, which answers `subscribed` **first** and replays historical events as
notifications **after** the response. The REPL's correlate loop had to be written against both
shapes; the TUI does not care — frames arrive on the channel in wire order, each becomes one
`AppEvent`, and `update` handles a notification identically on either side of a response. The
asymmetry costs a paragraph here and zero code.

A response whose id does not match the outstanding request is rendered as an error banner and
logged — the REPL's `desynchronized` poisoning (cli plan Task 2) does not carry over, because
the TUI's framing cannot go stale the same way: the reader thread consumes every line as it
arrives and never leaves frames buffered behind a half-read answer. What *can* happen is a
server bug or a crossed wire, and a banner that names the stray id is the honest rendering of
it.

The write half is owned by the main thread alone — requests are sent from exactly one place, so
id minting needs no lock. The reader thread never writes; the input thread touches neither
half.

*(Amended 2026-08-22 — the ruling above is NARROWED for **control frames**, and only for
them.)* server-crate.md §6.4.3 dissolves the precondition this whole section rests on, in as
many words: *"the reader thread guarantees the client can never be blocked **writing** to us
(transport.rs's old precondition 2 dissolves)"*. And §6.4.4 rules what dispatch does with a
frame that arrives while a turn runs: the three **control** methods — `approval/respond`,
`turn/steer`, `turn/interrupt` — are consumed **mid-turn** at the turn's seams, and every
other frame is deferred and served in arrival order after the turn.

> **Ruling: control frames send off the slot; everything else keeps the single-slot
> discipline.** `Client::send_control` writes a control request under the same id sequence
> without touching `pending`, and records it in a small `Vec<(RequestId, Pending)>` of
> outstanding control ids (a `Vec`, not a map: it is two or three entries deep). `route`
> matches a response against the main slot **or** that list before classifying it `Stray`.

Why this is not the pipelining the table above rejected:

- **It cannot deadlock.** Pipelining deadlocks when *both* sides block on full pipe buffers.
  After §6.4.3 the server's reader thread drains continuously, so this client can never block
  writing to it; and a control frame is one short line, not a stream.
- **It is the only thing that works.** An `approval/respond` that waited for the slot would
  wait for the `turn/submit` occupying it — which is itself blocked inside the gate on that
  approval (§6.4.5a). The deadlock argument, applied to control frames, *inverts*: the slot
  discipline is what deadlocks, not the bypass. §6.4.6's worked `bash date` sequence is this
  exchange, frame for frame; it is the exact failure (a policy that wanted to ASK, auto-denied)
  that motivated the server split.
- **The narrowing is minimal on purpose.** Ordinary requests still queue or refuse against the
  slot, because §10's "nothing in this crate wants it" is still true of them: app state is
  simpler for one outstanding answer, and the server *defers* a non-control frame mid-turn
  anyway, so pipelining one would buy latency the UI cannot spend.
- **Correlation is unchanged in kind.** Two registers, both exact-id matches, both leaving the
  other untouched on a miss; a response matching neither is still the honest `Stray` banner.

`App` carries the consequence in one place: `Effect::SendControl(Request)` is the effect
`run` performs through `Client::send_control`, and a control reply returns from `on_reply`
*before* the slot-freed bookkeeping (the intent chain, the queued submit) — that bookkeeping is
the SLOT's, and firing it while `turn/submit` still occupies the slot would emit a send
`Client::send` must refuse.

### 3.2 Handshake

`run` performs `initialize` before spawning either thread — one request, one response, nothing
else can be on the wire — and seeds capabilities and versions from the reply.
`Client::handshake` returns a `Connected` struct carrying all four —
`{ capabilities, protocol_version, schema_version, server_version }` — so §5.4's `/status`
output reports the *server's* numbers, never this build's own constants. (Returning only
`Capabilities` was a plan-time gap: the versions were discarded. Fixed client-side; no wire
change.)

> **Ruling: an unexpected handshake reply is a typed error (`TuiError::Handshake`), never a
> panic.** cli spec §9 records the REPL's handshake panic as needing retirement the moment
> versions can skew; this crate is *built* for the skew case (`hephaestus serve` on the far end
> of a pipe may be any build), so it does not inherit the debt. A `-32002` version rejection
> renders as what it is and `run` returns; the terminal is restored on the way out.

### 3.3 Ticks and shutdown

The spinner (§4) needs periodic redraw while nothing arrives. Rather than a third producer
thread, the main thread's `recv_timeout(TICK)` mints `AppEvent::Tick` on timeout — one
constant, no extra thread, and a busy session never ticks because frames keep arriving. `TICK`
cites its provenance in code: 250 ms, the ratatui starter template's default tick rate, chosen
over something faster because the spinner is the only animation and 4 Hz is legible.

Shutdown is asymmetric, and honestly so:

- **Reader thread**: joining is clean. Dropping the write half EOFs the server (same chain as
  `cli::shut_down`), the server's own writer closes, the reader thread sees EOF, sends
  `ServerClosed`, and returns. A mid-read IO error on the pipe is ruled the same way —
  transport gone is transport gone: the reader sends the one `ServerClosed` and returns,
  with no separate error state for a broken pipe.
- **Input thread**: joining is *not* clean — `crossterm::event::read()` blocks with no
  interruption mechanism, and feeding it a synthetic key to unblock it would require the
  terminal it is being detached from. The thread is detached and reaped by process exit. This
  is the standard ratatui-application shape, it is safe because the thread holds no resource
  needing ordered teardown (the *main* thread restores the terminal — raw mode off, alternate
  screen left — before exiting), and it is recorded as §12 Q2 because it becomes wrong the day
  `tui::run` must return control to a caller that keeps running.

---

## 4. The turn burst — what this TUI cannot show yet, and why it says so

**The server's `handle` is synchronous, and notifications are flushed only after a turn
returns.** server-crate.md §6.1 specifies the reader/dispatch/writer thread split that fixes
this, but the implementation deviates today — `serve` is a single-threaded `read → handle →
write` loop whose own doc comment (`crates/server/src/transport.rs`) names both preconditions:
a blocking turn inside `handle` cannot be preempted because the loop cannot read
`turn/interrupt` until `handle` returns, and a pipelining client can deadlock on pipe buffers
(§3.1). CLAUDE.md rules the fix lands server-side, not in a client workaround. The consequence
for this crate:

> **A `turn/submit`'s events arrive as one burst after the turn completes. Between submit and
> burst the TUI knows only "a turn is running". It renders exactly that — an explicit
> turn-running state (elapsed time, spinner) — and nothing speculative.**

What this rules out for v1, and how the TUI keeps itself honest about it:

- **No mid-turn streaming.** The transcript grows in bursts. The turn-running state exists so
  the burst is an expected arrival, not an apparent hang.
- **No mid-turn steering, no approvals.** Both would deadlock against a synchronous `handle`,
  which is why the server advertises `Steering` and `Approvals` as `not_yet_served` (CLAUDE.md,
  server spec §7). The TUI extends the handshake-fact discipline of cli spec §3.3 from *methods*
  to *affordances*: **a control is rendered only when its capability is served.** Today
  `/status` reports `steering approvals compaction` under "not yet" (the v1 status bar recited
  the full roster permanently; §5.4 moved it behind the command), and no key binding, prompt,
  or menu entry for them exists on screen. A client that painted an approve button that cannot
  work would be lying with pixels — worse than the REPL's honest silence.

This section is deliberately prominent because the alternative — quietly shipping a TUI that
looks like it streams but stutters in bursts — would spend the credibility this project's
honesty rules exist to protect (the same instinct as `Enforcement::Unenforced` in `sandbox`).
§10 records exactly what changes when the split lands.

*(Amended 2026-08-22: the split LANDED — server spec §6.4, server-split-plan.md Tasks 1–11.
Production servers now stream at append time and advertise `Steering` and `Approvals`
served, so this section's server-side premises are historical; the §4 capability gate opens
on the handshake exactly as designed. The client work §10 listed — the approval prompt, the
steer affordance, the notice retirements — landed the same day; see §10's dated marks and
§3.1's amendment. What survives this section unchanged is its RULE, not its examples: **a
control is rendered only when its capability is served**, which is why Esc still refuses to
interrupt a server advertising `Steering` as `not_yet_served`, and why `Compaction` still has
no affordance.)*

---

## 5. The v2 UX ruling

v1's scope shipped on 2026-08-21 and its experiment held (§11): the protocol proved
client-agnostic, the reader thread delivered live notifications, the line editor worked. **The
presentation failed the same day.** The maintainer's first real session — a person trying to
use the thing, not a test script driving it — rejected it as user-hostile: an entry gate
demanding cwd and model before any conversation existed, a transcript printing
`seq 4 surface/user_message step (0,0) slot 0 origin human` at someone trying to read a chat,
and a status bar reciting the full capability roster across ~154 cells. Each was the REPL's
teaching-instrument vocabulary carried into a product surface — and cli spec §4.1 already ruled
where that vocabulary lives: the REPL keeps the conformance-tool job. This crate's job (§1) was
to be *pleasant*, and it was not.

The rulings below replace the v1 presentation. They are presentation-layer only: **crate
boundaries (§2), threading and correlation (§3), the burst limitation and capability gating
(§4), module structure (§7), and both testing layers (§9) stand as written.** The v1 transcript
and picker are recorded here as *built, rejected on first real use by the maintainer
(2026-08-21)* — the same honest history §11 keeps for measurements that succeed.

Provenance cites the harness reports (`reports/`, one directory above this repo — the corpus
design.md draws on), by file and section.

### 5.1 Entry — chat-first, the picker demoted to an overlay

> **Ruling: `hephaestus tui` lands in a conversation.** After the handshake, the client
> immediately issues `session/create` with the process cwd (canonicalized) and the configured
> default model, subscribes with `stream/subscribe { from_seq: 0 }`, and puts the user in the
> session screen with the composer focused. `--continue` instead resumes the most recent
> non-closed session for this cwd (`session/list`, filtered client-side by cwd), falling back
> to create when none matches. No cwd prompt and no model prompt exist anywhere: cwd is where
> the user ran the command, model comes from configuration — including the honest no-provider
> configuration (§5.7).

Every studied harness opens into a conversation. claude-code launches into chat and reserves
history for `--continue`/`--resume` (reports/claude-code.md §7); codex's ratatui TUI is a chat
over Thread → Turn → Item (reports/codex.md §7); opencode's session list is one of a family of
`dialog-*` overlays invoked *from* the session view (reports/opencode.md §7); pi's session
selector is likewise a component inside interactive mode, not a gate before it
(reports/pi.md §7). None of the ten ships a picker as the front door.

| Option | Verdict |
|---|---|
| Picker as entry screen (v1) | **Built, rejected on first real use (2026-08-21).** It front-loads two questions the process already answers (cwd, model), shows a table of ids to someone who came for a conversation, and makes the empty-database first run a form instead of a greeting. The design cost was real too: an entry gate is a third screen state every flow must route through. |
| Prompt-for-cwd/model on create, keep the gate | **Rejected.** Softer, still a gate. The prompts have no honest answers to offer: cwd *is* the process cwd (the REPL never asked either), and the model is configuration — today literally `none`, which no prompt can improve, only misrepresent. |
| **Chat-first entry; picker as a `/sessions` overlay** | **Chosen.** The default path is zero decisions: run, type, converse. Session management remains one keystroke away, as a dialog — the shape every studied harness converged on. |

The v1 picker is **demoted, not deleted**: `/sessions` opens it as a modal overlay above the
session screen (`§7`'s `screens/picker.rs` becomes the overlay's home; the module list is not
renumbered for a rename). `↑`/`↓` select, `Enter` switches — `stream/unsubscribe` for the
current session, then `session/resume`, then subscribe, sequential per §3.1 — `n` creates a
fresh session in the same cwd, `Esc` closes the overlay. `c` still closes the selected
session, carried over from v1: the ruling names only Enter/`n`/`Esc`, but §11's coverage
checklist keeps `session/close` reachable, and the overlay remains its home. `d` hides the
selected session (batch E8, 2026-08-30 — §12 Q5's ruled+landed candidate, gui.md §7.4): a
soft delete, not a confirm-gated action — the same one-way, modal-free shape as `c` — and the
row simply drops off the refreshed list, recoverable via the REPL's `sessions --all`. Rows show relative updated time, turn
count, cwd basename, and the short session id — **never a bare id column, and never the string
"model none"**: the absence of a provider is said once, in the status bar, not stamped on every
row. Closed sessions render dimmed. Resuming still renders repairs the way the REPL does (cli
spec §8): a crash-recovered session announces its repair, it does not hide it.

The subscription remains the transcript's only data source, unchanged from v1: server spec
§6.2's contract — historical events first, then live, no gap and no duplicate — means
scrollback for a resumed session and live events for a running one are the same path, the
event-sourced design paying rent in the UI layer. There is no `/watch`; watching is what the
screen is.

### 5.2 Input — the composer, the keys

Plain text is `say`: with `Capability::TurnExecution` served — it is, in the current build —
the input becomes `turn/submit { session, content }`. The turn ordinal is computed
server-side, and `Response::TurnSubmitted { session, turn, reason }` is destructured, not
pattern-ignored: `turn` closes the running state for exactly that turn, and `reason` is
rendered — a turn that ended by anything other than completion says so. The TUI never tracks
`next_turn`; that bookkeeping was the REPL's fallback-arm burden, not a client obligation.

> **Ruling: `Enter` sends. `Esc` clears the composer — or closes the open overlay, if one is
> up. While a turn is Running, a submit queues (§3.1's single-in-flight rule, unchanged), and
> `Esc` renders the honest notice that mid-turn interrupt lands with the server reader/writer
> split — steering is not yet served (§4), and no key pretends otherwise.**
> *(Amended 2026-08-22: the server now serves `Steering` (§4's amendment) — wiring `Esc` to a
> real `turn/interrupt` is the client plan's work; until it lands the notice stays honest
> about the client, not the server.)*

Scrollback keys are unchanged from v1: `PgUp`/`PgDn`, keyboard only.

The capability branch from cli spec §3.3 is kept, fallback arm included: against an older
out-of-process server that does not serve `TurnExecution`, the TUI fabricates the same
five-event batch as cli spec §3.2 and renders the same pre-core notice inline. **Preamble
fabrication stays retired**: the server authors the `Preamble` in `session/create` (cli spec
§9's retirement, executed), so both the entry flow and the overlay's `n` issue
`session/create` alone in every capability configuration — a client-side placeholder preamble
would now collide with the real one and be `AppendError::PreambleAlreadyPresent`-shaped wrong,
not merely stale.

The line editor is unchanged — it is the deliverable the REPL refused (cli spec §5.4), and it
survived first contact: cursor movement (`←`/`→`/`Home`/`End`, word-wise with `Alt`),
insert/delete anywhere in the line, kill-to-end, and an input history (`↑`/`↓` at the line's
boundaries) held in a `Vec` for the life of the process. Not persisted to disk — a history
file is state outside the event log with no ruling behind it.

### 5.3 Slash commands

Everything else mirrors a REPL verb, prefixed with `/` so plain text can be `say`:

| Command | Protocol call | Notes |
|---|---|---|
| `/sessions` | `session/list` | the demoted picker as a modal overlay (§5.1) |
| `/new` | `session/create` | fresh session in the process cwd, switch to it — with the default (first) roster model (§5.8) |
| `/model [name]` | `session/create` on switch | bare `/model` opens the picker overlay; `/model <name>` switches directly — a switch is a **new session** in the same cwd (§5.8) |
| `/status` | — | capability roster (served / not yet), protocol + schema versions, server version — the facts the v1 status bar recited permanently (§5.4) — plus the model roster (§5.8) |
| `/context` | `log/context` | renders `ContextView` as a block in the transcript |
| `/log [from] [limit] [kind…]` | `log/events` | same grammar as the REPL's `log` |
| `/seq <n> [n…]` | `log/eventsBySeq` | the provenance walk of cli spec §5.2, one keystroke closer |
| `/export <path>` | `log/events` (paged from `Seq(0)`) | the command and grammar are unchanged; `log/export` itself left the wire — a client-side page-and-write loop replaced it (gateway-crate.md §9.1, §9.3, amended 2026-08-23) |
| `/wire` | — | toggle into the raw protocol view: v1's per-event rendering, retained verbatim as a mode (§5.6) |
| `/help` | — | keys, commands, and the honesty notices |
| `/quit` | — | restore terminal, drop write half, exit |
| `/compact` | `turn/compact` | **added 2026-09-02** ([compaction.md](compaction.md) §9.1, compaction-plan.md Task 13). **Takes no argument** — not a range, not a strategy — because the harness owns the cut (§6.1): a client that could name a range could name an illegal one, and the two `Option` fields on the wire exist for a future power user, not for this command. Renders a `compacting` placeholder while the request is in flight, then one notice line from `render::compaction_outcome_sentence` — `compacted (prune\|summarize): N shadows appended[, B → A tokens]`, `nothing to compact`, `compaction rejected: <reason>`, `compaction unavailable: <reason>`, or `compaction failed: <detail>` — **verbatim-equal to the web client's `compactionOutcomeSentence`** (`web/src/runtime/reducer.ts`), pinned by `crates/tui/tests/web_parity.rs` so the two clients cannot drift into saying different things about the same event |

**Not** carried over from the REPL, unchanged from v1: `raw` (the REPL keeps the
conformance-tool job — cli spec §4.1), `wait` (obsolete: §3's reader thread), `watch`/`unwatch`
(subsumed by §5.1).

*`/compact` is the one command in this table that does **not** mirror a REPL verb (amended
2026-09-02): the REPL has none, and compaction.md §12 Q7 leaves whether it gains one to
cli-crate.md, which rules the REPL's job is conformance and this method is mutating. So the
direction of the parity table inverts here for the first time — `web/src/notported/tables.ts`
carries `/compact` in `PORTED` because both graphical clients ship it, while the REPL is the
surface that lacks it.*

### 5.4 Status bar — minimal

> **Ruling: one line — turn state (`idle`, or spinner + `turn N · 12s`), the model name (or
> `no provider`), the short session id, token totals when `Metric` events supply them, and a
> `/help` hint. The capability roster, the protocol and schema versions, and the server
> version move to `/status` output.**

v1's bar spent ~154 cells reciting `served: … / not yet: …` plus version numbers — every fact
true, and the sum a wall. The facts a bug report needs (v1's own argument for showing them) are
one command away and printed complete by `/status`; claude-code treats the statusline as a
small, user-configurable strip, not a protocol dump (reports/claude-code.md §7). §4's honesty
rule is not weakened by the move: unserved capabilities still gate affordances absolutely —
what changed is that the bar no longer recites the roster at all times, it answers when asked.

*Amended by §5.8 (2026-08-21):* the model segment shows the **roster name** of the active
session's model (`gpt`, not `gpt-5.2`); `no provider` appears only when the model roster is
empty.

### 5.5 Not in v2

The v1 deferral table stands, one row amended:

| Deferred | Why |
|---|---|
| Mid-turn streaming | Blocked on the server split (§4). Not a TUI decision at all. *(Server side landed 2026-08-22 — §4's amendment; the streaming render is the client plan's.)* |
| Approvals / steering UI | Blocked identically; capability-gated so it cannot ship half-true (§4). *(Server side landed 2026-08-22 — the gate now opens on handshake; the affordances remain deferred to the client plan.)* *(Landed and then FIXED the same day: the approval modal (`screens/approval.rs`) leads with the WHAT — the tool name and its arguments in full, wrapped and never truncated — and keeps the policy summary underneath as the WHY. Its first version showed only the policy's reason and a tool-call id, which a user correctly reported as not knowing what they were approving; the root cause was the wire prompt dropping `name`/`args` at the server seam. Full account in §10's second amendment and server-crate.md §6.4.5a.)* |
| Mouse support | Keyboard covers everything v2 does; mouse capture also breaks terminal-native select-and-copy, a real cost for zero benefit today. |
| Themes / configurable colours | One deliberate palette first. A theme system with one theme is scaffolding for a need that has not spoken (1.7). |
| Split panes | One session on screen at a time, per design.md 4.4's linear ruling. Tree navigation is still the later TUI work 4.4 named — this crate is its prerequisite, not its delivery. |
| Search in scrollback | `/log` with filters answers the need coarsely; a search UI earns its place when scrollback length makes it hurt (§12 Q1). |
| Streaming markdown rendering | The chat projection (§5.6) renders assistant text plainly. codex's `MarkdownStreamCollector` + adaptive chunking (reports/codex.md §7) shows what full streaming markdown costs; buying it before the server split delivers streaming (§10) would be rendering machinery for events that arrive in a burst. |

### 5.6 The transcript — a conversation, not a protocol trace

v1 rendered every event in the REPL's vocabulary:
`seq 4 surface/user_message step (0,0) slot 0 origin human`. That line is *for* verifying the
log — seq for provenance walks, lane/slot for surface geometry, origin for authorship audits —
and the REPL is where that job lives. In a product surface it is a database dump where a
conversation should be.

> **Ruling: the session screen renders a chat-item projection derived from the event stream,
> not the events themselves. The raw per-event rendering (v1's `render_event`) is retained
> verbatim as the `/wire` debug view — the protocol inspector becomes a mode, not the
> product.**

The projection, item by item:

- **User messages** render as styled chat text; **assistant messages** as text with thinking
  dimmed.
- **Each declared tool call becomes a card**: the tool name, an args summary (`bash` → the
  command line; `read`/`write`/`edit` → the path; anything else → compact truncated JSON), a
  status glyph (running spinner · `✓` ok · `✗` failed, with the message · `⊘` synthetic, with
  the reason), and a short result preview. The card is updated **in place** when its
  `ToolResult` arrives, matched by call id.
- **Journal events are hidden** from the chat view, with three exceptions: a `TurnEnded` whose
  reason is not `Completed`, the error family (`ErrorOccurred`, `RetryScheduled`,
  `RequestFailed`) as warning lines, and `Shadow` events as a dim `context compacted` /
  eviction notice. The **Preamble** renders as one dim `session started · N tools` line.

The provenance is threefold. t3code's canonical item vocabulary — `user_message`,
`assistant_message`, `reasoning`, `command_execution`, `file_change`, `context_compaction`,
`error` — is exactly this move: every provider's raw traffic is translated into items a human
reads, while the untranslated payload survives underneath for debugging
(reports/t3code.md §3); its fleet UI collapses in-flight states to one honest "Working" label
in fixed-height rows (reports/t3code.md §5). codex's protocol makes Thread → Turn → Item the
primitives clients render (reports/codex.md §7). dsh rules that render intent is part of a
tool's *design*: `presentCall`/`presentResult` are pure functions of args and the durable
result, so a card renders identically during live streaming and log replay, across card kinds
`generic`/`terminal`/`diff`/`search`/`read`/`web` (reports/deepseek-harness.md §3) — our args
summary is the degenerate single-kind version of that, and jcode pays for a required `intent`
field on every tool schema to power the same live activity display (reports/jcode.md §3).

| Option | Verdict |
|---|---|
| Per-event protocol trace (v1) | **Built, rejected on first real use (2026-08-21).** The vocabulary is for verifying the log, and the REPL already owns that job (cli spec §4.1). A person reading a conversation was handed the instrumentation. |
| Chat projection only, raw view deleted | **Rejected.** The provenance walk (`/seq`, cli spec §5.2) and wire debugging are needs this repo exercises constantly. t3code keeps the raw payload under every canonical item precisely because the canonical model lags reality (reports/t3code.md §3); deleting our raw view would repeat that lesson in reverse. |
| **Chat projection + `/wire` mode** | **Chosen.** The product surface reads as a conversation; the instrument survives as a mode. One event stream, two projections. |

*Amended 2026-08-22 — the viewport wraps its own lines.* v2 shipped the transcript as
`Paragraph::new(lines).scroll((top, 0))` with no wrap, so ratatui **clipped** every line at the
viewport's right edge: a long thinking paragraph was readable only as far as the terminal was
wide, with no way to reach the rest. Wrapping had been left off deliberately — the scroll state
is a line *index* (`scroll_top` names the first visible line, `total_lines` bounds it, PgUp/PgDn
move by a viewport height of them), and `Paragraph`'s own `.wrap(..)` happens *inside* the
widget, after that arithmetic, so the offset would have counted unwrapped lines while the screen
showed wrapped ones. Clipping was the wrong half of that trade to keep.

> **Ruling: the session screen wraps the flattened lines itself — `render::wrap_lines(lines,
> width)` — before the scroll math, so one element of the line vector is one row on screen and
> every count downstream is honest.** Width is measured in **display cells**, not characters, so
> a CJK glyph costs two and a line of ideographs wraps at half its character count; breaks
> prefer whitespace, an over-long single word hard-splits at a cell boundary, per-span styling
> survives the split, and a line's leading indentation is reproduced on its continuation rows
> (dropped when it would claim half the width or more). This binds **both** views: the `/wire`
> raw log shares the viewport path and is wrapped on the same terms.

Two consequences worth naming. Wrapping runs at **draw time from the frame's own area, never
cached** — a resize is then correct with no invalidation to get wrong, at the cost of one
O(characters) pass per frame; lines that already fit take a no-allocation fast path, and caching
is the first lever to pull if a very long transcript ever drops frames (jcode reached that point
and pinned its whole ratatui render path to `opt-level = 3`, with `str_width` dominating its
frames — reports/jcode.md §7). And the widget is now handed only the rows at or after
`scroll_top` rather than a `Paragraph::scroll` offset, because that offset is a `u16` and
wrapping multiplies the row count far enough that a narrow terminal could genuinely reach past
it. `unicode-width` is a declared dependency of this crate for the measurement (§2.1).

One distinction is load-bearing enough to state as its own rule: **the chat projection is
presentation state.** The event log stays append-only server-side, always; updating a card's
status when its `ToolResult` arrives mutates a *view*, not the log — exactly as `project()`
building a `ContextView` mutates nothing it reads. §6's append-only `Vec<Block>` transcript
now describes the `/wire` view, where it survives verbatim; the chat view's items are mutable
in place and deterministically rebuildable from the same stream. The no-wildcard discipline is
not relaxed by the projection: every `SurfaceEvent` variant and every journal kind is matched
by name to a chat item or to an explicitly ruled hidden rendering — a sixth surface variant
still breaks this crate's build (§6).

### 5.7 The no-provider state — honest, not hostile

This build's server runs without a configured provider, and a submitted turn fails with
`-32005 Storage "no provider is configured…"`. v1 rendered that as an error wall — blaming the
user for the build's own default configuration, on their first keystroke.

> **Ruling: the `-32005` no-provider failure renders as a friendly inline notice — what
> happened, that the session and its event log remain real and valid, and how to configure a
> provider (`hephaestus.toml` or the `HEPH_OPENAI_*` overlay) — not as an error wall. The
> status bar shows `no provider` from the start (§5.4), so the notice confirms what the screen
> already said rather than springing it.**

This is the `Enforcement::Unenforced` instinct applied to a UI: a predictable, legitimate
state gets a label that tells the truth calmly, not a red banner that implies the user broke
something. Every other `RpcError` keeps the cli spec §5.3 recovery-hint rendering unchanged.

*Amended by provider-wiring §3.9 (2026-08-21):* the no-provider state is now the **end of the
discovery ladder**, not the default first run. With no file and no `HEPH_OPENAI_*` overlay,
`cli` discovers providers — a running Ollama at `127.0.0.1:11434`, then `ANTHROPIC_API_KEY`,
then `OPENAI_API_KEY` — and synthesizes the config the user would have written; this state is
reached only when all three rungs come up empty. The notice therefore names the three ways
in: run Ollama, set a key, or write `hephaestus.toml`.

### 5.8 `/model` — the model picker (2026-08-21)

The config side is provider-wiring spec §3.8: `hephaestus.toml` gains named `[models.<name>]`
profiles beside the default `[provider]`, and `build_agent_parts` resolves the session's
`model` string against them instead of ignoring it. This section is the TUI surface over that
roster, part of the §5 v2 family. Four rulings:

> **Ruling 1 — the roster reaches the TUI as plain data, upholding §2.1.** `cli` loads the
> config once, builds `Vec<ModelChoice { name, model_tag, endpoint }>` (default profile first),
> and passes it through `RunOptions.models` into `tui::run`. The TUI never opens
> `hephaestus.toml`, exactly as it never opens a store — the types are defined in `tui`, filled
> by `cli`, and the dependency answer of §2.1 does not change. The `hephaestus tui` line gains
> `[--config PATH]`, the same flag `repl`/`serve` already take.
>
> **Amended 2026-08-23 (§12 Q6, protocol-amendments-gui-plan.md Task 10): the roster is now
> fetched over the wire, not passed in-process.** `RunOptions.models`, `ModelChoice`, and
> `cli::model_roster` retire; `tui::run` calls `Client::fetch_models` — a second blocking
> pre-thread round trip, right after `Client::handshake` and before `App::entry` — sending
> `models/list` and storing the `Vec<ModelProfileView { name, model_tag, dialect, base_url }>`
> it answers with. The TUI still never opens `hephaestus.toml`: it asks the server, exactly
> like every other client would, which is the point Q6 raised and this closes.
> `endpoint_label` (the `"{dialect} · {host}"` cosmetic string) moves into `tui::render`,
> because `ModelProfileView` carries only the parts (Ruling D2, protocol-amendments-gui.md
> §4.2) — the rendered label is the client's to build.

*Amended by provider-wiring §3.9 (2026-08-21):* the roster `cli` fills is usually
**discovered** rather than authored — with no config file, the discovery ladder's found models
populate the same roster — so nothing in this section changes when the config was synthesized
instead of written.

> **Ruling 2 — `/model` is an overlay, `/model <name>` is direct.** Bare `/model` opens a modal
> picker in the same overlay pattern as `/sessions` (§5.1), with the active session's model
> marked; `↑`/`↓`/`Enter` select, `Esc` dismisses. `/model <name>` switches without the
> dialog. An unknown name is a **local** error listing the roster — nothing is sent, the same
> shape as an unknown `/verb` (§5.3). An empty roster renders §5.7's honest no-provider notice,
> not an empty dialog.

> **Ruling 3 — a model switch starts a NEW session in the same cwd, and says so.** A session's
> model is fixed at `session/create`: one `Preamble` per session and cache-prefix stability are
> CLAUDE.md invariants, and the model is part of what that prefix was built against. The switch
> chain is the overlay-`Enter` chain of §5.1 with create in the middle —
> `stream/unsubscribe` → `session/create { cwd, model: name }` → `stream/subscribe`,
> sequential per §3.1 — and the new transcript opens with a notice naming the switch and the
> fact that it is a new session. Entry (§5.1), `/new`, and the overlay's `n` create with the
> **default** (first) roster entry.

> **Ruling 4 — the status bar shows the roster name.** The §5.4 model segment becomes the
> roster name of the active session's model; `no provider` appears only when the roster is
> empty. `/status` lists the full roster (name, tag, endpoint) alongside the capability and
> version facts it already prints.

| Option | Verdict |
|---|---|
| Mid-session model mutation (switch inside the running session) | **Rejected.** The session's `Preamble` and cache prefix were built once, at create, against one model; switching under them means either rewriting history (never — the log is append-only) or appending a second `Preamble` (forbidden — exactly one per session, CLAUDE.md). Any "seamless" switch would be one of those two lies wearing a convenience. |
| **New-session switch, announced** | **Chosen.** The event log stays honest — every event of a session was produced under that session's one model, and the stored `model` string is now a real selection key (provider-wiring §3.8), so replay means what it says. The cost is an explicit seam the user sees, which is the point. |

Provenance: claude-code's `/model` command and its Shift-Tab-adjacent model surface
(reports/claude-code.md §7), opencode's model-picker dialog — one of its `dialog-*` overlay
family (reports/opencode.md §7), and pi's `/settings`-family selectors (reports/pi.md §7) all
converge on picker-as-dialog, the same shape §5.1 chose for sessions. For the switch-is-loud
half, codex's provenance-tracked Custom-vs-Model prompt handling is the citation: a change of
what the model runs under must be explicit and attributed, never silent (reports/codex.md §4).

One gap was recorded rather than papered over, and has since closed: a `serve`-driven
**remote** client used to have no roster — `RunOptions.models` was in-process plumbing, and the
protocol had no method that listed model profiles. Recorded as §12 Q6, ruled by
protocol-amendments-gui.md §4: `models/list` answers it, and every client — including this one
— now fetches the roster the same way (§5.8 Ruling 1, amended). A build with no provider
configured still renders the honest §5.7 empty state, never a fabricated list.

---

## 6. Rendering

The REPL's `render.rs` established the vocabulary — one visual shape per event kind, seq always
visible, provenance walkable — and the TUI keeps the vocabulary while replacing the medium:
prefix-tagged plain lines become ratatui `Line`s with styles. Conceptual reuse, not code reuse;
the crates do not share rendering code, because a `String` renderer and a widget renderer that
must agree would be the two-definitions hazard this workspace keeps designing out.

> **Ruling: `render.rs` matches every `SurfaceEvent` variant by name — `Preamble`,
> `UserMessage`, `AssistantMessage`, `ToolResult`, `Shadow` — and every journal event kind, with
> no wildcard arm.** A sixth surface variant must break this crate's build; that is the closed
> surface (CLAUDE.md) doing its job at the far end of the wire. A census test pins the count
> against `SurfaceEvent::VARIANTS`.

The transcript model is a `Vec<Block>` in seq order, each block one event's rendered lines plus
its `Seq`; the viewport is a window over the flattened lines. Blocks are appended as
notifications arrive and never mutated — the transcript is itself append-only, which makes
scroll positions stable and rendering a pure function of `(blocks, viewport)`. A `Shadow` event
appends a block *describing* the shadowing (`supersede seq 12 — output evicted`); it does not
reach back and rewrite the shadowed block, because the transcript renders the log, not the
projection, and the log is immutable. `/context` is how you see the projection.

*Amended by §5.6 (2026-08-21):* this section's per-event vocabulary and append-only
`Vec<Block>` transcript now describe the **`/wire` debug view**, where they survive verbatim.
The default session screen renders §5.6's chat-item projection instead — derived from the same
events, with tool cards updated in place as presentation state. The census ruling above binds
both paths: the projection, too, matches every variant by name (to a chat item or an
explicitly ruled hidden rendering), so a sixth surface variant breaks the build in either
view.

---

## 7. Structure

```
crates/tui/src/
  lib.rs         crate docs, lints; run<R, W> — terminal setup/teardown, thread spawns, the loop
  client.rs      Client<W>: id minting, frame encode, the single in-flight slot, handshake
  app_event.rs   AppEvent + spawn_reader(R) → mpsc; BadFrame/ServerClosed semantics
  input.rs       InputSource trait; CrosstermInput (the real thread), ScriptedInput (tests)
  app.rs         App: screen, session, capabilities, turn state, pending; update(AppEvent)
  transcript.rs  Block model, the append-only transcript
  render.rs      event → Lines (every variant named), ContextView, RpcError, status bar
  editor.rs      the line editor: buffer, cursor, history
  command.rs     slash-command parse: &str → Command (no clap, same reasoning as cli §4)
  screens/
    picker.rs    the /sessions overlay (demoted from the v1 entry screen, §5.1)
    session.rs   transcript + input + status bar screen; viewport math and scroll state
```

`app::update(&mut self, AppEvent) → Vec<Effect>` is pure state transition — `Effect` names a
request to send or a terminal action to take, and `run` is the only place effects meet IO. That
split, not any test harness, is what makes layer 1 of §9 possible.

In `cli`: `main.rs` gains the `tui` arm — same store, same pipes, same server thread as `repl`,
then `tui::run(BufReader::new(b_read), a_write)` instead of `repl::run`. The `cli` crate's own
zero-external-dependency stance is preserved: the edge is internal, and `main.rs` still never
names ratatui types beyond the call.

---

## 8. Worked example — a session, keystroke by keystroke

`hephaestus tui --db /tmp/h.db`, run from `/w/hephaestus`. As cli spec §8's transcript is
normative for the REPL, the behaviour narrated here is normative for the v2 screens — sketched
at reduced width; the widgets scale, the content does not change.

No picker. The handshake completes, `session/create` fires with the canonicalized process cwd
and the configured model, `stream/subscribe { from_seq: 0 }` follows (sequentially — §3.1),
and the user is looking at a conversation with the composer focused:

```
┌ hephaestus ───────────────────────────────────────────────────┐
│ session started · 6 tools                                     │
│                                                               │
├───────────────────────────────────────────────────────────────┤
│ > ▎                                                           │
├───────────────────────────────────────────────────────────────┤
│ idle · claude-opus-5 · 01JD8… · /help                         │
└───────────────────────────────────────────────────────────────┘
```

The dim `session started · 6 tools` line is the whole Preamble rendering (§5.6); the status
bar is §5.4's five facts and nothing else. (In the no-provider build the bar reads
`idle · no provider · 01JD8… · /help`, and the first submitted turn draws §5.7's notice
instead of a result — the session and its log are real either way.)

The user types, edits mid-line (`←`, `Alt-b`, insert), and submits. `Enter` sends
`turn/submit` (`TurnExecution` is served); it becomes the single in-flight request (§3.1), the
status bar flips to the running state, and `Tick` animates the spinner while the synchronous
server runs the turn (§4). The editor stays live meanwhile — a second `Enter` queues its line
rather than sending. Then the burst: every event of turn 4 arrives as `stream/event`
notifications **before** the `turn/submit` response (server spec §6.2, observed from the
second client), and the projection consumes them —

```
┌ hephaestus ───────────────────────────────────────────────────┐
│ you    fix the failing test                                   │
│                                                               │
│ agent  The fixture assumed a stable ordering…                 │
│ ▸ read  crates/core/src/turn.rs          ✓  214 lines         │
│ ▸ bash  cargo test -p hephaestus-core    ⠸                    │
├───────────────────────────────────────────────────────────────┤
│ > and check the fixtures▎                                     │
├───────────────────────────────────────────────────────────────┤
│ turn 4 · 7s ⠸ · claude-opus-5 · 01JD8… · /help                │
└───────────────────────────────────────────────────────────────┘
```

— each tool call as a card whose args summary is the command line or the path, whose glyph
flips from spinner to `✓`/`✗`/`⊘` when the matching `ToolResult` arrives by call id (§5.6). No
seq numbers, no lane/slot coordinates, no origin tags: those are one `/wire` away, rendered by
v1's `render_event` verbatim. The `TurnSubmitted { session, turn, reason }` response is
destructured to close the running state for turn 4, `reason` is rendered if the turn ended by
anything other than completion, and the status bar returns to `idle`.

`/sessions` opens the overlay (§5.1) over the conversation:

```
   ┌ sessions ───────────────────────────────────────────┐
   │ ▸ 2m ago    4 turns   hephaestus     01JD8…         │
   │   3d ago    0 turns   scratch        01JC4…         │
   │                                                     │
   │   Enter switch · n new · c close · d hide · Esc dismiss │
   └─────────────────────────────────────────────────────┘
```

Relative time, turn count, cwd basename, short id — no bare id column, no model column
(closed sessions would render dimmed). `Esc` closes it; `Enter` on the other row would
unsubscribe, resume, and resubscribe in sequence, with a crash-repaired session announcing its
repairs in the transcript, same content as cli spec §8's `repaired:` lines.

`/seq 13` renders the full event (the cli spec §5.2 provenance contract, unchanged: `seq`
output must show more than the line the user came from). `/status` prints the capability
roster and versions the v1 bar used to recite. `/export /tmp/s.jsonl` answers with
`exported N events`. `/quit` restores the terminal — raw mode off, alternate screen left — and
exits, dropping the write half so the server thread unwinds exactly as `cli::shut_down` does.

---

## 9. Testing a TUI

Two layers, mirroring cli spec §7 — and the second one is where the experiment's measurement
(§11) lives:

1. **Scripted app logic, no terminal, no server.** `App::update` driven by a script of
   `AppEvent`s whose frames come from canned `ServerMessage` values over an in-memory duplex;
   key events injected through `ScriptedInput` (the `InputSource` trait exists for exactly
   this — the real crossterm thread is one implementation, a `Vec<KeyEvent>` is another).
   Rendering asserted with `ratatui::backend::TestBackend` buffer snapshots: the `/sessions`
   overlay with three sessions, the transcript after a burst, the status bar in each state,
   the editor mid-edit. Layer 1 can stage what a real server rarely produces —
   every `ErrorData` variant, a stray response id, a `BadFrame` — cheaply and deterministically.
2. **End to end: real server thread, real `std::io::pipe()`, temp database.** The full
   topology as `hephaestus tui` wires it, driven by scripted key events, asserted on
   `TestBackend` snapshots and on the database's own contents (the export file exists; the
   session's log holds the turn). This layer proves the threads, the EOF chain, and the
   shutdown ordering — none of which layer 1 touches.

The input thread is behind `InputSource` precisely so no test anywhere needs a tty; CI has
none. The reader thread *is* exercised in layer 2 as-is — it is generic over `R: BufRead`, and
a pipe is a pipe.

---

## 10. What changes when the server reader/writer split lands

server-crate.md §6.1's dispatch/writer split makes `handle` able to flush notifications while a
turn runs. *(2026-08-22: that split is now fully ruled as server-crate.md §6.4 and planned in
[docs/plans/server-split-plan.md](../plans/server-split-plan.md) — server-side only; the
client-side work and retirements below stay a separate client plan, as that plan's own
out-of-scope list confirms.)* This crate is built so that day is a deletion, not a redesign:

- **Streaming falls out.** The transcript already renders events as notifications arrive
  (§5.1); today they arrive in a burst, afterwards they arrive live. The rendering path does
  not change — only the arrival rhythm does. This is the direct payoff of making the
  subscription the transcript's only data source.
- **The turn-running state shrinks.** The spinner stops being the whole story between submit
  and burst and becomes a footer accent while real events stream above it. Elapsed-time display
  stays — it is honest in both worlds.
- **Approvals light up by handshake, not by release.** When the server starts serving
  `Approvals`, the §4 gate opens on its own: the capability check is already written, and the
  work is the affordance itself — an approval prompt rendered from `approval/request`,
  answered with `approval/respond`. Same shape for `Steering` (`turn/steer` from the input line
  mid-turn) and `Compaction`. *(Done, 2026-08-22: the approval modal, Esc-interrupt, and
  mid-turn steering all landed — `crates/tui/src/screens/approval.rs`, `session::escape`,
  `App::submit_line`'s steering branch. The gate opened on the handshake —
  `Capabilities::v1_with_controls` — and the two OUTBOUND affordances (`turn/steer`,
  `turn/interrupt`) needed no new check: they already consulted `Capability::Steering`.
  The prediction was WRONG in one place, caught in review the same day: the INBOUND path
  had no gate at all, so a server that never advertised `Approvals` could push an
  `approval/request` and this client would open a modal and harvest the keystroke that
  answered it. §4's rule binds the arrival of a prompt exactly as it binds the sending of
  a control; `App::on_notification` now refuses an unadvertised prompt with a banner and
  never queues it (`an_unadvertised_approval_request_is_refused_and_never_prompts`).
  `Compaction` stays gated, honestly, because the server still does not serve it.)*

  *(Amended again 2026-08-22, from a user report with a screenshot: the modal that landed
  above showed **the WHY and not the WHAT**. It read `tool call call_yo7r2z80`, then the
  policy's reason text, then `policy tool-policy` and the key legend — and nothing anywhere
  named the `curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"` that was about to
  run. The root cause was upstream, in the wire prompt (server-crate.md §6.4.5a's amendment):
  `name` and `args` were being dropped at the server seam, so this modal had nothing to show.
  With those fields on the wire, `screens/approval.rs` now renders, in order: the tool-call id
  (dim, a correlation handle and nothing more), the **tool name** in the accent, the
  **arguments in full** indented beneath it, then the policy summary and policy label (both
  dim), then the unchanged key legend on a row reserved at the bottom so it can never be the
  thing pushed off screen. The arguments are rendered per tool — `bash` shows its whole
  `command`, `read`/`write`/`edit` show their `path`, anything else (including a call whose
  expected argument is missing) falls back to `serde_json::to_string_pretty` — and they are
  **wrapped, never truncated**: a private greedy word-wrap in that module hard-splits tokens
  wider than the modal rather than clipping them, because a `bash` line missing its tail is
  the whole bug. The modal is now sized to its content instead of stretching over the
  transcript. Tests: `the_modal_shows_the_whole_bash_command_wrapped_never_truncated` (asserts
  the command's TAIL is on screen and that the wrapped fragments reassemble verbatim),
  `a_very_long_command_still_ends_on_screen`, `a_file_tool_shows_its_path`,
  `an_unknown_tool_falls_back_to_pretty_json`,
  `a_malformed_bash_call_degrades_to_json_rather_than_to_nothing`, and
  `wrap_never_drops_a_character`. `render.rs` is gaining a general wrapping helper; when it
  lands, this module's private `wrap` should be retired in favour of it.)*
- **Nothing about the transport, the threads, or correlation changes.** One request in flight
  (§3.1) remains sufficient after the split: the expensive thing — the turn — already runs
  without holding the UI, and every other request is cheap. What the split removes is the
  deadlock precondition that made the discipline *mandatory* (transport.rs); loosening to
  pipelined requests would then be a possible ruling, but nothing in this crate wants it, and
  it does not happen as a side effect. *(Amended 2026-08-22: half right. Ordinary requests
  indeed did not want it and did not get it. But the three **control** frames turned out to
  need the bypass not for latency but for liveness — an approval answer behind the slot waits
  on the turn that is waiting on the approval. §3.1's dated amendment rules exactly that
  narrowing, and nothing wider.)*

To **actively retire** on that day, recorded here so it lands in the server split's brief:

- The burst explanation in `/help` and any "events arrive after the turn completes" notice —
  once false, each becomes a lie the day it stops being true. *(Done, 2026-08-22, in two
  stages. Stage one retired the burst notice when the server split landed and replaced it with
  the honest CLIENT-side gap — "no affordance … auto-denied". Stage two, the same day, retired
  THAT notice when the affordances landed, along with `session::escape`'s
  "mid-turn interrupt requires the server reader/writer split" line and the composer
  placeholder's "input will be queued" (false against a steering server). The tripwire test in
  `command.rs` now asserts the retirement in the other direction — `HELP` must NOT contain
  "no affordance" or "auto-denied" — and `/help` documents the keys instead.)*
- The layer-2 test that asserts the burst *is* a burst (all turn events render only after the
  turn completes — the notifications still precede the `TurnSubmitted` response, per server
  spec §6.2) inverts into the streaming assertion (events render live, mid-turn). The test
  file carries a comment naming this paragraph. *(Done, 2026-08-22: inverted alongside
  server-split-plan Task 4 — append-time flush made the quiescence half false, so the
  inversion could not wait for the client plan; see
  `turn_events_render_live_mid_turn_before_the_turn_submitted_response` in
  `crates/tui/tests/end_to_end.rs`.)*

---

## 11. The experiment's measurement

The hypothesis (experiments README): a ratatui client over the **unchanged** client protocol
replaces the REPL for interactive use, with zero changes to `protocol` and `server`. Measured
as:

1. **The layer-2 suite passes against the unchanged server.** Any needed server change beyond
   the already-specified §6.1 split falsifies "client-agnostic" and gets recorded, not
   patched around.
2. **The coverage checklist**: every protocol method the REPL exercises is reachable from the
   TUI — `initialize`, `session/create|list|resume|close|delete`, `log/append` (fallback arm),
   `turn/submit`, `log/context|events|eventsBySeq`, `stream/subscribe|unsubscribe` — as
   a test that walks the list, not prose. *(List amended 2026-08-23: `export` dropped —
   `log/export` left the protocol (gateway-crate.md §9); `/export` now exercises
   `log/events` like every other paging client, already named here. Amended again 2026-08-30
   (batch E8, gui.md §8 item 8's UI half): `session/delete` joins the list, DELIBERATELY —
   the overlay's `d` key (§12 Q5, ruled+landed below) is the mechanism, mirroring `c` close.
   See `crates/tui/tests/end_to_end.rs`'s
   `coverage_checklist_every_repl_method_is_reachable_from_a_tui_code_path`, whose 13-method
   list this describes verbatim.)*
3. **Any protocol gap found is written into §12** the way cli spec §10 Q1 recorded `last_turn`:
   what a client needed to ask, and why the protocol could not answer. §12 Q5 already holds a
   candidate found at spec time.

**Measured, 2026-08-21 — the hypothesis held.** The layer-2 suite (5 tests,
`crates/tui/tests/end_to_end.rs`) passes against the unchanged server: zero changes to
`protocol` and `server`. The checklist test asserts *set equality* over the list in point 2,
so every REPL method is reachable and the TUI emits nothing beyond the list — no
steering/approvals/compaction request exists while those capabilities are `not_yet_served`.
One gap surfaced during implementation, and it was client-side, not protocol: the handshake as
planned returned only `Capabilities`, discarding the `initialized` reply's
protocol/schema/server versions — fixed by `Client::handshake` returning `Connected` (§3.2),
no wire change. Q5's `session/delete` candidate stayed open and unexercised until batch E8
(2026-08-30) gave the overlay's `d` key the affordance — see §12 Q5's own closure below.

---

## 12. Open questions

**Q1 — Unbounded transcript memory.** The `Vec<Block>` model (§6) holds every rendered event
for the session's life. Fine at REPL-era session sizes; a long agent session with large tool
outputs will eventually make it hurt. The eventual answer is windowed rendering over
`log/events` paging — but building it now, before a session has ever been slow, is the 1.7
violation this spec keeps declining. Revisit with a measured session in hand.

**Q2 — The input thread outlives `run`.** §3.3 detaches it because `crossterm::event::read`
cannot be interrupted. Harmless while `tui` exits the process; wrong the day `tui::run` must
return to a caller that keeps the terminal (say, a `tui`→`repl` handoff). If that day comes,
the known fix is a poll-with-shutdown-flag loop in `CrosstermInput` — accepted latency cost,
behind the `InputSource` trait, invisible to everything else.

**Q3 — `/wire` volume.** Interleaving traced frames as dim transcript lines (the v1 shape) is
faithful but loud once turns stream (§10): a busy turn would bury the conversation in its own
plumbing. A separate toggleable pane was considered and deferred — it is a split pane by
another name (§5.5). *Amended by §5.6 (2026-08-21):* `/wire` is now a full-screen mode, not an
inline toggle, which removes the burying-the-conversation half of the concern; the volume
question survives *inside* the mode and still waits for post-split measurement.

**Q4 — The crossterm version coupling.** `ratatui` pins its own crossterm; this crate names
crossterm directly (§2.1). The two versions must agree or event types mismatch across the
boundary. Accepted and recorded: the alternative — using ratatui's re-export — hides a real
dependency from the `EXTERNAL` map, and the map's whole point is that no dependency is hidden.
A version bump touches both lines of `Cargo.toml` at once.

> **Q5 — The picker wants `session/delete`, and the protocol has no such method. → RULED
> 2026-08-23: soft delete.** This spec was right to refuse the question — the answer needed an
> event-sourcing decision, not a UI one — and right to record it rather than bolt a method on.
> gui.md §7.4 supplies the decision: **the log is the truth, and truth does not get deleted.**
> `session/delete` appends a `JournalEvent::SessionHidden`; the row, every event,
> `session/resume`, `log/context` and `log/export` are all unchanged; `session/list` takes a
> `HiddenFilter { Exclude | Include | Only }` and excludes hidden sessions by default.
> Deletion of the *file* remains the user's, with `rm`. Two prior measurements stand as recorded:
> the picker shipped with `c` close and no delete affordance (Task 10, 2026-08-21) and the
> layer-2 suite never wanted one — so this closes a gap the TUI *found*, for a client that
> actually feels it, which is what §11's measurement discipline was for. The TUI's picker gains
> the affordance when it wants it; nothing here obliges it to. Spec:
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §3.
>
> **Ruled+landed, 2026-08-30 (batch E8, gui.md §8 item 8's UI half):** the picker DID want it.
> The overlay's `d` key hides the selected session — `Request::DeleteSession`, the exact `c`
> close shape (no confirm modal, list stays open and refreshes) — and §11's coverage checklist
> now walks and reaches `session/delete` deliberately instead of parking it in `repl_only`.
> Hiding the currently active session is not special-cased: `session/delete` is a pure listing
> property (gui.md §7.4), so unlike `session/close` there is nothing for
> `Response::SessionDeleted` to reconcile in `App` state either way. gui.md §133 rules the web
> client never calls this method; that ruling is unaffected and unre-decided by this TUI-side
> landing.

**Q6 — Remote (`serve`-driven) clients have no model roster. → RULED 2026-08-23:
`models/list`.** The restraint was right: what a server advertises about its configuration is a
protocol ruling, not a UI one. gui.md §7.1 makes it, and
[protocol-amendments-gui.md](protocol-amendments-gui.md) §4 specifies it — a `models/list`
method under a new `Models` capability, returning `Vec<ModelProfileView { name, model_tag,
dialect, base_url }>` with the default first and **never** an `api_key`. It is a method rather
than an `initialize` field for a reason this spec's own §10 supplied: capability gating binds
both directions, and nothing riding on the handshake can be gated. **§5.8 Ruling 1 is amended
with it:** the roster no longer reaches the TUI as `RunOptions.models` in-process data — the
TUI asks the server, like every other client, and `cli::model_roster`, `RunOptions.models` and
`ModelChoice` retire. `endpoint_label` moves here, because the rendered label is the client's.
Everything §5.8 rules about the *surface* — overlay picker, `/model <name>` direct, new-session
switch, roster name in the status bar, honest empty state — is unchanged.

---

## 13. Restyle — The Ledger and the Forge (2026-09-19)

A visual-and-copy-only pass, scoped by the coordinator's own brief: bring the TUI to the
product identity `docs/plans/ui-product-pass.md` ("The Ledger and the Forge") already gave the
web client. Zero behavior, protocol, or event changes; zero new dependencies
(`cargo tree -p hephaestus-tui` is unchanged in shape — no new crate, no new line). Every
decision below is this crate's own translation of a web decision, cited by file and line where
one exists; the two places this crate had to invent something the web has no analogue for
(named colors, the terminal gauge glyphs) are named as inventions, not smoothed over.

### 13.1 `crates/tui/src/theme.rs` — one module, every color/style/glyph

Deliverable 1's own words: "no ad-hoc `Color::` literals left in `render.rs`/`chat.rs`/
`screens/*.rs`". Pinned by a test, not a convention: `theme::tests::color_literals_live_only_in_theme_rs`
walks every `.rs` file under this crate's `src/`, theme.rs excepted, and fails if any of them
spells the substring `Color::`. Before this pass that substring appeared 13 times outside
`theme.rs` (12 in `render.rs`, 1 in `screens/session.rs`) — five named-color role constants
(`ACCENT`/`OK`/`WARN`/`ERR`/`CODE`, all `Color::Cyan`/`Green`/`Yellow`/`Red`), the five-armed
`surface_style` match, one stray `Color::Cyan` in the `/context` node-role tag, one
`Color::Red` banner in `screens/session.rs`, and the doc comment that argued for all of it.
After: zero, everywhere but `theme.rs`.

**The reversal, stated as a decision, not a drift.** `render.rs`'s pre-existing doc comment
(quoted in `theme.rs`'s own top doc comment, which now carries the argument) chose named
`Color::*` terminal colors specifically because they "resolve through the user's terminal
theme" — a real, general argument for portability. This pass overrides it for one reason: "The
Ledger and the Forge" is not a general palette, it is `web/src/index.css`'s *specific* hexes
(`#1c2126` graphite, `#ff7a1a` incandescent, …), and a TUI that kept named colors would not be
wearing the same identity, it would be wearing a looser one that reuses some of the same words.
So every token in `theme.rs` is `Color::Rgb`, copied byte-for-byte from `index.css`'s dark
`:root` block. The honest cost: a terminal with no truecolor support will not render these
hexes faithfully, and this crate took no dependency and negotiated no capability to detect or
degrade that case — it joins the ordinary majority of truecolor TUIs and says so in `theme.rs`
rather than leaving it to be discovered. `scripts/check_boundaries.py` is unaffected (`ratatui`
already speaks `Color::Rgb`; nothing new was added to `EXTERNAL["tui"]`).

**Dark only, not both themes.** `web/src/index.css` ships "iron at night" (dark, the identity)
and "workbench daylight" (light, its twin) behind a `prefers-color-scheme` media query and a
`data-theme` override. This crate ports "iron at night" only. Spec §5.5's existing ruling — "one
deliberate palette, no theme system... a theme system with one theme is scaffolding" — already
argued against adding toggle machinery for a need that had not spoken; porting a second,
unreachable palette to sit beside the first would be exactly that scaffolding, worse. A
terminal's own light/dark preference is already outside this crate's control, which is the same
portability argument §5.5 made for named colors — spent here on which *one* identity to carry,
not on whether to carry it at all.

### 13.2 The token map

24 named constants in `theme.rs`: 13 colors copied verbatim from `index.css`'s `:root` block
(`SURFACE_PAGE`, `SURFACE_CARD`, `SURFACE_WELL`, `TEXT_BODY`, `TEXT_STRONG`, `TEXT_MUTED`,
`HEAT`, `HEAT_CORE`, `STEEL`, `GOOD`, `BAD`, `RULE`, `RULE_STRONG`) each with its own
`--token-name` provenance comment; 1 color hand-derived from a documented CSS formula
(`HEAT_WARM_MIX`, `web/src/ui/Composer.tsx`'s `color-mix(in srgb, var(--heat) 50%,
var(--steel))`, computed by hand since ratatui has no `color-mix`); 4 tool-card glyphs unchanged
from v1 (`GLYPH_RUNNING`/`OK`/`FAILED`/`SKIPPED` — no web counterpart needed, these are
terminal-native and were never AI-default cliché in the first place); 4 gauge-specific glyphs
that ARE inventions with **no web counterpart** (`GAUGE_FILLED`/`EMPTY`/`UNKNOWN`/`WIDTH` — the
web gauge is a CSS width percentage and a `color-mix` gradient, neither of which exists in a
terminal cell grid, so this crate had to choose a ten-cell `█`/`░` bar and a per-cell gradient
sample instead of copying anything); and 2 numeric thresholds (`HEAT_WARM_PERCENT` = 60,
`HEAT_HOT_PERCENT` = 85) copied from `web/src/ui/heat.ts`'s own constants, which are themselves
`crates/core/src/config.rs`'s `COMPACTION_TARGET_PERCENT`/`COMPACTION_TRIGGER_PERCENT` — the
gauge reads the harness's own thresholds, on both clients, by the same chain of custody.

Role mapping (the heat/steel rule, `web/src/ui/README.md`, verbatim: "heat means happening/do
... steel means where/what"), applied site by site:

| TUI element | Before | After | Web counterpart |
|---|---|---|---|
| Running tool card glyph | `ACCENT` (cyan) | `theme::heat()` | `ToolCard.tsx`'s `STATE_SURFACE.running` (`border-heat bg-tint-heat`) |
| Ok tool card glyph | `OK` (green) | `theme::good()` | `STATE_SURFACE.ok` (`border-good`) |
| Failed tool card glyph + message | `ERR` (red) | `theme::bad()`/`error_style()` | `STATE_SURFACE.failed` (`border-bad`) |
| Skipped tool card glyph | `WARN` (yellow) | `theme::muted()` | `STATE_SURFACE.skipped` (`border-rule bg-surface-card` — "the one neutral") |
| Turn-running spinner | `ACCENT` | `theme::heat()` | the seq rail's live tick (`.seq-tick-live`, `--heat`) |
| Composer border/prompt while running | `ACCENT` | `theme::heat()` | same — live/doing |
| Streaming response cursor `▌` | `dim()` | `theme::heat()` | `Transcript.tsx`'s streaming caret, `bg-heat animate-pulse` |
| Approval modal border | `ACCENT` | `theme::heat()` | no direct web analogue (approvals render inline there); kept heat as "a live gate demanding action now" |
| User gutter `❯` | `ACCENT` | `theme::steel()` | no direct web analogue; steel because it identifies *who*, not *what is happening* |
| User message body | plain bold | `theme::strong()` (bold + `TEXT_STRONG`) | the user's words are `--text-strong` in prose, `--steel` nowhere near them |
| Welcome wordmark "hephaestus" | `ACCENT` | `theme::steel()` | brand identity is structure, not activity |
| Active model name (status bar) | `ACCENT` | `theme::steel()` | `ModelChip.tsx` |
| Session/model/skills picker `▸` cursor | `ACCENT` | `theme::steel()` | idle affordance, `ui/README.md`'s own example |
| Inline `` `code` `` in markdown-lite | `CODE` (yellow) | `theme::steel()` | naming a symbol/path is "what" |
| Recovery hint `→ resume …` | `WARN` | `theme::hint_style()` = `theme::steel()` | guidance is an idle affordance, not an alarm |
| General warning lines (`⚠`) | `WARN` | `theme::bad()` | `index.css`'s `[data-sanitize-flag]` failure grammar (`tint-bad`/`bad`) |
| `/context`/`/wire` role tags | Magenta/Cyan/Green/Yellow/DarkGray | steel/steel/heat/`HEAT_CORE`/muted | **no web counterpart, and the one deliberate relaxation of the heat/steel rule** — see `theme.rs`'s top doc comment: five colors distinguishing five *participants*, not five *states* |
| All structural dim chrome (`seq` numbers, notices, idle borders) | `Modifier::DIM` only | `theme::dim()` = `TEXT_MUTED` + `Modifier::DIM` | `--text-muted` |

### 13.3 The heat gauge — the signature

Product-pass "Signature" item 2, ported whole: `crates/tui/src/theme.rs`'s `HeatState`/
`HeatReading`/`HeatInput`/`heat_reading`/`heat_label` are a line-for-line port of
`web/src/ui/heat.ts`'s pure decision half (same five states, same two thresholds, same
`unknown`-before-`quenched` ordering argument, same two `UnknownReason`s), kept separate from
the drawing code for the same reason `heat.ts`'s own header doc gives: so the decision is
exercised directly, without a widget in the way. `render.rs`'s new `heat_gauge_spans` is this
crate's `Composer.tsx`'s `HeatGauge` — it draws what `theme.rs` decided, nothing more.

Before this pass **no heat gauge existed in the TUI at all**: `App` tracked only the running
session-spend fold (`tokens: Option<TokenTotals>`, the status bar's "N in / N out"), and
`SessionSummary.context_window` (on the wire since ctx-window-plan.md, `PROTOCOL_VERSION` 18)
was read nowhere — every fixture across the crate set it to `None` and nothing consumed it.
This pass adds:

- `App::latest_body_tokens: Option<u64>` — the NEWEST `Metric { Tokens }` sample's body size
  (`input + cache_read + cache_write`), updated alongside (never replacing) the existing
  `tokens` fold in `App::project_event`. This is `web/src/ui/heat.ts`'s own distinction,
  restated for Rust: `AppState.latestTokens` (the gauge's fill) is not `AppState.tokens` (the
  status bar's spend total) — same session, two different questions.
- `App::heat_reading()` — reads `latest_body_tokens`, the current session's
  `context_window`, and whether the newest chat item is `ChatItem::Compacted` (mirroring
  `ui/App.tsx`'s own `justCompacted`: "computed from the chat projection's own newest compacted
  row", not tracked as a separate flag), and calls `theme::heat_reading`.
- `render::status_line` gained a fifth parameter, `heat: theme::HeatReading`, and a new
  segment between the turn state and the model: `heat [██████████] NN%` (or a dashed
  `[··········] no window` / `no usage yet` when unknown). Ten cells — the terminal-scale stand-
  in for the web gauge's 96px track. `hot`'s fill gradient-steps per cell from `HEAT` to
  `HEAT_CORE` (`theme::heat_gradient_step`, sampled once per cell since a terminal cell cannot
  itself carry a CSS `linear-gradient`); `warm` is the flat hand-mixed `HEAT_WARM_MIX`; `cold`
  and `quenched` are flat `STEEL` — all three read straight off `Composer.tsx`'s own
  `HEAT_FILL_CLASS` table.

This is new derived state, not a new protocol capability: `context_window` was already on the
wire, `Metric { Tokens }` was already consumed, and `ChatItem::Compacted` was already a real
chat-projection item. Nothing here changes `events::SCHEMA_VERSION`,
`protocol::PROTOCOL_VERSION`, a `Request`/`Response`/`Notification`, or a `Capability` — the
gauge is a pure read of state this client already held (or already had on the wire and had not
yet looked at), exactly the standing this crate's own `/status` and `/context` views already
have.

### 13.4 Copy pass

Per the brief's voice (`ui-product-pass.md` §Copy: "the system's own words: ledger, forge,
heat, pressure; short; no exclamation marks; no chatty confirmations") — audited first: this
crate already carried **zero** exclamation marks and **zero** chatty confirmations in any
production string (`grep` across `src/` found only two in a test fixture literal,
`editor.rs`'s `"original!"`). The existing voice (`command.rs`'s `HELP`, `App`'s notices and
banners) is already terse, technical, and heavily test-pinned; this pass left it untouched
rather than rewrite well-working, well-tested copy for marginal voice gain. Two strings
changed, both in the one surface the product-pass names by its own vocabulary
(`ui-product-pass.md` §Layout: "sessions as ledger rows"):

1. `screens/overlay.rs`'s `/sessions` modal title: `" sessions "` → `" the ledger "`. The
   `/sessions` command, its keybinding, and every other affordance are unchanged — only the
   displayed title moved to the product's own name for this exact list.
2. Its empty state: `"(no sessions yet)"` → `"the ledger is empty — n starts one"` — the
   product-pass's own bench-panel convention, "empty bench panels say what would fill them",
   applied to the one TUI surface that has an empty state worth naming.

### 13.5 Tests

284 tests before this pass; after, the count grew by the new coverage this section adds
(`theme.rs`'s own gauge-decision suite, the crate-wide `Color::` boundary test, and the new
`render.rs` `TestBackend`/styled-cell assertions for the gauge, a tool-card-plus-approval
transcript, the empty state, and the picker) plus the color/text updates every existing
color-assertion test needed to stay honest about its own new value (documented in the diff,
not hidden): `accent ❯ gutter` → `steel ❯ gutter`, `the ✓ cell is green` → `is good-green`, `the
⊘ cell is yellow` → `is muted — neutral, not a warning`, and the streaming-cursor test's `the
cursor is dim` assertion replaced with an assertion that it carries `theme::HEAT` (the cursor's
color changed, from dim to heat, as part of this pass — see 13.2's table). See the commit for
the exact before/after count.

### 13.6 What this pass did not touch

No full-screen background fill: `SURFACE_PAGE`/`SURFACE_CARD`/`SURFACE_WELL` are named in
`theme.rs` for provenance completeness but are not painted anywhere — this crate still leaves
the terminal's own background alone, the same restraint §5.5 and the pre-existing named-color
doc comment argued for backgrounds specifically (a full `bg()` fill was judged out of scope for
a "visual + copy pass" that must not risk breaking terminals with transparency or unusual
background configurations; a later pass could reach for `SURFACE_CARD` on the modal `Block`s if
that risk is ever measured and accepted). `RULE`/`RULE_STRONG` are likewise named but unused as
explicit foregrounds today — idle chrome still reaches for `theme::dim()`
(`TEXT_MUTED` + `Modifier::DIM`), not a bare rule color, because the dim modifier's own
terminal-native "quieter than the rest" signal was judged more portable than asserting a exact
dark-graphite hairline against a background this crate does not control. Both are recorded as
named-but-idle tokens rather than deleted, so a later pass that DOES reach for them has the
right hex on hand.

## 14. Permission modes — the keybinding and the status segment (2026-09-19)

[docs/design/permission-modes.md](permission-modes.md) §12.2 Ruling P14, permission-modes-plan.md
Task 10. No protocol, event, or capability change of its own — this crate's whole cost is the
keybinding table below, one `render::status_line` parameter, one `ChatItem` variant, and the
fold that keeps both current off the `PermissionModeChanged` stream (`App::project_event`) and
off `Response::ModeSet` (the one case the event never arrives for — setting a session to the
mode it is already in appends nothing, permission-modes.md §6.2).

### 14.1 Keybinding table

| Key | Where it is checked | Effect |
|---|---|---|
| `Shift+Tab` (delivered as `KeyCode::BackTab` — measured against crossterm rather than assumed, permission-modes-plan.md Task 10) | `screens/session.rs`'s `match key.code`, below the four overlay guards (approval, `/sessions`, `/model`, `/skills`) — inert while any owns the keyboard | Cycles the active session's `PermissionMode`, `Ask` <-> `Plan`, via `session/setMode` (`App::cycle_mode`) |

No `/mode` slash command (§5.3's table is unchanged) and no `Command` variant — a two-arm cycle
takes no argument, and `crates/tui/src/command.rs` stays untouched by this task by the spec's own
ruling (permission-modes.md §12.2: "a real, measured saving, not a stylistic one"). The other
half of the affordance's registration — `web/src/notported/affordances.ts`'s
`TUI_KEY_AFFORDANCES` entry and its `PORTED` row in `web/src/notported/tables.ts` — is `web/`'s
own file, out of this crate's scope, and is not this section's business to describe further.

### 14.2 The status segment

`render::status_line` gained a sixth parameter, `mode: Option<(PermissionMode, bool)>` — `None`
before a session exists or against an older server that never sent one, `Some((mode, pending))`
once both are known (`App::session().mode`, `App::mode_pending()`). Rendered immediately after
the turn state and *before* the heat gauge (§13.3): Ruling P14 placed the segment "immediately
after the turn state" against the pre-gauge status line (tui-crate.md at the plan's own citation
commit); the gauge was inserted later, between the turn state and the model, and this pass keeps
the mode ahead of it rather than letting the newer segment silently claim the older ruling's
position. Dim (`theme::dim()`), not steel and not a new token — re-checked against the restyle
(§13) rather than copied from the plan's pre-restyle text, which said "the accent belongs to the
model" back when "accent" meant the single pre-restyle `ACCENT` cyan; post-restyle the model
segment carries `theme::steel()`, and dim keeps the mode segment visually subordinate to it,
exactly the ordering the ruling argued for. Reads `ask`/`plan` (`render::mode_label`, shared with
the transcript row below so the two surfaces cannot drift), and only when the mode is not `Ask` —
a default session costs zero columns. While `pending` (a mid-turn `session/setMode` awaiting the
next turn, permission-modes.md §7.1), the segment reads `plan · next turn` rather than a bare
`plan`, mirroring the web chip's own `· next turn` vocabulary (permission-modes.md §12.1) instead
of inventing a second one.

### 14.3 The transcript row

`ChatItem::ModeChanged { from, to, pending }` (`chat.rs`) — a session's permission mode is a
thing the human did, shown rather than hidden, the same reasoning that already keeps the
approval prompt and the interrupt visible (permission-modes.md §12.1's web row, ported). Renders
`permission mode · ask → plan`, with the same `· next turn` qualifier while `pending`
(`render::render_chat_item`). The mid-turn pair — the `pending: true` request and the turn-start
`pending: false` event that makes it live (permission-modes.md §5.3's "two-event shape") —
collapses to ONE row, updated in place (`ChatLog::push_event`'s `mode_pending_index`, the same
shape `Compacted`/`Compacting`'s own fold bracket already uses), rather than rendering the pair
as two lines.

### 14.4 What this task did not touch

`crates/tui/src/command.rs` and `crates/tui/tests/web_parity.rs`: no `Command` variant, no new
slash command, no change to the ported/not-ported affordance census — permission-modes-plan.md
Task 10's own "Done" criterion. No new `theme.rs` token: the mode segment and the transcript row
both reach for the existing `theme::dim()`. No change to `events::SCHEMA_VERSION`,
`protocol::PROTOCOL_VERSION`, a capability, or any wire shape — those all landed already, in
permission-modes-plan.md Task 4.

## 15. Per-session running state, off `TurnStarted`/`TurnEnded` (2026-09-20)

concurrent-turns-plan.md Task 12, concurrent-turns.md §9.2's ruling ("the TUI gains per-session
running state in its session overlay and nothing else"). Task 6 already forced the two arms its
own prediction named — `ErrorData::TurnInFlight` (`render.rs`'s `render_error`) and
`Response::TurnSubmitted`'s dropped `reason` (the destructuring site in `App::on_response`) —
before this task started; both already existed on this tree. This task's own work is not a
forced arm at all: it is the deliberate repair Task 4's review fix pass (review-t4.md H4) left
`#[ignore]`d and named in advance, `app.rs:1476`'s line at the time — `Response::on_response`'s
`TurnSubmitted` arm setting `TurnState::Idle` unconditionally, correct under the old
completion-time contract and wrong now that every serve-driven daemon threads turns
(`Server::enable_turn_threads`, concurrent-turns-plan.md Task 4): the response answers at the
turn's ACCEPTANCE, before it has run at all.

### 15.1 `TurnState`, re-anchored

`App::on_response`'s `Response::TurnSubmitted` arm no longer touches `self.turn`. It still warns
on an ordinal skew (the display guess vs. the server's authoritative ordinal) and still mirrors
`summary.last_turn` (that field's own doc — "highest turn OPENED" — makes acceptance the right
moment, unchanged). `App::project_event` is the new anchor: on this session's own
`JournalEvent::TurnStarted`, `self.turn` becomes `Running { turn, since_ticks: 0 }` (correcting
the display guess and mirroring `last_turn` again, idempotently for a local submit); on this
session's own `TurnEnded`, it becomes `Idle` (with the same skew check, now against the closing
ordinal). Both arms are guarded on `event.session` matching the ACTIVE session — the only one
this client's single subscription can honestly speak for.

One case `Response::TurnSubmitted` structurally cannot cover, and `TurnStarted` now does: a
**server-driven continuation** — the injected follow-up a settled background child appends
(concurrent-turns.md §6.2) — opens a turn with no local `turn/submit` at all. Before this task
such a turn would render as `Idle` in the composer and status line for its entire run; now
`TurnStarted` opens the running state for it exactly as it does for a local submit, because both
arrive by the same mechanism (this session's own event stream) and neither depends on which one
issued the `turn/submit`.

Replay is not a special case: `stream/subscribe`'s historical replay delivers past `Notification::
Event`s through the identical `App::project_event` path, so resuming a session with a genuinely
unfinished turn (the crash-recovery case) or a session whose last turn is long closed both leave
`self.turn` in the objectively correct state by construction, with no separate "derive initial
turn state" code required.

### 15.2 `ErrorData::TurnInFlight` does not tear down what it did not break

`App::on_reply`'s `turn/submit` error arm used to force `self.turn = Idle` on ANY refusal — correct
for a rejection that means nothing is running (no provider, a malformed request), wrong for
`TurnInFlight`: that refusal fires precisely BECAUSE a turn genuinely is running for the session
(a race between this client's optimistic guess and a server-driven continuation, or another
client's own submit). Forcing `Idle` there would have hidden a real running turn from the
composer, the ledger (§15.3) and `App::submit_line`'s Steering-vs-queue branch — the web client's
R7 instinct (web-client.md §4.4: "a healthy transport is never torn down for a domain failure"),
carried to the one TUI-side case that instinct reaches. `self.turn` is left exactly as it was;
the next `TurnStarted`/`TurnEnded` for the session corrects it, same as a successful accept would
have. The refusal still renders — through the ordinary typed-error path (`App::push_error`), the
same one every other `RpcError` already takes — so the failure is never silent, only non-destructive.
In practice this closes a latent bug of its own: before §15.1's fix, a stale `Idle` right after
acceptance let `submit_line` send a genuine SECOND `turn/submit` instead of routing a mid-turn
Enter through `turn/steer` (the Steering-vs-queue branch's own condition, `matches!(self.turn,
TurnState::Running { .. })`) — the exact, self-inflicted way this client could have manufactured
its own `TurnInFlight` refusal. §15.1 makes that path correct by construction; §15.2 is what
happens on the residual races (multi-client, or a continuation this client has not yet observed)
that remain.

### 15.3 The ledger's running marker

`screens/overlay.rs`'s `/sessions` modal ("the ledger", §13.4's copy pass) gains one column: a
`theme::GLYPH_RUNNING` glyph in `theme::heat()` — the SAME glyph/token pair a running tool card
already carries (§13.2's table) — on the row for a session that is BOTH the active one
(`App::session()`) AND currently `TurnState::Running` (`App::turn()`, §15.1). Every other row
renders no marker at all, deliberately: this client holds one connection and one subscription,
so it never learns whether a session it is not watching has a live turn — the exact honesty rule
`web/src/ui/Sidebar.tsx`'s Global Constraint 10 states for the same reason ("a row for any
session OTHER than the one on screen renders no live status text at all"), ported rather than
reinvented. web-client.md §13 Q4 records this as a genuinely OPEN question — a `SessionSummary`
status field or N subscriptions would answer it — and this task adds neither; a roster showing
every session's own running state stays out of scope on both clients until that question is
answered, not only on this one (concurrent-turns.md §9.3's own citation of the same gap).

### 15.4 `ChildDetached` needed zero lines, on purpose

The plan's own working note for this task raised whether `ChildDetached` should render a
transcript row or move a `task` card to a "background" state. Neither needed writing.
`Notification::Event`'s handling (`App::on_notification`) already pushes EVERY event —
`ChildDetached` included — onto the raw `Transcript` unconditionally
(`self.transcript.push(Block::event(event))`, unchanged by this task): the raw/`/wire` view
already renders it, by the same generic mechanism that renders every other `JournalEvent`
`chat.rs` hides. A background-state `task` card is deliberately NOT added: concurrent-turns.md
§9.2's own ruling is "the TUI gains per-session running state in its session overlay and
nothing else," and §9.3 names the roster and the background-child card as `web`-only additions
the ported/not-ported tables do not model in either direction. Task 11 (`web/`) owns that
surface; this crate's `chat.rs` is untouched by this task.

### 15.5 Tests

Three `crates/tui/tests/end_to_end.rs` layer-2 tests, `#[ignore]`d by Task 4's review fix pass
for exactly this gap, are un-ignored: `approval_request_renders_and_allow_once_runs_the_tool_
end_to_end`, `denying_the_approval_resolves_the_call_as_a_synthetic_denial`, and
`turn_events_render_live_mid_turn_before_the_turn_submitted_response` (whose own name is now a
second-order inversion, recorded in its own header comment rather than silently renamed: the
response it names now arrives FIRST, not last, and what the name still correctly claims — live,
incremental streaming, not a post-turn burst — is what the body actually proves). Two new
`#[cfg(test)]` unit tests: `App`'s own `turn_in_flight_reply_renders_a_notice_and_leaves_the_
running_state_intact` (§15.2) and `screens::overlay`'s `TestBackend` render test `the_active_
running_session_carries_the_heat_marker_and_no_other_row_does` (§15.3), which also pins the
marker's color against `theme::HEAT` the same way the existing selection-marker test pins
`theme::STEEL` — so `theme::tests::color_literals_live_only_in_theme_rs` (§13.1) stays green by
the same discipline every other restyled surface already follows.

### 15.6 What this task did not touch

No wire change: `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION`, `Capability`, `Request`,
`Response` and `Notification` are all untouched by this task (Task 6 owns every wire shape this
task reads). `crates/tui/src/chat.rs`, `theme.rs` and `command.rs` are untouched (§15.4 explains
`chat.rs`; no new token or slash command was needed). `crates/tui/tests/web_parity.rs` and
`web/src/notported/tables.ts` are unchanged, asserted rather than assumed: this task adds no TUI
affordance, so neither partition moves.
