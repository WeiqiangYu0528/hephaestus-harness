# `events` — Design Spec

The foundation crate. Defines the append-only session event vocabulary, the closed-surface
invariant, the ordering/causality model that makes overlapped tool execution replayable, and
the projection function that turns a log into the model-visible context.

Binding parent decisions: [docs/design.md](../design.md) 2.1 (event-sourced state), 2.3
(overlapped execution), 2.4 (steering + synthetic results), 2.7 (frozen prompt / cache-prefix
invariant), 3.1 (closed-surface invariant, SQLite + jsonl), 3.2 (shadow-summary compaction),
3.4 (oversized-output eviction), 3.10 (metrics-as-events, replay runner), 4.2 (crate graph),
4.3 (central error/retry taxonomy). This spec does not re-decide any of them; genuine
disagreements are parked in [§10 Open questions](#10-open-questions).

Status: spec, pre-implementation. Implementation plan:
[docs/plans/events-crate-plan.md](../plans/events-crate-plan.md).

---

## 1. What this crate is, and is not

`events` is a **vocabulary crate**. It owns:

- the event types and their serde encoding,
- the *positions* those events occupy on the model-visible surface,
- an in-memory `EventLog` that mints sequence numbers and rejects structurally illegal appends,
- `project()`: log → `ModelContext`,
- `validate()`: whole-log structural check (for imports, replay, and crash recovery),
- the JSONL codec and the row shape the SQLite layer stores.

It owns **no behavior**. Zero internal dependencies (enforced by `scripts/check_boundaries.py`),
and external dependencies limited to `serde` + `serde_json` + `std`. In particular:

| Tempting to put here | Actually belongs in | Why |
|---|---|---|
| Anthropic/OpenAI content-block types, wire encoding | `providers` | `ModelContext` is the boundary; providers translate it. Events store neutral `ContentBlock`s. |
| Tool definitions, JSON-schema builders, renderers | `tools` | Events store an opaque `serde_json::Value` for args and an opaque `ToolSchemaSnapshot` for the catalog. |
| Approval policy, allowlist matching, bash parsing | `core` (`ToolOrchestrator`) | Events record the *decision*, never how it was reached. |
| Retry budgets, backoff constants, timeouts | `core` | AGENTS.md requires every retry constant to cite its incident. `events` holds the taxonomy (`ErrorClass`, `Recovery`), not the numbers. |
| Token counting, pricing, context-window tables | `core` / `providers` | Events record measured numbers; they do not know how to measure. |
| SQLite, WAL, transactions, single-writer locking | `server` | `events` exposes `EventRow` and the JSONL codec; persistence is the server's job. |
| Clocks, UUID/ULID generation, RNG | callers | `events` never reads a clock or generates an id. Timestamps and session/tool-call ids are *supplied*. This is what makes replay bit-exact and tests deterministic. |
| Compaction strategy, summarizer prompts, cut-point search | `core` | `events` defines which cuts are *legal* (structurally); choosing one is policy. |

Consequences of "no clock, no RNG": every constructor is a pure function of its arguments, so a
replay of the same log produces the same objects, and the whole crate is testable without mocks.

---

## 2. Identifiers and the surface coordinate system

```rust
/// Position in the session's total log order. Minted by `EventLog::append`, never by hand.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Seq(pub u64);

/// Milliseconds since the Unix epoch, supplied by the caller. Never an ordering authority.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Timestamp(pub u64);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SessionId(String);

/// Provider-assigned tool-call id (e.g. Anthropic `toolu_...`). Opaque to this crate.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ToolCallId(String);

/// Identifies a queued steering/follow-up item so enqueue and drain can be paired.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SteerItemId(String);

/// Ordinal of a turn within a session (0-based).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TurnId(pub u32);

/// A step is one model request plus the tools it called. `(turn, step)` is 0-based, dense.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct StepId { pub turn: TurnId, pub step: u32 }
```

Turn/step vocabulary follows dsh: *a step is one model request plus the tools it calls; a turn
is zero or more steps.* Both ordinals are assigned by the `core` loop, dense and monotonic.

### 2.1 The surface coordinate

The model-visible context is not "the log in log order". It is a set of **nodes**, each at a
coordinate that is *derived from the event's typed identity* — never stored free-form, never
derived from `Seq`:

```rust
/// Ordering band within a step. Derived `Ord` = declaration order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lane {
    /// User-role messages admitted before the step's model request:
    /// human input, steering, follow-ups, project instructions, synthetic continues.
    Prelude,
    /// The step's single assistant message.
    Assistant,
    /// One slot per tool call the assistant emitted, in the assistant's own call order.
    Results,
}

/// Total order over the model-visible surface. Derived `Ord`: `Preamble` sorts before every
/// `Node`; `Node`s sort lexicographically by `(step, lane, slot)`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKey {
    /// The frozen session preamble. Exactly one per session. Unshadowable: structurally
    /// against `Replace`, and by an explicit append check against `Supersede` (§2.1 note 3).
    Preamble,
    Node { step: StepId, lane: Lane, slot: u16 },
}

/// An inclusive range of **whole steps**. This is the only shape a compaction cut can take,
/// which is how "never cut mid-tool-result" is made unrepresentable rather than merely checked.
///
/// Fields are private and `Deserialize` is hand-written, so `new()` is the *only* way a
/// `SurfaceRange` comes into existence — see §2.2. An inverted range (`from > through`) would
/// make `contains()` always false, i.e. a compaction cut that silently shadows nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct SurfaceRange { from: StepId, through: StepId }

impl SurfaceRange {
    /// The only constructor. `None` when `from > through`.
    pub fn new(from: StepId, through: StepId) -> Option<Self>;
    /// First step in the range, inclusive. (Wire field name stays `from`.)
    pub fn first_step(&self) -> StepId;
    /// Last step in the range, inclusive. (Wire field name stays `through`.)
    pub fn last_step(&self) -> StepId;
    /// `false` for `SurfaceKey::Preamble` — the cache prefix can never be inside a cut.
    pub fn contains(&self, key: &SurfaceKey) -> bool;
    pub fn overlaps(&self, other: &SurfaceRange) -> bool;
    pub fn covers(&self, other: &SurfaceRange) -> bool;
}

impl<'de> Deserialize<'de> for SurfaceRange {
    /// Decodes `{from, through}` into a private shadow struct, then routes through `new()`,
    /// so a hand-edited jsonl line or a corrupt SQLite row cannot smuggle in an inverted range.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error>;
}

/// Where an event lands on the surface. Computed by `SurfaceEvent::op()`, never stored on
/// the append-only variants — see §3.2.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceOp {
    Append { at: SurfaceKey },
    /// Compaction: shadow whole steps, place the replacement at the range head.
    Replace { range: SurfaceRange },
    /// Oversized-output eviction: replace exactly one node in place.
    Supersede { target: SurfaceKey },
}

impl SurfaceOp {
    /// The coordinate the resulting node occupies.
    /// `Append{at} -> at`;
    /// `Replace{range} -> Node{ step: range.first_step(), lane: Prelude, slot: 0 }`;
    /// `Supersede{target} -> target`.
    pub fn key(&self) -> SurfaceKey;
}
```

Three properties fall out of this and carry most of the design's weight:

1. **Surface order is independent of log order.** A tool result's coordinate is fixed at
   dispatch time by `(step, Results, slot)` where `slot` is the call's index in the assistant
   message. Whichever of two overlapped tools finishes first, the projection renders them in
   the model's call order. This is dsh's rule — *only dispatch and body overlap; durable
   results stay model-ordered* — expressed as a type rather than a convention.
2. **Illegal compaction cuts are unrepresentable.** `SurfaceRange` addresses whole steps, so a
   cut cannot land between an assistant message and its tool results, or between two result
   slots. pi and openclaw both enforce this at runtime by snapping a cut point; here there is
   nothing to snap.
3. **The cache prefix is unshadowable — by two different mechanisms, and the asymmetry
   matters.** For `Replace`, it is structural: `SurfaceKey::Preamble` is not a `Node`, so no
   `SurfaceRange` can contain it and there is nothing to check. For `Supersede`, it is *not*
   structural — `Supersede { target }` takes any `SurfaceKey`, `Preamble` included — so it
   requires an explicit gate, `AppendError::PreambleUnshadowable` (§7). Do not read the
   `Replace` guarantee as covering both: an early draft of this spec did, and the resulting
   plan text omitted the `Supersede` check, which let a log rewrite the system prompt in
   violation of design.md 2.7. Any future shadow-like operation must state which of the two
   mechanisms protects it.

### 2.2 Where an invariant gets enforced

"Unrepresentable" only holds if *every* path into a value is guarded. There are three, and this
crate uses a single rule to decide which needs a guard:

| Path in | Guard |
|---|---|
| Rust construction by another crate | private fields + a fallible constructor |
| `Deserialize` (jsonl import, SQLite row decode, protocol wire) | hand-written `Deserialize` routing through that constructor |
| `EventLog::append` / `append_event` | the append-time checks in §7 |

The rule: **an invariant that relates an event to the rest of the log belongs in the append
checks; an invariant internal to a single value belongs in the type.** Log-relative invariants
(a result's call must have been dispatched, slots must be dense, a shadow's target must exist)
are checked once in `append`, and because `read_jsonl` funnels through `append_event`, the
import path inherits every one of them for free. Value-internal invariants get no such
inheritance — a corrupt value is already malformed before the log ever sees it.

`SurfaceRange` is the only value-internal invariant in the crate today (`from <= through`), so
it is the only type with private fields and a hand-written `Deserialize`. Everything else is
either invariant-free (the id newtypes, `StepId`) or log-relative (`AssistantMessage`'s dense
slots, `ToolResult`'s pairing). Do not add a validating `Deserialize` to a type without a
value-internal invariant to defend — see §10 Q9.

---

## 3. The closed surface

### 3.1 The five surface events

```rust
/// The closed set. Only these five event bodies may put bytes in front of the model.
/// Adding a variant is a deliberate act: update `NAMES`, `VARIANTS`, `op()`, `kind()`,
/// the census test, and §3.1 of this document in the same change.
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

    /// Exhaustive match, no wildcard arm — adding a variant is a compile error here.
    pub fn kind(&self) -> &'static str;
    /// The surface coordinate/operation. Derived, not stored (except for `Shadow`).
    pub fn op(&self) -> SurfaceOp;
    pub fn step(&self) -> Option<StepId>;
}
```

Payloads:

```rust
/// The frozen model-visible prefix: system prompt + the tool catalog as sent.
/// Exactly one per session, appended before any turn. Snapshotting the catalog is what makes
/// replay exact (design.md 3.10) and makes tool-schema drift a visible cache-break cause.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Preamble {
    pub system_prompt: SystemPrompt,
    pub tools: Vec<ToolSchemaSnapshot>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SystemPrompt(pub String);

/// Opaque snapshot of one tool as advertised to the provider. `events` never interprets
/// `input_schema`; `tools` owns its construction.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolSchemaSnapshot {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// A user-role message. All dynamic content enters the surface this way (design.md 2.7).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct UserMessage {
    pub step: StepId,
    /// Position within the step's prelude, in admission order.
    pub slot: u16,
    pub origin: UserOrigin,
    pub content: Vec<ContentBlock>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserOrigin {
    /// Typed by the operator to open or continue a turn.
    Human,
    /// Drained from the steer channel (design.md 2.4).
    Steer,
    /// Drained from the follow-up channel.
    FollowUp,
    /// AGENTS.md / CLAUDE.md content, injected as an append-only user message.
    ProjectInstructions,
    /// Harness-authored nudge (e.g. "continue") that the model must see as user input.
    Synthetic,
    /// The skill catalog, and every host-expanded skill body, injected as append-only user
    /// messages (skills.md §4.4, §5.3; added 2026-09-01, skills-plan.md Task 7).
    Skill,
}

/// The anchor for one provider response. Assembled from durable `StreamDelta` journal events;
/// `source_deltas` names exactly which ones (dsh's `sourceEventSeqs`), including the empty
/// list for a content-less finish.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct AssistantMessage {
    pub step: StepId,
    pub content: Vec<ContentBlock>,
    /// Model order. Defines the `Results` slots for this step. `calls[i].slot == i`.
    pub calls: Vec<ToolCallRef>,
    pub stop_reason: StopReason,
    pub source_deltas: Vec<Seq>,
}

/// What the model emitted. If the harness repairs malformed arguments before dispatch, the
/// repaired form appears on `JournalEvent::ToolCallDispatched`, never here — the surface shows
/// the model what it actually said.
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

/// Fills exactly one `Results` slot. Every dispatched *or skipped* call gets exactly one of
/// these — the paired-result rule (design.md 2.4, openclaw's synthetic results).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ToolResult {
    pub call: ToolCallId,
    pub step: StepId,
    /// Redundant with the assistant message's `calls[i].slot`; stored so the surface
    /// coordinate is derivable without walking the log. `validate()` checks agreement.
    pub slot: u16,
    pub outcome: ToolOutcome,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    Ok { content: Vec<ContentBlock> },
    /// The tool ran and failed. `class` comes from the central taxonomy (§6).
    Failed { class: ErrorClass, message: String },
    /// The tool never ran. Emitted so the transcript stays structurally paired.
    Synthetic { reason: SyntheticReason, message: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticReason {
    /// A queued steer message skipped the unstarted tail of the batch.
    SteeredAway,
    /// The turn was aborted (user interrupt, crash recovery).
    Aborted,
    /// The approval policy denied it.
    Denied,
    /// Approval was never answered within the orchestrator's window.
    ApprovalTimeout,
    /// The assistant message declaring this call ended at a length stop
    /// (`StopReason::MaxTokens`), so the WHOLE batch was discarded unexecuted.
    ///
    /// Streamed tool-call arguments can be valid-but-incomplete — pi's salvage hazard, where a
    /// truncated JSON fragment still parses and validates. Because no call in the message can
    /// be trusted, every one of them is voided, which is why this names the *batch* and not
    /// this call's arguments: in a three-call message where only the third was cut, the first
    /// two also get this reason, and a variant called `TruncatedArguments` would state
    /// something false about them (and inflate any replay that counts failure modes).
    TruncatedBatch,
}

/// Compaction and oversized-output eviction. Never mutates: appends a node that shadows or
/// replaces existing ones (dsh). The shadowed events stay in the log for replay and export.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Shadow {
    pub op: ShadowOp,
    pub replacement: ShadowReplacement,
    pub cause: ShadowCause,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShadowOp {
    /// Compaction: whole steps only.
    Replace { range: SurfaceRange },
    /// Eviction: one node, in place.
    Supersede { target: SurfaceKey },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "as", rename_all = "snake_case")]
pub enum ShadowReplacement {
    /// Renders as a user-role node. Used by compaction.
    User { content: Vec<ContentBlock> },
    /// Renders as a tool result for `call`. Required when superseding a `Results` slot, so
    /// eviction cannot break call/result pairing.
    ///
    /// Deliberately carries NEITHER an error flag NOR a call id. Eviction replaces an
    /// outcome's *rendering*, not the outcome: which call this answers and whether it failed
    /// are both facts about the superseded `ToolResult`, which stays their single source of
    /// truth. The projection inherits `call` and `is_error` together from the target (§6.1).
    /// Do not "fix" this by adding either field — two sources for one fact is how a failed
    /// `cargo build` came to project as a success, and how a supersede could once emit a
    /// `tool_result` whose id matched no `tool_use` (a hard provider 400).
    ToolResult { content: Vec<ContentBlock> },
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "cause", rename_all = "snake_case")]
pub enum ShadowCause {
    /// design.md 3.2, v1 tier: cheap pruning, no model call.
    Pruning { nodes_pruned: u32 },
    /// design.md 3.2, v1.1 tier: summary event shadowing a range.
    Summary { model: String, tokens_before: u64, tokens_after: u64 },
    /// design.md 3.4: full output stays in the log, preview + path go to the model.
    OversizedOutput { path: String, bytes: u64, tokens: u64 },
}
```

**Amended 2026-09-03 (skills-plan.md Task 18, Amendment 5 — `UserOrigin` gains `Skill`).** The
catalog and every expanded skill body ride `SurfaceEvent::UserMessage`, which is why this enum
grew and the surface set did not. **The closed surface stays at FIVE, and this is said in words
rather than left to be inferred from a count:** `SurfaceEvent::VARIANTS` is still `5`, `NAMES` is
unchanged, and `kind()`/`op()` gain no arm — exactly the standing `ContentBlock::Image` precedent
below, one enum over. A reader counting the two new `JournalEvent` variants (§4) plus this
`UserOrigin` variant is counting three additions to the vocabulary, **none** of which is a sixth
way for bytes to reach the model. `origin` is the honest record of *why* a user message exists;
adding a reason is not adding a surface.

**Amended 2026-09-02 (compaction-plan.md Task 15, [compaction.md](compaction.md) §4.2, §5.2 —
two vocabulary comments, no vocabulary).** `ShadowCause`'s first consumer landed and sharpened
what two of its members mean; the enum itself is byte-identical and `SCHEMA_VERSION` did not
move:

- **`Pruning` is retroactive *tool-output* eviction by age, not step dropping.** It supersedes
  the *bodies* of old `Results` nodes one at a time, exactly as design.md 3.4's oversized-output
  eviction does at write time — the same `Supersede` + preview + `Seq`-pointer mechanism, applied
  by age instead of by size. It never shadows an `AssistantMessage`, never removes a step, and
  therefore never touches the `Replace`/whole-step machinery at all. The tier that does address
  whole steps is `Summary`.
- **`nodes_pruned` is the batch total carried on every member of the batch, not a per-node
  count.** One prune pass supersedes N nodes and writes the same N into all N events, so a
  reader can recover "this was one decision" from any single event without joining across a
  `Seq` range. `SyntheticReason::TruncatedBatch` (§3.1) is the precedent: the same "the number
  describes the batch, the event is a member" shape, already in this vocabulary.

**And §2.2's whole-step ruling is upheld, not merely left untouched.** compaction.md §3.1 rules
whole-step granularity **final for that spec** and names the four corpus harnesses whose runtime
cut-snapping algorithms it makes unnecessary — the ruling's first real consumer chose it rather
than working around it, and item 2 of §2.1's list ("*here there is nothing to snap*") is now a
measured claim rather than a design intention. Recording that where the ruling lives is the
point: a ruling confirmed by its first consumer is evidence, and evidence belongs beside the
rule it confirms.

Neutral content (amended 2026-08-23, protocol-amendments-gui.md §2.2 — verbatim, doc comments
included):

```rust
/// A block of content within a message: rendered text, the model's private reasoning, or an
/// image the human supplied.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Text { text: String },
    Thinking { text: String, signature: Option<String> },
    /// An image, by reference. The BYTES ARE NOT HERE and never will be: `events.body` is a
    /// `TEXT` column in a `STRICT` table (server-crate.md §2.1), so an inline base64
    /// screenshot would be megabytes of JSON riding every projection, every `log/events` page,
    /// and every `stream/event` frame. The bytes live in the `blobs` table of the SAME
    /// database (§2.3), which keeps "one file is the whole truth" (server-crate.md §6.1).
    Image {
        /// Content address of the bytes: the lowercase hex SHA-256 of exactly what was
        /// stored. `events` neither computes nor validates it — this crate has no hasher and
        /// no clock, for the same reason (§1): every constructor stays a pure function of its
        /// arguments, so replay is bit-exact.
        hash: BlobHash,
        /// The media type the provider is told, e.g. `"image/png"`. A `String`, not an enum:
        /// `events` must not know what a dialect accepts, exactly as it must not interpret
        /// `ToolSchemaSnapshot::input_schema`. Derived from the bytes at ingest and refused
        /// there if unrecognized, so nothing reaches the log unverified.
        mime: String,
        /// Pixel width, measured from the bytes at ingest.
        width: u32,
        /// Pixel height, measured from the bytes at ingest.
        height: u32,
    },
}

/// A content address: lowercase hex SHA-256. A newtype rather than a `String` because a bare
/// string at this position invites a path or a URL, and neither is a content address — the
/// property that makes a blob deduplicable and a session copyable is that the name IS the
/// bytes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BlobHash(String);
```

> `ContentBlock::Image` is a change *within* the payload of existing surface bodies, not a sixth
> `SurfaceEvent`: `VARIANTS` stays 5, `NAMES` is unchanged, and `kind()`/`op()` gain no arm. The
> bytes live in `server`'s `blobs` table; `events` holds the address and nothing else, for the
> same reason it holds no clock — every constructor must stay a pure function of its arguments.
> The block is embedded in **four** of the five surface bodies (`UserMessage`,
> `AssistantMessage`, `ToolResult` via `ToolOutcome::Ok`, and `Shadow` via `ShadowReplacement`)
> and in `JournalEvent::SteeringEnqueued`. See
> [protocol-amendments-gui.md](protocol-amendments-gui.md) §2.

### 3.2 How "model-visible ⟺ logged" is enforced

The invariant has two halves, and they are enforced differently.

**(a) Everything model-visible is logged.** Six mechanisms, all machine-checkable. Six real
ones beat seven with a decorative entry — an earlier draft counted a `sealed::SurfacePayload`
marker trait here, but nothing was ever generic over it, so it constrained nothing and was
deleted. A guard that guards nothing is worse than no guard: it spends an auditor's trust.

1. **Split body.** `EventBody` is `Surface(SurfaceEvent) | Journal(JournalEvent)`. `project()`
   matches exclusively on `EventBody::Surface`; a journal-only log projects to a context with
   no nodes. This is a test, not a comment.
2. **Closed enum + census.** `SurfaceEvent` is not `#[non_exhaustive]`, carries
   `VARIANTS`/`NAMES` constants, and a `surface_set_is_closed` test asserts the exact list.
   Adding a variant fails the test and forces a spec update — the same discipline as the
   `ALLOWED` map in `scripts/check_boundaries.py`.
3. **No wildcard arms.** `kind()`, `op()`, and `project()`'s dispatch match `SurfaceEvent`
   exhaustively with no `_` arm, so a new variant is a compile error until it is placed.
4. **Derived coordinates and derived identity.** `op()` computes the coordinate from typed
   identity for four of the five variants — only `Shadow` carries an explicit op, because
   relocation *is* its payload — so nothing can place a node at an arbitrary coordinate.
   The same rule governs content: a `Shadow`'s `ToolResult` replacement carries neither `call`
   nor `is_error`, inheriting both from the node it supersedes, so a replacement cannot
   disagree with what it replaces.
5. **No public constructor for `ModelContext`.** Its fields are private, it has no
   `Deserialize` impl, and the only function returning one is `project(&EventLog)`. `core`,
   `providers`, and `server` therefore *cannot* hand a provider a context that is not a
   projection of a log — the invariant crosses crate boundaries by type, not by review.
6. **Provenance on every node.** Each `ContextNode` carries `source: Seq`. `ModelContext::
   sources()` plus a test asserting every source resolves inside the log gives a mechanical
   "every model-visible byte traces to a logged event".

**(b) The projection is a total function of the log.** No hidden state, no clock, no
configuration. `project(log)` is deterministic, and re-projecting a reloaded log yields an
identical `ModelContext`. This is the half that makes resume, fork, and the replay runner
(design.md 3.10) sound.

The converse — *logged ⟹ model-visible* — is deliberately false: journal events are logged and
invisible. dsh's phrasing "model-visible ⟺ logged" means "no model-visible state exists outside
the log", which is exactly (a) + (b). This spec uses that reading throughout.

**What `events` cannot enforce**, and must be enforced next door: that `providers` builds a
request *only* from `ModelContext` and never from a raw `&[Event]`. Mitigation: `providers`'
public request-building entry point takes `&ModelContext` and nothing else, and the crate never
imports `EventLog`. Worth a future lint in `check_boundaries.py` (§10, Q6).

---

## 4. Journal events

Log-only. Never model-visible. This is where every observation, decision, measurement, and
failure lands.

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum JournalEvent {
    // ---- session lifecycle ----
    SessionStarted {
        cwd: String,
        model: String,
        /// `Some` for a child session (design.md 2.9). Deferred capability; the link exists
        /// now so enabling subagents is not a log-format change.
        parent: Option<ParentLink>,
        /// `Some` when this session was forked from another at a point (design.md 4.4).
        forked_from: Option<ParentLink>,
    },
    SessionEnded { reason: SessionEndReason },
    /// The operator removed this session from the default listing (`session/delete`). NOTHING
    /// is deleted: the row, every event, `session/resume`, and `log/export` are all unchanged,
    /// and `session/list` can be asked for hidden sessions explicitly. Deletion of the FILE
    /// remains what it always was — the user's, with `rm` (gui.md §7.4).
    SessionHidden,

    // ---- turn / step lifecycle ----
    TurnStarted { turn: TurnId, trigger: TurnTrigger },
    TurnEnded { turn: TurnId, reason: TurnEndReason },
    StepStarted { step: StepId },
    StepEnded { step: StepId },

    // ---- model request / stream ----
    RequestStarted {
        step: StepId,
        model: String,
        /// Opaque digest of the exact cacheable prefix, computed by `core`. Used to attribute
        /// cache breaks; `events` never hashes anything.
        prefix_digest: String,
        params_digest: String,
    },
    RequestFinished { step: StepId, stop_reason: StopReason },
    RequestFailed { step: StepId, error: HarnessError },
    /// Durable and never dropped (dsh). `AssistantMessage.source_deltas` names the ones it
    /// was assembled from.
    StreamDelta { step: StepId, block: u32, delta: Delta },

    // ---- tools ----
    /// Logged *before* execution. `args` may differ from the assistant message's `args` if the
    /// orchestrator repaired them.
    ToolCallDispatched { call: ToolCallId, step: StepId, slot: u16, name: String, args: serde_json::Value },
    /// The call was never dispatched. MUST be followed by a synthetic `ToolResult`.
    ToolCallSkipped { call: ToolCallId, step: StepId, slot: u16, reason: SyntheticReason },
    /// Live-only progress. Never model content (openclaw's rule), never in `ModelContext`.
    ToolProgress { call: ToolCallId, message: String },
    ToolCallFinished { call: ToolCallId, duration_ms: u64 },

    // ---- approvals (design.md 2.5) ----
    ApprovalRequested { call: ToolCallId, summary: String, policy: String },
    ApprovalDecided { call: ToolCallId, decision: ApprovalDecision },

    // ---- steering (design.md 2.4) ----
    SteeringEnqueued {
        item: SteerItemId,
        channel: SteerChannel,
        drain: DrainMode,
        /// Held here so a crash between enqueue and drain does not lose operator input.
        content: Vec<ContentBlock>,
    },
    /// `into` is the `Seq` of the `UserMessage` surface event the item became.
    SteeringDrained { item: SteerItemId, into: Seq },
    SteeringDropped { item: SteerItemId, reason: String },

    // ---- errors & recovery (design.md 4.3) ----
    ErrorOccurred { error: HarnessError },
    RetryScheduled { attempt: u32, delay_ms: u64, error: HarnessError },
    RecoveryApplied { recovery: Recovery, detail: String },

    // ---- compaction / eviction bookkeeping (the shadow itself is a surface event) ----
    CompactionStarted { range: SurfaceRange, strategy: CompactionStrategy },
    CompactionCompleted { shadow: Seq },
    /// openclaw's audit-before-accept: the summary was produced and rejected; history intact.
    CompactionRejected { reason: String },

    // ---- measurement (design.md 3.10) ----
    Metric { sample: MetricSample },

    // ---- child sessions (design.md 2.9, deferred capability, vocabulary reserved) ----
    ChildSpawned { child: SessionId, call: ToolCallId },
    ChildSettled { child: SessionId, outcome: ChildOutcome },
}
```

**Amended 2026-09-03 (skills-plan.md Task 18, Amendment 5 — the journal-event census moves
`current -> current+2`).** The block above is abridged and has been since it was written; what
this amendment records is the *census*, which is the thing a reader can check. skills.md §8.2 adds
**two** `JournalEvent` variants and no more:

- **`SkillIndexed { roots, listed, skipped }`** — one per session, written when the index is
  scanned. Carries `ScannedRootRecord`/`SkillRecord`/`SkillSkipRecord`, so the honesty vocabulary
  of skills.md §2.5 (*why* a candidate was not listed) is in the log rather than only on a wire
  response that nobody replays.
- **`SkillExpanded { name, root_rank, path, ... }`** — one per invocation, written when a body is
  host-expanded into a `UserMessage`.

**Stated as a delta, not as a pair of literals, and deliberately so** (skills.md Amendment 5's own
wording): five sibling capabilities were specified concurrently with this one and several move this
same constant, so the absolute is not knowable from the spec — read `JournalEvent::VARIANTS`
(`crates/events/src/journal.rs`) and add two. *Derived, measured at `058fb23`: **31 -> 33**, with
the 31 being diffs' 30 plus todo's `TodoUpdated`. The absolute will move again as MCP lands; the
delta will not.*

**And the closed surface is unchanged, in words:** neither new variant is a `SurfaceEvent`, and
`project()` continues to ignore both, exactly as it ignores every other journal event
(`crates/events/src/projection.rs`). `SurfaceEvent::VARIANTS` is `5` before this change and `5`
after it. This sentence exists because a reader who has just counted two new event types and one
new `UserOrigin` variant (§3.1) is entitled to be told, rather than to infer, that none of the
three widened the model-visible surface.

Supporting types (abridged; full forms in the plan):

```rust
pub struct ParentLink { pub session: SessionId, pub at: Seq }

#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delta {
    Text { text: String },
    Thinking { text: String },
    /// Partial JSON for a tool call's arguments, as it streams.
    ToolArgs { call: ToolCallId, json_fragment: String },
}

pub enum TurnTrigger { UserInput, FollowUp, Resume, Replay }
pub enum TurnEndReason { Completed, Aborted, Error, MaxSteps, /* appended by crash recovery only */ Interrupted }
pub enum SessionEndReason { Closed, Aborted, Error }
pub enum ApprovalDecision { AllowOnce, AllowAlways, Deny, Cancelled, TimedOut }
pub enum SteerChannel { Steer, FollowUp }
pub enum DrainMode { All, OneAtATime }
pub enum CompactionStrategy { Prune, Summarize }
pub enum ChildOutcome { Completed, Failed, Aborted }
```

`TurnEndReason::Interrupted` is reserved for crash recovery: no loop path emits it, so its
presence in a log unambiguously means "the process died mid-turn" (dsh's rule — recovery
appends, never truncates).

### 4.1 Error taxonomy (design.md 4.3)

```rust
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    RateLimit, Overloaded, Timeout, Transport, Auth,
    ContextOverflow, ProviderRefusal, InvalidRequest,
    ToolFailure, SandboxDenied, ApprovalDenied, Internal,
}

