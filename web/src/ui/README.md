# `ui/`

Render. May import `wire/` (types only) and `projection/` (types only) for data shapes,
`runtime/` for the store's read+dispatch API only (not its internals), and `notported/` for the
shortcut sheet, per `web-client-plan.md` Global Constraint 14. Components never construct
transports, retry loops, or RPC clients — they subscribe and dispatch intents.

## Theming

The token table lives in `docs/plans/ui-product-pass.md` ("The Ledger and the Forge", binding,
value for value); the architecture — one semantic token layer themed twice — is inherited
unchanged from `docs/plans/ui-redesign-plan.md`'s Architecture section. The one semantic token
layer implementing it — dark "iron at night" on `:root`, light "workbench daylight" as its twin
— is `web/src/index.css`. Components use the semantic utilities only (`bg-surface-page`,
`bg-surface-card`, `bg-surface-well`, `text-body`, `text-strong`, `text-muted`, `text-accent`,
`text-heat`, `text-heat-core`, `text-steel`, `text-good`, `text-bad`, `border-rule`,
`border-rule-strong`, `bg-tint-accent`, `bg-tint-heat`, `bg-tint-good`, `bg-tint-bad`,
`bg-tint-steel`,
`font-display`, `font-body`, `font-label`, `rounded-card`, `rounded-control`, `rounded-chip`,
`tnum`, …) plus the non-utility tokens (`--btn-primary-*`, `--prose-align`, `--dur-*`/`--ease`)
via `var()`. **No raw hex in any TSX**, and no `forge-*`/`ember*`/`quench`/`status-*` alias in
new code — those were deprecated shims for the pre-redesign components and no longer exist.

### The heat/steel rule (binding — verbatim from the plan)

Two accents, kept from muddling by exactly one rule:

> **heat means happening/do. steel means where/what.**

`--heat` (aliased as `--accent` — see below) is incandescent: live activity (the seq rail's
in-flight tick, the heat gauge's fill) and the primary action (Send) ONLY. Never use it to mark
structure. `--steel` is cool: structure, links, seq numbers, idle affordances ONLY. Never use it
for something happening right now. `--heat-core` is heat's own white-hot centre — the gauge's
`hot` state and `--accent-hover`'s derivation both read toward it, nothing else.

### The tint formula

`--tint-accent` (`--tint-heat` is the same value under the plan table's other name for it),
`--tint-good`, `--tint-bad`, and `--tint-steel` are each
`color-mix(in srgb, var(--role) N%, var(--surface-card))` — derived against **this theme's own**
`--surface-card`, never a hard-coded per-theme hex, so the mix stays correct if a card value is
retuned later. State is tint, not fill: a running/notable block gets the tint as background plus
the full-strength role colour as its border.

`--tint-steel` (added 2026-09-04, observability.md §12 Amendment 4; the plan table's row is the
binding one) is `color-mix(in srgb, var(--steel) 14%, var(--surface-card))` — the same 14% as
`--tint-good`/`--tint-bad` — and is the first tint derived from a **structure** role rather than a
status role. It exists for the trace timeline's settled spans (`ui/TraceTimeline.tsx`): a finished
model or tool bar is structure, not something happening, so `--heat` would break the heat/steel
rule above and a solid `--steel` fill would break "state is tint, not fill". Reach for it wherever
a block needs to read as steel-coloured *state* rather than a steel-coloured *edge*; `--heat` stays
rationed to the one live span.

### What `--accent` means now

`--accent` is an **alias of `--heat`** (`--accent: var(--heat)`), kept so every pre-existing
`bg-accent`/`text-accent`/`border-accent`/`var(--accent)` use in the codebase keeps resolving
unchanged. Reach for `--heat` by name in new code that is specifically about the signature
elements (the seq rail, the gauge); `--accent` remains correct for the primary action (Send,
`--btn-primary-*`) and anywhere the pre-U1 components already used it. Do not use `--accent` for
structure — that is what `--steel` is for.

Floating/overlaid panels (`StatusPopover.tsx`, `SettingsSheet.tsx`, `ShortcutSheet.tsx`,
`ModelChip.tsx`'s dropdown) use `bg-surface-page`, never `bg-surface-card`: `--surface-card` is a
filled colour in both themes now, but the page surface still reads as the more neutral base for
a panel floating over the transcript, and keeping the existing convention avoids a visible card
outline nested inside a card outline.
