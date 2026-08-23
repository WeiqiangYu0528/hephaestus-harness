//! The Host / `Sec-Fetch-Site` / `Origin` DNS-rebinding gate (spec `docs/design/gateway-
//! crate.md` §5.4, rationale at §5.1; module map §1.3; plan `docs/plans/gateway-crate-
//! plan.md` Task 5).
//!
//! [`decide`] is a pure function of an already-parsed [`RequestHead`] and a [`FenceConfig`]:
//! no IO, no clock, and — deliberately, permanently — no `&auth::Secret` parameter. Spec
//! §4.1 applies this fence to **every** request, the WebSocket upgrade and a static asset
//! alike, immediately after parsing and **before** routing — the fence is the only check
//! that precedes routing, because a rejected request must never reach an asset lookup (§4.1
//! step 4). `auth::check` runs *after* routing, because the carrier it checks against is
//! chosen by which route matched (spec §5.3, §6.4; Amendment A16) — but it still runs
//! strictly after this module, and never without it: `decide`'s only success value is
//! [`Fenced`], a zero-sized token with no public constructor, and `auth::check` requires a
//! `&Fenced` as its own first argument (`auth.rs`). A rebinding attack that cannot pass the
//! fence therefore cannot reach the secret comparison at all — not by caller discipline, but
//! because there is no way to call `auth::check` without first holding a value only
//! [`decide`] can hand out.
//!
//! This module also never emits a response. Its only outputs are [`Fenced`] and [`Verdict`],
//! so "no `Access-Control-Allow-Origin` is ever emitted" (spec §5.4 point 4, §7.5) is
//! structural too: there is no `Write`r in scope for a future caller to accidentally hand one
//! to. This is an `Origin` allowlist, not CORS.
//!
//! # Order (spec §5.4)
//!
//! 1. **Bind address** — not this module. `Listener::bind` refuses any non-loopback bind with
//!    a typed error (Task 11); by the time a `RequestHead` exists at all, the socket it
//!    arrived on was already loopback-only.
//! 2. **`Host`** must be present and match `127.0.0.1:{port}`, `localhost:{port}` (matched
//!    case-insensitively, RFC 7230 §2.7.3 — the only one of the three literals with letters
//!    in it), or `[::1]:{port}` for [`FenceConfig::port`] — this listener's actual bound
//!    port, never a port the client merely claims. Missing, unparsable, or anything else
//!    refuses, unconditionally: this is the DNS-rebinding gate itself, and it runs regardless
//!    of what the other two headers say.
//! 3. **`Sec-Fetch-Site`**, if present, must not carry the token `cross-site` — split on `,`,
//!    each piece trimmed and compared case-insensitively (the same list-valued-header
//!    treatment `http.rs`'s `header_has_token` already gives `Connection`/`Upgrade`, RFC 7230
//!    §7). Fetch Metadata defines exactly four lowercase values and the header is
//!    `Sec-`-prefixed so no page script can set it, so a case-insensitive, list-aware match
//!    refuses nothing a real browser could ever send — and on a tie, a security check should
//!    fail closed rather than fail open on a spelling nobody ruled on.
//! 4. **`Origin`**, if present, must equal `http://` followed by the exact accepted `Host`,
//!    or [`FenceConfig::dev_origin`]'s value verbatim. Absent passes: a non-browser client
//!    (the TUI, `curl`) sends none, and step 2 already bound the request to a loopback host
//!    claim a browser cannot spoof on an upgrade. `dev_origin` itself is never treated as a
//!    match when it is `null`, `*`, or empty, even if a caller configured one of those values
//!    — refused in [`decide`] as defence in depth, because `Origin: null` is exactly what a
//!    browser sends for a sandboxed iframe or a `data:`/`file:` document, so admitting the
//!    literal string `"null"` as a configured `--dev-origin` would open the fence to any site
//!    able to open one — which is every site (Task 14's flag parser should also refuse these
//!    three by name, with a message; this module's own refusal does not depend on it).
//!
//! Each step gates the ones after it — [`decide`] checks `Host` first and refuses immediately
//! if it fails, so `Sec-Fetch-Site` and `Origin` are only ever evaluated once `Host` has
//! already passed. A request is never admitted by an `Origin` or `Sec-Fetch-Site` check
//! alone; a request that fails `Sec-Fetch-Site` is refused even if `Origin` is entirely
//! absent (the cross-site-image/script-load shape: a "simple" request carries
//! `Sec-Fetch-Site: cross-site` but no `Origin` at all, so `Origin`-absence-passes must not be
//! the only line of defense).
//!
//! # What a refusal does not say
//!
//! Every refusal looks identical from the outside: the [`Verdict::Refuse`] in `decide`'s
//! `Err` arm carries no detail about which of the three checks failed. The caller (Task 11)
//! is the one that logs the failed check to the daemon log, with the peer port and no header
//! values (spec §5.5) — it learns which check failed from its own call sequence around
//! `decide`, never from this type. The response to the *peer* never says more than
//! `403 Forbidden` / body `forbidden` either way (spec §5.5, `http.rs`'s `write_403`).

