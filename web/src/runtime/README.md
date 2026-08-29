# `runtime/`

Owns the socket, the slot, the supervisor, and the store. May import `wire/` and `projection/`,
per `web-client-plan.md` Global Constraint 14. The only layer allowed to construct a
`WebSocket`, call `fetch(`, or schedule a reconnect timer (`setTimeout`) — enforced by
`check_boundaries.py`'s second half.
