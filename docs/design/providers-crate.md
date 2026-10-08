# `providers` — Design Spec

The translation seam. Turns a `ModelContext` into provider wire bytes, and provider SSE bytes
back into the shared event vocabulary. One interface, two dialects: Anthropic Messages and
generic OpenAI-compatible chat completions.

Binding parent decisions: [docs/design.md](../design.md) 1.6 (interface designed for N, two
dialects implemented), 2.2 (core-as-service; the Q1 precedent that there is no async runtime in
this workspace), 2.3 (overlapped execution — tool calls dispatched as they finish parsing),
2.4 (paired synthetic results), 2.7 (frozen prompt, cache-prefix stability as a *measured*
invariant), 3.6 (two protocols, one vocabulary), 3.10 (metrics-as-events), 4.2 (crate graph),
4.3 (central error/retry taxonomy). Foundation:
[docs/design/events-crate.md](events-crate.md) — this crate normalizes *into* that vocabulary
and re-uses its types rather than mirroring them. Consumer:
[docs/design/server-crate.md](server-crate.md) §5.7, §7.

This spec does not re-decide any parent decision; genuine disagreements are parked in
[§10 Open questions](#10-open-questions).

Status: spec, pre-implementation. Implementation plan:
[docs/plans/providers-crate-plan.md](../plans/providers-crate-plan.md).

---

## 1. What this crate is, and is not

`providers` is a **translation crate**. It owns:

- the `Provider` trait and the two dialect implementations,
- request *shaping*: `&ModelContext` + `RequestParams` → a provider request body,
- cache-breakpoint placement and the **prefix witness** that makes design.md 2.7's invariant
  measurable,
- SSE framing and per-dialect stream *normalization* into `ProviderEvent`,
- the HTTP transport, confined to one file,
- classification of every provider failure into `events::ErrorClass`.

Internal dependencies: `events` only. External: `serde`, `serde_json`, and `ureq` (§6).

| Tempting to put here | Actually belongs in | Why |
|---|---|---|
| Retry loops, backoff, `sleep` | `core` | design.md 4.3: `providers` reports `ErrorClass` + a verbatim `retry-after`; choosing `Retry`/`Rotate`/`FallBack`/`Compress`/`Abort` is policy. AGENTS.md wants every retry constant to cite an incident, and this crate has no incidents. |
| Timeout and budget constants | `core` / config | Same rule. `TransportConfig`'s fields are **required**, with no `Default`, so a number can never appear here uncommented. |
| Assembling the system prompt, reading `AGENTS.md` | `core` | The preamble arrives already frozen, inside the `ModelContext`. |
| Tool JSON schemas | `tools` | They arrive as opaque `ToolSchemaSnapshot`s on the preamble. |
| Deciding *which* tools to run, approval, sandboxing | `core` | `providers` reports what the model asked for; it never dispatches. |
| Token counting, pricing, context-window tables | `core` | `providers` reports the numbers the provider *sent*, and reports `None` when it sent none (§5.5). |
| `EventLog`, `Seq`, `StepId`, `TurnId` | `core` | This crate never sees a log. See §2.1. |
| Model catalogs, `/v1/models` discovery, OAuth | later, or config | design.md 1.3: author only. An API key arrives in `ProviderConfig`; this crate reads no environment variable and no file. |
| Provider selection / failover across providers | `core` | `Recovery::Rotate` is a `core` decision over N `Box<dyn Provider>`s. |

Consequence of "no clock, no env, no filesystem": every function here is a pure function of its
arguments except the one that opens a socket, and that one is behind a trait with a fixture
implementation. The whole crate tests offline (§7).

---

## 2. The seam

### 2.1 How `core` hands over a `ModelContext`

`ModelContext` has no public constructor, no `Deserialize`, and private fields; the only
function that returns one is `events::project(&EventLog)` (events spec §3.2 mechanism 5). That
is the mechanism by which the closed-surface invariant crosses a crate boundary *by type*, and
it is the reason the handover needs no new machinery:

```rust
fn shape(&self, ctx: &ModelContext, params: &RequestParams) -> Result<ShapedRequest, ProviderError>;
```

`providers` names `ModelContext` (it depends on `events`) and takes it **by shared reference,
and takes nothing else that could stand in for one**. The invariant events could not enforce —
events §3.2, "that `providers` builds a request *only* from `ModelContext` and never from a raw
`&[Event]`" — is closed here by a rule the plan makes an acceptance criterion:

> **`EventLog` is never named in `crates/providers/src/**` outside `#[cfg(test)]`, and no
> public signature in this crate mentions `EventLog`, `Event`, `EventBody`, or `Seq`.**

Test code *must* name `EventLog`, because building a `ModelContext` fixture means building a log
and projecting it — which is exactly right: even the tests cannot fabricate a context. This
grep-checkable rule is the cheap half of events §10 Q6; the `check_boundaries.py` extension
proposed there remains a separate decision.

`RequestParams` carries what is *not* in the context — the knobs `core` turns:

```rust
/// Everything about a request that is not the projected context. Supplied by `core` from the
/// merged config (design.md 4.1); `providers` has no defaults for any of it.
#[derive(Clone, PartialEq, Debug)]
pub struct RequestParams {
    pub model: String,
    /// Anthropic requires `max_tokens`; OpenAI's `max_completion_tokens` is optional but we
    /// always send it, so the two dialects have identical failure modes at the limit.
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub stop_sequences: Vec<String>,
}
```

There is deliberately **no `thinking` / reasoning-effort field in v1**. design.md 1.7 says
additions earn their place, and nothing in the v1 cut-line requests extended thinking. The
*history* path still handles `ContentBlock::Thinking`, because an imported Claude Code session
(design.md 3.9) can carry thinking blocks into the log — see §4.1 and §10 Q2.

*2026-10-08:* `RequestParams` now has one such field, `reasoning_effort: Option<String>`. Only the
OpenAI-compatible dialect sends it, and there is still no extended-thinking budget. See
[effort.md](effort.md) §2.

### 2.2 Blocking, pull-based, and no threads

**Ruled: `Provider::stream` returns a blocking `Iterator`.** No async runtime, no callback
inversion, no channel, no thread. This follows the server spec §6.1 precedent — threads exist
in this workspace only where a deadlock demands them, and a provider request has exactly one IO
direction.

Why the iterator and not the two alternatives:

| Shape | Why not |
|---|---|
| Callback / sink (`fn stream(&self, req, sink: &mut dyn Sink) -> Result<..>`) | `core`'s loop needs `&mut EventLog` while consuming the stream. Inverting control puts that borrow inside a closure the provider also holds, and abort becomes a flag protocol instead of a `drop`. |
| Channel + producer thread | Buys a thread and a buffering policy per request, to solve a problem (concurrent producer) that does not exist: `core` is the only consumer and it is already the only thing that wants to run. |
| `async` + `tokio` | design.md 2.2 / server §6.1: the largest dependency in the workspace, bought for one socket. |

Cancellation is `drop`: dropping the iterator drops the `BufRead`, which closes the connection.
`core` interrupting a turn does not need a shutdown handshake.

**Overlapped execution still works, and this is the subtle part.** design.md 2.3 wants tools
dispatched *as they finish parsing*, not after the stream ends. The iterator delivers
`ProviderEvent::ToolCallParsed` at the moment the tool block closes — mid-stream, before
`Finished` — so `core` can start execution on a worker thread immediately. What `core` may
**not** do is *log* `ToolCallDispatched` yet: events §5.2 causal rule 4 puts `AssistantMessage`
before every dispatch of a call it lists, and the assistant message cannot be appended until
`stop_reason` is known. So the overlap is in *execution*, and the journal records dispatch after
the assistant message lands. A crash before `Finished` therefore discards the whole step and
replays it, which is the correct behaviour: nothing durable claims a tool ran.

This is also why the batch-invalidation event (§3.3) has to exist rather than being solved by
buffering.

### 2.3 The layer cake

Four layers, each testable in isolation. This is the crate's main testability decision, and
every task in the plan tests exactly one layer.

```
core
 │  &ModelContext, &RequestParams
 ▼
Provider                (anthropic.rs / openai.rs)   — dialect policy, two phases
 ├── shape()  ──────────────────────────────────► ShapedRequest { body: Value, witness }
 │                                                  pure; no transport at all
 └── stream() ──► Transport::post_sse ──► impl BufRead
                          │                    │
                     (transport.rs)      SseReader<R: BufRead>     (sse.rs)
                      ureq lives here     dialect-agnostic frames
                      and nowhere else            │
                                                  ▼
                                       Normalizer<R>               (normalize/*.rs)
                                       Iterator<Item = Result<ProviderEvent, ProviderError>>
```

- **Shaping tests** need no transport and no SSE: build a `ModelContext`, call `shape`, assert
  on `serde_json::Value`.
- **Normalization tests** need no shaping and no transport: feed a recorded `.sse` file to the
  normalizer through a `Cursor`, assert on the event sequence.
- **Transport tests** need no dialect: a loopback `TcpListener` serving canned bytes.
- **End-to-end tests** compose them with a `FixtureTransport`.

---

## 3. The normalized vocabulary

`providers` does **not** emit `events::JournalEvent` or `events::SurfaceEvent` directly: those
carry `StepId` and `Seq`, which are `core`'s to mint. It emits a parallel vocabulary that
**re-uses the events payload types verbatim** wherever one exists, so `core`'s translation is a
wrap, never a conversion.

```rust
/// One normalized observation from a provider stream.
///
/// Re-uses `events::Delta`, `events::ContentBlock`, `events::ToolCallRef`, and
/// `events::StopReason` unchanged: `core` wraps them (`JournalEvent::StreamDelta { step, block,
/// delta }`) rather than translating them. A field this enum adds is a field `events` would
/// otherwise have to learn about a wire format, which is exactly the split events §1 draws.
#[derive(Clone, PartialEq, Debug)]
pub enum ProviderEvent {
    /// The provider accepted the request and named the model that will serve it — which may
    /// differ from `RequestParams::model` (aliases, `-latest` tags). `core` records THIS one.
    MessageStarted { model: String },

    /// A content block opened. `block` is the provider's block index, dense from 0, and is the
    /// `block` field of `JournalEvent::StreamDelta`.
    BlockStarted { block: u32, kind: BlockKind },

    /// A streamed fragment. Durable: `core` appends one `StreamDelta` per `Delta` event and
    /// names their seqs in `AssistantMessage::source_deltas`.
    Delta { block: u32, delta: events::Delta },

    /// A text or thinking block closed, carrying the assembled block. The provider assembles,
    /// because a thinking block's `signature` arrives only at the end and has no home in
    /// `events::Delta`. `core` builds `AssistantMessage::content` from these, in block order.
    BlockFinished { block: u32, content: events::ContentBlock },

    /// A tool-use block closed and its arguments parsed. Emitted the instant the block closes —
    /// mid-stream — which is what makes design.md 2.3's overlap possible (§2.2).
    /// THE tool-call fact: `core` builds `AssistantMessage::calls` from these and nothing else.
    ToolCallParsed { block: u32, call: events::ToolCallRef },

    /// Every `ToolCallParsed` already emitted for this message is void. See §3.3.
    /// Always followed by exactly one `Finished`.
    ToolBatchInvalidated { reason: BatchInvalidation },

    /// The message ended. Exactly one per successful stream, always last.
    Finished {
        stop_reason: events::StopReason,
        /// `None` when the endpoint reported no usage at all — common on local
        /// OpenAI-compatible servers. `core` then emits no `Tokens` metric rather than
        /// emitting zeros, which would be a lie the replay runner would later average.
        usage: Option<Usage>,
        /// What was measured about the prefix cache. Attribution is §5.5.
        cache: CacheObservation,
    },
}

/// What kind of block opened. Live-notification only — see the identity rule below.
#[derive(Clone, PartialEq, Debug)]
pub enum BlockKind {
    Text,
    Thinking,
    /// Carries the call id and name because they arrive at block *start*, before any argument
    /// bytes, and a live renderer ("calling bash…") cannot wait for the arguments.
    ToolUse { call: events::ToolCallId, name: String },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// What the transport measured about the prefix cache for this request. Measurement only:
/// naming a `CacheBreakReason` needs the *previous* request and is `attribute_cache_break`'s
/// job (§5.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CacheObservation {
    /// `cache_read > 0`. `false` when usage was absent — an unmeasured cache is not a hit.
    pub hit: bool,
    /// `true` when usage was absent entirely, so `hit == false` means "unknown", not "missed".
    /// Without this flag every local-model request would be attributed a spurious cache break.
    pub unreported: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BatchInvalidation {
    /// The model hit its output limit with at least one tool block open or just closed.
    LengthStop,
}
```

### 3.1 The terminality contract

> A provider stream yields zero or more `Ok(ProviderEvent)` items, and then **either** exactly
> one `Ok(ProviderEvent::Finished)` **or** exactly one `Err(ProviderError)`, and then `None`.
> An `Err` is always the last item. `Finished` is always the last `Ok`.

This is pi's "the stream function must not throw — failures are encoded in the returned stream"
contract, expressed in Rust idiom rather than against it. The payoff is the same: `core`'s loop
always sees a well-formed sequence and never has to unwind out of the middle of a turn. Three
consequences the implementation must honour:

1. After yielding `Err`, the iterator is fused: every subsequent `next()` returns `None`.
2. A connection that drops mid-message is an `Err(ProviderError { class: Transport, .. })`, not
   a silent `None`. Ending the stream without `Finished` and without `Err` is a defect.
3. `Finished` is emitted even when the provider closed cleanly without a terminal frame — see
   the OpenAI tolerance rules (§5.3).

### 3.2 The tool-call identity rule

`BlockStarted { kind: ToolUse { call, name } }` and `ToolCallParsed { call: ToolCallRef { id,
slot, name, args } }` both carry the call id and the tool name. That duplication is deliberate
and **bounded by a rule**, because events §3.1 mechanism 4 is emphatic that two sources for one
fact is how a failed build came to project as a success:

> `ToolCallParsed` is the **only** source of a durable tool-call fact. `core` builds
> `AssistantMessage::calls` from `ToolCallParsed` and nothing else. `BlockStarted::ToolUse` is a
> live notification for the renderer, may not be persisted, and its absence changes no durable
> outcome.

The two agree by construction — one normalizer, one piece of state, emitted from the same
struct field — and a normalizer test asserts the agreement over every fixture. `slot` appears
only on `ToolCallParsed`, because a slot is a durable coordinate (events §2.1) and a live
notification has no business minting one.

`slot` is assigned by the normalizer as **the 0-based index of this tool call among the tool
calls of this message, in wire order**, which is precisely events' `calls[i].slot == i`
invariant. It is not the block index: a message with text at block 0 and tools at blocks 1 and 2
produces slots 0 and 1.

### 3.3 The invalidated batch — pi's salvage hazard

pi's `failToolCallsFromTruncatedMessage()` exists because a streaming JSON salvage parser can
produce arguments that *validate against the schema* while being silently incomplete: a `bash`
call whose `cmd` was cut mid-string is still a string. Running it is worse than failing it.

**Rule: a length stop fails the whole tool batch.** Concretely, when the terminal frame reports
`max_tokens` / `length` and the message contained at least one tool-use block:

```
… ToolCallParsed(slot 0) … ToolCallParsed(slot 1) …
   ToolBatchInvalidated { reason: LengthStop }
   Finished { stop_reason: MaxTokens, .. }
```

`ToolBatchInvalidated` has to be an explicit in-stream retraction, not a rule written in prose
for `core` to remember, and not solved by buffering:

- **Buffering the batch until `stop_reason` is known** would delete overlapped execution
  (design.md 2.3). Not available.
- **Leaving it to `core` to notice `stop_reason == MaxTokens`** makes the safety property a
  convention. A typed event `core` must match on makes it a compile-time obligation.

`providers` never emits a partially-parsed `ToolCallParsed` — a tool block whose accumulated
JSON does not parse is a hard `Err(ProviderError { class: Internal })`. The hazard this rule
addresses is the *other* case: JSON that parses fine and is wrong.

What `core` owes in response — stated here because it is the seam's other half — is a paired
result for every call it already dispatched, and `SyntheticReason` has no honest variant for
"never ran because its arguments were truncated". See §10 Q1; that gap needs a human ruling.

### 3.4 `ProviderError`, and the recovery `providers` refuses to choose

```rust
/// A provider failure, classified but not acted upon.
#[derive(Clone, PartialEq, Debug)]
pub struct ProviderError {
    pub class: events::ErrorClass,
    /// The provider's name, as configured. Becomes `ErrorSource::Provider { name }`.
    pub provider: String,
    pub message: String,
    pub status: Option<u16>,
    /// The provider's `retry-after` (or `retry-after-ms`) header, converted to milliseconds.
    /// Verbatim data, never a tuned constant.
    pub retry_after_ms: Option<u64>,
}

impl ProviderError {
    /// The ONLY way to reach `events::HarnessError` from here. `Recovery` is "what the harness
    /// DID" (events §4.1), which `providers` cannot know: it does not own the retry budget, it
    /// cannot see the other configured providers, and it does not know whether compaction is
    /// available. Demanding the argument makes design.md 4.3's division of labour a type error
    /// to violate rather than a convention to remember.
    pub fn into_harness_error(self, recovery: events::Recovery) -> events::HarnessError;
}
```

There is deliberately no `impl From<ProviderError> for HarnessError` and no
`ErrorClass::default_recovery()` here — events §4.1 declined to provide the latter for the same
reason.

---

## 4. Request shaping

### 4.1 `ModelContext` → Anthropic Messages

`shape()` walks `ctx.nodes()`, which events guarantees is sorted ascending by `SurfaceKey`, and
is pure *relative to its inputs*: `(ctx, params, config, blobs)`. `blobs: &dyn BlobSource`
(events-crate.md §3.1, Ruling B6) resolves a `ContentBlock::Image`'s hash to bytes — an argument
like the other three, not a hidden side channel, so a fixture `BlobSource` keeps every shaping
test offline (protocol-amendments-gui.md §2.6).

**Top level.**

| From | To |
|---|---|
| `ctx.system_prompt()` | `system: [{ "type": "text", "text": …, "cache_control": {"type":"ephemeral"} }]` — block form, not the string form, because only the block form takes a cache breakpoint |
| `ctx.tools()` | `tools: [{ name, description, input_schema }]`, in `ctx.tools()` order, with a `cache_control` breakpoint on the **last** entry |
| `params` | `model`, `max_tokens`, `temperature?`, `top_p?`, `stop_sequences?` |
| — | `stream: true`, always |

`system` is absent entirely when `ctx.system_prompt()` is `None` (a log with no preamble
projects that way; events §6.1 keeps `project` total). `tools` is absent when the catalog is
empty, because Anthropic rejects an empty `tools` array.

**Messages: the coalescing rule.** Anthropic rejects two consecutive messages with the same
role, so coalescing is a correctness requirement, not a cosmetic one. Each `ContextNode` maps to
a **wire role**:

| `NodeBody` | Wire role | Blocks contributed |
|---|---|---|
| `User { content }` | `user` | the content blocks, mapped per the table below |
| `ToolResult { call, content, is_error }` | `user` | one `{"type":"tool_result","tool_use_id":call,"content":[…],"is_error":bool}` |
| `Assistant { content, calls }` | `assistant` | content blocks first, then one `{"type":"tool_use","id","name","input"}` per `calls` entry in slot order |

> **Coalescing: consecutive nodes with the same wire role become one message, in
> `SurfaceKey` order.**

Two things fall out for free, and both are load-bearing:

- All of a step's tool results land in **one** `user` message, in slot order, because
  `Lane::Results` slots are contiguous in `SurfaceKey` order. Anthropic requires exactly that.
- A step's `Results` are followed by the next step's `Prelude` (a steer message, say), which is
  also wire-role `user`, so they coalesce into one message whose blocks are `[tool_result,
  tool_result, text]` — tool results first, which is the order Anthropic requires. The surface
  coordinate system produces the correct wire shape without a sort.

**Content block mapping.**

| `events::ContentBlock` | Anthropic |
|---|---|
| `Text { text }` | `{"type":"text","text":…}`; an empty string is **dropped** (Anthropic rejects empty text blocks) |
| `Thinking { text, signature: Some(sig) }` | `{"type":"thinking","thinking":…,"signature":sig}`, hoisted to the front of its **coalesced message** (not its node) — that is the unit Anthropic validates. Multiple hoisted blocks keep their encounter order, and the non-thinking blocks keep theirs. |
| `Thinking { text, signature: None }` | **dropped and counted** — Anthropic rejects unsigned thinking. §10 Q2 is RULED: the drop is real, and it is measured. |
| `Image { hash, mime, .. }` | `{"type":"image","source":{"type":"base64","media_type":mime,"data": <base64 of the resolved bytes>}}` — dimensions are **not** sent, Anthropic derives them. A hash `blobs` cannot resolve is **dropped and counted** as `image_dropped_unresolved` (§4.4) rather than sent as a hash where bytes belong. Accepted both in a `user` message and inside `tool_result.content` — the same function (`anthropic_content_blocks`) feeds both, so neither position needs a special case (protocol-amendments-gui.md §2.6, Ruling B6). |

A message whose blocks all dropped is itself dropped, and if that would leave two same-role
messages adjacent they coalesce, so the invariant survives.

**Cache note (recorded, not solved).** An image inside settled history is re-sent as base64 on
every request — `events.body` holds only the hash, so nothing is cached client-side across
requests. On this dialect the rolling breakpoint (marker 3 below) covers an image-bearing
message once it falls outside the current step, so the base64 cost is paid once per session
rather than once per turn; the equivalent OpenAI-compatible cost (§4.2) is paid per request,
because that dialect's caching is automatic and unaddressable.

**Every drop is counted** into `ShapingDiagnostics` (§4.4). A silent divergence between what
the log says is model-visible and what the wire carries is exactly the thing a research platform
exists to observe; §10 Q2 records the ruling and §4.4 records where the count surfaces.

**Cache breakpoints.** Anthropic allows four `cache_control` markers and caches in the fixed
order **tools → system → messages**. v1 places **three**, each covering a differently-stable
prefix:

| # | Placement | Covers | Present when |
|---|---|---|---|
| 1 | last entry of `tools` | the tool catalog alone | the catalog is non-empty |
| 2 | the `system` text block | tools + system prompt | a non-empty system prompt exists |
| 3 | last content block of the last message **outside the current step** | tools + system + settled history | at least one message is outside the current step |

So the count is **at most three, and determined**: three on a mature request, two on the first
request of a session (no settled history yet), fewer when the catalog or the prompt is empty.
"Exactly three" is not an assertion any test may make unconditionally — an earlier draft of this
section said "two" while enumerating three placements, and a test written to the prose forced
the fixture to drop its tools, which deleted coverage of the one configuration every real
request has.

Markers 1 and 2 are nested and both are kept deliberately. design.md 2.7 freezes the system
prompt and the catalog together, so in a healthy session they never diverge and marker 1 costs
one redundant cache write per session. It earns that by making the *unhealthy* session cheaper:
`SystemPromptChanged` firing means a harness bug mutated the frozen prompt, and marker 1 means
the catalog still hits while that bug is being found. The fourth slot stays free.

**"Part of the current step" is defined on the coalesced message, not the node**: a message
belongs to the highest `StepId` among the nodes that contributed to it. This matters because
coalescing lets one message span a step boundary — a step's `Results` and the next step's
`Prelude` are both wire-role `user` — and the loose reading would place the rolling breakpoint on
a message that is still growing, which breaks the cache at that message on the very next request.
Under this definition the breakpoint always lands on a message that is closed forever, which is
what makes §5.5's prefix-extension check hold under ordinary append-only growth.

**Two shapes Anthropic rejects, decided at the pure phase rather than paid for in a round trip:**

- An **empty `messages` array** — `shape_anthropic` returns `Err(ProviderError { class:
  InvalidRequest })` for a context with no nodes. Note the deliberate asymmetry with
  `events::project`, which must be *total* so a broken session stays inspectable (events §6.1):
  inspecting a broken log is useful, and building a request that cannot be valid is not.
- An **empty system text block** — `SystemPrompt("")` omits `system` entirely, exactly as
  `None` does, rather than emitting a block Anthropic will refuse.

Hoisting *per message* rather than *per node* only differs when two `Assistant` nodes coalesce,
which the v1 loop cannot currently produce (every step's assistant message is separated from the
next by a `Results` slot or a `Prelude`). It is specified at the message level anyway, and
tested, because the wire validates at the message level: leaving it per-node would make the
correctness of the request depend on a property of `core`'s loop that nothing in this crate can
check. The cost — thinking from a later node preceding text from an earlier one — is strictly
better than the 400 the alternative earns.

### 4.2 `ModelContext` → OpenAI-compatible chat completions

Same walk, different shape. The differences that matter:

| Concern | Anthropic | OpenAI-compatible |
|---|---|---|
| System prompt | top-level `system` | a `{"role":"system"}` message, **first**, outside the coalescing rule |
| Tools | `tools: [{name, description, input_schema}]` | `tools: [{"type":"function","function":{name, description, parameters}}]` |
| Assistant tool calls | `tool_use` blocks inside the assistant message | `tool_calls: [{"id","type":"function","function":{"name","arguments": <string>}}]` — arguments are a **JSON-encoded string**, not an object |
| Tool results | `tool_result` blocks in a `user` message | one `{"role":"tool","tool_call_id":…,"content":…}` message **per result** — no coalescing |
| Error results | `is_error: true` | no field; the error text is the content, prefixed `Error: ` |
| Thinking in history | `thinking` block with signature | **dropped and counted** — no portable representation (§4.4, §10 Q2) |
| Image in a `user` message | n/a (Anthropic always accepts one) | `content` becomes an **array of parts** — `[{"type":"text",…},{"type":"image_url","image_url":{"url":"data:<mime>;base64,<data>"}}]` — **only when the message actually contains an image.** With no image, `content` stays the plain `String` it has always been, byte for byte: most local servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio) accept only the string form, and emitting the array unconditionally would break every one of them for a feature they were not asked for. An unresolvable hash is dropped from the array and counted `image_dropped_unresolved` (§4.4) — the block's mere presence, not its resolution, decides the array form. |
| Image in an assistant or `tool` message | n/a | **dropped and counted** `image_dropped_unsupported` (§4.4) — an assistant `Image` is unreachable in v1 (Ruling B1) and a `{"role":"tool"}` message's `content` has no image representation at all |
| Cache control | explicit breakpoints | none — caching is automatic and unaddressable |
| Usage | always present | only with `stream_options: {"include_usage": true}`, which we always send |

So the coalescing rule applies **only to the Anthropic dialect**. The OpenAI wire format is
message-per-node for tool results and permits consecutive `user` messages, so consecutive `User`
nodes are still coalesced (fewer messages, same meaning) but `ToolResult` nodes are not.

`content` for a `tool` message is a plain string: the node's `Text` blocks joined with `\n`; an
`Image` block there is dropped and counted `image_dropped_unsupported` (protocol-amendments-gui.md
§2.6) rather than represented, because this dialect gives a tool message no image form at all.

**The `user`-message coalescing merge handles string∥array, in either order.** Two consecutive
`User` nodes coalesce (above); before this task the merge only ever joined two strings. Now,
if EITHER side being merged is an array, the result is always an array: the combined text is
joined into one leading part exactly as the string∥string case joins it, and every image part
from both sides follows, in surface order (the existing message's images, then the new
message's) — this is the line protocol-amendments-gui.md §2.6 calls out as "where the change
actually bites." String∥string still merges to a plain string, byte-identical to before this
task — the regression the whole ruling exists to prevent.

**Field names are pinned by test, because the obvious modern choice is the wrong one here.**
The output-limit field is `max_tokens`, **not** `max_completion_tokens`: the latter is OpenAI's
newer name and is required by their reasoning models, but it is unrecognized by most of the
servers this dialect exists to reach (llama.cpp, vLLM, Ollama, LM Studio), which still take
`max_tokens`. Stop sequences are `stop`, not Anthropic's `stop_sequences`. Both names carry a
comment saying why, so a future "modernization" has to argue with the reason rather than guess
at it. If a specific endpoint ever needs `max_completion_tokens`, that is a row in the quirks
config (§10 Q3), not a change to the generic path.

**An assistant message with tool calls and no text emits `"content": null`** — OpenAI's own
documented shape, and what compatible servers were written against. It does not emit `""`, and a
node contributing neither content nor tool calls produces no message at all. Some local servers
reject one or another of these forms; that asymmetry is a known quirks-config candidate rather
than something the generic path should try to guess.

### 4.3 The `tool_use_id` contract

> **`events::ToolCallId` is the provider's wire id, verbatim, in both directions.**
> `NodeBody::ToolResult.call` is what goes in Anthropic's `tool_result.tool_use_id` and
> OpenAI's `tool_call_id`. `providers` never mints, rewrites, prefixes, or normalizes it.

Recorded as a contract because there are three tempting places to break it, and each is a
provider 400:

1. Minting our own ids for readability. The provider then sees a `tool_result` naming a
   `tool_use` it never issued.
2. Namespacing per dialect (`anthropic:toolu_…`). Same failure, one session later.
3. Truncating a long id to satisfy a picky OpenAI-compatible server. The id must round-trip
   *exactly*, or the assistant message and the result disagree.

The contract has a second payoff. Because both the assistant message's tool calls **and** its
results are replayed from the log with the original ids, a session can be resumed against a
*different* dialect: the ids are opaque strings on both wires. That is what makes
`Recovery::Rotate` and `Recovery::FallBack` (design.md 4.3) expressible without a log migration.
What does not survive the switch is thinking blocks (§4.1/§4.2), which is §10 Q2's real cost.

### 4.4 `ShapedRequest` and the prefix witness

```rust
/// The output of the pure phase. `body` is a `serde_json::Value` rather than a string so
/// shaping tests assert on structure, and so the transport owns serialization.
#[derive(Clone, PartialEq, Debug)]
pub struct ShapedRequest {
    pub body: serde_json::Value,
    pub witness: PrefixWitness,
    /// What shaping had to discard to produce a request the wire would accept. Clean on the
    /// overwhelming majority of requests; never silent when it is not.
    pub diagnostics: ShapingDiagnostics,
}

/// The divergence between what the log says is model-visible and what the wire actually
/// carried. §10 Q2's ruling: drop *and measure*.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ShapingDiagnostics {
    /// `Thinking` blocks dropped because they carried no signature and Anthropic rejects
    /// unsigned thinking (§4.1). Most likely source: an imported Claude Code session
    /// (design.md 3.9) whose signatures did not survive the import.
    pub thinking_dropped_unsigned: u32,
    /// `Thinking` blocks dropped because the target dialect has no representation for them at
    /// all (§4.2, the OpenAI-compatible path). Non-zero here means a session crossed dialects.
    pub thinking_dropped_unsupported: u32,
    /// `Image` blocks dropped because the target position cannot represent one — an
    /// OpenAI-compatible `tool` message, or an assistant message (Ruling B1). Non-zero means a
    /// session with images crossed dialects or was imported.
    pub image_dropped_unsupported: u32,
    /// `Image` blocks dropped because the `BlobSource` had no bytes for the hash. Non-zero
    /// means the blob table and the log disagree — a copied `.db` missing rows, or a
    /// hand-edited jsonl import. This one should always be zero and is worth an alert, not
    /// just a count.
    pub image_dropped_unresolved: u32,
}

impl ShapingDiagnostics {
    pub fn is_clean(&self) -> bool;
    /// Rendered for `JournalEvent::RecoveryApplied { detail }`. `None` when clean, so `core`'s
    /// call site is `if let Some(detail) = …` and a clean request logs nothing.
    pub fn detail(&self) -> Option<String>;
}

/// Component-wise fingerprint of everything that can break a prefix cache. Recorded by `core`
/// on `RequestStarted` and kept until the next request, which is the only state
/// `attribute_cache_break` needs (§5.5). Component-wise, not one digest, because
/// `CacheBreakReason` distinguishes `SystemPromptChanged` from `ToolCatalogChanged` and a
/// single hash cannot.
///
/// **Every component digests the SHAPED BYTES, not the projected input.** That is what makes
/// the instrument correct by construction rather than by keeping it in sync with the shaping
/// rules: anything §4.1 drops (an unsigned thinking block, an empty text block) is absent from
/// the digest because it was absent from the request, so a `Shadow` that rewrites only dropped
/// content cannot be reported as a break the provider never saw.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PrefixWitness {
    /// `ProviderConfig::name` — not `base_url`. The invariant this relies on: `name` selects
    /// the endpoint, so two `ProviderConfig`s with different names are different caches, and a
    /// rotation between them is guaranteed cold. Without this field the witness would answer
    /// "nothing changed" about precisely the request that can never hit.
    ///
    /// This is an unstated uniqueness assumption, not an enforced one: two `ProviderConfig`s
    /// that share a `name` but differ in `base_url` — a proxy and the direct API configured
    /// under the same name, say — fingerprint identically here even though their caches are
    /// entirely separate. Callers are expected to give distinct endpoints distinct names.
    pub provider: String,
    pub model: String,
    /// Digest of the shaped `system` value, or of the absence of one.
    pub system_digest: u64,
    /// Digest of the shaped `tools` array, or of the absence of one.
    pub tools_digest: u64,
    pub params_digest: u64,
    /// One digest per shaped wire message, **up to and including the rolling breakpoint** —
    /// i.e. exactly Anthropic's cacheable region: its `cache_control` markers make everything
    /// after the last one provably outside the cache, so a change there cannot break anything
    /// and must not be measured. This is exact for Anthropic and an approximation for
    /// OpenAI-compatible dialects, which cache implicitly across the whole prompt rather than
    /// at explicit markers — a rewrite confined to the current-step (post-breakpoint) message
    /// can break that dialect's real cache without changing any digest here, and shows up
    /// under-reported as row 10's `TtlExpired` residual rather than attributed to the rewrite.
    ///
    /// A `Vec`, not a single hash, because the question is not "did history change?" (it changes
    /// on every turn, by design) but "is the previously cached prefix still a prefix?".
    /// `starts_with` answers that exactly; a scalar digest cannot distinguish ordinary
    /// append-only growth from a rewrite, and would fire `HistoryRewritten` on every request.
    pub message_digests: Vec<u64>,
}

impl PrefixWitness {
    /// Hex, for `JournalEvent::RequestStarted::prefix_digest`.
    pub fn prefix_digest(&self) -> String;
    /// Hex, for `JournalEvent::RequestStarted::params_digest`.
    pub fn params_digest(&self) -> String;
}
```

The digest function is **FNV-1a 64**, implemented in ~15 lines in this crate with a comment
saying so, and pinned by golden test vectors. Not a dependency, and not a security primitive: it
is a change detector compared against exactly one prior value, where a collision costs a missed
*attribution*, never a wrong answer. `std`'s `DefaultHasher` is explicitly rejected — its output
is not stable across Rust releases, which would make a digest recorded in a log meaningless on
the next toolchain.

Two properties of the digest inputs are load-bearing, and both are easy to lose silently:

- **Object key order comes from `serde_json::Map`, which is a `BTreeMap` — sorted, not insertion
  ordered.** (An earlier draft of this section claimed the opposite.) Sorted is fine and is what
  the tests pin. The hazard is `serde_json`'s `preserve_order` feature, which swaps the `Map` for
  an `IndexMap`: because Cargo unifies features across the workspace, *any* crate enabling it
  would silently change every digest in this crate without touching a line of our code. A test
  builds one object with its keys inserted in reverse and asserts the serialized bytes are
  sorted, so that unification is a red test rather than a mystery in the metrics.
- **Digest inputs are built by destructuring, never by hand-listing fields.** `let
  ToolSchemaSnapshot { name, description, input_schema } = tool;` makes a new field on an
  `events` type — a type outside this crate's control — a compile error here. Hand-listing into
  a `json!` literal compiles clean and silently stops digesting the new field, which blinds the
  cache-break instrument to a real change while every test still passes. The same rule applies to
  `RequestParams` and `ProviderConfig`. This is the only mechanism available: nothing else in the
  workspace can tell us that an upstream vocabulary grew.

### 4.5 Where a shaping divergence surfaces

`providers` cannot append an event: journal events carry a `StepId` and a `Seq`, which are
`core`'s to mint (§3). So the seam is the same as everywhere else — this crate *reports*, `core`
*records*:

> When `diagnostics.detail()` is `Some`, `core` appends
> `JournalEvent::RecoveryApplied { recovery: Recovery::FallBack, detail }` alongside
> `RequestStarted` for that step.

`RecoveryApplied` rather than a new `MetricSample` variant, deliberately, and the reasoning is
worth recording because "emit a metric" is the obvious first instinct:

- **No existing `MetricSample` variant fits.** `Tokens`, `CachePrefix`, and `Latency` are the
  whole vocabulary, and none of them counts a discarded block. Minting a variant is an `events`
  change — out of this crate's reach, and a `SCHEMA_VERSION` bump for a counter.
- **`RecoveryApplied` is the one existing event carrying a free-form `detail` string**, which is
  exactly the shape a "what did we discard, and why" record wants.
- **`Recovery::FallBack` is literally true**: events defines it as "a lesser capability was used
  in place of the one that failed", and a thinking-free transcript substituted for the one the
  log holds is precisely that. It is not a euphemism chosen to fit an available slot.

The replay runner counts these with the indexed `kind` scan it already has
(server spec §5.8) — no aggregation method, no new machinery. If these turn out to be frequent
rather than exceptional, *that* is the finding, and it is the finding a silent drop would have
hidden.

---

## 5. Stream normalization

### 5.1 SSE framing

One dialect-agnostic reader, its own tests, no JSON:

```rust
/// One SSE frame: the `event:` name and the concatenation of its `data:` lines.
#[derive(Clone, PartialEq, Debug)]
pub struct SseFrame { pub event: Option<String>, pub data: String }

/// Splits an SSE byte stream into frames. Blocking; `Iterator`.
pub struct SseReader<R: std::io::BufRead> { /* private */ }
impl<R: std::io::BufRead> Iterator for SseReader<R> {
    type Item = Result<SseFrame, SseError>;
}
```

Framing rules implemented, each with a test:

- A frame ends at a blank line (`\n\n` or `\r\n\r\n`). Both line endings are accepted.
- Multiple `data:` lines in one frame are joined with `\n` (the SSE spec's rule; Anthropic sends
  one, OpenAI sends one, a proxy may re-chunk).
- A single leading space after the colon is stripped; further spaces are data.
- `:`-prefixed comment lines and `id:` / `retry:` fields are ignored.
- **Chunk boundaries are invisible.** The reader is driven by `BufRead`, so a frame split across
  TCP segments reassembles. This is the single most common SSE bug and §7 makes it an
  acceptance criterion rather than a hope.
- EOF in the middle of a frame is `Err(SseError::Truncated)`, which the dialect layers map to
  `ErrorClass::Transport`. It is never a silent end.

### 5.2 Anthropic Messages → `ProviderEvent`

| SSE event | Condition | Emitted |
|---|---|---|
| `message_start` | — | `MessageStarted { model }`; input/cache usage stashed |
| `content_block_start` | `content_block.type == "text"` | `BlockStarted { block: index, kind: Text }` |
| `content_block_start` | `"thinking"` | `BlockStarted { .., kind: Thinking }` |
| `content_block_start` | `"tool_use"` | `BlockStarted { .., kind: ToolUse { call: id, name } }` |
| `content_block_start` | `"redacted_thinking"` or any other type | `Err(Internal)` — §5.6 |
| `content_block_delta` | `text_delta` | `Delta { block, Delta::Text { text } }` |
| `content_block_delta` | `thinking_delta` | `Delta { block, Delta::Thinking { text } }` |
| `content_block_delta` | `signature_delta` | *nothing* — accumulated for the block's signature |
| `content_block_delta` | `input_json_delta` | `Delta { block, Delta::ToolArgs { call, json_fragment: partial_json } }` |
| `content_block_stop` | text block | `BlockFinished { block, ContentBlock::Text { accumulated } }` |
| `content_block_stop` | thinking block | `BlockFinished { block, ContentBlock::Thinking { accumulated, signature } }` |
| `content_block_stop` | tool block | `ToolCallParsed { block, ToolCallRef { id, slot, name, args } }`, args = `serde_json::from_str(accumulated)`; empty accumulator means `{}` |
| `message_delta` | — | stop reason + final `output_tokens` stashed |
| `message_stop` | — | `ToolBatchInvalidated` if applicable (§3.3), then `Finished` |
| `ping` | — | nothing |
| `error` | — | `Err(ProviderError)` per §5.6 |
| any other event name | — | **ignored** |

Two asymmetries worth naming, because they look inconsistent until you see the rule:

- An **unknown SSE event name is ignored**; an **unknown content-block type is a hard error**.
  The rule is *whether ignoring it could silently drop model output*. A new top-level event
  (Anthropic has added several) carries no content; a new block type does, and dropping it
  would make the log a lie about what the model said. Fail-loud there matches events'
  `deny_unknown_fields` stance.
- Wire structs are decoded with serde derives but **never** `deny_unknown_fields` — that
  attribute is for formats we own. Anthropic adds fields without warning and every one of them
  would otherwise be an outage.

`usage` is merged from two frames: `input_tokens`, `cache_creation_input_tokens`, and
`cache_read_input_tokens` from `message_start`; `output_tokens` from `message_delta` (whose
value is final and supersedes `message_start`'s placeholder `1`).

### 5.3 Generic OpenAI-compatible → `ProviderEvent`

The target is not "OpenAI" but "whatever answers `POST /v1/chat/completions` with SSE" —
llama.cpp, vLLM, Ollama, LM Studio, OpenRouter, and OpenAI itself. That means a set of
**tolerance rules**, each of which is a place where this dialect is deliberately more forgiving
than the Anthropic one. They are listed exhaustively so that "generic" does not quietly become
"whatever made the test pass" (§10 Q3).

| Wire | Emitted |
|---|---|
| first chunk with `choices[0].delta.role`, **or** — if no chunk ever carries one — synthesized immediately before the first content/tool-call/thinking event | `MessageStarted { model }` (from that chunk's `model` if present, else `RequestParams::model` fallback) |
| `delta.content` (first non-empty) | `BlockStarted { block: 0, kind: Text }`, then `Delta { block: 0, Delta::Text }` |
| `delta.reasoning_content` (first non-empty) | `BlockStarted { kind: Thinking }`, then `Delta { .., Delta::Thinking }` — the DeepSeek/vLLM convention; absent on OpenAI |
| `delta.tool_calls[i]` with `id` + `function.name` | `BlockStarted { block, kind: ToolUse { call, name } }` |
| `delta.tool_calls[i].function.arguments` | `Delta { block, Delta::ToolArgs { call, json_fragment } }` |
| a tool call's *last* chunk (next index starts, or the stream ends) | `ToolCallParsed` |
| `finish_reason` | stop reason (§5.4); `BlockFinished` for any open text/thinking block first |
| `usage` (final chunk) | stashed into `Finished` |
| `data: [DONE]` | end of stream |

**`MessageStarted` is guaranteed, not optional.** Older llama.cpp/vLLM builds — this dialect's
own target population — routinely stream content without ever sending `delta.role` at all.
Gating `MessageStarted` on `role`'s presence would silently drop it for exactly the servers this
dialect exists to support, which contradicts three things at once: `ProviderEvent::MessageStarted`'s
own doc ("`core` records THIS one"), this table's row above (which promises the event, not a
maybe), and `tests/live.rs`'s own first-event assertion on the OpenAI path. So the normalizer
synthesizes it: the instant the first content, tool-call, or thinking event is about to be
queued and no `MessageStarted` has been queued yet, one is queued first, using that chunk's
`model` if present, else the configured fallback model. The boundary is exact: a stream that
never emits **any** content-bearing event — an empty or keepalive-only 200 (§9.6) — synthesizes
nothing, because there is no first content event to synthesize in front of. On this dialect that
case still yields a bare `Finished` with no `MessageStarted` ever queued; the Anthropic dialect
reads the identical shape of bytes differently (§9.6).

Tolerance rules, each fixture-tested against a recorded transcript from a server that needs it:

1. **Blocks are synthesized.** There is no `content_block_start` on this wire. The normalizer
   opens block 0 for text and assigns tool calls blocks `1..`, in first-appearance order, so
   `block` means the same thing to `core` in both dialects.
2. **`tool_calls[i].index` may be absent or always 0.** Correlate on `index` when present, and
   fall back to "a chunk carrying an `id` starts a new call, argument chunks belong to the most
   recent one". Both paths are tested.
3. **A missing `finish_reason` is not a failure.** A stream that ends at `[DONE]` or at EOF
   without one is `EndTurn`, or `ToolUse` if any call parsed.
4. **A missing `usage` is `None`**, and `CacheObservation { hit: false, unreported: true }` — not
   a cache miss (§3, `Usage`).
5. **`cache_read` comes from `usage.prompt_tokens_details.cached_tokens` when present, else 0;
   `cache_write` is always 0.** No OpenAI-compatible endpoint exposes a cache-write count, and
   inventing one would corrupt the metric the whole of design.md 2.7 rests on.
6. **Trailing `[DONE]` is optional**, and anything after it is ignored.
7. **`delta.reasoning` (Ollama) is an alias for `delta.reasoning_content`.** Verified empirically
   against a real Ollama `qwen3.8:27b-mlx` (2026-08-19 live probe): Ollama streams the model's
   reasoning under the shorter field name `reasoning`, not the DeepSeek/vLLM `reasoning_content`
   this dialect already modeled. Before the alias, `WireDelta`'s decode simply never named
   `reasoning`, so serde's no-`deny_unknown_fields` posture (Global Constraint 12) did exactly
   what it is supposed to do for a field we do not read — silently ignore it — except this field
   *is* content-bearing, so "silently ignore" meant "silently discard the model's chain of
   thought" (27 reasoning chunks lost in the probe). `#[serde(default, alias = "reasoning")]` on
   the same `reasoning_content` field is additive: either spelling decodes into it, so this is a
   pure widening, not a behavior change for servers already using `reasoning_content`.

   This rule also motivated `WireDelta`'s `#[serde(flatten)] unknown: BTreeMap<String, Value>`
   field (`wire/openai.rs`): the bug above is exactly the failure mode "a content-bearing field
   arrives under a name we did not declare, and nothing observes the gap" — rule 7 fixes the one
   instance found by hand; `unknown` is the general tripwire so the *next* one is a red test
   instead of a live data-loss incident discovered by inspecting model output. It changes nothing
   about production decoding (`normalize/openai.rs::ingest_chunk` ignores the field via an
   `unknown: _` destructure) and is read only by this crate's own fixture-coverage test. See §10
   Q4 for why the stream-side version of this diagnostic — surfacing it live, not just in tests —
   is deferred rather than built now.

Rule 3 is the one that carries risk, and §10 Q3 is about exactly it.

### 5.4 `StopReason`

Mapped per dialect, then **overridden by one cross-dialect invariant**:

```
if the batch was invalidated      -> MaxTokens
else if any ToolCallParsed        -> ToolUse
else                              -> the wire mapping below
```

The middle line exists because a non-empty tool batch with a non-`ToolUse` stop reason produces
a log that can never satisfy `validate()`: `core` would end the turn, and every dispatched call
would be a `LogViolation::UnansweredCall`. Several OpenAI-compatible servers report `stop`
alongside tool calls. Normalizing here is cheaper and more honest than teaching `core` to
second-guess the provider.

| Anthropic `stop_reason` | → | OpenAI `finish_reason` | → |
|---|---|---|---|
| `end_turn` | `EndTurn` | `stop` | `EndTurn` |
| `tool_use` | `ToolUse` | `tool_calls` | `ToolUse` |
| `max_tokens` | `MaxTokens` | `length` | `MaxTokens` |
| `stop_sequence` | `StopSequence` | *(none)* | — |
| `refusal` | `Refusal` | `content_filter` | `Refusal` |
| `pause_turn`, unknown | `Error` | `function_call` | `ToolUse` |
| `null` at `message_stop` | `Error` | absent / `null` | rule 3, §5.3 |

`pause_turn` maps to `Error` rather than `EndTurn` deliberately: it only occurs with
server-side tools, which v1 never requests, so its appearance means the request was not the one
we thought we sent. `StopReason::Aborted` is never produced here — abortion is `core` dropping
the iterator, and `core` records it.

### 5.5 Metrics and cache-break attribution

design.md 2.7 makes cache-prefix stability an invariant **with instrumentation reporting why
any prefix broke**. That instrumentation lives at this seam and splits in two, along the line
events already drew:

- **Measurement is `providers`'.** `Usage` and `CacheObservation` come off the wire.
- **Attribution needs two requests**, so the state lives in `core` (it holds the previous
  `PrefixWitness`) and the *rule* lives here, as a pure function:

```rust
/// Why this request's prefix cache broke, or `None` if it did not. Pure and total: the whole of
/// design.md 2.7's instrumentation is one function with no IO, and its test is a table.
pub fn attribute_cache_break(
    previous: Option<&PrefixWitness>,
    current: &PrefixWitness,
    observed: CacheObservation,
    /// `true` when `core` is re-issuing this request after a transport failure. `core` knows;
    /// the wire does not.
    after_transport_retry: bool,
) -> Option<events::CacheBreakReason>;
```

Precedence, checked in order and documented as total — the first match wins, so the reported
reason is the *earliest* cause rather than an arbitrary one:

| # | Condition | `CacheBreakReason` |
|---|---|---|
| 1 | `observed.hit` | `None` |
| 2 | `observed.unreported` | `None` — an unmeasured cache is not a broken one |
| 3 | `previous.is_none()` | `FirstRequest` |
| 4 | `(provider, model)` differs | `ModelChanged` |
| 5 | `system_digest` differs | `SystemPromptChanged` |
| 6 | `tools_digest` differs | `ToolCatalogChanged` |
| 7 | `!current.message_digests.starts_with(&previous.message_digests)` | `HistoryRewritten` |
| 8 | `params_digest` differs | `ParamsChanged` |
| 9 | `after_transport_retry` | `TransportRetry` |
| 10 | otherwise | `TtlExpired` |

**Row 7 is a prefix-extension check, not an equality check**, and that is the whole design. The
previous request cached a specific sequence of message bytes; the cache survives if and only if
that sequence is still a prefix of what we are about to send. Ordinary append-only growth
extends it and passes. A compaction `Shadow` that rewrites message *k* fails at index *k* — and
tells us where. A `Shadow` that rewrites only content §4.1 drops, or only content after the
rolling breakpoint, changes no digest in the vector and correctly reports nothing. On Anthropic
this is exact: its `cache_control` markers make the post-breakpoint region provably outside the
cache, so the provider never saw a different byte and there is nothing to attribute. On an
OpenAI-compatible dialect, whose caching is implicit across the whole prompt rather than pinned
to explicit markers, the same rewrite *can* break the real cache; this witness still reports
nothing for it, which surfaces as an under-reported `TtlExpired` (row 10) rather than a wrong
attribution — an accepted approximation of that dialect's opacity, not a defect in row 7.

This is why `ModelContext::replace_generation()` is **not** a component of the witness. It counts
every `Shadow` in the log regardless of whether that shadow reached the wire, so using it here
would fire `HistoryRewritten` for rewrites the cache never noticed, sending a reader hunting a
compaction bug that does not exist. A change detector that reports changes nobody made is as
useless as one that misses changes — and the shaped bytes are available, so the proxy is not
needed. If `HistoryRewritten` ever fires with no `Shadow` in the log, that is a harness bug in
the shaping rules, and the log already holds the `Shadow` events to check against.

Row 4 keys on the **pair**, because events' `CacheBreakReason` has no `ProviderChanged` variant
and a provider switch is, from the cache's point of view, a switch to a different instance of
the model. The log makes this unambiguous in practice: a rotation is accompanied by
`RecoveryApplied { Rotate }`, so a reader who sees `ModelChanged` beside it knows which of the
two changed. If rotations become common enough that this reads wrong, `ProviderChanged` earns a
place in `events`; one variant for a rare event does not.

Rule 10 is the residual: nothing we control changed and the request still missed, which for
Anthropic's five-minute default TTL is by far the likeliest explanation. It is the honest
"everything else" bucket and it is named so a run full of them is visibly a *timing* problem
rather than an unexplained one.

Rules 5 and 6 firing at all is a **bug report about the harness**, not a fact about the
provider: design.md 2.7 freezes both at session start, so a change means something mutated the
preamble. That is precisely what the instrumentation exists to catch.

`core` then writes the two journal events it already has: `MetricSample::Tokens` from `Usage`
(skipped entirely when `usage` is `None`) and `MetricSample::CachePrefix { hit, prefix_digest,
break_reason }`.

### 5.6 Error classification

One table, both dialects, applied to the HTTP status and — where the provider gives one — the
error body's typed code. `providers` classifies; it never decides what to do about it (§3.4).

| Input | `ErrorClass` |
|---|---|
| connect failure, TLS failure, DNS failure, connection reset, truncated stream | `Transport` |
| connect / response-header timeout | `Timeout` |
| 400 with `"prompt is too long"`, `context_length_exceeded`, `request_too_large`, or Anthropic `request_too_large` | `ContextOverflow` |
| 400, 404, 422 otherwise | `InvalidRequest` |
| 401, 403, Anthropic `authentication_error` / `permission_error` | `Auth` |
| 408 | `Timeout` |
| 429, Anthropic `rate_limit_error` | `RateLimit` |
| 500, 502, 503, 504, 529, Anthropic `overloaded_error` / `api_error` | `Overloaded` |
| SSE `event: error` mid-stream | by the same `error.type` rules above |
| a frame we cannot parse, an unknown content-block type, unparseable tool arguments | `Internal` |
| any other status | `Internal` |

Notes that are easy to get wrong and so are stated:

- **Classification prefers the typed code over the status**, because Anthropic returns 400 for
  both a malformed request and a context overflow, and those want opposite recoveries
  (`Abort` vs `Compress`). Substring matching on the message is the *last* resort and is
  confined to one function with its patterns listed.
- `retry_after_ms` is read from `retry-after` (seconds) or `retry-after-ms`, converted, and
  passed through untouched — events §4.1: "Provider-supplied `retry-after`, verbatim. Data, not
  a tuned constant." When both headers are present, `retry-after-ms` wins regardless of header
  order — it is the more precise unit and the one Anthropic actually sends; an unparseable
  value in either header is skipped, never aborting the scan.
- The response body of a non-2xx **must be read** before classifying, which is why the transport
  is configured with `http_status_as_error(false)` (§6).
- `Internal` for a parse failure is deliberate. The bytes arrived intact; *we* could not
  understand them. `Transport` would send `core` looking for a network problem that is not
  there.

---

## 6. The HTTP dependency — the ruling

The workspace has no HTTP crate. It needs one, and this is the decision, weighed against the
AGENTS.md discipline that an external dependency is added deliberately and mechanically
recorded.

**Ruled: `ureq` 3.4, default features (`rustls` + `gzip`), added to `crates/providers/Cargo.toml`
and to the `EXTERNAL` map in `scripts/check_boundaries.py` in the same change.**

| Option | Verdict |
|---|---|
| **`ureq` 3** | **Chosen.** Blocking by design, so it needs no runtime and matches §2.2. Response bodies are `impl Read`, which is exactly the SSE input shape. `rustls` by default, so no OpenSSL and no platform variance. One crate in our manifest. |
| `reqwest` (blocking) | Its blocking client is a `tokio` runtime in a thread. That is design.md 2.2's rejected dependency wearing a coat. |
| hand-rolled HTTP/1.1 over `rustls` | We would still depend on `rustls` — so the "no dependency" framing is false. What we would actually own is chunked transfer-decoding, redirects, header parsing, and connection reuse: a few hundred lines of security-relevant code with no upside, in a crate whose *value* is elsewhere. |
| `curl` | A C build dependency in a workspace whose only other native dep is bundled SQLite. |
| `hyper` | Async. Same objection as `reqwest`, one layer lower. |

Consequences recorded honestly:

- This is the workspace's largest dependency tree after `rusqlite` — `rustls`, `webpki-roots`,
  and a crypto provider. That cost buys TLS, and TLS is not optional.
- **`rustls` over `native-tls`.** Identical trust behaviour on every machine and in CI. The
  known cost: a corporate MITM proxy with a private root will fail until the `platform-verifier`
  feature is enabled. Recorded here so it is a known switch, not a mystery.
- **No global timeout on a streaming request.** `ureq`'s `timeout_global` and `timeout_recv_body`
  are *total* durations, and a turn that legitimately streams for minutes is not a failure.
  `TransportConfig` therefore sets `timeout_connect` and `timeout_recv_response` only. See §9 for
  the idle-stall gap this leaves.
- **`http_status_as_error(false)`.** `ureq` 3 turns 4xx/5xx into `Err` by default, which would
  discard the response body — the very thing §5.6 classifies on.
- `ureq` is named in exactly one file, `transport.rs`, behind the `Transport` trait. Replacing it
  is a one-file change, and the plan makes "no other file names `ureq`" an acceptance criterion.

```rust
/// The one IO boundary. Everything above it is pure.
pub trait Transport {
    /// POST a JSON body and return the response stream. Non-2xx is returned as
    /// `Err(ProviderError)` with the body already read and classified (§5.6).
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
    ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError>;
}

/// Caller-supplied. No `Default`: AGENTS.md requires every timeout to cite the incident that
/// motivated it, this crate has no incidents, and so this crate has no numbers. `core`'s config
/// owns them and will carry the comments.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransportConfig {
    pub connect_timeout_ms: u64,
    pub response_timeout_ms: u64,
}
```

---

## 7. Testing without a network

The whole crate is tested offline. Live tests exist, are `#[ignore]`d, and are additionally
env-gated so that `cargo test -- --ignored` on a machine with no key **skips loudly rather than
failing**.

**Fixtures are inputs, never expectations.** A recorded transcript lives at
`crates/providers/tests/fixtures/<dialect>/<name>.sse` and is the **byte-exact** SSE text as
received, `event:` lines and blank-line separators included, with credentials and ids scrubbed
by hand. Expectations are written inline in Rust as `Vec<ProviderEvent>` and compared with
`assert_eq!`. No golden output files: a golden file that can be regenerated is a test that
records the bug as the answer, and this workspace has no snapshot-testing dependency.

Each fixture carries a sibling `<name>.md` naming the model, the date, and what the transcript
demonstrates — a recorded transcript with no provenance is unmaintainable the first time a
provider changes something.

The required fixtures, each a distinct hazard:

| Fixture | Demonstrates |
|---|---|
| `anthropic/text_only.sse` | the simplest complete stream; `EndTurn` |
| `anthropic/two_tools.sse` | §8's worked example — overlapped `ToolCallParsed`, slot assignment |
| `anthropic/length_stop_mid_tool.sse` | the salvage hazard: `max_tokens` with a tool block open → `ToolBatchInvalidated` |
| `anthropic/error_midstream.sse` | `event: error` after content → terminal `Err`, fused iterator |
| `anthropic/cache_hit.sse` | non-zero `cache_read_input_tokens` → `CacheObservation { hit: true }` |
| `openai/text_only.sse` | `[DONE]`, `include_usage` |
| `openai/tool_calls.sse` | multi-chunk `function.arguments`, `index` correlation |
| `openai/no_usage_no_finish.sse` | tolerance rules 3 and 4 — a local server |

**Chunk-boundary replay is an acceptance criterion, not a nicety.** Every fixture is replayed at
chunk sizes 1, 3, 7, 64, and whole-file, and must produce an identical event sequence at each.
A `ChunkedReader<R>` in the test support module does this; it is the cheapest possible defence
against the most common SSE bug, and without it a passing test proves only that the fixture
happened to fit in one buffer.

Layer by layer:

| Layer | How it is tested |
|---|---|
| `SseReader` | string literals; CRLF, multi-`data:`, comments, truncation |
| shaping | build an `EventLog`, `project()` it, `shape()`, assert on `serde_json::Value` |
| `attribute_cache_break` | a ten-row table, one per precedence rule |
| normalizers | fixtures × chunk sizes |
| `UreqTransport` | a `std::net::TcpListener` on `127.0.0.1:0` in a test thread, serving canned bytes — real `ureq`, real HTTP/1.1, no network and no dependency |
| `Provider` end to end | `FixtureTransport` returning a fixture's bytes; asserts the shaped body *and* the event sequence |
| live | `#[ignore]` + `HEPH_LIVE_PROVIDER_TESTS=1` + a key; one turn, assert the sequence is well-formed per §3.1 |

---

## 8. Worked example: one Anthropic transcript, exactly

This is the same turn as events §9.1 — "fix the failing test", the model calls `read` then
`bash` — viewed from this side of the seam. The transcript is
`tests/fixtures/anthropic/two_tools.sse` and the event list below is the fixture test's
expectation, verbatim.

**Wire (blank lines are frame separators; `data:` payloads elided only where noted):**

```
event: message_start
data: {"type":"message_start","message":{"id":"msg_01XYZ","type":"message","role":"assistant",
       "model":"claude-sonnet-4-5-20250929","content":[],"stop_reason":null,
       "usage":{"input_tokens":4211,"cache_creation_input_tokens":0,
                "cache_read_input_tokens":3968,"output_tokens":1}}}

event: content_block_start
data: {"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}

event: ping
data: {"type":"ping"}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"I'll read the test "}}

event: content_block_delta
data: {"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"and run the suite."}}

event: content_block_stop
data: {"type":"content_block_stop","index":0}

event: content_block_start
data: {"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"toolu_01A","name":"read","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"path\""}}

event: content_block_delta
data: {"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":":\"tests/lib.rs\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":1}

event: content_block_start
data: {"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"toolu_02B","name":"bash","input":{}}}

event: content_block_delta
data: {"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":"{\"cmd\":\"cargo test\"}"}}

event: content_block_stop
data: {"type":"content_block_stop","index":2}

event: message_delta
data: {"type":"message_delta","delta":{"stop_reason":"tool_use","stop_sequence":null},"usage":{"output_tokens":94}}

event: message_stop
data: {"type":"message_stop"}
```

**Normalized — thirteen events, in this order:**

| # | `ProviderEvent` |
|---|---|
| 1 | `MessageStarted { model: "claude-sonnet-4-5-20250929" }` |
| 2 | `BlockStarted { block: 0, kind: Text }` |
| 3 | `Delta { block: 0, delta: Text { text: "I'll read the test " } }` |
| 4 | `Delta { block: 0, delta: Text { text: "and run the suite." } }` |
| 5 | `BlockFinished { block: 0, content: Text { text: "I'll read the test and run the suite." } }` |
| 6 | `BlockStarted { block: 1, kind: ToolUse { call: "toolu_01A", name: "read" } }` |
| 7 | `Delta { block: 1, delta: ToolArgs { call: "toolu_01A", json_fragment: "{\"path\"" } }` |
| 8 | `Delta { block: 1, delta: ToolArgs { call: "toolu_01A", json_fragment: ":\"tests/lib.rs\"}" } }` |
| 9 | `ToolCallParsed { block: 1, call: ToolCallRef { id: "toolu_01A", slot: 0, name: "read", args: {"path":"tests/lib.rs"} } }` |
| 10 | `BlockStarted { block: 2, kind: ToolUse { call: "toolu_02B", name: "bash" } }` |
| 11 | `Delta { block: 2, delta: ToolArgs { call: "toolu_02B", json_fragment: "{\"cmd\":\"cargo test\"}" } }` |
| 12 | `ToolCallParsed { block: 2, call: ToolCallRef { id: "toolu_02B", slot: 1, name: "bash", args: {"cmd":"cargo test"} } }` |
| 13 | `Finished { stop_reason: ToolUse, usage: Some(Usage { input: 4211, output: 94, cache_read: 3968, cache_write: 0 }), cache: CacheObservation { hit: true, unreported: false } }` |

Five things this pins down:

- `ping` produces nothing, and neither does the empty `text` on `content_block_start`.
- `slot` is 0 and 1 while `block` is 1 and 2 — §3.2's rule, made visible.
- Event 9 arrives **before** events 10–13. `core` starts `read` on a worker thread there; that is
  design.md 2.3's overlap, and it is why the seam is an iterator (§2.2).
- `output_tokens` is 94, from `message_delta` — not the `1` in `message_start`.
- `cache_read: 3968 > 0`, so `hit: true`, so `attribute_cache_break` returns `None` at rule 1
  without consulting a single digest.

**What `core` does with it**, landing on the events §9.1 table (its seqs 5–22):

| `ProviderEvent` | `core` appends |
|---|---|
| — (before `shape`) | `RequestStarted { step, model, prefix_digest, params_digest }` from the `PrefixWitness` |
| 1 | nothing durable; records the served model |
| 2, 6, 10 | nothing durable (live notifications, §3.2) |
| 3, 4, 7, 8, 11 | five `JournalEvent::StreamDelta { step, block, delta }` — the deltas are already `events::Delta`, so this is a wrap |
| 5 | buffers the `ContentBlock` for `AssistantMessage::content` |
| 9, 12 | buffers the `ToolCallRef`; **starts the tool** immediately |
| 13 | `AssistantMessage { step, content: [text], calls: [read#0, bash#1], stop_reason: ToolUse, source_deltas: [the five delta seqs] }`, then `ToolCallDispatched` ×2 (after the assistant message — events §5.2 rule 4), then `Metric { Tokens { .. } }` and `Metric { CachePrefix { hit: true, break_reason: None } }` |

The results then arrive in whichever order the tools finish, and land at their fixed
`(step, Results, slot)` coordinates — events' half of the story, unchanged by anything here.

---

## 9. Known limitations

Recorded rather than discovered later.

1. **No idle-stall detection.** §6 sets no total-body timeout, because a legitimate turn can
   stream for minutes, and `ureq` 3 offers no *idle* read timeout. A provider that accepts the
   connection and then stops sending bytes hangs the iterator until the OS gives up. The clean
   fix is an interruptible reader wrapping the body with a per-read deadline; it is not v1
   because it needs an incident to size the deadline (AGENTS.md) and `core` will have an abort
   path anyway.
2. **No streaming of the request body.** The shaped request is serialized whole. Contexts are
   kilobytes; this is not worth a `Read` impl.
3. **No connection reuse across turns.** One `ureq::Agent` per `Provider` gives pooling within a
   process, which is all a single-session CLI needs.
4. ~~**No images.**~~ **Images, input-only** (amended 2026-08-23). `events::ContentBlock` gained
   `Image { hash, mime, width, height }`; both shaping tables gained a row, and one thing else
   moved that the original prediction missed — `shape()` takes a `BlobSource` resolver, because
   the block carries a content address and this crate may not open a database. The
   OpenAI-compatible `user` message switches to the array content form **only** when an image
   is present, so text-only requests to local servers are byte-identical to before. The model
   may see an image and may not emit one: `Delta` gained no variant and the normalizers are
   untouched. protocol-amendments-gui.md §2.6.
5. **`Delta::Thinking` is normalized but unreachable in v1**, since `RequestParams` cannot
   request extended thinking (§2.1). The path is implemented and fixture-tested so enabling
   thinking is a params change, not a normalizer change.
   *2026-10-08:* `RequestParams` now carries a reasoning level, `reasoning_effort` (OpenAI-compatible
   dialect only; [effort.md](effort.md) §2). It is not a request for extended thinking, so nothing asks
   Anthropic for it.
6. **A truncated stream from an OpenAI-compatible endpoint that omits `finish_reason` reads as
   `EndTurn`.** Accepted, not overlooked — the direct consequence of §5.3's tolerance rule 3,
   ruled in at §10 Q3. A crashed local server and a polite one that never sends `finish_reason`
   are indistinguishable on the wire, and rule 3 resolves the ambiguity in favour of the polite
   one. The blast radius is bounded: a *transport-level* truncation (connection dropped
   mid-frame) is still `ErrorClass::Transport` via `SseError::Truncated`, so this limitation
   covers only the case where the server closed the HTTP response *cleanly* after an incomplete
   answer. The per-endpoint quirks config (§10 Q3) is the fix when local models are actually
   run. Stated here so it is not rediscovered as a bug.
7. **An empty or keepalive-only 200 response is read differently by each dialect, on purpose.**
   Anthropic's wire promises a `message_stop` on every well-formed reply, so a connection that
   closes without ever sending one is `Err(ProviderError { class: Transport, .. })` (§3.1's
   second consequence). The OpenAI-compatible dialect's rule 3 tolerance (§5.3) reads the
   identical bytes as a polite `Ok(Finished { stop_reason: EndTurn, usage: None, cache: {
   unreported: true, .. }, .. })`, with no `MessageStarted` ever emitted (§5.3's guarantee fires
   only in front of a content event, and there is none here). Both outcomes are RULED, not
   defects — `core` must be prepared to handle "the model said nothing" from either dialect, in
   whichever shape that dialect reports it.

---

## 10. Open questions

Genuinely contestable choices, flagged rather than silently decided. Q1–Q3 were raised at design
review; Q4 was raised during the provider-wiring plan's Task 1 (the `reasoning`-alias data-loss
fix). All four are now **RULED**; the original reasoning is kept so the rulings can be
re-examined rather than merely obeyed.

