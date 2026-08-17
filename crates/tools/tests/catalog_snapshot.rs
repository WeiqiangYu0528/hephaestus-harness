//! Pins the model-facing surface of this crate — six schemas plus the assembled prompt
//! section — to one committed, human-readable file (Task 6 of docs/plans/tools-crate-plan.md).
//! A mismatch means the catalog changed, which invalidates the prompt-cache prefix for every
//! existing session (design.md 2.7); the guard exists so that change is *reviewed*, not
//! prevented.

use hephaestus_tools::{catalog, prompt_section, snapshots};

/// The committed snapshot, relative to this crate's manifest so the test works regardless of
/// the directory `cargo test` is invoked from.
const SNAPSHOT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/catalog.snapshot.txt");

/// Separates the schema block from the prompt-section block within the snapshot file. Chosen
/// to be visually unmistakable in a diff and to never collide with either block's own content
/// (no tool description or prompt snippet contains a line of dashes).
const SEPARATOR: &str = "\n\n----- prompt_section -----\n\n";

#[test]
fn catalog_snapshot_matches_committed_file() {
    let tools = catalog();
    let schema_json = serde_json::to_string_pretty(&snapshots(&tools))
        .expect("ToolSchemaSnapshot must serialize");
    let prompt = prompt_section(&tools);

    let mut actual = schema_json;
    actual.push_str(SEPARATOR);
    actual.push_str(&prompt);

    let expected = std::fs::read_to_string(SNAPSHOT_PATH).unwrap_or_else(|e| {
        panic!(
            "could not read the committed snapshot at {SNAPSHOT_PATH}: {e} — if this crate's \
             catalog is new, create the file with the actual output below rather than leaving \
             it missing"
        )
    });

    assert_eq!(
        actual, expected,
        "the tool catalog changed — this invalidates the prompt-cache prefix for every existing \
         session (design.md 2.7, `CacheBreakReason::ToolCatalogChanged`). If the change is \
         intended, update `crates/tools/tests/catalog.snapshot.txt` in the same commit."
    );
}
