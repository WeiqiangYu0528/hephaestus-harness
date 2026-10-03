//! One key-bearing JSON POST: [`Fetcher::post_json`] and its outcome [`Posted`] (the websearch
//! feature; `crates/server` maps it, `crates/tools` never sees it).
//!
//! **This is `fetch` with a different request, and nothing else.** A search provider is called with
//! an API key in an `Authorization` header, and a key must not leave through any door the fetcher
//! keeps shut for a page. So the post goes through the machinery `fetch` does, not a copy of it:
//! the same name rules and address guard (`Fetcher::vet_direct`, `Fetcher::vet_proxied`, the halves
//! of a hop that `fetch.rs` shares), the same proxy snapshot and route (`proxy::route`, `CONNECT`
//! for `https`), the same pinned resolver and TLS verification, the same absolute deadline and the
//! same raw per-hop byte budget (`http::send_with`, the one place an agent is built), the same
//! user agent and the same capped, gzip-decoding body reader (`http::read_capped`).
//!
//! **What differs, and why each difference is a rule of the key** (every one a test below):
//!
//! - **`https` only.** An `http://` URL is [`Posted::NotHttps`], refused before the proxy snapshot,
//!   the name rules, any lookup or any socket: a key must never cross plaintext.
//! - **A redirect is never followed, and is an answer.** The agent's `max_redirects(0)` (the
//!   config `fetch` uses, because a redirect is the model's decision) hands a 3xx back, and this
//!   returns it as a [`Posted::Response`] status. A key-bearing request that followed one would
//!   hand the key to whatever host the answer named.
//! - **Any status is an answer, and its body is kept.** A 401 and a 429 carry the provider's
//!   reason as JSON, which the caller reads; so a body over the cap is cut and flagged, never a
//!   refusal that would lose the status. (`fetch` refuses a *declared* over-long body unread
//!   because the page is what it is for; here the status is.)
//! - **The key is nowhere in what comes back.** A [`Posted`] holds no key, and every string a
//!   failure carries, and the body of a response, has the key replaced by `[redacted]`
//!   ([`REDACTED`]) before it is returned, so a provider that echoes the key in an error body, or a
//!   library error that quoted it, cannot carry it out. The key is held, while it is in flight, as
//!   a *sensitive* header value, which no `Debug` prints.
//!
//! The failure vocabulary is `Fetched`'s, variant for variant and field for field
//! (`Blocked`, `NameRefused`, `BadProxy`, `Dns`, `Connect`, `ProxyRefused`, `Tls`, `Timeout`,
//! `Protocol`), so the one mapper in `server` reads both alike; the rules that pick a variant are
//! `fetch.rs`'s `hop_failure`, restated in [`failure`] and pinned by a table test.

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use ureq::http;

use crate::constants::MAX_HOP_RAW_BYTES;
use crate::fetch::Fetcher;
use crate::guard;
use crate::http::{PinnedResolver, agent_config, proxied_config, read_capped, send_with};
use crate::proxy::{self, Endpoint, Route};
use crate::resolve::HopError;
use crate::url::{FetchUrl, Host, Scheme};

/// What stands in for the key wherever the key would have been shown. docs/design/websearch.md's
/// own word: "Any provider error text shown anywhere has the key replaced by `[redacted]` first."
const REDACTED: &str = "[redacted]";

/// What both JSON headers say: the request is JSON (`Content-Type`) and the answer is wanted as
/// JSON (`Accept`). docs/design/websearch.md's own words for Tavily's request.
const JSON: &str = "application/json";

