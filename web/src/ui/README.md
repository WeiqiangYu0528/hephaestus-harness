# `ui/`

Render. May import `wire/` (types only) and `projection/` (types only) for data shapes,
`runtime/` for the store's read+dispatch API only (not its internals), and `notported/` for the
shortcut sheet, per `web-client-plan.md` Global Constraint 14. Components never construct
transports, retry loops, or RPC clients — they subscribe and dispatch intents.

## Theming

The palette and shadow values live in [index.css](../index.css). The System setting
uses the OS appearance. Explicit Light and Dark choices override it through the
`data-theme` attribute on the document. The two dark selectors share the same
values, checked alongside text contrast in [tokens.test.ts](tokens.test.ts).

Use semantic utilities in components. Keep hex values in the stylesheet.
Neutral surfaces separate the window, the full-height sidebar, selected sessions and
the raised message field. `--accent` is dark ink on light surfaces and light ink
on dark surfaces. Send, focus rings and primary actions use it. Reserve `--live`
for activity, `--link` for navigation in prose, `--stop` for stopping a turn and
`--danger` for warnings and errors. The small orange band belongs to the app mark.

### Window layout

The toolbar groups the model and its optional thinking level. When the sidebar
shows the current session, the model stays in place through the first send.
When the sidebar is hidden the toolbar also names the session. The composer
holds attachments, permissions, verification checks and send or stop. The
first draft and follow-ups use the same input so a change of layout keeps
the draft and focus. The empty session shows two shortcuts that only fill
the draft. The footer explains the active permission mode. In narrow windows
it also names the workspace when the sidebar is out of view.

### Opening a long session

The daemon still sends the ordered event stream. The client processes every
event for the transcript, Trace, pending decisions and session state. The
transcript initially mounts the latest 16 user turns. **Show earlier messages**
reveals another 16 while keeping the reader anchored. The visible range can
grow as the user reads back. Jumping to the latest reply resumes following.
Trace builds its rows and timeline on first use, then stays mounted to preserve
selection, search text and scroll position. The view resets on session changes.
See [the browser scenarios](../../tests/e2e/reliability.spec.ts).

### Reviewing a turn

**View diff** keeps verification in sight. Use `[` and `]` for adjacent files,
`i` for the first implementation file, `t` for the first test and `f` for an
available failure location. Click a line number for a private note in this
window. A recorded decision and the tool's result share one transcript card.

**Trace → Context** opens the recorded input for a model step. Pick the
request by turn, step and event. This reads the session log on demand.
See [the desktop review design](../../../docs/design/desktop-review.md)
for limits, including the desktop's **View → Check Local Page…** action.

### Local Ollama warm start

Open the current model menu and choose **Warm model**. This only appears for
compatible profiles at a local Ollama origin on port 11434. Loading is optional.
The daemon checks the installed model, residency and any weight budget before
requesting a five-minute idle period. It skips models already loaded and refuses
to add another model alongside an existing one. A warm request sends no prompt.
The app does not keep renewing the timer.

**Release warmed model** asks the daemon to release that session's preload. The
daemon checks the expiry reported by Ollama again. If use has changed that
expiry, the daemon leaves memory management to Ollama. Status reflects the last
request. Closing the menu does not cancel a load. Electron caps the advertised
weight size at 75% of physical memory, or less when `HEPH_PRELOAD_MAX_BYTES` is
set lower. The cap cannot predict peak memory during inference.

### The tint formula

`--tint-accent`, `--tint-good`, `--tint-bad`, and `--tint-steel` are each
`color-mix(in srgb, var(--role) N%, var(--surface-card))` — derived against **this theme's own**
`--surface-card`, never a hard-coded per-theme hex, so the mix stays correct if a card value is
retuned later. State is tint, not fill: a running/notable block gets the tint as background plus
the full-strength role colour as its border.

`--tint-steel` (added 2026-09-04, observability.md §12 Amendment 4; its name outlived the old
"steel" colour) is `color-mix(in srgb, var(--text-muted) 14%, var(--surface-card))` — the same 14%
as `--tint-good`/`--tint-bad` — and is the one tint derived from a **structure** role rather than
a status role. Today it fills a settled compaction span in the trace timeline
(`ui/traceLanes.ts`): a compaction is structure, not something happening, so a *live* role would
break the colour-roles split above, and a solid fill would break "state is tint, not fill". Reach
for it wherever a block needs to read as greyscale *state* rather than a greyscale *edge*.

Floating/overlaid panels (`StatusPopover.tsx`, `SettingsSheet.tsx`, `ShortcutSheet.tsx`,
`ModelChip.tsx`'s dropdown) use `bg-surface-page` with a `--rule` border and the popover shadow,
never `bg-surface-card`: the page surface reads as the more neutral base for a panel floating
over the transcript, and keeping the existing convention avoids a visible card outline nested
inside a card outline.

Fonts are system stacks only — `-apple-system`/SF Pro for text, `ui-monospace`/SF Mono for code.
No web fonts ship.

Icons come from `lucide-react`, imported **only** through `ui/icons.ts`.
