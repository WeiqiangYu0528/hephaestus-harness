//! Screen modules for the chat-first v2 UX (spec tui-crate.md §5 (v2)): the session screen
//! and its `/sessions` overlay, `/model` picker, approval modal, and question modal. The v1 picker SCREEN is gone — the overlay is its demoted
//! successor, held as session-screen state. Each module owns its state struct and key
//! handling; `app.rs` only routes, and this module owns the one draw entry point `run`
//! (plan Task 9) calls per frame.

use std::io::Write;

use ratatui::Frame;

use crate::app::App;

pub mod approval;
pub mod model_picker;
pub mod overlay;
pub mod question;
pub mod session;
pub mod skills;

/// Draw the current frame — the single rendering entry point for `run` (plan Task 9) and
/// the `TestBackend` snapshots (spec §9 layer 1). One screen (spec §5 (v2)); the session
/// module layers the overlay itself. `&mut` because the session screen caches viewport
/// geometry at draw time (its key handlers' page math runs in the pure `update`, which owns
/// no layout — plan Global Constraint 10).
pub fn draw<W: Write>(frame: &mut Frame<'_>, app: &mut App<W>) {
    session::draw(frame, app);
}
