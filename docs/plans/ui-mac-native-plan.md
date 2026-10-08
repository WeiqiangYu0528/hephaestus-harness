# Hephaestus web client — the macOS-native restyle

Status: **LANDED 2026-10-01** (T0-T10; see "Result — closure" for what was measured and what is
owed), drafted the same day by the coordinator from the maintainer's approved restyle plan (a
native-macOS reference screenshot). Supersedes
[ui-product-pass.md](ui-product-pass.md)'s visual identity — "The Ledger and the Forge", its
token table and its heat/steel rule — while keeping
[ui-redesign-plan.md](ui-redesign-plan.md)'s Architecture clause: one semantic token layer,
themed twice, no raw hex in TSX, semantic utilities only.

## Context

The user wants the Hephaestus Mac app (the Electron shell in `electron/`, which loads the same
React build as the browser GUI in `web/`) to look like the screenshot they attached: a
native-macOS agent app. Today the client wears the "Ledger and the Forge" identity: three columns
(sidebar | transcript with a seq rail | always-on Bench), beige "workbench daylight" / "iron at
night" palettes, IBM Plex Mono labels, and heat/steel accents
(`web/test-results/design/*.png` show the before). The target has two columns, a light-gray
sidebar of session cards with the traffic lights inset, a white transcript, a blue user bubble,
tool calls collapsed into one-line summaries, a red agent-message card, and a big rounded
composer.

Outcome: the shipped `.app` (and the browser GUI, from the same bundle) adopts that look in
light and dark. Every existing feature stays reachable, and every hook the Electron shell and
the e2e suite depend on keeps working.

## Decisions

User, 2026-10-01:
1. **Session titles come from the server.** `SessionSummary.title: Option<String>` holds the
   first line of the session's first human prompt. It is computed when the response is built and
   never stored, following the `context_window` precedent: one field and one version bump,
   PROTOCOL 22 → 23.
2. **The Bench becomes a hidden right inspector.** It is closed by default and toggled by one
   header icon that keeps `data-bench-toggle`. Trace, Status, Help and Settings move into a
   header ⋯ menu.
3. **Appearance follows macOS light/dark.** Light matches the screenshot. Dark is a matching
   twin. The `theme.ts` setting (system/light/dark) stays.
4. **Traffic lights sit inset in the sidebar.** The window uses `titleBarStyle: "hiddenInset"`,
   `trafficLightPosition`, and `titleBarOverlay: true`. The page reserves the gap through the
   web-standard Window Controls Overlay variable `env(titlebar-area-x, 0px)` and marks
   `app-region: drag` strips. Both are inert in a browser, so the client stays host-unaware
   (electron-shell.md §5.2). No vibrancy.

Coordinator defaults. Each is reversible and flagged at handover:
- D1. The Forge identity is **replaced**, not kept as a theme. `docs/plans/ui-product-pass.md`'s
  "binding value for value" token table and the README heat/steel rule are superseded in the
  same change.
- D2. The browser GUI gets the same look. There is one bundle and no Electron branch.
- D3. System fonts replace the `@fontsource` packages: `-apple-system`/SF Pro for text,
  `ui-monospace`/SF Mono for code. The 3 `@fontsource` deps and their `WEB_EXTERNAL` rows are
  removed.
- D4. Icons come from `lucide-react`, pinned exactly, with one `WEB_EXTERNAL` row. t3code's
  lock resolves 0.564.0 and hermes-agent also uses lucide. All lucide imports go through a
  single `ui/icons.ts`. If the network install fails, the fallback is hand-copied ISC-licensed
  SVGs behind the same module.
- D5. **No mic button and no reasoning-effort picker.** Hephaestus has neither feature, and
  macOS dictation already works in any text field.
  *2026-10-08:* the reasoning-effort picker now exists, as the composer's "Thinking" chip beside the model
  picker (`ui/ThinkingChip.tsx`, [effort.md](../design/effort.md) §6). The mic decision stands.
- D6. A run of consecutive tool calls collapses into **one work row** such as "Read files, Ran
  commands", which expands to the existing tool cards. This follows t3code's work groups
  (`t3code/apps/web/src/components/chat/MessagesTimeline.logic.ts` ~665-770).
