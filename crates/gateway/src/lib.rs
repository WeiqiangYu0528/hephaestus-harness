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
//! All ten modules are implemented: [`http`] (Task 3), [`route`] (Task 4), [`fence`] (Task 5),
//! [`auth`] (Task 6), [`ws`] (Task 7), [`assets`] (Task 8), [`registry`] (Task 9), [`listen`]
//! (Task 10) — plus [`config`], which landed whole in Task 1 — [`client`] (Task 13), and
//! [`Listener`] itself (Task 11, this module's own item), which assembles all of the above:
//! `Listener::bind` performs spec §6.5's daemon-side steps 1-3, and `Listener::run` performs
//! steps 5-6, running the six-step handshake pipeline (spec §4.1: parse → fence → route → auth
//! → serve, Amendment A16) on a transient thread per accepted socket and driving
//! `server::transport::serve` from the dispatch thread for whichever one connection is
//! admitted at a time (spec §2.3).
//!
//! A later pass (J3, J4, J5/S1, S2; review 2026-08-24) closed three duplications an adversarial
//! review found between this file, `assets.rs`, `registry.rs` and `client.rs`: the `--assets
//! DIR` static-file decision table (`assets::Asset` gained a lifetime so this file's
//! `serve_configured` could call `assets::serve_from` instead of reimplementing it), the
//! `GET /healthz` probe and its `"hephaestus"` product literal (now `registry::probe` and
//! `registry::HEALTHZ_PRODUCT`, with `client::probe` and this file's `serve_health` as their
//! only other readers), and `client::connect`'s error type (folded into this file's own
//! [`GatewayError`] instead of a second, crate-local `ConnectError`).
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

use std::fs;
use std::io::{self, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_events::SCHEMA_VERSION;
use hephaestus_protocol::PROTOCOL_VERSION;
use hephaestus_server::Server;
use hephaestus_server::transport;

use crate::auth::Secret;
use crate::fence::FenceConfig;
use crate::http::{HeadError, RequestHead};
use crate::route::Route;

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

/// This crate's one typed error, produced by `Listener::bind`/`run`, the idle-shutdown /
/// registry lifecycle, and — since J4 (review 2026-08-24) — `client::connect`. The distinction
/// `cli` (Task 14) needs is [`GatewayError::DaemonExists`] versus everything else: it maps
/// exactly that variant to `ExitCode::from(config::EXIT_DAEMON_EXISTS)` (spec §6.5 step 3) and
/// every other variant to a plain failed exit with the message on stderr — that mapping is
/// unchanged by J4's new variants, since it only ever matches `DaemonExists` by name and falls
/// through to the same plain-failed-exit arm for anything else, [`GatewayError::Forbidden`]
/// included.
///
/// `client::connect` used to return a locally-defined `ConnectError` instead of this type: this
/// crate's own error type was `{DaemonExists, Other(String)}` when `client.rs` was written
/// concurrently with this file, which cannot type-distinguish a `403` from a plain connection
/// refusal — a distinction Task 15's discover-or-start loop requires and the plan itself
/// forbids solving by string-matching. Defining that distinction as its own type was the right
/// call at the time; leaving two error types in one crate for one workflow, once this file's
/// own concurrent-ownership blocker expired, was not. [`GatewayError::Forbidden`],
/// [`GatewayError::Refused`] and [`GatewayError::InvalidHandshake`] are `ConnectError`'s three
/// distinguishing variants, folded in verbatim; `ConnectError`'s fourth variant (`Io`, a plain
/// I/O failure with no distinction worth typing) folds into [`GatewayError::Other`] instead,
/// which already existed for exactly that shape of failure.
#[derive(Debug)]
pub enum GatewayError {
    /// `hard_link`-publishing the registry record (plan Task 9, spec §6.3) hit `EEXIST`: a
    /// daemon for this `cwd` is already running (spec §6.5 step 3). The daemon-side half of
    /// the start-race mutual exclusion — reported *before* the `SessionStore` is opened,
    /// which is what makes the exclusion real: the loser never becomes a second writer, even
    /// transiently.
    DaemonExists,

    /// Every other failure: a refused bind address, a plain I/O error (including what used to
    /// be `client::ConnectError::Io`), and whatever a caller needs to report that isn't one of
    /// this enum's other, more specific variants. Carries the message `cli` prints to stderr on
    /// a plain failed exit.
    Other(String),

    /// `client::connect`'s TCP connection itself could not be established — refused,
    /// unreachable, or the connect attempt's own share of the time budget ran out first.
    /// Carries the underlying [`std::io::Error`] for logging; never constructed once a byte has
    /// been exchanged with a peer. Distinct from [`GatewayError::Forbidden`] because Task 15's
    /// discover-or-start loop (spec §6.5) must tell "no daemon is listening here, safe to start
    /// one" apart from "a daemon IS listening here and rejected the secret".
    Refused(std::io::Error),

    /// `client::connect`'s peer answered `403 Forbidden` to the upgrade request (spec §5.5): a
    /// daemon is there and refused the secret — e.g. a stale registry entry pointing at someone
    /// else's process, or a bug. Never constructed for any other status.
    Forbidden,

    /// `client::connect`'s connection was established and the peer answered, but not with a
    /// valid, honest `101` upgrade to this crate's own protocol — a status other than
    /// `101`/`403`, a missing or incorrect `Sec-WebSocket-Accept`, a missing negotiated
    /// subprotocol, or a negotiated subprotocol other than exactly `hephaestus.v1` (including
    /// one that echoes the auth token back — see `client::connect`'s own doc).
    InvalidHandshake(String),
}

impl std::fmt::Display for GatewayError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GatewayError::DaemonExists => {
                write!(f, "a daemon for this project is already running")
            }
            GatewayError::Other(message) => write!(f, "{message}"),
            GatewayError::Refused(e) => write!(f, "connection refused: {e}"),
            GatewayError::Forbidden => write!(f, "the daemon rejected the secret (403)"),
            GatewayError::InvalidHandshake(reason) => {
                write!(f, "invalid WebSocket handshake: {reason}")
            }
        }
    }
}

impl std::error::Error for GatewayError {}

// ---------------------------------------------------------------------------------------
// Listener
// ---------------------------------------------------------------------------------------

/// Owns the bound socket, the per-boot secret, and everything else spec §6.5's daemon-side
/// steps need — the crate's one long-lived, `run`-blocking type (plan Task 11).
///
/// Deliberately **not** `Debug`. A derived impl would be structurally safe for every field
/// except `published`, which is the exact bytes `registry::publish` wrote — valid JSON
/// containing the secret's plaintext hex rendering — and `Vec<u8>`'s own derive would print
/// every byte. `registry.rs`'s `DaemonRecord`/`Discovery`/`RegistryError` all hand-write
/// `Debug` for the identical reason (Amendment A20, M3); the simpler, equally-safe choice
/// here is to implement none at all, since nothing needs to print a whole `Listener`.
pub struct Listener {
    tcp: TcpListener,
    addr: SocketAddr,
    secret: Arc<Secret>,
    fence: FenceConfig,
    config: GatewayConfig,
    /// The exact bytes `registry::publish` returned (S9's own reasoning, `registry.rs`):
    /// Task 12's compare-and-delete needs the caller's own copy of what it published, not a
    /// re-serialization that might drift from it. Unread by Task 11 itself — the seam Task
    /// 12 builds on.
    #[allow(dead_code)]
    published: Vec<u8>,
}

impl Listener {
    /// Performs spec §6.5's daemon-side steps 1-3: binds `config.bind` — refused as a typed
    /// error, with no socket ever opened, unless it is *exactly* `127.0.0.1` or `::1`
    /// (Amendment A19; Global Constraint 5) — resolves the actual port after a `:0` request,
    /// mints the per-boot [`auth::Secret`], and `hard_link`-publishes the registry record
    /// (`registry::publish`, plan Task 9).
    ///
    /// `EEXIST` (`registry::RegistryError::Taken`) returns [`GatewayError::DaemonExists`]
    /// **before this function has touched anything that would open a `SessionStore`** —
    /// indeed, before anything in this crate ever does: opening the store is spec §6.5 step
    /// 4, and it belongs to this function's *caller* (plan Task 14), never to
    /// `Listener::bind` itself. That is the whole of the mutual exclusion: the loser never
    /// becomes a second writer, not even transiently.
    ///
    /// Exposes the resolved endpoint ([`Listener::local_addr`], Amendment A2) so a caller can
    /// print the ready line between `bind` returning and `run` starting the accept thread.
    /// Does **not** expose the [`auth::Secret`] — nothing on the `run`/`serve` path needs it,
    /// the published record is how a client learns it, and a getter is a leak waiting for a
    /// `dbg!` (Global Constraint 6).
    pub fn bind(config: GatewayConfig) -> Result<Listener, GatewayError> {
        if !is_bindable_loopback(config.bind.ip()) {
            return Err(GatewayError::Other(format!(
                "refusing to bind {}: address must be exactly 127.0.0.1 or ::1 (spec \
                 gateway-crate.md §5.4 point 1, Amendment A19)",
                config.bind
            )));
        }

        let tcp = TcpListener::bind(config.bind)
            .map_err(|e| GatewayError::Other(format!("bind {}: {e}", config.bind)))?;
        let addr = tcp
            .local_addr()
            .map_err(|e| GatewayError::Other(format!("resolving bound address: {e}")))?;
        let secret =
            Secret::mint().map_err(|e| GatewayError::Other(format!("minting secret: {e}")))?;

        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .map_err(|e| {
                GatewayError::Other(format!("system clock is before the Unix epoch: {e}"))
            })?;

        let record = registry::DaemonRecord {
            cwd: cwd_string(&config),
            db: config.db.to_string_lossy().into_owned(),
            endpoint: format!("ws://{addr}"),
            secret: secret.to_registry_hex(),
            pid: std::process::id(),
            started_at,
            protocol_version: PROTOCOL_VERSION,
            schema_version: SCHEMA_VERSION,
            server_version: env!("CARGO_PKG_VERSION").to_string(),
        };

        let published = match registry::publish(&config.state_dir, &record) {
            Ok(bytes) => bytes,
            Err(registry::RegistryError::Taken) => return Err(GatewayError::DaemonExists),
            Err(other) => return Err(GatewayError::Other(other.to_string())),
        };

        let fence = FenceConfig {
            port: addr.port(),
            dev_origin: config.dev_origin.clone(),
        };

        Ok(Listener {
            tcp,
            addr,
            secret: Arc::new(secret),
            fence,
            config,
            published,
        })
    }

