//! Resolution with a deadline and whole-set vetting (webfetch.md §5.2, §5.5, §7.7): the system
//! resolver, the `#[cfg(test)]` table resolver and loopback allowance, and, from Task 6b, the
//! proxied hop's local-answer check (§5.8).
//!
//! **One hop's first half.** [`resolve_and_vet`] turns the host a human approved into the set of
//! addresses the connection may use, or a refusal: resolve once (an IP literal resolves to
//! itself), classify **every** address the resolver returned with `guard::classify` and refuse
//! the whole set if any one is refused, then keep at most [`MAX_RESOLVED_ADDRS`] of them,
//! deduplicated and in resolver order. Never `take(16)` before classifying, the way `ureq`'s own
//! resolver does: a 17th answer would escape the whole-set rule (webfetch.md §5.5, design review
//! of 2026-10-02). `http.rs` then connects to exactly that set and nothing else.
//!
//! **The deadline.** A system lookup is `getaddrinfo`, which cannot be interrupted, so it runs on
//! a helper thread and the caller waits with `recv_timeout(deadline - now)`: the `ureq`
//! `resolve_async` pattern (Global Constraint 1). A lookup that outlives the deadline is
//! abandoned, not cancelled.
//!
//! **A proxied hop's lookups** (webfetch.md §5.8, Task 6b). Through a proxy the connect is to the
//! proxy and the proxy resolves the target, so §5.2's resolve, vet and connect-to-the-vetted-set
//! cannot hold, and the target is never handed to `ureq`'s resolver. [`precheck_proxied`] resolves
//! the target's *name* here, best-effort, and refuses only if some answer is in a class a proxy on
//! this machine or its network could reach (the "Through a proxy" column of §5.3 and §5.4,
//! `Reach::Local`); a failed or late lookup refuses nothing, because a blocked name may not resolve
//! here at all. [`refuse_literal`] holds an IP-literal target to the whole guard, as on a direct
//! hop. [`resolve_proxy_host`] resolves the *proxy's* host, **unclassified**: a proxy is
//! configuration, and the guard never classifies it (Global Constraint 25). None of the three
//! consults the [`Allowance`], which applies to direct hops only (§7.7).
//!
//! **The test seam** (webfetch.md §7.7, Global Constraint 16). `Resolver::Table` and
//! `Allowance::TestServer` exist only under `#[cfg(test)]`: no build a user runs contains them,
//! and the allowance admits exactly one `ip:port`, so the guard is exercised against loopback and
//! never switched off. It applies to direct hops only.

use std::fmt;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
#[cfg(test)]
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::constants::MAX_RESOLVED_ADDRS;
use crate::guard::{self, Reach, Verdict};
use crate::url::Host;

/// Why one hop failed before it produced a response: the "DNS, connect, TLS, or a malformed
/// response" row of webfetch.md §3.3, plus the guard's refusal and the deadline. `fetch.rs` (Task
/// 6) maps each variant to a `Fetched` outcome, adding the host and, on a proxied hop, the route.
///
/// The `detail` strings are the library's or the operating system's own text and are bounded and
/// neutralized where they are printed (Global Constraint 26), not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HopError {
    /// The name could not be resolved, or resolved to nothing.
    Dns {
        /// The resolver's own text.
        detail: String,
    },
    /// An address the host resolves to is refused by the guard (webfetch.md §5.2). The whole answer
    /// set is refused, never a filtered subset; this names the first refused address in resolver
    /// order. On a proxied hop (§5.8) it is [`precheck_proxied`]'s refusal of a name's local answer
    /// or [`refuse_literal`]'s of an IP-literal target; `fetch.rs` says which.
    Blocked {
        /// The refused address.
        address: IpAddr,
        /// The CIDR text of the row that refused it (`"127.0.0.0/8"`).
        range: &'static str,
        /// What the range is (`"a loopback address"`).
        what: &'static str,
    },
    /// The connection could not be made, or broke before a response head arrived.
    Connect {
        /// The operating system's text.
        detail: String,
    },
    /// A proxy answered `CONNECT` with something other than 200, or closed without answering it
    /// (webfetch.md §5.8).
    ProxyRefused {
        /// `ureq`'s text: "proxy server responded 403/403", or "proxy server did not respond".
        detail: String,
    },
    /// The TLS handshake or certificate check failed.
    Tls {
        /// The TLS library's text.
        detail: String,
    },
    /// The call's deadline passed (webfetch.md §3.5).
    Timeout,
    /// A malformed or broken response, or a response that stopped partway through its body.
    Protocol {
        /// What was wrong.
        detail: String,
    },
}

impl fmt::Display for HopError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HopError::Dns { detail } => write!(f, "could not resolve the host: {detail}"),
            HopError::Blocked {
                address,
                range,
                what,
            } => write!(f, "{address} is {what} ({range})"),
            HopError::Connect { detail } => write!(f, "could not connect: {detail}"),
            HopError::ProxyRefused { detail } => {
                write!(f, "the proxy refused the tunnel: {detail}")
            }
            HopError::Tls { detail } => write!(f, "TLS failed: {detail}"),
            HopError::Timeout => f.write_str("the deadline passed"),
            HopError::Protocol { detail } => write!(f, "bad response: {detail}"),
        }
    }
}

impl std::error::Error for HopError {}

/// Where a name's addresses come from.
#[derive(Debug)]
pub(crate) enum Resolver {
    /// The operating system's resolver (`getaddrinfo`, through `ToSocketAddrs`), on a helper
    /// thread bounded by the deadline.
    System,
    /// Fixed answers for names such as `a.test` and `b.test` (RFC 6761 reserves `.test`), for this
    /// crate's own tests (webfetch.md §7.7). See [`TableResolver`].
    #[cfg(test)]
    Table(TableResolver),
}