**Q1 — `SyntheticReason` has no variant for a truncated tool batch, and this crate cannot add
one. → RULED: routed to the `events` owner; `events` shipped `SyntheticReason::TruncatedBatch`.**
This spec's side of the seam is unchanged either way — `providers` never mints a `ToolResult`
and never names `SyntheticReason` — so no task in this crate is blocked. The dependency was
`core`'s, and it lands with the loop. Had the variant slipped, `core`'s interim would have been
`Synthetic { Aborted, "arguments truncated at the output limit" }` with the misleading
attribution recorded as a known defect rather than absorbed silently.
§3.3 rules that a length stop voids the whole tool batch. `core` must then append a paired
result (design.md 2.4) for every voided call, and the existing vocabulary had no honest slot for
it: `ToolOutcome::Failed` means "the tool ran and failed" (it did not run), and
`ToolOutcome::Synthetic`'s reasons were `SteeredAway | Aborted | Denied | ApprovalTimeout` (none
is true). The fix was one variant, `SyntheticReason::TruncatedBatch`, in
`events` — a `SCHEMA_VERSION` bump in a crate this pipeline does not own. The whole point of the
taxonomy is that a log tells the truth about why a tool did not run, and the invalidated-batch
path is the one failure mode this crate is *certain* will fire in practice.

