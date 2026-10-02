#!/usr/bin/env python3
"""Enforce the crate dependency graph (docs/design.md 4.2), the `web/` import graph
(docs/design/web-client.md §2.4, web-client-plan.md Task 1), and the `electron/` dependency and
identifier rules (docs/design/electron-shell.md §8.2, electron-shell-plan.md Task 1).

Crate boundaries are the architecture's enforcement mechanism: a crate may only
depend on the internal crates listed here. `web/` has no crate boundary — a browser
bundle is one linkage unit — so its half of this script walks `web/package.json` and
`web/src/` instead, the direct TypeScript analogue. `electron/` is a third linkage unit,
policed the same way: `electron/package.json` and `electron/src/`. Run in CI and before
commits. Exit code 0 = clean, 1 = violation.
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
    # vcs depends on no `hephaestus-` crate — not even `events` (diffs.md §1.1's ruling: object
    # ids leave as `String`, paths as `String`, counts as `u32`, and `server` maps them into
    # event bodies; a `vcs` -> `events` edge is a spec defect to raise, not to add). `server`
    # gained the `vcs` edge in diffs-plan.md Task 7 (`ALLOWED["server"]`, below); this row itself
    # stays empty regardless, since it is `vcs`'s own outbound dependencies it lists, not who
    # depends on it.
    "vcs": set(),
    # mcp.md §1.1: a new crate depending on `events` and nothing else. NOT `set()` like `vcs`'s
    # row above, and deliberately so -- `vcs`'s status types are consumed by exactly ONE mapper
    # (`crates/server/src/vcs_map.rs`), so declaring them locally costs nothing. `McpStatus` /
    # `McpStage` / `McpToolDigest` / `McpFingerprint` are consumed by THREE crates -- `tools` at
    # the operations seam (§2.5), `core` at the policy (§6.2), `server` at the journal event
    # (§8) -- and every one of them already depends on `events`. Declaring the vocabulary three
    # times would mean three census-pinned enums and two `vcs_map`-style two-way mapping
    # modules, to protect a boundary that does not exist: `crates/core/src/approver.rs`'s own
    # module doc makes the identical argument for reusing `hephaestus_events::ApprovalDecision`
    # rather than defining a core-local twin -- "Defining a second, core-local enum with the
    # same shape would only add a conversion step ... with no seam it protects." `mcp` may name
    # `events` and no other `hephaestus-` crate: in particular it may NOT name `tools` -- the
    # `McpOperations` impl lives in `server`, which depends on both, exactly as `SandboxedExec`
    # lives in `core` (tools-crate.md §5.3). `ALLOWED["server"]` gains "mcp" in mcp-plan.md
    # Task 11 (see that row's own comment, below).
    "mcp": {"events"},
    # hooks.md §1.1: a new crate depending on `events` and nothing else. NOT `set()` like
    # `vcs`'s row above, for the same reason `mcp`'s row just above is not: the two
    # `JournalEvent` bodies this crate's own runner appends (`HookInvoked`/`HookSettled`,
    # hooks-plan.md Task 7) are built from vocabulary declared ahead of them in
    # `hephaestus_events::hooks` (`HookPoint`/`HookOutcome`/`HookDecision`/`HookHandlerId`, Task
    # 1) — the identical "declare the shared vocabulary in `events`, consume it from here rather
    # than defining a crate-local twin" move `mcp`'s row above already made for
    # `McpStatus`/`McpStage`. `hooks` may name `events` and no other `hephaestus-` crate: in
    # particular it may NOT name `core`, `tools` or `mcp` (hooks-plan.md Global Constraint 4) —
    # not even `mcp`, whose stdio mechanisms this crate re-implements as a copied PATTERN, never
    # an import (hooks.md §1.2). `ALLOWED["server"]` gains "hooks" in hooks-plan.md Task 10 (see
    # that row's own comment, below), not here — `server` is this crate's only internal
    # consumer (hooks-plan.md Global Constraint 5).
    "hooks": {"events"},
    # webfetch.md §7.1: a new crate depending on NO `hephaestus-` crate — `set()` like `vcs`'s row
    # above, and for `vcs`'s reason (diffs.md §1.1): it returns plain owned data (the parsed
    # `FetchUrl`, `Fetched`, the proxy seam's three types), consumed by exactly ONE mapper in
    # `server` (`WebAdapter`, `crates/server/src/web_ops.rs`), so a `fetch` -> `events` edge would
    # protect no boundary. It may NOT name `tools`, for `mcp`'s reason (that row above): the
    # `WebOperations` seam's implementation lives in `server`, which depends on both, exactly as
    # `SandboxedExec` lives in `core` (tools-crate.md §5.3). `ALLOWED["server"]` gains "fetch" in
    # webfetch-plan.md Task 10 (Global Constraint 13), not here — `server` is this crate's only
    # internal consumer.
    "fetch": set(),
    "core": {"events", "providers", "tools", "sandbox"},
    # server gained vcs in diffs-plan.md Task 7 (diffs.md §1.1's ruling): server is the CALLER —
    # it brackets a turn with two `vcs::capture` calls and maps the result into the
    # `WorkspaceSnapshotted` event body (`crates/server/src/vcs_map.rs`) — vcs is the OWNER of
    # git integration, mirroring the `gateway` row's own "it DRIVES ... it does not live inside"
    # phrasing: server drives `vcs::capture`/`vcs::manifest`, it does not absorb git integration
    # into itself.
    # server gained mcp in mcp-plan.md Task 11 (mcp.md §1.1's ruling): server is the CALLER and
    # the LIFETIME OWNER of the one `mcp::Pool` a daemon runs (`crates/server/src/mcp_ops.rs`
    # wraps it as `McpOperations`, `crates/server/src/mcp_pins.rs` wraps it as the on-disk pin
    # store) — mcp is the OWNER of the protocol itself, the identical caller/owner split the
    # vcs row above just made for git integration: server drives `mcp::Pool::roster`/`call`, it
    # does not absorb the JSON-RPC transport into itself. No other row changes (Global
    # Constraint 5): core, tools, providers, sandbox, gateway, tui and cli gain nothing.
    # server gained hooks in hooks-plan.md Task 10 (hooks.md §1.1's ruling): server is the ONLY
    # internal consumer of `hephaestus-hooks` (Global Constraint 5) -- `ServerToolHooks`
    # (crates/server/src/hooks.rs) drives the runner's process/logging primitives, and
    # dispatch.rs dispatches UserPromptSubmit/SessionStart/SessionEnd directly through the same
    # module. cli reaches the config surface only through server's re-export (Task 11), never
    # by naming hephaestus_hooks itself.
    # server gained fetch in webfetch-plan.md Task 10 (webfetch.md §7.1's ruling, Global
    # Constraint 13): server is the CALLER and the ADAPTER — the pin store
    # (`crates/server/src/mcp_pins.rs`) asks `fetch::parse` which scope a URL pins and which pins
    # cover it (Global Constraint 15: the one parser), and `WebAdapter`
    # (`crates/server/src/web_ops.rs`, Task 11) wraps `fetch::Fetcher` as `WebOperations` — fetch
    # is the OWNER of the network edge (the URL parser, the SSRF guard, the HTTP client, the
    # converter), the identical caller/owner split the vcs, mcp and hooks lines above already
    # made: server drives `fetch::parse`/`Fetcher::fetch`, it does not absorb the network edge
    # into itself. No other row changes (Global Constraint 13): core and tools stay ignorant of
    # the crate — the seam is `tools::WebOperations`, implemented here — and cli reaches the
    # proxy seam only through server's re-export (Task 11), never by naming hephaestus_fetch.
    "server": {"core", "protocol", "events", "vcs", "mcp", "hooks", "fetch"},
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
    # The second crate in the workspace, after `sandbox`, with an empty external row
    # (diffs.md §1.3's ruling). Not `gix`, not `git2`, not `similar`, not `tempfile`, not
    # `wait-timeout`: `vcs` drives the `git` binary as a blocking child process instead of
    # taking a Rust dependency on any of them, because the reference implementation is already
    # installed on the host and is the exact program the user's own `git diff` runs. WHAT THE
    # EMPTY ROW COSTS: a runtime dependency on `git` being on `PATH` — answered by
    # `VcsStatus::GitUnavailable`, a reported value (Global Constraint 17), never a build
    # failure or a panic. Compare `gateway`'s `tungstenite` row below, priced the opposite way
    # for the opposite reason: that crate is the one a browser can reach.
    "vcs": set(),
    # mcp.md §1.3 argues each of these three, and refuses the rest by name. `serde`/`serde_json`:
    # the MCP wire IS JSON-RPC 2.0 JSON, and `serde_json::Map` is `BTreeMap`-backed, which is
    # what makes §2.6's schema re-serialization deterministic without a `preserve_order`
    # feature -- the same property `tools-crate.md` §3 already leans on. `ureq`: this crate's
    # HTTP transport (§3.3) is a SECOND CONSUMER of `EXTERNAL["providers"]`'s existing `ureq`
    # row above (pinned `3.4`, already justified there), not a new tree in the workspace -- the
    # rejected alternative was an `ALLOWED["mcp"] = {"providers"}` edge instead, which would tie
    # the MCP client to the model-dialect crate for no shared behaviour. `rmcp` -- the reference
    # Rust MCP client, and what codex uses -- is REFUSED BY NAME: it is tokio-based, and
    # CLAUDE.md's no-async-runtime invariant is not negotiable per crate (Global Constraint 1;
    # dossier §5). Nothing else, ever: no `sha2` (this crate produces the fingerprint's
    # canonical BYTES only -- `server` hashes them with the `sha2` it already has, §6.3), no
    # `jsonschema`/`schemars` (§2.6 rules out schema validation and rewriting), no `tempfile`,
    # no `wait-timeout` (the stdio timeout is hand-rolled `try_wait` polling, Global
    # Constraint 1).
    "mcp": {"serde", "serde_json", "ureq"},
    # hooks-plan.md Global Constraint 3: `serde`/`serde_json` and NOTHING else, ever. Two names
    # are refused BY NAME, both cited so a future task cannot reintroduce either quietly: no
    # `regex` -- the matcher grammar (exact name, `*`, `|`-alternation, everything else warned
    # once and never matching -- hooks.md §5.1) is a hand-written splitter doing three jobs in
    # about thirty lines, not a crate; no `wait-timeout` -- the hook subprocess timeout is
    # hand-rolled `try_wait` polling, copied as a PATTERN from `crates/mcp/src/stdio.rs` and
    # never imported (`ALLOWED["hooks"]` forbids naming `mcp` at all), the identical discipline
    # `EXTERNAL["mcp"]`'s own row above already applies to itself for the same
    # no-async-runtime reason (Global Constraint 1). No `shlex`, no `tempfile` either -- the
    # argv split's quote-stripping is hand-written too (hooks-plan.md Global Constraint 3).
    "hooks": {"serde", "serde_json"},
    # webfetch.md §7.3: `ureq` and NOTHING else, ever. This crate is a THIRD CONSUMER of the
    # workspace's `ureq` 3.4 (`providers`' and `mcp`'s rows above), not a new tree: the same
    # lockfile entry, the same rustls and gzip, so `Cargo.lock` gains exactly one package, the
    # member itself. DEFAULT FEATURES ONLY (webfetch-plan.md Global Constraint 14): Cargo unifies
    # features across the workspace, so `charset`, `cookies`, `socks-proxy`, `json`, `brotli` or
    # `platform-verifier` enabled here would change what `providers` and `mcp` link too
    # (`encoding_rs`, `cookie_store` or a SOCKS stack in every crate). This script reads manifests
    # and cannot see features, so the rule is recorded HERE, in the map, rather than being
    # invisible. Refused BY NAME, each argued in webfetch.md §7.3 so a later task cannot
    # reintroduce one quietly: `url` and `idna` (the parser is hand-written, §7.5, and IDN is
    # refused rather than converted, §3.6); `html5ever`, `htmd`, `html2md`, `html2text`, `scraper`
    # and `lol_html` (the converter is a hand-written single-pass tokenizer, §7.4); `regex`
    # (hooks' precedent: the converter is a state machine, not patterns); `encoding_rs` (two
    # charsets by table, the rest refused, §3.4); `tokio` and `reqwest` (CLAUDE.md's
    # no-async-runtime invariant — `ureq` is the blocking client the workspace already chose).
    # No `serde`/`serde_json` either: nothing in this crate is JSON.
    "fetch": {"ureq"},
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
    # `lucide-react` (ui-mac-native-plan.md D4, the macOS-native restyle): the prior design
    # grammar's "no emoji, no icon library, Unicode glyphs only" line is superseded by this
    # entry -- Claude Dark's zero-icon-set choice does not survive the restyle. Pinned exact
    # (`0.564.0`, Constraint 11) rather than a caret range: provenance is t3code's own
    # `pnpm-lock.yaml` resolving the same version, and hermes-agent's web also uses lucide, so
    # this is a corpus-converged pin, not a guess. Imported ONLY through `web/src/ui/icons.ts` --
    # no other file under `web/src` may name `lucide-react` directly (enforced by
    # `LUCIDE_ONLY_IMPORTER` in `_check_web_layers`), the identical "one seam" discipline this
    # map's own `anser` row documents for `projection/ansi.ts`.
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
        "lucide-react",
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

# ui-mac-native-plan.md decision 4 (electron-shell.md §5.2 amendment, 2026-10-01): the page may
# read the Window Controls Overlay CSS environment variables (`env(titlebar-area-x, 0px)` and
# friends) -- a layout fact, identical for an installed PWA, and already how `electron/src/
# chrome.js`'s window chrome reserves the traffic-light gap -- but must NEVER call the JS API,
# `navigator.windowControlsOverlay`: reading whether an overlay host granted one is reading which
# host the page is running in, which electron-shell.md §5.2's amendment and §1.3 item 3 both
# forbid ("The client cannot tell, and must not ask, which host it is in"). Unlike
# `FORBIDDEN_OUTSIDE_RUNTIME` above, there is no layer where calling this API would be correct, so
# it is checked across the whole of `web/src/`, not merely outside `runtime/`.
FORBIDDEN_ANYWHERE_IN_WEB: list[tuple[str, re.Pattern[str]]] = [
    ("windowControlsOverlay", re.compile(r"\bwindowControlsOverlay\b")),
]

# ui-mac-native-plan.md D4 (the macOS-native restyle's icon set): `lucide-react` is imported from
# exactly ONE file, `web/src/ui/icons.ts`, which re-exports each icon under a semantic `Icon*`
# alias -- so a future icon swap (another lucide name, or another library entirely) touches that
# one file and never a component. `WEB_EXTERNAL`'s `lucide-react` row only says the package MAY
# be a dependency; it says nothing about WHICH file may name it, so this is the rule that turns
# D4's "all lucide imports go through a single `ui/icons.ts`" from a convention into a check. It
# matches the bare package and any subpath (`lucide-react/dynamic`, `lucide-react/icons/...`),
# type-only imports included: a component that wants lucide's `LucideIcon` type takes a re-export
# from `icons.ts` like everything else. The one exempt file is named by its path under
# `web/src/`, POSIX-style, so the rule reads the same on any platform.
_LUCIDE_IMPORT_RE = re.compile(r"^lucide-react(/.*)?$")
LUCIDE_ONLY_IMPORTER = "ui/icons.ts"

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

        for label, pattern in FORBIDDEN_ANYWHERE_IN_WEB:
            if pattern.search(stripped):
                failures.append(
                    f"{path}: `{label}` is forbidden anywhere under web/src/ (electron-shell.md "
                    "§5.2: the page may read the WCO CSS env vars but must never call "
                    "navigator.windowControlsOverlay -- that would be host detection)"
                )

        rel_posix = path.relative_to(web_src).as_posix()
        for specifier in _import_specifiers(stripped):
            if layer == "projection" and _REACT_IMPORT_RE.match(specifier):
                failures.append(f"{path}: projection/ may not import `{specifier}` (Constraint 14)")

            if _LUCIDE_IMPORT_RE.match(specifier) and rel_posix != LUCIDE_ONLY_IMPORTER:
                failures.append(
                    f"{path}: imports `{specifier}`, but only web/src/{LUCIDE_ONLY_IMPORTER} may import "
                    "lucide-react (ui-mac-native-plan.md D4: one seam, so an icon swap touches one "
                    "file) -- re-export the icon from icons.ts under an Icon* alias and import that"
                )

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
    forbidden-identifier rules and the one-importer rule for `lucide-react`) against every
    `.ts`/`.tsx` file under `web/src/`."""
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


