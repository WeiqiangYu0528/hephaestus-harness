// Every backoff, timeout, threshold and ladder step this client defines lives HERE and nowhere
// else, so Global Constraint 8 ("constants cite provenance") is auditable by reading one file —
// mirroring `crates/core/src/config.rs` and its test `every_constant_has_a_provenance_comment`
// (`crates/core/src/config.rs:115-158`). Each constant added here must carry a `PROVENANCE:`
// comment naming the harness, incident, or measurement it came from; where none exists, the
// comment says `PROVENANCE: NONE.` and explains the bound (`config.rs:42-48`'s precedent).
//
// Empty as of Task 1 (the scaffold) — no constant has been needed yet. The reconnect ladder
// (R1-R8) lands in Task 9 and is the first thing this file holds; a future test mirroring
// `every_constant_has_a_provenance_comment` lands with it.

export {};