/// The five recoveries named in design.md 4.3.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Recovery { Retry, Rotate, FallBack, Compress, Abort }

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct HarnessError {
    pub class: ErrorClass,
    /// What the harness decided to do. Recorded, not computed here — the policy is `core`'s.
    pub recovery: Recovery,
    pub message: String,
    /// Provider-supplied `retry-after`, verbatim. Data, not a tuned constant.
    pub retry_after_ms: Option<u64>,
    pub source: ErrorSource,
}

#[serde(tag = "source", rename_all = "snake_case")]
pub enum ErrorSource {
    Provider { name: String, status: Option<u16> },
    Tool { name: String, call: ToolCallId },
    Sandbox { label: String },
    Harness,
}
```

`events` contains **no retry budget, no backoff base, no timeout**. Those live in `core` with
their incident comments, per AGENTS.md. `ErrorClass::default_recovery()` is deliberately *not*
provided: mapping class → recovery is policy.

### 4.2 Metrics (design.md 3.10)

```rust
#[serde(tag = "metric", rename_all = "snake_case")]
pub enum MetricSample {
    Tokens { model: String, input: u64, output: u64, cache_read: u64, cache_write: u64 },
    /// The cache-break instrumentation design.md 2.7 requires.
    CachePrefix { hit: bool, prefix_digest: String, break_reason: Option<CacheBreakReason> },
    Latency { phase: LatencyPhase, ms: u64 },
}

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

