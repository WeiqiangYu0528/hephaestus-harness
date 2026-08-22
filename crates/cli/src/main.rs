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
    AgentConfig, CoreSystemClock, Dialect, LiveIngredients, NoProvidersConfigured, ProviderProfile,
    Server, SessionStore, serve, serve_stdio,
};

/// Where `--db` points when the flag is omitted.
const DEFAULT_DB: &str = "./hephaestus.db";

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
        Invocation::Serve => run_serve(&db_path(&args), config_path(&args)),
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
    println!(
        "  hephaestus serve [--db PATH] [--config PATH]  run the server on stdin/stdout, nothing else"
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
    }
}