use crate::http::{RequestHead, header_has_token};

// ---------------------------------------------------------------------------------------
// FenceConfig
// ---------------------------------------------------------------------------------------

/// What [`decide`] needs to know beyond the request itself (spec §5.4, §7.5). Both fields are
/// runtime-supplied — the bound port is only known once `Listener::bind` (Task 11) succeeds,
/// and `dev_origin` is only known once CLI flags are parsed — so neither belongs in
/// `config.rs` as a `pub const`: Global Constraint 8's provenance rule is for invented or
/// peer-sourced thresholds, not values that differ from one run of the daemon to the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FenceConfig {
    /// This listener's actual bound TCP port — the `PORT` in `127.0.0.1:PORT`,
    /// `localhost:PORT`, `[::1]:PORT` (spec §5.4 point 2). Always the port this process
    /// itself bound, never a port a client's `Host` header merely claims.
    pub port: u16,

    /// The single additional `Origin` value `--dev-origin` admits (spec §7.5), for running
    /// Vite's own dev server on its own port — `None` in the default configuration. Exactly
    /// one value, never a list and never a wildcard: [`decide`] compares it with `==`, not a
    /// pattern match, so widening the fence is something someone typed on the command line,
    /// not a shape this type can express by accident.
    pub dev_origin: Option<String>,
}

// ---------------------------------------------------------------------------------------
// Verdict
// ---------------------------------------------------------------------------------------

/// The shape of a refusal (spec §5.4, §5.5) — and, per plan Task 6, `auth::check`'s refusal
/// too: both share this one detail-free type in their `Err` arm rather than each inventing
/// its own. See the module doc's "What a refusal does not say" for why there is no third
/// variant and no attached reason.
///
/// Success is no longer represented by `Verdict::Allow` (Amendment A16, M3c): [`decide`] and
/// `auth::check` each return their own zero-sized witness ([`Fenced`], `auth::Authenticated`)
/// on success instead, so a caller cannot reach the next stage without holding proof the
/// previous one actually ran. `Allow` is kept — this type's shape does not change, and its
/// opacity in the `Err` arm is exactly as before — but neither producer in this crate
/// constructs it any more; a future caller matching on `Verdict` should not expect to see it
/// coming out of `decide` or `check`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Kept for the type's shape (see the doc above); no longer constructed by [`decide`] or
    /// `auth::check`. A caller that reached the next stage did so by holding a `Fenced` or
    /// `Authenticated` witness, not by matching this variant.
    Allow,

    /// The request must be refused: `403 Forbidden`, `Connection: close`, `Content-Type:
    /// text/plain`, body exactly `forbidden` (spec §5.5) — the caller's job, not this
    /// module's; `fence.rs` imports nothing from `http.rs`'s response writers.
    Refuse,
}

// ---------------------------------------------------------------------------------------
// Fenced
// ---------------------------------------------------------------------------------------