#[serde(rename_all = "snake_case")]
pub enum LatencyPhase { TimeToFirstToken, Request, ToolExecution, TurnTotal }
```

Tool-call counts are *not* a metric variant: they are derivable from `ToolCallDispatched`
events by the replay runner. Per design.md 1.7, additions must earn their place.

---

## 5. Ordering and causality

### 5.1 Three orders, deliberately distinct

| Order | Defined by | Authority for |
|---|---|---|
| **Log order** | `Seq`, minted by the single writer | durability, replay input, "what happened when" |
| **Surface order** | `SurfaceKey` | what the model sees |
| **Causal order (≺)** | typed references between events | which log orders are *valid* |

Wall-clock `Timestamp` is authority for nothing; it is telemetry.

### 5.2 The causal order

`a ≺ b` (a must precede b in any valid log) exactly when one of these holds:

1. `a` is `SessionStarted`; `b` is anything else in the session.
2. `a` is `Preamble`; `b` carries a `StepId`.
3. `a` is `TurnStarted(t)` and `b` is in turn `t`; or `b` is `TurnEnded(t)` and `a` is in turn
   `t`. Same for `StepStarted`/`StepEnded`.
4. `a` is `AssistantMessage(s)` and `b` is `ToolCallDispatched`/`ToolCallSkipped` for a call
   listed in `s.calls`.
5. `a` is `ToolCallDispatched(c)` or `ToolCallSkipped(c)`; `b` is `ToolResult(c)`.
6. `a` is `ApprovalRequested(c)`; `b` is `ApprovalDecided(c)`; both ≺ `ToolResult(c)`.
7. `a` is `StreamDelta` listed in `b.source_deltas` for `b = AssistantMessage`.
8. `a` is a surface event whose key is inside a `Shadow`'s range/target; `b` is that `Shadow`.
9. `a` is `SteeringEnqueued(i)`; `b` is `SteeringDrained(i)`, and `b`'s `into` event ≺ `b`.

Everything else is **concurrent**. The single writer serializes concurrent events into some
linear extension of ≺; which one it picks depends on real-world timing (which of two overlapped
tools finished first) and is not reproducible — nor does it need to be.

### 5.3 The determinism theorem

> **Projection determinism.** Let `E` be a set of events and `L₁`, `L₂` two linear extensions
> of ≺ over `E` (differing only in seq assignment). Then
> `project(L₁).model_view() == project(L₂).model_view()`.

**The theorem is stated over the model view, and it has to be.** `ContextNode::source` names
the log position that produced the node, and log positions are *precisely* what differs between
two linear extensions: when two concurrent tool results swap arrival order, the same surface
node carries `Seq(k)` in `L₁` and `Seq(k+1)` in `L₂`. Full-struct equality over `ModelContext`
is therefore unsatisfiable here — an earlier draft of this spec asserted it anyway, which was
simply a false claim. The payload of the theorem is *the model cannot tell which of two
concurrent tools finished first*, not that the harness's bookkeeping is identical. `ModelView`
(§6) is exactly "everything the model would receive, and nothing else", so it is the right
equality for that claim and it is a type, not a test convention.

Sketch:

- Node coordinates come from `SurfaceEvent::op()`, a pure function of the event payload. No
  coordinate depends on `Seq`.
- Node ordering is by `SurfaceKey`, which is a total order.
- Node *bodies* are pure functions of the event payload. The only `Seq`-derived field on a node
  is `source`, which `ModelView` excludes.
- The only place `Seq` enters the projection is shadow resolution ("the node at a contested key
  is the one from the highest-seq event"). Contests are impossible by construction:
  - `EventLog::append` rejects a second `Append` at an occupied key (`KeyOccupied`),
  - rejects a `Supersede` whose target is already superseded (`AlreadySuperseded`),
  - rejects a `Replace` whose range is already fully covered by an existing shadow
    (`RangeAlreadyShadowed`),
  - and requires a shadow's range/target to name keys **already present in the log**, which by
    rule 8 makes every shadow causally after everything it touches.
  Nested compaction (a later, wider range covering an earlier summary) is still legal and
  unambiguous: the earlier summary's key is inside the later range, and rule 8 orders them.

This is the precise sense in which design.md 2.3's "events must be order-independent" holds. It
is *not* the stronger claim that the log itself is commutative or that two live runs produce
identical logs — see §10 Q1.

### 5.4 Replay exactness

Because coordinates are derived, timestamps are supplied, and no event body is computed from
ambient state, replaying a persisted log through `EventLog::append_event` reconstructs a
byte-identical event set, and `project()` over it reconstructs a byte-identical `ModelContext`.
That is the property the replay runner (design.md 3.10) rests on.

This is the **stronger** claim of the two, and it uses full `ModelContext` equality —
provenance included. It can, because replay reconstructs the *same* log with the *same* `Seq`
assignment, so `source` is identical node for node. The two claims are complementary and
neither subsumes the other:

| Claim | Same event set, different `Seq` assignment | Equality used |
|---|---|---|
| §5.3 Projection determinism | yes — the point of the theorem | `ModelView` (provenance excluded) |
| §5.4 Replay exactness | no — identical log, identical `Seq`s | `ModelContext` (provenance included) |

---

## 6. The projection

```rust
/// Model-visible context. No public constructor, no `Deserialize`: the only way to obtain one
/// is `project()`. That is how the closed-surface invariant crosses crate boundaries.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelContext { /* private */ }

