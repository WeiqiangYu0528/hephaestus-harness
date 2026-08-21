//! `InputSource` — the seam between terminal input and the app-event channel (tui-crate.md
//! §3.3, §9).
//!
//! The trait exists so no test anywhere needs a tty: [`CrosstermInput`] is the real detached
//! input thread — the only place in the crate that names `crossterm::event::read` — and
//! [`ScriptedInput`] feeds a pre-programmed key sequence into the same channel. The tick
//! constant is not here: `TICK` belongs to the main thread's `recv_timeout` loop in
//! `lib.rs::run` (tui-crate.md §3.3), which mints `AppEvent::Tick` itself.

use std::sync::mpsc::Sender;

use crossterm::event::KeyEvent;

use crate::app_event::AppEvent;

/// A producer of input [`AppEvent`]s. `start` consumes the source and begins delivery into
/// `tx`; whether that means spawning a thread ([`CrosstermInput`]) or delivering synchronously
/// ([`ScriptedInput`]) is the implementation's business.
pub trait InputSource {
    /// Start delivering input events into `tx`. Called exactly once, before the main loop's
    /// first `recv`.
    fn start(self: Box<Self>, tx: Sender<AppEvent>);
}

/// The real input thread: owns `crossterm::event::read()` and forwards keys and resizes into
/// the channel (tui-crate.md §3).
///
/// The thread is **detached**, not joined: `crossterm::event::read` blocks with no
/// interruption mechanism, so it is reaped by process exit (tui-crate.md §3.3, recorded as
/// spec §12 Q2). That is safe because it holds no resource needing ordered teardown — the
/// *main* thread restores the terminal on the way out.
pub struct CrosstermInput;

impl InputSource for CrosstermInput {
    fn start(self: Box<Self>, tx: Sender<AppEvent>) {
        // Detached deliberately: the JoinHandle is dropped, the thread is reaped by process
        // exit (tui-crate.md §3.3). Exactly one of the crate's two spawned threads (plan
        // Global Constraint 7); the other is `app_event::spawn_reader`.
        std::thread::spawn(move || {
            loop {
                match crossterm::event::read() {
                    Ok(event) => {
                        if let Some(app_event) = map_event(event)
                            && tx.send(app_event).is_err()
                        {
                            return; // the UI hung up: nothing left to deliver to
                        }
                    }
                    // The terminal itself failed; without it there is no one to type. The
                    // main loop learns of shutdown through its own teardown path, not from
                    // this thread.
                    Err(_) => return,
                }
            }
        });
    }
}

/// Test input (tui-crate.md §9): a pre-programmed key sequence, delivered synchronously —
/// every key is on the channel before `start` returns, so tests see one deterministic order.
pub struct ScriptedInput {
    keys: Vec<KeyEvent>,
}

impl ScriptedInput {
    /// A script that will deliver `keys` in order.
    pub fn new(keys: Vec<KeyEvent>) -> Self {
        Self { keys }
    }
}

impl InputSource for ScriptedInput {
    fn start(self: Box<Self>, tx: Sender<AppEvent>) {
        for key in self.keys {
            if tx.send(AppEvent::Key(key)).is_err() {
                return; // a hung-up receiver ends the script quietly, like the real thread
            }
        }
        // `tx` drops here: after the last scripted key the channel reads as disconnected.
    }
}

/// Translate one terminal event into the `AppEvent` vocabulary of tui-crate.md §3, or `None`
/// when the enum has no variant that speaks for it (focus, mouse, paste — bracketed paste is
/// not enabled, so pastes arrive as plain key events).
fn map_event(event: crossterm::event::Event) -> Option<AppEvent> {
    match event {
        crossterm::event::Event::Key(key) => Some(AppEvent::Key(key)),
        crossterm::event::Event::Resize(width, height) => Some(AppEvent::Resize(width, height)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{Event, KeyCode, KeyModifiers};
    use std::sync::mpsc;

    #[test]
    fn scripted_input_delivers_keys_in_order_then_hangs_up() {
        let keys = vec![
            KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        ];
        let (tx, rx) = mpsc::channel();
        Box::new(ScriptedInput::new(keys.clone())).start(tx);
        for expected in keys {
            assert_eq!(rx.recv().unwrap(), AppEvent::Key(expected));
        }
        assert!(
            rx.recv().is_err(),
            "the script's sender must drop when the script ends"
        );
    }

    #[test]
    fn scripted_input_survives_a_hung_up_receiver() {
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let script =
            ScriptedInput::new(vec![KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE)]);
        // Returning without a panic is the assertion.
        Box::new(script).start(tx);
    }

    #[test]
    fn terminal_events_map_onto_the_app_event_vocabulary() {
        let key = KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE);
        assert_eq!(map_event(Event::Key(key)), Some(AppEvent::Key(key)));
        assert_eq!(
            map_event(Event::Resize(80, 24)),
            Some(AppEvent::Resize(80, 24))
        );
        // Events AppEvent (spec §3) has no vocabulary for are dropped, not invented.
        assert_eq!(map_event(Event::FocusGained), None);
        assert_eq!(map_event(Event::FocusLost), None);
    }
}
