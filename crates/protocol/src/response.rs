//! `Response`: the server's success payloads. TODO(task-2): replace the single placeholder
//! variant below with the full set (docs/design/server-crate.md §5.5).

use serde::{Deserialize, Serialize};

/// Server → client success payload, nested under `Outcome::Result`.
///
/// TODO(task-2): this placeholder exists only so `protocol` compiles with a working envelope
/// before the real response vocabulary lands. Task 2 replaces this enum wholesale with the
/// variants in docs/design/server-crate.md §5.5.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub enum Response {
    /// TODO(task-2): stand-in for the real response variants.
    #[serde(rename = "placeholder")]
    Placeholder,
}