#[derive(Clone, PartialEq, Debug)]
pub struct ContextNode { /* private */ }

/// Serializable because `protocol`'s `ContextNodeView` embeds it (server spec §5.7); the
/// closed-surface invariant is about `ModelContext` having no public constructor and no
/// `Deserialize`, not about one node body's shape.
///
/// WIRE FORMAT — internally tagged on `"role"`, snake_case. The tag names this enum's axis of
/// variation (which role the node plays in the transcript), matching how every other tagged
/// enum here is named: `"status"`, `"cause"`, `"metric"`, `"repair"`. Renaming a variant or a
/// field is a protocol change, not a refactor.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum NodeBody {
    User { content: Vec<ContentBlock> },
    Assistant { content: Vec<ContentBlock>, calls: Vec<ToolCallRef> },
    ToolResult { call: ToolCallId, content: Vec<ContentBlock>, is_error: bool },
}

impl ModelContext {
    pub fn system_prompt(&self) -> Option<&SystemPrompt>;
    pub fn tools(&self) -> &[ToolSchemaSnapshot];
    /// Sorted by `SurfaceKey`, ascending. The model's view, in order.
    pub fn nodes(&self) -> &[ContextNode];
    /// Number of `Shadow` events in the log — one per rewrite, **monotonic**, regardless of
    /// whether the resulting node survived a later, wider shadow. Lets a client distinguish
    /// tail growth from a rewrite and lets `core` attribute a cache break to
    /// `HistoryRewritten` (dsh's `replaceGeneration`).
    ///
    /// It is deliberately NOT a census of surviving shadow nodes: a second, wider compaction
    /// that swallows the first summary would leave such a count at 1, and a client caching on
    /// it would miss a rewrite that definitely happened — defeating the field's only purpose.
    /// A change detector that can fail to change is not a change detector.
    pub fn replace_generation(&self) -> u32;
    /// Every `Seq` that contributed a visible node. Provenance for the invariant test.
    pub fn sources(&self) -> impl Iterator<Item = Seq> + '_;
    /// Everything the model would receive, and nothing else — provenance excluded.
    /// The equality the determinism theorem (§5.3) is stated over.
    pub fn model_view(&self) -> ModelView<'_>;
}

