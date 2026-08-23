//! `Secret` (mint, redacted `Debug`, constant-time equality), `auth::check`, and the two
//! carriers that check it — `Sec-WebSocket-Protocol` on `/rpc`, `Authorization: Bearer` on
//! `/healthz` (spec §5.2, §5.3, §6.4; module map spec §1.3; plan Task 6).
//!
//! `Secret` has a hand-written [`Debug`](fmt::Debug) that always prints `Secret(<redacted>)`
//! and deliberately has **no `Display` impl** — `format!("{secret}")` does not compile, only
//! `format!("{secret:?}")` does, and that path is redacted. Nor does it derive `Serialize`:
//! whatever writes it into the daemon registry record (spec §5.2, §6.2 — `registry.rs`, Task
//! 9) does so through [`Secret::to_registry_hex`], an explicit, deliberately-named
//! conversion, never through a blanket impl on `Secret` itself. Exactly one function in this
//! module turns the secret into a `String`: [`Secret::to_registry_hex`] — named so
//! `grep -rn 'to_registry_hex' crates/` is the complete list of places that happens, anywhere
//! in the crate (M2, review 2026-08-23). [`Secret::hex`] is the byte-array-returning
//! primitive both it and the constant-time comparison build on, and stays private for the
//! reason it always was: nothing outside this module needs the raw bytes.
//! [`Secret::from_registry_hex`] is the inverse, for reading a record back (Task 9) before
//! `client::connect` (Task 13); it *consumes* a `&str`, and produces none.
//!
//! `check`'s signature now requires proof the fence already ran — an unnamed `&fence::Fenced`
//! first parameter — and returns its own `Authenticated` witness on success instead of a bare
//! `Verdict::Allow` (Amendment A16, M3c). See the module doc's neighbor in `fence.rs` for why:
//! the ordering "fence, then route, then this module's `check`" used to be caller discipline
//! only, and is now enforced by the type checker.
//!
//! **Equality is deliberately not `#[derive(PartialEq)]`.** A derived `[u8; N]` comparison is
//! free to short-circuit at the first differing byte (and a `Secret`-vs-`Secret` comparison
//! is not even the operation `auth::check` needs — the incoming value is always a `&str` off
//! the wire). The one comparison this module performs — a candidate hex string against the
//! secret's own rendering — goes through [`Secret::matches_hex`], which never returns early
//! once both sides are known to be the same length.
//!
//! **Case sensitivity, decided and documented (not left implicit):** RFC 6455 leaves
//! subprotocol-name comparison to the application, so this module picks one rule and applies
//! it uniformly. Both the `hephaestus.v1` token and the `hephaestus.auth.` prefix are matched
//! byte-for-byte — `HEPHAESTUS.V1` or `Hephaestus.Auth.<hex>` is indistinguishable from a
//! missing token, not a case-folded hit. The hex *payload* itself is even stricter: only
//! `0`-`9` and lowercase `a`-`f` are accepted digits, so an otherwise-correct secret sent in
//! uppercase is refused as malformed input, never compared. [`Secret::mint`] only ever
//! produces lowercase output, so this costs no legitimate client anything.
//!
//! **A note on `Verdict`.** The module map (spec §1.3) assigns `Verdict` to `fence.rs`
//! (`fence::decide` is its other producer), and `auth::check` below uses that same type as
//! its `Result::Err` so a caller can treat both checks uniformly and log "which check failed"
//! itself (spec §5.5) without `Verdict` ever carrying detail. This module does not redefine
//! it, and does not construct its `Allow` variant — see `fence.rs`'s doc on `Verdict` for why
//! that variant still exists.

use std::fmt;
use std::fs::File;
use std::io::{self, Read};

use crate::config::SECRET_BYTES;
use crate::fence::{Fenced, Verdict};
use crate::http::RequestHead;

// ---------------------------------------------------------------------------------------
// Secret
// ---------------------------------------------------------------------------------------

/// The per-boot bearer secret (spec §5.2): `SECRET_BYTES` bytes read from `/dev/urandom` at
/// daemon start, compared in constant time, never printed, never serialized.
///
/// Deliberately **not** `Clone` (S6, review 2026-08-23). An earlier version of this doc
/// justified deriving it because "a later task threads one `Secret` through both the listener
/// and the registry publish path" — but the plan's actual accept-thread design
/// (`gateway-crate-plan.md:736`) threads key material as `Arc<Secret>`, which needs no
/// `Clone` bound at all: `Arc::clone` duplicates the pointer and refcount, never the bytes
/// inside, and Task 9's registry publish needs [`Secret::to_registry_hex`]'s `String`, not a
/// second `Secret`. Nothing in the plan ever needs an independent copy of the secret's bytes,
/// Global Constraint 6 does not list `Clone`, and it was the one derive on this type that let
/// key material multiply silently. `Copy` is, for the same reason and more so, never on the
/// table: an implicit bitwise copy on every use is the opposite of treating this as sensitive
/// material. `PartialEq`/`Eq` are not derived either, for the reason the module doc gives.
pub struct Secret {
    bytes: [u8; SECRET_BYTES],
}

