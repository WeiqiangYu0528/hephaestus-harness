//! The `--listen` grammar (spec `docs/design/gateway-crate.md` §8.1; plan
//! `docs/plans/gateway-crate-plan.md` Task 10; module map spec §1.3).
//!
//! [`parse`] takes codex's own four-value grammar and keeps two: `stdio://` (the default)
//! and `ws://IP:PORT`, loopback only. The other two, `unix://[PATH]` and `off`, are refused
//! **by name** rather than folded into a generic "unsupported" bucket — each refusal states
//! what specifically is wrong, because both are coherent asks we are deliberately not
//! serving, not features nobody got around to:
//!
//! - `unix://[PATH]` would buy a real trust boundary (filesystem permissions on the socket
//!   node) that a loopback TCP port does not have — but a browser cannot open a unix socket
//!   at all, so it cannot be *the* listener for a client that must include one (spec §5.1,
//!   §8.1's Q2).
//! - `off` is incoherent here specifically because `serve` *is* the daemon (spec §1.4): codex
//!   can leave its listener off because that listener is a side channel of an otherwise
//!   useful interactive session; ours would mean "run the daemon, but accept nothing," which
//!   is not a degraded mode — it is not running at all.
//!
//! `ws://`'s remainder is parsed as a literal [`std::net::SocketAddr`] and nothing else — no
//! DNS resolution is attempted, so a hostname is simply a string that fails to parse as an IP
//! literal. That is deliberate, not an accident of reusing `SocketAddr`'s own `FromStr`: spec
//! §5.1 grounds the whole fence in pinning the request's authority to a fixed address, and a
//! hostname is exactly the thing DNS can repoint out from under that pin. [`ListenError::
//! NotLiteralAddress`]'s text says so, even though [`parse`] never special-cases "looks like a
//! hostname" — a missing port, a non-numeric port, a `+`-prefixed port and an actual hostname
//! all fail the same `SocketAddr` parse and get the same explanation.
//!
//! An address that *does* parse must be **exactly** `127.0.0.1` or `::1` — narrower than
//! `IpAddr::is_loopback`, whose IPv4 half is the *whole* `127.0.0.0/8` block. Before this
//! narrowing (R1, review 2026-08-23), `127.0.0.2` parsed as loopback and was accepted here
//! exactly as `127.0.0.1` was; that was a defect, not a documented split, on two grounds:
//! Global Constraint 5 and spec §5.4 point 1 both bind `127.0.0.1` (now `127.0.0.1` or `::1`,
//! Amendment A19) and say any other bind is a typed `Listener::bind` (Task 11) error, never a
//! warning — so a wider parser here only meant `127.0.0.2` sailed through `parse` and then
//! failed at `bind` with a worse, less specific message, a split check where the refusal landed
//! in the wrong place. Separately, `fence::is_accepted_host` has only ever recognized the
//! literal `127.0.0.1:{port}` (plus `localhost` and `[::1]`) as an accepted `Host` header, so a
//! daemon that somehow *did* bind `127.0.0.2` would have the fence refuse every request against
//! it anyway, because no real client ever sends `Host: 127.0.0.2:PORT` and nothing rewrites
//! that header. Narrowing collapses both gaps into one refusal, here, with
//! [`ListenError::NotLoopback`]'s specific message, instead of two disagreeing checks at two
//! layers. IPv6 needed no narrowing to begin with: `Ipv6Addr::is_loopback` is already exactly
//! the single address `::1`, with no wider block underneath it the way IPv4 has one. See
//! `tests::parse_127_0_0_2_is_refused_despite_being_loopback_by_stds_definition` below.
//!
//! Two more decisions this grammar makes that spec §8.1 states only by example:
//!
//! - **The four literals are matched case-sensitively.** `WS://127.0.0.1:1` is not recognized
//!   as `ws://`. RFC 3986 treats a URI *scheme* as case-insensitive, but this is a `--listen`
//!   flag value read off argv, not a browser-typed URL, and every literal in spec §8.1's table
//!   is written lowercase with no note that case should be folded — so an uppercase variant is
//!   simply not one of the four recognized forms, refused exactly like any other unrecognized
//!   string ([`ListenError::Unrecognized`]). [`parse`] stays total either way; revisit if a
//!   real invocation ever needs case-folding.
//! - **`stdio://` and `off` must match exactly.** `stdio:///tmp/x` is not "`stdio://` with a
//!   path" — the one grammar clause that admits a path is `unix://[PATH]`, spelled with the
//!   brackets, and `stdio://` has none, so trailing bytes make it a different, unrecognized
//!   value rather than a lenient prefix match.
//!
//! # Error text (spec §8.1; Done criterion of plan Task 10)
//!
//! Every refusal quotes the exact `--listen` value it was given and names both accepted
//! forms, verbatim: `` `stdio://` or `ws://IP:PORT` with a loopback IP ``.
//! [`ListenError`]'s `Display` is the only place that sentence is assembled, in codex's own
//! style (spec §8.1's worked example, `` unsupported --listen URL `ws://example.com:80`;
//! expected `stdio://` or `ws://IP:PORT` with a loopback IP ``) — extended, per this task's
//! brief, so the `ws://` branch additionally names DNS by name rather than stopping at
//! "unsupported" the way that one-line example does.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