/// An opaque comparison token: what the model sees, with the harness's bookkeeping stripped.
///
/// Deliberately minimal — private fields, no constructor, no accessors. It exists to make
/// §5.3 statable and testable, and it is *not* an alternative way to hand content to a
/// provider: `providers` takes `&ModelContext` (§6.2). Borrowing from a `ModelContext` that
/// only `project()` can produce, plus having no way back, is what keeps it from becoming a
/// closed-surface backdoor (§3.2 mechanism 6).
///
/// `PartialEq` but not `Eq`: `ToolCallRef::args` is a `serde_json::Value`, which is not `Eq`.
#[derive(Clone, PartialEq, Debug)]
pub struct ModelView<'a> { /* private: system_prompt, tools, nodes (key/body/shadowed), replace_generation */ }

impl ContextNode {
    pub fn key(&self) -> SurfaceKey;
    pub fn source(&self) -> Seq;
    pub fn body(&self) -> &NodeBody;
    /// `true` when this node was produced by a `Shadow`.
    pub fn shadowed(&self) -> bool;
}

/// Pure, total, deterministic. O(n log n) in log length.
pub fn project(log: &EventLog) -> ModelContext;
```

### 6.1 Contract

`project` is:

- **Pure** — no I/O, no clock, no allocation-order dependence, no configuration.
- **Total** — defined on every `&EventLog`, including malformed ones. A log missing its
  preamble projects to `system_prompt() == None`; a result with no matching call still
  projects (it just has a slot nobody references). Structural complaints are `validate()`'s
  job, so a broken session can still be *inspected* rather than being unrenderable.
- **Deterministic** — §5.3.
- **Shadow-respecting** — a node whose key is inside a `Replace` range from a higher-seq event
  is dropped; a node whose key is the `target` of a `Supersede` from a higher-seq event is
  replaced in place.
- **Pairing-preserving** — since `Replace` ranges are whole steps and `Supersede` replaces a
  `Results` slot with another tool result, no reachable projection can show an assistant tool
  call without its result, or a result without its call. This holds only because
  `AppendError::AppendIntoShadowedRange` (§7) exists: without it a node appended *after* a
  `Replace`, with a key inside that range, outlives the shadow (the projection's "higher seq
  wins" rule correctly declines to cover it) and surfaces next to the summary — a visible tool
  result whose call was compacted away. The rejection is what makes this bullet true.
- **Outcome-preserving** — superseding a tool result never changes whether the call failed.
  `is_error` is inherited from the superseded event, so an oversized *failed* result evicts to
  a preview that is still an error. Getting this wrong makes a failed build read as a
  successful one, which is worse than losing the output entirely.
- **Journal-blind** — adding, removing, or reordering journal events never changes the output.

Algorithm (v1, straightforward — optimize only with a benchmark):

1. Walk the log once, collecting `(Seq, &SurfaceEvent)`.
2. Build the shadow set: for each `Shadow`, record its range/target and its `Seq`.
3. For each non-`Shadow` surface event: compute `op().key()`; drop it if some shadow with a
   higher `Seq` covers that key; otherwise emit a node.
4. For each `Shadow`: emit its replacement node at `op().key()`, unless a *wider*, higher-seq
   shadow covers that key. A `ShadowReplacement::ToolResult` is reachable only under
   `Supersede` — `append` rejects a `Replace` carrying one (`ReplacementRoleMismatch`) — and
   inherits **both `call` and `is_error()`** from the superseded target event; the replacement
   carries neither. Both unreachable corners (a `Replace` with a `ToolResult` replacement, a
   target that cannot be resolved) fall back to an empty call id and `false`: `project` stays
   total rather than panicking, but neither is a live path.
5. Sort nodes by `SurfaceKey`. Extract the preamble. `replace_generation` = **the number of
   `Shadow` events in the log**, not the number that produced a surviving node. Monotonic by
   construction, per the contract in §6.

### 6.2 Where it lives, who consumes it

`events::project` — the crate has no internal deps, so every consumer can reach it.

- `core` calls `project` before each model request and hands the `ModelContext` to `providers`.
- `providers` translates `ModelContext` → provider wire format (grouping consecutive
  `NodeBody::ToolResult` nodes into one Anthropic user message, etc.).
- `server` calls `project` to answer client queries and to serve the replay runner.
- Context experiments (design.md 2.1) are *alternative projections over the same log*. v1 ships
  one; the signature is deliberately `fn(&EventLog) -> ModelContext` so a second can sit beside
  it without touching the vocabulary.

---

## 7. The log

```rust
/// In-memory materialization of one session's log, plus the indexes needed to reject illegal
/// appends in O(log n). The `server` crate persists it; `events` never touches a disk.
pub struct EventLog { /* private */ }

