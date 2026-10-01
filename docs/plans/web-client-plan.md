# Implementation Plan — `web` (the React client)

Executable by implementer subagents working test-first. Nineteen tasks in dependency order; each
is self-contained given the Global Constraints plus that task's own text, and each is
independently re-launchable from a partially-built tree (Constraint 27).

Spec: **[docs/design/web-client.md](../design/web-client.md)** — twenty-eight rulings, decided
2026-08-23. Its rulings are settled; this plan sequences them and does not re-open them. Where
implementing one surfaced a contradiction with a sibling spec, it is written down in
[Amendments this plan requires](#amendments-this-plan-requires) rather than patched silently.

Parent decision record: **[docs/design/gui.md](../design/gui.md)** — §0 (the hypothesis and its
measurement), §1.4 (the v1 cut-line, **as amended: diffs are out**), §4 (client boundaries), §8
(the global order of work). Siblings, written concurrently and cross-referenced:
**[gateway-crate.md](../design/gateway-crate.md)** (serves the bundle, owns the auth handshake
and the `GET /blob/{hash}` reservation) and
**[protocol-amendments-gui.md](../design/protocol-amendments-gui.md)** (multi-client fan-out,
`approval/resolved`, `models/list`). Upstream, merged and shipped:
[server-crate.md](../design/server-crate.md) §5, §6.2, §6.4; [tui-crate.md](../design/tui-crate.md)
§3, §5, §6, §9, §10, §11. Form and closest content precedent:
[tui-crate-plan.md](tui-crate-plan.md) — the TUI is the client being ported.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **GUI client (web + daemon)** row's
hypothesis is binding and Task 19 records its measurement for this scope.

---

## What this plan owns, and what it does not

gui.md §8 orders ten items. **This plan owns exactly two of them.** Item numbers throughout this
document are gui.md §8's **current** ones; the three crate specs were written against the
pre-amendment numbering and resolve through gui.md §8's own renumbering table, which this plan
uses rather than re-deriving.

| gui.md §8 item | Owner |
|---|---|
| 1 — `gateway` crate (listener, secret, fence, registry, `log/export` deleted) | `gateway-crate.md`, a sibling plan |
| 2 — multi-client (connection dimension, approval broadcast + `resolved`, pending-on-attach) | `protocol-amendments-gui.md` Amendment A, a sibling plan |
| 3 — `models/list` + workspace root on `Initialized` | `protocol-amendments-gui.md` Amendment D + gui.md §7.6, a sibling plan. **A hard prerequisite for this one** — see below |
| **4 — `ts-rs` codegen + the drift test** | **this plan, Tasks 1–4** |
| **5 — the web client thin slice + the Playwright suite** | **this plan, Tasks 5–19** |
| 6 — TUI discover-or-start-then-attach | a sibling plan |
| 7 — `ContentBlock::Image` + the BLOB table | a sibling plan (`protocol-amendments-gui.md` Amendment B) |
| 8 — `session/delete` | a sibling plan (Amendment C) |
| 9 — diffs | its own spec first (gui.md §7.3) |
| 10 — Electron shell | a sibling plan |

**Not in the thin slice, by ruling, and a task that seems to need one is a plan defect to
raise rather than a scope to reinterpret:**

- **No diffs.** gui.md §1.4 was amended the day it was written to strike them; gui.md §7.3
  records that git integration "has no foundation in the repo yet"; web-client.md §11.1 rules v1
  renders no diff view and deliberately does not build the empty state either. What a file change
  looks like is the `write`/`edit` tool card it already produces.
- **No images.** ~~`ContentBlock` has two variants today (`crates/events/src/content.rs:11-25`);
  the third is gui.md §8 item 7. web-client.md §11.3 rules that the day it lands it **breaks this
  build**, which is Constraint 16's mechanism working, not a defect.~~ **Inverted: item 7's
  `ContentBlock::Image` landed on 2026-08-29, before this client.** So the build never broke and
  the notification was never needed — the client shipped a **three-variant total record** on day
  one, renders an inert placeholder for an image, and **fetches nothing** (`blob/get` is bucketed
  `NEVER`, Task 18). Same mechanism, shorter road; the prediction was wrong and web-client.md
  §11.3 is amended to say so.
- **No terminal emulator.** gui.md §7.5, web-client.md §11.2: `anser` in JSON mode, rendered as
  React elements, never through an HTML conversion.
- **No markdown rendering, no virtualisation, no themes, no search-in-scrollback.** Each is a
  committed `NOT_PORTED` row with a reason (Task 17), not an omission.

### The hard prerequisite: gui.md §8 item 3

> **`session/create { cwd, model, … }` requires both a working directory and a model
> (`crates/protocol/src/request.rs`), and a browser has neither.** It cannot read a filesystem
> (Constraint 1), and the roster is in-process `RunOptions.models` data
> (`crates/tui/src/lib.rs:49-73` — a citation that goes away with item 3, whose plan deletes
> `cli::model_roster` and `tui::ModelChoice` outright). gui.md §7.6 rules the answer —
> *"`Initialized` carries the daemon's workspace root, and `models/list` lands before the web
> client"* — and gui.md §8 promotes it from item 7 to item 3 for exactly this reason.
> `protocol-amendments-gui-plan.md` Part II owns it and has already settled the shape: **a
> `workspace: Option<String>` field on `Response::Initialized`**, not the `workspace/describe`
> method protocol-amendments-gui.md Q10 floated.

**Without both, this client cannot perform its first action.** The dependency is therefore
stated as a gate on one task rather than on the plan:

- **Tasks 1–9 do not need item 3 and may be executed before it lands.** They are the scaffold,
  the scripted daemon, the codegen, the codec, the connection runtime, the supervisor, the store,
  and the Playwright harness. None of them creates a session; Task 8's first-light test proves a
  handshake and a live socket, which needs no session at all.
- **Task 10 is the gate.** It is the first task that calls `session/create`, and its first
  instruction is to verify that item 3 landed. If it has not, Task 10 stops and reports; it does
  **not** fall back to web-client.md §6.1's interim (derive `cwd`/`model` from `session/list`,
  refuse honestly when empty), because gui.md §7.6 superseded that interim the same day it was
  written — see [Amendment 3](#amendment-3--61s-interim-is-superseded-and-104s-eight-becomes-nine).
- Landing Task 4 (the committed bindings) **before** item 3 is deliberate and is the cheapest
  possible test of the drift mechanism: item 3 adds `Request::ListModels`, `Response::Models`,
  `ModelProfileView`, `Capability::Models` and a field on `Response::Initialized`, so it will fail
  `cargo test --workspace` on the stale bindings until they are regenerated. That is the drift
  test doing its only job, one item after it was built. See
  [Amendment 6](#amendment-6--the-codegen-does-not-have-to-wait-for-every-protocol-amendment).

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**
Code comments cite these by number, as `tui`'s do ("Global Constraint 18").

### Inherited — preconditions, not suggestions

1. **The client is wire-only.** It never assumes colocation with the server, never reads a
   filesystem, never shells out, never opens a database, and never reads a host, port, or
   endpoint from configuration or an environment variable. Its socket URL is derived from
   `document.location` alone — `ws:`/`wss:` mirroring `http:`/`https:`, same host, same port,
   path `/rpc` (spec §1.1, §2.3 item 2). This is stricter than the TUI's position: the TUI *is*
   colocated and merely declines to depend on `server` (tui-crate.md §2.1); a browser has no
   choice, which turns a discipline into a property. The one thing the page reads from its own
   URL is the auth secret in `location.hash` (gateway-crate.md §5.6), and it is stripped with
   `history.replaceState` before the first render.

2. **Capability gating binds BOTH directions.** A control is rendered only when its capability is
   served, **and a prompt is accepted only from a server that advertised it** (spec §7.4). The
   second half is not defensive coding — it is a real review finding this repo already made once:
   the TUI's first approvals implementation gated the outbound controls and left the inbound path
   ungated, so *"a server that never advertised `Approvals` could push an `approval/request` and
   this client would open a modal and harvest the keystroke that answered it"* (tui-crate.md §10,
   2026-08-22). The fix is `crates/tui/src/app.rs:970-976`, pinned by **two** tests worth porting
   as a pair: `an_unadvertised_approval_request_is_refused_and_never_prompts`
   (`crates/tui/src/screens/approval.rs:415`) and the exhaustive key×modifier sweep
   `approvals_unserved_produces_no_approval_effect_for_any_key`
   (`crates/tui/src/app.rs:2157`), which asserts that *no* key on *either* send path produces an
   approval effect. Refuse with a banner, and **never queue the prompt**.
   protocol-amendments-gui.md §5.3 generalises the rule: *the
   capability that gates an affordance gates every inbound datum whose only use is that
   affordance*, and binds `approval/resolved` to `Approvals` the same way.

3. **Never fabricate a `Preamble`; never append an event; no `log/append` fallback arm.** The
   server authors the `Preamble` at `session/create` (CLAUDE.md's cache-prefix-stability
   invariant; cli-crate.md §9's retirement, executed), and a client-side placeholder is now a
   `PreambleAlreadyPresent` rejection rather than an honest stand-in (tui-crate-plan.md Task 6).
   The TUI keeps a `log/append` fallback arm for a server that does not serve `TurnExecution`
   (tui-crate.md §5.2); **this client does not** (spec §6.4). `TurnExecution` unserved ⇒ no
   composer and one honest notice — which is also what removes `log/append` from the reachable
   method set (Constraint 5, Task 18).

4. **A session's model is fixed at creation, so switching model is a NEW session and the UI must
   say so.** tui-crate.md §5.8 Ruling 3 and its Task 19: the chain is `stream/unsubscribe` →
   `session/create { cwd, model }` → `stream/subscribe`, sequential, in the same cwd, and the new
   transcript opens with a notice explaining why it is new. No code path mutates an existing
   session's model. In this client the affordance itself is gated on `models/list` being served
   (Task 10, Task 15).

5. **The client's reachable method set is declared, closed, and proven from both ends.** The
   slot-bound set is nine methods once item 3 lands (spec §10.4 as amended by
   [Amendment 3](#amendment-3--61s-interim-is-superseded-and-104s-eight-becomes-nine)); the three
   control methods are excluded for the same reason the TUI excludes them — they never touch the
   slot. Every other method in `Request::METHODS` (`crates/protocol/src/request.rs:262-280`) must
   be unreachable from any client code path. Task 18 makes this a partition test.

6. **Version gates fail closed, with no N-1 window.** One pinned protocol version, read from the
   generated `kinds.ts` and **never written down by hand** (spec §3.2, §4.2). A mismatch is a
   **typed, terminal state** — `VersionMismatch { found, expected }` — rendered as an honest
   full-surface notice naming both numbers, never a panic, never lenient decoding, and **the
   supervisor schedules no retry** (spec §4.2, §4.4 R4). Retrying a closed gate is a reconnect
   storm against a wall, which claude-code shipped repeatedly
   (`../claude-code/CHANGELOG.md:877`, `:852`). An unknown discriminant on a decoded frame is a
   `BadFrame`, rendered, never an ignored frame (spec §3.4 rule 3).

7. **One ordinary request in flight; the three control methods bypass the slot.**
   `pending: {id, method} | null`, an optional and **never a map** (`crates/tui/src/client.rs:149`);
   the three controls — exactly the set `is_control_method` names
   (`crates/tui/src/app.rs:1372-1374`: `approval/respond | turn/steer | turn/interrupt`) — are
   written immediately and tracked in a small array (`client.rs:155`); `route` matches the slot
   first, then the control array, then classifies the response `Stray` and renders a banner naming
   the id (`crates/tui/src/client.rs:264-298`; spec §4.3; server-crate.md §6.4.4;
   tui-crate.md §3.1's 2026-08-22 narrowing). **Getting this wrong deadlocks the approval that
   would free the slot**: an `approval/respond` that waited for the slot would wait for the
   `turn/submit` occupying it, which is itself blocked inside the gate on that very approval.
   Three consequences the port must carry, each already load-bearing in Rust:
   - **A control reply short-circuits before any slot-freed bookkeeping** —
     `crates/tui/src/app.rs:1017-1034` returns an empty effect list on a control reply, so no
     intent chain runs and no queued submit drains. Draining the queue there would emit a send the
     slot must refuse.
   - **An ordinary request attempted while the slot is occupied does not go on the wire.** A
     submit is **queued visibly** (`crates/tui/src/app.rs:738-784`); a command is **refused** with
     a notice and never queued (`crates/tui/src/app.rs:789-808`).
   - **A failed write burns no id and records nothing** — `next_id` increments only after the
     flush succeeds (`crates/tui/src/client.rs:242`), so the id sequence and the bookkeeping
     cannot disagree.

8. **Constants cite provenance.** Every backoff, timeout, threshold and ladder step carries a
   comment naming the harness, incident, or measurement it came from (CLAUDE.md; spec §1). "Seemed
   reasonable" is not provenance. Where a constant genuinely has none, it says
   `PROVENANCE: NONE.` and explains the bound, following `MAX_STEPS_PER_TURN`'s precedent
   (`crates/core/src/config.rs:42-48`). All of `web/`'s constants live in one module so the rule
   is auditable by reading one file, mirroring `crates/core/src/config.rs` and its test
   `every_constant_has_a_provenance_comment` (`crates/core/src/config.rs:115-158`).

9. **Determinism.** No ordering that reaches a rendered string may come from object-key iteration
   or from a `Set`/`Map` built in nondeterministic order. Rendered order is either the log's order
   (an array in `seq` order) or an explicit comparator (CLAUDE.md's `Vec`/`BTreeMap` rule, in the
   other language).

10. **Honesty over convenience.** An unserved capability gets no affordance and no placeholder; an
    unknown fact is not fabricated; a queue that is not visible does not exist (spec §8.2); a
    disconnect never silently drops user input (spec §8.4). Three different connection states get
    three different sentences, because "Reconnecting…" shown while nothing is scheduled is the lie
    t3code names (`../t3code/docs/internals/connection-runtime.md:88-91`).

### Dependencies — the answer is no

11. **Rust side.** `ts-rs` becomes a plain (non-optional) dependency of **`events` and `protocol`
    only**, declared in `EXTERNAL` for both with `default-features = false` and a comment pricing
    the transitive tree, in the style of `gateway`'s `tungstenite` row (gateway-crate.md §1.2).
    It is **not** behind a cargo feature: `check_boundaries.py` reads manifests, not feature
    graphs, so the boundary check would police the union and enforce nothing — tui-crate.md §2's
    reasoning, unchanged (spec §3.1). Justification, per crate:
    - **`events`** — the derive must sit on the type, and the event vocabulary the projection
      folds over lives there: `Event`, `EventBody`, `SurfaceEvent` and its five bodies
      (`crates/events/src/surface.rs:18-29`), ~~all twenty-eight `JournalEvent` variants~~ **every
      `JournalEvent` variant — twenty-nine as built, `SessionHidden` being the twenty-ninth**
      (`JournalEvent::VARIANTS`, `crates/events/src/journal.rs:278`), `ContentBlock` (**three**
      variants as built, `Image` included), `BlobHash`, `Delta`, `ToolOutcome`, the id
      newtypes. A generator that parsed source instead (`typeshare`) was rejected because its
      annotations are comments, which drift silently — the exact failure the exercise exists to
      remove (spec §3.1).
    - **`protocol`** — the whole client API surface: `ClientMessage`, `ServerMessage`, `Request`
      (every variant), `Response`, `Notification`, `RpcError`, `ErrorData`, `Capability`,
      `Capabilities`, `SessionSummary`, `ApprovalPrompt`, `ContextView`. `protocol` already
      depends on `events` (`ALLOWED`), so the drift test can live there and see both.
    - **Nowhere else.** No other crate gains it. `core`, `server`, `tools`, `providers`,
      `sandbox`, `tui` and `cli` are untouched by Tasks 1–4.

12. **Rust side, dev-only.** `DEV_ALLOWED` gains `"gateway": {"core"}` for the scripted-daemon
    example (Task 2), for exactly the reason the `tui` row already records: `AgentIngredients`'s
    signature names `core` types (`Provider`, `Tool`, `Policy`, `Approver`, `SessionConfig`) that
    `server` does not re-export, and `EchoIngredients` never issues a tool call
    (`crates/tui/tests/end_to_end.rs:1125`), so an approval — the flow the suite exists for —
    cannot arise against it. Examples link dev-dependencies and ship in no release artifact.
    This contradicts gateway-crate.md §1.2's "No `DEV_ALLOWED` row" and is
    [Amendment 4](#amendment-4--gateway-gains-a-dev_allowed-row-for-the-scripted-daemon).

13. **TypeScript side: `WEB_EXTERNAL`.** The allowed npm dependencies, split
    `dependencies` / `devDependencies`, the direct analogue of `EXTERNAL`
    (`scripts/check_boundaries.py:54`). An undeclared package fails the check. **No state-management
    library, no data-fetching library, no component library, no jsdom, no
    `@testing-library/react`** (spec §2.2, §5.1) — layer 1 has no DOM by ruling (spec §10.1), so a
    DOM emulator would be a dependency with no consumer. Tailwind is the one styling dependency
    (gui.md §2.5). `npm`, with `package-lock.json` committed: this repo commits `Cargo.lock`, and
    `npm` is the one package manager that needs no additional binary installed (spec §2.2).

14. **TypeScript side: `WEB_LAYERS`.** TypeScript has no crate boundary and a browser bundle is one
    linkage unit (spec §2.4):

    | Layer | May import | Exists to |
    |---|---|---|
    | `wire/` | nothing local (generated types + the frame codec) | be the only place a wire shape is named |
    | `projection/` | `wire/` | be the chat projection and the sanitizer — pure, no React, no IO |
    | `runtime/` | `wire/`, `projection/` | own the socket, the slot, the supervisor, the store |
    | `ui/` | `wire/` (types only), `projection/` (types only), `runtime/` (the store's read + dispatch API), `notported/` | render |
    | `notported/` | nothing local except its own generated file | be the parity table (Task 17) |

    Plus two forbidden-identifier rules, because a layer map alone does not stop a component from
    doing the wrong thing inside its own layer: **`new WebSocket`, `fetch(`, `setTimeout` used for
    retry, and any timer scheduling a reconnect may appear only under `runtime/`**; and
    **`projection/` may not import from `react`**. t3code states the first rule twice and enforces
    it nowhere (`../t3code/docs/internals/connection-runtime.md:39-40`;
    `docs/internals/overview.md:58-59`), and its own lint plugin registers four rules, none of them
    this one (`../t3code/oxlint-plugin-t3code/index.ts:12-17`).

15. **Generated TypeScript is committed, carries a `// @generated` header, and is never
    hand-edited** (spec §3.2). Committing is what lets the web app build with no Rust toolchain
    (gui.md §4.2) and what makes a variant addition a reviewable diff rather than a runtime
    surprise. A hand-edit is caught by a header test, not silently overwritten later.

16. **The exhaustiveness mechanism is not optional decoration — it is how the Rust "no wildcard
    match arms on `SurfaceEvent`" invariant survives the language boundary.** All four halves,
    always (spec §3.3):
    - **(a) Total records, not switches**, wherever the set is closed:
      `const SURFACE: { [K in SurfaceEvent["type"]]: Handler<K> } = { … }`. A missing key is a
      compile error and an extra key is a compile error. Stronger than a `switch`, because it
      fails even when nobody wrote any dispatch code for the new variant. Applied to
      `SurfaceEvent` (5), `JournalEvent` (~~28~~ **29 as built**), `ContentBlock` (**3 as built**,
      `Image` included), `Delta`, `ToolOutcome`, `ShadowOp`,
      `ErrorData`, `Response`, `Notification` — **nine closed sets, each pinned against its own
      census array in `kinds.ts` rather than against a number written here** (ten arrays in all,
      the tenth being `REQUEST_METHODS`, which Task 18's partition walks). Task 4 emitted four of
      those arrays; the other six landed in Task 5 with their consumers, a plan gap closed in
      flight rather than a set silently narrowed.
    - **(b) `assertNever(x: never): never` at the tail of every residual `switch`.**
    - **(c) `@typescript-eslint/switch-exhaustiveness-check` set to `error`.**
    - **(d) A runtime census per closed set**, asserting `Object.keys(TABLE).sort()` equals the
      corresponding array in the generated `kinds.ts` — the direct analogue of
      `census_covers_every_surface_variant` (`crates/tui/src/render.rs:1829`), which pins the
      renderer's fixture list against `SurfaceEvent::VARIANTS` and `NAMES` so a sixth variant
      cannot be added silently (tui-crate.md §6). This is the belt to (a)'s braces: it survives a
      table whose type annotation someone loosened.

    None of the four may be dropped as redundant. The honest limit is stated so nobody assumes
    more: this makes the *build* break, not the *same commit* break — the drift test (Task 4) is
    what closes that, by failing `cargo test --workspace` first.

17. **Components never construct transports, retry loops, or RPC clients.** One WebSocket per tab,
    owned by a single `ConnectionRuntime` created once at the application root; components
    subscribe and dispatch **intents**, never frames (spec §4.1, §5.5). A component may not decode
    a wire frame, may not hold a copy of transcript state, may not render a server-supplied string
    through any HTML sink, and may not render an affordance for an unserved capability. Constraint
    14's forbidden-identifier rules are the enforcement.

18. **`cargo test --workspace` must never require Node.** No `build.rs` shells out to a JavaScript
    toolchain; `web/` is not a Cargo workspace member; `gateway`'s asset build script is std-only
    and a missing `web/dist` yields an empty embed table rather than a build failure
    (gateway-crate.md §7.1, spec §2.1, §2.3 item 5). A Rust-only change must never fail on a
    JavaScript toolchain problem.

### Engineering conventions

19. **Test-first.** Write the failing test, watch it fail, then implement. Rust tests inline as
    `#[cfg(test)] mod tests` except the drift test (`crates/protocol/tests/`) and the scripted
    daemon's own suite; TypeScript layer-1 tests colocated as `*.test.ts` beside the unit under
    test; Playwright specs under `web/tests/e2e/`.

20. **The reducer is pure**: `update(state, AppEvent) → [state, Effect[]]`, no IO, living in
    `runtime/`, framework-agnostic, with `useSyncExternalStore` as the only React binding
    (spec §5.1). This is `crates/tui/src/app.rs`'s `App::update(&mut self, AppEvent) → Vec<Effect>`
    and `crates/tui/src/lib.rs`'s `run`/`perform_effects` seam, transliterated —
    tui-crate.md §7: *"that split, not any test harness, is what makes layer 1 of §9 possible."*
    Layer 1 drives the reducer with canned frames and zero DOM.

21. **`tsc --noEmit` with `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes`, and
    `noImplicitReturns`** (spec §2.2). Constraint 16 depends on all four: without `strict` the
    `never` assertion silently accepts `any`.

22. **No HTML sink exists.** `dangerouslySetInnerHTML` is banned by lint; markdown is not rendered;
    `anser` is used in its **JSON** mode and its HTML mode is banned by the same rule (spec §7.3
    S6, §11.2). The `prose` profile is not an XSS boundary — React's escaping is — but removing
    the sink entirely means there is no boundary to get wrong.

23. **The Playwright suite has no sleeps.** `page.waitForTimeout` and bare `setTimeout` are banned
    by lint inside `web/tests/`. Five mechanisms replace them (spec §10.3), and a task that
    reaches for a sixth is a plan defect to raise:
    1. **The approver blocks the turn.** `ChannelApprover` blocks inside the gate until the client
       answers (server-crate.md §6.4.5a), so between the `approval/request` and the answer
       *nothing can arrive*. The browser is just another client of that hold. This is the TUI's
       first mechanism verbatim (`crates/tui/tests/end_to_end.rs:1135-1138`: the exchange is
       driven, *"not the clock"*).
    2. **A keep-polling scripted provider drives the control frames.** A steer or an interrupt is
       consumed only at a boundary poll (server-crate.md §6.4.4), so a test cannot know when its
       frame landed and does not need to; the plan's `keep_polling` mode improvises another
       `ToolUse` step until a needle appears in the model context or the control lands, and every
       assertion is about the **outcome**. `MAX_STEPS_PER_TURN = 50`
       (`crates/core/src/config.rs:48`, enforced at `crates/core/src/turn.rs:314-317`) bounds it,
       so a frame that never lands fails loudly instead of hanging
       (`crates/tui/tests/end_to_end.rs:1139-1146`).
    3. **Playwright's auto-retrying assertions, against declared state.** The app exposes its own
       state as data attributes — `data-conn`, `data-turn`, `data-echo`, `data-approval`,
       `data-seq-high`, `data-attempts` — which are the same hooks accessibility needs. Assertions
       target roles and these attributes, **never CSS classes and never pixel geometry**.
    4. **Real wakeups, never waited-out timers.** No test waits out a backoff step. R6's external
       wakeups are product affordances and are *driven*: `context.setOffline(false)` fires
       `online`; the Retry button is clicked; visibility is toggled. This is the browser-side
       equivalent of the TUI's "the test drives the exchange" — a backoff ladder observed by
       waiting is a sleep with a different name.
    5. **Transport failure is a real process death.** The daemon is killed and restarted on the
       recorded port; there is no test hook that fakes a disconnect. Offline is
       `context.setOffline(true)`.

24. **What the Playwright suite starts and tears down** (spec §10.2; the TUI's scheme at
    `crates/tui/tests/end_to_end.rs:62-85`):
    - **`globalSetup`, once, shared across workers**: `npm run build`, then
      `cargo build --example scripted_daemon -p hephaestus-gateway` — in that order, because the
      example embeds `web/dist` through `gateway`'s build script. The tests run the **embedded**
      bundle path, not the dev server, because that is the path users get (spec §2.3).
    - **Per test file**: a unique temp database path — **no `tempfile`**; the TUI's process-id +
      wall-clock-nanos + per-process atomic-counter scheme
      (`crates/tui/tests/end_to_end.rs:62-76`) — and the daemon spawned with
      `--db <temp> --listen ws://127.0.0.1:0 --plan <plan.json> --method-log <path>`. The harness
      reads the `{"listening":"127.0.0.1:PORT","secret":"…"}` line from the child's stdout
      (spec §2.3 item 7) and **never reads the user's real registry file**, so a test run cannot
      touch a real session.
    - **Teardown**: the daemon is signalled, then killed after a bounded deadline; the temp
      database and its `-wal`/`-shm` siblings are removed with failures ignored, so a cleanup
      error cannot mask a prior assertion (`crates/tui/tests/end_to_end.rs:78-85`, whose comment
      states exactly that rationale). Nothing global is torn down that could mask a failure.

25. **Every task ends green on the full gate, both toolchains:**
    ```bash
    cargo test --workspace
    cargo clippy --all-targets -- -D warnings
    python3 scripts/check_boundaries.py
    npm --prefix web run check      # tsc --noEmit && eslint && vitest run   (from Task 1)
    npm --prefix web run e2e        # Playwright against a real daemon       (from Task 8)
    ```
    The last two are **not** invoked from cargo (Constraint 18). A task before Task 1 has no
    TypeScript gate; a task before Task 8 has no Playwright gate; every task from there on runs
    all five and every one of them must pass.

26. **Do not implement outside the task's listed files.** A type needed from a later task is a
    plan bug — report it rather than inventing it. A spec sentence the implementation contradicts
    is amended in the same change, never left stale (CLAUDE.md).

27. **Every task is independently re-launchable from a partially-built tree.** Implementer
    sessions die mid-flight. A fresh agent picking up a task must: run the Constraint 25 gate
    first to learn the tree's actual state; treat work already present as satisfying its
    preconditions rather than as a conflict; and **never delete another task's output to start
    clean.** If the tree contains a half-finished version of *this* task, finish it — do not
    restart it. If a *later* task's files already exist, leave them alone and report the
    surprise.

---

# Part I — the contract (gui.md §8 item 4)

## Task 1: `web/` scaffold, the toolchain gate, and the second half of `check_boundaries.py`

**Rulings:** spec §2.1 (the directory is not a crate), §2.2 (toolchain), §2.4 (what replaces the
boundary map), §10.1 (layer 1 has no DOM). gui.md §2.4, §2.5.

**Files created:** `web/package.json`, `web/package-lock.json`, `web/tsconfig.json`,
`web/vite.config.ts`, `web/eslint.config.js`, `web/vitest.config.ts`, `web/index.html`,
`web/src/main.tsx`, `web/src/constants.ts`, `web/.gitignore` (ignoring `dist/` and
`node_modules/`), `web/README.md` (three lines: the two commands and the pointer to the spec).
**Files edited:** `scripts/check_boundaries.py`, root `.gitignore` if needed.

`web/` sits **beside** `crates/`, is not a Cargo workspace member, and is not a crate. `gateway`
depends on a **directory of built files**, not on a build system (spec §2.1). Create the four
layer directories empty with a one-line `README` each naming what may live there (Constraint 14):
`web/src/wire/`, `web/src/projection/`, `web/src/runtime/`, `web/src/ui/`.

`package.json` scripts, exactly:
`build` = `vite build`; `check` = `tsc --noEmit && eslint . && vitest run`; `e2e` =
`playwright test` (added in Task 8); `dev` = `vite`. **One command runs everything the way
`cargo test --workspace` does** (spec §2.2). The build must emit `web/dist/index.html`,
content-hashed `web/dist/assets/`, and `web/dist/build-id` — one line, ~~the short git rev plus
the Vite build timestamp~~ **a DETERMINISTIC stamp: `<short-rev>` when `web/` is clean,
`<short-rev>-dirty.<12 hex>` when it is not** — also compiled in via
`import.meta.env.VITE_BUILD_ID` (spec §2.3).

> **Amended 2026-08-30: the timestamp had to go, and the reason is a measured 20-minute
> regression.** A `Date.now()` component made **every** `npm run build` emit byte-different
> `dist/` files; `crates/gateway/build.rs` embeds those bytes at compile time, so every Playwright
> run's `globalSetup` build invalidated `hephaestus-gateway`, and with it `cli` and every
> dependent test binary — turning the next `cargo test --workspace` into a 20+ minute rebuild
> (measured in this repo, 2026-08-30). With the deterministic stamp, plus
> `web/tests/global-setup.ts` skipping the build when `dist/build-id` already equals
> `computeBuildId()`, two consecutive builds are byte-identical and a warm `npm run e2e` runs in
> ~3 s. The stamp still identifies the bundle exactly — any `web/` source change yields a new one
> and a real rebuild — so what is gone is freshness-by-wall-clock, deliberately. Computed in one
> place, `web/scripts/build-id.mjs`, whose header comment is authoritative and is not restated
> here. Task 9's staleness banner is **unaffected**: it compares the daemon's own `server_version`
> across reconnects, never this stamp.

`check_boundaries.py` gains a second half that reads `web/package.json` and walks `web/src/`, so
the command CLAUDE.md already names polices both languages (spec §2.4). Two new maps, edited
deliberately in the same commit as any change that needs them, exactly like `ALLOWED` and
`EXTERNAL`:

- **`WEB_EXTERNAL`** — `dependencies` and `devDependencies` as two declared sets. An undeclared
  package fails. Seed it with exactly what this task installs and nothing speculative:
  `dependencies` = `react`, `react-dom`; `devDependencies` = `typescript`, `vite`,
  `@vitejs/plugin-react`, `tailwindcss`, `@tailwindcss/vite`, `vitest`, `eslint`, `@eslint/js`,
  `typescript-eslint`, `eslint-plugin-react-hooks`, `globals`, `@types/react`, `@types/react-dom`,
  `@types/node`. (`anser` arrives in Task 11, `@playwright/test` in Task 8; each is a deliberate
  map edit in its own task.)
- **`WEB_LAYERS`** — Constraint 14's table, plus the two forbidden-identifier rules. Walking
  `import` statements is a dozen lines; `eslint-plugin-boundaries` was rejected as the primary
  mechanism because it is a dependency that must itself be declared and its config is a second
  place the map lives (spec §2.4). An ESLint rule may be added later as an editor affordance; the
  Python check is the authority.

**Tests first.** In `scripts/check_boundaries.py`'s own terms — the script is the test, so write
the failing fixtures first: (1) a temporary `web/package.json` carrying an undeclared package
makes the script exit `1` naming it; (2) a temporary file under `web/src/projection/` importing
`react` fails; (3) one under `web/src/ui/` importing from `web/src/wire/` **passes** while one
importing `runtime/` internals that are not the store's read+dispatch API fails; (4) a
`new WebSocket` outside `runtime/` fails; (5) a `setTimeout` in `runtime/` passes and one in
`ui/` scheduling a reconnect fails; (6) the whole script still passes on the real tree, with the
crate count unchanged. On the TypeScript side, one Vitest test asserting `import.meta.env` carries
a non-empty `VITE_BUILD_ID` under `vite build`, so the build stamp cannot silently go missing.

**Done:** `python3 scripts/check_boundaries.py` prints both halves and exits `0`;
`npm --prefix web run check` exits `0` against an app that renders nothing; `npm --prefix web run
build` produces `dist/index.html`, `dist/assets/`, and `dist/build-id`; `cargo test --workspace`
is untouched and still green; **no Rust file changed in this task**.

## Task 2: `crates/gateway/examples/scripted_daemon.rs` — the deterministic daemon

**Rulings:** spec §10.2 (why an example binary, not the shipped one), §2.3 item 7 (the listening
line), §10.3 (determinism), §10.4 (the wire-side half of the coverage checklist). gui.md §4.7.
Answers spec Objection §12.4 by making the scripted daemon a **deliverable of this plan**, not
test scaffolding discovered later.

**Files created:** `crates/gateway/examples/scripted_daemon.rs`,
`crates/gateway/tests/scripted_daemon.rs`. **Files edited:** `crates/gateway/Cargo.toml`
(dev-dependencies), `scripts/check_boundaries.py` (`DEV_ALLOWED` gains `"gateway": {"core"}` —
Constraint 12, [Amendment 4](#amendment-4--gateway-gains-a-dev_allowed-row-for-the-scripted-daemon)).

This is Rust-only and needs no Node. It exists because `EchoIngredients` never issues a tool call
(`crates/tui/tests/end_to_end.rs:1125`), so an approval — the flow the suite exists for — cannot
arise against it; a live provider is non-deterministic, costs money, and CI cannot have a key
(spec §10.2). Cargo builds examples on demand and ships them in no release artifact.

Port `crates/tui/tests/end_to_end.rs`'s section 7 machinery verbatim in shape, generalised from
in-test constants to a JSON plan file:

- `QueueIngredients` (`end_to_end.rs:1390-1451`): one `TurnPlan` popped per `turn/submit`, the
  **real** tool catalog (`hephaestus_core::catalog()`, `:1432`), the **real**
  `AllowlistPolicy::v1()` (`:1433`) so `date` genuinely asks and `echo` genuinely does not, and
  `DrainMode::OneAtATime` (`:1447`) so a steer is not refused.
- `ScriptedProvider` (`:1310-1379`) with both `WhenExhausted` modes: `Panic` (`:1155-1157`) for
  fully-scripted turns, and `KeepPolling { end_when_context_mentions }` (`:1158-1170`) for the
  control-frame flows, improvising an allowlisted `bash echo still-working` step (`:1270-1291`) so
  no modal steals the keyboard.
- The daemon is otherwise **real in every sense that matters**: real `TcpListener`, real
  `SessionStore` over a real SQLite file, real `Server::with_controls`, real fence, real secret,
  real turn loop. Only the model is scripted — which is what the TUI's layer 2 does.

Two modes, per spec §10.2: `echo` (the real `EchoIngredients`, no tool calls — the daemon that
never advertises a served `Approvals` path is instead produced by constructing with
`Server::with_ingredients`, since **construction decides the advertisement**,
server-crate.md §6.4.6 and `end_to_end.rs:121-128`) and `scripted` (a per-test JSON plan).

Flags: `--db PATH --listen ws://127.0.0.1:PORT [--plan FILE] [--echo] [--protocol-version N]
[--method-log PATH] [--assets DIR]`.

- **`--protocol-version N`** exists for one test: flow 10's version mismatch (spec §10.4). It
  overrides only what `initialize` reports. Confining it to a dev-only example is what keeps
  Constraint 6's gate honest without a knob on the shipped binary.
- **`--method-log PATH`** appends every `method` string the daemon *receives*, one per line. This
  is the wire-side half of Task 18's checklist — the difference between "no code path emits it"
  and "it never went out."
- **On listen, print exactly one machine-readable line to stdout:**
  `{"listening":"127.0.0.1:PORT","secret":"<64 hex>"}` and flush. This is the harness's only way
  to attach to an ephemeral port without reading the user's real registry file. See
  [Amendment 5](#amendment-5--the-listening-line-belongs-to-the-example-not-to-hephaestus-serve).

**Tests first**, in `crates/gateway/tests/scripted_daemon.rs`, over a real socket with a
`tungstenite` client and no browser: (1) the process prints exactly one parseable listening line
before accepting anything, and the port in it is the port that accepts; (2) `--echo` mode's
`initialize` advertises `v1_without_loop` and `--plan` mode's advertises `v1_with_controls`
(`end_to_end.rs:1481-1485`'s assertion, over a socket); (3) a scripted `date` turn produces a real
`approval/request`, the connection answers `approval/respond { allow_once }`, and the tool
genuinely runs — `ToolOutcome::Ok`, `ApprovalDecided { AllowOnce }` in the log
(`end_to_end.rs:1471-1631`'s test A, over a socket); (4) `keep_polling` plus a `turn/interrupt`
ends the turn `TurnEndReason::Aborted` and never `MaxSteps`; (5) `--protocol-version 999` makes
`initialize` report `999` and changes nothing else; (6) `--method-log` records every received
method exactly once per frame, in arrival order; (7) the temp database and its siblings are the
harness's to remove and the daemon holds no lock after exit.

**Done:** `cargo test --workspace` green with no Node installed;
`python3 scripts/check_boundaries.py` green with the new `DEV_ALLOWED` row; the example builds
with `cargo build --example scripted_daemon -p hephaestus-gateway`; **`cargo build --release`
produces no artifact containing this file** (the example is not a `[[bin]]`).

## Task 3: `ts-rs` on `events` and `protocol`, and the two missing census constants

**Rulings:** spec §3.1 (what is exported and why `ts-rs`), §3.2 (`kinds.ts`'s sources),
§3.4 (what the generator cannot express). protocol-amendments-gui.md §5.4
(`Notification::METHODS`). gui.md §4.2.

**Files edited:** `crates/events/Cargo.toml`, `crates/protocol/Cargo.toml`, root `Cargo.toml`
(`[workspace.dependencies]`), `scripts/check_boundaries.py` (`EXTERNAL` for both crates),
`crates/events/src/surface.rs`, `crates/events/src/journal.rs`, `crates/events/src/content.rs`,
`crates/events/src/lib.rs`, `crates/protocol/src/*.rs` (derives only),
`crates/protocol/src/notification.rs` (or wherever `Notification` lives).

Add `#[derive(TS)]` and the `#[ts(...)]` attributes to every root in spec §3.1's list and its
transitive closure. **No behaviour changes in this task** — derives, attributes, and two
constants, nothing else.

Three generator gaps get their ruling here, not later (spec §3.4):

1. **`serde_json::Value` maps to `unknown`, never `any`.** `ToolCallRef.args`,
   `ApprovalPrompt.args` and `ToolSchemaSnapshot.input_schema` are opaque JSON by design
   (`crates/events/src/surface.rs:158-159`). `unknown` forces a narrowing at every render seam —
   which is exactly what the TUI's `args_summary` already does, falling to the JSON arm and never
   to a panic (`crates/tui/src/chat.rs:567-583`). `any` here would let a malformed `args` reach
   the approval panel as `undefined` and render an empty command: the §7 scar again.
2. **Newtypes are branded, not aliased.** `SessionId`, `ToolCallId`, `Seq`, `StepId`, `TurnId`,
   `ApprovalId` each emit as `string & { readonly __brand: "…" }` so the compiler keeps the
   distinctions `events` pays for. Under a naive generation a `Seq` is assignable to a `TurnId`.
3. **Adjacently-tagged enums must emit as discriminated unions** narrowable by the `type` key.
   This is the property that makes Constraint 16(a) possible; if `ts-rs`'s emission for any
   enum in the closure is not narrowable, **stop and report** — it is a plan defect, not a reason
   to loosen the table.

Two census constants are added, both small additions inside an existing discipline:

- **`JournalEvent::VARIANTS` and `JournalEvent::NAMES`**, mirroring `SurfaceEvent`'s
  (`crates/events/src/surface.rs:31-42`). `JournalEvent` has `kind()`
  (`crates/events/src/journal.rs:250-278`) and a census test
  (`kinds_are_unique_and_snake_case`, `crates/events/src/journal.rs:635`) but **no name list**
  today — verified. Twenty-eight names, in declaration order.
- **`Notification::METHODS`** — **owned by item 2**, not by this task.
  protocol-amendments-gui.md §5.4 specifies it verbatim —
  `&["stream/event", "approval/request", "approval/resolved"]` — with its census
  `notification_methods_census`, and its stated reason is this plan: *"notifications are about to
  be decoded by a second client in a second language."* **Assert its presence and move on.** Add
  it here only if item 2 shipped without it, and say so in the completion note, because that is a
  sibling plan missing a deliverable rather than a gap in this one.

**Tests first**, inline: (1) `JournalEvent::NAMES` has exactly `VARIANTS` entries and equals
`all_variants().map(kind)` in order — extending the existing census at
`crates/events/src/journal.rs:635` rather than adding a parallel one; (2) the same for
`Notification::METHODS` against a hand-built one-of-each vector; (3) one `TS::decl()` smoke test
per closed set asserting the emission contains the discriminant key, so a non-narrowable
emission fails here and not three tasks later; (4) a branding test — `SessionId::decl()`
contains `__brand`; (5) `ToolCallRef::decl()` contains `unknown` and does **not** contain `any`.

**Done:** `cargo test --workspace` green; `cargo clippy --all-targets -- -D warnings` green;
`python3 scripts/check_boundaries.py` green with `ts-rs` declared in `EXTERNAL` for `events` and
`protocol` **and for no other crate**; the `EXTERNAL` comment prices `ts-rs`'s transitive tree the
way `gateway`'s `tungstenite` row does; `default-features = false` is set.

## Task 4: the generator, `kinds.ts`, and the drift test

**Rulings:** spec §3.2 (where it lands and the exact test), §4.2 (the client pins the version from
`kinds.ts`). gui.md §4.2.

**Files created:** `crates/protocol/tests/ts_bindings.rs`, `web/src/wire/generated/**` (committed),
`web/src/wire/generated/kinds.ts` (committed). **Files edited:** `web/tsconfig.json` if a path
alias is wanted.

> **The test, precisely, so it cannot be implemented as a weaker thing.** `ts_bindings.rs` builds
> the expected file set in memory (each exported type's declaration, via `ts_rs`), reads the
> committed directory at `$CARGO_MANIFEST_DIR/../../web/src/wire/generated`, and asserts **set
> equality over filenames and byte equality over contents**. Set equality is the half that catches
> a *removed* or *renamed* type — a byte comparison over the intersection would pass while a file
> went stale on disk and kept compiling in the browser. The failure message names the one command
> that fixes it (spec §3.2).

A second test asserts the `// @generated` header is present on every committed file, so a
hand-edit is caught rather than silently overwritten later (Constraint 15).

`kinds.ts` is written by the same test, because `ts-rs` emits *types* and TypeScript needs
*values* for Constraint 16(d)'s runtime census. It holds `export const SURFACE_KINDS`,
`JOURNAL_KINDS`, `REQUEST_METHODS`, `NOTIFICATION_METHODS`, and
`export const PROTOCOL_VERSION` — sourced from `SurfaceEvent::NAMES`
(`crates/events/src/surface.rs:36-42`), `JournalEvent::NAMES` (Task 3),
`Request::METHODS` (`crates/protocol/src/request.rs:262-280`), `Notification::METHODS`, and
`PROTOCOL_VERSION` (`crates/protocol/src/lib.rs:37`). This is what turns "the client pins the
protocol version it speaks" into a fact the build carries rather than a number someone typed
twice.

The regeneration command is a single documented env-gated run —
`HEPH_UPDATE_TS_BINDINGS=1 cargo test -p hephaestus-protocol --test ts_bindings` — and the
failure message prints it verbatim.

**Tests first:** (1) with the committed directory deleted, the test fails and its message names
the regeneration command; (2) with one committed file's last byte flipped, it fails naming that
file; (3) with an extra unexpected `.ts` file present, it fails (the set-equality half); (4) with
a committed file's `// @generated` header removed, the header test fails; (5) `kinds.ts`'s
`SURFACE_KINDS` equals `SurfaceEvent::NAMES` and `JOURNAL_KINDS` ~~has twenty-eight entries~~
**equals `JournalEvent::NAMES` — twenty-nine as built; the test compares the arrays, never a
literal count**;
(6) `PROTOCOL_VERSION` in `kinds.ts` equals the Rust constant. On the TypeScript side, one Vitest
test importing every generated module and asserting `kinds.ts`'s arrays are non-empty — so
`npm run check` fails if the emitted TypeScript does not compile, which is the risk branded types
and `unknown` mappings actually carry.

**Done:** `cargo test --workspace` green with the bindings committed; `npm --prefix web run check`
green over the generated tree; a deliberate variant addition to `SurfaceEvent` in a scratch commit
fails `cargo test --workspace` **first** and `npm run check` **second** — verify this by hand once
and record the observation in the task's completion note, because it is Constraint 16's honest
limit made concrete. **gui.md §8 item 4 is complete at the end of this task.**

---

# Part II — the client (gui.md §8 item 5)

## Task 5: `wire/` — the codec, and the exhaustiveness kit

**Rulings:** spec §3.3 (all four mechanisms), §3.4 rule 3 (decoding is validating; a bad frame is
a typed value). server-crate.md §5.1's client guidance.

**Files created:** `web/src/wire/codec.ts`, `web/src/wire/assertNever.ts`,
`web/src/wire/census.ts`, `web/src/wire/codec.test.ts`, `web/src/wire/census.test.ts`.
**Files edited:** `web/eslint.config.js` (`@typescript-eslint/switch-exhaustiveness-check` →
`error`; `no-restricted-syntax` banning `dangerouslySetInnerHTML`).

Generated types are erased at runtime; they check nothing. The codec performs the check
server-crate.md §5.1's client guidance names — **branch on the presence of a `"method"` key
before decoding** — and returns a **tagged result, never a throw and never a cast**. A line that
does not decode becomes `BadFrame`, rendered as an error banner and **never dropped**, exactly as
`AppEvent::BadFrame` is in the TUI (tui-crate.md §3). **Lenient decoding is forbidden**: an
unknown `type` discriminant is a `BadFrame`, not an ignored frame, because the whole point of the
version gate is that a shape we do not know means a peer we should not be talking to
(Constraint 6).

`census.ts` is the shared helper Constraint 16(d) uses: given a table and a `kinds.ts` array, it
asserts `Object.keys(table).sort()` equals the array sorted. Every later task that adds a total
record adds one line to a census test.

**Tests first:** (1) a well-formed `stream/event` notification decodes to a tagged `Notification`;
(2) a well-formed response decodes to a tagged `Reply`; (3) a frame with **both** `method` and
`result` is a `BadFrame`, not a coin flip; (4) an unknown `type` discriminant inside a decoded
`SurfaceEvent` is a `BadFrame` naming the discriminant; (5) invalid JSON is a `BadFrame` carrying
the raw line; (6) the codec **never throws** — a property test over a corpus of mutated frames
asserts every input returns a tagged value; (7) `assertNever` typechecks only when the union is
exhausted (a `// @ts-expect-error` fixture proves the negative); (8) census over `SURFACE_KINDS`
and `JOURNAL_KINDS` passes against a fixture table and fails against one with a key removed and
against one with a key added.

**Done:** `npm --prefix web run check` green; `grep -rn "as any\|: any" web/src/wire/` finds
nothing; the ESLint config has `switch-exhaustiveness-check` at `error` and one fixture file
proves a forgotten `assertNever` is caught by lint rather than by nothing.

## Task 6: `runtime/` — the connection core, the handshake, the version gate, the slot

**Rulings:** spec §4.1 (one socket, one runtime), §4.2 (handshake and the version gate),
§4.3 (the slot and the control bypass). gateway-crate.md §5.3, §5.6 (the secret's delivery).

**Files created:** `web/src/runtime/connection.ts`, `web/src/runtime/slot.ts`,
`web/src/runtime/secret.ts`, and their `*.test.ts` siblings.

One WebSocket per tab, owned by a single `ConnectionRuntime`; components subscribe, and nothing
else constructs it or retries (Constraint 17). Its internal shape is the direct port of
`crates/tui/src/client.rs`, **and the names are kept so the two implementations can be read
against each other**: `Connected` (`crates/tui/src/client.rs:96-106`),
`Routed = Notification | Reply | Stray` (`client.rs:111-135`), `send` (`client.rs:182-193`, which
refuses with a typed error and **writes nothing and mints no id** when the slot is occupied),
`sendControl` (`client.rs:215-219`, **never refused**), the shared write half
(`client.rs:225-244`), and `route` (`client.rs:264-298`).

**The handshake.** `initialize { protocol_version: PROTOCOL_VERSION, client:
"hephaestus-web/<build-id>" }` is the first and only frame on the wire until its answer arrives
(server-crate.md §5.2; tui-crate.md §3.2). The reply seeds `Connected { capabilities,
protocol_version, server_version, schema_version }` — **all four**, because the status surface
must report the *server's* numbers, not this build's constants. Returning only `Capabilities` was
a plan-time gap on the TUI, found by its own experiment measurement and fixed there — the struct
now carries all four (`crates/tui/src/client.rs:96-106`) and `handshake`
(`crates/tui/src/client.rs:310-353`) returns it, with **every non-`Initialized` outcome a typed
error and never a panic** (`client.rs:332-352`). The experiments README's TUI row records this as
the one gap that suite found. It is not re-made here.

**The version gate.** Three typed, terminal states — `VersionMismatch { found, expected }`,
`Rejected { error }`, `Malformed { detail }` — each rendering a full-surface honest notice naming
both numbers and the remedy. No session, no subscription, **and no retry** (Constraint 6). A
version mismatch is *blocked* in t3code's exact sense
(`../t3code/packages/client-runtime/src/connection/model.ts:70-75`), and blocked conditions park
until an external wakeup rather than burning attempts.

**The secret.** `location.hash`'s `#k=<64 hex>` is read once, kept in memory for the lifetime of
the page, and the hash is cleared with `history.replaceState` **before the first render**. It
rides the upgrade as the second requested subprotocol, `hephaestus.auth.<64 hex>`, alongside
`hephaestus.v1` (gateway-crate.md §5.3). **It is never written to `localStorage` or
`sessionStorage`, never sent in a query string, and never logged** (spec §2.3;
[Amendment 1](#amendment-1--the-secret-lives-in-memory-only-sessionstorage-is-struck)). A page
loaded with no usable `#k=` renders gateway-crate.md §5.6's "run `hephaestus gui`" screen — the
assets are unauthenticated, so it *can* render something.

**Tests first**, against a fake socket, no DOM: (1) nothing is written before `initialize`, and
`initialize` carries the `PROTOCOL_VERSION` from `kinds.ts`, not a literal; (2) a reply reporting
a different `protocol_version` yields `VersionMismatch` with both numbers, **schedules nothing**,
and closes the socket exactly once; (3) an error reply yields `Rejected` carrying the `RpcError`;
(4) a structurally valid but unexpected reply yields `Malformed`, never a throw; (5) `Connected`
carries all four facts, asserted by set-equality against the canned reply rather than by
spot-check (tui-crate-plan.md Task 14's discipline); (6) **the deadlock test** — with
`turn/submit` occupying the slot, an `approval/respond` reaches the socket, and a `session/list`
does not. *A test that only checked "the app does not crash" would pass against the deadlocking
implementation* (spec §4.3); (7) a control reply is routed before any slot-freed bookkeeping runs,
proven by asserting no queued send is emitted on a control reply; (8) a response with an unknown
id is `Stray` and produces a banner naming the id **with both registers untouched**, not a throw
(`an_unknown_id_is_still_a_stray_with_both_registers_untouched`,
`crates/tui/src/client.rs:566`); (9) a failed write burns no id — the next send reuses the same
number (`ids_mint_sequentially_and_a_refused_send_burns_no_id`, `client.rs:699`); (10) the secret is
stripped from `location.hash` before any render callback fires, and appears in no storage API
(assert by stubbing `localStorage`/`sessionStorage` and requiring zero writes).

**Done:** `npm --prefix web run check` green; `grep -rn "new WebSocket" web/src/` finds it only
under `runtime/`; `grep -rn "sessionStorage\|localStorage" web/src/` finds nothing outside the
test that proves their absence.

## Task 7: the store, the coalescing rule, and the app shell

**Rulings:** spec §5.1 (where state lives; the render-throughput ruling), §8.4 (the three
disconnect sentences), §10.3 mechanism 3 (the `data-*` contract).

**Files created:** `web/src/runtime/store.ts`, `web/src/runtime/reducer.ts`,
`web/src/runtime/effects.ts`, `web/src/ui/App.tsx`, `web/src/ui/ConnectionBanner.tsx`,
`web/src/ui/useStore.ts`, and their `*.test.ts` siblings. **Files edited:**
`web/src/main.tsx`.

Session state is a plain reducer — `update(state, AppEvent) → [state, Effect[]]` — living in
`runtime/`, framework-agnostic, with `useSyncExternalStore` as the only React binding
(Constraint 20). Effects are returned **as data**; the runtime's `perform` is the one place an
effect meets IO. Redux Toolkit, Zustand, TanStack Query and bare Context were each considered and
rejected in spec §5.1; the narrowest rejection is Zustand's, and its reason is this plan's:
`set()` is callable from anywhere, which is exactly what Constraint 14's layer map exists to
prevent.

> **The coalescing ruling, and the distinction that is the whole rule: the reducer applies every
> event immediately; the React *notification* is coalesced to one per animation frame. State is
> never coalesced — only the subscriber wake-up is** (spec §5.1). Dropping a notification is a
> repaint you did not need; dropping an event is a hole in the log's projection, and §4.6's
> idempotence claim would be false. A `StreamDelta` arrives per token
> (`crates/events/src/journal.rs:92-101`), flushed at append-commit time (server-crate.md §6.4.2),
> and gui.md §5.6 records t3code's finding that "too much data over websockets is the #1
> performance regression."

The shell renders three things and nothing else yet: the connection banner, a `data-*` root, and
an empty transcript region. The banner's three sentences are already ruled and must be distinct
(spec §8.4): `reconnecting in Ns` with a Retry-now button, `offline — waiting for the network`
with **no countdown because no timer is running**, and `cannot connect: <typed reason>` with the
remedy and a Retry button.

**The `data-*` contract is declared here, once, and every later task extends it rather than
inventing attributes:** `data-conn` (the supervisor state plus the attempt count),
`data-attempts`, `data-turn`, `data-echo`, `data-approval`, `data-seq-high`. These are the
Playwright suite's only structural hooks (Constraint 23 mechanism 3) and they are the same hooks
accessibility needs.

**Tests first:** (1) the reducer is pure — the same `(state, event)` twice yields deeply equal
results and identical effect lists; (2) one hundred synthetic `StreamDelta`s applied in one frame
produce one hundred state applications and **exactly one** subscriber notification, asserted with
a stubbed `requestAnimationFrame`; (3) no event is ever dropped — the applied count equals the
delivered count; (4) each of the three banner states renders its own sentence and the offline one
renders no countdown; (5) `useSyncExternalStore`'s `getSnapshot` is referentially stable across a
no-op notification, so React does not loop.

**Done:** `npm --prefix web run check` green; `grep -rn "from \"react\"" web/src/projection/
web/src/runtime/` finds nothing; the built bundle loads in a browser and shows a connection
banner.

## Task 8: the Playwright harness and first light — **the milestone**

**Rulings:** spec §10.2 (what the harness starts and tears down), §10.3 (determinism without
sleeps). gui.md §4.7. Constraints 23 and 24 are this task's specification and are not restated.

**Files created:** `web/playwright.config.ts`, `web/tests/global-setup.ts`,
`web/tests/harness.ts`, `web/tests/e2e/first-light.spec.ts`, `web/tests/plans/echo.json`.
**Files edited:** `web/package.json` (`e2e` script), `scripts/check_boundaries.py`
(`WEB_EXTERNAL` gains `@playwright/test`), `web/eslint.config.js` (ban `waitForTimeout` and bare
`setTimeout` under `web/tests/`).

**This is the task after which a client is debuggable.** tui-crate-plan.md reached its layer-2
suite at Task 9 of 10 and the plan's own lesson is that a client is only debuggable once it
connects; this plan pays that lesson forward by getting here at Task 8 of 19, before the
projection, the sanitizer, the approvals, or the sidebar exist. Every task from here on adds
flows to a live suite instead of accumulating untested surface.

The harness (`harness.ts`) exports one fixture that: mints the temp database path, spawns
`scripted_daemon`, parses the listening line, navigates to
`http://127.0.0.1:PORT/#k=<secret>`, and on teardown signals-then-kills the daemon and removes
the database and its siblings with failures ignored. It also exposes `restartDaemon()` — kill and
respawn **on the recorded port**, for Task 16's transport-loss flow. If that re-bind fails under
`TIME_WAIT`, that is a finding for `gateway` (`SO_REUSEADDR`), **not** a reason to add a sleep;
report it.

**Tests first — the first three flows:**

1. **First light.** The page loads, the socket opens, `initialize` completes, and
   `data-conn` reads `live`. No console errors. This is the whole milestone: two toolchains, one
   artifact, one wire.
2. **The bad-secret refusal.** Loaded with no `#k=` at all, the page renders
   gateway-crate.md §5.6's "run `hephaestus gui`" screen and **opens no socket**; loaded with a
   wrong secret, `data-conn` reads a blocked state with the typed reason, and `data-attempts`
   stays at zero (Constraint 6 — a blocked condition consumes no attempt).
3. **Teardown is real.** After the fixture tears down, the temp database file and its `-wal`/
   `-shm` siblings are gone and the daemon process is not running. Asserted so a leaked daemon
   fails a test rather than slowly filling the machine.

**Done:** `npm --prefix web run e2e` green from a clean tree via `globalSetup` alone (no manual
build step); the whole Constraint 25 gate green; `grep -rn "waitForTimeout" web/tests/` finds
nothing and the lint rule proves it stays that way.

## Task 9: the reconnect supervisor — R1 through R8

**Rulings:** spec §4.4 (the eight rules, each with its provenance), §4.2 (the non-fatal
build-stamp banner), §8.4 (the three sentences, now driven by real states). gui.md §9 Q3 leaves
this unowned; **the spec owns it and this task builds it.**

**Files created:** `web/src/runtime/supervisor.ts`, `web/src/runtime/wakeups.ts`,
`web/src/runtime/supervisor.test.ts`. **Files edited:** `web/src/runtime/connection.ts`,
`web/src/ui/ConnectionBanner.tsx`, `web/tests/e2e/connection.spec.ts` (new).

States: `connecting → handshaking → live → backoff → connecting …`, plus `offline` and `blocked`.
The UI's vocabulary is derived from these and is deliberately smaller (spec §8.3, §8.4). Every one
of the eight rules is implemented with its provenance comment (Constraint 8), and the rules are
**not** paraphrased in code comments — they cite spec §4.4's row number and its source:

| # | Rule | Non-negotiable detail |
|---|---|---|
| R1 | Transient failures retry forever | No attempt ceiling. A ceiling means a tab that was asleep is permanently dead with no indication |
| R2 | Ladder `3s, 4s, 8s, 16s, then 16s forever`, **with full jitter** | The ladder is t3code's (`supervisor.ts:32`, clamped at `:104-106`); **the jitter is ours and t3code does not have it** — its ladder is deterministic, which is fine for one client per environment and wrong for a browser where N tabs woken by one `online` event reconnect in lockstep |
| R3 | 30 s live resets the ladder | `supervisor.ts:36`; without it a flapping link degrades to the cap permanently |
| R4 | Blocked failures do not retry and consume no attempt | Version mismatch, auth rejection, `Host`/`Origin` refusal. `retryAt: null`, wait on a signal |
| R5 | Offline is not an attempt | `navigator.onLine === false` releases the socket, shows the offline state, **schedules no timer**, does not increment the failure count |
| R6 | External wakeups: `online`, `visibilitychange → visible`, explicit user Retry | Any wakes a parked supervisor immediately; the first two also short-circuit an outstanding backoff timer |
| R7 | **A healthy transport is never torn down for a domain failure** | An `RpcError` is an *answer*. `-32001`, `-32005`, `-32009` and every other typed error render in the transcript and leave the socket alone. This is the rule that keeps a missing provider from looking like a network outage |
| R8 | Only an application-active wakeup resets the ladder | A network-level `online` merely triggers an immediate attempt; a link that flaps must not be able to reset its own backoff |

**Deliberately not built:** an application-level heartbeat. A WebSocket can be dead with no
`close` event and browser JavaScript cannot see protocol-level pings; the honest options are a
server-sent heartbeat — *a protocol addition, and gui.md §7's list is a pre-registered prediction,
so it would be a recorded gap* — or nothing. v1 chooses nothing, plus **a 30 s deadline on
ordinary requests only**; a `turn/submit` has no deadline, because a turn is unbounded. A deadline
expiring is a notice and **does not tear down the socket** (R7). Task 19 records this as open
question Q3.

Also here, because it is the same surface: the non-fatal build-stamp check. ~~If `initialize`
succeeds but the daemon's `server_version` differs from the `build-id` compiled into this bundle,~~
**As built — and this is one of the two items Task 19 surfaces to the maintainer — if a
RECONNECT reports a different `server_version` than this tab's FIRST successful handshake
observed,**
show a persistent "a newer version of this app is available — reload" banner and **keep working**
(spec §4.2). *The pinned text's literal comparison is not implementable as written:
`server_version` is `CARGO_PKG_VERSION`'s semver and `VITE_BUILD_ID` is a git rev plus a content
digest — unrelated value spaces that differ on every connection, which would make the banner
permanently and uselessly true. Task 9 shipped the comparison that carries the intended meaning
and flagged it as an interpretation, not a ruling.* A tab outlives a daemon restart, and a tab running last week's JavaScript against
today's daemon is the shape of claude-code's stale-state family.

**Open question Q5, ruled here provisionally and surfaced in Task 19.** Spec §13 Q5 records that a
`schema_version` change across a reconnect has no ruling and names the candidate. **Implement the
candidate — treat a `schema_version` change across a reconnect as fatal-and-reload, the same
fail-closed stance as the protocol gate — and mark it in the code and in Task 19 as awaiting the
maintainer's confirmation in web-client.md §4.2.** Implementing nothing would leave a tab holding
a rendered projection of a vocabulary the server no longer speaks, which is worse than a
provisional ruling.

**Tests first**, layer 1, with an injected clock and injected `navigator.onLine`/visibility, so
**no test waits**: (1) the ladder is exactly `3000, 4000, 8000, 16000, 16000, 16000` before
jitter; (2) jitter is `random() * delay` and, with `random` stubbed to `0` and `1`, produces `0`
and the full delay — proving it is full jitter and not a fixed fudge; (3) thirty seconds live
resets the ladder to its first step; (4) a blocked failure schedules no timer and leaves the
attempt count unchanged; (5) offline releases the socket, schedules no timer, and leaves the
attempt count unchanged; (6) each of the three wakeups reconnects a parked supervisor, and only
the application-active one resets the ladder; (7) an `RpcError` of each typed class leaves the
socket state `live`; (8) a request deadline expiring produces a notice and leaves the socket
`live`; (9) `turn/submit` has no deadline — a two-minute turn is never cancelled.

**Playwright flows added** (`connection.spec.ts`), both using Constraint 23's mechanism 4:
- **Flow 9 — offline.** `context.setOffline(true)`: `data-conn` reads offline, `data-attempts`
  **does not advance**, and `context.setOffline(false)` reconnects immediately without waiting out
  a timer.
- **Flow 10 — version mismatch.** A daemon started with `--protocol-version 999`: one typed,
  terminal notice naming both numbers, and **`data-attempts` never advances**. The absence of a
  retry loop is the assertion; the notice is the easy half.

**Done:** the whole Constraint 25 gate green; every constant in `web/src/constants.ts` carries a
`PROVENANCE:` comment and a test reads that file's own source and fails if a `const` lacks one
(`crates/core/src/config.rs:115-158`'s discipline, in the other language).

## Task 10: entry — the workspace root, the roster, and the first session

**Rulings:** spec §6.1 (chat-first, no gate screen) **as amended** by gui.md §7.6 and
[Amendment 3](#amendment-3--61s-interim-is-superseded-and-104s-eight-becomes-nine).
protocol-amendments-gui.md §4 (`models/list`, `ModelProfileView`). tui-crate.md §5.1.

**This task requires gui.md §8 item 3 and its first instruction is to verify it landed.**

> Read the current `crates/protocol/src/request.rs` and `response.rs`. Confirm that (a)
> `models/list` exists with a `Models` capability and `ModelProfileView { name, model_tag,
> dialect, base_url }` (protocol-amendments-gui.md §4.2), and (b) `Response::Initialized` carries
> `workspace: Option<String>` (gui.md §7.6; `protocol-amendments-gui-plan.md` Task 9). **If
> either is missing, stop and report.** Do not fall back to spec §6.1's interim (derive `cwd` and
> `model` from `session/list`; refuse when empty) — gui.md §7.6 superseded it the same day, on
> the grounds that it works for every run except the first one, *"which is the run that decides
> whether someone keeps using the thing."* If item 3 instead landed the workspace root as a
> `workspace/describe` **method** (the shape protocol-amendments-gui.md Q10 floated and its plan
> declined), the declared slot-bound method set is **ten and not nine**: record it in Task 18's
> constant and in the completion note; **do not silently widen it.**

**Files created:** `web/src/runtime/entry.ts`, `web/src/ui/EmptyState.tsx`, and their tests.
**Files edited:** `web/src/runtime/reducer.ts`, `web/src/ui/App.tsx`,
`web/tests/e2e/entry.spec.ts` (new).

> **Ruling: the app loads into a conversation. There is no gate screen, no cwd prompt, and no
> model prompt** (spec §6.1). tui-crate.md §5.1 built the picker-as-front-door and rejected it on
> first real use: it *"front-loads two questions the process already answers."* Every studied
> harness opens into a conversation; none of the ten ships a picker as the front door. The web
> client does not repeat the experiment.

The startup sequence, each request sequential on the slot (Constraint 7):
`initialize` → `models/list` → `session/list` → **either** `session/resume` on the most recently
updated non-closed session for this daemon (the `--continue` default, tui-crate.md §5.1) **or**
`session/create { cwd: <workspace root>, model: <roster[0].name> }` → `stream/subscribe
{ from_seq: 0 }`.

Three honest-empty states, none of which fabricates anything (Constraint 10):
- **`workspace` is `None`.** The field is `Option<String>` because `Server::new` leaves it unset,
  so a client can meet a daemon that does not know its own project directory. No cwd to create
  with ⇒ **no session is created**, and the screen says exactly that and names
  `hephaestus serve --db …` as the fix. **No `"."`, no guess, no basename of anything.** The
  client would otherwise be asserting a fact about a filesystem it cannot see, and
  `session/create` records that string in `SessionStarted { cwd, … }`
  (`crates/events/src/journal.rs:22-32`) — a lie in the log, permanently.
- **`Models` unserved, or the roster is empty.** No model to create with ⇒ no session is created,
  and the no-provider notice (spec §8.1) is what the screen says, with the three ways in — run
  Ollama, set `ANTHROPIC_API_KEY`/`OPENAI_API_KEY`, write `hephaestus.toml`
  (provider-wiring.md §3.9; tui-crate-plan.md Task 22). **Never a model string called `"none"`
  sent to a server that will reject it.**
- **`TurnExecution` unserved.** No composer at all, replaced by the honest notice (Constraint 3).

**Tests first**, layer 1: (1) the startup effect sequence is exactly
`initialize → models/list → session/list → create → subscribe` — no prompt, no picker state, no
pipelining; (2) with a non-closed session present, the sequence substitutes `resume` for `create`
and a closed session is never the target; (3) the created session's `model` is
`roster[0].name` — the **first entry is the default** and there is deliberately no `default` flag
to read (protocol-amendments-gui.md §4.2); (4) an empty roster creates nothing and renders the
no-provider notice; (5) `Models` unserved produces **no `models/list` request at all**
(Constraint 2's outbound half); (6) the `cwd` sent is byte-identical to the workspace root the
server reported — the client never canonicalises, trims, or guesses it; (7) `workspace: null`
creates nothing and renders its own notice, distinct from the empty-roster one, because two
different missing facts must not share a sentence (Constraint 10).

**Playwright flow 1 — cold load:** a conversation, the composer focused, **no gate screen**, and
`data-seq-high` reaching the `Preamble`'s seq. The client appended no `Preamble` of its own —
assert by counting `preamble` surface events in the transcript: exactly one.

**Done:** the whole gate green; `hephaestus gui` against a fresh daemon reaches a usable composer
with zero keystrokes of ceremony.

## Task 11: the chat projection

**Rulings:** spec §5.2 (the `ChatItem` model, member for member), §5.3 (the three in-place
mutations), §5.4 (what the projection hides and how the hiding is enforced), §11.2 (ANSI as data).
tui-crate.md §5.6.

**Files created:** `web/src/projection/chat.ts`, `web/src/projection/tools.ts`,
`web/src/projection/ansi.ts`, `web/src/ui/Transcript.tsx`, `web/src/ui/ToolCard.tsx`, and their
tests. **Files edited:** `scripts/check_boundaries.py` (`WEB_EXTERNAL` gains `anser`),
`web/tests/e2e/chat.spec.ts` (new).

The TypeScript port of `crates/tui/src/chat.rs:100-178`, member for member: `user`, `origin_note`,
`assistant`, `streaming`, `tool`, `session_start`, `compacted`, `turn_note`, `notice`, `warning`,
`error`. `ToolCardState` is `running | ok { preview } | failed { message } | skipped { reason,
message }` (`crates/tui/src/chat.rs:40-62`); `EchoState` is `confirmed | pending | failed`
(`crates/tui/src/chat.rs:85-95`). Two deliberate divergences, both stated in spec §5.2 rather than
drifted into: `ChatItem::Repairs` becomes **one `notice`** (the repair events themselves also
arrive on the subscription and render through the ordinary projection; rendering both would double
them), and `ChatItem::Context`/`RawEvent` are **not ported at all** — they are Task 17 rows, not
omissions.

**The three in-place mutations** (spec §5.3). The log is never mutated; the view has exactly
three, and each is a **reverse scan over the item array** rather than an index map — small,
correct under removal, and matching the Rust so the two can be diffed by eye:

- **(a) Tool cards resolve by `ToolCallId`.** Find the newest *still-running* card with that id and
  set its state from the `ToolOutcome` (`crates/tui/src/chat.rs:494-524`, a reverse
  `iter_mut().rev().find_map`). A result for a call that was never declared becomes a `notice`
  (`chat.rs:503-509`), **not a dropped frame**. Summaries follow `args_summary`
  (`crates/tui/src/chat.rs:567-585`): `bash` → its `command`, `read`/`write`/`edit` → their `path`,
  anything else → compact JSON — and `"{}"`/`"null"` collapse to the empty string
  (`chat.rs:577-579`). All truncated by `truncate_summary` (`chat.rs:553-560`): newlines become
  `" ⏎ "`, then `SUMMARY_MAX_CHARS = 60` characters (`chat.rs:32`) plus an ellipsis when longer, so
  **the maximum rendered length is 61** — pinned by `args_summary_table` at `chat.rs:1124`. `ok`
  previews are the first `PREVIEW_LINES = 3` lines (`chat.rs:27`) plus a `… (+N more lines)`
  marker, with `read` digested to a bare line count (`chat.rs:590-605`). **Truncation is legal
  here and illegal in an approval (Task 13)** — a card is a glance, an approval is a decision.
- **(b) `StreamDelta` accumulates into the step's `streaming` item.** `Delta::Text` and
  `Delta::Thinking` append (`crates/tui/src/chat.rs:409-413`, via `append_delta` at `:457-473`);
  **`Delta::ToolArgs` is ignored**, because the card appears when the `AssistantMessage` declares
  the call. A `RequestStarted` with no delta yet pre-creates the item empty (a "thinking…"
  shimmer, `chat.rs:416-424`). **`RequestFailed` removes the item whole** (`chat.rs:425-435` via
  `remove_streaming` at `:479-488`) — a retry re-streams from the beginning, so keeping the
  partial would double the text — and leaves a `warning` behind.
- **(c) Local echo reconciles against the server-confirmed event.** A submit appends a `user` item
  in `pending` immediately, **before any frame leaves** (`push_pending_echo`,
  `crates/tui/src/chat.rs:233-239`). The arriving `UserMessage { origin: Human | Steer }` consumes
  the **oldest pending echo whose text matches**, replacing it in place as `confirmed`; no match
  appends normally (`confirm_or_push_user`, `chat.rs:299-316`, reached from the projection at
  `chat.rs:343`). Three failure paths, all honest: the in-flight submit's reply was an error →
  fail the oldest (`fail_oldest_pending_echo`, `chat.rs:251-258`); a refused `turn/steer` → fail
  the pending echo *matching that text*, because a steer's echo is never the oldest
  (`fail_pending_echo_matching`, `chat.rs:267-281`); the transport died → fail them all
  (`fail_all_pending_echoes`, `chat.rs:287-293`).

  > **The one porting hazard worth naming, because a careless port reproduces the bug and a
  > careless *improvement* loses the semantics.** `ChatLog.pending_echoes` is a `Vec<usize>` of
  > **positions** into `items` (`crates/tui/src/chat.rs:194`), which is why `remove_streaming` has
  > to decrement every index past the removal (`chat.rs:479-488`). A TypeScript port keyed on
  > stable item identity avoids that entire class of bug and **should** — but it must still
  > reproduce the two semantics the indices were carrying: `confirm_or_push_user`'s
  > **oldest-matching-text-wins**, and `fail_pending_echo_matching`'s **by-text** targeting, which
  > exists precisely because a steer's echo is never the oldest.

  **Named so nobody "fixes" it later:** with multiple clients attached, a byte-identical message
  from another client may confirm our pending echo, and ours will append separately. Both messages
  exist, both render as "you", and the order is the log's — so the only thing lost is which pixel
  was originally ours, which is not observable. Matching by text is still right; a client-side
  correlation id on `UserMessage` would be a protocol change to fix a non-problem (spec §5.3).

**The hiding is enforced by a total record whose keys equal `JOURNAL_KINDS` exactly** —
~~twenty-eight keys, twenty-two of them explicitly `hidden`~~ **twenty-nine as built, twenty-two
`hidden` and seven shown: the six this plan listed plus `RecoveryApplied`, which renders**
(Constraint 16(a); spec §5.4). Writing `hidden` for a new variant is a deliberate act
that shows up in a diff; **the Rust has a `_ => {}` arm here** (`crates/tui/src/chat.rs:440`) and
the TypeScript deliberately does not — this is the one place the port is *stricter* than its
source, and it is Constraint 16's whole purpose. The six exceptions, at
`crates/tui/src/chat.rs:384-435`: `TurnEnded` when the reason is not `Completed` (`:384-389`);
the error family — `ErrorOccurred` (`:390-392`), `RetryScheduled` (`:393-402`), `RequestFailed`
(`:425-435`) — as warnings; `StreamDelta` (`:409-413`) and `RequestStarted` (`:416-424`) as (b)'s
streaming content. `Metric { Tokens }` is consumed by the status surface **before** the projection
sees it, exactly as `App::project_event` does (`crates/tui/src/app.rs:988-1006`).

**`Shadow` is rendered as a one-line notice — never a silent disappearance.** `Shadow` is how
anything leaves the model's view (CLAUDE.md), so a client that quietly removed the shadowed
content would be showing a *projection* while claiming to show a log. Both `ShadowOp::Replace` and
`ShadowOp::Supersede` append a `compacted` notice naming the cause, and **the shadowed item stays
exactly where it was.**

ANSI (`ansi.ts`): `anser` in **JSON** mode, rendered as React elements carrying class names; its
HTML mode is banned by Constraint 22's lint. `\r`-separated segments within a line collapse to the
last segment — what a terminal would have shown — and other cursor-control sequences are stripped
and **counted**, with one appended line when any were: "this output used terminal cursor control;
the rendering is approximate" (spec §11.2).

**Tests first**, layer 1 over canned frames decoded through the real codec: (1) a canned turn
burst yields user text, assistant text, and cards in declared order; (2) a `ToolResult` flips
exactly that card and no other, including when two cards share a name; (3) a `ToolResult` for an
undeclared call becomes a `notice` and is not dropped; (4) failed and synthetic results render
their message and reason; (5) `Delta::ToolArgs` changes nothing; (6) `RequestFailed` removes the
streaming item **whole** and leaves a warning; (7) echo reconciliation — oldest-matching, the
steer's text-matching path, and fail-all-on-disconnect, each asserted separately; (8) the census:
the `JournalEvent` table's keys equal `JOURNAL_KINDS` exactly, and twenty-two entries are
`hidden` (of twenty-nine — seven shown, `RecoveryApplied` among them); (9) a `Shadow` over an already-rendered node leaves that node in place and adds one
notice; (10) `\r` collapse and the cursor-control counter; (11) **replay equivalence** — a step's
deltas plus its `AssistantMessage` reach the same final state as the `AssistantMessage` alone, the
direct port of `replay_of_deltas_plus_message_equals_message_only_in_final_state`
(`crates/tui/src/chat.rs:1278`), which is the invariant that makes Task 16's reconnect assertion
possible at all.

**Playwright flow 2 — submit → stream → tool card:** the echo appears **before any frame leaves**;
~~text grows across multiple frames (assert two distinct intermediate lengths, not a sleep)~~; the
card flips `running → ✓` on its `ToolResult`.

> **Substituted, and the substitution is recorded rather than the assertion quietly dropped.** The
> two-intermediate-lengths assertion is not observable here: a same-host scripted turn flushes its
> deltas in one burst, and spec §5.1's coalescing then paints them once — so the browser
> legitimately sees a single paint, and asserting otherwise would be a test of the scheduler, not
> of the client. The e2e asserts the outcome (echo before any frame leaves, accumulated text, card
> flip), and **accumulation across frames is pinned at layer 1** by the replay-equivalence tests,
> where frames are delivered one at a time by construction.

**Done:** the gate green; `grep -rn "default:" web/src/projection/chat.ts` finds no arm on a closed
set; the transcript renders no `seq`, lane/slot, or `origin` text (tui-crate-plan.md Task 11's
"Done" criterion, ported).

## Task 12: the sanitizer, and the `Sanitized` brand

**Rulings:** spec §7.3 (S1–S7 and the branding ruling). gui.md §4.6.

**Files created:** `web/src/projection/sanitize.ts`, `web/src/projection/sanitize.test.ts`.
**Files edited:** `web/src/ui/ToolCard.tsx`, `web/src/ui/Transcript.tsx`.

A **pure function in `projection/`**, `sanitize(text, profile) → { text, flags }`, two profiles,
no HTML, no renderer. **Profile `strict`** — tool names, tool arguments, policy summaries,
tool-output previews, cwds, session ids, and every error message. **Profile `prose`** — assistant
and user message text. The seven rules are spec §7.3's table and are implemented with their
provenance comments; the two that are most easily got wrong:

- **S1 — bidi controls are escaped, not deleted.** U+202A–U+202E, U+2066–U+2069, U+061C, U+200E,
  U+200F each render as a visible marker naming the codepoint (`⟨U+202E⟩`) in a flagged style.
  *Deleting them would silently change the text a human is approving, which is its own lie* — the
  marker keeps the rendering both safe and faithful.
- **S5 — look-alikes are flagged, never rewritten.** In `strict`, any non-ASCII codepoint is
  highlighted and the panel shows one line: "this text contains characters that are not plain
  ASCII — check them before allowing." Rewriting `“` to `"` would change what is approved. A
  confusables table was considered and rejected as a data dependency with a maintenance burden for
  a marginal precision gain (spec §7.3).

S7 is the one that binds Task 13: **nothing in an approval is truncated by the sanitizer.** It
only escapes and flags; length is the renderer's problem and the renderer scrolls.

> **Ruling: the approval panel accepts only branded `Sanitized` strings.**
> `type Sanitized = string & { readonly __sanitized: unique symbol }`, produced by `sanitize`
> alone, so passing a raw server string into the panel is a **compile error, not a review catch**.

**Tests first — the attack table**, each asserting both the rendered output **and that the escaped
text still reassembles to the original verbatim** (the TUI's `wrap_never_drops_a_character`
property, `crates/tui/src/screens/approval.rs:615`, restated for escaping): (1) an RLO-reversed
`rm -rf`; (2) a command padded with tabs and a trailing comment; (3) a zero-width-joined `curl`;
(4) smart quotes around a shell argument; (5) a `\r` line rewind; (6) an emoji family in `prose`
survives intact — S3's ZWJ exception — and the same ZWJ in `strict` is escaped; (7) a legitimately
accented filename produces exactly one highlight and one warning line, not a wall; (8) a
`// @ts-expect-error` fixture proving a raw string cannot reach the approval panel's props.

**Done:** the gate green; `grep -rn "Sanitized" web/src/ui/` shows the approval panel's props typed
`Sanitized` and nothing casting into it.

## Task 13: approvals — the composer takeover

**Rulings:** spec §7.1 (takeover), §7.2 (what it shows, in order), §7.4 (gating binds both
directions), §7.5 (two clients, one approval). gui.md §4.5. server-crate.md §6.4.5a.
Constraint 2 is this task's spine.

**Files created:** `web/src/ui/ApprovalTakeover.tsx`, `web/src/runtime/approvals.ts`, and their
tests. **Files edited:** `web/src/runtime/reducer.ts`, `web/src/ui/Composer.tsx`,
`web/tests/e2e/approvals.spec.ts` (new), `web/tests/plans/date-approval.json`.

> **Ruling: a pending approval replaces the input bar. The composer is not disabled beside a
> dialog; it is *gone*, and the approval occupies its place until it is answered** (spec §7.1).
> gui.md §4.5 names the convergence — deepseek, t3code and openclaw landed on composer takeover
> independently — and the property in five words: *impossible to miss, impossible to type past*.

Consequences that must be **built**, not assumed:
- **No button is focused by default, and `Enter` is not bound to any decision.** Auto-focusing
  "Allow" so that an in-flight keystroke answers it would re-open the hole from the other side.
  Keys are the TUI's, exactly: `a` allow once, `A` allow always, `d`/`Esc` deny, **every other key
  a quiet no-op** (`crates/tui/src/screens/approval.rs:55-65`; the rendered legend is at
  `:192`, on a row the layout reserves at the bottom, `:187`, so it can never be the thing pushed
  off screen). Plus three buttons. **No timed "mis-click guard,"** because a magic delay would be
  a constant with no provenance (Constraint 8). *(Amended 2026-10-01: the buttons still have no
  guard, but the KEYS now wait for a quiet second, `KEY_ARM_DELAY_MS`, which has its provenance in
  Firefox's `security.dialog_enable_delay`; allow-always is `Shift+A`. `design/web-client.md` §7.1
  has the account.)*
- **`Esc` means deny while the takeover is up**, not "close the dialog." There is no dismissal
  that leaves the request unanswered.
- **The takeover owns the keyboard while it is open** — it is checked before the overlay, before
  the model picker, and before the composer (`crates/tui/src/screens/session.rs:86-94`), with
  only `Ctrl+C` intercepted above it (`session.rs:80-82`). Pinned by
  `the_modal_owns_the_keyboard_while_it_is_open` (`crates/tui/src/screens/approval.rs:765`).
- **`⌘/Ctrl+Enter` stays deliberately unbound** (spec §6.3) so the takeover cannot be answered by
  a submit chord.
- **A second `approval/request` queues; it never overwrites.** The TUI holds
  `approvals: Vec<PendingApproval>` front-first (`crates/tui/src/screens/session.rs:67`), titles
  the modal `+N queued`, and opens the next one after the first is answered
  (`a_second_request_queues_and_opens_after_the_first_is_answered`,
  `crates/tui/src/screens/approval.rs:722`). Port the queue, not just the singleton — with
  multi-client fan-out landed (item 2) a second prompt is more likely here than it was there.
- **The entry leaves the queue at the keypress, not on `ApprovalRecorded`**
  (`crates/tui/src/screens/approval.rs:73-85`), so a slow reply cannot leave a dead modal up.
- **The transcript stays scrollable behind it.** A human deciding whether to allow `bash …`
  frequently needs the two messages above it.

**What it shows, in order** (spec §7.2) — this repo's own scar: the TUI's first approval modal
read `tool call call_yo7r2z80`, then a policy reason, then a policy label, and never once named
the command about to run; the user's report was exactly right, *"I don't know what I am approving
for"* (tui-crate.md §10's second amendment).

1. **The tool name**, prominent — it is what tells a reader which argument matters.
2. **The arguments, in full.** Per-tool: `bash` → its whole `command`; `read`/`write`/`edit` →
   their `path`; anything else — **including a call whose expected argument is missing or not a
   string** — pretty-printed JSON (`argument_lines`, `crates/tui/src/screens/approval.rs:209-220`,
   whose closing comment is the rule: nothing truncates, overlong text wraps). **Wrapped,
   scrollable, never truncated and never ellipsised.** The CSS rules are part of the ruling:
   `white-space: pre-wrap`, `overflow-wrap: anywhere`, a scrolling container, and **no
   `max-height` without a visible scrollbar, no `text-overflow: ellipsis`, no
   `-webkit-line-clamp`.**
3. **The policy summary and label**, de-emphasised — the WHY, which does not answer "what would
   run".
4. **The call id**, dim — a correlation handle and nothing more.
5. **The three decisions**, in a row laid out so it can never be the thing pushed off screen (the
   TUI reserves a bottom row for the same reason).

**Both directions** (Constraint 2, spec §7.4). Outbound: no `approval/respond` is constructible
when `Approvals` is unserved. Inbound: an `approval/request` from a server that never advertised
`Approvals` is **refused with a banner and never queued** —
`crates/tui/src/app.rs:970-976` ported verbatim, with the same test. The same binding applies to
`approval/resolved` (protocol-amendments-gui.md §5.3): unadvertised ⇒ a banner, and **no dialog
state changes**.

**Two clients, one approval** (spec §7.5). The takeover closes on the first of: (a) our own
`ApprovalRecorded` reply; (b) an `ApprovalDecided` **journal event** naming the same `ToolCallId`
— `orchestrator::gate` appends it after consulting the approver and maps all five decisions,
including `TimedOut` and `Cancelled` (server-crate.md §6.4.5a), so every terminal outcome is on
the stream; or (c) the `approval/resolved` notification item 2 landed. Cases (b) and (c) render a
one-line notice saying the decision was made elsewhere and what it was. **Record which of (b) and
(c) fired first in practice** — spec Objection §12.3 offers the narrowing that (c) buys nothing
(b) does not, and Task 19 reports the observation rather than the guess.

**Tests first**, layer 1: (1) a pending approval removes the composer from the tree entirely, not
merely disables it; (2) no element has autofocus and `Enter` produces no decision; (3) `Esc`
sends `deny`, never a dismissal; (4) each of `a`/`A`/`d` sends the matching `ApprovalDecision` on
the **control** path while `turn/submit` still occupies the slot — the port of
`every_key_answers_on_the_control_path_without_touching_the_slot`
(`crates/tui/src/screens/approval.rs:645`); (5) an `approval/request` under `v1_without_loop`
capabilities produces a banner, **no takeover**, and no keystroke is harvested — port **both**
Constraint 2's tests, including the exhaustive key×modifier sweep (`crates/tui/src/app.rs:2157`),
because a sweep is what proves "no key on either path" rather than "not these three keys";
(6) an `approval/resolved` under the same capabilities changes no dialog state; (7) an
`ApprovalDecided` for the open call closes the takeover with the "decided elsewhere" notice;
(8) a second request queues behind the first and opens when it is answered
(`approval.rs:722`, ported); (9) a `bash` call whose `command` key is missing renders pretty
JSON, not an empty box (`a_malformed_bash_call_degrades_to_json_rather_than_to_nothing`,
`approval.rs:599`); (10) the arguments block carries none of the three forbidden CSS properties —
asserted against the computed style object, not by reading the source.

**Playwright flows:**
- **Flow 3 — allow.** The **whole** `bash` command is on screen, tail included, and reassembles
  verbatim ~~from the wrapped fragments~~ **from one un-wrapped `Sanitized` string** — *as built,
  there are no wrapped fragments: the client's `wrap()` pass was **deleted** (adversarial review,
  2026-08-29, findings F3/F4). Wrapping after sanitizing meant `wrap()`'s `/\s+/`-split-and-rejoin
  silently collapsed tabs, dropped indentation and rewrote U+00A0 to a plain space — rewriting the
  exact text a human is approving, and the exact character S5's warning tells them to check.
  `ARGUMENT_BLOCK_STYLE`'s `white-space: pre-wrap` + `overflow-wrap: anywhere` now do the only
  wrapping that happens, at render time, with zero rewriting; a single `Sanitized` field also
  removed the `as Sanitized[]` cast that used to punch through the brand.* The direct port of
  `the_modal_shows_the_whole_bash_command_wrapped_never_truncated`
  (`crates/tui/src/screens/approval.rs:495`, which reassembles
  `curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"` from the wrapped lines) and
  `a_very_long_command_still_ends_on_screen` (`:540`, a 450-character command whose tail marker
  must be visible). The tool then genuinely runs.
- **Flow 4 — deny.** The card resolves `⊘` with the synthetic reason, **not silence**.
- **Flow 5 — unadvertised `approval/request`** (echo-mode daemon): ~~a banner, **no takeover**, no
  keystroke harvested.~~ **Landed WEAKENED, deliberately.** No `--plan` daemon can advertise
  `v1_without_loop`, and there is no injection hook that would let a test push an
  `approval/request` a real server would never send — adding one would be a test hook faking the
  wire, which Constraint 23 mechanism 5 refuses in the transport case for the same reason. The
  e2e proves the observable half against an echo-mode daemon (no takeover, `data-approval` stays
  `none`, no Stop button, no control frame ever sent); **Constraint 2's actual inbound gate,
  including the exhaustive key×modifier sweep, is proven byte-for-byte at layer 1.**
- **Flow 12 — the sanitizer on the wire.** A scripted tool call carrying U+202E, tabs and
  zero-width characters renders escapes and the warning line.

Every one of these is held still by Constraint 23 mechanism 1: `ChannelApprover` blocks the turn
inside the gate, so between the `approval/request` and the answer *nothing can arrive*.

**Done:** the gate green; a long `bash` command's last character is reachable by scrolling and
present in the accessibility tree.

## Task 14: interrupt, steer, and the visible queue

**Rulings:** spec §6.3 (the composer and the keys), §8.2 (one turn at a time, said plainly),
§7.4 (`Steering`'s outbound gate). gui.md §3.6. server-crate.md §6.4.4, §6.4.5b, §6.4.5c.

**Files created:** `web/src/ui/StopButton.tsx`, `web/src/runtime/steering.ts`, and their tests.
**Files edited:** `web/src/ui/Composer.tsx`, `web/src/runtime/reducer.ts`,
`web/tests/e2e/steering.spec.ts` (new), `web/tests/plans/keep-polling.json`.

The composer is a multiline `textarea` — a genuine addition over the TUI's single-line editor, and
the reason several of the TUI's editing keys become Task 17 rows: a browser textarea owns editing,
and re-implementing readline over it fights the platform for no gain.

| Key | Behaviour |
|---|---|
| `Enter` | Send. Plain text is `turn/submit`; a leading `/` is a command (Task 15) |
| `Shift+Enter` | Newline — the browser-native expectation |
| `Esc` | Close the open overlay; else, if a turn is running **and `Steering` is served**, `turn/interrupt`; else clear the composer |
| `Cmd/Ctrl+K` | Focus the session switcher (Task 15) |
| `⌘/Ctrl+Enter` | **Deliberately unbound** (Task 13) |

The `Esc` order deliberately **inverts** the TUI's last two (`crates/tui/src/screens/session.rs:143-152`
is composer-first) because a browser has a visible Stop button and clearing text with `Esc` is not
a web idiom (spec §6.3). That inversion is a Task 17 row's reasoning, not a drift.

While a turn is running the composer stays live: typing is always allowed, and a submit becomes
either a `turn/steer` (when `Steering` is served) or a **visibly queued line**. The Rust
three-way branch is `App::submit_line` (`crates/tui/src/app.rs:738-784`) and it must be ported
branch for branch, in order: closed ⇒ notice and nothing sent (`:739-742`); running **and**
`Steering` served **and** a session exists ⇒ steer (`:748-753`); slot occupied ⇒ echo-then-queue
on the first, **refuse-and-echo-nothing** on the second (`:754-773`); otherwise submit
(`:780-783`).

> **Ruling: the queue is visible or it does not exist** (spec §8.2). A submit that cannot be sent
> because the slot is occupied is echoed into the transcript immediately as a `pending` user item
> (Task 11(c)), so the user can see their line sitting there. The composer's placeholder says the
> rule outright — "one turn at a time (v1)" — whenever a turn is running. A **second** queued
> submit is refused with a notice; **there is one queue slot and it is on screen.**

**The drain must not double the echo.** When the slot frees, the TUI calls `send_say` **directly**
and never `submit_line` (`crates/tui/src/app.rs:1096-1105`), precisely so the queued line is not
echoed a second time; and if `send_say` returns no effect it fails the oldest pending echo rather
than leaving it hanging (`:1099-1101`). Port that shape, not a re-entry into the submit path.

The cross-session case the TUI never had: another session's turn makes *this* session's submit sit
unanswered, because dispatch defers non-control frames until the running turn ends
(server-crate.md §6.4.4). The client cannot distinguish that from a slow turn — it only knows its
request is outstanding — **so it does not guess.** It shows the queued line, the elapsed time, and
the rule.

`Steering` unserved ⇒ no Stop button, no steer-on-submit, and `Esc` does not interrupt
(Constraint 2's outbound half).

**Tests first**, layer 1: (1) `Enter` while idle sends `turn/submit` and appends a pending echo
before any frame leaves; (2) `Enter` mid-turn with `Steering` served sends `turn/steer` on the
control path, off the slot; (3) the same with `Steering` unserved queues visibly and sends
nothing (`enter_while_running_still_queues_against_a_server_that_does_not_steer`,
`crates/tui/src/app.rs:2370`); (4) a second queued submit is refused with a notice and appends
**no** second echo, and the drain emits exactly one turn —
`queued_submit_echoes_once_and_refused_submit_echoes_nothing` (`crates/tui/src/app.rs:1961`) and
`submit_while_in_flight_queues_and_dispatches_when_the_slot_frees` (`app.rs:1833`), both ported,
the second of which also pins that **a slash command in the same state is refused and leaves the
queue untouched**; (5) `Esc` with a non-empty composer and no turn clears the composer; with a
turn running and `Steering` served it interrupts; with `Steering` unserved it does neither and
says so — the ported trio `esc_while_running_clears_the_composer_first_then_interrupts`
(`crates/tui/src/screens/session.rs:1348`),
`esc_clears_the_composer_and_refuses_to_interrupt_an_unserving_server` (`:1314`) and
`esc_while_idle_sends_nothing_even_with_steering_served` (`:1413`), **with the web's inverted
last-two order substituted deliberately** (spec §6.3); (6) a refused `turn/steer`
(`-32009 SteerRejected`) fails the pending echo **matching that text**, not the oldest
(`crates/tui/src/chat.rs:267-281`;
`steer_rejected_renders_both_drain_modes_and_fails_the_echo`, `crates/tui/src/app.rs:2384`);
(7) `TurnEndReason::Aborted` renders "you stopped it" and
`Interrupted` renders "the harness stopped between steps" — **the two must not share wording**
(spec §8.3), because `Interrupted` means process death.

**Playwright flows**, both driven by Constraint 23 mechanism 2 (`keep_polling`):
- **Flow 6 — interrupt.** `TurnEnded { Aborted }`, a turn note, composer live again.
- **Flow 7 — steer mid-turn.** **One** confirmed user item, no duplicate, and the steered text
  reaches the model context. `DrainMode::OneAtATime` must be set in the plan or the server refuses
  the steer (`crates/tui/tests/end_to_end.rs:1445-1447`).

**Done:** the gate green; `data-turn` and `data-echo` reflect every state the flows assert, and no
assertion in either spec file targets a CSS class.

## Task 15: the sidebar, the status surface, the commands, and the honest states

**Rulings:** spec §6.2 (the sidebar and the status vocabulary), §6.4 (which commands survive),
§8.1 (no provider), §8.3 (crash repair on resume). gui.md §4.4.

**Files created:** `web/src/ui/Sidebar.tsx`, `web/src/ui/StatusBar.tsx`,
`web/src/ui/StatusPopover.tsx`, `web/src/ui/ShortcutSheet.tsx`, `web/src/runtime/commands.ts`,
and their tests. **Files edited:** `web/src/ui/App.tsx`, `web/tests/e2e/sessions.spec.ts` (new).

> **Ruling: the client subscribes to exactly one session — the one on screen. Rows for other
> sessions render only what `SessionSummary` states** — relative `updated_at`, turn count from
> `last_turn`, the cwd basename, the short id, and `closed`. They carry **no live status badge,
> because the client has no data from which to make one honest** (spec §6.2). `stream/event` flows
> only for subscribed sessions (server-crate.md §6.2); a badge on an unsubscribed row would be
> either stale or invented.

The five-state vocabulary applies **in full to the active session**, rendered in the status bar
and on its own sidebar row: `working`, `needs approval`, `needs input`, `failed`, `ready`.
Resolution order is t3code's, and **the ordering is the design**:
approval → input → working → failed → ready
(`../t3code/apps/web/src/components/Sidebar.logic.ts:475-499`; their comment at `:486-487`, *"A
failed session outranks lingering background liveness"*). Colour is reserved for act-now /
in-motion / broken: amber approval, indigo input, sky working, red failed, **nothing for ready**.
t3code's sixth state, `monitoring`, is deliberately left out — nothing in this harness backgrounds
a session (spec §6.2's correction to gui.md §4.4).

Row content and ordering are the TUI overlay's, ported: sorted **stable by `closed` ascending then
`updated_at` descending** so open sessions lead newest-first and closed ones sit dimmed at the
bottom (`crates/tui/src/screens/overlay.rs:53-59`); the turn count is `last_turn + 1` and the id
is `SHORT_ID_CHARS = 8` characters, **never a full id and never a "model" column**
(`crates/tui/src/screens/overlay.rs:179-197`, `crates/tui/src/render.rs:1361`); relative times use
the four-bucket table `just now / Nm ago / Nh ago / Nd ago`, with a future timestamp reading
`just now` via a saturating subtraction (`overlay.rs:154-165`).

Sidebar actions: switch (`stream/unsubscribe` → `session/resume` → `stream/subscribe`, sequential
per Constraint 7 — `crates/tui/src/app.rs:558-579`), new, and close (`session/close`, which
**keeps the list open and refreshes it** rather than navigating away,
`crates/tui/src/screens/overlay.rs:117-134`). **No delete** — gui.md §8 item 8, after this client.
Switching a session resets turn, queue, transcript, chat, tokens and scroll — **but not the
composer draft** (`crates/tui/src/app.rs:541-553`, pinned by `set_session_preserves_the_composer_draft`
at `app.rs:2870`). Losing what someone typed because they clicked a row is the silent drop
Constraint 10 forbids, in a different costume.

Commands (spec §6.4): `/new` survives; `/sessions`, `/status` and `/help` **become UI** (the
always-visible sidebar, a status-bar popover, a shortcut sheet); `/model` **survives now that item
3 landed** and its selection runs Constraint 4's new-session chain with the notice
(spec §6.4's row says "dropped in v1" only because it was written against the pre-amendment order
— see [Amendment 3](#amendment-3--61s-interim-is-superseded-and-104s-eight-becomes-nine)); and
`/context`, `/log`, `/seq`, `/export`, `/wire`, `/quit` are **dropped**, each a Task 17 row.
`/export` is a **security ruling**, not a scope call: `log/export` takes a client-supplied
server-side path, safe today only because a local pipe is what puts a `Server` on the wire
(`crates/server/src/transport.rs:270-280`), and "fix it server-side then expose it" is the wrong
order. gateway-crate.md §9 deletes the method outright, which subsumes it.

Two honest states land here:
- **No provider** (spec §8.1) renders as **a friendly inline notice** — what happened, that the
  session and its event log remain real and valid, and the three ways in — **never an error
  wall**. The status surface reads `no provider` from the start, so the notice confirms what the
  screen already said rather than springing it. This is `Enforcement::Unenforced`'s instinct
  applied to a UI. Every *other* `RpcError` keeps its typed rendering with the recovery hint, and
  by the supervisor's rule R7 (Task 9) **none of this touches the socket**.

  > **The discrimination is not the numeric code, and this is a real finding to inherit rather
  > than rediscover.** tui-crate-plan.md Task 15 instructed *"if the error's code alone cannot
  > discriminate the no-provider case, raise it as a finding rather than blanket-matching the
  > code."* It could not: `-32005` is `ErrorData::Storage`'s whole family
  > (`crates/protocol/src/error.rs:46`), so `is_no_provider` matches the **data shape plus a
  > `detail` substring** — `Some(ErrorData::Storage { detail, .. })` where
  > `detail.contains("no provider")` (`crates/tui/src/app.rs:1390-1395`) — **and only on
  > `turn/submit`** (`app.rs:1054-1071`). A blanket match on the code would swallow every real
  > storage failure into a friendly notice, which is the opposite of honesty. The web client
  > inherits the narrow predicate and its test:
  > `no_provider_turn_rejection_renders_the_friendly_notice` (`crates/tui/src/app.rs:2530`) also
  > asserts that **a storage error on any other method still renders as a plain error**
  > (`app.rs:2569-2580`).
- **Crash repair on resume** (spec §8.3). `SessionResumed { summary, repaired }` renders **one
  notice** summarising the count and the kinds; the repair events themselves render through the
  ordinary projection (Task 11) — synthetic `ToolResult`s as `⊘` cards, `TurnEnded { Interrupted }`
  as a turn note. Rendering both the array and the events would double them.

**Tests first**, layer 1: (1) a sidebar row renders no live-status text for an unsubscribed
session — asserted by set-equality over the row's rendered fields against `SessionSummary`'s own
fields, not by substring; (2) the five-state resolution order, all ten orderings that matter,
including failed-outranks-working; (3) the switch chain emits exactly three requests in order,
nothing pipelined; (4) `/status` output covers the capability set and all three version facts by
**set-equality against `Connected`**, not spot-checks (tui-crate-plan.md Task 14's discipline);
(5) `/model <name>` for the active model is a no-op notice, not a new session; for a different
one it emits the three-request chain and the new transcript carries the "this is a new session"
notice (Constraint 4); (6) the no-provider notice names all three routes and the app returns to a
usable composer; (7) a storage-class error on any method other than `turn/submit`, **and one on
`turn/submit` whose detail does not say "no provider"**, both still take the generic rendering;
(8) a canned `SessionResumed` with three repairs renders **one** notice and the events render once
each, not twice; (9) token totals accumulate as `input += input + cache_read + cache_write` and
`output += output` (`crates/tui/src/app.rs:1002-1003`), stay absent rather than zero until the
first sample, and **never render in the transcript** —
`token_metrics_accumulate_and_do_not_render_in_chat` (`crates/tui/src/app.rs:2585`), ported;
(10) switching sessions preserves the composer draft.

**Playwright flow 11 — no provider:** ~~the friendly notice, the session still valid, and **the
socket still live** (`data-conn` stays `live` — supervisor rule R7's assertion, and the whole
reason that rule exists).~~ **UNBUILDABLE against this harness, and named rather than left as
blank coverage.** Nothing makes `scripted_daemon` fail its ingredients build, so the no-provider
`-32005` cannot be produced on the wire; the flow is proven at layer 1 only. A plan-defined
no-provider mode on the example is the fix and is candidate future work — as is a two-model
roster mode, without which a `/model` switch e2e is unbuildable for the same reason.

**Done:** the gate green; no capability name renders anywhere outside the status popover and the
Constraint 2 gating logic.

## Task 16: reconnect and rehydration, end to end

**Rulings:** spec §4.5 (what a reconnect does to client state), §4.6 (the cursor, and the union we
are not building). server-crate.md §6.2.

**Files edited:** `web/src/runtime/connection.ts`, `web/src/runtime/reducer.ts`,
`web/src/projection/chat.ts` (the watermark), `web/src/ui/ConnectionBanner.tsx`,
`web/tests/e2e/reconnect.spec.ts` (new), `web/tests/harness.ts` (`restartDaemon`).

A reconnect is a **new connection to a possibly-restarted process**. Nothing survives it
server-side: not the subscription, not the in-flight request, not the pending approval's
`ApprovalId` (minted per connection, server-crate.md §6.4.5a). **The client's job is to say so.**

> **Ruling: on transport loss the client fails everything that can no longer complete, keeps
> everything the user typed, and never queues a send across the gap** (spec §4.5).

1. The in-flight request resolves to a typed `Disconnected` outcome and is rendered — never left
   spinning and **never silently retried**, because a retried `turn/submit` after an unseen partial
   turn would double a turn.
2. **Every pending local echo is marked failed** — `ChatLog::fail_all_pending_echoes`
   (`crates/tui/src/chat.rs:287-293`) ported: *"leaving them pending would imply delivery."* A
   failed echo **stays on screen** with an honest marker and a Resend affordance; removing the
   user's own words is the silent drop Constraint 10 forbids.
3. **The composer's contents survive untouched** and the composer is disabled with a banner naming
   the state. A submit attempted while disconnected is refused visibly. **It is not queued for
   delivery on reconnect.** This is the one place the spec declines to follow claude-code, which
   fixed its lost-reply bugs by persisting and replaying — correct for a message to a long-lived
   remote agent, wrong for a local daemon whose state may have changed underneath the message.
4. **The pending approval panel closes** with a notice, because its `ApprovalId` is dead. The
   server's own fail-safe still resolves what it was waiting on (30-minute timeout → deny).
5. Reattachment is `initialize` → `session/resume { session }` → `stream/subscribe { session,
   from_seq: highestSeqSeen + 1 }`, **sequential, each on the slot.**

**Rehydration** (spec §4.6). First attach subscribes from `0`; every reattach from
`highestSeqSeen + 1`. **The projection additionally drops any event whose `seq` is not greater
than the high-water mark**, so a duplicate cannot reach the view even if a future server ever
emits one. This is belt-and-braces, not distrust — it is exactly what t3code relies on
(`../t3code/packages/client-runtime/src/state/threads.ts:342`) at one comparison per event, and it
is what makes the projection **idempotent under replay**, which is this task's headline assertion.

The replay/live boundary is **derived, not asked for**: `next_seq` from the
`session/create`/`session/resume` summary is a lower bound on the live threshold, so events below
it are replay. The derivation is *slightly conservative* — events another client appended in
between are treated as live — which is harmless for both consumers (autoscroll must not fight a
long replay; the turn spinner must not flicker on a replayed `TurnStarted`), since those events
are at the tail regardless. **Do not add a `synchronized` marker and do not add a `snapshot`
variant**: spec §4.6's table rejects both for v1, and the exact boundary is spec §13 Q2, deferred
until the conservative derivation is *observed* to be wrong. Task 19 reports the observation.

**Tests first**, layer 1: (1) transport loss fails the in-flight request as `Disconnected` and
emits no retry; (2) it fails **all** pending echoes and removes none; (3) the composer's text is
byte-identical across the loss; (4) a submit while disconnected is refused and **nothing is
queued** — asserted by driving a reconnect afterwards and observing zero sends; (5) the takeover
closes with its notice; (6) the reattach sequence is exactly resume → subscribe with
`from_seq = highestSeqSeen + 1`; (7) the watermark drops a duplicated event and the transcript is
unchanged; (8) applying the whole event log twice yields one transcript, item for item.

**Playwright flow 8 — reconnect mid-turn**, the suite's most load-bearing test: kill the daemon
mid-turn (a real process death, Constraint 23 mechanism 5); assert the banner, the composer text
intact, and the echoes marked failed; `restartDaemon()`; click **Retry** rather than waiting out
the ladder (mechanism 4); then assert resume → repairs notice → resubscribe from the cursor, and
that **the item count and `data-seq-high` prove no gap and no duplicate**.

**Done:** the gate green; the reconnect spec contains no timer wait and the lint proves it.

## Task 17: the `NOT_PORTED` table

**Rulings:** spec §9 (two committed tables plus a generated key set). gui.md §4.3. Seeded from
tui-crate.md §5.3's command list, §5.5's deferral list, and §5.1/§5.2/§5.8's affordances.

**Files created:** `web/src/notported/affordances.ts`, `web/src/notported/tables.ts`,
`web/src/notported/tables.test.ts`, `web/src/notported/tui-commands.generated.ts` (committed),
`crates/tui/tests/web_parity.rs`. **Files edited:** `web/src/ui/ShortcutSheet.tsx`.

Provenance: jcode keeps exactly this — a `PORTED` table of `{ chord, action, tui }`
(`../jcode/crates/jcode-desktop2/src/keymap.rs:215-219`), a `NOT_PORTED: &[(&str, &str)]` of
`(chord, reason)` pairs (`keymap.rs:647-661`), and a test
`ported_and_unported_lists_do_not_overlap` (`keymap.rs:1116-1124`) that fails when an entry
appears in both. Both tables are printed by `--keys` so the parity list is discoverable to users
and not only to readers of the source (`../jcode/crates/jcode-desktop2/src/cli.rs:413-436`).

**One thing jcode cannot do, and we can.** Its invariant is *no overlap only*: nothing asserts that
every TUI binding lands in one table or the other, and it structurally cannot —
`jcode-desktop2` has no dependency on the TUI crate. We are in one repository with a codegen
pipeline already built (Task 4), so **a third of the table is made total by construction.**

> **Ruling: two committed tables plus a generated key set** (spec §9).
> - `TuiAffordance` is a string-literal union in `web/src/notported/affordances.ts`. Its
>   **slash-command members are generated** — a Rust test in `crates/tui` writes
>   `web/src/notported/tui-commands.generated.ts` from the `Command` enum
>   (`crates/tui/src/command.rs:18-65`) under Task 4's drift discipline, so adding or renaming a
>   TUI command breaks this table. Its key and behaviour members are declared by hand, because a
>   ratatui keymap is not a machine-readable set.
> - `PORTED` is `as const satisfies Partial<Record<TuiAffordance, string>>`, each entry naming the
>   web equivalent.
> - `NOT_PORTED` is
>   `as const satisfies Record<Exclude<TuiAffordance, keyof typeof PORTED>, string>`, each entry a
>   reason.
>
> The `Exclude` makes **overlap a compile error** (an entry in both is an excess property) and
> **omission a compile error** (a missing key fails the `Record`).

**The initial content.** `PORTED` carries the twenty-six affordances spec §9 enumerates, each
naming its web form; the inversion row is included and labelled as one — tui-crate.md §5.5 defers
mouse support because *"mouse capture also breaks terminal-native select-and-copy, a real cost for
zero benefit today,"* and a browser has no such cost, **so pointer interaction is ported**, with
the TUI deferral named so a reader can see the reasoning was checked rather than skipped.

`NOT_PORTED` carries ~~spec §9's seventeen rows~~ **sixteen rows** verbatim — §9's seventeen
minus `/model`, whose own recorded condition ("Returns with `models/list`") was satisfied by item
3, so it **expired into `PORTED`** rather than being rewritten (`PORTED` is 28, `NOT_PORTED` 16,
total 44) — and two of the reasons are load-bearing
beyond bookkeeping:
- **`log/append` fallback arm** — *a wire-only client must not mint event drafts; the composer is
  capability-gated instead* (Constraint 3).
- **search in scrollback** — *the browser's own find works on the rendered transcript, **while v1
  does not virtualise**. If virtualisation lands, this row's reason expires and the row must be
  re-decided* (spec §13 Q6). Write the expiry into the reason string; a reason that silently
  stops being true is the drift the table exists to prevent.

One row changes against the spec's draft: **`/model` moves from `NOT_PORTED` to `PORTED`**, because
item 3 landed `models/list` before this client (Amendment 3). Its `NOT_PORTED` reason in spec §9
already anticipates this — *"Returns with `models/list` (gui.md §7.1)"* — so this is the row
expiring as designed, not a contradiction.

**Tests first:** (1) the Rust side — `crates/tui/tests/web_parity.rs` fails when the committed
`tui-commands.generated.ts` does not match the `Command` enum, with the same set-equality +
byte-equality + regeneration-command discipline as Task 4; (2) TypeScript — a
`// @ts-expect-error` fixture proving an entry in both tables is a compile error, and another
proving an omitted affordance is; (3) a runtime test re-asserting both properties, so a loosened
annotation still fails something; (4) **every reason is non-empty** — jcode's reasons are what
"turns drift into a reviewed decision" (gui.md §4.3), and an empty string would be a row without
one; (5) the shortcut sheet renders both tables, so the parity list is discoverable to users and
not only to readers of the source (jcode's `--keys`, in a browser).

**Done:** the gate green; adding a variant to `crates/tui/src/command.rs` in a scratch commit
fails `cargo test --workspace` and then `npm run check` — verify by hand once and record it.

## Task 18: the protocol-coverage checklist, from both ends

**Rulings:** spec §10.4 (the declared method set and the two-ended assertion) **as amended** by
[Amendment 3](#amendment-3--61s-interim-is-superseded-and-104s-eight-becomes-nine).
tui-crate.md §11.2 and its test at `crates/tui/tests/end_to_end.rs:829`.

**Files created:** `web/src/runtime/methods.ts`, `web/src/runtime/methods.test.ts`,
`web/tests/e2e/coverage.spec.ts`. **Files edited:** `web/tests/harness.ts` (surface the
`--method-log` path).

The TUI's checklist asserts **set equality** over a thirteen-method list
(`crates/tui/tests/end_to_end.rs:1082-1099`) — every method reachable from a client code path, and
nothing beyond the list emittable — and guards against renames by asserting the reached set is a
subset of `Request::METHODS` (`end_to_end.rs:1108-1115`). Its thirteen, verbatim:

`initialize`, `session/create`, `session/list`, `session/resume`, `session/close`, `log/append`,
`turn/submit`, `log/context`, `log/events`, `log/eventsBySeq`, `log/export`, `stream/subscribe`,
`stream/unsubscribe`.

**This client's list is different in both directions, and the difference is the ruling.**

| Bucket | Methods |
|---|---|
| **SLOT_BOUND** (nine) | `initialize`, `models/list`, `session/create`, `session/list`, `session/resume`, `session/close`, `stream/subscribe`, `stream/unsubscribe`, `turn/submit` |
| **CONTROL** (three, off the slot) | `approval/respond`, `turn/steer`, `turn/interrupt` |
| **NEVER** (the rest) | ~~`log/append`, `log/events`, `log/eventsBySeq`, `log/context`, `turn/compact` — five~~ **As built: eight.** The five above **plus `session/delete`, `blob/put`, `blob/get`** — items 7 and 8 landed their protocol halves *before* this task, so all three were already in `Request::METHODS` when the partition was written, and each got a bucket by decision (see the arithmetic note below) |

`log/append` is absent because Constraint 3 removed the fallback arm; the four inspectors are
absent because spec §6.4 dropped them and cli-crate.md §4.1 keeps the REPL as the conformance
tool; `log/export` is absent from `Request::METHODS` entirely, deleted by gateway-crate.md §9.
`models/list` is present because item 3 landed it and Task 10 needs it. The three controls are
excluded from the slot-bound set for the same reason the TUI excludes them: they never touch the
slot, and they are proven end to end by flows 3–7 instead.

~~The arithmetic is checkable by hand and should be, once: `Request::METHODS` holds **17** entries
today (`crates/protocol/src/request.rs:262-280`); item 1 removes `log/export` (16) and item 3 adds
`models/list` (17). The buckets are 9 + 3 + 5 = **17**.~~ If that sum does not hold when this task
runs, something landed that nobody bucketed — which is the whole point of asserting it.

> **The arithmetic as it actually ran (2026-08-30) — and the sum not holding is the mechanism, not
> a plan error.** `Request::METHODS` holds **20** entries: the 17 this paragraph counted, plus
> `session/delete`, `blob/put` and `blob/get`, all three landed by items 7 and 8's protocol halves
> before this task ran. The buckets are **9 + 3 + 8 = 20**. Each of the three extra methods was
> bucketed `NEVER` **as a decision, recorded in `web/src/runtime/methods.ts`**: `session/delete`
> because it is gui.md §8 item 8's affordance and this client has no delete action
> (`runtime/reducer.ts`'s `close_session` says so in its own doc comment); `blob/put`/`blob/get`
> because web-client.md §11.3 rules an image block renders an inert placeholder and **fetches
> nothing** in v1. That is precisely what this task's own ruling said should happen — the sum
> broke, and a human had to decide three times rather than a default deciding for them.

> **Ruling: the assertion is a partition, not a set equality.** `SLOT_BOUND ∪ CONTROL ∪ NEVER`
> must equal `REQUEST_METHODS` from the generated `kinds.ts`, and the three buckets must be
> pairwise disjoint. This is set equality plus the "nothing beyond the list" half in one
> assertion, and it is strictly stronger than the TUI's: it breaks the day a method is **added to
> the protocol** without anyone deciding which bucket it goes in. Under gui.md §0's measurement
> that is exactly the event worth failing on — items 7 and 8 add `blob/put`, `blob/get` and
> `session/delete`, and this test is what makes each of them a decision rather than a default.

Asserted from both ends (spec §10.4):

- **Layer 1** — drive every code path over canned frames, collect each emitted `Effect.Send`'s
  method (and each `Effect.SendControl`'s, into the other bucket), and assert the partition. This
  is the "nothing beyond the list" half, and it is what catches a method smuggled in by a new
  feature. Mirror the TUI's structure: match on the effect **variant**, not on the method string,
  so control traffic is structurally excluded from the slot-bound measurement
  (`end_to_end.rs:856-863`).
- **Layer 2** — the `scripted_daemon`'s `--method-log` (Task 2) records every method it
  *receives*; one Playwright test drives a full session and asserts that set is a subset of
  `SLOT_BOUND ∪ CONTROL`. This is the same property proven **on the wire** rather than in the
  reducer — the difference between "no code path emits it" and "it never went out."

**Tests first:** (1) the partition, with a deliberately mis-bucketed method proving it fails;
(2) a method present in two buckets fails; (3) a method in `Request::METHODS` and in no bucket
fails, **naming it**, because that message is the one a future implementer reads; (4) the layer-1
walk reaches all nine slot-bound methods; (5) the layer-2 log's set is a subset and, specifically,
contains no `log/*` and no `turn/compact`.

**Done:** the gate green; both halves of the checklist run in CI's ordinary path, not behind a
flag.

## Task 19: documentation closure and the experiment record

**Files edited:** `docs/experiments/README.md` (the **GUI client (web + daemon)** row),
`docs/design/web-client.md` (§12, §13, and every section named in
[Amendments this plan requires](#amendments-this-plan-requires)),
`docs/design/gui.md` (§7.1's list and §8 item 5's deliverables, if the measurement moved them),
`docs/design/gateway-crate.md` (§1.2, §5.6, §7.5 — Amendments 1, 2, 4),
`docs/design/protocol-amendments-gui.md` (§7's stale stage numbering — Amendment 6),
`CLAUDE.md` (the crate table's `gateway` row already lands with item 1; add `web/` and the two
new commands to "Commands"), `docs/plans/web-client-plan.md` (this file — strike anything that
shipped differently), `web/README.md`.

**Take the measurement gui.md §0 demands, for this scope.** Follow tui-crate-plan.md Task 10 and
the TUI row in `docs/experiments/README.md`, **which records both the confirmation and the one gap
found** — that is the shape: a result, not a stub, and honest about what did not hold.

The GUI row's measurement has three parts, and this plan owns items 4 and 5 of the nine that feed
them. Record, for this scope:

1. **The pre-registered additions list (gui.md §7) — confirmed or falsified.** Enumerate every
   protocol addition this client *actually* needed. The prediction is that they are exactly
   `models/list` and the workspace root (both pre-registered, both item 3). **Any addition beyond
   the list is a recorded gap, written up the way tui-crate.md §12 records Q5 and Q6.** State
   plainly whether the list held for items 4 and 5, and note that items 6–9 have not yet run, so
   the hypothesis is confirmed *for this scope* and not for the whole GUI.
2. **The Playwright suite.** How many specs, which of spec §10.4's twelve flows landed, and
   whether it passes against a real daemon with a real listener and a real database. If a flow
   did not land, say which and why — an omitted flow recorded is a decision, an omitted flow
   unrecorded is drift.
3. **The `NOT_PORTED` table stayed a deliberate list.** Report the row count, the compile-time
   enforcement, and the one row that expired as designed (`/model`, Task 17).

Plus the client-side findings this plan predicts it will have to record, each confirmed or struck:

| Finding | What Task 19 must say |
|---|---|
| **Objection §12.1** (diffs) | Resolved before implementation began: gui.md §1.4 was amended the same day to strike diffs. No task needed |
| **Objection §12.2** (the client cannot create a session) | **Resolved and dropped.** gui.md §7.6 rules the workspace root on `Initialized`, gui.md §8 promoted `models/list` to item 3, and Task 10 consumed both. Strike §12.2 and §13 Q1 from the spec |
| **Objection §12.3** (`resolved` may be narrower than ruled) | Report which of `ApprovalDecided` and `approval/resolved` actually dismissed the takeover first in Task 13's flows. If the stream always won, say so — that is the evidence gui.md §5.3 asked for |
| **Objection §12.4** (Playwright needs a scripted provider) | Resolved by Task 2 making it a deliverable. Amend gui.md §8 item 5's deliverable list to name it, per the objection's own recommendation |
| **Objection §12.5** (`log/export`) | Subsumed: gateway-crate.md §9 deleted the method. Task 18's partition proves the client cannot reach it because it does not exist |
| **Objection §12.6 / Q7** (auth in a browser) | Resolved by gateway-crate.md §5.6's URL fragment; the storage half is Amendment 1 and must be reflected in both specs |
| **Q2** (`Response::Subscribed`'s snapshot seq) | Report whether the conservative derivation was **observed** to be wrong in Task 16's flow. If it was not, the deferral stands and this is the measurement that earned it |
| **Q3** (liveness with no heartbeat) | Report whether a real week of use produced a silently-dead socket. If it did, the heartbeat is **written up as a recorded gap before it is implemented** |
| **Q4** (live status for offscreen sessions) | Not built; Task 15 renders only `SessionSummary` facts. Record that it stays blocked behind concurrent turns |
| **Q5** (`schema_version` across a reconnect) | **Surface this one to the maintainer.** Task 9 implements the candidate (fatal-and-reload) provisionally; §4.2 has no ruling. Either the maintainer confirms it and §4.2 gains the ruling, or it is changed — but it must not stay unruled with code depending on it |
| **Q6** (virtualisation vs find-in-page) | Not built; Task 17's row carries the expiry condition. Record that Q6 and tui-crate.md §12 Q1 should be decided together |
| **Q8** (backpressure from the browser's side) | Report that Task 7's coalescing keeps the client reading as fast as the socket delivers, so the client never applies backpressure by not reading — and that whether that is *enough* is **unmeasured**. Do not bound the channel without re-deriving server-crate.md §6.4.3 |

**Done:** the experiments row reads as a **result**, not a stub, and distinguishes what items 4–5
proved from what items 6–9 have not yet run; every amendment in the section below is either
applied to its spec or explicitly withdrawn with a reason; no doc references a task or behaviour
that shipped differently; the full Constraint 25 gate is green.

---

## After Task 19

Not part of this plan. *Dispositions added 2026-08-30 (batch G4), per this file's own closing
rule: what has since landed is annotated in place rather than deleted, so the reservation and its
outcome can be read together.*

- **~~gui.md §8 item 6~~ — TUI discover-or-start-then-attach. LANDED 2026-08-30, commit `5ad6777`
  (gateway-crate-plan.md Task 18), not by this plan.** ~~Deliberately after the daemon has been
  exercised by a second client, not before.~~ The sequencing held exactly as written — the daemon
  had already been exercised by this client's Playwright suite before the TUI attached to one —
  and the payoff is measured: `crates/tui/` was untouched by that commit. gateway-crate.md §8.3 is
  marked implemented; the measurement is recorded in `docs/experiments/README.md`'s GUI row.
- **~~gui.md §8 item 7~~ — `ContentBlock::Image` + the BLOB table. COMPLETE 2026-08-30 across both
  halves: the protocol half landed 2026-08-29 (protocol plan), the client half in commit `a803737`
  (batch G2) and `GET /blob/{hash}` in commit `d014eb7` (batch G2b).** ~~The day it lands, Task 11's
  `ContentBlock` total record fails `tsc` and **that failure is the notification** (spec §11.3).~~
  **That prediction inverted** — the variant landed *before* this client, so the build never broke
  and the client shipped a three-variant total record from day one; spec §11.3 records the
  inversion. What this client needed was reserved and is now served: `GET /blob/{hash}` on the same
  origin, behind the same auth fence (gateway-crate.md §4.2, no longer a *reserved* route but an
  implemented one; protocol-amendments-gui.md Ruling B3a), then `<img>` sized from the recorded
  `width`/`height`, plus paste-to-attach. **The client stayed wire-only**: the bytes come over HTTP
  from the daemon it is already talking to, never from a file input path — `web/src/runtime/
  blobs.ts` is the one permitted `fetch(` site. protocol-amendments-gui.md §5.3's binding holds as
  written: an image block arriving without the `Blobs` capability renders an inert placeholder and
  **fetches nothing**. One seam had to be ruled to get there and is recorded rather than assumed:
  the gateway's HTTP threads had no path to `SessionStore`, and the coordinator ruled a read-only
  `hephaestus_server::BlobReader` (`SQLITE_OPEN_READ_ONLY`, WAL, content-addressed immutability),
  with server-crate.md §2.3 carrying the single-writer exception. `blob/put`/`blob/get` moved
  `NEVER` → `SLOT_BOUND` in `web/src/runtime/methods.ts` (11 + 3 + 6 = 20), which is Task 18's
  partition mechanism doing its job.
- **gui.md §8 item 8** — `session/delete`. Adds a method to `Request::METHODS`, so Task 18's
  partition fails until someone puts it in a bucket. That is the design.
- **gui.md §8 item 9** — diffs, behind their own spec. The seam is named in spec §11.1 and
  **deliberately not built**: capability-gated on a `Diffs` capability, snapshot-shaped and never
  stitched client-side, and raw-blob-content preserving. The client's share is a day; the subsystem
  is not.
- **gui.md §8 item 10** — the Electron shell around the same build.
- **Virtualised transcript rendering** (spec §13 Q6): waits for a measured slow session, and must
  be decided together with tui-crate.md §12 Q1.
- **A heartbeat** (spec §13 Q3): a protocol addition, therefore a recorded gap written up *before*
  it is implemented.
- **jcode's `--capture all` visual-state enumeration** (gui.md §4.7): deferred there, recorded
  here so the absence stays a choice.

---

## Amendments this plan requires

Each names a section and its replacement text. None is applied by this plan's early tasks; Task 19
applies them, and any task that trips over one must cite it rather than working around it.

**Cross-checked against the sibling plans, which were written concurrently.**
`gateway-crate-plan.md`'s amendment list reached Amendments 4 and 5 independently (its A5 and A3)
and **assigns both to this plan by name**; its A4 is recorded here as Amendment 7. Amendments 1
and 2 are **not** claimed by any sibling: gateway-crate.md §5.6 delegates the credential-storage
decision to `web-client.md` in its own words, and §7.5's dev-path rejection was written without
knowing §2.3 item 2 forbids the client from learning a port. Both are therefore this plan's to
raise, and neither is settled until Task 19 lands it in both specs.

### Amendment 1 — the secret lives in memory only; `sessionStorage` is struck

**Conflict.** `gateway-crate.md` §5.6 says *"The page therefore keeps the secret in
`sessionStorage` for the tab's lifetime… That is a web-client decision and belongs in
`web-client.md`."* `web-client.md` §2.3 says the client *"will not store a credential in
`localStorage` or `sessionStorage`."* Both cannot hold, and gateway-crate.md explicitly delegates
the decision.

**Resolution: the stricter rule wins.** The secret is read from `location.hash`, held in a module
variable for the lifetime of the page, and the hash is cleared with `history.replaceState` before
the first render. It is never written to any web-storage API.

**Replacement text for gateway-crate.md §5.6's third consequence:**

> - **The fragment does not survive a page reload the user types themselves.** The page holds the
>   secret in memory only — `web-client.md` §2.3 forbids web storage for a credential, and
>   `sessionStorage` is readable by any script on the origin for the tab's lifetime, including a
>   future defect in our own bundle. A reload therefore lands on the "run `hephaestus gui`"
>   screen above, which the unauthenticated assets can always render. The cost is one extra
>   command after a manual reload; the benefit is that the credential has no persistence surface
>   at all.

### Amendment 2 — the documented dev path is `--assets DIR`; the Vite proxy is an unsupported convenience

**Conflict.** `web-client.md` §2.3 rules *"the dev server proxies, the client does not branch"* —
`vite dev` serves the app and proxies `/rpc` and `/blob` to the daemon named by `VITE_DEV_DAEMON`.
`gateway-crate.md` §7.5 rejects exactly that as the documented path, because *"it works only if
the proxy's `changeOrigin` and `Origin`-forwarding behaviour happen to line up with the fence,
which makes the security property depend on a third party's default,"* and offers `--assets DIR`
and `--dev-origin URL` instead.

**Why this is not a simple pick.** `--dev-origin URL` alone does **not** work for this client: it
has the browser talk to the daemon on a *different* port from the page's own, which breaks
`web-client.md` §2.3 item 2's rule that the socket URL is derived from `document.location` alone.
`--assets DIR` **does** work and preserves the derivation exactly — the daemon serves `web/dist`
from disk, same origin, same code path, no fence widening — at the cost of a `vite build` instead
of HMR.

**Resolution:** `--assets DIR` is the documented dev path. The Vite proxy remains available as a
convenience for HMR, configured with `changeOrigin`, and is **not** the path anything is tested
against — `web-client.md` §10.2 already rules that the Playwright suite runs the embedded bundle,
so no test regresses.

**Replacement text for web-client.md §2.3's "Dev versus embedded" ruling:**

> > **Ruling: the daemon serves the built bundle in development too, and the client does not
> > branch.** `hephaestus serve --assets web/dist` (gateway-crate.md §7.5) serves the Vite output
> > from disk on the daemon's own origin, so the client's URL derivation is identical in
> > development and embedded, and the embedded path is exercised by every line of code the dev
> > path exercises. `vite dev` with a `/rpc` proxy remains available for HMR and is a convenience,
> > not a contract: nothing is tested through it, because making the fence's behaviour depend on a
> > proxy's `changeOrigin` default is exactly the third-party dependence gateway-crate.md §7.5
> > refuses. The rejected alternative in both worlds is unchanged: an
> > `if (import.meta.env.DEV)` in the connection runtime choosing a hardcoded `localhost:PORT` is
> > one line, and it is the line that makes production the only untested configuration.

### Amendment 3 — §6.1's interim is superseded, and §10.4's eight becomes nine

**Cause.** `web-client.md` §6.1 was written against gui.md §8's *first-draft* order, in which
`models/list` was item 7 and this client item 4. gui.md §7.6 and §8 were amended the same day —
*"`Initialized` carries the daemon's workspace root, and `models/list` lands before the web
client"* — which makes §6.1's interim (derive `cwd` and `model` from `session/list`, refuse
honestly when the list is empty) dead code before it is written. This also resolves
`web-client.md` §12.2 and §13 Q1, both of which asked for exactly this change and got it.

**Replacement text for web-client.md §6.1's second ruling:**

> > **Ruling: the client is told both facts and invents neither.** The daemon's workspace root
> > arrives on `Initialized` (gui.md §7.6) and the model roster arrives from `models/list`
> > (gui.md §7.1), both landing as gui.md §8 item 3, before this client. `session/create` sends
> > the workspace root **byte-for-byte as reported** and `roster[0].name`, whose first-entry-is-
> > default convention is protocol-amendments-gui.md §4.2's. An empty roster or an unserved
> > `Models` capability creates no session and renders the no-provider notice (§8.1) with its
> > three ways in — **no placeholder cwd, no model string called `"none"` sent to a server that
> > will reject it.** The `session/list`-derivation this section previously ruled is struck: it
> > worked for every run except the first one, which is the run that decides whether someone keeps
> > using the thing.

**Consequential edits, all in web-client.md:**
- **§10.4** — the declared slot-bound set becomes **nine**: the existing eight plus `models/list`.
  The sentence "eight, not the REPL's thirteen" becomes "nine, not the REPL's thirteen", and the
  reason gains: *and `models/list`, because gui.md §8 item 3 landed it before this client and §6.1
  now depends on it.* If item 3 landed the workspace root as a `workspace/describe` method rather
  than a field (protocol-amendments-gui.md Q10 argues for that shape), the set is **ten**, and
  Task 10's completion note records which.
- **§6.4's `/model` row** — "Dropped in v1" becomes "Survives", with the row's own condition
  (*"Returns with `models/list`"*) marked satisfied.
- **§9's `NOT_PORTED` `/model` row** — moves to the ported table (Task 17).
- **§3.1's export roots** — add `Capability::Models`, `Response::Models`, `ModelProfileView`, the
  workspace field or method's types, and `Notification::ApprovalResolved`. All three of these land
  before item 4 and none is in §3.1's list as written.
- **§3.1's "seventeen methods of `Request::METHODS`"** — a moving number: seventeen today, sixteen
  after gateway-crate.md §9 deletes `log/export` (item 1), seventeen again after `models/list`
  (item 3). Replace the count with "every variant of `Request`, whatever the census currently
  holds", so the sentence cannot go stale.
- **§7.5** — add `approval/resolved` as a third dismissal trigger alongside `ApprovalRecorded` and
  `ApprovalDecided`, with protocol-amendments-gui.md §5.3's inbound gate (unadvertised ⇒ a banner,
  no dialog state changes). §12.3's narrowing is not withdrawn — it becomes a question Task 19
  answers with evidence.

### Amendment 4 — `gateway` gains a `DEV_ALLOWED` row for the scripted daemon

**Conflict.** `gateway-crate.md` §1.2 states *"No `DEV_ALLOWED` row"*, on the grounds that its
layer-2 suite uses `EchoIngredients`, which `server` re-exports. `web-client.md` §10.2 puts
`crates/gateway/examples/scripted_daemon.rs` in this crate and notes that *"examples link
dev-dependencies, so the boundary map's `DEV_ALLOWED` carries the edge deliberately."* The example
needs a scripted provider that issues a real tool call, and `AgentIngredients`'s signature names
`core` types `server` does not re-export — the exact reason `DEV_ALLOWED["tui"]` already contains
`core` (`scripts/check_boundaries.py:33-43`).

**Replacement text for gateway-crate.md §1.2's paragraph:**

> `DEV_ALLOWED` gains one row, `"gateway": {"core"}`, added by web-client-plan.md Task 2 for
> `examples/scripted_daemon.rs` — the deterministic daemon the Playwright suite drives
> (web-client.md §10.2). `EchoIngredients` never issues a tool call
> (`crates/tui/tests/end_to_end.rs:1125`), so an approval cannot arise against it, and a scripted
> provider must name `core`'s `Provider`/`Tool`/`Policy`/`Approver`/`SessionConfig`, which
> `server` does not re-export. This is the same edge and the same justification as
> `DEV_ALLOWED["tui"]`. Dev-dependencies do not propagate and examples ship in no release
> artifact, so the shipped `gateway` still links `server` + `protocol` + `events` alone. Until
> Task 2 lands, the crate genuinely has no dev-only internal edge.

### Amendment 5 — the listening line belongs to the example, not to `hephaestus serve`

**Gap.** `web-client.md` §2.3 item 7 requires *"the daemon prints one machine-readable line on
listen — `{"listening":"127.0.0.1:PORT","secret":"…"}` on stdout"*, so the Playwright harness can
attach to an ephemeral port without reading the user's real registry file.
`gateway-crate.md` §8.1 defines no such output for `hephaestus serve`, and §8.2's `hephaestus gui`
prints a URL with the secret in a fragment instead.

**Resolution: the requirement is real and the owner is the example.** `scripted_daemon` prints
the line (Task 2); `hephaestus serve` is not changed. Adding a machine-readable secret line to the
shipped binary's stdout would create a second credential channel with a second threat model, for
one test harness's benefit.

**Replacement text for web-client.md §2.3 item 7:**

> 7. **The test daemon prints one machine-readable line on listen** —
>    `{"listening":"127.0.0.1:PORT","secret":"…"}` on stdout — so §10's Playwright harness can
>    attach to an ephemeral port without reading the user's real registry file. This is a property
>    of `crates/gateway/examples/scripted_daemon.rs` (§10.2), **not** of `hephaestus serve`: the
>    shipped daemon publishes its endpoint through the registry (gateway-crate.md §6) and its
>    secret through `hephaestus gui`'s URL fragment (gateway-crate.md §5.6), and a second
>    credential channel on stdout would be a second threat model for one harness's convenience.

### Amendment 6 — the codegen does not have to wait for every protocol amendment

**Not the numbering — gui.md §8 now carries a renumbering table that resolves every stale
citation, so the mechanical half of this is already fixed.** What is *not* fixed is a substantive
claim. `protocol-amendments-gui.md` §7 ends: *"gui.md §8 stage 3, the `ts-rs` codegen and its
drift test, should land after whichever of these four lands last, or it commits generated
TypeScript for a protocol that is about to change four times."*

Resolved through gui.md §8's table, "stage 3" is item **4** and the four amendments are items 2,
3, 7 and 8. So "after whichever lands last" would push the codegen past item 8 — and therefore
past the entire web client, which depends on it. The instruction is incoherent under the amended
order, and it was unnecessary even under the old one: **the drift test is precisely the mechanism
that turns a later protocol change into a mechanical regeneration with a reviewable diff.**
Committing bindings before Amendments B and C is that test being used for its purpose, not a skew
being created. Exercising it on item 3 one item after it is built (see
[the hard prerequisite](#the-hard-prerequisite-guimd-8-item-3)) is the cheapest available proof
that it works.

**Replacement text for protocol-amendments-gui.md §7's final paragraph:**

> One thing interacts with this document: **gui.md §8's `ts-rs` codegen (item 4) lands after
> Amendments A and D (items 2 and 3) and before B and C (items 7 and 8)**, which is what the
> amended §8 order already produces. That is correct rather than merely tolerable: the drift test
> turns a later protocol change into a mechanical regeneration with a reviewable diff, so
> committing bindings before B and C is the mechanism working, not a skew accumulating. What must
> not happen is a *protocol* change landing without the regeneration in the same commit — and
> `cargo test --workspace` is what refuses that. *(Item numbers here resolve through gui.md §8's
> renumbering table.)*

**One residual, minor:** gui.md §8's own closing sentence — *"the three expensive items are 2
(reopens a ruling), 5 (changes how every existing client starts), and 6 (touches the closed
surface across three crates)"* — is pre-amendment prose sitting **below** the renumbering table
that fixes it. It resolves correctly (2, 6, 7), but a reader hits the numbers before they think to
apply the table, and 5 now names the web client while the parenthetical describes TUI attach.
Renumber that one sentence in place to `2`, `6` and `7`.

### Amendment 7 — §10.2's harness invocation is not accepted by the `--listen` grammar

**Conflict, and it is `gateway-crate-plan.md`'s A4 handed here.** web-client.md §10.2 spawns the
daemon with `--listen 127.0.0.1:0`. gateway-crate.md §8.1's grammar requires a scheme, and a bare
`IP:PORT` is an error whose message lists `stdio://` and `ws://IP:PORT`.

**Resolution: the spec's prose is wrong and the grammar is right.** Constraint 24 and Task 2 of
this plan already use the accepted form. *Replacement, web-client.md §10.2:* every occurrence of
`--listen 127.0.0.1:0` becomes **`--listen ws://127.0.0.1:0`**.

### Amendment 8 — `WEB_LAYERS` gains a `notported/` row

**Gap.** `web-client.md` §2.4's layer table has four rows; §9 introduces a fifth directory,
`web/src/notported/`, that the table does not mention. A layer map with an unlisted directory is a
map with a hole.

**Replacement: add one row to §2.4's table.**

> | `notported/` | nothing local except its own generated file | be the parity table (§9), importable by `ui/` for the shortcut sheet |

---

## Amendment dispositions (Task 19, 2026-08-30)

Every amendment above is applied to its target spec or explicitly withdrawn. **None was
withdrawn.** Two were already satisfied when Task 19 ran — by the sibling plans that reached them
independently — and are recorded as such rather than re-applied.

| # | Disposition | Where it landed |
|---|---|---|
| **1** — secret in memory only, `sessionStorage` struck | **Applied, to both specs** | gateway-crate.md §5.6's third consequence (replaced verbatim) and web-client.md §2.3 (now a ruling, not a deferral). Implemented at `web/src/runtime/secret.ts`; `secret.test.ts` asserts neither storage API is written. Closes §12.6 / §13 Q7 |
| **2** — `--assets DIR` is the documented dev path | **Applied, to both specs** | web-client.md §2.3's "Dev versus embedded" ruling (replaced verbatim) and gateway-crate.md §7.5 (which flag the web client uses, and why `--dev-origin` alone cannot work for it). No test regressed: §10.2 already ran the embedded bundle |
| **3** — §6.1's interim superseded; §10.4's eight becomes nine | **Applied in full, including every consequential edit** | web-client.md §6.1 (ruling replaced, the struck option kept in the table as struck), §10.4 (nine, and the set is **nine not ten** — the workspace root landed as a field), §6.4's `/model` row ("Survives"), §9 (`/model` moved to the ported table), §3.1 (export roots + the method count removed as a moving number), §7.5 (`approval/resolved` as a third dismissal trigger) |
| **4** — `gateway` gains a `DEV_ALLOWED` row | **Applied — and the row itself landed EARLY, ahead of Task 2** | gateway-crate.md §1.2's paragraph replaced. The row was added ahead of schedule by commit `fb00eab` to catch a daemon-crash bug no gateway test could otherwise reach; `scripts/check_boundaries.py`'s comment on the row carries the incident |
| **5** — the listening line belongs to the example | **Applied** | web-client.md §2.3 item 7 (replaced verbatim). `scripted_daemon` prints it; `hephaestus serve` was not changed |
| **6** — the codegen need not wait for every protocol amendment | **Already applied (mechanical half) + applied (substantive half)** | The stale stage numbering was fixed by protocol-amendments-gui.md's own 2026-08-29 correction (Task 20, its Amendment 5); Task 19 added the substantive paragraph this amendment specified. gui.md §8's closing sentence was **already** renumbered to 2/6/7 — the "one residual, minor" item needed no edit |
| **7** — `--listen ws://127.0.0.1:0` | **Applied** | web-client.md §10.2. `web/tests/harness.ts` already used the accepted form |
| **8** — `WEB_LAYERS` gains a `notported/` row | **Applied to the spec; already true in the script** | web-client.md §2.4's table gained the row (and `ui/`'s row gained `notported`). `scripts/check_boundaries.py`'s `WEB_LAYERS` already carried both, landed with Task 17 |

---

*Plan written 2026-08-23 against web-client.md of the same date. Every ruling it sequences is
cited; every contradiction it found is above rather than silently patched.*

*Closed 2026-08-30 by Task 19. What shipped differently from this plan's own text is struck or
annotated in place above — the journal-variant count (28 → 29), the method count (17 → 20) and its
`9 + 3 + 5` arithmetic, the `ContentBlock::Image` inversion, the `wrap()` deletion, the build
stamp's determinism, three Playwright flows that landed substituted, weakened or unbuildable, and
the `NOT_PORTED` row that expired into `PORTED` exactly as designed. The result is recorded in
`docs/experiments/README.md`'s **GUI client (web + daemon)** row, which is honest about what did
not hold and explicit that gui.md §8 items 6–9 have not run.*

*Amended 2026-08-30, same day (batch G4): items **6 and 7** ran hours later, under
`gateway-crate-plan.md` Task 18 and batches G2/G2b respectively, so the sentence above is true only
as of its own writing. The "After Task 19" list carries each item's disposition in place, and the
experiments row carries a second result block with the current coverage: items 1–7 have run, item
8's UI half has not, and items 9 and 10 have not started.*
