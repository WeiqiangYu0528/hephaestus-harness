//! `Fetcher` (webfetch.md §3.3, §3.4, §4, §7.6): the hop loop, the content gate, decoding,
//! conversion and the text cap. It turns one parsed [`FetchUrl`] into the plain owned data
//! [`Fetched`], which `server`'s `WebAdapter` maps field by field into `tools`' `WebOutcome`
//! (webfetch.md §7.5). The seam is total in that document's sense: every outcome, a refusal and a
//! failure included, is a reported value, never an `Err`.
//!
//! **One call.** [`Fetcher::fetch`] fixes one deadline, `now + timeout` (30 s, §3.5), before
//! anything is done. Every hop's lookup, connection, head and body runs under that one instant
//! (`resolve.rs`, `http.rs`), so the budget spans every redirect and no hop gets a fresh 30
//! seconds (§4). The hops, in order:
//!
//! 1. **The name rules, first** (§5.9, coordinator ruling R3, Global Constraint 16). When the
//!    hop's host is a name, `guard::classify_name` decides before any lookup, on every route. A
//!    refusal is [`Fetched::NameRefused`]; nothing is looked up, connected or sent. An IP literal
//!    is not a name and never meets them.
//! 2. **The route** (§5.8, Global Constraint 24), decided before anything is sent. The call asks
//!    its [`ProxySource`] once, before the first hop and inside the budget, and every hop routes by
//!    that one answer: `proxy::route` picks direct, proxied or unusable (an unusable
//!    configuration is [`Fetched::BadProxy`], with nothing sent). The route is decided per hop,
//!    because a followed redirect may change the scheme and so the proxy. **A failed hop is never
//!    retried by the other route**: a proxied hop never tries direct and a direct hop never tries
//!    a proxy.
//! 3. **One pinned hop, direct** (§5.2, §5.5). `resolve_and_vet` resolves the host and classifies
//!    every address it returned, and refuses the whole set if any one is refused
//!    ([`Fetched::Blocked`]); `http::send` then connects to exactly the vetted set, through a
//!    fresh `Agent`. A second hop resolves again, so DNS rebinding between hops meets the guard
//!    again.
//! 4. **One proxied hop** (§5.8). An IP-literal target meets the whole guard (`refuse_literal`:
//!    any refused address refuses, whatever its reach). A name, already past the name rules, meets
//!    `precheck_proxied`, a best-effort local lookup that refuses only a `Reach::Local` answer
//!    ([`Fetched::Blocked`] with `proxied`), and the target's name is then left for the proxy to
//!    resolve: the proxy's own host is resolved here, unclassified (`resolve_proxy_host`), and
//!    `http::send_via_proxy` sends `CONNECT host:port`. **Every failure of a proxied hop names the
//!    proxy** (`via`: `host:port (source)`, never its credentials).
//! 5. **A redirect** (§4): 301, 302, 303, 307 or 308. The `Location` is joined to the current
//!    URL by the one parser (a refusal, or no usable `Location`, is [`Fetched::BadRedirect`]).
//!    It is followed only when **the URL asked for** covers it (`FetchUrl::covers`, coordinator
//!    ruling R4): never the previous hop, so a chain cannot walk off the approved ports one hop at
//!    a time. Any other redirect is [`Fetched::Redirected`], and nothing is requested of its
//!    target. A followed hop counts against `MAX_REDIRECTS`.
//! 6. **Anything else is the answer**, and the content gate (§3.4) runs on it from the headers
//!    **before the body is read**: a binary type is [`Fetched::Binary`], a declared length over
//!    `MAX_BODY_BYTES` is [`Fetched::TooLarge`] (for a body `ureq` does not decompress: it hides
//!    the declared length of one that it does, §3.3, R1 fix 2026-10-02), and a charset other than
//!    UTF-8 or Windows-1252 is [`Fetched::UnsupportedCharset`]. Only then is the body read,
//!    through `read_capped`, which counts **decoded** bytes and, since R1 fix C (2026-10-02), the
//!    bytes on the **wire** as well, each against `MAX_BODY_BYTES`: a gzip stream of empty blocks
//!    decodes to nothing however long it is, and the second count is what stops it. Under both
//!    stands the **raw hop budget** (R1 fix D, 2026-10-02): the transport counts every byte the
//!    connection delivers, framing and trailers included, against `MAX_HOP_RAW_BYTES`, because
//!    neither payload count sees a flood of trailer lines or of chunk lines. Any of the three
//!    passing its limit ends the read, and what was decoded is the page, flagged as cut (§3.5): in
//!    the body, or in the trailers after it, where the body is whole and kept. Only before a head
//!    is complete is the budget a failure ([`Fetched::Protocol`]). A
//!    NUL in the first `BINARY_SNIFF_BYTES` bytes makes it binary whatever its header said; the
//!    rest is decoded, converted (HTML) or cleaned (text) and cut to the caller's `max_text_bytes`.
//!
//! **Where the charset check sits, a deliberate reordering** of the plan's sentence, which lists
//! it after the NUL sniff. The charset is a header, so it is refused before the body is read,
//! like the type and the length: a refused page costs no body, and a UTF-16 page (full of NULs)
//! is reported as the unsupported charset it declares, not as "binary".
//!
//! **Every string in [`Fetched`] is raw.** A charset, a content type, a `Location`, a status
//! reason and an error detail are a server's or a library's own text, returned as received. The
//! bounds and the neutralization of §3.7 (Global Constraint 26) belong to `tools`, which frames
//! the result.

use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ureq::http;
use ureq::http::header::{CONTENT_TYPE, LOCATION};

use crate::constants::{
    BINARY_SNIFF_BYTES, FETCH_TIMEOUT, MAX_BODY_BYTES, MAX_LINK_URL_BYTES, MAX_REDIRECTS,
    PROXIED_PRECHECK_TIMEOUT,
};
use crate::guard;
use crate::html;
use crate::http::{read_capped, send, send_via_proxy};
use crate::proxy::{self, Endpoint, ProxySettings, ProxySource, Route};
use crate::resolve::{
    Allowance, HopError, Resolver, precheck_proxied, refuse_literal, resolve_and_vet,
    resolve_proxy_host,
};
use crate::url::{FetchUrl, Host};

/// What one [`Fetcher::fetch`] call produced: plain owned data, one variant per row of
/// webfetch.md §3.3, plus the two that carry text (`Page` and `Status`).
///
/// The enum was defined whole, in its final shape, by webfetch-plan.md Task 6, and Task 6b added
/// behaviour and no variant: a proxied hop now produces `BadProxy` (an unusable configuration,
/// nothing sent), `ProxyRefused`, a `via` on every failure that can name the proxy, and a
/// `Blocked` that is `proxied`. `server`'s `WebAdapter` matches it exhaustively with no `_` arm
/// (Global Constraint 9), so a variant added here is a compile error there.
///
/// Every string is raw: see the module doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetched {
    /// A 2xx response, and its text (webfetch.md §3.2).
    Page {
        /// The URL the model asked for.
        requested: FetchUrl,
        /// The URL that answered: `requested`, or where its followed redirects ended.
        url: FetchUrl,
        /// The HTTP status.
        status: u16,
        /// The content type's essence, lowercased, without parameters (`text/html`). When the
        /// response named none, what the body was sniffed to be: `text/html` or `text/plain`.
        content_type: String,
        /// Whether the body went through the HTML converter (§8).
        converted: bool,
        /// How many decoded body bytes were read, at most `MAX_BODY_BYTES`: the count after
        /// `Content-Encoding` and before the charset is decoded.
        received_bytes: u64,
        /// The page text, at most `max_text_bytes` bytes, with control characters removed.
        text: String,
        /// Whether `text` is less than the whole page: the body was cut at `MAX_BODY_BYTES`,
        /// counted decoded or, since R1 fix C (2026-10-02), on the wire, or its connection was cut
        /// at `MAX_HOP_RAW_BYTES` (R1 fix D, 2026-10-02: a cut in the trailers after a whole body
        /// flags the page too), or the text was cut at `max_text_bytes`.
        truncated: bool,
    },
    /// Any other final status, after the followed redirects (§3.3): the status and the text of
    /// its body, which is untrusted too.
    Status {
        /// The URL that answered.
        url: FetchUrl,
        /// The HTTP status.
        status: u16,
        /// The status's canonical reason phrase (`Not Found`), or empty for a status with none.
        reason: String,
        /// The body's text, produced exactly as a page's is.
        text: String,
        /// Whether `text` is less than the whole body.
        truncated: bool,
    },
    /// A redirect that was not followed, because the URL asked for does not cover its target:
    /// another host, or a port the approval does not cover (webfetch.md §4). Nothing was
    /// requested of `to`.
    Redirected {
        /// The URL that answered with the redirect: the last hop, not necessarily the one asked
        /// for.
        from: FetchUrl,
        /// Where it pointed, parsed and normalized.
        to: FetchUrl,
        /// 301, 302, 303, 307 or 308.
        status: u16,
    },
    /// A redirect whose `Location` could not be used: absent, empty, or refused by the parser
    /// (`file:///etc/passwd`, a credentialed URL). Nothing was requested.
    BadRedirect {
        /// The URL that answered with the redirect.
        from: FetchUrl,
        /// The `Location` as received (lossily decoded), or empty when there was none.
        location: String,
        /// Why it could not be used: the parser's reason, or a fixed sentence.
        reason: String,
    },
    /// An address the host resolves to is refused by the guard (webfetch.md §5.2, §5.3, §5.4),
    /// the whole answer set with it. Nothing was connected to.
    Blocked {
        /// The host of the refused hop, as the URL spells it: a name, or an IP literal.
        host: String,
        /// The first refused address, in the resolver's order.
        address: IpAddr,
        /// The CIDR text of the row that refused it (`127.0.0.0/8`).
        range: &'static str,
        /// What the range is (`a loopback address`).
        what: &'static str,
        /// Refused by the local-answer check of a proxied hop to a name (webfetch.md §5.8), where
        /// `address` is what this machine's resolver answered for it, and not by a direct hop's
        /// address check. An IP-literal target of a proxied hop meets the whole guard exactly as on
        /// a direct hop, and is `false` here.
        proxied: bool,
    },
    /// A name rule (webfetch.md §5.9), on either route: nothing was looked up or sent.
    NameRefused {
        /// The refused name, in the parser's normalized form.
        host: String,
        /// What the rule calls it: `a loopback name`, `a single-label name`.
        what: &'static str,
    },
    /// A binary content type, or a body with a NUL in its first `BINARY_SNIFF_BYTES` bytes
    /// (webfetch.md §3.4). A binary type is refused before the body is read.
    Binary {
        /// The content type's essence. `application/octet-stream` when the response named none and
        /// its body turned out binary, RFC 9110 §8.3's default for a missing type.
        content_type: String,
    },
    /// A declared `Content-Length` over `MAX_BODY_BYTES`: refused before the body is read. Never
    /// produced for a compressed response, whose declared length `ureq` hides: that one is read
    /// to the decoded cap, or to the wire cap if that comes first, and returned cut (webfetch.md
    /// §3.3, §3.5).
    TooLarge {
        /// The declared length, in bytes.
        declared: u64,
    },
    /// A charset other than UTF-8 or Windows-1252 (webfetch.md §3.4), refused before the body is
    /// read.
    UnsupportedCharset {
        /// The charset as the response wrote it, unquoted.
        charset: String,
    },
    /// More than `MAX_REDIRECTS` redirects were followed and another came.
    TooManyRedirects {
        /// The last URL requested: the one whose redirect would have been followed next.
        last: FetchUrl,
    },
    /// An unusable proxy configuration (webfetch.md §5.8): the scheme's setting says so, or its
    /// endpoint is not an `http` or `https` proxy. Nothing was sent, and the hop was not retried
    /// direct.
    BadProxy {
        /// Where the configuration came from, as displayed (`HTTPS_PROXY`).
        source: String,
        /// Why it cannot be used.
        reason: String,
    },
    /// The name could not be resolved, on a direct hop. (On a proxied hop the target is never
    /// resolved for connecting, and a proxy host that does not resolve is a [`Fetched::Connect`]
    /// naming the proxy.)
    Dns {
        /// The host that did not resolve.
        host: String,
        /// The resolver's own text.
        detail: String,
    },
    /// The connection could not be made, or broke before a response head arrived. On a proxied
    /// hop this includes the proxy's own host not resolving.
    Connect {
        /// The operating system's text.
        detail: String,
        /// The proxy, displayed as `host:port (source)`, when the hop went through one.
        via: Option<String>,
    },
    /// The proxy answered `CONNECT` with something other than 200 (webfetch.md §5.8), or did not
    /// answer it.
    ProxyRefused {
        /// The proxy, displayed as `host:port (source)`.
        via: String,
        /// `ureq`'s text.
        detail: String,
    },
    /// The TLS handshake or the certificate check failed.
    Tls {
        /// The TLS library's text.
        detail: String,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
    /// The call's whole budget ran out (webfetch.md §3.5).
    Timeout {
        /// The budget: 30 seconds, the whole call's and not the last hop's.
        after: Duration,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
    /// A malformed or broken response, or one that stopped partway through its body, or one that
    /// delivered more than `MAX_HOP_RAW_BYTES` before its head was complete (R1 fix D,
    /// 2026-10-02).
    Protocol {
        /// What was wrong.
        detail: String,
        /// The proxy, when the hop went through one.
        via: Option<String>,
    },
}

/// The web fetcher: one value serves every call, from any thread. It holds no connection and no
/// answer between calls; every hop builds a fresh `ureq::Agent` (webfetch.md §5.5).
pub struct Fetcher {
    /// Read by `post.rs` only in its own tests (the lookups a call made).
    pub(crate) resolver: Resolver,
    allowance: Allowance,
    /// The whole call's budget, which `post.rs`'s `post_json` spends the same way [`Fetcher::fetch`]
    /// does.
    pub(crate) timeout: Duration,
    /// How long a proxied hop waits for the local lookup of its target's name: the
    /// `PROXIED_PRECHECK_TIMEOUT` of §3.5 in every build, which only this crate's own tests lower.
    precheck_timeout: Duration,
    /// Where the proxy configuration comes from, asked once per call (webfetch.md §5.8). `None` is
    /// every hop direct, which is what [`Fetcher::new`] builds.
    proxy_source: Option<Arc<dyn ProxySource>>,
}

impl fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // `dyn ProxySource` is not `Debug`, and a source may hold anything: say only whether one is
        // set.
        f.debug_struct("Fetcher")
            .field("resolver", &self.resolver)
            .field("allowance", &self.allowance)
            .field("timeout", &self.timeout)
            .field("precheck_timeout", &self.precheck_timeout)
            .field("proxy_source", &self.proxy_source.is_some())
            .finish()
    }
}

impl Fetcher {
    /// The only constructor outside this crate's own tests: the system resolver, public
    /// addresses only, no proxy source (every hop direct) and the `FETCH_TIMEOUT` budget
    /// (webfetch.md §7.7). It does no IO.
    pub fn new() -> Self {
        Fetcher {
            resolver: Resolver::System,
            allowance: Allowance::PublicOnly,
            timeout: FETCH_TIMEOUT,
            precheck_timeout: PROXIED_PRECHECK_TIMEOUT,
            proxy_source: None,
        }
    }

    /// This fetcher, asking `source` for its proxy configuration once per [`fetch`](Self::fetch)
    /// call (webfetch.md §5.8). **A builder, not a constructor**: it touches neither the resolver
    /// nor the allowance (§7.7), so `Fetcher::new().with_proxy_source(source)` is the production
    /// build and the test constructor's fetcher takes a source the same way. Without one, every
    /// hop is direct, exactly as before.
    pub fn with_proxy_source(mut self, source: Arc<dyn ProxySource>) -> Self {
        self.proxy_source = Some(source);
        self
    }

    /// A fetcher over fixed names and one admitted socket address, with a short budget so that a
    /// timeout test does not wait 30 seconds (webfetch.md §7.7). The allowance admits exactly
    /// `server`'s `ip:port`: any other loopback address still meets the real classifier.
    #[cfg(test)]
    pub(crate) fn for_tests(
        names: Vec<(String, Vec<IpAddr>)>,
        server: std::net::SocketAddr,
        timeout: Duration,
    ) -> Self {
        Fetcher {
            resolver: Resolver::table(names),
            allowance: Allowance::TestServer(server),
            timeout,
            precheck_timeout: PROXIED_PRECHECK_TIMEOUT,
            proxy_source: None,
        }
    }

    /// Scales the proxied hop's local-lookup bound down from `PROXIED_PRECHECK_TIMEOUT`, so that a
    /// test of a lookup that outlasts it does not wait five seconds.
    #[cfg(test)]
    pub(crate) fn with_precheck_timeout(mut self, bound: Duration) -> Self {
        self.precheck_timeout = bound;
        self
    }

    /// Delays every lookup of `name` by `delay`, so that a lookup can outlive the precheck bound or
    /// the budget.
    #[cfg(test)]
    pub(crate) fn with_lookup_delay(mut self, name: &str, delay: Duration) -> Self {
        self.resolver = self.resolver.delaying(name, delay);
        self
    }

    /// The call's one proxy snapshot (webfetch.md §5.8): the [`ProxySource`]'s answer, asked for
    /// once, before the first hop and inside the budget given by `deadline`. Every hop of the call
    /// routes by it. With no source it is `ProxySettings::default()`: every hop direct.
    /// [`Fetcher::fetch`] and `post.rs`'s `post_json` ask it the same way.
    pub(crate) fn proxy_settings(&self, deadline: Instant) -> ProxySettings {
        self.proxy_source
            .as_ref()
            .map(|source| source.settings(deadline))
            .unwrap_or_default()
    }

