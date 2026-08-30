#!/usr/bin/env python3
"""Enforce the crate dependency graph (docs/design.md 4.2) and the `web/` import graph
(docs/design/web-client.md §2.4, web-client-plan.md Task 1).

Crate boundaries are the architecture's enforcement mechanism: a crate may only
depend on the internal crates listed here. `web/` has no crate boundary — a browser
bundle is one linkage unit — so its half of this script walks `web/package.json` and
`web/src/` instead, the direct TypeScript analogue. Run in CI and before commits.
Exit code 0 = clean, 1 = violation.
"""

import json
import os
import re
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
    # gateway is the NETWORK EDGE (gui.md §3.4): listener, auth fence, daemon registry,
    # embedded web bundle. It DRIVES `server::transport::serve` — which is why it may name
    # `server` where `tui` may not (tui-crate.md §2.1: the TUI speaks the wire alone). It owns
    # neither the SQLite writer nor dispatch: `SessionStore` stays inside `server` and
    # `Server::handle_emit` is untouched by this crate (gateway-crate.md §1.2).
    "gateway": {"server", "protocol", "events"},
    # cli gained tui for the `hephaestus tui` subcommand (shared binary) — tui-crate.md §2.
    # cli gained gateway for `hephaestus serve --listen ws://…`, `hephaestus gui`, and the
    # registry read that makes discover-or-start-then-attach possible (gui.md §3.5). cli is
    # the only crate that both STARTS a daemon and ATTACHES to one, so it is the only crate
    # that needs both halves of gateway's surface (gateway-crate.md §1.2).
    "cli": {"server", "protocol", "events", "tui", "gateway"},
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
    # gateway is dev-only `core` for the SAME reason as tui above: `AgentIngredients`'s
    # signature names `core` types that `server` does not re-export, and gateway's tests need a
    # provider that actually proposes a tool call — `EchoIngredients`'s own provider never does.
    # web-client-plan.md Task 2 (Amendment 4) already schedules this exact row, for
    # `examples/scripted_daemon.rs` (gateway-crate.md §1.2). It lands here early, ahead of that
    # task, because commit fb00eab fixed a daemon-crash bug (`Listener::run` admitting a
    # connection without calling `Server::attach_control_writer`, so `ControlInbox::send`
    # panicked the dispatch thread the instant a turn asked for approval) that no gateway test
    # could otherwise catch: with no `core` edge at all, no gateway test could build an
    # `AgentIngredients` whose provider ever requests one. `core` stays dev-only — no `gateway`
    # runtime code may name a `core` type.
    "gateway": {"core"},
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
    # ts-rs generates the TypeScript mirror of this crate's wire vocabulary (web-client-plan.md
    # Task 3, spec §3.1): `Event`, `EventBody`, `SurfaceEvent` and its five bodies, all
    # twenty-nine `JournalEvent` variants, `ContentBlock`, `Delta`, `ToolOutcome`, and the id
    # newtypes. `default-features = false, features = ["serde-compat"]` (root `Cargo.toml`) is
    # not optional: WITHOUT `serde-compat`, ts-rs ignores this crate's `#[serde(tag = ...,
    # rename_all = ...)]` attributes outright and silently emits a non-narrowable shape for
    # every discriminated union here — the landmine `TS::decl()` smoke tests exist to catch.
    # WHAT IT COSTS (`cargo tree -p hephaestus-events -e normal`, checked at add time): four new
    # crates beyond what `serde`'s own derive machinery already pulls in — `thiserror` +
    # `thiserror-impl` (ts-rs's own error type) and `ts-rs-macros` (proc-macro: reuses the
    # already-present `syn`/`quote`/`proc-macro2`, adds only `termcolor` and, cfg(windows) only,
    # `winapi-util`). No async runtime, no IO, nothing that touches Global Constraint 6.
    "events": {"serde", "serde_json", "ts-rs"},
    # Same dependency, same reasoning, same feature set as `events`' row above: the whole
    # client API surface (`ClientMessage`, `ServerMessage`, `Request`, `Response`,
    # `Notification`, `RpcError`, `ErrorData`, `Capability`, `Capabilities`, `SessionSummary`,
    # `ApprovalPrompt`, `ContextView`) needs the identical derive, and `protocol` already
    # depends on `events` (`ALLOWED`), so the drift test can live here and see both.
    "protocol": {"serde", "serde_json", "ts-rs"},
    "providers": {"serde", "serde_json", "ureq"},
    "tools": {"serde", "serde_json", "regex"},
    "sandbox": set(),
    # toml is DEV-ONLY in core (ingredients tests parse the on-disk TOML shape directly,
    # provider-wiring spec §3 (amended 2026-08-21)); this map covers dev-deps too, so it is
    # named here — the config LOADER still lives in cli alone.
    "core": {"serde", "serde_json", "tree-sitter", "tree-sitter-bash", "toml"},
    # sha2 + base64 added by protocol-amendments-gui-plan.md Task 13 (spec §2.4's table).
    # `sha2` backs `blob::content_address`: a wrong hash is a wrong content address, i.e.
    # silently serving the wrong image, and this workspace hand-rolls a word-wrapper and a
    # U+2028 escape but should not hand-roll a cryptographic primitive. `base64` backs
    # `blob/put`/`blob/get`'s wire encoding (Task 15): ~60 lines, and getting padding or the
    # URL-safe alphabet wrong is a silent corruption at exactly the boundary this amendment
    # exists to cross — cheap to depend on, cheap to audit. Neither reaches `events` or
    # `protocol`: `BlobHash` is an opaque string in both, and the base64 is a `String` field
    # on the wire.
    "server": {"serde", "serde_json", "rusqlite", "sha2", "base64"},
    # tungstenite is used for RFC 6455 FRAMING ONLY (`default-features = false`, feature
    # "handshake" for `derive_accept_key`; no TLS features — this listener is loopback-only
    # and gui.md §6.1 forbids binding anything else). We deliberately do NOT use its
    # `accept`/`accept_hdr` server handshake: the same port must also answer a plain `GET`
    # for the web bundle (gui.md §2.4), which means reading and classifying the request head
    # BEFORE deciding whether an upgrade is happening — see gateway-crate.md §4.1.
    #   * WHY A DEPENDENCY AT ALL. Hand-rolling RFC 6455 means a masked-length parser,
    #     continuation reassembly, control-frame policy and per-frame UTF-8 validation:
    #     ~500 lines of security-sensitive byte handling. `#![forbid(unsafe_code)]` bounds the
    #     blast radius to a panic or a memory blow-up rather than RCE, which is a reason to
    #     accept the risk somewhere cheap — not in the one crate a browser can reach.
    #   * WHY *THIS* CRATE. The no-async-runtime invariant (CLAUDE.md) rules out
    #     tokio-tungstenite, axum (codex's choice — `app-server-transport/src/transport/
    #     websocket.rs:148-163`), and every other server WS stack in the ecosystem.
    #     `tungstenite` is the blocking one, and it is the crate the async wrappers wrap.
    #   * WHAT IT COSTS. This is the second-largest external tree in the workspace after
    #     `ratatui`'s 50. Pinned at
    #     `version = "0.28", default-features = false, features = ["handshake"]`
    #     (gateway-crate.md §16 Q6, resolved by gateway-crate-plan.md Task 1): the
    #     unconditional deps are `bytes`, `log`, `rand`, `thiserror`, `utf-8`; the
    #     "handshake" feature additionally pulls `data-encoding`, `http`, `httparse`,
    #     `sha1` (corrected per gateway-crate-plan.md A6; spec §1.2's byteorder is stale
    #     until Task 17.). No TLS feature is enabled on tungstenite, so it contributes no
    #     TLS crate. The workspace's only TLS stack is rustls, reached by
    #     server → core → providers → ureq — pre-existing and untouched here.
    #     `check_boundaries.py` reads manifests, so it is structurally blind to transitive
    #     edges — the cost is therefore recorded HERE, in the map, rather than being
    #     invisible. Compare `providers`' single `ureq`.
    # serde/serde_json: the registry record and the `/healthz` body. The record is a derived
    # struct (declaration order is serialization order), never a map — the determinism rule.
    "gateway": {"tungstenite", "serde", "serde_json"},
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


