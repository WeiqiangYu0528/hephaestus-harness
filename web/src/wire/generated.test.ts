// Task 4 (web-client-plan.md, spec §3.2): the TypeScript-side half of the drift guard. The
// Rust-side test (`crates/protocol/tests/ts_bindings.rs`) proves the committed tree matches
// what `ts-rs` would emit today; this test proves the emitted TypeScript actually COMPILES and
// LOADS through this project's real toolchain (Vite/esbuild), which a byte-for-byte Rust-side
// comparison cannot exercise on its own.
import { describe, expect, it } from "vitest";

import {
  JOURNAL_KINDS,
  NOTIFICATION_METHODS,
  PROTOCOL_VERSION,
  REQUEST_METHODS,
  SURFACE_KINDS,
} from "./generated/kinds";

// `import.meta.glob` (Vite's own "every file matching this pattern" primitive) is what lets
// this test import every generated module without a hand-maintained list that would itself
// drift against the committed tree -- the exact failure mode this whole task exists to remove
// (Global Constraint 15). `eager: true` forces every match through Vite's transform pipeline
// right here, rather than deferring to a dynamic `import()` nothing in this test would ever
// await.
const generatedModules = import.meta.glob("./generated/*.ts", { eager: true });

describe("wire/generated", () => {
  it("loads every generated module with no import-graph or syntax failure", () => {
    const names = Object.keys(generatedModules);
    expect(names.length).toBeGreaterThan(0);
    // Guards against the glob pattern itself being typo'd into matching nothing, which would
    // otherwise make the assertion above vacuously true.
    expect(names.some((name) => name.endsWith("/kinds.ts"))).toBe(true);
  });

  it("kinds.ts's runtime census arrays are non-empty", () => {
    expect(SURFACE_KINDS.length).toBeGreaterThan(0);
    expect(JOURNAL_KINDS.length).toBeGreaterThan(0);
    expect(REQUEST_METHODS.length).toBeGreaterThan(0);
    expect(NOTIFICATION_METHODS.length).toBeGreaterThan(0);
    expect(PROTOCOL_VERSION).toBeGreaterThan(0);
  });
});