/// Which addresses a direct hop may connect to besides the public ones the classifier admits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Allowance {
    /// The only variant in every build but this crate's own unit tests: whatever
    /// `guard::classify` refuses is refused.
    PublicOnly,
    /// Exactly one socket address, the test server's `ip:port`, is admitted. Any other loopback
    /// address, `127.0.0.1` on another port included, still meets the real classifier
    /// (Global Constraint 16, webfetch.md §7.7).
    #[cfg(test)]
    TestServer(SocketAddr),
}

impl Allowance {
    /// Whether `address` is admitted without being classified: only the test server's own.
    fn admits(&self, address: SocketAddr) -> bool {
        match self {
            Allowance::PublicOnly => {
                let _ = address;
                false
            }
            #[cfg(test)]
            Allowance::TestServer(allowed) => *allowed == address,
        }
    }
}

/// The `#[cfg(test)]` table resolver (webfetch.md §7.7): fixed answers, a record of every lookup,
/// and an optional delay per name.
///
/// **A name listed twice answers its first entry on its first lookup and its second on every
/// later one** (coordinator ruling R4, 2026-10-02): DNS rebinding between hops, which a redirect
/// that keeps its port needs, since one that changes the port is no longer followed. The plan
/// wrote the payload as a bare `Vec<(String, Vec<IpAddr>)>`; this struct holds that same `Vec`
/// beside the record and the delays, which a bare `Vec` has nowhere to keep.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TableResolver {
    entries: Vec<(String, Vec<IpAddr>)>,
    delays: Vec<(String, Duration)>,
    lookups: Mutex<Vec<String>>,
}

#[cfg(test)]
impl TableResolver {
    /// Records the lookup and returns the answer for `name` and how long to delay it. The record
    /// is made when the lookup is *asked*, so a lookup abandoned at its deadline is still on it.
    fn answer(&self, name: &str) -> Result<(Vec<IpAddr>, Duration), HopError> {
        let mut lookups = self
            .lookups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let earlier = lookups.iter().filter(|asked| *asked == name).count();
        lookups.push(name.to_string());
        drop(lookups);

        let answers: Vec<&Vec<IpAddr>> = self
            .entries
            .iter()
            .filter(|(candidate, _)| candidate == name)
            .map(|(_, addresses)| addresses)
            .collect();
        let Some(last) = answers.len().checked_sub(1) else {
            return Err(HopError::Dns {
                detail: format!("the test table has no entry for {name}"),
            });
        };
        let delay = self
            .delays
            .iter()
            .find(|(candidate, _)| candidate == name)
            .map_or(Duration::ZERO, |(_, delay)| *delay);
        Ok((answers[earlier.min(last)].clone(), delay))
    }
}

#[cfg(test)]
impl Resolver {
    /// A table resolver answering `entries`, in the order they are listed per name.
    pub(crate) fn table(entries: Vec<(String, Vec<IpAddr>)>) -> Resolver {
        Resolver::Table(TableResolver {
            entries,
            delays: Vec::new(),
            lookups: Mutex::new(Vec::new()),
        })
    }

    /// Delays every answer for `name` by `delay`, so a lookup can outlive a deadline. Has no
    /// effect on [`Resolver::System`].
    pub(crate) fn delaying(mut self, name: &str, delay: Duration) -> Resolver {
        if let Resolver::Table(table) = &mut self {
            table.delays.push((name.to_string(), delay));
        }
        self
    }

    /// The names looked up so far, in order, one entry per lookup. A literal is never looked up,
    /// and a name refused before any lookup is not on it. Always empty for
    /// [`Resolver::System`], which keeps no record.
    pub(crate) fn lookups(&self) -> Vec<String> {
        match self {
            Resolver::System => Vec::new(),
            Resolver::Table(table) => table
                .lookups
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        }
    }
}

/// webfetch.md §5.2: resolve once (a literal resolves to itself), classify every address with
/// `guard::classify`, and refuse the whole set if any one is refused. At most
/// [`MAX_RESOLVED_ADDRS`], deduplicated, in resolver order. A system lookup runs on a helper
/// thread and waits with `recv_timeout(deadline - now)`.
///
/// `port` is the URL's own: every returned address carries it, and the allowance compares it, so
/// `127.0.0.1` on one port can be admitted while `127.0.0.1` on another is refused.
pub(crate) fn resolve_and_vet(
    host: &Host,
    port: u16,
    deadline: Instant,
    resolver: &Resolver,
    allowance: &Allowance,
) -> Result<Vec<SocketAddr>, HopError> {
    let answered = match host {
        Host::V4(address) => vec![SocketAddr::new(IpAddr::V4(*address), port)],
        Host::V6(address) => vec![SocketAddr::new(IpAddr::V6(*address), port)],
        Host::Name(name) => lookup(resolver, name, port, deadline)?,
    };
    vet(answered, allowance)
}

