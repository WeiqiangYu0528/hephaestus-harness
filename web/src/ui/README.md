# `ui/`

Render. May import `wire/` (types only) and `projection/` (types only) for data shapes,
`runtime/` for the store's read+dispatch API only (not its internals), and `notported/` for the
shortcut sheet, per `web-client-plan.md` Global Constraint 14. Components never construct
transports, retry loops, or RPC clients — they subscribe and dispatch intents.
