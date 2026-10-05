# `electron/` mac desktop app — Design Spec (DRAFT, coordinator-authored under delegated authority)

**Status: drafted under the maintainer's standing order ("You can work on the mac desktop app
task!"), maintainer away. Every non-obvious call below is recorded in
[ASSUMPTIONS.md](../plans/mac-app-assumptions.md) with its alternative and its reason, and is meant to be
ratified, not silently accepted.** Nothing in this document has landed; it is research-and-plan
only, produced against `hephaestus` @ `c8b3de9` (branch `gui-design`) without touching the repo.

This spec extends, and in three places amends, **[electron-shell.md](electron-shell.md)**
(decided 2026-08-30, item 10 of gui.md §8, **run** 2026-08-31 — hypothesis confirmed, zero
changes under `crates/` or `web/src/`, `docs/experiments/README.md`'s Electron shell block). That
spec is settled and is **not reopened** except where named below. Read first, because this
document assumes it rather than restating it:

- **[electron-shell.md](electron-shell.md)** — the whole thing. §1 (what the shell is), §2 (who
  starts the daemon — `hephaestus gui --no-open`, `resolveBinary`'s two-rung order), §3 (the
  secret rides the URL fragment, main-process-local, never persisted), §4 (lifecycle: one
  window/one project, no daemon teardown, no single-instance lock), §5 (security posture: three
  `webPreferences` flags, **no preload**, navigation policy, permissions denied, DevTools gated),
  §6 (**v1 is a dev-run shell — no packaging, no signing, no notarization, no icon set, no
  auto-update** — this document is what changes that), §7 (what v1 deliberately excludes,
  including **"custom native menus," "dock badge," and "native notifications"** by name — three
  of the four items this document ships, so §7's table gains a disposition column here rather
  than being silently overridden), §8 (`check_boundaries.py`'s third half — `ELECTRON_EXTERNAL`,
  `ELECTRON_FORBIDDEN`, the `web/`-import rule), §9 (testing, two layers).
- **[electron-shell-plan.md](../plans/electron-shell-plan.md)** — the Global Constraints (15 of
  them), which this plan inherits verbatim (§"Global Constraints" below) plus four new ones this
  item needs.
- **[gui.md](gui.md)** §2.2 (Electron over Tauri), §3.2 and its Amendment 5 note (per-project
  keying's cost to a packaged app — this is the note that predicts almost everything in §5 below),
  §6.1 (the secret and the fence), §6.3 ("Developer ID + notarized + hardened runtime; that is the
  bar for §2.2's shell" — quoted again in §6 below because this document is the item that meets
  it), §8 item 10.
- **[gateway-crate.md](gateway-crate.md)** §6 (the registry —
  `DaemonRecord`, `discover`, the `hard_link` publish, idle shutdown at 300s) and §8.2/§8.5
  (`hephaestus gui`'s stdout contract, `spawn_daemon`'s `process_group(0)`).
- **[ui-product-pass.md](../plans/ui-product-pass.md)** — "The Ledger and the Forge," landed
  2026-09-03. The product identity this document's icon and (indirectly) its badge/notification
  copy draw from: graphite surfaces, `--heat` (incandescent orange, rationed to live
  activity/primary action) and `--steel` (structural blue) as the two accents, the seq-rail tick
  and the heat gauge as the signature visual motifs.
- `electron/package.json`, `electron/src/*.js`, `electron/tests/*` — read in full; cited by file
  and function throughout.
- `scripts/check_boundaries.py`'s electron half (`ELECTRON_EXTERNAL`, `ELECTRON_FORBIDDEN`,
  `_check_electron`, ~line 635 on) — read in full; extended in §7 below.

Peer evidence, the same three cited throughout `electron-shell.md`, checked again here
specifically for **packaging**: `../opencode/packages/desktop/package.json`,
`../hermes-agent/apps/desktop/package.json`, `../t3code/apps/desktop/package.json`.

---

## 0. The hypothesis, and what would falsify it

`electron-shell.md` §0's hypothesis was about the **shell**: zero changes to `crates/`/`web/src/`
to load the identical build in a window. It held. This document's hypothesis is about
**packaging that shell into something a person who is not a developer can double-click**, and it
is a narrower, cheaper claim than "ship a signed installer":

> **Hypothesis.** Turning the proven dev-run shell into a double-clickable `.app` costs
> `electron/`-local code only — a packaging config, a project picker, a menu, and a badge/
> notification seam — plus **zero** changes to `crates/`, **zero** to `web/src/`, and **zero**
> protocol additions. The daemon-discovery seam (`spawnGui`, `resolveBinary`) gains one new
> resolution rung (a bundled binary path) rather than a new mechanism; everything else the
> packaged app does is either (a) something the shell's main process can already do — spawn a
> child, open a native dialog, set a dock badge — or (b) a **read** of state the web client
> already exposes for its own Playwright suite (the `data-*` attributes catalogued in §4.2),
> never a new capability granted **to** the page.
>
> **Measurement.** (1) `git diff --stat` for the commit that lands packaging touches only
> `electron/`, `scripts/check_boundaries.py`, and the docs — same shape as electron-shell.md §0
> measurement (1), extended. (2) The packaged `.app` (unsigned, `electron-builder --dir` output)
> launches, finds-or-starts a daemon for a chosen project, and reaches `data-conn="connected"` —
> the same assertion electron-shell.md §9.2 test 2 makes, run against the **built artifact**
> instead of `electron .`. (3) `check_boundaries.py`'s electron half stays green with one new
> devDependency (the packager) and at least two new forbidden identifiers (§7).
>
> **Named in advance, so a surprise is not retro-fitted into the prediction — this document's own
> F1-F3, parallel to electron-shell.md §0's:**
>
> - **F4.** The native menu cannot reach the renderer without a preload after all — i.e.
>   `webContents.sendInputEvent`'s synthetic keydown does not reliably trigger the web client's
>   own shortcut handler (focus-dependent, or the handler ignores synthetic `isTrusted: false`
>   events — Chromium's `KeyboardEvent.isTrusted` is `false` for `sendInputEvent`-injected events,
>   and *some* listeners guard on it). If this fires, §3's mechanism is wrong and the honest next
>   step is either dropping the affected menu items from v1 or reopening §5.2's no-preload
>   ruling for a real, named, minimal bridge — not silently swallowing the failure.
> - **F5.** The `data-*` poll (§4.2) is not fast enough to feel live for a dock badge (a human
>   notices > ~1s of lag between an approval landing and the badge changing). If this fires, the
>   fix is a shorter poll interval (still zero new capability), not a push-based bridge.
> - **F6.** `electron-builder`'s mac target needs a runtime dependency to build correctly (some
>   packagers pull in helper binaries as `dependencies` rather than `devDependencies` for
>   postinstall reasons). If true, Global Constraint 9's "`dependencies` stays `{}`" is at risk
>   and that is a recorded gap against **this** document, not a silent widening of the map.
>
> **Known before starting, from `gui.md`'s own Amendment 5 note (§3.2):** a packaged `.app` has
> no meaningful cwd, so the "the process already answers" argument that keeps `gui.md` §7.6 from
> needing a `cwd` picker in the *browser* does not hold for a double-clicked `.app` — a project
> picker is unavoidable here, and it is this document's problem to solve, not the web client's
> (§5.4).

---

## 1. What "a mac desktop app" adds over the dev shell

`electron-shell.md` §6 ruled v1 a dev-run shell for three reasons, in descending load-bearingness:
(1) no project picker existed, (2) no signing identity meets `gui.md` §6.3's bar, (3) no
distribution channel exists for one user. Reason (3) is unaffected by this document — there is
still one user, and this app is never distributed outside the maintainer's own machine. Reasons
(1) and (2) are what this document answers: §5.4 below builds the picker, §6 below hands the
maintainer the exact commands for (2), performed by nobody but them.

**What "desktop app" means here, concretely: a `.app` bundle in `/Applications` (or anywhere),
with its own icon, its own name in Cmd-Tab and the Dock, launchable by double-click with no
terminal, no `npm --prefix electron install`, and no `HEPHAESTUS_BIN` to set by hand — not a
different program.** Every ruling in `electron-shell.md` §1 ("what the shell is") and §5
("security posture") holds unchanged; packaging changes *how the shell is invoked and found*, not
*what it does once running*.

### 1.1 Packaging tool

> **Ruling: `electron-builder`, devDependency, pinned to an exact version.**

