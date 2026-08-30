# Implementation Plan — `hephaestus-gateway`

Executable by implementer subagents working test-first. Nineteen tasks in dependency order; each
is self-contained given the Global Constraints plus that task's own text. The tree compiles and
`cargo test --workspace` is green **after every task**, not only at the end — sessions die
mid-flight, so every task must be independently re-launchable from a partially-built tree.

Spec: [docs/design/gateway-crate.md](../design/gateway-crate.md) (2026-08-23) — **authoritative**.
Its rulings are decided; this plan sequences them and does not re-decide them. Parent decision
record: [docs/design/gui.md](../design/gui.md), especially §0 (the hypothesis and its
measurement, binding) and §8 (the order of work). Upstream, all merged:
[server-crate.md](../design/server-crate.md) (every invariant is a precondition here, especially
§2.3 and §6.4.3), [cli-crate.md](../design/cli-crate.md) §4, [tui-crate.md](../design/tui-crate.md)
§2.1. Hard rules: [AGENTS.md](../../AGENTS.md), [CLAUDE.md](../../CLAUDE.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **GUI client (web + daemon)** row's
hypothesis is binding and Task 19 records this plan's half of its measurement.

**Scope.** Exactly two items from gui.md §8's global order:

| gui.md §8 item | What this plan owns | Tasks |
|---|---|---|
| **1 — the `gateway` crate** | WebSocket listener, per-boot secret + Host/Origin fence, daemon registry, embedded static assets, the `--listen` grammar, and the `log/export` removal (`PROTOCOL_VERSION` 2 → 3, spanning `protocol`/`server`/`cli`/`tui`) | 1–17 |
| **6 — TUI discover-or-start-then-attach** | bare `hephaestus` becomes a daemon client; `--no-daemon` keeps today's pipes | 18–19 |

Everything else in gui.md §8 belongs to a sibling plan:
[protocol-amendments-gui.md](../design/protocol-amendments-gui.md) owns items 2, 7 and 8 (plus
item 3), [web-client.md](../design/web-client.md) owns items 4 and 5. Item 6 is deliberately
sequenced **after** items 2–5, per gui.md §8's own note ("*Deliberately after the daemon has been
exercised by a second client, not before*"), which makes Part II's precondition a hard cross-plan
gate — stated in Global Constraint 20 and again at Task 18.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited — preconditions, not suggestions

1. **`Server` never crosses a thread boundary, and neither does `SessionStore`.** Dispatch is the
   thread that called `Listener::run`; the accept thread and the transient handshake threads hold
   neither (spec §2.1, §2.2; server-crate.md §6.4.3, §2.3). This is not a preference — `Server`
   holds an `Rc<RefCell<ControlInbox>>` during a turn (`crates/server/src/controls.rs:513-523`)
   and is therefore not `Send`. No `Arc<Mutex<Server>>`, no second `SessionStore`, no second
   `rusqlite::Connection`: spec §2.2's table rejects all three by name.
2. **`gateway` is not a dispatcher, not a store, not a second protocol, not a proxy** (spec §1.4).
   Its only protocol knowledge is that a frame is one line of UTF-8 ending in `\n` — the same
   knowledge `transport.rs` already encodes. No `match` on `Request`, no `ServerMessage`
   construction after the socket is up, no version check of its own (§ *Version accounting*
   below), no path rewriting.
3. **`server::transport` is untouched, byte for byte.** `serve`
   (`crates/server/src/transport.rs:108`), `serve_stdio` (`:271`), `write_message` (`:291`),
   `read_message` (`:334`) and `parse_line` (`:341`) all stay exactly where they are and keep
   their bodies (spec §10, §14). Exactly one exception, and it is a deletion: `serve_stdio`'s
   `log/export` precondition paragraph (`:270-280`), whose subject Task 2 removes (spec §9.3,
   §10 reason 4). A task that seems to need a change inside `transport.rs` is a plan defect to
   raise, not a licence.
4. **One admitted WebSocket connection at a time, refused loudly.** A second is fenced, secret-
   checked, upgraded, then closed with `Close(1013, …)` naming the stage that removes the limit
   (spec §2.3). Static asset requests stay concurrent. The mechanism is one `AtomicBool` and one
   `compare_exchange` in one place, so that gui.md §8 item 2 can **delete** it rather than change
   it (protocol-amendments-gui.md §7). Nothing else in this crate may learn that there is a
   connection count.
5. **The fence is unconditional and comes before everything else that could reject a request.**
   Bind `127.0.0.1` or `::1` only (Amendment A19 — this constraint previously said `127.0.0.1`
   only, which literally forbids `::1` even though this same plan's Task 10 accepts
   `ws://[::1]:0`) — any other bind, including any other member of the IPv4 `127.0.0.0/8` block
   such as `127.0.0.2`, is a typed `Listener::bind` error, never a warning; then `Host`, then
   `Sec-Fetch-Site`, then `Origin` — the whole fence precedes routing, and
   routing in turn precedes the secret check, because the secret's carrier is chosen by which
   route matched (spec §4.1 steps 4–6, §5.4; Amendment A16 — this constraint previously said
   "then the secret, and only then the route", which is backwards from what Task 5/6/4 actually
   implement and is corrected here in the same terms A16 corrects the spec in). Every rejection
   answers `403 Forbidden`, `Connection: close`, `Content-Type: text/plain`, body exactly
   `forbidden`, and names no failed check (spec §5.5). Static assets are unauthenticated and
   that is deliberate (spec §5.3).
6. **The secret is a type property, not a discipline** (spec §5.2). `Secret` has a hand-written
   `Debug` printing `Secret(<redacted>)`, no `Display`, no `Serialize` of its own; comparison is
   constant-time over the full length after a length check; it is never echoed in the `101`'s
   `Sec-WebSocket-Protocol`, never in a URL path or query, never in a log line. It reaches a
   browser only through a URL **fragment** (spec §5.6).
7. **Determinism reaches the wire here.** No `HashMap`/`HashSet` anywhere iteration order can
   reach an event, a serialized value, or a rendered string (CLAUDE.md; spec §4.2, §6.2, §7.1).
   The route table is a `&[(&str, Route)]` slice, the asset table is a sorted `&[Asset]` binary-
   searched, and `DaemonRecord` is a derived struct whose declaration order *is* its serialization
   order — never a map.
8. **Constants cite provenance, enforced by a test.** Every `pub const` lives in
   `crates/gateway/src/config.rs` with a comment containing the literal string `PROVENANCE:`
   naming a concrete incident or a peer-harness default, and a test reads that file's own source
   and fails without one (spec §11). This is `core::config`'s discipline copied verbatim
   (`crates/core/src/config.rs:1-6`, `every_constant_has_a_provenance_comment` at `:115-158`) —
   copied, not shared, so the rule stays auditable by reading one file per crate. "Seemed
   reasonable" is not provenance; `DISCOVERY_ATTEMPTS` is the one constant whose provenance is
   the literal string `PROVENANCE: NONE.` plus the reason it is invented (spec §11).

### Dependencies — the answer is no

9. **The boundary map's exact rows, and nothing else.** Task 1 applies spec §1.2 verbatim:

   ```python
   # ALLOWED
   "gateway": {"server", "protocol", "events"},
   "cli":     {"server", "protocol", "events", "tui", "gateway"},   # was: no "gateway"
   # EXTERNAL
   "gateway": {"tungstenite", "serde", "serde_json"},
   # DEV_ALLOWED — no row. See Constraint 10.
   ```

   `gateway` may name `server` where `tui` may not, because it *drives*
   `server::transport::serve`; `tui` speaks the wire alone (tui-crate.md §2.1,
   `scripts/check_boundaries.py:23`). `cli` gains `gateway` because it is the only crate that
   both starts a daemon and attaches to one (spec §1.2).
   **An unlisted dependency is a plan defect to raise, never a constraint to reinterpret.** If a
   task appears to need `libc`, `getrandom`, `httparse`, `sha1`, `base64`, `include_dir`,
   `rust-embed`, `url`, `tokio` or anything else, stop and report it: each is refused by name in
   spec §1.2, §4.1, §5.2, §7.1 or §8.5, with the reason.
10. **No `DEV_ALLOWED` row for `gateway` in this plan.** The layer-2 suite (Task 16) drives a real
    `Server` built from `EchoIngredients`, which `server` already re-exports
    (`crates/server/src/lib.rs:19` via `pub use dispatch::*`; `crates/tui/tests/end_to_end.rs:42-44`
    imports it that way), so unlike `tui` this crate's tests never name a `core` type (spec §1.2).
    web-client.md §10.2's `crates/gateway/examples/scripted_daemon.rs` **will** need one —
    `"gateway": {"core"}`, landing with web-client-plan.md Task 2 (its Amendment 4) at gui.md §8
    item 5, not here. See Amendment A5. Until then the crate genuinely has no dev-only internal
    edge, and a task that reaches for one is a plan defect to raise.
11. **No `[build-dependencies]`.** `check_boundaries.py:99-102` folds build-dependencies into
    `shipped_deps`, so a proc-macro embedder would have to be declared and defended like any other
    dependency — for a 40-line script. `build.rs` is std-only (spec §1.2, §7.1).
12. **No async runtime.** `std::thread`, `std::sync::mpsc`, and blocking syscalls only. No
    `tokio`, `async-std`, `futures`; no `tokio-tungstenite`, no `axum`. This is a workspace
    invariant (CLAUDE.md), not a preference, and it is not re-argued per crate (spec §2, following
    tui-crate.md §3's precedent). The thread census is fixed by spec §2.1: two permanent (accept,
    dispatch), one transient per accepted TCP socket, and the two `serve` already spawns per
    admitted connection. A task that wants a third permanent thread is a plan defect to raise.
13. **`cargo test --workspace` must never require Node.** A missing `web/dist` makes the asset
    table empty, the binary still builds, and `GET /` answers `503` with a plain-text body naming
    the build command (spec §7.1, §7.2; web-client.md §2.3 item 5). No `build.rs` may shell out to
    a JavaScript toolchain. This is load-bearing: `cargo test --workspace` is CLAUDE.md's gate and
    no other crate requires Node.

### Process — how a task is done

14. **Test-first.** Write the failing test, watch it fail, then implement. Inline
    `#[cfg(test)] mod tests` for everything in §13.1's table; integration suites in
    `crates/gateway/tests/` (Task 16) and the existing `crates/{cli,tui}/tests/` (Tasks 2, 18).
15. **No sleeps in tests. Anywhere.** Every wait is a blocking read with a deadline
    (`TcpStream::set_read_timeout`) or a `recv_timeout`, so a hang fails loudly with a message
    instead of hanging quietly (spec §13; the discipline `crates/tui/tests/end_to_end.rs:22`
    states — "loud deadlines instead of silent hangs"). `thread::sleep` in a test file is a defect
    even if the test passes. Timing-dependent constants (`IDLE_TICK`, the approval timeout, the
    probe timeout) are injected, never waited out.
16. **Crate lints and edition.** `crates/gateway/src/lib.rs` opens with `#![forbid(unsafe_code)]`
    and `#![deny(missing_docs)]`; edition 2024, default `cargo fmt` style (spec §1.2). Restated
    because this is the crate that parses attacker-shaped bytes and therefore the one where
    someone reaches for `unsafe` to skip a bounds check — every parse here is over `&[u8]` or
    `&str` with std's own bounds, and the one genuinely hostile parser (RFC 6455 framing) is the
    dependency.
17. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-gateway          # from Task 1 on
    cargo test --workspace                    # every task
    cargo clippy --all-targets -- -D warnings
    python3 scripts/check_boundaries.py
    ```
18. **Do not implement outside the task's listed files.** A type needed from a later task is a
    plan bug — report it rather than inventing it. A ruling the spec does not make is a question
    to raise, not a decision to take quietly.
19. **`PROTOCOL_VERSION` bumps by exactly one per commit that changes the vocabulary, and is never
    bumped ahead of a change** (protocol-amendments-gui.md §6.2). This plan bumps it exactly once,
    in Task 2. See § *Version accounting*.
20. **Part II (Tasks 18–19) has a hard cross-plan precondition:** gui.md §8 items 2, 3, 4 and 5
    must have landed. Item 2 in particular — until Amendment A deletes the `1013` refusal
    (Constraint 4), a TUI that attaches to the daemon cannot coexist with a browser tab, which is
    the exact failure spec §2.2 predicts ("*stage 1 cannot serve the browser and the TUI at
    once*"). Do not start Task 18 against a tree where `gateway`'s busy flag still exists.

---

## Version accounting

Three constants, all fail-closed, none with an N-1 window (server-crate.md §2.2, §5.2;
`crates/protocol/src/lib.rs:22-23`). Today: `protocol::PROTOCOL_VERSION = 3`
(`crates/protocol/src/lib.rs:49`), `events::SCHEMA_VERSION = 1` (`crates/events/src/lib.rs:42`),
`server::DB_SCHEMA_VERSION = 1` (`crates/server/src/schema.rs:14`).

*Amended 2026-08-23: this said `PROTOCOL_VERSION = 2` at `:37`. Task 2's removal of `log/export`
bumped the value to 3 and grew the constant's doc block, moving it to `:49` — the value went stale
the moment its own plan step landed, which is the same failure mode A17 records for line numbers.
A citation checker of the kind A17 suggests would not have caught this one: the line was wrong
about a **value**, not a location.*

**The global sequence**, folding this plan's bump into protocol-amendments-gui.md §6.1's table.
Its accounting is deliberately *relative* — "each amendment adds one to whatever it finds" (§6.2)
— and this plan's bump is the one that lands first, so every later bump counts from 3, not 2.

| Order | gui.md §8 item | Change | `PROTOCOL_VERSION` | `SCHEMA_VERSION` | `DB_SCHEMA_VERSION` | Owner |
|---|---|---|---|---|---|---|
| 1 | **1** | `log/export`, `Response::Exported`, `Capability::Export` **removed** (spec §9.3) | **2 → 3** | 1 | 1 | **this plan, Task 2** |
| 2 | 2 | Amendment A — `Notification::ApprovalResolved` | 3 → 4 | 1 | 1 | protocol plan |
| 3 | 3 | Amendment D — `models/list` — plus the workspace root on `Initialized` | 4 → 5 *(one commit)* | 1 | 1 | protocol plan |
| 4 | 4, 5 | `ts-rs` codegen; web client | no bump | 1 | 1 | web-client plan |
| 5 | **6** | **TUI discover-or-start-then-attach** | **no bump** | 1 | 1 | **this plan, Task 18** |
| 6 | 7 + 8 | Amendments B + C, batched | 5 → 6 | 1 → 2 | 1 → 2 | protocol plan |

**What can batch.** Only one thing, and it is not this plan's: protocol-amendments-gui.md §6.2
rules that B and C **may** share a commit, and recommends it, because each `SCHEMA_VERSION` bump
makes every existing session unreadable and each `DB_SCHEMA_VERSION` bump destroys the whole local
database — landing them apart costs a developer their working sessions twice for no benefit. If
they land apart, row 6 becomes 5 → 6 → 7 / 1 → 2 → 3 / 1 → 2 → 3. Row 3 is one commit and
therefore one bump; if the workspace root ships separately from `models/list`, it is two.

**Nothing in this plan batches.** Task 2's bump is the only vocabulary change across all nineteen
tasks: Tasks 1 and 3–17 add a transport and a listener, not a protocol (spec §14: "*Protocol
deltas in this change, stated honestly and in full: … Nothing is added*"), and Task 18 adds
nothing at all — which is the item-6 half of the §0 measurement (Task 19).

**What a mismatched client sees.** `initialize` answers `-32002` with
`ErrorData::VersionMismatch { which: Protocol, found, expected }`
(`crates/server/src/dispatch.rs:479-488`; `crates/protocol/src/error.rs:40, 85-92`), the connection
is never marked handshaken, and every subsequent method answers `NotInitialized`. Over a
WebSocket that arrives as an ordinary JSON-RPC error frame, **not** a close code: the gateway has
no protocol knowledge (Constraint 2) and must not add a version check of its own. There is exactly
one place a version is compared outside `server`, and it is not on the wire — `DaemonRecord`
carries `protocol_version` and `schema_version` so a *CLI* client can refuse a daemon it cannot
speak to **before** opening a socket (spec §6.2, §8.3's last failure row), comparing the record
against its own compiled constants. Both in-repo clients compile against `PROTOCOL_VERSION`, so
the in-repo cost of the bump is zero; the out-of-repo cost is a browser tab that must reload,
which web-client.md §4.2 already owns.

---

# Part I — gui.md §8 item 1: the `gateway` crate

## Task 1: Crate scaffold, the boundary rows, the constants, and the two pinned `tungstenite` calls

**Files:** `crates/gateway/Cargo.toml`, `crates/gateway/src/lib.rs`,
`crates/gateway/src/config.rs`,
`crates/gateway/src/{http.rs,route.rs,fence.rs,auth.rs,ws.rs,assets.rs,registry.rs,client.rs,listen.rs}`,
workspace `Cargo.toml`, `scripts/check_boundaries.py`.

Create `hephaestus-gateway` as a library crate: the Constraint 16 lint block, crate docs citing
spec §1, workspace membership, and **exactly** the dependency set of Constraint 9 —
`hephaestus-server`, `hephaestus-protocol`, `hephaestus-events`, `serde`, `serde_json`, and
`tungstenite = { version = "0.28", default-features = false, features = ["handshake"] }`.
`lib.rs` exposes crate docs and empty module skeletons (`http`, `route`, `fence`, `auth`, `ws`,
`assets`, `registry`, `client`, `listen`, `config` — spec §1.3's map) with no logic.

`config.rs` lands whole, in one place, because §11 is a rule about *auditability by reading one
file*: `SECRET_BYTES`, `PROBE_TIMEOUT`, `DAEMON_START_TIMEOUT`, `IDLE_SHUTDOWN`, `IDLE_TICK`,
`HEAD_READ_TIMEOUT`, `MAX_HEAD_BYTES`, `MAX_INBOUND_MESSAGE_BYTES`, `MAX_PENDING_HANDSHAKES`,
`DISCOVERY_ATTEMPTS`, `EXIT_DAEMON_EXISTS` — each with the value and the `PROVENANCE:` text spec
§11's table gives it, verbatim, including `DISCOVERY_ATTEMPTS`' `PROVENANCE: NONE.` and its
pointer to [Q5](#open-questions-and-where-each-one-goes).

**The boundary map edit and the starting state it creates.** Applying spec §1.2's rows to
`scripts/check_boundaries.py` (ALLOWED at `:14`, DEV_ALLOWED at `:33`, EXTERNAL at `:54`) before
`crates/gateway/` exists makes the script fail with `gateway: declared in ALLOWED map but missing
from crates/` and the matching EXTERNAL line (`check_boundaries.py:128-130`). **That failure is
this plan's starting state, not a defect** — the same state tui-crate-plan.md Global Constraint 6
documents — and this task clears it by landing the crate in the same change. Do the map edit and
the crate creation in one task for exactly that reason; do not split them.

**Q6 is resolved by this task, by compiling the two calls** (spec §16 Q6 demands it "before the
plan's first task"). Verified against the crate source in the local registry: in tungstenite
**0.28.0**, `tungstenite::handshake::derive_accept_key(&[u8]) -> String` is public at
`src/handshake/mod.rs:117` behind the `handshake` feature (its own doc names
`WebSocket::from_raw_socket` as the intended companion), and
`WebSocket::from_raw_socket(stream, Role::Server, Option<WebSocketConfig>)` is public and
ungated at `src/protocol/mod.rs:178`. The `handshake` feature pulls `data-encoding`, `http`,
`httparse`, `sha1`; the unconditional deps are `bytes`, `log`, `rand`, `thiserror`, `utf-8`. No
TLS feature is enabled. Record the pinned version in `Cargo.toml` and in §1.2's comment; the
`sha1` + `base64` fallback §16 Q6 names — and the two extra `EXTERNAL` rows it would cost — is
**not** needed.

**Tests first:**
1. `derive_accept_key(b"dGhlIHNhbXBsZSBub25jZQ==") == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="` — RFC 6455's
   own example, which is also the exact pair in spec §12(c)'s worked example. This is the Q6
   resolution as an assertion: it pins the API, the feature set and the version in one line, and
   it fails at compile time if a later bump moves either symbol.
2. `every_constant_has_a_provenance_comment`, reading `include_str!("config.rs")` — a direct port
   of `crates/core/src/config.rs:115-158`, including its "checked at least N constants" guard so
   the test cannot silently check nothing (Constraint 8).

**Done:** `cargo check --workspace` green; `python3 scripts/check_boundaries.py` returns to green
(the transient failure above ends here); `cargo doc -p hephaestus-gateway` builds with no
missing-docs error; `Cargo.lock` carries the pinned `tungstenite` and no TLS crate.

## Task 2: `log/export` leaves the wire — `PROTOCOL_VERSION` 2 → 3

**Files:** `crates/protocol/src/{request.rs,response.rs,rpc.rs,lib.rs}`,
`crates/server/src/{dispatch.rs,transport.rs}`, `crates/cli/src/{repl.rs,render.rs,command.rs}`,
`crates/tui/src/{command.rs,screens/session.rs,app.rs,render.rs}`,
`crates/tui/tests/end_to_end.rs`, `crates/cli/tests/end_to_end.rs`,
`docs/design/server-crate.md` (§10 Q7).

Spec §9 rules it, §9.1 gives the ruling, §9.3 gives the exact change list, and gui.md §6.2 (as
amended 2026-08-23) is the parent decision. **This task is atomic by construction** — deleting a
`Request` variant breaks four crates at once and there is no intermediate state where the tree
compiles — so it is one task and it must not be split. It lands before anything can accept a
network connection (Task 14), which is what gui.md §6.2 means by "must be fixed first".

`protocol`: delete `Request::ExportJsonl` (`request.rs:101-103`) and its arms in `capability()`
(`:195`), `session()` (`:224`), `method()` (`:247`), plus the `"log/export"` entry in `METHODS`
(`:272`) and the round-trip fixture at `:377-381`. Delete `Response::Exported` (`response.rs:90`,
`:283`). Delete `Capability::Export` (`rpc.rs:211`) and its entries in `v1_without_loop` (`:254`)
and `v1_with_controls` (`:284`) and its two occurrences inside
`v1_capabilities_split_matches_the_spec` (`:457`, `:475`).
`PROTOCOL_VERSION` 2 → 3 (`lib.rs:37`), with a `2 → 3` paragraph in the constant's own doc block
matching the style of the `0 → 1` and `1 → 2` ones already there (`lib.rs:22-36`), citing spec §9.

`server`: delete the dispatch arm (`dispatch.rs:596-601`) and fix the two docs and three tests
that name it (`:881`, `:2298`, `:2909`, `:2979-2984`, `:3063-3070`). **Keep**
`SessionStore::export_jsonl` (`store.rs:1213-1218`), its round-trip test (`:2726-2745`), and
`events::write_jsonl` (`crates/events/src/storage.rs:107-114`): they are the in-process API, and
what changes is that no wire request can reach them (spec §9.3). Delete `serve_stdio`'s
`log/export` precondition paragraph (`transport.rs:270-280`) — its subject is gone (spec §10
reason 4). Constraint 3 otherwise holds: no other byte of `transport.rs` moves.

`cli` and `tui`: `export <path>` (`crates/cli/src/command.rs:180-188`, handler at
`crates/cli/src/repl.rs:632-742`) and `/export <path>` (`crates/tui/src/command.rs:138-146`,
request at `crates/tui/src/screens/session.rs:242`, response at `crates/tui/src/app.rs:1277-1280`)
keep their argv/slash grammar and their `exported N events to PATH` notice, and become a
**page-and-write loop over `log/events`** from `Seq(0)`: `Request::GetEvents { session, from_seq,
limit, kinds: None }`, writing `serde_json::to_writer(&event)` then `b"\n"` per event, repeating
until a short page. Page size `500`, as a literal with a comment citing spec §12(e)'s worked
example — matching the existing `limit: 50` literals' style (`crates/cli/src/command.rs:356`,
`crates/tui/src/command.rs:263`); do **not** add a `pub const`, since the provenance test reads
only `core/config.rs` and `gateway/config.rs`. The TUI's loop must respect the one-request-in-
flight slot (tui-crate.md §3.1) — each page is a separate request, answered before the next is
sent, never pipelined. Delete `Capability::Export`'s label rows (`crates/cli/src/render.rs:484`,
`crates/tui/src/render.rs:245`).

Then amend server-crate.md §10 Q7 (`docs/design/server-crate.md:1403-1407`) in place, dated
2026-08-23, to **RESOLVED: removed** with a pointer to gateway-crate.md §9 — CLAUDE.md requires
the spec change in the same commit, and §9 explicitly calls Q7 "now forced".

