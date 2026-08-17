# Implementation Plan — `hephaestus-providers`

Executable by implementer subagents working test-first. Six tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/providers-crate.md](../design/providers-crate.md). Foundation:
[docs/design/events-crate.md](../design/events-crate.md) (merged and implemented). Parent
decisions: [docs/design.md](../design.md). Hard rules: [AGENTS.md](../../AGENTS.md).

**Prerequisites:** none outside this crate. `events` is merged; `core` does not exist yet, so
nothing here has a live consumer — every task's proof is its own tests.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited from `events` — preconditions, not suggestions

1. **`ModelContext` is the only input.** The public shaping entry point takes
   `&ModelContext` + `&RequestParams` + `&ProviderConfig` and nothing else. **`EventLog`,
   `Event`, `EventBody`, and `Seq` may not be named anywhere in `crates/providers/src/**`
   outside `#[cfg(test)]`, and may not appear in any public signature at all.** This is the
   half of events §10 Q6 that this crate can close by itself, and Task 3 makes it an
   acceptance criterion by grep.
2. **Re-use the events vocabulary; do not mirror it.** `Delta`, `ContentBlock`, `ToolCallRef`,
   `StopReason`, `ToolCallId`, `ErrorClass`, `Recovery`, `CacheBreakReason` come from
   `hephaestus_events`. Defining a local copy of any of them is a defect: the whole value of
   this seam is that `core` wraps rather than converts.
3. **The `tool_use_id` contract** (spec §4.3): `ToolCallId` is the provider's wire id, verbatim,
   in both directions. Never minted, rewritten, prefixed, namespaced, or truncated here.
4. **Cache-prefix stability is a measured invariant** (design.md 2.7). The system prompt and the
   tool catalog arrive frozen inside the `ModelContext`; nothing here may reorder, rewrite,
   deduplicate, or inject into them. Shaping is order-preserving over `ctx.nodes()`, which is
   already sorted by `SurfaceKey`.
5. **Retry constants cite incidents** (AGENTS.md) — and this crate has none, so **this crate has
   no timeout, budget, backoff, or retry constant at all.** No `sleep`, no retry loop, no
   `Default for TransportConfig`. A number appearing in `crates/providers/src/**` that is not a
   protocol constant (an HTTP status, a version header string) is a defect. See spec §1.

### Dependencies — the answer is no, with one exception

6. **`providers` depends on `hephaestus-events`, `serde`, `serde_json`, and — from Task 2 —
   `ureq`.** Nothing else, ever. In particular: no async runtime (`tokio`, `async-std`,
   `smol`), no `reqwest`, no `hyper`, no `futures`; no hashing crate (`sha2`, `blake3`,
   `twox-hash` — Task 3 implements FNV-1a in fifteen lines and explains why); no
   snapshot-testing crate (`insta`, `expect-test` — Task 4 explains why); no
   `httpmock`/`wiremock` (Task 2 uses a `std::net::TcpListener`); no `dotenv`; no `anyhow`,
   no `thiserror`.
   If a task feels like it needs one, **stop and report** — an unlisted dependency is a plan
   defect to raise, never a constraint to reinterpret.
7. **`ureq` is added in Task 2, and `scripts/check_boundaries.py`'s `EXTERNAL` map is edited in
   the same change**, per AGENTS.md's "edit the map deliberately in the same change". It is
   deliberately *not* added in Task 1: a map entry naming a crate no manifest depends on is a
   guard that guards nothing, which is exactly what the `EXTERNAL` map was introduced to stop
   (cli-crate-plan.md Task 6). Task 2 is as early as the edit can honestly land.
8. **`ureq` is named in exactly one file**, `crates/providers/src/transport.rs`. No other file
   in the crate may `use ureq` or mention the type. Acceptance criterion in Tasks 2 and 6.
9. **No threads, no channels** (spec §2.2; server spec §6.1 precedent). The one exception is
   test code: Task 2's loopback server runs on a `std::thread::spawn`.

### Engineering conventions

10. **Test-first.** Write the failing test, watch it fail, then implement. Tests live inline as
    `#[cfg(test)] mod tests` except the fixture-driven suites, which live in
    `crates/providers/tests/` (Tasks 4, 5, 6).
11. **Crate-level lints:** `crates/providers/src/lib.rs` starts with `#![forbid(unsafe_code)]`
    and `#![deny(missing_docs)]`, as `events` does.
12. **Serde conventions identical to `events`** for types *we* own: newtypes
    `#[serde(transparent)]`, enums `#[serde(rename_all = "snake_case")]`, no `HashMap`/`HashSet`
    in anything serialized. **The inverse for provider wire types:** `deny_unknown_fields` is
    forbidden on any type decoding a provider's bytes (spec §5.2) — providers add fields without
    warning and every one would be an outage.
13. **Rust edition 2024**, `cargo fmt` default style.
14. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-providers
    python3 scripts/check_boundaries.py
    ```
    and Task 6 additionally on `cargo test --workspace`.
15. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan bug — report it rather than inventing the type.

---

## Task 1: Vocabulary, traits, and SSE framing

**Files:** `crates/providers/src/lib.rs` (edit), `crates/providers/src/event.rs` (new),
`crates/providers/src/error.rs` (new), `crates/providers/src/config.rs` (new),
`crates/providers/src/sse.rs` (new).

**No new dependencies.** `Cargo.toml` is untouched.

### Goal

The types every later task speaks, plus the one piece of dialect-agnostic machinery: SSE
framing. Getting `SseReader` right here means Tasks 4 and 5 never think about chunk boundaries
again.

### `crates/providers/src/event.rs` — verbatim

```rust
use hephaestus_events::{ContentBlock, Delta, StopReason, ToolCallId, ToolCallRef};

/// One normalized observation from a provider stream (spec §3).
///
/// Re-uses the `events` payload types unchanged so `core` wraps rather than converts.
#[derive(Clone, PartialEq, Debug)]
pub enum ProviderEvent {
    /// The provider accepted the request and named the model serving it, which may differ from
    /// `RequestParams::model` (aliases, `-latest` tags). `core` records THIS one.
    MessageStarted { model: String },
    /// A content block opened. `block` is the `block` field of `JournalEvent::StreamDelta`.
    BlockStarted { block: u32, kind: BlockKind },
    /// A streamed fragment. Durable: `core` appends one `StreamDelta` per event.
    Delta { block: u32, delta: Delta },
    /// A text or thinking block closed, carrying the assembled block. The provider assembles
    /// because a thinking signature arrives only at block end and has no home in `Delta`.
    BlockFinished { block: u32, content: ContentBlock },
    /// A tool-use block closed and its arguments parsed. Emitted mid-stream, the instant the
    /// block closes — this is what makes design.md 2.3's overlap possible.
    ///
    /// THE tool-call fact: `core` builds `AssistantMessage::calls` from these and nothing else
    /// (spec §3.2).
    ToolCallParsed { block: u32, call: ToolCallRef },
    /// Every `ToolCallParsed` already emitted for this message is void (spec §3.3).
    /// Always followed by exactly one `Finished`.
    ToolBatchInvalidated { reason: BatchInvalidation },
    /// The message ended. Exactly one per successful stream, always last.
    Finished {
        stop_reason: StopReason,
        /// `None` when the endpoint reported no usage. `core` then emits no `Tokens` metric
        /// rather than emitting zeros the replay runner would later average.
        usage: Option<Usage>,
        cache: CacheObservation,
    },
}

/// What kind of block opened. `ToolUse` is a LIVE NOTIFICATION ONLY — see spec §3.2. It carries
/// the id and name because they arrive before any argument bytes and a renderer cannot wait.
/// It carries no `slot`: a slot is a durable coordinate, and this event is not durable.
#[derive(Clone, PartialEq, Debug)]
pub enum BlockKind {
    Text,
    Thinking,
    ToolUse { call: ToolCallId, name: String },
}

/// Token accounting for one request, exactly as the provider reported it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// What was MEASURED about the prefix cache. Naming a `CacheBreakReason` needs the previous
/// request and is `attribute_cache_break`'s job (Task 3).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CacheObservation {
    /// `cache_read > 0`. An unmeasured cache is never a hit.
    pub hit: bool,
    /// `true` when the endpoint reported no usage at all, so `hit == false` means "unknown",
    /// not "missed". Without this, every local-model request would be attributed a spurious
    /// cache break.
    pub unreported: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BatchInvalidation {
    /// The model hit its output limit with a tool block open or just closed. pi's salvage
    /// hazard: partial argument JSON can validate while being silently incomplete.
    LengthStop,
}
```

### `crates/providers/src/error.rs` — verbatim

```rust
use hephaestus_events::{ErrorClass, ErrorSource, HarnessError, Recovery};