# ---------------------------------------------------------------------------------------------
# The `electron/` half (electron-shell-plan.md Task 1; docs/design/electron-shell.md §8.2).
#
# `electron/` is a THIRD linkage unit beside `crates/` (a Cargo workspace) and `web/` (a browser
# bundle) — a Node/Electron main process with its own `package.json` and its own small `src/`
# tree. `ELECTRON_EXTERNAL` reads `electron/package.json` the way `WEB_EXTERNAL` reads
# `web/package.json`; `ELECTRON_FORBIDDEN` is a literal-string scan over `electron/src/**/*.js`,
# the direct analogue of `WEB_LAYERS`'s `FORBIDDEN_OUTSIDE_RUNTIME` regex scan; the import rule
# below is the direct analogue of `WEB_LAYERS` itself, narrowed to one edge — `electron/src/` may
# never resolve an import into `web/` — because `electron/src/` is a handful of files with no
# interesting internal graph of its own (spec §8.2's own "why identifiers and not a layer map").
# Both maps are edited deliberately in the same commit as any change that needs them, exactly
# like `ALLOWED`/`EXTERNAL` and `WEB_EXTERNAL`/`WEB_LAYERS` above.
# ---------------------------------------------------------------------------------------------

# The allowed npm dependencies, split `dependencies` / `devDependencies` — the direct analogue of
# `WEB_EXTERNAL`. `dependencies` is declared EMPTY, deliberately: Global Constraint 9 / spec §7 is
# that the main process ships with NO runtime dependency at all, so this map's empty set is the
# enforcement mechanism that makes "not in v1" (no updater, no store, no tray helper, no PTY)
# enforced rather than merely asserted — adding one means editing this set in the same commit as
# a justification comment, exactly the discipline the Rust `EXTERNAL` map's `tungstenite` entry
# sets at length. `devDependencies` were the four Task 1 (electron-shell-plan.md) installs, each
# pinned exactly (Constraint 11) in `electron/package.json`: `electron` at the latest concrete
# 42.x release (major 42 is the corpus convergence — gui.md §2.2, matching Claude.app 42.9.2 and
# opencode 42), and `@playwright/test`/`typescript`/`@types/node` at the SAME versions
# `web/package.json` already pins — one version of each shared tool in the repository, not a
# second one drifting alongside it. Electron ships its own TypeScript definitions, so there is no
# `@types/electron` row (spec §8.2). `electron-builder` is the fifth, added by mac-app.md's own
# Task 1 (see the entry's own comment below).
ELECTRON_EXTERNAL: dict[str, set[str]] = {
    "dependencies": set(),
    "devDependencies": {
        "electron", "@playwright/test", "typescript", "@types/node",
        "electron-builder",  # NEW — mac-app.md §1.1: packages the .app; build-time only,
                              # never imported by electron/src/*.js, never inside the bundle.
    },
}

