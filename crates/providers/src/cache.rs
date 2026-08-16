//! The prefix witness and cache-break attribution (design.md 2.7).

use hephaestus_events::CacheBreakReason;

use crate::CacheObservation;
use crate::digest::fnv1a_64;

/// Component-wise fingerprint of everything that can break a prefix cache. Component-wise, not
/// one digest, because `CacheBreakReason` distinguishes `SystemPromptChanged` from
/// `ToolCatalogChanged` and a single hash cannot.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PrefixWitness {
    /// The model requested.
    pub model: String,
    /// Digest of the frozen system prompt.
    pub system_digest: u64,
    /// Digest of the advertised tool catalog.
    pub tools_digest: u64,
    /// Digest of the sampling parameters (everything in `RequestParams` except `model`).
    pub params_digest: u64,
    /// From `ModelContext::replace_generation()` — events built it for exactly this.
    pub replace_generation: u32,
}

impl PrefixWitness {
    /// Hex, for `JournalEvent::RequestStarted::prefix_digest`. Combines model + system + tools
    /// + replace_generation; deliberately EXCLUDES params, which has its own field.
    pub fn prefix_digest(&self) -> String {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(self.model.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&self.system_digest.to_le_bytes());
        bytes.extend_from_slice(&self.tools_digest.to_le_bytes());
        bytes.extend_from_slice(&self.replace_generation.to_le_bytes());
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
/// | 4 | `model` differs | `ModelChanged` |
/// | 5 | `system_digest` differs | `SystemPromptChanged` |
/// | 6 | `tools_digest` differs | `ToolCatalogChanged` |
/// | 7 | `replace_generation` differs | `HistoryRewritten` |
/// | 8 | `params_digest` differs | `ParamsChanged` |
/// | 9 | `after_transport_retry` | `TransportRetry` |
/// | 10 | otherwise | `TtlExpired` |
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
    if previous.model != current.model {
        return Some(CacheBreakReason::ModelChanged);
    }
    if previous.system_digest != current.system_digest {
        return Some(CacheBreakReason::SystemPromptChanged);
    }
    if previous.tools_digest != current.tools_digest {
        return Some(CacheBreakReason::ToolCatalogChanged);
    }
    if previous.replace_generation != current.replace_generation {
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
        model: &str,
        system: u64,
        tools: u64,
        params: u64,
        generation: u32,
    ) -> PrefixWitness {
        PrefixWitness {
            model: model.to_string(),
            system_digest: system,
            tools_digest: tools,
            params_digest: params,
            replace_generation: generation,
        }
    }

    fn observed(hit: bool, unreported: bool) -> CacheObservation {
        CacheObservation { hit, unreported }
    }

    #[test]
    fn row_1_hit_wins_even_when_everything_differs() {
        let previous = witness("a", 1, 1, 1, 1);
        let current = witness("b", 2, 2, 2, 2);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(true, false), true),
            None
        );
    }

    #[test]
    fn row_2_unreported_is_none() {
        let previous = witness("a", 1, 1, 1, 1);
        let current = witness("a", 1, 1, 1, 1);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, true), false),
            None
        );
    }

    #[test]
    fn row_3_first_request() {
        let current = witness("a", 1, 1, 1, 0);
        assert_eq!(
            attribute_cache_break(None, &current, observed(false, false), false),
            Some(CacheBreakReason::FirstRequest)
        );
    }

    #[test]
    fn row_4_model_changed() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("b", 1, 1, 1, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ModelChanged)
        );
    }

    #[test]
    fn row_5_system_prompt_changed() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 2, 1, 1, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::SystemPromptChanged)
        );
    }

    #[test]
    fn row_6_tool_catalog_changed() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 1, 2, 1, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ToolCatalogChanged)
        );
    }

    #[test]
    fn row_7_history_rewritten() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 1, 1, 1, 1);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::HistoryRewritten)
        );
    }

    #[test]
    fn row_8_params_changed() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 1, 1, 2, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::ParamsChanged)
        );
    }

    #[test]
    fn row_9_transport_retry() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 1, 1, 1, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), true),
            Some(CacheBreakReason::TransportRetry)
        );
    }

    #[test]
    fn row_10_ttl_expired() {
        let previous = witness("a", 1, 1, 1, 0);
        let current = witness("a", 1, 1, 1, 0);
        assert_eq!(
            attribute_cache_break(Some(&previous), &current, observed(false, false), false),
            Some(CacheBreakReason::TtlExpired)
        );
    }

    #[test]
    fn prefix_digest_excludes_params() {
        let a = witness("m", 1, 2, 999, 0);
        let b = witness("m", 1, 2, 111, 0);
        assert_eq!(a.prefix_digest(), b.prefix_digest());
        assert_ne!(a.params_digest(), b.params_digest());
    }
}