| Option | Verdict |
|---|---|
| **`electron-builder`** | **Chosen.** All three peers cited throughout `electron-shell.md` use it for exactly this shape (a web-tech renderer wrapped for desktop): `opencode/packages/desktop/package.json` pins `26.15.2`, `hermes-agent/apps/desktop/package.json` pins `26.15.3`, `t3code/apps/desktop/package.json` pins `26.15.6` — the same major.minor line across three independently-built harnesses, which is the same "corpus convergence" argument electron-shell.md's own constants.js used to pick Electron 42 and the 1280×800 window size (`electron/src/constants.js`'s own citation of opencode's `defaultWidth`/`defaultHeight`). It has a mature, declarative mac target (`mac:` key in a config file) with `hardenedRuntime`, `entitlements`, `notarize`, and `identity` fields that map directly onto §6's exact commands, and a `publish: null`/absent-`publish`-block escape hatch that disables its auto-update machinery entirely rather than requiring it be torn out. |
| `@electron/forge` | **Rejected.** Electron's own official scaffolding tool, and a reasonable second choice — but its story is "a project template plus makers," which fights this repo's own "`electron/` is a handful of files with no interesting graph" stance (electron-shell.md §8.2's "why identifiers and not a layer map"). Forge wants to own `package.json`'s structure (a `config.forge` block, `@electron-forge/maker-*` per target) more invasively than `electron-builder`'s single config file, for no capability this app needs beyond what `electron-builder` already gives the three peers. |
| `@electron/packager` | **Rejected.** The bare, minimal option — literally just produces a `.app`, no DMG, no code-signing orchestration, no notarization step, no auto-update opt-out to fail to disable because there is none to begin with. It is the smallest dependency, and it was the closest call, but §6's exact-command requirement (signing and notarization as one describable, repeatable sequence) is exactly what `electron-builder`'s `mac` config exists to make declarative; with `packager` alone that sequence becomes a second, hand-rolled script this repo would own and maintain, which is the kind of code `electron-shell.md` §7's "every item below would require a new npm dependency… You cannot add X without editing the map" discipline exists to make visible as a cost, not to make free by writing it by hand instead. |

**Version pin (Global Constraint 11: exact, no ranges).** `26.15.6` — t3code's own pin, the
newest of the three cited above and, per its own changelog, a patch release on the `26.15.x` line
opencode (`26.15.2`) and hermes (`26.15.3`) also sit on; picking the newest patch of the line all
three already run is the same reasoning `electron-shell.md`'s own `electron` pin used ("the major
the corpus converges on"), narrowed to the patch level because a packager (unlike Electron itself,
which is pinned to a major that must match the runtime) has no compatibility surface this repo
depends on beyond "produces a `.app` electron-builder's own test suite already covers." **The
exact patch must be re-verified against `npm view electron-builder version` at implementation
time** — pins in this document are provenance, not a promise that `26.15.6` is still current.

**Where it lives in `check_boundaries.py`.** `ELECTRON_EXTERNAL["devDependencies"]` gains
`electron-builder`; `dependencies` **stays `{}`** — `electron-builder` is a build-time tool, never
imported by `electron/src/*.js`, and does not ship inside the packaged app (it *produces* the app;
it is not *in* it). See §7 for the exact map edit and F6's named risk if this turns out false for
the mac target specifically.

---

## 2. App icon and name

### 2.1 Name

> **Ruling: the app's display name is `Hephaestus`. No sub-brand, no "Hephaestus Desktop," no
> tagline in the bundle name.**

