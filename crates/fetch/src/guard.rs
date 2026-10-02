//! The destination classifier (webfetch.md §5.3, §5.4, §5.9): the refused IPv4 and IPv6 ranges as
//! tables with their "through a proxy" reach column (`classify`), and the name rules
//! (`classify_name`). Pure. It is the only classifier in the workspace (Global Constraint 16):
//! the policy never classifies, and the proxied check of §5.8 calls `classify` and reads its
//! `reach`; it adds no classifier.
//!
//! **The tables are the spec's, row for row and in the spec's order**, so the two can be compared
//! line by line: `IPV4_TABLE` is §5.3; `EMBEDDED_TABLE` and `IPV6_TABLE` are §5.4's two tables,
//! followed by its default-deny, `GLOBAL_UNICAST`; `NAME_RULES` is §5.9's. A row is the CIDR text
//! the spec prints, a human name and the "Through a proxy" column; the comment above it carries
//! the spec's "What it is" and "Source" cells. The text is read at compile time into a `u32` or
//! `u128` network address and prefix mask (`parse_v4`, `parse_v6`), so no standard-library
//! predicate decides anything, every range is visible, a malformed row is a build error, and the
//! range a refusal prints is the range that matched.
//!
//! **The first matching row decides, so the order is part of the specification.** Each cloud
//! metadata endpoint has a named row ahead of the range that holds it, so a refusal reads "a
//! cloud metadata endpoint" and not "a link-local address". An address that carries an IPv4
//! address inside it is judged by that IPv4 address against §5.3 and takes its reach; and every
//! IPv6 address outside `2000::/3` that no row names is refused by default.
//!
//! The module is private, so there is no `lib.rs` line. Its callers are `resolve.rs` (`classify`
//! on every address a direct hop resolves to, and `reach` on a proxied hop's local answers) and
//! `fetch.rs` (`classify_name` on every name before any lookup, on both routes, and `classify`
//! on an IP-literal target).

use std::net::IpAddr;
use std::ops::BitAnd;

use Matcher::{AtOrUnder, Exactly};
use Reach::{Local, NotLocal};

// ---- the public surface -----------------------------------------------------------------------

/// What the guard says about one address (webfetch.md §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// No table refuses it: a public address, which a direct hop may connect to.
    Public,
    /// A row refused it. `range` is the CIDR text (`"127.0.0.0/8"`), `what` the human name ("a
    /// loopback address", "a cloud metadata endpoint"), `reach` the row's "Through a proxy"
    /// column (§5.3).
    Refused {
        /// The CIDR text of the row that refused the address, as the spec's table prints it.
        range: &'static str,
        /// What the range is, written to follow "resolves to 127.0.0.1, ": "a loopback address".
        what: &'static str,
        /// The row's "Through a proxy" column.
        reach: Reach,
    },
}

/// Whether a proxy on this machine or its network could connect to the class (webfetch.md
/// §5.8). Read only on a proxied hop; a direct hop refuses every `Refused`, whatever its reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The spec's "refused" in the "Through a proxy" column: a class a proxy here could connect
    /// to — loopback, unspecified, private, CGNAT, link-local and the metadata endpoints,
    /// `192.0.0.0/24`, the benchmarking range (the fake-IP pool, since coordinator ruling R5),
    /// unique-local, site-local and local-use NAT64.
    Local,
    /// The spec's "ignored": a class no proxy will connect to on anyone's behalf —
    /// documentation, multicast, reserved, broadcast, Teredo, `192.88.99.0/24`, discard-only,
    /// SRv6 and the unallocated remainder of IPv6.
    NotLocal,
}

/// The only address check in the workspace (Global Constraint 16). Pure.
///
/// An IPv6 address that carries an IPv4 address inside it (mapped, compatible, translated, NAT64,
/// 6to4) is judged by that IPv4 address, so `::ffff:127.0.0.1` is loopback and
/// `64:ff9b::5db8:d822` is public, and it takes that IPv4 row's reach (webfetch.md §5.4).
#[must_use]
pub fn classify(ip: IpAddr) -> Verdict {
    match ip {
        IpAddr::V4(v4) => classify_v4(u32::from(v4)),
        IpAddr::V6(v6) => classify_v6(u128::from(v6)),
    }
}

/// The only name check (webfetch.md §5.9, coordinator ruling R3, 2026-10-02): `Some(what)` —
/// "a cloud metadata name", "a loopback name", "a local-network name", "a single-label name" —
/// for a name every hop must refuse before any lookup, on both routes. `name` is
/// `Host::Name`'s normalized form (Task 2); an IP literal never reaches it. Pure.
///
/// The rules are checked in §5.9's order, and the first that matches decides. The parser has
/// already lowercased the name and dropped its trailing dot; this function does not depend on
/// that, so a caller that skipped it fails closed (`LOCALHOST` and `intranet.` are refused),
/// never open.
#[must_use]
pub fn classify_name(name: &str) -> Option<&'static str> {
    let name = name.trim_end_matches('.');
    NAME_RULES
        .iter()
        .find(|rule| rule.matchers.iter().any(|matcher| matcher.matches(name)))
        .map(|rule| rule.what)
        .or_else(|| (!name.contains('.')).then_some(SINGLE_LABEL))
}

// ---- classification ---------------------------------------------------------------------------

/// §5.3: the first row of `IPV4_TABLE` that holds the address refuses it.
fn classify_v4(bits: u32) -> Verdict {
    IPV4_TABLE
        .iter()
        .find(|row| row.contains(bits))
        .map_or(Verdict::Public, Row::verdict)
}

/// §5.4: the embedded-IPv4 table first, then the IPv6 table, then the default-deny.
fn classify_v6(bits: u128) -> Verdict {
    if let Some(row) = EMBEDDED_TABLE
        .iter()
        .find(|row| bits & row.mask == row.net && !row.except.contains(&bits))
    {
        return match row.treatment {
            Treatment::Embedded { skip } => classify_v4(embedded_v4(bits, skip)),
            Treatment::Outright { what, reach } => Verdict::Refused {
                range: row.range,
                what,
                reach,
            },
        };
    }
    if let Some(row) = IPV6_TABLE.iter().find(|row| row.contains(bits)) {
        return row.verdict();
    }
    if GLOBAL_UNICAST.contains(bits) {
        Verdict::Public
    } else {
        GLOBAL_UNICAST.verdict()
    }
}

/// The IPv4 address an IPv6 address carries: the 32 bits that follow its first `skip` bits.
fn embedded_v4(bits: u128, skip: u32) -> u32 {
    ((bits << skip) >> 96) as u32
}

// ---- the rows ---------------------------------------------------------------------------------

/// One refused range: the spec's CIDR text read into a network address and a prefix mask, its
/// human name and its reach. `A` is `u32` for IPv4 and `u128` for IPv6.
struct Row<A> {
    /// The network address: the range's first address.
    net: A,
    /// The prefix mask: the top `len` bits set, for a range written `net/len`.
    mask: A,
    /// The CIDR text, exactly as the spec prints it.
    range: &'static str,
    /// What the range is, for the refusal message.
    what: &'static str,
    /// The row's "Through a proxy" column.
    reach: Reach,
}

impl<A: Copy + BitAnd<Output = A> + PartialEq> Row<A> {
    /// Whether the range holds `bits`: the top `len` bits agree with the network address.
    fn contains(&self, bits: A) -> bool {
        bits & self.mask == self.net
    }
}

impl<A> Row<A> {
    /// The refusal this row gives.
    fn verdict(&self) -> Verdict {
        Verdict::Refused {
            range: self.range,
            what: self.what,
            reach: self.reach,
        }
    }
}

/// A row of `IPV4_TABLE`: the CIDR text, what it is, its reach.
const fn row4(range: &'static str, what: &'static str, reach: Reach) -> Row<u32> {
    let (net, mask) = parse_v4(range);
    Row {
        net,
        mask,
        range,
        what,
        reach,
    }
}

/// A row of `IPV6_TABLE` or the default-deny: the CIDR text, what it is, its reach.
const fn row6(range: &'static str, what: &'static str, reach: Reach) -> Row<u128> {
    let (net, mask) = parse_v6(range);
    Row {
        net,
        mask,
        range,
        what,
        reach,
    }
}

