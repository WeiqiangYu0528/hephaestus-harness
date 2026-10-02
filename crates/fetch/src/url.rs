//! The one parser (webfetch.md §3.6, §7.5): `parse`, host normalization, `host_key()`,
//! `pin_scope()` and `covering_scopes()` (§6.3), `covers()` (§4) and `Location` joining. It is the
//! only code that reads a `webfetch` URL or knows a scheme's default port (Global Constraint 15).
//!
//! **What it is for.** The host a human approves and the host the fetcher connects to come from
//! this one function applied to the same string (§7.5), so its job is to leave no URL on which two
//! readers could disagree about the host or the port. RFC 3986 and the WHATWG URL Standard, the
//! two readings a URL meets (`ureq`'s `http` crate on one side, a browser or a model's own habits
//! on the other), disagree about backslashes, userinfo, percent-encoded hosts, tabs and newlines,
//! IDNA mapping and hex, octal and short IPv4 forms. This parser never picks a side. Where they
//! differ it **refuses**, and what it accepts it rewrites into one canonical form
//! ([`FetchUrl::as_string`]) from which every later component (the pin key, the `CONNECT` line,
//! the request) is built, never from the model's spelling.
//!
//! **The order of the checks**, each a [`UrlRefusal`]: trim; empty; length; control characters;
//! scheme; `//`; the authority, which ends at the first `/`, `?` or `#` and **never** at a `\`, so
//! a backslash inside it is seen and refused; then `@`, `\`, the host and port split, the empty
//! host, the port, and the host itself. The path and query are then percent-encoded, the fragment
//! is dropped, and the canonical length is checked again.
//!
//! **It does not classify.** `localhost`, `127.0.0.1` and `[::1]` all parse: refusing a loopback
//! or private destination is `guard.rs`'s job, the one place a destination is judged (Global
//! Constraint 16). This module's job is that the guard is handed the same host the human saw.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::constants::MAX_URL_BYTES;

/// The longest DNS label, in bytes (webfetch.md §3.6: "1–63 bytes per label").
///
/// PROVENANCE: RFC 1035 §2.3.4, "labels: 63 octets or less", the limit of the length octet whose
/// two high bits §3.1 reserves.
const MAX_LABEL_BYTES: usize = 63;

/// The longest host name, in bytes, written the way a URL writes it, with no trailing dot
/// (webfetch.md §3.6: "253 in total").
///
/// PROVENANCE: RFC 1035 §2.3.4, "names: 255 octets or less" on the wire, where every label costs
/// one length octet and the name ends in the root label's zero octet, so the written form is two
/// shorter.
const MAX_HOST_BYTES: usize = 253;

/// A scheme `webfetch` fetches. Any other scheme, or none, is [`UrlRefusal::Scheme`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// `http`.
    Http,
    /// `https`.
    Https,
}

impl Scheme {
    /// The scheme as written in a canonical URL.
    fn as_str(&self) -> &'static str {
        match self {
            Scheme::Http => "http",
            Scheme::Https => "https",
        }
    }

    /// The port a URL of this scheme means when it names none. Private on purpose: this file's
    /// scope methods are the only code that knows it (Global Constraint 15, coordinator ruling R4).
    ///
    /// PROVENANCE: RFC 9110 §4.2.1 (`http`, 80) and §4.2.2 (`https`, 443).
    fn default_port(&self) -> u16 {
        match self {
            Scheme::Http => 80,
            Scheme::Https => 443,
        }
    }
}

/// The host of a [`FetchUrl`], in its normalized form (webfetch.md §3.6, §6.3). Every consumer (the
/// pin key, the name rules of `guard.rs`, the `CONNECT` line, the bypass matcher) reads this one
/// spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    /// An ASCII DNS name: lowercased, one trailing dot removed, labels of letters, digits, hyphens
    /// and underscores. Its last label is never numeric, so a name can never be read as an IPv4
    /// address by any resolver. It may still be a name the guard refuses (`localhost`).
    Name(String),
    /// A strict dotted quad: four decimal parts, 0 to 255, no leading zeros.
    V4(Ipv4Addr),
    /// An IPv6 literal, written in brackets in the URL. A zone id is refused.
    V6(Ipv6Addr),
}

impl Host {
    /// The host as it is written in a canonical URL and in a pin key: the name, the dotted quad,
    /// or the compressed address in brackets.
    fn render(&self) -> String {
        match self {
            Host::Name(name) => name.clone(),
            Host::V4(address) => address.to_string(),
            Host::V6(address) => format!("[{address}]"),
        }
    }
}

/// A URL `webfetch` may fetch, in canonical form: the only values [`parse`] and
/// [`FetchUrl::join`] return, and the only way to hold a URL the rest of the crate trusts. The
/// fields are private so that no other code can build one the parser did not check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchUrl {
    scheme: Scheme,
    host: Host,
    /// The explicit port, or the scheme's default.
    port: u16,
    /// Percent-encoded, with no fragment. Always starts with `/`.
    path_and_query: String,
}

impl FetchUrl {
    /// The scheme.
    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// The host, normalized: a name is lowercase with no trailing dot.
    pub fn host(&self) -> &Host {
        &self.host
    }

    /// The port: the explicit one, or the scheme's default (80 for `http`, 443 for `https`).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The host part of the pin key (webfetch.md §6.3): the lowercased ASCII name without a
    /// trailing dot, a dotted quad, or the canonical compressed IPv6 address in brackets. Scheme
    /// and port are excluded.
    pub fn host_key(&self) -> String {
        self.host.render()
    }

    /// The scope "Allow always" pins (webfetch.md §6.3, coordinator ruling R4, 2026-10-02):
    /// [`host_key`](Self::host_key) when the port is the scheme's default (80 for `http`, 443 for
    /// `https`), else the host key, a colon and the port.
    pub fn pin_scope(&self) -> String {
        if self.port == self.scheme.default_port() {
            self.host_key()
        } else {
            format!("{}:{}", self.host_key(), self.port)
        }
    }

    /// Every scope a pin may cover this URL by: `host_key():port` first, then
    /// [`host_key`](Self::host_key) alone when the port is the scheme's default. The store's
    /// `status` tries each (webfetch.md §6.3).
    pub fn covering_scopes(&self) -> Vec<String> {
        let mut scopes = vec![format!("{}:{}", self.host_key(), self.port)];
        if self.port == self.scheme.default_port() {
            scopes.push(self.host_key());
        }
        scopes
    }

    /// Whether a redirect from `self` to `next` stays inside the approval: `next`'s covering
    /// scopes hold `self`'s pin scope (webfetch.md §4). `self` must be the URL the model asked
    /// for, **never the previous hop**, so a chain of hops cannot walk off the approved ports one
    /// at a time. Not symmetric: `http://h:443/` covers `https://h/`, but `https://h/` does not
    /// cover `http://h:443/`. No URL covers another host. (Replaces the planned `same_host`:
    /// coordinator ruling R4.)
    pub fn covers(&self, next: &FetchUrl) -> bool {
        let scope = self.pin_scope();
        next.covering_scopes().contains(&scope)
    }

    /// The canonical serialization: lowercase scheme and host, the default port omitted, the path
    /// and query percent-encoded, no fragment.
    pub fn as_string(&self) -> String {
        format!(
            "{}://{}{}",
            self.scheme.as_str(),
            self.authority(),
            self.path_and_query
        )
    }

    /// The request target sent on the wire: the path and query, already percent-encoded. Never
    /// empty: a URL with no path has `/`.
    pub fn request_target(&self) -> &str {
        &self.path_and_query
    }

    /// RFC 3986 §5.2 reference resolution against `self` (the strict form: `http:g` stays
    /// `http:g`), then [`parse`] of the result, so a redirect's `Location` or a page's link is
    /// validated exactly as a model-written URL is: a `file:///etc/passwd`, a credentialed URL or
    /// a hex host is a refusal, never a fetch. The fragment of the reference is dropped.
    ///
    /// A reference longer than [`MAX_URL_BYTES`] is refused up front, as `parse` refuses a URL of
    /// that length, which also bounds the work: a server's `Location` can be 64 KiB.
    pub fn join(&self, reference: &str) -> Result<FetchUrl, UrlRefusal> {
        let reference = reference.trim();
        if reference.len() > MAX_URL_BYTES {
            return Err(UrlRefusal::TooLong);
        }
        let parts = split_reference(reference);
        let (base_path, base_query) = split_query(&self.path_and_query);
        let base_authority = self.authority();

        // RFC 3986 §5.2.2, in its own order.
        let target = if let Some(scheme) = parts.scheme {
            assemble(
                scheme,
                parts.authority,
                &remove_dot_segments(parts.path),
                parts.query,
            )
        } else if let Some(authority) = parts.authority {
            assemble(
                self.scheme.as_str(),
                Some(authority),
                &remove_dot_segments(parts.path),
                parts.query,
            )
        } else if parts.path.is_empty() {
            assemble(
                self.scheme.as_str(),
                Some(base_authority.as_str()),
                base_path,
                parts.query.or(base_query),
            )
        } else {
            let path = if parts.path.starts_with('/') {
                remove_dot_segments(parts.path)
            } else {
                remove_dot_segments(&merge(base_path, parts.path))
            };
            assemble(
                self.scheme.as_str(),
                Some(base_authority.as_str()),
                &path,
                parts.query,
            )
        };
        parse(&target)
    }

    /// The host, then `:port` unless the port is the scheme's default.
    fn authority(&self) -> String {
        let mut authority = self.host.render();
        if self.port != self.scheme.default_port() {
            authority.push(':');
            authority.push_str(&self.port.to_string());
        }
        authority
    }
}

/// Why [`parse`] refused a URL: one variant per rule of webfetch.md §3.6. `Display` is the
/// model-facing reason, a fixed string that names the rule and how to fix the URL. It never quotes
/// the input, so nothing a model or a server wrote reaches the reason and it needs no neutralizing
/// or cutting (Global Constraint 26).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UrlRefusal {
    /// Nothing but whitespace.
    Empty,
    /// More than [`MAX_URL_BYTES`] bytes as written, after trimming.
    TooLong,
    /// Within the limit as written, over it once spaces and non-ASCII characters are
    /// percent-encoded (`東` is 3 bytes typed and 9 encoded).
    TooLongEncoded,
    /// A control character anywhere in the URL, the dropped fragment included. A tab or newline
    /// is refused, not stripped as WHATWG strips it, because stripping changes the host.
    ControlCharacter,
    /// Not `http` or `https`, or no scheme at all.
    Scheme,
    /// No `//` after the scheme (`http:example.com`, `http:\\example.com`).
    NoAuthority,
    /// An `@` in the authority: userinfo, which a log, an approval card and a server's access log
    /// would all record.
    Credentials,
    /// A `\` in the authority, which WHATWG reads as `/` and RFC 3986 reads as host text.
    Backslash,
    /// No host: `http:///x`, `http://:80/`.
    EmptyHost,
    /// A `%` in the host, which WHATWG decodes and RFC 3986 does not.
    PercentInHost,
    /// A non-ASCII character in the host. Write the `xn--` form, so that the approval card always
    /// shows the ASCII host and a homograph is visible.
    NonAsciiHost,
    /// An IPv6 literal with a zone id (`[fe80::1%eth0]`).
    ZoneId,
    /// A bracketed literal that is not an IPv6 address, or text after its `]` that is not
    /// `:port`.
    BadIpv6,
    /// A host that breaks the DNS label rules: an empty label, a character outside letters,
    /// digits, hyphen and underscore, or a hyphen at either end of a label.
    BadLabel,
    /// A label longer than 63 bytes.
    LabelTooLong,
    /// A host longer than 253 bytes.
    HostTooLong,
    /// A host whose last label is numeric (all digits, or `0x` and hex digits) but which is not a
    /// strict dotted quad: `127.1`, `2130706433`, `0x7f000001`, `0177.0.0.1`.
    AmbiguousNumericHost,
    /// A port that is empty, is not all ASCII digits, is 0, or is above 65,535.
    BadPort,
}

impl fmt::Display for UrlRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UrlRefusal::Empty => f.write_str("the URL is empty"),
            UrlRefusal::TooLong => write!(f, "the URL is longer than {MAX_URL_BYTES} bytes"),
            UrlRefusal::TooLongEncoded => write!(
                f,
                "the URL is longer than {MAX_URL_BYTES} bytes once spaces and non-ASCII \
                 characters are percent-encoded; shorten the path or the query"
            ),
            UrlRefusal::ControlCharacter => f.write_str(
                "the URL contains a control character (a tab, a newline or a NUL, for example); \
                 remove it",
            ),
            UrlRefusal::Scheme => f.write_str(
                "the URL must start with http:// or https://; no other scheme is fetched",
            ),
            UrlRefusal::NoAuthority => f.write_str(
                "the URL has no host: put // after the scheme, then the host, as in \
                 https://example.com/",
            ),
            UrlRefusal::Credentials => f.write_str(
                "the URL carries credentials (an @ before the first /); webfetch never sends \
                 them, so remove everything up to and including the @",
            ),
            UrlRefusal::Backslash => f.write_str(
                "the part of the URL before the first / contains a backslash; write / between \
                 the host and the path",
            ),
            UrlRefusal::EmptyHost => f.write_str("the URL has an empty host"),
            UrlRefusal::PercentInHost => f.write_str(
                "the host contains a % sign; write the host in plain ASCII, without \
                 percent-encoding",
            ),
            UrlRefusal::NonAsciiHost => f.write_str(
                "the host contains non-ASCII characters; write an international host in its \
                 xn-- (Punycode) form",
            ),
            UrlRefusal::ZoneId => f.write_str(
                "an IPv6 address with a zone id (the %eth0 in [fe80::1%eth0]) cannot be fetched",
            ),
            UrlRefusal::BadIpv6 => f.write_str(
                "an IPv6 address must be a valid address written in brackets, as in \
                 http://[2001:db8::1]:8080/",
            ),
            UrlRefusal::BadLabel => f.write_str(
                "the host is not a valid DNS name: each part between dots must be made of \
                 letters, digits, hyphens and underscores, must not be empty, and must not start \
                 or end with a hyphen",
            ),
            UrlRefusal::LabelTooLong => write!(
                f,
                "a part of the host between dots is longer than {MAX_LABEL_BYTES} bytes"
            ),
            UrlRefusal::HostTooLong => {
                write!(f, "the host is longer than {MAX_HOST_BYTES} bytes")
            }
            UrlRefusal::AmbiguousNumericHost => f.write_str(
                "the host ends in a number but is not four decimal parts such as 93.184.216.34; \
                 forms like 127.1, 2130706433, 0x7f.0.0.1 and 0177.0.0.1 are refused because \
                 different software reads each as a different address",
            ),
            UrlRefusal::BadPort => f.write_str(
                "the port must be a number from 1 to 65535 (an IPv6 address must be written in \
                 brackets, as in [2001:db8::1])",
            ),
        }
    }
}

