# `electron/` — Design Spec

The desktop shell around the **identical** web build. gui.md §8 item 10; gui.md §2.1 ("Web app
first; Electron shell later, loading the identical build") and §2.2 (Electron over Tauri, argued
and decided, "size is the accepted cost") are the parent rulings and are not reopened here.

Decided 2026-08-30, pre-implementation. Written against a shipped web client and a shipped
daemon: gui.md §8 items 1–7 have run (CLAUDE.md's own experiment paragraph), so every ruling
below is written against real code rather than against a plan.

Read first, because this spec deliberately re-decides nothing they own:

- **[gui.md](gui.md)** §2.1, §2.2, §2.4 (one origin, one version, one artifact), §3.2 (one daemon
  per project directory), §6.1 (the per-boot secret and the fence), §6.3 (sandboxing the app is
  out of scope; Developer ID + notarization is "the bar for §2.2's shell"), §8 item 10.
- **[gateway-crate.md](gateway-crate.md)** §5.2 (the secret), §5.3 (where it is checked), §5.4
  (the four-point fence), §5.6 (the URL fragment), §6 (the registry), §6.6 (idle shutdown), §7
  (static assets), §8.2 (`hephaestus gui`), §8.5 (spawning the daemon).
- **[web-client.md](web-client.md)** §2.3 (the build contract: the client derives its socket from
  `document.location` alone, and the secret lives in memory only), §2.4 (what replaces the
  boundary map).

Peer evidence, checked out beside this repo and cited by file and line: `../opencode/packages/
desktop` (8,526 lines of TypeScript around a SolidJS web app), `../hermes-agent/apps/desktop/
electron` (a 17,629-line `main.ts`), `../t3code/apps/desktop`, `../grok-bot-0.18-reconstructed/
source/electron-main`. Where a peer is cited as a counter-example it is because it solved a
problem we are choosing not to create.

---

## 0. The hypothesis, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. gui.md §0 wrote the GUI's; this item inherits it and narrows it to something a single
commit can measure.

> **Hypothesis.** A desktop shell for this harness is a window onto the daemon's own origin and
> nothing else. Building it requires **zero changes to `crates/`, to `web/`, and to the
> protocol** — because the daemon already serves an origin, already mints a credential, already
> hands that credential to a page through a URL fragment, and already has a verb whose entire job
> is to find-or-start a daemon and print that URL.
>
> **Measurement.** (1) `git diff --stat` for the commit that lands the shell touches only
> `electron/`, `scripts/check_boundaries.py`, `CLAUDE.md` and the docs. Any line changed under
> `crates/` or `web/src/` is a **recorded gap**, written up before it is implemented, in the form
> gui.md §7 uses. (2) One end-to-end test launches the shell against a daemon started by the real
> `hephaestus gui`, and asserts the renderer reaches `data-conn="live"` — the same assertion
> `web/tests/e2e/first-light.spec.ts` makes through a browser, through a different host. (3) The
> `check_boundaries.py` third half (§8) fails on any of the seven identifiers §5 forbids.
>
> **Named in advance, so a surprise is not retro-fitted into the prediction.** Three things could
> force a change outside `electron/`, and each is a legitimate falsification rather than a bug to
> paper over:
>
> - **F1.** Chromium sends a request header on a `loadURL` navigation or on the page's WebSocket
>   upgrade that gateway-crate.md §5.4's fence refuses. §3.3 states the prediction precisely so
>   the test can check it rather than the shell assuming it.
> - **F2.** The reload problem (§4.4) proves intolerable in daily use and the fix has to live in
>   `web/src/`.
> - **F3.** `hephaestus gui`'s stdout turns out to be insufficient as a machine interface — for
>   instance because a daemon that is already running needs a different code path. §2.4 is the
>   amendment that pins the contract; if it has to grow a flag, that is a `cli`/`gateway` change
>   and F3 fired.

**Known before starting.** The shell cannot be packaged in v1 and the reason is structural, not
scheduling: gui.md §3.2 keys a daemon by the project's canonicalized cwd, and a double-clicked
`.app` has no meaningful cwd (§2.5). That single fact is what makes §6's scope a dev-run shell.

---

## 1. What the shell is

### 1.1 The load-bearing ruling

> **Ruling: the shell is one `BrowserWindow` whose `loadURL` target is the daemon's own origin —
> `http://127.0.0.1:PORT/#k=<64 hex>`, the exact string `hephaestus gui` already prints. It
> registers no custom scheme, serves no files, ships no renderer assets, and adds no header to
> any request.**

The daemon already is an HTTP server on a loopback origin, by gui.md §2.4's ruling, and it already
serves `index.html` and the content-hashed assets beside it from an embedded table
(gateway-crate.md §7.1). A shell that loaded the bundle from `file://` or from a custom scheme
would be re-serving, from a second origin, an artifact the daemon is already serving from the
first — and it would then have to reconcile the two origins with the daemon's fence.

That reconciliation is not hypothetical. All three peers that took the custom-scheme route pay for
it, in the same place, and the bill is visible in their source:

| Harness | Where the renderer loads from | What it had to do to the security boundary |
|---|---|---|
| **opencode** | `oc://renderer/index.html`, a privileged scheme handled in the main process (`packages/desktop/src/main/windows.ts:22-23`, `:35-45`, `:294-333`, `:338-342`) | Its embedded server must allowlist the shell's origin — `Server.listen({ …, cors: ["oc://renderer"] })` (`src/main/sidecar.ts:64`) — **and** the main process injects `Access-Control-Allow-Origin: *` into requests and responses via `webRequest` (`windows.ts:213`, `:503`) |
| **t3code** | `t3code://app/…`, a privileged scheme with `corsEnabled: true` (`apps/desktop/src/electron/ElectronProtocol.ts:11-12`, `:112-129`) | A main-process proxy that forwards every request to the backend after **deleting `host`, `origin`, `referer`, and every `sec-fetch-*` header** (`ElectronProtocol.ts:152-169`) |
| **hermes** | `dist/index.html` out of the asar (`apps/desktop/electron/main.ts:4407-4408`) | The credential moves to a WebSocket query parameter, the HTTP readiness probe and the WS upgrade end up using *different* credentials and *different* guards, and a dedicated 100-line module exists solely to check the second one because the first can pass while it fails (`gateway-ws-probe.ts:1-33`, `dashboard-token.ts:1-9`) |

Read t3code's row again against gateway-crate.md §5.4. Our fence is exactly four checks: the bind
address, `Host`, `Sec-Fetch-Site`, and `Origin`. t3code's proxy strips three of those four off
every request before the backend sees them. **Adopting a custom scheme means writing the code that
dismantles the fence** — not weakening it by accident, but as the mandatory first step, because a
page on `t3code://app` cannot otherwise talk to a server on `http://127.0.0.1:PORT`. gui.md §6.1
calls loopback "not a boundary" and builds the fence for that reason; a shell whose first act is to
delete it has inverted the design.

The alternatives, each with its sentence:

| Option | Verdict |
|---|---|
| **`loadURL` onto the daemon's origin** | **Chosen.** The page is a page. The fence, the secret, the same-origin socket derivation (web-client.md §2.3 item 2), the SPA fallback and the cache headers all apply unchanged, because nothing about the request changed. |
| A privileged custom scheme serving `web/dist` from the app bundle | **Rejected.** Requires CORS on the daemon or header rewriting in the shell (the table above), duplicates the asset server gateway-crate.md §7 already ships, and reintroduces the version-skew problem gui.md §2.4 exists to prevent — the shell's copy of the bundle and the daemon's embedded copy are two artifacts. hermes's `renderer-bundle.ts` is 100+ lines of detection for precisely the torn-generation failure two copies make possible. |
| `file://` directly | **Rejected**, and more strongly: `file://` is an opaque origin, so the page's `document.location`-derived socket URL (web-client.md §2.3 item 2) becomes meaningless and the client would need an Electron-only branch — which is the one thing §1.3 forbids. |
| Claude.app's shape: the whole SPA local, over `app://`, with **no localhost HTTP server** at all *(gui.md §2.4, forensics)* | **Rejected as unavailable.** It is coherent for an app whose backend is a remote HTTPS API. Ours is a local daemon that owns a SQLite writer and must be reachable by the TUI too (gui.md §3.5); there is no version of this design without a local server, so there is no version without a local origin. |
| A `BrowserView`/`WebContentsView` embedded in a native chrome | **Rejected.** It is the same page load plus a native layout to maintain, for a v1 with no native surfaces to lay out. |

### 1.2 What the shell is not

- **Not a second client.** It speaks no protocol, parses no frame, holds no session state, and
  imports nothing from `web/src/`. gui.md §1.2's "not a privileged client" applies to the shell
  more strictly than to the page: the page at least speaks the wire.
- **Not a transport.** No IPC channel carries a protocol message. The renderer's socket goes
  directly to the daemon, exactly as in a browser tab. hermes's shell is the counter-example and
  says so about itself — its Electron app "owns every gateway socket and brokers the
  cross-connection agent relay" (`../reports/hermes-agent.md` §4) — which is how a shell becomes
  17,629 lines.
- **Not a supervisor.** It does not restart the daemon, does not health-check it, does not stop
  it. §4.2.
- **Not a place a decision lives.** Every behaviour the user sees — reconnect, honest states, the
  approval takeover, the sidebar — is the web client's, already specified and already tested.

### 1.3 The identical-build rule, stated mechanically

gui.md §2.1 says "loading the identical build." Three mechanical consequences, each checkable:

1. **The shell ships no renderer files.** There is no copy of `web/dist` in `electron/`, and
   nothing in `electron/` reads one.
2. **`electron/` may not import from `web/src/` or `web/tests/`**, in either direction. Enforced
   by §8's boundary rule, not by review — a shared import is exactly how "identical" stops being
   true.
3. **The web client contains no Electron branch.** No `window.electron`, no `navigator.userAgent`
   sniff, no `import.meta.env` switch. web-client.md §2.3's "there is no switch in client code"
   ruling already forbids the dev/embedded branch for the same reason; this extends the same
   sentence to the shell. The client cannot tell, and must not ask, which host it is in.

**Amendment (ui-mac-native-plan.md decision 4, Task 8, 2026-10-01).** The macOS restyle's inset
traffic lights are consistent with item 3 by the same argument, not an exception to it: the CSS
the page uses to lay out around the traffic-light gap — the Window Controls Overlay environment
variables (`env(titlebar-area-x, 0px)` and friends) and the `app-region: drag` property — are web
standards that resolve to an inert fallback in any browser or installed PWA, so reading them is
not an Electron branch. Nothing was added for the shell to detect; see §5.2's own amendment for
the mechanism and for the one thing that WOULD count as detection (and is forbidden).

**Amendment (in-window project switcher, 2026-10-04).** Item 3 now has one narrow exception. It is
about what the page may *learn*, not about which host it is in. The shell appends `&project-menu=1`
to the launch fragment, so the page reads `#k=<64 hex>&project-menu=1` where it used to read
`#k=<64 hex>`. The flag means one thing: "a project menu can be requested here." Without it (a plain
browser tab, or any host that offers no such menu) the page shows no project button. The page still
has no `window.electron`, no user-agent sniff and no host name to ask for. It learns one capability
from its own URL, the same way it learns its credential. §5.2's amendment of the same date has the
mechanism and its limits.

---

## 2. Who starts the daemon

### 2.1 The ruling

> **Ruling: the shell spawns the real `hephaestus` binary as `hephaestus gui --no-open`, reads
> exactly one line from its stdout, and treats that line as the URL to load. It does not
> reimplement discover-or-start, does not read the registry, and does not spawn `serve` itself.**

`crates/cli/src/main.rs`'s `run_gui` is already precisely this interface, and it was built to be
one before this spec existed:

- it runs `discover_or_start` (`main.rs:1115-1189`), which is `gateway-crate.md` §6.5's whole
  client loop — `Live` → attach, `Foreign` → refuse and name both paths, `Stale`/`Corrupt` →
  compare-and-delete and retry, `Absent` → spawn and block on the ready line, bounded by
  `DISCOVERY_ATTEMPTS`;
- it prints **only** the URL to stdout (`println!("{url}")`), and routes its per-attempt retry
  diagnostics to stderr with the reason written out in the code: *"stderr only, never stdout, so
  it can never be mistaken for the URL a script captures"*;
- `--no-open` suppresses the platform opener and nothing else — `opener_invocation` is the single
  gate, and the URL still reaches stdout either way (`main.rs:1225-1231`, `:1297`).

So the seam already exists, is already tested, and already has the property a machine consumer
needs. The shell's entire daemon story is: spawn, read one line, load it.

**Precedent for driving the binary rather than reimplementing it.** Both peers that ship a
per-project or per-machine backend do exactly this and neither reimplements the discovery:

- **hermes** builds its backend argv as `['serve', '--host', '127.0.0.1', '--port', '0']`
  (`apps/desktop/electron/backend-command.ts:14-22`) and keeps a documented fallback to the older
  `dashboard --no-open` spelling for runtimes that predate `serve` — the shell tracks the CLI's
  interface, not its internals.
- **opencode** shells out to its own CLI twice — `service start` for the endpoint and `service get
  password` for the credential — with the password redacted in its logs
  (`packages/desktop/src/main/background-cli.ts:41-49`). Its shell knows the CLI's *commands*; it
  does not know the CLI's registry format.

And the measurement precedent is this repo's own. gateway-crate.md §8.3 states it for the TUI: *"if
attaching the TUI to the daemon requires a change inside `crates/tui`, the transport abstraction
was wrong somewhere."* Item 6 landed with `crates/tui/` untouched. The same test applies here: if
the shell needs to know what a `DaemonRecord` looks like, `hephaestus gui` was the wrong seam.

The rejected alternatives:

| Option | Verdict |
|---|---|
| Reimplement discover-or-start in JavaScript | **Rejected.** It is a second implementation of the flattened-path key, the `hard_link` exclusive publish, the `0600`/`0700` permission verification, the auth-gated `/healthz` probe, the `Foreign`/`Stale`/`Corrupt` trichotomy and the bounded retry — ~400 lines of security-relevant logic whose only job is to agree, byte for byte, with Rust code that already exists. jcode is the harness that has two registry code paths and its own launch path does not use the registry at all (gateway-crate.md §6.4); that is the shape being avoided. |
| Read `~/.hephaestus/daemons/<key>.json` from Node | **Rejected.** It reads a `0600` bearer credential into a JavaScript heap for no benefit, and it still has to reimplement §6.4's probe to know whether the record is live — the file alone does not answer the question. |
| Spawn `hephaestus serve --listen ws://127.0.0.1:0` directly and read *its* ready line | **Rejected.** That is the daemon-side half of §6.5, not the client-side half: it skips the `Live` check entirely, so a second window in the same project would race for the `hard_link` publish and one of them would exit `EXIT_DAEMON_EXISTS` (44) with the shell holding a dead pipe. The ready line also carries only the address — **not the secret** (`main.rs:1159-1161`) — so the shell would then have to read the registry anyway, i.e. the previous row. |
| Ship a `hephaestus` binary inside the Electron app resources, opencode-style (`background-cli.ts:59-77` stages a copy into `userData`) | **Rejected for v1**, and it is downstream of §6 rather than a decision of its own: an unpackaged, dev-run shell has a source checkout to find the binary in. It becomes the right answer the day the shell is packaged, and it brings a version-skew matrix (which binary, whose registry, whose database) with it. |

### 2.2 What the shell does with the child

```
argv:   hephaestus gui --no-open [--db PATH] [--config PATH]
cwd:    the shell's own process cwd (§2.5)
stdin:  ignore
stdout: pipe — exactly one line is read; the pipe is then closed
stderr: pipe — captured into a bounded ring buffer for the failure message (§4.5), never parsed
```

`hephaestus gui` **exits after printing** (`run_gui` returns `ExitCode::SUCCESS`), so the child is
short-lived by construction and the shell waits for its exit rather than adopting it. The *daemon*
it may have started is a different process entirely, in its own process group
(`spawn_daemon`'s `process_group(0)`, gateway-crate.md §8.5), and is not the shell's child at all.
That is the property §4.2 depends on: killing the shell cannot kill the daemon, and does not try.

Failure is classified, not guessed:

| Observation | Treatment |
|---|---|
| One line matching `^http://[^/]+/#k=[0-9a-f]{64}$` | Success. The line is the URL. |
| A line that does not match | Hard failure naming the line, verbatim, truncated. A `gui` that prints something else has broken §2.4's contract and the shell must say so rather than pass an unvalidated string to `loadURL`. |
| EOF before any line, or a non-zero exit | Hard failure carrying the captured stderr. This is where `Foreign` entries, permission refusals and `--db` mistakes surface, already phrased for a human by `discover_or_start`. |
| Neither within `GUI_SPAWN_TIMEOUT` | Hard failure. Bounded because `cli`'s own `spawn_daemon` bounds its equivalent read (`DAEMON_START_TIMEOUT`, gateway-crate.md §11) — an unbounded read on a child's pipe is a hang with no message. |

The 64-hex validation is not decoration: it is the one place the shell can cheaply prove it is
about to navigate to the shape gateway-crate.md §5.6 specifies, and it makes an accidental
`?token=` regression in `cli` a shell-side test failure rather than a silent downgrade.

### 2.3 The binary the shell spawns

Resolution order, first hit wins: `$HEPHAESTUS_BIN`, then `hephaestus` on `PATH`. Nothing else —
no `target/debug` guessing, no `which` heuristics, no bundled copy (§2.1's last row). A miss is a
named error telling the user to build or install, in the shape gateway-crate.md's errors use.

`$HEPHAESTUS_BIN` exists for two callers: a developer running against `cargo build`'s output, and
§9's test, which must point at a binary it just built. It is deliberately the *first* rung so both
work without argument.

### 2.4 The stdout contract, and the amendment it needs

`hephaestus gui`'s stdout is *already* exactly one line, and the code says why. But
gateway-crate.md §8.2 describes it as a courtesy — *"The URL goes to stdout so a failed opener
leaves the user something to paste"* — and web-client.md §2.3 item 7 went out of its way to refuse
a second credential channel on `hephaestus serve`'s stdout. Neither text *promises* the one-line
property to a program.

> **This spec depends on that promise, so the plan amends §8.2 to make it one** — see
> `electron-shell-plan.md` Amendment 2. Nothing in the code changes; a sentence is added, so a
> future banner line on `gui`'s stdout is a spec violation caught in review rather than a shell
> that loads `hephaestus 0.1.0-dev` as a URL.

Note what is *not* being asked for: no JSON, no second line, no `--format` flag. web-client.md
§2.3 item 7's reasoning holds — the machine-readable listening line belongs to
`crates/gateway/examples/scripted_daemon.rs`, and a shipped binary should not grow a second
credential channel for one consumer's convenience. One line that a human can also read is the
whole interface.

### 2.5 Which project — and why this is what keeps v1 unpackaged

`hephaestus gui` derives the project from `canonical_cwd()`. The shell therefore contributes
nothing but its own cwd, and gets the right answer for free **when it is launched from a project
directory** — `electron .` run from a terminal, which is exactly §6's scope.

> **Ruling: the project is the shell process's own cwd, and the shell refuses to start when that
> cwd is `/` or the user's home directory, naming the reason.**

A double-clicked `.app` on macOS has cwd `/`. Without the guard, the shell would silently start a
daemon for `/`, open a database at `/hephaestus.db`, and present the user with an agent attached to
their root filesystem. The guard turns a silent wrong answer into a sentence.

*Amended 2026-10-02 (state-dir.md §9): the database would no longer land at `/hephaestus.db`; the
guard stands for the agent's scope — everything under `/` or `$HOME` would count as "inside the
project" — and its message says that instead.*

This is the structural fact behind §6, and it is worth stating as a design consequence rather than
a packaging detail: **gui.md §3.2's per-project keying means a packaged desktop app must ask the
user which project, and gui.md §7.6 already ruled that asking is the wrong shape** — *"it would
ask the user a question the process already answers, which is the exact mistake tui-crate.md §5.1
recorded and reversed."* That ruling was written about the browser, where the daemon exists and
knows. For a packaged app launched from Finder, no process knows, so a picker is unavoidable — and
a picker is a project-management surface (recents, validation, "is this a git repo", first-run
onboarding) that opencode ships as `onboarding.ts` plus `isFirstLaunchOnboardingPending` and
`finishFirstLaunchOnboarding(createDefaultProject)` on its preload bridge
(`packages/desktop/src/preload/types.ts:54-55`). That is a product decision, not a shell decision,
and it is not this item's.

`--db` and `--config`, if given to the shell, are passed through to `hephaestus gui` unaltered and
unparsed. The shell does not interpret them; `cli` already does.

---

## 3. How the secret reaches the page

### 3.1 The ruling

> **Ruling: the secret reaches the renderer the same way it reaches a browser tab — inside the
> URL fragment of the page's own navigation — and by no other means. It is read from the child's
> stdout pipe into one local variable in the main process, passed once to `win.loadURL(url)`, and
> dropped. It is never written to disk, never placed on any process's argv or environment, never
> sent over IPC, and never exposed to the renderer by a preload API.**

This is the whole reason §1.1 and §5.2 can both be small. `web/src/runtime/secret.ts` already reads
`location.hash`, caches it in a module variable, and strips the fragment with
`history.replaceState` before the first render, with a test asserting neither web-storage API is
ever written (web-client.md §2.3, Amendment 1). The shell inherits all of that by doing nothing.

What the shell must specifically **not** do, each because a peer does it and pays:

- **No `--url` on Electron's own argv.** Anything on argv is readable by every process on the
  machine via `ps`, which is a strictly worse exposure than gateway-crate.md §5.6's accepted shell
  scrollback — scrollback is one terminal, `ps` is every user. The pipe is the carrier.
- **No preload bridge for the credential.** opencode's renderer gets `{url, username, password}`
  across `contextBridge` (`src/preload/types.ts:19-23`, reached by `awaitInitialization()` at
  `:48`). It has to: its renderer is on `oc://renderer` and cannot receive a credential in its own
  URL, because its URL is not the server's. Ours is. §5.2 turns this into the decision that the
  shell has no preload at all.
- **No `safeStorage`, no `electron-store`, no keychain.** There is nothing to persist: the
  credential's lifetime is the daemon's boot (gateway-crate.md §5.2), which is shorter than any
  store's. hermes reaches the opposite conclusion honestly and expensively — 554 lines of
  `hardening.ts` around `safeStorage`, `0600` credential files, symlink guards and a chmod-existing-
  file path — because its shell holds a long-lived gateway token. Ours holds nothing.

### 3.2 Consequences, recorded

- **The fragment is in `webContents.getURL()` until the page strips it**, and would appear in
  DevTools' address display and in any renderer crash dump captured in that window. This is the
  same class of exposure as §5.6's accepted "the URL is printed to the terminal", and smaller in
  duration: `readSecret()` runs before the first render. Recorded, not mitigated — mitigating it
  would mean the shell holding the secret and injecting it, which is the preload bridge just
  rejected.
- **The shell's own logs must never contain the URL.** The one-line stdout is a credential; a
  `console.log` of it is the leak. The shell logs "started a daemon for `<cwd>`" and the *origin*,
  never the fragment. opencode's `run(..., { redact: true })` for `service get password`
  (`background-cli.ts:44-47`) is the same discipline in the same position.
- **A crash of the renderer loses the credential**, because the page cleared its own hash and the
  main process dropped its copy. Electron's automatic reload of a crashed renderer would therefore
  land on the "run `hephaestus gui`" screen. §4.5's ruling is to *not* auto-reload and to show the
  crash instead — which is honest, and cheaper than the alternative of keeping the secret alive in
  the main process for the app's lifetime.

### 3.3 What the fence sees — a prediction, not an assertion

The shell adds no header and rewrites none, so the fence sees whatever Chromium sends. The
prediction, stated so §9's test can check it rather than the shell assuming it:

| Request | `Host` | `Sec-Fetch-Site` | `Origin` | Fence verdict (gateway-crate.md §5.4) |
|---|---|---|---|---|
| The `loadURL` navigation | `127.0.0.1:PORT` | `none` — a shell-initiated top-level navigation is not a cross-site one, the same class as `open`/`xdg-open` (§5.6's own worked case) | absent | pass |
| Each hashed asset | `127.0.0.1:PORT` | `same-origin` | absent or same | pass |
| The `/rpc` WebSocket upgrade | `127.0.0.1:PORT` | `same-origin` | `http://127.0.0.1:PORT` — equal to `http://` + the accepted `Host` | pass |

If any row is wrong, **F1 fired** and it is a finding for `gateway`, reported before anything is
changed. What must never happen is the shell "fixing" it: an `onBeforeSendHeaders` that adjusts a
header to satisfy the fence is a fence the shell now controls, which is opencode's row in §1.1's
table and is the thing this design exists to avoid. §8's forbidden-identifier list makes the
attempt fail the boundary check.

---

## 4. Lifecycle

### 4.1 One window, one project, one daemon

> **Ruling: the shell process owns exactly one window for exactly one project. A second project is
> a second `electron .` from that directory.**

gui.md §3.2 already made a daemon a per-directory object; making a *window* the same object keeps
the shell stateless. The alternative — one app process, N project windows — is a window registry
with per-window persisted state, a focus stack, and a project switcher: opencode's
`window-registry.ts`, `window-state.ts`, per-window `window-state-<id>.json` and
`opencode.window.<id>.dat` files (`src/main/windows.ts:56-61`, `:281-292`). All of it is correct
for a product with a project picker, and all of it is downstream of the picker we do not have
(§2.5).

### 4.2 The shell never stops the daemon

> **Ruling: closing the window quits the shell process. The shell sends no signal to the daemon,
> and does not wait for it. gateway-crate.md §6.6's idle shutdown owns the daemon's death.**

The idle predicate is *"no admitted connection **and** no running turn for `IDLE_SHUTDOWN`"* (300
s). So: closing a window mid-turn lets the turn finish and the daemon exits five minutes after it
does; closing it idle exits five minutes later; reopening within five minutes attaches to the same
daemon in the same session, because `discover_or_start` finds `Live`. Nothing needs to be built for
any of those three, which is the point.

The counter-examples bound the choice from both sides. jcode's daemon `process::exit`s from a
monitor tick with no drain and no check for running work, so *"a headless session mid-turn with no
attached client is terminated at five minutes"* — gateway-crate.md §6.6 took jcode's number and
explicitly refused its mechanism, and this ruling is what collects on that refusal. On the other
side, opencode's shell owns its backend's life and therefore needs `killSidecar` on the preload
bridge (`src/preload/index.ts:14`) plus a `stop()` threaded through the updater controller
(`src/main/updater.ts:13`) — an ownership relationship we do not have, because our daemon is not
our child (§2.2).

**On macOS, closing the last window quits.** This deviates from the platform convention that an app
survives its last window, and does so deliberately: the convention exists so a dockless app can
open a *new* window, and a shell that opens exactly one window for exactly one project (§4.1) has
nothing to open. An app running with no window and no tray icon (§7) is a process the user cannot
see and cannot reach. `window-all-closed` → `app.quit()` on every platform.

### 4.3 No single-instance lock

> **Ruling: the shell does not call `app.requestSingleInstanceLock()`, and this is a decision, not
> an omission.**

The lock's purpose is to funnel a second launch into the first process — which is exactly wrong
here, because a second launch is a second *project* (§4.1) and must get its own window and its own
daemon. Taking the lock would make `electron .` in a second directory quit silently.

The peers that take it need it for a reason we do not have: hermes takes it because it owns a
`hermes://` deep-link scheme and *"without the lock a second `hermes://` launch spawns a"* second
app (`apps/desktop/electron/main.ts:17292-17294`); grok-bot takes it, gated on `isPackaged`
(`source/electron-main/main.ts:248-250`). Both are packaged apps with OS-level entry points. §6 and
§7 say we are neither. **The lock becomes correct the same day deep links do**, and they are the
same decision — recorded here so the coupling is not rediscovered.

Two shells launched from the *same* directory are safe without a lock, and this is worth stating
because it is the case a lock would normally cover: both run `discover_or_start`, one publishes and
one finds `Live` or loses the `hard_link` race and retries into `Live` (gateway-crate.md §6.5).
Two windows on one project is a supported, if pointless, state — gui.md §5.2's connection dimension
means the daemon serves both, and gui.md §5.3's broadcast-and-first-answer-wins already covers what
happens if an approval arrives while both are open.

### 4.4 Reload

Cmd-R re-navigates to the current URL, whose fragment the page has already stripped
(`secret.ts`'s `history.replaceState`). The reloaded page therefore has no secret and renders the
"run `hephaestus gui`" screen — the same behaviour gateway-crate.md §5.6 already records for a
browser tab, arriving through the same mechanism.

> **Ruling: v1 accepts it, unchanged from the browser. The shell does not remember the URL in
> order to re-navigate.**

Remembering it means the main process holds the credential for the app's whole life so that a
keystroke can re-inject it — trading §3.1's "the secret exists in one local variable for one
navigation" for a long-lived copy, to save one command. The user's recovery is to quit and relaunch,
which is one keystroke away from the one they pressed.

Recorded as **[Q3](#12-open-questions)** because it is the most likely daily annoyance in this
document, and because the fix has two candidate homes (the shell re-navigating; the page holding the
fragment) and F2 says which one firing would falsify §0. Removing Cmd-R from the menu was considered
and rejected: a reload that does nothing is worse than a reload that lands on a screen explaining
itself, and §7's ruling keeps the default menu precisely so nothing familiar silently disappears.

### 4.5 Failure is visible

> **Ruling: a shell that cannot produce a URL shows the reason in a window. It never leaves a blank
> window, never dies silently before `ready`, and never auto-reloads a crashed renderer.**

hermes wrote the lesson in a comment above its own loader: *"A rejected `loadURL` leaves a blank
window and, unhandled, no trace anywhere"* (`apps/desktop/electron/main.ts:1660-1663`). The three
cases, and what each shows:

| Case | What the user sees |
|---|---|
| `hephaestus gui` failed (§2.2's table) | A window rendering the child's own message — `discover_or_start`'s text is already written for a human ("a daemon is already registered for this project directory, but for a different project: …") — plus the captured stderr tail. Rendered from a `data:` URL the main process builds, with the text escaped; **not** from a bundled HTML file (§1.3 item 1) and not from the daemon (there isn't one). |
| The binary was not found (§2.3) | The same window, with the resolution order named. |
| `loadURL` rejected, or the renderer crashed | The same window, with the reason. No reload loop: a reload cannot succeed (§3.2's third bullet), so retrying it would produce a flickering window that never explains itself. |

The `data:` URL is loaded into the same window with the same `webPreferences` (§5.1); it is inert
text with no script.

---

## 5. Security posture

Each row is a decision with a name, because Electron's defaults have moved over the years and "we
used the default" is not a record of anything.

### 5.1 The three `webPreferences` flags

> **Ruling: `contextIsolation: true`, `nodeIntegration: false`, `sandbox: true`. All three, on
> every window the shell creates, including §4.5's failure window.**

Unanimous across the corpus, which is worth recording precisely because it means there is no trade
to argue: opencode (`src/main/windows.ts:199-204`), hermes on every one of its four window
constructors (`main.ts:7285-7289`, `:8157-8161`, `:8262-8266`, `:13114-13117`), t3code. With
`sandbox: true` the renderer is an OS-sandboxed Chromium process with no Node at all, which is what
a page loaded from a network origin should be — and ours is loaded from a network origin.

Two more, less commonly stated: `webSecurity` is left at its default `true` (turning it off is how
a custom-scheme shell makes cross-origin work, and §1.1 means we never need to), and
`webviewTag` stays at its default `false`.

### 5.2 No preload script — the decision this spec is actually about

> **Ruling: the shell registers no preload script and exposes no `contextBridge` API. The renderer
> gets nothing from the main process.**

It needs nothing. It is a web page on its server's own origin; everything it wants — sessions,
events, approvals, the model roster, the workspace root — comes from the daemon over the daemon's
socket, which is the entire premise of gui.md §4.1's "the client projects."

The corpus is the argument, because in every case the preload grew for the same reason and the
reason does not apply to us:

| Harness | Preload surface | Why it exists |
|---|---|---|
| opencode | 138 lines, ~40 methods (`src/preload/index.ts`) | The renderer is on `oc://renderer`, so the server URL, the credential, the updater state, deep links and the CLI installer all have to cross the bridge |
| hermes | 531 lines (`electron/preload.ts`) | The shell owns the transport, the terminal, git operations, OAuth and the token store |
| grok-bot | 362 lines plus 1,610 lines of preload runtime (`source/electron-preload/`) | Multiple window classes (main, webview, VNC, dev-controls), each with its own bridge |

Every one of those bridges is API surface that is reachable from a page and is not covered by the
protocol's own capability model (server-crate.md §6.4.6) — a second, unversioned, untested wire
beside the versioned one. Having none is not austerity; it is the same argument gui.md §7.5 makes
against an `fs/*` API: *"it doubles the attack surface the moment a listener exists."*

**The named trigger for reversing this.** The first capability the page genuinely cannot obtain
from the daemon — a native file picker for attachments, an OS notification, a system tray badge. And
even then the first question is whether the *daemon* should serve it, because the daemon is where
the TUI and any future client would need it too. A preload added for one client's convenience is a
capability the other clients do not have. When it is added, §6's "no build step" ruling falls with
it (§8.3), so the two are one decision.

**Amendment (ui-mac-native-plan.md decision 4, Task 8, 2026-10-01).** The hidden-but-inset title
bar — macOS's native traffic lights, inset into the page's own light-grey sidebar — does not
reopen this ruling or add a channel. The window's chrome (`titleBarStyle`, `trafficLightPosition`,
`titleBarOverlay`) is a property of the `BrowserWindow` itself, set once at construction
(`window.js`'s `windowChromeOptions` spread, `chrome.js`) — it is not the main process telling the
renderer anything, the same distinction §5.6's table already draws for every other boundary the
shell "inherits but does not touch." The page reserves the traffic-light gap with the Window
Controls Overlay CSS environment variables (`env(titlebar-area-x, 0px)` and the sibling
`-y`/`-width`/`-height` vars) and marks its own drag regions with the `app-region: drag` CSS
property — both ordinary web standards, both inert with a zero fallback in a plain browser tab,
both identical for an installed PWA using the same overlay. The page neither knows nor asks which
host it is in (§1.3 item 3): it applies the same CSS unconditionally, and a host with no overlay
(or none at all) simply resolves the env vars to their fallback. The one thing that WOULD be host
detection — calling the JS API `navigator.windowControlsOverlay` to ask whether an overlay host
granted one — is refused outright, not merely discouraged: `scripts/check_boundaries.py`'s web
half forbids the identifier anywhere under `web/src/`.

**Amendment (in-window project switcher, 2026-10-04).** The sidebar gets a project button, and the
list it opens has to be native. A folder picker and the list of other projects exist only in the
shell. The daemon serves one project, so it cannot list the others (§2.5). This does not reverse
the ruling above. No preload, no `contextBridge`, no IPC and no `executeJavaScript` were added.
The page may now learn ONE fact and make ONE request:

- **The fact.** The shell loads the daemon's URL with `&project-menu=1` added to its fragment
  (`project.js`'s `withProjectMenuFlag`, applied only to a URL that matches `gui.js`'s accept
  pattern exactly). The flag means "a project menu can be requested here." The page accepts exactly
  `#k=<64 hex>` and `#k=<64 hex>&project-menu=1`, and strips the fragment on first read, as before.
  It is told once, at load. It is never told anything after that.
- **The request.** With the flag, and when the human clicks the project button, the page calls
  `window.open("hephaestus-app:project-menu?x=<X>&y=<Y>", "_blank")`. X and Y are whole CSS pixels:
  the button's bottom-left corner, from the viewport's top-left. Nothing else is ever sent.
- **The answer.** `wire`'s `setWindowOpenHandler` recognises that URL (`parseProjectMenuRequest`)
  before its `http`/`https` rule and still returns `deny`. The shell pops up its OWN native menu at
  that point: the recent projects with the current one checked, a separator, and "Open Folder…".
  The rows come from the shell's own recents list. Choosing a project runs the shell's own switch.
  "Open Folder…" runs the shell's own folder picker. The page is told nothing back.

What the page can and cannot do with that:

- **No value crosses into the page, and no path leaves it.** The request is two integers. The shell
  accepts only plain decimal integers from 0 to 100000 and otherwise opens the menu at the mouse
  cursor. The page never names a project and never learns one.
- **The page cannot open a project by itself.** It can only ask for the menu, and the human picks
  from it. The shell ignores the request unless the window has focus, no other project menu is
  open and no switch is already starting.
- **A missed intercept is a logged drop, never a navigation.** `hephaestus-app:` is not `http:` or
  `https:`. A request the handler failed to recognise could only reach `logDropped`, never
  `openExternal`, and `will-navigate` classifies it `drop` as well. The scheme is not registered with
  Chromium or the OS (no `registerSchemesAsPrivileged`, no protocol handler). It is a string that
  means something only to this one handler.

The trigger named above is a capability the page genuinely cannot obtain from the daemon, and a
native folder picker is one. The answer here is still not a bridge, because nothing has to come
back to the page. The page asks, the shell shows its own menu, and the result is a different window.
A request-only channel needs `window.open`, which every page already has. If a later feature needs an
answer returned to the page, this amendment does not cover it. That is the bridge, and it needs an
amendment of its own.

### 5.3 Navigation policy

> **Ruling: the only origin the window may navigate to is the daemon's own. Everything else is
> prevented and handed to the OS, and every `window.open` is denied.**

```
setWindowOpenHandler(({ url })  → openExternal(url) if http/https; always { action: "deny" }
on("will-navigate", (e, url))   → if origin ≠ the daemon's: e.preventDefault(); openExternal(url)
```

opencode's `wireNavigationPolicy` is the same two handlers with the same split
(`src/main/windows.ts:257-268`), including the comment explaining why `will-navigate` must let the
app's own URL through: `window.location.reload()` is a navigation.

(2026-10-04: one `window.open` target is recognised before the `http`/`https` rule and answered with
the shell's own native project menu, `hephaestus-app:project-menu` — see §5.2's amendment. It is
still denied as a window, and it is never handed to the OS.)

`openExternal` is guarded by scheme: `http:` and `https:` only, everything else dropped with a log
line. Without the guard, a link the page renders could hand `file:`, `smb:` or a
`some-registered-app:` URL straight to the OS's handler — opencode routes every external URL through
a `resolveExternalURL` allowlist (`src/main/external-url.ts`) for exactly this. The page's content
is model output; it is untrusted by construction, which is the same premise gui.md §4.6's sanitizer
starts from.

### 5.4 Permissions: deny everything

> **Ruling: `setPermissionRequestHandler` denies every permission, and
> `setPermissionCheckHandler` returns `false` for every one. v1 needs none.**

Notifications, clipboard-read, media, geolocation, MIDI, USB — none is in the web client's v1
surface, and a permission granted "in advance" is a permission granted to a page rendering model
output. opencode allows exactly two, `clipboard-sanitized-write` and `notifications`
(`src/main/windows.ts:24-26`, `:481-484`), because its client uses them; ours does not. When the
client wants one, it arrives as a named row here with the feature that needs it.

Clipboard *write* from the page does not go through this handler in the normal copy path
(`document.execCommand`/user-gesture `navigator.clipboard.writeText`), so denying the permission
does not break copying a tool result.

### 5.5 DevTools

> **Ruling: DevTools open only when `HEPH_ELECTRON_DEVTOOLS=1` is set in the shell's environment.
> The menu item and the accelerator follow the same gate.**

grok-bot's `devtools-gate.ts` is the precedent, gated there on `!app.isPackaged`
(`source/electron-main/main.ts:265-273`). Ours is gated on an env var instead of on packaging,
because §6 means nothing is packaged, so `isPackaged` would be permanently false and the gate
permanently open — and DevTools is where §3.2's fragment exposure is largest.

The shell reads one more environment variable, and it has nothing to do with DevTools (2026-10-04):
`HEPH_ELECTRON_USER_DATA=<absolute dir>` makes Electron's `userData` — where mac-app.md §5.4's
`recent-projects.json` lives — that directory. It exists so the e2e specs (§9.2) and dev runs do not
write their temp project folders into the real recents list; unset, empty or relative, it does nothing.

### 5.6 What the shell inherits, and does not touch

The table exists so a reviewer can check the claim "the shell weakens nothing" in one place.

| Boundary | Owner | What the shell does |
|---|---|---|
| Bind address `127.0.0.1`/`::1` only | gateway §5.4 point 1 | nothing — it never chooses a bind |
| The `Host` fence (DNS rebinding) | gateway §5.4 point 2 | nothing — it sets no `Host` |
| `Sec-Fetch-Site` ≠ `cross-site` | gateway §5.4 point 3 | nothing — §3.3 predicts what Chromium sends |
| `Origin` equals the accepted host | gateway §5.4 point 4 | nothing — and it never passes `--dev-origin` |
| The secret, checked once pre-`101`, constant-time | gateway §5.2, §5.3 | nothing — the page carries it |
| Unauthenticated static assets | gateway §5.3 | nothing — which is why §4.5's failure page can be a `data:` URL and the "run `hephaestus gui`" screen can render at all |
| The secret has no persistence surface | web-client §2.3 | nothing — §3.1, plus a non-persistent session partition (§5.7) |
| `log/export` is off the wire | gateway §9 | nothing |

### 5.7 A non-persistent session

> **Ruling: the window uses a non-persistent session partition, so the shell writes no cookies, no
> local storage, no IndexedDB and no HTTP cache to disk.**

The client stores nothing (web-client.md §2.3), so a persistent partition would only accumulate a
cache of a bundle that is re-fetched from loopback in microseconds and whose `index.html` is
`no-cache` anyway (gateway-crate.md §7.4). Costing nothing and storing nothing is the better default
for an app whose credential rule is "no persistence surface at all."

---

## 6. Packaging and distribution scope for v1

> **Ruling: v1 is a dev-run shell. `npm --prefix electron start` runs `electron .` from a project
> directory in a source checkout. There is no `electron-builder`, no `.app`, no installer, no code
> signing, no notarization, no icon set, and no auto-update.**

Three reasons, in descending order of how load-bearing they are:

1. **§2.5.** A packaged app has no project. Packaging without first designing a project picker
   produces an app that opens on `/`. The picker is a product surface, not a shell one.
2. **gui.md §6.3 already set the bar and this v1 does not meet it.** *"Both are Developer ID +
   notarized + hardened runtime; that is the bar for §2.2's shell, not for v1."* An unsigned
   `.app` distributed to anyone is worse than no `.app`: on current macOS it is a Gatekeeper
   dialog the user has to defeat, which teaches exactly the wrong habit for a tool that runs
   arbitrary commands on their machine.
3. **There is no distribution channel and one user** (design.md 1.3). Signing requires an identity;
   updating requires a feed; both require somewhere to publish.

**Auto-update is out, and here is the bill so the deferral is priced rather than waved** — the same
treatment gateway-crate.md §5.7 gives Ed25519 pairing:

| Harness | What "auto-update" actually is |
|---|---|
| **grok-bot** | `source/electron-main/update/` — 14 modules: a Squirrel feed server, a feed and release-metadata pair, an apply marker, an idle-relaunch gate plus its signals, a safe-relaunch gate, a download path, a version comparator, update telemetry, and a Win32 installer shim, wired through `update-wiring.ts` into `powerMonitor` idle state and a platform signature verifier (`production-adapters.ts:50`) |
| **opencode** | `electron-updater` + `electron-builder` + `electron-store` + `electron-log` as four runtime dependencies, plus `updater.ts`, `updater-controller.ts` and `updater-subscriptions.ts`, a persisted "ready" record, a quit-ordering workaround (`updater.ts:35-46`: `quitAndInstall` closes windows before `before-quit`, so the quit has to be flagged first or window ids are lost), and translated dialogs |
| **hermes** | `updater-process.ts` (434 lines), `update-gate.ts`, `update-marker.ts`, `update-remote.ts`, `update-count.ts` — **and `renderer-bundle.ts`**, which exists only to detect a *torn* update in which `app.asar` and `app.asar.unpacked` hold different generations of `index.html` and its chunks, leaving an app that *"looks permanently broken (every relaunch reloads the same torn copy)"* |

hermes's last row is the one to keep in view: an auto-updater's characteristic failure is not
"failed to update", it is a half-updated application that cannot repair itself. That failure mode is
only reachable by an app that ships its own renderer bundle — which §1.1 already ruled we do not.
Adopting an updater would be adopting a failure class we designed our way out of one section
earlier.

What updating *is*, in v1: `git pull`, `cargo build`, `npm --prefix web run build`. The daemon and
the bundle are one artifact by gui.md §2.4, so there is exactly one thing to rebuild, and the shell
is not part of it.

---

## 7. What is deliberately not in v1

gui.md §4.3 makes the web client keep a written `NOT_PORTED` table enforced by a test. The shell's
analogue does not need a test, and the reason is mechanical rather than a matter of trust: **every
item below would require a new npm dependency or one of §8's forbidden identifiers**, and
`ELECTRON_EXTERNAL`'s `dependencies` set is empty. You cannot add `electron-updater`,
`electron-store` or a tray library without editing the map in the same commit, which is
`check_boundaries.py`'s whole discipline. The list is therefore a record of reasons, not a second
enforcement mechanism.

| Not in v1 | Reason |
|---|---|
| **Deep links** (`hephaestus://…`) | Requires a packaged app to register a scheme with the OS at all, plus §4.3's single-instance lock, plus a URL-to-project mapping that §2.5 says we do not have. codex's `codex://threads/new?…` is the shape when it arrives *(gui.md §2.1, forensics)*; hermes's three delivery paths — macOS `open-url`, Windows/Linux `second-instance` argv, and cold-start argv (`main.ts:17188-17190`) — are the cost |
| **Tray / menu-bar item** | A tray icon's job is to reach an app with no window; §4.2 rules the app quits with its window, so there would be nothing to reach |
| **Custom native menus** | The **default** menu stays, deliberately: it carries Cmd-Q, Cmd-W, Cmd-R, copy/paste and zoom, and a shell that silently loses them is a regression against the browser tab it is replacing. What is out is a *hephaestus-specific* menu — session commands, model switching, preferences — because every one of those is a thing the page already does or should do, and a menu item is a second, keyboard-only path to it that the browser build would not have (§1.3 item 3) |
| **Multi-window session management, window-state persistence, per-window stores** | §4.1. All of it is downstream of a project picker |
| **Native notifications, dock badge, progress bar** | §5.4 denies the permission; the honest v1 answer to "the turn finished while I was away" is the window's own state, and gui.md §3.6 means there is at most one turn |
| **OS keychain / `safeStorage`** | §3.1 — there is nothing to persist |
| **A bundled `hephaestus` binary in app resources** | §2.1's last row; downstream of §6 |
| **Auto-update** | §6, priced |
| **Windows support** | v1 is Unix-only (CLAUDE.md), and `hephaestus gui` itself is (`OPENER` is `open`/`xdg-open` only). The dev-run shell works on macOS and Linux because Electron does; nothing here is written *toward* Windows |
| **Spell-check, context menus, find-in-page, zoom persistence** | Chromium defaults where they exist; none is worth main-process code in a shell whose thesis is that it has almost none |
| **A terminal / PTY** | Already gui.md §7.5, and unchanged by having a shell — a shell is exactly the place this temptation appears, since `node-pty` is one `npm install` away (opencode carries seven `@lydell/node-pty-*` optional dependencies). The tool returns text, not a stream |

**Amended 2026-09-03.** The "Custom native menus" row above is reopened, scoped, by
[`mac-app.md`](mac-app.md) §3 for the packaged `.app` specifically — a menu exists, wired via
`sendInputEvent` rather than a preload, adding no new capability to the page. The reading of this
table's own conditional framing that licenses reopening a row is recorded as Assumption 8 in
[`mac-app-assumptions.md`](../plans/mac-app-assumptions.md). This table itself is not rewritten;
`mac-app.md` is where the ruling now lives.

**Amended 2026-09-04 (mac-app-plan.md Task 9), the same reading, two more rows.** The "Native
notifications, dock badge, progress bar" row above is reopened, scoped, by [`mac-app.md`](mac-app.md)
§4 — a read-only Dock badge and notification poll exist (`badge.js`'s `applyBadgeState`, reading
`data-*` attributes the page already renders for its own Playwright suite), never a progress bar
(nothing in the client exposes fractional progress today, so that half of the row stands as
written). The "A bundled `hephaestus` binary in app resources" row above has arrived at its own
named trigger firing — `resolveBinary`'s third rung (`mac-app.md` §5.1, landed
`mac-app-plan.md` Task 5) resolves `Contents/Resources/bin/hephaestus` when packaged, falling
through to `$PATH` when it is absent, and the bundled binary is byte-identical to the standalone
release build. Neither row is rewritten here, matching the menu row's own precedent above —
`mac-app.md` is where both rulings now live.

---

## 8. Where the code lives, and the boundary discipline

### 8.1 The directory

> **Ruling: `electron/` sits beside `crates/` and `web/` at the workspace root. It is not a crate,
> not a Cargo workspace member, and not a subdirectory of `web/`.**

| Option | Verdict |
|---|---|
| **`electron/` beside `crates/` and `web/`** | **Chosen.** It is a third peer with a third toolchain, and the root already states that shape for two of them (web-client.md §2.1). Three commands, three artifacts, one repository |
| Inside `web/` (e.g. `web/electron/`) | **Rejected**, and this is the important one: it would put `electron` into `web/package.json`, the manifest `WEB_EXTERNAL` polices — so the browser bundle's own dependency list would name a Node runtime, and a `require("node:fs")` reaching a renderer becomes a typo rather than a boundary violation. It also makes `npm --prefix web run check` responsible for two targets with incompatible lib sets (`DOM` vs `node`) |
| Inside `crates/gateway/` | **Rejected** for web-client.md §2.1's own reason: it is not gateway source, and `cargo test --workspace` must never see a JavaScript toolchain |
| A separate repository | **Rejected.** gui.md §2.4's one-version argument, and the shell has to be able to run the binary this checkout builds (§2.3) |

### 8.2 The third half of `check_boundaries.py`

web-client.md §2.4 ruled that the one command CLAUDE.md names must police both languages, and gave
the script a second half over `web/`. The shell is a third linkage unit with a third dependency
list; leaving it unpoliced is the same failure by omission that section named.

> **Ruling: `scripts/check_boundaries.py` gains a third half reading `electron/package.json` and
> `electron/src/`. Two maps and one rule, edited deliberately in the same commit as any change
> that needs them, exactly like `ALLOWED`, `EXTERNAL`, `WEB_EXTERNAL` and `WEB_LAYERS`.**

**`ELECTRON_EXTERNAL`** — the direct analogue of `WEB_EXTERNAL`, split the same way:

```
"dependencies":    set()                                    # empty, and that is the point
"devDependencies": {"electron", "@playwright/test", "typescript", "@types/node"}
```

The empty `dependencies` set is the enforcement §7 leans on. A main process with **no runtime
dependencies** cannot acquire an updater, a store, a logger, a tray helper or a PTY without someone
editing this map and writing the justification comment the map's own convention requires — the
same convention the Rust `EXTERNAL` map's `tungstenite` entry demonstrates at length. Electron's
own TypeScript definitions ship inside the `electron` package, so there is no `@types/electron`
row.

**`ELECTRON_FORBIDDEN`** — a forbidden-identifier scan over `electron/src/`, the direct analogue of
`WEB_LAYERS`' `new WebSocket`/`fetch(`/`setTimeout` rules. Seven strings, each one the negation of a
ruling above, so that a decision cannot be reversed by editing one line of JavaScript:

| Forbidden | Negates |
|---|---|
| `nodeIntegration: true` | §5.1 |
| `contextIsolation: false` | §5.1 |
| `sandbox: false` | §5.1 |
| `webSecurity: false` | §5.1 |
| `webviewTag` | §5.1 |
| `registerSchemesAsPrivileged` | §1.1 — the custom-scheme route, in one call |
| `Access-Control-Allow-Origin` | §3.3, §5.6 — the shell must never rewrite a header to satisfy the fence |

Plus one import rule, enforced the same way `WEB_LAYERS` walks `import` statements:
**`electron/src/` may not import from `web/`**, in any form. §1.3 item 2.

**Why identifiers and not a layer map.** `WEB_LAYERS` exists because `web/src/` is five directories
with a real dependency ordering. `electron/src/` is a handful of files with no interesting graph; a
layer map over them would be decoration, which is the objection tui-crate.md §2 raised against
conditional boundaries. Recorded as declined, with the trigger: the moment `electron/src/` grows a
second directory that another one imports from, it earns a map.

### 8.3 Toolchain: no build step

> **Ruling: `electron/src/` is plain ESM JavaScript with `// @ts-check` and JSDoc types. There is
> no bundler, no transpile, and no build output. `electron .` runs the source. The type gate is
> `tsc --noEmit` with `allowJs`/`checkJs` and the same `strict` family `web/` uses.**

The shell has no renderer code to compile (§1.3), and a ~200-line main process does not earn a
bundler. Every peer that added one added a build-output-skew failure mode with it: hermes bundles
its main process with a hand-written esbuild script and carries a comment about why a bare
`@hermes/shared` specifier *"would typecheck and then fail to bundle"* (`hardening.ts:6-8`);
opencode runs `electron-vite` behind `predev`/`prebuild` scripts. Neither problem exists if there is
nothing to build.

The type gate is not optional — house rule, and it is what makes JSDoc-typed JavaScript a
defensible choice rather than a shortcut. `npm --prefix electron run check` = `tsc --noEmit`.

This ruling is coupled to §5.2 and falls with it: a preload script must share types with the
renderer's `window` augmentation, which is where a build step and a shared `tsconfig` start being
worth their cost. **No preload, no build step** is one decision wearing two hats.

---

## 9. Testing

### 9.1 What is already proven, and must not be re-proven

`web/tests/e2e/` runs ten spec files against a real daemon through a real Chromium — chat,
streaming, approvals, steering, reconnect, sessions, blobs, coverage. Running them again through
Electron would test Chromium twice and the shell zero times, at the cost of a second full suite's
runtime.

> **Ruling: the shell adds exactly one end-to-end test, and it asserts the shell's own three
> rulings — the origin, the liveness of the page, and the absence of a bridge.**

### 9.2 Layer 2 — one test, the whole seam

`electron/tests/shell.spec.ts`, Playwright's `_electron` launcher, against **the real
`hephaestus` binary** in a temp project directory with its own `HEPH_STATE_DIR` and its own
`HEPH_ELECTRON_USER_DATA` (§5.5):

1. **The seam.** Launch the shell with `cwd` = a fresh temp directory and `$HEPHAESTUS_BIN` = the
   built binary. Assert the window's URL origin is `http://127.0.0.1:<port>` and that `<port>`
   matches the `endpoint` in the registry record the daemon published for that cwd — which proves
   the shell went through `hephaestus gui` and through the registry, not around them.
2. **First light, through the shell.** `data-conn` reads `live` (`web/src/constants.ts`'s
   `DATA_ATTRIBUTES.connection`) and the renderer logged no console error. This is §0's measurement
   (2) and it is also §3.3's check: a fence refusal would show up here as a blocked connection
   state, with the reason, rather than as a mystery.
3. **The renderer is not privileged.** Evaluated in the page: `typeof window.require`,
   `typeof window.process`, `typeof window.module` are all `"undefined"`, and there is no
   `contextBridge`-exposed global — §5.1 and §5.2, asserted from the side that matters.
4. **Teardown is real.** The daemon started by `hephaestus gui` is *not* the shell's child (§2.2),
   so teardown reads its `pid` out of the registry record, signals it, and removes the temp state
   directory and database — the same signal-then-kill and ignore-cleanup-failures discipline
   `web/tests/harness.ts` already uses, ported rather than shared (§9.4). A leaked daemon fails the
   test, mirroring `first-light.spec.ts`'s own teardown proof.

The test uses the real `hephaestus gui` rather than `crates/gateway/examples/scripted_daemon.rs`
**because the spawn seam is the only thing the shell owns.** `scripted_daemon` is the right daemon
for testing a *client*; the wrong one for testing a shell whose entire contribution is
`spawn → read a line → loadURL`.

### 9.3 Layer 1 — the two pure functions

Inline-equivalent unit tests under `electron/tests/`, run by `node --test` (built into Node, zero
dependencies — the empty `dependencies` set in §8.2 is a rule the test tooling should also respect
where it costs nothing):

- **`parseGuiOutput(line)`** — §2.2's table, all four rows, including a line that is a valid URL
  but carries `?k=` instead of `#k=` (the regression §2.2 says the 64-hex check exists to catch).
- **`classifyNavigation(url, daemonOrigin)`** — §5.3: same origin → allow; a different loopback
  port → external; `https://example.com` → external; `file:///etc/passwd` → dropped, not opened.

### 9.4 Why the web harness is not reused

`web/tests/harness.ts` is 300+ lines and would be a tempting import. It is forbidden by §8.2's
import rule and by §1.3 item 2, and the ban is load-bearing rather than tidy: that harness spawns
`scripted_daemon` with a machine-readable stdout line that web-client.md §2.3 item 7 explicitly
scoped to the example binary. A shell test built on it would be testing a code path no user has.
§9.2's teardown is the only overlapping logic, it is ~30 lines, and duplicating it is cheaper than
a dependency between two test suites with different subjects.

---

## 10. What this change does not touch

Stated so the diff is reviewable against a claim, per §0's measurement (1):

- **`crates/`** — nothing. No new flag, no new verb, no new field, no new capability, no change to
  the fence, the registry, the secret, the asset server, or `hephaestus gui`'s behaviour.
- **`web/`** — nothing. No Electron branch (§1.3 item 3), no new dependency, no change to
  `secret.ts`, no change to the Playwright suite.
- **The protocol** — nothing. `PROTOCOL_VERSION` is unchanged; no method, notification, event body
  or content variant is added. This is the first gui.md §8 item since item 1 for which that is true.
- **`Cargo.toml`, `Cargo.lock`, `web/package.json`, `web/package-lock.json`** — unchanged.

What it does touch: `electron/` (new), `scripts/check_boundaries.py` (a third half),
`CLAUDE.md` (the commands block and the experiments paragraph), and the docs.

---

## 11. Objections

Answered in the house style: the objection first, in its strongest form.

**S1 — "A window around a localhost URL is not a desktop app. Why ship an Electron dependency for
what a browser tab already does?"**
It is the honest description, and gui.md §2.1 already accepted it: *"Desktop is usually a shell."*
What the shell buys over a tab is small and real — a dock icon, an app that lives in Cmd-Tab rather
than among thirty browser tabs, a window that does not lose the session to a tab discard, and a
launch that is one command rather than "run `hephaestus gui`, then find the tab it opened." What it
does not buy is anything the page can do differently, which is the point of §1.3. If, after using
it, the answer is "the tab was fine," that is a real result for gui.md §2.2 and should be written
down rather than argued away.

**S2 — "§5.2's no-preload ruling will not survive the first feature request. Specifying a shell
with no bridge is specifying a shell that is about to be rewritten."**
Possibly, and §5.2 names the trigger rather than pretending otherwise. But the ordering matters:
starting with no bridge means the first bridge method has to be *argued for*, against the
alternative of the daemon serving it — and the daemon serving it is usually right, because the TUI
needs the same thing. Starting with a bridge means the fortieth method arrives without anyone
noticing the thirty-ninth. opencode's forty are individually reasonable.

**S3 — "The reload behaviour (§4.4) is a bug being specified as a decision."**
It is a cost being specified as a decision, and the alternative is written out so the trade is
visible: hold a bearer credential in the main process for the app's lifetime to save one relaunch.
It is also not new — a browser tab has the identical behaviour, ruled in gateway-crate.md §5.6 —
so the shell is not making anything worse, and Q3 exists because "not worse" is not the same as
"good."

**S4 — "Refusing to package it means shipping nothing. gui.md §8 item 10 is supposed to produce a
desktop app."**
gui.md §8 item 10 says "Electron shell around the same build," and this produces one, runnable, for
the one user this repo has (design.md 1.3). Packaging is a separate deliverable with two hard
prerequisites — a project picker (§2.5) and a signing identity (§6) — neither of which is a shell
concern, and shipping an unsigned `.app` to satisfy the word "desktop" would be worse than shipping
the thing that works.

**S5 — "The shell parses a URL out of a child's stdout. That is a fragile interface compared to
JSON, and you are validating it with a regex."**
The fragility is the reason §2.4 pins the contract in `gateway-crate.md` rather than leaving it as
an accident of the implementation, and the regex is what turns a broken contract into a test
failure at the earliest possible point. JSON was considered and rejected in web-client.md §2.3 item
7's own words: a second credential channel on a shipped binary's stdout is a second threat model,
adopted for one consumer's convenience. One line, readable by both a human and a program, is the
smaller interface.

**S6 — "No single-instance lock means a user can open six shells on one project and not notice."**
They can, and the daemon serves all six correctly (§4.3) — gui.md §5.2's connection dimension and
§5.3's approval broadcast exist for exactly this. What they cannot do is get six *daemons*, which
is the failure that would matter, because `hard_link` prevents it. The lock is revisited with deep
links, where it becomes necessary rather than merely tidy.

**S7 — "§9's single test is thin. A shell can break in ways `data-conn="live"` does not catch."**
True, and the response is that the shell has almost no surface to break: three `webPreferences`
flags (pinned by §8.2's forbidden identifiers, not by a test), a navigation policy (unit-tested,
§9.3), a spawn parser (unit-tested), and a `loadURL`. The integration test covers the one thing
neither of those can — that the composition actually reaches a live socket in a real Electron
process. If the shell grows, the suite grows with it; specifying a large suite for a small shell
would be specifying the shell to be large.

---

## 12. Open questions

**Q1 — Does `hephaestus gui` need an `--idle-shutdown` passthrough?**
`run_gui` calls `spawn_daemon(exe, db, config, None, log)` — the `idle_shutdown_raw` parameter is
hard-`None` on the `gui` path, so a daemon started via `gui` always gets the 300 s default and
there is no way to ask for a shorter-lived one. `serve --listen` has the flag; `gui` does not.
This is invisible to a user and mildly annoying to §9.2's test, which must kill by pid instead of
letting a short timeout collect the daemon. It is a `cli`/`gateway` change, not a shell one, so it
is recorded here and **not** taken — adopting it inside this item would falsify §0's measurement
(1) for a test's convenience. Raise it against `gateway-crate.md` §8.2 if a second consumer wants
it.

**Q2 — Should the shell pass `--idle-shutdown off` semantics by another route, so a window that is
open keeps its daemon alive indefinitely?**
It does not need to: an open window holds an admitted connection, and §6.6's predicate requires
*no* admitted connection for 300 s. The question is whether a **backgrounded, disconnected** window
— one whose socket dropped and whose reconnect supervisor is in its 16 s ladder — can straddle the
boundary and watch its daemon exit under it. The client would then reconnect to nothing and show
its disconnected state honestly, and the next reload starts a fresh daemon. Probably fine; nobody
has measured it, and gui.md §5.6's backpressure gap is adjacent.

**Q3 — The reload problem (§4.4).**
Two candidate fixes, in the order they should be considered: (a) the shell re-navigates to a
remembered URL on `will-navigate` to the bare origin — cheap, but holds the credential in the main
process for the app's life; (b) the page keeps the fragment in memory and re-appends it before a
reload — cheaper still, but it puts an Electron-shaped concern into `web/src/` and would falsify
§0's F2. Do neither until the annoyance is measured in real use, per gui.md Q4's own standard.

**Q4 — Does the shell earn a `hephaestus gui --shell`-style verb?**
Today the shell is launched as `electron .` from `electron/`, or via `npm --prefix electron start`.
A `hephaestus gui --shell` that found the shell and launched it would be one command instead of
two, and would put the cwd derivation entirely in Rust — but it makes `cli` know where an Electron
checkout lives, which is a dependency pointing the wrong way for an unpackaged shell. Revisit when
§6's scope changes.

**Q5 — What is the shell's answer when the daemon's `protocol_version` does not match the bundle
it serves?**
It cannot arise as stated — the daemon serves the bundle, so they are one artifact (gui.md §2.4) —
but it *can* arise across a rebuild: a window opened against yesterday's daemon whose registry
record `discover_or_start` still finds `Live`, serving yesterday's bundle from its embedded table,
while today's binary sits on disk. The web client already has the machinery (web-client.md §4.2's
build-stamp banner compares `server_version` across reconnects) and the TUI refuses before
connecting on a version mismatch (gateway-crate.md §8.3). Whether the *shell* should notice — it
has the record in hand at §9.2's assertion point — is unruled. Leaning: no, because noticing would
mean the shell reading the record, which §2.1 forbids.

**Q6 — Linux: does `electron .` behave under Wayland well enough to be the documented path?**
Untested; the maintainer's primary host is macOS. The shell adds no Wayland-specific code and no
`--ozone-platform` switch, deliberately — hermes carries a `hud-hyprland.ts` and a
`hyprland.ts`, which is what happens when a shell starts caring. If a Linux user hits it, the fix
is a documented flag, not shell code.
