//! One pinned hop over `ureq`, direct or proxied (webfetch.md §5.5, §5.8): the `PinnedResolver`,
//! the one function that builds the agent's config (Global Constraint 17) and the capped body
//! reader.
//!
//! **What "pinned" means.** [`resolve_and_vet`](crate::resolve::resolve_and_vet) has already
//! classified every address of the host; [`send`] hands them to a fresh `ureq::Agent` through a
//! [`PinnedResolver`] that answers one host with exactly that set and refuses every other. So no
//! second DNS answer can arrive between the check and the connect, and if `ureq`'s idea of the
//! host ever differed from the parser's, the resolver refuses instead of connecting: a parser
//! disagreement fails closed (webfetch.md §5.5 step 2).
//!
//! **A proxied hop** ([`send_via_proxy`], webfetch.md §5.8, Task 6b) pins differently, because
//! `ureq` resolves differently: it connects to the proxy, resolving the proxy's host through the
//! agent's own resolver, and writes `CONNECT host:port` with the target's name, which it never
//! resolves (`resolve_target` is false and no `NO_PROXY` list exists, so `run.rs:372-387` hands the
//! connector an empty address set). So the `PinnedResolver` of a proxied hop is pinned to the
//! *proxy's* host and addresses, and refuses every other host, the target included: if `ureq` ever
//! asked for the target, its proxied behaviour would have changed and the hop fails closed. Each row
//! of §5.8's "How `ureq` 3.4.0 does it" table has a loopback test against a fake `CONNECT` proxy
//! below, the regression net for a `cargo update -p ureq`.
//!
//! **The configuration is load-bearing** (Global Constraint 17), each line pinned by its own unit
//! test on [`agent_config`], the one function that builds it: the proxy is `None` on a direct hop
//! and the route's endpoint on a proxied one ([`proxied_config`]), and never
//! `Proxy::try_from_env()`, which `Config::default()` reads and would put the connect outside any
//! check this crate made; `max_redirects(0)` (a redirect is the model's decision, §4);
//! `http_status_as_error(false)` (a 404 is a response); `timeout_global(remaining budget)`; the
//! user agent of §3.6. A fresh `Agent` per hop means no connection is pooled across hops or calls.
//!
//! **TLS is load-bearing too, though no line sets it** (R1 review, 2026-10-02; the tests are the R1
//! fix of the same day). The `TlsConfig` stays `ureq`'s default: the web roots, verification on, SNI
//! on, the `rustls` provider. As first built nothing in the suite would fail if that were weakened
//! (`disable_verification(true)`, a connector that does not verify), because every TLS test answered
//! the hello with plaintext or an alert. Three kinds of test pin it now, on both routes: the config's
//! own fields ([`agent_config`] and [`proxied_config`]); the name rustls puts in the `ClientHello`,
//! read off the bytes a raw server heard, on a direct hop and inside a `CONNECT` tunnel; and a
//! recorded TLS 1.2 server flight replayed from a raw server, which the production config must
//! refuse as `UnknownIssuer`, and which, with a test CA trusted, is refused for its name
//! (`testserver::tls12_server_flight`).
//!
//! **The deadline is absolute here, and `ureq`'s own is not** (found while writing the tests, and
//! the reason this file builds a connector chain instead of using `DefaultConnector`). The plan's
//! mechanism, `timeout_global(remaining budget)`, is relative: `ureq` gives each blocking read what
//! remains of it, and nothing else looks at the clock. Two measured consequences, each reproduced
//! by a test below:
//!
//! - once the budget is spent, `NextTimeout::not_zero` gives a read that *begins* after it a full
//!   second instead (`ureq-3.4.0/src/timings.rs:198-206`), and every read after that one, so a
//!   body that keeps dripping is read to its end: 100 pieces 50 ms apart were read in full against
//!   a 300 ms budget by a reader that had stalled past it;
//! - the TLS handshake is worse: `TransportAdapter` keeps one `NextTimeout` for the whole
//!   handshake (`unversioned/transport/io.rs:13-17`), so every read in it gets the *initial*
//!   remaining time, and a server that sends a valid record header and then one byte every 100 ms
//!   held a `timeout_global(1.5 s)` fetch for over twelve seconds. No timing is needed for that.
//!
//! So [`DeadlineConnector`] wraps the connection, below TLS, in a transport that enforces one
//! absolute deadline on every read and write: the handshake, the head and the body all go through
//! it, on a direct hop and a proxied one alike. `timeout_global` stays (Global Constraint 17); it
//! is the first line, and this is the backstop that makes the 30 seconds of webfetch.md §3.5 true
//! against a server that does not cooperate.
//!
//! **The bytes are bounded here too, because the body caps do not bound them** (R1 fix D,
//! 2026-10-02). [`read_capped`] caps payload: the decoded bytes, and the bytes on the wire after
//! `ureq` has taken the framing off. Everything that is not payload is in neither count, and
//! `ureq` reads all of it with no limit of its own: the trailer lines after the last chunk
//! (`ureq-proto-0.6.1/src/chunk.rs:144-177`), any number of `1xx` interim responses before the head
//! (`ureq-proto-0.6.1/src/client/recvresp.rs:39-62`), and chunk lines that are 25 bytes around one
//! byte of payload. A probe read 20 MB of trailers to the last byte. The [`DeadlineTransport`] that
//! holds the clock sees every read, so it holds a count too: it adds up what each read put into the
//! buffer, and once a connection has delivered more than [`MAX_HOP_RAW_BYTES`] it fails the next
//! read ([`ByteBudget`]). The count is taken below TLS, so on `https` it is of encrypted bytes,
//! handshake included, and the budget has room for that (`constants.rs` derives it). Each hop has
//! its own connector and so its own count, and a proxied hop is one socket and one count: the
//! transport of its proxy leg also counts the proxy's answer to the `CONNECT`.
//!
//! What a hit becomes is decided where it is read. In a body, or in the trailers after it,
//! [`read_capped`] ends the read as a body cap does: what was decoded is the page, flagged
//! (webfetch.md §3.5). Before a head is complete there is no page to keep, and it is a `Protocol`
//! failure ([`hop_error`]).

use std::fmt;
use std::io::{self, Read};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use ureq::http;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver as UreqResolver};
use ureq::unversioned::transport::time::Duration as UreqDuration;
use ureq::unversioned::transport::{
    Buffers, ConnectProxyConnector, ConnectionDetails, Connector, NextTimeout, RustlsConnector,
    TcpConnector, Transport,
};
use ureq::{Error, Timeout};

use crate::constants::{MAX_HOP_RAW_BYTES, MAX_RESOLVED_ADDRS};
use crate::proxy::Endpoint;
use crate::resolve::HopError;
use crate::url::FetchUrl;

/// The `User-Agent` of every request (webfetch.md §3.6): honest about what it is, in the posture
/// claude-code takes.
///
/// PROVENANCE: claude-code identifies itself as `Claude-User` "so site operators can recognize
/// and allowlist" it (`CHANGELOG.md:3589`); the shape `product/version (note; +url)` is the
/// convention search crawlers publish. The version and the repository come from the workspace
/// package, so this never drifts from `Cargo.toml`.
const USER_AGENT: &str = concat!(
    "hephaestus-webfetch/",
    env!("CARGO_PKG_VERSION"),
    " (user-initiated; +",
    env!("CARGO_PKG_REPOSITORY"),
    ")"
);

/// The `Accept` of every request, verbatim (webfetch.md §3.6): a server that can answer in
/// markdown should.
///
/// PROVENANCE: opencode's markdown preference, `webfetch.ts:55-56`.
const ACCEPT: &str =
    "text/markdown, text/html;q=0.9, text/plain;q=0.8, application/json;q=0.7, */*;q=0.1";

/// How many bytes one read of a response body asks for. A buffer size, not a limit: the limit is
/// the caller's `cap`, and the deadline is the transport's (`DeadlineTransport`).
const READ_CHUNK: usize = 32 * 1024;

/// Answers a lookup for `host` with exactly `addrs`; refuses any other host (webfetch.md §5.5).
///
/// `host` is spelled the way `http`'s `Authority::host()` spells it, which is how `ureq` asks:
/// an IPv6 literal keeps its brackets (`http-1.5.0/src/uri/authority.rs:435-440`), and
/// [`FetchUrl::host_key`] renders it the same way. On a direct hop it is the approved host and the
/// vetted addresses; on a proxied hop it is the proxy's host and addresses
/// ([`Endpoint::host`]), since `ureq` resolves the proxy through the agent's resolver and never
/// the target (§5.8's table).
#[derive(Debug)]
pub(crate) struct PinnedResolver {
    host: String,
    addrs: Vec<SocketAddr>,
}

impl PinnedResolver {
    /// A resolver for `host`, spelled as `Authority::host()` spells it, and its addresses.
    pub(crate) fn new(host: impl Into<String>, addrs: Vec<SocketAddr>) -> PinnedResolver {
        PinnedResolver {
            host: host.into(),
            addrs,
        }
    }

    /// A resolver for the host of `url`.
    pub(crate) fn for_url(url: &FetchUrl, addrs: Vec<SocketAddr>) -> PinnedResolver {
        PinnedResolver::new(url.host_key(), addrs)
    }
}

/// The error a [`PinnedResolver`] gives for a host it was not pinned to. `ureq` carries it as
/// `Error::Other`, and [`hop_error`] prints it.
#[derive(Debug)]
struct PinnedRefusal {
    asked: String,
    pinned: String,
}

impl fmt::Display for PinnedRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "refusing to resolve {}: this hop is pinned to {}",
            self.asked, self.pinned
        )
    }
}

impl std::error::Error for PinnedRefusal {}

impl UreqResolver for PinnedResolver {
    fn resolve(
        &self,
        uri: &http::Uri,
        _config: &ureq::config::Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, Error> {
        let asked = uri.authority().map(|authority| authority.host());
        if asked != Some(self.host.as_str()) {
            return Err(Error::Other(Box::new(PinnedRefusal {
                asked: asked.unwrap_or_default().to_string(),
                pinned: self.host.clone(),
            })));
        }
        if self.addrs.is_empty() {
            return Err(Error::HostNotFound);
        }
        // `ResolvedSocketAddrs` is a fixed array whose `push` indexes past its end: a panic inside
        // a tool (`ureq-proto-0.6.1/src/util.rs:160-163`). Never hand it more than it holds.
        let mut answer = self.empty();
        for addr in self.addrs.iter().take(MAX_RESOLVED_ADDRS) {
            answer.push(*addr);
        }
        Ok(answer)
    }
}

/// The one function that builds the agent's config (Global Constraint 17). `proxy` is `None` on a
/// direct hop and the route's endpoint on a proxied one ([`proxied_config`]).
///
/// `Config::builder()` starts from `Config::default()`, which reads `ALL_PROXY`, `HTTPS_PROXY` and
/// `HTTP_PROXY` (`ureq-3.4.0/src/config.rs:872`), so the `proxy` line below is not decoration:
/// without it, whatever the machine exports would put the connect outside every check this crate
/// made (webfetch.md §5.5 step 3).
pub(crate) fn agent_config(
    remaining: Duration,
    proxy: Option<ureq::Proxy>,
) -> ureq::config::Config {
    config_builder(remaining, proxy).build()
}

/// [`agent_config`]'s lines, before `build()`. Split out so that a test that needs one line more
/// (the TLS tests trust a test CA instead of the web roots) adds it to *these* lines and not to a
/// copy of them that could drift from them.
fn config_builder(
    remaining: Duration,
    proxy: Option<ureq::Proxy>,
) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
    ureq::config::Config::builder()
        .proxy(proxy)
        .max_redirects(0)
        .http_status_as_error(false)
        .timeout_global(Some(remaining))
        .user_agent(USER_AGENT)
        .accept(ACCEPT)
}

/// One GET to `url` over the vetted `addrs`, through a fresh `Agent`. Returns status, headers and
/// an unread body; never follows a redirect. `deadline` bounds the whole hop, the body included,
/// and [`MAX_HOP_RAW_BYTES`] bounds what its connection may deliver (R1 fix D, 2026-10-02).
pub(crate) fn send(
    url: &FetchUrl,
    addrs: Vec<SocketAddr>,
    deadline: Instant,
) -> Result<http::Response<ureq::Body>, HopError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HopError::Timeout);
    }
    send_through(
        url,
        agent_config(remaining, None),
        PinnedResolver::for_url(url, addrs),
        deadline,
    )
}

/// One GET to `url` through `endpoint`, whose host resolves to `proxy_addrs`: one proxied hop of
/// webfetch.md §5.8, beside [`send`]. Returns status, headers and an unread body; never follows a
/// redirect. `deadline` bounds the whole hop, the proxy leg, the tunnel, the target's TLS and the
/// body included, and [`MAX_HOP_RAW_BYTES`] bounds what its connection may deliver, the proxy's
/// answer to the `CONNECT` among it (R1 fix D, 2026-10-02).
///
/// `proxy_addrs` are the proxy's own addresses (`resolve_proxy_host`), unclassified: the proxy is
/// configuration (Global Constraint 25). The target is checked before this is called, by name and
/// by its local answer or, for a literal, by the guard, and it is never resolved here: the agent's
/// resolver is a [`PinnedResolver`] pinned to the proxy's host, and the target's name travels only
/// in the `CONNECT` line, for the proxy to resolve. Never retried direct (Global Constraint 24):
/// this function has no other route.
///
/// A failure is the hop's, as a [`HopError`] that does not name the proxy: `fetch.rs` knows the
/// route and adds it, as `Fetched`'s `via`. `ureq::Error::ConnectProxyFailed` (any answer but `200`
/// to the `CONNECT`, or none) is [`HopError::ProxyRefused`], with `ureq`'s own text.
pub(crate) fn send_via_proxy(
    url: &FetchUrl,
    endpoint: &Endpoint,
    proxy_addrs: Vec<SocketAddr>,
    deadline: Instant,
) -> Result<http::Response<ureq::Body>, HopError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HopError::Timeout);
    }
    send_through(
        url,
        proxied_config(remaining, endpoint),
        PinnedResolver::new(endpoint.host.clone(), proxy_addrs),
        deadline,
    )
}

/// The config of a proxied hop (Global Constraint 17): [`agent_config`] with `proxy(Some(..))` built
/// from the route's endpoint, which `ureq::Proxy::new` made with no `NO_PROXY` list and
/// `resolve_target` false, so `ureq` hands the target's name to the proxy and never resolves it
/// (§5.8's table). Never `Proxy::try_from_env()` and never a SOCKS `Proxy`: [`crate::proxy::endpoint`]
/// refuses one before an [`Endpoint`] exists.
pub(crate) fn proxied_config(remaining: Duration, endpoint: &Endpoint) -> ureq::config::Config {
    agent_config(remaining, Some(endpoint.proxy.clone()))
}

/// [`send`], with the config and the resolver given: the seam [`send_via_proxy`] and the tests that
/// wrap the resolver use. The agent is fresh, and dropped with the response's body. The connection
/// has the raw byte budget of production, [`MAX_HOP_RAW_BYTES`].
pub(crate) fn send_through(
    url: &FetchUrl,
    config: ureq::config::Config,
    resolver: impl UreqResolver,
    deadline: Instant,
) -> Result<http::Response<ureq::Body>, HopError> {
    send_through_with_budget(url, config, resolver, deadline, MAX_HOP_RAW_BYTES as u64)
}

/// [`send_through`], with the connection's raw byte budget given: the one place a budget other
/// than production's is made, so that a test of what a hit becomes can run at a small scale.
fn send_through_with_budget(
    url: &FetchUrl,
    config: ureq::config::Config,
    resolver: impl UreqResolver,
    deadline: Instant,
    raw_budget: u64,
) -> Result<http::Response<ureq::Body>, HopError> {
    send_with(config, resolver, deadline, raw_budget, |agent| {
        agent.get(url.as_string()).call()
    })
}

/// One request on a fresh `Agent` over `config`, `resolver` and this crate's connector chain, with
/// `raw_budget` the most raw bytes its connection may deliver: everything
/// [`send_through_with_budget`] does, with the request itself a parameter. `request` builds and
/// sends the one request on the agent it is handed, and a `ureq` failure of it is classified here
/// as a failure of the head. So a request that is not a `GET` (`post.rs`'s key-bearing POST) meets
/// the refusal of an unusable proxy, the absolute deadline and the byte budget from this one copy
/// of them.
pub(crate) fn send_with(
    config: ureq::config::Config,
    resolver: impl UreqResolver,
    deadline: Instant,
    raw_budget: u64,
    request: impl FnOnce(&ureq::Agent) -> Result<http::Response<ureq::Body>, Error>,
) -> Result<http::Response<ureq::Body>, HopError> {
    refuse_a_proxy_this_chain_cannot_use(&config)?;
    let agent = ureq::Agent::with_parts(config, connector(deadline, raw_budget), resolver);
    request(&agent).map_err(|error| hop_error(error, Phase::Head))
}

