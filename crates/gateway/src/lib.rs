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
//! As of this pass (S11, review 2026-08-23 — the module table above is current), eight of the
//! ten modules are implemented: [`http`] (Task 3), [`route`] (Task 4), [`fence`] (Task 5),
//! [`auth`] (Task 6), [`ws`] (Task 7), [`assets`] (Task 8), [`registry`] (Task 9) and
//! [`listen`] (Task 10) — plus [`config`], which landed whole in Task 1 because spec §11's
//! provenance rule is about auditability by reading one file. Only [`client`] remains the
//! empty scaffold Task 1 left it as, filled in by Task 13. `GatewayConfig` and `GatewayError`
//! — this module's own items, per the module map — landed in Task 10, in this very file;
//! `Listener` is Task 11's and is not yet implemented, so nothing here threads a socket yet.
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

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

// ---------------------------------------------------------------------------------------
// GatewayConfig
// ---------------------------------------------------------------------------------------

/// Everything `Listener::bind` (plan Task 11) needs to start serving, assembled by `cli`
/// (plan Task 14) from parsed argv plus a canonicalized cwd (spec §8.1, plan Task 10). Plain
/// data: no constructor, and no invariant is enforced by this type beyond what each field's
/// own type already guarantees — in particular, nothing here re-checks that `bind` is a
/// loopback address once the struct exists. [`listen::parse`] is what refuses a non-loopback
/// bind when a value comes from `--listen`, but a `GatewayConfig` built by hand (a test, a
/// future caller) can set any field to anything its type allows, which is exactly why spec
/// §5.4 point 1 has `Listener::bind` perform its own bind-address check rather than trusting
/// this type to have been validated upstream.
///
/// Holds no secret: the per-boot [`auth::Secret`] is minted inside `Listener::bind` itself,
/// once binding succeeds (spec §5.2, plan Task 11), never threaded in from outside — so
/// there is nothing here for a stray `{config:?}` to leak (Global Constraint 6). See
/// `tests::gateway_config_debug_contains_no_secret`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayConfig {
    /// The address to bind, already validated as loopback by [`listen::parse`] when built
    /// from `--listen ws://IP:PORT`. Port `0` requests an ephemeral port; resolving the port
    /// actually bound is `Listener::bind`'s job (plan Task 11, spec §6.5 step 1), not
    /// something this field tracks.
    pub bind: SocketAddr,

    /// The canonicalized project directory (spec §6.1) — the registry key, and the identity
    /// compared against every `DaemonRecord` read (spec §6.2, §6.4).
    pub cwd: PathBuf,

    /// Absolute path of the database this daemon opens. Part of the published record (spec
    /// §6.2); a second daemon for the same `cwd` with a different `db` reads back as
    /// `Foreign`, not the same daemon (spec §6.4, §6.5).
    pub db: PathBuf,

    /// `$HEPH_STATE_DIR` (default `~/.hephaestus`) — the root the registry (plan Task 9) and
    /// this daemon's log file live under (spec §6.1, §6.7).
    pub state_dir: PathBuf,

    /// `None` serves the embedded `web/dist` table; `Some(dir)` is `--assets DIR`, serving
    /// from a live directory instead so a Vite rebuild is visible without a `cargo build`
    /// (spec §7.5).
    pub assets_dir: Option<PathBuf>,

    /// The single extra `Origin` `--dev-origin` admits to the fence, for running Vite's own
    /// dev server on its own port (spec §7.5). `None` in the default configuration. Feeds
    /// `fence::FenceConfig::dev_origin` verbatim (plan Task 11) — this type holds no
    /// `FenceConfig` itself.
    pub dev_origin: Option<String>,

    /// `None` disables idle shutdown (`--idle-shutdown off`); `Some(d)` overrides
    /// `config::IDLE_SHUTDOWN` (spec §6.6).
    pub idle_shutdown: Option<Duration>,
}

// ---------------------------------------------------------------------------------------
// GatewayError
// ---------------------------------------------------------------------------------------

/// This crate's typed error (introduced here; `Listener::bind`/`run` and the idle-shutdown /
/// registry lifecycle, plan Tasks 11-12, are its producers). The one distinction this task
/// must establish is [`GatewayError::DaemonExists`] versus everything else: `cli` (plan Task
/// 14) maps exactly that variant to `ExitCode::from(config::EXIT_DAEMON_EXISTS)` (spec §6.5
/// step 3) and every other variant to a plain failed exit with the message on stderr. This is
/// not the crate's complete error surface — later tasks add more specific variants as their
/// own failures need them — only the one distinction Task 10 owes.
#[derive(Debug)]
pub enum GatewayError {
    /// `hard_link`-publishing the registry record (plan Task 9, spec §6.3) hit `EEXIST`: a
    /// daemon for this `cwd` is already running (spec §6.5 step 3). The daemon-side half of
    /// the start-race mutual exclusion — reported *before* the `SessionStore` is opened,
    /// which is what makes the exclusion real: the loser never becomes a second writer, even
    /// transiently.
    DaemonExists,

