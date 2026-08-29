//! Provider-neutral content shared by the closed-surface events.
//!
//! `providers` translates these into wire format; `events` never knows about Anthropic
//! or OpenAI block shapes.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A block of content within a message: rendered text, the model's private reasoning, or an
/// image the human supplied.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Plain text, shown to or produced by the model.
    Text {
        /// The text itself.
        text: String,
    },
    /// The model's private reasoning.
    Thinking {
        /// The reasoning text.
        text: String,
        /// Provider-supplied signature authenticating the reasoning, when the provider
        /// issues one.
        signature: Option<String>,
    },
    /// An image, by reference. The BYTES ARE NOT HERE and never will be: `events.body` is a
    /// `TEXT` column in a `STRICT` table (server-crate.md §2.1), so an inline base64
    /// screenshot would be megabytes of JSON riding every projection, every `log/events` page,
    /// and every `stream/event` frame. The bytes live in the `blobs` table of the SAME
    /// database (§2.3), which keeps "one file is the whole truth" (server-crate.md §6.1).
    Image {
        /// Content address of the bytes: the lowercase hex SHA-256 of exactly what was stored.
        /// `events` neither computes nor validates it — this crate has no hasher and no clock,
        /// for the same reason (events-crate.md §1): every constructor stays a pure function of
        /// its arguments, so replay is bit-exact.
        hash: BlobHash,
        /// The media type the provider is told, e.g. `"image/png"`. A `String`, not an enum:
        /// `events` must not know what a dialect accepts, exactly as it must not interpret
        /// `ToolSchemaSnapshot::input_schema`. The value is derived from the bytes at ingest
        /// (§2.4) and refused there if unrecognized, so nothing reaches the log unverified.
        mime: String,
        /// Pixel width, measured from the bytes at ingest.
        width: u32,
        /// Pixel height, measured from the bytes at ingest.
        height: u32,
    },
}

impl ContentBlock {
    /// Builds a `Text` block from any string-like value.
    pub fn text(s: impl Into<String>) -> Self {
        ContentBlock::Text { text: s.into() }
    }

    /// The number of members in the closed set. Mirrors `SurfaceEvent::VARIANTS`
    /// (web-client-plan.md Task 10/11 coordinator addendum item 5's kinds.ts census
    /// mandate): `ContentBlock::Image` landed in the protocol crate on 2026-08-29, so this
    /// is 3, not the plan's stale 2.
    pub const VARIANTS: usize = 3;

    /// The wire discriminant of every member, in declaration order — the `#[serde(tag =
    /// "type")]` value each variant serializes as.
    pub const NAMES: [&'static str; Self::VARIANTS] = ["text", "thinking", "image"];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            ContentBlock::Text { .. } => "text",
            ContentBlock::Thinking { .. } => "thinking",
            ContentBlock::Image { .. } => "image",
        }
    }
}

#[cfg(test)]
mod content_block_census_tests {
    use super::*;

    /// Pins `ContentBlock::NAMES` against every real variant's `kind()`, the same
    /// discipline as `SurfaceEvent`'s `kind_matches_names` — never hand-count.
    #[test]
    fn kind_matches_names() {
        let values = [
            ContentBlock::Text {
                text: String::new(),
            },
            ContentBlock::Thinking {
                text: String::new(),
                signature: None,
            },
            ContentBlock::Image {
                hash: BlobHash::new("h"),
                mime: "image/png".to_string(),
                width: 1,
                height: 1,
            },
        ];
        let kinds: Vec<&'static str> = values.iter().map(ContentBlock::kind).collect();
        assert_eq!(kinds, ContentBlock::NAMES);
    }
}

/// A content address: lowercase hex SHA-256. A newtype rather than a `String` because a bare
/// string at this position invites a path or a URL, and neither is a content address — the
/// property that makes a blob deduplicable and a session copyable is that the name IS the
/// bytes.
///
/// Not one of the plan's six named branded newtypes; left as plain `string` here — same
/// deliberate scope decision as `SteerItemId` (`crate::ids`).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct BlobHash(String);

impl BlobHash {
    /// Builds a `BlobHash` from a caller-supplied value. No validating `Deserialize` and no
    /// validating constructor: this type has no value-internal invariant to defend
    /// (events-crate.md §2.2). The fact that matters — these bytes hash to this name — is
    /// enforced once, at ingest, by the only component holding both the bytes and a hasher
    /// (`server`, not this crate: Constraint 14, no hasher here).
    pub fn new(hash: impl Into<String>) -> Self {
        BlobHash(hash.into())
    }

