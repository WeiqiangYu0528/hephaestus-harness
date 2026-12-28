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
//! [`Listener`] itself (Tasks 11-12, this module's own item), which assembles all of the
//! above: `Listener::bind` performs spec §6.5's daemon-side steps 1-3, and `Listener::run`
//! performs steps 5-6, running the six-step handshake pipeline (spec §4.1: parse → fence →
//! route → auth → serve, Amendment A16) on a transient thread per accepted socket, then handing
//! every admission to `server::transport::spawn_connection` on a dedicated relay thread and
//! driving `server::transport::dispatch_loop` from the dispatch thread over however many
//! connections are concurrently live (round 3 packet — see `Listener::run`'s own doc for why
//! admission and dispatch are two threads now, not one synchronous step).
//!
//! `Listener::run` also owns the daemon's exit (Task 12, spec §6.6): it returns — a clean
//! return, never `std::process::exit` — once its own admission-signal channel has timed out
//! `IDLE_SHUTDOWN / IDLE_TICK` consecutive times with no admission since the last one. The "no
//! admitted connection" half of that predicate is the loop's own `Ok`/`Err(Timeout)` split; the
//! "no running turn" half needs no separate signal from `core`, and no change to Global
//! Constraint 3, because dispatch cannot reach that channel's own `recv_timeout` again until
//! `server::transport::dispatch_loop` returns — which, by construction (round 3 packet's own
//! defect 2 fix), it does not do while `Connections::is_idle()` is false or an admission is
//! still in flight, i.e., while ANY connection anywhere is live, not merely the one a given
//! turn happened to start on. This paragraph used to give a second, now-doubly-obsolete reason
//! the conjunct held — Global Constraint 4's one-admitted-connection limit (a turn cannot start
//! without a connection), which protocol-amendments-gui-plan.md Task 4 deleted along with the
//! busy flag and the `1013` refusal that backed it — and, until the round 3 packet, rested on a
//! DIFFERENT single-connection fact instead: `run`'s own loop drove
//! `server::transport::serve` for exactly one connection at a time, so dispatch could not reach
//! `recv_timeout` while any turn anywhere could be running. That was a property of `run`'s own
//! loop shape, not yet of real multiplexing — Task 4 had built the multi-connection seam
//! `server::transport` exposes (`Server::inbound_sender`, `spawn_connection`, `dispatch_loop`)
//! without yet rewiring `run` to drive several admitted connections through one shared
//! `dispatch_loop`, so a second admitted connection just waited in `admitted_rx`, served by
//! nothing, until the first `serve` call returned — measured directly (round 3 packet): a real
//! second client's WebSocket upgrade succeeded, then three seconds of silence, then, once the
//! first client left, a stale-connection-state error, forever. The round 3 packet is the
//! rewiring gateway-crate-plan.md's "After Task 19" section had flagged as left for later, not
//! an oversight; it is also the moment this paragraph used to warn about — "a turn can outlive
//! the connection that started it" — which is exactly when jcode's own failure mode — a
//! headless mid-turn session `process::exit`-ed out from under itself at five minutes — becomes
//! reachable here. See `Listener::run`'s own doc for the same reasoning, in full, at the call
//! site — including what this fix does NOT independently establish (whether a turn could ever
//! outlive EVERY connection that was ever live for it, a `dispatch.rs` question this fix does
//! not touch either way).
//!
//! That discipline — `server: &mut Server` never crossing a thread boundary — is enforced by
//! this crate alone, not by the type system (Amendment A32, review 2026-08-24, correcting
//! Global Constraint 1): `Server` compiles as `Send` (its own field is
//! `controls: Option<ControlInbox>`; the `Rc<RefCell<ControlInbox>>` Global Constraint 1 once
//! cited as the reason `Server` "is therefore not `Send`" lives only in
//! `LiveControls`/`ChannelApprover`, both scoped to a single `dispatch_submit_turn` stack
//! frame inside `hephaestus_server`, never stored on `Server` itself — see
//! `tests::server_itself_compiles_as_send`). Nothing but `Listener::run` never handing
//! `server` to a second thread keeps the "no running turn" conjunct above true, which is the
//! whole reason it must stay written down rather than deleted as dead code the compiler would
//! flag if broken.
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
//!
//! A later pass still (adversarial review 2026-08-24, all four confirmed by execution — plan
//! Amendments A33–A36) fixed four defects: (1) a failure between `Listener::bind` publishing
//! the registry record and `Listener::run` ever starting used to orphan that record forever —
//! closed by `impl Drop for Listener` (Amendment A33); (2) `Listener::run(&self, ..)` let two
//! callers each admit one connection at once from outside this crate, compiled and proven —
//! closed by `run(&mut self, ..)` (Amendment A34), which is also what makes (1)'s `Drop` guard
//! a plain `bool` rather than a second atomic; (3) the socket a client is talking to keeps
//! answering `101` (then dropping the connection with no close frame) and `/healthz` keeps
//! answering `200`, indefinitely, after `run` has returned — assessed against every mechanism
//! this crate's own constraints allow and found to have none that closes it cleanly, so
//! documented at `run`'s own accept-thread doc and raised to the maintainer rather than
//! resolved (Amendment A35, now recorded as spec §16 **Q9** — gateway-crate-plan.md Task 17,
//! 2026-08-25); and (4) three tests answered `503` only because this checkout's
//! embedded asset table happens to be empty, not because each stated that as its own
//! precondition — closed by giving each an explicit empty table or an explicit empty
//! `--assets DIR` (Amendment A36).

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
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hephaestus_events::{BlobHash, SCHEMA_VERSION};
use hephaestus_protocol::PROTOCOL_VERSION;
use hephaestus_protocol::ServerMessage;
use hephaestus_server::BlobReader;
use hephaestus_server::ConnectionId;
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
    /// §6.2); a second daemon for the same `cwd` with a different `db` is not the same daemon
    /// (spec §6.4, §6.5): the first one's record reads back as `Foreign` only while that daemon
    /// is alive, and as `Stale` once it is dead (amended 2026-10-02, state-dir.md §3.3), so a
    /// dead daemon's record never blocks a start on another database.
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