def check_crates(root: Path) -> tuple[list[str], int]:
    """The Rust half: `ALLOWED` + `DEV_ALLOWED` + `EXTERNAL` against every `crates/*/Cargo.toml`.
    Unchanged in behaviour from before `web/`'s half existed — only lifted out of `main` so both
    halves can be run and reported from one place (Constraint 25's single `check_boundaries.py`
    invocation covering both languages)."""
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

    return failures, len(seen)


# ---------------------------------------------------------------------------------------------
# The `web/` half (web-client-plan.md Task 1; docs/design/web-client.md §2.4).
#
# `web/` is not a crate and has no `Cargo.toml` for the Rust half above to see — a browser
# bundle is ONE linkage unit, so the two mechanisms above (a dependency map keyed by crate name,
# a manifest per crate) do not apply directly. What replaces them: `WEB_EXTERNAL` reads
# `web/package.json` the way `EXTERNAL` reads a `Cargo.toml`; `WEB_LAYERS` reads `import`
# statements under `web/src/` the way `ALLOWED` reads `[dependencies]` tables — there is no
# per-directory manifest to parse, so this script walks source text instead. Both are edited
# deliberately in the same commit as any change that needs them, exactly like `ALLOWED` and
# `EXTERNAL` above.
# ---------------------------------------------------------------------------------------------

