//! `Request`: the client -> server method vocabulary. TODO(task-2): replace the single
//! placeholder variant below with the full set (docs/design/server-crate.md §5.3).

use serde::{Deserialize, Serialize};

/// Client → server request payload, flattened into `ClientMessage`.
///
/// TODO(task-2): this placeholder exists only so `protocol` compiles with a working envelope
/// (`ClientMessage`, `ServerMessage`, ...) before the real method vocabulary lands. Task 2
/// replaces this enum wholesale with the methods in docs/design/server-crate.md §5.3.
///
/// Adjacently tagged (`tag = "method", content = "params"`) per Global Constraint 14's
/// documented exception — this is literally JSON-RPC's shape. The placeholder variant is a
/// struct (not unit) so it still emits a `params` key, matching the real variants.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    /// TODO(task-2): stand-in for the real request methods.
    #[serde(rename = "placeholder")]
    Placeholder {},
}