/// What one [`Fetcher::post_json`] call produced: plain owned data, the key nowhere in it.
///
/// `server` matches it exhaustively with no `_` arm, so a variant added here is a compile error
/// there. Every string is raw: a library's or an operating system's own text, returned as received
/// (with the key replaced, see the module doc), for the caller to bound and neutralize where it
/// prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Posted {
    /// The server answered, with any status: a 2xx, a 4xx or 5xx whose body is the provider's
    /// reason, or a 3xx, which is **never followed** (a key-bearing request follows no redirect)
    /// and arrives here as the status it is.
    Response {
        /// The HTTP status.
        status: u16,
        /// The response body as raw bytes (no HTML conversion, no charset handling), decoded if it
        /// was gzip, at most `max_response_bytes` long, with the key replaced by `[redacted]`
        /// wherever it appeared. A redirect's own body, usually empty, is read like any other's.
        body: Vec<u8>,
        /// Whether `body` is less than the whole response: it was cut at `max_response_bytes`, or
        /// its connection was cut at the raw per-hop byte budget.
        truncated: bool,
    },
    /// The URL is not `https`, and a key must never cross plaintext. Refused before the proxy
    /// snapshot, the name rules, any lookup or any connection. (No `Fetched` variant says this.)
    NotHttps {
        /// The host of the refused URL, as the URL spells it.
        host: String,
    },
    /// An address the host resolves to is refused by the guard, the whole answer set with it.
    /// Nothing was connected to. Exactly [`Fetched::Blocked`](crate::Fetched::Blocked).
    Blocked {
        /// The host of the refused hop, as the URL spells it: a name, or an IP literal.
        host: String,
        /// The first refused address, in the resolver's order.
        address: IpAddr,
        /// The CIDR text of the row that refused it (`127.0.0.0/8`).
        range: &'static str,
        /// What the range is (`a loopback address`).
        what: &'static str,
        /// Refused by the local-answer check of a proxied hop to a name, and not by a direct
        /// hop's address check.
        proxied: bool,
    },
    /// A name rule: nothing was looked up or sent. Exactly
    /// [`Fetched::NameRefused`](crate::Fetched::NameRefused).
    NameRefused {
        /// The refused name, in the parser's normalized form.
        host: String,
        /// What the rule calls it: `a loopback name`, `a single-label name`.
        what: &'static str,
    },
    /// An unusable proxy configuration: nothing was sent, and the hop was not retried direct.
    /// Exactly [`Fetched::BadProxy`](crate::Fetched::BadProxy).
    BadProxy {
        /// Where the configuration came from, as displayed (`HTTPS_PROXY`).
        source: String,
        /// Why it cannot be used.
        reason: String,
    },
    /// The name could not be resolved, on a direct hop. Exactly
    /// [`Fetched::Dns`](crate::Fetched::Dns).
    Dns {
        /// The host that did not resolve.
        host: String,
        /// The resolver's own text.
        detail: String,
    },
    /// The connection could not be made, or broke before a response head arrived. Exactly
    /// [`Fetched::Connect`](crate::Fetched::Connect).
    Connect {
        /// The operating system's text.
        detail: String,
        /// The proxy, displayed as `host:port (source)`, when the hop went through one.
        via: Option<String>,
    },
    /// The proxy answered `CONNECT` with something other than 200, or did not answer it. Exactly
    /// [`Fetched::ProxyRefused`](crate::Fetched::ProxyRefused).
    ProxyRefused {
        /// The proxy, displayed as `host:port (source)`.
        via: String,
        /// `ureq`'s text.
        detail: String,
    },
    /// The TLS handshake or the certificate check failed: the request, and the key in it, was
    /// never sent. Exactly [`Fetched::Tls`](crate::Fetched::Tls).
    Tls {
        /// The TLS library's text.
        detail: String,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
    /// The call's whole budget ran out. Exactly [`Fetched::Timeout`](crate::Fetched::Timeout).
    Timeout {
        /// The budget: the whole call's.
        after: Duration,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
    /// A malformed or broken response, one that stopped partway through its body, one that
    /// delivered more than the raw byte budget before its head was complete, or a request that
    /// could not be built: the key is not a valid header value. Exactly
    /// [`Fetched::Protocol`](crate::Fetched::Protocol), plus that last case.
    Protocol {
        /// What was wrong.
        detail: String,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
}

/// Which schemes a post may use: the one place the `https`-only rule is decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    /// The only variant in every build but this crate's own unit tests: `https`, and nothing else.
    HttpsOnly,
    /// Any scheme the parser accepts, `http` included, so that the loopback test servers, which
    /// speak no TLS, can answer a post at all. Exists only under `#[cfg(test)]`, like
    /// `Allowance::TestServer`: no build a user runs contains it.
    #[cfg(test)]
    AnyScheme,
}

impl Wire {
    /// Whether a post to a URL of `scheme` may go out.
    fn admits(self, scheme: Scheme) -> bool {
        match self {
            Wire::HttpsOnly => scheme == Scheme::Https,
            #[cfg(test)]
            Wire::AnyScheme => {
                let _ = scheme;
                true
            }
        }
    }
}

impl Fetcher {
    /// One JSON POST of `body` to `url` with `Authorization: Bearer <bearer>`, answered by any
    /// HTTP status. At most `max_response_bytes` bytes of the response body come back, and every
    /// lookup, the connection and the body read share the fetcher's one budget. Total: every
    /// outcome is a [`Posted`].
    ///
    /// `https` only (an `http://` URL is [`Posted::NotHttps`], with nothing looked up or sent), and
    /// a redirect is returned as a status and never followed. Headers: `Authorization`,
    /// `Content-Type: application/json`, `Accept: application/json` and the user agent `fetch`
    /// sends. The module doc says what else is shared with [`fetch`](Self::fetch), and why the key
    /// cannot leave by any route a page cannot.
    pub fn post_json(
        &self,
        url: &FetchUrl,
        bearer: &str,
        body: &[u8],
        max_response_bytes: usize,
    ) -> Posted {
        self.post(url, bearer, body, max_response_bytes, Wire::HttpsOnly)
    }

    /// [`post_json`](Self::post_json) over the schemes `wire` admits. The order is `fetch`'s, for
    /// the one hop this has: the scheme, the key as a header value, the call's deadline and its one
    /// proxy snapshot, the name rules, the route; then the vet and the send of that route, and the
    /// body.
    fn post(
        &self,
        url: &FetchUrl,
        bearer: &str,
        body: &[u8],
        max_response_bytes: usize,
        wire: Wire,
    ) -> Posted {
        if !wire.admits(url.scheme()) {
            return Posted::NotHttps {
                host: url.host_key(),
            };
        }
        let authorization = match authorization(bearer) {
            Ok(value) => value,
            Err(detail) => return Posted::Protocol { detail, via: None },
        };
        let request = Request {
            authorization,
            body,
        };
        let deadline = Instant::now() + self.timeout;
        // The one proxy snapshot of this call: asked before the hop, inside the budget.
        let settings = self.proxy_settings(deadline);
        if let Host::Name(name) = url.host()
            && let Some(what) = guard::classify_name(name)
        {
            return Posted::NameRefused {
                host: name.clone(),
                what,
            };
        }
        let (sent, via) = match proxy::route(url, &settings) {
            Route::Direct => {
                let sent = self
                    .vet_direct(url, deadline)
                    .and_then(|addrs| send_post(url, addrs, deadline, &request));
                (sent, None)
            }
            Route::Proxied(endpoint) => {
                let sent = self
                    .vet_proxied(url, &endpoint, deadline)
                    .and_then(|proxy_addrs| {
                        send_post_via_proxy(url, &endpoint, proxy_addrs, deadline, &request)
                    });
                (sent, Some(endpoint.display))
            }
            Route::Unusable { source, reason } => return Posted::BadProxy { source, reason },
        };
        let via = via.as_deref();
        let mut response = match sent {
            Ok(response) => response,
            Err(error) => return failure(error, url, self.timeout, via, bearer),
        };
        let status = response.status().as_u16();
        let (bytes, cut) = match read_capped(response.body_mut(), max_response_bytes) {
            Ok(read) => read,
            Err(error) => return failure(error, url, self.timeout, via, bearer),
        };
        // Dropping the response closes the connection, a body left partly read included.
        drop(response);
        let mut body = redact_bytes(bytes, bearer.as_bytes());
        let mut truncated = cut;
        if body.len() > max_response_bytes {
            // The replacement is longer than a short key: the cap still holds.
            body.truncate(max_response_bytes);
            truncated = true;
        }
        Posted::Response {
            status,
            body,
            truncated,
        }
    }
}

/// What one post sends: the `Authorization` value and the body. The key is held only as a
/// sensitive header value, and this type has no `Debug` of its own, so nothing prints it by
/// accident.
struct Request<'a> {
    authorization: http::HeaderValue,
    body: &'a [u8],
}

impl Request<'_> {
    /// The one request, built and sent on `agent`. `Content-Length` and `Host` are the protocol's;
    /// the user agent is the agent config's (`http::agent_config`), the same one `fetch` sends. A
    /// header set here wins over the config's `Accept`, which is the page-fetching one.
    fn send(
        &self,
        agent: &ureq::Agent,
        url: &FetchUrl,
    ) -> Result<http::Response<ureq::Body>, ureq::Error> {
        agent
            .post(url.as_string())
            .header("Authorization", self.authorization.clone())
            .header("Content-Type", JSON)
            .header("Accept", JSON)
            .send(self.body)
    }
}

/// The `Authorization` value for `bearer`, marked sensitive so that no `Debug` of it prints the
/// key. `Err` is the sentence for a key that cannot be a header value: a control character, a
/// newline above all, which would end the header and start another. It does not repeat the key.
fn authorization(bearer: &str) -> Result<http::HeaderValue, String> {
    let mut value = http::HeaderValue::try_from(format!("Bearer {bearer}")).map_err(|_| {
        "the key cannot be sent: it holds a control character, which an HTTP header cannot carry"
            .to_string()
    })?;
    value.set_sensitive(true);
    Ok(value)
}

/// One direct post: [`http::send`]'s hop (`Fetcher::vet_direct` has made `addrs`), with the
/// request a POST. The agent config, the pinned resolver, the deadline and the raw byte budget are
/// the GET's, through [`send_with`].
fn send_post(
    url: &FetchUrl,
    addrs: Vec<SocketAddr>,
    deadline: Instant,
    request: &Request<'_>,
) -> Result<http::Response<ureq::Body>, HopError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HopError::Timeout);
    }
    send_with(
        agent_config(remaining, None),
        PinnedResolver::for_url(url, addrs),
        deadline,
        MAX_HOP_RAW_BYTES as u64,
        |agent| request.send(agent, url),
    )
}

/// One proxied post: [`http::send_via_proxy`]'s hop (`Fetcher::vet_proxied` has made
/// `proxy_addrs`), with the request a POST. Never retried direct: this has no other route.
fn send_post_via_proxy(
    url: &FetchUrl,
    endpoint: &Endpoint,
    proxy_addrs: Vec<SocketAddr>,
    deadline: Instant,
    request: &Request<'_>,
) -> Result<http::Response<ureq::Body>, HopError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HopError::Timeout);
    }
    send_with(
        proxied_config(remaining, endpoint),
        PinnedResolver::new(endpoint.host.clone(), proxy_addrs),
        deadline,
        MAX_HOP_RAW_BYTES as u64,
        |agent| request.send(agent, url),
    )
}

