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
        with open(manifest, "rb") as f:
            data = tomllib.load(f)
        deps = set()
        for section in ("dependencies", "dev-dependencies", "build-dependencies"):
            deps |= {d for d in data.get(section, {}) if d.startswith(PREFIX)}
        internal = {d.removeprefix(PREFIX) for d in deps}
        illegal = internal - ALLOWED[crate]
        for dep in sorted(illegal):
            failures.append(f"{crate}: illegal dependency on {dep} (allowed: {sorted(ALLOWED[crate]) or 'none'})")

    for crate in sorted(set(ALLOWED) - seen):
        failures.append(f"{crate}: declared in ALLOWED map but missing from crates/")

    if failures:
        print("crate boundary violations:")
        for f in failures:
            print(f"  - {f}")
        return 1
    print(f"crate boundaries OK ({len(seen)} crates)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