/// A provider failure, classified but not acted upon (spec §3.4).
#[derive(Clone, PartialEq, Debug)]
pub struct ProviderError {
    pub class: ErrorClass,
    /// The provider's configured name. Becomes `ErrorSource::Provider { name }`.
    pub provider: String,
    pub message: String,
    pub status: Option<u16>,
    /// The provider's `retry-after` / `retry-after-ms` header in milliseconds. Verbatim data,
    /// never a tuned constant (events §4.1).
    pub retry_after_ms: Option<u64>,
}

impl ProviderError {
    /// The ONLY route from here to `events::HarnessError`.
    ///
    /// `Recovery` is "what the harness DID" (events §4.1), which this crate cannot know: it does
    /// not own the retry budget, cannot see the other configured providers, and does not know
    /// whether compaction is available. Demanding the argument makes design.md 4.3's division of
    /// labour a type error to violate rather than a convention to remember. There is
    /// deliberately no `impl From<ProviderError> for HarnessError`.
    pub fn into_harness_error(self, recovery: Recovery) -> HarnessError {
        HarnessError {
            class: self.class,
            recovery,
            message: self.message,
            retry_after_ms: self.retry_after_ms,
            source: ErrorSource::Provider { name: self.provider, status: self.status },
        }
    }
}
```

### `crates/providers/src/config.rs` — verbatim

```rust
/// Everything about a request that is not the projected context. Supplied by `core` from the
/// merged config (design.md 4.1); this crate has no defaults for any of it.
///
/// No `thinking` / reasoning-effort field in v1: design.md 1.7, additions earn their place, and
/// nothing in the v1 cut-line requests extended thinking (spec §2.1).
#[derive(Clone, PartialEq, Debug)]
pub struct RequestParams {
    pub model: String,
    /// Anthropic requires `max_tokens`; OpenAI's equivalent is optional but we always send it,
    /// so the two dialects have identical failure modes at the limit.
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub top_p: Option<f32>,
    pub stop_sequences: Vec<String>,
}

/// Endpoint identity and credentials. This crate reads NO environment variable and NO file:
/// everything arrives here. (Live tests in Task 6 read the environment; they are test code.)
#[derive(Clone, PartialEq, Debug)]
pub struct ProviderConfig {
    /// Used for `ErrorSource::Provider { name }` and nothing else.
    pub name: String,
    /// Origin only, no trailing slash — e.g. `https://api.anthropic.com`.
    pub base_url: String,
    pub api_key: String,
    /// Sent verbatim after the dialect's own headers, so a caller can add a beta flag or a
    /// gateway header without this crate learning about it.
    pub extra_headers: Vec<(String, String)>,
}

/// Caller-supplied. **No `Default`**: AGENTS.md requires every timeout to cite the incident that
/// motivated it, this crate has no incidents, and so this crate has no numbers (spec §6).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TransportConfig {
    pub connect_timeout_ms: u64,
    /// Time to receive response HEADERS. Deliberately not a body or global timeout: a turn that
    /// legitimately streams for minutes is not a failure (spec §6, §9.1).
    pub response_timeout_ms: u64,
}
```

### `crates/providers/src/sse.rs` — verbatim

```rust
/// One SSE frame: the `event:` name and the concatenation of its `data:` lines.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SseError {
    /// EOF arrived mid-frame: a `data:` line with no terminating blank line. Never a silent end
    /// of stream — the dialect layers map this to `ErrorClass::Transport`.
    Truncated { partial: String },
    /// The byte stream was not valid UTF-8, or the underlying reader failed.
    Io { message: String },
}

/// Splits an SSE byte stream into frames. Blocking, dialect-agnostic, JSON-blind.
pub struct SseReader<R: std::io::BufRead> { /* private */ }

impl<R: std::io::BufRead> SseReader<R> {
    pub fn new(reader: R) -> Self;
}

impl<R: std::io::BufRead> Iterator for SseReader<R> {
    type Item = Result<SseFrame, SseError>;
}
```

Framing rules to implement, one test each:

- a frame ends at a blank line; `\n` and `\r\n` are both accepted;
- multiple `data:` lines in one frame join with `\n`;
- exactly one leading space after the colon is stripped, further spaces are data;
- `:`-comment lines, `id:`, and `retry:` are ignored;
- a frame with no `event:` yields `event: None` (the OpenAI dialect sends none);
- an empty frame (blank line with nothing before it) yields nothing, not an empty frame;
- EOF mid-frame yields `Err(Truncated)` and then `None` — the reader is fused after any `Err`.

### `crates/providers/src/lib.rs`

Replace the stub body with the lints (Global Constraint 11), the `mod` declarations for
`config`, `error`, `event`, `sse`, and `pub use` re-exports mirroring `events`' style. Keep and
extend the existing module doc comment.

### Tests (inline)

1. `frame_ends_at_blank_line` — one frame, `event` + `data` populated.
2. `crlf_line_endings` — same bytes with `\r\n`, identical output.
3. `multiple_data_lines_join_with_newline`.
4. `one_leading_space_stripped_further_kept` — `data:  x` → `" x"`.
5. `comments_and_id_and_retry_ignored`.
6. `frame_without_event_name` → `event: None`.
7. `truncated_frame_is_error_then_none` — asserts the fused behaviour explicitly.
8. `chunk_boundaries_are_invisible` — the same 3-frame transcript fed through a helper that
   yields 1, 3, 7, and 64 bytes per `read`, asserting an identical `Vec<SseFrame>` each time.
   Add the helper as `pub(crate) struct ChunkedReader<R>` in `sse.rs` under `#[cfg(test)]`;
   Task 4 promotes it to `tests/support/`.
9. `into_harness_error_carries_provider_source` — a `ProviderError` with `status: Some(429)`
   converts to a `HarnessError` whose `source` is `Provider { name, status: Some(429) }` and
   whose `recovery` is the one passed in.

### Acceptance criteria

- Every type above compiles with the verbatim signatures; no `EventLog`/`Event`/`Seq` anywhere.
- `Cargo.toml` unchanged — `git diff --stat crates/providers/Cargo.toml` is empty.
- No `deny_unknown_fields` anywhere in the crate.
- `SseReader` is generic over `BufRead` and no function in `sse.rs` mentions a socket, a file,
  or `ureq`.
- `cargo test -p hephaestus-providers` green; `python3 scripts/check_boundaries.py` green.

---

## Task 2: The transport, `ureq`, and the `EXTERNAL` map

**Files:** `crates/providers/src/transport.rs` (new), `crates/providers/src/classify.rs` (new),
`crates/providers/src/lib.rs` (edit: two `mod`s + re-exports),
`crates/providers/Cargo.toml` (edit), `scripts/check_boundaries.py` (edit).

### Goal

The crate's one IO boundary, and the status → `ErrorClass` table behind it. Both halves are
tested without a network: classification is a pure function, and the `ureq` path is exercised
against a loopback `TcpListener`.

### The dependency decision, and the map edit in the same change

`crates/providers/Cargo.toml` gains:

```toml
ureq = "3.4"
```

Default features (`rustls` + `gzip`) — see spec §6 for the full weighing against `reqwest`,
`hyper`, `curl`, and a hand-rolled client, and for the `rustls`-over-`native-tls` cost note.
Pin the current release (`3.4` at time of writing), matching `server`'s `rusqlite` discipline.

`scripts/check_boundaries.py`'s `EXTERNAL` map, in the **same change**:

```python
    "providers": {"serde", "serde_json", "ureq"},
```

This is the first entry added to `EXTERNAL` since it was created, so do it the way the map's own
comment demands: deliberately, alongside the manifest edit, never ahead of it.

### `crates/providers/src/transport.rs` — verbatim

```rust
use crate::{ProviderError, TransportConfig};

/// The crate's one IO boundary. Everything above it is pure.
///
/// `ureq` is named in THIS FILE AND NOWHERE ELSE (Global Constraint 8): replacing the HTTP
/// client is a one-file change, and the fixture implementations in Tasks 4–6 depend on nothing
/// but this trait.
pub trait Transport {
    /// POST a JSON body and return the response stream. A non-2xx status is returned as
    /// `Err(ProviderError)` with the body already read and classified — which is why the agent
    /// is built with `http_status_as_error(false)`.
    fn post_sse(
        &self,
        url: &str,
        headers: &[(&str, String)],
        body: &[u8],
        provider: &str,
    ) -> Result<Box<dyn std::io::BufRead + Send>, ProviderError>;
}

/// `ureq`-backed transport.
pub struct UreqTransport { /* private: ureq::Agent */ }

impl UreqTransport {
    /// Builds the agent with, and only with:
    /// - `http_status_as_error(false)` — otherwise `ureq` 3 discards the error body, which is
    ///   the exact thing `classify` needs (spec §5.6);
    /// - `timeout_connect(config.connect_timeout_ms)`;
    /// - `timeout_recv_response(config.response_timeout_ms)`.
    ///
    /// It sets NO `timeout_global` and NO `timeout_recv_body`: both are TOTAL durations in
    /// `ureq` 3, and a turn that legitimately streams for minutes is not a failure (spec §6).
    /// The idle-stall gap this leaves is recorded in spec §9.1.
    pub fn new(config: TransportConfig) -> Self;
}

impl Transport for UreqTransport { /* … */ }
```