impl Secret {
    /// Reads exactly `SECRET_BYTES` bytes from `/dev/urandom` and mints a fresh `Secret`
    /// (spec §5.2). A short read — `/dev/urandom` returning fewer bytes than asked, or
    /// hitting EOF, or any other I/O error — is a hard `Err`, never a partially-filled
    /// secret: a daemon that failed to start is safer than one guarding its only connection
    /// with less entropy than advertised.
    ///
    /// No `getrandom` dependency: v1 is Unix-only by ruling (`CLAUDE.md`), so the portability
    /// that crate would buy is something this workspace has already declined (Global
    /// Constraint 9). `/dev/urandom` is always present and always non-blocking on the
    /// platforms this crate ships for.
    pub fn mint() -> io::Result<Self> {
        let mut source = File::open("/dev/urandom")?;
        Self::mint_from(&mut source)
    }

    /// [`Secret::mint`]'s body, parameterized over the source so a test can hand it a reader
    /// that is too short and observe the hard error `mint` promises — `/dev/urandom` itself
    /// cannot be truncated to order, so this seam is the only way to exercise that path.
    /// `std::io::Read::read_exact` already gives the exact semantics §5.2 asks for: it loops
    /// over partial reads internally and only fails, with `ErrorKind::UnexpectedEof`, once the
    /// source is exhausted before the buffer is full — precisely "a short read is a hard
    /// error," for free, with no hand-rolled retry loop to get wrong.
    fn mint_from<R: Read>(source: &mut R) -> io::Result<Self> {
        let mut bytes = [0u8; SECRET_BYTES];
        source.read_exact(&mut bytes)?;
        Ok(Secret { bytes })
    }

    /// This secret's own wire rendering: `SECRET_BYTES * 2` lowercase hex ASCII bytes (spec
    /// §5.2's "rendered as 64 lowercase hex characters"). Returns a fixed-size byte array, not
    /// a `String` — there is nothing here a stray `println!` or log line could pick up by
    /// accident, and the only two callers are [`Secret::matches_hex`] and this module's own
    /// tests. **Never make this `pub`, and never change its return type to `String` or
    /// `&str`** — doing either reopens exactly the leak Global Constraint 6 exists to close.
    fn hex(&self) -> [u8; SECRET_BYTES * 2] {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0u8; SECRET_BYTES * 2];
        for (i, byte) in self.bytes.iter().enumerate() {
            out[i * 2] = DIGITS[(byte >> 4) as usize];
            out[i * 2 + 1] = DIGITS[(byte & 0x0f) as usize];
        }
        out
    }

    /// True iff `candidate` is exactly this secret's own hex rendering.
    ///
    /// Two cheap shape checks run first and are allowed to return early: wrong length, or a
    /// byte outside `0`-`9`/`a`-`f`. Neither leaks anything about the secret's *value* — both
    /// are properties of `candidate` alone, which its sender already knows in full, so
    /// short-circuiting here costs nothing a timing attack could use. Only once `candidate` is
    /// confirmed to be `SECRET_BYTES * 2` valid lowercase-hex bytes does
    /// [`constant_time_eq`] run, and that comparison never returns early.
    fn matches_hex(&self, candidate: &str) -> bool {
        let candidate = candidate.as_bytes();
        if candidate.len() != SECRET_BYTES * 2 {
            return false;
        }
        if !candidate.iter().all(|&b| is_lowercase_hex_digit(b)) {
            return false;
        }
        constant_time_eq(&self.hex(), candidate)
    }

    /// The registry record's `secret` field (spec §6.2) and the URL fragment §5.6 prints.
    /// Named so `grep -rn 'to_registry_hex' crates/` is the COMPLETE list of places the
    /// secret becomes a `String`: never a log line, never a URL path or query (M2, review
    /// 2026-08-23). The only function in this module with that property — see the module
    /// doc.
    pub fn to_registry_hex(&self) -> String {
        let hex = self.hex();
        // `hex()`'s alphabet is exactly `0-9a-f` (see its own doc), which is always valid
        // ASCII and therefore always valid UTF-8, so this conversion cannot fail.
        std::str::from_utf8(&hex)
            .expect("Secret::hex always emits ASCII hex digits")
            .to_string()
    }

    /// The inverse of [`Secret::to_registry_hex`], for reading a registry record's `secret`
    /// field (spec §6.2's `DaemonRecord`) back off disk (Task 9) before handing it to
    /// `client::connect` (Task 13). Total: `Some` iff `s` is exactly `SECRET_BYTES * 2`
    /// lowercase hex ASCII characters — the same alphabet [`Secret::matches_hex`] enforces on
    /// the wire — and `None` for anything else (wrong length, uppercase, non-hex, empty, or
    /// arbitrary bytes including multi-byte UTF-8), never a panic. A hand-edited registry
    /// file therefore cannot smuggle a `Secret` of a shape the rest of this module does not
    /// expect.
    pub fn from_registry_hex(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        if bytes.len() != SECRET_BYTES * 2 {
            return None;
        }
        let mut out = [0u8; SECRET_BYTES];
        for (slot, pair) in out.iter_mut().zip(bytes.chunks_exact(2)) {
            *slot = (hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?;
        }
        Some(Secret { bytes: out })
    }
}

