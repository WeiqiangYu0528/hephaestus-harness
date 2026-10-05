#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Entrypoint: argv → `repl` | `tui` | `serve` | `gui` | `configure` | `--help`
//! (docs/design/cli-crate.md §2, §6; tui-crate.md §7; gateway-crate.md §8.2).
//!
//! The whole topology in one place: opens the `SessionStore`, wires two `std::io::pipe()`
//! pairs, spawns the server thread, and hands the client ends to `hephaestus_cli::repl` (a
//! `Connection`) or `hephaestus_tui::run` (the ratatui client — same store, same pipes, same
//! server thread; tui-crate.md §7). This is the ONLY file in the crate that touches
//! `std::io::stdin`/`stdout` or calls `std::thread::spawn` (Global Constraint 7, 10) — every
//! other module lives in `lib.rs` and is generic over `BufRead`/`Write` — and it never names
//! a ratatui type beyond the `hephaestus_tui::run` call itself (tui-crate.md §7).
//!
//! `serve --listen ws://IP:PORT` (gateway-crate.md §8.1, plan Task 14) adds a second `serve`
//! topology alongside the pipe-based ones above: `hephaestus_gateway::Listener::bind`/`run` own
//! the socket and the accept/dispatch threads themselves, so this file's job for that path is
//! narrower — assemble a `GatewayConfig` from argv plus the environment (there is no
//! `--state-dir` flag, so `$HEPH_STATE_DIR`/`$HOME` are read directly), print spec §6.5 step
//! 6's one ready line, and hand the bound `Listener` a `Server` built the same way every other
//! subcommand builds one (`server_for`). `--listen stdio://` (the default) is untouched:
//! `run_serve_stdio` is byte-identical to this file's `serve` handling before this task.
//!
//! `gui` (gateway-crate.md §8.2, §6.5, plan Task 15) is a THIRD `serve`-adjacent topology, and
//! the odd one out: it never builds a `Server` or opens a store itself. It runs spec §6.5's
//! client-side discover-or-start loop (`discover_or_start`, below) — attach to whatever daemon
//! already answers for this project directory, deleting a stale entry first if needed, or
//! `spawn_daemon` a fresh one — then prints the browser URL (spec §5.6: the secret rides a URL
//! **fragment**, never the path or query) and exits. It shares `spawn_daemon`/`SpawnError`
//! with the bare-`hephaestus` attach path below (spec §8.3, plan Task 18), which is why those
//! were already built, `#[allow(dead_code)]`, by Task 14 — `gui` was their first caller, `run_attach`
//! is their second.
//!
//! Bare `hephaestus` (spec §8.3, gui.md §8 item 6, plan Task 18) is `run_attach`: the SAME
//! discover-or-start loop as `gui`, but instead of printing a browser URL it hands
//! `gateway::client::connect`'s socket straight to `hephaestus_tui::run` — the TUI becomes a
//! daemon client and never learns it is talking over a socket rather than the two
//! `std::io::pipe()` pairs `run_tui` still wires up verbatim. `--no-daemon` is the escape
//! hatch back to `run_tui`'s in-process topology (gui.md §3.5's named fallback), unchanged by
//! this task.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use hephaestus_cli::command;
use hephaestus_cli::config;
use hephaestus_cli::configure;
use hephaestus_cli::connection::Connection;
use hephaestus_cli::proxy::{DaemonProxy, ProxyEnv};
use hephaestus_cli::repl;
use hephaestus_cli::session::{ReplState, SystemClock as ReplClock};
use hephaestus_cli::state::{self, DbChoice};
use hephaestus_events::PermissionMode;
use hephaestus_gateway::assets;
use hephaestus_gateway::auth::Secret;
use hephaestus_gateway::client;
use hephaestus_gateway::listen::{Endpoint, ListenError};
use hephaestus_gateway::registry::{self, DaemonRecord, Discovery, RegistryError};
use hephaestus_gateway::{GatewayConfig, GatewayError, Listener};
use hephaestus_server::SystemClock as StoreClock;
use hephaestus_server::{
    AgentConfig, CoreSystemClock, LiveIngredients, RediscoveringNoProviders, Server, SessionStore,
    serve, serve_stdio,
};

/// Where `--listen` points when the flag is omitted (gateway-crate.md §8.1): unchanged wire
/// behavior, NDJSON on stdin/stdout.
const DEFAULT_LISTEN: &str = "stdio://";

/// What argv asked this binary to do — split out of `main` so the dispatch RULES are
/// testable without a terminal, a store, or a server thread (the flag scans below were
/// already testable; the verb decision was not).
#[derive(Clone, PartialEq, Eq, Debug)]
enum Invocation {
    /// The default: the ratatui coding agent.
    Tui,
    /// `repl` — the line-based protocol REPL.
    Repl,
    /// `serve` — the server on stdin/stdout.
    Serve,
    /// `gui` — discover or start a daemon for this project, print its browser URL, exit
    /// (gateway-crate.md §8.2). The opposite of `Serve`: `serve` *is* the daemon; `gui` *finds
    /// or starts* one and then exits.
    Gui,
    /// `configure` — save, report or remove a provider's API key (`configure web-search`,
    /// docs/design/websearch.md, brief S4). Starts no server and no daemon and opens no project: it
    /// only reads and writes `<state dir>/credentials.json`.
    Configure,
    /// `--help` / `-h`.
    Help,
    /// A first argument that is neither a flag nor a known verb.
    Unknown(String),
}

/// THE DEFAULT IS THE TUI (cli-crate.md §6, amended 2026-08-22). Bare `hephaestus`, and
/// `hephaestus --continue`/`--db …`/`--config …` with no verb, run the ratatui client — the
/// interactive client IS the product, and every peer harness launches straight into it
/// rather than making the user name it (`claude`, `codex`; reports/claude-code.md §7,
/// reports/codex.md §7). `tui` survives as an explicit alias so existing invocations and
/// documentation keep working.
///
/// A first argument that is neither a flag nor a known verb stays an ERROR rather than
/// falling through to the default: a typo'd `hephaestus serv` must not silently open a UI
/// and leave the user wondering why their server never started. Same reasoning covers `gui`'s
/// own typos (`guii`, `giu`): they fall to `Unknown`, not `Tui` and not `Gui`.
fn parse_invocation(args: &[String]) -> Invocation {
    match args.first().map(String::as_str) {
        None => Invocation::Tui,
        Some("tui") => Invocation::Tui,
        Some("repl") => Invocation::Repl,
        Some("serve") => Invocation::Serve,
        Some("gui") => Invocation::Gui,
        Some("configure") => Invocation::Configure,
        Some("--help") | Some("-h") => Invocation::Help,
        Some(flag) if flag.starts_with('-') => Invocation::Tui,
        Some(other) => Invocation::Unknown(other.to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The flag scans read the WHOLE argv, verb included: they match on `--db`/`--config`
    // literally, so a leading verb is inert to them and there is no slice offset to get
    // wrong at each call site.
    match parse_invocation(&args) {
        // spec §8.3, plan Task 18: the default is now discover-or-start-then-attach;
        // `--no-daemon` is the named escape hatch back to today's in-process pipes, verbatim.
        Invocation::Tui if no_daemon_flag(&args) => {
            // auto-mode-plan.md Task 13: validated once here — this branch builds its own
            // `Server` directly (no daemon, no `spawn_daemon` argv to forward it through).
            let permission_mode = match permission_mode_flag(&args) {
                Ok(mode) => mode,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            run_tui(
                db_flag(&args),
                config_path(&args),
                mcp_config_path(&args),
                continue_flag(&args),
                permission_mode,
            )
        }
        Invocation::Tui => run_attach(&args),
        Invocation::Repl => {
            let permission_mode = match permission_mode_flag(&args) {
                Ok(mode) => mode,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            run_repl(
                db_flag(&args),
                config_path(&args),
                mcp_config_path(&args),
                permission_mode,
            )
        }
        Invocation::Serve => run_serve(&args),
        Invocation::Gui => run_gui(&args),
        // Everything after the verb: `configure`'s own parser reads a topic and flags, and no
        // flag scan above applies to it.
        Invocation::Configure => run_configure(&args[1..]),
        Invocation::Help => {
            print_help();
            ExitCode::SUCCESS
        }
        Invocation::Unknown(other) => {
            eprintln!("unknown subcommand {other:?} (try `hephaestus --help`)");
            ExitCode::FAILURE
        }
    }
}

/// Reads `--db PATH` out of `args`: `Some(path)` when the flag is present with a value, `None`
/// otherwise. **There is no default here** (state-dir.md §5): the default database depends on the
/// state directory and the canonical cwd, neither of which a bare argv scan has, so it is built in
/// one place — [`state::resolve_db`] — and `None` here means only "the user did not name one". No
/// other flags exist, so a bare linear scan is the whole parser — the same "no `clap`" reasoning
/// as `command::parse` (Global Constraint 6).
fn db_flag(args: &[String]) -> Option<PathBuf> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--db"
            && let Some(path) = rest.next()
        {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// Whether `--continue` was passed (tui only — tui-crate.md §5 (v2)): resume the most
/// recent open session whose cwd matches, instead of creating a fresh one. Same bare-scan
/// reasoning as [`db_flag`].
fn continue_flag(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--continue")
}

/// Reads `--config PATH` out of `args` — [`db_flag`]'s twin: `None` here means "let
/// `config::load` fall back to its own default (`./hephaestus.toml`)", not "no config at all"
/// (provider-wiring plan Task 4).
fn config_path(args: &[String]) -> Option<PathBuf> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--config"
            && let Some(path) = rest.next()
        {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// Reads `--mcp-config PATH` out of `args` — `config_path`'s own twin, copied bare-argv-scan
/// shape and all (mcp-plan.md Task 12, mcp.md §4.2's third and highest-precedence scope). Same
/// "`None` means let the loader fall back to its own defaults" meaning as `config_path`'s own
/// doc: here, "fall back" means "the user (`$HEPH_STATE_DIR/mcp.json`) and project
/// (`./.mcp.json`) scopes only, no flag scope at all" — never "no MCP config anywhere", which is
/// a fact about the FILESYSTEM (`config::load_mcp`'s job), not about this flag.
fn mcp_config_path(args: &[String]) -> Option<PathBuf> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--mcp-config"
            && let Some(path) = rest.next()
        {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// Reads `--listen ENDPOINT` out of `args` (gateway-crate.md §8.1). Raw and unvalidated — same
/// bare-scan shape as `config_path` — because unlike `--db`, an absent value here does not by
/// itself mean "no override, discover a default elsewhere": [`parse_listen`] is what applies
/// spec §8.1's actual default (`stdio://`) and validates the grammar, keeping this function as
/// parser-free as every other scan in this file (cli-crate.md §4, gateway-crate.md §8.4 — the
/// no-`clap` ruling is about grammar, not flag count).
fn listen_value(args: &[String]) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--listen"
            && let Some(value) = rest.next()
        {
            return Some(value.clone());
        }
    }
    None
}

/// Reads `--assets DIR` out of `args` (spec §7.5): `None` serves the embedded `web/dist`
/// table; `Some(dir)` serves a live directory instead, so a Vite rebuild is visible without a
/// `cargo build`. Same shape as `config_path` — no validation that `dir` exists; that is
/// `assets.rs`'s own `503`/`404` routing, not this file's.
fn assets_dir(args: &[String]) -> Option<PathBuf> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--assets"
            && let Some(path) = rest.next()
        {
            return Some(PathBuf::from(path));
        }
    }
    None
}

/// Reads `--dev-origin URL` out of `args` (spec §7.5): the single extra `Origin` the fence
/// admits, for a Vite dev server running on its own port. Same shape as `config_path`.
fn dev_origin(args: &[String]) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--dev-origin"
            && let Some(value) = rest.next()
        {
            return Some(value.clone());
        }
    }
    None
}

/// Reads `--idle-shutdown off|SECONDS` out of `args` (spec §6.6), raw and unvalidated — same
/// shape as `config_path`. [`resolve_idle_shutdown`] is what interprets `off` vs. a number and
/// applies the default when the flag is absent, for the same "scan, don't parse" reason
/// `listen_value`/[`parse_listen`] split the two jobs.
fn idle_shutdown_value(args: &[String]) -> Option<String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--idle-shutdown"
            && let Some(value) = rest.next()
        {
            return Some(value.clone());
        }
    }
    None
}

/// Whether `--no-open` was passed (`gui` only, spec §8.2): print the browser URL without
/// handing it to the platform opener. A boolean flag, same shape as `continue_flag` — not a
/// `--flag VALUE` pair, so there is no `_value`/interpret split the way `--listen`/
/// `--idle-shutdown` have one.
fn no_open_flag(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--no-open")
}

/// Whether `--no-daemon` was passed (bare `hephaestus` only, gateway-crate.md §8.3): keep
/// today's in-process pipe topology (`run_tui`) verbatim instead of discovering-or-starting a
/// per-project daemon and attaching to it — gui.md §3.5's named fallback, and the escape hatch
/// if the daemon path misbehaves. Same shape as `no_open_flag`/`continue_flag`.
fn no_daemon_flag(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--no-daemon")
}

/// Reads and validates `--permission-mode <ask|plan|auto>` out of `args` (auto-mode-plan.md
/// Task 13, spec §8.5) — the one other exception, alongside `parse_listen`, to this file's
/// "scan, don't parse" split: unlike `--db`/`--config`, a malformed value must be refused as a
/// usage error (`main-crate.md`'s own precedent, `--idle-shutdown`'s `resolve_idle_shutdown`)
/// rather than silently accepted as a literal string nothing reads. `Ok(None)` when the flag is
/// absent — "no override from the flag," resolved against `[permission] default_mode` and the
/// built-in `Ask` one layer in (`server_for`'s own doc), never "the flag wants `Ask`."
///
/// **Review fix (Task 9c): two more inputs now refuse instead of silently answering `Ok(None)`.**
/// `--permission-mode=auto` (the `=value` form) used to compare unequal to the bare
/// `"--permission-mode"` literal and fall straight through the loop, exactly as if the flag had
/// never been passed — Auto silently never took effect. A trailing `--permission-mode` with
/// nothing after it failed the `let Some(value) = rest.next()` guard the same way, for the same
/// silent-`None` reason. Both are usage errors now, consistent with this function's own doc
/// ("a malformed value must be refused... rather than silently accepted"): an absent value is
/// no less malformed than an unrecognized one.
fn permission_mode_flag(args: &[String]) -> Result<Option<PermissionMode>, String> {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let value = if let Some(inline) = arg.strip_prefix("--permission-mode=") {
            inline
        } else if arg == "--permission-mode" {
            match rest.next() {
                Some(value) => value.as_str(),
                None => {
                    return Err(
                        "--permission-mode: expected a value (`ask`, `plan`, or `auto`), \
                         found none"
                            .to_string(),
                    );
                }
            }
        } else {
            continue;
        };
        return match value {
            "ask" => Ok(Some(PermissionMode::Ask)),
            "plan" => Ok(Some(PermissionMode::Plan)),
            "auto" => Ok(Some(PermissionMode::Auto)),
            other => Err(format!(
                "--permission-mode {other:?}: expected `ask`, `plan`, or `auto`"
            )),
        };
    }
    Ok(None)
}

/// `PermissionMode`'s own `--permission-mode`/`hephaestus.toml` spelling — the exact inverse of
/// [`permission_mode_flag`]'s match arms, kept as one function so a forwarded child argv
/// ([`spawn_daemon_argv`]) and the attach-time warning ([`permission_mode_ignored_warning`])
/// cannot drift from what the flag itself accepts (`ready_line`/`READY_LINE_PREFIX`'s own
/// reason for being one function, not two independent string literals).
fn permission_mode_str(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::Ask => "ask",
        PermissionMode::Plan => "plan",
        PermissionMode::Auto => "auto",
    }
}

/// Task 13's own instance of the gap [`mcp_config_ignored_warning`] names (gateway-crate.md
/// §16 Q12, widened by auto-mode-plan.md Task 13, spec §8.5): attaching to an already-running
/// daemon means a freshly-passed `--permission-mode` never reaches it — `DaemonRecord` carries
/// no permission mode any more than it carries a config path. Not fixed here (a recorded gap,
/// not a defect this task owns); printed so the flag having no effect is not silently confusing.
/// Same pure-message-builder split as `mcp_config_ignored_warning`, for the same reason.
///
/// **This function fires only when a `--permission-mode` flag was actually passed on THIS
/// invocation (Task 9c review, item (a)).** The wider case — attaching with NO flag at all to a
/// daemon that itself started in Auto (via a PRIOR invocation's `[permission] default_mode`,
/// gone by the time this process runs), so the human sees no notice at all — was investigated
/// for this fix and is left unfixed, on the same "recorded gap" terms this doc already states
/// for the flag case: `DaemonRecord` (`crates/gateway/src/registry.rs`) carries no permission
/// mode field, `run_gui`/`run_attach` (this file) connect the raw socket and hand it straight to
/// `hephaestus_tui::run` with no `session/create`/`session/resume` round trip of their own to
/// read a mode off, and `SessionSummary.mode` (the one wire field that WOULD answer this) is
/// only visible after that round trip, which lives inside `crates/tui`, not here. Answering "is
/// the effective mode Auto" cheaply, before attaching, needs either a `DaemonRecord` field (a
/// `gateway` change) or a new pre-attach query (a `protocol` change) — both out of this fix's
/// scope (`crates/core/src/policy.rs` and `crates/cli/src/{main,config}.rs` only), so this is
/// named rather than silently left for the next reader to rediscover.
fn permission_mode_ignored_warning(permission_mode_flag: Option<PermissionMode>) -> Option<String> {
    let mode = permission_mode_flag?;
    Some(format!(
        "hephaestus: attaching to an already-running daemon — --permission-mode {} was NOT \
         applied (the daemon serves whatever mode it started with; gateway-crate.md §16 Q12, \
         widened by auto-mode-plan.md Task 13); kill the daemon and run `hephaestus` again to \
         start a fresh one in this mode",
        permission_mode_str(mode)
    ))
}

/// Flag beats config beats the built-in `Ask` (auto-mode-plan.md Task 13, spec §8.5) — the
/// `--permission-mode`/`[permission] default_mode`/built-in precedence, split out of
/// `server_for` as its own pure function so it is testable without a `SessionStore` or a real
/// `AgentConfig` fixture. `None` here (no `--permission-mode`) falls through to whatever
/// `[permission] default_mode` `cfg` named; `None` from BOTH means `Server::set_default_mode`
/// is simply never called, leaving `Server`'s own construction-time `Ask` in place, exactly as
/// before this field existed.
fn resolve_default_mode(
    flag: Option<PermissionMode>,
    cfg: Option<&AgentConfig>,
) -> Option<PermissionMode> {
    flag.or_else(|| cfg.and_then(|c| c.permission.default_mode))
}

/// Whether a project config file — never a `--permission-mode` flag — is the reason this run
/// resolves to Auto (Task 9b review fix, auto-mode.md §4.2): `true` only when NO flag was
/// passed AND the loaded config names `default_mode = "auto"`. Split out of
/// [`resolve_default_mode`]'s own precedence as a predicate, pure and separately testable, so
/// [`load_config`]'s startup notice can be pinned without a real `--config` file or a `Server`.
/// A flag short-circuits to `false` even when the file ALSO names Auto — crediting the file for
/// a decision the flag actually made would be a new, opposite silence bug.
fn config_names_auto_mode(cfg: Option<&AgentConfig>, flag: Option<PermissionMode>) -> bool {
    flag.is_none() && cfg.is_some_and(|c| c.permission.default_mode == Some(PermissionMode::Auto))
}

/// The Task 9b startup line itself, naming `config_path_display` so a human sees WHERE Auto
/// came from rather than just THAT it did — the same complaint auto-mode.md §4.2's own review
/// raised about the mid-session refusal, one layer earlier: silent is silent whether it is a
/// refusal or an acceptance.
fn auto_mode_from_config_notice(config_path_display: &str) -> String {
    format!(
        "hephaestus: starting in Auto mode — {config_path_display}'s [permission] \
         default_mode = \"auto\""
    )
}

/// The auto-mode-plan.md Task 13 startup refusal (spec §8.5) — a **pure** sibling of
/// `hephaestus_server::dispatch_set_mode`'s own mid-session refusal (Task 8): entering Auto on
/// a host whose sandbox does not enforce is refused with the SAME wording
/// (`hephaestus_server::auto_mode_refusal`, `server`'s own `pub use dispatch::*` re-export), so
/// the daemon's mid-session refusal and this startup refusal can never drift apart. No silent
/// downgrade to `Ask` (spec §8.5) — `main`/`server_for` print this and exit non-zero rather than
/// starting an unconfined "Auto" that would silently drop the "unasked but contained" contract.
///
/// `unavailable` is [`hephaestus_server::auto_mode_unavailable_reason`]'s own `Some(..)`
/// payload, passed in rather than read here (the injection point this task's own tests use) —
/// the function that actually probes the real host stays the caller's job, keeping this one
/// pure and free of the `confine`-on-an-empty-argv call `auto_mode_unavailable_reason` itself
/// makes.
fn check_start_mode(
    requested: Option<PermissionMode>,
    unavailable: Option<String>,
) -> Result<(), String> {
    if requested == Some(PermissionMode::Auto)
        && let Some(label) = unavailable
    {
        return Err(hephaestus_server::auto_mode_refusal(&label));
    }
    Ok(())
}

/// Resolves `--listen`'s value against spec §8.1's grammar, applying the default (`stdio://`)
/// when the flag is absent — the one exception to this file's "scan, don't parse" shape
/// (gateway-crate.md §8.4): unlike `--db`/`--config`, a malformed `--listen` value must be
/// refused with spec §8.1's own error text (this task's test 3), not silently accepted as a
/// literal string the way an arbitrary `--db PATH` is.
fn parse_listen(args: &[String]) -> Result<Endpoint, ListenError> {
    let value = listen_value(args);
    hephaestus_gateway::listen::parse(value.as_deref().unwrap_or(DEFAULT_LISTEN))
}

/// Interprets [`idle_shutdown_value`]'s raw string against `GatewayConfig::idle_shutdown`'s own
/// contract (see that field's doc in `hephaestus_gateway`): `None` disables idle shutdown,
/// `Some(d)` overrides `hephaestus_gateway::config::IDLE_SHUTDOWN`. An absent flag means
/// "no override, use the default" — resolved HERE as `Some(config::IDLE_SHUTDOWN)`, because
/// `GatewayConfig` itself holds no built-in default (it is "assembled by cli from parsed
/// argv"); `off` resolves to `None` (disabled); anything else is parsed as a whole number of
/// seconds.
fn resolve_idle_shutdown(raw: Option<&str>) -> Result<Option<Duration>, String> {
    match raw {
        None => Ok(Some(hephaestus_gateway::config::IDLE_SHUTDOWN)),
        Some("off") => Ok(None),
        Some(value) => value
            .parse::<u64>()
            .map(|secs| Some(Duration::from_secs(secs)))
            .map_err(|_| {
                format!("--idle-shutdown {value:?}: expected `off` or a whole number of seconds")
            }),
    }
}

/// The canonicalized project directory (spec §6.1, §8.1) — the registry key. Same
/// `std::fs::canonicalize` convention `repl.rs`'s `new` command already applies to a session's
/// cwd, applied here to the process's own current directory rather than a user-supplied one.
fn canonical_cwd() -> Result<PathBuf, String> {
    let cwd =
        std::env::current_dir().map_err(|e| format!("resolving the current directory: {e}"))?;
    cwd.canonicalize()
        .map_err(|e| format!("canonicalizing {}: {e}", cwd.display()))
}

/// Makes `path` absolute relative to `cwd`, without requiring it to exist — unlike
/// `canonicalize`, which does, and `--db`'s target may not exist yet on a fresh daemon's first
/// start. `GatewayConfig::db`'s own doc requires an absolute path; this is the minimal
/// transformation that provides one without resolving symlinks in a file that might not be
/// there.
///
/// The join alone is not enough (S1, adversarial review 2026-08-24): the default `--db` was the
/// literal `"./hephaestus.db"`, so with no `--db` at all the un-normalized join produced
/// `<cwd>/./hephaestus.db` — a string a later caller who canonicalizes (or simply joins
/// without the redundant `.`) never reproduces byte-for-byte, and `registry::discover`
/// compares `record.db` to the caller's own string with `!=`
/// (`crates/gateway/src/registry.rs:746`), never path-equivalence. The mismatch classifies as
/// `Foreign`, which spec §8.3's failure table and §6.5's client loop both refuse to delete —
/// so the daemon this file starts by DEFAULT was permanently unattachable by anything that
/// resolved the same `--db` the ordinary way. [`normalize_lexically`] fixes this without
/// touching the filesystem: `Path::canonicalize` needs the target to exist, which a
/// not-yet-created database file usually does not.
///
/// That literal default is gone (state-dir.md §5): the default database is now an absolute path
/// from [`state::default_db_path`]. The hazard survives for the one value state-dir.md §6's notice
/// tells a user to type, `--db ./hephaestus.db`, and the S1 test now pins that.
fn absolute_path(cwd: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    normalize_lexically(&joined)
}