    /// The resolved bind endpoint (Amendment A2): `config.bind`'s IP with the actual port
    /// `TcpListener::bind` chose (never `0`, even if `config.bind`'s port was), so a caller
    /// can print `hephaestus-daemon ready ws://{addr}` (spec §6.5 step 6) between `bind`
    /// returning and `run` starting the accept thread — steps 5 and 6 may be inverted by the
    /// caller for exactly this reason (Amendment A2), because a client that connects in
    /// between waits in the kernel's listen backlog rather than being refused.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Runs the daemon (spec §6.5 steps 4-6, this crate's own half): starts the accept
    /// thread (census thread 1) and then becomes the dispatch thread (census thread 2)
    /// itself, looping on `admitted_rx.recv_timeout(config::IDLE_TICK)` — the same timer
    /// Task 12's idle clock drives (this task wires the tick and leaves the seam; it does
    /// not act on it) — and calling `server::transport::serve` for each admitted connection,
    /// the same call `cli::run_tui` makes over pipes (`crates/cli/src/main.rs`).
    ///
    /// `server` never crosses a thread boundary (Global Constraint 1): this function's own
    /// caller's thread is dispatch, for the whole of this call. **This call does not return in
    /// this task** (Task 12 adds the idle-shutdown return).
    ///
    /// The loop below also has a `RecvTimeoutError::Disconnected` arm, documented as "returns
    /// if the accept thread's `Sender` drops." **That arm is dead code today** (S6, security
    /// review 2026-08-23): the `Sender` (`HandshakeContext::admitted_tx`) lives inside the same
    /// `Arc<HandshakeContext>` this function's own loop holds onto for the `OnDrop` guard's
    /// `busy` access, so its strong count cannot reach zero while this function is still on the
    /// stack, and the accept thread's own clone alone is never the last one standing. Kept
    /// rather than deleted because it costs nothing to leave correct-if-unreachable, and because
    /// a future change that moves `admitted_tx` out of `HandshakeContext` (so the accept
    /// thread's clone really would be the last one when it exits) would make it live with no
    /// further change here — stated plainly rather than left to look like a return path this
    /// task actually exercises.
    pub fn run(&self, server: &mut Server) -> Result<(), GatewayError> {
        let limiter = Arc::new(HandshakeLimiter::new());
        let (admitted_tx, admitted_rx) = mpsc::channel::<WsConn>();

        // The busy flag is minted here, as `HandshakeContext.busy`'s own field type dictates
        // (`Default::default()` needs no type named at this call site — see `OnDrop`'s doc
        // for why that matters); `ctx.busy` below is how both this loop and every handshake
        // thread reach the same flag afterward.
        let ctx = Arc::new(HandshakeContext {
            secret: Arc::clone(&self.secret),
            fence: self.fence.clone(),
            assets_dir: self.config.assets_dir.clone(),
            cwd: cwd_string(&self.config),
            busy: Arc::new(Default::default()),
            admitted_tx,
        });

        let accept_tcp = self
            .tcp
            .try_clone()
            .map_err(|e| GatewayError::Other(format!("cloning listener socket: {e}")))?;
        let accept_ctx = Arc::clone(&ctx);
        let accept_limiter = Arc::clone(&limiter);
        // The accept thread (census thread 1). Deliberately not joined: shutdown is a clean
        // return from this function (spec §6.6), and the process is expected to exit shortly
        // after — nothing here needs a graceful way to unblock a thread parked in
        // `TcpListener::accept`, which closing the fd from another thread does not reliably
        // do on every platform anyway.
        thread::spawn(move || accept_loop(accept_tcp, accept_ctx, accept_limiter));

        loop {
            match admitted_rx.recv_timeout(config::IDLE_TICK) {
                Ok(conn) => {
                    // Never defused: the flag clears when `serve` returns, errors, OR
                    // *panics* — see `OnDrop`'s own doc for why that distinction matters.
                    let _guard = OnDrop::new(|| ctx.busy.store(false, Ordering::SeqCst));
                    if let Err(e) =
                        transport::serve(server, BufReader::new(conn.reader), conn.writer)
                    {
                        eprintln!("gateway: connection ended: {e}");
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Task 12's idle-shutdown predicate hooks in here (spec §6.6): "no
                    // admitted connection AND no running turn for IDLE_SHUTDOWN". This task
                    // wires the tick and leaves the seam; it does not return on its own.
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Unreachable today — see this function's own doc (S6). Kept as a fail-safe
                    // return rather than an `unreachable!()`: if it ever does fire, answering
                    // with a typed error is still strictly better than the alternative of
                    // falling through to `Ok(())`, and a panic here would be the wrong failure
                    // mode for a condition this function does not actually claim can happen.
                    return Err(GatewayError::Other(
                        "accept thread ended unexpectedly".to_string(),
                    ));
                }
            }
        }
    }
}

/// `true` iff `ip` is **exactly** `127.0.0.1` or `::1` (Amendment A19; Global Constraint 5)
/// — narrower than `IpAddr::is_loopback`, whose IPv4 half is the whole `127.0.0.0/8` block.
/// `listen::is_accepted_loopback` makes the identical ruling for `--listen`-parsed values but
/// is private to that module, and deliberately so: `GatewayConfig`'s own doc states why
/// `Listener::bind` needs its own independent check rather than trusting `listen::parse` ran
/// upstream — a config built by hand (a test, a future caller) can set `bind` to anything its
/// type allows.
fn is_bindable_loopback(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4 == Ipv4Addr::LOCALHOST,
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

/// `config.cwd` as the one `String` both [`registry::DaemonRecord::cwd`] and the `/healthz`
/// probe body's `cwd` need — a single conversion, called from both `Listener::bind` and
/// `Listener::run`, so the published record and this daemon's own liveness answer can never
/// independently drift from each other. This is exactly the property `registry::probe`
/// depends on (`health.cwd == record.cwd`) and the property a `dbg!`-typo one call site could
/// silently break if the two were derived separately.
fn cwd_string(config: &GatewayConfig) -> String {
    config.cwd.to_string_lossy().into_owned()
}

// ---------------------------------------------------------------------------------------
// The busy flag and the `1013` refusal (spec §2.3, Global Constraint 4)
// ---------------------------------------------------------------------------------------

/// Runs `action` when dropped, unless [`defuse`](Self::defuse) ran first. Generic over the
/// closure — rather than a guard typed directly at the atomic busy flag — specifically so
/// this file names that flag's own concrete type in exactly one place
/// (`HandshakeContext.busy`'s declaration): Task 11's own Done criterion greps this file for
/// the flag type's name and expects exactly one match, so that gui.md §8 item 2 can
/// **delete** the busy mechanism (Global Constraint 4) rather than untangle several typed
/// references to it scattered through this file.
///
/// Two call sites. `handle_upgrade` arms one around its own attempt to claim the busy slot
/// and defuses it only once a [`WsConn`] has actually been handed to dispatch over the
/// channel — an upgrade that fails, or a channel whose receiver is gone, must not leave the
/// flag claimed forever. `Listener::run` arms a second, *never*-defused guard around its own
/// call to `server::transport::serve`: "the flag is cleared when `serve` returns" must be
/// true whether `serve` returns normally, returns an error, or the call **panics** — a panic
/// is not a return, and one poisoned connection leaving the flag set would answer `1013` to
/// every later connection forever, which is exactly the failure mode `ws.rs`'s own
/// write-mutex poisoning handling exists to avoid one layer down (see that module's doc on
/// `WsReader::reply`). `Drop::drop` still runs during an unwind under this workspace's
/// default `panic = "unwind"` profile (no crate in this workspace sets `panic = "abort"`), so
/// the guard's `action` runs — clearing the flag — before the panic continues propagating out
/// of `run`. See `tests::on_drop_runs_its_action_even_when_the_guarded_call_panics`.
struct OnDrop<F: FnOnce()> {
    action: Option<F>,
}

impl<F: FnOnce()> OnDrop<F> {
    /// Arms a guard that will run `action` on drop unless [`defuse`](Self::defuse) runs
    /// first.
    fn new(action: F) -> Self {
        OnDrop {
            action: Some(action),
        }
    }

    /// Ownership of the cleanup this guard was armed for has moved elsewhere; it must no
    /// longer run.
    fn defuse(mut self) {
        self.action = None;
    }
}

impl<F: FnOnce()> Drop for OnDrop<F> {
    fn drop(&mut self) {
        if let Some(action) = self.action.take() {
            action();
        }
    }
}

// ---------------------------------------------------------------------------------------
// The handshake pipeline (spec §4.1's six steps, Amendment A16's corrected order)
// ---------------------------------------------------------------------------------------

/// One admitted connection, handed from a handshake thread to dispatch over a channel (spec
/// §2.1 threads 3 → 2) — exactly the pair `server::transport::serve` wants, wrapped in a
/// `BufReader` at the call site in `Listener::run` (the plan's own phrasing: "the same call
/// `cli::run_tui` makes over pipes").
struct WsConn {
    reader: ws::WsReader<TcpStream>,
    writer: ws::WsWriter<TcpStream>,
}

/// What every handshake thread needs, shared read-only (spec §2.1 thread 1's own list: "an
/// `Arc<Secret>`, the ... asset table, and the busy flag"). Built once per `Listener::run`
/// call and `Arc`-cloned into each transient thread; nothing in here is ever mutated except
/// through `busy`'s own atomic operations and `admitted_tx`'s own internal synchronization.
struct HandshakeContext {
    secret: Arc<Secret>,
    fence: FenceConfig,
    assets_dir: Option<PathBuf>,
    cwd: String,
    /// The one-connection-at-a-time gate (spec §2.3, Global Constraint 4). This is the
    /// crate's only mention of the flag's concrete type — see [`OnDrop`]'s doc for why.
    busy: Arc<std::sync::atomic::AtomicBool>,
    admitted_tx: mpsc::Sender<WsConn>,
}

/// Why [`read_head`] could not hand back a parsed [`RequestHead`] — the four classifications
/// spec §4.1 step 1 names, folded into one type because the caller answers all of them the
/// same shallow way (a fixed response, or none at all, then close).
enum HeadReadOutcome {
    /// [`HeadError::TooLarge`] — the caller answers `431`.
    TooLarge,
    /// [`HeadError::Malformed`] — the caller answers `400`. Carries the same fixed,
    /// non-secret reason [`http`] attaches.
    Malformed(&'static str),
    /// The deadline fired (`HEAD_READ_TIMEOUT`'s `SO_RCVTIMEO`, armed on the socket before
    /// this thread was spawned), the peer closed before completing the head, or some other
    /// I/O error interrupted the read — spec §4.1: "timeout → close with no response (a
    /// slowloris gets nothing to parse)". An ordinary early disconnect collapses into the
    /// same silent-close outcome as a genuine timeout: a browser tab closing mid-load is not
    /// a rejection worth logging.
    GiveUp,
}

/// Reads and parses one HTTP/1.1 request head off `stream` (spec §4.1 steps 1-3): bounded by
/// `MAX_HEAD_BYTES`, enforced by [`http::parse_head_incremental`] itself, and by
/// `HEAD_READ_TIMEOUT` as a **wall-clock deadline over this whole function**, re-armed as the
/// remaining time before every individual read. Uses the incremental parser specifically so a
/// read loop that grows its buffer one chunk at a time never rescans already-scanned bytes —
/// `http.rs`'s own doc on `parse_head_incremental` names this exact loop as the reason that
/// function exists at all.
///
/// **M2 (security review 2026-08-23): the caller used to arm `HEAD_READ_TIMEOUT` once, as
/// `SO_RCVTIMEO`, before this thread was spawned, and this function never touched it again.**
/// `SO_RCVTIMEO` bounds one `read()` syscall, not this function's own loop — a peer that
/// trickles one byte per interval shorter than `HEAD_READ_TIMEOUT` gets a fresh full window on
/// every read that arrives in time, so the real bound was `MAX_HEAD_BYTES x HEAD_READ_TIMEOUT`
/// (about 11.4 hours at this crate's own constants), not `HEAD_READ_TIMEOUT`. Proven live with a
/// one-byte-per-interval client: still open at `2.87x HEAD_READ_TIMEOUT` with no sign of
/// stopping. The fix computes a real deadline up front and re-arms `set_read_timeout` to
/// whatever remains before every read, giving up the moment none does — `client.rs`'s own
/// `read_response_head` (`client.rs:378-428`) already reads its mirror-image response head this
/// way; this loop now matches it rather than the two having diverged.
///
/// On success, also returns whatever bytes arrived after the head's own terminator in the same
/// buffer: a client may pipeline its first WebSocket frame into the same `write` as the upgrade
/// request, and this function's read loop can legitimately pull in the start of that frame
/// alongside the tail of the head in one `read()` call. Discarding it here was M3 (security
/// review 2026-08-23) — see [`head_terminator_end`] and `ws.rs`'s module doc.
fn read_head(stream: &mut TcpStream) -> Result<(RequestHead, Vec<u8>), HeadReadOutcome> {
    let deadline = Instant::now() + config::HEAD_READ_TIMEOUT;
    let mut buf: Vec<u8> = Vec::new();
    let mut scanned = 0usize;
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(HeadReadOutcome::GiveUp);
        }
        if stream.set_read_timeout(Some(remaining)).is_err() {
            return Err(HeadReadOutcome::GiveUp);
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(HeadReadOutcome::GiveUp),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(HeadReadOutcome::GiveUp);
            }
            Err(_) => return Err(HeadReadOutcome::GiveUp),
        }
        match http::parse_head_incremental(&buf, scanned) {
            Ok(head) => {
                let end = head_terminator_end(&buf);
                let leftover = buf.split_off(end);
                return Ok((head, leftover));
            }
            Err(HeadError::Incomplete) => scanned = buf.len(),
            Err(HeadError::TooLarge) => return Err(HeadReadOutcome::TooLarge),
            Err(HeadError::Malformed(reason)) => {
                return Err(HeadReadOutcome::Malformed(reason));
            }
        }
    }
}