/// Hand-written, not derived: this is the one place `Secret`'s `Debug` is defined, and it
/// never touches `self.bytes`. There is no `Display` impl on `Secret` — `format!("{secret}")`
/// fails to compile; only the redacted `format!("{secret:?}")` above does anything at all.
impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// `true` for the ASCII bytes `0`-`9` and lowercase `a`-`f` — deliberately narrower than
/// `http.rs`'s [`hex_value`](crate::http)-style helpers, which accept either case because URL
/// percent-escapes are case-insensitive (RFC 3986). A secret's hex rendering has exactly one
/// valid spelling ([`Secret::hex`] never emits uppercase), so uppercase input here is not a
/// second valid spelling to normalize — it is refused as malformed, before any comparison.
fn is_lowercase_hex_digit(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

/// One hex digit's value, lowercase-only (see the module doc's case-sensitivity ruling) —
/// `None` for anything outside `0`-`9`/`a`-`f`, including uppercase. Lets
/// [`Secret::from_registry_hex`] `?` through its whole decode in one pass instead of
/// pre-scanning the string with [`is_lowercase_hex_digit`] and then re-walking it to convert.
fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Compares two equal-length byte slices without branching on *where* they first differ: a
/// single accumulator is OR'd with the XOR of every corresponding byte pair, and only the
/// final accumulator is tested, once. A length mismatch returns `false` immediately rather
/// than panicking — cheap and not secret-dependent (see [`Secret::matches_hex`], the only
/// caller, which has already made the lengths equal by construction) — but it is still checked
/// here rather than assumed, so this function can never index out of bounds no matter how it
/// is called in the future.
///
/// `subtle` is not a workspace dependency (Global Constraint 9); this is the six-line fold the
/// plan calls for, following codex's `constant_time_eq_32`, openclaw's `verifyPairingToken`,
/// and hermes's `hmac.compare_digest` (spec §5.2) — opencode's plain `==` is the outlier.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ---------------------------------------------------------------------------------------
// Carrier
// ---------------------------------------------------------------------------------------

/// Which header [`check`] consults. The caller picks this from the route being served, never
/// from anything in the request itself — that is what makes the two carriers non-
/// interchangeable: a request carrying a perfectly valid secret in the *wrong* header for the
/// `Carrier` it was checked against is indistinguishable from a request carrying no secret at
/// all, because [`check`] never looks at the other header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carrier {
    /// `Sec-WebSocket-Protocol` on the `/rpc` upgrade request (spec §5.3). The client offers
    /// two subprotocols — `hephaestus.v1` and `hephaestus.auth.<64 hex>` — in one
    /// comma-separated header value; [`check`] requires both, checks only the second, and the
    /// caller (`ws.rs` / `http::write_101`) echoes back only the fixed literal `hephaestus.v1`.
    Subprotocol,
    /// `Authorization: Bearer <64 hex>` on `/healthz` (spec §6.4). Recorded as Amendment A10:
    /// spec §5.3's ruling sentence names only the subprotocol carrier because it is written
    /// about the upgrade, but §4.2 makes `/healthz` "auth-gated like everything else" and a
    /// plain `GET` has no subprotocol to ride, so the probe needs its own carrier.
    ///
    /// **A request admitted over this carrier must never precede a `101`** (S5, review
    /// 2026-08-23). This carrier never reads `Sec-WebSocket-Protocol` at all, so admission
    /// over `Bearer` proves nothing about what — if anything — the client offered as a
    /// subprotocol. `http.rs`'s `write_101` echoes the fixed literal `hephaestus.v1` on the
    /// assumption the client actually offered it (see that function's precondition doc),
    /// which is only ever true of a `Carrier::Subprotocol` admission. A `Carrier::Bearer`
    /// admission that reached `write_101` would get a subprotocol echoed back that it never
    /// offered, which RFC 6455 §4.1 requires every conforming client to fail on.
    Bearer,
}

// ---------------------------------------------------------------------------------------
// check
// ---------------------------------------------------------------------------------------

/// The exact header `Carrier::Subprotocol` reads.
const SUBPROTOCOL_HEADER: &str = "Sec-WebSocket-Protocol";

/// The subprotocol token every `/rpc` client must offer verbatim (case-sensitive; see the
/// module doc). Also the literal `http::write_101` hard-codes as its echoed subprotocol — kept
/// as two independent literals rather than one shared constant because the two modules must
/// not gain a compile-time dependency on each other over a single string (spec §1.4: `auth.rs`
/// decides admission, `http.rs` writes bytes, and neither should have to change because the
/// other renamed a `const`). [`check`]'s own test suite pins the two literals equal.
const PROTOCOL_TOKEN: &str = "hephaestus.v1";

/// The prefix identifying the auth token among `Sec-WebSocket-Protocol`'s comma-separated
/// list; everything after it is the claimed secret (case-sensitive; see the module doc).
const AUTH_TOKEN_PREFIX: &str = "hephaestus.auth.";

/// The exact header `Carrier::Bearer` reads.
const AUTHORIZATION_HEADER: &str = "Authorization";

/// The exact scheme name `Carrier::Bearer` requires (RFC 6750 §2.1: `Authorization: Bearer
/// <token>`). Matched case-insensitively (S7, review 2026-08-23): RFC 7235 §2.1 defines
/// `auth-scheme` as case-insensitive, so `bearer <hex>` and `BEARER <hex>` are values a
/// conforming sender may legitimately produce even though this crate's own two clients
/// (`gateway::client`'s probe, and a human running `curl` from the printed registry record)
/// always send the exact casing spec §6.4 quotes — matching case-sensitively refused a real
/// sender for no benefit, since [`Secret::matches_hex`] is still the thing that actually
/// gates admission.
const BEARER_SCHEME: &str = "Bearer";