The project already has one name and `gui.md` §1.1 already settled what the GUI is ("the primary
human surface," not a distinct product) — inventing a second name for the packaged form would
imply a second product where there is one build in three shapes (REPL, TUI, GUI-in-a-tab,
GUI-in-a-window). `CFBundleName` / electron-builder's `productName` = `"Hephaestus"`.
`CFBundleIdentifier` (electron-builder's `appId`) = a reverse-DNS string — **this document does
not choose one**, because it is namespaced under a domain or account the maintainer owns and is
therefore theirs to pick (ASSUMPTIONS.md records the placeholder used below,
`dev.hephaestus.app`, as exactly that — a placeholder, not a claim on a real domain).

### 2.2 Icon — described as a spec, not pixels

> **Ruling: a single 1024×1024 SVG source, hand-authored (no image-generation dependency, no
> stock asset), rasterized to a `.icns` by a shell script using macOS's own `sips`/`iconutil` —
> both already on the machine, neither an npm package.**

**The mark, described precisely enough to draw without seeing it:** a rounded-square glyph (the
macOS Big Sur+ "squircle" convention, ~10% inset padding on all sides per Apple's Human Interface
Guidelines) on a graphite ground (`--surface-page` dark, `#1c2126` — ui-product-pass.md's palette
table, reused verbatim so the icon and the app it opens read as one system rather than two). Inside
it, the product's own signature element (ui-product-pass.md §"Signature (the one memorable
thing)") reduced to its simplest legible form at icon scale: **a single vertical tick — the
seq-rail's live tick, `data-live="true"`'s glow — rendered as a short, slightly luminous vertical
bar in `--heat` (`#ff7a1a`) just left of center, with a small solid dot in `--heat-core`
(`#ffd6a5`) at its top**, echoing the transcript's own "current/in-flight tick… glows" language.
A thin arc in `--steel` (`#6fa8dc`) sweeps behind it at roughly 40% opacity — the heat gauge's fill
arc, abstracted to a single stroke — so the two accents ("heat means happening/do, steel means
where/what," ui-product-pass.md's own rule) both appear, at the ratio the product itself uses:
heat as the small, bright, singular thing; steel as the larger, quieter structure behind it. No
literal anvil, hammer, or forge-fire iconography — those are the deity's own attributes, not this
product's vocabulary, and ui-product-pass.md's whole self-critique is against decoration that
isn't "data the client already has."

**Pipeline (zero new dependency, Global Constraint 9):**

```
electron/build/icon.svg                          ← source, committed (a few KB of markup)
electron/build/make-icon.sh                       ← new, ~15 lines of shell
  sips -z 16 16   icon.svg -o icon_16x16.png       (repeated at 16/32/64/128/256/512/1024,
  sips -z 32 32   icon.svg -o icon_16x16@2x.png     @1x and @2x per Apple's iconset convention)
  iconutil -c icns icon.iconset -o icon.icns
electron/build/icon.icns                          ← generated, gitignored, produced by `predist`
```

`sips` cannot rasterize SVG directly on every macOS version; **if the implementing task finds it
cannot**, the fallback (still zero new *npm* dependency) is `qlmanage -t -s 1024 -o . icon.svg`
(QuickLook's own thumbnailer, also preinstalled) to get one PNG, then `sips` for the rest of the
size ladder from that PNG. Either way the script is macOS-only shell calling macOS-only tools,
consistent with Constraint 7 ("Unix-only… where Electron behaves differently on macOS and Linux,
the code says which and why") — this script is named `make-icon.sh` and documented as
**macOS-only**, because `.icns` itself is a macOS-only format; a Linux packaging target (not in
scope, §9) would need its own `.png`/`.desktop` icon story.

`icon.icns` is **not committed** — it is a build artifact of `icon.svg`, the same "generated,
never source" discipline `web/dist` already follows (gateway-crate.md §7.1's own "a missing
`web/dist` is not a build failure" — here, a missing `icon.icns` is a `predist`-script failure to
fix, not a repo-tree state to track). `electron/.gitignore` gains `build/*.icns` and
`build/*.iconset/`.

---

## 3. Native menu bar

`electron-shell.md` §7 rules "custom native menus" out of v1 **for the dev-run shell specifically**
and names the reason precisely: *"every one of those is a thing the page already does or should
do, and a menu item is a second, keyboard-only path to it that the browser build would not have."*
That reason is an argument against **inventing new commands**, not against **surfacing existing
ones** — and it is written against a shell whose entire audience is a developer who already has a
keyboard. A double-clickable `.app` has a different audience-of-one problem: the maintainer,
using it as an app rather than as a dev tool, reasonably expects File/Edit/View/Window/Help to
exist and mean something, the same "a shell that silently loses them is a regression against the
browser tab it is replacing" argument §7 already makes for keeping Chromium's *default* menu.

> **Ruling: this document amends `electron-shell.md` §7's "custom native menus" row from
> *out* to *in, scoped*. The menu adds exactly zero new capability to the client — every item
> either (a) triggers a keyboard shortcut the web client already binds, via a simulated OS-level
> key event, or (b) is a main-process-only action (Open Project, Switch Project, Quit, the default
> Edit/Window items Chromium/Electron already provide). No item calls a protocol method the shell
> constructs itself — Global Constraint 4 ("the shell speaks no protocol") is unchanged.**

### 3.1 The mechanism: `sendInputEvent`, not a preload

The menu needs a way to make something happen **in the page** from a click **in the main
process**. `electron-shell.md` §5.2 forbids a preload/`contextBridge` API, and §1.3 item 3 forbids
the web client from having *any* Electron-awareness ("no `window.electron`… the client cannot
tell, and must not ask, which host it is in"). Both stay unchanged here — no menu item requires
either.

> **Ruling: a menu item that maps onto an existing keyboard shortcut is wired with
> `win.webContents.sendInputEvent({ type: "keyDown", keyCode, modifiers })` /
> `{ type: "keyUp", … }` (a matching pair), never `executeJavaScript`.**

`sendInputEvent` injects a **native input event** into the renderer's input pipeline — the same
pipeline a real keypress uses — rather than executing arbitrary script in the page's own context.
It is the narrower of the two APIs available (`executeJavaScript` can run *anything*;
`sendInputEvent` can only simulate input a real keyboard could already produce) and it needs no
new identifier on `ELECTRON_FORBIDDEN`'s list because it negates nothing above — it is a new
main-process capability this document adds deliberately, named here rather than discovered by a
future reader diffing `main.js` against §5.2's "the renderer gets nothing from the main process":
what the renderer gets is a keystroke, indistinguishable in principle (not in `isTrusted`, see F4)
from the user's own.

**Which menu item maps to which shortcut is not invented in this document.** `ui-product-pass.md`'s
coordinator review (2026-09-03 evening) records that a keyboard shortcut sheet already exists in
the shipped web client ("The shortcut sheet and the `/` menu leaked the parity table's spec
notes"). **Task 2 of the plan enumerates that sheet from the live client** (`?` or the equivalent
already-shipped affordance) and produces the exact keycode/modifier table; this spec fixes the
*mechanism* and the *menu shape* below, not the keymap, because guessing a keymap this document's
author has not read from the live client would be exactly the "seemed reasonable" CLAUDE.md
forbids for a provenance-bearing constant.

### 3.2 The menu shape

```
File           Session                View              Help
─────────      ──────────────         ──────────        ──────────────────
New Project…   (session commands      Toggle Bench       Hephaestus Help →
Open Recent ▸   the shortcut sheet     Toggle Theme        opens electron-shell.md's
Switch          already maps to        Reload              own §12/S1-S7 style
 Project…       real shortcuts —       Zoom In/Out/Reset   "what this app is" copy,
─────────       Task 2 fills these     (Chromium defaults) rendered as the SAME
Close Window    in with the sheet's                        failureDocument-shaped
Quit            own bindings)                              inert page §"Help" uses,
                                                             not a second renderer surface
```

**File** items other than New/Open Recent/Switch/Close/Quit are main-process-only (§5.4, §5.5) —
no `sendInputEvent` involved. **Session** is the menu that actually needs the shortcut-sheet
lookup (new session, next/previous session, compact, view diff — whatever the sheet already
binds); **any item the sheet has no existing shortcut for is dropped from v1** rather than
invented, per §3.1's own discipline, and named as a gap in the plan's own report. **View**'s
Toggle Bench / Toggle Theme are the same story if and only if the sheet already binds them; Reload/
Zoom are Electron's own default `role`s, already present in the default menu §7 keeps. **Help**
is a `data:` document built by `failure.js`'s own `escapeHtml`/pattern (extended with a fourth,
non-failure "About/Help" variant — see plan Task 3) rather than a second bundled HTML file, keeping
§1.3 item 1 ("the shell ships no renderer assets") intact even for a menu-triggered screen that
has nothing to do with failure.

### 3.3 What is still out

Model switching, approval response, and anything that needs the CURRENT state of the page to
decide what to do (e.g., a "Compact now" item that should be disabled when no session is active)
are **not** in v1's menu: `sendInputEvent` is fire-and-forget from the main process, which has no
visibility into whether a shortcut is currently meaningful (that visibility is exactly what §4
below builds, read-only, for the badge — reusing it to grey out a menu item is a natural v1.1
follow-on, named here as a gap rather than built, because it would be the first place this
document's read-only poll starts influencing something other than the Dock).

**Corrected (mac-app-plan.md Task 7, landed before this "v1.1" label would have implied):** the
gap named above closed inside v1 itself, not a later follow-on. Task 7's `badge.js` poll
(`applyBadgeState`'s own read of `data-session-status`/`data-approval`) is the **one** poll
`main.js` runs, and it drives both the Dock badge and the Session/Help/Approve menu items'
`enabled` flags in the same tick — greying out e.g. Compact/Sessions/Model/Skills when no session
is active, and Approve items when nothing is pending. No second poll was added; this document's
own "read-only poll starts influencing something other than the Dock" framing undersold how soon
that would happen.

### 3.4 Amendment (Task 3, 2026-09-03) — the mechanism, widened

Task 2's own inventory (`shortcuts.md`) found that `web/src/`'s entire keyboard surface is four
listeners, and that **none** of §3.2's illustrative Session/View items (New Session, Compact,
Sessions, Model, Skills, Toggle Bench, Toggle Theme) has an existing keyboard binding anywhere in
`web/src/`. Taken literally, §3.1's original ruling ("wired via `sendInputEvent`, never
`executeJavaScript`") would leave the Session and View columns of its own §3.2 sketch **empty** —
there is nothing for `sendInputEvent` alone to simulate for "New Session" or "Toggle Bench",
because no such key exists to imitate.

> **Ruling (amended): the shell drives the page through exactly two channels and nothing else —
> (1) the composer's own slash commands, by focusing the composer textarea via
> `webContents.executeJavaScript` on its existing accessible role/name (a bare
> `<textarea aria-label="message" ...>`, `web/src/ui/Composer.tsx:508`), then
> `webContents.sendInputEvent` `char` events for each character of the verb (`/new`, `/compact`,
> `/help`, `/status`, `/sessions`, `/model`, `/skills`) followed by keyDown/keyUp Enter — the same
> path Playwright's `type` + `press` use, guaranteed to submit rather than be claimed by the `/`
> menu's own pick-on-Enter behavior by commit `8bda748`; (2) click-through on the page's existing
> `data-*` hooks via `executeJavaScript` for View items (`[data-bench-toggle]`) and, for the
> Approve items, the same a/Shift+A/d keys `shortcuts.md`'s inventory found real. No preload, no
> `contextBridge`, no IPC, no new protocol method, no `web/src/` change.**

Constraint 1 and Constraint 17 stay intact in the sense that matters most — nothing is added to
the page — but their letter is narrowly amended: `.focus()` and `.click()` on an element found by
the page's own existing selector are side effects a real mouse/keyboard already produces, not a
new capability handed to the page (no global is set, no listener is installed, no value crosses
*into* the renderer's own JavaScript state). F4 is narrowed rather than eliminated: it can still
fire for the `a`/`Shift+A`/`d` approval keys, verified against the built app (below), not assumed.

A menu item whose action has neither an existing slash verb nor an existing `data-*` hook is
**dropped**, not invented (`DROPPED_ITEMS`, `electron/src/menu.js`) — in this build, exactly one:
**App > Settings** (`StatusBar.tsx`'s settings control has no `data-*` hook and no distinguishing
`aria-label`).

**Native menu accelerators are a separate thing from `sendInputEvent`-simulated web-client
shortcuts, and Constraint 19 does not reach them.** The four this build assigns (`Cmd+N` New
Session, `Cmd+Shift+K` Compact, `Cmd+B` Toggle Bench, `Cmd+/` Shortcuts) are PROVENANCE:
coordinator's choice, no peer precedent — `shortcuts.md`'s own headline finding is that none of
these actions has an existing `web/src/` keybinding to copy. A native accelerator merely opens
this Electron menu's own item, which then drives the page via channel 1 or 2, exactly as a mouse
click on the same item would.

**Verified against the real, built app**: `npm --prefix electron start` from a scratch git
project with `HEPHAESTUS_BIN` pointed at a real `hephaestus` binary. The installed menu bar,
read back via macOS Accessibility, matched exactly; `Session`/`Help`/`Approve` items' `enabled`
flags tracked the live `[data-session-status]`/`[data-approval]` state; `Help > Status` (channel
1) opened the real status popover after typing `/status` into the real composer; `View > Toggle
Bench` (channel 2) toggled the real bench panel.

**Two gaps recorded, not fixed, for the coordinator's review:** (a) the Draft menus list no `Edit`
menu — a fully custom application menu with no Edit submenu can make `Cmd+C`/`Cmd+V`/`Cmd+A`
unreliable in text fields on macOS (a documented Electron gotcha), and this was out of this task's
scope to add unasked; (b) `App > About` opens a **second**, small, inert window (reusing
`failureDocument`, read-only) rather than navigating the live window — a judgment call reading
§4.1's "one window, one project" as being about one window per daemon/project, not a ban on any
auxiliary native window, since the amendment's own brief did not specify About's mechanism.

**Amendment (Task 8, 2026-10-01):** the hidden-but-inset title bar (electron-shell.md §5.2's
amendment) adds no third channel — the Window Controls Overlay CSS environment variables and the
`app-region: drag` CSS property are both standard CSS the page resolves itself, never something
the shell tells it — so this section's "exactly two channels" ruling is unchanged.

**Amendment (2026-10-01, restyle review B):** the Approve items now click `[data-approval-decision]`
(`"allow_once"` / `"allow_always"` / `"deny"`, channel 2) instead of sending the `a` / `Shift+A` / `d`
keys — the takeover ignores a key aimed at a text field and refuses single keys for the first second
after it appears or after any other key was typed, so the key path did nothing with a field focused and
a click does not depend on focus or timing; this retires the "can still fire for the approval keys"
residue of F4 above and leaves channel 1's slash typing as the only `sendInputEvent` use.

---

## 4. Dock badge and macOS notifications

`electron-shell.md` §7 rules these out too, for a real reason: *"the honest v1 answer to 'the turn
finished while I was away' is the window's own state, and gui.md §3.6 means there is at most one
turn."* That reasoning is about **v1's need**, not about **feasibility**, and it predates this
document's question, which is narrower: can the shell learn "a turn just ended" or "an approval
is pending" **without** the two things `electron-shell.md` forbids for good reasons — the shell
speaking the protocol (Constraint 4) and the shell holding a preload bridge (§5.2)?

### 4.1 What the shell cannot observe today

The shell never opens a WebSocket, never imports `protocol`, and the daemon's own registry
(`gateway-crate.md` §6.2's `DaemonRecord`) carries no live turn/approval state — only
`cwd`/`db`/`endpoint`/`secret`/versions, none of it live. So there is **no channel today** by
which the main process could learn "an approval just arrived" without either (a) speaking the
protocol itself (forbidden), or (b) the renderer telling it (which needs a bridge, forbidden) —
**unless the main process reads what the renderer has already rendered.**

### 4.2 The seam: reading, not being told

> **Ruling: the main process polls the renderer's own DOM for state it already computes and
> already exposes as `data-*` attributes for its own Playwright suite — via
> `webContents.executeJavaScript`, read-only, on a fixed interval. This is not a preload, not a
> bridge, and not a capability granted to the page: the page is never aware it is being read, and
> nothing is added to it.**

The attributes exist today, catalogued from `web/src/constants.ts`'s `DATA_ATTRIBUTES` and the
markup found under `web/src/ui/`:

| Attribute | Carries | Badge/notification use |
|---|---|---|
| `data-approval` / `data-approval-open` | Whether an approval is pending (and, per `ui-product-pass.md`'s "composer takeover," the tool name once composer takeover is read too) | Dock badge count (0 or 1 today, per gui.md §3.6's one-turn-at-a-time v1) |
| `data-turn` / `data-turn-end-reason` | The running turn's status and, on completion, why it ended | The "turn finished while I was away" notification `electron-shell.md` §7 named and declined to build for the *browser tab* case |
| `data-session-status` | The active session's five-state status (`ui-product-pass.md`'s own t3code-derived vocabulary: working / needs approval / needs input / failed / ready) | A richer badge state than a bare count, if v1.1 wants it — **not built in v1**, named as the natural next reading of the same poll |
| `data-conn` | Connection state | Suppresses badge/notification updates while disconnected — a badge that goes stale silently is worse than one that says nothing |

None of these were added *for* this document — they are the identical hooks
`web/tests/e2e/*.spec.ts` already reads, which is the argument for why polling them is not a new
capability: **a test harness external to the page reading these attributes already exists and is
already trusted** (it is how the shell's own §9.2 test 2 proves "first light"); this document
adds a second, permanent external reader with the same read-only relationship to the page.

```js
// electron/src/badge.js (new) — sketch, not final code
async function pollOnce(win) {
  return win.webContents.executeJavaScript(`({
    approvalOpen: document.querySelector('[data-approval-open]')?.getAttribute('data-approval-open') ?? null,
    turnEndReason: document.querySelector('[data-turn-end-reason]')?.getAttribute('data-turn-end-reason') ?? null,
    connected: document.querySelector('[data-conn]')?.getAttribute('data-conn') === "connected",
  })`, /* userGesture */ false);
}
```

**`applyBadgeState(prev, next)` is pure** — given two snapshots of the shape above, it decides
whether to call `app.dock.setBadge(...)`/`clearBadge()` and whether to fire a `Notification`, and
it is unit-tested exactly like `classifyNavigation` (Task 6's own tests, §"Testing" below). The
`executeJavaScript` call itself, like `wire` in `navigation.js`, is exercised only by the
Playwright suite.

### 4.3 Poll interval

**PROVENANCE: NONE — no measured value exists yet.** A starting point of **1500 ms**, inside F5's
named tolerance ("a human notices > ~1s of lag"), chosen the way `POLL_INTERVAL_MS` was chosen
throughout `electron/tests/e2e/harness.js` and `gui.test.js` (20 ms there, for a *process-death*
poll where faster is free): here faster is not free — `executeJavaScript` briefly blocks the
renderer's own event loop for the call's duration — so 1500 ms trades latency against not
measurably taxing the renderer for a background app. **This number is a placeholder for the
implementing task to measure against, not a ruling** — recorded honestly as such rather than
dressed up with a false provenance comment, which is exactly what Constraint 12 exists to prevent.

### 4.4 macOS-only, guarded

`app.dock` and `Notification` are both no-ops or `undefined` off macOS; every call is guarded by
`process.platform === "darwin"`, the same documented-difference pattern Constraint 7 sanctions
("no `process.platform === 'win32'` paths… where Electron behaves differently on macOS and Linux,
the code says which and why" — this is the macOS-and-Linux difference the constraint anticipates,
not a Windows one).

---

## 5. Daemon lifecycle inside the packaged app

### 5.1 Find-or-start — unchanged mechanism, one new resolution rung

`electron-shell.md` §2 stands entirely: the shell still spawns `hephaestus gui --no-open`, still
reads exactly one stdout line, still refuses to reimplement discover-or-start (Constraint 6). The
**only** change is `resolveBinary`'s search order, because a packaged app has neither
`$HEPHAESTUS_BIN` set nor (reliably) `hephaestus` on `$PATH` — GUI apps launched from Finder on
macOS do not inherit a shell's `$PATH` the way a terminal-launched process does.

> **Ruling: `resolveBinary` gains a third rung, tried between the existing two:
> `$HEPHAESTUS_BIN` (unchanged, still first — an explicit override, e.g. for testing a packaged
> build against a dev binary, must still win) → **the bundled binary, only when the caller says
> the app is packaged** → `hephaestus` on `$PATH` (unchanged, still last).**

```js
// electron/src/gui.js — resolveBinary's new signature (sketch)
export function resolveBinary(env, packaging /* { isPackaged: boolean, resourcesPath: string } */) {
  // rung 1: $HEPHAESTUS_BIN — unchanged
  // rung 2 (NEW): packaging.isPackaged && a file exists at
  //   `${packaging.resourcesPath}/bin/hephaestus` → { ok: true, command: <that path>, source: "BUNDLED" }
  // rung 3: "hephaestus" on $PATH — unchanged
}
```

`gui.js` still imports **no Electron module** (Task 2's own rule, preserved): `packaging` is a
plain `{ isPackaged, resourcesPath }` object the caller (`main.js`) computes from `app.isPackaged`/
`process.resourcesPath` and passes in as data, the same way `env` already is. `resolveBinary`
stays a pure function of its two arguments and stays testable with plain `node --test` — the third
rung's test constructs a fake `packaging` object and a temp file, exactly as the existing tests
construct a fake `env`.

**This is the one place §0's hypothesis takes on real risk of an F-numbered surprise**: if the
bundled binary needs anything beyond "exists and is executable at a known path" — a shared library
next to it, a working-directory assumption — that is new information about `hephaestus-cli`'s own
portability this document cannot predict from outside `crates/`, and it would surface here first.

**Ruling (2026-10-05): the packaged app resolves the login-shell `PATH`.**

> When `app.isPackaged`, the shell runs the user's login shell once at launch, before the first
> `spawnGui`: `<shell> -l -i -c 'printf "%s%s%s" "<BEGIN>" "$PATH" "<END>"'`, stdin `/dev/null`, a
> 5-second timeout, where `<shell>` is `process.env.SHELL`, else `os.userInfo().shell`, else
> `/bin/zsh`. It spawns `hephaestus gui` with `PATH` replaced by the text between the markers. Any
> failure (no shell, non-zero exit, timeout, missing markers, empty result) keeps `process.env.PATH`
> and logs one line. Only `PATH` is taken; no other variable crosses. The dev shell (not packaged) is
> started from a terminal and keeps its `PATH`.

Why. A Finder or Dock launch inherits launchd's `PATH`, `/usr/bin:/bin:/usr/sbin:/sbin`, not a login
shell's, and the bundled-binary rung above finds only `hephaestus` itself. The daemon that
`hephaestus gui` starts inherits the environment `spawnGui` gave that command, and what the daemon
runs inherits the daemon's `PATH`: the agent's `bash` tool, hook commands and stdio MCP servers
(`npx -y mcp-searxng`). From Finder none of them could find Homebrew (`/opt/homebrew/bin`, where
`node` and `npx` live), `docker` (`/usr/local/bin`) or cargo's binaries. Taking only `PATH` means
nothing a user's rc files export (keys, `HEPH_*` overrides) reaches the daemon through the app. Both
desktop peers do this lookup, opencode (`-il -c 'env -0'`, the whole environment, 5 s;
`../opencode/packages/desktop/src/main/shell-env.ts`) and t3code (`-ilc`, marker-delimited, 5 s;
`../t3code/packages/shared/src/shell.ts`); this differs from opencode only in taking `PATH` alone. A
daemon that is already running keeps the `PATH` it started with (`hephaestus gui` attaches to it and
starts nothing), so the first launch after an upgrade can still show the old `PATH` until that daemon
idles out (gateway-crate.md §6.6). The code is `electron/src/shellPath.js`, called from `main.js`'s
`daemonEnv`.

### 5.2 Getting the binary into the bundle

`electron-builder`'s `extraResources` config places `target/release/hephaestus` at
`Contents/Resources/bin/hephaestus` inside the `.app`. The build sequence, run by hand by the
maintainer (never by cargo, never automatically — CLAUDE.md's "cargo never invokes `npm`" holds
in the other direction too: **`npm` invoking `cargo build` is new here and is confined to one
new, explicitly-named script**):

```bash
cargo build --release -p hephaestus-cli          # 1. the binary electron-builder will bundle
npm --prefix web run build                       # 2. web/dist, which the SAME binary embeds
npm --prefix electron run dist                    # 3. NEW script: predist (icon) + electron-builder
```

`npm --prefix electron run dist` is **additive** — `start`/`check`/`test`/`e2e` are unchanged and
stay cargo-free, matching CLAUDE.md's existing sentence about the electron lines exactly ("`npm
run e2e` needs … first; its `globalSetup` runs both" is the precedent for a script whose
prerequisites are documented rather than automatically chained). `dist` is the one electron
script allowed to assume a `cargo build` has already happened, and its own `--help`-equivalent
(a comment at the top of the script, per Constraint 14's "errors name what failed and what to
do") says so if the binary is missing.

### 5.3 Architecture: arm64-only, not universal

> **Ruling: v1 ships `arm64` only. Universal2 (`arm64` + `x86_64`, via `lipo -create`) is a
> named, cheap, deferred enhancement — not built now.**

| Option | Verdict |
|---|---|
| **`arm64` only** | **Chosen**, provisionally — see ASSUMPTIONS.md, this is a ratify-first call. `design.md` 1.3's "one user" framing (cited throughout `electron-shell.md`, e.g. §6 reason 3) means the correct target is *the maintainer's own machine*, and every Mac Apple has sold since late 2020 is Apple Silicon; a solo-maintainer research tool with no distribution channel (§1, reason 3, unaffected) has no stated audience on Intel. |
| Universal2 | **Deferred, not rejected.** Building it is `cargo build --release --target x86_64-apple-darwin -p hephaestus-cli` (needs the target installed: `rustup target add x86_64-apple-darwin`) plus `lipo -create target/aarch64-apple-darwin/release/hephaestus target/x86_64-apple-darwin/release/hephaestus -output <universal path>`, then pointing `extraResources` at the `lipo`'d binary — electron-builder's own `mac.target`/`arch: universal` config does the same for Electron's own binary automatically. Nothing about this is hard; it is roughly one more `cargo build` and one `lipo` call. It is deferred because building for a chip nobody has confirmed matters is exactly the "seemed reasonable" cost this repo's provenance discipline exists to avoid paying without a reason. |

**This is the single assumption in this document most likely to need reversing on ratification**
(the maintainer's actual hardware is not something this coordinator can observe) — see
ASSUMPTIONS.md's top-three list.

### 5.4 A project chooser on first launch

`gui.md`'s Amendment 5 note (quoted in this doc's header) states the problem exactly: a
double-clicked `.app`'s cwd is not a project directory, so `spawnGui`'s existing cwd guard
(`checkCwdGuard` in `gui.js`, refusing `/` and `$HOME`) will refuse it immediately, correctly, and
uselessly — the guard's whole job is catching *accidents*, and a packaged app launched with no cwd
at all is not an accident to catch but a real gap to fill.

> **Ruling: on launch, if no project is already chosen (first run, or the maintainer asked to
> switch), show Electron's own native `dialog.showOpenDialog({ properties: ["openDirectory"] })`
> — zero new renderer surface, zero new dependency, the OS's own folder picker — and hand the
> chosen path to the EXISTING `spawnGui({ cwd, env })` unchanged. The existing guard still runs
> and can still refuse (e.g. the user picks their home directory) — the picker does not bypass
> §2.5's protection, it only supplies the cwd `electron .`'s own terminal invocation used to
> supply implicitly.**

**Recents.** A small JSON file at `app.getPath("userData")/recent-projects.json` (Electron's own
per-app writable directory — no new dependency, no filesystem path this document invents) holds
an array of the last N chosen directories, most-recent-first, deduplicated by resolved
(realpath'd, matching `harness.js`'s and `gui.test.js`'s own reason: macOS symlinks `/tmp`) path.
**`N` is a placeholder — PROVENANCE: NONE, pick a small round number (10) and record it as
unmeasured, the same honesty §4.3 applies to the poll interval.** Surfaced as File → Open Recent's
submenu (§3.2), each item a plain click handler re-running `spawnGui` with that path — no
`sendInputEvent`, because these are main-process-only actions with no existing keyboard shortcut
to imitate. (Added 2026-10-04: `HEPH_ELECTRON_USER_DATA`, set to an absolute path, moves that
directory — the e2e specs use it so a test run never writes the real list; electron-shell.md §5.5.)

**Switching projects without quitting.** §4.1's "one window, one project, one daemon" ruling is
**not reopened** — a packaged app still owns exactly one window at a time. "Switch Project…"
(§3.2) closes the current window (which, unchanged, does *not* touch the daemon — §4.2's ruling
holds exactly as written) and re-runs the picker → `spawnGui` → `createWindow` sequence in the
same process, producing a new single window rather than a second one. This is new orchestration
code in `main.js` (today's `main()` runs once; this adds a re-runnable version of the same
sequence) but changes no *rule* — at every instant there is still at most one window, and the
daemon this window's predecessor started is still never signalled.

**Amendment (in-window project switcher, 2026-10-04).** The paragraph above is wrong about the
order. Switching closed the current window first, so canceling the picker left no window and quit
the app. Four things changed.

- **Open Recent is built.** The submenu this section and §3.2 specified, and nothing made, is in
  File now. It lists the recents file described above, minus any folder that no longer exists. Each
  folder is shown by its name. Two folders with the same name also show their parent, with the home
  directory written as `~` (`app — ~/work`, `app — ~/play`). The current project is checked, and
  choosing it does nothing (it stays checked). The list is read when a project opens, not on every
  poll tick, so a folder deleted since then can still be listed; choosing it is handled in step 2
  below.
- **⌘O is Open Project….** "Switch Project…" is kept, with its label, as an alias: both ask for a
  folder and do the same thing.
- **The window has a project button.** The sidebar's button pops up a native menu at the button:
  the same recents, a separator, and "Open Folder…" (shown with ⌘O). How the page asks for that menu,
  and why it is not a bridge, is in electron-shell.md §5.2's amendment of the same date.
- **Switching picks and spawns before it closes anything.** The order is:
  1. Ask for a folder, with the current window still open. Cancel changes nothing.
  2. If the folder no longer exists (a recent project deleted or moved since it was recorded), say
     so: an alert "Couldn't open <folder>" with "The folder no longer exists:" and the path. The
     entry is dropped from the recents file and from File → Open Recent, nothing is started, and the
     current window and project stay. (`spawnGui` never checks its cwd, so without this the alert
     would have blamed the binary: "could not spawn …: ENOENT".)
  3. Start the new project's daemon. If that fails, the current window and project stay, and an
     alert says "Couldn't open <folder>" with the failure's own message.
  4. On success, open the new window at the old window's bounds (it is created there, so it never
     shows at the default size first), install its menu and poll (the old poll is stopped first, so
     exactly one runs), then close the old window.

  The new window exists before the old one closes, so the window count goes 1, 2, 1 and the
  `window-all-closed` quit has nothing to misfire on. That needs one qualification of the rule
  above: for the length of one step (the new window opens, then the old one closes) there are two
  windows, at the same position, where it said at most one. Nothing else in §4.1 moved. The person
  ends up with one window for one project, and the old daemon is still never signalled. Choosing the
  project that is already open just focuses its window. A second request while a switch is starting
  is ignored.

### 5.5 Quit semantics

**Unchanged.** `electron-shell.md` §4.2's ruling — the shell never stops the daemon, on any path,
packaged or not — holds exactly as written, and needs no new code: `window-all-closed →
app.quit()` fires the same way whether the window came from `electron .` or from a `.app`'s own
launch sequence, and `gateway-crate.md` §6.6's idle shutdown (300s, no admitted connection and no
running turn) still owns the daemon's actual death. The one thing worth stating plainly because a
packaged app makes it more likely to happen: **quitting the app while a turn is running is safe**
— the turn finishes, the daemon idles out five minutes later, exactly as §4.2 already describes for
`electron .`.

---

## 6. Code signing and notarization — MAINTAINER-ONLY

**Nothing in this section is run by the coordinator, an implementing agent, or any automated
task.** It requires a paid Apple Developer Program membership, a private signing key that must
never enter this repository or any agent's working directory, and an Apple ID with an
app-specific password or API key — all maintainer secrets. `gui.md` §6.3 already set the bar:
*"Both are Developer ID + notarized + hardened runtime; that is the bar for §2.2's shell."* This
section is that bar's exact recipe, not a lowered one.

### 6.1 What an unsigned build does on first launch

Two different situations, because Gatekeeper's decision depends on **how the `.app` arrived**, not
only on whether it is signed:

- **Built locally and run locally** (`npm --prefix electron run dist`'s output, opened directly on
  the same machine that built it): macOS does **not** set the quarantine extended attribute
  (`com.apple.quarantine`) on a file a process created itself — only on files that arrived via a
  browser download, AirDrop, Mail, or similar. An unsigned, un-notarized, **locally-built** `.app`
  therefore typically launches on a double-click with **no** Gatekeeper dialog at all, or at most
  the classic "opened from an unidentified developer, right-click → Open to override" prompt —
  never the newer, harder-to-bypass "is damaged and can't be opened" message, which is reserved
  for quarantined + unnotarized combinations.
- **Moved off the build machine** (zipped and AirDropped, copied via a browser upload/download, or
  synced through iCloud Drive/a network share that tags it): the quarantine bit **is** set, and an
  unsigned + un-notarized `.app` gets the harder message — *"'Hephaestus.app' is damaged and can't
  be opened. You should move it to the Trash."* This is misleading (the app is not damaged) but is
  what an unsigned+quarantined app produces on current macOS. The escape hatch, run by the
  maintainer, is:
  ```bash
  xattr -cr /Applications/Hephaestus.app   # strips the quarantine attribute recursively
  ```
  which is safe **only** because the maintainer is the one who built the app and knows its
  provenance — this is exactly the override Gatekeeper exists to make a deliberate, named act
  rather than a default.

For **this document's own smoke test** (§8, item "packaged app launches"), the coordinator runs
the app locally-built-and-locally-run, so no signing is needed for that test to pass — the
maintainer-only steps below are for the day the maintainer wants the `.app` to survive being
moved, AirDropped to a second machine, or (per `gui.md` §6.3) meet the bar the shipped peer apps
meet.

**Recorded here (mac-app-plan.md Task 8): the default `npm --prefix electron run dist` must
produce this unsigned build even on a machine whose login Keychain already holds a signing
identity** — found on this exact build machine, carried from Task 5's report: a personal "Apple
Development" identity in the Keychain makes electron-builder auto-discover it and attempt to
codesign, which failed before `build/entitlements.mac.plist` existed (Task 8 adds that file) and
would otherwise sign the "unsigned" build silently, undermining this section's own "no signing
needed for that test to pass" claim. The fix, verified against electron-builder's own
documentation (<https://www.electron.build/docs/features/code-signing/code-signing-mac/>) while
wiring Task 8: set `CSC_IDENTITY_AUTO_DISCOVERY=false` **on the invoking shell**, not baked into
`electron/package.json`'s `dist` script itself —
`CSC_IDENTITY_AUTO_DISCOVERY=false npm --prefix electron run dist` — which disables the Keychain
auto-discovery this machine was hitting without touching `mac.identity`/`electron-builder.yml`
(the alternative, `mac.identity: null`, was rejected: a config-level `identity: null` overrides
`CSC_NAME` at signing time, which would also silently defeat §6.2's own preferred env-var-driven
signed build). Leaving the variable off the shared `dist` script, rather than hard-coding it
there, is what keeps §6.2's `npm --prefix electron run dist` command (run with `CSC_NAME`/
`APPLE_ID`/etc. set and `CSC_IDENTITY_AUTO_DISCOVERY` left unset) working unmodified for the
maintainer's own signed build — a script-level `CSC_IDENTITY_AUTO_DISCOVERY=false` prefix would
apply to every invocation of that script, signed build included, with no way for the maintainer to
override it short of editing the script back out. The build this repo's own agents and CI run
(never the maintainer's signed release) is therefore always
`CSC_IDENTITY_AUTO_DISCOVERY=false npm --prefix electron run dist`, not the bare script.

### 6.2 Exact commands (run by the maintainer, in this order)

**Prerequisite, one-time, maintainer's Apple ID:**
1. Enroll in the Apple Developer Program (apple.com/developer, currently $99/year).
2. In Xcode or the Apple Developer portal, create a **"Developer ID Application"** certificate;
   it lands in the maintainer's login Keychain as a `.p12`-exportable identity.
3. Generate an app-specific password for notarization: appleid.apple.com → Sign-In and Security →
   App-Specific Passwords, **or** create a notarization API key (Developer portal → Users and
   Access → Keys → App Store Connect API, "Developer" role is sufficient) — either works with
   `notarytool`; the API key does not expire the way an app-specific password can.

**Per-release, either via `electron-builder`'s own env-var-driven signing (preferred — it
performs steps 2-4 below automatically when these are set) or by hand:**

```bash
# electron-builder reads these automatically if set — no config change needed beyond
# mac.hardenedRuntime: true and mac.entitlements in electron-builder.yml (§1.1's config file):
export CSC_NAME="Developer ID Application: <Maintainer Name> (<TEAM_ID>)"
export APPLE_ID="<maintainer's apple id email>"
export APPLE_APP_SPECIFIC_PASSWORD="<the app-specific password from prerequisite 3>"
export APPLE_TEAM_ID="<TEAM_ID>"

npm --prefix electron run dist              # builds, signs, and (per config) notarizes in one pass
```

**Or, by hand, if not delegating to electron-builder's automation:**

**Amendment (mac-app-plan.md Task 8, 2026-09-04):** the sign step below originally read
`codesign --deep --force --options runtime …`. `--deep` on the SIGNING command (as opposed to the
VERIFY command two steps down, where it is the correct, recommended flag) is corrected here after
checking Apple's own guidance while wiring this task — an Apple DTS engineer's own words, on the
Apple Developer Forums: *"don't include the `--deep` flag"* for signing, citing
["`--deep` Considered Harmful"](https://developer.apple.com/forums/thread/129980). `--deep`
re-signs nested content with the OUTER bundle's flags/entitlements in one pass, which papers over
a wrong signature on a nested Framework or helper app rather than catching it — the correct shape
signs hierarchically, innermost first (nested `.framework`s and helper `.app`s each individually,
their own entitlements, before the top-level `.app`), which is exactly what electron-builder's own
signing automation (the preferred path just above) already does when `CSC_NAME` is set — this is
the strongest reason to prefer that path over the by-hand one below, not a merely stylistic
preference. The by-hand sequence below is corrected to drop `--deep` from the sign step; it does
NOT enumerate Electron's own nested-bundle layout (the exact set of helper `.app`s and
`.framework`s Electron 42 ships changes across Electron versions and is not this document's to
pin) — a maintainer taking the by-hand path for a bundle with nested content they need to sign
individually should reach for `@electron/osx-sign` (the library electron-builder itself uses
internally) rather than hand-rolling the hierarchy, or simply use the preferred env-var path
above, which needs no such hand-rolling at all.

```bash
# 1. sign, hardened runtime, with the entitlements file electron-builder.yml already points at.
# NO --deep (see the amendment above) -- correct only for a bundle with no nested content needing
# its OWN signature; a bundle that does needs the hierarchical (innermost-first) approach instead,
# e.g. via `@electron/osx-sign`, or the preferred electron-builder env-var path above.
codesign --force --options runtime \
  --entitlements electron/build/entitlements.mac.plist \
  --sign "Developer ID Application: <Maintainer Name> (<TEAM_ID>)" \
  "dist/mac-arm64/Hephaestus.app"

# 2. verify the signature before submitting (catches a bad entitlements file early)
codesign --verify --deep --strict --verbose=2 "dist/mac-arm64/Hephaestus.app"

# 3. zip for submission (notarytool wants a zip, dmg, or pkg — not a bare .app)
ditto -c -k --keepParent "dist/mac-arm64/Hephaestus.app" "dist/Hephaestus.zip"

# 4. submit and wait (minutes, typically) for Apple's automated notarization
xcrun notarytool submit "dist/Hephaestus.zip" \
  --apple-id "<maintainer's apple id email>" \
  --team-id "<TEAM_ID>" \
  --password "<the app-specific password>" \
  --wait

# 5. staple the notarization ticket to the .app itself, so it verifies OFFLINE later
xcrun stapler staple "dist/mac-arm64/Hephaestus.app"

# 6. confirm Gatekeeper now accepts it outright
spctl --assess --type execute --verbose "dist/mac-arm64/Hephaestus.app"
# expect: "…accepted" and "source=Notarized Developer ID"
```

**`entitlements.mac.plist`** — a new file, maintainer-reviewed before first use (it is
security-relevant even though it contains no secret): the hardened runtime's default posture is
"deny everything not explicitly entitled," and this app needs at minimum
`com.apple.security.cs.allow-jit` **false** (unneeded — no JIT) and nothing else beyond the
defaults, because `gui.md` §6.3 already ruled the app itself is **not** sandboxed
(`com.apple.security.app-sandbox` omitted, matching Claude.app's and ChatGPT.app's own
entitlements per the forensics cited there) — an agent that edits arbitrary files cannot be
sandboxed and still do its job. The entitlements file's own comment should say this, citing
`gui.md` §6.3 by name, so a future reader does not "helpfully" add the sandbox entitlement back.

---

## 7. `check_boundaries.py` — new rows

Two edits to `scripts/check_boundaries.py`'s existing electron half (~line 635 on), in the same
commit as the packaging work that needs them (the map's own discipline, stated at the top of that
section: *"edited deliberately in the same commit as any change that needs them"*):

```python
ELECTRON_EXTERNAL: dict[str, set[str]] = {
    "dependencies": set(),
    "devDependencies": {
        "electron", "@playwright/test", "typescript", "@types/node",
        "electron-builder",  # NEW — mac-app.md §1.1: packages the .app; build-time only,
                              # never imported by electron/src/*.js, never inside the bundle.
    },
}

ELECTRON_FORBIDDEN: list[tuple[str, str]] = [
    # ... the existing seven, unchanged ...
    ("contextBridge", "mac-app.md §3.1 (menu items reach the renderer via sendInputEvent, "
                       "never a preload/contextBridge API — electron-shell.md §5.2 still holds)"),
    ("ipcRenderer", "mac-app.md §3.1 (same ruling; no IPC channel exists in either direction)"),
]
```

The two new `ELECTRON_FORBIDDEN` entries are **this document's own**, not electron-shell.md's —
they did not need to exist when no menu, badge, or picker code existed to be tempted into reaching
for the shortcut they forbid. Recorded as new rows rather than silently folded into the existing
seven, so `git blame` on that list tells the same story this document does.

**Identifier rules, not import rules, for the two new entries** — matching `electron-shell.md`
§8.2's own "why identifiers and not a layer map" reasoning: `electron/src/` is still a handful of
files with no interesting graph, even with `menu.js`/`badge.js`/`project.js` added, so a string
scan stays the right tool.

**No change to the import rule** (`electron/src/` may not resolve into `web/`) — nothing in this
document's design reads or writes `web/src/`.

---

## 8. Test plan

Three layers, extending `electron-shell.md` §9's two exactly the way that section's own "if the
shell grows, the suite grows with it" (§11, S7) anticipates.

### 8.1 Layer 1 — `npm --prefix electron run test` (pure functions, `node --test`)

- `resolveBinary`'s new third rung (§5.1): `$HEPHAESTUS_BIN` still wins when set even if
  `packaging.isPackaged`; the bundled path wins over `$PATH` when packaged and the file exists;
  an absent bundled file at a packaged path falls through to `$PATH`, not a hard failure.
- `applyBadgeState(prev, next)` (§4.2): pure, table-driven — approval opens → badge shows;
  approval closes → badge clears; a turn ends with a reason → a notification fires exactly once
  (not once per poll while the end-reason attribute is still present); `connected: false` → no
  badge/notification change, regardless of what the other fields say.
- Recents list (§5.4): dedupe by realpath, cap at N, most-recent-first, survives an entry whose
  directory no longer exists (skipped on read, not a crash), and `removeRecentProject` drops one
  entry by exact path (2026-10-04). `userDataOverride` accepts a non-empty absolute
  `HEPH_ELECTRON_USER_DATA` and nothing else.
- `check_boundaries.py`'s own self-check (mirroring Task 1's original four plants,
  `electron-shell-plan.md` Task 1): planting `contextBridge.exposeInMainWorld` or `ipcRenderer` in
  a scratch file under `electron/src/` fails the check with the new §7 message; revert.

### 8.2 Layer 2 — Playwright `_electron` against the **built** `.app`

A new spec, `electron/tests/e2e/packaged.spec.ts`, alongside (not replacing) `shell.spec.ts`.
`electron-shell.md` §9.2's four assertions are unchanged and still the right ones for `electron .`
itself; this new spec exercises the **packaged path specifically**:

1. Build `electron-builder --dir` (the fast, unsigned, no-DMG output — a `.app` directory tree,
   not a distributable) into a temp `dist/` before the suite runs, mirroring `electron-shell.md`
   §9.4's own reasoning for not depending on a `globalSetup` cargo/npm chain: this spec's own
   harness runs the build once, explicitly, the way `gui.test.js`'s tests fail loudly (never
   skip) if the binary they need is missing.
2. Launch the **built `.app`'s own executable** (`Hephaestus.app/Contents/MacOS/Hephaestus`), not
   `electron .` — this is the whole point of the new spec: it proves packaging did not silently
   change behavior `shell.spec.ts` already proved for the dev-run form.
3. **Corrected (mac-app-plan.md Task 8, 2026-09-04): the claim below that "the built app has no
   cwd argument" was measured false while wiring `packaged.spec.ts`.** `_electron.launch({
   executablePath, cwd, env })` DOES honor `cwd` for a packaged executable — Playwright spawns the
   given `executablePath` with `options.cwd` exactly as it does for the Electron-resolved case
   `shell.spec.ts` already uses, and `process.cwd()` read back inside the launched app matched the
   temp project directory exactly (measured by a throwaway probe script, not assumed). The spec
   therefore uses the **same** `cwd` mechanism `shell.spec.ts` already uses (rung 1 of `main.js`'s
   `runLaunchSequence`, §5.4) rather than the `HEPH_PACKAGED_TEST_PROJECT_DIR` escape hatch this
   section originally proposed — no new `main.js`-read env var was added, and Task 8's file list
   stayed `electron/tests/**`/`electron/playwright*.config.ts`/`electron/package.json` scripts
   only, with zero changes under `electron/src/`. ~~Because the built app has no cwd argument the
   way `_electron.launch({ args: [...] })` supplies one, this spec cannot rely on §5.4's real
   `dialog.showOpenDialog` (Playwright cannot drive a native macOS open panel) — it instead sets an
   environment-only escape hatch for the test, `HEPH_PACKAGED_TEST_PROJECT_DIR`, read by `main.js`
   only to skip the dialog and go straight to `spawnGui` with that path~~ (struck through rather
   than deleted, so a reader comparing this document against `mac-app-plan.md`'s own prediction can
   see exactly what changed and why).
4. Asserts the same three things `shell.spec.ts` assertions 1-3 assert (the seam, first light,
   the unprivileged renderer) — proving packaging changed *how the binary and picker are found*,
   not *what the shell does once it has a URL*.
5. Teardown identical to `harness.js`'s existing discipline (kill the daemon by registry pid,
   remove the temp tree). Since 2026-10-04 each launch also gets its own `HEPH_ELECTRON_USER_DATA`
   temp directory (electron-shell.md §5.5), removed with the rest, so the spec never writes the real
   recents list — which needs a `.app` built after that change, since the `.app` carries its own
   copy of `main.js`.

### 8.3 Layer 3 — the coordinator's own hand-run smoke, with screenshots

Not automated — this is the "drive the real app before handover" discipline this coordinator
already applies to other work. Steps, each with a screenshot:

1. `npm --prefix electron run dist` from a clean `dist/release` build (§5.2's three-command
   sequence run first).
2. Double-click the produced `.app` from Finder (not `open` from a terminal — the terminal case is
   already covered by §8.2; Finder is the actual user path). Screenshot: any Gatekeeper prompt
   (§6.1's "no prompt" or "right-click to open" case, since this is a locally-built app).
3. First launch, no recents: the native folder picker appears. Screenshot. Choose a real project
   directory.
4. The window opens, reaches the transcript, `data-conn="connected"`. Screenshot.
5. Trigger an approval against a scripted or live daemon (the same scripted-daemon fixture
   `web/tests/e2e/` already has, per `electron-shell.md` §9.4's own note that a shell test should
   not invent a second daemon story where a fixture already exists — this smoke step is the one
   place borrowing that fixture, by hand, not from an automated suite, is in scope). Screenshot
   the Dock badge changing.
6. Let the turn finish (or interrupt it) with the app **backgrounded** (another app frontmost).
   Screenshot the macOS notification.
7. Quit the app mid-turn (a fresh one) via Cmd-Q; confirm via `ps`/Activity Monitor that the
   daemon process is still running, then wait out the idle-shutdown window (or use
   `--idle-shutdown` on a `serve` invocation directly for a faster manual check) and confirm it
   exits on its own — the same property `shell.spec.ts` assertion 4 proves automatically for the
   dev-run form, walked by hand here for the packaged one.
8. File → Switch Project…, choose a second directory, confirm exactly one window exists throughout
   and the first daemon is untouched (`ps` again). (Since 2026-10-04 two windows overlap at the same
   position for one step while the old one closes — §5.4's amendment — so look for one window left,
   not for a moment with one.)
9. *(2026-10-04)* File → Open Project…, press Cancel: the window and project stay, and the app does
   not quit. Choose a directory that makes `hephaestus gui` fail (the home directory will do): an
   alert appears and the current window stays.
10. *(2026-10-04)* Click the sidebar's project button. Screenshot: the native menu opens at the
    button's bottom-left corner, the current project checked. Pick another project and confirm the
    switch. Then File → Open Recent shows the same list.
11. *(2026-10-04)* Click the current project's row, in File → Open Recent and in the popup: nothing
    happens and the row stays checked. Switch from project A to project B, delete A's folder in
    Finder, then choose A in File → Open Recent: an alert says the folder no longer exists, the
    window stays on B, and A is gone from the menu.

---

## 9. Version accounting — predicted deltas

Following `docs/experiments/README.md`'s own recording discipline (measure as a delta, cite the
absolute where it matters, record a falsified sub-prediction rather than smoothing it over):

| Surface | Predicted delta |
|---|---|
| `crates/` | **Zero.** No new flag, no new verb, no protocol change. Same claim electron-shell.md §0 already proved for the shell itself, extended. |
| `web/src/` | **Zero.** No Electron-awareness added (§1.3 item 3 unchanged); the badge/notification seam reads `data-*` attributes that already exist for the Playwright suite, and adds none. |
| `PROTOCOL_VERSION` | **Zero.** No method, notification, or capability added — §0's own claim. |
| `electron/src/` | **~6 new files, ~2 extended.** New: `menu.js`, `badge.js`, `project.js`, and their `tests/*.test.js` counterparts (3 files) plus `tests/e2e/packaged.spec.ts`. Extended: `gui.js` (`resolveBinary`'s third rung), `main.js` (wiring the three new modules plus the picker/recents flow), `failure.js` (a fourth, non-failure "Help" document variant, §3.2). |
| `electron/build/` | **New directory.** `icon.svg` (committed), `make-icon.sh` (committed), `entitlements.mac.plist` (committed, maintainer-reviewed), `icon.icns`/`*.iconset/` (generated, gitignored). |
| `electron/package.json` | **+1 devDependency** (`electron-builder`, pinned exactly), **+1 script** (`dist`). `dependencies` stays `{}`. |
| `scripts/check_boundaries.py` | **+1 devDependency row, +2 forbidden-identifier rows**, both in `ELECTRON_EXTERNAL`/`ELECTRON_FORBIDDEN` — no new map, no new rule shape. |
| Docs | This document, `mac-app-plan.md`, `ASSUMPTIONS.md` (research artifacts, not yet applied to the repo); on ratification, `electron-shell.md` §7's table gains disposition notes for the three items this document reopens, and `docs/experiments/README.md` gains a result block once Task-level work actually lands (§0's own measurement). |

**What this table cannot predict, named honestly (matching electron-shell.md's own "the fragility
is the reason the contract is pinned in a spec rather than left as an accident" stance):** the
exact file count for `menu.js` depends on Task 2's shortcut-sheet enumeration, which this document
has not performed (§3.1) — the count above is this document's best estimate, not a measured
figure, and the plan's own Task 6 (documentation closure) is where the real count gets recorded
against this prediction, the same way `electron-shell-plan.md` Task 6 recorded electron-shell.md
§0's real `git diff --stat` against its own prediction.

### 9.1 Measured (mac-app-plan.md Task 9, 2026-09-04)

`git diff --stat c8b3de9..4d971ba` (the pre-registration commit through Task 8's landing, the
whole plan's own span) against the table above:

| Surface | Predicted | Measured |
|---|---|---|
| `crates/`, `web/src/` | Zero | **Held.** `git diff --stat c8b3de9..HEAD -- crates web/src` is empty — zero lines. Constraint 1 unbroken across all eight tasks. |
| `PROTOCOL_VERSION` | Zero | **Held** — no new method, notification, or capability; nothing under `crates/protocol` changed (subsumed by the `crates/` zero above). |
| `electron/` (whole directory) | ~9 new, ~2-3 extended (implied by the `src/`/`build/`/`package.json` rows) | **20 files touched: 12 new, 8 modified**, +6,032/−158 lines. New: `build/entitlements.mac.plist`, `build/icon.svg`, `build/make-icon.sh`, `electron-builder.yml`, `playwright.packaged.config.ts`, `src/badge.js`, `src/menu.js`, `src/project.js`, `tests/badge.test.js`, `tests/e2e/packaged.spec.ts`, `tests/menu.test.js`, `tests/project.test.js`. Modified: `.gitignore`, `package-lock.json`, `package.json`, `playwright.config.ts`, `src/gui.js`, `src/main.js`, `tests/e2e/harness.js`, `tests/gui.test.js`. |
| `electron/src/` new/extended | New: `menu.js`, `badge.js`, `project.js`. Extended: `gui.js`, `main.js`, **`failure.js`** | **Held for the three new files and `gui.js`/`main.js`. `failure.js` is a falsified sub-prediction: it changed by zero lines.** Task 3's own amendment (§3.4) routed Help through the composer's slash-verb channel (`sendInputEvent` typing `/status` or similar) rather than the second-window `helpDocument` variant this section originally sketched, so the predicted fourth `failure.js` export was never needed. |
| `electron/package.json` | +1 devDependency, +1 script | **+1 devDependency held exactly** (`electron-builder` at `26.15.6`, the exact pin predicted in §1.1). **+1 script undercounted: measured +3** (`predist`, `dist`, and `e2e:packaged` — the last one not named in this table because §8.2's decision to keep the packaged suite in its own config, rather than folding it into the default `e2e` glob, was the implementer's own call per the plan's Task 8 text, made after this table was written). `dependencies` stays `{}` as predicted. |
| `scripts/check_boundaries.py` | +1 devDependency row, +2 forbidden-identifier rows | **+1 devDependency row held** (`electron-builder`, with the exact comment sketched above). **+2 forbidden-identifier rows is a falsified sub-prediction: measured +0.** `ELECTRON_FORBIDDEN` still holds the original seven strings from `electron-shell.md` §8.2 — `contextBridge` and `ipcRenderer` were never added, across Tasks 1-8. The property they would have enforced (`grep -c "contextBridge\|ipcRenderer" electron/src/**/*.js` is 0) holds by inspection today, but it is enforced by nobody rereading this table, not by the boundary script — a real gap against this document's own §7, not a smoothed-over detail. |
| Docs | This document, plan, `ASSUMPTIONS.md`; on ratification, `electron-shell.md` §7 and `docs/experiments/README.md` | **Held** — all landed in this same task (Task 9). |
| `.app` size | Not predicted (no row existed for it) | **295 MB**, unsigned `--dir` build (Task 8's report); the bundled `hephaestus` binary inside it is byte-identical to the standalone `cargo build --release` output — **19,232,896 bytes**, first measured in Task 5's report and reconfirmed unchanged through Task 8. |
| Test count | Not predicted | **92** `node --test` cases at Task 8's own gate (`npm --prefix electron run test`), up from the original shell's 42; `e2e` and `e2e:packaged` both green in the same gate run, `packaged.spec.ts` asserting 7 menu labels install correctly against the built `.app`. |

**Two more findings recorded here rather than smoothed over, both surfaced by this task's own
closure pass rather than by an implementing task's own report:**

- **§8.2 item 3's "no cwd argument" claim was itself false**, measured while wiring Task 8 —
  corrected in place at §8.2 above (struck through, not deleted) rather than repeated here as a
  version-accounting line, since it is a mechanism correction, not a file-count one.
- **§3.3's "menu enable/disable is a natural v1.1 follow-on, named here as a gap rather than
  built" undersold its own timeline** — Task 7 built exactly that inside v1, driven by the same
  poll §4 already required; corrected in place at §3.3 above.

---

## 10. What this document does not touch

- **Windows/Linux packaging.** Out of scope entirely — Constraint 7 (Unix-only) plus `.icns`
  being a macOS-only format plus `gui.md` §6.3's bar being stated for macOS's own Gatekeeper.
  Nothing here is written toward either.
- **Auto-update.** `electron-shell.md` §6's pricing table stands unchanged and unrevisited; this
  document's `electron-builder` config carries no `publish` block, which is the documented way to
  keep its update-checking machinery entirely inert rather than merely unconfigured.
- **The Mac App Store.** A fourth distribution channel with its own sandbox requirement (which
  `gui.md` §6.3 already rules incompatible with an agent that edits arbitrary files) and its own
  review process for one user's own machine — not sized for this repo, not attempted here.
- **`crates/`, `web/src/`, the protocol.** §9's table, restated.

---

## 11. Objections

**S8 — "A native menu that fires synthetic key events is more fragile than it looks, and F4 is
named as a real risk. Why not just build the minimal preload §5.2 already anticipates as the
trigger for reversing itself?"**
Because §5.2's own trigger clause sets a higher bar than "convenient": *"even then the first
question is whether the daemon should serve it, because the daemon is where the TUI and any
future client would need it too."* A menu accelerator is not a capability the TUI or a browser tab
would ever need — it is specific to having a native menu bar at all, which only this shell has.
That is exactly the case where a shell-local main-process mechanism (`sendInputEvent`) is the
right size, and a preload — which would live *between* the shell and the identical web build,
exactly the seam `electron-shell.md` §1.3 exists to keep empty — is the wrong one. If F4 fires in
practice, the honest next move is dropping the affected menu item, not reaching for the bridge on
the first sign of friction.

**S9 — "Polling the DOM every 1.5 seconds from the main process is a hack, not a design."**
It is a small, named, read-only hack, and the alternative is worse: the shell either speaks the
protocol itself (a second, untested WebSocket client living in `electron/`, directly contradicting
Constraint 4) or gets a bridge (contradicting §5.2 for a feature §7 itself called optional). A
poll over attributes the page already computes and already exposes to an external reader (the
Playwright suite) is the smallest correct answer, and it is named as exactly what it is —
`applyBadgeState`'s own pure-function boundary is what keeps the "hack" contained to one
`executeJavaScript` call rather than spreading through the module.

**S10 — "Arm64-only is a bet on hardware this document cannot verify. Why not just build
universal2 and skip the question?"**
Because building for hardware nobody has asked for is exactly the kind of unprovenanced padding
this repo's own constants discipline exists to catch — and because reversing it, if wrong, costs
one more `cargo build` and one `lipo` call (§5.3), not a redesign. It is named as the
single most likely assumption to need reversing (ASSUMPTIONS.md) precisely because it is cheap to
be wrong about and easy to fix.

---

## 12. Open questions (this document's own, parallel to electron-shell.md §12)

**Q7 — Does `--idle-shutdown` matter more once a packaged app exists?** `electron-shell.md` Q1
declined to add a passthrough flag for the dev-run shell's own convenience. A packaged app that a
non-developer quits and reopens rapidly (testing the picker, say) hits the same 300s window; still
not this document's to fix (it is a `cli`/`gateway` change), restated here because packaging makes
the daemon's lifetime more visible to a user who does not think in terms of "daemons" at all.

**Q8 — Should "Switch Project…" remember per-project window position/size?** Not built (§5.4
keeps it stateless beyond the recents list itself) — `electron-shell.md` §4.1 already rejected
per-window persisted state for the *unpackaged* shell (opencode's `window-state.ts` cited as the
cost), and nothing about packaging changes that argument.

**Q9 — Is `sips`/`iconutil`'s SVG rasterization reliable enough across the macOS versions the
maintainer might build on, or does §2.2's pipeline need the `qlmanage` fallback on day one rather
than as a contingency?** **Resolved (Task 4, 2026-09-03): `sips` cannot read SVG at all on this
build machine's macOS 26** — the fallback is not a contingency, it is day one's own path.
`make-icon.sh` rasterizes via `qlmanage -t -s 1024 -o . icon.svg` first, then `sips` for the rest
of the size ladder from that one PNG, exactly the fallback sequence §2.2 sketched. One more finding
from the same task, not anticipated by §2.2: `iconutil` does **not** fail on an incomplete
iconset (a missing size silently produces a `.icns` short a resolution rather than erroring), so
`make-icon.sh` checks the iconset directory is complete itself before calling `iconutil`, rather
than trusting `iconutil`'s own exit code the way §2.2's sketch implicitly did.

---

## Appendix — proposed `docs/experiments/README.md` row (not yet written to that file)

Drafted here in the existing rows' own form (hypothesis stub / evidence trail) so `mac-app-plan.md`
Task 9 has a starting point rather than a blank cell — **not applied to the real file by this
document**, because nothing has landed yet and that file's own discipline (CLAUDE.md, and every
existing row) is to record a **result**, not a plan:

> **GUI client — Electron mac app (packaged).** Hypothesis stub: turning the proven, unpackaged
> Electron shell (gui.md §8 item 10, confirmed 2026-08-31) into a signed, double-clickable `.app`
> costs `electron/`-local code only, plus a packaging config, an icon, a scoped native menu, and
> a read-only badge/notification seam — zero changes to `crates/`, zero to `web/src/`, zero
> protocol additions — and specifically answers the two of `electron-shell.md` §6's three
> deferral reasons that were reasons rather than facts (no project picker; no signing identity
> meeting `gui.md` §6.3's bar). Evidence trail: `docs/design/mac-app.md`,
> `docs/plans/mac-app-plan.md`. **Result: not yet run — this row is pre-registered, not
> measured**, per this repository's own "a hypothesis without a result on purpose" convention
> (CLAUDE.md's own todo-tool paragraph is the precedent for stating that plainly rather than
> leaving the row silently blank).
