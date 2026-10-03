//! The `WebOperations` adapter over a `hephaestus_fetch::Fetcher` (webfetch-plan.md Task 11,
//! docs/design/webfetch.md §7.5).
//!
//! This is `mcp_ops.rs` and `vcs_map.rs` one boundary over, for the network: the only place
//! `hephaestus_fetch`'s result type becomes `hephaestus_tools`' outcome type (`server` reaches the
//! `tools` types through `core`'s re-export, because `ALLOWED["server"]` names `core`, never
//! `tools`). [`map_fetched`] is a full destructure of every [`Fetched`] variant with **no `_` arm
//! and no `..`** (webfetch-plan.md Global Constraint 9): a variant or a field added in
//! `crates/fetch` is a compile error here, not a value dropped on its way to the model. The proxy
//! variants and fields of Tasks 6 and 6b (`BadProxy`, `ProxyRefused`, every `via`, `proxied`) are in
//! the match like every other.
//!
//! **This adapter is one of the one parser's three callers** (Global Constraint 15; the other two
//! are `PinStore`'s `WebApprovals` implementation and `PinningPolicy::remember`, both in
//! `mcp_pins.rs`). [`WebAdapter::fetch`] hands the model's string to `hephaestus_fetch::parse`, and
//! nothing else here reads it, so the host a human approved and the host the fetcher connects to
//! come from one function applied to one string (webfetch.md §7.5). A string the parser refuses is
//! [`WebRefusal::InvalidUrl`] in the parser's own words, and the [`Fetcher`] is never reached: no
//! name is looked up, no proxy source is asked and nothing is sent.
//!
//! **Every string a [`Fetched`] carries stays raw** (a charset, a content type, a `Location`, an
//! error detail: a server's or a library's own text). The bounds and the neutralization of
//! webfetch.md §3.7 (Global Constraint 26) belong to the `webfetch` tool, which frames the result,
//! and nothing here shortens, rewrites or filters a string. The two facts a [`Fetched`] leaves out
//! because they are constants of the fetcher — the response-size limit of a `TooLarge` and the
//! redirect limit of a `TooManyRedirects` — are read from `hephaestus_fetch::constants` and never
//! copied here. A `Timeout`'s duration is carried by the value and only changes unit, to
//! milliseconds.
//!
//! **Search (docs/design/websearch.md, brief S5)** is the same boundary for the key-bearing POST:
//! [`WebAdapter`]'s `search` reads the key from the daemon's [`CredentialStore`], posts Tavily's
//! request through `Fetcher::post_json`, and maps the `Posted` it gets back into a
//! `SearchOutcome` with [`tavily_outcome`] — the same exhaustive discipline, and the same wording
//! for every refusal and failure (the conversions are shared with [`map_fetched`]). Both halves
//! that carry logic, [`tavily_request_body`] and [`tavily_outcome`], are pure and tested without a
//! network. **A key is held for the length of one `search` call** and is never logged, printed,
//! put in an event, or returned: it leaves only as the `Authorization` header `post_json` builds,
//! and every provider-controlled string that comes back is scrubbed of it before it is mapped.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use hephaestus_core::{
    SearchHit, SearchOutcome, WebFailure, WebOperations, WebOutcome, WebPage, WebRefusal, WebStatus,
};
use hephaestus_fetch::constants::{MAX_BODY_BYTES, MAX_REDIRECTS};
use hephaestus_fetch::{Fetched, Fetcher, Posted};
use serde::{Deserialize, Serialize};

use crate::credentials::CredentialStore;

/// The one search provider this build speaks to: its id on the wire (the protocol's
/// `websearch/key` answer) and in the pin file's `websearch:` key. An id, never a name: no
/// sentence a person or the model reads says it, which is what [`SEARCH_PROVIDER_NAME`] is for.
// PROVENANCE: docs/design/websearch.md, "Names": provider id `tavily`.
pub const SEARCH_PROVIDER_ID: &str = "tavily";

/// The same provider as a person says it: what `SearchOutcome`'s `provider` carries, so every
/// sentence the `websearch` tool writes ("Tavily rejected the API key") names it this way. Display
/// only: the tool prints it and nothing branches on it, so the id above stays the one thing a pin
/// or the wire is keyed by.
// PROVENANCE: docs/design/websearch.md, "Names": display name `Tavily`. A 2026-10-03 live check
// found the tool saying the id (`tavily rejected the API key`) because the outcome carried it.
pub const SEARCH_PROVIDER_NAME: &str = "Tavily";

/// Tavily's search endpoint. `https`, so `Fetcher::post_json` accepts it; a key is never sent over
/// plain http.
// PROVENANCE: docs/design/websearch.md, "Tavily request": `POST https://api.tavily.com/search`.
const TAVILY_SEARCH_URL: &str = "https://api.tavily.com/search";

/// The most response bytes one search reads; the rest is cut and flagged (`Posted::Response`'s
/// `truncated`), and a cut answer that no longer parses is a `Protocol` failure that says so.
// PROVENANCE: brief S5's own number (coordinator, 2026-10-03), not a peer's: 512 KiB. A result
// list is ten hits of a title, a URL and an excerpt (the tool cuts each snippet at 1,000 bytes),
// about 10 KB; this is fifty times that, and a tenth of `webfetch`'s page cap
// (`hephaestus_fetch::constants::MAX_BODY_BYTES`).
const TAVILY_MAX_RESPONSE_BYTES: usize = 512 * 1024;

/// The most bytes of the provider's error message a `SearchOutcome::Status` carries.
// PROVENANCE: brief S5's own number (coordinator, 2026-10-03), not a peer's: 500 bytes. Tavily's
// error sentences are one or two lines (the plan-limit text of a 432 is about 100 bytes); the tool
// neutralizes and cuts the detail again before the model reads it.
const TAVILY_DETAIL_MAX_BYTES: usize = 500;

/// What stands in for the key wherever a provider's text echoed it. docs/design/websearch.md's own
/// word: "Any provider error text shown anywhere has the key replaced by `[redacted]` first."
// PROVENANCE: docs/design/websearch.md, "Key handling rules"; the same word `Fetcher::post_json`
// uses.
const REDACTED: &str = "[redacted]";

/// Wraps a [`Fetcher`] behind `hephaestus_tools::WebOperations` — the seam `core::Agent` hands the
/// `webfetch` and `websearch` tools through `Agent::set_web` (webfetch.md §7.5). `&self`-only, like
/// `Fetcher::fetch`: a fetcher holds no connection and no answer between calls, so one adapter
/// serves every turn thread, and every blocking or detached child, of one daemon. Which proxy a
/// call travels through is the `Fetcher`'s own business (its `ProxySource`, webfetch.md §5.8) and
/// is decided when the fetcher is built, never here.
///
/// **It also holds the daemon's one key store** ([`CredentialStore`], docs/design/websearch.md),
/// when one is wired, because the adapter is the one object every ingredients type already shares
/// and `rediscover` already carries: a `LiveIngredients` built after a provider appeared searches
/// with the same store, and answers `websearch/key` from it, without a second field to forget. The
/// key is read from the store on every search and is never held here.
pub struct WebAdapter {
    /// Shared, not owned, so that [`with_credentials`](Self::with_credentials) can build the
    /// adapter a builder needs without a `Fetcher: Clone` (it has none) and without losing the
    /// proxy source the fetcher was given.
    fetcher: Arc<Fetcher>,
    /// `None` until [`with_credentials`](Self::with_credentials): the adapter then reports every
    /// search as [`SearchOutcome::NotConfigured`].
    credentials: Option<Arc<CredentialStore>>,
}

impl WebAdapter {
    /// Wraps `fetcher`, with no key store. `LiveIngredients` builds the production value over
    /// `Fetcher::new()` (and over `Fetcher::new().with_proxy_source(..)` for a daemon with a proxy
    /// source). It connects to nothing, as `Fetcher::new` itself does none.
    #[must_use]
    pub fn new(fetcher: Fetcher) -> Self {
        WebAdapter {
            fetcher: Arc::new(fetcher),
            credentials: None,
        }
    }

