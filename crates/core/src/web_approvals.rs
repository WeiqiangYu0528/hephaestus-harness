//! The web approvals seam (docs/design/webfetch.md §6.2, webfetch-plan.md Task 7): what the pin
//! store says about the host a `webfetch` URL names. `core` defines [`WebApprovals`] so
//! `policy.rs`'s `AllowlistPolicy` can map it to a [`crate::policy::PolicyDecision`]; `server`
//! implements it over the on-disk store (webfetch.md §6.4, Task 10). `AllowlistPolicy` is the
//! ONLY thing that maps it — the split `mcp_approvals.rs` draws for MCP, drawn a second time.
//!
//! **`core` holds no URL parser** (webfetch-plan.md Global Constraint 15, webfetch.md §7.5), so
//! [`WebApprovals::status`] takes the model's `url` string, not a host: the implementor parses it
//! with the one parser there is and answers in this module's vocabulary. That is also why this
//! module adds no dependency — a trait and an enum over `String`, nothing `core` did not already
//! have.

/// The approval card's text for a web search whose provider is not pinned, and what a fail-closed
/// answer carries: the human sees where the query goes, and what "Allow always" covers.
///
/// PROVENANCE: docs/design/websearch.md (user rulings, 2026-10-03), verbatim — every search sends
/// the query to the provider, so it asks first, once per provider, and "Allow always" remembers the
/// provider. `server`'s pin store writes the same text for the `websearch:tavily` pin
/// (`crates/server/src/mcp_pins.rs`); this copy is the default for a store that does not.
pub const WEBSEARCH_APPROVAL_SUMMARY: &str = "Web search sends your query to Tavily \
    (api.tavily.com). \"Allow always\" approves every later Tavily search.";

/// The fail-closed answer about the search provider: not pinned, with the spec's card text and no
/// scope. What [`WebApprovals::search_status`] answers by default, and what `AllowlistPolicy`
/// uses when no store is wired at all — one value, so the two cannot drift apart.
pub(crate) fn unpinned_search() -> WebApproval {
    WebApproval::Unpinned {
        scope: String::new(),
        summary: WEBSEARCH_APPROVAL_SUMMARY.to_string(),
    }
}

/// The pin store seam (webfetch.md §6.2). `core` never implements this for real — the analog of
/// `mcp_approvals.rs`'s "no approvals wired" is `AllowlistPolicy` holding `None` (policy.rs),
/// which answers `Ask` for a `webfetch` call with a string `url` without ever calling `status`.
pub trait WebApprovals: Send + Sync {
    /// What the store says about the host `url` names. `url` is the model's `url` argument,
    /// byte-for-byte: `core` never parses, trims or normalizes it (webfetch.md §7.5), because the
    /// implementor parses with the one parser there is. Called by `AllowlistPolicy::decide` only
    /// for a `webfetch` call that carries a string `url`, and at most once per decision.
    fn status(&self, url: &str) -> WebApproval;

    /// What the store says about the web SEARCH provider — one pin per provider, covering every
    /// later search (docs/design/websearch.md: pin key `websearch:tavily`). No argument: the answer
    /// is about the provider the query goes to, never about what the query says. Called by
    /// `AllowlistPolicy::decide` for every `websearch` call, whatever its arguments, and at most
    /// once per decision.
    ///
    /// **Defaulted, and the default fails closed**: [`WebApproval::Unpinned`] with the spec's card
    /// text and no scope, so every `WebApprovals` written before search existed compiles
    /// unchanged and never lets a query leave unasked. An implementor that can answer for the
    /// provider overrides it; `Malformed` is a URL answer and means nothing here —
    /// `AllowlistPolicy` treats it as `Ask`.
    fn search_status(&self) -> WebApproval {
        unpinned_search()
    }
}

