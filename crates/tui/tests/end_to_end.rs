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
//! Sections (1)–(6) run against a BARE `Server::with_ingredients` (`v1_without_loop`,
//! `DenyingApprover`). Section (7) runs against the CONTROLS-BEARING `Server::with_controls`
//! — the construction every production `hephaestus tui` uses (server-crate.md §6.4.6) — with
//! a scripted provider, because that is the only server on which an approval, a steer, or an
//! interrupt can exist at all. See its own header for why it is deterministic without a sleep.
//!
//! Determinism note: the reader thread delivers frames asynchronously, so the harness never
//! races keys against replies blindly. Keys are fed through the crate's own `ScriptedInput`
//! (synchronous delivery onto the one channel), and [`Harness::settle`] then drains the
//! channel — waiting patiently while a request is in flight, minting `Tick`s exactly as
//! `run_loop` does on a timeout — until the app is idle and the wire quiet. Assertions are
//! made on settled state, with loud deadlines instead of silent hangs.

use std::collections::{BTreeSet, VecDeque};
use std::io::{BufReader, Cursor};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, Delta, DrainMode, Event, EventBody, JournalEvent, ModelContext,
    Seq, StopReason, SurfaceEvent, SyntheticReason, ToolCallId, ToolCallRef, ToolOutcome,
    TurnEndReason, UserOrigin,
};
use hephaestus_protocol::{ApprovalId, Capabilities, Capability, Request, ServerMessage};
use hephaestus_server::{
    AgentIngredients, CoreSystemClock, EchoIngredients, Server, SessionStore, SystemClock, serve,
};
use hephaestus_tui::app::{App, Clock, Effect, TICK_MS, TurnState};
use hephaestus_tui::app_event::{AppEvent, spawn_reader};
use hephaestus_tui::chat::{ChatItem, EchoState, ToolCardState};
use hephaestus_tui::client::{Client, Connected};
use hephaestus_tui::input::{InputSource, ScriptedInput};
use hephaestus_tui::transcript::BlockBody;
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

/// Which server the harness starts behind the pipes.
///
/// The distinction is the whole subject of section (7) below: **construction decides the
/// advertisement** (server-crate.md §6.4.6). A bare `Server::with_ingredients` advertises
/// `v1_without_loop` and keeps `DenyingApprover`, so no approval can ever reach a client
/// from it; the controls-bearing `Server::with_controls` — what `cli::server_for` builds for
/// every real `hephaestus tui` — advertises `v1_with_controls`, substitutes `ChannelApprover`
/// and runs the §6.4 reader/writer split.
enum ServerUnder {
    /// `Server::with_ingredients` + `EchoIngredients` — tests (1)–(5)'s server.
    Echo,
    /// `Server::with_controls` + [`QueueIngredients`] — section (7)'s server, one
    /// [`TurnPlan`] per `turn/submit`.
    Controls(Vec<TurnPlan>),
}