// ---------------------------------------------------------------------------------------
// Authenticated
// ---------------------------------------------------------------------------------------

/// Proof that [`check`] admitted some request over some carrier (Amendment A16, M3c).
/// Zero-sized, and its one field is private, so nothing outside this module can construct
/// one — mirrors [`fence::Fenced`](crate::fence::Fenced), which `check` itself requires as
/// its own unnamed first parameter. Nothing downstream consumes an `Authenticated` yet: the
/// reviewed fix stops at "auth cannot be called before the fence has run", not at also
/// threading a witness into `ws.rs`'s `101` (the review judged a `write_101` witness
/// parameter too invasive — see that function's doc and `Carrier::Bearer`'s). The type exists
/// so a future caller has one to require, and so `check`'s success case is not, once again, a
/// bare `Verdict::Allow` reachable some other way.
#[derive(Debug)]
pub struct Authenticated(());

/// Checks `head` against `secret` over the one carrier `carrier` names (spec §5.3, §6.4).
/// Every branch — malformed header, wrong secret, right secret — funnels into the same
/// detail-free [`Verdict::Refuse`] in the `Err` arm: a caller that wants to log the reason
/// (spec §5.5) already knows it, because it knows which `Carrier` and which route produced
/// this call. Pure: no I/O, no clock, nothing here can be `#[ignore]`d or flake.
///
/// The unnamed `&Fenced` first parameter is never read — it exists so this function cannot
/// be called at all without a value only [`fence::decide`](crate::fence::decide) can produce
/// (Amendment A16, M3c). The old two-argument `check` left the fence-then-route-then-auth
/// ordering as a documented discipline that a future caller could get wrong by construction;
/// this closes that by construction instead. `Ok(Authenticated)` gives whatever runs next the
/// same guarantee in reverse: holding one proves this exact call already ran and admitted.
pub fn check(
    _: &Fenced,
    head: &RequestHead,
    secret: &Secret,
    carrier: Carrier,
) -> Result<Authenticated, Verdict> {
    let admitted = match carrier {
        Carrier::Subprotocol => check_subprotocol(head, secret),
        Carrier::Bearer => check_bearer(head, secret),
    };
    if admitted {
        Ok(Authenticated(()))
    } else {
        Err(Verdict::Refuse)
    }
}

/// `Carrier::Subprotocol`'s check (spec §5.3). Grammar: `head`'s (first, and only expected)
/// `Sec-WebSocket-Protocol` value, split on `,`, each piece trimmed of surrounding whitespace
/// (RFC 7230 §7 OWS around list delimiters). Refuses unless the resulting token set contains
/// the exact token [`PROTOCOL_TOKEN`] **and** exactly one token carrying [`AUTH_TOKEN_PREFIX`]
/// whose payload is the secret's own hex rendering:
///
/// - Header absent → refuse (nothing to parse).
/// - No token equals `hephaestus.v1` exactly → refuse. This is the check `http::write_101`'s
///   own doc names as its precondition: relaxing it would let this function admit a request
///   the caller then answers with a subprotocol it never offered, which RFC 6455 §4.1 requires
///   every browser to treat as a failed connection.
/// - Zero tokens carry the `hephaestus.auth.` prefix → refuse (no secret offered).
/// - More than one token carries the prefix → refuse, even if one of them is correct — an
///   attacker does not get a second guess appended to a legitimate client's real request.
/// - Exactly one prefixed token, but [`Secret::matches_hex`] rejects its payload (wrong
///   length, non-hex byte, uppercase, or simply the wrong secret) → refuse.
///
/// Two shapes that are *not* refused, deliberately: an empty element from a stray or trailing
/// comma (RFC 7230 §7 defines list elements this way — an empty element "does not contribute
/// to the count of elements present," so `"hephaestus.v1,,hephaestus.auth.<hex>"` and
/// `"hephaestus.v1, hephaestus.auth.<hex>,"` both admit exactly as their comma-free
/// equivalents would), and any amount of extra whitespace around a token (also OWS).
///
/// One thing this function cannot see: if a client sends `Sec-WebSocket-Protocol` as two
/// separate header lines instead of one comma-joined value (HTTP permits both for a
/// list-valued field, RFC 7230 §3.2.2), [`RequestHead::header`] returns only the first —
/// its own doc says so. That never turns into a bypass, only an extra way to be refused: the
/// two required tokens must both appear in whatever single line `header` hands back, so
/// splitting them across two lines just makes one or both of them invisible to this function,
/// the same as if they had never been sent.
fn check_subprotocol(head: &RequestHead, secret: &Secret) -> bool {
    let Some(value) = head.header(SUBPROTOCOL_HEADER) else {
        return false;
    };

    // RFC 7230 OWS is space and horizontal tab, nothing wider — `str::trim` strips the whole
    // Unicode `White_Space` set instead, which includes U+00A0 NBSP (S7, review 2026-08-23):
    // an NBSP-padded token would trim down to a real token under `str::trim` even though RFC
    // 7230 never asked for that leniency. Matches `http.rs:344`'s `parse_header_line`, the
    // only other place this crate trims a header value.
    let tokens: Vec<&str> = value
        .split(',')
        .map(|s| s.trim_matches(|c: char| c == ' ' || c == '\t'))
        .collect();

    if !tokens.contains(&PROTOCOL_TOKEN) {
        return false;
    }

    let mut auth_payloads = tokens
        .iter()
        .filter_map(|token| token.strip_prefix(AUTH_TOKEN_PREFIX));
    let Some(payload) = auth_payloads.next() else {
        return false;
    };
    if auth_payloads.next().is_some() {
        return false;
    }

    secret.matches_hex(payload)
}

