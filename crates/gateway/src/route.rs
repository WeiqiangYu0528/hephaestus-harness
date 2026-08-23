//! The §4.2 route table: `route(method, path, has_upgrade_headers) -> Route` over a
//! `&[(&str, Route)]` slice, exact-match first and then the single fallback — a slice, never
//! a map (Global Constraint 7; spec §4.2). This module is a pure function of the request's
//! own method, path, and one precomputed fact about its headers; it opens no file, parses no
//! header list itself, and knows nothing about whether a static asset exists at `path` (Task
//! 8) or whether the request is authenticated (Tasks 5-6, `fence.rs`/`auth.rs`) — both run
//! before routing (spec §4.1 step 4) and neither is this module's business.
//!
//! # Why a third parameter
//!
//! Spec §4.2's table gives `GET /rpc` two different answers depending on whether the request
//! already carries a valid `Upgrade: websocket` header — [`Route::Upgrade`] when it does,
//! [`Route::UpgradeRequired`] (answered `426`) when it does not. A pure function cannot return
//! two different values for the same `(method, path)`, so [`route`] takes that one fact,
//! `has_upgrade_headers`, as its third argument. Nothing else in the table depends on headers,
//! so the parameter is inert everywhere except `GET /rpc`. The header itself is parsed by
//! `http.rs` (Task 3) and inspected by this crate's `Listener` (Task 11); this module never
//! sees a header list, only the one bit it needs.
//!
//! # The `/blob/{hash}` ruling
//!
//! `/blob/{hash}` is reserved and answered by nothing in v1: it is listed in the table so it
//! is withheld from the SPA fallback from day one, before `ContentBlock::Image` gives it a
//! handler (gui.md §8 item 7; protocol-amendments-gui.md Ruling B3a) — a route that stage 1
//! answers with `index.html` is a bug waiting for a schedule. Spec §4.2 reserves the route but
//! does not name the status code a caller should answer it with; this plan rules **`404`, not
//! `503`**. `503` is spec §7.1's reserved meaning for "the bundle was never built" — a
//! whole-crate condition — and `/blob/{hash}` is not that; it is a route that does not exist
//! *yet*, which is what `404` already means, and unlike `503` a client cannot mistake it for a
//! missing asset it should retry. [`Route::Reserved`] carries no status code itself (this
//! module returns a [`Route`], never a response), but `404` is the ruling a caller must follow
//! when it answers one.
//!
//! # Determinism
//!
//! `TABLE` is a slice searched linearly and matched by exact string equality, never a map
//! (Global Constraint 7). `/rpc` and `/healthz` are exact paths, never prefixes: `/rpcx` and
//! `/rpc/` are not [`Route::Upgrade`], they fall through to the single fallback like any other
//! unmatched path.
//!
//! # Ordering (Amendment A16, M3a/M3b)
//!
//! The documented pipeline used to be fence, then auth, then route — impossible, because
//! `auth::check`'s `Carrier` is chosen by which route matched (spec §5.3 for `/rpc`, §6.4 for
//! `/healthz`), so a caller reaches auth with no route in hand. The corrected order is
//! **parse, fence, route, auth, serve**: this module now runs strictly *before* the secret
//! check, and [`Route::auth_carrier`] is what a caller (Task 11) consults to learn which
//! carrier, if any, the matched route requires. `route` itself still parses no headers and
//! knows nothing about the secret — `auth_carrier` only maps an already-decided `Route` to a
//! `Carrier`, the same "pure function of already-known facts" shape every other function in
//! this module has.

use crate::auth::Carrier;