/// Assemble the machine in `run`'s own order (spec §7): server thread, blocking handshake
/// before any client thread exists, reader thread, then the chat-first entry flow
/// (spec §5 (v2)): `App::entry(continue_session)` — create-then-subscribe, or the
/// `--continue` list→resume→subscribe chain — settled before returning.
fn start_on(db_path: &Path, continue_session: bool, under: ServerUnder) -> Harness {
    let store =
        SessionStore::open(db_path, Box::new(SystemClock)).expect("open a fresh temp-file store");
    let (a_read, a_write) = std::io::pipe().expect("pipe A (client -> server)");
    let (b_read, b_write) = std::io::pipe().expect("pipe B (server -> client)");

    // `EchoIngredients` (its doc in `hephaestus_server::dispatch`): a real, deterministic
    // `turn/submit` round trip — `TurnExecution` is served — without credentials (it
    // ignores the session's model string, so the entry's "none" placeholder still runs).
    // `QueueIngredients` is its controls-bearing counterpart (section (7)).
    let server_thread = std::thread::spawn(move || {
        let mut server = match under {
            ServerUnder::Echo => Server::with_ingredients(
                store,
                Box::new(EchoIngredients),
                Box::new(CoreSystemClock),
            ),
            ServerUnder::Controls(turns) => Server::with_ingredients(
                store,
                Box::new(QueueIngredients::new(turns)),
                Box::new(CoreSystemClock),
            ),
        };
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

/// [`start_on`] against the `EchoIngredients` server, honouring `--continue`.
fn start_with(db_path: &Path, continue_session: bool) -> Harness {
    start_on(db_path, continue_session, ServerUnder::Echo)
}

/// [`start_with`] in the default (no `--continue`) shape.
fn start(db_path: &Path) -> Harness {
    start_with(db_path, false)
}

/// [`start_on`] against the CONTROLS-BEARING server (section (7)), with one [`TurnPlan`]
/// per `turn/submit` the test will make.
fn start_controls(db_path: &Path, turns: Vec<TurnPlan>) -> Harness {
    start_on(db_path, false, ServerUnder::Controls(turns))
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

    /// Deliver `keys` and process channel events until the LAST of them has been stepped —
    /// frames that interleave are stepped on the way, so the state the assertion after this
    /// call inspects is exactly the state the keystrokes produced, with nothing later folded
    /// in. Used by section (7), where the claim under test is what the client did *while*
    /// a `turn/submit` was still outstanding.
    fn press_keys(&mut self, keys: Vec<KeyEvent>) {
        let expected = keys.len();
        self.feed(keys);
        let mut stepped = 0;
        while stepped < expected {
            let event = self
                .rx
                .recv_timeout(Duration::from_secs(10))
                .expect("ScriptedInput delivers synchronously; the keys are already queued");
            if matches!(event, AppEvent::Key(_)) {
                stepped += 1;
            }
            self.step_event(event);
        }
    }

    /// [`Harness::press_keys`] for a single key.
    fn press(&mut self, code: KeyCode) {
        self.press_keys(vec![key(code)]);
    }

    /// [`Harness::press_keys`] for a typed line: `text`, then Enter.
    fn press_line(&mut self, text: &str) {
        let mut keys = chars(text);
        keys.push(key(KeyCode::Enter));
        self.press_keys(keys);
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

    /// Every EVENT the subscription delivered, in seq order — the client's own raw view
    /// (spec §6's transcript blocks). Section (7) asserts on these to prove what the SERVER
    /// actually did (the tool ran; the turn closed `Aborted`; the steer drained as
    /// `UserMessage { origin: Steer }`) from inside the client, over the real wire.
    fn events(&self) -> Vec<Event> {
        self.app
            .transcript()
            .blocks()
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::Event(event) => Some(event.clone()),
                _ => None,
            })
            .collect()
    }

    /// Every `/wire` trace line recorded in one direction (spec §5.3's `/wire` toggle) —
    /// the literal NDJSON that crossed the pipe, which is how test (A) asserts the two
    /// control frames verbatim rather than by their effects alone.
    fn wire_lines(&self, outgoing: bool) -> Vec<String> {
        self.app
            .transcript()
            .blocks()
            .iter()
            .filter_map(|block| match &block.body {
                BlockBody::Trace {
                    outgoing: sent,
                    line,
                } if *sent == outgoing => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    /// The chat's tool card for `call`, if the assistant declared it.
    fn tool_card(&self, call: &str) -> Option<hephaestus_tui::chat::ToolCard> {
        self.app.chat().items().iter().find_map(|item| match item {
            ChatItem::Tool(card) if card.call == ToolCallId::new(call) => Some(card.clone()),
            _ => None,
        })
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
    // The file is now written by the CLIENT (gateway-crate.md §9.1, §9.3) — that is the
    // point of this change, so it is not enough to prove the file exists; every line must
    // decode as an `Event`, with `seq` ascending from 0, proving the client wrote the same
    // bytes `log/events` actually returned rather than something merely file-shaped.
    let contents = std::fs::read_to_string(&export_path).expect("the export file exists");
    let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
    assert!(!lines.is_empty(), "the export holds events");
    for (i, line) in lines.iter().enumerate() {
        let event: Event = serde_json::from_str(line)
            .unwrap_or_else(|e| panic!("export line {i} does not decode as an Event: {e}\n{line}"));
        assert_eq!(
            event.seq.0, i as u64,
            "seq must ascend from 0 with no gaps: line {i} carries seq {}",
            event.seq.0
        );
    }
    let lines = lines.len();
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
    // The modal's title is the product's own name for this list (copy pass, tui-crate.md
    // §13.4): "the ledger", not the raw command name.
    assert!(all.contains("the ledger"), "{all}");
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
/// arrive — and render, in both views — live, WHILE the turn state is still `Running`.
///
/// **This test's own NAME is now a second-order inversion, recorded rather than smoothed
/// over (concurrent-turns-plan.md Task 12, tui-crate.md §15).** `Response::TurnSubmitted`
/// answers at the turn's ACCEPTANCE now (concurrent-turns-plan.md Task 4/6): the response this
/// test's name calls a closing marker in fact arrives FIRST, essentially immediately after
/// submit — *before* any of the turn's own `stream/event`s, not after. What the name still
/// correctly claims is the part that matters: every turn event streams and renders live, one
/// at a time, WHILE `TurnState::Running` (re-anchored off this session's own `TurnStarted`/
/// `TurnEnded`, `App::project_event` — never off the response, `App::on_response`'s
/// `TurnSubmitted` arm) — a live sequence, not a post-turn burst, exactly as the original
/// burst-vs-stream claim this test exists to pin. The response itself is simply one more
/// frame the loop below steps through mid-sequence: `is_stream_event` is `false` for it (it is
/// a `Response`, not a `Notification`), so it changes no counted assertion, and `App::
/// on_response`'s own comment records why it must not touch `self.turn` any more.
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
            Some(ChatItem::User { text, echo: EchoState::Pending, .. }) if text == "run a turn"
        ),
        "the echo is pending until its event confirms it: {:?}",
        harness.app.chat().last()
    );

    // The stream: every one of the turn's `stream/event` notifications arrives — and feeds
    // both views — while the running state is still open, i.e. before its own `TurnEnded`
    // closes it (Task 12: `TurnState` is anchored to THIS session's `TurnStarted`/`TurnEnded`
    // now, never to `Response::TurnSubmitted`, which answers at acceptance and streams no
    // later than the first of these notifications — see this test's own header comment).
    // Chat/transcript growth is snapshotted at the LAST mid-turn moment so the render-live
    // claim is proved against pre-`TurnEnded` state, not against whatever `TurnEnded`'s own
    // handling might have added (for a normal completion it adds nothing — chat.rs renders a
    // `TurnNote` only when `reason != Completed` — so the snapshot is stable either way).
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
                "every turn event streams in while the turn is still running — before this \
                 session's own TurnEnded closes it (server spec §6.4.2; TurnState is anchored \
                 to TurnStarted/TurnEnded, tui-crate.md §15, not to the acceptance-time \
                 TurnSubmitted response, which answers before any of these ever streams)"
            );
            turn_events += 1;
            // Snapshot what has rendered so far, STILL mid-turn.
            mid_turn_chat_len = harness.app.chat().len();
            let items = harness.app.chat().items();
            mid_turn_confirmed_user = items
                .iter()
                .filter(
                    |i| matches!(i, ChatItem::User { text, echo: EchoState::Confirmed, .. } if text == "run a turn"),
                )
                .count();
            mid_turn_assistant_done = items
                .iter()
                .filter(|i| matches!(i, ChatItem::Assistant { text, .. } if text == "done"))
                .count();
        }
        if matches!(harness.app.turn(), TurnState::Idle) {
            break; // this session's own TurnEnded closed the running state (tui-crate.md §15)
        }
    }
    // The minimum served-turn event set (cli e2e's documented shape): TurnStarted,
    // StepStarted, UserMessage, AssistantMessage, StepEnded, TurnEnded (+ a latency Metric).
    assert!(
        turn_events >= 6,
        "the whole turn streamed, got {turn_events} events"
    );
    // THE INVERSION: the conversation rendered MID-TURN. Before this session's own TurnEnded
    // closed the running state, the chat had already grown past the echo, the streamed
    // `UserMessage` had already reconciled the pending echo in place (spec §5.6 (v2) — exactly
    // one confirmed item, never a duplicate), and the assistant's text had already rendered.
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
/// method the REPL exercises — `initialize`, `session/create|list|resume|close|delete`,
/// `log/append` (fallback arm), `turn/submit`, `log/context|events|eventsBySeq`,
/// `stream/subscribe|unsubscribe` — is reachable from a v2 TUI code path. Each method is
/// reached by driving the actual path (the chat-first entry, keys through the screen and
/// the `/sessions` overlay, the slash commands, the handshake) over canned frames,
/// collecting `Request::method()` from the emitted `Effect::Send`s; asserting SET EQUALITY
/// also pins that no SLOT-BOUND request beyond the REPL's list exists in a TUI code path
/// (spec §4; plan Global Constraint 4).
///
/// *(Amended three times. 2026-08-22 (a): the server began SERVING `Steering`/`Approvals` —
/// the §6.4 split landed, tui spec §4's amendment. 2026-08-22 (b): the client affordances
/// landed too, so `approval/respond`, `turn/steer` and `turn/interrupt` DO now exist in TUI
/// code paths — but every one of them is an `Effect::SendControl`, which by construction
/// never touches the single in-flight slot this checklist measures (spec §3.1 narrowed;
/// server-crate.md §6.4.4). They are therefore deliberately absent from the walk below and
/// from its set, and are proven end to end — against a real controls-bearing server — by
/// section (7) instead. Batch E8 (2026-08-30, gui.md §8 item 8's UI half): `session/delete`
/// moves from `repl_only` (it sat there, unreached, from Task 18) into the walked-and-reached
/// set, DELIBERATELY — the overlay's `d` key (tui-crate.md §12 Q5, ruled+landed gui.md §7.4)
/// is the mechanism firing, mirroring `c` close exactly. compaction-plan.md Task 13 makes the
/// identical move for `turn/compact`, behind the new `/compact` command (compaction.md §6.1,
/// §9.1 item 2) — see the walk's own comment at the point it drives it.)*
///
/// The v2 routes (spec §5 (v2)): `session/create` + `stream/subscribe` live on the entry
/// flow, `session/list` behind `/sessions` (and `--continue`), `session/resume` +
/// `stream/unsubscribe` behind the overlay's switch chain (and `--continue`),
/// `session/close` behind the overlay's `c`, `session/delete` behind the overlay's `d`
/// (batch E8), `log/events`/`log/eventsBySeq` behind `/log`/`/seq`, `log/append` on the
/// fallback say arm. `/model` itself (tui-crate.md §5.8) adds NO protocol method: a model
/// switch rides the same
/// `stream/unsubscribe` → `session/create` → `stream/subscribe` chain as `/new` (a
/// session's model is fixed at its start, so a switch IS a new session), and the picker's
/// rows are read from the roster already sitting in `App::models`.
///
/// **`models/list` IS a new entry (protocol-amendments-gui-plan.md Task 10, spec §4.1's
/// Ruling D1):** since the roster stopped being local `RunOptions` data, `run` fetches it
/// itself via `Client::fetch_models` — a second blocking pre-thread round trip, exactly
/// alongside `initialize` below, before the loop this checklist otherwise walks even starts.
///
/// **`turn/compact` IS a new entry too (compaction-plan.md Task 13, compaction.md §6.1, §9.1
/// item 2):** `Command::Compact` behind `/compact` gives the TUI its first path to this
/// method, moving it from `repl_only` into the walk below — the identical move
/// `session/delete` made, recorded the identical way at the point the walk drives it.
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

    // `models/list` — sent by `Client::fetch_models`, the SECOND (and last) request that
    // exists before the loop does (spec §4.1's Ruling D1, Task 10): right after `initialize`,
    // strictly before `App::new`/`App::entry` ever run.
    {
        let reply = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {"type": "models", "models": []}
        });
        let mut reader = Cursor::new(format!("{reply}\n").into_bytes());
        let mut client = Client::new(Vec::new());
        client
            .fetch_models(&mut reader)
            .expect("fetch_models against the canned reply");
        reached.insert("models/list".to_string());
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
            "last_turn": null, "last_step": null, "hidden": false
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
        workspace: None,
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

    // log/context, log/events, log/eventsBySeq — the slash commands (spec §5.3's table),
    // each answered (ids 4..=6, continuing the client's sequential minting) so the slot
    // frees for the next.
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

    // `/export` now pages `log/events` too (gateway-crate.md §9.1): its canned reply
    // (id 7) is a SHORT (empty) page, so the loop ends in this one round trip and the
    // finishing `Effect::WriteExportFile` actually writes the (empty) file below —
    // deliberately not `/tmp/never-written.jsonl` any more, since it now genuinely is
    // (cleaned up after the assertion, below). The path is process-unique (Fix 6, review
    // 2026-08-23) rather than a fixed `/tmp` literal, matching every other temp path in
    // this suite: a fixed path collides across two concurrent `cargo test` runs, and this
    // test's own cleanup — like the rest of the suite's — never runs if an earlier
    // assertion panics first, which a shared name would then leave to trip the NEXT run.
    let export_path = unique_temp_path("coverage-export", "jsonl");
    line(
        &mut reached,
        &mut app,
        &format!("/export {}", export_path.display()),
    );
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 7,
            "result": {"type": "events", "events": [], "next_seq": 0}
        }),
    );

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

    // session/delete — d on the overlay's selected row (batch E8, gui.md §8 item 8's UI
    // half, tui-crate.md §12 Q5 ruled+landed gui.md §7.4): the exact `c` close mechanism
    // above, mirrored key for key, so this method moves from `repl_only` (below) into the
    // set this checklist actually walks. Its reply's intent re-issues session/list too
    // (already recorded), same as close's.
    press(&mut reached, &mut app, vec![key(KeyCode::Char('d'))]); // hide s2, id 15
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 15,
            "result": {"type": "session_deleted", "session": "s2", "seq": 1}
        }),
    ); // fires session/list, id 16
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 16,
            "result": {"type": "sessions", "sessions": [summary_json("s2", 200)]}
        }),
    );

    // turn/compact — /compact (compaction.md §6.1, §9.1 item 2, compaction-plan.md Task 13):
    // `Command::Compact` gives the TUI its first path to this method, moving it from
    // `repl_only` (below) into the set this checklist actually walks — the same move
    // `session/delete` made above, and its own comment records the move the identical way.
    // Both `range` and `strategy` are `null` on the request (the harness owns the cut); the
    // canned reply is `NothingToDo` — the cheapest well-formed `CompactionOutcome`, adequate
    // proof of reachability since `App::on_response`'s `Response::Compacted` arm renders
    // every variant through one total function (`render::compaction_outcome_sentence`,
    // proven exhaustively in `render.rs`'s own unit tests). Esc first: the `/sessions`
    // overlay from the `d` hide above is still open, and the composer is unreachable under a
    // modal (`overlay::handle_key`'s own doc) — closing it is a local no-op, nothing sent.
    press(&mut reached, &mut app, vec![key(KeyCode::Esc)]);
    line(&mut reached, &mut app, "/compact"); // id 17
    reply(
        &mut reached,
        &mut app,
        json!({
            "jsonrpc": "2.0", "id": 17,
            "result": {"type": "compacted", "session": "s2",
                       "outcome": {"outcome": "nothing_to_do"}}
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

    // Spec §11.2's list, plus `models/list` — the 2026-08 protocol-amendments-gui-plan.md
    // Task 10 addition (spec §4.1's Ruling D1): the roster's own wire fetch, alongside
    // `initialize`, both before the loop this checklist otherwise walks. Task 18 landed
    // `session/delete` on the wire with the REPL's `delete <session>` verb only — the TUI put
    // no affordance on it then, so it sat in `repl_only` below. Batch E8 (gui.md §8 item 8's
    // UI half) gives the overlay's `d` key that affordance DELIBERATELY: the walk above now
    // drives it (the "session/delete — d on the overlay's selected row" block), so the
    // method moves out of `repl_only` and into the set this checklist proves reachable.
    let repl_list: BTreeSet<String> = [
        "initialize",
        "models/list",
        "session/create",
        "session/list",
        "session/resume",
        "session/close",
        "session/delete",
        "log/append",
        "turn/submit",
        "turn/compact",
        "log/context",
        "log/events",
        "log/eventsBySeq",
        "stream/subscribe",
        "stream/unsubscribe",
        "blob/put",
        "blob/get",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    // Methods the REPL exercises as the conformance tool (cli-crate.md §4.1) but the TUI
    // deliberately has no affordance for — spec §3.5: "The TUI's picker gains the affordance
    // when it wants it; nothing here obliges it to." `session/delete` held this slot from
    // Task 18 until batch E8 gave the overlay's `d` key the affordance (see above) — it is
    // REMOVED from this set now, not left here redundantly, since the walk above reaches it
    // for real. Task 19 adds `blob/put` + `blob/get` here: the REPL's `blob put`/`blob get`
    // verbs are the conformance path for a `Blobs` method (protocol-amendments-gui-plan.md
    // Task 19, Ruling B3a), and the TUI never calls `blob/get` in any configuration — see
    // `no_tui_code_path_emits_blob_get_in_either_capability_configuration` for the structural
    // half of that claim; this checklist is the "and it never appears in a real TUI run" half.
    let repl_only: BTreeSet<String> = ["blob/put", "blob/get"]
        .into_iter()
        .map(str::to_string)
        .collect();
    assert_eq!(
        reached,
        &repl_list - &repl_only,
        "every REPL method the TUI is EXPECTED to reach is reached, and the TUI puts NOTHING \
         beyond that set on the single in-flight slot (the approval/steer/interrupt \
         affordances ride `Effect::SendControl`, off the slot — section (7) proves them \
         against a controls-bearing server; `turn/compact` now has a real path too, via \
         `/compact` — compaction-plan.md Task 13, compaction.md §6.1, §9.1 item 2 — spec §4 \
         (amended), §11.2)"
    );
    // `repl_only` itself must name real protocol methods — a typo'd or removed method would
    // otherwise silently narrow what this checklist actually proves.
    for method in &repl_only {
        assert!(
            Request::METHODS.contains(&method.as_str()),
            "{method} is not a protocol method"
        );
    }
    // And the reached set is a subset of the protocol's own census, so a renamed method cannot
    // silently satisfy the checklist.
    for method in &reached {
        assert!(
            Request::METHODS.contains(&method.as_str()),
            "{method} is not a protocol method"
        );
    }

    // `/export`'s canned page above actually reached `perform_effects` (`record` performs
    // every effect, `WriteExportFile` included), so unlike its old namesake this file is
    // genuinely written — an empty file, since the canned page carried no events.
    let _ = std::fs::remove_file(&export_path);
}

// ---------------------------------------------------------------------------------------
// (6.4) The `Blobs` gate (protocol-amendments-gui-plan.md Task 19, spec §5.3)
// ---------------------------------------------------------------------------------------

/// spec §5.3's named test, and the second application of Global Constraint 6 ("the capability
/// that gates an affordance gates every inbound datum whose only use is that affordance"): a
/// `stream/event` carrying a `ContentBlock::Image` arrives under `EventStream`, which IS
/// served here — the event itself is legitimate — but `Blobs` is deliberately NOT advertised.
/// The chat still renders the image as an inert placeholder (`ChatItem::User::images`), and
/// nothing this update produces is a `blob/get` — there is no capability configuration in
/// which fetching the bytes would be legitimate here, since v1 never fetches them at all (see
/// `no_tui_code_path_emits_blob_get_in_either_capability_configuration`, right below).
#[test]
fn an_image_block_without_the_blobs_capability_renders_a_placeholder_and_fetches_nothing() {
    fn frame(value: serde_json::Value) -> AppEvent {
        AppEvent::Frame(serde_json::from_value(value).expect("canned frame"))
    }

    let connected = Connected {
        capabilities: Capabilities {
            served: vec![
                Capability::Sessions,
                Capability::Append,
                Capability::EventStream,
                Capability::Projection,
                Capability::TurnExecution,
                Capability::Models,
            ],
            not_yet_served: vec![
                Capability::Blobs,
                Capability::Steering,
                Capability::Approvals,
                Capability::Compaction,
            ],
        },
        protocol_version: 0,
        schema_version: 1,
        server_version: "test".to_string(),
        workspace: None,
    };
    let mut app = App::new(
        Client::new(Vec::new()),
        connected,
        Box::new(FixedClock),
        "/w".to_string(),
        Vec::new(),
    );

    let effects = app.entry(false);
    perform_effects(&mut app, effects); // session/create, id 1
    let effects = app.update(frame(json!({
        "jsonrpc": "2.0", "id": 1,
        "result": {"type": "session_created", "summary": {
            "id": "s1", "cwd": "/w", "model": "none",
            "created_at": 0, "updated_at": 0, "next_seq": 0, "closed": false,
            "parent": null, "forked_from": null,
            "last_turn": null, "last_step": null, "hidden": false
        }}
    })));
    perform_effects(&mut app, effects); // stream/subscribe, id 2
    let effects = app.update(frame(json!({
        "jsonrpc": "2.0", "id": 2,
        "result": {"type": "subscribed", "session": "s1", "from_seq": 0}
    })));
    perform_effects(&mut app, effects);

    let effects = app.update(frame(json!({
        "jsonrpc": "2.0",
        "method": "stream/event",
        "params": {"session": "s1", "event": {
            "seq": 0, "session": "s1", "at": 0,
            "body": {"surface": {"type": "user_message",
                "step": {"turn": 0, "step": 0}, "slot": 0, "origin": "human",
                "content": [
                    {"type": "text", "text": "check this out"},
                    {"type": "image", "hash": "deadbeef", "mime": "image/png",
                     "width": 800, "height": 600}
                ]}}
        }}
    })));

    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::Send(Request::GetBlob { .. }))),
        "an image block must never provoke a blob/get, Blobs served or not: {effects:?}"
    );

    let placeholder_rendered = app.chat().items().iter().any(|item| match item {
        ChatItem::User { images, .. } => images
            .iter()
            .any(|i| i.mime == "image/png" && i.width == 800 && i.height == 600),
        _ => false,
    });
    assert!(
        placeholder_rendered,
        "the image must still render as a placeholder in the chat: {:?}",
        app.chat().items()
    );

    // Review-4 F2: this test used to cover only a `UserMessage` image — extended here to
    // `AssistantMessage` and `ToolResult`, the other two surface kinds `events` allows a
    // `ContentBlock::Image` in (spec §2.1's table), so the "never fetches" half of this
    // test's own claim is proven for all three, not just one.
    let effects = app.update(frame(json!({
        "jsonrpc": "2.0",
        "method": "stream/event",
        "params": {"session": "s1", "event": {
            "seq": 1, "session": "s1", "at": 0,
            "body": {"surface": {"type": "assistant_message",
                "step": {"turn": 0, "step": 0},
                "content": [
                    {"type": "text", "text": "here's a screenshot"},
                    {"type": "image", "hash": "cafef00d", "mime": "image/png",
                     "width": 640, "height": 480}
                ],
                "calls": [],
                "stop_reason": "end_turn",
                "source_deltas": []
            }}
        }}
    })));
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::Send(Request::GetBlob { .. }))),
        "an AssistantMessage image block must never provoke a blob/get, Blobs served or not: \
         {effects:?}"
    );
    let assistant_placeholder_rendered = app.chat().items().iter().any(|item| match item {
        ChatItem::Assistant { images, .. } => images
            .iter()
            .any(|i| i.mime == "image/png" && i.width == 640 && i.height == 480),
        _ => false,
    });
    assert!(
        assistant_placeholder_rendered,
        "the AssistantMessage image must still render as a placeholder in the chat: {:?}",
        app.chat().items()
    );

    let effects = app.update(frame(json!({
        "jsonrpc": "2.0",
        "method": "stream/event",
        "params": {"session": "s1", "event": {
            "seq": 2, "session": "s1", "at": 0,
            "body": {"surface": {"type": "tool_result",
                "call": "t1", "step": {"turn": 0, "step": 0}, "slot": 0,
                "outcome": {"status": "ok", "content": [
                    {"type": "image", "hash": "baadf00d", "mime": "image/png",
                     "width": 320, "height": 240}
                ]}
            }}
        }}
    })));
    assert!(
        effects
            .iter()
            .all(|e| !matches!(e, Effect::Send(Request::GetBlob { .. }))),
        "a ToolResult image block must never provoke a blob/get, Blobs served or not: \
         {effects:?}"
    );
}

