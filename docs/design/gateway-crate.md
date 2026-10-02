# `gateway` — Design Spec

The network edge. A blocking WebSocket listener, an authentication fence, a per-project daemon
registry, and an embedded static web bundle — sitting *beside* `server`, never inside it.

Binding parent decisions: [docs/design/gui.md](gui.md), the decision record this spec
implements — §2.4 (the bundle is embedded and served from the same listener), §3.1 (local
daemon now, remote later, as a listener change), §3.2 (one daemon per project directory), §3.3
(blocking WebSocket, thread per connection, no async runtime), §3.4 (a new crate), §3.5
(discover-or-start-then-attach), §3.6 (one turn at a time), §5.6 (backpressure is a recorded
gap), §6.1 (per-boot secret + Host/Origin fence), §6.2 (`log/export` must be fixed first), §8
(this crate is stage 1). Also [docs/design.md](../design.md) 1.3 (author only, no compatibility
promises), 2.2 (core-as-service behind a versioned protocol), 4.2 (crate boundaries are the
enforcement mechanism), 4.5 (pre-1.0). Builds on
[docs/design/server-crate.md](server-crate.md) — every invariant there is a precondition here,
especially §2.3 (single writer by type) and §6.4.3 (`Server` never crosses a thread boundary).

**This crate does not re-decide anything gui.md decided.** Where a gui.md decision looks wrong
from inside the implementation, it is recorded in [§15 Objections](#15-objections) and
implemented anyway.

**Sibling specs, written against the same gui.md.**
[protocol-amendments-gui.md](protocol-amendments-gui.md) is stage 2 and onward — the connection
dimension on `Subscriptions`, approval broadcast, `ContentBlock::Image`, `session/delete`,
`models/list`; [web-client.md](web-client.md) is item 5. Three seams between them are stated
here so they cannot drift apart quietly:

| Seam | This spec | Where it lands next |
|---|---|---|
| **One connection at a time** (§2.3) and the `1013` refusal | ships the refusal and leaves the seam: a connection id on `Inbound`, a connection axis on `Subscriptions` | protocol-amendments-gui.md's stage-2 change **deletes** the refusal |
| **`log/export` removed** (§9), `PROTOCOL_VERSION` 2 → 3 | this change | every later version bump counts from 3, not 2 |
| **`GET /blob/{hash}`** — the browser-only accelerator beside `blob/get` | **reserved** in §4.2's route table, answered by nothing | arrives with `ContentBlock::Image` (gui.md §8 item 7); protocol-amendments-gui.md Ruling B3a |

Status: **implemented**. This is gui.md §8 item 1 — the listener, the secret, the fence, the
registry, and the `log/export` fix — landed as `crates/gateway` across gateway-crate-plan.md
Tasks 1–14 and 16. Nothing above it changes. Two CLI surfaces below are specified here but not
yet built: §8.2's `hephaestus gui` (plan Task 15) and §8.3's bare-`hephaestus` attach (plan
Task 18, which is gui.md §8 item **6**, not this item).

**Amendment A1 (applied 2026-08-25).** Every citation of a gui.md §8 stage below now uses that
section's **post-amendment item numbers**. gui.md §8 was amended the day it was written
(`models/list` and the workspace root moved from item 7 to item 3), which renumbered everything
after item 2; this spec was written against the pre-amendment numbers and carried **eleven**
such citations across eight sections — A1 itself named five of them; the other six (§1's
preamble, §1.2's `ts-rs` reference, §4.2's second mention inside the row A1 did name, §8.3's
second mention, and §13.2's closing) were found while applying it. Resolved through gui.md §8's own renumbering table: old stage 3 → item **4**, old stage
4 → item **5**, old stage 5 → item **6**, old stage 6 → item **7**. Items 1 and 2 are unchanged
and every "stage 1"/"stage 2" below is therefore correct as written. protocol-amendments-gui.md
§7 restates the pre-amendment list too and needs the same correction from its own plan's
owner.

---

## 1. Shape of the thing

```
 browser  ─┐
           ├─ TCP 127.0.0.1:PORT ─┐
 cli/tui  ─┘                      │
                                  ▼
     ┌──────────── gateway (deps: server, protocol, events) ───────────────┐
     │  accept ─▶ head parse ─▶ fence ─▶ auth ─┬─▶ 101 + WsReader/WsWriter │
     │                                         └─▶ static asset response   │
     │  registry (cwd → endpoint + secret)   embedded web/dist             │
     └──────────────────────────┬──────────────────────────────────────────┘
                                │  R: BufRead + Send,  W: Write + Send
                                ▼
     ┌──────────── server (unchanged) ─────────────────────────────────────┐
     │  transport::serve → reader/dispatch/writer → Server::handle_emit    │
     │                    → SessionStore (the single writer)               │
     └─────────────────────────────────────────────────────────────────────┘
```

The whole crate exists to turn a WebSocket into the `(impl BufRead + Send, impl Write + Send)`
pair `serve` takes, and to decide who is allowed to get one. `server::transport::serve`
is already generic over exactly that pair (`crates/server/src/transport.rs:108`), so **the
dispatcher does not change**: no new method, no new frame, no branch in `Server::handle_emit`
(`crates/server/src/dispatch.rs:418`). gui.md §3.3 asserted this; this spec's job is to make it
true rather than convenient.

### 1.1 Division of labour

| Concern | Crate | Why |
|---|---|---|
| TCP accept, HTTP/1.1 head parse, route table | `gateway` | Network edge; `server` has zero network dependencies today and adding three jobs to the crate that owns the SQLite writer is exactly what gui.md §3.4 refused |
| WebSocket handshake + framing, the `BufRead`/`Write` adapters | `gateway` | |
| Host/Origin fence, per-boot secret, constant-time compare | `gateway` | Auth is a property of *this* transport, not of the protocol (§10) |
| Daemon registry: cwd → endpoint + secret | `gateway` | Written by the daemon, read by `cli`; owned by one crate so there is one definition of the file (gui.md Q2, ruled here) |
| Embedded `web/dist`, SPA fallback, MIME | `gateway` | One origin, one artifact (gui.md §2.4) |
| NDJSON framing over a byte stream, dispatch, subscriptions, SQLite | `server` | **Unchanged.** `serve`, `serve_stdio`, `write_message`, `parse_line` all stay where they are (§10) |
| Turn execution, steering, approvals | `core`, via `server` | Unchanged |
| Which client the daemon is talking to | *nobody, in v1* | One connection at a time (§2.3); the connection dimension is gui.md §8 stage 2 |

### 1.2 Dependencies — the exact boundary rows

Two rows change in `scripts/check_boundaries.py`, and one is added.

```python
ALLOWED: dict[str, set[str]] = {
    ...
    # gateway is the NETWORK EDGE (gui.md §3.4): listener, auth fence, daemon registry,
    # embedded web bundle. It DRIVES `server::transport::serve` — which is why it may name
    # `server` where `tui` may not (tui-crate.md §2.1: the TUI speaks the wire alone). It owns
    # neither the SQLite writer nor dispatch: `SessionStore` stays inside `server` and
    # `Server::handle_emit` is untouched by this crate.
    "gateway": {"server", "protocol", "events"},
    # cli gained gateway for `hephaestus serve --listen ws://…`, `hephaestus gui`, and the
    # registry read that makes discover-or-start-then-attach possible (gui.md §3.5). cli is
    # the only crate that both STARTS a daemon and ATTACHES to one, so it is the only crate
    # that needs both halves of gateway's surface.
    "cli": {"server", "protocol", "events", "tui", "gateway"},
}
```

```python
EXTERNAL: dict[str, set[str]] = {
    ...
    # tungstenite is used for RFC 6455 FRAMING ONLY (`default-features = false`, feature
    # "handshake" for `derive_accept_key`; no TLS features — this listener is loopback-only
    # and gui.md §6.1 forbids binding anything else). We deliberately do NOT use its
    # `accept`/`accept_hdr` server handshake: the same port must also answer a plain `GET`
    # for the web bundle (gui.md §2.4), which means reading and classifying the request head
    # BEFORE deciding whether an upgrade is happening — see §4.1.
    #   * WHY A DEPENDENCY AT ALL. Hand-rolling RFC 6455 means a masked-length parser,
    #     continuation reassembly, control-frame policy and per-frame UTF-8 validation:
    #     ~500 lines of security-sensitive byte handling. `#![forbid(unsafe_code)]` bounds the
    #     blast radius to a panic or a memory blow-up rather than RCE, which is a reason to
    #     accept the risk somewhere cheap — not in the one crate a browser can reach.
    #   * WHY *THIS* CRATE. The no-async-runtime invariant (CLAUDE.md) rules out
    #     tokio-tungstenite, axum (codex's choice — `app-server-transport/src/transport/
    #     websocket.rs:148-163`), and every other server WS stack in the ecosystem.
    #     `tungstenite` is the blocking one, and it is the crate the async wrappers wrap.
    #   * WHAT IT COSTS (corrected, Amendment A6, 2026-08-25). This is the SECOND-largest
    #     external tree in the workspace, after `ratatui`'s ~50. Pinned at
    #     `version = "0.28", default-features = false, features = ["handshake"]`, the tree is
    #     `bytes`, `log`, `rand`, `thiserror`, `utf-8` (unconditional) plus `data-encoding`,
    #     `http`, `httparse`, `sha1` (from `handshake`) — nine direct edges, no TLS crate,
    #     and **no `byteorder`**: this list previously named a crate tungstenite 0.28 does not
    #     depend on. `check_boundaries.py` reads manifests, so it is structurally blind to
    #     transitive edges — the cost is therefore recorded HERE, in the map, rather than
    #     being invisible. Compare `providers`' single `ureq`.
    # serde/serde_json: the registry record and the `/healthz` body. The record is a derived
    # struct (declaration order is serialization order), never a map — the determinism rule.
    "gateway": {"tungstenite", "serde", "serde_json"},
}
```

**`DEV_ALLOWED` gains one row, `"gateway": {"core"}`** (Amendment 4 of web-client-plan.md,
applied 2026-08-30; this paragraph read "No `DEV_ALLOWED` row" under Amendment A5, 2026-08-25).
The row exists for `examples/scripted_daemon.rs` — the deterministic daemon the Playwright suite
drives (web-client.md §10.2). `EchoIngredients` never issues a tool call
(`crates/tui/tests/end_to_end.rs:1125`), so an approval cannot arise against it, and a scripted
provider must name `core`'s `Provider`/`Tool`/`Policy`/`Approver`/`SessionConfig`, which
`server` does not re-export. This is the same edge and the same justification as
`DEV_ALLOWED["tui"]`. Dev-dependencies do not propagate and examples ship in no release
artifact, so the shipped `gateway` still links `server` + `protocol` + `events` alone, and no
`gateway` runtime code may name a `core` type.

**A5's reasoning was right and its scope was one case too narrow, which is why the row landed
early.** A5 argued that this crate's layer-2 suite drives a real `Server` built from
`EchoIngredients`, which `server` already re-exports, so `gateway`'s own tests never need a
`core` type. True — until a test needs a provider that *proposes a tool call*, and
`EchoIngredients`'s never does. Commit `fb00eab` fixed a daemon-crash bug (`Listener::run`
admitting a connection without calling `Server::attach_control_writer`, so `ControlInbox::send`
panicked the dispatch thread the instant a turn asked for approval) that **no gateway test could
otherwise have caught**, because with no `core` edge at all no gateway test could build an
`AgentIngredients` whose provider ever requests one. The row therefore landed ahead of
web-client-plan.md Task 2 rather than with it; `scripts/check_boundaries.py`'s own comment on the
row carries the incident.

No `build-dependencies`. The asset build script (§7.1) is std-only, which matters because
`check_boundaries.py` folds `build-dependencies` into `shipped_deps` — a proc-macro embedding
crate would have to be declared and justified like any other.

`crates/gateway/src/lib.rs` opens with `#![forbid(unsafe_code)]` and
`#![deny(missing_docs)]`, edition 2024, default `cargo fmt` style — the workspace lint block,
restated because a crate that parses attacker-shaped bytes is the one where someone reaches for
`unsafe` to avoid a bounds check. It never needs to: every parse in this crate is over `&[u8]`
or `&str` with std's own bounds, and the one genuinely hostile parser (RFC 6455 framing) is the
dependency (§1.2's first justification).

The `web/` directory sits beside `crates/` (gui.md §2.4) and is not a Cargo crate, so
`check_boundaries.py`'s `crates/*/Cargo.toml` glob never sees it. Deliberate: the boundary map
polices Rust crate edges, and the TypeScript bundle's contract is enforced by the `ts-rs` drift
test (gui.md §4.2, item 4), not by this script.

### 1.3 Module map

Named here because the plan is written against it, and because every seam in §13's layer-1
table is one of these being a pure function.

| Module | Owns | Pure? |
|---|---|---|
| `lib.rs` | `Listener` (`bind`, `run(&mut self, ..)` — Amendment A34 — and `impl Drop`'s RAII registry unpublish, Amendment A33), `GatewayConfig`, `GatewayError`; the accept loop and the admission handoff | no — threads and sockets |
| `http.rs` | `parse_head`, `RequestHead`, percent-decoding, the response writers | **yes** |
| `route.rs` | the §4.2 table, `Route`, `route(method, path, has_upgrade_headers)`, `Route::auth_carrier` (Amendment A16) | **yes** |
| `fence.rs` | `FenceConfig`, `Verdict`, `Fenced`, `fence::decide` | **yes** |
| `auth.rs` | `Secret` (mint, redacted `Debug`, constant-time eq, `to_registry_hex`/`from_registry_hex`), `Carrier`, `Authenticated`, `auth::check`, the subprotocol and Bearer grammars | **yes** except the `/dev/urandom` read |
| `ws.rs` | the `101`, `WsReader`, `WsWriter`, `WsWrite` behind the §2.4 mutex, close codes | reader/writer are pure over an in-memory duplex |
| `assets.rs` | `Asset`, `ASSETS` (generated by `build.rs`), `lookup`, MIME, the §7.3 extension set | **yes** |
| `registry.rs` | `DaemonRecord`, `Registry`, `Discovery`, publish/probe/compare-and-delete, the folder key (`key_for_cwd`, `project_dir`), and `projects/`'s permission boundary beside `daemons/`'s (state-dir.md §2-§4) | pure over an injected root |
| `client.rs` | `connect`, `probe` — the half `cli` uses to attach and to health-check | no — sockets |
| `listen.rs` | `--listen` parsing (§8.1) | **yes** |
| `config.rs` | every constant, each with its `PROVENANCE:` comment, plus the test that enforces it (§11) | **yes** |
| `build.rs` | walks `web/dist`, emits `ASSETS` | std only, no `[build-dependencies]` |

### 1.4 What this crate is not

Stated because each is a thing a "gateway" crate in another codebase would own, and each would
be a defect here:

- **Not the SQLite writer.** `SessionStore` owns the `rusqlite::Connection` by value and takes
  `&mut self` on every mutation (server-crate.md §2.3). Nothing in this crate holds one, and
  **this crate's** §2.2 is the mechanism that keeps it that way.
- **Not a dispatcher.** No `match` on `Request`, no `ServerMessage` construction after the
  socket is up. The gateway's only protocol knowledge is that a frame is one line of UTF-8
  ending in `\n` — the same knowledge `transport.rs` already encodes.
- **Not a second protocol.** The wire is unchanged JSON-RPC 2.0 (§3). A client that speaks
  `hephaestus serve` on stdio speaks this listener with a different socket and nothing else
  different.
- **Not a proxy.** There is no forwarding, no path rewriting, no second upstream. One process,
  one store, one listener.

---

## 2. Threading — one dispatcher, N sockets, no runtime

CLAUDE.md's no-async-runtime invariant is binding and is not re-argued per crate
(tui-crate.md §3 set that precedent). Everything below is `std::thread`, `std::sync::mpsc`,
and blocking syscalls.

### 2.1 The thread census

Exact counts, because "thread per connection" is ambiguous about *which* threads and this is
the section a reader will come back to.

**Permanent, per daemon process (2):**

| # | Thread | Owns | Blocks in |
|---|---|---|---|
| 1 | **accept** | the `TcpListener`, an `Arc<Secret>`, the `&'static` asset table, the busy flag | `TcpListener::accept()` |
| 2 | **dispatch** — the caller of `Listener::run` | the `Server` (and therefore `SessionStore`, `Subscriptions`, `ControlInbox`), the registry handle, the idle clock | `admitted_rx.recv_timeout(IDLE_TICK)`, or inside `server::transport::serve` |

**Transient, per accepted TCP socket (1, short-lived):**

| # | Thread | Lives for | Ends by |
|---|---|---|---|
| 3 | **handshake** | one HTTP request head | writing a static response and closing, **or** writing the `101` and handing a `WsConn` to dispatch. It does *not* stay for the connection's life. |

**Per admitted WebSocket connection (2), spawned inside `server::transport::serve` — not by
this crate:**

| # | Thread | Owns | Provenance |
|---|---|---|---|
| 4 | `serve`'s **reader** | the `WsReader` (`impl BufRead`) | `transport.rs:147-203`, unchanged |
| 5 | `serve`'s **writer** | the `WsWriter` (`impl Write`) | `transport.rs:114-119`, unchanged |

So a daemon serving one browser, with the SPA's chunk requests in flight, holds:
`2 permanent + 2 for the live connection + k transient handshake threads`, `k ≤
MAX_PENDING_HANDSHAKES` (§11).

`hephaestus serve` on stdio (`--listen stdio://`, the default) does not construct a `Listener`
at all: threads 1 and 3 do not exist, and the count is exactly today's — the caller's thread
plus `serve`'s two.

### 2.2 `Server` does not move, and here is what that costs

server-crate.md §6.4.3 states it as a property, not a preference: *"Dispatch is the thread that
called `serve` — `Server` never crosses a thread boundary, so `SessionStore`'s
single-writer-by-type property (§2.3) is untouched and `Server` needs no `Send`."*

> **Amendment A32 (adversarial review 2026-08-24, compile-tested; applied here 2026-08-25).**
> This paragraph used to continue *"It is also literally true of the type: during a turn the
> control inbox is shared as `Rc<RefCell<_>>` (`crates/server/src/controls.rs:513-518`), so
> `Server` is not `Send` and could not be moved even if we wanted to."* **That reason is
> false.** `assert_send::<hephaestus_server::Server>()` compiles — pinned by
> `crates/gateway/src/lib.rs`'s `tests::server_itself_compiles_as_send`. `Server`'s own field
> is `controls: Option<ControlInbox>` (`crates/server/src/dispatch.rs`'s `Server`), and
> `ControlInbox` holds no `Rc`; the `Rc<RefCell<ControlInbox>>` that paragraph pointed at is
> real but lives in `LiveControls` and `ChannelApprover` (`crates/server/src/controls.rs`),
> both built by `dispatch_submit_turn` and dropped when a turn returns, neither a field of
> `Server`. The **conclusion** stands and stays binding — `Server` and `SessionStore` never
> cross a thread boundary — but it rests on this crate's own single-threaded dispatch
> contract (`Listener::run` is the only place `server: &mut Server` is ever named) plus
> server-crate.md §6.4.3's single-writer-by-type discipline, **not on the compiler**. A future
> change that gave `Server` a second caller on a second thread would compile, which is exactly
> why §6.6's "no running turn" conjunct must stay written down as a rule to maintain rather
> than be deleted as something the type system would catch.

That forces the topology. **N connections share one `Server` and one `SessionStore` by all
being served from the same thread, one at a time — never by sharing the value.**

| Option | Verdict |
|---|---|
| One `Server` + one `SessionStore` **per connection** | **Rejected.** Two `SessionStore`s over one database file is two writers over one file, which server-crate.md §6.1 says the design "has no way to express" — and it is precisely the failure gui.md §3.2 chose the per-project daemon to avoid. WAL would not save it: the invariant is by-type, and a lock we remember to take is the convention §2.3 refuses. |
| One `Server` behind `Arc<Mutex<_>>`, one thread per connection | **Rejected.** Repeals server-crate.md §2.3's "single-writer is a property of the type, not a convention" — the exact regression §6.4.4 already rejected once ("requires `SessionStore`/`Server` behind `Arc<Mutex<_>>`… or a second store connection"). *(This row used to add "It also does not compile: `Rc<RefCell<_>>` inside `ControlInbox` makes `Server` `!Send`." — struck by Amendment A32: it would compile. The rejection stands on the repealed invariant alone, which is the reason that was ever load-bearing.)* |
| Move `Server` to a dedicated thread; connections are transport-only front-ends multiplexing into one inbound channel | **Chosen — and it is what `serve` already is.** `transport.rs:212-234` is that dispatch loop today; the only thing missing for N connections is a connection id on `Inbound` and a connection axis on `Subscriptions` (`subscriptions.rs:12-16`). That change is gui.md §8 **stage 2**, and this crate is stage 1 — so v1 serves **one connection at a time** (§2.3) and the seam is left where stage 2 needs it. |

The cost, stated plainly: ~~**stage 1 cannot serve the browser and the TUI at once.**~~ gui.md
§3.5 makes the TUI a daemon client, so the day that lands, the refusal in §2.3 becomes the thing
a user hits. That is why stage 2 is stage 2 and item 6 is item 6 in gui.md §8's order, and why
this spec ships the refusal loudly rather than silently queueing.

> **Amended 2026-08-27 (protocol-amendments-gui-plan.md Task 4).** The struck sentence is now
> false. Task 4 deleted §2.3's `AtomicBool` busy flag and its `1013` refusal outright — a
> deletion in `gateway`, not a change to it (protocol-amendments-gui.md §7, coupling 3) — now
> that its own multi-connection transport seam (`Server::inbound_sender`,
> `transport::spawn_connection`, `transport::dispatch_loop`) exists for the refusal to retire in
> favor of. `handle_upgrade` admits every connection that passes the fence and the secret check;
> there is no second-admission refusal left for the TUI or the browser to hit. What the
> sentence got right survives a while longer for a different reason than the one it gave:
> `Listener::run`'s own loop still drives `server::transport::serve` for one admitted connection
> at a time (this crate's own module doc states the same), so a second connection is no longer
> refused, but the two are not yet served concurrently either — rewiring `run` onto the new seam
> so several admitted connections share one `dispatch_loop` is left for a later task, exactly as
> this section's own "Chosen" row already said the seam would be
> (gateway-crate-plan.md's "After Task 19" section names it explicitly, so this is not a new
> gap this amendment discovers).

### 2.3 One connection at a time in v1

> **Ruling: ~~exactly one admitted WebSocket connection at a time. A second is admitted through
> the fence and the secret check, upgraded, and then closed immediately with WebSocket close
> code `1013` (Try Again Later) and a reason naming the stage that removes the limit.~~ Static
> asset requests are unaffected and stay concurrent.**

> **Amended 2026-08-27 (protocol-amendments-gui-plan.md Task 4).** The struck sentence is false:
> Task 4 deleted the `AtomicBool` busy flag and the `1013` refusal outright, the same change
> §2.2's amendment above records. Every connection that passes the fence and the secret check is
> now admitted with `101` — there is no second-admission refusal left for the TUI or the browser
> to hit. §2.2's amendment carries the full mechanism and its limit: `Listener::run` still drives
> `server::transport::serve` for one admitted connection at a time, so admission is unconditional
> but concurrent *service* of several admitted connections is not yet built.

Mechanism (v1; superseded by the amendment above): an `AtomicBool` busy flag. The handshake
thread does a `compare_exchange(false, true)` *after* the fence and the secret check and
*before* writing the `101`; on failure it writes the `101` anyway and immediately sends
`Close(1013, reason)`. The dispatch thread clears the flag when `serve` returns.
`compare_exchange` makes the admission decision exact — no rendezvous-channel race about
whether the dispatch thread happens to be blocked in `recv` at that instant.

> **Amendment A34 (adversarial review 2026-08-24, compile-tested; applied 2026-08-25).** "One
> at a time" is a property of *one* `Listener::run` call, and the receiver is what bounds the
> number of those. `run(&self, ..)` did not: a downstream crate compiled, cleanly and with no
> `unsafe`, a `thread::scope` spawning `l.run(a)` and `l.run(b)` over one shared `&Listener` —
> each call minting its own busy flag and its own accept thread over its own `try_clone` of the
> same socket, so "one admitted connection at a time" silently became two, each admitting one,
> with two independent idle clocks each calling the registry delete. The shipped signature is
> therefore **`pub fn run(&mut self, server: &mut Server) -> Result<(), GatewayError>`**: two
> overlapping `&mut Listener` borrows do not compile, so the race has no way to exist rather
> than being discouraged in a doc comment. The same `&mut self` is what lets Amendment A33's
> `Drop` guard be a plain `bool` instead of a second atomic (Global Constraint 4 counts this
> crate's occurrences of the busy flag's atomic type and must keep finding exactly one).

Why refuse *after* the upgrade rather than answering HTTP `503` before it: the browser's
`WebSocket` API surfaces a failed handshake as a bare `error` event with no status code and no
body, so a pre-upgrade `503` is indistinguishable from "daemon is down". A close frame carries
a code and a UTF-8 reason that reaches `onclose`, which is the only channel that can tell the
page *why*. deepseek answers its upgrade rejections with a hand-written `HTTP/1.1 403` and no
body (`packages/client/connection/src/websocket-downlink.ts:144-153`) — correct for a fence
rejection, where saying more is a gift to an attacker, and wrong for a transient busy signal,
where the client is trusted and needs to act.

| Rejected alternative | Why |
|---|---|
| **Queue the newcomer** until the incumbent leaves | Indistinguishable from a hang. This is gui.md §3.6's own ruling applied one layer down: honesty over silent queueing. |
| **Displace the incumbent** (last-writer-wins, claude-code's "Remote Control" shape) | A disconnect mid-turn aborts the turn at the next step boundary (server-crate.md §6.4.3's disconnect row). Opening a browser tab would kill a running TUI turn. gui.md §5.5 already declined a handoff verb; this is the same decision arriving as an implementation detail. |
| **Serve the second connection read-only** | A second `Subscriptions` with no request path is most of stage 2's work for none of its value, and "read-only" is not a state `initialize`'s capability vocabulary can express (server-crate.md §5.2). |

### 2.4 The socket-write mutex — and why it is not the mutex §2.3 forbids

A WebSocket is one duplex socket, but `serve` wants two independent halves on two threads. The
read half is easy: `TcpStream::try_clone()` gives the reader thread an owned handle to block
`read()` on. The write half is contended, because the *reader* must also write — RFC 6455 says
an endpoint SHOULD answer a Ping with a Pong, and a received Close must be echoed.

> **Ruling: `Arc<Mutex<WsWrite>>`, where `WsWrite` is the cloned `TcpStream` plus a tungstenite
> frame writer. The lock is taken for the duration of one frame write and never across a
> blocking read.**

This is not the shared-state mutex server-crate.md §2.3 and §6.4.4 refuse. Those refuse a lock
over *domain* state — a `SessionStore`, a `Server` — where "single writer" would degrade from a
type property to a discipline. This one serializes access to a **file descriptor**, so that two
threads cannot interleave the bytes of two frames. There is no invariant a caller could forget;
there is a syscall two threads must not overlap.

| Rejected alternative | Why |
|---|---|
| One `tungstenite::WebSocket` shared behind a mutex | Instant deadlock: the reader holds the lock while blocked in `read()`, so the writer never runs. |
| Reader posts `Pong`/`Close` to the writer thread over a second channel | `std::sync::mpsc` has no `select`, so the writer thread cannot wait on both its `ServerMessage` channel and a control channel. Pongs would be delivered only behind the next outbound frame — i.e. never, on an idle connection, which is exactly when a peer pings. |
| Ignore Ping and Close entirely | Browsers cannot send pings (the API does not expose them), so this survives the only client we ship — and silently misbehaves for `wscat`, `websocat`, and any liveness-probing client. hermes leaves control frames to its ASGI server (`tui_gateway/ws.py`, no keepalive of its own) because it *has* one; we do not. |

### 2.5 Backpressure — inherited gap, named fix, not solved here

gui.md §5.6 records this as a deliberate v1 gap and forbids bounding the dispatch→writer channel
without re-deriving server-crate.md §6.4.3. This spec obeys and adds the mechanism, so the gap
is legible rather than merely declared:

`serve`'s dispatch→writer channel is an unbounded `mpsc` (`transport.rs:114`). Our `WsWriter`
is the `W: Write` that channel drains into. A backgrounded browser tab stops reading, the
kernel's socket buffer fills, `WsWriter::write` blocks, the writer thread stops draining, and
the unbounded channel grows in the daemon's heap for the length of the turn. Nothing deadlocks
— that is what the unbounded channel bought — but memory is unbounded in exactly the
configuration gui.md §5.6 named ("not sound for a backgrounded browser tab").

The named fix, for whoever measures it: **codex disconnects the slow client rather than
blocking or growing.** Its outbound WebSocket queue is bounded at `32 * 1024` messages and a
client that fills it is dropped (`codex-rs/app-server/src/transport.rs:156-168`), while its
stdio transport cannot be dropped at all (`disconnect_sender: None`). That shape does *not*
recreate server-crate.md §6.4.3's deadlock, because the bound lives in the gateway's
writer and its remedy is `close`, not `block`. It is the right answer and it is not v1's,
because taking it means choosing a queue depth with no measurement behind it — and t3code's "too much data over
websockets is the #1 performance regression" (gui.md §5.6) is a warning, not a number.

Two things this spec *does* do, because they cost nothing:

- **`TCP_NODELAY` on every accepted stream.** `write_message` flushes per frame
  (`transport.rs:302-304`); Nagle's algorithm interacting with delayed ACK turns that contract
  into up-to-40 ms of added latency per token during a `StreamDelta` burst. hermes disables
  Nagle for the same reason (`tui_gateway/ws.py:268-283`, `_disable_nagle`).
- **No token coalescing.** hermes buffers `*.delta` frames on a 33 ms timer
  (`_TOKEN_COALESCE_S`, `ws.py:60`) and flushes the batch behind any non-streaming frame so
  ordering survives (`ws.py:144-163`). Its stated reason is a Python one: one event-loop wakeup
  per token competes with the agent turn for the GIL (`ws.py:44-52`). Our writer is its own OS
  thread and the turn runs on a different one, so the pressure does not exist — and coalescing
  would require the gateway to parse frames to know which are deltas, which is the protocol
  knowledge §1.4 refuses. Recorded so the absence is a decision.

---

## 3. Framing

### 3.1 The ruling

> **Ruling: write one JSON-RPC message per WebSocket text frame, with no trailing newline.
> Read leniently — a frame carrying newline-delimited messages is accepted, and a payload's
> trailing newline is not a frame.**

Two harnesses shipped the strict form and both are unambiguous in code:

- **codex** documents it in the transport list itself —
  `websocket (--listen ws://IP:PORT): one JSON-RPC message per websocket text frame`
  (`codex-rs/app-server/README.md:26-29`) — and the writer proves it:
  `websocket_writer.send(M::text(json))` with no newline
  (`app-server-transport/src/transport/websocket.rs:312-325`), against a stdio writer that does
  `json.push('\n')` (`stdio.rs:88`). Its reader parses the *whole frame*
  (`websocket.rs:349-360`).
- **hermes** is the harness gui.md §3.3 cites for *"Identical to stdio: newline-delimited
  JSON-RPC in both directions… No framing differences"* (`hermes-agent/tui_gateway/ws.py:8-12`).
  **That docstring does not describe the code.** `ws.py:341` does `raw = await
  ws.receive_text()` then `json.loads(line)` on the entire stripped frame — a strict
  single-document parse — and the writer omits the newline that its own stdio transport adds
  (`ws.py:122` vs `transport.py:137`). Two newline-joined messages in one frame produce
  `JSONDecodeError("Extra data")` and a `-32700` (`ws.py:361-382`). The claim gui.md relies on
  is true of the *serialization* and false of the *delimiter*; see §15.

The lenient read is not Postel-for-its-own-sake — it is free, and refusing it would cost code:

- `serde_json` escapes `\n` inside strings as `\\n`, and so does `JSON.stringify`. A serialized
  JSON-RPC message therefore never contains a literal newline byte. Splitting a frame payload
  on `\n` is safe by construction.
- `WsReader` (§3.2) already appends a synthetic `\n` after each payload so that
  `BufRead::read_until(b'\n')` yields exactly one line. If the payload already contains
  newlines, `read_until` simply yields several lines and `serve`'s reader loop handles each —
  no extra state, no buffer.
- A payload ending in `\n` would otherwise synthesize a blank line, and `serve`'s reader already
  skips blank lines by NDJSON convention (`transport.rs:180-183`).

So being lenient is *not writing three special cases*. Being strict would mean adding them.

### 3.2 The adapters

```rust
/// The read half of an admitted connection, as `server::transport::serve` wants it.
/// Yields each text frame's payload followed by a synthetic `\n`.
pub struct WsReader { /* read half, frame codec, Arc<Mutex<WsWrite>>, carry buffer */ }
impl std::io::Read for WsReader { /* … */ }
// `serve` takes `R: BufRead`; the caller wraps in `BufReader`, exactly as `cli` does today
// (`crates/cli/src/main.rs`'s `run_tui`, over its two `std::io::pipe()` pairs).

/// The write half. Buffers until `\n`, then emits one text frame carrying the bytes before it.
pub struct WsWriter { /* Arc<Mutex<WsWrite>>, line buffer */ }
impl std::io::Write for WsWriter { /* … */ }
```

`WsWriter::write` appending to a buffer and emitting on `\n` is exact rather than heuristic,
because `write_message` is the only producer and it writes the JSON, then `b"\n"`, then flushes
(`transport.rs:302-304`). `flush()` with a non-empty, newline-free buffer is a defect and
returns `InvalidData` rather than emitting a partial frame — a tripwire, not a tolerance.

### 3.3 Control frames, close codes, and caps

| Inbound | Response |
|---|---|
| `Text` | payload + `\n` to the reader |
| `Binary` | `Close(1003, "text frames only")`, then EOF to the reader. codex drops binary frames with a warning (`websocket.rs:374-376`); hermes tears the connection down with an unhandled `KeyError` and sends nothing (`ws.py:349-352`). Closing with a code says which of those two we meant. |
| `Ping` | `Pong` with the same payload, written through the §2.4 mutex |
| `Pong` | ignored (we send no pings — see below) |
| `Close` | echo `Close`, then EOF to the reader. `serve` observes EOF and returns `Ok(())` — the same termination contract as a closed pipe (`transport.rs:103-107`). |
| a message exceeding `MAX_INBOUND_MESSAGE_BYTES` | `Close(1009, "message too large")`, EOF |
| invalid UTF-8 in a text frame | `Close(1007, "invalid utf-8")`, EOF. Note this is *stricter* than stdio, where a non-UTF-8 line becomes a `-32700` and the stream continues (`transport.rs:166-178`) — RFC 6455 makes a text frame's UTF-8 validity part of the framing contract, not the payload's problem. |
| any other protocol violation tungstenite itself rejects (a non-zero `rsv1`/`rsv2`/`rsv3` bit, an unmasked client frame, and the like) | `Close(1002, "protocol error")`, EOF. **Amendment (review 2026-08-23):** this row did not exist before this pass — every such violation instead tore the connection down with a bare `io::Error` and no close frame at all, verified live for both a non-zero `rsv1` bit and an unmasked client frame. RFC 6455 §7.4.1 reserves 1002 for exactly this; ruled here rather than left as a silent TCP teardown so the decision is recorded, not merely accidental, and so a client that hits it can log something useful. |

Continuation frames are reassembled by tungstenite up to the cap; the adapter never sees a
partial message. hermes gets this for free from its ASGI server and has no reassembly of its own
(`ws.py`, no buffer) — worth naming because "the library does it" is a dependency justification,
not an accident.

**No keepalive pings in v1.** On loopback there is no silently-dead peer: a process that exits
closes its socket and the kernel delivers EOF immediately, and there is no network path to
partition. jcode pings its *remote* gateway every 20 s
(`WEBSOCKET_KEEPALIVE_INTERVAL_SECS`, `crates/jcode-base/src/gateway.rs:43`) — the right constant
for the transport it has. This becomes required the day gui.md §3.1's remote listener ships, and
is recorded as [Q4](#16-open-questions) so it is a deferral rather than an omission.

### 3.4 `write_message`'s U+2028 escape

`write_message` escapes U+2028/U+2029 because a JavaScript client using Node's `readline` would
split a line on them (`transport.rs:291-298`, server-crate.md §10 Q6). Over WebSocket the escape
is **unnecessary** — frames are not newline-split, and the browser's `onmessage` hands the page a
whole string.

It stays, unchanged, for two reasons: `write_message` is the same function stdio uses, and
removing it would make the two transports' bytes differ for no gain; and the §3.1 lenient read
means a client *may* newline-split a frame payload, at which point the hazard returns. Recorded
because "this escape is dead code on the new transport" is the kind of true-but-wrong observation
that gets a safety property deleted.

---

## 4. The HTTP edge

### 4.1 Reading the head

The same port serves the WebSocket upgrade and the web bundle (gui.md §2.4), so the gateway must
classify a request before either handler can run. It reads the head itself:

1. Read bytes until `\r\n\r\n`, capped at `MAX_HEAD_BYTES`, bounded by `HEAD_READ_TIMEOUT` as a
   **wall-clock deadline over the whole read** (Amendment A25), re-arming `TcpStream::
   set_read_timeout` to the remaining time before every individual `read()` rather than arming
   it once as `SO_RCVTIMEO` and trusting that to bound the loop — `SO_RCVTIMEO` bounds a single
   syscall, not a read loop built on top of it, so a peer that trickles one byte per interval
   shorter than `HEAD_READ_TIMEOUT` used to get a fresh full window on every read that arrived
   in time, holding a slot for up to `MAX_HEAD_BYTES x HEAD_READ_TIMEOUT` in the worst case (M2,
   security review 2026-08-23). Over cap → `431`; timeout → close with no response (a slowloris
   gets nothing to parse).
2. Parse the request line as `METHOD SP TARGET SP HTTP/1.x` and the headers as `Name: value`
   until the blank line. Hand-rolled `str` splitting, no `httparse`: this follows
   `endpoint_label`'s no-url-crate precedent (tui-crate.md §5.8) and is not the
   security-sensitive parser — that is the WebSocket frame codec, which is why *that* is a
   dependency (§1.2). Duplicate `Host` → `400`. Obsolete line folding → `400`.
3. Percent-decode the target's path. A malformed `%`-escape → `400`; deepseek returns exactly
   that from its own last-resort guard and keeps the process alive
   (`packages/host/webserver/src/index.ts:170-180`).
4. Apply the fence (§5.4). **The fence, and only the fence, precedes routing** (Amendment
   A16, correcting the earlier "fence and auth both precede routing" ruling, which was
   impossible — see below): a rejected request must never reach even a routing decision,
   because routing is itself what would tell an attacker whether a path names a real asset.
   Unlike the auth check in step 6, this step never depends on which route the request would
   match: `fence::decide` takes no `Route` and no `Carrier`, deliberately (§5.4, `fence.rs`'s
   module doc) — its signature is `fence::decide(&RequestHead, &FenceConfig) ->
   Result<Fenced, Verdict>`, and `Fenced` is a zero-sized token with no public constructor.
5. Route (§4.2). `route(method, path, has_upgrade_headers) -> Route` also determines which
   `auth::Carrier`, if any, the request must satisfy next — `Route::auth_carrier()`
   (Amendment A16) — because the carrier is itself part of what the route table encodes:
   `/rpc`'s carrier is `Sec-WebSocket-Protocol`, `/healthz`'s is `Authorization: Bearer`, and
   a static asset's is none (§5.3's one exception). This step is still a pure decision:
   nothing is read from disk and nothing is written to the peer yet.
6. Apply the auth check (§5.3, §6.4) for the carrier step 5 selected, if any —
   `auth::check(&Fenced, &RequestHead, &Secret, Carrier) -> Result<Authenticated, Verdict>`,
   whose first argument is the token step 4 produced, so this call cannot compile without
   having run the fence first. A request that fails this step is refused before the asset
   lookup (§7) or the `101` handshake ever run; `Route::Asset` selects no carrier at all and
   serves unconditionally.

**Why the order changed.** An earlier version of this section ran the fence and the secret
check as one combined step 4, both before routing. That is impossible to implement: the
secret check's carrier is `Sec-WebSocket-Protocol` on `/rpc` and `Authorization: Bearer` on
`/healthz` (§5.3, §6.4), which is exactly the fact routing decides — an implementer following
the old ordering literally would have to pick a carrier with no route in hand. The corrected
order is **parse (steps 1–3), fence (step 4), route (step 5), auth (step 6), serve** — the
fence is the only check that moves ahead of routing, and it moves there for an independent
reason (§5.1: a rejected request must never reach an asset lookup), not because it needs to
run before auth for its own sake. `auth::check`'s new first parameter makes the corrected
order a compile error to violate, not merely a rule to remember (Amendment A16; `fence.rs`'s
and `auth.rs`'s module docs carry the full mechanism).

After step 6 the socket itself has nothing left to read of the request — neither a `GET` nor an
upgrade has a body. That is what licenses `upgrade` never going back to the stream looking for
more of the *request*; it is not, on its own, a claim that nothing may already be sitting in the
handshake thread's own buffer. Step 1's read loop reads in up to 4 KiB chunks and stops the
moment it has a complete head, so a client that pipelines its first WebSocket frame into the
*same* `write` as the upgrade request can leave the start of that frame in the same buffer,
past the head's own terminator. **Amendment A26 (M3, security review 2026-08-23), correcting
the previous wording here:** `upgrade` takes that leftover as an explicit parameter and hands it
to `WebSocket::from_partially_read(stream, leftover, Role::Server, Some(websocket_config()))`
when it builds the *read-side* codec, in place of `from_raw_socket(stream, Role::Server, None)`
— discarding it was reachable live: a `write_all` carrying the upgrade request plus a masked
frame produced a `101` and then no reply, ever. The *write*-side codec has nothing analogous to
receive and stays on `from_raw_socket`. **Amendment (review 2026-08-23, gateway-crate-plan.md
Amendment A8):** step 1's `set_read_timeout` sets `SO_RCVTIMEO` on the socket itself, so it
survives into the connection unless something clears it — `ws.rs`'s `upgrade` does, calling
`stream.set_read_timeout(None)` before cloning the socket for its two halves, so an admitted
connection is not left carrying a deadline scoped only to the head it already read.

| Rejected alternative | Why |
|---|---|
| `TcpStream::peek()` the head, then hand the untouched stream to `tungstenite::accept_hdr` | `MSG_PEEK` can return a partial head, so it needs a loop with its own cap — the same code as reading it properly, plus a second parse of the same bytes and a race about how much was peeked. |
| `tiny_http` (or any blocking HTTP crate) + socket hijacking for the upgrade | A second dependency the size of the first, to avoid a 60-line parser, and hijacking is the least-tested path in every such crate. |
| Two listeners, two ports: assets on one, WebSocket on the other | Two origins, which reintroduces CORS — the exact thing gui.md §2.4 chose one listener to avoid — and doubles the registry record and the fence surface. |

### 4.2 The route table

Exact-match first, then the single fallback. Deliberately a `&[(&str, Route)]` slice, not a map
(the determinism rule).

The table's `/rpc` row depends on more than method and path alone — whether the request already
carries a valid `Upgrade: websocket` header. `route(method, path, has_upgrade_headers) -> Route`
takes that as a third, precomputed argument rather than parsing headers itself; the caller
(`http.rs`'s `is_websocket_upgrade(&RequestHead)`, Task 3) computes it and hands in the one bit
`route` needs. The parameter is inert for every row but `/rpc`.

| Target | Method | Behaviour |
|---|---|---|
| `/rpc` | `GET` **with** a valid `Upgrade: websocket` | `101`, then §2.3's admission decision |
| `/rpc` | `GET` without the upgrade headers | `426 Upgrade Required`, `Connection: Upgrade`, `Upgrade: websocket`. deepseek answers exactly this on its WebSocket paths (`packages/client/connection/src/index.ts:150-155`). |
| `/rpc` | anything else | `405`, `Allow: GET` |
| `/healthz` | `GET`, `HEAD` | `200 application/json` — the probe body (§6.4). Auth-gated like everything else. |
| `/healthz` | anything else | `405`, `Allow: GET, HEAD` |
| `/blob/{hash}` | `GET`, `HEAD` | **Implemented (batch G2b, coordinator ruling 2026-08-30).** A known hash: `200`, the stored `mime`, `Cache-Control: public, max-age=31536000, immutable`, the exact bytes `blob/put` stored. An unknown hash: `404` — the SAME status this route answered every hash with before this batch. Auth-gated on `Carrier::Bearer`, the exact carrier `/healthz` already checks. The bare path, an empty hash (`/blob/`), and any deeper descendant (`/blob/{hash}/more`) stay reserved and answer `404`, never the SPA fallback — see below. |
| `/blob/{hash}` | anything else | `405`, `Allow: GET, HEAD`. |
| `/blob` (bare, empty hash, or a nested descendant) | — | **Reserved, not served.** `ContentBlock::Image`'s content-addressed bytes are gui.md §8 item 7; protocol-amendments-gui.md Ruling B3a names `/blob/{hash}` as the browser-only accelerator beside `blob/get`. This is listed here so it is reserved from the SPA fallback, exactly as openclaw reserves its namespaces (`src/gateway/control-ui-routing.ts:65-97`) — a route that stage 1 answers with `index.html` is a bug waiting for a schedule. Only a single, non-empty path segment after `/blob/` resolves to a real `Route::Blob`; everything else in this namespace — the bare path, an empty segment, a multi-segment descendant — stays reserved and never falls through to the SPA. |
| everything else | `GET`, `HEAD` | static assets (§7) |
| everything else | anything else | `405`, `Allow: GET, HEAD`. deepseek's fallback does the same (`packages/host/frontend-static/src/index.ts:101-105`). |

`/rpc` is an exact path, never a prefix. deepseek registers upgrades by exact path only and
`socket.destroy()`s an unmatched upgrade (`webserver/src/index.ts:181-214`); openclaw goes
further and reserves whole namespaces from the SPA fallback so "a plain GET or a malformed
descendant" can never be answered with HTML (`src/gateway/control-ui-routing.ts:65-97`). We get
that property for free from having exactly two reserved paths and an exact-match table — but it
is the property, not the smallness, that matters: the day a third route appears it must be
reserved from the fallback in the same change.

`method` is matched case-sensitively — `"get"` is not `"GET"` (RFC 7231 §4.1) — and so is
`path`, as an opaque string; neither is normalized before the table lookup.

**Implemented (batch G2b, coordinator ruling 2026-08-30) — the STOP recorded after gui.md §8
item 7 (batch G2) is resolved, not routed around.** That batch found the auth half trivial (a
`Route::Blob` carrier of `Carrier::Bearer`, the exact carrier `/healthz` already checks, no new
header) but the DATA half had no seam: §4.1's handshake thread runs with an
`Arc<HandshakeContext>` that carried the secret, the fence, the assets dir, and the admission
channel — never a reference to the `Server`/`SessionStore` §2.1's own `Listener::run` holds,
because `run` holds it as a bare `&mut Server` on `run`'s OWN thread for exactly as long as that
call lasts, and `SessionStore`'s own doc (server-crate.md §2.3) states plainly: "NOT `Clone`,
NOT `Sync`... there is nothing to share." That batch's own file list (route.rs, http.rs) had no
authority to decide a seam unilaterally, so it stopped rather than pick one.

The coordinator ruling picked the first of the two options that STOP named — **a second,
read-only connection** — and named the evidence that makes it safe rather than a
"contradiction... without a deliberate amendment": the database runs `journal_mode = WAL`
(`schema.rs`'s `initialize`), which is precisely SQLite's own mechanism for admitting any number
of concurrent readers beside the one writer, and `blobs` rows are immutable by
construction — content-addressed, so a reader can never observe a half-written row or race a
mutation. `hephaestus_server::BlobReader` (server-crate.md §2.3's own amendment) is that
connection: `SQLITE_OPEN_READ_ONLY`, no sessions, no events, no writes — a write attempted
through it is refused by SQLite itself. `SessionStore`'s single-writer property is genuinely
unchanged, not merely unbroken by construction of this one caller: a `BlobReader` is a second
*reader*, never a second writer, which is the exact case WAL mode exists to admit.

The wiring: `HandshakeContext` gained a `blob_reader: Mutex<BlobReader>` field (`Mutex` because
`BlobReader` wraps a bare `rusqlite::Connection`, `Send` but not `Sync` — the same reason
`SessionStore` itself is not `Sync`; blob `GET`s are rare and their own bytes large next to the
lock hold time, so contention is irrelevant). It is opened in `Listener::run`, not
`Listener::bind` as first suggested: `bind` runs strictly BEFORE any real caller
(`cli::main`, `scripted_daemon.rs`) opens the `SessionStore` that creates the database file at
all, so a `BlobReader::open` at `bind` time would refuse the ordinary "fresh project, no
`hephaestus.db` yet" case every other test in this crate already exercises. By the time `run`
is called, both real callers have already opened a `SessionStore` against the same path, so the
file, schema, and WAL/SHM siblings are guaranteed to exist. `Route::Blob { hash }` joins the
route table (`route.rs`'s own doc carries the shape ruling: exactly one non-empty path segment
after `/blob/`); `lib.rs`'s `serve_blob` answers it against `ctx.blob_reader`.

---

## 5. Auth

### 5.1 Loopback is not a trust boundary

gui.md §6.1 asserts it; the reasons are worth writing down once because two peer harnesses ship
the opposite default.

1. **Every local process can connect.** A loopback TCP port is reachable by any program running
   as any user on the machine, including anything the agent itself just ran through the `bash`
   tool. There is no filesystem permission on a TCP port — that is precisely what a unix socket
   has and this does not (§8.1's `unix://` deferral).
2. **DNS rebinding reaches it from the open web.** A page at `evil.com` whose DNS re-resolves to
   `127.0.0.1` issues same-origin requests to the daemon from the browser the user is already
   sitting in front of. The only thing that distinguishes it from the real client is the `Host`
   header it sends — which is why the Host fence (§5.4) is unconditional and comes first.
   deepseek names its own fence exactly that: *"`trustedHosts` is a DNS-rebinding fence,
   explicitly not authentication"* (`packages/client/connection/src/index.ts:89-119`).
3. **`http://localhost` is a secure context.** Browsers treat it as potentially-trustworthy, so
   a page served from it gets APIs a plain-HTTP page elsewhere would not. Reachability is
   therefore worth more here than the plaintext scheme suggests.

The two counter-examples are the argument: **codex's `ws://` listener is unauthenticated by
default** — `WebsocketAuthPolicy::default()` has `mode: None` and `authorize_upgrade` returns
`Ok(())` immediately (`app-server-transport/src/transport/auth.rs:88-91, 277-279`) — and auth
becomes mandatory only for a non-loopback bind (`websocket.rs:135-142`). **opencode's server runs
unauthenticated whenever `OPENCODE_SERVER_PASSWORD` is unset**, and `opencode web` prints
`"!  OPENCODE_SERVER_PASSWORD is not set; server is unsecured."` and opens the browser anyway
(`packages/opencode/src/cli/cmd/web.ts:40-41, 52, 74`). Both are defensible for a tool whose
listener is opt-in and non-default. Ours is the primary surface (gui.md §1.1), so the default
must be the safe one.

### 5.2 The secret

> **Ruling: 32 bytes read from `/dev/urandom` at daemon start, rendered as 64 lowercase hex
> characters, written into the registry record (§6) with mode `0600`, and never logged.**

- **32 bytes**: opencode mints its daemon password as `randomBytes(32).toString("base64url")`
  (`packages/cli/src/services/daemon.ts:44`) and openclaw mints its bootstrap token as
  `randomBytes(32).base64url` (`src/infra/pairing-token.ts:9-11`). Two harnesses, the same
  figure, for the same job.
- **`/dev/urandom`, not a crate**: v1 is Unix-only by ruling (CLAUDE.md), so a `getrandom`
  dependency buys portability we have already declined. The read is exact-length and a short
  read is a hard error — a partially-filled secret is worse than no daemon.
- **Hex, not base64url**: RFC 6455 requires a subprotocol name to be an RFC 7230 `token`; hex is
  trivially one, needs no encoder, and has no alphabet ambiguity. The 2×-length cost is
  irrelevant at 64 characters.
- **Per boot, not persisted.** opencode's *CLI daemon* persists its password across restarts so
  "discovered clients can reconnect without exposing a password flag" (`daemon.ts:48-49`); its
  *Electron sidecar* mints a fresh `randomUUID()` per boot (`packages/desktop/src/main/
  index.ts:375`). We take the per-boot half: the registry entry is per-boot anyway (§6), the
  secret's lifetime and the daemon's are then the same object, and there is no on-disk
  credential to leak after the process is gone. The cost is that a browser bookmark stops
  working across a daemon restart (§5.6).
- **Redaction is a type property.** `Secret` has a hand-written `Debug` printing
  `Secret(<redacted>)`, no `Display`, and no `Serialize` of its own — the registry record
  serializes it through an explicit field, so a future `dbg!(record)` or an error `{e:?}` cannot
  spill it. Pinned by a unit test (§13).
- **Constant-time comparison.** `subtle`-style: fold a byte-wise XOR into an accumulator over
  the full length and compare once, after a length check. codex compares its token digests with
  `constant_time_eq_32` (`transport/auth.rs:283-290`), openclaw with a constant-time
  `verifyPairingToken` (`src/infra/pairing-token.ts:14-17`), hermes with `hmac.compare_digest`
  (`hermes_cli/web_server.py:15436-15441`). opencode compares with plain `===`
  (`packages/opencode/src/server/routes/instance/httpapi/middleware/authorization.ts`, via
  `auth.ts:28-34`) — three to one, and the one is the outlier.

### 5.3 Where the secret is checked

> **Ruling: once, on the HTTP request that opens the connection, before the `101` — carried in
> a `Sec-WebSocket-Protocol` subprotocol token. Never per frame. Never in the URL path or query.
> Static assets are served without it.**
>
> **Amendment A10 (2026-08-23):** On `/rpc` the carrier is `Sec-WebSocket-Protocol`, because
> that is the only request header a browser's `WebSocket` API lets a page set. On `/healthz` —
> a plain `GET` with no subprotocol to ride — the carrier is `Authorization: Bearer <64 hex>`
> (§6.4's probe). Two carriers, one constant-time comparison, one secret; neither carrier
> satisfies the other's route.

The client requests two subprotocols: `hephaestus.v1` and `hephaestus.auth.<64 hex>`. The
server checks the second and echoes back **only** `hephaestus.v1`, so the secret is not written
into the response. This is the standard browser workaround — `new WebSocket(url, protocols)` is
the only place the browser's WebSocket API lets a page set a request header — and it is the
same technique Kubernetes uses to carry a bearer token onto an exec stream.

| Where it is checked | Verdict |
|---|---|
| **On the upgrade request, pre-`101`** | **Chosen.** jcode validates its gateway token *inside* the handshake callback specifically so a bad token gets a `401` rather than an accept-then-drop (`crates/jcode-base/src/gateway.rs:152-182`, rationale at `:152-156`); hermes checks before `accept()` for the same reason (`hermes_cli/web_server.py:16626-16642`). An unauthenticated socket that exists for even one frame is a socket something can send frames into. |
| Per frame | **Rejected.** The socket cannot change hands, so re-checking proves nothing new — and it would put auth state into the framing layer, which §1.4 forbids. |
| First-frame auth (a `gateway/auth` message before `initialize`) | **Rejected.** Requires the gateway to parse JSON to make an admission decision, dragging protocol knowledge into a byte pipe, and leaves an unauthenticated socket alive while it waits. |
| Query string `?token=` | **Rejected.** It lands in browser history, in the `Referer` of anything the page links to, and in any access log the day one exists. opencode reads `?auth_token=` *first*, before the header (`authorization.ts:77-83`), and then has to scrub it from the address bar with `history.replaceState` (`packages/app/src/entry.tsx:112-118, 154`); jcode kept a `?token=` fallback and logs a deprecation every time it fires (`gateway.rs:192-197`). Two harnesses, two mitigations for a hazard we can simply not create. |
| A cookie set by a bootstrap redirect | **Rejected.** Needs an unauthenticated endpoint that mints credentials, plus `SameSite`/`HttpOnly`/path correctness, plus a logout story — for a single-user local tool with one page. |

**Static assets are unauthenticated.** They are the application bundle: no session data, no
transcript, no secret. Gating them would mean the page could not load before it had the secret,
which forces the secret into the URL — the thing we just refused. openclaw reaches the same
split from the other direction: it exempts its Control-UI assets from auth and hard-rejects the
*connection* instead (`connect-policy.ts:104-135`), and opencode's route comment says it
outright — "auth is router middleware so public static assets can bypass it"
(`packages/opencode/src/server/routes/instance/httpapi/server.ts:139`).

### 5.4 The fence

Applied to **every** request, upgrade and asset alike, before the secret check. Order matters:
the fence is what stops a hostile page from ever getting to guess a secret.

1. **Bind address.** `127.0.0.1` or `::1` only (Amendment A19). Any other bind — including
   `0.0.0.0`, a LAN address, or any other member of the IPv4 `127.0.0.0/8` block such as
   `127.0.0.2` — is refused at `Listener::bind` with a typed error, not a warning. deepseek
   refuses the same
   thing at its CLI with the reason written out: *"`--host 0.0.0.0` is intentionally not
   supported yet for safety: it would expose remote code execution to the network"*
   (`packages/bundle/web-app/src/startup.ts:69-71`).
2. **`Host`** must be present and must be `127.0.0.1:PORT`, `localhost:PORT`, or `[::1]:PORT`
   for this listener's actual bound port. Missing, unparsable, or anything else → refuse. This
   is the DNS-rebinding gate and it is unconditional. deepseek's Host fence is likewise the
   first and only unconditional check (`api-request-trust.ts:104-108`); hermes re-implements it
   on the WebSocket path with the reason stated — *"FastAPI HTTP middleware does not run for
   WebSocket routes, so the DNS-rebinding Host check … must be repeated here before accepting
   the upgrade"* (`web_server.py:15424-15432`).
3. **`Sec-Fetch-Site`**, if present, must not be `cross-site`. deepseek refuses exactly the
   literal `cross-site` and passes the rest (`api-request-trust.ts:111`).
4. **`Origin`**, if present, must equal `http://` + the accepted `Host`, or the single
   `--dev-origin` value if one was named (§7.5). If absent, pass — a non-browser client (the
   TUI, `curl`) sends none, and a browser cannot suppress it on a WebSocket upgrade. deepseek
   makes the same call and documents why absence is safe: *"the Host fence above already bound
   the request"* (`api-request-trust.ts:116-122`).

codex takes the maximal position — **any** request carrying an `Origin` header is `403`, health
probes included (`app-server/README.md:31-35`, `websocket.rs:89-103, 152`) — which is coherent
because no browser is ever meant to reach it. We cannot: the browser *is* the client.

### 5.5 Failure responses

| Condition | Response |
|---|---|
| Fence failure (Host/Origin/Sec-Fetch-Site) | `403 Forbidden`, `Connection: close`, `Content-Type: text/plain`, body `forbidden`. No detail about which check failed. Byte-for-byte deepseek's answer (`connection/src/index.ts:165-169`, and the hand-written upgrade rejection at `websocket-downlink.ts:144-153`). |
| Missing or wrong secret on `/rpc` | `403 Forbidden`, same body. **Not `401`** — `401` invites the browser's native credential dialog, which cannot supply this credential and which the user cannot dismiss usefully. opencode returns `401` + `WWW-Authenticate: Basic realm="Secure Area"` (`authorization.ts:13-14, 48-51`) because its scheme *is* HTTP Basic; ours is not. |
| ~~Busy (§2.3)~~ | ~~`101`, then `Close(1013, …)`~~ |
| Head too large / malformed / timeout | `431` / `400` / silent close |

> **Amended 2026-08-27 (protocol-amendments-gui-plan.md Task 4).** The struck row is gone: Task
> 4 deleted the busy-connection refusal (§2.2's, §2.3's amendments). A second connection is no
> longer refused at admission — it receives `101` like the first, per §2.3's amendment above.

Every rejection is counted and logged to the daemon log with the peer port, the failed check,
and no header values. openclaw audit-logs its rejections the same way; hermes logs the reason
code (`web_server.py:15513-15519`). A rejection you cannot see is a rejection you cannot debug.

### 5.6 How the browser learns the secret

`hephaestus gui` (§8.2) prints and opens:

```
http://127.0.0.1:53411/#k=<64 hex>
```

The fragment is never sent to the server, never appears in an access log, and is not included in
a `Referer`. The page reads `location.hash`, keeps the value in memory, and clears the hash with
`history.replaceState` before doing anything else.

This is openclaw's mechanism, named: its loopback browser handoff puts the bootstrap token in
`${httpUrl}#bootstrapToken=…` precisely so it never reaches the server or the logs
(`src/commands/control-ui-handoff.ts:143-160`). It is strictly better than the `?token=` variant
both opencode and jcode shipped and then had to mitigate (§5.3).

Consequences, recorded:

- **A bookmark breaks across a daemon restart**, because the secret is per-boot (§5.2). The page
  loaded with no usable `#k=` renders a "run `hephaestus gui`" screen rather than an error — the
  assets are unauthenticated, so it *can* render something.
- **The URL is printed to the terminal**, so the secret is in shell scrollback. Acceptable for a
  single-operator local tool (design.md 1.3) and the same exposure opencode and openclaw accept.
  `--no-open` prints it too; there is no mode that hides it, because a client that cannot be
  told the secret cannot connect.
- **The fragment does not survive a page reload the user types themselves.** The page holds the
  secret in memory only — `web-client.md` §2.3 forbids web storage for a credential, and
  `sessionStorage` is readable by any script on the origin for the tab's lifetime, including a
  future defect in our own bundle. A reload therefore lands on the "run `hephaestus gui`"
  screen above, which the unauthenticated assets can always render. The cost is one extra
  command after a manual reload; the benefit is that the credential has no persistence surface
  at all.

  *(Amended 2026-08-30, web-client-plan.md Amendment 1. This consequence read "the page therefore
  keeps the secret in `sessionStorage` for the tab's lifetime," which contradicted
  `web-client.md` §2.3's rule against web storage — and this section had already delegated the
  decision to that spec. The stricter rule wins; the same amendment landed in `web-client.md`
  §2.3 as a ruling, and `web/src/runtime/secret.ts` implements it with a test asserting neither
  storage API is ever written.)*
- **A printed URL clicked from webmail or a chat app arrives as a cross-site top-level
  navigation**, which sends `Sec-Fetch-Site: cross-site` and gets `403` with no explanation
  (§5.4 point 3, §5.5) — the same URL typed into the address bar or opened via `open`/`xdg-open`
  sends `none` and works. Correct per §5.4 point 3's own reasoning (a cross-site navigation is
  exactly the shape the fence exists to refuse), and, of everything in this section, the most
  likely surprise a real user hits (S7, review 2026-08-23).

### 5.7 What deferring Ed25519 device pairing costs

gui.md §6.1 defers openclaw's device pairing to the day remote lands. The bill, so the deferral
is priced rather than waved:

| Capability | With Ed25519 pairing | With a shared per-boot secret |
|---|---|---|
| Per-client revocation | revoke one device, others unaffected (`src/infra/device-pairing.ts:1860`, `:1452`) | rotating means restarting the daemon, which disconnects everyone |
| Attribution | every connection carries a stable `deviceId = sha256(pubkey)` with `lastSeenAtMs` (`device-pairing.ts:1694-1697`) | all clients are indistinguishable — so gui.md §5.3's "first answer wins" on a broadcast approval has **no record of who answered**, which is a real audit gap the moment stage 2 lands |
| Per-device authority | roles and scope baselines fixed at approval, issuance cannot exceed them (`device-pairing.ts:1676-1690`) | one secret, one authority level: full |
| Secret in transit | a signature over a server nonce and timestamp; the key never crosses the wire (`packages/gateway-client/src/device-auth.ts:45-64`) | the bearer secret crosses on every connect and lands in a terminal (§5.6) |
| Explicit human consent | a pending request with owner approval and a TTL (`device-pairing.ts:908-971`) | possession is consent |
| Blast radius of a leak | one-time bootstrap token, bound to the first identity that redeems it, profile-limited, auto-downgraded over plaintext (`device-bootstrap.ts:491-575`, `src/pairing/setup-code.ts:538-547`) | full access until the daemon restarts |

The price of *adopting* it, so the trade is symmetric: openclaw's pairing state machine is ~1900
lines, its bootstrap-token lifecycle ~500 more, plus a versioned byte-exact signing payload, a UI
approval surface, and a secure-context requirement that makes plain-HTTP non-loopback access
impossible by construction. For a loopback listener whose only two clients are ours, that is the
wrong purchase — and the row that will hurt first is **attribution**, not revocation.

---

## 6. The registry

gui.md §3.2 rules one daemon per project directory; gui.md Q2 leaves the file unowned. It is
owned here.

### 6.1 Location and naming

```
$HEPH_STATE_DIR (default ~/.hephaestus)
├── daemons/
│   ├── -Users-alice-src-hephaestus-c40097763442795b.json   ← one file per project directory
│   ├── -Users-alice-src-hephaestus-c40097763442795b.log    ← that daemon's stderr
│   └── -Users-alice-src-other-<16 hex>.json
└── projects/                                               ← state-dir.md §4: the same 0700 rule
    └── -Users-alice-src-hephaestus-c40097763442795b/       ← the same key names that folder's state
        ├── hephaestus.db                                   ← its event log (plus -wal/-shm)
        └── evicted/                                        ← full bodies of oversized tool outputs
```

> **Ruling: one file per project directory, named by the canonicalized absolute path with every
> `/` replaced by `-`. The record also carries the canonical path, and a reader that finds a
> mismatch treats the entry as foreign, not stale.**

> **Superseded in part 2026-10-02 (state-dir.md §2-§3).** The ruling above is kept as written.
> Its *naming* half is replaced; its *identity* half stands.
>
> - **The key gains a hash and a cap.** It is now the flattened path (the *slug*), cut to its
>   last 96 bytes (`KEY_SLUG_MAX_BYTES`, §11) when longer, the cut moved forward to a UTF-8
>   character boundary, then `-` and the 64-bit FNV-1a hash of the canonical path as 16
>   lowercase hex digits: `/Users/alice/src/hephaestus` is
>   `-Users-alice-src-hephaestus-c40097763442795b`. Up to 96 bytes the slug is the old key, so
>   the new name is the old name plus `-<16 hex>`. The golden vectors are pinned in
>   `registry.rs`.
> - **"Named by the path, not a hash" is replaced, and both of its reasons are answered.** *"A
>   hash needs a hash crate"*: FNV-1a is about ten lines of `std` arithmetic, so there is no
>   crate and no `check_boundaries.py` edit. *"Makes the directory unreadable"*: the readable
>   slug is still the front of every name, so `ls daemons/` reads as it always did. The same key
>   now also names `projects/<key>/` (state-dir.md §3), which is why it lives in one function.
> - **The record's own `cwd` remains the identity.** The other half of the ruling stands
>   unchanged: the record stores the canonical path and §6.4 compares it. `Discovery::Foreign`
>   is still the defence against a hand-planted or hash-colliding file, and `DaemonRecord` is
>   byte-for-byte unchanged: only the file name moved. This resolves [Q11](#16-open-questions).

- **Per project, not one shared file.** jcode keeps a single `~/.jcode/servers.json` and pays
  for it: `ServerRegistry::save` is a read-modify-write with `fs::write` — no temp file, no
  rename, no lock (`crates/jcode-base/src/registry.rs:70-95`) — so two daemons registering
  concurrently are last-writer-wins, and a torn read is swallowed by
  `ServerRegistry::load().await.unwrap_or_default()` (`crates/jcode-app-core/src/server.rs:
  1829-1831`), silently discarding every other server's entry. One file per project makes the
  publish an *exclusive create* (§6.3) instead of a merge.
- **Named by the path, not a hash.** A hash needs a hash crate and makes the directory
  unreadable; the flattened path is greppable and needs nothing. It is the same scheme Claude
  Code uses for its own per-project state directories. It is ambiguous in principle — a path
  containing `-` can collide with one containing `/` — which is why the record stores the
  canonical path and §6.4 compares it.
- **`$HEPH_STATE_DIR`**, not `$XDG_STATE_HOME`, because the tests need an override that does not
  fight the ambient environment and because macOS (the primary dev host) has no XDG convention.
  jcode's `$JCODE_HOME` (`crates/jcode-storage/src/lib.rs:150-157`) and opencode's per-candidate
  `XDG_STATE_HOME` probing (`packages/desktop/src/main/background-cli.ts:27-35`) are the two
  shapes; the single-variable one is smaller and is all the tests need.

### 6.2 The record

```rust
/// One running daemon. Field order is serialization order — a derived struct, never a map
/// (the determinism rule). Every field is required; a record missing one does not decode,
/// which is how a half-written or foreign file fails loudly instead of half-working.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonRecord {
    /// The canonicalized project directory. Compared against the caller's own cwd on read
    /// (§6.4) — the file NAME is a convenience, this is the identity.
    pub cwd: String,
    /// Absolute path of the database this daemon opened. A second `--db` for the same cwd is
    /// a different daemon and is refused (§6.5), not silently attached to.
    pub db: String,
    /// `ws://127.0.0.1:PORT` — the bound port, resolved after `:0`.
    pub endpoint: String,
    /// 64 lowercase hex characters (§5.2). This is why the file is 0600.
    pub secret: String,
    /// Recorded for humans and for `hephaestus daemons`. NOT used for liveness (§6.4).
    pub pid: u32,
    pub started_at: u64,
    /// `protocol::PROTOCOL_VERSION` and `events::SCHEMA_VERSION` at start, so a client can
    /// refuse a daemon it cannot speak to BEFORE opening a socket.
    pub protocol_version: u32,
    pub schema_version: u32,
    pub server_version: String,
}
```

> **`Debug` is hand-written, not derived (Amendment A20).** A derived `Debug` would print
> `secret` — a 64-character bearer credential — in full, which is exactly the leak Global
> Constraint 6 makes `auth::Secret` structurally incapable of; `Secret::to_registry_hex`
> converts that protection into a plain `String` so the record can be written to disk as JSON
> at all, and nothing else in the type system re-closes the leak unless this hand-written `impl`
> does. The rule extends to every type that transports the record's raw bytes: `Discovery::
> Stale`'s `raw: Vec<u8>` and `RegistryError::Corrupt`'s `raw: Vec<u8>` both carry the exact
> file bytes, plaintext secret included, and both also hand-write `Debug` (printing only
> `raw`'s length) for the same reason.

jcode's equivalent has ten fields and none of them is a cwd — it is keyed by a random server
name (`registry.rs:98-100`) with the working directory being a per-client subscribe parameter.
That is the right shape for a machine-wide daemon and the wrong one for gui.md §3.2's
per-project ruling. jcode's `sessions: Vec<String>` field is also instructive: it is always
written empty and its mutators have no callers outside the module
(`crates/jcode-app-core/src/server.rs:831`, `registry.rs:173-186`) — a field that exists because
it seemed useful. Every field above has a named reader.

### 6.3 Publishing — exclusive, atomic, `0600`

```
daemons/                       mkdir with mode 0700, then verify (§6.7)
  <key>.json.tmp.<pid>         create with OpenOptions::mode(0o600), write, sync_all, close
  hard_link(tmp, <key>.json)   ← the exclusive publish
  remove_file(tmp)
```

`std::fs::hard_link` fails with `EEXIST` if the destination exists, and does so **atomically** on
POSIX. That single call is the whole mutual exclusion: it is the create-exclusive and the
publish-atomic in one, with no lock file to leak and no window in which a partial record is
visible. `rename` would be wrong here — it silently overwrites, which is exactly the property we
need it not to have.

Mode `0600` comes from `OpenOptions::mode()` **at create time**, not `chmod` afterwards. jcode
does it the other way: `fs::write` (creating at `0666 & ~umask`, typically `0644`) followed by
`set_permissions_owner_only` (`registry.rs:86-87`, `crates/jcode-core/src/fs.rs:7-18`), leaving a
window in which the file — which in our case holds a secret, and in jcode's does not — is
world-readable. opencode gets this right for both its password file and its registration
(`packages/cli/src/services/daemon.ts:51-54`, `:164-186`): `mode: 0o600` on the temp write, then
rename.

Removal on shutdown is **compare-and-delete**: re-read the file and confirm its bytes are
**exactly** the ones we published, then unlink (Amendment A22 — this section previously said
"confirm it decodes to a record whose `pid` and `started_at` match ours"; the implementation
compares raw bytes instead, which is strictly *stronger*: two daemons whose `pid` was reused
and which happened to start in the same recorded instant would satisfy a `pid`+`started_at`
check, but satisfying a byte-exact one additionally requires their `secret` — a fresh random 32
bytes per daemon — to also collide, which does not happen). A daemon must never delete a
successor's entry.

> **Amendment A33 (adversarial review 2026-08-24, confirmed by execution; applied
> 2026-08-25).** The compare-and-delete is **RAII**, not a step on one code path:
> `impl Drop for Listener` (`crates/gateway/src/lib.rs`) delegates to the same
> `Listener::shutdown_idle` §6.6's idle path calls, guarded by a `registry_removed: bool` so it
> runs at most once per `Listener`. Without it, a failure *between* step 3's publish and `run`
> ever being called orphaned the record forever, secret included: step 3 mandates
> publish-before-`open_store` (that ordering is not negotiable), and `open_store`,
> `load_config` and the ready line all happen after `Listener::bind` returns and before
> `Listener::run` starts. Proven live — `--db` pointing at a directory makes `open_store` fail,
> the process exits `1` with the record still on disk, and every later `hephaestus serve
> --listen` for that cwd exits `44` (`EXIT_DAEMON_EXISTS`) in silence, forever, because
> `hard_link` keys on `cwd` alone and never checks whether anything is listening. §6.5's
> client-side `Stale` recovery would eventually clear it, but nothing calls that yet (plan Task
> 15). `Drop::drop` never panics: logged, best-effort, the same treatment `shutdown_idle`
> already gives a `RegistryError`.

opencode reaches for a heavier version of the same worry — its registration writer
SIGTERMs *itself* every 10 s if another process has overwritten the file (`daemon.ts:164-186`) —
which is only necessary because its publish is not exclusive. Ours is.

### 6.4 Discovery, the probe, and staleness

> **`discover`'s real signature (Amendment A21):** `pub fn discover(root: &Path, cwd: &str, db:
> &str) -> Result<Discovery, RegistryError>`. This section previously showed only the
> `Discovery` type, as if `discover` returned it bare; every fallible registry operation
> (`publish`, `discover`, `remove_if_unchanged`) in fact funnels into one shared
> `RegistryError` (§6.7's "any failure is a hard error naming the path", not split per
> function), so a caller matches on `Result<Discovery, RegistryError>`, not `Discovery` alone
> — see §6.5's corrected client-loop pseudocode for the `Err` arm this forces.

```rust
pub enum Discovery {
    /// A record whose probe succeeded. Attach.
    Live(DaemonRecord),
    /// No entry.
    Absent,
    /// An entry that failed its probe. Carries the exact bytes read, so the caller can
    /// compare-and-delete without a second race (§6.5).
    Stale { record: DaemonRecord, raw: Vec<u8> },
    /// An entry whose `cwd` is not ours (a hand-planted file or a key-hash collision — §6.1 as
    /// amended 2026-10-02; the flattened-path collision no longer happens by itself) or whose
    /// `db` differs. NOT stale — refuse, name both paths, and change nothing.
    Foreign(DaemonRecord),
}
```

> **Amended 2026-10-02 (state-dir.md §3.3, the state-dir fix batch).** `Foreign` now means a
> record whose `cwd` is **not ours** — never probed, the defence against a hand-planted or
> hash-colliding file, unchanged — or a **live** record for our `cwd` on another `db`: this
> folder's own daemon, on a second database, which nothing may be started beside. A **dead**
> record for our `cwd` is `Stale` **whatever its `db`**. `discover` runs the same auth-gated probe
> (below) on any record that names our folder, so the doc comment on `Foreign` above ("… or whose
> `db` differs") describes a live daemon only.
>
> As first written, `discover` compared `db` before it probed, so a dead default daemon's record
> blocked `gui --db ./hephaestus.db` — the command state-dir.md §6's notice recommends — until
> something else removed it, and the refusal told the user to stop a pid that no longer existed.
> Found hands-on on 2026-10-02 (the sequence is in state-dir.md §3.3). §6.5's client loop is
> unchanged: `Stale { raw }` → `remove_if_unchanged` → retry already handles it.

The probe is `GET /healthz` with the record's secret in an `Authorization: Bearer` header —
plain HTTP, no upgrade, bounded by `PROBE_TIMEOUT`. It is live iff the response is `200`, the
body decodes, `product == "hephaestus"`, and `cwd` matches the record's. Anything else —
connection refused, timeout, non-200, a body from some unrelated program that grabbed the port —
is `Stale`.

> **Ruling: liveness is connect-and-probe, never a PID check.**

`kill(pid, 0)` needs `libc`, `/proc` is Linux-only, and neither answers the question that
matters. A recycled PID reads as alive; a live PID on a wedged process reads as healthy. jcode
uses `libc::kill(pid, 0)` for registry cleanup (`crates/jcode-base/src/platform.rs:249-276`) but
does **not** use the registry at all on its launch path — that one connects and pings within
50 ms (`crates/jcode-app-core/src/server/socket.rs:348-359`). opencode says why in a comment:
*"A stale registration may point at a PID that has since been reused by another process. Only
signal the PID after authenticating the server"* (`packages/cli/src/services/daemon.ts:157-158`).
codex's `daemon version` probe is the same shape — connect, `initialize`, read the version out
of the response, all inside a 2 s budget (`app-server-daemon/src/client.rs:34-61`, `:25`).

The probe being **auth-gated** is what makes it safe on a recycled port: an unrelated program
that inherited port 53411 cannot answer a request whose header it cannot validate, so it fails
the probe and the entry reads `Stale`. An unauthenticated probe would have to distinguish "our
daemon" from "something that returns 200 for everything" by body inspection alone.

### 6.5 The start race

Two `hephaestus` invocations in the same directory at the same instant must produce one daemon.

**Client side (`cli`), bounded, no sleep:**

```
for attempt in 0..DISCOVERY_ATTEMPTS:
    match registry.discover(cwd, db):                                  # Result<Discovery, RegistryError>
        Ok(Live(r))             -> attach(r); return
        Ok(Foreign(r))          -> error naming both cwds; return       # never overwrite
        Ok(Stale { record, raw }) -> registry.remove_if_unchanged(&raw)?; continue
        Ok(Absent)              -> spawn a daemon (§8.5) and block on its ready line:
                                     Ok(endpoint)   -> re-read the registry; attach
                                     LostRace       -> continue         # someone else won
                                     Died(log_tail) -> error with the tail; return
        Err(RegistryError::Corrupt { raw, .. }) -> registry.remove_if_unchanged(&raw)?; continue  # identical to Stale
        Err(other)              -> error with `other`; return           # every other RegistryError is fatal
error: "could not reach or start a daemon for <cwd> after N attempts"
```

> **Amended 2026-10-02 (state-dir.md §3.3).** `Foreign` is narrower than this sketch reads, and
> `Stale` wider: a record for our `cwd` on another `db` reaches the `Foreign` arm only when its
> daemon is alive, and a dead one is a `Stale`, removed and retried like any other. The loop itself
> is unchanged. See §6.4's amendment.

**Amendment A21:** the `Err` arm above did not exist before this pass. `discover` returns
`Result<Discovery, RegistryError>` (§6.4), and this loop's own pseudocode omitted `Result`
entirely, so a caller following it literally would have no case for "the record's bytes exist
but do not decode as a `DaemonRecord`" — truncated, hand-edited, or corrupted (`RegistryError::
Corrupt`) — nor for a `daemons/` directory that fails §6.7's permission verification, nor for a
record with looser-than-`0600` permissions. `Corrupt` is treated exactly like `Stale`: it
carries the same raw bytes a `Stale` record does, for the same reason (so `remove_if_unchanged`
can compare-and-delete without a second race), and a corrupt file left in place would wedge the
project's registry permanently, blocking every future `hard_link` publish at that key. Every
other `RegistryError` — `Directory`, `LoosePermissions`, `NotARegularFile`, `Io` (the shapes
`discover` can actually produce; `Taken` and `Changed` are `publish`'s and
`remove_if_unchanged`'s own) — is fatal: propagate immediately, matching §6.7's "refused, not
repaired" ruling for permission problems rather than silently retrying past them.

**Daemon side, in this order:**

1. Bind `127.0.0.1:PORT` (or `:0` and resolve).
2. Mint the secret.
3. `hard_link`-publish the record (§6.3). `EEXIST` → **exit immediately with
   `EXIT_DAEMON_EXISTS`, before opening the store.** This is the mutual exclusion: the loser
   never opens SQLite, so two writers never exist even transiently.
4. Open the `SessionStore`; build the `Server`.
5. Start the accept thread.
6. Print exactly one line to stdout: `hephaestus-daemon ready ws://127.0.0.1:PORT`.

> **Amendment A2 (applied 2026-08-25).** *Steps 5 and 6 may be inverted by the caller: `cli`
> prints the ready line after `Listener::bind` returns and before `Listener::run` starts the
> accept thread. This is equivalent because `TcpListener::bind` already accepts connections
> into the kernel's listen backlog — a client that connects between the two waits in the
> backlog rather than being refused — and it is what lets `run` keep a blocking signature with
> no readiness callback.* This is what shipped: `Listener::bind` performs steps 1–3 and exposes
> the resolved endpoint (`Listener::local_addr`), the caller performs step 4 and prints step
> 6's line, and `Listener::run` starts step 5's accept thread and then becomes the dispatch
> thread. Without the inversion the spec's literal order is unimplementable: `run` blocks, so a
> caller cannot print between steps 5 and 6 without a readiness callback this design does not
> have.

The parent's `read_line` on the child's piped stdout is the readiness signal: no polling, no
sleep, and an EOF-without-ready is an unambiguous failure it can report with the log tail. jcode
achieves the same determinism with an anonymous pipe whose fd is passed through
`JCODE_READY_FD`, awaiting one byte `b"R"` (`socket.rs:227-324`, `:436-454`) — a better fit for
its double-purposed stdout, and the same idea. codex instead polls its probe every 50 ms for
10 s (`app-server-daemon/src/lib.rs:451-467`), which works and is a sleep we do not need.

The one thing the parent must not do after reading the ready line is keep the pipe open with
nobody draining it: the daemon therefore **never writes to stdout again**. Everything else goes
to `daemons/<key>.log`, which is the child's stderr (§8.5). jcode hit the mirror-image problem
and solved it by draining the child's stderr into `io::sink()` forever so "later reloads cannot
die on SIGPIPE" (`socket.rs:313-321`); one line and then silence is cheaper.

`DISCOVERY_ATTEMPTS` bounds the loop; a lost `hard_link` race consumes one attempt and the next
one finds `Live`. Compare jcode, which recognizes its own loser by **string-matching the child's
error message** (`server_start_matches_existing_server`, `socket.rs:380-434`) — a distinct exit
code costs nothing and cannot drift.

### 6.6 Idle shutdown

> **Ruling: the daemon exits when it has had no admitted connection AND no running turn for
> `IDLE_SHUTDOWN`. Shutdown is a clean return from `Listener::run` — the registry entry is
> compare-and-deleted, the store is dropped, the process exits `0`. `--idle-shutdown off`
> disables it; `--idle-shutdown SECONDS` overrides it.**
>
> **Amendment A33 (applied 2026-08-25):** the compare-and-delete is not exclusive to this
> path. `Listener::shutdown_idle` is idempotent behind a `registry_removed` flag and is called
> both from `run`'s idle branch and from `impl Drop for Listener`, so an early return between
> `bind` and `run` — or an `Err` from `run`, or a panic unwinding through a caller — unpublishes
> the record too (§6.3).
>
> **Amendment A35 (raised, not resolved — adversarial review 2026-08-24, confirmed by
> execution; recorded 2026-08-25):** this ruling says what `run` returning *means* and is silent
> on what a client observes *after* it returns but before the process exits. The window is real
> and this design has no clean way to close it — see [Q9](#16-open-questions).

The clock is driven by the dispatch thread's `admitted_rx.recv_timeout(IDLE_TICK)` — the same
mechanism the TUI uses to mint `AppEvent::Tick` without a third thread (tui-crate.md §3.3), and
not a sleep.

Provenance and the two failure modes it steers between:

- **jcode: 5 minutes, and it kills in-flight work.** `IDLE_TIMEOUT_SECS = 300`
  (`crates/jcode-app-core/src/server.rs:637`), a 10 s monitor tick (`:1783`), reset by
  **connections, not requests** (`:1811-1817`) — and the shutdown is
  `std::process::exit(EXIT_IDLE_TIMEOUT)` from the monitor tick (`:1807-1808`), with no drain and
  no check for running work. Because jcode's agent turns run inside the daemon and headless
  sessions hold no socket, **a headless session mid-turn with no attached client is terminated at
  five minutes.** We take the number and refuse the mechanism: "no turn running" is part of the
  idle predicate, and the exit is a return, not a `process::exit`.
- **codex: no idle shutdown at all.** Stop is explicit — SIGTERM, 60 s grace, SIGKILL, 70 s hard
  (`app-server-daemon/src/backend/pid.rs:22-24, 240-285`). Coherent for a daemon a human
  installs; wrong for one that a bare `hephaestus` starts implicitly, because then nothing ever
  cleans up.

jcode also records the shape of the escape hatch we need: its *temporary* server honours
`JCODE_TEMP_SERVER_IDLE_SECS` (`crates/jcode-app-core/src/server/lifecycle.rs:10, 54-58`) while
its shared daemon's 300 s is a hard-coded `const` with no override at all. `--idle-shutdown` is
one flag and closes that gap before it opens.

### 6.7 Permissions on the state directory

The registry holds secrets, so the *directory* is part of the boundary. On open:

- `daemons/` is created with mode `0700` and, if it already exists, is **verified**: not a
  symlink, owned by the current uid, and not group- or other-writable. Any failure is a hard
  error naming the path and the offending bit.
- Records are created `0600` (§6.3) and are re-checked on read; a record with looser bits is
  refused, not repaired, because a file someone else could have written is a file someone else
  may have written.

`projects/` (state-dir.md §4) gets this treatment verbatim.

Provenance: OpenSSH's `StrictModes`, which refuses to use `~/.ssh` when the mode is too
permissive rather than fixing it. codex applies the same discipline to its socket directory —
`prepare_private_socket_directory` at mode `0700`, and it requires the parent to be a directory
owned by the current uid (`codex-rs/uds/src/lib.rs:100, 133`;
`tui/src/ide_context/ipc.rs:531-545`). jcode hardens only its *fallback* runtime directory and
returns `$XDG_RUNTIME_DIR`/`$TMPDIR` unchecked (`crates/jcode-storage/src/lib.rs:97-148`) — the
gap worth not inheriting.

---

## 7. Static assets

### 7.1 Embedding

> **Ruling: a std-only `build.rs` walks `web/dist` in sorted order and emits a
> `&'static [Asset]` slice of `include_bytes!` entries. Lookup is a binary search over that
> slice — a sorted slice, never a `HashMap` (the determinism rule).**

```rust
pub struct Asset { pub path: &'static str, pub mime: &'static str, pub bytes: &'static [u8] }
pub static ASSETS: &[Asset] = &[ /* generated, sorted by path */ ];
```

`build.rs` emits `cargo:rerun-if-changed=` for `web/dist` and for the directory's entries, and
resolves the root as `$HEPH_WEB_DIST` or `$CARGO_MANIFEST_DIR/../../web/dist`.

| Option | Verdict |
|---|---|
| `include_dir` / `rust-embed` | **Rejected.** A proc-macro dependency in `[build-dependencies]`, which `check_boundaries.py` folds into `shipped_deps` and would therefore have to be declared and defended — for a 40-line build script. |
| Read `web/dist` from disk at runtime | **Rejected as the default.** openclaw does this and pays for it with a nine-candidate resolution ladder covering `.app` bundles, symlinked global installs, and Bun wrappers (`src/infra/control-ui-assets.ts:205-236`), plus an eight-level package.json walk as a last resort (`:100-118`). gui.md §2.4's "one artifact" is exactly the property that ladder is missing. Kept as an opt-in for development (§7.5). |
| **`build.rs` + `include_bytes!`** | **Chosen.** No dependency, one artifact, and the file map is a compile-time constant. opencode does the moral equivalent — a generated `opencode-web-ui.gen.ts` of Bun `type: "file"` imports built by `createEmbeddedWebUIBundle()` (`packages/opencode/script/build.ts:26-48`) — and it is a *file map*, not base64, for the same reason: the encoding is the build system's job, not the source's. |

**A missing `web/dist` is not a build failure.** The table is empty, the binary builds, and
`GET /` answers `503` with a plain-text body naming the build command. This is load-bearing:
`cargo test --workspace` is the gate (CLAUDE.md), and no other crate requires Node.

> **Amendment A36 (adversarial review 2026-08-24, proven live; applied 2026-08-25).** The
> requirement is **two-way**, and stating only half of it let the suite drift. A missing bundle
> must be *tolerated*; it must not be *required*. Three tests asserted `503` with no explicit
> empty-table precondition of their own and passed only because this checkout happens to have
> no `web/dist` — pointing `HEPH_WEB_DIST` at a populated fixture and re-running `build.rs`
> turned `GET /` into `200` and failed all three. `cargo test --workspace` and a Node build
> could therefore never both be green on the same tree. **Every test that asserts an
> empty-bundle status code must construct that emptiness itself**, using the seams §7.5 and
> §7.1 already provide — an explicit empty table passed to `assets::serve_from`, or an
> explicitly empty `--assets DIR` — never the ambient filesystem. See §13.2's test 3. opencode
ships the same opt-out (`--skip-embed-web-ui`, `build.ts:24, 50`); deepseek takes the other side
and fails loudly at composition time — *"web-app: frontend dist not built; run pnpm run build
from the repository root first"* (`packages/bundle/web-app/src/index.ts:122`) — which is right
for a distribution and wrong for a test gate.

### 7.2 Status codes

| Case | Code | Provenance |
|---|---|---|
| Hit | `200` + MIME | |
| `HEAD` on a hit | `200`, `Content-Length`, no body | openclaw handles HEAD distinctly (`src/gateway/control-ui-static.ts:239-250`) |
| Non-`GET`/`HEAD` | `405`, `Allow: GET, HEAD` | deepseek (`frontend-static/src/index.ts:101-105`) |
| Path traversal (`..`, absolute, or a decoded segment escaping the root) | `403` | deepseek (`frontend-static/src/index.ts:64-68`) |
| Miss, path **has** an extension in the static-asset set | `404` | openclaw (§7.3) |
| Miss, path has no extension or an unlisted one | `200` + `index.html` | §7.3 |
| No embedded bundle at all | `503` + build instructions | §7.1 |

Traversal cannot escape anything — the lookup key is a slice index, not a path join, so there is
no filesystem to escape (opencode gets the same property from an object-key lookup,
`packages/opencode/src/server/shared/ui.ts:69`). It is still refused with `403` rather than
falling through to `404`, because a request containing `..` is a request that means something,
and answering it with "not found" hides an attempt.

### 7.3 SPA fallback, extension-gated

> **Ruling: a miss on a path whose extension is in the static-asset set is `404`. A miss on
> anything else is `200 index.html`.**

Static-asset extensions: `.js .mjs .css .json .map .svg .png .jpg .jpeg .gif .webp .avif .ico
.txt .wasm .woff .woff2 .webmanifest`. `.html` is **deliberately excluded** so a client-side
route ending in `.html` still resolves.

deepseek takes the blanket form — every miss becomes `index.html` with `200`
(`frontend-static/src/index.ts:78-85`, comment "Miss (ENOENT/EISDIR) falls back to index.html
with 200 (SPA routing)") — as does opencode (`ui.ts:69`). The failure mode is familiar and bad: a
`<script src>` that 404s in the network tab is a one-line fix, while a `<script src>` that
*succeeds* with HTML surfaces as `Uncaught SyntaxError: Unexpected token '<'` inside the bundle,
pointing at nothing. openclaw is the harness that split it —
`CONTROL_UI_STATIC_ASSET_EXTENSIONS` gates the fallback and a listed extension gets `404`
(`src/gateway/control-ui.ts:1284-1291`, `control-ui-static.ts:164-178`), with `.html` excluded
for exactly the reason above (`control-ui-static.ts:161-163`) — and it is the one to copy.

### 7.4 Caching

`Cache-Control: public, max-age=31536000, immutable` for anything under `/assets/` (Vite's
content-hashed output); `Cache-Control: no-cache` for everything else, `index.html` included. No
`ETag`, no `Last-Modified`, no conditional requests, no compression.

openclaw draws the line in the same place and states the rule that justifies it: immutable
caching is only safe for a root whose naming *is* our contract, so a configured (i.e. `--assets
DIR`) root never gets it (`control-ui-static.ts:224-232`, `:1228`). deepseek sets no caching
headers at all and lists it as a known limitation (`packages/host/frontend-static/README.md:19`).
Compression and `ETag` are deferred: the bundle is served over loopback, where the transfer is
memory bandwidth, and openclaw's build-time `.br`/`.gz` sidecars with RFC-9110 q-value
negotiation and a bounded single-flight compression cache (`control-ui-static.ts:186-198,
243-268, 285-309`) is a subsystem, not a header.

### 7.5 Development

Two flags, both explicit, because the safe configuration must be the one you get by typing
nothing.

- **`--assets DIR`** serves from a directory instead of the embedded table, so a Vite rebuild
  is visible without a `cargo build`. Same routing, same status codes — structurally, not just
  by intent: both sources are served by the same `assets::serve_from` (`Asset` carries a
  lifetime parameter for exactly this, `gateway-crate-plan.md` Amendment A27) — plus a real
  traversal check (`..` is now dangerous, the same `is_path_traversal` the embedded path uses)
  and no immutable caching (§7.4).
- **`--dev-origin URL`** adds exactly one additional accepted `Origin` to the §5.4 fence, for
  running Vite's own dev server on its own port. One value, not a list; no wildcard; no
  `Access-Control-Allow-Origin` is ever emitted, because the WebSocket fence is an
  `Origin`-allowlist and not CORS.

The alternative — Vite's `server.proxy` forwarding `/rpc` to the daemon so the browser's origin
is Vite's — is **rejected as the documented path**: it works only if the proxy's `changeOrigin`
and `Origin`-forwarding behaviour happen to line up with the fence, which makes the security
property depend on a third party's default. An explicit flag makes the widening a thing someone
typed.

**Which of the two flags the web client actually uses, settled 2026-08-30 (web-client-plan.md
Amendment 2).** `--assets DIR` is **the documented dev path**, and `web-client.md` §2.3 now agrees
in its own words. `--dev-origin URL` alone does **not** work for that client: it has the browser
talk to the daemon on a *different* port from the page's own, which breaks web-client.md §2.3
item 2's rule that the socket URL is derived from `document.location` alone — a rule this spec
depends on too, since it is what makes the fence's job a fixed one. `--assets DIR` preserves the
derivation exactly: same origin, same routing, same `assets::serve_from`, no fence widening, at
the cost of a `vite build` instead of HMR. `vite dev` with a `/rpc` proxy stays available as a
convenience for HMR and is **not** the path anything is tested against — web-client.md §10.2's
Playwright suite runs the *embedded* bundle, so nothing regressed when this was settled.
`crates/gateway/examples/scripted_daemon.rs` accepts `--assets DIR` for the same reason.

The cost, recorded: `--dev-origin` in a shell alias is a permanently widened fence on a machine
where nobody remembers it is set. openclaw's answer to the same hazard is to *require*
`gateway.controlUi.allowedOrigins` to be explicit for any non-loopback bind and to seed it with
the loopback entries (`src/config/gateway-control-ui-origins.ts:36-50`), with the only escape
being a flag literally named `dangerouslyAllowHostHeaderOriginFallback` (`:18-20`). If
`--dev-origin` starts appearing in aliases, that naming convention is the fix.

---

## 8. The CLI surface

### 8.1 `hephaestus serve`

```
hephaestus serve [--db PATH] [--config PATH] [--listen ENDPOINT]
                 [--assets DIR] [--dev-origin URL] [--idle-shutdown off|SECONDS]

ENDPOINT := stdio://                 the default — byte-identical to today (§10)
          | ws://IP:PORT             IP must be exactly `127.0.0.1` or `::1` (Amendment A18);
                                      PORT 0 binds an ephemeral port
```

The grammar is codex's, which gui.md §3.1 names: `--listen stdio:// | unix://[PATH] |
ws://IP:PORT | off`, default `stdio://`
(`codex-rs/app-server-transport/src/transport/mod.rs:113-169`, help text at
`codex-rs/cli/src/main.rs:537-538`). We take two of its four values and refuse the other two by
name rather than by "unsupported":

| Value | v1 |
|---|---|
| `stdio://` | served. The default, so `hephaestus serve` is unchanged. |
| `ws://IP:PORT` | served, `IP` must be **exactly** `127.0.0.1` or `::1` (Amendment A18) — narrower than merely "loopback": std's own `is_loopback` also accepts the rest of the IPv4 `127.0.0.0/8` block (e.g. `127.0.0.2`), which `fence::is_accepted_host` has never recognized as an accepted `Host`, so a wider parser would only move that refusal to `Listener::bind`'s worse error message. Like codex, the remainder is parsed as a literal `SocketAddr` — **a hostname is an error**, because a hostname is a thing DNS can move (§5.1) and the fence's whole job is to pin the authority. |
| `unix://[PATH]` | **refused**, with a message saying what it would buy: filesystem permissions are a real trust boundary where a loopback port is not, and the browser cannot use one. It is the natural second listener and it is [Q2](#16-open-questions). |
| `off` | **refused.** codex has it because its listener is a side channel of an interactive session; ours is the entire job of `serve`, so "serve, but do not" is incoherent. |

Errors quote the offending value and list the accepted forms, in codex's style:
`` unsupported --listen URL `ws://example.com:80`; expected `stdio://` or `ws://IP:PORT` with a
loopback IP ``.

**Amendment A23:** for the specific case of a hostname (`ws://localhost:8080`, and the
`ws://example.com:80` example just above), plan Task 10 additionally requires the refusal to
name DNS by name rather than stopping at "unsupported" the way the one-line example above does
— this section never said so. The implemented message extends the codex-style form: `` the part
after `ws://` must be a literal loopback IP and port, not a hostname — a hostname is a thing DNS
can move, and the fence's whole job is pinning the authority to a fixed address ``, folded into
the same `unsupported --listen URL ...; expected ...` sentence. A non-hostname refusal (a
literal address that parses but is not loopback, e.g. `ws://0.0.0.0:8080`) does not name DNS —
there is no DNS involved in rejecting an address that already parsed.

### 8.2 `hephaestus gui`

```
hephaestus gui [--db PATH] [--config PATH] [--no-open]
```

Discover-or-start (§6.5), then print `http://127.0.0.1:PORT/#k=<secret>` and hand it to `open`
(macOS) / `xdg-open` (Linux). `--no-open` prints only. The URL goes to stdout so a failed opener
leaves the user something to paste.

It is a separate verb rather than a flag on `serve` because it does the opposite thing: `serve`
*is* the daemon, `gui` *finds or starts* one and then exits. Conflating them would make
`hephaestus serve --open` mean "become the daemon and also open a browser at yourself", which is
a third behaviour nobody asked for.

> **The stdout contract is exactly one line, and it is a machine interface** (added 2026-08-31,
> `electron-shell-plan.md` Amendment 2). `gui` writes the URL and nothing else to stdout —
> per-attempt discovery diagnostics and every fatal message go to stderr, which `run_gui`'s own
> comment already states as the reason ("so it can never be mistaken for the URL a script
> captures"). `electron-shell.md` §2.1 is the second consumer and reads that line directly, so
> adding a banner, a progress line, or a second line here is a breaking change to a documented
> interface, not a cosmetic one. What is **not** promised, and deliberately: no JSON, no
> `--format` flag, and no second credential channel — `web-client.md` §2.3 item 7's refusal for
> `hephaestus serve` applies here for the same reason.

### 8.3 Bare `hephaestus` — discover-or-start-then-attach

**Status: implemented** (gateway plan Task 18). This is gui.md §8 item 6; specified here because
the gateway's client half exists for it, and because "the TUI becomes a daemon client" is the
change that decided whether the registry design is right — it was: `crates/tui/` needed no
change at all to land this (Task 18's own report is the measurement's record).

`--no-daemon` keeps the pre-Task-18 shape: the TUI over two `std::io::pipe()` pairs with the
server on a spawned thread (`crates/cli/src/main.rs`'s `run_tui`), unchanged. Without it:

```
hephaestus [--db PATH] [--config PATH] [--continue] [--no-daemon]
```

1. Canonicalize cwd; run §6.5's discover-or-start loop.
2. `gateway::connect(endpoint, secret)` returns `(impl BufRead + Send + 'static, impl Write
   + Send)` — the `'static` because `hephaestus_tui::run` moves the read half onto its own
   reader thread (tui-crate.md §2.1), and an owned `WsReader` satisfies it.
3. Hand them to `hephaestus_tui::run` — **which needs no change at all**, because its signature
   is already `run<R: BufRead + Send + 'static, W: Write>(reader, writer, …)`
   (tui-crate.md §2.1). The TUI does not learn that it is talking over a socket.
4. `--no-daemon` keeps today's in-process pipes verbatim — gui.md §3.5's named fallback.

That step 3 costs nothing is the payoff of tui-crate.md §2.1's refusal to depend on `server`,
and it is worth stating as the measurement: if attaching the TUI to the daemon requires a change
inside `crates/tui`, the transport abstraction was wrong somewhere.

| Failure | Behaviour |
|---|---|
| Daemon already running, probe good | attach |
| Registry entry present, probe fails | compare-and-delete, start a fresh one (§6.5) |
| Two invocations racing | the `hard_link` loser exits `EXIT_DAEMON_EXISTS`; its parent re-reads and attaches (§6.5) |
| `Foreign` entry (a record naming another `cwd`; or, amended 2026-10-02, a **live** daemon for this `cwd` on a different `--db` — a dead one is `Stale`, §6.4) | refuse, naming both; change nothing |
| Daemon dies mid-session | the read half EOFs; the TUI's reader thread sends `AppEvent::ServerClosed` and `run` returns, restoring the terminal (tui-crate.md §3.3) — **no automatic reconnect in v1**. gui.md Q3 leaves the browser's reconnect policy unowned; the TUI's is ruled here, and it is "report and exit", the same as a closed pipe today. |
| Protocol/schema version in the record does not match this build | refuse **before** connecting, citing both numbers — the reason the record carries them (§6.2) |

### 8.4 The no-clap ruling, re-examined

cli-crate.md §4 rules it: *"No `clap` — a `match` on `&str` is the whole parser, and a dependency
that generates help text for eleven commands would be larger than the crate."* `main.rs` had
three linear argv scans when this section was written — `db_path`, `config_path`,
`continue_flag` — and a `match` on the first token (`parse_invocation`, whose own doc carries the
typo'd-verb refusal). Plan Task 14 added four more scans of the identical shape: `listen_value`,
`assets_dir`, `dev_origin`, `idle_shutdown_value`. *(Cited by symbol, not by line: this file is
the workspace's most-edited one and every line number this section previously carried — `:94`,
`:116`, `:110`, `:59`, `:49-58` — had drifted by the time Task 17 checked them, 2026-08-25.)*

> **Ruling: respect it. `--listen`, `--assets`, `--dev-origin` and `--idle-shutdown` are four
> more `--flag VALUE` scans of the same shape; `gui` is one more match arm. No parser, no clap.**

The rule was about *grammar*, not about flag count: a linear scan for `--name VALUE` composes
without a grammar, and nothing here needs subcommand-scoped flags, short options, `=`-joined
values, or repetition. The moment one of those is wanted, the rule is repealed deliberately in
its own change rather than eroded.

One honest amendment, because the scans are getting numerous enough for it to matter: **the
existing scans read the whole argv, so a flag meant for one verb is silently inert on another.**
`hephaestus repl --continue` accepts and ignores `--continue` today, and `hephaestus repl
--listen ws://…` would do the same. That is a pre-existing property with a test pinning it
(`flag_scans_ignore_a_leading_verb`, `crates/cli/src/main.rs`), and it is at odds with
`parse_invocation`'s own stated reason for refusing an unknown verb — *"a typo'd `hephaestus
serv` must not silently open a UI"* (`parse_invocation`'s own doc). A flag that silently does nothing is the
same failure as a verb that silently does something else. Recorded as [Q1](#16-open-questions)
rather than fixed here, because fixing it properly means per-verb flag sets, which means the
parser the rule refuses.

### 8.5 Spawning the daemon

`std::process::Command` on `current_exe()`:

```
argv:   serve --listen ws://127.0.0.1:0 --db <abs> [--config <abs>] [--idle-shutdown …]
stdin:  Stdio::null()
stdout: Stdio::piped()          ← exactly one line, then never written again (§6.5)
stderr: Stdio::from(File::options().create(true).append(true).open(daemons/<key>.log))
group:  CommandExt::process_group(0)
```

`process_group(0)` (stable, std) puts the child in a new process group so a `Ctrl-C` in the
parent's terminal does not reach it. It is **not** `setsid()`: the child stays in the parent's
session, so closing the terminal can still deliver `SIGHUP`. jcode calls the real `setsid()` from
a `pre_exec` hook (`crates/jcode-app-core/src/server/socket.rs:267`), as does codex
(`app-server-daemon/src/backend/pid.rs:173-183`) — both via `libc`. We decline the dependency and
accept the weaker detachment, because a daemon that dies with its terminal is recoverable (the
next `hephaestus` finds a stale entry, deletes it, and starts a fresh one — §6.5) and because
adding `libc` to buy one syscall is a poor trade in a workspace whose largest external tree is
about to be `tungstenite`. Recorded as [Q3](#16-open-questions).

The log file is appended, never rotated, and never read by the daemon. It is read by the *parent*
on a failed start, to put the child's real error in front of the user instead of "failed to start
server". jcode points users at its log directory by hand (`socket.rs:405`); tailing it into the
error is strictly better and costs a `read_to_string` of the last few KiB.

---

## 9. `log/export` — fixed in this change

`transport.rs:270-280` states the precondition as a promise: the client-supplied filesystem path
*"is only safe because THIS function is what puts a `Server` on the wire… If a future transport
listens on anything other than a unix socket… `log/export` must become a streamed response before
that transport ships."* gui.md §6.2 says this decision **is** that transport arriving. It is also
server-crate.md §10 Q7, now forced.

The hazard, concretely: a page that gets past the fence, or any local process holding the secret,
sends `{"method":"log/export","params":{"session":"…","path":"/Users/me/.ssh/authorized_keys"}}`
and the daemon writes a file there as the user. `SessionStore::export_jsonl` does
`std::fs::File::create(path)` with no restriction whatsoever
(`crates/server/src/store.rs:1213-1218`).

### 9.1 The ruling

> **Ruling: `log/export` is removed from the protocol, along with `Response::Exported` and
> `Capability::Export`. The streamed export already exists and is called `log/events`; the
> ruling is to stop having two. `SessionStore::export_jsonl` survives as an in-process library
> function and leaves the wire.**

The jsonl file is, byte for byte, the concatenation of the `Event` values `log/events` already
returns: `write_jsonl` writes `serde_json::to_writer(event)` then `\n` per event
(`crates/events/src/storage.rs:107-114`), and `Response::Events { events, next_seq }` carries
exactly those values with a cursor (`crates/protocol/src/response.rs`, server-crate.md §5.5). A
client exports by paging `log/events` from `Seq(0)` and writing each event as a line.

The replacement is **strictly more capable than what it replaces**: `log/export` requires the
session to be resident and refuses a poisoned one (`store.rs:1214`, via `loaded()`), while
`log/events` is answered from SQL and needs neither (server-crate.md §5.3, "no — SQL only").
Exporting a session you have not resumed becomes possible for the first time — and resuming
to export was never innocent, because `session/resume` runs crash recovery and *appends*.
What paging `log/events` costs the CLIENT that implements the loop — buffering, and losing
the ability to cancel mid-export — is a client-side consequence of this ruling, not a gap in
it; recorded as [§16 Q8](#16-open-questions) rather than decided here.

### 9.2 The alternatives

| Option | Verdict |
|---|---|
| **Path restriction** — confine the path to the session's `cwd`, or to a fixed export directory | **Rejected.** It narrows the hazard without removing it (the session cwd is the project the agent is already editing) and it is dead weight for the client that motivated the change: a browser cannot read a file the daemon wrote. It also means owning path canonicalization, symlink resolution and TOCTOU on the daemon side — a small security subsystem to keep a convenience. |
| **Streamed notifications** — `log/exportChunk` notifications terminated by the response | **Rejected.** It is `log/events` with a second name and a second serialization, i.e. exactly the "second definition" that server-crate.md §3 refuses for the projection. A new notification family also has to answer whether it respects subscriptions, ordering, and the §6.2 streaming contract — three questions `log/events` already answered. |
| **Keep the method, drop the `path`, return the whole jsonl in the response** | **Rejected.** One frame carrying the entire log: `write_message` already builds the line in memory and then copies it once more for the U+2028 escape (`transport.rs:292-301`), so a 25 MB session costs ~50 MB transient — and it re-invents paging that `log/events` has. |
| **Remove it** | **Chosen.** Deletion is the change with the smallest surface, the hazard goes to zero rather than getting smaller, and the replacement is a method every client already calls. |

Honesty about the deviation: gui.md §6.2 offered two options — *"streamed response, or
path-restricted"* — and this is a third. It clears the bar gui.md set (the client-supplied write
path is gone before the listener ships) by a wider margin than either, and "the streamed response
already exists" is the reason. Recorded again in [§15](#15-objections) so it is not smuggled.

### 9.3 The handoff — the exact change list

A `server` + `protocol` change, specified here and landed in the same commit as this crate
(gui.md §8 stage 1).

> **Reading note (added 2026-08-25).** This list **has landed** — gateway-crate-plan.md Task 2.
> Its line numbers are *as of the diff*, naming where the deleted content used to live, and
> gateway-crate-plan.md Amendment A17 ruled deliberately that they stay that way rather than
> being renumbered, since nothing at any current line matches what they quote. Several of those
> ranges now hold **unrelated live code** (`request.rs:100-103` is `Subscribe`'s doc,
> `dispatch.rs:596-601` is the `Subscribe` arm, `rpc.rs:211` is `Capability::TurnExecution`,
> `render.rs:245` is its label). Read them as a record of what was removed, never as a
> present-tense instruction — the deletions are already done, and `methods_census`
> (`crates/protocol/src/request.rs:594-618`) is the tripwire that keeps them done.

**`protocol`:**
- Delete `Request::ExportJsonl` (`crates/protocol/src/request.rs:100-103`) and its arms in
  `capability()` (`:195`), `session()` (`:224`), `method()` (`:247`), and the `"log/export"`
  entry in `METHODS` (`:272`). The `methods_census` test
  (`request.rs:594-618`) is the tripwire that the deletion is complete in both directions.
- Delete `Response::Exported` (`crates/protocol/src/response.rs:90`, `:283`).
- Delete `Capability::Export` (`crates/protocol/src/rpc.rs:211`) and its entries in
  `v1_without_loop` / `v1_with_controls` (`rpc.rs:254`, `:284`, `:457`, `:475`).
- `PROTOCOL_VERSION` **2 → 3** (`crates/protocol/src/lib.rs:49`) — the constant's own rule is
  "bumped on ANY change to the protocol vocabulary", and this one is not even additive.

**`server`:**
- Delete the `Request::ExportJsonl` dispatch arm (`crates/server/src/dispatch.rs:596-601`).
- **Keep** `SessionStore::export_jsonl` (`store.rs:1213`) and `events::write_jsonl`. They are the
  in-process API and its own round-trip test (`store.rs:2726-2745`); what changes is that no wire
  request can reach them.

**`cli` and `tui`:**
- `export <path>` (`crates/cli/src/command.rs:180-188`) and `/export <path>`
  (`crates/tui/src/command.rs:138-146`; handler now `App::issue_export` / `ExportState` /
  `App::take_export_effect` in `crates/tui/src/app.rs` — Amendment A17 flagged the old
  `app.rs:1277-1280` pair as no longer describing anything and left the rewrite to a maintainer;
  done here 2026-08-25) become a
  page-and-write loop over `log/events`. Both keep their argv/slash grammar and their
  `exported N events to PATH` notice — the client writes the file it was always going to write,
  it just writes it itself now. `crates/tui/src/render.rs:245`'s `Capability::Export` label goes.

**Tests:**
- A protocol test asserting `log/export` is no longer in `METHODS`, so the transport classifies
  it `-32601 MethodNotFound` — the correct code for "method is not in this protocol version at
  all" (server-crate.md §5.6), and distinct from `-32000 NotYetServed`, which would falsely
  promise a later build serves it.
- The TUI's layer-2 export assertion (`crates/tui/tests/end_to_end.rs`, "the export file exists")
  keeps asserting the file exists — the file is now written by the client, which is the point.

---

## 10. gui.md Q1 — `gateway` sits beside `serve_stdio`, it does not swallow it

> **Ruling: `server::transport::serve`, `serve_stdio`, `write_message`, `read_message` and
> `parse_line` all stay exactly where they are, unchanged. `gateway` adds a second way to obtain
> the `(R, W)` pair `serve` already takes. `hephaestus serve` with no `--listen` is
> byte-identical to today.**

Four reasons, in decreasing order of force:

1. **`serve` is the generic function and `gateway` is one of its callers.** Its signature is
   `serve<R: BufRead + Send, W: Write + Send>` (`transport.rs:108`); it has three callers today
   (`serve_stdio`, `cli::run_repl`, `cli::run_tui`) and would have four. Moving a generic
   function up into the crate that holds one of its callers inverts the dependency for nothing.
2. **Moving it would invert two test suites.** `crates/server/tests/streaming_e2e.rs` pins
   server-crate.md's §6.4 worked example frame for frame against `serve`, and
   `crates/tui/tests/end_to_end.rs` spawns a real `Server` thread over real pipes
   (tui-crate.md §9 layer 2). Both would have to dev-depend on `gateway` to test
   `server`'s own transport.
3. **Stdio has no network edge to pay for.** `hephaestus serve` on stdio is how a headless
   research run attaches (design.md 2.2) and what the REPL uses. Making it link `tungstenite`
   and an asset table to read a pipe is a cost with no matching benefit.
4. **The stdio precondition paragraph is what changes, not the function.** `serve_stdio`'s doc
   comment (`transport.rs:270-280`) documents the `log/export` coupling as *"a precondition of
   this function, not a property of `log/export` itself"*. §9 removes `log/export`, so that
   paragraph is deleted in the same commit — the coupling is gone, and the function it was
   attached to is untouched.

---

## 11. Constants and their provenance

Every constant lives in one module, `crates/gateway/src/config.rs`, carrying a comment containing
the literal string `PROVENANCE:` — and a test reads that file's own source and fails if a
`pub const` lacks one. This is `core::config`'s discipline verbatim
(`crates/core/src/config.rs:1-6`, `every_constant_has_a_provenance_comment` at `:115-158`), and
it is copied rather than referenced so the rule stays auditable by reading one file per crate.

| Constant | Value | PROVENANCE |
|---|---|---|
| `SECRET_BYTES` | `32` | opencode's daemon password (`randomBytes(32)`, `packages/cli/src/services/daemon.ts:44`) and openclaw's bootstrap token (`randomBytes(32)`, `src/infra/pairing-token.ts:9-11`). Two harnesses, same figure. |
| `PROBE_TIMEOUT` | `2 s` | codex's `CONTROL_SOCKET_RESPONSE_TIMEOUT` for exactly this probe (`app-server-daemon/src/client.rs:25`) and opencode's `v2.health.get` budget (`packages/cli/src/services/daemon.ts:66-72`). Two harnesses independently chose 2 s for a local-daemon liveness probe. |
| `DAEMON_START_TIMEOUT` | `10 s` | jcode's readiness pipe waits 10 s for one byte (`crates/jcode-app-core/src/server/socket.rs:279-287`); codex's `START_TIMEOUT` is also 10 s (`app-server-daemon/src/backend/pid.rs:25`). |
| `IDLE_SHUTDOWN` | `300 s` | jcode's `IDLE_TIMEOUT_SECS` (`crates/jcode-app-core/src/server.rs:637`). The number is taken; the mechanism is not — §6.6 records that jcode's monitor `process::exit`s over in-flight work. |
| `IDLE_TICK` | `10 s` | jcode's idle monitor interval (`server.rs:1783`). |
| `HEAD_READ_TIMEOUT` | `5 s` | Bracketed by two named peers: opencode's 2 s local health budget (`daemon.ts:66-72`) below, jcode's 10 s readiness wait (`socket.rs:279-287`) above. This repo's own `DISCOVERY_CONNECT_TIMEOUT_MS = 500` (`crates/core/src/config.rs:74`) records the measured fact that loopback round trips are sub-millisecond, so a peer that has completed the TCP handshake and then sends nothing for five seconds is not slow, it is a slowloris. |
| `MAX_HEAD_BYTES` | `8 KiB` | nginx's `large_client_header_buffers` default buffer size. Our own head — a browser's standard set plus one `Sec-WebSocket-Protocol` carrying 64 hex characters — is under 1 KiB. |
| `MAX_INBOUND_MESSAGE_BYTES` | `1 MiB` | Sized off this workspace's own `EVICTION_THRESHOLD_BYTES = 50_000` (`crates/core/src/config.rs:54`, itself provenanced to opencode's `Truncate.Service` and dsh's `maxInlineBytes`): 1 MiB is twenty such bodies in one `log/append` batch, more than any in-repo client constructs. The counter-example is codex, which caps its IPC frames at 256 MiB (`tui/src/ide_context/ipc.rs:21`) — a number chosen never to refuse. We prefer a bound that refuses. Outbound is deliberately **uncapped**: a `Response::Events` page and a `ContextView` are both legitimately large, and truncating a response is worse than sending it. |
| `MAX_PENDING_HANDSHAKES` | `64` | Chrome and Firefox cap parallel HTTP/1.1 connections per origin at 6, so a loading SPA opens at most 6; 64 admits ten such clients at once while bounding the transient thread count. |
| `DISCOVERY_ATTEMPTS` | `3` | **PROVENANCE: NONE.** An invented bound, flagged as such following `MAX_STEPS_PER_TURN`'s precedent (`crates/core/src/config.rs:48`). The principled bound is "one per racing starter", which is unbounded in theory and two in practice. The principled *replacement* is to make the lost-race path not consume an attempt at all, which needs the loser to learn the winner's endpoint — see [Q5](#16-open-questions). |
| `EXIT_DAEMON_EXISTS` | `44` | jcode's own `EXIT_IDLE_TIMEOUT = 44` (`crates/jcode-app-core/src/server.rs:648`) is the precedent for a daemon reporting a *specific* lifecycle outcome through its exit code rather than through a string the parent matches — which is what jcode does elsewhere and what §6.5 refuses to copy (`socket.rs:380-434`). The value is arbitrary; being a distinct value is the point. |
| `KEY_SLUG_MAX_BYTES` | `96` | Filesystem name limits, not a peer default (added 2026-10-02, state-dir.md §2.1). The longest name derived from a key is the registry's `<key>.json.tmp.<pid>` (§6.3). That is the slug + `-` + 16 hex digits + `.json.tmp.` + a pid of up to 7 digits (Linux `PID_MAX_LIMIT` is 4194304), or slug + 34 bytes. The smallest name limit a supported home directory realistically sits on is eCryptfs's 143 bytes (ext4 and APFS allow 255), so the slug may be at most 109 bytes. 96 leaves 13 bytes of slack for a future derived suffix. deepseek-harness cuts its project key at 251 characters (`format.ts:168`), which fits only the 255-byte filesystems. |

Not constants, recorded so their absence is deliberate: **no reconnect backoff** (v1 does not
reconnect — §8.3), **no keepalive interval** (no pings on loopback — §3.3), **no
outbound queue bound** (gui.md §5.6's gap — §2.5), **no token-coalescing window** (§2.5).

---

## 12. Worked example — a browser attaches

The whole crate in one trace. Client already has a daemon; nothing below is hypothetical
protocol, only hypothetical values.

**(a) The CLI finds or starts the daemon and hands over the secret (§6.5, §8.2).**

```
$ hephaestus gui
discovered: ollama (127.0.0.1:11434) — 7 models
hephaestus-daemon ready ws://127.0.0.1:53411
open http://127.0.0.1:53411/#k=9f3c1e0a…c1a2
```

The fragment never leaves the browser (§5.6).
`daemons/-Users-alice-src-hephaestus-c40097763442795b.json` now exists, mode `0600`, published
by `hard_link` (§6.3). (The hash suffix is §6.1's amendment of 2026-10-02.)

**(b) The page loads. No secret, no auth — these are just assets (§5.3, §7).**

```
GET / HTTP/1.1                                     → 200 text/html
Host: 127.0.0.1:53411                                Cache-Control: no-cache
Sec-Fetch-Site: none

GET /assets/index-b41f9c2a.js HTTP/1.1             → 200 text/javascript
Host: 127.0.0.1:53411                                Cache-Control: public, max-age=31536000,
Origin: http://127.0.0.1:53411                                      immutable
Sec-Fetch-Site: same-origin

GET /assets/deleted-chunk.js                       → 404          ← §7.3: a listed extension
GET /sessions/01JD8                                → 200 index.html  never gets index.html
POST /                                             → 405 Allow: GET, HEAD
GET /../../etc/passwd                              → 403
```

**(c) The upgrade. Fence, then route (which selects the `Sec-WebSocket-Protocol` carrier), then
secret, then `101` (§4.1, §5.3, §5.4; Amendment A16).**

```
GET /rpc HTTP/1.1
Host: 127.0.0.1:53411                              ← checked first, unconditionally
Origin: http://127.0.0.1:53411                     ← must equal http:// + Host
Sec-Fetch-Site: same-origin
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Version: 13
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==
Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.9f3c1e0a…c1a2

HTTP/1.1 101 Switching Protocols
Upgrade: websocket
Connection: Upgrade
Sec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=
Sec-WebSocket-Protocol: hephaestus.v1              ← the secret is NOT echoed back
```

The handshake thread then `compare_exchange`s the busy flag (§2.3), hands a `WsConn` to the
dispatch thread, and **ends**. Dispatch calls `server::transport::serve(&mut server,
BufReader::new(WsReader), WsWriter)` — the same call `cli::run_tui` makes over pipes
(`crates/cli/src/main.rs`'s `run_tui`).

**(d) From here the bytes are `server`'s, unchanged (§3.1). One JSON-RPC message per text
frame; no newline on the wire.**

```
C ─text─▶ {"jsonrpc":"2.0","id":1,"method":"initialize",
           "params":{"protocol_version":3,"client":"hephaestus-web/0.1.0"}}
S ◀─text─ {"jsonrpc":"2.0","id":1,"result":{"type":"initialized","protocol_version":3,
           "server_version":"0.1.0","schema_version":0,
           "capabilities":{"served":["sessions","append","event_stream","projection",
                                     "turn_execution","steering","approvals"],
                           "not_yet_served":["compaction"]}}}
```

Note what is *not* in `served`: `export`. §9 removed it, and the handshake is where a client
learns that without a round trip (server-crate.md §5.2). `protocol_version` is 3, not 2, for
the same reason.

A turn then streams exactly the §6.4.6 worked example from server-crate.md, frame for frame,
with one WebSocket text frame per line that transport would have written to a pipe:

```
S ◀─text─ {"jsonrpc":"2.0","method":"stream/event","params":{…"turn_started"…}}
S ◀─text─ {"jsonrpc":"2.0","method":"stream/event","params":{…"user_message"…}}
S ◀─text─ {"jsonrpc":"2.0","method":"stream/event","params":{…"stream_delta"…}}   × n
S ◀─text─ {"jsonrpc":"2.0","method":"approval/request","params":{"approval":0,…
             "request":{"call":"toolu_9","name":"bash","args":{"command":"date"},…}}}
C ─text─▶ {"jsonrpc":"2.0","id":8,"method":"approval/respond",
           "params":{"approval":0,"decision":"allow_once"}}
```

`TCP_NODELAY` is why each `stream_delta` frame reaches the page as it is written rather than in
a 40 ms clump (§2.5).

**(e) Exporting, after §10.** The client pages and writes; the daemon writes nothing.

```
C ─text─▶ {"jsonrpc":"2.0","id":9,"method":"log/events",
           "params":{"session":"01JD8…","from_seq":0,"limit":500,"kinds":null}}
S ◀─text─ {"jsonrpc":"2.0","id":9,"result":{"type":"events","events":[…],"next_seq":500}}
          … repeat until events is short …
```

The bytes the client writes are byte-identical to what `events::write_jsonl` produces
(`crates/events/src/storage.rs:107-114`), because they are the same `Event` values.

**(f) The rejections, so their shape is pinned somewhere a client author will find it.**

```
GET /rpc  Host: evil.com                     → 403 forbidden        ← DNS rebinding (§5.4)
GET /rpc  Origin: https://evil.com           → 403 forbidden
GET /rpc  Sec-WebSocket-Protocol: hephaestus.v1
                                             → 403 forbidden        ← no secret (§5.5)
GET /rpc  (no Upgrade headers)               → 426 Upgrade Required
{"jsonrpc":"2.0","id":3,"method":"log/export","params":{…}}
                                             → -32601 method not found   (§9)
```

> **Amended 2026-08-27 (protocol-amendments-gui-plan.md Task 4).** This trace used to include a
> sixth line: `second client, everything valid → 101, then Close(1013, "busy: one client at a
> time until multi-client lands (gui.md §8 stage 2)")`. Task 4 deleted that refusal (§2.2's,
> §2.3's amendments); a second connection now gets the same `101` the first one does, so it is
> no longer a rejection and no longer belongs in this list.

---

## 13. Testing

Test-first, two layers, mirroring tui-crate.md §9 and cli-crate.md §7. Determinism is the
constraint that shapes both: **no `thread::sleep` anywhere.** Every wait is a blocking read with
a deadline (`TcpStream::set_read_timeout`) or a `recv_timeout`, so a hang fails loudly with a
message instead of hanging quietly — the discipline `crates/tui/tests/end_to_end.rs:22` states
("loud deadlines instead of silent hangs") and its `Harness::settle` implements.

### 13.1 Layer 1 — inline `#[cfg(test)] mod tests`, no socket

Everything below is a pure function of bytes or of an injected filesystem root. This is most of
the crate, and it is most of the crate *because* the seams were drawn to make it so.

| Unit | Tests |
|---|---|
| `parse_head(&[u8]) -> Result<RequestHead, HeadError>` | request line variants; missing `\r\n\r\n`; over `MAX_HEAD_BYTES`; duplicate `Host`; obsolete line folding; a header with no colon; malformed `%`-escape in the target |
| `fence::decide(&RequestHead, &FenceConfig) -> Result<Fenced, Verdict>` | the full cross-product of `Host` × `Origin` × `Sec-Fetch-Site`, including: absent `Origin` passes; `Origin` present and mismatched fails; `Host: evil.com` fails **even with a good secret**; `Host` naming the wrong port fails; `Sec-Fetch-Site: cross-site` fails, case-insensitively and across a comma-separated list; `Host: LOCALHOST:{port}` passes (RFC 7230 §2.7.3) and the same spelling on the wrong port still fails; `--dev-origin` admits exactly one extra value and no wildcard, and never admits `null`, `*`, or empty even when configured as one (Amendment A16) |
| `auth::check(&Fenced, &RequestHead, &Secret, Carrier) -> Result<Authenticated, Verdict>` | missing subprotocol; wrong secret; right secret; a secret of the right length differing in the last byte (the constant-time path); the echoed subprotocol is `hephaestus.v1` and **never** contains the secret; the `Bearer` scheme name matches case-insensitively (RFC 7235 §2.1) (Amendment A16) |
| `auth::check`, `Carrier::Bearer` | `Authorization: Bearer <64 hex>` passes the health carrier; a missing scheme, a wrong secret, and trailing bytes after an otherwise-correct secret all refuse (Amendment A16) |
| `auth::check`, carrier isolation | a secret riding `Sec-WebSocket-Protocol` does not satisfy `Carrier::Bearer`, and a secret riding `Authorization` does not satisfy `Carrier::Subprotocol` — **neither carrier satisfies the other** (Amendment A16) |
| `Secret` | `Debug` renders `Secret(<redacted>)`; the type has no `Display`; a `DaemonRecord` `Debug` does not contain the hex |
| `route(method, path, has_upgrade_headers) -> Route` | the whole §4.2 table, including `426` on a bare `GET /rpc` and `405` with a correct `Allow` |
| `assets::lookup(path)` | hit; miss with a listed extension → `404`; miss without → `index.html`; `..` and encoded traversal → `403`; `.html` miss → `index.html` (the openclaw exclusion); empty table → `503` |
| `WsReader` / `WsWriter` over an in-memory duplex | one message per frame; **two newline-joined messages in one frame** (the §3.1 lenient read); a payload with a trailing newline yields no blank line; a message split across continuation frames; a binary frame → `Close(1003)`; a Ping → a Pong; over-cap → `Close(1009)`; `flush()` with a newline-free buffer → `InvalidData` |
| `Registry` over a temp `HEPH_STATE_DIR` | publish/read round trip; the created file's mode is exactly `0600` and the directory's `0700`; a second `publish` of the same key returns `Taken` and leaves the first record byte-identical (the `hard_link` exclusivity, proven without spawning anything); `remove_if_unchanged` refuses when the bytes differ; a record whose `cwd` differs reads as `Foreign`; a group-writable `daemons/` is refused (§6.7) |
| `listen::parse(&str)` | every accepted and refused `--listen` value from §8.1, including a hostname and a non-loopback IP, each with its error text |
| `config.rs` | `every_constant_has_a_provenance_comment`, reading this crate's own source (`core::config`'s test, `crates/core/src/config.rs:115-158`) |

### 13.2 Layer 2 — `crates/gateway/tests/`, real socket, real `Server`

A real `TcpListener` on `127.0.0.1:0`, a real `Server` over a temp-file database with
`EchoIngredients`, and a real WebSocket client built from `tungstenite` (already a normal
dependency, so the test client costs nothing). The temp-path and cleanup helpers are the ones
`crates/tui/tests/end_to_end.rs:62-85` already uses — copied, not shared, for the reason stated
there (no shared test crate exists).

1. **The wire is unchanged.** `initialize` → `session/create` → `log/append` →
   `stream/subscribe` → assert the `stream/event` frames arrive, in order, one per frame, and
   that the `initialize` reply's `capabilities` are byte-identical to what the same `Server`
   advertises over `std::io::pipe()`. This is the crate's whole thesis: same dispatcher, same
   frames, different socket.
2. **The fence over a real socket.** `101` with a good `Host`/`Origin`/secret; `403` with
   `Host: evil.com`; `403` with a cross-origin `Origin`; `403` with a wrong secret; `403` body is
   exactly `forbidden` and leaks nothing about which check failed.
3. **Static assets over a real socket.** `200` for `index.html`; `403` for `/../etc/passwd`;
   `404` for `/assets/missing.js`; `200 index.html` for `/sessions/abc`; `405` for `POST /`.
   Runs against a fixture asset table so the suite does not require a built bundle — and, per
   Amendment A36, **no test in either layer may infer its asset table from the filesystem**:
   a test asserting the populated-table codes supplies a fixture, and a test asserting the
   empty-table `503` supplies an explicitly empty table (`assets::serve_from(&[], ..)`) or an
   explicitly empty `--assets DIR` (§7.5). A suite that is green only while `web/dist` is
   absent is a suite that cannot survive the bundle being built.
4. ~~**Busy refusal.** Two clients; the second gets `101` then `Close(1013)`; the first is
   undisturbed and completes a `log/append` afterwards.~~ **Deleted 2026-08-27
   (protocol-amendments-gui-plan.md Task 4).** This was
   `busy_refusal_leaves_the_first_client_undisturbed`; `Listener::run` now admits every
   connection that passes the fence and the secret check, so there is no second-connection
   refusal left to prove. `crates/gateway/tests/gateway_e2e.rs` keeps this item's number as a
   comment marking the deletion rather than renumbering 5–8, so the test file and this list
   stay aligned.
5. **Registry lifecycle end to end.** `Listener::bind` → publish → probe returns `Live`
   → drop → the entry is gone. Then: hand-write a record naming a closed port, probe it, assert `Stale`,
   assert `remove_if_unchanged` deletes it.
6. **Idle shutdown.** Constructed with `--idle-shutdown 0` and an injected `IDLE_TICK`, assert
   `run` returns and the registry entry is removed, with **no connection ever admitted** — and,
   separately, that it does *not* return while a turn is in flight.
7. **`log/export` is gone.** `{"method":"log/export",…}` over the socket answers `-32601`. Pinned
   here as well as in `protocol` because the transport's classification is what a client actually
   observes (`transport.rs:341-389`).
8. **Client half round trip.** `gateway::connect(endpoint, secret)` returns a pair; drive
   `hephaestus_cli`-style `initialize` over it and assert the reply. This is the code path §8.3
   hands to `hephaestus_tui::run`, exercised without a terminal.

Deliberately **not** in this suite: turns, approvals, steering, interrupts. Those are pinned
frame-for-frame by `crates/server/tests/streaming_e2e.rs` against the same `handle_emit`, and
re-asserting them here would test `server` through a longer pipe. The gateway's claim is that the
pipe is transparent; test 1 is that claim.

The Playwright suite gui.md §4.7 requires is item 5 and belongs in `web-client.md`. It will run
against a daemon started by this crate, which is why §13.2's test 5 exists: the daemon's own
lifecycle must be provable before a browser depends on it.

---

## 14. What this change does not touch

Verified against the code, and listed because each is a thing that looks like it should have to
change:

- **`Server::handle_emit`** and every dispatch arm — no branch on transport. *(True as of this
  crate's own change; superseded 2026-08-25 by an UNRELATED, later plan —
  protocol-amendments-gui-plan.md Task 3 gave `handle_emit` a leading `from: ConnectionId`
  parameter, for the per-connection handshake gate. server-crate.md §6.4.1 carries that
  amendment; this bullet is a snapshot of what THIS crate's own change left alone, not an
  ongoing claim about the signature.)*
- **`serve` / `serve_stdio` / `write_message` / `read_message` / `parse_line`**
  (`transport.rs:108`, `:271`, `:291`, `:334`, `:341`) — byte for byte (§10). The `serve_stdio`
  doc paragraph about `log/export` is deleted because its subject is (§9.3).
- **`SessionStore`'s single-writer-by-type property** (server-crate.md §2.3) — the store never
  leaves the dispatch thread (§2.2).
- **The closed surface** — no new `SurfaceEvent`, no `events`-crate change at all.
  `ContentBlock::Image` is gui.md §8 item 7.
- **`Subscriptions`** (`crates/server/src/subscriptions.rs:12-16`) — the connection axis is stage
  2, and this crate is written so stage 2 does not have to undo anything here.
- **`ControlInbox`, `ChannelApprover`, `APPROVAL_TIMEOUT`** (`crates/server/src/controls.rs:42`,
  `:88`) — unchanged. A WebSocket disconnect reaches the turn through the exact same
  `Disconnected` path as a closed pipe (server-crate.md §6.4.3).
- **`hephaestus_tui::run`'s signature** — §8.3's payoff.
- **`hephaestus serve` with no flags** — the default is `stdio://` (§8.1).
- **`GET /blob/{hash}`** — reserved in §4.2's table, answered by nothing, as of THIS crate's own
  change. It arrives with `ContentBlock::Image` (gui.md §8 item 7) and protocol-amendments-gui.md
  Ruling B3a. *(Superseded 2026-08-30 by batch G2b, an UNRELATED, later change: `Route::Blob` is
  now real, backed by `hephaestus_server::BlobReader` — see §4.2's own "Implemented" section for
  the seam that unblocked it. This bullet is a snapshot of what THIS crate's own change left
  alone, not an ongoing claim about the route.)*

Protocol deltas in this change, stated honestly and in full: **`log/export`, `Response::Exported`
and `Capability::Export` are removed, and `PROTOCOL_VERSION` goes 2 → 3** (§9.3). Nothing is
added.

---

## 15. Objections

Two, both recorded rather than resolved, per the instruction to implement gui.md as written.

**O1 — gui.md §3.3's framing provenance does not survive reading the code it cites.**

gui.md §3.3 justifies mounting the same dispatcher on a WebSocket by quoting hermes: *"Identical
to stdio: newline-delimited JSON-RPC in both directions… No framing differences."* That sentence
is hermes's own module docstring (`hermes-agent/tui_gateway/ws.py:8-12`), and it is **not what
hermes does**. Its WebSocket writer omits the newline its stdio writer adds (`ws.py:122` vs
`transport.py:137`); its reader `json.loads`es the entire frame (`ws.py:341, 360`); two
newline-joined messages in one frame produce a `-32700` (`ws.py:361-382`); and `_safe_send_many`
emits one frame per message even for a coalesced batch (`ws.py:228-237`). Its own TypeScript
client agrees with the code, not the docstring (`apps/shared/src/json-rpc-gateway.ts:339-345,
357-363`).

The *conclusion* gui.md draws is right, and codex reaches it explicitly rather than by accident
(`codex-rs/app-server/README.md:26-29`). But the specific evidence is a docstring that its
codebase falsified, and a design record that cites it is one grep away from being wrong in
public. §3.1 therefore rules from codex and from the mechanical argument, and cites hermes as
what it actually is: a harness that believed it had no framing differences and shipped one.

**O2 — §9 answers gui.md §6.2 with an option it did not offer.**

gui.md §6.2 says `log/export` *"must become a streamed response, or path-restricted, before the
listener ships."* This spec removes it instead. The bar gui.md set is cleared — the
client-supplied write path is gone before the listener ships — and cleared more completely than
either named option would clear it, because the hazard goes to zero rather than getting smaller.
The reason a third option exists at all is that the streamed response gui.md asked for **already
exists and is called `log/events`**; building a second one would have created the duplicate
definition server-crate.md §3 refuses on the projection. Recorded here so the deviation is a
decision someone can overrule, not an implementation detail someone discovers.

---

## 16. Open questions

*Every question below either says **RESOLVED** and how, or names the plan task that surfaced it
and who is holding it. A question that no longer says who holds it is a question that has been
dropped. Reviewed and re-attributed 2026-08-25 (gateway-crate-plan.md Task 17).*

**Q1 — Per-verb flags, or keep silently-inert ones? → OPEN. Surfaced by plan Task 14, which
added the four flags; held by the maintainer, as a cli-crate.md §4 decision. Not implemented,
because fixing it properly means the per-verb flag sets that ruling refuses.** §8.4 keeps
cli-crate.md §4's no-clap ruling and adds four flags to the linear scans. That inherits a
property already in the code: the scans read the whole argv, so `hephaestus repl --listen ws://…`
accepts and ignores a flag that means nothing there — pinned today by
`flag_scans_ignore_a_leading_verb` (`crates/cli/src/main.rs`), which Task 14 extended to cover
the four new flags so the property stays pinned rather than merely inherited. It sits badly
beside `parse_invocation`'s refusal to let a typo'd verb fall through silently (the same file's
`parse_invocation` doc): a flag that silently does nothing is the same failure as a verb that
silently does something else.

**A sharper second example, and the reason this is worth a ruling rather than a shrug
(verified live 2026-08-25).** A *missing value* is worse than an inert flag, because the scan
that finds nothing after its flag returns `None` and the caller falls through to the default.
`hephaestus serve --listen` — `--listen` last in argv, no value after it — does **not** error:
`listen_value` returns `None`, `ENDPOINT` defaults to `stdio://` (§8.1), and the process becomes
a **stdio** server on a terminal that asked for a WebSocket daemon, opening `--db` (default
`./hephaestus.db`) and creating that file on the way. Probed directly: `hephaestus serve
--listen </dev/null` in an empty directory exits `0` and leaves a `hephaestus.db` behind
(since state-dir.md, under `$HEPH_STATE_DIR/projects/<key>/`; the truncated-flag hazard itself
is unchanged). That is a **topology change and a filesystem side effect** from a truncated
flag, not an inert flag on the wrong verb — the same class of failure `parse_invocation`
already refuses for a typo'd verb, arriving through the flag scans instead.

Left open because the right answer might be "an unknown or misplaced `--flag`, or a
value-taking flag with no value, is an error" — a much smaller change than a parser, and one
that would also catch `--continue` on `repl` and the truncated `--listen` above.

**Q2 — When does `unix://` land? → OPEN. Surfaced by plan Task 10, which implements the refusal
with the message saying what a unix socket would buy; held by whoever writes the second
listener, and it is the concrete test of gui.md §3.1's "remote is a listener change, not a
redesign".** §8.1 refuses it in v1 because the browser cannot use one. It
is the listener with the property loopback TCP lacks: filesystem permissions are a real trust
boundary, which is why codex (`app-server-transport/src/transport/unix_socket.rs:22, 158-167`,
mode `0600`) and jcode (`crates/jcode-app-core/src/server.rs:2277-2279`) both rely on it and
neither authenticates its local socket at all. Adding it would let the TUI attach without a
secret crossing anything, and it is the concrete test of gui.md §3.1's claim that remote is "a
listener change, not a redesign". The open part is whether it earns a second code path before
that claim is actually cashed.

**Q3 — `process_group(0)` or a `libc` dependency for `setsid()`? → OPEN, but not as a design
choice: implemented as `process_group(0)` by plan Task 14 (Global Constraint 9 refuses the
`libc` dependency by name). What is open is whether the recovery path is *observed* to be
enough; held by the maintainer, and plan Task 19 records the observation — not a verdict — in
the experiments README row.** §8.5 takes the weaker, dependency-free detachment: the daemon survives `Ctrl-C` but not a `SIGHUP` from a closing
terminal. Both jcode (`socket.rs:267`) and codex (`backend/pid.rs:173-183`) call the real
`setsid()` through `libc` in a `pre_exec` hook. The recovery path makes the weaker form
survivable (a hung-up daemon becomes a stale entry that the next invocation deletes — §6.5), so
the question is whether the recovery is *observed* to be enough, which needs a week of use rather
than an argument.

**Q4 — Keepalive, and how the browser reconnects. → OPEN, and deliberately not this crate's.
Owner: `web-client.md` §4.4, which Task 17 verified (2026-08-25) does own it** — eight numbered
reconnect rules R1–R8 with provenance, plus an explicit "what is deliberately not built in v1:
an application-level heartbeat" ruling that defers the heartbeat to web-client.md's own §13 Q3.
**The keepalive interval is held here only until a remote listener exists**; nothing about it
has silently become the gateway's. §3.3 ships no pings because loopback has no
silently-dead peer. gui.md Q3 separately leaves the browser's reconnect policy unowned, naming
t3code's `EnvironmentSupervisor` (forever retry, exponential backoff capped at 16 s, a 30 s
stability window resetting backoff, auth failures blocked until an external wakeup) as the shape.
These are one question: a reconnect policy needs a liveness signal to trigger on, and the day
either a remote listener or a reconnecting client exists, the interval jcode chose for exactly
this (`WEBSOCKET_KEEPALIVE_INTERVAL_SECS = 20`, `crates/jcode-base/src/gateway.rs:43`) is the
number to start from. Unowned here, and it belongs in `web-client.md` together with the backoff.

**Q5 — Can the start race avoid `DISCOVERY_ATTEMPTS` entirely? → OPEN. Surfaced by plan Task
15, which implements §6.5 as written and instruments the retry count instead of taking the
four-line fix; held by the maintainer. Plan Task 19 records how often the loop consumed more
than one attempt — from BOTH the `Discovery::Absent` and `Discovery::Stale` starting
conditions, not `Absent` alone (Amendment A39, adversarial review 2026-08-25, corrected here
2026-08-25): the two give materially different answers, and only one of them is exercised by
this crate's own existing end-to-end test.** §11 flags that constant as
invented. It exists only because a daemon that loses the `hard_link` race exits without knowing
the winner's endpoint, so its parent has to loop. The daemon *could* read the winner's record and
print `hephaestus-daemon exists ws://…` before exiting, which would make the loser's parent attach
on the first pass and delete both the constant and the loop. It is four lines. It is left open
because it introduces a read of a file another process wrote milliseconds ago, and the
compare-and-delete discipline of §6.4 exists precisely because that read is where staleness bugs
live.

**Evidence gathered so far (Amendment A39).** Racing from `Absent` (no prior daemon — the shape
`two_concurrent_gui_invocations_produce_one_daemon_and_the_same_url`,
`crates/cli/tests/end_to_end.rs`, already exercises), the "one full spare" reading holds at
every scale measured: 30 races, exactly one retry every time; 50 more idle; 80 under background
load; 160 at 8-way concurrency — max 1 retry, 0 failures throughout. Racing from `Stale` (a dead
daemon's record still on disk — the ordinary "last daemon died, two windows reopened at once"
case, arguably the more common one in practice) is a different story: every racer's first
`discover()` already finds the dead record, so every racer must delete-and-retry before any can
spawn. `N=8` racers, retries-consumed distribution `{0: 100, 1: 98, 2: 2}` (200 runs); `N=16`,
`{0: 372, 1: 102, 2: 6}` (480 runs). 8 of 680 invocations consumed 2 of `DISCOVERY_ATTEMPTS`'s 3
attempts — the last one, meaning zero spare — and the `N=8 -> N=16` trend is monotonically
worse, not flat. Task 19, when it runs, must report both distributions, not only the `Absent`
one, and should extend the `Stale`-path measurement past `N=16` to see whether the trend
continues or plateaus.

**Q6 — Is `tungstenite`'s handshake helper reachable the way §4.1 assumes? → RESOLVED by plan
Task 1 (Amendment A7, marked here 2026-08-25).** Yes, and it is now a compiled test rather than
a claim. The version is pinned at **`tungstenite = { version = "0.28", default-features =
false, features = ["handshake"] }`** (`crates/gateway/Cargo.toml`), and against **0.28.0** both
symbols the design depends on are public:

- `tungstenite::handshake::derive_accept_key(&[u8]) -> String` — public behind the `handshake`
  feature, `src/handshake/mod.rs:117`.
- `WebSocket::from_raw_socket(stream, Role::Server, Option<WebSocketConfig>)` — public and
  ungated, `src/protocol/mod.rs:178`. (§4.1's *read-side* codec now uses the sibling
  `from_partially_read` instead, per Amendment A26; both are public on the same type.)

Task 1 asserts the RFC 6455 worked-example key pair against `derive_accept_key`
(`crates/gateway/src/lib.rs`'s `tests::derive_accept_key_matches_rfc_6455_worked_example`,
which is also §12(c)'s example verbatim), so a version bump that moved or gated either symbol
fails `cargo test` rather than being rediscovered by a reader. The `sha1` + `base64` fallback
and its two extra `EXTERNAL` rows are **not needed** — and the sentence that used to close this
question, *"which is why it is a question and not a TODO"*, is struck: it is now neither.

**Q7 — Where does the `NOT_PORTED` discipline apply to *this* crate? → OPEN, and surfaced here
to the maintainer with an analysis rather than an invention. Surfaced by plan Task 17
(2026-08-25); held by the maintainer, as a gui.md §4.3 scoping decision. Deliberately not
implemented — a census test that asserts nothing is worse than prose.** gui.md §4.3 requires the
web client to keep a written table of TUI affordances it lacks, enforced by a test. The gateway
has the analogous list and no table: `unix://` (Q2), `off` (§8.1), keepalive (Q4), reconnect
(Q4), outbound backpressure (§2.5), token coalescing (§2.5), Ed25519 pairing (§5.7), `ETag` and
compression (§7.4), multi-client (§2.3). Each is recorded in its own section with a reason, which
is the same discipline in prose — but prose is not enforced by a test, and gui.md §4.3's whole
point is that an enforced list is what turns drift into a reviewed decision.

**The finding: no mechanical enforcement is constructible here, and the reason is structural,
not a lack of effort.** jcode's test — the one gui.md §4.3 cites — is
`ported_and_unported_lists_do_not_overlap`
(`../jcode/crates/jcode-desktop2/src/keymap.rs:1116-1124`), and all it asserts is that no chord
appears in both `PORTED` and `NOT_PORTED` (`:223`, `:645-663`). It works because **two tables
partition one enumerable keyspace**: a chord is a value the type system already names, every
chord must be in exactly one table, and "in both" is a decidable question about two lists. A
transport crate's deferrals have **no second table**. There is no `PORTED` list of transport
capabilities for `unix://`, `ETag`, keepalive and Ed25519 pairing to be disjoint from, and no
closed vocabulary those nine rows are drawn from — they are nine independent design rulings, not
nine members of an enumeration. The only test constructible over a one-table list is a census —
"this list still has nine rows", or "every row's `&str` is non-empty" — which fails when someone
*edits* the list and passes when someone *forgets* it, i.e. the exact opposite of the property
gui.md §4.3 wants. Two enforceable-looking alternatives were considered and both collapse to the
same thing: a test asserting each deferral's section still exists in this file is a spell-checker
for headings, and a test asserting each deferred capability is *absent* from the code is
`grep -c` with a hard-coded expected count.

**Recommendation, for the maintainer to rule on: the experiments README is the home.** It is
already where deferred capabilities live under a hypothesis and a measurement plan (CLAUDE.md's
"deferred capabilities are experiments"), it is already where plan Task 19 writes this crate's
result row, and a list whose enforcement is *a human re-reading it when the row's hypothesis is
measured* is honest about what it is. Moving the nine rows there costs nothing this spec would
lose — each keeps its own section's reason — and buys the one thing gui.md §4.3 actually wants
that a census test cannot give: a scheduled moment at which someone must look. **Not decided
here.** The alternative rulings available are "the discipline is web-client-only, and prose in
nine sections is the gateway's version" and "invent the mechanism anyway"; the second is the one
this task refuses.

**Q8 — Should the client-side `/export` loop be cancellable, and does its in-memory buffering
matter? → OPEN. Added 2026-08-23 from the `crates/tui` review of plan Task 2 — the task that
took `log/export` off the wire and therefore created this loop; held by the maintainer, as a
tui-crate.md §3.1 (single-in-flight-slot) decision, not a gateway one. Attribution added
2026-08-25.** §9.1 rules `log/export` off the wire in
favor of a client that pages `log/events` and writes the file itself. The TUI's implementation
of that loop (`ExportState`, `crates/tui/src/app.rs`) buffers the WHOLE export in memory before
one `std::fs::write`, rather than streaming to disk page by page — the same SHAPE of transient
cost §9.2 rejected for the server's "return the whole jsonl in one response" alternative, now
paid on the client instead of the server (a session's whole exported byte count, held at once,
rather than one page). It is a defensible consequence of tui-crate.md's Constraint 10 (`update`
stays IO-free, so a page cannot stream to disk from inside it) rather than an oversight, but
went undocumented until this review. The same loop also refuses every OTHER slash command for
as many round trips as the session has pages (tui-crate.md §3.1's single-in-flight-slot rule),
with no Esc path out the way a running turn has one: exporting a large session is a committed,
uninterruptible wait. Left open rather than fixed: cancelling mid-export needs either a second
in-flight slot (a real widening of §3.1, not a small one) or a way for the app to abandon a
page's reply when it arrives instead of folding it in, and the buffering could be traded for
the REPL's approach (`crates/cli/src/repl.rs`'s `Command::Export`: stream to a temp file, rename
on success) at the cost of `update` no longer being IO-free for that one path. Neither is free,
and no session has yet been large enough to make either cost real.

**Second site, added 2026-09-04 (observability.md §12 Amendment 12, observability-plan.md Task 10).
Q8 is not answered here; it is strengthened, and the second site is recorded on it so the question
reflects its real weight rather than one client's.** The web client's trace pane now ships a
`Session log ⤓` button (observability.md §4.7, web-client.md §6.6) that runs the **identical**
mechanism — `log/events` paged from `Seq(0)`, the whole export accumulated in memory, written
client-side in one go — deliberately, because the TUI's `Command::Export` is its provenance. So
both of this repo's human clients now carry the same exposure, and the browser carries it with
**two worse properties**: a tab has less headroom than a terminal process (an accumulated array of
event objects plus the joined JSONL string, inside a renderer's heap, with a tab crash rather than
an OOM message as the failure mode), and **the user has no Esc path out** — the TUI at least
refuses further commands visibly while its slot is held, whereas a browser export is a busy button
and a wait with no cancel. The paging chain sits on the ordinary in-flight slot
(`web/src/runtime/methods.ts` buckets `log/events` `SLOT_BOUND`, web-client.md §10.4), so the same
single-slot argument applies unchanged. What this does **not** change: the repair options are still
the two above, still not free, and still nobody's until a session is large enough to make the cost
real. What it changes is the count of clients that would pay — **two**, not one — and the fact that
the cheaper repair for the browser (abandon the pending page's reply on a cancel click) is not the
same repair as the TUI's, so a single fix does not close both sites.

**Q9 — What does a client observe after `Listener::run` returns but before the process exits,
and should `/healthz` keep answering there? → OPEN, raised rather than resolved. Surfaced by the
Tasks 11–12 adversarial review of 2026-08-24 (gateway-crate-plan.md Amendment A35, Fix 3,
confirmed by execution); recorded here 2026-08-25 because §16 is where this spec keeps questions
and A35's own amendment discipline forbids editing a spec silently. Held by the maintainer, as a
§6.6 ruling and secondarily a §2.3 one. Deliberately not implemented — every available mechanism
was built or costed and each breaks a Global Constraint or fails to close the proven window.**

§6.6 rules what `run` returning *means*; neither it nor §2.3 rules on the window between that
return and the process actually exiting. Proven live, against a `Listener` whose `run` had
already returned via idle shutdown:

- **`GET /healthz` keeps answering `200`** with the same body, indefinitely. Nothing in
  `serve_health` depends on `run` still being on the stack.
- **A WebSocket upgrade still gets a real `101 Switching Protocols`**, and the connection is then
  dropped with **no close frame at all** — the busy flag is untouched by `run` returning, so the
  first post-shutdown attempt claims it and the `101` is written; then the admitted-connection
  send fails, because its receiver died with `run`'s stack frame, and the freshly built
  connection drops, closing the socket out from under the client. A browser sees `101` then a
  bare EOF: no `1013`, no code, no reason, **structurally indistinguishable from the daemon
  crashing mid-handshake** — the exact ambiguity §2.3 gives the `1013` refusal existing to avoid.

The mechanism is `run`'s own accept thread (§2.1's thread 1) and every handshake thread it
spawns: each holds its own cloned socket and its own handshake context, independent of `run`'s
now-dead frame, and nothing ties either to `run`'s lifetime — a decision `run`'s own doc already
named ("deliberately not joined") without naming this consequence.

**This is also the second half of a §6.4 problem.** `registry::discover`'s liveness check is
connect-and-probe, never a PID check, so a registry file leaked by a failed
`shutdown_idle` unlink is **not** reliably recognized as `Stale`: the socket keeps producing a
`Live`-shaped answer regardless of the daemon's own internal decision to stop. Amendment A33's
`Drop` closes the ordinary leak; it does not close this one.

*What was considered and why each was refused (all four costed, one built and discarded):* (a) a
second cross-thread flag the accept thread polls — breaks Global Constraint 4's one-atomic
census, and worse, does not close the proven window at all, since the first post-shutdown
connection is already past any such check by the time it would run; (b) a stopper thread, or a
nonblocking-`accept`-plus-sleep loop — breaks Global Constraint 12 (no new permanent thread) and
is an unproven redesign of thread 1's blocking contract; (c) closing the listening fd from
another thread to unblock `accept()` — needs `libc` (Global Constraint 9 refuses it by name) or
hand-written `unsafe extern "C"` (forbidden by `#![forbid(unsafe_code)]`), and is unreliable
per-platform besides; (d) reusing the existing busy flag, set permanently once `run` decides to
return, so every later upgrade takes the `1013` branch — the only mechanism adding no atomic, no
thread, no dependency and no `unsafe`, so it **was built and tested**, and it closes exactly half
the symptom (a real close code reaches the client) while leaving `/healthz` untouched and
permanently mislabelling the reason as *"busy: one client at a time until multi-client lands"* on
a daemon that will never free up. Trading a documented, understood gap for an undocumented,
misleading one. **Not shipped.**

*The question, stated for the ruling:* should §6.6 gain an explicit shutdown-versus-in-flight-
handshake clause — a stated "best-effort, not guaranteed" for v1, or a scoped mechanism accepted
as a narrow, named exception to Global Constraint 4 or 12 — and should `/healthz` in particular
keep answering after `run` returns, given that doing so is precisely what lets a leaked registry
file masquerade as `Live` to `registry::discover`? In production the window is bounded by how
fast the OS reclaims the process's sockets, because `cli`'s only caller exits immediately after
`run` returns; **nothing in this crate enforces that bound on any caller**, and this crate's own
test suite is the proof it is not theoretical — every daemon fixture runs a `Listener` inside a
long-lived `cargo test` process that never exits between tests. The full live trace is in
`crates/gateway/src/lib.rs`, in `Listener::run`'s accept-thread doc.

**Q10 — A client's own liveness probe cannot tell "nothing is listening" from "something is
listening but paused", and that can put two live daemons on one SQLite database. → OPEN, raised
rather than resolved. Surfaced by adversarial review 2026-08-25 (gateway-crate-plan.md
Amendment A37, confirmed live with `kill -STOP`). Held by the maintainer, as a §6.4 ruling and
secondarily a §6.5 one.**

§6.4's probe classifies ANY failure — refused, timed out, non-200, mismatched body — as
`Stale`, with no distinction between "nothing is listening" and "something is listening but did
not answer inside `PROBE_TIMEOUT`" (2 s). `Listener::bind` binds the socket and publishes the
record before `Server`/`SessionStore` even exist and before the accept thread starts (§6.5
steps 1-4; `TcpListener::bind` already accepts into the kernel's own listen backlog), so once
bound, a connect always succeeds — only the read can time out. A daemon that is merely paused —
`kill -STOP`, swapped out under memory pressure, or blocked inside a slow `open_store` on a
large database — is therefore read as `Stale` by any client probing it during the pause, and
§6.5's client loop does exactly what it is specified to do: compare-and-delete the record, then
spawn a second daemon against the same `--db`.

Proven live: `kill -STOP` on a running daemon, then a second `hephaestus gui` invocation for the
same project, produces two live processes and one `hephaestus.db` — the registry now names only
the second daemon, but the first is still running, still holding its own open
`rusqlite::Connection`. Both specs are followed exactly; neither addresses the consequence.
server-crate.md §6.4.3 and gateway-crate-plan.md's Global Constraint 1 forbid a second
`SessionStore`/`rusqlite::Connection` at *thread* level, inside one process; nothing forbids it
at *process* level, across two. SQLite's own file locking is the only thing currently
preventing corruption — not this crate's design.

*The question, stated for the ruling:* should §6.4's `Stale` classification distinguish "no
response inside `PROBE_TIMEOUT`" from "connection refused / nothing listening" — e.g. a longer
grace probe, or a second confirming probe, before a client is licensed to delete a record and
start a competing daemon — or is relying on SQLite's own locking an accepted v1 answer, to be
revisited if remote (Q2) or multi-client (§2.3's deferred item) raises the stakes?

**Q11 — A registry key collision does not just prevent mis-attachment, as §6.1 says it does; it
denies `hephaestus gui` permanently, with no operator recourse. → RESOLVED 2026-10-02 by
state-dir.md §3: the key is hashed; the A38 diagnostic retired with it; formerly colliding
folders now get separate daemons (`formerly_colliding_folders_each_get_their_own_daemon`).
Was OPEN, raised rather than resolved: surfaced by adversarial review 2026-08-25
(gateway-crate-plan.md Amendment A38), held by the maintainer as a §6.1/§6.5 scoping
decision.**

`registry::key_for_cwd` is `cwd.replace('/', "-")`, so `/x/a/b` and `/x/a-b` collide on the
identical filename. §6.1 names this ambiguity and says the record's own canonical `cwd` field,
compared by §6.4, mitigates it — true as far as it goes: a caller asking about `/x/a-b` who
finds a record naming `/x/a/b` at that shared key reads `Discovery::Foreign`, never a wrong
`Live`/`Stale`. Mis-*attachment* really is prevented. What §6.1 does not say is what happens
NEXT: §6.5's client loop treats `Foreign` as an immediate, terminal refusal — "never overwrite"
— with no `--force`, no fallback key, no distinct-key retry. The second project is not merely
refused attachment to the first project's daemon (correct); it is refused `hephaestus gui`
entirely, forever, for as long as both directories exist.

Proven: two directories sharing a flattened key, `gui` in the first, then the second: `refusing
to overwrite it`, exit 1 — repeating identically on every later invocation, since nothing about
the situation changes on its own. `-` is not a rare character in project directory names
(`my-project`, any `feature-branch` checkout, ordinary `npm`/`cargo` convention); this is not a
contrived edge case.

One narrow, non-behavioral improvement is already implemented (Amendment A38): the `Foreign`
error message (`crates/cli/src/main.rs`'s `discover_or_start`) now names the collision
explicitly when the two cwds differ AND flatten to the same key, so an operator hitting this
sees the actual cause rather than needing to know `key_for_cwd`'s implementation to explain it
themselves. Nothing about the refusal itself changed.

*The question, stated for the ruling:* should a genuine registry-key collision get an escape
hatch — a `--force` that accepts the ambiguity a human has now confirmed is intentional, an
alternate flattening scheme that does not lose information (e.g. hashing, or escaping a literal
`-` before flattening `/`), or is a permanent refusal the correct v1 answer for a situation that
is rare in absolute terms even though the character that causes it is not?

**Q12 — An attaching client's `--config` is silently ignored when a daemon is already `Live`, and
`DaemonRecord` has no field that could catch it. → OPEN. Surfaced by plan Task 18 (2026-08-30) and
recorded in the experiments README's GUI row by plan Task 19; held by the maintainer, as a §6.2
record-shape ruling and secondarily a cli-crate.md §4 one.**

`run_attach` (`crates/cli/src/main.rs`) hands `config_path(args)` to **`spawn_daemon` only** — the
*start* arm of §6.5's discover-or-start loop. On the *attach* arm there is nothing to hand it to:
the daemon that is already running built its ingredients from whatever `--config` its own
invocation carried, and the second `hephaestus --config other.toml` in that directory attaches to
it and says nothing. The user gets a working TUI running under a configuration they did not ask
for, with no warning and no error.

**This is the first observable configuration-identity mismatch in this design, and §6.2's record
is the reason it is unobservable.** `DaemonRecord` carries `cwd`, `db`, `endpoint`, `secret`,
`pid`, `started_at`, `protocol_version`, `schema_version` and `server_version`
(`crates/gateway/src/registry.rs`). Every one of those exists so a mismatch can be *refused before
a socket is opened* — §8.3's table and `version_gate` do exactly that for the two version fields,
and §6.4's `Foreign` classification does it for `cwd` and `db`. There is **no `config` field**, so
there is no comparison to make and nothing to refuse on. The db divergence a `Foreign` record
already catches is the same class of problem; the config divergence is the one instance of it the
record cannot see.

It is also Q1's sharpest instance so far, and worth reading beside it: **Q1's inert flag does
nothing, and this one does something the operator did not ask for.**

*The question, stated for the ruling:* should `DaemonRecord` gain the config path (or a hash of
the resolved configuration, since the path alone does not capture `HEPH_OPENAI_*` overlays or a
file edited since startup) so an attaching client can refuse the way it already refuses a version
or `db` mismatch; should a mismatch merely *warn* and attach; or is "the daemon owns its
configuration, and a second client's `--config` is meaningless by construction" the correct v1
answer, in which case the flag should say so rather than be accepted in silence? Note that any
answer that compares more than a path has to decide what configuration *identity* means, which is
a wider ruling than this one field.

*Widened 2026-09-03 (mcp-plan.md Task 17, Amendment 4), [mcp.md](mcp.md) §4 and
mcp-plan.md Task 12.* `--mcp-config` joins `--config` in this gap, and raises its stakes: the
ignored file is the one naming which third-party processes may run. An ignored provider config is
a confusing turn failure; an ignored MCP config is a **permission** surface the user thought they
had changed. v1's answer is a printed warning naming the gap rather than a silent ignore, which is
honest and not a fix. The fix is `DaemonRecord` carrying the config paths — one field per path,
plus a mismatch refusal at attach time in the same place the protocol/schema version refusal
already lives (§8.3) — and it is owed to whichever item next touches the record.

**Q13 — A `SIGKILL`ed or `SIGTERM`ed daemon leaves its registry record behind; recovery is by the
next client's compare-and-delete, not by cleanup. → OPEN as a recorded, accepted gap rather than a
defect. Surfaced by plan Task 18's own test suite and, independently and first, by the web
client's Playwright harness (web-client-plan.md W7); recorded 2026-08-30 by plan Task 19; held by
the maintainer alongside Q9 and Q10, which it compounds.**

`impl Drop for Listener` (`crates/gateway/src/lib.rs`) delegates to `shutdown_idle`, whose
`registry_removed` guard performs the compare-and-delete on an ordinary exit — Amendment A33's
closure of the ordinary leak. **A signal bypasses `Drop` entirely**, so a daemon killed with
`SIGKILL` (uncatchable) or `SIGTERM` (uncaught — this crate installs no handler, and Global
Constraint 9 refuses the `libc` dependency that a portable one would want) leaves a record naming
a pid that no longer exists.

The design already recovers from it: §6.5's discover-or-start loop probes, classifies `Stale`, and
compare-and-deletes before starting a fresh daemon. That path is now pinned by
`bare_hephaestus_recovers_from_a_sigkilled_daemons_stale_registry_record`
(`crates/cli/tests/end_to_end.rs`) and by `gui_recovers_from_a_genuinely_stale_registry_record`
in the same file — and it was hit for real, before either test existed, by the web client's
Playwright harness, which now clears its own state directory between runs. So the *mechanism* is
sound and measured. What is recorded here is that it is a **recovery discipline, not cleanup**:
every client that touches this directory must implement it correctly, and the two independent
places it has already been rediscovered are the evidence that "the next client will handle it" is
a real obligation rather than an implementation detail.

It compounds two questions already open. **Q9** is the case where the record's socket still
answers after `run` returned, so the leaked record does not even classify as `Stale`. **Q10** is
the inverse — a *live* daemon that is merely paused classifies as `Stale` and gets its record
deleted out from under it. Q13 is the third route to the same family: **the record does not
describe reality, and only a client's probe can tell.**

*The question, stated for the ruling:* is next-client compare-and-delete the accepted v1 answer
(it is what shipped, it is tested, and it costs nothing until a client gets it wrong), or does the
daemon owe a signal handler — which means either a `libc` dependency Global Constraint 9 refuses
by name, or a self-pipe over `std::io` — to make the ordinary `SIGTERM` case clean up after
itself? `SIGKILL` is uncatchable either way, so no answer removes the recovery path; the question
is only whether the common case should stop relying on it.