/// The outcome of routing one request through the §4.2 table — which of the six behaviors the
/// caller must now answer with. `route.rs` decides only this; the actual bytes on the wire are
/// `http.rs`'s response writers (Task 3) and `assets.rs`'s lookup (Task 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `GET /rpc` with a valid `Upgrade: websocket` header: perform the `101` handshake, then
    /// apply spec §2.3's one-connection-at-a-time admission decision.
    Upgrade,

    /// `GET /rpc` without a valid `Upgrade: websocket` header: answer `426 Upgrade Required`
    /// with both `Connection: Upgrade` and `Upgrade: websocket` (spec §4.2).
    UpgradeRequired,

    /// `GET`/`HEAD /healthz`: answer `200 application/json` with the probe body (spec §6.4).
    /// Still fenced and auth-gated like every other route (spec §4.2) — this module runs
    /// after that check, it does not perform it.
    Health,

    /// `/blob/{hash}`, every method: reserved and answered by nothing in v1. This plan's
    /// ruling is `404` — see the module doc's "The `/blob/{hash}` ruling" section — never the
    /// SPA fallback and never `503` (that status is spec §7.1's, for a bundle that was never
    /// built, a different condition entirely).
    Reserved,

    /// `GET`/`HEAD` on any path not matched above: a static-asset request. Whether the asset
    /// actually exists — hit, listed-extension `404`, or SPA-fallback `index.html` — is
    /// `assets::lookup`'s decision (Task 8), not this module's.
    Asset,

    /// A method this path does not accept.
    MethodNotAllowed {
        /// The exact `Allow` header value the caller writes back (e.g. `"GET"`,
        /// `"GET, HEAD"`).
        allow: &'static str,
    },
}

impl Route {
    /// Which [`Carrier`] — if any — a request must satisfy before this route may be served
    /// (Amendment A16, M3b). Exhaustive over all six variants with no wildcard arm, so a
    /// seventh `Route` variant is a compile error here rather than an unauthenticated route
    /// at runtime.
    ///
    /// - [`Route::Upgrade`] and [`Route::UpgradeRequired`] are both `/rpc`, and `/rpc`'s one
    ///   carrier is [`Carrier::Subprotocol`] (spec §5.3) — the header a client actually
    ///   trying to open a WebSocket already sends. Both outcomes belong to the same route and
    ///   the same carrier; they differ only in whether the client also remembered the
    ///   `Upgrade` header itself.
    /// - [`Route::Health`] is `/healthz`, whose carrier is [`Carrier::Bearer`] (spec §6.4,
    ///   Amendment A10).
    /// - [`Route::Asset`] is `None` — spec §5.3's one explicit exception: static assets are
    ///   never checked, because gating them would force the secret into the URL before the
    ///   page could even load (spec §5.3's own reasoning for why that is refused).
    /// - [`Route::Reserved`] (`/blob/...`) is `None`, deliberately, not by omission: `/blob`
    ///   is neither `/rpc` nor `/healthz`, so neither carrier is the *natural* one, and in v1
    ///   it is "answered by nothing" (this module's own doc) — a fixed `404` with no body
    ///   worth protecting, the same category `Asset` is in, not the category `Upgrade` and
    ///   `Health` are in.
    /// - [`Route::MethodNotAllowed`] is `None`. This single variant is what `/rpc`'s
    ///   non-`GET` methods, `/healthz`'s non-`GET`/`HEAD` methods, *and* every unmatched
    ///   path's non-`GET`/`HEAD` methods all collapse into (see `route`'s own `match` above)
    ///   — the type has already erased which family produced it, carrying only the `Allow`
    ///   string. There is no single carrier that is correct for all three origins, and
    ///   picking one arbitrarily would silently misgate the other two the moment this variant
    ///   is reused for them — exactly the accident this method exists to make impossible. A
    ///   `405` carries no data beyond a header name, so `None` costs nothing here that
    ///   `Asset`'s already-unauthenticated `405` does not already cost.
    pub fn auth_carrier(self) -> Option<Carrier> {
        match self {
            Route::Upgrade | Route::UpgradeRequired => Some(Carrier::Subprotocol),
            Route::Health => Some(Carrier::Bearer),
            Route::Reserved | Route::Asset | Route::MethodNotAllowed { .. } => None,
        }
    }
}