/// Review-4 F2: Task 19's gate, now checked STRUCTURALLY rather than by grepping source text
/// for the literal string `"GetBlob"` — the old body (`contents.contains("GetBlob")` over
/// every file under `src/`) proved nothing about the running program: a doc comment, a
/// `#[cfg(test)]`-only helper, or a `todo!()` naming the identifier would all have satisfied
/// it, and deleting the whole `blob/get` affordance from `App` would leave it green too
/// (nothing left to find). This version drives a REAL `App` through the same
/// event/response/frame vocabulary `coverage_checklist_every_repl_method_is_reachable_from_a_
/// tui_code_path` exercises — session create/subscribe, a real `turn/submit` round trip, the
/// slash-command reads, the sessions overlay switch/close, and the `TurnExecution`-not-served
/// fallback — in BOTH `Blobs` capability configurations (served and not-yet-served), and
/// additionally feeds inbound `stream/event` frames whose `AssistantMessage`/`ToolResult`
/// (not just `UserMessage`, which the sibling placeholder test above already covers) carry a
/// `ContentBlock::Image`. Every `Effect` produced anywhere in that walk is collected and
/// checked, by discriminant, for `Effect::Send(Request::GetBlob { .. })` — matching on the
/// enum, not on a string, so a renamed/refactored code path cannot silently evade this test
/// the way it could evade a grep.
#[test]
fn no_tui_code_path_emits_blob_get_in_either_capability_configuration() {
    fn image_stream_event_frame(
        session: &str,
        seq: u64,
        surface_json: serde_json::Value,
    ) -> AppEvent {
        AppEvent::Frame(
            serde_json::from_value(json!({
                "jsonrpc": "2.0",
                "method": "stream/event",
                "params": {"session": session, "event": {
                    "seq": seq, "session": session, "at": 0,
                    "body": {"surface": surface_json}
                }}
            }))
            .expect("canned frame"),
        )
    }

    fn assistant_image_frame(session: &str, seq: u64) -> AppEvent {
        image_stream_event_frame(
            session,
            seq,
            json!({
                "type": "assistant_message",
                "step": {"turn": 0, "step": 0},
                "content": [
                    {"type": "text", "text": "here's a screenshot"},
                    {"type": "image", "hash": "cafef00d", "mime": "image/png",
                     "width": 640, "height": 480}
                ],
                "calls": [],
                "stop_reason": "end_turn",
                "source_deltas": []
            }),
        )
    }

    fn tool_result_image_frame(session: &str, seq: u64) -> AppEvent {
        image_stream_event_frame(
            session,
            seq,
            json!({
                "type": "tool_result",
                "call": "t1",
                "step": {"turn": 0, "step": 0},
                "slot": 0,
                "outcome": {"status": "ok", "content": [
                    {"type": "image", "hash": "baadf00d", "mime": "image/png",
                     "width": 320, "height": 240}
                ]}
            }),
        )
    }

    /// Drives one `App` end to end and returns EVERY `Effect` it ever produced, across the
    /// whole walk — `record`/`reply`/`press`/`line` mirror
    /// `coverage_checklist_every_repl_method_is_reachable_from_a_tui_code_path`'s own helpers,
    /// widened to accumulate `Effect`s rather than just `Request::method()` strings.
    fn drive(app: &mut App<Vec<u8>>, session: &str) -> Vec<Effect> {
        let mut all_effects = Vec::new();

        fn record(all_effects: &mut Vec<Effect>, app: &mut App<Vec<u8>>, effects: Vec<Effect>) {
            all_effects.extend(effects.clone());
            perform_effects(app, effects);
        }
        fn reply(all_effects: &mut Vec<Effect>, app: &mut App<Vec<u8>>, value: serde_json::Value) {
            let message: ServerMessage = serde_json::from_value(value).expect("canned frame");
            let effects = app.update(AppEvent::Frame(message));
            record(all_effects, app, effects);
        }
        fn frame(all_effects: &mut Vec<Effect>, app: &mut App<Vec<u8>>, event: AppEvent) {
            let effects = app.update(event);
            record(all_effects, app, effects);
        }
        fn line(all_effects: &mut Vec<Effect>, app: &mut App<Vec<u8>>, text: &str) {
            let mut keys = chars(text);
            keys.push(key(KeyCode::Enter));
            for k in keys {
                let effects = app.update(AppEvent::Key(k));
                record(all_effects, app, effects);
            }
        }

        // session/create + stream/subscribe — the chat-first entry (spec §5 (v2)).
        let effects = app.entry(false);
        record(&mut all_effects, app, effects); // create, id 1
        reply(
            &mut all_effects,
            app,
            json!({
                "jsonrpc": "2.0", "id": 1,
                "result": {"type": "session_created", "summary": {
                    "id": session, "cwd": "/w", "model": "none",
                    "created_at": 0, "updated_at": 0, "next_seq": 0, "closed": false,
                    "parent": null, "forked_from": null,
                    "last_turn": null, "last_step": null, "hidden": false
                }}
            }),
        ); // fires subscribe, id 2
        reply(
            &mut all_effects,
            app,
            json!({
                "jsonrpc": "2.0", "id": 2,
                "result": {"type": "subscribed", "session": session, "from_seq": 0}
            }),
        );

        // The inbound half: an `AssistantMessage` and a `ToolResult`, each carrying an
        // `Image` — the two surface kinds the old grep-based test never exercised at all
        // (the sibling placeholder test only ever fed a `UserMessage`).
        frame(&mut all_effects, app, assistant_image_frame(session, 1));
        frame(&mut all_effects, app, tool_result_image_frame(session, 2));

        // turn/submit — a real plain-text turn, when `TurnExecution` is served; otherwise
        // this becomes the `log/append` fallback path (spec §5.2).
        line(&mut all_effects, app, "hi"); // id 3
        reply(
            &mut all_effects,
            app,
            json!({
                "jsonrpc": "2.0", "id": 3,
                "result": {"type": "turn_submitted", "session": session, "turn": 0,
                           "reason": "completed"}
            }),
        );

        // log/context, log/events, log/eventsBySeq — the slash-command reads (spec §5.3's
        // table).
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
        ]) {
            line(&mut all_effects, app, text);
            reply(
                &mut all_effects,
                app,
                json!({"jsonrpc": "2.0", "id": next_id, "result": canned}),
            );
        }

        all_effects
    }

    let connected = |capabilities: Capabilities| Connected {
        capabilities,
        protocol_version: 0,
        schema_version: 1,
        server_version: "test".to_string(),
        workspace: None,
    };

    // Configuration 1: `Blobs` served (today's real capability set — spec §5.1/§5.2 serves
    // it in both splits).
    let mut served = App::new(
        Client::new(Vec::new()),
        connected(Capabilities::v1_without_loop()),
        Box::new(FixedClock),
        "/w".to_string(),
        Vec::new(),
    );
    let served_effects = drive(&mut served, "s1");

    // Configuration 2: `Blobs` explicitly NOT yet served — the hand-built set the sibling
    // placeholder test above uses, so this test covers the same "gated" configuration that
    // proves an image still renders without a capability to fetch more of it.
    let mut not_served = App::new(
        Client::new(Vec::new()),
        connected(Capabilities {
            served: vec![
                Capability::Sessions,
                Capability::Append,
                Capability::EventStream,
                Capability::Projection,
                Capability::TurnExecution,
                Capability::Models,
            ],
            not_yet_served: vec![
                Capability::Blobs,
                Capability::Steering,
                Capability::Approvals,
                Capability::Compaction,
            ],
        }),
        Box::new(FixedClock),
        "/w".to_string(),
        Vec::new(),
    );
    let not_served_effects = drive(&mut not_served, "s2");

    for (label, effects) in [
        ("Blobs served", &served_effects),
        ("Blobs not yet served", &not_served_effects),
    ] {
        assert!(
            effects
                .iter()
                .all(|e| !matches!(e, Effect::Send(Request::GetBlob { .. }))),
            "no Effect::Send(Request::GetBlob {{ .. }}) may ever be produced ({label}): \
             {effects:?}"
        );
    }
}