# The allowed npm dependencies, split `dependencies` / `devDependencies` — the direct analogue
# of `EXTERNAL`. A package present in `web/package.json` but absent from the matching set here
# fails the check. Seeded with exactly what web-client-plan.md Task 1 installs, plus
# `@playwright/test` (Task 8) and `anser` (Task 11) — each landed as its own deliberate map
# edit, in its own task, exactly as this comment on the Rust `EXTERNAL` map above already
# requires of every crate's external dependency.
WEB_EXTERNAL: dict[str, set[str]] = {
    # `anser` (Task 11, spec §7.3 S6 / §11.2): ANSI-as-data, JSON mode only -- its HTML mode
    # stays banned by lint (Global Constraint 22). A `dependencies` entry, not `devDependencies`
    # -- `projection/ansi.ts` imports it at runtime, in the shipped bundle, not merely at build
    # or test time.
    # The three `@fontsource/*` packages (ui-redesign-plan.md T1): self-hosted woff2 webfonts
    # for the Claude Dark / Classical token layer -- the daemon serves offline, so no runtime
    # fonts.googleapis.com request is allowed anywhere in `web/src`. `dependencies`, not
    # `devDependencies`: `main.tsx` imports their CSS at runtime, in the shipped bundle
    # (Vite inlines the @font-face rules and copies the woff2 files into `web/dist`).
    # `react-markdown` + `remark-gfm` (web-client.md §11.2, reopened 2026-08-30): the maintainer's
    # own screenshot evidence showed `**Ingest**`/`` `raw/` ``/`- ` rendering as literal
    # punctuation in assistant prose -- a legibility bug the old "markdown is not rendered in v1"
    # ruling did not anticipate. `dependencies`, not `devDependencies`: `ui/Markdown.tsx` imports
    # both at runtime, in the shipped bundle. Chosen over hand-rolling a GFM subset parser for the
    # same reason `anser` was chosen over hand-rolling ANSI parsing (web-client.md §11.2): this is
    # a well-tested, standard library, not a security-sensitive parser this repo should own.
    # `react-markdown` renders to React ELEMENTS (never through an HTML string/innerHTML sink --
    # Global Constraint 22 stays true), and its default behaviour DROPS literal HTML found in the
    # markdown source rather than rendering it -- no `rehype-raw` plugin is installed anywhere,
    # so that property holds; `ui/Markdown.test.ts` pins it directly. `remark-gfm` is the one
    # plugin wired in, for the GFM subset (tables/strikethrough/task-lists/autolinks) the task
    # asks for. WHAT IT COSTS (`npm install` at add time): 97 packages, entirely the
    # unified/remark/rehype/mdast/hast ecosystem both packages are built on (`unified`,
    # `remark-parse`, `remark-rehype`, `mdast-util-to-hast`, `hast-util-to-jsx-runtime`,
    # `micromark-extension-gfm`, ...) -- no HTML parser, no `dangerouslySetInnerHTML`, nothing
    # that touches Global Constraint 22's ban.
    "dependencies": {
        "react",
        "react-dom",
        "anser",
        "@fontsource/source-serif-4",
        "@fontsource/cormorant-garamond",
        "@fontsource/lora",
        "react-markdown",
        "remark-gfm",
    },
    "devDependencies": {
        "typescript",
        "vite",
        "@vitejs/plugin-react",
        "tailwindcss",
        "@tailwindcss/vite",
        "vitest",
        "eslint",
        "@eslint/js",
        "typescript-eslint",
        "eslint-plugin-react-hooks",
        "globals",
        "@types/react",
        "@types/react-dom",
        "@types/node",
        # web-client-plan.md Task 8, exactly as this map's own comment already predicted:
        # the Playwright test runner (`web/playwright.config.ts`, `web/tests/**`). Installed
        # WITH the chromium browser binary only (`npx playwright install chromium`) -- the
        # embedded-bundle path Task 8's harness drives needs exactly one browser engine, never
        # firefox/webkit, so this repo never downloads either.
        "@playwright/test",
    },
}