**Q2 — Thinking blocks that cannot be replayed. → RULED: (b), drop *and* measure.**
§4.1 drops `Thinking` blocks with no signature when shaping Anthropic history, and §4.2 drops
all thinking when shaping OpenAI history, because neither wire will accept them. The tension is
real: the log says those blocks are model-visible, and the wire request says otherwise, so the
projection and the bytes disagree — an arguable stretch of "model-visible ⟺ logged". Three
positions were on the table:
(a) **drop silently** — the model still sees a coherent transcript, and nothing fails;
(b) **drop and count the divergence**, which fits design.md 3.10's instinct that anything worth
worrying about should be measurable;
(c) **refuse to shape** a context whose thinking cannot be replayed, making mid-session dialect
rotation an explicit error rather than a quiet content loss.

**(b) is ruled**, and the rationale is the one that decides it: a silent drop hides exactly what
a research platform exists to observe. (a) would make the divergence invisible; (c) would break
`Recovery::Rotate` (§4.3) for a loss the model tolerates fine. The mechanism is `ShapingDiagnostics`
on `ShapedRequest` (§4.4) surfacing as `RecoveryApplied { FallBack, detail }` (§4.5) — no new
`events` variant, which keeps the ruling inside this crate's reach.

This matters most for design.md 3.9's Claude Code session importer, which will bring in thinking
blocks whose signatures may not survive the import at all. Under this ruling, that shows up as a
counted, greppable stream of `RecoveryApplied` events on the very first imported replay, rather
than as a quiet content loss nobody notices.