**Tests first:**
1. `protocol`'s existing `methods_census` (`request.rs:594-618`) is the tripwire and needs no new
   test: it asserts `METHODS` and `method()` agree **in both directions**, so a half-finished
   deletion fails. Add one assertion that `Request::is_known_method("log/export")` is `false`.
2. A `server` transport-level test that a raw `{"jsonrpc":"2.0","id":3,"method":"log/export",…}`
   line answers **`-32601 MethodNotFound`** — the correct code for "not in this protocol version
   at all" (server-crate.md §5.6), and deliberately distinct from `-32000 NotYetServed`, which
   would falsely promise a later build serves it (spec §9.3, §12(f)).
3. Both capability tests — `v1_capabilities_split_matches_the_spec` (`rpc.rs:444`) and
   `v1_with_controls_partitions_the_same_universe` — stay green over the **smaller universe**:
   `Export` is in neither `served` nor `not_yet_served`, in either split, and the two splits still
   partition the same set.
4. `crates/tui/tests/end_to_end.rs`'s export assertion (`:435-526`) keeps asserting **the export
   file exists** — the file is now written by the client, which is the point (spec §9.3) —
   strengthened to assert every line decodes as an `Event` with `seq` ascending from 0, so
   "the client writes the same bytes" is proven rather than assumed.
5. The TUI coverage checklist (`crates/tui/tests/end_to_end.rs:1082-1099`) drops `"log/export"`
   from the 13-method REPL list and stays a **set equality** — the assertion is that the TUI
   emits nothing beyond the list, and removing a method must shrink both sides together.
   The canned `/export` reply at `:962-963` becomes a canned `log/events` page.
6. `crates/cli/tests/end_to_end.rs:123-172` keeps asserting the file's line count matches the
   reported count; only the mechanism underneath changes.

**Done:** `cargo test --workspace` green; `grep -rn "log/export\|Capability::Export\|ExportJsonl\|Response::Exported" crates/`
finds nothing outside a comment that says it was removed; `PROTOCOL_VERSION` is 3 and its doc
block explains why; server-crate.md §10 Q7 reads as resolved.

## Task 3: `http.rs` — reading and answering an HTTP/1.1 head

**Files:** `crates/gateway/src/http.rs`.

Spec §4.1 rules it. `parse_head(&[u8]) -> Result<RequestHead, HeadError>` and the response
writers, all pure. Hand-rolled `str` splitting, **no `httparse`**: this follows `endpoint_label`'s
no-url-crate precedent (tui-crate.md §5.8, `crates/cli/src/main.rs:435-445`), and it is not the
security-sensitive parser — that is the RFC 6455 frame codec, which is why *that* is the
dependency (spec §1.2). The head reader itself (the socket-facing loop that stops at
`\r\n\r\n`, caps at `MAX_HEAD_BYTES`, and bounds itself with `HEAD_READ_TIMEOUT`) is Task 11's;
this task owns the pure parse over a `&[u8]` the caller already has, plus the classification of
the four failures: over cap → `431`, malformed → `400`, missing terminator → a distinguishable
`Incomplete`, and timeout → close with no response (a slowloris gets nothing to parse).

`RequestHead` carries method, raw target, percent-decoded path, and the headers as a
`Vec<(String, String)>` with case-insensitive lookup — a `Vec`, not a map (Constraint 7).
Duplicate `Host` → `400`. Obsolete line folding → `400`. A header with no colon → `400`. A
malformed `%`-escape in the target → `400` (deepseek returns exactly that from its own
last-resort guard and keeps the process alive, `packages/host/webserver/src/index.ts:170-180`).

The response writers emit the status line, the headers, and the body for the fixed set this crate
answers: `101`, `200`, `403`, `404`, `405` (with `Allow`), `426` (with `Connection: Upgrade` and
`Upgrade: websocket`), `431`, `503`. They take a `&mut dyn Write` so they are testable against a
`Vec<u8>`.

**Tests first:** request-line variants (`GET / HTTP/1.1`, `HEAD`, `POST`, a missing version, a
two-token line); missing `\r\n\r\n`; a head one byte over `MAX_HEAD_BYTES`; duplicate `Host`;
obsolete line folding; a header with no colon; `%2e%2e%2f` decodes and `%zz` is `400`; header
lookup is case-insensitive and preserves duplicate-detection; each response writer's exact bytes,
including that a `403` body is exactly `forbidden` with `Connection: close` (Constraint 5) and
that `405` always carries the right `Allow`.

**Done:** the module compiles with no `use std::net`; every function is a pure function of bytes;
`grep -n 'HashMap' crates/gateway/src/http.rs` finds nothing.

## Task 4: `route.rs` — the §4.2 table

**Files:** `crates/gateway/src/route.rs`.

Spec §4.2: `route(method, path, has_upgrade_headers) -> Route` over a `&[(&str, Route)]` slice,
exact-match first and then the single fallback — a slice, never a map (Constraint 7). The third
argument is the one precomputed bit `/rpc`'s row needs — whether the request already carries a
valid `Upgrade: websocket` header — computed by `is_websocket_upgrade(&RequestHead)` in
`http.rs` (Task 3) and handed in by the caller; `route` parses no header list itself (Amendment
A13). `Route` names
`Upgrade` (`GET /rpc` with a valid `Upgrade: websocket`), `UpgradeRequired` (`GET /rpc` without
it → `426`), `Health` (`GET`/`HEAD /healthz`), `Reserved` (`/blob/{hash}`), `Asset`, and
`MethodNotAllowed { allow }`.

`/rpc` is an **exact path, never a prefix**. `/blob/{hash}` is **reserved and answered by
nothing** in v1: it is listed so it is reserved from the SPA fallback from day one, exactly as
openclaw reserves its namespaces (`src/gateway/control-ui-routing.ts:65-97`) — a stage-7 route
that stage 1 answers with `index.html` is a bug waiting for a schedule. It arrives with
`ContentBlock::Image` (gui.md §8 item 7; protocol-amendments-gui.md Ruling B3a; web-client.md
§2.3 item 6). Reserved means: not the SPA fallback, and not a `404` that a client could mistake
for a missing asset — answer `503` with the same "not in this build" shape the empty asset table
uses, or `404`; **choose one, name it in the module doc, and pin it with the test below**. The
spec reserves the route and does not name the answer; this plan's ruling is `404` (it is a route
that does not exist yet, and `503` is spec §7.1's reserved meaning for "the bundle was never
built").

**Tests first:** the whole §4.2 table as a table-driven test, one row per line of the spec's
table, including: `GET /rpc` with upgrade headers → `Upgrade`; `GET /rpc` without → `426` with
both headers; `POST /rpc` → `405 Allow: GET`; `GET`/`HEAD /healthz` → `Health`; `PUT /healthz` →
`405 Allow: GET, HEAD`; `/blob/abc123` → `Reserved` for every method; `/rpcx` and `/rpc/` are
**not** the upgrade route; `/sessions/01JD8` → `Asset`; `POST /` → `405 Allow: GET, HEAD`.

**Done:** adding a route means adding a row and a test row; the module has no knowledge of
whether an asset exists (that is Task 8) and no knowledge of auth (that is Tasks 5–6).

## Task 5: `fence.rs` — the DNS-rebinding gate

**Files:** `crates/gateway/src/fence.rs`.

Spec §5.4 rules it and §5.1 says why loopback is not a trust boundary. `FenceConfig { port,
dev_origin: Option<String> }`, `Verdict`, and `fence::decide(&RequestHead, &FenceConfig) ->
Result<Fenced, Verdict>` — pure, and applied to **every** request, upgrade and asset alike,
**before** routing, which in turn precedes the secret check (spec §4.1 step 4; Amendment A16 —
superseding this paragraph's original "before the secret check and before routing", which was
impossible for the reason A16 gives). `Fenced` is the zero-sized proof token `auth::check`
requires before it can be called at all.

In order: `Host` must be present and must be `127.0.0.1:PORT`, `localhost:PORT` or `[::1]:PORT`
for this listener's actual bound port — missing, unparsable, or anything else refuses, and this
check is unconditional because it is the DNS-rebinding gate. Then `Sec-Fetch-Site`, if present,
must not be the literal `cross-site`. Then `Origin`, if present, must equal `http://` + the
accepted `Host`, or the single `--dev-origin` value if one was named (spec §7.5) — **one value,
not a list, no wildcard, and no `Access-Control-Allow-Origin` is ever emitted**, because this is
an `Origin` allowlist and not CORS. An absent `Origin` passes: a non-browser client sends none,
and the Host fence above already bound the request.

The bind-address half of §5.4 point 1 is Task 11's (`Listener::bind` refuses any non-loopback
bind with a typed error); this module owns points 2–4.

**Tests first:** the full cross-product of `Host` × `Origin` × `Sec-Fetch-Site` from §13.1,
including — absent `Origin` passes; `Origin` present and mismatched fails; `Host: evil.com`
fails **even with a good secret** (the fence runs first, so this test constructs no secret at
all); `Host` naming the wrong port fails; `Host` absent fails; two `Host` headers never reach
here (Task 3 already `400`s them) and a test pins that ordering; `Sec-Fetch-Site: cross-site`
fails while `same-origin`, `same-site`, `none` and an absent header pass; `--dev-origin` admits
exactly one extra value and no wildcard, and does not widen `Host`.

