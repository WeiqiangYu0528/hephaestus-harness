//! Pins the model-facing surface of a with-MCP catalog to one committed, human-readable file
//! (mcp-plan.md Task 9), the same discipline `catalog_snapshot.rs` holds for `catalog()` alone.
//! A mismatch means `mcp_search`/`mcp_call`'s schemas or prompt snippets changed, which
//! invalidates the prompt-cache prefix for every existing MCP-enabled session (design.md 2.7);
//! the guard exists so that change is *reviewed*, not prevented.

use hephaestus_tools::{CatalogFeatures, catalog_with, prompt_section, snapshots};

/// The committed snapshot, relative to this crate's manifest so the test works regardless of
/// the directory `cargo test` is invoked from.
const SNAPSHOT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/catalog_with.snapshot.txt"
);

/// Separates the schema block from the prompt-section block within the snapshot file. Same
/// separator `catalog_snapshot.rs` uses, for the same reason: visually unmistakable in a diff
/// and never collides with either block's own content.
const SEPARATOR: &str = "\n\n----- prompt_section -----\n\n";

#[test]
fn catalog_with_mcp_snapshot_matches_committed_file() {
    let tools = catalog_with(CatalogFeatures { mcp: true });
    let schema_json = serde_json::to_string_pretty(&snapshots(&tools))
        .expect("ToolSchemaSnapshot must serialize");
    let prompt = prompt_section(&tools);

    let mut actual = schema_json;
    actual.push_str(SEPARATOR);
    actual.push_str(&prompt);

    let expected = std::fs::read_to_string(SNAPSHOT_PATH).unwrap_or_else(|e| {
        panic!(
            "could not read the committed snapshot at {SNAPSHOT_PATH}: {e} — if this catalog is \
             new, create the file with the actual output below rather than leaving it missing"
        )
    });

    assert_eq!(
        actual, expected,
        "the with-MCP tool catalog changed — this invalidates the prompt-cache prefix for every \
         existing MCP-enabled session (design.md 2.7, `CacheBreakReason::ToolCatalogChanged`). \
         If the change is intended, update \
         `crates/tools/tests/catalog_with.snapshot.txt` in the same commit."
    );
}

/// mcp-plan.md Task 9: `catalog_with` "yields exactly two more entries than `catalog()`,
/// appended last, in the order `mcp_search`, `mcp_call`" — asserted here as an integration-level
/// echo of `catalog.rs`'s own inline test, over the crate's public surface rather than its
/// private `catalog()` internals.
#[test]
fn catalog_with_mcp_is_exactly_catalog_plus_two_appended_last() {
    let base = hephaestus_tools::catalog();
    let with_mcp = catalog_with(CatalogFeatures { mcp: true });

    assert_eq!(with_mcp.len(), base.len() + 2);
    let base_names: Vec<&str> = base.iter().map(|t| t.name()).collect();
    let with_mcp_names: Vec<&str> = with_mcp.iter().map(|t| t.name()).collect();
    assert_eq!(&with_mcp_names[..base_names.len()], base_names.as_slice());
    assert_eq!(
        &with_mcp_names[base_names.len()..],
        &["mcp_search", "mcp_call"]
    );
}