// ---------------------------------------------------------------------------------------
// Endpoint
// ---------------------------------------------------------------------------------------

/// [`parse`]'s success type — the one accepted value, resolved to a concrete address for the
/// `ws://` case (spec §8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endpoint {
    /// `stdio://` — NDJSON over stdin/stdout, unchanged from today (spec §10). The default,
    /// so a bare `hephaestus serve` parses to this.
    Stdio,

    /// `ws://IP:PORT`, already validated as a loopback address. Port `0` requests an
    /// ephemeral port; resolving the port actually bound is `Listener::bind`'s job (plan
    /// Task 11, spec §6.5 step 1), not something this variant tracks.
    Ws(SocketAddr),
}

// ---------------------------------------------------------------------------------------
// ListenError
// ---------------------------------------------------------------------------------------

/// Why a `--listen` value was refused (spec §8.1). Every variant's `Display` quotes the
/// original value and names both accepted forms — see the module doc's "Error text" section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenError {
    /// Not one of the four recognized forms at all: an unrecognized scheme, a
    /// case-mismatched one (`WS://`), or trailing bytes on a literal that admits none
    /// (`stdio:///tmp/x`).
    Unrecognized(String),

    /// `ws://` followed by a remainder that does not parse as a literal
    /// [`std::net::SocketAddr`] — most often a hostname, but also a missing port, a
    /// non-numeric port, or stray whitespace; all of these fail the same parse and share
    /// this one explanation (module doc).
    NotLiteralAddress(String),

    /// `ws://IP:PORT` where `IP` parsed but is not **exactly** `127.0.0.1` or `::1`
    /// (`0.0.0.0`, a LAN address, or — since R1 narrowed this check, review 2026-08-23 — any
    /// other member of the IPv4 `127.0.0.0/8` block such as `127.0.0.2`, which
    /// `std::net::IpAddr::is_loopback` alone would still call loopback; see the module doc).
    NotLoopback(String),

    /// `unix://[PATH]`, with or without a path — refused by name (spec §8.1, §5.1).
    UnixRefused(String),

    /// `off` — refused by name (spec §8.1, §1.4).
    OffRefused(String),
}