/// The index of the first byte after `buf`'s head-terminating `\r\n\r\n`, given that
/// [`http::parse_head_incremental`] already proved one exists somewhere in `buf` (M3, security
/// review 2026-08-23). This is the exact same terminator that function's own internal
/// `find_terminator` found: a fresh scan from `0` always finds the *first* `\r\n\r\n`, and
/// nothing before it can contain one, or an earlier call on a shorter prefix of the same bytes
/// would already have returned `Incomplete`/`TooLarge`. A private, read-only re-scan rather than
/// a change to `http.rs`'s public surface — this round's touched files stop at
/// `lib.rs`/`ws.rs` (module doc) — run exactly once per successfully parsed head, so the O(n)
/// cost this adds is not the O(n²) `parse_head_incremental`'s own doc warns against (that hazard
/// is about rescanning on *every* read of a growing buffer, not once at the very end); `buf` at
/// this point is bounded by `MAX_HEAD_BYTES` plus at most one read chunk (4 KiB), so the rescan
/// itself is a few thousand byte comparisons at most.
fn head_terminator_end(buf: &[u8]) -> usize {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos + 4)
        .unwrap_or(buf.len())
}

/// One accepted TCP connection's entire lifetime on its own transient thread (spec §2.1
/// thread census, thread 3): spec §4.1's six steps — read, parse, fence, route, auth, serve
/// — in order, and then this function returns. It never stays for the connection's life
/// (that is census threads 4 and 5, spawned inside `server::transport::serve`, not here).
/// `stream` is dropped when this function returns, closing the socket from our side
/// regardless of which branch was taken.
fn handshake(mut stream: TcpStream, peer_port: u16, ctx: &HandshakeContext) {
    // Steps 1-3: read the head and parse it. `HEAD_READ_TIMEOUT` bounds this call as a real
    // wall-clock deadline (M2, security review 2026-08-23; `read_head`'s own doc) — the accept
    // loop's `set_read_timeout` before this thread was spawned only seeds the very first read's
    // `SO_RCVTIMEO`, which `read_head` now re-arms itself on every subsequent read. `leftover`
    // is whatever the same read that completed the head also pulled in past its terminator —
    // possibly the start of a pipelined WebSocket frame (M3) — threaded through to
    // `handle_upgrade` rather than dropped; `ws::upgrade` is what clears the read deadline on
    // the admitted path (plan Amendment A8), and nothing here sets or clears it again.
    let (head, leftover) = match read_head(&mut stream) {
        Ok(result) => result,
        Err(HeadReadOutcome::TooLarge) => {
            let _ = http::write_431(&mut stream);
            log_rejection(peer_port, "head too large");
            return;
        }
        Err(HeadReadOutcome::Malformed(reason)) => {
            let _ = http::write_400(&mut stream);
            log_rejection(peer_port, &format!("malformed head ({reason})"));
            return;
        }
        Err(HeadReadOutcome::GiveUp) => return,
    };

    // Step 4 (spec §4.1, Amendment A16): the fence, and only the fence, precedes routing.
    let fenced = match fence::decide(&head, &ctx.fence) {
        Ok(fenced) => fenced,
        Err(_) => {
            let _ = http::write_403(&mut stream);
            log_rejection(peer_port, "fence");
            return;
        }
    };

    // Step 5: route. Also selects the auth carrier, if any (Amendment A16) — routing must
    // run before auth because the carrier auth checks is chosen by which route matched.
    let has_upgrade = http::is_websocket_upgrade(&head);
    let matched_route = route::route(&head.method, &head.path, has_upgrade);

    // Step 6: auth, gated on the `Fenced` witness step 4 produced and the carrier step 5
    // selected. `Route::Asset`, `Route::Reserved` and `Route::MethodNotAllowed` select no
    // carrier at all (spec §5.3's one named exception, plus the two routes with nothing
    // behind either response worth protecting) and are served unconditionally.
    if let Some(carrier) = matched_route.auth_carrier()
        && auth::check(&fenced, &head, &ctx.secret, carrier).is_err()
    {
        let _ = http::write_403(&mut stream);
        log_rejection(peer_port, "auth");
        return;
    }

    match matched_route {
        Route::Asset => {
            let _ = serve_static(
                &mut stream,
                &head.method,
                &head.path,
                ctx.assets_dir.as_deref(),
            );
        }
        Route::Reserved => {
            let _ = http::write_404(&mut stream);
        }
        Route::MethodNotAllowed { allow } => {
            let _ = http::write_405(&mut stream, allow);
        }
        Route::UpgradeRequired => {
            let _ = http::write_426(&mut stream);
        }
        Route::Health => {
            serve_health(&mut stream, &head.method, &ctx.cwd);
        }
        Route::Upgrade => {
            handle_upgrade(stream, &head, leftover, peer_port, ctx);
        }
    }
}

/// [`Route::Upgrade`] (spec §2.3, §4.1 step 6 onward): the `1013` admission decision, then
/// either handoff to dispatch or the busy refusal. `stream`'s read deadline
/// (`HEAD_READ_TIMEOUT`, step 1) is still armed at this point; [`ws::upgrade`] is what clears
/// it (plan Amendment A8) on the admitted path. `leftover` is whatever `read_head` already
/// pulled in past the request head's own terminator (M3) — discarded on the busy-refusal path
/// below (the client already learns it was refused via the close frame's own code, so whatever
/// it pipelined ahead of that answer is moot), threaded through to [`ws::upgrade`] on the
/// admitted path so a pipelined first frame is not silently lost.
fn handle_upgrade(
    stream: TcpStream,
    head: &RequestHead,
    leftover: Vec<u8>,
    peer_port: u16,
    ctx: &HandshakeContext,
) {
    // `Route::Upgrade` only arises when `http::is_websocket_upgrade` was true, which
    // requires `Sec-WebSocket-Key` to be present — this is defensive, not reachable given
    // `route::route`'s own contract.
    let Some(sec_websocket_key) = head.header("Sec-WebSocket-Key") else {
        return;
    };

    // The `1013` refusal (Global Constraint 4, spec §2.3): `compare_exchange` AFTER the
    // fence and the secret check (both already done by the time `route` dispatched here) and
    // BEFORE the `101`.
    let claimed = ctx
        .busy
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();

    if !claimed {
        // Refusing *after* the `101` rather than before it is deliberate (spec §2.3): a
        // browser's `WebSocket` surfaces a failed handshake as a bare `error` event with no
        // status or body, so a pre-upgrade `503` is indistinguishable from "daemon is down",
        // while a close frame carries a code and a reason that reaches `onclose`. The
        // connection has already been admitted over `auth::Carrier::Subprotocol` — the only
        // carrier `Route::Upgrade` selects — which is what makes echoing `hephaestus.v1` back
        // correct here (`ws::refuse_with_close`'s own precondition doc; J2, security review
        // 2026-08-23: this used to build its own `tungstenite::WebSocket` directly in this
        // file, the crate's fourth `from_raw_socket` site, instead of reusing `ws.rs`'s own
        // config and close-frame construction).
        ws::refuse_with_close(
            stream,
            sec_websocket_key,
            tungstenite::protocol::frame::coding::CloseCode::Again,
            "busy: one client at a time until multi-client lands (gui.md §8 stage 2)",
        );
        return;
    }

    // A guard clears the flag again if this attempt claims the slot but never completes the
    // handoff to dispatch below — an upgrade that fails after claiming the slot must not
    // wedge every later connection behind a flag nothing will ever clear.
    let guard = OnDrop::new(|| ctx.busy.store(false, Ordering::SeqCst));
    match ws::upgrade(stream, sec_websocket_key, leftover) {
        Ok((reader, writer)) => {
            if ctx.admitted_tx.send(WsConn { reader, writer }).is_ok() {
                // Ownership of clearing the flag transfers to dispatch's own guard, armed
                // around its call to `server::transport::serve`.
                guard.defuse();
            }
            // `send` failing means dispatch (or the whole `run` loop) is gone; nobody will
            // ever serve this connection, so the guard's drop below is the correct clear.
        }
        Err(_) => {
            log_rejection(peer_port, "upgrade");
        }
    }
}

