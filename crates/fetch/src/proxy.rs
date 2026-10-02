//! The route (webfetch.md §5.8): [`ProxySource`] and its three plain types, the endpoint reader and
//! the bypass matcher. Everything here is pure: no IO, no clock, no resolver.
//!
//! **The seam.** `fetch` defines the plain types and the trait; `cli` implements the trait over
//! the environment and `scutil` (Global Constraint 19: only `cli` reads either); `server` threads
//! it through and re-exports the four public names, so `cli` needs no `fetch` edge (webfetch.md
//! §7.5). [`Fetcher`](crate::Fetcher) asks the source once per call, before the first hop, and
//! every hop of that call routes by the one answer.
//!
//! **One route per hop** (Global Constraint 24). [`route`] reads a hop's URL and the call's
//! [`ProxySettings`] and decides, before anything is sent, among three: [`Route::Direct`] (§5.2),
//! [`Route::Proxied`] (§5.8's check, then `CONNECT host:port`) and [`Route::Unusable`] (the hop
//! fails, naming what was found, with nothing sent). The bypass list is consulted first: a host on
//! it is direct whatever its scheme's proxy is, even an unusable one, because it never meets that
//! proxy. A proxied hop that fails is never retried direct, and a direct hop is never retried
//! through a proxy; nothing here, and nothing in `fetch.rs`, has a fallback.
//!
//! **A proxy URL is configuration, never a `webfetch` URL** (Global Constraint 15). It is read by
//! `ureq::Proxy::new` in [`endpoint`], here and nowhere else, so the host `ureq` connects to and
//! the host the `PinnedResolver` pins are read off one value; it never decides a pin and the guard
//! never classifies it (Global Constraint 25). It may carry credentials (`ureq` sends them as
//! `Proxy-Authorization`), and nothing this module builds prints them: [`Endpoint::display`] is
//! `host:port (source)`, and the `Debug` of every type that holds the URL redacts the userinfo.
//!
//! The name rules that every hop meets before its route is chosen are `guard::classify_name`'s
//! (coordinator ruling R3, 2026-10-02). [`route`] therefore takes a [`FetchUrl`], whose host is the
//! parser's normalized form (lowercased, no trailing dot), and the bypass list is matched against
//! that and never against the model's spelling.

use std::fmt;
use std::net::IpAddr;
use std::time::Instant;

use crate::url::{FetchUrl, Host, Scheme};

// ---- the public seam (webfetch.md §5.8) ---------------------------------------------------------

/// Where a [`Fetcher`](crate::Fetcher) gets its proxy configuration (webfetch.md §5.8). `cli`
/// implements it over the environment and `scutil`; a `Fetcher` with no source is every hop direct.
pub trait ProxySource: Send + Sync {
    /// Asked once per `Fetcher::fetch` call, before the first hop, bounded by `deadline`: the
    /// call's own, so an implementation that runs a process must stop at it. Every hop of the call
    /// uses the answer.
    fn settings(&self, deadline: Instant) -> ProxySettings;
}

/// The proxy configuration of one call (webfetch.md §5.8): what each scheme uses, and which hosts
/// never meet a proxy. `ProxySettings::default()` is `Direct` for both schemes with an empty bypass
/// list, which is what a `Fetcher` with no [`ProxySource`] behaves as.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxySettings {
    /// What a hop to an `https://` URL uses.
    pub https: SchemeProxy,
    /// What a hop to an `http://` URL uses.
    pub http: SchemeProxy,
    /// `NO_PROXY`'s entries, plus the system `ExceptionsList` when it was read; verbatim. A host
    /// they match takes the direct route, under §5.2. Each element is also split on `,`, trimmed,
    /// lowercased and stripped of one trailing `.` when it is matched (see `entry_matches`), so an
    /// element may be one entry or a whole `NO_PROXY` value.
    pub bypass: Vec<String>,
    /// The system proxy's `ExcludeSimpleHostnames`: a name with no dot takes the direct route.
    pub bypass_simple_hostnames: bool,
}

/// What one scheme's hops use (webfetch.md §5.8).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SchemeProxy {
    /// No proxy is configured for the scheme: the hop is direct, under §5.2.
    #[default]
    Direct,
    /// Through this proxy.
    Via(ProxyEndpoint),
    /// A proxy this tool cannot use is configured: every hop of the scheme fails with `reason`,
    /// with nothing sent.
    Unusable {
        /// Where the configuration came from, as displayed (`macOS system proxy`).
        source: String,
        /// Why it cannot be used: a sentence that names what was found and the way out, and never
        /// the proxy's credentials.
        reason: String,
    },
}