/// One hop's failure as the outcome of a post: `fetch.rs`'s `hop_failure`, restated for [`Posted`]
/// with the same rules, and the key replaced in every string that comes from outside. `after` is
/// the call's whole budget, which is what a timeout reports. `via` is the proxy the hop went
/// through, displayed as `host:port (source)`: `None` on a direct hop, and on a proxied one every
/// failure that can name the proxy does. Every `HopError` has an arm and there is no wildcard.
///
/// - `Blocked` is `proxied` when the hop went through a proxy **and** its target is a name: that is
///   the local-answer check, and `address` is what this machine answered for the name.
/// - `Dns` on a proxied hop is the *proxy's* host failing to resolve, so it is a connect failure
///   naming the proxy.
/// - `ProxyRefused` cannot arise on a direct hop, because no proxy is configured on one. It is
///   still reported there, as a protocol failure, rather than lost.
fn failure(
    error: HopError,
    url: &FetchUrl,
    after: Duration,
    via: Option<&str>,
    bearer: &str,
) -> Posted {
    let via_owned = || via.map(str::to_string);
    match error {
        HopError::Dns { detail } => match via {
            None => Posted::Dns {
                host: url.host_key(),
                detail: redact(detail, bearer),
            },
            Some(proxy) => Posted::Connect {
                detail: redact(
                    format!("could not resolve the proxy's host: {detail}"),
                    bearer,
                ),
                via: Some(proxy.to_string()),
            },
        },
        HopError::Blocked {
            address,
            range,
            what,
        } => Posted::Blocked {
            host: url.host_key(),
            address,
            range,
            what,
            proxied: via.is_some() && matches!(url.host(), Host::Name(_)),
        },
        HopError::Connect { detail } => Posted::Connect {
            detail: redact(detail, bearer),
            via: via_owned(),
        },
        HopError::ProxyRefused { detail } => match via {
            Some(proxy) => Posted::ProxyRefused {
                via: proxy.to_string(),
                detail: redact(detail, bearer),
            },
            None => Posted::Protocol {
                detail: redact(
                    format!("a proxy refused the tunnel on a hop with no proxy: {detail}"),
                    bearer,
                ),
                via: None,
            },
        },
        HopError::Tls { detail } => Posted::Tls {
            detail: redact(detail, bearer),
            via: via_owned(),
        },
        HopError::Timeout => Posted::Timeout {
            after,
            via: via_owned(),
        },
        HopError::Protocol { detail } => Posted::Protocol {
            detail: redact(detail, bearer),
            via: via_owned(),
        },
    }
}

/// `text` with every occurrence of `secret` replaced by [`REDACTED`]. An empty `secret` is no
/// secret: nothing to find, and `replace` of an empty pattern would insert at every character.
fn redact(text: String, secret: &str) -> String {
    if secret.is_empty() {
        text
    } else {
        text.replace(secret, REDACTED)
    }
}

