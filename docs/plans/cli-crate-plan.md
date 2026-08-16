# Implementation Plan — `hephaestus-cli`

Executable by implementer subagents working test-first. Six tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/cli-crate.md](../design/cli-crate.md). Upstream:
[server-crate.md](../design/server-crate.md), [events-crate.md](../design/events-crate.md)
(both merged). Parent decisions: [docs/design.md](../design.md). Hard rules:
[AGENTS.md](../../AGENTS.md).

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited — preconditions, not suggestions

1. **Never call `Server::handle` from `cli`.** The REPL talks NDJSON over a `BufRead`/`Write`
   pair, always. A direct call would leave `serve`, `read_message`, `write_message`, and the
   whole `-32700/-32600/-32601/-32602` classification with no consumer — which is the single
   thing this crate exists to prevent (spec §1).
2. **`Seq` and `SessionId` are the server's to mint.** The REPL sends `EventDraft { at, body }`
   and never fabricates a `Seq`.
3. **Every append must satisfy all sixteen checks and `validate()`.** The REPL is the first
   client that has to do this without a loop; the five-event `say` batch (spec §3.2) is the
   minimal legal sequence and is not to be trimmed.
4. **Model-visible ⟺ logged.** The placeholder `Preamble` is a real logged event, not a local
   fiction. There is no client-side context state.
5. **Retry constants cite incidents** (AGENTS.md). Any timeout added here carries a comment
   naming the concrete failure that motivated it.

### Dependencies — the answer is no

6. **`cli` depends on `hephaestus-server`, `hephaestus-protocol`, and `hephaestus-events`.**
   The third is added deliberately in **Task 4**, ALLOWED map edited in the same change per
   AGENTS.md — see that task for the reasoning. **Plus `serde_json`**: forced by this plan's
   own `ClientError::BadMessage { source: serde_json::Error }` and by `Connection` serializing
   a `ClientMessage` to a line. It is named here because an earlier draft of this constraint
   said "and nothing else", which the code it mandates could not satisfy — a constraint the
   plan itself violates gets fixed, not reinterpreted. `serde` (the derive crate) is **not**
   needed; those impls live in `protocol`.

   Beyond those four: no
   `rustyline` (spec §5.4 — the REPL is a throwaway ratatui replaces; `rlwrap hephaestus repl`
   gets a user history and editing for free), no `clap` (an eleven-command `match` on `&str`),
   no colour crate and **no raw ANSI** (spec §5.1 — prefixes carry structure). If a task feels
   like it needs one, stop and report — an unlisted dependency is a plan defect to raise, never
   a constraint to reinterpret. `check_boundaries.py` cannot police this today: it filters on
   the `hephaestus-` prefix and so sees no external crate at all. Task 6 closes that gap.
7. **No async runtime, no channels, no client-side reader thread** (spec §2.1). The single
   `std::thread::spawn` in the crate is the *server* thread in `main.rs`.
8. `std::io::pipe()` is stable on the workspace toolchain (verified) — use it, do not add
   `os_pipe`.

### Engineering conventions

9. **Test-first.** Write the failing test, watch it fail, then implement. Tests live inline as
   `#[cfg(test)] mod tests` except the end-to-end tests in Task 6.
10. **Everything is generic over `BufRead`/`Write`.** No function in `connection.rs`,
    `render.rs`, `command.rs`, `session.rs`, or `repl.rs` touches `std::io::stdin`/`stdout`
    directly — only `main.rs` does. This is what makes the REPL testable from a scripted
    string, and it is an acceptance criterion, not a style note.
11. **Crate-level lints:** `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` in `main.rs`.
12. **Rust edition 2024**, `cargo fmt` default style. No `HashMap`/`HashSet` where iteration
    order reaches output — use `BTreeMap`/`Vec` so rendering is deterministic.
13. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-cli          # tasks 2–6
    cargo test --workspace                # task 1 (it touches server + protocol)
    python3 scripts/check_boundaries.py
    ```
14. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan bug — report it rather than inventing the type.

---

## Task 1: Server-side prerequisites (`last_turn`/`last_step`, the `jsonrpc` hole)

**Files:** `crates/protocol/src/response.rs`, `crates/server/src/{schema.rs, store.rs,
dispatch.rs, transport.rs}`.

**Touches `protocol` and `server`, not `cli`.** Two independent pieces, both blocking: the
REPL cannot append without knowing the next turn ordinal, and it cannot render errors correctly
while one branch reports the wrong category.

### 1a. `last_turn` / `last_step` on `SessionSummary`

The REPL must know which turn ordinal comes next before it can `say` anything (spec §3.4), and
the protocol could not answer it. Add to `protocol`:

```rust
pub struct SessionSummary {
    // …existing fields…
    /// Highest turn opened; `None` before the first `TurnStarted`.
    pub last_turn: Option<TurnId>,
    /// Highest step opened; `None` before the first `StepStarted`. Distinct from `last_turn`
    /// because a turn can be open with no step in it yet.
    pub last_step: Option<StepId>,
}

