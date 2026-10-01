# Hephaestus web client — the product pass ("The Ledger and the Forge")

> **Superseded 2026-10-01** by [ui-mac-native-plan.md](ui-mac-native-plan.md): the "Ledger and
> the Forge" token table and the heat/steel rule below are historical. The architecture they sat
> on (one semantic token layer themed twice, no raw hex) still holds.

Status: drafted 2026-09-03 by the coordinator under the maintainer's standing order ("The
current UI is far away from what I need. We need something unique, cool"); supersedes the
visual identity half of [ui-redesign-plan.md](ui-redesign-plan.md) (approved 2026-08-30); keeps
its architecture (one semantic token layer themed twice, no raw hex, semantic utilities only).
**Landed 2026-09-03** — U1 `666c5e2`, U3 `c5ee5bf`, U4 `684ce75`, U2 `476bbfc`, closer `5b81857`,
plus a same-evening fix-up pass `8bda748` — and reviewed by the coordinator against the installed
binary; the [review record](#coordinators-review-2026-09-03-evening) is below. **Maintainer
review still requested** — the direction was a proposal made under delegated authority, and the
maintainer may redirect it; the one open protocol question the review below raises is a flag for
that review, not a decision taken in its place.

## What it is, for whom, doing what

An event-sourced coding-agent harness. The user is a single developer who watches an agent work
in their repo. The page's one job: make the agent's work legible as it happens — what it is
doing, what it changed, how much room it has left — without the user reading logs.

## Where the current UI fails the brief

Warm cream page, high-contrast serif display, terracotta accent: the first of the three
AI-default looks (see Self-critique below). It reads as a document, not an instrument. Nothing
on screen says "event log", "forge", or "pressure" — the system's own ideas.

## The direction

The transcript IS the event log made visible, and the context budget IS heat.

### Signature (the one memorable thing)

1. **The seq rail** — a thin vertical spine at the left edge of the transcript column. Every
   event is a tick (`data-seq={item.seq}`, shown in mono on hover); tool cards hang off the rail
   at their step. A compaction folds the covered segment into a pleated *strata* band — the
   existing `data-chat-kind="compacted"` item becomes that band, so history visibly compresses
   instead of scrolling away. The current/in-flight tick carries `data-live="true"` and glows.
2. **The heat gauge** — in the composer's status strip: `data-heat-gauge`, a horizontal bar
   whose fill is `body_tokens / body_budget` when a context window is configured.
   `data-heat-state` takes one of `cold | warm | hot | quenched | unknown`: cool steel while
   idle (`cold`/`warm`), heating through orange to white-hot as the preventive threshold nears
   (`hot`), a visible drop with the fold animation when a compaction lands (`quenched`), and — no
   window configured — a dashed outline reading "no window" (`unknown`). Honesty as UI: the gauge
   never guesses a budget it wasn't given.

### Palette

Dark = identity ("iron at night"), light = twin ("workbench daylight"). Both themes keep
`--accent` as an alias of `--heat` so existing components keep compiling, and add the new
`--steel` role. Rule that keeps the two accents from muddling: **heat means happening/do, steel
means where/what.**

| Role | Dark ("iron at night") | Light ("workbench daylight") |
|---|---|---|
| `--surface-page` | `#1c2126` (graphite — deliberately not near-black) | `#efece6` |
| `--surface-card` | `#232a30` | `#f7f5f0` |
| `--surface-well` | `#2b3339` | `#e6e2da` |
| `--text-body` | `#e6eaee` | `#1f2428` |
| `--text-strong` | `#f7f9fb` | `#1f2428` |
| `--text-muted` | `#8d98a4` | `#6b7480` |
| `--heat` | `#ff7a1a` (incandescent; live activity + primary action ONLY) | `#d9531e` |
| `--heat-core` | `#ffd6a5` | `#ffb37a` |
| `--steel` | `#6fa8dc` (structure, links, seq numbers, idle affordances ONLY) | `#3d6f9e` |
| `--good` | `#5fbf9f` (verdigris — copper patina) | `#2e8b6e` |
| `--bad` | `#e5533d` (ember) | `#b3402e` |
| `--rule` | `#2f3841` | `#d9d3c8` |
| `--rule-strong` | `#3f4a55` | `#b9b1a4` |
| `--tint-accent` (`--tint-heat`) | `color-mix(in srgb, var(--heat) 12%, var(--surface-card))` | same formula, light card |
| `--tint-good` | `color-mix(in srgb, var(--good) 14%, var(--surface-card))` | same formula, light card |
| `--tint-bad` | `color-mix(in srgb, var(--bad) 14%, var(--surface-card))` | same formula, light card |
| `--tint-steel` | `color-mix(in srgb, var(--steel) 14%, var(--surface-card))` | same formula, light card |
| `--accent` | alias of `--heat` | alias of `--heat` |
| `--btn-primary-bg/-fg/-border` | `--heat` / `#1c2126` / `--heat` | `--heat` / `#efece6` / `--heat` |
| `--font-display` | `"Bricolage Grotesque Variable", ui-sans-serif, sans-serif` | same |
| `--font-body` | `"IBM Plex Sans", ui-sans-serif, sans-serif` | same |
| `--font-label` | `"IBM Plex Mono", ui-monospace, monospace` | same |
| `--radius-card` | `8px` | `8px` |
| `--radius-control` | `6px` | `6px` |
| `--radius-chip` | `4px` | `4px` |

`--tint-*` are derived via `color-mix()` against each theme's own `--surface-card`, not hard-coded
per theme, so the mix stays correct if a card value is retuned later.

*Amended 2026-09-04, observability-plan.md Task 2 (CSS) and Task 10 (this table) —
[observability.md](../design/observability.md) §12 Amendment 4. `--tint-steel` is the fourth tint
and the first one derived from a **structure** role rather than a status role. It exists so the
trace timeline's Model lane can follow the binding "state is tint, not fill" convention without
forcing an amendment to the heat/steel rule above: a settled model span is structure, not something
happening, so tinting it with `--heat` would have been a rule violation and filling it with
`--steel` would have been a convention violation. Same 14% mix, same
derived-against-this-theme's-own-card rule, so it needs no per-theme hex — which is why this row's
right-hand column reads like `--tint-good`'s and `--tint-bad`'s. Because this table is binding
value for value, adding a token to it is an amendment and not an implementation detail.*

### Type

- Display: **Bricolage Grotesque** (`@fontsource-variable/bricolage-grotesque`) — optical-size
  variable, characterful at 28–40px for session titles and gauge numbers; weight 600–700.
- Body: **IBM Plex Sans** (`@fontsource/ibm-plex-sans` 400/500/600).
- Label/mono: **IBM Plex Mono** (`@fontsource/ibm-plex-mono` 400/500) — seq numbers, eyebrows,
  tool indexes (`01 — BASH`), gauge readout; tabular figures.

All three are self-hosted (the daemon serves offline; no runtime Google Fonts request), imported
from `web/src/main.tsx`, and added to `WEB_EXTERNAL` in `scripts/check_boundaries.py` in the same
commit that adds them to `package.json` — the check fails otherwise, by design.

### Layout

A layout change is now allowed — the 08-30 plan's layout non-goal is lifted for this pass.

```
┌ sessions ┬──────────── transcript ──────────────┬── bench ───────┐
│ ledger   │ ▍ ┃ you: …                            │ PLAN  3/7 done │
│ rows:    │ ▍ ┃ 01 — READ  ✓ 1ms  src/lib.rs      │ CHANGES  +3 −1 │
│ name     │ ▍ ┃ 02 — BASH  ● running… (heat glow) │ SKILLS  4      │
│ seq a–b  │ ▍╱╲╱╲ compacted — 9 tool outputs …   │ MCP  fs ✓ db ✕ │
│ model    │ ▍ ┃ agent prose …                     │ CHILDREN  1 ●  │
├──────────┴──────────────────────────────────────┴────────────────┤
│ [ heat gauge ████████░░░░ 71% · 200k ] [ model ▾ ]   composer  ⏎ │
└──────────────────────────────────────────────────────────────────┘
```

- **Sidebar** (left, 232px): sessions as ledger rows — name, `seq 0–1,204`, turn count, model
  chip; children indented with "child of".
- **Transcript** (center): the seq rail, 20px wide, at the left edge of the column; cards hang at
  `x + 24`.
- **Bench** (right, 280px, collapsible): stacked instrument panels — Plan (existing `TodoPanel`,
  restyled), Changes (turn/diff summary, opens `DiffPanel`), Skills (from `skill/list`: listed +
  skipped with reasons), MCP (server rows with status sentences), Children.

Breakpoints: below **1100px** the bench collapses into a toggle; below **720px** the sidebar
becomes a sheet.

### Motion

Heat glow on the live tick — 2s ease-in-out pulse, `prefers-reduced-motion` collapses it to
static. The strata fold when a compaction lands — 300ms. The gauge's quench drop — 300ms.
Nothing else moves.

### Copy

Sentence case. Verbs name outcomes: "Send", "Stop", "Compact now", "Watch child". Empty bench
panels say what would fill them — e.g. "No plan yet — the agent writes one with the todo tool."

**A chip names the state it is in, not the action it performs.** *(Proposed 2026-09-20 by
[docs/design/permission-modes.md](../design/permission-modes.md) §12.1 and applied here by
permission-modes-plan.md Amendment 8 — flagged as **newly proposed**, not cited as a rule that was
already here: this section carried four sentences and no naming rule for chips, checked rather than
assumed.)* It is derived from the two chips that existed when it was written — the model chip names
the model, the heat gauge names the heat — and the mode chip is the first one built to it: it reads
`ask` or `plan`, never "Switch to plan". The one qualifier the rule permits is a pending state the
user cannot otherwise see, which is why `plan · next turn` is a state name and not an action.

## Self-critique against the AI defaults

- **Not cream + serif + terracotta** — the current look, dropped wholesale; that combination is
  the first AI-default (the "warm document" look) and is exactly what the maintainer rejected.
- **Not near-black + one neon** — the second AI-default. The page is mid graphite, not near-black;
  the warm accent (`--heat`) is semantically rationed to activity only, a second cool accent
  (`--steel`) carries structure, and status hues (`--good`/`--bad`) are patina tones, not RGB
  primaries.
- **Not broadsheet hairlines** — the third AI-default. Rules are soft (`--rule`/`--rule-strong`,
  never a stark 1px-black line), cards are raised with `--radius-card` 8px, control radii step
  down 8/6/4.
- **Risk taken and justified**: two accents plus a literal gauge is more mechanism than a typical
  chat UI carries. It is justified by the subject itself — a forge has heat and iron; an
  event-sourced harness has a sequence number and a budget. Both signature elements map onto
  data the client already has (`Seq`, `MetricSample::Tokens`), not decoration invented for its
  own sake.

## What the heat gauge reads

The gauge's fill is `body_tokens / body_budget`, sourced from the session's compaction
readiness. The web client already sees `MetricSample::Tokens` on the event stream
(`crates/events/src/metrics.rs`), so `body_tokens` is available today. `body_budget` — the
configured context window — is **not** currently on the wire: `SessionConfig`'s window lives
server-side and is not one of the fields a client-visible metric or response carries.

**Closed, not open — this landed** (ctx-window-plan.md Tasks 1-5, this batch): `body_budget`
IS on the wire now, as `SessionSummary.context_window: Option<u32>`
(`crates/protocol/src/response.rs`), riding the three existing summary-carrying `Response`
variants (`SessionCreated`, `SessionResumed`, `Sessions`) rather than a new one.
`PROTOCOL_VERSION` moved by the usual one bump, 17 → 18. `ui/App.tsx`'s comment at (what were)
lines 426-430 carries the same correction in code — `bodyBudget` is no longer hard-`null`.
`null` remains the ordinary, honest answer for any session on a model whose window is
unconfigured or undiscovered, so the gauge still shows `data-heat-state="unknown"` for those
sessions — that is the honest reading, not a placeholder either way.

## Tasks

Each task gates with `npm --prefix web run check` and `python3 scripts/check_boundaries.py`.
Web-only work: no cargo command of any kind, except the one raised-not-assumed protocol question
above, which if approved is its own small change outside these tasks' file ownership.

- **U1 — tokens + fonts**. Files: `web/src/index.css` (token rewrite per the palette table
  above), `web/src/main.tsx` (font imports), `web/package.json` (+lock, the three `@fontsource*`
  packages), `scripts/check_boundaries.py` (`WEB_EXTERNAL` additions), `web/src/ui/README.md`
  (token-usage rules updated for `--steel`/`--heat*`). Keep every existing utility name working
  (`--accent` stays a valid alias).
- **U2 — shell**. Files: `App.tsx` (three-column grid + bench collapse), `Sidebar.tsx` (ledger
  rows), `StatusBar.tsx`, `Composer.tsx`, `StatusPopover.tsx` (the heat gauge and its
  `data-heat-gauge`/`data-heat-state` markup).
- **U3 — transcript**. Files: `Transcript.tsx` (the seq rail, `data-seq`/`data-live`, the strata
  band on `data-chat-kind="compacted"`, tool cards on the rail), `ToolCard.tsx`,
  `web/src/projection/chat.ts` (add `seq` to `ChatItem` where a variant doesn't already carry
  one).
- **U4 — bench panels**. Files: `TodoPanel.tsx` (restyle into the Plan panel), new
  `BenchPanel.tsx` hosting Plan/Changes/Skills/MCP/Children as one stacked instrument group.
- **U5 — coordinator close**. Both-theme Playwright screenshots of every surface against the
  scripted daemon's plans — the compaction-fires, todo-turns plans that exist today, and the
  skills/mcp/subagent plans once they exist — fix what the screenshots show, add a
  `docs/design/web-client.md` visual-identity pointer to this file, commit, `sh install.sh`, and
  an in-product review before handoff. Gate: `npm --prefix web run check`,
  `python3 scripts/check_boundaries.py`, plus `npm run e2e`.

## Coordinator's review (2026-09-03, evening)

Reviewed the installed binary (`hephaestus gui`) in the Browser pane, in both themes, against a
live local model (Ollama `qwen3.8:27b-mlx`) running a real `bash` tool call, at 1440px wide,
1000×700 (the bench collapses to a BENCH toggle) and 600×800 (the sidebar becomes the SESSIONS
sheet).

**Verdict: the identity lands.** Graphite/heat/steel, heat rationed to the WORKING badge, the
live tick, and Send; the seq rail, thought eyebrows, the tinted tool card, the ledger row
(`seq 0–73 · 1 turn`), the bench's live SKILLS panel (listed + skipped, each with its frontmatter
reason), and the Settings sheet's new theme names all read as one instrument.