# Seven strings, each the literal negation of a ruling above — spec §8.2's table, verbatim.
# `nodeIntegration: true` / `contextIsolation: false` / `sandbox: false` / `webSecurity: false` /
# `webviewTag` negate §5.1's `webPreferences` flags (`webviewTag` has no boolean form in the
# table — the identifier's mere PRESENCE is what §5.1 forbids, since `window.js` never sets it at
# all); `registerSchemesAsPrivileged` negates §1.1's custom-scheme route in one call;
# `Access-Control-Allow-Origin` negates §3.3/§5.6's "the shell must never rewrite a header to
# satisfy the fence".
ELECTRON_FORBIDDEN: list[tuple[str, str]] = [
    ("nodeIntegration: true", "§5.1 (the shell renders untrusted model output; no Node in the renderer)"),
    ("contextIsolation: false", "§5.1 (the renderer's world stays isolated from the main/preload world)"),
    ("sandbox: false", "§5.1 (the renderer keeps Chromium's OS-level sandbox)"),
    ("webSecurity: false", "§5.1 (same-origin and mixed-content checks stay on)"),
    ("webviewTag", "§5.1 (no second, less-sandboxed content surface)"),
    ("registerSchemesAsPrivileged", "§1.1 (no custom scheme — the daemon's own http origin is the only origin)"),
    ("Access-Control-Allow-Origin", "§3.3, §5.6 (the shell must never rewrite a header to satisfy the fence)"),
]