pub enum Response {
    // Carry the WHOLE summary: a client that just created or resumed needs `last_turn`
    // before it can append, and a second round trip to learn it would reintroduce exactly
    // the cost this field removes.
    SessionCreated { summary: SessionSummary },
    SessionResumed { summary: SessionSummary, repaired: Vec<RepairAction> },
    // …
}
```

**Mechanism: denormalised columns, not a query.** Both alternatives fail, and the reasons are
worth stating so nobody "simplifies" this later:

- *SQL over the indexed columns* is wrong: `events.turn`/`events.step` are populated only for
  **surface** events occupying a `SurfaceKey::Node`, and `TurnStarted`/`StepStarted` are
  **journal** events, so their columns are `NULL`. `MAX(turn)` would miss a turn opened but
  not yet spoken into and hand the next client an ordinal already in use.
- *`json_extract(body, '$.journal.turn')`* would put event-vocabulary knowledge into SQL — the
  second-definition hazard that keeps the projection out of SQL (server spec §3).
- *Deriving from the loaded log* cannot serve `session/list`, which summarises **unloaded**
  sessions — the entire point of `NotLoaded`.

So, following the `next_seq` precedent exactly:

- Schema: `last_turn INTEGER`, `last_step_turn INTEGER`, `last_step_step INTEGER` on
  `sessions` (bump `DB_SCHEMA_VERSION`). The two `last_step_*` columns are `NULL` **together**.
- `append` updates them in the same `UPDATE` and the same transaction as `next_seq`, from the
  `TurnStarted`/`StepStarted` drafts in the batch.
- `load` asserts they match the maxima observed while walking rows through `append_event` —
  free, since the walk already happens — and returns `StoreError::Inconsistent` otherwise.

**While in `row_to_summary`, fix the lineage-pair defect** (ledger note): `parent_session` /
`parent_seq` is a pair, and the current `unwrap_or(0)` silently fabricates `Seq(0)` when the
session is present but the seq is `NULL`. That is a half-written row being papered over. Return
`StoreError::Inconsistent` when exactly one half of either lineage pair is present. Apply the
same rule to the new `last_step_*` pair.

#### Tests for 1a

1. `new_session_has_no_last_turn` — after `create_session`, `last_turn` and `last_step` are
   both `None`.
2. `append_advances_last_turn_and_step` — append a five-event `say`-shaped batch; the summary
   reports `last_turn: Some(0)`, `last_step: Some((0,0))`. Append a second batch → `Some(1)`,
   `Some((1,0))`.
3. `last_turn_survives_reload` — reopen the DB in a fresh `SessionStore`; `session/list`
   reports the same values **without loading the session** (this is the case in-memory
   derivation could not serve).
4. `load_detects_last_turn_drift` — corrupt `sessions.last_turn` with raw SQL; `load` returns
   `StoreError::Inconsistent`.
5. `turn_opened_without_a_surface_event_still_counts` — **the test that proves SQL derivation
   would have been wrong.** Append `TurnStarted { turn: 7 }` alone (no user message, so no
   surface row carries turn 7) and assert `last_turn == Some(7)`. A `MAX(turn)` implementation
   returns 6 here and hands out a colliding ordinal.
6. `half_written_lineage_is_rejected` — set `parent_session` with `parent_seq` NULL via raw
   SQL; `session_summary` returns `Inconsistent`, not a fabricated `Seq(0)`. Same for
   `last_step_turn` without `last_step_step`.
7. `summary_wire_pins` — extend the protocol-side response pinning test: `SessionSummary`
   serializes `last_turn`/`last_step` (null and populated), and `SessionCreated`/
   `SessionResumed` now carry `"summary"`.

### 1b. The `jsonrpc` classification hole — the ruling

Server spec §5.6 says a **bad envelope** is `-32600`. §6.3's structural table routes
`{"jsonrpc":"1.0","id":1,"method":"session/create","params":{…}}` to **`-32602`** instead: the
method is present and known, so classification falls through to the full decode, which fails on
`JsonRpcVersion`. The params were fine; the *envelope version* was wrong. The two sections
contradict each other and §6.3 wins on precision but loses on correctness.

> **Ruling: probe `jsonrpc` structurally, before the known-method check. A missing or non-`"2.0"`
> version is `-32600`.** The version field is the outermost contract — a line that fails it is
> not speaking this protocol at all, so classifying it by the quality of its `params` is
> incoherent.

Order in `parse_line`, after `serde_json::from_str` succeeds:

1. no `method` string (**including a JSON array** — a batch) → `-32600`, existing message.
2. **NEW:** `jsonrpc` absent or `!= "2.0"` → `-32600`,
   `"envelope is not JSON-RPC 2.0"`.
3. `!Request::is_known_method(m)` → `-32601`.
4. full decode fails → `-32602`.

Step 1 stays first so a batch keeps its better message (an array has no `jsonrpc` either, so
both orderings give `-32600` — this is purely about which text the user reads). Structural
throughout: no matching on serde `Display`.

#### Tests for 1b

In `transport.rs`:
1. `bad_jsonrpc_version_is_invalid_request` — `{"jsonrpc":"1.0","id":1,"method":"session/list",
   "params":{"limit":10,"cwd":null}}` → `-32600`, **not** `-32602`. Assert both.
2. `missing_jsonrpc_is_invalid_request` — same line with the `jsonrpc` key removed → `-32600`.
3. `version_probe_precedes_method_lookup` — `{"jsonrpc":"1.0","method":"nope"}` → `-32600`,
   not `-32601`: a line that is not JSON-RPC is rejected before we ask what it wanted.
4. Extend the existing `classification_is_structural` table with the two new rows so all five
   outcomes are covered in one place.

In `dispatch.rs`:
5. `poisoned_error_carries_the_cause_on_the_wire` — the queued gap. Poison a session, then
   assert the resulting `RpcError.message` contains the underlying cause text (e.g. the
   rusqlite message), and `data` is `Session { state: Poisoned }`. Without this the
   cause-folding ruling has no test.

In `store.rs`:
6. `temp_db_path` helper — replace ad-hoc temp paths with one helper returning a **unique**
   directory per call (process id + an atomic counter), so parallel `cargo test` runs cannot
   collide. Convert existing call sites.

### Acceptance criteria

- `SessionSummary` carries `last_turn`/`last_step`; `SessionCreated`/`SessionResumed` carry the
  summary. Test 5 present — it is the one that proves the denormalisation was necessary.
- `row_to_summary` has no `unwrap_or` on a lineage or `last_step` pair; a half-written pair is
  `Inconsistent`.
- `DB_SCHEMA_VERSION` bumped (the schema changed).
- `-32602` remains reachable (the existing test must still pass) and `-32600` now covers bad
  versions.
- No new dependency; no matching on serde `Display` text anywhere in `parse_line`.
- `cargo test --workspace` green; `python3 scripts/check_boundaries.py` green.

---

## Task 2: `Connection` — NDJSON over a pipe pair, with correlation

**Files:** `crates/cli/src/connection.rs` (new), `crates/cli/src/main.rs` (edit: lints, `mod`s).

**Depends on:** Task 1.

### Goal

The client half of the wire: mint ids, write a request line, read until the matching response,
hand every notification seen along the way to a callback. This is where "the REPL goes through
the wire" becomes real.

### API

```rust
/// The client end of one NDJSON connection. Generic over the streams so the same code serves
/// real pipes (`main`) and scripted fixtures (tests) — Global Constraint 10.
pub struct Connection<R: BufRead, W: Write> { /* private: reader, writer, next_id, trace */ }