/// Collapses `.` and `..` path components purely lexically — no filesystem access, so it works
/// on a path that does not exist yet, unlike `Path::canonicalize` (spec §6.1's registry key and
/// `GatewayConfig::db` both need exactly this: a normal form comparable byte-for-byte without
/// requiring the target to exist). `.` components are dropped; `..` pops the preceding
/// `Normal` component when there is one, is a no-op at the root (a root's parent is itself, so
/// `/..` normalizes to `/`, not `/..`), and is otherwise kept literally — reachable only for a
/// genuinely relative input with nothing above it to pop, since every caller here joins onto an
/// absolute `cwd` first, so a `RootDir`/`Prefix` always precedes any `..` this function sees in
/// practice.
fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out: Vec<Component> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir) | Some(Component::Prefix(_)) => {
                    // A root's parent is itself: `/..` normalizes to `/`, not `/..`.
                }
                _ => out.push(component),
            },
            other => out.push(other),
        }
    }
    if out.is_empty() {
        return PathBuf::from(".");
    }
    out.into_iter().collect()
}

/// Reads `$HOME` once — Global Constraint 6 confines env reads to `cli`; `core` and `server`
/// never read env directly. [`resolve_state_dir`] (the daemon state-dir fallback, `$HEPH_STATE_DIR`
/// defaulting to `~/.hephaestus`) and [`server_for`]'s injected `Server`/`LiveIngredients` home
/// directory (memory.md §2.3's global root `~/.config/hephaestus/`, memory-plan Task 4) both
/// read through this one function rather than each carrying its own `std::env::var("HOME")`
/// call — the real read this crate makes has exactly one call site, same discipline as
/// `resolve_state_dir_from`'s own S5 treatment of the value: *set-but-empty* is treated as
/// unset, not a guessed fallback.
fn home_env() -> Option<String> {
    std::env::var("HOME").ok().filter(|h| !h.is_empty())
}

/// Resolves `$HEPH_STATE_DIR` (default `~/.hephaestus`, spec §6.1) — the one piece of
/// `GatewayConfig` this file derives from the environment rather than argv: spec §8.1 names
/// exactly four new flags, and a fifth (`--state-dir`) is not this task's to invent. `$HOME`
/// unset is a hard error rather than a guessed fallback (`/tmp`, `.`) — the registry directory
/// is part of the trust boundary (spec §6.7), so it must be somewhere the user actually
/// controls. Thin wrapper over [`resolve_state_dir_from`], which holds the actual decision as a
/// pure function of two `Option<String>`s: the logic itself is unit-testable without touching
/// process-wide environment state — this file forbids `unsafe_code`, and `std::env::set_var` is
/// `unsafe`, so a test cannot mutate real env vars at all (and doing so would race every other
/// test in this binary that runs in parallel regardless).
fn resolve_state_dir() -> Result<PathBuf, String> {
    resolve_state_dir_from(std::env::var("HEPH_STATE_DIR").ok(), home_env())
}

/// The decision [`resolve_state_dir`] makes, taking its two inputs as plain `Option<String>`
/// rather than reading the environment itself (S5, adversarial review 2026-08-24): a
/// *set-but-empty* `HEPH_STATE_DIR` or `HOME` (`std::env::var` returns `Ok("")` for that, not
/// `Err`) used to sail past the `Ok(_)` match arm and resolve to a cwd-relative path —
/// `./daemons/<key>.json` or `./.hephaestus/daemons/<key>.json` — silently moving the
/// secret-bearing registry out of the trust boundary this function's own doc claims to
/// enforce. An empty value is now treated exactly like an unset one. A non-empty but relative
/// `HEPH_STATE_DIR` is refused outright rather than silently accepted as cwd-relative, for the
/// same reason: the registry directory must be somewhere the user actually pointed at, not
/// wherever the process happened to be started from.
///
/// **A non-empty but relative `$HOME` is refused the same way, one variable over (state-dir.md
/// §4).** Before the default database moved, a relative `$HOME` made only the registry
/// cwd-relative. Now the database lives under this directory too, so `HOME=rel` would put it at
/// `./rel/.hephaestus/projects/…` — back inside whatever folder the process was started from,
/// defeating the ruling that the project folder holds only files a human wrote. `$HOME` is
/// consulted only when `HEPH_STATE_DIR` is unset or empty, so a relative `$HOME` beside an
/// absolute `HEPH_STATE_DIR` is not an error here.
fn resolve_state_dir_from(
    heph_state_dir: Option<String>,
    home: Option<String>,
) -> Result<PathBuf, String> {
    if let Some(dir) = heph_state_dir.filter(|d| !d.is_empty()) {
        let path = PathBuf::from(&dir);
        return if path.is_absolute() {
            Ok(path)
        } else {
            Err(format!(
                "HEPH_STATE_DIR must be an absolute path, got {dir:?} — a relative value would \
                 make the registry directory depend on wherever the process happened to be \
                 started from"
            ))
        };
    }
    match home.filter(|h| !h.is_empty()) {
        Some(home) => {
            let path = PathBuf::from(&home);
            if path.is_absolute() {
                Ok(path.join(".hephaestus"))
            } else {
                Err(format!(
                    "HOME must be an absolute path, got {home:?} — a relative value would make \
                     the default state directory ($HOME/.hephaestus), and with it every \
                     database, depend on wherever the process happened to be started from"
                ))
            }
        }
        None => Err(
            "cannot resolve the daemon state directory: neither $HEPH_STATE_DIR nor $HOME is set"
                .to_string(),
        ),
    }
}

/// state-dir.md §5-§6, shared by all six call sites: resolves the database through the one
/// resolver ([`state::resolve_db`]) and, when the user did not name one but an older
/// `./hephaestus.db` is sitting in this folder, prints §6's one-line notice on **stderr**. Never
/// stdout: that is NDJSON for `serve` on stdio, exactly one ready line for `serve --listen` and
/// exactly one URL line for `gui`.
///
/// The `is_file()` below is the ONE look this process ever takes at the old file — a `stat`,
/// never an open, read, copy, move or delete (state-dir-plan.md Global Constraint 7). It is
/// skipped altogether when `--db` was given, because the notice cannot apply then. `cwd` is the
/// canonical cwd and `cwd_string` its `to_string_lossy()` form, the string `DaemonRecord.cwd`
/// carries and the key is computed from.
fn resolve_db_with_notice(
    db_flag: Option<PathBuf>,
    state_dir: &Path,
    cwd: &Path,
    cwd_string: &str,
) -> DbChoice {
    let choice = state::resolve_db(db_flag, state_dir, cwd_string);
    let legacy_present =
        matches!(choice, DbChoice::Default(_)) && cwd.join(state::DB_FILE_NAME).is_file();
    if let Some(notice) = state::legacy_db_notice(&choice, cwd, legacy_present) {
        eprintln!("{notice}");
    }
    choice
}

/// spec §6.5 step 6's exact ready-line prefix — the one wire contract between
/// [`print_ready_line`]/[`ready_line`] (the daemon side, this file) and [`parse_ready_line`]
/// (`spawn_daemon`'s side, this file), read by both rather than each carrying its own copy of
/// the literal (S3, adversarial review 2026-08-24). Before this constant existed, the two were
/// independent string literals: mutating the consumer's copy alone left
/// `cargo test -p hephaestus-cli` fully green, because `parse_ready_line` had no test at all —
/// shipped, that would make `spawn_daemon` start a healthy daemon, fail to parse its own valid
/// ready line, `child.kill()` it, and report "the daemon did not become ready" about a daemon
/// it just killed. This is the same failure class `hephaestus_gateway::registry::
/// HEALTHZ_PRODUCT`'s own doc records (three independent copies of the `/healthz` product
/// literal, one pinned by nothing) — proven the same way: rename the value at this single
/// definition, and every real dependent either moves with it (this file's own producer and
/// consumer, which now share it structurally rather than by convention) or fails outright,
/// because `tests/end_to_end.rs`'s two sites check the REAL compiled binary's actual stdout
/// from a separate crate — a `tests/*.rs` file links only `hephaestus_cli`'s library target,
/// never this bin target's private items (that file's own module doc explains why), so they
/// cannot import this constant no matter its visibility keyword and necessarily keep their own
/// copy of the same string (see that file's `DAEMON_READY_PREFIX`).
pub(crate) const READY_LINE_PREFIX: &str = "hephaestus-daemon ready ws://";

/// The exact line [`print_ready_line`] writes, factored out so a test can round-trip it through
/// [`parse_ready_line`] without capturing real process stdout — `print_ready_line` itself
/// writes directly to `std::io::stdout()`, which would be awkward and racy to intercept from a
/// `#[test]` running in parallel with others in the same process.
fn ready_line(addr: SocketAddr) -> String {
    format!("{READY_LINE_PREFIX}{addr}\n")
}

/// Prints spec §6.5 step 6's ready line and flushes immediately (Amendment A2: printed between
/// `Listener::bind` returning and `Listener::run` starting the accept thread, because `run`
/// blocks and has no readiness callback) — the ONLY thing this daemon ever writes to stdout
/// (Amendment A3: deliberately not the JSON line web-client.md §2.3 item 7 asks for; that line
/// belongs to `crates/gateway/examples/scripted_daemon.rs`, not the shipped binary, because it
/// would put the secret on the shipped binary's stdout). The explicit `flush` matters:
/// `println!`'s default buffering is not guaranteed to reach a piped parent promptly the way
/// it would a terminal, and `spawn_daemon`'s `read_line` is waiting on exactly this line.
fn print_ready_line(addr: SocketAddr) -> std::io::Result<()> {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    write!(out, "{}", ready_line(addr))?;
    out.flush()
}

