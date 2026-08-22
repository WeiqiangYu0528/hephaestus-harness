//! End-to-end tests: real `Server` thread, real `std::io::pipe()`, a temp-file database,
//! `ScriptedInput` + `TestBackend` (plan Task 9; spec tui-crate.md §9 layer 2, §5 (v2)).
//!
//! Layer 1 (the inline `#[cfg(test)]` modules) scripts canned frames — fast, deterministic,
//! but it can never prove the threads, the EOF chain, or the shutdown ordering. These tests
//! are what proves that: the exact machine `hephaestus tui` assembles — `Client::handshake`
//! over the pipe, the chat-first `App::entry` (spec §5 (v2)), `spawn_reader` on a real
//! thread, the crate's own [`step`]/[`run_loop`] seam — against a `Server` running `serve`
//! on its own thread with `EchoIngredients`, so `turn/submit` is the REAL served turn path.
//!
//! Determinism note: the reader thread delivers frames asynchronously, so the harness never
//! races keys against replies blindly. Keys are fed through the crate's own `ScriptedInput`
//! (synchronous delivery onto the one channel), and [`Harness::settle`] then drains the
//! channel — waiting patiently while a request is in flight, minting `Tick`s exactly as
//! `run_loop` does on a timeout — until the app is idle and the wire quiet. Assertions are
//! made on settled state, with loud deadlines instead of silent hangs.

use std::collections::BTreeSet;
use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hephaestus_events::Seq;
use hephaestus_protocol::{Capabilities, Request, ServerMessage};
use hephaestus_server::{
    CoreSystemClock, EchoIngredients, Server, SessionStore, SystemClock, serve,
};
use hephaestus_tui::app::{App, Clock, Effect, TICK_MS, TurnState};
use hephaestus_tui::app_event::{AppEvent, spawn_reader};
use hephaestus_tui::chat::{ChatItem, EchoState};
use hephaestus_tui::client::{Client, Connected};
use hephaestus_tui::input::{InputSource, ScriptedInput};
use hephaestus_tui::{LoopControl, perform_effects, run_loop, step};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;

// ---------------------------------------------------------------------------------------
// Harness helpers (mirroring `crates/cli/tests/end_to_end.rs` — copied, not shared: no
// shared test crate exists, and `tui` cannot depend on `cli`)
// ---------------------------------------------------------------------------------------

/// A fresh, collision-free temp-file path — no `tempfile` dependency. Uniqueness comes from
/// the process id, the wall clock, and a per-process atomic counter (the cli e2e's scheme,
/// itself mirroring `hephaestus_server::store`'s session-id minting).
fn unique_temp_path(label: &str, extension: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock is before the Unix epoch")
        .as_nanos();
    std::env::temp_dir().join(format!(
        "hephaestus-tui-e2e-{label}-{}-{now_ns}-{n}.{extension}",
        std::process::id()
    ))
}

/// Best-effort cleanup of the db file and SQLite's WAL/SHM siblings. Failures are ignored:
/// a leftover temp file is not a test failure, and a prior failed assertion must not be
/// masked by a cleanup error.
fn remove_db(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("db-wal"));
    let _ = std::fs::remove_file(path.with_extension("db-shm"));
}

/// One key press, no modifiers.
fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// `text` as a plain character key sequence.
fn chars(text: &str) -> Vec<KeyEvent> {
    text.chars().map(|c| key(KeyCode::Char(c))).collect()
}

/// The canonicalized temp dir — the harness cwd. It must be an EXISTING absolute directory
/// (once `TurnExecution` is served, `Agent::new` builds a sandbox root from it), and it is
/// canonicalized exactly as `run` canonicalizes the process cwd, so the `--continue` cwd
/// match compares like with like.
fn harness_cwd() -> String {
    std::env::temp_dir()
        .canonicalize()
        .expect("temp dir canonicalizes")
        .display()
        .to_string()
}

/// The full machine `hephaestus tui` assembles (spec §7), minus the two pieces that need a
/// tty: the terminal is a `TestBackend`, and input arrives through `ScriptedInput` instead
/// of the detached crossterm thread (spec §9's ruled seam).
struct Harness {
    app: App<std::io::PipeWriter>,
    terminal: Terminal<TestBackend>,
    tx: mpsc::Sender<AppEvent>,
    rx: mpsc::Receiver<AppEvent>,
    reader_thread: std::thread::JoinHandle<()>,
    server_thread: std::thread::JoinHandle<Result<(), hephaestus_server::ServeError>>,
}

