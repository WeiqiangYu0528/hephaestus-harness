//! The prefix witness and cache-break attribution (design.md 2.7).

use hephaestus_events::CacheBreakReason;

use crate::CacheObservation;
use crate::digest::fnv1a_64;

/// Component-wise fingerprint of everything that can break a prefix cache. Component-wise, not
/// one digest, because `CacheBreakReason` distinguishes `SystemPromptChanged` from
/// `ToolCatalogChanged` and a single hash cannot.
///
/// **Every component digests the SHAPED BYTES, not the projected input.** That is what makes
/// the instrument correct by construction rather than by keeping it in sync with the shaping
/// rules: anything shaping drops (an unsigned thinking block, an empty text block) is absent
/// from the digest because it was absent from the request, so a `Shadow` that rewrites only
/// dropped content cannot be reported as a break the provider never saw (spec §4.4).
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
    /// The model requested.
    pub model: String,
    /// Digest of the shaped system prompt, or of its absence.
    pub system_digest: u64,
    /// Digest of the shaped tool catalog, or of its absence.
    pub tools_digest: u64,
    /// Digest of the sampling parameters (everything in `RequestParams` except `model`).
    pub params_digest: u64,
    /// One digest per shaped wire message, **up to and including the rolling breakpoint** —
    /// i.e. exactly the cacheable region. Messages after the breakpoint are not cached, so a
    /// change there cannot break anything and must not be measured.
    ///
    /// A `Vec`, not a single hash, because the question is not "did history change?" (it
    /// changes on every turn, by design) but "is the previously cached prefix still a
    /// prefix?". `starts_with` answers that exactly; a scalar digest cannot distinguish
    /// ordinary append-only growth from a rewrite, and would fire `HistoryRewritten` on every
    /// request.
    pub message_digests: Vec<u64>,
}

impl PrefixWitness {
    /// Hex, for `JournalEvent::RequestStarted::prefix_digest`. Combines provider + model +
    /// system + tools + `message_digests`; deliberately EXCLUDES params, which has its own
    /// field. This is the one place the message-digest VECTOR collapses to a scalar — for the
    /// log, where a per-request fingerprint is all that is wanted. Attribution never uses it.
    pub fn prefix_digest(&self) -> String {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(self.provider.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(self.model.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&self.system_digest.to_le_bytes());
        bytes.extend_from_slice(&self.tools_digest.to_le_bytes());
        for digest in &self.message_digests {
            bytes.extend_from_slice(&digest.to_le_bytes());
        }
        format!("{:016x}", fnv1a_64(&bytes))
    }

    /// Hex, for `JournalEvent::RequestStarted::params_digest`.
    pub fn params_digest(&self) -> String {
        format!("{:016x}", self.params_digest)
    }
}

/// Why this request's prefix cache broke, or `None` if it did not (spec §5.5).
///
/// Pure and total: the whole of design.md 2.7's instrumentation is one function with no IO, and
/// its test is a table. `core` holds the previous witness; the rule lives here.
///
/// Precedence, first match wins:
///
/// | # | Condition | Result |
/// |---|---|---|
/// | 1 | `observed.hit` | `None` |
/// | 2 | `observed.unreported` | `None` |
/// | 3 | `previous.is_none()` | `FirstRequest` |
/// | 4 | `(provider, model)` differs | `ModelChanged` |
/// | 5 | `system_digest` differs | `SystemPromptChanged` |
/// | 6 | `tools_digest` differs | `ToolCatalogChanged` |
/// | 7 | `!current.message_digests.starts_with(&previous.message_digests)` | `HistoryRewritten` |
/// | 8 | `params_digest` differs | `ParamsChanged` |
/// | 9 | `after_transport_retry` | `TransportRetry` |
/// | 10 | otherwise | `TtlExpired` |
///
/// **Row 7 is a prefix-extension check, not an equality check.** The previous request cached a
/// specific sequence of message bytes; the cache survives if and only if that sequence is still
/// a prefix of what we are about to send. Ordinary append-only growth extends it and passes. A
/// compaction that rewrites message *k* fails at index *k*. A rewrite confined to content
/// shaping drops, or to content after the rolling breakpoint, changes no digest in the vector
/// and correctly reports nothing: the provider never saw a different byte.
///
/// `ModelContext`'s own log-wide Shadow-count accessor is deliberately **not** a component of
/// the witness: it counts every `Shadow` in the log regardless of whether that shadow reached
/// the wire, so using it here would fire `HistoryRewritten` for rewrites the cache never
/// noticed.
///
/// Row 4 keys on the **pair**, because `CacheBreakReason` has no `ProviderChanged` variant and a
/// provider switch is, from the cache's point of view, a switch to a different instance of the
/// model.
pub fn attribute_cache_break(
    previous: Option<&PrefixWitness>,
    current: &PrefixWitness,
    observed: CacheObservation,
    // `true` when `core` is re-issuing after a transport failure. `core` knows; the wire does
    // not.
    after_transport_retry: bool,
) -> Option<CacheBreakReason> {
    if observed.hit {
        return None;
    }
    if observed.unreported {
        return None;
    }
    let previous = match previous {
        None => return Some(CacheBreakReason::FirstRequest),
        Some(previous) => previous,
    };
    if (previous.provider.as_str(), previous.model.as_str())
        != (current.provider.as_str(), current.model.as_str())
    {
        return Some(CacheBreakReason::ModelChanged);
    }
    if previous.system_digest != current.system_digest {
        return Some(CacheBreakReason::SystemPromptChanged);
    }
    if previous.tools_digest != current.tools_digest {
        return Some(CacheBreakReason::ToolCatalogChanged);
    }
    if !current
        .message_digests
        .starts_with(&previous.message_digests)
    {
        return Some(CacheBreakReason::HistoryRewritten);
    }
    if previous.params_digest != current.params_digest {
        return Some(CacheBreakReason::ParamsChanged);
    }
    if after_transport_retry {
        return Some(CacheBreakReason::TransportRetry);
    }
    Some(CacheBreakReason::TtlExpired)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn witness(
        provider: &str,
        model: &str,
        system: u64,
        tools: u64,
        params: u64,
        messages: &[u64],
    ) -> PrefixWitness {
        PrefixWitness {
            provider: provider.to_string(),
            model: model.to_string(),
            system_digest: system,
            tools_digest: tools,
            params_digest: params,
            message_digests: messages.to_vec(),
        }
    }

    fn observed(hit: bool, unreported: bool) -> CacheObservation {
        CacheObservation { hit, unreported }
    }

    #[test]
    fn row_1_hit_wins_even_when_everything_differs() {
        let previous = witness("p", "a", 1, 1, 1, &[1]);
        let current = witness("q", "b", 2, 2, 2, &[2]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(true, false), true),
            None
        );
    }

