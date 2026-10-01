//! `AppEvent` and the server-reader thread (tui-crate.md §3; plan Task 3).
//!
//! Everything that can wake the UI arrives as one [`AppEvent`] on one `std::sync::mpsc`
//! channel: decoded server frames from the reader thread this module spawns, key and resize
//! events from the input thread (`input.rs`), and the idle heartbeat the main thread mints
//! itself. One channel, one blocking `recv`, no polling of two sources (tui-crate.md §3).

use std::io::BufRead;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;

use crossterm::event::KeyEvent;
use hephaestus_protocol::ServerMessage;

/// Everything that can wake the UI (tui-crate.md §3, verbatim).
///
/// `#[allow(clippy::large_enum_variant)]`: `AppEvent` is a short-lived `mpsc` message — one is
/// built per server frame, moved once into the channel and drained by the main thread every
/// tick, never stored in a collection — so the size of its largest variant is paid for only
/// briefly. `Frame` crossed the lint's threshold (clippy: the enum at least 264 bytes, the
/// second-largest variant, `BadFrame`, at least 48) when `SessionSummary` gained
/// `title: Option<String>` (`docs/plans/ui-mac-native-plan.md` T1). Boxing it would add one heap
/// allocation per server frame and touch all 13 `Frame` sites in this crate (constructions,
/// match arms and test helpers) for no measured benefit. If a measurement ever shows the size
/// matters, box `Frame` then and delete the attribute.
#[derive(Clone, PartialEq, Debug)]
#[allow(clippy::large_enum_variant)]
pub enum AppEvent {
    /// A decoded frame from the server (response or notification).
    Frame(ServerMessage),
    /// A line the reader thread could not decode — rendered as an error banner, never dropped.
    BadFrame {
        /// The offending line, trailing newline trimmed; non-UTF-8 bytes are rendered via
        /// `escape_ascii` (strict UTF-8 on the wire, never lossy — same rule as
        /// `cli::connection::read_one`).
        line: String,
        /// Human-readable description of why the line did not decode.
        error: String,
    },
    /// The server closed the connection (EOF on the read half).
    ServerClosed,
    /// A key from the input thread.
    Key(KeyEvent),
    /// Terminal resize.
    Resize(u16, u16),
    /// Idle heartbeat, minted by the main thread's own `recv_timeout` — drives the spinner.
    Tick,
}

/// Spawn the server-reader thread (tui-crate.md §3): it owns `reader` and the sender, and
/// nothing else — no app state crosses into it.
///
/// One NDJSON line becomes one [`AppEvent::Frame`]; an undecodable line becomes
/// [`AppEvent::BadFrame`] and reading continues; blank or whitespace-only lines are skipped as
/// filler, mirroring the server transport (`crates/server/src/transport.rs`). EOF sends exactly
/// one [`AppEvent::ServerClosed`] and the thread returns. If the receiving side has hung up,
/// the thread exits quietly — there is no one left to tell.
pub fn spawn_reader<R: BufRead + Send + 'static>(
    mut reader: R,
    tx: Sender<AppEvent>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => {
                    // EOF: exactly one ServerClosed, then done. A hung-up receiver means the
                    // UI is already gone — nothing left to tell.
                    let _ = tx.send(AppEvent::ServerClosed);
                    return;
                }
                Ok(_) => {}
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    // A read error means the transport is gone; to the UI that is
                    // indistinguishable from the server closing (AppEvent has no IO variant —
                    // tui-crate.md §3 lists the vocabulary exhaustively).
                    let _ = tx.send(AppEvent::ServerClosed);
                    return;
                }
            }
            let Some(event) = decode_line(&buf) else {
                continue; // blank/whitespace filler line
            };
            if tx.send(event).is_err() {
                return; // receiver hung up: exit quietly
            }
        }
    })
}