impl EventLog {
    pub fn new(session: SessionId) -> Self;
    /// Mints the next `Seq` and appends. The only mutator. Callers never choose a `Seq`.
    pub fn append(&mut self, at: Timestamp, body: EventBody) -> Result<Seq, AppendError>;
    /// Replay/load path: the event's `Seq` must equal the next expected one.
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
    /// A second `Preamble`. The cache prefix is frozen at session start (design.md 2.7).
    PreambleAlreadyPresent,
    /// Any surface event before the preamble.
    PreambleMissing,
    /// Two `Append`s at the same `SurfaceKey`.
    KeyOccupied { key: SurfaceKey, held_by: Seq },
    /// `ToolResult` for a call that was never dispatched or skipped.
    UnknownCall { call: ToolCallId },
    /// A second `ToolResult` for the same call.
    DuplicateResult { call: ToolCallId },
    /// A `ToolResult` landing at a different coordinate than its dispatch declared. Left
    /// unchecked this is a second route to an unanswerable call: a `Replace` legally covers
    /// the *claimed* step while the call was dispatched elsewhere, and the pending result then
    /// hits `AppendIntoShadowedRange` forever. `ReplaceAcrossOpenCall` (§7) only guards the
    /// dispatch step, so this check is what makes that guard total.
    ResultCoordinateMismatch { call: ToolCallId, expected: SurfaceKey, found: SurfaceKey },
    /// `AssistantMessage` where `calls[i].slot != i`.
    SlotNotDense { index: usize, slot: u16 },
    /// A shadow naming a key/range with no events yet — would break causal rule 8.
    ShadowTargetMissing { key: SurfaceKey },
    /// `Supersede { target: SurfaceKey::Preamble }` — the one shadow the type system does not
    /// forbid on its own. Rewriting the frozen system prompt would break cache-prefix
    /// stability (design.md 2.7) and the AGENTS.md hard rule. See §2.1 note 3.
    PreambleUnshadowable,
    AlreadySuperseded { key: SurfaceKey },
    RangeAlreadyShadowed { range: SurfaceRange },
    /// A non-`Shadow` surface event whose key falls inside an existing `Replace` range. Its
    /// `Seq` is higher than the shadow's, so the projection would *not* hide it and it would
    /// surface beside the summary — breaking §6.1's pairing guarantee. `Shadow` events are
    /// exempt: a widening compaction legitimately places its summary inside the earlier range.
    AppendIntoShadowedRange { key: SurfaceKey, shadowed_by: Seq },
    /// A `Replace` whose range contains a **declared-or-dispatched but unanswered** call
    /// (widened from "dispatched-but-unanswered" 2026-09-02, compaction-plan.md Task 1,
    /// [compaction.md](compaction.md) §3.3, closing server-crate.md §4.2a). The pending
    /// `ToolResult` would land inside the shadowed range and be rejected by
    /// `AppendIntoShadowedRange`, stranding the call in `open_calls` forever — a log that can
    /// never satisfy `validate()`. Compaction must snap its cut so no open call crosses it
    /// (pi, openclaw, and dsh all enforce the same rule); this makes violating it loud.
    ///
    /// Check 6c now consults `open_calls ∪ declared_calls`: `EventLog` carries a
    /// `declared_calls: BTreeMap<ToolCallId, StepId>` populated when an `AssistantMessage` is
    /// appended and drained at the same point `open_calls` is. A call declared by an
    /// `AssistantMessage` but never dispatched — server-crate.md §4.2a's case (b) — was
    /// previously invisible to this check, so a `Replace` over its step succeeded and recovery's
    /// later `ToolResult` was unrepairable. **Same variant, same payload, widened meaning: no
    /// new `AppendError` member and no `SCHEMA_VERSION` bump**, which is what let the fix land
    /// eight tasks before anything served `turn/compact`.
    ReplaceAcrossOpenCall { range: SurfaceRange, call: ToolCallId },
    /// The replacement's role does not match what it replaces. One rule, both shadow ops:
    /// superseding a `Results` slot requires `ShadowReplacement::ToolResult`; **everything
    /// else — superseding a non-`Results` node, and every `Replace` — requires `User`.**
    /// A compaction summary is prose, not a tool result: a `ToolResult` node placed at a
    /// range head has no preceding tool call, which is a pairing violation (§6.1).
    ReplacementRoleMismatch { key: SurfaceKey },
    /// `append_event` with a non-contiguous `Seq`.
    SeqOutOfOrder { expected: Seq, found: Seq },
    /// An event for a different session.
    WrongSession,
}
```

`append` enforces the cheap, incremental invariants — the ones that must hold *before* the
event is durable, so a bad append is a caught bug rather than a corrupt log. The expensive
whole-log ones live in `validate()`.

The division rests on one **precondition, and it is load-bearing: every path into an `EventLog`
goes through `append` or `append_event`** — `read_jsonl` and the server's SQLite load included.
`EventLog`'s fields are private and those two are its only mutators, so the precondition holds
by construction today. Given it, an invariant checked there is total and re-checking it in
`validate()` would be unreachable code. `validate()`
therefore covers only what a single append genuinely cannot see: facts that depend on events
that may not have arrived yet (an unanswered call), or on cross-references resolved after the
fact (`source_deltas`, steer links). Do not mirror an `AppendError` as a `LogViolation`.

```rust
#[derive(Clone, PartialEq, Debug)]
pub enum LogViolation {
    MissingPreamble,
    /// An assistant tool call with no `ToolResult`. The paired-result rule (design.md 2.4).
    UnansweredCall { step: StepId, call: ToolCallId },
    /// A `ToolResult` whose call appears in no assistant message.
    OrphanResult { call: ToolCallId },
    /// A `ToolResult`'s coordinate disagrees with the assistant message that declared the call.
    /// Both halves of the coordinate are carried so the message can never read "slot 1 but
    /// slot 1" when it is the *step* that differs. (Append already forces the result to match
    /// its **dispatch**; this catches a dispatch that disagreed with the assistant message.)
    SlotMismatch {
        call: ToolCallId,
        declared_step: StepId, declared_slot: u16,
        actual_step: StepId, actual_slot: u16,
    },
    /// `ToolCallSkipped` with no synthetic result (openclaw's rule).
    SkippedWithoutSyntheticResult { call: ToolCallId },
    /// A step carrying events with no `StepStarted`, or a turn never closed.
    UnopenedStep { step: StepId },
    UnclosedTurn { turn: TurnId },
    /// `AssistantMessage.source_deltas` naming a `Seq` that is not a `StreamDelta` of that step.
    DanglingSourceDelta { step: StepId, seq: Seq },
    /// `SteeringDrained.into` pointing at something other than a `UserMessage`.
    BadSteerLink { item: SteerItemId, into: Seq },
    // NO `SeqNotContiguous`. Contiguity is an `AppendError` (`SeqOutOfOrder`) and `append` /
    // `append_event` are the only ways an `EventLog` is built, so a non-contiguous one cannot
    // exist and the check would be unreachable. Deleted deliberately — see §10 Q10 before
    // re-adding it.
}

/// Whole-log structural check. Run on import (Claude Code session importer, design.md 3.9),
/// on crash recovery, and in tests. Never on the hot path.
pub fn validate(log: &EventLog) -> Result<(), Vec<LogViolation>>;
```

Crash recovery is an *append*, never a truncation: if the tail shows an open turn, the server
appends `TurnEnded { reason: Interrupted }` and, for each dispatched-but-unanswered call, a
synthetic `ToolResult { Synthetic { Aborted, .. } }`. That is a `server` behavior; `events`
just makes it expressible and `validate()` makes it checkable.

---

## 8. Serialization and storage

### 8.1 Envelope

```rust
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: Seq,
    pub session: SessionId,
    pub at: Timestamp,
    pub body: EventBody,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventBody {
    Surface(SurfaceEvent),
    Journal(JournalEvent),
}

impl Event {
    /// Stable string for the SQLite `kind` column and for metrics grouping.
    pub fn kind(&self) -> &'static str;
    pub fn surface(&self) -> Option<&SurfaceEvent>;
    pub fn is_surface(&self) -> bool;
    pub fn turn(&self) -> Option<TurnId>;
    pub fn step(&self) -> Option<StepId>;
}
```

Encoding rules:

- `EventBody` is externally tagged (`{"surface": {...}}` / `{"journal": {...}}`); the inner
  enums are internally tagged on `"type"`. The split is visible in the JSON, so a human reading
  a `jsonl` export can see at a glance which lines touched the model.
- `deny_unknown_fields` on `Event`. Pre-1.0 we fail loud rather than silently dropping data.
- **No `HashMap`/`HashSet` in any serialized type.** Use `Vec` or `BTreeMap`, so serialization
  is byte-deterministic — a prerequisite for digesting a log and for `jsonl` diffing.
- Field order is declaration order and is part of the format for diffing purposes; don't
  reorder fields casually.
- `Deserialize` is derived everywhere **except** `SurfaceRange`, whose hand-written impl routes
  through `SurfaceRange::new` so an inverted range cannot enter through a jsonl line or a
  SQLite row. See §2.2 for when a type earns that treatment.

### 8.2 Schema version

```rust
/// Bumped on ANY change to the event vocabulary. Pre-1.0 there are no migrations: a session
/// whose header names a different version is rejected outright (dsh's SESSION_FORMAT_VERSION
/// stance, and design.md 4.5's "no compatibility promises").
pub const SCHEMA_VERSION: u32 = 5;   // 0 -> 1: SyntheticReason::TruncatedBatch (§3.1)
                                     // 1 -> 2: ContentBlock::Image (§3.1)
                                     // 1 -> 2: JournalEvent::SessionHidden (§4), batched into
                                     //         the same bump (protocol-amendments-gui.md §6.2)
                                     // 2 -> 3: JournalEvent::WorkspaceSnapshotted (diffs.md §4.2)
                                     // 3 -> 3: compaction changed it by ZERO — see below
                                     // 3 -> 4: JournalEvent::TodoUpdated (todo.md §4.2, §7)
                                     // 4 -> 5: UserOrigin::Skill + JournalEvent::SkillIndexed
                                     //         + JournalEvent::SkillExpanded (skills.md §4.4,
                                     //         §8.2) — alone at its position, not batched