- D7. **Agent message** card. A `follow_up` item gets the card only when its text parses as a
  child-result header (`[child session {id} — completed|failed|aborted. …]`, written by
  `render_child_result`, `crates/core/src/dispatch.rs:393-403`). One wake-up turn can join
  several of these. The label is chosen in this order:
  1. the matching task card's `child.description`
  2. the child's server title
  3. the short id

  **The body is the child's own text, so it is not trusted.** Only the leading header is taken on
  sight. A later header starts a new block only when it follows a blank line, the session it names
  is one of the transcript's `task`-card children (`agentMessage.ts`'s `knownChildIdsOf`) and that
  session has not already been taken earlier in the message. `parseChildResults` takes the set as
  an optional second argument; without it nothing after the first block splits. (Amended in review
  B2, 2026-10-01. Before that, any exact header line after a blank line split the message, so one
  child's final text could draw a second red card under another agent's task description.) What
  this does not settle: a child's text that names a real sibling not yet taken in the message
  still splits, because nothing in the bytes tells it from the server's own join. Closing that
  needs the server to mark the joins it writes.
- D8. The horizontal heat gauge becomes a **context ring** fed by the same `heat.ts` data
  (t3code: `ContextWindowMeter.tsx`). The ModeChip becomes a **dropdown**: `set_mode` gains an
  optional `target`, and no Shift+Tab shortcut is added because the web client never had one
  (`notported/tables.ts:110` text updated). The seq-rail visuals leave the transcript;
  `data-seq` and `data-live` stay on each row, and seq numbers remain in Trace.
- D11. Filled message colours **match the screenshot**. White on the `#3B86F6` user bubble is
  3.5:1 and white on the `#EC4856` agent card is 3.7:1, the same trade Apple's Messages makes.
  Text floors, enforced in both themes by `web/src/ui/tokens.test.ts`:
  - body/strong ≥ 4.5 on page, sidebar, card and selected
  - muted ≥ 4.5 on page, and ≥ 3.5 on sidebar, card and selected
  - faint (timestamps, placeholders) ≥ 2.0
  - live and link ≥ 4.5 on page, and ≥ 3.5 on selected
  - good and danger as text ≥ 3.5 on page
  - white on accent, danger and stop ≥ 3.0
  - body ≥ 4.5 on the three tints (`--tint-accent`, `--tint-bad`, `--tint-good`), mixed in the
    test by the stylesheet's own `color-mix` formulas (review B2, 2026-10-01)

  **The rule behind the last row: text on a tint or on the selected fill is body or strong ink.**
  The role colour moves to a leading 6px dot, an icon or a border. As text, accent on
  `--tint-accent` is about 2.8:1 in the light theme, danger on `--tint-bad` about 2.8:1 and accent
  on `--surface-selected` about 2.7:1. It applies to the header status chips (a dot), the offline
  banner (a warning icon), the sanitizer notes (a 3px left edge) and the sidebar's "Needs
  approval" (a dot). **Prose links keep an underline** (1px, 2px on hover): `--link` against body
  ink is 2.3:1 light and 1.7:1 dark, so colour alone does not mark a link out.

  The light muted, good and faint values were deepened slightly from the sampled ones
  (`#808080`→`#737373`, `#34C759`→`#1F7A34`, `#A8A8A8`→`#9E9E9E`) to meet these floors
  (review A, 2026-10-01).
- D12. The App menu's "Toggle Bench" label and the panel's name **stay "Bench"**, so
  `packaged.spec`'s exact menu-label assertion stays untouched. The app icon keeps the forge
  mark; a new icon is a follow-up.