/// Decode one raw NDJSON line into an `AppEvent`, or `None` for filler.
///
/// Trailing `\n`/`\r` are trimmed exactly as `cli::connection::read_one` trims them; UTF-8 is
/// strict, never lossy, with the offending bytes rendered via `escape_ascii` — the same
/// contract the cli transport keeps.
fn decode_line(raw: &[u8]) -> Option<AppEvent> {
    let mut end = raw.len();
    while end > 0 && (raw[end - 1] == b'\n' || raw[end - 1] == b'\r') {
        end -= 1;
    }
    let trimmed = &raw[..end];
    let text = match std::str::from_utf8(trimmed) {
        Ok(text) => text,
        Err(err) => {
            return Some(AppEvent::BadFrame {
                line: trimmed.escape_ascii().to_string(),
                error: err.to_string(),
            });
        }
    };
    if text.trim().is_empty() {
        // Blank/whitespace-only lines are filler, not frames — mirrored from the server
        // transport (`crates/server/src/transport.rs`) and `cli::connection`.
        return None;
    }
    match serde_json::from_str::<ServerMessage>(text) {
        Ok(message) => Some(AppEvent::Frame(message)),
        Err(err) => Some(AppEvent::BadFrame {
            line: text.to_string(),
            error: err.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hephaestus_protocol::RequestId;
    use std::io::{Cursor, Write};
    use std::sync::mpsc;

    /// Canned response lines, wire shape from `crates/protocol/src/rpc.rs` doc examples.
    const UNSUBSCRIBED_ID_1: &str =
        r#"{"jsonrpc":"2.0","id":1,"result":{"type":"unsubscribed","session":"s1"}}"#;
    const UNSUBSCRIBED_ID_2: &str =
        r#"{"jsonrpc":"2.0","id":2,"result":{"type":"unsubscribed","session":"s1"}}"#;

    /// The numeric response id inside a `Frame`, if the event is one.
    fn response_id(event: &AppEvent) -> Option<u64> {
        match event {
            AppEvent::Frame(ServerMessage::Response(response)) => match &response.id {
                Some(RequestId::Number(n)) => Some(*n),
                _ => None,
            },
            _ => None,
        }
    }

    #[test]
    fn frames_arrive_in_write_order() {
        // Blank and whitespace-only lines between frames are filler, not frames.
        let input = format!("{UNSUBSCRIBED_ID_1}\n\n   \n{UNSUBSCRIBED_ID_2}\n");
        let (tx, rx) = mpsc::channel();
        let handle = spawn_reader(Cursor::new(input.into_bytes()), tx);
        assert_eq!(response_id(&rx.recv().unwrap()), Some(1));
        assert_eq!(response_id(&rx.recv().unwrap()), Some(2));
        assert_eq!(rx.recv().unwrap(), AppEvent::ServerClosed);
        handle.join().unwrap();
    }

    #[test]
    fn garbage_line_yields_bad_frame_and_the_thread_continues() {
        let input = format!("not json\n{UNSUBSCRIBED_ID_1}\n");
        let (tx, rx) = mpsc::channel();
        let handle = spawn_reader(Cursor::new(input.into_bytes()), tx);
        match rx.recv().unwrap() {
            AppEvent::BadFrame { line, error } => {
                assert_eq!(line, "not json");
                assert!(!error.is_empty());
            }
            other => panic!("expected BadFrame, got {other:?}"),
        }
        // The bad line was reported, not fatal: the next frame still arrives.
        assert_eq!(response_id(&rx.recv().unwrap()), Some(1));
        assert_eq!(rx.recv().unwrap(), AppEvent::ServerClosed);
        handle.join().unwrap();
    }

    #[test]
    fn non_utf8_line_is_a_bad_frame_never_lossy() {
        let mut input = vec![0xff, 0xfe, b'\n'];
        input.extend_from_slice(UNSUBSCRIBED_ID_1.as_bytes());
        input.push(b'\n');
        let (tx, rx) = mpsc::channel();
        let handle = spawn_reader(Cursor::new(input), tx);
        match rx.recv().unwrap() {
            AppEvent::BadFrame { line, error } => {
                assert_eq!(line, r"\xff\xfe");
                assert!(!error.is_empty());
            }
            other => panic!("expected BadFrame, got {other:?}"),
        }
        assert_eq!(response_id(&rx.recv().unwrap()), Some(1));
        assert_eq!(rx.recv().unwrap(), AppEvent::ServerClosed);
        handle.join().unwrap();
    }

    #[test]
    fn eof_yields_exactly_one_server_closed_and_the_thread_returns() {
        // A real OS pipe whose write half drops mid-test: the plan Task 3 EOF chain.
        let (read_half, mut write_half) = std::io::pipe().expect("pipe");
        let (tx, rx) = mpsc::channel();
        let handle = spawn_reader(std::io::BufReader::new(read_half), tx);
        writeln!(write_half, "{UNSUBSCRIBED_ID_1}").unwrap();
        assert_eq!(response_id(&rx.recv().unwrap()), Some(1));
        drop(write_half); // EOF on the read half
        assert_eq!(rx.recv().unwrap(), AppEvent::ServerClosed);
        handle.join().expect("reader thread must return after EOF");
        // Exactly one ServerClosed: the thread has returned and its sender dropped, so an
        // empty-and-disconnected channel proves nothing further was queued.
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn reader_exits_quietly_when_the_receiver_hung_up() {
        let input = format!("{UNSUBSCRIBED_ID_1}\n{UNSUBSCRIBED_ID_2}\n");
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let handle = spawn_reader(Cursor::new(input.into_bytes()), tx);
        handle.join().expect("reader thread must return, not panic");
    }
}
