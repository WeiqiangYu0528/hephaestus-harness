//! Numeric observations: tokens, cache behavior, and latency.
//!
//! `CachePrefix` is the cache-break instrumentation required by docs/design.md 2.7 — the
//! harness's only mechanized way to know when it paid the full price of a broken prefix
//! instead of a cheap cache hit.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One numeric observation the harness made.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "metric", rename_all = "snake_case")]
pub enum MetricSample {
    /// Token accounting for one request.
    ///
    /// `#[ts(type = "number")]` on all four counts below (bigint settlement,
    /// web-client-plan.md Task 10/11 coordinator addendum): a per-request token count is
    /// bounded by the provider's context window (thousands to low millions), nowhere near
    /// `Number.MAX_SAFE_INTEGER` (2^53 - 1) — settled as `number` at the source.
    Tokens {
        /// The model that served the request.
        model: String,
        /// Input tokens consumed.
        #[ts(type = "number")]
        input: u64,
        /// Output tokens produced.
        #[ts(type = "number")]
        output: u64,
        /// Tokens served from cache.
        #[ts(type = "number")]
        cache_read: u64,
        /// Tokens newly written to cache.
        #[ts(type = "number")]
        cache_write: u64,
    },
    /// Cache-break instrumentation required by docs/design.md 2.7.
    CachePrefix {
        /// Whether the request's prefix hit the cache.
        hit: bool,
        /// Digest identifying the cache prefix.
        prefix_digest: String,
        /// Why the cache broke, when it did.
        break_reason: Option<CacheBreakReason>,
    },
    /// A timing observation.
    Latency {
        /// Which phase this measures.
        phase: LatencyPhase,
        /// Duration in milliseconds.
        ///
        /// `#[ts(type = "number")]` (bigint settlement): bounded latency, nowhere near
        /// `Number.MAX_SAFE_INTEGER`.
        #[ts(type = "number")]
        ms: u64,
    },
}

/// Why a cache prefix broke.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CacheBreakReason {
    /// The first request in the session; there was no prior prefix to hit.
    FirstRequest,
    /// The system prompt changed.
    SystemPromptChanged,
    /// The advertised tool catalog changed.
    ToolCatalogChanged,
    /// A `Shadow` rewrote history behind the cache point — compaction's real cost.
    HistoryRewritten,
    /// The model changed.
    ModelChanged,
    /// Request parameters changed.
    ParamsChanged,
    /// The provider's cache entry expired.
    TtlExpired,
    /// A transport-level retry required a fresh request.
    TransportRetry,
}

/// Which phase a `Latency` sample measures.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum LatencyPhase {
    /// Time from request start to the first streamed token.
    TimeToFirstToken,
    /// Total elapsed time for one step: the provider request **plus** everything
    /// `crates/core`'s step loop does after the assistant message — approval gating,
    /// the whole tool batch, the `unresolved` fallbacks and the `PostToolUse` hooks.
    /// `crates/core/src/step.rs` takes `started_at` before the stream but `finished_at`
    /// after that block, so this is a *step* figure, not a request figure; a caller that
    /// wants the model interval derives it from `[RequestStarted.at, AssistantMessage.at]`
    /// and the first `StreamDelta`, both of which are already in the log.
    /// See `docs/design/observability.md` §0.1 exception 2, which also records the
    /// cheapest repair (move the append before the tool batch) and why this item does
    /// not take it.
    Request,
    /// Time spent executing a tool call.
    ToolExecution,
    /// Total time for one turn.
    TurnTotal,
}
