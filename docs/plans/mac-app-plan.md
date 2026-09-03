# Implementation Plan — the mac desktop app

**Status: complete 2026-09-04**, with one named exception carried forward as owed rather than
silently skipped. Tasks 1-8 (commits `21da16a`, `f1d3b60`, `847ed3f`, `eb07466`, `be826f6`,
`3f9d159`, `1336c58`, `4d971ba`) and Task 9's own documentation half (this commit) have all
landed. **Task 9's *other* half — the coordinator's own hand-run smoke with screenshots
(mac-app.md §8.3) — did not run as part of this commit, but has since run and closed the gap**
(2026-09-04 ~00:50, recorded in `docs/experiments/README.md`'s Mac desktop app result block,
item 8): `dist/mac-arm64/Hephaestus.app` launched via its own executable on a real project against
a live Ollama model, `data-conn="connected"`, session ready, one live turn ran a real `bash` tool
call to completion, zero console errors, three window screenshots reviewed by the coordinator.
One product finding (no transcript auto-scroll) came out of it and is recorded there as a web
follow-up, not a mac-app defect. **Separately, and permanently,
except the seven maintainer-only items** listed in their own section below, which no task ever
runs and which remain owed to the maintainer's own machine, own Apple ID, and own judgment
(Apple Developer Program enrollment, the signing identity, notarization credentials, the actual
`codesign`/`notarytool` sequence, the universal2 decision, the `CFBundleIdentifier` choice, and
distributing the built `.app` off the build machine). Assumptions recorded in
[docs/plans/mac-app-assumptions.md](mac-app-assumptions.md) — each now carries its own
held/amended/awaiting-ratification disposition; **the top three requested at handover (arm64-only,
`CFBundleIdentifier`, and whether the maintainer already has an `electron-builder` preference) are
still awaiting the maintainer's own look**, unchanged by this task landing the code that assumed
them. **Approved 2026-09-03** under the maintainer's standing order ("You can work on the mac
desktop app task!"), the same authority `electron-shell-plan.md` was produced under.

*(Superseded status lines, kept for the record rather than deleted: this plan was originally
drafted, then approved 2026-09-03, and is now closed out above — the same three-stage history
`electron-shell-plan.md` itself shows.)*