# The import graph inside `web/src/` (Global Constraint 14). TypeScript has no crate boundary,
# so this is `ALLOWED`'s job, done by walking `import`/`export ... from` statements instead of
# `[dependencies]` tables.
#
# CORRECTION TO CONSTRAINT 14 AS WRITTEN (web-client-plan.md's own known-defect #4): the spec
# prose says `wire/` "may import nothing local," which — read literally — a *same-layer* import
# would also violate. `ts-rs` (Task 4) commits generated files that import EACH OTHER
# (`import type { ToolCallId } from "./ToolCallId"` from inside another file under
# `wire/generated/`), which is a wire -> wire edge, not a cross-layer one. Every generated file
# would fail Constraint 14 read literally, from Task 4 onward. The rule this script actually
# enforces, and the only one that makes the committed generated tree possible, is
# **no CROSS-layer imports** — a layer may always import from itself; the sets below name which
# OTHER layers it may additionally reach. Same-layer edges are never checked against these sets
# because they are not restricted at all.
#
# `notported/` is listed here (Constraint 14's own table already has it as a fifth row, and
# Amendment 8 makes the same addition to web-client.md §2.4's copy of the table) even though
# Task 1 does not create `web/src/notported/` — that directory is Task 17's own deliverable
# (the `NOT_PORTED` parity table). This is deliberate, not an oversight: seeding
# `web/src/notported/README.md` here would mean Task 1 creating a file Task 17's own "Files
# created" list claims, which Constraint 26 ("do not implement outside the task's listed
# files") argues against just as much as leaving `ui/`'s entry below pointing at an undeclared
# layer would. The resolution — see `_check_web_layers` below — is that a directory
# *declared* here but *absent* on disk is never a failure; only the reverse (a real directory
# under `web/src/` that is NOT a key of this map) is. That is intentionally asymmetric with how
# `check_crates` treats `ALLOWED`/`EXTERNAL` above (there, `declared but missing from crates/`
# IS a failure) — every crate in `ALLOWED` already exists on disk today, so that symmetry costs
# nothing; `notported/` genuinely does not exist yet for sixteen more tasks, and a check that
# fails on the untouched, unbuilt state of a fresh checkout for that long is not a check anyone
# will keep green — it will get silenced instead, which is the actual failure mode this script
# exists to prevent.
WEB_LAYERS: dict[str, set[str]] = {
    "wire": set(),
    "projection": {"wire"},
    "runtime": {"wire", "projection"},
    "ui": {"wire", "projection", "runtime", "notported"},
    "notported": set(),
}

