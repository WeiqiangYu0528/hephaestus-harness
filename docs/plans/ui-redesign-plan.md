# Web client UI redesign — Claude Dark + Classical twin

Status: **approved 2026-08-30** (maintainer ruling, this file is the plan of record).

**Visual identity superseded 2026-09-03 by [ui-product-pass.md](ui-product-pass.md); the
architecture section below (one token layer themed twice, no raw hex) remains binding.**

Ruling: the web client's visual identity is **Claude Dark** (dark, default) with
**Classical** as its **light twin**. Both source systems live in the repo root, dropped in
by the maintainer: `Claude Dark Design System/` and `Classical/`. Their `readme.md` +
`tokens/*.css` / `styles.css` are the **source of truth for every value** — nothing in this
redesign invents a color, font, radius, or duration those files already carry.

The maintainer's three criteria, binding on every task:

1. **Highly aesthetic** — faithful to the two systems, not a diluted average of them.
2. **Easy to use** — nothing loses affordance in the restyle; error/status states get
   *more* legible, never less.
3. **Maintainable** — one semantic token layer, themed twice; components reference
   semantic utilities only. No raw hex in any `.tsx` after this lands.

## Architecture (the maintainability answer)

One semantic-role token layer in `web/src/index.css`, defined twice:

- `:root` (dark — the identity and the default) carries Claude Dark's values verbatim.
- `@media (prefers-color-scheme: light)` + a `[data-theme="light"]`/`[data-theme="dark"]`
  override pair carry Classical's values (override attribute wins over media query, both
  directions — no toggle UI in this plan; the attribute is the seam a later `/theme`
  command uses).

Semantic roles (CSS custom properties; Tailwind v4 `@theme` maps each to utilities so
components write `bg-surface-card text-body border-rule` etc.):

| Role | Claude Dark (`:root`) | Classical (light) |
|---|---|---|
| `--surface-page` | `#131210` | `#f3f2f2` |
| `--surface-card` | `#1A1917` | `transparent` (Classical cards are bordered, unfilled) |
| `--surface-well` | `#1E1C19` | `#eae9e9` |
| `--text-body` | `#E7E3DA` | `#201f1d` |
| `--text-strong` | `#F5F2EB` | `#201f1d` (weight does the work in light) |
| `--text-muted` | `#A29B8F` | `color-mix(in srgb, #201f1d 55%, transparent)` |
| `--accent` | `#E08A5E` | `#b68235` |
| `--accent-hover` | `#F0A47C` | `#a06f24` |
| `--good` | `#B3BE7A` | `#7d5411` (accent-700 — Classical is mono; status stays in the ramp) |
| `--bad` | `#E08585` | `#8C3B2E` (deliberate small extension: Classical defines no failure hue; deep madder, used as stroke/text only, never fill) |
| `--rule` | `#2C2A26` | `color-mix(in srgb, #201f1d 16%, transparent)` |
| `--rule-strong` | `#423E38` | `color-mix(in srgb, #201f1d 45%, transparent)` |
| `--tint-accent` | `color-mix(in srgb, var(--accent) 12%, #1A1917)` | `#fff3e4` (accent-100) |
| `--tint-good` | `color-mix(in srgb, var(--good) 14%, #1A1917)` | `#fff3e4` (mono palette: same as accent tint) |
| `--tint-bad` | `color-mix(in srgb, var(--bad) 14%, #1A1917)` | `color-mix(in srgb, #8C3B2E 10%, transparent)` |
| `--font-display` | `"Source Serif 4", ui-serif, Georgia, serif` | `"Cormorant Garamond", ui-serif, Georgia, serif` |
| `--font-body` | system sans stack | `"Lora", Georgia, serif` |
| `--font-label` | system mono stack (both themes) | same |
| `--radius-card` | `8px` | `4px` |
| `--radius-control` | `6px` | `4px` |
| `--radius-chip` | `4px` | `2px` |
| `--prose-align` | `start` | `justify` (Classical justifies body copy) |

Per-theme *structural* variation is expressed through tokens, not conditionals in TSX —
e.g. the Send button reads `--btn-primary-bg/-fg/-border`: dark = solid terracotta on
`#131210` text; light = transparent with gold border and gold text (Classical never fills
a button). Focus is `:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px }`
globally; `::selection` per system; `prefers-reduced-motion` collapses durations
(Claude Dark motion: 150ms hover / 200ms state / 300ms reveals, plain `ease`, nothing
scales or lifts on hover).

Approved mockups (visual acceptance targets, committed under
`docs/design/ui-redesign-mockups/`): `ClaudeDark.dc.html` and `Classical.dc.html` —
self-contained HTML, open in a browser. Match them.

