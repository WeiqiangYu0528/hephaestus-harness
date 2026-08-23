//! The network edge (spec: `docs/design/gateway-crate.md` §1; plan:
//! `docs/plans/gateway-crate-plan.md`, Task 1). A blocking WebSocket listener, a per-boot
//! secret plus Host/Origin fence, a per-project daemon registry, and an embedded static web
//! bundle — sitting beside `hephaestus_server`, never inside it (spec §1.4).
//!
//! The whole crate exists to turn a WebSocket into the `(impl BufRead + Send, impl Write +
//! Send)` pair `hephaestus_server::transport::serve` already takes, and to decide who is
//! allowed to get one (spec §1). It is not a dispatcher, not a store, not a second protocol,
//! and not a proxy (spec §1.4): no `match` on `Request`, no `ServerMessage` construction
//! after the socket is up, no `SessionStore`, no forwarding, no path rewriting.
//!
//! Module map (spec §1.3):
//!
//! | Module | Owns |
//! |---|---|
//! | [`http`] | `parse_head`, `RequestHead`, percent-decoding, the response writers |
//! | [`route`] | the §4.2 route table |
//! | [`fence`] | the Host / Origin / `Sec-Fetch-Site` DNS-rebinding gate |
//! | [`auth`] | `Secret`, the constant-time check, the two carriers |
//! | [`ws`] | the `101`, the `WsReader` / `WsWriter` adapters, control-frame policy |
//! | [`assets`] | the embedded `web/dist` bundle and the SPA fallback |
//! | [`registry`] | the daemon record: cwd → endpoint + secret |
//! | [`client`] | `connect` / `probe`, the half `cli` uses to attach and health-check |
//! | [`listen`] | the `--listen` grammar |
//! | [`config`] | every constant and its `PROVENANCE:` comment (spec §11) |
//!
//! Every module above is an empty scaffold as of this task (plan Task 1) except
//! [`config`], which lands whole because spec §11's provenance rule is about auditability by
//! reading one file. `Listener`, `GatewayConfig` and `GatewayError` — this module's own
//! items, per the module map — arrive in Tasks 10 and 11; nothing here threads a socket yet.
//!
//! This task also resolves spec §16 Q6 — whether `tungstenite`'s handshake helper is
//! reachable the way spec §4.1 assumes — by pinning `tungstenite = "0.28"`
//! (`default-features = false`, `features = ["handshake"]`) and compiling the two calls the
//! design depends on. The crate's own
//! `tests::derive_accept_key_matches_rfc_6455_worked_example` test (not a doc-linkable item —
//! it is `#[cfg(test)]`) is that resolution as an assertion; it is also spec §12(c)'s worked
//! example verbatim.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod assets;
pub mod auth;
pub mod client;
pub mod config;
pub mod fence;
pub mod http;
pub mod listen;
pub mod registry;
pub mod route;
pub mod ws;

#[cfg(test)]
mod tests {
    /// Spec §16 Q6's resolution, as an assertion: RFC 6455's own worked example (§1.3 of the
    /// RFC; also gateway-crate.md §12(c)'s worked example), pinning the symbol, the
    /// "handshake" feature, and the 0.28 version in one line. This fails to COMPILE — not
    /// just to pass — if a later bump moves or re-gates
    /// `tungstenite::handshake::derive_accept_key` (plan Task 1).
    #[test]
    fn derive_accept_key_matches_rfc_6455_worked_example() {
        let accept = tungstenite::handshake::derive_accept_key(b"dGhlIHNhbXBsZSBub25jZQ==");
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
    }

    /// Spec §16 Q6's other half: §4.1 writes the `101` itself and then takes the socket over
    /// with this exact signature. Pins the symbol, the `Role` path and the
    /// `Option<WebSocketConfig>` third parameter at COMPILE time (plan Task 1).
    #[test]
    fn from_raw_socket_takes_the_signature_section_4_1_assumes() {
        use tungstenite::protocol::{Role, WebSocket, WebSocketConfig};
        let config: Option<WebSocketConfig> = None;
        let ws = WebSocket::from_raw_socket(
            std::io::Cursor::new(Vec::<u8>::new()),
            Role::Server,
            config,
        );
        assert!(ws.get_ref().get_ref().is_empty());
    }
}