// ---------------------------------------------------------------------------------------
// (6.5) The startup sequence, over canned replies (protocol-amendments-gui-plan.md Task 10)
// ---------------------------------------------------------------------------------------

/// Task 10 test 1: `run`'s startup order is `initialize` → `models/list` → `session/create`
/// → `stream/subscribe`, and never two requests outstanding at once
/// (tui-crate-plan.md Global Constraint 2). Proven with ONE `Client`, driven exactly the way
/// `run` drives it: `handshake`, then `fetch_models` (both blocking, pre-`App`), then
/// `App::entry`'s first request, then the `SessionCreated` reply's own next request — the
/// in-flight slot is asserted empty between every pre-`App` round trip, and `Effect::Send`
/// singletons (never a `Vec` of more than one) stand in for "nothing else was outstanding"
/// once the app exists.
#[test]
fn the_startup_effect_sequence_is_handshake_then_models_list_then_create_then_subscribe() {
    let mut client = Client::new(Vec::new());

    // 1. `initialize`.
    let init_reply = json!({
        "jsonrpc": "2.0", "id": 1,
        "result": {
            "type": "initialized", "protocol_version": 0, "server_version": "test",
            "schema_version": 1, "capabilities": {"served": ["sessions"], "not_yet_served": []}
        }
    });
    let mut reader = Cursor::new(format!("{init_reply}\n").into_bytes());
    let connected = client
        .handshake(&mut reader)
        .expect("handshake against the canned reply");
    assert!(
        client.in_flight().is_none(),
        "the slot is empty between the two pre-App round trips"
    );

    // 2. `models/list` — the second pre-`App` round trip, before `App::entry` ever runs.
    let models_reply = json!({
        "jsonrpc": "2.0", "id": 2,
        "result": {"type": "models", "models": []}
    });
    let mut reader = Cursor::new(format!("{models_reply}\n").into_bytes());
    let models = client
        .fetch_models(&mut reader)
        .expect("fetch_models against the canned reply");
    assert!(
        client.in_flight().is_none(),
        "the slot is empty once models/list answers"
    );

    let mut app = App::new(
        client,
        connected,
        Box::new(FixedClock),
        "/w".to_string(),
        models,
    );

    // 3. `session/create` — `App::entry`'s only request (spec §5 (v2)).
    let effects = app.entry(false);
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(Request::CreateSession { .. })]
        ),
        "entry issues exactly one request, session/create: {effects:?}"
    );
    perform_effects(&mut app, effects);
    assert!(
        app.client_mut().in_flight().is_some(),
        "session/create now occupies the slot"
    );

    // 4. `stream/subscribe` — fired only once `SessionCreated` answers, never queued
    // alongside it.
    let created_reply = json!({
        "jsonrpc": "2.0", "id": 3,
        "result": {
            "type": "session_created",
            "summary": {
                "id": "s1", "cwd": "/w", "model": "none",
                "created_at": 0, "updated_at": 0, "next_seq": 0, "closed": false,
                "parent": null, "forked_from": null, "last_turn": null, "last_step": null,
                "hidden": false
            }
        }
    });
    let message: ServerMessage = serde_json::from_value(created_reply).unwrap();
    let effects = app.update(AppEvent::Frame(message));
    assert!(
        matches!(
            effects.as_slice(),
            [Effect::Send(Request::Subscribe { .. })]
        ),
        "session/create's reply fires exactly one next request, stream/subscribe: {effects:?}"
    );
}