    /// This adapter's fetcher, searching with the key `store` holds. A new adapter over the SAME
    /// fetcher — `&self`, so a builder holding an `Arc<WebAdapter>` replaces it without taking it
    /// apart. Does no IO; the store is first asked when a search runs.
    #[must_use]
    pub fn with_credentials(&self, store: Arc<CredentialStore>) -> Self {
        WebAdapter {
            fetcher: Arc::clone(&self.fetcher),
            credentials: Some(store),
        }
    }

    /// This adapter's key store (if any), over `fetcher` instead — what `with_web_proxy` builds.
    /// With [`with_credentials`](Self::with_credentials) it lets the two builders run in either
    /// order.
    #[must_use]
    pub fn with_fetcher(&self, fetcher: Fetcher) -> Self {
        WebAdapter {
            fetcher: Arc::new(fetcher),
            credentials: self.credentials.clone(),
        }
    }

    /// The key store wired into this adapter: what `websearch/key` reads and writes, and what the
    /// catalog flag asks.
    #[must_use]
    pub fn credentials(&self) -> Option<&Arc<CredentialStore>> {
        self.credentials.as_ref()
    }
}

impl WebOperations for WebAdapter {
    fn fetch(&self, url: &str, max_text_bytes: usize) -> WebOutcome {
        let parsed = match hephaestus_fetch::parse(url) {
            Ok(parsed) => parsed,
            Err(refusal) => {
                // `UrlRefusal`'s `Display` is a fixed sentence that never quotes the input
                // (webfetch.md §3.6), so the reason needs no neutralizing or cutting.
                return WebOutcome::Refused(WebRefusal::InvalidUrl {
                    reason: refusal.to_string(),
                });
            }
        };
        map_fetched(self.fetcher.fetch(&parsed, max_text_bytes))
    }

    /// One Tavily search. The key is read from the store now, per search, so a key saved or
    /// cleared since the last search applies to this one; no key — no store, no key anywhere, or a
    /// credentials file the store refuses — sends nothing and answers
    /// [`SearchOutcome::NotConfigured`] (`websearch/key`'s `status` is where the reason is shown).
    /// The request is built and the answer mapped by the two pure functions below.
    fn search(&self, query: &str, max_results: usize) -> SearchOutcome {
        let Some(store) = &self.credentials else {
            return SearchOutcome::NotConfigured;
        };
        let key = match store.tavily_key() {
            Ok(Some((key, _source))) => key,
            Ok(None) | Err(_) => return SearchOutcome::NotConfigured,
        };
        let endpoint = match hephaestus_fetch::parse(TAVILY_SEARCH_URL) {
            Ok(endpoint) => endpoint,
            Err(refusal) => {
                return SearchOutcome::Refused(WebRefusal::InvalidUrl {
                    reason: refusal.to_string(),
                });
            }
        };
        let posted = self.fetcher.post_json(
            &endpoint,
            key.expose(),
            &tavily_request_body(query, max_results),
            TAVILY_MAX_RESPONSE_BYTES,
        );
        tavily_outcome(posted, key.expose())
    }
}

/// Tavily's request body. A struct, not a `serde_json::Value`: this workspace's `serde_json` does
/// not enable `preserve_order`, so a `Value` object would sort its keys, and the spec's order is
/// the one written down.
#[derive(Serialize)]
struct TavilyRequest<'a> {
    query: &'a str,
    max_results: usize,
    search_depth: &'static str,
    include_answer: bool,
    include_raw_content: bool,
}

/// The request body for `query`, as the spec writes it: `{"query":"…","max_results":N,
/// "search_depth":"basic","include_answer":false,"include_raw_content":false}` (basic depth is one
/// credit). `query` is the model's string; `serde_json` escapes it, so it stays inside the one
/// JSON string it is put in. `max_results` is the tool's already-clamped count.
fn tavily_request_body(query: &str, max_results: usize) -> Vec<u8> {
    serde_json::to_vec(&TavilyRequest {
        query,
        max_results,
        search_depth: "basic",
        include_answer: false,
        include_raw_content: false,
    })
    .expect("a string, a number, a literal and two booleans always serialize")
}

/// The part of a 2xx answer this adapter reads. Every other member (`score`, `raw_content`,
/// `response_time`, …) is ignored.
#[derive(Deserialize)]
struct TavilyAnswer {
    results: Vec<TavilyHit>,
}

/// One hit as Tavily sends it. Each member is optional: an absent or `null` one is an empty
/// string (or no date), never a failed answer.
#[derive(Deserialize)]
struct TavilyHit {
    title: Option<String>,
    url: Option<String>,
    content: Option<String>,
    published_date: Option<String>,
}

/// `hephaestus_fetch::Posted` -> `hephaestus_tools::SearchOutcome`, variant for variant and field
/// for field. Exhaustive, no `_` arm (this module's doc): a variant or a field added in
/// `crates/fetch` is a compile error here. Every refusal and failure is worded as the fetch path
/// words it ([`map_fetched`] shares the conversions below), so the tool says the same thing for
/// the same condition; only `NotHttps` has no `Fetched` twin.
///
/// `key` is the key the request carried, for one purpose: scrubbing. `Fetcher::post_json` already
/// replaces an echoed key in the body and in every failure string; every provider-controlled
/// string is scrubbed here again, so that a regression there cannot reach the model.
fn tavily_outcome(posted: Posted, key: &str) -> SearchOutcome {
    match posted {
        Posted::Response {
            status,
            body,
            truncated,
        } => {
            if (200..300).contains(&status) {
                tavily_results(&body, truncated)
            } else {
                SearchOutcome::Status {
                    provider: SEARCH_PROVIDER_NAME.to_string(),
                    status,
                    detail: tavily_status_detail(&body, key),
                }
            }
        }
        Posted::NotHttps { host } => SearchOutcome::Refused(WebRefusal::InvalidUrl {
            reason: format!(
                "{host} is not an https address; a search key is never sent over plain http"
            ),
        }),
        Posted::Blocked {
            host,
            address,
            range,
            what,
            proxied,
        } => SearchOutcome::Refused(blocked_address(host, address, range, what, proxied)),
        Posted::NameRefused { host, what } => SearchOutcome::Refused(blocked_name(host, what)),
        Posted::BadProxy { source, reason } => {
            SearchOutcome::Refused(WebRefusal::BadProxy { source, reason })
        }
        Posted::Dns { host, detail } => SearchOutcome::Failed(WebFailure::Dns {
            host,
            detail: scrub(detail, key),
        }),
        Posted::Connect { detail, via } => SearchOutcome::Failed(WebFailure::Connect {
            detail: scrub(detail, key),
            via,
        }),
        Posted::ProxyRefused { via, detail } => SearchOutcome::Failed(WebFailure::ProxyRefused {
            via,
            detail: scrub(detail, key),
        }),
        Posted::Tls { detail, via } => SearchOutcome::Failed(WebFailure::Tls {
            detail: scrub(detail, key),
            via,
        }),
        Posted::Timeout { after, via } => SearchOutcome::Failed(timed_out(after, via)),
        Posted::Protocol { detail, via } => SearchOutcome::Failed(WebFailure::Protocol {
            detail: scrub(detail, key),
            via,
        }),
    }
}

/// A 2xx answer's hits, or the `Protocol` failure a body that is not the JSON a search returns
/// is. The failure's sentence is fixed: it quotes neither the body nor `serde_json`'s own text,
/// which repeats the input it choked on. A body cut at the cap that no longer parses says so.
fn tavily_results(body: &[u8], truncated: bool) -> SearchOutcome {
    match serde_json::from_slice::<TavilyAnswer>(body) {
        Ok(answer) => SearchOutcome::Results {
            provider: SEARCH_PROVIDER_NAME.to_string(),
            hits: answer.results.into_iter().map(search_hit).collect(),
        },
        Err(_) => SearchOutcome::Failed(WebFailure::Protocol {
            detail: if truncated {
                format!(
                    "the answer ran past {} KiB and was cut off before it ended",
                    TAVILY_MAX_RESPONSE_BYTES / 1024
                )
            } else {
                "the answer was not the JSON a Tavily search returns".to_string()
            },
            via: None,
        }),
    }
}