/// `hephaestus configure web-search [--clear | --status]` (docs/design/websearch.md, brief S4):
/// save, report or remove the Tavily key in `<state dir>/credentials.json`. `args` is everything
/// after the verb. The state directory is the one every other subcommand resolves
/// (`HEPH_STATE_DIR`, else `~/.hephaestus`); stdin and stdout are touched here and nowhere else in
/// this crate, so they are handed to [`configure`] rather than opened by it. Opens no project,
/// builds no `Server`, starts no daemon: a typo'd flag must never create one.
fn run_configure(args: &[String]) -> ExitCode {
    let action = match configure::parse(args) {
        Ok(action) => action,
        Err(problem) => {
            eprintln!("hephaestus configure: {problem}");
            eprintln!("{}", configure::USAGE);
            return ExitCode::FAILURE;
        }
    };
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("hephaestus configure: {e}");
            return ExitCode::FAILURE;
        }
    };
    // The environment is read through the store's own seam, once, so `--status` and the note after
    // a save see exactly what a daemon started from this shell would.
    let store = hephaestus_server::credentials::CredentialStore::new(&state_dir, &|name| {
        std::env::var(name).ok()
    });
    let stdin = std::io::stdin();
    let is_terminal = std::io::IsTerminal::is_terminal(&stdin);
    let mut read_key = || configure::acquire_key(is_terminal, &mut stdin.lock());
    match configure::run(
        action,
        &store,
        &state_dir,
        &mut read_key,
        &mut std::io::stdout(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("hephaestus configure: {message}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");
    println!();
    println!("Usage:");
    println!("  hephaestus [--db PATH] [--config PATH] [--continue] [--no-daemon]");
    println!(
        "                                                the coding agent: chat in this \
         directory (the default)"
    );
    println!(
        "                                                (--continue resumes the latest open \
         session here; discovers or starts this"
    );
    println!(
        "                                                directory's daemon and attaches to \
         it — --no-daemon keeps the old in-process pipes)"
    );
    println!(
        "  hephaestus repl [--db PATH] [--config PATH]   the line-based protocol REPL \
         (a conformance tool)"
    );
    println!("  hephaestus serve [--db PATH] [--config PATH] [--listen ENDPOINT] [--assets DIR]");
    println!("                   [--dev-origin URL] [--idle-shutdown off|SECONDS]");
    println!(
        "                                                run the server: NDJSON on \
         stdin/stdout by default (ENDPOINT"
    );
    println!(
        "                                                stdio://), or a WebSocket daemon \
         with --listen ws://IP:PORT"
    );
    println!(
        "                                                (--assets/--dev-origin/--idle-shutdown \
         apply only to that mode)"
    );
    println!("  hephaestus gui [--db PATH] [--config PATH] [--no-open]");
    println!(
        "                                                find or start a daemon for this \
         directory, print its browser URL"
    );
    println!(
        "                                                (--no-open prints only; the URL is \
         always printed regardless)"
    );
    println!("  hephaestus configure web-search [--clear | --status]");
    println!(
        "                                                give the websearch tool its Tavily API \
         key: typed at a hidden"
    );
    println!(
        "                                                prompt, or piped in (pbpaste | hephaestus \
         configure web-search); never"
    );
    println!(
        "                                                taken as an argument (--status says where \
         the key comes from, --clear removes it)"
    );
    println!("  hephaestus --help                              this text");
    println!();
    println!("`hephaestus tui` is an explicit alias for the default.");
    println!();
    println!(
        "--config PATH  TOML config for a live provider (default ./hephaestus.toml if present);"
    );
    println!(
        "               HEPH_OPENAI_BASE_URL / HEPH_OPENAI_MODEL / HEPH_OPENAI_API_KEY overlay it"
    );
    println!(
        "--db PATH      the event log (default $HEPH_STATE_DIR/projects/<folder key>/hephaestus.db; \
         $HEPH_STATE_DIR defaults to ~/.hephaestus)"
    );
    println!();
    print!("{}", command::HELP);
}

/// Loads the effective config for this run — the FULL ladder (`config::load_or_discover`,
/// provider-wiring spec §3.9): file/env first, zero-config discovery only when both are
/// absent. Shared by all three subcommands (`serve`, `repl`, `tui`) so each fails and
/// reports the same way, and called BEFORE any terminal takes over the screen, so the
/// `discovered:` lines, discovery warnings, and the no-provider hint all land on a normal
/// stderr. A `--config` the user pointed at (or the default `./hephaestus.toml`, if present
/// but broken) that fails to parse is a mistake worth stopping for, not a silent fallback
/// to discovery or `RediscoveringNoProviders` — that's why this returns `Err(ExitCode::FAILURE)`
/// instead of degrading.
///
/// **Review fix (Task 9b, auto-mode.md §4.2): `permission_mode_flag` is new, added so this
/// function can also print the "starting in Auto because your config said so" line.** Before
/// this fix a project `./hephaestus.toml` naming `[permission] default_mode = "auto"` enabled
/// Auto with zero visible trace — the only place that reads `[permission]` at all is
/// `resolve_default_mode`, deep inside `server_for`, which has no printing seam of its own.
/// This is the SAME "honest startup reporting... before any terminal opens" spot the
/// `discovered:` lines already use, for the same reason: every one of `load_config`'s four call
/// sites already has `permission_mode` in scope (it is a sibling argument on every one of
/// `run_repl`/`run_tui`/`run_serve_stdio`/`run_serve_ws`), so threading it one function over is
/// cheaper than a second startup pass. Silent when a flag was passed (`resolve_default_mode`'s
/// own flag-beats-config precedence — crediting the file for a flag's choice would be a new,
/// opposite lie) or when the file does not name Auto at all.
fn load_config(
    config_flag: Option<&Path>,
    permission_mode_flag: Option<PermissionMode>,
) -> Result<Option<AgentConfig>, ExitCode> {
    let outcome = config::load_or_discover(
        config_flag,
        &|key| std::env::var(key).ok(),
        &hephaestus_server::discovery_transport(),
    );
    match outcome {
        Ok(outcome) => {
            // Honest startup reporting (spec §3.9): what discovery reached, then what it
            // could not — all before any terminal opens.
            for source in &outcome.discovered {
                let plural = if source.model_count == 1 { "" } else { "s" };
                eprintln!(
                    "discovered: {} ({}) — {} model{plural}",
                    source.name, source.host, source.model_count
                );
            }
            for warning in &outcome.warnings {
                eprintln!("{warning}");
            }
            match outcome.config {
                Some(cfg) => {
                    if config_names_auto_mode(Some(&cfg), permission_mode_flag) {
                        eprintln!(
                            "{}",
                            auto_mode_from_config_notice(&config::display_path(config_flag))
                        );
                    }
                    Ok(Some(cfg))
                }
                None => {
                    // Fires only when explicit config AND discovery both found nothing:
                    // name every way in.
                    eprintln!(
                        "no provider found — start Ollama, set ANTHROPIC_API_KEY or \
                         OPENAI_API_KEY, or write ./hephaestus.toml; non-turn commands \
                         still work"
                    );
                    Ok(None)
                }
            }
        }
        Err(e) => {
            eprintln!("failed to load config: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Loads `.mcp.json` across its three scopes (`config::load_mcp`, mcp.md §4.2) and prints the
/// SAME shape of startup line `load_config`'s `discovered:` lines already establish — one line
/// per configured server, naming its transport, or its reason if disabled — mcp-plan.md Task 12.
/// Called from every subcommand that builds a real `Server`, at the SAME point `load_config`
/// already is, so these lines land on a normal stderr before any terminal takes over the screen
/// (`run_tui`'s own ordering comment applies here unchanged). Silent when nothing is configured
/// at any scope (mcp.md §4.2 — "never an error"): [`mcp_startup_lines`] naturally returns nothing
/// for an empty `servers` map, so this prints nothing rather than an empty-handed status line.
///
/// A present-but-unparseable `.mcp.json` at any scope is `config::load_mcp`'s own hard stop
/// (`crates/cli/src/config.rs`'s doc: "the same class of mistake as a bad `--config`") — reported
/// and turned into `ExitCode::FAILURE` here, the same shape as `load_config`'s own `Err` arm.
///
/// Returns the config together with the [`McpSource`](hephaestus_server::McpSource) it was loaded
/// from (docs/design/mcp.md §14): the source is built from this function's own three arguments, so
/// it can never name different files than the load did, and it is built BEFORE the load, so a file
/// edited in between differs from the source's baseline and is picked up by the daemon's first
/// reload instead of lost. Startup itself is unchanged — its lines, its hard stop; the source is
/// what lets the daemon re-read the files later.
fn load_mcp_and_report(
    cwd: &Path,
    state_dir: &Path,
    flag: Option<&Path>,
) -> Result<McpStartup, ExitCode> {
    let source = hephaestus_server::McpSource::new(
        cwd,
        state_dir,
        flag,
        Arc::new(|name: &str| std::env::var(name).ok()),
    );
    match config::load_mcp(cwd, state_dir, flag) {
        Ok(config) => {
            for line in mcp_startup_lines(&config) {
                eprintln!("{line}");
            }
            Ok(McpStartup { config, source })
        }
        Err(e) => {
            eprintln!("failed to load MCP config: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// What a daemon starts with for MCP: the config resolved at startup and the source it came from,
/// which the ingredients keep (`with_mcp_source`) to re-read it when a session is created or a turn
/// starts (docs/design/mcp.md §14). One value because they are one fact, built together by
/// [`load_mcp_and_report`] and passed together to [`server_for`].
struct McpStartup {
    /// The roster as resolved at startup — what the pool and the startup lines are made from.
    config: hephaestus_server::McpConfig,
    /// Where it was read from, and what the three files held when it was.
    source: hephaestus_server::McpSource,
}

/// The lines [`load_mcp_and_report`] prints, as plain data — split out so the shape is an
/// ordinary unit test (this file's own tests, below), the same "a unit test on the message
/// builder is fine" split [`mcp_config_ignored_warning`] uses for the attach-time warning.
/// Iterates `cfg.servers` in its own `BTreeMap` order (mcp.md §4.4's determinism), one line per
/// server:
///
/// - Configured: `mcp: NAME: DEBUG`, where `DEBUG` is `McpServerSpec`'s own hand-written,
///   credential-redacted `Debug` (`crates/mcp/src/config.rs`'s `impl fmt::Debug for ServerSpec`)
///   — deliberately printed as-is rather than re-derived: that impl exists specifically so a
///   consumer can print a server's definition safely (command/args/url in full, `env`/`headers`
///   VALUES always `<redacted>`), and it already begins `ServerSpec { transport: "Stdio", … }` /
///   `"Http"`, which is where "naming its transport" comes from. This crate has no other way to
///   even ask which transport a server resolved to: `hephaestus_server` re-exports `McpConfig`/
///   `McpServerSpec`/`load_mcp_config` (Task 11) but not the `Transport` enum itself, so this
///   crate cannot name or match it directly (Global Constraint 5 — `cli` never names the `mcp`
///   crate, and there is no re-exported alias to match on either).
/// - Disabled: `mcp: NAME: disabled — REASON`, naming the reason (mcp.md §4.4's own worked
///   example format, e.g. an unset `${VAR}`).
/// - Any other `McpStatus` (none of `hephaestus-mcp`'s own `resolve` ever produces one at config
///   load time — every `Err` it returns is `Disabled`, `crates/mcp/src/config.rs`'s own `resolve`
///   body — but this is not an exhaustive `match`, so a future status added there costs nothing
///   here): its own `Debug`, so nothing is ever silently dropped.
fn mcp_startup_lines(cfg: &hephaestus_server::McpConfig) -> Vec<String> {
    cfg.servers
        .iter()
        .map(|(name, result)| match result {
            Ok(spec) => format!("mcp: {name}: {spec:?}"),
            Err(hephaestus_events::McpStatus::Disabled { reason }) => {
                format!("mcp: {name}: disabled — {reason}")
            }
            Err(other) => format!("mcp: {name}: {other:?}"),
        })
        .collect()
}

/// Loads `$HEPH_STATE_DIR/hooks.json` (`config::load_hooks`, hooks.md §5.1) and prints its
/// load-time notices (`hephaestus-hooks`' own `load` doc: "this crate writes nothing to a
/// terminal; `cli` prints the notices at startup") — hooks-plan.md Task 11, mirroring
/// [`load_mcp_and_report`]'s own shape one subsystem over: called from every subcommand that
/// builds a real `Server`, at the same point `load_mcp_and_report` already is, so these lines
/// land on a normal stderr before any terminal takes over the screen.
///
/// A present-but-unparseable `hooks.json` is `config::load_hooks`'s own hard stop (through
/// `hephaestus-hooks`' own `load` doc: "a hard stop at load") — reported and turned into
/// `ExitCode::FAILURE` here, the same shape [`load_mcp_and_report`]'s own `Err` arm uses.
fn load_hooks_and_report(state_dir: &Path) -> Result<hephaestus_server::HookConfig, ExitCode> {
    match config::load_hooks(state_dir) {
        Ok((config, notices)) => {
            for notice in &notices {
                eprintln!("hooks: {notice}");
            }
            Ok(config)
        }
        Err(e) => {
            eprintln!("failed to load hooks.json: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Builds the `Server` for `store` — `Server::with_ingredients`, which since
/// server-collapse-plan.md Task 2 always carries the control inbox (server spec §6.4.6,
/// updated by that same task: every construction does now, not only this one): every
/// production server runs under `serve`'s reader/writer split, so every `hephaestus`
/// subcommand (`serve`, `repl`, `tui`) advertises `v1_with_controls` — `Steering`,
/// `Approvals`, and (since compaction-plan.md Task 9) `Compaction` all served, `not_yet_served`
/// empty. The ingredients are a real `LiveIngredients`
/// when `cfg` is `Some` (a provider was configured), otherwise `RediscoveringNoProviders` —
/// the no-config case already handled (hint printed) by `load_config` before this is called;
/// on such a build every `turn/submit` fails loudly UNTIL a `models/list` re-discovery finds a
/// provider (`RediscoveringNoProviders::rediscover`, provider-wiring.md §3.9 amended
/// 2026-08-30 — fixes a daemon started with no provider staying provider-less forever, since
/// discovery previously ran only here, once, at startup), while the control methods always
/// answer their typed idle errors (`NoActiveTurn` / `-32007`) rather than a false
/// `not_yet_served`.
/// memory-plan Task 4: every production `Server` — `serve`, `serve --listen`, `repl`, and the
/// in-process `tui` path alike, since all four funnel through this one function — is built with
/// the injected home directory, read once here from [`home_env`] (Global Constraint 6: `core`
/// and `server` never read env; this is the one place in this file that turns the raw `$HOME`
/// read into a `PathBuf` for that purpose). The SAME value goes to both halves of the wiring:
/// `LiveIngredients`/`RediscoveringNoProviders` (so `LiveSkillSource`'s root chain sees it,
/// including on a `models/list`-triggered `rediscover()`) and `Server::with_home_dir` (so
/// `finish_create_session`'s `load_instructions` call sees it) — one `$HOME` read, one value,
/// two consumers that must agree. `None` when `$HOME` is unset or empty: every constructor and
/// setter here already treats that as "no global layer" rather than an error (memory.md §2.7,
/// Global Constraint 17).
///
/// mcp-plan.md Task 12: `mcp.config` (`load_mcp_and_report`'s own return value, resolved and
/// reported BEFORE this is called, same ordering as `cfg`) wires into the `Some(cfg)` branch via
/// `LiveIngredients::with_mcp(mcp.config, mcp_pin_path)` — but ONLY when `mcp.config.servers` is
/// non-empty, so the "no `.mcp.json` anywhere" case is byte-identical to every build before this
/// task (`with_mcp`'s own doc: "the off path is untouched"). This is fallible (`with_mcp` opens
/// the approval pin store, real file IO — mode/ownership verification), which is why this
/// function returns a `Result` now rather than a bare `Server`; every call site resolves it
/// BEFORE any pipe or thread exists, the same "fail before any resource needs cleanup" shape
/// `open_store`/`load_config` already have.
///
/// **A gap this used to record rather than fix, now closed:** the `None` branch
/// (`RediscoveringNoProviders`, no provider configured at startup) mirrors the `Some` branch's
/// `with_mcp` wiring below — `RediscoveringNoProviders::with_mcp` (`crates/server/src/dispatch.rs`)
/// opens the SAME kind of MCP bundle and `rediscover()` clones it onto every `LiveIngredients` it
/// builds afterward, so a `.mcp.json` configured on a daemon that started provider-less is no
/// longer unwired until restart — the moment a provider appears, the rebuilt ingredients carry
/// the pool too.
///
/// state-dir.md §7.2: `eviction_dir` — `state::eviction_dir(&state_dir, &cwd_string)`, which each
/// of the four callers passes — is applied on BOTH branches (`LiveIngredients::with_eviction_dir`,
/// and `RediscoveringNoProviders::with_eviction_dir`, which carries it onto every
/// `LiveIngredients` its `rediscover` builds later), so every production session's oversized tool
/// output is saved under `projects/<key>/evicted/` rather than in the project folder, and `core`
/// changes by zero lines. It is a required parameter, not an `Option`: forgetting it is a compile
/// error, not a silent in-project write.
///
/// webfetch-plan.md Task 12 (webfetch.md §6.4): the pin store opens on EVERY server, with or
/// without MCP, and `mcp_pin_path` keeps its name although `$HEPH_STATE_DIR/mcp-approvals.json`
/// now holds the web hosts a human approved as well. [`ensure_pins_dir_is_owner_only`] runs for
/// every server. MCP configured → `with_mcp` and its hard errors, exactly as before; no MCP →
/// `with_pin_store(mcp_pin_path)`, and a failure of either step prints
/// [`webfetch_pins_unavailable_warning`]'s one line and the daemon runs with no store (every
/// fetch asks). [`pin_store_plan`] makes that choice, so the two arms are tested.
///
/// webfetch-plan.md Task 12b (webfetch.md §5.8): the proxy variables are read once here, with
/// [`ProxyEnv::read`] over `std::env::var`, and one [`DaemonProxy`] — the daemon's `ProxySource` —
/// goes to `with_web_proxy` on both branches. The signature, and so the four callers, are
/// unchanged by both tasks.
///
/// docs/design/mcp.md §14: `mcp.source` goes to `with_mcp_source` on BOTH branches, LAST — after
/// `with_mcp` or `with_pin_store` has opened the daemon's one pin store, which the live holder
/// adopts — so the daemon re-reads its MCP config when a session is created or a turn starts,
/// answers `mcp/servers`, and a daemon with no pin store at all (the directory could not be
/// prepared) still lists and edits its settings and says once that it will not reload. Startup is
/// otherwise untouched: its lines, its hard stop, the pin directory step and [`pin_store_plan`].
///
/// docs/design/websearch.md (brief S5): ONE [`credential_store_for`] store — the state directory
/// that holds `mcp_pin_path`, and the real environment, read once — goes to `with_credentials` on
/// both branches, so a daemon with no provider yet already serves `websearch/key` and `rediscover`
/// carries the same store. No new parameter: the key store lives beside the pin file, and neither
/// is ever in the project folder.
// Eight parameters: state-dir-plan.md T3 added `eviction_dir` to the seven that were already here.
// Each is a distinct fact this one construction site needs, not an accretion to trim.
#[allow(clippy::too_many_arguments)]
fn server_for(
    store: SessionStore,
    cfg: Option<AgentConfig>,
    workspace: PathBuf,
    eviction_dir: PathBuf,
    mcp: McpStartup,
    mcp_pin_path: PathBuf,
    hooks_config: hephaestus_server::HookConfig,
    permission_mode: Option<PermissionMode>,
) -> Result<Server, String> {
    let McpStartup {
        config: mcp_config,
        source: mcp_source,
    } = mcp;
    // mcp-plan.md Task 16's second finding: `PinStore::open` (below, via `with_mcp` or
    // `with_pin_store`) refuses a state directory looser than `0700` rather than repairing it, and
    // `$HEPH_STATE_DIR` is routinely ALREADY loose by the time this runs (`state::ensure_project_dir`
    // and `run_serve_ws`'s own `Listener::bind` both create it that way) —
    // `ensure_pins_dir_is_owner_only`'s own doc has the full account.
    // webfetch-plan.md Task 12 (webfetch.md §6.4): the store now opens on EVERY daemon start, so
    // this runs for every server, not only an MCP one. With MCP configured a failure here is the
    // hard stop it always was; without it the daemon starts anyway, prints one line, and runs with
    // no store (`host_pin_path` stays `None`: the store is not attempted over a directory that
    // could not be prepared, so the failure is reported once).
    let plan = pin_store_plan(!mcp_config.servers.is_empty());
    let host_pin_path = match (plan, ensure_pins_dir_is_owner_only(&mcp_pin_path)) {
        (PinStorePlan::McpBundle, Err(e)) => {
            return Err(format!(
                "failed to prepare the MCP approval pin store's directory ({}): {e}",
                mcp_pin_path.display()
            ));
        }
        (PinStorePlan::HostPinsOnly, Err(e)) => {
            eprintln!("{}", webfetch_pins_unavailable_warning(&e));
            None
        }
        (PinStorePlan::HostPinsOnly, Ok(())) => Some(mcp_pin_path.clone()),
        (PinStorePlan::McpBundle, Ok(())) => None,
    };
    let home = home_env().map(PathBuf::from);
    // webfetch-plan.md Task 12b (webfetch.md §5.8): the proxy variables are read ONCE, here, next
    // to the other environment read, and `DaemonProxy` is the daemon's one `ProxySource` — on
    // macOS it also asks `scutil` per fetch, because the Dock-launched app does not see
    // `~/.zshrc`. One `Arc` goes to whichever branch below runs (Global Constraint 19: `server`
    // and `fetch` only ever receive the proxy through the trait).
    let proxy_env = ProxyEnv::read(&|key| std::env::var(key).ok());
    if let Some(notice) = proxy_env.startup_notice() {
        eprintln!("{notice}");
    }
    let proxy: Arc<dyn hephaestus_server::ProxySource> = Arc::new(DaemonProxy::new(proxy_env));
    // auto-mode-plan.md Task 13 (spec §8.5): read BEFORE `cfg` is moved into the match below —
    // the identical `max_turns` pattern just below.
    let requested_mode = resolve_default_mode(permission_mode, cfg.as_ref());
    // Re-review nit 5: `auto_mode_unavailable_reason` is a cached-but-still-real probe (on
    // Linux, one `bwrap` spawn — `hephaestus_core::policy::bwrap_probe`'s own doc) and every
    // Linux CLI start used to pay it even in `Ask`/`Plan`, where its answer can never matter —
    // `check_start_mode` only reads `unavailable` when `requested == Some(PermissionMode::Auto)`
    // (its own body, just below). Evaluated lazily here so a non-Auto start never runs the probe
    // at all, mirroring `dispatch_set_mode`'s own `mode == PermissionMode::Auto && let Some(..)`
    // short-circuit (`crates/server/src/dispatch.rs`) for `session/setMode`.
    let auto_unavailable = if requested_mode == Some(PermissionMode::Auto) {
        hephaestus_server::auto_mode_unavailable_reason()
    } else {
        None
    };
    check_start_mode(requested_mode, auto_unavailable)?;
    // concurrent-turns-plan.md Task 9 (concurrent-turns.md §4.3's `[concurrency] max_turns`):
    // read BEFORE `cfg` is moved into the match below — `None` (no config file) leaves
    // `Server::with_ingredients`'s own built-in default (the SAME `CONCURRENCY_MAX_TURNS`
    // constant, unchanged by this task) rather than fabricating a value nothing configured.
    let max_turns = cfg.as_ref().map(|c| c.concurrency.max_turns);
    // Composition order, both branches (webfetch-plan.md Task 12): `with_eviction_dir`, then
    // `with_web_proxy`, then — AFTER them — exactly one of `with_mcp` and `with_pin_store`. The
    // builders consume `self`, and `with_pin_store` drops it when it fails, so "continue with no
    // store" rebuilds the ingredients (the `AgentConfig` is cloned for that one chance; both
    // constructors are IO-free).
    let credentials = credential_store_for(&mcp_pin_path);
    let ingredients: Box<dyn hephaestus_server::AgentIngredients> = match cfg {
        Some(cfg) => {
            let build_live = |cfg: AgentConfig| {
                let live = LiveIngredients::new(cfg, home.clone())
                    .with_eviction_dir(eviction_dir.clone())
                    .with_web_proxy(Arc::clone(&proxy));
                match &credentials {
                    Some(store) => live.with_credentials(Arc::clone(store)),
                    None => live,
                }
            };
            let live = match plan {
                PinStorePlan::McpBundle => build_live(cfg)
                    .with_mcp(mcp_config, mcp_pin_path)
                    .map_err(|e| format!("failed to open the MCP approval pin store: {e}"))?,
                PinStorePlan::HostPinsOnly => match host_pin_path {
                    Some(path) => {
                        build_live(cfg.clone())
                            .with_pin_store(path)
                            .unwrap_or_else(|e| {
                                eprintln!("{}", webfetch_pins_unavailable_warning(&e));
                                build_live(cfg)
                            })
                    }
                    None => build_live(cfg),
                },
            };
            // LAST: the source adopts the store the arm above opened (or none).
            Box::new(live.with_mcp_source(mcp_source))
        }
        None => {
            let build_rediscovering = || {
                let rediscovering = RediscoveringNoProviders::new()
                    .with_eviction_dir(eviction_dir.clone())
                    .with_web_proxy(Arc::clone(&proxy));
                let rediscovering = match &credentials {
                    Some(store) => rediscovering.with_credentials(Arc::clone(store)),
                    None => rediscovering,
                };
                match home.clone() {
                    Some(dir) => rediscovering.with_home_dir(dir),
                    None => rediscovering,
                }
            };
            let rediscovering = match plan {
                PinStorePlan::McpBundle => build_rediscovering()
                    .with_mcp(mcp_config, mcp_pin_path)
                    .map_err(|e| format!("failed to open the MCP approval pin store: {e}"))?,
                PinStorePlan::HostPinsOnly => match host_pin_path {
                    Some(path) => build_rediscovering()
                        .with_pin_store(path)
                        .unwrap_or_else(|e| {
                            eprintln!("{}", webfetch_pins_unavailable_warning(&e));
                            build_rediscovering()
                        }),
                    None => build_rediscovering(),
                },
            };
            // LAST, as on the other branch: `rediscover` carries the result onto every
            // `LiveIngredients` it builds.
            Box::new(rediscovering.with_mcp_source(mcp_source))
        }
    };
    let mut server = Server::with_ingredients(store, ingredients, Box::new(CoreSystemClock));
    if let Some(turns) = max_turns {
        server.set_max_turns(turns);
    }
    if let Some(mode) = requested_mode {
        server.set_default_mode(mode);
    }
    if let Some(dir) = home {
        server = server.with_home_dir(dir);
    }
    // gui.md §7.6, spec §4.6 (Task 9): every production server echoes its own project
    // directory on `Response::Initialized.workspace` — the canonicalized process cwd, the
    // same value the TUI already resolves for `session/create` (`hephaestus_tui::run`'s own
    // cwd, kept separate — the TUI ignores this field, it has a filesystem of its own).
    server.set_workspace(workspace);
    // hooks-plan.md Task 11: wired exactly where `set_workspace` is — after construction, no
    // IO here (`hooks_config` is already resolved by `load_hooks_and_report`, called before
    // this function, the same ordering `mcp_config` already has).
    server.set_hooks(hooks_config);
    Ok(server)
}

/// The web-search key store for a daemon whose pin file is `pin_path` (docs/design/websearch.md):
/// over the directory that holds it — `$HEPH_STATE_DIR` itself, since every caller passes
/// `state_dir.join("mcp-approvals.json")` — with the real environment, read once, as the store's
/// seam asks. `credentials.json` then sits beside `mcp-approvals.json`.
///
/// `None` when that directory is not absolute: a store over a relative one would put the key file
/// wherever the process was started from — the project folder, where it could be committed — and
/// the spec's rule is that a key is never stored there. With no store the daemon answers
/// `websearch/key` that keys are unavailable and never offers `websearch`. No caller of
/// `server_for` can reach this today (`resolve_state_dir` refuses a relative state directory); it
/// is the guard, not a branch anyone takes.
fn credential_store_for(
    pin_path: &Path,
) -> Option<Arc<hephaestus_server::credentials::CredentialStore>> {
    let state_dir = pin_path.parent().filter(|dir| dir.is_absolute())?;
    Some(Arc::new(
        hephaestus_server::credentials::CredentialStore::new(state_dir, &|name| {
            std::env::var(name).ok()
        }),
    ))
}

/// How `server_for` gives a daemon its ONE pin store (webfetch-plan.md Task 12, webfetch.md §6.4;
/// Global Constraint 18: one `PinStore` per daemon per file, because two would be two `Mutex`es
/// and lost updates). `LiveIngredients::with_mcp` and `with_pin_store` are mutually exclusive —
/// the second panics after the first — so exactly one runs, chosen by [`pin_store_plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PinStorePlan {
    /// A `.mcp.json` is configured: the MCP bundle's store IS the daemon's store (`with_mcp`),
    /// exactly as before webfetch, and its failures stay the hard errors they were.
    McpBundle,
    /// No `.mcp.json`: `with_pin_store` opens the same file for host pins alone. A failure of it,
    /// or of the directory step before it, prints [`webfetch_pins_unavailable_warning`] and the
    /// daemon runs with no store (every fetch asks).
    HostPinsOnly,
}

/// The branch choice as a pure function of the one fact it turns on, so that both arms are tested
/// without building a `Server`: this file's tests cannot set environment variables
/// (`std::env::set_var` is `unsafe`, and the crate forbids it), so they cannot vary `.mcp.json`
/// through the real loader either.
fn pin_store_plan(mcp_configured: bool) -> PinStorePlan {
    if mcp_configured {
        PinStorePlan::McpBundle
    } else {
        PinStorePlan::HostPinsOnly
    }
}

/// The one line a daemon with no `.mcp.json` prints when its pin store, or the directory the store
/// needs tight, cannot be made ready (webfetch.md §6.4): it starts anyway, with no store, so that
/// a daemon that started yesterday does not refuse to start today over a file the user never opted
/// into. `error` is the failing step's own — an `io::Error` from preparing the directory, or a
/// `PinStoreError` from opening the store, whose text for a directory refused for its mode already
/// ends with the `chmod 700` fix. Split from the `eprintln!` call sites as a pure message builder,
/// the same split [`mcp_config_ignored_warning`] makes.
fn webfetch_pins_unavailable_warning(error: &dyn std::fmt::Display) -> String {
    format!("webfetch approvals cannot be remembered: {error}; every fetch will ask")
}

/// Bound on any single message this process prints to stderr before a `--listen` value has
/// been validated (S10, adversarial review 2026-08-24): once spawned as a daemon (spec §8.5),
/// stderr IS `daemons/<key>.log`, so an oversized or control-character-laden value reflected
/// verbatim into an error message (spec §8.1's own `--listen` error text embeds the raw flag
/// value, by design, so the caller can see exactly what it typed) would otherwise bloat the log
/// without bound, or forge what look like separate log lines via an embedded `\n`.
/// Self-inflicted via this process's own argv today (no remote input reaches this path), but
/// the log file is still the trust boundary this crate family already caps everything else
/// crossing (`MAX_HEAD_BYTES`, `MAX_INBOUND_MESSAGE_BYTES`, `PROBE_RESPONSE_CAP`), and holding
/// it to the same discipline costs nothing.
///
/// PROVENANCE: matches this file's own `MAX_READY_LINE_BYTES` — a genuine message here is a
/// one-line sentence, well under a KiB; a few KiB is headroom, not a real budget.
const MAX_LOGGED_MESSAGE_BYTES: usize = 4096;

/// Caps `text` to [`MAX_LOGGED_MESSAGE_BYTES`] and escapes every control character (`\n`/`\r`
/// included) via `char::escape_default` before it reaches a stream that may be a log file —
/// applied at the point this process is about to print argv-derived text whose shape it does
/// not control, rather than inside whatever produced the text.
fn sanitize_for_log(text: &str) -> String {
    let end = if text.len() > MAX_LOGGED_MESSAGE_BYTES {
        (0..=MAX_LOGGED_MESSAGE_BYTES)
            .rev()
            .find(|&i| text.is_char_boundary(i))
            .unwrap_or(0)
    } else {
        text.len()
    };
    let truncated = end < text.len();

    let mut out = String::with_capacity(end);
    for c in text[..end].chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    if truncated {
        out.push_str(&format!("… (truncated, {} bytes total)", text.len()));
    }
    out
}

/// Opens the store at `path`, printing and exiting on failure rather than propagating —
/// `main` is the end of the line; there is no caller left to hand a `StoreError` to.
fn open_store(path: &Path) -> Result<SessionStore, ExitCode> {
    SessionStore::open(path, Box::new(StoreClock)).map_err(|e| {
        eprintln!("failed to open {}: {e}", path.display());
        ExitCode::FAILURE
    })
}

/// `hephaestus serve [--db PATH] [--config PATH] [--listen ENDPOINT] [--assets DIR]
/// [--dev-origin URL] [--idle-shutdown off|SECONDS]` (gateway-crate.md §8.1, plan Task 14).
/// Parses `--listen` FIRST, before anything else touches the filesystem or the network: an
/// invalid value must exit `FAILURE` having opened no store and bound no socket (this task's
/// test 3) — a typo must never create a database, **or a state folder** (state-dir.md §4:
/// `projects/<key>/` is prepared only after this parse and the argv validation below succeed).
fn run_serve(args: &[String]) -> ExitCode {
    let endpoint = match parse_listen(args) {
        Ok(endpoint) => endpoint,
        Err(e) => {
            // Sanitized (S10, adversarial review 2026-08-24): this error text embeds the raw
            // `--listen` value verbatim (spec §8.1, by design), and once running as a spawned
            // daemon this line's destination IS `daemons/<key>.log` — see `sanitize_for_log`'s
            // own doc.
            eprintln!("{}", sanitize_for_log(&e.to_string()));
            return ExitCode::FAILURE;
        }
    };

    // auto-mode-plan.md Task 13: validated here, before either topology runs — a typo must
    // never open the stdio path OR bind the ws socket. `run_serve_ws` re-validates the same
    // flag on its own branch (it needs the parsed value there, not here) and takes the
    // identical early-exit path if this one somehow let a bad value through.
    let permission_mode = match permission_mode_flag(args) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{}", sanitize_for_log(&e));
            return ExitCode::FAILURE;
        }
    };

    match endpoint {
        // stdio:// (the default, and a bare `hephaestus serve`): byte-identical to every
        // commit before this task (spec §10) — no `Listener`, no accept/dispatch threads.
        Endpoint::Stdio => run_serve_stdio(
            db_flag(args),
            config_path(args),
            mcp_config_path(args),
            permission_mode,
        ),
        Endpoint::Ws(bind) => run_serve_ws(bind, args),
    }
}

/// `--listen stdio://`: `serve_stdio` and nothing else — genuine out-of-process use, one real
/// client per invocation (server spec §6.1). Byte-identical to `run_serve`'s body before plan
/// Task 14 added `--listen`; the completion criterion is exactly that identity, so nothing in
/// this function's body may change without also breaking that promise.
///
/// Amended by protocol-amendments-gui-plan.md Task 9: `server_for` now also needs the
/// canonicalized process cwd, resolved here the same way `run_serve_ws` already does, so this
/// server can echo it on `Response::Initialized.workspace` (gui.md §7.6). This is the one
/// deliberate exception to the identity claim above — it changes what the server ADVERTISES,
/// not the stdio framing or dispatch behavior the claim is actually about.
///
/// Amended again by mcp-plan.md Task 12: this transport had never needed `$HEPH_STATE_DIR`
/// before (no daemon registry entry for `stdio://`) — it does now, purely to resolve
/// `.mcp.json`'s user scope and the approval pin store path, the same `resolve_state_dir` call
/// `run_serve_ws`/`run_repl`/`run_tui` already make.
///
/// Amended a third time by state-dir.md §5 (state-dir-plan.md T3): the database is no longer
/// `./hephaestus.db` by default, so this function now resolves the state directory FIRST and
/// prepares the folder's state before the store is opened — canonical cwd → state directory →
/// `state::ensure_project_dir` → `state::resolve_db` → the legacy notice (stderr) → `open_store`
/// → the rest. This is the **third** named exception to the identity claim above, beside
/// protocol-amendments-gui Task 9 and mcp-plan Task 12: it changes where the database lives, not
/// the NDJSON framing or dispatch the claim is about. Stdout stays NDJSON and nothing else.
fn run_serve_stdio(
    db_flag: Option<PathBuf>,
    config_flag: Option<PathBuf>,
    mcp_config_flag: Option<PathBuf>,
    permission_mode: Option<PermissionMode>,
) -> ExitCode {
    let workspace = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = workspace.to_string_lossy().into_owned();
    if let Err(e) = state::ensure_project_dir(&state_dir, &cwd_string) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let db = resolve_db_with_notice(db_flag, &state_dir, &workspace, &cwd_string);
    let store = match open_store(db.path()) {
        Ok(store) => store,
        Err(code) => return code,
    };
    let cfg = match load_config(config_flag.as_deref(), permission_mode) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mcp = match load_mcp_and_report(&workspace, &state_dir, mcp_config_flag.as_deref()) {
        Ok(mcp) => mcp,
        Err(code) => return code,
    };
    let hooks_config = match load_hooks_and_report(&state_dir) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let mut server = match server_for(
        store,
        cfg,
        workspace,
        state::eviction_dir(&state_dir, &cwd_string),
        mcp,
        state_dir.join("mcp-approvals.json"),
        hooks_config,
        permission_mode,
    ) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    match serve_stdio(&mut server) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// state-dir.md §3.4's refusal text, as plain data — what [`run_serve_ws`] prints on stderr before
/// exiting `FAILURE` when [`registry::live_legacy_record`] found a daemon from a build before
/// state-dir.md still serving this database under the old registry name (`legacy_path`, the one
/// place this build no longer looks). Split out as a pure builder so the exact words are an
/// ordinary unit test, the same "decision, not IO" split as [`version_gate`] and
/// [`mcp_config_ignored_warning`]. `record.db` equals the database about to be opened: that is
/// one of the guard's own conditions.
///
/// **Transitional**, with `registry::legacy_key_for_cwd`'s removal trigger (state-dir.md §3.4):
/// delete this, the guard's call in `run_serve_ws` and their tests at 1.0, or earlier once the
/// maintainer rules that no pre-change daemon can still be running.
fn legacy_daemon_refusal(record: &DaemonRecord, legacy_path: &Path) -> String {
    format!(
        "hephaestus: refusing to start: a daemon from an older hephaestus build (pid {pid}) is \
         still serving {db} for this folder, registered as {path}, where this build no longer \
         looks — a second daemon would make two writers on one database; stop it (kill {pid}) \
         and run this again",
        pid = record.pid,
        db = record.db,
        path = legacy_path.display()
    )
}

/// `--listen ws://IP:PORT`: spec §6.5's daemon-side order exactly, steps 5 and 6 inverted per
/// Amendment A2 (`Listener::run` blocks, so the ready line must print between `bind` returning
/// and `run` starting the accept thread, not after it — there is no readiness callback).
///
/// `listener` is bound `mut` (`hephaestus_gateway::Listener::run` takes `&mut self` as of Fix 2,
/// adversarial review 2026-08-24 — see that crate's own doc on `Listener::run` for why a
/// `&self` receiver let two callers admit two connections at once). This function's own body is
/// also exactly Fix 1's proven repro shape: `open_store`, `load_config` and
/// `print_ready_line` all run AFTER `Listener::bind` has already published the registry record
/// and all BEFORE `Listener::run` ever starts, and every one of them can fail and `return`
/// early. Before Fix 1, that orphaned the record forever (proven: a bad `--db` here made every
/// LATER `hephaestus serve --listen` for this cwd exit 44 in silence, permanently); now,
/// `listener` going out of scope on any of those early returns runs `Listener`'s own `Drop`,
/// which best-effort compare-and-deletes the very record this function's own `Listener::bind`
/// call just published. Nothing in this function had to change to get that — it falls out of
/// `listener` being an ordinary owned local on every path through this function, early returns
/// included.
///
/// **state-dir.md §4-§5, §3.4: the order before `Listener::bind`.** Canonical cwd → state
/// directory → this function's own argv validation (`--idle-shutdown`, `--permission-mode`) →
/// `state::ensure_project_dir` → `state::resolve_db` → the legacy notice (stderr) → `db_abs` →
/// the transitional guard ([`registry::live_legacy_record`]) → `Listener::bind` → `open_store`.
/// The project folder is prepared whatever `--db` says (the eviction side-cars live there) and
/// only after the argv validation, so a refused invocation creates nothing; and it is prepared
/// BEFORE `bind`, so a daemon that cannot prepare its folder never publishes a record. The guard
/// refuses to start beside a still-live daemon from an older build that registered under the
/// retired key and serves this very database — the one way this build's new key would otherwise
/// let a second writer open the file §6's notice tells a user to name.
fn run_serve_ws(bind: SocketAddr, args: &[String]) -> ExitCode {
    let cwd = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = cwd.to_string_lossy().into_owned();
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let idle_shutdown = match resolve_idle_shutdown(idle_shutdown_value(args).as_deref()) {
        Ok(value) => value,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // auto-mode-plan.md Task 13: validated before `Listener::bind` too — same "a typo must
    // never create a database [or bind a socket]" discipline `run_serve`'s own doc states for
    // `--listen`.
    let permission_mode = match permission_mode_flag(args) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // state-dir.md §4-§6, after the argv validation above (a refused invocation creates nothing)
    // and before `Listener::bind` (a daemon that cannot prepare its folder never publishes a
    // record). `db_abs` comes from the choice: a spawned daemon's `--db <abs>` is `Explicit` and
    // prints no notice; a hand-run `serve --listen` with no `--db` resolves the default exactly
    // as its client does, so the two agree byte for byte (state-dir.md §5).
    if let Err(e) = state::ensure_project_dir(&state_dir, &cwd_string) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let db = resolve_db_with_notice(db_flag(args), &state_dir, &cwd, &cwd_string);
    let db_abs = absolute_path(&cwd, db.path());

    // state-dir.md §3.4, the transitional guard — before `Listener::bind`, so a refused start
    // publishes no record. The two strings are the `to_string_lossy()` forms a `DaemonRecord`
    // carries. `FAILURE`, never `EXIT_DAEMON_EXISTS`, which a client reads as a lost start race
    // (`lost_the_start_race`); a client that spawned this daemon reports the line through
    // `SpawnError::Died`'s log tail like any other failed start.
    let db_string = db_abs.to_string_lossy().into_owned();
    match registry::live_legacy_record(&state_dir, &cwd_string, &db_string) {
        Ok(None) => {}
        Ok(Some(record)) => {
            let legacy_path = state_dir.join("daemons").join(format!(
                "{}.json",
                registry::legacy_key_for_cwd(&cwd_string)
            ));
            eprintln!("{}", legacy_daemon_refusal(&record, &legacy_path));
            return ExitCode::FAILURE;
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    }

    // `cwd` is about to move into `config` below; `workspace` is the same canonicalized path,
    // kept around for `server_for` (gui.md §7.6, spec §4.6, Task 9).
    let workspace = cwd.clone();
    // state-dir.md §7.2: computed while `state_dir` is still ours, before it moves into `config`.
    let eviction_dir = state::eviction_dir(&state_dir, &cwd_string);
    // `state_dir` is about to move into `config` below too; mcp-plan.md Task 12 needs it again
    // afterward, for `.mcp.json`'s user scope and the approval pin store path — the same
    // "kept around, read twice" shape `workspace`'s own comment just above already has.
    let state_dir_for_mcp = state_dir.clone();
    // Kept around (not just inlined into `config` below) for `assets::build_id` after the
    // server is built (batch G3, maintainer ruling 2026-08-30) — the same value, read twice
    // for two different reasons, mirroring `workspace`'s own "kept around" comment just above.
    let assets_dir_value = assets_dir(args);
    let config = GatewayConfig {
        bind,
        cwd,
        db: db_abs.clone(),
        state_dir,
        assets_dir: assets_dir_value.clone(),
        dev_origin: dev_origin(args),
        idle_shutdown,
    };

    // Steps 1-3 (spec §6.5): bind, mint the secret, hard_link-publish the record —
    // `Listener::bind`'s own job. `DaemonExists` exits HERE, before step 4 ever opens the
    // store: the whole mutual exclusion is that the loser never becomes a second writer, not
    // even transiently.
    let mut listener = match Listener::bind(config) {
        Ok(listener) => listener,
        Err(GatewayError::DaemonExists) => {
            return ExitCode::from(hephaestus_gateway::config::EXIT_DAEMON_EXISTS);
        }
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // Step 4: open the store, build the server — the SAME calls `run_serve_stdio` makes, so
    // every production server (`serve`, `repl`, `tui`, and now the daemon) is built with the
    // control inbox (`server_for`'s own doc).
    let store = match open_store(&db_abs) {
        Ok(store) => store,
        Err(code) => return code,
    };
    let cfg = match load_config(config_path(args).as_deref(), permission_mode) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mcp_config_flag = mcp_config_path(args);
    let mcp = match load_mcp_and_report(&workspace, &state_dir_for_mcp, mcp_config_flag.as_deref())
    {
        Ok(mcp) => mcp,
        Err(code) => return code,
    };
    let hooks_config = match load_hooks_and_report(&state_dir_for_mcp) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let mut server = match server_for(
        store,
        cfg,
        workspace,
        eviction_dir,
        mcp,
        state_dir_for_mcp.join("mcp-approvals.json"),
        hooks_config,
        permission_mode,
    ) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // batch G3 (maintainer ruling 2026-08-30): this daemon's own report of the web bundle it
    // would serve, wired beside `server_for`'s own `set_workspace` call -- embedded `ASSETS`
    // table lookup when `--assets` was not given, `DIR/build-id` fresh off disk otherwise
    // (`assets::build_id`'s own doc). Empty or missing is `None`, never an error (Global
    // Constraint 13's own honesty) -- `set_build_id` is simply not called in that case, the
    // same "no production path fabricates a default" shape `Server::new`'s bare `build_id:
    // None` already carries.
    if let Some(build_id) = assets::build_id(assets_dir_value.as_deref()) {
        server.set_build_id(build_id);
    }

    // Step 6, printed here rather than after step 5 (Amendment A2): the ONLY line this daemon
    // ever writes to stdout (Amendment A3).
    if let Err(e) = print_ready_line(listener.local_addr()) {
        eprintln!("failed to report readiness: {e}");
        return ExitCode::FAILURE;
    }

    // Step 5 (the accept thread) starts inside `run`, which then becomes the dispatch loop for
    // the rest of this process's life.
    match listener.run(&mut server) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------------------------
// Spawning the daemon (gateway-crate.md §8.5). Built by Task 14 (whose own test 6 was its only
// caller at the time, no verb yet wiring it to real argv); `gui` (Task 15, below) is its first
// production caller. Task 18's bare-`hephaestus` attach will be its second.
// ---------------------------------------------------------------------------------------

/// Bound on the daemon's readiness line (spec §6.5 step 6): the real line is under 100 bytes
/// for any legitimate address — the prefix plus even the longest possible bracketed IPv6
/// literal and port. Every sibling parser in this crate family caps its input
/// (`MAX_HEAD_BYTES`, `MAX_INBOUND_MESSAGE_BYTES`, `PROBE_RESPONSE_CAP` —
/// `crates/gateway/src/config.rs`, `crates/gateway/src/registry.rs`); this is `cli`'s own,
/// because the value it bounds — `spawn_daemon`'s child's stdout — is `cli`'s own trust
/// boundary with whatever `exe` turns out to be, not gateway's (S7, adversarial review
/// 2026-08-24).
///
/// PROVENANCE: matches `crates/gateway/src/registry.rs`'s `PROBE_RESPONSE_CAP` (`8 * 1024`) —
/// the same shape of decision (a genuine one-line response is at most a few hundred bytes; a
/// few KiB is headroom, not a real budget) applied to the same class of hazard (a
/// pre-authentication, attacker-reachable line read with no built-in limit).
const MAX_READY_LINE_BYTES: u64 = 8 * 1024;

/// Why [`spawn_daemon`] could not hand its caller a ready daemon (spec §8.5). Both variants
/// carry enough for a caller to build the message spec §8.5 asks for — "the child's real error
/// in front of the user instead of 'failed to start server'" (Task 14's own test 6; consumed in
/// production by [`discover_or_start`]'s `Died` arm below, Task 15).
#[derive(Debug)]
enum SpawnError {
    /// The daemon process itself could not be launched at all: the log file could not be
    /// opened, or `Command::spawn` failed. There is no child and therefore no log to tail.
    CouldNotStart(String),
    /// The child started but its stdout closed, or the wait for a line timed out, before it
    /// ever printed the ready line — it may have crashed, lost the daemon-start race
    /// (`EXIT_DAEMON_EXISTS` is Task 15's discover-or-start loop's own to read off `status` and
    /// treat as a lost race rather than a genuine death, per spec §6.5's client-side
    /// pseudocode), or simply hung; this type does not distinguish those, it only reports what
    /// happened. Killed first if it was still running (a timeout), so a failed start never
    /// leaves an orphan process behind.
    Died {
        /// The exit status, if the process could be waited on at all.
        status: Option<std::process::ExitStatus>,
        /// The last few KiB of the log file (the child's own stderr) — spec §8.5's "read by
        /// the parent on a failed start, to put the child's real error in front of the user".
        log_tail: String,
    },
}

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SpawnError::CouldNotStart(reason) => {
                write!(f, "failed to start the daemon: {reason}")
            }
            SpawnError::Died { status, log_tail } => {
                let status_text = status
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                write!(
                    f,
                    "the daemon did not become ready (exit status: {status_text}); last output \
                     from its log:\n{log_tail}"
                )
            }
        }
    }
}

/// [`spawn_daemon`]'s own child argv, a pure builder over its own five optional pieces — one
/// `Vec<OsString>`, not `String`, because [`spawn_daemon`] used to hand each of `db`/
/// `config_flag`/`mcp_config_flag` straight to `Command::arg` as a `&Path` (lossless on a
/// non-UTF8 path); collecting through `OsString` keeps that fidelity while still giving
/// `spawn_daemon_argv_forwards_permission_mode` (auto-mode-plan.md Task 13) a plain value to
/// assert against without spawning a real child process. Order matches the doc comment on
/// [`spawn_daemon`] itself: `serve --listen ws://127.0.0.1:0 --db <db>`, then `--config`,
/// `--mcp-config`, `--idle-shutdown`, `--permission-mode`, each only when its own `Option` is
/// `Some` — byte-identical to every arg this function used to build inline.
fn spawn_daemon_argv(
    db: &Path,
    config_flag: Option<&Path>,
    mcp_config_flag: Option<&Path>,
    idle_shutdown_raw: Option<&str>,
    permission_mode: Option<PermissionMode>,
) -> Vec<OsString> {
    let mut argv: Vec<OsString> = vec![
        "serve".into(),
        "--listen".into(),
        "ws://127.0.0.1:0".into(),
        "--db".into(),
        db.into(),
    ];
    if let Some(config_flag) = config_flag {
        argv.push("--config".into());
        argv.push(config_flag.into());
    }
    // mcp-plan.md Task 12: forwarded exactly like `--config` just above — a FRESHLY spawned
    // daemon really does read this (it parses `--mcp-config` on its own `serve` startup, the
    // same as any other `hephaestus serve --listen …` invocation would). The gap this task
    // widens (Amendment 4) is the OTHER case — attaching to a daemon that was already running
    // before this invocation, which never runs this function at all; see
    // `mcp_config_ignored_warning`.
    if let Some(mcp_config_flag) = mcp_config_flag {
        argv.push("--mcp-config".into());
        argv.push(mcp_config_flag.into());
    }
    if let Some(idle_shutdown_raw) = idle_shutdown_raw {
        argv.push("--idle-shutdown".into());
        argv.push(idle_shutdown_raw.into());
    }
    // auto-mode-plan.md Task 13: forwarded exactly like `--config`/`--mcp-config`/
    // `--idle-shutdown` above — a freshly spawned daemon parses `--permission-mode` on its own
    // `serve` startup the same as any other `hephaestus serve --listen …` invocation would.
    // Attaching to an already-running daemon never runs this function at all — see
    // `permission_mode_ignored_warning`.
    if let Some(mode) = permission_mode {
        argv.push("--permission-mode".into());
        argv.push(permission_mode_str(mode).into());
    }
    argv
}

/// Spawns a fresh daemon (spec §8.5): re-invokes `exe` (production callers pass
/// `std::env::current_exe()`; a parameter rather than a call to it internally so this task's
/// own test 6 can point at a binary that actually implements `serve`, since `current_exe()`
/// called from inside a `#[cfg(test)]` unit test resolves to the TEST HARNESS binary, not a
/// binary that understands `serve` as a subcommand — verified empirically; `tests/end_to_end.rs`
/// covers the real compiled binary end to end instead, via `CARGO_BIN_EXE_hephaestus`, which is
/// only set for integration tests, not a bin target's own inline ones) as
/// `serve --listen ws://127.0.0.1:0 --db <db> [--config <config_flag>]
/// [--idle-shutdown <idle_shutdown_raw>]`, `stdin` null, `stdout` piped, `stderr` the
/// append-opened `log_path` (`daemons/<key>.log`, spec §6.1), `process_group(0)` (not
/// `setsid()` — spec §8.5, Q3: the child survives a `Ctrl-C` in this process's terminal but not
/// a `SIGHUP` from a closing one, accepted because a hung-up daemon becomes a stale registry
/// entry the next invocation deletes).
///
/// Blocks on the readiness signal for up to `hephaestus_gateway::config::DAEMON_START_TIMEOUT`
/// — a background thread performs the blocking `read_line` on the child's piped stdout, and
/// THIS thread bounds it with `mpsc::Receiver::recv_timeout` (Global Constraint 15: no
/// polling, no sleep; `ChildStdout` has no `set_read_timeout` the way `TcpStream` does, so a
/// thread plus a channel is the std-only way to bound the read at all).
///
/// The child's own argv — `serve --listen ws://127.0.0.1:0 --db <db> [--config <config_flag>]
/// [--mcp-config <mcp_config_flag>] [--idle-shutdown <idle_shutdown_raw>]
/// [--permission-mode <permission_mode>]` — is [`spawn_daemon_argv`], factored out as a pure
/// builder (auto-mode-plan.md Task 13's own `spawn_daemon_argv_forwards_permission_mode` test)
/// so `--permission-mode`'s forwarding is provable without spawning a real child process.
fn spawn_daemon(
    exe: &Path,
    db: &Path,
    config_flag: Option<&Path>,
    mcp_config_flag: Option<&Path>,
    idle_shutdown_raw: Option<&str>,
    permission_mode: Option<PermissionMode>,
    log_path: &Path,
) -> Result<SocketAddr, SpawnError> {
    if let Err(e) = ensure_daemons_dir_exists(log_path) {
        return Err(SpawnError::CouldNotStart(format!(
            "creating {}: {e}",
            log_path.display()
        )));
    }

    let log_file = std::fs::File::options()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| SpawnError::CouldNotStart(format!("opening {}: {e}", log_path.display())))?;

    let mut command = Command::new(exe);
    command.args(spawn_daemon_argv(
        db,
        config_flag,
        mcp_config_flag,
        idle_shutdown_raw,
        permission_mode,
    ));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log_file));
    // Not `setsid()` (spec §8.5) — see this function's own doc.
    command.process_group(0);

    let mut child = command
        .spawn()
        .map_err(|e| SpawnError::CouldNotStart(format!("spawning {}: {e}", exe.display())))?;

    let stdout = child
        .stdout
        .take()
        .expect("Stdio::piped() on stdout always yields a handle");

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // Capped (S7, adversarial review 2026-08-24): `BufRead::read_line` has no built-in
        // limit, and `stdout` is this process's own trust boundary with whatever `exe` turns
        // out to be — every sibling parser in this crate family caps its input
        // (`MAX_HEAD_BYTES`, `MAX_INBOUND_MESSAGE_BYTES`, `PROBE_RESPONSE_CAP` —
        // `crates/gateway/src/config.rs`, `crates/gateway/src/registry.rs`), so this one does
        // too. `Take<R>` still implements `BufRead` when `R` does, so `read_line` keeps its
        // normal "stop at `\n`" behavior up to the cap; past it, `read_line` returns whatever
        // it has (it never blocks forever waiting for a newline that is not coming), and that
        // over-long, newline-less "line" fails `parse_ready_line` the same way any other
        // malformed line does — the same failure, not a hang and not an unbounded allocation.
        let mut reader = BufReader::new(stdout).take(MAX_READY_LINE_BYTES);
        let mut line = String::new();
        let result = reader.read_line(&mut line).map(|n| (n, line));
        let _ = tx.send(result);
    });

    let ready_addr = match rx.recv_timeout(hephaestus_gateway::config::DAEMON_START_TIMEOUT) {
        Ok(Ok((n, line))) if n > 0 => parse_ready_line(&line),
        _ => None,
    };

    match ready_addr {
        Some(addr) => {
            // Reap the child WHENEVER it eventually exits, without blocking the caller on it
            // now (S6, adversarial review 2026-08-24: measured — `child` dropped unwaited here
            // left a real zombie, `ps` STAT `Z`, holding the exact pid the registry record
            // carries). The daemon is meant to outlive this process — often by hours
            // (`process_group(0)`, spec §8.5) — so waiting here would defeat the entire point
            // of returning as soon as it is ready. Dropping `Child` without ever calling
            // `wait` on it leaves a zombie once the daemon eventually exits, because nothing
            // else in this process reaps it; a background thread that blocks on `wait()` and
            // discards the result is the std-only fix that neither blocks the caller nor
            // leaks the entry.
            thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(addr)
        }
        None => {
            // Whether this was a timeout (the child may still be running) or an honest EOF
            // (it already exited), `kill` on an already-dead process is a harmless `Err` this
            // ignores, and `wait` recovers the real exit status either way.
            let _ = child.kill();
            let status = child.wait().ok();
            Err(SpawnError::Died {
                status,
                log_tail: tail_of_log(log_path),
            })
        }
    }
}

/// Ensures `log_path`'s parent directory (`daemons/`) exists, creating it — and its own parent,
/// the state directory — if not, at the SAME mode `hephaestus_gateway::registry`'s own
/// `open_daemons_dir` create branch uses: `0700` (S4, adversarial review 2026-08-24; "do not
/// invent a different mode"). Without this, [`spawn_daemon`]'s log-file open is the FIRST thing
/// that ever touches `daemons/` on a fresh machine: `Listener::bind`'s own `registry::publish`
/// would create it too, but that runs inside the CHILD, after this function has already tried
/// and failed to open the log file in the PARENT — a first-ever `hephaestus gui` or bare
/// `hephaestus` (Tasks 15, 18) would hard-fail before the child was even spawned. A directory
/// that already exists (the overwhelmingly common case after a process's first run) is left
/// exactly as it is — VERIFYING it (not a symlink, not group/other-writable, owned by this
/// uid) is `hephaestus_gateway`'s own job at bind time, inside the child, not this function's
/// to duplicate; a `daemons/` that fails that later verification still surfaces to the user,
/// through the log tail, exactly as any other `Listener::bind` failure does.
fn ensure_daemons_dir_exists(log_path: &Path) -> std::io::Result<()> {
    let Some(daemons_dir) = log_path.parent() else {
        return Ok(());
    };
    if daemons_dir.exists() {
        return Ok(());
    }
    if let Some(state_dir) = daemons_dir.parent() {
        std::fs::create_dir_all(state_dir)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(daemons_dir) {
        Ok(()) => Ok(()),
        // Benign race: something else (a concurrent `spawn_daemon` call, or a daemon that
        // already reached `Listener::bind`) created it between the `exists()` check above and
        // this `create` call.
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e),
    }
}

/// Ensures `pin_path`'s parent directory (`$HEPH_STATE_DIR` itself — mcp.md §6.4's ruling puts
/// `mcp-approvals.json` DIRECTLY in the state directory, no dedicated subdirectory the way
/// `daemons/` has one) exists and is owner-only (`0700`) BEFORE `server_for`'s own
/// `PinStore::open` call ever runs (`crates/server/src/mcp_pins.rs`).
///
/// **Task 16's second finding, and why this side has to give.** `PinStore::open`'s own
/// directory check is deliberately UNCHANGED by this task (refused, not repaired — that
/// module's own top doc comment, mirroring `hephaestus_gateway::registry`'s identical
/// `LoosePermissions` ruling) — so on a daemon started with `--listen` (`run_serve_ws`), by the
/// time `server_for` reaches `PinStore::open`, `Listener::bind` has ALREADY run
/// `hephaestus_gateway::registry`'s own bootstrap (`open_daemons_dir_once`'s `NotFound` branch),
/// which creates `$HEPH_STATE_DIR` with a PLAIN `fs::create_dir_all` — loose, deliberately,
/// under whatever umask the shell has, since that function only ever needs to tighten its OWN
/// subdirectory (`daemons/`), never the root above it. `mcp.md §6.4`'s choice to put the pin
/// file directly in the root, rather than a subdirectory of its own, is what turns that
/// (previously harmless) looseness into a hard failure the moment `--mcp-config` is also given
/// — measured empirically: a fresh `HEPH_STATE_DIR` plus `--listen` plus `--mcp-config` refused
/// with `LoosePermissions` every time, on every one of the four call sites that build a
/// `PinStore`-backed server (`run_serve_stdio`, `run_serve_ws`, `run_repl`, `run_tui` — all four
/// funnel through `server_for`, this function's one caller). `ensure_daemons_dir_exists`, just
/// above, already made the identical choice for `daemons/` on the SAME two-tier shape (loose
/// root, tight subdirectory) — this function is that same discipline, applied to the ONE
/// directory `PinStore` needs tight because mcp.md put the file straight in it.
///
/// `Ok(())` leaves an ALREADY-`0700`-or-tighter directory untouched (the common repeat-run
/// case), creates a MISSING one straight at `0700` (mirroring `ensure_daemons_dir_exists`'s own
/// `DirBuilder` call, tolerating the identical benign `AlreadyExists` race), and CHMODS an
/// EXISTING, too-permissive, ordinary directory down to `0700` — but never touches a symlink or
/// a non-directory (nothing to chmod into correctness) and never chases an `EPERM` from
/// attempting to chmod a directory this process does not own (silently ignored: `PinStore::
/// open`'s own `WrongOwner`/`TooPermissive` check still runs right after this and reports
/// exactly that, honestly, rather than this function inventing a second, duplicate diagnosis of
/// the same fact — `mcp_pins.rs`'s own module doc names this exact duplication trade-off for
/// its own four checks and makes the same call).
///
/// **It runs for every server, not only an MCP one (webfetch-plan.md Task 12, webfetch.md §6.4).**
/// The pin file now also holds the web hosts a human approved (`webfetch:<scope>` keys), kept by
/// the same `PinStore`, and that store opens on every daemon start whether or not a `.mcp.json`
/// is configured — so `server_for` calls this for every server it builds. Without it a loose
/// `$HEPH_STATE_DIR` would make `PinStore::open` refuse, and no host could ever be remembered.
/// With MCP configured a failure here is still `server_for`'s hard stop; without MCP the daemon
/// starts anyway and prints [`webfetch_pins_unavailable_warning`]'s one line.
///
/// **state-dir has already run in every caller, so this tightens a root it created loose.**
/// `state::ensure_project_dir` runs first in `run_serve_stdio`, `run_serve_ws`, `run_repl` and
/// `run_tui`, and `server_for` runs after it (webfetch.md §6.4's reconciliation). state-dir.md §4
/// keeps "loose root, tight subdirectories": it creates `$HEPH_STATE_DIR` with a plain
/// `create_dir_all` and guards only `projects/` and `daemons/`, refused rather than repaired. The
/// two compose: state-dir creates the root and `projects/<key>/`, then this tightens the root to
/// `0700`. That is strictly tighter than state-dir's shape and changes no subdirectory, and it is
/// needed rather than tidy: the pin file sits directly in the root and `PinStore::open` refuses a
/// loose parent.
fn ensure_pins_dir_is_owner_only(pin_path: &Path) -> std::io::Result<()> {
    let Some(dir) = pin_path.parent() else {
        return Ok(());
    };
    match std::fs::symlink_metadata(dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Ok(());
            }
            let mode = meta.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                // Best-effort: an `EPERM` here (a directory this process does not own) is left
                // for `PinStore::open`'s own `WrongOwner`/`TooPermissive` refusal to report,
                // rather than surfaced a second time from here.
                let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(parent) = dir.parent() {
                std::fs::create_dir_all(parent)?;
            }
            match std::fs::DirBuilder::new().mode(0o700).create(dir) {
                Ok(()) => Ok(()),
                // Benign race: a concurrent invocation (or `Listener::bind`'s own bootstrap,
                // for `run_serve_ws`) created it between the `symlink_metadata` above and this
                // `create` call.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// Parses spec §6.5 step 6's exact ready line — `hephaestus-daemon ready ws://IP:PORT\n` —
/// back into the `SocketAddr` [`Listener::local_addr`] resolved. Anything else (wrong prefix,
/// an address that fails to parse) is `None`; a byte-perfect line is [`print_ready_line`]'s own
/// contract, so anything else reaching here is already the failure [`spawn_daemon`] reports
/// through the log tail, not something this function tries to explain.
fn parse_ready_line(line: &str) -> Option<SocketAddr> {
    line.trim_end_matches('\n')
        .strip_prefix(READY_LINE_PREFIX)?
        .parse()
        .ok()
}

/// The last few KiB of `path`, for [`SpawnError::Died`] (spec §8.5: "tailing it into the error
/// is strictly better [than pointing at the log directory] and costs a `read_to_string` of the
/// last few KiB"). Reads the whole file rather than seeking — a fresh daemon's log at this
/// point is at most a handful of `eprintln!`s, nowhere near large enough for a seek to matter —
/// and a read failure becomes a short, honest note instead of propagating and hiding the exit
/// status the caller already has.
fn tail_of_log(path: &Path) -> String {
    // PROVENANCE: spec §8.5 says "the last few KiB"; one page comfortably holds a fresh
    // daemon's own startup log (a handful of `eprintln!` lines at most).
    const TAIL_BYTES: usize = 4096;
    match std::fs::read_to_string(path) {
        Ok(contents) if contents.len() > TAIL_BYTES => {
            let start = contents.len() - TAIL_BYTES;
            let start = (start..=contents.len())
                .find(|&i| contents.is_char_boundary(i))
                .unwrap_or(contents.len());
            contents[start..].to_string()
        }
        Ok(contents) => contents,
        Err(e) => format!("(could not read {}: {e})", path.display()),
    }
}

// ---------------------------------------------------------------------------------------
// `hephaestus gui` (gateway-crate.md §8.2, §6.5, §5.6; plan Task 15).
// ---------------------------------------------------------------------------------------

/// Recognizes a lost `hard_link` race by the CHILD'S OWN EXIT CODE (spec §6.5's client loop) —
/// never by string-matching its stderr, which is what jcode does
/// (`server_start_matches_existing_server`, `socket.rs:380-434`) and this plan explicitly
/// refuses to copy: a distinct exit code costs nothing and cannot drift the way a matched
/// substring can. `EXIT_DAEMON_EXISTS` is the very code `run_serve_ws` returns on
/// `GatewayError::DaemonExists` (spec §6.5 step 3) — this reads the loser's side of the same
/// race. A status this process could not even determine (`None` — e.g. the child died by
/// signal) is never read as a lost race: that is a genuine, unexplained death, spec §6.5's
/// plain `Died(log_tail)` arm.
fn lost_the_start_race(status: Option<ExitStatus>) -> bool {
    status.and_then(|status| status.code())
        == Some(i32::from(hephaestus_gateway::config::EXIT_DAEMON_EXISTS))
}

/// spec §6.5's client-side discover-or-start loop, in Amendment A21's corrected shape:
/// `discover` returns `Result<Discovery, RegistryError>`, not `Discovery` bare, so this matches
/// on BOTH levels rather than the plan's own pseudocode, which the plan states is illustrative
/// and `Result`-free. Bounded at `DISCOVERY_ATTEMPTS` (spec §6.5) and sleepless (Global
/// Constraint 15): every wait is [`spawn_daemon`]'s own deadlined channel read, never a timer
/// in this loop.
///
/// `discover`/`remove_if_unchanged`/`spawn` are injected rather than this function calling
/// `hephaestus_gateway::registry`/[`spawn_daemon`] directly, so a test can drive an exact,
/// canned `Discovery` sequence with no real registry directory and no real spawned process
/// (this task's own "decision table" tests, below) — [`run_gui`] is the only production caller,
/// and binds all three to the real registry and [`spawn_daemon`].
///
/// `log_retry` is spec §16 Q5's instrumentation, not its fix: `DISCOVERY_ATTEMPTS` exists only
/// because a daemon that loses the `hard_link` race exits without telling its parent the
/// winner's endpoint (spec §11's `PROVENANCE: NONE.`) — the real fix needs the loser to read
/// the winner's record, which is exactly the kind of freshly-written-by-another-process read
/// §6.4's compare-and-delete discipline exists to be wary of, so it is not done here (see this
/// task's own report). This closure is called once per attempt that does NOT terminate the
/// loop, naming the attempt number and why, so a maintainer scanning stderr across many real
/// invocations can answer "how often does this loop need more than one attempt" empirically;
/// [`run_gui`] binds it to `eprintln!` — stderr, never stdout, which spec §8.2 reserves for the
/// URL alone.
fn discover_or_start(
    cwd: &str,
    db: &str,
    mut discover: impl FnMut() -> Result<Discovery, RegistryError>,
    mut remove_if_unchanged: impl FnMut(&[u8]) -> Result<(), RegistryError>,
    mut spawn: impl FnMut() -> Result<SocketAddr, SpawnError>,
    mut log_retry: impl FnMut(u32, &str),
) -> Result<DaemonRecord, String> {
    for attempt in 0..hephaestus_gateway::config::DISCOVERY_ATTEMPTS {
        match discover() {
            Ok(Discovery::Live(record)) => return Ok(record),
            Ok(Discovery::Foreign(record)) => {
                // state-dir.md §3.3 (replacing the A38 key-collision note, retired with
                // gateway-crate.md §16 Q11: the key is hashed now, so a Foreign record for
                // ANOTHER folder is a 64-bit hash collision or a hand-planted file, and the
                // message already names both folders). The shape that got MORE common is the
                // other way this variant is reached (spec §6.5): the SAME folder on another
                // database — a user following state-dir.md §6's notice alternates `--db
                // ./hephaestus.db` with the default. That is this folder's own daemon, not a
                // stranger's, so say so and name what to do. Behaviour is unchanged: an immediate
                // refusal, nothing deleted, nothing spawned.
                let note = if record.cwd == cwd {
                    format!(
                        " (it is this folder's own daemon, on another database: run with --db \
                         {} to attach to it, or stop pid {} first)",
                        record.db, record.pid
                    )
                } else {
                    String::new()
                };
                return Err(format!(
                    "a daemon is already registered for this project directory, but for a \
                     different project: we are {cwd:?} (db {db:?}), the registered entry is \
                     {:?} (db {:?}){note} — refusing to overwrite it; nothing was changed",
                    record.cwd, record.db
                ));
            }
            Ok(Discovery::Stale { raw, .. }) => {
                log_retry(attempt, "stale registry entry; removing it and retrying");
                remove_if_unchanged(&raw)
                    .map_err(|e| format!("removing the stale registry entry: {e}"))?;
            }
            Ok(Discovery::Absent) => match spawn() {
                Ok(_addr) => {
                    // The ready line carries only the address, never the secret (spec §6.5
                    // step 6) — re-read the registry to get the record `browser_url` needs.
                    return match discover() {
                        Ok(Discovery::Live(record)) => Ok(record),
                        Ok(other) => Err(format!(
                            "started a daemon for {cwd:?} but its registry entry did not read \
                             back as live: {other:?}"
                        )),
                        Err(e) => Err(format!(
                            "re-reading the registry after starting a daemon: {e}"
                        )),
                    };
                }
                Err(SpawnError::Died { status, .. }) if lost_the_start_race(status) => {
                    log_retry(attempt, "lost the daemon-start race; retrying");
                }
                Err(e) => return Err(e.to_string()),
            },
            Err(RegistryError::Corrupt { raw, .. }) => {
                log_retry(attempt, "corrupt registry entry; removing it and retrying");
                remove_if_unchanged(&raw)
                    .map_err(|e| format!("removing the corrupt registry entry: {e}"))?;
            }
            Err(other) => return Err(other.to_string()),
        }
    }
    Err(format!(
        "could not reach or start a daemon for {cwd} after {} attempts",
        hephaestus_gateway::config::DISCOVERY_ATTEMPTS
    ))
}

/// Builds spec §5.6/§8.2's browser URL from a live daemon's registry record: `http://HOST:PORT/
/// #k=<64 hex>`. Built by direct string formatting rather than through any URL crate (none is
/// an allowed dependency — gateway plan Global Constraint 9), which also means there is no
/// intermediate "add a query parameter" step for a future change to slip the secret into by
/// accident: the fragment is the ONLY thing ever appended after the base URL.
///
/// The secret rides the fragment, never the path or query (spec §5.6): it is never sent to the
/// server, never lands in an access log, and never rides a `Referer`. `record.endpoint` is
/// always `ws://{addr}` — `Listener::bind`'s own construction (`crates/gateway/src/lib.rs`) —
/// so stripping the `ws://` prefix and reusing the rest verbatim as the URL's authority is
/// exact, not a reparse.
fn browser_url(record: &DaemonRecord) -> Result<String, String> {
    let authority = record.endpoint.strip_prefix("ws://").ok_or_else(|| {
        format!(
            "the registry record's endpoint {:?} is not a ws://HOST:PORT URL",
            record.endpoint
        )
    })?;
    Ok(format!("http://{authority}/#k={}", record.secret))
}

/// mcp-plan.md Task 12, Amendment 4: the message `run_gui`/`run_attach` print when they attach
/// to a daemon that predates this invocation (`spawn` never ran) WITH `--mcp-config` set —
/// `None` when the flag was not given, so there is nothing to warn about. This is the exact gap
/// gateway-crate.md §16 Q12 already records for `--config` ("an attaching client's `--config` is
/// silently ignored when a daemon is already running, because `DaemonRecord` carries `db` but
/// not `config`") — `--mcp-config` joins it and raises the stakes (an ignored MCP config is a
/// *permission* surface, not a provider-selection one) — so v1's answer, ruled by mcp.md §4 and
/// recorded in `docs/plans/mcp-plan.md`'s Amendment 4, is a printed warning naming the gap
/// rather than a silent ignore, which is honest without being a fix: the real fix needs
/// `DaemonRecord` to carry the config paths at all, owed to whichever item next touches that
/// record (Amendment 4's own text).
///
/// Split from the `eprintln!` call sites as a pure message builder — the coordinator's own
/// note on this task: "a unit test on the message builder is fine" — rather than a full
/// integration test spinning up a real daemon.
fn mcp_config_ignored_warning(mcp_config_flag: Option<&Path>) -> Option<String> {
    let path = mcp_config_flag?;
    Some(format!(
        "hephaestus: attaching to an already-running daemon — --mcp-config {} was NOT applied \
         (the daemon serves whatever MCP config it started with; gateway-crate.md §16 Q12, \
         widened by mcp-plan.md Task 12); kill the daemon and run `hephaestus` again to start \
         a fresh one that reads this file",
        path.display()
    ))
}

/// The platform opener spec §8.2 names: `open` on macOS, `xdg-open` everywhere else this crate
/// ships (v1 is Unix-only, CLAUDE.md). Never invoked when `--no-open` is set —
/// [`opener_invocation`] is the gate.
#[cfg(target_os = "macos")]
const OPENER: &str = "open";
#[cfg(not(target_os = "macos"))]
const OPENER: &str = "xdg-open";

/// Whether [`run_gui`] should hand `url` to the platform opener, and what it would run if so
/// (spec §8.2) — split from the actual `Command::spawn` so a test can pin that `--no-open`
/// produces NO invocation at all, without spawning a real process (this task's test 5; there is
/// no process-mocking crate in this crate's dependency allowlist, and no real browser in a test
/// environment either).
fn opener_invocation(url: &str, no_open: bool) -> Option<(&'static str, String)> {
    if no_open {
        None
    } else {
        Some((OPENER, url.to_string()))
    }
}

/// `hephaestus gui [--db PATH] [--config PATH] [--no-open]` (gateway-crate.md §8.2): discover or
/// start a daemon for THIS project directory (spec §6.5), then print
/// `http://127.0.0.1:PORT/#k=<64 hex>` to stdout and hand it to the platform opener —
/// `--no-open` prints only. The URL always reaches stdout first, opener success or not (spec
/// §8.2: "a failed opener leaves the user something to paste").
fn run_gui(args: &[String]) -> ExitCode {
    let cwd = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = cwd.to_string_lossy().into_owned();
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("resolving the current executable: {e}");
            return ExitCode::FAILURE;
        }
    };
    let config_flag = config_path(args);
    let mcp_config_flag = mcp_config_path(args);
    // auto-mode-plan.md Task 13: validated before `discover_or_start` runs at all, the same
    // "a typo must never [do the expensive thing]" discipline `run_serve`/`run_serve_ws` apply
    // to `--listen` — this parent never checks `check_start_mode` itself (the spawned child,
    // if one is spawned, does that through its own `run_serve_ws` -> `server_for`, and a
    // refused child surfaces through `SpawnError::Died`'s log tail exactly like any other
    // startup failure `discover_or_start`'s `Died` arm already reports).
    let permission_mode = match permission_mode_flag(args) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // state-dir.md §5-§6: the database comes from the one resolver, and the legacy notice — if
    // one applies — goes to stderr only, so stdout stays exactly one URL line. After the argv
    // validation above, so a refused invocation prints no notice. `gui` only COMPUTES the
    // default and passes it down as `--db <db_abs>` to the daemon it spawns, which prepares the
    // folder itself: this creates nothing (state-dir.md §4).
    let db = resolve_db_with_notice(db_flag(args), &state_dir, &cwd, &cwd_string);
    let db_abs = absolute_path(&cwd, db.path());
    let db_string = db_abs.to_string_lossy().into_owned();
    let log_path = state_dir
        .join("daemons")
        .join(format!("{}.log", registry::key_for_cwd(&cwd_string)));

    // mcp-plan.md Task 12, Amendment 4: tracks whether `spawn` below actually ran, so the
    // attach-time warning fires ONLY when we are attaching to a daemon that predates this
    // invocation — see this function's own use of it, just below, and `run_attach`'s twin.
    let spawned = std::cell::Cell::new(false);
    let record = discover_or_start(
        &cwd_string,
        &db_string,
        || registry::discover(&state_dir, &cwd_string, &db_string),
        |raw| registry::remove_if_unchanged(&state_dir, &cwd_string, raw),
        || {
            spawned.set(true);
            spawn_daemon(
                &exe,
                &db_abs,
                config_flag.as_deref(),
                mcp_config_flag.as_deref(),
                None,
                permission_mode,
                &log_path,
            )
        },
        // Q5 instrumentation (spec §11, §16 — `DISCOVERY_ATTEMPTS`' `PROVENANCE: NONE.`):
        // stderr only, never stdout, so it can never be mistaken for the URL a script captures.
        |attempt, reason| eprintln!("hephaestus gui: attempt {attempt}: {reason}"),
    );

    let record = match record {
        Ok(record) => record,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // mcp-plan.md Task 12: `spawn_daemon` (above) already forwarded `--mcp-config` when IT
    // started the daemon — this only fires for the OTHER path, attaching to one that was
    // already running before this invocation, where the flag had no way to reach it at all.
    if !spawned.get()
        && let Some(warning) = mcp_config_ignored_warning(mcp_config_flag.as_deref())
    {
        eprintln!("{warning}");
    }
    // auto-mode-plan.md Task 13: same recorded gap, one flag over.
    if !spawned.get()
        && let Some(warning) = permission_mode_ignored_warning(permission_mode)
    {
        eprintln!("{warning}");
    }

    let url = match browser_url(&record) {
        Ok(url) => url,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // stdout, and ONLY the URL (spec §8.2): "the URL goes to stdout so a failed opener leaves
    // the user something to paste."
    println!("{url}");

    if let Some((program, arg)) = opener_invocation(&url, no_open_flag(args))
        && let Err(e) = Command::new(program)
            .arg(&arg)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    {
        eprintln!(
            "could not open a browser automatically ({program}): {e}; open the URL above by hand"
        );
    }

    ExitCode::SUCCESS
}

/// `hephaestus repl [--db PATH] [--config PATH]`: the whole topology
/// (docs/design/cli-crate.md §2).
///
/// 1. Prepares this folder's state directory (`state::ensure_project_dir`), resolves the database
///    (`state::resolve_db`, printing state-dir.md §6's legacy notice on stderr when one applies)
///    and opens the `SessionStore`, in that order (state-dir.md §5) — the banner still prints
///    first.
/// 2. Loads the config on this (main) thread (`load_config`, then `load_mcp_and_report` —
///    mcp-plan.md Task 12) — any parse error, or a failure opening the MCP approval pin store,
///    is reported and exits here, before any pipe or thread exists to clean up.
/// 3. Two `std::io::pipe()` pairs: A client→server, B server→client.
/// 4. Builds the real `Server` on this same (main) thread (`server_for`, provider-wiring plan
///    Task 4; mcp-plan.md Task 12 made this fallible, which is why it now runs BEFORE the thread
///    rather than inside its closure — the closure just moves the already-built `Server` in and
///    calls `serve`), then spawns the server thread running `serve` over pipe A's read end /
///    pipe B's write end.
/// 5. Builds a `Connection` over pipe B's read end / pipe A's write end, hands off to
///    `repl::handshake` then `repl::run` over `stdin()`/`stdout()`.
/// 6. On `quit` or stdin EOF: drops the client's writer (pipe A's write end), which EOFs the
///    server's reader and lets `serve` return; joins the thread.
fn run_repl(
    db_flag: Option<PathBuf>,
    config_flag: Option<PathBuf>,
    mcp_config_flag: Option<PathBuf>,
    permission_mode: Option<PermissionMode>,
) -> ExitCode {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");

    let workspace = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = workspace.to_string_lossy().into_owned();
    if let Err(e) = state::ensure_project_dir(&state_dir, &cwd_string) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let db = resolve_db_with_notice(db_flag, &state_dir, &workspace, &cwd_string);
    let store = match open_store(db.path()) {
        Ok(store) => store,
        Err(code) => return code,
    };

    let cfg = match load_config(config_flag.as_deref(), permission_mode) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mcp = match load_mcp_and_report(&workspace, &state_dir, mcp_config_flag.as_deref()) {
        Ok(mcp) => mcp,
        Err(code) => return code,
    };
    let hooks_config = match load_hooks_and_report(&state_dir) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let mut server = match server_for(
        store,
        cfg,
        workspace,
        state::eviction_dir(&state_dir, &cwd_string),
        mcp,
        state_dir.join("mcp-approvals.json"),
        hooks_config,
        permission_mode,
    ) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let (a_read, a_write) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            eprintln!("failed to create pipe: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (b_read, b_write) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            eprintln!("failed to create pipe: {e}");
            return ExitCode::FAILURE;
        }
    };

    // The single `std::thread::spawn` in this crate (Global Constraint 7): the server, running
    // exactly the `serve` loop it would run out of process, on the far end of both pipes. The
    // already-built `server` moves in; the closure only runs the loop, never touches argv/env/fs
    // itself.
    let server_thread =
        std::thread::spawn(move || serve(&mut server, BufReader::new(a_read), b_write));

    let mut conn = Connection::new(BufReader::new(b_read), a_write);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    let capabilities = match repl::handshake(&mut conn, &mut out) {
        Ok(capabilities) => capabilities,
        Err(e) => {
            eprintln!("handshake failed: {e}");
            return shut_down(conn, server_thread, ExitCode::FAILURE);
        }
    };

    let mut state = ReplState::new(capabilities);
    let clock = ReplClock;
    let stdin = std::io::stdin();
    let result = repl::run(&mut conn, &mut state, &clock, stdin.lock(), &mut out);

    let exit = match &result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    };
    shut_down(conn, server_thread, exit)
}

/// `hephaestus tui [--db PATH] [--config PATH] [--continue]`: the `repl` topology verbatim
/// (tui-crate.md §7) — same store, same config loading, same two pipes, same server thread —
/// with `hephaestus_tui::run` in the REPL's seat. `--continue` is passed through as
/// `RunOptions` (tui-crate.md §5 (v2)); the model roster is no longer this binary's to
/// resolve — since Task 10, `hephaestus_tui::run` fetches it itself via `models/list`, the
/// same way every other client would (spec §4.1's Ruling D1; tui-crate.md §12 Q6, amended).
/// The TUI performs its own handshake, owns the terminal (raw mode + alternate screen),
/// and on return has already restored the terminal and dropped the write half — which EOFs
/// the server's reader exactly as `shut_down` does — so all that is left here is joining
/// the server thread.
///
/// Ordering matters: `load_config` (and, mcp-plan.md Task 12, `load_mcp_and_report`) run
/// BEFORE `hephaestus_tui::run` takes the terminal, so their stderr hints ("no provider
/// configured", a parse error, a disabled MCP server) print onto a normal screen, not into
/// raw mode / the alternate screen.
///
/// state-dir.md §5: the folder's state directory is prepared and the database resolved BEFORE the
/// store opens (canonical cwd → state directory → `state::ensure_project_dir` →
/// `state::resolve_db` → the legacy notice → `open_store`). The notice is one more such stderr
/// line: it prints just before the TUI takes the alternate screen and is visible again on exit
/// (state-dir.md §6's accepted gap).
fn run_tui(
    db_flag: Option<PathBuf>,
    config_flag: Option<PathBuf>,
    mcp_config_flag: Option<PathBuf>,
    continue_session: bool,
    permission_mode: Option<PermissionMode>,
) -> ExitCode {
    let workspace = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = workspace.to_string_lossy().into_owned();
    if let Err(e) = state::ensure_project_dir(&state_dir, &cwd_string) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    let db = resolve_db_with_notice(db_flag, &state_dir, &workspace, &cwd_string);
    let store = match open_store(db.path()) {
        Ok(store) => store,
        Err(code) => return code,
    };

    let cfg = match load_config(config_flag.as_deref(), permission_mode) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mcp = match load_mcp_and_report(&workspace, &state_dir, mcp_config_flag.as_deref()) {
        Ok(mcp) => mcp,
        Err(code) => return code,
    };
    let hooks_config = match load_hooks_and_report(&state_dir) {
        Ok(config) => config,
        Err(code) => return code,
    };
    let mut server = match server_for(
        store,
        cfg,
        workspace,
        state::eviction_dir(&state_dir, &cwd_string),
        mcp,
        state_dir.join("mcp-approvals.json"),
        hooks_config,
        permission_mode,
    ) {
        Ok(server) => server,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let (a_read, a_write) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            eprintln!("failed to create pipe: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (b_read, b_write) = match std::io::pipe() {
        Ok(pipe) => pipe,
        Err(e) => {
            eprintln!("failed to create pipe: {e}");
            return ExitCode::FAILURE;
        }
    };

    // The crate's one server thread (Global Constraint 7; the TUI's own two threads —
    // reader and input — are spawned inside `hephaestus_tui::run`, tui-crate.md §3). The
    // already-built `server` (`server_for`, provider-wiring plan Task 4; mcp-plan.md Task 12
    // made it fallible, hence built here rather than inside the closure, exactly as `run_repl`
    // now does too) moves in; the closure only runs the loop.
    let server_thread =
        std::thread::spawn(move || serve(&mut server, BufReader::new(a_read), b_write));

    let exit = match hephaestus_tui::run(
        BufReader::new(b_read),
        a_write,
        hephaestus_tui::RunOptions { continue_session },
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    };
    join_server(server_thread, exit)
}

/// spec §8.3's version-gate failure-table row: whether `record`'s recorded protocol/schema
/// versions match THIS build's own constants (`hephaestus_protocol::PROTOCOL_VERSION`,
/// `hephaestus_events::SCHEMA_VERSION`) — cited from the crates that own them, never as a
/// literal, per the coordinator's own instruction on this task. Split out as a pure decision
/// (record in, refusal text out) so a test can drive it directly against a hand-built
/// `DaemonRecord`, the same "decision, not IO" shape as `lost_the_start_race`/`browser_url`
/// above; [`run_attach`] is the only production caller, and calls this BEFORE
/// `client::connect` ever runs — the reason `DaemonRecord` carries both versions at all (§6.2).
fn version_gate(record: &DaemonRecord) -> Result<(), String> {
    if record.protocol_version != hephaestus_protocol::PROTOCOL_VERSION {
        return Err(format!(
            "the daemon for this project speaks protocol version {}, this build speaks {} — \
             refusing to attach before opening a socket; kill the daemon (its pid is {}) and \
             run `hephaestus` again to start a fresh one",
            record.protocol_version,
            hephaestus_protocol::PROTOCOL_VERSION,
            record.pid
        ));
    }
    if record.schema_version != hephaestus_events::SCHEMA_VERSION {
        return Err(format!(
            "the daemon for this project uses event schema version {}, this build uses {} — \
             refusing to attach before opening a socket; kill the daemon (its pid is {}) and \
             run `hephaestus` again to start a fresh one",
            record.schema_version,
            hephaestus_events::SCHEMA_VERSION,
            record.pid
        ));
    }
    Ok(())
}

/// Bare `hephaestus [--db PATH] [--config PATH] [--continue]` with no `--no-daemon`
/// (gateway-crate.md §8.3, gui.md §8 item 6, plan Task 18): discover or start a daemon for THIS
/// project directory — Task 15's exact loop, `discover_or_start`, called with the same shape
/// `run_gui` calls it with, below — refuse before connecting if its recorded protocol/schema
/// version does not match this build's ([`version_gate`]), then hand `client::connect`'s socket
/// to `hephaestus_tui::run` UNCHANGED from how `run_tui` hands it two pipes: same
/// `RunOptions`, same match on the `Result`. That `run` needs no change at all to accept a
/// socket instead of a pipe is this task's own measurement (tui-crate.md §2.1's transport
/// abstraction) — see this task's report for the confirmation that `crates/tui/` is untouched.
///
/// Unlike `run_tui`/`run_repl`, this function opens no `SessionStore` and spawns no server
/// thread of its own: the daemon (found or started) owns those, in its own process, exactly as
/// `run_gui` never opens one either.
fn run_attach(args: &[String]) -> ExitCode {
    let cwd = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let cwd_string = cwd.to_string_lossy().into_owned();
    let state_dir = match resolve_state_dir() {
        Ok(dir) => dir,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("resolving the current executable: {e}");
            return ExitCode::FAILURE;
        }
    };
    let config_flag = config_path(args);
    let mcp_config_flag = mcp_config_path(args);
    // auto-mode-plan.md Task 13: `run_gui`'s own validate-before-discover, ported verbatim.
    let permission_mode = match permission_mode_flag(args) {
        Ok(mode) => mode,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    // state-dir.md §5-§6: `run_gui`'s own resolution, ported verbatim — the one resolver, the
    // legacy notice on stderr (after the validation above, so a refused invocation prints none),
    // `db_abs` from the choice, and nothing created: the daemon this spawns, if it spawns one,
    // prepares the folder itself from the explicit `--db <db_abs>` it is handed (state-dir.md §4).
    let db = resolve_db_with_notice(db_flag(args), &state_dir, &cwd, &cwd_string);
    let db_abs = absolute_path(&cwd, db.path());
    let db_string = db_abs.to_string_lossy().into_owned();
    let log_path = state_dir
        .join("daemons")
        .join(format!("{}.log", registry::key_for_cwd(&cwd_string)));

    // mcp-plan.md Task 12, Amendment 4: `run_gui`'s own tracking cell, ported verbatim.
    let spawned = std::cell::Cell::new(false);
    // The exact call shape `run_gui` uses (coordinator instruction: port it, don't reinvent).
    let record = discover_or_start(
        &cwd_string,
        &db_string,
        || registry::discover(&state_dir, &cwd_string, &db_string),
        |raw| registry::remove_if_unchanged(&state_dir, &cwd_string, raw),
        || {
            spawned.set(true);
            spawn_daemon(
                &exe,
                &db_abs,
                config_flag.as_deref(),
                mcp_config_flag.as_deref(),
                None,
                permission_mode,
                &log_path,
            )
        },
        |attempt, reason| eprintln!("hephaestus: attempt {attempt}: {reason}"),
    );

    let record = match record {
        Ok(record) => record,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    // mcp-plan.md Task 12: the gateway-crate.md §16 Q12 gap, widened — an already-running
    // daemon (this invocation did not just spawn it) never sees a freshly-passed
    // `--mcp-config` at all (`DaemonRecord` carries no config path, §16 Q12's own reason).
    if !spawned.get()
        && let Some(warning) = mcp_config_ignored_warning(mcp_config_flag.as_deref())
    {
        eprintln!("{warning}");
    }
    // auto-mode-plan.md Task 13: same recorded gap, one flag over.
    if !spawned.get()
        && let Some(warning) = permission_mode_ignored_warning(permission_mode)
    {
        eprintln!("{warning}");
    }

    if let Err(e) = version_gate(&record) {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }

    let secret = match Secret::from_registry_hex(&record.secret) {
        Some(secret) => secret,
        None => {
            eprintln!(
                "the registry record's secret for {cwd_string:?} did not decode as valid hex"
            );
            return ExitCode::FAILURE;
        }
    };

    let (reader, writer) = match client::connect(&record.endpoint, &secret) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };

    let continue_session = continue_flag(args);
    match hephaestus_tui::run(
        reader,
        writer,
        hephaestus_tui::RunOptions { continue_session },
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // spec §8.3's "daemon dies mid-session" row: the read half EOFs, the TUI's own
            // reader thread sends `AppEvent::ServerClosed`, `run` returns — same as a closed
            // pipe today, "report and exit", no automatic reconnect in v1.
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Drops the client's writer half (EOFs the server's reader, letting `serve` return), joins
/// the server thread, and folds any failure on that side into `exit` without ever masking a
/// `repl::run` failure that already set it to `ExitCode::FAILURE`.
fn shut_down<R, W>(
    conn: Connection<R, W>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
    exit: ExitCode,
) -> ExitCode
where
    R: std::io::BufRead,
    W: std::io::Write,
{
    drop(conn);
    join_server(server_thread, exit)
}

/// The join half of `shut_down`, shared with `run_tui` (whose write half is dropped inside
/// `hephaestus_tui::run` rather than here): joins the server thread and folds any failure on
/// that side into `exit` without masking a client failure that already set it.
fn join_server(
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
    exit: ExitCode,
) -> ExitCode {
    match server_thread.join() {
        Ok(Ok(())) => exit,
        Ok(Err(e)) => {
            eprintln!("server thread error: {e}");
            ExitCode::FAILURE
        }
        Err(_) => {
            eprintln!("server thread panicked");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Test 5 (provider-wiring plan Task 4): the `--config PATH` argv scan, the same shape as
    /// `db_flag`'s. Lives here (not `tests/config.rs`) because `config_path` is private to this
    /// binary crate.
    #[test]
    fn config_flag_parsed_from_argv() {
        let args: Vec<String> = vec!["--config".to_string(), "/tmp/custom.toml".to_string()];
        assert_eq!(config_path(&args), Some(PathBuf::from("/tmp/custom.toml")));
    }

    /// No `--config` at all: `config_path` returns `None` — `config::load` owns the "what's the
    /// default file" decision, as `state::resolve_db` owns the database's.
    #[test]
    fn config_flag_absent_from_argv_is_none() {
        let args: Vec<String> = vec!["--db".to_string(), "./somewhere.db".to_string()];
        assert_eq!(config_path(&args), None);
    }

    /// `--config` as the trailing flag with no value: same "no valid value found" behavior as
    /// `db_flag`'s scan, since `rest.next()` returns `None`.
    #[test]
    fn config_flag_with_no_value_is_none() {
        let args: Vec<String> = vec!["--config".to_string()];
        assert_eq!(config_path(&args), None);
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    /// state-dir.md §5: `--db PATH` is a bare argv scan with NO default — `Some(path)` when the
    /// flag carries a value (passed through verbatim, a relative or `./`-prefixed value included),
    /// `None` for everything else. The default database is `state::resolve_db`'s to build, from
    /// the state directory and the canonical cwd, which no argv scan has.
    #[test]
    fn db_flag_reads_the_value_or_none() {
        assert_eq!(
            db_flag(&argv(&["--db", "/tmp/custom.db"])),
            Some(PathBuf::from("/tmp/custom.db"))
        );
        assert_eq!(
            db_flag(&argv(&["--db", "./hephaestus.db"])),
            Some(PathBuf::from("./hephaestus.db"))
        );
        assert_eq!(db_flag(&argv(&[])), None);
        assert_eq!(db_flag(&argv(&["--config", "c.toml"])), None);
        // A trailing `--db` with no value: no valid value found, so no `--db` at all.
        assert_eq!(db_flag(&argv(&["--db"])), None);
    }

    /// THE DEFAULT IS THE TUI (cli-crate.md §6, amended 2026-08-22): a bare invocation, and
    /// a flags-only one, run the coding agent. Nobody should have to type a verb to use the
    /// product — `claude` and `codex` do not ask for one either.
    #[test]
    fn a_bare_or_flags_only_invocation_runs_the_tui() {
        assert_eq!(parse_invocation(&argv(&[])), Invocation::Tui);
        assert_eq!(parse_invocation(&argv(&["--continue"])), Invocation::Tui);
        assert_eq!(parse_invocation(&argv(&["--db", "x.db"])), Invocation::Tui);
        assert_eq!(
            parse_invocation(&argv(&["--config", "c.toml", "--continue"])),
            Invocation::Tui
        );
        // The explicit alias keeps working — existing invocations and docs must not break.
        assert_eq!(parse_invocation(&argv(&["tui"])), Invocation::Tui);
        assert_eq!(
            parse_invocation(&argv(&["tui", "--continue"])),
            Invocation::Tui
        );
    }

    /// The other verbs are untouched by the default, and `--help` still wins over it.
    #[test]
    fn the_verbs_and_help_still_dispatch() {
        assert_eq!(parse_invocation(&argv(&["repl"])), Invocation::Repl);
        assert_eq!(parse_invocation(&argv(&["serve"])), Invocation::Serve);
        assert_eq!(parse_invocation(&argv(&["--help"])), Invocation::Help);
        assert_eq!(parse_invocation(&argv(&["-h"])), Invocation::Help);
    }

    /// Test 1 (plan Task 15): `gui` joins the verb table exactly like `repl`/`serve` did.
    #[test]
    fn gui_dispatches() {
        assert_eq!(parse_invocation(&argv(&["gui"])), Invocation::Gui);
        assert_eq!(
            parse_invocation(&argv(&["gui", "--no-open"])),
            Invocation::Gui
        );
    }

    /// websearch brief S4: `configure` joins the verb table like `gui` did, and its typo does not
    /// fall through to the default (it would open a UI instead of saving a key).
    #[test]
    fn configure_dispatches() {
        assert_eq!(
            parse_invocation(&argv(&["configure", "web-search"])),
            Invocation::Configure
        );
        assert_eq!(
            parse_invocation(&argv(&["configure", "web-search", "--status"])),
            Invocation::Configure
        );
        assert_eq!(
            parse_invocation(&argv(&["configure"])),
            Invocation::Configure
        );
        assert_eq!(
            parse_invocation(&argv(&["configur", "web-search"])),
            Invocation::Unknown("configur".to_string())
        );
    }

    /// A typo'd verb must NOT fall through to the default: silently opening a UI when the
    /// user asked for a server is the failure this arm exists to prevent.
    #[test]
    fn a_typoed_verb_is_an_error_not_the_default() {
        assert_eq!(
            parse_invocation(&argv(&["serv"])),
            Invocation::Unknown("serv".to_string())
        );
        assert_eq!(
            parse_invocation(&argv(&["chat", "--continue"])),
            Invocation::Unknown("chat".to_string())
        );
        // Test 1 (plan Task 15): `gui`'s own typo must land on `Unknown`, not silently on `Tui`
        // (it doesn't start with `-`) and not on `Gui` (it isn't the literal verb).
        assert_eq!(
            parse_invocation(&argv(&["guii"])),
            Invocation::Unknown("guii".to_string())
        );
    }

    /// The flag scans read the whole argv, so a leading verb is inert to them — the
    /// property that lets every call site pass `&args` with no slice offset.
    #[test]
    fn flag_scans_ignore_a_leading_verb() {
        assert_eq!(
            db_flag(&argv(&["repl", "--db", "a.db"])),
            Some(PathBuf::from("a.db"))
        );
        assert_eq!(
            db_flag(&argv(&["--db", "b.db"])),
            Some(PathBuf::from("b.db"))
        );
        // No `--db` is `None` whatever the verb: the default is `state::resolve_db`'s to build,
        // never an argv scan's (state-dir.md §5).
        assert_eq!(db_flag(&argv(&["repl"])), None);
        assert_eq!(
            config_path(&argv(&["serve", "--config", "c.toml"])),
            Some(PathBuf::from("c.toml"))
        );
        assert!(continue_flag(&argv(&["--continue"])));
        assert!(continue_flag(&argv(&["tui", "--continue"])));
        assert!(!continue_flag(&argv(&["repl"])));

        // Q1 (gateway-crate.md §8.4, §16 Q1), pinned rather than merely true: the four flags
        // this task adds read the whole argv exactly like `db_flag`/`config_path` do, so
        // `hephaestus repl --listen ws://…` accepts and silently ignores a flag that means
        // nothing on `repl` — the same pre-existing property this test already pins for
        // `--db`/`--continue`, now extended rather than left to become stale as the scan count
        // grows. See this task's report for Q1 surfaced to the maintainer; it is deliberately
        // NOT fixed here (cli-crate.md §4's decision, not gateway's).
        assert_eq!(
            listen_value(&argv(&["repl", "--listen", "ws://127.0.0.1:0"])),
            Some("ws://127.0.0.1:0".to_string())
        );
        assert_eq!(
            assets_dir(&argv(&["repl", "--assets", "web/dist"])),
            Some(PathBuf::from("web/dist"))
        );
        assert_eq!(
            dev_origin(&argv(&["repl", "--dev-origin", "http://localhost:5173"])),
            Some("http://localhost:5173".to_string())
        );
        assert_eq!(
            idle_shutdown_value(&argv(&["repl", "--idle-shutdown", "60"])),
            Some("60".to_string())
        );
        // Task 15's own flag: `hephaestus serve --no-open` accepts and silently ignores it,
        // same as every other flag/verb combination this test already pins.
        assert!(no_open_flag(&argv(&["serve", "--no-open"])));
        // Task 18's own flag: `hephaestus gui --no-daemon` accepts and silently ignores it too
        // (`--no-daemon` only means anything on the default Tui invocation's own dispatch, in
        // `main`, never inside this scan).
        assert!(no_daemon_flag(&argv(&["gui", "--no-daemon"])));
    }

    // -- `no_open_flag` (plan Task 15, spec §8.2) — boolean, same shape as `continue_flag` ---

    #[test]
    fn no_open_flag_true_when_present() {
        assert!(no_open_flag(&argv(&["--no-open"])));
        assert!(no_open_flag(&argv(&["gui", "--no-open"])));
    }

    #[test]
    fn no_open_flag_false_when_absent() {
        assert!(!no_open_flag(&argv(&["gui"])));
        assert!(!no_open_flag(&argv(&["--db", "x.db"])));
    }

    // -- `no_daemon_flag` (plan Task 18, gateway-crate.md §8.3) — boolean, same shape as
    // `no_open_flag`/`continue_flag` ----------------------------------------------------------

    #[test]
    fn no_daemon_flag_true_when_present() {
        assert!(no_daemon_flag(&argv(&["--no-daemon"])));
        assert!(no_daemon_flag(&argv(&["--continue", "--no-daemon"])));
    }

    #[test]
    fn no_daemon_flag_false_when_absent() {
        assert!(!no_daemon_flag(&argv(&[])));
        assert!(!no_daemon_flag(&argv(&["--db", "x.db"])));
    }

    // -- the four new flag scans (Task 14), in `config_path`'s own three-test shape ---------

    #[test]
    fn listen_flag_parsed_from_argv() {
        assert_eq!(
            listen_value(&argv(&["--listen", "ws://127.0.0.1:0"])),
            Some("ws://127.0.0.1:0".to_string())
        );
    }

    #[test]
    fn listen_flag_absent_from_argv_is_none() {
        assert_eq!(listen_value(&argv(&["--db", "x.db"])), None);
    }

    #[test]
    fn listen_flag_with_no_value_is_none() {
        assert_eq!(listen_value(&argv(&["--listen"])), None);
    }

    #[test]
    fn assets_flag_parsed_from_argv() {
        assert_eq!(
            assets_dir(&argv(&["--assets", "web/dist"])),
            Some(PathBuf::from("web/dist"))
        );
    }

    #[test]
    fn assets_flag_absent_from_argv_is_none() {
        assert_eq!(assets_dir(&argv(&["--db", "x.db"])), None);
    }

    #[test]
    fn assets_flag_with_no_value_is_none() {
        assert_eq!(assets_dir(&argv(&["--assets"])), None);
    }

    #[test]
    fn dev_origin_flag_parsed_from_argv() {
        assert_eq!(
            dev_origin(&argv(&["--dev-origin", "http://localhost:5173"])),
            Some("http://localhost:5173".to_string())
        );
    }

    #[test]
    fn dev_origin_flag_absent_from_argv_is_none() {
        assert_eq!(dev_origin(&argv(&["--db", "x.db"])), None);
    }

    #[test]
    fn dev_origin_flag_with_no_value_is_none() {
        assert_eq!(dev_origin(&argv(&["--dev-origin"])), None);
    }

    #[test]
    fn idle_shutdown_flag_parsed_from_argv() {
        assert_eq!(
            idle_shutdown_value(&argv(&["--idle-shutdown", "off"])),
            Some("off".to_string())
        );
    }

    #[test]
    fn idle_shutdown_flag_absent_from_argv_is_none() {
        assert_eq!(idle_shutdown_value(&argv(&["--db", "x.db"])), None);
    }

    #[test]
    fn idle_shutdown_flag_with_no_value_is_none() {
        assert_eq!(idle_shutdown_value(&argv(&["--idle-shutdown"])), None);
    }

    // -- test 2 (plan Task 14): no `--listen` still takes the stdio path, asserted on the
    // parsed endpoint since the topology itself is unchanged -------------------------------

    #[test]
    fn no_listen_flag_parses_to_the_stdio_endpoint() {
        assert_eq!(parse_listen(&argv(&[])), Ok(Endpoint::Stdio));
        assert_eq!(parse_listen(&argv(&["--db", "x.db"])), Ok(Endpoint::Stdio));
    }

    #[test]
    fn explicit_stdio_listen_parses_to_the_stdio_endpoint() {
        assert_eq!(
            parse_listen(&argv(&["--listen", "stdio://"])),
            Ok(Endpoint::Stdio)
        );
    }

    #[test]
    fn ws_listen_parses_to_the_ws_endpoint() {
        assert_eq!(
            parse_listen(&argv(&["--listen", "ws://127.0.0.1:0"])),
            Ok(Endpoint::Ws("127.0.0.1:0".parse().unwrap()))
        );
    }

    // -- `resolve_idle_shutdown`: GatewayConfig::idle_shutdown's own contract ---------------

    #[test]
    fn resolve_idle_shutdown_absent_is_the_default() {
        assert_eq!(
            resolve_idle_shutdown(None),
            Ok(Some(hephaestus_gateway::config::IDLE_SHUTDOWN))
        );
    }

    #[test]
    fn resolve_idle_shutdown_off_disables_it() {
        assert_eq!(resolve_idle_shutdown(Some("off")), Ok(None));
    }

    #[test]
    fn resolve_idle_shutdown_seconds_overrides_the_default() {
        assert_eq!(
            resolve_idle_shutdown(Some("60")),
            Ok(Some(Duration::from_secs(60)))
        );
    }

    #[test]
    fn resolve_idle_shutdown_garbage_is_an_error() {
        assert!(resolve_idle_shutdown(Some("banana")).is_err());
    }

    // -- `permission_mode_flag`/`resolve_default_mode`/`check_start_mode` (auto-mode-plan.md
    // Task 13) ---------------------------------------------------------------------------------

    #[test]
    fn permission_mode_flag_parsed_from_argv() {
        assert_eq!(permission_mode_flag(&argv(&[])), Ok(None));
        assert_eq!(
            permission_mode_flag(&argv(&["--permission-mode", "ask"])),
            Ok(Some(PermissionMode::Ask))
        );
        assert_eq!(
            permission_mode_flag(&argv(&["--permission-mode", "plan"])),
            Ok(Some(PermissionMode::Plan))
        );
        assert_eq!(
            permission_mode_flag(&argv(&["--permission-mode", "auto"])),
            Ok(Some(PermissionMode::Auto))
        );
        assert!(permission_mode_flag(&argv(&["--permission-mode", "banana"])).is_err());
    }

    /// Review fix (Task 9c): `--permission-mode=auto`, the `=value` form, must parse exactly
    /// like the two-argv form — before this fix it compared unequal to the bare
    /// `"--permission-mode"` literal and fell through to `Ok(None)`, silently discarding Auto.
    #[test]
    fn permission_mode_flag_accepts_equals_form() {
        assert_eq!(
            permission_mode_flag(&argv(&["--permission-mode=auto"])),
            Ok(Some(PermissionMode::Auto))
        );
        assert_eq!(
            permission_mode_flag(&argv(&["--permission-mode=ask"])),
            Ok(Some(PermissionMode::Ask))
        );
        assert!(permission_mode_flag(&argv(&["--permission-mode=banana"])).is_err());
    }

    /// Review fix (Task 9c): a trailing `--permission-mode` with nothing after it is a usage
    /// error, not `Ok(None)` — before this fix the missing-value case was indistinguishable from
    /// the flag never having been passed at all.
    #[test]
    fn permission_mode_flag_trailing_with_no_value_is_an_error() {
        assert!(permission_mode_flag(&argv(&["--permission-mode"])).is_err());
    }

    /// A minimal, real `AgentConfig` TOML — `toml::from_str`, not a hand-built struct literal
    /// (`PermissionConfig` is `core`'s own type, not re-exported by `hephaestus_server`, and
    /// `cli` may not depend on `core` directly, `scripts/check_boundaries.py`) — with
    /// `[permission] default_mode = "auto"` set, for [`default_mode_read_from_config`] and
    /// [`flag_beats_config_beats_default`] to resolve against.
    fn config_with_default_mode_auto() -> AgentConfig {
        toml::from_str(
            "[provider]\ndialect = \"openai\"\nbase_url = \"http://127.0.0.1:11434\"\n\
             model = \"m\"\n\n[permission]\ndefault_mode = \"auto\"\n",
        )
        .expect("valid TOML")
    }

    #[test]
    fn default_mode_read_from_config() {
        let cfg = config_with_default_mode_auto();
        assert_eq!(
            resolve_default_mode(None, Some(&cfg)),
            Some(PermissionMode::Auto)
        );
    }

    #[test]
    fn flag_beats_config_beats_default() {
        let cfg = config_with_default_mode_auto();
        // The flag wins over the file.
        assert_eq!(
            resolve_default_mode(Some(PermissionMode::Plan), Some(&cfg)),
            Some(PermissionMode::Plan)
        );
        // Neither flag nor file: `None` — `Server::set_default_mode` is never called, leaving
        // the built-in `Ask` in force.
        assert_eq!(resolve_default_mode(None, None), None);
    }

    // -- `config_names_auto_mode`/`auto_mode_from_config_notice` (Task 9b review fix) ------------

    #[test]
    fn config_names_auto_mode_true_when_file_says_so_and_no_flag() {
        let cfg = config_with_default_mode_auto();
        assert!(config_names_auto_mode(Some(&cfg), None));
    }

    /// A `--permission-mode` flag is what actually decided the mode — even one that AGREES with
    /// the file must not be credited to it, or a later flag change would make the notice lie
    /// about where the OLD notice's mode came from.
    #[test]
    fn config_names_auto_mode_false_when_a_flag_was_passed() {
        let cfg = config_with_default_mode_auto();
        assert!(!config_names_auto_mode(
            Some(&cfg),
            Some(PermissionMode::Auto)
        ));
        assert!(!config_names_auto_mode(
            Some(&cfg),
            Some(PermissionMode::Ask)
        ));
    }

    #[test]
    fn config_names_auto_mode_false_without_a_config_or_with_a_non_auto_one() {
        assert!(!config_names_auto_mode(None, None));

        let plan_cfg: AgentConfig = toml::from_str(
            "[provider]\ndialect = \"openai\"\nbase_url = \"http://127.0.0.1:11434\"\n\
             model = \"m\"\n\n[permission]\ndefault_mode = \"plan\"\n",
        )
        .expect("valid TOML");
        assert!(!config_names_auto_mode(Some(&plan_cfg), None));
    }

    #[test]
    fn auto_mode_from_config_notice_names_the_file() {
        let notice = auto_mode_from_config_notice("./hephaestus.toml");
        assert!(notice.contains("./hephaestus.toml"), "{notice:?}");
        assert!(notice.to_lowercase().contains("auto"), "{notice:?}");
    }

    #[test]
    fn check_start_mode_refuses_auto_with_label() {
        let err = check_start_mode(
            Some(PermissionMode::Auto),
            Some("sandbox unenforced on this host".to_string()),
        )
        .expect_err("Auto on an unenforced host must be refused");
        assert!(
            err.contains("sandbox unenforced on this host"),
            "the refusal must name the label verbatim: {err:?}"
        );
    }

    #[test]
    fn check_start_mode_allows_auto_when_enforced() {
        assert_eq!(check_start_mode(Some(PermissionMode::Auto), None), Ok(()));
    }

    #[test]
    fn check_start_mode_allows_ask_on_unenforced_host() {
        assert_eq!(
            check_start_mode(
                Some(PermissionMode::Ask),
                Some("sandbox unenforced on this host".to_string())
            ),
            Ok(())
        );
    }

    #[test]
    fn spawn_daemon_argv_forwards_permission_mode() {
        let with_mode = spawn_daemon_argv(
            Path::new("/unused.db"),
            None,
            None,
            None,
            Some(PermissionMode::Auto),
        );
        assert_eq!(
            with_mode,
            vec![
                OsString::from("serve"),
                OsString::from("--listen"),
                OsString::from("ws://127.0.0.1:0"),
                OsString::from("--db"),
                OsString::from("/unused.db"),
                OsString::from("--permission-mode"),
                OsString::from("auto"),
            ]
        );

        let without_mode = spawn_daemon_argv(Path::new("/unused.db"), None, None, None, None);
        assert!(
            !without_mode.contains(&OsString::from("--permission-mode")),
            "absent --permission-mode must forward nothing: {without_mode:?}"
        );
    }

    // -- `absolute_path` ---------------------------------------------------------------------

    #[test]
    fn absolute_path_leaves_an_already_absolute_path_untouched() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("/already/absolute.db")),
            PathBuf::from("/already/absolute.db")
        );
    }

    #[test]
    fn absolute_path_joins_a_relative_path_onto_cwd() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("relative.db")),
            PathBuf::from("/cwd/relative.db")
        );
    }

    // S1 (adversarial review 2026-08-24): `.`/`..` normalization. Neither test above contains
    // either component, so they pinned nothing about this.

    #[test]
    fn absolute_path_normalizes_a_leading_current_dir_component() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("./x.db")),
            PathBuf::from("/cwd/x.db")
        );
    }

    #[test]
    fn absolute_path_normalizes_a_leading_parent_dir_component() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("../x.db")),
            PathBuf::from("/x.db")
        );
    }

    #[test]
    fn absolute_path_normalizes_an_interior_parent_dir_component() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("a/../b/x.db")),
            PathBuf::from("/cwd/b/x.db")
        );
    }

    /// The exact hazard S1 describes, re-pointed by state-dir.md §5. The default `--db` used to be
    /// the literal `./hephaestus.db`; the default is now an absolute path from
    /// `state::default_db_path`, but `--db ./hephaestus.db` is exactly what state-dir.md §6's
    /// notice tells a user to type — so S1's protection moves to that value. It must match what a
    /// caller who canonicalizes (or simply joins without the redundant `.`) computes, or
    /// `registry::discover`'s byte-for-byte `record.db != db` comparison
    /// (`crates/gateway/src/registry.rs`) classifies the daemon as `Foreign` — refused and
    /// never deleted — forever.
    #[test]
    fn absolute_path_of_the_legacy_db_flag_has_no_redundant_current_dir_component() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new("./hephaestus.db")),
            PathBuf::from("/cwd/hephaestus.db")
        );
    }

    #[test]
    fn absolute_path_root_parent_stays_root() {
        assert_eq!(
            absolute_path(Path::new("/"), Path::new("../x.db")),
            PathBuf::from("/x.db")
        );
    }

    // -- `resolve_state_dir_from` -------------------------------------------------------------

    #[test]
    fn resolve_state_dir_from_uses_an_absolute_heph_state_dir_verbatim() {
        assert_eq!(
            resolve_state_dir_from(Some("/abs/state".to_string()), Some("/home/x".to_string())),
            Ok(PathBuf::from("/abs/state"))
        );
    }

    #[test]
    fn resolve_state_dir_from_falls_back_to_home_when_heph_state_dir_is_absent() {
        assert_eq!(
            resolve_state_dir_from(None, Some("/home/x".to_string())),
            Ok(PathBuf::from("/home/x/.hephaestus"))
        );
    }

    /// S5 (adversarial review 2026-08-24): `std::env::var` returns `Ok("")` for a *set-but-
    /// empty* variable, not `Err` — before this fix that sailed past the `Ok(_)` branch and
    /// resolved to a cwd-relative path. An empty value must behave exactly like an unset one:
    /// fall back to `$HOME`.
    #[test]
    fn resolve_state_dir_from_treats_an_empty_heph_state_dir_as_unset() {
        assert_eq!(
            resolve_state_dir_from(Some(String::new()), Some("/home/x".to_string())),
            Ok(PathBuf::from("/home/x/.hephaestus"))
        );
    }

    /// The other half of S5: an empty `$HOME` must behave exactly like an unset one — a hard
    /// error, never a guessed fallback.
    #[test]
    fn resolve_state_dir_from_treats_an_empty_home_as_unset() {
        assert!(resolve_state_dir_from(None, Some(String::new())).is_err());
    }

    #[test]
    fn resolve_state_dir_from_both_absent_is_an_error() {
        assert!(resolve_state_dir_from(None, None).is_err());
    }

    /// The third S5 case: a non-empty but RELATIVE `HEPH_STATE_DIR` must be refused with a
    /// clear error naming the variable, never silently accepted as cwd-relative — the whole
    /// point of `$HEPH_STATE_DIR` is to say where the trust boundary lives, and "wherever this
    /// process happened to be started from" is not an answer to that.
    #[test]
    fn resolve_state_dir_from_rejects_a_relative_heph_state_dir() {
        let result =
            resolve_state_dir_from(Some("mystate".to_string()), Some("/home/x".to_string()));
        let err = result.expect_err("a relative HEPH_STATE_DIR must be rejected");
        assert!(err.contains("HEPH_STATE_DIR"), "{err:?}");
        assert!(err.contains("absolute"), "{err:?}");
    }

    /// state-dir.md §4's hardening — S5's reasoning one variable over: a non-empty but RELATIVE
    /// `$HOME` would put the default state directory, and now the database under it, at
    /// `./rel/home/.hephaestus/projects/…` — back inside whatever folder the process was started
    /// from, defeating the ruling that the project folder holds only files a human wrote.
    #[test]
    fn resolve_state_dir_from_rejects_a_relative_home() {
        let result = resolve_state_dir_from(None, Some("rel/home".to_string()));
        let err = result.expect_err("a relative HOME must be rejected");
        assert!(err.contains("HOME"), "{err:?}");
        assert!(err.contains("absolute"), "{err:?}");
        // An empty `HEPH_STATE_DIR` is "unset" (S5), so it falls through to the same refusal.
        assert!(resolve_state_dir_from(Some(String::new()), Some("rel/home".to_string())).is_err());
    }

    /// The other side of the same rule: `$HOME` is only consulted when `HEPH_STATE_DIR` is unset
    /// or empty, so a relative `$HOME` beside an absolute `HEPH_STATE_DIR` is not an error — the
    /// state directory never depended on it.
    #[test]
    fn resolve_state_dir_from_ignores_a_relative_home_when_heph_state_dir_is_set() {
        assert_eq!(
            resolve_state_dir_from(Some("/abs/state".to_string()), Some("rel/home".to_string())),
            Ok(PathBuf::from("/abs/state"))
        );
    }

    // -- `ready_line` / `parse_ready_line` (S3, adversarial review 2026-08-24) ----------------

    /// The round-trip S3 asks for: the REAL producer's output, fed through the REAL consumer,
    /// with no literal string duplicated in this test at all — both sides read
    /// `READY_LINE_PREFIX`, so there is nothing left here that could drift independently.
    #[test]
    fn parse_ready_line_round_trips_through_the_real_producer() {
        let addr: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        assert_eq!(parse_ready_line(&ready_line(addr)), Some(addr));
    }

    #[test]
    fn parse_ready_line_round_trips_an_ipv6_address() {
        let addr: SocketAddr = "[::1]:9".parse().unwrap();
        assert_eq!(parse_ready_line(&ready_line(addr)), Some(addr));
    }

    #[test]
    fn parse_ready_line_rejects_the_wrong_prefix() {
        assert_eq!(
            parse_ready_line("MUTATED-daemon ready ws://127.0.0.1:1\n"),
            None
        );
    }

    #[test]
    fn parse_ready_line_rejects_an_unparsable_address() {
        assert_eq!(
            parse_ready_line(&format!("{READY_LINE_PREFIX}not-an-address\n")),
            None
        );
    }

    #[test]
    fn parse_ready_line_rejects_an_empty_line() {
        assert_eq!(parse_ready_line(""), None);
    }

    // -- `sanitize_for_log` (S10, adversarial review 2026-08-24) -----------------------------

    #[test]
    fn sanitize_for_log_escapes_embedded_newlines() {
        let with_newline = "unsupported --listen URL `ws://evil\n[FAKE] daemon crashed`";
        let sanitized = sanitize_for_log(with_newline);
        assert!(
            !sanitized.contains('\n'),
            "a real newline must never survive: {sanitized:?}"
        );
        assert!(
            sanitized.contains("\\n"),
            "the escaped form should still be visible: {sanitized:?}"
        );
    }

    #[test]
    fn sanitize_for_log_caps_an_oversized_message() {
        let huge = "x".repeat(200_000);
        let sanitized = sanitize_for_log(&huge);
        assert!(
            sanitized.len() < huge.len(),
            "expected truncation: got {} bytes",
            sanitized.len()
        );
        assert!(sanitized.len() <= MAX_LOGGED_MESSAGE_BYTES + 64);
    }

    #[test]
    fn sanitize_for_log_leaves_an_ordinary_message_untouched() {
        let message = "unsupported --listen URL `ws://example.com:80`; expected `stdio://`";
        assert_eq!(sanitize_for_log(message), message);
    }

    // -- `spawn_daemon` (plan Task 14 test 6, spec §8.5) -------------------------------------

    /// A fresh, collision-free temp path for this test module's own throwaway files/dirs —
    /// mirrors `crates/cli/tests/end_to_end.rs`'s own `unique_temp_path` (no `tempfile`
    /// dependency, cli-crate.md §4's minimalism). Uniqueness comes from the process id, the
    /// wall clock, and a per-process atomic counter.
    fn unique_temp_path(label: &str) -> PathBuf {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let now_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is before the Unix epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "hephaestus-cli-main-{label}-{}-{now_ns}-{n}",
            std::process::id()
        ))
    }

    /// Test 6 (plan Task 14, spec §8.5): a failed start puts the child's REAL error in front
    /// of the user, not a generic "failed to start server". `current_exe()` inside a
    /// `#[cfg(test)]` unit test resolves to THIS test harness binary (`libtest`'s own argv
    /// parsing, not `main()` — verified empirically while designing this test), which cannot
    /// stand in for a real `hephaestus serve`, and `CARGO_BIN_EXE_hephaestus` is only set for
    /// `tests/*.rs` integration tests, not a bin target's own inline tests (also verified) —
    /// so this test isolates `spawn_daemon`'s OWN contract instead, with a tiny throwaway
    /// script standing in for "a daemon that dies before ever printing a ready line": whatever
    /// it writes to stderr must appear verbatim in the error `spawn_daemon` returns.
    /// `tests/end_to_end.rs`'s own tests 3-5 cover the real compiled binary end to end, where
    /// `CARGO_BIN_EXE_hephaestus` IS available.
    #[test]
    fn spawn_daemon_reports_the_childs_own_error_not_a_generic_message() {
        let dir = unique_temp_path("spawn-daemon-fail");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let script = dir.join("fake-daemon.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho distinctive-marker-1234 1>&2\nexit 7\n",
        )
        .expect("write fake daemon script");
        std::fs::set_permissions(
            &script,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
        )
        .expect("chmod script executable");

        let log_path = dir.join("fake.log");
        let result = spawn_daemon(
            &script,
            Path::new("/unused.db"),
            None,
            None,
            None,
            None,
            &log_path,
        );

        match result {
            Err(SpawnError::Died { log_tail, status }) => {
                assert!(
                    log_tail.contains("distinctive-marker-1234"),
                    "expected the child's real stderr in the error, not a generic message: \
                     {log_tail:?}"
                );
                assert!(
                    status.is_some(),
                    "the child's exit status should be recoverable"
                );
            }
            other => panic!("expected SpawnError::Died, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Bonus coverage for [`SpawnError::CouldNotStart`], the other half of `spawn_daemon`'s
    /// `Result`: an `exe` that does not exist at all must not panic or hang, and must be
    /// distinguishable from [`SpawnError::Died`] (there is no child, hence no log tail).
    #[test]
    fn spawn_daemon_reports_could_not_start_when_the_exe_does_not_exist() {
        let dir = unique_temp_path("spawn-daemon-no-exe");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let missing_exe = dir.join("does-not-exist");
        let log_path = dir.join("fake.log");

        let result = spawn_daemon(
            &missing_exe,
            Path::new("/unused.db"),
            None,
            None,
            None,
            None,
            &log_path,
        );
        assert!(
            matches!(result, Err(SpawnError::CouldNotStart(_))),
            "{result:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S4 (adversarial review 2026-08-24): a fresh machine's `HEPH_STATE_DIR` has no
    /// `daemons/` yet, and nothing except `Listener::bind` (inside the CHILD) used to create
    /// it — so `spawn_daemon`'s own log-file open, in the PARENT, ENOENT'd before the child was
    /// even spawned. This test's `dir` holds ONLY the fake-daemon script; `log_path` lives
    /// under a `state/daemons/` that does not exist anywhere on disk yet when `spawn_daemon` is
    /// called, reproducing the first-run shape exactly (`PROBE firstrun:
    /// Err(CouldNotStart("opening .../daemons/somekey.log: No such file or directory"))`).
    #[test]
    fn spawn_daemon_creates_a_missing_daemons_dir_on_a_fresh_state_dir() {
        let dir = unique_temp_path("spawn-daemon-firstrun");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let script = dir.join("fake-daemon.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\necho distinctive-marker-firstrun 1>&2\nexit 7\n",
        )
        .expect("write fake daemon script");
        std::fs::set_permissions(
            &script,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
        )
        .expect("chmod script executable");

        // Neither `state` nor `state/daemons` exists yet — only `dir` itself does.
        let state_dir = dir.join("state");
        let daemons_dir = state_dir.join("daemons");
        let log_path = daemons_dir.join("somekey.log");
        assert!(
            !daemons_dir.exists(),
            "test setup must start with no daemons/"
        );

        let result = spawn_daemon(
            &script,
            Path::new("/unused.db"),
            None,
            None,
            None,
            None,
            &log_path,
        );

        // Must reach the CHILD (and thus `Died`, carrying the script's own stderr) rather than
        // failing to even open the log file (`CouldNotStart`, the pre-fix behavior).
        match result {
            Err(SpawnError::Died { log_tail, .. }) => {
                assert!(
                    log_tail.contains("distinctive-marker-firstrun"),
                    "the child must actually have run, with its stderr captured: {log_tail:?}"
                );
            }
            other => panic!(
                "expected SpawnError::Died (the child ran) on a fresh state dir, got {other:?}"
            ),
        }
        assert!(
            daemons_dir.is_dir(),
            "spawn_daemon must have created daemons/ so the log file could be opened"
        );
        let mode = std::fs::metadata(&daemons_dir)
            .expect("daemons dir must exist")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o700,
            "daemons/ must be created at the same mode hephaestus_gateway::registry uses"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// S6 (adversarial review 2026-08-24): measured — dropping `Child` on the `Ok` arm without
    /// ever calling `wait` left a real zombie (`ps` STAT `Z`) holding the exact pid the
    /// registry record carries. The fake script writes its OWN pid to a file before printing
    /// the ready line (its pid IS the pid `Command::spawn` returned, since a shebang script
    /// execs in place with no additional fork), which is the only way to learn the pid of a
    /// child `spawn_daemon` keeps entirely internal — it hands back only a `SocketAddr`.
    #[test]
    fn spawn_daemon_success_path_does_not_leave_a_zombie() {
        let dir = unique_temp_path("spawn-daemon-zombie");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let pid_file = dir.join("child.pid");
        let script = dir.join("fast-ready.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho $$ > {}\necho 'hephaestus-daemon ready ws://127.0.0.1:65500'\nexit 0\n",
                pid_file.display()
            ),
        )
        .expect("write fake daemon script");
        std::fs::set_permissions(
            &script,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
        )
        .expect("chmod script executable");

        let log_path = dir.join("fake.log");
        let result = spawn_daemon(
            &script,
            Path::new("/unused.db"),
            None,
            None,
            None,
            None,
            &log_path,
        );
        assert_eq!(
            result.ok(),
            Some("127.0.0.1:65500".parse().unwrap()),
            "the script's ready line should have been parsed"
        );

        let pid_text = std::fs::read_to_string(&pid_file).expect("script wrote its own pid");
        let pid: u32 = pid_text
            .trim()
            .parse()
            .expect("pid file holds a plain number");

        // Bounded poll (Global Constraint 15: a deadline, never a raw sleep) for `ps` to stop
        // reporting the pid at all. Empirically on this platform, `ps -o stat= -p PID` prints
        // `Z` (with rc 0) while the process is an unreaped zombie, and prints nothing (rc
        // nonzero) once it has been fully reaped — verified directly before writing this test.
        // The reaper thread `spawn_daemon`'s fix adds calls `wait()` as soon as the child
        // exits, which is near-instant for a script that has already finished; before the fix,
        // NOTHING in this process ever waits on the child, so the pid would stay a zombie for
        // as long as this test process itself is alive, reliably exceeding this deadline.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let output = Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .expect("run ps");
            if String::from_utf8_lossy(&output.stdout).trim().is_empty() {
                break; // `ps` no longer finds the pid at all: fully reaped.
            }
            if std::time::Instant::now() >= deadline {
                panic!(
                    "pid {pid} was not reaped within 5s of exiting — spawn_daemon's success \
                     arm must reap its child in the background rather than dropping it unwaited"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    // -- `tail_of_log` (S9, adversarial review 2026-08-24) ------------------------------------

    /// A log larger than the cap must surface its TAIL, not its head — the failure a
    /// substitute-constant-string mutation would produce (green suite, silently wrong content)
    /// is caught by requiring both the tail marker present AND the head marker absent.
    #[test]
    fn tail_of_log_returns_the_tail_not_the_head_when_the_file_exceeds_the_cap() {
        let dir = unique_temp_path("tail-of-log");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("big.log");

        let mut contents = String::from("HEAD-MARKER-MUST-NOT-SURFACE\n");
        contents.push_str(&"x".repeat(8192)); // comfortably larger than the 4096-byte cap
        contents.push_str("\nTAIL-MARKER-MUST-SURFACE\n");
        std::fs::write(&path, &contents).expect("write oversized log");

        let tail = tail_of_log(&path);
        assert!(
            tail.contains("TAIL-MARKER-MUST-SURFACE"),
            "expected the tail to surface: {tail:?}"
        );
        assert!(
            !tail.contains("HEAD-MARKER-MUST-NOT-SURFACE"),
            "the head must have been dropped: {tail:?}"
        );
        assert!(tail.len() < contents.len(), "expected real truncation");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_of_log_returns_the_whole_file_when_under_the_cap() {
        let dir = unique_temp_path("tail-of-log-small");
        std::fs::create_dir_all(&dir).expect("create test dir");
        let path = dir.join("small.log");
        std::fs::write(&path, "a small log\n").expect("write small log");

        assert_eq!(tail_of_log(&path), "a small log\n");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // =========================================================================================
    // `hephaestus gui` (plan Task 15, gateway-crate.md §8.2, §6.5, §5.6).
    // =========================================================================================

    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// A `DaemonRecord` with every field filled in with an obviously-fake, distinguishable
    /// value — the shape every `discover_or_start`/`browser_url` test below needs, factored out
    /// so each test states only the fields it actually cares about.
    fn sample_record(cwd: &str, db: &str, endpoint: &str, secret: &str) -> DaemonRecord {
        DaemonRecord {
            cwd: cwd.to_string(),
            db: db.to_string(),
            endpoint: endpoint.to_string(),
            secret: secret.to_string(),
            pid: 4_242,
            started_at: 1_700_000_000,
            protocol_version: 3,
            schema_version: 1,
            server_version: "0.1.0-test".to_string(),
        }
    }

    /// A raw wait-status `ExitStatus` reporting a plain, non-signal exit with `code` (Unix wait-
    /// status encoding: the exit code occupies the high byte; the low 7 bits, `0` here, mean
    /// "exited normally", not "killed by signal") — lets [`lost_the_start_race`]'s tests, and
    /// the `discover_or_start` tests that drive [`SpawnError::Died`], construct an `ExitStatus`
    /// directly, with no real child process to exit with a chosen code.
    fn exit_status(code: u8) -> ExitStatus {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(i32::from(code) << 8)
    }

    // -- `browser_url` (this task's test 4: the secret rides the fragment, never the path) ----

    #[test]
    fn browser_url_places_the_secret_only_after_the_fragment() {
        let secret = "a".repeat(64);
        let record = sample_record(
            "/proj",
            "/proj/hephaestus.db",
            "ws://127.0.0.1:54321",
            &secret,
        );

        let url = browser_url(&record).expect("a ws:// endpoint must build a url");

        let hash = url.find('#').expect("the url must carry a fragment");
        assert_eq!(
            &url[..hash],
            "http://127.0.0.1:54321/",
            "the path before the fragment must be exactly `/`: {url:?}"
        );
        assert!(
            !url[..hash].contains(&secret),
            "the secret must never appear before the fragment: {url:?}"
        );
        assert!(
            url[hash..].contains(&secret),
            "the secret must appear in the fragment: {url:?}"
        );
        assert_eq!(url, format!("http://127.0.0.1:54321/#k={secret}"));
    }

    #[test]
    fn browser_url_rejects_a_non_ws_endpoint() {
        let secret = "b".repeat(64);
        let record = sample_record("/proj", "/proj/hephaestus.db", "not-a-ws-url", &secret);
        assert!(browser_url(&record).is_err());
    }

    // -- `opener_invocation` (this task's test 5: `--no-open` spawns no opener process) -------

    #[test]
    fn opener_invocation_is_none_when_no_open_is_set() {
        assert_eq!(opener_invocation("http://127.0.0.1:1/#k=x", true), None);
    }

    #[test]
    fn opener_invocation_carries_the_url_when_no_open_is_not_set() {
        assert_eq!(
            opener_invocation("http://127.0.0.1:1/#k=x", false),
            Some((OPENER, "http://127.0.0.1:1/#k=x".to_string()))
        );
    }

    // -- `lost_the_start_race` (spec §6.5: recognized by exit code, never by string-matching) -

    #[test]
    fn lost_the_start_race_true_for_exit_daemon_exists() {
        assert!(lost_the_start_race(Some(exit_status(
            hephaestus_gateway::config::EXIT_DAEMON_EXISTS
        ))));
    }

    #[test]
    fn lost_the_start_race_false_for_a_different_exit_code() {
        assert!(!lost_the_start_race(Some(exit_status(1))));
    }

    #[test]
    fn lost_the_start_race_false_when_the_status_is_unknown() {
        assert!(!lost_the_start_race(None));
    }

    // -- `version_gate` (plan Task 18, gateway-crate.md §8.3's version-gate failure-table row):
    // refuse before connecting, naming both numbers, cited from the crates that own them -------

    #[test]
    fn version_gate_ok_when_both_versions_match_this_build() {
        let mut record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &"a".repeat(64));
        record.protocol_version = hephaestus_protocol::PROTOCOL_VERSION;
        record.schema_version = hephaestus_events::SCHEMA_VERSION;
        assert_eq!(version_gate(&record), Ok(()));
    }

    #[test]
    fn version_gate_refuses_a_protocol_mismatch_naming_both_numbers() {
        let mut record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &"a".repeat(64));
        record.protocol_version = hephaestus_protocol::PROTOCOL_VERSION - 1;
        record.schema_version = hephaestus_events::SCHEMA_VERSION;
        let err = version_gate(&record).expect_err("a protocol mismatch must refuse");
        assert!(
            err.contains(&(hephaestus_protocol::PROTOCOL_VERSION - 1).to_string()),
            "must name the daemon's own protocol version: {err:?}"
        );
        assert!(
            err.contains(&hephaestus_protocol::PROTOCOL_VERSION.to_string()),
            "must name this build's protocol version: {err:?}"
        );
    }

    #[test]
    fn version_gate_refuses_a_schema_mismatch_naming_both_numbers() {
        let mut record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &"a".repeat(64));
        record.protocol_version = hephaestus_protocol::PROTOCOL_VERSION;
        record.schema_version = hephaestus_events::SCHEMA_VERSION - 1;
        let err = version_gate(&record).expect_err("a schema mismatch must refuse");
        assert!(
            err.contains(&(hephaestus_events::SCHEMA_VERSION - 1).to_string()),
            "must name the daemon's own schema version: {err:?}"
        );
        assert!(
            err.contains(&hephaestus_events::SCHEMA_VERSION.to_string()),
            "must name this build's schema version: {err:?}"
        );
    }

    // -- `discover_or_start` (this task's test 2: the decision table, over an injected
    // `Discovery` sequence — spec §6.5, Amendment A21) ----------------------------------------

    /// `Live` on the very first `discover()` call attaches immediately: no delete, no spawn, no
    /// logged retry, and `discover` itself is called exactly once.
    #[test]
    fn discover_or_start_live_attaches_on_attempt_0() {
        let secret = "c".repeat(64);
        let record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &secret);
        let discover_calls = RefCell::new(0u32);
        let discover = || -> Result<Discovery, RegistryError> {
            *discover_calls.borrow_mut() += 1;
            Ok(Discovery::Live(record.clone()))
        };
        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("remove_if_unchanged must not be called when discover() is Live")
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called when discover() is Live")
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("no retry should be logged when Live attaches on attempt 0"),
        );

        assert_eq!(result, Ok(record));
        assert_eq!(
            *discover_calls.borrow(),
            1,
            "must not call discover() more than once"
        );
    }

    /// `Stale` deletes the exact bytes it read, then retries — attaching to the `Live` entry
    /// the SECOND `discover()` call reports.
    #[test]
    fn discover_or_start_stale_deletes_then_retries() {
        let secret = "d".repeat(64);
        let stale_record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &secret);
        let live_record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:2", &secret);
        let raw = b"stale-record-bytes".to_vec();

        let mut discover_script: VecDeque<Result<Discovery, RegistryError>> = VecDeque::from([
            Ok(Discovery::Stale {
                record: stale_record,
                raw: raw.clone(),
            }),
            Ok(Discovery::Live(live_record.clone())),
        ]);
        let discover = move || {
            discover_script
                .pop_front()
                .expect("discover called more times than scripted")
        };

        let remove_calls: RefCell<Vec<Vec<u8>>> = RefCell::new(Vec::new());
        let remove_if_unchanged = |bytes: &[u8]| -> Result<(), RegistryError> {
            remove_calls.borrow_mut().push(bytes.to_vec());
            Ok(())
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called for a Stale entry")
        };
        let retries: RefCell<Vec<(u32, String)>> = RefCell::new(Vec::new());
        let log_retry =
            |attempt: u32, reason: &str| retries.borrow_mut().push((attempt, reason.to_string()));

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            log_retry,
        );

        assert_eq!(result, Ok(live_record));
        assert_eq!(
            remove_calls.into_inner(),
            vec![raw],
            "must delete exactly the Stale record's own raw bytes"
        );
        assert_eq!(retries.into_inner().len(), 1, "must log exactly one retry");
    }

    /// Three consecutive `Stale` results (`DISCOVERY_ATTEMPTS` of them) exhaust the loop and
    /// report the named error — deleting on every attempt, never spawning.
    #[test]
    fn discover_or_start_exhausts_attempts_on_repeated_stale() {
        let attempts = hephaestus_gateway::config::DISCOVERY_ATTEMPTS;
        let secret = "e".repeat(64);
        let raw = b"stale-record-bytes".to_vec();
        let mut discover_script: VecDeque<Result<Discovery, RegistryError>> = (0..attempts)
            .map(|_| {
                Ok(Discovery::Stale {
                    record: sample_record("/proj", "/proj/db", "ws://127.0.0.1:1", &secret),
                    raw: raw.clone(),
                })
            })
            .collect();
        let discover = move || {
            discover_script
                .pop_front()
                .expect("discover called more times than scripted")
        };

        let remove_calls = RefCell::new(0u32);
        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            *remove_calls.borrow_mut() += 1;
            Ok(())
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called for a Stale entry")
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| {},
        );

        let err = result.expect_err("must exhaust DISCOVERY_ATTEMPTS and report failure");
        assert!(err.contains("/proj"), "must name the cwd: {err:?}");
        assert!(
            err.contains(&attempts.to_string()),
            "must name the attempt count: {err:?}"
        );
        assert_eq!(
            *remove_calls.borrow(),
            attempts,
            "must attempt a delete on every one of the attempts"
        );
    }

    /// `Foreign` refuses immediately — no delete, no spawn, no logged retry — and the error
    /// names BOTH cwds and BOTH db paths (ours and the registered entry's).
    #[test]
    fn discover_or_start_foreign_returns_immediately_and_deletes_nothing() {
        let their_record =
            sample_record("/other", "/other/db", "ws://127.0.0.1:9", &"f".repeat(64));
        let discover_calls = RefCell::new(0u32);
        let discover = || -> Result<Discovery, RegistryError> {
            *discover_calls.borrow_mut() += 1;
            Ok(Discovery::Foreign(their_record.clone()))
        };
        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("a Foreign entry must never be deleted")
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called for a Foreign entry")
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("a Foreign refusal is not a retry"),
        );

        let err = result.expect_err("a Foreign entry must be refused");
        assert!(err.contains("/proj"), "must name our own cwd: {err:?}");
        assert!(err.contains("/proj/db"), "must name our own db: {err:?}");
        assert!(
            err.contains("/other"),
            "must name the registered cwd: {err:?}"
        );
        assert!(
            err.contains("/other/db"),
            "must name the registered db: {err:?}"
        );
        assert_eq!(
            *discover_calls.borrow(),
            1,
            "must return on the very first discover() call"
        );
        assert!(
            !err.contains("this folder's own daemon"),
            "a record for ANOTHER folder is not this folder's own daemon, so state-dir.md \
             §3.3's same-folder note must not fire: {err:?}"
        );
    }

    /// state-dir.md §3.3, replacing the retired A38 test: a `Foreign` record for the SAME folder
    /// on ANOTHER database — the shape that gets more common once a user follows §6's legacy
    /// notice and alternates `--db ./hephaestus.db` with the default — is this folder's own
    /// daemon, not a stranger's, and the refusal says so, naming the database to pass and the pid
    /// to stop. The surrounding sentence is unchanged, and so is the behaviour: still an
    /// immediate refusal, still no delete, still no spawn.
    #[test]
    fn discover_or_start_foreign_same_cwd_names_the_running_database() {
        let their_record = sample_record(
            "/proj",
            "/proj/hephaestus.db",
            "ws://127.0.0.1:9",
            &"f".repeat(64),
        );
        let discover =
            || -> Result<Discovery, RegistryError> { Ok(Discovery::Foreign(their_record.clone())) };
        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("a Foreign entry must never be deleted")
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called for a Foreign entry")
        };

        let result = discover_or_start(
            "/proj",
            "/state/projects/-proj-k/hephaestus.db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("a Foreign refusal is not a retry"),
        );

        let err = result.expect_err("a Foreign entry must be refused");
        assert_eq!(
            err,
            "a daemon is already registered for this project directory, but for a different \
             project: we are \"/proj\" (db \"/state/projects/-proj-k/hephaestus.db\"), the \
             registered entry is \"/proj\" (db \"/proj/hephaestus.db\") (it is this folder's own \
             daemon, on another database: run with --db /proj/hephaestus.db to attach to it, or \
             stop pid 4242 first) — refusing to overwrite it; nothing was changed"
        );
    }

    /// state-dir.md §3.4: the exact words `run_serve_ws` prints, on stderr, before exiting
    /// `FAILURE`, when a daemon from a build before state-dir.md is still serving this database
    /// under the old registry name.
    #[test]
    fn legacy_daemon_refusal_is_the_spec_text() {
        let record = sample_record(
            "/proj",
            "/proj/hephaestus.db",
            "ws://127.0.0.1:9",
            &"f".repeat(64),
        );
        assert_eq!(
            legacy_daemon_refusal(&record, Path::new("/state/daemons/-proj.json")),
            "hephaestus: refusing to start: a daemon from an older hephaestus build (pid 4242) is \
             still serving /proj/hephaestus.db for this folder, registered as \
             /state/daemons/-proj.json, where this build no longer looks — a second daemon would \
             make two writers on one database; stop it (kill 4242) and run this again"
        );
    }

    /// `Absent` → the spawned daemon loses the `hard_link` race (`SpawnError::Died` carrying
    /// `EXIT_DAEMON_EXISTS`, recognized by exit code) → `Live` attaches on the SECOND attempt.
    #[test]
    fn discover_or_start_absent_lost_race_then_live_attaches_on_second_attempt() {
        let secret = "g".repeat(64);
        let live_record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:3", &secret);

        let mut discover_script: VecDeque<Result<Discovery, RegistryError>> = VecDeque::from([
            Ok(Discovery::Absent),
            Ok(Discovery::Live(live_record.clone())),
        ]);
        let discover = move || {
            discover_script
                .pop_front()
                .expect("discover called more times than scripted")
        };

        let mut spawn_script: VecDeque<Result<SocketAddr, SpawnError>> =
            VecDeque::from([Err(SpawnError::Died {
                status: Some(exit_status(hephaestus_gateway::config::EXIT_DAEMON_EXISTS)),
                log_tail: "someone else won the hard_link race".to_string(),
            })]);
        let spawn = move || {
            spawn_script
                .pop_front()
                .expect("spawn called more times than scripted")
        };

        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("nothing to delete: Absent, a lost race, then Live")
        };
        let retries: RefCell<Vec<(u32, String)>> = RefCell::new(Vec::new());
        let log_retry =
            |attempt: u32, reason: &str| retries.borrow_mut().push((attempt, reason.to_string()));

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            log_retry,
        );

        assert_eq!(result, Ok(live_record));
        let retries = retries.into_inner();
        assert_eq!(retries.len(), 1, "exactly one retry: the lost race");
        assert_eq!(retries[0].0, 0, "the lost race happens on attempt 0");
    }

    /// `Absent` → `spawn` succeeds outright → the loop re-reads the registry (the ready line
    /// carries no secret, spec §6.5 step 6) and attaches to what THAT read reports.
    #[test]
    fn discover_or_start_absent_spawn_success_rereads_and_attaches() {
        let secret = "h".repeat(64);
        let live_record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:4", &secret);
        let addr: SocketAddr = "127.0.0.1:4".parse().unwrap();

        let mut discover_script: VecDeque<Result<Discovery, RegistryError>> = VecDeque::from([
            Ok(Discovery::Absent),
            Ok(Discovery::Live(live_record.clone())),
        ]);
        let discover = move || {
            discover_script
                .pop_front()
                .expect("discover called more times than scripted")
        };

        let mut spawn_script: VecDeque<Result<SocketAddr, SpawnError>> = VecDeque::from([Ok(addr)]);
        let spawn = move || {
            spawn_script
                .pop_front()
                .expect("spawn called more times than scripted")
        };

        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("nothing to delete when spawn succeeds outright")
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("a successful spawn is not a logged retry"),
        );

        assert_eq!(result, Ok(live_record));
    }

    /// `Absent` → `spawn` dies for a reason OTHER than losing the race → the loop stops
    /// immediately and reports the log tail, rather than retrying.
    #[test]
    fn discover_or_start_died_not_a_race_returns_the_tail() {
        let discover = || -> Result<Discovery, RegistryError> { Ok(Discovery::Absent) };
        let remove_if_unchanged =
            |_: &[u8]| -> Result<(), RegistryError> { panic!("Absent never deletes") };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            Err(SpawnError::Died {
                status: Some(exit_status(1)),
                log_tail: "distinctive-crash-marker".to_string(),
            })
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("a genuine death is not a retry"),
        );

        let err = result.expect_err("a genuine crash must be reported, not retried");
        assert!(err.contains("distinctive-crash-marker"), "{err:?}");
    }

    /// Amendment A21: `Err(RegistryError::Corrupt { raw, .. })` is treated exactly like `Stale`
    /// — delete the raw bytes it carries, then retry.
    #[test]
    fn discover_or_start_corrupt_registry_error_deletes_then_retries() {
        let secret = "i".repeat(64);
        let live_record = sample_record("/proj", "/proj/db", "ws://127.0.0.1:5", &secret);
        let raw = b"not valid json".to_vec();

        let mut discover_script: VecDeque<Result<Discovery, RegistryError>> = VecDeque::from([
            Err(RegistryError::Corrupt {
                path: PathBuf::from("/state/daemons/-proj.json"),
                raw: raw.clone(),
            }),
            Ok(Discovery::Live(live_record.clone())),
        ]);
        let discover = move || {
            discover_script
                .pop_front()
                .expect("discover called more times than scripted")
        };

        let remove_calls: RefCell<Vec<Vec<u8>>> = RefCell::new(Vec::new());
        let remove_if_unchanged = |bytes: &[u8]| -> Result<(), RegistryError> {
            remove_calls.borrow_mut().push(bytes.to_vec());
            Ok(())
        };
        let spawn = || -> Result<SocketAddr, SpawnError> {
            panic!("spawn must not be called for a Corrupt entry")
        };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| {},
        );

        assert_eq!(result, Ok(live_record));
        assert_eq!(remove_calls.into_inner(), vec![raw]);
    }

    /// Amendment A21: every OTHER `RegistryError` (not `Corrupt`) is fatal — propagated
    /// immediately, never retried, matching §6.7's "refused, not repaired" ruling.
    #[test]
    fn discover_or_start_other_registry_error_is_fatal() {
        let discover = || -> Result<Discovery, RegistryError> {
            Err(RegistryError::NotARegularFile {
                path: PathBuf::from("/state/daemons/-proj.json"),
            })
        };
        let remove_if_unchanged = |_: &[u8]| -> Result<(), RegistryError> {
            panic!("a non-Corrupt RegistryError must never trigger a delete")
        };
        let spawn = || -> Result<SocketAddr, SpawnError> { panic!("must not spawn") };

        let result = discover_or_start(
            "/proj",
            "/proj/db",
            discover,
            remove_if_unchanged,
            spawn,
            |_, _| panic!("a fatal RegistryError is not a retry"),
        );

        let err = result.expect_err("every other RegistryError must be fatal (Amendment A21)");
        assert!(err.contains("not a regular file"), "{err:?}");
    }

    // ---- `--mcp-config PATH` (mcp-plan.md Task 12) -----------------------------------------

    /// `mcp_config_path` parses like `config_path` — same three-test shape as
    /// `config_flag_parsed_from_argv`/`config_flag_absent_from_argv_is_none`/
    /// `config_flag_with_no_value_is_none` above, copied flag and all.
    #[test]
    fn mcp_config_flag_parsed_from_argv() {
        let args: Vec<String> = vec![
            "--mcp-config".to_string(),
            "/tmp/custom.mcp.json".to_string(),
        ];
        assert_eq!(
            mcp_config_path(&args),
            Some(PathBuf::from("/tmp/custom.mcp.json"))
        );
    }

    #[test]
    fn mcp_config_flag_absent_from_argv_is_none() {
        let args: Vec<String> = vec!["--db".to_string(), "./somewhere.db".to_string()];
        assert_eq!(mcp_config_path(&args), None);
    }

    #[test]
    fn mcp_config_flag_with_no_value_is_none() {
        let args: Vec<String> = vec!["--mcp-config".to_string()];
        assert_eq!(mcp_config_path(&args), None);
    }

    /// Same "the flag scans read the whole argv" property `flag_scans_ignore_a_leading_verb`
    /// already pins for every other flag — `--mcp-config` gets no special treatment.
    #[test]
    fn mcp_config_flag_scan_ignores_a_leading_verb() {
        assert_eq!(
            mcp_config_path(&argv(&["serve", "--mcp-config", "m.json"])),
            Some(PathBuf::from("m.json"))
        );
    }

    // ---- MCP startup lines (mcp-plan.md Task 12, mcp.md §4.2/§4.4) ------------------------

    /// A missing `.mcp.json` at every scope produces zero startup lines — mcp.md §4.2's "never
    /// an error" extends to "never a status line" too: nothing configured, nothing to report.
    #[test]
    fn mcp_startup_lines_are_empty_when_nothing_is_configured() {
        let cfg = hephaestus_server::McpConfig {
            servers: std::collections::BTreeMap::new(),
        };
        assert!(mcp_startup_lines(&cfg).is_empty());
    }

    /// The exact shape this task's own test list asks for: "the startup lines name a disabled
    /// server and its reason (a fixture with an unset `${VAR}`)". Round-trips through
    /// `config::load_mcp_with_env` (not a hand-built fixture) because `McpServerSpec`'s inner
    /// `Transport` is not reachable from this crate to construct one directly (Global
    /// Constraint 5 — see `mcp_startup_lines`'s own doc) — a real temp `.mcp.json` is the only
    /// way to get a real `McpConfig` here at all, disabled server included.
    #[test]
    fn mcp_startup_lines_name_a_disabled_server_and_its_reason() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-main-mcp-startup-lines-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::write(
            dir.join(".mcp.json"),
            r#"{"mcpServers": {
                "linear": {"command": "run", "args": ["${LINEAR_TOKEN}"]},
                "fetch": {"command": "uvx", "args": ["mcp-server-fetch"]}
            }}"#,
        )
        .expect("write fixture .mcp.json");
        let state_dir = dir.join("state"); // never written -- absent user scope

        let cfg = config::load_mcp_with_env(&dir, &state_dir, None, &|_| None)
            .expect("the fixture file is well-formed JSON");
        let lines = mcp_startup_lines(&cfg);

        assert_eq!(lines.len(), 2, "{lines:?}");
        let linear_line = lines
            .iter()
            .find(|line| line.contains("linear"))
            .expect("a line naming the disabled server");
        assert!(linear_line.contains("disabled"), "{linear_line}");
        assert!(
            linear_line.contains("LINEAR_TOKEN"),
            "the line must name the unset variable: {linear_line}"
        );
        let fetch_line = lines
            .iter()
            .find(|line| line.contains("fetch"))
            .expect("a line naming the configured server");
        assert!(
            fetch_line.contains("Stdio"),
            "a configured server's line must name its transport: {fetch_line}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// docs/design/mcp.md §14: the startup load hands back the source it loaded from, built from
    /// its own three arguments — the project directory, the state directory, the `--mcp-config`
    /// file — so the daemon re-reads exactly the files it started from. The source is opaque to
    /// this crate; its `Debug` names the paths and nothing else.
    #[test]
    fn load_mcp_and_report_hands_back_the_source_it_loaded_from() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-main-mcp-startup-source-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::write(
            dir.join(".mcp.json"),
            r#"{"mcpServers": {"fetch": {"command": "uvx", "args": ["mcp-server-fetch"]}}}"#,
        )
        .expect("write fixture .mcp.json");
        let state_dir = dir.join("state");
        let flag = dir.join("flag.mcp.json");

        let startup = load_mcp_and_report(&dir, &state_dir, Some(&flag))
            .unwrap_or_else(|_| panic!("a well-formed project file must load"));

        assert_eq!(startup.config.servers.len(), 1);
        let named = format!("{:?}", startup.source);
        for path in [&dir, &state_dir, &flag] {
            assert!(
                named.contains(&path.display().to_string()),
                "the source must name {}: {named}",
                path.display()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The startup hard stop is unchanged by building a source first: an existing but unparseable
    /// `.mcp.json` still turns into a failure exit, not a source over a broken file.
    #[test]
    fn load_mcp_and_report_still_stops_hard_on_an_unparseable_file() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-main-mcp-startup-hard-stop-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create test dir");
        std::fs::write(dir.join(".mcp.json"), "{ not json").expect("write fixture");

        let outcome = load_mcp_and_report(&dir, &dir.join("state"), None);

        assert!(outcome.is_err(), "a broken .mcp.json must stop startup");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- the attach-time `--mcp-config` warning (mcp-plan.md Task 12, Amendment 4) --------

    /// No `--mcp-config` at all: nothing was silently ignored, so there is nothing to warn
    /// about.
    #[test]
    fn mcp_config_ignored_warning_is_none_without_the_flag() {
        assert_eq!(mcp_config_ignored_warning(None), None);
    }

    /// `Some(--mcp-config)` names both the path and the gap (gateway-crate.md §16 Q12, widened).
    #[test]
    fn mcp_config_ignored_warning_names_the_flag_and_the_gap() {
        let path = PathBuf::from("/tmp/custom.mcp.json");
        let warning =
            mcp_config_ignored_warning(Some(&path)).expect("Some(--mcp-config) must warn");
        assert!(warning.contains("/tmp/custom.mcp.json"), "{warning}");
        assert!(warning.contains("--mcp-config"), "{warning}");
        assert!(warning.contains("already-running"), "{warning}");
    }

    // ---- webfetch-plan.md Task 12: the pin store opens on every daemon start (webfetch.md
    // §6.4) -----------------------------------------------------------------------------------

    /// §6.4's one line, worded exactly: what a daemon with no `.mcp.json` prints, once, when the
    /// store (or its directory) cannot open and it runs with no store.
    #[test]
    fn webfetch_pins_unavailable_warning_is_the_one_line_the_spec_words() {
        let error = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied");
        assert_eq!(
            webfetch_pins_unavailable_warning(&error),
            "webfetch approvals cannot be remembered: permission denied; every fetch will ask"
        );
    }

    /// The builder takes `&dyn Display`, so the pin store's own error goes in as it is: its text
    /// lands between the two fixed halves, and the whole stays one line.
    #[test]
    fn webfetch_pins_unavailable_warning_carries_a_pin_store_error_whole() {
        let error = hephaestus_server::PinStoreError::Corrupt {
            path: PathBuf::from("/state/mcp-approvals.json"),
        };
        let warning = webfetch_pins_unavailable_warning(&error);
        assert!(
            warning.starts_with("webfetch approvals cannot be remembered: "),
            "{warning}"
        );
        assert!(warning.ends_with("; every fetch will ask"), "{warning}");
        assert!(
            warning.contains(&error.to_string()),
            "the error's own text must appear whole: {warning}"
        );
        assert!(!warning.contains('\n'), "one line: {warning}");
    }

    /// The branch choice, MCP arm: a configured `.mcp.json` means the MCP bundle's store IS the
    /// daemon's one store (`with_mcp`, hard errors unchanged). This file's tests cannot set
    /// environment variables, so the choice is a pure function of one bool.
    #[test]
    fn pin_store_plan_with_mcp_configured_is_the_mcp_bundle() {
        assert_eq!(pin_store_plan(true), PinStorePlan::McpBundle);
    }

    /// The branch choice, host-pin arm: no `.mcp.json` means `with_pin_store`, whose failure
    /// degrades to "no store" and the one warning line.
    #[test]
    fn pin_store_plan_without_mcp_is_the_host_pin_store() {
        assert_eq!(pin_store_plan(false), PinStorePlan::HostPinsOnly);
    }

    // ---- the web-search key store (docs/design/websearch.md, brief S5) ------------------------

    /// `server_for` builds the credential store over the state root — the directory that holds
    /// `mcp-approvals.json`, which every caller derives as `state_dir.join("mcp-approvals.json")`
    /// — so `credentials.json` sits beside it. The store's `Debug` names its directory and says
    /// only whether an environment key was seen.
    #[test]
    fn the_credential_store_sits_in_the_state_directory_beside_the_pin_file() {
        let store = credential_store_for(Path::new("/state/root/mcp-approvals.json"))
            .expect("an absolute pin path has a state directory");
        let shown = format!("{store:?}");
        assert!(shown.contains("/state/root"), "{shown}");
        assert!(!shown.contains("mcp-approvals"), "{shown}");
    }

    /// A pin path with no absolute parent would put `credentials.json` wherever the process was
    /// started from, which is the project folder: the key is never stored there, so no store is
    /// built and `websearch/key` answers that keys are unavailable.
    #[test]
    fn a_pin_path_with_no_absolute_state_directory_gets_no_credential_store() {
        for path in ["mcp-approvals.json", "rel/mcp-approvals.json", ""] {
            assert!(
                credential_store_for(Path::new(path)).is_none(),
                "{path:?} must not become a credentials directory"
            );
        }
    }

    // ---- Global Constraint 5: `cli` never names the mcp crate ------------------------------

    /// A grep-shaped test, mirroring `crates/tools/src/mcp.rs`'s own
    /// `crate_source_never_names_the_mcp_crate`: walk every `.rs` file under this crate's own
    /// `src/` (which — unlike that crate's single-module scan — is `main.rs` itself plus every
    /// library module `lib.rs` declares, `config.rs` included) and assert none of them names the
    /// mcp crate as a Rust path. `cli` reaches every MCP-config type ONLY through `server`'s
    /// re-export (`hephaestus_server::{McpConfig, McpServerSpec, load_mcp_config}`,
    /// `hephaestus_events::McpStatus` directly — `events` is an ordinary, already-allowed
    /// dependency) — Global Constraint 5 of mcp-plan.md, `ALLOWED["cli"]` unchanged
    /// (`scripts/check_boundaries.py`).
    ///
    /// The needle is built by concatenation, deliberately, so this assertion's own source text
    /// is not itself a match for the substring it searches for.
    #[test]
    fn crate_source_never_names_the_mcp_crate() {
        let needle = ["hephaestus", "_mcp"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found {needle} in: {offenders:?} — crates/cli/src must never name the mcp crate \
             (Global Constraint 5 of mcp-plan.md, docs/design/mcp.md §4)"
        );
    }

    // ---- hooks-plan.md Global Constraint 5: `cli` never names the hooks crate ---------------

    /// Copies `crate_source_never_names_the_mcp_crate`'s exact shape, one subsystem over: `cli`
    /// reaches every hook-config type ONLY through `server`'s re-export
    /// (`hephaestus_server::{HookConfig, load_hooks_config}`) — Global Constraint 5 of
    /// hooks-plan.md, `ALLOWED["cli"]` unchanged (`scripts/check_boundaries.py`).
    #[test]
    fn crate_source_never_names_the_hooks_crate() {
        let needle = ["hephaestus", "_hooks"].concat();

        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders: Vec<String> = Vec::new();
        let mut stack = vec![src_dir];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir).expect("crate src/ must be readable");
            for entry in entries {
                let entry = entry.expect("directory entry must be readable");
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                    continue;
                }
                let contents =
                    std::fs::read_to_string(&path).expect("source file must be valid UTF-8");
                if contents.contains(&needle) {
                    offenders.push(path.display().to_string());
                }
            }
        }

        assert!(
            offenders.is_empty(),
            "found {needle} in: {offenders:?} — crates/cli/src must never name the hooks crate \
             (Global Constraint 5 of hooks-plan.md, docs/design/hooks.md §9)"
        );
    }

    // ---- hooks-plan.md Task 11: load_hooks/load_hooks_with_env — the recursion guard, the
    // hard-stop-on-unparseable rule, silence on a missing file --------------------------------

    /// `HEPH_HOOKS_DISABLED=1` yields an empty config even with a VALID, present `hooks.json` —
    /// the recursion guard fires before the file is even read (hooks-plan.md Global Constraint
    /// 20; hooks.md §5.5).
    #[test]
    fn heph_hooks_disabled_yields_empty_config_even_with_a_valid_file_present() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-hooks-disabled-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("hooks.json"),
            r#"{"hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "/bin/true"}]}]}}"#,
        )
        .unwrap();

        let (config, notices) = config::load_hooks_with_env(&dir, &|key| {
            (key == "HEPH_HOOKS_DISABLED").then(|| "1".to_string())
        })
        .expect("HEPH_HOOKS_DISABLED must not error");
        assert!(
            notices.is_empty(),
            "the disabled path must not even read the file: {notices:?}"
        );
        assert!(
            config
                .handlers_for(hephaestus_events::HookPoint::PreToolUse)
                .is_empty(),
            "HEPH_HOOKS_DISABLED=1 must yield an empty config even though a valid hooks.json \
             configures a PreToolUse handler"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A missing `hooks.json` is silent — no error, no notices, an empty config (hooks.md §5.1:
    /// "A missing file is never an error").
    #[test]
    fn missing_hooks_json_is_silent() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-hooks-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let (_config, notices) = config::load_hooks_with_env(&dir, &|_| None)
            .expect("a missing hooks.json must not error");
        assert!(
            notices.is_empty(),
            "a missing file must produce no notices: {notices:?}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// An unparseable `hooks.json` is a hard startup failure naming the file (hooks.md §5.1: "A
    /// `hooks.json` that exists but does not parse is a hard stop at load").
    #[test]
    fn unparseable_hooks_json_is_a_hard_failure_naming_the_file() {
        let dir = std::env::temp_dir().join(format!(
            "hephaestus-cli-hooks-broken-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hooks.json"), "not json at all").unwrap();

        let err = config::load_hooks_with_env(&dir, &|_| None)
            .expect_err("a broken hooks.json must be a hard stop");
        assert!(
            err.contains("hooks.json"),
            "the error must name the file: {err}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