**Q3 — How lenient may "generic OpenAI-compatible" be? → RULED: tolerance stands, with the
quirks config flagged as the follow-up experiment.**
§5.3's tolerance rules — synthesizing a missing `finish_reason`, accepting absent `usage`,
correlating tool calls without an `index` — are what make design.md 1.6's "generic endpoint …
unlocks local models" true. They are also each a place where a genuinely broken response is
silently repaired, in a workspace whose house style is `deny_unknown_fields` and fail-loud.
Rule 3 is the sharpest case: a stream truncated by a crashed local server looks exactly like a
well-behaved server that omits `finish_reason`, and we would report `EndTurn` for a truncated
turn. The alternatives were a per-endpoint `quirks` config (honest, but a config surface for a
v1 stub) or failing loud and letting the operator discover which servers we reject.

**Tolerance is ruled in**, because a stub that refuses to talk to llama.cpp does not prove the
abstraction is honest, which is the whole reason design.md 1.6 asks for this dialect. Two things
are recorded as part of the ruling so neither is rediscovered later:

- **The truncated-stream-reads-as-`EndTurn` case is a known, accepted limitation**, written up
  as §9.6 with its bounded blast radius (a transport-level truncation is still
  `ErrorClass::Transport`; only a *cleanly closed* incomplete response is affected).