/// `Carrier::Bearer`'s check (spec §6.4): `head`'s `Authorization` header must be present,
/// its scheme (everything before the first space) must equal `Bearer` case-insensitively
/// (S7: RFC 7235 §2.1), and everything after that one space must be exactly the secret's hex
/// rendering — no more, no less, so a value with trailing bytes after a correct secret fails
/// [`Secret::matches_hex`]'s length check the same as one with too few.
fn check_bearer(head: &RequestHead, secret: &Secret) -> bool {
    let Some(value) = head.header(AUTHORIZATION_HEADER) else {
        return false;
    };
    let Some((scheme, payload)) = value.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case(BEARER_SCHEME) {
        return false;
    }
    secret.matches_hex(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    // -----------------------------------------------------------------------------------
    // Test fixtures
    // -----------------------------------------------------------------------------------

    /// A `RequestHead` carrying exactly one header, on `GET /rpc` — the shape every test
    /// below needs, since `check` never looks at `method` or `path`.
    fn head_with_header(name: &str, value: &str) -> RequestHead {
        RequestHead {
            method: "GET".to_string(),
            target: "/rpc".to_string(),
            path: "/rpc".to_string(),
            headers: vec![(name.to_string(), value.to_string())],
        }
    }

    fn head_with_headers(pairs: &[(&str, &str)]) -> RequestHead {
        RequestHead {
            method: "GET".to_string(),
            target: "/rpc".to_string(),
            path: "/rpc".to_string(),
            headers: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    fn head_with_no_headers() -> RequestHead {
        RequestHead {
            method: "GET".to_string(),
            target: "/rpc".to_string(),
            path: "/rpc".to_string(),
            headers: Vec::new(),
        }
    }

    /// A deterministic `Secret` for tests that need to know its value in advance —
    /// `Secret::mint()` is random by design, so equality-style tests build one from a fixed
    /// byte source via the same [`Secret::mint_from`] seam the short-read test uses.
    fn known_secret() -> Secret {
        let bytes: [u8; SECRET_BYTES] = std::array::from_fn(|i| i as u8);
        Secret::mint_from(&mut Cursor::new(bytes)).expect("a full-length cursor never short-reads")
    }

    /// [`known_secret`]'s hex rendering, computed independently (not by calling
    /// [`Secret::hex`]) so these tests do not just check the implementation against itself.
    fn known_secret_hex() -> String {
        (0..SECRET_BYTES).map(|i| format!("{i:02x}")).collect()
    }

    /// A hex string the same length as a real secret but guaranteed wrong.
    fn wrong_secret_hex() -> String {
        "ab".repeat(SECRET_BYTES)
    }

    fn subprotocol_value(auth_payload: &str) -> String {
        format!("{PROTOCOL_TOKEN}, {AUTH_TOKEN_PREFIX}{auth_payload}")
    }

    // -----------------------------------------------------------------------------------
    // check — Carrier::Subprotocol
    // -----------------------------------------------------------------------------------

    #[test]
    fn subprotocol_missing_header_is_refused() {
        let head = head_with_no_headers();
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_list_without_hephaestus_v1_is_refused() {
        let head = head_with_header(
            SUBPROTOCOL_HEADER,
            &format!("{AUTH_TOKEN_PREFIX}{}", known_secret_hex()),
        );
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_wrong_secret_is_refused() {
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&wrong_secret_hex()));
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_right_secret_is_admitted() {
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&known_secret_hex()));
        assert!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .is_ok()
        );
    }

    #[test]
    fn subprotocol_secret_differing_only_in_last_byte_is_refused() {
        // The constant-time path: same length, same alphabet, wrong by exactly one byte at
        // the very end — the hardest case for a short-circuiting comparison to get right.
        // This asserts the verdict, not the timing (the plan is explicit that timing is not
        // what this test proves).
        let mut hex = known_secret_hex();
        let last = hex.pop().expect("64-character hex string is never empty");
        hex.push(if last == 'f' { 'e' } else { 'f' });

        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&hex));
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_uppercase_hex_is_refused() {
        let head = head_with_header(
            SUBPROTOCOL_HEADER,
            &subprotocol_value(&known_secret_hex().to_uppercase()),
        );
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_63_character_payload_is_refused() {
        let mut hex = known_secret_hex();
        hex.pop();
        assert_eq!(hex.len(), SECRET_BYTES * 2 - 1);
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&hex));
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_65_character_payload_is_refused() {
        let mut hex = known_secret_hex();
        hex.push('0');
        assert_eq!(hex.len(), SECRET_BYTES * 2 + 1);
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&hex));
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_empty_auth_payload_is_refused() {
        // "hephaestus.auth." with nothing after the trailing dot.
        let head = head_with_header(
            SUBPROTOCOL_HEADER,
            &format!("{PROTOCOL_TOKEN}, {AUTH_TOKEN_PREFIX}"),
        );
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_more_than_one_auth_token_is_refused_even_if_one_is_correct() {
        let value = format!(
            "{PROTOCOL_TOKEN}, {AUTH_TOKEN_PREFIX}{}, {AUTH_TOKEN_PREFIX}{}",
            known_secret_hex(),
            wrong_secret_hex()
        );
        let head = head_with_header(SUBPROTOCOL_HEADER, &value);
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_empty_tokens_between_commas_are_ignored_not_refused() {
        // RFC 7230 §7: empty list elements do not contribute to the count of elements
        // present. A stray or trailing comma must not turn an otherwise-valid list into a
        // refusal.
        let value = format!(
            "{PROTOCOL_TOKEN},,{AUTH_TOKEN_PREFIX}{},",
            known_secret_hex()
        );
        let head = head_with_header(SUBPROTOCOL_HEADER, &value);
        assert!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .is_ok()
        );
    }

    #[test]
    fn subprotocol_leading_and_trailing_whitespace_around_tokens_is_tolerated() {
        let value = format!(
            "   {PROTOCOL_TOKEN}   ,   {AUTH_TOKEN_PREFIX}{}   ",
            known_secret_hex()
        );
        let head = head_with_header(SUBPROTOCOL_HEADER, &value);
        assert!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .is_ok()
        );
    }

    #[test]
    fn subprotocol_token_names_are_case_sensitive() {
        // Uppercased *names*, correct hex *payload* (still lowercase) — isolates the name
        // comparison from the payload comparison, per the module doc's documented ruling.
        let value = format!(
            "{}, {}{}",
            PROTOCOL_TOKEN.to_uppercase(),
            AUTH_TOKEN_PREFIX.to_uppercase(),
            known_secret_hex()
        );
        let head = head_with_header(SUBPROTOCOL_HEADER, &value);
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_duplicate_header_lines_only_see_the_first() {
        // RequestHead::header documents that it returns only the first match. Splitting the
        // two required tokens across two physical header lines must not be a bypass — it can
        // only ever make the check see less than a single well-formed line would, which is
        // always a refusal here, never an admission.
        let head = head_with_headers(&[
            (SUBPROTOCOL_HEADER, PROTOCOL_TOKEN),
            (
                SUBPROTOCOL_HEADER,
                &format!("{AUTH_TOKEN_PREFIX}{}", known_secret_hex()),
            ),
        ]);
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn subprotocol_carrying_the_health_secret_does_not_satisfy_bearer() {
        // Cross-carrier isolation, direction 1: a correct secret riding the *subprotocol*
        // header must not satisfy a check against the *bearer* carrier, which never looks at
        // Sec-WebSocket-Protocol at all.
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&known_secret_hex()));
        assert_eq!(
            check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).unwrap_err(),
            Verdict::Refuse
        );
    }

    // -----------------------------------------------------------------------------------
    // check — Carrier::Bearer
    // -----------------------------------------------------------------------------------

    #[test]
    fn bearer_missing_header_is_refused() {
        let head = head_with_no_headers();
        assert_eq!(
            check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn bearer_right_secret_is_admitted() {
        let head = head_with_header(
            AUTHORIZATION_HEADER,
            &format!("Bearer {}", known_secret_hex()),
        );
        assert!(check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).is_ok());
    }

    #[test]
    fn bearer_wrong_secret_is_refused() {
        let head = head_with_header(
            AUTHORIZATION_HEADER,
            &format!("Bearer {}", wrong_secret_hex()),
        );
        assert_eq!(
            check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn bearer_missing_scheme_prefix_is_refused() {
        let head = head_with_header(AUTHORIZATION_HEADER, &known_secret_hex());
        assert_eq!(
            check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn bearer_trailing_bytes_after_a_correct_secret_are_refused() {
        let head = head_with_header(
            AUTHORIZATION_HEADER,
            &format!("Bearer {}x", known_secret_hex()),
        );
        assert_eq!(
            check(&Fenced::for_test(), &head, &known_secret(), Carrier::Bearer).unwrap_err(),
            Verdict::Refuse
        );
    }

    #[test]
    fn bearer_carrying_the_rpc_secret_does_not_satisfy_subprotocol() {
        // Cross-carrier isolation, direction 2 (the "vice versa" the plan asks for): a
        // correct secret riding Authorization must not satisfy a check against the
        // subprotocol carrier, which never looks at Authorization at all — and note this
        // head carries no Sec-WebSocket-Protocol header whatsoever, so the only way it could
        // pass is if the two carriers were not actually independent.
        let head = head_with_header(
            AUTHORIZATION_HEADER,
            &format!("Bearer {}", known_secret_hex()),
        );
        assert_eq!(
            check(
                &Fenced::for_test(),
                &head,
                &known_secret(),
                Carrier::Subprotocol
            )
            .unwrap_err(),
            Verdict::Refuse
        );
    }

    // -----------------------------------------------------------------------------------
    // The echoed subprotocol never carries the secret
    // -----------------------------------------------------------------------------------

    #[test]
    fn echoed_subprotocol_is_exactly_hephaestus_v1_and_never_contains_the_secret() {
        // Ties auth.rs's own vocabulary to http.rs's actual production writer: build a real
        // 101 response with `write_101` and assert the bytes it produced contain the fixed
        // literal and nothing shaped like the secret this test's own request offered.
        let secret = known_secret();
        let head = head_with_header(SUBPROTOCOL_HEADER, &subprotocol_value(&known_secret_hex()));
        assert!(
            check(&Fenced::for_test(), &head, &secret, Carrier::Subprotocol).is_ok(),
            "precondition: the request this test builds must actually be admitted"
        );

        let mut response = Vec::new();
        crate::http::write_101(&mut response, "accept-key-value").unwrap();
        let response = String::from_utf8(response).unwrap();

        assert!(response.contains("Sec-WebSocket-Protocol: hephaestus.v1\r\n"));
        assert!(!response.contains(&known_secret_hex()));
        assert!(!response.contains(AUTH_TOKEN_PREFIX));
    }

    #[test]
    fn protocol_token_constant_matches_write_101s_literal() {
        // http.rs hard-codes "hephaestus.v1" as its own literal rather than importing this
        // module's constant (module doc explains why); this test is what keeps the two from
        // silently drifting apart.
        let mut response = Vec::new();
        crate::http::write_101(&mut response, "k").unwrap();
        let response = String::from_utf8(response).unwrap();
        assert!(response.contains(&format!("Sec-WebSocket-Protocol: {PROTOCOL_TOKEN}\r\n")));
    }

    // -----------------------------------------------------------------------------------
    // Secret — Debug, redaction
    // -----------------------------------------------------------------------------------

    #[test]
    fn debug_renders_redacted() {
        assert_eq!(format!("{:?}", known_secret()), "Secret(<redacted>)");
    }

    #[test]
    fn debug_output_contains_none_of_the_hex() {
        let secret = known_secret();
        let debug_output = format!("{secret:?}");
        assert!(!debug_output.contains(&known_secret_hex()));
    }

    // -----------------------------------------------------------------------------------
    // Secret::to_registry_hex / from_registry_hex (M2, review 2026-08-23)
    // -----------------------------------------------------------------------------------

    #[test]
    fn to_registry_hex_matches_the_known_secret_rendering() {
        assert_eq!(known_secret().to_registry_hex(), known_secret_hex());
    }

    #[test]
    fn registry_hex_round_trips() {
        let original = known_secret().to_registry_hex();
        let decoded = Secret::from_registry_hex(&original).expect("known-good hex must decode");
        assert_eq!(decoded.to_registry_hex(), original);
    }

    #[test]
    fn from_registry_hex_rejects_uppercase() {
        assert!(Secret::from_registry_hex(&known_secret_hex().to_uppercase()).is_none());
    }

    #[test]
    fn from_registry_hex_rejects_63_characters() {
        let mut hex = known_secret_hex();
        hex.pop();
        assert_eq!(hex.len(), SECRET_BYTES * 2 - 1);
        assert!(Secret::from_registry_hex(&hex).is_none());
    }

    #[test]
    fn from_registry_hex_rejects_65_characters() {
        let mut hex = known_secret_hex();
        hex.push('0');
        assert_eq!(hex.len(), SECRET_BYTES * 2 + 1);
        assert!(Secret::from_registry_hex(&hex).is_none());
    }

    #[test]
    fn from_registry_hex_rejects_a_non_hex_byte() {
        let mut hex = known_secret_hex();
        hex.replace_range(0..1, "g");
        assert!(Secret::from_registry_hex(&hex).is_none());
    }

    #[test]
    fn from_registry_hex_rejects_empty() {
        assert!(Secret::from_registry_hex("").is_none());
    }

    #[test]
    fn from_registry_hex_is_total_on_adversarial_input() {
        // Not a property-test dependency (Global Constraint 9 forbids one): a fixed set of
        // shapes chosen to stress the length check and the byte-indexed decode loop rather
        // than exercise the ordinary success/failure paths already covered above. The
        // assertion is that each call returns instead of panicking; most inputs here are not
        // even valid candidates, so the specific `None`/`Some` result is secondary.
        let adversarial: Vec<String> = vec![
            String::new(),
            "🔒".repeat(16),               // multi-byte UTF-8; byte len != char len
            "\0".repeat(SECRET_BYTES * 2), // right length, all NUL
            "a".repeat(10_000),            // far longer than any real record
            known_secret_hex().replace('a', "\u{e0}"), // "à" in place of "a": not ASCII
            known_secret_hex().chars().rev().collect(), // right alphabet, reversed
        ];
        for input in &adversarial {
            let _ = Secret::from_registry_hex(input);
        }
    }

    // -----------------------------------------------------------------------------------
    // Secret::mint / mint_from
    // -----------------------------------------------------------------------------------

    #[test]
    fn mint_from_a_short_source_is_a_hard_error() {
        let short = vec![0u8; SECRET_BYTES - 1];
        let mut source = Cursor::new(short);
        let result = Secret::mint_from(&mut source);
        assert!(result.is_err());
    }

    #[test]
    fn mint_from_an_empty_source_is_a_hard_error() {
        let mut source = Cursor::new(Vec::<u8>::new());
        let result = Secret::mint_from(&mut source);
        assert!(result.is_err());
    }

    #[test]
    fn mint_from_exactly_enough_bytes_succeeds() {
        let bytes = vec![0x42u8; SECRET_BYTES];
        let mut source = Cursor::new(bytes);
        assert!(Secret::mint_from(&mut source).is_ok());
    }

    #[test]
    fn mint_twice_yields_different_64_character_lowercase_hex_values() {
        let a = Secret::mint().expect("reading /dev/urandom must succeed on a Unix test host");
        let b = Secret::mint().expect("reading /dev/urandom must succeed on a Unix test host");

        // Reaches the private `bytes` field directly (this test module is a descendant of
        // `auth`, so Rust's privacy rules let it) rather than through any production-facing
        // accessor, because there is deliberately no such accessor.
        assert_ne!(
            a.bytes, b.bytes,
            "two mints producing the same 32 bytes is not something a passing test should see"
        );

        for secret in [&a, &b] {
            // `hex()`'s return type is `[u8; SECRET_BYTES * 2]` (S7, review 2026-08-23): the
            // length is a compile-time property of the type, not something a runtime
            // `assert_eq!(hex.len(), SECRET_BYTES * 2)` could ever observe failing — a prior
            // version of this test asserted exactly that, which is vacuous on a fixed-size
            // array. What is worth asserting at runtime is the alphabet.
            let hex = secret.hex();
            assert!(hex.iter().all(|&b| is_lowercase_hex_digit(b)));
        }
    }

    // -----------------------------------------------------------------------------------
    // constant_time_eq
    // -----------------------------------------------------------------------------------

    #[test]
    fn constant_time_eq_equal_slices() {
        assert!(constant_time_eq(b"abcdef", b"abcdef"));
    }

    #[test]
    fn constant_time_eq_differs_at_first_byte() {
        assert!(!constant_time_eq(b"abcdef", b"zbcdef"));
    }

    #[test]
    fn constant_time_eq_differs_at_last_byte() {
        assert!(!constant_time_eq(b"abcdef", b"abcdez"));
    }

    #[test]
    fn constant_time_eq_different_lengths_is_false_not_a_panic() {
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }

    #[test]
    fn constant_time_eq_empty_slices_are_equal() {
        assert!(constant_time_eq(b"", b""));
    }

    // -----------------------------------------------------------------------------------
    // Enforced type properties (S4, review 2026-08-23)
    // -----------------------------------------------------------------------------------

    /// Global Constraint 6 rules `Secret` has no `Display`, no `Serialize`; the module doc
    /// explains why it also has no `PartialEq`/`Eq`. Until this test, all three were
    /// enforced only by a human running `grep`. Follows `config.rs`'s
    /// `every_constant_has_a_provenance_comment` pattern (`crates/core/src/config.rs:115-158`,
    /// copied into this crate's own `config.rs`): reads this file's own source via
    /// `include_str!` so the check can never drift from what actually ships.
    ///
    /// Scoped to `Secret` specifically, not the whole file: `Carrier`, defined later in this
    /// same module, legitimately derives `PartialEq` — a whole-file ban on the bare word
    /// would be checking the wrong type.
    #[test]
    fn secret_has_no_display_serialize_or_partialeq() {
        let source = include_str!("auth.rs");
        let lines: Vec<&str> = source.lines().collect();
        let banned = ["Display", "Serialize", "PartialEq"];

        // 1. The derive list immediately above `pub struct Secret {`, if `Secret` has one
        // at all (it currently has none — S6 removed its last derive, `Clone`).
        let struct_line = lines
            .iter()
            .position(|l| l.trim_start().starts_with("pub struct Secret"))
            .expect("Secret's struct definition must exist in this file");
        if struct_line > 0 {
            let derive_line = lines[struct_line - 1].trim_start();
            if derive_line.starts_with("#[derive(") {
                for word in banned {
                    assert!(
                        !derive_line.contains(word),
                        "Secret's derive list contains `{word}`: {derive_line:?}"
                    );
                }
            }
        }

        // 2. Every hand-written `impl <Trait> for Secret` line. `for Secret` appears in a
        // trait impl header but not in the inherent `impl Secret { .. }` block, so this
        // catches a hand-rolled `impl Display for Secret` / `impl Serialize for Secret` /
        // `impl PartialEq for Secret` without matching `Carrier`'s or anything else's
        // derives elsewhere in this file.
        let mut trait_impl_lines_checked = 0;
        for (index, line) in lines.iter().enumerate() {
            let trimmed = line.trim_start();
            // `starts_with("impl ")`, not merely `contains("for Secret")`: this is prose
            // about that pattern one paragraph up, in a plain `//` comment, and a bare
            // `contains` check would flag its own explanation as an offending impl line.
            if trimmed.starts_with("impl ") && trimmed.contains("for Secret") {
                trait_impl_lines_checked += 1;
                for word in banned {
                    assert!(
                        !trimmed.contains(word),
                        "line {}: a `for Secret` impl mentions `{word}`: {trimmed:?}",
                        index + 1
                    );
                }
            }
        }
        // If this found nothing, it did not find even Secret's own hand-written `Debug`
        // impl — a sign the scan itself is broken, not that there is nothing to check.
        assert!(
            trait_impl_lines_checked >= 1,
            "expected to find at least Secret's hand-written Debug impl via `for Secret`, \
             found none — this test's own scan may be broken"
        );

        // A guard against this test silently checking nothing if the file were ever
        // gutted out from under it (auth.rs is currently well over 200 lines).
        assert!(
            lines.len() >= 200,
            "expected auth.rs to be at least 200 lines, found {}",
            lines.len()
        );
    }
}
