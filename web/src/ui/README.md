# `ui/`

Render. May import `wire/` (types only) and `projection/` (types only) for data shapes,
`runtime/` for the store's read+dispatch API only (not its internals), and `notported/` for the
shortcut sheet, per `web-client-plan.md` Global Constraint 14. Components never construct
transports, retry loops, or RPC clients — they subscribe and dispatch intents.

## Theming

The token table lives in `docs/plans/ui-mac-native-plan.md` (binding, value for value). Light is
on `:root`; dark is its twin, repeated under `@media (prefers-color-scheme: dark)`
`:root:not([data-theme="light"])` and again under `:root[data-theme="dark"]` — `theme.ts` sets or
clears `data-theme` on `<html>` for the three settings states (system / light / dark). The one
semantic token layer implementing it is `web/src/index.css`.

Components use the semantic utilities only — the existing `bg-surface-page`, `bg-surface-card`,
`bg-surface-well`, `text-body`, `text-strong`, `text-muted`, `text-accent`, `border-rule`,
`border-rule-strong`, `bg-tint-*`, `font-*`, `rounded-card`, `rounded-control`, `rounded-chip`,
`tnum`, plus this pass's new `bg-surface-sidebar`, `bg-surface-selected`, `bg-surface-field`,
`text-faint`, `text-live`, `text-link`, `bg-danger`/`text-danger`, `bg-stop`, `bg-accent`. **No
raw hex in any TSX.**

### Colour roles (binding)

> **Colour roles (binding).** `--accent` (blue) is the user's own voice and the primary action:
> the user bubble, Send, the focus ring. `--live` is something happening right now: "Working
> Nm", running spinners. `--link` is navigation inside prose. `--danger` is failure and
> messages from other agents (the Agent-message card). `--stop` is the Stop control and nothing
> else. Structure is greyscale (`--text-muted`, `--text-faint`, `--rule`, the surfaces) and is
> never coloured. This replaces ui-product-pass.md's heat/steel rule.

`--heat` and `--steel` survive only as deprecated aliases — `--heat` → `--live`, `--steel` →
`--text-muted` — until T10 deletes them once no use remains. Reach for the roles above in any new
code; never the old names.

### The tint formula

`--tint-accent`, `--tint-good`, `--tint-bad`, and `--tint-steel` are each
`color-mix(in srgb, var(--role) N%, var(--surface-card))` — derived against **this theme's own**
`--surface-card`, never a hard-coded per-theme hex, so the mix stays correct if a card value is
retuned later. State is tint, not fill: a running/notable block gets the tint as background plus
the full-strength role colour as its border.

`--tint-steel` (added 2026-09-04, observability.md §12 Amendment 4) is
`color-mix(in srgb, var(--steel) 14%, var(--surface-card))` — the same 14% as
`--tint-good`/`--tint-bad` — and is the first tint derived from a **structure** role rather than a
status role. It exists for the trace timeline's settled spans (`ui/TraceTimeline.tsx`): a finished
model or tool bar is structure, not something happening, so a *live* role would break the
colour-roles split above, and a solid fill would break "state is tint, not fill". Reach for it
wherever a block needs to read as steel-coloured *state* rather than a steel-coloured *edge*.

Floating/overlaid panels (`StatusPopover.tsx`, `SettingsSheet.tsx`, `ShortcutSheet.tsx`,
`ModelChip.tsx`'s dropdown) use `bg-surface-page` with a `--rule` border and the popover shadow,
never `bg-surface-card`: the page surface reads as the more neutral base for a panel floating
over the transcript, and keeping the existing convention avoids a visible card outline nested
inside a card outline.

Fonts are system stacks only — `-apple-system`/SF Pro for text, `ui-monospace`/SF Mono for code.
No web fonts ship.

Icons come from `lucide-react`, imported **only** through `ui/icons.ts`.