/// What §5.4's first table does with a prefix.
#[derive(Clone, Copy)]
enum Treatment {
    /// "Classify the embedded IPv4": the IPv4 address is the 32 bits that follow the first `skip`
    /// bits of the IPv6 address, and it is judged against §5.3.
    Embedded { skip: u32 },
    /// "Refused outright": the form carries an address, if any, that cannot be trusted.
    Outright { what: &'static str, reach: Reach },
}

/// A row of §5.4's first table, the forms of an IPv6 address that carry an IPv4 address.
struct EmbeddedRow {
    /// The network address and prefix mask, read from `range` like a `Row`'s.
    net: u128,
    mask: u128,
    /// The CIDR text, exactly as the spec prints it.
    range: &'static str,
    /// Addresses inside the prefix that the row does not govern: `::` and `::1`, which §5.4's
    /// second table judges, for the IPv4-compatible `::/96`.
    except: &'static [u128],
    /// What the row does with the addresses it governs.
    treatment: Treatment,
}

/// A row whose addresses are judged by the IPv4 address in them, `skip` bits in.
const fn embedded(range: &'static str, skip: u32, except: &'static [u128]) -> EmbeddedRow {
    let (net, mask) = parse_v6(range);
    EmbeddedRow {
        net,
        mask,
        range,
        except,
        treatment: Treatment::Embedded { skip },
    }
}

/// A row whose addresses are refused outright, with this name and reach.
const fn outright(range: &'static str, what: &'static str, reach: Reach) -> EmbeddedRow {
    let (net, mask) = parse_v6(range);
    EmbeddedRow {
        net,
        mask,
        range,
        except: &[],
        treatment: Treatment::Outright { what, reach },
    }
}

/// The IPv4 address is the last 32 bits of the IPv6 address: it follows the first 96.
const IN_THE_LAST_32_BITS: u32 = 96;

/// The IPv4 address is bits 16-47 of the IPv6 address (6to4, RFC 3056).
const IN_BITS_16_TO_47: u32 = 16;

// ---- §5.3: the refused IPv4 ranges ------------------------------------------------------------

/// webfetch.md §5.3, row for row in the spec's order: codex's list
/// (`network-proxy/src/policy.rs:52-70`) plus `192.88.99.0/24`. A row is `(range, what, reach)`,
/// and the comment above it carries the spec's "What it is" and "Source" cells. The spec's
/// "Through a proxy" column is the reach: "refused" is `Local`, "ignored" is `NotLocal`.
///
/// `169.254.169.254` is a named row ahead of the link-local range that holds it, so a refusal
/// reads "a cloud metadata endpoint" and not "a link-local address" (§5.4's closing note).
#[rustfmt::skip]
static IPV4_TABLE: &[Row<u32>] = &[
    // "This network", including `0.0.0.0`, which reaches loopback on Linux and macOS.
    // Source: RFC 1122; codex policy.rs:62.
    row4("0.0.0.0/8",          "a this-network address",              Local),
    // Private. Source: RFC 1918.
    row4("10.0.0.0/8",         "a private address",                   Local),
    // CGNAT shared space, including Alibaba Cloud's metadata `100.100.100.200`.
    // Source: RFC 6598.
    row4("100.64.0.0/10",      "a carrier-grade NAT address",         Local),
    // Loopback: the daemon and Ollama (§5.1). Source: RFC 1122.
    row4("127.0.0.0/8",        "a loopback address",                  Local),
    // Cloud metadata, named ahead of its range. Source: hermes tools/url_safety.py:166-195.
    row4("169.254.169.254/32", "a cloud metadata endpoint",           Local),
    // Link-local, including ECS task metadata `169.254.170.2`. Source: RFC 3927; hermes.
    row4("169.254.0.0/16",     "a link-local address",                Local),
    // Private. Source: RFC 1918.
    row4("172.16.0.0/12",      "a private address",                   Local),
    // IETF protocol assignments, including Oracle Cloud's metadata `192.0.0.192`.
    // Source: RFC 6890; codex.
    row4("192.0.0.0/24",       "an IETF protocol-assignment address", Local),
    // Documentation (TEST-NET-1). Source: RFC 5737.
    row4("192.0.2.0/24",       "a documentation address",             NotLocal),
    // 6to4 relay anycast, deprecated. Source: RFC 7526.
    row4("192.88.99.0/24",     "a 6to4 relay anycast address",        NotLocal),
    // Private. Source: RFC 1918.
    row4("192.168.0.0/16",     "a private address",                   Local),
    // Benchmarking, and the pool fake-IP DNS hands out for every name (Clash, sing-box, Surge);
    // on the maintainer's Mac also `198.18.0.1`, a local interface (§5.7). `Local` since
    // coordinator ruling R5, 2026-10-02: it was `NotLocal`, and a proxied hop ignored it.
    // Source: RFC 2544; codex; openclaw src/infra/net/ssrf.ts:52-60; hermes
    // tools/url_safety.py:197-202.
    row4("198.18.0.0/15",      "a benchmarking address",              Local),
    // Documentation (TEST-NET-2). Source: RFC 5737.
    row4("198.51.100.0/24",    "a documentation address",             NotLocal),
    // Documentation (TEST-NET-3). Source: RFC 5737.
    row4("203.0.113.0/24",     "a documentation address",             NotLocal),
    // Multicast. Source: RFC 5771.
    row4("224.0.0.0/4",        "a multicast address",                 NotLocal),
    // Reserved, including the limited broadcast `255.255.255.255`. Source: RFC 1112; RFC 919.
    row4("240.0.0.0/4",        "a reserved address",                  NotLocal),
];

// ---- §5.4: the IPv6 ranges, and the IPv4 forms hidden inside IPv6 -----------------------------

/// webfetch.md §5.4's first table, row for row in the spec's order: "an address that carries an
/// IPv4 address inside it is judged by that IPv4 address, against §5.3's table" and takes its
/// reach ("as the embedded IPv4"), then the two forms refused outright, each with its own reach.
/// A row is `embedded(range, where the IPv4 sits, addresses it does not govern)` or
/// `outright(range, what, reach)`; the comment above it carries the spec's "Form" and "Source"
/// cells. Checked before `IPV6_TABLE`, so Teredo, `2001::/32`, is read before the `2001::/23`
/// that holds it.
#[rustfmt::skip]
static EMBEDDED_TABLE: &[EmbeddedRow] = &[
    // IPv4-mapped. Source: RFC 4291.
    embedded("::ffff:0:0/96",   IN_THE_LAST_32_BITS, &[]),
    // IPv4-compatible, deprecated: every address but `::` and `::1`, which §5.4's second table
    // judges. Source: RFC 4291.
    embedded("::/96",           IN_THE_LAST_32_BITS, &[0, 1]),
    // IPv4-translated (SIIT). Source: RFC 2765.
    embedded("::ffff:0:0:0/96", IN_THE_LAST_32_BITS, &[]),
    // NAT64 well-known prefix, so a NAT64 network still reaches public IPv4 hosts.
    // Source: RFC 6052.
    embedded("64:ff9b::/96",    IN_THE_LAST_32_BITS, &[]),
    // 6to4: bits 16-47 are the IPv4 address. Source: RFC 3056; deepagents' unwrap.
    embedded("2002::/16",       IN_BITS_16_TO_47,    &[]),
    // Local-use NAT64, refused outright: it translates on the local network. Source: RFC 8215.
    outright("64:ff9b:1::/48",  "a local-use NAT64 address",           Local),
    // Teredo, refused outright: the embedded address is obfuscated. Through a proxy it is
    // ignored: the poisoned `2001::1` answer of §5.8 lives here. Source: RFC 4380.
    outright("2001::/32",       "a Teredo address",                    NotLocal),
];

/// webfetch.md §5.4's second table, row for row in the spec's order: the special blocks; the
/// default-deny follows it. The spec's rows that name two ranges (`::/128` and `::1/128`,
/// `fe80::/10` and `fec0::/10`, `2001:db8::/32` and `3fff::/20`) are two lines here, in the
/// spec's order. `fd00:ec2::254`, AWS's IPv6 metadata endpoint, is a named row ahead of the
/// unique-local range that holds it, as `169.254.169.254` is in `IPV4_TABLE`.
#[rustfmt::skip]
static IPV6_TABLE: &[Row<u128>] = &[
    // Unspecified. Source: RFC 4291.
    row6("::/128",             "an unspecified address",              Local),
    // Loopback. Source: RFC 4291.
    row6("::1/128",            "a loopback address",                  Local),
    // Link-local. Source: RFC 4291.
    row6("fe80::/10",          "a link-local address",                Local),
    // Site-local, deprecated. Source: RFC 3879.
    row6("fec0::/10",          "a site-local address",                Local),
    // Cloud metadata, named ahead of its range: AWS's IPv6 endpoint.
    // Source: hermes tools/url_safety.py:166-195.
    row6("fd00:ec2::254/128",  "a cloud metadata endpoint",           Local),
    // Unique-local, including AWS metadata `fd00:ec2::254`. A fake-IP stack that also answers in
    // IPv6 uses this block, so every proxied fetch behind one is refused (§14 Q13).
    // Source: RFC 4193; hermes.
    row6("fc00::/7",           "a unique-local address",              Local),
    // Multicast. Source: RFC 4291.
    row6("ff00::/8",           "a multicast address",                 NotLocal),
    // Discard-only. Source: RFC 6666.
    row6("100::/64",           "a discard-only address",              NotLocal),
    // IETF protocol assignments: Teredo (read earlier, from `EMBEDDED_TABLE`), benchmarking
    // `2001:2::/48`, ORCHIDv2. Source: RFC 2928.
    row6("2001::/23",          "an IETF protocol-assignment address", NotLocal),
    // Documentation. Source: RFC 3849.
    row6("2001:db8::/32",      "a documentation address",             NotLocal),
    // Documentation. Source: RFC 9637.
    row6("3fff::/20",          "a documentation address",             NotLocal),
    // SRv6 segment identifiers. Source: RFC 9602.
    row6("5f00::/16",          "an SRv6 segment identifier",          NotLocal),
];

/// §5.4's default-deny, read backwards: "every other IPv6 address is refused unless it is global
/// unicast (`2000::/3`) and outside these special blocks". An address in this range that no
/// table row names is public; every address outside it is refused with this row's `what` and
/// `reach`. The default is what makes the tables safe against a block nobody listed. Through a
/// proxy the remainder is ignored (`NotLocal`): it is unallocated, so no proxy will connect
/// there on anyone's behalf.
static GLOBAL_UNICAST: Row<u128> = row6("2000::/3", "an address outside global unicast", NotLocal);

// ---- reading a row's CIDR text, at compile time -----------------------------------------------

/// Reads `a.b.c.d/len` into `(network address, prefix mask)`. Called only from the table
/// constructors, in `static` initializers, so a row that is not an IPv4 network written with its
/// host bits clear is a build error, not a runtime one.
const fn parse_v4(text: &str) -> (u32, u32) {
    let bytes = text.as_bytes();
    let mut net: u32 = 0;
    let mut at = 0;
    let mut octet = 0;
    while octet < 4 {
        let (value, end) = digits(bytes, at);
        assert!(value <= 255, "an IPv4 octet is at most 255");
        net = (net << 8) | value;
        at = end;
        octet += 1;
        if octet < 4 {
            assert!(
                at < bytes.len() && bytes[at] == b'.',
                "an IPv4 network has four dotted octets"
            );
            at += 1;
        }
    }
    assert!(
        at < bytes.len() && bytes[at] == b'/',
        "a row is a network, a slash and a prefix length"
    );
    let (len, end) = digits(bytes, at + 1);
    assert!(
        end == bytes.len() && len <= 32,
        "an IPv4 prefix length is 0 to 32, and ends the row"
    );
    let mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
    assert!(
        net & !mask == 0,
        "a row's network has no bits set past its prefix"
    );
    (net, mask)
}

/// Reads `groups/len` into `(network address, prefix mask)`, with at most one `::`. Same contract
/// as `parse_v4`. It reads the spec's spellings (`::ffff:0:0/96`, `64:ff9b:1::/48`,
/// `fd00:ec2::254/128`), not the dotted-quad tail form.
const fn parse_v6(text: &str) -> (u128, u128) {
    let bytes = text.as_bytes();
    let mut before = [0u16; 8]; // the groups before `::` (all of them, when there is no `::`)
    let mut after = [0u16; 8]; // the groups after `::`
    let mut before_len = 0;
    let mut after_len = 0;
    let mut gap = false; // a `::` has been read
    let mut at = 0;
    if bytes.len() >= 2 && bytes[0] == b':' && bytes[1] == b':' {
        gap = true;
        at = 2;
    }
    while at < bytes.len() && bytes[at] != b'/' {
        let (group, end) = hex_group(bytes, at);
        if gap {
            after[after_len] = group;
            after_len += 1;
        } else {
            before[before_len] = group;
            before_len += 1;
        }
        at = end;
        if at < bytes.len() && bytes[at] == b':' {
            if at + 1 < bytes.len() && bytes[at + 1] == b':' {
                assert!(!gap, "an IPv6 network has at most one `::`");
                gap = true;
                at += 2;
            } else {
                at += 1;
                assert!(
                    at < bytes.len() && bytes[at] != b'/',
                    "a `:` is followed by a group"
                );
            }
        }
    }
    assert!(
        at < bytes.len() && bytes[at] == b'/',
        "a row is a network, a slash and a prefix length"
    );
    let (len, end) = digits(bytes, at + 1);
    assert!(
        end == bytes.len() && len <= 128,
        "an IPv6 prefix length is 0 to 128, and ends the row"
    );
    let mut groups = [0u16; 8];
    if gap {
        assert!(
            before_len + after_len <= 7,
            "`::` stands for at least one group"
        );
        let mut i = 0;
        while i < before_len {
            groups[i] = before[i];
            i += 1;
        }
        let mut i = 0;
        while i < after_len {
            groups[8 - after_len + i] = after[i];
            i += 1;
        }
    } else {
        assert!(
            before_len == 8,
            "an IPv6 network without `::` has eight groups"
        );
        groups = before;
    }
    let mut net: u128 = 0;
    let mut i = 0;
    while i < 8 {
        net = (net << 16) | groups[i] as u128;
        i += 1;
    }
    let mask = if len == 0 {
        0
    } else {
        u128::MAX << (128 - len)
    };
    assert!(
        net & !mask == 0,
        "a row's network has no bits set past its prefix"
    );
    (net, mask)
}

/// The decimal number that starts at `at`, and the index just past it.
const fn digits(bytes: &[u8], at: usize) -> (u32, usize) {
    let mut end = at;
    let mut value: u32 = 0;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        value = value * 10 + (bytes[end] - b'0') as u32;
        end += 1;
    }
    assert!(end > at, "a number was expected");
    (value, end)
}

