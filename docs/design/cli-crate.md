# `cli` — Design Spec

The REPL client: the first real consumer of the client protocol, and the thing that proves it.

Binding parent decisions: [docs/design.md](../design.md) 2.2 (core-as-service; the UI is the
first client, may share a binary), 3.7 (dumb line-based REPL first, ratatui later, no
hand-rolled rendering), 1.7 (additions must earn their place), 4.4 (linear session UX). Builds
on [docs/design/server-crate.md](server-crate.md) and
[docs/design/events-crate.md](events-crate.md); every invariant there is a precondition here.
Contestable points: [§10 Open questions](#10-open-questions).

Status: spec, pre-implementation. Plan:
[docs/plans/cli-crate-plan.md](../plans/cli-crate-plan.md).

---

## 1. What this binary is for

design.md 3.7 calls the REPL "dumb", and that is a specification, not an apology. Its job is to
**exercise the protocol end to end so the protocol is real before `core` exists** — not to be
pleasant. Everything that would make it pleasant (line editing, colour, live streaming) is
deferred to the ratatui phase, and this document says no to each one on the record.

Two consequences shape every decision below:

1. **It must go through the wire.** A client that calls `Server::handle` directly would leave
   `serve`, `read_message`, `write_message`, and the whole `-32700/-32600/-32601/-32602`
   classification untested by the only consumer that exists. So the REPL speaks NDJSON over
   real pipes (§2).
2. **It must make the protocol visible.** Where a friendlier client would hide structure, this
   one prints it: the events it fabricates, the frames it sends (`wire on`), the typed error
   data it receives. Hiding the protocol would defeat the reason the REPL exists.

**Zero dependencies.** `cli` gets `hephaestus-server` and `hephaestus-protocol` and nothing
else — no `rustyline`, no `clap`, no colour crate. Each refusal is justified in §5 and §6
rather than left implicit.

---

## 2. Topology — one process, two threads, real pipes

> **Ruling: the `repl` subcommand runs the server on a spawned thread, connected by real
> `std::io::pipe()` pairs.** Plus a `serve` subcommand for genuine out-of-process use.

```
        ┌──────────────── one process ─────────────────┐
        │                                              │
  main thread                                   server thread
  ┌───────────┐   pipe A (client→server, NDJSON)  ┌──────────────┐
  │  REPL     │ ────────────────────────────────▶ │ serve(r, w)  │
  │           │ ◀──────────────────────────────── │  Server      │
  └───────────┘   pipe B (server→client, NDJSON)  │  SessionStore│
                                                  └──────────────┘
```

`std::io::pipe()` is stable (verified on the workspace toolchain), so this costs **no
dependency**: two `PipeReader`/`PipeWriter` pairs, one `std::thread::spawn`, and the server's
existing `serve<R: BufRead, W: Write>` runs unmodified.

Why this and not the alternatives:

| Option | Verdict |
|---|---|
| Direct `Server::handle` calls | **Rejected.** Bypasses serialization, framing, and the entire bad-line classification — the code most likely to be wrong would have no consumer. |
| In-memory `Vec<u8>` duplex | **Rejected.** Exercises the codec but not blocking reads, partial lines, or EOF. Half a test. |
| Spawn a child `hephaestus serve` | **Rejected for the default path.** True end-to-end, but the REPL then owns process lifetime, stderr plumbing, and orphan cleanup — real complexity bought for coverage that pipes already give. Kept available as `serve` (below). |
| **Server thread over `std::io::pipe()`** | **Chosen.** Real OS pipes, real NDJSON, real blocking I/O, real EOF semantics; one binary, no dependency. |

The one thing this does not test is process isolation, and that is what the second subcommand
is for:

- **`hephaestus repl [--db PATH]`** — spawns the server thread, talks over pipes. The default.
- **`hephaestus serve [--db PATH]`** — runs `serve_stdio` and nothing else, so any process can
  drive it over stdin/stdout.

*Amended 2026-08-22 — the default verb.* When this spec was written the REPL was the only
client, so requiring a verb cost nothing. It costs something now: `hephaestus` with no
argument printed help, which made the actual product (`hephaestus tui`) something the user had
to name every time. **A bare invocation — and one carrying only flags — now runs the TUI**;
`repl` and `serve` are unchanged, `tui` survives as an explicit alias, and an unrecognised
first argument is still an error rather than a silent fall-through to the UI. Provenance: no
studied harness asks for the verb — `claude` launches into chat (reports/claude-code.md §7) and
bare `codex` runs its TUI while `codex exec` is the headless one (reports/codex.md §7). The
decision lives in `parse_invocation`, split out of `main` so the rules are unit-testable. This is what makes design.md 2.2's headless research runs real
  today, and it is how you get a genuinely out-of-process client (`hephaestus serve | …`)
  without the REPL managing a child.

The REPL's transport code is identical in both worlds because it is generic over
`BufRead + Write` — which is also what makes it testable (§7).

*Amended 2026-09-25 — starting in a permission mode* (auto-mode.md §8.5; auto-mode-plan.md
Task 13). Every verb that builds or starts a daemon (`serve`, `serve --listen`, `gui`, bare/`tui`,
`repl`) takes **`--permission-mode <ask|plan|auto>`** (also `--permission-mode=VALUE`; a missing
value is a usage error). `hephaestus.toml` gains **`[permission] default_mode`**. The flag beats
the config, which beats the built-in `Ask`.
- The CLI hands the value to `Server::set_default_mode`. The server seeds only client-created
  sessions (their first mode event); child sessions are never seeded. If that seed append fails,
  the session stays in Ask and a notice is printed.
- A spawned daemon gets the flag forwarded in its argv, like `--config`.
- When `default_mode = "auto"` came from the config file, a startup notice names the file.
- **Auto on a host whose sandbox does not enforce is refused**: the CLI prints the reason and
  exits non-zero before building or spawning a daemon. No silent downgrade.
- **Known gaps.** Attaching to an already-running daemon ignores the flag, the same gap as
  `--config` (gateway-crate.md §16 Q12). Attaching *without* a flag to a daemon already in Auto
  prints no notice; that needs a protocol change and is deferred. Unknown `[permission]` keys are
  ignored, like every other config key.

*Amended 2026-10-02 — where `--db` points by default (state-dir.md).* Omitting `--db` no longer
means `./hephaestus.db` in the project folder. The default is
**`$HEPH_STATE_DIR/projects/<key>/hephaestus.db`** (`$HEPH_STATE_DIR` defaults to `~/.hephaestus`;
`<key>` is the canonical cwd with `/` → `-` plus a 16-hex FNV-1a hash, state-dir.md §2). An explicit
`--db` is unchanged: relative to the current directory, it never creates a folder and never prints
the notice.
- **One resolver.** `state::resolve_db` (`crates/cli/src/state.rs`) builds the default, in one
  place; `main.rs` keeps only the bare `--db` scan (`db_flag`, `None` when the flag is absent). The
  attach clients (`gui`, bare `hephaestus`) compute the default exactly as the daemon does and hand
  it down as `--db <abs>`, so a daemon started by hand with no `--db` is the one a default `gui`
  finds.
- **The new open order.** Every process that builds a `Server` (`repl`, `tui --no-daemon`, `serve`,
  `serve --listen`) runs canonical cwd → state directory → `state::ensure_project_dir`
  (`projects/` and `projects/<key>/`, both `0700`; a loose `projects/` is refused, not repaired) →
  `state::resolve_db` → the notice → `open_store` → the rest, whatever `--db` says: the eviction
  side-cars live in that folder too (state-dir.md §7). These paths used to open the store first, so
  an unset `$HOME` created `./hephaestus.db` and then failed. `gui`, bare `hephaestus` and `--help`
  create nothing, and neither does a refused invocation (a bad `--listen`, `--permission-mode` or
  `--idle-shutdown`).
- **The notice.** When the database was defaulted and `./hephaestus.db` exists in the folder, one
  line on **stderr** (never stdout) names the new path and the `--db ./hephaestus.db` that keeps the
  old file in use. The old file is never opened, moved or deleted (state-dir.md §6).
- `serve --listen` also refuses to start beside a still-live daemon from an older build serving the
  same database (state-dir.md §3.4).

### 2.1 Correlation, and why there is no reader thread

Responses and notifications interleave on pipe B. The rule is deliberately the simplest one
that is correct:

> **Send one request, then read messages until a `Response` with the matching `id` arrives.
> Every `Notification` seen along the way is printed immediately.**

One client, one connection, synchronous requests — so there is never more than one outstanding
id, and correlation needs no map. No reader thread on the client side, no channels, no async.

The honest cost: **a subscription's events appear at command boundaries, not the instant they
occur.** Nothing is lost or reordered — they arrive during the next request's correlation, in
seq order — but a `watch`ing user staring at an idle prompt sees nothing until they type. For a
line-driven REPL this is the right trade; a `wait` command (§4) gives an explicit way to block
for events when you want them, and the TUI phase owns doing it properly.

---

## 3. The minimal legal append

The most interesting design question here, because the REPL is the first thing that must
satisfy all sixteen append checks **and** `validate()` without a loop to do it.

### 3.1 What a session needs before a human can speak

`session/create` appends `SessionStarted` (`Seq(0)`) server-side. After that the log is legal
but empty of surface events, and the next surface event must be a `Preamble` — anything else is
`AppendError::PreambleMissing`.

`Preamble` carries the frozen system prompt and the tool catalog. **`core` and `tools` own
both, and neither exists.** So the REPL appends a placeholder and says so out loud:

```rust
Preamble {
    system_prompt: SystemPrompt("(placeholder: no system prompt before `core` — cli-crate.md §3)".into()),
    tools: vec![],   // honest: there is no tool catalog yet
}
```

An empty `tools` list is not a stub standing in for something — it is *accurate*. The session
genuinely has no tools. When `core` lands it owns the preamble and the REPL stops fabricating
one (§8).

This append is issued by `new` as a **separate, printed protocol call**, not folded invisibly
into session creation. The REPL is a teaching instrument; hiding the structural step would
defeat it.

### 3.2 `say <text>` — the five-event batch

Pre-core, a "turn" is a user utterance that nothing answers. The minimal sequence that is legal
at append time **and** clean under `validate()`:

```
TurnStarted { turn: N, trigger: UserInput }        ← else `validate` reports UnopenedStep
StepStarted { step: (N, 0) }                       ← ditto: a StepId needs an opened step
UserMessage { step: (N,0), slot: 0, origin: Human, content: [Text(text)] }
StepEnded   { step: (N, 0) }
TurnEnded   { turn: N, reason: Completed }         ← else the NEXT say trips UnclosedTurn
```

Five events, one `log/append`, one SQLite transaction. Each earns its place:

- Drop `TurnStarted`/`StepStarted` and `validate()` reports `UnopenedStep` — every event
  carrying a `StepId` needs its step opened first. (This is the ordering the events spec §9.1
  table makes normative, and getting it backwards is the mistake that table exists to prevent.)
- Drop `TurnEnded` and the *first* `say` still validates — an in-flight turn is not a violation
  — but the *second* one leaves turn `N` permanently unclosed. The bug would appear one command
  after the mistake, which is exactly the kind of delayed failure worth designing out.
- `TurnEndReason::Completed` is the least-wrong choice: the user spoke, nothing was owed, the
  turn is over. It is not a claim that a model ran.

### 3.3 `say` is a stand-in, and it knows it

When `Capability::TurnExecution` is served, fabricating turn structure client-side becomes
wrong — the loop owns turn and step lifecycle. So `say` **branches on the handshake**:

```
capabilities.serves(TurnExecution)  →  turn/submit { session, content }
otherwise                           →  the five-event batch, with a printed notice:
                                       "(pre-core: fabricating turn structure — cli-crate.md §3.2)"
```

This is the first place the `served` / `not_yet_served` advertisement pays for itself, and it is
why that split was designed as a handshake fact rather than something discovered by error. A
client that learned capabilities from a `-32000` would have to *attempt* the wrong thing first.

### 3.4 Knowing which turn is next

To fabricate turn `N`, the REPL must know the last turn in the log — and it reads it straight
off `SessionSummary::last_turn`, which `session/create` and `session/resume` both return:

```
next_turn = summary.last_turn.map(|t| t.0 + 1).unwrap_or(0)
```

An earlier draft of this spec had the REPL page every `turn_started` event and take the maximum
— O(turns) round trips, and code every appending client would have had to reimplement. Writing
the first client is what exposed that the protocol could not answer "where is this session
now?"; the field was added in response (server spec §5.5, §2.1). `core` would have hit the same
wall.

Nothing else is needed: no scan, no local bookkeeping across restarts, and the ordinal survives
a crash because it is derived from the log's own denormalised columns rather than from REPL
memory.

---

## 4. Command grammar

Deliberately positional and shell-like: split on whitespace, first token is the verb, the rest
is the argument. No flags, no quoting rules beyond "the tail of the line is one argument" for
`say`. No `clap` — a `match` on `&str` is the whole parser, and a dependency that generates
help text for eleven commands would be larger than the crate.

| Command | Protocol call(s) | Notes |
|---|---|---|
| `new [cwd] [model]` | `session/create`, then `log/append` [Preamble] | cwd defaults to `.`, model to `none` |
| `sessions` \| `ls` | `session/list` | |
| `resume <id>` | `session/resume`, then the turn scan (§3.4) | prints repairs |
| `close` | `session/close` | |
| `say <text>` | `turn/submit`, or the five-event batch (§3.2) | |
| `context` \| `ctx` | `log/context` | renders `ContextView` (§5.2) |
| `log [from] [limit] [kind…]` | `log/events` | `kind` filters are the metrics path too |
| `seq <n> [n…]` | `log/eventsBySeq` | provenance resolution |
| `watch` / `unwatch` | `stream/subscribe` / `stream/unsubscribe` | |
| `wait [n]` | — | block reading until `n` notifications (default 1) or EOF |
| `export <path>` | `log/events` (paged from `Seq(0)`) | the command and grammar are unchanged; `log/export` itself left the wire — a client-side page-and-write loop replaced it (gateway-crate.md §9.1, §9.3, amended 2026-08-23) |
| `raw <json>` | writes the line verbatim | the escape hatch (§4.1) |
| `wire on\|off` | — | echo every frame both directions |
| `help`, `quit` | — | |

### 4.1 `raw` — the protocol-proving escape hatch

`raw {"jsonrpc":"2.0","id":9,"method":"turn/submit","params":{…}}` writes the line as typed and
prints whatever comes back. It exists so the REPL never becomes a bottleneck on what the
protocol can express: unserved methods, malformed envelopes, batch arrays, a bad `jsonrpc`
version — every branch of §6.3's classification table is reachable by hand.

That makes the REPL a usable conformance tool rather than merely a demo, which is the strongest
form of "proves the protocol".

`raw` correlates the same way a normal command does: if the typed line carries an `id`, the
client reads until the response bearing it, printing any notifications that arrive first — so
`raw log/append` on a subscribed session shows its events like any other append. If no `id` is
recoverable, the server answers with exactly one unattributed error and the client reads
exactly one frame. Both branches leave the stream synchronized, which matters because a
half-read answer would strand frames in the buffer and mis-correlate every command after it.

---

## 5. Rendering

### 5.1 Plain text, prefixes instead of colour

**No colour library, and no raw ANSI either.** `std::io::IsTerminal` would make tty detection
free, but escape codes still corrupt piped output for anyone who forgets, and design.md 3.7
puts presentation in the TUI phase. Structure is carried by **line prefixes**, which are
greppable, pipe-safe, diff-friendly, and cost nothing:

```
>>   what the REPL sent          (only with `wire on`)
<<   what the server sent        (only with `wire on`)
··   a server notification (stream/event)
!!   an error
     everything else: plain
```

### 5.2 `ContextView`

```
system  (placeholder: no system prompt before `core` — cli-crate.md §3)
tools   (none)

(0,0)/prelude/0    user        seq 4
  fix the failing test
(0,1)/prelude/0    user        seq 9
  and check the fixtures

replace_generation 0    nodes 2
```

Key, role, and `source` seq on the header line; content indented. `source` is printed because
it is the input to `seq <n>` — the two commands compose into a provenance walk, which is the
whole reason `ContextNode::source` exists.

**That composition is a contract, not a suggestion:** `seq <n>` must render *more* than the
context line the user came from (§8 shows the shape — step, slot, origin, and the content). A
`seq` that returned only the seq and the kind would show strictly less than its own input,
making the `source` column noise and `log/eventsBySeq` a protocol method no client meaningfully
exercises. §8's transcript is normative for this, on the same footing as the events spec's §9.1
tables.

### 5.3 Errors — where the typed taxonomy earns its keep

`ErrorData` is not rendered as a blob. The REPL matches on it and, where the category implies a
recovery, prints the next command:

```
!! -32001 session/not_loaded
   session 01JD8… exists on disk but is not resident
   → resume 01JD8…

!! -32003 append_rejected
   preamble_already_present
   the session already has a preamble; it is frozen at session start

!! -32000 not_yet_served
   capability: turn_execution
   this build has no agent loop yet

!! -32008 unknown_seq
   missing: 91, 92
```

The `→` line is the payoff of ruling `NotLoaded` distinct from `Unknown`: the client knows
which recovery to suggest, and — critically — knows *not* to suggest `resume` for a genuinely
unknown session, since `resume` runs crash recovery and would mutate a log the user only meant
to read.

### 5.4 No line editing

**No `rustyline`.** `stdin().lock().lines()` is the input layer. Justification, since the
convenience is real: the REPL is explicitly a throwaway that ratatui replaces, so investing in
its input layer invests in the wrong thing; and the capability is available for free to anyone
who wants it via `rlwrap hephaestus repl`, which costs this project nothing and gets history,
search, and emacs bindings from a tool built for exactly this. That workaround is documented in
`help` output rather than buried here.

---

## 6. Structure

```
crates/cli/src/
  main.rs          argv → default (tui) | `repl` | `serve` | `--help`; owns the pipes and the server thread
  connection.rs    Connection<R, W>: id minting, send, correlate, notification pass-through
  command.rs       Command enum + parse(&str) -> Result<Command, ParseError>
  render.rs        ContextView / Event / RpcError → String
  session.rs       REPL state: current session, capabilities, next turn; builds the drafts
  repl.rs          the loop: read line → parse → act → render, generic over R/W
  state.rs         default database path, legacy-db notice, project state folder (state-dir.md §5)
```

`repl::run<R: BufRead, W: Write>(conn, input, output)` holds no IO of its own, which is what
makes the whole REPL testable from a scripted string (§7).

---

## 7. Testing a REPL

Two layers, both in-process and deterministic:

1. **Scripted, no server.** `repl::run` against a `Cursor<&str>` input, a `Vec<u8>` output, and
   a `Connection` over an in-memory duplex whose "server" is a canned script of `ServerMessage`
   values. Tests parsing, rendering, and error handling without a database.
2. **End to end, real server, real pipes.** Spawn the server thread over `std::io::pipe()` with
   a temp-file database, drive it from a scripted input, assert on the output. This is the test
   that proves the topology, and it exercises `serve`, `read_message`, `write_message`, and the
   classification table exactly as production does.

Layer 2 is what layer 1 cannot replace and vice versa: layer 1 can construct server responses
that a real server would rarely produce (every `ErrorData` variant), layer 2 proves the wire is
real.

---

## 8. Worked example — a full session

`hephaestus repl --db /tmp/h.db`, with everything the REPL prints. `>>`/`<<` lines appear only
after `wire on`; they are shown here because they are the point.

```
hephaestus 0.1.0-dev — pre-1.0, no compatibility promises
connected: protocol 0, schema 0, server 0.1.0
served:       sessions append event_stream projection export
not yet:      turn_execution steering approvals compaction
(no agent loop in this build — `say` fabricates turn structure; cli-crate.md §3.2)

> wire on
wire tracing on

> new /w/hephaestus claude-opus-5
>> {"jsonrpc":"2.0","id":1,"method":"session/create","params":{"cwd":"/w/hephaestus","model":"claude-opus-5","parent":null,"forked_from":null}}
<< {"jsonrpc":"2.0","id":1,"result":{"type":"session_created","session":"01JD8…","next_seq":1}}
session 01JD8… created
>> {"jsonrpc":"2.0","id":2,"method":"log/append","params":{"session":"01JD8…","events":[{"at":…,"body":{"surface":{"type":"preamble","system_prompt":"(placeholder: …)","tools":[]}}}]}}
<< {"jsonrpc":"2.0","id":2,"result":{"type":"appended","seqs":[1],"next_seq":2}}
appended preamble (placeholder, 0 tools) — seq 1

> watch
>> {"jsonrpc":"2.0","id":3,"method":"stream/subscribe","params":{"session":"01JD8…","from_seq":0}}
<< {"jsonrpc":"2.0","method":"stream/event","params":{"session":"01JD8…","event":{"seq":0,…}}}
·· seq 0  journal/session_started
<< {"jsonrpc":"2.0","method":"stream/event","params":{"session":"01JD8…","event":{"seq":1,…}}}
·· seq 1  surface/preamble  tools 0
··   system_prompt: "(placeholder: no system prompt before `core` — cli-crate.md §3)"
<< {"jsonrpc":"2.0","id":3,"result":{"type":"subscribed","from_seq":0}}
watching 01JD8… from seq 0

> say fix the failing test
(pre-core: fabricating turn structure — cli-crate.md §3.2)
·· seq 2  journal/turn_started
·· seq 3  journal/step_started
·· seq 4  surface/user_message  step (0,0) slot 0  origin human
··   content: [text "fix the failing test"]
·· seq 5  journal/step_ended
·· seq 6  journal/turn_ended
appended 5 events — seq 2..6
```

Note the notifications arriving *before* the `appended` response: that ordering is the server's
streaming contract (server spec §6.2), and seeing it here is the contract being observed by a
real client rather than asserted in a test.

```
> context
system  (placeholder: no system prompt before `core` — cli-crate.md §3)
tools   (none)

(0,0)/prelude/0    user        seq 4
  fix the failing test

replace_generation 0    nodes 1

> seq 4
seq 4  surface/user_message  step (0,0) slot 0  origin human
  content: [text "fix the failing test"]

> say and check the fixtures
(pre-core: fabricating turn structure — cli-crate.md §3.2)
appended 5 events — seq 7..11
```

Turn 1, not turn 0 — the REPL tracked the ordinal from its own first `say`. After a `resume` it
would have recovered it by the scan in §3.4.

```
> raw {"jsonrpc":"2.0","id":99,"method":"turn/submit","params":{"session":"01JD8…","content":[]}}
<< {"jsonrpc":"2.0","id":99,"error":{"code":-32000,"message":"…","data":{"kind":"not_yet_served","capability":"turn_execution"}}}
!! -32000 not_yet_served
   capability: turn_execution
   this build has no agent loop yet

> raw {"jsonrpc":"1.0","id":100,"method":"session/list","params":{"limit":10,"cwd":null}}
!! -32600 bad_frame
   envelope is not JSON-RPC 2.0

> export /tmp/session.jsonl
exported 12 events → /tmp/session.jsonl

> quit
```

The last two `raw` lines are the REPL doing its actual job: reaching a `not_yet_served` seam and
a `-32600` envelope rejection by hand, without either being wired into a command. A session that
crashes mid-turn instead shows its repair on the way back:

```
> resume 01JD8…
session 01JD8… resumed — next_seq 42, last turn 3 (next: 4)
repaired:
  undispatched_call  toolu_2   skip seq 40, result seq 41
  turn_interrupted   turn 3    seq 42
```

That is the case-(b) crash window (server spec §4.1) surfacing to a human: the call never
started, the REPL says so, and the log is valid again.

## 9. What changes when `core` lands

- `say` switches to `turn/submit` on the capability check that is already written (§3.3) — no
  new code path, which is the point of writing the check now.
- The REPL stops fabricating `Preamble`; `core` owns the system prompt and tool catalog.
- Approvals light up: the REPL already prints `approval/request` notifications, and gains an
  `approve` / `deny` command answering `approval/respond`. The notification-printing path is
  shared with `stream/event`, so this is additive.
- Nothing about the transport, correlation, or rendering changes.

Two things must be **actively retired**, not merely left alone — recorded here so they land in
`core`'s brief rather than being rediscovered:

- **`new` stops fabricating a `Preamble`.** Once `core` owns the system prompt and tool
  catalog, the placeholder becomes a wrong answer rather than an honest one, and a session
  created by the REPL would carry a preamble the loop did not author. The retirement is a
  deletion plus a test that `new` issues exactly one protocol call.
- **`handshake`'s panics need a graceful path.** It currently panics on an unexpected
  handshake reply, which is defensible only while client and server ship in one binary at one
  version. The moment versions can skew — a `serve` process outliving a client upgrade — that
  becomes a crash where a `-32002` message belongs.

---

## 10. Open questions

**Q1 — "Where is this session now?" → RULED: `last_turn` / `last_step` on `SessionSummary`.**
The sharpest thing writing a client surfaced: to append, a client must know the next turn
ordinal, and there was no way to ask. Added now rather than deferred, because it is free at
`PROTOCOL_VERSION 0` and because `core` would have hit the identical wall. Mechanism:
denormalised columns maintained beside `next_seq` with a load-time tripwire — SQL derivation is
impossible (the indexed `turn`/`step` columns are `NULL` for journal events like `TurnStarted`)
and in-memory derivation cannot serve `session/list`, which summarises *unloaded* sessions.
`SessionCreated` and `SessionResumed` now carry the whole summary so learning it costs no extra
round trip. Server spec §2.1, §5.5.

**Q2 — Should `say` exist at all pre-core? → RULED: keep it as designed.**
It fabricates turn structure the loop will own, but the fabrication is *printed, not hidden*,
and §3.3's capability branch retires it the day `core` serves `TurnExecution`. The alternative
— ship only `raw` and make the human type event batches — is maximally honest and nearly
unusable, and a REPL nobody uses proves nothing about the protocol.
`TurnEndReason::Completed` stands: the user spoke, nothing was owed, the turn is over.

**Q3 — Notifications only surface at command boundaries.**
§2.1's synchronous correlation means a `watch`ing user sees nothing while idle. `wait` is the
mitigation. A client reader thread would fix it properly at the cost of concurrent printing
into a line the user is typing — worse, in a REPL with no line editor. Genuinely resolved only
by the TUI phase.

**Q4 — `serve` has no shutdown protocol.**
`hephaestus serve` runs until stdin EOF. There is no `shutdown` method, and design.md's protocol
does not define one. Fine for a pipe-driven child; a gap the moment a socket transport appears.

**Q5 — Placeholder preamble text is model-visible-shaped data in the log.**
`(placeholder: no system prompt before core)` is stored as a real `SystemPrompt` in a real
`Preamble`. If such a session is later replayed against a live harness, that string is what the
model sees. Harmless today (nothing replays), but the alternative — allowing a session with no
preamble — would break the closed-surface invariant, so this is the lesser evil rather than a
good outcome.