/// One idle-clock event [`Listener::run`] reports to a test-installed probe
/// ([`Listener::set_idle_tick_probe_for_test`], Task 12): [`IdleClockEvent::Tick`] once per
/// consecutive `recv_timeout` timeout with no admission since the last one,
/// [`IdleClockEvent::Reset`] once per admission — the same two events the idle-shutdown
/// predicate itself is built from (this module's own doc, spec §6.6). Lets a test locate
/// exactly where in the stream an admission reset the clock and count ticks strictly after
/// it, instead of inferring a count from wall-clock timing (Global Constraint 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleClockEvent {
    /// A consecutive idle timeout fired: no connection has been admitted since the last
    /// [`IdleClockEvent::Reset`] (or since `run` started, if none has fired yet).
    Tick,
    /// A connection was just admitted — the idle clock restarts counting from here (spec
    /// §6.6), sent before `server::transport::serve` is even called.
    Reset,
}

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
    /// [`Listener::shutdown_idle`]'s compare-and-delete needs the caller's own copy of what
    /// it published, not a re-serialization that might drift from it (spec §6.3, §6.6).
    published: Vec<u8>,
    /// `true` once [`Listener::shutdown_idle`] has run — whether from `run`'s own idle-shutdown
    /// return path (Task 12) or from this crate's `Drop` impl closing a gap `run` never reached
    /// (Fix 1, adversarial review 2026-08-24). A plain `bool`, not an atomic: both places that
    /// read or set this field, `run`'s idle branch and `Drop::drop`, hold `&mut self` (Fix 2
    /// made `run` take `&mut self` for exactly this), never a second thread, so no atomic is
    /// needed to make the two agree — unlike the busy flag this struct used to sit beside,
    /// which really was shared with the handshake threads and needed one; that flag, and the
    /// `1013` refusal it backed, were deleted by protocol-amendments-gui-plan.md Task 4.
    ///
    /// `shutdown_idle` checks this FIRST and returns immediately if it is already `true` — the
    /// guard is what stops `Drop` from even *attempting* a second registry operation once `run`
    /// already performed the compare-and-delete, not merely from succeeding at a wrong one
    /// (`registry::remove_if_unchanged`'s own byte-exact comparison against `published` is a
    /// second, independent backstop against ever deleting a successor's record even without
    /// this guard, since a successor's fresh random secret alone guarantees different bytes —
    /// but the guard means `Drop` does not even ask).
    registry_removed: bool,
    /// The idle clock's tick interval — `config::IDLE_TICK` (10s) by default, overridable
    /// through [`Listener::set_idle_tick_for_test`] (Task 12). `run` reads this field once per
    /// loop iteration (`admitted_rx.recv_timeout`), never the bare constant directly, which is
    /// what makes the override possible.
    idle_tick: Duration,
    /// Test-only observation hook for the idle clock (Task 12) — `None` on every production
    /// path. See [`Listener::set_idle_tick_probe_for_test`].
    idle_tick_probe: Option<mpsc::Sender<IdleClockEvent>>,
    /// The wire-side observer for `--method-log PATH` (web-client-plan.md Task 2/W4a's flow
    /// 18): called once per received frame that carries a `method` string, in arrival order,
    /// by every admitted connection's own reader thread (`transport::spawn_connection`'s own
    /// doc). `None` unless [`Listener::set_method_log`] is called before [`Listener::run`] —
    /// no production `hephaestus serve`/`gui` path sets one; only
    /// `crates/gateway/examples/scripted_daemon.rs` does, for its own test-only flag. `Arc`
    /// because `run`'s relay thread clones it into every `spawn_connection` call it makes.
    method_log: Option<transport::MethodLogObserver>,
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
            registry_removed: false,
            idle_tick: config::IDLE_TICK,
            idle_tick_probe: None,
            method_log: None,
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

    /// Overrides the idle clock's tick interval — `config::IDLE_TICK` (10s) by default — a
    /// TEST seam only, following the pattern `Server::set_approval_timeout` established
    /// (`crates/server/src/dispatch.rs:391`, server-split-plan.md Task 10: "inject a short
    /// test timeout through the... constructor, never a 30-minute test"). Global Constraint 15
    /// forbids a test waiting out even one real `IDLE_TICK`, let alone the several consecutive
    /// ticks an idle-shutdown test needs. Must be called before [`Listener::run`], whose loop
    /// reads `self.idle_tick` fresh on every iteration; no production path calls this — `cli`
    /// (Task 14) never sees a `Listener` before handing it straight to `run`.
    pub fn set_idle_tick_for_test(&mut self, tick: Duration) {
        self.idle_tick = tick;
    }

    /// Installs a test-only observer of the idle clock (Task 12): `run` sends
    /// [`IdleClockEvent::Tick`]/[`IdleClockEvent::Reset`] over `probe`, in order, as they
    /// happen — letting a test locate exactly where an admission reset the clock and count
    /// ticks strictly after it, rather than inferring a count from wall-clock timing (Global
    /// Constraint 15; see `tests::admission_then_disconnect_resets_the_idle_clock_by_tick_count`
    /// for the technique this enables). Must be called before [`Listener::run`]. No production
    /// path calls this.
    pub fn set_idle_tick_probe_for_test(&mut self, probe: mpsc::Sender<IdleClockEvent>) {
        self.idle_tick_probe = Some(probe);
    }

    /// Installs the wire-side observer for `--method-log PATH` (web-client-plan.md
    /// Task 2/W4a's flow 18): `observer` is called once, synchronously, on the admitting
    /// connection's own reader thread, for every received frame that carries a `method`
    /// string — served or refused alike (unknown method, invalid params, wrong `jsonrpc`) —
    /// in that connection's own arrival order (`transport::spawn_connection`'s own doc on the
    /// parameter this threads into). Must be called before [`Listener::run`], whose relay
    /// thread reads `self.method_log` once and clones it into every connection it admits from
    /// then on. `observer` must do its own synchronization if it holds shared state (e.g. a
    /// file): several connections' reader threads may call it concurrently. No production
    /// `hephaestus serve`/`gui` path calls this; it exists for dev/test daemons
    /// (`crates/gateway/examples/scripted_daemon.rs`).
    pub fn set_method_log(&mut self, observer: impl Fn(&str) + Send + Sync + 'static) {
        self.method_log = Some(Arc::new(observer));
    }

    /// Runs the daemon (spec §6.5 steps 4-6, this crate's own half): starts the accept thread
    /// (census thread 1), starts the connection-admission relay thread (census thread 3 — round
    /// 3 packet, the second-client regression fix, below), and becomes the dispatch thread
    /// (census thread 2) itself — looping on `admitted_signal_rx.recv_timeout(self.idle_tick)`
    /// (`config::IDLE_TICK`, 10s, unless a test overrode it —
    /// [`Listener::set_idle_tick_for_test`]) and calling `server::transport::dispatch_loop`
    /// once per signal.
    ///
    /// **Why admission and dispatch are no longer the same synchronous step.** Before this
    /// fix, this loop read a `WsConn` directly off `admitted_rx` and called the single-
    /// connection `server::transport::serve` on it, synchronously, before looping back to
    /// check `admitted_rx` again — so a second client's `WsConn` just sat there, admitted but
    /// served by nothing, for as long as `serve` was still running the first (measured: a `101`
    /// followed by three seconds of silence, then, once the first client left, `-32600
    /// "initialize" was already completed on this connection` forever — the second connection
    /// was real to the WebSocket layer and invisible to `server::dispatch::Server`). Task 4
    /// built the seam this needs — `Server::inbound_sender`, `transport::spawn_connection`,
    /// `transport::dispatch_loop` — but nothing before this fix drove more than one connection
    /// through it. The relay thread below is what finally does: it owns `admitted_rx` and turns
    /// each admission into a live connection via `spawn_connection`, entirely independently of
    /// whatever this function's own thread is doing (including sitting inside a `dispatch_loop`
    /// call that has not returned because an earlier connection is still live) — because
    /// `spawn_connection` needs no `&mut Server` (only a clone of its inbound `Sender`), it can
    /// run concurrently with `dispatch_loop` without either one touching the other's state.
    ///
    /// `server` still never crosses a thread boundary (Global Constraint 1): this function's
    /// own thread is dispatch, for the whole of this call, exactly as before — the relay thread
    /// touches `scope`, `admitted_rx`, a `Sender<Inbound>` clone and the shared `pending`
    /// counter, and NEVER `server` itself; every `dispatch_loop`/`server.foo()` call still
    /// happens only here, on this function's own stack. Upheld by discipline — this function's
    /// own single-threaded contract, the only place `server: &mut Server` is ever named — not
    /// by the type system: `Server` itself compiles as `Send` (`controls: Option<ControlInbox>`,
    /// `crates/server/src/dispatch.rs:284`); the `Rc<RefCell<ControlInbox>>` Global Constraint 1
    /// used to cite as the reason lives only in `LiveControls`/`ChannelApprover`, both scoped to
    /// a single `dispatch_submit_turn` stack frame (`crates/server/src/controls.rs:523,549` --
    /// see `tests::server_itself_compiles_as_send` and Amendment A32). Nothing but this crate's
    /// own choice keeps `Server` on one thread, which is exactly why the "no running turn"
    /// conjunct below is a rule worth stating and keeping, not dead weight the compiler would
    /// flag if it were ever violated.
    ///
    /// **Idle shutdown (Task 12, spec §6.6).** The predicate: `recv_timeout` has timed out —
    /// no admission was signaled — `self.config.idle_shutdown`-many consecutive times since
    /// the last one (`None` disables this entirely: `--idle-shutdown off`). Once it fires, this
    /// function best-effort compare-and-deletes its own registry entry
    /// ([`Listener::shutdown_idle`]) and returns `Ok(())` — a clean return, never
    /// `std::process::exit` (spec §6.6's own ruling on jcode's mechanism, refused even though
    /// its 300s number is kept — see `config::IDLE_SHUTDOWN`'s own `PROVENANCE:` comment).
    ///
    /// The predicate's "no admitted connection" half is this loop's own `Ok`/`Err(Timeout)`
    /// split, counted below. Its "no running turn" half, again, needs no separate signal — but
    /// the reason changed with this fix, and is worth restating precisely now that it is
    /// finally being exercised for real (this paragraph used to warn that it would stop holding
    /// "the moment gui.md §8 item 2 multiplexes connections"; this fix is that moment). This
    /// function's own loop cannot reach `recv_timeout` again until `dispatch_loop` returns, and
    /// `dispatch_loop` does not return while `Connections::is_idle()` is false OR `pending` is
    /// nonzero (round 3 packet, defect 2 — see that function's own doc) — i.e., while ANY
    /// connection anywhere in the set is live, or any admission is still in flight, regardless
    /// of whether that connection is the one a given turn started on. A running turn needs a
    /// registered connection to have started it, so as long as `dispatch.rs`'s own bookkeeping
    /// keeps that connection (or any other) registered for the turn's duration, the set cannot
    /// be idle and this function's own thread cannot reach `recv_timeout`. What this fix does
    /// NOT independently establish — inherited unchanged from before, and out of this fix's own
    /// scope (it is a `dispatch.rs` question, not a `gateway`/`transport.rs` one) — is whether a
    /// turn could ever outlive EVERY connection that was ever live for it, leaving the set
    /// genuinely idle while something is still running; if that is possible, the idle clock
    /// would tick regardless of this loop's own correctness. Spec §6.6 states the conjunct
    /// because a headless mid-turn session ticking its own idle clock down was exactly jcode's
    /// own failure mode, at five minutes.
    ///
    /// An admission resets the clock (the `Ok` arm below, before `dispatch_loop` is even
    /// called): spec §6.6 counts idle time since the *last* admission, not since this function
    /// started.
    ///
    /// The loop below also has a `RecvTimeoutError::Disconnected` arm. Unlike the pre-fix
    /// version of this function, it no longer detects the ACCEPT thread's `Sender` dropping —
    /// `admitted_signal_rx`'s matching `Sender` is held solely by the relay thread below, moved
    /// in once and never cloned again, so it drops if and only if the relay thread's own
    /// closure ends. Its `while let Ok(conn) = admitted_rx.recv()` loop ending on its own would
    /// require `admitted_rx`'s `Sender` half (`HandshakeContext::admitted_tx`) to drop, which —
    /// by the same reasoning S6 (security review 2026-08-23) applied to this loop before the
    /// fix — cannot happen while the accept thread and its own handshake threads keep their
    /// `Arc<HandshakeContext>` clones alive, which is for as long as the process runs. So this
    /// arm fires, in practice, only if the relay thread's closure panics — `spawn_connection`
    /// itself is not expected to (its own doc names no fallible step), but a genuine panic
    /// there is exactly the case a typed `Err` return here is strictly better than an
    /// `unreachable!()` for.
    ///
    /// **`&mut self`, not `&self` (Fix 2, adversarial review 2026-08-24, compile-tested).** A
    /// `&self` receiver here let two callers hold only a shared `&Listener` and each call `run`
    /// on it from its own thread — `std::thread::scope` plus two `s.spawn(|| l.run(a))` /
    /// `s.spawn(|| l.run(b))` closures compiled cleanly against the crate's public API from a
    /// downstream crate, with no `unsafe` and no fork of this file. Each call mints its own
    /// accept thread over its own `try_clone` of the same socket and its own idle-shutdown
    /// accounting, so one bound socket would silently answer through two independent,
    /// concurrently running `Listener::run` loops, each free to call `Listener::shutdown_idle`
    /// out from under the other — reachable by an ordinary safe caller with no misuse beyond
    /// calling a documented public method twice. (This was also, until protocol-amendments-gui-
    /// plan.md Task 4 deleted it, literally true of the busy flag: two calls minted two
    /// independent flags, and Global Constraint 4's "one admitted connection at a time" silently
    /// became two, each admitting one.) `&mut self` closes it structurally: two overlapping
    /// `&mut Listener` borrows of the same value do not compile, so the race has no way to exist
    /// rather than merely being discouraged in a doc comment. This also makes this crate's
    /// `Drop` impl for `Listener` possible with a plain `bool` guard instead of an atomic — see
    /// `registry_removed`'s own field doc — since both of that guard's readers (`shutdown_idle`,
    /// called from here and from `drop`) now hold `&mut self`, never a second thread.
    pub fn run(&mut self, server: &mut Server) -> Result<(), GatewayError> {
        // Routing debug fix (concurrent-turns-plan.md Task 4, 2026-09-20): `transport::serve`/
        // `transport::serve_stdio` each call `Server::enable_turn_threads()` at their own entry
        // (that method's own doc: "every `serve`/`serve_stdio`-driven daemon threads its
        // turns"), but this crate's daemon loop drives `server::transport::spawn_connection`/
        // `dispatch_loop` DIRECTLY (this module's own doc, "entirely independently of
        // `transport::serve`") and never called it — so a REAL WebSocket daemon (`hephaestus
        // serve --listen`, the one `gui`/the TUI/the web client actually attach to) silently
        // stayed on the pre-Task-4 INLINE turn path the whole time, `turn/submit` blocking
        // dispatch for a turn's entire duration and answering only at COMPLETION rather than
        // ACCEPTANCE — the exact defect
        // `tests::a_controls_bearing_daemon_delivers_an_approval_request_for_a_real_tool_call`
        // caught (its own `turn_submitted_seen` assertion failed: the `approval/request`
        // notification arrived before `turn/submit`'s response, which is only possible on the
        // inline path — `dispatch_submit_turn_threaded` answers at acceptance, synchronously,
        // before a threaded turn can possibly reach an `Ask`). Called here, unconditionally,
        // for the identical reason and at the identical "once, at entry" granularity.
        server.enable_turn_threads();

        let limiter = Arc::new(HandshakeLimiter::new());
        let (admitted_tx, admitted_rx) = mpsc::channel::<WsConn>();

        // `Route::Blob`'s seam (batch G2b, coordinator ruling 2026-08-30): opened HERE, not in
        // `bind`, because `bind` runs before any real caller has opened the `SessionStore` that
        // creates this database file — `cli::main` and `scripted_daemon.rs` both call
        // `Listener::bind` first, `SessionStore::open` second, `listener.run` third (their own
        // source is the evidence: neither reorders those three calls). `BlobReader::open`
        // carries no `CREATE` flag (`SQLITE_OPEN_READ_ONLY`), so calling it any earlier than
        // this would refuse the ordinary "fresh project, no `hephaestus.db` yet" case that
        // every other test in this crate already exercises against `bind` alone. By the time
        // `run` is called for real, the database is guaranteed to exist (the caller's own
        // `SessionStore::open` already created and schema-initialized it) — a test that calls
        // `run` without ever opening a store first is testing something no production path
        // does, and gets this same honest error instead of a silent panic.
        let blob_reader = BlobReader::open(&self.config.db).map_err(|e| {
            GatewayError::Other(format!(
                "opening a read-only blob reader for {}: {e}",
                self.config.db.display()
            ))
        })?;

        let ctx = Arc::new(HandshakeContext {
            secret: Arc::clone(&self.secret),
            fence: self.fence.clone(),
            assets_dir: self.config.assets_dir.clone(),
            cwd: cwd_string(&self.config),
            admitted_tx,
            blob_reader: Mutex::new(blob_reader),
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
        //
        // Fix 3 (adversarial review 2026-08-24, confirmed by execution; Amendment A35 raises
        // this as a spec question rather than resolving it here — see that amendment for why,
        // and spec `docs/design/gateway-crate.md` §16 Q9, where it is now recorded as an open
        // question held by the maintainer, with the four refused mechanisms costed).
        // This decision has a consequence spec §6.6 never rules on and this paragraph did not
        // used to name: once `run` returns (idle shutdown, or any other return), THIS thread
        // and every handshake thread it spawns keep running — they hold their own
        // `try_clone`'d socket and their own `Arc<HandshakeContext>` clone, independent of
        // `run`'s own now-dead stack frame — for as long as the process itself stays alive. The
        // relay thread below (round 3 packet) is now IN THIS SAME POSITION and for the same
        // reason: it is spawned detached, not joined by this function's own control flow, so
        // that it does not block `run` from returning at idle shutdown (its own `admitted_rx`
        // read has no timeout, and `admitted_tx` never drops for as long as the accept thread
        // lives — see this loop's own doc on the `RecvTimeoutError::Disconnected` arm) — the
        // trade-off is that it, too, outlives `run`.
        // Proven live, on the SAME `Listener` whose `run` had already returned via idle
        // shutdown:
        //   - `GET /healthz` keeps answering `200` with the same body, indefinitely — nothing
        //     about `serve_health` depends on `run` still being on the stack.
        //   - A WebSocket upgrade attempt still gets a real `101 Switching Protocols` —
        //     `ws::upgrade` writes it unconditionally, for every attempt, not only a "first"
        //     one (protocol-amendments-gui-plan.md Task 4 deleted the busy flag that used to
        //     make only the first post-shutdown attempt take this path and close every later
        //     one with `1013` instead; there is no longer any admission limit for
        //     `handle_upgrade` to enforce, so every attempt behaves identically here) — and
        //     `ctx.admitted_tx.send(WsConn { .. })` now SUCCEEDS, because `admitted_rx` lives
        //     in the relay thread, which — per the paragraph just above — is now ALSO detached
        //     and outlives `run`'s own stack frame, unlike before this fix. The relay thread
        //     picks the connection up, mints it a `ConnectionId`, and `spawn_connection`s it for
        //     real: real reader and writer threads, a real `Inbound::Connected` reaches
        //     `Server`'s inbound channel. But nothing is running `dispatch_loop` to drain that
        //     channel anymore — this function's own thread, the only one ever allowed to touch
        //     `server`, has already returned — so the connection sits open, fully connected,
        //     answering nothing, forever: a `101` followed by silence on an OPEN socket, not
        //     the bare-EOF-after-`101` this crate's tests measured before this fix (S6-era
        //     behavior). Both are instances of the same unresolved question (Fix 3, spec §16
        //     Q9): this fix changes WHICH flavor of "indistinguishable from a live daemon that
        //     never answers" a post-shutdown admission gets, not whether one exists. Closing it
        //     for real needs a mechanism Q9 already surveys and none of which this crate's
        //     current constraints allow (see that amendment) — still the maintainer's call, not
        //     rediscovered or resolved by this fix.
        // The second bullet is the mechanism `handle_upgrade` and `ws::upgrade` implement
        // (below, and `ws.rs`); the first is `serve_health`'s. Neither is guarded by anything
        // `run` returning changes, because neither reads any state `run` owns.
        //
        // This is also why `registry::discover`'s connect-and-probe liveness check cannot, by
        // itself, ever notice this daemon is "logically" shut down: `/healthz` answering is
        // precisely the signal `discover` treats as `Live` (spec §6.4 — connect-and-probe,
        // never a PID check), and this thread keeps producing that signal regardless of
        // whether `Listener::shutdown_idle` already removed the registry FILE. When the file
        // IS already gone (the ordinary case — Task 12's own idle-shutdown path, or Fix 1's
        // `Drop` closing the bind-then-never-ran gap), `discover` has nothing to probe and this
        // is moot. It stops being moot the moment `shutdown_idle`'s own best-effort delete
        // fails (that function's own doc already named this risk for a permissions failure,
        // before Fix 3 existed to explain the other half): a leaked FILE plus a socket that
        // keeps answering `/healthz` is indistinguishable from a live daemon to `discover`,
        // and nothing in this crate ties the accept thread's life to the registry file's.
        //
        // In production this window is bounded by how quickly the OS reclaims the process's
        // sockets once `main` returns — `cli`'s only caller today lets the process exit
        // immediately after `Listener::run` returns, so the practical exposure is whatever a
        // few more Rust statements and the runtime's own exit path take. Nothing in this crate
        // enforces that bound on any caller, though, and this crate's OWN test suite is proof
        // the window is real and not merely theoretical: every `spawn_daemon*` fixture below
        // runs a `Listener` inside the long-lived `cargo test` process, which never exits
        // between tests, so an accept thread from an idle-shut-down `Listener` earlier in the
        // suite is — as far as this crate's own design goes — never proven to stop.
        thread::spawn(move || accept_loop(accept_tcp, accept_ctx, accept_limiter));

        // Task 12 (spec §6.6): `None` when `--idle-shutdown off`, so the loop below never
        // shuts down on its own; `Some(n)` is how many CONSECUTIVE `self.idle_tick`-spaced
        // timeouts, with no admission in between, make up one full `idle_shutdown` window
        // (`ticks_for_window`, Amendment A11). `consecutive_idle_ticks` is this run's own
        // count since the last admission — reset to zero the instant one arrives, below.
        let ticks_to_shutdown = self
            .config
            .idle_shutdown
            .map(|window| ticks_for_window(window, self.idle_tick));
        let mut consecutive_idle_ticks: u64 = 0;

        // The connection-admission relay thread (census thread 3, round 3 packet — the
        // second-client regression fix). `pending` is `Arc`-shared, not a plain borrow: this
        // thread is spawned detached (`thread::spawn`, not `scope.spawn`) so that it does not
        // block THIS function from returning at idle shutdown — see the doc above the accept
        // thread's own `thread::spawn` call for why that detachment is deliberate and what it
        // costs. A plain `&AtomicUsize` borrowed from this function's own stack would dangle
        // the moment `run` returns while this thread keeps running; `Arc` is what lets both
        // outlive that boundary safely. `dispatch_loop`'s own doc explains what `pending`
        // itself is for.
        let pending = Arc::new(AtomicUsize::new(0));
        let (admitted_signal_tx, admitted_signal_rx) = mpsc::channel::<()>();
        // A SECOND channel, carrying nothing, existing only so its `Sender` fails once `run`
        // returns. The relay's liveness probe (defect 5) must not travel on
        // `admitted_signal_tx`: `run` wakes on THAT channel, and a probe sent BEFORE
        // `spawn_connection` woke it while `attach_writer_rx` was still empty. `run` then drained
        // nothing, entered `dispatch_loop`, and by the time it looked again the relay had
        // incremented `pending`, so `dispatch_loop` committed to servicing the connection and
        // never returned to drain the writer — `attach_control_writer` fired ZERO times for the
        // connection's whole life, which is exactly the panic defect 1 exists to prevent
        // (measured: instrumenting the attach site printed nothing at all during a
        // controls-bearing admission). `run` never READS this receiver; holding it is the whole
        // point, so the probe's send fails if and only if `run`'s frame is gone.
        let (liveness_tx, _liveness_rx) = mpsc::channel::<()>();
        // Round 3A packet, defect 1: carries each newly admitted connection's own writer
        // sender to `run`'s own thread, which is the only one ever allowed to touch `server`
        // (Global Constraint 1) and therefore the only one that can call
        // `Server::attach_control_writer`. This relay thread deliberately never touches
        // `server` itself — see this closure's own doc below.
        let (attach_writer_tx, attach_writer_rx) = mpsc::channel::<mpsc::Sender<ServerMessage>>();
        let relay_inbound_tx = server.inbound_sender();
        let relay_pending = Arc::clone(&pending);
        let relay_method_log = self.method_log.clone();
        thread::spawn(move || {
            // This thread's own scope, separate from any scope of `run`'s own (`run` no longer
            // needs one: `dispatch_loop`, unlike `spawn_connection`, spawns no threads of its
            // own and takes no `Scope`). Every connection's reader/writer thread pair lives as
            // long as THIS scope does — which, like the accept thread above, is for as long as
            // the process runs, not merely for as long as `run` does.
            thread::scope(|scope| {
                // `ConnectionId::FIRST_REMOTE` upward, never `LOCAL` — `LOCAL` is
                // `server::handle`'s own bare-`Server` identity (spec §1.3), not this crate's to
                // hand out. A plain `u64`, not an atomic: only this one thread ever touches it.
                let mut next_id = ConnectionId::FIRST_REMOTE.0;
                while let Ok(conn) = admitted_rx.recv() {
                    // Round 3A packet, defect 5 (PROBE E): probe whether `run`'s own thread is
                    // still around to ever service this connection BEFORE spawning anything
                    // for it, not only best-effort after. `run` owns `admitted_signal_rx`; it
                    // drops the moment `run` returns (idle shutdown racing this admission), so
                    // this send fails exactly then. Before this check existed, a post-shutdown
                    // admission still got real reader/writer threads and a real
                    // `Inbound::Connected` on `Server`'s channel that nothing would ever drain
                    // again — measured: 50 held-open post-shutdown connections leaked 100
                    // parked-forever OS threads (+2 each), plus one orphaned `pending`
                    // increment and one stuck `Inbound::Connected` per attempt, where at commit
                    // 1f1a82d the identical attempt closed immediately and cost nothing.
                    // Dropping `conn` here instead closes the socket right away — zero cost,
                    // and a closed socket is something a client (e.g. a browser's WebSocket
                    // auto-reconnect) can detect and retry against, unlike one that just goes
                    // silent forever.
                    if liveness_tx.send(()).is_err() {
                        continue;
                    }
                    let id = ConnectionId(next_id);
                    next_id += 1;
                    let spawned = transport::spawn_connection(
                        scope,
                        id,
                        relay_inbound_tx.clone(),
                        &relay_pending,
                        BufReader::new(conn.reader),
                        conn.writer,
                        relay_method_log.clone(),
                    );
                    // Round 3A packet, defect 1: hand this connection's own writer to `run`'s
                    // thread so it can attach it as the mid-turn control-ack sink before
                    // `dispatch_loop` ever runs this connection's first frame. Best-effort for
                    // the same reason the signal above is: a failure here only means `run` has
                    // already returned, in which case nothing will read `Server`'s inbound
                    // channel for this connection either way.
                    let _ = attach_writer_tx.send(spawned.writer.clone());
                    // Second signal: guarantees `run` wakes up again once this connection is
                    // actually live on `Server`'s inbound channel, even if the probe send above
                    // raced `run` back to sleep having found nothing yet to do. Harmless to
                    // send twice per admission — `run`'s own drain loop already collapses any
                    // number of queued signals into one `dispatch_loop` call.
                    let _ = admitted_signal_tx.send(());
                    // Round 3A packet, defect 3: bound and joined now, on a per-connection
                    // reaper thread. Before this fix, `spawn_connection`'s return value had no
                    // binding at all here, so `SpawnedConnection::join` was never reachable and
                    // every reader/writer `io::Error` for a gateway connection was silently
                    // dropped — worse, `dispatch_loop` itself always returns `Ok(())` (it has
                    // no error path of its own), so the `if let Err(e) = ... eprintln!` below,
                    // on `run`'s own thread, was unreachable dead code reporting a class of
                    // failure it could never actually see. A reaper thread per connection,
                    // never a synchronous `.join()` right here, because this relay thread must
                    // keep admitting later connections while earlier ones are still live —
                    // blocking here on one connection's own EOF would recreate the
                    // second-client regression this whole packet series exists to fix.
                    scope.spawn(move || {
                        if let Err(e) = spawned.join() {
                            eprintln!("gateway: connection {id:?} ended: {e}");
                        }
                    });
                }
            });
        });

        loop {
            match admitted_signal_rx.recv_timeout(self.idle_tick) {
                Ok(()) => {
                    // Round 3A packet, defect 1: attach every newly admitted connection's own
                    // writer as the control-ack sink BEFORE `dispatch_loop` gets a chance to
                    // run any of its frames — this thread is the only one ever allowed to
                    // touch `server` (Global Constraint 1), so it is the only place this call
                    // can happen. Without it, `ControlInbox::send`'s
                    // `self.writer.as_ref().expect(...)` (controls.rs:309) panicked this
                    // thread the instant any turn asked for approval, or a mid-turn
                    // `turn/steer`/`turn/interrupt`/`approval/respond` needed acking — taking
                    // every connected client down with it. See `Server::attach_control_writer`'s
                    // own doc for why this is a widen of an existing method, not a new one, and
                    // this module's own doc / Task 5-6 for the known limit this does not close:
                    // only ONE writer is attached at a time, so under multiplexing a mid-turn
                    // ack can reach the wrong connection's socket — the `send_to(connection,
                    // frame)` work later tasks own.
                    while let Ok(writer) = attach_writer_rx.try_recv() {
                        server.attach_control_writer(writer);
                    }

                    // Several admissions can queue up here while this thread was elsewhere
                    // (idle-ticking, or inside a PRIOR `dispatch_loop` call already servicing
                    // an earlier connection) — collapse them into the one reset/dispatch below
                    // rather than looping once per signal. Nothing is lost by collapsing: the
                    // work itself lives on `Server`'s own inbound channel, this signal is only
                    // ever "wake up and drain it", and `dispatch_loop` drains everything
                    // currently pending in one call regardless of how many signals asked for it.
                    //
                    // Round 3A packet, defect 7: this drain used to run HERE, before
                    // `dispatch_loop`. A signal that arrived WHILE the PREVIOUS `dispatch_loop`
                    // call was still running (servicing a connection admitted mid-call) stayed
                    // queued until this point — one whole loop iteration later — so it was
                    // drained on ITS OWN, separate trip through this `Ok(())` arm: a second,
                    // spurious `consecutive_idle_ticks = 0` / `IdleClockEvent::Reset` matching
                    // no admission this iteration's own `dispatch_loop` call had left to do
                    // (which then returned at once, having nothing left to drain), delaying
                    // idle shutdown by up to one more full window than the last real admission
                    // earned. Moved below, after `dispatch_loop` returns: anything queued by
                    // then arrived DURING this call and was, by `dispatch_loop`'s own
                    // termination contract (`connections_idle() && pending == 0`), already
                    // serviced inside it — draining it there is silent, on purpose, and is what
                    // keeps this arm from running a second time for work already accounted for.
                    while admitted_signal_rx.try_recv().is_ok() {}

                    // An admission resets the idle clock (spec §6.6) — before `dispatch_loop`
                    // is even called, so the reset does not depend on how any connection turns
                    // out.
                    consecutive_idle_ticks = 0;
                    if let Some(probe) = &self.idle_tick_probe {
                        let _ = probe.send(IdleClockEvent::Reset);
                    }

                    if let Err(e) = transport::dispatch_loop(server, &pending) {
                        eprintln!("gateway: connection ended: {e}");
                    }

                    // See the defect 7 note above: drained HERE, not before the call, so a
                    // signal for work `dispatch_loop` already serviced inside THIS call cannot
                    // trigger a whole extra trip through this arm (and its own spurious Reset)
                    // on the next iteration.
                    while admitted_signal_rx.try_recv().is_ok() {}
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Some(probe) = &self.idle_tick_probe {
                        let _ = probe.send(IdleClockEvent::Tick);
                    }
                    // Task 12's idle-shutdown predicate (spec §6.6): "no admitted connection
                    // AND no running turn for IDLE_SHUTDOWN" — this function's own doc explains
                    // why the "no running turn" half needed no separate signal HERE before this
                    // task: `transport::dispatch_loop`'s own break condition (`&&
                    // server.turns_idle()`, Task 3c) already keeps this thread parked inside
                    // `dispatch_loop` for as long as any turn is live, so this arm could not
                    // previously be REACHED with a live turn outstanding.
                    //
                    // concurrent-turns-plan.md Task 5 (concurrent-turns.md §4.5's own ruling):
                    // `server.turns_idle()` joins the predicate here too, explicitly, rather than
                    // resting on that transitive argument alone — the spec states BOTH sites by
                    // name, and this is the one line that makes the "no running turn" half a
                    // fact this function checks, not one it merely inherits from how its own
                    // caller happens to be organized today. A daemon with a live detached turn
                    // and no connections now stays up on this predicate's own terms.
                    if let Some(threshold) = ticks_to_shutdown {
                        consecutive_idle_ticks += 1;
                        if consecutive_idle_ticks >= threshold && server.turns_idle() {
                            self.shutdown_idle();
                            return Ok(());
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    // Unreachable in practice today — see this function's own doc, above, for
                    // why (the relay thread's closure would have to panic). Kept as a fail-safe
                    // return rather than an `unreachable!()`: if it ever does fire, answering
                    // with a typed error is still strictly better than the alternative of
                    // falling through to `Ok(())`, and a panic here would be the wrong failure
                    // mode for a condition this function does not actually claim can happen.
                    return Err(GatewayError::Other(
                        "the connection-admission relay thread ended unexpectedly".to_string(),
                    ));
                }
            }
        }
    }

    /// Task 12's shutdown action, once the idle predicate fires — and, since Fix 1 (adversarial
    /// review 2026-08-24), `Drop for Listener`'s only action too, for a `Listener` whose `run`
    /// never reached this point at all: a best-effort compare-and-delete of this daemon's own
    /// registry entry, using the EXACT bytes [`Listener::bind`] published (`self.published`) —
    /// never a re-serialization that could drift from it (see that field's own doc). Best-
    /// effort, mirroring `registry::publish`'s own tmp-file cleanup (`registry.rs`): the caller's
    /// decision to stop does not depend on the delete succeeding, and `Err(RegistryError::
    /// Changed)` in particular means someone else's record is at this key now, which — by
    /// design — is left untouched (spec: "Shutdown is a clean return from `Listener::run`,"
    /// never conditioned on registry cleanup succeeding; spec §6.3 and
    /// `tests::idle_shutdown_compare_and_deletes_a_replaced_record_survives` both require
    /// exactly this `Changed` swallow).
    ///
    /// **Runs at most once per `Listener` (Fix 1).** `self.registry_removed` is checked first
    /// and set immediately, before the registry call itself, so this function is idempotent
    /// regardless of which of its two callers reaches it first or whether the registry call
    /// below succeeds, fails, or panics partway — a second call (`run`'s idle path having
    /// already run, then `Drop::drop` calling in again as the `Listener` finally goes out of
    /// scope, which every caller's normal control flow does) returns immediately without a
    /// second filesystem operation, and therefore without any risk of that second operation
    /// racing a successor's publish at the same key. See `registry_removed`'s own field doc.
    ///
    /// A record left behind by a genuine I/O failure here is **not** reliably recognized by
    /// `registry::discover`'s own staleness check (spec §6.4) — an earlier version of this doc
    /// claimed it was, disproved directly (review 2026-08-24): with `daemons/` at mode `0500`
    /// the unlink fails, this function still returns having changed nothing on disk, and
    /// `discover` then reports `Live`, not `Stale`, because §6.4's probe is `GET /healthz`
    /// against the record's own `endpoint` — it never inspects the file itself, only whether
    /// something answers. Staleness recognition therefore depends on the **socket** going
    /// quiet, not on this delete succeeding — and Fix 3 (adversarial review 2026-08-24, see
    /// `run`'s own doc on the accept thread below, and spec §16 Q9) proves the socket does NOT
    /// reliably go quiet either, on the timeline this crate controls, independent of whether
    /// this delete succeeds.
    ///
    /// **Precondition this function relies on its caller to uphold, when called from `run`'s
    /// idle path:** the process must exit promptly once `Listener::run` returns, so the leaked
    /// record's `endpoint` stops answering `/healthz` on its own and `discover`'s staleness
    /// check has something to recognize the next time someone looks. `Listener::run` neither
    /// enforces that on its caller nor could — it only returns, it does not exit the process
    /// (spec §6.6's own ruling, refusing jcode's `process::exit` mechanism). Fix 1's `Drop`
    /// caller has no such precondition: it removes the ONE thing `discover`'s socket-based
    /// staleness check cannot reach on its own — the registry FILE — for exactly the case
    /// (bind succeeded, `run` never started) where nothing was ever listening for `discover`
    /// to probe in the first place, so there is no socket-going-quiet precondition to uphold
    /// there at all. The swallow above is still safe in practice for both callers: on a genuine
    /// I/O failure here the caller is already on its way out (idle shutdown's own return, or a
    /// `Listener` being dropped), never a reason to turn a best-effort cleanup into a hard
    /// failure. Logged rather than silently swallowed either way, matching every other best-
    /// effort cleanup in this crate — a failure this function cannot recover from is still one
    /// worth a human being able to find in `daemons/<key>.log`.
    fn shutdown_idle(&mut self) {
        if self.registry_removed {
            return;
        }
        self.registry_removed = true;
        let cwd = cwd_string(&self.config);
        if let Err(e) = registry::remove_if_unchanged(&self.config.state_dir, &cwd, &self.published)
        {
            eprintln!("gateway: idle shutdown: registry cleanup for {cwd}: {e}");
        }
    }
}

/// Fix 1 (adversarial review 2026-08-24, confirmed by execution): a failure between
/// [`Listener::bind`] publishing the registry record (spec §6.5 step 3 mandates
/// publish-before-`open_store`, so that ordering cannot change) and [`Listener::run`] ever
/// being called used to leave the published record on disk forever, secret included. `cli`'s
/// `run_serve_ws` (`crates/cli/src/main.rs`) calls `open_store`, `load_config`, and writes the
/// ready line — all AFTER `Listener::bind` returns and all BEFORE `Listener::run` starts — and
/// every one of those three can fail. Proven live: `--db` pointing at a directory makes
/// `open_store` fail, the process exits `1` with the record still on disk, and every LATER
/// `hephaestus serve --listen` for that cwd — retried with the same bad `--db`, a good `--db`,
/// or even the plain default — exits `44` (`EXIT_DAEMON_EXISTS`) in total silence, forever,
/// because `registry::publish`'s `hard_link` keys on `cwd` alone and neither knows nor cares
/// whether anything is actually listening at the endpoint it names. No shipped code path
/// recovers from this today: the `Stale`-record recovery `registry::discover` makes possible
/// (spec §6.5's client loop) has no caller yet — that is plan Task 15, not built by this pass.
///
/// This is the RAII answer: a panic is not a return, so cleanup that only runs on an ordinary
/// return path is not enough — applied one level up, to the `Listener` that owns the published
/// record in the first place. `run`'s own cleanup ([`Listener::shutdown_idle`], Task 12)
/// already performs exactly this compare-and-delete for its own exit path; this `impl` is what
/// makes the identical cleanup run on every OTHER path out of a bound `Listener`'s life — an
/// early return before `run` is
/// ever called (Fix 1's own proof above), an `Err` from `run` itself, or a panic unwinding
/// through a caller's stack — not only the one path `run`'s own loop happens to return through.
///
/// Delegates entirely to [`Listener::shutdown_idle`], whose own `registry_removed` guard is
/// what stops this from being a second registry operation when `run`'s idle-shutdown path
/// already performed the compare-and-delete — see that field's own doc.
///
/// Best-effort and logged, never a panic: `shutdown_idle` already treats registry cleanup as
/// best-effort I/O, the same treatment it gives every `RegistryError` today. `Drop::drop`
/// panicking while the stack is already unwinding from an earlier panic aborts the whole
/// process (a double panic) — turning a leaked registry ENTRY into a crashed daemon would be a
/// strictly worse failure, so this stays a log line, matching every other best-effort cleanup
/// in this crate (`LimiterGuard`).
impl Drop for Listener {
    fn drop(&mut self) {
        self.shutdown_idle();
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

/// The number of consecutive `tick`-spaced timeouts that make up one `window` (spec §6.6),
/// rounded UP so a fractional remainder never shortens the configured window: the earliest a
/// `recv_timeout(tick)`-driven clock can know `window` has elapsed is the first tick at which
/// `elapsed_ticks * tick >= window`.
///
/// Amendment A11: the plan's own Task 12 prose wrote this as `IDLE_SHUTDOWN / IDLE_TICK`,
/// which does not compile — `Duration` implements `Div<u32>`, not `Div<Duration>`. This divides
/// through `u128` nanoseconds rather than either of A11's two suggested fixes (`.as_secs()` or
/// `div_duration_f64`): `config::IDLE_TICK`/`config::IDLE_SHUTDOWN` themselves stay `Duration`
/// either way (A11's own condition), but `.as_secs()` truncates any *injected* sub-second tick
/// to zero — and this crate's tests inject millisecond ticks throughout, never waiting out the
/// real 10s constant (Global Constraint 15) — which would divide by zero; nanoseconds are
/// exact for both the real constants and every injected test value, with no float involved.
///
/// `tick` is assumed strictly positive — `Listener::run`'s own `tick` is always
/// `config::IDLE_TICK` or a value a test installed through `set_idle_tick_for_test`, never
/// zero. Misuse is caught by `debug_assert!` rather than left to the 1ns floor below to paper
/// over silently (review 2026-08-24): an earlier version of this doc called that floor "a
/// wrong-but-finite answer... preferable to a division panic," which undersold the actual
/// failure mode. This function's own division cannot panic either way, floor or not — the
/// real hazard is one level up, in `Listener::run`'s `admitted_rx.recv_timeout(tick)`, which
/// does not panic on `Duration::ZERO` either, it **spins**: measured at roughly 15 million
/// timeouts per second, so a zero tick against the real `IDLE_SHUTDOWN` (300s) would need on
/// the order of 3×10^11 ticks to reach threshold — about 5.6 hours of a fully pegged core, not
/// a clean, cheap "wrong but finite" answer. The floor stays as defense in depth for a release
/// build, where `debug_assert!` compiles out — a wrong-but-finite tick count is still
/// preferable to an actual divide-by-zero panic in that configuration — but the
/// `debug_assert!` is what actually catches the misuse in every test and debug build, long
/// before it could spin a core for hours.
fn ticks_for_window(window: Duration, tick: Duration) -> u64 {
    debug_assert!(
        !tick.is_zero(),
        "ticks_for_window: tick must be nonzero -- a zero tick doesn't panic here, it makes \
         Listener::run's recv_timeout(tick) spin at millions of calls/sec instead of ever \
         blocking (see this function's own doc)"
    );
    let tick_nanos = tick.as_nanos().max(1);
    let window_nanos = window.as_nanos();
    // `div_ceil` on `u128` never overflows here (`window_nanos` is itself a `u128`), but the
    // result can still exceed `u64::MAX` -- `Duration::MAX` against a 1s tick divides up to
    // exactly `2^64`, one past `u64::MAX`. An earlier version of this line converted with a
    // bare `as u64`, which truncates instead of saturating: `2^64 as u64` wraps to `0`, turning
    // a "never" shutdown threshold into "shut down on the very first tick" (review 2026-08-24).
    // `try_from` plus a saturating fallback keeps an enormous-but-finite window enormous.
    u64::try_from(window_nanos.div_ceil(tick_nanos)).unwrap_or(u64::MAX)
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

/// What every handshake thread needs, shared read-only (spec §2.1 thread 1's own list: an
/// `Arc<Secret>`, the ... asset table, and `admitted_tx` — the busy flag that list also once
/// named was deleted, along with the `1013` refusal it backed, by
/// protocol-amendments-gui-plan.md Task 4). Built once per `Listener::run` call and
/// `Arc`-cloned into each transient thread; nothing in here is ever mutated except through
/// `admitted_tx`'s own internal synchronization.
struct HandshakeContext {
    secret: Arc<Secret>,
    fence: FenceConfig,
    assets_dir: Option<PathBuf>,
    cwd: String,
    admitted_tx: mpsc::Sender<WsConn>,
    /// `Route::Blob`'s one seam into stored bytes (batch G2b, coordinator ruling
    /// 2026-08-30) — see `run`'s own doc, where this field is built, for why it is
    /// constructed there rather than in `bind` (the database does not exist yet at `bind`
    /// time: every real caller opens the `SessionStore` — which creates it — strictly
    /// AFTER `bind` returns and strictly BEFORE `run` is called). `Mutex`, not a second
    /// `Arc`, because `hephaestus_server::BlobReader` wraps a bare `rusqlite::Connection`,
    /// which is `Send` but not `Sync` (the same reason `SessionStore` itself is not `Sync`,
    /// server-crate.md §2.3) — contention is irrelevant here (blob `GET`s are rare and their
    /// own bytes large next to the lock hold time), so a plain `Mutex` costs nothing worth
    /// avoiding.
    blob_reader: Mutex<BlobReader>,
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
        Route::Blob { hash } => {
            serve_blob(&mut stream, &head.method, hash, &ctx.blob_reader);
        }
        Route::Upgrade => {
            handle_upgrade(stream, &head, leftover, peer_port, ctx);
        }
    }
}

/// [`Route::Upgrade`] (§4.1 step 6 onward): handoff to dispatch. `stream`'s read deadline
/// (`HEAD_READ_TIMEOUT`, step 1) is still armed at this point; [`ws::upgrade`] is what clears
/// it (plan Amendment A8). `leftover` is whatever `read_head` already pulled in past the
/// request head's own terminator (M3), threaded through to [`ws::upgrade`] so a pipelined
/// first frame is not silently lost.
///
/// **No admission limit here** (docs/plans/protocol-amendments-gui-plan.md Task 4, deleting
/// gateway-crate.md §2.3's one-connection-at-a-time `1013` refusal): every connection that
/// passes the fence and the secret check is admitted — `server::transport`'s multi-connection
/// seam (`Server::inbound_sender`, `spawn_connection`, `dispatch_loop`) is what stage 2 needed
/// to exist before this admission limit could be lifted, and it now does.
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

    match ws::upgrade(stream, sec_websocket_key, leftover) {
        Ok((reader, writer)) => {
            // `send` failing means dispatch (or the whole `run` loop) is gone; nobody will
            // ever serve this connection, and there is nothing further to clean up — the
            // `WsConn` is simply dropped, closing the TCP socket.
            let _ = ctx.admitted_tx.send(WsConn { reader, writer });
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

/// `Route::Blob { hash }` (batch G2b, coordinator ruling 2026-08-30): a known hash serves its
/// stored bytes with the stored `mime` — never sniffed, never re-derived, exactly as
/// `hephaestus_server::BlobReader::get_blob`'s own doc states — and an immutable
/// `Cache-Control`: `/blob/{hash}` is content-addressed, so this exact hash can never later
/// name different bytes (the same reasoning `assets.rs`'s `cache_control_for` already applies
/// to `/assets/`). An unknown hash, or a read failure, answers plain `404` — the SAME status
/// every hash under `/blob/` answered before this batch (`route.rs`'s own "The `/blob/{hash}`
/// ruling" doc), so this route never grows a NEW failure mode, only a success case it did not
/// have before. A read failure is logged, not surfaced: the caller cannot act on which SQLite
/// error occurred, and `serve_health`/every other best-effort writer in this file already
/// treats a response-write failure as unloggable-by-return-value for the same reason.
fn serve_blob(w: &mut dyn Write, method: &str, hash: &str, blob_reader: &Mutex<BlobReader>) {
    let found = {
        let reader = blob_reader
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reader.get_blob(&BlobHash::new(hash))
    };
    let result = match found {
        Ok(Some((bytes, mime))) => {
            const IMMUTABLE: &str = "public, max-age=31536000, immutable";
            if method == "HEAD" {
                http::write_200_head(w, &mime, IMMUTABLE, bytes.len())
            } else {
                http::write_200(w, &mime, IMMUTABLE, &bytes)
            }
        }
        Ok(None) => http::write_404(w),
        Err(e) => {
            eprintln!("gateway: blob reader error for hash {hash:?}: {e}");
            http::write_404(w)
        }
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
                // *in spirit*, one resource bound over: the accept loop blocking on ANY
                // resource wedges every later connection, WebSocket or static, the same way.
                // `try_acquire` never blocks: at the bound, this refuses the one connection
                // over it and goes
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

/// Releases one [`HandshakeLimiter`] slot when dropped — covers a panicking handshake thread,
/// so a bug in one connection's handling cannot also starve every future connection of a
/// handshake slot.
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
    use std::io::BufRead;
    use std::sync::atomic::{AtomicU64, Ordering};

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

    /// Global Constraint 1 (`docs/plans/gateway-crate-plan.md`) used to justify "`Server`
    /// never crosses a thread boundary" by claiming `Server` "holds an
    /// `Rc<RefCell<ControlInbox>>` during a turn... and is therefore not `Send`" -- false
    /// (Amendment A32, review 2026-08-24): `Server`'s own field is `controls:
    /// Option<ControlInbox>` (`crates/server/src/dispatch.rs:284`), and the
    /// `Rc<RefCell<ControlInbox>>` lives only in `LiveControls`/`ChannelApprover`
    /// (`crates/server/src/controls.rs:523`, `:549`), both scoped to a single
    /// `dispatch_submit_turn` stack frame. This is a compile-time pin of the corrected fact,
    /// not a mutation-provable one -- there is no code path to break here, only a claim to
    /// keep honest the next time `Server`'s fields change shape. See `Listener::run`'s own
    /// doc and this file's module doc for where the corrected reasoning actually matters: the
    /// "no running turn" conjunct (Task 12, spec §6.6) is upheld by this crate's own
    /// single-threaded dispatch discipline, not by the type system.
    #[test]
    fn server_itself_compiles_as_send() {
        fn assert_send<T: Send>() {}
        assert_send::<hephaestus_server::Server>();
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

    /// A `unique_temp_path`'s directory, removed recursively (best-effort) when this guard
    /// drops — mirrors `registry.rs`'s own `TempRoot` (copied, not shared: no test-only crate
    /// exists for the two modules to share it from). Fix 4 (adversarial review 2026-08-25):
    /// before this existed, `unique_temp_path` handed back a bare `PathBuf` with nothing ever
    /// removing what got created under it, so every `hephaestus-gateway-test-*` directory this
    /// suite creates — `daemon-state`/`daemon-cwd` on nearly every test, plus every `--assets`
    /// fixture — accumulated in `$TMPDIR` across every `cargo test` run (measured: 4447 -> 4499
    /// entries across one run).
    ///
    /// Both `Deref<Target = Path>` and `AsRef<Path>` are implemented, not just one, because
    /// they are not interchangeable here: `Deref` is what lets `.join(..)`,
    /// `.to_string_lossy()`, and `&guard` coercing to `&Path` keep working unchanged at every
    /// existing call site; the generic `std::fs` free functions this module calls
    /// (`create_dir_all`, `write`, ...) are bounded on `AsRef<Path>`, which a `Deref` impl
    /// alone does not satisfy for a type parameter. Deliberately no `Clone`: a caller that
    /// needs an owned copy of the path without the cleanup responsibility calls
    /// `.to_path_buf()` (via `Deref`, same as it would on a borrowed `&Path`) — the compiler
    /// then catches any call site this refactor missed, since neither `TempPath` nor `Path`
    /// itself implements `Clone`.
    struct TempPath {
        path: PathBuf,
    }

    impl std::ops::Deref for TempPath {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.path
        }
    }

    impl AsRef<Path> for TempPath {
        fn as_ref(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            // Best-effort, exactly like `TempRoot`'s own: most of these paths were never
            // created at all (many callers only need a value `Listener::bind` refuses before
            // ever touching disk), so `remove_dir_all` finding nothing there is the common
            // case, not an error worth surfacing.
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    /// A fresh, collision-free temp path, wrapped in [`TempPath`] so whatever a caller creates
    /// under it — directly, or via `Listener::bind`'s own registry bootstrap — is removed when
    /// the guard drops. No `tempfile` dependency, mirroring
    /// `crates/tui/tests/end_to_end.rs:62-73`'s own scheme (copied, not shared: no shared
    /// test crate exists). Used for both directories and files; callers create whatever they
    /// need under it.
    fn unique_temp_path(label: &str) -> TempPath {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let now_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_nanos();
        TempPath {
            path: std::env::temp_dir().join(format!(
                "hephaestus-gateway-test-{label}-{}-{now_ns}-{n}",
                std::process::id()
            )),
        }
    }

    /// A `Listener` bound and running in the background over a bare `Server`, plus enough to
    /// talk to it. The secret is recovered from the published registry record — the SAME
    /// channel a real client uses — never from a `Listener` getter, because there isn't one
    /// (Global Constraint 6; see `Listener::bind`'s own doc).
    struct RunningDaemon {
        addr: SocketAddr,
        secret_hex: String,
        // Both guards (Fix 4): moved in from `spawn_daemon_with_listener`'s own locals, so
        // their directories live exactly as long as this `RunningDaemon` does and are removed
        // when it drops — typically at the end of whichever test created it. `db` stays a
        // plain `PathBuf`: it names a file inside `cwd`, so `cwd`'s own guard already covers
        // it, and it needs no cleanup responsibility of its own.
        state_dir: TempPath,
        cwd: TempPath,
        db: PathBuf,
        /// `Listener::run`'s own return value, sent the instant it returns (Task 12's idle
        /// shutdown is the only way it does, today). A repeatable, non-consuming way to ask
        /// "has it returned yet" — `recv_timeout`/`try_recv` may be called any number of
        /// times, unlike `JoinHandle<T>::join`, which is exactly why a test that needs to
        /// check twice (once expecting NOT YET, later expecting yes — Task 12's "turn in
        /// flight" test) uses this instead of a join handle.
        done: mpsc::Receiver<Result<(), GatewayError>>,
    }

    fn spawn_daemon() -> RunningDaemon {
        spawn_daemon_with(|_| {})
    }

    fn spawn_daemon_with(customize: impl FnOnce(&mut GatewayConfig)) -> RunningDaemon {
        spawn_daemon_with_listener(customize, |_| {})
    }

    /// [`spawn_daemon_with`], plus a chance to customize the bound [`Listener`] itself before
    /// `run` starts — Task 12's `set_idle_tick_for_test`/`set_idle_tick_probe_for_test` are
    /// seams on `Listener`, not on `GatewayConfig`, since they only make sense between `bind`
    /// returning and `run` starting, which a test (like any real caller) has no `Listener` to
    /// reach any earlier. `spawn_daemon`/`spawn_daemon_with` delegate here with a no-op
    /// listener customizer, so every existing test's fixture call is unchanged.
    fn spawn_daemon_with_listener(
        customize_config: impl FnOnce(&mut GatewayConfig),
        customize_listener: impl FnOnce(&mut Listener),
    ) -> RunningDaemon {
        spawn_daemon_with_server(customize_config, customize_listener, Server::new)
    }

    /// Round 3A packet, defect 1: every fixture built on [`spawn_daemon_with_listener`] only
    /// ever exercised a BARE `Server` (`controls: None`), which is structurally incapable of
    /// reaching `ControlInbox::send` at all — production always builds `Server::with_controls`
    /// (server-crate.md §6.4.6, `cli::server_for`), so no test built on the bare fixture could
    /// ever have caught `Listener::run`'s admission path forgetting to call
    /// `Server::attach_control_writer`. This is the controls-bearing sibling: identical bind
    /// and listener setup, but the `Server` handed to `Listener::run` is built with
    /// `Server::with_controls` over [`hephaestus_server::EchoIngredients`] — the only
    /// `AgentIngredients` this crate may reference at all, since it may not depend on
    /// `hephaestus_core` (this repo's crate-dependency graph). `EchoIngredients`' own provider
    /// never proposes a tool call, so a test built on THIS fixture can prove the admission path
    /// itself is sound for a controls-bearing server (handshake, session lifecycle, a full
    /// turn) but cannot reach the exact panic this defect's fix closes — see
    /// `crates/server/src/transport.rs`'s
    /// `gateway_shaped_admission_without_attach_control_writer_panics_on_approval` for the test
    /// that needed a REAL approval-requesting turn instead, and why it could not live here.
    fn spawn_daemon_with_controls_and_listener(
        customize_config: impl FnOnce(&mut GatewayConfig),
        customize_listener: impl FnOnce(&mut Listener),
    ) -> RunningDaemon {
        spawn_daemon_with_server(customize_config, customize_listener, |store| {
            Server::with_ingredients(
                store,
                Box::new(hephaestus_server::EchoIngredients),
                Box::new(hephaestus_server::CoreSystemClock),
            )
        })
    }

    /// Shared body behind [`spawn_daemon_with_listener`] and
    /// [`spawn_daemon_with_controls_and_listener`] (round 3A packet, defect 1) — identical
    /// bind/listener/store setup either way, differing only in how `server` itself gets built
    /// from the fresh `SessionStore`, so every EXISTING fixture call site (bare `Server`) keeps
    /// its own behaviour unchanged.
    fn spawn_daemon_with_server(
        customize_config: impl FnOnce(&mut GatewayConfig),
        customize_listener: impl FnOnce(&mut Listener),
        build_server: impl FnOnce(SessionStore) -> Server,
    ) -> RunningDaemon {
        let state_dir = unique_temp_path("daemon-state");
        let cwd = unique_temp_path("daemon-cwd");
        let db = cwd.join("hephaestus.db");
        let mut config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.to_path_buf(),
            db: db.clone(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        customize_config(&mut config);

        let mut listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        customize_listener(&mut listener);
        let addr = listener.local_addr();
        let secret_hex = read_published_secret_hex(&state_dir, &cwd.to_string_lossy());

        fs::create_dir_all(&cwd).expect("create the session store's parent directory");
        let store = SessionStore::open(&db, Box::new(SystemClock))
            .expect("opening a fresh SessionStore must succeed");
        let mut server = build_server(store);

        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let result = listener.run(&mut server);
            let _ = done_tx.send(result);
        });

        RunningDaemon {
            addr,
            secret_hex,
            state_dir,
            cwd,
            db,
            done: done_rx,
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
            // Fix 4: named so the guard's directory (never actually created — every one of
            // these binds is refused before `Listener::bind` touches the filesystem at all)
            // lives for exactly this iteration rather than being an unnamed temporary dropped
            // mid-statement.
            let cwd = unique_temp_path("bind-refuse-cwd");
            let config = GatewayConfig {
                bind: format!("{bad}:{port}").parse().unwrap(),
                cwd: cwd.to_path_buf(),
                db: PathBuf::from("unused.db"),
                state_dir: state_dir.to_path_buf(),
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
            cwd: cwd.to_path_buf(),
            db: cwd.join("hephaestus.db"),
            state_dir: state_dir.to_path_buf(),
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
            cwd: cwd.to_path_buf(),
            db: losing_db.clone(),
            state_dir: state_dir.to_path_buf(),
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

    /// Fix 4 (adversarial review 2026-08-24, proven live): this test's second assertion used to
    /// call `spawn_daemon()`, which leaves `GatewayConfig::assets_dir` at `None` and therefore
    /// routes through the REAL embedded `ASSETS` table -- empty only because this checkout has
    /// no `web/dist` (Global Constraint 13). The moment a real bundle is built
    /// (`HEPH_WEB_DIST` populated, `cargo test -p hephaestus-gateway`), `GET /` starts
    /// answering `200`, not `503`, and this test fails -- meaning `cargo test --workspace` and
    /// `npm run e2e` (which builds the bundle first, per the web-client plan's own Task 8) could
    /// never both be green on the same tree. Fixed by stating this test's OWN precondition
    /// instead of inheriting it from whatever `web/dist` happens to contain: an explicitly
    /// empty `--assets DIR`, via the exact seam spec §7.5 already gives `GatewayConfig` for
    /// this. `configured_assets_dir_is_missing_or_empty` (this file) answers `503` for an empty
    /// configured root the same way `assets::serve_from`'s own empty-table branch does for the
    /// embedded one (spec §7.5: "Same routing, same status codes") -- so this is the same
    /// assertion the test always meant to make, now true regardless of the real `ASSETS` table.
    #[test]
    fn static_asset_request_needs_no_secret_but_still_needs_the_fence() {
        let assets_dir = unique_temp_path("fix4-fence-empty-assets");
        fs::create_dir_all(&assets_dir).expect("create an empty --assets directory");
        let daemon = spawn_daemon_with(|config| config.assets_dir = Some(assets_dir.to_path_buf()));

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
        // A `HandshakeContext` built by hand (not through `Listener::bind`/`run`) needs its own
        // real database for `blob_reader` (batch G2b) — `SessionStore::open` creates it, then
        // is dropped immediately: this test exercises the `/rpc` upgrade path, never
        // `Route::Blob`, so nothing else here ever touches it.
        let db_path = unique_temp_path("handshake-thread-blob-db");
        drop(SessionStore::open(&db_path, Box::new(SystemClock)).expect("open a fresh store"));
        let ctx = HandshakeContext {
            secret: Arc::new(secret),
            fence: FenceConfig {
                port: addr.port(),
                dev_origin: None,
            },
            assets_dir: None,
            cwd: "test".to_string(),
            admitted_tx,
            blob_reader: Mutex::new(BlobReader::open(&db_path).expect("open blob reader")),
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
    /// Fix 4 (adversarial review 2026-08-24, proven live): the final "recovers once slots free"
    /// check used to read the closing `503` off `spawn_daemon()`'s REAL embedded `ASSETS`
    /// table, empty only because this checkout has no `web/dist` -- see
    /// `static_asset_request_needs_no_secret_but_still_needs_the_fence`'s own doc for the full
    /// defect and the repro. This test's actual subject is the handshake-slot limiter, not the
    /// asset table, so an explicitly empty `--assets DIR` (spec §7.5's own seam) makes the
    /// closing request's expected status filesystem-independent without changing what the test
    /// proves about recovery.
    #[test]
    fn accept_loop_refuses_promptly_when_saturated_and_recovers_once_slots_free() {
        let assets_dir = unique_temp_path("fix4-accept-loop-empty-assets");
        fs::create_dir_all(&assets_dir).expect("create an empty --assets directory");
        let daemon = spawn_daemon_with(|config| config.assets_dir = Some(assets_dir.to_path_buf()));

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
            config.assets_dir = Some(assets_dir.to_path_buf());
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
            config.assets_dir = Some(assets_dir.to_path_buf());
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
            config.assets_dir = Some(missing_dir.to_path_buf());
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
            config.assets_dir = Some(empty_dir.to_path_buf());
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

    // -- `ticks_for_window` and the production idle configuration (hardening, review
    // 2026-08-24) --------------------------------------------------------------------------

    /// Every window in the rest of this suite is an exact multiple of its tick, which leaves
    /// `div_ceil` indistinguishable from truncating division (`window_nanos / tick_nanos`) --
    /// both give the same answer on an exact multiple. Pins the rounding direction directly on
    /// a window that is NOT a multiple of its tick: `301s` needs 31 ticks of `10s` each to
    /// cover it (`30 * 10s = 300s` is one second short), never 30.
    #[test]
    fn ticks_for_window_rounds_up_a_non_multiple_window() {
        assert_eq!(
            ticks_for_window(Duration::from_secs(301), Duration::from_secs(10)),
            31,
            "301s does not divide evenly by a 10s tick -- the remainder must round UP to 31 \
             ticks, not truncate down to 30"
        );
    }

    /// `Duration::MAX` divided by a 1s tick is exactly `2^64` ticks once rounded up, one past
    /// `u64::MAX` -- an earlier version of this function converted the `u128` result with a
    /// bare `as u64`, which truncates: `2^64 as u64` wraps to `0`, turning a window meant to
    /// mean "never" into a threshold that fires on the very first tick. Pins the fix: an
    /// overflowing tick count saturates to `u64::MAX`, never wraps.
    #[test]
    fn ticks_for_window_saturates_instead_of_wrapping_on_an_enormous_window() {
        assert_eq!(
            ticks_for_window(Duration::MAX, Duration::from_secs(1)),
            u64::MAX,
            "an overflowing tick count must saturate to u64::MAX, never wrap to 0"
        );
    }

    /// Nothing else in this suite ever calls `ticks_for_window` with the real, unconfigured
    /// production constants, and nothing else pins that a freshly bound `Listener` actually
    /// carries `config::IDLE_TICK` before a test seam overrides it -- changing
    /// `Listener::bind`'s default `idle_tick` field to `Duration::from_nanos(1)` broke no test
    /// (review 2026-08-24). Pins both: the ratio a real daemon would use
    /// (`IDLE_SHUTDOWN / IDLE_TICK` = `300s / 10s` = 30 ticks), and that `bind` actually wires
    /// `config::IDLE_TICK` in, not an ad hoc value only tests happen to override.
    #[test]
    fn production_idle_configuration_is_pinned() {
        assert_eq!(
            ticks_for_window(config::IDLE_SHUTDOWN, config::IDLE_TICK),
            30,
            "IDLE_SHUTDOWN / IDLE_TICK must be 300s / 10s = 30 ticks"
        );

        let state_dir = unique_temp_path("idle-tick-default-state");
        let cwd = unique_temp_path("idle-tick-default-cwd");
        let config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            db: cwd.join("hephaestus.db"),
            cwd: cwd.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        let listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        assert_eq!(
            listener.idle_tick,
            config::IDLE_TICK,
            "a freshly bound Listener must default to config::IDLE_TICK, not an ad hoc value"
        );
    }

    // -- Idle shutdown and the registry lifecycle (Task 12, spec §6.6) --------------------

    /// `daemons/<key>.json`'s path under `state_dir` for `cwd` — the same construction
    /// `read_published_secret_hex` and `bind_twice_same_cwd_...` above already inline;
    /// factored here because the tests below need it standalone, to check existence/content
    /// rather than to decode a whole record.
    fn registry_record_path(state_dir: &Path, cwd: &str) -> PathBuf {
        state_dir
            .join("daemons")
            .join(format!("{}.json", registry::key_for_cwd(cwd)))
    }

    /// Plan Task 12, test 1: constructed with `--idle-shutdown 0` and an injected `IDLE_TICK`,
    /// `run` returns and the registry entry is gone, with no connection ever admitted.
    #[test]
    fn idle_shutdown_zero_with_no_admission_returns_and_clears_the_registry() {
        let daemon = spawn_daemon_with_listener(
            |config| config.idle_shutdown = Some(Duration::ZERO),
            |listener| listener.set_idle_tick_for_test(Duration::from_millis(20)),
        );

        let result = daemon
            .done
            .recv_timeout(Duration::from_secs(2))
            .expect("run must return well within 2s of a zero idle-shutdown window");
        assert!(
            result.is_ok(),
            "a zero idle-shutdown window must return Ok, got {result:?}"
        );

        let record_path = registry_record_path(&daemon.state_dir, &daemon.cwd.to_string_lossy());
        assert!(
            !record_path.exists(),
            "the registry entry must be gone after an idle shutdown"
        );
    }

    /// Plan Task 12, test 2: with an injected short `IDLE_SHUTDOWN`, a connection admitted and
    /// then closed resets the clock -- `run` returns only after the FULL window following the
    /// disconnect. Proven by counting `IdleClockEvent`s off `set_idle_tick_probe_for_test`,
    /// never by timing wall-clock elapsed (Global Constraint 15).
    ///
    /// The test forces at least one idle tick to fire BEFORE admitting the connection (the
    /// `assert_eq!` immediately below), so a buggy `run` that forgot to reset
    /// `consecutive_idle_ticks` on admission predicts a DIFFERENT total than a correct one:
    /// carrying a nonzero pre-admission count across the missing reset means the buggy path
    /// only needs `ticks_needed` MINUS that count after the `Reset`, so the loop further down
    /// would then time out waiting for a tick that never comes. An earlier version of this
    /// test skipped the forced tick and argued the same catch worked "regardless of how many
    /// pre-connection ticks there happened to be" -- false, and disproved by mutation (review
    /// 2026-08-24: deleting the `consecutive_idle_ticks = 0;` reset left all 365 tests
    /// passing). The reason: admission lands well inside the FIRST tick in practice (~739us
    /// into a 30ms tick, measured), so the pre-admission count was always zero, the subtrahend
    /// the buggy path would have subtracted was always zero too, and both paths predicted the
    /// identical post-Reset count. Forcing a nonzero pre-admission count is what makes the two
    /// paths actually diverge.
    ///
    /// A second assertion, after the tick-count loop, closes a separate gap: that loop alone
    /// only bounds the shutdown from below (it fails if a tick is missing, not if an extra one
    /// sneaks in), so a threshold check off by one in the wrong direction
    /// (`consecutive_idle_ticks > threshold` instead of `>=`) would fire shutdown one tick
    /// LATE and still pass. The probe channel disconnecting -- `run` returning drops this
    /// `Listener`, and the probe `Sender` with it -- right after the expected tick count, with
    /// no further `Tick` observable first, is what pins shutdown to tick `ticks_needed`
    /// EXACTLY.
    #[test]
    fn admission_then_disconnect_resets_the_idle_clock_by_tick_count() {
        let tick = Duration::from_millis(30);
        let ticks_needed: u32 = 4;
        let (probe_tx, probe_rx) = mpsc::channel::<IdleClockEvent>();

        let daemon = spawn_daemon_with_listener(
            |config| config.idle_shutdown = Some(tick * ticks_needed),
            |listener| {
                listener.set_idle_tick_for_test(tick);
                listener.set_idle_tick_probe_for_test(probe_tx);
            },
        );

        // Force at least one idle tick to fire before admitting the connection -- see this
        // test's own doc for why a zero pre-admission count would let a missing reset hide.
        assert_eq!(
            probe_rx.recv_timeout(Duration::from_secs(2)),
            Ok(IdleClockEvent::Tick),
            "expected one idle tick before admitting"
        );

        // Admit a connection, then immediately close it -- any FURTHER idle ticks fired before
        // this (scheduling could let more than the one forced above land) do not matter; only
        // what happens strictly after the `Reset` this admission produces does.
        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);
        let (stream, head, _) = send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "admission must succeed: {head}"
        );
        drop(stream); // The release: `serve`'s reader thread observes EOF and returns.

        // Skip past any further pre-admission ticks and the `Reset` itself -- deterministic
        // regardless of how many ticks happened to fire before the connection, or how
        // scheduling landed.
        let skip_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(
                Instant::now() < skip_deadline,
                "never observed the idle clock's Reset event within 5s of admitting a connection"
            );
            match probe_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(IdleClockEvent::Reset) => break,
                Ok(IdleClockEvent::Tick) => continue,
                Err(e) => panic!("idle tick probe ended before a Reset arrived: {e}"),
            }
        }

        // Exactly `ticks_needed` consecutive Ticks must follow -- the FULL window, counted
        // from the reset, not a partial remainder left over from before the connection.
        for n in 1..=ticks_needed {
            match probe_rx.recv_timeout(Duration::from_secs(2)) {
                Ok(IdleClockEvent::Tick) => {}
                Ok(IdleClockEvent::Reset) => panic!("unexpected second Reset at tick {n}"),
                Err(e) => panic!("expected idle tick {n} of {ticks_needed} within 2s: {e}"),
            }
        }

        // Shutdown must fire on tick `ticks_needed` EXACTLY, never one tick late: `run`
        // returns (dropping this `Listener`, and the probe `Sender` with it) the instant the
        // loop above's last Tick reaches the threshold, so no further event may arrive here.
        match probe_rx.recv_timeout(Duration::from_secs(2)) {
            Err(mpsc::RecvTimeoutError::Disconnected) => {}
            other => panic!(
                "expected the idle-tick probe to disconnect right after tick {ticks_needed} \
                 (run returning and dropping the Listener), with no further tick -- got \
                 {other:?}, i.e. shutdown fired late"
            ),
        }

        let result = daemon
            .done
            .recv_timeout(Duration::from_secs(2))
            .expect("run must return promptly once the full post-reset window has elapsed");
        assert!(
            result.is_ok(),
            "expected a clean idle shutdown, got {result:?}"
        );
    }

    /// Plan Task 12, test 3: `run` does not return while a connection is admitted, even
    /// through a `turn/submit` round trip -- released by the test (dropping the WebSocket),
    /// never by a timer. A bare `Server` has no providers, so the submitted turn fails fast
    /// (`NoProvidersConfigured`, `crates/server/src/dispatch.rs`) -- irrelevant to what this
    /// test proves: `Listener::run`'s own loop cannot reach `recv_timeout` again until `serve`
    /// returns, whatever `serve` is doing meanwhile, so the admitted connection alone is
    /// enough to block the idle clock, whether or not the request round trip inside it
    /// succeeds.
    #[test]
    fn run_does_not_return_while_a_turn_submit_holds_the_connection_open() {
        let tick = Duration::from_millis(30);
        let ticks_needed: u32 = 3;

        let daemon = spawn_daemon_with_listener(
            |config| config.idle_shutdown = Some(tick * ticks_needed),
            |listener| listener.set_idle_tick_for_test(tick),
        );

        let request = rpc_upgrade_request(daemon.addr.port(), &daemon.secret_hex);
        let (stream, head, leftover) =
            send_and_read_head(daemon.addr, &request, Duration::from_secs(2));
        assert!(
            head.starts_with("HTTP/1.1 101"),
            "admission must succeed: {head}"
        );
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set_read_timeout");
        let mut ws_client = tungstenite::protocol::WebSocket::from_partially_read(
            stream,
            leftover,
            tungstenite::protocol::Role::Client,
            None,
        );

        let initialize = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocol_version":{PROTOCOL_VERSION},"client":"gateway-task12-test"}}}}"#,
        );
        ws_client
            .send(tungstenite::Message::text(initialize))
            .expect("send initialize");
        let _ = loop {
            match ws_client.read().expect("read the initialize reply") {
                tungstenite::Message::Text(text) => break text,
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => continue,
                other => panic!("expected a text frame, got {other:?}"),
            }
        };

        // A nonexistent session is enough: `dispatch_submit_turn` looks it up and fails fast
        // (`store_error`) before ever reaching the ingredients-missing check -- either way, a
        // reply arrives and the CONNECTION is what matters here, not the turn's own outcome.
        let submit_turn = r#"{"jsonrpc":"2.0","id":2,"method":"turn/submit","params":{"session":"nonexistent-task-12-session","content":[]}}"#;
        ws_client
            .send(tungstenite::Message::text(submit_turn))
            .expect("send turn/submit");
        let _ = loop {
            match ws_client.read().expect("read the turn/submit reply") {
                tungstenite::Message::Text(text) => break text,
                tungstenite::Message::Ping(_) | tungstenite::Message::Pong(_) => continue,
                other => panic!("expected a text frame, got {other:?}"),
            }
        };

        // The connection is still open (never dropped) -- enough idle-tick time for a
        // shutdown to have happened if an admitted connection did not block the clock at all.
        let outcome = daemon.done.recv_timeout(Duration::from_millis(200));
        assert!(
            outcome.is_err(),
            "run must not return while a connection is admitted, got {outcome:?}"
        );

        // Released by the test: closing the connection is what lets the idle clock resume.
        drop(ws_client);

        let result = daemon
            .done
            .recv_timeout(Duration::from_secs(5))
            .expect("run must return once the connection is released and the window elapses");
        assert!(
            result.is_ok(),
            "expected a clean idle shutdown, got {result:?}"
        );
    }

    /// concurrent-turns-plan.md Task 5 (concurrent-turns.md §4.5, "the Task 4 + Task 5 pair
    /// asserted together" — the plan's own "Tests first" paragraph names exactly this scenario).
    /// `run_does_not_return_while_a_turn_submit_holds_the_connection_open` (just above) proves
    /// idle shutdown waits out an ADMITTED connection; this proves the harder, newly-reachable
    /// case Task 4 opened up — a turn that outlives every connection it was ever submitted
    /// through. `GatedIngredients` (`hephaestus_server`, already this crate's own ordinary
    /// dependency — no `DEV_ALLOWED["core"]` grant needed, unlike `ApprovalSeekingProvider`
    /// below) holds the turn's own provider call open on a `TurnGate` the test releases by hand,
    /// so "the turn is still running" is a fact this test enforces, not a race against real
    /// provider latency.
    #[test]
    fn run_does_not_exit_while_a_turns_last_client_has_disconnected_and_exits_once_it_ends() {
        let tick = Duration::from_millis(30);
        let ticks_needed: u32 = 2;
        let gate = hephaestus_server::TurnGate::new();
        let gate_for_ingredients = std::sync::Arc::clone(&gate);

        let daemon = spawn_daemon_with_server(
            |config| config.idle_shutdown = Some(tick * ticks_needed),
            |listener| listener.set_idle_tick_for_test(tick),
            |store| {
                Server::with_ingredients(
                    store,
                    Box::new(hephaestus_server::GatedIngredients(gate_for_ingredients)),
                    Box::new(hephaestus_server::CoreSystemClock),
                )
            },
        );

        let secret = auth::Secret::from_registry_hex(&daemon.secret_hex)
            .expect("the published secret must decode");
        let endpoint = format!("ws://{}", daemon.addr);
        let (mut r, mut w) =
            client::connect(&endpoint, &secret).expect("client must connect and upgrade");

        wire_send(
            &mut w,
            wire_msg(
                1,
                hephaestus_protocol::Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "task5-idle-fixture".to_string(),
                },
            ),
        );
        expect_initialized(&mut r);

        wire_send(
            &mut w,
            wire_msg(
                2,
                hephaestus_protocol::Request::CreateSession {
                    // Must be a real, already-created directory, not the placeholder `"/test"`
                    // some sibling fixtures get away with (see the `defect1-approval-proof`
                    // test's own comment on this same tradeoff, elsewhere in this file):
                    // `GatedIngredients` builds a real `core::Agent`, and `Agent::new`
                    // unconditionally calls `SandboxedExec::new(&cfg.cwd)` -> `SandboxPolicy::
                    // new` -> `std::fs::canonicalize(cwd)` before `run_turn` ever reaches
                    // `GatedProvider::stream`'s own `TurnGate::wait()`. Against a nonexistent
                    // `cwd` that canonicalize fails with `PolicyError::RootUnresolvable`,
                    // `Agent::new` returns `Err`, and the turn thread sends `TurnOutcome::
                    // ConstructFailed` within microseconds -- the turn was never actually live
                    // for this test's own premise (concurrent-turns.md §4.5: `Server::
                    // turns_idle()` is the truth here, and an immediately-failed construct
                    // empties it almost instantly), so `daemon.done` legitimately fired well
                    // inside the first `recv_timeout` window below for a reason that had
                    // nothing to do with the idle predicate under test.
                    cwd: daemon.cwd.to_string_lossy().into_owned(),
                    model: "echo".to_string(),
                    parent: None,
                    forked_from: None,
                },
            ),
        );
        let session = expect_session_created(&mut r);

        wire_send(
            &mut w,
            wire_msg(
                3,
                hephaestus_protocol::Request::SubmitTurn {
                    session,
                    content: vec![hephaestus_events::ContentBlock::text("hello")],
                    effort: None,
                    checks: None,
                    skills: vec![],
                },
            ),
        );
        match wire_recv(&mut r) {
            hephaestus_protocol::ServerMessage::Response(resp) => {
                assert!(
                    matches!(resp.id, Some(hephaestus_protocol::RequestId::Number(3))),
                    "expected the turn/submit acceptance response (id 3), got {resp:?}"
                );
                match resp.outcome {
                    hephaestus_protocol::Outcome::Result(
                        hephaestus_protocol::Response::TurnSubmitted { .. },
                    ) => {}
                    other => panic!("expected TurnSubmitted, got {other:?}"),
                }
            }
            other => panic!("expected a Response, got {other:?}"),
        }

        // `Response::TurnSubmitted` answers at ACCEPTANCE (concurrent-turns.md §4.3) — the
        // registry entry already exists, and the turn's own `GatedProvider` call is parked on
        // `gate`, regardless of the client. Dropping the only connection now is Task 4's own
        // scenario (`disconnect_mid_turn_does_not_abort_the_turn`) driven over a REAL gateway
        // daemon rather than a bare `Server`.
        drop(r);
        drop(w);

        let outcome = daemon.done.recv_timeout(tick * (ticks_needed + 4));
        assert!(
            outcome.is_err(),
            "run must not return while a turn is still live, even once every connection is \
             gone, got {outcome:?}"
        );

        // Release the gate: the turn completes, `self.turns` empties, and the idle clock —
        // which was never reset by anything the turn itself did, only by the ONE admission
        // above — has already been counting since then, so it fires promptly from here.
        gate.release();

        let result = daemon
            .done
            .recv_timeout(Duration::from_secs(5))
            .expect("run must return once the turn ends and the idle window elapses");
        assert!(
            result.is_ok(),
            "expected a clean idle shutdown once the turn ended, got {result:?}"
        );
    }

    /// Plan Task 12, test 4: `--idle-shutdown off` never returns on its own.
    ///
    /// This test does NOT end by dropping the listener, despite an earlier version of this
    /// doc claiming so (review 2026-08-24): `spawn_daemon_with_listener` moves the `Listener`
    /// into a detached `thread::spawn` closure (see that fixture's own doc, ~`:1572`), and
    /// `RunningDaemon` -- the only handle this test gets back -- holds just the address, the
    /// secret, the three paths, and the `done` receiver, never the `Listener` itself. With
    /// idle shutdown off, `run` never returns, so that background thread's closure never
    /// finishes and never drops anything; `daemon` going out of scope at the end of this
    /// function drops only `RunningDaemon`'s own fields. The `Listener` -- its bound socket,
    /// the `Server`, and the open `SessionStore` (`rusqlite::Connection`) inside it -- is
    /// ABANDONED, not dropped, and stays alive for the rest of the test binary's run. This
    /// fixture gives a test no way to drop a `Listener` early; that would need a seam (a way
    /// to close the accept socket or signal the dispatch loop out of `recv_timeout` from the
    /// outside) this plan does not build.
    #[test]
    fn idle_shutdown_off_never_returns_on_its_own() {
        let daemon = spawn_daemon_with_listener(
            |config| config.idle_shutdown = None,
            |listener| listener.set_idle_tick_for_test(Duration::from_millis(10)),
        );

        let outcome = daemon.done.recv_timeout(Duration::from_millis(300));
        assert!(
            outcome.is_err(),
            "--idle-shutdown off must never return on its own, got {outcome:?}"
        );
    }

    /// Plan Task 12, test 5: the registry entry is compare-and-deleted, not blindly unlinked --
    /// a hand-substituted successor record (same key, different `started_at`, exactly the
    /// shape a legitimate second daemon's publish would leave behind) survives the shutdown.
    #[test]
    fn idle_shutdown_compare_and_deletes_a_replaced_record_survives() {
        let daemon = spawn_daemon_with_listener(
            |config| config.idle_shutdown = Some(Duration::ZERO),
            |listener| listener.set_idle_tick_for_test(Duration::from_millis(20)),
        );

        let record_path = registry_record_path(&daemon.state_dir, &daemon.cwd.to_string_lossy());
        let original_bytes = fs::read(&record_path).expect("published record must exist");
        let mut record: registry::DaemonRecord =
            serde_json::from_slice(&original_bytes).expect("published record must decode");
        record.started_at += 1;
        let substituted_bytes =
            serde_json::to_vec(&record).expect("DaemonRecord has no fallible Serialize path");
        assert_ne!(
            original_bytes, substituted_bytes,
            "the substitution must actually change the bytes, or this test proves nothing"
        );
        fs::write(&record_path, &substituted_bytes).expect("hand-substitute the registry record");

        let result = daemon
            .done
            .recv_timeout(Duration::from_secs(2))
            .expect("run must still return promptly even though its own record was replaced");
        assert!(
            result.is_ok(),
            "a foreign record at this daemon's own key must not turn a clean idle shutdown \
             into a failure, got {result:?}"
        );

        let surviving_bytes = fs::read(&record_path)
            .expect("the substituted successor record must survive the shutdown");
        assert_eq!(
            surviving_bytes, substituted_bytes,
            "idle shutdown must compare-and-delete, never blindly unlink -- a hand-substituted \
             successor record must be untouched"
        );
    }

    // -- Fix 1: `Drop for Listener` cleans up a registry entry `run` never reached (adversarial
    //    review 2026-08-24, confirmed by execution -- see `Listener::shutdown_idle`'s and
    //    `impl Drop for Listener`'s own doc for the full A/B/C/D repro this closes) ------------

    /// The proven defect's minimal repro: bind (which publishes) and then drop WITHOUT ever
    /// calling `run` -- exactly the shape a caller hits when something between the two fails
    /// (`open_store`, `load_config`, or the ready-line write, in `cli::run_serve_ws`). Before
    /// Fix 1, this left the record on disk forever; every later `Listener::bind` for the same
    /// `cwd` would then see `EEXIST` and report `DaemonExists`, in total silence, permanently.
    #[test]
    fn drop_without_run_removes_the_orphaned_registry_entry() {
        let state_dir = unique_temp_path("fix1-drop-no-run-state");
        let cwd = unique_temp_path("fix1-drop-no-run-cwd");
        let config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            db: cwd.join("hephaestus.db"),
            cwd: cwd.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        let listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        let record_path = registry_record_path(&state_dir, &cwd.to_string_lossy());
        assert!(
            record_path.exists(),
            "bind must publish a registry record before this test can prove anything"
        );

        drop(listener);

        assert!(
            !record_path.exists(),
            "dropping a Listener that never ran must remove its own orphaned registry record \
             -- otherwise EXIT_DAEMON_EXISTS is wedged for this cwd forever, since \
             registry::publish's hard_link keys on cwd alone and never checks whether anything \
             is actually listening"
        );

        // The cwd is usable again immediately -- the actual proof that nothing is wedged, not
        // just that one file disappeared.
        let retry_config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            db: cwd.join("hephaestus.db"),
            cwd: cwd.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        assert!(
            Listener::bind(retry_config).is_ok(),
            "a fresh bind for the same cwd must succeed once the orphaned Listener is gone"
        );
    }

    /// Plan Task 12's own idle-shutdown path already removes its registry entry before `run`
    /// returns; this proves `Drop` does not then attempt a SECOND delete once that has already
    /// happened -- `shutdown_idle`'s own `registry_removed` guard is asserted directly (this
    /// `mod tests` is a descendant module of the one that defines `Listener`, so it can see the
    /// private field), and then a hand-published successor record at the same key is shown to
    /// survive dropping the original `Listener` -- if `Drop` attempted a second, unguarded
    /// compare-and-delete, `registry::remove_if_unchanged`'s own byte comparison would still
    /// refuse to touch a successor's differently-keyed record (a fresh random secret alone
    /// guarantees different bytes), so this test's real value is the direct field assertion:
    /// the guard means `Drop` does not even ATTEMPT the second delete, not merely that
    /// attempting it would have been harmless.
    #[test]
    fn drop_after_idle_shutdown_does_not_double_delete_a_successor_record() {
        let state_dir = unique_temp_path("fix1-drop-after-idle-state");
        let cwd = unique_temp_path("fix1-drop-after-idle-cwd");
        let db = cwd.join("hephaestus.db");
        let config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            cwd: cwd.to_path_buf(),
            db: db.clone(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: Some(Duration::ZERO),
        };
        let mut listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");
        listener.set_idle_tick_for_test(Duration::from_millis(20));

        fs::create_dir_all(&cwd).expect("create the session store's parent directory");
        let store = SessionStore::open(&db, Box::new(SystemClock))
            .expect("opening a fresh SessionStore must succeed");
        let mut server = Server::new(store);

        // Blocking, on this test's own thread: a zero idle-shutdown window with a 20ms tick
        // returns within roughly one tick, so there is no need to hand this off to a background
        // thread the way the shared `spawn_daemon*` fixtures do (and doing it inline is what
        // lets this test keep OWNERSHIP of `listener` afterward, to drop it explicitly below --
        // `spawn_daemon_with_listener` moves the Listener into a detached thread and never
        // hands it back, by its own doc).
        let result = listener.run(&mut server);
        assert!(
            result.is_ok(),
            "a zero idle-shutdown window must return Ok, got {result:?}"
        );

        let record_path = registry_record_path(&state_dir, &cwd.to_string_lossy());
        assert!(
            !record_path.exists(),
            "run's own idle-shutdown path must have removed the registry entry already"
        );
        assert!(
            listener.registry_removed,
            "run's idle-shutdown path must mark the registry entry as already removed, so \
             Drop knows not to attempt a second delete"
        );

        // Simulate a successor daemon publishing at the same key after this one exited --
        // possible at all only because the entry above is genuinely gone, not merely reported
        // gone.
        let successor = registry::DaemonRecord {
            cwd: cwd.to_string_lossy().into_owned(),
            db: db.to_string_lossy().into_owned(),
            endpoint: "ws://127.0.0.1:1".to_string(),
            secret: Secret::mint().expect("mint").to_registry_hex(),
            pid: std::process::id(),
            started_at: 999_999,
            protocol_version: PROTOCOL_VERSION,
            schema_version: SCHEMA_VERSION,
            server_version: "fix1-successor-test".to_string(),
        };
        let successor_bytes = registry::publish(&state_dir, &successor).expect(
            "publishing a successor record at the same key must succeed once the original \
             daemon's entry is gone",
        );

        drop(listener);

        let surviving_bytes = fs::read(&record_path)
            .expect("the successor's record must survive dropping the ORIGINAL Listener");
        assert_eq!(
            surviving_bytes, successor_bytes,
            "Drop must not delete a successor's registry entry -- run's idle-shutdown path \
             already removed this Listener's own entry, and the registry_removed guard must \
             stop Drop from attempting a second delete at all"
        );
    }

    /// The compare-and-delete half of Fix 1, mirroring Task 12's own test 5
    /// (`idle_shutdown_compare_and_deletes_a_replaced_record_survives`) but for the `Drop` path
    /// instead of the idle-shutdown path: a hand-substituted successor record (same key,
    /// different `started_at` -- exactly the shape a legitimate second daemon's publish would
    /// leave behind) survives a drop, because `remove_if_unchanged` compares the full bytes on
    /// disk against `self.published`, not merely a `pid`/`started_at` pair, before unlinking
    /// anything. Unlike the test above, `run` is never called at all here, so this exercises
    /// `Drop`'s compare-and-delete on its own, with no idle-shutdown path involved first.
    #[test]
    fn drop_compare_and_deletes_a_hand_substituted_successor_record_survives() {
        let state_dir = unique_temp_path("fix1-drop-cas-state");
        let cwd = unique_temp_path("fix1-drop-cas-cwd");
        let config = GatewayConfig {
            bind: "127.0.0.1:0".parse().unwrap(),
            db: cwd.join("hephaestus.db"),
            cwd: cwd.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
            assets_dir: None,
            dev_origin: None,
            idle_shutdown: None,
        };
        let listener = Listener::bind(config).expect("bind must succeed for a fresh state_dir");

        let record_path = registry_record_path(&state_dir, &cwd.to_string_lossy());
        let original_bytes = fs::read(&record_path).expect("published record must exist");
        let mut record: registry::DaemonRecord =
            serde_json::from_slice(&original_bytes).expect("published record must decode");
        record.started_at += 1;
        let substituted_bytes =
            serde_json::to_vec(&record).expect("DaemonRecord has no fallible Serialize path");
        assert_ne!(
            original_bytes, substituted_bytes,
            "the substitution must actually change the bytes, or this test proves nothing"
        );
        fs::write(&record_path, &substituted_bytes).expect("hand-substitute the registry record");

        drop(listener);

        let surviving_bytes = fs::read(&record_path)
            .expect("the substituted successor record must survive dropping the original Listener");
        assert_eq!(
            surviving_bytes, substituted_bytes,
            "Drop must compare-and-delete, never blindly unlink -- a hand-substituted successor \
             record must be untouched (Fix 1, mirroring Task 12 test 5)"
        );
    }

    // -- Round 3 packet, defect 1: the second-client regression, end to end ----------------
    //
    // Before this fix: `Listener::run` still drove `server::transport::serve` synchronously,
    // once per admission, so a second admitted connection just sat in `admitted_rx`, served by
    // nothing, until the first `serve` call returned. Measured: client 2's WebSocket upgrade
    // succeeded (a real `101`), then three seconds of silence, then -- once client 1 left --
    // `-32600 "initialize" was already completed on this connection`, forever. This section
    // proves the fix with two REAL clients, real TCP sockets, against one real running
    // `Listener`, through the public API only (`client::connect`) -- no direct `Server`/
    // `transport` access, which is exactly what a real browser tab would exercise.

    /// One `ClientMessage`, wrapping `request` with a fresh numeric id -- mirrors
    /// `crates/server/src/transport.rs`'s own test helpers of the same shape, at the wire level
    /// instead of the in-process `Server::handle` level, since this test drives a real socket.
    fn wire_msg(
        id: u64,
        request: hephaestus_protocol::Request,
    ) -> hephaestus_protocol::ClientMessage {
        hephaestus_protocol::ClientMessage {
            jsonrpc: hephaestus_protocol::JsonRpcVersion,
            id: Some(hephaestus_protocol::RequestId::Number(id)),
            request,
        }
    }

    /// Serializes and writes one NDJSON line -- the same wire shape `transport::spawn_connection`'s
    /// reader thread parses on the other end.
    fn wire_send(writer: &mut impl Write, msg: hephaestus_protocol::ClientMessage) {
        let mut line = serde_json::to_string(&msg).expect("ClientMessage always serializes");
        line.push('\n');
        writer
            .write_all(line.as_bytes())
            .expect("write to a live connection must succeed");
    }

    /// Reads exactly one NDJSON line and decodes it as a `ServerMessage` -- a `Response` or a
    /// pushed `stream/event` `Notification`, whichever arrives next.
    fn wire_recv(reader: &mut impl BufRead) -> hephaestus_protocol::ServerMessage {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .expect("read from a live connection must succeed");
        assert!(
            n > 0,
            "connection closed (EOF) before the expected frame arrived -- this is the exact \
             shape of the pre-fix regression: a real client left waiting on a connection that \
             will never answer"
        );
        serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("frame must decode as a ServerMessage: {e}\nline: {line}"))
    }

    /// Reads one `Response` and asserts its `Outcome::Result` is `Response::Initialized`.
    fn expect_initialized(reader: &mut impl BufRead) {
        match wire_recv(reader) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::Initialized { .. },
                ) => {}
                other => panic!("expected Initialized, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }
    }

    /// Reads one `Response`, asserts it is `Response::SessionCreated`, and returns the new
    /// session's id.
    fn expect_session_created(reader: &mut impl BufRead) -> hephaestus_events::SessionId {
        match wire_recv(reader) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::SessionCreated { summary },
                ) => summary.id,
                other => panic!("expected SessionCreated, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }
    }

    /// Reads one `Response` and asserts its `Outcome::Result` is `Response::Subscribed`.
    fn expect_subscribed(reader: &mut impl BufRead) {
        match wire_recv(reader) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::Subscribed { .. },
                ) => {}
                other => panic!("expected Subscribed, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }
    }

    /// Reads one `Response` and asserts its `Outcome::Result` is `Response::Appended`.
    fn expect_appended(reader: &mut impl BufRead) {
        match wire_recv(reader) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(hephaestus_protocol::Response::Appended {
                    ..
                }) => {}
                other => panic!("expected Appended, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }
    }

    /// Reads one frame and asserts it is a pushed `Notification` (a `stream/event`), not a
    /// `Response` -- the fan-out this session's other subscriber(s) receive for an append they
    /// did not themselves send.
    fn expect_stream_event(reader: &mut impl BufRead) {
        match wire_recv(reader) {
            hephaestus_protocol::ServerMessage::Notification(_) => {}
            other => panic!("expected a pushed stream/event Notification, got {other:?}"),
        }
    }

    /// **The proof.** Two real clients, one real running daemon, real TCP sockets, through
    /// `client::connect` only (never `Server`/`transport` directly -- this is exactly what a
    /// real browser tab does). Both handshake, both subscribe, one append reaches BOTH, one
    /// leaves and the other keeps working.
    #[test]
    fn two_real_clients_against_one_daemon_are_both_served_concurrently() {
        let daemon = spawn_daemon();
        let secret = auth::Secret::from_registry_hex(&daemon.secret_hex)
            .expect("the published secret must decode");
        let endpoint = format!("ws://{}", daemon.addr);

        // Client 1 connects and completes its handshake FIRST, so that by the time client 2
        // connects below, `dispatch_loop` is already actively servicing client 1 -- exactly the
        // window the pre-fix code silently dropped a second admission into (a second admitted
        // connection "served by nothing... until this function's current `serve` call
        // returns", per this crate's own pre-fix doc).
        let (mut r1, mut w1) =
            client::connect(&endpoint, &secret).expect("client 1 must connect and upgrade");
        wire_send(
            &mut w1,
            wire_msg(
                1,
                hephaestus_protocol::Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "proof-client-1".to_string(),
                },
            ),
        );
        expect_initialized(&mut r1);

        // Client 2 connects and initializes WHILE client 1 is live and already served. THIS is
        // the core proof: before this fix, `expect_initialized` below would hang (measured: 3s
        // of silence after a real `101`), because nothing was driving `dispatch_loop` for a
        // second connection at all.
        let (mut r2, mut w2) =
            client::connect(&endpoint, &secret).expect("client 2 must connect and upgrade");
        wire_send(
            &mut w2,
            wire_msg(
                1,
                hephaestus_protocol::Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "proof-client-2".to_string(),
                },
            ),
        );
        expect_initialized(&mut r2);

        // Client 1 creates the session both will subscribe to.
        wire_send(
            &mut w1,
            wire_msg(
                2,
                hephaestus_protocol::Request::CreateSession {
                    cwd: "/proof".to_string(),
                    model: "none".to_string(),
                    parent: None,
                    forked_from: None,
                },
            ),
        );
        let session = expect_session_created(&mut r1);

        // Both subscribe. `from_seq: Seq(2)`: `session/create` always appends exactly
        // `SessionStarted` then `Preamble`, so subscribing from here replays no history --
        // matches `crates/server/src/transport.rs`'s own multi-connection tests' convention.
        wire_send(
            &mut w1,
            wire_msg(
                3,
                hephaestus_protocol::Request::Subscribe {
                    session: session.clone(),
                    from_seq: hephaestus_events::Seq(2),
                },
            ),
        );
        expect_subscribed(&mut r1);

        wire_send(
            &mut w2,
            wire_msg(
                2,
                hephaestus_protocol::Request::Subscribe {
                    session: session.clone(),
                    from_seq: hephaestus_events::Seq(2),
                },
            ),
        );
        expect_subscribed(&mut r2);

        // One append, from client 1. Both subscribers must see it stream out. Client 1 (the
        // originator, already subscribed) sees its own `stream/event` BEFORE its `Appended`
        // response (matches `an_append_fans_out_to_every_subscribed_connection_in_connection_id_order`'s
        // own documented ordering); client 2 sees the SAME `stream/event`, fanned out to its
        // own, entirely separate TCP connection.
        wire_send(
            &mut w1,
            wire_msg(
                4,
                hephaestus_protocol::Request::Append {
                    session: session.clone(),
                    events: vec![hephaestus_protocol::EventDraft {
                        at: hephaestus_events::Timestamp(1),
                        body: hephaestus_events::EventBody::Journal(
                            hephaestus_events::JournalEvent::StepStarted {
                                step: hephaestus_events::StepId::new(0, 0),
                            },
                        ),
                    }],
                },
            ),
        );
        expect_stream_event(&mut r1);
        expect_appended(&mut r1);
        expect_stream_event(&mut r2);

        // Client 1 leaves.
        drop(w1);
        drop(r1);

        // Client 2 keeps working: another append -- THIS time from client 2 itself -- is still
        // answered. One connection departing must not stop `dispatch_loop` from serving the
        // rest (round 3 packet, defect 2 -- the same property
        // `one_connection_closing_leaves_the_other_serving` pins at the transport layer; this
        // is its end-to-end, real-socket counterpart through the gateway).
        wire_send(
            &mut w2,
            wire_msg(
                3,
                hephaestus_protocol::Request::Append {
                    session: session.clone(),
                    events: vec![hephaestus_protocol::EventDraft {
                        at: hephaestus_events::Timestamp(2),
                        body: hephaestus_events::EventBody::Journal(
                            hephaestus_events::JournalEvent::StepStarted {
                                step: hephaestus_events::StepId::new(0, 1),
                            },
                        ),
                    }],
                },
            ),
        );
        expect_stream_event(&mut r2);
        expect_appended(&mut r2);
    }

    // -- Round 3A packet, defect 1: the fixture can now exercise a controls-bearing server --

    /// Proves the STRUCTURAL half of the defect 1 fix: a controls-bearing `Server`, admitted
    /// through the exact production `Listener::run` path (real socket, real
    /// `client::connect`), advertises `v1_with_controls` and completes a full turn without
    /// panicking or hanging. It cannot reproduce the exact panic this fix closes —
    /// `ControlInbox::send`'s `self.writer.as_ref().expect(...)`, hit only once a turn actually
    /// asks for approval — because `EchoIngredients`'s own provider never proposes a tool call,
    /// and this crate may not depend on `hephaestus_core` to script one that does
    /// (`scripts/check_boundaries.py`'s crate graph). That reproduction lives in
    /// `crates/server/src/transport.rs`'s own tests instead, which already have both; see
    /// `spawn_daemon_with_controls_and_listener`'s own doc for the full reasoning. What this
    /// test DOES catch: any mistake in wiring the fix itself (wrong writer, wrong connection,
    /// a type error papered over by `let _ =`, attaching before the connection is actually
    /// registered) that would otherwise only surface once a real approval-shaped turn runs.
    #[test]
    fn a_controls_bearing_daemon_admits_a_real_client_and_completes_a_turn_without_panicking() {
        let daemon = spawn_daemon_with_controls_and_listener(|_| {}, |_| {});
        let secret = auth::Secret::from_registry_hex(&daemon.secret_hex)
            .expect("the published secret must decode");
        let endpoint = format!("ws://{}", daemon.addr);
        let (mut r, mut w) =
            client::connect(&endpoint, &secret).expect("client must connect and upgrade");

        wire_send(
            &mut w,
            wire_msg(
                1,
                hephaestus_protocol::Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "defect1-fixture-proof".to_string(),
                },
            ),
        );
        match wire_recv(&mut r) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::Initialized { capabilities, .. },
                ) => {
                    assert_eq!(
                        capabilities,
                        hephaestus_protocol::Capabilities::v1_with_controls(),
                        "a Server::with_controls admitted through Listener::run must still \
                         advertise the controls-bearing capability split over the real socket"
                    );
                }
                other => panic!("expected Initialized, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }

        wire_send(
            &mut w,
            wire_msg(
                2,
                hephaestus_protocol::Request::CreateSession {
                    cwd: "/test".to_string(),
                    model: "echo".to_string(),
                    parent: None,
                    forked_from: None,
                },
            ),
        );
        let session = expect_session_created(&mut r);

        wire_send(
            &mut w,
            wire_msg(
                3,
                hephaestus_protocol::Request::SubmitTurn {
                    session,
                    content: vec![hephaestus_events::ContentBlock::text("hello")],
                    effort: None,
                    checks: None,
                    skills: vec![],
                },
            ),
        );

        // Bounded, not `wire_recv`'s own unbounded `read_line`: if the control-writer wiring
        // this test exercises were ever wrong in a way that wedges dispatch instead of
        // panicking it outright, an unbounded read here would hang this test (and the suite)
        // instead of failing it. Read on a background thread and bound the wait from here.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let frame = wire_recv(&mut r);
                let is_response = matches!(frame, hephaestus_protocol::ServerMessage::Response(_));
                if tx.send(frame).is_err() || is_response {
                    return;
                }
            }
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "turn/submit never answered within 5s on a controls-bearing daemon admitted \
                 through the real Listener::run path"
            );
            match rx.recv_timeout(remaining) {
                Ok(hephaestus_protocol::ServerMessage::Response(resp)) => {
                    assert!(
                        matches!(resp.id, Some(hephaestus_protocol::RequestId::Number(3))),
                        "expected the turn/submit response (id 3), got {resp:?}"
                    );
                    break;
                }
                Ok(_) => continue, // an event notification streamed mid-turn -- keep waiting
                Err(_) => panic!("connection ended before turn/submit ever answered"),
            }
        }
    }

    /// PIN for the daemon-crash fix (commit fb00eab): a `Provider` whose first step proposes a
    /// `bash curl evil.com` call — off `AllowlistPolicy::v1`'s allowlist, so the real policy
    /// `Ask`s about it, the same call shape `crates/server/src/dispatch.rs`'s own
    /// `AskDeniesIngredients` test fixture uses to prove that — then a second step that ends
    /// the turn normally. Neither that fixture nor `crates/server/tests/streaming_e2e.rs`'s
    /// `ScriptedProvider`/`QueueIngredients` are reachable from here: both are
    /// `#[cfg(test)]`-private to their own crate/compilation unit, so this is a fresh
    /// adaptation of that same recipe, built only on the public API `DEV_ALLOWED["gateway"] =
    /// {"core"}` (scripts/check_boundaries.py) now grants this crate's own tests.
    struct ApprovalSeekingProvider {
        steps: std::sync::Mutex<
            std::collections::VecDeque<
                Vec<Result<hephaestus_core::ProviderEvent, hephaestus_core::ProviderError>>,
            >,
        >,
    }

    impl hephaestus_core::Provider for ApprovalSeekingProvider {
        fn name(&self) -> &str {
            "approval-seeking-fixture"
        }

        fn shape(
            &self,
            _ctx: &hephaestus_events::ModelContext,
            _params: &hephaestus_core::RequestParams,
            _blobs: &dyn hephaestus_events::BlobSource,
        ) -> Result<hephaestus_core::ShapedRequest, hephaestus_core::ProviderError> {
            Ok(hephaestus_core::ShapedRequest {
                body: serde_json::json!({}),
                witness: hephaestus_core::PrefixWitness {
                    provider: "approval-seeking-fixture".to_string(),
                    model: "approval-seeking-fixture".to_string(),
                    system_digest: 0,
                    tools_digest: 0,
                    params_digest: 0,
                    message_digests: vec![],
                },
                diagnostics: hephaestus_core::ShapingDiagnostics::default(),
            })
        }

        fn stream<'a>(
            &'a self,
            _request: &hephaestus_core::ShapedRequest,
        ) -> Result<hephaestus_core::ProviderStream<'a>, hephaestus_core::ProviderError> {
            let step = self.steps.lock().unwrap().pop_front().expect(
                "ApprovalSeekingProvider exhausted: the turn took more steps than scripted",
            );
            Ok(Box::new(step.into_iter()))
        }
    }

    /// Identical to `EchoIngredients` in every respect but the provider: real
    /// `hephaestus_core::catalog()`, real `AllowlistPolicy::v1`, real `DenyingApprover` (which
    /// `dispatch_submit_turn` substitutes with the live `ChannelApprover` on a controls-bearing
    /// `Server` — server-crate.md §6.4.5a; see `DenyingApprover`'s own doc). `EchoProvider`
    /// never proposes a tool call, so no test built on `EchoIngredients` can ever reach
    /// `ControlInbox::send`; [`ApprovalSeekingProvider`] does.
    struct ApprovalSeekingIngredients;

    #[allow(clippy::type_complexity)]
    impl hephaestus_server::AgentIngredients for ApprovalSeekingIngredients {
        fn build(
            &self,
            cwd: &std::path::Path,
            _model: &str,
        ) -> Result<
            (
                Vec<Box<dyn hephaestus_core::Provider>>,
                Vec<Box<dyn hephaestus_core::Tool>>,
                Box<dyn hephaestus_core::Policy>,
                Box<dyn hephaestus_core::Approver>,
                hephaestus_core::SessionConfig,
            ),
            String,
        > {
            // Same call shape as `crates/server/src/dispatch.rs`'s `AskDeniesIngredients`
            // (proven there to make `AllowlistPolicy::v1` return `PolicyDecision::Ask`): `curl`
            // is on neither the bare allowlist nor the git/cargo subcommand map.
            let call = hephaestus_events::ToolCallRef {
                id: hephaestus_events::ToolCallId::new("defect1-approval-call"),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": "curl evil.com" }),
            };
            let usage = Some(hephaestus_core::Usage {
                input: 10,
                output: 5,
                cache_read: 0,
                cache_write: 0,
            });
            let cache = hephaestus_core::CacheObservation {
                hit: false,
                unreported: false,
            };
            let steps = vec![
                vec![
                    Ok(hephaestus_core::ProviderEvent::ToolCallParsed { block: 0, call }),
                    Ok(hephaestus_core::ProviderEvent::Finished {
                        stop_reason: hephaestus_events::StopReason::ToolUse,
                        usage,
                        cache,
                    }),
                ],
                vec![
                    Ok(hephaestus_core::ProviderEvent::BlockFinished {
                        block: 0,
                        content: hephaestus_events::ContentBlock::text("done"),
                    }),
                    Ok(hephaestus_core::ProviderEvent::Finished {
                        stop_reason: hephaestus_events::StopReason::EndTurn,
                        usage,
                        cache,
                    }),
                ],
            ];
            Ok((
                vec![Box::new(ApprovalSeekingProvider {
                    steps: std::sync::Mutex::new(steps.into_iter().collect()),
                })],
                hephaestus_core::catalog(),
                Box::new(hephaestus_core::AllowlistPolicy::v1()),
                Box::new(hephaestus_core::DenyingApprover),
                hephaestus_core::SessionConfig {
                    cwd: cwd.to_path_buf(),
                    params: hephaestus_core::RequestParams {
                        model: "approval-seeking-fixture".to_string(),
                        max_output_tokens: 1024,
                        temperature: None,
                        top_p: None,
                        stop_sequences: vec![],
                        reasoning_effort: None,
                    },
                    eviction_dir: cwd.join(".hephaestus-evicted"),
                    drain_mode: hephaestus_events::DrainMode::OneAtATime,
                    context_window: None,
                },
            ))
        }

        fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
            vec![]
        }
    }

    /// INTENDED to pin the defect 1 fix directly. The sibling
    /// `a_controls_bearing_daemon_admits_a_real_client_and_completes_a_turn_without_panicking`
    /// proves the admission path is sound but, built on `EchoIngredients`, cannot reach the
    /// actual panic this fix closes — its provider never proposes a tool call. This test's
    /// `ApprovalSeekingIngredients` does, on a controls-bearing `Server` admitted through the
    /// real `Listener::run` path (not a transport primitive): before this fix, `Listener::run`
    /// never called `Server::attach_control_writer`, so `ControlInbox`'s writer stayed `None`
    /// and the instant the gate tried to push `Notification::ApprovalRequest`,
    /// `ControlInbox::send`'s `self.writer.as_ref().expect(...)` panicked the ONE thread ever
    /// allowed to touch `server` (Global Constraint 1) — taking the daemon and every connected
    /// client down with it, on a plain `turn/submit` (commit fb00eab).
    ///
    /// **`#[ignore]`d: it currently fails identically whether the fix line is present or
    /// commented out, so it does not pin anything yet.** Mutation-tested both ways
    /// (`cargo nextest run -p hephaestus-gateway -p hephaestus-server`): 562 tests run, 561
    /// passed, THIS test failed — same panic, same line, same message — with
    /// `server.attach_control_writer(writer)` restored AND with it commented out. Root cause is
    /// a SEPARATE, pre-existing race in `Listener::run`'s admission relay, not this test or the
    /// fix it targets:
    ///
    /// `run`'s relay thread (the closure spawned around `while let Ok(conn) = admitted_rx.recv()`
    /// above) sends a "probe" signal on `admitted_signal_tx` BEFORE calling `spawn_connection`
    /// for the new connection, specifically so `run`'s own loop can detect "am I still here" —
    /// see that signal's own doc a few hundred lines up. `run`'s thread, woken by that probe,
    /// drains `attach_writer_rx` (empty — `spawn_connection` and the `attach_writer_tx.send`
    /// after it haven't run yet) and calls `transport::dispatch_loop`. Empirically on this
    /// machine, by the time `dispatch_loop` makes its own first idle check
    /// (`connections_idle() && pending == 0`), the relay thread — still running, uninterrupted,
    /// on the connection admission it was already mid-way through — has *already* incremented
    /// `pending` inside `spawn_connection`, so the check does NOT see "nothing to do yet" and
    /// `dispatch_loop` does not return early to let the run loop drain the SECOND signal (the
    /// one sent after the real writer is queued). Instead it commits to servicing that
    /// connection — and, because `Server`'s inbound channel is shared across every connection,
    /// every connection admitted afterward too — for as long as any connection stays open,
    /// which for a real client is indefinitely. The writer is then never attached, for that
    /// connection's entire life, regardless of whether the fix line exists.
    ///
    /// Confirmed with a temporary `eprintln!` at the attach site (reverted, not part of this
    /// commit): the run loop's `Ok(())` arm fires exactly ONCE per test run and reports
    /// `attached 0 writer(s)` — for THIS test, and, instrumented the same way, for the sibling
    /// `EchoIngredients` test too. The sibling only passes because `EchoProvider` never asks for
    /// approval, so it never calls `ControlInbox::send` and never observes the writer was
    /// missing. Client-side timing does not help: a 200ms sleep after `client::connect` before
    /// sending anything made no difference (the race is decided server-side, in the same
    /// instant `run`'s thread wakes on the probe signal — measured nanoseconds apart from the
    /// test client's own connect returning), and no black-box, wire-protocol-only technique
    /// available to a test in this file can force `dispatch_loop`'s first idle check to run
    /// before `spawn_connection`'s `pending` increment on the relay thread — that ordering is
    /// decided entirely by OS thread scheduling this crate does not control.
    ///
    /// This is a second, independent gap behind the SAME symptom `Server::attach_control_writer`
    /// was added to close, and it means that fix is not actually effective yet for a client that
    /// submits an approval-needing turn soon after connecting — which is normal, not adversarial,
    /// client behavior. That relay race is FIXED (2026-08-28): the relay's liveness probe travels on its own
    /// channel now, so it can no longer wake `run` while `attach_writer_rx` is still empty. This
    /// test is the pin for both halves — it fails if `attach_control_writer` is not called, and
    /// it failed identically before the probe was split out, which is how the race was found.
    #[test]
    fn a_controls_bearing_daemon_delivers_an_approval_request_for_a_real_tool_call() {
        let daemon = spawn_daemon_with_server(
            |_| {},
            |_| {},
            |store| {
                Server::with_ingredients(
                    store,
                    Box::new(ApprovalSeekingIngredients),
                    Box::new(hephaestus_server::CoreSystemClock),
                )
            },
        );
        let secret = auth::Secret::from_registry_hex(&daemon.secret_hex)
            .expect("the published secret must decode");
        let endpoint = format!("ws://{}", daemon.addr);
        let (mut r, mut w) =
            client::connect(&endpoint, &secret).expect("client must connect and upgrade");

        wire_send(
            &mut w,
            wire_msg(
                1,
                hephaestus_protocol::Request::Initialize {
                    protocol_version: PROTOCOL_VERSION,
                    client: "defect1-approval-proof".to_string(),
                },
            ),
        );
        match wire_recv(&mut r) {
            hephaestus_protocol::ServerMessage::Response(resp) => match resp.outcome {
                hephaestus_protocol::Outcome::Result(
                    hephaestus_protocol::Response::Initialized { .. },
                ) => {}
                other => panic!("expected Initialized, got {other:?}"),
            },
            other => panic!("expected a Response, got {other:?}"),
        }

        wire_send(
            &mut w,
            wire_msg(
                2,
                hephaestus_protocol::Request::CreateSession {
                    // Unlike the sibling fixture-proof test's `EchoIngredients` (which never
                    // proposes a tool call and so never resolves `cwd` as a sandbox writable
                    // root), this session's scripted `bash` call DOES reach that resolution --
                    // it must be a real, already-created directory, not the placeholder
                    // `"/test"` the sibling test gets away with.
                    cwd: daemon.cwd.to_string_lossy().into_owned(),
                    model: "echo".to_string(),
                    parent: None,
                    forked_from: None,
                },
            ),
        );
        let session = expect_session_created(&mut r);

        // Subscribe BEFORE submitting. Protocol plan Task 6 made `approval/request` a broadcast
        // to `Subscriptions::subscribers(&session)` (Ruling A4) rather than a send to the single
        // attached writer, with deliberately NO implicit self-subscribe — so a client that
        // submits a turn without subscribing is never told about the approval its own turn is
        // blocked on, and that turn stalls until the approval times out. Every real client
        // (REPL, TUI, the web client) subscribes first; this test did not, which is why it began
        // failing the moment Task 6 landed rather than because of anything in the gateway.
        wire_send(
            &mut w,
            wire_msg(
                90,
                hephaestus_protocol::Request::Subscribe {
                    session: session.clone(),
                    from_seq: hephaestus_events::Seq(0),
                },
            ),
        );
        expect_subscribed(&mut r);

        wire_send(
            &mut w,
            wire_msg(
                3,
                hephaestus_protocol::Request::SubmitTurn {
                    session: session.clone(),
                    content: vec![hephaestus_events::ContentBlock::text("please run curl")],
                    effort: None,
                    checks: None,
                    skills: vec![],
                },
            ),
        );

        // Bounded, not `wire_recv`'s own unbounded `read_line` (same reasoning as the sibling
        // fixture-proof test): against the pre-fix code this does not hang, it panics the
        // dispatch thread, which this reader would otherwise only see as a closed connection.
        // Forward every frame and never self-terminate on the first `Response`: this test waits
        // through TWO responses (the id-4 `ApprovalResponse` ack, then the id-3 `turn/submit`
        // ack) plus whatever notifications stream in between.
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            loop {
                let frame = wire_recv(&mut r);
                if tx.send(frame).is_err() {
                    return;
                }
            }
        });

        // concurrent-turns-plan.md Task 4 (the selector flip): `turn/submit`'s own response
        // (id 3) now answers at ACCEPTANCE (concurrent-turns.md §4.3, shipped by Task 3,
        // reachable here for the first time now that a real daemon's `serve` call threads) —
        // it arrives BEFORE the turn has even started running, let alone reached the point of
        // asking for approval, so it is expected FIRST now rather than treated as the
        // "answered too early" defect this test originally existed to catch. Recorded, not
        // panicked on, and the loop keeps waiting for the `approval/request` notification.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut turn_submitted_seen = false;
        let approval = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "no approval/request notification arrived within 5s on a controls-bearing \
                 daemon admitted through the real Listener::run path -- if this fires with \
                 `server.attach_control_writer` restored, the wiring itself is broken, not \
                 merely unpinned"
            );
            match rx.recv_timeout(remaining) {
                Ok(hephaestus_protocol::ServerMessage::Notification(note)) => {
                    match note.notification {
                        hephaestus_protocol::Notification::ApprovalRequest {
                            approval,
                            session: approval_session,
                            ..
                        } => {
                            assert_eq!(
                                approval_session, session,
                                "the approval notification named the wrong session"
                            );
                            break approval;
                        }
                        _ => continue, // e.g. a stream/event notification -- keep waiting
                    }
                }
                Ok(hephaestus_protocol::ServerMessage::Response(resp)) => {
                    assert!(
                        matches!(resp.id, Some(hephaestus_protocol::RequestId::Number(3))),
                        "expected turn/submit's own acceptance-time response (id 3), got \
                         {resp:?}"
                    );
                    assert!(!turn_submitted_seen, "turn/submit answered twice: {resp:?}");
                    turn_submitted_seen = true;
                }
                Err(_) => panic!(
                    "connection ended before an approval/request notification ever arrived -- \
                     exactly the symptom of the unpinned defect: the dispatch thread panics \
                     inside ControlInbox::send instead of delivering the notification"
                ),
            }
        };
        assert!(
            turn_submitted_seen,
            "turn/submit's own acceptance-time response (id 3) must have arrived before the \
             approval/request notification — the turn cannot reach an Ask before it was even \
             accepted"
        );

        // Deny, not allow: `hephaestus_core::catalog()` is the REAL tool catalog, so an
        // `AllowOnce` here would actually execute `curl evil.com` via a real subprocess. Denying
        // keeps this test hermetic while still exercising the exact wire round trip the fix
        // makes possible.
        wire_send(
            &mut w,
            wire_msg(
                4,
                hephaestus_protocol::Request::ApprovalResponse {
                    approval,
                    decision: hephaestus_events::ApprovalDecision::Deny,
                },
            ),
        );

        // concurrent-turns-plan.md Task 4: `turn/submit`'s own response (id 3) already arrived
        // in the loop above, at acceptance — what is still owed is `approval/respond`'s own ack
        // (id 4, `Response::ApprovalRecorded`, sent by `route`'s `Request::ApprovalResponse`
        // arm the instant it routes the matched decision to the turn's own channel).
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "approval/respond (id 4) never answered within 5s after the approval was denied"
            );
            match rx.recv_timeout(remaining) {
                Ok(hephaestus_protocol::ServerMessage::Response(resp)) => {
                    if matches!(resp.id, Some(hephaestus_protocol::RequestId::Number(4))) {
                        break;
                    }
                    // else: an unexpected duplicate -- keep waiting for id 4.
                }
                Ok(_) => continue,
                Err(_) => panic!("connection ended before approval/respond ever answered"),
            }
        }
    }
}