    /// Borrows the underlying string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The base64-encoded form of the bytes behind a `BlobHash`, as handed back by a
/// [`BlobSource`]. **Pre-encoded, not raw `Vec<u8>` — deliberately.** Every consumer of this
/// trait wants base64 on the wire (`providers::shape_anthropic`'s `source.data`,
/// `shape_openai`'s `data:` URL), and the only implementor, `server::SessionStore`, already
/// depends on `base64` for `blob/put`/`blob/get`'s own wire encoding (server-crate.md §5.3).
/// Handing back raw bytes here would force `providers` to carry its own base64 dependency just
/// to re-encode them — and Global Constraint 14 changes this plan's crate external-dependency
/// boundaries in exactly one place (`server` gaining `sha2`/`base64`), not here. `events` gains
/// no dependency either: this is a `String` field, the same treatment the wire protocol already
/// gives `PutBlob`/`GetBlob`'s `data`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BlobBytes(pub String);

impl BlobBytes {
    /// Borrows the base64 text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Resolves a [`BlobHash`] to the bytes it addresses. Defined here, beside `ContentBlock`,
/// because it is part of what an `Image` block *means* — but `events` still opens no database
/// and holds no bytes itself, for the same reason it holds no clock: every constructor here
/// stays a pure function of its arguments. `get` is implemented by whoever actually holds the
/// bytes (`server::SessionStore`) and reaches `providers::Provider::shape` the way a
/// `ModelContext` does — as data `core` hands over, via `core::EventSink::blobs()`
/// (protocol-amendments-gui.md §2.6, Ruling B6).
pub trait BlobSource {
    /// The bytes stored under `hash`, or `None` if this source has none for it. An unresolvable
    /// hash is not this trait's error to report — the caller (`shape()`) decides what "no bytes
    /// for this hash" means for its own dialect (protocol-amendments-gui.md §2.6: it is counted
    /// as `image_dropped_unresolved`, never silently substituted).
    fn get(&self, hash: &BlobHash) -> Option<BlobBytes>;
}

/// The frozen system prompt (docs/design.md 2.7). Opaque string; assembly lives in `core`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct SystemPrompt(pub String);

/// One tool exactly as advertised to the provider. `input_schema` is opaque JSON: `events`
/// must not interpret it, and must not depend on `hephaestus-tools`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ToolSchemaSnapshot {
    /// The tool's name, as advertised to the provider.
    pub name: String,
    /// The tool's description, as advertised to the provider.
    pub description: String,
    /// The tool's JSON input schema, opaque to `events`. `unknown`, never `any` (spec §3.4 rule
    /// 1): `ts-rs` has no `TS` impl for `serde_json::Value` with `serde-json-impl` off (this
    /// workspace's `default-features = false`), so this field-level override is required
    /// regardless — and `unknown` is also the semantically honest choice, forcing a narrowing
    /// at every render seam rather than letting a malformed schema flow through untyped.
    #[ts(type = "unknown")]
    pub input_schema: serde_json::Value,
}

/// Central error classification (docs/design.md 4.3). Budgets and backoff live in `core`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum ErrorClass {
    /// The provider rejected the request for exceeding a rate limit.
    RateLimit,
    /// The provider reported it was overloaded.
    Overloaded,
    /// The request timed out.
    Timeout,
    /// A transport-level failure: connection reset, DNS, TLS, and the like.
    Transport,
    /// Authentication or authorization with the provider failed.
    Auth,
    /// The request would have exceeded the model's context window.
    ContextOverflow,
    /// The provider declined to answer for policy reasons.
    ProviderRefusal,
    /// The request was malformed.
    InvalidRequest,
    /// A tool invocation failed.
    ToolFailure,
    /// The sandbox denied the operation a tool attempted.
    SandboxDenied,
    /// A human declined to approve the action.
    ApprovalDenied,
    /// An internal error not attributable to the provider, tool, or sandbox.
    Internal,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_block_serde_round_trip() {
        let json = r#"{"type":"image","hash":"9f2b","mime":"image/png","width":1024,"height":640}"#;
        let block: ContentBlock = serde_json::from_str(json).unwrap();
        assert_eq!(
            block,
            ContentBlock::Image {
                hash: BlobHash::new("9f2b"),
                mime: "image/png".to_string(),
                width: 1024,
                height: 640,
            }
        );
        let round_tripped = serde_json::to_string(&block).unwrap();
        assert_eq!(round_tripped, json);
    }

    /// Constraint 1, made visible: `ContentBlock::Image` is a payload type embedded inside
    /// existing surface bodies, not a sixth `SurfaceEvent` variant — `VARIANTS` must still be
    /// exactly 5 after this change. `surface_set_is_closed` (`crate::surface`) is the other
    /// half of this guarantee and is unmodified by this task.
    #[test]
    fn adding_image_does_not_touch_the_surface_event_closed_set() {
        assert_eq!(crate::surface::SurfaceEvent::VARIANTS, 5);
    }
}