/// One proxy, as configured (webfetch.md §5.8).
///
/// **`url` may carry credentials** (`http://user:secret@proxy:8080`), which `ureq` sends as
/// `Proxy-Authorization`. Nothing shows them: a fetch displays the endpoint as `host:port` plus its
/// `source`, and this type's `Debug` redacts the userinfo (Global Constraint 25).
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    /// As configured: `http://127.0.0.1:9090`, `127.0.0.1:9090`, …
    pub url: String,
    /// `HTTPS_PROXY`, `https_proxy`, `macOS system proxy`, …, as displayed.
    pub source: String,
}

impl fmt::Debug for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyEndpoint")
            .field("url", &redact_userinfo(&self.url))
            .field("source", &self.source)
            .finish()
    }
}

/// `url` with whatever precedes the last `@` of its authority replaced by `***`:
/// `http://user:secret@h:80/x` is `http://***@h:80/x`. A URL with no userinfo is returned as it
/// is. Total: it reads text and never fails.
fn redact_userinfo(url: &str) -> String {
    let (scheme, rest) = match url.find("://") {
        Some(index) => url.split_at(index + "://".len()),
        None => ("", url),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    match authority.rfind('@') {
        Some(at) => format!("{scheme}***{}{tail}", &authority[at..]),
        None => url.to_string(),
    }
}

// ---- the route ----------------------------------------------------------------------------------

/// What one hop does, decided before anything is sent (webfetch.md §5.8, Global Constraint 24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    /// No proxy applies: the hop is a direct one, under §5.2.
    Direct,
    /// Through this proxy: §5.8's check, then `CONNECT host:port`.
    Proxied(Endpoint),
    /// The configuration names a proxy this tool cannot use: the hop fails, naming what was found,
    /// and nothing is sent.
    Unusable {
        /// Where the configuration came from, as displayed.
        source: String,
        /// Why it cannot be used.
        reason: String,
    },
}

/// A proxy this tool can use, read from a [`ProxyEndpoint`] by [`endpoint`]. Production builds it
/// no other way, so `proxy`, `host` and `port` are read off one `ureq::Proxy` and cannot disagree.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    /// What goes into the agent's config: an `http` or `https` proxy that resolves its target
    /// remotely and carries no `NO_PROXY` list, which is what `ureq::Proxy::new` builds
    /// (webfetch.md §5.8's table).
    pub(crate) proxy: ureq::Proxy,
    /// The proxy's host as `ureq` spells it when it asks the resolver (an IPv6 literal keeps its
    /// brackets): what the `PinnedResolver` of a proxied hop is pinned to.
    pub(crate) host: String,
    /// The proxy's port: the one the URL names, else its scheme's default (80, or 443 for `https`).
    pub(crate) port: u16,
    /// `host:port (source)`: the only form in which a proxy is shown (Global Constraint 25). It
    /// holds no userinfo.
    pub(crate) display: String,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not `ureq::Proxy`'s own `Debug`: it keeps the first letter of the user name.
        f.debug_struct("Endpoint")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("display", &self.display)
            .finish()
    }
}

/// The route of one hop. The bypass list is consulted first; then the URL's scheme picks its
/// [`SchemeProxy`]. A `Via` whose endpoint cannot be read is unusable, with the endpoint's own
/// source and the reason [`endpoint`] gave.
pub(crate) fn route(url: &FetchUrl, settings: &ProxySettings) -> Route {
    if bypassed(url.host(), settings) {
        return Route::Direct;
    }
    let chosen = match url.scheme() {
        Scheme::Https => &settings.https,
        Scheme::Http => &settings.http,
    };
    match chosen {
        SchemeProxy::Direct => Route::Direct,
        SchemeProxy::Via(configured) => match endpoint(configured) {
            Ok(endpoint) => Route::Proxied(endpoint),
            Err(reason) => Route::Unusable {
                source: configured.source.clone(),
                reason,
            },
        },
        SchemeProxy::Unusable { source, reason } => Route::Unusable {
            source: source.clone(),
            reason: reason.clone(),
        },
    }
}

