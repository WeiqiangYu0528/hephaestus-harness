#!/usr/bin/env python3
"""Enforce the crate dependency graph (docs/design.md 4.2).

Crate boundaries are the architecture's enforcement mechanism: a crate may only
depend on the internal crates listed here. Run in CI and before commits.
Exit code 0 = clean, 1 = violation.
"""

import sys
import tomllib
from pathlib import Path

# The single source of truth for allowed internal dependencies.
ALLOWED: dict[str, set[str]] = {
    "events": set(),
    "protocol": {"events"},
    "providers": {"events"},
    "tools": {"events"},
    "sandbox": set(),
    "core": {"events", "providers", "tools", "sandbox"},
    "server": {"core", "protocol", "events"},
    # tui speaks the wire only: protocol + events, never server — tui-crate.md §2.1.
    "tui": {"protocol", "events"},
    # cli gained tui for the `hephaestus tui` subcommand (shared binary) — tui-crate.md §2.
    "cli": {"server", "protocol", "events", "tui"},
}

# Internal dependencies allowed in `[dev-dependencies]` ONLY, on top of `ALLOWED`.
#
# Dev-dependencies do not propagate to dependents, so a dev-only edge never links the extra
# crate into the shipped artifact — but it is still an edge someone chose, so it is declared
# here deliberately rather than exempted wholesale (the same discipline as both maps above).
DEV_ALLOWED: dict[str, set[str]] = {
    # tui's layer-2 end-to-end suite (tui-crate-plan.md Task 9; tui-crate.md §9) spawns a
    # REAL `Server` thread over real pipes from `crates/tui/tests/`. The tui LIBRARY still
    # speaks the wire alone: protocol + events (tui-crate.md §2.1).
    # `core` is dev-only for the SAME suite and for one reason: `AgentIngredients`'s
    # signature names `core` types (`Provider`, `Tool`, `Policy`, `Approver`,
    # `SessionConfig`) that `server` does not re-export, and the controls-bearing tests
    # (approval modal, Esc-interrupt, mid-turn steer) need a scripted provider that issues a
    # real `bash date` call — `EchoIngredients` never issues one.
    "tui": {"server", "core"},
}

# The single source of truth for allowed EXTERNAL (non-`hephaestus-`) dependencies.
#
# Added in cli-crate-plan.md Task 6: `ALLOWED` above filters on the `hephaestus-` prefix, so on
# its own it is structurally blind to any external crate at all — nothing would have stopped
# `rustyline`, `clap`, or a colour crate from landing in `cli`'s manifest even though Global
# Constraint 6 forbids all three by name. Every crate must appear here, even with an empty set
# (`sandbox` has none today), so a manifest gaining its first external dependency can't just
# slip through a map with no entry for it — see the `not declared` failure below, mirroring
# `ALLOWED`'s own "declared deliberately" discipline.
EXTERNAL: dict[str, set[str]] = {
    "events": {"serde", "serde_json"},
    "protocol": {"serde", "serde_json"},
    "providers": {"serde", "serde_json", "ureq"},
    "tools": {"serde", "serde_json", "regex"},
    "sandbox": set(),
    # toml is DEV-ONLY in core (ingredients tests parse the on-disk TOML shape directly,
    # provider-wiring spec §3 (amended 2026-08-21)); this map covers dev-deps too, so it is
    # named here — the config LOADER still lives in cli alone.
    "core": {"serde", "serde_json", "tree-sitter", "tree-sitter-bash", "toml"},
    "server": {"serde", "serde_json", "rusqlite"},
    # toml added by provider-wiring Task 4 (config loader lives in cli alone).
    "cli": {"serde_json", "toml"},
    # tui is where the rendering stack lives so cli never carries it; crossterm is named
    # directly rather than reached via ratatui's re-export — tui-crate.md §2.1, §12 Q4.
    # unicode-width added 2026-08-22 for `render::wrap_lines` (tui-crate.md §5.6 (v2)): the
    # transcript wraps its own lines so the scroll math counts DISPLAYED rows, and finding a
    # break point needs a per-CHARACTER display width. ratatui's `Span::width()` measures whole
    # strings, so reaching per-character width through it costs a `String` per glyph per draw —
    # the `str_width` hot path jcode's ratatui TUI profiles (reports/jcode.md §7), which is also
    # why jcode pins this same crate there. ratatui 0.29 already depends on unicode-width 0.2,
    # so this adds no new tree — but it is still an edge someone chose, so it is named here.
    "tui": {"ratatui", "crossterm", "serde", "serde_json", "unicode-width"},
}

PREFIX = "hephaestus-"


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    failures = []
    seen = set()

    for manifest in sorted((root / "crates").glob("*/Cargo.toml")):
        crate = manifest.parent.name
        seen.add(crate)
        if crate not in ALLOWED:
            failures.append(f"{crate}: not declared in ALLOWED map — add it deliberately")
            continue
        if crate not in EXTERNAL:
            failures.append(f"{crate}: not declared in EXTERNAL map — add it deliberately")
            continue
        with open(manifest, "rb") as f:
            data = tomllib.load(f)
        # Regular and build dependencies link into the shipped artifact: `ALLOWED` only.
        shipped_deps: set[str] = set()
        for section in ("dependencies", "build-dependencies"):
            shipped_deps |= set(data.get(section, {}))
        # Dev-dependencies compile only the crate's own tests: `ALLOWED` plus `DEV_ALLOWED`.
        dev_deps: set[str] = set(data.get("dev-dependencies", {}))
        all_deps = shipped_deps | dev_deps

        internal = {d.removeprefix(PREFIX) for d in shipped_deps if d.startswith(PREFIX)}
        illegal = internal - ALLOWED[crate]
        for dep in sorted(illegal):
            failures.append(f"{crate}: illegal dependency on {dep} (allowed: {sorted(ALLOWED[crate]) or 'none'})")

        internal_dev = {d.removeprefix(PREFIX) for d in dev_deps if d.startswith(PREFIX)}
        illegal_dev = internal_dev - ALLOWED[crate] - DEV_ALLOWED.get(crate, set())
        for dep in sorted(illegal_dev):
            allowed_dev = sorted(ALLOWED[crate] | DEV_ALLOWED.get(crate, set()))
            failures.append(
                f"{crate}: illegal dev-dependency on {dep} (allowed: {allowed_dev or 'none'})"
            )

        external = {d for d in all_deps if not d.startswith(PREFIX)}
        illegal_external = external - EXTERNAL[crate]
        for dep in sorted(illegal_external):
            failures.append(
                f"{crate}: illegal external dependency on {dep} "
                f"(allowed: {sorted(EXTERNAL[crate]) or 'none'})"
            )

    for crate in sorted(set(ALLOWED) - seen):
        failures.append(f"{crate}: declared in ALLOWED map but missing from crates/")
    for crate in sorted(set(EXTERNAL) - seen):
        failures.append(f"{crate}: declared in EXTERNAL map but missing from crates/")

    if failures:
        print("crate boundary violations:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print(f"crate boundaries OK ({len(seen)} crates)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
