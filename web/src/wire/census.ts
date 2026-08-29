// The shared helper Global Constraint 16(d) uses, everywhere a later task builds a TOTAL
// RECORD over one of the closed sets `kinds.ts` carries a runtime array for
// (`SURFACE_KINDS`, `JOURNAL_KINDS`, `REQUEST_METHODS`, `NOTIFICATION_METHODS`): given the
// record and the matching generated array, assert `Object.keys(record).sort()` equals the
// array sorted. This is the direct analogue of `census_covers_every_surface_variant`
// (`crates/tui/src/render.rs:1829`) and is deliberately a RUNTIME value check, not a type-level
// one -- (a)'s `{ [K in Union]: Handler<K> }` annotation is the compile-time brace; this is the
// belt, and it survives a table whose type annotation someone loosened to `Record<string, X>`.
//
// Every later task that adds a total record over `SurfaceEvent`, `JournalEvent`, or either
// method list calls `census` once, at module scope, against the table it just built.
export function census(table: Record<string, unknown>, kinds: readonly string[], label: string): void {
  const have = Object.keys(table).slice().sort();
  const want = kinds.slice().sort();
  const missing = want.filter((kind) => !have.includes(kind));
  const extra = have.filter((kind) => !want.includes(kind));
  if (missing.length > 0 || extra.length > 0) {
    const parts: string[] = [];
    if (missing.length > 0) {
      parts.push(`missing: ${missing.join(", ")}`);
    }
    if (extra.length > 0) {
      parts.push(`extra: ${extra.join(", ")}`);
    }
    throw new Error(`${label}: table keys do not match kinds (${parts.join("; ")})`);
  }
}
