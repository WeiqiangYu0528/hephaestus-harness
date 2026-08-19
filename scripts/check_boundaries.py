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
    "cli": {"server", "protocol", "events"},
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
    "core": {"serde", "serde_json", "tree-sitter", "tree-sitter-bash"},
    "server": {"serde", "serde_json", "rusqlite"},
    "cli": {"serde_json", "toml"},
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
        all_deps: set[str] = set()
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            all_deps |= set(data.get(section, {}))

        internal = {d.removeprefix(PREFIX) for d in all_deps if d.startswith(PREFIX)}
        illegal = internal - ALLOWED[crate]
        for dep in sorted(illegal):
            failures.append(f"{crate}: illegal dependency on {dep} (allowed: {sorted(ALLOWED[crate]) or 'none'})")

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