def _check_electron(electron_root: Path, web_root: Path) -> tuple[list[str], str]:
    """The `electron/` half: `ELECTRON_EXTERNAL` against `electron/package.json`,
    `ELECTRON_FORBIDDEN` and the `web/`-import rule against every `.js` file under
    `electron/src/`. Reuses `_strip_comments`/`_import_specifiers`/`_resolve_relative_import`
    from the `web/` half above — both scans are the identical mechanism over a different tree,
    and a future comment naming `webviewTag` or `webSecurity` while explaining why `window.js`
    leaves them at their defaults (spec's own instruction to Task 3) must not itself trip the
    forbidden-identifier scan, which is exactly what stripping comments first prevents."""
    package_json_path = electron_root / "package.json"
    if not package_json_path.is_file():
        return [f"{package_json_path}: does not exist"], ""

    with open(package_json_path, encoding="utf-8") as f:
        package_json = json.load(f)

    failures: list[str] = []
    dep_count = 0
    for section, label in (("dependencies", "dependency"), ("devDependencies", "dev-dependency")):
        declared = ELECTRON_EXTERNAL[section]
        present = set(package_json.get(section) or {})
        dep_count += len(present)
        illegal = present - declared
        for dep in sorted(illegal):
            failures.append(
                f"electron/package.json: illegal {label} on {dep} (allowed: {sorted(declared) or 'none'})"
            )

    src = electron_root / "src"
    files_checked = 0
    if src.is_dir():
        for path in sorted(src.rglob("*.js")):
            if not path.is_file():
                continue
            files_checked += 1
            stripped = _strip_comments(path.read_text(encoding="utf-8"))

            for identifier, ruling in ELECTRON_FORBIDDEN:
                if identifier in stripped:
                    failures.append(f"{path}: `{identifier}` is forbidden ({ruling})")

            for specifier in _import_specifiers(stripped):
                if not (specifier.startswith(".") or specifier.startswith("/")):
                    continue  # a bare package specifier -- governed by ELECTRON_EXTERNAL, not this rule
                resolved = _resolve_relative_import(path, specifier, electron_root.parent)
                try:
                    resolved.relative_to(web_root)
                except ValueError:
                    continue  # does not resolve into web/
                failures.append(
                    f"{path}: import of `{specifier}` resolves into web/ "
                    "(electron/src/ may not import from web/ -- Constraint 5, spec §1.3 item 2)"
                )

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

    electron_failures, electron_summary = _check_electron(root / "electron", root / "web")
    if electron_failures:
        print("electron boundary violations:")
        for f in electron_failures:
            print(f"  - {f}")
    else:
        print(f"electron boundaries OK ({electron_summary})")

    return 1 if (crate_failures or web_failures or electron_failures) else 0


if __name__ == "__main__":
    sys.exit(main())