#[derive(Debug)]
pub enum ClientError {
    Io(std::io::Error),
    /// The server closed the connection before answering.
    Disconnected,
    /// A line that is not a decodable `ServerMessage`.
    BadMessage { line: String, source: serde_json::Error },
    /// A response arrived carrying an id we never sent.
    UnexpectedId { got: RequestId },
    /// A response arrived with NO id — the server could not attribute a line to a request.
    /// Three server paths emit these (a non-UTF-8 line, a `parse_error` whose id could not be
    /// recovered, and dispatch's refusal of a client notification), and `raw` makes provoking
    /// one a first-class user action.
    ///
    /// The carried `RpcError` rides along so the user sees the actual `-32700`/`-32600` text
    /// instead of a bare "something went wrong". An earlier draft of this plan called the
    /// branch unreachable and `continue`d on it — which, against an idle server, blocks in
    /// `read_line` forever. It was the one anomaly that HUNG rather than errored, which is the
    /// worst failure mode available.
    Undirected { error: RpcError },
    /// The connection's framing is no longer trustworthy; every later call refuses immediately
    /// rather than reading a stale frame. See `Connection::desynchronized`.
    Desynchronized,
}

impl std::fmt::Display for ClientError {}
impl std::error::Error for ClientError {}

impl<R: BufRead, W: Write> Connection<R, W> {
    pub fn new(reader: R, writer: W) -> Self;

    /// Echo every frame in both directions to the trace sink (`wire on`).
    pub fn set_trace(&mut self, on: bool);
    pub fn trace(&self) -> bool;