**Fonts are self-hosted** (the daemon serves offline; no runtime Google Fonts request):
`@fontsource/source-serif-4` (400/600/700), `@fontsource/cormorant-garamond` (400/600),
`@fontsource/lora` (400/600 + italic 400), imported from `web/src/main.tsx`, added to
`WEB_EXTERNAL` dependencies in `scripts/check_boundaries.py` in the same commit.

## Design grammar (from the systems' readmes — binding)

- **Elevation is the rule, not the shadow.** 1px `--rule` borders separate surfaces; no
  drop shadows anywhere (Claude Dark reserves its single shadow for a floating toast).
- **State is tint, not fill** (dark): running tool block = `--tint-accent` bg +
  full-strength `--accent` border; success = `--tint-good` + `--good` border; failure =
  `--tint-bad` + `--bad` border. Light: state rides tags/strokes from the accent ramp.
- **Mono micro-labels**: eyebrows/badges/data values in `--font-label`, uppercase,
  tracking `.05em`–`.09em`; tool blocks carry two-digit indexes (`01 — BASH`).
- **Big numbers**: display-font bold with mono uppercase labels (dark); tabular figures
  (`font-feature-settings: 'tnum'`) wherever numbers stand as figures (both).
- **No emoji, no icon library.** Unicode glyphs only (▶ ✓ ✕ ⚠ ⌄ ·) — both systems agree.
- **The 3px accent left edge belongs to callouts/notices and nothing else** (Claude Dark).
- Sentence case everywhere; UPPERCASE only in mono micro-labels.

## Tasks

Layering: T1 lands first (everything depends on the tokens); T2/T3/T4 then run in
parallel with **disjoint file ownership**; T5 is the coordinator's gate + review.
Web-only work: agents run `npm --prefix web run check` (+ `run e2e` where noted) and
**no cargo command of any kind**.

- **T1 — Token foundation** *(blocks all others)*.
  Files: `web/src/index.css` (full rewrite to the table above; delete the forge/ember
  system), `web/package.json` (+lock), `web/src/main.tsx` (font imports),
  `scripts/check_boundaries.py` (`WEB_EXTERNAL` additions), `web/src/ui/README.md`
  (token-usage rules). Gate: `npm --prefix web run check`,
  `python3 scripts/check_boundaries.py`. Note: legacy `forge-*`/`ember` utilities may be
  kept as deprecated aliases mapping to semantic roles ONLY until T2–T4 land, then removed
  in T5; if kept, mark each with a `/* legacy: remove in T5 */` comment.
- **T2 — Shell**: `App.tsx`, `Sidebar.tsx(+test)`, `StatusBar.tsx(+test)`,
  `StatusPopover.tsx(+test)`, `ConnectionBanner.tsx(+test)`, `BuildStampBanner.tsx`.
  Sidebar sessions: dark = raised cards, active gets `--tint-accent` + accent border;
  light = hairline-separated rows, active gets a 2px gold left rule. Header: session name
  in `--font-display`; ready badge = tint-good pill (dark) / outlined tag (light).
- **T3 — Transcript**: `Transcript.tsx`, `ToolCard.tsx`. User turns right-aligned
  (raised card dark / outlined card light); agent prose `--font-body` with
  `text-align: var(--prose-align)`; thinking block = mono eyebrow `⌄ thought for Ns` +
  muted preview; tool blocks per the state-is-tint grammar with `01 — BASH` indexes,
  command in a `--surface-well` inset, stat numbers display-bold + mono labels.
- **T4 — Controls**: `Composer.tsx`, `ModelChip.tsx(+test)`, `StopButton.tsx`,
  `EmptyState.tsx`, `ShortcutSheet.tsx(+test)`, `ApprovalTakeover.tsx(+test)`.
  Send = `--btn-primary-*`; model chip = mono pill (999px radius both themes); entry
  notices/errors = callout with the 3px accent left edge; approval takeover keeps its
  armed/blocked semantics pixel-visible in both themes.
- **T5 — Coordinator close**: remove legacy aliases, `npm --prefix web run check` +
  `run e2e` + boundaries, both-theme Playwright screenshots against a real daemon, fix
  what the screenshots show, amend `docs/design/web-client.md` (visual identity section
  pointing here), commit, `sh install.sh`, final in-product review.

## Non-goals

Layout changes (command-center panes, diffs pane), ~~theme-toggle UI~~ (superseded 2026-08-30,
settings page added — see docs/design/web-client.md §6.5), Rust changes, new components. The
redesign restyles what exists; `web/src/runtime/` and `web/src/projection/` are untouched except
pre-existing in-flight fixes.
