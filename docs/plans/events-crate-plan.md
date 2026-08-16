# Implementation Plan — `hephaestus-events`

Executable by implementer subagents working test-first. Six tasks in dependency order; each is
self-contained given the Global Constraints below plus that task's own text.

Spec: [docs/design/events-crate.md](../design/events-crate.md). Parent decisions:
[docs/design.md](../design.md). Hard rules: [AGENTS.md](../../AGENTS.md).

---

## Global Constraints

**Binding rules. They apply to every task. Violating one is a defect even if the tests pass.**

### From AGENTS.md and docs/design.md

1. **Closed-surface invariant.** Only the closed set of event types in `crates/events` may
   modify the model-visible surface. That set has **exactly five** members
   (`Preamble`, `UserMessage`, `AssistantMessage`, `ToolResult`, `Shadow`). Do not add a sixth.
   If a task seems to require one, stop and report rather than adding it.
2. **Crate boundaries.** `crates/events` has **zero internal dependencies** and must keep them.
   Its only external deps are `serde` (with `derive`) and `serde_json`, both already in
   `crates/events/Cargo.toml` via `workspace = true`. **Do not add any dependency** — not
   `uuid`, not `chrono`, not `thiserror`, not `time`. `python3 scripts/check_boundaries.py`
   must pass after every task.
3. **Cache-prefix stability.** Nothing may mutate the system prompt or rewrite history after
   session start. Concretely: `Preamble` may be appended at most once per log, and no
   `SurfaceRange` may ever contain `SurfaceKey::Preamble`.
4. **No unexplained magic numbers.** `events` holds **no** retry budget, backoff base, or
   timeout — those live in `core` with incident comments. Numeric values in `events` are either
   data supplied by a caller or structural (e.g. enum discriminants).
5. **Deferred capabilities.** Subagent *behavior* is deferred. Task 3 adds the `parent` /
   `ChildSpawned` / `ChildSettled` **vocabulary** only — no logic, no helpers beyond
   serde round-trips.

### From the events spec

6. **No clock, no RNG, no I/O of session state.** `events` never calls `SystemTime::now()`,
   never generates an id, never opens a file. Timestamps and ids are function arguments. The
   JSONL codec (Task 6) takes a caller-supplied `Read`/`Write`.
7. **No `HashMap` / `HashSet` in any type that derives `Serialize`.** Use `Vec` or `BTreeMap`
   so serialization is byte-deterministic. Internal, non-serialized indexes inside `EventLog`
   may use `BTreeMap`/`BTreeSet` (not the hash variants — determinism in debug output matters).
8. **No wildcard match arms on `SurfaceEvent`.** Every `match` over it in this crate is
   exhaustive with no `_` arm, so adding a variant is a compile error.
9. **Surface coordinates are derived, never stored** — except on `Shadow`, where the
   operation is the payload. `SurfaceEvent::op()` computes the coordinate from typed fields.
10. **`ModelContext` has no public constructor and no `Deserialize` impl.** The only function
    returning one is `project()`. Do not add `pub fn new`, `Default`, or a builder, and do not
    make its fields `pub`.
11. **No provider, tool, policy, or storage knowledge.** Tool arguments and schemas are
    `serde_json::Value`; tool names, model names, and digests are `String`.

### Engineering conventions

12. **Test-first.** Write the failing test, watch it fail, then implement. Tests live inline as
    `#[cfg(test)] mod tests` in the module under test, except the worked-example tests in
    Task 5, which go in `crates/events/tests/`.
13. **Crate-level lints.** `crates/events/src/lib.rs` starts with
    `#![forbid(unsafe_code)] #![deny(missing_docs)]`. Every public item needs a doc comment;
    for event variants, the comment says *why the event exists*, not what its fields are named.
14. **Rust edition 2024** (workspace-set). `cargo fmt` default style.
15. **Every task ends green on both:**
    ```bash
    cargo test -p hephaestus-events
    python3 scripts/check_boundaries.py
    ```
16. **Do not implement anything outside the task's listed files.** If a task needs a type from
    a later task, it is a plan bug — report it instead of inventing the type.
17. **Value-internal invariants live in the type; log-relative invariants live in `append`.**
    A type whose *own* fields can be mutually inconsistent (today: only `SurfaceRange`, where
    `from > through` is nonsense) gets private fields, a fallible constructor, and a
    hand-written `Deserialize` routing through it — otherwise a struct literal in another
    crate or a corrupt jsonl line bypasses the check. An invariant that relates an event to the
    rest of the log (a result's call must exist, slots must be dense) belongs in
    `EventLog::append` instead, and gets the import path for free because `read_jsonl` funnels
    through `append_event`. **Do not add a validating `Deserialize` to a type that has no
    value-internal invariant** — see docs/design/events-crate.md §2.2.

### Serde conventions (identical in every task)

- Newtype wrappers: `#[serde(transparent)]`.
- Fieldless and struct enums: `#[serde(rename_all = "snake_case")]`.
- Enums whose variants are alternatives of the *same* concept and need a discriminant on the
  wire: internally tagged with an explicit tag name — `#[serde(tag = "type", ...)]` for
  `SurfaceEvent`, `JournalEvent`, `ContentBlock`, `Delta`; `#[serde(tag = "status", ...)]` for
  `ToolOutcome`; `#[serde(tag = "as", ...)]` for `ShadowReplacement`; `#[serde(tag = "cause",
  ...)]` for `ShadowCause`; `#[serde(tag = "source", ...)]` for `ErrorSource`;
  `#[serde(tag = "metric", ...)]` for `MetricSample`.
- `EventBody` is **externally** tagged (serde default) so the JSON reads
  `{"surface": {...}}` / `{"journal": {...}}`.
- `Event` carries `#[serde(deny_unknown_fields)]`.
- `Deserialize` is derived on every type **except `SurfaceRange`**, per constraint 17.

---

## Task 1: Identifiers and the surface coordinate system

**Files:** `crates/events/src/ids.rs` (new), `crates/events/src/surface_key.rs` (new),
`crates/events/src/lib.rs` (edit: lints, `mod` declarations, re-exports).

### Goal

The coordinate system everything else is expressed in. `SurfaceKey`'s derived `Ord` is what
makes the projection deterministic under overlapped tool execution, and `SurfaceRange`'s
whole-step shape is what makes an illegal compaction cut unrepresentable.

### `crates/events/src/ids.rs`

```rust
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

impl Seq {
    pub const ZERO: Seq = Seq(0);
    pub fn next(self) -> Seq;   // Seq(self.0 + 1)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(pub u64);   // ms since Unix epoch, SUPPLIED by the caller

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallId(String);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SteerItemId(String);

// Each of the three string newtypes gets exactly this surface, and nothing more:
impl SessionId {
    pub fn new(id: impl Into<String>) -> Self;
    pub fn as_str(&self) -> &str;
}
// ...identical for ToolCallId and SteerItemId.

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnId(pub u32);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct StepId {
    pub turn: TurnId,
    pub step: u32,
}

impl StepId {
    pub fn new(turn: u32, step: u32) -> Self;
}
```

Do **not** implement `Display`, `From<String>`, or `Deref` on the newtypes — the point is that
they are opaque and not accidentally interchangeable with `String`.

### `crates/events/src/surface_key.rs`

```rust
/// Ordering band within a step. Derived `Ord` follows declaration order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane { Prelude, Assistant, Results }

impl Lane {
    /// Stable numeric form for the SQLite `lane` column: Prelude=0, Assistant=1, Results=2.
    pub fn as_u8(self) -> u8;
    pub fn from_u8(v: u8) -> Option<Lane>;
}

/// Total order over the model-visible surface.
/// Derived `Ord`: `Preamble` < every `Node`; `Node`s compare by `(step, lane, slot)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKey {
    Preamble,
    Node { step: StepId, lane: Lane, slot: u16 },
}

impl SurfaceKey {
    pub fn node(step: StepId, lane: Lane, slot: u16) -> Self;
    pub fn step(&self) -> Option<StepId>;
    pub fn lane(&self) -> Option<Lane>;
    pub fn slot(&self) -> Option<u16>;
}

/// An inclusive range of WHOLE STEPS — the only shape a compaction cut can take.
///
/// FIELDS ARE PRIVATE and `Deserialize` is HAND-WRITTEN. `new()` must be the only way this
/// type comes into existence: an inverted range (`from > through`) makes `contains()` always
/// false, i.e. a compaction cut that silently shadows nothing. Derived `Deserialize` or `pub`
/// fields would each reopen that hole. See Global Constraint 17.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct SurfaceRange { from: StepId, through: StepId }

impl SurfaceRange {
    /// THE ONLY CONSTRUCTOR. Returns `None` if `from > through`.
    pub fn new(from: StepId, through: StepId) -> Option<Self>;
    /// First step, inclusive. Wire field name stays `from`.
    pub fn first_step(&self) -> StepId;
    /// Last step, inclusive. Wire field name stays `through`.
    pub fn last_step(&self) -> StepId;
    /// Always `false` for `SurfaceKey::Preamble` — the cache prefix is unshadowable.
    pub fn contains(&self, key: &SurfaceKey) -> bool;
    pub fn overlaps(&self, other: &SurfaceRange) -> bool;
    /// `true` when `self` covers every step `other` covers.
    pub fn covers(&self, other: &SurfaceRange) -> bool;
}

// Hand-written so the wire format is unchanged (`{"from":…,"through":…}`) but every decoded
// value has passed `new()`. Do NOT derive `Deserialize` on `SurfaceRange`.
impl<'de> serde::Deserialize<'de> for SurfaceRange {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw { from: StepId, through: StepId }

        let raw = Raw::deserialize(d)?;
        SurfaceRange::new(raw.from, raw.through).ok_or_else(|| {
            serde::de::Error::custom("SurfaceRange: `from` must be <= `through`")
        })
    }
}

/// Where an event lands on the surface.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceOp {
    Append { at: SurfaceKey },
    Replace { range: SurfaceRange },
    Supersede { target: SurfaceKey },
}

impl SurfaceOp {
    /// The coordinate the resulting node occupies.
    /// `Append{at} => at`
    /// `Replace{range} => SurfaceKey::Node { step: range.first_step(), lane: Prelude, slot: 0 }`
    /// `Supersede{target} => target`
    pub fn key(&self) -> SurfaceKey;
}
```

### `crates/events/src/lib.rs`

Keep the existing module doc comment; prepend `#![forbid(unsafe_code)]` and
`#![deny(missing_docs)]`, declare `pub mod ids;` and `pub mod surface_key;`, and re-export the
public items at crate root (`pub use ids::*; pub use surface_key::*;`).

### Tests (inline, test-first)

In `ids.rs`:
1. `step_id_orders_by_turn_then_step`: `StepId::new(0,9) < StepId::new(1,0)`, and
   `StepId::new(1,0) < StepId::new(1,1)`.