/// `bytes` with every occurrence of `secret` replaced by [`REDACTED`]: [`redact`] for a response
/// body, which is bytes and not necessarily UTF-8. A body that does not hold it is returned as it
/// is, unmoved.
fn redact_bytes(bytes: Vec<u8>, secret: &[u8]) -> Vec<u8> {
    let found = |haystack: &[u8]| haystack.windows(secret.len()).position(|w| w == secret);
    if secret.is_empty() || found(&bytes).is_none() {
        return bytes;
    }
    let mut redacted = Vec::with_capacity(bytes.len());
    let mut rest = &bytes[..];
    while let Some(at) = found(rest) {
        redacted.extend_from_slice(&rest[..at]);
        redacted.extend_from_slice(REDACTED.as_bytes());
        rest = &rest[at + secret.len()..];
    }
    redacted.extend_from_slice(rest);
    redacted
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::constants::MAX_BODY_BYTES;
    use crate::proxy::{ProxyEndpoint, ProxySettings, ProxySource, SchemeProxy};
    use crate::testserver::{
        ConnectReply, Framing, Reply, TestProxy, TestServer, tls12_server_flight,
    };
    use crate::url::parse;

    /// A key no provider issues, long and odd enough that finding it in a string can only mean a
    /// leak.
    const BEARER: &str = "tvly-dev-SECRET-7f3a91c2e8b4d605";

    /// The request body of Tavily's search (webfetch SPEC): what a real call posts.
    const SEARCH_BODY: &[u8] = br#"{"query":"rust async","max_results":5,"search_depth":"basic","include_answer":false,"include_raw_content":false}"#;

    /// A response in Tavily's shape: what a 200 carries.
    const RESULTS: &str = r#"{"query":"rust async","results":[{"title":"Async in Rust","url":"https://example.com/async","content":"Futures are lazy.","score":0.91,"published_date":"2026-01-02"},{"title":"The Book","url":"https://example.com/book","content":"Chapter 17.","score":0.55}],"response_time":0.8}"#;

    /// How much response a test asks for unless it is about the cap.
    const CAP: usize = 64 * 1024;

    /// A budget no loopback test meets by accident.
    const AMPLE: Duration = Duration::from_secs(20);

    /// How long past its budget a call may run before its deadline counts as broken.
    const SLACK: Duration = Duration::from_secs(3);

    /// A documentation address: `NotLocal`, so a proxied hop ignores it (and a direct hop refuses
    /// it).
    const NOT_LOCAL: &str = "192.0.2.5";

    /// The 41 bytes `http.rs` and `fetch.rs` use: they decode to 5,000 `a`s.
    const GZIP_5000_A: [u8; 41] = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xed, 0xc1, 0x31, 0x01, 0x00,
        0x00, 0x00, 0xc2, 0xa0, 0xac, 0xeb, 0x5f, 0xc2, 0x14, 0x7e, 0x40, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x6f, 0x03, 0x76, 0x59, 0xf4, 0x4c, 0x88, 0x13, 0x00, 0x00,
    ];

    fn loopback() -> IpAddr {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    fn ip(text: &str) -> IpAddr {
        text.parse()
            .unwrap_or_else(|error| panic!("{text:?} is not an address: {error}"))
    }

    fn url(text: &str) -> FetchUrl {
        parse(text).unwrap_or_else(|refusal| panic!("{text:?} must parse: {refusal}"))
    }

    /// A fetcher whose table answers each of `hosts` with the loopback address, and whose
    /// allowance admits `server`'s address and nothing else.
    fn fetcher(server: &TestServer, hosts: &[&str]) -> Fetcher {
        fetcher_within(server, hosts, AMPLE)
    }

    fn fetcher_within(server: &TestServer, hosts: &[&str], timeout: Duration) -> Fetcher {
        let names = hosts
            .iter()
            .map(|host| ((*host).to_string(), vec![loopback()]))
            .collect();
        Fetcher::for_tests(names, server.addr(), timeout)
    }

    /// A table answering `name` with `addresses`, in order.
    fn answers(name: &str, addresses: &[&str]) -> Vec<(String, Vec<IpAddr>)> {
        vec![(
            name.to_string(),
            addresses.iter().map(|address| ip(address)).collect(),
        )]
    }

    /// The post the loopback servers can answer: over `http`, which production never sends
    /// ([`Wire`]).
    fn post_plain(fetcher: &Fetcher, url: &FetchUrl) -> Posted {
        fetcher.post(url, BEARER, SEARCH_BODY, CAP, Wire::AnyScheme)
    }

    /// `/search` of a one-route server, posted to with the test key and body.
    fn search(reply: Reply) -> (Posted, TestServer) {
        let server = TestServer::start(vec![("/search", reply)]);
        let fetcher = fetcher(&server, &["a.test"]);
        let outcome = post_plain(&fetcher, &server.url("a.test", "/search"));
        (outcome, server)
    }

    /// A `ProxySource` that answers the same settings on every call.
    struct FixedProxy {
        settings: ProxySettings,
    }

    impl ProxySource for FixedProxy {
        fn settings(&self, _deadline: Instant) -> ProxySettings {
            self.settings.clone()
        }
    }

    /// A `ProxySource` that only counts how often it is asked: a post that is refused before the
    /// proxy snapshot never asks.
    struct CountingSource {
        asked: AtomicUsize,
    }

    impl ProxySource for CountingSource {
        fn settings(&self, _deadline: Instant) -> ProxySettings {
            self.asked.fetch_add(1, Ordering::SeqCst);
            ProxySettings::default()
        }
    }

    fn proxy_endpoint(url: &str, source: &str) -> SchemeProxy {
        SchemeProxy::Via(ProxyEndpoint {
            url: url.to_string(),
            source: source.to_string(),
        })
    }

    /// Both schemes through `proxy`: `HTTPS_PROXY` for `https://` targets, `HTTP_PROXY` for
    /// `http://` ones.
    fn through(proxy: &TestProxy) -> ProxySettings {
        let url = format!("http://{}", proxy.addr());
        ProxySettings {
            https: proxy_endpoint(&url, "HTTPS_PROXY"),
            http: proxy_endpoint(&url, "HTTP_PROXY"),
            ..ProxySettings::default()
        }
    }

    /// How an outcome names `proxy`, for the source given: `host:port (source)`.
    fn shown(proxy: &TestProxy, source: &str) -> String {
        format!("{} ({source})", proxy.addr())
    }

    /// A fetcher over `table` whose allowance admits `witness`'s address, asking `settings` of its
    /// proxy source.
    fn behind(
        table: Vec<(String, Vec<IpAddr>)>,
        witness: &TestServer,
        settings: ProxySettings,
    ) -> Fetcher {
        Fetcher::for_tests(table, witness.addr(), AMPLE)
            .with_proxy_source(Arc::new(FixedProxy { settings }))
    }

    /// A proxy that answers every `CONNECT` with a `200` and serves `reply` at `/search` itself.
    fn serving(reply: Reply) -> TestProxy {
        TestProxy::start(ConnectReply::Established, vec![("/search", reply)])
    }

    /// An address nothing listens on: bound, then closed.
    fn closed_port() -> SocketAddr {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
        listener.local_addr().expect("an address")
    }

    /// What the guard says about `address`, as `Blocked` reports it.
    fn refusal_of(address: &str) -> (IpAddr, &'static str, &'static str) {
        let address = ip(address);
        match guard::classify(address) {
            guard::Verdict::Refused { range, what, .. } => (address, range, what),
            guard::Verdict::Public => panic!("{address} should be refused"),
        }
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        !needle.is_empty()
            && haystack
                .windows(needle.len())
                .any(|window| window == needle.as_bytes())
    }

    /// Every string `posted` carries, and its body as text. A full destructure with no `_` arm and
    /// no `..`: a variant or a field added to [`Posted`] is a compile error here, so no string can
    /// be added that the key test does not look at.
    fn strings(posted: &Posted) -> Vec<String> {
        let via = |via: &Option<String>| via.clone().unwrap_or_default();
        match posted {
            Posted::Response {
                status: _,
                body,
                truncated: _,
            } => vec![String::from_utf8_lossy(body).into_owned()],
            Posted::NotHttps { host } => vec![host.clone()],
            Posted::Blocked {
                host,
                address,
                range,
                what,
                proxied: _,
            } => vec![
                host.clone(),
                address.to_string(),
                (*range).to_string(),
                (*what).to_string(),
            ],
            Posted::NameRefused { host, what } => vec![host.clone(), (*what).to_string()],
            Posted::BadProxy { source, reason } => vec![source.clone(), reason.clone()],
            Posted::Dns { host, detail } => vec![host.clone(), detail.clone()],
            Posted::Connect { detail, via: v } => vec![detail.clone(), via(v)],
            Posted::ProxyRefused { via, detail } => vec![via.clone(), detail.clone()],
            Posted::Tls { detail, via: v } => vec![detail.clone(), via(v)],
            Posted::Timeout { after, via: v } => vec![format!("{after:?}"), via(v)],
            Posted::Protocol { detail, via: v } => vec![detail.clone(), via(v)],
        }
    }

    // ---- the request and the answer --------------------------------------------------------

    /// A 200 JSON body comes back whole, with its status and no flag.
    #[test]
    fn a_200_json_body_comes_back_whole() {
        let (outcome, _server) = search(Reply::text(200, "application/json", RESULTS));

        assert_eq!(
            outcome,
            Posted::Response {
                status: 200,
                body: RESULTS.as_bytes().to_vec(),
                truncated: false,
            }
        );
    }

    /// The request is a POST of exactly the body bytes, with exactly the three headers the brief
    /// names and the user agent `fetch` sends, plus the ones the protocol itself needs, and
    /// nothing else: no cookie, no proxy credential, no extra header a library might add. One
    /// request on one connection: nothing was retried or followed.
    #[test]
    fn the_request_carries_the_bearer_the_two_json_headers_the_user_agent_and_the_body_bytes() {
        let (outcome, server) = search(Reply::text(200, "application/json", RESULTS));

        assert!(matches!(outcome, Posted::Response { status: 200, .. }));
        let requests = server.requests();
        assert_eq!(requests.len(), 1, "{requests:?}");
        let head = &requests[0];
        assert!(
            head.raw.starts_with("POST /search HTTP/1.1\r\n"),
            "{}",
            head.raw
        );
        assert_eq!(
            head.header("authorization"),
            Some(format!("Bearer {BEARER}").as_str())
        );
        assert_eq!(head.header("content-type"), Some("application/json"));
        assert_eq!(head.header("accept"), Some("application/json"));
        assert!(
            head.header("user-agent")
                .is_some_and(|agent| agent.starts_with("hephaestus-webfetch/")),
            "{:?}",
            head.header("user-agent")
        );
        assert_eq!(
            head.header("content-length"),
            Some(SEARCH_BODY.len().to_string().as_str())
        );
        assert_eq!(head.body, SEARCH_BODY);
        let mut names = head.header_names();
        names.sort();
        assert_eq!(
            names,
            [
                "accept",
                "accept-encoding",
                "authorization",
                "content-length",
                "content-type",
                "host",
                "user-agent",
            ],
            "no header beyond the three, the agent and the protocol's own"
        );
        assert_eq!(server.connections().len(), 1);
    }

    /// Each of the five redirect statuses is returned as a status and **not followed**, and the
    /// `Location` target, another host that resolves to this very server so that a followed hop
    /// would be admitted and seen, receives nothing: no second request, no lookup of its name.
    #[test]
    fn a_redirect_is_returned_as_a_status_and_its_target_receives_nothing() {
        for status in [301u16, 302, 303, 307, 308] {
            let server = TestServer::start_with(|addr| {
                vec![
                    (
                        "/search".to_string(),
                        Reply::redirect(
                            status,
                            &format!("http://other.test:{}/stolen", addr.port()),
                        ),
                    ),
                    (
                        "/stolen".to_string(),
                        Reply::text(200, "application/json", RESULTS),
                    ),
                ]
            });
            let fetcher = fetcher(&server, &["a.test", "other.test"]);

            let outcome = post_plain(&fetcher, &server.url("a.test", "/search"));

            assert_eq!(
                outcome,
                Posted::Response {
                    status,
                    body: Vec::new(),
                    truncated: false,
                },
                "{status}"
            );
            let requests = server.requests();
            assert_eq!(
                requests.len(),
                1,
                "{status}: the target heard a request: {requests:?}"
            );
            assert_eq!(requests[0].target, "/search");
            assert_eq!(
                fetcher.resolver.lookups(),
                ["a.test"],
                "{status}: the target's name was never looked up"
            );
        }
    }

    /// A redirect that has a body of its own is no different from any other answer: the body is
    /// read, capped and returned, and the target is still not requested.
    #[test]
    fn a_redirects_own_body_is_kept_like_any_other_and_its_target_still_receives_nothing() {
        let server = TestServer::start_with(|addr| {
            vec![
                (
                    "/search".to_string(),
                    Reply::redirect(302, &format!("http://other.test:{}/stolen", addr.port()))
                        .header("Content-Type", "text/plain")
                        .piece("moved"),
                ),
                ("/stolen".to_string(), Reply::new(200)),
            ]
        });
        let fetcher = fetcher(&server, &["a.test", "other.test"]);

        let outcome = post_plain(&fetcher, &server.url("a.test", "/search"));

        assert_eq!(
            outcome,
            Posted::Response {
                status: 302,
                body: b"moved".to_vec(),
                truncated: false,
            }
        );
        assert_eq!(server.requests().len(), 1);
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// Any status is an answer and its body is kept: the provider's own reason for a 401 (key
    /// rejected), a 429, 432 and 433 (rate or plan limit) and a server error.
    #[test]
    fn an_error_status_keeps_its_body() {
        for (status, body) in [
            (
                401u16,
                r#"{"detail":{"error":"Unauthorized: missing or invalid API key."}}"#,
            ),
            (429, r#"{"detail":{"error":"Too many requests."}}"#),
            (
                432,
                r#"{"detail":{"error":"Your plan's usage limit has been exceeded."}}"#,
            ),
            (
                433,
                r#"{"detail":{"error":"Pay-as-you-go limit exceeded."}}"#,
            ),
            (500, r#"{"detail":{"error":"Internal error."}}"#),
            (503, "<html>upstream down</html>"),
        ] {
            let (outcome, _server) = search(Reply::text(status, "application/json", body));

            assert_eq!(
                outcome,
                Posted::Response {
                    status,
                    body: body.as_bytes().to_vec(),
                    truncated: false,
                },
                "{status}"
            );
        }
    }

    /// A gzip response is decoded like `fetch` decodes one: the body is the decoded bytes.
    #[test]
    fn a_gzip_body_is_decoded() {
        let (outcome, _server) = search(
            Reply::new(200)
                .header("Content-Type", "application/json")
                .header("Content-Encoding", "gzip")
                .piece(GZIP_5000_A),
        );

        assert_eq!(
            outcome,
            Posted::Response {
                status: 200,
                body: vec![b'a'; 5_000],
                truncated: false,
            }
        );
    }

    // ---- the cap ---------------------------------------------------------------------------

    /// A body over `max_response_bytes` is cut there and flagged, whatever its framing, a
    /// declared length included: the status is never lost to a refusal.
    #[test]
    fn a_body_over_the_cap_is_cut_and_flagged_and_keeps_its_status() {
        let big: Vec<u8> = (0..10_000u32).map(|n| b'a' + (n % 26) as u8).collect();
        for framing in [Framing::Length, Framing::Chunked, Framing::CloseDelimited] {
            let server = TestServer::start(vec![(
                "/search",
                Reply::new(429)
                    .header("Content-Type", "application/json")
                    .framing(framing)
                    .piece(big.clone()),
            )]);
            let fetcher = fetcher(&server, &["a.test"]);

            let outcome = fetcher.post(
                &server.url("a.test", "/search"),
                BEARER,
                SEARCH_BODY,
                1_000,
                Wire::AnyScheme,
            );

            assert_eq!(
                outcome,
                Posted::Response {
                    status: 429,
                    body: big[..1_000].to_vec(),
                    truncated: true,
                },
                "{framing:?}"
            );
        }
    }

    /// The cap is inclusive: a body of exactly `max_response_bytes` is whole, and one byte more is
    /// cut and flagged.
    #[test]
    fn a_body_of_exactly_the_cap_is_whole_and_one_byte_more_is_cut() {
        for (len, truncated) in [(1_000usize, false), (1_001, true)] {
            let server = TestServer::start(vec![(
                "/search",
                Reply::text(200, "application/json", vec![b'x'; len]),
            )]);
            let fetcher = fetcher(&server, &["a.test"]);

            let outcome = fetcher.post(
                &server.url("a.test", "/search"),
                BEARER,
                SEARCH_BODY,
                1_000,
                Wire::AnyScheme,
            );

            assert_eq!(
                outcome,
                Posted::Response {
                    status: 200,
                    body: vec![b'x'; 1_000],
                    truncated,
                },
                "{len} bytes against a cap of 1,000"
            );
        }
    }

    /// The raw per-hop byte budget of `fetch` stands under the cap: a caller whose cap is above it
    /// still gets a cut and flagged body, the connection ended at the budget and not at the end of
    /// a body the server meant to send whole.
    #[test]
    fn the_raw_hop_budget_ends_a_body_the_cap_would_let_through() {
        let server = TestServer::start(vec![(
            "/search",
            Reply::text(200, "application/json", vec![b'x'; 6_000_000]),
        )]);
        let fetcher = fetcher(&server, &["a.test"]);

        let outcome = fetcher.post(
            &server.url("a.test", "/search"),
            BEARER,
            SEARCH_BODY,
            10_000_000,
            Wire::AnyScheme,
        );

        let Posted::Response {
            status,
            body,
            truncated,
        } = outcome
        else {
            panic!("expected a response, got {outcome:?}");
        };
        assert_eq!(status, 200);
        assert!(truncated, "the raw budget cut the body");
        assert!(
            body.len() > MAX_BODY_BYTES && body.len() < 6_000_000,
            "cut at the raw budget ({} bytes), not at 6,000,000 and not under the body cap: {}",
            MAX_HOP_RAW_BYTES,
            body.len()
        );
    }

    // ---- https only ------------------------------------------------------------------------

    /// An `http://` URL is refused before anything else: no proxy snapshot, no lookup, no
    /// connection, no request. Through the public method, on a fetcher that could reach the
    /// server, so that only the scheme rule stands between the key and the socket. The refusal
    /// comes before the address guard too: a loopback literal over `http` is `NotHttps`, not
    /// `Blocked`.
    #[test]
    fn an_http_url_is_refused_and_nothing_is_looked_up_asked_or_connected() {
        let server = TestServer::start(vec![(
            "/search",
            Reply::text(200, "application/json", "{}"),
        )]);
        let source = Arc::new(CountingSource {
            asked: AtomicUsize::new(0),
        });
        let fetcher = fetcher(&server, &["a.test"]).with_proxy_source(source.clone());
        let literal = url(&format!("http://127.0.0.1:{}/search", server.addr().port()));

        let by_name = fetcher.post_json(&server.url("a.test", "/search"), BEARER, SEARCH_BODY, CAP);
        let by_literal = fetcher.post_json(&literal, BEARER, SEARCH_BODY, CAP);

        assert_eq!(
            by_name,
            Posted::NotHttps {
                host: "a.test".to_string()
            }
        );
        assert_eq!(
            by_literal,
            Posted::NotHttps {
                host: "127.0.0.1".to_string()
            }
        );
        assert!(server.connections().is_empty(), "no connection was made");
        assert!(server.requests().is_empty());
        assert!(
            fetcher.resolver.lookups().is_empty(),
            "nothing was looked up"
        );
        assert_eq!(
            source.asked.load(Ordering::SeqCst),
            0,
            "the proxy source was never asked"
        );
    }

    // ---- the guard, the route and TLS: the same as fetch's -----------------------------------

    /// The address guard and the name rules hold for a post exactly as for a fetch: a loopback, a
    /// private and a metadata literal are `Blocked`, a loopback name is `NameRefused`, and the
    /// production fetcher (the real classifier, no test allowance) does it with no lookup and no
    /// socket.
    #[test]
    fn a_loopback_a_private_and_a_metadata_literal_and_a_loopback_name_are_refused() {
        let fetcher = Fetcher::new();

        for (target, host) in [
            ("https://127.0.0.1:9/search", "127.0.0.1"),
            ("https://10.0.0.1/search", "10.0.0.1"),
            ("https://169.254.169.254/latest", "169.254.169.254"),
        ] {
            let (address, range, what) = refusal_of(host);

            let outcome = fetcher.post_json(&url(target), BEARER, SEARCH_BODY, CAP);

            assert_eq!(
                outcome,
                Posted::Blocked {
                    host: host.to_string(),
                    address,
                    range,
                    what,
                    proxied: false,
                },
                "{target}"
            );
        }
        assert_eq!(
            fetcher.post_json(&url("https://localhost/search"), BEARER, SEARCH_BODY, CAP),
            Posted::NameRefused {
                host: "localhost".to_string(),
                what: "a loopback name",
            }
        );
    }

    /// The whole answer set is vetted: a name with one public and one private answer is refused
    /// for the private one, and nothing connects.
    #[test]
    fn a_name_with_a_private_answer_among_its_addresses_is_blocked_whole() {
        let witness = TestServer::start(vec![]);
        let fetcher = Fetcher::for_tests(
            answers("a.test", &["93.184.216.34", "10.0.0.5"]),
            witness.addr(),
            AMPLE,
        );

        let outcome = fetcher.post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP);

        let (address, range, what) = refusal_of("10.0.0.5");
        assert_eq!(
            outcome,
            Posted::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
        assert!(witness.connections().is_empty());
    }

    /// Through a proxy the post goes out as `CONNECT host:port` and the request arrives in origin
    /// form inside the tunnel: the key is in the inner request and nowhere in the `CONNECT` the
    /// proxy itself reads.
    #[test]
    fn through_a_proxy_the_post_goes_via_connect_and_the_key_stays_out_of_the_connect() {
        let proxy = serving(Reply::text(200, "application/json", RESULTS));
        let witness = TestServer::start(vec![]);
        let fetcher = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));

        let outcome = fetcher.post(
            &url("http://a.test/search"),
            BEARER,
            SEARCH_BODY,
            CAP,
            Wire::AnyScheme,
        );

        assert_eq!(
            outcome,
            Posted::Response {
                status: 200,
                body: RESULTS.as_bytes().to_vec(),
                truncated: false,
            }
        );
        let requests = proxy.requests();
        assert_eq!(
            requests.len(),
            2,
            "the CONNECT, then the post: {requests:?}"
        );
        assert!(
            requests[0]
                .raw
                .starts_with("CONNECT a.test:80 HTTP/1.1\r\n"),
            "{}",
            requests[0].raw
        );
        assert!(
            !requests[0].raw.contains(BEARER) && requests[0].header("authorization").is_none(),
            "the proxy was handed the key: {}",
            requests[0].raw
        );
        assert_eq!(requests[1].method, "POST");
        assert_eq!(requests[1].target, "/search", "origin form");
        assert_eq!(
            requests[1].header("authorization"),
            Some(format!("Bearer {BEARER}").as_str())
        );
        assert_eq!(requests[1].body, SEARCH_BODY);
        assert!(witness.connections().is_empty(), "the target heard nothing");
    }

    /// The production route, `https` through a proxy: `CONNECT a.test:443`, then a TLS handshake
    /// inside the tunnel, which fails here because the "target" answers the hello in plain text.
    /// It is a TLS failure that names the proxy, and the key was never sent: what the tunnel read
    /// first was the `ClientHello`, which holds no key.
    #[test]
    fn an_https_post_through_a_proxy_connects_to_the_name_on_443_and_sends_the_key_nowhere() {
        let proxy = TestProxy::start_raw(vec![(
            Duration::ZERO,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let witness = TestServer::start(vec![]);
        let fetcher = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));

        let outcome = fetcher.post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP);

        match &outcome {
            Posted::Tls { detail, via } => {
                assert!(!detail.is_empty());
                assert_eq!(
                    via.as_deref(),
                    Some(shown(&proxy, "HTTPS_PROXY").as_str()),
                    "the https target used HTTPS_PROXY"
                );
            }
            other => panic!("expected a TLS failure naming the proxy, got {other:?}"),
        }
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "a.test:443");
        for connection in proxy.connections_settled() {
            assert!(
                !contains(&connection.first_flight, BEARER),
                "the key reached the tunnel"
            );
        }
        assert!(witness.connections().is_empty());
    }

    /// A proxied post is checked the way a proxied fetch is: a name whose local answer is loopback
    /// is refused as `proxied`, a private literal as the direct kind, and the proxy is not
    /// contacted for either.
    #[test]
    fn a_proxied_post_is_checked_before_the_proxy_is_contacted() {
        let proxy = serving(Reply::text(200, "application/json", "{}"));
        let witness = TestServer::start(vec![]);
        let by_name = behind(answers("a.test", &["127.0.0.1"]), &witness, through(&proxy));
        let by_literal = behind(Vec::new(), &witness, through(&proxy));

        let named = by_name.post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP);
        let literal =
            by_literal.post_json(&url("https://10.0.0.1/search"), BEARER, SEARCH_BODY, CAP);

        let (address, range, what) = refusal_of("127.0.0.1");
        assert_eq!(
            named,
            Posted::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: true,
            }
        );
        let (address, range, what) = refusal_of("10.0.0.1");
        assert_eq!(
            literal,
            Posted::Blocked {
                host: "10.0.0.1".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        assert!(proxy.connections().is_empty(), "zero proxy connections");
    }

    /// A proxy configuration this tool cannot use fails the post with nothing sent, naming the
    /// source, and the post is not retried direct.
    #[test]
    fn an_unusable_proxy_is_a_bad_proxy_and_nothing_is_sent() {
        let witness = TestServer::start(vec![]);
        let settings = ProxySettings {
            https: SchemeProxy::Unusable {
                source: "HTTPS_PROXY".to_string(),
                reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
            },
            ..ProxySettings::default()
        };
        let fetcher = behind(answers("a.test", &[NOT_LOCAL]), &witness, settings);

        let outcome = fetcher.post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP);

        assert_eq!(
            outcome,
            Posted::BadProxy {
                source: "HTTPS_PROXY".to_string(),
                reason: "HTTPS_PROXY names a socks5 proxy".to_string(),
            }
        );
        assert!(witness.connections().is_empty());
    }

    /// TLS is verified for a post as for a fetch, and nothing is sent before it passes. A server
    /// that does not speak TLS, and one whose certificate no web root vouches for (the recorded
    /// flight of `testserver`), are both `Tls`; the second names the issuer. What each heard was a
    /// `ClientHello`, and the key was in neither.
    #[test]
    fn a_tls_failure_is_a_tls_failure_and_the_key_is_never_sent() {
        let plaintext = TestServer::start_raw(vec![(
            Duration::ZERO,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let untrusted = TestServer::start_raw(vec![(Duration::ZERO, tls12_server_flight())]);

        let first = fetcher(&plaintext, &["a.test"]).post_json(
            &url(&format!(
                "https://a.test:{}/search",
                plaintext.addr().port()
            )),
            BEARER,
            SEARCH_BODY,
            CAP,
        );
        let second = fetcher(&untrusted, &["a.test"]).post_json(
            &url(&format!(
                "https://a.test:{}/search",
                untrusted.addr().port()
            )),
            BEARER,
            SEARCH_BODY,
            CAP,
        );

        assert!(
            matches!(&first, Posted::Tls { detail, via: None } if !detail.is_empty()),
            "{first:?}"
        );
        match &second {
            Posted::Tls { detail, via: None } => {
                assert!(detail.contains("UnknownIssuer"), "{detail}");
            }
            other => panic!("expected a TLS failure, got {other:?}"),
        }
        for server in [&plaintext, &untrusted] {
            let connections = server.connections_settled();
            assert_eq!(connections.len(), 1);
            assert!(
                !connections[0].first_flight.is_empty()
                    && !contains(&connections[0].first_flight, BEARER),
                "what the server heard: {:?}",
                connections[0].first_flight
            );
        }
    }

    /// A proxy that refuses the tunnel is `ProxyRefused`, naming the proxy; it read a `CONNECT`
    /// and nothing else, and the key was not in it.
    #[test]
    fn a_proxy_that_refuses_the_tunnel_is_proxy_refused_and_never_sees_the_key() {
        let proxy = TestProxy::start(ConnectReply::Refused(403), vec![]);
        let witness = TestServer::start(vec![]);
        let fetcher = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));

        let outcome = fetcher.post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP);

        match &outcome {
            Posted::ProxyRefused { via, detail } => {
                assert_eq!(via, &shown(&proxy, "HTTPS_PROXY"));
                assert!(detail.contains("403"), "{detail}");
            }
            other => panic!("expected a proxy refusal, got {other:?}"),
        }
        let requests = proxy.requests();
        assert_eq!(requests.len(), 1, "only the CONNECT: {requests:?}");
        assert!(!requests[0].raw.contains(BEARER));
    }

    // ---- the deadline ----------------------------------------------------------------------

    /// The whole call's budget runs out on a server that takes the request and never answers:
    /// the request, and the key in it, did arrive, and the failure says only that time ran out.
    #[test]
    fn a_server_that_never_answers_runs_into_the_budget() {
        let server = TestServer::start(vec![(
            "/search",
            Reply::new(200).delay_head(Duration::from_secs(30)),
        )]);
        let budget = Duration::from_millis(800);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = post_plain(&fetcher, &server.url("a.test", "/search"));

        assert_eq!(
            outcome,
            Posted::Timeout {
                after: budget,
                via: None
            }
        );
        assert!(
            started.elapsed() < budget + SLACK,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            server.requests()[0].header("authorization"),
            Some(format!("Bearer {BEARER}").as_str()),
            "the key was in the request that went unanswered"
        );
    }

    /// The budget is absolute over the body too: a slow drip is a `Timeout`, not a short body.
    #[test]
    fn a_slow_drip_times_out_inside_the_budget() {
        let mut script = Reply::new(200)
            .header("Content-Type", "application/json")
            .framing(Framing::Chunked);
        for _ in 0..200 {
            script = script.piece("x").pause(Duration::from_millis(50));
        }
        let server = TestServer::start(vec![("/search", script)]);
        let budget = Duration::from_millis(800);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = post_plain(&fetcher, &server.url("a.test", "/search"));

        assert_eq!(
            outcome,
            Posted::Timeout {
                after: budget,
                via: None
            }
        );
        assert!(
            started.elapsed() < budget + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    // ---- the key is nowhere in what comes back ---------------------------------------------

    /// A provider that echoes the key in its error body does not get it out through the answer:
    /// the body comes back with the key replaced, and nothing else in it changed.
    #[test]
    fn a_key_the_provider_echoes_in_its_body_is_replaced() {
        let (outcome, _server) = search(Reply::text(
            401,
            "application/json",
            format!(r#"{{"detail":{{"error":"invalid key {BEARER}, again {BEARER}"}}}}"#),
        ));

        assert_eq!(
            outcome,
            Posted::Response {
                status: 401,
                body: br#"{"detail":{"error":"invalid key [redacted], again [redacted]"}}"#
                    .to_vec(),
                truncated: false,
            }
        );
    }

    /// The replacement never lets a body past the cap it was given: a key shorter than
    /// `[redacted]`, echoed many times, would otherwise grow the body.
    #[test]
    fn a_replacement_never_grows_a_body_past_the_cap() {
        let server = TestServer::start(vec![(
            "/search",
            Reply::text(200, "application/json", "k".repeat(100)),
        )]);
        let fetcher = fetcher(&server, &["a.test"]);

        let outcome = fetcher.post(
            &server.url("a.test", "/search"),
            "k",
            SEARCH_BODY,
            100,
            Wire::AnyScheme,
        );

        let Posted::Response {
            body, truncated, ..
        } = outcome
        else {
            panic!("expected a response, got {outcome:?}");
        };
        assert_eq!(body.len(), 100, "the cap holds");
        assert!(truncated, "and says the body was cut");
        assert!(body.starts_with(b"[redacted][redacted]"));
    }

    /// A key that cannot be a header value (a newline would end the header and start another) is
    /// refused before anything is looked up or connected, and the refusal says nothing of it.
    #[test]
    fn a_key_that_cannot_be_a_header_value_is_refused_before_any_network() {
        let server = TestServer::start(vec![("/search", Reply::new(200))]);
        let fetcher = fetcher(&server, &["a.test"]);

        for key in ["bad\r\nX-Evil: 1", "bad\nkey", "bad\u{7f}key"] {
            let outcome = fetcher.post(
                &server.url("a.test", "/search"),
                key,
                SEARCH_BODY,
                CAP,
                Wire::AnyScheme,
            );

            match &outcome {
                Posted::Protocol { detail, via: None } => {
                    assert!(
                        !detail.contains("X-Evil") && !detail.contains("bad"),
                        "{detail}"
                    );
                }
                other => panic!("{key:?}: expected a protocol failure, got {other:?}"),
            }
        }
        assert!(fetcher.resolver.lookups().is_empty());
        assert!(server.connections().is_empty());
    }

    /// Every way a post can fail, and no string it carries, no `Debug` of it and no byte a server
    /// heard before TLS holds the key. The cases that reach a server prove the key was in play: the
    /// server saw it in the request, and the failure still does not repeat it.
    #[test]
    fn no_string_of_a_failed_post_and_no_debug_of_it_holds_the_key() {
        let server = TestServer::start(vec![
            ("/slow", Reply::new(200).delay_head(Duration::from_secs(30))),
            (
                "/cut",
                Reply::new(200)
                    .header("Content-Type", "application/json")
                    .declare_length(1_000)
                    .piece("only this much"),
            ),
        ]);
        let plaintext = TestServer::start_raw(vec![(
            Duration::ZERO,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let refusing = TestProxy::start(ConnectReply::Refused(403), vec![]);
        let witness = TestServer::start(vec![]);
        // An address nothing listens on: connecting to it is refused.
        let closed = closed_port();

        let production = Fetcher::new();
        let direct = fetcher(&server, &["a.test"]);
        let quick = fetcher_within(&server, &["a.test"], Duration::from_millis(800));
        let mut cases: Vec<(&str, Posted)> = vec![
            (
                "NotHttps",
                direct.post_json(&server.url("a.test", "/slow"), BEARER, SEARCH_BODY, CAP),
            ),
            (
                "NameRefused",
                production.post_json(&url("https://localhost/search"), BEARER, SEARCH_BODY, CAP),
            ),
            (
                "Blocked",
                production.post_json(&url("https://10.0.0.1/search"), BEARER, SEARCH_BODY, CAP),
            ),
            (
                "BadProxy",
                behind(
                    answers("a.test", &[NOT_LOCAL]),
                    &witness,
                    ProxySettings {
                        https: SchemeProxy::Unusable {
                            source: "HTTPS_PROXY".to_string(),
                            reason: "unusable".to_string(),
                        },
                        ..ProxySettings::default()
                    },
                )
                .post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP),
            ),
            (
                "Dns",
                Fetcher::for_tests(Vec::new(), witness.addr(), AMPLE).post_json(
                    &url("https://nowhere.test/search"),
                    BEARER,
                    SEARCH_BODY,
                    CAP,
                ),
            ),
            (
                "Connect",
                Fetcher::for_tests(answers("a.test", &["127.0.0.1"]), closed, AMPLE).post(
                    &url(&format!("http://a.test:{}/search", closed.port())),
                    BEARER,
                    SEARCH_BODY,
                    CAP,
                    Wire::AnyScheme,
                ),
            ),
            (
                "ProxyRefused",
                behind(
                    answers("a.test", &[NOT_LOCAL]),
                    &witness,
                    through(&refusing),
                )
                .post_json(&url("https://a.test/search"), BEARER, SEARCH_BODY, CAP),
            ),
            (
                "Tls",
                fetcher(&plaintext, &["a.test"]).post_json(
                    &url(&format!(
                        "https://a.test:{}/search",
                        plaintext.addr().port()
                    )),
                    BEARER,
                    SEARCH_BODY,
                    CAP,
                ),
            ),
            (
                "Timeout",
                post_plain(&quick, &server.url("a.test", "/slow")),
            ),
            (
                "Protocol (cut body)",
                post_plain(&direct, &server.url("a.test", "/cut")),
            ),
            (
                "Protocol (key as header)",
                direct.post(
                    &server.url("a.test", "/slow"),
                    "bad\r\nkey",
                    SEARCH_BODY,
                    CAP,
                    Wire::AnyScheme,
                ),
            ),
        ];
        cases.push((
            "Protocol (hop error that quotes the key)",
            failure(
                HopError::Protocol {
                    detail: format!("the server said {BEARER}"),
                },
                &url("https://a.test/search"),
                AMPLE,
                None,
                BEARER,
            ),
        ));

        let names: Vec<&str> = cases.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "NotHttps",
                "NameRefused",
                "Blocked",
                "BadProxy",
                "Dns",
                "Connect",
                "ProxyRefused",
                "Tls",
                "Timeout",
                "Protocol (cut body)",
                "Protocol (key as header)",
                "Protocol (hop error that quotes the key)",
            ]
        );
        for (name, posted) in &cases {
            assert!(
                !matches!(posted, Posted::Response { .. }),
                "{name} must be a failure: {posted:?}"
            );
            for text in strings(posted) {
                assert!(
                    !text.contains(BEARER),
                    "{name}: a string holds the key: {text}"
                );
            }
            assert!(!format!("{posted:?}").contains(BEARER), "{name}: Debug");
            assert!(
                !format!("{posted:#?}").contains(BEARER),
                "{name}: pretty Debug"
            );
        }
        // The cases that were sent to a server really carried the key there.
        let sent: Vec<_> = server
            .requests()
            .into_iter()
            .filter(|head| head.header("authorization").is_some())
            .collect();
        assert!(sent.len() >= 2, "the timeout and the cut body: {sent:?}");
        for head in &sent {
            assert_eq!(
                head.header("authorization"),
                Some(format!("Bearer {BEARER}").as_str())
            );
        }
        for connection in plaintext.connections_settled() {
            assert!(!contains(&connection.first_flight, BEARER));
        }
        for connection in refusing.connections_settled() {
            assert!(!contains(&connection.first_flight, BEARER));
        }
        for head in refusing.requests() {
            assert!(!head.raw.contains(BEARER));
        }
    }

    // ---- the mapping, pure -----------------------------------------------------------------

    /// `fetch.rs`'s `hop_failure` restated: every `HopError` has its outcome on a direct route
    /// and on a proxied one, the same shapes `Fetched` has. A refusal of a name's local answer is
    /// `proxied`; a literal's is the direct kind; a proxy that refuses a hop with no proxy is a
    /// protocol failure rather than lost.
    #[test]
    fn every_hop_error_maps_to_the_outcome_fetch_would_give_it() {
        let via = "127.0.0.1:9090 (HTTPS_PROXY)";
        let named = url("https://example.com/search");
        let literal = url("https://10.0.0.1/search");
        let (address, range, what) = refusal_of("10.0.0.1");
        let budget = Duration::from_secs(30);
        let blocked = |host: &str, proxied: bool| Posted::Blocked {
            host: host.to_string(),
            address,
            range,
            what,
            proxied,
        };
        let refusal = HopError::Blocked {
            address,
            range,
            what,
        };
        let dns = HopError::Dns {
            detail: "no such host".to_string(),
        };
        let connect = HopError::Connect {
            detail: "refused".to_string(),
        };
        let proxy_refused = HopError::ProxyRefused {
            detail: "proxy server responded 403/403".to_string(),
        };
        let tls = HopError::Tls {
            detail: "bad certificate".to_string(),
        };
        let protocol = HopError::Protocol {
            detail: "bad head".to_string(),
        };

        // Direct: no proxy to name.
        let direct = [
            (
                dns.clone(),
                Posted::Dns {
                    host: "example.com".to_string(),
                    detail: "no such host".to_string(),
                },
            ),
            (refusal.clone(), blocked("example.com", false)),
            (
                connect.clone(),
                Posted::Connect {
                    detail: "refused".to_string(),
                    via: None,
                },
            ),
            (
                proxy_refused.clone(),
                Posted::Protocol {
                    detail: "a proxy refused the tunnel on a hop with no proxy: proxy server responded 403/403"
                        .to_string(),
                    via: None,
                },
            ),
            (
                tls.clone(),
                Posted::Tls {
                    detail: "bad certificate".to_string(),
                    via: None,
                },
            ),
            (
                HopError::Timeout,
                Posted::Timeout {
                    after: budget,
                    via: None,
                },
            ),
            (
                protocol.clone(),
                Posted::Protocol {
                    detail: "bad head".to_string(),
                    via: None,
                },
            ),
        ];
        for (error, expected) in direct {
            assert_eq!(
                failure(error.clone(), &named, budget, None, BEARER),
                expected,
                "{error}"
            );
        }

        // Proxied: every failure that can names the proxy.
        let proxied = [
            (
                dns,
                &named,
                Posted::Connect {
                    detail: "could not resolve the proxy's host: no such host".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (refusal.clone(), &named, blocked("example.com", true)),
            (refusal, &literal, blocked("10.0.0.1", false)),
            (
                connect,
                &named,
                Posted::Connect {
                    detail: "refused".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (
                proxy_refused,
                &named,
                Posted::ProxyRefused {
                    via: via.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                },
            ),
            (
                tls,
                &named,
                Posted::Tls {
                    detail: "bad certificate".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (
                HopError::Timeout,
                &named,
                Posted::Timeout {
                    after: budget,
                    via: Some(via.to_string()),
                },
            ),
            (
                protocol,
                &named,
                Posted::Protocol {
                    detail: "bad head".to_string(),
                    via: Some(via.to_string()),
                },
            ),
        ];
        for (error, target, expected) in proxied {
            assert_eq!(
                failure(error.clone(), target, budget, Some(via), BEARER),
                expected,
                "{error}"
            );
        }
    }

    /// Every `HopError` that carries text has the key replaced in it, on both routes.
    #[test]
    fn a_hop_error_that_quotes_the_key_is_replaced_in_every_variant_that_carries_text() {
        let via = "127.0.0.1:9090 (HTTPS_PROXY)";
        let named = url("https://example.com/search");
        let quoting = format!("said {BEARER} twice {BEARER}");
        let clean = "said [redacted] twice [redacted]";
        for proxy in [None, Some(via)] {
            for error in [
                HopError::Dns {
                    detail: quoting.clone(),
                },
                HopError::Connect {
                    detail: quoting.clone(),
                },
                HopError::ProxyRefused {
                    detail: quoting.clone(),
                },
                HopError::Tls {
                    detail: quoting.clone(),
                },
                HopError::Protocol {
                    detail: quoting.clone(),
                },
            ] {
                let posted = failure(error.clone(), &named, AMPLE, proxy, BEARER);

                let shown = strings(&posted).join("|");
                assert!(!shown.contains(BEARER), "{error} via {proxy:?}: {shown}");
                assert!(shown.contains(clean), "{error} via {proxy:?}: {shown}");
            }
        }
    }
}
