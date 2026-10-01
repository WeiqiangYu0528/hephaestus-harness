# Assumptions taken on the maintainer's behalf

**Dispositions (mac-app-plan.md Task 9, 2026-09-04).** All eight tasks that could act on these
assumptions have now landed; each entry below is re-marked **held** (the code shipped exactly what
the assumption predicted), **amended** (the code shipped something the assumption's own text
already anticipated might need to change, and it did), or **awaiting ratification** (a fact this
coordinator still cannot observe, unchanged by anything landing in code). A disposition line is
added to the top of each numbered item; the item's own original text is otherwise untouched, so a
reader can see the prediction and the outcome side by side rather than a rewritten prediction.

The maintainer's order was one sentence — *"You can work on the mac desktop app task!"* — given
while away. Everything below is a decision this coordinator made in order to produce
[mac-app.md](../design/mac-app.md) and [mac-app-plan.md](mac-app-plan.md) without stopping to ask, per the
"research before asking" and "proceed under recorded assumptions" instruction. **None of this is
applied to the repo.** Each entry: the assumption, the alternative(s) considered, and the reason
this one was picked over them. Ordered roughly by how load-bearing a wrong guess would be.

---

## 1. Target chip: `arm64` only, not universal2

**Disposition: AWAITING RATIFICATION.** Shipped exactly as assumed — Task 5 built and bundled
`arm64` only, and the universal2 path remains documented (§5.3) but unbuilt. Nothing about landing
the code answers the one question this item cannot answer from the repository: whether the
maintainer's own hardware, or any machine they intend to hand this `.app` to, is Intel. Still #1
on the ratify-first list below.

**Assumption.** The packaged app ships an Apple-Silicon-only `hephaestus` binary; Intel Macs are
unsupported in v1.

**Alternative considered.** Build universal2 (`arm64` + `x86_64` via `lipo`) from day one, so the
`.app` runs on any Mac from the last decade.

**Why arm64 was picked.** `design.md` 1.3's "one user" framing, cited throughout
`electron-shell.md` (e.g. §6 reason 3, "there is no distribution channel and one user"), points at
the maintainer's own machine as the only real target, and every Mac Apple has sold since late 2020
is Apple Silicon. Nothing in any file this coordinator read states the maintainer's actual
hardware.

**Why this is the top item to ratify.** It is the one assumption this coordinator has **no way to
verify** from the repository alone (unlike, say, the packaging tool choice, which the peer repos'
own `package.json` files settle by precedent) — it is a fact about a physical machine, not a
design tradeoff. It is also cheap to reverse (mac-app.md §5.3 spells out the exact `lipo` addition),
which is why it was picked as the default rather than hedged by building both immediately: building
for unconfirmed hardware costs a `cargo build --target x86_64-apple-darwin` and a `lipo` call
nobody may ever need, which is exactly the "seemed reasonable" padding this repo's constants
discipline argues against. **If the maintainer's own machine, or a machine they intend to hand
this app to, is Intel, this flips immediately and cheaply.**

---

## 2. Native menu items reach the renderer via `sendInputEvent`, not a preload

**Disposition: AMENDED, and confirmed working after the amendment.** The item's own "confidence:
medium" text named this the most likely design assumption to need reversing, and it did need
reversing in part: Task 2's inventory found no existing shortcuts for the Session/View items to
simulate at all (see mac-app-plan.md Task 2's own "falsified premise" note), so Task 3 widened the
mechanism to two channels — composer slash-verb typing and `data-*` hook clicks, both still via
`sendInputEvent`/read-only `executeJavaScript`, never a preload — rather than reaching for the
bridge this item's own "if F4 fires" clause named as the fallback. **F4 itself did not fire** for
either exercised channel in Task 3's manual run; the approval-key path (`a`/`Shift+A`/`d`, real
`sendInputEvent`, no synthesis needed) remained F4's most likely site and was exercised
successfully by Task 7's own by-hand check ("a real approval badged 1, allow-once cleared it").
No preload was ever built; `electron-shell.md` §1.3 item 3 stands unchanged.

**Assumption.** Menu-to-page communication (mac-app.md §3) is done by simulating the exact
keystroke an existing web-client shortcut already binds, via Electron's `webContents.sendInputEvent`
— never a `contextBridge` API, never IPC.