    /// The whole call: hops, content gate, decoding, conversion and the text cap. At most
    /// `max_text_bytes` bytes of text come back, and every lookup, hop and body read shares one
    /// budget. Total: every outcome is a [`Fetched`].
    ///
    /// With a [`ProxySource`] (webfetch.md §5.8) the call asks it once, before the first hop and
    /// inside the budget, and each hop takes the route that one answer gives it: direct, through a
    /// proxy, or refused as unusable. A hop is never retried by another route.
    pub fn fetch(&self, url: &FetchUrl, max_text_bytes: usize) -> Fetched {
        let deadline = Instant::now() + self.timeout;
        // The one proxy snapshot of this call (webfetch.md §5.8): asked before the first hop,
        // inside the budget, and every hop below routes by it.
        let settings = self.proxy_settings(deadline);
        let mut current = url.clone();
        let mut followed: u32 = 0;
        loop {
            if let Some(refused) = name_refusal(&current) {
                return refused;
            }
            let (response, via) = match self.hop(&current, &settings, deadline) {
                Hop::Answered { response, via } => (response, via),
                Hop::Failed(outcome) => return outcome,
            };
            let status = response.status().as_u16();
            if !is_redirect(status) {
                return self.answer(url, current, response, via.as_deref(), max_text_bytes);
            }

            // A redirect (webfetch.md §4). Its body is never read: dropping the response closes
            // the connection.
            let location = response
                .headers()
                .get(LOCATION)
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned());
            drop(response);
            match redirect(url, current, status, location.as_deref(), followed) {
                Redirect::Follow(next) => {
                    followed += 1;
                    current = next;
                }
                Redirect::Stop(outcome) => return outcome,
            }
        }
    }

    /// One hop, by its route (webfetch.md §5.8, Global Constraint 24). The route is decided before
    /// anything is sent, by [`proxy::route`] over the call's one snapshot, and the hop takes it and
    /// no other: a failure is the hop's outcome, never a second attempt by the other route.
    fn hop(&self, url: &FetchUrl, settings: &ProxySettings, deadline: Instant) -> Hop {
        match proxy::route(url, settings) {
            Route::Direct => match self.direct_hop(url, deadline) {
                Ok(response) => Hop::Answered {
                    response,
                    via: None,
                },
                Err(error) => Hop::Failed(direct_failure(error, url, self.timeout)),
            },
            Route::Proxied(endpoint) => match self.proxied_hop(url, &endpoint, deadline) {
                Ok(response) => Hop::Answered {
                    response,
                    via: Some(endpoint.display),
                },
                Err(error) => Hop::Failed(hop_failure(
                    error,
                    url,
                    self.timeout,
                    Some(&endpoint.display),
                )),
            },
            Route::Unusable { source, reason } => Hop::Failed(Fetched::BadProxy { source, reason }),
        }
    }

    /// One direct hop: resolve the host and vet the whole answer set, then connect to exactly
    /// the vetted addresses and send the request.
    fn direct_hop(
        &self,
        url: &FetchUrl,
        deadline: Instant,
    ) -> Result<http::Response<ureq::Body>, HopError> {
        let addrs = self.vet_direct(url, deadline)?;
        send(url, addrs, deadline)
    }

    /// A direct hop's first half: resolve the host and vet the whole answer set (§5.2), the
    /// addresses the connection may use. `post.rs`'s `post_json` takes this same half, so that the
    /// guard of a key-bearing POST is this function and not a copy of it.
    pub(crate) fn vet_direct(
        &self,
        url: &FetchUrl,
        deadline: Instant,
    ) -> Result<Vec<SocketAddr>, HopError> {
        resolve_and_vet(
            url.host(),
            url.port(),
            deadline,
            &self.resolver,
            &self.allowance,
        )
    }

    /// One proxied hop (webfetch.md §5.8, "the check on a proxied hop"): [`vet_proxied`] first, so
    /// the proxy is contacted only if the target passes, then `CONNECT host:port` goes to the
    /// proxy with the target's name, for the proxy to resolve.
    ///
    /// [`vet_proxied`]: Fetcher::vet_proxied
    fn proxied_hop(
        &self,
        url: &FetchUrl,
        endpoint: &Endpoint,
        deadline: Instant,
    ) -> Result<http::Response<ureq::Body>, HopError> {
        let proxy_addrs = self.vet_proxied(url, endpoint, deadline)?;
        send_via_proxy(url, endpoint, proxy_addrs, deadline)
    }

    /// A proxied hop's first half (§5.8, "the check on a proxied hop"). The target is checked
    /// first: an IP literal meets the whole guard, a name (already past the name rules, which every
    /// hop meets first) meets the local-answer check, which refuses only a class a proxy here could
    /// reach and lets a failed or late lookup through. Then the proxy's own host is resolved,
    /// unclassified (Global Constraint 25): the addresses the proxy leg may use. No [`Allowance`]
    /// is consulted anywhere on this route (§7.7). `post.rs`'s `post_json` takes this same half.
    pub(crate) fn vet_proxied(
        &self,
        url: &FetchUrl,
        endpoint: &Endpoint,
        deadline: Instant,
    ) -> Result<Vec<SocketAddr>, HopError> {
        match url.host() {
            Host::V4(address) => refuse_literal(IpAddr::V4(*address))?,
            Host::V6(address) => refuse_literal(IpAddr::V6(*address))?,
            Host::Name(name) => precheck_proxied(
                name,
                url.port(),
                deadline,
                &self.resolver,
                self.precheck_timeout,
            )?,
        }
        resolve_proxy_host(&endpoint.host, endpoint.port, deadline, &self.resolver)
    }

    /// The final response: the content gate from its headers, the body, the text. `requested` is
    /// the URL asked for and `url` the one that answered. `via` is the proxy the answering hop went
    /// through, which a failure while reading its body names.
    fn answer(
        &self,
        requested: &FetchUrl,
        url: FetchUrl,
        mut response: http::Response<ureq::Body>,
        via: Option<&str>,
        max_text_bytes: usize,
    ) -> Fetched {
        let status = response.status().as_u16();
        let reason = response
            .status()
            .canonical_reason()
            .unwrap_or_default()
            .to_string();

        // The gate, from the headers alone (webfetch.md §3.4).
        let declared = response
            .headers()
            .get(CONTENT_TYPE)
            .map(|value| parse_content_type(&String::from_utf8_lossy(value.as_bytes())))
            .unwrap_or_default();
        let treatment = if declared.essence.is_empty() {
            Some(Treatment::Sniff)
        } else {
            classify_type(&declared.essence)
        };
        let Some(treatment) = treatment else {
            return Fetched::Binary {
                content_type: declared.essence,
            };
        };
        // A declared length over the cap is refused unread. `content_length()` is the whole of what
        // this can read, and it is `None` for a body `ureq` decompresses: `ureq` removes
        // `Content-Length` and `Content-Encoding` from the head of such a response too
        // (`ureq-3.4.0/src/run.rs:112-119`, pinned by `http.rs`'s
        // `ureq_removes_the_length_and_encoding_of_a_gzip_response_...`), so there is no header to
        // read instead. A compressed response is judged on its decoded bytes, and its wire bytes,
        // by the cap below, whatever length it declared: webfetch.md §3.3's narrowed row (R1 fix,
        // 2026-10-02) and §3.5's wire cap (R1 fix C, 2026-10-02).
        if let Some(length) = response.body().content_length()
            && length > MAX_BODY_BYTES as u64
        {
            return Fetched::TooLarge { declared: length };
        }
        let charset = match charset_of(declared.charset.as_deref()) {
            Ok(charset) => charset,
            Err(label) => return Fetched::UnsupportedCharset { charset: label },
        };

        // The body, counted in decoded bytes and in wire bytes, and cut at the cap by whichever
        // count passes it first: `more` is true for either, and `bytes` is what was decoded.
        let (bytes, more) = match read_capped(response.body_mut(), MAX_BODY_BYTES) {
            Ok(read) => read,
            Err(error) => return hop_failure(error, &url, self.timeout, via),
        };
        drop(response);
        if bytes[..bytes.len().min(BINARY_SNIFF_BYTES)].contains(&0) {
            return Fetched::Binary {
                content_type: if declared.essence.is_empty() {
                    OCTET_STREAM.to_string()
                } else {
                    declared.essence
                },
            };
        }
        let html = match treatment {
            Treatment::Html => true,
            Treatment::Text => false,
            Treatment::Sniff => looks_like_html(&bytes),
        };
        let content_type = if !declared.essence.is_empty() {
            declared.essence
        } else if html {
            "text/html".to_string()
        } else {
            "text/plain".to_string()
        };

        // The text. The converter makes §3.2's line-boundary cut itself and never exceeds its
        // budget, so HTML is not cut again; any other text is cut here, by the same rule.
        let decoded = decode(&bytes, charset);
        let (text, text_cut) = if html {
            let converted = {
                let link = |href: &str| link_target(&url, href);
                html::to_markdown(&decoded, max_text_bytes, &link)
            };
            (converted.text, converted.truncated)
        } else {
            let mut text = clean_text(&decoded);
            let cut = html::cut_at_line(&mut text, max_text_bytes);
            (text, cut)
        };
        let truncated = more || text_cut;

        if (200..300).contains(&status) {
            Fetched::Page {
                requested: requested.clone(),
                url,
                status,
                content_type,
                converted: html,
                received_bytes: bytes.len() as u64,
                text,
                truncated,
            }
        } else {
            Fetched::Status {
                url,
                status,
                reason,
                text,
                truncated,
            }
        }
    }
}

impl Default for Fetcher {
    fn default() -> Self {
        Fetcher::new()
    }
}

/// What one hop produced: a response, and the proxy it went through if it did, or the outcome the
/// whole call ends with.
enum Hop {
    /// The head of a response arrived. `via` is the proxy, displayed as `host:port (source)`, when
    /// the hop was a proxied one.
    Answered {
        /// The response, with its body unread.
        response: http::Response<ureq::Body>,
        /// The proxy the hop went through.
        via: Option<String>,
    },
    /// The hop failed, or was refused, and the call returns this.
    Failed(Fetched),
}

/// Whether `status` is one of the five webfetch.md §4 treats as a redirect when it carries a
/// `Location`. Every other 3xx is an ordinary status (§3.3).
fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// What the loop does with one redirect response.
enum Redirect {
    /// Request this URL as the next hop.
    Follow(FetchUrl),
    /// Return this outcome to the model; nothing more is requested.
    Stop(Fetched),
}

/// The rules for one redirect (webfetch.md §4), pure, in their order. `requested` is the URL the
/// model asked for, `from` the hop that answered with `status` and `location`, and `followed` how
/// many redirects the call has already followed.
///
/// 1. No usable `Location`, or one the parser refuses (`file:///etc/passwd`, a credentialed URL):
///    [`Fetched::BadRedirect`].
/// 2. A target `requested` does not cover (another host, or a port its approval does not cover):
///    [`Fetched::Redirected`]. **Always `requested`, never `from`** (coordinator ruling R4): the
///    scope is the one the human approved, so a chain cannot walk off it one hop at a time.
/// 3. A covered target when `MAX_REDIRECTS` have been followed: [`Fetched::TooManyRedirects`].
/// 4. Otherwise it is followed.
fn redirect(
    requested: &FetchUrl,
    from: FetchUrl,
    status: u16,
    location: Option<&str>,
    followed: u32,
) -> Redirect {
    let location = match location {
        None => {
            return Redirect::Stop(bad_redirect(
                from,
                String::new(),
                "the redirect has no Location header",
            ));
        }
        Some(location) if location.trim().is_empty() => {
            return Redirect::Stop(bad_redirect(
                from,
                location.to_string(),
                "the redirect's Location header is empty",
            ));
        }
        Some(location) => location,
    };
    let next = match from.join(location) {
        Ok(next) => next,
        Err(refusal) => {
            return Redirect::Stop(bad_redirect(
                from,
                location.to_string(),
                &refusal.to_string(),
            ));
        }
    };
    if !requested.covers(&next) {
        return Redirect::Stop(Fetched::Redirected {
            from,
            to: next,
            status,
        });
    }
    if followed >= MAX_REDIRECTS {
        return Redirect::Stop(Fetched::TooManyRedirects { last: from });
    }
    Redirect::Follow(next)
}

/// §5.9's name rules, applied to a hop's host when it is a name: `Some` is the refusal. An IP
/// literal is not a name, so it is the guard's (`resolve_and_vet`), not this.
fn name_refusal(url: &FetchUrl) -> Option<Fetched> {
    match url.host() {
        Host::Name(name) => guard::classify_name(name).map(|what| Fetched::NameRefused {
            host: name.clone(),
            what,
        }),
        Host::V4(_) | Host::V6(_) => None,
    }
}

/// A redirect that could not be followed for want of a usable `Location`.
fn bad_redirect(from: FetchUrl, location: String, reason: &str) -> Fetched {
    Fetched::BadRedirect {
        from,
        location,
        reason: reason.to_string(),
    }
}

/// One direct hop's failure as the outcome the model sees (webfetch.md §3.3): [`hop_failure`] with
/// no proxy.
fn direct_failure(error: HopError, url: &FetchUrl, after: Duration) -> Fetched {
    hop_failure(error, url, after, None)
}

/// One hop's failure as the outcome the model sees (webfetch.md §3.3). `after` is the call's whole
/// budget, which is what a timeout reports. `via` is the proxy the hop went through, displayed as
/// `host:port (source)`: `None` on a direct hop, and on a proxied one **every failure that can
/// name the proxy does** (Global Constraint 25: never its credentials). Every `HopError` has an
/// arm and there is no wildcard (Global Constraint 9).
///
/// - `Blocked` is `proxied` when the hop went through a proxy **and** its target is a name: that is
///   the local-answer check of §5.8, and `address` is what this machine answered for the name. A
///   literal target meets the guard exactly as on a direct hop, and its refusal reads that way.
/// - `Dns` on a proxied hop is the *proxy's* host failing to resolve (the target is never resolved
///   for connecting), so it is a connect failure naming the proxy.
/// - `ProxyRefused` cannot arise on a direct hop, because no proxy is configured on one. It is
///   still reported there, as a protocol failure, rather than lost.
fn hop_failure(error: HopError, url: &FetchUrl, after: Duration, via: Option<&str>) -> Fetched {
    let via_owned = || via.map(str::to_string);
    match error {
        HopError::Dns { detail } => match via {
            None => Fetched::Dns {
                host: url.host_key(),
                detail,
            },
            Some(proxy) => Fetched::Connect {
                detail: format!("could not resolve the proxy's host: {detail}"),
                via: Some(proxy.to_string()),
            },
        },
        HopError::Blocked {
            address,
            range,
            what,
        } => Fetched::Blocked {
            host: url.host_key(),
            address,
            range,
            what,
            proxied: via.is_some() && matches!(url.host(), Host::Name(_)),
        },
        HopError::Connect { detail } => Fetched::Connect {
            detail,
            via: via_owned(),
        },
        HopError::ProxyRefused { detail } => match via {
            Some(proxy) => Fetched::ProxyRefused {
                via: proxy.to_string(),
                detail,
            },
            None => Fetched::Protocol {
                detail: format!("a proxy refused the tunnel on a hop with no proxy: {detail}"),
                via: None,
            },
        },
        HopError::Tls { detail } => Fetched::Tls {
            detail,
            via: via_owned(),
        },
        HopError::Timeout => Fetched::Timeout {
            after,
            via: via_owned(),
        },
        HopError::Protocol { detail } => Fetched::Protocol {
            detail,
            via: via_owned(),
        },
    }
}

// ---- the content gate (webfetch.md §3.4) --------------------------------------------------------

/// What §3.4's table does with a response's type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Treatment {
    /// Decoded, then converted to markdown (§8).
    Html,
    /// Decoded and returned as text.
    Text,
    /// No type was declared: the body decides.
    Sniff,
}

/// The `application/*` types that are text, besides every `application/*+json` and
/// `application/*+xml`: §3.4's row, verbatim.
const TEXT_APPLICATION_TYPES: [&str; 7] = [
    "application/json",
    "application/xml",
    "application/javascript",
    "application/ecmascript",
    "application/yaml",
    "application/x-yaml",
    "application/toml",
];

/// RFC 9110 §8.3: the type to assume for a body whose response named none and whose bytes are
/// binary.
const OCTET_STREAM: &str = "application/octet-stream";

/// A `Content-Type` header, read: the essence and the `charset` parameter.
#[derive(Debug, Default, PartialEq, Eq)]
struct ContentType {
    /// `type/subtype`, trimmed and lowercased, without parameters. Empty when the response had no
    /// `Content-Type`, or one with no type in it.
    essence: String,
    /// The first `charset` parameter as written, unquoted; `None` when absent or empty.
    charset: Option<String>,
}

/// Reads a `Content-Type` value. Total: whatever the server sent, it yields an essence (possibly
/// empty) and at most one charset. A quoted parameter value is read whole, so a `;` inside quotes
/// does not end it.
fn parse_content_type(value: &str) -> ContentType {
    let (essence, parameters) = value.split_once(';').unwrap_or((value, ""));
    ContentType {
        essence: essence.trim().to_ascii_lowercase(),
        charset: charset_parameter(parameters),
    }
}

/// The value of the first `charset` parameter in `parameters`, the text after a `Content-Type`'s
/// first `;`. Every iteration consumes at least one byte, so no input loops.
fn charset_parameter(parameters: &str) -> Option<String> {
    let mut rest = parameters;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ';']);
        if rest.is_empty() {
            return None;
        }
        let name_end = rest.find(['=', ';']).unwrap_or(rest.len());
        let name = rest[..name_end].trim();
        if rest[name_end..].starts_with('=') {
            let (value, after) = parameter_value(&rest[name_end + 1..]);
            if name.eq_ignore_ascii_case("charset") {
                let value = value.trim();
                return (!value.is_empty()).then(|| value.to_string());
            }
            rest = after;
        } else {
            // A name with no value: skip to the next parameter.
            rest = &rest[name_end..];
        }
    }
}

/// One parameter value from the start of `input`, and what follows it. A quoted string is read to
/// its closing quote, honouring `\` escapes (RFC 9110 §5.6.4); a token ends at the next `;`.
fn parameter_value(input: &str) -> (String, &str) {
    let input = input.trim_start_matches([' ', '\t']);
    let Some(quoted) = input.strip_prefix('"') else {
        let end = input.find(';').unwrap_or(input.len());
        return (input[..end].trim_end().to_string(), &input[end..]);
    };
    let mut value = String::new();
    let mut chars = quoted.char_indices();
    while let Some((index, c)) = chars.next() {
        match c {
            '"' => return (value, &quoted[index + 1..]),
            '\\' => {
                if let Some((_, escaped)) = chars.next() {
                    value.push(escaped);
                }
            }
            other => value.push(other),
        }
    }
    // Never closed: the rest of the header is the value.
    (value, "")
}

/// §3.4's type table: `None` is "refused before the body is read".
///
/// `text/html` and `application/xhtml+xml` are converted; any other `text/*`, the
/// [`TEXT_APPLICATION_TYPES`] and any `application/*+json` or `application/*+xml` are text;
/// everything else (`image/*`, `audio/*`, `video/*`, `font/*`, `application/pdf`,
/// `application/octet-stream`, `application/zip`, and `image/svg+xml`, which is not an
/// `application/*` type) is refused. `essence` is lowercase and never empty.
fn classify_type(essence: &str) -> Option<Treatment> {
    if essence == "text/html" || essence == "application/xhtml+xml" {
        return Some(Treatment::Html);
    }
    let is_text = essence.starts_with("text/")
        || TEXT_APPLICATION_TYPES.contains(&essence)
        || is_json_or_xml_suffixed(essence);
    is_text.then_some(Treatment::Text)
}

/// Whether `essence` is `application/<something>+json` or `application/<something>+xml`: the
/// structured-syntax suffixes of RFC 6839 that §3.4 reads as text. `image/svg+xml` is not one.
fn is_json_or_xml_suffixed(essence: &str) -> bool {
    essence.strip_prefix("application/").is_some_and(|subtype| {
        subtype
            .strip_suffix("+json")
            .or_else(|| subtype.strip_suffix("+xml"))
            .is_some_and(|stem| !stem.is_empty())
    })
}