**Done:** every branch returns a `Verdict` with no detail about which check failed (the *caller*
logs the failed check to the daemon log with the peer port and no header values, spec §5.5 — that
wiring is Task 11's); `decide` takes no `&Secret` and cannot.

## Task 6: `auth.rs` — `Secret`, the constant-time check, and the two carriers

**Files:** `crates/gateway/src/auth.rs`.

Spec §5.2 (the secret) and §5.3 (where it is checked). `Secret::mint()` reads exactly
`SECRET_BYTES` from `/dev/urandom` — a short read is a hard error, because a partially-filled
secret is worse than no daemon — and renders 64 lowercase hex characters. No `getrandom`
dependency: v1 is Unix-only by ruling (CLAUDE.md), so portability we have already declined is not
worth an `EXTERNAL` row (Constraint 9). Hex rather than base64url because RFC 6455 requires a
subprotocol name to be an RFC 7230 `token`.

`Secret` is the Constraint 6 type: hand-written `Debug` printing `Secret(<redacted>)`, no
`Display`, no `Serialize` impl of its own. Comparison is constant-time — a length check, then a
byte-wise XOR folded into one accumulator over the full length, compared once. `subtle` is not a
dependency; the fold is six lines (codex uses `constant_time_eq_32`,
`app-server-transport/src/transport/auth.rs:283-290`; openclaw a constant-time
`verifyPairingToken`, `src/infra/pairing-token.ts:14-17`; hermes `hmac.compare_digest`,
`hermes_cli/web_server.py:15436-15441`; opencode's plain `===` is the outlier, three to one).

`auth::check(&Fenced, &RequestHead, &Secret, Carrier) -> Result<Authenticated, Verdict>` accepts
**two carriers, one comparison** (the `&Fenced` witness parameter and the `Result` return are
Amendment A16 — `check` cannot be called without a value only `fence::decide`'s `Ok` arm
produces):

- **`Sec-WebSocket-Protocol`** on `/rpc` (spec §5.3). The client requests `hephaestus.v1` and
  `hephaestus.auth.<64 hex>`; the server checks the second and echoes back **only**
  `hephaestus.v1`, so the secret is never written into the response. The grammar is a
  comma-separated token list with optional whitespace; a missing `hephaestus.v1`, a missing
  `hephaestus.auth.` token, more than one auth token, or a non-hex/wrong-length payload all
  refuse.
- **`Authorization: Bearer <64 hex>`** on `/healthz` (spec §6.4: the probe is "`GET /healthz` with
  the record's secret in an `Authorization: Bearer` header"). §5.3's ruling sentence names only
  the subprotocol carrier because it is written about the *upgrade*; §4.2 makes `/healthz`
  "auth-gated like everything else" and a plain `GET` has no subprotocol to ride. Recorded as
  Amendment A10 rather than left implicit.

Never per frame, never in the URL path or query (spec §5.3's rejected-alternatives table names
what `?token=` cost opencode and jcode). Static assets are never checked.

**Tests first:** missing subprotocol header; a subprotocol list without `hephaestus.v1`; wrong
secret; right secret; **a secret of the right length differing only in the last byte** (the
constant-time path — the test asserts the verdict, not the timing); uppercase hex is refused;
a 63- and a 65-character payload refused; the echoed subprotocol is exactly `hephaestus.v1` and
**never** contains the secret; `Authorization: Bearer <good>` passes on the health carrier and a
subprotocol carrying the same secret does **not** satisfy the health carrier (and vice versa);
`Secret`'s `Debug` renders `Secret(<redacted>)`; the type has no `Display` (a compile-fail note
in the module doc, plus a test that `format!("{:?}", secret)` contains none of the hex); and
`mint()` twice yields different values of exactly 64 lowercase hex characters.

**Done:** `grep -n 'Display' crates/gateway/src/auth.rs` finds only the prose saying there is
none; no function in the module takes or returns the raw bytes as a `String` that could be
formatted by accident.

## Task 7: `ws.rs` — the `101`, the two adapters, and the control frames

**Files:** `crates/gateway/src/ws.rs`.

Spec §3 rules the framing and §2.4 rules the write mutex. This is the module that turns a
WebSocket into the `(impl BufRead + Send, impl Write + Send)` pair `serve` already takes
(`crates/server/src/transport.rs:108`).

The `101`: compute `Sec-WebSocket-Accept` with `derive_accept_key` (pinned in Task 1), write the
response head with Task 3's writer, then take the socket over. No re-read of the socket: neither
a `GET` nor an upgrade has a body, so `upgrade` never goes back to the stream looking for more
of the *request* (spec §4.1). That is not the same claim as "nothing is left to hand the codec"
— a client may pipeline its first frame into the same `write` as the upgrade request, and the
caller's own head-reading loop can legitimately have some of it already in a buffer by the time
`upgrade` runs (Amendment A26, M3, security review 2026-08-23). `upgrade` therefore takes that
buffer's tail as an explicit `leftover: Vec<u8>` parameter and builds the *read-side* codec with
`WebSocket::from_partially_read(stream, leftover, Role::Server, Some(websocket_config()))`
rather than `from_raw_socket`, which silently discarded it. The *write*-side codec has nothing
analogous to receive and stays on `from_raw_socket(stream, Role::Server, Some(websocket_config()))`.

`WsWrite` is the cloned `TcpStream` plus the tungstenite frame writer, behind `Arc<Mutex<_>>`.
**The lock is taken for the duration of one frame write and never across a blocking read** (spec
§2.4). This is not the shared-state mutex server-crate.md §2.3 refuses: it serializes a *file
descriptor* so two threads cannot interleave the bytes of two frames — there is no invariant a
caller could forget. The read half is an owned handle from `TcpStream::try_clone()`.

`WsReader: Read` yields each text frame's payload followed by a **synthetic `\n`**, so the
caller's `BufReader` makes `read_until(b'\n')` yield exactly one line. `WsWriter: Write` buffers
until `\n`, then emits one text frame carrying the bytes before it — exact rather than heuristic,
because `write_message` is the only producer and it writes the JSON, then `b"\n"`, then flushes
(`crates/server/src/transport.rs:302-304`). `flush()` with a non-empty, newline-free buffer is a
**defect**: return `InvalidData` rather than emit a partial frame — a tripwire, not a tolerance.

**Read leniently** (spec §3.1): a frame carrying newline-joined messages is accepted (the reader
appends its `\n` and `read_until` simply yields several lines), and a payload's trailing newline
is not a frame (`serve`'s reader already skips blank lines by NDJSON convention,
`crates/server/src/transport.rs:180-183`). This is free — `serde_json` and `JSON.stringify` both
escape a literal newline inside a string, so splitting on `\n` is safe by construction — and
being strict would mean *adding* three special cases. The module doc must name spec §3.1 **and
Objection O1**, so that "hermes says there are no framing differences" cannot come back and turn
the lenient read into a strict one; the docstring O1 is about is falsified by its own code.

Control frames, spec §3.3's table exactly: `Text` → payload + `\n`; `Binary` → `Close(1003,
"text frames only")` then EOF; `Ping` → `Pong` with the same payload, written through the mutex;
`Pong` → ignored; `Close` → echo `Close` then EOF (so `serve` observes EOF and returns `Ok(())`,
the same termination contract as a closed pipe, `transport.rs:103-107`); over
`MAX_INBOUND_MESSAGE_BYTES` → `Close(1009, "message too large")` then EOF; invalid UTF-8 in a text
frame → `Close(1007, "invalid utf-8")` then EOF — deliberately *stricter* than stdio, because RFC
6455 makes a text frame's UTF-8 validity part of the framing contract. **No keepalive pings in
v1** (spec §3.3, [Q4](#open-questions-and-where-each-one-goes)). Continuation frames are
reassembled by tungstenite up to the cap; the adapter never sees a partial message.

**Tests first, over an in-memory duplex (no socket):** one message per frame; **two newline-joined
messages in one frame** yield two lines (the §3.1 lenient read); a payload with a trailing
newline yields no blank line; a message split across continuation frames arrives whole; a binary
frame produces `Close(1003)` then EOF; a `Ping` produces a `Pong` with the same payload; a
message over the cap produces `Close(1009)`; invalid UTF-8 produces `Close(1007)`; `flush()` with
a newline-free buffer returns `InvalidData`; a `Close` from the peer is echoed and then the
reader EOFs; and — the framing thesis — a `ServerMessage` written through `write_message` into a
`WsWriter` produces exactly one text frame whose payload has **no trailing newline** and parses
back with `read_message`.

**Done:** `WsReader` and `WsWriter` satisfy `Send`; the U+2028 escape in `write_message` is
untouched (spec §3.4 — it is dead on this transport and stays, because the lenient read means a
client *may* newline-split a payload and because the two transports' bytes must not differ);
`grep -n 'thread::sleep' crates/gateway/src/ws.rs` finds nothing. Two criteria added on review
(2026-08-23; Amendments A8, A9 below): `upgrade` clears any read deadline the caller left on the
socket — Task 11's handshake thread bounds the head read with `HEAD_READ_TIMEOUT` via
`set_read_timeout`, which sets `SO_RCVTIMEO` on the socket itself and therefore survives
`try_clone()` into both halves undisturbed unless `upgrade` clears it first — pinned by a test
asserting `read_timeout()` is `None` on both halves afterward (Amendment A8); and the internal
`adapters(read_half, write_half, role: Role)` constructor takes its `Role` explicitly rather than
hardcoding `Role::Server`, and is `pub(crate)` rather than private to this module, so Task 13's
`connect` can build a `Role::Client` pair from it without duplicating this module's framing —
`upgrade` itself always passes `Role::Server` (Amendment A9).

## Task 8: `assets.rs` + `build.rs` — the embedded bundle and the SPA fallback

**Files:** `crates/gateway/build.rs`, `crates/gateway/src/assets.rs`,
`crates/gateway/Cargo.toml` (the `build = "build.rs"` line).

Spec §7 rules it. A **std-only** `build.rs` (Constraint 11) walks `web/dist` in sorted order and
emits `pub static ASSETS: &[Asset]` of `include_bytes!` entries; `Asset { path, mime, bytes }`;
lookup is a **binary search over the sorted slice**, never a `HashMap` (Constraint 7). The root
resolves as `$HEPH_WEB_DIST` or `$CARGO_MANIFEST_DIR/../../web/dist`, and the script emits
`cargo:rerun-if-changed=` for the root and its entries.

**A missing `web/dist` is not a build failure** (Constraint 13): the table is empty, the binary
builds, and `GET /` answers `503` with a plain-text body naming the build command
(`cd web && npm run build`). `web/` does not exist in this repo today and will not until gui.md
§8 item 4, so **every task in this plan runs against an empty table** — which is exactly the state
the constraint exists to keep working.

Status codes, spec §7.2's table: hit → `200` + MIME; `HEAD` on a hit → `200` with
`Content-Length` and no body; non-`GET`/`HEAD` → `405 Allow: GET, HEAD`; path traversal (`..`,
absolute, or a decoded segment escaping the root) → `403`; miss with an extension in the
static-asset set → `404`; miss otherwise → `200 index.html`; empty table → `503`. Traversal
cannot escape anything (the lookup key is a slice index, not a path join) and is still refused,
because a request containing `..` means something and answering `404` hides an attempt.

SPA fallback is **extension-gated** (spec §7.3): the static-asset set is
`.js .mjs .css .json .map .svg .png .jpg .jpeg .gif .webp .avif .ico .txt .wasm .woff .woff2
.webmanifest`, and `.html` is **deliberately excluded** so a client-side route ending in `.html`
still resolves. openclaw is the harness that split it (`src/gateway/control-ui.ts:1284-1291`,
`control-ui-static.ts:161-178`); the blanket form deepseek and opencode ship turns a deleted chunk
into `Uncaught SyntaxError: Unexpected token '<'` inside the bundle, pointing at nothing.

Caching (spec §7.4): `Cache-Control: public, max-age=31536000, immutable` for anything under
`/assets/`; `Cache-Control: no-cache` for everything else, `index.html` included. No `ETag`, no
`Last-Modified`, no conditional requests, no compression. A **configured** root (`--assets DIR`,
Task 11) never gets the immutable header, because immutable caching is only safe for a root whose
naming is our contract (openclaw, `control-ui-static.ts:224-232`).

**Tests first, against a fixture table** so the suite never requires a built bundle: hit; miss
with a listed extension → `404`; miss without one → `index.html`; `.html` miss → `index.html`
(the openclaw exclusion); `..`, `/../etc/passwd`, `%2e%2e%2f` and an absolute target → `403`;
`HEAD` on a hit has the right `Content-Length` and an empty body; `POST` → `405`; **empty table →
`503` and the body names the build command**; `/assets/index-b41f9c2a.js` gets the immutable
header and `/index.html` gets `no-cache`; MIME is right for every extension in the set; and a
`build.rs` unit test (or a fixture-directory test of the emitting function) that the generated
slice is sorted, so the binary search is sound.

**Done:** `cargo test --workspace` green **with no `web/` directory present**; no
`[build-dependencies]` in `crates/gateway/Cargo.toml`; `python3 scripts/check_boundaries.py`
still green (it folds build-dependencies into `shipped_deps`, `check_boundaries.py:99-102`).

## Task 9: `registry.rs` — the record, the exclusive publish, discovery and the probe

**Files:** `crates/gateway/src/registry.rs`.

Spec §6 rules it, and gui.md Q2 (RESOLVED) is the parent. `$HEPH_STATE_DIR` (default
`~/.hephaestus`) `/daemons/<flattened-path>.json`, one file per project directory, named by the
canonicalized absolute path with every `/` replaced by `-`; the record also carries the canonical
path, and a reader that finds a mismatch treats the entry as **`Foreign`, not stale**. The whole
module is pure over an **injected root** so the tests never touch the real state directory
(spec §1.3).

`DaemonRecord` is spec §6.2's struct (Amendment A20 strikes this section's former "verbatim" —
`#[derive(Clone, PartialEq, Serialize, Deserialize)]` + `#[serde(deny_unknown_fields)]`; `Debug`
is hand-written, not derived, and redacts `secret`, the same rule extended to every type that
transports the record's raw bytes), every field required, declaration order is
serialization order (Constraint 7). Every field must have a named reader: `cwd` and `db` are read
by §6.4's `Foreign` check, `endpoint` and `secret` by `connect`, `pid` and `started_at` by §6.3's
compare-and-delete, `protocol_version`/`schema_version`/`server_version` by §8.3's
refuse-before-connecting row. (jcode's `sessions: Vec<String>` is the counter-example spec §6.2
names — a field that exists because it seemed useful. `hephaestus daemons`, mentioned in §6.2's
`pid` doc, is not in this plan; `pid`'s reader is compare-and-delete.)

**Publish is exclusive and atomic:** `daemons/` created `0700`; `<key>.json.tmp.<pid>` created
with `OpenOptions::mode(0o600)` **at create time**, written, `sync_all`, closed;
`std::fs::hard_link(tmp, <key>.json)` — which fails `EEXIST` atomically on POSIX and *is* the
whole mutual exclusion, with no lock file to leak and no window in which a partial record is
visible; then `remove_file(tmp)`. `rename` would be wrong: it silently overwrites, which is
exactly the property we need it not to have. Mode `0600` comes from `OpenOptions::mode()`, never
a `chmod` afterwards (jcode's TOCTOU window, `registry.rs:86-87`).

**Removal is compare-and-delete:** re-read, confirm the record decodes and its `pid` and
`started_at` match ours, then unlink. A daemon must never delete a successor's entry.

**Discovery** returns `Live | Absent | Stale { record, raw } | Foreign(record)`, with `Stale`
carrying the exact bytes read so the caller can compare-and-delete without a second race. The
probe is `GET /healthz` with the record's secret in `Authorization: Bearer`, plain HTTP, no
upgrade, bounded by `PROBE_TIMEOUT`; live iff `200`, the body decodes, `product == "hephaestus"`,
and `cwd` matches the record's. **Liveness is connect-and-probe, never a PID check** (spec §6.4):
`kill(pid, 0)` needs `libc`, `/proc` is Linux-only, and neither answers the question — a recycled
PID reads as alive, a live PID on a wedged process reads as healthy. The probe being auth-gated is
what makes it safe on a recycled port.

**The health body**, which spec §4.2 defers to §6.4 without naming its fields: exactly
`{"product":"hephaestus","cwd":"…"}`, a derived struct, nothing else — because those are the only
two fields §6.4 reads and §6.2's own rule is that every field has a named reader. Recorded as a
plan ruling in the module doc.

**Permissions on the state directory** (spec §6.7): `daemons/` created `0700` and, if it already
exists, **verified** — not a symlink, owned by the current uid, not group- or other-writable —
with any failure a hard error naming the path and the offending bit. Records are re-checked on
read; looser bits are **refused, not repaired**, because a file someone else could have written is
a file someone else may have written. Provenance: OpenSSH's `StrictModes`.

**Tests first, over a temp `HEPH_STATE_DIR`:** publish/read round trip; the created file's mode is
exactly `0600` and the directory's exactly `0700`; a second `publish` of the same key returns
`Taken` and leaves the first record **byte-identical** (the `hard_link` exclusivity, proven
without spawning anything); `remove_if_unchanged` refuses when the bytes differ and succeeds when
they match; a record whose `cwd` differs reads as `Foreign`; a record whose `db` differs reads as
`Foreign`; a record missing a field does not decode; an unknown field does not decode
(`deny_unknown_fields`); a group-writable `daemons/` is refused; a symlinked `daemons/` is
refused; a `0644` record is refused on read; `DaemonRecord`'s `Debug` **does not contain the
hex secret**; and a probe against a closed port returns `Stale` carrying the raw bytes. The probe
tests use a `TcpListener` on `127.0.0.1:0` bound and immediately dropped for the closed-port case
and a deadlined blocking read for the answered case — never a sleep (Constraint 15).

**Done:** the module names no absolute path outside a default that the injected root overrides;
`grep -n 'HashMap' crates/gateway/src/registry.rs` finds nothing; no test writes outside its temp
root.

## Task 10: `listen.rs` and `GatewayConfig` — the `--listen` grammar

**Files:** `crates/gateway/src/listen.rs`, `crates/gateway/src/lib.rs` (`GatewayConfig`,
`GatewayError`).

Spec §8.1. `listen::parse(&str) -> Result<Endpoint, ListenError>` over codex's grammar, of whose
four values we take two and refuse the other two **by name rather than by "unsupported"**:

| Value | v1 |
|---|---|
| `stdio://` | accepted — the default, so `hephaestus serve` is unchanged (spec §10) |
| `ws://IP:PORT` | accepted, **loopback IP only**; the remainder parses as a literal `SocketAddr`, so **a hostname is an error** — a hostname is a thing DNS can move (spec §5.1) and the fence's whole job is to pin the authority. `PORT 0` binds ephemeral. |
| `unix://[PATH]` | **refused**, with a message saying what it would buy (filesystem permissions are a real trust boundary where a loopback port is not, and the browser cannot use one) — [Q2](#open-questions-and-where-each-one-goes) |
| `off` | **refused** — codex has it because its listener is a side channel of an interactive session; ours is the entire job of `serve`, so "serve, but do not" is incoherent |

Errors quote the offending value and list the accepted forms, in codex's style: ``unsupported
--listen URL `ws://example.com:80`; expected `stdio://` or `ws://IP:PORT` with a loopback IP``.

`GatewayConfig` is the plain-data struct Task 11 consumes and Task 14 builds from argv: bind
`SocketAddr`, canonicalized `cwd`, absolute `db` path, state-directory root, asset source
(embedded or `--assets DIR`), `dev_origin: Option<String>`, and `idle_shutdown:
Option<Duration>` (`None` = `off`). `GatewayError` is the crate's typed error, and it must
distinguish the case `cli` maps to `EXIT_DAEMON_EXISTS` (spec §6.5 step 3) from every other
failure.

**Tests first:** every accepted and refused value from §8.1, each with its error text —
`stdio://`; `ws://127.0.0.1:53411`; `ws://127.0.0.1:0`; `ws://[::1]:0`; `ws://0.0.0.0:8080`
refused as non-loopback; `ws://192.168.1.5:8080` refused as non-loopback;
`ws://localhost:8080` refused as **a hostname**, with the error naming DNS; `ws://example.com:80`
refused; `unix:///tmp/h.sock` and bare `unix://` refused with the message naming what it would
buy; `off` refused; a garbage string refused. Every error message contains the offending value
and the two accepted forms.

**Done:** `parse` is total and returns no `panic!`; `GatewayConfig` derives `Debug` and its
`Debug` contains no secret (it holds none — the secret is minted inside `Listener::bind`).

## Task 11: `Listener` — bind, accept, admit, and the `1013` refusal

**Files:** `crates/gateway/src/lib.rs`.

Spec §2.1 (the thread census), §2.3 (one connection at a time), §4.1 (the head read), §5.4 point 1
(the bind fence), §5.5 (the rejection log), §2.5 (`TCP_NODELAY`).

`Listener::bind(GatewayConfig) -> Result<Listener, GatewayError>` performs §6.5's daemon-side
steps 1–3: bind `127.0.0.1` only (**any other bind, including `0.0.0.0` and a LAN address, is a
typed error, not a warning** — deepseek refuses the same thing with the reason written out,
`packages/bundle/web-app/src/startup.ts:69-71`), resolve the port after `:0`, mint the `Secret`,
and `hard_link`-publish the record via Task 9. `EEXIST` returns the `GatewayError` variant `cli`
maps to `EXIT_DAEMON_EXISTS`, **before any store is opened** — that is the mutual exclusion: the
loser never opens SQLite, so two writers never exist even transiently. `bind` exposes the
**resolved endpoint** so `cli` can print the ready line (Amendment A2); it does **not** expose the
`Secret` — nothing on the `serve` path needs it, the record on disk is how a client learns it, and
a getter is a leak waiting for a `dbg!` (Constraint 6).

`Listener::run(&mut Server) -> Result<(), GatewayError>` is called on the **dispatch** thread and
starts the accept thread. The accept thread owns the `TcpListener`, an `Arc<Secret>`, the
`&'static` (or `--assets`-backed) asset table, and the busy flag; it sets `TCP_NODELAY` on every
accepted stream (spec §2.5 — `write_message` flushes per frame, and Nagle interacting with delayed
ACK adds up to 40 ms per token during a `StreamDelta` burst; hermes disables it for the same
reason, `tui_gateway/ws.py:268-283`) and spawns one **transient handshake thread** per socket,
bounded by `MAX_PENDING_HANDSHAKES`.

The handshake thread does exactly spec §4.1's six steps and then **ends**: read the head (capped
by `MAX_HEAD_BYTES`, bounded by `HEAD_READ_TIMEOUT` as a wall-clock deadline over the whole read
— Amendment A25, M2, security review 2026-08-23, correcting this paragraph's own prior wording:
`set_read_timeout` is re-armed to the remaining time before every individual `read()`, not armed
once and trusted as `SO_RCVTIMEO` to bound the loop on its own, which under-bounded a peer that
trickled data slower than `HEAD_READ_TIMEOUT`; over cap → `431`, timeout → close with no
response), parse it (Task 3), fence it (Task 5), route it (Task 4), auth it (Task 6) — in that
order, not fence-then-auth-then-route as an earlier version of this plan had it: `auth::check`'s
`Carrier` is chosen by which route matched, so routing must run first (Amendment A16) — and then
either write a static response and close, or write the `101` and hand a `WsConn` to dispatch over
a channel, together with whatever bytes the same read that completed the head also pulled in
past its terminator (Amendment A26, M3) — a client may pipeline its first WebSocket frame into
the same `write` as the upgrade request. `HEAD_READ_TIMEOUT` is `SO_RCVTIMEO` on the socket
itself for its very first read of this step — not a property of this step alone — Task 7's
`upgrade` is what clears it before handing the socket to `WsReader`/`WsWriter`, so an admitted
connection is not left carrying a deadline scoped only to the head it already read (Amendment
A8). **It does not stay for the connection's life** — threads 4 and 5 of the census are spawned
inside `server::transport::serve`, not by this crate.

**The `1013` refusal** (Constraint 4, spec §2.3): after the fence and the secret check and
**before** writing the `101`, `compare_exchange(false, true)` on one `AtomicBool`; on failure
write the `101` anyway and immediately `Close(1013, "busy: one client at a time until
multi-client lands (gui.md §8 stage 2)")`. `compare_exchange` makes the admission decision exact —
no rendezvous-channel race about whether dispatch happens to be blocked in `recv`. The dispatch
thread clears the flag when `serve` returns. Refusing *after* the upgrade is deliberate: a
browser's `WebSocket` surfaces a failed handshake as a bare `error` event with no status and no
body, so a pre-upgrade `503` is indistinguishable from "daemon is down", while a close frame
carries a code and a UTF-8 reason that reaches `onclose`.

Dispatch's loop: `admitted_rx.recv_timeout(IDLE_TICK)`; on a `WsConn`, call
`server::transport::serve(&mut server, BufReader::new(ws_reader), ws_writer)` — the same call
`cli::run_tui` makes over pipes (`crates/cli/src/main.rs:385`) — and clear the busy flag when it
returns. The idle clock that the `recv_timeout` drives is Task 12.

`/healthz` is answered by the handshake thread from data `bind` already resolved (Task 9's
two-field body). Every rejection is **counted and logged to the daemon log with the peer port,
the failed check, and no header values** (spec §5.5) — a rejection you cannot see is a rejection
you cannot debug.

**Tests first (real `TcpListener` on `127.0.0.1:0`, deadlined reads, no sleeps):**
`bind("0.0.0.0:0")` and `bind` on a LAN address both return the typed error and open no socket;
`bind` twice for the same cwd — the second returns the `EXIT_DAEMON_EXISTS` variant and the first
record is byte-identical; a `GET /` reaches the asset path with no secret; a `GET /rpc` with a
good `Host`/`Origin`/secret gets a `101` whose `Sec-WebSocket-Accept` matches `derive_accept_key`
and whose `Sec-WebSocket-Protocol` is exactly `hephaestus.v1`; a head that never terminates is
closed at `HEAD_READ_TIMEOUT` with **no bytes written**; a head over `MAX_HEAD_BYTES` gets `431`;
`TCP_NODELAY` is set on the accepted stream; and the handshake thread has exited by the time the
`101` is observable (assert the thread count, or a `JoinHandle` that has returned).

**Done:** `grep -n 'AtomicBool' crates/gateway/src/lib.rs` finds exactly one — so gui.md §8 item 2
deletes it rather than untangling it (Constraint 4); `Server` is named in exactly one function
signature (`run`) and never moved; no `unsafe`, no `HashMap`.

## Task 12: Idle shutdown and the registry lifecycle in `run`

**Files:** `crates/gateway/src/lib.rs`.

Spec §6.6. The daemon exits when it has had **no admitted connection AND no running turn** for
`IDLE_SHUTDOWN`. Shutdown is a **clean return from `Listener::run`** — the registry entry is
compare-and-deleted (Task 9), the store is dropped by its owner, the process exits `0`.
`--idle-shutdown off` disables it; `--idle-shutdown SECONDS` overrides it (the flag is parsed in
Task 14; `GatewayConfig` already carries the value from Task 10).

The clock is driven by the dispatch thread's `admitted_rx.recv_timeout(IDLE_TICK)` — the same
mechanism the TUI uses to mint `AppEvent::Tick` without a third thread (tui-crate.md §3.3) — and
is **not** a sleep, which is what keeps Constraint 15 satisfiable in the test below.

Provenance and the two failure modes the ruling steers between are already in spec §6.6 and in
`config.rs` (Task 1): jcode takes 300 s but `process::exit`s from its monitor tick over in-flight
work, terminating a headless mid-turn session at five minutes
(`crates/jcode-app-core/src/server.rs:1807-1808`); codex has no idle shutdown at all, which is
right for a daemon a human installs and wrong for one a bare `hephaestus` starts implicitly.
**We take the number and refuse the mechanism.** "No turn running" is part of the idle predicate,
and the exit is a return, not a `process::exit`.

The "no running turn" half is observable without new `server` API: dispatch is the thread that
calls `serve`, so a turn is running exactly when `run`'s own loop is inside `serve` — the
`recv_timeout` cannot fire while a connection is being served. The predicate is therefore "the
`recv_timeout` has fired `IDLE_SHUTDOWN / IDLE_TICK` consecutive times with no admitted
connection since the last one". State this in the module doc; it is the reason the design needs
no hook into `core` and no change to Constraint 3.

**Do not delete the "no running turn" conjunct as dead code.** Under Constraint 4's one-connection
limit it is implied by "no admitted connection" — a turn cannot run without one, and a client that
disconnects mid-turn still leaves `run` blocked inside `serve` until the turn closes durably
(server-crate.md §6.4.3's disconnect row, `crates/server/src/transport.rs:206-232`). It stops
being implied at gui.md §8 item 2, when connections are multiplexed and a turn can outlive the
connection that started it. Spec §6.6 states it because that is when jcode's failure — a headless
mid-turn session terminated at five minutes — becomes reachable here too.

**Tests first:** (1) constructed with `--idle-shutdown 0` and an injected `IDLE_TICK`, `run`
returns and the registry entry is gone, **with no connection ever admitted**; (2) with an
injected short `IDLE_SHUTDOWN`, a connection admitted and then closed resets the clock — `run`
returns only after the full window *following* the disconnect, and the test proves the reset by
asserting the elapsed tick count, not the wall clock; (3) `run` does **not** return while a turn
is in flight (a scripted connection holding the socket open through a `turn/submit`, released by
the test, not by a timer); (4) `--idle-shutdown off` never returns on its own and the test ends by
dropping the listener; (5) the registry entry is compare-and-deleted, not blindly unlinked — a
hand-substituted successor record with a different `started_at` survives the shutdown.

**Done:** `cargo test -p hephaestus-gateway` green with no `thread::sleep` anywhere in the crate;
`IDLE_TICK` and `IDLE_SHUTDOWN` are injectable through a documented test-only seam (the pattern
`Server::set_approval_timeout` established, server-split-plan.md Task 10's amendments), so no test
waits 300 seconds.

## Task 13: `client.rs` — `connect` and `probe`

**Files:** `crates/gateway/src/client.rs`.

Spec §8.3 step 2 and §6.4. This is the half `cli` uses to attach and to health-check, and it must
be usable without a terminal.

`connect(endpoint, &Secret) -> Result<(impl BufRead + Send + 'static, impl Write + Send),
GatewayError>` (accurate again as of Amendment A29 — `client.rs`'s implementer could not honor
this at the time, for the reason recorded there, and used a locally-defined `ConnectError`
instead; A29 folds it back into `GatewayError`) opens the TCP stream, sets `TCP_NODELAY`, writes the upgrade request — `Host` set
to the endpoint's authority, `Sec-WebSocket-Version: 13`, a fresh `Sec-WebSocket-Key`, and
`Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.<64 hex>` — reads and validates the `101`
(including that `Sec-WebSocket-Accept` matches and the negotiated subprotocol is exactly
`hephaestus.v1`), and returns Task 7's adapters, built with `Role::Client` — `ws::adapters` takes
an explicit `role: Role` parameter for exactly this caller and is `pub(crate)` rather than
private to `ws` for the same reason (Amendment A9). Passing the wrong role here is not cosmetic:
a `Role::Server` pair would emit unmasked frames RFC 6455 requires a client to mask, and would in
turn reject the server's own correctly-unmasked replies. The `'static` bound matters:
`hephaestus_tui::run`
moves the read half onto its own reader thread (`crates/tui/src/lib.rs:243`,
`run<R: BufRead + Send + 'static, W: Write>`), and an owned `WsReader` satisfies it. A `403`
answer must surface as a *distinct* typed error from a connection refusal, because Task 15's
discover-or-start loop treats them differently.

`probe(&DaemonRecord) -> bool` (corrected by Amendment A29 — not implementable as `-> Discovery`
from a single record alone, since `Discovery::Foreign`/`Live`/`Stale` all need directory context
a bare record lacks) is Task 9's probe, exposed here for `cli` and bounded by `PROBE_TIMEOUT`; as
of Amendment A28, a one-line re-export of `registry::probe` rather than a second implementation
of it.

**Tests first:** against a `TcpListener` the test drives by hand (deadlined reads, no sleeps) —
`connect` sends both subprotocols and the auth one carries the secret; a server answering `403`
yields the auth-failure error and no socket is returned; a server answering `101` with a wrong
`Sec-WebSocket-Accept` is rejected; a server echoing the **secret** back in
`Sec-WebSocket-Protocol` is rejected (the client must not accept a server that leaks it); a
connection refusal yields the connect-failure error; and a full round trip against Task 11's own
`Listener` — `connect`, write one `initialize` line, read the reply — proving the two halves fit
(landed as a real test rather than an `#[ignore]`d placeholder by Amendment A30, once Task 11's
`Listener` existed in the same file this task's own text already assumed it would).

**Done:** `client.rs` names no `Server` type and opens no database; the returned pair satisfies
`Send + 'static` on the read half (a compile-time assertion in the test module).

## Task 14: `cli` — `hephaestus serve --listen ws://…`, the four flags, and the daemon's startup order

**Files:** `crates/cli/src/main.rs`, `crates/cli/Cargo.toml`, `crates/cli/tests/end_to_end.rs`.

Spec §8.1, §8.4, §8.5, §6.5. This is the task after which the listener is reachable, which is why
Task 2 had to land first (gui.md §6.2).

Four more `--flag VALUE` linear scans in the shape of `db_path`/`config_path`
(`crates/cli/src/main.rs:94-104`, `:116-126`) — `--listen`, `--assets`, `--dev-origin`,
`--idle-shutdown` — and no parser. **cli-crate.md §4's no-`clap` ruling is respected** (spec §8.4):
the rule was about *grammar*, not flag count, and nothing here needs subcommand-scoped flags,
short options, `=`-joined values, or repetition. The moment one of those is wanted, the rule is
repealed deliberately in its own change rather than eroded.

`run_serve` (`crates/cli/src/main.rs:240-257`) branches on the parsed endpoint:

- `stdio://` (the default, and the value of a bare `hephaestus serve`) — **byte-identical to
  today**: `serve_stdio(&mut server)`, no `Listener`, no threads 1 and 3 of the census (spec §2.1,
  §10). This is a completion criterion, not an aspiration.
- `ws://IP:PORT` — spec §6.5's daemon-side order, exactly: `Listener::bind` (bind, mint,
  publish) → on the `EEXIST` error, `ExitCode::from(EXIT_DAEMON_EXISTS)` **before opening the
  store** → `open_store` + `server_for` (`main.rs:221-227`, unchanged: every production server is
  built with the control inbox) → print **exactly one line** to stdout,
  `hephaestus-daemon ready ws://127.0.0.1:PORT` → `Listener::run(&mut server)`. **The daemon never
  writes to stdout again**: everything else goes to `daemons/<key>.log`, which is the child's
  stderr. See Amendment A2 for why the ready line is printed before `run` rather than after the
  accept thread starts, and Amendment A3 for why it is **not** the JSON line web-client.md §2.3
  item 7 asks for.

Spawning (spec §8.5), used by Tasks 15 and 18: `std::process::Command` on `current_exe()` with
argv `serve --listen ws://127.0.0.1:0 --db <abs> [--config <abs>] [--idle-shutdown …]`,
`stdin: null`, `stdout: piped`, `stderr:` the append-opened `daemons/<key>.log`, and
`CommandExt::process_group(0)`. That is **not** `setsid()`: the child survives a `Ctrl-C` in the
parent's terminal but not a `SIGHUP` from a closing one. Both jcode
(`crates/jcode-app-core/src/server/socket.rs:267`) and codex
(`app-server-daemon/src/backend/pid.rs:173-183`) call the real `setsid()` through `libc`; we
decline the dependency (Constraint 9) and accept the weaker detachment, because a hung-up daemon
becomes a stale entry the next invocation deletes (spec §6.5) — [Q3](#open-questions-and-where-each-one-goes).
The parent's `read_line` on the child's piped stdout is the readiness signal, bounded by
`DAEMON_START_TIMEOUT`: **no polling, no sleep**, and an EOF-without-ready is an unambiguous
failure reported with the last few KiB of the log file.

`print_help` (`main.rs:128-160`) gains the `serve` flags. CLAUDE.md's "Running the binary" block
gains the `--listen` line in the same change.

**Tests first:** (1) each of the four flag scans, in the unit-test shape `config_path`'s already
have (`main.rs:491-511`); (2) `hephaestus serve` with no `--listen` still takes the stdio path — assert
on the parsed endpoint, since the topology itself is unchanged; (3) an invalid `--listen` value
exits `FAILURE` with the §8.1 error text on stderr and opens **no** store and **no** socket
(so a typo never creates a database); (4) the second `serve` for the same cwd exits exactly
`EXIT_DAEMON_EXISTS` and the first daemon's record is untouched — a real two-process test over a
temp `HEPH_STATE_DIR`, with the loser's exit code read from `Child::wait`; (5) the ready line is
exactly one line and matches `hephaestus-daemon ready ws://127.0.0.1:<port>`, and nothing further
arrives on stdout for the daemon's lifetime (read to EOF with a deadline after killing it);
(6) a failed start puts the child's real error in front of the user — the parent's message
contains the tail of the log file, not "failed to start server".

**Q1 must be surfaced by this task, not fixed** (spec §8.4, §16 Q1). The flag scans read the whole
argv, so `hephaestus repl --listen ws://…` accepts and ignores a flag that means nothing there —
a pre-existing property pinned by `flag_scans_ignore_a_leading_verb`
(`crates/cli/src/main.rs:617-633`), and at odds with `parse_invocation`'s own refusal to let a
typo'd verb fall through (`main.rs:49-58`). Extend that test to cover the four new flags so the
property stays *pinned* rather than merely true, and report Q1 to the maintainer with the spec's
own candidate answer — "an unknown or misplaced `--flag` is an error", a much smaller change than
a parser, which would also catch `--continue` on `repl`. **Do not implement it here**: it is a
cli-crate.md §4 decision, not a gateway one.

**Done:** `cargo test --workspace` green; `python3 scripts/check_boundaries.py` green with `cli`'s
new `gateway` edge; `hephaestus serve` with no flags behaves byte-identically to the previous
commit (assert by running the existing `crates/cli/tests/end_to_end.rs` suite unmodified).

## Task 15: `cli` — `hephaestus gui`, discover-or-start, and the browser handoff

**Files:** `crates/cli/src/main.rs`, `crates/cli/tests/end_to_end.rs`.

Spec §8.2, §6.5, §5.6. `gui` is one more arm on `parse_invocation`'s five-arm match
(`crates/cli/src/main.rs:59-69`) — a separate verb rather than a flag on `serve`, because it does
the opposite thing: `serve` *is* the daemon, `gui` *finds or starts* one and then exits.

```
hephaestus gui [--db PATH] [--config PATH] [--no-open]
```

The discover-or-start loop is spec §6.5's client side, **bounded and sleepless**:

```
for attempt in 0..DISCOVERY_ATTEMPTS:
    Live(r)               -> attach/print; return
    Foreign(r)            -> error naming BOTH cwds (and both db paths); change nothing; return
    Stale { record, raw } -> registry.remove_if_unchanged(&raw)?; continue
    Absent                -> spawn (Task 14) and block on the ready line:
                               Ok(endpoint) -> re-read the registry; attach
                               LostRace     -> continue        # EXIT_DAEMON_EXISTS
                               Died(tail)   -> error with the tail; return
error: "could not reach or start a daemon for <cwd> after N attempts"
```

A lost `hard_link` race is recognised by the child's **exit code**, never by string-matching its
error message — jcode does the latter (`server_start_matches_existing_server`,
`socket.rs:380-434`) and a distinct exit code costs nothing and cannot drift.

Then print `http://127.0.0.1:PORT/#k=<64 hex>` to **stdout** and hand it to `open` (macOS) /
`xdg-open` (Linux); `--no-open` prints only. The secret rides a **URL fragment**, which never
reaches the server, never lands in an access log, and never rides a `Referer` (spec §5.6;
openclaw's mechanism, `src/commands/control-ui-handoff.ts:143-160`). The URL goes to stdout so a
failed opener leaves the user something to paste. **This task answers web-client.md §13 Q7 and
§12.6** — the credential-delivery mechanism the client spec could not settle — and its completion
includes recording the choice in gui.md §6.1 (web-client.md §12.6's own recommendation).

**Tests first:** (1) `parse_invocation` gains `gui` and a typo'd `guii` is still
`Invocation::Unknown` (extend `crates/cli/src/main.rs:594-615`); (2) the loop's decision table as
a unit test over an injected `Discovery` sequence — `Live` attaches on attempt 0; `Stale` deletes
then retries; three consecutive `Stale`s exhaust `DISCOVERY_ATTEMPTS` with the named error;
`Foreign` returns immediately, names both cwds, and **deletes nothing**; `Absent` → `LostRace` →
`Live` attaches on the second attempt; (3) a two-process race test: two `gui` invocations in one
temp cwd produce exactly one daemon and both print the same endpoint; (4) the printed URL's
fragment is the record's secret and the **path is `/`** — assert the secret appears after `#` and
nowhere before it, so a future refactor cannot move it into a query; (5) `--no-open` spawns no
opener process.

**Q5 must be surfaced by this task** (spec §16 Q5, §11's `PROVENANCE: NONE.`). `DISCOVERY_ATTEMPTS`
exists only because a daemon that loses the `hard_link` race exits without knowing the winner's
endpoint. The four-line fix — the loser reads the winner's record and prints
`hephaestus-daemon exists ws://…` before exiting, so its parent attaches on the first pass and
both the constant and the loop disappear — is **not** implemented here, because it introduces a
read of a file another process wrote milliseconds ago, and §6.4's compare-and-delete discipline
exists precisely because that read is where staleness bugs live. Instrument instead: log the
attempt number on every retry, and report to the maintainer how often the loop consumed more than
one attempt. Task 19 records the answer.

**Done:** `cargo test --workspace` green; `hephaestus gui --no-open` in a fresh temp directory
starts a daemon, prints one URL, and exits `0`; running it a second time prints the same URL and
starts nothing.

## Task 16: Layer 2 — real socket, real `Server`, eight tests

**Files:** `crates/gateway/tests/gateway_e2e.rs`.

Spec §13.2, verbatim, in this order. A real `TcpListener` on `127.0.0.1:0`, a real `Server` over
a temp-file database with `EchoIngredients` (`crates/server/src/lib.rs:19`), and a real WebSocket
client built from `tungstenite` — already a normal dependency, so the test client costs nothing
(Constraint 10: no `DEV_ALLOWED` row is needed). The temp-path and cleanup helpers are the ones
`crates/tui/tests/end_to_end.rs:62-85` already uses — **copied, not shared**, for the reason
stated there (no shared test crate exists). Constraint 15 governs every wait.

1. **The wire is unchanged** — the crate's whole thesis. `initialize` → `session/create` →
   `log/append` → `stream/subscribe`; assert the `stream/event` frames arrive in order, one per
   frame, and that the `initialize` reply's `capabilities` are **byte-identical** to what the same
   `Server` advertises over `std::io::pipe()`. Same dispatcher, same frames, different socket.
2. **The fence over a real socket.** `101` with a good `Host`/`Origin`/secret; `403` with
   `Host: evil.com`; `403` with a cross-origin `Origin`; `403` with `Sec-Fetch-Site: cross-site`;
   `403` with a wrong secret; the `403` body is exactly `forbidden` and leaks nothing about which
   check failed.
3. **Static assets over a real socket**, against a fixture table so the suite never requires a
   built bundle: `200` for `index.html`; `403` for `/../etc/passwd`; `404` for
   `/assets/missing.js`; `200 index.html` for `/sessions/abc`; `405` for `POST /`.
4. **Busy refusal.** Two clients; the second gets `101` then `Close(1013, …)` whose reason names
   gui.md §8's multi-client stage; **the first is undisturbed and completes a `log/append`
   afterwards**.
5. **Registry lifecycle end to end.** `Listener::bind` → publish → probe returns `Live` → drop →
   the entry is gone. Then: hand-write a record naming a closed port, probe it, assert `Stale`,
   assert `remove_if_unchanged` deletes it. (This test is why the Playwright suite of gui.md §8
   item 5 can depend on the daemon: its lifecycle is provable before a browser does.)
6. **Idle shutdown**, as Task 12's tests but through the public surface: `--idle-shutdown 0` with
   an injected `IDLE_TICK` returns and removes the entry with **no connection ever admitted**;
   separately, it does not return while a turn is in flight.
7. **`log/export` is gone.** `{"method":"log/export",…}` over the socket answers `-32601`. Pinned
   here as well as in `protocol` (Task 2) because the transport's classification
   (`crates/server/src/transport.rs:341-389`) is what a client actually observes.
8. **Client half round trip.** `gateway::connect(endpoint, secret)` returns a pair; drive an
   `initialize` over it and assert the reply. This is the code path Task 18 hands to
   `hephaestus_tui::run`, exercised without a terminal.

Deliberately **not** in this suite: turns, approvals, steering, interrupts. Those are pinned
frame-for-frame by `crates/server/tests/streaming_e2e.rs` against the same `handle_emit`, and
re-asserting them here would test `server` through a longer pipe. The gateway's claim is that the
pipe is transparent, and test 1 is that claim.

**Done:** the suite runs with no `web/` directory, no Node, and no sleep; `cargo test --workspace`
green; every test names the spec section it pins in its doc comment.

## Task 17: Documentation closure for item 1

**Files:** `docs/design/gateway-crate.md` (§15, §16, and the stale stage numbers),
`docs/design/gui.md` (§6.1, §9 Q5), `docs/design/server-crate.md` (§10 Q7 — verify Task 2's
amendment), `CLAUDE.md`, `crates/gateway/src/lib.rs` docs, `scripts/check_boundaries.py`
(verify-only).

Apply the [Amendments this plan requires](#amendments-this-plan-requires) section below, in place
and dated 2026-08-23 in the style gateway-crate.md and gui.md already use for same-day
amendments. Specifically: A1 (the stale gui.md §8 stage numbers), A2 (§6.5's ready-line ordering),
A3 and A4 (**verify only** — web-client-plan.md's Amendments 5 and **7** already carry the same
resolutions; confirm the two plans still agree and that web-client.md §2.3 item 7 and §10.2 were
actually corrected. *Corrected 2026-08-25: this line said "Amendments 5 and 4". Amendment 5 is
A3's counterpart and Amendment **7** is A4's; web-client-plan.md's Amendment **4** is **A5**'s
counterpart, the `DEV_ALLOWED` row*), A5 (`DEV_ALLOWED` is "none **in stage 1**", not "none"), A6 (§1.2's
transitive list), A7 (§16 Q6 marked RESOLVED with the pinned version and the two symbol
locations), A10 (§5.3's two carriers).

Mark §16 Q6 resolved. Leave Q1, Q2, Q3, Q4, Q5 and Q7 open, each with the task that surfaced it
named in its own text — a question that no longer says who is holding it is a question that has
been dropped.

`CLAUDE.md`: add `gateway` to the crate-graph table with its `May depend on` cell (`server`,
`protocol`, `events`) and one sentence on what it is; add the `--listen` line to "Running the
binary"; add `hephaestus gui`. The `log/export` sentence, if any, must already be gone from
Task 2.

**Q7 is surfaced here, to the maintainer, with an analysis rather than an invention** (spec §16
Q7). gui.md §4.3 requires the web client's `NOT_PORTED` table to be **enforced by a test**, and
the gateway has the analogous list with no table: `unix://` (Q2), `off`, keepalive (Q4), reconnect
(Q4), outbound backpressure (§2.5), token coalescing (§2.5), Ed25519 pairing (§5.7), `ETag` and
compression (§7.4), multi-client (§2.3). The honest finding is that **no mechanical enforcement is
constructible here**: jcode's test works because two tables must stay disjoint over the same
keyspace (`jcode-desktop2/src/keymap.rs:645-663`), and a transport crate's deferrals have no
second table to be disjoint from. Recommend the experiments README as the home — it is already
where deferred capabilities live and where Task 19 writes — and let the maintainer rule. Do not
invent a census test that asserts nothing.

**Done:** no doc references a task or behaviour that shipped differently; `cargo test --workspace`,
clippy and `check_boundaries.py` green; every `Q` in §16 either says RESOLVED with how, or says
which task surfaced it and to whom.

### Task 17 — completion record (2026-08-25)

**Applied in place** (`docs/design/gateway-crate.md` unless noted): **A1** (seven sites, three
more than A1 itself named — see below), **A2** (§6.5's daemon-side list gains the
inverted-steps-5-and-6 clause; the shipped `cli` already does it that way), **A5** (§1.2's
`DEV_ALLOWED` paragraph), **A6** (§1.2's `EXTERNAL` comment: `byteorder` struck, version pinned,
"largest" → "second-largest after `ratatui`'s ~50"), **A7** (§16 Q6 marked RESOLVED with the
pinned version and both symbol locations), **A32** (§2.2 — *not* in A32's own "Applies to" list,
see below), **A33** (§1.3, §6.3, §6.6), **A34** (§1.3, §2.3), **A36** (§7.1, §13.2 test 3).
`docs/design/gui.md`: §6.1 gains an "implemented as decided" note; §9 Q2 and Q5's `§E`/`§F`
pointers corrected. `CLAUDE.md`: `gateway` row added, `cli` row given its real dependency set,
`DEV_ALLOWED` sentence corrected, `hephaestus gui` added. `crates/gateway/src/lib.rs`: three doc
comments cross-reference the new spec §16 Q9 (doc comments only; `cargo fmt -p
hephaestus-gateway` clean).

**Verified as already correct, no change needed:** **A10** (§5.3 already carries the two-carrier
ruling, dated 2026-08-23), **server-crate.md §10 Q7** (already `RESOLVED: removed (2026-08-23)`
with the full gateway-crate.md §9 handoff — Task 2 did it), and **CLAUDE.md's `log/export`
sentence** (there is none; the word "export" does not appear in the file).

**A3 / A4 — verified, and the answer is that half of each is NOT done.** The two *plans* still
agree: gateway A3 ≡ web-client-plan.md Amendment 5, and gateway A4 ≡ web-client-plan.md
Amendment **7** (Task 17's own text said "Amendment 4"; corrected above). But the *spec* was not
corrected, in either case:

- **`web-client.md` §2.3 item 7 still reads "The daemon prints one machine-readable line on
  listen"** — unscoped, so it still contradicts gateway-crate.md §6.5's "exactly one line, then
  never writes to stdout again" and still asks the shipped binary to put a secret on stdout.
  Amendment 5's replacement text (scoping it to `examples/scripted_daemon.rs`) is unapplied.
- **`web-client.md` §10.2 still spawns `--listen 127.0.0.1:0`** — a bare `IP:PORT`, which
  §8.1's grammar refuses by design; `listen::parse` would reject it today.

Both are owned by **web-client-plan.md's Task 2**, which has not run (no `web/` directory, no
`crates/gateway/examples/`). Nothing for this plan to do beyond keeping §6.5 as written, which
it does — recorded here so the two unapplied corrections are not mistaken for applied ones.

**A32 applied beyond its own "Applies to" list.** A32 corrected Global Constraint 1 and
`lib.rs`'s docs but did not name `gateway-crate.md` §2.2 — which carried the *same* disproved
claim, twice: the prose *"It is also literally true of the type: … so `Server` is not `Send` and
could not be moved even if we wanted to"* and the rejected-alternatives row *"It also does not
compile: `Rc<RefCell<_>>` inside `ControlInbox` makes `Server` `!Send`."* Both are false —
`tests::server_itself_compiles_as_send` compiles. Corrected in place with A32's ruling; the
conclusion (`Server` never crosses a thread boundary) stands, its reason is now discipline, not
the type system.

**A35 → spec §16 Q9, not Q8.** A35 says it raises a question "without inventing a Q8". Q8
already exists — added 2026-08-23 from the `crates/tui` review of Task 2 (the client-side
`/export` loop's cancellability and buffering) — so the post-shutdown-socket-window question is
recorded as **Q9**, with A35's four refused mechanisms costed in it and the live trace left in
`Listener::run`'s own accept-thread doc.

**Stale citations found and fixed** (every one re-checked against the tree on 2026-08-25;
`crates/cli/src/main.rs` was under concurrent edit by Task 15, so its citations were converted to
**symbol names with no line numbers** rather than renumbered):

| Where | Was | Now |
|---|---|---|
| gateway-crate.md §3.2 | `crates/cli/src/main.rs:308-311` (a `}`) | `crates/cli/src/main.rs`'s `run_tui` |
| gateway-crate.md §8.3 | `crates/cli/src/main.rs:350-403` (a `HEPH_STATE_DIR` error) | `crates/cli/src/main.rs`'s `run_tui` |
| gateway-crate.md §8.4 | `db_path` `:94`, `config_path` `:116`, `continue_flag` `:110`, `parse_invocation` `:59`, its doc `:49-58` (real: 115, 137, 130, 80, 74-79) | symbol names only; plus "three linear argv scans" corrected — Task 14 added four more — and the stale "five-arm `match`" count dropped (it is seven arms) |
| gateway-crate.md §8.4 | `flag_scans_ignore_a_leading_verb` at `:617-633` (real: `:1354`) | symbol only |
| gateway-crate.md §8.4 | `main.rs:51-58` for the typo'd-verb doc (real: `:74-79`) | `parse_invocation`'s own doc |
| gateway-crate.md §12 | `crates/cli/src/main.rs:385` (the `READY_LINE_PREFIX` doc) | `crates/cli/src/main.rs`'s `run_tui` |
| gateway-crate.md §9.3 | `handler at crates/tui/src/app.rs:1277-1280` (a bare `}`) — the one A17 explicitly flagged and left "for a maintainer to rewrite" | `App::issue_export` / `ExportState` / `App::take_export_effect` in `crates/tui/src/app.rs` (verified at `:897`, `:199`, `:925`) |
| gateway-crate.md §16 Q1 | `crates/cli/src/main.rs:620`, `main.rs:49-58` | symbol names only |

**A1 covered three sites it did not name, plus one inside a row it did.** Beyond §1's seam
table, §2.2, §4.2, §8.3 and §14: **§1's preamble** said web-client.md is "stage 4" (it is item
**5**); **§1.2** cited the `ts-rs` drift test as "stage 3" (item **4**); **§13.2**'s closing said
the Playwright suite is "stage 4" (item **5**); and §4.2's `/blob` row restated the same number a
second time as "a stage-6 route" (item **7**). All resolved through gui.md §8's own renumbering
table. Every remaining "stage N" in the spec is stage 1 or stage 2, which the table leaves
unchanged.

**Other corrections made while closing:**

- **gateway-crate.md's Status line said "spec, pre-implementation."** The crate has shipped
  (Tasks 1–14, 16). Rewritten to name what landed and what is still only specified (§8.2, plan
  Task 15; §8.3, plan Task 18). Task 19 still owns the experiments-README row and any
  "specified → implemented" wording elsewhere.
- **§9.3's change list read as a present-tense instruction** for a deletion that already landed,
  and four of its ranges now hold unrelated live code (`request.rs:100-103` is `Subscribe`'s doc;
  `dispatch.rs:596-601` is the `Subscribe` arm; `rpc.rs:211` is `Capability::TurnExecution`;
  `render.rs:245` is its label). A17 ruled deliberately that such citations are **not**
  renumbered, since nothing current matches what they quote — that ruling is kept, and a reading
  note now says so at the head of §9.3 so nobody follows the list into the wrong code.
- **CLAUDE.md's crate table omitted `gateway` entirely and gave `cli` the wrong dependency set**
  (missing `gateway`, which `scripts/check_boundaries.py` has allowed since Task 1), and its
  `DEV_ALLOWED` sentence said "just `tui`'s test-only `server` edge" when the map is
  `{"tui": {"server", "core"}}`. All three corrected.

**Left for someone else, deliberately:**

- **`scripts/check_boundaries.py`'s own note is now stale in one clause.** Its
  `EXTERNAL["gateway"]` comment ends *"(corrected per gateway-crate-plan.md A6; spec §1.2's
  byteorder is stale until Task 17.)"* — A6 is applied, so that second clause should go. This
  task's brief makes that file **verify-only**, so it is recorded here rather than edited. One
  clause, no behaviour.
- **protocol-amendments-gui.md §7** restates gui.md §8's pre-amendment item list and needs the
  same A1 correction from its own plan's owner (A1 says so; unchanged here).
- **web-client.md §2.3 item 7 and §10.2**, per A3/A4 above — web-client-plan.md Task 2.

**Q7's answer, for the maintainer.** Written into spec §16 Q7 in full. In short: **no mechanical
enforcement is constructible for this crate**, and the reason is structural. jcode's
`ported_and_unported_lists_do_not_overlap`
(`../jcode/crates/jcode-desktop2/src/keymap.rs:1116-1124`, tables at `:223` and `:645-663`)
asserts only that no chord is in both `PORTED` and `NOT_PORTED` — it works because two tables
partition one enumerable keyspace. The gateway's nine deferrals (`unix://`, `off`, keepalive,
reconnect, outbound backpressure, token coalescing, Ed25519 pairing, `ETag`/compression,
multi-client) have **no second table** and are not drawn from any closed vocabulary; the only
test constructible over a one-table list is a census, which fails when someone edits the list and
passes when someone forgets it — the exact inverse of gui.md §4.3's purpose. **Recommendation:
the experiments README, where deferred capabilities already live under a hypothesis and a
measurement plan and where Task 19 already writes.** Not decided here; no census test invented.

**What Task 17 verified, and what it did not.** Verified: every in-repo `file:line` citation in
`gateway-crate.md`, in both its `crates/…/x.rs:N` and bare `x.rs:N` forms, resolved against the
current tree — the peer-harness citations
into `../jcode`, `../codex`, `../openclaw`, `../opencode`, `../deepseek-harness`, `../hermes-agent`
and `../t3code` were **not** swept, except the two jcode `NOT_PORTED` ones Q7 leans on, which
were, and the A17-ruled "where deleted content used to live" citations, which were checked and
deliberately left; tungstenite 0.28.0's two symbol locations, read out of the vendored source; A6's
dependency list, read out of tungstenite's own manifest and confirmed with `cargo tree`; Q1's
sharper example, probed live (`hephaestus serve --listen </dev/null` in an empty directory exits
`0` and creates `hephaestus.db`); A2's shipped ordering, read out of `cli`'s `run_serve_ws`;
A33/A34/A35/A36 against `crates/gateway/src/lib.rs` rather than against the amendment text.
**Not verified:** that "no doc references a task or behaviour that shipped differently" — that
Done criterion is not mechanically checkable as written, and this record enumerates what was
actually checked instead of claiming it; the peer-harness citation sweep above; anything in
`crates/cli/` beyond reading it, since Task 15 was editing that crate concurrently.

---

# Part II — gui.md §8 item 6: TUI discover-or-start-then-attach

**Precondition (Global Constraint 20): gui.md §8 items 2, 3, 4 and 5 have landed.** Item 6 is
deliberately sequenced after the daemon has been exercised by a second client, per gui.md §8's own
note. Item 2 in particular must have deleted the `1013` refusal (protocol-amendments-gui.md §7:
"*Landing A deletes that refusal* — the `AtomicBool` busy flag and its `1013` path — which is a
deletion in `gateway`, not a change to it"), or a TUI attaching alongside a browser tab hits
exactly the limitation spec §2.2 predicts.

## Task 18: Bare `hephaestus` attaches to the daemon

**Files:** `crates/cli/src/main.rs`, `crates/cli/tests/end_to_end.rs`,
`docs/design/gateway-crate.md` (§8.3, marked implemented).

Spec §8.3. Today bare `hephaestus` runs the TUI over two `std::io::pipe()` pairs with the server
on a spawned thread (`crates/cli/src/main.rs:350-403`). After this task:

```
hephaestus [--db PATH] [--config PATH] [--continue] [--no-daemon]
```

1. Canonicalize the cwd; run Task 15's discover-or-start loop (§6.5).
2. `gateway::connect(endpoint, &secret)` (Task 13) returns
   `(impl BufRead + Send + 'static, impl Write + Send)`.
3. Hand them to `hephaestus_tui::run` — **which needs no change at all**, because its signature is
   already `run<R: BufRead + Send + 'static, W: Write>(reader, writer, RunOptions)`
   (`crates/tui/src/lib.rs:217`; tui-crate.md §2.1). The TUI does not learn that it is talking
   over a socket.
4. `--no-daemon` keeps today's in-process pipes **verbatim** — gui.md §3.5's named fallback, and
   the escape hatch if the daemon path misbehaves.

The failure table is spec §8.3's, implemented exactly: daemon running and probe good → attach;
entry present and probe fails → compare-and-delete, start fresh; two invocations racing → the
`hard_link` loser exits `EXIT_DAEMON_EXISTS` and its parent re-reads and attaches; `Foreign` entry
→ refuse, naming both, change nothing; **daemon dies mid-session** → the read half EOFs, the TUI's
reader thread sends `AppEvent::ServerClosed`, `run` returns and restores the terminal
(tui-crate.md §3.3) — **no automatic reconnect in v1**, ruled here as "report and exit", the same
as a closed pipe today (gui.md Q3 leaves the *browser's* reconnect policy to web-client.md);
protocol or schema version in the record does not match this build → **refuse before connecting**,
citing both numbers, which is the reason `DaemonRecord` carries them (§6.2).

The model roster (`model_roster`, `crates/cli/src/main.rs:405-430`) still comes from the config
`cli` loads on the client side, unchanged: it is plain data passed through `RunOptions`, and the
daemon's own config is what it was started with. If attaching makes the two disagree — a daemon
started from a different `--config` than the attaching client reads — **that is a finding to
report, not a thing to paper over**; it is the first place the per-project daemon's configuration
identity becomes observable, and `DaemonRecord` carries `db` but not `config`.

**Tests first (real daemon process, real socket, temp `HEPH_STATE_DIR` and temp db, deadlined
reads):** (1) bare `hephaestus` in a fresh directory starts a daemon and reaches a usable
composer, and a second invocation in the same directory attaches to the same daemon (assert one
process, one record); (2) `--no-daemon` starts no daemon, writes no registry entry, and takes the
pipe path verbatim; (3) killing the daemon mid-session returns `run` cleanly with the terminal
restored and a non-panicking exit; (4) a hand-written record whose `protocol_version` is
`PROTOCOL_VERSION - 1` is refused **before** a socket is opened, and the error names both numbers;
(5) a `Foreign` record (different `cwd`, and separately a different `db`) refuses, names both, and
leaves the file byte-identical; (6) **the measurement assertion** — a test or a checked-in
`git diff --stat` in the task report showing `crates/tui/` is untouched by this task. Spec §8.3
says it outright: "*if attaching the TUI to the daemon requires a change inside `crates/tui`, the
transport abstraction was wrong somewhere*".

**Done:** `cargo test --workspace` green; `git diff --stat` for this task lists no file under
`crates/tui/src/`; gateway-crate.md §8.3 is marked implemented with the date.

### Task 18 — landed 2026-08-30, commit `5ad6777` (batch G1)

**The measurement assertion passed, and it is the point of the task.** `git diff --stat` for
`5ad6777` lists **exactly three files** — `crates/cli/src/main.rs`,
`crates/cli/tests/end_to_end.rs`, `docs/design/gateway-crate.md` — and **zero lines under
`crates/tui/`**. `hephaestus_tui::run` took a WebSocket read/write pair in place of two
`std::io::pipe()` halves with no change to its signature and none to its body, exactly as step 3
predicted. This is the second independent measurement of tui-crate.md §2.1 (the first was the
TUI's own layer-2 suite); spec §8.3 is marked implemented, and the record is in
`docs/experiments/README.md`'s GUI row.

**The tests landed** in `crates/cli/tests/end_to_end.rs`, against real daemon processes, real
sockets, and temp `HEPH_STATE_DIR`/db with deadlined reads:

- `bare_hephaestus_second_invocation_attaches_to_the_same_daemon` (test 1)
- `no_daemon_flag_writes_no_registry_entry` (test 2)
- `daemon_death_mid_session_eofs_the_attach_transport` (test 3)
- `bare_hephaestus_refuses_a_protocol_version_mismatch_before_connecting` (test 4)
- `bare_hephaestus_refuses_a_foreign_record_different_db` (test 5)
- `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd` (test 5, the cwd half)
- `bare_hephaestus_recovers_from_a_sigkilled_daemons_stale_registry_record` — **beyond the brief**:
  the stale hard-link recovery the web client's Playwright harness had already hit independently
  (web-client-plan.md W7), now pinned here too

1858 tests green at landing; scoped clippy clean; boundaries green.

**The finding this task was told to report rather than paper over, reported.** The paragraph above
predicted the config divergence and it is real: `run_attach` hands `config_flag` to `spawn_daemon`
alone — the *start* arm — so an attaching client's `--config` is **silently ignored** whenever a
daemon is already `Live`, and `DaemonRecord` has no `config` field to compare against. Written up
as gateway-crate.md §16 **Q12** and in the experiments row's gap list (Task 19, batch G4). Not
fixed here: the fix is a ruling about what configuration *identity* means, not a patch.

## Task 19: The experiment record

**Files:** `docs/experiments/README.md` (the **GUI client (web + daemon)** row),
`docs/design/gateway-crate.md` (§16, if new gaps surfaced), `CLAUDE.md`.

Take the measurement gui.md §0 demands, for this plan's two items, following the pattern of
tui-crate-plan.md Task 10 and the TUI row already in `docs/experiments/README.md` — which records
**both** the confirmation and the one gap found, and is the shape to copy. Append a
**`Result (gateway + TUI attach, <date>)`** sentence-block to the GUI row; do not replace the
row's hypothesis, measurement or "known before starting" text.

What the block must say, each answerable from a task above:

1. **The pre-registered-additions test, for item 1.** gui.md §7 is the falsifiable list. This
   plan's protocol delta is a **removal** — `log/export`, `Response::Exported`,
   `Capability::Export`, `PROTOCOL_VERSION` 2 → 3 — and **zero additions** (spec §14). Record
   whether that held: nothing was added, and the removal was itself pre-registered by gui.md §6.2.
   If any task added a method, an event body or a content variant, it is a **recorded gap** and
   must be written up here before it is defended anywhere else.
2. **The transparency claim, for item 1.** Layer-2 test 1 (Task 16) asserts the `initialize`
   reply's capabilities are byte-identical over a socket and over `std::io::pipe()`, and that
   `stream/event` frames arrive in order, one per frame. Record pass or fail, and record that
   `Server::handle_emit` (`crates/server/src/dispatch.rs:418`), `serve`, `serve_stdio`,
   `write_message`, `read_message` and `parse_line` are unchanged (spec §14's list).
3. **The seam claim, for item 6.** Record whether attaching the TUI required any change inside
   `crates/tui` (Task 18, test 6). This is a *second, independent* measurement of tui-crate.md
   §2.1's refusal to depend on `server`, and spec §8.3 names it as the payoff.
4. **The gaps.** At minimum, whatever Tasks 14, 15, 17 and 18 surfaced: Q1 (silently-inert flags),
   Q3 (whether `process_group(0)`'s recovery path was observed to be enough — the question needs a
   week of use, so record the observation, not a verdict), Q5 (how often the discover-or-start
   loop consumed more than one attempt), Q7 (the maintainer's ruling on a gateway `NOT_PORTED`
   mechanism, or that it is still open), the ready-line contract mismatch with web-client.md §2.3
   item 7 (Amendment A3), and any daemon/client config divergence Task 18 found.

`CLAUDE.md`: move the gateway from "specified" to "implemented" wording wherever it appears, and
verify the crate-table row and the "Running the binary" lines still match reality.

**Done:** the experiments row reads as a **result, not a stub**; no doc references a task or
behaviour that shipped differently; `cargo test --workspace`, `cargo clippy --all-targets -- -D
warnings`, and `python3 scripts/check_boundaries.py` all green.

### Task 19 — landed 2026-08-30 (batch G4), documentation only

**All four checklist items answered, in `docs/experiments/README.md`'s GUI row, as a
`Result (gateway + TUI attach + images, 2026-08-30)` block appended beside the two existing result
blocks** — the row's hypothesis, measurement and "known before starting" text were not touched, per
this task's own instruction. Item (1) the additions ledger: the removal held with zero additions
across Tasks 1–19, and the ledger now also carries the two dev-only `server` seams (harness
affordances, no wire shape changed) and `build_id` — the one *post-measurement* protocol addition,
`PROTOCOL_VERSION` 9 → 10, whose write-up the row **cites** at web-client.md §4.2 and
protocol-amendments-gui.md Q14 rather than restating. Item (2) the transparency claim: Task 16's
layer-2 test 1 passes, and the §14 "unchanged" list is reported with `parse_line`'s W4a 2-tuple →
3-tuple widening **named** instead of glossed as unchanged. Item (3) the seam claim: held, with
`5ad6777`'s file list as the proof. Item (4) the gaps: config divergence (new — §16 Q12), the
stale record on signal (§16 Q13), the fresh-secret-on-restart cost (cross-referenced to
web-client.md §4.4, not duplicated), Q3 as an observation rather than a verdict, Q5's two retry
distributions, Q1's second instance, Q7's still-open recommendation, and the ready-line contract as
resolved.

**Also landed by this task.** `docs/design/gateway-crate.md` §16 gained **Q12** (config divergence)
and **Q13** (stale record on `SIGKILL`/`SIGTERM`), each stating the question for a ruling rather
than inventing an answer; §8.3 was already marked implemented by Task 18 and needed no change, and
§4.2's blob-route text was verified consistent with what batch G2b shipped. `docs/design/
web-client.md` closed its §13 **Q5** with the maintainer's confirmation — blocked state plus manual
reload prompt, with openclaw's guarded, operator-initiated auto-reload recorded as a possible
future refinement and **not adopted** — and §4.2's two paragraphs were reconciled so neither still
names an item as awaiting a ruling. `docs/plans/web-client-plan.md`'s "After Task 19" list has
items 6 and 7 struck with their landing commits. `CLAUDE.md`'s "Running the binary" section now
says that a bare `hephaestus` attaches to this directory's daemon with `--no-daemon` as the
fallback, and its experiments bullet carries the current item coverage.

**Gate deviation, stated rather than hidden.** This batch is documentation-only — zero code
changes — so the Rust half of the Done criterion (`cargo test --workspace`, `cargo clippy`) was
**not run**; it was green at `cc1c7b7`, the commit this batch's docs describe. What was run:
`npm --prefix web run check` and `python3 scripts/check_boundaries.py`, both green, plus `rg`
spot-checks that no doc claims Task 18, item 7, Q5 or the build stamp shipped differently from the
tree.

---

## Objections and where each one goes

Spec §15 records two, both "recorded rather than resolved, per the instruction to implement gui.md
as written". Neither may be silently dropped.

**O1 — gui.md §3.3's framing provenance does not survive reading the code it cites.**
*Already absorbed upstream, and this plan keeps it from coming back.* gui.md §3.3 now carries its
own `Provenance corrected 2026-08-23, same day` amendment naming the hermes docstring as false
against its own code, so no task needs to amend it. **Task 7 must name O1 in `ws.rs`'s module
doc**, next to the §3.1 lenient-read tests: the risk O1 describes is a future reader "simplifying"
the lenient read to a strict single-document parse on the strength of a docstring that hermes's
own code falsifies. The tests are the enforcement; the citation is what tells a reader why they
exist.

**O2 — spec §9 answers gui.md §6.2 with an option it did not offer.**
*Resolved by Task 2, and already recorded upstream.* gui.md §6.2 carries the same-day amendment
naming the third option (delete the method) and the argument for it — the streamed response gui.md
asked for already exists and is called `log/events`. Task 2 implements it and amends
server-crate.md §10 Q7 in the same change. web-client.md §12.5 independently reached "drop the
command entirely" and records that gateway-crate.md §9 subsumes its objection. Nothing is left
open; the record of the deviation stays in §15 so it remains a decision someone can overrule
rather than an implementation detail someone discovers.

## Open questions and where each one goes

Spec §16 records seven. Each is either resolved by a task or surfaced by a named task to a named
owner.

| Q | Subject | Disposition |
|---|---|---|
| **Q1** | Per-verb flags, or keep silently-inert ones? | **Surfaced by Task 14** to the maintainer, as a cli-crate.md §4 decision. Task 14 extends `flag_scans_ignore_a_leading_verb` (`crates/cli/src/main.rs:617-633`) to the four new flags so the property stays pinned, and reports the spec's own candidate answer ("an unknown or misplaced `--flag` is an error"). **Not implemented** — fixing it properly means per-verb flag sets, which is the parser the ruling refuses. |
| **Q2** | When does `unix://` land? | **Surfaced by Task 10**, which implements the refusal *with the message saying what it would buy*. Owner: a future listener change, and it is the concrete test of gui.md §3.1's "remote is a listener change, not a redesign". Recorded in §16, left open. |
| **Q3** | `process_group(0)`, or a `libc` dependency for `setsid()`? | **Implemented as `process_group(0)` by Task 14** (Constraint 9 refuses the dependency); the question is whether the recovery path is *observed* to be enough, which needs a week of use rather than an argument. **Task 19 records the observation** in the experiments row. |
| **Q4** | Keepalive, and how the browser reconnects. | **Not this plan's.** No pings in v1 (spec §3.3), and the TUI's own answer — report and exit, no reconnect — is ruled by spec §8.3 and implemented in Task 18. The browser's reconnect policy and the keepalive interval belong together in web-client.md §4.4 (gui.md Q3, RESOLVED there). **Task 17 verifies** it is recorded there and does not silently become the gateway's. |
| **Q5** | Can the start race avoid `DISCOVERY_ATTEMPTS` entirely? | **Surfaced by Task 15**, which implements §6.5 as written and instruments the retry count instead of taking the four-line fix — the fix reads a file another process wrote milliseconds ago, which is where staleness bugs live. **Task 19 records** how often the loop consumed more than one attempt, which is the evidence the decision needs. |
| **Q6** | Is `tungstenite`'s handshake helper reachable the way §4.1 assumes? | **RESOLVED by Task 1.** `derive_accept_key` is public at `src/handshake/mod.rs:117` behind the `handshake` feature and `WebSocket::from_raw_socket` is public and ungated at `src/protocol/mod.rs:178`, both in tungstenite **0.28.0**. Task 1 pins the version and asserts the RFC 6455 example key pair, so the resolution is a compiled test rather than a claim. The `sha1` + `base64` fallback and its two extra `EXTERNAL` rows are not needed. Amendment A7 marks §16 Q6 resolved. |
| **Q7** | Where does the `NOT_PORTED` discipline apply to *this* crate? | **Surfaced by Task 17** to the maintainer, with the finding that no mechanical enforcement is constructible for a transport crate (jcode's test works on two tables that must stay disjoint; the gateway's deferrals have no second table) and a recommendation that the experiments README is the home. **Not invented** — a census test that asserts nothing is worse than prose. **Done 2026-08-25:** the analysis is written into spec §16 Q7 in full, including the two enforceable-looking alternatives that were considered and why each collapses to a census. |
| **Q8** | Should the client-side `/export` loop be cancellable, and does its buffering matter? | *(Not in this table's original seven — added to spec §16 on 2026-08-23, from the `crates/tui` review of **Task 2**, which is the task that took `log/export` off the wire and therefore created the loop.)* **Held by the maintainer**, as a tui-crate.md §3.1 single-in-flight-slot decision, not a gateway one. Task 17 added the attribution; the question is unchanged. |
| **Q9** | What does a client observe after `Listener::run` returns but before the process exits, and should `/healthz` keep answering there? | **Raised by Amendment A35** (Fix 3, adversarial review 2026-08-24, confirmed by execution) against **Tasks 11 and 12**; **recorded in spec §16 by Task 17** (2026-08-25) with A35's four refused mechanisms costed. **Held by the maintainer**, as a §6.6 ruling and secondarily a §2.3 one. Numbered **Q9**, not Q8 — A35 said "without inventing a Q8" not knowing Q8 was already taken. |

---

## Amendments this plan requires

Each names the section and the replacement text. Task 17 applies them; Task 2 applies the one
inside its own change list (server-crate.md §10 Q7).

**A1 — gateway-crate.md's gui.md §8 stage numbers are stale.** gui.md §8 was amended the same day
it was written (`models/list` and the workspace root moved from item 7 to item 3), which renumbered
everything after item 2. The spec cites the pre-amendment numbers in four places.
*Replacement:* §1's seam table "gui.md §8 stage 6" → **item 7**; §2.2's "why stage 2 is stage 2 and
stage 5 is stage 5" → **stage 2 is stage 2 and item 6 is item 6**; §4.2's "`ContentBlock::Image`'s
content-addressed bytes are gui.md §8 stage 6" → **item 7**; §8.3's "This is gui.md §8 stage 5" →
**item 6**; §14's two "stage 6" mentions → **item 7**. §2.3's "gui.md §8 stage 2" is correct and
stays. protocol-amendments-gui.md §7 restates the pre-amendment list too and needs the same
correction from its own plan's owner.

**A2 — §6.5's daemon-side steps 5 and 6 are ambiguous about who prints the ready line.** The spec
orders "start the accept thread" then "print exactly one line", but `Listener::run` blocks, so a
caller cannot print between them without a callback.
*Replacement, appended to §6.5's daemon-side list:* "*Steps 5 and 6 may be inverted by the caller:
`cli` prints the ready line after `Listener::bind` returns and before `Listener::run` starts the
accept thread. This is equivalent because `TcpListener::bind` already accepts connections into the
kernel's listen backlog — a client that connects between the two waits in the backlog rather than
being refused — and it is what lets `run` keep a blocking signature with no readiness callback.*"

**A3 — the ready line contradicts web-client.md §2.3 item 7.** gateway-crate.md §6.5 prints
`hephaestus-daemon ready ws://127.0.0.1:PORT` and then never writes to stdout again;
web-client.md §2.3 item 7 asks the daemon to print `{"listening":"127.0.0.1:PORT","secret":"…"}`
so its Playwright harness can attach to an ephemeral port without reading the user's real registry
file. Both cannot be "exactly one line", and the JSON form puts the **secret on the shipped
binary's stdout**, which §5.2's "never logged" and §5.6's deliberate scoping of that exposure to
the `gui` verb both refuse.
*Ruling this plan needs, and the owner:* keep §6.5's line as the daemon's contract. The JSON line
belongs to `crates/gateway/examples/scripted_daemon.rs` (web-client.md §10.2's own chosen shape),
which is a dev-only example binary that ships in no release artifact — so the harness gets its
ephemeral port and its secret without the shipped daemon ever printing one. Adding a
machine-readable secret line to the shipped binary's stdout would create a second credential
channel with a second threat model, for one test harness's benefit.
**Owner: the web-client plan** (gui.md §8 item 5), which reached the identical resolution
independently — see web-client-plan.md **Amendment 5** ("the listening line belongs to the
example, not to `hephaestus serve`") and its Task 2, which carries the replacement text for
web-client.md §2.3 item 7. Nothing is left for this plan to do beyond keeping §6.5 as written;
Task 17 verifies the two plans still agree.

**A4 — web-client.md §10.2's harness invocation is not accepted by §8.1's grammar.** It spawns the
daemon with `--listen 127.0.0.1:0`; §8.1 requires a scheme, and a bare `IP:PORT` is an error whose
message lists `stdio://` and `ws://IP:PORT`. *Replacement:* `--listen ws://127.0.0.1:0`. **Owner:
the web-client plan**, which has already corrected it at its own Task 2 (`--db <temp> --listen
ws://127.0.0.1:0 --plan <plan.json>`). Named here because `gateway` owns the grammar, and Task 17
verifies web-client.md §10.2's own prose is corrected too.

**A5 — §1.2's "No `DEV_ALLOWED` row" is true only for stage 1.** web-client.md §10.2 puts the
Playwright harness's daemon in `crates/gateway/examples/scripted_daemon.rs`, and examples link
dev-dependencies, so the row arrives with that example — `"gateway": {"core"}`, for exactly the
reason `DEV_ALLOWED["tui"]` already records (`scripts/check_boundaries.py:33-43`):
`AgentIngredients`'s signature names `core` types `server` does not re-export, and
`EchoIngredients` never issues a tool call, so an approval cannot arise against it. Added by
web-client-plan.md **Amendment 4** and its Task 2, not by this plan.
*Replacement, §1.2:* "*No `DEV_ALLOWED` row **in stage 1***…" followed by the existing sentence,
plus: "*web-client-plan.md Task 2 adds one — `"gateway": {"core"}` — at gui.md §8 item 5, for the
`scripted_daemon` example. Dev edges do not propagate and examples ship in no release artifact, so
the shipped crate still links `server` + `protocol` + `events` alone.*"

**A6 — §1.2's transitive-dependency list names a crate tungstenite no longer depends on.** With
`version = "0.28", default-features = false, features = ["handshake"]`, the tree is `bytes`,
`log`, `rand`, `thiserror`, `utf-8` (unconditional) plus `data-encoding`, `http`, `httparse`,
`sha1` (from `handshake`). *Replacement:* strike `byteorder` from the list, pin the version in
the comment, and correct "the largest external tree in the workspace" to "the second-largest
external tree in the workspace after `ratatui`'s 50". Task 1 already applied the corrected list
to `scripts/check_boundaries.py`; Task 17 corrects only the spec's copy. The spec says "roughly",
so this corrects the accounting, not the ruling.

**A7 — §16 Q6 is resolved.** *Replacement:* mark it **RESOLVED** with the two symbol locations and
the pinned version (Task 1), and strike the `sha1`/`base64` fallback paragraph's "which is why it
is a question and not a TODO" — it is now neither.

**A10 — §5.3's ruling sentence does not carve out `/healthz`.** It says the secret is "carried in
a `Sec-WebSocket-Protocol` subprotocol token", which is right for the upgrade and impossible for
the plain `GET` that §4.2 auth-gates and §6.4 probes with `Authorization: Bearer`.
*Replacement, appended to §5.3's ruling:* "*On `/rpc` the carrier is `Sec-WebSocket-Protocol`,
because that is the only request header a browser's `WebSocket` API lets a page set. On `/healthz`
— a plain `GET` with no subprotocol to ride — the carrier is `Authorization: Bearer <64 hex>`
(§6.4's probe). Two carriers, one constant-time comparison, one secret; neither carrier satisfies
the other's route.*"

**A8 — Task 7's `upgrade` left `HEAD_READ_TIMEOUT` on the socket, and every idle admitted
connection paid for it (review 2026-08-23, live probe).** `set_read_timeout` sets `SO_RCVTIMEO`
on the underlying socket, not on the `TcpStream` value — `try_clone()` dups the fd, so the
deadline Task 11's handshake thread sets before reading the head (`HEAD_READ_TIMEOUT`, spec §4.1
step 1) survives into both the read and write halves `upgrade` builds, undisturbed. Nothing
between Task 11's read and `upgrade`'s handoff to `WsReader`/`WsWriter` ever cleared it.
Reproduced live, reissuing Task 11's exact sequence: an idle connection's read returns
`Err((WouldBlock, "Resource temporarily unavailable (os error 35)"))` once `HEAD_READ_TIMEOUT`
has elapsed since the head was read, and `WsReader::read` passes `WsError::Io` straight through,
so `serve` returns `Err(ServeError::Io(WouldBlock))` — not EOF, not `BrokenPipe`, so
`ServeError::Io`'s documented EPIPE-to-clean-exit guidance (`transport.rs`'s own doc comment)
does not cover it. A healthy, merely-idle browser tab is dropped with a logged transport error.
*Replacement, Task 7's prose and Done criteria (applied in place):* `upgrade` calls
`stream.set_read_timeout(None)?` before `stream.try_clone()`, with a comment naming step 1's
deadline as the thing being undone, and its Done criteria gains a test asserting `read_timeout()`
is `None` on both halves afterward — deadline-free by construction (a plain getter), so it cannot
be flaky.
*Replacement, Task 11's prose (applied in place):* a sentence cross-referencing that Task 7's
`upgrade` is what clears the deadline Task 11 sets.
*Applies to:* Task 7, already landed — `crates/gateway/src/ws.rs`'s `upgrade`.

**A9 — Task 7's internal `adapters` hardcoded `Role::Server`, so Task 13 cannot call it (review
2026-08-23, compile-tested and live-probed both directions).** Two independent defects. First,
`adapters` (`ws.rs`) carried no visibility modifier, so it was private to the `ws` module;
`client.rs` is a sibling module, and a call from there is `error[E0603]: function 'adapters' is
private` — compile-tested. `WsReader`/`WsWriter`'s fields are likewise private with no other
constructor, and `upgrade` cannot substitute because it is server-side by construction (it writes
the `101` response before building the pair). Second, and worse: `adapters` passed `Role::Server`
to *both* codecs unconditionally. RFC 6455 requires a client to mask every frame it sends and a
server to reject an unmasked one; a Task 13 built on the unpatched function would construct a
client that emits unmasked frames — live-probed against this module's own `Role::Server` reader,
which answered `Err(Protocol(UnmaskedFrameFromClient))` — and whose own `Role::Server`-mode read
codec would in turn reject the real server's correctly-unmasked replies.
*Replacement, Task 7's prose and Done criteria (applied in place):* `adapters` takes an explicit
third parameter, `role: Role`, used for both the read-side and write-side codecs, and is
`pub(crate)` rather than private; `upgrade` passes `Role::Server`. A test pins that a
`Role::Client` pair's frames are masked and accepted by a `Role::Server` reader.
*Replacement, Task 13's prose (applied in place):* names `Role::Client` as the role its own call
to `adapters` must pass, and states why passing the wrong one fails in both directions.
*Applies to:* Task 7, already landed — `crates/gateway/src/ws.rs`'s `adapters`; read by Task 13,
not yet implemented (`client.rs` is still plan Task 1's empty scaffold), before it could be built
on the wrong signature.

**A11 — Task 12's prose `IDLE_SHUTDOWN / IDLE_TICK` (`gateway-crate-plan.md:803`) will not
compile.** `Duration` implements `Div<u32>`, not `Div<Duration>` — reviewer compile-tested.
*Replacement:* `.as_secs()` on both sides of the division, or `div_duration_f64`. Both stay
`Duration`; this is a Task 12 prose fix, applied when Task 12 runs.

**A12 — §4.2's `/blob/{hash}` reservation is a namespace rule, not a literal-string match, and
`route.rs`'s fallback originally missed the bare path.** `GET /blob` (no trailing slash, no
hash) matched neither the exact-match table nor the `starts_with("/blob/")` guard, so it fell
through to the asset lookup: with the asset table empty that is `503`, and once `web/dist`
exists it is a miss with no extension, which §7.3 answers `200 index.html` — the exact SPA
answer §4.2 rules out for this route. The spec's own rationale already names the namespace
property ("exactly as openclaw reserves its namespaces … a plain GET or a malformed descendant
can never be answered with HTML"); the literal target `/blob/{hash}` in the table is shorthand
for that property, not the boundary of it, and `GET /blob` is the plain GET of that namespace.
*Replacement, §4.2's `/blob/{hash}` row, appended:* "*This reserves the whole `/blob` namespace,
including the bare path with no trailing slash and no hash — a plain `GET /blob` is the plain
GET of that namespace and must never reach the SPA fallback.*"
*Applies to:* Task 4, already landed — `crates/gateway/src/route.rs`'s fallback guard is
`path == "/blob" || path.starts_with("/blob/")`, and its table-driven test's `/blob` row now
expects `Reserved`.

**A13 — Task 4's opening line and gateway-crate.md's own citations (§1.3's module map, §13.1's
test table) assert a two-argument `route`, which is not what was implemented.** The shipped
signature is `route(method, path, has_upgrade_headers: bool) -> Route`
(`crates/gateway/src/route.rs:163`). §4.2's table gives `GET /rpc` two different answers
depending on a fact the path and method alone don't carry — whether the request already has a
valid `Upgrade: websocket` header — and `route` parses no headers itself, so it must take that
fact as an argument.
*Ruling, on review (upheld):* keep the third parameter rather than the alternative — `route`
returns a bare `Upgrade` for any `GET /rpc`, and the caller checks headers itself before
treating the socket as a WebSocket. The two shapes fail in opposite directions. With the
parameter, a caller that forgets to compute `has_upgrade_headers` and leaves it `false` gets
`UpgradeRequired` → `426`: fail-safe. Without it, a caller that forgets the header check in
Task 11 hands a plain `GET /rpc` socket straight to `WebSocket::from_raw_socket` and writes a
`101` to a request that never asked to upgrade: fail-open, and the `Route::Upgrade` variant
would misname the request that produced it. This does not reopen the module's "knows nothing
about auth" claim: auth is a gate ordered strictly before routing (module doc's opening
paragraph), while upgrade-ness is part of §4.2's own routing key — the `/rpc` row is defined in
terms of it — taken as one precomputed bit rather than a header list.
*Replacement:*
- `gateway-crate-plan.md:389` — "`route(method, path) -> Route`" → "`route(method, path,
  has_upgrade_headers) -> Route`", plus a clause naming the third argument (applied in place).
- `gateway-crate.md:159` — "`route(method, path)`" → "`route(method, path,
  has_upgrade_headers)`".
- `gateway-crate.md:1463` — "`route(method, path) -> Route`" → "`route(method, path,
  has_upgrade_headers) -> Route`".
- `gateway-crate.md` §4.2 — new sentence naming the third argument and stating that the caller
  (`http.rs`'s `is_websocket_upgrade(&RequestHead)`, Task 3) computes it.
*Applies to:* Task 4, already landed with the three-argument signature; this amendment brings
the citations into agreement with the code instead of leaving them stale (CLAUDE.md).

**A14 — `route.rs`'s `TABLE` overloaded `Route` as both the exact-match family tag and the
final result, so its own `match` needed an `unreachable!()` arm for the `Route` variants
`TABLE` never seeds.** Task 4's Done criterion ("adding a route means adding a row and a test
row") is meant as a compile-time guarantee; seeding `TABLE` with a `Reserved` or `Asset` row
followed that literally and instead produced a runtime panic in the request path (and, since
`route` returns before writing any response, a dropped socket with no bytes sent).
*Replacement, appended to Task 4:* "*`TABLE`'s second column is a private `Exact` enum (`Rpc`,
`Health`), not `Route` (`route.rs:78-89`). This makes the exact-match `match` in `route`
exhaustive over two variants with no `unreachable!()` arm, so seeding `TABLE` with anything
`Exact` doesn't yet name is a compile error, not a panic.*"
*Applies to:* Task 4, already landed.

**A15 — §4.2 never states that the table's method and path comparisons are case-sensitive.**
`route("get", "/rpc", true)` and `route("GET", "/RPC", true)` were both untested and
unspecified; the implementation (plain `==` / `starts_with` over `&str`) is case-sensitive,
correctly per RFC 7231 §4.1 for methods, but nothing said so before this pass.
*Replacement, §4.2, appended after the "`/rpc` is an exact path, never a prefix." paragraph:*
"*`method` is matched case-sensitively — `"get"` is not `"GET"` (RFC 7231 §4.1) — and so is
`path`, as an opaque string; neither is normalized before the table lookup.*"
*Applies to:* Task 4, already landed; its test-driven table gains the lowercase-method and
uppercase-path rows this amendment documents.

**A16 — the spec's ordering (fence, then auth, both before routing) is impossible, and three
citations of `auth::check`'s signature were left stale by the fix (review 2026-08-23).**
`auth::check`'s `Carrier` is chosen by which route matched (§5.3 for `/rpc`,
`Sec-WebSocket-Protocol`; §6.4 for `/healthz`, `Authorization: Bearer`) — a fact routing alone
carries — so a caller following gateway-crate.md §4.1's old step 4 ("apply the fence and the
auth check … before routing") and Global Constraint 5's old text ("then the secret, and only
then the route") would have to pick a carrier with no route in hand. The natural repair — try
one carrier, then the other — was checked and rejected: it destroys the carrier isolation two
tests pin (a secret riding the wrong carrier must never be admitted). Separately, and before
this fix, `auth::check(&RequestHead, &Secret) -> Verdict` (gateway-crate.md:1470, its §13.1 test
row) and its §1.3 module-map row (gateway-crate.md:161) both pre-dated `Carrier` entirely — the
same shape of staleness A13 already corrected for `route()`, and, like A13, owned by no other
amendment (A10 rewrites only §5.3's ruling sentence and is silent on both citations).

*Ruling:* the corrected pipeline is **parse → fence → route → auth → serve**. The fence is the
only check that precedes routing (spec §5.1: a rejected request must never reach an asset
lookup, independent of anything auth-related); routing determines the route *and* the carrier
in one pure decision (`Route::auth_carrier() -> Option<Carrier>`, `route.rs`, exhaustive over
all six `Route` variants with no wildcard arm); auth runs last, against whichever carrier
routing selected, or is skipped entirely for `Route::Asset` (§5.3's one named exception) and for
`Route::Reserved`/`Route::MethodNotAllowed` (no natural carrier, no data behind either response
worth protecting). The ordering is enforced by the type system, not merely documented: `fence::
decide` now returns `Result<Fenced, Verdict>` where `Fenced` is a zero-sized, no-public-
constructor token, and `auth::check` takes `&Fenced` as its unnamed first parameter — so `check`
cannot be called at all without a value only `decide`'s `Ok` arm can produce.

*Replacement:*
- `gateway-crate-plan.md:745` (Task 11's handshake-thread prose) — "fence it (Task 5), auth it
  (Task 6), route it (Task 4)" → "fence it (Task 5), route it (Task 4), auth it (Task 6)",
  applied in place, with the reason stated inline.
- `gateway-crate-plan.md`'s Global Constraint 5 — "then `Origin`, then the secret, and only
  then the route" → "then `Origin` — the whole fence precedes routing, and routing in turn
  precedes the secret check", applied in place.
- `gateway-crate.md` §4.1 — steps 4–5 ("apply the fence and the auth check … before routing" /
  "Route (§4.2)") replaced with three steps (fence; route, which also selects the carrier; auth,
  gated on `&Fenced`), plus a new "Why the order changed" paragraph naming the impossibility
  directly. "step 5" in the paragraph that follows (about the socket's position after head
  processing) → "step 6".
- `gateway-crate.md:161` (§1.3 module map, `auth.rs` row) — gains `Carrier`, `Authenticated`,
  and `to_registry_hex`/`from_registry_hex` (M2); the `route.rs` row gains `Route::auth_carrier`;
  the `fence.rs` row gains `Fenced`.
- `gateway-crate.md:1470` (§13.1 test table) — `auth::check(&RequestHead, &Secret) -> Verdict` →
  `auth::check(&Fenced, &RequestHead, &Secret, Carrier) -> Result<Authenticated, Verdict>`, and
  the adjacent `fence::decide` row's return type corrected to `Result<Fenced, Verdict>` in the
  same pass (it was not separately flagged, but was left stale by the identical change). Two new
  rows added for the carrier `auth::check` lacked test coverage for in the table itself: `Bearer`
  passing the health carrier, and carrier isolation in both directions (neither carrier satisfies
  the other's route) — both already covered in `auth.rs`'s own test list, just not reflected here.

*Applies to:* Tasks 5–6, already landed with the corrected signatures (`fence::decide` returning
`Result<Fenced, Verdict>`, `auth::check` taking `&Fenced` and returning
`Result<Authenticated, Verdict>`) and `route.rs`'s `auth_carrier`; this amendment brings the
citations into agreement with the code instead of leaving them stale (CLAUDE.md), the same
service A13 performed for `route()`'s third argument.

**A17 — a family of `transport.rs` line citations, and several more into other Task-2-touched
files, were left stale by Task 2's deletion, in both documents (review 2026-08-23).** Task 2
deleted `serve_stdio`'s eleven-line `log/export` precondition paragraph (old `transport.rs:270-
280`), shifting every symbol below it up by ten lines — the four citations Global Constraint 3
and gateway-crate.md §14 give for `serve_stdio`/`write_message`/`read_message`/`parse_line` were
computed before that shift and never corrected. Task 2's edits to `crates/protocol/src/
{request.rs,response.rs,rpc.rs,lib.rs}`, `crates/server/src/dispatch.rs`, and
`crates/cli/src/repl.rs` / `crates/tui/src/{command.rs,app.rs}` shifted or regrew several more —
the last two by dozens to over a hundred lines, since the one-shot `log/export`/`/export`
handlers Task 2 kept became a stateful page-and-write loop. A reviewer auditing something else
caught the first eight; this amendment records a full sweep of both documents prompted by that
find, not just the citations first spotted.

*Replacement — each verified against the current file with `grep -n`/`sed -n`, not inferred:*
- Global Constraint 3 and gateway-crate.md §14: `serve_stdio` `:281`→`:271`, `write_message`
  `:301`→`:291`, `read_message` `:344`→`:334`, `parse_line` `:351`→`:341` (`serve`'s own `:108`
  was already correct and untouched — Constraint 3's one exception is the paragraph deletion, not
  a move of `serve` itself).
- `write_message`'s three-line flush evidence (`w.write_all(&escaped)?; w.write_all(b"\n")?;
  w.flush()`, now `transport.rs:302-304`): every citation that meant it, in either document —
  plan `:312-314`, gateway-crate.md §2.5's `:301-330`, and §3.2's `:325-329` — corrected to the
  same `:302-304`.
- `write_message`'s U+2028/U+2029 escape (gateway-crate.md §3.4): `:301-308` → `:291-298`.
- `write_message`'s two-allocation memory cost (§9.2's alternatives table): `:309-321` →
  `:292-301`.
- `parse_line`'s classification span (plan Task 16 test 7; spec §13.2 test 7): `:351-399` /
  `:351-400` → `:341-389`.
- `crates/protocol/src/lib.rs`'s `PROTOCOL_VERSION` declaration (§9.3): `:37` → `:49` — the
  constant survived Task 2; its own doc block grew by twelve lines to carry the new `2 → 3`
  paragraph, pushing the `pub const` line down.
- `crates/protocol/src/request.rs`'s `methods_census` test, cited in both documents as the Task 2
  tripwire: `:611-630` / `:610-630` → `:594-618`.
- `crates/protocol/src/rpc.rs`'s `v1_capabilities_split_matches_the_spec`: `:450` → `:444`.
- `crates/cli/src/repl.rs`'s `Command::Export` handler: `:632-647` → `:632-742` — the cited end
  was the old one-shot handler's closing brace; the temp-file page-and-write loop it became
  (gateway-crate.md §9.1) closes 95 lines further down.
- `crates/tui/src/command.rs`'s `/export` arm and its `limit: 50`-style page-size literal:
  `:137-145` → `:138-146` (both documents); `:262` → `:263` (plan only).
- `crates/cli/src/command.rs`'s `export` arm, gateway-crate.md's copy only: `:180-186` →
  `:180-188` (the plan's own `:180-188` was already correct).
- `crates/gateway/src/route.rs`'s `route` signature, cited by Amendment A13 itself: `:110` →
  `:163`.
- `crates/tui/src/lib.rs`, cited twice in the plan under the one stale span `:196-200` for two
  different facts: the `run` signature (§10 Q1's discussion) → `:217`; the
  `app_event::spawn_reader` call that actually moves the read half onto its own thread (Task 13's
  discussion) → `:243`.

*Checked and deliberately left alone:* citations that name where DELETED content used to live —
`transport.rs:270-280` (the removed precondition paragraph, quoted verbatim twice in
gateway-crate.md §9 and §10), and Task 2's own citations into the removed
`Request::ExportJsonl`/`Response::Exported`/`Capability::Export` variants, the deleted dispatch
arm, and the "two docs and three tests" it touched in `dispatch.rs` — are accurate descriptions
of a diff that already landed, not claims about where anything is *now*; renumbering them to
"current" lines would misdescribe the change, since nothing at any current line matches what they
quote. Also left alone, but flagged rather than silently skipped: `/export`'s old "request at
`screens/session.rs:242`, response at `app.rs:1277-1280`" pair (both documents) — Task 2 replaced
that single request/response with `App::issue_export`/`ExportState`/`take_export_effect`
(`app.rs`, roughly lines 897–959 and 1245–1259), and no single current line stands in for the old
pair without editorializing about the new design; left for a maintainer to rewrite. Separately,
and not a line citation at all: "Version accounting"'s "Today: `protocol::PROTOCOL_VERSION = 2`"
is now a stale VALUE (Task 2 already landed; it reads `3`), independent of whichever line its
`lib.rs:37` points at — out of this amendment's scope, which is line numbers, not rulings.

*The fragility this amendment does not fix:* every citation above is an absolute line number
typed into prose, and nothing in the repo checks that it still points at what it claims —
`scripts/check_boundaries.py` verifies the crate dependency graph, not prose. A sibling script
could parse `` `path/to/file.rs:LINE` ``-shaped citations out of `docs/design/*.md` and
`docs/plans/*.md`, resolve the symbol named in the surrounding prose against a real parse of the
target file, and fail if it is not found at the cited line or span — the same shape of check
`check_boundaries.py` already runs for dependencies, aimed at prose instead of `Cargo.toml`. Left
as a suggestion for the maintainer; not implemented here.

*Applies to:* Task 2, already landed (the citations above into `transport.rs`, `request.rs`,
`response.rs`, `rpc.rs`, `lib.rs`, `dispatch.rs`, `repl.rs`, `command.rs`, `app.rs`), plus two
citations into already-landed Task 4 (`route.rs`) and Task 9 (`tui/src/lib.rs`) work that had
independently drifted. The sweep covered every `transport.rs:` citation in both documents, and
every citation into `crates/protocol/src/*.rs`, `crates/server/src/dispatch.rs`,
`crates/cli/src/*.rs`, `crates/tui/src/*.rs`, and `crates/gateway/src/*.rs` other than `ws.rs`
(owned by a concurrent pass); nothing outside that file set was checked.

**A18 — §8.1's grammar block and value-table row both said "loopback IP" where R1 narrows the
implementation to exactly two literals (review 2026-08-23).** `gateway-crate.md:1106` (the
`ENDPOINT` grammar block) and `:1118` (the `ws://IP:PORT` value-table row) both said "IP must be
loopback" / "loopback IP only" — `std::net::IpAddr::is_loopback`'s own definition, the whole
IPv4 `127.0.0.0/8` block, not only `127.0.0.1`. R1 narrows `listen::parse` to accept only
`127.0.0.1` and `::1` — the same two literals `fence::is_accepted_host` has always recognized as
an accepted `Host` — because a wider parser only meant a value like `127.0.0.2` sailed through
`parse` and then failed at `Listener::bind` (Task 11) with a worse, less specific message: a
split check where the refusal landed in the wrong place.
*Replacement:*
- `:1106` — "IP must be loopback; PORT 0 binds an ephemeral port" → "IP must be exactly
  `127.0.0.1` or `::1`; PORT 0 binds an ephemeral port" (applied in place).
- `:1118` — "served, loopback IP only." → "served, `IP` must be exactly `127.0.0.1` or `::1`",
  plus a clause explaining the narrowing and citing `fence::is_accepted_host` (applied in
  place).
*Applies to:* Task 10, already landed (`listen.rs`); this review's own narrowing is what makes
the prior wording false rather than merely imprecise.

**A19 — §5.4 point 1 and Global Constraint 5 both said "`127.0.0.1` only", contradicting Task
10's own accepted-value list (review 2026-08-23).** Both said the bind address must be
`127.0.0.1` only, which literally forbids `::1` — yet this plan's own Task 10 Tests-first list
(`:732`) has always included `ws://[::1]:0` as an accepted value. Pre-existing, and R1 forces
this contradiction open by making `listen::parse` (which already accepted `::1`) the narrower,
authoritative check that Task 11's `Listener::bind` must agree with.
*Replacement:*
- `gateway-crate.md:647` (§5.4 point 1) — "`127.0.0.1` only." → "`127.0.0.1` or `::1` only
  (Amendment A19)." (applied in place, with a `127.0.0.2` example added to the "any other bind"
  clause).
- `gateway-crate-plan.md:65` (Global Constraint 5) — "Bind `127.0.0.1` only" → "Bind `127.0.0.1`
  or `::1` only (Amendment A19 — ...)" (applied in place, self-citing in the same style A16
  does for its own correction).
*Applies to:* Tasks 10 and 11 — Task 10's `listen.rs` already accepts `::1`; Task 11's
`Listener::bind` (not yet implemented) inherits the corrected wording.

**A20 — §6.2 shows `Debug` in `DaemonRecord`'s derive list and this plan's own Task 9 text says
"verbatim"; the implementation hand-writes `Debug` to redact `secret` (review 2026-08-23).**
`gateway-crate.md:786` showed `#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]`, and
this plan's Task 9 text (`:650`) said to copy the struct "verbatim." A derived `Debug` would
print `secret` — a 64-character bearer credential — in full, which is exactly the leak Global
Constraint 6 makes `auth::Secret` structurally incapable of. `registry.rs`'s own implementation
hand-writes `Debug` instead, redacting `secret` to the literal `<redacted>`, and extends the
same rule to `Discovery::Stale`'s and `RegistryError::Corrupt`'s `raw: Vec<u8>` fields (both
carry the exact file bytes, plaintext secret included). `registry.rs`'s own module doc already
records this as a "spec/plan defect found while implementing this task"; this amendment is that
finding's spec/plan-side fix.
*Replacement:*
- `gateway-crate.md:786` — `#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]` →
  `#[derive(Clone, PartialEq, Serialize, Deserialize)]`, plus a new block quote after the code
  block stating the hand-written-`Debug` ruling and extending it to raw-bytes-carrying types
  (applied in place).
- `gateway-crate-plan.md:650` (this task's own text, above) — strikes "verbatim", states the
  corrected derive list, and notes `Debug` is hand-written (applied in place).
*Applies to:* Task 9, already landed (`registry.rs`) — the code was already correct; only the
spec and plan text were stale.

**A21 — §6.4 never states `discover`'s real signature, and §6.5's client-loop pseudocode has no
`Err` arm (review 2026-08-23).** §6.4 showed only the `Discovery` enum, as if `discover`
returned it bare; the real signature is `pub fn discover(root: &Path, cwd: &str, db: &str) ->
Result<Discovery, RegistryError>` — every fallible registry operation shares one
`RegistryError` (§6.7's "any failure is a hard error naming the path"). §6.5's client-loop
pseudocode (`:894-903`) matched directly on `Discovery`'s four variants with no `Err` arm at
all, so a Task 15 implementer following it literally would have no case for a record whose
bytes fail to decode (`RegistryError::Corrupt`) or for a `daemons/` directory that fails §6.7
permission verification — cases `registry.rs`'s own module doc already identifies as "a spec
gap found while implementing this task."
*Replacement:*
- `gateway-crate.md:849` (§6.4, before the `Discovery` code block) — new block quote stating
  `discover`'s real signature and that a caller matches on the `Result`, not `Discovery` alone
  (applied in place).
- `gateway-crate.md:894-903` (§6.5's pseudocode) — every existing arm wrapped in `Ok(...)`; two
  new arms appended: `Err(RegistryError::Corrupt { raw, .. }) -> remove_if_unchanged(&raw)?;
  continue` (identical to `Stale`) and `Err(other) -> error with other; return` (every other
  `RegistryError` is fatal), plus a paragraph explaining why (applied in place).
*Applies to:* Task 9, already landed (`registry.rs`'s `discover` and `RegistryError`); read by
Task 15, not yet implemented (`cli`'s `gui` verb), before it could be built against an
incomplete pseudocode.

**A22 — §6.3 describes `remove_if_unchanged` as a semantic `pid`/`started_at` comparison; the
implementation compares raw bytes exactly (review 2026-08-23).** §6.3 (`:841-842`) said
compare-and-delete works by confirming the record "decodes to a record whose `pid` and
`started_at` match ours." `registry.rs`'s `remove_if_unchanged` instead compares the file's
current bytes against the exact bytes the caller already read — strictly *stronger*: two
daemons whose `pid` was reused and which happened to start in the same recorded instant would
satisfy a `pid`+`started_at` check, but a byte-exact one additionally requires their `secret`
(32 fresh random bytes per daemon) to also collide, which does not happen. `registry.rs`'s own
module doc already records this reconciliation, "in favour of the safer one rather than left in
tension."
*Replacement:* `gateway-crate.md:841-842` — "confirm it decodes to a record whose `pid` and
`started_at` match ours" → "confirm its bytes are exactly the ones we published", plus the
strictly-stronger reasoning (applied in place).
*Applies to:* Task 9, already landed (`registry.rs`'s `remove_if_unchanged`) — the code was
already correct; only the spec text was stale.

**A23 — §8.1's worked example omits the DNS wording this plan's own Task 10 requires for a
hostname refusal (review 2026-08-23).** §8.1's worked example (`:1122-1124`) shows only the
generic codex-style refusal sentence for `ws://example.com:80`, with no mention of DNS. This
plan's Task 10 test list (`:734`) requires `ws://localhost:8080` to be "refused as a hostname,
with the error naming DNS" — a requirement the worked example never reflected, even though it
uses a hostname value (`example.com`) as its own example.
*Replacement:* `gateway-crate.md`, appended after the worked example at `:1122-1124` — new
paragraph stating that a hostname refusal specifically (not every refusal) additionally names
DNS, quoting `listen.rs`'s actual `ListenError::NotLiteralAddress` wording, and noting that a
non-hostname refusal (an address that parses but is not loopback) does not mention DNS (applied
in place).
*Applies to:* Task 10, already landed (`listen.rs`'s `ListenError::NotLiteralAddress`).

**A24 — whether `STATIC_ASSET_EXTENSIONS` should be case-folded is a ruling the spec never
made — raised, not resolved (S15, review 2026-08-23).** `assets.rs`'s extension set is compared
byte-for-byte, matching `route.rs`'s no-case-normalization philosophy for method/path — but
spec §7.3 never actually rules on case-folding for this specific set, so `/assets/app.JS`
currently misses the set (`.JS` ≠ `.js`) and falls to the SPA fallback (`200 index.html`)
instead of `404`. That produces exactly the `Uncaught SyntaxError: Unexpected token '<'` failure
mode §7.3 exists to prevent — for a real, if unusual, input (a case-mangled build artifact or a
hand-typed URL). Global Constraint 18: "a ruling the spec does not make is a question to raise,
not a decision to take quietly" — raised here rather than changed unilaterally.
*Question for the maintainer:* should `STATIC_ASSET_EXTENSIONS` membership (and therefore the
`404`-vs-fallback decision) be checked case-insensitively? The `route.rs` precedent argues no
(this crate never case-normalizes anything); the `Uncaught SyntaxError` failure mode §7.3 was
written to prevent argues yes, at least for this one set. No default is applied here;
`assets.rs`'s current byte-exact behavior stands until a ruling lands.
*Applies to:* Task 8, already landed (`assets.rs`'s `STATIC_ASSET_EXTENSIONS`, `extension_of`)
— no code change; this is a question raised, not a replacement.

**A25 — §4.1 step 1's "bounded by `HEAD_READ_TIMEOUT` (`TcpStream::set_read_timeout`)" licensed
a per-syscall reading that left the real bound `MAX_HEAD_BYTES x HEAD_READ_TIMEOUT`, not
`HEAD_READ_TIMEOUT` (M2, security review 2026-08-23, live probe).** Task 11's implementation
armed `HEAD_READ_TIMEOUT` once, as `SO_RCVTIMEO`, before the handshake thread's first read, and
never touched it again inside the read loop. `SO_RCVTIMEO` bounds one `read()` syscall, not the
loop built on top of it — a peer that sends one byte per interval shorter than
`HEAD_READ_TIMEOUT` gets a fresh full window on every read that arrives in time, so the loop
could in principle run for `MAX_HEAD_BYTES` reads before giving up, each up to
`HEAD_READ_TIMEOUT` long: about 11.4 hours at this crate's own constants (`MAX_HEAD_BYTES =
8192`, `HEAD_READ_TIMEOUT = 5s`). Reproduced live with a one-byte-per-interval client: still
open at `2.87x HEAD_READ_TIMEOUT` with no sign of stopping. The existing test at the time
(`head_that_never_terminates_is_closed_at_the_deadline_with_no_bytes_written`) writes once and
then goes silent forever — the one shape `SO_RCVTIMEO` alone does catch — so it gave false
confidence that the deadline was real.
*Ruling:* `HEAD_READ_TIMEOUT` bounds `read_head` as a wall-clock deadline computed once at entry,
not a value handed to the kernel once and trusted. `read_head` now re-arms `set_read_timeout` to
the remaining time before every individual read, giving up the moment none is left —
`client.rs`'s own `read_response_head` (`client.rs:378-428`) already read its mirror-image
response head exactly this way; this was the one caller that had not.
*Replacement:*
- `gateway-crate.md` §4.1 step 1 — "bounded by `HEAD_READ_TIMEOUT` (`TcpStream::
  set_read_timeout`)" gains the wall-clock-deadline clause and the per-syscall-vs-loop
  distinction (applied in place).
- `gateway-crate-plan.md`'s own Task 11 prose (`:779-789` before this pass) — corrected in
  place to the same effect, plus a note that the accept loop's own `set_read_timeout` call now
  only seeds the very first read.
*Applies to:* Task 11, already landed (`crates/gateway/src/lib.rs`'s `read_head`) — the same
review pass that found M1, M3, J2, S3, S5 and S6.

**A26 — `upgrade` discarded any bytes pipelined immediately after the upgrade request, silently
dropping a client's first WebSocket frame (M3, security review 2026-08-23, live probe).** Task
11's `read_head` reads in up to 4 KiB chunks and stops as soon as `http::parse_head_incremental`
finds the head's own terminator; a client that pipelines its first frame into the *same* `write`
as the upgrade request — exactly the coalescing hazard `client.rs`'s own module doc already
names for the opposite direction — can land bytes past that terminator in the same buffer, which
`read_head` discarded, handing `handshake` only a bare `RequestHead`. `ws::upgrade` then built
its read-side codec with `WebSocket::from_raw_socket` — an empty read buffer — so the pipelined
frame was gone from both the buffer and the socket (already consumed by the read that completed
the head). Reproduced live: a `write_all` carrying the upgrade request plus a masked `initialize`
frame yielded a `101` and then zero further bytes, ever — no error, no close, the connection idle
forever. `client.rs`'s own read direction (`read_response_head`, returning `(head, leftover)`)
already handles exactly this hazard for the opposite direction; `lib.rs`'s `read_head` was the
"only one side fixed" half `client.rs`'s module doc calls "the headline fix."
*Ruling:* spec §4.1's "no re-read, no peek" sentence is about a request/response **body**, which
neither a `GET` nor a WebSocket upgrade carries — it licenses `upgrade` never going back to the
stream to look for more of the *request*, and says nothing about bytes the caller already holds
for an unrelated reason (an opportunistic pipelined frame). Discarding them was an unlicensed
reading of that sentence, not something it actually required.
*Replacement:*
- `lib.rs`'s `read_head` returns `(RequestHead, Vec<u8>)` — the parsed head plus whatever
  followed its terminator in the same read buffer — threaded through `handshake` and
  `handle_upgrade` to `ws::upgrade`. The busy-refusal path (`ws::refuse_with_close`, J2)
  discards it deliberately: the client already learns it was refused via the close frame's own
  code, so whatever it pipelined ahead of that answer is moot.
- `ws.rs`'s `upgrade` gains a `leftover: Vec<u8>` parameter and builds its read-side codec with
  `WebSocket::from_partially_read(ReadOnly { inner: read_half }, leftover, Role::Server,
  Some(websocket_config()))` in place of `from_raw_socket` — the same constructor this crate's
  own tests already use for the client side of the identical hazard
  (`second_rpc_connection_while_busy_gets_101_then_close_1013`,
  `admitted_connection_round_trips_initialize_through_serve`, both `lib.rs`). The write-side
  codec is unaffected (`from_raw_socket` still — nothing is ever buffered ahead of an outbound
  socket). `adapters`'s own three-argument signature (Amendment A9) is untouched, so
  `client.rs`'s call site keeps compiling unchanged: the leftover-aware construction is a new
  internal helper, `adapters_with_leftover`, that `adapters` itself now calls with an empty
  `Vec` — behaviorally identical to the old unconditional `from_raw_socket` path, since
  `WebSocketContext::from_partially_read` with an empty `part` builds the same `FrameCodec`
  state `WebSocketContext::new` does.
- `gateway-crate.md` §4.1's closing paragraph (previously: "the socket is positioned exactly at
  the first WebSocket frame... `WebSocket::from_raw_socket(stream, Role::Server, None)` take
  over with no re-read and no peek") is corrected to name `from_partially_read` and the
  `leftover` parameter, distinguishing "no re-read of the request" from "no discarding of bytes
  already in hand" (applied in place).
- `ws.rs`'s own module doc ("No re-read, no peek") gains the same distinction, so a future
  reader cannot re-derive the discard from the same sentence a second time.
*Applies to:* Task 7, already landed (`crates/gateway/src/ws.rs`'s `upgrade`/`adapters`) and
Task 11, already landed (`crates/gateway/src/lib.rs`'s `read_head`/`handshake`/
`handle_upgrade`) — both touched in the same review pass that found M1, M2, J2, S3, S5 and S6.
Authorized in that review to edit `ws.rs` despite it being Task 7's file, since Task 11's own
fix is incomplete without it.

**A27 — J3 (adversarial review 2026-08-24): the `--assets DIR` static-asset decision table had
two independent implementations, and `AssetSource` — added specifically to prevent that —
never had a real caller.** A prior review pass (S5, 2026-08-23) made `assets.rs`'s primitives
(`mime_for`, `STATIC_ASSET_EXTENSIONS`, `extension_of`, `is_path_traversal`, `serve_from`)
`pub(crate)` and added `AssetSource` so Task 11's configured-root path could inherit §7.2's
status table, §7.3's extension set, and §7.4's cache rule structurally. Task 11 could not
actually use it: `Asset`'s fields were `&'static str`/`&'static [u8]`, and a `--assets DIR`
request must re-read its file from disk on every request (so a Vite rebuild is visible without
a `cargo build`) — a `'static` slice per request would mean leaking its bytes forever. Task 11
therefore wrote a parallel `serve_configured` in `lib.rs` that never named `AssetSource` or
`serve_from` at all, duplicating eight rules by hand: the §7.2 method row and its `Allow`
literal; the traversal→`403` row; the §7.3 extension gate and its `404`-vs-fallback branch; the
`/index.html` fallback target; the `HEAD`/`GET` body split; MIME derivation; the §7.4
`Cache-Control` value; and the check ordering. Two had already diverged and were separately
repatched before this pass found the root cause: the `503` row (S5 itself, giving the
configured path an empty-source `503` the embedded path already had) and the traversal check
(M1, a `//abs/path` escape `strip_prefix('/')` let through).
*Ruling:* `Asset` gains a lifetime parameter (`Asset<'a>`, `ASSETS: &[Asset<'static>]`), so
`serve_from` can take a per-request table built from bytes read off disk — `lib.rs`'s
configured-root path resolves its own candidate (the direct hit, or the `/index.html` fallback)
and calls `assets::serve_from` with a one-element (or, for a missing/empty root, explicitly
empty) table, rather than reimplementing the table it would otherwise have looked up against.
`AssetSource::Configured` gains a `dir: &'a Path` field so `serve_from`'s own empty-table `503`
can name the `--assets` flag the same way it already names the build command for
`AssetSource::Embedded` — one `write_503` call site for both, not two.
*Replacement:*
- `gateway-crate.md` §7.5 — "Same routing, same status codes" is now structurally true (both
  sources call `assets::serve_from`), not merely intended; a footnote names the function.
- `assets.rs`'s module doc, `AssetSource`'s own doc, and `mime_for`'s `#[allow(dead_code)]`
  rationale are corrected in place to describe the real caller rather than a forward reference
  to a task that had already landed without using them.
- **Amendment A24 (the `.JS` case-folding question left for the maintainer) had two homes**
  before this pass — `STATIC_ASSET_EXTENSIONS` was consulted from both `assets.rs`'s own
  `serve_from` and `lib.rs`'s independent `serve_configured`, so a future case-folding ruling
  would have had to be applied in both places to take effect. `serve_from` is now the only
  caller of that set for either source, so the ruling, whenever it lands, has one home.
*Applies to:* Task 8 (`crates/gateway/src/assets.rs`, `crates/gateway/build.rs` — the generated
table's element type changes with no change to what `build.rs` emits) and Task 11
(`crates/gateway/src/lib.rs`'s `serve_configured`, rewritten to call `assets::serve_from`
instead of reimplementing it), both already landed.

**A28 — J5/S1 (adversarial review 2026-08-24): the `GET /healthz` probe had two independent
implementations, and its `"hephaestus"` product literal had three, pinned by nothing.**
`client::probe` duplicated `registry.rs`'s probe body — ~120 lines including the
`Content-Length` early-stop (registry.rs's own "S6" fix) — because `registry::probe` was
private and `bool`-returning, unreachable and un-honestly-widenable from `client.rs` at the
time (Task 13's own report, recorded in Task 13's text below). The `"hephaestus"` literal
existed in three places: `registry.rs` (a private const), `lib.rs`'s `serve_health` (its own
separate const, pinned equal to `registry.rs`'s only by an end-to-end test), and `client.rs`'s
probe body (a bare inline literal, pinned by nothing). The review proved the drift is not
hypothetical: renaming the literal consistently across `registry.rs`'s const, its own three
test fixtures, and `lib.rs`'s reader left every other test green while `client::probe` kept
comparing the old literal and would have returned `false` against every real daemon — silently
breaking Task 15's discover-or-start loop the moment it is implemented.
*Ruling:* `registry::probe` becomes `pub(crate) fn probe(record: &DaemonRecord) -> bool`;
`client::probe` becomes a one-line re-export of it (a real function, not a bare `pub use`,
since `pub use` of a `pub(crate)` item does not widen its effective external visibility).
`registry.rs`'s product literal becomes `pub(crate) const HEALTHZ_PRODUCT: &str =
"hephaestus"`, with `lib.rs`'s `serve_health` and `client.rs`'s (now-deleted) probe as its only
other would-be readers — `client.rs` no longer needs to read it directly at all, since the
comparison now lives entirely in `registry::probe`. `PROBE_RESPONSE_CAP` vs. `MAX_HEAD_BYTES`
(the reviewer's other named drift risk — `client.rs`'s copy used the latter where the original
uses the former) is resolved the same way: `client.rs`'s duplicate reader, and with it the
mismatched constant, is deleted rather than reconciled in place.
*Replacement:* `registry.rs`'s module doc ("only two fields `probe` (private below) reads") and
`DaemonRecord.endpoint`'s field doc ("Read by `probe` (private)") are corrected in place —
`probe` is `pub(crate)` now. `client.rs`'s module doc's second "thing this task's plan text got
wrong" is corrected to describe the re-export rather than the (now-deleted) independent
implementation it used to justify.
*Applies to:* Task 9 (`crates/gateway/src/registry.rs`, visibility only — the probe's own logic
is untouched, a real vulnerability-relevant fix is not being reopened) and Task 13
(`crates/gateway/src/client.rs`, ~120 lines deleted), both already landed. `lib.rs`'s
`serve_health` (Task 11) is also touched, reading the moved constant by its new path.

**A29 — J4 (review 2026-08-24): `client::connect` returned a locally-defined `ConnectError`
instead of this crate's own `GatewayError`, past the point where the reason for the split had
expired.** Task 13's own text below (`connect(endpoint, &Secret) -> Result<(...),
GatewayError>`) was right the whole time — it is what Task 13's implementer could not honor,
because `lib.rs`'s `GatewayError` was `{DaemonExists, Other(String)}` when `client.rs` was
written concurrently with `lib.rs`'s own Task 11, and that shape cannot type-distinguish a
`403` from a plain connection refusal (a distinction Task 15's discover-or-start loop requires,
and which Global Constraint 18 and this plan's own no-string-matching precedent both forbid
solving by inspecting an error message). Defining `ConnectError` as its own type at the time
was the correct call, recorded honestly in `client.rs`'s own module doc as a worked-around
plan defect rather than silently followed; leaving two error types in one crate for one
workflow, once `lib.rs` was no longer being concurrently written, was not.
*Ruling:* `GatewayError` gains `Forbidden`, `Refused(io::Error)` and `InvalidHandshake(String)`
— `ConnectError`'s three distinguishing variants, folded in verbatim; its fourth
(`Io(io::Error)`, no distinction worth typing) folds into the pre-existing `GatewayError::Other`
instead. `client::connect` returns `GatewayError` directly; `ConnectError` is deleted.
`cli`'s Task 14 mapping (`GatewayError::DaemonExists -> ExitCode::from(EXIT_DAEMON_EXISTS)`,
spec §6.5 step 3) is unaffected: it matches `DaemonExists` by name and falls through to the
same plain-failed-exit arm for every other variant, the three new ones included, so nothing
about that mapping needed to change for it to keep holding — verified directly against
`GatewayError`'s current definition, since Task 14 has not been implemented in this checkout to
verify against its own code.
*Replacement:* Task 13's text below is corrected in place: `probe(&DaemonRecord) -> Discovery`
is not implementable from one record — `Discovery::Foreign`/`Live`/`Stale` all need directory
context (`cwd`, `db`, `root`) a bare `DaemonRecord` lacks, which is exactly why `registry.rs`'s
real `probe` (A28) returns `bool`, not `Discovery` — corrected to `probe(&DaemonRecord) ->
bool`. Its `connect(...) -> ... GatewayError` line needed no correction; a sentence is added
confirming it is accurate again as of this amendment, rather than leaving a reader to wonder
whether it was ever true.
*Applies to:* Task 10 (`crates/gateway/src/lib.rs`'s `GatewayError`, three variants added) and
Task 13 (`crates/gateway/src/client.rs`'s `connect`, return type only — its body is unchanged
apart from the mechanical rename), both already landed.

**A30 — S2 (adversarial review 2026-08-24): the one test covering the seam Tasks 11 and 13
exist to create was `#[ignore]`d with the reason it now names a landed task.** `client.rs`'s
`round_trip_against_a_real_listener` (Task 13's own Done criterion: "a full round trip against
Task 11's own `Listener`") was `#[ignore]`d "needs Task 11's `Listener`, not present in `lib.rs`
when Task 13 was implemented" — true when written, false since Task 11 landed in the same pass.
Until this amendment, no test drove `client::connect` against a real `Listener`:
`lib.rs`'s own `admitted_connection_round_trips_initialize_through_serve` proves `Listener`
accepts a correctly-formed connection using raw `tungstenite`, and `client.rs`'s other tests
prove `connect` builds a correctly-formed one against a hand-driven fake server, but nothing
proved the two halves fit together — exactly the gap an integration point exists to close.
*Ruling:* the ignored test's `panic!()` body is replaced with the real round trip — bind a
`Listener` on a fresh temp `state_dir`/`cwd`, read its published secret the same way a real
client would, run it on a spawned thread, `connect`, write one `initialize` line, and read the
reply — and the `#[ignore]` attribute is dropped.
*Applies to:* Task 13 (`crates/gateway/src/client.rs`), already landed.

**A31 — A11 is wrong and Task 12 was right to refuse it (adversarial review 2026-08-24).** A11
(above) replaced the plan's uncompilable `IDLE_SHUTDOWN / IDLE_TICK` prose with two suggested
fixes: `.as_secs()` on both sides of the division, or `div_duration_f64`. The `.as_secs()` half
is proven unusable, not merely inelegant: Global Constraint 15 forbids a test waiting out the
real 10s `IDLE_TICK`, so every idle-shutdown test in this crate injects a sub-second tick
through `set_idle_tick_for_test`, and `Duration::as_secs()` truncates any sub-second value to
`0` — a real-window example, `300s.as_secs() / 20ms.as_secs()`, is `300 / 0`, and this crate's
own test 2 (`admission_then_disconnect_resets_the_idle_clock_by_tick_count`, window `tick *
ticks_needed` = `30ms * 4` = `120ms`, tick `30ms`) is `120ms.as_secs() / 30ms.as_secs()` = `0 /
0` — a divide-by-zero panic on the dispatch thread either way, for the exact values this
crate's own suite exercises, not a hypothetical edge case.
*Ruling:* A11's *first* prescription (`.as_secs()` on both sides) is withdrawn, disproved by
this crate's own test discipline rather than merely superseded by taste. A11's *second*
prescription (`div_duration_f64`) is confirmed workable — it produces the correct tick count on
every case this crate's suite exercises — but Task 12 declined it in favor of dividing through
`u128` nanoseconds with `div_ceil` instead, to keep the computation exact and keep floating-
point rounding away from a shutdown threshold. A11's own binding condition — that
`config::IDLE_SHUTDOWN` and `config::IDLE_TICK` themselves stay `Duration` at their declaration,
never becoming raw `u64` seconds — holds under the shipped implementation exactly as it held
under both of A11's original suggestions; only the specific `.as_secs()` mechanism is withdrawn.
A11's own compile-proof (`Duration` implements `Div<u32>`, not `Div<Duration>`) is unaffected
and remains the correct diagnosis of the plan's original prose bug.
*Applies to:* Task 12, already landed (`crates/gateway/src/lib.rs`'s `ticks_for_window`,
`:648` at the time of this amendment); narrows Amendment A11 above rather than deleting it.

**A32 — Global Constraint 1's justification for "`Server` never crosses a thread boundary" is
false; the constraint's conclusion stands on discipline instead, not on the type system
(adversarial review 2026-08-24, compile-tested).** Global Constraint 1 (above) says `Server`
"holds an `Rc<RefCell<ControlInbox>>` during a turn (`crates/server/src/controls.rs:513-523`)
and is therefore not `Send`." This is false: `assert_send::<hephaestus_server::Server>()`
compiles (pinned as `crates/gateway/src/lib.rs`'s `tests::server_itself_compiles_as_send`).
`Server`'s own field is `controls: Option<ControlInbox>` (`crates/server/src/dispatch.rs:284`),
and `ControlInbox` itself holds no `Rc`. The `Rc<RefCell<ControlInbox>>` Global Constraint 1
points at is real, but it lives in two other types — `LiveControls`
(`crates/server/src/controls.rs:523`) and `ChannelApprover` (`:549`) — both constructed by
`dispatch_submit_turn` and dropped when a turn returns; neither is a field of `Server`, and
neither outlives the stack frame that built it. Nothing in `Server`'s own type forbids a caller
from moving it to another thread between turns.
*Ruling:* Global Constraint 1's *conclusion* — `Server` and `SessionStore` never cross a
thread boundary — stands and remains binding; no task or test may rely on either type crossing
one. Its *reason* is corrected: not "`Server` is not `Send`," but this crate's own single-
threaded dispatch contract (`Listener::run` is the only place `server: &mut Server` is ever
named, spec §2.1's dispatch thread) together with `server-crate.md` §6.4.3's single-writer-by-
type discipline for `SessionStore`. The invariant is enforced by every author's discipline and
by `Listener::run`'s own shape, not by the compiler — a future change that gave `Server` a
second caller on a second thread would compile today without this amendment's correction being
understood, which is exactly why Task 12's "no running turn" conjunct (spec §6.6, this plan's
Task 12 section) must stay written down as a rule to maintain, not be deleted as something the
type system would catch if it were ever broken.
*Replacement:* Global Constraint 1's text above — the sentence "`Server` holds an
`Rc<RefCell<ControlInbox>>` during a turn (`crates/server/src/controls.rs:513-523`) and is
therefore not `Send`" is superseded by this amendment's *Ruling* paragraph; a reader reconciling
the two should treat this amendment as authoritative.
*Applies to:* Global Constraint 1 (this document, text unchanged in place — corrected here
rather than edited at the point of citation, matching this section's own precedent of amending
rather than silently rewriting binding text); `crates/gateway/src/lib.rs`'s `Listener::run` doc
and this file's own module doc, both already corrected in place to match, plus the new
`tests::server_itself_compiles_as_send` compile-time pin (all already landed).

**A33 — Fix 1 (adversarial review 2026-08-24, confirmed by execution): a failure between
`Listener::bind` publishing the registry record and `Listener::run` ever being called orphaned
that record forever, secret included, with no shipped recovery.** Spec §6.5 step 3 mandates
publish-before-`open_store` — that ordering is not negotiable — but cleanup (`shutdown_idle`,
Task 12) lived only inside `run`, which is not called until after `cli::run_serve_ws` has
already called `open_store`, `load_config`, and written the ready line, every one of which can
fail. Proven live: `--db` pointing at a directory makes `open_store` fail; the process exits `1`
with the record still on disk; and every LATER `hephaestus serve --listen` for that cwd — the
same bad `--db`, a good `--db`, or the plain default — exits `44` (`EXIT_DAEMON_EXISTS`) in
total silence, forever, because `registry::publish`'s `hard_link` keys on `cwd` alone and never
checks whether anything is actually listening. Task 15's `Stale`-record recovery
(`registry::discover`, spec §6.5's client loop) would fix this, but no shipped code path calls
it yet — Task 15 is not built by this pass.
*Ruling:* `impl Drop for Listener` (`crates/gateway/src/lib.rs`) performs the identical
best-effort compare-and-delete `Listener::shutdown_idle` (Task 12) already performs on the
idle-shutdown path — delegating to that same function rather than duplicating its body — guarded
by a new `registry_removed: bool` field so a `Listener` whose `run` already did the
compare-and-delete is never asked to do it again. A plain `bool`, not a second copy of the
atomic type `busy` uses (Global Constraint 4's Done criterion — `grep -n 'AtomicBool'
crates/gateway/src/lib.rs` finds exactly one — must keep holding): both of the guard's readers,
`run`'s idle-shutdown branch and `Drop::drop`, hold `&mut self` once Amendment A34 lands, so no
atomic is needed to make the two agree. `Drop::drop` never panics — logged, best-effort, the
same treatment `shutdown_idle` already gives a `RegistryError`.
*Replacement:* none to existing spec or plan prose — this closes an implementation gap neither
Task 11's nor Task 12's own text anticipated (an early return between `bind` and `run`), not a
wrong sentence to correct.
*Applies to:* Task 11 (`crates/gateway/src/lib.rs`: the new `impl Drop for Listener`, the new
`registry_removed` field, `Listener::shutdown_idle` changed from `&self` to `&mut self` and made
idempotent) and Task 14 (`crates/cli/src/main.rs`'s `run_serve_ws`: `let listener` → `let mut
listener`, one line, forced by Amendment A34, not by this one — `listener` going out of scope on
any of that function's early returns now runs `Listener`'s own `Drop` with no other change to
this function's body).

**A34 — Fix 2 (adversarial review 2026-08-24, compile-tested): `Listener::run(&self, ..)` let
two callers each admit one connection at once, from outside this crate, with no misuse beyond
calling a documented public method twice.** A downstream crate compiled, cleanly, against this
crate's own public API:
```rust
fn two_dispatch_threads(l: &Listener, a: &mut Server, b: &mut Server) {
    std::thread::scope(|s| {
        s.spawn(|| { let _ = l.run(a); });
        s.spawn(|| { let _ = l.run(b); });
    });
}
```
Each call mints its own busy flag and its own accept thread over its own `try_clone` of the same
socket, so Global Constraint 4's "one admitted connection at a time" becomes two, each
independently admitting one, and two independent idle clocks each call the registry delete. A
`&self` receiver made this a caller's ordinary Rust, not a misuse this crate could ever observe
or refuse from the inside.
*Ruling:* `pub fn run(&mut self, server: &mut Server) -> Result<(), GatewayError>`. Two
overlapping `&mut Listener` borrows of the same value do not compile, so the race has no way to
exist rather than merely being discouraged in a doc comment. Verified negatively: the identical
snippet above, built as a scratch crate outside this repository against this crate's real,
compiled API (`[workspace]` root, absolute `path =` dependencies, no source changes on the
snippet's side), now fails with:
```
error[E0524]: two closures require unique access to `*l` at the same time
error[E0596]: cannot borrow `*l` as mutable, as it is behind a `&` reference
```
This is also what lets Amendment A33's `Drop` guard be a plain `bool`: both of its readers
(`run`'s idle branch and `Drop::drop`) now hold `&mut self`, never a second thread, so no atomic
is needed to make the two agree.
*Replacement:* none — Task 11's own text already typed the *parameter* as `&mut Server`; it
never specified `&self` vs. `&mut self` for the receiver itself, so there is no literal sentence
to correct, only an implementation choice to fix.
*Applies to:* Task 11 (`crates/gateway/src/lib.rs`, `Listener::run`'s receiver) and two ripple
sites, both mechanical (`let` → `let mut`, no behavior change): Task 14
(`crates/cli/src/main.rs`'s `run_serve_ws`) and Task 13's Amendment A30 test
(`crates/gateway/src/client.rs`'s `round_trip_against_a_real_listener`). The second ripple site
was not anticipated by this fix's own task brief, which named only the `cli` call site, and
`client.rs` is outside that brief's stated file list — recorded here because leaving it unfixed
means the crate does not compile, which no reading of that brief's own Done criteria (`cargo
test -p hephaestus-gateway` green) can be reconciled with. One line, `let listener` → `let mut
listener`, no other change to that file.

**A35 — Fix 3, raised rather than resolved (adversarial review 2026-08-24, confirmed by
execution): spec §2.3 and §6.6 do not rule on what a client observes, or what `registry::discover`
concludes, once `Listener::run` has returned but the process has not yet exited — and no
mechanism available under this crate's own stated constraints closes that window cleanly.**
Proven live, against a `Listener` whose `run` had already returned via idle shutdown: `GET
/healthz` keeps answering `200` with the same body, indefinitely; a WebSocket upgrade attempt
still gets a real `101 Switching Protocols`, and the connection is then silently dropped with no
close frame at all — `ctx.admitted_tx.send(..)` fails because `run`'s own `admitted_rx` died with
its stack frame, and `handle_upgrade` discards the failed send's payload without inspecting it, so
the freshly-built connection just drops, closing the socket out from under the client. A browser
sees a `101` immediately followed by a bare EOF: no `1013`, no code, no reason, structurally
indistinguishable from the daemon crashing mid-handshake — the exact ambiguity spec §2.3 gives
the `1013` refusal existing to avoid in the first place. The mechanism is `run`'s own accept
thread (census thread 1) and every handshake thread it spawns: both hold their own
`try_clone`'d socket and their own `Arc<HandshakeContext>` clone, independent of `run`'s now-dead
stack frame, and nothing in this crate ties either to `run`'s own lifetime — a decision `run`'s
own doc already named ("deliberately not joined") without naming this consequence. This is also
why a leaked registry FILE (a `shutdown_idle` I/O failure — already named as a risk in that
function's own doc, before this amendment existed to explain the other half) is not reliably
recognized as stale: `discover`'s liveness check is connect-and-probe (spec §6.4), and the socket
keeps producing a `Live`-shaped answer regardless of the daemon's own internal decision to stop.
*Assessment (what was considered and why each is refused):* (a) a second cross-thread flag the
accept thread polls to self-stop — breaks Global Constraint 4's Done criterion that this file
contain exactly one occurrence of the atomic type its busy flag uses, and, more fundamentally, a
polling redesign only helps a connection that arrives *after* the accept thread's next lap
through its loop; the very first post-shutdown connection — the one this amendment's own proof
exercises — is already inside `handle_upgrade` by the time any such check would run, so it does
not even close the proven window. (b) a dedicated stopper thread, or a nonblocking-`accept`-plus-
sleep polling loop in place of the current blocking one — breaks Global Constraint 12 (no new
permanent thread; a polling rewrite of the existing accept thread is a smaller ask but is still an
unproven, nontrivial redesign of thread 1's own blocking contract, not a bounded fix). (c) closing
the listening socket's file descriptor from another thread to unblock the blocked `accept()` —
needs either the `libc` crate (Global Constraint 9 refuses it by name) or hand-written `unsafe
extern "C"` FFI (forbidden outright, `#![forbid(unsafe_code)]`), and is independently unreliable
per-platform even if either were available — which is the exact reason `run`'s own doc already
declined it, for a different consequence, before this amendment existed. (d) reusing the existing
busy flag, setting it permanently once `run` decides to return, so every later upgrade attempt
takes the `1013` branch — the one mechanism that adds no atomic, no thread, no dependency, and no
`unsafe`, so it was built and tested. It closes exactly half the proven symptom (a real close code
now reaches the client) and leaves `/healthz` completely unaddressed, while permanently mislabeling
the reason as `"busy: one client at a time until multi-client lands"` on a daemon that will never
free up — trading a documented, understood gap for an undocumented, misleading one. Not shipped.
*Ruling:* documented, not implemented. `Listener::run`'s own doc, at the exact paragraph that
already declines to join the accept thread, now names precisely what a client observes in this
window and why `registry::discover`'s connect-and-probe liveness check cannot detect it on its
own — see that paragraph (`crates/gateway/src/lib.rs`) for the full text.
*Replacement:* none to existing spec or plan text — nothing currently claims this window is
closed, so nothing is being corrected; this raises a question spec §16 does not yet record,
in the same register as spec §16's own Q1–Q7, without inventing a Q8 inside a spec document this
plan's own amendment discipline edits only by dated amendment, never silently.
*Question for the maintainer:* should spec §6.6 (and, secondarily, §2.3) gain an explicit ruling
on shutdown-versus-in-flight-handshake — e.g. a stated "best-effort, not guaranteed" clause for
v1, or a scoped mechanism accepted as a new, narrow exception to Global Constraint 4 or 12 — and
should `/healthz` in particular keep answering after `run` returns, given that doing so is what
lets a leaked registry file (from a `shutdown_idle` I/O failure, or any future caller of
`Listener` that does not exit promptly after `run` returns) masquerade as `Live` to
`registry::discover`?
*Applies to:* Task 11 (`crates/gateway/src/lib.rs`, `Listener::run`'s accept-thread doc
paragraph — documentation only, no behavior change) and spec `docs/design/gateway-crate.md`
§2.3/§6.6 (no edit made here — flagged for the maintainer, the same disposition Task 17 already
gives spec §16 Q7).

**A36 — Fix 4 (adversarial review 2026-08-24, proven live): three tests answered `503` only
because this checkout's embedded asset table happens to be empty (no `web/dist`), not because
each test built that precondition itself — so `cargo test --workspace` and a Node build (`npm
run e2e`, which builds the bundle first per the web-client plan's own Task 8) could never both be
green on the same tree.** Global Constraint 13 requires a missing bundle to be tolerated, not
required — this defect inverted that: the suite passed only while `web/dist` stayed absent.
Proven live: `HEPH_WEB_DIST` pointed at a populated fixture directory plus `touch
crates/gateway/build.rs` (to force the build script to re-run) turned `GET /` from `503` into
`200`, and exactly three tests failed —
`assets::tests::serve_against_the_real_empty_assets_table_is_also_503`,
`tests::static_asset_request_needs_no_secret_but_still_needs_the_fence`, and
`tests::accept_loop_refuses_promptly_when_saturated_and_recovers_once_slots_free` — all three
asserting `503` with no explicit empty-table precondition of their own. Task 16 test 3's own
prescription ("static assets over a real socket, against a fixture table so the suite never
requires a built bundle") already states the discipline these three predate.
*Ruling:* each test now states its own precondition instead of inheriting one from the
filesystem, using the seams spec §7.5 and Task 8 already provide — no new seam added.
`assets::tests::serve_against_the_real_empty_assets_table_is_also_503` is split in two:
`serve_against_an_explicitly_empty_assets_table_is_also_503` (`crates/gateway/src/assets.rs`)
asserts `503` against an explicit `serve_from(&[], AssetSource::Embedded, ..)`, the same call
`empty_table_is_503_naming_the_build_command` already makes; and
`serve_matches_serve_from_over_asset_regardless_of_what_the_table_contains` recovers the
original test's own stated-but-not-actually-true purpose ("proving the wiring, not just
`serve_from`") by asserting `serve()`'s output is byte-identical to `serve_from(ASSETS,
AssetSource::Embedded, ..)`'s for the same request, for several requests, regardless of what
`ASSETS` currently contains — true whether this checkout's bundle is absent or built.
`tests::static_asset_request_needs_no_secret_but_still_needs_the_fence` and
`tests::accept_loop_refuses_promptly_when_saturated_and_recovers_once_slots_free`
(`crates/gateway/src/lib.rs`) both switch from `spawn_daemon()` to `spawn_daemon_with(|config|
config.assets_dir = Some(<a freshly created, genuinely empty temp directory>))` — spec §7.5's
`--assets DIR` seam, already present on `GatewayConfig` — so both route through
`serve_configured`/`configured_assets_dir_is_missing_or_empty`, which answers `503` for an empty
configured root exactly the way the embedded path's own empty-table check does (spec §7.5: "Same
routing, same status codes"), independent of whatever the real `ASSETS` table happens to contain.
*Replacement:* `assets.rs`'s own module doc — "every test below that needs a populated table
uses a hand-written fixture instead," which was true for populated-table tests but silent about
this one empty-table exception — is corrected in place with the defect and its retrofit, rather
than left to over-claim a completeness the suite did not actually have.
*Applies to:* Task 8 (`crates/gateway/src/assets.rs`, one test split into two, module doc
corrected) and Task 11 (`crates/gateway/src/lib.rs`, two tests' asset source changed from the
implicit real `ASSETS` table to an explicit empty `--assets` directory) — retroactively
describing a defect present since Tasks 8 and 11 first landed, fixed in this same pass.

**A37 — a client's own liveness probe cannot tell "nothing is listening" from "something is
listening but paused", and that ambiguity can put two live daemons on one SQLite database (new
spec §16 question, adversarial review 2026-08-25, confirmed with `kill -STOP`).** Spec §6.4
classifies a record `Stale` on ANY probe failure — connection refused, timeout, non-200, or a
mismatched body — with no distinction between those causes. `Listener::bind` binds the socket
and publishes the registry record before `Server`/`SessionStore` even exist and before the
accept thread starts (spec §6.5 steps 1-4; `TcpListener::bind` already accepts connections into
the kernel's own listen backlog, Amendment A2), so once a daemon has bound, a `TcpStream`
connect to it always succeeds — only the subsequent read can time out, bounded by
`PROBE_TIMEOUT` (2 s, `crates/gateway/src/config.rs`). A daemon that is merely paused —
`kill -STOP`, swapped out under memory pressure, or blocked inside a slow `open_store` on a
large database — is therefore read as `Stale` by any client that happens to probe it during the
pause, and spec §6.5's client loop does exactly what it is specified to do: compare-and-delete
the record (`registry::remove_if_unchanged`) and spawn a second daemon against the same `--db`.
Proven live: `kill -STOP` on a running daemon, then a second `hephaestus gui` for the same
project, produces two live processes and one `hephaestus.db` — the registry now names only the
second daemon; the first is still running, still holding its own open `rusqlite::Connection`.
Spec §6.4 mandates the classification and spec §6.5 mandates the delete, so the code follows
both specs exactly — this is not a defect in either. What no document states is the blast
radius: Global Constraint 1 and server-crate.md §6.4.3 forbid a second `SessionStore`/
`rusqlite::Connection` at *thread* level, inside one process; neither says anything about
*process* level, across two, and nothing here does either. SQLite's own file locking is the
only thing currently preventing corruption — not this crate's design.
*Ruling:* raised, not resolved — recorded as spec §16's new **Q10**. No mechanism is proposed
or costed here; the maintainer has not yet ruled on what a fix would even need to be (a longer
grace probe, a second confirming probe before a client is licensed to delete-and-replace, or an
accepted v1 reliance on SQLite's own locking).
*Replacement:* none to existing spec or plan text — neither §6.4 nor §6.5 currently claims this
window is closed, so nothing is being corrected; this raises a question spec §16 does not yet
record, in the same register as Q1-Q9, per this plan's own amendment discipline (edit §16 only
by dated amendment, never silently — the precedent A35/Q9 already set).
*Applies to:* spec `docs/design/gateway-crate.md` §16 (new Q10, added by this amendment) and,
secondarily, §6.4/§6.5 (no edit made to either — flagged for the maintainer, the same
disposition Q9/A35 already has for its own window).

**A38 — a registry key collision does not just prevent mis-attachment (as spec §6.1 says it
does); it denies `hephaestus gui` permanently, with no operator recourse, which no document
says (new spec §16 question, adversarial review 2026-08-25).** `registry::key_for_cwd`
(`crates/gateway/src/registry.rs`) is `cwd.replace('/', "-")`, so `/x/a/b` and `/x/a-b` collide
on the identical filename. Spec §6.1 names this ambiguity explicitly and says the record's own
canonical `cwd` field, compared by §6.4, mitigates it — true as far as it goes:
`Discovery::Foreign` is exactly what a caller asking about `/x/a-b` gets back when the file at
that shared key actually names `/x/a/b`, never a wrong `Live`/`Stale`
(`registry::tests::discover_with_a_flattened_path_collision_reads_as_foreign_not_the_callers_own`
already pins exactly this — mis-*attachment* is prevented). What §6.1 does not say is what
happens next: spec §6.5's client loop treats `Foreign` as an immediate, terminal refusal —
"never overwrite" — with no `--force`, no fallback key, no distinct-key retry of any kind. The
second project is not merely refused ATTACHMENT to the first project's daemon (correct); it is
refused `hephaestus gui` entirely, forever, for as long as both directories exist. Proven: two
directories sharing a flattened key, `gui` in the first, then the second: `refusing to overwrite
it`, exit 1 — and every later invocation in the second directory repeats the identical refusal,
because nothing about the situation changes on its own. `-` is not a rare character in project
directory names (`my-project`, any `feature-branch` checkout, ordinary `npm`/`cargo`
convention); this is not a contrived edge case.
*Ruling:* raised, not resolved — recorded as spec §16's new **Q11**. One narrow, genuinely
non-behavioral improvement IS implemented here (Global Constraint 18 permits a diagnostic that
adds no new decision): `discover_or_start`'s `Foreign` error message
(`crates/cli/src/main.rs`) now names the collision explicitly when the two cwds differ AND
flatten to the same registry key — `record.cwd != cwd && key_for_cwd(&record.cwd) ==
key_for_cwd(cwd)` — leaving the message exactly as before for `Foreign`'s OTHER cause (the same
cwd, a different `--db`; spec §6.5), which is not a key collision at all and needs no added
note. Pinned by `discover_or_start_foreign_names_a_registry_key_collision_when_there_is_one`
(new) alongside the existing `discover_or_start_foreign_returns_immediately_and_deletes_nothing`
(asserted to stay silent, since its two cwds do not collide). Everything else — `--force`, a
fallback key, an alternate flattening scheme — is the maintainer's to rule on.
*Replacement:* none to existing spec or plan text — §6.1 is not wrong about what it claims
(mitigating mis-attachment); it simply never follows the claim to its "then what" for the
collision case, which this amendment supplies as a new question rather than a correction.
*Applies to:* `crates/cli/src/main.rs` (`discover_or_start`'s `Foreign` arm — implemented,
diagnostic-only, plus its new test) and spec `docs/design/gateway-crate.md` §16 (new Q11) and
§6.1 (no edit made there — flagged for the maintainer).

**A39 — Q5's own conclusion, wherever it is eventually written up, is scoped narrower than the
evidence needs it to be: measuring only the `Absent`-race path misses the path that actually
spends the attempt budget (adversarial review 2026-08-25).** Spec §16 Q5 asks whether
`DISCOVERY_ATTEMPTS = 3` (`PROVENANCE: NONE.`, §11) can be removed, and defers the answer to
Task 19's measurement of "how often the loop consumed more than one attempt" — without saying
which STARTING CONDITION that measurement must be taken from. The obvious one to reach for is
the one already exercised end-to-end
(`two_concurrent_gui_invocations_produce_one_daemon_and_the_same_url`,
`crates/cli/tests/end_to_end.rs`): two `gui` invocations racing from `Discovery::Absent` — no
prior daemon, no stale record, the ordinary `hard_link` race. 30 such races: exactly one retry
every time — a plausible basis for concluding `DISCOVERY_ATTEMPTS = 3` carries "one full spare"
beyond what practice needs. Re-measured at larger scale, the `Absent`-only claim genuinely
holds, and holds well: 50 runs idle, 80 runs under background load, 160 runs at 8-way
concurrency — max 1 retry observed, 0 failures, in every configuration.
`Absent` is not the only starting condition this constant has to survive, and it is not even the
common one. The ordinary "last daemon died — idle shutdown, a crash, a killed terminal — and two
windows get reopened on the project at once" case starts every racer from `Discovery::Stale`,
not `Absent`: EVERY racer's first `discover()` already finds the dead record, and every one of
them must delete-and-retry before any can spawn. Measured: `N=8` racers from a shared stale
record, retries-consumed distribution `{0: 100, 1: 98, 2: 2}` (200 runs); `N=16`, `{0: 372, 1:
102, 2: 6}` (480 runs). Combined, 8 of 680 invocations consumed 2 retries — the LAST of
`DISCOVERY_ATTEMPTS`'s 3 attempts (indices 0, 1, 2; 2 retries means attempts 0 and 1 both hit
`Stale`-remove-retry and only the final attempt, 2, succeeds) — meaning those 8 invocations had
**zero attempts left to spare**. One more racer, one slower disk, one contended `daemons/`
directory, and any of them would have hit `discover_or_start`'s fatal "could not reach or start
a daemon … after 3 attempts" and exited 1 — in the ordinary case of reopening a project after
its daemon died, not an adversarial one.
*Ruling:* spec §16 Q5's own disposition sentence is corrected in place (this amendment) to
require BOTH measurements from Task 19, not the `Absent`-only one a reader would otherwise reach
for first, and the two distributions above are recorded there as the evidence gathered so far.
No change to `DISCOVERY_ATTEMPTS`'s value or to the discover-or-start loop's shape — Q5 remains
**OPEN**, held by the maintainer, exactly as before. This amendment corrects the SCOPE of the
evidence a future ruling is made against, not the ruling itself (Global Constraint 18).
*Replacement:* spec §16 Q5's text — "plan Task 19 records how often the loop consumed more than
one attempt, which is the evidence the decision needs" — is corrected to name both starting
conditions by name (`Absent` and `Stale`), since "the loop" was ambiguous between them and the
two give materially different answers. See the corrected §16 Q5 for the exact text.
*Applies to:* spec `docs/design/gateway-crate.md` §16 Q5 (corrected in place by this amendment)
and plan Task 19 (not yet run — its precondition, Global Constraint 20, is not yet met — so not
edited here; when it runs, it must report both distributions above, not only the `Absent` one,
and should extend the `Stale`-path measurement past `N=16`, since the `N=8 -> N=16` trend in
this amendment's own numbers is monotonically worse, not flat, and Task 19's own row is where
that trend either continues to be characterized or is shown to plateau).

**A40 — Task 17's own "stale citations found and fixed" table is now itself stale, in exactly
the way it exists to prevent, and a citation-form nit the reviewer separately named is recorded
here rather than applied out of this task's scope (adversarial review 2026-08-25).** That
table's `gateway-crate.md §8.4` row records a set of "real" line numbers Task 17 verified on
2026-08-25 for `db_path`, `config_path`, `continue_flag`, `parse_invocation`, and
`parse_invocation`'s own doc comment, plus the claim that `parse_invocation` is a "seven-arm
match" — and the table's very next row records a "real" line number for
`flag_scans_ignore_a_leading_verb` the same way. Re-checked against the current tree: every one
of those "real" line numbers has already moved, and `parse_invocation` now has **eight** arms,
counted directly against the current source
(`None`/`"tui"`/`"repl"`/`"serve"`/`"gui"`/`"--help"|"-h"`/a leading-dash catch-all/an unknown-verb
catch-all), not seven. Every number was accurate the day Task 17 wrote it; none is accurate now.
The cause is the same one that row's own "Now" column already names for why the SPEC's original
citations were converted to symbol names in the first place — `crates/cli/src/main.rs` was
under concurrent edit by Task 15 — and that cause needs no correction; it is honest and already
recorded. What needs correction is that the PLAN's own record of the fix reintroduced the exact
failure mode the fix exists to avoid: a second generation of line numbers, embedded as a
parenthetical "(real: …)", in a table whose entire premise is that line numbers in this file go
stale. (This amendment's own drafting confirmed it in real time: cross-checking `db_path`,
`config_path` and `continue_flag` against the tree found them exactly where the reviewer said —
`:132`, `:154`, `:147` — but by the time this amendment's OWN nearby edits to `main.rs`, for
A38, had landed, `flag_scans_ignore_a_leading_verb` had already moved again. No line number is
written into this amendment for that reason — symbol name only, as the ruling below requires.)
*Ruling:* the corrected form of both rows, symbol names only, no line numbers anywhere: the
`gateway-crate.md §8.4` row's citation is `db_path` / `config_path` / `continue_flag` /
`parse_invocation` / `parse_invocation`'s own doc comment, all in `crates/cli/src/main.rs`, with
`parse_invocation` now an **eight**-arm match, not seven; the "three linear argv scans" count
Task 17 also corrected there stands (Task 14 added a fourth). The
`flag_scans_ignore_a_leading_verb` row's citation is that function's name alone, same file. Per
this task's own scope for `docs/plans/gateway-crate-plan.md` (amendments, appended after A36),
this correction is recorded here rather than rewritten into Task 17's own table in place — this
plan's own discipline corrects a completed task's record by dated amendment, not by silent
edit, which is the same discipline that produced the stale table in the first place, so leaving
it standing and superseding it here (rather than re-editing a table whose editor is no longer
the same task) is the more consistent choice, not merely the more cautious one.
Separately: the reviewer also named a citation-FORM defect in `docs/design/gateway-crate.md`
itself — outside this task's `§16`-only editing scope for that file, so recorded here rather
than applied. §6.2's `registry.rs:98-100` (describing jcode's `ServerRegistry`) and §6.3's
`registry.rs:86-87` (describing jcode's `set_permissions_owner_only` call site) are both BARE
citations into jcode's `crates/jcode-base/src/registry.rs` — confusable with THIS crate's own
`crates/gateway/src/registry.rs`, the very file §6 specifies. The SAME section's own §6.1
already cites the identical jcode file correctly qualified —
"`crates/jcode-base/src/registry.rs:70-95`" — so the defect is an inconsistency within one
section, not a missing convention: one bare, one qualified, same target repository. The fix is
mechanical: prefix both bare citations with "jcode's `crates/jcode-base/src/registry.rs`",
matching §6.1's own already-correct form.
*Replacement:* `docs/plans/gateway-crate-plan.md`'s "Stale citations found and fixed" table
(Task 17's own section): the `gateway-crate.md §8.4` row and the
`flag_scans_ignore_a_leading_verb` row both have their parenthetical "(real: …)" line-number
fragments superseded by this amendment's symbol-only form above; "seven arms" is superseded by
"eight arms." `docs/design/gateway-crate.md` §6.2's `registry.rs:98-100` and §6.3's
`registry.rs:86-87`: both to be qualified as jcode's file, matching §6.1's own form — not
applied in this pass, recorded here for whoever next has that file's fuller scope.
*Applies to:* `docs/plans/gateway-crate-plan.md`'s Task 17 completion record (superseded by this
amendment's text, not rewritten in place, per this task's own append-only scope for this file)
and `docs/design/gateway-crate.md` §6.2/§6.3 (not edited — flagged for whoever next touches
those sections).

---

## After Task 19

Not part of this plan, and named so their absence is a decision. *Dispositions added 2026-08-30
(Task 19, batch G4): what has since landed is annotated in place rather than deleted, so the
reservation and its outcome read together.*

- **~~Multi-client~~ (gui.md §8 item 2, protocol-amendments-gui.md Amendment A) — LANDED
  2026-08-29 under protocol-amendments-gui-plan.md Task 4.** ~~Deletes this crate's `1013` refusal
  and the `AtomicBool` behind it.~~ It did exactly that — `grep -c AtomicBool
  crates/gateway/src/lib.rs` is now `0`, and every remaining `1013` mention is a historical note in
  a doc comment — as a deletion in `gateway` rather than a change to it, and the
  seam was where this bullet said it would be: a connection id on `Inbound` and a connection axis
  on `Subscriptions` (`crates/server/src/subscriptions.rs`), neither of which this plan touched.
  §2.3 carries the amendment; one clause of it survives for a different reason than the one it
  gave (`Listener::run` still drives one admitted connection at a time — concurrent service is a
  later task, named there).
- **~~`GET /blob/{hash}`~~ (gui.md §8 item 7) — LANDED 2026-08-30, commit `d014eb7` (batch G2b).**
  ~~Reserved from the SPA fallback by Task 4, answered by nothing until `ContentBlock::Image`
  lands~~ (protocol-amendments-gui.md Ruling B3a; web-client.md §2.3 item 6). The reservation did
  its job: the route was never answerable with `index.html`, and when the answer arrived it was a
  `Route::Blob` gated on `Carrier::Bearer` — the carrier `/healthz` already used, no new header
  vocabulary. The one thing this bullet did not anticipate is what blocked it for a batch: the
  gateway's HTTP threads had no path to `SessionStore`, ruled by the coordinator as a read-only
  `hephaestus_server::BlobReader` (`SQLITE_OPEN_READ_ONLY`, WAL, content-addressed immutability),
  with server-crate.md §2.3 carrying the single-writer exception and spec §4.2 the full account.
- **Backpressure** (gui.md §5.6, spec §2.5) — an inherited, named gap, not solved here. The fix is
  codex's (bound the gateway's outbound queue and *disconnect* the slow client rather than block or
  grow, `codex-rs/app-server/src/transport.rs:156-168`), and it is not v1's because taking it means
  choosing a queue depth with no measurement behind it. **Do not bound `serve`'s dispatch→writer
  channel** (`crates/server/src/transport.rs:114`) without re-deriving server-crate.md §6.4.3 —
  gui.md §5.6 forbids it, and the bound would recreate the mid-turn deadlock the split escaped.
- **Ed25519 device pairing** (spec §5.7) — the right answer the day remote lands. The row that will
  hurt first is **attribution**, not revocation: with one shared secret, gui.md §5.3's
  "first answer wins" on a broadcast approval has no record of who answered, which becomes a real
  audit gap the moment item 2 lands.
- **`ETag`, compression, keepalive, reconnect, token coalescing, `unix://`, `off`** — each recorded
  in its own spec section with a reason, and collectively the subject of Q7.
