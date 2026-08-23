//! The ratatui client: chat-first transcript, `/sessions` overlay, real line editing
//! (spec tui-crate.md §5 (v2)).
//!
//! Design: `docs/design/tui-crate.md`. Plan: `docs/plans/tui-crate-plan.md`. The crate speaks
//! NDJSON over a generic `BufRead`/`Write` pair and never touches the server directly
//! (spec §2.1); the binary topology — pipes and the in-process server thread — lives in
//! `cli::main`, exactly as it does for the REPL.
//!
//! [`run`] assembles the machine (plan Task 9; spec §7): handshake, terminal, the two
//! spawned threads, the chat-first entry flow (spec §5 (v2): `session/create` in the
//! process cwd then `stream/subscribe`, or the `--continue` list→resume→subscribe chain),
//! the `recv_timeout(TICK)` loop, teardown in reverse order. Only `run` touches the real
//! terminal or performs [`app::Effect`]s against the transport (plan Global Constraint 10);
//! everything beneath it is pure state and rendering. The loop itself is the
//! backend-generic seam of spec §9 — [`run_loop`] and [`step`] work over any
//! `ratatui::backend::Backend`, so the layer-2 end-to-end suite drives the same machine over
//! a `TestBackend` with `ScriptedInput`, and no test anywhere needs a tty.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod app;
pub mod app_event;
pub mod chat;
pub mod client;
pub mod command;
pub mod editor;
pub mod input;
pub mod render;
pub mod screens;
pub mod transcript;

use std::io::{BufRead, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use ratatui::Terminal;
use ratatui::backend::{Backend, CrosstermBackend};

use crate::app::{App, Effect, SystemClock, TICK_MS};
use crate::app_event::AppEvent;
use crate::client::{Client, TuiError};
use crate::input::{CrosstermInput, InputSource};

/// One selectable model, as the binary learned it from the config file (tui-crate.md §5.8):
/// the TUI itself never opens `hephaestus.toml` — it speaks only the wire (spec §2.1) — so
/// `cli` resolves the roster once at startup and passes it in as plain data.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ModelChoice {
    /// The selection key: what `/model <name>` matches and what `session/create` sends as
    /// the session's `model` string — the profile's name in the config file (the default
    /// profile's key is its model tag).
    pub name: String,
    /// The exact model tag the endpoint is sent (shown in the picker for disambiguation).
    pub model_tag: String,
    /// A short human label for the endpoint, e.g. `"openai · 127.0.0.1:11434"`.
    pub endpoint: String,
}

/// What the binary tells [`run`] about how to enter (spec §5 (v2)) — an options struct so
/// the next flag extends a field rather than a signature.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RunOptions {
    /// `--continue`: instead of creating a fresh session, resume the most recent open
    /// session whose cwd matches the process cwd (falling back to create when none
    /// matches) — spec §5 (v2).
    pub continue_session: bool,
    /// The models this build can actually serve, in config order, default first — empty
    /// when no provider is configured (the status bar then says `no provider`,
    /// spec §5.7). Entry `session/create` uses the first entry's `name`, `/model` picks
    /// among the rest (tui-crate.md §5.8).
    pub models: Vec<ModelChoice>,
}

/// What one loop pass decided: keep going, or tear the machine down. Returned by [`step`]
/// and [`perform_effects`] so [`run_loop`] (and the layer-2 tests standing in for it) can
/// honour [`Effect::Quit`] without inspecting effects themselves.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoopControl {
    /// Nothing asked to quit; recv the next event.
    Continue,
    /// An [`Effect::Quit`] was performed (`/quit`, or Ctrl+C — spec §5.3, §5 (v2)):
    /// leave the loop; the caller runs teardown.
    Quit,
}