# Constraint 14's `ui/` row narrows `runtime/` further than the table above can express: ui/ may
# reach only "the store's read+dispatch API," not `runtime/` wholesale. Task 7 names that
# surface `web/src/runtime/store.ts`. Listed by module STEM (extension-agnostic — survives a
# `.ts` -> `.tsx` rename) rather than by full path.
UI_RUNTIME_ALLOWED_MODULES: set[str] = {"store"}

# `new WebSocket`, `fetch(`, and any timer that could schedule a reconnect may appear only
# under `runtime/` (Constraint 14). Constraint 14's prose singles out "`setTimeout` used for
# retry" rather than every `setTimeout` — but a text-level scan cannot tell a retry timer from a
# debounce by intent, and this repo has no legitimate non-retry use of a raw timer outside
# `runtime/` today (Constraint 17: components never construct transports or retry loops at
# all — anything timer-shaped belongs behind the store's API, not called directly). The
# stricter, unconditional reading is what "walking import statements is a dozen lines" (Task 1's
# own description of this mechanism) can actually implement; `setInterval` is folded in under
# "any timer scheduling a reconnect" for the same reason. If a later task needs a legitimate
# non-runtime timer, that is that task's finding to raise (Constraint 26), not a loophole to
# leave here pre-emptively.
FORBIDDEN_OUTSIDE_RUNTIME: list[tuple[str, re.Pattern[str]]] = [
    ("new WebSocket(", re.compile(r"\bnew\s+WebSocket\s*\(")),
    ("fetch(", re.compile(r"\bfetch\s*\(")),
    ("setTimeout(", re.compile(r"\bsetTimeout\s*\(")),
    ("setInterval(", re.compile(r"\bsetInterval\s*\(")),
]

# `projection/` may not import `react` (Constraint 14) — pure, no React, no IO (spec §5.1).
# `react-dom` is banned for the same reason even though Constraint 14's prose names only
# `react`: the ruling's stated purpose ("no React") plainly covers both halves of the package.
_REACT_IMPORT_RE = re.compile(r"^react(-dom)?(/.*)?$")

_FROM_IMPORT_RE = re.compile(r"\bfrom\s*(['\"])((?:\\.|(?!\1).)*)\1")
_BARE_IMPORT_RE = re.compile(r"\bimport\s*(['\"])((?:\\.|(?!\1).)*)\1")
_DYNAMIC_IMPORT_RE = re.compile(r"\bimport\s*\(\s*(['\"])((?:\\.|(?!\1).)*)\1")


def _strip_comments(source: str) -> str:
    """Removes `//` and `/* */` comments while leaving string/template literal CONTENTS
    untouched, so a `//` inside a URL string (`"wss://…"`) or a stray `/*`-looking sequence
    inside a string is never mistaken for a comment start. A small hand-rolled state machine
    rather than a regex, because a regex cannot track "am I inside a string" across the file.

    One known, accepted gap: a comment-*looking* sequence nested inside a template literal's
    `${…}` interpolation is not stripped, because this function treats the whole backtick span
    as string content rather than parsing the interpolated expression as code. Narrow enough
    (nothing in this codebase's style nests a comment inside an interpolation) to accept rather
    than write a real tokenizer for.
    """
    out: list[str] = []
    i = 0
    n = len(source)
    in_string: str | None = None
    while i < n:
        c = source[i]
        if in_string:
            out.append(c)
            if c == "\\" and i + 1 < n:
                out.append(source[i + 1])
                i += 2
                continue
            if c == in_string:
                in_string = None
            i += 1
            continue
        if c in ("'", '"', "`"):
            in_string = c
            out.append(c)
            i += 1
            continue
        if c == "/" and i + 1 < n and source[i + 1] == "/":
            j = source.find("\n", i)
            if j == -1:
                break
            i = j
            continue
        if c == "/" and i + 1 < n and source[i + 1] == "*":
            j = source.find("*/", i + 2)
            i = (j + 2) if j != -1 else n
            continue
        out.append(c)
        i += 1
    return "".join(out)