/// `DefaultConnector`'s chain with one stage added, so that `deadline` is absolute.
///
/// `ureq`'s default chain is, for the features this crate builds with: a guard that only warns
/// about a SOCKS proxy, [`ConnectProxyConnector`] (a `CONNECT` tunnel when the config names an
/// HTTP(S) proxy), [`TcpConnector`], [`RustlsConnector`] (TLS when the scheme is `https`), and a
/// guard that only warns about a missing TLS provider. This is the same chain without the two
/// warnings (this crate never builds a SOCKS proxy, Global Constraint 17, and never configures a
/// TLS provider) and with a [`DeadlineConnector`] between the socket and TLS, so that the
/// handshake runs under the deadline too.
///
/// webfetch.md §5.5 step 2 says "the default connector"; this is it, plus one stage that connects
/// to nothing and only watches the clock and counts bytes (R1 fix D, 2026-10-02: `raw_budget`, the
/// most raw bytes the connection may deliver). A `cargo update -p ureq` that adds a stage to the
/// default chain would not be picked up here, which the `ureq`-facing tests below are there to
/// notice (webfetch.md §5.5, "The semver caveat").
fn connector(deadline: Instant, raw_budget: u64) -> impl Connector {
    ().chain(ConnectProxyConnector::default())
        .chain(TcpConnector::default())
        .chain(DeadlineConnector {
            deadline,
            raw_budget,
        })
        .chain(RustlsConnector::default())
}

/// Fails the hop, with nothing sent, when the config names a proxy that is not an HTTP or HTTPS
/// `CONNECT` proxy.
///
/// `ureq`'s own chain panics on a SOCKS proxy when the `socks-proxy` feature is off, which is what
/// Global Constraint 17 means by "a SOCKS `Proxy` built in code panics" and why none is ever
/// built. This chain has no such guard, and without one `ConnectProxyConnector` ignores a SOCKS
/// proxy and `TcpConnector` connects to the target directly: a proxied hop silently made direct,
/// which Global Constraint 24 forbids. So the refusal is here, as an error instead of a panic.
fn refuse_a_proxy_this_chain_cannot_use(config: &ureq::config::Config) -> Result<(), HopError> {
    match config.proxy().map(ureq::Proxy::protocol) {
        None | Some(ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https) => Ok(()),
        Some(other) => Err(HopError::Protocol {
            detail: format!(
                "refusing to send through a {other:?} proxy: only http and https proxies are used"
            ),
        }),
    }
}

/// A connector stage that connects to nothing: it wraps the transport it is handed in a
/// [`DeadlineTransport`] that enforces `deadline` on every read and write, and counts the bytes its
/// reads deliver against `raw_budget` (R1 fix D, 2026-10-02). It is asked once for each transport a
/// hop makes, and each gets a count of its own.
#[derive(Debug)]
struct DeadlineConnector {
    deadline: Instant,
    raw_budget: u64,
}

impl<In: Transport> Connector<In> for DeadlineConnector {
    type Out = DeadlineTransport<In>;

    fn connect(
        &self,
        _details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        Ok(chained.map(|inner| DeadlineTransport {
            inner,
            deadline: self.deadline,
            budget: ByteBudget::new(self.raw_budget),
        }))
    }
}

/// A transport that refuses to wait past an absolute deadline: before every read and write it
/// either fails with `Error::Timeout(Timeout::Global)` or lowers the timeout it passes on to what
/// remains, whatever it was asked for. `ureq`'s own `maybe_await_input` runs on top of this: input
/// already buffered is still handed over after the deadline, and the next wait for the network
/// fails.
///
/// It counts too (R1 fix D, 2026-10-02). Around every read it measures how much the inner transport
/// put into its input buffer, adds that to the connection's [`ByteBudget`], and once the connection
/// has delivered more than the budget it fails the next read with [`RawBudgetExceeded`] instead of
/// making it. The measure is the growth of the buffer's unconsumed bytes (`Buffers::input`) across
/// the one call, which is what the call appended whatever the layers above had consumed before it.
/// Input already buffered is still handed over, as at the deadline. Only reads count: the request
/// is a few hundred bytes, and not what a flood is made of.
#[derive(Debug)]
struct DeadlineTransport<T> {
    inner: T,
    deadline: Instant,
    budget: ByteBudget,
}

impl<T: Transport> Transport for DeadlineTransport<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        let timeout = clamp_timeout(timeout, self.deadline, Instant::now())?;
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        // The budget before the clock: a connection that has delivered too much is over its budget
        // whatever time it is, and what a flood becomes should not depend on a race with the
        // deadline.
        self.budget.may_read()?;
        let timeout = clamp_timeout(timeout, self.deadline, Instant::now())?;
        let held = self.inner.buffers().input().len();
        let progress = self.inner.await_input(timeout)?;
        let appended = self.inner.buffers().input().len().saturating_sub(held);
        self.budget.count(appended);
        Ok(progress)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

/// What a wait may last, given `deadline` and the time `now`: an error once the deadline has
/// passed; otherwise `asked`, unless it is longer than what remains, never ends, or is zero (which
/// `ureq` reads as one second, `NextTimeout::not_zero`), in which case what remains, attributed to
/// the global deadline. Pure.
fn clamp_timeout(
    asked: NextTimeout,
    deadline: Instant,
    now: Instant,
) -> Result<NextTimeout, Error> {
    let remaining = deadline.saturating_duration_since(now);
    if remaining.is_zero() {
        return Err(Error::Timeout(Timeout::Global));
    }
    Ok(match asked.after {
        UreqDuration::Exact(after) if !after.is_zero() && after <= remaining => asked,
        UreqDuration::Exact(_) | UreqDuration::NotHappening => NextTimeout {
            after: UreqDuration::Exact(remaining),
            reason: Timeout::Global,
        },
    })
}

/// How many raw bytes one connection may deliver, and how many it has (R1 fix D, 2026-10-02). Pure:
/// [`DeadlineTransport`] is its only user.
///
/// The rule is checked before a read begins: [`may_read`](Self::may_read) fails once *more than*
/// `limit` bytes have been delivered. So a connection that delivers exactly `limit` bytes is whole
/// and is still asked for more (a body ended by the close ends in a read of nothing), the read that
/// carries it past `limit` is delivered, and the next is refused. A hop reads at most `limit` plus
/// one read, then, and a response that ends inside that last read is not cut. The count saturates,
/// so it cannot wrap round to under the limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ByteBudget {
    limit: u64,
    delivered: u64,
}

impl ByteBudget {
    /// A budget of `limit` bytes, none delivered.
    fn new(limit: u64) -> ByteBudget {
        ByteBudget {
            limit,
            delivered: 0,
        }
    }

    /// Whether a read may begin: not once more than `limit` bytes have been delivered.
    fn may_read(&self) -> Result<(), RawBudgetExceeded> {
        if self.delivered > self.limit {
            Err(RawBudgetExceeded { limit: self.limit })
        } else {
            Ok(())
        }
    }

    /// Notes that a read delivered `bytes` more.
    fn count(&mut self, bytes: usize) {
        self.delivered = self.delivered.saturating_add(bytes as u64);
    }
}

/// What a transport fails a read with once its connection has delivered more than its budget.
/// `ureq` carries it as `Error::Other`, the variant it keeps for the errors of bespoke connector
/// chains (`ureq-3.4.0/src/error.rs:171-182`), and passes it up unchanged, through its TLS stream
/// and its gzip reader (`body/gzip.rs:16-27`), which is what lets [`read_capped`] tell it from a
/// broken body and [`hop_error`] from a broken head.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RawBudgetExceeded {
    limit: u64,
}

impl RawBudgetExceeded {
    /// Whether `error` is this one, as `ureq` carried it up.
    fn is_in(error: &Error) -> bool {
        matches!(error, Error::Other(cause) if cause.is::<RawBudgetExceeded>())
    }

    /// What a failed hop says when this ended it in `phase`: the `Protocol` failure's detail.
    fn detail(&self, phase: Phase) -> String {
        let when = match phase {
            Phase::Head => "before the response head was complete",
            Phase::Body => "while the body was being read",
        };
        format!(
            "more than {} bytes arrived {when}: the raw byte budget of one hop",
            self.limit
        )
    }
}

impl fmt::Display for RawBudgetExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "more than {} bytes arrived on one connection: the raw byte budget of one hop",
            self.limit
        )
    }
}

impl std::error::Error for RawBudgetExceeded {}

impl From<RawBudgetExceeded> for Error {
    fn from(hit: RawBudgetExceeded) -> Error {
        Error::Other(Box::new(hit))
    }
}

/// Reads at most `cap + 1` decoded bytes, out of at most `cap + 1` bytes on the wire, and no more
/// than the connection's raw byte budget allows; reports whether more remained.
///
/// **The cap counts twice, and a third limit stands under both**, because a body can be large in
/// more than one way (webfetch.md §3.5).
///
/// - **Decoded bytes.** `ureq` decompresses inside the reader, so a small gzip body that expands to
///   gigabytes stops at the cap (webfetch.md §5.5 step 4).
/// - **Wire bytes** (R1 fix C, 2026-10-02): what comes off the connection, still compressed, with
///   any chunk framing already removed. A gzip stream of empty stored blocks decodes to no bytes
///   however long it is, so a cap on decoded bytes alone never stopped it: a server sending one
///   was read for 100 MB until the budget ended, bounded in memory and in time and in nothing
///   else, and the bandwidth is the user's. `ureq`'s own `limit` is this count and not the
///   decoded one: its `LimitReader` wraps the raw body source (`ureq-3.4.0/src/body/mod.rs:503-510`,
///   `limit.rs:21-36`) and sits *inside* the content decoder (`body/mod.rs:735`, `:753-760`), so it
///   counts what the decoder consumes. It fails the read with `Error::BodyExceedsLimit` when the
///   decoder asks for more after `limit` bytes (`limit.rs:23-25`), whether or not any more exists.
///   That is why `limit` is `cap + 1`: a body of exactly `cap` bytes on the wire leaves one byte of
///   the limit unspent and reads to its end, and a body of one byte more does not.
/// - **Raw bytes** (R1 fix D, 2026-10-02): everything the connection delivers, payload or not, up
///   to [`MAX_HOP_RAW_BYTES`], which the transport counts (`DeadlineTransport`). The two counts
///   above see payload only, after `ureq` has taken the framing off, so they never saw the trailer
///   lines after the last chunk, chunk lines 25 bytes long around one byte of payload, or anything
///   else that is framing. A hit comes up from the read as `RawBudgetExceeded`.
///
/// The returned bytes are at most `cap` long, and the flag is true exactly when a count passed its
/// limit. **A cap or budget hit is not an error:** each ends the read the same way, with whatever
/// was decoded by then and the flag, so the page it makes is the one a body over the decoded cap
/// makes (webfetch.md §3.5 says why this, and not a refusal). A raw budget hit may fall in the
/// body, where the page is what was read so far, or in the trailers after it, where the body is
/// whole and is kept: `ureq` does not say which part of a chunked message a read was in, so both
/// are the same outcome, flagged. A compressed body whose wire size is under its decoded size by
/// more than the format's own framing never reaches the wire cap before the decoded one. One gzip
/// could not shrink, stored blocks, costs 18 bytes of header and trailer and five of framing per
/// 65,535, so within about 400 bytes of the cap it is cut, and flagged, that much early.
///
/// The body is left partly read: dropping it closes the connection, which is the point.
pub(crate) fn read_capped(body: &mut ureq::Body, cap: usize) -> Result<(Vec<u8>, bool), HopError> {
    let limit = cap.saturating_add(1);
    let mut reader = body.with_config().limit(limit as u64).reader();
    let mut bytes = Vec::with_capacity(limit.min(READ_CHUNK));
    let mut chunk = vec![0u8; READ_CHUNK.min(limit)];
    let mut cut = false;
    while bytes.len() < limit {
        let want = chunk.len().min(limit - bytes.len());
        match reader.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(read) => bytes.extend_from_slice(&chunk[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => match Error::from(error) {
                // What `limit` raises when the wire count passes the cap (see above). This read
                // sets no other limit, so nothing else can raise it.
                Error::BodyExceedsLimit(_) => {
                    cut = true;
                    break;
                }
                // What the transport raises once the connection has delivered its raw budget.
                other if RawBudgetExceeded::is_in(&other) => {
                    cut = true;
                    break;
                }
                other => return Err(hop_error(other, Phase::Body)),
            },
        }
    }
    let more = cut || bytes.len() > cap;
    bytes.truncate(cap);
    Ok((bytes, more))
}

/// Which half of a hop an error came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Before the response head arrived: resolving, connecting, the TLS handshake, the request,
    /// the head.
    Head,
    /// After it, while the body was being read.
    Body,
}