```

*Amended 2026-09-02 (todo-plan.md Task 11, Amendment 6).* The `3 -> 4` line is the todo tool's
mirror event and nothing else: **one** additive `JournalEvent` variant, no surface variant, no
field on an existing one, no `AppendError` arm. **This ledger records absolutes by construction**
— it is the one place in this repo where a literal is the correct form, because the whole point
is the sequence — so the line is written from the value Task 1 actually **reached**, read off the
tree, not from the `3 -> 4` its plan happened to be drafted against; that they coincide is a fact
about landing order, not a prediction that was allowed to stand. *(The declaration's own literal
was still `2` here until this amendment, three bumps after it stopped being true — corrected in
the same pass, and noted rather than silently fixed, because a stale absolute beside a live
ledger is exactly the failure this block exists to prevent.)*

*Concurrency note, same day: [skills.md](skills.md)'s item landed into this tree during todo's own
closure pass and took the constant **4 → 5** (`UserOrigin::Skill`, `JournalEvent::SkillIndexed`,
`JournalEvent::SkillExpanded`). **That ledger line is skills' closure task to write, not this
one's** — a plan does not write a sibling's row — so the declaration above is this item's landing
snapshot and is one behind the tree until that task runs. Recorded here so the gap is a known
handover rather than the stale literal this amendment just finished correcting.*

*Handover accepted 2026-09-03 (skills-plan.md Task 18, Amendment 5). The `4 -> 5` line is now
written, and the declaration's own literal moved with it — read off `crates/events/src/lib.rs` at
`058fb23`, not carried over from a plan's draft. **Three additions, one bump, and the surface
untouched:** `UserOrigin::Skill` (§3.1) plus `JournalEvent::SkillIndexed`/`SkillExpanded` (§4),
with their supporting `ScannedRootRecord`/`SkillRecord`/`SkillSkipRecord`. Purely additive again,
so a v4 body still decodes under v5 types — and, again, a pre-existing session's header names
schema 4 and is rejected outright on `session/resume` regardless, which is the documented pre-1.0
cost (skills.md §9). **This is the fourth consecutive additive bump relying on the ungated
`log/events` / `stream/subscribe` gap** the paragraph below counts at three; skills.md §12 raises
no new question about it and closes none, so the count is simply one higher and the reprieve has
held a fourth time. The gap's own escalation ladder is unchanged, and nothing in this handover
fixes it either. MCP is expected to move the constant again after this line was written, so the
literal above is honest **as of `058fb23`** and the ledger — not the literal — is the durable
record.*

*Amended 2026-09-25 (auto-mode-plan.md Tasks 4 and 11).* **`9 -> 10`: `PermissionMode::Auto`**
(auto-mode.md §8.1). One new enum value in the log vocabulary: no new `JournalEvent` (still 38),
no surface variant (still 5), no field. `PROTOCOL_VERSION` moved 21 → 22 in the same commit,
because `PermissionMode` is on the wire. The historical delta pins in `surface.rs`, `hooks.rs`
and `protocol/src/lib.rs` were extended by one step. The declaration above still shows `5`; the
live value (`crates/events/src/lib.rs`) is **10**, and the `5 -> 9` lines belong to the items
that made them (permission modes took 7 → 8, concurrent turns 8 → 9) — this amendment writes only its own
line. Additive again, so the ungated `log/events` / `stream/subscribe` reprieve described below
has held once more.

**It is the third consecutive additive bump relying on the ungated
`log/events` / `stream/subscribe` gap**, and the count is recorded here so it is visible rather
than rediscovered: protocol-amendments-gui.md Q11 found the gap, diffs.md §10 Q9 recorded the
second, and [todo.md](todo.md) §11 Q7 is this one. Every one of the three has been purely
additive, so an older body still decodes under the newer types and the reprieve has held. **The
first non-additive bump turns a refusal into a silent misread** — counting it a third time
without fixing it *is* the observation, and nothing in this amendment fixes it.

*Amended 2026-09-02 (compaction-plan.md Task 15).* The last line is not a typo. Compaction —
the whole of it, both tiers, the wire method and the capability flip — moved this constant by
**nothing**: it added no `SurfaceEvent` variant, no `JournalEvent` variant, no `ShadowCause`
variant, no `CompactionStrategy` variant, no `AppendError` variant, and no field on any of them.
Two doc comments in this document changed (§3.1's `ShadowCause` note and §7's
`ReplaceAcrossOpenCall`) and a doc comment is not vocabulary. It is the first amendment since
protocol-amendments-gui.md to change the **wire** (`PROTOCOL_VERSION` current+1) without
touching the **event vocabulary** at all, which is exactly the separation this constant exists
to express — recorded here because "unchanged" leaves no trace anywhere else, and an absence
nobody wrote down reads later as an oversight.

The version lives in the session header (a `server` concern: a `sessions` table column, and the
first line of a `jsonl` export), **not** on every event. Rationale: it is a property of a log,
not of an event, and repeating it 10⁵ times is pure waste.

Evolution policy while pre-1.0: add/rename/remove freely, bump `SCHEMA_VERSION`, and let old
logs be unreadable. Once real replay corpora exist (imported Claude Code sessions, design.md
3.9), promote the importer to a versioned reader — an explicit, later decision.

### 8.3 What the SQLite layer (in `server`, not in scope here) gets

```rust
/// Column-shaped view of an event. `server` maps this onto:
///   CREATE TABLE events(
///     seq INTEGER PRIMARY KEY, session TEXT NOT NULL, at INTEGER NOT NULL,
///     kind TEXT NOT NULL, surface INTEGER NOT NULL,
///     turn INTEGER, step INTEGER, lane INTEGER, slot INTEGER,
///     body TEXT NOT NULL);
///   CREATE INDEX events_surface ON events(session, surface, turn, step, lane, slot);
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
    pub body: String, // serde_json of `EventBody`
}

impl Event {
    pub fn to_row(&self) -> Result<EventRow<'_>, serde_json::Error>;
}

pub fn row_to_event(
    seq: u64, session: &str, at: u64, body_json: &str,
) -> Result<Event, serde_json::Error>;