impl std::error::Error for UrlRefusal {}

/// The only function that reads a webfetch URL (Global Constraint 15, webfetch.md §7.5).
///
/// Trims surrounding whitespace, refuses what webfetch.md §3.6 refuses (see [`UrlRefusal`]),
/// normalizes the host (lowercase, one trailing dot removed, IPv6 compressed), percent-encodes the
/// path and query where the `http` crate would otherwise reject the request, and drops the
/// fragment. It is total: it never panics, whatever the input.
pub fn parse(input: &str) -> Result<FetchUrl, UrlRefusal> {
    let text = input.trim();
    if text.is_empty() {
        return Err(UrlRefusal::Empty);
    }
    if text.len() > MAX_URL_BYTES {
        return Err(UrlRefusal::TooLong);
    }
    // Before anything is split: WHATWG strips a tab or newline from anywhere in the input, so a
    // reader that did would see a different host than one that did not. Refusing every control
    // character leaves nothing to strip.
    if text.chars().any(char::is_control) {
        return Err(UrlRefusal::ControlCharacter);
    }

    let (scheme_text, rest) = text.split_once(':').ok_or(UrlRefusal::Scheme)?;
    let scheme = if scheme_text.eq_ignore_ascii_case("http") {
        Scheme::Http
    } else if scheme_text.eq_ignore_ascii_case("https") {
        Scheme::Https
    } else {
        return Err(UrlRefusal::Scheme);
    };
    let rest = rest.strip_prefix("//").ok_or(UrlRefusal::NoAuthority)?;

    // RFC 3986's authority: up to the first `/`, `?` or `#`, and not up to a `\`. WHATWG ends it
    // at a `\` too, so a backslash is exactly where the two readings part; it stays inside the
    // authority here and is refused.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    if authority.contains('@') {
        return Err(UrlRefusal::Credentials);
    }
    if authority.contains('\\') {
        return Err(UrlRefusal::Backslash);
    }

    let (host_text, port_text) = split_authority(authority)?;
    if matches!(host_text, HostText::Plain("")) {
        return Err(UrlRefusal::EmptyHost);
    }
    let port = match port_text {
        Some(text) => parse_port(text)?,
        None => scheme.default_port(),
    };
    let host = match host_text {
        HostText::Bracketed(literal) => parse_ipv6(literal)?,
        HostText::Plain(text) => parse_plain_host(text)?,
    };

    // The fragment is never sent, so it is dropped before the path and query are looked at. An
    // empty path is `/`: the request line needs a target, and `http://h?q` is `GET /?q`.
    let without_fragment = tail.split_once('#').map_or(tail, |(before, _)| before);
    let (path, query) = split_query(without_fragment);
    let mut path_and_query = String::with_capacity(without_fragment.len() + 1);
    if path.is_empty() {
        path_and_query.push('/');
    } else {
        encode_into(&mut path_and_query, path);
    }
    if let Some(query) = query {
        path_and_query.push('?');
        encode_into(&mut path_and_query, query);
    }

    let url = FetchUrl {
        scheme,
        host,
        port,
        path_and_query,
    };
    // The canonical form is what goes on the wire and into a result (webfetch.md §3.6): `東` is 3
    // bytes typed and 9 encoded, so the input's length alone does not bound it.
    if url.as_string().len() > MAX_URL_BYTES {
        return Err(UrlRefusal::TooLongEncoded);
    }
    Ok(url)
}

/// The host part of an authority, before it is validated.
enum HostText<'a> {
    /// What lies between `[` and `]`.
    Bracketed(&'a str),
    /// Everything before the first `:`, or the whole authority when it has none.
    Plain(&'a str),
}

/// Splits an authority into its host text and its port text. A plain authority is cut at its
/// **first** colon, and a second colon is a bad port, which is what an IPv6 address written
/// without brackets looks like (`2606:4700::1111`, `::1`): the port's message says so.
fn split_authority(authority: &str) -> Result<(HostText<'_>, Option<&str>), UrlRefusal> {
    if let Some(inside) = authority.strip_prefix('[') {
        let close = inside.find(']').ok_or(UrlRefusal::BadIpv6)?;
        let (literal, after) = (&inside[..close], &inside[close + 1..]);
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or(UrlRefusal::BadIpv6)?)
        };
        return Ok((HostText::Bracketed(literal), port));
    }
    match authority.split_once(':') {
        Some((_, port)) if port.contains(':') => Err(UrlRefusal::BadPort),
        Some((host, port)) => Ok((HostText::Plain(host), Some(port))),
        None => Ok((HostText::Plain(authority), None)),
    }
}

/// A port: ASCII digits only, 1 to 65,535. `u16::from_str` alone is not enough: it accepts a
/// leading `+`, so `:+80` would otherwise be port 80.
fn parse_port(text: &str) -> Result<u16, UrlRefusal> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(UrlRefusal::BadPort);
    }
    match text.parse::<u16>() {
        Ok(0) | Err(_) => Err(UrlRefusal::BadPort),
        Ok(port) => Ok(port),
    }
}

/// The inside of `[…]`: an IPv6 address through `std::net::Ipv6Addr`, whose `Display` is the
/// canonical compressed form. A zone id is refused by name first (std refuses it too, but as
/// "invalid syntax", which would give the model the wrong reason).
fn parse_ipv6(literal: &str) -> Result<Host, UrlRefusal> {
    if literal.contains('%') {
        return Err(UrlRefusal::ZoneId);
    }
    literal
        .parse::<Ipv6Addr>()
        .map(Host::V6)
        .map_err(|_| UrlRefusal::BadIpv6)
}

/// A host written without brackets: an ASCII DNS name, or a strict dotted quad.
fn parse_plain_host(text: &str) -> Result<Host, UrlRefusal> {
    if text.contains('%') {
        return Err(UrlRefusal::PercentInHost);
    }
    if !text.is_ascii() {
        return Err(UrlRefusal::NonAsciiHost);
    }
    // Normalize first, so that every later test sees the one spelling the pin key will carry.
    let lowered = text.to_ascii_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    if name.is_empty() {
        return Err(UrlRefusal::EmptyHost);
    }

    // WHATWG's "ends in a number" test, on the last label. A host that ends in a number is an
    // IPv4 address to the system resolver (inet_aton), whatever its spelling, so it must BE a
    // strict dotted quad, which has exactly one spelling.
    let last_label = name.rsplit_once('.').map_or(name, |(_, last)| last);
    if is_numeric_label(last_label) {
        return name
            .parse::<Ipv4Addr>()
            .map(Host::V4)
            .map_err(|_| UrlRefusal::AmbiguousNumericHost);
    }

    for label in name.split('.') {
        if label.is_empty()
            || !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
            || label.starts_with('-')
            || label.ends_with('-')
        {
            return Err(UrlRefusal::BadLabel);
        }
        if label.len() > MAX_LABEL_BYTES {
            return Err(UrlRefusal::LabelTooLong);
        }
    }
    if name.len() > MAX_HOST_BYTES {
        return Err(UrlRefusal::HostTooLong);
    }
    Ok(Host::Name(name.to_string()))
}

/// Whether a label is numeric in WHATWG's sense: all ASCII digits, or `0x` followed by zero or
/// more hex digits (`0x` alone counts: it is the number 0). The label is already lowercase.
fn is_numeric_label(label: &str) -> bool {
    if label.is_empty() {
        return false;
    }
    if label.bytes().all(|byte| byte.is_ascii_digit()) {
        return true;
    }
    label
        .strip_prefix("0x")
        .is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Splits at the first `?`: the path, and the query when there is a `?` (an empty query is kept).
fn split_query(text: &str) -> (&str, Option<&str>) {
    match text.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (text, None),
    }
}

/// Appends `text` with exactly the bytes percent-encoded that the `http` crate's request-target
/// scanner would otherwise reject or that would let a URL spell something else: space, `"`, `<`,
/// `>`, a backtick, and every non-ASCII byte (so a character becomes its UTF-8 bytes). Controls
/// never get here: `parse` refused them. Existing `%` sequences are left as they are.
///
/// PROVENANCE: webfetch.md §3.6. `http-1.5.0/src/uri/path.rs:418-455` rejects `<`, `>` and a
/// backtick in a path and `"`, `<` and `>` in a query; WHATWG percent-encodes all four in paths.
/// One set for both keeps the rule short, and no canonical URL then carries a raw `<` or `>`, so
/// none can spell a frame marker or a `<|…|>` token.
fn encode_into(out: &mut String, text: &str) {
    for byte in text.bytes() {
        if !byte.is_ascii() || matches!(byte, b' ' | b'"' | b'<' | b'>' | b'`') {
            push_percent(out, byte);
        } else {
            out.push(char::from(byte));
        }
    }
}

/// Appends `%XX` for `byte`, with upper-case hex (RFC 3986 §2.1's normal form).
fn push_percent(out: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push('%');
    out.push(char::from(HEX[usize::from(byte >> 4)]));
    out.push(char::from(HEX[usize::from(byte & 0x0F)]));
}

/// A URI reference, split by RFC 3986 appendix B's grammar (the fragment is dropped: `parse`
/// never keeps one).
struct Reference<'a> {
    scheme: Option<&'a str>,
    authority: Option<&'a str>,
    path: &'a str,
    query: Option<&'a str>,
}

/// Splits a reference into its parts. A leading `name:` is a scheme only when `name` is
/// syntactically one, so `./a:b` and `a b:c` are paths, as in a browser. Nothing is validated
/// here: `join` hands the result to `parse`.
fn split_reference(reference: &str) -> Reference<'_> {
    let reference = reference
        .split_once('#')
        .map_or(reference, |(before, _)| before);
    let (scheme, rest) = match reference.split_once(':') {
        Some((candidate, rest)) if is_scheme(candidate) => (Some(candidate), rest),
        _ => (None, reference),
    };
    let (authority, rest) = match rest.strip_prefix("//") {
        Some(after) => {
            let end = after.find(['/', '?']).unwrap_or(after.len());
            (Some(&after[..end]), &after[end..])
        }
        None => (None, rest),
    };
    let (path, query) = split_query(rest);
    Reference {
        scheme,
        authority,
        path,
        query,
    }
}