/// [`Route::Health`] (spec §6.4): the exact two-field body [`registry::HealthBody`] defines,
/// built from the same `cwd` string [`Listener::bind`] published — see [`cwd_string`]'s own
/// doc for why that matters. `HEAD` gets the same headers with no body (RFC 7231 §4.3.2),
/// exactly like a static-asset hit.
///
/// `product` reads `registry::HEALTHZ_PRODUCT` (J5/S1, review 2026-08-24) rather than a second,
/// independent `"hephaestus"` literal: before this pass, this file carried its own copy (pinned
/// equal to `registry.rs`'s private const only by an end-to-end test,
/// `tests::healthz_body_matches_what_registrys_probe_expects_and_discover_reports_live`, rather
/// than by the type system), and `client.rs` carried a *third*, bare inline copy with no test
/// pinning it to either. One `pub(crate) const`, three readers now.
fn serve_health(w: &mut dyn Write, method: &str, cwd: &str) {
    let body = registry::HealthBody {
        product: registry::HEALTHZ_PRODUCT.to_string(),
        cwd: cwd.to_string(),
    };
    let bytes = serde_json::to_vec(&body).expect("HealthBody has no fallible Serialize path");
    let result = if method == "HEAD" {
        http::write_200_head(w, "application/json", "no-cache", bytes.len())
    } else {
        http::write_200(w, "application/json", "no-cache", &bytes)
    };
    let _ = result;
}

// ---------------------------------------------------------------------------------------
// Static assets for a configured (`--assets DIR`) root (spec §7.5)
// ---------------------------------------------------------------------------------------

/// Dispatches a [`Route::Asset`] request to the embedded bundle, or, when `--assets DIR` was
/// configured, to a live directory read fresh per request. Both paths now go through
/// `assets::serve_from` (J3, security review 2026-08-24): `assets::Asset` gained a lifetime
/// parameter specifically so a configured hit can be a one-element table built from bytes this
/// module just read off disk, in place of the independent ~120-line routine this function used
/// to dispatch to instead — eight of that routine's rules (the method/`Allow` row, the
/// traversal row, the extension gate, the `/index.html` fallback target, the `HEAD`/`GET`
/// split, MIME derivation, the `Cache-Control` value, and the check ordering) duplicated
/// `assets.rs`'s own, and two had already drifted (the `503` row and the traversal check) by
/// the time this was found. See `assets.rs`'s module doc ("One decision table, two sources")
/// for the other half of this fix.
fn serve_static(
    w: &mut dyn Write,
    method: &str,
    path: &str,
    assets_dir: Option<&Path>,
) -> io::Result<()> {
    match assets_dir {
        None => assets::serve(w, method, path),
        Some(dir) => serve_configured(dir, w, method, path),
    }
}

/// [`serve_static`]'s configured-root routine. Resolves this one request's own candidate bytes
/// off disk, then hands `assets::serve_from` a table containing exactly what it needs to decide
/// correctly — the direct hit if [`read_configured_asset`] finds one, or the `/index.html`
/// fallback target if it does not — so the extension gate, the fallback target, the `HEAD`/`GET`
/// split, MIME derivation, and the `Cache-Control` value are `serve_from`'s own decision, made
/// once, not re-derived here.
///
/// [`configured_assets_dir_is_missing_or_empty`] is checked first and separately, because it
/// answers a different question than any per-request table can: not "did this one candidate
/// resolve" but "is there anything at all behind this root" (spec §7.5: "Same routing, same
/// status codes" as the embedded path's own `assets::ASSETS.is_empty()` check). An empty root
/// hands `serve_from` an explicitly empty table, so its `503` fires through the same call site
/// the embedded path uses, naming the `--assets` flag via `AssetSource::Configured`'s own `dir`
/// field rather than the build command.
///
/// A non-empty root whose candidates (the direct path *and* the fallback) both miss is resolved
/// directly, without calling `assets::serve_from`: an *empty per-request table* would otherwise
/// look identical to an *empty root* to `serve_from`'s own check, which would wrongly answer
/// `503` for what is really an ordinary miss — a malformed dev build missing its own
/// `index.html`, the configured-root shape of `assets.rs`'s own
/// `a_non_empty_table_missing_index_html_falls_back_to_404_not_a_panic`. Both of `serve_from`'s
/// `404` arms for this shape write the identical body regardless of `path`'s extension, so
/// resolving it here is not a second copy of the extension-gate decision: that decision's
/// outcome does not change the answer when there is nothing to fall back to either way. Method
/// and traversal are re-checked in this one branch, via the exact functions `serve_from` itself
/// uses (`assets::is_path_traversal`, never a second traversal implementation) — an empty
/// *candidate* table is not safe to hand `serve_from` for this shape, so this branch cannot
/// simply delegate to it the way every other outcome does.
fn serve_configured(dir: &Path, w: &mut dyn Write, method: &str, path: &str) -> io::Result<()> {
    let source = assets::AssetSource::Configured { dir };

    if configured_assets_dir_is_missing_or_empty(dir) {
        return assets::serve_from(&[], source, w, method, path);
    }

    let candidate = match read_configured_asset(dir, path) {
        Some(bytes) => Some((path, bytes)),
        None if path != "/index.html" => {
            read_configured_asset(dir, "/index.html").map(|bytes| ("/index.html", bytes))
        }
        None => None,
    };

    let Some((served_path, bytes)) = candidate else {
        if method != "GET" && method != "HEAD" {
            return http::write_405(w, "GET, HEAD");
        }
        if assets::is_path_traversal(path) {
            return http::write_403(w);
        }
        return http::write_404(w);
    };

    let table = [assets::Asset {
        path: served_path,
        mime: assets::mime_for(assets::extension_of(served_path)),
        bytes: &bytes,
    }];
    assets::serve_from(&table, source, w, method, path)
}

/// `true` when `dir` cannot serve anything at all — missing entirely, not readable as a
/// directory, or present but empty — the configured-root equivalent of `assets::serve`'s "empty
/// table" check (S5, security review 2026-08-23; spec §7.5: "Same routing, same status codes" as
/// the embedded path, which already answers `503` for this case via `assets::ASSETS.is_empty()`
/// — the configured path had no equivalent, so a typo'd `--assets` value answered `404` to every
/// request, including `/`, indistinguishable from an honest miss rather than a wrong flag).
fn configured_assets_dir_is_missing_or_empty(dir: &Path) -> bool {
    match fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(_) => true,
    }
}

/// Reads `path` (already traversal-checked by the caller against `..` segments) relative to
/// `dir`, fresh off disk, refusing to serve anything outside `dir` even so — `None` for that
/// case exactly as for an ordinary miss, a directory, or a permission error, all of which
/// collapse into the same "not found here" outcome the caller already has a fallback for.
///
/// **M1 (security review 2026-08-23): this used to `strip_prefix('/')`, which removes exactly
/// one leading slash, then `dir.join(relative)`.** A target of `//abs/path` passes the caller's
/// `is_path_traversal` check (it starts with `/` and contains no `..` segment), arrives here as
/// `/abs/path` after one slash is stripped — still absolute — and `Path::join` with an absolute
/// argument *discards the base* (`dir.join("/abs/path") == Path::new("/abs/path")`), reading any
/// file on the host an unauthenticated `--assets` request can name. Proven live against a real
/// `Listener`: `GET //var/.../secret.txt` answered `200` with the file's contents.
///
/// The fix is containment, not a second traversal check: strip every leading slash (so a
/// multiply-slashed target can never re-become absolute after stripping), canonicalize `dir`
/// and the joined candidate, and require the candidate to still start with the canonicalized
/// root. Canonicalizing also closes a symlink escape `fs::read` alone would still follow — a
/// symlink inside `dir` pointing outside it now fails the `starts_with` check on its resolved
/// target, not its unresolved name.
fn read_configured_asset(dir: &Path, path: &str) -> Option<Vec<u8>> {
    let root = dir.canonicalize().ok()?;
    let candidate = root
        .join(path.trim_start_matches('/'))
        .canonicalize()
        .ok()?;
    if !candidate.starts_with(&root) {
        return None;
    }
    fs::read(candidate).ok()
}

// ---------------------------------------------------------------------------------------
// The accept thread (spec §2.1 thread 1) and `MAX_PENDING_HANDSHAKES` (spec §2.1)
// ---------------------------------------------------------------------------------------

/// Census thread 1: owns the `TcpListener`, blocks in `accept()`, sets `TCP_NODELAY` on
/// every accepted stream (spec §2.5) and spawns one transient handshake thread per socket
/// (census thread 3), bounded by [`HandshakeLimiter`]. An `accept()` error is logged and the
/// loop retries — matching `std::net::TcpListener::incoming`'s own documented behavior of
/// never stopping on one — rather than treated as fatal to the whole daemon over what is
/// usually a transient condition (`ECONNABORTED`, a momentary `EMFILE`); a persistent failure
/// here would otherwise silently and permanently stop the daemon from accepting anything,
/// with no way for a caller to notice short of a client timing out. Retries are paced by
/// [`accept_error_backoff`] rather than immediate (S3, security review 2026-08-23): `incoming`'s
/// own documented behavior is to *yield* the error to its caller, which this function has none
/// to yield to (its only channel, `admitted_tx`, carries admitted connections, not `io::Error`),
/// so retrying is the only option — but retrying with no backoff at all, under a persistent
/// condition like `EMFILE` (reachable here: every one of `MAX_PENDING_HANDSHAKES` handshake
/// threads holds a file descriptor), makes `accept()` return immediately forever, a 100%-CPU
/// loop writing unboundedly into the daemon log.
fn accept_loop(tcp: TcpListener, ctx: Arc<HandshakeContext>, limiter: Arc<HandshakeLimiter>) {
    let mut consecutive_accept_failures: u32 = 0;
    loop {
        match tcp.accept() {
            Ok((stream, peer_addr)) => {
                consecutive_accept_failures = 0;
                let _ = prepare_accepted_stream(&stream);
                // Step 1's deadline (spec §4.1): `SO_RCVTIMEO`, armed here so it is in force
                // before the handshake thread's very first read — not a property of the read
                // loop itself (`read_head` re-arms it on every subsequent read of its own,
                // M2). `ws::upgrade` is what clears it again on the admitted path (plan
                // Amendment A8); nothing past this point sets or clears it a second time.
                let _ = stream.set_read_timeout(Some(config::HEAD_READ_TIMEOUT));
                // Claim AFTER accept, never before: claiming first would reserve a slot for a
                // connection that does not exist yet while this thread waits for one to
                // arrive, artificially lowering the real bound by one.
                //
                // M2 (security review 2026-08-23): this used to be a BLOCKING `acquire()`, so
                // once every slot was held (proven reachable with 64 partial-head connections
                // whose own read never timed out — the companion bug this same review found in
                // `read_head`), this accept thread stopped calling `accept()` at all, which
                // stopped EVERY later connection from being served, static assets included —
                // directly violating spec §2.3's "static asset requests... stay concurrent"
                // *in spirit*, one resource bound over: it is not the busy flag §2.3 names, but
                // the accept loop blocking on ANY resource wedges the same way. `try_acquire`
                // never blocks: at the bound, this refuses the one connection over it and goes
                // straight back to `accept()`, so a saturated bound slows down only the
                // connections actually over it, never the loop itself.
                if !limiter.try_acquire() {
                    log_rejection(peer_addr.port(), "handshake slots exhausted");
                    // `stream` drops here, closing the connection with no response — it is
                    // unauthenticated and un-fenced at this point, so writing anything (a
                    // `503` included) is refused for the same reason a pre-fence response
                    // always is (spec §5.1).
                    continue;
                }
                let thread_ctx = Arc::clone(&ctx);
                let thread_limiter = Arc::clone(&limiter);
                thread::spawn(move || {
                    let _permit = LimiterGuard {
                        limiter: &thread_limiter,
                    };
                    handshake(stream, peer_addr.port(), &thread_ctx);
                });
            }
            Err(e) => {
                consecutive_accept_failures += 1;
                let backoff = accept_error_backoff(consecutive_accept_failures);
                eprintln!(
                    "gateway: accept failed, retrying in {backoff:?} \
                     ({consecutive_accept_failures} consecutive failures): {e}"
                );
                thread::sleep(backoff);
            }
        }
    }
}