/// Reads a configured proxy: `ureq::Proxy::new` parses the URL (a bare `host:port` reads as
/// `http://`), and only an `http` or `https` proxy is kept. `Err` is a sentence for
/// `Fetched::BadProxy`: it names the source and the way out, and never repeats the URL, which may
/// hold credentials.
///
/// The `matches!` is the one test on a foreign `#[non_exhaustive]` enum: Global Constraint 9 is
/// about this plan's own closed sets, and a SOCKS scheme, or any scheme `ureq` adds, is refused.
/// `Proxy::new` accepts the SOCKS schemes, and a SOCKS `Proxy` that reached `ureq`'s own chain
/// without its `socks-proxy` feature would panic there (`unversioned/transport/mod.rs:441-446`),
/// so none is ever built into a config.
pub(crate) fn endpoint(configured: &ProxyEndpoint) -> Result<Endpoint, String> {
    let source = &configured.source;
    let proxy = ureq::Proxy::new(&configured.url).map_err(|_| {
        format!(
            "{source} is not a proxy URL webfetch can use; set it to http://host:port, \
             https://host:port or host:port"
        )
    })?;
    let (host, port) = (proxy.host().to_string(), proxy.port());
    if !matches!(
        proxy.protocol(),
        ureq::ProxyProtocol::Http | ureq::ProxyProtocol::Https
    ) {
        return Err(format!(
            "{source} names a {} proxy ({host}:{port}), which webfetch cannot use; set it to an \
             http:// or https:// proxy",
            proxy.protocol().to_string().to_ascii_lowercase()
        ));
    }
    Ok(Endpoint {
        display: format!("{host}:{port} ({source})"),
        proxy,
        host,
        port,
    })
}

// ---- the bypass list ----------------------------------------------------------------------------

/// Whether `host` never meets a proxy: a dotless name with `bypass_simple_hostnames`, or a match
/// in the bypass list (webfetch.md §5.8's list, curl's reading of `NO_PROXY`).
fn bypassed(host: &Host, settings: &ProxySettings) -> bool {
    if settings.bypass_simple_hostnames && matches!(host, Host::Name(name) if !name.contains('.')) {
        return true;
    }
    settings
        .bypass
        .iter()
        .flat_map(|entries| entries.split(','))
        .any(|entry| entry_matches(entry, host))
}