### `crates/providers/src/classify.rs` — verbatim

```rust
use hephaestus_events::ErrorClass;

/// A provider's typed error code, extracted from the response body when it has one.
/// Anthropic: `{"type":"error","error":{"type":"rate_limit_error","message":…}}`.
/// OpenAI:    `{"error":{"message":…,"type":…,"code":…}}`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WireError {
    pub kind: Option<String>,
    pub code: Option<String>,
    pub message: Option<String>,
}

impl WireError {
    /// Best-effort extraction. Never fails: a body that is not JSON, or JSON in an unknown
    /// shape, yields `WireError::default()` and classification falls back to the status.
    pub fn parse(body: &str) -> WireError;
}

/// Spec §5.6, in one function. The typed code is preferred over the status, because Anthropic
/// returns 400 for both a malformed request and a context overflow and those want opposite
/// recoveries (`Abort` vs `Compress`).
pub fn classify(status: Option<u16>, wire: &WireError) -> ErrorClass;

/// The last resort, called only from `classify`, with its patterns listed in one place:
/// `"prompt is too long"`, `"context length"`, `"context_length_exceeded"`,
/// `"maximum context"`, `"too many tokens"` (case-insensitive) → `ContextOverflow`.
fn message_suggests_context_overflow(message: &str) -> bool;

/// `retry-after` (seconds, possibly fractional) or `retry-after-ms`, converted to milliseconds.
/// Passed through untouched thereafter — events §4.1: data, not a tuned constant.
pub fn retry_after_ms(headers: &[(String, String)]) -> Option<u64>;
```

The table `classify` implements (spec §5.6):

| Input | `ErrorClass` |
|---|---|
| `kind`/`code` ∈ {`context_length_exceeded`, `request_too_large`} or message matches | `ContextOverflow` |
| `kind` ∈ {`authentication_error`, `permission_error`} or status 401/403 | `Auth` |
| `kind == "rate_limit_error"` or status 429 | `RateLimit` |
| `kind` ∈ {`overloaded_error`, `api_error`} or status 500/502/503/504/529 | `Overloaded` |
| status 408 | `Timeout` |
| `kind` ∈ {`invalid_request_error`, `not_found_error`} or status 400/404/422 | `InvalidRequest` |
| any other status, or none | `Internal` |

### Tests (inline)

1. `classify_prefers_typed_code_over_status` — status 400 + `kind: "request_too_large"` →
   `ContextOverflow`, while status 400 + `kind: "invalid_request_error"` → `InvalidRequest`.
2. `classify_status_table` — a table test over every row above, one assertion per row.
3. `classify_unknown_body_falls_back_to_status` — body `"<html>502 Bad Gateway</html>"`,
   status 502 → `Overloaded`, and `WireError::parse` returned the default.
4. `context_overflow_by_message` — Anthropic's real 400 body
   (`"prompt is too long: 210000 tokens > 200000 maximum"`) → `ContextOverflow`.
5. `retry_after_seconds_and_millis` — `retry-after: 3` → 3000; `retry-after-ms: 1500` → 1500;
   `retry-after: 0.5` → 500; absent → `None`; garbage → `None`.
6. `loopback_200_streams_body` — a `std::net::TcpListener` bound to `127.0.0.1:0`, one
   `std::thread::spawn`ed handler writing `HTTP/1.1 200 OK`, `content-type: text/event-stream`,
   and three SSE frames **with a flush and a short pause between them**; assert `post_sse`
   returns a reader that yields the frames incrementally (read the first frame before the
   handler writes the third). This is the test that proves the body is streamed, not buffered.
7. `loopback_429_is_classified_with_retry_after` — handler returns 429 with
   `retry-after: 7` and an Anthropic-shaped error body; assert `post_sse` returns
   `Err(ProviderError { class: RateLimit, status: Some(429), retry_after_ms: Some(7000), .. })`.
   This is what `http_status_as_error(false)` buys, and it fails without it.
8. `loopback_connection_refused_is_transport` — a port with nothing listening →
   `class: Transport`, `status: None`.

Tests 6–8 use only `std::net` and `std::thread` — no mock-server dependency (Global
Constraint 6).

### Acceptance criteria

- `crates/providers/Cargo.toml` names `ureq = "3.4"` and `scripts/check_boundaries.py`'s
  `EXTERNAL["providers"]` names `ureq`, **in the same commit**.
- `grep -rn "ureq" crates/providers/src/ | grep -v "^crates/providers/src/transport.rs"` is
  empty.
- The only occurrences of `timeout_global`/`timeout_recv_body` anywhere in
  `crates/providers/src/` are inside the rationale comment in `UreqTransport::new` that
  explains their deliberate absence — that comment necessarily names both strings, so the
  grep below is never literally empty; the criterion is that it has NO hit outside that one
  doc comment: `grep -rn "timeout_global\|timeout_recv_body" crates/providers/src/` returns
  only lines from `UreqTransport::new`'s doc comment, never a call site.
- No `Default` impl for `TransportConfig`; no numeric literal in `transport.rs` other than HTTP
  status codes.
- `cargo test -p hephaestus-providers` green; `python3 scripts/check_boundaries.py` green.

---

## Task 3: Request shaping and the prefix witness

**Files:** `crates/providers/src/shape.rs` (new), `crates/providers/src/digest.rs` (new),
`crates/providers/src/cache.rs` (new), `crates/providers/src/lib.rs` (edit),
`crates/providers/tests/support/mod.rs` (new: `ModelContext` fixture builders).

**No new dependencies.**

### Goal

The pure phase: `&ModelContext` → a `serde_json::Value` request body, for both dialects, plus
the cache-break instrumentation design.md 2.7 demands. Nothing in this task opens a socket or
parses SSE.

### `crates/providers/src/shape.rs` — verbatim

```rust
use hephaestus_events::ModelContext;
use crate::{PrefixWitness, ProviderConfig, ProviderError, RequestParams};

/// The output of the pure phase. `body` is a `Value` rather than a string so shaping tests
/// assert on structure and the transport owns serialization.
#[derive(Clone, PartialEq, Debug)]
pub struct ShapedRequest {
    pub body: serde_json::Value,
    pub witness: PrefixWitness,
    /// What shaping had to discard to produce a request the wire would accept (spec §4.4).
    pub diagnostics: ShapingDiagnostics,
}

/// The divergence between what the log says is model-visible and what the wire actually
/// carried. Spec §10 Q2 is RULED (b): drop *and* measure. A silent drop hides exactly what a
/// research platform exists to observe.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ShapingDiagnostics {
    /// `Thinking` blocks dropped for lack of a signature (Anthropic rejects unsigned thinking).
    /// Most likely source: an imported Claude Code session (design.md 3.9).
    pub thinking_dropped_unsigned: u32,
    /// `Thinking` blocks dropped because the target dialect cannot represent them at all (the
    /// OpenAI-compatible path). Non-zero means a session crossed dialects.
    pub thinking_dropped_unsupported: u32,
}

impl ShapingDiagnostics {
    pub fn is_clean(&self) -> bool;
    /// Rendered for `JournalEvent::RecoveryApplied { detail }`. **`None` when clean**, so
    /// `core`'s call site is `if let Some(detail) = …` and a clean request logs nothing.
    pub fn detail(&self) -> Option<String>;
}

/// `ModelContext` → Anthropic Messages request body (spec §4.1).
pub fn shape_anthropic(
    ctx: &ModelContext,
    params: &RequestParams,
    config: &ProviderConfig,
) -> Result<ShapedRequest, ProviderError>;

/// `ModelContext` → OpenAI-compatible chat-completions request body (spec §4.2).
pub fn shape_openai(
    ctx: &ModelContext,
    params: &RequestParams,
    config: &ProviderConfig,
) -> Result<ShapedRequest, ProviderError>;
```

Rules, from spec §4.1–§4.2. Every one gets a test.

**Both dialects**

- Walk `ctx.nodes()` in order; it is already sorted by `SurfaceKey` and must not be re-sorted.
- `stream: true`, always. OpenAI additionally gets `stream_options: {"include_usage": true}`.
- An empty tool catalog omits `tools` entirely (Anthropic rejects `[]`).
- `ctx.system_prompt()` that is `None` **or `Some(SystemPrompt(""))`** omits the system prompt
  entirely (`project` is total; a log with no preamble legitimately projects that way, and
  Anthropic rejects an empty text block).
- A context with **no nodes** is `Err(ProviderError { class: InvalidRequest })` in both dialects.
  Deliberate asymmetry with `events::project`, which must be total so a broken session stays
  inspectable: inspecting a broken log is useful, building a request that cannot be valid is not.