- **The per-endpoint `quirks` config is the flagged follow-up experiment**, to be opened when
  local models are actually run — which is the first moment there is evidence about which
  servers need which tolerance, and therefore the first moment the config could be designed
  from data rather than from speculation. Per design.md 1.7 it needs a hypothesis before it
  ships: *a small per-endpoint quirks table removes more misdiagnosed turns than the blanket
  tolerance rules do, measured by truncated-turn rate across the local servers actually in
  use.* Until then, tolerance is the v1 answer and §9.6 is its honest cost.

**Q4 — Should the unknown-delta-field tripwire be a live diagnostic, or a test-only one? → RULED:
test-only for v1; the live diagnostic is deferred.**
The `reasoning`/`reasoning_content` bug this task fixes (§5.3 rule 7) was found only because
someone read a live transcript by hand and noticed reasoning chunks missing — the crate itself
gave no signal. `WireDelta`'s new `#[serde(flatten)] unknown: BTreeMap<String, Value>` field
closes that gap for *this instance*, but raises the general question by construction: now that
every unrecognized `delta` field is captured at decode time, should the normalizer also emit
something live when `unknown` is non-empty on a real stream — not just in
`known_openai_fixtures_leave_no_unknown_delta_fields`'s offline fixture sweep — so the *next*
"a server renamed a field and we silently dropped it" bug surfaces from a running session instead
of from an operator's suspicion?