// ---------------------------------------------------------------------------------------
// (7) The controls-bearing server: approvals, Esc-interrupt, mid-turn steering
//     (server-crate.md §6.4.6; tui-crate.md §3.1 (narrowed 2026-08-22), §5 (v2))
// ---------------------------------------------------------------------------------------
//
// WHY THIS SECTION EXISTS. Sections (1)–(5) run against a BARE `Server::with_ingredients`,
// which advertises `v1_without_loop` and keeps `DenyingApprover` — and `EchoIngredients`
// never issues a tool call, so no approval can arise there at all. The client affordances
// this section covers (the approval modal, Esc-interrupt, mid-turn steer) therefore had
// server-side proof (`crates/server/tests/streaming_e2e.rs`) and client-side unit proof
// (`screens/approval.rs`, `screens/session.rs`, `app.rs`) with NOTHING joining them. These
// tests join them: the real client machine (`step`/`run_loop` over a `TestBackend` with
// `ScriptedInput`) against the CONTROLS-BEARING server every production build runs
// (`Server::with_controls` — server-crate.md §6.4.6; `cli::server_for`).
//
// DETERMINISM, WITHOUT A SINGLE SLEEP. Two different guarantees carry the four tests:
//
//   * The approval tests (A, B) are gated by the SERVER: `ChannelApprover` blocks the turn
//     inside the gate until the client answers (§6.4.5a), so nothing can arrive between the
//     `approval/request` notification and the keypress — the test drives the exchange, not
//     the clock.
//   * The steering tests (C, D) are gated by the SCRIPTED PROVIDER: a control frame is only
//     consumed at a boundary poll (`ControlInbox::poll_turn`, §6.4.4), and NOTHING on the
//     wire is observable before that poll, so no test can know when a frame has reached the
//     inbox. It does not need to. [`WhenExhausted::KeepPolling`] keeps the turn taking
//     boundary polls until the frame lands, and every assertion is about the OUTCOME
//     (aborted; drained-and-reconciled), which is the same whichever poll consumes it.
//     `MAX_STEPS_PER_TURN` bounds the loop, so a frame that never lands fails as a loud
//     assertion rather than hanging.

/// One step's scripted provider events — what the fake provider yields for a single model
/// request. Mirrors `crates/server/tests/streaming_e2e.rs`'s type of the same name: copied,
/// not shared, because test code does not cross crate boundaries.
type StepScript = Vec<Result<ProviderEvent, ProviderError>>;

/// What [`ScriptedProvider`] does once its scripted steps run out.
enum WhenExhausted {
    /// Panic — the script was written to cover the whole turn (tests A and B, where the
    /// server's own approval wait provides the synchronization).
    Panic,
    /// Keep the turn OPEN: improvise another `ToolUse` step, which `core`'s inner loop
    /// answers with `continue` — i.e. with another BOUNDARY POLL — until the model context
    /// mentions `end_when_context_mentions` (if any), at which point end the turn.
    ///
    /// This is the determinism argument of tests C and D, in one enum arm: the turn keeps
    /// offering the server chances to consume the control frame the client sent, so the
    /// test never has to guess when the reader thread delivered it.
    KeepPolling {
        /// Text whose appearance in the model context ends the turn — how test D waits for
        /// its steer to actually drain (`Provider::shape` is the one method that sees the
        /// context, so that is where the check happens).
        end_when_context_mentions: Option<String>,
    },
}

/// One `turn/submit`'s worth of provider behavior.
struct TurnPlan {
    /// The scripted steps, in order.
    steps: Vec<StepScript>,
    /// What happens after those steps.
    when_exhausted: WhenExhausted,
}

impl TurnPlan {
    /// A fully scripted turn: running out of steps is a defect in the test, not a case.
    fn scripted(steps: Vec<StepScript>) -> Self {
        TurnPlan {
            steps,
            when_exhausted: WhenExhausted::Panic,
        }
    }

    /// A turn that stays open — one boundary poll after another — until `until` (if given)
    /// shows up in the model context.
    fn keep_polling(until: Option<&str>) -> Self {
        TurnPlan {
            steps: Vec::new(),
            when_exhausted: WhenExhausted::KeepPolling {
                end_when_context_mentions: until.map(str::to_string),
            },
        }
    }
}

/// `true` when any node of the model context carries `needle`. Serializing `NodeBody` (the
/// wire type `Response::Context` returns) keeps this one line instead of an exhaustive walk
/// of every role's content shape.
fn context_mentions(ctx: &ModelContext, needle: &str) -> bool {
    ctx.nodes().iter().any(|node| {
        serde_json::to_string(node.body())
            .expect("NodeBody is the wire type `log/context` returns; it always serializes")
            .contains(needle)
    })
}

/// The usage/cache pair every scripted `Finished` carries — the numbers are irrelevant to
/// these tests, but `ProviderEvent::Finished` requires them.
fn usage() -> Option<Usage> {
    Some(Usage {
        input: 10,
        output: 5,
        cache_read: 0,
        cache_write: 0,
    })
}

/// See [`usage`].
fn cache() -> CacheObservation {
    CacheObservation {
        hit: false,
        unreported: false,
    }
}

/// server-crate.md §6.4.6's worked example, as a provider script: step 0 streams a delta,
/// then declares a NON-allowlisted `bash date` call (so `AllowlistPolicy::v1` genuinely
/// `Ask`s — "date: not on the v1 allowlist"); step 1 closes the turn with `EndTurn`.
fn date_turn_script(call_id: &str) -> Vec<StepScript> {
    vec![
        vec![
            Ok(ProviderEvent::Delta {
                block: 0,
                delta: Delta::Text {
                    text: "running date".to_string(),
                },
            }),
            Ok(ProviderEvent::BlockFinished {
                block: 0,
                content: ContentBlock::text("running date"),
            }),
            Ok(ProviderEvent::ToolCallParsed {
                block: 1,
                call: ToolCallRef {
                    id: ToolCallId::new(call_id),
                    slot: 0,
                    name: "bash".to_string(),
                    args: json!({ "command": "date" }),
                },
            }),
            Ok(ProviderEvent::Finished {
                stop_reason: StopReason::ToolUse,
                usage: usage(),
                cache: cache(),
            }),
        ],
        end_turn_script(),
    ]
}