/// The IPv6 group (one to four hex digits) that starts at `at`, and the index just past it.
const fn hex_group(bytes: &[u8], at: usize) -> (u16, usize) {
    let mut end = at;
    let mut value: u16 = 0;
    while end < bytes.len() && bytes[end].is_ascii_hexdigit() {
        let digit = match bytes[end] {
            b'0'..=b'9' => bytes[end] - b'0',
            b'a'..=b'f' => bytes[end] - b'a' + 10,
            _ => bytes[end] - b'A' + 10,
        };
        value = (value << 4) | digit as u16;
        end += 1;
    }
    assert!(
        end > at && end - at <= 4,
        "an IPv6 group is one to four hex digits"
    );
    (value, end)
}

// ---- §5.9: the name rules ---------------------------------------------------------------------

/// How one entry of a §5.9 rule compares with a name.
#[derive(Clone, Copy)]
enum Matcher {
    /// This name and no other.
    Exactly(&'static str),
    /// This name itself, or any name under it: `x.<suffix>`, matched at a label boundary, so
    /// `a.notlocal` is not under `local`.
    AtOrUnder(&'static str),
}

impl Matcher {
    /// Whether `name` matches, comparing ASCII case-insensitively and by bytes, so that no
    /// slice can split a character.
    fn matches(self, name: &str) -> bool {
        let name = name.as_bytes();
        match self {
            Matcher::Exactly(exact) => name.eq_ignore_ascii_case(exact.as_bytes()),
            Matcher::AtOrUnder(suffix) => {
                let suffix = suffix.as_bytes();
                name.eq_ignore_ascii_case(suffix)
                    || (name.len() > suffix.len()
                        && name[name.len() - suffix.len() - 1] == b'.'
                        && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix))
            }
        }
    }
}

/// One row of §5.9's table: the names it matches and the `what` of its refusal.
struct NameRule {
    what: &'static str,
    matchers: &'static [Matcher],
}

/// webfetch.md §5.9's table, in its order: the first rule that matches decides. §5.9's fourth
/// rule, any other name with no dot, is `SINGLE_LABEL`.
#[rustfmt::skip]
static NAME_RULES: &[NameRule] = &[
    // Cloud metadata. Sources: hermes tools/url_safety.py:163-169; openclaw
    // src/infra/net/ssrf.ts:217.
    NameRule {
        what: "a cloud metadata name",
        matchers: &[Exactly("metadata.google.internal"), Exactly("metadata.goog")],
    },
    // Loopback: `localhost`, every name under `.localhost`, and `localhost.localdomain`, which
    // sits under `.localdomain` below and is read as loopback first. Sources: RFC 6761 §6.3;
    // openclaw ssrf.ts:214-218, :351.
    NameRule {
        what: "a loopback name",
        matchers: &[AtOrUnder("localhost"), Exactly("localhost.localdomain")],
    },
    // Local suffixes: the name itself or any name under it. Sources: `.local`, multicast DNS,
    // RFC 6762, openclaw ssrf.ts:352; `.lan` and `.internal`, RFC 6762 Appendix G's private
    // namespaces, `.internal` also openclaw ssrf.ts:353; `.home.arpa`, RFC 8375; `.localdomain`,
    // the `/etc/hosts` convention behind openclaw's `localhost.localdomain` (ssrf.ts:216).
    NameRule {
        what: "a local-network name",
        matchers: &[
            AtOrUnder("local"),
            AtOrUnder("lan"),
            AtOrUnder("internal"),
            AtOrUnder("home.arpa"),
            AtOrUnder("localdomain"),
        ],
    },
];

/// §5.9's last rule: any other name with no dot (`intranet`, `router`, `nas`). Source: coordinator
/// ruling R3. A dotless name is answered by the search list, the hosts file or link-local
/// multicast name resolution, never as a public name; ICANN's SSAC advises against dotless
/// domains for that reason (SAC053).
const SINGLE_LABEL: &str = "a single-label name";

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    // ---- helpers ------------------------------------------------------------------------------

    /// A test address, from its text.
    fn ip(text: &str) -> IpAddr {
        text.parse()
            .unwrap_or_else(|err| panic!("{text:?} is not an address: {err}"))
    }

    /// `classify`, on an address given as text.
    fn verdict(text: &str) -> Verdict {
        classify(ip(text))
    }

    /// The refusal a row is expected to give.
    fn refused(range: &'static str, what: &'static str, reach: Reach) -> Verdict {
        Verdict::Refused { range, what, reach }
    }