/// One bypass entry against one host. The entry is trimmed and lowercased; `*` matches every host
/// (decided before anything else is stripped, so a stray `*.` is not `*`); then one trailing `.` is
/// stripped, and:
///
/// - empty matches nothing;
/// - a leading `*.` or `.` is removed, and what remains is either an IP address, with or without
///   brackets, which matches that literal and nothing else, or a name, which matches the host
///   itself and every name under it (`example.com` matches `example.com` and `www.example.com`,
///   not `notexample.com`). Broader than `ureq`'s own matcher, which treats `example.com` and
///   `.example.com` differently; broader is the safe direction, since a bypassed host goes direct
///   under the full guard;
/// - an address range (`10.0.0.0/8`, `169.254/16`) is ignored, and needs no rule to be: it is not
///   an address and it is not a name (no host name holds a `/`), so it matches nothing. For an
///   IP-literal target the route does not change the check (§5.8 rule 1), so a range could only
///   change which way a public literal travels.
///
/// `host` is the parser's normalized form: a name is lowercase with no trailing dot.
fn entry_matches(entry: &str, host: &Host) -> bool {
    let entry = entry.trim().to_ascii_lowercase();
    if entry == "*" {
        return true;
    }
    let entry = entry.strip_suffix('.').unwrap_or(&entry);
    let bare = entry
        .strip_prefix("*.")
        .or_else(|| entry.strip_prefix('.'))
        .unwrap_or(entry);
    if bare.is_empty() {
        return false;
    }
    let unbracketed = bare
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(bare);
    if let Ok(address) = unbracketed.parse::<IpAddr>() {
        return match host {
            Host::V4(literal) => IpAddr::V4(*literal) == address,
            Host::V6(literal) => IpAddr::V6(*literal) == address,
            Host::Name(_) => false,
        };
    }
    match host {
        Host::Name(name) => {
            name == bare
                || name
                    .strip_suffix(bare)
                    .is_some_and(|before| before.ends_with('.'))
        }
        Host::V4(_) | Host::V6(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::url::parse;

    const MAC: &str = "http://127.0.0.1:9090";

    fn target(text: &str) -> FetchUrl {
        parse(text).unwrap_or_else(|reason| panic!("{text} is not a fetchable URL: {reason}"))
    }

    fn configured(url: &str, source: &str) -> ProxyEndpoint {
        ProxyEndpoint {
            url: url.to_string(),
            source: source.to_string(),
        }
    }

    fn via(url: &str, source: &str) -> SchemeProxy {
        SchemeProxy::Via(configured(url, source))
    }

    fn unusable(source: &str, reason: &str) -> SchemeProxy {
        SchemeProxy::Unusable {
            source: source.to_string(),
            reason: reason.to_string(),
        }
    }

    /// A proxy for both schemes, and this bypass list.
    fn proxied_except(entries: &[&str]) -> ProxySettings {
        ProxySettings {
            https: via(MAC, "HTTPS_PROXY"),
            http: via(MAC, "HTTP_PROXY"),
            bypass: entries.iter().map(|entry| (*entry).to_string()).collect(),
            bypass_simple_hostnames: false,
        }
    }

    /// Whether the bypass list alone sends `url` direct: both schemes have a proxy, so the answer
    /// is `Direct` exactly when an entry matched.
    fn bypassed_by(entries: &[&str], url: &str) -> bool {
        route(&target(url), &proxied_except(entries)) == Route::Direct
    }

    /// A route in one line, for a table.
    fn describe(route: &Route) -> String {
        match route {
            Route::Direct => "direct".to_string(),
            Route::Proxied(endpoint) => format!("proxied via {}", endpoint.display),
            Route::Unusable { source, .. } => format!("unusable ({source})"),
        }
    }

    // ---- the defaults and the seam's types -----------------------------------------------------

    #[test]
    fn default_settings_are_direct_for_both_schemes_with_an_empty_bypass_list() {
        let settings = ProxySettings::default();

        assert_eq!(settings.https, SchemeProxy::Direct);
        assert_eq!(settings.http, SchemeProxy::Direct);
        assert!(settings.bypass.is_empty());
        assert!(!settings.bypass_simple_hostnames);
        for url in [
            "http://example.com/",
            "https://example.com/",
            "http://10.0.0.1/",
        ] {
            assert_eq!(route(&target(url), &settings), Route::Direct, "{url}");
        }
    }

    #[test]
    fn a_proxy_endpoints_debug_form_never_prints_its_credentials() {
        let endpoint = configured("http://user:secret@proxy.corp:8080/", "HTTPS_PROXY");

        let printed = format!("{endpoint:?}");
        assert!(!printed.contains("secret"), "{printed}");
        assert!(!printed.contains("user"), "{printed}");
        assert!(printed.contains("proxy.corp:8080"), "{printed}");
        assert!(printed.contains("HTTPS_PROXY"), "{printed}");
        // And inside the types that hold one.
        let settings = ProxySettings {
            https: SchemeProxy::Via(endpoint.clone()),
            ..ProxySettings::default()
        };
        assert!(!format!("{settings:?}").contains("secret"));
        // A URL with no userinfo is printed as it is; so is a bare host:port.
        for plain in ["http://127.0.0.1:9090", "127.0.0.1:9090", "http://h/a@b"] {
            let printed = format!("{:?}", configured(plain, "S"));
            assert!(printed.contains(plain), "{plain}: {printed}");
        }
        // The redaction keeps the scheme, the host, the port and the path.
        assert_eq!(
            redact_userinfo("https://a:b@host:8443/p?q=1@2"),
            "https://***@host:8443/p?q=1@2"
        );
        assert_eq!(redact_userinfo("only@host:80"), "***@host:80");
        assert_eq!(redact_userinfo(""), "");
    }

    // ---- the bypass matcher --------------------------------------------------------------------

    #[test]
    fn a_bypass_entry_is_trimmed_lowercased_and_stripped_of_one_trailing_dot() {
        for entry in [
            "example.com",
            "  example.com  ",
            "EXAMPLE.COM",
            "Example.Com.",
            " .EXAMPLE.com. ",
            "\t*.Example.COM\n",
        ] {
            assert!(bypassed_by(&[entry], "http://example.com/"), "{entry:?}");
        }
    }

    #[test]
    fn a_star_entry_bypasses_every_host_name_or_literal() {
        for url in [
            "http://example.com/",
            "https://a.b.c.d.test/",
            "http://intranet/",
            "http://93.184.216.34/",
            "http://[2606:4700::1111]/",
        ] {
            assert!(bypassed_by(&["*"], url), "{url}");
            assert!(bypassed_by(&["  *  "], url), "{url}, padded");
        }
    }

    /// `.x`, `*.x` and `x` each match the host and every name under it: curl's reading, which §5.8
    /// takes, broader than `ureq`'s (where `x` is exact and `.x` excludes the host itself).
    #[test]
    fn a_name_entry_matches_the_host_and_every_name_under_it_with_or_without_a_dot_or_a_star() {
        for entry in ["example.com", ".example.com", "*.example.com"] {
            for (url, expected) in [
                ("http://example.com/", true),
                ("http://www.example.com/", true),
                ("https://a.b.example.com/", true),
                ("http://notexample.com/", false),
                ("http://example.com.evil.test/", false),
                ("http://example.org/", false),
                ("http://com/", false),
            ] {
                assert_eq!(bypassed_by(&[entry], url), expected, "{entry} vs {url}");
            }
        }
    }

    #[test]
    fn an_ip_entry_matches_that_literal_with_or_without_brackets_and_nothing_else() {
        assert!(bypassed_by(&["127.0.0.1"], "http://127.0.0.1/"));
        assert!(!bypassed_by(&["127.0.0.1"], "http://127.0.0.2/"));
        for entry in [
            "::1",
            "[::1]",
            "0:0:0:0:0:0:0:1",
            "[0:0:0:0:0:0:0:1]",
            " [::1] ",
        ] {
            assert!(bypassed_by(&[entry], "http://[::1]/"), "{entry:?}");
            assert!(!bypassed_by(&[entry], "http://[::2]/"), "{entry:?}");
        }
        // A literal entry names a literal: not a name, and not the other family's spelling of it.
        assert!(!bypassed_by(&["127.0.0.1"], "http://localhost/"));
        assert!(!bypassed_by(&["127.0.0.1"], "http://[::ffff:127.0.0.1]/"));
        assert!(!bypassed_by(&["::1"], "http://127.0.0.1/"));
        // And a name entry never matches a literal.
        assert!(!bypassed_by(&["example.com"], "http://93.184.216.34/"));
        assert!(!bypassed_by(&[".example.com"], "http://[2606:4700::1111]/"));
    }

    /// An address range is ignored, so a range entry changes no route: the proxied literal still
    /// meets the whole guard (§5.8 rule 1), and a range could only change which way a public
    /// literal travels.
    #[test]
    fn an_address_range_entry_is_ignored() {
        for entry in [
            "10.0.0.0/8",
            "169.254/16",
            "192.168.0.0/16",
            "fe80::/10",
            "[fd00::]/8",
        ] {
            for url in [
                "http://10.1.2.3/",
                "http://169.254.169.254/",
                "http://192.168.1.1/",
                "http://[fe80::1]/",
                "http://[fd00::1]/",
                "http://example.com/",
            ] {
                assert!(!bypassed_by(&[entry], url), "{entry} vs {url}");
            }
        }
    }

    #[test]
    fn an_empty_entry_is_ignored_and_a_comma_separated_element_is_split() {
        assert!(!bypassed_by(&[""], "http://example.com/"));
        assert!(!bypassed_by(&["  ", ",", " , "], "http://example.com/"));
        assert!(!bypassed_by(
            &[".", "*.", "..", ". ."],
            "http://example.com/"
        ));
        // NO_PROXY's own spelling, as one element: `localhost,127.0.0.1,::1,.local`.
        let list = ["localhost,127.0.0.1,::1,.local"];
        for (url, expected) in [
            ("http://localhost/", true),
            ("http://127.0.0.1/", true),
            ("http://[::1]/", true),
            ("http://printer.local/", true),
            ("http://local/", true),
            ("http://example.com/", false),
            ("http://127.0.0.2/", false),
        ] {
            assert_eq!(bypassed_by(&list, url), expected, "{url}");
        }
        // The same entries one to an element, with the spaces of `a, b`.
        let elements = ["localhost", " 127.0.0.1", "::1 ", " .local"];
        assert!(bypassed_by(&elements, "http://printer.local/"));
        assert!(bypassed_by(&elements, "http://[::1]/"));
    }

    /// webfetch.md §5.8 (amended 2026-10-02, design review): compared raw, `LOCALHOST` and
    /// `metadata.google.internal.` would miss their entries. The route takes the parser's host.
    #[test]
    fn the_bypass_list_is_matched_against_the_parsers_normalized_host() {
        assert!(bypassed_by(&["example.com"], "http://EXAMPLE.COM./path"));
        assert!(bypassed_by(
            &["metadata.google.internal"],
            "http://METADATA.GOOGLE.INTERNAL./"
        ));
        assert!(bypassed_by(&["localhost"], "http://LOCALHOST/"));
    }

    #[test]
    fn a_dotless_name_is_bypassed_only_with_exclude_simple_hostnames() {
        let plain = proxied_except(&[]);
        let excluding = ProxySettings {
            bypass_simple_hostnames: true,
            ..plain.clone()
        };

        for url in ["http://intranet/", "https://router/"] {
            assert!(
                matches!(route(&target(url), &plain), Route::Proxied(_)),
                "{url}"
            );
            assert_eq!(route(&target(url), &excluding), Route::Direct, "{url}");
        }
        // A name with a dot, and a literal, are never simple.
        for url in ["http://example.com/", "http://10.0.0.1/", "http://[::1]/"] {
            assert!(
                matches!(route(&target(url), &excluding), Route::Proxied(_)),
                "{url}"
            );
        }
    }

    // ---- the endpoint reader -------------------------------------------------------------------

    #[test]
    fn http_https_and_bare_host_port_endpoints_are_kept_with_their_ports() {
        use ureq::ProxyProtocol::{Http, Https};
        let cases = [
            ("http://127.0.0.1:9090", "127.0.0.1", 9090, Http),
            ("http://127.0.0.1:9090/", "127.0.0.1", 9090, Http),
            ("https://proxy.corp:8443", "proxy.corp", 8443, Https),
            // A bare host:port reads as http (`ureq-3.4.0/src/proxy.rs:182-190`).
            ("127.0.0.1:9090", "127.0.0.1", 9090, Http),
            ("localhost:3128", "localhost", 3128, Http),
            ("localhost", "localhost", 80, Http),
            // No port: the proxy's own scheme's default.
            ("http://proxy.corp", "proxy.corp", 80, Http),
            ("https://proxy.corp", "proxy.corp", 443, Https),
            // An IPv6 host keeps its brackets, as `Authority::host()` spells it.
            ("http://[::1]:9090", "[::1]", 9090, Http),
        ];
        for (url, host, port, protocol) in cases {
            let read = endpoint(&configured(url, "HTTPS_PROXY")).unwrap_or_else(|reason| {
                panic!("{url} should be kept: {reason}");
            });

            assert_eq!(read.host, host, "{url}");
            assert_eq!(read.port, port, "{url}");
            assert_eq!(read.proxy.protocol(), protocol, "{url}");
            assert_eq!(
                read.display,
                format!("{host}:{port} (HTTPS_PROXY)"),
                "{url}"
            );
        }
    }

    #[test]
    fn every_socks_scheme_and_any_other_is_refused_naming_the_source() {
        let socks = [
            ("socks5://127.0.0.1:1080", "socks5"),
            ("socks5h://127.0.0.1:1080", "socks5h"),
            ("socks4://127.0.0.1:1080", "socks4"),
            ("socks4a://127.0.0.1:1080", "socks4a"),
            ("socks://127.0.0.1:1080", "socks5"),
            ("SOCKS5://127.0.0.1:1080", "socks5"),
        ];
        for (url, protocol) in socks {
            let reason = endpoint(&configured(url, "HTTPS_PROXY")).expect_err(url);

            assert!(reason.contains("HTTPS_PROXY"), "{url}: {reason}");
            assert!(reason.contains(protocol), "{url}: {reason}");
            assert!(reason.contains("127.0.0.1:1080"), "{url}: {reason}");
            assert!(reason.contains("cannot use"), "{url}: {reason}");
            assert!(reason.contains("http://"), "the way out: {reason}");
        }
        for url in [
            "ftp://127.0.0.1:21",
            "ssh://h:22",
            "",
            "   ",
            "://x",
            "http://",
            "not a url",
            "http://exa mple.com:8080",
        ] {
            let reason = endpoint(&configured(url, "https_proxy")).expect_err(url);

            assert!(reason.contains("https_proxy"), "{url:?}: {reason}");
            assert!(reason.contains("webfetch can use"), "{url:?}: {reason}");
        }
    }

    #[test]
    fn a_refusal_never_repeats_the_url_it_read() {
        for url in [
            "socks5://user:secret@127.0.0.1:1080",
            "ftp://user:secret@host:21",
            "user:secret@",
            "http://user:secret@/",
        ] {
            let reason = endpoint(&configured(url, "HTTPS_PROXY")).expect_err(url);

            assert!(!reason.contains("secret"), "{url}: {reason}");
            assert!(!reason.contains("user"), "{url}: {reason}");
        }
    }

    #[test]
    fn the_display_form_is_host_port_and_source_and_never_the_credentials() {
        let read = endpoint(&configured(
            "http://user:secret@proxy.corp:8080/",
            "HTTPS_PROXY",
        ))
        .expect("an http proxy");

        assert_eq!(read.display, "proxy.corp:8080 (HTTPS_PROXY)");
        assert_eq!(read.host, "proxy.corp");
        assert_eq!(read.port, 8080);
        // `ureq` still has them, for `Proxy-Authorization`.
        assert_eq!(read.proxy.username(), Some("user"));
        assert_eq!(read.proxy.password(), Some("secret"));
        // Nothing printable holds them, not even the first letter of the user name.
        for text in [
            read.display.clone(),
            read.host.clone(),
            format!("{read:?}"),
            format!(
                "{:?}",
                route(
                    &target("http://a.test/"),
                    &ProxySettings {
                        http: via("http://user:secret@proxy.corp:8080", "HTTP_PROXY"),
                        ..ProxySettings::default()
                    }
                )
            ),
        ] {
            assert!(!text.contains("secret"), "{text}");
            assert!(!text.contains("user"), "{text}");
            assert!(!text.contains("u*"), "{text}");
        }
    }

    // ---- the route table -----------------------------------------------------------------------

    /// The scheme picks the proxy, and one scheme's proxy is never used for the other's hops.
    #[test]
    fn the_scheme_picks_the_proxy_and_never_borrows_the_others() {
        let settings = ProxySettings {
            https: via("http://secure.proxy:8443", "HTTPS_PROXY"),
            http: via("http://plain.proxy:3128", "HTTP_PROXY"),
            ..ProxySettings::default()
        };

        assert_eq!(
            describe(&route(&target("https://example.com/"), &settings)),
            "proxied via secure.proxy:8443 (HTTPS_PROXY)"
        );
        assert_eq!(
            describe(&route(&target("http://example.com/"), &settings)),
            "proxied via plain.proxy:3128 (HTTP_PROXY)"
        );
        // The port of the target changes nothing: the scheme decides.
        assert_eq!(
            describe(&route(&target("https://example.com:8080/"), &settings)),
            "proxied via secure.proxy:8443 (HTTPS_PROXY)"
        );
        assert_eq!(
            describe(&route(&target("http://example.com:443/"), &settings)),
            "proxied via plain.proxy:3128 (HTTP_PROXY)"
        );
    }

    /// Scheme x environment x system x bypass, as `cli` will hand them over: the table of §5.8.
    #[test]
    fn the_route_table_over_scheme_setting_and_bypass() {
        let https_only = ProxySettings {
            https: via("http://127.0.0.1:9090", "HTTPS_PROXY"),
            ..ProxySettings::default()
        };
        let system_http_only = ProxySettings {
            http: via("http://127.0.0.1:9090", "macOS system proxy"),
            bypass: vec!["*.local".to_string(), "10.0.0.0/8".to_string()],
            ..ProxySettings::default()
        };
        let socks_only = ProxySettings {
            https: unusable(
                "macOS system proxy",
                "the macOS system proxy enables only SOCKS (127.0.0.1:9091), which webfetch \
                 cannot use; set HTTPS_PROXY to an HTTP proxy",
            ),
            http: SchemeProxy::Direct,
            bypass: vec!["bypassed.test".to_string()],
            ..ProxySettings::default()
        };
        let bad_endpoint = ProxySettings {
            https: via("socks5://127.0.0.1:1080", "HTTPS_PROXY"),
            ..ProxySettings::default()
        };
        let cases = [
            // (settings, target, the route)
            (
                &https_only,
                "https://a.test/",
                "proxied via 127.0.0.1:9090 (HTTPS_PROXY)",
            ),
            (&https_only, "http://a.test/", "direct"),
            (
                &https_only,
                "https://93.184.216.34/",
                "proxied via 127.0.0.1:9090 (HTTPS_PROXY)",
            ),
            (
                &system_http_only,
                "http://a.test/",
                "proxied via 127.0.0.1:9090 (macOS system proxy)",
            ),
            (&system_http_only, "https://a.test/", "direct"),
            (&system_http_only, "http://printer.local/", "direct"),
            (
                &system_http_only,
                "http://10.1.2.3/",
                "proxied via 127.0.0.1:9090 (macOS system proxy)",
            ),
            (
                &socks_only,
                "https://a.test/",
                "unusable (macOS system proxy)",
            ),
            (&socks_only, "http://a.test/", "direct"),
            (&socks_only, "https://bypassed.test/", "direct"),
            (&bad_endpoint, "https://a.test/", "unusable (HTTPS_PROXY)"),
            (&bad_endpoint, "http://a.test/", "direct"),
        ];
        for (settings, url, expected) in cases {
            assert_eq!(describe(&route(&target(url), settings)), expected, "{url}");
        }
    }

    /// An unusable setting keeps its own source and its reason, word for word: `cli` composed them,
    /// and `Fetched::BadProxy` carries them to the model.
    #[test]
    fn an_unusable_scheme_carries_its_source_and_reason_through_unchanged() {
        let reason = "the macOS system proxy enables only SOCKS (127.0.0.1:9091), which webfetch \
                      cannot use; set HTTPS_PROXY to an HTTP proxy";
        let settings = ProxySettings {
            https: unusable("macOS system proxy", reason),
            ..ProxySettings::default()
        };

        assert_eq!(
            route(&target("https://a.test/"), &settings),
            Route::Unusable {
                source: "macOS system proxy".to_string(),
                reason: reason.to_string(),
            }
        );
    }

    /// A `Via` the reader refuses is unusable with the endpoint's own source, not direct: a proxy
    /// that cannot be used never becomes a silent direct connection (Global Constraint 24).
    #[test]
    fn a_bad_endpoint_is_an_unusable_route_with_the_endpoints_own_source_and_never_direct() {
        let settings = ProxySettings {
            https: via("socks5h://127.0.0.1:1080", "https_proxy"),
            ..ProxySettings::default()
        };

        match route(&target("https://a.test/"), &settings) {
            Route::Unusable { source, reason } => {
                assert_eq!(source, "https_proxy");
                assert!(reason.contains("socks5h"), "{reason}");
            }
            other => panic!("expected an unusable route, got {other:?}"),
        }
    }

    /// The bypass list is consulted before the scheme's setting, so a bypassed host goes direct
    /// even when its scheme's proxy is unusable: it never meets that proxy.
    #[test]
    fn a_bypassed_host_goes_direct_even_when_its_schemes_proxy_is_unusable() {
        let settings = ProxySettings {
            https: unusable("macOS system proxy", "only SOCKS"),
            bypass: vec!["a.test".to_string()],
            ..ProxySettings::default()
        };

        assert_eq!(route(&target("https://a.test/"), &settings), Route::Direct);
        assert_eq!(
            route(&target("https://www.a.test/"), &settings),
            Route::Direct
        );
        assert!(matches!(
            route(&target("https://b.test/"), &settings),
            Route::Unusable { .. }
        ));
    }

    /// An IP-literal target is routed like a name: a proxied literal still meets the whole guard,
    /// in `fetch.rs`, but the route is decided here and is the same.
    #[test]
    fn an_ip_literal_target_takes_the_proxied_route_unless_its_literal_is_bypassed() {
        let settings = proxied_except(&["127.0.0.1", "::1"]);

        for url in [
            "http://93.184.216.34/",
            "http://10.0.0.1/",
            "http://[2001::1]/",
        ] {
            assert!(
                matches!(route(&target(url), &settings), Route::Proxied(_)),
                "{url}"
            );
        }
        for url in [
            "http://127.0.0.1/",
            "https://127.0.0.1:8443/",
            "http://[::1]/",
        ] {
            assert_eq!(route(&target(url), &settings), Route::Direct, "{url}");
        }
    }

    /// The `Endpoint` a `Route::Proxied` holds is the one `endpoint` reads: nothing else builds it.
    #[test]
    fn a_proxied_route_holds_the_endpoint_the_reader_made() {
        let settings = ProxySettings {
            https: via("http://user:secret@proxy.corp:8080", "HTTPS_PROXY"),
            ..ProxySettings::default()
        };

        let routed = route(&target("https://a.test/"), &settings);

        let expected = endpoint(&configured(
            "http://user:secret@proxy.corp:8080",
            "HTTPS_PROXY",
        ))
        .expect("an http proxy");
        assert_eq!(routed, Route::Proxied(expected));
    }
}