/// One improvised keep-the-turn-open step: an ALLOWLISTED `bash echo` call (so it runs
/// without an approval — no modal steals the keyboard from tests C and D) and `ToolUse`, so
/// `core`'s inner loop takes another boundary poll.
fn poll_step(call_id: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("still working"),
        }),
        Ok(ProviderEvent::ToolCallParsed {
            block: 1,
            call: ToolCallRef {
                id: ToolCallId::new(call_id),
                slot: 0,
                name: "bash".to_string(),
                args: json!({ "command": "echo still-working" }),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

/// The step that ends a turn: one assistant block, `EndTurn`.
fn end_turn_script() -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

/// A per-turn scripted provider: each `stream()` call pops the next step's script, or falls
/// back to [`TurnPlan::when_exhausted`].
struct ScriptedProvider {
    /// The scripted steps, popped front to back — one per model request.
    steps: Mutex<VecDeque<StepScript>>,
    /// What happens once `steps` runs dry.
    when_exhausted: WhenExhausted,
    /// Recorded by `shape` (the one method that sees the model context) for the very next
    /// `stream` to read — `stream` gets only the shaped request.
    context_mentions_needle: AtomicBool,
    /// Mints a fresh `ToolCallId` per improvised step: a log may not carry one call id twice.
    next_poll: AtomicU64,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-tui-e2e"
    }

    fn shape(
        &self,
        ctx: &ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        if let WhenExhausted::KeepPolling {
            end_when_context_mentions: Some(needle),
        } = &self.when_exhausted
        {
            self.context_mentions_needle
                .store(context_mentions(ctx, needle), Ordering::Relaxed);
        }
        Ok(ShapedRequest {
            body: json!({}),
            witness: PrefixWitness {
                provider: "scripted-tui-e2e".to_string(),
                model: "scripted-tui-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let scripted = self
            .steps
            .lock()
            .expect("the script mutex is never poisoned")
            .pop_front();
        let script = match scripted {
            Some(script) => script,
            None => match &self.when_exhausted {
                WhenExhausted::Panic => panic!(
                    "ScriptedProvider exhausted: the turn took more steps than the plan scripted"
                ),
                WhenExhausted::KeepPolling { .. } => {
                    if self.context_mentions_needle.load(Ordering::Relaxed) {
                        end_turn_script()
                    } else {
                        poll_step(&format!(
                            "poll-{}",
                            self.next_poll.fetch_add(1, Ordering::Relaxed)
                        ))
                    }
                }
            },
        };
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients` handing each `turn/submit` the next [`TurnPlan`] off a shared queue,
/// with the served path's REAL policy (`AllowlistPolicy::v1` — `date` is off the allowlist,
/// so a `bash date` step genuinely `Ask`s; `echo` is on it, so a `bash echo` step does not),
/// the real catalog, and the ingredients-built `DenyingApprover` — which
/// `dispatch_submit_turn` substitutes with `ChannelApprover` on this controls-bearing server
/// (server-crate.md §6.4.5a; Global Constraint 1's fail-safe default stands underneath).
///
/// A copy of `crates/server/tests/streaming_e2e.rs`'s ingredients of the same name, for the
/// same reason its own doc gives: test code does not cross crates.
struct QueueIngredients {
    /// The remaining plans, oldest first — one per `turn/submit`.
    turns: Arc<Mutex<VecDeque<TurnPlan>>>,
}

impl QueueIngredients {
    fn new(turns: Vec<TurnPlan>) -> Self {
        QueueIngredients {
            turns: Arc::new(Mutex::new(turns.into_iter().collect())),
        }
    }
}

impl AgentIngredients for QueueIngredients {
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    > {
        let plan = self
            .turns
            .lock()
            .expect("the plan mutex is never poisoned")
            .pop_front()
            .expect("QueueIngredients exhausted: more turns submitted than planned");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(plan.steps.into_iter().collect()),
                when_exhausted: plan.when_exhausted,
                context_mentions_needle: AtomicBool::new(false),
                next_poll: AtomicU64::new(0),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-tui-e2e".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                // What `App::send_steer` requests, and what the server refuses to
                // reinterpret (§6.4.5b): the two must agree or test D's steer is rejected.
                drain_mode: DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted queue — safe once
    /// per real `turn/submit`, but every `session/create`/`session/resume`/`session/list` now
    /// also asks for this session's window before the first real turn runs, which would
    /// silently consume a scripted entry early. This fixture never configures a window, so the
    /// static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

/// **(A) The user's scenario, joined.** They asked for the time; the model reached for
/// `bash date`; `AllowlistPolicy::v1` said `Ask`. Everything from there to the answer, in
/// one exchange over one pair of real pipes:
///
/// * the server's `ChannelApprover` mints `ApprovalId(0)`, emits `approval/request` and
///   **blocks the turn** (server-crate.md §6.4.5a; the worked sequence is §6.4.6);
/// * the modal RENDERS on the `TestBackend`, carrying the two facts a human decides with —
///   the call summary and the policy that asked (tui-crate.md §5 (v2));
/// * `a` writes `approval/respond { allow_once }` on the CONTROL path *while `turn/submit`
///   is still outstanding* — the single in-flight slot is occupied by the very request the
///   server is blocked inside, so an answer that waited for the slot would wait forever
///   (tui-crate.md §3.1, narrowed 2026-08-22);
/// * `date` therefore ACTUALLY RUNS: a real `ToolResult { Ok }`, not the synthetic denial a
///   `DenyingApprover` server would have produced, and the chat's card resolves to `✓`;
/// * the turn completes.
///
/// `/wire` is on for the whole exchange so the two control frames are asserted VERBATIM —
/// this is the seam sections (1)–(5) could not reach at all.
// Un-ignored by concurrent-turns-plan.md Task 12 (tui-crate.md §15): `App::on_response`'s
// `Response::TurnSubmitted` arm no longer sets `TurnState::Idle` (it fires at ACCEPTANCE now,
// before the turn has even started blocking on this approval); `TurnState` is anchored to this
// session's own `JournalEvent::TurnStarted`/`TurnEnded` instead (`App::project_event`).
// `TurnEnded` (streamed after the approval resolves and the tool runs) is the one and only
// thing that closes it, which is what the final `TurnState::Idle` assertion now actually
// proves rather than assumes.
//
// **A first pass at this trace claimed "nothing else in this body encodes an ordering
// assumption the acceptance-time response reshape disturbs" — that claim was wrong, and the
// correction is recorded rather than smoothed over.** The body DID encode one: two assertions
// read `harness.app.client().in_flight().map(|p| p.method) == Some("turn/submit")` to prove
// "the blocked turn's request still occupies the single in-flight slot", the old
// completion-time reasoning for why an approval answer has to use the control path. Under the
// acceptance-time reshape the main slot empties as soon as `TurnSubmitted` answers — before
// this approval is ever asked for (`Routed`'s own doc in client.rs: the response arrives,
// THEN `TurnStarted` first, `TurnEnded` last) — so the slot is already `None` by the time
// `pump_until` observes the approval. Both assertions now check `in_flight() == None` instead,
// with `TurnState::Running` (not the RPC slot) standing as the proof that the turn is still
// genuinely inside the gate — and a fresh `TurnState::Running` assertion was added right after
// the keypress for the same reason.
#[test]
fn approval_request_renders_and_allow_once_runs_the_tool_end_to_end() {
    let db_path = unique_temp_path("approval-allow", "db");
    let mut harness = start_controls(
        &db_path,
        vec![TurnPlan::scripted(date_turn_script("date1"))],
    );

    // Construction decided the advertisement (server-crate.md §6.4.6): this is the split
    // every production `hephaestus tui` connects to, and the one the modal needs.
    assert_eq!(
        harness.app.capabilities(),
        &Capabilities::v1_with_controls(),
        "the controls-bearing server advertises Steering + Approvals as SERVED"
    );

    harness.feed_line("/wire");
    harness.settle();
    harness.feed_line("what time is it?");
    harness.pump_until("the approval/request that blocks the turn", |app| {
        !app.ui().approvals.is_empty()
    });

    // The server is provably still inside the gate — via `TurnState`, not the main RPC slot.
    // `Response::TurnSubmitted` now answers at ACCEPTANCE (concurrent-turns-plan.md Task 4/6,
    // `Routed`'s own doc in client.rs), so it — and the turn's own `TurnStarted` event right
    // behind it — already arrived and freed the single in-flight slot, long before the model
    // asked for this approval. `TurnState::Running` (re-anchored off this session's own
    // `TurnStarted`/`TurnEnded`, `App::project_event`, Task 12/tui-crate.md §15) is what
    // actually proves the turn is still inside the gate now.
    assert!(
        matches!(harness.app.turn(), TurnState::Running { .. }),
        "the turn is still running while the answer is owed"
    );
    assert_eq!(
        harness.app.client().in_flight(),
        None,
        "the main slot emptied at TurnSubmitted's acceptance-time answer, well before this \
         approval — the answer below goes out on the control path on its own merits, not \
         because it is waiting behind a busy main slot"
    );
    let pending = harness
        .app
        .ui()
        .approvals
        .first()
        .expect("one prompt is up");
    assert_eq!(pending.approval, ApprovalId(0));
    assert_eq!(pending.prompt.call, ToolCallId::new("date1"));
    // The reason, then (the T2a brief) the truth about "Allow always": this daemon wires no pin
    // store, so the button cannot remember `date` and the card says so.
    assert_eq!(
        pending.prompt.summary,
        "date: not on the v1 allowlist. \"Allow always\" cannot remember this command; it will \
         ask again.",
        "the REAL policy's reason, not a canned string"
    );
    assert_eq!(pending.prompt.policy, "tool-policy");

    // THE MODAL RENDERS — over the raw view, ahead of everything else, with the summary and
    // the policy both prominent (tui-crate.md §5 (v2); server spec §6.4.5a).
    let screen = harness.snapshot().join("\n");
    assert!(screen.contains("approval required"), "{screen}");
    assert!(screen.contains("date1"), "{screen}");
    assert!(screen.contains("date: not on the v1 allowlist"), "{screen}");
    assert!(screen.contains("tool-policy"), "{screen}");
    assert!(screen.contains("a allow once"), "{screen}");

    // `a` — allow once. Asserted at the keypress, before any reply can be folded in.
    harness.press(KeyCode::Char('a'));
    assert_eq!(
        harness.app.client().control_in_flight(),
        1,
        "the answer went out on the CONTROL path (server spec §6.4.4)"
    );
    assert_eq!(
        harness.app.client().in_flight(),
        None,
        "…the main slot stays empty (it emptied back at acceptance) — the control path is not \
         standing in for a busy main slot here, it is simply how every approval answer travels"
    );
    assert!(
        matches!(harness.app.turn(), TurnState::Running { .. }),
        "the turn itself — not the main RPC slot's occupancy — is what this approval blocks"
    );
    assert!(
        harness.app.ui().approvals.is_empty(),
        "the answered prompt leaves the queue at the keypress"
    );

    harness.settle();

    // The frames themselves, verbatim off the wire trace.
    let sent = harness.wire_lines(true);
    assert!(
        sent.iter()
            .any(|l| l.contains(r#""method":"approval/respond""#)
                && l.contains("allow_once")
                && l.contains(r#""approval":0"#)),
        "the client wrote approval/respond{{AllowOnce}}: {sent:?}"
    );
    let received = harness.wire_lines(false);
    assert!(
        received
            .iter()
            .any(|l| l.contains(r#""type":"approval_recorded""#)),
        "the server acked it: {received:?}"
    );

    // THE TOOL ACTUALLY RAN. A real `Ok` outcome with output — this is exactly what a bare
    // `Server::with_ingredients` (DenyingApprover) could never produce.
    let ran = harness.events().iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Surface(SurfaceEvent::ToolResult(result))
                if result.call == ToolCallId::new("date1")
                    && matches!(&result.outcome, ToolOutcome::Ok { content } if !content.is_empty())
        )
    });
    assert!(
        ran,
        "`date` ran after allow_once — a non-synthetic ToolResult"
    );
    let decided = harness.events().iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Journal(JournalEvent::ApprovalDecided { decision, .. })
                if *decision == ApprovalDecision::AllowOnce
        )
    });
    assert!(decided, "the gate recorded the human's AllowOnce");

    // …and the chat's card resolved to `✓`, with the notice naming the decision.
    let card = harness.tool_card("date1").expect("the ✓ card exists");
    assert!(
        matches!(&card.state, ToolCardState::Ok { preview } if !preview.is_empty()),
        "the card resolved Ok with output: {:?}",
        card.state
    );
    assert!(
        harness.app.chat().items().iter().any(|item| matches!(
            item,
            ChatItem::Notice(text) if text.contains("approval 0") && text.contains("allowed once")
        )),
        "the ApprovalRecorded notice names the decision: {:?}",
        harness.app.chat().items()
    );

    // The turn completed — no turn note, and the assistant's closing text landed.
    assert_eq!(harness.app.turn(), TurnState::Idle);
    assert_eq!(harness.app.client().control_in_flight(), 0);
    assert!(
        !harness
            .app
            .chat()
            .items()
            .iter()
            .any(|item| matches!(item, ChatItem::TurnNote { .. })),
        "a completed turn is silent (spec §5 (v2))"
    );
    assert!(harness.chat_texts().iter().any(|t| t == "done"));

    // Back to the chat view for the rendered proof: the green ✓ card, no ⊘.
    harness.feed_line("/wire");
    harness.settle();
    let screen = harness.snapshot().join("\n");
    assert!(screen.contains("✓ bash"), "the ✓ card renders: {screen}");
    assert!(!screen.contains("⊘"), "nothing was skipped: {screen}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// **(B) The deny path.** The same `bash date` ask, answered `d`. The gate synthesizes the
/// denial (`ToolOutcome::Synthetic { Denied }`, core's orchestrator — every declared call
/// still gets exactly one result), and the chat resolves the card to `⊘` WITH the reason,
/// through the existing `ToolResult` path and no new rendering machinery
/// (tui-crate.md §5 (v2)). The turn still completes: a denial is an answer, not a failure.
// Un-ignored by concurrent-turns-plan.md Task 12 — same trace as
// `approval_request_renders_and_allow_once_runs_the_tool_end_to_end`, above, and the same
// correction applies here too (recorded rather than smoothed over): a first pass claimed this
// test's only affected assertion was the FINAL `TurnState::Idle` (now genuinely meaning
// `TurnEnded` streamed, rather than merely that the acceptance-time response arrived). That
// missed the `in_flight().map(|p| p.method) == Some("turn/submit")` check right after the
// keypress, which pinned the same stale "the main slot is still occupied by the blocked turn"
// reasoning — the main slot is already empty by then (`TurnSubmitted` answers at acceptance),
// so that assertion now reads `in_flight() == None` with a fresh `TurnState::Running` check
// standing in as the actual proof the turn is still running underneath.
#[test]
fn denying_the_approval_resolves_the_call_as_a_synthetic_denial() {
    let db_path = unique_temp_path("approval-deny", "db");
    let mut harness = start_controls(
        &db_path,
        vec![TurnPlan::scripted(date_turn_script("date1"))],
    );

    harness.feed_line("what time is it?");
    harness.pump_until("the approval/request that blocks the turn", |app| {
        !app.ui().approvals.is_empty()
    });

    harness.press(KeyCode::Char('d'));
    assert_eq!(
        harness.app.client().control_in_flight(),
        1,
        "the denial goes out on the control path too"
    );
    // The main slot is already empty — `Response::TurnSubmitted` answered at acceptance, well
    // before this approval (concurrent-turns-plan.md Task 4/6, `Routed`'s own doc in
    // client.rs). The turn is still genuinely running underneath: `TurnState` is re-anchored
    // off this session's own `TurnStarted`/`TurnEnded` now (Task 12, tui-crate.md §15), not
    // off the main RPC slot's occupancy.
    assert_eq!(harness.app.client().in_flight(), None);
    assert!(matches!(harness.app.turn(), TurnState::Running { .. }));

    harness.settle();

    let denied = harness.events().iter().any(|event| {
        matches!(
            &event.body,
            EventBody::Surface(SurfaceEvent::ToolResult(result))
                if result.call == ToolCallId::new("date1")
                    && matches!(
                        &result.outcome,
                        ToolOutcome::Synthetic { reason: SyntheticReason::Denied, .. }
                    )
        )
    });
    assert!(
        denied,
        "the denied call got its synthetic result, not silence"
    );
    assert!(
        harness.events().iter().any(|event| matches!(
            &event.body,
            EventBody::Journal(JournalEvent::ApprovalDecided { decision, .. })
                if *decision == ApprovalDecision::Deny
        )),
        "the gate recorded the human's Deny"
    );

    let card = harness.tool_card("date1").expect("the ⊘ card exists");
    assert!(
        matches!(
            &card.state,
            ToolCardState::Skipped { reason: SyntheticReason::Denied, message }
                if message.contains("denied by approver")
                    && message.contains("not on the v1 allowlist")
        ),
        "the ⊘ card carries the gate's reason: {:?}",
        card.state
    );

    let screen = harness.snapshot().join("\n");
    assert!(screen.contains("⊘ bash"), "{screen}");
    assert!(
        screen.contains("skipped: denied by approver"),
        "the reason renders under the card: {screen}"
    );
    assert!(
        harness.app.chat().items().iter().any(|item| matches!(
            item,
            ChatItem::Notice(text) if text.contains("approval 0") && text.contains("denied")
        )),
        "{:?}",
        harness.app.chat().items()
    );
    // A denial ends the CALL, not the turn: the model got its result and closed normally.
    assert_eq!(harness.app.turn(), TurnState::Idle);
    assert!(harness.chat_texts().iter().any(|t| t == "done"));

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// **(C) Esc interrupts a running turn.** With a turn genuinely running — the scripted
/// provider keeps it open, one boundary poll after another, until the interrupt lands —
/// Esc reaches `App::interrupt_turn` (composer empty, no modal: the §5 (v2) precedence),
/// puts `turn/interrupt` on the CONTROL path, and the server answers `Response::Interrupted`
/// from inside `poll_turn` (server-crate.md §6.4.5c). The turn then ends `Aborted` — the
/// ORDERLY abort, never the crash-recovery-only `Interrupted` reason (core Global
/// Constraint 9) — its `TurnEnded` streams in, and the chat renders the turn note.
#[test]
fn esc_interrupts_a_running_turn_which_ends_aborted() {
    let db_path = unique_temp_path("interrupt", "db");
    let mut harness = start_controls(&db_path, vec![TurnPlan::keep_polling(None)]);

    harness.feed_line("keep going until I stop you");
    harness.pump_until("turn/submit on the wire", |app| {
        app.client().in_flight().map(|p| p.method) == Some("turn/submit")
    });
    assert!(matches!(harness.app.turn(), TurnState::Running { .. }));
    assert_eq!(
        harness.app.ui().editor.text(),
        "",
        "the composer is empty, so Esc reaches the TURN rather than clearing it"
    );

    harness.press(KeyCode::Esc);
    assert_eq!(
        harness.app.client().control_in_flight(),
        1,
        "`turn/interrupt` went out on the control path (server spec §6.4.5c)"
    );
    assert_eq!(
        harness.app.client().in_flight().map(|p| p.method),
        Some("turn/submit"),
        "…off the single slot, which the running turn still holds"
    );
    assert!(
        matches!(
            harness.app.chat().last(),
            Some(ChatItem::Notice(text)) if text.contains("interrupting")
        ),
        "the notice says interrupting, not interrupted — the abort lands at the next \
         boundary: {:?}",
        harness.app.chat().last()
    );

    harness.settle();

    assert_eq!(
        harness.app.client().control_in_flight(),
        0,
        "the control request was answered — `Response::Interrupted`"
    );
    assert!(
        !harness
            .app
            .chat()
            .items()
            .iter()
            .any(|item| matches!(item, ChatItem::Error(_))),
        "…and answered with a RESULT, not a typed error: {:?}",
        harness.app.chat().items()
    );
    let reasons: Vec<TurnEndReason> = harness
        .events()
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .collect();
    assert_eq!(
        reasons,
        vec![TurnEndReason::Aborted],
        "the live interrupt ends the turn Aborted (core Global Constraint 9)"
    );
    assert_eq!(harness.app.turn(), TurnState::Idle, "the turn closed");
    assert!(
        harness.app.chat().items().iter().any(|item| matches!(
            item,
            ChatItem::TurnNote {
                reason: TurnEndReason::Aborted,
                ..
            }
        )),
        "the chat renders the turn note: {:?}",
        harness.app.chat().items()
    );
    let screen = harness.snapshot().join("\n");
    assert!(screen.contains("turn 0 ended: aborted"), "{screen}");

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// **(D) Mid-turn steering.** Enter while a turn runs is no longer a local queue: it is a
/// real `turn/steer` on the CONTROL path with the configured `OneAtATime` drain mode
/// (server-crate.md §6.4.5b — the server refuses a mismatch rather than reinterpreting it).
/// The line echoes IMMEDIATELY as presentation state (tui-crate.md §5.6 (v2)), the server
/// enqueues it durably and drains it into the next step's prelude, and the streamed
/// `UserMessage { origin: Steer }` RECONCILES that echo in place — one user item in the
/// chat, never two.
#[test]
fn enter_mid_turn_steers_the_running_turn_and_the_drain_reconciles_the_echo() {
    const STEER: &str = "actually, give me UTC";
    let db_path = unique_temp_path("steer", "db");
    let mut harness = start_controls(&db_path, vec![TurnPlan::keep_polling(Some(STEER))]);

    harness.feed_line("what time is it?");
    harness.pump_until("turn/submit on the wire", |app| {
        app.client().in_flight().map(|p| p.method) == Some("turn/submit")
    });
    assert!(matches!(harness.app.turn(), TurnState::Running { .. }));
    let before = harness.app.chat().len();

    harness.press_line(STEER);

    // Asserted at the keypress: the control frame is out, the slot is untouched, and the
    // echo is already on screen — pending, because no event has confirmed it yet.
    assert_eq!(
        harness.app.client().control_in_flight(),
        1,
        "`turn/steer` went out on the control path (server spec §6.4.5b)"
    );
    assert_eq!(
        harness.app.client().in_flight().map(|p| p.method),
        Some("turn/submit"),
        "…off the single slot, which the running turn still holds"
    );
    assert!(
        matches!(
            harness.app.chat().last(),
            Some(ChatItem::User { text, echo: EchoState::Pending, .. }) if text == STEER
        ),
        "the local echo rendered immediately: {:?}",
        harness.app.chat().last()
    );
    assert!(
        harness
            .snapshot()
            .join("\n")
            .contains(&format!("❯ {STEER}")),
        "…and is on the screen"
    );

    harness.settle();

    // The server drained it: a `UserMessage { origin: Steer }` in a LATER step of the SAME
    // turn (the boundary drain, not a new turn).
    let steered_step = harness.events().iter().find_map(|event| match &event.body {
        EventBody::Surface(SurfaceEvent::UserMessage(message))
            if message.origin == UserOrigin::Steer =>
        {
            Some(message.step)
        }
        _ => None,
    });
    let steered_step = steered_step.expect("the steer drained into the running turn");
    assert_eq!(
        steered_step.turn.0, 0,
        "the SAME turn, reopened at a boundary"
    );
    assert!(
        steered_step.step >= 1,
        "…at a later step than the one it was typed during: {steered_step:?}"
    );

    // …and the drain RECONCILED the echo rather than duplicating it (spec §5.6 (v2)).
    let items: Vec<&ChatItem> = harness
        .app
        .chat()
        .items()
        .iter()
        .filter(|item| matches!(item, ChatItem::User { text, .. } if text == STEER))
        .collect();
    assert_eq!(
        items.len(),
        1,
        "exactly ONE user item for the steer, not two: {:?}",
        &harness.app.chat().items()[before..]
    );
    assert!(
        matches!(
            items[0],
            ChatItem::User {
                echo: EchoState::Confirmed,
                ..
            }
        ),
        "the streamed UserMessage confirmed the pending echo in place: {:?}",
        items[0]
    );

    // The turn closed normally once the steer had landed, and nothing is left outstanding.
    assert_eq!(harness.app.turn(), TurnState::Idle);
    assert_eq!(harness.app.client().control_in_flight(), 0);
    assert!(
        !harness
            .app
            .chat()
            .items()
            .iter()
            .any(|item| matches!(item, ChatItem::TurnNote { .. } | ChatItem::Error(_))),
        "a steered turn completes normally: {:?}",
        harness.app.chat().items()
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

// ---------------------------------------------------------------------------------------
// (8) `ask_user`: the model stops mid-turn to ask, the modal answers (docs/design/ask-user.md;
//     the T3c brief, 2026-10-06)
// ---------------------------------------------------------------------------------------
//
// The same controls-bearing server as section (7), whose threaded turn installs the real
// `ThreadedUser`: the turn thread parks inside the tool, the dispatch thread records the question
// and sends `question/request`, and nothing else moves until `question/respond` arrives. The TUI
// here is the only connection, so the answer goes back on the very connection that was sent the
// question — the one the server accepts it from. As in (A) and (B) the server's own wait is what
// synchronizes the test: no sleep, and nothing can arrive between the notification and the key.

/// One model step that calls `ask_user` with `args` and stops for its result.
fn ask_user_step(call_id: &str, args: serde_json::Value) -> StepScript {
    vec![
        Ok(ProviderEvent::ToolCallParsed {
            block: 0,
            call: ToolCallRef {
                id: ToolCallId::new(call_id),
                slot: 0,
                name: "ask_user".to_string(),
                args,
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

/// The turn both `ask_user` tests run: one question with three options, then the closing step.
fn ask_user_turn() -> TurnPlan {
    TurnPlan::scripted(vec![
        ask_user_step(
            "ask1",
            json!({"questions": [{
                "question": "Which database should the project use?",
                "header": "Database",
                "options": [
                    {"label": "SQLite", "description": "One file, no server to run."},
                    {"label": "Postgres", "description": "A server, built for several writers."},
                    {"label": "DuckDB"}
                ]
            }]}),
        ),
        end_turn_script(),
    ])
}

/// The text of `call`'s `ToolResult`, as the model reads it.
fn tool_result_text(harness: &Harness, call: &str) -> String {
    let outcome = harness
        .events()
        .iter()
        .find_map(|event| match &event.body {
            EventBody::Surface(SurfaceEvent::ToolResult(result))
                if result.call == ToolCallId::new(call) =>
            {
                Some(result.outcome.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{call} got no ToolResult"));
    match outcome {
        ToolOutcome::Ok { content } => content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("{call} did not end Ok: {other:?}"),
    }
}

/// **(E) Answering.** A scripted turn calls `ask_user`; the modal opens on the `question/request`
/// and renders the question; digit `2` jumps to Postgres and `Enter` — it is the only question —
/// sends `question/respond` on the CONTROL path; the server records it, the modal closes, the
/// `ToolResult` carries the chosen label, and the turn completes.
#[test]
fn an_ask_user_question_is_answered_from_the_modal_and_the_tool_result_carries_the_label() {
    let db_path = unique_temp_path("ask-user-answer", "db");
    let mut harness = start_controls(&db_path, vec![ask_user_turn()]);

    harness.feed_line("pick a database for me");
    harness.pump_until("the question/request that parks the turn", |app| {
        !app.ui().questions.is_empty()
    });

    // The turn is parked inside the tool, and the modal shows what the model asked.
    assert!(matches!(harness.app.turn(), TurnState::Running { .. }));
    let screen = harness.snapshot().join("\n");
    for needle in [
        "Database",
        "Which database should the project use?",
        "1. SQLite",
        "One file, no server to run.",
        "2. Postgres",
        "3. DuckDB",
        "4. Other:",
        "Esc dismiss all",
    ] {
        assert!(screen.contains(needle), "{needle:?} missing:\n{screen}");
    }

    // Jump to row 2 and pick it: the answer leaves on the control path at the keypress.
    harness.press_keys(vec![key(KeyCode::Char('2')), key(KeyCode::Enter)]);
    assert_eq!(
        harness.app.client().control_in_flight(),
        1,
        "`question/respond` went out on the control path"
    );
    assert_eq!(
        harness.app.ui().questions.len(),
        1,
        "the modal waits for the server's word before it closes"
    );

    harness.settle();

    assert!(
        harness.app.ui().questions.is_empty(),
        "the reply and the `question/resolved` closed it"
    );
    assert_eq!(harness.app.client().control_in_flight(), 0);
    let text = tool_result_text(&harness, "ask1");
    assert!(
        text.contains("Q1: Which database should the project use?")
            && text.contains("A1: Postgres"),
        "the tool result carries the chosen label: {text}"
    );
    // The card says the question, not the JSON of the call.
    let card = harness.tool_card("ask1").expect("the ask_user card exists");
    assert_eq!(card.summary, "Which database should the project use?");
    assert!(
        matches!(card.state, ToolCardState::Ok { .. }),
        "{:?}",
        card.state
    );
    // The turn completed, with nothing refused along the way.
    assert_eq!(harness.app.turn(), TurnState::Idle);
    assert!(harness.chat_texts().iter().any(|t| t == "done"));
    assert!(
        !harness
            .app
            .chat()
            .items()
            .iter()
            .any(|item| matches!(item, ChatItem::TurnNote { .. } | ChatItem::Error(_))),
        "{:?}",
        harness.app.chat().items()
    );

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}

/// **(F) Dismissing.** The same question, answered `Esc`: `question/respond { answers: null }`
/// goes out, and the model is told in so many words that the human dismissed it.
#[test]
fn esc_dismisses_an_ask_user_question_and_the_model_is_told() {
    let db_path = unique_temp_path("ask-user-dismiss", "db");
    let mut harness = start_controls(&db_path, vec![ask_user_turn()]);

    harness.feed_line("pick a database for me");
    harness.pump_until("the question/request that parks the turn", |app| {
        !app.ui().questions.is_empty()
    });

    harness.press(KeyCode::Esc);
    assert_eq!(harness.app.client().control_in_flight(), 1);
    harness.settle();

    assert!(harness.app.ui().questions.is_empty());
    let text = tool_result_text(&harness, "ask1");
    assert!(text.contains("dismissed"), "{text}");
    assert_eq!(harness.app.turn(), TurnState::Idle);
    assert!(harness.chat_texts().iter().any(|t| t == "done"));

    shut_down_and_assert_clean(harness);
    remove_db(&db_path);
}