/// Initial delay before [`accept_loop`] retries after one `accept()` failure (S3, security
/// review 2026-08-23), doubling per additional *consecutive* failure up to
/// [`ACCEPT_ERROR_BACKOFF_MAX`]. Not a `pub const` in `config.rs` (Global Constraint 8): this
/// round's touched files are `lib.rs`/`ws.rs` only (module doc), and the value is a judgment
/// call about bounding a CPU spin, not a provenanced peer-harness default the way `config.rs`'s
/// own constants are — flagged here rather than added to that file's provenance-checked table
/// out of turn.
const ACCEPT_ERROR_BACKOFF_MIN: Duration = Duration::from_millis(10);

/// Ceiling for [`accept_error_backoff`]'s doubling: a persistent failure (`EMFILE`) settles at
/// retrying once a second rather than spinning, without this loop ever giving up outright.
const ACCEPT_ERROR_BACKOFF_MAX: Duration = Duration::from_secs(1);

/// The delay [`accept_loop`] waits before its next `accept()` after `consecutive_failures` in a
/// row, doubling from [`ACCEPT_ERROR_BACKOFF_MIN`] and capped at [`ACCEPT_ERROR_BACKOFF_MAX`] —
/// a pure function of the count so it is testable without spinning up threads or a real
/// exhausted-descriptor condition.
fn accept_error_backoff(consecutive_failures: u32) -> Duration {
    let doublings = consecutive_failures.saturating_sub(1).min(10);
    (ACCEPT_ERROR_BACKOFF_MIN.saturating_mul(1 << doublings)).min(ACCEPT_ERROR_BACKOFF_MAX)
}

/// `TCP_NODELAY` on every accepted stream (spec §2.5): `write_message` flushes per frame
/// (`transport.rs:302-304`), and Nagle interacting with delayed ACK adds up to 40ms of
/// latency per token during a `StreamDelta` burst. A standalone function, called from the
/// accept loop, so a test can assert the property directly against a real accepted
/// `TcpStream` without spinning up the whole accept thread.
fn prepare_accepted_stream(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)
}

/// Bounds transient handshake threads in flight at once (`config::MAX_PENDING_HANDSHAKES`,
/// spec §2.1). The accept thread calls [`try_acquire`](Self::try_acquire) — after `accept()`
/// has already returned a real connection, never before — which claims a slot immediately or
/// refuses immediately; it never blocks.
///
/// **M2 (security review 2026-08-23): this used to block** (a `Condvar`-based `acquire()` that
/// waited for a slot to free), which sounded harmless — "a burst past the bound leaves further
/// connections queued in the kernel's listen backlog rather than spawning unboundedly many
/// threads" — but the accept thread itself has no slot to give away while it waits, so
/// `accept()` starves too: an attacker who exhausts every slot with slow or idle connections
/// also stops the daemon from accepting the *next* TCP connection at all, including an honest
/// client asking only for a static asset, which spec §2.3 rules must "stay concurrent"
/// regardless of the WebSocket path's own admission state. Proven live: with 64 partial-head
/// connections held, a well-behaved 65th request got zero bytes, ever. `try_acquire` refuses
/// instead of waiting, so a saturated bound slows down only the connections actually over it.
///
/// Poisoning is recovered rather than propagated (`unwrap_or_else`, `PoisonError::into_inner`)
/// — a panic while briefly holding this lock (never across a whole handshake) must not wedge
/// every future `try_acquire`/`release` for the rest of the daemon's life.
struct HandshakeLimiter {
    count: Mutex<usize>,
}

impl HandshakeLimiter {
    /// A fresh limiter with no slots claimed.
    fn new() -> Self {
        HandshakeLimiter {
            count: Mutex::new(0),
        }
    }

    /// Claims one slot if fewer than `MAX_PENDING_HANDSHAKES` are already held, without
    /// blocking. `false` means the caller must refuse the connection rather than wait — see
    /// this type's own doc for why waiting here is refused.
    fn try_acquire(&self) -> bool {
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        if *count >= config::MAX_PENDING_HANDSHAKES {
            return false;
        }
        *count += 1;
        true
    }

    /// Releases one previously-claimed slot.
    fn release(&self) {
        let mut count = self.count.lock().unwrap_or_else(PoisonError::into_inner);
        *count = count.saturating_sub(1);
    }
}

/// Releases one [`HandshakeLimiter`] slot when dropped — covers a panicking handshake thread
/// exactly as [`OnDrop`] covers a panicking `serve` call, so a bug in one connection's
/// handling cannot also starve every future connection of a handshake slot.
struct LimiterGuard<'a> {
    limiter: &'a HandshakeLimiter,
}

impl Drop for LimiterGuard<'_> {
    fn drop(&mut self) {
        self.limiter.release();
    }
}

// ---------------------------------------------------------------------------------------
// Rejection logging (spec §5.5)
// ---------------------------------------------------------------------------------------