- **No `expect`/`unwrap` on a node's step.** A `SurfaceKey::Preamble` node has no `StepId`; both
  the message walk and the breakpoint computation go through one shared
  `fn node_step(&ContextNode) -> Option<StepId>` and skip `None` identically. Two code paths
  disagreeing here — one `filter_map`, one `expect` — is a panic waiting for the first
  preamble-only context.

**Anthropic**

- `system` is the **block form** — `[{"type":"text","text":…,"cache_control":{"type":"ephemeral"}}]`
  — because only the block form takes a breakpoint.
- Wire roles: `User`→`user`, `ToolResult`→`user`, `Assistant`→`assistant`.
- **Coalesce consecutive nodes with the same wire role into one message.** Anthropic rejects
  consecutive same-role messages, so this is correctness, not tidiness.
- `Assistant` contributes content blocks first, then one `tool_use` per `calls` entry in slot
  order.
- `ToolResult` contributes one `{"type":"tool_result","tool_use_id":call,"content":[…],"is_error":bool}`.
- `Text { text: "" }` is dropped; a message whose blocks all dropped is dropped, and the
  coalescing rule is re-applied so no two same-role messages end up adjacent.
- `Thinking { signature: Some(s) }` → `{"type":"thinking","thinking":…,"signature":s}`, first
  within its message. `Thinking { signature: None }` is **dropped and counted into
  `diagnostics.thinking_dropped_unsigned`** (spec §4.1; §10 Q2 ruled (b)).
- **Three `cache_control` breakpoints**, in the order Anthropic caches (tools → system →
  messages): (1) the last `tools` entry, present iff the catalog is non-empty; (2) the `system`
  text block, present iff a non-empty system prompt exists; (3) the last content block of the
  last message **outside the current step**, present iff such a message exists. The count is
  *at most three and determined* — not "exactly three". Spec §4.1 has the table.