/// Proof that [`decide`] returned `Ok` for some request (Amendment A16, M3c). Zero-sized, and
/// its one field is private, so nothing outside this module can construct one — the only way
/// anywhere in the crate, including tests and every future caller, to obtain a `Fenced` is
/// for this module's own `decide` to hand one out. `auth::check` requires a `&Fenced` as its
/// first parameter, which turns "call `auth::check` before the fence has run" from a
/// documented-but-unenforced ordering rule into a compile error.
///
/// `Fenced` does not remember *which* request it was minted for, so it proves the fence ran
/// and passed somewhere upstream, not that it passed for the exact head a caller later hands
/// to `check` — an ordering guarantee, not a per-value one. That is the failure mode this fix
/// closes (a caller that skips or reorders the fence entirely); it is not a guarantee that no
/// caller could misuse by, say, checking one request's fence and another's secret. See the
/// module doc.
#[derive(Debug)]
pub struct Fenced(());

impl Fenced {
    /// Test-only escape hatch. Every real `Fenced` is minted by [`decide`] returning `Ok`,
    /// but `auth::check`'s own unit tests exist to test the secret comparison in isolation
    /// from the fence, not to re-derive a request head that also happens to satisfy
    /// `decide`'s Host/Origin rules. `pub(crate)` plus `#[cfg(test)]` together mean this is
    /// reachable from `auth.rs`'s test module and compiled into nothing that ships.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Fenced(())
    }
}

// ---------------------------------------------------------------------------------------
// decide
// ---------------------------------------------------------------------------------------

/// Applies the Host / `Sec-Fetch-Site` / `Origin` gate to one already-parsed request (spec
/// §5.4 points 2-4; point 1 is Task 11's). Pure, and safe to call speculatively or more than
/// once: it reads only `head` and `config` and has no other effect.
///
/// **Callers must invoke this before routing** (spec §4.1 step 4) — the fence is the only
/// check that precedes routing, because a rejected request must never reach an asset lookup.
/// Unlike the old caller-discipline version of this rule, "before `auth::check`" is no longer
/// something a caller can get wrong by accident: [`Fenced`] has no public constructor, so the
/// only way to obtain one is for this function to return `Ok`, and `auth::check` cannot be
/// called without one (Amendment A16). See the module doc.
pub fn decide(head: &RequestHead, config: &FenceConfig) -> Result<Fenced, Verdict> {
    // Step 2 (spec §5.4 point 2): Host must be present and match one of the three accepted
    // forms for this listener's actual port. Unconditional, and evaluated before anything
    // else below is even looked at.
    let host = match head.header("Host") {
        Some(host) if is_accepted_host(host, config.port) => host,
        _ => return Err(Verdict::Refuse),
    };

    // Step 3 (point 3): Sec-Fetch-Site. Refuses iff the token `cross-site` appears anywhere
    // in a comma-separated list, matched case-insensitively — S1: `==` against the bare
    // literal missed both case variation and the comma-list shape RFC 7230 §7 requires
    // list-valued headers to be read as. Shares `http.rs`'s own list-token helper rather than
    // a second copy of the same logic.
    if header_has_token(head, "Sec-Fetch-Site", "cross-site") {
        return Err(Verdict::Refuse);
    }

    // Step 4 (point 4): Origin. Absent passes outright. Present must equal "http://" + the
    // Host just accepted, or the one configured --dev-origin value, verbatim — never a
    // prefix, never a pattern, never a list, and never widened by anything Host-related.
    // S3: a configured dev_origin of "null", "*", or "" is never treated as a match, even
    // though Task 14's flag parser is the primary place that should refuse them.
    if let Some(origin) = head.header("Origin") {
        let same_origin = format!("http://{host}");
        let is_dev_origin = config
            .dev_origin
            .as_deref()
            .is_some_and(|dev| is_safe_dev_origin(dev) && dev == origin);
        if origin != same_origin && !is_dev_origin {
            return Err(Verdict::Refuse);
        }
    }

    Ok(Fenced(()))
}

/// `false` for the three values S3 refuses as a configured [`FenceConfig::dev_origin`] even
/// though a correct `--dev-origin` flag parser (Task 14) should never let them through:
/// `"null"` (what a browser sends as `Origin` for a sandboxed iframe or a `data:`/`file:`
/// document — admitting it as a configured value would open the fence to any site able to
/// open one), `"*"` (a wildcard has no meaning here; this is an allowlist of one value, never
/// a pattern), and `""` (an empty configured value paired with an empty `Origin` header must
/// not be treated as "they match"). Every other value, however unusual, is a caller's
/// explicit choice and not this function's to second-guess.
fn is_safe_dev_origin(dev_origin: &str) -> bool {
    !matches!(dev_origin, "null" | "*" | "")
}

