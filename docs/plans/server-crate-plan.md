# Implementation Plan — `hephaestus-protocol` + `hephaestus-server`

Executable by implementer subagents working test-first. Seven tasks in dependency order; each
is self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/server-crate.md](../design/server-crate.md). Foundation:
[docs/design/events-crate.md](../design/events-crate.md) (merged). Parent decisions:
[docs/design.md](../design.md). Hard rules: [AGENTS.md](../../AGENTS.md).

**Prerequisites**, both in [events-crate-plan.md](events-crate-plan.md):
**Task 8** (`Serialize + Deserialize` on `AppendError` / `LogViolation`) before Task 1 here, and
**Task 7** (`EventLog::get`) before Task 5 here.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited from `events` — these are preconditions, not suggestions

1. **The single writer is the type, not a convention.** `SessionStore` owns
   `rusqlite::Connection` by value, is never `Clone` or `Sync`, and every mutation takes
   `&mut self`. Do not add an `Arc<Mutex<Connection>>`, a connection pool, or a second writer.
2. **Never bypass `EventLog::append` / `append_event`.** Every event that enters an `EventLog`
   — live, loaded, or repaired — goes through them and their sixteen checks. There is no fast
   path (spec §2.4, the Q10 ruling). Do not construct an `EventLog` any other way.
3. **`Seq` is minted by the writer.** Clients send `EventDraft { at, body }`; they never choose
   a `Seq` or a `SessionId` for an append.
4. **Model-visible ⟺ logged.** Do not add a way to produce a `ModelContext` other than
   `events::project`, and do not add `ContextView → ModelContext`. The conversion is one-way.
5. **Cache-prefix stability.** Nothing may rewrite history. Repairs and compaction are
   *appends*; crash recovery never truncates.
6. **Do not reimplement the projection in SQL.** `events::project` is the single definition.
   SQL reconstitutes the log and answers filtered queries; it does not decide what the model
   sees.
7. **Retry constants cite incidents** (AGENTS.md). Any timeout or budget added here carries a
   comment naming the concrete failure that motivated it.

### Crate boundaries

8. `protocol` depends on `events`, `serde`, `serde_json` — **nothing else, ever.** No
   transport, no IO, no `rusqlite`, no threads.
9. `server` depends on `protocol`, `events`, `serde`, `serde_json`, `rusqlite`.
   **Remove `hephaestus-core` from `crates/server/Cargo.toml`** in Task 3: the loop does not
   exist and an unused dependency is decoration. `check_boundaries.py` treats ALLOWED as a
   ceiling, so removing is legal and needs no map edit. It returns when turn execution lands.
10. **`rusqlite` appears in exactly one `Cargo.toml`** (`crates/server`), with
    `features = ["bundled"]`. `bundled` is load-bearing: it vendors SQLite so the build is
    identical on macOS and Linux CI and new enough for `STRICT` tables. Pin the current
    release (`0.37` at time of writing). Add **no** async runtime — no `tokio`, no
    `async-std`.
11. `events` gains no new dependency and no new external crate, in any task.

### Engineering conventions

12. **Test-first.** Write the failing test, watch it fail, then implement. Tests live inline as
    `#[cfg(test)] mod tests` except where a task says otherwise.
13. **Crate-level lints.** Both crates' `lib.rs` start with `#![forbid(unsafe_code)]` and
    `#![deny(missing_docs)]`.
14. **Serde conventions identical to `events`**: newtypes `#[serde(transparent)]`; fieldless
    and struct enums `#[serde(rename_all = "snake_case")]`; alternative-of-one-concept enums
    internally tagged with an explicit tag (`"type"`, `"repair"`, `"kind"`) — except
    `Request` and `Notification`, which are **adjacently** tagged
    (`#[serde(tag = "method", content = "params")]`) because that is literally JSON-RPC's
    shape;
    **no `HashMap`/`HashSet` in any serialized type** — `Vec` or `BTreeMap`, so output is
    byte-deterministic.
15. **No clock in `protocol`.** Timestamps arrive from callers, as in `events`. `server` may
    read the clock (it is the process that knows what time it is) but must funnel it through
    one injectable point so tests are deterministic — see Task 3's `Clock`.
16. **Rust edition 2024**, `cargo fmt` default style.
17. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-protocol   # tasks that touch protocol
    cargo test -p hephaestus-server     # tasks that touch server
    python3 scripts/check_boundaries.py
    ```
18. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan bug — report it rather than inventing the type.

---

## Task 1: JSON-RPC envelope, handshake, and error vocabulary

**Files:** `crates/protocol/src/rpc.rs` (new), `crates/protocol/src/error.rs` (new),
`crates/protocol/src/lib.rs` (edit: lints, `mod`s, re-exports, `PROTOCOL_VERSION`).

**Prerequisite:** events plan **Task 8** (`Serialize + Deserialize` on `AppendError` and
`LogViolation`) must land first — `ErrorData` embeds both.

### Goal

The JSON-RPC 2.0 envelope, and the error vocabulary that keeps the typed taxonomy intact
inside `error.data`. Get the code mapping right here and every later task inherits it.

### `crates/protocol/src/lib.rs`

```rust
/// Bumped on ANY change to the protocol vocabulary. Pre-1.0 there are no migrations and no
/// N-1 window: a client at a different version is refused (docs/design.md 4.5).
pub const PROTOCOL_VERSION: u32 = 0;
```

### `crates/protocol/src/rpc.rs`

```rust
/// Validating newtype: deserialization accepts ONLY the literal "2.0", so a non-JSON-RPC line
/// fails at the envelope instead of somewhere confusing downstream. Hand-written `Deserialize`,
/// same technique as `SurfaceRange` in `events` (Global Constraint 14 note).
#[derive(Clone, Copy, PartialEq, Eq, Debug)] // Serialize is hand-written: derived unit-struct Serialize emits null, not "2.0"
pub struct JsonRpcVersion;