/// Every rejection, logged with the peer port and the failed check, never a header value
/// (spec §5.5) — a rejection nobody can see is a rejection nobody can debug. Plain
/// `eprintln!`: this crate has no logging dependency, and stderr *is* the daemon log (spec
/// §8.5 — the parent redirects the child's stderr to `daemons/<key>.log`).
///
/// `check` is necessarily coarser than "which of Host/`Sec-Fetch-Site`/Origin failed" for a
/// fence rejection, and coarser than "which byte differed" for an auth rejection: both
/// `fence::decide` and `auth::check` return a single detail-free `Verdict::Refuse` by design
/// (their own module docs: a fence failure "looks identical from the outside", deliberately,
/// so a probing attacker learns nothing from timing or shape). This function logs the
/// *stage* that refused a request — `"fence"`, `"auth"`, `"head too large"`, and so on — which
/// is everything the type system hands back to a caller at this layer.
fn log_rejection(peer_port: u16, check: &str) {
    eprintln!("gateway: rejected 127.0.0.1:{peer_port}: {check}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    use hephaestus_server::{SessionStore, SystemClock};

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

    // -- Test infrastructure (plan Task 11) -----------------------------------------------
    //
    // No `thread::sleep` anywhere below (Global Constraint 15): every wait is either a
    // blocking read/recv with an explicit deadline, or — for `HEAD_READ_TIMEOUT`, which
    // Task 11 does not make injectable — a real wait bounded by a deadline comfortably past
    // the fixed constant, which is a genuine blocking-read-with-a-deadline, not a sleep.

    /// A fresh, collision-free temp path — no `tempfile` dependency, mirroring
    /// `crates/tui/tests/end_to_end.rs:62-73`'s own scheme (copied, not shared: no shared
    /// test crate exists). Used for both directories and files; callers create whatever they
    /// need under it.
    fn unique_temp_path(label: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "hephaestus-gateway-test-{label}-{}-{now_ns}-{n}",
            std::process::id()
        ))
    }

    /// A `Listener` bound and running in the background over a bare `Server`, plus enough to
    /// talk to it. The secret is recovered from the published registry record — the SAME
    /// channel a real client uses — never from a `Listener` getter, because there isn't one
    /// (Global Constraint 6; see `Listener::bind`'s own doc).
    struct RunningDaemon {
        addr: SocketAddr,
        secret_hex: String,
        state_dir: PathBuf,
        cwd: PathBuf,
        db: PathBuf,
    }

    fn spawn_daemon() -> RunningDaemon {
        spawn_daemon_with(|_| {})
    }

    fn spawn_daemon_with(customize: impl FnOnce(&mut GatewayConfig)) -> RunningDaemon {
        let state_dir = unique_temp_path("daemon-state");
        let cwd = unique_temp_path("daemon-cwd");
        let db = cwd.join("hephaestus.db");
        let mut config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.clone(),
            db: db.clone(),
            state_dir: state_dir.clone(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        customize(&mut config);

        let listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        let addr = listener.local_addr();
        let secret_hex = read_published_secret_hex(&state_dir, &cwd.to_string_lossy());

        fs::create_dir_all(&cwd).expect("create the session store's parent directory");
        let store = SessionStore::open(&db, Box::new(SystemClock))
            .expect("opening a fresh SessionStore must succeed");
        let mut server = Server::new(store);

        thread::spawn(move || {
            let _ = listener.run(&mut server);
        });

        RunningDaemon {
            addr,
            secret_hex,
            state_dir,
            cwd,
            db,
        }
    }

    /// Reads a published record straight off disk and returns its `secret` field — the exact
    /// channel `client::connect` (Task 13) will use, and the ONLY channel: `Listener` itself
    /// exposes no secret getter.
    fn read_published_secret_hex(state_dir: &Path, cwd: &str) -> String {
        let path = state_dir
            .join("daemons")
            .join(format!("{}.json", registry::key_for_cwd(cwd)));
        let bytes = fs::read(path).expect("published record must be readable");
        let record: registry::DaemonRecord =
            serde_json::from_slice(&bytes).expect("published record must decode");
        record.secret
    }

    /// A `GET /rpc` upgrade request offering both the fixed protocol token and the secret,
    /// with a good `Host`/`Origin` for `port` — everything spec §12(c)'s worked example
    /// requires. Uses RFC 6455 §1.3's own worked-example key so the expected accept key is
    /// always the same well-known literal.
    fn rpc_upgrade_request(port: u16, secret_hex: &str) -> String {
        format!(
            "GET /rpc HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Origin: http://127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: hephaestus.v1, hephaestus.auth.{secret_hex}\r\n\
             \r\n"
        )
    }

    /// The byte offset immediately after `\r\n\r\n` in `buf`, if present.
    fn find_double_crlf(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
    }

    /// Connects to `addr`, writes `request`, and reads back the response head — up to and
    /// including the blank line — within `deadline`. Returns the still-open stream, the head
    /// as text, and whatever bytes the same `read` call also pulled in past the terminator
    /// (e.g. the start of a WebSocket frame immediately following a `101`), which a caller
    /// that keeps reading (`tungstenite::WebSocket::from_partially_read`) must not discard.
    fn send_and_read_head(
        addr: SocketAddr,
        request: &str,
        deadline: Duration,
    ) -> (TcpStream, String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream
            .set_read_timeout(Some(deadline))
            .expect("set_read_timeout");
        stream.write_all(request.as_bytes()).expect("write request");

        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream
                .read(&mut chunk)
                .expect("read response head before the deadline");
            assert!(n > 0, "peer closed before a complete response head arrived");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_double_crlf(&buf) {
                let head = String::from_utf8(buf[..pos].to_vec()).expect("response head is UTF-8");
                let leftover = buf[pos..].to_vec();
                return (stream, head, leftover);
            }
        }
    }

    // -- bind (Task 11's own test list, items 1-2) ----------------------------------------

    #[test]
    fn bind_refuses_non_loopback_and_opens_no_socket() {
        // Reserve a real ephemeral port, then free it, so the refused binds below target a
        // port known to be free — and an ordinary bind to that exact port immediately
        // afterward proves nothing was left listening on it.
        let probe = TcpListener::bind("127.0.0.1:0").expect("reserve a free port");
        let port = probe.local_addr().expect("local_addr").port();
        drop(probe);

        let state_dir = unique_temp_path("bind-refuse-state");
        for bad in ["0.0.0.0", "192.168.1.1", "127.0.0.2"] {
            let config = GatewayConfig {
                bind: format!("{bad}:{port}").parse().unwrap(),
                cwd: unique_temp_path("bind-refuse-cwd"),
                db: PathBuf::from("unused.db"),
                state_dir: state_dir.clone(),
                assets_dir: None,
                dev_origin: None,
                idle_shutdown: None,
            };
            match Listener::bind(config) {
                Err(GatewayError::Other(message)) => {
                    assert!(
                        message.contains("127.0.0.1") && message.contains("::1"),
                        "refusal for {bad} should name both accepted addresses: {message}"
                    );
                }
                Err(GatewayError::DaemonExists) => {
                    panic!("{bad} unexpectedly reported DaemonExists")
                }
                Ok(_) => panic!("{bad} must be refused, but bind succeeded"),
                // `Listener::bind` never constructs `Refused`/`Forbidden`/`InvalidHandshake`
                // (J4, review 2026-08-24) -- those are `client::connect`'s own variants of this
                // same crate-wide `GatewayError`, unreachable from the bind path.
                Err(other) => panic!("{bad}: unexpected error variant: {other:?}"),
            }
        }

        // No socket was left open on `port` by any of the refused attempts above.
        let reclaim = TcpListener::bind(("127.0.0.1", port));
        assert!(
            reclaim.is_ok(),
            "port {port} is still bound after every refusal -- Listener::bind opened a \
             socket on the refusal path"
        );
    }

    #[test]
    fn bind_twice_same_cwd_second_is_daemon_exists_and_first_record_survives() {
        let state_dir = unique_temp_path("bind-twice-state");
        let cwd = unique_temp_path("bind-twice-cwd");

        let config_a = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.clone(),
            db: cwd.join("hephaestus.db"),
            state_dir: state_dir.clone(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        let listener_a = Listener::bind(config_a).expect("first bind must succeed");
        let record_path = state_dir.join("daemons").join(format!(
            "{}.json",
            registry::key_for_cwd(&cwd.to_string_lossy())
        ));
        let bytes_before = fs::read(&record_path).expect("first record must exist on disk");

        let losing_db = cwd.join("second-attempt.db");
        let config_b = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.clone(),
            db: losing_db.clone(),
            state_dir: state_dir.clone(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        match Listener::bind(config_b) {
            Err(GatewayError::DaemonExists) => {}
            Err(GatewayError::Other(message)) => {
                panic!("second bind for the same cwd should be DaemonExists, got Other({message})")
            }
            Ok(_) => panic!("second bind for the same cwd unexpectedly succeeded"),
            // See the identical wildcard arm in `bind_refuses_non_loopback_and_opens_no_socket`
            // above: `Listener::bind` never constructs `client::connect`'s three variants.
            Err(other) => panic!("unexpected error variant: {other:?}"),
        }

        // `Listener::bind` never opens a store, win or lose: the loser's `db` path was never
        // even created as a file.
        assert!(
            !losing_db.exists(),
            "the losing bind must never create a database file -- it never opens a store at \
             all, which is the actual mutual exclusion (spec §6.5 step 3)"
        );

        let bytes_after = fs::read(&record_path).expect("first record must still exist");
        assert_eq!(
            bytes_before, bytes_after,
            "the winner's record must be byte-identical after the loser's attempt"
        );

        drop(listener_a);
    }

    // -- The six-step pipeline over a real socket (Task 11's own test list, items 3-8) ----

    #[test]
    fn static_asset_request_needs_no_secret_but_still_needs_the_fence() {
        let daemon = spawn_daemon();

        // No Host at all: the fence refuses it before an asset lookup ever runs, even for a
        // route that needs no secret (spec §5.1: the fence is unconditional).
        let (_s, head, _) = send_and_read_head(
            daemon.addr,
            "GET / HTTP/1.1\r\nConnection: close\r\n\r\n",
            Duration::from_secs(2),
        );
        assert!(
            head.starts_with("HTTP/1.1 403"),
            "no Host header must be fenced: {head}"
        );

        // A good fence, no secret at all: reaches the asset path and gets the empty-table
        // `503` -- proving auth really was skipped for `Route::Asset`, not merely untested.
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (_s, head, _) = send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 503"),
            "an unauthenticated request past the fence must still reach the (empty) asset \
             table, not be turned back for lacking a secret: {head}"
        );
    }

    #[test]
    fn rpc_upgrade_with_valid_headers_returns_101_with_correct_accept_and_subprotocol() {
        let daemon = spawn_daemon();
        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);
        let (_s, head, _) = send_and_read_head(daemon.addr, &request, Duration::from_secs(2));

        assert!(head.starts_with("HTTP/1.1 101"), "expected a 101: {head}");
        let expected_accept =
            tungstenite::handshake::derive_accept_key(b"dGhlIHNhbXBsZSBub25jZQ==");
        assert!(
            head.contains(&format!("Sec-WebSocket-Accept: {expected_accept}")),
            "Sec-WebSocket-Accept must match derive_accept_key: {head}"
        );
        assert!(
            head.contains("Sec-WebSocket-Protocol: hephaestus.v1\r\n"),
            "the echoed subprotocol must be exactly hephaestus.v1, never the secret: {head}"
        );
    }

    #[test]
    fn head_that_never_terminates_is_closed_at_the_deadline_with_no_bytes_written() {
        let daemon = spawn_daemon();
        let mut stream = TcpStream::connect(daemon.addr).expect("connect");
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n") // never a blank line
            .expect("write a partial head");

        // A blocking read with a deadline comfortably past `HEAD_READ_TIMEOUT` (spec: "close
        // with no response") -- not a sleep (Global Constraint 15's prescribed shape); the
        // wait is real because `HEAD_READ_TIMEOUT` is a fixed, non-injectable constant.
        stream
            .set_read_timeout(Some(config::HEAD_READ_TIMEOUT + Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut buf = [0u8; 16];
        let n = stream
            .read(&mut buf)
            .expect("read must not itself time out");
        assert_eq!(
            n, 0,
            "an unterminated head must be closed with no bytes written, got {n}"
        );
    }

    /// M2 (security review 2026-08-23): a peer that trickles bytes slower than
    /// `HEAD_READ_TIMEOUT` apart must not extend how long a slot is held. `SO_RCVTIMEO` bounds
    /// one `read()` syscall, not `read_head`'s own loop -- pre-fix, each drip that arrived
    /// before ITS OWN per-syscall deadline bought the connection a fresh full window, so N
    /// drips could hold a slot for close to `N x HEAD_READ_TIMEOUT`. Two drips 3.5s apart (comfortably
    /// under `HEAD_READ_TIMEOUT`'s own 5s, so neither drip itself would have hit the OLD
    /// per-syscall bound) sum to more than `HEAD_READ_TIMEOUT`: fixed, the connection still
    /// closes at roughly one `HEAD_READ_TIMEOUT` from connection start (about 5s, since the
    /// deadline is wall-clock from the top of `read_head`); broken, it would close only after
    /// the second drip re-armed a fresh window on top of the delay already spent (about 8.5s).
    /// The assertion bound sits between the two, so this fails loudly under the old behavior
    /// rather than merely happening to pass either way.
    ///
    /// Pacing between drips uses `recv_timeout` on a channel nothing sends to -- Global
    /// Constraint 15's own text names this alongside a deadlined read as "not a sleep", and
    /// `run`'s own idle clock uses the identical trick with `IDLE_TICK`; this is not "waiting to
    /// see if something else finished", it is the test deliberately pacing its OWN writes, the
    /// one legitimate reason to let real time pass in this suite (`HEAD_READ_TIMEOUT` is a
    /// fixed, non-injectable constant, matching the precedent immediately above).
    #[test]
    fn a_drip_client_does_not_extend_the_head_deadline_past_head_read_timeout() {
        let daemon = spawn_daemon();
        let mut stream = TcpStream::connect(daemon.addr).expect("connect");
        let started = Instant::now();

        stream
            .write_all(b"GET / HTTP/1.1\r\n")
            .expect("write drip 1");
        let (_never_tx, never_rx) = mpsc::channel::<()>();
        let _ = never_rx.recv_timeout(Duration::from_millis(3500));
        // Still no blank line -- the head never completes.
        stream.write_all(b"Host: x\r\n").expect("write drip 2");

        stream
            .set_read_timeout(Some(config::HEAD_READ_TIMEOUT * 2))
            .expect("set_read_timeout");
        let mut buf = [0u8; 16];
        let n = stream
            .read(&mut buf)
            .expect("read must not itself time out");
        let elapsed = started.elapsed();

        assert_eq!(
            n, 0,
            "a drip client must eventually be closed with no bytes written, got {n}"
        );
        assert!(
            elapsed < config::HEAD_READ_TIMEOUT + Duration::from_secs(2),
            "connection stayed open for {elapsed:?} -- must be bounded near HEAD_READ_TIMEOUT \
             ({:?}) measured from connection start, not extended by each drip re-arming a \
             fresh per-syscall window",
            config::HEAD_READ_TIMEOUT
        );
    }

    #[test]
    fn head_over_max_head_bytes_gets_431() {
        let daemon = spawn_daemon();
        let mut stream = TcpStream::connect(daemon.addr).expect("connect");
        let oversized_target = format!("/{}", "a".repeat(config::MAX_HEAD_BYTES + 1));
        let request = format!("GET {oversized_target} HTTP/1.1\r\nHost: x\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .expect("write oversized head");

        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = stream.read(&mut chunk).expect("read the 431");
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if find_double_crlf(&buf).is_some() {
                break;
            }
        }
        let head = String::from_utf8_lossy(&buf);
        assert!(head.starts_with("HTTP/1.1 431"), "expected 431: {head}");
    }

    #[test]
    fn tcp_nodelay_is_set_on_accepted_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let _client = TcpStream::connect(addr).expect("connect");
        let (accepted, _peer) = listener.accept().expect("accept");

        prepare_accepted_stream(&accepted).expect("prepare_accepted_stream");
        assert!(
            accepted.nodelay().expect("nodelay"),
            "the accept loop's own preparation step must set TCP_NODELAY"
        );
    }

    #[test]
    fn handshake_thread_exits_before_the_101_is_observable() {
        let raw = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = raw.local_addr().expect("local_addr");
        let secret = Secret::mint().expect("mint");
        let secret_hex = secret.to_registry_hex();
        let (admitted_tx, _admitted_rx) = mpsc::channel();
        let ctx = HandshakeContext {
            secret: Arc::new(secret),
            fence: FenceConfig {
                port: addr.port(),
                dev_origin: None,
            },
            assets_dir: None,
            cwd: "test".to_string(),
            busy: Arc::new(Default::default()),
            admitted_tx,
        };

        let mut client = TcpStream::connect(addr).expect("connect");
        let (accepted, _peer) = raw.accept().expect("accept");

        let request = rpc_upgrade_request(addr.port(), &secret_hex);
        client.write_all(request.as_bytes()).expect("write request");

        let handle = thread::spawn(move || {
            handshake(accepted, 0, &ctx);
        });

        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let head = loop {
            let n = client.read(&mut chunk).expect("read the 101");
            assert!(n > 0, "peer closed before a complete response head arrived");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_double_crlf(&buf) {
                break String::from_utf8(buf[..pos].to_vec()).expect("head is UTF-8");
            }
        };
        assert!(head.starts_with("HTTP/1.1 101"), "expected a 101: {head}");

        // Bound the join itself so a bug (the thread never actually exits) fails loudly
        // instead of hanging the test suite (Global Constraint 15).
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let joined = handle.join();
            let _ = done_tx.send(joined.is_ok());
        });
        match done_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(true) => {}
            Ok(false) => panic!("the handshake thread panicked"),
            Err(_) => panic!(
                "the handshake thread had not exited within 2s of the 101 becoming observable"
            ),
        }
    }

    // -- Attacking the seams (beyond Task 11's own list; the orchestration review's own
    // questions, each turned into a test) -------------------------------------------------

    #[test]
    fn on_drop_runs_its_action_even_when_the_guarded_call_panics() {
        // `Cell<bool>`, not the real atomic flag: this test is about `OnDrop`'s own
        // panic-safety, generically -- the actual busy flag is exercised end to end by
        // `second_rpc_connection_while_busy_gets_101_then_close_1013` below.
        let ran = std::cell::Cell::new(false);

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = OnDrop::new(|| ran.set(true));
            panic!("simulated panic inside the guarded region");
        }));
        assert!(result.is_err(), "the panic must have actually unwound");
        assert!(
            ran.get(),
            "OnDrop must run its action even when the guarded call panics -- a panic is not \
             a return, and (in `Listener::run`'s real use of this) one poisoned connection \
             leaving the busy flag set would answer 1013 forever"
        );
    }

    #[test]
    fn on_drop_defuse_leaves_the_action_unrun() {
        let ran = std::cell::Cell::new(false);
        {
            let guard = OnDrop::new(|| ran.set(true));
            guard.defuse();
        }
        assert!(
            !ran.get(),
            "a defused guard must not run its action -- ownership of the cleanup has moved \
             elsewhere"
        );
    }

    #[test]
    fn second_rpc_connection_while_busy_gets_101_then_close_1013() {
        let daemon = spawn_daemon();
        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);

        // First connection: admitted. Its `serve` call blocks forever reading from a bare
        // `Server` nobody sends anything to -- exactly what keeps the busy flag held for the
        // rest of this test. Kept alive for the whole function (dropped at the end).
        let (_first_stream, first_head, _) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            first_head.starts_with("HTTP/1.1 101"),
            "first connection: {first_head}"
        );

        // Second connection: fence and auth both pass identically, but the busy flag is
        // held.
        let (second_stream, second_head, leftover) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            second_head.starts_with("HTTP/1.1 101"),
            "second connection: {second_head}"
        );

        second_stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut ws_client = tungstenite::protocol::WebSocket::from_partially_read(
            second_stream,
            leftover,
            tungstenite::protocol::Role::Client,
            None,
        );
        match ws_client.read() {
            Ok(tungstenite::Message::Close(Some(frame))) => {
                assert_eq!(u16::from(frame.code), 1013, "expected close code 1013");
                assert!(
                    frame.reason.as_str().contains("busy"),
                    "reason should name the busy condition: {}",
                    frame.reason
                );
            }
            Ok(other) => panic!("expected a Close frame, got {other:?}"),
            Err(e) => panic!("expected a Close frame, got an error: {e}"),
        }
    }

    /// M2 (security review 2026-08-23): `try_acquire` must never block -- replaces the old
    /// `handshake_limiter_blocks_at_the_bound_and_unblocks_on_release`, which pinned the
    /// blocking `acquire()` this type no longer has. Purely synchronous: no thread, no
    /// `recv_timeout`, because there is nothing here that should ever wait.
    #[test]
    fn try_acquire_claims_up_to_the_bound_then_refuses_without_blocking() {
        let limiter = HandshakeLimiter::new();
        for n in 0..config::MAX_PENDING_HANDSHAKES {
            assert!(
                limiter.try_acquire(),
                "must claim slot {n} of {} without refusing",
                config::MAX_PENDING_HANDSHAKES
            );
        }

        assert!(
            !limiter.try_acquire(),
            "must refuse immediately once MAX_PENDING_HANDSHAKES slots are held, never block"
        );

        limiter.release();
        assert!(
            limiter.try_acquire(),
            "must claim again once a slot is released"
        );
    }

    /// [`accept_error_backoff`]'s own contract (S3, security review 2026-08-23): grows from
    /// `ACCEPT_ERROR_BACKOFF_MIN`, doubling per consecutive failure, and never exceeds
    /// `ACCEPT_ERROR_BACKOFF_MAX` no matter how large the count -- the bound that keeps a
    /// persistent `accept()` failure (`EMFILE`) from becoming a 100%-CPU retry loop. A pure
    /// function, so this needs no thread, no real accept error, and no sleep.
    #[test]
    fn accept_error_backoff_grows_then_caps() {
        assert_eq!(accept_error_backoff(1), ACCEPT_ERROR_BACKOFF_MIN);
        assert_eq!(accept_error_backoff(2), ACCEPT_ERROR_BACKOFF_MIN * 2);
        assert_eq!(accept_error_backoff(3), ACCEPT_ERROR_BACKOFF_MIN * 4);
        assert_eq!(
            accept_error_backoff(1_000),
            ACCEPT_ERROR_BACKOFF_MAX,
            "an enormous consecutive-failure count must cap, not overflow or keep growing"
        );
        assert!(
            accept_error_backoff(u32::MAX) <= ACCEPT_ERROR_BACKOFF_MAX,
            "must never exceed the cap for any input"
        );
    }

    /// M2 (security review 2026-08-23): saturating every handshake slot must not stop the
    /// accept loop itself from working. Pre-fix, a blocking `limiter.acquire()` inside
    /// `accept_loop` meant that once every slot was held, `accept()` was never called again --
    /// not for the connection that pushed past the bound, and not for anything after it,
    /// forever, since nothing was left running to notice a slot free up. Proven live: a
    /// well-behaved 65th request got zero bytes, ever.
    ///
    /// This test saturates every slot with connections held open by this test's own ownership
    /// (no timing dependency for the saturation itself), confirms a connection past the bound
    /// is refused PROMPTLY -- closed well under a second, never silently hung -- and then frees
    /// every slot and confirms the accept loop is still cycling normally, not permanently
    /// wedged by having had to refuse the connection above.
    #[test]
    fn accept_loop_refuses_promptly_when_saturated_and_recovers_once_slots_free() {
        let daemon = spawn_daemon();

        // Saturate every handshake slot with a connection that completes its TCP handshake and
        // then sends nothing -- held open for exactly as long as this test keeps its own
        // `TcpStream` values alive.
        let mut saturating: Vec<TcpStream> = (0..config::MAX_PENDING_HANDSHAKES)
            .map(|_| TcpStream::connect(daemon.addr).expect("connect (saturating)"))
            .collect();

        // One connection past the bound must be refused promptly, never hang waiting for the
        // accept loop to call `accept()` again.
        let mut over_the_bound = TcpStream::connect(daemon.addr).expect("connect (over bound)");
        over_the_bound
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let started = Instant::now();
        let mut buf = [0u8; 16];
        let n = over_the_bound
            .read(&mut buf)
            .expect("read must not itself time out");
        assert_eq!(
            n, 0,
            "a connection past MAX_PENDING_HANDSHAKES must be refused (closed), not served"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "refusing the over-the-bound connection took {:?} -- the accept loop must never \
             block waiting for a slot",
            started.elapsed()
        );

        // Free every saturating slot, then confirm the accept loop is still cycling normally --
        // not permanently wedged by having had to refuse the connection above. A bounded retry
        // loop, not a sleep (Global Constraint 15): each attempt either gets a real response or
        // paces itself with `recv_timeout` on a channel nothing sends to before trying again,
        // bounded overall so a real regression fails loudly rather than hanging the suite.
        saturating.clear();
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        let head = loop {
            if let Some(head) = try_get_head(daemon.addr, &request, Duration::from_millis(500)) {
                break head;
            }
            assert!(
                Instant::now() < deadline,
                "an honest request never succeeded within 5s of every saturating slot freeing"
            );
            let (_never_tx, never_rx) = mpsc::channel::<()>();
            let _ = never_rx.recv_timeout(Duration::from_millis(50));
        };
        assert!(
            head.starts_with("HTTP/1.1 503"),
            "an honest request must succeed once slots are free: {head}"
        );
    }

    /// [`send_and_read_head`], but tolerant of the peer closing early (`None`) instead of
    /// panicking -- needed by the retry loop above, which expects some attempts to land while a
    /// slot is still being freed and must not treat that as a test failure in itself.
    fn try_get_head(addr: SocketAddr, request: &str, deadline: Duration) -> Option<String> {
        let mut stream = TcpStream::connect(addr).ok()?;
        stream.set_read_timeout(Some(deadline)).ok()?;
        stream.write_all(request.as_bytes()).ok()?;

        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
                Err(_) => return None,
            }
            if let Some(pos) = find_double_crlf(&buf) {
                return String::from_utf8(buf[..pos].to_vec()).ok();
            }
        }
    }

    #[test]
    fn healthz_body_matches_what_registrys_probe_expects_and_discover_reports_live() {
        let daemon = spawn_daemon();
        let discovery = registry::discover(
            &daemon.state_dir,
            &daemon.cwd.to_string_lossy(),
            &daemon.db.to_string_lossy(),
        )
        .expect("discover must succeed against a healthy daemon");
        match discovery {
            registry::Discovery::Live(record) => {
                assert_eq!(record.cwd, daemon.cwd.to_string_lossy());
            }
            registry::Discovery::Absent => panic!("discover reported Absent for a running daemon"),
            registry::Discovery::Stale { .. } => panic!(
                "discover reported Stale -- the /healthz body must not match what probe() \
                 expects, or the two 'hephaestus' literals have drifted apart"
            ),
            registry::Discovery::Foreign(_) => panic!("discover reported Foreign unexpectedly"),
        }
    }

    #[test]
    fn configured_assets_dir_serves_a_live_file_and_refuses_traversal() {
        let assets_dir = unique_temp_path("configured-assets");
        fs::create_dir_all(&assets_dir).expect("create assets dir");
        fs::write(assets_dir.join("app.js"), b"console.log(1)").expect("write app.js");

        let daemon = spawn_daemon_with(|config| {
            config.assets_dir = Some(assets_dir.clone());
        });

        let request = format!(
            "GET /app.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (mut stream, head, leftover) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(head.starts_with("HTTP/1.1 200"), "expected a hit: {head}");
        assert!(head.contains("Content-Type: text/javascript"), "{head}");
        assert!(
            head.contains("Cache-Control: no-cache"),
            "a configured root never gets the immutable header: {head}"
        );
        // `write_200` sends `Content-Length` with no `Connection: close` (spec §7's writers
        // never close proactively), so the body may already have arrived in the same `read`
        // that captured the head -- `leftover` is exactly those bytes; the connection then
        // stays open with nothing further coming, so a `read_to_end` alone would just wait
        // out its own deadline having read nothing new.
        let mut body = leftover;
        if body.len() < b"console.log(1)".len() {
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            body.extend_from_slice(&rest);
        }
        assert_eq!(body, b"console.log(1)");

        let traversal_request = format!(
            "GET /../etc/passwd HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (_s, head, _) =
            send_and_read_head(daemon.addr, &traversal_request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 403"),
            "traversal must be refused: {head}"
        );
    }

    /// M1 (security review 2026-08-23): `read_configured_asset` used to `strip_prefix('/')` --
    /// removing exactly ONE leading slash -- before `dir.join(...)`. A target of `//abs/path`
    /// passes `is_path_traversal` (it starts with `/` and has no `..` segment), arrives at
    /// `read_configured_asset` as `/abs/path` after one slash is stripped -- still absolute --
    /// and `Path::join` with an absolute argument discards the configured root entirely.
    /// Proven live against a real `Listener`: `GET //var/folders/.../secret.txt` answered `200`
    /// with the file's contents. Covers the three cases the fix targets: the double-slash
    /// absolute escape itself, a symlink planted inside the root pointing out (which `fs::read`
    /// alone still follows), and a triple-slash target that must still resolve normally --
    /// proving the fix is containment, not merely "refuse extra slashes".
    #[test]
    fn configured_assets_dir_defeats_multi_slash_absolute_escapes_and_symlinks() {
        let assets_dir = unique_temp_path("configured-assets-m1");
        fs::create_dir_all(&assets_dir).expect("create assets dir");
        fs::write(assets_dir.join("triple.js"), b"console.log(3)").expect("write triple.js");

        let outside_dir = unique_temp_path("configured-assets-m1-outside");
        fs::create_dir_all(&outside_dir).expect("create outside dir");
        let secret_path = outside_dir.join("secret.txt");
        fs::write(&secret_path, b"TOP-SECRET-OUTSIDE-THE-ROOT").expect("write secret file");

        std::os::unix::fs::symlink(&secret_path, assets_dir.join("escape.js"))
            .expect("create a symlink inside the assets dir pointing outside it");

        let daemon = spawn_daemon_with(|config| {
            config.assets_dir = Some(assets_dir.clone());
        });

        // //abs/path: one `strip_prefix('/')` left this absolute, and `Path::join` with an
        // absolute argument discards the configured root entirely (the exploit itself).
        let double_slash_target = format!("/{}", secret_path.display());
        let request = format!(
            "GET {double_slash_target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (_s, head, _) = send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 404"),
            "a double-slash absolute target must be refused as a miss, never served: {head}"
        );
        assert!(
            !head.contains("TOP-SECRET"),
            "the response must never contain the outside file's contents: {head}"
        );

        // A symlink inside the root pointing outside it: `fs::read` alone still follows this,
        // so containment must be checked against the CANONICALIZED (resolved) path, not the
        // unresolved name inside the root.
        let symlink_request = format!(
            "GET /escape.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (_s, head, _) =
            send_and_read_head(daemon.addr, &symlink_request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 404"),
            "a symlink resolving outside the root must be refused, never served: {head}"
        );
        assert!(
            !head.contains("TOP-SECRET"),
            "the response must never contain the outside file's contents: {head}"
        );

        // ///triple: every leading slash is stripped, not just one, so this must still resolve
        // to the ordinary file at the root -- the fix is containment, not a blanket refusal of
        // any extra slash.
        let triple_request = format!(
            "GET ///triple.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (mut stream, head, leftover) =
            send_and_read_head(daemon.addr, &triple_request, Duration::from_secs(2));
        assert!(head.starts_with("HTTP/1.1 200"), "expected a hit: {head}");
        let mut body = leftover;
        if body.len() < b"console.log(3)".len() {
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            body.extend_from_slice(&rest);
        }
        assert_eq!(body, b"console.log(3)");
    }

    /// S5 (security review 2026-08-23): `assets::serve` (the embedded-bundle path) answers
    /// `503` naming the build command for an empty table, but `serve_configured` had no
    /// equivalent -- a typo'd `--assets /typo` answered `404` to every request, including `/`,
    /// indistinguishable from an honest miss rather than a wrong flag. Spec §7.5: "Same
    /// routing, same status codes."
    #[test]
    fn configured_assets_dir_missing_or_empty_answers_503_naming_the_flag() {
        // Missing entirely: never created.
        let missing_dir = unique_temp_path("configured-assets-missing");
        let daemon = spawn_daemon_with(|config| {
            config.assets_dir = Some(missing_dir.clone());
        });
        let request = format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (mut stream, head, leftover) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 503"),
            "a missing --assets directory must answer 503, not 404: {head}"
        );
        let mut body = leftover;
        if body.is_empty() {
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest);
            body.extend_from_slice(&rest);
        }
        let body_text = String::from_utf8_lossy(&body);
        assert!(
            body_text.contains("--assets"),
            "the 503 body must name the --assets flag: {body_text:?}"
        );

        // Present but empty.
        let empty_dir = unique_temp_path("configured-assets-empty");
        fs::create_dir_all(&empty_dir).expect("create empty assets dir");
        let daemon = spawn_daemon_with(|config| {
            config.assets_dir = Some(empty_dir.clone());
        });
        let request = format!(
            "GET /whatever.js HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            daemon.addr.port()
        );
        let (_s, head, _) = send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 503"),
            "an empty --assets directory must answer 503, not 404: {head}"
        );
    }

    #[test]
    fn admitted_connection_round_trips_initialize_through_serve() {
        let daemon = spawn_daemon();
        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);
        let (stream, head, leftover) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(head.starts_with("HTTP/1.1 101"), "{head}");

        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut ws_client = tungstenite::protocol::WebSocket::from_partially_read(
            stream,
            leftover,
            tungstenite::protocol::Role::Client,
            None,
        );

        let request_json = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocol_version":{PROTOCOL_VERSION},"client":"gateway-task11-test"}}}}"#,
        );
        ws_client
            .send(tungstenite::Message::text(request_json))
            .expect("send initialize");

        let reply = loop {
            match ws_client.read().expect("read the initialize reply") {
                tungstenite::Message::Text(text) => break text,
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => continue,
                other => panic!("expected a text frame, got {other:?}"),
            }
        };
        assert!(
            reply.contains("\"id\":1") && reply.contains("\"result\""),
            "expected a successful initialize reply, got: {reply}"
        );
    }

    /// The raw bytes of one `Role::Client`-masked text frame carrying `text` -- this test
    /// module's own mirror of `client.rs`'s `server_frame_bytes` (`client.rs:718-725`), masked
    /// instead of unmasked because this direction needs a frame a *server* codec will accept
    /// (RFC 6455 requires a client to mask every frame it sends).
    fn client_frame_bytes(text: &str) -> Vec<u8> {
        let mut framer = tungstenite::protocol::WebSocket::from_raw_socket(
            std::io::Cursor::new(Vec::new()),
            tungstenite::protocol::Role::Client,
            None,
        );
        framer
            .send(tungstenite::Message::text(text))
            .expect("in-memory send must not fail");
        framer.get_ref().get_ref().clone()
    }

    /// M3 (security review 2026-08-23): `read_head` used to keep everything in its own local
    /// `buf`, hand back only the parsed `RequestHead`, and throw the tail away -- `handshake`
    /// then handed the bare `stream` to `ws::upgrade`, which built its read-side codec with
    /// `from_raw_socket` (an empty read buffer). A client that pipelines its first WebSocket
    /// frame into the SAME `write` as the upgrade request -- exactly the coalescing hazard
    /// `client.rs`'s own module doc already names for the opposite direction, and this test's
    /// own mirror of `client.rs`'s `leftover_bytes_written_immediately_after_the_101_are_not_lost`
    /// (`client.rs:1097-1143`) -- got a `101` and then nothing: no error, no close, the
    /// connection idle forever, proven live with a coalesced `write_all` carrying the upgrade
    /// request plus a masked `initialize` frame.
    ///
    /// This test sends the upgrade request and the `initialize` frame in one `write_all`, never
    /// sending `initialize` again afterward -- the only way it can get a reply is if the
    /// pipelined bytes `read_head` already had in hand survived into the WebSocket codec
    /// (`ws::upgrade`'s new `leftover` parameter, `WebSocket::from_partially_read`) rather than
    /// being discarded.
    #[test]
    fn a_frame_pipelined_with_the_upgrade_request_is_not_discarded() {
        let daemon = spawn_daemon();
        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);
        let initialize = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocol_version":{PROTOCOL_VERSION},"client":"gateway-m3-test"}}}}"#,
        );

        let mut payload = request.into_bytes();
        payload.extend_from_slice(&client_frame_bytes(&initialize));

        let mut stream = TcpStream::connect(daemon.addr).expect("connect");
        stream
            .write_all(&payload)
            .expect("write the coalesced upgrade request and frame in one call");

        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let (head, leftover) = loop {
            let n = stream.read(&mut chunk).expect("read the 101");
            assert!(n > 0, "peer closed before a complete response head arrived");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_double_crlf(&buf) {
                let head = String::from_utf8(buf[..pos].to_vec()).expect("head is UTF-8");
                let leftover = buf[pos..].to_vec();
                break (head, leftover);
            }
        };
        assert!(head.starts_with("HTTP/1.1 101"), "expected a 101: {head}");

        let mut ws_client = tungstenite::protocol::WebSocket::from_partially_read(
            stream,
            leftover,
            tungstenite::protocol::Role::Client,
            None,
        );
        let reply = loop {
            match ws_client
                .read()
                .expect("the pipelined initialize must still get a reply, not hang forever")
            {
                tungstenite::Message::Text(text) => break text,
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => continue,
                other => panic!("expected a text frame, got {other:?}"),
            }
        };
        assert!(
            reply.contains("\"id\":1") && reply.contains("\"result\""),
            "expected a successful reply to the pipelined initialize, got: {reply}"
        );
    }
}
