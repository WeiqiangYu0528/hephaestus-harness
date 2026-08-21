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

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hephaestus_cli::command;
use hephaestus_cli::config;
use hephaestus_cli::connection::Connection;
use hephaestus_cli::repl;
use hephaestus_cli::session::{ReplState, SystemClock as ReplClock};
use hephaestus_server::SystemClock as StoreClock;
use hephaestus_server::{
    AgentConfig, CoreSystemClock, LiveIngredients, Server, SessionStore, serve, serve_stdio,
};

/// Where `--db` points when the flag is omitted.
const DEFAULT_DB: &str = "./hephaestus.db";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("repl") => run_repl(&db_path(&args[1..]), config_path(&args[1..])),
        Some("tui") => run_tui(&db_path(&args[1..]), continue_flag(&args[1..])),
        Some("serve") => run_serve(&db_path(&args[1..]), config_path(&args[1..])),
        Some("--help") | Some("-h") | None => {
            print_help();
            ExitCode::SUCCESS
        }
        Some(other) => {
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

fn print_help() {
    println!("hephaestus 0.1.0-dev — event-sourced agent harness (pre-1.0)");
    println!();
    println!("Usage:");
    println!(
        "  hephaestus repl [--db PATH] [--config PATH]   spawn the server thread over \
         std::io::pipe(), run the REPL"
    );
    println!(
        "  hephaestus tui [--db PATH] [--continue]       run the ratatui client, same topology"
    );
    println!(
        "                                                (--continue resumes the latest open \
         session in this directory)"
    );
    println!(
        "  hephaestus serve [--db PATH] [--config PATH]  run the server on stdin/stdout, nothing else"
    );
    println!("  hephaestus --help                              this text");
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

/// Loads the effective config for this run (`config::load`, provider-wiring plan Task 4),
/// printing the honest "no provider" hint on `Ok(None)` and the read/parse error on `Err` —
/// shared by `run_serve` and `run_repl` so both fail the same way. A `--config` the user
/// pointed at (or the default `./hephaestus.toml`, if present but broken) that fails to parse
/// is a mistake worth stopping for, not a silent fallback to `NoProvidersConfigured` — that's
/// why this returns `Err(ExitCode::FAILURE)` instead of degrading to `Ok(None)`.
fn load_config(config_flag: Option<&Path>) -> Result<Option<AgentConfig>, ExitCode> {
    match config::load(config_flag) {
        Ok(Some(cfg)) => Ok(Some(cfg)),
        Ok(None) => {
            eprintln!(
                "no provider configured — create ./hephaestus.toml or set HEPH_OPENAI_BASE_URL; \
                 non-turn commands still work"
            );
            Ok(None)
        }
        Err(e) => {
            eprintln!("failed to load config: {e}");
            Err(ExitCode::FAILURE)
        }
    }
}

/// Builds the `Server` for `store`: a real `LiveIngredients` when `cfg` is `Some` (a provider
/// was configured), otherwise `Server::new`'s `NoProvidersConfigured` default — the no-config
/// case already handled (hint printed) by `load_config` before this is called.
fn server_for(store: SessionStore, cfg: Option<AgentConfig>) -> Server {
    match cfg {
        Some(cfg) => Server::with_ingredients(
            store,
            Box::new(LiveIngredients::new(cfg)),
            Box::new(CoreSystemClock),
        ),
        None => Server::new(store),
    }
}

/// Opens the store at `path`, printing and exiting on failure rather than propagating —
/// `main` is the end of the line; there is no caller left to hand a `StoreError` to.
fn open_store(path: &Path) -> Result<SessionStore, ExitCode> {
    SessionStore::open(path, Box::new(StoreClock)).map_err(|e| {
        eprintln!("failed to open {}: {e}", path.display());
        ExitCode::FAILURE
    })
}

/// `hephaestus serve [--db PATH] [--config PATH]`: runs `serve_stdio` and nothing else —
/// genuine out-of-process use, one real client per invocation (server spec §6.1).
fn run_serve(db_path: &Path, config_flag: Option<PathBuf>) -> ExitCode {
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

/// `hephaestus tui [--db PATH] [--continue]`: the `repl` topology verbatim (tui-crate.md
/// §7) — same store, same two pipes, same server thread — with `hephaestus_tui::run` in
/// the REPL's seat. `--continue` is passed through as `RunOptions` (tui-crate.md §5 (v2)).
/// The TUI performs its own handshake, owns the terminal (raw mode + alternate screen),
/// and on return has already restored the terminal and dropped the write half — which EOFs
/// the server's reader exactly as `shut_down` does — so all that is left here is joining
/// the server thread.
fn run_tui(db_path: &Path, continue_session: bool) -> ExitCode {
    let store = match open_store(db_path) {
        Ok(store) => store,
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

    // The crate's one server thread (Global Constraint 7; the TUI's own two threads —
    // reader and input — are spawned inside `hephaestus_tui::run`, tui-crate.md §3).
    let server_thread = std::thread::spawn(move || {
        let mut server = Server::new(store);
        serve(&mut server, BufReader::new(a_read), b_write)
    });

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
}