/// Perform `update`'s effects — the ONLY place effects meet IO (spec §7; plan Global
/// Constraint 10): [`Effect::Send`] goes to `Client::send` through [`App::client_mut`],
/// [`Effect::Quit`] is reported as [`LoopControl::Quit`], and [`Effect::WriteExportFile`]
/// writes the finished `/export` file (gateway-crate.md §9.1) — the only local filesystem
/// write this crate performs.
///
/// `update` emits at most one `Send` per call and only while the in-flight slot is empty
/// (spec §3.1), so `RequestInFlight` cannot occur here; what CAN occur is an IO error on a
/// wire whose far end just died. That is surfaced as a transcript error banner — never
/// dropped, never a panic — and the reader thread's own EOF will deliver
/// `AppEvent::ServerClosed`, which moves the app to the terminal-error state (plan Task 4).
/// A failed `Send` also abandons any `/export` in flight (`App::abandon_export`, Fix 3
/// review 2026-08-23): the reply that would have advanced or finished that loop can now
/// never arrive, and `ServerClosed` is not guaranteed to follow a single failed write.
pub fn perform_effects<W: Write>(app: &mut App<W>, effects: Vec<Effect>) -> LoopControl {
    let mut control = LoopControl::Continue;
    for effect in effects {
        match effect {
            Effect::Send(request) => {
                let method = request.method();
                if let Err(error) = app.client_mut().send(request) {
                    app.push_banner(format!("send {method} failed: {error}"));
                    // Fix 3 (review, 2026-08-23): a failed write can never be answered, so
                    // any export mid-flight — this Send's own page, most of the time —
                    // must not survive as a zombie (`App::abandon_export`'s doc).
                    app.abandon_export();
                }
            }
            // The CONTROL path (spec §3.1 narrowed, 2026-08-22; server-crate.md §6.4.4):
            // off the single in-flight slot, so it goes out even while `turn/submit` is
            // outstanding — which is the only moment an approval, a steer, or an interrupt
            // is worth anything. `send_control` cannot be refused; only IO can fail.
            Effect::SendControl(request) => {
                let method = request.method();
                if let Err(error) = app.client_mut().send_control(request) {
                    app.push_banner(format!("send {method} failed: {error}"));
                }
            }
            Effect::Quit => control = LoopControl::Quit,
            // The `/export` loop's finishing write (gateway-crate.md §9.1) — the one piece
            // of local, non-wire IO this function performs. `update` only ever accumulated
            // bytes in memory (`App::on_response`'s `Response::Events` arm); this is where
            // the filesystem is actually touched, exactly once per export.
            Effect::WriteExportFile {
                path,
                contents,
                count,
            } => match std::fs::write(&path, &contents) {
                Ok(()) => app.push_notice(format!("exported {count} events to {path}")),
                Err(error) => app.push_banner(format!("export to {path} failed: {error}")),
            },
        }
    }
    control
}

/// One pass of the machine: `app.update(event)` → [`perform_effects`] → redraw via
/// [`screens::draw`]. Backend-generic — this is the seam spec §9 rules ("no test anywhere
/// needs a tty"): [`run_loop`] calls it over the real `CrosstermBackend`, the layer-2 suite
/// calls it over a `TestBackend` and asserts on the buffer.
pub fn step<B: Backend, W: Write>(
    terminal: &mut Terminal<B>,
    app: &mut App<W>,
    event: AppEvent,
) -> Result<LoopControl, TuiError> {
    let effects = app.update(event);
    let control = perform_effects(app, effects);
    terminal
        .draw(|frame| screens::draw(frame, app))
        .map_err(TuiError::Io)?;
    Ok(control)
}

/// The main loop (spec §3.3): block on `recv_timeout(TICK)`, mint [`AppEvent::Tick`] on
/// timeout — one constant, no third producer thread, and a busy session never ticks because
/// frames keep arriving — then [`step`]. Returns on [`Effect::Quit`], on a draw failure, or
/// when the channel disconnects.
///
/// A disconnected channel means every producer is gone. That is reachable only under a
/// scripted input source (spec §9: `ScriptedInput` drops its sender when the script ends,
/// and the reader thread returns after the server EOFs); the real `CrosstermInput` thread
/// holds its sender for the life of the process, so the real path leaves this loop only via
/// `Quit` or an error.
pub fn run_loop<B: Backend, W: Write>(
    terminal: &mut Terminal<B>,
    app: &mut App<W>,
    rx: &Receiver<AppEvent>,
) -> Result<(), TuiError> {
    // Derived from TICK_MS, whose provenance (250 ms, the ratatui starter template's default
    // tick rate) lives with the constant in `app.rs` — the loop and the elapsed-time
    // arithmetic can never disagree (spec §3.3; plan Global Constraint 5).
    let tick = Duration::from_millis(TICK_MS);
    // First paint before the first event: the screen must not stay blank while the initial
    // `session/list` is in flight.
    terminal
        .draw(|frame| screens::draw(frame, app))
        .map_err(TuiError::Io)?;
    loop {
        let event = match rx.recv_timeout(tick) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => AppEvent::Tick,
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        };
        if step(terminal, app, event)? == LoopControl::Quit {
            return Ok(());
        }
    }
}