impl std::fmt::Display for ListenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ListenError::Unrecognized(value) => write!(
                f,
                "unsupported --listen URL `{value}`; expected `stdio://` or `ws://IP:PORT` with a loopback IP"
            ),
            ListenError::NotLiteralAddress(value) => write!(
                f,
                "unsupported --listen URL `{value}`: the part after `ws://` must be a literal loopback IP and port, not a hostname — a hostname is a thing DNS can move, and the fence's whole job is pinning the authority to a fixed address; expected `stdio://` or `ws://IP:PORT` with a loopback IP"
            ),
            ListenError::NotLoopback(value) => write!(
                f,
                "unsupported --listen URL `{value}`: the address must be exactly `127.0.0.1` or `::1`; expected `stdio://` or `ws://IP:PORT` with a loopback IP"
            ),
            ListenError::UnixRefused(value) => write!(
                f,
                "--listen `{value}` refused: unix domain sockets are not accepted here — filesystem permissions on a socket are a real trust boundary where a loopback TCP port is not, and a browser cannot open a unix socket at all; expected `stdio://` or `ws://IP:PORT` with a loopback IP"
            ),
            ListenError::OffRefused(value) => write!(
                f,
                "--listen `{value}` refused: `off` is incoherent here — codex's listener is a side channel of an interactive session, but ours is the entire job of `serve`; expected `stdio://` or `ws://IP:PORT` with a loopback IP"
            ),
        }
    }
}

impl std::error::Error for ListenError {}

// ---------------------------------------------------------------------------------------
// parse
// ---------------------------------------------------------------------------------------

/// Parses one `--listen` value against spec §8.1's grammar. Total: every input produces an
/// `Ok` or an `Err`, never a panic (plan Task 10's Done criterion) — there is no indexing, no
/// `unwrap`, and the one potentially-panicking-looking step, parsing the `ws://` remainder as
/// a [`SocketAddr`], only ever returns a `Result`.
///
/// Order of the four checks does not affect the outcome for any input — the four literals
/// `stdio://`, `ws://`, `unix://`, `off` share no common prefix with each other except that
/// `ws://` and `unix://` both start with a scheme name, so at most one branch below can ever
/// match a given value.
pub fn parse(value: &str) -> Result<Endpoint, ListenError> {
    if value == "stdio://" {
        return Ok(Endpoint::Stdio);
    }

    if let Some(rest) = value.strip_prefix("ws://") {
        return match rest.parse::<SocketAddr>() {
            Ok(addr) if is_accepted_loopback(addr.ip()) => Ok(Endpoint::Ws(addr)),
            Ok(_not_loopback) => Err(ListenError::NotLoopback(value.to_string())),
            Err(_not_a_literal_address) => Err(ListenError::NotLiteralAddress(value.to_string())),
        };
    }

    if value.starts_with("unix://") {
        return Err(ListenError::UnixRefused(value.to_string()));
    }

    if value == "off" {
        return Err(ListenError::OffRefused(value.to_string()));
    }

    Err(ListenError::Unrecognized(value.to_string()))
}

/// `true` iff `ip` is **exactly** `127.0.0.1` or `::1` (R1, review 2026-08-23) — narrower than
/// [`IpAddr::is_loopback`], whose IPv4 half is the entire `127.0.0.0/8` block. See the module
/// doc's paragraph on why the narrower check is the one Global Constraint 5 and spec §5.4
/// point 1 require. IPv6 needs no such split: [`Ipv6Addr::is_loopback`] is already exactly one
/// address.
fn is_accepted_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::LOCALHOST,
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