/// Which family an exact-match `TABLE` row belongs to. A separate type from [`Route`] so that
/// `TABLE` can only ever seed the two families [`route`]'s `match` handles: seeding a row for
/// anything else is now a compile error instead of the runtime `unreachable!()` this needed
/// back when `TABLE` was typed `&[(&str, Route)]` and overloaded `Route` as both the family
/// tag and the result.
#[derive(Clone, Copy)]
enum Exact {
    /// `/rpc` — resolved by [`route`] into `Upgrade`, `UpgradeRequired`, or `MethodNotAllowed`.
    Rpc,
    /// `/healthz` — resolved by [`route`] into `Health` or `MethodNotAllowed`.
    Health,
}

/// The exact-match portion of the §4.2 table (Global Constraint 7: a slice, never a map).
/// Each entry pairs a known path with the [`Exact`] family it belongs to; [`route`] uses
/// *which* family was found here to decide the method-specific [`Route`], including the
/// `Allow` value for everything else. Adding an exact-match route means adding a row here, a
/// variant to [`Exact`], an arm to the `match` in [`route`], and a row to this module's
/// table-driven test (plan Task 4's Done criterion) — an omitted `Exact` arm is a compile
/// error, not a runtime panic.
const TABLE: &[(&str, Exact)] = &[("/rpc", Exact::Rpc), ("/healthz", Exact::Health)];