def _import_specifiers(comment_stripped_source: str) -> list[str]:
    """Every module specifier a file names: `import … from "x"`, `export … from "x"`, a bare
    `import "x"` side-effect import, and dynamic `import("x")`. Deliberately does not track
    *where* the import statement starts — `from\\s*["']` is, in valid TypeScript, unambiguous:
    the bare identifier `from` immediately followed by a string literal with no operator between
    them cannot appear outside an import/export-from clause, so this needs no lookbehind for the
    statement's start at all."""
    specifiers: list[str] = []
    for pattern in (_FROM_IMPORT_RE, _BARE_IMPORT_RE, _DYNAMIC_IMPORT_RE):
        specifiers.extend(m.group(2) for m in pattern.finditer(comment_stripped_source))
    return specifiers


def _layer_of(path: Path, web_src: Path) -> str | None:
    """Which declared layer `path` lives under, or `None` for a file directly under
    `web/src/` (`main.tsx`, `constants.ts`) — the composition root, exempt from the cross-layer
    rule by construction (Constraint 14's table only ever names the four/five layer
    directories, never `web/src/` itself), and for a path outside `web/src/` entirely."""
    try:
        rel = path.relative_to(web_src)
    except ValueError:
        return None
    if not rel.parts:
        return None
    first = rel.parts[0]
    return first if first in WEB_LAYERS else None


def _resolve_relative_import(importer_file: Path, specifier: str, web_src: Path) -> Path:
    """Lexically joins `specifier` against `importer_file`'s directory and normalizes `..`/`.`
    segments — no filesystem existence check, and deliberately so: a source file routinely omits
    the extension (`./codec` for `codec.ts`), and this only needs to know which LAYER DIRECTORY
    the path lands in, never whether a real file sits there."""
    if specifier.startswith("/"):
        joined = web_src / specifier.lstrip("/")
    else:
        joined = importer_file.parent / specifier
    return Path(os.path.normpath(str(joined)))


def _module_stem_under_layer(resolved: Path, web_src: Path, layer: str) -> str | None:
    """The first path segment of `resolved` under `web_src / layer`, extension stripped —
    `web/src/runtime/store.ts` and a same-target `web/src/runtime/store` specifier both yield
    `"store"`, which is what lets `UI_RUNTIME_ALLOWED_MODULES` be extension-agnostic."""
    try:
        rel = resolved.relative_to(web_src / layer)
    except ValueError:
        return None
    if not rel.parts:
        return None
    first = rel.parts[0]
    suffix = Path(first).suffix
    return first[: -len(suffix)] if suffix else first