    #[test]
    fn row_2_unreported_is_none() {
        let previous = witness("p", "a", 1, 1, 1, &[1]);
        let current = witness("p", "a", 1, 1, 1, &[1]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, true), false),
            None
        );
    }

    #[test]
    fn row_3_first_request() {
        let current = witness("p", "a", 1, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(None, &current, observed(false, false), false),
            Some(CacheBreakReason::FirstRequest)
        );
    }

    #[test]
    fn row_4_model_changed() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "b", 1, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ModelChanged)
        );
    }

    /// The false-negative regression: a `provider` change alone (identical `model`) must reach
    /// `ModelChanged` rather than falling through every other row into `TtlExpired`.
    #[test]
    fn row_4_provider_changed_alone_is_model_changed() {
        let previous = witness("proxy", "a", 1, 1, 1, &[]);
        let current = witness("direct", "a", 1, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ModelChanged)
        );
    }

    #[test]
    fn row_5_system_prompt_changed() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "a", 2, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::SystemPromptChanged)
        );
    }

    #[test]
    fn row_6_tool_catalog_changed() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "a", 1, 2, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ToolCatalogChanged)
        );
    }

    #[test]
    fn row_7_history_rewritten_on_divergence() {
        let previous = witness("p", "a", 1, 1, 1, &[10, 20]);
        let current = witness("p", "a", 1, 1, 1, &[10, 99]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::HistoryRewritten)
        );
    }

    /// Row 7 is a prefix-extension check: ordinary append-only growth is NOT a rewrite.
    #[test]
    fn row_7_growth_is_not_history_rewritten() {
        let previous = witness("p", "a", 1, 1, 1, &[10, 20]);
        let current = witness("p", "a", 1, 1, 1, &[10, 20, 30]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::TtlExpired)
        );
    }

    #[test]
    fn row_8_params_changed() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "a", 1, 1, 2, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ParamsChanged)
        );
    }

    #[test]
    fn row_9_transport_retry() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "a", 1, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), true),
            Some(CacheBreakReason::TransportRetry)
        );
    }

    #[test]
    fn row_10_ttl_expired() {
        let previous = witness("p", "a", 1, 1, 1, &[]);
        let current = witness("p", "a", 1, 1, 1, &[]);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::TtlExpired)
        );
    }

    #[test]
    fn prefix_digest_excludes_params() {
        let a = witness("p", "m", 1, 2, 999, &[7]);
        let b = witness("p", "m", 1, 2, 111, &[7]);
        assert_eq!(a.prefix_digest(), b.prefix_digest());
        assert_ne!(a.params_digest(), b.params_digest());
    }
}