impl JsonRpcVersion { pub const AS_STR: &'static str = "2.0"; }
impl Serialize for JsonRpcVersion { /* emits the literal "2.0" */ }
impl<'de> Deserialize<'de> for JsonRpcVersion { /* rejects anything but "2.0" */ }

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId { Number(u64), Text(String) }

/// Client → server.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ClientMessage {
    pub jsonrpc: JsonRpcVersion,
    /// `None` is a client notification; v1 defines none, so dispatch answers `-32600`.
    pub id: Option<RequestId>,
    #[serde(flatten)]
    pub request: Request,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerMessage {
    Response(JsonRpcResponse),
    Notification(JsonRpcNotification),
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: JsonRpcVersion,
    /// `None` only when the request was too malformed to recover an id.
    pub id: Option<RequestId>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome { Result(Response), Error(RpcError) }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct JsonRpcNotification {
    pub jsonrpc: JsonRpcVersion,
    #[serde(flatten)]
    pub notification: Notification,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Notification {
    #[serde(rename = "stream/event")]
    Event { session: SessionId, event: Event },
    /// Nothing generates these until `core` lands (spec §7).
    #[serde(rename = "approval/request")]
    ApprovalRequest { approval: ApprovalId, session: SessionId, request: ApprovalPrompt },
}

/// Opaque strings: `protocol` must not know about tools, sandboxes, or policies.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ApprovalPrompt { pub call: ToolCallId, pub summary: String, pub policy: String }

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ApprovalId(pub u64);

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Capabilities {
    pub served: Vec<Capability>,
    /// Methods this protocol version defines that this build does NOT serve. Advertised at
    /// `initialize` so a client greys out its UI instead of learning by error.
    pub not_yet_served: Vec<Capability>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Sessions, Append, EventStream, Projection, Export,
    TurnExecution, Steering, Approvals, Compaction,
}

impl Capabilities {
    /// Exactly the split in spec §7.
    pub fn v1_without_loop() -> Self;
    pub fn serves(&self, cap: Capability) -> bool;
}
```

**`#[serde(flatten)]` and `deny_unknown_fields` are incompatible** — do not add the latter to
the envelope structs; serde will silently stop rejecting unknown members. Note it in a comment
so nobody "hardens" it later and breaks decoding.

### `crates/protocol/src/error.rs`

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    /// The typed value. This is where the taxonomy survives the numeric code.
    pub data: Option<ErrorData>,
}

/// Standard JSON-RPC codes.
pub mod codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;
    // Application categories, in JSON-RPC's implementation-defined server-error range.
    pub const NOT_YET_SERVED: i32 = -32000;
    pub const SESSION: i32 = -32001;
    pub const VERSION_MISMATCH: i32 = -32002;
    pub const APPEND_REJECTED: i32 = -32003;
    pub const RECOVERY_FAILED: i32 = -32004;
    pub const STORAGE: i32 = -32005;
    pub const SUBSCRIPTION: i32 = -32006;
    pub const APPROVAL: i32 = -32007;
    /// The session exists; the thing asked for inside it does not.
    pub const NOT_FOUND: i32 = -32008;
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ErrorData {
    NotInitialized,
    BadFrame { detail: String },
    NotYetServed { capability: Capability },
    Session { session: SessionId, state: SessionErrorKind },
    VersionMismatch { which: VersionKind, found: u32, expected: u32 },
    /// The FULL typed rejection — all sixteen `AppendError` variants, structured.
    AppendRejected { session: SessionId, error: AppendError },
    /// The FULL residual violation list.
    RecoveryFailed { session: SessionId, violations: Vec<LogViolation> },
    Storage { detail: String, io_kind: Option<String> },
    Subscription { session: SessionId },
    Approval { approval: ApprovalId },
    /// `log/eventsBySeq` naming seqs the log does not hold — carries the MISSING subset.
    /// NOT `-32602`: those params decoded fine. NOT `-32001`: that category is session
    /// lifecycle, and folding a lookup miss into it dilutes what a client routes on.
    UnknownSeq { session: SessionId, seqs: Vec<Seq> },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionErrorKind {
    Unknown,
    Exists,
    Closed,
    Poisoned,
    /// Session EXISTS on disk but is not resident in memory. Distinct from `Unknown` because
    /// the client actions differ absolutely: "call `session/resume`, then retry" vs "stop
    /// asking". Conflating them pushes clients into speculative resumes — and `session/resume`
    /// runs crash recovery, so a client auto-retrying a READ would mutate the log.
    NotLoaded,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionKind { Protocol, DbSchema, EventSchema }

impl ErrorData {
    /// THE single definition of the code mapping. Exhaustive match, NO `_` arm — a new variant
    /// is a compile error until it is given a category.
    ///   NotInitialized | BadFrame          => INVALID_REQUEST
    ///   NotYetServed                       => NOT_YET_SERVED
    ///   Session                            => SESSION
    ///   VersionMismatch                    => VERSION_MISMATCH
    ///   AppendRejected                     => APPEND_REJECTED
    ///   RecoveryFailed                     => RECOVERY_FAILED
    ///   Storage                            => STORAGE
    ///   Subscription                       => SUBSCRIPTION
    ///   Approval                           => APPROVAL
    ///   UnknownSeq                         => NOT_FOUND
    pub fn code(&self) -> i32;
}

impl RpcError {
    /// Builds from typed data, taking the code from `data.code()` so the two can never
    /// disagree. This is the ONLY way to construct an application error.
    pub fn from_data(data: ErrorData, message: impl Into<String>) -> Self;
    /// Envelope-level errors, which have no typed data beyond a string.
    pub fn parse_error(detail: impl Into<String>) -> Self;
    pub fn invalid_request(detail: impl Into<String>) -> Self;
    pub fn method_not_found(method: &str) -> Self;
    pub fn invalid_params(detail: impl Into<String>) -> Self;
}

impl std::fmt::Display for RpcError {}
impl std::error::Error for RpcError {}
```

`Request` and `Response` come from Task 2. To keep this task compilable alone, create
`request.rs` and `response.rs` containing only those two enums with a single
`#[serde(rename = "placeholder")] Placeholder` variant, marked `TODO(task-2)`; Task 2 replaces
them.

### Tests (inline)

In `rpc.rs`:
1. `version_field_rejects_anything_but_2_0` — `{"jsonrpc":"1.0",…}` and `{"jsonrpc":"2",…}`
   fail to deserialize; `"2.0"` succeeds. **The envelope's first line of defence.**
2. `request_serializes_as_method_and_params` — a `ClientMessage` produces exactly the keys
   `["jsonrpc","id","method","params"]` and nothing else, and round-trips.
3. `request_id_accepts_numbers_and_strings` — both `RequestId` forms round-trip (JSON-RPC
   permits either).
4. `notification_has_no_id` — a serialized `JsonRpcNotification` has no `id` key, and carries
   `"method":"stream/event"`.
5. `server_message_untagged_discrimination` — serialize one `Response` and one `Notification`,
   deserialize both back as `ServerMessage`, and assert each lands in the right variant. This
   guards the untagged decode, which is the one fragile part of the envelope.
6. `v1_capabilities_split_matches_the_spec` — `v1_without_loop()` has exactly
   `[Sessions, Append, EventStream, Projection, Export]` served and
   `[TurnExecution, Steering, Approvals, Compaction]` not served; the two lists are **disjoint
   and together cover every `Capability` variant**. The coverage assertion is the point: a new
   capability that is neither served nor declared unserved fails here.
7. `serves_predicate` — `serves(Sessions)` true, `serves(TurnExecution)` false.

In `error.rs`:
8. `code_mapping_is_stable` — assert the exact integer for every `ErrorData` variant against
   the table in spec §5.6, **including `UnknownSeq → -32008`**. These numbers are wire format;
   this test is what freezes them.
8a. `session_error_kinds_round_trip` — every `SessionErrorKind` variant serializes to a
   distinct snake_case string and back, `"not_loaded"` included.
8b. `unknown_seq_is_not_invalid_params` — assert `ErrorData::UnknownSeq{..}.code()` is
   `-32008` and explicitly `!= codes::INVALID_PARAMS`, with a comment: the params decoded
   fine, the seqs are simply absent. Same shape of mistake as `-32601` for an unserved method,
   pointed the other way.
9. `codes_are_in_the_reserved_server_range` — every application code is within
   `-32099..=-32000`, as JSON-RPC 2.0 requires for implementation-defined server errors.
10. `from_data_never_disagrees_with_code` — for one value of each `ErrorData` variant,
    `RpcError::from_data(d.clone(), "x").code == d.code()`.
11. `append_error_survives_the_round_trip_typed` — build
    `ErrorData::AppendRejected { error: AppendError::PreambleAlreadyPresent }` and one with a
    field-carrying variant (`ResultCoordinateMismatch`); round-trip through JSON and assert the
    **typed** `AppendError` comes back equal. **This is the test that proves the Q2 ruling's
    premise** — that JSON-RPC costs us no taxonomy.
12. `log_violations_survive_the_round_trip_typed` — same for
    `ErrorData::RecoveryFailed { violations: vec![...] }` with two distinct violations.
13. `not_yet_served_is_not_method_not_found` — assert
    `ErrorData::NotYetServed{..}.code() == -32000` and explicitly
    `!= codes::METHOD_NOT_FOUND`, with a comment: the method exists, this build does not serve
    it, and conflating them would make capability negotiation a lie.

### Acceptance criteria

- `protocol`'s `Cargo.toml` gains no dependency.
- `ErrorData::code()` is exhaustive with no `_` arm, and is the only place a code is chosen.
- No `deny_unknown_fields` on any `#[serde(flatten)]` struct.
- Tests 8 and 11 present — they pin the wire numbers and the typed-`data` guarantee.
- `cargo test -p hephaestus-protocol` green; `python3 scripts/check_boundaries.py` green.

---

## Task 2: Methods, responses, and `ContextView`

**Files:** `crates/protocol/src/request.rs` (replace placeholder),
`crates/protocol/src/response.rs` (replace placeholder), `crates/protocol/src/view.rs` (new).

**Depends on:** Task 1.

### Goal

The method vocabulary — where the enum *is* the wire format, so no dispatch table can drift —
plus the serializable projection DTO whose one-way conversion keeps the closed-surface
invariant intact across the wire.

### `crates/protocol/src/request.rs`

```rust
/// Adjacently tagged, which IS JSON-RPC's `{"method": …, "params": …}` shape. The variant's
/// rename is the method name: there is deliberately no separate string table to drift.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    #[serde(rename = "initialize")]
    Initialize { protocol_version: u32, client: String },

    #[serde(rename = "session/create")]
    CreateSession { cwd: String, model: String,
                    parent: Option<ParentLink>, forked_from: Option<ParentLink> },
    #[serde(rename = "session/resume")]
    ResumeSession { session: SessionId },
    #[serde(rename = "session/list")]
    ListSessions { limit: u32, cwd: Option<String> },
    #[serde(rename = "session/close")]
    CloseSession { session: SessionId, reason: SessionEndReason },

    #[serde(rename = "log/append")]
    Append { session: SessionId, events: Vec<EventDraft> },
    #[serde(rename = "log/events")]
    GetEvents { session: SessionId, from_seq: Seq, limit: u32, kinds: Option<Vec<String>> },
    #[serde(rename = "log/eventsBySeq")]
    GetEventsBySeq { session: SessionId, seqs: Vec<Seq> },
    #[serde(rename = "log/context")]
    GetContext { session: SessionId },
    #[serde(rename = "log/export")]
    ExportJsonl { session: SessionId, path: String },

    #[serde(rename = "stream/subscribe")]
    Subscribe { session: SessionId, from_seq: Seq },
    #[serde(rename = "stream/unsubscribe")]
    Unsubscribe { session: SessionId },

    // ---- seams: real methods, `-32000 NotYetServed` until `core` lands (spec §7) ----
    #[serde(rename = "turn/submit")]
    SubmitTurn { session: SessionId, content: Vec<ContentBlock> },
    #[serde(rename = "turn/steer")]
    Steer { session: SessionId, channel: SteerChannel, drain: DrainMode,
            content: Vec<ContentBlock> },
    #[serde(rename = "turn/interrupt")]
    Interrupt { session: SessionId },
    #[serde(rename = "turn/compact")]
    Compact { session: SessionId, range: SurfaceRange, strategy: CompactionStrategy },
    #[serde(rename = "approval/respond")]
    ApprovalResponse { approval: ApprovalId, decision: ApprovalDecision },
}

/// An event minus the fields the single writer owns. A client cannot express a `Seq` — the
/// protocol-level restatement of "the writer mints every `Seq`" (Global Constraint 3).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct EventDraft { pub at: Timestamp, pub body: EventBody }

impl Request {
    /// `None` for `initialize`, which needs no capability. Exhaustive, no `_` arm.
    pub fn capability(&self) -> Option<Capability>;
    /// `None` for `initialize` and `session/list`.
    pub fn session(&self) -> Option<&SessionId>;
    /// The method string, matching the serde rename exactly.
    pub fn method(&self) -> &'static str;

    /// Every method name this protocol version defines, in declaration order.
    /// Hand-maintained and pinned by a census test (test 3b) — serde exposes no variant list,
    /// and `method()` needs a value, so there is nothing to derive from. Same discipline as
    /// `SurfaceEvent::NAMES` in `events`.
    pub const METHODS: &'static [&'static str];

    /// Membership in `METHODS`. Transport uses this to tell `-32601` (no such method) from
    /// `-32602` (known method, bad params) STRUCTURALLY, instead of matching serde's `Display`
    /// text — which is not a stable interface, and whose use left `-32602` unreachable.
    pub fn is_known_method(method: &str) -> bool;
}
```

### `crates/protocol/src/response.rs`

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Initialized { protocol_version: u32, server_version: String,
                  schema_version: u32, capabilities: Capabilities },
    SessionCreated { session: SessionId, next_seq: Seq },
    SessionResumed { session: SessionId, next_seq: Seq, repaired: Vec<RepairAction> },
    Sessions { sessions: Vec<SessionSummary> },
    SessionClosed { session: SessionId },
    Appended { session: SessionId, seqs: Vec<Seq>, next_seq: Seq },
    Events { events: Vec<Event>, next_seq: Seq },
    Context { context: ContextView },
    Subscribed { session: SessionId, from_seq: Seq },
    Unsubscribed { session: SessionId },
    Exported { path: String, events: u64 },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId, pub cwd: String, pub model: String,
    pub created_at: Timestamp, pub updated_at: Timestamp,
    pub next_seq: Seq, pub closed: bool,
    pub parent: Option<ParentLink>, pub forked_from: Option<ParentLink>,
}

/// What crash recovery appended, so a UI can report what it healed (spec §4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "repair", rename_all = "snake_case")]
pub enum RepairAction {
    SyntheticResult { call: ToolCallId, seq: Seq },
    TurnInterrupted { turn: TurnId, seq: Seq },
}
```

### `crates/protocol/src/view.rs`

```rust
/// The projection on the wire. `ModelContext` cannot be it: that type has no public
/// constructor and no `Deserialize`, which is mechanism 5 of the closed-surface invariant.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContextView {
    pub system_prompt: Option<String>,
    pub tools: Vec<ToolSchemaSnapshot>,
    pub nodes: Vec<ContextNodeView>,
    pub replace_generation: u32,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ContextNodeView {
    pub key: SurfaceKey,
    /// Provenance; resolve with `log/eventsBySeq`.
    pub source: Seq,
    pub shadowed: bool,
    pub body: NodeBody,
}

impl ContextView {
    /// ONE-WAY. Do NOT add `into_model_context` or `TryFrom<ContextView> for ModelContext`:
    /// a `ModelContext` may only come from `events::project`, so a client cannot round-trip a
    /// hand-edited view into something a provider would accept.
    pub fn from_model_context(ctx: &ModelContext) -> Self;
}
```

`NodeBody` is `events`' type — reuse it, do not mirror it. **It does not yet serialize**: the
derive and its `#[serde(tag = "role", rename_all = "snake_case")]` attribute are events plan
**Task 9**, which must land before this task compiles. Do not add the derive from here (the
orphan rule would force it into `events` anyway, and a bare derive freezes the wrong shape —
see Task 9). If Task 9 has not landed, stop and report rather than reaching across the crate
boundary.

### Tests (inline)

In `request.rs`:
1. `every_request_variant_round_trips` — one of each (all 17), into a `Vec`, round-trip,
   assert equality.
2. `method_names_match_the_spec_table` — assert the exact method string for every variant
   against spec §5.3 (`"session/create"`, `"log/eventsBySeq"`, `"turn/submit"`, …), **and**
   that `Request::method()` agrees with the serde rename by serializing and reading back the
   `"method"` field. These strings are wire format; drift between the enum and `method()` is
   exactly what this catches.
3. `method_names_are_unique` — collect all `method()` values, assert no duplicates.
3b. `methods_census` — collect `method()` from one value of every variant and assert the set
   equals `Request::METHODS` exactly (both directions: no missing entry, no stale one). Adding
   a method without listing it fails here, which is the only thing keeping `is_known_method`
   honest.
3c. `is_known_method_matches_the_census` — true for every entry in `METHODS`; false for
   `"nope"`, `""`, `"Session/Create"` (case differs), and `"log/events "` (trailing space).
4. `capability_mapping_is_total` — `initialize → None`; `turn/submit → TurnExecution`;
   `turn/steer` and `turn/interrupt → Steering`; `turn/compact → Compaction`;
   `approval/respond → Approvals`; every other method into the served set.
5. `event_draft_has_no_seq_field` — serialize an `EventDraft`; assert its keys are exactly
   `["at","body"]`. The machine-check for Global Constraint 3.
6. `session_accessor` — `None` for `initialize`, `session/list`, **`session/create`** (it
   creates the id, it does not carry one) and **`approval/respond`** (it carries an
   `ApprovalId`, not a session); `Some` for every other variant. Dispatch must therefore not
   assume a session-bearing request — see Task 6.
7. `unknown_method_fails_to_deserialize` — `{"method":"nope","params":{}}` fails, so dispatch
   can map the failure to `-32601`.

In `response.rs`:
8. `every_response_variant_round_trips` — all 11.
8b. `response_tag_values_are_pinned` — **assert the literal `"type"` string for every variant**
   (`"initialized"`, `"session_created"`, `"session_resumed"`, `"sessions"`,
   `"session_closed"`, `"appended"`, `"events"`, `"context"`, `"subscribed"`,
   `"unsubscribed"`, `"exported"`). These are wire format; a round-trip test passes under any
   self-consistent encoding and would not catch a rename.
9. `repair_actions_round_trip` — **all three** variants, with the literal `"repair"` values
   `"synthetic_result"`, `"undispatched_call"` and `"turn_interrupted"` asserted. The third
   covers the declared-but-never-dispatched crash window (server spec §4.1).

In `view.rs`:
10. `context_view_mirrors_the_projection` — build a small `EventLog` (preamble, user message,
    assistant with one call, its result), `project`, convert; assert node count, key order,
    `system_prompt`, `replace_generation`, and each node's `source` against the corresponding
    `ContextNode::source()`.
11. `context_view_round_trips` — the view from test 10 survives JSON round-trip unchanged.
12. `context_view_carries_tools` — the fixture's preamble must hold **two non-empty**
    `ToolSchemaSnapshot`s with real `input_schema` JSON objects; assert both survive conversion
    and round-trip. `tools` has only ever been exercised empty, which proves nothing about the
    nested `serde_json::Value`.
12b. `error_data_tags_are_pinned` — assert the literal `"kind"` value for every `ErrorData`
    variant, `"unknown_seq"` included, and that `UnknownSeq` round-trips with a non-empty
    `seqs` vector (the missing subset must survive as typed data, not prose).
13. `node_bodies_use_the_role_tag` — assert a converted `ContextView`'s JSON contains
    `"role":"assistant"` and `"role":"tool_result"`, pinning events Task 9's shape from the
    consumer side too.

### Acceptance criteria

- Task 1's `Placeholder` variants are gone.
- `capability()`, `session()`, `method()` are exhaustive, no `_` arm.
- `view.rs` contains no reverse conversion; grep for `into_model_context` and
  `impl.*From<ContextView>` returns nothing.
- Tests 2, 3, 8b and 9 present — method strings and tag values are wire format, and only
  literal assertions constrain them.
- `cargo test -p hephaestus-protocol` green; `python3 scripts/check_boundaries.py` green.

---

## Task 3: SQLite schema, `SessionStore` open/create/list

**Files:** `crates/server/src/schema.rs` (new), `crates/server/src/store.rs` (new),
`crates/server/Cargo.toml` (edit: add `rusqlite`, **remove `hephaestus-core`**),
`crates/server/src/lib.rs` (edit: lints, `mod`s, `DB_SCHEMA_VERSION`).

**Depends on:** Tasks 1–2.

### Goal

The database, and the type that owns it. Single-writer becomes a property of ownership here.

### `crates/server/Cargo.toml`

```toml
[dependencies]
hephaestus-protocol.workspace = true
hephaestus-events.workspace = true
serde.workspace = true
serde_json.workspace = true
# `bundled` vendors SQLite: identical builds on macOS and Linux CI, and a version new enough
# for STRICT tables. Do not switch to the system library.
rusqlite = { version = "0.37", features = ["bundled"] }
```

`hephaestus-core` is **removed** — the loop does not exist, and an unused dependency is
decoration. It returns with turn execution.

### `crates/server/src/schema.rs`

```rust
/// The SQL shape. Distinct from `events::SCHEMA_VERSION`, which versions the event
/// vocabulary: adding an index bumps this, adding a journal variant bumps that. Pre-1.0 there
/// are no migrations — a mismatch is refused (docs/design.md 4.5).
pub const DB_SCHEMA_VERSION: u32 = 0;

/// Exactly the DDL in docs/design/server-crate.md §2.1. Applied inside one transaction.
pub const DDL: &str = "…";

/// Applies pragmas, creates the schema if absent, and checks `DB_SCHEMA_VERSION`.
pub fn initialize(conn: &Connection) -> Result<(), StoreError>;
```

Pragmas: `journal_mode=WAL`, `synchronous=NORMAL`, `foreign_keys=ON`. Tables `meta`,
`sessions`, `events` as `STRICT`; `events` also `WITHOUT ROWID`; indexes `events_surface` and
`events_kind`; view `metrics`.

### `crates/server/src/store.rs`

```rust
/// Owns the connection. NOT `Clone`, NOT `Sync`; every mutation takes `&mut self`. Single
/// writer is therefore enforced by ownership — there is no lock to forget.
pub struct SessionStore { /* private: conn, clock, open: BTreeMap<SessionId, LoadedSession> */ }

/// Injected so tests are deterministic; `events` never reads a clock and neither does any
/// pure path here.
pub trait Clock: Send + 'static {
    fn now_ms(&self) -> u64;
}

pub struct SystemClock;
impl Clock for SystemClock {}

/// Test double. Returns a fixed value, advanced explicitly.
pub struct FixedClock { /* private */ }
impl FixedClock {
    pub fn new(start_ms: u64) -> Self;
    pub fn advance(&self, ms: u64);
}

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    /// `DB_SCHEMA_VERSION` mismatch on open.
    DbSchemaVersion { found: u32, expected: u32 },
    /// `events::SCHEMA_VERSION` mismatch on session load.
    EventSchemaVersion { session: SessionId, found: u32, expected: u32 },
    UnknownSession(SessionId),
    SessionExists(SessionId),
    SessionClosed(SessionId),
    /// In-memory log is ahead of disk after a failed commit; reload required (spec §2.3).
    /// CARRIES THE CAUSE: without it the failure loop is invisible and unbreakable — the
    /// client resumes (which succeeds, since disk *reads* are fine), appends, poisons again,
    /// and nothing anywhere records that the disk is full. `Error::source()` returns it.
    Poisoned { session: SessionId, cause: Box<StoreError> },
    /// Session exists on disk but is not resident in memory. NOT `UnknownSession` — see
    /// spec §5.3's residency table.
    NotLoaded(SessionId),
    /// `sessions.next_seq` disagreed with `MAX(seq)+1` — a partially applied write.
    Inconsistent { session: SessionId, next_seq: u64, max_seq: Option<u64> },
    Append(AppendError),
    /// Residual `validate()` violations after recovery (Task 5).
    Recovery(Vec<LogViolation>),
}

impl std::fmt::Display for StoreError {}
impl std::error::Error for StoreError {}
impl From<rusqlite::Error> for StoreError {}
impl From<serde_json::Error> for StoreError {}

impl SessionStore {
    /// Opens or creates the database at `path` (`:memory:` accepted for tests).
    pub fn open(path: &Path, clock: Box<dyn Clock>) -> Result<Self, StoreError>;

    /// Inserts the `sessions` row AND appends `SessionStarted` as `Seq(0)` in ONE
    /// transaction, so a session and its first event are atomically present or absent.
    pub fn create_session(
        &mut self,
        cwd: &str, model: &str,
        parent: Option<ParentLink>, forked_from: Option<ParentLink>,
    ) -> Result<(SessionId, Seq), StoreError>;

    pub fn list_sessions(&self, limit: u32, cwd: Option<&str>)
        -> Result<Vec<SessionSummary>, StoreError>;

    pub fn session_summary(&self, session: &SessionId)
        -> Result<SessionSummary, StoreError>;

    pub fn close_session(&mut self, session: &SessionId, reason: SessionEndReason)
        -> Result<(), StoreError>;
}
```

Session ids: generate from the clock plus a monotonic per-process counter
(`format!("{now_ms:013}-{counter:06}")`). **No `uuid` dependency** — ids need to be unique
within one operator's machine, not globally, and sortable ids make `ListSessions` ordering
free. Document the choice.

### Tests (inline; use `:memory:` and `FixedClock`)

1. `open_creates_the_schema` — a fresh `:memory:` DB has tables `meta`, `sessions`, `events`,
   the two indexes, and the `metrics` view (query `sqlite_master`).
2. `open_is_idempotent` — opening twice against the same file DB succeeds and does not
   duplicate rows.
3. `db_schema_version_mismatch_is_refused` — write `('db_schema_version','99')` into `meta`,
   reopen → `StoreError::DbSchemaVersion { found: 99, expected: 0 }`.
4. `strict_tables_reject_bad_types` — a raw `INSERT` of a TEXT into `events.seq` errors,
   proving `STRICT` is on.
5. `create_session_is_atomic` — after `create_session`, the `sessions` row exists **and**
   `events` holds exactly one row at `seq = 0` whose `kind` is `session_started`; the returned
   `next_seq` is `Seq(1)`.
6. `create_session_records_lineage` — with `parent` and `forked_from` set, the columns
   round-trip through `session_summary`.
7. `list_sessions_filters_and_limits` — three sessions across two cwds; filtering by cwd
   returns the right two, `limit` truncates, ordering is newest-first and stable.
8. `close_session_marks_closed_and_appends` — `close_session` sets `closed_at` and appends a
   `SessionEnded` event; `session_summary().closed` is true.
9. `unknown_session_errors` — `session_summary` on a missing id → `UnknownSession`.
10. `surface_columns_invert_to_the_same_key` — **the `Lane::from_u8` consumer.** Append events
    covering all three lanes plus a `Preamble` and a journal event. For each row, read
    `(turn, step, lane, slot)` back out of SQLite and rebuild a `SurfaceKey` via
    `Lane::from_u8`; assert it equals `event.surface().unwrap().op().key()` for node-bearing
    surface events, and that all four columns are `NULL` for the preamble and the journal
    event. A column nobody can invert is a column nobody can trust.

### Acceptance criteria

- `hephaestus-core` is gone from `crates/server/Cargo.toml`; `check_boundaries.py` green.
- `rusqlite` present with `features = ["bundled"]`, and in no other manifest.
- `SessionStore` is not `Clone`, not `Sync`; `conn` is private and never handed out.
- Test 10 present and passing — it is the first consumer `Lane::from_u8` has ever had.
- `cargo test -p hephaestus-server` green; `python3 scripts/check_boundaries.py` green.

---

## Task 4: Append and load — the Q10 ruling

**Files:** `crates/server/src/store.rs` (extend), `crates/server/tests/load_budget.rs` (new).

**Depends on:** Task 3.

### Goal

The two paths that touch the log, both funnelled through `events`' checks. This is where the
Q10 ruling is implemented and measured.

### API

```rust
/// A session held in memory alongside its disk state.
struct LoadedSession { log: EventLog, poisoned: bool }   // private

impl SessionStore {
    /// Appends a batch. Order (spec §2.3):
    ///   1. `EventLog::append` per draft — all sixteen checks, mints each `Seq`. A rejection
    ///      aborts the batch BEFORE any SQL runs (`events` guarantees the log is unchanged).
    ///   2. ONE transaction: INSERT every row, UPDATE `sessions.next_seq`/`updated_at`.
    ///   3. Commit. On commit failure the in-memory log is ahead of disk: mark the session
    ///      poisoned and return `StoreError::Poisoned`. Disk is authoritative; `resume`
    ///      reloads and converges.
    pub fn append(&mut self, session: &SessionId, drafts: &[EventDraft])
        -> Result<Vec<Seq>, StoreError>;

    /// Loads a session from SQLite. EVERY row goes through `EventLog::append_event` — no fast
    /// path (spec §2.4). Checks `events::SCHEMA_VERSION`, then `next_seq == MAX(seq)+1`.
    /// Does NOT repair; Task 5 owns that.
    pub fn load(&mut self, session: &SessionId) -> Result<&EventLog, StoreError>;

    pub fn log(&self, session: &SessionId) -> Result<&EventLog, StoreError>;

    /// Page events, optionally filtered by `Event::kind()` (served by `events_kind`).
    pub fn get_events(&self, session: &SessionId, from: Seq, limit: u32,
                      kinds: Option<&[String]>) -> Result<Vec<Event>, StoreError>;

    /// Resolve specific seqs — provenance, `source_deltas`, `SteeringDrained.into`.
    /// Uses `EventLog::get` (events plan Task 7) against the loaded log.
    pub fn get_events_by_seq(&self, session: &SessionId, seqs: &[Seq])
        -> Result<Vec<Event>, StoreError>;

    pub fn context(&self, session: &SessionId) -> Result<ModelContext, StoreError>;

    pub fn export_jsonl(&self, session: &SessionId, path: &Path)
        -> Result<u64, StoreError>;
}
```

`context` returns the real `ModelContext` (server is allowed to hold one); dispatch converts it
to `ContextView` at the wire edge.

`export_jsonl` calls `events::write_jsonl`; map its `io::Error` into `StoreError::Sqlite`? **No**
— add `StoreError::Io(std::io::Error)` and preserve the `ErrorKind` so dispatch can put it in
`detail`.

### Tests

Inline in `store.rs`:
1. `append_mints_contiguous_seqs_and_persists` — append three drafts; returned seqs are
   `[1,2,3]` (0 is `SessionStarted`); a fresh `load` on a new `SessionStore` over the same file
   yields an identical `events()` slice.
2. `append_batch_is_atomic` — a batch whose **third** draft is invalid (e.g. a second
   `Preamble`) returns `StoreError::Append`, and afterwards **no** row from that batch is in
   SQLite and `next_seq` is unchanged. This is the "rejection aborts before any SQL" guarantee.
3. `append_rejections_surface_the_variant` — appending a `ToolResult` for an undispatched call
   returns `StoreError::Append(AppendError::UnknownCall { .. })`.
4. `load_goes_through_append_event` — build a session, then corrupt it by deleting a middle row
   with raw SQL; `load` fails with `StoreError::Append(AppendError::SeqOutOfOrder { .. })`
   naming the position. **This is the Q10 ruling's payoff test** — a lost row is loud, at the
   right row.
5. `load_checks_the_event_schema_version` — set `sessions.schema_version = 99`; `load` →
   `EventSchemaVersion { found: 99, expected: 0 }`.
6. `load_detects_next_seq_drift` — set `sessions.next_seq` to a wrong value; `load` →
   `Inconsistent`.
7. `get_events_filters_by_kind` — a log with metrics and non-metrics; `kinds:
   Some(["metric"])` returns only metric events, in seq order.
8. `get_events_by_seq_resolves_provenance` — project the log, take a `ContextNode::source`,
   resolve it, assert the returned event is the one that produced that node.
9. `context_matches_direct_projection` — `store.context(&s)` equals
   `events::project(store.log(&s)?)`.
10. `export_jsonl_round_trips` — export, then `events::read_jsonl` the file, and assert the
    reloaded log's `events()` equal the store's.
11. `poisoning_requires_reload` — simulate a commit failure (open the DB read-only, or use a
    connection whose file has been made unwritable) and assert the session reports
    `StoreError::Poisoned` on the next operation, and that `load` clears it.

In `crates/server/tests/load_budget.rs`:
12. `fifty_thousand_events_load_within_budget` — build a synthetic session of 50 000 events
    (a repeating well-formed turn: step_started, user_message, assistant_message with one call,
    dispatch, result, step_ended), persist it, then time a cold `load`. Assert under **2 s in
    debug**. This is not a performance gate; it is the evidence behind spec §2.4's claim that
    per-row checking is affordable, and the number anyone reopening Q10 must argue with.
    Comment it as such, and mark `#[ignore]` **only** if it exceeds 30 s on CI.

### Acceptance criteria

- No path constructs an `EventLog` except `EventLog::new` + `append`/`append_event`.
- Test 2 (batch atomicity) and test 4 (loud corruption) both pass.
- The load-budget test exists with its rationale comment.
- `cargo test -p hephaestus-server` green; `python3 scripts/check_boundaries.py` green.

---

## Task 5: Crash recovery driven by `validate()`

**Files:** `crates/server/src/recovery.rs` (new), `crates/server/src/store.rs` (extend with
`resume`).

**Depends on:** Task 4, **and events plan Task 7 (`EventLog::get`).**

### Goal

Turn `validate()`'s violation list into a repair worklist. Recovery appends, never truncates,
and never guesses a coordinate.

### API

```rust
/// Repairs a loaded log in place by APPENDING. Never truncates, never rewrites.
///
/// PASS 1 — for each `LogViolation::UnansweredCall { step, call }`:
///   (a) the call HAS a `ToolCallDispatched`/`ToolCallSkipped` event → use that event's exact
///       `(step, slot)`;
///   (b) the call was DECLARED by an `AssistantMessage` but never dispatched → take
///       `(step, slot)` from that message's own `calls[i]` and first append
///       `ToolCallSkipped { call, step, slot, reason: Aborted }`, which opens the call at its
///       declared coordinate.
///   Then in both cases append
///   `ToolResult { call, step, slot, outcome: Synthetic { Aborted, .. } }`.
///
/// PASS 2 — for each `LogViolation::UnclosedTurn { turn }`: append
/// `TurnEnded { turn, reason: Interrupted }`. That reason is emitted ONLY here.
///
/// Pass 1 runs entirely before pass 2 so a turn closes over a log whose calls are answered.
///
/// # On error, the log may already be mutated
/// `repair` appends as it goes. On `Err` the caller MUST discard this log and reload from
/// disk — do not keep repairing or serving it. This matters beyond tidiness: if a dispatch's
/// coordinate diverges from the `AssistantMessage`'s declaration (`validate` reports
/// `SlotMismatch`), pass 1's append is permanent and wrong. `SessionStore::resume` is immune
/// because it repairs a clone.
///
/// # Append rejections are residue, never panics
/// This function repairs a log it did not build. EVERY `AppendError` is caught and the
/// corresponding violation is carried into the residue. Do NOT `unwrap`/`expect` on an
/// append. The realistic case is duplicate `ToolCallDispatched` events (a legal sequence)
/// where the coordinate lookup and the open-call set disagree.
///
/// Be precise about WHICH append can fail: `AppendIntoShadowedRange` is checked for **surface
/// events only** (events plan Task 4, check 7b), and `ToolCallSkipped` is a **journal** event,
/// so case (b)'s first append can never hit it. The append that gets rejected is the
/// **`ToolResult`** — and the skip is durable by then, so the residue reads
/// `SkippedWithoutSyntheticResult`, not `UnansweredCall`. See spec §4.2a for the compaction
/// sub-case, which is unreachable until `turn/compact` is served.
pub fn repair(
    log: &mut EventLog,
    now: Timestamp,
) -> Result<Vec<RepairAction>, Vec<LogViolation>>;

/// The dispatch/skip event's coordinate for `call`, if one exists (case a).
fn dispatch_coordinate(log: &EventLog, call: &ToolCallId) -> Option<(StepId, u16)>;

/// The coordinate an `AssistantMessage` DECLARES for `call` (case b). Authoritative: the
/// assistant message is where `calls[i].slot == i` is an append-time invariant, and it is the
/// same source `validate()` reads, so this is derivation, not guesswork.
fn declared_coordinate(log: &EventLog, call: &ToolCallId) -> Option<(StepId, u16)>;

impl SessionStore {
    /// `load` + `repair`, persisting repairs through the normal `append` path so they are
    /// themselves invariant-checked.
    ///
    /// Repairs a CLONE and swaps it in only on success, so a failed recovery leaves the live
    /// log untouched. Returns early with no repair work when `validate` is already `Ok`.
    ///
    /// # State after `StoreError::Recovery`
    /// The session is left **loaded, unpoisoned, and writable** — deliberate. Poisoning means
    /// "in-memory is ahead of disk, reload to converge", which would be a lie here: disk is
    /// fine and the log is simply structurally invalid. The honest signal is the typed
    /// violation list.
    ///
    /// Refuses a closed session (`StoreError::SessionClosed`) like every other mutation path:
    /// appending past a `SessionEnded` is indefensible, and `close_session` does not call
    /// `validate`, so closed-but-invalid sessions are real.
    pub fn resume(&mut self, session: &SessionId)
        -> Result<(Seq, Vec<RepairAction>), StoreError>;
}
```

`RepairAction` gains a third variant in `protocol` (spec §5.5) — update Task 2's
`repair_actions_round_trip` accordingly:

```rust
pub enum RepairAction {
    SyntheticResult { call: ToolCallId, seq: Seq },
    /// Case (b): declared, never dispatched — two appends.
    UndispatchedCall { call: ToolCallId, skip_seq: Seq, result_seq: Seq },
    TurnInterrupted { turn: TurnId, seq: Seq },
}
```

### Tests (inline in `recovery.rs` unless noted)

1. `clean_log_needs_no_repair` — a well-formed session **shaped exactly like spec §8.1**
   (session_started, preamble, turn_started, step_started, user_message, assistant_message with
   one call, dispatch, result, step_ended, turn_ended) returns an empty `Vec<RepairAction>` and
   appends nothing. Build this as a shared `fn clean_session()` fixture and reuse it below —
   the other tests should differ from a *valid* baseline by exactly one defect.
2. `unanswered_call_gets_a_synthetic_result` — case (a): dispatch a call at `(0,0)` slot 1 and
   never answer it; `repair` appends a `ToolResult` with **step `(0,0)`, slot 1**, outcome
   `Synthetic { Aborted, .. }`, reported as `RepairAction::SyntheticResult`; `validate` then
   returns `Ok(())`.
3. `repair_uses_the_dispatch_slot_not_a_guess` — dispatch at slot **2** with the assistant
   message declaring three calls; assert the synthetic result carries slot 2. Then assert that
   appending a result at slot 0 instead fails with `ResultCoordinateMismatch` — proving the
   lookup is necessary, not incidental.
4. `undispatched_call_is_skipped_then_answered` — **case (b), the ruling's test.** Append an
   `AssistantMessage` declaring one call at slot 0 and then *nothing else* (the
   assistant→dispatch crash window). `repair` appends **two** events in order —
   `ToolCallSkipped { step, slot: 0, reason: Aborted }` then the `Synthetic { Aborted }`
   result — reports one `RepairAction::UndispatchedCall { skip_seq, result_seq }` with
   `skip_seq < result_seq`, and `validate` then returns `Ok(())` (clearing both
   `UnansweredCall` **and** `SkippedWithoutSyntheticResult`).
5. `undispatched_repair_uses_the_declared_slot` — the assistant message declares three calls
   and the crash lands before any dispatch; assert each synthetic result carries the slot its
   `calls[i]` declared (0, 1, 2), not a positional guess.
6. `multiple_unanswered_calls_in_one_step` — an assistant message with three calls where call 0
   is answered, call 1 is dispatched-unanswered (case a), and call 2 is undispatched (case b).
   Assert all three slots end up filled, the two repairs are reported with the right variants,
   and `validate` is `Ok(())`. This is the mixed case the single-defect tests cannot reach.
7. `unclosed_turn_is_interrupted` — `TurnEnded { reason: Interrupted }` appended, and it is the
   only place in the crate that constructs that variant (grep assertion in review).
8. `results_are_appended_before_turn_end` — with both a case-(a) violation and an unclosed
   turn, assert the synthetic result's `Seq` is lower than the `TurnEnded`'s.
9. `repair_is_idempotent` — running `repair` twice appends nothing the second time.
10. `append_rejection_becomes_residue_not_a_panic` — construct the duplicate-`ToolCallDispatched`
    divergence (two dispatch events for one call at different coordinates) and assert `repair`
    returns `Err` carrying the unfixed `UnansweredCall` **and does not panic**. There must be no
    `unwrap`/`expect` on an append anywhere in `recovery.rs`.
11. `unrepairable_log_reports_residue` — a violation `repair` cannot fix (an `OrphanResult`)
    returns `Err` listing it; `resume` maps it to `StoreError::Recovery`.

In `store.rs`:
12. `resume_persists_repairs` — after `resume`, a fresh `SessionStore` over the same file loads
    a log that already contains the repairs and validates clean. **Assert the durable content**,
    not just the count: the reloaded log's repaired `ToolResult` carries
    `Synthetic { Aborted, .. }` at the expected `(step, slot)`.
13. `resume_leaves_the_live_log_untouched_on_residue` — resume a session whose log has an
    `OrphanResult`; assert `StoreError::Recovery`, **and** that `store.log(&s)?.len()` is
    unchanged from before the call — the clone absorbed the partial repair.
14. `resume_after_recovery_error_is_not_poisoned` — following test 13, the session still
    answers `log`/`get_events` and is not `Poisoned`.
15. `resume_refuses_a_closed_session` — `close_session`, then `resume` →
    `StoreError::SessionClosed`, and no event was appended.
16. `resume_on_a_valid_log_returns_early` — a clean session resumes with an empty repair list
    and appends nothing (assert `next_seq` unchanged).

### Acceptance criteria

- `repair` only appends; grep `recovery.rs` for any truncation or mutation of `log.events()`.
- **No `unwrap`/`expect` on any append in `recovery.rs`** — test 10 is the guard.
- `TurnEndReason::Interrupted` is constructed in exactly one place in the crate.
- Tests 3, 4, 5 present — 3 proves the dispatch lookup is load-bearing, 4 and 5 prove the
  declared-coordinate repair is derivation rather than guesswork.
- `resume` refuses closed sessions and repairs a clone.
- `cargo test -p hephaestus-server` green; `cargo test -p hephaestus-protocol` green (the
  `RepairAction` variant); `python3 scripts/check_boundaries.py` green.

---

## Task 6: Dispatch and subscriptions

**Files:** `crates/server/src/dispatch.rs` (new), `crates/server/src/subscriptions.rs` (new).

**Depends on:** Tasks 3–5.

### Goal

The protocol made real, as a pure function of `(state, frame) → frames`. No IO, no threads —
which is what makes the entire protocol testable without a socket.

### API

```rust
pub struct Server { /* private: store, subs, handshaken, next_approval, capabilities */ }

impl Server {
    pub fn new(store: SessionStore) -> Self;

    /// Handles exactly one message, returning everything to send: the response (or error),
    /// plus any pushed `stream/event` notifications. THE unit of test.
    pub fn handle(&mut self, msg: ClientMessage) -> Vec<ServerMessage>;
}

/// Which sessions this connection watches, and from where.
pub struct Subscriptions { /* private: BTreeMap<SessionId, Seq> */ }

impl Subscriptions {
    pub fn new() -> Self;
    pub fn subscribe(&mut self, session: SessionId, from: Seq);
    pub fn unsubscribe(&mut self, session: &SessionId) -> bool;
    pub fn watches(&self, session: &SessionId) -> bool;
}
```

Dispatch rules:

- **Do not route off `Request::session()`.** It is `None` for `initialize`, `session/list`,
  `session/create`, and `approval/respond`. Match on the request variant; use `session()` only
  to look up an *existing* session for the variants that carry one. When `core` lands,
  `approval/respond` resolves its session through the pending-approval registry keyed by
  `ApprovalId`, never through `session()`.
- Any method before `initialize` → `-32600` with `ErrorData::NotInitialized`.
- A second `initialize` → `-32600` with `ErrorData::BadFrame`.
- `initialize` with a different `protocol_version` → `-32002` with
  `ErrorData::VersionMismatch { which: Protocol, .. }`; the caller closes the connection.
- A message with `id: None` (a client notification) → `-32600`; v1 defines none.
- Every request whose `Request::capability()` is in `not_yet_served` → `-32000` with
  `ErrorData::NotYetServed { capability }`. **One uniform path** — do not special-case each
  seam, and never answer `-32601`, which would falsely claim the method does not exist.
- `StoreError` → `ErrorData` via a total mapping (below); the code always comes from
  `ErrorData::code()`, never chosen at the call site.
- **Subscription ordering** (spec §6.2): on `Subscribe`, record the subscription and snapshot
  `next_seq` first, then emit historical events `[from_seq, snapshot)`, then let live appends
  flow. Because only this thread appends, nothing interleaves.
- **Every append notifies, not just `log/append`.** The contract (spec §6.2) is that a
  subscriber receives exactly the events appended while subscribed, regardless of which method
  caused them. `session/close` appends a `SessionEnded` and `session/resume` appends repairs;
  both mint real seqs and both MUST push `stream/event` notifications. Route all three through
  one notification helper — do not special-case `log/append`. When `core` lands, turn events
  will arrive this way too, so a `log/append`-only stream would break on day one.
- Notifications are ordered **before** the response in the returned `Vec`, so a subscriber
  never sees a response citing a `Seq` it has not been shown.
- `log/eventsBySeq` diffs requested against returned and, when any seq is absent, answers
  `-32008` with `ErrorData::UnknownSeq { session, seqs }` carrying the **missing subset**.
  Never `-32602` — the params decoded fine.
- On `stream/subscribe`, if `from_seq > snapshot` the historical range is **empty**: the
  historical read emits nothing. Live delivery stays governed by `seq >= snapshot` alone
  (a future `from_seq` must not starve the subscriber; test `subscribe_from_beyond_the_end_emits_nothing` pins this).

`StoreError → ErrorData` mapping (exhaustive, no `_` arm):

| `StoreError` | `ErrorData` |
|---|---|
| `UnknownSession` | `Session { state: Unknown }` |
| `NotLoaded` | `Session { state: NotLoaded }` — never `Unknown`; see spec §5.3 |
| `SessionExists` | `Session { state: Exists }` |
| `SessionClosed` | `Session { state: Closed }` |
| `Poisoned { cause }` | `Session { state: Poisoned }`, with `cause` folded into `message` — `StoreError` is not `Serialize`, and no client branches on `SQLITE_FULL` vs `SQLITE_IOERR`, but an operator must be able to read it |
| `DbSchemaVersion` | `VersionMismatch { which: DbSchema, .. }` |
| `EventSchemaVersion` | `VersionMismatch { which: EventSchema, .. }` |
| `Append(e)` | `AppendRejected { error: e }` — **the typed value, not a string** |
| `Recovery(v)` | `RecoveryFailed { violations: v }` — **typed** |
| `Inconsistent` / `Sqlite` / `Json` / `Io` | `Storage { detail, io_kind }` |

### Tests (inline in `dispatch.rs`, using `:memory:` + `FixedClock`)

1. `request_before_initialize_is_refused` — `-32600`, `ErrorData::NotInitialized`.
2. `version_mismatch_is_refused` — `initialize { protocol_version: 99 }` → `-32002` with
   `VersionMismatch { which: Protocol, found: 99, expected: 0 }`.
2b. `client_notification_is_refused` — a `ClientMessage` with `id: None` → `-32600`.
3. `initialize_advertises_the_v1_split` — the `Initialized` result's `capabilities ==
   Capabilities::v1_without_loop()` and `schema_version == events::SCHEMA_VERSION`.
4. `create_then_append_then_context` — the spec §8.1 flow end to end through `handle`: create,
   append preamble + turn_started + step_started + user_message, `GetContext`; assert the
   `ContextView` has the preamble and one user node at `(0,0)/Prelude/0`.
5. `subscribe_replays_then_streams` — create + append 4 events, `stream/subscribe`
   `{ from_seq: 0 }` → response plus 5 `stream/event` notifications (seq 0..4) in order; then
   append 1 more and assert exactly one new notification, **before** the `appended` response in
   the returned `Vec`. Assert the notifications carry no `id`.
6. `subscribe_from_a_later_seq_skips_history` — `from_seq: 3` replays only 3..
7. `unsubscribe_stops_the_stream` — after `stream/unsubscribe`, an append pushes no
   notification; unsubscribing a session never subscribed → `-32006`,
   `ErrorData::Subscription`.
8. `every_seam_answers_not_yet_served` — for `turn/submit`, `turn/steer`, `turn/interrupt`,
   `turn/compact`, `approval/respond`: assert `code == -32000` and
   `ErrorData::NotYetServed { capability }` names the right one, **and** that the code is not
   `-32601`. **Table-driven over `Capabilities::v1_without_loop().not_yet_served`**, so adding
   a seam without wiring it fails here.
9. `append_rejection_arrives_typed` — a second `Preamble` → `-32003` with
   `ErrorData::AppendRejected { error: AppendError::PreambleAlreadyPresent }`, matched
   **structurally, not by string**. This is the Q2 ruling's payoff at the dispatch layer.
10. `unknown_session_errors_uniformly` — every session-bearing request against a missing id →
    `-32001`, `Session { state: Unknown }`.
11. `resume_reports_repairs` — a session with an unanswered call; `session/resume` →
    `SessionResumed` whose `repaired` lists the synthetic result.
12. `events_by_seq_reports_missing_seqs` — **the mandated diff path, currently untested.**
    Request a mix of present and absent seqs; assert `-32008`,
    `ErrorData::UnknownSeq { seqs }` listing **exactly** the absent ones (not the requested
    set, not all of them), and that the code is **not** `-32602`. Then the all-present case
    returns `Events` normally.
13. `events_filters_by_kind_through_dispatch` — pin the residency split: `log/events` with
    `kinds: Some(["metric"])` returns only metric events, proving dispatch forwards the filter
    to the store rather than reading everything and filtering in memory.
14. `second_initialize_is_a_bad_frame` — a second `initialize` on the same connection →
    `-32600` with `ErrorData::BadFrame`.
15. `two_subscriptions_are_isolated` — subscribe to sessions A and B; an append to A pushes
    exactly one notification naming A and none naming B; unsubscribing A leaves B streaming.
16. `subscribe_from_beyond_the_end_emits_nothing` — `from_seq` greater than `next_seq` emits
    **no** historical notifications (not the whole log, not an inverted range), then streams
    subsequent appends normally.
16b. `reads_on_an_unloaded_session_say_not_loaded` — create a session in one `SessionStore`,
    reopen the DB fresh (so nothing is resident), then call `log/context`, `log/eventsBySeq`,
    `log/append` and `log/export`: each answers `-32001` with
    `SessionErrorKind::NotLoaded`, **not** `Unknown`. Then assert `session/list` and
    `log/events` still succeed unloaded, and that after `session/resume` the four succeed.
    This pins spec §5.3's residency table; without it a client's only recovery from a read
    failure is a speculative resume, which runs crash recovery and mutates the log.
17. `close_and_resume_notify_subscribers` — **the streaming-completeness test.** Subscribe,
    then (a) `session/close` pushes a `stream/event` for the `SessionEnded` before the
    `session_closed` response; and (b) on a session needing repair, `session/resume` pushes one
    notification per repaired event before the `session_resumed` response. Assert the seqs in
    the notifications match those in `repaired`.

### Acceptance criteria

- `handle` performs no IO and spawns no thread.
- The `StoreError → ErrorData` match is exhaustive with no `_` arm, and every code comes from
  `ErrorData::code()` — grep for a literal `-320` outside `error.rs` returns nothing.
- Every dispatch error carries `data: Some(..)`. Grep for `data: None` outside the three
  envelope-level constructors (`parse_error`, `invalid_request`, `method_not_found`) returns
  nothing — a dispatch error without a typed value defeats the Q2 ruling.
- Exactly one notification helper; `log/append`, `session/close`, and `session/resume` all use
  it. Tests 15 and 17 are the guards.
- Any placeholder string uses a named constant, not a bare `"<unknown>"` literal.
- Test 8 is table-driven off `not_yet_served`, not a hand-written list.
- `cargo test -p hephaestus-server` green; `python3 scripts/check_boundaries.py` green.

---

## Task 7: NDJSON transport

**Files:** `crates/server/src/transport.rs` (new), `crates/server/src/lib.rs` (edit:
re-exports, `serve_stdio`).

**Depends on:** Task 6.

### Goal

Bytes in, bytes out. Everything interesting already happened in Task 6; this task must stay
thin enough that it obviously cannot contain business logic.

### API

```rust
/// Reads NDJSON-framed JSON-RPC messages from `input`, dispatches, writes them to `output`.
/// Returns when `input` reaches EOF. One client per call (spec §6.1, Q1).
pub fn serve<R: BufRead, W: Write>(
    server: &mut Server, input: R, output: W,
) -> Result<(), ServeError>;

pub fn serve_stdio(server: &mut Server) -> Result<(), ServeError>;

/// Writes one message as a single NDJSON line, then flushes.
///
/// Escapes U+2028 and U+2029 as ` `/` ` even though `serde_json` emits them raw:
/// a JavaScript client using `readline` splits lines on them and would see a truncated frame
/// (the failure pi documents for its RPC mode). Rust clients are unaffected either way.
pub fn write_message<W: Write>(w: &mut W, msg: &ServerMessage) -> std::io::Result<()>;

/// Parses one NDJSON line. A malformed line NEVER kills the session; it becomes an error
/// response. Recovers `id` when possible so the client can correlate.
///
/// Classification is STRUCTURAL — never match on serde's `Display` text (spec §6.3):
///   not valid UTF-8, or not valid JSON              => -32700
///   valid JSON with no `method` string, incl. a
///     JSON array (a batch, rejected per §5.1)       => -32600
///   `method` present, `!Request::is_known_method`   => -32601
///   `method` known, full decode fails               => -32602
/// Implement by decoding to `serde_json::Value` first and reading `.get("method")`. Without
/// this split `-32602` is unreachable: every bad-params case on a known method is misfiled.
pub fn read_message(line: &str) -> Result<ClientMessage, RpcError>;

#[derive(Debug)]
pub enum ServeError { Io(std::io::Error) }
```

### Tests (inline)

1. `round_trips_a_session_over_pipes` — drive the §8.1 flow with an in-memory
   `Cursor<Vec<u8>>` for input and a `Vec<u8>` for output; parse the output lines back into
   `ServerMessage`s and assert the sequence: `Initialized`, `SessionCreated`, `Appended`.
2. `one_message_per_line` — the output contains no `\n` inside any message; splitting on `\n`
   yields exactly as many non-empty lines as messages.
3. `malformed_line_is_not_fatal` — input of `{garbage}\n` then a line of valid JSON that is not
   a valid envelope, then a valid request: yields `-32700`, then `-32600`, **then** the valid
   response; the loop did not exit.
3c. `classification_is_structural` — table-driven over the four cases in spec §6.3: a
   non-UTF-8 byte sequence and `{oops` → `-32700`; `{"jsonrpc":"2.0","id":1}` (no method) and
   a **JSON array batch** `[{...},{...}]` → `-32600`; `{"method":"nope",...}` → `-32601`;
   `{"method":"session/create","params":{"cwd":42}}` (known method, bad params) → `-32602`.
   The last case is the one that was unreachable; assert it explicitly.
3b. `parse_error_recovers_the_id_when_possible` — a line whose `id` is readable but whose
   `method` is unknown answers `-32601` **with that `id`**, so the client can correlate; a line
   that is not JSON at all answers `id: null`.
4. `line_separators_are_escaped` — a `UserMessage` whose text contains U+2028 and U+2029
   produces an output line containing the literal ` `/` ` escapes and no raw code
   point; it still parses back to an equal frame.
5. `eof_ends_the_loop_cleanly` — closing input returns `Ok(())`.
6. `output_is_flushed_per_message` — a message is fully written before the next read (assert
   by reading the sink after one exchange).

### Acceptance criteria

- `transport.rs` contains no `SessionStore`, no `EventLog`, and no `Request` matching — if it
  does, logic has leaked out of Task 6. It may construct `-32700`/`-32600`/`-32601` envelope
  errors, and nothing else.
- **`log/export` writes a client-supplied path, and `serve_stdio` is what makes that
  acceptable.** Add a comment on `serve_stdio` recording the coupling: the writable-path
  request is safe only because the transport is a local pipe to a process the operator started
  (design.md 1.3, author-only). If a future transport listens on anything but a unix socket
  with filesystem permissions, `log/export` must become a streamed response first — spec §10
  Q7. This is a documented precondition of the transport, not of the export method.
- Test 4 present (the U+2028 escape, spec §10 Q6).
- `cargo test -p hephaestus-server` green; `python3 scripts/check_boundaries.py` green.

---

## After Task 7

Not part of this plan:

- `cli`: the REPL client, built against protocol v0. It can create, browse, subscribe, project,
  and export today — everything except running a turn.
- `core`: the loop. Adds `hephaestus-core` back to `crates/server/Cargo.toml`, moves the four
  seam capabilities from `not_yet_served` to `served`, and fills the approval registry.
- Replay runner (design.md 3.10): reads the `metrics` view and re-runs a logged session against
  a modified config.
(The `EventRow` DDL doc-comment correction, previously parked here, is folded into the
final fix batch.)
