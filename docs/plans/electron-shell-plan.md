# Implementation Plan — `electron/` (the desktop shell)

Executable by implementer subagents working test-first. **Six tasks** in dependency order; each is
self-contained given the Global Constraints plus that task's own text, and each is independently
re-launchable from a partially-built tree.

Spec: **[docs/design/electron-shell.md](../design/electron-shell.md)** — decided 2026-08-30. Its
rulings are settled; this plan sequences them and does not reopen them. Where implementing one
surfaces a contradiction with a sibling spec, it is written down in
[Amendments this plan requires](#amendments-this-plan-requires) rather than patched silently.

Parent decision record: **[docs/design/gui.md](../design/gui.md)** — §0 (the hypothesis and its
measurement), §2.1 and §2.2 (web first, Electron over Tauri), §3.2 (one daemon per project
directory), §6.1 and §6.3 (the secret, the fence, and the signing bar), §8 item 10.
Siblings, shipped: **[gateway-crate.md](../design/gateway-crate.md)** (§5 auth, §6 registry, §7
assets, §8.2 `hephaestus gui`) and **[web-client.md](../design/web-client.md)** (§2.3 the build
contract, §2.4 the boundary map's second half). Form and closest precedent:
[web-client-plan.md](web-client-plan.md) — the other non-Rust deliverable in this repo, and the
plan whose `check_boundaries.py` half this one extends.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — the **GUI client (web + daemon)** row's
hypothesis is binding, and Task 6 records this item's measurement against spec §0.

---

## What this plan owns, and what it does not

gui.md §8 orders ten items. **This plan owns exactly one of them: item 10.**

| gui.md §8 item | Status |
|---|---|
| 1 — `gateway` crate | shipped |
| 2 — multi-client | shipped |
| 3 — `models/list` + workspace root | shipped |
| 4 — `ts-rs` codegen + drift test | shipped |
| 5 — web client thin slice + Playwright | shipped |
| 6 — TUI discover-or-start-then-attach | shipped |
| 7 — `ContentBlock::Image` + BLOB table | shipped |
| 8 — `session/delete` | wire half shipped; UI half deliberately not built |
| 9 — diffs | its own spec, being written concurrently by a sibling architect |
| **10 — Electron shell around the same build** | **this plan** |

**Everything this item needs already exists.** That is not incidental — it is the spec's whole
claim (spec §0), and it makes this the shortest plan in `docs/plans/`. There is no hard
prerequisite, no upstream landing to wait for, and no protocol change. Items 9 and 10 are
independent: diffs change what the page renders, and this plan does not touch the page.

**Not in scope, by ruling.** A task that seems to need one of these is a plan defect to raise, not
a scope to reinterpret:

- **No packaging.** No `electron-builder`, `.app`, installer, code signing, notarization, or icon
  set (spec §6). v1 is `electron .` from a project directory in a source checkout.
- **No auto-update** (spec §6, priced against three harnesses' updater subsystems).
- **No preload script and no `contextBridge` API** (spec §5.2). This is the ruling most likely to
  be "helpfully" violated; Task 1's boundary check is what makes violating it fail.
- **No custom scheme, no `file://`, no header rewriting** (spec §1.1, §3.3).
- **No deep links, tray, custom native menus, notifications, keychain, multi-window management**
  (spec §7).
- **No changes under `crates/` or `web/src/`** (spec §10). See Constraint 1.

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.** Code
comments cite these by number, as `web/`'s and `tui`'s do.

### Inherited — preconditions, not suggestions

1. **Zero changes under `crates/` and `web/src/`.** This is spec §0's measurement (1), not a style
   preference. If a task appears to require one, **stop and report it as a recorded gap** in the
   form gui.md §7 uses — naming which of F1/F2/F3 fired — rather than making the change. The one
   sanctioned exception is the documentation closure in Task 6, which edits `CLAUDE.md` and the
   docs and touches no source.

2. **The shell weakens no boundary the daemon owns.** The four-point fence (gateway-crate.md §5.4),
   the constant-time secret check (§5.3), the `0600`/`0700` registry discipline (§6.7) and the
   unauthenticated-assets split (§5.3) are inherited unchanged. The shell sets no request header,
   registers no scheme, and passes no `--dev-origin`. Spec §5.6 is the table a reviewer checks
   this against.

3. **The credential exists in exactly one place for exactly one navigation.** Read from the child
   process's stdout pipe into one local, passed once to `loadURL`, dropped. Never on argv, never in
   an environment variable, never on disk, never over IPC, never in a log line, never in an error
   message. Spec §3.1. A test asserts the log rule; review asserts the rest.

4. **The shell speaks no protocol.** It never parses a JSON-RPC frame, never opens a WebSocket,
   never imports a generated type. If a task's code names `initialize`, `session/create`, or any
   `protocol` vocabulary, that task has gone wrong. Spec §1.2.

5. **`electron/` imports nothing from `web/`** — not `web/src/`, not `web/tests/`, not
   `web/scripts/`. Spec §1.3 item 2, enforced by Task 1's boundary rule. Duplicating thirty lines
   of teardown is the intended cost (spec §9.4).

6. **Drive the binary; do not reimplement it.** The shell's daemon story is `hephaestus gui
   --no-open` plus one line of stdout (spec §2.1). The shell never reads `~/.hephaestus/daemons/`
   in production code, never spawns `serve`, and never implements discovery, probing, or staleness.
   (Task 5's *test* reads the registry record — that is a test asserting a property, not the shell
   using a channel.)

7. **Unix-only, matching the workspace.** No `cfg(windows)`-equivalent branches, no
   `process.platform === "win32"` paths. Where Electron behaves differently on macOS and Linux, the
   code says which and why.

### Engineering conventions

8. **Test-first.** Each task lists its tests before its implementation. Layer 1 is `node --test`
   over pure functions; layer 2 is the single Playwright `_electron` test in Task 5 (spec §9).

9. **No runtime dependencies.** `electron/package.json`'s `dependencies` is `{}` and stays `{}`.
   Adding one means editing `ELECTRON_EXTERNAL` in `scripts/check_boundaries.py` with a
   justification comment in the style the Rust `EXTERNAL` map's `tungstenite` entry sets — and it
   means arguing against spec §7's list first.

10. **No build step.** `electron/src/*.js` is ESM with `// @ts-check` and JSDoc types; `electron .`
    runs the source. No bundler, no transpile, no `out/` directory. Spec §8.3.

11. **Exact versions, no ranges.** `electron/package.json` pins every devDependency exactly, no
    `^` or `~`, matching `web/package.json`'s existing discipline.

12. **Constants cite provenance.** Every timeout and bound carries a comment naming the harness,
    incident, or measurement it came from, or says `PROVENANCE: NONE.` and explains the bound —
    the workspace rule (CLAUDE.md), applied the way `web/src/constants.ts` applies it. `electron/
    src/constants.js` is the one place they live.

13. **No sleeps in tests.** Poll a condition or await an event; never `setTimeout` as a substitute
    for a state change. The one sanctioned use is a process-lifecycle escalation deadline
    (signal-then-kill), which is the same exemption `web/tests/harness.ts` carries and documents.

14. **Errors name what failed and what to do.** In the style `discover_or_start` already uses —
    quote the offending value, name both sides of a mismatch, and never swallow a child's stderr.
    A blank window is a defect (spec §4.5).

15. **The type gate is a gate.** `npm --prefix electron run check` = `tsc --noEmit` over
    `checkJs` sources with `strict`, `noUncheckedIndexedAccess`, `exactOptionalPropertyTypes` and
    `noImplicitReturns` — the same four `web/` requires.

---

# The tasks

## Task 1: `electron/` scaffold, the type gate, and the third half of `check_boundaries.py`

**Rulings:** spec §8.1 (the directory), §8.2 (`ELECTRON_EXTERNAL`, `ELECTRON_FORBIDDEN`, the import
rule), §8.3 (no build step). Constraints 9, 10, 11, 15.

**Files created:** `electron/package.json`, `electron/package-lock.json`, `electron/tsconfig.json`,
`electron/README.md`, `electron/src/constants.js` (empty of values, with the Constraint 12 header
comment), `electron/.gitignore`.
**Files edited:** `scripts/check_boundaries.py`.

`electron/package.json`:

```
"private": true, "type": "module", "main": "src/main.js"
"scripts": { "start": "electron .", "check": "tsc --noEmit", "test": "node --test tests/",
             "e2e": "playwright test" }
"dependencies": {}
"devDependencies": { "electron", "@playwright/test", "typescript", "@types/node" }   ← exact versions
```

Pin `electron` to the major the corpus converges on — 42 — matching Claude.app 42.9.2 and opencode
42 *(gui.md §2.2; `../opencode/packages/desktop/package.json`)*. Electron ships its own TypeScript
definitions, so there is no `@types/electron` row.

**The `check_boundaries.py` third half.** Mirror the existing `web/` half's structure exactly —
same failure-message shape, same "declared deliberately" comment discipline, same single exit code.
Three things:

1. **`ELECTRON_EXTERNAL`** — reads `electron/package.json`. `dependencies` is the empty set;
   `devDependencies` is the four above. A package present in the manifest and absent from the map
   fails, exactly as `WEB_EXTERNAL` behaves. The map's comment must say *why* `dependencies` is
   empty (spec §7: it is the mechanism that makes "not in v1" enforced rather than asserted).
2. **`ELECTRON_FORBIDDEN`** — a literal-string scan over `electron/src/**/*.js` for the seven
   identifiers in spec §8.2's table, each with the ruling it negates named in the map. Scan source
   text the way the `web/` half scans for `new WebSocket`; skip the scan inside `tests/` only for
   the strings a test legitimately needs to *assert the absence of*, and if that carve-out is
   needed, name it in the map rather than widening the scan's scope.
3. **The import rule** — no `import`/`require` under `electron/src/` may resolve into `web/`.
   Constraint 5, spec §1.3 item 2.

**Tests first** (`electron/tests/boundaries.test.js` is *not* the right home — this is Python;
extend the script's own self-check the way the `web/` half was landed, and prove it by hand in the
task's report):

1. `python3 scripts/check_boundaries.py` is green on the tree as scaffolded.
2. Planting `nodeIntegration: true` in a scratch file under `electron/src/` fails the check, with a
   message naming the file and the ruling. Same for `registerSchemesAsPrivileged`,
   `contextIsolation: false`, and `Access-Control-Allow-Origin`. Remove the scratch file.
3. Adding `"electron-updater": "6.8.9"` to `dependencies` fails the check. Revert.
4. An `import { x } from "../../web/src/constants.js"` under `electron/src/` fails. Revert.

**Done:** `python3 scripts/check_boundaries.py` green and demonstrably failing on each of the four
plants; `npm --prefix electron run check` green over an empty source tree; `npm --prefix electron
run test` green (zero tests is green for `node --test`); `cargo test --workspace` untouched and
green — Constraint 1's first proof, since nothing under `crates/` changed.

---

## Task 2: the daemon seam — `parseGuiOutput` and `spawnGui`

**Rulings:** spec §2.1 (drive the binary), §2.2 (what the shell does with the child, and the
four-row failure table), §2.3 (binary resolution), §2.5 (the cwd guard). Constraints 3, 6, 14.

**Files created:** `electron/src/gui.js`, `electron/tests/gui.test.js`.
**Files edited:** `electron/src/constants.js` (`GUI_SPAWN_TIMEOUT_MS`, the stderr ring-buffer cap).

**No Electron in this task.** `gui.js` imports `node:child_process` and nothing else — which is
what makes it unit-testable without launching a browser, and what makes the seam reviewable on its
own.

Three exports:

- **`parseGuiOutput(line)`** — pure. Returns the URL, or a typed failure. The accept pattern is
  `^http://[^/\s]+/#k=[0-9a-f]{64}$` and nothing looser. Spec §2.2 states why the 64-hex check is
  not decoration: it is where a hypothetical `?token=` regression in `cli` becomes a shell-side
  test failure instead of a silent downgrade of gateway-crate.md §5.6.
- **`resolveBinary(env)`** — pure. `$HEPHAESTUS_BIN`, then `hephaestus` on `PATH`, then a typed
  miss naming both rungs. Nothing else — no `target/debug` guessing (spec §2.3).
- **`spawnGui({ cwd, db, config, env })`** — spawns `hephaestus gui --no-open [--db …]
  [--config …]` with `stdin: "ignore"`, stdout and stderr piped. Resolves with the URL on the first
  stdout line; rejects with a typed failure carrying the captured stderr tail otherwise. Bounded by
  `GUI_SPAWN_TIMEOUT_MS`.

Two details that are easy to get wrong and are the reason this is its own task:

- **stderr is captured, never parsed.** `discover_or_start` writes per-attempt diagnostics there
  ("stale registry entry; removing it and retrying") and `run_gui` writes its fatal messages there;
  both belong verbatim in the failure the user sees (spec §4.5), and neither is a protocol.
  Bounded ring buffer — a child that floods stderr must not grow the shell's heap, the same
  reasoning `cli`'s own capped `read_line` carries.
- **The stdout pipe closes after one line.** Do not keep reading. `hephaestus gui` exits after
  printing (`run_gui` returns `ExitCode::SUCCESS`), and the *daemon* is a different process in its
  own process group (`spawn_daemon`'s `process_group(0)`) that this shell never owns — Constraint 6
  and spec §4.2's precondition.

**The cwd guard** lives here rather than in `main.js` because it is a property of the invocation,
not of the window: `spawnGui` refuses when `cwd` resolves to `/` or to the user's home directory,
with the message naming spec §2.5's reason (a daemon for `/` opens `/hephaestus.db` and attaches an
agent to the root filesystem).

**Tests first** (`node --test`, no Electron, no network):

1. `parseGuiOutput` — the accept case; a 63-hex fragment; a `?k=` query-string variant (the
   regression case); `https://` instead of `http://`; a banner line (`hephaestus 0.1.0-dev …`);
   an empty string. Each rejects with a distinguishable reason.
2. `resolveBinary` — `$HEPHAESTUS_BIN` wins over `PATH`; a `PATH`-only hit; neither, with both
   rungs named in the error.
3. The cwd guard — `/` refuses, `$HOME` refuses, a temp directory passes.
4. **Against the real binary** (build `hephaestus` first; if it is absent, the test fails loudly
   rather than skipping): `spawnGui` in a fresh temp directory with a fresh `HEPH_STATE_DIR` yields
   a URL matching the pattern, and the port in that URL equals the `endpoint` in the registry
   record written for that cwd. Teardown signals the daemon by the record's `pid` and removes the
   temp tree.
5. **The `Foreign` path**, because it is the failure a real user hits and its message is already
   good: publish a record for the same cwd with a different `db` by starting one daemon with
   `--db a.db`, then `spawnGui` with `--db b.db`. Assert the rejection carries
   `discover_or_start`'s own sentence about a different project, verbatim.
6. **No credential in a log or an error.** Assert that every string `spawnGui` produces on a
   failure path, and every string it logs on success, matches `#k=` nowhere. Constraint 3.

**Done:** `npm --prefix electron run test` green including the two real-binary tests; no daemon left
running afterwards (assert by pid, the way `web/tests/harness.ts` proves its own teardown);
`check_boundaries.py` still green.

---

## Task 3: the window, the navigation policy, and the permission denial

**Rulings:** spec §1.1 (`loadURL` onto the daemon's origin), §5.1 (the three flags), §5.2 (no
preload), §5.3 (navigation), §5.4 (permissions), §5.5 (DevTools), §5.7 (non-persistent session).
Constraints 2, 4.

**Files created:** `electron/src/window.js`, `electron/src/navigation.js`,
`electron/tests/navigation.test.js`.
**Files edited:** `electron/src/constants.js` (default window size).

`window.js` creates exactly one `BrowserWindow`:

```
webPreferences: { contextIsolation: true, nodeIntegration: false, sandbox: true,
                  partition: <a non-persistent partition name> }
```

and **no `preload` key at all** — spec §5.2. Leave `webSecurity` and `webviewTag` at their
defaults and say so in a comment naming the ruling, so a later reader does not "helpfully" add
them explicitly and then flip one.

Then `win.loadURL(url)` with the URL Task 2 produced, and nothing else. No `webRequest` handler, no
`protocol.handle`, no `registerSchemesAsPrivileged` — all three are Task 1's forbidden identifiers,
so the check catches an attempt.

`navigation.js` exports **`classifyNavigation(url, daemonOrigin)`** — pure, returning
`"internal" | "external" | "drop"` — and a `wire(win, daemonOrigin)` that installs the two handlers
spec §5.3 names, plus the two permission handlers spec §5.4 names (deny everything; return `false`
for every check), plus spec §5.5's DevTools gate on `HEPH_ELECTRON_DEVTOOLS=1`.

The scheme guard on `openExternal` is the part worth writing carefully: `http:` and `https:` pass;
everything else — `file:`, `smb:`, any registered application scheme — is dropped with a log line
and never handed to the OS. The page renders model output; spec §5.3 makes the same
untrusted-by-construction assumption gui.md §4.6's sanitizer starts from.

**Tests first** (`node --test`, pure — no Electron process yet; `wire` is exercised in Task 5):

1. `classifyNavigation` — same origin → internal; the same host on a different port → external
   (a different daemon is not this window's daemon); `https://example.com` → external;
   `file:///etc/passwd` → drop; `hephaestus://x` → drop; a malformed URL → drop, not throw.
2. A same-origin URL carrying a *different* fragment → internal. `window.location.reload()`
   navigates to the app's own URL, and blocking it would break reload entirely — the case
   opencode's own comment calls out (`src/main/windows.ts:263-268`).

**Done:** `npm --prefix electron run test` and `run check` green; `check_boundaries.py` green with
the seven forbidden identifiers absent from real source, not merely unused.

---

## Task 4: lifecycle and honest failure

**Rulings:** spec §4.1 (one window, one project), §4.2 (never stop the daemon; quit on last window
close on every platform), §4.3 (no single-instance lock), §4.5 (failure is visible), §2.5 (the
guard's message). Constraints 6, 14.

**Files created:** `electron/src/main.js`, `electron/src/failure.js`,
`electron/tests/failure.test.js`.

`main.js` is the entry point and is deliberately short: await `app.whenReady()`, run
`spawnGui({ cwd: process.cwd(), … })`, create the window, load the URL. On any typed failure from
Task 2, create the *same* window and load spec §4.5's failure document instead.

Four lifecycle rulings, each one line of code and one comment naming the ruling:

- `app.on("window-all-closed", () => app.quit())` — **on every platform, macOS included**. The
  comment carries spec §4.2's reason: the convention exists so a dockless app can open a new
  window, and a shell that owns one window for one project has none to open.
- **No `requestSingleInstanceLock`.** The comment carries spec §4.3's reason and names the trigger
  (deep links), so its absence reads as a decision. There is nothing to write except the comment,
  which is exactly why the comment is required.
- **No daemon teardown.** No signal, no `kill`, no `stop` on quit. gateway-crate.md §6.6's idle
  shutdown owns it, and its predicate lets a turn started in a closing window finish — the property
  §6.6 explicitly built by refusing jcode's `process::exit`-over-live-work mechanism.
- **No renderer auto-reload** on crash (spec §3.2's third bullet: a reload cannot succeed, so it
  would produce a flickering window that never explains itself). Show the crash instead.

`failure.js` exports **`failureDocument({ title, message, detail })`** — pure, returning a `data:`
URL of inert HTML with every interpolated value escaped. It is loaded into a window with the same
`webPreferences` as any other (Constraint 2), it contains no script, and it is **not** a file on
disk (spec §1.3 item 1: the shell ships no renderer assets).

**Tests first:**

1. `failureDocument` escapes `<`, `>`, `&`, `"` and `'` in all three fields — a daemon error can
   quote a user-supplied path, and a path can contain a `<`.
2. `failureDocument` output contains no `<script`, and the `data:` URL is well-formed.
3. **Constraint 3 again, at this boundary:** a `failureDocument` built from a message that
   happens to contain a URL-with-fragment does not reproduce the fragment — the shell's failure
   paths never see one, and this test pins that they cannot start to.

**Done:** `npm --prefix electron start` from a project directory opens a window on the daemon's
origin showing the client; run from a directory whose `hephaestus.db` cannot be opened, it opens a
window showing `discover_or_start`'s own message and the stderr tail; run from `/`, it refuses with
spec §2.5's sentence. Report the three by observation — the automated proof is Task 5.

---

## Task 5: the end-to-end test — **the milestone**

**Rulings:** spec §9.1 (do not re-prove the web suite), §9.2 (one test, four assertions), §9.4 (why
the web harness is not reused). Constraints 5, 13.

**Files created:** `electron/playwright.config.ts`, `electron/tests/e2e/shell.spec.ts`,
`electron/tests/e2e/harness.js`.
**Files edited:** `electron/package.json` (the `e2e` script already exists from Task 1; wire
`globalSetup` if the config needs one).

This is the task after which the shell is provable. It is deliberately **one** spec file with four
assertions, against **the real `hephaestus` binary**, not against
`crates/gateway/examples/scripted_daemon.rs` — the spawn seam is the only thing the shell owns
(spec §9.2), and `scripted_daemon`'s machine-readable stdout line is a code path web-client.md
§2.3 item 7 scoped to the example binary, so a shell test built on it would test something no user
has.

The harness (`harness.js`, ~40 lines, duplicating `web/tests/harness.ts`'s teardown discipline
rather than importing it — Constraint 5, spec §9.4): a unique temp project directory, a unique
`HEPH_STATE_DIR`, `$HEPHAESTUS_BIN` pointed at the built binary, and a teardown that reads the
daemon's `pid` out of the registry record it published, signals it, escalates after a bounded
deadline, and removes the temp tree with failures ignored.

**Tests, in this order:**

1. **The seam.** `_electron.launch({ args: ["."], cwd: <temp project>, env })`. Assert the first
   window's URL origin is `http://127.0.0.1:<port>`, and that `<port>` equals the port in the
   `endpoint` field of `$HEPH_STATE_DIR/daemons/<flattened cwd>.json`. This is what proves the
   shell went **through** `hephaestus gui` and the registry rather than around them — Constraint 6,
   asserted rather than reviewed.
2. **First light, through the shell.** The renderer reaches `data-conn="live"`
   (`web/src/constants.ts`'s `DATA_ATTRIBUTES.connection`) and logs no console error. This is spec
   §0's measurement (2), and it is simultaneously spec §3.3's fence check: if Chromium sends a
   header the four-point fence refuses, **F1 fired** and it shows up here as a blocked connection
   state with its typed reason — report it as a finding for `gateway`, do not adjust a header in
   the shell (Constraint 2).
3. **The renderer is not privileged.** In-page: `typeof window.require`, `typeof window.process`,
   `typeof window.module` are all `"undefined"`, and no `contextBridge` global exists (assert the
   shape, not one name — enumerate `window`'s own non-standard keys and assert the set is empty of
   anything the shell could have added). Spec §5.1 and §5.2, asserted from the side that matters.
4. **Teardown is real.** After teardown the daemon's pid is gone and the temp state directory and
   database are removed. A leaked daemon fails the test rather than slowly filling the machine —
   the same proof `web/tests/e2e/first-light.spec.ts` makes for its own fixture.

**Done:** `npm --prefix electron run e2e` green from a clean tree with `$HEPHAESTUS_BIN` set;
`npm --prefix web run e2e` still green and untouched; `cargo test --workspace` green;
`python3 scripts/check_boundaries.py` green.

**If assertion 1 or 2 fails, stop.** Both are §0's falsification conditions, and the correct output
of this task in that case is a written finding, not a workaround.

---

## Task 6: documentation closure, the amendments, and the experiment record

**Rulings:** spec §0 (the measurement), §10 (what this change does not touch), §12 (the open
questions this item hands on). Constraint 1's sanctioned exception.

**Files edited:** `CLAUDE.md`, `docs/experiments/README.md`, `docs/design/gui.md`,
`docs/design/gateway-crate.md`, `docs/design/web-client.md`, `docs/design/electron-shell.md`
(the amendment dispositions), `electron/README.md`.

**1. Apply the five amendments below**, each in the section it names, each carrying the
*Amended 2026-…, electron-shell-plan.md Amendment N* marker the sibling specs already use.

**2. `CLAUDE.md`:**

- The Commands block gains `npm --prefix electron run check`, `npm --prefix electron run test`,
  `npm --prefix electron run e2e`, and `npm --prefix electron start`, with the same "not invoked
  from cargo" sentence the `web/` lines carry.
- The `check_boundaries.py` line's comment becomes "the crate dependency graph, `web/`'s layer map,
  **and `electron/`'s dependency and identifier rules**".
- The deferred-capabilities paragraph currently reads that items *"9 (diffs) and 10 (Electron) have
  not started."* Update **only the Electron half** — the diffs architect owns the other half and is
  writing concurrently; if the sentence has already changed, edit around it rather than over it.

**3. `docs/experiments/README.md`** gains a result block for gui.md §8 item 10, in the form the
three existing blocks use, recording spec §0's three measurements: the `git diff --stat` scope, the
end-to-end assertion, and the boundary check. **Record the measurement honestly**, including any of
F1/F2/F3 that fired — a falsified prediction written down is the experiment working (gui.md §0),
and item 5's own record already carries one inverted prediction (§7.2's).

**4. `electron/README.md`** — how to run it, in five lines: build the binary, build `web/dist`,
`npm --prefix electron install`, `cd <project> && HEPHAESTUS_BIN=… npx electron <repo>/electron`,
and the one-sentence statement of what the shell is (spec §1.1) so a reader does not go looking for
renderer code.

**5. Add the amendment-disposition table** to the bottom of this plan, in `web-client-plan.md`'s
own form: each amendment, applied / superseded / withdrawn, with the commit.

**Done:** every amendment applied and every cross-reference resolving; `cargo test --workspace`,
`python3 scripts/check_boundaries.py`, `npm --prefix web run check`, `npm --prefix electron run
check`, `npm --prefix electron run test` and `npm --prefix electron run e2e` all green; `grep -rn
"electron-shell.md" docs/` shows the sibling specs pointing here.

---

## After Task 6

The shell is runnable and proven, and three things are true that were not before: gui.md §8 is
complete except for item 9, the boundary command polices three languages, and there is a written
record of whether a desktop shell over this design costs 200 lines or 17,000.

What is deliberately still open is spec §12's six questions, and the one that decides the next
move is **Q3** (the reload problem) — because it is the only one a week of daily use answers by
itself, which is gui.md Q4's own standard for when a v1 honesty cost becomes a v1.1 feature.

---

## Amendments this plan requires

Each names a section and its replacement text. None is applied by Tasks 1–5; **Task 6 applies
them**, and any task that trips over one must cite it rather than working around it.

**Written as amendments rather than edits because a sibling architect is concurrently writing
`docs/design/diffs.md`** and the shared files below must not be edited by two authors at once. Each
amendment names its file and section precisely so Task 6 can apply it against whatever those files
say at that point. **None of the five is claimed by a sibling plan**: `web-client-plan.md`'s eight
amendments are all dispositioned, and `gateway-crate-plan.md`'s list closed with item 6.

### Amendment 1 — `gui.md` §8 item 10 gains its scope, and points at this spec

**Cause.** gui.md §8 item 10 is one line — *"Electron shell around the same build."* It does not
say the shell is unpackaged, does not say auto-update is out, and does not point at a spec, so a
reader arriving at item 10 has no way to know that "the shell" in v1 means a dev-run window rather
than a signed application. Every other item in that list resolves to a spec; this one should too.

**Replacement text for gui.md §8 item 10:**

> 10. **Electron shell** around the same build — its own spec,
>     [`electron-shell.md`](electron-shell.md). A `BrowserWindow` onto the daemon's own origin,
>     driving `hephaestus gui --no-open` for the URL; **no preload, no packaging, no auto-update in
>     v1** (its §5.2, §6). Its claim is that it needs zero changes to `crates/`, `web/`, or the
>     protocol, and that claim is the item's measurement.

### Amendment 2 — `gateway-crate.md` §8.2's stdout becomes a promise, not a courtesy

**Conflict.** §8.2 says *"The URL goes to stdout so a failed opener leaves the user something to
paste."* That describes a courtesy to a human. `electron-shell.md` §2.1 makes it a **machine
interface**: the shell reads exactly one line and validates its shape. The property already holds
in the code — `run_gui` prints only `url` and routes retry diagnostics to stderr with a comment
saying why — but the spec does not promise it, so a future banner line on `gui`'s stdout would be
a defensible change that breaks a documented consumer. Nothing in `crates/` changes; a sentence is
added (Constraint 1 is not violated).

**Text to append to gateway-crate.md §8.2:**

> **The stdout contract is exactly one line, and it is a machine interface** (added 2026-…,
> `electron-shell-plan.md` Amendment 2). `gui` writes the URL and nothing else to stdout —
> per-attempt discovery diagnostics and every fatal message go to stderr, which `run_gui`'s own
> comment already states as the reason ("so it can never be mistaken for the URL a script
> captures"). `electron-shell.md` §2.1 is the second consumer and reads that line directly, so
> adding a banner, a progress line, or a second line here is a breaking change to a documented
> interface, not a cosmetic one. What is **not** promised, and deliberately: no JSON, no
> `--format` flag, and no second credential channel — `web-client.md` §2.3 item 7's refusal for
> `hephaestus serve` applies here for the same reason.

### Amendment 3 — `web-client.md` §2.3 item 2's rule extends to an Electron host

**Cause.** §2.3 item 2 says the client *"never reads a host, port, or endpoint from configuration
or from an environment variable."* Written before a shell existed, it does not name the carrier a
shell would introduce — a `contextBridge` global — and that is precisely the carrier that would
break it, because it looks like neither configuration nor an environment variable.
`electron-shell.md` §5.2 removes the temptation by having no preload at all, but the *client's* own
rule should say so, since the client is the thing that must not read one.

**Text to append to web-client.md §2.3's item 2:**

> **…and not from an injected global.** The rule holds in every host the bundle runs in. A desktop
> shell that supplied the endpoint or the credential through a preload bridge would satisfy the
> letter of "no configuration, no environment variable" and break the rule's purpose, which is that
> **one build behaves identically everywhere**. `electron-shell.md` §1.3 item 3 states the same
> constraint from the shell's side and §5.2 removes the carrier entirely: the shell registers no
> preload script, so there is no bridge to read.

### Amendment 4 — `web-client.md` §2.4's "second half" becomes "second and third"

**Cause.** §2.4 rules that *"`scripts/check_boundaries.py` gains a second half"* so the one command
CLAUDE.md names polices both languages. `electron/` is a third linkage unit with a third dependency
list, and `electron-shell.md` §8.2 gives the script a third half. §2.4's text, read literally after
that lands, says the script has two halves when it has three — and its own "leaving an entire
client outside them is the same failure by omission" argument is exactly why the third exists.

**Replacement text for web-client.md §2.4's ruling:**

> > **Ruling: `scripts/check_boundaries.py` gains a second half that reads `web/package.json` and
> > `web/src/`, so the command CLAUDE.md already names — `python3 scripts/check_boundaries.py` —
> > polices every language in the repository. Two new maps, edited deliberately in the same commit
> > as any change that needs them, exactly like `ALLOWED` and `EXTERNAL`.**
>
> *(Amended 2026-…, `electron-shell-plan.md` Amendment 4: the script gained a **third** half with
> gui.md §8 item 10 — `ELECTRON_EXTERNAL` and `ELECTRON_FORBIDDEN` over `electron/`, specified in
> `electron-shell.md` §8.2. The discipline is unchanged and the argument is this section's own; only
> the count moved. `electron/`'s half has no layer map, which that section records as declined with
> its trigger.)*

### Amendment 5 — `gui.md` §3.2 records what per-project keying costs a packaged app

**Cause.** gui.md §3.2 rules one daemon per project directory and §7.6 rules that a `cwd` picker is
the wrong shape because *"it would ask the user a question the process already answers."* Both are
right, and together they have a consequence neither section states: **a desktop application
launched from Finder has no cwd, so no process answers the question, and a picker stops being
avoidable.** That consequence is what keeps `electron-shell.md` §6 unpackaged, and it belongs in the
record that made it rather than only in the spec that hit it.

**Text to append to gui.md §3.2's row (or as a note beneath the §3 table):**

> **What per-project keying costs a packaged app** (recorded 2026-…, `electron-shell-plan.md`
> Amendment 5). Keying by cwd is free for every client that has one — the TUI, `hephaestus gui`,
> a browser opened by it. It is **not** free for a double-clicked `.app`, whose cwd is `/`: no
> process knows the project, so §7.6's "the process already answers" does not hold and a project
> picker becomes unavoidable. A picker is a product surface (recents, validation, first-run
> onboarding) rather than a shell one, which is why `electron-shell.md` §6 scopes the Electron
> shell's v1 to a dev-run window launched from a project directory and defers packaging behind it.
> Recorded so the deferral reads as a consequence of §3.2 rather than as a scheduling choice.

---

## Open questions carried, not answered

`electron-shell.md` §12 holds six. Two are worth restating here because they are **this plan's** to
watch rather than the spec's to decide:

- **Q1 (`hephaestus gui` has no `--idle-shutdown` passthrough).** Task 5's teardown kills by pid
  because of it. Do **not** add the flag inside this plan: it is a `cli`/`gateway` change and would
  falsify spec §0's measurement (1) for a test's convenience. Raise it against
  `gateway-crate.md` §8.2 if a second consumer wants it.
- **Q3 (the reload problem).** Task 6's "After Task 6" note makes it the thing a week of use
  decides. Its two candidate fixes live in two different repositories-worth of code, and picking
  the wrong one is how an Electron-shaped concern gets into `web/src/`.

---

## Amendment dispositions (Task 6, 2026-08-31)

Every amendment above is applied to its target spec. **None was withdrawn or superseded.**

| # | Disposition | Where it landed |
|---|---|---|
| **1** — `gui.md` §8 item 10 gains its scope, and points at this spec | **Applied** | gui.md §8 item 10 (replaced verbatim), landed with Task 6's commit |
| **2** — `gateway-crate.md` §8.2's stdout becomes a promise, not a courtesy | **Applied** | gateway-crate.md §8.2 (text appended after the ruling paragraph), landed with Task 6's commit |
| **3** — `web-client.md` §2.3 item 2's rule extends to an Electron host | **Applied** | web-client.md §2.3 item 2 (text appended), landed with Task 6's commit |
| **4** — `web-client.md` §2.4's "second half" becomes "second and third" | **Applied** | web-client.md §2.4's ruling (replaced verbatim), landed with Task 6's commit |
| **5** — `gui.md` §3.2 records what per-project keying costs a packaged app | **Applied** | gui.md §3 (a note beneath the topology table, below the §3.2 row), landed with Task 6's commit |

The result is recorded in `docs/experiments/README.md`'s **GUI client (web + daemon)** row, which
gains an **Electron shell (2026-08-31)** result block: gui.md §8 item 10's hypothesis confirmed,
with two honest prediction adjustments (the `_electron.launch` app-path argument, and `data-conn`'s
actual `"connected"` value against the spec's `"live"` paraphrase) recorded rather than
silently corrected, and one environment finding (`node --test` needs a glob, not a bare
directory) carried from Task 1. `grep -rn "electron-shell.md" docs/` shows `gui.md`,
`gateway-crate.md` and `web-client.md` all pointing here, per Task 6's own Done criterion.
