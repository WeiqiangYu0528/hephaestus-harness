# `ui/`

Render. May import `wire/` (types only) and `projection/` (types only) for data shapes,
`runtime/` for the store's read+dispatch API only (not its internals), and `notported/` for the
shortcut sheet, per `web-client-plan.md` Global Constraint 14. Components never construct
transports, retry loops, or RPC clients — they subscribe and dispatch intents.

## Theming

The token table lives in `docs/plans/ui-redesign-plan.md` (binding, value for value); the one
semantic token layer implementing it — Claude Dark on `:root`, Classical as the light twin —
is `web/src/index.css`. Components use the semantic utilities only (`bg-surface-page`,
`bg-surface-card`, `bg-surface-well`, `text-body`, `text-strong`, `text-muted`, `text-accent`,
`text-good`, `text-bad`, `border-rule`, `border-rule-strong`, `bg-tint-accent`, `bg-tint-good`,
`bg-tint-bad`, `font-display`, `font-body`, `font-label`, `rounded-card`, `rounded-control`,
`rounded-chip`, …) plus the non-utility tokens (`--btn-primary-*`, `--prose-align`,
`--dur-*`/`--ease`) via `var()`. **No raw hex in any TSX**, and no `forge-*`/`ember*`/`quench`/
`status-*` alias in new code — those are deprecated shims for the pre-redesign components and
are removed in T5.