/// Resolves `name` with `resolver`, bounded by `deadline`. The addresses are as the resolver
/// returned them: not classified, not deduplicated and not cut, which is [`vet`]'s work.
pub(crate) fn lookup(
    resolver: &Resolver,
    name: &str,
    port: u16,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, HopError> {
    // Before anything is asked or started: a hop whose budget is spent looks nothing up.
    if deadline.saturating_duration_since(Instant::now()).is_zero() {
        return Err(HopError::Timeout);
    }
    let answered = match resolver {
        Resolver::System => {
            let name = name.to_string();
            run_bounded(deadline, move || lookup_system(&name, port))?
        }
        #[cfg(test)]
        Resolver::Table(table) => {
            let (addresses, delay) = table.answer(name)?;
            run_bounded(deadline, move || {
                thread::sleep(delay);
                Ok(addresses
                    .into_iter()
                    .map(|address| SocketAddr::new(address, port))
                    .collect())
            })?
        }
    };
    if answered.is_empty() {
        return Err(HopError::Dns {
            detail: "the lookup returned no addresses".to_string(),
        });
    }
    Ok(answered)
}

/// `getaddrinfo` through `ToSocketAddrs`: the call `ureq`'s own resolver makes.
fn lookup_system(name: &str, port: u16) -> Result<Vec<SocketAddr>, HopError> {
    (name, port)
        .to_socket_addrs()
        .map(Iterator::collect)
        .map_err(|error| HopError::Dns {
            detail: error.to_string(),
        })
}

/// Runs `job` on a helper thread and waits for it until `deadline`. A thread that outlives the
/// deadline is abandoned: it finishes, finds nobody listening and ends.
fn run_bounded(
    deadline: Instant,
    job: impl FnOnce() -> Result<Vec<SocketAddr>, HopError> + Send + 'static,
) -> Result<Vec<SocketAddr>, HopError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(HopError::Timeout);
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("webfetch-lookup".to_string())
        .spawn(move || {
            // The receiver is gone when the deadline passed first: nobody to tell.
            let _ = sender.send(job());
        })
        .map_err(|error| HopError::Dns {
            detail: format!("could not start the lookup thread: {error}"),
        })?;
    match receiver.recv_timeout(remaining) {
        Ok(answer) => answer,
        Err(RecvTimeoutError::Timeout) => Err(HopError::Timeout),
        Err(RecvTimeoutError::Disconnected) => Err(HopError::Dns {
            detail: "the lookup thread ended without an answer".to_string(),
        }),
    }
}

/// Classifies every address the resolver returned and refuses the whole set if any one is
/// refused, then keeps the first [`MAX_RESOLVED_ADDRS`], deduplicated, in resolver order. The two
/// steps are in that order on purpose: classifying after the cut would let a 17th answer escape.
fn vet(answered: Vec<SocketAddr>, allowance: &Allowance) -> Result<Vec<SocketAddr>, HopError> {
    for address in &answered {
        if allowance.admits(*address) {
            continue;
        }
        match guard::classify(address.ip()) {
            Verdict::Public => {}
            Verdict::Refused { range, what, .. } => {
                return Err(HopError::Blocked {
                    address: address.ip(),
                    range,
                    what,
                });
            }
        }
    }
    Ok(keep_first(answered))
}

/// The first [`MAX_RESOLVED_ADDRS`] of `answered`, deduplicated, in resolver order. Never
/// classifies: what is vetted first is [`vet`]'s work, and a proxy's host is not vetted at all.
fn keep_first(answered: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let mut kept: Vec<SocketAddr> = Vec::with_capacity(answered.len().min(MAX_RESOLVED_ADDRS));
    for address in answered {
        if kept.len() == MAX_RESOLVED_ADDRS {
            break;
        }
        if !kept.contains(&address) {
            kept.push(address);
        }
    }
    kept
}

// ---- a proxied hop (webfetch.md §5.8) ---------------------------------------------------------

/// The check by the local answer, for a proxied hop to a host **name** (webfetch.md §5.8, "the check
/// on a proxied hop", step 2): resolve `name` here, best-effort, within the earlier of `deadline`
/// and `bound` from now, and refuse the hop if **any** answer is in a class a proxy on this machine
/// or its network could reach, which is the guard's `Reach::Local`: loopback, unspecified, private,
/// CGNAT, link-local with the metadata endpoints, `192.0.0.0/24`, the benchmarking range (the
/// fake-IP pool, coordinator ruling R5), unique-local, site-local, local-use NAT64 and the
/// embedded-IPv4 forms of them. Answers no proxy will connect to (`Reach::NotLocal`: Teredo,
/// documentation, multicast, reserved, broadcast, unallocated IPv6) are ignored, so the poisoned
/// `2001::1` that local DNS gives `www.google.com` passes.
///
/// **A failed or late lookup refuses nothing** and returns `Ok(())`: a blocked name may not resolve
/// here at all, and the proxy resolves it on its own side (hermes makes the same call, §5.8).
/// `bound` is [`PROXIED_PRECHECK_TIMEOUT`](crate::constants::PROXIED_PRECHECK_TIMEOUT) in
/// production; the caller owns it so that a test can scale it down.
///
/// **Every answer the resolver returned is judged**, never only the first 16 (design review,
/// 2026-10-02): the proxy resolves again and may pick any of them. The refusal is the first local
/// answer in resolver order, as a [`HopError::Blocked`]; the caller says it was a proxied hop's.
/// The [`Allowance`] is not consulted.
pub(crate) fn precheck_proxied(
    name: &str,
    port: u16,
    deadline: Instant,
    resolver: &Resolver,
    bound: Duration,
) -> Result<(), HopError> {
    let within = deadline.min(Instant::now() + bound);
    let Ok(answered) = lookup(resolver, name, port, within) else {
        return Ok(());
    };
    for address in &answered {
        match guard::classify(address.ip()) {
            Verdict::Refused {
                range,
                what,
                reach: Reach::Local,
            } => {
                return Err(HopError::Blocked {
                    address: address.ip(),
                    range,
                    what,
                });
            }
            Verdict::Refused {
                reach: Reach::NotLocal,
                ..
            }
            | Verdict::Public => {}
        }
    }
    Ok(())
}