    /// The first and last address of a row: both refused with the row's own verdict.
    fn assert_ends(first: &str, last: &str, want: Verdict) {
        assert_eq!(verdict(first), want, "the first address, {first}");
        assert_eq!(verdict(last), want, "the last address, {last}");
    }

    /// An address just outside a row, where outside is public: admitted.
    fn assert_public(text: &str) {
        assert_eq!(
            verdict(text),
            Verdict::Public,
            "{text} is outside every refused range"
        );
    }

    /// An address just outside a row, where outside is another refused row: that row refuses it.
    fn assert_refused_by(text: &str, range: &str) {
        match verdict(text) {
            Verdict::Refused { range: got, .. } => assert_eq!(got, range, "{text}"),
            Verdict::Public => panic!("{text} should be refused by {range}, but it is public"),
        }
    }

    /// An address refused by `range`, with this reach.
    fn assert_reach(text: &str, range: &str, want: Reach) {
        match verdict(text) {
            Verdict::Refused {
                range: got, reach, ..
            } => {
                assert_eq!(got, range, "{text}: the row that refused it");
                assert_eq!(reach, want, "{text} ({range}): its reach");
            }
            Verdict::Public => panic!("{text} should be refused by {range}, but it is public"),
        }
    }

    // ---- §5.3: the refused IPv4 ranges, one test per row, in the spec's order -----------------
    //
    // Each test pins the row's own verdict (range text, human name, reach) at its first and last
    // address, and the address just outside each end: public wherever outside is public, and the
    // neighbouring row where it is not.

    /// §5.3 `0.0.0.0/8`: "This network", including `0.0.0.0`. Through a proxy: refused.
    #[test]
    fn ipv4_row_0_0_0_0_8_this_network_refused_local() {
        let want = refused("0.0.0.0/8", "a this-network address", Local);
        assert_ends("0.0.0.0", "0.255.255.255", want);
        assert_public("1.0.0.0"); // nothing lies below 0.0.0.0
    }

    /// §5.3 `10.0.0.0/8`: private (RFC 1918). Through a proxy: refused.
    #[test]
    fn ipv4_row_10_0_0_0_8_private_refused_local() {
        let want = refused("10.0.0.0/8", "a private address", Local);
        assert_ends("10.0.0.0", "10.255.255.255", want);
        assert_public("9.255.255.255");
        assert_public("11.0.0.0");
    }

    /// §5.3 `100.64.0.0/10`: CGNAT shared space, including Alibaba Cloud's metadata. Through a
    /// proxy: refused.
    #[test]
    fn ipv4_row_100_64_0_0_10_cgnat_refused_local() {
        let want = refused("100.64.0.0/10", "a carrier-grade NAT address", Local);
        assert_ends("100.64.0.0", "100.127.255.255", want);
        assert_public("100.63.255.255");
        assert_public("100.128.0.0");
    }

    /// §5.3 `127.0.0.0/8`: loopback, the daemon and Ollama (§5.1). Through a proxy: refused.
    #[test]
    fn ipv4_row_127_0_0_0_8_loopback_refused_local() {
        let want = refused("127.0.0.0/8", "a loopback address", Local);
        assert_ends("127.0.0.0", "127.255.255.255", want);
        assert_public("126.255.255.255");
        assert_public("128.0.0.0");
    }

    /// §5.3 / §5.4: `169.254.169.254` is a named row ahead of the link-local range that holds it,
    /// so a refusal reads "a cloud metadata endpoint" and not "a link-local address". Through a
    /// proxy: refused.
    #[test]
    fn ipv4_row_169_254_169_254_32_cloud_metadata_named_row_refused_local() {
        let want = refused("169.254.169.254/32", "a cloud metadata endpoint", Local);
        assert_ends("169.254.169.254", "169.254.169.254", want);
        // Its neighbours are plain link-local: the named row is exactly one address.
        assert_refused_by("169.254.169.253", "169.254.0.0/16");
        assert_refused_by("169.254.169.255", "169.254.0.0/16");
    }

    /// §5.3 `169.254.0.0/16`: link-local, including ECS task metadata `169.254.170.2`. Through a
    /// proxy: refused.
    #[test]
    fn ipv4_row_169_254_0_0_16_link_local_refused_local() {
        let want = refused("169.254.0.0/16", "a link-local address", Local);
        assert_ends("169.254.0.0", "169.254.255.255", want);
        assert_public("169.253.255.255");
        assert_public("169.255.0.0");
    }

    /// §5.3 `172.16.0.0/12`: private (RFC 1918). Through a proxy: refused.
    #[test]
    fn ipv4_row_172_16_0_0_12_private_refused_local() {
        let want = refused("172.16.0.0/12", "a private address", Local);
        assert_ends("172.16.0.0", "172.31.255.255", want);
        assert_public("172.15.255.255");
        assert_public("172.32.0.0");
    }

    /// §5.3 `192.0.0.0/24`: IETF protocol assignments, including Oracle Cloud's metadata
    /// `192.0.0.192`. Through a proxy: refused.
    #[test]
    fn ipv4_row_192_0_0_0_24_ietf_protocol_assignments_refused_local() {
        let want = refused("192.0.0.0/24", "an IETF protocol-assignment address", Local);
        assert_ends("192.0.0.0", "192.0.0.255", want);
        assert_public("191.255.255.255");
        assert_public("192.0.1.0");
    }

    /// §5.3 `192.0.2.0/24`: documentation, TEST-NET-1. Through a proxy: ignored.
    #[test]
    fn ipv4_row_192_0_2_0_24_documentation_test_net_1_refused_not_local() {
        let want = refused("192.0.2.0/24", "a documentation address", NotLocal);
        assert_ends("192.0.2.0", "192.0.2.255", want);
        assert_public("192.0.1.255");
        assert_public("192.0.3.0");
    }

    /// §5.3 `192.88.99.0/24`: 6to4 relay anycast, deprecated. Through a proxy: ignored.
    #[test]
    fn ipv4_row_192_88_99_0_24_6to4_relay_anycast_refused_not_local() {
        let want = refused("192.88.99.0/24", "a 6to4 relay anycast address", NotLocal);
        assert_ends("192.88.99.0", "192.88.99.255", want);
        assert_public("192.88.98.255");
        assert_public("192.88.100.0");
    }

    /// §5.3 `192.168.0.0/16`: private (RFC 1918). Through a proxy: refused.
    #[test]
    fn ipv4_row_192_168_0_0_16_private_refused_local() {
        let want = refused("192.168.0.0/16", "a private address", Local);
        assert_ends("192.168.0.0", "192.168.255.255", want);
        assert_public("192.167.255.255");
        assert_public("192.169.0.0");
    }

    /// §5.3 `198.18.0.0/15`: benchmarking, and the pool fake-IP DNS hands out. Through a proxy:
    /// refused (coordinator ruling R5, 2026-10-02: it was ignored).
    #[test]
    fn ipv4_row_198_18_0_0_15_benchmarking_refused_local_ruling_r5() {
        let want = refused("198.18.0.0/15", "a benchmarking address", Local);
        assert_ends("198.18.0.0", "198.19.255.255", want);
        assert_public("198.17.255.255");
        assert_public("198.20.0.0");
    }

    /// §5.3 `198.51.100.0/24`: documentation, TEST-NET-2. Through a proxy: ignored.
    #[test]
    fn ipv4_row_198_51_100_0_24_documentation_test_net_2_refused_not_local() {
        let want = refused("198.51.100.0/24", "a documentation address", NotLocal);
        assert_ends("198.51.100.0", "198.51.100.255", want);
        assert_public("198.51.99.255");
        assert_public("198.51.101.0");
    }

    /// §5.3 `203.0.113.0/24`: documentation, TEST-NET-3. Through a proxy: ignored.
    #[test]
    fn ipv4_row_203_0_113_0_24_documentation_test_net_3_refused_not_local() {
        let want = refused("203.0.113.0/24", "a documentation address", NotLocal);
        assert_ends("203.0.113.0", "203.0.113.255", want);
        assert_public("203.0.112.255");
        assert_public("203.0.114.0");
    }

    /// §5.3 `224.0.0.0/4`: multicast. Through a proxy: ignored.
    #[test]
    fn ipv4_row_224_0_0_0_4_multicast_refused_not_local() {
        let want = refused("224.0.0.0/4", "a multicast address", NotLocal);
        assert_ends("224.0.0.0", "239.255.255.255", want);
        assert_public("223.255.255.255");
        assert_refused_by("240.0.0.0", "240.0.0.0/4"); // the next address up is the reserved row
    }

    /// §5.3 `240.0.0.0/4`: reserved, including the limited broadcast. Through a proxy: ignored.
    #[test]
    fn ipv4_row_240_0_0_0_4_reserved_refused_not_local() {
        let want = refused("240.0.0.0/4", "a reserved address", NotLocal);
        assert_ends("240.0.0.0", "255.255.255.255", want);
        assert_refused_by("239.255.255.255", "224.0.0.0/4"); // nothing lies above 255.255.255.255
    }

    // ---- the named IPv4 cases -----------------------------------------------------------------