Spec: **[mac-app.md](../design/mac-app.md)** — its rulings are the ones this plan sequences; this plan does
not reopen them. Where a task surfaces a contradiction, it goes in
[Amendments this plan requires](#amendments-this-plan-requires), the same discipline
`electron-shell-plan.md` uses.

Parent decision records, in load-bearing order: **[electron-shell.md](../design/electron-shell.md)**
(the shell this app packages — not reopened except at the three named points mac-app.md §3/§4/§7
amend), **[electron-shell-plan.md](../plans/electron-shell-plan.md)** (the 15 Global Constraints
this plan inherits verbatim, listed again below for a reader who has not memorized them),
**[gui.md](../design/gui.md)** §3.2's Amendment 5 note, §6.3 (the signing bar), §8 item 10,
**[gateway-crate.md](../design/gateway-crate.md)** §6 and §8, **[ui-product-pass.md](ui-product-pass.md)**
(the icon's source material).

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — this item is **not yet an experiment
row**; Task 6 proposes the result block's shape but does **not** write it, because §0's
measurement has not been taken (nothing has landed).

---

## What this plan owns, and what it does not

`electron-shell.md` §6 scoped v1 to a dev-run shell and named three reasons; this plan answers
two of them (no picker, no signing identity — mac-app.md §1) and leaves the third (no
distribution channel) untouched, because it is still true and this plan does not attempt to make
it false. **This plan owns exactly the four capabilities mac-app.md adds**: packaging (§1),
identity (§2), a scoped native menu (§3), and a badge/notification read-only seam (§4) — plus the
lifecycle glue (§5) and the maintainer-only signing recipe (§6) those four need to be real rather
than decorative.

**Not in scope, by ruling — a task that seems to need one of these is a plan defect to raise, not
a scope to reinterpret** (mirroring `electron-shell-plan.md`'s own list):

- **No Windows or Linux packaging.** mac-app.md §10.
- **No auto-update.** Unrevisited; `electron-builder`'s config carries no `publish` block.
- **No Mac App Store submission.** mac-app.md §10.
- **No new protocol method.** mac-app.md §0's hypothesis and §3.1/§4.2's mechanisms are written
  specifically to avoid needing one; if a task finds it cannot avoid one, **stop and report it**
  as a recorded gap (F4-F6, mac-app.md §0), the same discipline Constraint 1 already establishes
  for `crates/`/`web/src/`.
- **No changes under `crates/` or `web/src/`.** Constraint 1, unchanged, extended to this plan's
  own work.
- **No preload script, no `contextBridge` API, no `ipcRenderer`.** mac-app.md §3.1/§7 add two new
  forbidden identifiers specifically to keep this true as the app grows a menu and a badge —
  `sendInputEvent` and read-only `executeJavaScript` are the sanctioned mechanisms, not a bridge.
- **No changing the "one window, one project" or "shell never stops the daemon" rulings.**
  mac-app.md §5.4/§5.5 build a picker and a project-switch flow *inside* those rulings, not around
  them.

---

## Global Constraints

**Inherited verbatim from `electron-shell-plan.md` — binding, unchanged, apply to every task
below exactly as they apply to the original six:**

1. Zero changes under `crates/` and `web/src/` (this plan's own exception: none — even the
   documentation-closure task here touches no source, matching the original's own carve-out).
2. The shell weakens no boundary the daemon owns.
3. The credential exists in exactly one place for exactly one navigation.
4. The shell speaks no protocol.
5. `electron/` imports nothing from `web/`.
6. Drive the binary; do not reimplement it.
7. Unix-only, matching the workspace (mac-app.md narrows this further: **macOS-only** for
   everything packaging-shaped, §"Constraint 7a" below).
8. Test-first.
9. No runtime dependencies (`electron/package.json`'s `dependencies` stays `{}` — mac-app.md §1.1
   is explicit that `electron-builder` is a devDependency precisely so this constraint survives
   packaging unchanged).
10. No build step for the **shell itself** (`electron/src/*.js` still runs verbatim under
    `electron .`/`npm start` — mac-app.md's new `dist` script is an *additional*, opt-in build
    step for *packaging only*, never a precondition for `start`/`check`/`test`/`e2e`).
11. Exact versions, no ranges.
12. Constants cite provenance — **or say `PROVENANCE: NONE` and explain the bound**, which
    mac-app.md §4.3 and §5.4 both do rather than inventing a false citation for the poll interval
    and the recents cap.
13. No sleeps in tests (the one sanctioned exception, a process-lifecycle escalation deadline,
    is unchanged).
14. Errors name what failed and what to do.
15. The type gate is a gate (`npm --prefix electron run check` stays green throughout).

**New for this plan:**

16. **Constraint 7a — packaging code is macOS-only, and says so.** `electron-builder.yml`'s `mac:`
    block, `make-icon.sh`, `entitlements.mac.plist`, and any `process.platform === "darwin"` guard
    in `badge.js` are all explicitly, permanently macOS-only — not "not yet cross-platform." A
    reader should never wonder whether a Linux packaging story was intended and skipped.
17. **Constraint 18 — the menu and badge add no capability to the page.** Every mechanism in
    `menu.js`/`badge.js` is either a simulated OS-level input event (`sendInputEvent`) or a
    read-only DOM query (`executeJavaScript` with no side effect on the page) — never a value
    passed *into* the renderer's own JavaScript state, never a global, never a listener installed
    in the page. A task that finds itself writing `window.X = ...` inside an `executeJavaScript`
    call has crossed into a preload-shaped capability and must stop and report it.
18. **Constraint 19 — no invented keybindings.** `menu.js`'s Session/View accelerators are copied
    from the web client's own already-shipped shortcut sheet, enumerated by Task 2 from the live
    client, never guessed. A menu item with no corresponding existing shortcut is dropped from
    v1, named in Task 2's own report, not implemented with a newly-invented binding.
19. **Constraint 20 — maintainer-only steps are never run by an implementing task.** Any command
    in mac-app.md §6 (signing, notarization, the Apple Developer Program enrollment) is
    **documentation output only** for every task below. No task executes `codesign`,
    `notarytool`, or reads/writes a Keychain identity. Task 8 is explicit about this.

---

# The tasks

## Task 1: packaging scaffold — `electron-builder`, the `dist` script, and its boundary rows

**Rulings:** mac-app.md §1.1 (the tool and its version pin), §5.2 (the build sequence, `dist`'s
scope), §7 (the `ELECTRON_EXTERNAL` row). Constraints 9, 11, 16.

**Files created:** `electron/electron-builder.yml` (the `mac:` target: `appId`, `productName`,
`category`, `hardenedRuntime: true`, `entitlements`/`entitlementsInherit` pointing at Task 8's
file, `extraResources` for the bundled binary, **no `publish` key**).
**Files edited:** `electron/package.json` (+`electron-builder` devDependency exact-pinned, +`dist`
script running `predist` (Task 4's icon script) then `electron-builder --config
electron-builder.yml`), `scripts/check_boundaries.py` (`ELECTRON_EXTERNAL["devDependencies"]`).

**Tests first:**
1. `python3 scripts/check_boundaries.py` green with `electron-builder` present in
   `devDependencies` and absent from `dependencies`.
2. Adding `electron-builder` to `dependencies` (scratch edit) fails the check; revert.
3. `npm --prefix electron run dist --dry-run`-equivalent (electron-builder supports listing
   targets without building, e.g. `electron-builder --help` sanity, or a config-only syntax
   check) succeeds with **no binary bundled yet** — Task 5 wires `extraResources` to a real path;
   this task proves the config parses and the map is correct before anything is built.

**Done:** `check_boundaries.py` green; `npm --prefix electron run check`/`test`/`e2e`/`start`
unaffected (none of them touch the new script); `cargo test --workspace` untouched — Constraint
1's proof, repeated.

---

## Task 2: the keyboard-shortcut inventory (research, not code)

**Rulings:** mac-app.md §3.1 ("this document does not invent a keymap"). Constraint 19.

**No files created or edited.** This task's product is a table, appended to this plan's own
Amendments/report section, not shipped as a separate file: every existing keyboard shortcut the
live web client already binds (the "shortcut sheet" `ui-product-pass.md`'s coordinator review
found and did not fully enumerate), each with its exact key/modifier combination, gathered by
**reading the shipped client's own shortcut-sheet component** (find it under `web/src/ui/`,
render it, or grep for the `keydown` listener(s) it registers against) — **read-only**, no `web/`
edit, satisfying Constraint 1 the same way Task 6 of `electron-shell-plan.md` satisfied it for
documentation.

**Tests first:** none — this is a research task. Its "test" is the table's own completeness,
checked by cross-referencing every row against a real `keydown` handler in `web/src/`, not
assumed from the sheet's own display text (a shortcut sheet that documents a binding it does not
actually install would be a `web/` defect worth reporting, not silently trusted here).

**Done:** a table of `{ menu item, accelerator, keyCode, modifiers, source file/line in web/src/ }`
exists in this task's report; every row is either consumed by Task 3's `menu.js` or explicitly
marked "no existing shortcut — dropped from v1" per Constraint 19.

**Done (2026-09-03), and its own premise falsified — recorded plainly, not smoothed over:** the
inventory (`scratchpad/mac-app/shortcuts.md`) found **only four bare key bindings** in the whole
live web client, and **none** of them mapped to the Session/View menu items mac-app.md §3.2
sketched (New Session, Compact, Sessions, Model, Skills, Toggle Bench, Toggle Theme). Assumption 2
and mac-app.md §3.1 had both implicitly assumed a shortcut sheet rich enough to synthesize a
useful menu from existed to be enumerated — Task 2's own job was reading it, not inventing it, and
what it found "invent nothing" would have left an almost-empty Session/View menu. This is the
falsified sub-prediction Task 3's own amendment (§3.4) exists to answer: the mechanism widened
(composer slash-verb typing, `data-*` hook clicks) rather than the keymap being invented, keeping
Constraint 19 intact while making the menu useful. Full inventory: `scratchpad/mac-app/shortcuts.md`
(coordinator-local, not committed to this repository).

---

## Task 3: `menu.js` — the native menu, wired via `sendInputEvent`

**Rulings:** mac-app.md §3 in full. Constraints 17, 19; depends on Task 2's table.

**Files created:** `electron/src/menu.js`, `electron/tests/menu.test.js`.
**Files edited:** `electron/src/main.js` (install the menu via `Menu.setApplicationMenu`),
`electron/src/failure.js` (a fourth `helpDocument({...})` export alongside `failureDocument`,
sharing `escapeHtml`/`stripUrlFragments` — mac-app.md §3.2's Help item).

`menu.js` exports **`buildMenuTemplate(shortcuts, handlers)`** — pure, given Task 2's shortcut
table and a small object of main-process-only callbacks (`onOpenProject`, `onSwitchProject`,
`onQuit`, …), returns Electron's `MenuItemConstructorOptions[]` shape **without touching Electron
state** — and **`fireShortcut(win, shortcut)`** — impure, calls `win.webContents.sendInputEvent`
twice (`keyDown` then `keyUp`) for one shortcut entry.

**Tests first** (`node --test`, pure only — `fireShortcut`/the real `Menu` are Task 7's
Playwright job, same split `navigation.js`'s `classifyNavigation`/`wire` already established):
1. `buildMenuTemplate` — given a shortcut table with N Session-menu-mapped entries and M
   dropped-for-no-shortcut entries, the returned template has exactly N Session items plus the
   fixed File/View/Help items, and exactly zero items for the M dropped entries.
2. Every File-menu item with a `role` (Close Window, Quit) uses Electron's own `role` string, not
   a hand-rolled `click` — cheaper and matches native behavior (Cmd-Q semantics, etc.) exactly.
3. The Help item's `click` calls a passed-in `onHelp` callback, never opens a second window
   directly (that's `main.js`'s job, using `helpDocument` + `createWindow` from `window.js`,
   unchanged).

**Done:** `npm --prefix electron run test`/`run check` green; `check_boundaries.py` green (no
`contextBridge`/`ipcRenderer` string anywhere in `electron/src/`, including this new file);
`npm --prefix electron start` from a project directory shows File/Session/View/Help with the
items Task 2's table produced, checked by hand (Task 7 automates assertion 1 only — that the menu
*exists* and *fires input events*, not every item's exact label, per §"Testing" below).

Done 2026-09-03 (847ed3f); gaps carried to Task 6: an Edit menu with the standard roles (Cmd+C/V/A
reliability), and About as a second window.

---

## Task 4: the icon

**Rulings:** mac-app.md §2.2 in full. Constraint 16.

**Files created:** `electron/build/icon.svg` (hand-authored per mac-app.md §2.2's description —
graphite squircle, `--heat` live-tick glyph, `--steel` arc), `electron/build/make-icon.sh`.
**Files edited:** `electron/package.json` (`predist` script running `make-icon.sh`),
`electron/.gitignore` (`build/*.icns`, `build/*.iconset/`).

**No tests in the usual sense** — this is visual work with one mechanical check: `make-icon.sh`
run from a clean tree produces a valid `.icns` (`iconutil` itself validates the iconset structure
and fails loudly on a missing size) and `sips -g pixelWidth -g pixelHeight icon.icns`-equivalent
confirms the expected sizes are present. If `sips` cannot rasterize the SVG on the implementer's
macOS version, the task falls back to the `qlmanage` path mac-app.md §2.2 names and **records
which path it took** — this is Q9 from mac-app.md §12, resolved by this task rather than guessed
in the spec.

**Done:** `electron/build/icon.icns` exists after running the script (gitignored, not committed);
`electron-builder.yml`'s `mac.icon` points at it; a `--dir` build (Task 5) shows the icon in
Finder and the Dock, checked by hand with a screenshot.

---

## Task 5: `resolveBinary`'s third rung, and the bundled binary

**Rulings:** mac-app.md §5.1, §5.2, §5.3. Constraints 6, 12, 14, 16.

**Files edited:** `electron/src/gui.js` (`resolveBinary`'s new signature and third rung),
`electron/tests/gui.test.js` (new cases), `electron/electron-builder.yml` (`extraResources`
pointing `Contents/Resources/bin/hephaestus` at a build-time path), `electron/src/main.js`
(computes `{ isPackaged: app.isPackaged, resourcesPath: process.resourcesPath }` and passes it
into `spawnGui`'s call to `resolveBinary`, unchanged everywhere else).

**No Electron import added to `gui.js`** — the packaging object is plain data from `main.js`,
preserving Task 2 of `electron-shell-plan.md`'s original "no Electron in this task" property
exactly, per mac-app.md §5.1's own sketch.

**Tests first** (`node --test`, all pure — construct a fake `packaging` object and a real temp
file, no Electron, no `electron-builder` invocation):
1. `$HEPHAESTUS_BIN` set, `packaging.isPackaged: true`, a bundled file present at the expected
   path → `$HEPHAESTUS_BIN` still wins (source `"HEPHAESTUS_BIN"`).
2. No `$HEPHAESTUS_BIN`, `packaging.isPackaged: true`, bundled file present → the bundled path
   wins over `$PATH` (source `"BUNDLED"`), even when `$PATH` is also set.
3. No `$HEPHAESTUS_BIN`, `packaging.isPackaged: true`, bundled file **absent** → falls through to
   `$PATH` exactly as the unpackaged two-rung case already does; the `"not-found"` message names
   all three rungs when none hit, not just the original two.
4. `packaging.isPackaged: false` (or `packaging` omitted entirely) → byte-identical behavior to
   `electron-shell.md`'s original two-rung `resolveBinary` — the **existing** `gui.test.js` test 2
   (`resolveBinary` §"$HEPHAESTUS_BIN wins over $PATH" / "a $PATH-only hit" / "neither rung hit")
   must still pass unmodified, proving this task did not change behavior for the dev-run shell.

**Done:** `npm --prefix electron run test` green including the four new cases and every pre-
existing case unmodified; `check_boundaries.py` green; the real end-to-end proof (the bundled
binary actually resolves inside a **built** `.app`) is Task 7's job, not this task's — this task's
own scope is the pure resolution function.

---

## Task 6: the project picker, recents, and switch-without-quitting

**Rulings:** mac-app.md §5.4. Constraints 6, 12, 14.

**Files created:** `electron/src/project.js`, `electron/tests/project.test.js`.
**Files edited:** `electron/src/main.js` (the re-runnable launch sequence: picker →
`spawnGui` → `createWindow`, callable both at startup and from "Switch Project…").

`project.js` exports **`loadRecents(userDataPath)`/`saveRecents(userDataPath, list)`** (plain
JSON read/write, capped and deduplicated by realpath) and **`chooseProjectDirectory(dialogFn)`**
— `dialogFn` is `dialog.showOpenDialog` injected as a parameter, so the function's own logic
(validate a result was returned, extract the single chosen path) is testable without a real
Electron dialog, the same seam-injection pattern `Clock` uses in `crates/core`/`crates/server`
(cited here as the precedent this workspace already applies, even though this is TypeScript-free
JSDoc-typed JS rather than Rust).

**Tests first** (`node --test`, pure):
1. `loadRecents`/`saveRecents` round-trip; a missing file loads as an empty list, not an error.
2. Adding a path already present (by realpath, not by string equality — a path reached two
   different ways, e.g. via a symlink, dedupes) moves it to the front rather than duplicating it.
3. The list caps at N (mac-app.md §5.4's placeholder — this task fixes the actual number, records
   it with the same `PROVENANCE: NONE` honesty the spec used, and does not silently pick a
   different one without saying so).
4. `chooseProjectDirectory` with a `dialogFn` that returns `{ canceled: true }` → `null`, no
   crash, no partial write to recents.
5. `chooseProjectDirectory` with a `dialogFn` returning a chosen path that then fails
   `spawnGui`'s own cwd guard (e.g. the user picks their home directory) is **not** this
   function's problem to catch — the existing guard in `gui.js` still runs downstream, unchanged;
   this test asserts `chooseProjectDirectory` passes the raw path through rather than
   pre-validating it, so there is exactly one guard, not two that can disagree.

**Done:** `npm --prefix electron run test`/`run check` green; by hand (screenshot, Task 7
partially automates), a fresh `HEPH_STATE_DIR`/empty recents launch shows the native picker, a
chosen directory reaches `spawnGui` unchanged, and "Switch Project…" (wired via Task 3's menu)
closes and reopens exactly one window without touching the first daemon (checked by pid, mirroring
`shell.spec.ts` assertion 4's own technique).

---

## Task 7: `badge.js` — the read-only poll, the dock badge, and notifications

**Rulings:** mac-app.md §4 in full. Constraints 12, 17.

**Files created:** `electron/src/badge.js`, `electron/tests/badge.test.js`.
**Files edited:** `electron/src/main.js` (starts/stops the poll alongside the window's lifecycle
— started after `createWindow` succeeds, stopped on `window-all-closed` before `app.quit()`, so
no poll ever outlives its window).

`badge.js` exports **`applyBadgeState(prev, next)`** — pure, returns
`{ badge: string | null, notify: { title, body } | null }` describing what changed, never calling
`app.dock`/`Notification` itself — and **`pollLoop(win, intervalMs, onSnapshot)`** — impure,
`setInterval`-driven (the one **sanctioned** non-test use of a timer as a genuine poll, distinct
from Constraint 13's test-only exemption; mac-app.md §4.3 names this honestly as an unmeasured
placeholder, not a provenanced constant), calling `win.webContents.executeJavaScript` each tick
and handing the result to `onSnapshot`.

**Tests first** (`node --test`, `applyBadgeState` only — `pollLoop` and the real `app.dock`/
`Notification` calls are Task 7's own Playwright half below, mirroring the `wire`/`classifyNavigation`
split throughout this whole codebase):
1. `approvalOpen` transitions `null → "true"` → badge becomes `"1"`.
2. `approvalOpen` transitions `"true" → null` → badge clears (`null`).
3. `turnEndReason` transitions `null → "completed"` (or any non-null value) → exactly one
   `notify` result; the **next** poll with the same `turnEndReason` unchanged produces **no**
   second `notify` (de-duplication on the transition, not on the value's mere presence — a stuck
   `data-turn-end-reason` must not spam notifications every 1.5s).
4. `connected: false` on either `prev` or `next` → both `badge` and `notify` are `null` regardless
   of what the other fields say (mac-app.md §4.2's "a badge that goes stale silently is worse than
   one that says nothing").
5. `prev` is `null` (first poll ever) → treated as "everything was previously absent," so a
   `next` with `approvalOpen` already `"true"` on the very first poll produces a badge but **not**
   a notification (a notification is for a *transition into* "turn ended," which cannot have
   already happened before this app was watching).

**Done:** `npm --prefix electron run test` green; `check_boundaries.py` green (no new forbidden
identifier tripped — `executeJavaScript` itself is not on the forbidden list, and this task does
not add a `window.X =` assignment inside the injected script, per Constraint 17); Task 8's
Playwright case exercises `pollLoop` against a real window and a real scripted-daemon-driven
approval, asserting the Dock badge (`app.dock.getBadge()`, readable back) and a `Notification`
constructor call (spied, since Playwright cannot easily assert a real macOS notification banner
appeared) both fire.

---

## Task 8: packaging end to end, the Playwright layer, and the maintainer-only signing writeup

**Rulings:** mac-app.md §6 (verbatim, documentation only), §8.2, §8.3. Constraint 20 — **this
task executes no signing command**.

**Files created:** `electron/tests/e2e/packaged.spec.ts` (mac-app.md §8.2), `electron/build/
entitlements.mac.plist` (written and reviewed, per mac-app.md §6.2's own note that it is
security-relevant even unsigned — but **not applied**, i.e. no `codesign` call happens in this
task).
**Files edited:** `electron/package.json` (if `packaged.spec.ts` needs its own Playwright
project/config split from `shell.spec.ts`'s, per `electron-shell.md` §9.4's precedent for why the
two suites stay separate rather than merged).

**Tests first:** mac-app.md §8.2's five numbered steps, in order — build `--dir`, launch the real
executable, the `HEPH_PACKAGED_TEST_PROJECT_DIR` escape hatch (documented in the spec file itself
as test-only, per Constraint 14's "errors name what failed" extended to "test-only wiring names
itself as such"), the three carried-over assertions, teardown.

**Done:** `npm --prefix electron run e2e` (extended to include `packaged.spec.ts`, or a new
`e2e:packaged` script if keeping them separate reads better — implementer's call, recorded in the
report) green from a clean tree; `npm --prefix web run e2e` and the original `shell.spec.ts`
**both still green and untouched**; `cargo test --workspace` green; `check_boundaries.py` green.
**Task 8's report additionally contains mac-app.md §6's exact command sequence, verified to be
syntactically correct and internally consistent (cross-checked against `electron-builder`'s own
documentation for the env-var names it reads) but never executed** — the maintainer runs it, on
their own machine, with their own Apple ID, at a time of their choosing.

---

## Task 9: documentation closure, the amendments, and the coordinator's own hand-run smoke

**Rulings:** mac-app.md §0 (the measurement), §9 (the version-accounting table, now checked
against what actually landed), §10. Constraint 1's sanctioned exception, extended to this task.

**Files edited:** `CLAUDE.md` (the Commands block gains `npm --prefix electron run dist`, with
the same "not invoked from cargo, and cargo never invokes it either — except this one script,
which invokes `cargo build` *itself*, by hand, documented as the one sanctioned exception" sentence
mac-app.md §5.2 already wrote out in full), `docs/design/electron-shell.md` (§7's table gains a
disposition note for the three rows this document reopens: "custom native menus," "dock badge,
progress bar," "native notifications," each pointing at `mac-app.md` by section, in the same
"Amended …, mac-app-plan.md" marker style the sibling specs already use), `docs/experiments/
README.md` (**a new row**, not folded into the existing "GUI client" row — this is `gui.md` §8's
item 10 *packaged*, arguably its own line item; the implementer's report proposes the exact
wording, following the existing rows' own "hypothesis / measurement / result" shape), `electron/
README.md` (a `## Packaging` section: the three-command `dist` sequence, a pointer to mac-app.md
§6 for signing, the "run by the maintainer, not by an agent" sentence stated plainly).

**Then:** the coordinator (not this task's own implementer, per this repo's existing
"coordinator never implements, but does verify" discipline the user's own memory records) runs
mac-app.md §8.3's eight-step hand smoke test, with screenshots, and the screenshots plus a short
narrative become this task's own completion evidence — **not** a claim of "done" resting on green
tests alone, matching this coordinator's own standing rule to drive the real product before
handover.

**Done:** every cross-reference resolves (`grep -rn "mac-app.md" docs/` shows `electron-shell.md`
and `docs/experiments/README.md` pointing here); `cargo test --workspace`, `python3
scripts/check_boundaries.py`, `npm --prefix web run check`, `npm --prefix electron run
check`/`test`/`e2e` (both suites) all green; the eight-step smoke completed with screenshots
attached to the task's report.

**Done, docs half, 2026-09-04:** eight files landed — the four the list above names (`CLAUDE.md`,
`docs/design/electron-shell.md`, `docs/experiments/README.md`, `electron/README.md`), plus four
this closure pass's own brief added: `docs/design/gui.md` (§8 item 11 marked landed),
`docs/plans/mac-app-assumptions.md` (all eight assumptions re-marked
held/amended/awaiting-ratification), `docs/plans/mac-app-plan.md` (this file — the Amendment
dispositions table, the status line, this Task 9 record, Task 2's falsified-premise note, and the
environment note above), and `docs/design/mac-app.md` itself, because §8.2's falsified "no cwd
argument" claim and §3.3's stale "v1.1 follow-on" claim were found during this same closure pass
and corrected in place rather than left for a second one. `git diff --stat c8b3de9..HEAD -- crates
web/src` reconfirmed empty; every cross-reference resolves (`grep -rln "mac-app.md" docs/
CLAUDE.md` lists `gui.md`, `mac-app.md`, `electron-shell.md`, `mac-app-assumptions.md`,
`docs/experiments/README.md`, `mac-app-plan.md` — six files, all accounted for). **Not done here
at the time of writing, but since closed:** mac-app.md §8.3's hand-run smoke with screenshots — a
docs-only closure pass was not the "coordinator drives the real product" step this task's own
text requires, so it was carried forward as owed rather than backfilled with Task 8's own
narrower by-hand check; the coordinator has since run it by hand (2026-09-04 ~00:50,
`docs/experiments/README.md` item 8) and it is no longer owed.
`cargo test --workspace`/`check_boundaries.py`/`npm run check`/`test`/`e2e` were **not re-run** by
this docs pass either (brief scope: git and `ls` only, no builds) — Task 8's own commit
(`4d971ba`) already recorded them green at its own gate ("check, 92 tests, e2e, e2e:packaged,
boundaries"), and nothing this task touched is code that gate exercises.

---

## Maintainer-only items — listed separately, never run by any task above

1. **Apple Developer Program enrollment** (mac-app.md §6.2, prerequisite 1) — a paid account only
   the maintainer can create.
2. **Generating and installing the "Developer ID Application" certificate** in the maintainer's
   own Keychain (§6.2, prerequisite 2) — private key material that must never be exported into
   this repository, an agent's working directory, or any log.
3. **Creating the app-specific password or notarization API key** (§6.2, prerequisite 3).
4. **Running the actual `codesign`/`notarytool`/`stapler` sequence** (§6.2) against a real build,
   with the maintainer's own credentials in the environment for that one invocation.
5. **Deciding whether/when to build universal2** (mac-app.md §5.3) — this is a hardware fact only
   the maintainer can supply; Task 5 leaves the arm64-only path as the shipped default and the
   universal2 path as a documented, ready-to-run alternative, not a decision this plan makes for
   them.
6. **Choosing `CFBundleIdentifier`/`appId`** (mac-app.md §2.1) — namespaced under a domain or
   account the maintainer owns.
7. **Distributing the built `.app` anywhere off the build machine** (AirDrop, a second Mac, a
   backup) — the `xattr -cr` Gatekeeper override (§6.1) is the maintainer's own call to make on
   their own machine, not a step any task automates.

---

## Environment note (Task 9, 2026-09-04) — not applied, recorded for whoever reads this next

Agent worktrees for this repository appear under `.claude/worktrees/` **inside the repo tree**
(e.g. `.claude/worktrees/agent-<id>/`), and `.claude/` is untracked — `git status --short` shows
it as a bare `?? .claude/` — because nothing in `.gitignore` names it. This is an observation
about the environment this plan's tasks ran in, not a claim about the product: no task above wrote
to `.claude/`, and this plan's own `git diff --stat` measurements (§0, §9) are restricted to
tracked paths, so an untracked worktree directory does not contaminate any of the deltas recorded
above. **Suggested, not applied** (this task edits documentation only): a `.gitignore` line —

```
.claude/worktrees/
```

— would keep a `git status` run during or after an agent session from showing this directory as
untracked noise, the same tidiness `/target`, `.codegraph/`, and `.superpowers/` already get in
the same file. Left for the maintainer or a future task to apply, per this task's own no-code-edit
scope.

---

## After Task 9

Three things become true that were not before: `hephaestus` has a real double-clickable form
meeting `gui.md` §6.3's own stated bar (once the maintainer runs Task 8's signing writeup for
real), `electron-shell.md` §7's three "not in v1" rows for menu/badge/notifications gain honest
dispositions instead of standing as stale refusals, and there is a written record — mirroring
`electron-shell-plan.md`'s own "whether a desktop shell over this design costs 200 lines or
17,000" — of what a *packaged* one costs on top of the 200.

What is deliberately still open, carried from mac-app.md §12: **Q7** (whether `--idle-shutdown`
matters more once non-developers are quitting/reopening the app), **Q8** (per-project window
state — declined, matching electron-shell.md §4.1's own reasoning), and **Q9** (the icon
pipeline's actual reliability — resolved by Task 4, not guessed here).

---

## Amendments this plan requires

Three, all owned by `mac-app.md` itself (stated there in full; restated here only as the
disposition table this plan's own Task 9 applies), extending `electron-shell.md` §7's table
rather than replacing it:

| # | `electron-shell.md` §7 row | Disposition | Where |
|---|---|---|---|
| **1** | "Custom native menus" | **Reopened, scoped** — a menu exists, but adds no new capability (mac-app.md §3) | Task 3, applied at Task 9 |
| **2** | "Native notifications, dock badge, progress bar" | **Reopened, scoped** — badge + notification via a read-only poll, no progress bar (not built; nothing in the client exposes fractional progress today) | Task 7, applied at Task 9 |
| **3** | "A bundled `hephaestus` binary in app resources" (§2.1's last row, "downstream of §6") | **§6 (the packaging scope) has now arrived** — this is that row's own named trigger firing | Task 5, applied at Task 9 |

None of the three is a reversal of the *reasoning* in `electron-shell.md` — each was explicitly
scoped to "not yet" or "downstream of packaging," and this plan is exactly the packaging that was
downstream.

---

## Amendment dispositions

Filled in by Task 9 (2026-09-04), now that real commits exist to cite, in the same shape
`electron-shell-plan.md`'s own dispositions table uses.

| # | Disposition | Where it landed |
|---|---|---|
| **1** | **Landed.** A scoped native menu exists, wired via `sendInputEvent`/`executeJavaScript` per the widened two-channel mechanism §3.4 records — no preload, no `contextBridge`, no `web/src/` change. | Task 3 (`847ed3f`, File/Session/View/Help), extended by Task 6 (`3f9d159`, the standard Edit menu closing the gap Task 3 carried forward) and Task 7 (`1336c58`, `enabled` flags driven by the badge poll), proven against the built `.app` by Task 8 (`4d971ba`, 7 menu labels asserted in `packaged.spec.ts`); applied to `electron-shell.md` §7 at Task 9 (this commit) |
| **2** | **Landed.** A read-only Dock badge + macOS notification poll exists (`applyBadgeState`), reading `data-session-status`/`data-approval`/`data-turn-end-reason` — no progress bar (nothing in the client exposes fractional progress). | Task 7 (`1336c58`); applied to `electron-shell.md` §7 at Task 9 (this commit) |
| **3** | **Landed.** `resolveBinary`'s third rung resolves the bundled `Contents/Resources/bin/hephaestus` when packaged, falling through to `$PATH` when absent; the bundled binary is byte-identical to the standalone release build (19,232,896 bytes). | Task 5 (`be826f6`); proven inside a real built `.app` by Task 8 (`4d971ba`); applied to `electron-shell.md` §7 at Task 9 (this commit) |

Task 3 (2026-09-03): §3.4 landed — the shell drives the page through the composer's slash verbs
and the page's data-* hooks; Task 2's inventory (scratchpad-resident) found no bare key bindings
for the Session/View items; App > Settings dropped (no hook); commit 847ed3f.
