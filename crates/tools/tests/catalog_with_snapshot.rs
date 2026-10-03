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
    let tools = catalog_with(CatalogFeatures {
        mcp: true,
        websearch: false,
    });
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
    let with_mcp = catalog_with(CatalogFeatures {
        mcp: true,
        websearch: false,
    });

    assert_eq!(with_mcp.len(), base.len() + 2);
    let base_names: Vec<&str> = base.iter().map(|t| t.name()).collect();
    let with_mcp_names: Vec<&str> = with_mcp.iter().map(|t| t.name()).collect();
    assert_eq!(&with_mcp_names[..base_names.len()], base_names.as_slice());
    assert_eq!(
        &with_mcp_names[base_names.len()..],
        &["mcp_search", "mcp_call"]
    );
}

// ---- every feature on (docs/design/websearch.md, user rulings 2026-10-03) ------------------------
//
// `catalog_with.snapshot.txt` above pins the MCP-only catalog, and it has to stay that: `crates/
// server/tests/mcp.rs` compares a three-MCP-server session's `Preamble` against it byte for byte,
// and a session with no search key advertises no `websearch`. So the schema of `websearch` — the
// one tool neither golden above can show — is pinned by a third file, with every feature on.

/// The committed all-features snapshot, relative to this crate's manifest.
const ALL_FEATURES_SNAPSHOT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/catalog_with_all.snapshot.txt"
);

const ALL_FEATURES: CatalogFeatures = CatalogFeatures {
    mcp: true,
    websearch: true,
};

#[test]
fn catalog_with_all_features_snapshot_matches_committed_file() {
    let tools = catalog_with(ALL_FEATURES);
    let schema_json = serde_json::to_string_pretty(&snapshots(&tools))
        .expect("ToolSchemaSnapshot must serialize");
    let prompt = prompt_section(&tools);

    let mut actual = schema_json;
    actual.push_str(SEPARATOR);
    actual.push_str(&prompt);

    let expected = std::fs::read_to_string(ALL_FEATURES_SNAPSHOT_PATH).unwrap_or_else(|e| {
        panic!(
            "could not read the committed snapshot at {ALL_FEATURES_SNAPSHOT_PATH}: {e} — if \
             this catalog is new, create the file with the actual output below rather than \
             leaving it missing"
        )
    });

    assert_eq!(
        actual, expected,
        "the all-features tool catalog changed — this invalidates the prompt-cache prefix for \
         every existing session that has a search key configured (design.md 2.7, \
         `CacheBreakReason::ToolCatalogChanged`). If the change is intended, update \
         `crates/tools/tests/catalog_with_all.snapshot.txt` in the same commit."
    );
}

/// With every feature on, the catalog is `catalog()` plus exactly three entries appended last, in
/// the order `websearch`, `mcp_search`, `mcp_call` — an integration-level echo of `catalog.rs`'s
/// own inline test, over the crate's public surface.
#[test]
fn catalog_with_every_feature_is_catalog_plus_websearch_and_the_mcp_pair_appended_last() {
    let base = hephaestus_tools::catalog();
    let all = catalog_with(ALL_FEATURES);

    assert_eq!(all.len(), base.len() + 3);
    let base_names: Vec<&str> = base.iter().map(|t| t.name()).collect();
    let all_names: Vec<&str> = all.iter().map(|t| t.name()).collect();
    assert_eq!(&all_names[..base_names.len()], base_names.as_slice());
    assert_eq!(
        &all_names[base_names.len()..],
        &["websearch", "mcp_search", "mcp_call"]
    );
}

/// `catalog()` never contains `websearch`, so `catalog.snapshot.txt` cannot move because it
/// exists.
#[test]
fn catalog_never_advertises_websearch() {
    assert!(
        hephaestus_tools::catalog()
            .iter()
            .all(|t| t.name() != "websearch")
    );
}