/// `true` if `host_header` is `127.0.0.1:{port}`, `localhost:{port}`, or `[::1]:{port}` —
/// nothing else — compared case-insensitively (S2: RFC 7230 §2.7.3 makes `Host` comparison
/// case-insensitive; the URL Standard's lowercasing is a *browser-parsing* rule, not a wire
/// guarantee — `curl http://LOCALHOST:PORT/` sends `Host: LOCALHOST:PORT` verbatim, confirmed
/// against a raw socket with curl 8.7.1). Case-insensitivity only ever affects the letters in
/// `localhost`; the two IP-literal forms contain none, so it costs nothing there, and the
/// port digits are still matched exactly regardless — `LOCALHOST` on the wrong port still
/// refuses. Built from three known-good literals and compared whole-string, never a bespoke
/// parse-then-validate over attacker-controlled bytes: every trap below is refused for free
/// by equality alone, with no dedicated code for any of them.
///
/// - **A port that is a prefix of the real one, or the real one is a prefix of it** (`:5341`
///   or `:534111` against a real `:53411`) — neither equals the literal.
/// - **A trailing dot** (`localhost.:53411`) — DNS treats a trailing dot as "already fully
///   qualified", but this check does no DNS resolution and no normalization; it is simply not
///   the literal.
/// - **An IPv6 form without brackets** (`::1:53411`) — genuinely ambiguous (RFC 3986 requires
///   the brackets specifically so the address's own colons cannot be confused with the port
///   separator); not the bracketed literal, refused, with no attempt made to disambiguate it.
/// - **Userinfo** (`user:pass@127.0.0.1:53411`) — RFC 7230 §5.4 forbids userinfo in `Host`;
///   not the literal, refused.
/// - **A `Host` with a path** (`127.0.0.1:53411/x`) — `Host` never carries a path; not the
///   literal, refused.
/// - **An empty `Host`** (header present, value zero-length) — not the literal, refused.
/// - **Whitespace** surviving inside the value after `http.rs`'s `parse_header_line` builds
///   this header's `(name, value)` pair — its own leading/trailing OWS trim runs once, at
///   parse time, not inside [`RequestHead::header`] on every lookup (e.g.
///   `127.0.0.1: 53411`, a space between the inner colon and the port) — not the literal,
///   refused.
fn is_accepted_host(host_header: &str, port: u16) -> bool {
    host_header.eq_ignore_ascii_case(&format!("127.0.0.1:{port}"))
        || host_header.eq_ignore_ascii_case(&format!("localhost:{port}"))
        || host_header.eq_ignore_ascii_case(&format!("[::1]:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HeadError, parse_head};

    /// Builds a `RequestHead` for `GET /rpc` with exactly the given headers, by going through
    /// the real [`parse_head`] rather than constructing the struct by hand — every fence test
    /// below therefore exercises the same production path bytes take (spec §4.1's parser,
    /// then this module's `decide`), and never asserts anything about a `RequestHead` shape
    /// the real parser could not itself produce.
    fn head(headers: &[(&str, &str)]) -> RequestHead {
        let mut raw = String::from("GET /rpc HTTP/1.1\r\n");
        for (name, value) in headers {
            raw.push_str(name);
            raw.push_str(": ");
            raw.push_str(value);
            raw.push_str("\r\n");
        }
        raw.push_str("\r\n");
        parse_head(raw.as_bytes()).expect("test request head must be well-formed")
    }

    /// This suite's fence config throughout: bound port `53411` (spec §12's own worked
    /// examples use this port), no `--dev-origin`.
    fn config() -> FenceConfig {
        FenceConfig {
            port: 53411,
            dev_origin: None,
        }
    }

    // -----------------------------------------------------------------------------------
    // Host — the three accepted forms
    // -----------------------------------------------------------------------------------

    #[test]
    fn host_127_0_0_1_with_matching_port_passes() {
        let request = head(&[("Host", "127.0.0.1:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn host_localhost_with_matching_port_passes() {
        let request = head(&[("Host", "localhost:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn host_bracketed_ipv6_loopback_with_matching_port_passes() {
        let request = head(&[("Host", "[::1]:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    // -----------------------------------------------------------------------------------
    // Host — absence and the wrong domain (spec §13.1's named cases)
    // -----------------------------------------------------------------------------------

    #[test]
    fn host_missing_refuses() {
        let request = head(&[]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_absent_refuses_even_when_origin_looks_fine() {
        // Ordering: Host is checked first and unconditionally (spec §5.4 point 2). A request
        // cannot talk its way past a missing Host with a plausible-looking Origin.
        let request = head(&[("Origin", "http://127.0.0.1:53411")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_naming_an_unrelated_domain_refuses_and_this_test_constructs_no_secret_at_all() {
        // spec §13.1 / plan Task 5: "Host: evil.com fails even with a good secret." decide's
        // own signature is `fn decide(&RequestHead, &FenceConfig) -> Verdict` — there is no
        // `&Secret` parameter to pass a good one to, and this test file never imports
        // `crate::auth` or constructs anything secret-shaped. That is the honest way to
        // demonstrate the claim: the fence cannot be bypassed by a correct secret because it
        // never sees one.
        let request = head(&[("Host", "evil.com")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    // -----------------------------------------------------------------------------------
    // Host — the parsing traps, each decided and pinned individually
    // -----------------------------------------------------------------------------------

    #[test]
    fn host_port_shorter_than_real_refuses() {
        // The real port (53411) with its last digit missing — a prefix of the accepted port.
        let request = head(&[("Host", "127.0.0.1:5341")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_port_longer_than_real_refuses() {
        // The real port (53411) with an extra trailing digit — the accepted port is a prefix
        // of this one.
        let request = head(&[("Host", "127.0.0.1:534111")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_trailing_dot_refuses() {
        let request = head(&[("Host", "localhost.:53411")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_uppercase_localhost_passes() {
        // S2: RFC 7230 §2.7.3 makes Host comparison case-insensitive, and curl 8.7.1 sends
        // `Host: LOCALHOST:PORT` verbatim for `curl http://LOCALHOST:PORT/` — a real,
        // observed sender, not merely a hypothetical one. See `is_accepted_host`'s doc.
        let request = head(&[("Host", "LOCALHOST:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn host_uppercase_localhost_on_the_wrong_port_still_refuses() {
        // S2's fix is case-insensitivity on the letters, not leniency on the port: the
        // uppercase spelling must not smuggle a port mismatch past the check.
        let request = head(&[("Host", "LOCALHOST:9999")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_ipv6_without_brackets_refuses() {
        let request = head(&[("Host", "::1:53411")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_with_userinfo_refuses() {
        let request = head(&[("Host", "user:pass@127.0.0.1:53411")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_with_path_refuses() {
        let request = head(&[("Host", "127.0.0.1:53411/etc")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_empty_value_refuses() {
        // Present, but zero-length — distinct from absent entirely (`host_missing_refuses`).
        let request = head(&[("Host", "")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn host_with_internal_whitespace_refuses() {
        // A space that survives `http.rs`'s `parse_header_line`'s leading/trailing OWS trim
        // (not `RequestHead::header`'s — that method does no trimming of its own) because it
        // sits in the middle of the value, between the inner colon and the port.
        let request = head(&[("Host", "127.0.0.1: 53411")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    // -----------------------------------------------------------------------------------
    // Host — two Host headers never reach `decide` at all (Task 3's job, pinned honestly)
    // -----------------------------------------------------------------------------------

    #[test]
    fn duplicate_host_headers_never_produce_a_request_head_for_decide_to_see() {
        // Task 3's `parse_head` already 400s a duplicate Host (http.rs, spec §4.1 step 2)
        // before `fence::decide` is ever reachable. The honest way to pin "two Host headers
        // never reach decide" is to show `parse_head` refuses them — not to hand-build a
        // `RequestHead` with two Host entries (a shape the real parser can never produce) and
        // assert something about `decide`'s behaviour on it.
        let result =
            parse_head(b"GET /rpc HTTP/1.1\r\nHost: 127.0.0.1:53411\r\nHost: evil.com\r\n\r\n");
        assert!(
            matches!(result, Err(HeadError::Malformed(_))),
            "a duplicate Host must be refused by parse_head itself, before any RequestHead \
             exists for fence::decide to be called with"
        );
    }

    // -----------------------------------------------------------------------------------
    // Sec-Fetch-Site
    // -----------------------------------------------------------------------------------

    #[test]
    fn sec_fetch_site_cross_site_refuses() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "cross-site"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn sec_fetch_site_same_origin_passes() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "same-origin"),
        ]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn sec_fetch_site_same_site_passes() {
        let request = head(&[("Host", "127.0.0.1:53411"), ("Sec-Fetch-Site", "same-site")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn sec_fetch_site_none_value_passes() {
        // The Fetch Metadata literal value `none` (user-initiated navigation), not Rust's
        // `Option::None` — the header is present with the four-byte value `"none"`.
        let request = head(&[("Host", "127.0.0.1:53411"), ("Sec-Fetch-Site", "none")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn sec_fetch_site_absent_passes() {
        let request = head(&[("Host", "127.0.0.1:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn sec_fetch_site_mixed_case_is_refused() {
        // S1: `Sec-Fetch-Site` is a forbidden header name a page's own script cannot set, and
        // Fetch Metadata defines exactly four lowercase values — a real browser never sends
        // anything else. That argues FOR case-insensitive matching, not against it: since
        // only the lowercase spelling is legitimate, refusing every spelling that
        // case-insensitively equals "cross-site" refuses nothing a real browser could send
        // and costs nothing. The old `==` let a differently-cased value slip through Allow;
        // a security check should fail closed on a tie, not fail open on one.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "Cross-Site"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn sec_fetch_site_all_uppercase_is_refused() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "CROSS-SITE"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn sec_fetch_site_comma_list_containing_cross_site_is_refused() {
        // S1's second gap: `==` against the bare literal also admitted any comma-separated
        // list merely *containing* "cross-site" as one element — a shape nobody had ruled on.
        // RFC 7230 §7 treats this as a list-valued header, so "cross-site" appearing anywhere
        // in the list must refuse, matching `http.rs`'s own `header_has_token` treatment of
        // `Connection`/`Upgrade`.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "cross-site, same-origin"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn sec_fetch_site_comma_list_with_cross_site_last_is_refused() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "same-origin, cross-site"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn cross_site_sec_fetch_site_refuses_even_when_origin_is_absent() {
        // The scenario Sec-Fetch-Site exists to catch on its own: a cross-site <img>/<script>
        // load is a "simple" request that carries Sec-Fetch-Site: cross-site but no Origin
        // header at all. An absent Origin alone would pass (spec §5.4 point 4) — this must
        // not, and this is why the check runs independently and before Origin.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "cross-site"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    // -----------------------------------------------------------------------------------
    // Origin
    // -----------------------------------------------------------------------------------

    #[test]
    fn origin_absent_passes() {
        let request = head(&[("Host", "127.0.0.1:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn origin_matching_accepted_host_passes() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "http://127.0.0.1:53411"),
        ]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn origin_matching_localhost_form_passes() {
        let request = head(&[
            ("Host", "localhost:53411"),
            ("Origin", "http://localhost:53411"),
        ]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn origin_matching_bracketed_ipv6_form_passes() {
        let request = head(&[("Host", "[::1]:53411"), ("Origin", "http://[::1]:53411")]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn origin_mismatched_refuses() {
        let request = head(&[("Host", "127.0.0.1:53411"), ("Origin", "http://evil.com")]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn origin_wrong_scheme_refuses() {
        // Must equal "http://" + Host exactly — https is a different literal, not merely a
        // "more secure" variant to be lenient about.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "https://127.0.0.1:53411"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn origin_with_trailing_slash_refuses() {
        // A real Origin header never carries a trailing slash; this pins that decide performs
        // no normalization that would accidentally tolerate one.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "http://127.0.0.1:53411/"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    // -----------------------------------------------------------------------------------
    // --dev-origin
    // -----------------------------------------------------------------------------------

    #[test]
    fn dev_origin_admits_its_configured_value() {
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("http://localhost:5173".to_string()),
        };
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "http://localhost:5173"),
        ]);
        assert!(decide(&request, &cfg).is_ok());
    }

    #[test]
    fn dev_origin_refuses_a_different_origin_even_when_one_is_configured() {
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("http://localhost:5173".to_string()),
        };
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "http://localhost:9999"),
        ]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn no_dev_origin_configured_refuses_an_origin_that_would_otherwise_be_a_dev_origin() {
        // `config()` carries `dev_origin: None`: nothing is admitted beyond the Host-derived
        // origin unless a flag explicitly named it.
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Origin", "http://localhost:5173"),
        ]);
        assert_eq!(decide(&request, &config()).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn dev_origin_is_not_a_wildcard() {
        // A literal "*" (or any other value) is never admitted merely because *some*
        // dev_origin is configured: the allowlist is exactly one string, compared with `==`,
        // never a pattern.
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("http://localhost:5173".to_string()),
        };
        let request = head(&[("Host", "127.0.0.1:53411"), ("Origin", "*")]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn dev_origin_does_not_widen_the_host_check() {
        // spec §7.5: "--dev-origin ... does not widen Host." The dev server's own host:port
        // (a different port than the daemon's bound port) must still fail the Host check even
        // though it is the exact value --dev-origin admits on the Origin axis alone.
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("http://localhost:5173".to_string()),
        };
        let request = head(&[
            ("Host", "localhost:5173"), // Vite's own port, not the daemon's bound port
            ("Origin", "http://localhost:5173"),
        ]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn dev_origin_null_does_not_disable_the_fence() {
        // S3: `--dev-origin null` in a shell alias must not open the fence to every site that
        // can open a sandboxed iframe or a data:/file: document — both send `Origin: null`.
        // Refused as defence in depth even though Task 14's flag parser is the primary place
        // this should be caught, by name, with a message.
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("null".to_string()),
        };
        let request = head(&[("Host", "127.0.0.1:53411"), ("Origin", "null")]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn dev_origin_empty_string_does_not_match_an_empty_origin() {
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some(String::new()),
        };
        let request = head(&[("Host", "127.0.0.1:53411"), ("Origin", "")]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    #[test]
    fn dev_origin_wildcard_configured_value_is_never_a_match() {
        // The `*` case from the other direction: even if `--dev-origin` were somehow
        // configured to the literal "*", it must not act as a wildcard against an `Origin`
        // that also happens to be "*" (dev_origin_is_not_a_wildcard, above, pins the more
        // common direction — an unrelated dev_origin against a "*" Origin).
        let cfg = FenceConfig {
            port: 53411,
            dev_origin: Some("*".to_string()),
        };
        let request = head(&[("Host", "127.0.0.1:53411"), ("Origin", "*")]);
        assert_eq!(decide(&request, &cfg).unwrap_err(), Verdict::Refuse);
    }

    // -----------------------------------------------------------------------------------
    // Combined properties
    // -----------------------------------------------------------------------------------

    #[test]
    fn fully_legitimate_request_passes() {
        let request = head(&[
            ("Host", "127.0.0.1:53411"),
            ("Sec-Fetch-Site", "same-origin"),
            ("Origin", "http://127.0.0.1:53411"),
        ]);
        assert!(decide(&request, &config()).is_ok());
    }

    #[test]
    fn verdict_is_uniform_regardless_of_path_or_method() {
        // The fence runs before routing (spec §4.1 step 4) and applies identically to the
        // WebSocket upgrade and to a static asset (spec §5.4's own "upgrade and asset
        // alike"). decide never looks at method or path, so varying them must never change
        // the verdict.
        let good = head(&[("Host", "127.0.0.1:53411")]);
        let bad = head(&[("Host", "evil.com")]);

        for (method, path) in [("GET", "/rpc"), ("GET", "/assets/app.js"), ("POST", "/rpc")] {
            let mut good_variant = good.clone();
            good_variant.method = method.to_string();
            good_variant.path = path.to_string();
            good_variant.target = path.to_string();
            assert!(decide(&good_variant, &config()).is_ok());

            let mut bad_variant = bad.clone();
            bad_variant.method = method.to_string();
            bad_variant.path = path.to_string();
            bad_variant.target = path.to_string();
            assert_eq!(
                decide(&bad_variant, &config()).unwrap_err(),
                Verdict::Refuse
            );
        }
    }
}
