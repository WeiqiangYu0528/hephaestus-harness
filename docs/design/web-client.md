# `web` — Design Spec

The React client: the third consumer of the client protocol, the first one that is not written
in Rust, and — per [docs/design/gui.md](gui.md) §1.1 — the one that becomes **the primary human
surface**.

Binding parent decisions: **[gui.md](gui.md)** in full (this spec implements its decision
record and does not re-open it; objections are collected in §12 rather than acted on),
[docs/design.md](../design.md) 2.2 (core-as-service), 4.4 (linear session UX), 2.7 (the frozen
preamble and cache-prefix stability), 1.7 (additions must earn their place).
Builds on **[docs/design/server-crate.md](server-crate.md)** §5 (envelope, handshake, methods,
notifications, errors, `ContextView`), §6.2 (subscriptions: historical events first, then live,
no gap and no duplicate) and §6.4 (the control-frame split), and on
**[docs/design/tui-crate.md](tui-crate.md)**, whose §5 v2 rulings this client ports rather than
rediscovers — *its v1 UX was built and rejected on first real use, and §5 records why.*

The `gateway` crate — listener, auth, embedded assets — is specced separately. §2.3 states only
the contract this client needs from it, in both directions.

Status: **implemented** (gui.md §8 item 5, landed 2026-08-30; item 7's client half and the
`GET /blob/{hash}` accelerator landed the same day — §11.3). Every objection in
[§12](#12-objections) is closed; [§13](#13-open-questions)'s Q1 and Q7 are struck and Q2–Q6, Q8
carry their disposition. §4.2's build-stamp comparison is **ruled** (maintainer, 2026-08-30, batch
G3) — the section below records the ruling and the `build_id` field it added. §13 Q5's
fatal-and-reload *shape* is **ruled** as well (maintainer, 2026-08-30, batch G4): the blocked state
with a manual reload prompt is confirmed as shipped, and §4.2 and §13 Q5 both carry it. **Nothing
in this spec is now awaiting a ruling with code depending on it** — which was the standing
condition both items were held under. Sections amended after the fact carry a dated parenthetical
rather than being silently rewritten.

---

## 1. What this client is for

The TUI's job (tui-crate.md §1) was to prove the protocol is client-agnostic *within Rust*. This
client's job is the harder half of the same claim: **the protocol survives a consumer in another
language, with no exhaustiveness checking, no `Send` bounds, no crate boundaries, and a renderer
that can re-render sixty times a second.** gui.md §4.1 rules that the client projects — the
server streams raw events and the browser rebuilds the chat view, exactly as `crates/tui/src/chat.rs`
does — so the projection thesis is being asserted twice, in two languages, over one log.

Three things follow, and they shape every ruling below:

1. **The client is wire-only.** It never assumes colocation with the server, never reads the
   filesystem, never shells out, never opens a database. This is stricter than the TUI's
   position: the TUI *is* colocated and merely declines to depend on `server` (tui-crate.md
   §2.1). A browser has no choice, which turns a discipline into a property. Two consequences
   surface immediately and are dealt with honestly in §6.1: the client has no cwd and no model
   roster, and both are inputs `session/create` demands.
2. **The safety properties that Rust's type system enforces for the TUI must be re-established
   by other mechanisms.** "No wildcard match arms on `SurfaceEvent`" (CLAUDE.md) is a compiler
   guarantee in Rust and a *convention* in TypeScript unless something is built. §3.3 builds it.
3. **Capability gating binds both directions.** A control is rendered only when its capability
   is served, and a prompt is accepted only from a server that advertised it. The second half
   was a real review finding on the TUI (tui-crate.md §10, `crates/tui/src/app.rs:970-976`) and
   is restated as a hard rule in §7.4.

The parent invariants that reach this crate are restated because a browser is where each is
most tempting to bend: **determinism** (no iteration-order dependence reaching a rendered
string), **honesty over convenience** (an unserved capability gets no affordance and no
placeholder; an unknown fact is not fabricated), **constants cite provenance** (every backoff,
timeout and threshold in §4.4 names the harness or incident it came from), and **version gates
fail closed** — one pinned protocol version, no N-1 window, a mismatch typed and fatal, never a
panic and never lenient decoding (§4.2).

---

## 2. Where the code lives

### 2.1 The directory, and why it is not a crate

> **Ruling: `web/` sits beside `crates/`, is not a Cargo workspace member, and is not a crate.
> The `gateway` binary embeds its build output; nothing in the Rust workspace depends on its
> source.**