/// Assemble the machine in `run`'s own order (spec §7): server thread, blocking handshake
/// before any client thread exists, reader thread, then the chat-first entry flow
/// (spec §5 (v2)): `App::entry(continue_session)` — create-then-subscribe, or the
/// `--continue` list→resume→subscribe chain — settled before returning.
fn start_with(db_path: &Path, continue_session: bool) -> Harness {
    let store =
        SessionStore::open(db_path, Box::new(SystemClock)).expect("open a fresh temp-file store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    // `EchoIngredients` (its doc in `hephaestus_server::dispatch`): a real, deterministic
    // `turn/submit` round trip — `TurnExecution` is served — without credentials (it
    // ignores the session's model string, so the entry's "none" placeholder still runs).
    let server_thread = std::thread::spawn(move || {
        let mut server =
            Server::with_ingredients(store, Box::new(EchoIngredients), Box::new(CoreSystemClock));
        serve(&mut server, BufReader::new(a_read), b_write)
    });

    let mut reader = BufReader::new(b_read);
    let mut client = Client::new(a_write);
    // Blocking, before either client thread exists (spec §3.2) — exactly as `run` does.
    let connected = client.handshake(&mut reader).expect("handshake");
    let app = App::new(
        client,
        connected,
        Box::new(hephaestus_tui::app::SystemClock),
        harness_cwd(),
        // No roster, as `hephaestus tui` runs without a config file: entry creates with
        // the "none" placeholder, and the status bar reads `no provider` (tui-crate.md
        // §5.8 — the roster paths are pinned by the layer-1 suites).
        Vec::new(),
    );

    let (tx, rx) = mpsc::channel();
    let reader_thread = spawn_reader(reader, tx.clone());
    let terminal = Terminal::new(TestBackend::new(100, 30)).expect("test terminal");

    let mut harness = Harness {
        app,
        terminal,
        tx,
        rx,
        reader_thread,
        server_thread,
    };
    // The chat-first entry, exactly as `run` performs it after the handshake (spec §5 (v2)).
    let effects = harness.app.entry(continue_session);
    perform_effects(&mut harness.app, effects);
    harness.settle();
    assert!(
        harness.app.session().is_some(),
        "entry lands in a session (spec §5 (v2))"
    );
    harness
}

/// [`start_with`] in the default (no `--continue`) shape.
fn start(db_path: &Path) -> Harness {
    start_with(db_path, false)
}

impl Harness {
    /// Deliver keys through the crate's own `ScriptedInput` (spec §9): synchronously onto
    /// the one channel, in order, before this returns.
    fn feed(&self, keys: Vec<KeyEvent>) {
        Box::new(ScriptedInput::new(keys)).start(self.tx.clone());
    }

    /// Type `text` and press Enter.
    fn feed_line(&self, text: &str) {
        let mut keys = chars(text);
        keys.push(key(KeyCode::Enter));
        self.feed(keys);
    }

    /// One pass of the machine through the crate's own [`step`] (update → perform effects →
    /// redraw) — the same function `run_loop` uses.
    fn step_event(&mut self, event: AppEvent) -> LoopControl {
        step(&mut self.terminal, &mut self.app, event).expect("step")
    }

    /// Process channel events until `done(&app)` holds; a timeout mints `Tick` exactly as
    /// `run_loop` does (spec §3.3). Panics loudly after 10 s.
    fn pump_until(&mut self, what: &str, done: impl Fn(&App<std::io::PipeWriter>) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(&self.app) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            match self.rx.recv_timeout(Duration::from_millis(TICK_MS)) {
                Ok(event) => {
                    self.step_event(event);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    self.step_event(AppEvent::Tick);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    panic!("channel disconnected while waiting for {what}")
                }
            }
        }
    }

    /// Drain the channel until the app is idle (nothing in flight, nothing queued) and the
    /// wire has been quiet for a couple of ticks. The quiet window suffices for the
    /// `stream/subscribe` replay's stragglers: the server writes them before (and its
    /// response ordering around) the frames already drained, so only reader-thread
    /// scheduling separates them from us. Panics loudly after 20 s.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(
                Instant::now() < deadline,
                "settle timed out with {:?} in flight",
                self.app.client().in_flight()
            );
            let busy =
                self.app.client().in_flight().is_some() || self.app.queued_submit().is_some();
            let wait = if busy {
                // A request is outstanding: wait patiently (an echo turn is fast, CI is CI).
                Duration::from_secs(2)
            } else {
                // Idle: two ticks of silence means settled.
                Duration::from_millis(2 * TICK_MS)
            };
            match self.rx.recv_timeout(wait) {
                Ok(event) => {
                    self.step_event(event);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !busy {
                        return;
                    }
                    // Mirror run_loop: a timeout mints a Tick (spec §3.3).
                    self.step_event(AppEvent::Tick);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// The last-drawn `TestBackend` buffer as trimmed rows ([`step`] redraws after every
    /// event, so the buffer is current).
    fn snapshot(&self) -> Vec<String> {
        let buffer = self.terminal.backend().buffer();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer.cell((x, y)).expect("cell inside area").symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    /// Every chat item's user/assistant text, in order — the chat-projection content
    /// asserts (spec §5 (v2)).
    fn chat_texts(&self) -> Vec<String> {
        self.app
            .chat()
            .items()
            .iter()
            .filter_map(|item| match item {
                ChatItem::User { text, .. } => Some(text.clone()),
                ChatItem::Assistant { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }
}

/// Drops the write half (inside the `App`'s `Client`), which EOFs the server's reader —
/// `serve` returns `Ok(())`, the server's writer closes, the reader thread sees EOF and
/// returns — the same chain `run`'s teardown and `cli::shut_down` rely on (spec §3.3).
/// Joins BOTH handles and asserts both exits are clean.
fn shut_down_and_assert_clean(harness: Harness) {
    let Harness {
        app,
        terminal,
        tx,
        rx,
        reader_thread,
        server_thread,
    } = harness;
    drop(terminal);
    drop(tx);
    drop(app);
    let joined = server_thread.join().expect("server thread must not panic");
    assert!(joined.is_ok(), "server thread exited with {joined:?}");
    reader_thread
        .join()
        .expect("reader thread returns after the server EOFs");
    drop(rx);
}

// ---------------------------------------------------------------------------------------
// (1) The chat-first full session (spec §5 (v2))
// ---------------------------------------------------------------------------------------

/// Entry lands directly in a session (create → subscribe, no picker) → say through the
/// REAL turn path (`EchoIngredients` serves `TurnExecution`) → the chat view renders "you"
/// and assistant items with no wire noise → `/context` → `/export` writes the real file.
#[test]
fn entry_lands_in_a_session_and_say_renders_chat_items() {
    let db_path = unique_temp_path("full-session", "db");
    let export_path = unique_temp_path("full-session-export", "jsonl");
    let mut harness = start(&db_path);

    // The entry created the session in the process cwd with the "none" placeholder model
    // (spec §5 (v2)) and the subscribe replay delivered the SERVER-authored Preamble as
    // the chat's "session started" line.
    let summary = harness.app.session().expect("entry created a session");
    assert_eq!(summary.cwd, harness_cwd());
    assert_eq!(summary.model, "none");
    assert!(
        harness
            .app
            .chat()
            .items()
            .iter()
            .any(|i| matches!(i, ChatItem::SessionStart { tools } if *tools > 0)),
        "the Preamble replay projected the session-started line: {:?}",
        harness.app.chat().items()
    );

    // Say, through the real served turn path. EchoProvider answers one "done" block.
    harness.feed_line("hello wire");
    harness.settle();
    assert_eq!(harness.app.turn(), TurnState::Idle, "the turn completed");
    let texts = harness.chat_texts();
    assert!(
        texts.iter().any(|t| t == "hello wire"),
        "the said line projected as a chat User item: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "done"),
        "the echo turn's AssistantMessage projected: {texts:?}"
    );

    // The screen shows the chat tail — the "you" gutter, no raw protocol vocabulary — and
    // the v2 status bar (spec §5 (v2)): idle · no provider (model "none") · short id.
    let rows = harness.snapshot();
    let all = rows.join("\n");
    assert!(all.contains("❯ hello wire"), "{all}");
    assert!(all.contains("done"), "{all}");
    assert!(
        !all.contains("surface/"),
        "no wire noise in the chat: {all}"
    );
    assert!(!all.contains("journal/"), "{all}");
    let status = rows.last().expect("status row");
    assert!(status.contains("idle"), "{status}");
    assert!(status.contains("no provider"), "{status}");
    assert!(status.contains("/help"), "{status}");

    // /context renders the projection as a block (spec §5.3).
    harness.feed_line("/context");
    harness.settle();
    assert!(
        harness
            .app
            .chat()
            .items()
            .iter()
            .any(|i| matches!(i, ChatItem::Context(_))),
        "/context rendered a ContextView item"
    );

    // /export writes the real file through the real server.
    harness.feed_line(&format!("/export {}", export_path.display()));
    harness.settle();
    let exported_notice = harness
        .app
        .chat()
        .items()
        .iter()
        .rev()
        .find_map(|i| match i {
            ChatItem::Notice(t) if t.contains("exported") => Some(t.clone()),
            _ => None,
        })
        .expect("the exported-N-events notice rendered");
    let contents = std::fs::read_to_string(&export_path).expect("the export file exists");
    let lines = contents.lines().filter(|l| !l.trim().is_empty()).count();
    assert!(lines > 0, "the export holds events");
    assert!(
        exported_notice.contains(&format!("exported {lines} events")),
        "the notice's count matches the file: {exported_notice} vs {lines} lines"
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
    let _ = std::fs::remove_file(&export_path);
}

// ---------------------------------------------------------------------------------------
// (2) --continue and the subscription replay
// ---------------------------------------------------------------------------------------

/// A second run over the same db with `--continue` resumes the latest open session whose
/// cwd matches (spec §5 (v2)) — and the `stream/subscribe { from_seq: 0 }` replay rebuilds
/// the chat projection from the whole log (server spec §6.2's no-gap/no-duplicate replay).
#[test]
fn continue_resumes_the_latest_open_session_and_replay_rebuilds_the_chat() {
    let db_path = unique_temp_path("continue", "db");

    // First run: entry creates, one real turn lands.
    let mut harness = start(&db_path);
    let first_id = harness.app.session().expect("created").id.clone();
    harness.feed_line("remember me");
    harness.settle();
    assert_eq!(harness.app.turn(), TurnState::Idle);
    shut_down_and_assert_clean(harness);

    // Second run, --continue: the entry chain is list → resume → subscribe, landing on the
    // SAME session, with the chat rebuilt from the replay.
    let harness = start_with(&db_path, true);
    assert_eq!(
        harness.app.session().expect("resumed").id,
        first_id,
        "--continue resumed the latest open session in this cwd"
    );
    let texts = harness.chat_texts();
    assert!(
        texts.iter().any(|t| t == "remember me"),
        "the prior turn's user message replayed into the chat: {texts:?}"
    );
    assert!(
        texts.iter().any(|t| t == "done"),
        "the prior turn's assistant message replayed: {texts:?}"
    );
    // The raw view holds the same history whole, gap-free from seq 0.
    let seqs: Vec<Option<Seq>> = harness
        .app
        .transcript()
        .blocks()
        .iter()
        .map(|b| b.seq)
        .collect();
    assert!(
        seqs.len() >= 8,
        "preamble + the turn's events replayed: {seqs:?}"
    );
    let expected: Vec<Option<Seq>> = (0..seqs.len() as u64).map(|n| Some(Seq(n))).collect();
    assert_eq!(seqs, expected, "gap-free, in order, from seq 0");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

// ---------------------------------------------------------------------------------------
// (3) The /sessions overlay (spec §5 (v2))
// ---------------------------------------------------------------------------------------

/// `/sessions` opens the modal overlay with humane rows (relative time, turn count, cwd
/// basename, short id) over the live session; Esc closes it back to the chat.
#[test]
fn sessions_overlay_lists_humane_rows_and_esc_closes() {
    let db_path = unique_temp_path("overlay", "db");
    let mut harness = start(&db_path);
    harness.feed_line("hello");
    harness.settle();

    harness.feed_line("/sessions");
    harness.settle();
    assert!(
        harness.app.ui().overlay.is_some(),
        "the overlay opened over the session screen"
    );
    let rows = harness.snapshot();
    let all = rows.join("\n");
    assert!(all.contains("sessions"), "{all}");
    // Humane labels (spec §5 (v2)): a relative time, a turn count, the short id — not the
    // raw id/cwd/model columns of the v1 picker.
    assert!(all.contains("just now"), "{all}");
    assert!(all.contains("1 turn"), "{all}");
    let short: String = harness
        .app
        .session()
        .unwrap()
        .id
        .as_str()
        .chars()
        .take(8)
        .collect();
    assert!(all.contains(&short), "{all}");
    assert!(all.contains("Enter switch"), "{all}");
    assert!(!all.contains("model"), "no raw model column: {all}");

    harness.feed(vec![key(KeyCode::Esc)]);
    harness.settle();
    assert!(harness.app.ui().overlay.is_none(), "Esc closed the overlay");
    let rows = harness.snapshot();
    assert!(
        rows.iter().any(|r| r.contains("❯ hello")),
        "the chat view is back: {rows:?}"
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

// ---------------------------------------------------------------------------------------
// (4) The streaming assertion (inverted from the burst assertion — spec §10)
// ---------------------------------------------------------------------------------------

/// THE STREAMING ASSERTION — the inversion tui-crate.md §10 predicted, landed by the server
/// reader/writer split (server spec §6.4.2/§6.4.3, server-split-plan Task 4). This test used
/// to be THE BURST ASSERTION: `handle` was synchronous, notifications flushed only after the
/// turn returned, and the mid-turn assertion here pinned that between submit and burst the
/// chat gained ONLY the submit's local echo. That quiescence claim is the part that flipped
/// (spec §10's "to actively retire" paragraph names this test): the server now emits each
/// turn event at append time through its writer thread, so the turn's `stream/event`s
/// arrive — and render, in both views — live, WHILE the turn state is still `Running`,
/// strictly before the `TurnSubmitted` response that closes it (server spec §6.2's
/// response-last ordering is unchanged, now held by construction). The local echo itself is
/// presentation state (spec §5.6 (v2)) and survives the inversion: it still appears at
/// submit and is still reconciled in place by the streamed `UserMessage`.
#[test]
fn turn_events_render_live_mid_turn_before_the_turn_submitted_response() {
    let db_path = unique_temp_path("streaming", "db");
    let mut harness = start(&db_path);
    let chat_baseline = harness.app.chat().len();
    let raw_baseline = harness.app.transcript().len();

    // Submit, and process ONLY the scripted keys: the submit goes out and the running state
    // opens. The LOCAL ECHO (spec §5.6 (v2)) appears immediately — presentation state, not
    // an event render, so it needs no server frame.
    harness.feed_line("run a turn");
    harness.pump_until("turn/submit on the wire", |app| {
        app.client().in_flight().map(|p| p.method) == Some("turn/submit")
    });
    assert!(
        matches!(harness.app.turn(), TurnState::Running { .. }),
        "the running state opened at submit"
    );
    assert!(
        matches!(
            harness.app.chat().last(),
            Some(ChatItem::User { text, echo: EchoState::Pending }) if text == "run a turn"
        ),
        "the echo is pending until its event confirms it: {:?}",
        harness.app.chat().last()
    );

    // The stream: every one of the turn's `stream/event` notifications arrives — and feeds
    // both views — while the running state is still open, i.e. before the `TurnSubmitted`
    // response that closes it. Chat/transcript growth is snapshotted at the LAST mid-turn
    // moment so the render-live claim is proved against pre-response state, not against
    // whatever the response's own handling might have added.
    let mut turn_events = 0usize;
    let mut mid_turn_chat_len = harness.app.chat().len();
    let mut mid_turn_confirmed_user = 0usize;
    let mut mid_turn_assistant_done = 0usize;
    loop {
        let event = harness
            .rx
            .recv_timeout(Duration::from_secs(10))
            .expect("the turn's events stream while it runs");
        let was_running = matches!(harness.app.turn(), TurnState::Running { .. });
        let is_stream_event = matches!(&event, AppEvent::Frame(ServerMessage::Notification(_)));
        harness.step_event(event);
        if is_stream_event {
            assert!(
                was_running,
                "every turn event streams in while the turn is still running — before the \
                 TurnSubmitted response (server spec §6.4.2; §6.2's response-last ordering)"
            );
            turn_events += 1;
            // Snapshot what has rendered so far, STILL mid-turn.
            mid_turn_chat_len = harness.app.chat().len();
            let items = harness.app.chat().items();
            mid_turn_confirmed_user = items
                .iter()
                .filter(
                    |i| matches!(i, ChatItem::User { text, echo: EchoState::Confirmed } if text == "run a turn"),
                )
                .count();
            mid_turn_assistant_done = items
                .iter()
                .filter(|i| matches!(i, ChatItem::Assistant { text, .. } if text == "done"))
                .count();
        }
        if matches!(harness.app.turn(), TurnState::Idle) {
            break; // the destructured TurnSubmitted closed the running state (spec §5.2)
        }
    }
    // The minimum served-turn event set (cli e2e's documented shape): TurnStarted,
    // StepStarted, UserMessage, AssistantMessage, StepEnded, TurnEnded (+ a latency Metric).
    assert!(
        turn_events >= 6,
        "the whole turn streamed, got {turn_events} events"
    );
    // THE INVERSION: the conversation rendered MID-TURN. Before the response closed the
    // running state, the chat had already grown past the echo, the streamed `UserMessage`
    // had already reconciled the pending echo in place (spec §5.6 (v2) — exactly one
    // confirmed item, never a duplicate), and the assistant's text had already rendered.
    assert!(
        mid_turn_chat_len > chat_baseline + 1,
        "chat items render live, mid-turn — not as a post-turn burst (server spec §6.4.2)"
    );
    assert_eq!(
        mid_turn_confirmed_user, 1,
        "the streamed UserMessage reconciled the echo while the turn was still running"
    );
    assert_eq!(
        mid_turn_assistant_done, 1,
        "the assistant's text rendered while the turn was still running"
    );
    assert_eq!(
        harness.app.transcript().len(),
        raw_baseline + turn_events,
        "the raw view keeps one block per streamed event, in seq order (spec §6)"
    );
    // The chat projection gained the CONVERSATION — the user and assistant items — while
    // the journal bookkeeping stayed hidden (spec §5 (v2)).
    let new_items = &harness.app.chat().items()[chat_baseline..];
    assert!(
        new_items.len() < turn_events,
        "journal bookkeeping is hidden from the chat: {new_items:?}"
    );

    harness.settle();
    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

// ---------------------------------------------------------------------------------------
// (5) Shutdown
// ---------------------------------------------------------------------------------------

/// `/quit` returns from the crate's own [`run_loop`], the server thread joins `Ok(())`, and
/// no join handle leaks except the documented input thread — and under `ScriptedInput`
/// (spec §9) not even that: the script delivers synchronously and spawns no thread at all.
/// The real detached thread exists only in `CrosstermInput` (spec §3.3, recorded as
/// spec §12 Q2).
#[test]
fn slash_quit_returns_and_the_server_thread_joins_clean() {
    let db_path = unique_temp_path("shutdown", "db");
    let mut harness = start(&db_path);

    // Feed /quit and hand the machine to the REAL loop: recv_timeout(TICK), Tick minting,
    // Effect::Quit honoured — `run_loop` is exactly what `run` drives (spec §3.3).
    harness.feed_line("/quit");
    run_loop(&mut harness.terminal, &mut harness.app, &harness.rx)
        .expect("run_loop returns once /quit's Effect::Quit is performed");

    // Teardown in `run`'s order: dropping the app drops the write half, the server EOFs and
    // joins Ok(()), the reader thread returns. Both joins are asserted inside.
    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

// ---------------------------------------------------------------------------------------
// (6) The coverage checklist (spec §11.2)
// ---------------------------------------------------------------------------------------

/// A clock pinned to a fixed instant, for the canned-frame walk below (workspace
/// invariant: injected time).
struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

/// Spec §11.2's measurement, as a test that walks the list, not prose: every protocol
/// method the REPL exercises — `initialize`, `session/create|list|resume|close`,
/// `log/append` (fallback arm), `turn/submit`, `log/context|events|eventsBySeq|export`,
/// `stream/subscribe|unsubscribe` — is reachable from a v2 TUI code path. Each method is
/// reached by driving the actual path (the chat-first entry, keys through the screen and
/// the `/sessions` overlay, the slash commands, the handshake) over canned frames,
/// collecting `Request::method()` from the emitted `Effect::Send`s; asserting SET EQUALITY
/// also pins that the TUI emits nothing beyond the REPL's list — no
/// steering/approvals/compaction request exists in any TUI code path (spec §4; plan Global
/// Constraint 4). *(Amended 2026-08-22: the server now SERVES `Steering`/`Approvals` — the
/// §6.4 split landed, tui spec §4's amendment — but this crate has not grown their
/// affordances yet; the set equality stays exact until the follow-up client plan adds
/// them, at which point this list gains their methods deliberately.)*
///
/// The v2 routes (spec §5 (v2)): `session/create` + `stream/subscribe` live on the entry
/// flow, `session/list` behind `/sessions` (and `--continue`), `session/resume` +
/// `stream/unsubscribe` behind the overlay's switch chain (and `--continue`),
/// `session/close` behind the overlay's `c`, `log/events`/`log/eventsBySeq` behind
/// `/log`/`/seq`, `log/append` on the fallback say arm. `/model` (tui-crate.md §5.8) adds
/// NO protocol method: a model switch rides the same
/// `stream/unsubscribe` → `session/create` → `stream/subscribe` chain as `/new` (a
/// session's model is fixed at its start, so a switch IS a new session), and the picker
/// itself is local `RunOptions` data — so the set equality below needs no new entry.
#[test]
fn coverage_checklist_every_repl_method_is_reachable_from_a_tui_code_path() {
    let mut reached: BTreeSet<String> = BTreeSet::new();

    // `initialize` — sent by `Client::handshake`, the one request that exists before the
    // loop does (spec §3.2).
    {
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "type": "initialized",
                "protocol_version": 0,
                "server_version": "test",
                "schema_version": 1,
                "capabilities": {"served": ["sessions"], "not_yet_served": []}
            }
        });
        let mut reader = Cursor::new(format!("{reply}\n").into_bytes());
        let mut client = Client::new(Vec::new());
        client
            .handshake(&mut reader)
            .expect("handshake against the canned reply");
        reached.insert("initialize".to_string());
    }

    /// Record every emitted `Send`'s wire method, then perform the effects through the
    /// crate's own performer so the in-flight slot stays honest.
    fn record(reached: &mut BTreeSet<String>, app: &mut App<Vec<u8>>, effects: Vec<Effect>) {
        for effect in &effects {
            if let Effect::Send(request) = effect {
                reached.insert(request.method().to_string());
            }
        }
        perform_effects(app, effects);
    }

    /// Feed one canned server frame; follow-up sends (intents, queued submits) are
    /// recorded like any others.
    fn reply(reached: &mut BTreeSet<String>, app: &mut App<Vec<u8>>, value: serde_json::Value) {
        let message: ServerMessage = serde_json::from_value(value).expect("canned frame");
        let effects = app.update(AppEvent::Frame(message));
        record(reached, app, effects);
    }

    fn summary_json(id: &str, updated_at: u64) -> serde_json::Value {
        json!({
            "id": id, "cwd": "/w", "model": "none",
            "created_at": 0, "updated_at": updated_at, "next_seq": 0, "closed": false,
            "parent": null, "forked_from": null,
            "last_turn": null, "last_step": null
        })
    }

    fn press(reached: &mut BTreeSet<String>, app: &mut App<Vec<u8>>, keys: Vec<KeyEvent>) {
        for k in keys {
            let effects = app.update(AppEvent::Key(k));
            record(reached, app, effects);
        }
    }

    fn line(reached: &mut BTreeSet<String>, app: &mut App<Vec<u8>>, text: &str) {
        let mut keys = chars(text);
        keys.push(key(KeyCode::Enter));
        press(reached, app, keys);
    }

    let connected = |capabilities: Capabilities| Connected {
        capabilities,
        protocol_version: 0,
        schema_version: 1,
        server_version: "test".to_string(),
    };

    // The served walk: today's capability set (`TurnExecution` served).
    let mut app = App::new(
        Client::new(Vec::new()),
        connected(Capabilities::v1_without_loop()),
        Box::new(FixedClock),
        "/w".to_string(),
        Vec::new(),
    );

    // session/create + stream/subscribe — the chat-first entry (spec §5 (v2)), exactly
    // what `run` issues.
    let effects = app.entry(false);
    record(&mut reached, &mut app, effects); // create, id 1
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "session_created", "summary": summary_json("s1", 100)}
        }),
    ); // fires subscribe, id 2
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "subscribed", "session": "s1", "from_seq": 0}
        }),
    );

    // turn/submit — plain text with TurnExecution served (spec §5.2).
    line(&mut reached, &mut app, "hi"); // id 3
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 3,
            "result": {"type": "turn_submitted", "session": "s1", "turn": 0,
                       "reason": "completed"}
        }),
    );

    // log/context, log/events, log/eventsBySeq, log/export — the slash commands
    // (spec §5.3's table), each answered (ids 4..=7, continuing the client's sequential
    // minting) so the slot frees for the next.
    for (next_id, (text, canned)) in (4u64..).zip([
        (
            "/context",
            json!({"type": "context", "context": {
            "system_prompt": null, "tools": [], "nodes": [], "replace_generation": 0}}),
        ),
        (
            "/log",
            json!({"type": "events", "events": [], "next_seq": 0}),
        ),
        (
            "/seq 0",
            json!({"type": "events", "events": [], "next_seq": 0}),
        ),
        (
            "/export /tmp/never-written.jsonl",
            json!({"type": "exported", "path": "/tmp/never-written.jsonl", "events": 0}),
        ),
    ]) {
        line(&mut reached, &mut app, text);
        reply(
            &mut reached,
            &mut app,
            json!({
                "jsonrpc": "2.0", "id": next_id, "result": canned
            }),
        );
    }

    // session/list — /sessions opens the overlay (spec §5 (v2)).
    line(&mut reached, &mut app, "/sessions"); // id 8
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 8,
            "result": {"type": "sessions", "sessions": [
                summary_json("s1", 100), summary_json("s2", 200)]}
        }),
    );
    // stream/unsubscribe + session/resume — Enter on the newest row (s2, not current)
    // drives the switch chain: unsubscribe → resume → subscribe (spec §5 (v2)).
    press(&mut reached, &mut app, vec![key(KeyCode::Enter)]); // unsubscribe, id 9
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 9,
            "result": {"type": "unsubscribed", "session": "s1"}
        }),
    ); // fires resume, id 10
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 10,
            "result": {"type": "session_resumed", "summary": summary_json("s2", 200),
                       "repaired": []}
        }),
    ); // fires subscribe, id 11
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 11,
            "result": {"type": "subscribed", "session": "s2", "from_seq": 0}
        }),
    );

    // session/close — c on the overlay's selected row (spec §5 (v2)); its reply's intent
    // re-issues session/list (already recorded).
    line(&mut reached, &mut app, "/sessions"); // id 12
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 12,
            "result": {"type": "sessions", "sessions": [
                summary_json("s1", 300), summary_json("s2", 200)]}
        }),
    );
    press(&mut reached, &mut app, vec![key(KeyCode::Char('c'))]); // close s1, id 13
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 13,
            "result": {"type": "session_closed", "session": "s1"}
        }),
    ); // fires session/list, id 14
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 14,
            "result": {"type": "sessions", "sessions": [summary_json("s2", 200)]}
        }),
    );

    // log/append — the fallback say arm (spec §5.2): a fresh app whose handshake reported
    // TurnExecution not yet served, entered the same chat-first way.
    let mut fallback = App::new(
        Client::new(Vec::new()),
        connected(Capabilities {
            served: vec![
                hephaestus_protocol::Capability::Sessions,
                hephaestus_protocol::Capability::Append,
            ],
            not_yet_served: vec![hephaestus_protocol::Capability::TurnExecution],
        }),
        Box::new(FixedClock),
        "/w".to_string(),
        Vec::new(),
    );
    let effects = fallback.entry(false);
    perform_effects(&mut fallback, effects); // create, id 1 (already in `reached`)
    reply(
        &mut reached,
        &mut fallback,
        json!({
            "jsonrpc": "2.0", "id": 1,
            "result": {"type": "session_created", "summary": summary_json("s3", 100)}
        }),
    ); // subscribe, id 2
    reply(
        &mut reached,
        &mut fallback,
        json!({
            "jsonrpc": "2.0", "id": 2,
            "result": {"type": "subscribed", "session": "s3", "from_seq": 0}
        }),
    );
    line(&mut reached, &mut fallback, "hi"); // log/append, id 3

    // Spec §11.2's list, verbatim.
    let repl_list: BTreeSet<String> = [
        "initialize",
        "session/create",
        "session/list",
        "session/resume",
        "session/close",
        "log/append",
        "turn/submit",
        "log/context",
        "log/events",
        "log/eventsBySeq",
        "log/export",
        "stream/subscribe",
        "stream/unsubscribe",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(
        reached, repl_list,
        "every REPL method is reachable from a v2 TUI code path, and the TUI emits NOTHING \
         beyond the REPL's list (no steering/approvals/compaction affordance exists yet — \
         the server serves Steering/Approvals since the §6.4 split, but their TUI paths are \
         the client plan's work — spec §4 (amended), §11.2)"
    );
    // And the list is a subset of the protocol's own census, so a renamed method cannot
    // silently satisfy the checklist.
    for method in &reached {
        assert!(
            Request::METHODS.contains(&method.as_str()),
            "{method} is not a protocol method"
        );
    }
}