/// One Tavily hit as a `SearchHit`: `content` is the snippet, `published_date` the date (none
/// when absent or empty).
fn search_hit(hit: TavilyHit) -> SearchHit {
    SearchHit {
        title: hit.title.unwrap_or_default(),
        url: hit.url.unwrap_or_default(),
        snippet: hit.content.unwrap_or_default(),
        published: hit.published_date.filter(|date| !date.is_empty()),
    }
}

/// What Tavily said about a status outside 2xx: `detail.error` when the body is JSON that has it
/// (Tavily's own shape, `{"detail":{"error":"…"}}`), else the body's text, trimmed — then the key
/// replaced, then at most [`TAVILY_DETAIL_MAX_BYTES`] bytes. The key goes first: cutting first
/// could leave a prefix of it behind that no replacement would then find.
fn tavily_status_detail(body: &[u8], key: &str) -> String {
    let message = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|document| {
            document
                .get("detail")?
                .get("error")?
                .as_str()
                .map(str::to_owned)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_owned());
    let scrubbed = scrub(message, key);
    cut_to_bytes(&scrubbed, TAVILY_DETAIL_MAX_BYTES).to_owned()
}

/// `text` with every occurrence of `key` replaced by [`REDACTED`]. An empty `key` replaces
/// nothing (`str::replace` would otherwise insert the marker between every character).
fn scrub(text: String, key: &str) -> String {
    if key.is_empty() || !text.contains(key) {
        text
    } else {
        text.replace(key, REDACTED)
    }
}

/// `text` cut to at most `max` bytes, on a character boundary.
fn cut_to_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The guard's refusal of an address a name resolved to, as `WebRefusal::BlockedAddress`: shared
/// by [`map_fetched`] and [`tavily_outcome`], so a fetch and a search word it identically.
fn blocked_address(
    host: String,
    address: IpAddr,
    range: &'static str,
    what: &'static str,
    proxied: bool,
) -> WebRefusal {
    WebRefusal::BlockedAddress {
        host,
        address: address.to_string(),
        range: range.to_string(),
        what: what.to_string(),
        proxied,
    }
}

/// A name refused by rule, as `WebRefusal::BlockedName` (shared, as [`blocked_address`] is).
fn blocked_name(host: String, what: &'static str) -> WebRefusal {
    WebRefusal::BlockedName {
        host,
        what: what.to_string(),
    }
}

/// A budget that ran out, as `WebFailure::Timeout` (shared, as [`blocked_address`] is).
/// Saturating, never wrapping: `Duration::as_millis` is a `u128`, and the budget is 30 seconds —
/// the clamp only matters to a value no `Fetcher` produces.
fn timed_out(after: Duration, via: Option<String>) -> WebFailure {
    WebFailure::Timeout {
        after_ms: u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
        via,
    }
}