/// One answer the pin store can give (webfetch.md §6.2's decision table). Exhaustive matches, no
/// `_` arm (Global Constraint 9 of webfetch-plan.md): a fourth variant here must be a compile
/// error everywhere this is matched, starting with `AllowlistPolicy::decide`.
#[derive(Clone, PartialEq, Debug)]
pub enum WebApproval {
    /// "Allow always" was given for a scope that covers this URL (webfetch.md §6.3) — the fetch
    /// may run. Maps to `Allow`.
    Pinned,
    /// Not pinned. Maps to `Ask`, never to `Allow`.
    Unpinned {
        /// What "Allow always" would pin: `example.com`, or `example.com:8443` for a non-default
        /// port (webfetch.md §6.3, coordinator ruling R4). `decide` does not read it — the
        /// answer carries it so an implementor, and its tests, state the scope the card promises.
        scope: String,
        /// Shown to the operator under the URL on the approval card, and carried verbatim into
        /// `NoAsk`'s denial and into Plan's (webfetch.md §6.5). Written by `server`, the one place
        /// that has the parsed URL; it names exactly the `scope` above.
        summary: String,
    },
    /// The parser refuses this URL; the tool will refuse it again, before any network. Maps to
    /// `Allow` (webfetch.md §6.2): a `Deny` would hand the model a "denied" result for an
    /// argument error, and in Plan would carry the wrong text.
    Malformed {
        /// Why the parser refused the URL, in the parser's own words. `decide` does not read it;
        /// the tool reports the refusal.
        reason: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `WebApproval` carries no `Ord`/default beyond what's declared — this test exists only so
    /// the module has at least one, exercising `Clone`/`PartialEq`/`Debug` the way every other
    /// `core` vocabulary type's smoke test does, and pinning that the three answers are
    /// pairwise distinct.
    #[test]
    fn web_approval_variants_are_clone_eq_debug() {
        let pinned = WebApproval::Pinned;
        assert_eq!(pinned.clone(), pinned);

        let unpinned = WebApproval::Unpinned {
            scope: "example.com:8443".to_string(),
            summary: "example.com:8443 is not an approved webfetch host and port; \
                      \"Allow always\" approves every later fetch from example.com on port 8443"
                .to_string(),
        };
        assert_eq!(unpinned.clone(), unpinned);

        let malformed = WebApproval::Malformed {
            reason: "the URL has no host".to_string(),
        };
        assert_eq!(malformed.clone(), malformed);

        assert_ne!(pinned, unpinned);
        assert_ne!(pinned, malformed);
        assert_ne!(unpinned, malformed);
        let _ = format!("{pinned:?}{unpinned:?}{malformed:?}");
    }

    // ---- the search provider's pin (docs/design/websearch.md, user rulings 2026-10-03) ----

    /// The approval card's text, character for character from the spec: it names the provider
    /// and the host the query goes to, and says what "Allow always" covers.
    const SPEC_SUMMARY: &str = "Web search sends your query to Tavily (api.tavily.com). \
        \"Allow always\" approves every later Tavily search.";

    #[test]
    fn the_search_card_summary_is_the_specs_text_verbatim() {
        assert_eq!(WEBSEARCH_APPROVAL_SUMMARY, SPEC_SUMMARY);
    }

    /// A `WebApprovals` written before search existed — `status` only — still compiles, and its
    /// `search_status` is the fail-closed default: unpinned, with the spec's card text and no
    /// scope, whatever it answers for a URL. A store that pinned every host pins no search.
    #[test]
    fn an_implementor_with_only_status_gets_the_fail_closed_search_status() {
        struct StatusOnly;
        impl WebApprovals for StatusOnly {
            fn status(&self, _url: &str) -> WebApproval {
                WebApproval::Pinned
            }
        }
        assert_eq!(
            StatusOnly.status("https://example.com/"),
            WebApproval::Pinned
        );
        assert_eq!(
            StatusOnly.search_status(),
            WebApproval::Unpinned {
                scope: String::new(),
                summary: SPEC_SUMMARY.to_string(),
            }
        );
    }

    #[test]
    fn an_implementor_can_answer_search_status_for_itself() {
        struct Pinning;
        impl WebApprovals for Pinning {
            fn status(&self, _url: &str) -> WebApproval {
                WebApproval::Malformed {
                    reason: "not a url".to_string(),
                }
            }
            fn search_status(&self) -> WebApproval {
                WebApproval::Pinned
            }
        }
        assert_eq!(Pinning.search_status(), WebApproval::Pinned);
        assert_ne!(Pinning.status("x"), Pinning.search_status());
    }
}