    /// Every other failure: a refused bind address, an I/O error, and whatever plan Tasks
    /// 11-12 need to report that isn't the one case above. Carries the message `cli` prints
    /// to stderr on a plain failed exit.
    Other(String),
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GatewayError::DaemonExists => {
                write!(f, "a daemon for this project is already running")
            }
            GatewayError::Other(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for GatewayError {}

#[cfg(test)]
mod tests {
    use super::*;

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

    // -- GatewayConfig / GatewayError (plan Task 10) -------------------------------------

    fn sample_config() -> GatewayConfig {
        GatewayConfig {
            bind: "127.0.0.1:53411".parse().unwrap(),
            cwd: PathBuf::from("/Users/alice/src/hephaestus"),
            db: PathBuf::from("/Users/alice/src/hephaestus/hephaestus.db"),
            state_dir: PathBuf::from("/Users/alice/.hephaestus"),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        }
    }

    /// Plan Task 10's Done criterion: `GatewayConfig` holds no secret, which is trivially
    /// true only because no field above is one. This is a tripwire, not a tautology — it
    /// fails the moment a future edit adds a field whose name or derived `Debug` output
    /// mentions a secret, which is exactly the mistake Global Constraint 6 exists to catch
    /// (the secret must be a type property, never a discipline someone has to remember).
    #[test]
    fn gateway_config_debug_contains_no_secret() {
        let debug = format!("{:?}", sample_config());
        assert!(
            !debug.to_lowercase().contains("secret"),
            "GatewayConfig's Debug output mentions a secret: {debug:?}"
        );
    }

    /// Pins the field set and its types by construction — if a later edit removes or
    /// renames a field, this fails to compile rather than silently passing.
    #[test]
    fn gateway_config_fields_round_trip() {
        let config = GatewayConfig {
            bind: "[::1]:0".parse().unwrap(),
            cwd: PathBuf::from("/tmp/project"),
            db: PathBuf::from("/tmp/project/hephaestus.db"),
            state_dir: PathBuf::from("/tmp/state"),
            assets_dir: Some(PathBuf::from("/tmp/web/dist")),
            dev_origin: Some("http://localhost:5173".to_string()),
            idle_shutdown: Some(Duration::from_secs(60)),
        };
        assert_eq!(config.bind, "[::1]:0".parse().unwrap());
        assert_eq!(config.cwd, PathBuf::from("/tmp/project"));
        assert_eq!(config.db, PathBuf::from("/tmp/project/hephaestus.db"));
        assert_eq!(config.state_dir, PathBuf::from("/tmp/state"));
        assert_eq!(config.assets_dir, Some(PathBuf::from("/tmp/web/dist")));
        assert_eq!(config.dev_origin, Some("http://localhost:5173".to_string()));
        assert_eq!(config.idle_shutdown, Some(Duration::from_secs(60)));
    }

    #[test]
    fn gateway_config_implements_debug_clone_partial_eq() {
        let config = sample_config();
        let cloned = config.clone();
        assert_eq!(config, cloned);
    }

    /// Plan Task 10's other Done criterion, restated as a test: `cli` (plan Task 14) must be
    /// able to tell `DaemonExists` apart from every other `GatewayError` to map it to
    /// `EXIT_DAEMON_EXISTS` (spec §6.5 step 3). `matches!` needs no `PartialEq` impl, so this
    /// is checked the same way a real caller would check it.
    #[test]
    fn gateway_error_daemon_exists_is_distinguishable_from_every_other_failure() {
        let daemon_exists = GatewayError::DaemonExists;
        let other = GatewayError::Other("bind failed".to_string());

        assert!(matches!(daemon_exists, GatewayError::DaemonExists));
        assert!(!matches!(other, GatewayError::DaemonExists));
    }

    #[test]
    fn gateway_error_display_texts() {
        assert_eq!(
            GatewayError::DaemonExists.to_string(),
            "a daemon for this project is already running"
        );
        assert_eq!(
            GatewayError::Other("bind failed: address in use".to_string()).to_string(),
            "bind failed: address in use"
        );
    }
}