/// `hephaestus_fetch::Fetched` -> `hephaestus_tools::WebOutcome`, variant for variant and field for
/// field. Exhaustive, no `_` arm and no `..` (this module's doc). Every URL becomes
/// `FetchUrl::as_string()`'s canonical text; a result's `host` is `FetchUrl::host_key()` of the URL
/// that **answered** — never of the one asked for, since a followed redirect can change it, and the
/// tool names this host in the notice it puts above the page (webfetch.md §3.2).
fn map_fetched(fetched: Fetched) -> WebOutcome {
    match fetched {
        Fetched::Page {
            requested,
            url,
            status,
            content_type,
            converted,
            received_bytes,
            text,
            truncated,
        } => WebOutcome::Page(WebPage {
            requested: requested.as_string(),
            host: url.host_key(),
            url: url.as_string(),
            status,
            content_type,
            converted,
            received_bytes,
            text,
            truncated,
        }),
        Fetched::Status {
            url,
            status,
            reason,
            text,
            truncated,
        } => WebOutcome::Status(WebStatus {
            host: url.host_key(),
            url: url.as_string(),
            status,
            reason,
            text,
            truncated,
        }),
        Fetched::Redirected { from, to, status } => WebOutcome::Redirected {
            from: from.as_string(),
            to: to.as_string(),
            status,
        },
        Fetched::BadRedirect {
            from,
            location,
            reason,
        } => WebOutcome::Refused(WebRefusal::BadRedirect {
            from: from.as_string(),
            location,
            reason,
        }),
        Fetched::Blocked {
            host,
            address,
            range,
            what,
            proxied,
        } => WebOutcome::Refused(blocked_address(host, address, range, what, proxied)),
        Fetched::NameRefused { host, what } => WebOutcome::Refused(blocked_name(host, what)),
        Fetched::Binary { content_type } => {
            WebOutcome::Refused(WebRefusal::Binary { content_type })
        }
        Fetched::TooLarge { declared } => WebOutcome::Refused(WebRefusal::TooLarge {
            declared,
            // The limit the declared length exceeded: `Fetched::TooLarge` is only ever produced
            // against this constant (`fetch.rs`'s content gate), and `usize` -> `u64` cannot fail
            // on a platform this workspace builds for.
            limit: u64::try_from(MAX_BODY_BYTES).unwrap_or(u64::MAX),
        }),
        Fetched::UnsupportedCharset { charset } => {
            WebOutcome::Refused(WebRefusal::UnsupportedCharset { charset })
        }
        Fetched::TooManyRedirects { last } => WebOutcome::Refused(WebRefusal::TooManyRedirects {
            limit: MAX_REDIRECTS,
            last: last.as_string(),
        }),
        Fetched::BadProxy { source, reason } => {
            WebOutcome::Refused(WebRefusal::BadProxy { source, reason })
        }
        Fetched::Dns { host, detail } => WebOutcome::Failed(WebFailure::Dns { host, detail }),
        Fetched::Connect { detail, via } => WebOutcome::Failed(WebFailure::Connect { detail, via }),
        Fetched::ProxyRefused { via, detail } => {
            WebOutcome::Failed(WebFailure::ProxyRefused { via, detail })
        }
        Fetched::Tls { detail, via } => WebOutcome::Failed(WebFailure::Tls { detail, via }),
        Fetched::Timeout { after, via } => WebOutcome::Failed(timed_out(after, via)),
        Fetched::Protocol { detail, via } => {
            WebOutcome::Failed(WebFailure::Protocol { detail, via })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use hephaestus_fetch::constants::FETCH_TIMEOUT;
    use hephaestus_fetch::{FetchUrl, ProxySettings, ProxySource};

    use super::*;

    /// `text` through the one parser: the only way to hold a `FetchUrl`, and so the only way a
    /// hand-built [`Fetched`] below can name a URL.
    fn url(text: &str) -> FetchUrl {
        hephaestus_fetch::parse(text)
            .unwrap_or_else(|refusal| panic!("{text:?} must parse: {refusal}"))
    }

    /// A `ProxySource` that only counts how often it is asked. `Fetcher::fetch` asks its source
    /// once, as its first act (`fetch.rs`'s "one proxy snapshot"), so a count of zero proves the
    /// fetcher was never called.
    struct CountingSource {
        asked: AtomicUsize,
    }

    impl ProxySource for CountingSource {
        fn settings(&self, _deadline: Instant) -> ProxySettings {
            self.asked.fetch_add(1, Ordering::SeqCst);
            ProxySettings::default()
        }
    }

    /// Every [`Fetched`] variant's name, written once here and once in [`variant_name`]'s
    /// exhaustive match: a variant added to the enum is a compile error in `map_fetched` and in
    /// `variant_name`, and the second of those sits beside this list, where the test that needs a
    /// new table row for it is.
    const EVERY_VARIANT: &[&str] = &[
        "Page",
        "Status",
        "Redirected",
        "BadRedirect",
        "Blocked",
        "NameRefused",
        "Binary",
        "TooLarge",
        "UnsupportedCharset",
        "TooManyRedirects",
        "BadProxy",
        "Dns",
        "Connect",
        "ProxyRefused",
        "Tls",
        "Timeout",
        "Protocol",
    ];

    /// The name of `fetched`'s variant. Exhaustive, no `_` arm (Global Constraint 9).
    fn variant_name(fetched: &Fetched) -> &'static str {
        match fetched {
            Fetched::Page { .. } => "Page",
            Fetched::Status { .. } => "Status",
            Fetched::Redirected { .. } => "Redirected",
            Fetched::BadRedirect { .. } => "BadRedirect",
            Fetched::Blocked { .. } => "Blocked",
            Fetched::NameRefused { .. } => "NameRefused",
            Fetched::Binary { .. } => "Binary",
            Fetched::TooLarge { .. } => "TooLarge",
            Fetched::UnsupportedCharset { .. } => "UnsupportedCharset",
            Fetched::TooManyRedirects { .. } => "TooManyRedirects",
            Fetched::BadProxy { .. } => "BadProxy",
            Fetched::Dns { .. } => "Dns",
            Fetched::Connect { .. } => "Connect",
            Fetched::ProxyRefused { .. } => "ProxyRefused",
            Fetched::Tls { .. } => "Tls",
            Fetched::Timeout { .. } => "Timeout",
            Fetched::Protocol { .. } => "Protocol",
        }
    }

    /// One hand-built [`Fetched`] and the [`WebOutcome`] it must map to, for every variant, the
    /// proxied forms (`via: Some(..)`, `proxied: true`) beside the direct ones. The expected values
    /// are written out, not computed by the code under test: a URL as its canonical text, a host
    /// without its port, a limit from the crate's own constant.
    fn table() -> Vec<(&'static str, Fetched, WebOutcome)> {
        let proxy = "127.0.0.1:9090 (macOS system proxy)";
        vec![
            (
                // The model asked for `Example.com` over http with a fragment; a redirect was
                // followed to another host and port. `host` is the answering URL's, port left out.
                "Page",
                Fetched::Page {
                    requested: url("http://Example.com/docs#intro"),
                    url: url("https://www.example.com:8443/docs/intro?x=1"),
                    status: 200,
                    content_type: "text/html".to_string(),
                    converted: true,
                    received_bytes: 48_213,
                    text: "# Introduction".to_string(),
                    truncated: true,
                },
                WebOutcome::Page(WebPage {
                    requested: "http://example.com/docs".to_string(),
                    url: "https://www.example.com:8443/docs/intro?x=1".to_string(),
                    host: "www.example.com".to_string(),
                    status: 200,
                    content_type: "text/html".to_string(),
                    converted: true,
                    received_bytes: 48_213,
                    text: "# Introduction".to_string(),
                    truncated: true,
                }),
            ),
            (
                "Status",
                Fetched::Status {
                    url: url("https://example.com/missing"),
                    status: 404,
                    reason: "Not Found".to_string(),
                    text: "gone".to_string(),
                    truncated: false,
                },
                WebOutcome::Status(WebStatus {
                    url: "https://example.com/missing".to_string(),
                    host: "example.com".to_string(),
                    status: 404,
                    reason: "Not Found".to_string(),
                    text: "gone".to_string(),
                    truncated: false,
                }),
            ),
            (
                "Redirected",
                Fetched::Redirected {
                    from: url("http://example.com/a"),
                    to: url("https://www.example.com/a"),
                    status: 301,
                },
                WebOutcome::Redirected {
                    from: "http://example.com/a".to_string(),
                    to: "https://www.example.com/a".to_string(),
                    status: 301,
                },
            ),
            (
                "BadRedirect",
                Fetched::BadRedirect {
                    from: url("https://example.com/a"),
                    location: "file:///etc/passwd".to_string(),
                    reason: "the URL must start with http:// or https://".to_string(),
                },
                WebOutcome::Refused(WebRefusal::BadRedirect {
                    from: "https://example.com/a".to_string(),
                    location: "file:///etc/passwd".to_string(),
                    reason: "the URL must start with http:// or https://".to_string(),
                }),
            ),
            (
                "Blocked",
                Fetched::Blocked {
                    host: "localtest.me".to_string(),
                    address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    range: "127.0.0.0/8",
                    what: "a loopback address",
                    proxied: false,
                },
                WebOutcome::Refused(WebRefusal::BlockedAddress {
                    host: "localtest.me".to_string(),
                    address: "127.0.0.1".to_string(),
                    range: "127.0.0.0/8".to_string(),
                    what: "a loopback address".to_string(),
                    proxied: false,
                }),
            ),
            (
                // The proxied local-answer check, over an IPv6 answer: `proxied` survives.
                "Blocked",
                Fetched::Blocked {
                    host: "intranet.example".to_string(),
                    address: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    range: "::1/128",
                    what: "the IPv6 loopback address",
                    proxied: true,
                },
                WebOutcome::Refused(WebRefusal::BlockedAddress {
                    host: "intranet.example".to_string(),
                    address: "::1".to_string(),
                    range: "::1/128".to_string(),
                    what: "the IPv6 loopback address".to_string(),
                    proxied: true,
                }),
            ),
            (
                "NameRefused",
                Fetched::NameRefused {
                    host: "metadata.google.internal".to_string(),
                    what: "a cloud metadata name",
                },
                WebOutcome::Refused(WebRefusal::BlockedName {
                    host: "metadata.google.internal".to_string(),
                    what: "a cloud metadata name".to_string(),
                }),
            ),
            (
                "Binary",
                Fetched::Binary {
                    content_type: "application/pdf".to_string(),
                },
                WebOutcome::Refused(WebRefusal::Binary {
                    content_type: "application/pdf".to_string(),
                }),
            ),
            (
                // `limit` is the crate's own constant, which `Fetched::TooLarge` does not carry.
                "TooLarge",
                Fetched::TooLarge {
                    declared: 6_000_000,
                },
                WebOutcome::Refused(WebRefusal::TooLarge {
                    declared: 6_000_000,
                    limit: u64::try_from(MAX_BODY_BYTES).expect("a usize constant fits a u64"),
                }),
            ),
            (
                "UnsupportedCharset",
                Fetched::UnsupportedCharset {
                    charset: "shift_jis".to_string(),
                },
                WebOutcome::Refused(WebRefusal::UnsupportedCharset {
                    charset: "shift_jis".to_string(),
                }),
            ),
            (
                // `limit` is the crate's own constant here too.
                "TooManyRedirects",
                Fetched::TooManyRedirects {
                    last: url("https://example.com/loop"),
                },
                WebOutcome::Refused(WebRefusal::TooManyRedirects {
                    limit: MAX_REDIRECTS,
                    last: "https://example.com/loop".to_string(),
                }),
            ),
            (
                "BadProxy",
                Fetched::BadProxy {
                    source: "HTTPS_PROXY".to_string(),
                    reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
                },
                WebOutcome::Refused(WebRefusal::BadProxy {
                    source: "HTTPS_PROXY".to_string(),
                    reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
                }),
            ),
            (
                "Dns",
                Fetched::Dns {
                    host: "nonexistent.example".to_string(),
                    detail: "failed to lookup address information".to_string(),
                },
                WebOutcome::Failed(WebFailure::Dns {
                    host: "nonexistent.example".to_string(),
                    detail: "failed to lookup address information".to_string(),
                }),
            ),
            (
                "Connect",
                Fetched::Connect {
                    detail: "connection refused".to_string(),
                    via: None,
                },
                WebOutcome::Failed(WebFailure::Connect {
                    detail: "connection refused".to_string(),
                    via: None,
                }),
            ),
            (
                "Connect",
                Fetched::Connect {
                    detail: "connection refused".to_string(),
                    via: Some(proxy.to_string()),
                },
                WebOutcome::Failed(WebFailure::Connect {
                    detail: "connection refused".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                "ProxyRefused",
                Fetched::ProxyRefused {
                    via: proxy.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                },
                WebOutcome::Failed(WebFailure::ProxyRefused {
                    via: proxy.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                }),
            ),
            (
                "Tls",
                Fetched::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: None,
                },
                WebOutcome::Failed(WebFailure::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: None,
                }),
            ),
            (
                "Tls",
                Fetched::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: Some(proxy.to_string()),
                },
                WebOutcome::Failed(WebFailure::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                // The budget, in milliseconds, written as seconds times a thousand so that the
                // expectation does not repeat the adapter's own conversion.
                "Timeout",
                Fetched::Timeout {
                    after: FETCH_TIMEOUT,
                    via: None,
                },
                WebOutcome::Failed(WebFailure::Timeout {
                    after_ms: FETCH_TIMEOUT.as_secs() * 1_000,
                    via: None,
                }),
            ),
            (
                "Timeout",
                Fetched::Timeout {
                    after: Duration::from_millis(1_500),
                    via: Some(proxy.to_string()),
                },
                WebOutcome::Failed(WebFailure::Timeout {
                    after_ms: 1_500,
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                "Protocol",
                Fetched::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: None,
                },
                WebOutcome::Failed(WebFailure::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: None,
                }),
            ),
            (
                "Protocol",
                Fetched::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: Some(proxy.to_string()),
                },
                WebOutcome::Failed(WebFailure::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
        ]
    }

    /// webfetch-plan.md Task 11's table test: every `Fetched` variant, hand-built, maps to exactly
    /// the `WebOutcome` written beside it, field for field, with no network. The table must also
    /// name every variant there is, so that a row cannot be forgotten when one is added.
    #[test]
    fn every_fetched_variant_maps_field_for_field_to_its_web_outcome() {
        let table = table();

        let covered: BTreeSet<&str> = table.iter().map(|(name, ..)| *name).collect();
        let expected: BTreeSet<&str> = EVERY_VARIANT.iter().copied().collect();
        assert_eq!(
            covered, expected,
            "the table must hold a row for every Fetched variant, and no other name"
        );

        for (name, fetched, outcome) in table {
            assert_eq!(
                variant_name(&fetched),
                name,
                "a table row is labelled with the variant it holds"
            );
            assert_eq!(map_fetched(fetched), outcome, "the {name} row");
        }
    }

    /// The `host` of a page names the URL that answered, not the one asked for: after a followed
    /// redirect the two differ, and the tool names this host in the notice above the text
    /// (webfetch.md §3.2) — the host whose bytes the model is about to read. The same holds for a
    /// status.
    #[test]
    fn a_result_names_the_host_of_the_url_that_answered_and_not_the_one_asked_for() {
        let page = map_fetched(Fetched::Page {
            requested: url("https://a.example/x"),
            url: url("https://b.example/y"),
            status: 200,
            content_type: "text/plain".to_string(),
            converted: false,
            received_bytes: 2,
            text: "ok".to_string(),
            truncated: false,
        });
        match page {
            WebOutcome::Page(page) => {
                assert_eq!(page.requested, "https://a.example/x");
                assert_eq!(page.url, "https://b.example/y");
                assert_eq!(page.host, "b.example");
            }
            other => panic!("expected a page, got {other:?}"),
        }

        let status = map_fetched(Fetched::Status {
            url: url("https://b.example:8443/y"),
            status: 500,
            reason: "Internal Server Error".to_string(),
            text: String::new(),
            truncated: false,
        });
        match status {
            WebOutcome::Status(status) => assert_eq!(
                status.host, "b.example",
                "the host is the parser's host key: no port, which the url field carries"
            ),
            other => panic!("expected a status, got {other:?}"),
        }
    }

    /// A duration that does not fit `u64` milliseconds saturates rather than wrapping to a small
    /// number: `Duration::MAX` is about 1.8e22 milliseconds. No `Fetcher` produces one; the
    /// conversion is total because the match must be.
    #[test]
    fn a_timeout_too_long_for_u64_milliseconds_saturates() {
        let mapped = map_fetched(Fetched::Timeout {
            after: Duration::MAX,
            via: None,
        });
        assert_eq!(
            mapped,
            WebOutcome::Failed(WebFailure::Timeout {
                after_ms: u64::MAX,
                via: None,
            })
        );
    }

    /// webfetch-plan.md Task 11: a malformed URL is `Refused(InvalidUrl)` in the parser's own
    /// words, with no network — and "no network" is measured, not assumed: the adapter's fetcher
    /// holds a `ProxySource` that `Fetcher::fetch` asks as its first act, and it is asked zero times
    /// across every refusal below. (`Fetcher::new()` has no loopback allowance, so a URL that did
    /// parse would have gone to the real network; none of these parses.)
    #[test]
    fn a_malformed_url_is_invalid_url_in_the_parsers_words_and_the_fetcher_is_never_reached() {
        let source = Arc::new(CountingSource {
            asked: AtomicUsize::new(0),
        });
        let adapter = WebAdapter::new(
            Fetcher::new().with_proxy_source(Arc::clone(&source) as Arc<dyn ProxySource>),
        );

        let too_long = format!("https://example.com/{}", "a".repeat(3_000));
        for malformed in [
            "",
            "   ",
            "example.com",
            "ftp://example.com/",
            "file:///etc/passwd",
            "http:example.com",
            "https://user:secret@example.com/",
            "https://example.com\\evil.test/",
            "https://exa mple.com/",
            "http://0x7f.1/",
            "https://[::1%eth0]/",
            too_long.as_str(),
        ] {
            let refusal = hephaestus_fetch::parse(malformed)
                .expect_err("every string in this list is refused by the parser");
            assert_eq!(
                adapter.fetch(malformed, 40_000),
                WebOutcome::Refused(WebRefusal::InvalidUrl {
                    reason: refusal.to_string(),
                }),
                "{malformed:?}"
            );
        }
        assert_eq!(
            source.asked.load(Ordering::SeqCst),
            0,
            "a refused URL must never reach the fetcher: nothing is looked up, asked or sent"
        );
    }

    /// The adapter is what `Arc<dyn WebOperations>` holds in `LiveIngredients`, shared by every
    /// turn thread and every child of a daemon: it must be `Send + Sync`, which `WebOperations`
    /// itself requires.
    #[test]
    fn the_adapter_is_a_send_sync_web_operations() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WebAdapter>();
        let _shared: Arc<dyn WebOperations> = Arc::new(WebAdapter::new(Fetcher::new()));
    }

    // ---- websearch: Tavily's request and answer (docs/design/websearch.md, brief S5) -----------
    //
    // `tavily_request_body` and `tavily_outcome` are pure, so everything below runs without a
    // network. The one live call, `WebAdapter::search`, is exercised up to the network's edge: a
    // proxy source that refuses every route ends the post as `Posted::BadProxy`, with no lookup
    // and no socket, which still proves the key was read, the request was built and the answer
    // was mapped.

    /// A key-shaped string every leak assertion in this section looks for.
    const KEY: &str = "tvly-SECRET-0123456789abcdef";

    /// A 2xx-or-not answer whose body was not cut.
    fn answer(status: u16, body: &str) -> Posted {
        Posted::Response {
            status,
            body: body.as_bytes().to_vec(),
            truncated: false,
        }
    }

    fn search_hit(title: &str, url: &str, snippet: &str, published: Option<&str>) -> SearchHit {
        SearchHit {
            title: title.to_string(),
            url: url.to_string(),
            snippet: snippet.to_string(),
            published: published.map(str::to_string),
        }
    }

    /// The `Status` the tool will word, for `status` and `detail`. It names the provider by its
    /// display name (`Tavily`), spelled out here rather than read from [`SEARCH_PROVIDER_NAME`], so
    /// the test pins the word and not just the constant: the tool prints it as given, so an adapter
    /// that answered with the id (`tavily`) would put the lowercase id in front of the model.
    fn status_outcome(status: u16, detail: &str) -> SearchOutcome {
        SearchOutcome::Status {
            provider: "Tavily".to_string(),
            status,
            detail: detail.to_string(),
        }
    }

    /// The `detail` of a `Status` outcome; panics on any other outcome.
    fn detail_of(outcome: &SearchOutcome) -> &str {
        match outcome {
            SearchOutcome::Status { detail, .. } => detail,
            other => panic!("expected a Status outcome, got {other:?}"),
        }
    }

    #[test]
    fn tavily_request_body_is_the_specs_json_in_the_specs_field_order() {
        assert_eq!(
            tavily_request_body("rust lifetimes", 5),
            br#"{"query":"rust lifetimes","max_results":5,"search_depth":"basic","include_answer":false,"include_raw_content":false}"#
                .to_vec()
        );
        assert_eq!(
            tavily_request_body("q", 10),
            br#"{"query":"q","max_results":10,"search_depth":"basic","include_answer":false,"include_raw_content":false}"#
                .to_vec()
        );
    }

    /// The query is the model's string. However it is spelled, it stays inside the one JSON
    /// string it was put in: the body parses, `query` reads back as exactly what went in, and
    /// no key but the five the spec names exists.
    #[test]
    fn tavily_request_body_keeps_a_hostile_query_inside_one_json_string() {
        let query = "say \"hi\"\\ and\nthen \",\"include_raw_content\":true,\"x\":\" é 日本 \u{0}";
        let body = tavily_request_body(query, 3);
        let parsed: serde_json::Value =
            serde_json::from_slice(&body).expect("the body is always valid JSON");
        assert_eq!(parsed["query"], query);
        assert_eq!(parsed["max_results"], 3);
        assert_eq!(parsed["include_raw_content"], false);
        let keys: BTreeSet<&str> = parsed
            .as_object()
            .expect("the body is one JSON object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "query",
                "max_results",
                "search_depth",
                "include_answer",
                "include_raw_content",
            ])
        );
        assert!(!body.contains(&b'\n'), "a newline in the query is escaped");
    }

    #[test]
    fn a_200_with_hits_maps_title_url_content_and_published_date() {
        // Two hits; the second has no date. The extra members Tavily sends (`score`,
        // `raw_content`, the top-level `query`, `response_time`) are ignored.
        let body = r#"{"query":"rust","response_time":0.42,"results":[
            {"title":"Rust","url":"https://www.rust-lang.org/","content":"A language empowering everyone.","score":0.98,"raw_content":null,"published_date":"Mon, 01 Jan 2024 00:00:00 GMT"},
            {"title":"The Book","url":"https://doc.rust-lang.org/book/","content":"Learn Rust.","score":0.5}
        ]}"#;
        for status in [200, 201, 299] {
            assert_eq!(
                tavily_outcome(answer(status, body), KEY),
                SearchOutcome::Results {
                    provider: "Tavily".to_string(),
                    hits: vec![
                        search_hit(
                            "Rust",
                            "https://www.rust-lang.org/",
                            "A language empowering everyone.",
                            Some("Mon, 01 Jan 2024 00:00:00 GMT"),
                        ),
                        search_hit(
                            "The Book",
                            "https://doc.rust-lang.org/book/",
                            "Learn Rust.",
                            None,
                        ),
                    ],
                },
                "status {status}"
            );
        }
    }

    /// A search that found nothing is a result, not a failure; and a hit member that is absent,
    /// `null` or (for the date) empty is an empty string or no date — never a failed answer.
    #[test]
    fn a_200_with_no_hits_is_an_empty_list_and_a_missing_member_is_an_empty_string() {
        assert_eq!(
            tavily_outcome(answer(200, r#"{"results":[]}"#), KEY),
            SearchOutcome::Results {
                provider: "Tavily".to_string(),
                hits: vec![],
            }
        );
        assert_eq!(
            tavily_outcome(
                answer(
                    200,
                    r#"{"results":[{"url":"https://a.test/","title":null,"published_date":""}]}"#
                ),
                KEY
            ),
            SearchOutcome::Results {
                provider: "Tavily".to_string(),
                hits: vec![search_hit("", "https://a.test/", "", None)],
            }
        );
    }

    /// A 2xx whose body is not the JSON a search returns is `Failed(Protocol)` in a fixed
    /// sentence. Nothing the provider (or `serde_json`, which quotes input) said is repeated.
    #[test]
    fn a_malformed_200_is_a_protocol_failure_that_quotes_nothing() {
        for body in [
            "",
            "not json at all PROVIDER-TEXT",
            "[]",
            "{}",
            r#"{"results":null}"#,
            r#"{"results":{}}"#,
            r#"{"results":[1]}"#,
            r#"{"results":[{"title":5,"note":"PROVIDER-TEXT"}]}"#,
            "<html>PROVIDER-TEXT</html>",
        ] {
            match tavily_outcome(answer(200, body), KEY) {
                SearchOutcome::Failed(WebFailure::Protocol { detail, via: None }) => {
                    assert_eq!(
                        detail, "the answer was not the JSON a Tavily search returns",
                        "{body:?}"
                    );
                    assert!(!detail.contains("PROVIDER-TEXT"), "{body:?}");
                }
                other => panic!("{body:?}: expected a Protocol failure, got {other:?}"),
            }
        }
    }

    /// An over-cap body arrives as `Response { truncated: true }`: when its JSON no longer parses
    /// the failure says the answer was cut, with the cap in KiB.
    #[test]
    fn a_truncated_200_that_no_longer_parses_says_it_was_cut_at_the_cap() {
        let cut = Posted::Response {
            status: 200,
            body: br#"{"results":[{"title":"cut off in the mid"#.to_vec(),
            truncated: true,
        };
        assert_eq!(
            tavily_outcome(cut, KEY),
            SearchOutcome::Failed(WebFailure::Protocol {
                detail: "the answer ran past 512 KiB and was cut off before it ended".to_string(),
                via: None,
            })
        );
    }

    /// A status outside 2xx carries Tavily's own message: `detail.error` when the body has one,
    /// else the body's text, trimmed. A redirect is an answer too (a key-bearing post follows
    /// none), so it is a `Status`.
    #[test]
    fn a_non_2xx_answer_is_a_status_carrying_tavilys_own_message() {
        let unauthorized = r#"{"detail":{"error":"Unauthorized: missing or invalid API key."}}"#;
        assert_eq!(
            tavily_outcome(answer(401, unauthorized), KEY),
            status_outcome(401, "Unauthorized: missing or invalid API key.")
        );
        let over_plan = "This request exceeds your plan's set usage limit. Please upgrade your \
                         plan or contact support@tavily.com";
        for status in [429, 432, 433] {
            let body = format!(r#"{{"detail":{{"error":"{over_plan}"}}}}"#);
            assert_eq!(
                tavily_outcome(answer(status, &body), KEY),
                status_outcome(status, over_plan),
                "status {status}"
            );
        }
        // No `detail.error`: the body's text, trimmed. A FastAPI validation list is such a body.
        assert_eq!(
            tavily_outcome(answer(502, "  upstream exploded\n"), KEY),
            status_outcome(502, "upstream exploded")
        );
        assert_eq!(
            tavily_outcome(answer(422, r#"{"detail":[{"msg":"field required"}]}"#), KEY),
            status_outcome(422, r#"{"detail":[{"msg":"field required"}]}"#)
        );
        assert_eq!(
            tavily_outcome(answer(301, ""), KEY),
            status_outcome(301, ""),
            "a redirect is reported, never followed"
        );
    }

    /// The key never survives into a detail, however the provider echoed it: inside Tavily's
    /// JSON message, in plain body text, or in a spelling `post_json`'s byte-level pass cannot
    /// see (a key with a `"` in it arrives JSON-escaped, and only the decoded message holds it
    /// whole).
    #[test]
    fn the_key_is_replaced_in_a_status_detail_however_the_provider_echoed_it() {
        let in_json = format!(r#"{{"detail":{{"error":"bad key {KEY}, retry"}}}}"#);
        let outcome = tavily_outcome(answer(401, &in_json), KEY);
        assert_eq!(detail_of(&outcome), "bad key [redacted], retry");
        assert!(!format!("{outcome:?}").contains(KEY));

        let in_text = tavily_outcome(answer(403, &format!("Forbidden: {KEY}")), KEY);
        assert_eq!(detail_of(&in_text), "Forbidden: [redacted]");

        let quoted_key = r#"tvly-"quoted"-key"#;
        let escaped = r#"{"detail":{"error":"rejected tvly-\"quoted\"-key now"}}"#;
        let in_escaped = tavily_outcome(answer(401, escaped), quoted_key);
        assert_eq!(detail_of(&in_escaped), "rejected [redacted] now");

        // An empty key redacts nothing (and does not split every character).
        let empty_key = tavily_outcome(answer(400, "bad"), "");
        assert_eq!(detail_of(&empty_key), "bad");
    }

    /// The detail is cut to 500 bytes, on a character boundary, after the key is replaced — so a
    /// key straddling the cut cannot leave a prefix of itself behind.
    #[test]
    fn a_status_detail_is_capped_at_500_bytes_on_a_character_boundary() {
        let ascii = tavily_outcome(answer(500, &"a".repeat(600)), KEY);
        assert_eq!(detail_of(&ascii).len(), 500);

        let two_byte = tavily_outcome(answer(500, &"é".repeat(1_000)), KEY);
        assert_eq!(detail_of(&two_byte).len(), 500);
        assert!(detail_of(&two_byte).chars().all(|c| c == 'é'));

        // 3-byte characters: 500 is not a multiple of 3, so the cut backs up to 498.
        let three_byte = tavily_outcome(answer(500, &"日".repeat(400)), KEY);
        assert_eq!(detail_of(&three_byte).len(), 498);
        assert!(detail_of(&three_byte).chars().all(|c| c == '日'));

        let straddling = format!("{}{KEY}", "a".repeat(495));
        let outcome = tavily_outcome(answer(401, &straddling), KEY);
        assert_eq!(detail_of(&outcome).len(), 500);
        assert!(
            !detail_of(&outcome).contains("tvly"),
            "no prefix of the key may survive the cut: {outcome:?}"
        );
    }

    /// Every `Posted` variant's name, written here once and in [`posted_name`]'s exhaustive match:
    /// a variant added to the enum is a compile error in `tavily_outcome` and in `posted_name`,
    /// and the second sits beside this list, where the table that needs a row for it is.
    const EVERY_POSTED_VARIANT: &[&str] = &[
        "Response",
        "NotHttps",
        "Blocked",
        "NameRefused",
        "BadProxy",
        "Dns",
        "Connect",
        "ProxyRefused",
        "Tls",
        "Timeout",
        "Protocol",
    ];

    /// The name of `posted`'s variant. Exhaustive, no `_` arm.
    fn posted_name(posted: &Posted) -> &'static str {
        match posted {
            Posted::Response { .. } => "Response",
            Posted::NotHttps { .. } => "NotHttps",
            Posted::Blocked { .. } => "Blocked",
            Posted::NameRefused { .. } => "NameRefused",
            Posted::BadProxy { .. } => "BadProxy",
            Posted::Dns { .. } => "Dns",
            Posted::Connect { .. } => "Connect",
            Posted::ProxyRefused { .. } => "ProxyRefused",
            Posted::Tls { .. } => "Tls",
            Posted::Timeout { .. } => "Timeout",
            Posted::Protocol { .. } => "Protocol",
        }
    }

    /// One hand-built [`Posted`] and the [`SearchOutcome`] it must map to, for every variant, the
    /// proxied forms beside the direct ones. The refusals and failures are the fetch path's own
    /// words (`table()` above holds the same values for [`Fetched`]); expected values are written
    /// out, not computed by the code under test.
    fn posted_table() -> Vec<(&'static str, Posted, SearchOutcome)> {
        let proxy = "127.0.0.1:9090 (macOS system proxy)";
        vec![
            ("Response", answer(503, ""), status_outcome(503, "")),
            (
                "NotHttps",
                Posted::NotHttps {
                    host: "api.tavily.com".to_string(),
                },
                SearchOutcome::Refused(WebRefusal::InvalidUrl {
                    reason: "api.tavily.com is not an https address; a search key is never sent \
                             over plain http"
                        .to_string(),
                }),
            ),
            (
                "Blocked",
                Posted::Blocked {
                    host: "localtest.me".to_string(),
                    address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    range: "127.0.0.0/8",
                    what: "a loopback address",
                    proxied: false,
                },
                SearchOutcome::Refused(WebRefusal::BlockedAddress {
                    host: "localtest.me".to_string(),
                    address: "127.0.0.1".to_string(),
                    range: "127.0.0.0/8".to_string(),
                    what: "a loopback address".to_string(),
                    proxied: false,
                }),
            ),
            (
                "Blocked",
                Posted::Blocked {
                    host: "intranet.example".to_string(),
                    address: IpAddr::V6(Ipv6Addr::LOCALHOST),
                    range: "::1/128",
                    what: "the IPv6 loopback address",
                    proxied: true,
                },
                SearchOutcome::Refused(WebRefusal::BlockedAddress {
                    host: "intranet.example".to_string(),
                    address: "::1".to_string(),
                    range: "::1/128".to_string(),
                    what: "the IPv6 loopback address".to_string(),
                    proxied: true,
                }),
            ),
            (
                "NameRefused",
                Posted::NameRefused {
                    host: "metadata.google.internal".to_string(),
                    what: "a cloud metadata name",
                },
                SearchOutcome::Refused(WebRefusal::BlockedName {
                    host: "metadata.google.internal".to_string(),
                    what: "a cloud metadata name".to_string(),
                }),
            ),
            (
                "BadProxy",
                Posted::BadProxy {
                    source: "HTTPS_PROXY".to_string(),
                    reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
                },
                SearchOutcome::Refused(WebRefusal::BadProxy {
                    source: "HTTPS_PROXY".to_string(),
                    reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
                }),
            ),
            (
                "Dns",
                Posted::Dns {
                    host: "api.tavily.com".to_string(),
                    detail: "failed to lookup address information".to_string(),
                },
                SearchOutcome::Failed(WebFailure::Dns {
                    host: "api.tavily.com".to_string(),
                    detail: "failed to lookup address information".to_string(),
                }),
            ),
            (
                "Connect",
                Posted::Connect {
                    detail: "connection refused".to_string(),
                    via: None,
                },
                SearchOutcome::Failed(WebFailure::Connect {
                    detail: "connection refused".to_string(),
                    via: None,
                }),
            ),
            (
                "Connect",
                Posted::Connect {
                    detail: "connection refused".to_string(),
                    via: Some(proxy.to_string()),
                },
                SearchOutcome::Failed(WebFailure::Connect {
                    detail: "connection refused".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                "ProxyRefused",
                Posted::ProxyRefused {
                    via: proxy.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                },
                SearchOutcome::Failed(WebFailure::ProxyRefused {
                    via: proxy.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                }),
            ),
            (
                "Tls",
                Posted::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: None,
                },
                SearchOutcome::Failed(WebFailure::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: None,
                }),
            ),
            (
                "Tls",
                Posted::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: Some(proxy.to_string()),
                },
                SearchOutcome::Failed(WebFailure::Tls {
                    detail: "invalid peer certificate".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                "Timeout",
                Posted::Timeout {
                    after: FETCH_TIMEOUT,
                    via: None,
                },
                SearchOutcome::Failed(WebFailure::Timeout {
                    after_ms: FETCH_TIMEOUT.as_secs() * 1_000,
                    via: None,
                }),
            ),
            (
                "Timeout",
                Posted::Timeout {
                    after: Duration::from_millis(1_500),
                    via: Some(proxy.to_string()),
                },
                SearchOutcome::Failed(WebFailure::Timeout {
                    after_ms: 1_500,
                    via: Some(proxy.to_string()),
                }),
            ),
            (
                "Protocol",
                Posted::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: None,
                },
                SearchOutcome::Failed(WebFailure::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: None,
                }),
            ),
            (
                "Protocol",
                Posted::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: Some(proxy.to_string()),
                },
                SearchOutcome::Failed(WebFailure::Protocol {
                    detail: "the response head was malformed".to_string(),
                    via: Some(proxy.to_string()),
                }),
            ),
        ]
    }

    #[test]
    fn every_posted_variant_maps_to_its_search_outcome_in_the_fetch_paths_words() {
        let table = posted_table();

        let covered: BTreeSet<&str> = table.iter().map(|(name, ..)| *name).collect();
        let expected: BTreeSet<&str> = EVERY_POSTED_VARIANT.iter().copied().collect();
        assert_eq!(
            covered, expected,
            "the table must hold a row for every Posted variant, and no other name"
        );

        for (name, posted, outcome) in table {
            assert_eq!(
                posted_name(&posted),
                name,
                "a table row is labelled with the variant it holds"
            );
            assert_eq!(tavily_outcome(posted, KEY), outcome, "the {name} row");
        }
    }

    /// `post_json` already replaces an echoed key in every failure string; the mapping does it
    /// again, so a regression there cannot reach the model. (A refusal's strings are the
    /// harness's own words about a proxy or an address, which never hold a key.)
    #[test]
    fn a_failure_that_somehow_carries_the_key_is_scrubbed_again() {
        let leaky = |text: &str| format!("{text} {KEY} {text}");
        for posted in [
            Posted::Dns {
                host: "api.tavily.com".to_string(),
                detail: leaky("dns"),
            },
            Posted::Connect {
                detail: leaky("connect"),
                via: None,
            },
            Posted::ProxyRefused {
                via: "127.0.0.1:9090 (macOS system proxy)".to_string(),
                detail: leaky("proxy"),
            },
            Posted::Tls {
                detail: leaky("tls"),
                via: None,
            },
            Posted::Protocol {
                detail: leaky("protocol"),
                via: None,
            },
        ] {
            let name = posted_name(&posted);
            let outcome = tavily_outcome(posted, KEY);
            let shown = format!("{outcome:?}");
            assert!(!shown.contains(KEY), "{name} printed the key: {shown}");
            assert!(shown.contains("[redacted]"), "{name}: {shown}");
        }
    }

    #[test]
    fn the_search_endpoint_is_the_https_url_the_spec_names() {
        let endpoint = hephaestus_fetch::parse(TAVILY_SEARCH_URL)
            .expect("the endpoint constant must pass the one parser");
        assert_eq!(endpoint.as_string(), "https://api.tavily.com/search");
        assert_eq!(endpoint.scheme(), hephaestus_fetch::Scheme::Https);
        // Two spellings of one provider, kept apart on purpose: the id keys the pin file and the
        // `websearch/key` answer and must stay lowercase; the name is what a sentence says.
        assert_eq!(SEARCH_PROVIDER_ID, "tavily");
        assert_eq!(SEARCH_PROVIDER_NAME, "Tavily");
    }

    // ---- the live `search`, up to the network's edge ----

    /// A fresh state directory name under the system temp dir, removed on drop (not created: the
    /// store creates it `0700` on its first save).
    struct StateDir(std::path::PathBuf);

    impl StateDir {
        fn new(label: &str) -> StateDir {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            StateDir(std::env::temp_dir().join(format!(
                "hephaestus-web-ops-test-{label}-{}-{n}",
                std::process::id()
            )))
        }
    }

    impl Drop for StateDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A store over `dir` whose environment holds nothing, with [`KEY`] saved to its file.
    fn store_with_key(dir: &StateDir) -> Arc<CredentialStore> {
        let store = Arc::new(CredentialStore::new(&dir.0, &|_| None));
        store.set_tavily_key(KEY).expect("a valid key saves");
        store
    }

    /// A `ProxySource` that counts its asks and refuses every route, so a post through it ends as
    /// `Posted::BadProxy` — after the https check and the key's header check, before any lookup,
    /// socket or byte on a network. `Fetcher::post_json` asks its source once per call.
    struct RefusingProxy {
        asked: AtomicUsize,
    }

    impl RefusingProxy {
        fn new() -> Arc<Self> {
            Arc::new(RefusingProxy {
                asked: AtomicUsize::new(0),
            })
        }

        fn times_asked(&self) -> usize {
            self.asked.load(Ordering::SeqCst)
        }

        fn fetcher(self: &Arc<Self>) -> Fetcher {
            Fetcher::new().with_proxy_source(Arc::clone(self) as Arc<dyn ProxySource>)
        }
    }

    impl ProxySource for RefusingProxy {
        fn settings(&self, _deadline: Instant) -> ProxySettings {
            self.asked.fetch_add(1, Ordering::SeqCst);
            ProxySettings {
                https: hephaestus_fetch::SchemeProxy::Unusable {
                    source: "TEST_PROXY".to_string(),
                    reason: "the test source refuses every route, so nothing is sent".to_string(),
                },
                ..ProxySettings::default()
            }
        }
    }

    fn refused_by_the_test_proxy() -> SearchOutcome {
        SearchOutcome::Refused(WebRefusal::BadProxy {
            source: "TEST_PROXY".to_string(),
            reason: "the test source refuses every route, so nothing is sent".to_string(),
        })
    }

    #[test]
    fn a_search_with_no_credential_store_is_not_configured() {
        let adapter = WebAdapter::new(Fetcher::new());
        assert!(adapter.credentials().is_none());
        assert_eq!(adapter.search("rust", 5), SearchOutcome::NotConfigured);
    }

    /// No key anywhere — a missing file — and a file the store refuses (a loose mode) both mean
    /// "not configured": nothing is sent, and the fetcher is never reached (its proxy source is
    /// asked zero times).
    #[test]
    fn a_search_with_no_usable_key_is_not_configured_and_never_reaches_the_fetcher() {
        use std::os::unix::fs::PermissionsExt;

        let proxy = RefusingProxy::new();

        let empty = StateDir::new("no-key");
        let no_file = WebAdapter::new(proxy.fetcher())
            .with_credentials(Arc::new(CredentialStore::new(&empty.0, &|_| None)));
        assert_eq!(no_file.search("rust", 5), SearchOutcome::NotConfigured);

        let loose = StateDir::new("loose-file");
        let store = store_with_key(&loose);
        let file = loose.0.join(crate::credentials::CREDENTIALS_FILE_NAME);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused_file = WebAdapter::new(proxy.fetcher()).with_credentials(store);
        assert_eq!(
            refused_file.search("rust", 5),
            SearchOutcome::NotConfigured,
            "a credentials file the store refuses is no key"
        );

        assert_eq!(
            proxy.times_asked(),
            0,
            "no key means nothing is built, looked up or sent"
        );
    }

    /// With a key the search is built and posted: the proxy source is asked once, the refusal it
    /// causes comes back as the fetch path's own `BadProxy`, and the key is in no rendering of the
    /// outcome. The key is read per search, so clearing it takes effect on the next one.
    #[test]
    fn a_search_with_a_key_posts_once_and_the_key_is_nowhere_in_the_outcome() {
        let proxy = RefusingProxy::new();
        let dir = StateDir::new("key");
        let store = store_with_key(&dir);
        let adapter = WebAdapter::new(proxy.fetcher()).with_credentials(Arc::clone(&store));

        let outcome = adapter.search("rust lifetimes", 5);
        assert_eq!(outcome, refused_by_the_test_proxy());
        assert_eq!(proxy.times_asked(), 1, "one post, one proxy snapshot");
        assert!(!format!("{outcome:?}").contains(KEY));

        store.clear_tavily_key().expect("the key clears");
        assert_eq!(
            adapter.search("rust lifetimes", 5),
            SearchOutcome::NotConfigured
        );
        assert_eq!(proxy.times_asked(), 1, "a cleared key sends nothing");

        store.set_tavily_key(KEY).expect("the key saves again");
        assert_eq!(
            adapter.search("rust lifetimes", 5),
            refused_by_the_test_proxy()
        );
        assert_eq!(proxy.times_asked(), 2, "and the next key is used at once");
    }

    /// `with_credentials` and `with_fetcher` each keep what the other sets, so the builders on
    /// `LiveIngredients` and `RediscoveringNoProviders` may be called in either order.
    #[test]
    fn credentials_and_fetcher_compose_in_either_order() {
        let dir = StateDir::new("compose");
        let store = store_with_key(&dir);

        let proxy = RefusingProxy::new();
        let credentials_first = WebAdapter::new(Fetcher::new())
            .with_credentials(Arc::clone(&store))
            .with_fetcher(proxy.fetcher());
        assert_eq!(
            credentials_first.search("rust", 5),
            refused_by_the_test_proxy()
        );
        assert_eq!(proxy.times_asked(), 1);

        let proxy = RefusingProxy::new();
        let fetcher_first = WebAdapter::new(Fetcher::new())
            .with_fetcher(proxy.fetcher())
            .with_credentials(Arc::clone(&store));
        assert_eq!(fetcher_first.search("rust", 5), refused_by_the_test_proxy());
        assert_eq!(proxy.times_asked(), 1);

        assert!(Arc::ptr_eq(
            credentials_first.credentials().expect("wired"),
            &store
        ));
        assert!(Arc::ptr_eq(
            fetcher_first.credentials().expect("wired"),
            &store
        ));
    }
}