/// Assemble and run the whole machine over the transport pair (plan Task 9; spec §7) —
/// the ONE place in the crate that touches the real terminal:
///
/// 1. **Handshake first** — blocking, before any thread exists (spec §3.2). A rejection is
///    a typed [`TuiError::Handshake`] returned before the terminal is ever entered, so
///    there is nothing to restore and the caller's `eprintln` lands on a sane screen.
/// 2. **Terminal setup**: crossterm raw mode + alternate screen, ratatui over
///    `CrosstermBackend` on stdout.
/// 3. **Threads** (exactly the crate's two — plan Global Constraint 7): the server-reader
///    via [`app_event::spawn_reader`], and the detached crossterm input thread via
///    [`CrosstermInput`] (detached because `crossterm::event::read` cannot be interrupted —
///    spec §3.3, recorded as spec §12 Q2; it holds no resource needing ordered teardown and
///    is reaped at process exit).
/// 4. The chat-first entry (spec §5 (v2)): [`App::entry`] issues `session/create` in the
///    canonicalized process cwd (or, under `--continue`, the list→resume→subscribe chain),
///    then [`run_loop`].
/// 5. **Teardown in reverse order** (spec §3.3): the terminal is restored — raw mode off,
///    alternate screen left — BEFORE the write half drops. Dropping `app` drops the
///    `Client` and with it the write half, which EOFs the server exactly as `cli::shut_down`
///    does; the server's own writer then closes, the reader thread sees EOF and returns,
///    and its handle is joined. The caller (`cli::main`) joins the server thread.
pub fn run<R: BufRead + Send + 'static, W: Write>(
    mut reader: R,
    writer: W,
    options: RunOptions,
) -> Result<(), TuiError> {
    // The canonicalized process cwd (spec §5 (v2)): the entry session's home, resolved
    // before the terminal is entered so a failure prints on a sane screen.
    let cwd = std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .map_err(TuiError::Io)?
        .display()
        .to_string();

    let RunOptions {
        continue_session,
        models,
    } = options;
    let mut client = Client::new(writer);
    let connected = client.handshake(&mut reader)?;
    // The roster rides into the app as plain data (tui-crate.md §5.8): the TUI never
    // opens the config file (spec §2.1) — `cli` resolved it and `RunOptions` carried it.
    let mut app = App::new(client, connected, Box::new(SystemClock), cwd, models);

    let mut terminal = setup_terminal()?;

    let (tx, rx) = mpsc::channel();
    let reader_thread = app_event::spawn_reader(reader, tx.clone());
    Box::new(CrosstermInput).start(tx);

    let effects = app.entry(continue_session);
    // `entry` never emits Quit; the returned control is Continue by construction.
    perform_effects(&mut app, effects);

    let result = run_loop(&mut terminal, &mut app, &rx);

    // Reverse teardown (spec §3.3): terminal first, then the write half, then the reader
    // join. `rx` is dropped after the join so the reader's final `ServerClosed` send (if the
    // EOF races the join) has a live channel either way — both outcomes are handled by
    // `spawn_reader`.
    restore_terminal(&mut terminal);
    drop(terminal);
    drop(app);
    let _ = reader_thread.join();
    drop(rx);
    result
}

/// Enter the terminal: raw mode on, alternate screen entered, ratatui `Terminal` built.
/// Failure at any step undoes the steps already taken before returning the error.
fn setup_terminal() -> Result<Terminal<CrosstermBackend<std::io::Stdout>>, TuiError> {
    crossterm::terminal::enable_raw_mode().map_err(TuiError::Io)?;
    let mut stdout = std::io::stdout();
    if let Err(e) = crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen) {
        let _ = crossterm::terminal::disable_raw_mode();
        return Err(TuiError::Io(e));
    }
    Terminal::new(CrosstermBackend::new(stdout)).map_err(|e| {
        let _ = crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen);
        let _ = crossterm::terminal::disable_raw_mode();
        TuiError::Io(e)
    })
}

/// Restore the terminal — raw mode off, alternate screen left, cursor shown (spec §3.3,
/// §5.3 `/quit`). Best-effort by design: teardown must not mask the loop's own result, and
/// a terminal that cannot be restored has no better channel to report through.
fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>) {
    let _ = crossterm::terminal::disable_raw_mode();
    let _ = crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    );
    let _ = terminal.show_cursor();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use hephaestus_protocol::Capabilities;
    use ratatui::backend::TestBackend;

    use crate::client::Connected;
    use crate::input::ScriptedInput;

    /// A canned handshake yield (the versions today's in-process server would report).
    fn connected() -> Connected {
        Connected {
            capabilities: Capabilities::v1_without_loop(),
            protocol_version: 0,
            schema_version: 1,
            server_version: "test".to_string(),
        }
    }

    struct FixedClock;
    impl crate::app::Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            1_700_000_000_000
        }
    }

    fn app() -> App<Vec<u8>> {
        App::new(
            Client::new(Vec::new()),
            connected(),
            Box::new(FixedClock),
            "/w".to_string(),
            Vec::new(),
        )
    }

    fn terminal() -> Terminal<TestBackend> {
        Terminal::new(TestBackend::new(80, 12)).expect("test terminal")
    }

    // The loop honours Effect::Quit: Ctrl+C ends it gracefully (spec §5 (v2)).
    #[test]
    fn run_loop_returns_ok_when_a_scripted_ctrl_c_quits() {
        let mut app = app();
        let mut terminal = terminal();
        let (tx, rx) = mpsc::channel();
        Box::new(ScriptedInput::new(vec![KeyEvent::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )]))
        .start(tx);
        run_loop(&mut terminal, &mut app, &rx).expect("Ctrl+C quits the loop");
    }

    // A disconnected channel — every producer gone, reachable only under a scripted
    // source — ends the loop cleanly rather than spinning or panicking.
    #[test]
    fn run_loop_returns_ok_when_every_producer_is_gone() {
        let mut app = app();
        let mut terminal = terminal();
        let (tx, rx) = mpsc::channel::<AppEvent>();
        drop(tx);
        run_loop(&mut terminal, &mut app, &rx).expect("a dead channel ends the loop");
    }
}