    /// `0.0.0.0` reaches loopback on Linux and macOS (§5.3), so it is refused by name.
    #[test]
    fn named_case_0_0_0_0_is_refused() {
        assert_eq!(
            verdict("0.0.0.0"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
    }

    /// The limited broadcast address lies in the reserved row.
    #[test]
    fn named_case_255_255_255_255_is_refused() {
        assert_eq!(
            verdict("255.255.255.255"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
    }

    /// Alibaba Cloud's metadata endpoint lies in the CGNAT row.
    #[test]
    fn named_case_100_100_100_200_alibaba_metadata_is_refused() {
        assert_eq!(
            verdict("100.100.100.200"),
            refused("100.64.0.0/10", "a carrier-grade NAT address", Local)
        );
    }

    /// Oracle Cloud's metadata endpoint lies in the IETF protocol-assignment row.
    #[test]
    fn named_case_192_0_0_192_oracle_metadata_is_refused() {
        assert_eq!(
            verdict("192.0.0.192"),
            refused("192.0.0.0/24", "an IETF protocol-assignment address", Local)
        );
    }

    /// ECS task metadata lies in the link-local row, beside the named AWS row, not in it.
    #[test]
    fn named_case_169_254_170_2_ecs_task_metadata_is_refused() {
        assert_eq!(
            verdict("169.254.170.2"),
            refused("169.254.0.0/16", "a link-local address", Local)
        );
    }

    // ---- §5.4's first table: an address that carries an IPv4 address is judged by it ----------

    /// §5.4 `::ffff:0:0/96`, IPv4-mapped: `::ffff:127.0.0.1` is the loopback row, range and name
    /// unchanged. Through a proxy: as the embedded IPv4.
    #[test]
    fn embedded_ipv4_mapped_ffff_127_0_0_1_is_refused() {
        assert_eq!(
            verdict("::ffff:127.0.0.1"),
            refused("127.0.0.0/8", "a loopback address", Local)
        );
    }

    /// §5.4 `::ffff:0:0/96`: a public IPv4 inside it is admitted.
    #[test]
    fn embedded_ipv4_mapped_ffff_93_184_216_34_is_admitted() {
        assert_public("::ffff:93.184.216.34");
    }

    /// §5.4 `::/96` other than `::` and `::1`, IPv4-compatible (deprecated): `::127.0.0.1`.
    #[test]
    fn embedded_ipv4_compatible_127_0_0_1_is_refused() {
        assert_eq!(
            verdict("::127.0.0.1"),
            refused("127.0.0.0/8", "a loopback address", Local)
        );
    }

    /// §5.4 `::/96`: a public IPv4 inside it is admitted, as the table says ("classify the
    /// embedded IPv4").
    #[test]
    fn embedded_ipv4_compatible_93_184_216_34_is_admitted() {
        assert_public("::93.184.216.34");
    }

    /// §5.4 `::/96` is "other than `::` and `::1`": those two are the IPv6 table's.
    #[test]
    fn embedded_ipv4_compatible_excludes_the_unspecified_and_loopback_addresses() {
        assert_eq!(
            verdict("::"),
            refused("::/128", "an unspecified address", Local)
        );
        assert_eq!(
            verdict("::1"),
            refused("::1/128", "a loopback address", Local)
        );
    }

    /// §5.4 `::ffff:0:0:0/96`, IPv4-translated (SIIT): `::ffff:0:a00:1` wraps 10.0.0.1.
    #[test]
    fn embedded_ipv4_translated_siit_ffff_0_a00_1_is_refused() {
        assert_eq!(
            verdict("::ffff:0:a00:1"),
            refused("10.0.0.0/8", "a private address", Local)
        );
    }

    /// §5.4 `::ffff:0:0:0/96`: SIIT wrapping a public IPv4 is admitted.
    #[test]
    fn embedded_ipv4_translated_siit_ffff_0_5db8_d822_is_admitted() {
        assert_public("::ffff:0:5db8:d822");
    }

    /// §5.4 `64:ff9b::/96`, the NAT64 well-known prefix: `64:ff9b::a00:1` wraps 10.0.0.1.
    #[test]
    fn embedded_nat64_64_ff9b_a00_1_is_refused() {
        assert_eq!(
            verdict("64:ff9b::a00:1"),
            refused("10.0.0.0/8", "a private address", Local)
        );
    }

    /// §5.4 `64:ff9b::/96`: "so a NAT64 network still reaches public IPv4 hosts".
    #[test]
    fn embedded_nat64_64_ff9b_5db8_d822_is_admitted() {
        assert_public("64:ff9b::5db8:d822");
    }

    /// §5.4 `2002::/16`, 6to4: bits 16-47 are the IPv4 address, here 127.0.0.1.
    #[test]
    fn embedded_6to4_2002_7f00_1_is_refused() {
        assert_eq!(
            verdict("2002:7f00:1::"),
            refused("127.0.0.0/8", "a loopback address", Local)
        );
    }

    /// §5.4 `2002::/16`: 6to4 wrapping a public IPv4 is admitted.
    #[test]
    fn embedded_6to4_2002_5db8_d822_is_admitted() {
        assert_public("2002:5db8:d822::");
    }

    /// An embedded form carries the name of its IPv4's row, metadata endpoint included.
    #[test]
    fn embedded_forms_carry_the_row_of_their_ipv4_including_the_metadata_name() {
        let want = refused("169.254.169.254/32", "a cloud metadata endpoint", Local);
        assert_eq!(verdict("::ffff:169.254.169.254"), want);
        assert_eq!(verdict("::ffff:0:a9fe:a9fe"), want);
        assert_eq!(verdict("64:ff9b::a9fe:a9fe"), want);
        assert_eq!(verdict("2002:a9fe:a9fe::"), want);
    }

    /// The edges of `::ffff:0:0/96`: its first and last address are judged by 0.0.0.0 and
    /// 255.255.255.255, a public tail is admitted inside it, and one prefix step outside either
    /// end the same tail is no embedded form at all and falls to the default-deny.
    #[test]
    fn embedded_row_ipv4_mapped_prefix_edges() {
        assert_eq!(
            verdict("::ffff:0.0.0.0"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
        assert_eq!(
            verdict("::ffff:255.255.255.255"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
        assert_public("::ffff:8.8.8.8");
        assert_refused_by("::fffe:808:808", "2000::/3");
        assert_refused_by("::1:0:808:808", "2000::/3");
    }

    /// The edges of `::/96`: `::2` is the first address the row governs (`::` and `::1` are
    /// the IPv6 table's), `::ffff:ffff` the last.
    #[test]
    fn embedded_row_ipv4_compatible_prefix_edges() {
        assert_eq!(
            verdict("::2"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
        assert_eq!(
            verdict("::ffff:ffff"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
        assert_public("::8.8.8.8");
        assert_refused_by("::1:808:808", "2000::/3");
    }

    /// The edges of `::ffff:0:0:0/96`.
    #[test]
    fn embedded_row_ipv4_translated_prefix_edges() {
        assert_eq!(
            verdict("::ffff:0:0:0"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
        assert_eq!(
            verdict("::ffff:0:ffff:ffff"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
        assert_public("::ffff:0:808:808");
        assert_refused_by("::fffe:ffff:808:808", "2000::/3");
        assert_refused_by("::ffff:1:808:808", "2000::/3");
    }

    /// The edges of `64:ff9b::/96`.
    #[test]
    fn embedded_row_nat64_prefix_edges() {
        assert_eq!(
            verdict("64:ff9b::"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
        assert_eq!(
            verdict("64:ff9b::ffff:ffff"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
        assert_public("64:ff9b::808:808");
        assert_refused_by("64:ff9a:ffff:ffff:ffff:ffff:808:808", "2000::/3");
        assert_refused_by("64:ff9b::1:808:808", "2000::/3");
    }

    /// The edges of `2002::/16`. Just outside it, inside `2000::/3`, an address is public and its
    /// bits 16-47 are not read as an IPv4 address: `2003:7f00:1::` is not loopback.
    #[test]
    fn embedded_row_6to4_prefix_edges() {
        assert_eq!(
            verdict("2002::"),
            refused("0.0.0.0/8", "a this-network address", Local)
        );
        assert_eq!(
            verdict("2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            refused("240.0.0.0/4", "a reserved address", NotLocal)
        );
        assert_public("2002:808:808::");
        assert_public("2001:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
        assert_public("2003::");
        assert_public("2003:7f00:1::");
    }

    // ---- §5.4's first table, refused outright -------------------------------------------------

    /// §5.4 `64:ff9b:1::/48`: local-use NAT64, refused outright. Through a proxy: refused, "it
    /// translates on the local network".
    #[test]
    fn ipv6_row_64_ff9b_1_48_local_use_nat64_refused_local() {
        let want = refused("64:ff9b:1::/48", "a local-use NAT64 address", Local);
        assert_ends("64:ff9b:1::", "64:ff9b:1:ffff:ffff:ffff:ffff:ffff", want);
        assert_refused_by("64:ff9b:0:ffff:ffff:ffff:ffff:ffff", "2000::/3");
        assert_refused_by("64:ff9b:2::", "2000::/3");
    }

    /// §5.4 `2001::/32`: Teredo, refused outright (the embedded address is obfuscated). Through a
    /// proxy: ignored, "the poisoned `2001::1` answer of §5.8 lives here".
    #[test]
    fn ipv6_row_2001_32_teredo_refused_not_local() {
        let want = refused("2001::/32", "a Teredo address", NotLocal);
        assert_ends("2001::", "2001:0:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_eq!(verdict("2001::1"), want);
        assert_public("2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
        assert_refused_by("2001:1::", "2001::/23"); // the next address up is the IETF row
    }

    // ---- §5.4's second table: the special IPv6 blocks, one test per row -----------------------

    /// §5.4 `::/128`: unspecified. Through a proxy: refused.
    #[test]
    fn ipv6_row_unspecified_128_refused_local() {
        let want = refused("::/128", "an unspecified address", Local);
        assert_ends("::", "::", want);
        assert_refused_by("::1", "::1/128"); // the next address up is the loopback row
    }

    /// §5.4 `::1/128`: loopback. Through a proxy: refused.
    #[test]
    fn ipv6_row_loopback_1_128_refused_local() {
        let want = refused("::1/128", "a loopback address", Local);
        assert_ends("::1", "::1", want);
        assert_refused_by("::", "::/128");
        // `::2` is IPv4-compatible, so it is judged as 0.0.0.2.
        assert_refused_by("::2", "0.0.0.0/8");
    }

    /// §5.4 `fe80::/10`: link-local. Through a proxy: refused.
    #[test]
    fn ipv6_row_fe80_10_link_local_refused_local() {
        let want = refused("fe80::/10", "a link-local address", Local);
        assert_ends("fe80::", "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_refused_by("fe7f:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2000::/3");
        assert_refused_by("fec0::", "fec0::/10");
    }

    /// §5.4 `fec0::/10`: site-local, deprecated. Through a proxy: refused.
    #[test]
    fn ipv6_row_fec0_10_site_local_refused_local() {
        let want = refused("fec0::/10", "a site-local address", Local);
        assert_ends("fec0::", "feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_refused_by("febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "fe80::/10");
        assert_refused_by("ff00::", "ff00::/8");
    }

    /// §5.4 `fc00::/7` includes AWS's `fd00:ec2::254`, which has its own named row ahead of it so
    /// a refusal reads "a cloud metadata endpoint". Through a proxy: refused.
    #[test]
    fn ipv6_row_fd00_ec2_254_128_cloud_metadata_named_row_refused_local() {
        let want = refused("fd00:ec2::254/128", "a cloud metadata endpoint", Local);
        assert_ends("fd00:ec2::254", "fd00:ec2::254", want);
        // Its neighbours are plain unique-local: the named row is exactly one address.
        assert_refused_by("fd00:ec2::253", "fc00::/7");
        assert_refused_by("fd00:ec2::255", "fc00::/7");
    }

    /// §5.4 `fc00::/7`: unique-local; also the block a fake-IP stack that answers in IPv6 uses
    /// (§14 Q13). Through a proxy: refused.
    #[test]
    fn ipv6_row_fc00_7_unique_local_refused_local() {
        let want = refused("fc00::/7", "a unique-local address", Local);
        assert_ends("fc00::", "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_refused_by("fbff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2000::/3");
        assert_refused_by("fe00::", "2000::/3");
    }

    /// §5.4 `ff00::/8`: multicast. Through a proxy: ignored.
    #[test]
    fn ipv6_row_ff00_8_multicast_refused_not_local() {
        let want = refused("ff00::/8", "a multicast address", NotLocal);
        assert_ends("ff00::", "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_refused_by("feff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "fec0::/10");
        // Nothing lies above ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff.
    }

    /// §5.4 `100::/64`: discard-only. Through a proxy: ignored.
    #[test]
    fn ipv6_row_100_64_discard_only_refused_not_local() {
        let want = refused("100::/64", "a discard-only address", NotLocal);
        assert_ends("100::", "100::ffff:ffff:ffff:ffff", want);
        assert_refused_by("ff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2000::/3");
        assert_refused_by("100:0:0:1::", "2000::/3");
    }

    /// §5.4 `2001::/23`: IETF protocol assignments, including benchmarking `2001:2::/48` and
    /// ORCHIDv2 `2001:20::/28`. Through a proxy: ignored. Its own first address, `2001::`, belongs
    /// to the Teredo row ahead of it (§5.4's first table), so the row is pinned from `2001:1::`.
    #[test]
    fn ipv6_row_2001_23_ietf_protocol_assignments_refused_not_local() {
        let want = refused("2001::/23", "an IETF protocol-assignment address", NotLocal);
        assert_ends("2001:1::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_eq!(verdict("2001:2::1"), want); // benchmarking, 2001:2::/48
        assert_eq!(verdict("2001:20::1"), want); // ORCHIDv2, 2001:20::/28
        assert_refused_by("2001::", "2001::/32"); // the Teredo row takes the first address
        assert_public("2001:200::");
    }

    /// §5.4 `2001:db8::/32`: documentation. Through a proxy: ignored.
    #[test]
    fn ipv6_row_2001_db8_32_documentation_refused_not_local() {
        let want = refused("2001:db8::/32", "a documentation address", NotLocal);
        assert_ends("2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_public("2001:db7:ffff:ffff:ffff:ffff:ffff:ffff");
        assert_public("2001:db9::");
    }

    /// §5.4 `3fff::/20`: documentation (RFC 9637). Through a proxy: ignored.
    #[test]
    fn ipv6_row_3fff_20_documentation_refused_not_local() {
        let want = refused("3fff::/20", "a documentation address", NotLocal);
        assert_ends("3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_eq!(verdict("3fff::1"), want);
        assert_public("3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
        assert_public("3fff:1000::");
    }

    /// §5.4 `5f00::/16`: SRv6 segment identifiers. Through a proxy: ignored.
    #[test]
    fn ipv6_row_5f00_16_srv6_segment_identifiers_refused_not_local() {
        let want = refused("5f00::/16", "an SRv6 segment identifier", NotLocal);
        assert_ends("5f00::", "5f00:ffff:ffff:ffff:ffff:ffff:ffff:ffff", want);
        assert_eq!(verdict("5f00::1"), want);
        assert_refused_by("5eff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2000::/3");
        assert_refused_by("5f01::", "2000::/3");
    }

    // ---- §5.4: every IPv6 address outside `2000::/3` is refused by default --------------------

    /// §5.4: "every other IPv6 address is refused unless it is global unicast (`2000::/3`)". An
    /// address in `4000::/3`, and in every other block nobody listed, is refused by the default.
    /// Through a proxy: ignored, "it is unallocated".
    #[test]
    fn ipv6_outside_2000_3_is_refused_by_default_not_local() {
        let want = refused("2000::/3", "an address outside global unicast", NotLocal);
        for text in [
            "4000::",
            "4000::1",
            "5fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff", // the last address of 4000::/3
            "6000::1",
            "8000::1",
            "c000::1",
            "e000::1",
            "1::1",
            "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            assert_eq!(verdict(text), want, "{text}");
        }
    }

    /// The default-deny's edge is exactly `2000::/3`: `1fff:…` is refused, `2000::` is public,
    /// `3fff:ffff:…` is public (it is outside the documentation `3fff::/20`) and `4000::` is
    /// refused.
    #[test]
    fn ipv6_default_deny_edge_is_exactly_2000_3() {
        let want = refused("2000::/3", "an address outside global unicast", NotLocal);
        assert_eq!(verdict("1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"), want);
        assert_public("2000::");
        assert_public("3fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff");
        assert_eq!(verdict("4000::"), want);
    }

    /// `2606:4700::1111` and `1.1.1.1` are admitted, and so is every public address of each family.
    #[test]
    fn public_addresses_of_each_family_are_admitted() {
        for text in [
            "1.1.1.1",
            "8.8.8.8",
            "93.184.216.34",
            "2606:4700::1111",
            "2001:4860:4860::8888",
            "2a00:1450:4001::",
        ] {
            assert_public(text);
        }
    }

    // ---- the reach column (§5.3, §5.4, coordinator ruling R5) ---------------------------------

    /// The reach, row by row: `Local` for the classes a proxy on this machine or its network
    /// could connect to. One address per row, each pinned to its row.
    #[test]
    fn reach_local_rows_row_by_row() {
        for (text, range) in [
            ("0.0.0.0", "0.0.0.0/8"),
            ("10.0.0.1", "10.0.0.0/8"),
            ("100.64.0.1", "100.64.0.0/10"),
            ("127.0.0.1", "127.0.0.0/8"),
            ("169.254.1.1", "169.254.0.0/16"),
            ("172.16.0.1", "172.16.0.0/12"),
            ("192.0.0.1", "192.0.0.0/24"),
            ("192.168.0.1", "192.168.0.0/16"),
            ("198.18.0.5", "198.18.0.0/15"),
            ("::", "::/128"),
            ("::1", "::1/128"),
            ("fe80::1", "fe80::/10"),
            ("fec0::1", "fec0::/10"),
            ("fc00::1", "fc00::/7"),
            ("64:ff9b:1::1", "64:ff9b:1::/48"),
            ("169.254.169.254", "169.254.169.254/32"),
            ("fd00:ec2::254", "fd00:ec2::254/128"),
        ] {
            assert_reach(text, range, Local);
        }
    }

    /// The reach, row by row: `NotLocal` for the classes no proxy will connect to on anyone's
    /// behalf: documentation, multicast, reserved, `192.88.99.0/24`, discard, `2001::/23` (Teredo
    /// `2001::1` among them), SRv6 and the default-deny.
    #[test]
    fn reach_not_local_rows_row_by_row() {
        for (text, range) in [
            ("192.0.2.1", "192.0.2.0/24"),
            ("198.51.100.1", "198.51.100.0/24"),
            ("203.0.113.1", "203.0.113.0/24"),
            ("192.88.99.1", "192.88.99.0/24"),
            ("224.0.0.1", "224.0.0.0/4"),
            ("240.0.0.1", "240.0.0.0/4"),
            ("255.255.255.255", "240.0.0.0/4"),
            ("ff02::1", "ff00::/8"),
            ("100::1", "100::/64"),
            ("2001::1", "2001::/32"),
            ("2001:2::1", "2001::/23"),
            ("2001:db8::1", "2001:db8::/32"),
            ("3fff::1", "3fff::/20"),
            ("5f00::1", "5f00::/16"),
            ("4000::1", "2000::/3"),
        ] {
            assert_reach(text, range, NotLocal);
        }
    }

    /// Coordinator ruling R5, 2026-10-02: `198.18.0.0/15`'s reach is `Local` (it was `NotLocal`),
    /// so a proxied hop refuses the fake-IP pool too, in either spelling.
    #[test]
    fn reach_of_the_benchmarking_range_is_local_since_ruling_r5() {
        assert_reach("198.18.0.5", "198.18.0.0/15", Local);
        assert_reach("198.19.255.255", "198.18.0.0/15", Local);
        assert_reach("::ffff:198.18.0.1", "198.18.0.0/15", Local);
    }

    /// An embedded form takes the reach of its IPv4: `::ffff:10.0.0.1` and `::ffff:198.18.0.1` are
    /// `Local`, `::ffff:192.0.2.1` is `NotLocal`, and so for every other form.
    #[test]
    fn reach_of_an_embedded_form_is_the_reach_of_its_ipv4() {
        assert_reach("::ffff:10.0.0.1", "10.0.0.0/8", Local);
        assert_reach("::ffff:198.18.0.1", "198.18.0.0/15", Local);
        assert_reach("::ffff:192.0.2.1", "192.0.2.0/24", NotLocal);
        assert_reach("::192.168.0.1", "192.168.0.0/16", Local);
        assert_reach("::192.0.2.1", "192.0.2.0/24", NotLocal);
        assert_reach("::ffff:0:a00:1", "10.0.0.0/8", Local);
        assert_reach("::ffff:0:c000:201", "192.0.2.0/24", NotLocal);
        assert_reach("64:ff9b::a00:1", "10.0.0.0/8", Local);
        assert_reach("64:ff9b::c000:201", "192.0.2.0/24", NotLocal);
        assert_reach("2002:a00:1::", "10.0.0.0/8", Local);
        assert_reach("2002:c000:201::", "192.0.2.0/24", NotLocal);
    }

    // ---- §5.9: the name rules (coordinator ruling R3) -----------------------------------------

    const METADATA: Option<&str> = Some("a cloud metadata name");
    const LOOPBACK: Option<&str> = Some("a loopback name");
    const LOCAL_NETWORK: Option<&str> = Some("a local-network name");
    const SINGLE_LABEL_NAME: Option<&str> = Some("a single-label name");

    /// §5.9 rule 1, cloud metadata: `metadata.google.internal` and `metadata.goog`.
    #[test]
    fn name_rule_cloud_metadata_names() {
        assert_eq!(classify_name("metadata.google.internal"), METADATA);
        assert_eq!(classify_name("metadata.goog"), METADATA);
    }

    /// §5.9 rule 2, loopback: `localhost` and every name under `.localhost`.
    #[test]
    fn name_rule_loopback_localhost_and_every_name_under_it() {
        assert_eq!(classify_name("localhost"), LOOPBACK);
        assert_eq!(classify_name("a.localhost"), LOOPBACK);
        assert_eq!(classify_name("a.b.localhost"), LOOPBACK);
    }

    /// §5.9 rule 2, loopback: `localhost.localdomain` is read as loopback, not as a local-network
    /// name, though it sits under `.localdomain` (the order).
    #[test]
    fn name_rule_loopback_localhost_localdomain_reads_as_loopback() {
        assert_eq!(classify_name("localhost.localdomain"), LOOPBACK);
        // §5.9 names that one name, not the names under it: those are `.localdomain` names.
        assert_eq!(classify_name("x.localhost.localdomain"), LOCAL_NETWORK);
    }

    /// §5.9 rule 3: the name itself and any name under it, for one local suffix.
    fn assert_local_suffix(suffix: &str) {
        assert_eq!(classify_name(suffix), LOCAL_NETWORK, "{suffix}");
        assert_eq!(
            classify_name(&format!("x.{suffix}")),
            LOCAL_NETWORK,
            "x.{suffix}"
        );
        assert_eq!(
            classify_name(&format!("a.b.{suffix}")),
            LOCAL_NETWORK,
            "a.b.{suffix}"
        );
    }

    /// §5.9 rule 3, `.local`: multicast DNS (RFC 6762).
    #[test]
    fn name_rule_local_suffix_local() {
        assert_local_suffix("local");
    }

    /// §5.9 rule 3, `.lan`.
    #[test]
    fn name_rule_local_suffix_lan() {
        assert_local_suffix("lan");
    }

    /// §5.9 rule 3, `.internal`.
    #[test]
    fn name_rule_local_suffix_internal() {
        assert_local_suffix("internal");
    }

    /// §5.9 rule 3, `.home.arpa` (RFC 8375).
    #[test]
    fn name_rule_local_suffix_home_arpa() {
        assert_local_suffix("home.arpa");
    }

    /// §5.9 rule 3, `.localdomain`.
    #[test]
    fn name_rule_local_suffix_localdomain() {
        assert_local_suffix("localdomain");
    }

    /// §5.9 rule 4, single label: any other name with no dot.
    #[test]
    fn name_rule_single_label_names() {
        assert_eq!(classify_name("intranet"), SINGLE_LABEL_NAME);
        assert_eq!(classify_name("router"), SINGLE_LABEL_NAME);
        assert_eq!(classify_name("nas"), SINGLE_LABEL_NAME);
    }

    /// The order, rule 1 before rule 3: `metadata.google.internal` is the metadata name, not the
    /// `.internal` one, though it sits under `.internal`.
    #[test]
    fn name_rules_order_metadata_before_the_internal_suffix() {
        assert_eq!(classify_name("metadata.google.internal"), METADATA);
        assert_ne!(classify_name("metadata.google.internal"), LOCAL_NETWORK);
        // A name under it is only a local-network name: rule 1 matches those two names exactly.
        assert_eq!(classify_name("x.metadata.google.internal"), LOCAL_NETWORK);
    }

    /// The order, rule 3 before rule 4: a suffix read as a bare name is a local-network name, not a
    /// single-label one, though it has no dot.
    #[test]
    fn name_rules_order_the_suffixes_before_the_single_label_rule() {
        for suffix in ["local", "lan", "internal", "localdomain"] {
            assert_eq!(classify_name(suffix), LOCAL_NETWORK, "{suffix}");
        }
        // And `localhost` is loopback, not single-label.
        assert_eq!(classify_name("localhost"), LOOPBACK);
    }

    /// `a.test`, `example.com` and `localhost.example` are not refused by name.
    #[test]
    fn name_rules_admit_public_looking_names() {
        assert_eq!(classify_name("a.test"), None);
        assert_eq!(classify_name("example.com"), None);
        assert_eq!(classify_name("localhost.example"), None);
        assert_eq!(classify_name("www.example.co.uk"), None);
        assert_eq!(classify_name("metadata.example"), None);
        assert_eq!(classify_name("x.metadata.goog"), None);
    }

    /// A suffix matches at a label boundary only: `a.notlocal` and `a.internals` are not refused.
    #[test]
    fn name_rules_match_at_label_boundaries_only() {
        assert_eq!(classify_name("a.notlocal"), None);
        assert_eq!(classify_name("a.internals"), None);
        assert_eq!(classify_name("a.xlocalhost"), None);
        assert_eq!(classify_name("a.alan"), None);
        assert_eq!(classify_name("a.myhome.arpa"), None);
        assert_eq!(classify_name("a.localdomains"), None);
        assert_eq!(classify_name("local.example"), None);
        assert_eq!(classify_name("internal.example"), None);
    }

    /// Names arrive in the parser's normalized form (lowercase, no trailing dot). The guard does
    /// not depend on that: an upper-case or dot-terminated spelling meets the same rule, so a
    /// caller that forgot to normalize fails closed, never open.
    #[test]
    fn name_rules_read_the_raw_spelling_as_the_normalized_one() {
        assert_eq!(classify_name("LOCALHOST"), LOOPBACK);
        assert_eq!(classify_name("localhost."), LOOPBACK);
        assert_eq!(classify_name("metadata.google.internal."), METADATA);
        assert_eq!(classify_name("Metadata.Google.Internal"), METADATA);
        assert_eq!(classify_name("Printer.LOCAL."), LOCAL_NETWORK);
        assert_eq!(classify_name("Intranet."), SINGLE_LABEL_NAME);
        assert_eq!(classify_name("EXAMPLE.com."), None);
    }

    /// The name rules never panic, and fail closed on a name with nothing in it.
    #[test]
    fn name_rules_never_panic_and_refuse_an_empty_name() {
        assert_eq!(classify_name(""), SINGLE_LABEL_NAME);
        assert_eq!(classify_name("."), SINGLE_LABEL_NAME);
        assert_eq!(classify_name(".."), SINGLE_LABEL_NAME);
        // Not a parser output, but a classifier must hold on any bytes: no slice may split a
        // character.
        assert_eq!(classify_name("é"), SINGLE_LABEL_NAME);
        assert_eq!(classify_name("a.é"), None);
        assert_eq!(classify_name("é.local"), LOCAL_NETWORK);
        assert_eq!(classify_name("éé.localhost"), LOOPBACK);
    }

    /// Both classifiers are total: no address, and no single-bit variation of one, panics.
    #[test]
    fn classify_is_total_over_a_sweep_of_both_families() {
        for shift in 0..32 {
            let bit = 1u32 << shift;
            let _ = classify(IpAddr::V4(Ipv4Addr::from(bit)));
            let _ = classify(IpAddr::V4(Ipv4Addr::from(!bit)));
        }
        for shift in 0..128 {
            let bit = 1u128 << shift;
            let _ = classify(IpAddr::V6(Ipv6Addr::from(bit)));
            let _ = classify(IpAddr::V6(Ipv6Addr::from(!bit)));
        }
    }

    // ---- the tables themselves ----------------------------------------------------------------

    /// A CIDR text split into its network text and prefix length.
    fn split_cidr(range: &str) -> (&str, u32) {
        let (net, len) = range.split_once('/').expect("a CIDR range has a slash");
        (net, len.parse().expect("a prefix length"))
    }

    /// §5.3's rows, in the spec's order, as the spec prints them: `169.254.169.254/32` is the named
    /// row ahead of `169.254.0.0/16`. The table in the code lists exactly these, so adding,
    /// dropping or reordering a row is a failing test, and a spec amendment.
    #[test]
    fn the_ipv4_table_lists_5_3_row_for_row_in_the_spec_order() {
        let ranges: Vec<&str> = IPV4_TABLE.iter().map(|row| row.range).collect();
        assert_eq!(
            ranges,
            [
                "0.0.0.0/8",
                "10.0.0.0/8",
                "100.64.0.0/10",
                "127.0.0.0/8",
                "169.254.169.254/32",
                "169.254.0.0/16",
                "172.16.0.0/12",
                "192.0.0.0/24",
                "192.0.2.0/24",
                "192.88.99.0/24",
                "192.168.0.0/16",
                "198.18.0.0/15",
                "198.51.100.0/24",
                "203.0.113.0/24",
                "224.0.0.0/4",
                "240.0.0.0/4",
            ]
        );
    }

    /// §5.4's first table, in the spec's order.
    #[test]
    fn the_embedded_table_lists_5_4_first_table_row_for_row_in_the_spec_order() {
        let ranges: Vec<&str> = EMBEDDED_TABLE.iter().map(|row| row.range).collect();
        assert_eq!(
            ranges,
            [
                "::ffff:0:0/96",
                "::/96",
                "::ffff:0:0:0/96",
                "64:ff9b::/96",
                "2002::/16",
                "64:ff9b:1::/48",
                "2001::/32",
            ]
        );
    }

    /// §5.4's second table, in the spec's order, with `fd00:ec2::254/128` the named row ahead of
    /// `fc00::/7`.
    #[test]
    fn the_ipv6_table_lists_5_4_second_table_row_for_row_in_the_spec_order() {
        let ranges: Vec<&str> = IPV6_TABLE.iter().map(|row| row.range).collect();
        assert_eq!(
            ranges,
            [
                "::/128",
                "::1/128",
                "fe80::/10",
                "fec0::/10",
                "fd00:ec2::254/128",
                "fc00::/7",
                "ff00::/8",
                "100::/64",
                "2001::/23",
                "2001:db8::/32",
                "3fff::/20",
                "5f00::/16",
            ]
        );
        assert_eq!(GLOBAL_UNICAST.range, "2000::/3");
    }

    /// §5.9's table, in the spec's order, and its last rule.
    #[test]
    fn the_name_rules_list_5_9_row_for_row_in_the_spec_order() {
        let whats: Vec<&str> = NAME_RULES.iter().map(|rule| rule.what).collect();
        assert_eq!(
            whats,
            [
                "a cloud metadata name",
                "a loopback name",
                "a local-network name",
            ]
        );
        assert_eq!(SINGLE_LABEL, "a single-label name");
    }

    /// The compile-time reader agrees with the standard library's parser on every row: the text a
    /// refusal prints is the range that matched. The standard library is the oracle here and
    /// nowhere in the classifier.
    #[test]
    fn every_row_range_text_agrees_with_the_standard_library_parse_of_it() {
        for row in IPV4_TABLE {
            let (net, len) = split_cidr(row.range);
            let want_net = u32::from(net.parse::<Ipv4Addr>().expect("an IPv4 network"));
            let want_mask = if len == 0 { 0 } else { u32::MAX << (32 - len) };
            assert_eq!((row.net, row.mask), (want_net, want_mask), "{}", row.range);
        }
        let v6_rows = EMBEDDED_TABLE
            .iter()
            .map(|row| (row.range, row.net, row.mask))
            .chain(IPV6_TABLE.iter().map(|row| (row.range, row.net, row.mask)))
            .chain([(
                GLOBAL_UNICAST.range,
                GLOBAL_UNICAST.net,
                GLOBAL_UNICAST.mask,
            )]);
        for (range, got_net, got_mask) in v6_rows {
            let (net, len) = split_cidr(range);
            let want_net = u128::from(net.parse::<Ipv6Addr>().expect("an IPv6 network"));
            let want_mask = if len == 0 {
                0
            } else {
                u128::MAX << (128 - len)
            };
            assert_eq!((got_net, got_mask), (want_net, want_mask), "{range}");
        }
    }

    /// The embedded forms that read an IPv4 address out of the address read it from where the
    /// spec says: the last 32 bits, or bits 16-47 for 6to4.
    #[test]
    fn the_embedded_ipv4_is_read_from_the_bits_the_spec_names() {
        let bits = u128::from(
            "2002:7f00:1:abcd:ef01:2345:6789:abcd"
                .parse::<Ipv6Addr>()
                .unwrap(),
        );
        assert_eq!(embedded_v4(bits, IN_BITS_16_TO_47), 0x7f00_0001);
        assert_eq!(embedded_v4(bits, IN_THE_LAST_32_BITS), 0x6789_abcd);
    }

    /// A row that is not an IPv4 or IPv6 network, written with its host bits clear, cannot be
    /// read: in a table it is a build error (the readers are `const fn`), and called at runtime
    /// it panics.
    #[test]
    fn a_malformed_row_cannot_be_read() {
        for bad in [
            "",
            "/8",
            "10.0.0.0",
            "10.0.0.0/",
            "10.0.0.0/8x",
            "10.0.0.0/-1",
            "10.0.0.0/33",
            "10.0.0/8",
            "10.0.0.0.0/8",
            "256.0.0.0/8",
            "a.b.c.d/8",
            "10.0.0.1/8", // a host bit set
            "10.0.0.0.1",
        ] {
            assert!(
                std::panic::catch_unwind(|| parse_v4(bad)).is_err(),
                "{bad:?} must not read as an IPv4 network"
            );
        }
        for bad in [
            "",
            "::1",
            "::/129",
            "fe80:/10",
            "fe80::1::/10",
            "g::/16",
            "12345::/16",
            "1:2:3:4:5:6:7/128",
            "1:2:3:4:5:6:7:8:9/128",
            "1:2:3:4:5:6:7:8::/128",
            "fe80::1/10",    // a host bit set
            "2001:db9::/31", // a host bit set
        ] {
            assert!(
                std::panic::catch_unwind(|| parse_v6(bad)).is_err(),
                "{bad:?} must not read as an IPv6 network"
            );
        }
    }

    /// The readers on spellings no row uses, so a later row can rely on them: no compression, a
    /// full-length prefix, a zero prefix and upper-case hex.
    #[test]
    fn the_readers_accept_the_spellings_a_later_row_may_use() {
        assert_eq!(parse_v4("0.0.0.0/0"), (0, 0));
        assert_eq!(parse_v4("255.255.255.255/32"), (u32::MAX, u32::MAX));
        assert_eq!(parse_v6("::/0"), (0, 0));
        assert_eq!(
            parse_v6("1:2:3:4:5:6:7:8/128"),
            (0x0001_0002_0003_0004_0005_0006_0007_0008, u128::MAX)
        );
        assert_eq!(
            parse_v6("FE80::/10"),
            (0xfe80 << 112, 0xffc0 << 112),
            "upper-case hex"
        );
        assert_eq!(parse_v6("1::2/128").0, (1 << 112) | 2);
    }
}