// ---------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // -- accepted values (spec §8.1, plan Task 10's test list) --------------------------

    #[test]
    fn parse_stdio_is_accepted() {
        assert_eq!(parse("stdio://"), Ok(Endpoint::Stdio));
    }

    #[test]
    fn parse_ws_loopback_with_port_is_accepted() {
        assert_eq!(
            parse("ws://127.0.0.1:53411"),
            Ok(Endpoint::Ws("127.0.0.1:53411".parse().unwrap()))
        );
    }

    #[test]
    fn parse_ws_loopback_ephemeral_port_is_accepted() {
        assert_eq!(
            parse("ws://127.0.0.1:0"),
            Ok(Endpoint::Ws("127.0.0.1:0".parse().unwrap()))
        );
    }

    #[test]
    fn parse_ws_ipv6_loopback_ephemeral_is_accepted() {
        assert_eq!(
            parse("ws://[::1]:0"),
            Ok(Endpoint::Ws("[::1]:0".parse().unwrap()))
        );
    }

    // -- refused values, each with its exact error text (spec §8.1, plan Task 10) -------

    #[test]
    fn parse_ws_unspecified_is_refused_as_non_loopback() {
        let err = parse("ws://0.0.0.0:8080").unwrap_err();
        assert_eq!(
            err,
            ListenError::NotLoopback("ws://0.0.0.0:8080".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("ws://0.0.0.0:8080"));
        assert!(text.contains("must be exactly `127.0.0.1` or `::1`"));
    }

    #[test]
    fn parse_ws_lan_address_is_refused_as_non_loopback() {
        let err = parse("ws://192.168.1.5:8080").unwrap_err();
        assert_eq!(
            err,
            ListenError::NotLoopback("ws://192.168.1.5:8080".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("ws://192.168.1.5:8080"));
        assert!(text.contains("must be exactly `127.0.0.1` or `::1`"));
    }

    #[test]
    fn parse_ws_hostname_localhost_is_refused_and_names_dns() {
        let err = parse("ws://localhost:8080").unwrap_err();
        assert_eq!(
            err,
            ListenError::NotLiteralAddress("ws://localhost:8080".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("ws://localhost:8080"));
        assert!(text.contains("DNS"), "message must name DNS: {text:?}");
    }

    #[test]
    fn parse_ws_hostname_example_com_is_refused() {
        // spec §8.1's own worked example value. The design doc's literal illustration text
        // for this exact value does not mention DNS; this task's brief overrides that and
        // requires the DNS mention regardless (see the module doc's "Error text" section) —
        // flagged in the report as a place the two documents disagree.
        let err = parse("ws://example.com:80").unwrap_err();
        assert_eq!(
            err,
            ListenError::NotLiteralAddress("ws://example.com:80".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("ws://example.com:80"));
        assert!(text.contains("DNS"));
        assert!(text.contains("`stdio://`"));
        assert!(text.contains("`ws://IP:PORT`"));
        assert!(text.contains("loopback IP"));
    }

    #[test]
    fn parse_unix_with_path_is_refused_by_name() {
        let err = parse("unix:///tmp/h.sock").unwrap_err();
        assert_eq!(
            err,
            ListenError::UnixRefused("unix:///tmp/h.sock".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("unix:///tmp/h.sock"));
        assert!(text.contains("filesystem permissions"));
        assert!(text.contains("browser"));
    }

    #[test]
    fn parse_bare_unix_is_refused_by_name_with_the_same_reason() {
        let err = parse("unix://").unwrap_err();
        assert_eq!(err, ListenError::UnixRefused("unix://".to_string()));
        let text = err.to_string();
        assert!(text.contains("unix://"));
        assert!(text.contains("filesystem permissions"));
        assert!(text.contains("browser"));
    }

    #[test]
    fn parse_off_is_refused_by_name() {
        let err = parse("off").unwrap_err();
        assert_eq!(err, ListenError::OffRefused("off".to_string()));
        let text = err.to_string();
        assert!(text.contains("incoherent"));
    }

    #[test]
    fn parse_garbage_is_refused() {
        let err = parse("banana").unwrap_err();
        assert_eq!(err, ListenError::Unrecognized("banana".to_string()));
    }

    // -- adversarial cases beyond the plan's list ----------------------------------------

    #[test]
    fn parse_ws_scheme_with_nothing_after_is_refused() {
        assert!(matches!(
            parse("ws://").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_ws_empty_host_is_refused() {
        assert!(matches!(
            parse("ws://:8080").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_ws_missing_port_is_refused() {
        assert!(matches!(
            parse("ws://127.0.0.1").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_ws_port_out_of_range_is_refused() {
        assert!(matches!(
            parse("ws://127.0.0.1:99999").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_ws_port_with_leading_plus_is_refused() {
        assert!(matches!(
            parse("ws://127.0.0.1:+80").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_ws_port_with_embedded_space_is_refused() {
        assert!(matches!(
            parse("ws://127.0.0.1: 8080").unwrap_err(),
            ListenError::NotLiteralAddress(_)
        ));
    }

    #[test]
    fn parse_scheme_is_case_sensitive() {
        // Deliberate: see the module doc's "Two more decisions" section.
        assert_eq!(
            parse("WS://127.0.0.1:1").unwrap_err(),
            ListenError::Unrecognized("WS://127.0.0.1:1".to_string())
        );
    }

    #[test]
    fn parse_stdio_with_trailing_path_is_refused() {
        // Deliberate: `stdio://` has no `[PATH]` clause in spec §8.1's grammar, unlike
        // `unix://[PATH]`, so trailing bytes make this a different, unrecognized value.
        assert_eq!(
            parse("stdio:///tmp/x").unwrap_err(),
            ListenError::Unrecognized("stdio:///tmp/x".to_string())
        );
    }

    #[test]
    fn parse_127_0_0_2_is_refused_despite_being_loopback_by_stds_definition() {
        // std's IPv4 `is_loopback` is the whole 127.0.0.0/8 block, but R1 (review 2026-08-23)
        // narrows this parser to exactly `127.0.0.1` / `::1` — see the module doc for why:
        // Global Constraint 5 / spec §5.4 point 1 bind `127.0.0.1` (or `::1`, Amendment A19)
        // only, `Listener::bind` (Task 11) would refuse anything else with a typed error, and
        // `fence::is_accepted_host` never recognizes `127.0.0.2` as an accepted `Host` either.
        let err = parse("ws://127.0.0.2:53411").unwrap_err();
        assert_eq!(
            err,
            ListenError::NotLoopback("ws://127.0.0.2:53411".to_string())
        );
        let text = err.to_string();
        assert!(text.contains("ws://127.0.0.2:53411"));
        assert!(
            text.contains("`127.0.0.1`") && text.contains("`::1`"),
            "message must state the exact two accepted literals: {text:?}"
        );
    }

    // -- the message contract, checked once across every refused case above -------------

    #[test]
    fn every_refusal_quotes_the_value_and_names_both_accepted_forms() {
        let refused = [
            "ws://0.0.0.0:8080",
            "ws://192.168.1.5:8080",
            "ws://127.0.0.2:53411",
            "ws://localhost:8080",
            "ws://example.com:80",
            "unix:///tmp/h.sock",
            "unix://",
            "off",
            "banana",
            "ws://",
            "ws://:8080",
            "ws://127.0.0.1",
            "ws://127.0.0.1:99999",
            "ws://127.0.0.1:+80",
            "ws://127.0.0.1: 8080",
            "WS://127.0.0.1:1",
            "stdio:///tmp/x",
        ];
        for value in refused {
            let text = parse(value).expect_err("value must be refused").to_string();
            assert!(
                text.contains(value),
                "{value:?}: message does not quote it verbatim: {text:?}"
            );
            assert!(
                text.contains("`stdio://`"),
                "{value:?}: message omits the `stdio://` form: {text:?}"
            );
            assert!(
                text.contains("`ws://IP:PORT`"),
                "{value:?}: message omits the `ws://IP:PORT` form: {text:?}"
            );
            assert!(
                text.contains("loopback"),
                "{value:?}: message omits 'loopback': {text:?}"
            );
        }
    }

    // -- totality: a battery of hostile inputs, none of which may panic -----------------

    #[test]
    fn parse_never_panics() {
        let inputs = [
            "",
            " ",
            "ws://",
            "ws://:",
            "ws://[",
            "ws://]",
            "ws://[::1",
            "ws://999.999.999.999:80",
            "unix",
            "stdio",
            "stdio:/",
            "off ",
            " off",
            "OFF",
            "Off",
            "\0",
            "ws://127.0.0.1:1\0",
            "\u{1F980}://127.0.0.1:1",
            "ws://127.0.0.1:1:2:3",
            "unix://\0",
            "STDIO://",
            "Ws://127.0.0.1:1",
            "ws://\u{0}",
            &"ws://127.0.0.1:1".repeat(10_000),
        ];
        for input in inputs {
            // The assertion is that `parse` returns at all; most of these outcomes are
            // already pinned, deliberately, by the more specific tests above.
            let _ = parse(input);
        }
    }
}