- D9. Sidebar:
  - Search is an `input type=search`. It filters titles and cwd on the client and does not
    autofocus.
  - Open sessions appear as cards, working ones first.
  - Closed sessions collapse under "Settled · N". The group opens automatically when the user
    closes a session. Hidden sessions sit behind a footer toggle.
  - **Child count.** `session/list` already returns children; the sidebar filters them out
    itself (`ui/sessionCard.ts`'s `visibleSessions`). The count is the number of rows whose
    `parent` is this session. For the active session, take the larger of that and the distinct
    task-card child ids in the transcript, because the list can lag.
  - **"Working Nm"** uses `turnBySession.since`. When the client does not know it, the card
    reads a plain **"Working"**: there is **no `updated_at` fallback**, deliberately. In the
    acceptance gap (`turn/submit` has answered, `turn_started` has not arrived) `updated_at` is
    the previous turn's last event, so a duration built from it would be a figure the client
    invented (Global Constraint 10). A turn under a minute old also reads "Working". (Corrected
    in review B2, 2026-10-01: the plan first said "relative `updated_at` otherwise", which the
    code does not do.) There is **no runtime tick**. The value reads the clock through `useNowMs`
    (`ui/Sidebar.tsx`), so it advances whenever anything re-renders, and stream events re-render
    often during a turn. This keeps the no-live-ticker ruling (stated now in `useNowMs`'s own
    doc). (Amended 2026-10-01 during execution; the plan first proposed a 30-second tick.)
  - The provider glyph is a neutral monogram from the roster's `dialect`, not a brand logo.
- D10. The header subtitle reads `<cwd basename> · Connected | Reconnecting… | Offline`. No
  machine-name field exists.

## Target spec (binding for implementers; becomes the new token table doc)

### Layout
- Grid: `sidebar | main | [inspector]`.
  - Sidebar is `clamp(260px, 24vw, 340px)`.
  - The inspector is 360px and only present when toggled.
  - Below 900px the sidebar becomes an overlay sheet; reuse `ShellSheet`.
- Sidebar, top to bottom:
  - A 44px drag strip. Its left padding is `env(titlebar-area-x, 0px)` to clear the traffic
    lights. On the right sit the New-session pill (aria-label `new session`) and the
    sidebar-toggle icon.
  - The Search field.
  - Cards, then a divider, then "Settled · N", which collapses.
  - Footer icons: Settings, Shortcuts, Show hidden.
- Main:
  - Header strip, 44px, also a drag region: title (semibold) over subtitle (secondary). On the
    right, the inspector toggle (`data-bench-toggle`) and the ⋯ menu.
  - Transcript column: max 800px, centred, 26px side padding (measured).
  - Composer card pinned at the bottom.

### Tokens: light (measured from the screenshot) / dark (macOS-derived twin)

| token | light | dark | use |
|---|---|---|---|
| `--surface-page` | `#FFFFFF` | `#1C1C1E` | main pane, popovers |
| `--surface-sidebar` | `#F6F6F6` | `#232325` | sidebar |
| `--surface-selected` | `#E0E0E0` | `#38383A` | selected card, hovered rows |
| `--surface-field` | `#EEEEEE` | `#2C2C2E` | search field, chips |
| `--surface-card` | `#F3F3F3` | `#2A2A2C` | composer, expanded tool cards |
| `--surface-well` | `#F5F5F7` | `#161618` | code blocks, tool output |
| `--rule` / `--rule-strong` | `#E8E8E8` / `#DEDEDE` | `#323234` / `#3E3E40` | dividers, card borders |
| `--text-strong` | `#000000` | `#FFFFFF` | card titles, model name |
| `--text-body` | `#252525` | `#E6E6E6` | prose |
| `--text-muted` | `#737373` | `#98989D` | work rows, project label, subtitle, "Thinking…" |
| `--text-faint` | `#9E9E9E` | `#6C6C70` | placeholder, times, "N agents" |
| `--accent` | `#3B86F6` | `#3B86F6` | user bubble, Send, focus |
| `--live` | `#2E6A9E` | `#6AA8E6` | "Working Nm", running spinners |
| `--link` | `#3C5C99` | `#8AB4F0` | prose links |
| `--danger` | `#EC4856` | `#E5484D` | agent-message card, failures |
| `--stop` | `#F42B2D` | `#FF453A` | Stop button |
| `--good` | `#1F7A34` | `#30D158` | ok ticks, diff additions |
| `--on-accent` | `#FFFFFF` | `#FFFFFF` | ink on a filled accent, danger or stop surface: user bubble, agent card, Send, Stop |

Light values were sampled from the reference screenshot on 2026-10-01 (PIL dominant/ink colours
per region); the dark twin is derived from macOS system colours. Three light values were then
deepened to meet D11's text floors: `--text-muted`, `--text-faint` and `--good`. Every value in
this table is pinned, light and dark, by `web/src/ui/tokens.test.ts`.

Keep every **utility/token name the vitest suite pins**: `bg-surface-well`, `rounded-chip`,
`font-label`, `border-rule`, `text-accent`, `--tint-steel`, `--surface-page`. Only their values
change. `--tint-*` stays `color-mix(... var(--surface-card))`. `--heat` and `--steel` become
aliases of `--live` and `--text-muted` until no use remains, and are then deleted. Shape:
- radii: card 12px, bubble 18px, composer 16px, chip 8px.
- composer shadow: `0 1px 2px rgb(0 0 0 / .06), 0 4px 16px rgb(0 0 0 / .06)`.

### Colour roles (binding)

> **Colour roles (binding).** `--accent` (blue) is the user's own voice and the primary action:
> the user bubble, Send, the focus ring. `--live` is something happening right now: "Working
> Nm", running spinners. `--link` is navigation inside prose. `--danger` is failure and
> messages from other agents (the Agent-message card). `--stop` is the Stop control and nothing
> else. Structure is greyscale (`--text-muted`, `--text-faint`, `--rule`, the surfaces) and is
> never coloured. This replaces ui-product-pass.md's heat/steel rule.

### Type (re-measured 2026-10-01: traffic lights as the 12pt ruler, ~1.7 image px per pt)
- Body/prose 13px/18px; paragraphs 10px apart.
- Card title 13px/400 `text-strong`.
- Project label, card status, "N agents" and the Settled label: 11px.
- Header title 13px/600, subtitle 11px.
- Tool work rows 13px muted.
- Composer placeholder 13px. Bottom-row chips 12px, with the model name semibold.
- Code 12px SF Mono.
- No uppercase eyebrows. No letter-spaced mono labels.
- Measured geometry:
  - header and sidebar strip 44px; traffic lights at about `{x:16,y:16}`
  - sidebar ≈ 263px at a 950px window
  - transcript side padding ≈ 26px
  - session card ≈ 54px tall, 12px radius
  - search field 24px tall
  - user bubble ≈ 27px tall (pill)
  - composer ≈ 92px tall, 16px radius, 15px above the bottom edge
  - the round ⋯/stop buttons ≈ 28px

### Component mapping

| target element | today | change |
|---|---|---|
| session card | `Sidebar.tsx` `SidebarRow` 230-426 | card layout plus title, status, child count, glyph; keep `data-session-row`/`-active`/`-status` |
| search, Settled group | none | new, in `Sidebar.tsx`; pure helpers in `sessionCard.ts` |
| header + ⋯ | `StatusBar.tsx` 108-283 | becomes `Header.tsx` + `Menu.tsx`/`menuModel.ts`; StatusBar retires |
| inspector | `BenchPanel.tsx`, App grid 649-682 | hidden by default; same contents, restyled |
| user bubble | `Transcript.tsx` 518-533 | blue pill; drop "you" eyebrow |
| work row | `ToolCard` per item, 573-594 | `workGroups.ts` groups items, `WorkRow` renders them; cards stay mounted |
| agent message | `origin_note` 534-548 | red label + red card for `follow_up` |
| Thinking… | `ThinkingBlock` 482-493 + pulse 565-569 | muted "Thinking…" while running with no streamed text |
| composer | `Composer.tsx` 803-938 | rounded card; `+`, model picker, permission dropdown, ring, round Send/Steer/Stop |
| approval | `ApprovalTakeover.tsx` | same takeover slot, restyled to card + 3 buttons; keys a/A/d/Esc unchanged |
| window chrome | `electron/src/window.js` | hiddenInset + trafficLightPosition + titleBarOverlay + nativeTheme `backgroundColor` |

### Hooks that must survive (shell + e2e)

- Shell (`electron/src/menu.js`, `badge.js`):
  - `data-conn`, `data-approval`, `data-turn`, `data-session-status`
  - `data-bench-toggle`, which must be the first in DOM order on the header icon
  - `textarea[aria-label="message"]`
- E2E: every `data-*` the suite reads, about 50 names; `data-chat-kind` stays on tool cards and
  never goes on a group wrapper.
- Accessible names: `new session`, `/stop/i`, `status`, `close status`, `close shortcuts`, and
  the per-card `close session …`, `delete session …`, `confirm`/`cancel delete session …`.
- Test ids: `sidebar`, `status-popover`, `shortcut-sheet`, `connection-banner`.
- Sidebar DOM rules:
  - exactly one `<li>` per card
  - the first button in a card is the switch button
  - closed cards keep the literal text "(closed)" (screen-reader-only is fine)
  - `[data-session-hidden-tag]` is visible
  - `data-sidebar-show-hidden` and `data-sidebar-show-children` are kept
- **Tool groups:**
  - cards stay mounted, collapsed with the `hidden` attribute; the wrapper carries
    `data-work-group`
  - a group opens automatically while any card in it is running, waiting on approval, failed or
    skipped; after that, the user's toggle wins
  - never grouped: `task` cards, `workspace_snapshotted`, `hook_settled`, skill notes

This keeps the 16 tests that would otherwise break at zero.

## Tasks

**Batch A: foundations.** T0 ∥ T1 ∥ T2, then T1b.
- **T0 Docs.** Write `docs/plans/ui-mac-native-plan.md`, made binding from this file's Target
  spec, Decisions and Hooks sections. Add supersession lines to `ui-product-pass.md` and
  `web-client.md` §~1175. Rewrite the theming section of `web/src/ui/README.md`.
- **T1 Rust title** (owns `crates/`, `docs/design/server-crate.md`).
  - `SessionSummary.title: Option<String>` with `#[serde(default)]`.
  - A new `SessionStore::find_human_message` (planned as `first_human_message`; as built it
    takes a `pick` predicate over each human message's blocks and stops at the first match): one
    query on the `events_kind` index with `json_extract(body,'$.surface.origin')='human'`,
    decoded the way `get_events` does it, working without loading the session.
  - Pure `crates/server/src/title.rs::session_title`:
    - join text blocks with " ", take the first non-blank line, trim it
    - cap at `SESSION_TITLE_MAX_CHARS` on a character boundary, with a provenance comment
    - image-only → `None`; a failed read → `None`, never an error
  - Fill it in at `finish_summary` (store.rs:440) and the three dispatch sites (create :3963,
    resume :3221, list :3279).
  - PROTOCOL 22→23, pin tests in the existing historical-record pattern, and 5 tui/cli
    test-literal lines.
  - Tests: title.rs table; store (unloaded session, origin filter, JSON path pinned against a
    real event); dispatch (create → None; list and resume carry it; survives a restart).
- **T2 Tokens, fonts, icons** (owns `web/src/index.css`, `main.tsx`, `index.html`,
  `package.json`/lock, `check_boundaries.py` WEB rows, `ui/icons.ts`, `ui/theme.ts` labels,
  `SettingsSheet` labels).
  - The token table above: light on `:root`; dark in both the media query and
    `[data-theme=dark]`; heat/steel kept as deprecated aliases.
  - `drag-region`/`no-drag` utilities that emit both `app-region` and `-webkit-app-region`.
  - A color-scheme meta tag.
  - Remove `@fontsource` ×3 and add `lucide-react`.
  - New `ui/tokens.test.ts`: parses the CSS and checks that both themes define the same names,
    the two dark blocks are identical, and the D11 contrast floors hold.
- **T1b Web prerequisites** (after the coordinator regenerates ts-rs).
  - The 7 forced TypeScript `title: null` literals.
  - `projection/title.ts`, using the same cases as `title.rs`. `rosterRowFromEvent` fills a
    missing title from the first human message and never overwrites a server value.
  - `set_mode` gets an optional `target` (reducer.ts:816/3332).
  - (The `runtime/` tick was dropped; see D9.)

**Batch B: surfaces.** T3 first, then T4 ∥ T5 ∥ T6 ∥ T7 ∥ T7b ∥ T8, then T9.
- **T3 App shell.**
  - `App.tsx` grid: Bench closed by default (line 329 `?? false`), sidebar hide/show, the
    collapsed-header spacer.
  - New `ui/Header.tsx`: title; subtitle `cwd · <conn>`; a status chip only when not idle,
    carrying `data-session-status`; the Bench icon `[data-bench-toggle]`; the ⋯ menu.
  - New `ui/Menu.tsx` with a pure `menuModel.ts` and tests: Transcript/Trace radio, Status,
    Shortcuts, Settings.
  - Delete `StatusBar.tsx` and move its tests.
  - Add the new optional props to the Sidebar, Transcript and Composer interfaces, so later
    tasks never touch `App.tsx`.
- **T4 Sidebar.** `Sidebar.tsx` plus a pure `sessionCard.ts` with tests: card model, compact
  age, child counts, "Working Nm", monogram, search filter, Settled split. Today's seq, turns
  and model facts move into the card's tooltip.
- **T5 Transcript.** `Transcript.tsx`, `ToolCard.tsx`, plus pure `workGroups.ts` (runs,
  auto-open rules, verb labels, "Thinking…" condition) and `agentMessage.ts` (header parse), all
  with tests. Also the blue bubble and plain prose.
  - A work row's label is one phrase per kind of work, in order of first appearance, joined with
    ", ". Each phrase is `one` or `many` by how many calls share it, and the tense belongs to the
    whole group: past once no call is running, present participle while any is.

    | Tools | Past (one / many) | Running (one / many) |
    |---|---|---|
    | `read` | "Read a file" / "Read files" | "Reading a file" / "Reading files" |
    | `write`, `edit` | "Edited a file" / "Edited files" | "Editing a file" / "Editing files" |
    | `bash` | "Ran a command" / "Ran commands" | "Running a command" / "Running commands" |
    | `grep`, `glob` | "Searched" | "Searching" |
    | `todo` | "Updated the plan" | "Updating the plan" |
    | `memory` | "Updated memory" | "Updating memory" |
    | `mcp_search`, `mcp_call` | "Used an MCP tool" / "Used MCP tools" | "Using an MCP tool" / "Using MCP tools" |
    | any other tool | "Used {name}" / "Used tools" | "Using {name}" / "Using tools" |

    (Corrected in review B2, 2026-10-01. The plan first listed "Used skills" and "Called MCP
    tools"; a skill is a note, not a tool card, so it never joins a work row.)
- **T6 Composer.**
  - The composer card.
  - `+` attach.
  - `ModelChip` becomes a picker showing the monogram.
  - `ModeChip` becomes a dropdown: `menuitemradio`, keeping `data-mode`, `data-mode-pending`
    and `title`.
  - Pure `ring.ts` for the context ring.
  - Round Send/Steer, plus the red `StopButton`, which keeps the "stop" name.
  - `SkillMenu` and the `ApprovalTakeover` card restyle; keys unchanged.
  - The `tables.ts:110` text.
- **T7 Bench + overlays.** BenchPanel and `bench/`, TodoPanel, DiffPanel, StatusPopover, the
  sheets, banners, EmptyState, and Markdown, keeping its pinned class names.
- **T7b Trace.** The four Trace components plus `traceLanes`, with the heat/steel classes
  renamed and its tests updated.
- **T8 Electron.**
  - New pure `electron/src/chrome.js` with node tests: `titleBarStyle:"hiddenInset"`,
    `trafficLightPosition:{x:16,y:16}`, `titleBarOverlay:true`, and a `backgroundColor` from
    `nativeTheme`.
  - `window.js` uses it.
  - `failure.js` gets a drag strip.
  - A boundary rule forbidding `windowControlsOverlay` (the JS API) in `web/src`, so only the
    CSS env vars are ever used.
  - Amend `electron-shell.md` §1.3/§5.2 and `mac-app.md` §3.4: CSS env vars and `app-region`
    are web standards, not shell→page channels.
- **T9 E2E.** Add `helpers.ts` functions `selectView`, `openPanel`, `openBench` and
  `chooseMode`. Update trace.spec (:129-148, :227, :439), permission-modes.spec (6 click sites,
  about 7 text checks), todo.spec:78, and screenshots.spec. The screenshots spec captures light
  and dark, including the Bench, agent card, tool groups and trace.

**Closure.** T10 deletes the deprecated aliases once grep shows none left, writes the Result
section of the plan doc and a CLAUDE.md entry (PROTOCOL 23, zero new crates, +1 npm dep, −3
font deps), and lists follow-ups: the app icon, live child counts for unopened sessions, and a
TUI title display.

## Result — closure

Measured at `0dbb040` unless a line says otherwise.

**Shipped.**
- T0 docs: this plan, the supersession lines, the `ui/README.md` theming section. `7846496`,
  after the formatting-only `c58fae5`.
- T1 + T1b title: `SessionSummary.title` from the first human prompt, and the web side that fills
  it. `2a98472`.
- T2 token layer, system fonts, lucide icons. `87959fe`.
- T3 shell: header, ⋯ menu, hidden Bench inspector. `57462ee`.
- T4 sidebar: session cards, search, live / idle / Settled groups. `62a93e4`.
- T5 transcript: blue bubbles, work rows, agent-message cards, "Thinking…". `5674735`.
- T6 composer: card, model and permission pickers, context ring, round send / stop. `4877045`.
- T7 Bench, popovers, banners and Markdown in the new look. `9e9d473`.
- T7b Trace view off the heat/steel palette. `9b5de08`.
- T8 Electron: hidden-inset title bar, traffic lights in the sidebar, page stays host-unaware.
  `455f325`.
- T9 e2e specs on the new contracts; screenshots in light and dark. `f33b493`.
- Review A: the title skips image-only prompts and uses `events_kind` (`a8c0f17`); per-role
  contrast floors, pinned token values and the lucide-only rule (`5700372`).
- Review B and polish, including the safety fix below. `0dbb040`.
- T10 closure (the commit that carries this section): `--heat`, `--heat-core`, `--steel` and
  `.strata-band` deleted; two dead exports and the stale `StatusBar` / `HeatGauge` / moved-symbol
  comments cleaned up; no "+0 -0" beside an empty Changes list; the Electron chrome figures moved
  into `constants.js`; the boundary-script tests fixed and extended.

**Version deltas.**
- `protocol::PROTOCOL_VERSION` 22 → 23 (`SessionSummary.title`). `events::SCHEMA_VERSION` +0,
  `server::DB_SCHEMA_VERSION` +0, `Request` methods +0, `Response` variants +0, zero new crates.
- npm dependencies: +1 (`lucide-react` 0.564.0), −3 (the `@fontsource` packages).
- Forced test-literal lines (struct-literal exhaustiveness): `tui` +4, `cli` +1, and +1 in
  `protocol`'s own test helper.
- One clippy exception: `#[allow(clippy::large_enum_variant)]` on `AppEvent`, because `title`
  grew `ServerMessage`. It is the repo's first.

**Measured.**
- Full Playwright run: 74 passed, 1 skipped.
- Web unit tests: 2081 at `0dbb040`, 2079 after closure (three alias pins and one retired
  constant gone, two zero-delta figure tests added).
- Contrast floors (D11) hold in both themes. The tightest margin is faint text on the selected
  card in light, 2.03 against a floor of 2.0; next is muted text on the selected card, 3.59
  against 3.5.
- Electron chrome, driven through Playwright `_electron`: the Window Controls Overlay is active on
  macOS, the controls rect is `x=92, h=46`, no interactive element sits under the traffic lights
  with the sidebar shown or hidden, and the drag strips are 44px.
- Gatekeeper root cause: Developer Tools needed `com.anthropic.claude-code`, not only "Claude".
  Once it was added, gates went from about 50 minutes to seconds.

**Amended during execution.**
- No runtime tick: "Working Nm" reads the clock through `useNowMs` and advances on re-render (D9).
  The plan first proposed a 30-second tick.
- Type re-measured against the screenshot, traffic lights as the ruler: body 15 → 13px, header
  52 → 44px.
- Light `--text-muted`, `--good` and `--text-faint` deepened to meet the D11 floors (`#808080` →
  `#737373`, `#34C759` → `#1F7A34`, `#A8A8A8` → `#9E9E9E`).
- The safety fix, found by the T4 agent: the approval card's `a` / `A` / `d` / Escape keys were
  decided whatever the event target, so typing "A" into the sidebar search answered a pending
  approval with allow-always. They now skip editable targets (`0dbb040`).
- Review B2 (2026-10-01), the contrast and keyboard half:
  - Text on a tint or the selected fill is body ink, with the role colour as a dot, an icon or an
    edge (D11), and `tokens.test.ts` holds body ink to 4.5:1 on all three tints. Prose links are
    underlined again. The approval card follows the rule: its two honesty notes are body ink on
    the 3px danger edge, and Deny's hover is a danger border, not a tint behind its danger ink.
  - The agent-message split trusts a later header only for a known, unused `task`-card child (D7).
  - The delete confirm moves focus to "cancel". The model menu takes focus on open and answers
    the arrow keys, Home and End. The header's status region and the offline banner's are always
    mounted (empty when there is nothing to say), so a change of status is announced.
  - `--tint-heat` and `SESSION_STATUS_COLOR`, both without a consumer, are deleted.
- Review B (2026-10-01), the approval card's keys:
  - **Arming.** The single-key decisions (`a`, `Shift+A`, `d`, Escape) answer only after 1000 ms
    with no keydown, counted from the card appearing and from the last key of any kind. The figure
    is Firefox's `security.dialog_enable_delay` (`KEY_ARM_DELAY_MS`, in `constants.ts`). Clicks are
    never gated.
  - The composer's draft survives a takeover: `App` keeps it in a store, so a steer typed before an
    approval arrived is still there when the composer comes back.
  - Escape closes an open panel, sheet or menu before it can deny. One Escape closes one layer.
  - Electron's Approve items click `[data-approval-decision]` instead of sending keys, so they work
    with a text field focused and inside the quiet second. The old key-sending code is deleted.
  - **Ruling (coordinator): the arming e2e waits on the page's own `performance.now()` passing the
    threshold. This is a condition on a specced threshold, not a blind sleep, so it is acceptable
    under web-client-plan Constraint 23.**

**Owed, none of it claimed.**
- The packaged `.app` rebuild and smoke (`npm --prefix electron run dist`, the maintainer's).
- An OS-level visual check of the traffic lights (the smoke had no Screen Recording permission).
- Electron dark mode under a real dark OS: flipping `nativeTheme.themeSource` in the smoke did not
  change `prefers-color-scheme`.
- The agent-message screenshot state: no fixture detaches a background child.
- The steer caption (it needs a projection field).
- The em-dash "not plain ASCII" warning noise on task results.
- Live child counts for sessions this window never opened.
- A new app icon.
- A TUI title display (the plan's own follow-up; `crates/tui` took only the test-literal lines).
- The sandbox test that needs macOS Dark mode (its own chip).
- A forged child-result header that names a *real, unused* sibling id still splits an agent
  message into a second card (D7). Closing that needs the server to mark the joins it writes.

## Risks

- **Window Controls Overlay with a custom `trafficLightPosition` is unproven on macOS.**
  t3code uses the overlay only on Windows and Linux.
  - The layout is robust either way: the sidebar's top-left is empty, so `env()` matters only
    for the collapsed header.
  - Measure `getTitlebarAreaRect()` in the hand-smoke from DevTools. If it misbehaves, drop
    `titleBarOverlay` and use a fixed 72px spacer in the collapsed header.
- **The protocol bump strands running daemons and the installed binary**, because the client
  refuses a version mismatch. Rebuild `web/dist` before `cargo build`, smoke with a fresh
  `HEPH_STATE_DIR`, run `sh install.sh` at closure, and tell the user to restart their daemons.
- **Parallel agents share one working tree.** They own disjoint files, scope their gates, and
  the coordinator's batch gate is the truth.
- **Gatekeeper first-exec stall** of about 10 min on fresh binaries spawned from Claude.app.
  Run the gates in the background and never kill them (memory).
- **Fidelity vs. contrast** (D11), and **child counts lag** for sessions this window never
  opened (D9). Both are stated rather than hidden.

## Verification

1. **After T1** (coordinator, background, one log):
   - `HEPH_UPDATE_TS_BINDINGS=1 cargo test -p hephaestus-protocol --test ts_bindings`
   - `cargo nextest run -p hephaestus-protocol -p hephaestus-server -p hephaestus-tui -p
     hephaestus-cli -p hephaestus-gateway`
   - scoped clippy
2. **End of batch A:**
   - `cargo nextest run --workspace`
   - `npm --prefix web run check && python3 scripts/check_boundaries.py && npm --prefix web run build`
   - `npm --prefix web run e2e`, once and alone. It must be green, since no layout has changed
     yet.
   - Opus review, then commit.
3. **End of batch B:**
   - the web gate as above
   - `npm --prefix electron run check && npm --prefix electron run test`
   - Opus code + visual review
   - full Playwright once; rerun failing files only, then the full suite once more
   - `npm --prefix electron run e2e` with `HEPHAESTUS_BIN` set
   - commit
4. **Screenshots.** Run screenshots.spec at 1440×900 in light and dark, then read each PNG
   beside the target. Check:
   - card anatomy, selected fill, Settled group, search
   - blue bubble, tool-group rows, red agent card, "Thinking…"
   - composer pickers, context ring, round red stop, the approval card
   - Fix and re-shoot until it matches.
5. **Hand-smoke of the real app.**
   - `cargo build -p hephaestus-cli`, then in a scratch git repo run
     `electron/node_modules/.bin/electron <repo>/electron` with `HEPHAESTUS_BIN` set, using a
     real provider (Ollama).
   - Check:
     - traffic lights align with the sidebar strip; window drag and double-click-to-zoom work
     - ⌘B Bench and the ⋯ menu
     - Settings light/dark
     - a live turn with tool groups
     - an approval
     - a background subagent producing an Agent message
     - the title appearing on a new card
   - Screenshot each state and read the PNGs before any handover.
6. **Packaged `.app`.** `npm --prefix electron run dist` is maintainer-only (CLAUDE.md), so ask
   the user to run it or to approve me running it once. Repeat step 5's checklist in light and
   dark, then run `sh install.sh` and hand over with before/after screenshots.