/// RFC 3986 §3.1: `ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`.
fn is_scheme(candidate: &str) -> bool {
    let mut bytes = candidate.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

/// RFC 3986 §5.3, component recomposition (without a fragment).
fn assemble(scheme: &str, authority: Option<&str>, path: &str, query: Option<&str>) -> String {
    let mut target = String::with_capacity(scheme.len() + path.len() + 8);
    target.push_str(scheme);
    target.push(':');
    if let Some(authority) = authority {
        target.push_str("//");
        target.push_str(authority);
    }
    target.push_str(path);
    if let Some(query) = query {
        target.push('?');
        target.push_str(query);
    }
    target
}

/// RFC 3986 §5.2.3: the reference's path appended to all but the last segment of the base's. A
/// `FetchUrl`'s path is never empty, so the empty-base-path rule (a `/` and the reference) is
/// only here for the letter of the RFC.
fn merge(base_path: &str, reference_path: &str) -> String {
    match base_path.rfind('/') {
        Some(slash) => format!("{}{reference_path}", &base_path[..=slash]),
        None => format!("/{reference_path}"),
    }
}

/// RFC 3986 §5.2.4, step for step: `.` and `..` segments removed from a path.
fn remove_dot_segments(path: &str) -> String {
    let mut input = path;
    let mut output = String::with_capacity(path.len());
    while !input.is_empty() {
        if let Some(rest) = input.strip_prefix("../") {
            // 2A
            input = rest;
        } else if let Some(rest) = input.strip_prefix("./") {
            // 2A
            input = rest;
        } else if input.starts_with("/./") {
            // 2B: `/./` becomes `/`.
            input = &input[2..];
        } else if input == "/." {
            // 2B
            input = "/";
        } else if input.starts_with("/../") {
            // 2C: `/../` becomes `/`, and the last output segment goes.
            input = &input[3..];
            pop_last_segment(&mut output);
        } else if input == "/.." {
            // 2C
            input = "/";
            pop_last_segment(&mut output);
        } else if input == "." || input == ".." {
            // 2D
            input = "";
        } else {
            // 2E: the first segment, with its leading `/` if it has one, moves to the output.
            let start = usize::from(input.starts_with('/'));
            let end = input[start..]
                .find('/')
                .map_or(input.len(), |slash| slash + start);
            output.push_str(&input[..end]);
            input = &input[end..];
        }
    }
    output
}

/// Removes the last segment and its preceding `/` (if any) from `output`.
fn pop_last_segment(output: &mut String) {
    match output.rfind('/') {
        Some(slash) => output.truncate(slash),
        None => output.clear(),
    }
}

/// Every input of the accept table with its canonical form (test builds only). Task 5 proves that
/// each canonical form here parses as `ureq::http::Uri` (webfetch-plan.md Tasks 2 and 5: `ureq`
/// arrives there, and this module may not name it), so the table is `pub(crate)` for that test.
#[cfg(test)]
pub(crate) const ACCEPT_TABLE: &[(&str, &str)] = &[
    // The shapes a model writes.
    ("http://example.com", "http://example.com/"),
    ("https://example.com/", "https://example.com/"),
    ("https://EXAMPLE.COM:443", "https://example.com/"),
    (
        "HTTPS://EXAMPLE.com./Path?Q=1#frag",
        "https://example.com/Path?Q=1",
    ),
    ("  https://example.com/a \n", "https://example.com/a"),
    (
        "HTTP://Example.COM.:80/Index.HTML",
        "http://example.com/Index.HTML",
    ),
    // Ports: the default is omitted for its own scheme only.
    ("http://example.com:80/", "http://example.com/"),
    ("https://example.com:443/", "https://example.com/"),
    ("http://example.com:8080/x", "http://example.com:8080/x"),
    ("https://example.com:80/", "https://example.com:80/"),
    ("http://example.com:443/", "http://example.com:443/"),
    ("http://example.com:0080/", "http://example.com/"),
    ("https://x.test:65535/", "https://x.test:65535/"),
    ("http://x.test:1/", "http://x.test:1/"),
    // No path, an empty query, a fragment.
    ("https://example.com?q=1", "https://example.com/?q=1"),
    ("https://example.com#frag", "https://example.com/"),
    ("https://example.com/a#", "https://example.com/a"),
    ("https://example.com/a?", "https://example.com/a?"),
    ("https://example.com/a?#x", "https://example.com/a?"),
    // Percent-encoding: the four ASCII characters, space and non-ASCII, in path and query.
    (
        "https://ja.wikipedia.org/wiki/東京",
        "https://ja.wikipedia.org/wiki/%E6%9D%B1%E4%BA%AC",
    ),
    ("https://x.test/a b", "https://x.test/a%20b"),
    ("https://x.test/?q=a b", "https://x.test/?q=a%20b"),
    (
        "https://x.test/a\"b<c>d`e",
        "https://x.test/a%22b%3Cc%3Ed%60e",
    ),
    (
        "https://x.test/?a\"b<c>d`e",
        "https://x.test/?a%22b%3Cc%3Ed%60e",
    ),
    (
        "https://x.test/😀?é=ü",
        "https://x.test/%F0%9F%98%80?%C3%A9=%C3%BC",
    ),
    ("https://x.test/a\u{a0}b", "https://x.test/a%C2%A0b"),
    // Existing percent sequences, and a stray `%`, are left alone.
    ("https://x.test/a%20b%zz%e6%", "https://x.test/a%20b%zz%e6%"),
    // Characters that are ordinary after the authority.
    ("https://x.test/@foo:bar", "https://x.test/@foo:bar"),
    ("http://good.com/@evil.com", "http://good.com/@evil.com"),
    ("http://good.com?@evil.com", "http://good.com/?@evil.com"),
    ("http://good.com#@evil.com", "http://good.com/"),
    ("https://x.test//", "https://x.test//"),
    ("https://x.test/a\\b", "https://x.test/a\\b"),
    ("https://x.test/a/../b/./c", "https://x.test/a/../b/./c"),
    ("https://x.test/p?a=1&b=2?c", "https://x.test/p?a=1&b=2?c"),
    (
        "https://example.com:8443/a/b;c=d/",
        "https://example.com:8443/a/b;c=d/",
    ),
    // IPv4: strict dotted quads, and the trailing dot of a name normalized away.
    ("http://1.2.3.4/", "http://1.2.3.4/"),
    ("http://127.0.0.1:8080/x", "http://127.0.0.1:8080/x"),
    ("http://0.0.0.0/", "http://0.0.0.0/"),
    ("http://255.255.255.255/", "http://255.255.255.255/"),
    ("http://127.0.0.1./", "http://127.0.0.1/"),
    // IPv6: compressed in brackets, the default port omitted.
    ("http://[::1]/", "http://[::1]/"),
    ("http://[::1]:8080/", "http://[::1]:8080/"),
    ("http://[::1]:80/", "http://[::1]/"),
    ("http://[::]/", "http://[::]/"),
    ("http://[0000:0000::0001]/", "http://[::1]/"),
    (
        "http://[0:0:0:0:0:ffff:7f00:1]/",
        "http://[::ffff:127.0.0.1]/",
    ),
    ("http://[::ffff:127.0.0.1]/", "http://[::ffff:127.0.0.1]/"),
    ("http://[2001:DB8::1]/", "http://[2001:db8::1]/"),
    (
        "https://[2606:4700:0:0:0:0:0:1111]:8443/",
        "https://[2606:4700::1111]:8443/",
    ),
    // Names: underscore, `xn--`, digits in a first label, and names the guard (not the parser)
    // refuses.
    ("https://a_b.example.com/", "https://a_b.example.com/"),
    ("https://_dmarc.example.com/", "https://_dmarc.example.com/"),
    (
        "https://xn--bcher-kva.example/",
        "https://xn--bcher-kva.example/",
    ),
    ("https://a-b.example/", "https://a-b.example/"),
    ("https://1.example.com/", "https://1.example.com/"),
    ("https://localhost/", "https://localhost/"),
    ("http://intranet/", "http://intranet/"),
    (
        "http://metadata.google.internal/latest",
        "http://metadata.google.internal/latest",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(input: &str) -> FetchUrl {
        match parse(input) {
            Ok(url) => url,
            Err(reason) => panic!("{input:?} should parse, but was refused: {reason}"),
        }
    }

    fn refusal(input: &str) -> UrlRefusal {
        match parse(input) {
            Err(reason) => reason,
            Ok(url) => panic!(
                "{input:?} should be refused, but parsed as {}",
                url.as_string()
            ),
        }
    }

    /// `parse(input)` and its canonical string, for the rows of the tables below.
    fn canonical(input: &str) -> String {
        ok(input).as_string()
    }

    /// The one-row-per-rule refuse table of webfetch.md §3.6 (webfetch-plan.md Task 2): an input
    /// and the rule it breaks. Every variant of [`UrlRefusal`] appears; the rows that need a long
    /// string are built by [`long_refusals`]. Where a WHATWG reader (checked against Node's `URL`,
    /// 2026-10-02) would have read the input as a URL, a comment says what it would have made of
    /// it: that is why the input is refused and not rewritten.
    const REFUSALS: &[(&str, UrlRefusal)] = &[
        // Empty: nothing, or only whitespace (Unicode whitespace included).
        ("", UrlRefusal::Empty),
        ("   ", UrlRefusal::Empty),
        ("\n\t \r\n", UrlRefusal::Empty),
        ("\u{a0}\u{3000}", UrlRefusal::Empty),
        // ControlCharacter: refused anywhere, never stripped. WHATWG strips a tab or newline
        // from anywhere (`http://exa\tmple.com/` is `example.com` to it, `ht\ttp://x.test/` is
        // `http://x.test/`) and a control character at either end.
        ("https://x.test/\0", UrlRefusal::ControlCharacter),
        ("https://x.te\0st/", UrlRefusal::ControlCharacter),
        ("https://x.test/a\u{1}b", UrlRefusal::ControlCharacter),
        ("https://x.test/a\tb", UrlRefusal::ControlCharacter),
        ("https://x.test/a\nb", UrlRefusal::ControlCharacter),
        ("https://x.test/a\rb", UrlRefusal::ControlCharacter),
        ("https://exa\tmple.com/", UrlRefusal::ControlCharacter),
        ("https://exa\nmple.com/", UrlRefusal::ControlCharacter),
        ("ht\ttp://x.test/", UrlRefusal::ControlCharacter),
        ("https://x.test/\u{7f}", UrlRefusal::ControlCharacter),
        ("https://x.test/\u{85}x", UrlRefusal::ControlCharacter),
        ("https://x.test/\u{9f}", UrlRefusal::ControlCharacter),
        ("https://x.test/?q=\u{1b}[0m", UrlRefusal::ControlCharacter),
        // A control character in the fragment is refused too, though the fragment is dropped.
        ("https://x.test/#\u{7}", UrlRefusal::ControlCharacter),
        // Scheme: not http(s), or none.
        ("example.com/path", UrlRefusal::Scheme),
        ("example.com:80/x", UrlRefusal::Scheme),
        ("//example.com/", UrlRefusal::Scheme),
        ("/path", UrlRefusal::Scheme),
        ("://example.com/", UrlRefusal::Scheme),
        ("http//example.com", UrlRefusal::Scheme),
        ("ftp://example.com/", UrlRefusal::Scheme),
        ("file:///etc/passwd", UrlRefusal::Scheme),
        ("javascript:alert(1)", UrlRefusal::Scheme),
        ("data:text/html,x", UrlRefusal::Scheme),
        ("mailto:a@b.c", UrlRefusal::Scheme),
        ("ws://example.com/", UrlRefusal::Scheme),
        ("httpx://example.com/", UrlRefusal::Scheme),
        ("ttp://example.com/", UrlRefusal::Scheme),
        ("https ://example.com/", UrlRefusal::Scheme),
        ("ｈttp://example.com/", UrlRefusal::Scheme),
        // NoAuthority: no `//`. WHATWG reads the first five of these as a special URL whose
        // host is `example.com`; the last two it refuses too.
        ("http:example.com", UrlRefusal::NoAuthority),
        ("https:/example.com/", UrlRefusal::NoAuthority),
        ("http:\\\\example.com", UrlRefusal::NoAuthority),
        ("http:/\\example.com", UrlRefusal::NoAuthority),
        ("https:\\/example.com", UrlRefusal::NoAuthority),
        ("http:", UrlRefusal::NoAuthority),
        ("https:?x", UrlRefusal::NoAuthority),
        // Credentials: any `@` in the authority.
        ("http://user@example.com/", UrlRefusal::Credentials),
        ("http://user:pass@example.com/", UrlRefusal::Credentials),
        ("http://@example.com/", UrlRefusal::Credentials),
        ("http://example.com@/", UrlRefusal::Credentials),
        ("http://good.com@evil.com/", UrlRefusal::Credentials),
        ("http://good.com:80@evil.com/", UrlRefusal::Credentials),
        ("https://a@b@c/", UrlRefusal::Credentials),
        ("http://%40@example.com/", UrlRefusal::Credentials),
        ("http://[::1]@example.com/", UrlRefusal::Credentials),
        // Backslash: WHATWG ends the authority at `\` and RFC 3986 does not, so
        // `http://good.com\.evil.com/` is host `good.com` (path `/.evil.com/`) to the one and the
        // text `good.com\.evil.com` to the other.
        ("http://good.com\\.evil.com/", UrlRefusal::Backslash),
        ("http://good.com\\/x", UrlRefusal::Backslash),
        ("http://\\good.com/", UrlRefusal::Backslash),
        ("http://good.com\\", UrlRefusal::Backslash),
        ("http://good.com:80\\x/", UrlRefusal::Backslash),
        ("http://[::1]\\/", UrlRefusal::Backslash),
        // EmptyHost. WHATWG skips the extra slashes of `http:///example.com`.
        ("http:///example.com", UrlRefusal::EmptyHost),
        ("http://", UrlRefusal::EmptyHost),
        ("http://:80/", UrlRefusal::EmptyHost),
        ("http://:/", UrlRefusal::EmptyHost),
        ("http://?x", UrlRefusal::EmptyHost),
        ("http://#x", UrlRefusal::EmptyHost),
        ("http://./", UrlRefusal::EmptyHost),
        // PercentInHost. WHATWG percent-decodes a host: `%65xample.com` is `example.com`.
        ("http://%65xample.com/", UrlRefusal::PercentInHost),
        ("http://exa%6dple.com/", UrlRefusal::PercentInHost),
        ("http://example.com%2e/", UrlRefusal::PercentInHost),
        ("http://%/", UrlRefusal::PercentInHost),
        ("http://exam%ple.com:80/", UrlRefusal::PercentInHost),
        // NonAsciiHost ("use the xn-- form"). WHATWG converts a real IDN to punycode itself, maps
        // full-width letters and the ideographic full stop to ASCII, and drops a soft hyphen or
        // a zero-width space, so the host it fetches is not the one the text shows.
        ("https://東京.jp/", UrlRefusal::NonAsciiHost),
        ("https://münchen.de/", UrlRefusal::NonAsciiHost),
        ("https://ｅxample.com/", UrlRefusal::NonAsciiHost),
        ("https://example。com/", UrlRefusal::NonAsciiHost),
        ("https://exa\u{ad}mple.com/", UrlRefusal::NonAsciiHost),
        ("https://example.com\u{200b}/", UrlRefusal::NonAsciiHost),
        ("https://e\u{301}xample.com/", UrlRefusal::NonAsciiHost),
        ("https://🙂.example/", UrlRefusal::NonAsciiHost),
        // ZoneId.
        ("http://[fe80::1%eth0]/", UrlRefusal::ZoneId),
        ("http://[fe80::1%25eth0]/", UrlRefusal::ZoneId),
        ("http://[::1%]/", UrlRefusal::ZoneId),
        ("http://[fe80::1%en0]:8080/", UrlRefusal::ZoneId),
        // BadIpv6: not an address, or not closed, or junk after the `]`.
        ("http://[::1/", UrlRefusal::BadIpv6),
        ("http://[/", UrlRefusal::BadIpv6),
        ("http://[]/", UrlRefusal::BadIpv6),
        ("http://[:::1]/", UrlRefusal::BadIpv6),
        ("http://[1:2:3:4:5:6:7:8:9]/", UrlRefusal::BadIpv6),
        ("http://[::1]x/", UrlRefusal::BadIpv6),
        ("http://[::1]]/", UrlRefusal::BadIpv6),
        ("http://[::1]./", UrlRefusal::BadIpv6),
        ("http://[127.0.0.1]/", UrlRefusal::BadIpv6),
        ("http://[example.com]/", UrlRefusal::BadIpv6),
        ("http://[::g]/", UrlRefusal::BadIpv6),
        ("http://[00000::1]/", UrlRefusal::BadIpv6),
        ("http://[ ::1]/", UrlRefusal::BadIpv6),
        ("http://[::ffff:1.2.3.04]/", UrlRefusal::BadIpv6),
        // BadLabel: an empty label, a character outside LDH and underscore, a hyphen at an end.
        // This is the spec's own rule (§3.6), stricter than WHATWG, which accepts several of
        // these (`a$b.test`, `-a.test`, `a..b`).
        ("http://a..b/", UrlRefusal::BadLabel),
        ("http://.a/", UrlRefusal::BadLabel),
        ("http://a..b.test/", UrlRefusal::BadLabel),
        ("http://example.com../", UrlRefusal::BadLabel),
        ("http://../", UrlRefusal::BadLabel),
        ("http://-a.test/", UrlRefusal::BadLabel),
        ("http://a-.test/", UrlRefusal::BadLabel),
        ("http://a.-b.test/", UrlRefusal::BadLabel),
        ("http://-/", UrlRefusal::BadLabel),
        ("http://exa mple.com/", UrlRefusal::BadLabel),
        ("http://a$b.test/", UrlRefusal::BadLabel),
        ("http://a!b.test/", UrlRefusal::BadLabel),
        ("http://a,b.test/", UrlRefusal::BadLabel),
        ("http://a;b.test/", UrlRefusal::BadLabel),
        ("http://a'b.test/", UrlRefusal::BadLabel),
        ("http://a(b).test/", UrlRefusal::BadLabel),
        ("http://a*b.test/", UrlRefusal::BadLabel),
        ("http://a+b.test/", UrlRefusal::BadLabel),
        ("http://a=b.test/", UrlRefusal::BadLabel),
        ("http://a~b.test/", UrlRefusal::BadLabel),
        ("http://a{b}.test/", UrlRefusal::BadLabel),
        ("http://a|b.test/", UrlRefusal::BadLabel),
        ("http://a^b.test/", UrlRefusal::BadLabel),
        ("http://a\"b.test/", UrlRefusal::BadLabel),
        ("http://a<b>.test/", UrlRefusal::BadLabel),
        ("http://a`b.test/", UrlRefusal::BadLabel),
        ("http://a[b.test/", UrlRefusal::BadLabel),
        ("http://a]b.test/", UrlRefusal::BadLabel),
        // AmbiguousNumericHost: the last label is numeric and the host is not a strict dotted
        // quad (WHATWG's "ends in a number" test). The plan's list first: the system resolver
        // (inet_aton) and WHATWG's IPv4 parser both read the first seven as 127.0.0.1. `a.0x` is
        // no address to either, and is refused by the same rule.
        ("http://127.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://2130706433/", UrlRefusal::AmbiguousNumericHost),
        ("http://0x7f.0.0.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://0177.0.0.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://0x7f000001/", UrlRefusal::AmbiguousNumericHost),
        ("http://0x7f.0.0.0x1/", UrlRefusal::AmbiguousNumericHost),
        ("http://0X7F.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://a.0x/", UrlRefusal::AmbiguousNumericHost),
        // Then the neighbours: short, long, out of range, leading zeros, a bare number. WHATWG
        // reads `1.2.3` as 1.2.0.3, `01.2.3.4` as 1.2.3.4 and `0` as 0.0.0.0, and refuses
        // `256.1.1.1`, `1.2.3.4.5` and `4294967296`.
        ("http://1.2.3/", UrlRefusal::AmbiguousNumericHost),
        ("http://1.2.3.4.5/", UrlRefusal::AmbiguousNumericHost),
        ("http://256.1.1.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://1.2.3.256/", UrlRefusal::AmbiguousNumericHost),
        ("http://01.2.3.4/", UrlRefusal::AmbiguousNumericHost),
        ("http://1.2.3.04/", UrlRefusal::AmbiguousNumericHost),
        ("http://0.0.0.00/", UrlRefusal::AmbiguousNumericHost),
        ("http://00.0.0.0/", UrlRefusal::AmbiguousNumericHost),
        ("http://+1.2.3.4/", UrlRefusal::AmbiguousNumericHost),
        ("http://0x/", UrlRefusal::AmbiguousNumericHost),
        ("http://0/", UrlRefusal::AmbiguousNumericHost),
        ("http://1/", UrlRefusal::AmbiguousNumericHost),
        ("http://4294967296/", UrlRefusal::AmbiguousNumericHost),
        ("http://0xffffffffff/", UrlRefusal::AmbiguousNumericHost),
        ("http://0x7f.0x0.0x0.0x1/", UrlRefusal::AmbiguousNumericHost),
        ("http://example.123/", UrlRefusal::AmbiguousNumericHost),
        ("http://a.1/", UrlRefusal::AmbiguousNumericHost),
        ("http://1.2.3./", UrlRefusal::AmbiguousNumericHost),
        ("http://127.1.:8080/", UrlRefusal::AmbiguousNumericHost),
        // BadPort: 0, too big, not a number, empty, and what std's parser would let through
        // (`+80`). WHATWG accepts port 0 and an empty port; here a port is 1 to 65,535.
        ("http://example.com:0/", UrlRefusal::BadPort),
        ("http://example.com:65536/", UrlRefusal::BadPort),
        ("http://example.com:99999/", UrlRefusal::BadPort),
        (
            "http://example.com:99999999999999999999/",
            UrlRefusal::BadPort,
        ),
        ("http://example.com:abc/", UrlRefusal::BadPort),
        ("http://example.com:/", UrlRefusal::BadPort),
        ("http://example.com:+80/", UrlRefusal::BadPort),
        ("http://example.com:-1/", UrlRefusal::BadPort),
        ("http://example.com:80a/", UrlRefusal::BadPort),
        ("http://example.com:8 0/", UrlRefusal::BadPort),
        ("http://example.com: 80/", UrlRefusal::BadPort),
        ("http://example.com:0x50/", UrlRefusal::BadPort),
        ("http://example.com:1e3/", UrlRefusal::BadPort),
        ("http://example.com:８０/", UrlRefusal::BadPort),
        ("http://example.com:٨٠/", UrlRefusal::BadPort),
        ("http://example.com:80:80/", UrlRefusal::BadPort),
        ("http://[::1]:0/", UrlRefusal::BadPort),
        ("http://[::1]:/", UrlRefusal::BadPort),
        ("http://[::1]:65536/", UrlRefusal::BadPort),
        // An IPv6 address without brackets reads as a host and a bad port.
        ("http://2606:4700::1111/", UrlRefusal::BadPort),
        ("http://::1/", UrlRefusal::BadPort),
        ("http://fe80::1/", UrlRefusal::BadPort),
    ];

    /// The refusals whose input is too long to write out: the two length limits of the URL and
    /// the two of the host.
    fn long_refusals() -> Vec<(String, UrlRefusal)> {
        let over = MAX_URL_BYTES - "https://x.test/".len() + 1;
        let mut rows = vec![
            (
                format!("https://x.test/{}", "a".repeat(over)),
                UrlRefusal::TooLong,
            ),
            (
                format!("https://x.test/{}", "東".repeat(600)),
                UrlRefusal::TooLongEncoded,
            ),
            (
                format!("https://{}.test/", "a".repeat(MAX_LABEL_BYTES + 1)),
                UrlRefusal::LabelTooLong,
            ),
        ];
        // 63 + 63 + 63 + 62 bytes and three dots: 254, one over.
        let long_host = [
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(63),
            "a".repeat(62),
        ]
        .join(".");
        assert_eq!(long_host.len(), MAX_HOST_BYTES + 1);
        rows.push((format!("https://{long_host}/"), UrlRefusal::HostTooLong));
        rows
    }

    fn all_refusal_rows() -> Vec<(String, UrlRefusal)> {
        let mut rows: Vec<(String, UrlRefusal)> = REFUSALS
            .iter()
            .map(|&(input, reason)| (input.to_string(), reason))
            .collect();
        rows.extend(long_refusals());
        rows
    }

    /// A phrase each variant's `Display` must contain, and the match that makes adding a variant
    /// a compile error here (no `_` arm: Global Constraint 9).
    fn keyword(reason: UrlRefusal) -> &'static str {
        match reason {
            UrlRefusal::Empty => "is empty",
            UrlRefusal::TooLong => "longer than 2048 bytes",
            UrlRefusal::TooLongEncoded => "percent-encoded",
            UrlRefusal::ControlCharacter => "control character",
            UrlRefusal::Scheme => "http:// or https://",
            UrlRefusal::NoAuthority => "no host",
            UrlRefusal::Credentials => "credentials",
            UrlRefusal::Backslash => "backslash",
            UrlRefusal::EmptyHost => "empty host",
            UrlRefusal::PercentInHost => "% sign",
            UrlRefusal::NonAsciiHost => "xn--",
            UrlRefusal::ZoneId => "zone id",
            UrlRefusal::BadIpv6 => "in brackets",
            UrlRefusal::BadLabel => "valid DNS name",
            UrlRefusal::LabelTooLong => "longer than 63 bytes",
            UrlRefusal::HostTooLong => "longer than 253 bytes",
            UrlRefusal::AmbiguousNumericHost => "ends in a number",
            UrlRefusal::BadPort => "1 to 65535",
        }
    }

    const EVERY_REFUSAL: [UrlRefusal; 18] = [
        UrlRefusal::Empty,
        UrlRefusal::TooLong,
        UrlRefusal::TooLongEncoded,
        UrlRefusal::ControlCharacter,
        UrlRefusal::Scheme,
        UrlRefusal::NoAuthority,
        UrlRefusal::Credentials,
        UrlRefusal::Backslash,
        UrlRefusal::EmptyHost,
        UrlRefusal::PercentInHost,
        UrlRefusal::NonAsciiHost,
        UrlRefusal::ZoneId,
        UrlRefusal::BadIpv6,
        UrlRefusal::BadLabel,
        UrlRefusal::LabelTooLong,
        UrlRefusal::HostTooLong,
        UrlRefusal::AmbiguousNumericHost,
        UrlRefusal::BadPort,
    ];

    // ---- the accept / refuse tables --------------------------------------------------------

    #[test]
    fn accept_table_gives_each_input_its_canonical_form() {
        for &(input, expected) in ACCEPT_TABLE {
            let url = ok(input);
            assert_eq!(url.as_string(), expected, "canonical form of {input:?}");
            // A canonical form is a fixed point: parsing it again changes nothing, which is what
            // lets `join` hand its result back to `parse`.
            assert_eq!(
                ok(expected),
                url,
                "{expected:?} is not a fixed point of parse"
            );
            assert!(expected.len() <= MAX_URL_BYTES, "{expected:?} is too long");
        }
    }

    #[test]
    fn refuse_table_names_the_rule_each_input_breaks() {
        for (input, expected) in all_refusal_rows() {
            let shown: String = input.chars().take(80).collect();
            assert_eq!(
                parse(&input),
                Err(expected),
                "{shown:?} should be refused as {expected:?}"
            );
        }
    }

    #[test]
    fn every_refusal_variant_has_a_refusing_input_and_a_distinct_model_facing_reason() {
        let rows = all_refusal_rows();
        let mut reasons: Vec<String> = Vec::new();
        for reason in EVERY_REFUSAL {
            assert!(
                rows.iter().any(|(_, expected)| *expected == reason),
                "no refuse-table row produces {reason:?}"
            );
            let text = reason.to_string();
            assert!(
                text.contains(keyword(reason)),
                "{reason:?} reads {text:?}, which should contain {:?}",
                keyword(reason)
            );
            assert!(
                !text.ends_with('.') && text == text.trim() && text.is_ascii(),
                "{reason:?} reads {text:?}: a fixed ASCII phrase with no trailing period"
            );
            assert!(
                !reasons.contains(&text),
                "{reason:?} repeats another reason: {text:?}"
            );
            reasons.push(text);
        }
        // `UrlRefusal` is an `Error` for `?` into a `Box<dyn Error>`, and it prints as its reason.
        let boxed: Box<dyn std::error::Error> = Box::new(UrlRefusal::Credentials);
        assert_eq!(boxed.to_string(), UrlRefusal::Credentials.to_string());
    }

    // ---- trimming, length, control characters ------------------------------------------------

    #[test]
    fn surrounding_whitespace_is_trimmed_and_interior_whitespace_is_not() {
        let expected = ok("https://x.test/a");
        for padded in [
            " https://x.test/a",
            "https://x.test/a ",
            "\n\thttps://x.test/a\r\n",
            "\u{a0}https://x.test/a\u{3000}",
            "\u{85}https://x.test/a\u{85}",
            "     https://x.test/a     ",
        ] {
            assert_eq!(ok(padded), expected, "{padded:?}");
        }
        // Inside the URL a space is data in a path or a query, and a refusal in a host.
        assert_eq!(canonical("https://x.test/a b "), "https://x.test/a%20b");
        assert_eq!(refusal("https://x .test/"), UrlRefusal::BadLabel);
        assert_eq!(refusal("ht tps://x.test/"), UrlRefusal::Scheme);
    }

    #[test]
    fn a_url_over_the_limit_as_typed_is_refused_and_one_at_the_limit_is_not() {
        let prefix = "https://x.test/";
        let at_limit = format!("{prefix}{}", "a".repeat(MAX_URL_BYTES - prefix.len()));
        assert_eq!(at_limit.len(), MAX_URL_BYTES);
        assert_eq!(ok(&at_limit).as_string(), at_limit);
        // Whitespace around it is trimmed before the length is measured.
        assert_eq!(ok(&format!("  {at_limit}\n")).as_string(), at_limit);
        assert_eq!(refusal(&format!("{at_limit}a")), UrlRefusal::TooLong);
        // The fragment is dropped, but it is part of what was typed.
        assert_eq!(refusal(&format!("{at_limit}#f")), UrlRefusal::TooLong);
    }

    #[test]
    fn a_canonical_form_over_the_limit_is_refused_even_when_the_input_fits() {
        // The plan's row: 600 `東` is 1,815 bytes typed and 5,415 once encoded.
        let typed = format!("https://x.test/{}", "東".repeat(600));
        assert_eq!(typed.len(), 1_815);
        assert_eq!(refusal(&typed), UrlRefusal::TooLongEncoded);

        // The boundary, on a mixed path: 100 `東` encode to 900 bytes, so ASCII fills the rest.
        let prefix = "https://x.test/";
        let ascii = MAX_URL_BYTES - prefix.len() - 900;
        let at_limit = format!("{prefix}{}{}", "東".repeat(100), "a".repeat(ascii));
        assert!(at_limit.len() < MAX_URL_BYTES, "the input fits");
        assert_eq!(ok(&at_limit).as_string().len(), MAX_URL_BYTES);
        let over = format!("{at_limit}a");
        assert!(over.len() < MAX_URL_BYTES, "the input still fits");
        assert_eq!(refusal(&over), UrlRefusal::TooLongEncoded);

        // Spaces cost two bytes each in the same way, in a query as in a path. (The `x` keeps the
        // spaces from being trailing whitespace, which is trimmed.)
        let spaces = format!("https://x.test/?q={}x", " ".repeat(700));
        assert!(spaces.len() < MAX_URL_BYTES, "the input fits");
        assert_eq!(refusal(&spaces), UrlRefusal::TooLongEncoded);
    }

    #[test]
    fn control_characters_are_refused_wherever_they_sit_and_never_stripped() {
        // Every C0 control, DEL and every C1 control, in the host, the path and the dropped
        // fragment alike. Tab, newline and carriage return are the three WHATWG would strip.
        for code in (0u32..=0x1f).chain(0x7f..=0x9f) {
            let control = char::from_u32(code).expect("a control code point");
            for template in [
                "https://exa{}mple.com/",
                "https://example.com/pa{}th",
                "https://example.com/?q{}=1",
                "https://example.com/#fr{}ag",
                "ht{}tps://example.com/",
            ] {
                let input = template.replace("{}", &control.to_string());
                assert_eq!(
                    parse(&input),
                    Err(UrlRefusal::ControlCharacter),
                    "{input:?}"
                );
            }
        }
        // At the ends, whitespace is trimmed (that includes tab, newline, CR and U+0085) while
        // every other control character is refused.
        assert!(parse("\t\n\rhttps://x.test/\u{85}").is_ok());
        assert_eq!(
            refusal("https://x.test/\u{1}"),
            UrlRefusal::ControlCharacter
        );
        assert_eq!(
            refusal("\u{1}https://x.test/"),
            UrlRefusal::ControlCharacter
        );
    }

    // ---- scheme and authority ----------------------------------------------------------------

    #[test]
    fn the_scheme_is_http_or_https_in_any_case() {
        for (input, scheme, canonical_scheme) in [
            ("http://x.test/", Scheme::Http, "http"),
            ("HTTP://x.test/", Scheme::Http, "http"),
            ("Https://x.test/", Scheme::Https, "https"),
            ("hTtPs://x.test/", Scheme::Https, "https"),
            ("HTTPS://X.TEST/", Scheme::Https, "https"),
        ] {
            let url = ok(input);
            assert_eq!(url.scheme(), scheme, "{input:?}");
            assert!(
                url.as_string()
                    .starts_with(&format!("{canonical_scheme}://")),
                "{input:?} canonicalizes to a lower-case scheme"
            );
        }
    }

    #[test]
    fn credentials_are_refused_wherever_the_at_sign_sits_in_the_authority() {
        for input in [
            "http://user@x.test/",
            "http://user:pw@x.test:8080/",
            "http://:pw@x.test/",
            "http://@x.test/",
            "http://x.test@/",
            "http://x.test:80@evil.test/",
            "http://a@b@c.test/",
            "http://[::1]@x.test/",
            "http://x.test@[::1]/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::Credentials, "{input:?}");
        }
        // The reason says what to remove, and does not echo the credentials.
        let reason = refusal("http://user:hunter2@x.test/").to_string();
        assert!(!reason.contains("hunter2") && !reason.contains("user"));
    }

    #[test]
    fn userinfo_lookalikes_after_the_authority_are_ordinary_path_and_query_text() {
        // The authority ends at the first `/`, `?` or `#`, so an `@` after it is not userinfo and
        // cannot move the host.
        for (input, target) in [
            ("http://good.com/@evil.com", "/@evil.com"),
            ("http://good.com/u:p@evil.com/", "/u:p@evil.com/"),
            ("http://good.com?@evil.com", "/?@evil.com"),
            ("http://good.com?u:p@evil.com", "/?u:p@evil.com"),
            ("http://good.com#@evil.com", "/"),
            ("http://good.com/#u:p@evil.com", "/"),
        ] {
            let url = ok(input);
            assert_eq!(url.host_key(), "good.com", "{input:?}");
            assert_eq!(url.request_target(), target, "{input:?}");
        }
    }

    #[test]
    fn a_backslash_in_the_authority_is_refused_and_credentials_win_when_both_appear() {
        // The classic: WHATWG reads `http://good.com\@evil.com/` as host good.com, RFC 3986 as
        // userinfo `good.com\` and host evil.com. Both rules refuse it; credentials are checked
        // first, so that is the reason it gets.
        assert_eq!(
            refusal("http://good.com\\@evil.com/"),
            UrlRefusal::Credentials
        );
        assert_eq!(
            refusal("http://good.com\\.evil.com/"),
            UrlRefusal::Backslash
        );
        assert_eq!(refusal("http://good.com\\"), UrlRefusal::Backslash);
        // A backslash before the scheme's `//` leaves no authority at all.
        assert_eq!(refusal("http:\\\\good.com/"), UrlRefusal::NoAuthority);
    }

    #[test]
    fn a_backslash_after_the_authority_stays_in_the_path_and_cannot_change_the_host() {
        // Not refused: the authority is over at the `/`, whichever reading is used. The
        // backslash is kept as written; `http::Uri` accepts it in a path and a query.
        for (input, target) in [
            ("http://good.com/\\evil.com", "/\\evil.com"),
            ("http://good.com/\\@evil.com/", "/\\@evil.com/"),
            ("http://good.com/a\\b", "/a\\b"),
            ("http://good.com?\\evil.com", "/?\\evil.com"),
            ("http://good.com/?a=\\", "/?a=\\"),
        ] {
            let url = ok(input);
            assert_eq!(url.host_key(), "good.com", "{input:?}");
            assert_eq!(url.port(), 80, "{input:?}");
            assert_eq!(url.request_target(), target, "{input:?}");
        }
    }

    #[test]
    fn an_empty_host_is_refused_whatever_follows_it() {
        for input in [
            "http://",
            "http:///x",
            "http:////x",
            "http://:80/",
            "http://:/",
            "http://?q",
            "http://#f",
            "http://./",
        ] {
            assert_eq!(refusal(input), UrlRefusal::EmptyHost, "{input:?}");
        }
    }

    #[test]
    fn a_percent_sign_in_the_host_is_refused_and_never_decoded() {
        // `%65xample.com` is `example.com` to a WHATWG reader, which decodes a host, and the text
        // `%65xample.com` to one that does not.
        for input in [
            "http://%65xample.com/",
            "http://example.com%2e/",
            "http://exa%6Dple.com/",
            "http://%/",
            "http://%41%42/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::PercentInHost, "{input:?}");
        }
        // A percent sign in the path is ordinary.
        assert_eq!(canonical("http://x.test/100%"), "http://x.test/100%");
    }

    #[test]
    fn non_ascii_hosts_are_refused_and_their_xn_form_is_accepted() {
        for input in [
            "https://東京.jp/",
            "https://bücher.example/",
            "https://ｅxample.com/",
            "https://example。com/",
            "https://exa\u{ad}mple.com/",
            "https://exa\u{200b}mple.com/",
            "https://\u{202e}example.com/",
            "https://a\u{fe0f}.example/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::NonAsciiHost, "{input:?}");
        }
        // A bidirectional override in the host is non-ASCII like any other; in a path it is just
        // percent-encoded, so the canonical form never carries it raw.
        assert_eq!(
            canonical("https://x.test/\u{202e}fdp"),
            "https://x.test/%E2%80%AEfdp"
        );
        // The punycode form is plain ASCII, and the parser does not decode it.
        let url = ok("https://xn--bcher-kva.example/");
        assert_eq!(url.host_key(), "xn--bcher-kva.example");
    }

    // ---- IPv6 --------------------------------------------------------------------------------

    #[test]
    fn ipv6_zone_ids_are_refused_however_they_are_spelled() {
        for input in [
            "http://[fe80::1%eth0]/",
            "http://[fe80::1%25eth0]/",
            "http://[fe80::1%]/",
            "http://[::1%1]:8080/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::ZoneId, "{input:?}");
        }
    }

    #[test]
    fn malformed_ipv6_literals_are_refused() {
        for input in [
            "http://[::1/",
            "http://[::1",
            "http://[/",
            "http://[]/",
            "http://[:::1]/",
            "http://[1::2::3]/",
            "http://[1:2:3:4:5:6:7:8:9]/",
            "http://[::1]x/",
            "http://[::1]]/",
            "http://[::1].example.com/",
            "http://[127.0.0.1]/",
            "http://[example.com]/",
            "http://[::g]/",
            "http://[00000::1]/",
            "http://[ ::1]/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::BadIpv6, "{input:?}");
        }
        // A `]` after the authority is just a path character.
        assert_eq!(ok("http://[::1]/]").request_target(), "/]");
    }

    #[test]
    fn ipv6_literals_render_compressed_in_brackets() {
        for (input, host_key) in [
            ("http://[::1]/", "[::1]"),
            ("http://[::]/", "[::]"),
            ("http://[0:0:0:0:0:0:0:1]/", "[::1]"),
            ("http://[0000:0000:0000:0000:0000:0000:0000:0001]/", "[::1]"),
            ("http://[0:0:0:0:0:ffff:7f00:1]/", "[::ffff:127.0.0.1]"),
            ("http://[::FFFF:7F00:1]/", "[::ffff:127.0.0.1]"),
            ("http://[::ffff:127.0.0.1]/", "[::ffff:127.0.0.1]"),
            ("http://[2001:DB8:0:0:0:0:0:1]/", "[2001:db8::1]"),
            ("http://[2606:4700:0:0:0:0:0:1111]/", "[2606:4700::1111]"),
            // One zero group is not compressed; the longest run of two or more is.
            ("http://[2001:db8:0:1:1:1:1:1]/", "[2001:db8:0:1:1:1:1:1]"),
            ("http://[2001:db8:0:0:1:0:0:1]/", "[2001:db8::1:0:0:1]"),
            ("http://[64:ff9b::a00:1]/", "[64:ff9b::a00:1]"),
        ] {
            let url = ok(input);
            assert_eq!(url.host_key(), host_key, "{input:?}");
            assert!(matches!(url.host(), Host::V6(_)), "{input:?}");
            assert_eq!(url.as_string(), format!("http://{host_key}/"), "{input:?}");
        }
    }

    #[test]
    fn an_unbracketed_ipv6_literal_is_refused_with_the_port_reason() {
        for input in [
            "http://2606:4700::1111/",
            "http://::1/",
            "http://fe80::1/",
            "http://2001:db8::1:8080/",
            "http://a:80:80/",
        ] {
            assert_eq!(refusal(input), UrlRefusal::BadPort, "{input:?}");
        }
        // The reason tells the model what to do about it.
        assert!(UrlRefusal::BadPort.to_string().contains("brackets"));
    }

    // ---- names, numeric hosts ----------------------------------------------------------------

    #[test]
    fn host_names_are_lowercased_and_lose_one_trailing_dot() {
        // In `host()` as well as `host_key()` (the plan's row).
        let url = ok("https://EXAMPLE.com./a");
        assert_eq!(url.host(), &Host::Name("example.com".to_string()));
        assert_eq!(url.host_key(), "example.com");
        for (input, name) in [
            ("http://LOCALHOST/", "localhost"),
            (
                "http://Metadata.Google.Internal./",
                "metadata.google.internal",
            ),
            ("http://A.B.C.D.E.F.G/", "a.b.c.d.e.f.g"),
            ("http://XN--BCHER-KVA.example/", "xn--bcher-kva.example"),
            ("http://Intranet./", "intranet"),
        ] {
            assert_eq!(ok(input).host(), &Host::Name(name.to_string()), "{input:?}");
        }
        // Only one trailing dot goes.
        assert_eq!(refusal("http://example.com../"), UrlRefusal::BadLabel);
        // Only the host is folded: the path and query keep their case.
        assert_eq!(
            canonical("http://EXAMPLE.com/Path/To?Key=Value"),
            "http://example.com/Path/To?Key=Value"
        );
    }

    #[test]
    fn label_rules_allow_underscores_and_digits_and_bound_labels_at_63_bytes() {
        for input in [
            "http://a_b.example/",
            "http://_dmarc.example/",
            "http://a-b.example/",
            "http://a--b.example/",
            "http://xn--a-b.example/",
            "http://1.example/",
            "http://1-2.example/",
            "http://a.b.c.d.e.f.g.h/",
            "http://Z9.example/",
        ] {
            assert!(parse(input).is_ok(), "{input:?} should parse");
        }
        let label_63 = "a".repeat(63);
        assert!(parse(&format!("http://{label_63}.example/")).is_ok());
        assert_eq!(
            refusal(&format!("http://{label_63}a.example/")),
            UrlRefusal::LabelTooLong
        );
        // A 64-byte label is refused wherever it sits, the last one included.
        assert_eq!(
            refusal(&format!("http://x.{label_63}a/")),
            UrlRefusal::LabelTooLong
        );
    }

    #[test]
    fn a_host_is_at_most_253_bytes_with_no_trailing_dot() {
        // Three 63-byte labels, a last label of `last` bytes and three dots.
        let host_of = |last: usize| {
            [
                "a".repeat(63),
                "b".repeat(63),
                "c".repeat(63),
                "d".repeat(last),
            ]
            .join(".")
        };
        let at_limit = host_of(61);
        assert_eq!(at_limit.len(), MAX_HOST_BYTES);
        assert_eq!(ok(&format!("http://{at_limit}/")).host_key(), at_limit);
        // The root dot does not count toward the limit, and is removed.
        assert_eq!(ok(&format!("http://{at_limit}./")).host_key(), at_limit);
        let over = host_of(62);
        assert_eq!(over.len(), MAX_HOST_BYTES + 1);
        assert_eq!(refusal(&format!("http://{over}/")), UrlRefusal::HostTooLong);
        assert_eq!(
            refusal(&format!("http://{over}./")),
            UrlRefusal::HostTooLong
        );
    }

    #[test]
    fn ambiguous_numeric_hosts_are_refused_with_or_without_a_port_dot_path_or_upper_case() {
        // The plan's list, then its neighbours, each with a port, a trailing dot, upper case and a
        // path around it, none of which may change the answer.
        for host in [
            "127.1",
            "2130706433",
            "0x7f.0.0.1",
            "0177.0.0.1",
            "0x7f000001",
            "0x7f.0.0.0x1",
            "0X7F.1",
            "0X7F000001",
            "a.0x",
            "0x",
            "0",
            "00",
            "1.2.3",
            "1.2.3.4.5",
            "256.0.0.1",
            "0.0.0.256",
            "999.999.999.999",
            "01.1.1.1",
            "1.1.1.01",
            "08.8.8.8",
            "8.8.8.08",
            "4294967295",
            "4294967296",
            "0xffffffff",
            "0x100000000",
            "0300.0250.0.1",
            "0xc0.0xa8.0.1",
            "example.0",
            "example.9",
            "example.0x1f",
            "a.b.c.1",
        ] {
            for url in [
                format!("http://{host}/"),
                format!("http://{host}:8080/x?y#z"),
                format!("http://{host}./"),
                format!("https://{}/", host.to_ascii_uppercase()),
            ] {
                assert_eq!(refusal(&url), UrlRefusal::AmbiguousNumericHost, "{url:?}");
            }
        }
    }

    #[test]
    fn strict_dotted_quads_are_ipv4_hosts_with_one_spelling() {
        for (input, address) in [
            ("http://1.2.3.4/", Ipv4Addr::new(1, 2, 3, 4)),
            ("http://127.0.0.1/", Ipv4Addr::LOCALHOST),
            ("http://0.0.0.0/", Ipv4Addr::UNSPECIFIED),
            ("http://255.255.255.255/", Ipv4Addr::BROADCAST),
            ("http://192.0.2.1:8080/", Ipv4Addr::new(192, 0, 2, 1)),
            (
                "http://169.254.169.254/latest",
                Ipv4Addr::new(169, 254, 169, 254),
            ),
            // A trailing dot is removed before the host is read, so `127.0.0.1.` is `127.0.0.1`,
            // with one pin key.
            ("http://127.0.0.1./", Ipv4Addr::LOCALHOST),
        ] {
            let url = ok(input);
            assert_eq!(url.host(), &Host::V4(address), "{input:?}");
            assert_eq!(url.host_key(), address.to_string(), "{input:?}");
        }
    }

    #[test]
    fn names_whose_last_label_is_not_numeric_stay_names() {
        // WHATWG's test is on the LAST label only. A numeric label elsewhere, or a label that
        // merely starts like a number, is a name; no resolver reads these as an address.
        for input in [
            "http://1.2.3.4a/",
            "http://0x7g/",
            "http://a.0xg/",
            "http://0x7f.example.com/",
            "http://127.0.0.1.nip.io/",
            "http://1e3/",
            "http://0xg.com/",
            "http://a.1b/",
            "http://1.2.3.4-5/",
            "http://x1/",
            "http://deadbeef/",
        ] {
            let url = ok(input);
            assert!(matches!(url.host(), Host::Name(_)), "{input:?}");
        }
    }

    #[test]
    fn the_parser_accepts_hosts_the_guard_refuses_because_it_never_classifies() {
        for input in [
            "http://localhost/",
            "http://localhost.localdomain/",
            "http://a.localhost/",
            "http://printer.local/",
            "http://intranet/",
            "http://metadata.google.internal/",
            "http://127.0.0.1/",
            "http://10.0.0.1/",
            "http://169.254.169.254/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[fe80::1]/",
            "http://[::ffff:127.0.0.1]/",
        ] {
            assert!(
                parse(input).is_ok(),
                "{input:?} parses; the guard judges it"
            );
        }
    }

    // ---- ports -------------------------------------------------------------------------------

    #[test]
    fn ports_default_by_scheme_and_are_omitted_from_the_canonical_form_only_when_default() {
        for (input, port, canonical_form) in [
            ("http://h.test/", 80, "http://h.test/"),
            ("https://h.test/", 443, "https://h.test/"),
            ("http://h.test:80/", 80, "http://h.test/"),
            ("https://h.test:443/", 443, "https://h.test/"),
            ("http://h.test:443/", 443, "http://h.test:443/"),
            ("https://h.test:80/", 80, "https://h.test:80/"),
            ("http://h.test:8080/", 8080, "http://h.test:8080/"),
            ("https://h.test:8443/", 8443, "https://h.test:8443/"),
            ("http://h.test:1/", 1, "http://h.test:1/"),
            ("http://h.test:65535/", 65535, "http://h.test:65535/"),
            // Leading zeros are the same decimal number, so one canonical form.
            ("http://h.test:0080/", 80, "http://h.test/"),
            ("https://h.test:000443/", 443, "https://h.test/"),
            ("http://[::1]:8080/", 8080, "http://[::1]:8080/"),
            ("https://[::1]:443/", 443, "https://[::1]/"),
        ] {
            let url = ok(input);
            assert_eq!(url.port(), port, "{input:?}");
            assert_eq!(url.as_string(), canonical_form, "{input:?}");
        }
    }

    #[test]
    fn a_port_is_ascii_digits_only_so_the_plus_sign_that_std_accepts_is_refused() {
        // `"+80".parse::<u16>()` is `Ok(80)`; without the digits check `:+80` would be port 80.
        assert_eq!(
            "+80".parse::<u16>(),
            Ok(80),
            "the std behaviour this guards"
        );
        for port in [
            "+80", "-80", "+0080", "８０", "٨٠", " 80", "80 ", "0x50", "8e1", "", "0", "00000",
        ] {
            assert_eq!(
                refusal(&format!("http://h.test:{port}/")),
                UrlRefusal::BadPort,
                "{port:?}"
            );
        }
        for port in ["65536", "100000", "4294967296", "99999999999999999999999"] {
            assert_eq!(
                refusal(&format!("http://h.test:{port}/")),
                UrlRefusal::BadPort,
                "{port:?}"
            );
        }
    }

    // ---- the path, the query, the fragment ---------------------------------------------------

    #[test]
    fn the_fragment_is_dropped_and_is_never_in_the_canonical_form_or_the_request_target() {
        for (input, expected) in [
            ("https://x.test/a#frag", "https://x.test/a"),
            ("https://x.test/a?b#frag", "https://x.test/a?b"),
            ("https://x.test/a?b#c?d#e", "https://x.test/a?b"),
            ("https://x.test#frag", "https://x.test/"),
            ("https://x.test/#", "https://x.test/"),
            ("https://x.test/a#b c \"<>` 東", "https://x.test/a"),
            ("https://x.test:8443/a#b", "https://x.test:8443/a"),
        ] {
            let url = ok(input);
            assert_eq!(url.as_string(), expected, "{input:?}");
            assert!(!url.request_target().contains('#'), "{input:?}");
        }
        assert_eq!(ok("https://x.test/a#one"), ok("https://x.test/a#two"));
    }

    #[test]
    fn space_quote_angle_brackets_and_backtick_are_percent_encoded_in_path_and_query() {
        // One row per character, in the path and then in the query (the plan's `%22`, `%3C`,
        // `%3E` and `%60`, plus the space).
        for (raw, encoded) in [
            (" ", "%20"),
            ("\"", "%22"),
            ("<", "%3C"),
            (">", "%3E"),
            ("`", "%60"),
        ] {
            assert_eq!(
                canonical(&format!("https://x.test/a{raw}b")),
                format!("https://x.test/a{encoded}b"),
                "path {raw:?}"
            );
            assert_eq!(
                canonical(&format!("https://x.test/?a{raw}b")),
                format!("https://x.test/?a{encoded}b"),
                "query {raw:?}"
            );
            // The characters are encoded in the canonical form's request target too, and there
            // is no raw one left in `as_string`.
            let url = ok(&format!("https://x.test/p{raw}?q{raw}"));
            assert!(!url.request_target().contains(raw), "{raw:?}");
        }
        // All four together, in both parts at once.
        let url = ok("https://x.test/a\"b<c>d`e?f\"g<h>i`j");
        assert_eq!(url.request_target(), "/a%22b%3Cc%3Ed%60e?f%22g%3Ch%3Ei%60j");
        // No canonical form carries a raw `<` or `>`, so none can spell a frame marker or a
        // `<|…|>` token.
        assert!(!url.as_string().contains(['<', '>']));
    }

    #[test]
    fn non_ascii_in_path_and_query_is_percent_encoded_as_utf8() {
        // The plan's row.
        let url = ok("https://ja.wikipedia.org/wiki/東京");
        assert_eq!(url.request_target(), "/wiki/%E6%9D%B1%E4%BA%AC");
        assert_eq!(
            url.as_string(),
            "https://ja.wikipedia.org/wiki/%E6%9D%B1%E4%BA%AC"
        );
        for (input, target) in [
            // One, two, three and four UTF-8 bytes.
            ("https://x.test/a", "/a"),
            ("https://x.test/é", "/%C3%A9"),
            ("https://x.test/€", "/%E2%82%AC"),
            ("https://x.test/😀", "/%F0%9F%98%80"),
            ("https://x.test/?q=東京", "/?q=%E6%9D%B1%E4%BA%AC"),
            // No-break space and the zero-width characters are encoded, never passed raw.
            ("https://x.test/a\u{a0}b", "/a%C2%A0b"),
            ("https://x.test/a\u{200b}b", "/a%E2%80%8Bb"),
            ("https://x.test/a\u{feff}b", "/a%EF%BB%BFb"),
        ] {
            assert_eq!(ok(input).request_target(), target, "{input:?}");
        }
    }

    #[test]
    fn existing_percent_sequences_are_left_alone() {
        // Neither decoded nor re-encoded nor case-folded, and a `%` that starts no sequence is
        // kept as it is, as WHATWG keeps it.
        for target in [
            "/a%20b",
            "/a%2Fb",
            "/a%2fb",
            "/%e6%9d%b1",
            "/%E6%9D%B1",
            "/100%",
            "/%zz",
            "/%2",
            "/%%",
            "/?q=%20%3d",
        ] {
            let input = format!("https://x.test{target}");
            assert_eq!(ok(&input).request_target(), target, "{input:?}");
        }
    }

    #[test]
    fn an_empty_path_is_a_slash_and_the_request_target_is_the_path_and_query() {
        for (input, target) in [
            ("https://x.test", "/"),
            ("https://x.test/", "/"),
            ("https://x.test?q=1", "/?q=1"),
            ("https://x.test?", "/?"),
            ("https://x.test#f", "/"),
            ("https://x.test:8443?a=b#c", "/?a=b"),
            ("https://x.test/a/b?c=d", "/a/b?c=d"),
            ("https://x.test//", "//"),
            ("https://x.test/a b?c d", "/a%20b?c%20d"),
        ] {
            let url = ok(input);
            assert_eq!(url.request_target(), target, "{input:?}");
            assert!(url.request_target().starts_with('/'), "{input:?}");
        }
    }

    #[test]
    fn parse_leaves_dot_segments_and_double_slashes_in_a_model_written_path_alone() {
        // Only `join` removes dot segments (RFC 3986 §5.2); a path the model wrote is sent as
        // written, which is what curl's `--path-as-is` does and what the server will resolve.
        for target in ["/a/../b", "/a/./b", "/../", "/./", "//a//b", "/a/%2e%2e/b"] {
            let input = format!("https://x.test{target}");
            assert_eq!(ok(&input).request_target(), target, "{input:?}");
        }
    }

    // ---- accessors, keys and scopes ----------------------------------------------------------

    #[test]
    fn accessors_report_the_normalized_parts() {
        let url = ok("HTTPS://Example.COM.:8443/A/b?C=d#e");
        assert_eq!(url.scheme(), Scheme::Https);
        assert_eq!(url.host(), &Host::Name("example.com".to_string()));
        assert_eq!(url.port(), 8443);
        assert_eq!(url.request_target(), "/A/b?C=d");
        assert_eq!(url.as_string(), "https://example.com:8443/A/b?C=d");
        let v6 = ok("http://[2606:4700:0:0:0:0:0:1111]/");
        assert_eq!(
            v6.host(),
            &Host::V6("2606:4700::1111".parse::<Ipv6Addr>().unwrap())
        );
    }

    #[test]
    fn host_key_leaves_out_the_scheme_and_the_port() {
        // The plan's row: one host key for `http://h/` and `https://h:8443/`.
        assert_eq!(ok("http://h/").host_key(), ok("https://h:8443/").host_key());
        for (input, key) in [
            ("http://h/", "h"),
            ("https://h:8443/x?y", "h"),
            ("https://EXAMPLE.com.:443/", "example.com"),
            ("http://1.2.3.4:8080/", "1.2.3.4"),
            ("https://[2606:4700::1111]:8443/", "[2606:4700::1111]"),
            ("http://[0:0:0:0:0:ffff:7f00:1]/", "[::ffff:127.0.0.1]"),
        ] {
            assert_eq!(ok(input).host_key(), key, "{input:?}");
        }
    }

    #[test]
    fn pin_scope_names_the_port_only_when_it_is_not_the_schemes_default() {
        // Coordinator ruling R4, the plan's rows.
        for (input, scope) in [
            ("http://h/", "h"),
            ("https://h/", "h"),
            ("https://h:443/", "h"),
            ("http://h:80/", "h"),
            ("http://h:8443/", "h:8443"),
            ("https://h:8443/", "h:8443"),
            ("http://h:443/", "h:443"),
            ("https://h:80/", "h:80"),
            ("https://[2606:4700::1111]:8443/", "[2606:4700::1111]:8443"),
            ("https://[2606:4700::1111]/", "[2606:4700::1111]"),
            ("http://[2606:4700::1111]:8080/x", "[2606:4700::1111]:8080"),
            ("http://1.2.3.4/", "1.2.3.4"),
            ("http://1.2.3.4:8080/", "1.2.3.4:8080"),
            ("https://Example.COM.:8443/x", "example.com:8443"),
        ] {
            assert_eq!(ok(input).pin_scope(), scope, "{input:?}");
        }
    }

    #[test]
    fn covering_scopes_lists_the_port_scope_then_the_host_scope_on_a_default_port() {
        for (input, scopes) in [
            ("https://h/", vec!["h:443", "h"]),
            ("https://h:443/", vec!["h:443", "h"]),
            ("http://h/", vec!["h:80", "h"]),
            ("http://h:80/", vec!["h:80", "h"]),
            ("https://h:8443/", vec!["h:8443"]),
            ("http://h:443/", vec!["h:443"]),
            ("https://h:80/", vec!["h:80"]),
            (
                "https://[2606:4700::1111]/",
                vec!["[2606:4700::1111]:443", "[2606:4700::1111]"],
            ),
            (
                "https://[2606:4700::1111]:8443/",
                vec!["[2606:4700::1111]:8443"],
            ),
        ] {
            assert_eq!(ok(input).covering_scopes(), scopes, "{input:?}");
        }
        // A URL's own pin scope is always one of its covering scopes, or "Allow always" would
        // write a pin that did not cover the URL it was given for.
        for &(input, _) in ACCEPT_TABLE {
            let url = ok(input);
            assert!(
                url.covering_scopes().contains(&url.pin_scope()),
                "{input:?}"
            );
        }
    }

    #[test]
    fn covers_follows_the_redirect_ruling_and_is_not_symmetric() {
        // Each row: the URL the model asked for, then every URL in `candidates` it covers.
        let candidates = [
            "https://h/",
            "http://h/",
            "https://h:443/",
            "http://h:80/",
            "https://h:8443/",
            "http://h:8443/",
            "http://h:443/",
            "https://h:80/",
            "https://other/",
            "https://sub.h/",
            "https://h.other/",
            "https://H./x?y#z",
        ];
        let matrix: &[(&str, &[&str])] = &[
            // A default-port URL: the host on either default port, and nothing else.
            (
                "https://h/",
                &[
                    "https://h/",
                    "http://h/",
                    "https://h:443/",
                    "http://h:80/",
                    "https://H./x?y#z",
                ],
            ),
            (
                "http://h/",
                &[
                    "https://h/",
                    "http://h/",
                    "https://h:443/",
                    "http://h:80/",
                    "https://H./x?y#z",
                ],
            ),
            (
                "https://h:443/",
                &[
                    "https://h/",
                    "http://h/",
                    "https://h:443/",
                    "http://h:80/",
                    "https://H./x?y#z",
                ],
            ),
            (
                "http://h:80/",
                &[
                    "https://h/",
                    "http://h/",
                    "https://h:443/",
                    "http://h:80/",
                    "https://H./x?y#z",
                ],
            ),
            // A non-default port: that port, on either scheme.
            ("https://h:8443/", &["https://h:8443/", "http://h:8443/"]),
            ("http://h:8443/", &["https://h:8443/", "http://h:8443/"]),
            // The other scheme's default port is a non-default port here, and its pin names it:
            // `http://h:443/` pins `h:443`, which covers `https://h/` (the card said port 443).
            (
                "http://h:443/",
                &[
                    "https://h/",
                    "https://h:443/",
                    "http://h:443/",
                    "https://H./x?y#z",
                ],
            ),
            (
                "https://h:80/",
                &["http://h/", "http://h:80/", "https://h:80/"],
            ),
            // Another host: only itself.
            ("https://other/", &["https://other/"]),
            ("https://sub.h/", &["https://sub.h/"]),
            ("https://h.other/", &["https://h.other/"]),
        ];
        for &(asked, covered) in matrix {
            let asked_url = ok(asked);
            for candidate in candidates {
                let expected = covered.contains(&candidate);
                assert_eq!(
                    asked_url.covers(&ok(candidate)),
                    expected,
                    "{asked} covers {candidate}?"
                );
            }
        }
        // The two the plan names, spelled out: asymmetric in both directions.
        assert!(ok("http://h:443/").covers(&ok("https://h/")));
        assert!(!ok("https://h/").covers(&ok("http://h:443/")));
        assert!(ok("https://h:80/").covers(&ok("http://h/")));
        assert!(!ok("http://h/").covers(&ok("https://h:80/")));
    }

    #[test]
    fn covers_is_asked_of_the_url_the_model_asked_for_never_the_previous_hop() {
        // A chain asked for as `http://h:443/` (scope `h:443`): `https://h/` is covered, and from
        // there `http://h/` would be covered too if the loop compared hop to hop, which would
        // walk the chain from port 443 to port 80, a port the card never named.
        let asked = ok("http://h:443/");
        let first_hop = ok("https://h/");
        let second_hop = ok("http://h/");
        assert!(asked.covers(&first_hop));
        assert!(first_hop.covers(&second_hop), "hop to hop would allow it");
        assert!(
            !asked.covers(&second_hop),
            "against the asked URL it is refused"
        );
    }

    #[test]
    fn no_url_covers_another_host() {
        let urls = [
            "https://example.com/",
            "https://www.example.com/",
            "https://example.com.evil.test/",
            "https://evilexample.com/",
            "https://example.org/",
            "http://1.2.3.4/",
            "http://1.2.3.5/",
            "http://[::1]/",
            "http://[::2]/",
        ];
        for (index, first) in urls.iter().enumerate() {
            for (other_index, second) in urls.iter().enumerate() {
                assert_eq!(
                    ok(first).covers(&ok(second)),
                    index == other_index,
                    "{first} covers {second}?"
                );
            }
        }
    }

    // ---- join: RFC 3986 §5.4 -----------------------------------------------------------------

    const RFC_BASE: &str = "http://a/b/c/d;p?q";

    /// RFC 3986 §5.4.1's table with its results as `parse` canonicalizes them: the empty path of
    /// `http://g` is `/`, and a fragment is dropped.
    const RFC_NORMAL: &[(&str, Result<&str, UrlRefusal>)] = &[
        // "g:h" is a different scheme, which `parse` refuses.
        ("g:h", Err(UrlRefusal::Scheme)),
        ("g", Ok("http://a/b/c/g")),
        ("./g", Ok("http://a/b/c/g")),
        ("g/", Ok("http://a/b/c/g/")),
        ("/g", Ok("http://a/g")),
        // RFC: "http://g".
        ("//g", Ok("http://g/")),
        ("?y", Ok("http://a/b/c/d;p?y")),
        ("g?y", Ok("http://a/b/c/g?y")),
        // RFC: "http://a/b/c/d;p?q#s".
        ("#s", Ok("http://a/b/c/d;p?q")),
        ("g#s", Ok("http://a/b/c/g")),
        ("g?y#s", Ok("http://a/b/c/g?y")),
        (";x", Ok("http://a/b/c/;x")),
        ("g;x", Ok("http://a/b/c/g;x")),
        ("g;x?y#s", Ok("http://a/b/c/g;x?y")),
        ("", Ok("http://a/b/c/d;p?q")),
        (".", Ok("http://a/b/c/")),
        ("./", Ok("http://a/b/c/")),
        ("..", Ok("http://a/b/")),
        ("../", Ok("http://a/b/")),
        ("../g", Ok("http://a/b/g")),
        ("../..", Ok("http://a/")),
        ("../../", Ok("http://a/")),
        ("../../g", Ok("http://a/g")),
    ];

    /// RFC 3986 §5.4.2's table.
    const RFC_ABNORMAL: &[(&str, Result<&str, UrlRefusal>)] = &[
        ("../../../g", Ok("http://a/g")),
        ("../../../../g", Ok("http://a/g")),
        ("/./g", Ok("http://a/g")),
        ("/../g", Ok("http://a/g")),
        ("g.", Ok("http://a/b/c/g.")),
        (".g", Ok("http://a/b/c/.g")),
        ("g..", Ok("http://a/b/c/g..")),
        ("..g", Ok("http://a/b/c/..g")),
        ("./../g", Ok("http://a/b/g")),
        ("./g/.", Ok("http://a/b/c/g/")),
        ("g/./h", Ok("http://a/b/c/g/h")),
        ("g/../h", Ok("http://a/b/c/h")),
        ("g;x=1/./y", Ok("http://a/b/c/g;x=1/y")),
        ("g;x=1/../y", Ok("http://a/b/c/y")),
        // Dot segments in a query or a fragment are not dot segments.
        ("g?y/./x", Ok("http://a/b/c/g?y/./x")),
        ("g?y/../x", Ok("http://a/b/c/g?y/../x")),
        ("g#s/./x", Ok("http://a/b/c/g")),
        ("g#s/../x", Ok("http://a/b/c/g")),
        // RFC: "http:g" "for strict parsers". It is not a URL with a host, so it is refused; the
        // backward-compatible reading ("http://a/b/c/g") is the WHATWG one this parser avoids.
        ("http:g", Err(UrlRefusal::NoAuthority)),
    ];

    #[test]
    fn join_resolves_rfc_3986_normal_examples() {
        let base = ok(RFC_BASE);
        assert_eq!(
            base.as_string(),
            RFC_BASE,
            "the base is its own canonical form"
        );
        for &(reference, expected) in RFC_NORMAL {
            assert_eq!(
                base.join(reference).map(|url| url.as_string()),
                expected.map(str::to_string),
                "{reference:?} against {RFC_BASE}"
            );
        }
    }

    #[test]
    fn join_resolves_rfc_3986_abnormal_examples() {
        let base = ok(RFC_BASE);
        for &(reference, expected) in RFC_ABNORMAL {
            assert_eq!(
                base.join(reference).map(|url| url.as_string()),
                expected.map(str::to_string),
                "{reference:?} against {RFC_BASE}"
            );
        }
    }

    #[test]
    fn join_refuses_every_other_scheme_and_a_scheme_without_a_host() {
        let base = ok("https://example.com/a/b");
        // The plan's row, and the schemes a `Location` or an `href` carries.
        for reference in [
            "file:///etc/passwd",
            "file:/etc/passwd",
            "FILE:///etc/passwd",
            "ftp://example.com/",
            "javascript:alert(1)",
            "data:text/html,<script>x</script>",
            "mailto:a@example.com",
            "tel:+15551234",
            "ws://example.com/",
            "about:blank",
            "g:h",
            "x-custom+scheme.v2:rest",
        ] {
            assert_eq!(
                base.join(reference),
                Err(UrlRefusal::Scheme),
                "{reference:?}"
            );
        }
        // `http:` and `https:` with no `//` are refused, whichever scheme the base has.
        for reference in ["http:g", "https:g", "HTTP:/g", "https:", "http:?q"] {
            assert_eq!(
                base.join(reference),
                Err(UrlRefusal::NoAuthority),
                "{reference:?}"
            );
        }
    }

    #[test]
    fn join_validates_its_result_exactly_as_parse_validates_a_model_written_url() {
        let base = ok("https://example.com/a/b");
        for (reference, expected) in [
            ("https://user@evil.test/", UrlRefusal::Credentials),
            ("//user:pw@evil.test/", UrlRefusal::Credentials),
            ("https://evil.test\\@good.test/", UrlRefusal::Credentials),
            ("https://evil.test\\.good.test/", UrlRefusal::Backslash),
            ("//0x7f000001/", UrlRefusal::AmbiguousNumericHost),
            ("https://127.1/", UrlRefusal::AmbiguousNumericHost),
            ("//2130706433/x", UrlRefusal::AmbiguousNumericHost),
            ("https://%65xample.com/", UrlRefusal::PercentInHost),
            ("https://東京.jp/", UrlRefusal::NonAsciiHost),
            ("https://[fe80::1%eth0]/", UrlRefusal::ZoneId),
            ("https://example.com:0/", UrlRefusal::BadPort),
            ("//example.com:99999/", UrlRefusal::BadPort),
            ("https:///x", UrlRefusal::EmptyHost),
            ("///x", UrlRefusal::EmptyHost),
            ("https://a..b/", UrlRefusal::BadLabel),
            ("/a\tb", UrlRefusal::ControlCharacter),
            ("a\nb", UrlRefusal::ControlCharacter),
            ("https://exa\tmple.com/", UrlRefusal::ControlCharacter),
            ("ht\ttps://evil.test/", UrlRefusal::ControlCharacter),
        ] {
            assert_eq!(base.join(reference), Err(expected), "{reference:?}");
        }
        // A hostile `Location` that parses is a URL on its own host, for `covers` to refuse.
        let elsewhere = base.join("//evil.test/x").expect("a scheme-relative URL");
        assert_eq!(elsewhere.as_string(), "https://evil.test/x");
        assert!(!base.covers(&elsewhere));
    }

    #[test]
    fn join_keeps_the_base_scheme_host_and_port_for_a_path_reference() {
        let base = ok("http://Example.COM.:8080/a/b/c?d=e#f");
        for (reference, expected) in [
            ("g", "http://example.com:8080/a/b/g"),
            ("/g", "http://example.com:8080/g"),
            ("?q", "http://example.com:8080/a/b/c?q"),
            ("", "http://example.com:8080/a/b/c?d=e"),
            ("#frag", "http://example.com:8080/a/b/c?d=e"),
            ("../g", "http://example.com:8080/a/g"),
            ("g h", "http://example.com:8080/a/b/g%20h"),
            ("東", "http://example.com:8080/a/b/%E6%9D%B1"),
        ] {
            assert_eq!(
                base.join(reference).unwrap().as_string(),
                expected,
                "{reference:?}"
            );
        }
        let v6 = ok("https://[2606:4700::1111]:8443/a/b");
        assert_eq!(
            v6.join("c").unwrap().as_string(),
            "https://[2606:4700::1111]:8443/a/c"
        );
    }

    #[test]
    fn join_with_an_authority_replaces_the_host_and_the_port_and_keeps_the_base_scheme() {
        let base = ok("https://example.com:8443/a/b");
        for (reference, expected) in [
            // A scheme-relative reference takes the base's scheme and nothing else.
            ("//other.test/x", "https://other.test/x"),
            ("//other.test:81/x", "https://other.test:81/x"),
            ("//other.test", "https://other.test/"),
            ("//other.test?q", "https://other.test/?q"),
            ("//other.test/a/../b", "https://other.test/b"),
            // An absolute reference takes everything from itself, whatever the base is.
            ("http://other.test/x", "http://other.test/x"),
            ("HTTP://Other.TEST:80/x", "http://other.test/x"),
            ("https://other.test/a/./b/../c", "https://other.test/a/c"),
            ("http://[::1]:8080/x", "http://[::1]:8080/x"),
            // An IPv6 authority, with and without a port, takes the base's scheme the same way.
            ("//[::1]/x", "https://[::1]/x"),
            ("//[::1]:8080/x", "https://[::1]:8080/x"),
            (
                "//[2606:4700:0:0:0:0:0:1111]:443/",
                "https://[2606:4700::1111]/",
            ),
        ] {
            assert_eq!(
                base.join(reference).unwrap().as_string(),
                expected,
                "{reference:?}"
            );
        }
    }

    #[test]
    fn join_reads_a_colon_after_a_slash_a_dot_or_a_query_as_path_text_not_a_scheme() {
        // RFC 3986 §4.2: a leading `name:` is a scheme only when `name` is syntactically one
        // (a letter, then letters, digits, `+`, `-` or `.`). Anything else with a colon in it is
        // a path, a query or a fragment, which is how a browser reads them, so none of these can
        // be refused as a foreign scheme or resolved as an absolute URL.
        let base = ok(RFC_BASE);
        for (reference, expected) in [
            ("./a:b", "http://a/b/c/a:b"),
            ("a/b:c", "http://a/b/c/a/b:c"),
            ("/a:b", "http://a/a:b"),
            ("?a:b", "http://a/b/c/d;p?a:b"),
            ("#a:b", "http://a/b/c/d;p?q"),
            ("a b:c", "http://a/b/c/a%20b:c"),
            ("1http://x", "http://a/b/c/1http://x"),
            ("-a:b", "http://a/b/c/-a:b"),
            ("../a:b?c:d#e:f", "http://a/b/a:b?c:d"),
        ] {
            assert_eq!(
                base.join(reference).unwrap().as_string(),
                expected,
                "{reference:?}"
            );
        }
    }

    #[test]
    fn join_encodes_and_drops_fragments_exactly_as_parse_does() {
        let base = ok("https://x.test/a/b?c");
        for (reference, expected) in [
            ("d e", "https://x.test/a/d%20e"),
            ("d\"e<f>g`h", "https://x.test/a/d%22e%3Cf%3Eg%60h"),
            ("?q=東京", "https://x.test/a/b?q=%E6%9D%B1%E4%BA%AC"),
            ("d#frag", "https://x.test/a/d"),
            ("d?e#f?g#h", "https://x.test/a/d?e"),
            ("d%20e%zz", "https://x.test/a/d%20e%zz"),
        ] {
            assert_eq!(
                base.join(reference).unwrap().as_string(),
                expected,
                "{reference:?}"
            );
        }
        // A joined result is a canonical form: parsing it again changes nothing.
        for &(reference, _) in RFC_NORMAL.iter().chain(RFC_ABNORMAL) {
            if let Ok(url) = ok(RFC_BASE).join(reference) {
                assert_eq!(ok(&url.as_string()), url, "{reference:?}");
            }
        }
    }

    #[test]
    fn join_trims_the_reference_and_bounds_its_length() {
        let base = ok(RFC_BASE);
        assert_eq!(
            base.join("  \n g \t").unwrap().as_string(),
            "http://a/b/c/g"
        );
        assert_eq!(base.join("  ").unwrap().as_string(), RFC_BASE);
        // A reference over the limit is refused before any work is done on it, so a 64 KiB
        // `Location` costs nothing; a short one that resolves to a long URL is refused by `parse`.
        let long = "a".repeat(MAX_URL_BYTES + 1);
        assert_eq!(base.join(&long), Err(UrlRefusal::TooLong));
        assert_eq!(base.join(&"../".repeat(2_000)), Err(UrlRefusal::TooLong));
        let fits_alone = "a".repeat(MAX_URL_BYTES - 5);
        assert_eq!(base.join(&fits_alone), Err(UrlRefusal::TooLong));
        let encoded_over = "東".repeat(300);
        assert_eq!(base.join(&encoded_over), Err(UrlRefusal::TooLongEncoded));
    }

    #[test]
    fn join_cannot_leave_the_base_host_through_a_backslash_or_a_run_of_dot_segments() {
        let base = ok("https://good.test/a/b");
        // WHATWG reads each of these as a scheme-relative reference to evil.test. Here none has
        // an authority, so each is a path on the base host: the connection is never made to a
        // host the human did not approve.
        for reference in [
            "/\\evil.test/x",
            "\\\\evil.test\\x",
            "\\/evil.test/x",
            "/\\/evil.test/x",
            ".\\evil.test",
            "..\\..\\evil.test",
        ] {
            let url = base.join(reference).unwrap();
            assert_eq!(url.host_key(), "good.test", "{reference:?}");
            assert_eq!(url.port(), 443, "{reference:?}");
            assert_eq!(url.scheme(), Scheme::Https, "{reference:?}");
        }
        // Dot segments clamp at the root and never reach the authority.
        for reference in [
            "../../../../../evil.test",
            "/../../evil.test",
            "./.././../x",
        ] {
            let url = base.join(reference).unwrap();
            assert_eq!(url.host_key(), "good.test", "{reference:?}");
            assert!(url.request_target().starts_with('/'), "{reference:?}");
        }
        assert_eq!(
            base.join("/../../evil.test").unwrap().as_string(),
            "https://good.test/evil.test"
        );
    }

    // ---- sweeps: properties over every short string of a hostile alphabet ---------------------

    /// Calls `visit` with every string of at most `depth` pieces over `alphabet`, the empty one
    /// included. No random numbers: the same inputs on every run.
    fn sweep(alphabet: &[&str], depth: usize, buffer: &mut String, visit: &mut dyn FnMut(&str)) {
        visit(buffer.as_str());
        if depth == 0 {
            return;
        }
        for piece in alphabet {
            let mark = buffer.len();
            buffer.push_str(piece);
            sweep(alphabet, depth - 1, buffer, visit);
            buffer.truncate(mark);
        }
    }

    /// What must hold of every URL `parse` or `join` returns, whatever it was given.
    fn assert_canonical_invariants(input: &str, url: &FetchUrl) {
        let text = url.as_string();
        assert!(text.is_ascii(), "{input:?} gave non-ASCII {text:?}");
        assert!(
            !text.chars().any(char::is_control),
            "{input:?} gave a control character in {text:?}"
        );
        for forbidden in [' ', '"', '<', '>', '`', '#'] {
            assert!(
                !text.contains(forbidden),
                "{input:?} gave {forbidden:?} in {text:?}"
            );
        }
        assert!(
            text.len() <= MAX_URL_BYTES,
            "{input:?} gave {} bytes",
            text.len()
        );
        assert_eq!(
            parse(&text).as_ref(),
            Ok(url),
            "{input:?}: {text:?} is not a fixed point"
        );
        assert!(url.request_target().starts_with('/'), "{input:?}");
        assert_ne!(url.port(), 0, "{input:?}");
        // The authority of the canonical form is exactly the host key, plus the port when it is
        // not the default: what a pin, a `CONNECT` line and `http::Uri` will each read. The
        // defaults are written out here rather than asked of the code under test.
        let default_port = match url.scheme() {
            Scheme::Http => 80,
            Scheme::Https => 443,
        };
        let after_scheme = text.split_once("://").expect("a scheme").1;
        let authority = after_scheme.split('/').next().unwrap();
        let expected = if url.port() == default_port {
            url.host_key()
        } else {
            format!("{}:{}", url.host_key(), url.port())
        };
        assert_eq!(authority, expected, "{input:?}");
        match url.host() {
            Host::Name(name) => {
                assert!(name.len() <= MAX_HOST_BYTES, "{input:?}");
                assert_eq!(name, &name.to_ascii_lowercase(), "{input:?}");
                assert!(!name.is_empty() && !name.ends_with('.'), "{input:?}");
                for label in name.split('.') {
                    assert!(
                        (1..=MAX_LABEL_BYTES).contains(&label.len())
                            && label.bytes().all(|b| b.is_ascii_lowercase()
                                || b.is_ascii_digit()
                                || b == b'-'
                                || b == b'_')
                            && !label.starts_with('-')
                            && !label.ends_with('-'),
                        "{input:?} gave the label {label:?}"
                    );
                }
                // The last label is never numeric, so no resolver can read a name as an address.
                let last = name.rsplit('.').next().unwrap();
                let numeric = last.bytes().all(|b| b.is_ascii_digit())
                    || (last.starts_with("0x") && last[2..].bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(!numeric, "{input:?} gave the name {name:?}");
            }
            Host::V4(address) => {
                assert_eq!(url.host_key(), address.to_string(), "{input:?}");
            }
            Host::V6(address) => {
                assert_eq!(url.host_key(), format!("[{address}]"), "{input:?}");
            }
        }
    }

    #[test]
    fn authority_sweep_accepts_only_canonical_hosts_read_from_the_text_and_never_panics() {
        let alphabet = ["a", "0", "x", ".", ":", "@", "\\", "[", "]", "%", "-", "/"];
        let mut accepted = 0usize;
        let mut buffer = String::new();
        sweep(&alphabet, 5, &mut buffer, &mut |tail| {
            let input = format!("http://{tail}");
            let Ok(url) = parse(&input) else { return };
            accepted += 1;
            assert_canonical_invariants(&input, &url);

            // The authority as RFC 3986 reads it. Nothing accepted can have an `@`, a `\`, a `%`
            // or a non-ASCII character in it, whatever WHATWG would have made of them.
            let authority = &tail[..tail.find(['/', '?', '#']).unwrap_or(tail.len())];
            assert!(
                !authority.contains(['@', '\\', '%']) && authority.is_ascii(),
                "{input:?} was accepted with the authority {authority:?}"
            );
            // The host the parser reports is the host the text spells, normalized and nothing
            // more: it is not invented from a neighbouring part.
            if let Some(inside) = authority.strip_prefix('[') {
                assert!(matches!(url.host(), Host::V6(_)), "{input:?}");
                assert!(inside.contains(']'), "{input:?}");
            } else {
                let (host_text, port_text) = match authority.split_once(':') {
                    Some((host, port)) => (host, Some(port)),
                    None => (authority, None),
                };
                let spelled = host_text
                    .strip_suffix('.')
                    .unwrap_or(host_text)
                    .to_ascii_lowercase();
                assert_eq!(url.host_key(), spelled, "{input:?}");
                match port_text {
                    None => assert_eq!(url.port(), 80, "{input:?}"),
                    Some(port) => {
                        assert!(
                            !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()),
                            "{input:?}"
                        );
                        assert_eq!(
                            port.parse::<u32>().ok(),
                            Some(u32::from(url.port())),
                            "{input:?}"
                        );
                    }
                }
            }
        });
        // Not vacuous: plenty of the inputs are valid hosts.
        assert!(accepted > 2_000, "only {accepted} inputs were accepted");
    }

    #[test]
    fn tail_sweep_nothing_after_the_authority_changes_the_host_and_only_controls_refuse() {
        let alphabet = [
            "/", "?", "#", " ", "\"", "<", ">", "`", "%", "東", "a", "\\", "@", ":", ".", "\t",
        ];
        let mut accepted = 0usize;
        let mut buffer = String::new();
        sweep(&alphabet, 4, &mut buffer, &mut |tail| {
            let input = format!("https://h.test/{tail}");
            match parse(&input) {
                Err(reason) => {
                    // After a valid authority the only thing that can be refused is a control
                    // character (a tab here); the length limits are far away.
                    assert_eq!(reason, UrlRefusal::ControlCharacter, "{input:?}");
                    assert!(tail.contains('\t'), "{input:?}");
                }
                Ok(url) => {
                    accepted += 1;
                    assert_canonical_invariants(&input, &url);
                    assert_eq!(url.host_key(), "h.test", "{input:?}");
                    assert_eq!(url.port(), 443, "{input:?}");
                    assert_eq!(url.scheme(), Scheme::Https, "{input:?}");
                    assert!(url.as_string().starts_with("https://h.test/"), "{input:?}");
                    // The fragment's content decides nothing: empty it (keeping its `#`, which also
                    // keeps a space before it from becoming trailing whitespace) and the URL is
                    // the same.
                    let emptied = tail
                        .find('#')
                        .and_then(|hash| parse(&format!("https://h.test/{}#", &tail[..hash])).ok());
                    if let Some(emptied) = emptied {
                        assert_eq!(url, emptied, "{input:?}");
                    }
                }
            }
        });
        assert!(accepted > 10_000, "only {accepted} inputs were accepted");
    }

    #[test]
    fn path_reference_sweep_join_never_leaves_the_base_host_without_a_leading_double_slash() {
        let base = ok(RFC_BASE);
        let alphabet = ["a", ".", "/", "?", "#", "%", " "];
        let mut checked = 0usize;
        let mut buffer = String::new();
        sweep(&alphabet, 5, &mut buffer, &mut |reference| {
            let introduces_an_authority = reference.trim().starts_with("//");
            match base.join(reference) {
                Err(reason) => {
                    // Without a leading `//` there is no authority to refuse and no scheme: a
                    // path reference always resolves.
                    assert!(
                        introduces_an_authority,
                        "{reference:?} was refused as {reason:?}"
                    );
                }
                Ok(url) => {
                    checked += 1;
                    assert_canonical_invariants(reference, &url);
                    if !introduces_an_authority {
                        assert_eq!(url.host(), base.host(), "{reference:?}");
                        assert_eq!(url.port(), base.port(), "{reference:?}");
                        assert_eq!(url.scheme(), base.scheme(), "{reference:?}");
                    }
                }
            }
        });
        assert!(checked > 10_000, "only {checked} references resolved");
    }
}