/// `jsonl export` (design.md 3.1). One `Event` per line, log order.
pub fn write_jsonl<W: std::io::Write>(log: &EventLog, w: &mut W) -> std::io::Result<()>;
pub fn read_jsonl<R: std::io::BufRead>(session: SessionId, r: R) -> Result<EventLog, JsonlError>;
```

Why these columns exist:

- `kind` + `surface`: the server can answer "give me the surface events for this session" with
  an indexed scan and zero JSON parsing — the projection's hot input.
- `turn/step/lane/slot`: `ORDER BY` reproduces `SurfaceKey` order in SQL, so a client can page
  the model-visible history without materializing the whole log.
- `body` as JSON text: pre-1.0, schema churn must not require a migration per field.

What the server owns and `events` deliberately does not: the single-writer lock, transactions,
batching, WAL config, the `sessions` table (id, cwd, schema version, parent/fork lineage,
created/updated), and compression.

---

## 9. Worked examples

### 9.1 A turn with two overlapped tool calls

Operator types "fix the failing test". The model emits `read` (slot 0) then `bash` (slot 1);
`bash` needs approval and *still* finishes first.

| Seq | Body | Surface key |
|---|---|---|
| 0 | `Journal SessionStarted{cwd, model, parent:None}` | — |
| 1 | `Surface Preamble{system_prompt, tools:[read,write,edit,bash,grep,glob]}` | `Preamble` |
| 2 | `Journal TurnStarted{turn 0, UserInput}` | — |
| 3 | `Journal StepStarted{(0,0)}` | — |
| 4 | `Surface UserMessage{step (0,0), slot 0, Human, "fix the failing test"}` | `(0,0)/Prelude/0` |
| 5 | `Journal RequestStarted{(0,0), prefix_digest:"a1…"}` | — |
| 6 | `Journal Metric{CachePrefix{hit:false, break_reason:Some(FirstRequest)}}` | — |
| 7–19 | `Journal StreamDelta{…}` ×13 | — |
| 20 | `Surface AssistantMessage{step (0,0), calls:[read#0, bash#1], ToolUse, source_deltas:[7..=19]}` | `(0,0)/Assistant/0` |
| 21 | `Journal ToolCallDispatched{read, slot 0}` | — |
| 22 | `Journal ToolCallDispatched{bash, slot 1}` | — |
| 23 | `Journal ApprovalRequested{bash, "cargo test"}` | — |
| 24 | `Journal ApprovalDecided{bash, AllowOnce}` | — |
| 25 | **`Surface ToolResult{bash, step (0,0), slot 1, Ok}`** | `(0,0)/Results/1` |
| 26 | `Journal ToolCallFinished{bash, 8140ms}` | — |
| 27 | **`Surface ToolResult{read, step (0,0), slot 0, Ok}`** | `(0,0)/Results/0` |
| 28 | `Journal Metric{Tokens{…}}` | — |
| 29 | `Journal StepEnded{(0,0)}` | — |

Note seq 3 before seq 4: **`StepStarted` opens the step before any event carrying that
`StepId`, the triggering user message included.** It reads backwards — the message is what
causes the turn — but every event tagged `(0,0)` is inside step `(0,0)`, and `validate()`'s
`UnopenedStep` rule enforces exactly that. This table is copied verbatim into test fixtures
(plan Task 5 test 6, Task 6 test 1), so the ordering here is normative, not illustrative.

`project()` output, ordered by `SurfaceKey`:

```
Preamble            system prompt + 6 tool schemas
(0,0)/Prelude/0     User      "fix the failing test"
(0,0)/Assistant/0   Assistant text + calls [read, bash]
(0,0)/Results/0     ToolResult(read)     <- logged LAST, shown FIRST
(0,0)/Results/1     ToolResult(bash)
```

The model sees results in its own call order regardless of completion order. Swap seq 25 and
27 — a perfectly valid alternative linear extension of ≺ — and the model view is identical
(§5.3). This is the property design.md 2.3 demands, and the headline test in the plan is
exactly this permutation. Note what *does* legitimately differ between the two logs: each
result node's `source` — `Seq(25)` vs `Seq(27)` for `bash`. That is the harness's record of
when it learned the result, not something the model ever sees, which is why the theorem is
stated over `ModelView` rather than over `ModelContext`.

### 9.2 The same turn, steered away mid-batch

A steer message lands after `read` is dispatched but before `bash` starts.

| Seq | Body | Surface key |
|---|---|---|
| 20 | `Surface AssistantMessage{step (0,0), calls:[read#0, bash#1], ToolUse}` | `(0,0)/Assistant/0` |
| 21 | `Journal ToolCallDispatched{read, slot 0}` | — |
| 22 | `Journal SteeringEnqueued{item s1, Steer, OneAtATime, "check the fixtures first"}` | — |
| 23 | `Journal ToolCallSkipped{bash, slot 1, SteeredAway}` | — |
| 24 | **`Surface ToolResult{bash, slot 1, Synthetic{SteeredAway, "Skipped due to a queued user message."}}`** | `(0,0)/Results/1` |
| 25 | `Surface ToolResult{read, slot 0, Ok}` | `(0,0)/Results/0` |
| 26 | `Journal StepEnded{(0,0)}` | — |
| 27 | `Journal StepStarted{(0,1)}` | — |
| 28 | **`Surface UserMessage{step (0,1), slot 0, Steer, "check the fixtures first"}`** | `(0,1)/Prelude/0` |
| 29 | `Journal SteeringDrained{item s1, into: Seq(28)}` | — |

Projection:

```
(0,0)/Assistant/0   Assistant + calls [read, bash]
(0,0)/Results/0     ToolResult(read)          Ok
(0,0)/Results/1     ToolResult(bash)          is_error, "Skipped due to a queued user message."
(0,1)/Prelude/0     User "check the fixtures first"
```

The same machinery covers a second, provider-driven case with a different reason. When a
response ends at a length stop, `providers` emits a typed retraction and `core` voids the whole
batch — no call in a truncated message can be trusted, since streamed argument JSON can be
valid-but-incomplete. Each declared call then gets
`ToolResult { outcome: Synthetic { TruncatedBatch, .. } }` at its declared slot, exactly as
above. The pairing rule is identical; only the reason differs, and it differs *honestly*, so a
replay can tell "the operator interrupted" from "the model ran out of tokens mid-call".

Both slots are filled, so the transcript is structurally valid for the provider and for the
prefix cache — openclaw's rule, made mandatory by `AppendError::UnknownCall` +
`LogViolation::SkippedWithoutSyntheticResult` rather than by convention. The steer text exists
twice on purpose: durably on the enqueue (survives a crash before drain) and on the surface
event it became, with `SteeringDrained.into` linking them.

### 9.3 Compaction shadowing a range

After four steps the context is over threshold. `core` picks steps `(0,0)..=(0,3)` — it cannot
pick anything finer, because `SurfaceRange` addresses whole steps.

| Seq | Body | Effect |
|---|---|---|
| 140 | `Journal CompactionStarted{range (0,0)..=(0,3), Prune}` | — |
| 141 | `Surface Shadow{ Replace{range}, User{"<pruned 4 steps: …>"}, Pruning{nodes_pruned: 11} }` | node at `(0,0)/Prelude/0` |
| 142 | `Journal CompactionCompleted{shadow: Seq(141)}` | — |
| 143 | `Journal Metric{CachePrefix{hit:false, break_reason: Some(HistoryRewritten)}}` | — |

Projection after:

```
Preamble             unchanged — structurally outside every range
(0,0)/Prelude/0      User "<pruned 4 steps: …>"     (shadowed() == true)
(0,4)/Prelude/0      User …                          (live tail continues)
…
replace_generation() == 1
```

Everything from seq 0..140 is still in the log: `jsonl export`, the replay runner, and a future
"undo compaction" all read it. A later, wider compaction over `(0,0)..=(0,9)` shadows the
summary too (its key is inside the range, its seq is lower) and is accepted, because
`RangeAlreadyShadowed` only rejects a range already *fully covered*.

### 9.4 Oversized output evicted (same mechanism, single node)

`bash` returns 3.1 MB. `core` writes the full output to a file and appends:

| Seq | Body | Effect |
|---|---|---|
| 25 | `Surface ToolResult{bash, slot 1, Ok{ …3.1 MB… }}` | node at `(0,0)/Results/1` |
| 26 | `Surface Shadow{ Supersede{target:(0,0)/Results/1}, ToolResult{content: head+tail+path+tokens}, OversizedOutput{path, bytes: 3_251_utf8, tokens: 812_431} }` | replaces that node in place |

The slot stays filled by a tool result for the same call, so pairing survives — enforced by
`AppendError::ReplacementRoleMismatch` for the *role*, and structurally for the *identity*:
the replacement carries no call id at all, so it cannot name a call other than the one it
supersedes. The full output stays in the log (design.md 3.4).
Superseding it twice is rejected (`AlreadySuperseded`), which is what keeps §5.3's contest-free
argument true.

Now the case that matters more in practice: **`bash` fails and prints 3.1 MB of compiler
errors.** A failing build is the single most likely source of oversized output in a coding
agent, so eviction of an error result is mainline, not an edge case. Seq 25 is then
`ToolOutcome::Failed { class: ToolFailure, .. }`, and the seq 26 `Shadow` is byte-identical to
the one above — `ShadowReplacement::ToolResult` carries no error flag. The projection inherits
`is_error: true` from seq 25, so the model sees an *error* result containing the preview and
the path. Had the replacement carried its own flag, the two would have been free to disagree,
and the model would read a failed build as a success and confidently continue on top of it.

---

## 10. Open questions

Genuinely contestable choices, flagged rather than silently decided. None of these contradict
design.md; where one stretches a decision, it says so.

**Q1 — "Events must be order-independent" (design.md 2.3): which reading?**
I implemented the reading *"the projection is invariant across all valid linear extensions of
the causal order"* (§5.3). I did **not** implement the stronger reading *"the log itself is an
unordered set"*, because shadowing fundamentally needs an ordering (a summary must come after
what it summarizes) and because a total `Seq` is what makes SQLite paging, resume, and crash
recovery cheap. If the intended reading was the stronger one, this spec needs revisiting.

**Q2 — Should `Preamble` snapshot full tool JSON schemas?**
Yes in this spec: exact replay (design.md 3.10) and honest cache-break attribution both require
knowing the bytes that were sent. Cost: ~4–8 KB of duplicated JSON per session, and every
tool-description edit invalidates old sessions' replay fidelity in a *visible* way. Cheaper
alternative: store a digest plus a catalog version, and resolve schemas out of band. That makes
replay depend on the harness build, which I think defeats the purpose — but it is a real
trade-off and a reasonable person could take it.

**Q3 — `ToolProgress` in the durable log?**
Currently yes (journal). It is live-only UI data that will never be read again, and a chatty
tool can add thousands of rows. Options: (a) keep it durable (current); (b) mark it ephemeral
and exclude it from `jsonl` export; (c) move it entirely to the client protocol and out of the
log. (c) is tempting but breaks "the log is the single source of truth" for what the *operator*
saw. Recommend deciding before the server crate lands.

**Q4 — Image content blocks. → RULED 2026-08-23: added.**
The original text weighed "none of the six v1 tools returns an image" against "adding a variant
later is a `SCHEMA_VERSION` bump that invalidates existing logs", and concluded that *if image
support is likely inside the pre-1.0 window, adding the variant now is cheaper than adding it
later.* It was likely, and this is later: gui.md §7.2 rules `ContentBlock::Image { hash, mime,
width, height }` with the bytes in a content-addressed `blobs` table in the same database.
Image paste appears in 10 of 12 studied products; it is the first thing a terminal client never
had to solve. The bump landed as predicted and cost exactly what this question said it would.
Spec: [protocol-amendments-gui.md](protocol-amendments-gui.md) §2.

**Q5 — Child sessions: shared or separate `Seq` space?**
This spec gives each child its own `EventLog` and `Seq` space, linked by
`ParentLink { session, at }`, with `ChildSpawned`/`ChildSettled` in the parent's journal. The
alternative — children interleaved into the parent's log — makes "one session, one file" false
and makes the projection non-local. Subagents are deferred (design.md 2.9), so this is a
vocabulary reservation, not an implementation; but the `parent` field must exist now or
enabling subagents becomes a log-format break.
*(Cashed 2026-09-01 by [subagents.md](subagents.md). The reservation was complete:
`ChildSpawned`, `ChildSettled`, `ChildOutcome`, `ParentLink` and `SessionStarted.parent`
needed no change, and the whole subsystem cost `SCHEMA_VERSION` nothing (subagents.md §11).
The one thing this question did not settle — same SQLite file or its own — is ruled same-file
in subagents.md §3, and the ruling is compatible with Q5's own words: `events` is
`PRIMARY KEY (session, seq)`, so a second session in one file already has its own `EventLog`
and its own `Seq` space.)*

**Q6 — Machine-checking the `providers` half of the invariant.**
`events` can guarantee that a `ModelContext` is always a projection. It cannot guarantee that
`providers` builds its request from one. A `check_boundaries.py` extension — "no crate other
than `events` and `server` may name `EventLog` in a public signature" — would close the gap
cheaply. Not proposed as part of this crate's work; flagging so it is a decision, not an
oversight.

**Q7 — `deny_unknown_fields` + hard version rejection.**
Chosen for fail-loud (dsh's stance, design.md 4.5). The cost lands the first time an old log is
worth keeping — e.g. a corpus of imported Claude Code sessions used as a replay baseline. If
that corpus becomes valuable before 1.0, this needs a versioned reader, not a relaxed decoder.

**Q8 — Incremental projection.**
v1 re-projects the whole log per request: O(n log n) with n in the low thousands, which is
nothing next to a network round trip. `replace_generation` exists so a client can tell append
from rewrite, which is the hook an incremental `project_from(&ModelContext, &[Event])` would
need. Deferred until a benchmark says otherwise; the signature is compatible.

**Q9 — Should an inverted `SurfaceRange` also be rejected at append time?**
No, in this spec: §2.2 makes it unconstructable, so an append check would be unreachable code,
and unreachable checks rot. The counter-argument is defense in depth — if someone later relaxes
`SurfaceRange` (say, adds a `const fn` constructor for tests), the append path would be the
last line of defense and it would not be there. I judged an untestable branch worse than that
hypothetical, but a reviewer who weighs belt-and-braces higher could reasonably disagree.
*(Raised by the Task 1 review; recorded here rather than silently settled.)*

**Q10 — What happens to the append/validate split if `server` wants a fast bulk loader?**
§7's scope rule presumes `append`/`append_event` are the only ways to build an `EventLog`. A
server loading a 100k-event session may eventually want a fast path that skips the incremental
checks. If it does, it bypasses **all sixteen** `AppendError` checks, not just one — so the
answer would be to revisit the scope rule wholesale (probably: `validate()` becomes the
complete mirror, and the bulk path is required to run it), not to keep individual checks
mirrored on speculation. That is why `SeqNotContiguous` was deleted rather than kept as
defense in depth. Revisit if and when a benchmark justifies the bulk path.
*(Raised by the Task 6 review.)*