def _check_web_layers(web_src: Path) -> tuple[list[str], int]:
    failures: list[str] = []

    if not web_src.is_dir():
        return [f"{web_src}: does not exist"], 0

    # The presence-side half of "declared deliberately": an ACTUAL top-level directory under
    # `web/src/` that is not a key of `WEB_LAYERS` fails. The inverse — `notported/` declared
    # but not yet present — is NOT a failure; see `WEB_LAYERS`'s own comment for why the two
    # are not symmetric here the way `ALLOWED`/`EXTERNAL` are for `crates/`.
    for entry in sorted(web_src.iterdir()):
        if entry.is_dir() and entry.name not in WEB_LAYERS:
            failures.append(f"{entry}: undeclared layer directory — add it to WEB_LAYERS deliberately")

    files_checked = 0
    for path in sorted(web_src.rglob("*")):
        if not path.is_file() or path.suffix not in (".ts", ".tsx"):
            continue
        files_checked += 1
        layer = _layer_of(path, web_src)
        stripped = _strip_comments(path.read_text(encoding="utf-8"))

        if layer != "runtime":
            for label, pattern in FORBIDDEN_OUTSIDE_RUNTIME:
                if pattern.search(stripped):
                    failures.append(f"{path}: `{label}` may appear only under runtime/ (Constraint 14)")

        for specifier in _import_specifiers(stripped):
            if layer == "projection" and _REACT_IMPORT_RE.match(specifier):
                failures.append(f"{path}: projection/ may not import `{specifier}` (Constraint 14)")

            if not (specifier.startswith(".") or specifier.startswith("/")):
                continue  # a bare package specifier -- governed by WEB_EXTERNAL, not WEB_LAYERS

            if layer is None:
                continue  # main.tsx / constants.ts -- the composition root, unrestricted

            resolved = _resolve_relative_import(path, specifier, web_src)
            target_layer = _layer_of(resolved, web_src)
            if target_layer is None or target_layer == layer:
                continue  # outside any declared layer (e.g. "../constants"), or same-layer -- always fine

            if target_layer not in WEB_LAYERS[layer]:
                failures.append(
                    f"{path}: {layer}/ may not import {target_layer}/ "
                    f"(allowed: {sorted(WEB_LAYERS[layer]) or 'none'})"
                )
                continue

            if layer == "ui" and target_layer == "runtime":
                stem = _module_stem_under_layer(resolved, web_src, "runtime")
                if stem not in UI_RUNTIME_ALLOWED_MODULES:
                    failures.append(
                        f"{path}: ui/ may only import runtime/'s read+dispatch API "
                        f"({sorted(UI_RUNTIME_ALLOWED_MODULES)}), not runtime/{stem}"
                    )

    return failures, files_checked


def check_web(web_root: Path) -> tuple[list[str], str]:
    """The `web/` half: `WEB_EXTERNAL` against `web/package.json`, `WEB_LAYERS` (plus the two
    forbidden-identifier rules) against every `.ts`/`.tsx` file under `web/src/`."""
    package_json_path = web_root / "package.json"
    if not package_json_path.is_file():
        return [f"{package_json_path}: does not exist"], ""

    with open(package_json_path, encoding="utf-8") as f:
        package_json = json.load(f)

    failures: list[str] = []
    dep_count = 0
    for section, label in (("dependencies", "dependency"), ("devDependencies", "dev-dependency")):
        declared = WEB_EXTERNAL[section]
        present = set(package_json.get(section) or {})
        dep_count += len(present)
        illegal = present - declared
        for dep in sorted(illegal):
            failures.append(f"web/package.json: illegal {label} on {dep} (allowed: {sorted(declared) or 'none'})")

    layer_failures, files_checked = _check_web_layers(web_root / "src")
    failures.extend(layer_failures)

    summary = f"{dep_count} npm dependencies, {files_checked} source files"
    return failures, summary


def main() -> int:
    root = Path(__file__).resolve().parent.parent

    crate_failures, crate_count = check_crates(root)
    if crate_failures:
        print("crate boundary violations:")
        for f in crate_failures:
            print(f"  - {f}")
    else:
        print(f"crate boundaries OK ({crate_count} crates)")

    web_failures, web_summary = check_web(root / "web")
    if web_failures:
        print("web boundary violations:")
        for f in web_failures:
            print(f"  - {f}")
    else:
        print(f"web boundaries OK ({web_summary})")

    return 1 if (crate_failures or web_failures) else 0


if __name__ == "__main__":
    sys.exit(main())