gui.md §2.4 already rules the location and the embedding. What this spec adds is the *shape* of
the dependency: `gateway` depends on a **directory of built files**, not on a build system. The
Rust build must never invoke `npm`. A `build.rs` that shells out to a JavaScript toolchain makes
`cargo test --workspace` — CLAUDE.md's gate — depend on Node being installed, on a network for
the first install, and on a lockfile resolving identically on two machines. It also makes the
boundary between the two languages a *build-time* coupling, which is the one kind this workspace
has consistently refused (tui-crate.md §2's feature-flag rejection is the same argument).

| Option | Verdict |
|---|---|
| `web/` as a Cargo workspace member with a `build.rs` that runs Vite | **Rejected.** Makes `cargo test --workspace` require Node; makes a Rust-only change fail on a JavaScript toolchain problem; and hides the JS dependency graph from `check_boundaries.py` behind a shell-out. |
| A separate repository for the web client | **Rejected.** gui.md §2.4's whole point is one artifact and one version. Two repositories means a version-skew matrix and a second place for the generated types (§3) to go stale. |
| `web/` inside `crates/gateway/` | **Rejected.** It is not gateway source; the TUI-equivalent would be putting `ratatui` widgets in `cli`. Beside `crates/`, at the workspace root, states what it is: a peer client. |
| **`web/` beside `crates/`, built independently, embedded as artifacts** | **Chosen.** Two toolchains, two commands, one artifact. The only coupling is a directory path and a generated type tree, both of which are checked (§2.3, §3.2). |

### 2.2 Toolchain

React 19 + Vite + Tailwind + TypeScript, per gui.md §2.5. Beyond that:

- **Package manager: `npm`, with `package-lock.json` committed.** Provenance: this repo commits
  `Cargo.lock`; the lockfile is the same discipline in the other language, and `npm` is the one
  package manager that needs no additional binary installed. `pnpm` and `bun` were considered
  and rejected as a second thing to install and version for a benefit (install speed) that a
  one-developer repository does not collect.
- **Test runner: Vitest** (layer 1, §10) and **Playwright** (layer 2, §10, per gui.md §4.7).
- **Type checking is a gate, not an editor feature**: `tsc --noEmit` with `strict`,
  `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, and `noImplicitReturns`. §3.3's
  exhaustiveness mechanism depends on all four; without `strict` the `never` assertion silently
  accepts `any`.
- **No state-management library, no data-fetching library, no component library.** §5.1 rules
  why. Tailwind is the one styling dependency, per gui.md §2.5.
- **One command runs everything the way `cargo test --workspace` does**: `npm run check` =
  `tsc --noEmit && eslint && vitest run`. Playwright is `npm run e2e`, separate because it needs
  a built daemon.

### 2.3 The build contract with `gateway`

Stated as a two-way contract so the gateway spec can be written against it without either side
guessing.

**What `web` produces:**

| Item | Value |
|---|---|
| Build command | `npm run build`, run from `web/` |
| Output root | `web/dist/` — the embed root, containing `index.html` and `assets/` |
| Entry document | `web/dist/index.html`; every asset it references is content-hashed by Vite |
| Build stamp | `web/dist/build-id` — one line, **deterministic**: `<short-rev>` when `web/` is clean, `<short-rev>-dirty.<12 hex>` when it is not. Also compiled into the bundle via `import.meta.env.VITE_BUILD_ID`. Computed in exactly one place, `web/scripts/build-id.mjs`, whose header comment is authoritative |

*(Amended 2026-08-30: this row read "the short git rev plus the Vite build timestamp." The
timestamp made **every** `npm run build` emit byte-different `dist/` files;
`crates/gateway/build.rs` embeds those bytes at compile time, so every Playwright run's
`globalSetup` build invalidated `hephaestus-gateway`, and with it `cli` and every dependent test
binary — turning the next `cargo test --workspace` into a 20+ minute rebuild. Measured in this
repo, 2026-08-30. With the deterministic stamp, plus `web/tests/global-setup.ts` skipping the
build when `dist/build-id` already equals `computeBuildId()`, two consecutive builds are
byte-identical and a warm `npm run e2e` runs in ~3 s. The stamp still identifies the bundle
exactly — any `web/` source change produces a new one, and a real rebuild. **Freshness by wall
clock is gone by design**, and §4.2's staleness banner is unaffected: it compares the daemon's own
`server_version` across reconnects, never this stamp. The reasoning lives at the top of
`web/scripts/build-id.mjs` and is not restated here.)*

**What `gateway` must provide:**

1. **The same origin serves both.** The WebSocket endpoint and the static bundle are on one
   listener (gui.md §2.4). No CORS, no second port.
2. **A single, fixed WebSocket path.** The client derives its socket URL from
   `document.location` alone — scheme `ws:`/`wss:` mirroring `http:`/`https:`, same host, same
   port, path `/rpc`. **The client never reads a host, port, or endpoint from configuration or
   from an environment variable.** That is what makes the dev and embedded cases identical code
   (below) and what makes gui.md §3.1's "remote later is a listener change, not a redesign"
   true on this side of the wire.

   > **…and not from an injected global.** *(Amended 2026-08-31, electron-shell-plan.md
   > Amendment 3.)* The rule holds in every host the bundle runs in. A desktop shell that
   > supplied the endpoint or the credential through a preload bridge would satisfy the letter of
   > "no configuration, no environment variable" and break the rule's purpose, which is that
   > **one build behaves identically everywhere**. `electron-shell.md` §1.3 item 3 states the
   > same constraint from the shell's side and §5.2 removes the carrier entirely: the shell
   > registers no preload script, so there is no bridge to read.
3. **SPA fallback on unmatched `GET`, but never on `/rpc`.** Any path that is not an asset and
   not the socket returns `index.html`, so a deep link reloads.
4. **Hashed assets are served immutable; everything else, `index.html` included, is
   revalidated on every load** (`Cache-Control: no-cache` — gateway-crate.md §7.4). Vite's
   content hashing is what makes the first half safe; the second half is what stops a tab from
   pinning last week's entry document against this week's daemon (§4.2's build-stamp banner is
   the backstop, not the mechanism).
5. **A missing `web/dist` never produces a binary that silently serves nothing.**
   `gateway-crate.md` §7.2 rules the resolution this spec asked for and improves on it: the
   embed table is simply empty, the binary still builds — because `cargo test --workspace` is
   the gate and no other crate requires Node — and `GET /` answers **`503` with a plain-text
   body naming the build command**. That is the honest half-true state §8 asks for, at no cost
   to the Rust-only workflow, and this spec defers to it.
6. **`GET /blob/{hash}` on the same origin, behind the same auth fence** — not needed in v1, but
   named now because gui.md §7.2 puts image bytes in a BLOB table rather than on the wire, so
   the day `ContentBlock::Image` lands the client needs exactly this one route and nothing else
   (§11.3).
7. **The test daemon prints one machine-readable line on listen** —
   `{"listening":"127.0.0.1:PORT","secret":"…"}` on stdout — so §10's Playwright harness can
   attach to an ephemeral port without reading the user's real registry file. This is a property
   of `crates/gateway/examples/scripted_daemon.rs` (§10.2), **not** of `hephaestus serve`: the
   shipped daemon publishes its endpoint through the registry (gateway-crate.md §6) and its
   secret through `hephaestus gui`'s URL fragment (gateway-crate.md §5.6), and a second
   credential channel on stdout would be a second threat model for one harness's convenience.
   *(Amendment 5, applied 2026-08-30. Implemented at `crates/gateway/examples/scripted_daemon.rs`
   and read by `web/tests/harness.ts`; `hephaestus serve` was not changed.)*

**Dev versus embedded.** There is no switch in client code.

> **Ruling: the daemon serves the built bundle in development too, and the client does not
> branch.** `hephaestus serve --assets web/dist` (gateway-crate.md §7.5) serves the Vite output
> from disk on the daemon's own origin, so the client's URL derivation is identical in
> development and embedded, and the embedded path is exercised by every line of code the dev
> path exercises. `vite dev` with a `/rpc` proxy remains available for HMR and is a convenience,
> not a contract: nothing is tested through it, because making the fence's behaviour depend on a
> proxy's `changeOrigin` default is exactly the third-party dependence gateway-crate.md §7.5
> refuses. The rejected alternative in both worlds is unchanged: an
> `if (import.meta.env.DEV)` in the connection runtime choosing a hardcoded `localhost:PORT` is
> one line, and it is the line that makes production the only untested configuration.

*(Amendment 2, applied 2026-08-30. This replaced a "the dev server proxies" ruling that
contradicted gateway-crate.md §7.5. §10.2's Playwright suite already ran the embedded bundle, so
no test regressed; `scripted_daemon` accepts `--assets DIR` for the same reason.)*

**Credential delivery — settled, and the client's half is the stricter one.** gui.md §6.1 ruled
a random per-boot secret "written to the registry, read by clients"; a browser cannot read a
registry file, and the mechanism is now gateway-crate.md §5.6's: `hephaestus gui` prints
`http://127.0.0.1:PORT/#k=<64 hex>` and hands it to `open`, and the secret rides a **URL
fragment**, which never reaches the server, never lands in an access log, and never rides a
`Referer`.

> **Ruling: the secret is read from `location.hash`, held in a module variable for the lifetime
> of the page, and the hash is cleared with `history.replaceState` before the first render. It
> is never written to any web-storage API.** The client reads no file and prompts for no
> password. `sessionStorage` — which gateway-crate.md §5.6 originally named — is **struck**: it
> is readable by any script on the origin for the tab's lifetime, including a future defect in
> our own bundle, and the stricter rule wins. The cost is one extra `hephaestus gui` after a
> manual reload; the benefit is that the credential has no persistence surface at all.

*(Amendment 1, applied 2026-08-30 to **both** specs — this ruling and gateway-crate.md §5.6's
third consequence. Implemented at `web/src/runtime/secret.ts`, with
`web/src/runtime/secret.test.ts`'s "never writes to localStorage or sessionStorage" pinning it.
This closes §12.6 and §13 Q7.)*

*(Amended 2026-10-04, for the project button of §6.2. The fragment now has **two** valid shapes,
`#k=<64 hex>` and `#k=<64 hex>&project-menu=1`. The Mac app appends the suffix to the URL it loads.
The gateway never emits it, so `hephaestus gui` and a plain browser never carry it. It is a flag,
not a credential: it holds no secret and no path, and it means one thing — "this window can show a
native project menu". The parse is as strict as before. Any other shape reads as "no secret" and
the hash is left alone: `&project-menu=0`, a different order, an extra parameter, upper-case hex, a
short key. Both valid shapes are stripped whole on the first read. `runtime/secret.ts` exposes the
flag as `projectMenuOffered()`, and whichever of it and `readSecret()` runs first does the one read
and the one strip. electron-shell.md §5.2's amendment of the same date is the shell's half.)*

### 2.4 What replaces the boundary map

`scripts/check_boundaries.py` globs `(root / "crates").glob("*/Cargo.toml")`
(`scripts/check_boundaries.py:87`). **`web/` is invisible to it.** design.md 4.2 makes boundaries
the architecture's enforcement mechanism, and tui-crate.md §2 refused a feature flag on the
grounds that "making them conditional makes them decorative." Leaving an entire client outside
them is the same failure by omission.

> **Ruling: `scripts/check_boundaries.py` gains a second half that reads `web/package.json` and
> `web/src/`, so the command CLAUDE.md already names — `python3 scripts/check_boundaries.py` —
> polices every language in the repository. Two new maps, edited deliberately in the same commit
> as any change that needs them, exactly like `ALLOWED` and `EXTERNAL`.**
>
> *(Amended 2026-08-31, `electron-shell-plan.md` Amendment 4: the script gained a **third** half
> with gui.md §8 item 10 — `ELECTRON_EXTERNAL` and `ELECTRON_FORBIDDEN` over `electron/`,
> specified in `electron-shell.md` §8.2. The discipline is unchanged and the argument is this
> section's own; only the count moved. `electron/`'s half has no layer map, which that section
> records as declined with its trigger.)*

**`WEB_EXTERNAL`** — the allowed npm dependencies, split `dependencies` / `devDependencies`, the
direct analogue of `EXTERNAL` (`check_boundaries.py:54`). An undeclared package fails the check.
This is the rule that keeps a transitive UI-kit or a state library from arriving as a
convenience.

**`WEB_LAYERS`** — the import graph inside `web/src/`, because TypeScript has no crate boundary
and a browser bundle is one linkage unit:

| Layer | May import | Exists to |
|---|---|---|
| `wire/` | nothing local (generated types + the frame codec) | be the only place a wire shape is named |
| `projection/` | `wire/` | be the chat projection and the sanitizer — pure, no React, no IO |
| `runtime/` | `wire/`, `projection/` | own the socket, the slot, the supervisor, the store |
| `ui/` | `wire/` (types only), `projection/` (types only), `runtime/` (the store's read+dispatch API), `notported/` | render |
| `notported/` | nothing local except its own generated file | be the parity table (§9), importable by `ui/` for the shortcut sheet |

*(Amendment 8, applied 2026-08-30: §9 introduces `web/src/notported/` and this table did not
mention it — a layer map with an unlisted directory is a map with a hole.
`scripts/check_boundaries.py`'s `WEB_LAYERS` carries both rows.)*

Two forbidden-identifier rules ride along, because a layer map alone does not stop a component
from doing the wrong thing inside its own layer: **`new WebSocket`, `fetch(`, `setTimeout` used
for retry, and any timer scheduling a reconnect may appear only under `runtime/`**; and
**`projection/` may not import from `react`.** The first is the rule every studied harness with
a shared client runtime states in prose and none of them enforces — t3code says it twice
(`../t3code/docs/internals/connection-runtime.md:39-40`, "React components do not create
connections, transports, retry loops, or RPC clients"; `docs/internals/overview.md:58-59`) and
its own custom lint plugin registers four rules, none of them this one
(`../t3code/oxlint-plugin-t3code/index.ts:12-17`). Making it a check is a small, cheap
improvement on the best prior art in the corpus.

| Option | Verdict |
|---|---|
| Leave `web/` unpoliced; rely on review | **Rejected.** It is the exact drift `check_boundaries.py` exists to prevent, and a bundler will happily link anything. |
| A separate `web/scripts/check-deps.mjs` | **Rejected.** Two commands means one of them is the one people forget. CLAUDE.md names one boundary command; keep it one. |
| `eslint-plugin-boundaries` for the layer map | **Rejected as the primary mechanism** — it is a dependency that must itself be in `WEB_EXTERNAL`, and its config is a second place the map lives. The Python script already walks files; walking `import` statements is a dozen lines. (An ESLint rule may still be added later as an editor affordance; the check is the authority.) |
| **One script, two maps, both languages** | **Chosen.** One discipline, one failure message, one place to edit deliberately. |

**One honest limit of the walker, recorded as a hardening candidate rather than left implicit.**
`ui/`'s row says it may import from `wire/` and `projection/` **types only**, and the check
cannot mechanically enforce the "types only" half: it walks `import` statements as text, and
distinguishing `import type { X }` from a value import that happens to be used only in a type
position needs the type checker, not a line scanner. What *is* enforced is the edge — `ui/` may
not import `runtime/`'s internals, and no layer may import upward — plus the forbidden-identifier
rules, which are the ones that actually stop a component from opening a socket. Tightening the
"types only" half would mean either an ESLint rule with type information (a dependency, and a
second place the map lives — the objection this table already made) or a `tsc`-driven check.
Recorded so the gap is a known cost, not a surprise.

---

## 3. The generated type contract

gui.md §4.2 rules it: types generated from Rust via `ts-rs`, output committed, with a drift
test — *"the TUI's 'no wildcard match arms on `SurfaceEvent`' invariant, ported across the
language boundary by the only mechanism available."* Provenance: codex ships
`codex app-server generate-ts --out DIR` producing a TypeScript SDK matching the exact binary
version. This section says which types, where, how the drift test works, and — the part that is
not solved by generation alone — how TypeScript gets exhaustiveness.

### 3.1 What is exported

Everything the client can receive or send, transitively closed. Naming the roots:

**From `protocol`** — the whole client API surface: `ClientMessage`, `ServerMessage`,
`JsonRpcResponse`, `JsonRpcNotification`, `Outcome`, `RequestId`, `Request` — **every variant of
`Request`, whatever the census currently holds** (`Request::METHODS`,
`crates/protocol/src/request.rs`; the count is a moving number, so it is not written down here —
`kinds.ts`'s `REQUEST_METHODS` is the only place it lives) — `Response`
(every variant), `Notification` (`stream/event`, `approval/request`, `approval/resolved`),
`RpcError`, `ErrorData`
(every variant — `crates/protocol/src/error.rs`, including `NoActiveTurn`,
`SteerRejected` added by server-crate.md §6.4.7, and `UnknownBlob`), `SessionErrorKind`,
`VersionKind`, `Capability` (including `Models` and `Blobs`), `Capabilities`, `SessionSummary`
(including `hidden`), `HiddenFilter`, `ModelProfileView`, `RepairAction`, `EventDraft`,
`ApprovalId`, `ApprovalPrompt` (all five members, server-crate.md §6.4.5a), `ApprovalDecision`,
`SteerChannel`, `SteerItemId`, `DrainMode`, `CompactionStrategy`, and `ContextView` /
`ContextNodeView` / `NodeBody` (server-crate.md §5.7). *Amended 2026-09-01, diffs-plan.md
Amendment 3's consequential edit:* `ObjectId`, `FileChange`, `ChangeStatus`, `VcsStatus`,
`Capability::Diffs`, `Response::TurnDiff`, `ErrorData::NoSnapshot`, and
`JournalEvent::WorkspaceSnapshotted` (diffs.md §4.2, §5.2, §5.5). *This item 9 addition needed no
edit to the "every variant of `Request`, whatever the census currently holds" sentence above — it
already absorbs `turn/diff` with no edit, which is Amendment 3 of web-client-plan.md's own point
being tested for the first time.*

*(Amended 2026-08-30, Task 19, plan Amendment 3 and the measurement's own census. Three things
were wrong or absent when this list was written: the method count was pinned at "seventeen" in
prose — it is 20 today, and it moved twice during this plan alone, which is why the count no
longer appears here; `Capability::Models`/`Capability::Blobs`, `Response::Models`,
`ModelProfileView`, `Notification::ApprovalResolved`, `SessionSummary.hidden` and `HiddenFilter`
all landed before item 5 and none was named; and the workspace root landed as a **field** on
`Response::Initialized`, not as a `workspace/describe` method — so no method type was added for
it. The committed tree is 74 files under `web/src/wire/generated/`.)*

**From `events`** — the event vocabulary the projection folds over: `Event`, `EventBody`,
`SurfaceEvent` and its five bodies (`Preamble`, `UserMessage`, `AssistantMessage`, `ToolResult`,
`Shadow` — `crates/events/src/surface.rs:18-29`), `UserOrigin`, `ToolCallRef`, `StopReason`,
`ToolOutcome`, `SyntheticReason`, `ShadowOp`, `ShadowReplacement`, `ShadowCause`, **every
`JournalEvent` variant — twenty-nine as of `SessionHidden`** (`JournalEvent::VARIANTS`,
`crates/events/src/journal.rs:278`), `Delta`,
`ContentBlock` (`crates/events/src/content.rs`), `BlobHash`, `ErrorClass`, `HarnessError`,
`ErrorSource`, `Recovery`, `MetricSample`, `TurnEndReason`, `TurnTrigger`, `SessionEndReason`,
`ParentLink`, `SurfaceKey`, `SurfaceRange`, `Lane`, `ToolSchemaSnapshot`, `SystemPrompt`, and
the id newtypes (`Seq`, `SessionId`, `StepId`, `TurnId`, `ToolCallId`, `Timestamp`).

That every journal variant is named is deliberate emphasis. §5.4 shows the client rendering
**seven** of them and hiding twenty-two — and the hiding is a *ruling per variant*, not a
`default:` arm. That is only enforceable if all twenty-nine are named types on the TypeScript
side. *(Was "twenty-eight … six … twenty-two" until 2026-08-30: `JournalEvent::SessionHidden`
landed with `session/delete` at gui.md §8 item 8's protocol half, and `RecoveryApplied` renders,
which the original six did not count. The number is not restated in the table's own enforcement
prose either — §5.4 now points at `JOURNAL_KINDS`, so the next variant does not need a doc edit
to be correct.)*

`ts-rs` is a plain (non-optional) dependency of `events` and `protocol`, declared in
`EXTERNAL` for both. It is not behind a cargo feature: tui-crate.md §2 rejected feature flags
because `check_boundaries.py` reads manifests, not feature graphs, and the boundary check would
then police the union and enforce nothing. That reasoning is unchanged here.

| Option | Verdict |
|---|---|
| **`ts-rs` derive on the Rust types** | **Chosen.** The type *is* the generator input, so a variant cannot be added without the export changing. gui.md §4.2's provenance (codex) ships the generator inside the binary that speaks the protocol, which is the same property. |
| `typeshare` (source-parsing CLI) | **Rejected.** Its annotations are comments, which drift silently — the failure mode the whole exercise exists to remove — and it is a separate binary to install and version-match. |
| `schemars` → JSON Schema → `json-schema-to-typescript` | **Rejected.** Two generators, two failure modes, and JSON Schema renders an adjacently-tagged Rust enum as an `anyOf` that degrades into a union TypeScript cannot narrow by discriminant — which would destroy §3.3. |
| Hand-written TypeScript mirroring the Rust | **Rejected.** This is precisely the two-definitions hazard gui.md §4.2 exists to prevent, and it is how a browser gets a silent decode of a shape the server stopped sending. |

### 3.2 Where it lands, and the drift test

> **Ruling: generated output lands in `web/src/wire/generated/`, is committed, carries a
> `// @generated` header, and is never hand-edited. A Rust test in `crates/protocol` fails —
> under the ordinary `cargo test --workspace` gate — when the committed tree does not match what
> the current types produce.**

Committing the output is what lets the web app build with no Rust toolchain (gui.md §4.2) and
what makes a variant addition show up as a reviewable diff rather than as a runtime surprise.

The test, precisely, so it cannot be implemented as a weaker thing:

`crates/protocol/tests/ts_bindings.rs` builds the expected file set in memory (each exported
type's declaration, via `ts_rs`), reads the committed directory at
`$CARGO_MANIFEST_DIR/../../web/src/wire/generated`, and asserts **set equality over filenames
and byte equality over contents**. Set equality is the half that catches a *removed* or
*renamed* type — a byte comparison over the intersection would pass while a file went stale on
disk and kept compiling in the browser. The failure message names the one command that fixes it.
A second test asserts the header is present on every committed file, so a hand-edit is caught
rather than silently overwritten later.

One extra generated artifact exists because `ts-rs` emits types and TypeScript needs *values*
for a runtime census: **`web/src/wire/generated/kinds.ts`**, written by the same test, holding
one census array per closed set (as built: `SURFACE_KINDS`, `JOURNAL_KINDS`, `REQUEST_METHODS`,
`NOTIFICATION_METHODS`, `CONTENT_BLOCK_KINDS`, `DELTA_KINDS`, `TOOL_OUTCOME_KINDS`,
`SHADOW_OP_KINDS`, `ERROR_DATA_KINDS`, `RESPONSE_KINDS`) and
`export const PROTOCOL_VERSION` — sourced from `SurfaceEvent::NAMES`
(`crates/events/src/surface.rs:36-42`), `Request::METHODS`
(`crates/protocol/src/request.rs:262`), and `PROTOCOL_VERSION`
(`crates/protocol/src/lib.rs:37`). `JournalEvent` has no `NAMES` constant today; it gains one,
mirroring `SurfaceEvent`'s, beside the existing `kinds_are_unique_and_snake_case` census
(`crates/events/src/journal.rs:635`). That is a small addition inside an existing discipline,
and it is what turns "the client pins the protocol version it speaks" (§4.2) into a fact the
build carries rather than a number someone typed twice.

### 3.3 Exhaustiveness without `match`

The Rust invariant is exact: *a sixth surface variant must break the build* (CLAUDE.md;
tui-crate.md §6). TypeScript has no `match` and no non-exhaustive-match error. Four mechanisms
together reproduce it, in descending order of strength.

**(a) Total records, not switches — the primary mechanism.** Wherever the set is closed, the
projection dispatches through a record keyed by the discriminant:

```ts
const SURFACE: { [K in SurfaceEvent["type"]]: (e: Extract<SurfaceEvent, {type: K}>, s: Draft) => void } = { … };
```

A missing key is a compile error (the object does not satisfy the mapped type) *and* an extra
key is a compile error (excess property). This is stronger than a `switch`, because it fails
even when nobody wrote any dispatch code for the new variant — the table itself is incomplete.
Applied to: `SurfaceEvent`, `JournalEvent`, `ContentBlock`, `Delta`, `ToolOutcome`,
`ShadowOp`, `ErrorData`, `Response`, `Notification` — each pinned by name against `kinds.ts`
rather than against a number written here. *(As built, `kinds.ts` carries a census array for
every one of those nine sets: `SURFACE_KINDS`, `JOURNAL_KINDS`, `CONTENT_BLOCK_KINDS`,
`DELTA_KINDS`, `TOOL_OUTCOME_KINDS`, `SHADOW_OP_KINDS`, `ERROR_DATA_KINDS`, `RESPONSE_KINDS`,
`NOTIFICATION_METHODS`, plus `REQUEST_METHODS`. Task 4 produced four of them — `SURFACE_KINDS`,
`JOURNAL_KINDS`, `REQUEST_METHODS`, `NOTIFICATION_METHODS`; the other **six** were added in
Task 5, when their consumers were written. Constraint 16(d) names all ten closed sets and Task
4's file list did not, so this is a plan gap closed in flight rather than a set silently
narrowed.)*

**(b) `assertNever` at the tail of every `switch` that remains.** Some places read better as a
switch (short, returning). Those end with `return assertNever(x)`, where
`assertNever(x: never): never` throws. If the union is not exhausted the residual type is not
`never`, and `tsc --noEmit` fails at the call.

**(c) `@typescript-eslint/switch-exhaustiveness-check` set to `error`,** so a switch that
*forgets* (b) is caught by lint rather than by nothing.

**(d) A runtime census, against the generated values.** One Vitest test per closed set asserts
`Object.keys(TABLE).sort()` equals the corresponding array in `kinds.ts` (§3.2). This is the
belt to (a)'s braces: it survives a table whose type annotation someone loosened, and it is the
direct analogue of `render.rs`'s census test pinning against `SurfaceEvent::VARIANTS`
(tui-crate.md §6).

> **Ruling: closed sets are dispatched through total records; residual switches end in
> `assertNever`; `switch-exhaustiveness-check` is `error`; and a census test pins every table
> against the generated `kinds.ts`. A sixth surface variant regenerates `kinds.ts`, breaks the
> record's type, breaks the census, and fails `npm run check` — which is the Rust invariant, in
> the only language where it has to be built rather than declared.**

A note on the honest limit: this makes the *build* break. It does not make the build break in
the same commit as the Rust change, because the two toolchains run separately. The drift test
(§3.2) is what closes that: `cargo test --workspace` fails first, on the uncommitted binding, so
the Rust change cannot land without touching `web/src/wire/generated/` — and the moment it does,
`npm run check` is the next thing that fails. The order is: Rust test, then commit, then
TypeScript. Nothing silently ships.

*Observed, 2026-08-29 (Task 4): the limit is one gate wider than this paragraph assumed.* At
Task 4 `npm run check` passed **against stale bindings** — not because the mechanism failed, but
because the census consumers were Task 5's deliverable and did not exist yet. A table nobody has
written cannot fail to be total. So the honest statement is: the drift test is what makes the
Rust change impossible to land alone; `npm run check` catches the TypeScript half only once
something on the TypeScript side actually consumes the set. Both halves are in place now.

*Observed again, 2026-09-02 (compaction-plan.md Task 11) — and the last sentence above is the
one that needs correcting.* Adding `Response::Compacted` (`Response::VARIANTS` current+1)
regenerated `kinds.ts`'s `RESPONSE_KINDS` and broke **nothing** on the TypeScript side, because
`RESPONSE_KINDS` has no consumer: there is no total record over `Response` in `web/`, and no
census test pinning that array. The client narrows a reply through type **guards** at the one
place it reads one (`runtime/`), which is a legitimate shape for a type whose members are
consumed by unrelated request chains rather than dispatched uniformly — but it is not mechanism
(a), and (d) does not cover it either. So §3.3's list above ("Applied to: … `ErrorData`,
`Response`, `Notification`") over-claims for `Response`, and "both halves are in place now" was
true of the *sets that had consumers*, not of all ten.

Checked across the whole list rather than only the one this capability touched: **four** of the
ten census arrays have a consumer (`SURFACE_KINDS`, `JOURNAL_KINDS`, `NOTIFICATION_METHODS`,
`REQUEST_METHODS`); six do not (`CONTENT_BLOCK_KINDS`, `DELTA_KINDS`, `TOOL_OUTCOME_KINDS`,
`SHADOW_OP_KINDS`, `ERROR_DATA_KINDS`, `RESPONSE_KINDS`). This predates compaction — it is the
Task-4/Task-5 gap this same paragraph already recorded, never fully closed — and it is recorded
here rather than fixed here, because building six tables nothing dispatches through would be
scaffolding for a need that has not spoken (design.md 1.7). **The honest statement is the one
Task 4 arrived at and this measurement confirms a second time: the drift test
(`crates/protocol/tests/`) is what makes a Rust vocabulary change impossible to land alone; the
TypeScript half breaks only where a consumer exists.** The four that are consumed are the four
that carry the closed-surface invariant, which is why nothing has bitten yet.

### 3.4 What the generator cannot express, and what we do about it

Three gaps, each with a ruling, because each is a place a client could quietly become
permissive.

1. **`serde_json::Value` becomes `unknown`, never `any`.** `ToolCallRef.args`,
   `ApprovalPrompt.args` and `ToolSchemaSnapshot.input_schema` are opaque JSON by design
   (`crates/events/src/surface.rs:158-159`). `ts-rs` must be configured to map them to
   `unknown`. That forces a narrowing at every render seam — which is exactly the behaviour the
   TUI's `args_summary` has, where an unknown tool "falls to the JSON arm, never to a panic"
   (`crates/tui/src/chat.rs:567-583`). `any` here would let a malformed `args` reach the
   approval panel as `undefined` and render an empty command, which is the §7 scar again.
2. **Newtypes are branded, not aliased.** `SessionId`, `ToolCallId`, `Seq`, `StepId`, `TurnId`
   and `ApprovalId` all become `string`/`number` under a naive generation, and then a `Seq` is
   assignable to a `TurnId`. Each is emitted as a branded type
   (`type SessionId = string & { readonly __brand: "SessionId" }`), so the compiler keeps the
   distinctions `events` pays for. *(Corrected in flight, Task 3: this section's table said
   `string & {__brand}` for all six, but `Seq`, `StepId`, `TurnId` and `Timestamp` are `u64`/`i64`
   on the wire under `#[serde(transparent)]`, so a `string` brand would have been a lie the
   codec then had to undo. They are branded **`number`** — `#[ts(type = "…")]` at the source, with
   a comment on each naming the 2^53 headroom the choice accepts — and `RequestId` stays
   `bigint | string`, the one place `serde_json`'s arbitrary-precision integer is honest, and is
   normalized at the codec edge rather than at every call site.)*
3. **Decoding is validating, and a bad frame is a typed value.** Generated types are erased at
   runtime; they check nothing. The codec in `wire/` performs the check server-crate.md §5.1's
   client guidance names — *branch on the presence of a `"method"` key before decoding* — and
   returns a tagged result, never a throw and never a cast. A line that does not decode becomes
   the client's `BadFrame`, rendered as an error banner and never dropped, exactly as
   `AppEvent::BadFrame` is in the TUI (tui-crate.md §3). **Lenient decoding is forbidden**: an
   unknown `type` discriminant is a `BadFrame`, not an ignored frame, because the whole point of
   the version gate is that a shape we do not know means a peer we should not be talking to.

---

## 4. Connection lifecycle

### 4.1 One socket, one runtime

> **Ruling: one WebSocket per tab, owned by a single `ConnectionRuntime` created once at the
> application root. Components subscribe to it; nothing else constructs it, and nothing else
> retries.**

t3code states the rule twice and enforces it nowhere
(`../t3code/docs/internals/connection-runtime.md:39-40`; `docs/internals/overview.md:58-59`);
§2.4 makes it a check here. The runtime owns: the socket, the handshake result, the in-flight
slot, the control list, the reconnect supervisor, the subscription cursor, and the store. It
exposes a read API (`subscribe`/`getSnapshot`, for `useSyncExternalStore`) and a dispatch API
that takes *intents*, not frames.

Its internal shape is the direct port of `crates/tui/src/client.rs`, and the names are kept so
the two implementations can be read against each other: `Connected` (`client.rs:97-107`),
`Routed` = `Notification | Reply | Stray` (`client.rs:112-134`), `send` (`client.rs:182-195`),
`sendControl` (`client.rs:215-222`), `route` (`client.rs:264-300`).

### 4.2 Handshake, and the version gate

`initialize { protocol_version: PROTOCOL_VERSION, client: "hephaestus-web/<build-id>" }` is the
first and only frame on the wire until its answer arrives (server-crate.md §5.2;
tui-crate.md §3.2). The reply seeds a `Connected { capabilities, protocol_version,
server_version, schema_version }` — **all four**, because the status surface must report the
*server's* numbers, not this build's constants. Returning only `Capabilities` was a plan-time
gap on the TUI, fixed there (`crates/tui/src/client.rs:90-107`); it is not re-made here.

> **Ruling: an unexpected handshake reply is a typed, terminal state — never a throw, never a
> retry, never a partial start.** The states are `VersionMismatch { found, expected }`,
> `Rejected { error: RpcError }`, `Malformed { detail }`. Each renders a full-surface honest
> notice naming both numbers and the remedy. No session is created, no subscription is opened,
> and **the supervisor does not schedule a retry** (§4.4).

The last clause is the load-bearing one. **The client never writes the number down** — it pins it
from the generated `kinds.ts` (§3.2), so the two cannot drift by hand and a bump costs this
client nothing. *(That this section once said "`PROTOCOL_VERSION` is `2` today … bumps it to `3`"
is the point: it went 2 → 9 across gui.md §8 items 1–3 while the client was being built, and no
client code changed for any of it.)* Version gates fail closed with no N-1 window (server-crate.md
§5.2), and retrying a closed gate is a reconnect storm against a wall — claude-code shipped
that failure repeatedly (`../claude-code/CHANGELOG.md:877`, background agents "repeatedly
showing 'Reconnecting…' every ~52 seconds"; `:852`, "repeatedly opening the reconnect page").
A version mismatch is a *blocked* condition in t3code's exact sense
(`../t3code/packages/client-runtime/src/connection/model.ts:70-75`, where
`ConnectionBlockedReason` is `authentication | configuration | permission | unsupported`), and
blocked conditions park until an external wakeup rather than burning attempts.

A separate, non-fatal check rides alongside: if `Connected.buildId` — the daemon's own report of
the web bundle it would serve — differs from this bundle's own compiled `VITE_BUILD_ID`, the app
shows a persistent "a newer version of this app is available — reload" banner and keeps working.
The bundle and the binary are one artifact (gui.md §2.4), but a browser tab outlives a daemon
restart, and a tab running last week's JavaScript against today's daemon is the shape of
claude-code's stale-state family (`../claude-code/CHANGELOG.md:306`, clients keeping stale
status "after a model switch, reconnect, or failed org check").

> **Ruled (maintainer, 2026-08-30, batch G3) — what this check actually compares, and why it is
> a field, not an inference.** This section's original sentence read "the daemon's
> `server_version` differs from the `build-id` compiled into this bundle." Those two live in
> **unrelated value spaces**: `server_version` is `CARGO_PKG_VERSION`'s semver, and
> `VITE_BUILD_ID` is a git rev plus a build timestamp. Compared literally they differ on *every*
> connection, which would make the banner permanently and uselessly true — the false-positive
> mode the shipped Task 9 heuristic (comparing a tab's *first-observed* `server_version` against
> a later reconnect's) inherited by construction: a `hephaestus serve` process restarted after a
> Rust-only rebuild that touched no web code at all still flipped the banner, because
> `server_version` moves with `CARGO_PKG_VERSION`, not with the bundle. The ruling: `Response::
> Initialized` gains `build_id: Option<String>` (protocol-amendments-gui.md §6, `PROTOCOL_VERSION`
> 9 → 10) — the daemon reports the build-id of the bundle it would actually serve, computed once
> at startup from either the embedded asset table's `/build-id` entry or a `--assets DIR`'s own
> `DIR/build-id` file (`hephaestus_gateway::assets::build_id`) — and the client compares that
> literal value against its own `import.meta.env.VITE_BUILD_ID`
> (`web/src/runtime/supervisor.ts`'s `checkBuildId`), the comparison this section's original
> sentence actually described. openclaw's `hello.server.buildId` is the peer evidence the ruling
> cites: the lone reference harness in this project's research corpus that reports a live
> handshake field for exactly this purpose, rather than leaving a client to infer staleness from
> its own connection history the way the retired heuristic did. `buildId: null` (a bare test
> server, or an embedded bundle this checkout has none of, Global Constraint 13) means "no bundle
> to compare against," never a mismatch — the check simply does not run.

> **The gap, recorded (batch G3).** gui.md §7's pre-registered protocol-additions list held
> exactly through items 4–5 (`models/list`, the workspace root, and this client itself) — zero
> unplanned additions for the client's OWN thin slice, exactly as web-client.md's 2026-08-29/30
> result rows already state. `build_id` is the first **post-measurement** addition: it was not
> foreseeable from the pre-registered list because the need only became visible once the shipped
> heuristic was read closely enough to see its false-positive mode (a daemon rebuild carrying no
> web change at all), which is itself only knowable after the heuristic had already shipped and
> been examined against a peer harness's own handshake. Ruled on the same peer-evidence standard
> §7 itself used (openclaw's `hello.server.buildId` the lone live precedent) — this is §7's own
> discipline extending past its original list, not a bypass of it. The experiments README's own
> result row for this GUI-client hypothesis is not amended in this batch; that copy is the next
> batch's job, per the same "recorded gap" discipline `PROTOCOL_VERSION`'s own doc comment states
> for every other addition beyond a pre-registered list.

**§13 Q5's ruling, and the shape it shipped in — CONFIRMED (maintainer, 2026-08-30, batch G4).**
Q5 is answered — a `schema_version` change observed across a reconnect is fatal — and the
implementation is at `web/src/runtime/supervisor.ts`'s `handleConnected`: on any connection after
the first, a changed `schema_version` enters the **blocked** state (§4.4 R4) with an honest
terminal notice naming both numbers and a **manual reload prompt**, rather than calling
`location.reload()` on the user's behalf. That choice — a human presses reload; the client never
discards their composer text for them — was Task 9's narrowing of the 2026-08-23 ruling, and the
maintainer has now confirmed the narrowing **as** the ruling: a terminal blocked state plus a
manual prompt, never an automatic reload over a half-typed draft. The source says `CONFIRMED`
where it said `PROVISIONAL` (`web/src/runtime/supervisor.ts`), and §13 Q5 carries the confirmation
together with the peer evidence behind it — including the one refinement that was considered and
**not adopted**. *(This paragraph called it "the **second** item awaiting the maintainer's
confirmation" until 2026-08-30, batch G4. The first was the build-stamp comparison ruled directly
above; neither is open now, so this section no longer names anything as awaited.)*

### 4.3 The slot, and the control bypass

The rule is server-crate.md §6.4.4's, and the narrowing is tui-crate.md §3.1's amendment of
2026-08-22. Restated here because **getting it wrong deadlocks the approval that would free the
slot**, and because it is the single most likely thing for a TypeScript port to "simplify" into
a promise map.

> **Ruling: exactly one ordinary request in flight — `pending: {id, method} | null`, an
> optional, never a map. The three control methods — `approval/respond`, `turn/steer`,
> `turn/interrupt` — bypass the slot entirely, are written immediately, and are tracked in a
> small array of outstanding control ids. `route` matches the slot first, then the control
> array, then classifies the response `Stray` and renders a banner naming the id.**

Why the bypass is not the pipelining that tui-crate.md §3.1 rejected, in the two sentences that
matter: it cannot deadlock, because server-crate.md §6.4.3's reader thread drains continuously
so a client can never block writing; and it is the *only* thing that works, because an
`approval/respond` that waited for the slot would wait for the `turn/submit` occupying it —
which is itself blocked inside the gate on that very approval (server-crate.md §6.4.5a, and its
worked `bash date` sequence in §6.4.6). Applied to control frames, the deadlock argument
inverts: the slot discipline is what deadlocks, not the bypass.

Consequences the port must carry, each already load-bearing in `crates/tui/src/app.rs`:

- A control reply is processed **before** any slot-freed bookkeeping. Firing the queued-submit
  drain on a control reply would emit a send the slot must refuse.
- An ordinary request attempted while the slot is occupied does not go on the wire. A submit is
  **queued visibly** (§8.2); a command is refused with a notice. Nothing is silently dropped and
  nothing is silently sent later.
- A failed write burns no id and records nothing (`crates/tui/src/client.rs:232-249`), so the id
  sequence and the bookkeeping cannot disagree.

A layer-1 test pins the property directly: with `turn/submit` occupying the slot, an
`approval/respond` reaches the socket. A test that only checks "the app does not crash" would
pass against the deadlocking implementation.

### 4.4 Reconnect

gui.md §9 Q3 leaves this unowned. **This spec owns it.** Provenance is t3code's
`EnvironmentSupervisor` (`../t3code/docs/internals/connection-runtime.md`, implementation
`../t3code/packages/client-runtime/src/connection/supervisor.ts`), corrected against the
reconnect bugs claude-code shipped.

**States.** `connecting → handshaking → live → backoff → connecting …`, plus two absorbing-ish
states: `offline` and `blocked`. The UI's vocabulary is derived from these and is deliberately
smaller (§8.3).

**The rules, each with its provenance:**

| # | Rule | Provenance |
|---|---|---|
| R1 | **Transient failures retry forever.** No attempt ceiling. | `../t3code/docs/internals/connection-runtime.md:51`; `supervisor.ts:651`'s unbounded loop. A ceiling means a tab that was asleep is permanently dead with no indication. |
| R2 | **A discrete backoff ladder — 3s, 4s, 8s, 16s, then 16s forever — with full jitter.** | Ladder: `../t3code/packages/client-runtime/src/connection/supervisor.ts:32` (`RETRY_DELAYS_MS = [3_000, 4_000, 8_000, 16_000]`), clamped at `supervisor.ts:104-106`. **Jitter is ours, and t3code does not have it** (verified absent): t3code's ladder is deterministic, which is fine for one client per environment and wrong for a browser, where N tabs woken by one `online` event reconnect in lockstep. Full jitter (`random() * delay`) is the minimum fix. |
| R3 | **A connection that stayed live for 30 s resets the ladder.** | `supervisor.ts:36` (`BACKOFF_RESET_AFTER_MS = 30_000`), applied at `supervisor.ts:604-611` and `:686-691`. Without it a flapping link degrades to the cap permanently and never recovers its responsiveness. |
| R4 | **Blocked failures do not retry and do not consume attempts.** A version mismatch (§4.2), an auth rejection, or a `Host`/`Origin` refusal parks with no timer until an *external wakeup*. | `../t3code/docs/internals/connection-runtime.md:54-55`; `supervisor.ts:700-715`, which sets `retryAt: null` and waits on a signal. claude-code's counterexamples: `../claude-code/CHANGELOG.md:400` (403-looping on reconnect), `:1250` (stuck on "reconnecting" when a token refresh raced a resume). |
| R5 | **Offline is not an attempt.** `navigator.onLine === false` releases the socket, shows the offline state, schedules no timer, and does not increment the failure count. | `../t3code/docs/internals/connection-runtime.md:47-48` ("without consuming retry attempts or running a timer"); `supervisor.ts:667-676`. |
| R6 | **External wakeups: `online`, `visibilitychange → visible`, and an explicit user Retry.** Any of them wakes a parked supervisor immediately; the first two also short-circuit an outstanding backoff timer. | t3code's wakeup vocabulary, `../t3code/packages/client-runtime/src/connection/wakeups.ts:5-9`, wired on web at `apps/web/src/connection/platform.ts:76-107`. The cost of not having it: `../claude-code/CHANGELOG.md:3430`, reconnect after laptop wake taking "up to 10 minutes" instead of seconds; `:3463`, "transport loss immediately wakes fast polling." |
| R7 | **A healthy transport is never torn down for a domain failure.** | `../t3code/docs/internals/connection-runtime.md:105`, quoted verbatim. An `RpcError` is an *answer*. `-32001 NotLoaded`, `-32005 Storage` (the no-provider state, §8.1), `-32009 SteerRejected` and every other typed error render in the transcript and leave the socket alone. This is the rule that keeps a missing provider from looking like a network outage. |
| R8 | **Only an application-active wakeup resets the ladder**; a network-level `online` merely triggers an immediate attempt. | `../t3code/packages/client-runtime/src/connection/wakeups.ts:11-17`, used at `supervisor.ts:637-639` and `:712-714`. A link that flaps `online`/`offline` must not be able to reset its own backoff. |

**What is deliberately not built in v1:** an application-level heartbeat. A WebSocket can be
dead with no `close` event (`../claude-code/CHANGELOG.md:3101`, voice audio "not recovering when
the server silently drops the WebSocket"), and browser JavaScript cannot see protocol-level
pings. The honest options are a server-sent heartbeat notification — *a protocol addition, and
gui.md §7's list is a pre-registered prediction, so it would be a recorded gap* — or nothing.
v1 chooses nothing, plus a **deadline on ordinary requests only** (30 s; a `turn/submit` has no
deadline, a turn is unbounded). A deadline expiring is surfaced as a notice and **does not tear
down the socket** (R7). If real use produces silently-dead sockets, the heartbeat is written up
as a recorded gap before it is implemented (§13 Q3). *(The deadline shipped as ruled:
`REQUEST_DEADLINE_MS = 30_000` with `turn/submit` exempt, `web/src/constants.ts`.)*

**Deciding blocked from transient, with what a browser actually tells you.** R4's split needs a
signal, and the browser gives almost none: a failed WebSocket upgrade surfaces no status code, no
headers, no body. **A wrong secret and a daemon that was never listening are indistinguishable to
this client**, which is a property of the platform, not a gap in the design.

> **Provisional ruling: the discriminator is whether the socket ever `open`ed before it closed.**
> A close with `openedBeforeClose === false` — the upgrade itself was refused, or nothing was
> listening — is treated as **blocked** (`cannot connect`, no timer, no attempt consumed), since
> both of its causes are conditions no amount of retrying fixes. A close *after* a successful
> open is transient and enters the backoff ladder. `web/src/runtime/supervisor.ts`'s
> `handleClosedBeforeHandshake` is the code, and its banner names both possible causes rather
> than guessing between them.

The consequence worth stating plainly, because it will look like a bug: **a daemon that restarts
mints a fresh per-boot secret (gateway-crate.md §5.2), so an already-open tab can never rejoin
it.** Constraint 1 forbids the client from learning the new one — it reads no file and no
configuration — so the honest outcome is a permanent `cannot connect` and a fresh
`hephaestus gui` as the recovery, which is what `web/tests/e2e/reconnect.spec.ts` asserts. This
is a product-shaped finding, not a client defect: any fix (a stable-across-restart secret, a
re-handshake affordance) is a gateway-crate.md §5.6 question. Recorded, not solved.

### 4.5 What a reconnect does to client state

A reconnect is a **new connection to a possibly-restarted process**. Nothing survives it
server-side: not the subscription, not the in-flight request, not the pending approval's
`ApprovalId` (minted per connection, server-crate.md §6.4.5a). The client's job is to say so.

> **Ruling: on transport loss the client fails everything that can no longer complete, keeps
> everything the user typed, and never queues a send across the gap.**

1. **The in-flight request resolves to a typed `Disconnected` outcome** and is rendered. It is
   never left spinning and never silently retried — a retried `turn/submit` after an unseen
   partial turn would double a turn.
2. **Every pending local echo is marked failed**, the direct port of
   `ChatLog::fail_all_pending_echoes` (`crates/tui/src/chat.rs:287-293`): "leaving them pending
   would imply delivery." A failed echo stays on screen with an honest marker and a Resend
   affordance — it is never removed, because removing the user's own words is the silent drop
   §8.4 forbids.
3. **The composer's contents survive untouched**, and the composer is disabled with a banner
   naming the state. A submit attempted while disconnected is refused visibly. **It is not
   queued for delivery on reconnect.** This is the one place this spec declines to follow
   claude-code, which fixed its lost-reply bugs by persisting and replaying
   (`../claude-code/CHANGELOG.md:618`, `:1355`) — correct for a message to a long-lived remote
   agent, wrong for a local daemon whose state may have changed underneath the message. The rule
   jcode's iOS scope doc asserts as an outcome — "Error and disconnect banners that never
   silently drop user input" (`../jcode/docs/IOS_APP.md:99`) — is asserted there without a
   mechanism; this is the mechanism.
4. **The pending approval panel closes**, with a notice, because its `ApprovalId` is dead. The
   server's own fail-safe still resolves what it was waiting on (30-minute timeout → deny,
   server-crate.md §6.4.5a), and if the daemon survived the socket loss the turn aborted at its
   next boundary anyway (§6.4.3's disconnect ruling).
5. **Reattachment is: `initialize` → `session/resume { session }` → `stream/subscribe
   { session, from_seq: highestSeqSeen + 1 }`,** sequential, each on the slot. `session/resume`
   is required because most methods need a resident session (server-crate.md §5.3) and a
   restarted daemon has none; it also runs crash recovery, whose `repaired` array is reported
   (§8.3).

### 4.6 Rehydration — the cursor, and the union we are not building

server-crate.md §6.2 gives the exact contract: `subscribe { from_seq }` records the
subscription, snapshots `next_seq`, emits historical `[from_seq, snapshot)`, then live events
with `seq >= snapshot` — **no gap and no duplicate**, and *"the notifications a subscriber
receives are exactly the events appended to that session while it was subscribed."*

> **Ruling: first attach subscribes from `0`; every reattach subscribes from
> `highestSeqSeen + 1`. The projection additionally drops any event whose `seq` is not greater
> than the high-water mark, so a duplicate cannot reach the view even if a future server ever
> emits one.**

The client-side watermark is belt-and-braces, not distrust: it is exactly what t3code relies on
(`../t3code/packages/client-runtime/src/state/threads.ts:342`,
`if (item.event.sequence <= sequence) return;`) and it costs one comparison per event. It is
also what makes the projection **idempotent under replay**, which is the property §10's
reconnect test asserts.

**Is `stream/subscribe {from_seq}` sufficient, or do we want t3code's
`{snapshot | event | synchronized}` union with an `afterSequence` cursor?** Asked and answered:

| Option | Verdict |
|---|---|
| **`from_seq` cursor, as the protocol already has it** | **Chosen.** It is the same cursor: t3code's `afterSequence` and our `from_seq` are one idea, and t3code's server bounds replay to a head sequence captured before splicing the live stream (`../t3code/apps/server/src/ws.ts:1267-1270`) exactly as server-crate.md §6.2 step 1–3 does. We already have the mechanism the union is built around. |
| Add a `snapshot` variant (a materialized view instead of a replay) | **Rejected for v1, and the cursor is why.** t3code needs it because a stale cursor "can sit hundreds of thousands of global events behind" and replaying that "has OOM-killed servers on large databases" (`../t3code/apps/server/src/ws.ts:1350-1357`), so past a 1,000-event gap (`ws.ts:303`, `:310`) it resets the client with a snapshot. Our reattach replays only the events since the last one we saw, which for a reconnect is a handful — the unbounded case is *first* attach, once per session, over a loopback socket against local SQLite. claude-code's `:161` is the failure this avoids: "re-sending a growing event backlog on every reconnect." Revisit when a first attach is measured to hurt; that is the same deferral as tui-crate.md §12 Q1's windowed rendering, and it should be answered with the same measurement. |
| Add a `synchronized` marker | **Rejected — but the need behind it is real, and is met differently.** The client genuinely must know when replay ends and live begins: autoscroll must not fight a long replay, and the turn spinner must not flicker on a replayed `TurnStarted`. t3code emits the marker into the *same queue* as live events so nothing buffered can arrive after it (`../t3code/apps/server/src/ws.ts:1226-1240`) — and it only emits it when asked (`requestCompletionMarker`). We can derive the boundary without a protocol change: `next_seq` from the `session/create`/`session/resume` summary is a lower bound on the live threshold, so events below it are replay. The derivation is *slightly conservative* — events appended by another client between the summary and the subscribe are treated as live — which is harmless for both uses, since those events are at the tail regardless. |

The exact boundary is not observable today, because `Response::Subscribed { session, from_seq }`
echoes the request rather than reporting the snapshot the server just took. If the conservative
derivation proves wrong, the minimal fix is one additive field on a response the server already
computes — recorded as §13 Q2, not smuggled in here.

*Measured, 2026-08-30 (Task 16): the conservative derivation was **not** observed wrong in any
flow — reconnect mid-turn, kill-and-restart, and the two-browser-context flow all replayed and
resumed with the item count and `data-seq-high` agreeing, no gap and no duplicate. The deferral
therefore stands **on evidence**, which is the only thing that earns a deferral. §13 Q2 stays
open in shape, because "not observed wrong" is not "proven right"; what changed is that it is now
a deferral with a measurement behind it rather than an assumption.*

---

## 5. State and the chat projection

### 5.1 Where state lives

> **Ruling: session state is a plain reducer — `update(state, AppEvent) → [state, Effect[]]` —
> living in `runtime/`, framework-agnostic, with `useSyncExternalStore` as the only React
> binding. Effects are returned as data; the runtime's `perform` is the one place an effect
> meets IO.**

This is `crates/tui/src/app.rs`'s `App::update(&mut self, AppEvent) → Vec<Effect>` and
`crates/tui/src/lib.rs`'s `run`/`perform_effects` seam, transliterated. tui-crate.md §7 says
what it buys: *"that split, not any test harness, is what makes layer 1 of §9 possible."* The
same holds here — layer 1 of §10 drives the reducer with canned frames and zero DOM.

| Option | Verdict |
|---|---|
| **Reducer + `useSyncExternalStore`** | **Chosen.** No dependency (React 19 ships the hook); effects-as-data keeps every decision testable without a socket; and the module is readable side-by-side with `app.rs`. |
| Redux Toolkit | **Rejected.** A middleware layer for effects we already model as returned data, plus a devtools dependency, plus an idiom (`createSlice`) that encourages splitting one coherent state machine across files. |
| Zustand | **Rejected, narrowly.** It is small and it works. It buys the `useSyncExternalStore` subscription we get for free, and it costs the discipline: `set()` is callable from anywhere, which is exactly what §2.4's layer map exists to prevent. |
| TanStack Query | **Rejected.** It models request/response caching with invalidation. Our source of truth is an ordered push stream with a cursor; the impedance mismatch would be paid at every event. |
| React Context alone | **Rejected.** Context re-renders every consumer on every change. A token-level `StreamDelta` stream is the worst possible input to that. |

**Render throughput.** A `StreamDelta` arrives per token (`crates/events/src/journal.rs:92-101`),
flushed at append-commit time (server-crate.md §6.4.2). gui.md §5.6 records t3code's finding
that "too much data over websockets is the #1 performance regression."

> **Ruling: the reducer applies every event immediately; the React *notification* is coalesced
> to one per animation frame. State is never coalesced — only the subscriber wake-up is.** Chat
> items are keyed by a stable identity and memoised, so a delta re-renders one item.

The distinction is the whole rule: dropping a notification is a repaint you did not need;
dropping an event is a hole in the log's projection, and §4.6's idempotence claim would be false.

### 5.2 The `ChatItem` model

The TypeScript port of `crates/tui/src/chat.rs:101-178`, member for member:

| `ChatItem` | Carries | From |
|---|---|---|
| `user` | `text`, `echo: EchoState` | `UserMessage { origin: Human \| Steer }` |
| `origin_note` | `origin: UserOrigin`, `text` | `UserMessage` with any other origin — a dim one-liner labelled by origin; a `skill` note, and the `synthetic` MCP tool catalog (text opening `<available_mcp_tools>`, mcp.md §15.2), collapse to `skill: <name> (<size>)` / `MCP tools (<size>)` and expand to their sanitized text on a click |
| `assistant` | `thinking`, `text` | `AssistantMessage` |
| `streaming` | `step: StepId`, `thinking`, `text` | grows from `StreamDelta`; replaced in place by the step's `AssistantMessage` |
| `tool` | `ToolCard { call, name, summary, state }` | one per declared `ToolCallRef`, in declared order |
| `session_start` | `tools: number` | `Preamble` — one dim line, never the prompt text |
| `compacted` | `cause: ShadowCause` | `Shadow` |
| `turn_note` | `turn`, `reason` | `TurnEnded` where `reason !== Completed` |
| `notice` | `text` | local notices; resume repairs (§8.3); the no-provider explanation (§8.1) |
| `warning` | `text` | `ErrorOccurred`, `RetryScheduled`, `RequestFailed` |
| `error` | `RpcError` | a server-typed rejection, rendered with its `ErrorData` |

`ToolCardState` is `running | ok { preview } | failed { message } | skipped { reason, message }`
(`crates/tui/src/chat.rs:41-64`), and `EchoState` is `confirmed | pending | failed`
(`crates/tui/src/chat.rs:86-95`).

Two deliberate divergences from the TUI's list, both stated rather than drifted into:

- **`ChatItem::Repairs` is not ported as a distinct item.** The TUI renders the
  `SessionResumed.repaired` array as its own block. Here it renders as **one `notice`** —
  "repaired N events after an unclean shutdown" — because the repair *events* themselves
  (synthetic `ToolResult`s, `TurnEnded`) also arrive on the subscription and render through the
  ordinary projection. Rendering both would double them. The summary notice is what satisfies
  §8.3's crash-repair requirement; the detail is the transcript.
- **`ChatItem::Context` and `ChatItem::RawEvent` are not ported at all** — `/context`, `/log`
  and `/seq` are not in gui.md §1.4's slice, and cli-crate.md §4.1 keeps the REPL as the
  conformance tool. They are rows in the `NOT_PORTED` table (§9), not omissions.

### 5.3 The three in-place mutations

The chat projection is **presentation state over an append-only log** (tui-crate.md §5.6). The
log is never mutated; the view has exactly three in-place updates, and each is a reverse scan
over the item array rather than an index map — small, correct under removal, and matching the
Rust so the two can be diffed by eye.

**(a) Tool cards resolve by `ToolCallId`.** `resolve_tool` finds the newest *still-running* card
with that id and sets its state from the `ToolOutcome`
(`crates/tui/src/chat.rs:494-524`). A result for a call that was never declared becomes a
`notice`, not a dropped frame. Card summaries follow `args_summary`
(`crates/tui/src/chat.rs:567-583`): `bash` → its `command`, `read`/`write`/`edit` → their
`path`, anything else → compact JSON, all truncated to 60 characters
(`chat.rs:32`); `ok` previews are the first 3 lines plus a "+N more" marker, with `read`
digested to a line count (`chat.rs:27`, `:590-607`). **Truncation is legal here and illegal in
an approval (§7.2)** — a card is a glance, an approval is a decision.

**(b) `StreamDelta` accumulates into the step's `streaming` item.** `Delta::Text` and
`Delta::Thinking` append; `Delta::ToolArgs` is ignored, because the card appears when the
`AssistantMessage` declares the call. A `RequestStarted` with no delta yet pre-creates the item
empty, which renders as a "thinking…" shimmer. `RequestFailed` **removes** the item whole — a
retry re-streams from the beginning, so keeping the partial would double the text — and leaves a
`warning` behind. All four behaviours are `crates/tui/src/chat.rs:404-443, 448-487`.

**(c) Local echo reconciles against the server-confirmed event.** A submit appends a `user` item
in `pending` immediately, before any frame leaves
(`ChatLog::push_pending_echo`, `crates/tui/src/chat.rs:233-239`). The arriving
`UserMessage { origin: Human | Steer }` consumes the **oldest pending echo whose text matches**,
replacing it in place as `confirmed`; no match appends normally
(`confirm_or_push_user`, `chat.rs:299-317`). Three failure paths exist and all are honest: the
in-flight submit's reply was an error → fail the oldest (`chat.rs:251-259`); a refused
`turn/steer` → fail the pending echo *matching that text*, because a steer's echo is never the
oldest (`chat.rs:267-283`); the transport died → fail them all (`chat.rs:287-293`).

One thing changes with multiple clients attached (gui.md §5.2) and it is worth naming so nobody
"fixes" it later: if another client sends a byte-identical message, our pending echo may confirm
against *their* event and ours will append separately. Both messages exist, both render as
"you", and the order is the log's order — so the only thing lost is which pixel was originally
ours, which is not observable. Matching by text is still right; adding a client-side correlation
id to a `UserMessage` would be a protocol change to fix a non-problem.

### 5.4 What the projection hides, and how the hiding is enforced

Journal events are hidden by default. The exceptions, each a ruling rather than a filter
predicate: `TurnEnded` when the reason is not `Completed`; the error family (`ErrorOccurred`,
`RetryScheduled`, `RequestFailed`) as warnings; `RecoveryApplied`, so the recovery ladder's own
decisions are visible rather than inferred from the retry that follows; and `StreamDelta` and
`RequestStarted` as the streaming content of (b) — **seven shown**. Everything else — turn and
step bookkeeping, dispatch timing,
approvals' own journal records, compaction records, metrics, child links — is bookkeeping.
`Metric { Tokens }` is consumed by the status surface before the projection sees it, exactly as
`App::project_event` does (`crates/tui/src/app.rs:988-1010`).

**`Shadow` is rendered as a one-line notice — never a silent disappearance.** `Shadow` is how
anything leaves the model's view (CLAUDE.md), so a client that quietly removed the shadowed
content from the transcript would be showing a *projection* while claiming to show a log. Both
`ShadowOp::Replace` (compaction) and `ShadowOp::Supersede` (an evicted oversized tool output)
append a `compacted` notice naming the cause, and the shadowed item stays exactly where it was.

The enforcement is §3.3's total record: the `JournalEvent` handler table has exactly the keys
`JOURNAL_KINDS` holds — twenty-nine today, twenty-two of them explicitly `hidden` — and the
census test compares the two rather than a number written here. Writing `hidden` for a new
variant is a
deliberate act that shows up in a diff; a `default: break` would not. This is the TypeScript
form of tui-crate.md §6's ruling that the projection "matches every variant by name (to a chat
item or an explicitly ruled hidden rendering)."

### 5.5 What a component may not do

Restated as rules because §2.4 enforces them and a reviewer needs the list:

1. A component may not construct a `WebSocket`, a retry timer, or a request. It dispatches an
   intent to the runtime.
2. A component may not decode a wire frame. `wire/` decodes; `projection/` folds; `ui/` reads.
3. A component may not hold a copy of transcript state. It reads the store. A second copy is a
   second projection, and the whole thesis is one.
4. A component may not render a server-supplied string through any HTML sink.
   `dangerouslySetInnerHTML` is banned outright (§7.3 rule 5).
5. A component may not render an affordance for an unserved capability, and may not react to a
   notification for one (§7.4).

---

## 6. Screens

### 6.1 Entry — chat-first, and the two facts the client does not have

> **Ruling: the app loads into a conversation. There is no gate screen, no cwd prompt, and no
> model prompt.**

tui-crate.md §5.1 built the picker-as-front-door and rejected it on first real use: it
"front-loads two questions the process already answers." Every studied harness opens into a
conversation; none of the ten ships a picker as the front door. The web client does not repeat
the experiment.

But it cannot copy the TUI's answer either, and this is the sharpest consequence of being
wire-only. `session/create { cwd, model, parent, forked_from }`
(`crates/protocol/src/request.rs`) requires **both** a cwd and a model. The TUI supplies the
process cwd and a roster entry from `RunOptions.models` — in-process data
(tui-crate.md §5.8 Ruling 1, and §12 Q6, which records that a remote client has no roster). A
browser has neither: it has no filesystem (hard constraint), and it must be *told* both.

> **Ruling: the client is told both facts and invents neither.** The daemon's workspace root
> arrives on `Initialized` (gui.md §7.6) and the model roster arrives from `models/list`
> (gui.md §7.1), both landing as gui.md §8 item 3, before this client. `session/create` sends
> the workspace root **byte-for-byte as reported** and `roster[0].name`, whose first-entry-is-
> default convention is protocol-amendments-gui.md §4.2's. An empty roster or an unserved
> `Models` capability creates no session and renders the no-provider notice (§8.1) with its
> three ways in — **no placeholder cwd, no model string called `"none"` sent to a server that
> will reject it.** A daemon that reports `workspace: null` — the field is `Option<String>`, so
> an older or differently-built server may — likewise creates no session and says so, rather than
> falling back to a guess. The `session/list`-derivation this section previously ruled is struck: it
> worked for every run except the first one, which is the run that decides whether someone keeps
> using the thing.

*(Amendment 3, applied 2026-08-30. The struck interim was written against gui.md §8's
*first-draft* order, in which `models/list` was item 7 and this client item 4; gui.md §7.6 and §8
were amended the same day, which made the interim dead code before it was written. This also
resolves §12.2 and §13 Q1 — both asked for exactly this change and got it. Built in Task 10;
`web/tests/e2e/entry.spec.ts` is the cold-load proof.)*

> **Ruling: the composer is ALWAYS visible from cold load, whether or not a model/provider/
> session exists.** This strikes the sentence above's own former implication (and this client's
> shipped behavior through Amendment 3) that `no_workspace`/`no_provider`/`failed` — the three
> terminal states `runtime/entry.ts`'s `entryNoticeFor` renders a sentence for — showed the
> notice **INSTEAD OF** a transcript and composer. The notice's wording is unchanged and stays
> on screen, above the composer; the composer itself renders live and focusable (its model chip
> hidden, since the roster is empty in exactly these three states). Sending is not a silent
> no-op either: it reaches no session (there is nothing to send to), so it dispatches nothing on
> the wire, and instead the SAME notice sentence — never a second, freshly invented one for the
> same missing fact — appears as an honest item in the transcript; the typed draft survives a
> refusal exactly as every other refused submit's draft already did (§5.3c). This does not touch
> the `TurnExecution`-unserved case (still `EmptyState` instead of the composer, §6.3/§8's own
> ruling) or the disconnected composer (§8.4): both keep their own, separately-ruled behavior.

*(Maintainer ruling, 2026-08-30. Found on inspection: a cold load with no provider configured —
plausibly common, since v1 ships with no bundled provider — landed on a screen with no way to
even attempt a message, let alone see why it was refused, which is a worse first run than the
one Amendment 3 just fixed above it. `runtime/reducer.ts`'s `submit_turn` case and `ui/App.tsx`'s
render branch for `entryNotice !== null` are where this is built; `web/tests/e2e/entry.spec.ts`'s
own cold-load proof cannot reach any of the three states this ruling covers — `scripted_daemon`
always constructs a working provider and is always given a workspace
(`web/tests/e2e/screenshots.spec.ts`'s own recorded finding) — so this is proven at layer 1
only, in `runtime/reducer.test.ts`.)*

| Option | Verdict |
|---|---|
| Client sends `cwd: "."` or the daemon's guessed path | **Rejected.** The client would be asserting a fact about a filesystem it cannot see, and `session/create` records that string in `SessionStarted { cwd, … }` (`crates/events/src/journal.rs`) — a lie in the log, permanently. |
| The gateway rewrites `session/create` params, injecting its own cwd | **Rejected.** It makes the network edge a protocol-mutating middlebox, so what the client sent and what the log records differ. gui.md §3.4 put the gateway there to keep the network edge *thin*, not to give it opinions. |
| Derive both from `session/list`; refuse honestly when empty | **Struck (Amendment 3).** It was the right answer only while the protocol could not answer; it is wrong on the first run, and item 3 landed before this client precisely so it never had to ship. |
| **Take the workspace root from `Initialized` and the model from `models/list`** | **Chosen.** Both are the daemon's own facts, both are pre-registered §7 additions, and neither is invented by a client that cannot see the filesystem. |

`--continue`'s equivalent is the default: the client opens the most recently updated non-closed
session for the daemon, exactly as tui-crate.md §5.1 rules, falling back to create.

**Preamble fabrication stays retired.** The server authors the `Preamble` at `session/create`
(cli-crate.md §9's retirement, executed). This client never appends one, never appends any
event, and has no fallback arm that would (§6.4).

### 6.2 The sidebar

gui.md §4.4: sidebar list, one session on screen, rows carrying live status. The layout is
ruled; the *status* needs a correction the record could not have made.

> **Ruling: the client subscribes to exactly one session — the one on screen. Rows for other
> sessions render only what `SessionSummary` states: relative `updated_at`, turn count from
> `last_turn`, the cwd basename, the short id, and `closed`. They carry **no** live status
> badge, because the client has no data from which to make one honest.**

`stream/event` flows only for subscribed sessions (server-crate.md §6.2). A badge on an
unsubscribed row would be either stale or invented. And the five-state vocabulary is *nearly
moot in v1 anyway*: gui.md §3.6 rules one turn at a time, server-wide, so at most one session
can be "working" or "needs approval" at any instant — the one the user is looking at, if they
are looking at it.

So the vocabulary applies, in full, to the **active** session, rendered in the status bar and
on its own sidebar row: `working` (a turn is running), `needs approval` (a takeover is open),
`needs input` (idle with a failed echo or an unanswered notice), `failed` (the last turn ended
non-`Completed`, or the last request errored), `ready`. Resolution order is t3code's, which is
worth copying because the ordering is the design:
approval → input → working → failed → ready
(`../t3code/apps/web/src/components/Sidebar.logic.ts:475-499`; note their comment at `:486-487`,
"A failed session outranks lingering background liveness").

Colour is reserved for act-now / in-motion / broken: amber for approval, indigo for input, sky
for working, red for failed, nothing for ready — t3code's system-wide convention
(`../t3code/apps/web/src/components/Sidebar.tsx:811-866`). One correction for the record: gui.md
§4.4 cites t3code's "five-state, three-colour vocabulary," which is what t3code's own header
comment claims; its code now has six states and four hues (`Sidebar.logic.ts:462-468` adds
`monitoring`). We take the five that mean something here and leave `monitoring` out, since
nothing in this harness backgrounds a session.

> **REVERSED 2026-09-21 — that last sentence is the one
> [concurrent-turns.md](concurrent-turns.md) falsifies** (§9.1 item 2, concurrent-turns-plan.md
> Tasks 10/11). Something in this harness backgrounds a session now: a `task` call with
> `background: true` detaches a child that keeps running after its parent's turn ends.
> `SessionStatus` gains **`monitoring`** — t3code's sixth state, restored with its original
> meaning — resolving exactly where `Sidebar.logic.ts:486-487`'s own comment puts it, above
> `ready` and below `failed` (*"a failed session outranks lingering background liveness"*):
> **`approval → input → working → failed → monitoring → ready`**. It is a web-only TypeScript
> union with no generated `kinds.ts` array, so it costs zero protocol and zero census. A session
> reads `monitoring` when its own turn is not running and it has at least one detached child with
> no matching `ChildSettled` — tracked as a **count**, not a flag, because
> `max_concurrent_children` lets one session detach several at once and the status must hold until
> the last sibling settles.
>
> **The ruling at the top of this section is NARROWED, not reversed, and the boundary is exact.**
> Rows for other sessions are no longer badge-free, but they do **not** get the six-state
> vocabulary either: `AppState.turnBySession` is fed by `TurnStarted`/`TurnEnded` and
> `ChildDetached`/`ChildSettled` keyed by the event's **own** session, so any row this tab has
> subscribed to can honestly read `working` or `monitoring` — and nothing else, because
> `approval`, `input` and `failed` read `state.approvals` / `state.chat` /
> `state.lastTurnEndReason`, none of which are session-keyed. Applying those three to a non-active
> row would be exactly the invented badge this section refuses. **A session this tab has never
> subscribed to has no entry at all and renders no badge**, honestly: `SessionSummary` carries no
> running-turn field, so there is no wire fallback to build one from (§13 Q4's other half, still
> open). The per-session map is deliberately **never cleared on a session switch** — a row left on
> screen keeps its last known state and self-heals on the next replay, this file's own
> "honesty over freshness" precedent, rather than being silently blanked to `false`.
>
> **One sentence above is now simply history**: *"gui.md §3.6 rules one turn at a time,
> server-wide, so at most one session can be 'working' … the one the user is looking at."* gui.md
> §3.6 is superseded; N sessions can be `working` at once, which is what made the split necessary.
>
> **A recorded gap this reversal exposed and did not fix: `AppState.approvals` is not
> session-keyed.** `ui/App.tsx` renders `state.approvals[0]` with no session filter and
> `installSessionForSwitch` neither clears nor filters it, though `PendingApproval` already carries
> a `session` field nothing reads. Under one turn at a time this could not misfire; under N it can,
> and an approval raised in session A could hijack session B's screen after a switch. The
> Playwright spec asserts the honest requirement (`web/tests/e2e/concurrent-turns.spec.ts`), and
> that spec is **written and unrun**, so whether the client meets it today is **unverified**.
> Pre-existing, not introduced by Tasks 10/11, and named rather than assumed green.

Sidebar actions: switch (the `stream/unsubscribe` → `session/resume` → `stream/subscribe` chain,
sequential per §4.3), new, and close (`session/close`). No delete: gui.md §7.4 rules
`session/delete` as a hidden-marking append, and it is gui.md §8's item **8**, after this client.
The method exists on the wire today (it landed with item 8's protocol half), which is exactly why
§10.4's partition puts it in the `NEVER` bucket by name rather than leaving it unmentioned —
"absent from the protocol" and "present and deliberately unreachable" are different claims, and
only the second one is true.

**The project button (2026-10-04).** One row sits between the top strip and the search field: a
folder icon, the project's folder name, a chevron. It names the project this tab is on —
`connected.workspace`, the daemon's own cwd from `initialize` — and its tooltip is the full path. A
daemon serves exactly one project folder, so the button names a project; it does not choose one. It
draws nothing until the handshake has set `workspace`.

What a click does depends on one bit, the launch flag of §2.3:

- **Flag present (the Mac app).** The click calls
  `window.open("hephaestus-app:project-menu?x=<X>&y=<Y>", "_blank")`. X and Y are the button's
  bottom-left corner in CSS pixels from the viewport's top-left, rounded to whole numbers and never
  negative (`runtime/projectMenu.ts`). The shell answers with its own native menu. The page sends
  nothing else, gets nothing back, and never sees a path.
- **Flag absent (a plain browser).** The click toggles a small popover under the button. It shows
  the full path as selectable text and one line: "To work on another project, run `hephaestus gui`
  in its folder." Escape, a click outside, Tab, or a second click on the button closes it.

The page still never asks which host it is in. It reads one flag the host may have set, and the flag
says what the page can offer (a native menu), not which host it is running in. electron-shell.md
§5.2's amendment of 2026-10-04 has the shell's side. `main.tsx`, the composition root, supplies
both to `ui/App.tsx` as props: `projectMenuOffered()` (`runtime/secret.ts`) as `projectMenuOffered`,
and `requestProjectMenu` (`runtime/projectMenu.ts`) as `onRequestProjectMenu`. They are props, not
imports, because §2.4 lets `ui/` reach `runtime/` only through the store: `ui/` cannot import
`runtime/secret`, and the module that holds the flag also holds the auth secret.

### 6.3 The composer and the keys

The composer is a multiline `textarea`. That is a genuine addition over the TUI's single-line
editor, and it is why several of the TUI's editing keys become `NOT_PORTED` rows (§9): a browser
textarea owns editing, and re-implementing readline over it fights the platform for no gain.

| Key | Behaviour | Note |
|---|---|---|
| `Enter` | Send | Plain text is `turn/submit`; a leading `/` is a command (§6.4) |
| `Shift+Enter` | Newline | The browser-native expectation; the TUI has no multiline to differ from |
| `Esc` | Close the open overlay; else, if a turn is running **and `Steering` is served**, `turn/interrupt`; else clear the composer | The TUI's order is composer-first (`crates/tui/src/screens/session.rs:143-152`); the web inverts the last two because a browser has a visible Stop button and clearing text with `Esc` is not a web idiom |
| `Cmd/Ctrl+K` | **Not bound in v1** | The web form of `/sessions` is the always-visible sidebar (§6.2), which needs no chord to reach — so a switcher overlay for it was never built, and binding a chord to focus a thing that is already on screen would be an affordance with no job. *Amended 2026-08-30: this row ruled the chord; the code does not bind it (`ui/Composer.tsx` handles `Enter`/`Shift+Enter` only), and the spec is corrected rather than the code padded* |
| `⌘/Ctrl+Enter` | — | Deliberately unbound; see §7.1 on why the approval takeover must not be answerable by a submit chord. Proven on the wire: `web/tests/e2e/steering.spec.ts` asserts `Meta+Enter` and `Control+Enter` leave both the draft and the turn untouched |

While a turn is running the composer stays live: typing is always allowed, and a submit becomes
either a `turn/steer` (when `Steering` is served) or a visibly queued line (§8.2). While a
request occupies the slot and a submit is already queued, a further submit is refused with a
notice — never a silent second queue slot.

**No composer at all when `TurnExecution` is not served**, replaced by the honest notice §4's
rule demands. There is no fabricated-append fallback (§6.4).

### 6.4 Slash commands — what survives, what becomes UI, what is dropped

The TUI has eleven (tui-crate.md §5.3; `crates/tui/src/command.rs:18-65`). *Twelve as of 2026-09-02 — `/compact` joined and **survives** in this client too; its row is below.*

| TUI command | Web v1 | Why |
|---|---|---|
| `/sessions` | **Becomes UI** — the sidebar is always visible; the overlay is redundant | gui.md §4.4 |
| `/new` | **Survives**, and also a sidebar button | The typed fast path is worth keeping |
| `/status` | **Becomes UI** — a popover off the status bar with the capability roster, protocol/schema/server versions, and the session id | tui-crate.md §5.4 moved these facts off the bar and behind a command; a popover is the same move |
| `/model` | **Survives** — `/model <name>`, resolved against the roster and gated on `Models` being served | The row's own condition is **satisfied**: `models/list` (gui.md §7.1) landed as item 3, before this client, so the roster is on the wire and the picker is no longer a fabricated list. A session's model is fixed at creation, so this runs the new-session chain with an explanatory notice (Constraint 4). *Amendment 3: this row read "Dropped in v1" until 2026-08-30* |
| `/context` | **Dropped** | `ContextView` rendering is an inspector feature, not in gui.md §1.4's slice |
| `/log` | **Dropped** | Same; cli-crate.md §4.1 keeps the REPL as the conformance tool |
| `/seq` | **Dropped** | Same — the provenance walk is the REPL's job |
| `/export` | **Survives** — the trace pane's `Session log ⤓` button (added 2026-09-04) | *This row read "Dropped, and this one is a security ruling" until 2026-09-04, on the argument that `log/export` takes a **client-supplied server-side path**, safe only because a unix socket is what puts a `Server` on the wire (`crates/server/src/transport.rs:270-280`, gui.md §6.2). **The security ruling is not weakened; its subject is gone.** `log/export` left the protocol at gateway-crate.md §9 (`PROTOCOL_VERSION` 2→3, with a tripwire test in `crates/protocol/src/request.rs` asserting it is not a known method), so the row named a method that no longer exists. What ships instead is the TUI's own mechanism, verbatim: `log/events` paged from `Seq(0)` and written client-side as JSONL (`Command::Export`'s own doc says the same). A browser download writes to the **user's** download directory through the browser's own save path and never names a server path, so the objection this row raised is not one this affordance has. observability.md §4.7, §12 Amendment 8* |
| `/wire` | **Dropped** | An inspector, not in the slice. The rejected-alternative table in tui-crate.md §5.6 kept the raw view because "the provenance walk and wire debugging are needs this repo exercises constantly" — they are, and the REPL and the TUI both still serve them |
| `/help` | **Becomes UI** — a shortcut sheet | |
| `/quit` | **Dropped** | A tab has no terminal to restore; closing it is quitting |
| `/compact` | **Survives** (added 2026-09-02) | compaction.md §9.1 ships the manual compaction in **both** clients, deliberately: it is a user-facing action, not an inspector. No argument — the harness owns the cut (§6.1). The reducer's `compact` case sends `turn/compact` on the ordinary slot (§10.4), holds a `compacting` placeholder until the reply, and renders `compactionOutcomeSentence`'s line — the same sentence, byte for byte, that `crates/tui/src/render.rs` renders, which is why this is the rare row where the two clients are not merely equivalent but identical |

**No `log/append` fallback arm.** The TUI keeps one for a server that does not serve
`TurnExecution`, fabricating the five-draft `say` batch (tui-crate.md §5.2). This client does
not.

| Option | Verdict |
|---|---|
| Port the fallback arm | **Rejected.** It makes a browser mint event drafts — the one thing a wire-only client should never do — for a configuration (`Server::new` without the loop) that no gateway ever constructs. Its cost is a whole class of client-authored log shapes that could go wrong in a language with no `AppendError` to catch them. |
| **Capability-gate the composer instead** | **Chosen.** `TurnExecution` unserved ⇒ no composer, one honest notice. This is §4's rule applied without exception, and it removes `log/append` from this client's reachable method set (§10.4). *Amended 2026-09-04 (§12 Amendment 8's second half) with the counterpart fact, so this section's two statements about reachability agree: `log/events` **enters** that set in the same §10.4 partition, re-bucketed `NEVER → SLOT_BOUND` for the `/export` row above. One method leaves for a capability that is unserved, one joins for an affordance that now exists; neither is an erosion of the other's reason.* |

### 6.5 Visual identity (2026-08-30)

> **Superseded 2026-10-01** by [`docs/plans/ui-mac-native-plan.md`](../plans/ui-mac-native-plan.md):
> the client now ships the macOS-native look. The history below is kept as the record.

The client's look is **Claude Dark** — dark, and the default — with **Classical** as its light
twin, per the maintainer ruling recorded in
[docs/plans/ui-redesign-plan.md](../plans/ui-redesign-plan.md). That plan is the table of
record for every token value (surfaces, ink, accent, status, radii, fonts, motion) and the
design grammar derived from the two source systems' own readmes (elevation via rule, not
shadow; state as tint, not fill; mono micro-labels; no emoji, no icon library). The source
systems themselves — `Claude Dark Design System/` and `Classical/` — are committed at the repo
root, dropped in by the maintainer, and remain the ground truth the token layer traces back to.
Approved mockups (the visual acceptance target this redesign was built and checked against) are
committed under [docs/design/ui-redesign-mockups/](ui-redesign-mockups/): `ClaudeDark.dc.html`
and `Classical.dc.html`, self-contained HTML, open in a browser. This subsection is a pointer,
not a second copy — the plan and the mockups are where the values live.

The one theme *override* is user-controlled, not just OS-controlled (added 2026-08-30, superseding
the redesign plan's original "no toggle UI" non-goal): the header's ⋯ menu (`ui/Menu.tsx`, which
replaced `ui/StatusBar.tsx` on 2026-10-01) opens a Settings sheet (`ui/SettingsSheet.tsx`)
offering System/Claude Dark/Classical (now System/Dark/Light, below), which sets or
clears `data-theme` on `<html>` (`ui/theme.ts`'s `applyTheme`) and persists the choice under one
`localStorage` key — a client-local, web-only affordance with no protocol method and no TUI
counterpart.

The Settings sheet is no longer theme-only (2026-10-05): below Theme it has two groups that talk to
the daemon, each one entry in `SettingsSheet`'s list of groups. **Web search**
([websearch.md](websearch.md), 2026-10-03) holds the search provider's key, typed once and never
shown again. **MCP servers** (`ui/McpServers.tsx`) lists every server the daemon is configured with
(`mcp/servers` `list`, asked when the sheet opens) and adds, edits and removes the ones in the
user-scope file `~/.hephaestus/mcp.json` (`save`, `remove`); project and `--mcp-config` entries carry
a tag and are not editable, no particular server is built in, and a saved change reaches new
sessions only. Both are write-only for secrets: an environment or header value is typed into a
password input, leaves component state on Save or Cancel, rides one request and is held by no store;
the daemon answers with names, and an Edit's saved key comes back as an empty row marked "saved",
sent as `null` (keep what is stored) unless retyped. Both are ordinary requests on the one
in-flight slot (`runtime/methods.ts`'s `SLOT_BOUND`), so the reducer sends the list the moment the
key row's status reply frees the slot instead of refusing it.

**Visual identity superseded 2026-09-03 by
[docs/plans/ui-product-pass.md](../plans/ui-product-pass.md), the identity of record; the
architecture this section describes — one semantic token layer, themed twice, no raw hex,
semantic utilities only, per the 08-30 ui-redesign-plan — remains binding and is what the
product pass built on rather than replaced.** In turn, on 2026-10-01 that identity was superseded
by the macOS-native look in [docs/plans/ui-mac-native-plan.md](../plans/ui-mac-native-plan.md),
with token values sampled from the user's reference screenshot.

*(Amended 2026-09-03.)* From 2026-09-03 until 2026-10-01 the shipped identity was **"The Ledger
and the Forge"**: graphite surfaces themed twice as "iron at night" (dark, default) and
"workbench daylight" (light), a `--heat` accent rationed to live activity and the primary
action, a `--steel` accent for structure, `--accent` kept as `--heat`'s alias so every existing
utility keeps compiling, and Bricolage Grotesque (display) over IBM Plex Sans/Mono (body/label).
The signature elements were the **seq rail** — a tick per event down the transcript's left edge,
tool cards hanging off it, a compaction folding into a pleated strata band — and the **heat
gauge** — the composer's context-budget bar, `data-heat-state` one of
`cold | warm | hot | quenched | unknown`. The shell gained a third column, the **bench**
(Plan/Changes/Skills/MCP/Children as one stacked instrument group) — the layout change the 08-30
plan had left a non-goal and this pass explicitly lifted. Until 2026-10-01 the Settings sheet's
theme picker offered System / **Iron at night** / **Workbench daylight** in place of Claude
Dark/Classical (it now offers System / Dark / Light); the mechanism above — the `data-theme`
attribute, one `localStorage` key, client-local, no protocol method — is unchanged.
`Claude Dark Design System/` and `Classical/`, and the mockups under `ui-redesign-mockups/`,
remain committed as the record of the identity they specced; they are no longer the client's
shipped look.

### 6.6 The trace view (2026-09-04)

Its own spec, [observability.md](observability.md); gui.md §8 item 12. **Not §6.5** — that number
was already taken by "Visual identity (2026-08-30)".

The middle column gains a **second view**, not a fourth column and not a route. A two-item
`role="tablist"` (`Transcript` / `Trace`) sat at the leading edge of the `StatusBar`, before the
session title, until 2026-10-01, when the macOS-native header replaced it with a `View` radio group
in its ⋯ menu (`ui/Menu.tsx`); `ui/App.tsx` holds `view` beside `activePanel`, stamps `data-view` on
the shell root, and renders `Transcript` or `TracePane` below the header. **The sidebar, the bench and the
composer are unchanged and stay on screen under both tabs** — the composer live and focusable, so
§6.1's "the composer is ALWAYS visible" ruling is not weakened; a reader who spots a runaway tool in
the trace can steer without navigating away. Below 1100 px the bench collapses exactly as it does
today and the trace pane takes the room; below 720 px the timeline strip keeps its height and
scrolls inside its own `overflow-x: auto` container rather than widening the page.

The pane holds four things (observability.md §4.3-§4.7): a three-lane **Input/Model/Tools timeline
strip**, three `aria-pressed` chips (Duration / Turns / Calls), a **step list** of `role="list"`
rows with search, and a **footer stats line**. Every figure on it is a **pure client-side fold over
the journal this client already receives from `Seq(0)`** — `projection/trace.ts` in the same shape
as `projection/chat.ts`, with `ui/traceFormat.ts`, `ui/traceLanes.ts` and `ui/traceRows.ts` as its
pure presentation siblings, all four separately tested with no DOM. **No new protocol method, no
notification, no capability, no event variant, no version bump** (observability.md §7, §7.2);
`AppState.trace` is a second `TraceLog` beside `chat`, fed by the one `stream_event` case that
already feeds the chat projection, reset on session switch and kept across a reconnect.

The one thing the pane sends is the **`Session log ⤓`** button, which pages `log/events` from
`Seq(0)` and writes JSONL client-side through a single `download_text` effect — the TUI's
`Command::Export` mechanism, verbatim, and the reason §6.4's `/export` row above is no longer a
security ruling. That is the single method this view adds to §10.4's reachable set.

---

## 7. Approvals

### 7.1 Composer takeover

> **Ruling: a pending approval replaces the input bar. The composer is not disabled beside a
> dialog; it is *gone*, and the approval occupies its place until it is answered.**

gui.md §4.5 rules it and names the convergence — deepseek, t3code and openclaw landed on
composer takeover independently. The property that matters is stated there in five words:
*impossible to miss, impossible to type past*.

Consequences that must be built, not assumed:

- **No button is focused by default, and `Enter` is not bound to any decision.** The takeover
  exists so an approval cannot be typed past; auto-focusing "Allow" so that an in-flight
  keystroke answers it would re-open the hole from the other side. The keys are the TUI's
  legend — `a` allow once, `Shift+A` allow always, `d`/`Esc` deny
  (`crates/tui/src/screens/approval.rs:190-196`) — plus three buttons. No timed
  "mis-click guard" on the buttons: a click is deliberate, so they answer at once, always.
  - **Amended 2026-10-01 (the macOS restyle's review B): the KEYS wait for a quiet second.**
    A person typing a steer when an approval arrives has the composer unmounted under their
    fingers, and their next letter would answer it (a capital `A` was allow-always). The
    single keys therefore answer only once the keyboard has been silent for 1000 ms, counted
    from the card appearing and from the last keydown of any kind (a bare modifier key, which
    is not typing, excepted). The delay is Firefox's `security.dialog_enable_delay` default,
    which exists for this case, so the earlier "a magic delay would be a constant with no
    provenance" no longer holds for it; it lives in `web/src/constants.ts` as
    `KEY_ARM_DELAY_MS`. In plain words: keys work once you have stopped typing for a second;
    buttons always work. The shortcut sheet says so.
  - Allow always is the **Shift key**, not the letter's case (Caps Lock made a bare `a`
    arrive as `A`), and a held key never answers. A key aimed at a text field belongs to that
    field and answers nothing, so the sidebar's search box stays usable during an approval.
  - Electron's Approve menu items click the buttons (`[data-approval-decision]`) instead of
    sending keys, so they work with a field focused and inside the quiet second
    (mac-app.md §3).
- **`Esc` means deny while the takeover is up**, not "close the dialog." There is no dismissal
  that leaves the request unanswered; the only exits are a decision, a server-side resolution
  (§7.5), or the transport dying (§4.5 rule 4). One rule sits in front of it (amended
  2026-10-01): an open panel, sheet or popover menu closes first, because the shell's own
  `window` capture listener decides before the takeover's `document` one can read the key, so
  one Esc closes one layer and a layer is never closed by a denial. With nothing open, an
  armed Esc denies.
- **The transcript stays scrollable behind it.** A human deciding whether to allow `bash …`
  frequently needs the two messages above it.

### 7.2 What it shows, in order

This repo's own scar, recorded in server-crate.md §6.4.5a and tui-crate.md §5.5: the TUI's first
approval modal read `tool call call_yo7r2z80`, then a policy reason, then a policy label — and
never once named the `curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"` that was
about to run. The user's report was exactly right: *"I don't know what I am approving for."* The
root cause was upstream (the wire prompt dropped `name` and `args`), and the wire now carries
five members. The client's obligation is to render them in the order that answers the question.

| Order | Content | Rule |
|---|---|---|
| 1 | **The tool name** (`bash`, `write`, …) | Prominent. It is what tells a reader which argument matters |
| 2 | **The arguments, in full** | Per-tool selection: `bash` → its whole `command`; `read`/`write`/`edit` → their `path`; anything else — including a call whose expected argument is missing or not a string — pretty-printed JSON (`crates/tui/src/screens/approval.rs:209-219`). **Wrapped, scrollable, never truncated and never ellipsised.** A `bash` line missing its tail is the whole bug |
| 3 | **The policy summary** (`Ask { summary }`) and policy label | De-emphasised. This is the WHY; it does not answer "what would run" |
| 4 | **The call id** | Dim, small, a correlation handle and nothing more |
| 5 | The three decisions | §7.1 |

Two CSS-level rules, because in a browser the truncation hazard has a different shape than in a
terminal:

- The argument block uses `white-space: pre-wrap` and `overflow-wrap: anywhere`, and its
  container scrolls. **It has no `max-height` without a visible scrollbar, no `text-overflow:
  ellipsis`, and no `-webkit-line-clamp`.** A test asserts the *tail* of a long command is
  reachable — the TUI has exactly this test
  (`the_modal_shows_the_whole_bash_command_wrapped_never_truncated`,
  `a_very_long_command_still_ends_on_screen`), and §10 ports both.
- The decision row is laid out so it can never be the thing pushed off screen — the TUI
  reserves a bottom row for the same reason (tui-crate.md §10's second amendment).

### 7.3 The sanitizer

gui.md §4.6 rules that bidi overrides, zero-width characters, look-alike quotes and padding are
neutralised before display, citing the two CVE-shaped fixes claude-code shipped:
`../claude-code/CHANGELOG.md:207` — commands "padded with tabs or invisible Unicode can no
longer hide part of the command" — and `:533` — relayed previews "not neutralizing
bidirectional-override, zero-width, and look-alike quote characters." Here are the exact rules.

The sanitizer is a **pure function in `projection/`**, `sanitize(text, profile) → { text, flags }`,
with two profiles. It is not a renderer and it produces no HTML.

**Profile `strict`** — tool names, tool arguments, policy summaries, tool-output previews, cwds,
session ids, and every error message. **Profile `prose`** — assistant and user message text.

| # | Rule | Applies | Provenance |
|---|---|---|---|
| S1 | **Bidi controls are escaped, not deleted.** U+202A–U+202E, U+2066–U+2069, U+061C, U+200E, U+200F each render as a visible marker naming the codepoint (`⟨U+202E⟩`) in a flagged style | both | `../claude-code/CHANGELOG.md:533`. Deleting them would silently change the text a human is approving, which is its own lie — the marker keeps the rendering both safe *and* faithful |
| S2 | **Invisible formatting characters are escaped the same way**: the Unicode `Cf` category, plus U+200B, U+2060, U+FEFF, U+00AD, U+180E, and the U+2000–U+200A space family | `strict` | `:207`. The space family is escaped rather than normalised, because collapsing it would change a command |
| S3 | **In `prose`, U+200D is preserved when it joins two Extended_Pictographic codepoints**, and escaped otherwise | `prose` only | Emoji ZWJ sequences are legitimate in a chat message and mangling them is a real cost; in a `bash` argument there is no such case |
| S4 | **Tabs render as a visible glyph plus their width; `\r` and every C0 control other than `\n` are escaped** | both | `:207` names tab padding directly. In HTML, default whitespace handling *collapses* tabs — the browser hides them the way a terminal's tab stops did |
| S5 | **Look-alike characters are flagged, never rewritten.** In `strict`, any non-ASCII codepoint is highlighted and the panel shows one line: "this text contains characters that are not plain ASCII — check them before allowing" | `strict` | `:533`'s "look-alike quote characters." Rewriting `“` to `"` would change what is approved. A confusables table was considered and rejected as a data dependency with a maintenance burden for a marginal precision gain over "highlight the non-ASCII"; a legitimately accented filename gets one highlight and one line, resolved at a glance |
| S6 | **No HTML sink exists.** `dangerouslySetInnerHTML` is banned by lint; assistant markdown renders via `react-markdown`+`remark-gfm` straight to React elements, with no raw-HTML plugin installed, so literal HTML in the source is dropped rather than rendered (§11.2, reopened 2026-08-30); ANSI is parsed to *data* and rendered as React elements, never through an HTML conversion (§11.2) | everywhere | The `prose` profile is not an XSS boundary — React's escaping is — but removing the sink entirely means there is no boundary to get wrong |
| S7 | **Nothing in an approval is truncated by the sanitizer.** It only escapes and flags; length is the renderer's problem and the renderer scrolls (§7.2) | `strict` | server-crate.md §6.4.5a: "what a human approves and what runs must be the same text" |

> **Ruling: the approval panel accepts only branded `Sanitized` strings.** `type Sanitized =
> string & { readonly __sanitized: unique symbol }` is produced by `sanitize` alone, so passing
> a raw server string into the panel is a **compile error**, not a review catch. This is the same
> technique §3.4 uses for id newtypes, applied where forgetting once is a vulnerability.

The sanitizer has its own attack table in layer-1 tests: an RLO-reversed `rm -rf`, a command
padded with tabs and a trailing comment, a zero-width-joined `curl`, smart quotes around a shell
argument, a `\r` line rewind, and an emoji family in `prose`. Each asserts both the rendered
output and that the escaped text still reassembles to the original verbatim — the TUI's
`wrap_never_drops_a_character` property (`crates/tui/src/screens/approval.rs:615`), restated for
escaping.

### 7.4 Capability gating binds both directions

> **Ruling: no approval UI is ever opened from a server that did not advertise `Approvals`.**

This is not defensive coding, it is a real review finding this repo already made once. The TUI's
first approvals implementation gated the *outbound* controls and left the inbound path ungated,
so "a server that never advertised `Approvals` could push an `approval/request` and this client
would open a modal and harvest the keystroke that answered it" (tui-crate.md §10). The fix is
`crates/tui/src/app.rs:970-976`: refuse with a banner, and **never queue the prompt**. Ported
verbatim, with the same test — an unadvertised `approval/request` produces a banner and no
takeover.

The rule is general, and applies in both directions to every capability:

| Capability | Outbound gate | Inbound gate |
|---|---|---|
| `TurnExecution` | no composer (§6.3) | — |
| `Steering` | no Stop button, no steer-on-submit, `Esc` does not interrupt | — |
| `Approvals` | no `approval/respond` is constructible | `approval/request` refused with a banner |
| `Compaction` | no affordance at all — still `not_yet_served` (server-crate.md §6.4.6) | — |
| `Models` | no `/model` command, no roster in the status popover, and — when the roster is empty or the capability unserved — no session is created at all (§6.1, §8.1) | — |
| `Blobs` | no `blob/get`, ever (its read path is the `GET /blob/{hash}` HTTP accelerator, not the RPC method — Ruling B3a); `blob/put` IS constructible, for paste-to-attach (§11.3's update, batch G2) | an image block renders a real, sized `<img>` when served AND the accelerator resolves it (`GET /blob/{hash}` is real as of batch G2b — §11.3's own update), else the **inert placeholder**; every real daemon serves `Blobs` unconditionally (CLAUDE.md), so the placeholder branch is reachable only against an unserved connection, proven at the unit level (`reducer.test.ts`), not by an e2e |
| `Export` | moot: `/export` is dropped outright (§6.4), and `gateway-crate.md` §9 deleted `log/export`, `Response::Exported` and `Capability::Export` from the protocol outright — the enum has no such variant today | — |

### 7.5 Two clients, one approval

gui.md §5.3 rules broadcast to every subscribed connection, first answer wins, and "always emit
a `resolved` notification — including when a turn interrupt or completion clears the request."
gui.md §5.4 rules that a newly-subscribed client receives any still-pending approval.

The client's obligation is to dismiss its takeover when someone else answered. **It can do that
today, from the event stream, with no new notification:** `orchestrator::gate` appends
`ApprovalDecided` after consulting the approver and maps all five decisions — including
`TimedOut` and `Cancelled` (server-crate.md §6.4.5a) — so every terminal outcome of an approval
is a journal event flushed to every subscriber at append time (§6.4.2).

> **Ruling: the takeover closes on the first of (a) our own `ApprovalRecorded` reply, (b) an
> `ApprovalDecided` journal event naming the same `ToolCallId`, or (c) the `approval/resolved`
> notification naming the same `ApprovalId` — whichever arrives first. Cases (b) and (c) render a
> one-line notice saying the decision was made elsewhere and what it was, and both are
> idempotent, so the second arrival is a silent no-op rather than a second notice.**
>
> **Both (b) and (c) are gated inbound on `Approvals`** — protocol-amendments-gui.md §5.3's
> general rule, *the capability that gates an affordance gates every inbound datum whose only use
> is that affordance*: an unadvertised server's `ApprovalDecided` or `approval/resolved` produces
> a banner and **changes no dialog state**, exactly as an unadvertised `approval/request` does
> (§7.4).

*(Amendment 3's §7.5 half, applied 2026-08-30: (c) was added as a third trigger, and §12.3's
narrowing was not withdrawn — it became a question answered with evidence. **Measured:** on this
server's dispatch order, `approval/resolved` reaches a subscriber **before** the `ApprovalDecided`
journal event, so (c) fires first in practice and does buy latency. The narrowing "(c) buys
nothing (b) does not" is therefore **falsified**, and both triggers stay, because (b) is the one
that still works for a decision the notification never describes.)*

What the event stream does **not** provide is §5.4's replay — a client attaching mid-approval
sees no pending prompt, because `approval/request` was a notification sent before it subscribed.
That half is still required, and the client depends on it: on subscribe, a pending approval must
arrive. It landed with gui.md §8 item 2, which is why §8 sequences multi-client before this
client.

---

## 8. Honest states

**Five** states this client must get right, because each is a place where a comfortable lie is one
line away. *(Four until 2026-09-04; §8.5 is the trace tab's, observability.md §12 Amendment 5. The
count in this sentence moves with the list below it — a list that grows while its count sentence
does not is exactly the drift §10.4's re-counting amendments exist to catch.)*

### 8.1 No provider

The end of the discovery ladder (provider-wiring §3.9): no Ollama, no `ANTHROPIC_API_KEY`, no
`OPENAI_API_KEY`, no `hephaestus.toml`. A submitted turn fails `-32005` with an `ErrorData::Storage`
whose detail names the missing provider (`crates/tui/src/app.rs:1390-1395`).

> **Ruling: rendered as a friendly inline notice — what happened, that the session and its event
> log remain real and valid, and the three ways in (run Ollama, set a key, write
> `hephaestus.toml`) — never an error wall.** The status surface reads `no provider` from the
> start, so the notice confirms what the screen already said rather than springing it.

Verbatim from tui-crate.md §5.7, including its reasoning: this is `Enforcement::Unenforced`'s
instinct applied to a UI. A predictable, legitimate state gets a label that tells the truth
calmly. Every *other* `RpcError` keeps its typed rendering with the recovery hint. And by §4.4's
R7, none of this touches the socket: a missing provider is a domain failure, not a transport
one.

**This is a different surface from §6.1's `no_provider` entry state**, worth naming explicitly
since both render a similar sentence: this section is a session that already exists, whose
`turn/submit` failed `-32005` — the composer was already live and stays live, and the notice
lands as an ordinary chat item beside it. §6.1's `no_provider` is the earlier case, an empty
`models/list` roster before any session could be created at all — through 2026-08-30 that
terminal state showed the notice **instead of** a composer; the maintainer ruling recorded in
§6.1 struck that, so a submit attempted there now also renders inline rather than having nowhere
to go. The two notices are deliberately worded differently (never sharing a sentence, §6's own
"two missing facts never share a sentence" rule) precisely because they name different facts: one
missing model, one missing session.

### 8.2 One turn at a time

gui.md §3.6 rules one turn at a time, server-wide, in v1 — "and the UI says so plainly rather
than queueing silently."

> **Ruling: the queue is visible or it does not exist.** A submit that cannot be sent because
> the slot is occupied is echoed into the transcript immediately as a `pending` user item
> (§5.3c), so the user can see their line sitting there. The composer's placeholder says the
> rule outright — "one turn at a time (v1)" — whenever a turn is running. A *second* queued
> submit is refused with a notice; there is one queue slot and it is on screen.

The TUI already solved this honestly (`App::queued_submit`, and the echo-on-queue rule its test
`queued_submit_echoes_once_and_refused_submit_echoes_nothing` pins). What the web adds is the
cross-session case: another session's turn makes *this* session's submit sit unanswered, because
dispatch defers non-control frames until the running turn ends (server-crate.md §6.4.4). The
client cannot distinguish that from a slow turn — it only knows its request is outstanding — so
it does not guess. It shows the queued line, the elapsed time, and the rule.

### 8.3 Crash repair on resume

`session/resume` runs crash recovery and answers `SessionResumed { summary, repaired }`
(server-crate.md §5.5), where each `RepairAction` distinguishes "the tool ran and we lost the
result" from "the tool never started."

> **Ruling: a resumed session announces its repairs; it never hides them.** One `notice`
> summarising the count and the kinds, plus the repair events themselves rendering through the
> ordinary projection (§5.2) — the synthetic `ToolResult`s appear as `⊘` cards with their
> reason, the `TurnEnded { Interrupted }` as a turn note. This is cli-crate.md §8's `repaired:`
> lines and tui-crate.md §5.1's rule, in a browser.

Note the one thing that must not be inferred from a repair: `TurnEndReason::Interrupted` means
*process death*, not a user interrupt — a live interrupt closes the turn as `Aborted`
(server-crate.md §6.4.5c). The projection renders the two differently, and the wording matters:
one says "the harness stopped between steps," the other says "you stopped it."

### 8.4 Disconnected

> **Ruling: a disconnect is a banner, a disabled composer with its text intact, failed echoes
> with a Resend affordance, and never a silent drop.** §4.5 states the mechanics; this is the
> UX contract they exist to satisfy.

The banner names the state honestly and distinctly: `reconnecting in Ns` (backoff, with a Retry
now button), `offline — waiting for the network` (R5, and no countdown, because no timer is
running), `cannot connect: <typed reason>` (blocked, R4, with the remedy and a Retry button).
Three different states with three different sentences, because "Reconnecting…" shown while
nothing is scheduled is the lie t3code names in its corollary — a healthy-looking spinner over
"a reconnect that is not actually scheduled"
(`../t3code/docs/internals/connection-runtime.md:88-91`).

jcode's iOS scope doc asserts the outcome — "Error and disconnect banners that never silently
drop user input" (`../jcode/docs/IOS_APP.md:99`) — and, checked, says nothing about what happens
to text typed while disconnected. This spec's §4.5 rule 3 is that missing half.

### 8.5 No timing yet (2026-09-04)

> **Ruling: a trace tab with nothing to measure says `no timing yet — run a turn` and renders no
> stats line at all — never a screenful of zeroes, and never a figure the log did not say.**

The fifth state, and the first one whose lie would be *arithmetic* rather than prose. A session
with no completed request has no durations, no tokens and no cache accounting, and every one of
those has a plausible-looking zero available to print. The full ruling and its six sub-cases live
in [observability.md](observability.md) §4.8, because they are that spec's to state; the four that
bind this client's honesty vocabulary are named here so the list is complete without the reader
leaving:

- **No metrics at all** — the strip carries `no timing yet — run a turn` in the label gutter's own
  quiet register; the stats line does not render; the step list still renders every row it has,
  because rows come from events and events exist.
- **A provider that reports no usage** — no token group, no cache group, no tok/s; the duration and
  count groups still render, because latency is measured by the harness and does not depend on the
  provider saying anything. Cache is **excluded** from the line rather than printed as `0%`.
  observability.md §4.8 state 2 records the half of this that the wire *cannot* discriminate — an
  endpoint that reports usage but keeps no prefix cache reads `cache 0%`, indistinguishable from a
  real miss — as a gap with its price, rather than inventing a sentence the client cannot derive.
- **A partial / in-flight turn** — the open span is drawn to *now*, marked `data-live="true"`, with
  **no duration figure**; its tokens and latency are excluded from every footer figure until the
  metrics land. Never a number that grows past what the log has said.
- **A non-monotonic clock** — `Timestamp` is wall-clock and is authority for nothing
  (events-crate.md §5.1). A span whose end precedes its start is clamped to zero width, **counted,
  and named**: `2 intervals excluded — clock went backwards`, rather than a negative bar or a
  silent drop. This is `formatDuration`'s own refusal to hide a negative, one level up.

The state this section does **not** have is "a resumed session whose history predates the client":
the client subscribes from genesis (§4.6), so the trace covers the whole log or the subscription
itself failed — and a failed subscription is already §8.4's banner.

---

## 9. The `NOT_PORTED` table

gui.md §4.3: every TUI affordance the web client deliberately lacks, with a reason, enforced by
a test. Provenance: jcode keeps exactly this — a `PORTED` table of
`{ chord, action, tui }` (`../jcode/crates/jcode-desktop2/src/keymap.rs:215-219`), a
`NOT_PORTED: &[(&str, &str)]` of `(chord, reason)` pairs (`keymap.rs:647-661`), and a test
`ported_and_unported_lists_do_not_overlap` (`keymap.rs:1116-1124`) that fails when an entry
appears in both. Both tables are printed by `--keys` so the parity list is discoverable to users
and not only to readers of the source (`../jcode/crates/jcode-desktop2/src/cli.rs:413-436`).

**One thing jcode cannot do, and we can.** Its invariant is *no overlap only*: nothing asserts
that every TUI binding lands in one table or the other, and it structurally cannot — `jcode-desktop2`
has no dependency on the TUI crate, so there is no machine-readable set to diff against. We are
in one repository with a codegen pipeline already built (§3.2), so a third of the table can be
made total by construction.

> **Ruling: two committed tables plus a generated key set.**
>
> - `TuiAffordance` is a string-literal union in `web/src/notported/affordances.ts`. Its
>   **slash-command members are generated** — a Rust test in `crates/tui` writes
>   `web/src/notported/tui-commands.generated.ts` from the `Command` enum
>   (`crates/tui/src/command.rs:18-65`) under the same drift discipline as §3.2 — so adding or
>   renaming a TUI command breaks this table. Its key and behaviour members are declared by
>   hand, because a ratatui keymap is not a machine-readable set.
> - `PORTED` is `as const satisfies Partial<Record<TuiAffordance, string>>`, each entry naming
>   the web equivalent.
> - `NOT_PORTED` is `as const satisfies Record<Exclude<TuiAffordance, keyof typeof PORTED>, string>`,
>   each entry a reason.
>
> The `Exclude` makes **overlap a compile error** (an entry in both is an excess property) and
> **omission a compile error** (a missing key fails the `Record`). A Vitest test re-asserts both
> at runtime, so a loosened annotation still fails something, and asserts every reason is
> non-empty — jcode's reasons are what "turns drift into a reviewed decision" (gui.md §4.3), and
> an empty string would be a row without one.

**As built (Task 17), and this is the measurement's third part.** `ALL_TUI_AFFORDANCES` holds
**44** members — 11 generated slash commands, 11 hand-declared key affordances, 22 hand-declared
behaviours — partitioned **28 `PORTED` / 16 `NOT_PORTED`**, with nothing in both and nothing in
neither. Overlap and omission are each proven to be compile errors by a committed
`@ts-expect-error` fixture, not merely asserted in prose; `web/src/notported/tables.test.ts`
re-derives both properties from the values at runtime so a loosened annotation still fails
something; and `crates/tui/tests/web_parity.rs` (4 tests) pins the generated slash list against
the `Command` enum by set, by byte, and by the regeneration command named in the failure message.
**The table stayed a deliberate list, not a drift log** — and the one row that expired did so as
designed: `/model` moved from `NOT_PORTED` to `PORTED` the moment `models/list` landed
(Amendment 3), which is the row's own stated condition being satisfied rather than a reason being
quietly rewritten. `search-in-scrollback` still carries its expiry condition in the reason string
for the same purpose (§13 Q6).

**Amended 2026-09-02 (compaction-plan.md Task 12/13, Amendment 9's §9 half) — one `PORTED` row,
and six deferrals that deliberately are *not* rows here.**

`ALL_TUI_AFFORDANCES` is now **46** — 12 generated slash commands (`/compact` joined when
compaction-plan.md Task 13 added `Command::Compact` and regenerated
`tui-commands.generated.ts`), 11 key affordances, 23 behaviours — partitioned **30 `PORTED` /
16 `NOT_PORTED`**. The single change is `/compact` landing in `PORTED`, reason: *the composer's
own `/compact`, issuing `turn/compact` and rendering the outcome sentence + the compacting
placeholder, compaction.md §9.1.* Nothing moved out of `NOT_PORTED`; nothing expired.

**compaction.md §9.2's six deferrals are a separate closed set, in
`web/src/notported/compactionDeferrals.ts`, and this is a correction to that spec's own last
line.** §9.2 says each deferral "becomes a committed `NOT_PORTED`-style row … in the table
web-client.md §9 already enforces". It became a committed row with a reason string enforced by a
`Record` type and a Vitest re-derivation — the *discipline* §9 rules — but **not a row in
`NOT_PORTED`**, because `NOT_PORTED`'s keys are typed `Exclude<TuiAffordance, keyof typeof
PORTED>` and none of the six is a TUI-parity fact. Two are inherited architectural rulings with
no TUI counterpart at all (no async runtime; no seventh tool); the other four are new
client-surface scope decisions the TUI does not have either — `crates/tui` gains **none** of the
six. Folding them into `TuiAffordance` would push them through a `PORTED`/`NOT_PORTED` partition
that does not describe them and would inflate a count that was never meant to carry them.

`diffDeferrals.ts` (diffs.md §6.2) established this shape one capability earlier and it is kept
as **one** precedent rather than re-argued: an independent closed set, `Record<K, string>` rather
than `Exclude`-shaped because there is no "ported" counterpart to partition against, with its own
`.test.ts` re-deriving completeness and non-empty reasons at runtime. **The rule §9 actually
rules — a closed list, a reason per member, never an empty string, enforced by a type and
re-checked at runtime — holds for all three tables.** compaction.md §9.2 is corrected in place to
say "its own committed table under §9's discipline" rather than "a row in `NOT_PORTED`".

**Amended 2026-09-03 (skills-plan.md Task 14/17, Task 18's Amendment 8 — two `PORTED` rows, and
the count re-derived rather than incremented).**

`ALL_TUI_AFFORDANCES` is now **48** — 14 generated slash commands (`/skills` and `/skill` joined
when skills-plan.md Task 14 added `Command::Skills`/`Command::Skill` and regenerated
`tui-commands.generated.ts`), 11 key affordances, 23 behaviours — partitioned **32 `PORTED` /
16 `NOT_PORTED`** (re-counted from `web/src/notported/tables.ts` as it stands, per the discipline
the compaction amendment above established: **re-derived, not incremented**). Both new commands
land in `PORTED` in the same change that adds them to the TUI, because skills.md §10.1 rules it
in so many words — *"the web client gets both affordances in the same change"* — so this is the
first time this table has grown by two rows neither of which was ever a `NOT_PORTED` row waiting
on a condition. Their reasons:

- **`/skills`** — *the composer's `/` menu, populated from `skill/list` (`Capability::Skills`-
  gated, greyed entries carry their skip reason), skills.md §10.2.* The skip reasons are the
  point: §2.5's honesty vocabulary is a value on the wire, so the web client can render *why* a
  candidate was not listed instead of silently omitting it — which is the same claim §8's honest
  states make about every other absence in this client.
- **`/skill`** — *the same `/` menu resolving a chosen (or typed) name to one `SkillInvocation` on
  `turn/submit`, no other content, skills.md §7.1/§7.2/§10.2.*

**Nothing moved out of `NOT_PORTED` and nothing expired** — the numerator and the denominator
both moved by two, which is the shape of a genuinely new affordance rather than a deferral coming
due. **Skills contributed no `*Deferrals.ts` table**, unlike diffs, compaction and todo: its own
deferrals (model-autonomous triggering, skill authoring, bundled resources, positional arguments)
are v1.1 scope decisions that the **TUI does not have either** and that no client-surface ruling
turns away — there is nothing to partition against, and inventing a fourth deferral table to hold
nothing would inflate a count that was never meant to carry it.

**Amended 2026-09-03 (subagents-plan.md Task 12, Amendment 9) — a *web-only* affordance, which is
the direction this table does not model.** Subagents' **child card** (the `task` tool card with
its child row, `completed`/`failed` state and "watch" control, subagents.md §10.1) is a web
affordance with **no TUI counterpart** — the same reverse-direction asymmetry diffs.md §10 Q10
recorded for the **diff panel**, and the same reason: `ALL_TUI_AFFORDANCES` enumerates *TUI*
affordances the web client lacks, not the converse, so neither belongs in `PORTED` or
`NOT_PORTED` and the counts above are unchanged by this item (subagents contributed **zero** rows
and zero `*Deferrals.ts` tables). Whether the TUI should gain a child affordance at all is open —
subagents.md §13 Q7, which rules the omission deliberate for diffs.md §10 Q10's reason: the TUI's
value is a fast terminal transcript, and a session-switching card is a GUI affordance.

**Amended 2026-09-19 (gui.md §8 item 8's UI half) — one row moves `NOT_PORTED → PORTED`, the row
expiring exactly the way `/model` and `/export` already did.** `key:overlay-d-delete` — the TUI
overlay's own `d` = hide key — moves out of `NOT_PORTED`: its former reason cited gui.md §133's
ruling ("the web client does not call `session/delete`"), which this item supersedes. The sidebar
row grows a two-step inline delete affordance (`ui/Sidebar.tsx`'s `data-session-delete`/`-confirm`/
`-cancel`, never the browser's own `confirm()`), available for an open or a closed session (gui.md
§7.4: hiding a closed session is the common case), and `session/delete` itself RE-BUCKETS `NEVER →
SLOT_BOUND` in §10.4's own partition (see that section's own amendment). `web/src/notported/
tables.ts` now stands at **34 `PORTED` / 14 `NOT_PORTED`** — `ALL_TUI_AFFORDANCES` unchanged at
**48**, since the row already existed, just on the other side (the identical arithmetic `/model`'s
and `/export`'s own moves state). *This paragraph's own before-count (32/16) is the skills
amendment's own recorded figure two paragraphs above; the intervening `/export` move
(observability-plan.md Task 5) is recorded in gui.md §8 item 12's own history and this section's
own §10.4 companion note rather than a separate dated paragraph here — a pre-existing gap in this
particular table's own paragraph trail, named rather than silently smoothed over by this item's
arithmetic.*

**Amended 2026-09-21 (concurrent-turns-plan.md Task 11/13, concurrent-turns.md §9.3 / §12
Amendment 9) — two more *web-only* additions, and the counts are unchanged by both.** This is the
third time this table has recorded the reverse direction, after the diff panel (diffs.md §10 Q10)
and the child card two paragraphs above, and the reason is unchanged: `ALL_TUI_AFFORDANCES`
enumerates *TUI* affordances the web client lacks, never the converse, so neither of these belongs
in `PORTED` or `NOT_PORTED`. `web/src/notported/tables.ts` and
`crates/tui/tests/web_parity.rs` are **byte-identical** before and after this item, asserted by
`git diff` rather than assumed — **34 `PORTED` / 14 `NOT_PORTED`, `ALL_TUI_AFFORDANCES` still
48** — because this pipeline adds no TUI command and the two additions below are web-side.

- **The roster — which is the sidebar.** subagents.md §10.1 declined a roster panel and named the
  condition that would build one (*"the first thing §2.4's unlock should build"*); that unlock
  landed, so the panel is built — as live status on **every** sidebar row this tab has data for,
  not as a second list of the same rows. §6.2's own amendment above has the vocabulary and its
  honesty boundary.
- **The `task` card's `background` state.** `ChildStatus` gains a fifth member between
  `ChildDetached` and `ChildSettled`, mutating the existing child row rather than pushing a second
  chat item, with the existing watch control relabelled *"running in background — watch"*. The
  TUI deliberately renders **neither**: concurrent-turns.md §9.2 rules it gains per-session
  running state in its session overlay *and nothing else*, so a background-child card stays
  web-only for the same reason the diff panel does. subagents.md §13 Q7 is unchanged and still
  open; **the new question this pipeline opens is §13 Q4's, not Q7's** — a roster showing every
  session's running state is exactly what a TUI holding one connection and one subscription cannot
  honestly render, and both clients now stop at the same line for the same reason.

The initial table, walked from tui-crate.md §5.3's command list, §5.5's deferral list, and
§5.1/§5.2/§5.8's affordances.

**Ported (29 of the 45 affordances, with their web form — updated 2026-08-30, streaming
markdown moved in from Not ported below):**

| TUI affordance | Web form |
|---|---|
| chat-first entry, no gate (§5.1) | same, §6.1 |
| `--continue` — resume most recent for this cwd | the default on load, §6.1 |
| `/sessions` overlay (§5.1) | the always-visible sidebar, §6.2 |
| overlay `Enter` switch chain | sidebar row click, same three-request chain |
| overlay `n` new | `/new` and the sidebar button |
| overlay `c` close | sidebar close action |
| `/new` | survives as a command, §6.4 |
| `/status` facts (§5.4) | status-bar popover, §6.4 |
| `/model` picker (§5.8) | the model-picker chain in the status popover, §6.4 — **moved here from the not-ported table on 2026-08-30**, when its own recorded condition ("Returns with `models/list`") was satisfied |
| `/help` | shortcut sheet, §6.4 |
| `Enter` sends (§5.2) | same, §6.3 |
| `Esc` closes the open overlay | same, §6.3 |
| `Esc` interrupts a running turn (§10) | same, plus a visible Stop button |
| mid-turn steer (§10) | submit while running, when `Steering` is served |
| approval modal, args-first (§5.5 amendment) | composer takeover, §7 |
| the chat-item projection (§5.6) | §5.2 |
| tool cards updated in place by call id | §5.3a |
| `StreamDelta` accumulation | §5.3b |
| local echo + reconciliation (`EchoState`) | §5.3c |
| thinking rendered dimmed | §5.2 |
| journal events hidden by default, seven exceptions | §5.4 |
| `Shadow` as a one-line notice | §5.4 |
| `Preamble` as `session started · N tools` | §5.2 |
| spinner + `turn N · Ns` elapsed | status bar, §6.2 |
| token totals from `Metric` | status bar |
| capability gating, both directions (§4, §10) | §7.4 |
| the no-provider notice (§5.7) | §8.1 |
| streaming markdown rendering (§5.5) | assistant/streaming prose renders GFM markdown via `react-markdown`+`remark-gfm`, §11.2 — **moved here from the not-ported table on 2026-08-30**, a second inversion alongside mouse-support below: `crates/tui` still defers its own markdown rendering (tui-crate.md §5.5), but the web client's own reason not to — "it is the HTML sink §7.3 S6 removes" — no longer holds |
| `/export` | the trace pane's `Session log ⤓` button, §6.6 — **moved here from the not-ported table on 2026-09-04**, because both clauses of its reason were dead: `log/export` left the protocol at gateway-crate.md §9 (`PROTOCOL_VERSION` 2→3, tripwire test), and a browser download names no server path (observability.md §4.7, §12 Amendment 3) |

**Not ported (14 rows, each with its reason — this is the committed table's content).** *Fifteen
until 2026-09-04, when `/export` moved to the ported table above — see the row's own note there and
the finding below.*

| TUI affordance | Reason |
|---|---|
| `/context` | inspector, not in gui.md §1.4's slice |
| `/log` | inspector; the REPL keeps the conformance-tool job (cli-crate.md §4.1) |
| `/seq` | inspector; the provenance walk is the REPL's |
| `/wire` raw view (§5.6) | inspector; not in the slice. `/log` and `/seq` are absent for the same reason |
| `/quit` | a tab has no terminal to restore |
| `log/append` fallback arm (§5.2) | a wire-only client must not mint event drafts; the composer is capability-gated instead (§6.4) |
| word-wise cursor motion (`Alt+←/→`) | the browser textarea owns editing; re-implementing readline over it fights the platform |
| kill-to-end-of-line | same |
| input history on `↑`/`↓` (§5.2) | collides with cursor movement in a multiline composer; browser undo covers the recovery case |
| `PgUp`/`PgDn` scrollback (§5.2) | native scrolling; binding them would steal a key the platform owns |
| configurable themes (§5.5) | one deliberate palette first (design.md 1.7). The palette follows `prefers-color-scheme`; that is not a theme system |
| split panes (§5.5) | design.md 4.4's linear ruling and gui.md §4.4; §3.6 makes it pointless before concurrent turns exist |
| search in scrollback (§5.5) | the browser's own find works on the rendered transcript — *while v1 does not virtualise*. If virtualisation lands, this row's reason expires and the row must be re-decided (§13 Q6). *Amended 2026-09-01, diffs-plan.md Amendment 3's consequential edit: the diff panel (diffs.md §6) inherits this row rather than getting its own — `MAX_DIFF_BYTES` (diffs.md §5.6) is what bounds the DOM there, so the cap and this deferral are one decision.* |
| bracketed paste | terminal-only concept |

**A third row expired, and no amendment named this site — recorded as a finding rather than
smuggled in (2026-09-04, observability-plan.md Task 10).** observability.md §12 Amendment 3 moved
the `/export` row in the **code** table (`web/src/notported/tables.ts`, applied by that plan's Task
5) and Amendment 8 amended the **§6.4** row; Amendment 5 then said in as many words that *"§9's
tables are amended by Amendment 3 and not otherwise"* — which left **this** table, §9's own mirror
of the committed one, covered by nothing and stating the opposite of the code for a batch. Nothing
enforces the correspondence: the partition test reads `tables.ts`, not this prose. The row is moved
here to match, its reason replaced rather than softened, and the count sentence above moved with it
— a list that shrinks while its count sentence does not being the same drift §10.4's five
re-counting amendments exist to catch, one section over. **The security ruling this row used to
carry is not weakened anywhere; its subject left the protocol.**

**One deferral inverts, and the inversion is a row too:** tui-crate.md §5.5 defers mouse support
because "mouse capture also breaks terminal-native select-and-copy, a real cost for zero benefit
today." A browser is a pointer device and has no such cost, so pointer interaction is **ported**
— it appears in the ported table with the TUI deferral named, so a reader can see the reasoning
was checked rather than skipped.

**A second inversion landed 2026-08-30, same shape:** tui-crate.md §5.5 also defers streaming
markdown rendering in the TUI, and `crates/tui` is untouched here — that deferral still stands
on the TUI side. But the web client's OWN separate reason for not rendering markdown (§11.2's
"it is the HTML sink §7.3 S6 removes") turned out to be a property of a naive implementation,
not of markdown itself: `react-markdown` renders straight to React elements, no HTML string
involved, so §7.3 S6 stays true. The row moved to the ported table for that reason, with the
TUI's own still-standing deferral named right there in the row, exactly like mouse-support's.

**A second, sibling closed set landed 2026-09-01, diffs-plan.md Amendment 3's consequential
edit — not folded into the table above.** diffs.md §6.2's seven deferrals (side-by-side view,
syntax highlighting, word-level intra-line diff, per-file lazy fetch, staging/reverting/editing
from the panel, a live mid-turn diff, and a visual differ for binary/image content) are each a
diff-**panel** scope decision, not a TUI-parity one — there is no TUI diff view to have parity
against (diffs.md §7 predicts, and this spec's own measurement below confirms, that `crates/tui/`
changes by zero lines from the panel itself). `web/src/notported/diffDeferrals.ts` declares them
as their own closed set, `DiffDeferredAffordance`, with the same shape §9's ruling uses — a
`Record` that fails to compile on a missing or an extra key, plus a runtime re-derivation — rather
than as seven new `TuiAffordance` members: folding them into `ALL_TUI_AFFORDANCES` would inflate
its count for a partition (`PORTED` vs. `NOT_PORTED`) that does not describe them, since a
diff-panel deferral has no "ported" counterpart. Three of the seven (`per-file-lazy-fetch`,
`staging-revert-edit`, `live-mid-turn-diff`) carry a named expiry condition, in the `/model` row's
own style; the other four say explicitly that they have none, rather than by silent omission. The
eighth diffs.md §6.2 deferral, **virtualisation**, is deliberately *not* declared here: it names
an existing row (`search-in-scrollback`, above) rather than a new one, and that row's reason
string is what this amendment extends instead.

---

## 10. Testing

gui.md §4.7: Playwright end-to-end against a real daemon — real listener, real database —
mirroring the TUI's layer-2 suite. Two layers, as tui-crate.md §9 has them.

### 10.1 Layer 1 — the reducer and the projection, no DOM, no server

Vitest over `runtime/` and `projection/` with canned `ServerMessage` values, decoded through the
real codec. This is `crates/tui/src/app.rs`'s inline tests: the reducer is pure, so the layer
can stage what a real server rarely produces — every `ErrorData` variant, a stray response id, a
malformed line, an `approval/request` from a server that never advertised `Approvals`, a
`Shadow` over an already-rendered node, a `ToolResult` for an undeclared call.

It also owns: the sanitizer's attack table (§7.3), the exhaustiveness census (§3.3d), the
`NOT_PORTED` runtime assertions (§9), and the protocol-coverage checklist (§10.4).

### 10.2 Layer 2 — Playwright against a real daemon

**What the harness starts.** Per worker, in `globalSetup`:

1. `npm run build` once, shared across workers — the tests run the *embedded* bundle path, not
   the dev server, because that is the path users get (§2.3).
2. `cargo build --example scripted_daemon -p hephaestus-gateway` once.
3. Per test file: a unique temp database path (no `tempfile`; the TUI's process-id + clock +
   atomic-counter scheme, `crates/tui/tests/end_to_end.rs:62-77`), and the daemon spawned with
   `--db <temp> --listen ws://127.0.0.1:0 --plan <plan.json>`. The harness reads the
   `{"listening":…,"secret":…}` line from stdout (§2.3 item 7) — **it never reads the user's real
   registry file**, so a test run cannot touch a real session.

*(Amendment 7, applied 2026-08-30: this read `--listen 127.0.0.1:0`, which gateway-crate.md
§8.1's grammar rejects — a bare `IP:PORT` is an error whose message lists `stdio://` and
`ws://IP:PORT`. The spec's prose was wrong and the grammar is right; `web/tests/harness.ts` uses
the accepted form.)*

**Two more flags, and the two dev-only seams behind them.** `scripted_daemon` also accepts
`--protocol-version N` (flow 10's version-mismatch daemon) and `--method-log PATH` (§10.4's
wire-side half), and each needed a **dev/test-only** seam in `server`:
`Server::set_reported_protocol_version` and a transport method-log observer. Both are recorded
here as **harness affordances, not protocol growth** — no wire shape, no method, no capability
changed, and neither is reachable from a shipped binary's CLI. That distinction is the whole
point of gui.md §0's measurement, so it is drawn explicitly rather than left for a reader to
infer.

**What it tears down.** The daemon is killed; the temp database and its `-wal`/`-shm` siblings
are removed, failures ignored so a cleanup error cannot mask a prior assertion
(`crates/tui/tests/end_to_end.rs:78-85`). Every spawned daemon also gets its **own**
`HEPH_STATE_DIR`, unique per test file, which is the second half of "never reads the user's real
registry file": the harness cannot see, or collide with, a real daemon's record.

*A gateway finding this surfaced, recorded for that crate's backlog rather than fixed here:* a
`SIGTERM`'d daemon **leaves its registry hard-link behind**, because the unpublish is `Drop`-based
(`crates/gateway/src/registry.rs`) and a signal kill does not run `Drop`. A later `discover`
finds a stale record and must fall through to a probe to learn it is dead. The harness works
around it by clearing its own `daemons/` directory before a respawn; the real fix, if one is
wanted, belongs to gateway-crate.md §6.

**Why an example binary, not the shipped one.**

| Option | Verdict |
|---|---|
| Test against a real provider | **Rejected.** Non-deterministic, costs money, needs a network, and CI cannot have a key. |
| A `--features test-provider` build of the real binary | **Rejected.** Feature flags and `check_boundaries.py` (tui-crate.md §2); and a released binary that can be told to fake a model is a liability. |
| **`crates/gateway/examples/scripted_daemon.rs`** | **Chosen.** Cargo builds examples on demand and ships them in no release artifact; examples link dev-dependencies, so the boundary map's `DEV_ALLOWED` carries the edge deliberately, exactly as it already does for `tui`'s test-only `server` edge. Two modes: `echo` (the real `EchoIngredients`, no tool calls) and `scripted` (a per-test JSON plan). |

The daemon is **real** in every sense that matters: real listener, real `SessionStore`, real
SQLite file, real `Server::with_controls` construction, real `AllowlistPolicy::v1`, real turn
loop. Only the model is scripted — which is also what the TUI's layer 2 does
(`crates/tui/tests/end_to_end.rs:1119-1146`).

### 10.3 Determinism without sleeps

`waitForTimeout` is banned by lint in the test directory. Three mechanisms replace it, two of
them lifted straight from the TUI's section 7, whose header explains both
(`crates/tui/tests/end_to_end.rs:1133-1146`):

1. **The approver blocks the turn.** `ChannelApprover` blocks inside the gate until the client
   answers (server-crate.md §6.4.5a), so between the `approval/request` and the keypress
   *nothing can arrive*. The test drives the exchange, not the clock. Every approval assertion
   is made against a state the server is holding still.
2. **A keep-polling scripted provider drives the control frames.** A steer or an interrupt is
   consumed only at a boundary poll (server-crate.md §6.4.4), and nothing observable happens
   before that poll — so a test cannot know when its frame landed, and does not need to. The
   plan's `keep_polling` mode improvises another `ToolUse` step until either a needle appears in
   the model context or the control lands, and every assertion is about the **outcome** (turn
   aborted; steer drained and reconciled), which is identical whichever poll consumed it.
   `MAX_STEPS_PER_TURN` bounds it, so a frame that never lands fails loudly instead of hanging
   (`crates/tui/tests/end_to_end.rs:1154-1174`).
3. **Playwright's auto-retrying assertions, against declared state.** The app exposes its own
   state as data attributes — `data-conn`, `data-turn`, `data-echo`, `data-approval`,
   `data-seq-high` — which are the same hooks accessibility needs. Assertions target roles and
   these attributes, **never CSS classes and never pixel geometry**.

Transport failure is produced by killing and restarting the daemon process on the same port, not
by a test hook. Offline is produced with Playwright's `context.setOffline(true)`, which is what
makes R5 (offline consumes no attempts) directly assertable: the attempt counter, exposed on
`data-conn`, must not advance while offline, and must reconnect on the `online` event without
waiting out a timer.

### 10.4 The flows, and the coverage checklist

The suite covers, at minimum:

| # | Flow | The assertion that matters |
|---|---|---|
| 1 | Cold load | a conversation, composer focused, **no gate screen** (tui-crate.md §5.1) |
| 2 | Submit → stream → tool card | the echo appears before any frame leaves; text grows across multiple frames; the card flips `running → ✓` on its `ToolResult` |
| 3 | Approval, allow | the **whole** `bash` command is on screen, tail included, and reassembles verbatim from the wrapped fragments |
| 4 | Approval, deny | the card resolves `⊘` with the synthetic reason, not silence |
| 5 | Unadvertised `approval/request` (echo-mode daemon) | a banner, **no takeover**, and no keystroke harvested |
| 6 | Interrupt | `TurnEnded { Aborted }`, a turn note, composer live again |
| 7 | Steer mid-turn | one confirmed user item, **no duplicate**, and the steered text reaches the model context |
| 8 | Reconnect mid-turn | banner; composer text intact; echoes marked failed; after restart, resume → repairs notice → resubscribe from cursor → **item count and `data-seq-high` prove no gap and no duplicate** |
| 9 | Offline | no attempts consumed; immediate reconnect on `online` |
| 10 | Version mismatch (a daemon pinned to a different `PROTOCOL_VERSION`) | one typed, terminal notice; **no retry loop** — the attempt counter never advances |
| 11 | No provider | the friendly notice; the session still valid; **the socket still live** (§4.4 R7) |
| 12 | Sanitizer | a scripted tool call carrying U+202E, tabs and zero-width characters renders escapes and the warning line |

**What landed, flow by flow (2026-08-30) — the measurement's second part.** Nine spec files
(`first-light`, `connection`, `entry`, `chat`, `approvals`, `steering`, `sessions`, `reconnect`,
`coverage`), **23 Playwright tests, all passing in ~24 s** against a real `scripted_daemon`: real
listener, real SQLite file, real approval gate, real turn loop.

- **Landed in full: 1, 3, 4, 6, 7, 8, 9, 10, 12.**
- **Flow 2 — landed, with one assertion honestly replaced.** "Text grows across *multiple*
  frames" is not observable here and the substitution is recorded rather than quietly dropped: a
  same-host scripted turn flushes its deltas in one burst, and §5.1's coalescing then paints them
  once, so the browser legitimately sees one repaint. What the e2e asserts instead is the
  *outcome* — the echo before any frame leaves, the accumulated text, the card flipping
  `running → ✓` — and **accumulation across frames is pinned at layer 1** by the replay-equivalence
  tests, where frames can be delivered one at a time. An assertion about a paint count would have
  been a test of the scheduler, not of the client.
- **Flow 5 — landed weakened, and the weakening is a recorded decision.** No `--plan` daemon can
  advertise `v1_without_loop` — still true (amended 2026-09-04, server-collapse-plan.md Task 2:
  now true of every daemon, not only `--plan`, since no `Server` constructor produces
  `v1_without_loop` any more; `--echo` advertises it by an explicit
  `set_capabilities(v1_without_loop())` call rather than by construction) — and there is
  deliberately no injection hook that would let a test
  push an `approval/request` a real server would never send. The e2e proves what it *can* prove
  on the wire — an echo-mode session shows no takeover, `data-approval` stays `none`, no Stop
  button, and no control frame is ever sent — and Constraint 2's actual inbound gate, including
  the exhaustive key×modifier sweep, is proven **byte-for-byte at layer 1**.
- **Flow 11 — UNBUILDABLE against this harness, and that is the honest word for it.** No hook
  makes `scripted_daemon` fail its ingredients build, so the no-provider `-32005` cannot be
  produced on the wire; the flow is proven at layer 1 only. A `scripted_daemon` mode that starts
  with no provider configured is the fix, and it is candidate future work on the example, not a
  client change. Recorded here so the gap is a decision rather than a silence.

**Six flows beyond the twelve**, each earned by something the client actually does: a
**capability downgrade** on reconnect closes an armed takeover (layer 1 — a HIGH finding from the
security review, see below); `Ctrl+A`/`Meta+A` answer nothing against a mounted takeover;
`Meta+Enter`/`Control+Enter` never submit; an echo-mode session renders no Stop button and emits
no control frame; a **two-browser-context** flow in which a bystander tab sees another client's
turn and can stop it — the first end-to-end proof that gui.md §8 item 2's multi-client work holds
from a browser; and the wire-side coverage subset via `--method-log`.

**Where this architecture's test blind spot sits, stated plainly.** Two adversarial review rounds
ran on the security-sensitive batch: 28 mutations planted, 20 of 22 non-UI mutations killed at
layer 1 — and **every surviving mutation lived in the component layer**, which is exactly what
§10.1's no-DOM ruling leaves to e2e. That is the ruling's cost, priced: layer 1 is very strong
over the reducer, the projection and the sanitizer, and blind to a component that renders the
right state wrongly. All nine review findings were fixed, including a HIGH one — a capability
downgrade on reconnect could leave an approval takeover armed. One more of the same shape was
found late and fixed: the composer **cleared the user's text on a *refused* submit** — a silent
drop of user input, which §8.4 forbids in so many words. `ChatLog.tailIsPendingEcho` is now the
accept/refuse signal, and the composer clears only on an accepted one.

Two things stay unbuildable against `scripted_daemon` and are named rather than left as blank
coverage: flow 11 (above) and a two-model `/model` end-to-end, which needs a roster with two
entries the example cannot yet be told to advertise. Both are proven at layer 1; both would be
fixed by the same plan-defined example modes.

**The protocol-coverage checklist**, mirroring tui-crate.md §11's measurement and its test
`coverage_checklist_every_repl_method_is_reachable_from_a_tui_code_path`
(`crates/tui/tests/end_to_end.rs:829`), which asserts **set equality** — every method reachable,
and nothing beyond the list emittable.

> **Ruling: the web client's declared slot-bound method set is exactly**
> `initialize`, `models/list`, `session/create`, `session/list`, `session/resume`,
> `session/close`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit`
> — **nine, not the REPL's thirteen** — because §6.4 drops the four inspector commands, §6.4
> drops the `log/append` fallback arm, and `models/list` is here because gui.md §8 item 3 landed
> it before this client and §6.1 now depends on it. The three control methods
> (`approval/respond`, `turn/steer`, `turn/interrupt`) are excluded from this set for the same
> reason the TUI excludes them: they never touch the slot, and they are proven end to end by
> flows 3–7 instead.

*(Amendment 3's §10.4 half, applied 2026-08-30. The amendment allowed for a **tenth** if item 3
had landed the workspace root as a `workspace/describe` method rather than a field
(protocol-amendments-gui.md Q10 argued for that shape). **It landed as a field** —
`Response::Initialized.workspace: Option<String>` — so the set is nine, and no method exists to
ask for the workspace root.)*

*Amended 2026-09-01, diffs-plan.md Amendment 3's consequential edit — the ruling above is
**restated rather than incremented**, because it was already stale by two: the paragraph just
above records that batch G2 re-bucketed `blob/put` and `blob/get` from `NEVER` to `SLOT_BOUND`
without editing the ruling's own enumerated list, so the real set was **eleven** before this item
and is **twelve** after it — `initialize`, `models/list`, `session/create`, `session/list`,
`session/resume`, `session/close`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit`,
`blob/put`, `blob/get`, `turn/diff`. The count against the REPL's thirteen is left alone — that
comparison is about which *affordances* the REPL reaches, not about `Request::METHODS`, and the
REPL gains no diff command here (diffs.md §10 Q13). `turn/diff` sits in `SLOT_BOUND` rather than
`CONTROL` because it is an ordinary read with none of the deadlock shape the three control
methods have (§4.3) — §4.4's event ordering frees the slot before a user can click. Raising the
staleness is deliberate: the partition test is green either way (it checks buckets, not this
prose), which is exactly why the prose drifted.*

*Amended 2026-09-02, compaction-plan.md Amendment 9 — **re-counted from `methods.ts` as it
stands, not incremented**, for the third time and for the same reason the second time gave.
`SLOT_BOUND` is **thirteen**: `initialize`, `models/list`, `session/create`, `session/list`,
`session/resume`, `session/close`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit`,
`blob/put`, `blob/get`, `turn/diff`, `turn/compact`. `turn/compact` did not join the partition —
it was already in it, bucketed **`NEVER`** by Task 18 with the reason "*has no path in ANY client
yet*", and compaction-plan.md Task 12 **re-decided** it into `SLOT_BOUND` when the `/compact`
command gave it a path. `NEVER` therefore drops to **five** (`log/append`, `log/events`,
`log/eventsBySeq`, `log/context`, `session/delete`) and `REQUEST_METHODS` did not change at all:
`Request::METHODS` gained no entry for this capability — `turn/compact` has been on the wire
since before this client existed (compaction.md §6.1 reshapes the request, it does not add a
method). That is why this is a re-bucketing and not an addition, and it is the second time the
partition mechanism has caught one (`blob/put`/`blob/get` at batch G2 was the first): a bucket is
a decision with a date, and a method whose reason string has expired gets re-decided rather than
left where it was.*

*Amended 2026-09-03, skills-plan.md Task 18's Amendment 8 — **re-counted from `methods.ts` again,
for the fourth time and for the reason the second time gave.** `SLOT_BOUND` is **fourteen**:
`initialize`, `models/list`, `session/create`, `session/list`, `session/resume`, `session/close`,
`stream/subscribe`, `stream/unsubscribe`, `turn/submit`, `blob/put`, `blob/get`, `turn/diff`,
`turn/compact`, and now **`skill/list`**. `NEVER` is unchanged at **five**. Unlike compaction's
entry, this one is a genuine **addition** and not a re-bucketing: `Request::METHODS` grew from 21
to 22 (skills.md §7.1's one new method), so `REQUEST_METHODS` in `wire/generated/kinds.ts` grew
with it and `partitionInvariants` would have failed the build had nobody bucketed it — which is
precisely the mechanism working as designed, one capability after it caught two re-bucketings.
`skill/list` sits in `SLOT_BOUND` and not `CONTROL` for the identical reason `turn/diff` and
`turn/compact` do, stated once more because the reason is the whole justification: the three
`CONTROL` methods bypass the ordinary slot because an approval that waited for it would deadlock
against the `turn/submit` occupying it (§4.3), and **nothing on the server ever blocks waiting for
a client to ask for a skill list** — a `skill/list` frame arriving mid-turn is simply deferred by
`ControlInbox` and served in arrival order after the turn (server-crate.md §6.4.4). The composer's
`/` menu is its one caller, issuing exactly one `skill/list` per menu open.*

*Amended 2026-09-04, observability-plan.md Task 10's Amendment 10 — **re-counted from
`methods.ts` as it stands, not incremented, for the fifth time and for the reason the second time
gave.** `SLOT_BOUND` is **fifteen**: `initialize`, `models/list`, `session/create`, `session/list`,
`session/resume`, `session/close`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit`,
`blob/put`, `blob/get`, `turn/diff`, `turn/compact`, `skill/list`, and now **`log/events`**.
`CONTROL` is unchanged at **three**. `NEVER` drops to **four**: `log/append`, `log/eventsBySeq`,
`log/context`, `session/delete`. Like compaction's entry and unlike skills', this is a
**re-bucketing** and not an addition — `Request::METHODS` is unchanged at **22** (`log/events` has
been on the wire since the protocol was drawn), so `REQUEST_METHODS` in `wire/generated/kinds.ts`
did not move and the partition invariant held throughout. It is the **third** re-bucketing the
mechanism has caught (`blob/put`/`blob/get` at batch G2, `turn/compact` at compaction-plan.md Task
12), and the reason it moved is the trace pane's `Session log ⤓` export (§6.6, observability.md
§4.7): the bucket's original clause covered `log/events`, `log/eventsBySeq` and `log/context` as
one — *"spec §6.4 dropped them and cli-crate.md §4.1 keeps the REPL as the conformance tool"* — and
that reason is answered **on its own terms for `log/events` alone**, in the three parts
observability.md §4.7 gives. **`log/eventsBySeq` and `log/context` stay `NEVER` with their reason
unchanged**, which is what keeps this a re-bucketing rather than an erosion of the ruling. Its
capability is `Capability::EventStream`, already served and already required by `stream/subscribe`,
so no capability changed and none was added. `methods.test.ts`'s layer-1 walk carves `log/events`
out by name alongside `blob/get`/`turn/diff`/`turn/compact`/`skill/list`, for the same reason: a
session-lifecycle walk with no export-button click in it never drives it.*

*Amended 2026-09-19, gui.md §8 item 8's UI half — **re-counted from `methods.ts` as it stands,
not incremented, for the sixth time and for the reason the second time gave.** `SLOT_BOUND` is
**sixteen**: `initialize`, `models/list`, `session/create`, `session/list`, `session/resume`,
`session/close`, `session/delete`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit`,
`blob/put`, `blob/get`, `turn/diff`, `turn/compact`, `skill/list`, `log/events`. `CONTROL` is
unchanged at **three**. `NEVER` drops to **three**: `log/append`, `log/eventsBySeq`,
`log/context`. Like `log/events`'s own entry and unlike skills', this is a **re-bucketing** and
not an addition — `Request::METHODS` is unchanged at **22** (`session/delete` has been on the
wire since gui.md §8's protocol half landed, before this client's own delete affordance existed),
so `REQUEST_METHODS` in `wire/generated/kinds.ts` did not move and the partition invariant held
throughout. It is the **fourth** re-bucketing the mechanism has caught (`blob/put`/`blob/get` at
batch G2, `turn/compact` at compaction-plan.md Task 12, `log/events` at observability-plan.md
Task 10), and the reason it moved is the sidebar's own two-step delete affordance
(`ui/Sidebar.tsx`'s `data-session-delete`): `session/delete` is an ordinary request with none of
the deadlock shape the three `CONTROL` methods have — nothing on the server blocks waiting for a
client to ask for a session to be hidden, so `SLOT_BOUND` is the right bucket for the identical
reasoning `turn/diff`/`turn/compact`/`log/events` each already state. Its capability is
`Capability::Sessions`, already served and already required by `session/close`/`session/list`, so
no capability changed and none was added. Unlike `blob/get`/`turn/diff`/`turn/compact`/
`skill/list`/`log/events`, `methods.test.ts`'s layer-1 walk drives `session/delete` DIRECTLY
rather than carving it out by name: the session-lifecycle walk creates a second session and
deletes it, the identical shape that walk already used for close, extended by one step.*

*The reason string for `turn/compact`, recorded here as §10.4's own text and verbatim in
`methods.ts`: a manual compaction is an ordinary request with none of the deadlock shape the
three control methods have — nothing on the server blocks waiting for a client to ask for one, so
there is no deadlock for a bypass to solve (compaction.md §6.4). A `Compact` frame arriving
mid-turn is simply deferred by `ControlInbox` and served in arrival order after the turn ends
(server-crate.md §6.4.4), exactly like any other ordinary request — which is also why the client
renders a `compacting` placeholder rather than assuming an immediate reply.*

*One correction while re-counting: the paragraph below says "`Request::METHODS` is **20**
today". It was already 21 before this capability (`turn/diff`, diffs-plan.md) and it is 21 now.
Left in place as the record of what was true at Task 18 — the same treatment that paragraph's own
last sentence gives itself — but named here so a reader does not carry the 20 forward.*

**As built, the ruling is stronger than set equality: it is a partition.**
`SLOT_BOUND ∪ CONTROL ∪ NEVER` must equal `REQUEST_METHODS` from the generated `kinds.ts`, and
the three buckets must be pairwise disjoint (`web/src/runtime/methods.ts`). Set equality over the
nine would have gone on passing the day a method was *added* to the protocol; the partition fails
until someone puts the new method in a bucket deliberately. Which is exactly what happened:
`Request::METHODS` is **20** today, and Task 18's ORIGINAL ruling bucketed `session/delete`,
`blob/put` and `blob/get` as **`NEVER`** — `session/delete` because it is gui.md §8 item 8's
affordance and this client has no delete action, `blob/put`/`blob/get` because §11.3's
inert-placeholder ruling meant the image pipeline was deliberately not fetched in v1. Three
decisions, each recorded; none a default. **Re-decided at gui.md §8 item 7 (batch G2):**
paste-to-attach gave `blob/put` a real caller, so it (and `blob/get`, on the same reasoning even
though no client code path calls it — §11.3's update explains why) moved to `SLOT_BOUND`; only
`session/delete` remains `NEVER`. `web/src/runtime/methods.ts`'s own doc comments carry this
re-bucketing's reasoning verbatim; this paragraph keeps Task 18's original text because it was
correct when written, not because it still describes today's partition.

The checklist is asserted twice, from both ends:

- **Layer 1**: drive every code path over canned frames, collect each emitted `Effect.Send`'s
  method, assert set equality against the nine. This is the "nothing beyond the list" half, and
  it is what catches a method smuggled in by a new feature.
- **Layer 2**: the `scripted_daemon` logs every method it *receives* to a file (`--method-log`),
  and one test asserts that set is a subset of the nine plus the three controls, naming no `log/*`
  and no `turn/compact`. This is the same property
  proven on the wire rather than in the reducer — the difference between "no code path emits it"
  and "it never went out."

---

## 11. What v1 does not include

gui.md §1.4 rules the thin slice: one session — chat, streaming, tool cards, approvals,
interrupt/steer, sidebar. Three of those need qualifying, and the qualification is the point of
this section: an absence that is written down is a decision, and an absence that is not is drift.
*(This sentence listed "diffs" until 2026-08-30; gui.md §1.4 was amended on the day it was
written to strike diffs from the slice, which is §12.1's resolution — see there.)*

### 11.1 Diffs — the seam, and the honest note

gui.md §1.4's *first draft* put diffs in the slice. gui.md §7.3 says, in its own words, that this **"has no
foundation in the repo yet"**: there is no git integration anywhere — no snapshotting, no
checkpoint refs, no tree hashes — and "server computes diffs from git plumbing is a subsystem,
not a method, and it is the largest single item in this document."

> **Ruling: v1 renders no diff view. What a file change looks like in its absence is the tool
> card it already produces** — `write`/`edit`/`read` cards summarised by their `path`
> (`crates/tui/src/chat.rs:567-583`) with the tool's own output as the preview. That is less than
> a diff and it is not nothing: the *what* and the *where* are on screen, and the ordering is
> the log's.

The seam, named so the later work is a plug-in and not a redesign, and **not built in v1**
(building the type and the empty state would be scaffolding for a need that has not spoken,
design.md 1.7):

1. *Amended 2026-09-01, diffs-plan.md Amendment 3 (the capability gate is one of two gates).*
   **Two gates, and they are not the same gate** (diffs.md §3.3). **(a)** `Capability::Diffs` at
   `initialize` says this *build* has the subsystem — §7.4's rule, no exceptions, and it is what
   let this client ship before the subsystem did. **(b)** `VcsStatus` on each turn's
   `WorkspaceSnapshotted` event says what happened in this *workspace*. A client that has (a) and
   sees (b) as `NoRepository`, `GitUnavailable`, `Timeout` or `Failed` renders that reason as a
   sentence, not an empty panel — the `Enforcement::Unenforced` instinct, which reports rather
   than fails so no caller can route around the honesty label.
2. **Snapshot-shaped, not delta-shaped.** gui.md §7.3 rules the server publishes the whole
   turn-level unified diff after every file change, so *"UIs can render this without stitching
   individual fileChange items."* The client renders a **string**; it never accumulates one. A
   client that stitched would be a second implementation of the diff, in the language with no
   tests for it.
3. **Raw blob content.** gui.md §7.3 says to copy claude-code's switch to raw git blob content,
   "ignoring the user's configured diff drivers and textconv"
   (`../claude-code/CHANGELOG.md:243`). That is a server-side property; the client's obligation
   is not to undo it by post-processing.

The client's share of the diff work is a day. The subsystem is not, and gui.md §8 sequences it
**ninth** for that reason — which is why "diffs" could not honestly be inside the same v1 as chat
(§12.1, resolved). *Built 2026-08-30; see diffs.md §6 for what shipped and §6.2 for what was
deferred with reasons.* Items 2 and 3 above are **upheld unchanged** and diffs.md §5.1/§5.7
implement them literally.

### 11.2 No terminal emulator

gui.md §7.5 rules it out: the `bash` tool returns text, not a stream, so ANSI renders
client-side with a parser — deepseek's `anser` approach — and not with an emulator, at "a tenth
the complexity of `ghostty-web`."

> **Ruling: tool output is parsed with `anser` in its *JSON* mode and rendered as React elements
> carrying class names. `anser`'s HTML mode is forbidden by the same lint that bans
> `dangerouslySetInnerHTML` (§7.3 S6).** A parser that emits markup is an HTML sink wearing a
> library's name.

Two consequences of having no emulator, stated rather than discovered:

- **Cursor-control sequences have no meaning without a screen to move a cursor on.** A `\r`
  progress bar renders as a pile of lines. Ruling: `\r`-separated segments within a line collapse
  to the last segment — which is what a terminal would have shown — and other cursor-control
  sequences (`\x1b[A`, `\x1b[2K`, …) are stripped and **counted**, with one line appended when
  any were: "this output used terminal cursor control; the rendering is approximate." Honest
  about the tradeoff gui.md §7.5 chose, rather than silently mangling.
- **Markdown renders in assistant prose, since 2026-08-30 — this bullet's own ruling reopened.**
  tui-crate.md §5.5 deferred streaming markdown ("rendering machinery for events that arrive in a
  burst"); the events no longer arrive in a burst, and the second reason — "it is the HTML sink
  §7.3 S6 removes" — turned out to be broader than it needed to be. `react-markdown` (+
  `remark-gfm`) renders GFM markdown straight to React elements; no `rehype-raw`/
  `allowDangerousHtml` is wired in anywhere, so literal HTML in the source is dropped, not
  rendered, and §7.3 S6's ban on an HTML sink stays exactly as true as when nothing was rendered
  at all. The prompting evidence was concrete, not aesthetic: assistant replies showing
  `**Ingest**`/`` `raw/` ``/literal `- ` list markers as punctuation, because "not in gui.md
  §1.4's slice" had never been re-examined once markdown became legible failure rather than a
  deferred nicety.
  >
  > **Ruling: assistant and streaming prose render GFM markdown** (bold, italic, inline code,
  > fenced code, lists, headings, links, blockquotes, tables) **from the sanitized text** —
  > `projection/sanitize.ts`'s own `⟨U+xxxx⟩` escape markers pass through as ordinary characters,
  > since the markdown parser never re-interprets them. **User messages and origin notes are
  > unaffected** — they keep rendering as plain text, deliberately: "what you typed is what you
  > see" is the point of a user's own turn. Prose that still carries a raw `ESC` (U+001B) after
  > sanitization keeps the existing `anser`/ANSI rendering path unchanged instead of markdown —
  > the two parsers are never run over the same text, since a real terminal escape is far more
  > likely to look like noise inside a markdown fence than to be intentional GFM syntax. Tool
  > output (§11.2's own `ToolCard` wells) is untouched by any of this: it stays `strict`-profile,
  > ANSI-only, exactly as this section already ruled.

### 11.3 No image *fetching* — and the prediction that inverted

**This section predicted the wrong order, and the inversion is the finding.** As written it said:
`ContentBlock` has two variants, `Text` and `Thinking`; gui.md §7.2 rules a third,
`Image { hash, mime, width, height }`; gui.md §8 sequences it after this client; therefore *"v1
handles two content variants and the third one breaks the build the day it lands"* — §3.3's
mechanism firing as the notification.

**`ContentBlock::Image` landed *before* the client** (the protocol plan, 2026-08-29), so the
build never broke and the notification was never needed. The client shipped a **three-variant
total record from day one** (`web/src/projection/chat.ts`), which is the same mechanism reaching
the same place by the shorter road: the variant existed, so the table had to name it, and naming
it was a decision rather than a compile error someone fixed under time pressure.

> **Ruling (as built): v1 renders every content variant and fetches no image bytes.** An image
> block renders an **inert placeholder** line carrying nothing but the fact that an image is
> there. It issues no `GET /blob/{hash}`, and `blob/get` is bucketed `NEVER` in §10.4's
> partition. This is protocol-amendments-gui.md §5.3's inbound binding applied to `Blobs`: an
> image block arriving from a server that did not advertise `Blobs` renders the same inert
> placeholder and **fetches nothing** (Ruling B3a) — and since v1 fetches nothing either way, the
> gate costs the client no branch it did not already have. The hash is deliberately dropped at
> the projection boundary, mirroring `chat.rs`'s `images_of`, so there is no value lying around
> for a later component to be tempted by.

What the client needs on the day images are *shown*, so the gateway spec can carry it now
(§2.3 item 6): `GET /blob/{hash}` on the same origin, behind the same auth fence, serving the
bytes with the recorded `mime`. Then `<img>` from that URL, sized from the recorded
`width`/`height` to avoid layout shift, plus paste-to-attach in the composer. **The client stays
wire-only**: the bytes come over HTTP from the daemon it is already talking to, never from a file
input path and never from the filesystem.

**Update, gui.md §8 item 7 (batch G2): the client half shipped; the gateway half did not, and the
reason is worth recording.** `web/src/runtime/blobs.ts` is the ONE `fetch(` site this codebase
permits outside `runtime/`'s own tests, `web/src/projection/chat.ts`'s `ChatImage` carries the
hash again (the "deliberately dropped" line above is superseded — the accelerator needs it to
know which bytes to ask for), `ui/Transcript.tsx` renders a real, sized `<img>` once
`Capability::Blobs` is served AND the fetch resolves, and `ui/Composer.tsx` gained paste-to-attach
(`blob/put` on the ordinary slot, `blob/put`/`blob/get` re-bucketed `SLOT_BOUND` in §10.4's
partition — `blob/get` itself stays uncalled by any client code path, exactly as this section
always intended, since the accelerator owns every read). **`GET /blob/{hash}` itself was not
built.** The batch found no seam from the gateway's per-connection HTTP handshake thread to
`SessionStore`: `crates/gateway/src/lib.rs`'s `HandshakeContext` (built once per `Listener::run`
call, shared read-only across every accepted connection's own transient thread) carries no
reference to the `Server`/`SessionStore` that `Listener::run`'s OWN thread holds as a bare `&mut
Server` for the WebSocket path alone — server-crate.md's own words, "NOT `Clone`, NOT `Sync`...
there is nothing to share," are a stated invariant, not an oversight this batch could route
around inside its own file list. The auth half of the route is not the blocker: `Route::Blob`
would gate on `Carrier::Bearer`, the exact carrier `GET /healthz` already uses, no new header
vocabulary needed. Until a seam is decided (a dedicated read connection, a synchronous relay
into `run`'s own thread, or something else — each a real design question for gateway-crate.md,
not a default), the route answers `404` exactly as §2.3 item 6 left it, and every image in this
client renders the inert placeholder regardless of what `Capability::Blobs` advertises.

**Built, batch G2b (coordinator ruling, 2026-08-30): the seam was a second, read-only
connection — `hephaestus_server::BlobReader`.** The database already runs `journal_mode = WAL`
(SQLite's own mechanism for admitting concurrent readers beside the one writer) and `blobs` rows
are immutable by construction (content-addressed), so a `BlobReader` opened
`SQLITE_OPEN_READ_ONLY` against the SAME `config.db` path is a second *reader*, never a second
writer — `SessionStore`'s single-writer property (server-crate.md §2.3, now carrying this exact
amendment) is genuinely unchanged, not routed around. `HandshakeContext` carries it as
`blob_reader: Mutex<BlobReader>`, opened in `Listener::run` (not `bind` — the database does not
exist yet at `bind` time; see gateway-crate.md §4.2's own "Implemented" section for why).
`Route::Blob { hash }` is real: a known hash serves `200` with the stored `mime` and
`Cache-Control: public, max-age=31536000, immutable`; an unknown hash serves the SAME `404` this
route always answered. Auth is exactly what this section predicted:
`Carrier::Bearer`, no new header vocabulary — `web/src/runtime/blobs.ts` (above) needed no
change at all, since it already sent `Authorization: Bearer <secret hex>` for a route that did
not yet exist. Proven with a real `blob/put` over the real wire protocol, then a real `GET`/
`HEAD /blob/{hash}` over a raw socket, byte-identical bytes and mime round-tripping
(`crates/gateway/tests/gateway_e2e.rs`'s `blob_route_over_a_real_socket`), and — the client-side
proof this section's own placeholder-only claim above no longer covers — a Playwright e2e
(`web/tests/e2e/blob.spec.ts`) that pastes a real image, submits it, and asserts a real, sized
`<img data-chat-image="served">` actually renders with the bytes having actually arrived over
the network, not merely that the reducer decided to render one. The unserved case (an
`img data-chat-image="placeholder"`, no fetch attempted) stays proven at the unit level only —
every real daemon serves `Blobs` unconditionally (CLAUDE.md), so there is no real daemon
configuration left for an e2e test to exercise that path against.

**Amended 2026-09-19: multi-image attach, from a single staged slot to an ordered LIST of up to
eight.** The 2026-09-04 drag-and-drop/file-picker batch (the maintainer's own ask, "when we drop
an image, can we review it like ChatGPT / Claude Code desktop does?") widened paste-to-attach to
drag-and-drop and a file-picker button plus a pre-send preview strip, but kept
`AppState.pendingAttachment: ChatImage | null` as a SINGLE slot — a second image while one was
already staged simply replaced it, with a notice — a v1 scope decision recorded only in code
comments (`runtime/reducer.ts`), never landed here. This amendment is the correction: that gap is
closed, not merely widened.

`AppState.pendingAttachments: readonly PendingAttachment[]` replaces the single slot, in
paste/drop/pick order. Each entry is `{ localId, status: "uploading", base64, mime, width,
height }` or `{ localId, status: "staged", image }` — `localId` is a monotonic counter
(`AppState.nextAttachmentLocalId`), not the array's own position, because a `blob_stored` reply
must name an exact entry by IDENTITY even after another entry ahead of it has been removed or has
already resolved (`PendingAttachment`'s own doc, `runtime/reducer.ts`). `blob/put` still occupies
the SAME single ordinary slot every other `SLOT_BOUND` method does (Global Constraint 7 is
unchanged: at most one `blob/put` is ever on the wire at once) — what changes is that a second,
third, … image staged while an earlier one's `blob/put` is still in flight now QUEUES locally
(no wire call yet, no refusal, no notice) instead of being refused outright the way it would be
if something else entirely (a running turn, a switch/new/close chain) held the slot.
`advanceBlobPut` (pulled out of `advanceIntent`'s switch the same way `advanceTurnDiff` already
is) resolves the in-flight entry — by `blob_stored` confirming it, or by an error dropping it —
and then immediately sends the next queued entry's `blob/put`, if any, so N images upload one
after another with no human intervention between them. A cap,
`MAX_PENDING_ATTACHMENTS = 8` (`runtime/reducer.ts`), refuses a paste/drop/pick past it outright
with a notice, rather than replacing anything — there is no protocol-level per-message image
count to mirror (`ContentBlock`'s own `content: Vec<ContentBlock>` is unbounded, and neither §7.2
nor this section named a limit before this amendment either), so 8 is this batch's own scope
decision, matching the same reference products (ChatGPT, Claude Code desktop) gui.md §8 item 7
already cited. `discard_pending_attachment` now names one entry by `localId`, removable whether
`"uploading"` or `"staged"` (widened from the single-slot batch's own stance that an in-flight
upload had nothing yet to discard) — the underlying `blob/put`, if any, still runs to completion,
and its eventual confirmation is simply dropped, harmless and content-addressed, exactly the
reasoning that control always relied on. An ordinary `submit_turn` sends every `"staged"` entry
as its own `ContentBlock::Image`, in array order, after the text block (unchanged from the
single-slot batch's own order), and clears `pendingAttachments` WHOLESALE on submit — including
any entry still `"uploading"` — rather than leaving an orphaned placeholder in the composer for a
message that has already gone out; that upload's own `blob/put` keeps running regardless
(`pendingIntent` is untouched by submit), and its confirmation lands on nothing, the same
harmless-orphan reasoning `discard_pending_attachment` already relies on. Zero protocol change:
`ContentBlock::Image` already carried everything a `turn/submit` needed for any number of images
in one message (§7.2's own ruling never bounded the list), so this whole batch is client-only —
`events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION`, `Request::METHODS`, `Capability` arms and
`ErrorData::VARIANTS` are all unchanged by it.

---

## 12. Objections

gui.md is the decision record and this spec implements it. Six places where implementing it
surfaced something the record could not have known. None was acted on unilaterally.

**Closed 2026-08-30 (Task 19).** All six are resolved. Each keeps its original text, because an
objection that was right is evidence and deleting it would erase the record of gui.md §0's
measurement working; what follows each is its disposition, and two of the six — §12.2 and §12.3's
narrowing — are **struck** rather than merely answered.

**12.1 — "v1 includes diffs" and "there is no git integration at all" cannot both hold.**
~~gui.md §1.4's slice names diffs; §7.3 says the foundation does not exist and calls it possibly
its own spec. gui.md §8 then sequences diffs eighth, after the Electron shell's prerequisites.
Recommendation: strike diffs from the §1.4 slice and let §7.3's subsystem carry them, or state
explicitly that "v1" spans two milestones. As written, the first thing a reader checks the client
against is a feature the client cannot have.~~

> **Resolved before implementation began, and no task was needed.** gui.md §1.4 was amended the
> same day it was written — diffs left the v1 cut-line entirely and moved to §8 item 9, behind
> their own spec. §11.1 carries the seam, unbuilt. This objection cost one sentence in the
> decision record and saved the client from being measured against a subsystem.

**12.2 — the order of work leaves the web client unable to create a session.** — **STRUCK.**
~~gui.md §8 puts `models/list` at item 7 and this client at item 4, and there is no protocol
answer at all for the daemon's cwd. `session/create` requires both (§6.1). The interim — derive
both from `session/list`, refuse honestly when it is empty — works for every run except the first
one, which is the run that decides whether someone keeps using the thing.
Recommendation: promote `models/list` ahead of item 4, and add one pre-registered addition to
gui.md §7.1 — **a workspace field on `Initialized`** naming the daemon's project directory.~~

> **Resolved and dropped.** Both recommendations were taken, in the record itself: gui.md §7.6
> rules the workspace root onto `Initialized`, and gui.md §8 promoted `models/list` to item 3,
> ahead of this client. Task 10 consumed both, §6.1's interim is struck, and §13 Q1 — which asked
> the same question — is struck with it. There is nothing left of this objection to keep open.

**12.3 — §5.3's `resolved` notification may be narrower than ruled.**
`orchestrator::gate` appends `ApprovalDecided` for all five decisions, including `Cancelled` and
`TimedOut` (server-crate.md §6.4.5a), and §6.4.2 flushes it to every subscriber at append time.
So the *dismissal* case gui.md §5.3 gives the notification — "including when a turn interrupt or
completion clears the request" — is already on the event stream (§7.5). What is **not** derivable
is §5.4's replay-on-attach, and that half is genuinely required.
~~Recommendation: keep §5.4, and re-derive whether §5.3's notification buys anything the stream
does not, before it is built.~~

> **Answered with a measurement, and the narrowing is FALSIFIED.** §5.4 is kept — it landed with
> gui.md §8 item 2 and the client depends on it. The narrowing is not: on this server's dispatch
> order, `approval/resolved` reaches a subscriber **before** the `ApprovalDecided` journal event,
> so the notification *does* buy something the stream does not — latency, on the path where a
> second client's answer must take a takeover off this user's screen. Both dismissal triggers are
> idempotent, and both stay: (c) is faster, (b) still covers a terminal decision the notification
> does not describe. This is the evidence gui.md §5.3 asked for, and it says the opposite of what
> this objection guessed. §7.5 carries the ruling.

**12.4 — §4.7's "Playwright against a real daemon" is not achievable without a scripted
provider, and the record should say so.** `EchoIngredients` never issues a tool call
(`crates/tui/tests/end_to_end.rs:1123-1130`), so an approval — the flow §4.5 exists for — cannot
arise against it. A live provider is non-deterministic and costs money.
Recommendation: gui.md §8 item 5 should include the dev-only scripted daemon (§10.2) as part of
the deliverable, not as test scaffolding discovered later.

> **Resolved: the recommendation was taken on its own terms.** `crates/gateway/examples/
> scripted_daemon.rs` is a Task 2 deliverable, and gui.md §8 item 5's deliverable list now names
> it. Two consequences the objection did not predict, both recorded where they belong: the
> example needed a `DEV_ALLOWED["gateway"] = {"core"}` row (Amendment 4, gateway-crate.md §1.2),
> and it needed two dev-only seams in `server` — `set_reported_protocol_version` and the
> method-log observer — which are harness affordances and **not** protocol growth (§10.2).

**12.5 — §6.2's `log/export` fix is necessary but not sufficient for this client.**
Making it streamed or path-restricted before the listener ships is right for the *protocol*. It
is still wrong to expose from a browser: a client-supplied server-side path is a capability a web
page should not have at any level of restriction. §6.4 drops the command entirely.
Recommendation: record in §6.2 that the client-side answer is removal, so a later reader does not
restore the command once the server-side fix lands. *(Written concurrently with
`gateway-crate.md`, which goes further and deletes `log/export`, `Response::Exported` and
`Capability::Export` from the protocol outright — §9 there. That subsumes this objection: a
method that does not exist cannot be restored by a UI.)*

> **Subsumed, and now proven rather than argued.** `log/export` is gone from
> `Request::METHODS`, so §10.4's partition — which must cover *every* method the protocol has —
> demonstrates that the client cannot reach it **because it does not exist**, not because a UI
> declined to offer it. That is a stronger closure than the objection asked for.

**12.6 — §6.1's auth mechanism has no browser story.** "A random per-boot secret written to the
registry, read by clients" describes a client that can read a file. A browser cannot. The choices
(inject the secret into `index.html`; a one-time pairing URL exchanged for an `HttpOnly` cookie;
a token on the upgrade request) have materially different threat models, and the first one — the
obvious one — reduces the secret to a no-op, because anything that can `GET /` gets it.
Recommendation: settle this in the gateway spec against §2.3's two constraints (the client reads
no file and stores no credential in web storage), and record the choice in gui.md §6.1.

> **Resolved, in both specs and in gui.md §6.1.** gateway-crate.md §5.6 rules the **URL
> fragment** — openclaw's mechanism, never sent to a server, never in an access log, never in a
> `Referer` — and Amendment 1 settles the storage half in the stricter direction: memory only,
> `sessionStorage` struck, hash cleared with `history.replaceState` before the first render
> (§2.3). None of the three shapes the objection listed was taken, which is the point of having
> asked. §13 Q7 closes with it. One consequence is recorded in §4.4 rather than hidden: a
> restarted daemon mints a new secret, so an open tab cannot rejoin it, and the honest recovery
> is a fresh `hephaestus gui`.

**A note, not an objection:** gui.md §4.4 cites t3code's "five-state, three-colour vocabulary."
That is what t3code's own header comment claims
(`../t3code/apps/web/src/components/Sidebar.logic.ts:455-461`); its code has since grown to six
states and four hues (`Sidebar.logic.ts:462-468`). The five gui.md names are the right five for
this harness — the sixth, `monitoring`, has no meaning where nothing runs in the background — so
the ruling stands as written, on better evidence than the comment it came from.

---

## 13. Open questions

**Status, 2026-08-30 (Task 19; amended the same day by batch G4).** Q1 and Q7 are **struck** — both
were answered by protocol changes that landed before this client. Q2 has a measurement behind it
and stays deferred. Q3, Q4, Q6 and Q8 stay open, each for a stated reason. Q5 is **closed**: the
ruling and the shape it shipped in are both confirmed (see Q5 below), and §4.2's build-stamp
comparison was ruled in batch G3. Nothing in this spec is now awaiting a ruling with code depending
on it. *(This paragraph opened with a truncated duplicate of Q1's heading — "§6.1 derives it from
an existing" — left behind when Q1 was struck on 2026-08-30; removed here. Q1's real, struck entry
is immediately below and was never affected.)*

**~~Q1 — Where does the daemon's working directory come from?~~ — STRUCK (2026-08-30).**
~~§6.1 derives it from an existing
`SessionSummary` and refuses when there is none. The protocol has no way to ask, and gui.md §7's
pre-registered addition list does not contain one. The candidate answer is one additive field on
`Initialized` (a `workspace` object, alongside the versions and capabilities already there) —
deliberately *not* proposed here, because what a server advertises about its own configuration is
a protocol ruling, not a UI spec's to make.~~ The restraint was the right call and the ruling came
back the way it should: gui.md §7.6 put the workspace root on `Initialized` — as a **field**,
`Response::Initialized.workspace: Option<String>`, not the `workspace/describe` method
protocol-amendments-gui.md Q10 argued for — and it landed as §8 item 3, before this client. §6.1
consumes it verbatim. Nothing here is still a question.

**Q2 — Should `Response::Subscribed` carry the snapshot seq?** §4.6 derives the replay/live
boundary from the session summary's `next_seq`, which is conservative by however many events
another client appended in between. The server computes the exact snapshot at
`stream/subscribe` (server-crate.md §6.2 step 1) and then does not report it. One additive field
would make the boundary exact. Deferred until the conservative derivation is observed to be
wrong — autoscroll and spinner flicker are the only two consumers, and both tolerate the slack.

> **Still deferred, and now on evidence rather than on expectation.** Across Task 16's flows —
> reconnect mid-turn, kill-and-restart, and the two-browser-context flow, which is the one that
> can actually produce the interleaving the slack was worried about — the conservative derivation
> was **not observed wrong**. That is the measurement this deferral was waiting for, and it is
> what earns it. Note the honest limit: "not observed wrong" is not "proven right," and the
> question stays open in exactly its original shape.

**Q3 — Liveness with no heartbeat.** §4.4 relies on `close`/`error` events and per-request
deadlines. A socket can be dead with neither (`../claude-code/CHANGELOG.md:3101`). The fix is a
server-sent heartbeat, which is a protocol addition and therefore a recorded gap under gui.md
§0 — to be written up *before* it is implemented, not bolted on the first time a tab looks stuck.
Measurement: does a real week of use produce a session that was silently dead?

> **OPEN, and honestly unmeasured.** There has been no week of real use — the client shipped on
> 2026-08-30 — so the measurement this question names has not been taken, and no data is being
> passed off as data. What *did* ship as ruled is the half that does not need the protocol: the
> 30-second deadline on ordinary requests only, `turn/submit` exempt, surfaced as a notice and
> never tearing down the socket (R7). If a heartbeat is ever wanted, it remains a protocol
> addition and therefore a recorded gap written up before it is built.

**Q4 — Live status for sessions not on screen.** §6.2 subscribes to one session and refuses to
badge the others, because gui.md §3.6 means at most one can be working anyway. The day concurrent
turns land (gui.md §9 Q4), the sidebar needs either N subscriptions — with gui.md §5.6's
unresolved backpressure gap now multiplied by N, and by a backgrounded tab — or a status field on
`SessionSummary`. The second is cheaper and is the one to consider first; both are blocked behind
the same core change, so neither is proposed now.

> **OPEN, not built.** Task 15's sidebar rows render only what `SessionSummary` states — relative
> `updated_at`, the turn count from `last_turn`, the cwd basename, the short id, `closed` — and
> the five-state badge appears on the **active** row alone. Nothing was invented for the others.
> This stays blocked behind concurrent turns, exactly as written.

> **PARTIALLY ANSWERED 2026-09-21, and the half that is still open is the half this question
> actually asked** (concurrent-turns-plan.md Tasks 10/11/12). Concurrent turns landed, and neither
> of the two options above was taken: **not** N subscriptions, **not** a status field on
> `SessionSummary`. What shipped is the third thing this question did not consider — the client
> already folds `TurnStarted`/`TurnEnded` and `ChildDetached`/`ChildSettled` per session from
> `Seq(0)`, so any session **this tab has subscribed to at some point** has an honest
> `working`/`monitoring` answer with no new wire at all (§6.2's amendment). That is free and it is
> real; it is also strictly less than the question asked for.
>
> **Still OPEN, unchanged:** a session this tab has **never** opened has no entry to fold and no
> wire fallback, so it renders no badge — which is the original refusal, now applying to a smaller
> set. `SessionSummary` still carries no running-turn field (checked against
> `wire/generated/SessionSummary.ts`), and gui.md §5.6's backpressure gap is still what makes N
> subscriptions the expensive option. **The cheaper one — a status field on `SessionSummary` — is
> still the one to consider first**, and it is now a *smaller* change than when this was written,
> because the server has a turn registry that answers exactly that question by reading one map.
>
> **The TUI is the other half, and it stops at the same line for the same reason.** Task 12 gives
> `/sessions` a running marker on the row for the session that is BOTH active AND running, and
> **no marker at all on any other row** — one connection, one subscription, so it learns nothing
> about a session it is not watching. Neither a `BTreeMap<SessionId, _>` nor a second subscription
> was added; the honesty rule was ported from `ui/Sidebar.tsx` rather than reinvented. **A roster
> showing every session's own running state stays out of scope on BOTH clients until this question
> is answered**, which is the sentence to keep.

**Q5 — What a tab does when the daemon restarts at a different build. → RULED (maintainer,
2026-08-23): fatal, force a page reload.** §4.2 shows a reload banner and keeps working, which is
right for a patch-level difference and wrong for one that changed the projection's meaning.
`schema_version` is the honest discriminator and is already on the handshake.

> **Ruling: a `schema_version` change observed across a reconnect is fatal, and the client forces
> a page reload rather than continuing.** Same fail-closed stance as the protocol gate, and for
> the same reason: the committed TypeScript was generated against one schema (§3), so a changed
> one means this tab's decoders are wrong about the events it is being sent. Continuing would
> render a projection of a vocabulary the client no longer understands — the failure the
> exhaustiveness machinery exists to prevent, arriving through the back door.
>
> A reload is *safe here specifically* because the bundle is served by the same daemon that
> changed (gui.md §2.4): reloading fetches the build that matches the new schema, so the tab
> heals rather than looping. A client served from anywhere else would need a different answer,
> which is one more reason §2.4's one-origin ruling earns its keep.

Cost recorded honestly: a reload discards unsent composer text. The narrower alternative — hold
the tab, refuse to reconnect, show a manual reload control — was offered and not taken; if
losing a half-typed prompt to a background daemon upgrade turns out to bite, that is the fallback,
and it is a presentation change, not a re-ruling.

> **CONFIRMED (maintainer, 2026-08-30, batch G4) — the ruling stands, and the shipped *shape* is
> now the ruled shape.** Task 9 implemented the fatal half exactly as ruled, and then took the
> narrower alternative above for the second half: a changed `schema_version` on a reconnect enters
> the **blocked** state with a terminal notice naming both numbers and a **manual reload prompt**,
> and a human presses reload. The client never calls `location.reload()` on the user's behalf,
> precisely because of the cost this section records — discarding a half-typed prompt without
> being asked. **The maintainer confirms that narrowing as the ruling: blocked state plus manual
> prompt, not a forced reload.** The source says `CONFIRMED` where it said `PROVISIONAL`
> (`web/src/runtime/supervisor.ts`), and §4.2 carries the same confirmation. The condition this
> entry was held under — "it must not stay unruled with code depending on it" — is discharged.
>
> **The peer evidence, and the one refinement considered and NOT adopted.** openclaw is the single
> harness in this project's research corpus that solves this problem in a shipped browser client,
> and what it does mostly *agrees* with the shape confirmed here: an ordinary build mismatch seen
> on its own handshake sets a `controlUiRefreshRequired` flag for the operator to act on
> (`../openclaw/ui/src/app/overlays.ts:343-357`, comparing `hello.server.buildId` via
> `controlUiBuildDiffersFrom`) — a prompt, not a navigation. It auto-reloads in exactly one place:
> `reloadControlUiIfStale` (`../openclaw/ui/src/build-info.ts:19-30`), reached from one call site,
> `announceVerifiedUpdateInstall` (`../openclaw/ui/src/app/update-success-notice.ts:36-46`) — i.e.
> only after **the operator themselves** ran a verified update install, and even there it is
> *guarded*: the outcome the navigation would destroy is written to storage first, so the reloaded
> document can still report that the update finished. That guarded, operator-initiated auto-reload
> is the refinement available to this client if a manual prompt ever proves too passive — reload
> automatically, but only when the human asked for the change and nothing unsent is lost.
> **Recorded as a possible future refinement; not adopted.** This client has no
> operator-initiated upgrade path for such a reload to hang off (gui.md §2.4: the bundle and the
> binary are one artifact, upgraded from outside the tab), so taking it today would mean inventing
> the trigger as well as the mechanism — and the case it would improve, a background daemon
> upgrade, is precisely the case openclaw *also* answers with a prompt.

**Q6 — Virtualisation versus find-in-page.** §9's `NOT_PORTED` row for scrollback search rests on
the browser's own find working, which stops being true the moment the transcript is virtualised.
tui-crate.md §12 Q1 defers the same question for the same reason (do not build it before a
session has been slow). Whichever one arrives first changes the other's answer, and they should be
decided together.

> **OPEN, not built.** v1 does not virtualise, so the browser's own find still works and the
> `NOT_PORTED` row is still true. What changed is that the row now carries its **expiry condition
> in the committed reason string** (`web/src/notported/tables.ts`), so a future reader meets the
> condition rather than only the verdict. Q6 and tui-crate.md §12 Q1 are still to be decided
> together.

**~~Q7 — Credential delivery to a browser.~~ — STRUCK (2026-08-30).**
~~§2.3 and §12.6. The client's constraints are settled;
the mechanism is not, and it belongs to the gateway spec. Recorded here because the client cannot
be built without knowing which of the three shapes it is talking to.~~ The mechanism is settled
and it is none of the three shapes this question listed: gateway-crate.md §5.6's **URL fragment**,
plus Amendment 1's memory-only storage rule (§2.3). §12.6 closes with it.

**Q8 — Backpressure, from the browser's side.** gui.md §5.6 records the unbounded dispatch→writer
channel as a deliberate gap, sound "for a colocated TUI that always reads" and explicitly *not*
sound "for a backgrounded browser tab." §5.1's coalescing keeps the client reading as fast as the
socket delivers — the client never applies backpressure by not reading, which is the one thing
that would turn the gap into daemon memory growth. Whether that is *enough* is unmeasured, and
must not be answered by bounding the channel without re-deriving server-crate.md §6.4.3, which
chose unbounded to escape a mid-turn deadlock.

> **OPEN, and the client's half is confirmed while the question itself is not.** §5.1's
> coalescing shipped as ruled — every event is applied to the reducer immediately and only the
> React *notification* is coalesced to one per animation frame — so the client does read as fast
> as the socket delivers and never applies backpressure by not reading. That is the one property
> that was in this client's power to establish, and it is established. **Whether it is enough
> remains unmeasured**: no backgrounded-tab session has been observed against a real workload, and
> nothing here licenses bounding the channel. Do not answer this by making
> `transport.rs`'s channel bounded without re-deriving server-crate.md §6.4.3 first.