/// Classifies one `ureq` error as a [`HopError`]. A pure function of the error and the phase.
///
/// **A TLS failure arrives as `Error::Io`, not `Error::Rustls`.** The handshake runs inside
/// rustls's `StreamOwned` read and write, which report a rustls error as
/// `io::Error::new(InvalidData, ..)`, and `ureq` carries that as `Error::Io`. Measured against a
/// self-signed certificate ("invalid peer certificate"), a plaintext reply to a hello ("received
/// corrupt message") and a fatal alert, all three were `Io` of kind `InvalidData`; a refused
/// connection stayed `ConnectionRefused` and a peer that closed at the hello stayed
/// `UnexpectedEof`. So before a response head, `InvalidData` is the TLS class. The `Error`
/// variants that name TLS are kept for the failures `ureq` raises itself.
///
/// **A raw budget hit before the head is complete is a `Protocol` failure** (R1 fix D,
/// 2026-10-02): [`RawBudgetExceeded`] arrives as `Error::Other`, and a response that needed more
/// than the budget of head, handshake and interim responses has no page to keep. [`read_capped`]
/// meets the same error after the head and does not come here: there it is a cut, not a failure.
///
/// `ureq::Error` is `#[non_exhaustive]`, so the compiler forces the last arm; it is the
/// "malformed response" class, which is also where a failure this crate did not foresee belongs.
fn hop_error(error: Error, phase: Phase) -> HopError {
    match &error {
        Error::Timeout(_) => HopError::Timeout,
        Error::HostNotFound => HopError::Dns {
            detail: "host not found".to_string(),
        },
        Error::Io(cause) => match (cause.kind(), phase) {
            (io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock, _) => HopError::Timeout,
            (io::ErrorKind::InvalidData, Phase::Head) => HopError::Tls {
                detail: cause.to_string(),
            },
            (_, Phase::Head) => HopError::Connect {
                detail: cause.to_string(),
            },
            (_, Phase::Body) => HopError::Protocol {
                detail: format!("the connection broke while the body was being read: {cause}"),
            },
        },
        Error::ConnectionFailed => HopError::Connect {
            detail: error.to_string(),
        },
        Error::ConnectProxyFailed(reason) => HopError::ProxyRefused {
            detail: reason.clone(),
        },
        Error::Tls(_) | Error::Rustls(_) | Error::Pem(_) | Error::TlsRequired => HopError::Tls {
            detail: error.to_string(),
        },
        Error::Other(cause) => HopError::Protocol {
            detail: match cause.downcast_ref::<RawBudgetExceeded>() {
                Some(hit) => hit.detail(phase),
                None => cause.to_string(),
            },
        },
        _ => HopError::Protocol {
            detail: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::{Arc, Mutex};

    use std::collections::VecDeque;

    use ureq::config::AutoHeaderValue;
    use ureq::tls::{Certificate, RootCerts, TlsConfig, TlsProvider};
    use ureq::unversioned::transport::LazyBuffers;

    use crate::constants::{MAX_BODY_BYTES, MAX_HOP_RAW_BYTES};
    use crate::proxy::{ProxyEndpoint, endpoint};
    use crate::testserver::{
        ConnectReply, Connection, ESTABLISHED, Framing, Reply, TLS12_TEST_CA_PEM, TestProxy,
        TestServer, client_hello_server_name, tls12_server_flight,
    };
    use crate::url::{ACCEPT_TABLE, Scheme, parse};

    /// A budget no test here meets by accident.
    const AMPLE: Duration = Duration::from_secs(20);

    fn ample() -> Instant {
        Instant::now() + AMPLE
    }

    fn config() -> ureq::config::Config {
        agent_config(Duration::from_secs(7), None)
    }

    // ---- the config: one test per line (Global Constraint 17) ---------------------------------

    /// `Config::builder()` starts from `Config::default()`, which reads the proxy variables, so
    /// on a machine that exports `HTTPS_PROXY` this is what the `proxy(None)` line is for. The
    /// test sets no variable (the crate forbids `unsafe`, and `set_var` is) and asserts `None`
    /// whatever the machine has.
    #[test]
    fn agent_config_has_no_proxy_on_a_direct_hop_whatever_the_machine_has() {
        assert!(config().proxy().is_none());
    }

    #[test]
    fn agent_config_follows_no_redirects() {
        assert_eq!(config().max_redirects(), 0);
    }

    #[test]
    fn agent_config_returns_an_error_status_as_a_response() {
        assert!(!config().http_status_as_error());
    }

    #[test]
    fn agent_config_sets_the_global_timeout_to_the_remaining_budget() {
        let timeouts = agent_config(Duration::from_millis(7_321), None).timeouts();

        assert_eq!(timeouts.global, Some(Duration::from_millis(7_321)));
    }

    #[test]
    fn agent_config_sends_the_webfetch_user_agent() {
        let expected = format!(
            "hephaestus-webfetch/{} (user-initiated; +{})",
            env!("CARGO_PKG_VERSION"),
            env!("CARGO_PKG_REPOSITORY")
        );

        match config().user_agent() {
            AutoHeaderValue::Provided(value) => assert_eq!(value.as_str(), expected),
            other => panic!("the user agent must be provided, not {other:?}"),
        }
        assert!(USER_AGENT.starts_with("hephaestus-webfetch/"));
        assert!(USER_AGENT.contains(" (user-initiated; +"));
        assert!(USER_AGENT.ends_with(')'));
    }

    #[test]
    fn agent_config_sends_the_webfetch_accept_string_verbatim() {
        match config().accept() {
            AutoHeaderValue::Provided(value) => assert_eq!(
                value.as_str(),
                "text/markdown, text/html;q=0.9, text/plain;q=0.8, application/json;q=0.7, */*;q=0.1"
            ),
            other => panic!("accept must be provided, not {other:?}"),
        }
    }

    /// The proxied hop (Task 6b) builds its own endpoint and asserts the rest; this pins only that
    /// the one function that builds the config passes the proxy it is given through untouched.
    #[test]
    fn agent_config_passes_the_given_proxy_through_unchanged() {
        let endpoint = ureq::Proxy::new("http://127.0.0.1:9090").expect("an http proxy");

        let config = agent_config(Duration::from_secs(1), Some(endpoint.clone()));

        assert_eq!(config.proxy(), Some(&endpoint));
        // Built by `Proxy::new` it carries no NO_PROXY list and resolves the target remotely, so
        // `ureq` hands the target's name to the proxy and never to the resolver (§5.8's table).
        assert!(!endpoint.resolve_target());
        let target: http::Uri = "http://a.test/".parse().expect("a uri");
        assert!(!endpoint.is_no_proxy(&target));
    }

    /// The raw hop budget is derived from two of `ureq`'s own numbers (R1 fix D, 2026-10-02,
    /// `constants::MAX_HOP_RAW_BYTES`): the head limit is its `max_response_header_size`, and the
    /// flood tests' "within one input buffer of the budget" is its `input_buffer_size`. No line of
    /// `agent_config` sets either, so each is `ureq`'s default, and this pins both: an update that
    /// moves one fails here, and the derivation is read again.
    #[test]
    fn agent_config_leaves_ureqs_head_limit_and_input_buffer_alone() {
        assert_eq!(config().max_response_header_size(), 64 * 1024);
        assert_eq!(config().input_buffer_size(), 128 * 1024);
    }

    // ---- the PinnedResolver, a pure call: no socket ---------------------------------------------

    /// `ureq` asks a resolver with the request's URI, a config and a timeout; this is that call.
    fn ask(resolver: &PinnedResolver, uri: &str) -> Result<ResolvedSocketAddrs, Error> {
        let uri: http::Uri = uri.parse().expect("a uri");
        let timeout = NextTimeout {
            after: UreqDuration::NotHappening,
            reason: Timeout::Global,
        };
        resolver.resolve(&uri, &config(), timeout)
    }

    fn socket(text: &str) -> SocketAddr {
        text.parse().expect("a socket address")
    }

    #[test]
    fn the_pinned_resolver_answers_its_host_and_refuses_another() {
        let pinned = vec![socket("93.184.216.34:443"), socket("93.184.216.35:443")];
        let resolver = PinnedResolver::new("a.test", pinned.clone());

        let answer = ask(&resolver, "https://a.test/page").expect("its own host");
        assert_eq!(&answer[..], &pinned[..], "exactly its addresses, in order");

        // Every other host is refused: a sibling, a subdomain and a name that merely ends or
        // starts like it. The address set was vetted for one host and answers for no other.
        for foreign in [
            "https://b.test/",
            "https://evil.a.test/",
            "https://a.test.evil/",
            "https://xa.test/",
        ] {
            match ask(&resolver, foreign) {
                Err(error @ Error::Other(_)) => {
                    let text = hop_error(error, Phase::Head).to_string();
                    assert!(text.contains("a.test"), "{text}");
                }
                refused => panic!("{foreign} should have been refused, got {refused:?}"),
            }
        }
    }

    #[test]
    fn the_pinned_resolver_refusal_names_the_host_asked_and_the_host_pinned() {
        let resolver = PinnedResolver::new("a.test", vec![socket("93.184.216.34:80")]);

        let error = ask(&resolver, "http://b.test/").expect_err("refused");

        assert_eq!(
            hop_error(error, Phase::Head),
            HopError::Protocol {
                detail: "refusing to resolve b.test: this hop is pinned to a.test".to_string()
            }
        );
    }

    /// `http`'s `Authority::host()` keeps an IPv6 literal's brackets (`http-1.5.0/src/uri/
    /// authority.rs:435-440`), which is how `ureq` asks, and `FetchUrl::host_key()` renders it the
    /// same way. A pure call, no socket (added 2026-10-02, design review).
    #[test]
    fn the_pinned_resolver_answers_an_ipv6_literal_host_spelled_with_brackets() {
        let url = parse("http://[2606:4700::1111]:8443/x").expect("an IPv6 URL");
        let pinned = vec![socket("[2606:4700::1111]:8443")];
        let resolver = PinnedResolver::for_url(&url, pinned.clone());

        let answer = ask(&resolver, &url.as_string()).expect("the pinned literal");
        assert_eq!(&answer[..], &pinned[..]);

        // Another literal is refused, and a bare spelling of the same one is not what `ureq` asks:
        // a resolver built that way fails closed, it does not guess.
        assert!(ask(&resolver, "http://[2606:4700::1112]:8443/").is_err());
        let bare = PinnedResolver::new("2606:4700::1111", pinned);
        assert!(ask(&bare, &url.as_string()).is_err());
    }

    #[test]
    fn the_pinned_resolver_never_hands_ureq_more_addresses_than_its_array_holds() {
        let many: Vec<SocketAddr> = (1..=40)
            .map(|i| socket(&format!("93.184.216.{i}:80")))
            .collect();
        let resolver = PinnedResolver::new("a.test", many.clone());

        let answer = ask(&resolver, "http://a.test/").expect("its own host");

        assert_eq!(answer.len(), MAX_RESOLVED_ADDRS);
        assert_eq!(
            &answer[..],
            &many[..MAX_RESOLVED_ADDRS],
            "the first ones, in order"
        );
    }

    /// `MAX_RESOLVED_ADDRS` is documented as `ureq`'s own array size. If `ureq` shrank its array
    /// below it, the loop above would panic inside `push`; if it grew it, the constant would
    /// understate what the connector accepts. This pins the equality the doc claims.
    #[test]
    fn max_resolved_addrs_is_the_size_of_ureqs_resolver_array() {
        let resolver = PinnedResolver::new("a.test", Vec::new());
        let mut array = resolver.empty();
        for _ in 0..MAX_RESOLVED_ADDRS {
            array.push(socket("93.184.216.34:80"));
        }
        assert_eq!(array.len(), MAX_RESOLVED_ADDRS);

        // One more does not fit: `push` indexes past the end and panics.
        let overflow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            array.push(socket("93.184.216.34:80"));
        }));
        assert!(
            overflow.is_err(),
            "ureq's array holds more than {MAX_RESOLVED_ADDRS}"
        );
    }

    #[test]
    fn a_pinned_resolver_with_no_addresses_says_host_not_found() {
        let resolver = PinnedResolver::new("a.test", Vec::new());

        let error = ask(&resolver, "http://a.test/").expect_err("nothing to answer with");

        assert!(matches!(error, Error::HostNotFound), "{error:?}");
        assert_eq!(
            hop_error(error, Phase::Head),
            HopError::Dns {
                detail: "host not found".to_string()
            }
        );
    }

    // ---- Task 2's accept table, as `http::Uri` -------------------------------------------------

    /// `ureq` builds every request from `http::Uri`, whose parser is stricter than this crate's:
    /// it rejects `<`, `>` and a backtick in a path (`http-1.5.0/src/uri/path.rs:418-455`). So a
    /// canonical form that did not parse would pass the gate and fail inside `ureq` after the
    /// human had approved it. Every canonical form of Task 2's accept table must parse, and the
    /// two parsers must agree on what they read (added 2026-10-02, design review).
    #[test]
    fn every_canonical_form_of_the_accept_table_parses_as_an_http_uri() {
        assert!(!ACCEPT_TABLE.is_empty());
        for &(input, canonical) in ACCEPT_TABLE {
            let url = parse(input).unwrap_or_else(|reason| panic!("{input:?}: {reason}"));
            assert_eq!(url.as_string(), canonical, "the table's own row");

            let uri: http::Uri = canonical.parse().unwrap_or_else(|error| {
                panic!("{canonical:?} (from {input:?}) is not an http::Uri: {error}")
            });

            let scheme = match url.scheme() {
                Scheme::Http => "http",
                Scheme::Https => "https",
            };
            assert_eq!(uri.scheme_str(), Some(scheme), "{canonical}");
            // `Authority::host()` keeps an IPv6 literal's brackets, as `host_key()` does.
            assert_eq!(uri.host(), Some(url.host_key().as_str()), "{canonical}");
            match uri.port_u16() {
                Some(port) => assert_eq!(port, url.port(), "{canonical}: the explicit port"),
                None => {
                    let default = match url.scheme() {
                        Scheme::Http => 80,
                        Scheme::Https => 443,
                    };
                    assert_eq!(
                        url.port(),
                        default,
                        "{canonical}: a missing port is the default"
                    );
                }
            }
            assert_eq!(
                uri.path_and_query().map(|target| target.as_str()),
                Some(url.request_target()),
                "{canonical}: the request target on the wire"
            );
        }
    }

    // ---- one hop against the test server -------------------------------------------------------

    /// `send` to `server`, for the host a request is *for*, over the server's own address.
    fn hop(
        server: &TestServer,
        host: &str,
        path: &str,
        budget: Duration,
    ) -> Result<http::Response<ureq::Body>, HopError> {
        send(
            &server.url(host, path),
            vec![server.addr()],
            Instant::now() + budget,
        )
    }

    fn drain(response: &mut http::Response<ureq::Body>) -> Vec<u8> {
        let (bytes, more) = read_capped(response.body_mut(), 10_000_000).expect("the whole body");
        assert!(!more);
        bytes
    }

    /// webfetch.md §5.5: "they assert that a fetch connects only where the resolver said". The URL
    /// names `a.test`, which resolves nowhere; the connection goes to the pinned address, and the
    /// request is *for* `a.test`.
    #[test]
    fn send_connects_only_where_the_resolver_said() {
        let server = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "hello"))]);

        let mut response = hop(&server, "a.test", "/p", AMPLE).expect("a response");

        assert_eq!(response.status(), 200);
        assert_eq!(drain(&mut response), b"hello");
        let connections = server.connections();
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].requests.len(), 1);
        assert_eq!(
            connections[0].requests[0].header("host"),
            Some(format!("a.test:{}", server.addr().port()).as_str())
        );
    }

    #[test]
    fn the_request_head_carries_the_user_agent_and_accept_and_nothing_else() {
        let server = TestServer::start(vec![("/page", Reply::new(200))]);

        let mut response = hop(&server, "a.test", "/page?q=a%20b", AMPLE).expect("a response");
        drain(&mut response);

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        let head = &requests[0];
        assert_eq!(head.method, "GET");
        assert_eq!(head.target, "/page?q=a%20b");
        assert_eq!(head.header("user-agent"), Some(USER_AGENT));
        assert_eq!(head.header("accept"), Some(ACCEPT));
        assert_eq!(head.header("accept-encoding"), Some("gzip"), "ureq's own");
        for forbidden in ["cookie", "authorization", "referer", "proxy-authorization"] {
            assert_eq!(head.header(forbidden), None, "{forbidden}: {}", head.raw);
        }
        // Nothing beyond the user agent, `Accept`, and `ureq`'s own `Host` and `Accept-Encoding`
        // (webfetch.md §3.6): the whole set, so a header `ureq` starts sending shows up here.
        let mut names = head.header_names();
        names.sort();
        assert_eq!(
            names,
            ["accept", "accept-encoding", "host", "user-agent"],
            "{}",
            head.raw
        );
    }

    /// A `302` comes back as a response: the model decides whether to follow it, and a redirect to
    /// another host is never requested (webfetch.md §4). Each of the five redirect statuses, with
    /// and without a body (`ureq` handles the two shapes in different branches), points at a
    /// second server that must see nothing.
    #[test]
    fn a_302_comes_back_as_a_response_not_followed() {
        for status in [301u16, 302, 303, 307, 308] {
            for with_body in [false, true] {
                let target =
                    TestServer::start(vec![("/landed", Reply::text(200, "text/plain", "x"))]);
                let location = format!("http://b.test:{}/landed", target.addr().port());
                let mut redirect = Reply::redirect(status, &location);
                if with_body {
                    redirect = redirect.piece("moved");
                }
                let origin = TestServer::start(vec![("/old", redirect)]);

                let response = hop(&origin, "a.test", "/old", AMPLE)
                    .unwrap_or_else(|error| panic!("{status} (body: {with_body}): {error}"));

                assert_eq!(response.status(), status, "returned, not followed");
                assert_eq!(
                    response
                        .headers()
                        .get("location")
                        .and_then(|value| value.to_str().ok()),
                    Some(location.as_str())
                );
                assert!(
                    target.connections().is_empty(),
                    "{status} (body: {with_body}): the redirect target saw a connection"
                );
                assert!(target.requests().is_empty());
                assert_eq!(origin.requests().len(), 1);
            }
        }
    }

    #[test]
    fn an_error_status_is_a_response_not_an_error() {
        let server = TestServer::start(vec![
            ("/missing", Reply::text(404, "text/html", "<h1>gone</h1>")),
            ("/broken", Reply::text(500, "text/plain", "oops")),
        ]);

        let mut missing = hop(&server, "a.test", "/missing", AMPLE).expect("a 404 is a response");
        let mut broken = hop(&server, "a.test", "/broken", AMPLE).expect("a 500 is a response");

        assert_eq!(missing.status(), 404);
        assert_eq!(drain(&mut missing), b"<h1>gone</h1>");
        assert_eq!(broken.status(), 500);
        assert_eq!(drain(&mut broken), b"oops");
    }

    /// Every hop is a fresh `Agent`: the server keeps connections alive, so a client that pooled
    /// across hops would show as one connection with two requests.
    #[test]
    fn each_hop_gets_a_fresh_agent_and_so_a_fresh_connection() {
        let server = TestServer::start(vec![("/one", Reply::text(200, "text/plain", "1"))]);

        for _ in 0..2 {
            let mut response = hop(&server, "a.test", "/one", AMPLE).expect("a response");
            // Read to the end: that is what would hand the connection back to a pool.
            assert_eq!(drain(&mut response), b"1");
            drop(response);
        }

        let connections = server.connections_settled();
        assert_eq!(connections.len(), 2, "one connection per hop");
        assert!(
            connections
                .iter()
                .all(|connection| connection.requests.len() == 1)
        );
    }

    /// A resolver that wraps the pinned one and records every host `ureq` asks it about.
    #[derive(Debug)]
    struct Recording {
        inner: PinnedResolver,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl UreqResolver for Recording {
        fn resolve(
            &self,
            uri: &http::Uri,
            config: &ureq::config::Config,
            timeout: NextTimeout,
        ) -> Result<ResolvedSocketAddrs, Error> {
            self.asked
                .lock()
                .expect("not poisoned")
                .push(uri.host().unwrap_or_default().to_string());
            self.inner.resolve(uri, config, timeout)
        }
    }

    /// The regression net for `cargo update -p ureq` (webfetch.md §5.5): on a direct hop `ureq`
    /// asks the agent's resolver exactly once, for the target's host and nothing else.
    #[test]
    fn ureq_asks_the_resolver_once_per_hop_and_only_for_the_approved_host() {
        let server = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "ok"))]);
        let url = server.url("a.test", "/p");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let resolver = Recording {
            inner: PinnedResolver::for_url(&url, vec![server.addr()]),
            asked: Arc::clone(&asked),
        };

        let mut response =
            send_through(&url, agent_config(AMPLE, None), resolver, ample()).expect("a response");
        drain(&mut response);

        assert_eq!(*asked.lock().expect("not poisoned"), ["a.test"]);
    }

    /// If `ureq` ever asked about a host the hop was not pinned to, the hop fails closed: no
    /// connection is made (webfetch.md §5.5 step 2: "a parser disagreement fails closed").
    #[test]
    fn a_resolver_pinned_to_another_host_fails_the_hop_before_any_connection() {
        let server = TestServer::start(vec![("/p", Reply::new(200))]);
        let url = server.url("a.test", "/p");
        let resolver = PinnedResolver::new("other.test", vec![server.addr()]);

        let outcome = send_through(&url, agent_config(AMPLE, None), resolver, ample());

        match outcome {
            Err(HopError::Protocol { detail }) => {
                assert!(
                    detail.contains("a.test") && detail.contains("other.test"),
                    "{detail}"
                );
            }
            other => panic!("expected a refusal, got {:?}", other.map(|r| r.status())),
        }
        assert!(server.connections().is_empty());
    }

    /// `ureq` tries the vetted addresses in order and falls through a refused connection to the
    /// next, never to an address outside the set.
    /// `Proxy::new` accepts the SOCKS schemes even without `ureq`'s `socks-proxy` feature, and a
    /// connector chain with no guard would then ignore the proxy and connect straight to the
    /// target. The hop fails instead, and the target sees nothing (Global Constraint 24).
    #[test]
    fn a_socks_proxy_fails_the_hop_and_is_never_silently_bypassed() {
        let server = TestServer::start(vec![("/p", Reply::new(200))]);
        let url = server.url("a.test", "/p");
        for scheme in ["socks5", "socks5h", "socks4", "socks4a"] {
            let proxy = ureq::Proxy::new(&format!("{scheme}://127.0.0.1:1080")).expect("a proxy");
            let resolver = PinnedResolver::new(url.host_key(), vec![server.addr()]);

            let outcome = send_through(&url, agent_config(AMPLE, Some(proxy)), resolver, ample());

            match outcome {
                Err(HopError::Protocol { detail }) => {
                    assert!(
                        detail.contains("only http and https proxies"),
                        "{scheme}: {detail}"
                    );
                }
                other => panic!(
                    "{scheme}: expected a refusal, got {:?}",
                    other.map(|r| r.status())
                ),
            }
        }
        assert!(server.connections().is_empty(), "nothing was sent anywhere");
    }

    #[test]
    fn a_dead_first_address_falls_through_to_the_next_vetted_one() {
        let server = TestServer::start(vec![("/p", Reply::text(200, "text/plain", "ok"))]);
        let dead = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            listener.local_addr().expect("address")
        };
        let url = server.url("a.test", "/p");

        let mut response = send(&url, vec![dead, server.addr()], ample()).expect("a response");

        assert_eq!(drain(&mut response), b"ok");
        assert_eq!(server.connections().len(), 1);
    }

    #[test]
    fn a_refused_connection_is_a_connect_error() {
        let dead = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            listener.local_addr().expect("address")
        };
        let url = parse(&format!("http://a.test:{}/", dead.port())).expect("a URL");

        let outcome = send(&url, vec![dead], ample());

        assert!(
            matches!(outcome, Err(HopError::Connect { .. })),
            "{:?}",
            outcome.map(|r| r.status())
        );
    }

    #[test]
    fn a_deadline_that_has_passed_sends_nothing() {
        let server = TestServer::start(vec![("/p", Reply::new(200))]);

        let outcome = send(
            &server.url("a.test", "/p"),
            vec![server.addr()],
            Instant::now(),
        );

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(server.connections().is_empty());
    }

    /// webfetch-plan.md Task 6 refuses a binary type, and a declared length over the cap, from the
    /// headers and "never reads the body": the response is dropped unread. That has to close the
    /// connection, so that a 6 MB or 8 MB body (larger than the socket buffers) is left as an
    /// unfinished write on the server, which is what Task 6's tests look for.
    #[test]
    fn a_response_dropped_unread_closes_the_connection_and_leaves_an_unfinished_write() {
        for (content_type, size) in [("image/png", 8_000_000usize), ("text/plain", 6_000_000)] {
            let server = TestServer::start(vec![(
                "/big",
                Reply::text(200, content_type, vec![0u8; size]),
            )]);

            let response = hop(&server, "a.test", "/big", AMPLE).expect("the head arrived");
            let declared = response
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok());
            assert_eq!(declared, Some(size.to_string().as_str()));
            drop(response);

            let connections = server.connections_settled();
            assert_eq!(connections.len(), 1, "{content_type}");
            assert!(connections[0].settled, "{content_type}");
            assert!(
                connections[0].cut_short,
                "{content_type}: the write must not have finished"
            );
            assert!(connections[0].bytes_written < size as u64, "{content_type}");
        }
    }

    // ---- read_capped -----------------------------------------------------------------------------

    #[test]
    fn read_capped_stops_at_the_cap_on_a_body_larger_than_it() {
        let server = TestServer::start(vec![(
            "/big",
            Reply::text(200, "text/plain", vec![b'x'; 5_000]),
        )]);
        let mut response = hop(&server, "a.test", "/big", AMPLE).expect("a response");

        let (bytes, more) = read_capped(response.body_mut(), 1_000).expect("a capped read");

        assert_eq!(bytes, vec![b'x'; 1_000], "exactly the cap, no more");
        assert!(more, "and it says there was more");
    }

    #[test]
    fn read_capped_reports_no_more_when_the_body_fits_exactly_or_under() {
        let server = TestServer::start(vec![
            ("/exact", Reply::text(200, "text/plain", vec![b'e'; 1_000])),
            ("/under", Reply::text(200, "text/plain", vec![b'u'; 10])),
            ("/over", Reply::text(200, "text/plain", vec![b'o'; 1_001])),
            ("/empty", Reply::new(200)),
        ]);

        for (path, want_len, want_more) in [
            ("/exact", 1_000, false),
            ("/under", 10, false),
            ("/over", 1_000, true),
            ("/empty", 0, false),
        ] {
            let mut response = hop(&server, "a.test", path, AMPLE).expect("a response");
            let (bytes, more) = read_capped(response.body_mut(), 1_000).expect("a capped read");
            assert_eq!((bytes.len(), more), (want_len, want_more), "{path}");
        }
    }

    #[test]
    fn read_capped_reads_a_chunked_body_across_pieces() {
        let server = TestServer::start(vec![(
            "/c",
            Reply::new(200)
                .framing(Framing::Chunked)
                .piece("one ")
                .piece("two ")
                .piece("three"),
        )]);
        let mut response = hop(&server, "a.test", "/c", AMPLE).expect("a response");

        let (bytes, more) = read_capped(response.body_mut(), 1_000).expect("a capped read");

        assert_eq!(bytes, b"one two three");
        assert!(!more);
    }

    /// 41 bytes that decode to 5,000 `a`s (`gzip.compress(b"a" * 5000, 9, mtime=0)`): far under
    /// the cap on the wire and far over it decoded.
    const GZIP_5000_A: [u8; 41] = [
        0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0xff, 0xed, 0xc1, 0x31, 0x01, 0x00,
        0x00, 0x00, 0xc2, 0xa0, 0xac, 0xeb, 0x5f, 0xc2, 0x14, 0x7e, 0x40, 0x01, 0x00, 0x00, 0x00,
        0x00, 0x6f, 0x03, 0x76, 0x59, 0xf4, 0x4c, 0x88, 0x13, 0x00, 0x00,
    ];

    /// webfetch.md §5.5 step 4: decompression happens inside `ureq`'s reader, so the cap counts
    /// decoded bytes. The wire body here is 41 bytes, so a cap measured on the wire (1,000) would
    /// never trigger; measured on the decoded bytes it triggers at 1,000 of 5,000.
    #[test]
    fn read_capped_counts_decoded_bytes_of_a_gzip_body() {
        assert!(
            GZIP_5000_A.len() < 1_000,
            "the premise: smaller than the cap on the wire"
        );
        let server = TestServer::start(vec![(
            "/z",
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .header("Content-Encoding", "gzip")
                .piece(GZIP_5000_A),
        )]);
        let mut response = hop(&server, "a.test", "/z", AMPLE).expect("a response");

        let (bytes, more) = read_capped(response.body_mut(), 1_000).expect("a capped read");

        assert_eq!(bytes, vec![b'a'; 1_000]);
        assert!(more, "5,000 decoded bytes are more than 1,000");
    }

    #[test]
    fn read_capped_reads_a_whole_gzip_body_that_fits_decoded() {
        let server = TestServer::start(vec![(
            "/z",
            Reply::new(200)
                .header("Content-Encoding", "gzip")
                .piece(GZIP_5000_A),
        )]);
        let mut response = hop(&server, "a.test", "/z", AMPLE).expect("a response");

        let (bytes, more) = read_capped(response.body_mut(), 5_000).expect("a capped read");

        assert_eq!(bytes, vec![b'a'; 5_000]);
        assert!(!more, "exactly 5,000 decoded bytes fit a cap of 5,000");
    }

    /// A gzip stream (RFC 1952) of exactly `len` bytes, at least 24, that decodes to nothing: a
    /// header whose file name (FNAME, §2.3.1) is 0 to 4 bytes long to make up the length, as many
    /// empty stored deflate blocks (RFC 1951 §3.2.4: not final, LEN 0, NLEN 0xffff, five bytes each)
    /// as then fit, an empty final block, and the CRC-32 and length of no bytes. However long it is
    /// on the wire it is no decoded bytes, which is the body a cap on decoded bytes alone never
    /// stops (R1 fix C, 2026-10-02).
    fn gzip_of_nothing(len: usize) -> Vec<u8> {
        assert!(
            len >= 24,
            "a header, a name's NUL, a final block and a trailer take 24 bytes"
        );
        let blocks = (len - 24) / 5;
        let name = (len - 24) % 5;
        let mut wire = vec![0x1f, 0x8b, 0x08, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff];
        wire.extend(std::iter::repeat_n(b'n', name));
        wire.push(0x00); // the end of the name
        for _ in 0..blocks {
            wire.extend([0x00, 0x00, 0x00, 0xff, 0xff]);
        }
        wire.extend([0x01, 0x00, 0x00, 0xff, 0xff]); // the final block, stored, empty
        wire.extend([0u8; 8]); // the CRC-32 and the length of no bytes
        assert_eq!(wire.len(), len);
        wire
    }

    /// The wire cap (R1 fix C, 2026-10-02, webfetch.md §3.5). A gzip stream of empty stored blocks
    /// decodes to no bytes however long it runs, so a cap on decoded bytes alone never stops it:
    /// measured before the fix, a server sending one was read for 100 MB until the budget ended.
    /// `read_capped` also caps the bytes that come off the wire, still compressed, at `cap + 1`, and
    /// ends the read there as the decoded cap does: `more`, with what was decoded by then. The
    /// count is taken after any chunk framing is removed (`ureq-3.4.0/src/body/mod.rs:735`), so it
    /// holds under every framing a server can stream in.
    #[test]
    fn read_capped_stops_at_the_wire_cap_on_a_gzip_body_that_decodes_to_nothing() {
        for framing in [Framing::Length, Framing::Chunked, Framing::CloseDelimited] {
            let server = TestServer::start(vec![(
                "/z",
                Reply::new(200)
                    .header("Content-Type", "text/plain")
                    .header("Content-Encoding", "gzip")
                    .framing(framing)
                    .piece(gzip_of_nothing(100_000)),
            )]);
            let mut response = hop(&server, "a.test", "/z", AMPLE).expect("a response");

            let outcome = read_capped(response.body_mut(), 1_000);

            assert_eq!(outcome, Ok((Vec::new(), true)), "{framing:?}");
        }
    }

    /// The wire cap is `cap + 1`, as the decoded cap is: a gzip body of exactly `cap` bytes on the
    /// wire is whole, and one byte more is over. Pinned on both sides so that neither `cap` nor
    /// `cap + 2` passes.
    #[test]
    fn read_capped_reports_no_more_when_a_gzip_body_is_exactly_the_cap_on_the_wire() {
        let cap = 1_000;
        let server = TestServer::start(vec![
            (
                "/exact",
                Reply::new(200)
                    .header("Content-Encoding", "gzip")
                    .piece(gzip_of_nothing(cap)),
            ),
            (
                "/over",
                Reply::new(200)
                    .header("Content-Encoding", "gzip")
                    .piece(gzip_of_nothing(cap + 1)),
            ),
        ]);

        for (path, want_more) in [("/exact", false), ("/over", true)] {
            let mut response = hop(&server, "a.test", path, AMPLE).expect("a response");

            let outcome = read_capped(response.body_mut(), cap);

            assert_eq!(outcome, Ok((Vec::new(), want_more)), "{path}");
        }
    }

    /// What was decoded before the wire cap ended the read is kept, and the read says there was
    /// more: the first member decodes to 5,000 `a`s inside the cap, and the second, which decodes to
    /// nothing, runs on past it (`MultiGzDecoder` reads through concatenated members).
    #[test]
    fn read_capped_keeps_what_it_decoded_when_the_wire_cap_ends_the_read() {
        let mut wire = GZIP_5000_A.to_vec();
        wire.extend(gzip_of_nothing(30_000));
        let server = TestServer::start(vec![(
            "/z",
            Reply::new(200)
                .header("Content-Encoding", "gzip")
                .piece(wire),
        )]);
        let mut response = hop(&server, "a.test", "/z", AMPLE).expect("a response");

        let (bytes, more) = read_capped(response.body_mut(), 10_000).expect("a capped read");

        assert_eq!(
            bytes,
            vec![b'a'; 5_000],
            "all of the first member, and no more"
        );
        assert!(more, "the second member ran past the wire cap");
    }

    /// **The open finding of R1 fix C, closed** (R1 fix D, 2026-10-02; webfetch.md §3.5). The body
    /// caps count payload bytes after `ureq` has taken the chunk framing off, so the trailer lines
    /// after the last chunk were in neither count: `ureq-proto` reads them with no limit on their
    /// number or size (`ureq-proto-0.6.1/src/chunk.rs:144-177`), and `ureq` reads on for as long as
    /// they come and nothing is produced (`ureq-3.4.0/src/run.rs:635-666`). A probe read 20 MB of
    /// them to the last byte, and this test, as it stood, pinned that: a megabyte of trailers read
    /// whole against a cap of 1,000, and `Ok((Vec::new(), false))`. The raw hop budget now ends
    /// the read. The body here is empty and complete (`0\r\n`), and what follows is 20 MB of
    /// trailer lines with no end in sight: the read is cut and flagged, long before the deadline,
    /// and the server's write is cut short, because the client closed on it.
    #[test]
    fn a_chunked_trailer_flood_is_cut_at_the_raw_hop_budget() {
        let mut script = CHUNKED_HEAD.to_vec();
        script.extend_from_slice(b"0\r\n"); // an empty body, whole
        let mut trailers = b"x: y\r\n".repeat(FLOOD_BYTES / 6);
        trailers.extend_from_slice(b"\r\n"); // the end of the trailers, long after the cut
        let total = (script.len() + trailers.len()) as u64;

        let (outcome, server) = read_raw(
            vec![(Duration::ZERO, script), (Duration::ZERO, trailers)],
            1_000,
        );

        assert_eq!(
            outcome,
            Ok((Vec::new(), true)),
            "cut and flagged; as it stood this was `Ok((Vec::new(), false))` after every byte"
        );
        let connections = server.connections_settled();
        assert_flood_cut(&connections, total, "trailers");
        assert!(
            connections[0].bytes_written > MAX_HOP_RAW_BYTES as u64,
            "the cut came after the budget, not before it: {}",
            connections[0].bytes_written
        );
    }

    /// A body the server cut off short of its `Content-Length` is a broken transfer, not a
    /// shorter page.
    #[test]
    fn read_capped_reports_a_body_cut_off_by_the_server_as_a_protocol_error() {
        let server = TestServer::start(vec![(
            "/short",
            Reply::new(200)
                .declare_length(1_000)
                .piece("only this much"),
        )]);
        let mut response = hop(&server, "a.test", "/short", AMPLE).expect("a response");

        let outcome = read_capped(response.body_mut(), 10_000);

        assert!(
            matches!(outcome, Err(HopError::Protocol { .. })),
            "{outcome:?}"
        );
    }

    // ---- the raw hop budget (R1 fix D, 2026-10-02; webfetch.md §3.5) ---------------------------
    //
    // `read_capped` caps payload: the decoded bytes, and the bytes on the wire after `ureq` has
    // taken the framing off. What is not payload is in neither count: the trailer lines after the
    // last chunk, the chunk lines themselves, a run of `1xx` interim responses. The transport
    // counts every byte its socket delivers, and these tests run the production budget,
    // `MAX_HOP_RAW_BYTES`, against each of them, and against the largest honest responses it must
    // let through.

    /// What a flood sends: more than the budget by far more than the socket buffers can hold past
    /// it, so a hop that did not stop reading would read it all, and a server whose write was cut
    /// short is one whose client really closed early.
    const FLOOD_BYTES: usize = 20_000_000;

    /// The deadline of the flood tests: short, so that a hop nothing stops fails in seconds and not
    /// in the twenty of `AMPLE`, and long enough that a loaded machine, on which a cut takes a
    /// second or two of parsing in a debug build, is not what these tests measure. A hop the budget
    /// did stop never meets it: the outcome of a deadline is `Timeout`, never a flagged page.
    const FLOOD_DEADLINE: Duration = Duration::from_secs(10);

    /// The head of a chunked `200` with a plain-text body.
    const CHUNKED_HEAD: &[u8] =
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n";

    /// `bytes` framed the way a chunked body is, `chunk` bytes to a chunk, without the closing
    /// chunk.
    fn chunked(bytes: &[u8], chunk: usize) -> Vec<u8> {
        let mut framed = Vec::with_capacity(bytes.len() + bytes.len() / chunk * 8 + 16);
        for piece in bytes.chunks(chunk) {
            framed.extend(format!("{:x}\r\n", piece.len()).into_bytes());
            framed.extend_from_slice(piece);
            framed.extend_from_slice(b"\r\n");
        }
        framed
    }

    /// Trailer lines that are `len` bytes in all, each a line `ureq-proto` reads (any non-empty
    /// line, up to its CRLF): as many `x: y` as fit, and a last, longer one to make the length.
    fn trailer_lines(len: usize) -> Vec<u8> {
        assert!(len >= 3, "a line is at least one byte and a CRLF");
        let whole = (len - 3) / 6;
        let last = len - 6 * whole;
        let mut lines = b"x: y\r\n".repeat(whole);
        lines.extend(std::iter::repeat_n(b'z', last - 2));
        lines.extend_from_slice(b"\r\n");
        assert_eq!(lines.len(), len);
        lines
    }

    /// A response head of exactly 64 KiB, the most `ureq` accepts, whose last header is `framing`
    /// (a `Content-Length` or `Transfer-Encoding` line): a pad header makes up the length.
    fn head_of_64_kib(framing: &str) -> Vec<u8> {
        let around =
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Pad: \r\n{framing}\r\n\r\n");
        let pad = "p".repeat(64 * 1024 - around.len());
        format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Pad: {pad}\r\n{framing}\r\n\r\n")
            .into_bytes()
    }

    /// `bytes` as a raw script that sends all but its last 256 KiB at once and the rest in 4 KiB
    /// pieces a millisecond apart. A hop reads that tail in many small reads. The budget is checked
    /// before a read, and the read that crosses it is delivered, so a response whose last stretch
    /// comes in one read passes a budget that is a little short of its length. Dripping the tail
    /// is what makes "this response is not cut" fail against a budget more than a few KiB short.
    fn dripped_tail(bytes: &[u8]) -> Vec<(Duration, Vec<u8>)> {
        const TAIL: usize = 256 * 1024;
        const PIECE: usize = 4096;
        let split = bytes.len().saturating_sub(TAIL);
        let mut script = vec![(Duration::ZERO, bytes[..split].to_vec())];
        script.extend(
            bytes[split..]
                .chunks(PIECE)
                .map(|piece| (Duration::from_millis(1), piece.to_vec())),
        );
        script
    }

    /// `read_capped` of the response a raw server scripts, over a direct hop with the production
    /// budget; and the server, for what it recorded once the response is dropped.
    fn read_raw(
        script: Vec<(Duration, Vec<u8>)>,
        cap: usize,
    ) -> (Result<(Vec<u8>, bool), HopError>, TestServer) {
        let server = TestServer::start_raw(script);
        let mut response = hop(&server, "a.test", "/", FLOOD_DEADLINE).expect("a response");
        let outcome = read_capped(response.body_mut(), cap);
        drop(response);
        (outcome, server)
    }

    /// The server was still writing when the client closed: the flood was not read to its end.
    fn assert_flood_cut(connections: &[Connection], total: u64, what: &str) {
        assert_eq!(connections.len(), 1, "{what}");
        assert!(connections[0].settled, "{what}");
        assert!(
            connections[0].cut_short,
            "{what}: the client closed while the server was still writing"
        );
        assert!(
            connections[0].bytes_written < total,
            "{what}: the server wrote {} of {total} bytes",
            connections[0].bytes_written
        );
    }

    /// `outcome` is a body of exactly `MAX_BODY_BYTES` bytes, every one `fill`, and no flag. Not
    /// `assert_eq!` against a vector: a failure would print five megabytes twice.
    fn assert_whole(outcome: Result<(Vec<u8>, bool), HopError>, fill: u8) {
        let (bytes, more) = outcome.expect("a whole page, not a failure");
        assert_eq!(bytes.len(), MAX_BODY_BYTES);
        assert!(bytes.iter().all(|&byte| byte == fill));
        assert!(!more, "a response that fits is not flagged");
    }

    /// The cut that falls in the trailers (§3.5's "mid-trailer"): the body is whole when they
    /// begin, so the cut keeps it, and the page is flagged all the same, because `ureq` does not
    /// say which part of a chunked message a read was in and a cut is a cut.
    #[test]
    fn a_trailer_flood_after_a_whole_body_keeps_the_body_and_flags_the_page() {
        let mut script = CHUNKED_HEAD.to_vec();
        script.extend_from_slice(b"5\r\nhello\r\n0\r\n");
        let trailers = b"x: y\r\n".repeat(FLOOD_BYTES / 6);
        let total = (script.len() + trailers.len()) as u64;

        let (outcome, server) = read_raw(
            vec![(Duration::ZERO, script), (Duration::ZERO, trailers)],
            1_000,
        );

        assert_eq!(outcome, Ok((b"hello".to_vec(), true)));
        assert_flood_cut(
            &server.connections_settled(),
            total,
            "trailers after a body",
        );
    }

    /// The cut that falls in the body (§3.5's "mid-body"): chunk lines, not trailers, are what is
    /// flooded. A chunk-size line may be 20 bytes (`ureq-proto-0.6.1/src/chunk.rs:77-82`), so one
    /// byte of payload costs 25 on the wire, and 20 MB of this is 800,000 bytes of payload: far
    /// under the cap, so neither body count ever moves. The raw budget ends it after about the
    /// budget's worth of wire, which is a fraction of that, and the page is what was decoded by
    /// then, kept and flagged.
    #[test]
    fn a_flood_of_chunk_lines_is_cut_at_the_raw_hop_budget_and_the_payload_so_far_is_kept() {
        let unit = b"00000000000000000001\r\nX\r\n";
        assert_eq!(unit.len(), 25, "20 digits, a CRLF, one byte, a CRLF");
        let flood = unit.repeat(FLOOD_BYTES / unit.len());
        let total = (CHUNKED_HEAD.len() + flood.len()) as u64;
        let input_buffer = 128 * 1024; // `ureq`'s own; `agent_config_leaves_ureqs_...` pins it

        let (outcome, server) = read_raw(
            vec![
                (Duration::ZERO, CHUNKED_HEAD.to_vec()),
                (Duration::ZERO, flood),
            ],
            MAX_BODY_BYTES,
        );

        let (bytes, more) = outcome.expect("a cut page, not a failure");
        assert!(more, "the page says there was more");
        assert!(bytes.iter().all(|&byte| byte == b'X'));
        let wire = bytes.len() * unit.len();
        assert!(
            (MAX_HOP_RAW_BYTES - input_buffer..=MAX_HOP_RAW_BYTES + input_buffer).contains(&wire),
            "the read ends within one input buffer of the budget: {wire} bytes of wire for \
             {} of payload",
            bytes.len()
        );
        assert_flood_cut(&server.connections_settled(), total, "chunk lines");
    }

    /// The cut that falls in the head (§3.5's "mid-head"): the budget runs out before a head is
    /// complete. A run of interim responses (`103 Early Hints`, say) is the way to do that, since
    /// `ureq-proto` consumes any number of them and waits for the final one
    /// (`ureq-proto-0.6.1/src/client/recvresp.rs:39-62`). It is a `Protocol` failure that says what
    /// happened: there is no page to keep. The input buffer is shrunk to 4 KiB for this test:
    /// `ureq` refuses a head of over 64 KiB that it holds *unconsumed* (`LargeResponseHeader`), and
    /// a fast flood read 128 KiB at a time would trip that first and say nothing about the budget.
    #[test]
    fn a_flood_of_interim_responses_is_a_protocol_failure_at_the_raw_hop_budget() {
        // Each interim response carries 3,900 bytes of header, so that 20 MB of them is 5,000
        // responses and not 700,000: `ureq` parses every one, and a debug build parsing 28-byte
        // ones is a slow test. 3,941 bytes still fit the 4 KiB buffer.
        let unit = format!(
            "HTTP/1.1 103 Early Hints\r\nLink: {}\r\n\r\n",
            "p".repeat(3_900)
        );
        let flood = unit.as_bytes().repeat(FLOOD_BYTES / unit.len());
        let total = flood.len() as u64;
        let server = TestServer::start_raw(vec![(Duration::ZERO, flood)]);
        let url = server.url("a.test", "/");
        let config = config_builder(FLOOD_DEADLINE, None)
            .input_buffer_size(4096)
            .build();
        let resolver = PinnedResolver::for_url(&url, vec![server.addr()]);

        let outcome = send_through(&url, config, resolver, Instant::now() + FLOOD_DEADLINE);

        match outcome {
            Err(HopError::Protocol { detail }) => assert!(
                detail.contains(&MAX_HOP_RAW_BYTES.to_string()),
                "the failure names the budget: {detail}"
            ),
            other => panic!(
                "expected a protocol failure, got {:?}",
                other.map(|r| r.status())
            ),
        }
        assert_flood_cut(&server.connections_settled(), total, "interim responses");
    }

    /// The budget is the hop's, whichever route it took: a trailer flood read through a `CONNECT`
    /// tunnel is cut the same way. The proxy leg has a transport of its own, which counts the
    /// proxy's answer to the `CONNECT` and then everything the tunnel carries.
    #[test]
    fn a_trailer_flood_through_a_tunnel_is_cut_at_the_raw_hop_budget_too() {
        let mut script = CHUNKED_HEAD.to_vec();
        script.extend_from_slice(b"0\r\n");
        let trailers = b"x: y\r\n".repeat(FLOOD_BYTES / 6);
        let total = (ESTABLISHED.len() + script.len() + trailers.len()) as u64;
        let proxy =
            TestProxy::start_raw(vec![(Duration::ZERO, script), (Duration::ZERO, trailers)]);
        let mut response = proxied(&proxy, "http://a.test/p", FLOOD_DEADLINE).expect("a response");

        let outcome = read_capped(response.body_mut(), 1_000);
        drop(response);

        assert_eq!(outcome, Ok((Vec::new(), true)));
        assert_flood_cut(&proxy.connections_settled(), total, "trailers in a tunnel");
    }

    /// `ureq` accepts a response head of exactly 64 KiB and refuses one byte more
    /// (`LargeResponseHeader`). The raw budget has 64 KiB for the head because of it: no head it
    /// accepts is larger. This is the premise, measured, beside the config value that
    /// `agent_config_leaves_ureqs_head_limit_and_input_buffer_alone` pins.
    #[test]
    fn ureq_accepts_a_head_of_exactly_64_kib_and_refuses_one_byte_more() {
        let fixed = "HTTP/1.1 204 No Content\r\nX-Pad: \r\n\r\n".len();
        for (len, accepted) in [(64 * 1024, true), (64 * 1024 + 1, false)] {
            let head = format!(
                "HTTP/1.1 204 No Content\r\nX-Pad: {}\r\n\r\n",
                "p".repeat(len - fixed)
            );
            assert_eq!(head.len(), len);
            let server = TestServer::start_raw(vec![(Duration::ZERO, head.into_bytes())]);

            let outcome = hop(&server, "a.test", "/", AMPLE);

            match (outcome, accepted) {
                (Ok(response), true) => assert_eq!(response.status(), 204, "{len}"),
                (Err(HopError::Protocol { .. }), false) => {}
                (other, _) => panic!(
                    "a head of {len} bytes: expected accepted = {accepted}, got {:?}",
                    other.map(|r| r.status())
                ),
            }
        }
    }

    /// "A legitimate response that fits the body cap must never hit it", at its widest on plain
    /// `http`: a body of exactly `MAX_BODY_BYTES` behind the largest head `ureq` accepts, 64 KiB.
    /// It is read whole and not flagged.
    #[test]
    fn a_body_of_exactly_the_cap_behind_the_largest_head_is_never_cut() {
        let mut response = head_of_64_kib("Content-Length: 5000000");
        response.extend(vec![b'x'; MAX_BODY_BYTES]);

        let (outcome, _server) = read_raw(dripped_tail(&response), MAX_BODY_BYTES);

        assert_whole(outcome, b'x');
    }

    /// The same body, chunked into 1 KiB pieces behind the same head: 4,883 chunk lines of seven
    /// bytes. Read whole, not flagged. (The script is a few big writes and then a dripped tail: a
    /// server that wrote 15,000 small pieces would be measuring Nagle's algorithm.)
    #[test]
    fn a_body_of_exactly_the_cap_in_one_kib_chunks_is_never_cut() {
        let mut response = head_of_64_kib("Transfer-Encoding: chunked");
        response.extend(chunked(&vec![b'x'; MAX_BODY_BYTES], 1024));
        response.extend_from_slice(b"0\r\n\r\n");

        let (outcome, _server) = read_raw(dripped_tail(&response), MAX_BODY_BYTES);

        assert_whole(outcome, b'x');
    }

    /// The line itself, from both sides. A response of exactly `MAX_HOP_RAW_BYTES` on the wire is
    /// whole: a body of exactly the cap, then trailer lines sized to make the total the budget
    /// to the byte. The same response with 2 MB more trailers and no end is cut, and the body,
    /// which was complete, is kept, and flagged.
    #[test]
    fn a_response_of_exactly_the_raw_hop_budget_is_whole_and_more_trailers_cut_a_complete_body() {
        let body = vec![b'a'; MAX_BODY_BYTES];
        let mut script = CHUNKED_HEAD.to_vec();
        script.extend(chunked(&body, MAX_BODY_BYTES));
        script.extend_from_slice(b"0\r\n");
        let to_budget = MAX_HOP_RAW_BYTES - script.len() - 2; // the blank line that ends it is two

        let mut exact = script.clone();
        exact.extend(trailer_lines(to_budget));
        exact.extend_from_slice(b"\r\n");
        assert_eq!(
            exact.len(),
            MAX_HOP_RAW_BYTES,
            "the premise: the budget to the byte"
        );
        let (outcome, _server) = read_raw(dripped_tail(&exact), MAX_BODY_BYTES);
        assert_whole(outcome, b'a'); // exactly the budget is whole and unflagged

        let mut over = script;
        over.extend(trailer_lines(to_budget + 2_000_000)); // and no blank line: it never ends
        let (outcome, _server) = read_raw(vec![(Duration::ZERO, over)], MAX_BODY_BYTES);
        // Past the budget the read is cut; the body was whole and is kept, flagged.
        let (bytes, more) = outcome.expect("a cut page, not a failure");
        assert_eq!(bytes.len(), MAX_BODY_BYTES);
        assert!(bytes.iter().all(|&byte| byte == b'a'));
        assert!(more, "the cut is flagged");
    }

    /// A proxied hop is one socket and two transports: the proxy leg's, which counts the proxy's
    /// answer to the `CONNECT` and then the tunnel, and the outer one, which wraps the tunnel and
    /// counts what passes through it. Each counts what it sees: a count shared between them would
    /// count every byte of the tunnel twice, and a legitimate response of over half the budget
    /// would be cut. 4 MB is 71% of the budget, and 142% when counted twice.
    #[test]
    fn a_proxied_hop_counts_each_byte_once_and_not_once_for_each_transport() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![(
                "/big",
                Reply::text(200, "text/plain", vec![b'x'; 4_000_000]),
            )],
        );
        let mut response = proxied(&proxy, "http://a.test/big", AMPLE).expect("a response");

        let outcome = read_capped(response.body_mut(), MAX_BODY_BYTES);

        let (bytes, more) = outcome.expect("a whole page");
        assert_eq!(bytes.len(), 4_000_000);
        assert!(!more, "4 MB is a fraction of the budget, counted once");
    }

    /// The count is exact, and these two tests measure it without reading it. A response delimited
    /// by the close needs one read more than its bytes, the one that finds the stream closed, and a
    /// connection that has delivered more than its budget is refused that read, so the page is
    /// flagged. Here the page is whole under a budget of exactly the bytes the server wrote and
    /// flagged under one byte short. A count that missed a byte, or counted one twice, fails one of
    /// the two. (The flag is what shows it, the body being whole either way.)
    #[test]
    fn the_raw_count_is_exact_on_a_direct_hop() {
        let server = TestServer::start(vec![(
            "/",
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .framing(Framing::CloseDelimited)
                .piece(vec![b'x'; 100_000]),
        )]);
        let read = |budget: u64| {
            let mut response = hop_with_budget(&server, budget).expect("a response");
            read_capped(response.body_mut(), 1_000_000).map(|(bytes, more)| (bytes.len(), more))
        };

        assert_eq!(read(u64::MAX), Ok((100_000, false)));
        let written = server.connections_settled()[0].bytes_written;

        assert_eq!(
            read(written),
            Ok((100_000, false)),
            "exactly the bytes written"
        );
        assert_eq!(read(written - 1), Ok((100_000, true)), "one byte short");
    }

    /// The same on a proxied hop, where the line is the bytes the proxy wrote: its `200` to the
    /// `CONNECT`, and then the response. The proxy leg's transport reads both, so a budget one byte
    /// short of the two together flags the page; a count that began after the `CONNECT`'s answer
    /// would need a budget 39 bytes short to, and a count shared with the outer transport would
    /// flag the page under the budget that is exactly right.
    #[test]
    fn the_raw_count_is_exact_on_a_proxied_hop_and_includes_the_proxys_answer() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![(
                "/p",
                Reply::new(200)
                    .header("Content-Type", "text/plain")
                    .framing(Framing::CloseDelimited)
                    .piece(vec![b'x'; 100_000]),
            )],
        );
        let endpoint = endpoint_for(&proxy);
        let read = |budget: u64| {
            let url = parse("http://a.test/p").expect("a URL");
            let mut response = send_through_with_budget(
                &url,
                proxied_config(AMPLE, &endpoint),
                PinnedResolver::new(endpoint.host.clone(), vec![proxy.addr()]),
                Instant::now() + FLOOD_DEADLINE,
                budget,
            )
            .expect("a response");
            read_capped(response.body_mut(), 1_000_000).map(|(bytes, more)| (bytes.len(), more))
        };

        assert_eq!(read(u64::MAX), Ok((100_000, false)));
        let written = proxy.connections_settled()[0].bytes_written;

        assert_eq!(
            read(written),
            Ok((100_000, false)),
            "exactly the bytes written"
        );
        assert_eq!(read(written - 1), Ok((100_000, true)), "one byte short");
        assert!(
            written > ESTABLISHED.len() as u64 + 100_000,
            "the 200 and the head are in it"
        );
    }

    // ---- the raw hop budget, pure and over a scripted transport -------------------------------

    #[test]
    fn a_byte_budget_refuses_a_read_only_once_more_than_its_limit_was_delivered() {
        let mut budget = ByteBudget::new(10);
        assert_eq!(budget.may_read(), Ok(()), "nothing delivered yet");

        budget.count(10);
        assert_eq!(
            budget.may_read(),
            Ok(()),
            "exactly the limit is whole, and the connection may be asked for more"
        );

        budget.count(1);
        assert_eq!(
            budget.may_read(),
            Err(RawBudgetExceeded { limit: 10 }),
            "one byte over"
        );

        // The count saturates: it cannot wrap round to under the limit.
        budget.count(usize::MAX);
        budget.count(usize::MAX);
        assert!(budget.may_read().is_err());

        // A budget of nothing still lets the first read begin, and refuses the second.
        let mut nothing = ByteBudget::new(0);
        assert_eq!(nothing.may_read(), Ok(()));
        nothing.count(1);
        assert!(nothing.may_read().is_err());
    }

    /// A transport that is only a script of reads: each `await_input` appends the next scripted
    /// number of bytes to its buffer, as `TcpTransport` appends what the socket gave it, and an
    /// exhausted script appends nothing, which `ureq` takes for the peer closing.
    #[derive(Debug)]
    struct ScriptedReads {
        buffers: LazyBuffers,
        reads: VecDeque<usize>,
        made: usize,
    }

    impl Transport for ScriptedReads {
        fn buffers(&mut self) -> &mut dyn Buffers {
            &mut self.buffers
        }

        fn transmit_output(&mut self, _amount: usize, _timeout: NextTimeout) -> Result<(), Error> {
            Ok(())
        }

        fn await_input(&mut self, _timeout: NextTimeout) -> Result<bool, Error> {
            let Some(bytes) = self.reads.pop_front() else {
                return Ok(false);
            };
            self.made += 1;
            self.buffers.input_append_buf()[..bytes].fill(b'x');
            self.buffers.input_appended(bytes);
            Ok(bytes > 0)
        }

        fn is_open(&mut self) -> bool {
            true
        }
    }

    /// A deadline transport with a budget of `limit` over a script of `reads`, none over 4,096.
    fn counted(limit: u64, reads: &[usize]) -> DeadlineTransport<ScriptedReads> {
        DeadlineTransport {
            inner: ScriptedReads {
                buffers: LazyBuffers::new(4096, 4096),
                reads: reads.iter().copied().collect(),
                made: 0,
            },
            deadline: Instant::now() + AMPLE,
            budget: ByteBudget::new(limit),
        }
    }

    fn patience() -> NextTimeout {
        asked(UreqDuration::from_secs(5), Timeout::RecvBody)
    }

    /// The count is what each read appended, measured across the one call: bytes the layers above
    /// left unconsumed in the buffer between two reads are not counted again, and bytes they did
    /// consume are not lost from the count.
    #[test]
    fn the_deadline_transport_counts_what_each_read_appends_and_never_the_bytes_left_unconsumed() {
        let mut transport = counted(10_000, &[300, 300, 300]);

        assert!(transport.await_input(patience()).expect("a read"));
        assert_eq!(transport.budget.delivered, 300);
        transport.buffers().input_consume(200); // 100 stay in the buffer
        assert!(transport.await_input(patience()).expect("a read"));
        assert_eq!(
            transport.budget.delivered, 600,
            "the 100 left over were not counted again"
        );
        let held = transport.buffers().input().len();
        assert_eq!(held, 400, "the buffer holds the 100 and the new 300");
        transport.buffers().input_consume(held);
        assert!(transport.await_input(patience()).expect("a read"));
        assert_eq!(transport.budget.delivered, 900);
    }

    /// The rule at its line, through the transport: the read that carries the connection past the
    /// budget is delivered, with its bytes, and the next is refused before it is made.
    #[test]
    fn a_read_that_carries_a_connection_past_its_budget_is_delivered_and_the_next_is_not_made() {
        let mut transport = counted(1_000, &[600, 401, 50]);

        assert!(transport.await_input(patience()).expect("600 bytes"));
        assert!(
            transport
                .await_input(patience())
                .expect("the read that crosses is delivered"),
        );
        assert_eq!(transport.budget.delivered, 1_001);
        assert_eq!(transport.buffers().input().len(), 1_001, "with its bytes");

        match transport.await_input(patience()) {
            Err(error) if RawBudgetExceeded::is_in(&error) => {}
            other => panic!("expected the budget's error, got {other:?}"),
        }
        assert_eq!(transport.inner.made, 2, "the refused read was never made");
    }

    /// Exactly the budget is whole, and a connection that has delivered exactly that is still
    /// asked for more: the read that finds the stream closed is not over the budget.
    #[test]
    fn a_connection_that_delivers_exactly_its_budget_is_still_asked_for_more() {
        let mut transport = counted(1_000, &[600, 400]);

        assert!(transport.await_input(patience()).expect("600 bytes"));
        assert!(transport.await_input(patience()).expect("400 bytes"));
        assert_eq!(transport.budget.delivered, 1_000);
        assert!(
            !transport
                .await_input(patience())
                .expect("the end of the stream is not over the budget"),
        );
    }

    /// Once the budget is spent the answer is the budget's, whatever the clock says: the outcome of
    /// a flood must not depend on a race with the deadline.
    #[test]
    fn the_budget_is_checked_before_the_clock() {
        let mut transport = counted(10, &[11, 1]);
        assert!(
            transport
                .await_input(patience())
                .expect("the crossing read")
        );
        transport.deadline = Instant::now() - Duration::from_millis(1);

        match transport.await_input(patience()) {
            Err(error) if RawBudgetExceeded::is_in(&error) => {}
            other => panic!("expected the budget's error, got {other:?}"),
        }
    }

    /// Before the head is complete there is no page to keep: the hit is a `Protocol` failure that
    /// says what happened. `is_in` tells the budget's error from every other `Other`.
    #[test]
    fn a_budget_hit_before_the_head_is_a_protocol_failure_that_names_the_budget() {
        let hit = || -> Error { RawBudgetExceeded { limit: 1_234 }.into() };

        match hop_error(hit(), Phase::Head) {
            HopError::Protocol { detail } => {
                assert!(detail.contains("1234"), "{detail}");
                assert!(
                    detail.contains("before the response head was complete"),
                    "{detail}"
                );
            }
            other => panic!("expected a protocol failure, got {other:?}"),
        }
        match hop_error(hit(), Phase::Body) {
            HopError::Protocol { detail } => {
                assert!(detail.contains("while the body was being read"), "{detail}");
            }
            other => panic!("expected a protocol failure, got {other:?}"),
        }
        assert!(RawBudgetExceeded::is_in(&hit()));
        assert!(!RawBudgetExceeded::is_in(&Error::Other(
            "another cause".into()
        )));
        assert!(!RawBudgetExceeded::is_in(&Error::BodyExceedsLimit(5)));
        assert!(!RawBudgetExceeded::is_in(&Error::BodyStalled));
    }

    /// `send_through` with a budget of `raw_budget` to a raw or scripted server, over a direct hop.
    fn hop_with_budget(
        server: &TestServer,
        raw_budget: u64,
    ) -> Result<http::Response<ureq::Body>, HopError> {
        let url = server.url("a.test", "/");
        send_through_with_budget(
            &url,
            config(),
            PinnedResolver::for_url(&url, vec![server.addr()]),
            Instant::now() + FLOOD_DEADLINE,
            raw_budget,
        )
    }

    /// The same cut at a small scale, with a plain `Content-Length` body of 3 MB against a budget
    /// of 1 MB and a cap of 10 MB, so that no payload count can be what ends it: the page is what
    /// had arrived, flagged. It is the first read past the budget that is the last, so the page is
    /// the budget and under one input buffer more.
    #[test]
    fn a_body_that_outruns_a_small_budget_is_cut_where_it_stands_and_flagged() {
        let server = TestServer::start(vec![(
            "/",
            Reply::text(200, "text/plain", vec![b'x'; 3_000_000]),
        )]);
        let mut response = hop_with_budget(&server, 1_000_000).expect("a response");

        let outcome = read_capped(response.body_mut(), 10_000_000);

        let (bytes, more) = outcome.expect("a cut page, not a failure");
        assert!(more);
        assert!(bytes.iter().all(|&byte| byte == b'x'));
        assert!(
            (1_000_000 - 1_000..=1_000_000 + 128 * 1024).contains(&bytes.len()),
            "{} bytes",
            bytes.len()
        );
    }

    /// A TLS handshake runs under the same count: the budget is taken below TLS, so the bytes of a
    /// handshake are counted and an overrun surfaces through the TLS stream as the budget's own
    /// error, not as a TLS failure (the stream carries it unchanged) and not as a hang. The server
    /// sends the start of a recorded flight, 300 bytes of it, and then waits; the budget is 100.
    #[test]
    fn a_tls_handshake_that_runs_past_the_budget_is_cut_and_says_so() {
        let flight = tls12_server_flight();
        let server = TestServer::start_raw(vec![(Duration::ZERO, flight[..300].to_vec())]);
        let url = parse(&format!("https://a.test:{}/", server.addr().port())).expect("a URL");

        let outcome = send_through_with_budget(
            &url,
            config(),
            PinnedResolver::for_url(&url, vec![server.addr()]),
            Instant::now() + FLOOD_DEADLINE,
            100,
        );

        match outcome {
            Err(HopError::Protocol { detail }) => assert!(
                detail.contains("100 bytes arrived before the response head was complete"),
                "{detail}"
            ),
            other => panic!(
                "expected the budget's failure, got {:?}",
                other.map(|r| r.status())
            ),
        }
    }

    // ---- the deadline --------------------------------------------------------------------------

    /// The budget of the tests below: long enough that connecting and receiving a head inside it
    /// is not a race on a loaded machine, and short next to every script they run against.
    const BUDGET: Duration = Duration::from_millis(800);

    /// How long past its budget a hop may run before its deadline counts as broken. Every script
    /// below runs for six seconds or more, so a deadline that fails ends the hop after most of
    /// that, and one that holds ends it after `BUDGET`.
    const SLACK: Duration = Duration::from_secs(3);

    #[test]
    fn a_server_that_never_answers_runs_into_the_deadline() {
        let server = TestServer::start(vec![(
            "/never",
            Reply::new(200).delay_head(Duration::from_secs(30)),
        )]);
        let started = Instant::now();

        let outcome = hop(&server, "a.test", "/never", BUDGET);

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    /// webfetch-plan.md Task 5: "a server that stalls after the head runs into the deadline".
    #[test]
    fn a_server_that_stalls_after_the_head_runs_into_the_deadline() {
        let server = TestServer::start(vec![(
            "/stall",
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .declare_length(100)
                .pause(Duration::from_secs(30))
                .piece(vec![b's'; 100]),
        )]);
        let started = Instant::now();

        let mut response = hop(&server, "a.test", "/stall", BUDGET).expect("the head arrived");
        let outcome = read_capped(response.body_mut(), 1_000);

        assert_eq!(outcome, Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    /// A body that arrives a little at a time cannot outlive the budget (webfetch.md §3.5). This
    /// is the ordinary case, which `ureq`'s own `timeout_global` already holds, because each read
    /// is given what remains of it; the cases it does not hold are the next two tests.
    #[test]
    fn a_body_that_trickles_in_cannot_outlive_the_deadline() {
        let mut script = Reply::new(200)
            .header("Content-Type", "text/plain")
            .framing(Framing::Chunked);
        for _ in 0..200 {
            script = script.piece("x").pause(Duration::from_millis(50));
        }
        let server = TestServer::start(vec![("/drip", script)]);
        let started = Instant::now();

        let mut response = hop(&server, "a.test", "/drip", BUDGET).expect("the head arrived");
        let outcome = read_capped(response.body_mut(), 1_000_000);

        assert_eq!(
            outcome,
            Err(HopError::Timeout),
            "the drip lasts 10 s, the budget {BUDGET:?}"
        );
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    /// The hole in `ureq`'s relative deadline, made deterministic. Each blocking read is given
    /// what remains of `timeout_global`, so a drip is cut at the deadline *unless a read begins
    /// after it*: then `NextTimeout::not_zero` grants it a second, and every read after it, and
    /// nothing between reads looks at the clock (`ureq-3.4.0/src/timings.rs:198-206`, `run.rs`).
    /// A process stalled past the budget (a laptop waking from sleep) reads like this, and so does
    /// a hostile server that bursts bytes around the deadline and then drips one every 900 ms.
    #[test]
    fn a_read_that_begins_after_the_deadline_is_not_given_a_second_wind() {
        let mut script = Reply::new(200)
            .header("Content-Type", "text/plain")
            .framing(Framing::Chunked);
        for _ in 0..100 {
            script = script.piece("x").pause(Duration::from_millis(100));
        }
        let server = TestServer::start(vec![("/slow", script)]);
        let mut response = hop(&server, "a.test", "/slow", BUDGET).expect("the head arrived");

        // The budget is spent before the first body read begins.
        std::thread::sleep(BUDGET + Duration::from_millis(150));
        let started = Instant::now();
        let outcome = read_capped(response.body_mut(), 1_000_000);

        assert_eq!(
            outcome,
            Err(HopError::Timeout),
            "the body has 9 s to go, the budget is spent"
        );
        assert!(started.elapsed() < SLACK, "{:?}", started.elapsed());
    }

    /// A response head that trickles in a byte at a time (some sixty of them, 100 ms apart)
    /// cannot outlive the budget either.
    #[test]
    fn a_head_that_trickles_in_cannot_outlive_the_deadline() {
        let server = TestServer::start(vec![(
            "/drip",
            Reply::new(200)
                .header("Content-Type", "text/plain")
                .drip_head(1, Duration::from_millis(100)),
        )]);
        let started = Instant::now();

        let outcome = hop(&server, "a.test", "/drip", BUDGET);

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
    }

    // ---- the deadline stage, pure -------------------------------------------------------------

    fn asked(after: UreqDuration, reason: Timeout) -> NextTimeout {
        NextTimeout { after, reason }
    }

    #[test]
    fn clamp_timeout_fails_once_the_deadline_has_passed() {
        let now = Instant::now();
        let any = asked(UreqDuration::from_secs(5), Timeout::RecvBody);

        for deadline in [now, now - Duration::from_millis(1)] {
            match clamp_timeout(any, deadline, now) {
                Err(Error::Timeout(Timeout::Global)) => {}
                other => panic!("an expired deadline must fail, got {other:?}"),
            }
        }
    }

    #[test]
    fn clamp_timeout_passes_a_shorter_wait_through_with_its_own_reason() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(10);
        let wait = asked(UreqDuration::from_millis(250), Timeout::RecvBody);

        let clamped = clamp_timeout(wait, deadline, now).expect("time remains");

        assert_eq!(clamped, wait);
    }

    #[test]
    fn clamp_timeout_lowers_a_longer_wait_to_what_remains() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(300);

        let clamped = clamp_timeout(
            asked(UreqDuration::from_secs(30), Timeout::RecvBody),
            deadline,
            now,
        )
        .expect("time remains");

        assert_eq!(
            clamped,
            asked(
                UreqDuration::Exact(Duration::from_millis(300)),
                Timeout::Global
            )
        );
    }

    /// A wait that never ends (`ureq` has no timeout configured for it) and a wait of zero (which
    /// `ureq` turns into a full second) are both given what remains.
    #[test]
    fn clamp_timeout_bounds_a_wait_that_never_ends_and_a_wait_of_zero() {
        let now = Instant::now();
        let deadline = now + Duration::from_millis(300);
        let remaining = UreqDuration::Exact(Duration::from_millis(300));

        for unbounded in [
            UreqDuration::NotHappening,
            UreqDuration::Exact(Duration::ZERO),
        ] {
            let clamped = clamp_timeout(asked(unbounded, Timeout::RecvBody), deadline, now)
                .expect("time remains");
            assert_eq!(clamped, asked(remaining, Timeout::Global), "{unbounded:?}");
        }
    }

    // ---- the deadline stage, against a server that trickles ----------------------------------------

    /// The TLS handshake of the module doc, measured: a valid record header (handshake, TLS 1.2,
    /// 16 KB) and then one byte every 100 ms. Unbounded by `timeout_global` alone, it is bounded by
    /// the deadline stage that sits under TLS. The server is plain TCP, so what is exercised is
    /// exactly the path a real `https` hop takes up to the first server flight.
    #[test]
    fn a_tls_handshake_that_trickles_in_cannot_outlive_the_deadline() {
        let mut script = vec![(Duration::ZERO, vec![0x16, 0x03, 0x03, 0x40, 0x00])];
        script.extend((0..200).map(|_| (Duration::from_millis(100), vec![0x01])));
        let server = TestServer::start_raw(script);
        let url = parse(&format!("https://a.test:{}/", server.addr().port())).expect("a URL");
        let started = Instant::now();

        let outcome = send(&url, vec![server.addr()], Instant::now() + BUDGET);

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(
            server.connections().len(),
            1,
            "the ClientHello reached the server"
        );
    }

    /// A TLS failure reaches `hop_error` as an `InvalidData` io error (see its doc), so this goes
    /// through the real rustls handshake: a server that answers the `ClientHello` with a fatal
    /// alert, and one that answers it in plaintext. Neither needs a certificate.
    #[test]
    fn a_tls_handshake_failure_is_a_tls_error_and_not_a_connect_error() {
        let alert = vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28];
        let plaintext = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec();
        for (what, reply) in [("a fatal alert", alert), ("a plaintext reply", plaintext)] {
            let server = TestServer::start_raw(vec![(Duration::ZERO, reply)]);
            let url = parse(&format!("https://a.test:{}/", server.addr().port())).expect("a URL");

            let outcome = send(&url, vec![server.addr()], ample());

            match outcome {
                Err(HopError::Tls { detail }) => assert!(!detail.is_empty(), "{what}"),
                other => panic!(
                    "{what}: expected a TLS error, got {:?}",
                    other.map(|r| r.status())
                ),
            }
        }
    }

    // ---- hop_error ---------------------------------------------------------------------------

    fn io_error(kind: io::ErrorKind) -> Error {
        Error::Io(io::Error::new(kind, "the cause"))
    }

    #[test]
    fn hop_error_classifies_each_failure_by_what_it_was() {
        // The deadline, whichever clock ran out and whichever way it surfaced.
        assert_eq!(
            hop_error(Error::Timeout(Timeout::Global), Phase::Head),
            HopError::Timeout
        );
        assert_eq!(
            hop_error(Error::Timeout(Timeout::Connect), Phase::Head),
            HopError::Timeout
        );
        for phase in [Phase::Head, Phase::Body] {
            assert_eq!(
                hop_error(io_error(io::ErrorKind::TimedOut), phase),
                HopError::Timeout
            );
            assert_eq!(
                hop_error(io_error(io::ErrorKind::WouldBlock), phase),
                HopError::Timeout
            );
        }
        // A name that did not resolve.
        assert!(matches!(
            hop_error(Error::HostNotFound, Phase::Head),
            HopError::Dns { .. }
        ));
        // An io failure before the head is a connect failure; after it, a broken transfer.
        assert_eq!(
            hop_error(io_error(io::ErrorKind::ConnectionRefused), Phase::Head),
            HopError::Connect {
                detail: "the cause".to_string()
            }
        );
        // A peer that closed on the TLS hello is `UnexpectedEof`, which stays a connect failure.
        assert!(matches!(
            hop_error(io_error(io::ErrorKind::UnexpectedEof), Phase::Head),
            HopError::Connect { .. }
        ));
        assert!(matches!(
            hop_error(io_error(io::ErrorKind::UnexpectedEof), Phase::Body),
            HopError::Protocol { .. }
        ));
        assert!(matches!(
            hop_error(Error::ConnectionFailed, Phase::Head),
            HopError::Connect { .. }
        ));
        // TLS, however `ureq` reports it: as the variants that name it, and as the `InvalidData`
        // io error a rustls handshake failure really arrives as (see `hop_error`).
        assert_eq!(
            hop_error(io_error(io::ErrorKind::InvalidData), Phase::Head),
            HopError::Tls {
                detail: "the cause".to_string()
            }
        );
        assert!(matches!(
            hop_error(Error::Tls("no"), Phase::Head),
            HopError::Tls { .. }
        ));
        assert!(matches!(
            hop_error(Error::TlsRequired, Phase::Head),
            HopError::Tls { .. }
        ));
        // A proxy that refused `CONNECT` (Task 6b), with `ureq`'s own text.
        assert_eq!(
            hop_error(
                Error::ConnectProxyFailed("proxy server responded 403/403".to_string()),
                Phase::Head
            ),
            HopError::ProxyRefused {
                detail: "proxy server responded 403/403".to_string()
            }
        );
        // Everything else is a malformed response, and says why.
        assert!(matches!(
            hop_error(Error::BadUri("x".into()), Phase::Head),
            HopError::Protocol { .. }
        ));
        assert!(matches!(
            hop_error(Error::LargeResponseHeader(70_000, 65_536), Phase::Head),
            HopError::Protocol { .. }
        ));
        assert!(matches!(
            hop_error(Error::BodyStalled, Phase::Body),
            HopError::Protocol { .. }
        ));
    }

    // ---- the proxied hop (webfetch.md §5.8, webfetch-plan.md Task 6b) -----------------------------
    //
    // Every test here runs against the fake `CONNECT` proxy of `testserver.rs`, which is also the
    // target: the tests use `http://` targets, so there is no TLS inside the tunnel. Each row of
    // §5.8's "How `ureq` 3.4.0 does it" table is pinned by one of the first three tests below.

    /// The endpoint `url` reads as, by the reader production uses.
    fn endpoint_at(url: &str) -> Endpoint {
        endpoint(&ProxyEndpoint {
            url: url.to_string(),
            source: "HTTPS_PROXY".to_string(),
        })
        .unwrap_or_else(|reason| panic!("{url}: {reason}"))
    }

    /// The endpoint of a test proxy, over `http://` and its own address.
    fn endpoint_for(proxy: &TestProxy) -> Endpoint {
        endpoint_at(&format!("http://{}", proxy.addr()))
    }

    /// `send_via_proxy` to `target` through `proxy`, whose own address is the only one pinned.
    fn proxied(
        proxy: &TestProxy,
        target: &str,
        budget: Duration,
    ) -> Result<http::Response<ureq::Body>, HopError> {
        send_via_proxy(
            &parse(target).unwrap_or_else(|reason| panic!("{target}: {reason}")),
            &endpoint_for(proxy),
            vec![proxy.addr()],
            Instant::now() + budget,
        )
    }

    /// §5.8's table, rows 1 and 3 (webfetch plan test 1): `ureq` connects to the proxy and writes
    /// `CONNECT {host}:{port}` with `Host`, `User-Agent` and `Proxy-Connection`, for an `http://`
    /// target too, and the request inside the tunnel is in origin form.
    #[test]
    fn a_proxied_hop_sends_connect_with_the_target_as_host_and_port_then_an_origin_form_request() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![("/p", Reply::text(200, "text/plain", "through the tunnel"))],
        );

        let mut response = proxied(&proxy, "http://a.test/p?q=1", AMPLE).expect("a response");

        assert_eq!(response.status(), 200);
        assert_eq!(drain(&mut response), b"through the tunnel");
        let requests = proxy.requests();
        assert_eq!(
            requests.len(),
            2,
            "the CONNECT, then the request: {requests:?}"
        );
        let connect = &requests[0];
        assert!(
            connect.raw.starts_with("CONNECT a.test:80 HTTP/1.1\r\n"),
            "{}",
            connect.raw
        );
        assert_eq!(connect.header("host"), Some("a.test:80"));
        assert_eq!(connect.header("user-agent"), Some(USER_AGENT));
        assert_eq!(connect.header("proxy-connection"), Some("Keep-Alive"));
        assert_eq!(
            connect.header("proxy-authorization"),
            None,
            "no credentials"
        );
        let inner = &requests[1];
        assert_eq!(inner.method, "GET");
        assert_eq!(inner.target, "/p?q=1", "origin form, not absolute form");
        assert_eq!(inner.header("host"), Some("a.test"));
        assert_eq!(inner.header("user-agent"), Some(USER_AGENT));
        assert_eq!(inner.header("accept"), Some(ACCEPT));
        assert_eq!(proxy.connections().len(), 1, "one connection carries both");
    }

    /// The `CONNECT` target is whatever the parsed URL says: a name, a literal, a non-default port,
    /// an IPv6 literal in brackets.
    #[test]
    fn a_proxied_hop_names_the_targets_own_port_and_literal_in_connect() {
        for (target, connect) in [
            ("http://a.test:8080/x", "CONNECT a.test:8080 HTTP/1.1"),
            (
                "http://93.184.216.34/x",
                "CONNECT 93.184.216.34:80 HTTP/1.1",
            ),
            (
                "http://93.184.216.34:81/x",
                "CONNECT 93.184.216.34:81 HTTP/1.1",
            ),
            (
                "http://[2606:4700::1111]/x",
                "CONNECT [2606:4700::1111]:80 HTTP/1.1",
            ),
        ] {
            let proxy = TestProxy::start(ConnectReply::Established, vec![("/x", Reply::new(204))]);

            let response = proxied(&proxy, target, AMPLE).expect("a response");

            assert_eq!(response.status(), 204, "{target}");
            let connects = proxy.connects();
            assert_eq!(connects.len(), 1, "{target}");
            assert!(
                connects[0].raw.starts_with(&format!("{connect}\r\n")),
                "{target}: {}",
                connects[0].raw
            );
        }
    }

    /// §5.8's table, row 1, last clause: "TLS to the target is then layered inside the tunnel". An
    /// `https://` target is tunnelled as `CONNECT host:443`, and the handshake happens after the
    /// `200`, over the tunnel: a "target" that answers the `ClientHello` in plaintext is a TLS
    /// failure, not a proxy refusal and not a connect failure, and the proxy saw the client speak
    /// after the `200` (it answered the first bytes it read). A successful handshake would need a
    /// certificate this crate's tests do not have, so this stops at the failure.
    #[test]
    fn an_https_target_is_tunnelled_as_host_443_and_tls_is_layered_inside_the_tunnel() {
        const REPLY: &[u8] = b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n";
        let proxy = TestProxy::start_raw(vec![(Duration::ZERO, REPLY.to_vec())]);

        let outcome = proxied(&proxy, "https://a.test/p", AMPLE);

        match outcome {
            Err(HopError::Tls { detail }) => assert!(!detail.is_empty()),
            other => panic!(
                "expected a TLS failure inside the tunnel, got {:?}",
                other.map(|r| r.status())
            ),
        }
        let connects = proxy.connects();
        assert_eq!(connects.len(), 1);
        assert!(
            connects[0]
                .raw
                .starts_with("CONNECT a.test:443 HTTP/1.1\r\n"),
            "{}",
            connects[0].raw
        );
        assert_eq!(connects[0].header("host"), Some("a.test:443"));
        let connections = proxy.connections_settled();
        assert_eq!(connections.len(), 1);
        assert_eq!(
            connections[0].bytes_written,
            (ESTABLISHED.len() + REPLY.len()) as u64,
            "the proxy answered the first bytes the client sent after the 200"
        );
    }

    /// §5.8's table, rows 2 and 4 (webfetch plan test 2): the proxy's host is resolved through the
    /// agent's own resolver, and the target's name never reaches it. A recording wrapper around the
    /// `PinnedResolver` of a proxied hop sees the proxy's host once and nothing else.
    #[test]
    fn on_a_proxied_hop_ureq_asks_the_resolver_for_the_proxys_host_only_never_the_target() {
        let proxy = TestProxy::start(
            ConnectReply::Established,
            vec![("/p", Reply::text(200, "text/plain", "ok"))],
        );
        let endpoint = endpoint_for(&proxy);
        let asked = Arc::new(Mutex::new(Vec::new()));
        let resolver = Recording {
            inner: PinnedResolver::new(endpoint.host.clone(), vec![proxy.addr()]),
            asked: Arc::clone(&asked),
        };
        let url = parse("http://a.test/p").expect("a URL");

        let mut response = send_through(&url, proxied_config(AMPLE, &endpoint), resolver, ample())
            .expect("a response");
        drain(&mut response);

        assert_eq!(
            *asked.lock().expect("not poisoned"),
            ["127.0.0.1"],
            "the proxy's host, once, and never a.test"
        );
        assert_eq!(proxy.connects().len(), 1);
    }

    /// The proxied hop's resolver is pinned to the proxy's host, so a resolver pinned to anything
    /// else (the target, say) fails the hop closed before any connection, the way a direct hop's
    /// does for a host it was not pinned to.
    #[test]
    fn a_proxied_hop_whose_resolver_is_pinned_to_another_host_fails_closed_before_any_connection() {
        let proxy = TestProxy::start(ConnectReply::Established, vec![("/p", Reply::new(200))]);
        let endpoint = endpoint_for(&proxy);
        let url = parse("http://a.test/p").expect("a URL");

        for pinned in ["a.test", "localhost", "127.0.0.2"] {
            let resolver = PinnedResolver::new(pinned, vec![proxy.addr()]);

            let outcome = send_through(&url, proxied_config(AMPLE, &endpoint), resolver, ample());

            match outcome {
                Err(HopError::Protocol { detail }) => assert!(
                    detail.contains("127.0.0.1") && detail.contains(pinned),
                    "{pinned}: {detail}"
                ),
                other => panic!(
                    "{pinned}: expected a refusal, got {:?}",
                    other.map(|r| r.status())
                ),
            }
        }
        assert!(proxy.connections().is_empty(), "nothing connected");
    }

    /// §5.8's table, rows 5 and 6 (webfetch plan test 13): the config of a proxied hop names the
    /// route's endpoint and nothing `Config::default()` read from the machine, resolves the target
    /// remotely, and carries no `NO_PROXY` list, so `ureq` never matches the target against one.
    #[test]
    fn the_proxied_config_is_the_endpoint_resolving_the_target_remotely_with_no_no_proxy_list() {
        let endpoint = endpoint_at("http://user:secret@127.0.0.1:9090/");

        let config = proxied_config(Duration::from_secs(7), &endpoint);

        let proxy = config.proxy().expect("a proxy on a proxied hop");
        assert_eq!(
            proxy, &endpoint.proxy,
            "the route's endpoint, whatever the machine exports"
        );
        assert_eq!(proxy.host(), "127.0.0.1");
        assert_eq!(proxy.port(), 9090);
        assert_eq!(proxy.protocol(), ureq::ProxyProtocol::Http);
        assert!(
            !proxy.resolve_target(),
            "the proxy resolves the target, not ureq"
        );
        for target in [
            "http://a.test/",
            "https://a.test/",
            "http://localhost/",
            "http://127.0.0.1/",
            "https://[::1]/",
            "http://10.0.0.1/",
        ] {
            let uri: http::Uri = target.parse().expect("a uri");
            assert!(!proxy.is_no_proxy(&uri), "{target}");
        }
        // The rest of the config is the direct hop's, line for line.
        assert_eq!(config.max_redirects(), 0);
        assert!(!config.http_status_as_error());
        assert_eq!(config.timeouts().global, Some(Duration::from_secs(7)));
    }

    /// Credentials in the proxy URL go to the proxy as `Proxy-Authorization` and nowhere else:
    /// `Basic` and the base64 of `user:secret`, on the `CONNECT` only.
    #[test]
    fn a_proxy_with_credentials_gets_proxy_authorization_on_the_connect_and_not_inside_the_tunnel()
    {
        let proxy = TestProxy::start(ConnectReply::Established, vec![("/p", Reply::new(204))]);
        let endpoint = endpoint_at(&format!("http://user:secret@{}", proxy.addr()));
        let url = parse("http://a.test/p").expect("a URL");

        let response =
            send_via_proxy(&url, &endpoint, vec![proxy.addr()], ample()).expect("a response");

        assert_eq!(response.status(), 204);
        let requests = proxy.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0].header("proxy-authorization"),
            Some("Basic dXNlcjpzZWNyZXQ=")
        );
        assert!(
            !requests[1].raw.contains("dXNlcjpzZWNyZXQ=") && !requests[1].raw.contains("secret"),
            "the target must not see the proxy's credentials: {}",
            requests[1].raw
        );
        assert_eq!(requests[1].header("proxy-authorization"), None);
    }

    /// §5.8's "How `ureq` does it", row 1: anything but a `200` fails the tunnel with
    /// `Error::ConnectProxyFailed`, which is a `ProxyRefused` carrying `ureq`'s own text, the code
    /// printed twice (`StatusCode::as_str` is the number).
    #[test]
    fn a_refused_connect_is_a_proxy_refusal_carrying_ureqs_own_text() {
        for status in [403u16, 407, 502] {
            let proxy =
                TestProxy::start(ConnectReply::Refused(status), vec![("/p", Reply::new(200))]);

            let outcome = proxied(&proxy, "http://a.test/p", AMPLE);

            assert_eq!(
                outcome.map(|r| r.status()),
                Err(HopError::ProxyRefused {
                    detail: format!("proxy server responded {status}/{status}")
                }),
                "{status}"
            );
            assert_eq!(proxy.connects().len(), 1, "{status}");
            assert_eq!(
                proxy.requests().len(),
                1,
                "{status}: nothing was sent after the refusal"
            );
        }
    }

    /// The other half of `ConnectProxyFailed` (`connect.rs:130-137`): a proxy that closes the
    /// connection without answering the `CONNECT` is also a refused tunnel, "did not respond",
    /// and not a connect failure: the connection was made, and the proxy is who dropped it.
    #[test]
    fn a_proxy_that_closes_without_answering_the_connect_is_a_proxy_refusal() {
        let proxy = TestProxy::start(ConnectReply::Close, vec![("/p", Reply::new(200))]);

        let outcome = proxied(&proxy, "http://a.test/p", AMPLE);

        assert_eq!(
            outcome.map(|r| r.status()),
            Err(HopError::ProxyRefused {
                detail: "proxy server did not respond".to_string()
            })
        );
        assert_eq!(proxy.connects().len(), 1);
    }

    /// A dead proxy is a connect failure, and the target hears nothing: this hop has no other
    /// route (Global Constraint 24). The target here is a live listener, named by its literal, which
    /// a silent direct fallback would have reached.
    #[test]
    fn a_dead_proxy_is_a_connect_error_and_a_live_target_is_never_reached_directly() {
        let witness = TestServer::start(vec![("/x", Reply::text(200, "text/plain", "reached"))]);
        let dead = {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
            listener.local_addr().expect("address")
        };
        let endpoint = endpoint_at(&format!("http://{dead}"));
        let target = parse(&format!("http://{}/x", witness.addr())).expect("a URL");

        let outcome = send_via_proxy(&target, &endpoint, vec![dead], ample());

        assert!(
            matches!(outcome, Err(HopError::Connect { .. })),
            "{:?}",
            outcome.map(|r| r.status())
        );
        assert!(witness.connections().is_empty(), "no direct retry");
        assert!(witness.requests().is_empty());
    }

    /// The proxy leg is bound by the budget: a proxy that reads the `CONNECT` and never answers it
    /// cannot hold the hop past its deadline. (`ureq`'s own `timeout_global` is what ends this one;
    /// the next test is the one that needs the absolute stage.)
    #[test]
    fn a_proxy_that_never_answers_the_connect_runs_into_the_deadline() {
        let proxy = TestProxy::start(ConnectReply::Silent, vec![]);
        let started = Instant::now();

        let outcome = proxied(&proxy, "http://a.test/p", BUDGET);

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(proxy.connects().len(), 1, "the CONNECT reached it");
    }

    /// The deadline stage wraps the tunnel too, "on a direct hop and a proxied one alike": the TLS
    /// handshake of an `https://` target that trickles in inside the tunnel (a valid record header,
    /// then one byte every 100 ms, the script of the direct test above) cannot outlive the budget.
    /// Without the stage under TLS, every read of the handshake gets the initial remaining time and
    /// this runs for the length of the drip.
    #[test]
    fn a_tls_handshake_that_trickles_in_inside_the_tunnel_cannot_outlive_the_deadline() {
        let mut script = vec![(Duration::ZERO, vec![0x16, 0x03, 0x03, 0x40, 0x00])];
        script.extend((0..200).map(|_| (Duration::from_millis(100), vec![0x01])));
        let proxy = TestProxy::start_raw(script);
        let started = Instant::now();

        let outcome = proxied(&proxy, "https://a.test/p", BUDGET);

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(
            started.elapsed() < BUDGET + SLACK,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(proxy.connects().len(), 1, "the tunnel was opened first");
    }

    /// `send_via_proxy` has an `Endpoint`, which only `proxy::endpoint` builds and which never holds
    /// a SOCKS proxy. If one were built by hand anyway, the connector chain (which lost `ureq`'s
    /// own SOCKS guard) must still refuse it, with nothing sent, instead of ignoring the proxy and
    /// connecting to the target directly (the coordinator's carry-forward from Task 5).
    #[test]
    fn send_via_proxy_still_refuses_a_socks_endpoint_built_by_hand_and_nothing_connects() {
        let witness = TestServer::start(vec![("/x", Reply::new(200))]);
        let target = parse(&format!("http://{}/x", witness.addr())).expect("a URL");
        for scheme in ["socks5", "socks5h", "socks4", "socks4a"] {
            let by_hand = Endpoint {
                proxy: ureq::Proxy::new(&format!("{scheme}://127.0.0.1:1080")).expect("a proxy"),
                host: "127.0.0.1".to_string(),
                port: 1080,
                display: format!("127.0.0.1:1080 ({scheme})"),
            };

            let outcome = send_via_proxy(&target, &by_hand, vec![witness.addr()], ample());

            match outcome {
                Err(HopError::Protocol { detail }) => {
                    assert!(
                        detail.contains("only http and https proxies"),
                        "{scheme}: {detail}"
                    );
                }
                other => panic!(
                    "{scheme}: expected a refusal, got {:?}",
                    other.map(|r| r.status())
                ),
            }
        }
        assert!(
            witness.connections().is_empty(),
            "nothing was sent anywhere"
        );
    }

    #[test]
    fn a_proxied_hop_whose_deadline_has_passed_sends_nothing() {
        let proxy = TestProxy::start(ConnectReply::Established, vec![("/p", Reply::new(200))]);

        let outcome = send_via_proxy(
            &parse("http://a.test/p").expect("a URL"),
            &endpoint_for(&proxy),
            vec![proxy.addr()],
            Instant::now(),
        );

        assert_eq!(outcome.map(|r| r.status()), Err(HopError::Timeout));
        assert!(proxy.connections().is_empty());
    }

    // ---- TLS: verified, with the URL's host, on both routes (R1 fix, 2026-10-02) ---------------
    //
    // As first built, no test in this file would have failed if verification had been weakened:
    // the TLS tests above answer the hello with plaintext or an alert, which fails the same way
    // whether certificates are checked or not. The module doc says what these pin and why.

    fn hash_of(tls: &TlsConfig) -> u64 {
        let mut hasher = DefaultHasher::new();
        tls.hash(&mut hasher);
        hasher.finish()
    }

    /// Every field of `config`'s `TlsConfig` that decides whether a certificate is believed is
    /// `ureq`'s default, said one field at a time so that a failure names the field; and the whole
    /// config hashes as the default does, so a field a later `ureq` adds is caught too.
    fn assert_tls_is_ureqs_default(config: &ureq::config::Config, route: &str) {
        let tls = config.tls_config();
        assert_eq!(
            tls.provider(),
            TlsProvider::Rustls,
            "{route}: the rustls provider"
        );
        assert!(
            !tls.disable_verification(),
            "{route}: verification is on, with no accept-everything verifier"
        );
        assert!(tls.use_sni(), "{route}: SNI is on");
        assert!(
            matches!(tls.root_certs(), RootCerts::WebPki),
            "{route}: the web roots, not {:?}",
            tls.root_certs()
        );
        assert!(
            tls.client_cert().is_none(),
            "{route}: no client certificate"
        );
        assert!(
            tls.unversioned_rustls_crypto_provider().is_none(),
            "{route}: `ureq` picks its own crypto provider"
        );
        assert_eq!(
            hash_of(tls),
            hash_of(&TlsConfig::default()),
            "{route}: not `ureq`'s default in some field"
        );
    }

    #[test]
    fn agent_config_leaves_tls_verification_on_with_the_webpki_roots_and_sni_on_a_direct_hop() {
        assert_tls_is_ureqs_default(&config(), "direct");
    }

    #[test]
    fn the_proxied_config_leaves_tls_verification_on_with_the_webpki_roots_and_sni() {
        let endpoint = endpoint_at("http://user:secret@127.0.0.1:9090/");

        let config = proxied_config(Duration::from_secs(7), &endpoint);

        assert!(config.proxy().is_some(), "the premise: a proxied config");
        assert_tls_is_ureqs_default(&config, "proxied");
    }

    /// A fatal alert (`handshake_failure`): what a raw server says to end a hello at once, so that
    /// a test that reads the hello does not wait for a handshake that will not come.
    const TLS_ALERT: [u8; 7] = [0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28];

    /// What rustls (0.23.43, through `ureq`) prints for the three ways the replayed flight can
    /// fail, which `hop_error` carries as a TLS detail: the issuer is not trusted, the name is not
    /// in the certificate (`CertificateError::NotValidForNameContext`), and the signature over the
    /// key exchange does not verify (`BadSignature`). A `cargo update -p ureq` that rewords one
    /// fails the tests below, which is the point: read what changed.
    const UNKNOWN_ISSUER: &str = "UnknownIssuer";
    const NOT_VALID_FOR_NAME: &str = "certificate not valid for name";
    const BAD_SIGNATURE: &str = "BadSignature";

    /// The detail of a TLS failure, asserting that the hop ended as one.
    fn tls_detail(outcome: Result<http::Response<ureq::Body>, HopError>, what: &str) -> String {
        match outcome {
            Err(HopError::Tls { detail }) => detail,
            other => panic!(
                "{what}: expected a TLS failure, got {:?}",
                other.map(|response| response.status())
            ),
        }
    }

    /// The name a `ClientHello` carried, read off the first flight a raw server kept.
    fn sni_heard_by(connection: &Connection) -> Result<Option<String>, String> {
        client_hello_server_name(&connection.first_flight)
    }

    /// The name in the hello is the URL's host: not the address the connection went to (which a
    /// pinned resolver chose), and not an IP, which would make the certificate check meaningless.
    #[test]
    fn a_direct_https_hop_sends_the_urls_host_as_its_sni_and_not_the_address_it_connected_to() {
        let server = TestServer::start_raw(vec![(Duration::ZERO, TLS_ALERT.to_vec())]);
        let url = parse(&format!(
            "https://www.example.test:{}/",
            server.addr().port()
        ))
        .expect("a URL");

        let outcome = send(&url, vec![server.addr()], ample());

        tls_detail(outcome, "direct");
        let connections = server.connections();
        assert_eq!(connections.len(), 1);
        assert_eq!(
            sni_heard_by(&connections[0]),
            Ok(Some("www.example.test".to_string())),
            "the connection went to {}",
            server.addr()
        );
    }

    /// The same inside a tunnel: the `ClientHello` is read off what the raw proxy hears after the
    /// `200`, and names the target, not the proxy it travelled through.
    #[test]
    fn a_proxied_https_hop_sends_the_targets_host_as_its_sni_inside_the_tunnel() {
        let proxy = TestProxy::start_raw(vec![(Duration::ZERO, TLS_ALERT.to_vec())]);

        let outcome = proxied(&proxy, "https://www.example.test/p", AMPLE);

        tls_detail(outcome, "proxied");
        let connections = proxy.connections();
        assert_eq!(connections.len(), 1);
        assert_eq!(
            connections[0].requests[0].target, "www.example.test:443",
            "the tunnel was opened for the target"
        );
        assert_eq!(
            sni_heard_by(&connections[0]),
            Ok(Some("www.example.test".to_string())),
            "the proxy is {}",
            proxy.addr()
        );
    }

    /// RFC 6066 §3: an IP literal is not a host name, so rustls sends no `server_name` for one. The
    /// reader tells that from a hello it could not read, which is an error.
    #[test]
    fn an_https_hop_to_an_ip_literal_sends_no_sni() {
        let server = TestServer::start_raw(vec![(Duration::ZERO, TLS_ALERT.to_vec())]);
        let url = parse(&format!("https://127.0.0.1:{}/", server.addr().port())).expect("a URL");

        let outcome = send(&url, vec![server.addr()], ample());

        tls_detail(outcome, "an IP literal");
        let connections = server.connections();
        assert_eq!(connections.len(), 1);
        assert_eq!(sni_heard_by(&connections[0]), Ok(None));
    }

    /// The recorded flight, as a raw server's whole script.
    fn replaying_server() -> TestServer {
        TestServer::start_raw(vec![(Duration::ZERO, tls12_server_flight())])
    }

    /// The same flight as the tunnel of a raw proxy.
    fn replaying_proxy() -> TestProxy {
        TestProxy::start_raw(vec![(Duration::ZERO, tls12_server_flight())])
    }

    /// The production config's lines plus one: the test CA is the only root, instead of the web
    /// roots. The flight's leaf chains to it.
    fn trusting_the_test_ca(proxy: Option<ureq::Proxy>) -> ureq::config::Config {
        let ca = Certificate::from_pem(TLS12_TEST_CA_PEM.as_bytes()).expect("the test CA is PEM");
        config_builder(AMPLE, proxy)
            .tls_config(
                TlsConfig::builder()
                    .root_certs(RootCerts::new_with_certs(&[ca]))
                    .build(),
            )
            .build()
    }

    /// A certificate for `a.test` from a CA the web roots do not hold: the production config
    /// refuses it, every time (each handshake has a fresh client random, which the refusal must not
    /// depend on). Verification disabled, or a connector that does not verify, would go on to
    /// fail somewhere else, or not at all.
    #[test]
    fn a_replayed_tls12_flight_from_an_untrusted_ca_is_refused_as_unknown_issuer_on_a_direct_hop() {
        let server = replaying_server();
        let url = parse(&format!("https://a.test:{}/", server.addr().port())).expect("a URL");

        for round in 1..=3 {
            let detail = tls_detail(send(&url, vec![server.addr()], ample()), "direct");

            assert!(detail.contains(UNKNOWN_ISSUER), "round {round}: {detail}");
        }
        assert_eq!(server.connections().len(), 3, "one handshake per round");
    }

    #[test]
    fn a_replayed_tls12_flight_from_an_untrusted_ca_is_refused_as_unknown_issuer_inside_a_tunnel() {
        let proxy = replaying_proxy();

        for round in 1..=3 {
            let detail = tls_detail(proxied(&proxy, "https://a.test/p", AMPLE), "proxied");

            assert!(detail.contains(UNKNOWN_ISSUER), "round {round}: {detail}");
        }
        let connects = proxy.connects();
        assert_eq!(connects.len(), 3, "one tunnel per round");
        assert!(
            connects
                .iter()
                .all(|connect| connect.target == "a.test:443")
        );
    }

    /// With the test CA trusted the flight's chain is good, so what is left to refuse is the name:
    /// `a.test` is in the certificate and no other name is, not a sibling, not a subdomain and not
    /// an IP literal (the address this hop connects to, which a name-only certificate is not for).
    #[test]
    fn with_the_test_ca_trusted_a_replayed_flight_is_refused_for_its_name_on_a_direct_hop() {
        let server = replaying_server();
        let port = server.addr().port();

        for host in ["b.test", "www.a.test", "xa.test", "127.0.0.1"] {
            let url = parse(&format!("https://{host}:{port}/")).expect("a URL");
            let resolver = PinnedResolver::for_url(&url, vec![server.addr()]);

            let outcome = send_through(&url, trusting_the_test_ca(None), resolver, ample());

            let detail = tls_detail(outcome, host);
            assert!(
                detail.contains(&format!("{NOT_VALID_FOR_NAME} \"{host}\"")),
                "{host}: {detail}"
            );
        }
    }

    #[test]
    fn with_the_test_ca_trusted_a_replayed_flight_is_refused_for_its_name_inside_a_tunnel() {
        let proxy = replaying_proxy();
        let endpoint = endpoint_for(&proxy);

        for host in ["b.test", "www.a.test", "xa.test", "93.184.216.34"] {
            let url = parse(&format!("https://{host}/")).expect("a URL");
            let resolver = PinnedResolver::new(endpoint.host.clone(), vec![proxy.addr()]);
            let config = trusting_the_test_ca(Some(endpoint.proxy.clone()));

            let outcome = send_through(&url, config, resolver, ample());

            let detail = tls_detail(outcome, host);
            assert!(
                detail.contains(&format!("{NOT_VALID_FOR_NAME} \"{host}\"")),
                "{host}: {detail}"
            );
        }
    }

    /// The control for the two tests above: the right name, with the test CA trusted, gets past
    /// both certificate checks, so those tests' refusal is the name check refusing and not some
    /// other failure that happens to say the same. The handshake still fails, later, at the one
    /// thing a replay cannot satisfy: the signature, which was made for another client.
    #[test]
    fn with_the_test_ca_trusted_the_right_name_gets_past_the_certificate_checks_on_both_routes() {
        let server = replaying_server();
        let direct_url =
            parse(&format!("https://a.test:{}/", server.addr().port())).expect("a URL");
        let direct = send_through(
            &direct_url,
            trusting_the_test_ca(None),
            PinnedResolver::for_url(&direct_url, vec![server.addr()]),
            ample(),
        );
        let proxy = replaying_proxy();
        let endpoint = endpoint_for(&proxy);
        let tunnelled = send_through(
            &parse("https://a.test/p").expect("a URL"),
            trusting_the_test_ca(Some(endpoint.proxy.clone())),
            PinnedResolver::new(endpoint.host.clone(), vec![proxy.addr()]),
            ample(),
        );

        for (route, outcome) in [("direct", direct), ("proxied", tunnelled)] {
            let detail = tls_detail(outcome, route);
            assert!(
                !detail.contains(UNKNOWN_ISSUER) && !detail.contains(NOT_VALID_FOR_NAME),
                "{route}: refused for its certificate: {detail}"
            );
            assert!(detail.contains(BAD_SIGNATURE), "{route}: {detail}");
        }
    }

    /// The premise of webfetch.md §3.3's narrowed `Content-Length` row (R1 fix, 2026-10-02): `ureq`
    /// removes `Content-Encoding` and `Content-Length` from the head of a response it decompresses
    /// (`ureq-3.4.0/src/run.rs:112-119`), and `Body::content_length()` is `None` for one
    /// (`body/mod.rs:195-200`), so the length a gzip response declares is not on the response this
    /// crate is handed, and the declared-length check has nothing to read. An uncompressed response
    /// keeps both. If a `ureq` update changes this, this test fails, and the row can be widened.
    #[test]
    fn ureq_removes_the_length_and_encoding_of_a_gzip_response_so_a_declared_length_cannot_be_read()
    {
        let server = TestServer::start(vec![
            (
                "/gzip",
                Reply::new(200)
                    .header("Content-Type", "text/plain")
                    .header("Content-Encoding", "gzip")
                    .piece(GZIP_5000_A),
            ),
            ("/plain", Reply::text(200, "text/plain", "hello")),
        ]);

        // What the server really sends, read off a plain socket: both headers, the length being
        // the compressed one (41 bytes).
        let mut socket = std::net::TcpStream::connect(server.addr()).expect("connect");
        io::Write::write_all(
            &mut socket,
            b"GET /gzip HTTP/1.1\r\nHost: a.test\r\nConnection: close\r\n\r\n",
        )
        .expect("send a request");
        let mut wire = Vec::new();
        io::Read::read_to_end(&mut socket, &mut wire).expect("read the response");
        let wire = String::from_utf8_lossy(&wire);
        assert!(wire.contains("Content-Encoding: gzip\r\n"), "{wire:?}");
        assert!(wire.contains("Content-Length: 41\r\n"), "{wire:?}");

        let gzip = hop(&server, "a.test", "/gzip", AMPLE).expect("a response");
        let plain = hop(&server, "a.test", "/plain", AMPLE).expect("a response");

        assert_eq!(gzip.status(), 200);
        assert!(gzip.headers().get("content-length").is_none());
        assert!(gzip.headers().get("content-encoding").is_none());
        assert_eq!(gzip.body().content_length(), None);
        assert_eq!(
            plain
                .headers()
                .get("content-length")
                .map(|value| value.as_bytes()),
            Some(&b"5"[..])
        );
        assert_eq!(plain.body().content_length(), Some(5));
    }
}