/// Routes one request through the §4.2 table: exact-match first, then the single fallback
/// (Global Constraint 7). See the module doc for why `has_upgrade_headers` exists and for the
/// `/blob/{hash}` → `404` ruling.
///
/// `method` and `path` are the exact tokens off the request line (e.g. `"GET"`, `"/rpc"`);
/// `path` is already percent-decoded (`http.rs`, Task 3). `has_upgrade_headers` is `true` when
/// the caller has already found a valid `Upgrade: websocket` header on the request — this
/// module parses no headers itself, so the fact must be handed in. It is ignored for every
/// path but `/rpc`. Neither argument is case-normalized: both are compared byte-for-byte, so
/// `"get"` is not `"GET"` (RFC 7231 §4.1) and `/RPC` is not `/rpc`.
pub fn route(method: &str, path: &str, has_upgrade_headers: bool) -> Route {
    if let Some((_, kind)) = TABLE.iter().find(|(table_path, _)| *table_path == path) {
        return match kind {
            Exact::Rpc => match method {
                "GET" if has_upgrade_headers => Route::Upgrade,
                "GET" => Route::UpgradeRequired,
                _ => Route::MethodNotAllowed { allow: "GET" },
            },
            Exact::Health => match method {
                "GET" | "HEAD" => Route::Health,
                _ => Route::MethodNotAllowed { allow: "GET, HEAD" },
            },
        };
    }

    // The single fallback (Global Constraint 7). The `/blob` namespace — the bare path and
    // every descendant — is reserved from the SPA fallback before it exists (module doc);
    // everything else is a static-asset request whose existence this module does not check
    // (Task 8).
    if path == "/blob" || path.starts_with("/blob/") {
        return Route::Reserved;
    }

    match method {
        "GET" | "HEAD" => Route::Asset,
        _ => Route::MethodNotAllowed { allow: "GET, HEAD" },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One row of §4.2's table (docs/design/gateway-crate.md §4.2), or one of the plan's
    /// named edge cases (docs/plans/gateway-crate-plan.md Task 4). `upgrade` only matters for
    /// `GET /rpc`; every other row passes `false` since `route` ignores it elsewhere.
    struct Row {
        method: &'static str,
        path: &'static str,
        upgrade: bool,
        expect: Route,
    }

    const TABLE_DRIVEN: &[Row] = &[
        // --- /rpc: GET decides Upgrade vs UpgradeRequired on the upgrade headers alone. ---
        Row {
            method: "GET",
            path: "/rpc",
            upgrade: true,
            expect: Route::Upgrade,
        },
        Row {
            method: "GET",
            path: "/rpc",
            upgrade: false,
            expect: Route::UpgradeRequired,
        },
        // --- /rpc: every other method is 405 Allow: GET, regardless of the upgrade flag. ---
        Row {
            method: "POST",
            path: "/rpc",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET" },
        },
        Row {
            method: "PUT",
            path: "/rpc",
            upgrade: true,
            expect: Route::MethodNotAllowed { allow: "GET" },
        },
        Row {
            method: "DELETE",
            path: "/rpc",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET" },
        },
        Row {
            // HEAD is not special-cased for /rpc the way it is for /healthz.
            method: "HEAD",
            path: "/rpc",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET" },
        },
        // --- /healthz: GET and HEAD both succeed; everything else is 405 Allow: GET, HEAD. ---
        Row {
            method: "GET",
            path: "/healthz",
            upgrade: false,
            expect: Route::Health,
        },
        Row {
            method: "HEAD",
            path: "/healthz",
            upgrade: false,
            expect: Route::Health,
        },
        Row {
            method: "PUT",
            path: "/healthz",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        Row {
            method: "POST",
            path: "/healthz",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        Row {
            method: "DELETE",
            path: "/healthz",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        // --- /blob/{hash}: reserved for every method (this plan's ruling is 404, never the
        // SPA fallback and never 503 — see the module doc). ---
        Row {
            method: "GET",
            path: "/blob/abc123",
            upgrade: false,
            expect: Route::Reserved,
        },
        Row {
            method: "HEAD",
            path: "/blob/abc123",
            upgrade: false,
            expect: Route::Reserved,
        },
        Row {
            method: "POST",
            path: "/blob/abc123",
            upgrade: false,
            expect: Route::Reserved,
        },
        Row {
            method: "PUT",
            path: "/blob/abc123",
            upgrade: false,
            expect: Route::Reserved,
        },
        Row {
            method: "DELETE",
            path: "/blob/abc123",
            upgrade: false,
            expect: Route::Reserved,
        },
        // A nested descendant is still under the reserved namespace.
        Row {
            method: "GET",
            path: "/blob/abc123/extra",
            upgrade: false,
            expect: Route::Reserved,
        },
        // The bare prefix (empty hash) is still reserved...
        Row {
            method: "GET",
            path: "/blob/",
            upgrade: false,
            expect: Route::Reserved,
        },
        // `/blob` with no trailing slash is still the plain GET of the reserved namespace: the
        // spec's rationale is openclaw's whole-namespace reservation (a plain GET or malformed
        // descendant must never fall through to the SPA), not the literal string `/blob/{hash}`.
        Row {
            method: "GET",
            path: "/blob",
            upgrade: false,
            expect: Route::Reserved,
        },
        // --- /rpc is an exact path, never a prefix: a naive `starts_with("/rpc")` would
        // wrongly route both of these to Upgrade. ---
        Row {
            method: "GET",
            path: "/rpcx",
            upgrade: true,
            expect: Route::Asset,
        },
        Row {
            method: "GET",
            path: "/rpc/",
            upgrade: true,
            expect: Route::Asset,
        },
        // --- everything else: GET/HEAD is a static-asset request (existence unknown here,
        // Task 8); any other method is 405 Allow: GET, HEAD. ---
        Row {
            method: "GET",
            path: "/sessions/01JD8",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "HEAD",
            path: "/sessions/01JD8",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "GET",
            path: "/",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "HEAD",
            path: "/",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "POST",
            path: "/",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        Row {
            method: "PUT",
            path: "/anything/at/all",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        // --- case sensitivity: neither `method` nor `path` is normalized before the table
        // lookup (docs/design/gateway-crate.md §4.2). Methods are matched byte-for-byte per
        // RFC 7231 §4.1, so a lowercase method is simply unrecognised and falls to the same
        // `MethodNotAllowed` a bad method gets anywhere else; paths are matched byte-for-byte
        // too, so an unmatched-case path falls through to the asset fallback like any other
        // unmatched path. ---
        Row {
            method: "get",
            path: "/rpc",
            upgrade: true,
            expect: Route::MethodNotAllowed { allow: "GET" },
        },
        Row {
            method: "get",
            path: "/healthz",
            upgrade: false,
            expect: Route::MethodNotAllowed { allow: "GET, HEAD" },
        },
        Row {
            method: "GET",
            path: "/RPC",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "GET",
            path: "/HEALTHZ",
            upgrade: false,
            expect: Route::Asset,
        },
        Row {
            method: "GET",
            path: "/BLOB/x",
            upgrade: false,
            expect: Route::Asset,
        },
    ];

    /// Table-driven over §4.2's own table (docs/design/gateway-crate.md §4.2): adding a route
    /// means adding a row to `TABLE_DRIVEN` here and a row to `route.rs`'s `TABLE` (plan Task
    /// 4's Done criterion).
    #[test]
    fn matches_the_whole_section_4_2_table() {
        for (index, row) in TABLE_DRIVEN.iter().enumerate() {
            let got = route(row.method, row.path, row.upgrade);
            assert_eq!(
                got, row.expect,
                "row {index}: route({:?}, {:?}, has_upgrade_headers={}) = {:?}, want {:?}",
                row.method, row.path, row.upgrade, got, row.expect
            );
        }
    }

    /// `http.rs` strips the query string before handing `route()` the path (Task 3), so a
    /// request line of `GET /rpc?x=1 HTTP/1.1` reaches this module as the plain path `"/rpc"`
    /// — indistinguishable from a request with no query string at all. This module never sees
    /// a query string and has no code that could special-case one; the composition is asserted
    /// here at the already-stripped path, without importing anything from `http.rs`.
    #[test]
    fn rpc_with_a_stripped_query_string_still_upgrades() {
        assert_eq!(route("GET", "/rpc", true), Route::Upgrade);
    }

    // -----------------------------------------------------------------------------------
    // Route::auth_carrier (Amendment A16, M3b)
    // -----------------------------------------------------------------------------------

    #[test]
    fn auth_carrier_is_subprotocol_for_both_rpc_outcomes() {
        // Upgrade and UpgradeRequired are both /rpc, and /rpc has exactly one carrier —
        // they differ only in whether the client also sent the Upgrade header.
        assert_eq!(Route::Upgrade.auth_carrier(), Some(Carrier::Subprotocol));
        assert_eq!(
            Route::UpgradeRequired.auth_carrier(),
            Some(Carrier::Subprotocol)
        );
    }

    #[test]
    fn auth_carrier_is_bearer_for_health() {
        assert_eq!(Route::Health.auth_carrier(), Some(Carrier::Bearer));
    }

    #[test]
    fn auth_carrier_is_none_for_asset_reserved_and_method_not_allowed() {
        // Asset: spec §5.3's explicit exception. Reserved and MethodNotAllowed: no natural
        // carrier and no data behind either response worth protecting — see auth_carrier's
        // own doc for the reasoning `route.rs` treats as settled rather than obvious.
        assert_eq!(Route::Asset.auth_carrier(), None);
        assert_eq!(Route::Reserved.auth_carrier(), None);
        assert_eq!(
            Route::MethodNotAllowed { allow: "GET" }.auth_carrier(),
            None
        );
        assert_eq!(
            Route::MethodNotAllowed { allow: "GET, HEAD" }.auth_carrier(),
            None
        );
    }

    #[test]
    fn auth_carrier_is_exhaustive_over_every_table_driven_row() {
        // Every row already exercised by `matches_the_whole_section_4_2_table` produces a
        // `Route` that `auth_carrier` accepts without panicking — this is mostly a
        // compile-time guarantee (no wildcard arm in `auth_carrier`'s own match), but this
        // test pins it as a runtime property too, over the exact same table.
        for row in TABLE_DRIVEN {
            let _ = row.expect.auth_carrier();
        }
    }
}