Three positions:

(a) **test-only** — `unknown` exists purely so a fixture test can assert it is empty; nothing
observes it on a live stream;
(b) **a stream-side diagnostic event** — `OpenAiNormalizer` notices a non-empty `unknown` map and
surfaces it, live, the same way `ShapingDiagnostics`/`RecoveryApplied` surfaces a shaping
divergence (§4.5);
(c) **log and ignore** — write to stderr or a debug log outside the event stream, no `core`
involvement.

**(a) is ruled for v1.** (b) is the honest long-term answer — it is the same "report, don't
silently repair" instinct §4.5/Q2 already ruled for shaping divergences, and an unrecognized
*output* field arriving mid-stream is exactly as reportable as a *dropped* one. But it does not
fit through this crate's existing seam: `ProviderEvent` has no variant for "the wire sent
something I don't understand but decoded anyway" (unlike `ShapingDiagnostics`, which rides
`ShapedRequest`, already a per-request value `core` inspects before any events go anywhere), so
building it means either overloading an existing variant dishonestly or minting a new one — an
`events` `SCHEMA_VERSION` bump, the same class of change Q1's `SyntheticReason::TruncatedBatch`
needed, and one this crate cannot make unilaterally. It also needs a data-driven heuristic this
task cannot write from a single incident: emitting a live diagnostic on *every* non-empty
`unknown` map would fire on every OpenAI-proper response carrying a genuinely uninteresting
bookkeeping field this crate never bothered to name (`system_fingerprint`, say), which is noise,
not signal — the fixture tripwire can afford to be strict because it runs against a small,
curated, already-vetted set of transcripts, but a live diagnostic needs to distinguish "a field we
should have modeled" from "a field we deliberately never will," and that distinction does not
exist yet. (c) was rejected because it repeats exactly the failure this task fixes: a signal that
only a human reading logs by hand ever sees is the same shape of silent loss as the bug itself,
just moved one layer down.

(a) is not a retreat from (b) — it is the same drop-and-measure instinct as Q2, sized to what one
task can actually ship: `unknown` captures the data unconditionally (nothing is silently lost at
decode time anymore, live or offline), and the fixture sweep is real, permanent regression
coverage, not a placeholder. What is deferred is only the *live* surfacing, and it is deferred
because it needs two things this task does not have: the `events` schema bump for a place to put
it, and — per design.md 1.7 — a hypothesis about which unknown fields are worth reporting, formed
from evidence about which servers send which bookkeeping cruft. That evidence starts accumulating
the moment `HEPH_LIVE_PROVIDER_TESTS=1` runs against real endpoints; until then, this is
speculation dressed as an event.
