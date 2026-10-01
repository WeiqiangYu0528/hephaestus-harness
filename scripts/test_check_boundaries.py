#!/usr/bin/env python3
"""Tests for `check_boundaries.py`'s `web/` half (web-client-plan.md Task 1).

The script IS the test for the crate half (`check_crates` runs against the real `crates/` tree
on every invocation) — but the `web/` half's interesting behaviour is what a fixture makes fail,
and the real tree at any given moment does not contain a failing fixture. These are exactly the
six scenarios Task 1's own "Tests first" section names, plus one for `WEB_EXTERNAL` and, since
ui-mac-native-plan.md D4, one for the lucide-only importer rule. Each builds a throwaway
`web/`-shaped tree under `tempfile.TemporaryDirectory()` — never the real tree — and calls
`check_web` / `_check_web_layers` directly.

Run with: `python3 scripts/test_check_boundaries.py` or `python3 -m unittest
scripts/test_check_boundaries.py`. Uses only the standard library, matching `check_boundaries.py`
itself (no new Python dependency to declare anywhere).
"""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check_boundaries as cb  # noqa: E402


def _write(path: Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")


def _minimal_package_json(extra_deps: dict[str, str] | None = None, extra_dev: dict[str, str] | None = None) -> dict:
    deps = {"react": "19.2.8", "react-dom": "19.2.8"}
    dev = {name: "0.0.0" for name in cb.WEB_EXTERNAL["devDependencies"]}
    deps.update(extra_deps or {})
    dev.update(extra_dev or {})
    return {"name": "fixture", "private": True, "dependencies": deps, "devDependencies": dev}


class WebExternalTests(unittest.TestCase):
    def test_undeclared_dependency_fails_naming_it(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            web_root = Path(tmp) / "web"
            _write(web_root / "package.json", json.dumps(_minimal_package_json(extra_deps={"left-pad": "1.0.0"})))
            _write(web_root / "src" / "main.tsx", "export {};\n")

            failures, _summary = cb.check_web(web_root)

            self.assertTrue(any("left-pad" in f for f in failures), failures)

    def test_declared_seed_alone_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            web_root = Path(tmp) / "web"
            _write(web_root / "package.json", json.dumps(_minimal_package_json()))
            _write(web_root / "src" / "main.tsx", "export {};\n")

            failures, _summary = cb.check_web(web_root)

            self.assertEqual(failures, [])


class WebLayersTests(unittest.TestCase):
    """Each test builds only the files it needs under `web/src/` — the four layer directories
    are created implicitly by `_write`, never all four at once, so a test reads as exactly the
    one fixture Task 1's "Tests first" section describes."""

    def _check(self, tmp: str) -> list[str]:
        failures, _files_checked = cb._check_web_layers(Path(tmp) / "web" / "src")
        return failures

    def test_projection_importing_react_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "projection" / "bad.ts",
                'import { useState } from "react";\nexport const x = useState;\n',
            )
            failures = self._check(tmp)
            self.assertTrue(any("may not import `react`" in f for f in failures), failures)

    def test_ui_importing_wire_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "ok.ts",
                'import type { Foo } from "../wire/generated/Foo";\nexport type { Foo };\n',
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_ui_importing_runtime_internals_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "bad.ts",
                'import { connect } from "../runtime/connection";\nexport { connect };\n',
            )
            failures = self._check(tmp)
            self.assertTrue(any("read+dispatch API" in f for f in failures), failures)

    def test_ui_importing_runtime_store_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "ok.ts",
                'import { dispatch } from "../runtime/store";\nexport { dispatch };\n',
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_new_websocket_outside_runtime_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "bad.ts",
                'export function open() {\n  return new WebSocket("ws://example");\n}\n',
            )
            failures = self._check(tmp)
            self.assertTrue(any("new WebSocket(" in f for f in failures), failures)

    def test_new_websocket_inside_runtime_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "runtime" / "connection.ts",
                'export function open() {\n  return new WebSocket("ws://example");\n}\n',
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_set_timeout_in_runtime_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "runtime" / "timer.ts",
                "export function schedule(fn: () => void, ms: number) {\n  return setTimeout(fn, ms);\n}\n",
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_set_timeout_scheduling_reconnect_in_ui_fails(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "bad.ts",
                "export function scheduleReconnect(fn: () => void, ms: number) {\n"
                "  return setTimeout(fn, ms);\n"
                "}\n",
            )
            failures = self._check(tmp)
            self.assertTrue(any("setTimeout(" in f for f in failures), failures)

    def test_wire_generated_files_import_each_other_without_failing(self) -> None:
        """Defect #4: Constraint 14 as WRITTEN says wire/ "may import nothing local," which read
        literally would fail ts-rs's own generated cross-references. This is the regression test
        for the correction (no CROSS-layer imports; same-layer is always fine)."""
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "wire" / "generated" / "SessionId.ts",
                "// @generated\nexport type SessionId = string;\n",
            )
            _write(
                Path(tmp) / "web" / "src" / "wire" / "generated" / "ToolCallId.ts",
                '// @generated\nimport type { SessionId } from "./SessionId";\nexport type ToolCallId = SessionId;\n',
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_notported_declared_but_absent_is_not_a_failure(self) -> None:
        """Defect #3: `notported/` is a WEB_LAYERS key (Constraint 14's own table has it) but the
        directory does not exist until Task 17. A tree with no `notported/` at all must still
        pass — this is the whole point of the asymmetry documented on `WEB_LAYERS`."""
        with tempfile.TemporaryDirectory() as tmp:
            _write(Path(tmp) / "web" / "src" / "ui" / "fine.ts", "export const x = 1;\n")
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_undeclared_top_level_directory_fails(self) -> None:
        """The presence-side half `notported/`'s tolerance does NOT weaken: a real, undeclared
        directory under web/src/ (a typo, or a layer nobody added to the map) still fails."""
        with tempfile.TemporaryDirectory() as tmp:
            _write(Path(tmp) / "web" / "src" / "utils" / "stray.ts", "export const x = 1;\n")
            failures = self._check(tmp)
            self.assertTrue(any("undeclared layer directory" in f for f in failures), failures)

    def test_comment_and_string_contents_are_not_mistaken_for_violations(self) -> None:
        """A comment mentioning a banned identifier, or a `wss://` URL inside a string, must not
        false-positive — both are common in this codebase's heavily-commented style."""
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "fine.ts",
                "// only runtime/ may call new WebSocket(...) or fetch(...)\n"
                '/* setTimeout( is also runtime-only */\n'
                'const url = "wss://example.com/rpc";\n'
                "export { url };\n",
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])

    def test_lucide_react_is_importable_only_through_ui_icons_ts(self) -> None:
        """ui-mac-native-plan.md D4's one-importer rule (`LUCIDE_ONLY_IMPORTER`): a component
        under `ui/` that names `lucide-react` directly fails, and the failure points at
        `icons.ts` so the fix is obvious; `ui/icons.ts` itself, the one exempt file, passes."""
        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "Foo.tsx",
                'import { Plus } from "lucide-react";\nexport const Foo = Plus;\n',
            )
            failures = self._check(tmp)
            self.assertTrue(any("lucide-react" in f and "ui/icons.ts" in f for f in failures), failures)

        with tempfile.TemporaryDirectory() as tmp:
            _write(
                Path(tmp) / "web" / "src" / "ui" / "icons.ts",
                'export { Plus as IconPlus } from "lucide-react";\n',
            )
            failures = self._check(tmp)
            self.assertEqual(failures, [])


class RealTreeTests(unittest.TestCase):
    """Item 6 of Task 1's "Tests first" list: the whole script still passes on the real tree,
    with the workspace's crate count (13, below)."""

    def test_real_tree_passes_with_expected_crate_count(self) -> None:
        root = Path(__file__).resolve().parent.parent
        crate_failures, crate_count = cb.check_crates(root)
        self.assertEqual(crate_failures, [])
        # 13 = the crate table in CLAUDE.md: events, protocol, providers, tools, sandbox, vcs, mcp,
        # hooks, core, server, tui, gateway, cli. This read 10 when Task 1 wrote it (before `vcs`,
        # `mcp` and `hooks` landed) and nothing bumped it; add a crate -> add its `ALLOWED` row
        # AND bump this, deliberately, in the same commit.
        self.assertEqual(crate_count, 13)

        web_failures, _summary = cb.check_web(root / "web")
        self.assertEqual(web_failures, [])


if __name__ == "__main__":
    unittest.main()