    /// Sends `request` under a fresh id, then reads until the `Response` with that id.
    /// EVERY `Notification` read along the way is passed to `on_notification` before the
    /// response is returned — a subscriber must never see a response citing a `Seq` it has
    /// not been shown (server spec §6.2).
    ///
    /// The outer `Result` is a transport failure; the inner one is the server's own answer.
    pub fn request(
        &mut self,
        request: Request,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<Result<Response, RpcError>, ClientError>;

    /// Writes a line exactly as given (the `raw` command).
    ///
    /// REVISED from an earlier draft of this plan, which specified a single read. That was a
    /// design error and it caused a real defect: `raw log/append` on a subscribed session is
    /// answered by N notifications and THEN the response, so a single read left frames
    /// buffered, and the next `request` picked up a stale one — `UnexpectedId`, then a
    /// permanent cascade.
    ///
    /// The fix is to correlate exactly as `request` does, using the id recovered from the
    /// line the user typed:
    ///   * an `id` is recoverable  → read until the `Response` bearing it, passing every
    ///     `Notification` to `on_notification` (so `raw` on a subscribed session now shows
    ///     the events, which is also just better);
    ///   * no `id` is recoverable → read EXACTLY ONE frame. The server emits exactly one
    ///     undirected error for a line it cannot attribute, so this is not a guess.
    /// The no-id branch is synchronized by construction. In EITHER branch (and in
    /// `request`), the desync flag keys on the CONDITION, not the caller: any time the
    /// loop consumes a frame that is not our answer and cannot be accounted for
    /// (`Undirected`, `UnexpectedId`, `BadMessage` mid-read), the connection's framing
    /// is unknowable and the flag is set — when state is unknowable, refuse loudly.
    pub fn send_raw(
        &mut self,
        line: &str,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<ServerMessage, ClientError>;

    /// `true` once any path has left the framing untrustworthy. Modelled on the server's own
    /// poisoning (server spec §2.3): when state is unknowable, refuse loudly and require a
    /// fresh connection rather than guessing.
    ///
    /// Set by the CONDITION, not the caller: any anomaly in `correlate` — `Undirected`,
    /// `UnexpectedId`, or `BadMessage` — sets the flag, whichever method was reading
    /// (`request`, `send_raw`'s id-present branch, or a `Response` encountered during
    /// `wait_notifications`). A consumed frame that is not our answer means the framing
    /// state is unknowable.
    ///
    /// NOT set by `send_raw`'s no-id branch — that path is synchronized by construction
    /// (one line in, one frame out) and never enters `correlate`.
    ///
    /// Draining "until quiescent" was considered and rejected: the protocol has no frame-count
    /// header and no end-of-answer marker, so quiescence is only detectable by a read timeout —
    /// a magic constant with no motivating incident (AGENTS.md), wrong under load, and slow by
    /// construction.
    pub fn desynchronized(&self) -> bool;

    /// Reads up to `n` notifications, blocking. Returns early on EOF. Backs the `wait`
    /// command (spec §2.1) — the only way to observe a subscription while idle, given that
    /// there is deliberately no reader thread.
    pub fn wait_notifications(
        &mut self,
        n: usize,
        trace_out: &mut dyn Write,
        on_notification: &mut dyn FnMut(&Notification, &mut dyn Write),
    ) -> Result<usize, ClientError>;
}
```

Ids start at 1 and increment. A `Response` whose id is not the outstanding one is
`UnexpectedId` — with one client and one outstanding request that is a server bug, and
swallowing it would hide it.

### Tests (inline; use `Cursor<Vec<u8>>` / `Vec<u8>`, no server)

1. `request_writes_one_ndjson_line` — the written bytes are exactly one `\n`-terminated line
   that parses back to a `ClientMessage` with `id: 1` and the right method.
2. `ids_increment` — three requests get ids 1, 2, 3.
3. `response_is_correlated` — a scripted reader yielding the matching response returns it.
4. `notifications_precede_the_response` — a script of `[notification, notification, response]`
   invokes `on_notification` **twice, before** `request` returns, in order.
5. `error_response_is_returned_not_raised` — a scripted `-32000` comes back as
   `Ok(Err(RpcError))`, not as a `ClientError`. Transport failures and server answers must not
   be conflated.
6. `eof_before_response_is_disconnected` — an empty reader → `ClientError::Disconnected`.
7. `undecodable_line_is_bad_message` — `{garbage}` → `BadMessage` carrying the offending line.
8. `mismatched_id_is_unexpected` — a response with id 7 when 1 was sent → `UnexpectedId`,
   AND `desynchronized()` is then true (condition-keyed per amendment 6ec4e46: the consumed
   frame was not our answer).
9. `trace_echoes_both_directions` — with tracing on, the trace sink contains a `>>` line
   matching what was written and a `<<` line matching what was read; with tracing off it is
   empty.
10. `wait_notifications_returns_on_eof` — asking for 5 from a script of 2 returns `Ok(2)`.
11. `send_raw_writes_verbatim` — a hand-written line with odd spacing is written byte-identical
    plus `\n`; this is what makes `raw` a conformance tool rather than a re-encoder.
12. `undirected_response_is_returned_not_skipped` — **drive a real id-less frame**: script
    `{"jsonrpc":"2.0","id":null,"error":{"code":-32700,…}}` as the answer to a `request`.
    Assert `Err(ClientError::Undirected { error })` carrying the `-32700`, that the call
    RETURNS (a test that hangs here is the bug reproducing), and that `desynchronized()` is
    then true.
13. `send_raw_correlates_a_multi_frame_answer` — **the desync regression test.** Script
    `[notification, notification, response(id=99)]` as the answer to a raw line carrying
    `"id":99`. Assert both notifications reached the callback, the response came back, and
    `desynchronized()` is **false**. Then issue a normal `request` on the same connection and
    assert it correlates correctly — proving nothing was left buffered.
14. `send_raw_without_an_id_reads_one_frame` — a malformed raw line answered by one undirected
    error returns it as `Ok(ServerMessage)`, and `desynchronized()` stays false.
15. `desynchronized_connection_refuses` — after test 12, `request`, `send_raw`, AND
    `wait_notifications` all return `Err(ClientError::Desynchronized)` immediately, without
    writing anything to the sink (byte-count assertion).
16. `bad_message_desynchronizes` — an undecodable line mid-request yields `BadMessage` and
    sets the flag.
17. `send_raw_id_present_anomaly_desynchronizes` — `resp(id:null)` answering a raw line
    carrying `"id":99` → `Err(Undirected)` and the flag set (condition-keyed: the id-present
    branch enters `correlate`).
18. `wait_refuses_when_desynchronized` — entry guard on `wait_notifications`.
19. `response_during_wait_desynchronizes` — a stray `Response` during a wait sets the flag
    and returns the typed error (`UnexpectedId` id-bearing / `Undirected` id-less).

### Acceptance criteria

- No `stdin`/`stdout` reference in `connection.rs`.
- `request` never returns `Ok(Ok(_))` without having drained every notification that preceded
  the response — test 4 is the guard.
- **No `continue` on an id-less response anywhere.** Every branch of the read loop either
  returns or consumes a frame it can account for; none may loop on a frame it cannot place.
- `from_utf8_lossy` appears nowhere. A non-UTF-8 line is an error, matching the transport's own
  documented rule — lossy decoding would silently mangle a frame and then fail to explain why.
- `cargo test -p hephaestus-cli` green; `python3 scripts/check_boundaries.py` green.

---

## Task 3: Command grammar

**Files:** `crates/cli/src/command.rs` (new).

**Depends on:** Task 2 (for `mod` wiring only; no code dependency).

### Goal

Turn a line into a typed command. Positional, shell-like, no flags — the parser is a `match`
and that is the entire justification for not taking `clap`.

### API

```rust
#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    New { cwd: String, model: String },
    Sessions,
    Resume { session: String },
    Close,
    Say { text: String },
    Context,
    Log { from: u64, limit: u32, kinds: Vec<String> },
    Seq { seqs: Vec<u64> },
    Watch,
    Unwatch,
    Wait { count: usize },
    Export { path: String },
    Raw { line: String },
    Wire { on: bool },
    Help,
    Quit,
    /// Blank line or a `#` comment — scripts and transcripts stay pasteable.
    Nothing,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ParseError {
    Unknown { verb: String },
    MissingArgument { verb: &'static str, expected: &'static str },
    BadNumber { verb: &'static str, got: String },
}

impl std::fmt::Display for ParseError {}

/// Splits on whitespace; the first token is the verb. `say` and `raw` take the REST OF THE
/// LINE verbatim (no quote processing) — a message containing quotes must survive intact, and
/// `raw` must be able to carry arbitrary JSON.
pub fn parse(line: &str) -> Result<Command, ParseError>;

/// The `help` text, including the `rlwrap hephaestus repl` note for line editing (spec §5.4).
pub const HELP: &str;
```

Defaults: `new` → cwd `"."`, model `"none"`; `log` → from `0`, limit `50`, no kind filter;
`wait` → count `1`.

### Tests (inline)

1. `every_verb_parses` — one line per command, asserting the exact `Command` value, including
   both aliases (`ls` → `Sessions`, `ctx` → `Context`).
2. `say_takes_the_rest_of_the_line_verbatim` — `say  hello,  "world"  ` yields text
   `hello,  "world"` (interior spacing and quotes preserved, outer trimmed). No quote
   processing: a shell-style tokenizer here would corrupt the one thing `say` carries.
3. `raw_takes_the_rest_verbatim` — a full JSON object with spaces survives byte-identical.
4. `log_defaults_and_overrides` — `log` → `{from:0, limit:50, kinds:[]}`; `log 10 5 metric
   stream_delta` → `{from:10, limit:5, kinds:["metric","stream_delta"]}`.
5. `seq_parses_a_list` — `seq 4 9 12` → `[4,9,12]`; `seq` alone → `MissingArgument`.
6. `bad_numbers_are_reported` — `log x` → `BadNumber { verb: "log", got: "x" }`.
7. `unknown_verb_is_reported` — `frobnicate` → `Unknown`.
8. `blank_and_comment_lines_are_nothing` — `""`, `"   "`, `"# a comment"` → `Nothing`, so a
   worked transcript from the spec can be pasted in wholesale.
9. `wire_requires_on_or_off` — `wire` → `MissingArgument`; `wire maybe` → `MissingArgument`.

### Acceptance criteria

- `parse` is total and never panics on any input, including empty and non-UTF-8-adjacent junk.
- No dependency added.
- `cargo test -p hephaestus-cli` green; `python3 scripts/check_boundaries.py` green.

---

## Task 4: Rendering

**Files:** `crates/cli/src/render.rs` (new), `crates/cli/Cargo.toml`,
`scripts/check_boundaries.py`.

**Depends on:** Task 2.

### Step 0: `cli` gains a direct dependency on `events`

Add `hephaestus-events.workspace = true` to `crates/cli/Cargo.toml` **and** `"events"` to
`ALLOWED["cli"]` in `scripts/check_boundaries.py`, in this same change (AGENTS.md: internal
dependencies are added deliberately, never discovered).

**This moved here from Task 5, because Task 4 is where the first consumer actually is** — an
earlier draft of this plan deferred it and then specified signatures Task 4 could not compile.
Rendering a `ContextView` means matching on `NodeBody`'s variants and printing a `SurfaceKey`,
both `events` types; `render_event` takes an `Event` outright.

Why this rather than rendering structurally from `serde_json::Value` (which is what a
contradictory brief forced on the first attempt): a structural renderer hard-codes wire field
names as strings, so it silently depends on `NodeBody`'s `"role"` tag and breaks quietly if that
tag ever changes. This project has already refused that exact hazard once, in so many words —
`json_extract(body, '$.journal.turn')` was rejected for the server's `last_turn` because it
"would put event-vocabulary knowledge into SQL — the second-definition hazard". A renderer
inspecting `"role"` and `"content"` by string is the same hazard in a different language, and
typed matching gets a compile error instead of a silent blank.

Reasoning for the dependency itself (`protocol`'s API names 22 `events` types; a "curated"
re-export is a glob in disguise; the edge is downward, acyclic, and already exists transitively
through `server`) is unchanged — it simply lands one task earlier.

**Discipline rule, since the map cannot express it:** `cli` uses `events` for the *vocabulary*.
It must **not** use `EventLog`, `project`, or `validate` in non-test code; the server owns the
log and the projection.

### Goal

Everything the REPL prints, as pure `String`-returning functions. Plain text, prefixes instead
of colour, and errors that suggest the next command.

### API

```rust
/// Line prefixes carry structure so that colour need not (spec §5.1). Greppable, pipe-safe.
pub const SENT: &str = ">> ";
pub const RECV: &str = "<< ";
pub const NOTE: &str = "·· ";
pub const ERR:  &str = "!! ";

pub fn render_context(view: &ContextView) -> String;
/// One header line, plus — for a SURFACE event — an indented body line. Spec §8 shows the
/// exact shape and is normative:
///
///     seq 4  surface/user_message  step (0,0) slot 0  origin human
///       content: [text "fix the failing test"]
///
/// The body line is not decoration. `context` prints each node's `source` seq specifically so
/// the user can resolve it with `seq <n>` (spec §5.2); if `seq` returned only the seq and the
/// kind, it would show strictly LESS than the context output that sent the user there, the
/// provenance walk would resolve nothing, and `log/eventsBySeq` would be a protocol method no
/// client meaningfully exercises.
///
/// Journal events keep the one-line form for now — `ContextNode::source` always points at a
/// surface event, so surface bodies are what the walk actually needs.
pub fn render_event(event: &Event) -> String;
pub fn render_events(events: &[Event]) -> String;
pub fn render_sessions(sessions: &[SessionSummary]) -> String;
pub fn render_repairs(repairs: &[RepairAction]) -> String;
pub fn render_notification(n: &Notification) -> String;
pub fn render_capabilities(caps: &Capabilities) -> String;

/// Renders code, kind, detail — and, where the category implies a recovery, a `→ <command>`
/// line. This is where the typed taxonomy earns its keep: a client that only had
/// `code` + `message` could not tell the user what to do next.
///
/// `session` is the current session id, used to complete the suggestion.
pub fn render_error(err: &RpcError, session: Option<&str>) -> String;
```

`render_error` mapping (exhaustive over `ErrorData`, no `_` arm):

| `ErrorData` | Suggestion |
|---|---|
| `Session { state: NotLoaded }` | `→ resume <id>` |
| `Session { state: Unknown }` | **none** — never suggest `resume`; it runs crash recovery, and offering it for a session that does not exist invites a client to mutate a log it only meant to read (server spec §5.3) |
| `Session { state: Poisoned }` | `→ resume <id>` (reload converges), plus the folded cause |
| `NotYetServed { capability }` | none; state that this build has no agent loop |
| `UnknownSeq { seqs }` | list the missing seqs |
| `AppendRejected { error }` | the `AppendError` variant tag plus its `Display` |
| `RecoveryFailed { violations }` | one line per violation |
| others | code + kind + message |

### Tests (inline)

1. `context_renders_key_role_and_source` — a two-node `ContextView` renders both keys, both
   roles, and both `source` seqs; assert the seq is present because `seq <n>` composes with it.
2. `empty_context_is_legible` — no nodes → a "system"/"tools"/"nodes 0" block, not an empty
   string.
3. `not_loaded_suggests_resume` — `render_error` for `Session { state: NotLoaded }` contains
   `→ resume` and the session id.
4. `unknown_session_does_not_suggest_resume` — for `Session { state: Unknown }` the output
   contains **no** `→ resume`. The negative assertion is the point: suggesting it would push a
   user into running crash recovery on a session that does not exist.
5. `append_rejection_names_the_variant` — `AppendRejected { error: PreambleAlreadyPresent }`
   renders the tag `preamble_already_present`, matched structurally from `ErrorData`, not by
   string-searching a message.
6. `every_error_data_variant_renders` — table-driven over one value of each `ErrorData`
   variant; assert each produces a non-empty string containing its code. A new variant that
   nobody taught the renderer about fails here.
7. `poisoned_shows_the_cause` — the folded cause text from Task 1 reaches the output.
8. `notifications_use_the_note_prefix` — `render_notification` output starts with `·· `.
9. `no_ansi_escapes_anywhere` — every render function's output over a representative fixture
   contains no `\x1b`. Cheap standing guard against someone adding colour later.
10. `repairs_render_both_variants` — `SyntheticResult` and `UndispatchedCall` both render,
    with `UndispatchedCall` showing both seqs (it is two appends, spec §4.1).
11. `events_render_typed` — the two functions the first attempt could not compile. Render one
    surface `Event` (a `UserMessage`) and one journal `Event` (a `TurnStarted`); assert each
    carries the seq and the event kind, and that `render_events` over a slice emits entries in
    seq order. Match on the typed body — a test that inspects rendered JSON would pass against
    the structural implementation this task exists to replace.
11b. `surface_events_render_their_body` — **the provenance-walk test.** For a `UserMessage`
    surface event, assert the output carries `step`, `slot`, `origin`, **and the message text**,
    matching spec §8's shape. Then the assertion that gives it teeth: render the same event's
    `ContextView` node via `render_context` and assert `render_event`'s output is a strict
    superset of what the context line showed. An earlier draft of this test asked only for
    "the seq and the event kind", which is satisfied by output showing *less* than the context
    the user came from — the walk resolves nothing and six gates miss it, because the
    end-to-end `contains()` assertion is already satisfied by the context output.
12. `empty_event_slice_renders_nothing_alarming` — `render_events(&[])` is empty or a single
    "no events" line, never a panic or a stray header.

### Acceptance criteria

- Every function is pure: takes references, returns `String`, does no IO.
- `render_error`'s `ErrorData` match is exhaustive with no `_` arm.
- **Rendering is typed throughout: no `serde_json::Value` inspection and no wire field name
  appears as a string literal in `render.rs`.** Grep for `"role"`, `"content"`, `"key"` and
  find nothing — a rename in `events` must be a compile error here, not a blank line at
  runtime.
- `ALLOWED["cli"]` and `crates/cli/Cargo.toml` are edited in this same change, and
  `check_boundaries.py` passes.
- `EventLog`, `project`, and `validate` appear only inside `#[cfg(test)]`, if at all.
- Tests 4 and 9 present — both are negative assertions guarding decisions that would otherwise
  erode silently.
- `cargo test -p hephaestus-cli` green; `python3 scripts/check_boundaries.py` green.

---

## Task 5: Session state and the minimal legal append

**Files:** `crates/cli/src/session.rs` (new).

**Depends on:** Tasks 2–4.

### The `events` dependency

Already present: it landed in **Task 4 Step 0**, where the first consumer turned out to be.
Nothing to add here. The reasoning is recorded there and summarised below because it is worth
knowing while writing this task's drafts.

The framing that "the REPL needs five id types" does not survive contact with the code. `protocol`'s public signatures name **22** distinct
`events` types — `EventBody`, `JournalEvent`, `SurfaceEvent`, `Preamble`, `NodeBody`,
`AppendError`, `LogViolation`, `SurfaceKey`, and the rest — because `EventDraft` embeds an
`EventBody`, `Response::Events` embeds an `Event`, and `ErrorData` embeds the whole error
taxonomy. A "curated" re-export of that is a glob wearing a disguise.

And it would still not be enough: this task's load-bearing test builds an `EventLog`, appends
the drafts, and runs `validate` — and **neither `EventLog` nor `validate` appears in
`protocol`'s public API**, so no principled re-export can reach them. The test is not
incidental; proving the five-event batch is legal *and* minimal is the reason this task exists.

The edge is also not new coupling: `cli → server → events` already exists transitively, the
edge is downward and acyclic to the zero-dependency foundation crate, and `cli` is the only
crate in the workspace that lacked it — an oversight in the original skeleton rather than a
designed constraint, since the REPL's whole job is constructing and rendering events.

**Discipline rule, since the map cannot express it:** `cli` uses `events` for the *vocabulary*
— constructing drafts, rendering, and test fixtures. It must **not** use `EventLog`, `project`,
or `validate` in non-test code; the server owns the log and the projection. Enforced by the
acceptance criteria below rather than by the script, and labelled a convention rather than
pretending it is a mechanism.

*(If a consumer ever appears that cannot depend on `events`, `protocol` should re-export what
its signatures name. No such consumer exists, so that is not built today.)*

### Goal

The REPL's memory — which session, what it can do, which turn is next — and the draft builders
that satisfy all sixteen append checks without a loop. **This is the task the whole crate is
really about** (spec §3).

### API

```rust
/// What the REPL knows between commands.
pub struct ReplState { /* private */ }

impl ReplState {
    pub fn new(capabilities: Capabilities) -> Self;
    pub fn session(&self) -> Option<&SessionId>;
    pub fn set_session(&mut self, session: SessionId, next_turn: u32);
    pub fn clear_session(&mut self);
    pub fn capabilities(&self) -> &Capabilities;
    pub fn watching(&self) -> bool;
    pub fn set_watching(&mut self, on: bool);
    /// The turn ordinal the next `say` will open, then increments.
    pub fn take_next_turn(&mut self) -> u32;
}

/// The placeholder preamble a pre-core session needs before any other surface event
/// (spec §3.1). `tools` is empty because there genuinely is no tool catalog — not a stub.
pub fn preamble_draft(at: Timestamp) -> EventDraft;

pub const PLACEHOLDER_SYSTEM_PROMPT: &str =
    "(placeholder: no system prompt before `core` — cli-crate.md §3)";

/// THE MINIMAL LEGAL APPEND (spec §3.2). Exactly five events, in this order:
///   TurnStarted { turn, UserInput }
///   StepStarted { step: (turn, 0) }
///   UserMessage { step, slot: 0, Human, [Text(text)] }
///   StepEnded   { step }
///   TurnEnded   { turn, Completed }
///
/// Do not trim it. Without Turn/StepStarted `validate()` reports `UnopenedStep`; without
/// `TurnEnded` the FIRST say still passes (an in-flight turn is legal) and the SECOND one
/// leaves turn N unclosed — a failure that surfaces one command after the mistake.
pub fn say_drafts(turn: u32, at: Timestamp, text: &str) -> Vec<EventDraft>;

/// The turn ordinal a `say` should open next, read straight off the summary that
/// `session/create` and `session/resume` both return (Task 1a). No scan, no local bookkeeping
/// across restarts: `None` means the session has no turns yet, so the next one is 0.
pub fn next_turn_from(summary: &SessionSummary) -> u32;

/// Timestamps come from here so tests are deterministic — `events` never reads a clock and
/// neither does anything pure in this crate.
pub trait Clock { fn now_ms(&self) -> u64; }
pub struct SystemClock;
pub struct FixedClock { /* private */ }
```

### Tests (inline)

1. `say_drafts_are_the_five_events_in_order` — assert the exact sequence of `EventBody`
   discriminants and that the `UserMessage` carries `step: (turn,0)`, `slot: 0`,
   `origin: Human`, and the text.
2. `say_drafts_append_and_validate_clean` — **the load-bearing test.** Build an `EventLog`
   directly (via the Task 4 Step 0 dependency), append
   `SessionStarted`, the preamble draft, then two consecutive `say_drafts` batches, and assert
   every append succeeds **and `validate(&log)` returns `Ok(())`**. Two batches, not one:
   a single `say` passes even without `TurnEnded`, so only the second turn proves the closing
   event is required.
3. `dropping_turn_end_breaks_the_second_say` — same fixture with `TurnEnded` removed; assert
   `validate` reports `UnclosedTurn` for turn 0. This pins *why* the fifth event exists, so a
   future simplifier sees the consequence.
4. `dropping_step_started_trips_unopened_step` — same idea for the second event.
5. `preamble_draft_is_a_surface_preamble_with_no_tools` — asserts the body discriminant and
   `tools.is_empty()`.
6. `preamble_must_precede_other_surface_events` — appending `say_drafts` before the preamble
   fails with `AppendError::PreambleMissing`, proving `new`'s two-call sequence is required.
7. `take_next_turn_increments` — 0, 1, 2.
8. `next_turn_from_summary` — `last_turn: None` → 0; `Some(TurnId(3))` → 4.
10. `fixed_clock_makes_drafts_deterministic` — two `say_drafts` calls with the same
    `FixedClock` produce byte-identical JSON.

### Acceptance criteria

- `say_drafts` returns exactly five drafts; test 2 proves the batch is legal and test 3 proves
  it is minimal.
- No `Seq` anywhere in this file.
- **`EventLog`, `project`, and `validate` appear only inside `#[cfg(test)]`** — grep
  `crates/cli/src` for each outside a test module and find nothing.
- `cargo test -p hephaestus-cli` green; `python3 scripts/check_boundaries.py` green.

---

## Task 6: The REPL loop and the binary

**Files:** `crates/cli/src/repl.rs` (new), `crates/cli/src/main.rs` (replace the stub),
`crates/cli/tests/end_to_end.rs` (new).

**Depends on:** Tasks 1–5.

### Goal

Wire it together, and prove the topology with a real server on a real pipe.

### API

```rust
/// The loop: read a line, parse, act, render. Generic over the streams, so the whole REPL is
/// driven from a scripted string in tests (Global Constraint 10).
pub fn run<R: BufRead, W: Write, CR: BufRead, CW: Write>(
    conn: &mut Connection<CR, CW>,
    state: &mut ReplState,
    clock: &dyn Clock,
    input: R,
    output: &mut W,
) -> Result<(), ClientError>;

/// Performs the `initialize` handshake, returning what the server advertised.
pub fn handshake<R: BufRead, W: Write>(
    conn: &mut Connection<R, W>,
    output: &mut dyn Write,
) -> Result<Capabilities, ClientError>;
```

`main.rs`:

```rust
/// `hephaestus repl [--db PATH]`   spawn the server thread over `std::io::pipe()`, run the REPL
/// `hephaestus serve [--db PATH]`  run `serve_stdio` and nothing else
/// `hephaestus --help`
fn main() -> std::process::ExitCode;
```

`repl` wiring, the whole topology in one place:

1. Open a `SessionStore` at `--db` (default `./hephaestus.db`).
2. Two `std::io::pipe()` pairs: A client→server, B server→client.
3. `std::thread::spawn` running `hephaestus_server::serve(&mut Server::new(store),
   BufReader::new(a_read), b_write)`.
4. `Connection::new(BufReader::new(b_read), a_write)`, `handshake`, then `run` over
   `stdin().lock()` / `stdout().lock()`.
5. On `quit` or stdin EOF: drop the client's writer, which EOFs the server's reader and lets
   `serve` return; join the thread.

Command dispatch rules:

- `say` branches on `state.capabilities().serves(Capability::TurnExecution)` — `turn/submit`
  when served, otherwise `say_drafts` plus the printed pre-core notice (spec §3.3). **Write
  both arms now.** The unserved arm is dead the day `core` lands, and that is the point: no new
  code path to add later.
- `new` issues **two** printed calls: `session/create`, then `log/append [preamble_draft]`.
- `resume` prints repairs via `render_repairs`, then seeds the turn counter from
  `next_turn_from(&summary)` — the response already carries it, so there is no second call.
- Commands needing a session with none set print a local error and send nothing.
- A `ClientError` ends the loop; an `RpcError` renders and continues. Losing the pipe is fatal;
  being told "no" is not.
- **One refinement:** after ANY `ClientError`, continue-vs-fatal keys on
  `conn.desynchronized()`, not on the variant. An id-less error frame returned by `send_raw`'s
  no-id branch arrives as `Ok(ServerMessage)` with the flag clear — render and continue (a
  user who typed a malformed `raw` line is not punished). Any error that left the flag set is
  fatal: once framing is untrustworthy the only honest move is a fresh connection, and v1 has
  one connection per process. (Review finding: keying on the `Undirected` variant described a
  producer that does not exist — the no-id branch never mints it.)

### Tests

Inline in `repl.rs` (scripted `Connection`, no server):
1. `unknown_command_does_not_send` — the request sink stays empty and the output names the verb.
2. `command_without_a_session_is_refused_locally` — `say hi` with no session sends nothing.
3. `quit_ends_the_loop` — `run` returns `Ok(())` and stops consuming input after `quit`.
4. `eof_ends_the_loop` — input exhaustion returns `Ok(())`.
5. `rpc_error_continues_the_loop` — a scripted `-32000` renders and the next command still runs.
6. `client_error_ends_the_loop` — a scripted EOF mid-request returns `Err`.
7. `say_uses_turn_submit_when_served` — with a `Capabilities` advertising `TurnExecution`,
   `say hi` sends `turn/submit` and **no** `log/append`. This is the capability branch under
   test before `core` exists — the only time it can be tested in isolation.
8. `say_fabricates_when_not_served` — with v1 capabilities, `say hi` sends one `log/append`
   carrying **five** drafts, and the output contains the pre-core notice.
9. `blank_and_comment_lines_are_ignored` — a pasted transcript runs without spurious errors.

In `crates/cli/tests/end_to_end.rs` — **real `Server`, real `std::io::pipe()`, temp database**:
10. `full_session_over_real_pipes` — script the spec §8 transcript: `new`, `say`, `context`,
    `seq`, `export`, `quit`. Assert the context output contains the said text and the export
    file exists with the expected line count. **This is the test that proves the topology**: it
    exercises `serve`, `read_message`, `write_message`, and the dispatch loop exactly as
    production does.
11. `subscription_notifications_arrive_before_the_response` — `watch` then `say`; assert the
    `·· ` notification lines for the five appended events appear in the output **before** the
    `appended` line. Pins the server's streaming contract from the client side.
12. `resume_reports_repairs_end_to_end` — build a session whose log has an unanswered call
    (append the events directly through a second `SessionStore` on the same file), then
    `resume` through the REPL and assert the repair lines render.
13. `raw_reaches_a_not_yet_served_seam` — `raw` with a `turn/submit` line prints
    `-32000 not_yet_served` and the loop continues. The REPL as conformance tool (spec §4.1).
14. `raw_reaches_the_envelope_rejection` — `raw` with `"jsonrpc":"1.0"` prints `-32600`,
    exercising Task 1's ruling through the full stack.
15. `server_thread_exits_on_eof` — after the REPL finishes, the joined thread returns `Ok(())`;
    no leaked thread, no deadlock on shutdown.

### Acceptance criteria

- **`scripts/check_boundaries.py` gains a per-crate external-dependency allowlist.** The script
  filters on the `hephaestus-` prefix, so today it cannot see `rustyline`, `clap`, or a colour
  crate appearing in a manifest — Constraint 6's design decisions are pure convention, and the
  Task 2 review showed conventions get reinterpreted under pressure. Add an `EXTERNAL` map
  beside `ALLOWED` (`cli` → `{serde_json}`, `events` → `{serde, serde_json}`,
  `server` → `{serde, serde_json, rusqlite}`, …) and fail on anything unlisted. Task 6 is the
  right moment because `cli`'s dependency set is final here. This mechanizes what is currently
  a promise.
- **The crate-level `#![allow(dead_code)]` is removed.** It was scaffolding for Tasks 2–5,
  when nothing had wired `main` yet; leaving it would silently hide real dead code from here
  on. Anything still unused at this point gets one of three treatments, deliberately: wired up,
  deleted, or given a per-item `#[allow(dead_code)]` whose comment says why it exists. Note
  that `say`'s `turn/submit` arm is **not** dead — it is called behind a capability check that
  is false today (spec §3.3) — so it needs no allow.
- `main.rs` is the only file naming `stdin`/`stdout`, and the only one calling
  `std::thread::spawn`.
- `Server::handle` is never called from `cli` — grep returns nothing (Global Constraint 1).
- Tests 10 and 15 present: the topology works and shuts down cleanly.
- `cargo test -p hephaestus-cli` green; `cargo test --workspace` green;
  `python3 scripts/check_boundaries.py` green.

---

## After Task 6

Not part of this plan:

- `core`: the agent loop. Flips `TurnExecution` to served, at which point `say`'s existing
  branch switches to `turn/submit` and the fabrication arm becomes dead code to delete.
- Approvals: an `approve`/`deny` command answering `approval/respond`. The
  `approval/request` notification already renders through the shared notification path.
(The spec §10 Q1 protocol gap is closed in Task 1a rather than deferred.)
- ratatui TUI (design.md 3.7), replacing this crate's rendering and input layers wholesale.