/// The check for a proxied hop to an **IP literal** (webfetch.md §5.8, step 1): the guard holds
/// exactly as it does on a direct hop, so any refused address is refused, whatever its reach, and
/// the tunnel goes to the literal only if it is public. The [`Allowance`] is not consulted.
pub(crate) fn refuse_literal(address: IpAddr) -> Result<(), HopError> {
    match guard::classify(address) {
        Verdict::Public => Ok(()),
        Verdict::Refused { range, what, .. } => Err(HopError::Blocked {
            address,
            range,
            what,
        }),
    }
}

/// Resolves a proxy's host for the `PinnedResolver` of a proxied hop: within `deadline`, through
/// `resolver`, **unclassified**, at most [`MAX_RESOLVED_ADDRS`], deduplicated, in resolver order.
/// The proxy is configuration and the guard never classifies it (Global Constraint 25): it is
/// usually on loopback, and the loopback allowance is not consulted.
///
/// `host` is spelled the way `ureq::Proxy::host` spells it, an IPv6 literal in brackets. A literal
/// resolves to itself, with `port`, and no lookup is made.
pub(crate) fn resolve_proxy_host(
    host: &str,
    port: u16,
    deadline: Instant,
    resolver: &Resolver,
) -> Result<Vec<SocketAddr>, HopError> {
    let unbracketed = host
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(address) = unbracketed.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(address, port)]);
    }
    Ok(keep_first(lookup(resolver, host, port, deadline)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testserver::TestServer;
    use std::net::{Ipv4Addr, Ipv6Addr};

    /// A deadline far enough away that no test here meets it by accident.
    fn far() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    fn ip(text: &str) -> IpAddr {
        text.parse()
            .unwrap_or_else(|error| panic!("{text:?} is not an address: {error}"))
    }

    fn name(text: &str) -> Host {
        Host::Name(text.to_string())
    }

    /// The `i`th address of 93.184.216.0/24: public, and distinct for each `i`.
    fn public(i: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(93, 184, 216, i))
    }

    fn table(entries: &[(&str, Vec<IpAddr>)]) -> Resolver {
        Resolver::table(
            entries
                .iter()
                .map(|(name, addresses)| (name.to_string(), addresses.clone()))
                .collect(),
        )
    }

    /// What the guard says about `address`, as the `Blocked` error a hop reports.
    fn blocked(address: &str) -> HopError {
        let address = ip(address);
        match guard::classify(address) {
            Verdict::Refused { range, what, .. } => HopError::Blocked {
                address,
                range,
                what,
            },
            Verdict::Public => panic!("{address} should be refused"),
        }
    }

    fn vetted(
        host: &Host,
        port: u16,
        resolver: &Resolver,
        allowance: &Allowance,
    ) -> Result<Vec<SocketAddr>, HopError> {
        resolve_and_vet(host, port, far(), resolver, allowance)
    }

    // ---- literals ----------------------------------------------------------------------------

    #[test]
    fn a_literal_resolves_to_itself_with_the_port_and_no_lookup() {
        let resolver = table(&[]);

        let v4 = vetted(
            &Host::V4(Ipv4Addr::new(93, 184, 216, 34)),
            8080,
            &resolver,
            &Allowance::PublicOnly,
        );
        let v6 = vetted(
            &Host::V6("2606:4700::1111".parse::<Ipv6Addr>().expect("an address")),
            443,
            &resolver,
            &Allowance::PublicOnly,
        );

        assert_eq!(
            v4,
            Ok(vec![
                "93.184.216.34:8080".parse().expect("a socket address")
            ])
        );
        assert_eq!(
            v6,
            Ok(vec![
                "[2606:4700::1111]:443".parse().expect("a socket address")
            ])
        );
        assert!(
            resolver.lookups().is_empty(),
            "a literal is never looked up"
        );
    }

    #[test]
    fn a_literal_is_classified_like_any_other_address() {
        let resolver = table(&[]);

        assert_eq!(
            vetted(
                &Host::V4(Ipv4Addr::LOCALHOST),
                80,
                &resolver,
                &Allowance::PublicOnly
            ),
            Err(blocked("127.0.0.1"))
        );
        assert_eq!(
            vetted(
                &Host::V6(Ipv6Addr::LOCALHOST),
                80,
                &resolver,
                &Allowance::PublicOnly
            ),
            Err(blocked("::1"))
        );
        assert_eq!(
            vetted(
                &Host::V4(Ipv4Addr::new(169, 254, 169, 254)),
                80,
                &resolver,
                &Allowance::PublicOnly
            ),
            Err(blocked("169.254.169.254"))
        );
    }

    // ---- the table resolver ------------------------------------------------------------------

    #[test]
    fn a_table_name_resolves_to_its_addresses_in_order_on_the_asked_port() {
        let resolver = table(&[("a.test", vec![public(2), public(1)])]);

        let answer = vetted(&name("a.test"), 8443, &resolver, &Allowance::PublicOnly);

        assert_eq!(
            answer,
            Ok(vec![
                SocketAddr::new(public(2), 8443),
                SocketAddr::new(public(1), 8443)
            ])
        );
        assert_eq!(resolver.lookups(), ["a.test"]);
    }

    #[test]
    fn a_name_missing_from_the_table_is_a_dns_failure() {
        let resolver = table(&[("a.test", vec![public(1)])]);

        let answer = vetted(&name("b.test"), 80, &resolver, &Allowance::PublicOnly);

        assert!(matches!(answer, Err(HopError::Dns { .. })), "{answer:?}");
        assert_eq!(
            resolver.lookups(),
            ["b.test"],
            "the failed lookup was asked"
        );
    }

    #[test]
    fn an_empty_answer_is_a_dns_failure() {
        let resolver = table(&[("a.test", vec![])]);

        let answer = vetted(&name("a.test"), 80, &resolver, &Allowance::PublicOnly);

        assert_eq!(
            answer,
            Err(HopError::Dns {
                detail: "the lookup returned no addresses".to_string()
            })
        );
    }

    /// Coordinator ruling R4: a name listed twice answers its first entry on its first lookup and
    /// its second on every later one, so DNS rebinding between hops can be tested.
    #[test]
    fn a_name_listed_twice_answers_its_two_entries_in_order_the_second_repeating() {
        let resolver = table(&[
            ("a.test", vec![public(1)]),
            ("b.test", vec![public(9)]),
            ("a.test", vec![public(2)]),
        ]);
        let allowance = Allowance::PublicOnly;

        let first = vetted(&name("a.test"), 80, &resolver, &allowance);
        let other = vetted(&name("b.test"), 80, &resolver, &allowance);
        let second = vetted(&name("a.test"), 80, &resolver, &allowance);
        let third = vetted(&name("a.test"), 80, &resolver, &allowance);

        assert_eq!(first, Ok(vec![SocketAddr::new(public(1), 80)]));
        assert_eq!(other, Ok(vec![SocketAddr::new(public(9), 80)]));
        assert_eq!(second, Ok(vec![SocketAddr::new(public(2), 80)]));
        assert_eq!(
            third,
            Ok(vec![SocketAddr::new(public(2), 80)]),
            "the second repeats"
        );
        assert_eq!(
            resolver.lookups(),
            ["a.test", "b.test", "a.test", "a.test"],
            "every lookup is recorded, in order"
        );
    }

    // ---- whole-set vetting -------------------------------------------------------------------

    /// webfetch.md §5.2: `[93.184.216.34, 127.0.0.1]` is an attack or a misconfiguration and
    /// deserves a refusal, not a quiet retry on the public half. The allowance admits the *first*
    /// server's loopback address only, so on the second server's port the same address is refused.
    #[test]
    fn a_table_answer_of_a_public_address_and_loopback_is_refused_as_a_whole_and_the_test_server_sees_no_connection()
     {
        let allowed = TestServer::start(vec![]);
        let target = TestServer::start(vec![]);
        let resolver = table(&[("a.test", vec![ip("93.184.216.34"), ip("127.0.0.1")])]);

        let answer = vetted(
            &name("a.test"),
            target.addr().port(),
            &resolver,
            &Allowance::TestServer(allowed.addr()),
        );

        assert_eq!(answer, Err(blocked("127.0.0.1")));
        assert!(target.connections().is_empty());
        assert!(allowed.connections().is_empty());
    }

    #[test]
    fn the_first_refused_address_in_resolver_order_is_the_one_reported() {
        let resolver = table(&[(
            "a.test",
            vec![ip("93.184.216.34"), ip("10.0.0.1"), ip("127.0.0.1")],
        )]);

        let answer = vetted(&name("a.test"), 80, &resolver, &Allowance::PublicOnly);

        assert_eq!(answer, Err(blocked("10.0.0.1")));
    }

    /// Design review, 2026-10-02 (webfetch.md §5.5): every answer is classified *before* the first
    /// 16 are kept, so a 17th cannot escape.
    #[test]
    fn sixteen_public_addresses_followed_by_loopback_are_refused() {
        let mut answers: Vec<IpAddr> = (1..=16).map(public).collect();
        answers.push(ip("127.0.0.1"));
        assert_eq!(answers.len(), MAX_RESOLVED_ADDRS + 1);
        let resolver = table(&[("a.test", answers)]);

        let answer = vetted(&name("a.test"), 80, &resolver, &Allowance::PublicOnly);

        assert_eq!(answer, Err(blocked("127.0.0.1")));
    }

    #[test]
    fn an_answer_keeps_at_most_sixteen_addresses_deduplicated_in_resolver_order() {
        // 3 repeats and 20 distinct addresses: the first 16 distinct ones, in order.
        let mut answers: Vec<IpAddr> = vec![public(1), public(2), public(1), public(3), public(2)];
        answers.extend((4..=20).map(public));
        let resolver = table(&[("a.test", answers)]);

        let answer =
            vetted(&name("a.test"), 80, &resolver, &Allowance::PublicOnly).expect("public");

        let expected: Vec<SocketAddr> = (1..=16).map(|i| SocketAddr::new(public(i), 80)).collect();
        assert_eq!(answer, expected);
        assert_eq!(answer.len(), MAX_RESOLVED_ADDRS);
    }

    // ---- the allowance -----------------------------------------------------------------------

    /// webfetch.md §7.7: the allowance is one exact `ip:port`. The production classifier refuses
    /// `127.0.0.1` on a second listener's port while the allowance admits the test server's own.
    #[test]
    fn the_allowance_admits_exactly_the_test_servers_ip_and_port() {
        let server = TestServer::start(vec![]);
        let other = TestServer::start(vec![]);
        let resolver = table(&[]);
        let allowance = Allowance::TestServer(server.addr());
        let loopback = Host::V4(Ipv4Addr::LOCALHOST);

        // The test server's own ip:port is admitted.
        assert_eq!(
            vetted(&loopback, server.addr().port(), &resolver, &allowance),
            Ok(vec![server.addr()])
        );
        // The same ip on another listener's port meets the real classifier.
        assert_eq!(
            vetted(&loopback, other.addr().port(), &resolver, &allowance),
            Err(blocked("127.0.0.1"))
        );
        // Another loopback ip on the admitted port does too.
        assert_eq!(
            vetted(
                &Host::V4(Ipv4Addr::new(127, 0, 0, 2)),
                server.addr().port(),
                &resolver,
                &allowance
            ),
            Err(blocked("127.0.0.2"))
        );
        // And so does an IPv4-mapped spelling of the admitted address: not the same ip.
        let mapped = Host::V6("::ffff:127.0.0.1".parse().expect("an address"));
        assert_eq!(
            vetted(&mapped, server.addr().port(), &resolver, &allowance),
            Err(blocked("::ffff:127.0.0.1"))
        );
        // Nothing here connected.
        assert!(server.connections().is_empty());
        assert!(other.connections().is_empty());
    }

    #[test]
    fn the_production_allowance_refuses_the_test_servers_address() {
        let server = TestServer::start(vec![]);

        let answer = vetted(
            &Host::V4(Ipv4Addr::LOCALHOST),
            server.addr().port(),
            &table(&[]),
            &Allowance::PublicOnly,
        );

        assert_eq!(answer, Err(blocked("127.0.0.1")));
    }

    #[test]
    fn a_table_name_may_resolve_to_the_test_server_under_the_allowance() {
        let server = TestServer::start(vec![]);
        let resolver = table(&[("a.test", vec![ip("127.0.0.1")])]);

        let answer = vetted(
            &name("a.test"),
            server.addr().port(),
            &resolver,
            &Allowance::TestServer(server.addr()),
        );

        assert_eq!(answer, Ok(vec![server.addr()]));
    }

    // ---- the deadline ------------------------------------------------------------------------

    #[test]
    fn a_lookup_slower_than_the_deadline_is_a_timeout_and_a_fast_one_is_not() {
        // One name answers after 5 s, far past an 80 ms deadline; another after 300 ms, inside a
        // generous one. The bounds are wide so a loaded machine cannot turn them into a race.
        let resolver = table(&[
            ("slow.test", vec![public(1)]),
            ("patient.test", vec![public(2)]),
        ])
        .delaying("slow.test", Duration::from_secs(5))
        .delaying("patient.test", Duration::from_millis(300));
        let started = Instant::now();

        let late = resolve_and_vet(
            &name("slow.test"),
            80,
            Instant::now() + Duration::from_millis(80),
            &resolver,
            &Allowance::PublicOnly,
        );

        assert_eq!(late, Err(HopError::Timeout));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the caller must not wait for the 5 s lookup: {:?}",
            started.elapsed()
        );

        // A lookup that takes time but fits its deadline answers.
        let patient = resolve_and_vet(
            &name("patient.test"),
            80,
            Instant::now() + Duration::from_secs(20),
            &resolver,
            &Allowance::PublicOnly,
        );
        assert_eq!(patient, Ok(vec![SocketAddr::new(public(2), 80)]));
        assert_eq!(
            resolver.lookups(),
            ["slow.test", "patient.test"],
            "the abandoned lookup was asked too"
        );
    }

    #[test]
    fn a_deadline_that_has_passed_fails_before_any_lookup_starts() {
        let resolver = table(&[("a.test", vec![public(1)])]);

        let answer = resolve_and_vet(
            &name("a.test"),
            80,
            Instant::now(),
            &resolver,
            &Allowance::PublicOnly,
        );

        assert_eq!(answer, Err(HopError::Timeout));
        // The table notes a lookup when it is asked, and none was: nothing was started.
        assert!(resolver.lookups().is_empty(), "{:?}", resolver.lookups());
    }

    // ---- the system resolver -----------------------------------------------------------------

    /// `localhost` is answered from the hosts file, so this needs no network: the system resolver
    /// ran on its helper thread, its answer reached the classifier, and the classifier refused it.
    #[test]
    fn the_system_resolver_resolves_localhost_on_a_helper_thread_and_the_guard_refuses_it() {
        let answer = resolve_and_vet(
            &name("localhost"),
            80,
            far(),
            &Resolver::System,
            &Allowance::PublicOnly,
        );

        match answer {
            Err(HopError::Blocked { what, .. }) => assert_eq!(what, "a loopback address"),
            other => panic!("localhost must resolve to loopback and be refused, got {other:?}"),
        }
    }

    #[test]
    fn the_system_resolver_gives_up_at_a_deadline_that_has_passed_without_looking_up() {
        let answer = resolve_and_vet(
            &name("localhost"),
            80,
            Instant::now(),
            &Resolver::System,
            &Allowance::PublicOnly,
        );

        assert_eq!(answer, Err(HopError::Timeout));
    }

    // ---- a proxied hop: the local-answer check (webfetch.md §5.8) -----------------------------

    /// How long a lookup may take before a proxied hop stops waiting for it, wide enough that no
    /// test here meets it by accident.
    const BOUND: Duration = Duration::from_secs(5);

    fn precheck(resolver: &Resolver, host: &str) -> Result<(), HopError> {
        precheck_proxied(host, 80, far(), resolver, BOUND)
    }

    /// One address from every row marked *refused* in the "Through a proxy" column of §5.3 and
    /// §5.4, and the embedded-IPv4 forms of them: classes a proxy on this machine or its network
    /// could connect to.
    #[test]
    fn a_proxied_hop_refuses_a_name_that_answers_a_class_a_proxy_here_could_reach() {
        for address in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "169.254.1.1",
            "172.16.0.1",
            "192.0.0.192",
            "192.168.1.1",
            "198.18.0.5",
            "198.19.255.255",
            "::",
            "::1",
            "fe80::1",
            "fec0::1",
            "fc00::1",
            "fd00:ec2::254",
            "64:ff9b:1::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::",
        ] {
            let resolver = table(&[("a.test", vec![ip(address)])]);

            assert_eq!(
                precheck(&resolver, "a.test"),
                Err(blocked(address)),
                "{address}"
            );
            assert_eq!(resolver.lookups(), ["a.test"], "{address}");
        }
    }

    /// The same rows' other half: answers no proxy will connect to are ignored, Teredo first (the
    /// poisoned `2001::1` of §5.8).
    #[test]
    fn a_proxied_hop_ignores_answers_no_proxy_will_connect_to() {
        for address in [
            "2001::1",
            "2001:2::1",
            "192.0.2.5",
            "198.51.100.7",
            "203.0.113.9",
            "2001:db8::1",
            "3fff::1",
            "224.0.0.1",
            "ff02::1",
            "240.0.0.1",
            "255.255.255.255",
            "192.88.99.1",
            "100::1",
            "5f00::1",
            "4000::1",
            "e000::1",
        ] {
            let resolver = table(&[("a.test", vec![ip(address)])]);

            assert_eq!(precheck(&resolver, "a.test"), Ok(()), "{address}");
        }
    }

    #[test]
    fn a_proxied_hop_passes_public_answers_and_the_poisoned_pair_measured_for_google() {
        for answers in [
            vec![ip("93.184.216.34")],
            vec![ip("2606:4700::1111"), ip("93.184.216.34")],
            // `www.google.com` on the maintainer's Mac: Teredo, and a public address that is not Google.
            vec![ip("2001::1"), ip("185.45.5.35")],
            vec![ip("2001::1"), ip("69.171.235.22")],
        ] {
            let resolver = table(&[("a.test", answers.clone())]);

            assert_eq!(precheck(&resolver, "a.test"), Ok(()), "{answers:?}");
        }
    }

    /// The first *local* answer in resolver order is the one reported, and ignored answers before
    /// it do not hide it.
    #[test]
    fn the_first_local_answer_in_resolver_order_is_reported_after_ignored_ones() {
        let resolver = table(&[(
            "a.test",
            vec![
                ip("2001::1"),
                ip("192.0.2.5"),
                ip("10.0.0.1"),
                ip("127.0.0.1"),
            ],
        )]);

        assert_eq!(precheck(&resolver, "a.test"), Err(blocked("10.0.0.1")));
    }

    /// Design review, 2026-10-02 (webfetch.md §5.5, §5.8): every answer the resolver returned is
    /// judged, not the first 16, because the proxy resolves again and may pick any of them.
    #[test]
    fn a_local_answer_past_the_sixteenth_is_still_refused() {
        let mut answers: Vec<IpAddr> = (1..=16).map(public).collect();
        answers.push(ip("127.0.0.1"));
        assert_eq!(answers.len(), MAX_RESOLVED_ADDRS + 1);
        let resolver = table(&[("a.test", answers)]);
        assert_eq!(precheck(&resolver, "a.test"), Err(blocked("127.0.0.1")));

        // After a long run of ignored answers too.
        let mut ignored: Vec<IpAddr> = (1..=40).map(|i| ip(&format!("192.0.2.{i}"))).collect();
        ignored.push(ip("10.9.8.7"));
        let resolver = table(&[("b.test", ignored)]);
        assert_eq!(precheck(&resolver, "b.test"), Err(blocked("10.9.8.7")));
    }

    #[test]
    fn a_failed_lookup_does_not_refuse() {
        let resolver = table(&[("a.test", vec![ip("127.0.0.1")])]);

        assert_eq!(precheck(&resolver, "missing.test"), Ok(()));
        assert_eq!(
            resolver.lookups(),
            ["missing.test"],
            "the lookup was asked, and failed"
        );
        // An answer with no addresses in it is a failed lookup too.
        let empty = table(&[("a.test", vec![])]);
        assert_eq!(precheck(&empty, "a.test"), Ok(()));
    }

    /// The answer is loopback, so a check that waited for it would refuse: `Ok` means the lookup
    /// was given up on at the bound, not that it was fast.
    #[test]
    fn a_lookup_slower_than_the_bound_does_not_refuse_and_is_not_waited_for() {
        let resolver = table(&[("slow.test", vec![ip("127.0.0.1")])])
            .delaying("slow.test", Duration::from_secs(5));
        let started = Instant::now();

        let outcome = precheck_proxied(
            "slow.test",
            80,
            far(),
            &resolver,
            Duration::from_millis(100),
        );

        assert_eq!(outcome, Ok(()));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the check must not wait for the 5 s lookup: {:?}",
            started.elapsed()
        );
        assert_eq!(resolver.lookups(), ["slow.test"], "asked, then abandoned");
    }

    /// The bound is `min(deadline, now + bound)`: it never extends the call's own deadline.
    #[test]
    fn the_bound_never_extends_the_call_deadline() {
        let resolver = table(&[("slow.test", vec![ip("127.0.0.1")])])
            .delaying("slow.test", Duration::from_secs(5));
        let started = Instant::now();

        let outcome = precheck_proxied(
            "slow.test",
            80,
            Instant::now() + Duration::from_millis(100),
            &resolver,
            Duration::from_secs(60),
        );

        assert_eq!(outcome, Ok(()));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_lookup_that_fits_the_bound_is_waited_for_and_judged() {
        let resolver = table(&[("patient.test", vec![ip("127.0.0.1")])])
            .delaying("patient.test", Duration::from_millis(200));

        let outcome = precheck_proxied(
            "patient.test",
            80,
            far(),
            &resolver,
            Duration::from_secs(10),
        );

        assert_eq!(outcome, Err(blocked("127.0.0.1")));
    }

    #[test]
    fn a_deadline_that_has_passed_checks_nothing_and_looks_nothing_up() {
        let resolver = table(&[("a.test", vec![ip("127.0.0.1")])]);

        let outcome = precheck_proxied("a.test", 80, Instant::now(), &resolver, BOUND);

        assert_eq!(outcome, Ok(()));
        assert!(resolver.lookups().is_empty(), "{:?}", resolver.lookups());
    }

    // ---- a proxied hop: an IP-literal target ----------------------------------------------------

    /// webfetch.md §5.8 rule 1: for a literal the guard holds exactly as it does on a direct hop,
    /// so every refused class is refused, the "ignored" ones too.
    #[test]
    fn a_literal_on_a_proxied_hop_meets_the_whole_guard_whatever_its_reach() {
        for address in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.169.254",
            "::1",
            "198.18.0.5",
            "2001::1",
            "192.0.2.5",
            "224.0.0.1",
            "ff02::1",
            "4000::1",
        ] {
            assert_eq!(
                refuse_literal(ip(address)),
                Err(blocked(address)),
                "{address}"
            );
        }
        for address in ["93.184.216.34", "185.45.5.35", "2606:4700::1111"] {
            assert_eq!(refuse_literal(ip(address)), Ok(()), "{address}");
        }
    }

    // ---- a proxied hop: the proxy's own host ------------------------------------------------------

    #[test]
    fn a_literal_proxy_host_resolves_to_itself_with_the_port_and_no_lookup() {
        let resolver = table(&[]);

        for (host, expected) in [
            ("127.0.0.1", "127.0.0.1:9090"),
            ("[::1]", "[::1]:9090"),
            ("::1", "[::1]:9090"),
            ("10.1.2.3", "10.1.2.3:9090"),
        ] {
            let answer = resolve_proxy_host(host, 9090, far(), &resolver);

            assert_eq!(
                answer,
                Ok(vec![expected.parse().expect("a socket address")]),
                "{host}"
            );
        }
        assert!(
            resolver.lookups().is_empty(),
            "a literal is never looked up"
        );
    }

    /// Global Constraint 25: the proxy is configuration and the guard never classifies it, so a
    /// loopback or private answer for the proxy's name is kept, and no allowance is asked.
    #[test]
    fn a_proxy_host_name_is_resolved_unclassified_so_a_loopback_or_private_answer_is_kept() {
        let resolver = table(&[(
            "proxy.test",
            vec![ip("127.0.0.1"), ip("10.0.0.1"), ip("::1")],
        )]);

        let answer = resolve_proxy_host("proxy.test", 3128, far(), &resolver);

        assert_eq!(
            answer,
            Ok(vec![
                SocketAddr::new(ip("127.0.0.1"), 3128),
                SocketAddr::new(ip("10.0.0.1"), 3128),
                SocketAddr::new(ip("::1"), 3128),
            ])
        );
        assert_eq!(resolver.lookups(), ["proxy.test"]);
    }

    #[test]
    fn a_proxy_hosts_answer_is_cut_to_sixteen_deduplicated_in_resolver_order() {
        let mut answers: Vec<IpAddr> = vec![public(1), public(2), public(1), public(3), public(2)];
        answers.extend((4..=20).map(public));
        let resolver = table(&[("proxy.test", answers)]);

        let answer = resolve_proxy_host("proxy.test", 3128, far(), &resolver).expect("an answer");

        let expected: Vec<SocketAddr> =
            (1..=16).map(|i| SocketAddr::new(public(i), 3128)).collect();
        assert_eq!(answer, expected);
        assert_eq!(answer.len(), MAX_RESOLVED_ADDRS);
    }

    #[test]
    fn a_proxy_host_that_does_not_resolve_is_a_dns_error_and_one_past_the_deadline_a_timeout() {
        let resolver =
            table(&[("slow.test", vec![public(1)])]).delaying("slow.test", Duration::from_secs(5));
        let started = Instant::now();

        let missing = resolve_proxy_host("missing.test", 80, far(), &resolver);
        let late = resolve_proxy_host(
            "slow.test",
            80,
            Instant::now() + Duration::from_millis(80),
            &resolver,
        );

        assert!(matches!(missing, Err(HopError::Dns { .. })), "{missing:?}");
        assert_eq!(late, Err(HopError::Timeout));
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "{:?}",
            started.elapsed()
        );
    }

    // ---- HopError ----------------------------------------------------------------------------

    #[test]
    fn a_hop_error_displays_what_failed_in_one_line() {
        assert_eq!(
            blocked("127.0.0.1").to_string(),
            "127.0.0.1 is a loopback address (127.0.0.0/8)"
        );
        assert_eq!(HopError::Timeout.to_string(), "the deadline passed");
        for error in [
            HopError::Dns { detail: "d".into() },
            HopError::Connect { detail: "d".into() },
            HopError::ProxyRefused { detail: "d".into() },
            HopError::Tls { detail: "d".into() },
            HopError::Protocol { detail: "d".into() },
        ] {
            assert!(error.to_string().ends_with(": d"), "{error}");
        }
    }
}
