#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! Entrypoint: argv → `repl` | `tui` | `serve` | `--help` (docs/design/cli-crate.md §2, §6;
//! tui-crate.md §7).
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

use std::io::{BufRead, BufReader, Read, Write};
use std::net::SocketAddr;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use hephaestus_cli::command;
use hephaestus_cli::config;
use hephaestus_cli::connection::Connection;
use hephaestus_cli::repl;
use hephaestus_cli::session::{ReplState, SystemClock as ReplClock};
use hephaestus_gateway::listen::{Endpoint, ListenError};
use hephaestus_gateway::{GatewayConfig, GatewayError, Listener};
use hephaestus_server::SystemClock as StoreClock;
use hephaestus_server::{
    AgentConfig, CoreSystemClock, Dialect, LiveIngredients, NoProvidersConfigured, ProviderProfile,
    Server, SessionStore, serve, serve_stdio,
};

/// Where `--db` points when the flag is omitted.
const DEFAULT_DB: &str = "./hephaestus.db";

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
/// and leave the user wondering why their server never started.
fn parse_invocation(args: &[String]) -> Invocation {
    match args.first().map(String::as_str) {
        None => Invocation::Tui,
        Some("tui") => Invocation::Tui,
        Some("repl") => Invocation::Repl,
        Some("serve") => Invocation::Serve,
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
        Invocation::Tui => run_tui(&db_path(&args), config_path(&args), continue_flag(&args)),
        Invocation::Repl => run_repl(&db_path(&args), config_path(&args)),
        Invocation::Serve => run_serve(&args),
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

/// Reads `--db PATH` out of `args`, defaulting to `DEFAULT_DB`. No other flags exist, so a
/// bare linear scan is the whole parser — the same "no `clap`" reasoning as `command::parse`
/// (Global Constraint 6).
fn db_path(args: &[String]) -> PathBuf {
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--db"
            && let Some(path) = rest.next()
        {
            return PathBuf::from(path);
        }
    }
    PathBuf::from(DEFAULT_DB)
}

/// Whether `--continue` was passed (tui only — tui-crate.md §5 (v2)): resume the most
/// recent open session whose cwd matches, instead of creating a fresh one. Same bare-scan
/// reasoning as [`db_path`].
fn continue_flag(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--continue")
}

/// Reads `--config PATH` out of `args` — `db_path`'s twin, but with no built-in default value
/// of its own: `None` here means "let `config::load` fall back to its own default
/// (`./hephaestus.toml`)", not "no config at all" (provider-wiring plan Task 4).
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
/// The join alone is not enough (S1, adversarial review 2026-08-24): `DEFAULT_DB` is
/// `"./hephaestus.db"`, so with no `--db` at all the un-normalized join produced
/// `<cwd>/./hephaestus.db` — a string a later caller who canonicalizes (or simply joins
/// without the redundant `.`) never reproduces byte-for-byte, and `registry::discover`
/// compares `record.db` to the caller's own string with `!=`
/// (`crates/gateway/src/registry.rs:746`), never path-equivalence. The mismatch classifies as
/// `Foreign`, which spec §8.3's failure table and §6.5's client loop both refuse to delete —
/// so the daemon this file starts by DEFAULT was permanently unattachable by anything that
/// resolved the same `--db` the ordinary way. [`normalize_lexically`] fixes this without
/// touching the filesystem: `Path::canonicalize` needs the target to exist, which a
/// not-yet-created database file usually does not.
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

/// Resolves `$HEPH_STATE_DIR` (default `~/.hephaestus`, spec §6.1) — the one piece of
/// `GatewayConfig` this file derives from the environment rather than argv: spec §8.1 names
/// exactly four new flags, and a fifth (`--state-dir`) is not this task's to invent. `$HOME`
/// unset is a hard error rather than a guessed fallback (`/tmp`, `.`) — the registry directory
/// is part of the trust boundary (spec §6.7), so it must be somewhere the user actually
/// controls. Thin wrapper over [`resolve_state_dir_from`], which holds the actual decision as a
/// pure function of two `Option<String>`s: real env access has exactly one caller (this one),
/// so the logic itself is unit-testable without touching process-wide environment state — this
/// file forbids `unsafe_code`, and `std::env::set_var` is `unsafe`, so a test cannot mutate
/// real env vars at all (and doing so would race every other test in this binary that runs in
/// parallel regardless).
fn resolve_state_dir() -> Result<PathBuf, String> {
    resolve_state_dir_from(
        std::env::var("HEPH_STATE_DIR").ok(),
        std::env::var("HOME").ok(),
    )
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
        Some(home) => Ok(PathBuf::from(home).join(".hephaestus")),
        None => Err(
            "cannot resolve the daemon state directory: neither $HEPH_STATE_DIR nor $HOME is set"
                .to_string(),
        ),
    }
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

fn print_help() {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");
    println!();
    println!("Usage:");
    println!("  hephaestus [--db PATH] [--config PATH] [--continue]");
    println!(
        "                                                the coding agent: chat in this \
         directory (the default)"
    );
    println!(
        "                                                (--continue resumes the latest open \
         session here)"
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
/// to discovery or `NoProvidersConfigured` — that's why this returns `Err(ExitCode::FAILURE)`
/// instead of degrading.
fn load_config(config_flag: Option<&Path>) -> Result<Option<AgentConfig>, ExitCode> {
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
                Some(cfg) => Ok(Some(cfg)),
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

/// Builds the `Server` for `store` — ALWAYS with the control inbox (`Server::with_controls`,
/// server spec §6.4.6's construction-decides rule; server-split-plan.md Task 9): every
/// production server runs under `serve`'s reader/writer split, so every `hephaestus`
/// subcommand (`serve`, `repl`, `tui`) honestly advertises `v1_with_controls` — `Steering`
/// and `Approvals` served, `Compaction` not. The ingredients are a real `LiveIngredients`
/// when `cfg` is `Some` (a provider was configured), otherwise `NoProvidersConfigured` — the
/// no-config case already handled (hint printed) by `load_config` before this is called; on
/// such a build every `turn/submit` fails loudly, while the control methods still answer
/// their typed idle errors (`NoActiveTurn` / `-32007`) rather than a false `not_yet_served`.
fn server_for(store: SessionStore, cfg: Option<AgentConfig>) -> Server {
    let ingredients: Box<dyn hephaestus_server::AgentIngredients> = match cfg {
        Some(cfg) => Box::new(LiveIngredients::new(cfg)),
        None => Box::new(NoProvidersConfigured),
    };
    Server::with_controls(store, ingredients, Box::new(CoreSystemClock))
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
/// test 3) — a typo must never create a database.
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

    match endpoint {
        // stdio:// (the default, and a bare `hephaestus serve`): byte-identical to every
        // commit before this task (spec §10) — no `Listener`, no accept/dispatch threads.
        Endpoint::Stdio => run_serve_stdio(&db_path(args), config_path(args)),
        Endpoint::Ws(bind) => run_serve_ws(bind, args),
    }
}

/// `--listen stdio://`: `serve_stdio` and nothing else — genuine out-of-process use, one real
/// client per invocation (server spec §6.1). Byte-identical to `run_serve`'s body before plan
/// Task 14 added `--listen`; the completion criterion is exactly that identity, so nothing in
/// this function's body may change without also breaking that promise.
fn run_serve_stdio(db_path: &Path, config_flag: Option<PathBuf>) -> ExitCode {
    let store = match open_store(db_path) {
        Ok(store) => store,
        Err(code) => return code,
    };
    let cfg = match load_config(config_flag.as_deref()) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mut server = server_for(store, cfg);
    match serve_stdio(&mut server) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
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
fn run_serve_ws(bind: SocketAddr, args: &[String]) -> ExitCode {
    let cwd = match canonical_cwd() {
        Ok(cwd) => cwd,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    let db_abs = absolute_path(&cwd, &db_path(args));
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

    let config = GatewayConfig {
        bind,
        cwd,
        db: db_abs.clone(),
        state_dir,
        assets_dir: assets_dir(args),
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
    let cfg = match load_config(config_path(args).as_deref()) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    let mut server = server_for(store, cfg);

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
// Spawning the daemon (gateway-crate.md §8.5). Tasks 15 and 18 consume this; this task's own
// test 6 is its only caller today, since no verb wires it up to real argv yet.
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
/// in front of the user instead of 'failed to start server'" (this task's test 6).
///
/// `#[allow(dead_code)]`: no verb constructs this yet — `spawn_daemon`'s only caller today is
/// this task's own unit tests (Tasks 15's `hephaestus gui` and 18's bare-`hephaestus` attach
/// are the real callers, per this section's own header comment), so the production (non-test)
/// build sees no live path to it. Mirrors `hephaestus_gateway::Listener`'s own `published`
/// field, allowed dead for the identical reason ("unread by this task itself — the seam a
/// later task builds on").
#[allow(dead_code)]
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
/// `#[allow(dead_code)]`: see [`SpawnError`]'s own doc — no verb calls this yet.
#[allow(dead_code)]
fn spawn_daemon(
    exe: &Path,
    db: &Path,
    config_flag: Option<&Path>,
    idle_shutdown_raw: Option<&str>,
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
    command
        .arg("serve")
        .arg("--listen")
        .arg("ws://127.0.0.1:0")
        .arg("--db")
        .arg(db);
    if let Some(config_flag) = config_flag {
        command.arg("--config").arg(config_flag);
    }
    if let Some(idle_shutdown_raw) = idle_shutdown_raw {
        command.arg("--idle-shutdown").arg(idle_shutdown_raw);
    }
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

/// Parses spec §6.5 step 6's exact ready line — `hephaestus-daemon ready ws://IP:PORT\n` —
/// back into the `SocketAddr` [`Listener::local_addr`] resolved. Anything else (wrong prefix,
/// an address that fails to parse) is `None`; a byte-perfect line is [`print_ready_line`]'s own
/// contract, so anything else reaching here is already the failure [`spawn_daemon`] reports
/// through the log tail, not something this function tries to explain.
///
/// `#[allow(dead_code)]`: see [`SpawnError`]'s own doc — reachable only from [`spawn_daemon`],
/// itself not yet called from any verb.
#[allow(dead_code)]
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
///
/// `#[allow(dead_code)]`: see [`SpawnError`]'s own doc — reachable only from [`spawn_daemon`],
/// itself not yet called from any verb.
#[allow(dead_code)]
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

/// `hephaestus repl [--db PATH] [--config PATH]`: the whole topology
/// (docs/design/cli-crate.md §2).
///
/// 1. Opens the `SessionStore`.
/// 2. Loads the config on this (main) thread (`load_config`) — any parse error is reported and
///    exits here, before any pipe or thread exists to clean up.
/// 3. Two `std::io::pipe()` pairs: A client→server, B server→client.
/// 4. Spawns the server thread running `serve` over pipe A's read end / pipe B's write end;
///    the loaded `AgentConfig` (plain `Send` data — a `String`/`u32`/`Option<f32>`/`Vec<String>`
///    struct, no interior mutability) `move`s into the closure, which builds the real
///    `LiveIngredients` there via `server_for` (provider-wiring plan Task 4).
/// 5. Builds a `Connection` over pipe B's read end / pipe A's write end, hands off to
///    `repl::handshake` then `repl::run` over `stdin()`/`stdout()`.
/// 6. On `quit` or stdin EOF: drops the client's writer (pipe A's write end), which EOFs the
///    server's reader and lets `serve` return; joins the thread.
fn run_repl(db_path: &Path, config_flag: Option<PathBuf>) -> ExitCode {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");

    let store = match open_store(db_path) {
        Ok(store) => store,
        Err(code) => return code,
    };

    let cfg = match load_config(config_flag.as_deref()) {
        Ok(cfg) => cfg,
        Err(code) => return code,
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
    // exactly the `serve` loop it would run out of process, on the far end of both pipes.
    // `cfg` moves in already-loaded; the thread only builds the `Server` from it, never touches
    // argv/env/fs itself.
    let server_thread = std::thread::spawn(move || {
        let mut server = server_for(store, cfg);
        serve(&mut server, BufReader::new(a_read), b_write)
    });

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
/// with `hephaestus_tui::run` in the REPL's seat. `--continue` and the model roster
/// ([`model_roster`]) are passed through as `RunOptions` (tui-crate.md §5 (v2), §5.8).
/// The TUI performs its own handshake, owns the terminal (raw mode + alternate screen),
/// and on return has already restored the terminal and dropped the write half — which EOFs
/// the server's reader exactly as `shut_down` does — so all that is left here is joining
/// the server thread.
///
/// Ordering matters: `load_config` runs BEFORE `hephaestus_tui::run` takes the terminal, so
/// its stderr hints ("no provider configured", a parse error) print onto a normal screen,
/// not into raw mode / the alternate screen.
fn run_tui(db_path: &Path, config_flag: Option<PathBuf>, continue_session: bool) -> ExitCode {
    let store = match open_store(db_path) {
        Ok(store) => store,
        Err(code) => return code,
    };

    let cfg = match load_config(config_flag.as_deref()) {
        Ok(cfg) => cfg,
        Err(code) => return code,
    };
    // Resolve the roster from a borrow BEFORE `cfg` moves into the server thread below —
    // the config is needed twice (server + roster), but only as plain data.
    let models = model_roster(cfg.as_ref());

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
    // reader and input — are spawned inside `hephaestus_tui::run`, tui-crate.md §3). `cfg`
    // moves in already-loaded, exactly as in `run_repl`; `server_for` builds the real
    // `LiveIngredients` from it (provider-wiring plan Task 4).
    let server_thread = std::thread::spawn(move || {
        let mut server = server_for(store, cfg);
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    let exit = match hephaestus_tui::run(
        BufReader::new(b_read),
        a_write,
        hephaestus_tui::RunOptions {
            continue_session,
            models,
        },
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    };
    join_server(server_thread, exit)
}

/// Builds the TUI's model roster from the loaded config (tui-crate.md §5.8): the TUI never
/// opens `hephaestus.toml` itself — it speaks only the wire — so this binary resolves the
/// roster once at startup and passes it in as plain data. Empty when no provider is
/// configured (the status bar then says `no provider`). Otherwise the FIRST entry is the
/// DEFAULT `[provider]` profile, named by its own model tag (the natural `/model` argument
/// for it — `core::resolve_profile` rule 1 accepts the default's tag); then each
/// `[models.<name>]` entry in `BTreeMap` order (deterministic — workspace rule), named by
/// its key (rule 2).
fn model_roster(cfg: Option<&AgentConfig>) -> Vec<hephaestus_tui::ModelChoice> {
    let Some(cfg) = cfg else {
        return Vec::new();
    };
    let mut roster = vec![hephaestus_tui::ModelChoice {
        name: cfg.provider.model.clone(),
        model_tag: cfg.provider.model.clone(),
        endpoint: endpoint_label(&cfg.provider),
    }];
    for (name, profile) in &cfg.models {
        roster.push(hephaestus_tui::ModelChoice {
            name: name.clone(),
            model_tag: profile.model.clone(),
            endpoint: endpoint_label(profile),
        });
    }
    roster
}

/// The short human endpoint label a `ModelChoice` carries: `"{dialect} · {host}"`, e.g.
/// `"openai · 127.0.0.1:11434"` — the dialect word plus `base_url` with its scheme stripped
/// (a plain `split_once("://")`; the label is cosmetic, so no url crate — tui-crate.md §5.8).
fn endpoint_label(profile: &ProviderProfile) -> String {
    let dialect = match profile.dialect {
        Dialect::Openai => "openai",
        Dialect::Anthropic => "anthropic",
    };
    let host = profile
        .base_url
        .split_once("://")
        .map_or(profile.base_url.as_str(), |(_, host)| host);
    format!("{dialect} · {host}")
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

    /// Test 5 (provider-wiring plan Task 4): the `--config PATH` argv scan, mirroring
    /// `db_path`'s own shape. Lives here (not `tests/config.rs`) because `config_path` is
    /// private to this binary crate — no existing `db_path` unit test to mirror either, so this
    /// is the first coverage of the argv-scan pattern itself, not just its new twin.
    #[test]
    fn config_flag_parsed_from_argv() {
        let args: Vec<String> = vec!["--config".to_string(), "/tmp/custom.toml".to_string()];
        assert_eq!(config_path(&args), Some(PathBuf::from("/tmp/custom.toml")));
    }

    /// No `--config` at all: `config_path` returns `None`, distinct from `db_path`'s own
    /// built-in default — `config::load` owns the "what's the default file" decision instead.
    #[test]
    fn config_flag_absent_from_argv_is_none() {
        let args: Vec<String> = vec!["--db".to_string(), "./somewhere.db".to_string()];
        assert_eq!(config_path(&args), None);
    }

    /// `--config` as the trailing flag with no value: same "no valid value found" behavior as
    /// `db_path`'s scan, since `rest.next()` returns `None`.
    #[test]
    fn config_flag_with_no_value_is_none() {
        let args: Vec<String> = vec!["--config".to_string()];
        assert_eq!(config_path(&args), None);
    }

    /// A config with one named profile, built as a struct literal (mirrors
    /// `server::dispatch::tests::openai_agent_config` — no need to name a TOML string here).
    fn roster_config() -> AgentConfig {
        let default = ProviderProfile {
            dialect: hephaestus_server::Dialect::Openai,
            base_url: "http://127.0.0.1:11434".to_string(),
            model: "qwen3.8:27b-mlx".to_string(),
            api_key: String::new(),
            max_output_tokens: 4_096,
            temperature: None,
            top_p: None,
            stop_sequences: vec![],
        };
        let gpt = ProviderProfile {
            dialect: hephaestus_server::Dialect::Anthropic,
            base_url: "https://api.example.com".to_string(),
            model: "gpt-5.2".to_string(),
            ..default.clone()
        };
        AgentConfig {
            provider: default,
            models: [("gpt".to_string(), gpt)].into_iter().collect(),
            timeouts: hephaestus_server::Timeouts::default(),
        }
    }

    /// No config → empty roster (the TUI's status bar shows `no provider`, tui-crate.md §5.7).
    #[test]
    fn model_roster_empty_without_config() {
        assert!(model_roster(None).is_empty());
    }

    /// Roster shape (tui-crate.md §5.8): default profile FIRST, named by its own model tag;
    /// then each `[models.<name>]` entry in `BTreeMap` order, named by its key.
    #[test]
    fn model_roster_default_first_then_named() {
        let cfg = roster_config();
        let roster = model_roster(Some(&cfg));

        assert_eq!(roster.len(), 2);
        assert_eq!(roster[0].name, "qwen3.8:27b-mlx");
        assert_eq!(roster[0].model_tag, "qwen3.8:27b-mlx");
        assert_eq!(roster[0].endpoint, "openai · 127.0.0.1:11434");
        assert_eq!(roster[1].name, "gpt");
        assert_eq!(roster[1].model_tag, "gpt-5.2");
        assert_eq!(roster[1].endpoint, "anthropic · api.example.com");
    }

    /// `endpoint_label` leaves a scheme-less `base_url` intact — `split_once` finding no
    /// `"://"` falls back to the whole string, never an empty host.
    #[test]
    fn endpoint_label_without_scheme_keeps_whole_url() {
        let mut profile = roster_config().provider;
        profile.base_url = "127.0.0.1:11434".to_string();
        assert_eq!(endpoint_label(&profile), "openai · 127.0.0.1:11434");
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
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
    }

    /// The flag scans read the whole argv, so a leading verb is inert to them — the
    /// property that lets every call site pass `&args` with no slice offset.
    #[test]
    fn flag_scans_ignore_a_leading_verb() {
        assert_eq!(
            db_path(&argv(&["repl", "--db", "a.db"])),
            PathBuf::from("a.db")
        );
        assert_eq!(db_path(&argv(&["--db", "b.db"])), PathBuf::from("b.db"));
        assert_eq!(
            config_path(&argv(&["serve", "--config", "c.toml"])),
            Some(PathBuf::from("c.toml"))
        );
        assert!(continue_flag(&argv(&["--continue"])));
        assert!(continue_flag(&argv(&["tui", "--continue"])));
        assert!(!continue_flag(&argv(&["repl"])));

        // Q1 (gateway-crate.md §8.4, §16 Q1), pinned rather than merely true: the four flags
        // this task adds read the whole argv exactly like `db_path`/`config_path` do, so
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

    /// The exact hazard S1 describes: `DEFAULT_DB` is `"./hephaestus.db"`, so with no `--db`
    /// this must match what a caller who canonicalizes (or simply joins without the redundant
    /// `.`) computes, or `registry::discover`'s byte-for-byte `record.db != db` comparison
    /// (`crates/gateway/src/registry.rs`) classifies the daemon as `Foreign` — refused and
    /// never deleted — forever.
    #[test]
    fn absolute_path_of_the_default_db_has_no_redundant_current_dir_component() {
        assert_eq!(
            absolute_path(Path::new("/cwd"), Path::new(DEFAULT_DB)),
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
        let result = spawn_daemon(&script, Path::new("/unused.db"), None, None, &log_path);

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

        let result = spawn_daemon(&missing_exe, Path::new("/unused.db"), None, None, &log_path);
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

        let result = spawn_daemon(&script, Path::new("/unused.db"), None, None, &log_path);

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
        let result = spawn_daemon(&script, Path::new("/unused.db"), None, None, &log_path);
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
}