2. `ids_round_trip_transparently`: `serde_json::to_string(&SessionId::new("s1")) == "\"s1\""`,
   and the value round-trips. Same for `ToolCallId`, `SteerItemId`, `Seq`, `Timestamp`, `TurnId`.
3. `seq_next_is_monotonic`: `Seq::ZERO.next() == Seq(1)`.

In `surface_key.rs`:
4. `preamble_sorts_before_every_node`: for `StepId::new(0,0)` / `Lane::Prelude` / slot 0,
   assert `SurfaceKey::Preamble < SurfaceKey::node(...)`.
5. `nodes_order_lexicographically`: build the five keys of §9.1 of the spec
   (`(0,0)/Prelude/0`, `(0,0)/Assistant/0`, `(0,0)/Results/0`, `(0,0)/Results/1`,
   `(0,1)/Prelude/0`), shuffle them into a `Vec` in a scrambled hand-written order, `sort()`,
   and assert the exact expected order.
6. `range_never_contains_preamble`: for `SurfaceRange::new(StepId::new(0,0), StepId::new(9,9))`,
   assert `!range.contains(&SurfaceKey::Preamble)`.
7. `range_contains_all_lanes_of_boundary_steps`: a range `(0,0)..=(0,2)` contains
   `(0,0)/Prelude/0`, `(0,0)/Results/7`, `(0,2)/Results/0`; does not contain `(0,3)/Prelude/0`
   or `(1,0)/Prelude/0`.
8. `range_new_rejects_inverted`: `SurfaceRange::new(StepId::new(1,0), StepId::new(0,0))`
   is `None`. Also assert `new(s, s)` for a single step is `Some` (a one-step range is legal).
9. `covers_and_overlaps`: `(0,0)..=(0,9)` covers `(0,2)..=(0,4)`; `(0,0)..=(0,3)` overlaps but
   does not cover `(0,2)..=(0,5)`.
10. `op_key_placement`: `Append{at: k}.key() == k`;
    `Replace{range: (0,2)..=(0,5)}.key() == Node{ step: (0,2), lane: Prelude, slot: 0 }`;
    `Supersede{target: k}.key() == k`. Construct the range with
    `SurfaceRange::new(..).expect("valid range")` — there is no other way to build one.
11. `range_accessors_report_the_bounds`: `new((0,2), (0,5))` has `first_step() == (0,2)` and
    `last_step() == (0,5)`.
12. `range_wire_format_is_unchanged`: `serde_json::to_string` of `new((0,2), (0,5))` equals
    `{"from":{"turn":0,"step":2},"through":{"turn":0,"step":5}}`, and that string deserializes
    back to an equal value. Privacy must not change the wire shape.
13. `deserializing_an_inverted_range_fails`: `serde_json::from_str::<SurfaceRange>(
    r#"{"from":{"turn":1,"step":0},"through":{"turn":0,"step":0}}"#)` is `Err`, and the error
    message mentions `from` and `through`. **This is the test that closes the jsonl/SQLite
    hole** — a corrupt or hand-edited row cannot smuggle in a cut that shadows nothing.
14. `deserializing_an_unknown_field_fails`: the same JSON plus `"lane":2` is `Err`
    (`deny_unknown_fields` on the private `Raw`).

### Acceptance criteria

- No dependency added to `crates/events/Cargo.toml`.
- `SurfaceRange::contains` returns `false` for `Preamble` — verified by test 6.
- `SurfaceRange` exposes no constructor or field combination that can address a sub-step
  position (there is no lane or slot anywhere in its API).
- **`SurfaceRange` has private fields and a hand-written `Deserialize`.** Grep check:
  `surface_key.rs` contains no `pub from` / `pub through`, and `SurfaceRange`'s `derive` list
  does not include `Deserialize`. Both bypass vectors — struct literal from another crate, and
  raw deserialization — are covered by tests 13 and 14.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 2: The closed surface — content, the five events, and the census

**Files:** `crates/events/src/content.rs` (new), `crates/events/src/surface.rs` (new),
`crates/events/src/lib.rs` (edit: two `mod` lines + re-exports).

**Depends on:** Task 1 (`StepId`, `ToolCallId`, `Seq`, `SurfaceKey`, `SurfaceRange`,
`SurfaceOp`, `Lane`).

**Note:** `ToolOutcome::Failed` references `ErrorClass`, which Task 3 defines. To keep this task
self-contained, **define `ErrorClass` here** in `content.rs` exactly as written below; Task 3
moves nothing and simply builds on it.

### Goal

The five — and only five — event bodies that may put bytes in front of the model, with their
surface coordinates *derived* from typed identity so nothing can be misplaced, plus the census
test that makes adding a sixth a deliberate, failing-test act.

### `crates/events/src/content.rs`

```rust
/// Provider-neutral content. `providers` translates these into wire format; `events` never
/// knows about Anthropic or OpenAI block shapes.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    Thinking { text: String, signature: Option<String> },
}

impl ContentBlock {
    pub fn text(s: impl Into<String>) -> Self;
}

/// The frozen system prompt (docs/design.md 2.7). Opaque string; assembly lives in `core`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SystemPrompt(pub String);

/// One tool exactly as advertised to the provider. `input_schema` is opaque JSON: `events`
/// must not interpret it, and must not depend on `hephaestus-tools`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolSchemaSnapshot {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// Central error classification (docs/design.md 4.3). Budgets and backoff live in `core`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    RateLimit, Overloaded, Timeout, Transport, Auth,
    ContextOverflow, ProviderRefusal, InvalidRequest,
    ToolFailure, SandboxDenied, ApprovalDenied, Internal,
}
```

### `crates/events/src/surface.rs`

```rust
/// THE CLOSED SET. Adding a variant extends what the model can see and requires updating
/// `NAMES`, `VARIANTS`, `kind()`, `op()`, the census test, and docs/design/events-crate.md §3.1
/// in the same change. Deliberately NOT `#[non_exhaustive]`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SurfaceEvent {
    Preamble(Preamble),
    UserMessage(UserMessage),
    AssistantMessage(AssistantMessage),
    ToolResult(ToolResult),
    Shadow(Shadow),
}