**Fix-ups found and landed the same evening, `8bda748`:**

- A submit could race a fresh session's first events — the running-turn capture failed and the
  user's own echo could land before `session_start`.
- The composer's focus ring read as an error state.
- The ledger's model chip truncated at 232px.
- The shortcut sheet and the `/` menu leaked the parity table's spec notes instead of plain help
  sentences.

**Recorded, not fixed:**

- The CHANGES figure prints `+? −? · 2 files changed, ? ?` when the diff's counts are unknown —
  it should say "binary."
- Send stays enabled during a turn (that is how steering works) without saying so.

**Protocol question, landed not raised** — restated from
["What the heat gauge reads"](#what-the-heat-gauge-reads) above: the gauge shipped
`data-heat-state="unknown"` ("no window") for every session because `SessionConfig`'s context
window was not on the wire. It now is (ctx-window-plan.md Tasks 1-5, `PROTOCOL_VERSION` 17 → 18,
this batch): `SessionSummary.context_window`, threaded onto `ui/App.tsx`'s `bodyBudget`. The
client already kept the latest token sample (`AppState.latestTokens`, landed in the closer commit
`5b81857`), so nothing else in the client needed to change for a real budget to light the gauge —
exactly as predicted here.

**Environment notes for the maintainer** — neither a client defect nor this pass's to fix: the
Browser pane's synthetic Enter does not reach React (the Send button works; Playwright's Enter
does); and the Gatekeeper first-launch stall returns when `cargo` is spawned from the Claude
desktop app — worth adding to Developer Tools.

## Non-goals

Rust changes (except none — see "What the heat gauge reads" above for the one field that may
need raising separately). TUI restyle — a separate question, not part of this pass. Theme-toggle
UI beyond the existing settings sheet.