**Alternatives considered.**
- **A minimal preload/`contextBridge` bridge**, exposing something like
  `window.__hephaestusShell.dispatch("newSession")`. This is the shape every peer harness in the
  corpus (opencode, hermes, grok-bot — all cited at length in `electron-shell.md` §5.2) actually
  uses, and it is more robust than a synthetic key event (no dependency on focus, on the page's
  own listener implementation, or on Chromium's `isTrusted` handling of injected events — this
  document's own named risk F4).
- **`executeJavaScript` calling into a global the page exposes for testing** (if one exists) —
  rejected without investigation, because this coordinator did not find one, and inventing a
  first one for this purpose would itself be the kind of new capability being avoided.

**Why `sendInputEvent` was picked over the bridge.** `electron-shell.md` §1.3 item 3 states, as a
load-bearing invariant proven by a Playwright test (`shell.spec.ts` assertion 3), that *"the web
client contains no Electron branch… The client cannot tell, and must not ask, which host it is
in."* A `contextBridge` global — even one the browser build never calls — is a fact **about the
renderer's own `window` object** that assertion 3's own key-enumeration check would need a
carve-out for, and §5.2's own "the named trigger for reversing this" sets a bar higher than
"convenient" (*"whether the daemon should serve it, because the daemon is where the TUI and any
future client would need it too"*) — a menu accelerator fails that bar outright, since no other
client has a menu. `sendInputEvent` keeps the renderer provably identical to the browser build in
every way `shell.spec.ts` already checks, at the cost of the fragility named as F4.

**Confidence: medium.** This is the single most likely *design* (as opposed to *fact-about-the-
world*) assumption to be overturned by implementation — if F4 fires in Task 3/7's testing (a
shortcut that does not respond to a synthetic event), the honest next move named in mac-app.md §3.1
is dropping that menu item, not reaching for the bridge reflexively. A maintainer who considers
menu robustness more important than the "zero Electron-awareness in the client" invariant might
choose to reopen §5.2 deliberately instead — that is their call, not one this document makes for
them by default.

**Amendment (Task 3, 2026-09-03) — confirmed and narrowed.** Task 2's own inventory
(`scratchpad/mac-app/shortcuts.md`) found that this assumption's own premise ("wired via
`sendInputEvent`, never `executeJavaScript`") would leave mac-app.md §3.2's Session/View items
with nothing to wire at all — none of New Session/Compact/Sessions/Model/Skills/Toggle Bench/
Toggle Theme has an existing `web/src/` keybinding to simulate. Task 3 widened the mechanism
(not the keybinding set — Constraint 19 stands) to two channels: (1) the composer's own slash
commands, reached by focusing the composer's existing `aria-label="message"` textarea via
`executeJavaScript` and then typing the verb via `sendInputEvent` `char` events plus a keyDown/
keyUp Enter pair; (2) click-through on the page's existing `data-*` hooks
(`[data-bench-toggle]`) via `executeJavaScript`, and the real `a`/`Shift+A`/`d` approval keys via
ordinary `sendInputEvent`. `.focus()`/`.click()` on an existing, page-rendered selector add no
capability to the page (no global, no listener, no value passed in) — the same "read-only
relationship to the page" argument this item already makes for item 3's poll, extended from
*reading* a value to *invoking* an existing DOM method the page already exposes to a real user's
input. Verified against the real, built app (`npm --prefix electron start`, a real `hephaestus`
binary): the menu installed correctly, `enabled` flags tracked live page state, and both channels
fired successfully (`Help > Status` via channel 1, `View > Toggle Bench` via channel 2) — F4 did
not fire for either exercised path in this manual run, though the approval-key path (a/Shift+A/d)
was not exercised (no pending approval in the smoke session) and remains F4's most likely site,
per `shortcuts.md` §5. Full text: `scratchpad/mac-app/AMENDMENT-task3.md`.

**Amendment (2026-10-01, the macOS restyle's review B) — the approval keys left the menu.** The
Approve items no longer send `a` / `Shift+A` / `d` through `sendInputEvent`. Each clicks its own
button, by `[data-approval-decision="allow_once"]`, `"allow_always"` or `"deny"` (channel 2,
`electron/src/menu.js`'s `APPROVAL_DECISION_SELECTORS`), and the old key-sending code
(`fireApprovalKey`, `onApprovalKey`) is deleted. That retires the approval-key path as F4's "most
likely site" above: channel 1's slash typing is now the only `sendInputEvent` use left. Why the keys
had to go: the takeover's keys are `a` = allow once, `Shift+A` = allow always, `d` / `Esc` = deny, and
they answer only once you have stopped typing for a second (Firefox's `security.dialog_enable_delay`,
1000 ms, `web/src/constants.ts`'s `KEY_ARM_DELAY_MS`), and never when a text field has focus. A
synthetic key sent from the menu would have done nothing in either case. **Keys work once you have
stopped typing for a second; buttons always work**, and a menu click is a button click. `mac-app.md`
§3 carries the same amendment; `web-client.md` §7.1 has the web side.

---

## 3. Dock badge and notifications observe the page via a read-only DOM poll, not a bridge

**Disposition: HELD.** Task 7 shipped exactly this — `badge.js`'s `applyBadgeState` (pure) plus
one `pollLoop` reading `data-session-status`/`data-approval`/`data-turn-end-reason` via
`executeJavaScript`, no bridge, no `web/src/` change, `check_boundaries.py` green. Confirmed by
hand: "a real approval badged 1, allow-once cleared it, one notification on turn end" (Task 7's
own report). The poll interval item flags as low-medium confidence stays exactly that: **1500ms,
still `PROVENANCE: NONE`** in `electron/src/badge.js` — no task measured or revised it, and none
was asked to.

**Assumption.** `badge.js` (mac-app.md §4) learns "an approval is pending" / "a turn just ended"
by periodically calling `webContents.executeJavaScript` to **read** existing `data-*` test
attributes — never by the renderer pushing state to the main process.

**Alternative considered.** The same minimal preload as item 2 above, but in the *other*
direction: the renderer calls `window.__hephaestusShell?.reportState(...)` when its own state
changes, main process listens.

**Why the poll was picked.** Same §1.3 item 3 argument as item 2, made stronger here: a
push-based bridge requires the **web client itself** to call something Electron-specific — an
actual, unavoidable `web/src/` change (even if guarded by `typeof window.__hephaestusShell !==
"undefined"`), which is not merely against the spirit of Constraint 1, it is Constraint 1. A
read-only poll from the main process needs **no** cooperation from the page at all — it reads
attributes the page already renders for an existing, trusted external reader (the Playwright
suite), so it is a genuinely zero-`web/src/`-change design, not a smaller version of a change.

**Confidence: high** that the *mechanism* is right, given Constraint 1's strictness; **low-medium**
on the *poll interval* (1500ms, mac-app.md §4.3), which is explicitly recorded as
`PROVENANCE: NONE` rather than dressed up — that number is genuinely a guess and is named as one.

---

## 4. Packaging tool: `electron-builder`, not `@electron/forge` or `@electron/packager`

**Disposition: HELD.** `electron-builder` landed at `26.15.6` — the exact pin this item named,
verified against `npm view` at Task 1's implementation time as instructed. `dependencies` stays
`{}`; the tool lives only in `devDependencies`, exactly as designed. No maintainer preference to
the contrary has surfaced, so this remains the lowest-risk-to-have-guessed item on the ratify list
below, unchanged.

**Assumption.** `electron-builder`, pinned to `26.15.6`.

**Alternatives considered.** `@electron/forge` (Electron's own official tool) and
`@electron/packager` (the bare minimum). Full comparison in mac-app.md §1.1.

**Why `electron-builder`.** This is the **lowest-confidence-required** assumption in this
document, because it is not really a guess — it is precedent: all three peer harnesses this
repo's own design docs already cite at length for other Electron decisions (opencode, hermes,
t3code) independently converged on `electron-builder`, at the same `26.15.x` line. The repo's own
established method for picking an unprovenanced constant *is* "check what the corpus converges
on" (verbatim the reasoning `electron/src/constants.js` already uses for the Electron major
version and the default window size) — this assumption applies that existing, sanctioned method
to a new question rather than inventing a new one.

**What would change this.** If the maintainer already has a preference (e.g. familiarity with
Forge from another project) that this coordinator has no visibility into, that preference should
win over corpus convergence — this is recorded as an assumption specifically so it is easy to
overrule, not because the coordinator expects it to be wrong.

---

## 5. Project picker: Electron's native `dialog.showOpenDialog`, not a custom in-app screen

**Disposition: HELD.** Task 6 shipped exactly this — `chooseProjectDirectory` takes an injected
`dialogFn`, the recents list is a plain JSON file under `userData` (realpath-deduped, capped —
see item 6's own honesty below for the cap's provenance), and "Switch Project…" re-runs the
picker → `spawnGui` → `createWindow` sequence in the same process. Confirmed by hand: "switching
opened a second daemon while the first stayed alive" was the failure mode checked for and it did
**not** happen (Task 6's own report, checked by pid). No second renderer surface was built.

**Assumption.** First-launch (and "Switch Project…") project selection uses the OS's own folder
picker, called from the main process — no new renderer UI, no `web/src/` change.

**Alternative considered.** A small onboarding screen rendered by the page itself (the shape
`gui.md` §2.5's own citation of opencode's `onboarding.ts`/`isFirstLaunchOnboardingPending`
describes) — richer (can show recents inline, validate "is this a git repo" before committing,
etc.) but requires **either** a `web/src/` change (forbidden) **or** a second, shell-authored
renderer surface loaded via a second `data:`/`file:` document (which `electron-shell.md` §1.3
item 1's "the shell ships no renderer assets" and §1.1's "no custom scheme, no `file://`" would
both need reopening to allow, for a UI screen with real interactivity — a much larger ask than
`failure.js`'s existing static, inert `data:` document).

**Why the native dialog.** It costs nothing new — no dependency, no forbidden identifier, no
`web/src/` change — and `gui.md` §7.6's own "asking is the wrong shape… the process already
answers" ruling is specifically about the case where the *daemon* could answer and a browser
picker would ask redundantly; a packaged app's first launch is exactly the case `gui.md`'s own
Amendment 5 note (quoted at the top of mac-app.md) says is different: *"no process knows the
project, so a picker is unavoidable."* Given a picker is unavoidable, the native OS one is the
smallest correct answer. **Recents as a plain menu submenu**, rather than a richer recents *screen*,
follows the same reasoning at a smaller scale.

**Confidence: high.** This is closest to derived-from-the-spec rather than guessed — the "no new
renderer surface" constraint does most of the deciding once Constraint 1 and §1.3 item 1 are taken
as given, which they are (unamended) throughout this whole document.

---

## 6. Icon pipeline: `sips`/`iconutil`, committing only the SVG source

**Disposition: AMENDED on the specific point this item's own "confidence: medium" flagged.** The
overall shape held (`icon.svg` committed, `.icns`/iconset gitignored, generated by a new script,
zero new npm dependency) — but the *rasterization step itself* needed the `qlmanage` fallback on
day one rather than as a contingency: `sips` cannot read SVG at all on this build machine's
macOS 26, resolving mac-app.md §12 Q9 (see that document's own updated Q9 for the mechanism and
one more finding, `iconutil`'s silent tolerance of an incomplete iconset, that neither this item
nor §2.2 anticipated). A "medium confidence" call this item flagged in advance, resolved cleanly
and quickly (Task 4, same day) rather than surfacing as a surprise later.

**Assumption.** `electron/build/icon.svg` is hand-authored and committed; `.icns`/intermediate
PNGs are generated at package time by a new shell script and gitignored.

**Alternative considered.** Commit the generated `.icns` directly (skip the script), or use an npm
icon-generation package (`electron-icon-builder` and similar exist).

**Why the script, and why gitignored output.** An npm icon package would need a new
`ELECTRON_EXTERNAL` row and a justification for a dependency that exists to do exactly what two
already-installed macOS command-line tools already do — a worse trade than `electron-builder`'s
(which earns its dependency by doing something `sips`/`iconutil` cannot: signing orchestration).
Committing the generated `.icns` was considered more seriously — icons are small and stable, unlike
`web/dist` — but was rejected for consistency: this repo's own rule is that a build artifact
derived from a committed source is regenerated, not tracked (`web/dist` itself, and now
`icon.icns` from `icon.svg`), and a `.icns` regenerating in under a second from a script costs
nothing to keep that way.

**Confidence: medium** on the SVG-rasterization step specifically (`sips`'s SVG support has
varied across macOS releases) — this is mac-app.md's own Q9, and Task 4 of the plan is scoped to
find out and record which of the two documented paths (`sips` directly, or the `qlmanage`
fallback) actually works on the implementer's machine, rather than this document guessing.

---

## 7. `CFBundleIdentifier` placeholder: `dev.hephaestus.app`

**Disposition: AWAITING RATIFICATION.** `electron-builder.yml`'s `appId` shipped with this exact
placeholder (Task 1) and nothing since has changed it — by design, since only the maintainer can
pick the real one. Listed among the maintainer-only items in mac-app-plan.md (item 6) as a
standing "owed," not something any task could close.

**Assumption.** Wherever mac-app.md needs to show a concrete `appId`/bundle identifier string, it
uses `dev.hephaestus.app` as an explicitly-labeled placeholder.

**Why a placeholder, not a real choice.** A bundle identifier is conventionally namespaced under a
domain or developer account the *owner* controls (reverse-DNS), which is the maintainer's alone to
pick — this coordinator has no authority to claim a domain or App Store Connect team identifier on
the maintainer's behalf, and guessing one that happens to collide with something real would be
worse than leaving it explicitly unresolved.

---

## 8. Menu scope amends `electron-shell.md` §7's "no custom native menus" ruling, rather than treating it as untouchable

**Disposition: HELD, and extended.** The reading held up under implementation: `electron-shell.md`
§7 now carries disposition notes for all **three** rows this document's §"Amendments this plan
requires" named as reopenable (menus, badge/notifications, the bundled binary), not only the
"Custom native menus" row this item's own text focused on — applied at Task 9 (2026-09-04). No
row was rewritten; each note points at `mac-app.md` by section, matching this item's own textual-
reading argument rather than reopening the table itself.

**Assumption.** This document treats "custom native menus," "dock badge, progress bar," and
"native notifications" — three rows §7 explicitly rules **out** of v1 — as reopenable by a
distinct, later item (this one), the same way `electron-shell.md` §7's own last row ("a bundled
`hephaestus` binary in app resources") is written as "downstream of §6" rather than as a permanent
refusal.

**Why this reading, not a stricter one.** §7's own framing for several rows is explicitly
conditional — "downstream of a project picker," "downstream of §6" — which distinguishes rows that
are genuinely *closed questions* (e.g. "Windows support," closed by CLAUDE.md's own Unix-only
invariant, not reopened here) from rows that are *closed for now, pending a named prerequisite*.
Packaging (this document) is exactly the prerequisite several of those rows name. **This is a
textual reading of an existing document, not a new decision** — flagged here anyway because a
reader skimming only §7's table, without its own qualifying language, could reasonably conclude
this document contradicts it rather than fulfills its own stated conditions.

---

## Top three for the maintainer to ratify first

**Still open (Task 9, 2026-09-04): all three below are unchanged by every task landing.** Code
having shipped on top of an assumption does not ratify the assumption — #1 and #4 remain facts/
preferences only the maintainer can supply, and #2, though it did resolve well in practice (item
2's own disposition above), was never the kind of thing a clean test run settles either. Nothing
below was reordered or removed; this is a status check, not a re-litigation.

If only three of the above get a look before any implementation starts, these are the ones with
the highest cost if wrong, in order:

1. **#1 — arm64-only vs. universal2.** The only assumption that is a fact about hardware this
   coordinator cannot observe, not a design tradeoff it can argue for. Get this one from the
   maintainer directly rather than inferring it.
2. **#2 — `sendInputEvent` vs. a minimal preload for the menu.** The one place this document
   trades a real robustness cost (F4) for keeping an existing, tested invariant
   (`electron-shell.md` §1.3 item 3) intact. A maintainer who values menu reliability over that
   invariant's purity should say so before Task 3 is built the harder way.
3. **#4 — `electron-builder` as the packaging tool.** Lowest-risk of the three (it is precedent-
   backed, not guessed), but it is also the one assumption that, once `electron-builder.yml` and
   its config surface exist, is the most annoying to unwind later if the maintainer already had a
   different preference — better to confirm before Task 1 than after.