/// The two ways a body is decoded (webfetch.md §3.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Charset {
    /// UTF-8, with invalid sequences replaced by U+FFFD. Also what a missing charset means.
    Utf8,
    /// Windows-1252, through [`WINDOWS_1252_C1`]. The WHATWG encoding standard maps the ISO-8859-1
    /// label here too.
    Windows1252,
}

/// The charset a response declared, or the label as written when webfetch does not decode it.
/// Labels compare without regard to case. `utf-8`, `utf8`, `us-ascii` and `ascii` are UTF-8;
/// `iso-8859-1`, `latin1`, `windows-1252` and `cp1252` are Windows-1252 (§3.4); any other label
/// is refused, never decoded lossily: lossy UTF-8 over Shift_JIS is a context full of garbage.
fn charset_of(label: Option<&str>) -> Result<Charset, String> {
    const UTF8_LABELS: [&str; 4] = ["utf-8", "utf8", "us-ascii", "ascii"];
    const WINDOWS_1252_LABELS: [&str; 4] = ["iso-8859-1", "latin1", "windows-1252", "cp1252"];
    let Some(label) = label else {
        return Ok(Charset::Utf8);
    };
    if UTF8_LABELS
        .iter()
        .any(|known| label.eq_ignore_ascii_case(known))
    {
        Ok(Charset::Utf8)
    } else if WINDOWS_1252_LABELS
        .iter()
        .any(|known| label.eq_ignore_ascii_case(known))
    {
        Ok(Charset::Windows1252)
    } else {
        Err(label.to_string())
    }
}

/// Windows-1252's bytes `0x80..=0x9F`, the 32 entries (webfetch.md §3.4). Every other byte is the
/// code point of the same value, which is what makes the rest Latin-1.
///
/// Source: the WHATWG Encoding Standard's `windows-1252` index (`index-windows-1252.txt`,
/// pointers 128 to 159). The five bytes Microsoft left undefined (`0x81`, `0x8D`, `0x8F`, `0x90`,
/// `0x9D`) map to the C1 control of the same value, as the standard has it; they are removed with
/// every other control character afterwards.
const WINDOWS_1252_C1: [char; 32] = [
    '\u{20AC}', '\u{0081}', '\u{201A}', '\u{0192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}',
    '\u{02C6}', '\u{2030}', '\u{0160}', '\u{2039}', '\u{0152}', '\u{008D}', '\u{017D}', '\u{008F}',
    '\u{0090}', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}',
    '\u{02DC}', '\u{2122}', '\u{0161}', '\u{203A}', '\u{0153}', '\u{009D}', '\u{017E}', '\u{0178}',
];

/// A UTF-8 byte order mark.
const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// One Windows-1252 byte as a character.
fn windows_1252(byte: u8) -> char {
    match byte {
        0x80..=0x9F => WINDOWS_1252_C1[usize::from(byte - 0x80)],
        other => char::from(other),
    }
}

/// `bytes` as text. A leading UTF-8 byte order mark is dropped first, whatever the charset: it is
/// not part of the page, and read as Windows-1252 it would print as `ï»¿`.
fn decode(bytes: &[u8], charset: Charset) -> String {
    let bytes = bytes.strip_prefix(&UTF8_BOM).unwrap_or(bytes);
    match charset {
        Charset::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
        Charset::Windows1252 => bytes.iter().copied().map(windows_1252).collect(),
    }
}

/// Whether an untyped body is HTML (§3.4): after a byte order mark and whitespace, it starts with
/// `<!doctype html` or `<html`, in any letter case.
fn looks_like_html(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(&UTF8_BOM).unwrap_or(bytes);
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let head = &bytes[start..];
    [&b"<!doctype html"[..], &b"<html"[..]]
        .iter()
        .any(|prefix| {
            head.len() >= prefix.len() && head[..prefix.len()].eq_ignore_ascii_case(prefix)
        })
}