- **"Outside the current step" is defined on the coalesced message**: a message belongs to the
  highest `StepId` among the nodes that contributed to it. The node-level reading would put the
  rolling breakpoint on a message that still grows (a step's `Results` coalesce with the next
  step's `Prelude`), breaking the cache at that message on the very next request and defeating
  row 7's prefix check.
- **Thinking blocks are hoisted to the front of their coalesced message, not their node** —
  that is the unit Anthropic validates. Hoisted blocks keep encounter order among themselves;
  so do the others.

**OpenAI-compatible**

- System prompt is a leading `{"role":"system","content":…}` message, outside coalescing.
- `tools: [{"type":"function","function":{name, description, parameters}}]`.
- Assistant tool calls become `tool_calls: [{"id","type":"function","function":{"name",
  "arguments": <JSON-encoded STRING>}}]`. The string encoding is the trap; test it explicitly.
- Output limit is **`max_tokens`, not `max_completion_tokens`**, and stop sequences are
  **`stop`, not `stop_sequences`** — both pinned by test, both carrying a comment saying why
  (`max_completion_tokens` is OpenAI's newer name and is unrecognized by llama.cpp, vLLM,
  Ollama, and LM Studio, which are the servers this dialect exists to reach).
- An assistant message with tool calls and no text emits `"content": null` — OpenAI's documented
  shape. Never `""`. A node contributing neither content nor tool calls produces no message.
  Servers that reject one of these forms are a quirks-config row (spec §10 Q3), not a guess here.
- Each `ToolResult` node is its own `{"role":"tool","tool_call_id":…,"content":…}` message —
  **no coalescing of tool results**. Consecutive `User` nodes still coalesce.
- `content` for a `tool` message is the node's `Text` blocks joined with `\n`, prefixed
  `"Error: "` when `is_error` (the wire has no error flag).
- All `Thinking` blocks are dropped and counted into
  `diagnostics.thinking_dropped_unsupported`.
- No `cache_control` anywhere.

**The diagnostics contract, both dialects.** `ShapingDiagnostics` counts every `Thinking` block
this crate discards, and **only** those — it is not a general warning channel, and adding an
unrelated field to it is a plan defect to raise. `detail()` returns `None` when clean; when it
returns `Some`, `core` appends
`JournalEvent::RecoveryApplied { recovery: Recovery::FallBack, detail }` alongside
`RequestStarted` for that step (spec §4.5). **Do not mint a new `events` variant for this** —
`RecoveryApplied` is the one existing event with a free-form `detail` string, and `FallBack`
("a lesser capability was used in place of the one that failed") is literally what a
thinking-free transcript is. `core` does the appending; this task only produces the count.

### `crates/providers/src/digest.rs` — verbatim

```rust
/// FNV-1a 64. Fifteen lines, no dependency, and a **change detector, not a security
/// primitive**: it is compared against exactly one prior value, where a collision costs a
/// missed *attribution* and never a wrong answer (spec §4.4).
///
/// `std::hash::DefaultHasher` is deliberately rejected: its output is not stable across Rust
/// releases, which would make a digest recorded in a log meaningless on the next toolchain.
pub fn fnv1a_64(bytes: &[u8]) -> u64;

/// Byte-deterministic digest of a JSON value.
///
/// `serde_json::Map` is a `BTreeMap`, so object keys serialize **sorted**, not in insertion
/// order — which is what the tests pin. The hazard is `serde_json`'s `preserve_order` feature:
/// it swaps the `Map` for an `IndexMap`, and because Cargo unifies features across the
/// workspace, ANY crate enabling it would silently change every digest here without touching a
/// line of this code. `digest_json_key_order_is_sorted` exists so that unification is a red
/// test rather than a mystery in the metrics.
pub fn digest_json(value: &serde_json::Value) -> u64;
```

### `crates/providers/src/cache.rs` — verbatim

```rust
use hephaestus_events::CacheBreakReason;
use crate::CacheObservation;

/// Component-wise fingerprint of everything that can break a prefix cache (spec §4.4).
///
/// **Every component digests the SHAPED BYTES, never the projected input.** That is what makes
/// the instrument correct by construction: anything shaping drops is absent from the digest
/// because it was absent from the request.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PrefixWitness {
    /// `ProviderConfig::name`. Two endpoints serving the same model string have entirely
    /// separate caches, so a rotation between them is guaranteed cold; without this the witness
    /// would answer "nothing changed" about the one request that can never hit.
    pub provider: String,
    pub model: String,
    pub system_digest: u64,
    pub tools_digest: u64,
    pub params_digest: u64,
    /// One digest per shaped wire message, up to and including the rolling breakpoint — exactly
    /// the cacheable region. A `Vec`, not a scalar, because the question is "is the previously
    /// cached prefix still a prefix?", which `starts_with` answers exactly and a scalar cannot:
    /// a scalar changes on every turn and would fire `HistoryRewritten` on every request.
    pub message_digests: Vec<u64>,
}

impl PrefixWitness {
    /// Hex, for `JournalEvent::RequestStarted::prefix_digest`. Combines provider + model +
    /// system + tools + `message_digests`; deliberately EXCLUDES params, which has its own
    /// field. This is the one place the message-digest VECTOR collapses to a scalar — for the
    /// log, where a per-request fingerprint is all that is wanted. Attribution never uses it.
    pub fn prefix_digest(&self) -> String;
    /// Hex, for `JournalEvent::RequestStarted::params_digest`.
    pub fn params_digest(&self) -> String;
}

/// Why this request's prefix cache broke, or `None` if it did not (spec §5.5).
///
/// Pure and total: the whole of design.md 2.7's instrumentation is one function with no IO, and
/// its test is a table. `core` holds the previous witness; the rule lives here.
pub fn attribute_cache_break(
    previous: Option<&PrefixWitness>,
    current: &PrefixWitness,
    observed: CacheObservation,
    /// `true` when `core` is re-issuing after a transport failure. `core` knows; the wire does
    /// not.
    after_transport_retry: bool,
) -> Option<CacheBreakReason>;
```

Precedence, first match wins, so the reported reason is the *earliest* cause:

| # | Condition | Result |
|---|---|---|
| 1 | `observed.hit` | `None` |
| 2 | `observed.unreported` | `None` |
| 3 | `previous.is_none()` | `FirstRequest` |
| 4 | `(provider, model)` differs | `ModelChanged` |
| 5 | `system_digest` differs | `SystemPromptChanged` |
| 6 | `tools_digest` differs | `ToolCatalogChanged` |
| 7 | `!current.message_digests.starts_with(&previous.message_digests)` | `HistoryRewritten` |
| 8 | `params_digest` differs | `ParamsChanged` |
| 9 | `after_transport_retry` | `TransportRetry` |
| 10 | otherwise | `TtlExpired` |

**Row 7 is a prefix-extension check, not equality**, and `ModelContext::replace_generation()` is
deliberately **not** a component of the witness: it counts every `Shadow` in the log whether or
not that shadow reached the wire, so it fires `HistoryRewritten` for rewrites the cache never
noticed. Row 4 keys on the pair because `CacheBreakReason` has no `ProviderChanged` variant and
a provider switch is a switch to a different instance of the model. Full reasoning: spec §5.5.

### `crates/providers/tests/support/mod.rs`

Fixture builders. **This is the only place in the crate allowed to name `EventLog`**, and it is
test code (Global Constraint 1). Provide at minimum:

```rust
/// A context with a preamble (system prompt + `n` tool schemas) and nothing else.
pub fn ctx_preamble_only(prompt: &str, tools: &[&str]) -> ModelContext;
/// The events §9.1 turn: user message, assistant with two calls, two results, in slot order.
pub fn ctx_two_tool_turn() -> ModelContext;
/// A turn whose prelude holds three consecutive `UserMessage`s (human, steer, follow-up),
/// exercising the coalescing rule.
pub fn ctx_multi_prelude() -> ModelContext;
/// A context containing a `Thinking` block with, and one without, a signature.
pub fn ctx_with_thinking() -> ModelContext;
```

Each builds an `EventLog`, appends through `EventLog::append`, and returns
`events::project(&log)`.

### Tests (`crates/providers/tests/shape.rs`)

1. `anthropic_preamble_shape` — `system` is a one-element array with a `cache_control`, and the
   last `tools` entry carries one while earlier entries do not.
2. `anthropic_empty_catalog_omits_tools` — no `tools` key at all.
3. `anthropic_no_preamble_omits_system`.
4. `anthropic_coalesces_tool_results_into_one_user_message` — the events §9.1 turn yields
   exactly three messages: `user`, `assistant`, `user`; the last has two `tool_result` blocks in
   slot order 0, 1.
5. `anthropic_coalesces_results_then_prelude` — a `ToolResult` node followed by a next-step
   `User` node coalesces into one `user` message whose blocks are
   `[tool_result, tool_result, text]`, tool results **first**.
6. `anthropic_coalesces_consecutive_preludes` — three prelude nodes → one `user` message with
   three text blocks.
7. `anthropic_assistant_tool_use_blocks_in_slot_order` — `tool_use` ids and order match
   `calls`, and content blocks precede them.
8. `anthropic_drops_unsigned_thinking_keeps_signed` — the signed one is the message's first
   block, **and `diagnostics.thinking_dropped_unsigned == 1`** while
   `thinking_dropped_unsupported == 0`. The drop is measured, not merely performed
   (spec §10 Q2, ruled (b)).
9. `anthropic_drops_empty_text_block`.
10. `anthropic_error_result_sets_is_error`.
11. `anthropic_breakpoints_empty_catalog` — the existing tool-less fixture, kept for *placement*:
    two markers (system + rolling), and the rolling one is not on a message of the highest step.
11a. `anthropic_breakpoints_with_tools` — **the configuration every real request has**, and the
    one the old "exactly two" prose deleted coverage of: a non-empty catalog and settled history
    yield **exactly three** markers, one of them on the **last** `tools` entry and on no earlier
    entry.
11b. `anthropic_no_rolling_breakpoint_on_first_request` — a context whose every node is in the
    highest step (the opening turn) yields **no** rolling marker: two with tools, one without.
    The `None` target must be a tested branch, not an unexercised `if let`.
11c. `anthropic_breakpoint_message_spans_steps` — a context where a step's `Results` coalesce
    with the next step's `Prelude`: the rolling marker lands on the **prior assistant message**,
    not on the coalesced one, because the coalesced message belongs to the current step.
11d. `anthropic_empty_context_is_invalid_request` and `anthropic_empty_system_string_omits_system`.
11e. `preamble_only_context_does_not_panic` — shaping a `ctx_preamble_only(...)` in both dialects
    returns `Err(InvalidRequest)` rather than panicking on a stepless node.
11f. `anthropic_sets_stream_true`.
11g. `anthropic_thinking_hoisted_per_coalesced_message` — two adjacent `Assistant` nodes coalesce
    into one message with both thinking blocks first, in encounter order. Currently unreachable
    from `core`'s loop; pinned anyway, because the wire validates at the message level.
12. `openai_system_is_first_message`.
13. `openai_tool_arguments_are_a_json_string` — `function.arguments` is a `Value::String` whose
    contents parse back to the original args object. The single most likely thing to get wrong.
14. `openai_tool_results_are_separate_messages` — the events §9.1 turn yields
    `system?, user, assistant, tool, tool`.
15. `openai_error_result_is_prefixed` — content starts with `"Error: "`.
16. `openai_drops_all_thinking` — **and `diagnostics.thinking_dropped_unsupported == 2`** for
    `ctx_with_thinking()` (both the signed and the unsigned block), while
    `thinking_dropped_unsigned == 0`: on this dialect the *reason* is the dialect, not the
    signature, and the two counters must not be conflated.
17. `openai_sets_stream_options_include_usage`.
17a. `openai_field_names_are_max_tokens_and_stop` — asserts the two keys are present and that
    `max_completion_tokens` / `stop_sequences` are absent.
17b. `openai_tool_only_assistant_content_is_null`.
18. `tool_use_id_round_trips_verbatim` — an id containing `toolu_01ABCdef` and one containing
    `call_xyz` appear byte-identical **at specific JSON paths**, not merely somewhere in the
    body: Anthropic `messages[a].content[i].id` == `messages[b].content[j].tool_use_id` ==
    the context's `ToolCallId`; OpenAI `messages[a].tool_calls[i].id` ==
    `messages[b].tool_call_id` == the same. A whole-body substring search would pass on a body
    that pairs the ids wrongly, which is the failure this test exists to catch.
19. `witness_is_stable_across_identical_contexts` — projecting the same log twice yields equal
    witnesses and equal `prefix_digest()` strings.
20. `witness_changes_component_wise` — changing only the system prompt changes only
    `system_digest`; changing only a tool description changes only `tools_digest`; changing only
    `temperature` changes only `params_digest`; changing only `ProviderConfig::name` changes
    only `provider`.
20a. `witness_message_digests_extend_under_growth` — shape a context, append a turn, reshape:
    the earlier `message_digests` is a `starts_with` prefix of the later one, so
    `attribute_cache_break` reports no `HistoryRewritten`. The false-positive regression test.
20b. `witness_message_digests_diverge_under_compaction` — a `Shadow` rewriting an early step
    breaks the prefix relation at that index → `HistoryRewritten`. The true positive.
20c. `dropped_content_does_not_move_a_digest` — a `Shadow` whose only effect is on content
    shaping drops (an unsigned thinking block) leaves every digest byte-identical. This is the
    property that makes the drop rules irrelevant to the instrument, and it is the finding that
    forced the redesign.
20d. `witness_excludes_post_breakpoint_messages` — a change confined to the current step moves no
    digest in the vector.
21. `fnv1a_golden_vectors` — `fnv1a_64(b"")`, `b"a"`, `b"foobar"` against the published FNV-1a
    64 constants. Pins the algorithm so a "cleanup" cannot silently change it.
21a. `digest_json_key_order_is_sorted` — build an object inserting `"z"` before `"a"` and assert
    the serialized bytes are `{"a":…,"z":…}`. Fails loudly if any workspace crate ever enables
    `serde_json/preserve_order`, which would silently change every digest here.
21b. `digest_inputs_are_destructured` — not a runtime test but a **compile-time obligation**:
    `ToolSchemaSnapshot`, `RequestParams`, and `ProviderConfig` are each destructured into named
    bindings before digesting, never hand-listed into a `json!` literal. `ToolSchemaSnapshot` is
    an `events` type outside this crate's control: a field added upstream must break this build,
    because nothing else in the workspace can tell us the instrument went blind. Verified by the
    acceptance-criteria grep below.
22. `attribute_cache_break_table` — ten cases, one per precedence row, plus one asserting that
    rule 1 wins even when every digest differs (a hit is a hit), and one asserting that a
    `provider` change alone (identical `model`) reaches `ModelChanged` rather than falling
    through to `TtlExpired`. That last one is the false-negative regression test.
23. `clean_shaping_reports_no_divergence` — `ctx_two_tool_turn()` (no thinking anywhere) yields
    `diagnostics.is_clean()` and `detail() == None` in **both** dialects. This is the test that
    keeps `RecoveryApplied` exceptional: if `detail()` returned `Some` on an ordinary request,
    every step in every session would log a spurious recovery and the signal would be worthless.
24. `divergence_detail_names_counts_and_reason` — with `ctx_with_thinking()`, `detail()` is
    `Some(s)` where `s` contains the count and the reason (unsigned vs unsupported), so the
    string a human reads in the log says what was lost and why. Assert on substrings, not on
    the exact sentence — the wording is not a contract.

### Acceptance criteria

- `grep -rn "EventLog" crates/providers/src/` is empty.
- No public signature in `shape.rs`, `cache.rs`, or `digest.rs` mentions `Event`, `Seq`, or
  `EventBody`.
- Test 18 present and passing in both dialects.
- Test 21 present: the digest is pinned, not incidental.
- Tests 8, 16, 23, and 24 present: **every thinking-block drop is counted, and a clean request
  reports nothing.** Spec §10 Q2's ruling is mechanized here or it is not mechanized at all —
  no later task revisits shaping.
- `ShapingDiagnostics` counts thinking-block drops and nothing else; `grep` shows no other
  field on it.
- **`grep -rn "replace_generation" crates/providers/src/` is empty.** It is not a witness
  component; using it would fire `HistoryRewritten` for rewrites the cache never saw.
- **`ProviderConfig` is consumed, not ignored:** `grep -rn "_config: &ProviderConfig"
  crates/providers/src/` is empty (that pattern is specifically an unused, underscore-prefixed
  parameter typed `&ProviderConfig`; a bare `grep -rn "_config"` also matches incidental
  variable names like `transport.rs`'s `ureq_config` and is not the criterion), and
  `PrefixWitness::provider` is populated from `config.name`.
- **Every digest input is destructured**, not hand-listed:
  `grep -n "ToolSchemaSnapshot {" crates/providers/src/digest.rs` (or `shape.rs`) shows a
  destructuring binding, and no `json!` literal in the digest path names those fields by hand.
- Tests 11a, 11b, 20a, 20b, 20c, and 22's provider case present — the two misattribution
  directions each have a regression test, and the tooled three-breakpoint configuration is
  covered rather than fixture-avoided.
- No `expect`/`unwrap` on a `ContextNode`'s step anywhere in `shape.rs`.
- `cargo test -p hephaestus-providers` green; `python3 scripts/check_boundaries.py` green.

---

## Task 4: Anthropic stream normalization and the fixture harness

**Files:** `crates/providers/src/normalize/mod.rs` (new),
`crates/providers/src/normalize/anthropic.rs` (new), `crates/providers/src/wire/anthropic.rs`
(new), `crates/providers/src/lib.rs` (edit), `crates/providers/tests/support/mod.rs` (edit: add
the fixture loader and `ChunkedReader`), `crates/providers/tests/fixtures/anthropic/*.sse`
(new), `crates/providers/tests/normalize_anthropic.rs` (new).

**No new dependencies.**

### Goal

Anthropic SSE → `ProviderEvent`, and the offline fixture machinery both normalizer tasks use.

### `crates/providers/src/normalize/anthropic.rs` — verbatim

```rust
use crate::{ProviderError, ProviderEvent, SseReader};

/// Anthropic Messages SSE → `ProviderEvent` (spec §5.2).
///
/// Terminality contract (spec §3.1), which this type is responsible for: zero or more
/// `Ok(_)`, then EITHER exactly one `Ok(Finished)` OR exactly one `Err(_)`, then `None`
/// forever. An `Err` is always the last item. Ending without either is a defect, not a
/// tolerated case — a connection dropped mid-message yields
/// `Err(ProviderError { class: Transport, .. })`.
pub struct AnthropicNormalizer<R: std::io::BufRead> { /* private */ }

impl<R: std::io::BufRead> AnthropicNormalizer<R> {
    /// `provider` names the configured endpoint, for `ProviderError::provider`.
    /// `fallback_model` is used only if `message_start` omits the model.
    pub fn new(reader: R, provider: String, fallback_model: String) -> Self;
}

impl<R: std::io::BufRead> Iterator for AnthropicNormalizer<R> {
    type Item = Result<ProviderEvent, ProviderError>;
}
```

`crates/providers/src/wire/anthropic.rs` holds the serde-derived decode types for the SSE
`data:` payloads. Requirements:

- internally tagged on `"type"`, snake_case, with `#[serde(other)] Unknown` on the **top-level
  event enum only**, so unknown top-level SSE events are ignored;
- **no `#[serde(other)]` on the content-block enum**: an unknown block type must fail loud
  (spec §5.2 — ignoring it would silently drop model output, which makes the log a lie);
- **no `deny_unknown_fields` anywhere** (Global Constraint 12);
- fields we do not use (`stop_sequence`, `message.id`, `message.role`) are simply not declared.

Behaviour to implement, per spec §5.2's table:

- usage merges two frames: input/cache counts from `message_start`, final `output_tokens` from
  `message_delta` (which supersedes `message_start`'s placeholder `1`);
- `signature_delta` emits nothing and accumulates into the block's signature;
- `content_block_stop` on a tool block parses the accumulated JSON; an empty accumulator is
  `{}`; a parse failure is `Err(ProviderError { class: Internal, .. })` naming the tool;
- `slot` counts tool blocks, not blocks (spec §3.2);
- `ping` emits nothing; unknown event names emit nothing;
- `event: error` mid-stream → `Err`, classified via `classify::classify` from Task 2;
- a length stop with ≥1 tool block seen emits `ToolBatchInvalidated { LengthStop }` immediately
  before `Finished` (spec §3.3);
- the `StopReason` override chain of spec §5.4 is applied: invalidated → `MaxTokens`; else any
  tool parsed → `ToolUse`; else the wire mapping, with `pause_turn`/unknown/`null` → `Error`;
- `CacheObservation { hit: cache_read > 0, unreported: false }` — Anthropic always reports
  usage, so `unreported` is never `true` in this dialect.

### Fixture harness (`crates/providers/tests/support/mod.rs`)

```rust
/// Reads a fixture file byte-exactly. Path is relative to `crates/providers/tests/fixtures/`.
pub fn fixture(path: &str) -> Vec<u8>;

/// Yields at most `chunk` bytes per `read`, so a fixture is replayed across arbitrary chunk
/// boundaries. Promoted here from Task 1.
pub struct ChunkedReader<R: std::io::Read> { /* … */ }
impl<R: std::io::Read> ChunkedReader<R> { pub fn new(inner: R, chunk: usize) -> Self; }

/// The chunk sizes every fixture test must pass at. 1 catches byte-at-a-time reassembly; 7 is
/// coprime with every frame length in the fixtures; `usize::MAX` is the whole file.
pub const CHUNK_SIZES: [usize; 5] = [1, 3, 7, 64, usize::MAX];

/// Runs `normalize` over `fixture` at every size in `CHUNK_SIZES` and asserts all five produce
/// the identical sequence, then returns it. **Every fixture test goes through this**, so chunk
/// invariance is structural rather than remembered.
pub fn normalize_at_all_chunk_sizes<F, I>(bytes: &[u8], make: F) -> Vec<Result<ProviderEvent, ProviderError>>
where
    F: Fn(Box<dyn std::io::BufRead>) -> I,
    I: Iterator<Item = Result<ProviderEvent, ProviderError>>;
```

Fixtures are **inputs only**; expectations are inline `Vec<ProviderEvent>` compared with
`assert_eq!`. No golden output files and no snapshot crate: a golden file that can be
regenerated records the bug as the answer, and adding `insta`/`expect-test` would violate
Global Constraint 6.

Each `.sse` file gets a sibling `.md` naming the model, the capture date, and the hazard it
demonstrates. A recorded transcript with no provenance is unmaintainable the first time
Anthropic changes something.

### Fixtures to create

| File | Demonstrates |
|---|---|
| `anthropic/text_only.sse` | simplest complete stream, `EndTurn` |
| `anthropic/two_tools.sse` | **spec §8, byte-for-byte** — the worked example |
| `anthropic/length_stop_mid_tool.sse` | `max_tokens` with a tool block closed → invalidation |
| `anthropic/error_midstream.sse` | `event: error` after content |
| `anthropic/cache_hit.sse` | `cache_read_input_tokens > 0` |
| `anthropic/thinking.sse` | `thinking_delta` + `signature_delta` → one assembled block |

### Tests (`crates/providers/tests/normalize_anthropic.rs`)

1. `worked_example_matches_spec_section_8` — `two_tools.sse` produces **exactly** the thirteen
   events of spec §8, in order, asserted as one `assert_eq!` against an inline `Vec`. This is
   the headline test: the design document and the code are the same artifact or one of them is
   wrong.
2. `text_only_ends_with_end_turn`.
3. `ping_and_unknown_events_emit_nothing` — append an `event: server_tool_progress` frame to a
   copy of the transcript inside the test and assert the sequence is unchanged.
4. `unknown_content_block_type_is_internal_error` — a `content_block_start` with
   `"type":"web_search_result"` → `Err(class: Internal)`, and the iterator is then fused.
5. `usage_merges_message_start_and_message_delta` — asserts `output_tokens` is 94, not 1.
6. `cache_hit_observation` — `cache_hit.sse` → `hit: true, unreported: false`.
7. `length_stop_invalidates_the_batch` — the sequence contains `ToolCallParsed` **and then**
   `ToolBatchInvalidated { LengthStop }` **and then** `Finished { stop_reason: MaxTokens }`,
   in that order and adjacent. pi's salvage hazard, mechanized.
8. `length_stop_without_tools_does_not_invalidate` — same fixture with the tool block removed
   in-test → `MaxTokens` and no `ToolBatchInvalidated`.
9. `midstream_error_is_terminal_and_fused` — the last item is `Err`, and two further `next()`
   calls return `None`.
10. `truncated_stream_is_transport_error` — the fixture bytes cut in half → `Err(Transport)`,
    never a clean end. The terminality contract's second consequence.
11. `unparseable_tool_arguments_are_internal_error` — `partial_json` fragments that concatenate
    to `{"path":` → `Err(class: Internal)` naming the tool.
12. `slot_counts_tools_not_blocks` — `two_tools.sse` yields slots 0 and 1 at blocks 1 and 2.
13. `block_started_agrees_with_tool_call_parsed` — for every fixture, every
    `BlockStarted { ToolUse { call, name } }` has a matching `ToolCallParsed` with the same id
    and name. Spec §3.2's agreement, asserted rather than assumed.
14. `thinking_block_assembles_with_signature`.

Every one of tests 1–14 that reads a fixture goes through `normalize_at_all_chunk_sizes`.

### Acceptance criteria

- Test 1 passes and its inline expectation is character-comparable with spec §8's table. If they
  diverge, **fix the code or amend the spec in the same change** — never let them drift.
- `two_tools.sse` is byte-identical to the transcript printed in spec §8.
- No fixture test bypasses `normalize_at_all_chunk_sizes`.
- No `deny_unknown_fields`; `#[serde(other)]` appears on the top-level event enum and nowhere
  else.
- `grep -rn "ureq" crates/providers/src/normalize crates/providers/src/wire` is empty.
- `cargo test -p hephaestus-providers` green; `python3 scripts/check_boundaries.py` green.

---

## Task 5: Generic OpenAI-compatible normalization

**Files:** `crates/providers/src/normalize/openai.rs` (new),
`crates/providers/src/wire/openai.rs` (new), `crates/providers/src/lib.rs` (edit),
`crates/providers/tests/fixtures/openai/*.sse` (new),
`crates/providers/tests/normalize_openai.rs` (new).

**No new dependencies.**

### Goal

The dialect that keeps the abstraction honest (design.md 1.6). The target is not "OpenAI" but
"whatever answers `POST /v1/chat/completions` with SSE" — so this task is mostly a set of
**named, individually tested tolerance rules**, listed exhaustively so that "generic" does not
quietly become "whatever made the test pass".

```rust
/// Generic OpenAI-compatible chat-completions SSE → `ProviderEvent` (spec §5.3).
/// Same terminality contract as `AnthropicNormalizer` (spec §3.1).
pub struct OpenAiNormalizer<R: std::io::BufRead> { /* private */ }

impl<R: std::io::BufRead> OpenAiNormalizer<R> {
    pub fn new(reader: R, provider: String, fallback_model: String) -> Self;
}

impl<R: std::io::BufRead> Iterator for OpenAiNormalizer<R> {
    type Item = Result<ProviderEvent, ProviderError>;
}
```

The six tolerance rules (spec §5.3), each with its own test and its own comment in the code
naming which server needs it:

1. **Blocks are synthesized.** No `content_block_start` exists on this wire: text is block 0,
   tool calls take blocks `1..` in first-appearance order, so `block` means the same thing to
   `core` in both dialects.
2. **`tool_calls[i].index` may be absent or always 0.** Correlate on `index` when present;
   otherwise a chunk carrying an `id` starts a new call and argument chunks belong to the most
   recent one. Both paths tested.
3. **A missing `finish_reason` is not a failure.** A stream ending at `[DONE]` or EOF without one
   is `EndTurn`, or `ToolUse` if any call parsed. **This is the risky rule** — spec §10 Q3, now
   RULED in favour of tolerance — so its comment must say so, name the failure it masks (a
   crashed local server reads as a polite one; spec §9.6), and point at the per-endpoint quirks
   config as the flagged follow-up experiment. The comment is the only place a reader of this
   code will meet the limitation; do not shorten it to "tolerate missing finish_reason".
4. **A missing `usage` is `None`**, with `CacheObservation { hit: false, unreported: true }`.
5. **`cache_read` from `usage.prompt_tokens_details.cached_tokens` when present, else 0;
   `cache_write` always 0.** No OpenAI-compatible endpoint exposes a cache-write count and
   inventing one would corrupt design.md 2.7's metric.
6. **Trailing `[DONE]` is optional** and anything after it is ignored.

Plus, shared with Task 4: the `StopReason` override chain (spec §5.4), `ToolBatchInvalidated` on
`length` with tools, `event: error` / non-SSE error bodies through `classify::classify`.

`delta.reasoning_content` (DeepSeek/vLLM) maps to `Delta::Thinking` in a block of kind
`Thinking`; OpenAI proper never sends it.

### Fixtures

| File | Demonstrates |
|---|---|
| `openai/text_only.sse` | `[DONE]`, `include_usage`, `finish_reason: "stop"` |
| `openai/tool_calls.sse` | multi-chunk `function.arguments`, `index` correlation, `tool_calls` |
| `openai/no_usage_no_finish.sse` | rules 3 and 4 — a local llama.cpp-shaped transcript |
| `openai/tool_calls_no_index.sse` | rule 2's fallback path |
| `openai/stop_with_tool_calls.sse` | `finish_reason: "stop"` alongside tool calls |
| `openai/cached_tokens.sse` | `prompt_tokens_details.cached_tokens > 0` |
| `openai/reasoning_content.sse` | `delta.reasoning_content` → `Delta::Thinking` |

### Tests (`crates/providers/tests/normalize_openai.rs`)

1. `text_only_end_turn_with_usage`.
2. `tool_call_arguments_reassemble_across_chunks` — `ToolCallParsed.call.args` is the parsed
   object, not the string.
3. `tool_calls_without_index_correlate_by_id` — rule 2's fallback yields the same events as
   `tool_calls.sse`.
4. `missing_finish_reason_is_end_turn` and `missing_finish_reason_with_tools_is_tool_use` —
   rule 3, both branches.
5. `missing_usage_is_none_and_unreported` — and asserts `hit == false` while `unreported ==
   true`, so a downstream `attribute_cache_break` returns `None` at precedence rule 2.
6. `stop_with_tool_calls_is_normalized_to_tool_use` — spec §5.4's override. Without it, `core`
   would end the turn and every dispatched call would be a `LogViolation::UnansweredCall`;
   the test comment says so.
7. `length_with_tools_invalidates_the_batch`.
8. `cached_tokens_become_cache_read_and_cache_write_stays_zero`.
9. `reasoning_content_becomes_thinking_delta`.
10. `done_is_optional_and_trailing_data_ignored`.
11. `blocks_are_synthesized_text_zero_tools_from_one` — rule 1, asserted on `block` numbering.
12. `slot_counts_tools_not_blocks` — mirrors Task 4 test 12 in the other dialect.
13. `block_started_agrees_with_tool_call_parsed` — mirrors Task 4 test 13.
14. `truncated_stream_is_transport_error` — mirrors Task 4 test 10. A truncated stream must not
    be swallowed by tolerance rule 3; this is the test that keeps Q3's risk bounded.
15. `http_error_body_instead_of_sse_is_classified` — a non-2xx HTTP status never reaches this
    layer at all: `transport.rs`'s `post_sse` classifies it and returns `Err` before any body
    gets here. What this test covers instead is a 200 response whose stream body carries an
    error shape: some OpenAI-compatible proxies negotiate `content-type: text/event-stream`
    and then fail before ever picking an `event:` name, so the error rides in as a bare
    `data:` frame whose JSON has a top-level, non-null `"error"` key and no `event:` label at
    all — the normalizer must yield `Err` rather than `Truncated`.

All fixture tests go through `normalize_at_all_chunk_sizes`.

### Acceptance criteria

- All six tolerance rules appear as named comments in the source, each naming the server that
  needs it, and each has a corresponding numbered test.
- Rule 3's comment names spec §9.6 (the accepted limitation) and the quirks-config follow-up.
- Test 14 present: tolerance rule 3 does not swallow a *transport-level* truncation. That is
  what bounds the accepted limitation to cleanly-closed incomplete responses.
- Tests 12 and 13 mirror Task 4's, so both dialects are held to the same identity rules.
- `cargo test -p hephaestus-providers` green; `python3 scripts/check_boundaries.py` green.

---

## Task 6: The two `Provider` implementations, end to end

**Files:** `crates/providers/src/provider.rs` (new),
`crates/providers/src/anthropic.rs` (new), `crates/providers/src/openai.rs` (new),
`crates/providers/src/lib.rs` (edit: final re-exports, remove any scaffolding
`#![allow(dead_code)]`), `crates/providers/tests/end_to_end.rs` (new),
`crates/providers/tests/live.rs` (new).

**No new dependencies.**

### Goal

Compose the four layers into the trait `core` will hold, and prove the composition on fixtures
before proving it on a network.

### `crates/providers/src/provider.rs` — verbatim

```rust
use hephaestus_events::ModelContext;
use crate::{ProviderError, ProviderEvent, RequestParams, ShapedRequest};

/// A normalized provider stream. Boxed so `Provider` stays object-safe: `core` holds
/// `Vec<Box<dyn Provider>>` for `Recovery::Rotate` / `FallBack` (design.md 4.3).
pub type ProviderStream<'a> = Box<dyn Iterator<Item = Result<ProviderEvent, ProviderError>> + 'a>;

/// The interface designed for N (design.md 1.6).
///
/// Two phases on purpose (spec §2.3): `shape` is pure and needs no transport, `stream` is the
/// only method that touches one. That split is what lets every shaping test run without a
/// socket and every normalization test run without a dialect.
///
/// Blocking and pull-based (spec §2.2): no async runtime, no callback inversion, no channel,
/// no thread. Cancellation is `drop` — dropping the stream closes the connection.
pub trait Provider {
    /// The configured provider name, for `ErrorSource::Provider { name }`.
    fn name(&self) -> &str;

    /// Pure. `&ModelContext` is the ONLY context input, which is how the closed-surface
    /// invariant crosses this crate boundary by type (events §3.2 mechanism 5).
    fn shape(&self, ctx: &ModelContext, params: &RequestParams)
        -> Result<ShapedRequest, ProviderError>;

    /// Opens the stream. Terminality contract in spec §3.1: zero or more `Ok`, then exactly one
    /// `Ok(Finished)` or exactly one `Err`, then `None`.
    fn stream<'a>(&'a self, request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError>;
}

/// `Provider::stream` is allowed to fail before yielding anything (a connect failure, a 401).
/// Callers that want the terminality contract to cover *everything* can use this, which folds a
/// pre-stream failure into a one-item stream. `core` uses it so its loop has one shape.
pub fn into_terminal_stream<'a>(
    result: Result<ProviderStream<'a>, ProviderError>,
) -> ProviderStream<'a>;
```

### `crates/providers/src/anthropic.rs` / `openai.rs` — verbatim

```rust
pub struct AnthropicProvider<T: Transport> { /* private: config, transport */ }

impl<T: Transport> AnthropicProvider<T> {
    pub fn new(config: ProviderConfig, transport: T) -> Self;
    /// `2023-06-01`. A protocol constant, not a tuned number — the only kind of literal this
    /// crate is allowed (Global Constraint 5).
    pub const API_VERSION: &'static str = "2023-06-01";
}

pub struct OpenAiProvider<T: Transport> { /* private: config, transport */ }

impl<T: Transport> OpenAiProvider<T> {
    pub fn new(config: ProviderConfig, transport: T) -> Self;
}
```

Endpoints and headers:

| | Anthropic | OpenAI-compatible |
|---|---|---|
| URL | `{base_url}/v1/messages` | `{base_url}/v1/chat/completions` |
| Auth header | `x-api-key: {api_key}` | `authorization: Bearer {api_key}` |
| Version header | `anthropic-version: 2023-06-01` | — |
| Always | `content-type: application/json`, `accept: text/event-stream` | same |
| Then | `config.extra_headers`, verbatim, last | same |

`extra_headers` last, so a caller can override anything above it — that is the escape hatch that
keeps beta flags and gateway headers out of this crate.

### Tests (`crates/providers/tests/end_to_end.rs`)

A `FixtureTransport { body: Vec<u8>, captured: RefCell<Option<CapturedRequest>> }` implementing
`Transport`: it records the url, headers, and body it was given, and returns the fixture bytes.
No network, no `ureq`.

1. `anthropic_end_to_end_worked_example` — `ctx_two_tool_turn()` → `shape` → `stream` over
   `two_tools.sse`; asserts **both** halves: the captured request body matches Task 3's shaping
   expectations, and the event sequence matches spec §8. The only test that proves the two
   phases compose.
2. `anthropic_headers_and_url` — url ends `/v1/messages`, `x-api-key` and `anthropic-version`
   present, `extra_headers` appear last and can override `content-type`.
3. `openai_headers_and_url` — url ends `/v1/chat/completions`, `authorization: Bearer …`.
4. `pre_stream_error_folds_into_a_one_item_stream` — a transport that returns
   `Err(class: Auth)`; `into_terminal_stream` yields exactly one `Err` and then `None`.
5. `provider_is_object_safe` — `let _: Vec<Box<dyn Provider>> = vec![…];` compiles with both
   implementations. Cheap, and it is the property `core` depends on.
6. `dropping_the_stream_mid_message_is_clean` — take two events, drop the iterator, assert no
   panic and that the transport's reader was dropped.
7. `both_dialects_over_the_same_context` — `ctx_two_tool_turn()` shaped by both providers
   produces bodies whose tool-call ids are byte-identical to each other and to the context.
   Global Constraint 3 across the seam.

### Tests (`crates/providers/tests/live.rs`)

Every test `#[ignore]`d **and** env-gated, so `cargo test -- --ignored` on a machine with no key
**skips loudly rather than failing**:

```rust
/// Returns `None` and prints why when the gate is closed. Live tests call this first and
/// `return` on `None` — a missing key is not a test failure, and a silent skip is not a pass.
fn live_config(env_key: &str) -> Option<ProviderConfig>;
// gate: HEPH_LIVE_PROVIDER_TESTS=1 AND the key variable is set and non-empty.
```

8. `live_anthropic_one_turn` — `HEPH_LIVE_PROVIDER_TESTS=1` + `ANTHROPIC_API_KEY`. One turn
   asking for a single `read` tool call against a one-tool catalog. Asserts the **shape** of the
   sequence, never its content: starts with `MessageStarted`, ends with exactly one `Finished`,
   contains ≥1 `ToolCallParsed` whose `slot` is 0, and satisfies the terminality contract.
9. `live_anthropic_cache_prefix_hits_on_second_request` — issue the same shaped request twice;
   the second must report `cache.hit == true` and `attribute_cache_break` must return `None`.
   **This is design.md 2.7's invariant under actual measurement**, and it is the only test in
   the workspace that can prove the instrumentation works rather than merely compiles.
10. `live_openai_compatible_one_turn` — `HEPH_OPENAI_BASE_URL` + `HEPH_OPENAI_API_KEY`, same
    shape assertions. Skipped by default; the point is that a local llama.cpp can be pointed at
    it with two environment variables.

### Acceptance criteria

- Test 1 present: shaping and normalization are proven to compose, on a fixture.
- Test 9 present, `#[ignore]`d and gated — the cache invariant has a live prover even if it
  rarely runs.
- `grep -rn "ureq" crates/providers/src/ | grep -v transport.rs` is empty.
- `grep -rn "EventLog" crates/providers/src/` is empty.
- `grep -rn "std::env" crates/providers/src/` is empty — only `tests/live.rs` reads the
  environment.
- No `sleep`, no retry loop, no backoff anywhere in `crates/providers/src/`.
- Any scaffolding `#![allow(dead_code)]` is removed; anything still unused is wired up, deleted,
  or carries a per-item `#[allow(dead_code)]` whose comment says why.
- `cargo test -p hephaestus-providers` green, `cargo test --workspace` green,
  `python3 scripts/check_boundaries.py` green.

---

## After Task 6

`providers` is complete against design.md 1.6 and has no consumer: `core` does not exist. What
lands with `core` rather than here:

1. **The `ToolBatchInvalidated` response.** `core` must append a paired result for every voided
   call, using `SyntheticReason::TruncatedBatch` — spec §10 Q1 is RULED and routed to the
   `events` owner, which shipped the variant. **No task in this plan was blocked by it:**
   `providers` never mints a `ToolResult` and never names `SyntheticReason`, so the variant was
   `core`'s dependency, not this crate's.
2. **Logging the shaping divergence.** `core` appends
   `RecoveryApplied { recovery: FallBack, detail }` whenever `ShapedRequest::diagnostics`
   is not clean (spec §4.5). The counting is done and tested in Task 3; only the append is
   `core`'s.
3. **Retry, rotate, fall back, compress.** `providers` classifies and reports `retry_after_ms`;
   the budgets and their incident comments are `core`'s (design.md 4.3, AGENTS.md).
4. **The previous `PrefixWitness`.** `core` holds it across requests and calls
   `attribute_cache_break`; the function and its table are already done and tested.
5. **Overlapped dispatch.** `core` starts a tool on `ToolCallParsed` but logs
   `ToolCallDispatched` only after the `AssistantMessage` lands (events §5.2 rule 4; spec §2.2).
6. **An idle-stall guard** (spec §9.1), when an incident sizes it.
7. **The per-endpoint quirks config** (spec §10 Q3), when local models are actually run — an
   experiment with the hypothesis already written, not a v1 gap.