impl SurfaceEvent {
    pub const VARIANTS: usize = 5;
    pub const NAMES: [&'static str; Self::VARIANTS] =
        ["preamble", "user_message", "assistant_message", "tool_result", "shadow"];

    /// Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str;

    /// Derived surface placement. Only `Shadow` reads a stored op.
    ///   Preamble         -> Append { at: SurfaceKey::Preamble }
    ///   UserMessage      -> Append { at: Node { step, Lane::Prelude,   slot } }
    ///   AssistantMessage -> Append { at: Node { step, Lane::Assistant, slot: 0 } }
    ///   ToolResult       -> Append { at: Node { step, Lane::Results,   slot } }
    ///   Shadow           -> the shadow's own op
    pub fn op(&self) -> SurfaceOp;

    /// `None` for `Preamble`; for `Shadow`, the `from` step of a `Replace` or the target's step.
    pub fn step(&self) -> Option<StepId>;
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Preamble {
    pub system_prompt: SystemPrompt,
    pub tools: Vec<ToolSchemaSnapshot>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct UserMessage {
    pub step: StepId,
    pub slot: u16,
    pub origin: UserOrigin,
    pub content: Vec<ContentBlock>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserOrigin { Human, Steer, FollowUp, ProjectInstructions, Synthetic }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub step: StepId,
    pub content: Vec<ContentBlock>,
    /// Model order; defines this step's `Results` slots. Invariant: `calls[i].slot == i as u16`.
    pub calls: Vec<ToolCallRef>,
    pub stop_reason: StopReason,
    /// Exactly which `StreamDelta` events assembled this message. May be empty.
    pub source_deltas: Vec<Seq>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolCallRef {
    pub id: ToolCallId,
    pub slot: u16,
    pub name: String,
    pub args: serde_json::Value,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason { EndTurn, ToolUse, MaxTokens, StopSequence, Refusal, Aborted, Error }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub call: ToolCallId,
    pub step: StepId,
    pub slot: u16,
    pub outcome: ToolOutcome,
}

impl ToolResult {
    /// `true` for `Failed` and `Synthetic` — what the provider renders as an error result.
    pub fn is_error(&self) -> bool;
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    Ok { content: Vec<ContentBlock> },
    Failed { class: ErrorClass, message: String },
    /// The tool never ran. Exists so a skipped call still has a paired result
    /// (docs/design.md 2.4).
    Synthetic { reason: SyntheticReason, message: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticReason { SteeredAway, Aborted, Denied, ApprovalTimeout, TruncatedBatch }
// TruncatedBatch is added in Task 10; Tasks 2-6 may omit it.

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Shadow {
    pub op: ShadowOp,
    pub replacement: ShadowReplacement,
    pub cause: ShadowCause,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowOp {
    Replace { range: SurfaceRange },
    Supersede { target: SurfaceKey },
}

impl ShadowOp {
    /// Widening conversion to the general op.
    pub fn as_surface_op(&self) -> SurfaceOp;
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum ShadowReplacement {
    User { content: Vec<ContentBlock> },
    /// Required when superseding a `Lane::Results` slot, so eviction cannot break pairing.
    /// Carries NEITHER a call id NOR an error flag: which call it answers and whether that
    /// call failed are facts about the superseded `ToolResult`, and the projection inherits
    /// both from it (Task 5 step 5). Adding either field back re-creates two sources of truth
    /// for one fact — the exact defect that let a supersede emit a `tool_result` whose id
    /// matched no `tool_use`.
    ToolResult { content: Vec<ContentBlock> },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum ShadowCause {
    Pruning { nodes_pruned: u32 },
    Summary { model: String, tokens_before: u64, tokens_after: u64 },
    OversizedOutput { path: String, bytes: u64, tokens: u64 },
}
```

Do **not** add a `sealed::SurfacePayload` marker trait. An earlier draft mandated one, but
nothing in the crate is generic over it, so it constrained nothing and was deleted — a guard
that guards nothing spends an auditor's trust. The closed set is enforced by the census test,
the absence of wildcard arms, and derived coordinates (spec §3.2).

### Tests (inline, test-first)

In `surface.rs`:
1. `surface_set_is_closed` — the census. Assert
   `SurfaceEvent::NAMES == ["preamble","user_message","assistant_message","tool_result","shadow"]`
   and `SurfaceEvent::VARIANTS == 5`. The test must also contain an exhaustive
   `match` over a `&SurfaceEvent` binding all five variants with no `_` arm, so a
   sixth variant breaks this test at compile time rather than leaving the consts
   silently stale (review finding: consts alone stay green when a variant is added).
   Add a comment above it:
   *"Changing this test means changing what the model can see. Update
   docs/design/events-crate.md §3.1 in the same commit."*
2. `kind_matches_names` — build one value of each variant, collect `kind()`, assert the result
   equals `SurfaceEvent::NAMES` in order.
3. `preamble_lands_on_the_preamble_key` — `op()` of a `Preamble` is
   `Append { at: SurfaceKey::Preamble }`.
4. `tool_result_lands_in_its_slot` — a `ToolResult` at `step (0,0)`, `slot 1` has
   `op().key() == Node { step: (0,0), lane: Results, slot: 1 }`.
5. `assistant_always_takes_slot_zero` — two different `AssistantMessage`s in the same step both
   produce `Node { .., Assistant, 0 }` (there is only ever one per step).
6. `user_message_lands_in_the_prelude` — slot 2 → `Node { .., Prelude, 2 }`.
7. `shadow_op_is_the_payload` — a `Shadow` with `Replace { range: (0,0)..=(0,3) }` has
   `op() == SurfaceOp::Replace { range }` and `op().key() == Node{(0,0), Prelude, 0}`;
   a `Shadow` with `Supersede { target }` has `op().key() == target`.
8. `every_variant_round_trips` — serialize each of the five to JSON and back, assert equality,
   and assert the JSON contains the expected `"type"` discriminant. Include at least:
   - a `Preamble` with two `ToolSchemaSnapshot`s whose `input_schema` is
     `serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}})`;
   - an `AssistantMessage` with two `ToolCallRef`s and `source_deltas: vec![Seq(7), Seq(8)]`;
   - a `ToolResult` for each of the three `ToolOutcome` variants;
   - a `Shadow` for each of the three `ShadowCause` variants.
9. `tool_outcome_error_flag` — `is_error()` is `false` for `Ok`, `true` for `Failed` and
   `Synthetic`.
10. `assistant_message_json_shape` — assert one full expected JSON string for a small
    `AssistantMessage`, so accidental renames of wire field names fail loudly.

### Acceptance criteria

- Exactly five variants; no `_` arm in `kind()`, `op()`, or `step()`.
- `op()` reads no stored coordinate except from `Shadow`. Grep check: `surface.rs` contains no
  field named `op` outside `Shadow`.
- `content.rs` imports nothing from `hephaestus-*`.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 3: Journal events — lifecycle, stream, tools, steering, errors, metrics

**Files:** `crates/events/src/error.rs` (new), `crates/events/src/metrics.rs` (new),
`crates/events/src/journal.rs` (new). Plus `mod`/re-export lines in `lib.rs`.

**Depends on:** Tasks 1–2 (`Seq`, `StepId`, `TurnId`, `SessionId`, `ToolCallId`, `SteerItemId`,
`SurfaceRange`, `ContentBlock`, `StopReason`, `SyntheticReason`, `ErrorClass`).

May be implemented in parallel with Task 2 only if `ErrorClass` already exists; otherwise
sequence it after.

### Goal

Everything the harness observes, decides, measures, and fails at — all log-only, none of it
model-visible. This is where the error taxonomy (design.md 4.3) and cache-break instrumentation
(design.md 2.7 / 3.10) become durable data.

### `crates/events/src/error.rs`

```rust
/// The five recoveries named in docs/design.md 4.3.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recovery { Retry, Rotate, FallBack, Compress, Abort }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct HarnessError {
    pub class: ErrorClass,
    /// What the harness DID. Recorded here; chosen by `core`'s policy.
    pub recovery: Recovery,
    pub message: String,
    /// Provider-supplied `retry-after`, verbatim. Data, never a tuned constant.
    pub retry_after_ms: Option<u64>,
    pub source: ErrorSource,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case")]
pub enum ErrorSource {
    Provider { name: String, status: Option<u16> },
    Tool { name: String, call: ToolCallId },
    /// `label` is the sandbox honesty label (docs/design.md 2.6), e.g. "full" / "partial".
    Sandbox { label: String },
    Harness,
}
```

**Do not** add `ErrorClass::default_recovery()`, a retry-budget table, or `impl
std::error::Error`. Mapping class → recovery is `core`'s policy; this crate records the outcome.

### `crates/events/src/metrics.rs`

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "metric", rename_all = "snake_case")]
pub enum MetricSample {
    Tokens { model: String, input: u64, output: u64, cache_read: u64, cache_write: u64 },
    /// Cache-break instrumentation required by docs/design.md 2.7.
    CachePrefix { hit: bool, prefix_digest: String, break_reason: Option<CacheBreakReason> },
    Latency { phase: LatencyPhase, ms: u64 },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheBreakReason {
    FirstRequest,
    SystemPromptChanged,
    ToolCatalogChanged,
    /// A `Shadow` rewrote history behind the cache point — compaction's real cost.
    HistoryRewritten,
    ModelChanged,
    ParamsChanged,
    TtlExpired,
    TransportRetry,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatencyPhase { TimeToFirstToken, Request, ToolExecution, TurnTotal }
```

Do **not** add a tool-count metric: it is derivable from `ToolCallDispatched` events, and
docs/design.md 1.7 requires additions to earn their place.

### `crates/events/src/journal.rs`

```rust
/// Log-only events. Never model-visible; `project()` ignores every one of them.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JournalEvent {
    SessionStarted {
        cwd: String,
        model: String,
        /// Child-session link (docs/design.md 2.9). Vocabulary only — subagents are deferred.
        parent: Option<ParentLink>,
        forked_from: Option<ParentLink>,
    },
    SessionEnded { reason: SessionEndReason },

    TurnStarted { turn: TurnId, trigger: TurnTrigger },
    TurnEnded { turn: TurnId, reason: TurnEndReason },
    StepStarted { step: StepId },
    StepEnded { step: StepId },

    RequestStarted { step: StepId, model: String, prefix_digest: String, params_digest: String },
    RequestFinished { step: StepId, stop_reason: StopReason },
    RequestFailed { step: StepId, error: HarnessError },
    StreamDelta { step: StepId, block: u32, delta: Delta },

    ToolCallDispatched {
        call: ToolCallId, step: StepId, slot: u16, name: String, args: serde_json::Value,
    },
    /// MUST be followed by a synthetic `ToolResult` for the same call (docs/design.md 2.4).
    ToolCallSkipped { call: ToolCallId, step: StepId, slot: u16, reason: SyntheticReason },
    /// Live UI progress. Never model content.
    ToolProgress { call: ToolCallId, message: String },
    ToolCallFinished { call: ToolCallId, duration_ms: u64 },

    ApprovalRequested { call: ToolCallId, summary: String, policy: String },
    ApprovalDecided { call: ToolCallId, decision: ApprovalDecision },

    SteeringEnqueued {
        item: SteerItemId,
        channel: SteerChannel,
        drain: DrainMode,
        /// Held durably so a crash between enqueue and drain cannot lose operator input.
        content: Vec<ContentBlock>,
    },
    /// `into` is the `Seq` of the `UserMessage` surface event this item became.
    SteeringDrained { item: SteerItemId, into: Seq },
    SteeringDropped { item: SteerItemId, reason: String },

    ErrorOccurred { error: HarnessError },
    RetryScheduled { attempt: u32, delay_ms: u64, error: HarnessError },
    RecoveryApplied { recovery: Recovery, detail: String },

    CompactionStarted { range: SurfaceRange, strategy: CompactionStrategy },
    CompactionCompleted { shadow: Seq },
    /// Audit-before-accept: a summary was produced and rejected; history stays intact.
    CompactionRejected { reason: String },

    Metric { sample: MetricSample },

    ChildSpawned { child: SessionId, call: ToolCallId },
    ChildSettled { child: SessionId, outcome: ChildOutcome },
}

impl JournalEvent {
    /// Stable string for the SQLite `kind` column. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str;   // e.g. "session_started", "stream_delta"
    pub fn turn(&self) -> Option<TurnId>;
    pub fn step(&self) -> Option<StepId>;
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ParentLink { pub session: SessionId, pub at: Seq }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    Text { text: String },
    Thinking { text: String },
    ToolArgs { call: ToolCallId, json_fragment: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnTrigger { UserInput, FollowUp, Resume, Replay }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnEndReason {
    Completed, Aborted, Error, MaxSteps,
    /// Appended by crash recovery only. No loop path emits it, so its presence in a log
    /// unambiguously means the process died mid-turn.
    Interrupted,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionEndReason { Closed, Aborted, Error }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision { AllowOnce, AllowAlways, Deny, Cancelled, TimedOut }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerChannel { Steer, FollowUp }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrainMode { All, OneAtATime }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategy { Prune, Summarize }

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChildOutcome { Completed, Failed, Aborted }
```

### Tests (inline, test-first)

In `journal.rs`:
1. `every_journal_variant_round_trips` — construct one value of **every** variant (all 28),
   push them into a `Vec<JournalEvent>`, serialize the vec, deserialize, assert equality. This
   is the guard against a variant that cannot be encoded.
2. `kinds_are_unique_and_snake_case` — collect `kind()` for the same vec; assert every string is
   distinct, non-empty, and matches `^[a-z][a-z0-9_]*$` (hand-rolled char check; no regex crate).
3. `step_and_turn_accessors` — `StepStarted{ step:(1,2) }.step() == Some(StepId::new(1,2))` and
   `.turn() == Some(TurnId(1))`; `Metric{..}.step() == None`.
4. `stream_delta_json_shape` — assert the exact JSON for
   `StreamDelta { step:(0,0), block:0, delta: Delta::ToolArgs { call, json_fragment: "{\"pa" } }`,
   including that a partial-JSON fragment survives escaping intact.
5. `harness_error_round_trip` — a `HarnessError { class: RateLimit, recovery: Retry,
   retry_after_ms: Some(30_000), source: Provider { name:"anthropic", status: Some(429) } }`
   round-trips, and its JSON contains `"source":"provider"`.
6. `interrupted_is_reachable_only_as_data` — assert `TurnEndReason::Interrupted` serializes as
   `"interrupted"`. (Documents the crash-recovery contract; the behavior lives in `server`.)
7. `metric_variants_round_trip` — all three `MetricSample` variants, including
   `CachePrefix { hit:false, break_reason: Some(HistoryRewritten) }`.
8. `no_numeric_policy_constants` — a source-level assertion is not possible; instead assert in a
   doc comment and verify by review that `error.rs` and `metrics.rs` declare no `const` items.

### Acceptance criteria

- 28 `JournalEvent` variants, each with a doc comment saying why it exists.
- `error.rs` declares no `const`, no default-recovery mapping, no `impl Error`.
- No `HashMap`/`HashSet` anywhere.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 4: The envelope and the append-only log

**Files:** `crates/events/src/event.rs` (new), `crates/events/src/log.rs` (new). Plus
`mod`/re-export lines in `lib.rs`.

**Depends on:** Tasks 1–3.

### Goal

`EventLog` is where the invariants stop being documentation. It mints every `Seq` (so no caller
can choose one) and rejects the structurally illegal appends listed below *before* the event can
become durable.

### `crates/events/src/event.rs`

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: Seq,
    pub session: SessionId,
    pub at: Timestamp,
    pub body: EventBody,
}

/// Externally tagged on purpose: a human reading a jsonl export sees at a glance which lines
/// touched the model.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventBody {
    Surface(SurfaceEvent),
    Journal(JournalEvent),
}

impl EventBody {
    pub fn kind(&self) -> &'static str;   // delegates to the inner enum
    pub fn is_surface(&self) -> bool;
    pub fn as_surface(&self) -> Option<&SurfaceEvent>;
    pub fn as_journal(&self) -> Option<&JournalEvent>;
    pub fn turn(&self) -> Option<TurnId>;
    pub fn step(&self) -> Option<StepId>;
}

impl Event {
    pub fn kind(&self) -> &'static str;
    pub fn is_surface(&self) -> bool;
    pub fn surface(&self) -> Option<&SurfaceEvent>;
    pub fn turn(&self) -> Option<TurnId>;
    pub fn step(&self) -> Option<StepId>;
}
```

`SurfaceEvent::turn()` is derived from `step().map(|s| s.turn)`.

### `crates/events/src/log.rs`

```rust
/// In-memory materialization of one session's log plus the indexes needed to reject illegal
/// appends. `server` persists it; `events` never touches a disk.
#[derive(Clone, Debug)]
pub struct EventLog {
    // private:
    //   session: SessionId,
    //   events: Vec<Event>,
    //   next_seq: Seq,
    //   occupied: BTreeMap<SurfaceKey, Seq>,   // Append placements
    //   superseded: BTreeSet<SurfaceKey>,
    //   shadow_ranges: Vec<SurfaceRange>,
    //   open_calls: BTreeSet<ToolCallId>,      // dispatched or skipped, no result yet
    //   answered_calls: BTreeSet<ToolCallId>,
    //   has_preamble: bool,
}

impl EventLog {
    pub fn new(session: SessionId) -> Self;

    /// Mints the next `Seq` and appends. THE ONLY MUTATOR for live writes.
    pub fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, AppendError>;

    /// Replay/load path: `event.seq` must equal `self.next_seq()` and `event.session` must
    /// match. Runs the same invariant checks as `append`.
    pub fn append_event(&mut self, event: Event) -> Result<(), AppendError>;

    pub fn session(&self) -> &SessionId;
    pub fn events(&self) -> &[Event];
    pub fn surface_events(&self) -> impl Iterator<Item = (Seq, &SurfaceEvent)> + '_;
    pub fn next_seq(&self) -> Seq;
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}

#[derive(Clone, PartialEq, Debug)]
pub enum AppendError {
    PreambleAlreadyPresent,
    /// Any surface event other than `Preamble` appended before the preamble exists.
    PreambleMissing,
    KeyOccupied { key: SurfaceKey, held_by: Seq },
    /// `ToolResult` for a call with no `ToolCallDispatched` / `ToolCallSkipped`.
    UnknownCall { call: ToolCallId },
    DuplicateResult { call: ToolCallId },
    /// A `ToolResult` landing at a different coordinate than its dispatch declared. Without
    /// this, a `Replace` legally covers the *claimed* step while the call was dispatched
    /// elsewhere, and the pending result then hits `AppendIntoShadowedRange` forever —
    /// a second route to the unanswerable-call state check 6c exists to prevent.
    ResultCoordinateMismatch { call: ToolCallId, expected: SurfaceKey, found: SurfaceKey },
    /// `AssistantMessage` where `calls[i].slot != i as u16`.
    SlotNotDense { index: usize, slot: u16 },
    /// A shadow naming a key or range with no events yet.
    ShadowTargetMissing { key: SurfaceKey },
    /// `Supersede { target: SurfaceKey::Preamble }`. `Replace` cannot express this (a
    /// `SurfaceRange` never contains `Preamble`), but `Supersede` takes any `SurfaceKey`, so
    /// this is the ONLY thing standing between the log and a rewritten system prompt —
    /// Global Constraint 3 and docs/design.md 2.7.
    PreambleUnshadowable,
    AlreadySuperseded { key: SurfaceKey },
    /// A `Replace` whose range is already fully covered by an existing shadow.
    RangeAlreadyShadowed { range: SurfaceRange },
    /// A non-`Shadow` surface event whose key falls inside an existing `Replace` range. Such a
    /// node has a HIGHER `Seq` than the shadow, so the projection's "higher seq wins" rule
    /// correctly declines to hide it — it would surface next to the summary, a visible tool
    /// result whose call was compacted away. `Shadow` events are EXEMPT: a widening compaction
    /// legitimately lands inside the earlier range.
    AppendIntoShadowedRange { key: SurfaceKey, shadowed_by: Seq },
    /// Superseding a `Lane::Results` node with a non-`ToolResult` replacement, or superseding
    /// a non-`Results` node with a `ToolResult` replacement.
    /// A `Replace` whose range contains a dispatched-but-unanswered call. The pending
    /// `ToolResult`'s key is inside the range, so `AppendIntoShadowedRange` would reject it and
    /// the call would sit in `open_calls` forever — a log that can never satisfy `validate()`.
    ReplaceAcrossOpenCall { range: SurfaceRange, call: ToolCallId },
    /// The replacement's role does not match what it replaces. ONE rule, BOTH shadow ops:
    /// superseding a `Results` slot requires `ShadowReplacement::ToolResult`; everything else
    /// — superseding a non-`Results` node, and *every* `Replace` — requires `User`.
    ReplacementRoleMismatch { key: SurfaceKey },
    SeqOutOfOrder { expected: Seq, found: Seq },
    WrongSession,
}

impl std::fmt::Display for AppendError { /* one line per variant, names the invariant */ }
```

Check order inside `append` (fail on the first violation):

1. `Preamble` → reject if `has_preamble`; else set it.
2. Any other surface event → reject `PreambleMissing` if `!has_preamble`.
3. `AssistantMessage` → `calls[i].slot == i as u16` for all `i`, else `SlotNotDense`.
4. `ToolResult` → **check `answered_calls` FIRST** (`DuplicateResult`), *then* `open_calls`
   (`UnknownCall`), *then* the coordinate: the `(StepId, u16)` recorded for this call at
   dispatch must equal `(result.step, result.slot)`, else `ResultCoordinateMismatch { call,
   expected, found }` with both as `SurfaceKey::Node { step, lane: Results, slot }`. **This
   makes check 6c total**: 6c only guards the range against the *dispatch* step, so a result
   free to claim a different step could still strand itself behind
   `AppendIntoShadowedRange`. It also requires `open_calls` to store the slot alongside the
   step — `BTreeMap<ToolCallId, (StepId, u16)>`. Order matters and is not interchangeable: a successful append moves the
   call out of `open_calls` into `answered_calls`, so a second result for the same call is
   absent from `open_calls` and the reversed order would report `UnknownCall` — technically
   true but actively misleading, and it would fail test 6. On success move the call from
   `open_calls` to `answered_calls`.
5. `Shadow::Supersede { target }` → in this order:
   a. `target` must not be `SurfaceKey::Preamble` (`PreambleUnshadowable`). **This check is
      load-bearing and has no structural backstop.** `Replace` cannot name the preamble because
      `SurfaceRange::contains` is false for it, but `Supersede` takes a bare `SurfaceKey`, and
      every later check passes for a preamble target: `occupied` *does* contain it, `superseded`
      is empty, and `target.lane()` is `None` so the role check compares `false != false` and
      lets a `ShadowReplacement::User` through. Without this branch the log can rewrite the
      frozen system prompt — Global Constraint 3, docs/design.md 2.7.
   b. `occupied` must contain `target` (`ShadowTargetMissing`).
   c. `superseded` must not contain `target` (`AlreadySuperseded`).
   d. Replacement role must match `target.lane()` (`ReplacementRoleMismatch`), in **both**
      directions: `Results` ⟺ `ShadowReplacement::ToolResult`. A `Results` target with a
      `User` replacement is an error, and so is a non-`Results` target with a `ToolResult`
      replacement.
6. `Shadow::Replace { range }` → in this order:
   a. Replacement must be `ShadowReplacement::User` (`ReplacementRoleMismatch { key:
      op().key() }`). A compaction summary is prose; a `ToolResult` replacement here would
      place a tool-result node at the range head with no preceding tool call — a pairing
      violation (spec §6.1) — and there is no single target to inherit `is_error` from. The
      role rule is therefore uniform across both shadow ops: `Results`-slot supersede ⟺
      `ToolResult`, everything else ⟺ `User`.
   b. At least one key in `occupied` must be inside `range`
      (`ShadowTargetMissing { key: SurfaceKey::Node { step: range.first_step(), lane: Prelude,
      slot: 0 } }`).
   c. No key in `range` may belong to a dispatched-but-unanswered call
      (`ReplaceAcrossOpenCall { range, call }`). **This closes a state hole opened by check
      7b**: the pending `ToolResult`'s key lies inside the range, so 7b would reject it and the
      call would stay in `open_calls` forever, in a log that can never satisfy `validate()`'s
      `UnansweredCall` rule. Cutting across an open call is always a `core` bug — pi, openclaw,
      and dsh all snap the cut to keep call/result pairing balanced — so fail at the illegal
      cut rather than stranding the call.
      **This requires `open_calls` to carry each call's coordinate**; widen it from
      `BTreeSet<ToolCallId>` to `BTreeMap<ToolCallId, (StepId, u16)>`, populated from
      `ToolCallDispatched`/`ToolCallSkipped` (both carry `step` and `slot`). Check 4 uses the
      same map.
   d. No existing shadow range may `covers(range)` (`RangeAlreadyShadowed`). Do **not** add a
      well-formedness check on `range` itself: `SurfaceRange::new` is the only constructor and
      it already rejects inverted ranges, so such a branch would be unreachable (constraint 17).
7. All `Append`-op surface events → `occupied` must not already hold `op().key()`
   (`KeyOccupied`). Shadows do not take this check (a `Replace` deliberately lands on an
   already-occupied, now-shadowed key).
7b. All surface events **except `Shadow{Replace}`** → the key they occupy or target must not
   fall inside any range in `shadow_ranges` (`AppendIntoShadowedRange { key, shadowed_by }`,
   where `shadowed_by` is the `Seq` of the shadow whose range contains it). For the four
   node-producing events the checked key is `op().key()`; for `Shadow{Supersede}` it is the
   `target` — a supersede into a compacted range would orphan its preview node beside the
   summary exactly like a direct append (review finding: the exemption is `Replace`-only,
   not `Shadow`-wide). Only `Replace` is **exempt** — a widening `Replace` over
   `(0,0)..=(0,9)` legitimately places its summary at `(0,0)/Prelude/0`, inside the earlier
   `(0,0)..=(0,3)` range, and test 12 requires that to keep working.
   Why this is an append error and not a `validate()` finding: the new node's `Seq` is higher
   than the shadow's, so `project`'s "higher seq wins" rule does **not** hide it and it
   surfaces beside the summary — a visible tool result whose assistant call was compacted away.
   That is a live counterexample to the projection's pairing guarantee (spec §6.1), so it has
   to be impossible, not merely reportable. It is also always a `core` bug (compaction must
   never cut across a step with open calls), and rejecting at the write points the stack trace
   at the cause.
8. Journal `ToolCallDispatched` / `ToolCallSkipped` → insert the call into `open_calls`.

On success, push the event and increment `next_seq`. **On any error, `self` is unchanged** —
implement by validating fully before mutating any index.

### Tests (inline, test-first)

Write a small `fn log_with_preamble() -> EventLog` helper for the fixtures.

1. `append_mints_contiguous_seqs` — three appends return `Seq(0)`, `Seq(1)`, `Seq(2)`;
   `next_seq() == Seq(3)`.
2. `second_preamble_is_rejected` — `PreambleAlreadyPresent`; and `log.len()` is unchanged.
3. `surface_event_before_preamble_is_rejected` — appending a `UserMessage` to a fresh log gives
   `PreambleMissing`. Appending a `JournalEvent` to a fresh log **succeeds** (journal events
   have no preamble requirement).
4. `duplicate_surface_key_is_rejected` — two `UserMessage`s at `(0,0)/Prelude/0` →
   `KeyOccupied { held_by: Seq(..) }`.
5. `result_without_dispatch_is_rejected` — `UnknownCall`.
6. `duplicate_result_is_rejected` — dispatch, result, result → `DuplicateResult`.
6b. `result_at_the_wrong_coordinate_is_rejected` — dispatch a call at step `(0,0)` slot 0,
   then append its `ToolResult` claiming step `(0,1)` → `ResultCoordinateMismatch { call,
   expected, found }`; assert both keys. Repeat with the right step but slot 3 → same variant.
   Then the state proof, which is the point of the check: dispatch at `(0,0)`, append a
   `Replace` over `(0,5)..=(0,9)` (legal — it does not cover `(0,0)`), then a result claiming
   step `(0,7)` must be rejected by `ResultCoordinateMismatch` **and** the correct result at
   `(0,0)` must still succeed afterwards. Without this check the `(0,7)` claim is accepted,
   `AppendIntoShadowedRange` then rejects it forever, and the call is stranded.
7. `skipped_call_may_be_answered` — `ToolCallSkipped` then a `Synthetic` `ToolResult` succeeds.
   This is the steering path from docs/design/events-crate.md §9.2.
8. `non_dense_slots_are_rejected` — an `AssistantMessage` with `calls[0].slot == 1` →
   `SlotNotDense { index: 0, slot: 1 }`.
9. `supersede_requires_an_existing_target` — `ShadowTargetMissing`.
9b. `replace_requires_at_least_one_target_in_range` — the `Replace` half of the same rule,
    currently untested: on a log whose only step is `(0,0)`, a `Shadow::Replace` over
    `(5,0)..=(5,3)` → `ShadowTargetMissing { key: Node { step: (5,0), lane: Prelude, slot: 0 } }`.
    Assert the reported key, not just the variant — it is synthesized from the range head and a
    wrong `first_step()` would otherwise go unnoticed.
10. `double_supersede_is_rejected` — `AlreadySuperseded`. (This is what keeps the projection
    contest-free; see spec §5.3.)
11. `supersede_of_a_results_slot_needs_a_tool_result_replacement` — a `ShadowReplacement::User`
    superseding `(0,0)/Results/1` → `ReplacementRoleMismatch`.
11b. `supersede_of_a_non_results_node_rejects_a_tool_result_replacement` — the converse
    direction: a `ShadowReplacement::ToolResult` superseding `(0,0)/Prelude/0` →
    `ReplacementRoleMismatch`. Both directions must be covered; the role check is an equality
    between two booleans and a one-sided test passes even if one side is wired wrong.
11d. `replace_with_a_tool_result_replacement_is_rejected` — a `Shadow::Replace` over
    `(0,0)..=(0,1)` carrying `ShadowReplacement::ToolResult` → `ReplacementRoleMismatch { key }`
    where `key` is the range head. Positive control in the same test: the identical `Replace`
    with a `User` replacement succeeds. Without this the projection would emit a tool-result
    node at a range head with no preceding call.
11c. `supersede_of_the_preamble_is_rejected` — **the cache-prefix guard.** On a log holding a
    preamble plus at least one step, append
    `Shadow { op: Supersede { target: SurfaceKey::Preamble },
    replacement: ShadowReplacement::User { .. }, cause: ShadowCause::Pruning { .. } }`.
    Assert `Err(AppendError::PreambleUnshadowable)`, and assert `log.len()` and `next_seq()`
    are unchanged. Then assert the positive control still works: the same supersede against a
    real `(0,0)/Results/0` node succeeds. Without the first assertion the log can rewrite the
    frozen system prompt (Global Constraint 3, docs/design.md 2.7).
12. `replace_of_an_already_covered_range_is_rejected` — shadow `(0,0)..=(0,3)`, then
    `(0,1)..=(0,2)` → `RangeAlreadyShadowed`. But shadowing `(0,0)..=(0,9)` afterwards
    **succeeds** (widening/nesting outward is legal).
12b. `append_into_a_shadowed_range_is_rejected` — shadow `(0,0)..=(0,3)`, then append a
    `UserMessage` at `(0,2)/Prelude/1` → `AppendIntoShadowedRange { key, shadowed_by }`; assert
    the reported `shadowed_by` is the shadow's `Seq`. Then three positive controls that must
    still succeed: (i) a `UserMessage` at `(0,4)/Prelude/0` (outside the range), (ii) a
    widening `Shadow::Replace` over `(0,0)..=(0,9)` (Replace is exempt), (iii) a
    `Shadow::Supersede` of a surviving node outside the range. Without (ii) this check would
    silently break nested compaction.
12c. `replace_across_an_open_call_is_rejected` — the state-hole guard. Dispatch a call in step
    `(0,1)` and do **not** answer it; append a `Shadow::Replace` over `(0,0)..=(0,1)` →
    `ReplaceAcrossOpenCall { range, call }`, asserting the reported call id. Then two positive
    controls: (i) answering the call first, then the same `Replace`, succeeds; (ii) a `Replace`
    over `(0,0)..=(0,0)` — not covering the open call's step — succeeds while the call is still
    open. Then the state assertion that gives the test its point: after the rejection, appending
    the pending `ToolResult` still **succeeds**, proving the call was never stranded.
13. `errors_leave_the_log_untouched` — for three distinct error cases, assert `len()`,
    `next_seq()`, and `events()` are all identical before and after.
14. `append_event_requires_contiguity` — an event with `seq = next_seq() + 1` →
    `SeqOutOfOrder`; with a different `SessionId` → `WrongSession`.
15. `round_trip_through_append_event` — build a 20-event log with `append`, serialize
    `log.events()` to JSON, deserialize, replay through a fresh `EventLog::append_event`,
    assert `events()` are equal. (This is the replay-exactness property, spec §5.4.)
16. `surface_events_iterator_yields_only_surface` — a log of 10 journal + 3 surface events
    yields exactly 3, with the right `Seq`s.

### Acceptance criteria

- No public way to construct an `Event` with a caller-chosen `Seq` *and* have it accepted out of
  order: `append_event` is the only path and it enforces contiguity.
- All `EventLog` fields private; no `pub fn events_mut`, no `DerefMut`.
- Every `AppendError` variant is produced by at least one test — all **16**, including
  `PreambleUnshadowable`, `AppendIntoShadowedRange`, `ReplaceAcrossOpenCall`, and
  `ResultCoordinateMismatch`.
- No legal sequence of appends can reach a state where an open call is unanswerable. Check
  6c is the guard; test 12c is the proof.
- No path through `append` accepts a `Shadow` whose resulting node would occupy
  `SurfaceKey::Preamble`. `Replace` is covered structurally; `Supersede` by check 5a.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 5: The projection

**Files:** `crates/events/src/projection.rs` (new),
`crates/events/tests/worked_examples.rs` (new). Plus `mod`/re-export lines in `lib.rs`.

**Depends on:** Tasks 1–4.

### Goal

`project()` — the function every context experiment will later be a variant of. It must be pure,
total, deterministic, shadow-respecting, pairing-preserving, and blind to journal events.

### `crates/events/src/projection.rs`

```rust
/// The model-visible context. NO public constructor, NO `Deserialize`: the only way to obtain
/// one is `project()`. That is how the closed-surface invariant crosses crate boundaries —
/// `core`, `providers`, and `server` cannot fabricate a context that is not a projection.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelContext { /* private fields only */ }

#[derive(Clone, PartialEq, Debug)]
pub struct ContextNode { /* private fields only */ }

/// See Task 9 for the serde attributes: `#[derive(..., Serialize, Deserialize)]` plus
/// `#[serde(tag = "role", rename_all = "snake_case")]`. Task 5 may leave them off; Task 9 is
/// where the wire shape is fixed and pinned.
#[derive(Clone, PartialEq, Debug)]
pub enum NodeBody {
    User { content: Vec<ContentBlock> },
    Assistant { content: Vec<ContentBlock>, calls: Vec<ToolCallRef> },
    ToolResult { call: ToolCallId, content: Vec<ContentBlock>, is_error: bool },
}

impl ModelContext {
    pub fn system_prompt(&self) -> Option<&SystemPrompt>;
    pub fn tools(&self) -> &[ToolSchemaSnapshot];
    /// Sorted ascending by `SurfaceKey`.
    pub fn nodes(&self) -> &[ContextNode];
    /// Number of `Shadow`s that produced a surviving node. Lets a client tell tail growth from
    /// a rewrite, and lets `core` attribute a cache break to `HistoryRewritten`.
    pub fn replace_generation(&self) -> u32;
    /// Every `Seq` that contributed a visible node — provenance for the invariant test.
    pub fn sources(&self) -> impl Iterator<Item = Seq> + '_;
    pub fn is_empty(&self) -> bool;
    /// Everything the model would receive, and nothing else — `source` excluded.
    /// This is the equality the determinism theorem is stated over; see test 7.
    pub fn model_view(&self) -> ModelView<'_>;
}

/// An opaque comparison token: the model's view with the harness's bookkeeping stripped.
///
/// Private fields, NO constructor, NO accessors — it can only be compared and printed. That is
/// deliberate: it exists so the determinism theorem is statable in the API, and it must not
/// become a second way to hand content to a provider (`providers` takes `&ModelContext`).
/// Borrowing from a `ModelContext` that only `project()` can produce, with no way back, is
/// what keeps Global Constraint 10 intact.
///
/// `PartialEq` but NOT `Eq` — `ToolCallRef::args` is a `serde_json::Value`, which is not `Eq`.
/// Contents: `system_prompt`, `tools`, `replace_generation`, and per node `(key, body,
/// shadowed)`. Everything `ModelContext` exposes except `ContextNode::source`.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelView<'a> { /* private */ }

impl ContextNode {
    pub fn key(&self) -> SurfaceKey;
    pub fn source(&self) -> Seq;
    pub fn body(&self) -> &NodeBody;
    /// `true` when this node came from a `Shadow`.
    pub fn shadowed(&self) -> bool;
}

/// Pure, total, deterministic. Never panics — a malformed log projects to something
/// inspectable; structural complaints are `validate()`'s job (Task 6).
pub fn project(log: &EventLog) -> ModelContext;
```

Algorithm:

1. Collect `(Seq, &SurfaceEvent)` from `log.surface_events()`.
2. Build `shadows: Vec<(Seq, &Shadow)>`.
3. Define `covered_by_higher(key, seq) -> bool`: some shadow `(s_seq, s)` with `s_seq > seq`
   where `s.op` is `Replace{range}` with `range.contains(key)`, or `Supersede{target}` with
   `target == key`.
4. For each non-`Shadow` surface event at `(seq, ev)`:
   - `Preamble` → record `system_prompt` and `tools`; emit no node.
   - otherwise, `key = ev.op().key()`; skip if `covered_by_higher(key, seq)`; else emit a node
     with `source = seq`, `shadowed = false`, and body:
     - `UserMessage` → `NodeBody::User`
     - `AssistantMessage` → `NodeBody::Assistant { content, calls }`
     - `ToolResult` → `NodeBody::ToolResult { call, content, is_error }` where `content` is the
       outcome's content for `Ok`, and a single `ContentBlock::text(message)` for `Failed` and
       `Synthetic`.
5. For each `Shadow` at `(seq, sh)`: `key = sh.op.as_surface_op().key()`; skip if
   `covered_by_higher(key, seq)`; else emit a node with `shadowed = true` and body from
   `ShadowReplacement`:
   - `User` → `NodeBody::User`.
   - `ToolResult` → `NodeBody::ToolResult` whose **`call` AND `is_error` are both inherited
     from the superseded target event**, not taken from the replacement or hardcoded. Resolve
     `sh.op` = `Supersede { target }` to the `SurfaceEvent::ToolResult` occupying `target` and
     use its `call` and `is_error()`. The replacement carries only `content`.
     `ShadowReplacement::ToolResult` deliberately carries no error flag: eviction replaces an
     outcome's *rendering*, not the outcome, and whether the call failed is a fact about the
     call with exactly one source of truth. Hardcoding `false` makes an evicted **failed**
     `cargo build` — the most common oversized output there is — project as a success, so the
     model reads a broken build as a working one. If the target cannot be resolved (unreachable:
     `append` rejects such a shadow), default to `false` and keep `project` total.
6. Sort nodes by `key()`. `replace_generation` = **the number of `Shadow` events in the log**
   — one per rewrite, monotonic — NOT the count of surviving shadow-produced nodes. A wider
   second compaction that swallows the first summary must still bump it, or a client caching on
   the field misses a rewrite that happened (spec §6).

Do not optimize. O(n·s) with s = shadow count is fine at v1 scale; add a benchmark before
touching it.

### Tests

Unit tests inline in `projection.rs`:

1. `empty_log_projects_to_empty_context` — `nodes().is_empty()`, `system_prompt() == None`,
   `replace_generation() == 0`.
2. `journal_only_log_is_invisible` — a log with a preamble plus 15 journal events (including
   `StreamDelta`, `ToolProgress`, `Metric`, `ApprovalDecided`, `SteeringEnqueued` carrying
   operator text) projects to **zero** nodes. The steering text must not appear anywhere in the
   context. Assert by searching every node's blocks for the string.
3. `preamble_is_not_a_node` — the preamble populates `system_prompt()`/`tools()` and adds no
   node.
4. `every_source_resolves_in_the_log` — for a 30-event fixture, every `sources()` value is the
   `seq` of an event in `log.events()`.
5. `failed_and_synthetic_results_are_errors` — `NodeBody::ToolResult { is_error: true }` for
   both, with the message as the visible text.

Integration tests in `crates/events/tests/worked_examples.rs` — these are the four worked
examples from docs/design/events-crate.md §9 and are the acceptance evidence for the whole
crate. Build each log with `EventLog::append`.

6. `overlapped_tool_calls_are_shown_in_model_order` (spec §9.1) — two calls, `bash` (slot 1)
   logged *before* `read` (slot 0). Assert `nodes()` keys are exactly
   `[(0,0)/Prelude/0, (0,0)/Assistant/0, (0,0)/Results/0, (0,0)/Results/1]` and that
   `Results/0` is `read`'s result.
7. `projection_is_permutation_invariant` — the headline test. Build the §9.1 log twice: once
   with `bash`'s result appended before `read`'s, once with the order swapped (all other events
   identical, seqs renumbered accordingly). Assert
   **`assert_eq!(project(&a).model_view(), project(&b).model_view())`**. Extend to a third
   permutation that also moves the `ApprovalRequested`/`ApprovalDecided` journal pair.

   **Compare `model_view()`, NOT `project(a) == project(b)`.** Full `ModelContext` equality is
   mathematically unsatisfiable here and asserting it would be a bug in the test, not a bug in
   the code: `ContextNode::source` is the `Seq` that produced the node, and differing `Seq`
   assignment is the entire content of "two linear extensions". `bash`'s result node genuinely
   carries `Seq(25)` in one log and `Seq(27)` in the other. The theorem's claim is that the
   *model* cannot tell which tool finished first — see spec §5.3.
7b. `permutation_changes_provenance_but_not_the_view` — the guard that keeps test 7 honest.
   Over the same two logs, assert the model views are equal **and** that the `sources()`
   multisets differ. Without this, `model_view()` could be silently over-stripped (say, down to
   just the node count) and test 7 would still pass. Also assert `project(&a) != project(&b)`
   under full equality, which documents *why* test 7 uses the view.
8. `steered_away_call_still_fills_its_slot` (spec §9.2) — `read` dispatched and completed,
   `bash` skipped with a `Synthetic{SteeredAway}` result, then a `Steer` `UserMessage` in step
   `(0,1)`. Assert: four nodes; `Results/1` is a `ToolResult` for `bash` with
   `is_error == true` and text `"Skipped due to a queued user message."`; the steer message
   node is at `(0,1)/Prelude/0` and appears **after** both results.
9. `every_assistant_call_has_a_visible_result` — a generic pairing assertion over the §9.2
   context: for each `NodeBody::Assistant`, every `calls[i].id` appears as some later
   `NodeBody::ToolResult { call }`.
10. `compaction_shadows_a_range` (spec §9.3) — four steps, then a `Shadow::Replace` over
    `(0,0)..=(0,3)`. Assert: all nodes with keys in that range are gone; exactly one node at
    `(0,0)/Prelude/0` with `shadowed() == true` carrying the summary text; the preamble is
    still present; `replace_generation() == 1`; live step `(0,4)` nodes survive.
11. `nested_compaction_shadows_the_earlier_summary` — after test 10, append a second
    `Shadow::Replace` over `(0,0)..=(0,5)`. Assert exactly one shadow node survives (the second
    one) and **`replace_generation() == 2`** — two `Shadow` events were applied, so the
    counter advances even though only one summary node survives. Assert the 2 explicitly: this
    is the regression guard for the field's whole purpose.
12. `oversized_output_is_superseded_in_place` (spec §9.4) — a big `ToolResult` at
    `(0,0)/Results/1`, then a `Shadow::Supersede` with a `ToolResult` replacement. Assert:
    exactly one node at `(0,0)/Results/1`; it is a `ToolResult` for the same call; its text is
    the preview, not the 3 MB body; `shadowed() == true`; the original full text is still
    findable in `log.events()`.
12b. `evicting_a_failed_result_stays_an_error` — the outcome-preservation test. Same shape as
    test 12, but the superseded result is
    `ToolOutcome::Failed { class: ErrorClass::ToolFailure, message: <3 MB of compiler errors> }`.
    Supersede it with the usual `ShadowReplacement::ToolResult { content: preview }`.
    Assert the projected node has **`is_error == true`** and carries the preview text. Then run
    the `Ok` case in the same test and assert `is_error == false`, so the test proves the flag
    is *inherited* rather than merely constant. A failing build is the likeliest oversized
    output in a coding agent; projecting it as a success is worse than losing the output.
13. `shadowing_never_touches_the_preamble` — after tests 10 and 12, `system_prompt()` is
    unchanged and equal to the appended one.

### Acceptance criteria

- `ModelContext`, `ContextNode`, and `ModelView` have no public fields, no `new`, no `Default`,
  no `Deserialize`. Verify by grepping `projection.rs` for `pub fn new` and `Deserialize`.
  `ModelView` additionally has **no accessors** — it can only be compared and printed.
- `project` never panics and has no `unwrap()` on an `Option` that could be `None` in a
  malformed log.
- Test 7 (permutation invariance) and test 8 (steered-away pairing) both pass — these are the
  two properties docs/design.md 2.3 and 2.4 turn on. Test 7 compares `model_view()`; test 7b
  proves the view is not over-stripped.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 6: Whole-log validation, schema version, and the storage/JSONL facade

**Files:** `crates/events/src/validate.rs` (new), `crates/events/src/storage.rs` (new). Plus
`mod`/re-export lines and `pub const SCHEMA_VERSION` in `lib.rs`.

**Depends on:** Tasks 1–5.

### Goal

The checks too expensive for the append path (used on import, crash recovery, and in tests), and
the exact shapes the `server` crate needs to put events in SQLite and to implement
`jsonl export` (docs/design.md 3.1). `server` is not in scope here — this task only provides
what it will consume.

### `crates/events/src/lib.rs` addition

```rust
/// Bumped on ANY change to the event vocabulary. Pre-1.0 there are no migrations: a session
/// header naming a different version is rejected outright (docs/design.md 4.5, "no
/// compatibility promises"). Stored once per session by `server`, never per event.
pub const SCHEMA_VERSION: u32 = 0;
```

### `crates/events/src/validate.rs`

```rust
#[derive(Clone, PartialEq, Debug)]
pub enum LogViolation {
    MissingPreamble,
    /// An assistant tool call with no `ToolResult` (docs/design.md 2.4's paired-result rule).
    UnansweredCall { step: StepId, call: ToolCallId },
    /// A `ToolResult` whose call appears in no `AssistantMessage`.
    OrphanResult { call: ToolCallId },
    /// A `ToolResult`'s coordinate disagrees with the assistant message that declared the
    /// call. Carries BOTH halves so the message can never read "slot 1 but slot 1" when it is
    /// the step that differs.
    SlotMismatch {
        call: ToolCallId,
        declared_step: StepId, declared_slot: u16,
        actual_step: StepId, actual_slot: u16,
    },
    /// `ToolCallSkipped` with no `ToolOutcome::Synthetic` result.
    SkippedWithoutSyntheticResult { call: ToolCallId },
    UnopenedStep { step: StepId },
    UnclosedTurn { turn: TurnId },
    /// `AssistantMessage.source_deltas` naming a `Seq` that is not a `StreamDelta` of that step.
    DanglingSourceDelta { step: StepId, seq: Seq },
    /// `SteeringDrained.into` pointing at something other than a `UserMessage`.
    BadSteerLink { item: SteerItemId, into: Seq },
    // NO `SeqNotContiguous` variant. Contiguity is an `AppendError` (`SeqOutOfOrder`), and
    // `append`/`append_event` are the only ways an `EventLog` is built (`read_jsonl` included),
    // so a non-contiguous log cannot exist and the check would be unreachable. Do not add it.
}

impl std::fmt::Display for LogViolation { /* one line each, naming the rule violated */ }

/// Whole-log structural check. Run on import (docs/design.md 3.9), on crash recovery, and in
/// tests — never on the hot path. Returns EVERY violation, not just the first.
pub fn validate(log: &EventLog) -> Result<(), Vec<LogViolation>>;
```

**Scope rule — do not mirror `AppendError` as `LogViolation`.** Every path into an `EventLog`
goes through `append` or `append_event`, `read_jsonl` included, so anything `append` rejects is
already impossible and a matching `validate()` branch would be unreachable code. In particular
do **not** add checks for: **seq contiguity** (`SeqOutOfOrder`), a second preamble, an occupied
surface key, a duplicate or unknown tool result, non-dense slots, a missing shadow target, a
double supersede, an already-shadowed range, a `Replace` across an open call, superseding the
preamble, or **appending into a shadowed range**
(`AppendError::AppendIntoShadowedRange`, Task 4 check 7b — it is an append error precisely
because such a node would surface beside the summary and break the projection's pairing
guarantee, so it must be impossible rather than merely reported).

`validate()` covers only what a single append genuinely cannot see: facts depending on events
that may not have arrived yet, and cross-references resolved after the fact.

Rules, in this order (accumulate, do not short-circuit):

- `MissingPreamble` — no `SurfaceEvent::Preamble` anywhere.
- Build `calls: BTreeMap<ToolCallId, (StepId, u16)>` from every `AssistantMessage`, then:
  `UnansweredCall` for a call with no `ToolResult`; `OrphanResult` for a result whose call is
  absent; `SlotMismatch` when `ToolResult.slot` or `ToolResult.step` disagrees with the
  assistant message's `calls[i]`, reporting both halves of each coordinate. (Append already
  forces the result to match its *dispatch*; this catches a dispatch that disagreed with the
  assistant message, so the check stays reachable.)
- `SkippedWithoutSyntheticResult` — for every `ToolCallSkipped`, its result must exist and be
  `ToolOutcome::Synthetic`.
- `UnopenedStep` — an event carrying `StepId` with no preceding `StepStarted` for that step.
- `UnclosedTurn` — a `TurnStarted(t)` with no `TurnEnded(t)`. Only report for turns that are not
  the last one in the log (an in-flight turn is not a violation).
- `DanglingSourceDelta` — each `source_deltas` seq must resolve to a `StreamDelta` with the
  same `step`.
- `BadSteerLink` — `SteeringDrained.into` must resolve to a `SurfaceEvent::UserMessage`.

### `crates/events/src/storage.rs`

```rust
/// Column-shaped view for the SQLite layer in `server`:
///   CREATE TABLE events(
///     seq INTEGER PRIMARY KEY, session TEXT NOT NULL, at INTEGER NOT NULL,
///     kind TEXT NOT NULL, surface INTEGER NOT NULL,
///     turn INTEGER, step INTEGER, lane INTEGER, slot INTEGER,
///     body TEXT NOT NULL);
///   CREATE INDEX events_surface ON events(session, surface, turn, step, lane, slot);
/// `turn/step/lane/slot` exist so `ORDER BY` reproduces `SurfaceKey` order in SQL without
/// parsing JSON; `kind`/`surface` exist so the projection's input is an indexed scan.
#[derive(Clone, PartialEq, Debug)]
pub struct EventRow<'a> {
    pub seq: u64,
    pub session: &'a str,
    pub at: u64,
    pub kind: &'static str,
    pub surface: bool,
    pub turn: Option<u32>,
    pub step: Option<u32>,
    pub lane: Option<u8>,
    pub slot: Option<u16>,
    pub body: String,
}

impl Event {
    pub fn to_row(&self) -> Result<EventRow<'_>, serde_json::Error>;
}

pub fn row_to_event(
    seq: u64, session: &str, at: u64, body_json: &str,
) -> Result<Event, serde_json::Error>;

/// `jsonl export` (docs/design.md 3.1). One `Event` per line, log order. No header line —
/// session metadata (id, cwd, SCHEMA_VERSION, lineage) is the caller's to write alongside.
pub fn write_jsonl<W: std::io::Write>(log: &EventLog, w: &mut W) -> std::io::Result<()>;

#[derive(Debug)]
pub enum JsonlError {
    Io(std::io::Error),
    Decode { line: usize, source: serde_json::Error },
    Append { line: usize, source: AppendError },
}

pub fn read_jsonl<R: std::io::BufRead>(
    session: SessionId, r: R,
) -> Result<EventLog, JsonlError>;
```

`to_row`'s `lane`/`slot` come from `Event::surface().map(|e| e.op().key())` — populated only for
`SurfaceKey::Node`, `None` for `Preamble` and for journal events.

### Tests (inline)

In `validate.rs` — one test per violation, each building the minimal log that triggers it and
asserting the exact variant, plus:

1. `a_well_formed_turn_validates` — the §9.1 log from Task 5 returns `Ok(())`. Note the §9.1
   table opens the step (`StepStarted{(0,0)}`) *before* the user message that triggered the
   turn; that ordering is normative and is what `UnopenedStep` requires.
2. `unanswered_call_is_reported` — dispatch a call, never result it (build via
   `append_event` to bypass nothing — the append path allows this since the result may still be
   coming). Assert `UnansweredCall`.
3. `skipped_without_synthetic_is_reported` — skip a call, then answer it with
   `ToolOutcome::Ok` → `SkippedWithoutSyntheticResult`.
4. `slot_mismatch_is_reported` — assistant declares slot 1, result claims slot 0.
5. `dangling_source_delta_is_reported` — `source_deltas: vec![Seq(99)]`.
6. `bad_steer_link_is_reported` — `SteeringDrained { into: Seq(0) }` where `Seq(0)` is
   `SessionStarted`.
7. `in_flight_turn_is_not_a_violation` — a log ending mid-turn returns `Ok(())`.
8. `all_violations_are_reported_together` — a log with three distinct defects returns a `Vec`
   of length 3.

In `storage.rs`:

9. `surface_row_carries_sort_columns` — a `ToolResult` at `(0,0)/Results/1` yields
   `turn: Some(0), step: Some(0), lane: Some(2), slot: Some(1), surface: true`.
10. `journal_row_has_no_sort_columns` — all four are `None`, `surface: false`.
11. `preamble_row_has_no_step_columns` — `surface: true`, all four `None`.
12. `row_round_trip` — `to_row` then `row_to_event` reproduces the original `Event`.
13. `jsonl_round_trip_is_exact` — write a 25-event log (covering all five surface variants and
    at least eight journal variants), read it back, assert `events()` equality **and** that
    `project()` of both logs is equal.
14. `jsonl_is_deterministic` — serializing the same log twice produces byte-identical output.
15. `jsonl_rejects_a_corrupt_line` — a line with an unknown field yields `JsonlError::Decode`
    naming the line number (this is `deny_unknown_fields` doing its job).
15b. `jsonl_rejects_an_inverted_range` — hand-edit the `CompactionStarted` line of an exported
    log so its range reads `{"from":{"turn":1,"step":0},"through":{"turn":0,"step":0}}`, and
    assert `JsonlError::Decode` at that line. This proves `SurfaceRange`'s hand-written
    `Deserialize` (Task 1, constraint 17) actually guards the import path, not just Rust
    construction — an inverted range would be a compaction cut that silently shadows nothing.
16. `jsonl_rejects_an_out_of_order_line` — swap two lines → `JsonlError::Append` with
    `SeqOutOfOrder`.

### Acceptance criteria

- `validate` returns all violations, never panics, and is not called from `append` or `project`.
- Every `LogViolation` variant is produced by at least one test **against a log built through
  `EventLog::append`** — no hand-built `Vec<Event>` fixtures. If a violation cannot be reached
  that way, it is an `AppendError` in disguise and does not belong in `validate()`.
- `read_jsonl` goes through `EventLog::append_event`, so a corrupt export cannot produce a log
  that violates the append invariants.
- `SCHEMA_VERSION` is declared once, in `lib.rs`, with the "no migrations pre-1.0" comment.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 7: `EventLog::get` — random access by `Seq`

**Added after the crate merged**, as a prerequisite for the `server` crate (see
docs/design/server-crate.md §9.1 and §10 Q5). Small and self-contained.

**Files:** `crates/events/src/log.rs` (extend).

### Goal

Three server operations resolve a `Seq` to its event: `GetEventsBySeq` (provenance —
`ContextNode::source`, `AssistantMessage::source_deltas`, `SteeringDrained::into`,
`CompactionCompleted::shadow`), crash recovery's dispatch lookup, and any UI showing where a
context node came from. Without this each is an O(n) scan, and resolving a list of *m* seqs is
O(n·m) — for a lookup that is O(1), because `append` guarantees `events[i].seq == Seq(i)`.

### API

```rust
impl EventLog {
    /// The event at `seq`, or `None` if it is past the end.
    ///
    /// O(1): `append` mints `Seq`s densely from zero and `append_event` enforces contiguity,
    /// so `seq` is an index. That contiguity is an invariant of this type, not an assumption
    /// about callers — see `AppendError::SeqOutOfOrder`.
    pub fn get(&self, seq: Seq) -> Option<&Event>;
}
```

Implement as a bounds-checked index, **not** a scan or a binary search. Convert with
`usize::try_from(seq.0).ok()?` rather than `as usize`: on a 32-bit target a `u64` seq past
`usize::MAX` would silently truncate and return the wrong event. Do not add a `HashMap`
(Global Constraint 7) — there is nothing to index.

### Tests (inline)

1. `get_returns_the_event_at_that_seq` — build a 10-event log; for every `i`, `get(Seq(i))`
   is `Some` and its `.seq` equals `Seq(i)`.
2. `get_past_the_end_is_none` — `get(Seq(10))` and `get(Seq(9999))` on that log are `None`.
2b. `get_rejects_a_seq_beyond_usize` — `get(Seq(u64::MAX))` is `None`, not a panic and not a
   truncated index.
3. `get_on_an_empty_log_is_none` — `EventLog::new(...).get(Seq(0))` is `None`.
4. `get_agrees_with_events_slice` — for every `i`, `get(Seq(i)) == Some(&log.events()[i])`.
   This is the assertion that pins the O(1) indexing to the contiguity invariant: if `Seq` ever
   stopped being dense, this fails rather than silently returning the wrong event.
5. `get_resolves_provenance` — project a log containing a shadow, take each
   `ContextNode::source()`, and assert `get` returns an event whose body is a `SurfaceEvent`.

### Acceptance criteria

- O(1); no scan, no binary search, no new field on `EventLog`.
- Test 4 present — it is what keeps the indexing honest.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 8: `Serialize` + `Deserialize` on `AppendError` and `LogViolation`

**Added after the crate merged**, forced by the `server` crate's JSON-RPC ruling (see
docs/design/server-crate.md §5.6 and §10 Q2/Q4). Prerequisite for server plan Task 1.

**Files:** `crates/events/src/log.rs` (derive on `AppendError`),
`crates/events/src/validate.rs` (derive on `LogViolation`).

### Goal

The client protocol is JSON-RPC 2.0, whose numeric `code` is only a coarse routing category.
The full typed error rides in `error.data`, which is the entire reason that envelope costs us
no taxonomy — and that requires both types to cross the wire. A client must be able to match on
`AppendError::PreambleAlreadyPresent` instead of string-matching a `Display` message.

`Deserialize` as well as `Serialize`: the REPL *decodes* these, it does not only encode them.

### Change

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum AppendError { /* unchanged — 16 variants */ }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "violation", rename_all = "snake_case")]
pub enum LogViolation { /* unchanged — 9 variants */ }
```

Internally tagged, matching the crate's convention. Distinct tag names (`"error"`,
`"violation"`) so a value is self-describing when it appears nested in `ErrorData`.

**Do not change any variant, field, or field name.** This task adds two derives and two serde
attributes; if it touches anything else, it is out of scope. Every field type is already
`Serialize + Deserialize` (`SurfaceKey`, `SurfaceRange`, `ToolCallId`, `Seq`, `StepId`,
`SteerItemId`, `TurnId`), including `SurfaceRange`'s hand-written validating `Deserialize` —
which now also guards these payloads, at no extra cost.

**This freezes both shapes into the wire format.** Renaming a field is henceforth a protocol
change, not a refactor. That is accepted at `SCHEMA_VERSION = 0` / `PROTOCOL_VERSION = 0` with
no compatibility promises (docs/design.md 4.5); note it in a comment above each enum so the
next person to reach for a rename knows what it costs.

### Tests (inline)

1. `append_errors_round_trip` — one value of **every** one of the 16 variants into a
   `Vec<AppendError>`; serialize, deserialize, assert equality. Unit variants
   (`PreambleAlreadyPresent`, `PreambleMissing`, `PreambleUnshadowable`, `WrongSession`) and
   field-carrying ones (`ResultCoordinateMismatch`, `AppendIntoShadowedRange`,
   `ReplaceAcrossOpenCall`) must all be covered.
2. `log_violations_round_trip` — the same for all 9 `LogViolation` variants.
3. `variant_tags_are_unique_and_snake_case` — for both enums, collect the `"error"` /
   `"violation"` tag from each variant's JSON; assert all distinct, non-empty, and
   `^[a-z][a-z0-9_]*$` (hand-rolled char check, no regex crate).
4. `surface_range_validation_still_applies` — an `AppendError::RangeAlreadyShadowed` whose JSON
   carries an inverted range (`from > through`) **fails** to deserialize. The Task 1 guard must
   not be bypassable through this new door.
5. `display_is_unchanged` — for three variants, assert `Display` output is byte-identical to
   before this task (copy the expected strings from the existing `Display` tests). Adding a
   serde tag must not perturb human-readable output.

### Acceptance criteria

- Exactly two derives and two `#[serde(tag = ...)]` attributes added; no variant, field, or
  field name touched — `git diff` should be small enough to read at a glance.
- No new dependency; `events` stays on `serde` + `serde_json` (Global Constraint 2).
- Test 4 present — the new deserialization door does not bypass `SurfaceRange::new`.
- `cargo test -p hephaestus-events` green; `python3 scripts/check_boundaries.py` green.

---

## Task 9: `NodeBody`'s wire shape

**Added after the crate merged.** `protocol`'s `ContextNodeView` embeds `NodeBody`, so it must
serialize — and the orphan rule puts the impl here, not there. Partially landed already: a bare
`#[derive(Serialize, Deserialize)]` was added during server Task 2. **That derive is not
enough**, and this task finishes the job.

**Files:** `crates/events/src/projection.rs`.

### Goal

A bare derive freezes serde's *default* representation — externally tagged, PascalCase:
`{"User":{"content":[…]}}`. That is wrong three ways: it violates the snake_case + explicit-tag
convention every other serialized enum in this crate follows; it makes `NodeBody` the only
tagged enum in the workspace with no `#[serde]` attribute; and it nests a pointless extra object
level. Worse, a round-trip test passes under *any* self-consistent representation, so nothing
catches it — which is exactly how it shipped green.

### Change

```rust
/// WIRE FORMAT — see the freeze note below.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum NodeBody {
    User { content: Vec<ContentBlock> },
    Assistant { content: Vec<ContentBlock>, calls: Vec<ToolCallRef> },
    ToolResult { call: ToolCallId, content: Vec<ContentBlock>, is_error: bool },
}
```

Tag name `"role"`, ruled deliberately. This crate's convention is **not** a blanket `"type"` —
it is a tag naming each enum's axis of variation (`"status"` on `ToolOutcome`, `"cause"` on
`ShadowCause`, `"metric"` on `MetricSample`, `"as"` on `ShadowReplacement`). `NodeBody`'s axis
is which role the node plays in the transcript, so `"role"`. It also makes a `log/context`
response read almost exactly like a provider's own message array, which helps anyone diffing
the two. All three variants are struct variants, so internal tagging is legal; `ContentBlock`'s
`"type"` tag lives one level down inside `content` and cannot collide.

**Do not change any variant or field name.** This task adds one serde attribute and tests.

**Freeze note**, in a comment above the enum: `NodeBody` is wire format via
`Response::Context`. Renaming a variant or a field is a protocol change (`PROTOCOL_VERSION`),
not a refactor. Accepted at version 0 with no compatibility promises (docs/design.md 4.5).

### Tests (inline)

1. `node_body_wire_shape_is_pinned` — **assert literal JSON**, not a round-trip. For each
   variant, assert the serialized string contains `"role":"user"` / `"role":"assistant"` /
   `"role":"tool_result"`, and that no key `"User"`, `"Assistant"`, or `"ToolResult"` appears
   anywhere. A round-trip test is satisfied by any self-consistent encoding and is why the bare
   derive slipped through — this test is the one that actually constrains the format.
2. `node_body_round_trips` — all three variants, including an `Assistant` with two
   `ToolCallRef`s and a `ToolResult` with `is_error: true`.
3. `tool_result_fields_are_flat` — the `ToolResult` variant's JSON has `role`, `call`,
   `content`, `is_error` as **sibling** keys (internal tagging, no nesting).
4. `content_block_tag_does_not_collide` — a `NodeBody::User` whose `content` holds a
   `ContentBlock::Text` produces `"role":"user"` at the top level and `"type":"text"` inside
   the content array, both present and distinct.

### Acceptance criteria

- One `#[serde(...)]` attribute added; no variant or field renamed.
- Test 1 asserts literal tag strings — grep the test for `"role":"tool_result"`.
- `NodeBody` is no longer the only serialized enum in the workspace without a serde attribute.
- `cargo test -p hephaestus-events` green; `cargo test -p hephaestus-protocol` green (the
  shape change ripples into `ContextView`); `python3 scripts/check_boundaries.py` green.

---

## Task 10: `SyntheticReason::TruncatedBatch`

**Added after the crate merged**, at the request of the `providers` design: a length stop voids
a whole tool batch, and no existing variant says so honestly. Prerequisite for `core`'s
retraction handling.

**Files:** `crates/events/src/surface.rs`, `crates/events/src/lib.rs`.

### Goal

When a response ends at `StopReason::MaxTokens`, streamed tool-call arguments may be
valid-but-incomplete (pi's salvage hazard: a truncated JSON fragment that still parses and
validates). No call in that message can be trusted, so `core` voids the entire batch and must
append the paired synthetic results design.md 2.4 requires. Today neither surviving option is
true: `ToolOutcome::Failed` claims the tool ran, and `Synthetic { Aborted }` claims the session
was aborted — which would make a replay misattribute a provider-side truncation to an operator
interrupt.

### Change

```rust
/// The assistant message declaring this call ended at a length stop
/// (`StopReason::MaxTokens`), so the WHOLE batch was discarded unexecuted.
///
/// Named for the batch, not this call's arguments: every call in the message is voided, so in
/// a three-call message where only the third was cut, the first two carry this reason too. A
/// variant called `TruncatedArguments` would state something false about them and inflate any
/// replay that counts failure modes.
TruncatedBatch,
```

Also bump `SCHEMA_VERSION` in `lib.rs` from `0` to `1`, with a comment naming the change. This
is the crate's **first** vocabulary bump — Tasks 7, 8 and 9 touched an accessor, non-event
types, and a projection type respectively, none of them the logged vocabulary. Per the
crate's own no-migrations rule, existing local databases are now rejected on load and must be
deleted; pre-1.0 that is the intended cost (docs/design.md 4.5), not an accident.

**Do not change any other variant, field, or field name.**

### Tests (inline)

1. `truncated_batch_round_trips` — the variant survives JSON round-trip inside a
   `ToolOutcome::Synthetic` **and** inside a `JournalEvent::ToolCallSkipped`, which is the
   other place `SyntheticReason` appears.
2. `synthetic_reason_tags_are_pinned` — extend the existing tag assertions with the literal
   `"truncated_batch"`, and assert all five tags are distinct and snake_case. The tag is wire
   format; a round-trip test alone would pass under any self-consistent encoding.
3. `synthetic_reason_census` — assert the variant list is exactly
   `[SteeredAway, Aborted, Denied, ApprovalTimeout, TruncatedBatch]`, so a sixth reason is a
   deliberate act. Follows `SurfaceEvent::NAMES`.
4. `schema_version_is_one` — assert `SCHEMA_VERSION == 1`, with a comment that the constant is
   a wire fact and the bump was deliberate.
5. `display_is_unchanged_for_existing_variants` — if `SyntheticReason` has a `Display`, assert
   the four existing renderings are byte-identical to before; adding a variant must not perturb
   them.

### Acceptance criteria

- One variant and one constant changed; no existing variant, field, or name touched — the
  `git diff` should read at a glance.
- `SCHEMA_VERSION == 1` with its explanatory comment.
- Test 2 present: the tag string is pinned literally, not merely round-tripped.
- No new dependency.
- `cargo test --workspace` green (the bump ripples into `server`'s schema-version tests);
  `python3 scripts/check_boundaries.py` green.

---

## After Task 6

The crate is complete for v1. Natural next steps, **not** part of this plan:

- `server`: SQLite schema from `EventRow`, single-writer discipline, crash recovery appending
  `TurnEnded{Interrupted}` + synthetic results for open calls, session header with
  `SCHEMA_VERSION`.
- `providers`: request building from `&ModelContext` only (spec §3.2, "what events cannot
  enforce"), grouping consecutive `NodeBody::ToolResult` nodes into one wire message.
- `core`: the loop that mints `StepId`s, the error-recovery policy mapping `ErrorClass` →
  `Recovery` with incident-annotated constants, and the compaction cut-point chooser.
- Optional: extend `scripts/check_boundaries.py` per spec §10 Q6.