/// Plain text with its control characters removed (webfetch.md §3.4): C0 and C1 go, except the tab
/// and the newline, and `\r\n` and a lone `\r` become `\n`. A page cannot put a terminal escape
/// sequence into the transcript.
fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                // `\r\n` is one line break: the `\n` that follows writes it.
                if chars.peek() != Some(&'\n') {
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// What a link prints: `href` resolved against the page's final URL by the one parser, or `None`
/// for text only. A `mailto:`, `javascript:` or `data:` target is a parser refusal, and one longer
/// than `MAX_LINK_URL_BYTES` is dropped. The converter checks the scheme and the length again, so
/// this is the first line and not the only one.
fn link_target(base: &FetchUrl, href: &str) -> Option<String> {
    let target = base.join(href).ok()?.as_string();
    (target.len() <= MAX_LINK_URL_BYTES).then_some(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{ProxyEndpoint, SchemeProxy};
    use crate::testserver::{
        ConnectReply, Framing, Reply, TestProxy, TestServer, tls12_server_flight,
    };
    use std::net::{Ipv4Addr, TcpListener};
    use std::sync::{Mutex, PoisonError};

    /// A budget no loopback test meets by accident.
    const AMPLE: Duration = Duration::from_secs(20);

    /// How much text a test asks for unless it is about the text cap: the tool's own maximum.
    const TEXT: usize = 40_000;

    /// How long past its budget a call may run before its deadline counts as broken.
    const SLACK: Duration = Duration::from_secs(3);

    fn loopback() -> IpAddr {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }

    fn ip(text: &str) -> IpAddr {
        text.parse()
            .unwrap_or_else(|error| panic!("{text:?} is not an address: {error}"))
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

    /// A server with one route, and a fetcher that resolves `a.test` to it.
    fn one_route(reply: Reply) -> (TestServer, Fetcher) {
        let server = TestServer::start(vec![("/p", reply)]);
        let fetcher = fetcher(&server, &["a.test"]);
        (server, fetcher)
    }

    /// `/p` of a one-route server, fetched with the tool's own text cap.
    fn get(reply: Reply) -> Fetched {
        let (server, fetcher) = one_route(reply);
        fetcher.fetch(&server.url("a.test", "/p"), TEXT)
    }

    /// The text of a page, asserting it is one.
    fn page_text(outcome: &Fetched) -> &str {
        let Fetched::Page { text, .. } = outcome else {
            panic!("expected a page, got {outcome:?}");
        };
        text
    }

    /// What the guard says about `address`, as `Blocked` reports it.
    fn refusal_of(address: &str) -> (IpAddr, &'static str, &'static str) {
        let address = ip(address);
        match guard::classify(address) {
            guard::Verdict::Refused { range, what, .. } => (address, range, what),
            guard::Verdict::Public => panic!("{address} should be refused"),
        }
    }

    // ---- redirects (webfetch.md §4) ---------------------------------------------------------

    /// An `http` -> `https`-shaped same-host chain of two, on the test server's one port (inside
    /// one scope): both followed, each hop resolved again, and the answer reports the URL asked
    /// for and the URL that answered.
    #[test]
    fn a_same_host_redirect_chain_of_two_is_followed_and_both_urls_are_reported() {
        let server = TestServer::start_with(|addr| {
            vec![
                ("/one".to_string(), Reply::redirect(301, "/two")),
                (
                    "/two".to_string(),
                    Reply::redirect(302, &format!("http://a.test:{}/three", addr.port())),
                ),
                (
                    "/three".to_string(),
                    Reply::text(200, "text/plain", "arrived"),
                ),
            ]
        });
        let fetcher = fetcher(&server, &["a.test"]);
        let asked = server.url("a.test", "/one");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Page {
                requested: asked,
                url: server.url("a.test", "/three"),
                status: 200,
                content_type: "text/plain".to_string(),
                converted: false,
                received_bytes: 7,
                text: "arrived".to_string(),
                truncated: false,
            }
        );
        let targets: Vec<String> = server
            .requests()
            .iter()
            .map(|request| request.target.clone())
            .collect();
        assert_eq!(targets, ["/one", "/two", "/three"]);
        assert_eq!(
            fetcher.resolver.lookups(),
            ["a.test", "a.test", "a.test"],
            "every hop resolves its host again"
        );
        assert_eq!(
            server.connections().len(),
            3,
            "a fresh agent, so a fresh connection, for every hop"
        );
    }

    #[test]
    fn a_followed_redirect_changes_the_base_of_the_links_and_requested_stays_the_url_asked_for() {
        let server = TestServer::start(vec![
            ("/a", Reply::redirect(301, "/dir/b")),
            (
                "/dir/b",
                Reply::text(
                    200,
                    "text/html",
                    "<p><a href=\"c\">rel</a> <a href=\"/abs?x=1\">abs</a></p>",
                ),
            ),
        ]);
        let fetcher = fetcher(&server, &["a.test"]);
        let port = server.addr().port();

        let outcome = fetcher.fetch(&server.url("a.test", "/a"), TEXT);

        let Fetched::Page {
            requested,
            url,
            text,
            converted,
            ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert_eq!(*requested, server.url("a.test", "/a"));
        assert_eq!(*url, server.url("a.test", "/dir/b"));
        assert!(*converted);
        assert_eq!(
            text,
            &format!("[rel](http://a.test:{port}/dir/c) [abs](http://a.test:{port}/abs?x=1)"),
            "links resolve against the final URL"
        );
    }

    /// Every one of the five redirect statuses to another host is returned and never requested:
    /// the target is parsed, normalized, and nothing is looked up or sent for it.
    #[test]
    fn a_cross_host_redirect_is_returned_not_followed_and_never_requested() {
        let statuses = [301u16, 302, 303, 307, 308];
        let server = TestServer::start_with(|addr| {
            statuses
                .iter()
                .map(|status| {
                    (
                        format!("/r{status}"),
                        Reply::redirect(*status, &format!("http://b.test:{}/new", addr.port())),
                    )
                })
                .collect()
        });
        let fetcher = fetcher(&server, &["a.test", "b.test"]);
        let port = server.addr().port();

        for status in statuses {
            let asked = server.url("a.test", &format!("/r{status}"));

            let outcome = fetcher.fetch(&asked, TEXT);

            assert_eq!(
                outcome,
                Fetched::Redirected {
                    from: asked,
                    to: server.url("b.test", "/new"),
                    status,
                },
                "{status}"
            );
        }
        let requests = server.requests();
        assert_eq!(requests.len(), statuses.len(), "one request per fetch");
        let hosts: Vec<_> = requests
            .iter()
            .map(|request| request.header("host").unwrap_or_default().to_string())
            .collect();
        assert!(
            hosts.iter().all(|host| host == &format!("a.test:{port}")),
            "no request was made for b.test: {hosts:?}"
        );
        assert!(
            fetcher
                .resolver
                .lookups()
                .iter()
                .all(|name| name == "a.test"),
            "b.test was never looked up: {:?}",
            fetcher.resolver.lookups()
        );
    }

    #[test]
    fn a_redirect_to_a_private_literal_is_returned_and_nothing_is_requested_of_it() {
        let server =
            TestServer::start(vec![("/go", Reply::redirect(302, "http://10.0.0.1/admin"))]);
        let fetcher = fetcher(&server, &["a.test"]);
        let asked = server.url("a.test", "/go");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Redirected {
                from: asked,
                to: crate::url::parse("http://10.0.0.1/admin").expect("a URL"),
                status: 302,
            }
        );
        assert_eq!(server.requests().len(), 1);
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// webfetch-plan.md Task 6, "six redirects": five are followed, the sixth is not, and no
    /// seventh request is made.
    #[test]
    fn six_redirects_are_too_many_and_no_seventh_request_is_made() {
        let hops = MAX_REDIRECTS as usize + 1;
        let server = TestServer::start_with(|_| {
            (0..hops)
                .map(|n| {
                    (
                        format!("/r{n}"),
                        Reply::redirect(302, &format!("/r{}", n + 1)),
                    )
                })
                .collect()
        });
        let fetcher = fetcher(&server, &["a.test"]);

        let outcome = fetcher.fetch(&server.url("a.test", "/r0"), TEXT);

        assert_eq!(
            outcome,
            Fetched::TooManyRedirects {
                last: server.url("a.test", &format!("/r{}", hops - 1)),
            },
            "the last URL requested, whose redirect was the sixth"
        );
        assert_eq!(
            server.requests().len(),
            hops,
            "the first request and five followed hops, and nothing past them"
        );
    }

    #[test]
    fn five_redirects_are_followed_and_the_page_at_the_end_is_returned() {
        let hops = MAX_REDIRECTS as usize;
        let server = TestServer::start_with(|_| {
            let mut routes: Vec<(String, Reply)> = (0..hops)
                .map(|n| {
                    (
                        format!("/r{n}"),
                        Reply::redirect(302, &format!("/r{}", n + 1)),
                    )
                })
                .collect();
            routes.push((
                format!("/r{hops}"),
                Reply::text(200, "text/plain", "the end"),
            ));
            routes
        });
        let fetcher = fetcher(&server, &["a.test"]);

        let outcome = fetcher.fetch(&server.url("a.test", "/r0"), TEXT);

        assert_eq!(page_text(&outcome), "the end");
        assert_eq!(server.requests().len(), hops + 1);
    }

    /// Every way a `Location` can be unusable is a `BadRedirect` and nothing is followed.
    #[test]
    fn a_location_that_cannot_be_used_is_a_bad_redirect() {
        use crate::url::UrlRefusal;
        let cases: [(&str, &str, String); 5] = [
            (
                "file:///etc/passwd",
                "file:///etc/passwd",
                UrlRefusal::Scheme.to_string(),
            ),
            (
                "http://user:secret@a.test/x",
                "http://user:secret@a.test/x",
                UrlRefusal::Credentials.to_string(),
            ),
            (
                "javascript:alert(1)",
                "javascript:alert(1)",
                UrlRefusal::Scheme.to_string(),
            ),
            (
                "http://0x7f000001/",
                "http://0x7f000001/",
                UrlRefusal::AmbiguousNumericHost.to_string(),
            ),
            (
                "ftp://a.test/file",
                "ftp://a.test/file",
                UrlRefusal::Scheme.to_string(),
            ),
        ];
        let server = TestServer::start_with(|_| {
            cases
                .iter()
                .enumerate()
                .map(|(n, (location, _, _))| (format!("/bad{n}"), Reply::redirect(302, location)))
                .collect()
        });
        let fetcher = fetcher(&server, &["a.test"]);

        for (n, (_, location, reason)) in cases.iter().enumerate() {
            let asked = server.url("a.test", &format!("/bad{n}"));

            let outcome = fetcher.fetch(&asked, TEXT);

            assert_eq!(
                outcome,
                Fetched::BadRedirect {
                    from: asked,
                    location: (*location).to_string(),
                    reason: reason.clone(),
                },
                "{location}"
            );
        }
        assert_eq!(
            server.requests().len(),
            cases.len(),
            "no bad redirect was followed"
        );
    }

    #[test]
    fn a_redirect_with_no_location_or_an_empty_one_is_a_bad_redirect() {
        let server = TestServer::start(vec![
            ("/none", Reply::new(302)),
            ("/empty", Reply::redirect(302, "")),
        ]);
        let fetcher = fetcher(&server, &["a.test"]);

        let none = fetcher.fetch(&server.url("a.test", "/none"), TEXT);
        let empty = fetcher.fetch(&server.url("a.test", "/empty"), TEXT);

        assert_eq!(
            none,
            Fetched::BadRedirect {
                from: server.url("a.test", "/none"),
                location: String::new(),
                reason: "the redirect has no Location header".to_string(),
            }
        );
        assert_eq!(
            empty,
            Fetched::BadRedirect {
                from: server.url("a.test", "/empty"),
                location: String::new(),
                reason: "the redirect's Location header is empty".to_string(),
            }
        );
        assert_eq!(server.requests().len(), 2, "nothing was followed");
    }

    /// R4: a same-host redirect to another port is not followed, and the listener on that port
    /// accepts nothing.
    #[test]
    fn a_same_host_redirect_to_another_port_is_returned_and_that_listener_sees_nothing() {
        let other = TestServer::start(vec![("/landed", Reply::text(200, "text/plain", "never"))]);
        let origin = TestServer::start_with(|_| {
            vec![(
                "/go".to_string(),
                Reply::redirect(
                    302,
                    &format!("http://a.test:{}/landed", other.addr().port()),
                ),
            )]
        });
        let fetcher = fetcher(&origin, &["a.test"]);
        let asked = origin.url("a.test", "/go");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Redirected {
                from: asked,
                to: other.url("a.test", "/landed"),
                status: 302,
            }
        );
        assert!(
            other.connections().is_empty(),
            "the second listener accepted a connection"
        );
        assert!(other.requests().is_empty());
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// DNS rebinding between hops (R4): the table lists `a.test` twice, the test server's
    /// `127.0.0.1` first and `127.0.0.2` second. The second hop meets a loopback address the
    /// allowance does not admit, and the real classifier refuses it.
    #[test]
    fn a_second_lookup_that_answers_loopback_is_refused_between_hops() {
        let server = TestServer::start(vec![
            ("/start", Reply::redirect(302, "/next")),
            ("/next", Reply::text(200, "text/plain", "reached")),
        ]);
        let fetcher = Fetcher::for_tests(
            vec![
                ("a.test".to_string(), vec![loopback()]),
                ("a.test".to_string(), vec![ip("127.0.0.2")]),
            ],
            server.addr(),
            AMPLE,
        );

        let outcome = fetcher.fetch(&server.url("a.test", "/start"), TEXT);

        let (address, range, what) = refusal_of("127.0.0.2");
        assert_eq!(
            outcome,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        let targets: Vec<String> = server
            .requests()
            .iter()
            .map(|request| request.target.clone())
            .collect();
        assert_eq!(targets, ["/start"], "the second hop sent nothing");
        assert_eq!(fetcher.resolver.lookups(), ["a.test", "a.test"]);
    }

    // ---- the name rules (webfetch.md §5.9, R3) -----------------------------------------------

    /// Every rule of §5.9 on a direct hop: refused with the rule's `what`, no lookup recorded and
    /// no connection. Each name is in the table with the test server's address, and the port is
    /// the one the allowance admits, so without the rule each fetch would succeed.
    #[test]
    fn every_name_rule_refuses_on_a_direct_hop_with_no_lookup_and_no_connection() {
        const METADATA: &str = "a cloud metadata name";
        const LOOPBACK: &str = "a loopback name";
        const LOCAL: &str = "a local-network name";
        const SINGLE: &str = "a single-label name";
        // (as the model wrote it, as the parser normalizes it, what the rule calls it)
        let cases = [
            ("localhost", "localhost", LOOPBACK),
            ("LOCALHOST", "localhost", LOOPBACK),
            ("localhost.", "localhost", LOOPBACK),
            ("foo.localhost", "foo.localhost", LOOPBACK),
            ("localhost.localdomain", "localhost.localdomain", LOOPBACK),
            ("printer.local", "printer.local", LOCAL),
            ("nas.lan", "nas.lan", LOCAL),
            ("db.internal", "db.internal", LOCAL),
            ("router.home.arpa", "router.home.arpa", LOCAL),
            ("host.localdomain", "host.localdomain", LOCAL),
            (
                "metadata.google.internal",
                "metadata.google.internal",
                METADATA,
            ),
            (
                "metadata.google.internal.",
                "metadata.google.internal",
                METADATA,
            ),
            ("METADATA.GOOG", "metadata.goog", METADATA),
            ("intranet", "intranet", SINGLE),
            ("router", "router", SINGLE),
        ];
        let server = TestServer::start(vec![("/", Reply::text(200, "text/plain", "reached"))]);
        let normalized: Vec<&str> = cases.iter().map(|(_, host, _)| *host).collect();
        let mut hosts = normalized.clone();
        hosts.push("a.test");
        let fetcher = fetcher(&server, &hosts);

        for (written, host, what) in cases {
            let outcome = fetcher.fetch(&server.url(written, "/"), TEXT);

            assert_eq!(
                outcome,
                Fetched::NameRefused {
                    host: host.to_string(),
                    what,
                },
                "{written}"
            );
        }

        assert!(
            fetcher.resolver.lookups().is_empty(),
            "a refused name is never looked up: {:?}",
            fetcher.resolver.lookups()
        );
        assert!(
            server.connections().is_empty(),
            "a refused name is never connected to"
        );
        // The control: a public-shaped name in the same table, on the same server, is fetched.
        let control = fetcher.fetch(&server.url("a.test", "/"), TEXT);
        assert_eq!(page_text(&control), "reached");
    }

    // ---- the content gate (webfetch.md §3.4) -------------------------------------------------

    /// An `image/png` is refused from the headers and the body is never read: an 8 MB body, larger
    /// than the socket buffers, is left as an unfinished write on the server.
    #[test]
    fn a_binary_type_is_refused_from_the_headers_and_the_body_is_never_read() {
        let size = 8_000_000usize;
        let (server, fetcher) = one_route(Reply::text(200, "image/png", vec![0u8; size]));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::Binary {
                content_type: "image/png".to_string()
            }
        );
        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].cut_short, "the write must not have finished");
        assert!(connections[0].bytes_written < size as u64);
    }

    #[test]
    fn a_refused_type_is_reported_by_its_essence_without_its_parameters() {
        let outcome = get(Reply::text(
            200,
            "Application/PDF; name=\"a.pdf\"",
            "%PDF-1.7",
        ));

        assert_eq!(
            outcome,
            Fetched::Binary {
                content_type: "application/pdf".to_string()
            }
        );
    }

    /// A declared `Content-Length` over the cap is refused from the header: a 6 MB body is left
    /// unread.
    #[test]
    fn a_declared_length_over_the_cap_is_refused_and_the_body_is_never_read() {
        let size = 6_000_000usize;
        let (server, fetcher) = one_route(Reply::text(200, "text/plain", vec![b'x'; size]));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::TooLarge {
                declared: 6_000_000
            }
        );
        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].cut_short, "the write must not have finished");
        assert!(connections[0].bytes_written < size as u64);
    }

    /// The limit is `>`: a declared length of exactly the cap is read, one byte more is refused.
    #[test]
    fn a_declared_length_of_exactly_the_cap_is_read_and_one_more_byte_is_refused() {
        let cap = MAX_BODY_BYTES;
        let server = TestServer::start(vec![
            ("/exact", Reply::text(200, "text/plain", vec![b'e'; cap])),
            (
                "/over",
                Reply::new(200)
                    .header("Content-Type", "text/plain")
                    .declare_length(cap as u64 + 1)
                    .piece("short"),
            ),
        ]);
        let fetcher = fetcher(&server, &["a.test"]);

        let exact = fetcher.fetch(&server.url("a.test", "/exact"), cap * 2);
        let over = fetcher.fetch(&server.url("a.test", "/over"), TEXT);

        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &exact
        else {
            panic!("expected a page, got a different outcome");
        };
        assert_eq!(*received_bytes, cap as u64);
        assert_eq!(text.len(), cap);
        assert!(!*truncated, "the whole body fit the cap");
        assert_eq!(
            over,
            Fetched::TooLarge {
                declared: cap as u64 + 1
            }
        );
    }

    /// An undeclared body over the cap is `Ok`, cut at the cap, and says so. The text budget is
    /// larger than the body here, so the flag can only come from the body cap.
    #[test]
    fn an_undeclared_body_over_the_cap_is_cut_at_the_cap_and_flagged() {
        let (server, fetcher) = one_route(
            Reply::text(200, "text/plain", vec![b'x'; 6_000_000]).framing(Framing::CloseDelimited),
        );

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 10_000_000);

        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &outcome
        else {
            panic!("expected a page, got a different outcome");
        };
        assert_eq!(*received_bytes, MAX_BODY_BYTES as u64);
        assert_eq!(text.len(), MAX_BODY_BYTES);
        assert!(*truncated);
    }

    #[test]
    fn a_nul_in_a_text_body_makes_it_binary() {
        let declared = get(Reply::text(200, "text/plain", b"hello\0world".to_vec()));
        let untyped = get(Reply::new(200).piece(b"PK\x03\x04\0\0".to_vec()));

        assert_eq!(
            declared,
            Fetched::Binary {
                content_type: "text/plain".to_string()
            }
        );
        assert_eq!(
            untyped,
            Fetched::Binary {
                content_type: OCTET_STREAM.to_string()
            },
            "a response with no type and a binary body is octet-stream, RFC 9110 section 8.3"
        );
    }

    /// The sniff covers the first `BINARY_SNIFF_BYTES` bytes and no more: a NUL at the last byte
    /// inside the window is binary, one just past it is removed like any other control character.
    #[test]
    fn the_nul_sniff_window_is_the_first_eight_thousand_bytes() {
        let mut inside = vec![b'a'; BINARY_SNIFF_BYTES + 100];
        inside[BINARY_SNIFF_BYTES - 1] = 0;
        let mut outside = vec![b'a'; BINARY_SNIFF_BYTES + 100];
        outside[BINARY_SNIFF_BYTES] = 0;

        let inside = get(Reply::text(200, "text/plain", inside));
        let outside = get(Reply::text(200, "text/plain", outside));

        assert!(matches!(inside, Fetched::Binary { .. }), "{inside:?}");
        assert_eq!(
            page_text(&outside).len(),
            BINARY_SNIFF_BYTES + 99,
            "a NUL past the window is a page, minus the NUL"
        );
    }

    #[test]
    fn windows_1252_text_decodes_to_curly_quotes() {
        let outcome = get(Reply::text(
            200,
            "text/plain; charset=windows-1252",
            vec![0x93, b'h', b'i', 0x94, b' ', 0x80, b'5'],
        ));

        assert_eq!(page_text(&outcome), "\u{201C}hi\u{201D} \u{20AC}5");
    }

    #[test]
    fn the_latin_1_labels_decode_as_windows_1252_and_html_is_decoded_before_it_is_converted() {
        for label in [
            "iso-8859-1",
            "ISO-8859-1",
            "latin1",
            "cp1252",
            "\"windows-1252\"",
        ] {
            let outcome = get(Reply::text(
                200,
                &format!("text/html; charset={label}"),
                b"<p>caf\xE9 \x93q\x94</p>".to_vec(),
            ));

            assert_eq!(
                page_text(&outcome),
                "caf\u{e9} \u{201C}q\u{201D}",
                "{label}"
            );
        }
    }

    #[test]
    fn utf_8_and_ascii_labels_decode_as_utf_8_with_invalid_bytes_replaced() {
        for label in ["utf-8", "UTF-8", "utf8", "us-ascii", "ASCII"] {
            let outcome = get(Reply::text(
                200,
                &format!("text/plain; charset={label}"),
                b"caf\xC3\xA9 \xFF end".to_vec(),
            ));

            assert_eq!(page_text(&outcome), "caf\u{e9} \u{FFFD} end", "{label}");
        }
    }

    #[test]
    fn shift_jis_is_refused_as_an_unsupported_charset() {
        let outcome = get(Reply::text(
            200,
            "text/html; charset=shift_jis",
            vec![0x82, 0xA0, 0x82, 0xA2],
        ));

        assert_eq!(
            outcome,
            Fetched::UnsupportedCharset {
                charset: "shift_jis".to_string()
            }
        );
    }

    /// A charset is a header, so it is refused before the body is read. The head declares 1,000
    /// bytes and the body then stalls for 30 s: a call that read it first would run into its
    /// budget (a `Timeout`), and this one answers at once.
    #[test]
    fn a_refused_charset_is_decided_from_the_headers_before_the_body_arrives() {
        let server = TestServer::start(vec![(
            "/p",
            Reply::new(200)
                .header("Content-Type", "text/html; charset=shift_jis")
                .declare_length(1_000)
                .pause(Duration::from_secs(30))
                .piece(vec![0x82u8; 1_000]),
        )]);
        let fetcher = fetcher_within(&server, &["a.test"], Duration::from_secs(5));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::UnsupportedCharset {
                charset: "shift_jis".to_string()
            },
            "a `Timeout` here means the body was awaited before the charset was checked"
        );
    }

    /// A UTF-16 page is full of NULs, and reported as what it declares, not as "binary".
    #[test]
    fn a_utf_16_page_is_an_unsupported_charset_not_a_binary_one() {
        let outcome = get(Reply::text(
            200,
            "text/html; charset=\"UTF-16LE\"",
            b"<\0h\0t\0m\0l\0>\0".to_vec(),
        ));

        assert_eq!(
            outcome,
            Fetched::UnsupportedCharset {
                charset: "UTF-16LE".to_string()
            }
        );
    }

    #[test]
    fn a_leading_byte_order_mark_is_removed_from_text_and_from_html() {
        let bom = [0xEF, 0xBB, 0xBF];
        let text = get(Reply::text(
            200,
            "text/plain; charset=utf-8",
            [&bom[..], b"hello"].concat(),
        ));
        let html = get(Reply::text(
            200,
            "text/html",
            [&bom[..], b"<p>hello</p>"].concat(),
        ));
        let untyped = get(Reply::new(200).piece([&bom[..], b"  <!DOCTYPE html><p>x</p>"].concat()));

        assert_eq!(page_text(&text), "hello");
        assert_eq!(page_text(&html), "hello");
        assert!(
            matches!(
                &untyped,
                Fetched::Page {
                    converted: true,
                    ..
                }
            ),
            "a BOM and whitespace come before the sniffed doctype: {untyped:?}"
        );
    }

    // ---- text, HTML and the cap --------------------------------------------------------------

    #[test]
    fn hidden_html_is_dropped_and_its_text_never_reaches_the_page() {
        let outcome = get(Reply::text(
            200,
            "text/html; charset=utf-8",
            "<html><head><title>T</title><style>SENTINEL-0</style></head><body>\
             <div hidden>SENTINEL-1</div>\
             <div style=\"display: none\">SENTINEL-2</div>\
             <p aria-hidden=\"true\">SENTINEL-3</p>\
             <script>SENTINEL-4</script>\
             <p>visible text</p></body></html>",
        ));

        let Fetched::Page {
            text,
            converted,
            content_type,
            ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert!(!text.contains("SENTINEL"), "{text}");
        assert!(text.contains("visible text"), "{text}");
        assert!(*converted);
        assert_eq!(content_type, "text/html");
    }

    #[test]
    fn a_script_only_page_is_a_page_with_empty_text() {
        let outcome = get(Reply::text(
            200,
            "text/html",
            "<html><body><script>app()</script></body></html>",
        ));

        assert!(
            matches!(
                &outcome,
                Fetched::Page { text, converted: true, truncated: false, .. } if text.is_empty()
            ),
            "{outcome:?}"
        );
    }

    /// A 404 with an HTML body is a `Status` whose text went through the converter, hidden
    /// elements and all.
    #[test]
    fn a_404_with_an_html_body_is_a_status_with_converted_text() {
        let (server, fetcher) = one_route(Reply::text(
            404,
            "text/html; charset=utf-8",
            "<html><body><h1>Gone</h1><p>No such page.</p><script>x()</script></body></html>",
        ));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::Status {
                url: server.url("a.test", "/p"),
                status: 404,
                reason: "Not Found".to_string(),
                text: "# Gone\n\nNo such page.".to_string(),
                truncated: false,
            }
        );
    }

    #[test]
    fn an_unscripted_path_is_a_404_status_and_a_3xx_that_is_no_redirect_is_a_status_too() {
        let server = TestServer::start(vec![
            ("/multiple", Reply::text(300, "text/plain", "pick one")),
            ("/same", Reply::new(304)),
        ]);
        let fetcher = fetcher(&server, &["a.test"]);

        let missing = fetcher.fetch(&server.url("a.test", "/nowhere"), TEXT);
        let multiple = fetcher.fetch(&server.url("a.test", "/multiple"), TEXT);
        let same = fetcher.fetch(&server.url("a.test", "/same"), TEXT);

        assert_eq!(
            missing,
            Fetched::Status {
                url: server.url("a.test", "/nowhere"),
                status: 404,
                reason: "Not Found".to_string(),
                text: "not found".to_string(),
                truncated: false,
            }
        );
        assert_eq!(
            multiple,
            Fetched::Status {
                url: server.url("a.test", "/multiple"),
                status: 300,
                reason: "Multiple Choices".to_string(),
                text: "pick one".to_string(),
                truncated: false,
            }
        );
        assert_eq!(
            same,
            Fetched::Status {
                url: server.url("a.test", "/same"),
                status: 304,
                reason: "Not Modified".to_string(),
                text: String::new(),
                truncated: false,
            }
        );
    }

    #[test]
    fn an_error_status_is_still_gated_by_its_content_type() {
        let outcome = get(Reply::text(500, "application/zip", "PK"));

        assert_eq!(
            outcome,
            Fetched::Binary {
                content_type: "application/zip".to_string()
            }
        );
    }

    #[test]
    fn json_and_other_text_types_come_back_as_they_are() {
        for content_type in [
            "application/json",
            "application/ld+json; charset=utf-8",
            "application/xml",
            "text/xml",
            "text/css",
            "application/javascript",
            "application/yaml",
        ] {
            let outcome = get(Reply::text(200, content_type, "{\"a\": [1, 2]}\n"));

            let Fetched::Page {
                text,
                converted,
                content_type: reported,
                ..
            } = &outcome
            else {
                panic!("{content_type}: expected a page, got {outcome:?}");
            };
            assert_eq!(text, "{\"a\": [1, 2]}\n", "{content_type}");
            assert!(!*converted, "{content_type}");
            assert_eq!(
                reported,
                content_type.split(';').next().unwrap_or_default(),
                "the essence"
            );
        }
    }

    #[test]
    fn a_response_with_no_type_is_sniffed_html_or_text() {
        let html = get(Reply::new(200).piece("\n  <!DocType HTML><p>hi</p>"));
        let tag = get(Reply::new(200).piece("<HTML><body>there</body></HTML>"));
        let text = get(Reply::new(200).piece("just words <b>not markup</b>"));

        assert!(
            matches!(&html, Fetched::Page { text, converted: true, content_type, .. }
                if text == "hi" && content_type == "text/html"),
            "{html:?}"
        );
        assert!(
            matches!(&tag, Fetched::Page { text, converted: true, .. } if text == "there"),
            "{tag:?}"
        );
        assert!(
            matches!(&text, Fetched::Page { text, converted: false, content_type, .. }
                if text == "just words <b>not markup</b>" && content_type == "text/plain"),
            "{text:?}"
        );
    }

    #[test]
    fn an_empty_body_is_a_page_with_no_text() {
        let (server, fetcher) = one_route(Reply::text(200, "text/plain", ""));
        let asked = server.url("a.test", "/p");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Page {
                requested: asked.clone(),
                url: asked,
                status: 200,
                content_type: "text/plain".to_string(),
                converted: false,
                received_bytes: 0,
                text: String::new(),
                truncated: false,
            }
        );
    }

    #[test]
    fn control_characters_are_removed_from_plain_text() {
        let outcome = get(Reply::text(
            200,
            "text/plain",
            "a\r\nb\x1b[31mred\x07\x7f c\rd\te\u{85}f\nend",
        ));

        assert_eq!(page_text(&outcome), "a\nb[31mred c\nd\tef\nend");
    }

    /// webfetch-plan.md Task 6: other text is cut "at a line boundary in the second half of the
    /// budget, else at a character boundary" (jcode's `truncate_output`).
    #[test]
    fn plain_text_is_cut_on_a_line_boundary_in_the_second_half_of_the_budget() {
        let body: String = (1..=30).map(|n| format!("line {n:02}\n")).collect();
        let (server, fetcher) = one_route(Reply::text(200, "text/plain", body));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 100);

        let Fetched::Page {
            text,
            truncated,
            received_bytes,
            ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert!(text.len() <= 100);
        assert!(
            text.ends_with("line 12"),
            "a whole line, no partial one: {text:?}"
        );
        assert!(*truncated);
        assert_eq!(
            *received_bytes, 240,
            "what was received is not what was kept"
        );
    }

    #[test]
    fn plain_text_with_no_line_break_is_cut_on_a_character_boundary() {
        let (server, fetcher) = one_route(Reply::text(200, "text/plain", "é".repeat(100)));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 101);

        let Fetched::Page {
            text, truncated, ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert_eq!(
            text,
            &"é".repeat(50),
            "101 is inside a character: back to 100"
        );
        assert!(*truncated);
    }

    /// The converter makes the line-boundary cut itself and never exceeds its budget, so HTML is
    /// not cut a second time here.
    #[test]
    fn html_is_cut_by_the_converter_to_the_budget_and_flagged() {
        let body: String = (1..=200)
            .map(|n| format!("<p>paragraph number {n}</p>"))
            .collect();
        let (server, fetcher) = one_route(Reply::text(200, "text/html", body));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 120);

        let Fetched::Page {
            text,
            truncated,
            converted,
            ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert!(text.len() <= 120, "{}", text.len());
        assert!(text.starts_with("paragraph number 1"), "{text}");
        assert!(*truncated);
        assert!(*converted);
    }

    #[test]
    fn a_zero_text_budget_gives_empty_text_and_says_it_was_cut() {
        let plain = get_with(Reply::text(200, "text/plain", "words"), 0);
        let html = get_with(Reply::text(200, "text/html", "<p>words</p>"), 0);

        for outcome in [plain, html] {
            assert!(
                matches!(&outcome, Fetched::Page { text, truncated: true, .. } if text.is_empty()),
                "{outcome:?}"
            );
        }
    }

    /// The tool clamps `max_text_bytes`, but the seam is public, so an unbounded budget must not
    /// overflow anything: the whole text comes back and nothing is flagged.
    #[test]
    fn an_unbounded_text_budget_returns_the_whole_text_without_overflowing() {
        let plain = get_with(
            Reply::text(200, "text/plain", "words\nmore words"),
            usize::MAX,
        );
        let html = get_with(
            Reply::text(
                200,
                "text/html",
                "<html><head><title>T</title></head><body><img alt=\"pic\" src=\"x\"><p>words</p></body></html>",
            ),
            usize::MAX,
        );

        assert!(
            matches!(&plain, Fetched::Page { text, truncated: false, .. } if text == "words\nmore words"),
            "{plain:?}"
        );
        assert!(
            matches!(&html, Fetched::Page { text, truncated: false, .. } if text.contains("words")),
            "{html:?}"
        );
    }

    fn get_with(reply: Reply, max_text_bytes: usize) -> Fetched {
        let (server, fetcher) = one_route(reply);
        fetcher.fetch(&server.url("a.test", "/p"), max_text_bytes)
    }

    /// 41 bytes that decode to 5,000 `a`s (`gzip.compress(b"a" * 5000, 9, mtime=0)`), the same
    /// fixture `http.rs` counts decoded bytes with.
    const GZIP_5000_A: [u8; 41] = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xed, 0xc1, 0x31, 0x01, 0x00,
        0x00, 0x00, 0xc2, 0xa0, 0xac, 0xeb, 0x5f, 0xc2, 0x14, 0x7e, 0x40, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x6f, 0x03, 0x76, 0x59, 0xf4, 0x4c, 0x88, 0x13, 0x00, 0x00,
    ];

    /// `received_bytes` is the decoded length (webfetch.md §3.2, §5.5), and a gzip body's
    /// `Content-Length` is the compressed one, so it must not trip the declared-length check.
    #[test]
    fn a_gzip_body_is_counted_in_decoded_bytes() {
        let outcome = get(Reply::new(200)
            .header("Content-Type", "text/plain")
            .header("Content-Encoding", "gzip")
            .piece(GZIP_5000_A));

        let Fetched::Page {
            received_bytes,
            text,
            ..
        } = &outcome
        else {
            panic!("expected a page, got {outcome:?}");
        };
        assert_eq!(
            *received_bytes, 5_000,
            "decoded, not the 41 bytes on the wire"
        );
        assert_eq!(text, &"a".repeat(5_000));
    }

    /// A gzip stream of `blocks` stored (uncompressed) deflate blocks of 65,535 `a`s, cut off
    /// before its last block, its CRC and its length: a reader that stops at a cap never gets that
    /// far. Stored, so that its wire size is a little over its decoded size: 10 bytes of header and
    /// five of framing a block. That is what lets a body pass the wire cap before it passes the
    /// decoded one (`a_gzip_body_that_passes_the_cap_on_the_wire_first_is_cut_there_and_flagged`).
    fn stored_gzip(blocks: usize) -> Vec<u8> {
        let mut wire = vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
        for _ in 0..blocks {
            wire.push(0x00); // not the final block, stored
            wire.extend(0xffff_u16.to_le_bytes()); // LEN
            wire.extend(0x0000_u16.to_le_bytes()); // NLEN, the one's complement of LEN
            wire.extend(std::iter::repeat_n(b'a', 0xffff));
        }
        wire
    }

    /// A gzip stream that decodes to no bytes, in two parts: a header and `blocks` empty stored
    /// deflate blocks (RFC 1951 §3.2.4: not final, LEN 0, NLEN 0xffff, five bytes each), then the
    /// empty final block with the CRC-32 and the length of nothing. The first part is
    /// `10 + 5 * blocks` bytes however many of them are read.
    fn gzip_of_empty_blocks(blocks: usize) -> (Vec<u8>, Vec<u8>) {
        let mut first = vec![0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
        for _ in 0..blocks {
            first.extend([0x00, 0x00, 0x00, 0xff, 0xff]);
        }
        let mut last = vec![0x01, 0x00, 0x00, 0xff, 0xff];
        last.extend([0u8; 8]);
        (first, last)
    }

    /// webfetch.md §3.3's `Content-Length` row, as narrowed by the R1 fix (2026-10-02): a compressed
    /// response is judged on its decoded bytes, whatever length it declares. This one declares
    /// 6,029,690 bytes (the `Content-Length` the test server computes from the body) over the
    /// 5,000,000 cap, and is not refused unread: `ureq` hides the declared length of a response it
    /// decompresses (`http.rs`'s `ureq_removes_the_length_and_encoding_of_a_gzip_response_...`), so
    /// it is read to the decoded cap and returned cut, with the flag. An uncompressed body that
    /// declares the same is refused unread (`a_declared_length_over_the_cap_is_refused_...`).
    ///
    /// R1 fix C, 2026-10-02: the body is 1,001 members of 5,000 `a`s each, which pass the decoded
    /// cap within 41,041 bytes of the wire, and zeros up to the declared length, which are never read.
    /// It used to be `stored_gzip(92)`, whose wire passes the cap first now that the wire is capped
    /// too, so the decoded cap would no longer be what ends this read.
    #[test]
    fn a_gzip_body_declaring_more_than_the_cap_is_read_to_the_decoded_cap_and_not_refused() {
        let mut wire = GZIP_5000_A.repeat(1_001);
        let members = wire.len();
        wire.resize(6_029_690, 0);
        assert!(
            members < MAX_BODY_BYTES && 1_001 * 5_000 > MAX_BODY_BYTES,
            "the premise: the members are small on the wire and past the cap decoded"
        );
        assert!(
            wire.len() > MAX_BODY_BYTES,
            "the premise: it declares more than the cap"
        );
        let (server, fetcher) = one_route(
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .header("Content-Encoding", "gzip")
                .piece(wire),
        );

        // A text budget over the cap, so that only the body cap can cut the text.
        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 10_000_000);

        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &outcome
        else {
            panic!("a compressed body is not refused for its declared length: {outcome:?}");
        };
        assert_eq!(*received_bytes, MAX_BODY_BYTES as u64, "the decoded cap");
        assert_eq!(text.len(), MAX_BODY_BYTES);
        assert!(*truncated, "there was more, and the page says so");
    }

    /// The wire cap's other face (R1 fix C, 2026-10-02, webfetch.md §3.5): a body whose wire bytes
    /// pass the cap *before* its decoded bytes do. Stored blocks carry 10 bytes of header and five
    /// of framing each, so the first 5,000,001 bytes of this body's wire hold about 5,000,000 minus
    /// 394 decoded bytes, not 5,000,001. The read ends on the wire cap, and the outcome is the one
    /// the decoded cap gives: a page of what was decoded, with the flag. A wire cap hit is never a
    /// failure and never a refusal, so an incompressible body within a few hundred bytes of the cap
    /// loses those bytes and says so.
    #[test]
    fn a_gzip_body_that_passes_the_cap_on_the_wire_first_is_cut_there_and_flagged() {
        let wire = stored_gzip(92);
        let (server, fetcher) = one_route(
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .header("Content-Encoding", "gzip")
                .piece(wire),
        );

        // A text budget over the cap, so that only a body cap can cut the text.
        let outcome = fetcher.fetch(&server.url("a.test", "/p"), 10_000_000);

        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &outcome
        else {
            panic!("a wire cap hit is a cut page, not a failure or a refusal: {outcome:?}");
        };
        assert!(
            (MAX_BODY_BYTES as u64 - 1_000..MAX_BODY_BYTES as u64).contains(received_bytes),
            "the wire cap ends the read a few hundred bytes of framing before the decoded cap: {received_bytes}"
        );
        assert_eq!(text.len() as u64, *received_bytes);
        assert!(*truncated, "there was more, and the page says so");
    }

    /// The wire cap, end to end (R1 fix C, 2026-10-02, webfetch.md §3.5). A gzip stream of empty
    /// stored blocks decodes to no bytes however long it runs, so the decoded cap never stopped it:
    /// measured before the fix, one fetch read 100 MB of it until the budget ended. Here the server
    /// sends 20 MB of it and then goes quiet for 30 seconds, which the call must never wait for.
    /// The read ends at `MAX_BODY_BYTES + 1` bytes on the wire, long before the budget, and the
    /// outcome is the one a body over the decoded cap gives: a page of what was decoded by then,
    /// which is nothing, with the flag. The server's write is cut short: the client closed on it.
    #[test]
    fn a_gzip_body_of_empty_blocks_is_cut_at_the_wire_cap_long_before_the_budget() {
        let (first, last) = gzip_of_empty_blocks(4_000_000);
        assert!(
            first.len() > 3 * MAX_BODY_BYTES,
            "the premise: far more than the cap, and more than the socket buffers can hold past it"
        );
        let total = (first.len() + last.len()) as u64;
        let server = TestServer::start(vec![(
            "/p",
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .header("Content-Encoding", "gzip")
                .piece(first)
                .pause(Duration::from_secs(30))
                .piece(last),
        )]);
        let budget = Duration::from_secs(10);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        let elapsed = started.elapsed();
        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &outcome
        else {
            panic!("a wire cap hit is a cut page, not the budget running out: {outcome:?}");
        };
        assert_eq!(*received_bytes, 0, "the stream decodes to nothing");
        assert!(text.is_empty());
        assert!(
            *truncated,
            "the body went past the cap, and the page says so"
        );
        assert!(
            elapsed < budget / 2,
            "stopped by the wire cap, not by the budget: {elapsed:?} of {budget:?}"
        );
        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].settled);
        assert!(
            connections[0].cut_short,
            "the client closed while the server was still writing"
        );
        assert!(connections[0].bytes_written < total);
    }

    /// The raw hop budget, end to end (R1 fix D, 2026-10-02, webfetch.md §3.5). A chunked response
    /// whose body is whole (`hello`) and whose trailers never end: 20 MB of trailer lines, and no
    /// blank line after them. Neither body cap counts a trailer (`ureq` takes the chunk framing
    /// off first), so before the budget the call read every byte of them, and the page it made
    /// said nothing about that: unflagged, once the test server's own idle limit (5 seconds)
    /// closed the connection, and against a server that never closes, a `Timeout` for a page it
    /// already had. Now the read is cut at the budget: the page is the body, flagged as cut, in
    /// well under the idle limit, and the server's write is cut short.
    #[test]
    fn a_trailer_flood_after_a_whole_body_is_a_flagged_page_and_not_a_timeout() {
        let head =
            b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n";
        let mut script = head.to_vec();
        script.extend_from_slice(b"5\r\nhello\r\n0\r\n");
        let trailers = b"x: y\r\n".repeat(20_000_000 / 6);
        let total = (script.len() + trailers.len()) as u64;
        let server =
            TestServer::start_raw(vec![(Duration::ZERO, script), (Duration::ZERO, trailers)]);
        let budget = Duration::from_secs(10);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let asked = url(&format!("http://a.test:{}/", server.addr().port()));

        let outcome = fetcher.fetch(&asked, TEXT);

        let Fetched::Page {
            received_bytes,
            text,
            truncated,
            ..
        } = &outcome
        else {
            panic!("the budget's cut is a flagged page, not the clock running out: {outcome:?}");
        };
        assert_eq!(text, "hello");
        assert_eq!(*received_bytes, 5);
        assert!(*truncated, "the connection was cut, and the page says so");
        let connections = server.connections_settled();
        assert_eq!(connections.len(), 1);
        assert!(connections[0].settled);
        assert!(
            connections[0].cut_short,
            "the client closed while the server was still writing"
        );
        assert!(connections[0].bytes_written < total);
    }

    #[test]
    fn links_print_only_when_they_resolve_to_a_short_http_url() {
        let long = format!("/{}", "x".repeat(400));
        let body = format!(
            "<p><a href=\"c\">rel</a> <a href=\"//other.test/p\">scheme-relative</a> \
             <a href=\"mailto:a@b.test\">mail</a> <a href=\"javascript:void(0)\">js</a> \
             <a href=\"data:text/plain,hi\">data</a> <a href=\"#top\">self</a> \
             <a href=\"{long}\">long</a></p>"
        );
        let (server, fetcher) = one_route(Reply::text(200, "text/html", body));
        let port = server.addr().port();

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(
            page_text(&outcome),
            format!(
                "[rel](http://a.test:{port}/c) [scheme-relative](http://other.test/p) mail js data \
                 [self](http://a.test:{port}/p) long"
            )
        );
    }

    // ---- failures, and the budget ------------------------------------------------------------

    #[test]
    fn a_name_the_table_lacks_is_a_dns_failure_and_nothing_connects() {
        let server = TestServer::start(vec![]);
        let fetcher = fetcher(&server, &["a.test"]);

        let outcome = fetcher.fetch(&server.url("nowhere.test", "/"), TEXT);

        assert!(
            matches!(&outcome, Fetched::Dns { host, detail }
                if host == "nowhere.test" && detail.contains("nowhere.test")),
            "{outcome:?}"
        );
        assert!(server.connections().is_empty());
    }

    #[test]
    fn a_refused_connection_is_a_connect_failure_with_no_proxy_named() {
        let server = TestServer::start(vec![]);
        let fetcher = fetcher(&server, &["a.test"]);
        let url = server.url("a.test", "/");
        drop(server);

        let outcome = fetcher.fetch(&url, TEXT);

        assert!(
            matches!(&outcome, Fetched::Connect { via: None, .. }),
            "{outcome:?}"
        );
    }

    /// The TLS class reaches the model as a TLS failure, not a connect failure: an `https` URL
    /// whose server answers the hello in plain text.
    #[test]
    fn an_https_url_whose_server_does_not_speak_tls_is_a_tls_failure() {
        let server = TestServer::start_raw(vec![(
            Duration::ZERO,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let fetcher = fetcher(&server, &["a.test"]);
        let asked = url(&format!("https://a.test:{}/", server.addr().port()));

        let outcome = fetcher.fetch(&asked, TEXT);

        assert!(
            matches!(&outcome, Fetched::Tls { detail, via: None } if !detail.is_empty()),
            "{outcome:?}"
        );
    }

    /// The R1 fix's end-to-end half (2026-10-02): `testserver::tls12_server_flight` names `a.test`
    /// and is signed by a CA no web root holds, replayed as a raw server's whole script. Through the
    /// whole public path, the production config refuses it, and the model gets a TLS failure that
    /// names the issuer: not a page, not a connect failure, not a timeout. Verification disabled,
    /// or a connector that does not verify, would fail some other way, or not at all.
    #[test]
    fn an_untrusted_certificate_is_a_tls_failure_naming_the_issuer_on_a_direct_hop() {
        let server = TestServer::start_raw(vec![(Duration::ZERO, tls12_server_flight())]);
        let fetcher = fetcher(&server, &["a.test"]);
        let asked = url(&format!("https://a.test:{}/", server.addr().port()));

        let outcome = fetcher.fetch(&asked, TEXT);

        match &outcome {
            Fetched::Tls { detail, via: None } => {
                assert!(detail.contains("UnknownIssuer"), "{detail}");
            }
            other => panic!("expected a TLS failure, got {other:?}"),
        }
    }

    #[test]
    fn a_body_cut_off_short_of_its_length_is_a_protocol_failure() {
        let outcome = get(Reply::new(200)
            .header("Content-Type", "text/plain")
            .declare_length(1_000)
            .piece("only this much"));

        assert!(
            matches!(&outcome, Fetched::Protocol { via: None, .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_server_that_never_answers_runs_into_the_budget() {
        let server = TestServer::start(vec![(
            "/never",
            Reply::new(200).delay_head(Duration::from_secs(30)),
        )]);
        let budget = Duration::from_millis(800);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = fetcher.fetch(&server.url("a.test", "/never"), TEXT);

        assert_eq!(
            outcome,
            Fetched::Timeout {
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

    /// A slow drip is a `Timeout` inside the budget, not a page of whatever arrived.
    #[test]
    fn a_slow_drip_times_out_inside_the_budget() {
        let mut script = Reply::new(200)
            .header("Content-Type", "text/plain")
            .framing(Framing::Chunked);
        for _ in 0..200 {
            script = script.piece("x").pause(Duration::from_millis(50));
        }
        let server = TestServer::start(vec![("/drip", script)]);
        let budget = Duration::from_millis(800);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = fetcher.fetch(&server.url("a.test", "/drip"), TEXT);

        assert_eq!(
            outcome,
            Fetched::Timeout {
                after: budget,
                via: None
            },
            "the drip lasts 10 s, the budget {budget:?}"
        );
        assert!(
            started.elapsed() < budget + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    /// One deadline for the whole call (webfetch.md §4). Each of three hops answers after 600 ms,
    /// so each fits a 1.5 s budget on its own and all three together (1.8 s at the least) cannot:
    /// a loop that gave every hop a fresh budget would return the page.
    #[test]
    fn the_budget_spans_every_hop() {
        let slow = Duration::from_millis(600);
        let server = TestServer::start(vec![
            ("/h0", Reply::redirect(302, "/h1").delay_head(slow)),
            ("/h1", Reply::redirect(302, "/h2").delay_head(slow)),
            (
                "/h2",
                Reply::text(200, "text/plain", "late").delay_head(slow),
            ),
        ]);
        let budget = Duration::from_millis(1_500);
        let fetcher = fetcher_within(&server, &["a.test"], budget);
        let started = Instant::now();

        let outcome = fetcher.fetch(&server.url("a.test", "/h0"), TEXT);

        assert_eq!(
            outcome,
            Fetched::Timeout {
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

    #[test]
    fn every_hop_error_has_its_own_outcome_and_a_timeout_reports_the_whole_budget() {
        let url = crate::url::parse("https://example.com/").expect("a URL");
        let (address, range, what) = refusal_of("10.0.0.1");
        let budget = Duration::from_secs(30);
        let cases = [
            (
                HopError::Dns {
                    detail: "no such host".to_string(),
                },
                Fetched::Dns {
                    host: "example.com".to_string(),
                    detail: "no such host".to_string(),
                },
            ),
            (
                HopError::Blocked {
                    address,
                    range,
                    what,
                },
                Fetched::Blocked {
                    host: "example.com".to_string(),
                    address,
                    range,
                    what,
                    proxied: false,
                },
            ),
            (
                HopError::Connect {
                    detail: "refused".to_string(),
                },
                Fetched::Connect {
                    detail: "refused".to_string(),
                    via: None,
                },
            ),
            (
                HopError::Tls {
                    detail: "bad certificate".to_string(),
                },
                Fetched::Tls {
                    detail: "bad certificate".to_string(),
                    via: None,
                },
            ),
            (
                HopError::Timeout,
                Fetched::Timeout {
                    after: budget,
                    via: None,
                },
            ),
            (
                HopError::Protocol {
                    detail: "bad head".to_string(),
                },
                Fetched::Protocol {
                    detail: "bad head".to_string(),
                    via: None,
                },
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(
                direct_failure(error.clone(), &url, budget),
                expected,
                "{error}"
            );
        }
        let refused = direct_failure(
            HopError::ProxyRefused {
                detail: "proxy server responded 403/403".to_string(),
            },
            &url,
            budget,
        );
        assert!(
            matches!(&refused, Fetched::Protocol { detail, via: None }
                if detail.contains("proxy server responded 403/403")),
            "a proxy refusal on a direct hop is reported, not lost: {refused:?}"
        );
    }

    // ---- the guard, at the edge of the crate -------------------------------------------------

    /// The test allowance is one exact `ip:port`. The same loopback address on another port still
    /// meets the real classifier, and that server accepts nothing.
    #[test]
    fn the_production_classifier_still_refuses_loopback_on_another_port() {
        let allowed = TestServer::start(vec![("/", Reply::text(200, "text/plain", "ok"))]);
        let other = TestServer::start(vec![("/", Reply::text(200, "text/plain", "secret"))]);
        let fetcher = fetcher(&allowed, &[]);
        let allowed_url =
            crate::url::parse(&format!("http://127.0.0.1:{}/", allowed.addr().port()))
                .expect("a URL");
        let other_url = crate::url::parse(&format!("http://127.0.0.1:{}/", other.addr().port()))
            .expect("a URL");

        let admitted = fetcher.fetch(&allowed_url, TEXT);
        let refused = fetcher.fetch(&other_url, TEXT);

        assert_eq!(page_text(&admitted), "ok", "the one admitted address");
        let (address, range, what) = refusal_of("127.0.0.1");
        assert_eq!(
            refused,
            Fetched::Blocked {
                host: "127.0.0.1".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        assert!(other.connections().is_empty());
    }

    /// The boundary that proves the crate: the production constructor, against a live loopback
    /// listener. Every spelling of a loopback address is refused, and the listener accepts
    /// nothing. The listener is non-blocking, so `accept` answers `WouldBlock` exactly when no
    /// connection (even one still in the kernel's backlog) was ever made.
    #[test]
    fn fetcher_new_refuses_a_live_loopback_listener_and_it_accepts_zero_connections() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
        listener.set_nonblocking(true).expect("non-blocking");
        let port = listener.local_addr().expect("an address").port();
        let fetcher = Fetcher::new();

        for host in [
            "127.0.0.1",
            "0.0.0.0",
            "[::ffff:127.0.0.1]",
            "[::ffff:7f00:1]",
        ] {
            let url = crate::url::parse(&format!("http://{host}:{port}/secret")).expect("a URL");

            let outcome = fetcher.fetch(&url, TEXT);

            assert!(
                matches!(&outcome, Fetched::Blocked { proxied: false, .. }),
                "{host}: {outcome:?}"
            );
        }
        let by_name = crate::url::parse(&format!("http://localhost:{port}/secret")).expect("a URL");
        assert_eq!(
            fetcher.fetch(&by_name, TEXT),
            Fetched::NameRefused {
                host: "localhost".to_string(),
                what: "a loopback name",
            }
        );

        match listener.accept() {
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
            other => panic!("the listener accepted a connection: {other:?}"),
        }
    }

    #[test]
    fn a_fetcher_is_send_and_sync_for_the_adapter_that_holds_it() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<Fetcher>();
        assert_send_sync::<Fetched>();
    }

    // ---- the proxied hop (webfetch.md §5.8, webfetch-plan.md Task 6b) --------------------------
    //
    // The tests that go out on the wire use a fake `CONNECT` proxy that is also the target (they
    // use `http://` targets, so there is no TLS inside the tunnel, except where a test says
    // otherwise), and a witness `TestServer` standing for the target's own server: the allowance
    // admits its address, and on a proxied hop it must hear nothing. **In every test that expects
    // the `CONNECT` to go out, the target's table answer is absent, `NotLocal` or public**: the
    // local-answer check never consults the allowance, so `a.test -> 127.0.0.1`, which a direct
    // hop's tests use, would refuse the hop before the proxy was asked. (The retry-trap table
    // below answers loopback on its *second* lookup, which only a direct retry would make.)

    /// A documentation address: `NotLocal`, so a proxied hop ignores it (and a direct hop refuses
    /// it).
    const NOT_LOCAL: &str = "192.0.2.5";

    /// A `ProxySource` that answers the same settings on every call and records the deadline of
    /// each.
    struct FixedProxy {
        settings: ProxySettings,
        asked: Mutex<Vec<Instant>>,
    }

    impl FixedProxy {
        fn new(settings: ProxySettings) -> Arc<FixedProxy> {
            Arc::new(FixedProxy {
                settings,
                asked: Mutex::new(Vec::new()),
            })
        }

        fn asked(&self) -> Vec<Instant> {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl ProxySource for FixedProxy {
        fn settings(&self, deadline: Instant) -> ProxySettings {
            self.asked
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(deadline);
            self.settings.clone()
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

    /// A table answering `name` with `addresses`, in order.
    fn answers(name: &str, addresses: &[&str]) -> Vec<(String, Vec<IpAddr>)> {
        vec![(
            name.to_string(),
            addresses.iter().map(|address| ip(address)).collect(),
        )]
    }

    /// A fetcher over `table` whose allowance admits `witness`'s address, asking `settings` of a
    /// source it returns, so a test can read what the source was asked.
    fn behind(
        table: Vec<(String, Vec<IpAddr>)>,
        witness: &TestServer,
        settings: ProxySettings,
    ) -> (Fetcher, Arc<FixedProxy>) {
        let source = FixedProxy::new(settings);
        let fetcher =
            Fetcher::for_tests(table, witness.addr(), AMPLE).with_proxy_source(source.clone());
        (fetcher, source)
    }

    /// A proxy whose script serves `body` at `/p`, after a `200`.
    fn serving(body: &str) -> TestProxy {
        TestProxy::start(
            ConnectReply::Established,
            vec![("/p", Reply::text(200, "text/plain", body))],
        )
    }

    /// An address nothing listens on: bound, then closed.
    fn closed_port() -> std::net::SocketAddr {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a loopback port");
        listener.local_addr().expect("an address")
    }

    /// A table that sets a trap for a hop retried direct. `a.test` answers `NotLocal` the first
    /// time, which the proxied hop's local-answer check passes, and `127.0.0.1` every time after,
    /// which a *direct* hop to the witness's address would be admitted on. So a failed proxied hop
    /// that silently fell back to direct would reach the witness and return its page, and a second
    /// lookup would show in `lookups()`; the tests that use it assert neither happened.
    fn direct_retry_trap() -> Vec<(String, Vec<IpAddr>)> {
        vec![
            ("a.test".to_string(), vec![ip(NOT_LOCAL)]),
            ("a.test".to_string(), vec![loopback()]),
        ]
    }

    /// Webfetch plan test 1: the target goes over the wire as `CONNECT a.test:80 HTTP/1.1` with
    /// `Host: a.test:80`, the inner request arrives in origin form, and its page comes back as a
    /// `Page`.
    #[test]
    fn a_proxied_hop_sends_connect_with_the_name_and_the_page_comes_back() {
        let proxy = serving("via the proxy");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));
        let asked = url("http://a.test/p");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Page {
                requested: asked.clone(),
                url: asked,
                status: 200,
                content_type: "text/plain".to_string(),
                converted: false,
                received_bytes: 13,
                text: "via the proxy".to_string(),
                truncated: false,
            }
        );
        let requests = proxy.requests();
        assert_eq!(
            requests.len(),
            2,
            "the CONNECT, then the request: {requests:?}"
        );
        assert!(
            requests[0]
                .raw
                .starts_with("CONNECT a.test:80 HTTP/1.1\r\n"),
            "{}",
            requests[0].raw
        );
        assert_eq!(requests[0].header("host"), Some("a.test:80"));
        assert_eq!(requests[1].method, "GET");
        assert_eq!(requests[1].target, "/p", "origin form");
        assert_eq!(
            fetcher.resolver.lookups(),
            ["a.test"],
            "the one local lookup of the check"
        );
        assert!(witness.connections().is_empty(), "the target heard nothing");
    }

    /// A proxy that is itself named by a host name is looked up through the resolver, and its
    /// answer is not classified: it is configuration (Global Constraint 25), and here it answers
    /// loopback, which no allowance admits. The target is looked up once, for the check, and
    /// travels as a name in the `CONNECT`.
    #[test]
    fn a_proxy_named_by_a_host_name_is_resolved_unclassified_and_the_target_still_travels_as_a_name()
     {
        let proxy = serving("named proxy");
        let witness = TestServer::start(vec![]);
        let settings = ProxySettings {
            http: proxy_endpoint(
                &format!("http://proxy.test:{}", proxy.addr().port()),
                "HTTP_PROXY",
            ),
            ..ProxySettings::default()
        };
        let table = vec![
            ("a.test".to_string(), vec![ip(NOT_LOCAL)]),
            ("proxy.test".to_string(), vec![loopback()]),
        ];
        let (fetcher, _) = behind(table, &witness, settings);

        let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

        assert_eq!(page_text(&outcome), "named proxy");
        assert_eq!(fetcher.resolver.lookups(), ["a.test", "proxy.test"]);
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "a.test:80");
    }

    /// A proxy host that does not resolve is a connect failure naming the proxy, with nothing sent
    /// anywhere: the target is not tried instead.
    #[test]
    fn a_proxy_host_that_does_not_resolve_is_a_connect_failure_naming_the_proxy() {
        let witness = TestServer::start(vec![]);
        let settings = ProxySettings {
            http: proxy_endpoint("http://missing-proxy.test:3128", "HTTP_PROXY"),
            ..ProxySettings::default()
        };
        let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, settings);

        let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

        match &outcome {
            Fetched::Connect { detail, via } => {
                assert!(
                    detail.starts_with("could not resolve the proxy's host: "),
                    "{detail}"
                );
                assert_eq!(via.as_deref(), Some("missing-proxy.test:3128 (HTTP_PROXY)"));
            }
            other => panic!("expected a connect failure, got {other:?}"),
        }
        assert!(witness.connections().is_empty());
    }

    /// Webfetch plan test 3: a name whose local answer is loopback is refused before the proxy is
    /// contacted. It is `proxied`: the answer is what this machine says, and the proxy would have
    /// resolved the name itself.
    #[test]
    fn a_name_whose_local_answer_is_loopback_is_blocked_as_proxied_and_the_proxy_sees_nothing() {
        let proxy = serving("never");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(answers("a.test", &["127.0.0.1"]), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

        let (address, range, what) = refusal_of("127.0.0.1");
        assert_eq!(
            outcome,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: true,
            }
        );
        assert!(proxy.connections().is_empty(), "zero proxy connections");
        assert!(witness.connections().is_empty());
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// Webfetch plan test 3, second half (coordinator ruling R5): the fake-IP pool answer
    /// `198.18.0.5` refuses a proxied hop too, so the pool a fake-IP DNS hands out for every name
    /// can never reach a proxy that would hand it to a local interface.
    #[test]
    fn a_name_whose_local_answer_is_the_fake_ip_pool_is_blocked_as_proxied_and_the_proxy_sees_nothing()
     {
        let proxy = serving("never");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(
            answers("a.test", &["198.18.0.5"]),
            &witness,
            through(&proxy),
        );

        let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

        let (address, range, what) = refusal_of("198.18.0.5");
        assert_eq!(range, "198.18.0.0/15");
        assert_eq!(
            outcome,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: true,
            }
        );
        assert!(proxy.connections().is_empty());
    }

    /// Webfetch plan test 4: a private literal is refused, with zero proxy connections. A literal
    /// meets the whole guard exactly as on a direct hop, so it is not `proxied` (the model reads
    /// the direct wording: nothing here resolved), and whatever its reach: Teredo, which a name's
    /// local answer would be allowed to carry, is refused as a literal.
    #[test]
    fn a_private_literal_is_blocked_on_a_proxied_hop_and_the_proxy_sees_nothing() {
        let proxy = serving("never");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(Vec::new(), &witness, through(&proxy));

        for (target, host, address) in [
            ("http://10.0.0.1/", "10.0.0.1", "10.0.0.1"),
            (
                "https://169.254.169.254/latest",
                "169.254.169.254",
                "169.254.169.254",
            ),
            ("http://[::1]/", "[::1]", "::1"),
            ("http://[2001::1]/", "[2001::1]", "2001::1"),
            ("http://192.0.2.5/", "192.0.2.5", "192.0.2.5"),
        ] {
            let outcome = fetcher.fetch(&url(target), TEXT);

            let (address, range, what) = refusal_of(address);
            assert_eq!(
                outcome,
                Fetched::Blocked {
                    host: host.to_string(),
                    address,
                    range,
                    what,
                    proxied: false,
                },
                "{target}"
            );
        }
        assert!(proxy.connections().is_empty(), "zero proxy connections");
        assert!(witness.connections().is_empty());
        assert!(
            fetcher.resolver.lookups().is_empty(),
            "a literal is never looked up"
        );
    }

    /// A public literal is tunnelled as the literal: no local lookup, and the allowance (which
    /// would admit nothing here) is not consulted.
    #[test]
    fn a_public_literal_is_tunnelled_as_the_literal_with_no_local_lookup() {
        let proxy = serving("a literal");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(Vec::new(), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("http://93.184.216.34/p"), TEXT);

        assert_eq!(page_text(&outcome), "a literal");
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "93.184.216.34:80");
        assert!(fetcher.resolver.lookups().is_empty());
    }

    /// Webfetch plan test 5, the two halves of §5.8's second ruled-out design: the poisoned pair
    /// measured for `www.google.com` (`2001::1`, Teredo, and a public address that is not Google)
    /// passes through the proxy, and the same set is refused on a direct hop.
    #[test]
    fn the_poisoned_pair_for_google_passes_through_a_proxy_and_is_blocked_with_none() {
        let proxy = serving("google, from the proxy");
        let witness = TestServer::start(vec![]);
        let table = answers("www.google.com", &["2001::1", "185.45.5.35"]);
        let (proxied, _) = behind(table.clone(), &witness, through(&proxy));
        let direct = Fetcher::for_tests(table, witness.addr(), AMPLE);
        let asked = url("http://www.google.com/p");

        let through_the_proxy = proxied.fetch(&asked, TEXT);
        let with_no_proxy = direct.fetch(&asked, TEXT);

        assert_eq!(page_text(&through_the_proxy), "google, from the proxy");
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "www.google.com:80");
        let (address, range, what) = refusal_of("2001::1");
        assert_eq!(
            with_no_proxy,
            Fetched::Blocked {
                host: "www.google.com".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        assert_eq!(proxy.connections().len(), 1, "the direct hop never used it");
    }

    /// Webfetch plan test 6: a bypassed host takes the direct route, under the full §5.2 guard: a
    /// loopback answer the allowance does not admit is refused, the allowance's own test server is
    /// fetched, and the proxy sees no connection either way.
    #[test]
    fn a_bypassed_host_goes_direct_under_the_full_guard_and_the_proxy_sees_nothing() {
        let proxy = serving("via the proxy");
        let target = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "direct"))]);
        let settings = ProxySettings {
            bypass: vec!["a.test".to_string()],
            ..through(&proxy)
        };
        let fetched = Fetcher::for_tests(answers("a.test", &["127.0.0.1"]), target.addr(), AMPLE)
            .with_proxy_source(FixedProxy::new(settings.clone()));
        let refused = Fetcher::for_tests(answers("a.test", &["127.0.0.2"]), target.addr(), AMPLE)
            .with_proxy_source(FixedProxy::new(settings));

        let page = fetched.fetch(&target.url("a.test", "/p"), TEXT);
        let blocked = refused.fetch(&target.url("a.test", "/p"), TEXT);

        assert_eq!(page_text(&page), "direct");
        let (address, range, what) = refusal_of("127.0.0.2");
        assert_eq!(
            blocked,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        assert!(
            proxy.connections().is_empty(),
            "no proxy connection either way"
        );
        assert_eq!(
            target.requests().len(),
            1,
            "only the admitted fetch reached it"
        );
    }

    /// Webfetch plan test 7, first half: every name rule refuses with a proxy configured, with no
    /// lookup recorded and no proxy connection, each also spelled in upper case and with a trailing
    /// dot: the same rules a direct hop meets (coordinator ruling R3). Each name is in the table with
    /// a `NotLocal` answer, so without its rule the `CONNECT` would go out and the proxy would
    /// serve it.
    #[test]
    fn every_name_rule_refuses_with_a_proxy_configured_with_no_lookup_and_no_proxy_connection() {
        const METADATA: &str = "a cloud metadata name";
        const LOOPBACK: &str = "a loopback name";
        const LOCAL: &str = "a local-network name";
        const SINGLE: &str = "a single-label name";
        // (as the model wrote it, as the parser normalizes it, what the rule calls it)
        let cases = [
            ("localhost", "localhost", LOOPBACK),
            ("LOCALHOST", "localhost", LOOPBACK),
            ("localhost.", "localhost", LOOPBACK),
            ("foo.localhost", "foo.localhost", LOOPBACK),
            ("localhost.localdomain", "localhost.localdomain", LOOPBACK),
            ("printer.local", "printer.local", LOCAL),
            ("nas.lan", "nas.lan", LOCAL),
            ("db.internal", "db.internal", LOCAL),
            ("router.home.arpa", "router.home.arpa", LOCAL),
            ("host.localdomain", "host.localdomain", LOCAL),
            (
                "metadata.google.internal",
                "metadata.google.internal",
                METADATA,
            ),
            (
                "metadata.google.internal.",
                "metadata.google.internal",
                METADATA,
            ),
            ("METADATA.GOOG", "metadata.goog", METADATA),
            ("intranet", "intranet", SINGLE),
            ("router", "router", SINGLE),
        ];
        let proxy = serving("reached");
        let witness = TestServer::start(vec![]);
        let mut table: Vec<(String, Vec<IpAddr>)> = cases
            .iter()
            .map(|(_, host, _)| ((*host).to_string(), vec![ip(NOT_LOCAL)]))
            .collect();
        table.push(("a.test".to_string(), vec![ip(NOT_LOCAL)]));
        let (fetcher, _) = behind(table, &witness, through(&proxy));

        for (written, host, what) in cases {
            for scheme in ["http", "https"] {
                let outcome = fetcher.fetch(&url(&format!("{scheme}://{written}/p")), TEXT);

                assert_eq!(
                    outcome,
                    Fetched::NameRefused {
                        host: host.to_string(),
                        what,
                    },
                    "{scheme}://{written}"
                );
            }
        }

        assert!(
            fetcher.resolver.lookups().is_empty(),
            "a refused name is never looked up: {:?}",
            fetcher.resolver.lookups()
        );
        assert!(
            proxy.connections().is_empty(),
            "no proxy connection for a refused name"
        );
        assert!(witness.connections().is_empty());
        // The control: a public-shaped name in the same table goes out as a `CONNECT`.
        let control = fetcher.fetch(&url("http://a.test/p"), TEXT);
        assert_eq!(page_text(&control), "reached");
        assert_eq!(proxy.connects().len(), 1);
    }

    /// Webfetch plan test 7, second half (design review, 2026-10-02): an answer of sixteen public
    /// addresses followed by `127.0.0.1` is refused on a proxied hop, with zero proxy connections:
    /// the check judges every answer, because the proxy resolves again and may pick any of them.
    #[test]
    fn sixteen_public_answers_then_loopback_are_blocked_on_a_proxied_hop() {
        let proxy = serving("never");
        let witness = TestServer::start(vec![]);
        let mut addresses: Vec<String> = (1..=16).map(|i| format!("93.184.216.{i}")).collect();
        addresses.push("127.0.0.1".to_string());
        let addresses: Vec<&str> = addresses.iter().map(String::as_str).collect();
        let (fetcher, _) = behind(answers("a.test", &addresses), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

        let (address, range, what) = refusal_of("127.0.0.1");
        assert_eq!(
            outcome,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: true,
            }
        );
        assert!(proxy.connections().is_empty());
    }

    /// Webfetch plan test 8, first half: a name the table lacks fails its local lookup, which
    /// refuses nothing, so the `CONNECT` goes out for the proxy to resolve.
    #[test]
    fn a_name_the_local_lookup_cannot_resolve_still_gets_its_connect() {
        let proxy = serving("resolved by the proxy");
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(Vec::new(), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("http://blocked-here.test/p"), TEXT);

        assert_eq!(page_text(&outcome), "resolved by the proxy");
        assert_eq!(
            fetcher.resolver.lookups(),
            ["blocked-here.test"],
            "the lookup was asked, and failed"
        );
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "blocked-here.test:80");
    }

    /// Webfetch plan test 8, second half: a lookup that outlasts the (scaled-down) precheck bound
    /// refuses nothing either, and is not waited for. Its answer is loopback, so a check that
    /// waited for it would have refused the hop: a page here means it was given up on.
    #[test]
    fn a_lookup_slower_than_the_precheck_bound_still_gets_its_connect() {
        let proxy = serving("not waited for");
        let witness = TestServer::start(vec![]);
        let source = FixedProxy::new(through(&proxy));
        let fetcher =
            Fetcher::for_tests(answers("slow.test", &["127.0.0.1"]), witness.addr(), AMPLE)
                .with_precheck_timeout(Duration::from_millis(150))
                .with_lookup_delay("slow.test", Duration::from_secs(5))
                .with_proxy_source(source);
        let started = Instant::now();

        let outcome = fetcher.fetch(&url("http://slow.test/p"), TEXT);

        assert_eq!(page_text(&outcome), "not waited for");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the check waited for the 5 s lookup: {:?}",
            started.elapsed()
        );
        assert_eq!(proxy.connects().len(), 1);
    }

    /// Webfetch plan test 9: a proxy that is down gives a failure naming `127.0.0.1:<port>` and the
    /// source, and the target's test server saw zero connections: no direct retry (Global
    /// Constraint 24). The table is the retry trap: a direct retry would have reached the witness.
    #[test]
    fn a_proxy_that_is_down_is_a_connect_failure_naming_it_and_the_target_sees_nothing() {
        let dead = closed_port();
        let witness = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "reached"))]);
        let settings = ProxySettings {
            http: proxy_endpoint(&format!("http://{dead}"), "macOS system proxy"),
            ..ProxySettings::default()
        };
        let (fetcher, _) = behind(direct_retry_trap(), &witness, settings);

        let outcome = fetcher.fetch(&witness.url("a.test", "/p"), TEXT);

        match &outcome {
            Fetched::Connect { detail, via } => {
                assert!(!detail.is_empty());
                assert_eq!(
                    via.as_deref(),
                    Some(format!("{dead} (macOS system proxy)").as_str())
                );
            }
            other => panic!("expected a connect failure, got {other:?}"),
        }
        assert!(
            witness.connections().is_empty(),
            "the target saw a connection: no direct retry"
        );
        assert!(witness.requests().is_empty());
        assert_eq!(
            fetcher.resolver.lookups(),
            ["a.test"],
            "only the proxied check looked the name up; a direct retry would have looked again"
        );
    }

    /// Webfetch plan test 10, first half: a `403` to the `CONNECT` is `ProxyRefused`, naming the
    /// proxy and carrying `ureq`'s text; the proxy is never asked for the request, and the target
    /// never hears of it, nor is it retried direct.
    #[test]
    fn a_403_to_connect_is_proxy_refused_with_ureqs_text() {
        let proxy = TestProxy::start(ConnectReply::Refused(403), vec![("/p", Reply::new(200))]);
        let witness = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "reached"))]);
        let (fetcher, _) = behind(direct_retry_trap(), &witness, through(&proxy));

        let outcome = fetcher.fetch(&witness.url("a.test", "/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::ProxyRefused {
                via: shown(&proxy, "HTTP_PROXY"),
                detail: "proxy server responded 403/403".to_string(),
            }
        );
        assert_eq!(proxy.requests().len(), 1, "only the CONNECT");
        assert!(witness.connections().is_empty(), "no direct retry");
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// Webfetch plan test 10, second half: an unusable setting is `BadProxy` with its source and
    /// reason word for word, nothing is looked up or sent, and the other scheme is unaffected.
    #[test]
    fn an_unusable_scheme_proxy_is_bad_proxy_with_nothing_sent_and_the_other_scheme_is_unaffected()
    {
        let reason = "the macOS system proxy enables only SOCKS (127.0.0.1:9091), which webfetch \
                      cannot use; set HTTPS_PROXY to an HTTP proxy";
        let proxy = serving("via the http proxy");
        let witness = TestServer::start(vec![]);
        let settings = ProxySettings {
            https: SchemeProxy::Unusable {
                source: "macOS system proxy".to_string(),
                reason: reason.to_string(),
            },
            http: proxy_endpoint(&format!("http://{}", proxy.addr()), "HTTP_PROXY"),
            ..ProxySettings::default()
        };
        let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, settings);

        let outcome = fetcher.fetch(&url("https://a.test/p"), TEXT);

        assert_eq!(
            outcome,
            Fetched::BadProxy {
                source: "macOS system proxy".to_string(),
                reason: reason.to_string(),
            }
        );
        assert!(
            fetcher.resolver.lookups().is_empty(),
            "nothing is looked up for an unusable route"
        );
        assert!(proxy.connections().is_empty());
        assert!(witness.connections().is_empty());
        let other = fetcher.fetch(&url("http://a.test/p"), TEXT);
        assert_eq!(page_text(&other), "via the http proxy");
    }

    /// Webfetch plan test 10, third part: a `socks5://`, `socks5h://`, `socks4://` or `ftp://`
    /// endpoint is `BadProxy`, nothing sent, on either scheme: it never becomes a direct
    /// connection, and `ureq` is never handed a SOCKS `Proxy` (which would panic inside it).
    #[test]
    fn a_socks_or_other_non_http_endpoint_is_bad_proxy_with_nothing_sent() {
        let proxy = serving("never");
        let witness = TestServer::start(vec![]);
        for scheme in ["socks5", "socks5h", "socks4", "ftp"] {
            let bad = proxy_endpoint(&format!("{scheme}://127.0.0.1:1080"), "HTTPS_PROXY");
            let settings = ProxySettings {
                https: bad.clone(),
                http: bad,
                ..ProxySettings::default()
            };
            let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, settings);

            for target in ["https://a.test/p", "http://a.test/p"] {
                let outcome = fetcher.fetch(&url(target), TEXT);

                match &outcome {
                    Fetched::BadProxy { source, reason } => {
                        assert_eq!(source, "HTTPS_PROXY", "{scheme} {target}");
                        assert!(reason.contains("HTTPS_PROXY"), "{scheme}: {reason}");
                    }
                    other => panic!("{scheme} {target}: expected BadProxy, got {other:?}"),
                }
            }
            assert!(
                fetcher.resolver.lookups().is_empty(),
                "{scheme}: nothing was looked up"
            );
        }
        assert!(proxy.connections().is_empty());
        assert!(witness.connections().is_empty());
    }

    /// Webfetch plan test 11: the proxy receives `Proxy-Authorization`, and `secret` is in no
    /// string the fetch returns, whichever way the hop ends: a tunnel that works, a proxy that
    /// refuses it, and a proxy that is down.
    #[test]
    fn proxy_credentials_reach_the_proxy_and_appear_in_no_string_the_fetch_returns() {
        let up = serving("ok");
        let refusing = TestProxy::start(ConnectReply::Refused(407), vec![]);
        let down = closed_port();
        let witness = TestServer::start(vec![]);

        for (label, address) in [
            ("up", up.addr()),
            ("refusing", refusing.addr()),
            ("down", down),
        ] {
            let settings = ProxySettings {
                http: proxy_endpoint(&format!("http://user:secret@{address}"), "HTTP_PROXY"),
                ..ProxySettings::default()
            };
            let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, settings);

            let outcome = fetcher.fetch(&url("http://a.test/p"), TEXT);

            let printed = format!("{outcome:?}");
            assert!(!printed.contains("secret"), "{label}: {printed}");
            assert!(!printed.contains("user:"), "{label}: {printed}");
            let named = format!("{address} (HTTP_PROXY)");
            match (label, &outcome) {
                ("up", Fetched::Page { .. }) => {}
                ("refusing", Fetched::ProxyRefused { via, .. }) => assert_eq!(via, &named),
                ("down", Fetched::Connect { via, .. }) => {
                    assert_eq!(via.as_deref(), Some(named.as_str()));
                }
                other => panic!("{label}: unexpected outcome {other:?}"),
            }
        }
        for reached in [&up, &refusing] {
            assert_eq!(
                reached.connects()[0].header("proxy-authorization"),
                Some("Basic dXNlcjpzZWNyZXQ="),
                "`user:secret`, as ureq sends it"
            );
        }
    }

    /// Webfetch plan test 12 (rewritten 2026-10-02, design review): a same-host `http` -> `https`
    /// redirect changes route. `http` goes `Via` the fake proxy and `https` goes `Direct`, and
    /// `a.test` answers `2001::1` in the table. The first hop goes out as `CONNECT a.test:80`, its
    /// scripted `302 Location: https://a.test/` is followed, and the second hop takes the direct
    /// route, where the same answer is refused (Teredo is refused on a direct hop whatever its
    /// reach). The proxy recorded exactly one `CONNECT`.
    #[test]
    fn a_same_host_http_to_https_redirect_changes_route_from_the_proxy_to_direct() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![("/", Reply::redirect(302, "https://a.test/"))],
        );
        let witness = TestServer::start(vec![]);
        let settings = ProxySettings {
            http: proxy_endpoint(&format!("http://{}", proxy.addr()), "HTTP_PROXY"),
            https: SchemeProxy::Direct,
            ..ProxySettings::default()
        };
        let (fetcher, source) = behind(answers("a.test", &["2001::1"]), &witness, settings);

        let outcome = fetcher.fetch(&url("http://a.test/"), TEXT);

        let (address, range, what) = refusal_of("2001::1");
        assert_eq!(
            outcome,
            Fetched::Blocked {
                host: "a.test".to_string(),
                address,
                range,
                what,
                proxied: false,
            }
        );
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1, "exactly one CONNECT, the first hop's");
        assert_eq!(connects[0].target, "a.test:80");
        assert_eq!(
            fetcher.resolver.lookups(),
            ["a.test", "a.test"],
            "the proxied check, then the direct hop's own lookup"
        );
        assert!(witness.connections().is_empty());
        assert_eq!(source.asked().len(), 1, "one snapshot served both hops");
    }

    /// The call asks its source once, before the first hop and inside the budget: three hops are
    /// one snapshot, the deadline it is given is the call's own, and every hop used the proxy it
    /// named. A second call asks again.
    #[test]
    fn the_proxy_source_is_asked_once_per_call_before_the_first_hop_and_every_hop_uses_the_answer()
    {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![
                ("/a", Reply::redirect(302, "/b")),
                ("/b", Reply::redirect(302, "/c")),
                ("/c", Reply::text(200, "text/plain", "end")),
            ],
        );
        let witness = TestServer::start(vec![]);
        let (fetcher, source) = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));
        let before = Instant::now();

        let first = fetcher.fetch(&url("http://a.test/a"), TEXT);

        assert_eq!(page_text(&first), "end");
        let asked = source.asked();
        assert_eq!(asked.len(), 1, "three hops, one snapshot");
        assert!(
            asked[0] >= before + AMPLE && asked[0] <= Instant::now() + AMPLE,
            "the deadline it was given is the call's own: {:?}",
            asked[0]
        );
        assert_eq!(
            proxy.connects().len(),
            3,
            "every hop went through the proxy, on a fresh connection"
        );
        let second = fetcher.fetch(&url("http://a.test/c"), TEXT);
        assert_eq!(page_text(&second), "end");
        assert_eq!(source.asked().len(), 2, "a second call asks again");
    }

    /// A source that says nothing but `Direct` is a fetcher with no source: the direct path,
    /// unchanged, and the proxy is never involved.
    #[test]
    fn a_source_that_says_direct_behaves_as_no_source_at_all() {
        let server = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "direct"))]);
        let fetcher = Fetcher::for_tests(answers("a.test", &["127.0.0.1"]), server.addr(), AMPLE)
            .with_proxy_source(FixedProxy::new(ProxySettings::default()));

        let outcome = fetcher.fetch(&server.url("a.test", "/p"), TEXT);

        assert_eq!(page_text(&outcome), "direct");
        assert!(format!("{fetcher:?}").contains("proxy_source: true"));
        assert!(format!("{:?}", Fetcher::new()).contains("proxy_source: false"));
    }

    /// A cross-host redirect on a proxied hop is returned and never requested, exactly as on a
    /// direct one (§4): the second host is not looked up and the proxy is asked for the first only.
    #[test]
    fn a_cross_host_redirect_on_a_proxied_hop_is_returned_and_nothing_is_requested_of_it() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![("/go", Reply::redirect(302, "http://b.test/new"))],
        );
        let witness = TestServer::start(vec![]);
        let table = vec![
            ("a.test".to_string(), vec![ip(NOT_LOCAL)]),
            ("b.test".to_string(), vec![ip(NOT_LOCAL)]),
        ];
        let (fetcher, _) = behind(table, &witness, through(&proxy));
        let asked = url("http://a.test/go");

        let outcome = fetcher.fetch(&asked, TEXT);

        assert_eq!(
            outcome,
            Fetched::Redirected {
                from: asked,
                to: url("http://b.test/new"),
                status: 302,
            }
        );
        assert_eq!(proxy.connects().len(), 1);
        assert_eq!(fetcher.resolver.lookups(), ["a.test"]);
    }

    /// Every failure of a proxied hop names the proxy: a budget that runs out while the proxy
    /// reads the `CONNECT` and never answers it, and a body cut off inside the tunnel.
    #[test]
    fn a_proxied_hop_that_runs_out_of_budget_or_loses_its_body_names_the_proxy() {
        let silent = TestProxy::start(ConnectReply::Silent, vec![]);
        let cut = TestProxy::start(
            ConnectReply::Established,
            vec![(
                "/p",
                Reply::new(200)
                    .header("Content-Type", "text/plain")
                    .declare_length(1_000)
                    .piece("only this much"),
            )],
        );
        let witness = TestServer::start(vec![]);
        let budget = Duration::from_millis(800);
        let slow = Fetcher::for_tests(answers("a.test", &[NOT_LOCAL]), witness.addr(), budget)
            .with_proxy_source(FixedProxy::new(through(&silent)));
        let (broken, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&cut));
        let started = Instant::now();

        let timed_out = slow.fetch(&url("http://a.test/p"), TEXT);
        let lost = broken.fetch(&url("http://a.test/p"), TEXT);

        assert_eq!(
            timed_out,
            Fetched::Timeout {
                after: budget,
                via: Some(shown(&silent, "HTTP_PROXY")),
            }
        );
        assert!(
            started.elapsed() < budget + SLACK,
            "{:?}",
            started.elapsed()
        );
        match &lost {
            Fetched::Protocol { via, .. } => {
                assert_eq!(via.as_deref(), Some(shown(&cut, "HTTP_PROXY").as_str()));
            }
            other => panic!("expected a protocol failure, got {other:?}"),
        }
    }

    /// An `https://` target goes out as `CONNECT a.test:443`, and a TLS failure inside the tunnel
    /// is a TLS failure that names the proxy, not a proxy refusal and not a connect failure: the
    /// handshake runs after the `200`, over the tunnel, and fails there (the "target" answers the
    /// `ClientHello` in plaintext).
    #[test]
    fn a_tls_failure_inside_the_tunnel_is_a_tls_failure_naming_the_proxy() {
        let proxy = TestProxy::start_raw(vec![(
            Duration::ZERO,
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec(),
        )]);
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("https://a.test/p"), TEXT);

        match &outcome {
            Fetched::Tls { detail, via } => {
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
        assert!(witness.connections().is_empty());
    }

    /// The same refusal through a tunnel (R1 fix, 2026-10-02): the flight is what the raw proxy says
    /// after the `200`, and the outcome names the issuer and the proxy it travelled through.
    #[test]
    fn an_untrusted_certificate_inside_a_tunnel_is_a_tls_failure_naming_the_issuer_and_the_proxy() {
        let proxy = TestProxy::start_raw(vec![(Duration::ZERO, tls12_server_flight())]);
        let witness = TestServer::start(vec![]);
        let (fetcher, _) = behind(answers("a.test", &[NOT_LOCAL]), &witness, through(&proxy));

        let outcome = fetcher.fetch(&url("https://a.test/p"), TEXT);

        match &outcome {
            Fetched::Tls { detail, via } => {
                assert!(detail.contains("UnknownIssuer"), "{detail}");
                assert_eq!(via.as_deref(), Some(shown(&proxy, "HTTPS_PROXY").as_str()));
            }
            other => panic!("expected a TLS failure naming the proxy, got {other:?}"),
        }
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert_eq!(connects[0].target, "a.test:443");
        assert!(witness.connections().is_empty());
    }

    /// `hop_failure` on a proxied route, pure: every `HopError` has its outcome and every one that
    /// can names the proxy. A refusal of a name's local answer is `proxied`; a literal's is the
    /// direct kind.
    #[test]
    fn every_hop_error_on_a_proxied_hop_names_the_proxy_and_a_refusal_says_whose() {
        let via = "127.0.0.1:9090 (HTTPS_PROXY)";
        let named = url("https://example.com/");
        let literal = url("http://10.0.0.1/");
        let (address, range, what) = refusal_of("10.0.0.1");
        let budget = Duration::from_secs(30);
        let cases = [
            (
                HopError::Dns {
                    detail: "no such host".to_string(),
                },
                Fetched::Connect {
                    detail: "could not resolve the proxy's host: no such host".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (
                HopError::Connect {
                    detail: "refused".to_string(),
                },
                Fetched::Connect {
                    detail: "refused".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (
                HopError::ProxyRefused {
                    detail: "proxy server responded 403/403".to_string(),
                },
                Fetched::ProxyRefused {
                    via: via.to_string(),
                    detail: "proxy server responded 403/403".to_string(),
                },
            ),
            (
                HopError::Tls {
                    detail: "bad certificate".to_string(),
                },
                Fetched::Tls {
                    detail: "bad certificate".to_string(),
                    via: Some(via.to_string()),
                },
            ),
            (
                HopError::Timeout,
                Fetched::Timeout {
                    after: budget,
                    via: Some(via.to_string()),
                },
            ),
            (
                HopError::Protocol {
                    detail: "bad head".to_string(),
                },
                Fetched::Protocol {
                    detail: "bad head".to_string(),
                    via: Some(via.to_string()),
                },
            ),
        ];

        for (error, expected) in cases {
            assert_eq!(
                hop_failure(error.clone(), &named, budget, Some(via)),
                expected,
                "{error}"
            );
        }
        let blocked = HopError::Blocked {
            address,
            range,
            what,
        };
        assert_eq!(
            hop_failure(blocked.clone(), &named, budget, Some(via)),
            Fetched::Blocked {
                host: "example.com".to_string(),
                address,
                range,
                what,
                proxied: true,
            },
            "a name's local answer"
        );
        assert_eq!(
            hop_failure(blocked.clone(), &literal, budget, Some(via)),
            Fetched::Blocked {
                host: "10.0.0.1".to_string(),
                address,
                range,
                what,
                proxied: false,
            },
            "a literal meets the guard as on a direct hop"
        );
        assert_eq!(
            hop_failure(blocked.clone(), &named, budget, None),
            Fetched::Blocked {
                host: "example.com".to_string(),
                address,
                range,
                what,
                proxied: false,
            },
            "a direct hop"
        );
        // The direct wrapper is the same function with no route.
        for error in [
            blocked,
            HopError::Timeout,
            HopError::Dns {
                detail: "d".to_string(),
            },
        ] {
            assert_eq!(
                direct_failure(error.clone(), &named, budget),
                hop_failure(error, &named, budget, None)
            );
        }
    }

    // ---- the pure pieces ---------------------------------------------------------------------

    #[test]
    fn a_content_type_is_read_into_its_essence_and_charset() {
        let read = |value: &str| {
            let parsed = parse_content_type(value);
            (parsed.essence, parsed.charset)
        };
        let some = |text: &str| Some(text.to_string());

        assert_eq!(read("text/html"), ("text/html".to_string(), None));
        assert_eq!(
            read("text/html; charset=UTF-8"),
            ("text/html".to_string(), some("UTF-8"))
        );
        assert_eq!(
            read("  Text/HTML ;CHARSET = utf-8 "),
            ("text/html".to_string(), some("utf-8")),
            "case, spaces around the name and the value"
        );
        assert_eq!(
            read("text/html;charset=\"iso-8859-1\""),
            ("text/html".to_string(), some("iso-8859-1")),
            "quotes are removed"
        );
        assert_eq!(
            read("multipart/x; boundary=\"a;charset=wrong\"; charset=utf-8"),
            ("multipart/x".to_string(), some("utf-8")),
            "a semicolon inside quotes does not end a value"
        );
        assert_eq!(
            read("text/html; boundary=x; charset=latin1; charset=utf-8"),
            ("text/html".to_string(), some("latin1")),
            "the first charset wins"
        );
        assert_eq!(
            read("text/html; xcharset=utf-8; charsets=y"),
            ("text/html".to_string(), None),
            "only a parameter named charset"
        );
        assert_eq!(
            read("text/html; charset="),
            ("text/html".to_string(), None),
            "an empty value is none"
        );
        assert_eq!(
            read("text/html; charset=\"\\\"x\\\"\""),
            ("text/html".to_string(), some("\"x\"")),
            "an escape inside quotes"
        );
        assert_eq!(
            read("text/html; charset=\"unterminated"),
            ("text/html".to_string(), some("unterminated")),
            "an unterminated quote takes the rest"
        );
        assert_eq!(read(""), (String::new(), None));
        assert_eq!(read("; charset=utf-8"), (String::new(), some("utf-8")));
        assert_eq!(read("html"), ("html".to_string(), None));
    }

    /// No input makes the parameter reader loop or panic: every iteration consumes a byte.
    #[test]
    fn the_content_type_reader_is_total_over_hostile_headers() {
        for hostile in [
            ";",
            ";;;;",
            "=;=;=",
            "a/b;=",
            "a/b; =x",
            "a/b; \"",
            "a/b; \\",
            "a/b; charset",
            "a/b; charset;",
            "a/b; charset=\"",
            "a/b; é=ü; charset=é",
            &";=".repeat(10_000),
            &"a/b; x=\"".repeat(1_000),
        ] {
            let _ = parse_content_type(hostile);
        }
    }

    /// §3.4's table, row for row.
    #[test]
    fn the_type_table_treats_html_as_html_text_as_text_and_everything_else_as_refused() {
        for html in ["text/html", "application/xhtml+xml"] {
            assert_eq!(classify_type(html), Some(Treatment::Html), "{html}");
        }
        for text in [
            "text/plain",
            "text/css",
            "text/csv",
            "text/xml",
            "text/markdown",
            "application/json",
            "application/ld+json",
            "application/vnd.api+json",
            "application/xml",
            "application/atom+xml",
            "application/rss+xml",
            "application/javascript",
            "application/ecmascript",
            "application/yaml",
            "application/x-yaml",
            "application/toml",
        ] {
            assert_eq!(classify_type(text), Some(Treatment::Text), "{text}");
        }
        for refused in [
            "image/png",
            "image/svg+xml",
            "audio/mpeg",
            "video/mp4",
            "font/woff2",
            "application/pdf",
            "application/octet-stream",
            "application/zip",
            "application/gzip",
            "application/x-www-form-urlencoded",
            "application/+json",
            "application/+xml",
            "multipart/form-data",
            "html",
            "*/*",
        ] {
            assert_eq!(classify_type(refused), None, "{refused}");
        }
    }

    #[test]
    fn charset_labels_are_the_eight_of_the_spec_without_regard_to_case() {
        for label in [
            "utf-8", "UTF-8", "utf8", "Utf8", "us-ascii", "ASCII", "ascii",
        ] {
            assert_eq!(charset_of(Some(label)), Ok(Charset::Utf8), "{label}");
        }
        for label in [
            "iso-8859-1",
            "ISO-8859-1",
            "latin1",
            "Latin1",
            "windows-1252",
            "Windows-1252",
            "cp1252",
        ] {
            assert_eq!(charset_of(Some(label)), Ok(Charset::Windows1252), "{label}");
        }
        assert_eq!(charset_of(None), Ok(Charset::Utf8), "absent means UTF-8");
        for label in [
            "shift_jis",
            "Shift_JIS",
            "gbk",
            "utf-16",
            "big5",
            "euc-kr",
            "latin2",
            "x",
        ] {
            assert_eq!(
                charset_of(Some(label)),
                Err(label.to_string()),
                "{label}, as written"
            );
        }
    }

    #[test]
    fn windows_1252_is_latin_1_outside_its_32_entries_and_spot_checks_inside_them() {
        assert_eq!(WINDOWS_1252_C1.len(), 32);
        assert_eq!(windows_1252(b'A'), 'A');
        assert_eq!(windows_1252(0x7F), '\u{7F}');
        assert_eq!(windows_1252(0xA0), '\u{A0}');
        assert_eq!(windows_1252(0xE9), '\u{E9}');
        assert_eq!(windows_1252(0xFF), '\u{FF}');
        for (byte, expected) in [
            (0x80, '\u{20AC}'),
            (0x85, '\u{2026}'),
            (0x91, '\u{2018}'),
            (0x92, '\u{2019}'),
            (0x93, '\u{201C}'),
            (0x94, '\u{201D}'),
            (0x95, '\u{2022}'),
            (0x96, '\u{2013}'),
            (0x97, '\u{2014}'),
            (0x99, '\u{2122}'),
            (0x9F, '\u{0178}'),
        ] {
            assert_eq!(windows_1252(byte), expected, "{byte:#x}");
        }
        // The five undefined bytes are the C1 controls of the same value (WHATWG), so they are
        // removed with the other controls once the text is cleaned.
        for byte in [0x81u8, 0x8D, 0x8F, 0x90, 0x9D] {
            assert_eq!(u32::from(windows_1252(byte)), u32::from(byte), "{byte:#x}");
            assert!(windows_1252(byte).is_control());
        }
        let decoded = decode(&[0x41, 0x81, 0x42], Charset::Windows1252);
        assert_eq!(clean_text(&decoded), "AB");
    }

    #[test]
    fn decoding_drops_one_leading_byte_order_mark_and_nothing_else() {
        assert_eq!(decode(b"\xEF\xBB\xBFabc", Charset::Utf8), "abc");
        assert_eq!(decode(b"\xEF\xBB\xBFabc", Charset::Windows1252), "abc");
        assert_eq!(
            decode(b"abc\xEF\xBB\xBF", Charset::Utf8),
            "abc\u{FEFF}",
            "only a leading one"
        );
        assert_eq!(
            decode(b"\xEF\xBB\xBF\xEF\xBB\xBFx", Charset::Utf8),
            "\u{FEFF}x",
            "only one"
        );
        assert_eq!(decode(b"", Charset::Utf8), "");
        assert_eq!(decode(b"\xFF\xFE", Charset::Utf8), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn clean_text_removes_controls_and_normalizes_line_breaks() {
        assert_eq!(clean_text("a\r\nb"), "a\nb");
        assert_eq!(clean_text("a\rb"), "a\nb");
        assert_eq!(clean_text("a\r\r\nb"), "a\n\nb", "a lone CR, then CRLF");
        assert_eq!(clean_text("a\n\rb"), "a\n\nb", "LF then a lone CR");
        assert_eq!(clean_text("a\tb\nc"), "a\tb\nc");
        assert_eq!(clean_text("\x1b[31mred\x1b[0m"), "[31mred[0m");
        assert_eq!(clean_text("a\0b\x07c\x7fd"), "abcd");
        assert_eq!(clean_text("a\u{80}b\u{85}c\u{9B}d\u{9F}e"), "abcde", "C1");
        assert_eq!(
            clean_text("caf\u{e9} \u{2028} \u{FEFF} \u{200B} \u{FFFD}"),
            "caf\u{e9} \u{2028} \u{FEFF} \u{200B} \u{FFFD}",
            "format and separator characters are not controls"
        );
        assert_eq!(clean_text(""), "");
    }

    #[test]
    fn untyped_bodies_are_html_only_by_their_first_tag() {
        for html in [
            "<!doctype html>",
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\">",
            "  \n\t<html>",
            "<HTML lang=en>",
            "\u{FEFF}<!doctype html>",
        ] {
            assert!(looks_like_html(html.as_bytes()), "{html:?}");
        }
        assert!(
            looks_like_html(b"\xEF\xBB\xBF \n<html>"),
            "a BOM, then whitespace"
        );
        for text in [
            "",
            "   ",
            "hello <html>",
            "<htm>",
            "<!doctype xml>",
            "<p>no root</p>",
            "<!doctype",
            "{\"html\": true}",
        ] {
            assert!(!looks_like_html(text.as_bytes()), "{text:?}");
        }
    }

    #[test]
    fn a_link_target_is_the_href_joined_to_the_base_and_short() {
        let base = crate::url::parse("http://a.test/dir/page?q=1").expect("a URL");

        assert_eq!(
            link_target(&base, "next"),
            Some("http://a.test/dir/next".to_string())
        );
        assert_eq!(
            link_target(&base, "/abs"),
            Some("http://a.test/abs".to_string())
        );
        assert_eq!(
            link_target(&base, "#frag"),
            Some("http://a.test/dir/page?q=1".to_string()),
            "a fragment-only href is the page's own URL"
        );
        assert_eq!(
            link_target(&base, "https://b.test/x#y"),
            Some("https://b.test/x".to_string())
        );
        assert_eq!(link_target(&base, "mailto:a@b.test"), None);
        assert_eq!(link_target(&base, "javascript:alert(1)"), None);
        assert_eq!(link_target(&base, "http://user:pw@b.test/"), None);
        assert_eq!(
            link_target(&base, &format!("/{}", "x".repeat(MAX_LINK_URL_BYTES))),
            None
        );
        let just_fits = format!(
            "/{}",
            "x".repeat(MAX_LINK_URL_BYTES - "http://a.test/".len())
        );
        assert_eq!(
            link_target(&base, &just_fits).map(|url| url.len()),
            Some(MAX_LINK_URL_BYTES),
            "exactly the limit is printed"
        );
    }

    // ---- the redirect rules, pure (webfetch.md §4) -------------------------------------------

    fn url(text: &str) -> FetchUrl {
        crate::url::parse(text).unwrap_or_else(|reason| panic!("{text}: {reason}"))
    }

    /// `redirect` with the redirect from `from` to `location`, as the loop calls it.
    fn decide(requested: &str, from: &str, location: &str, followed: u32) -> Redirect {
        redirect(&url(requested), url(from), 302, Some(location), followed)
    }

    fn followed_to(decision: Redirect) -> FetchUrl {
        match decision {
            Redirect::Follow(next) => next,
            Redirect::Stop(outcome) => panic!("expected the redirect to be followed: {outcome:?}"),
        }
    }

    fn stopped_with(decision: Redirect) -> Fetched {
        match decision {
            Redirect::Stop(outcome) => outcome,
            Redirect::Follow(next) => panic!("expected the redirect to stop: {next:?}"),
        }
    }

    /// The default-port pair that makes a redirect worth following (webfetch.md §4): `http` to
    /// `https` on the same host, each on its own default port, from a URL asked for on either.
    #[test]
    fn a_redirect_inside_the_scope_of_the_url_asked_for_is_followed() {
        for (requested, from, location, next) in [
            (
                "http://a.test/x",
                "http://a.test/x",
                "https://a.test/x",
                "https://a.test/x",
            ),
            (
                "https://a.test/x",
                "https://a.test/x",
                "/y?q=1",
                "https://a.test/y?q=1",
            ),
            (
                "http://a.test:8080/",
                "http://a.test:8080/",
                "https://a.test:8080/",
                "https://a.test:8080/",
            ),
            (
                "http://a.test/",
                "http://a.test/",
                "//a.test/z",
                "http://a.test/z",
            ),
        ] {
            assert_eq!(
                followed_to(decide(requested, from, location, 0)),
                url(next),
                "{requested} -> {location}"
            );
        }
    }

    /// Another host, or a port the approval does not cover, is returned with its target parsed
    /// and nothing requested (coordinator ruling R4).
    #[test]
    fn a_redirect_outside_the_scope_of_the_url_asked_for_is_returned() {
        for (requested, from, location, to) in [
            (
                "https://a.test/",
                "https://a.test/",
                "https://www.a.test/",
                "https://www.a.test/",
            ),
            (
                "https://a.test/",
                "https://a.test/",
                "https://b.test/",
                "https://b.test/",
            ),
            (
                "https://a.test/",
                "https://a.test/",
                "https://a.test:8443/",
                "https://a.test:8443/",
            ),
            (
                "https://a.test/",
                "https://a.test/",
                "http://a.test:8080/",
                "http://a.test:8080/",
            ),
            (
                "http://a.test:8080/",
                "http://a.test:8080/",
                "http://a.test/",
                "http://a.test/",
            ),
            (
                "http://a.test:8080/",
                "http://a.test:8080/",
                "http://a.test:8081/",
                "http://a.test:8081/",
            ),
            (
                "https://a.test/",
                "https://a.test/",
                "http://127.0.0.1/",
                "http://127.0.0.1/",
            ),
        ] {
            assert_eq!(
                stopped_with(decide(requested, from, location, 0)),
                Fetched::Redirected {
                    from: url(from),
                    to: url(to),
                    status: 302
                },
                "{requested} -> {location}"
            );
        }
    }

    /// The rule is `covers` on **the URL asked for**, never the previous hop, so a chain cannot
    /// walk off the approved ports one hop at a time. `http://a.test:443/` pins `a.test:443`; its
    /// redirect to `https://a.test/` is covered (443 is that scheme's default), and from there a
    /// redirect to `http://a.test/` (port 80) is not, though the previous hop's own scope, `a.test`,
    /// would cover it. Not reachable through the loop on the test server's ephemeral port, where
    /// every covered hop has the same scope; hence a test on the rules themselves.
    #[test]
    fn a_chain_cannot_walk_off_the_approved_ports_one_hop_at_a_time() {
        let requested = "http://a.test:443/start";
        let first_hop = "https://a.test/one";

        assert_eq!(
            followed_to(decide(requested, requested, first_hop, 0)),
            url(first_hop),
            "the first hop is inside the approval"
        );
        assert!(
            url(first_hop).covers(&url("http://a.test/two")),
            "the premise: the previous hop would cover the second target"
        );
        assert_eq!(
            stopped_with(decide(requested, first_hop, "http://a.test/two", 1)),
            Fetched::Redirected {
                from: url(first_hop),
                to: url("http://a.test/two"),
                status: 302,
            },
            "the second is judged against the URL asked for, and returned"
        );
    }

    /// The order of the rules: a `Location` the parser refuses is a `BadRedirect` even past the
    /// limit; a target outside the scope is returned even past the limit; only a target that would
    /// be followed counts against `MAX_REDIRECTS`.
    #[test]
    fn the_limit_counts_only_redirects_that_would_be_followed() {
        let here = "https://a.test/";

        assert_eq!(
            followed_to(decide(here, here, "/next", MAX_REDIRECTS - 1)),
            url("https://a.test/next"),
            "the fifth redirect is followed"
        );
        assert_eq!(
            stopped_with(decide(here, here, "/next", MAX_REDIRECTS)),
            Fetched::TooManyRedirects { last: url(here) },
            "the sixth is not"
        );
        assert!(
            matches!(
                stopped_with(decide(here, here, "file:///etc/passwd", MAX_REDIRECTS)),
                Fetched::BadRedirect { .. }
            ),
            "a refused Location is reported as that, not as too many"
        );
        assert!(
            matches!(
                stopped_with(decide(here, here, "https://b.test/", MAX_REDIRECTS)),
                Fetched::Redirected { .. }
            ),
            "an uncovered target is returned so the model can fetch it, not counted"
        );
    }

    #[test]
    fn a_redirect_without_a_usable_location_stops_with_the_reason() {
        let here = url("https://a.test/");

        let none = stopped_with(redirect(&here, here.clone(), 301, None, 0));
        let blank = stopped_with(redirect(&here, here.clone(), 301, Some(" \t"), 0));
        let refused = stopped_with(redirect(&here, here.clone(), 301, Some("ftp://a.test/"), 0));

        assert_eq!(
            none,
            Fetched::BadRedirect {
                from: here.clone(),
                location: String::new(),
                reason: "the redirect has no Location header".to_string(),
            }
        );
        assert_eq!(
            blank,
            Fetched::BadRedirect {
                from: here.clone(),
                location: " \t".to_string(),
                reason: "the redirect's Location header is empty".to_string(),
            }
        );
        assert_eq!(
            refused,
            Fetched::BadRedirect {
                from: here,
                location: "ftp://a.test/".to_string(),
                reason: crate::url::UrlRefusal::Scheme.to_string(),
            }
        );
    }

    #[test]
    fn five_statuses_are_redirects_and_no_other_is() {
        for status in [301u16, 302, 303, 307, 308] {
            assert!(is_redirect(status), "{status}");
        }
        for status in [200u16, 204, 300, 304, 305, 306, 309, 310, 400, 404, 500] {
            assert!(!is_redirect(status), "{status}");
        }
    }
}
