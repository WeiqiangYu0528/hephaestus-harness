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

use hephaestus_core::{WebFailure, WebOperations, WebOutcome, WebPage, WebRefusal, WebStatus};
use hephaestus_fetch::constants::{MAX_BODY_BYTES, MAX_REDIRECTS};
use hephaestus_fetch::{Fetched, Fetcher};

/// Wraps a [`Fetcher`] behind `hephaestus_tools::WebOperations` — the seam `core::Agent` hands the
/// `webfetch` tool through `Agent::set_web` (webfetch.md §7.5). `&self`-only, like
/// `Fetcher::fetch`: a fetcher holds no connection and no answer between calls, so one adapter
/// serves every turn thread, and every blocking or detached child, of one daemon. Which proxy a
/// call travels through is the `Fetcher`'s own business (its `ProxySource`, webfetch.md §5.8) and
/// is decided when the fetcher is built, never here.
pub struct WebAdapter {
    fetcher: Fetcher,
}

impl WebAdapter {
    /// Wraps `fetcher`. The one constructor: `LiveIngredients` builds the production value over
    /// `Fetcher::new()` (and over `Fetcher::new().with_proxy_source(..)` for a daemon with a proxy
    /// source). It connects to nothing, as `Fetcher::new` itself does none.
    #[must_use]
    pub fn new(fetcher: Fetcher) -> Self {
        WebAdapter { fetcher }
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
        } => WebOutcome::Refused(WebRefusal::BlockedAddress {
            host,
            address: address.to_string(),
            range: range.to_string(),
            what: what.to_string(),
            proxied,
        }),
        Fetched::NameRefused { host, what } => WebOutcome::Refused(WebRefusal::BlockedName {
            host,
            what: what.to_string(),
        }),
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
        Fetched::Timeout { after, via } => WebOutcome::Failed(WebFailure::Timeout {
            // Saturating, never wrapping: `Duration::as_millis` is a `u128`, and the budget is
            // 30 seconds — the clamp only matters to a value no `Fetcher` produces.
            after_ms: u64::try_from(after.as_millis()).unwrap_or(u64::MAX),
            via,
        }),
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
}
