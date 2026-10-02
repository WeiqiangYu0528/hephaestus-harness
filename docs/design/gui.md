# GUI — Design Decisions

A web client, a local daemon to serve it, and an Electron shell later. Decided 2026-08-23 in a
six-round design session; this file is the decision record, not the spec. Per-subsystem specs
(`gateway-crate.md`, `web-client.md`, the protocol amendments) are written against it.

Provenance names the harness each idea was taken from — or argued against. Two evidence bases:

- **`reports/`** — the ten harness deep-research reports one directory above this repo, plus the
  repos themselves. Cited by file and section.
- **Forensics, 2026-08-23** — read-only inspection of the shipped agent apps installed on the
  maintainer's machine: `Claude.app` 1.34493.1, `ChatGPT.app` 26.814.41407 (bundle id
  `com.openai.codex`), `Cursor.app` 2.6.22, `Antigravity.app` 2.8.1, `Cockpit Tools.app` 1.3.20,
  `Ghostty.app` 1.3.1. Cited as *(forensics)*.

Status: agreed, pre-implementation.

---

## 0. Why this is an experiment, and what would falsify it

design.md 1.7 makes every capability beyond the v1 cut-line an experiment with a written
hypothesis. The TUI's hypothesis was "a ratatui client over the *unchanged* protocol can replace
the REPL — zero changes to `protocol` and `server`," and it was confirmed. The GUI cannot borrow
that hypothesis, because the GUI **will** change the protocol: it needs images, diffs, a second
transport, and multiple attached clients.

So the hypothesis inverts. It is not "no changes needed"; it is **"the changes are the ones we
named in advance."**

> **Hypothesis.** A web client over a local daemon can become the primary human surface of this
> harness while the event-sourced core stays the single source of truth — and the protocol
> additions it requires are exactly those enumerated in §7, no more. The client rebuilds the
> chat view from raw events, exactly as the TUI does, so the projection thesis holds across two
> languages and two rendering models.
>
> **Measurement.** (1) The enumerated-additions list in §7 is the pre-registered prediction; any
> method, event body, or content variant added beyond it is a recorded gap written up the way
> tui-crate.md §12 records Q5 and Q6. (2) A Playwright end-to-end suite against a real daemon —
> real listener, real database — passing the same flows the TUI's layer-2 suite covers. (3) The
> `NOT_PORTED` table (§4.3) stays a deliberate list, not a drift log.
>
> **Known before starting.** The server runs one turn at a time across all sessions (§3.6); the
> closed surface gains a content variant for the first time (§7.2); and `server`'s §10 Q1 ruling
> ("one client per process") is reopened deliberately, not sidestepped (§5.1).

---

## 1. Identity

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 1.1 | What the GUI is for | **The primary human surface.** Not a review-only tool, not a research instrument | The maintainer's answer, unadorned: people use GUIs more than TUIs. Every studied product agrees in practice — deepseek-harness ships a browser UI as its *only* interface, no TUI at all (`deepseek-harness/apps/web`, reports/deepseek-harness.md §7) |
| 1.2 | What it is not | Not a second agent loop, not a privileged client | Every GUI in the corpus is a client of a versioned protocol the TUI also speaks. codex converted its ratatui TUI into an app-server client so late that the leftovers live in a module named `legacy_core` (`codex/codex-rs/tui/Cargo.toml` no longer depends on `codex-core`). This repo already starts where they finished: `check_boundaries.py` pins `"tui": {"protocol", "events"}` |
| 1.3 | Relationship to the other clients | Three clients, three jobs: REPL = conformance tool, TUI = terminal product, GUI = primary surface | cli-crate.md §4.1 already ruled the REPL's job. hermes runs both experiments at once — its dashboard embeds the real Ink TUI over a PTY and forbids a second React transcript (`hermes-agent/AGENTS.md:527`), while its Electron app deliberately breaks that rule and owns its own transcript. We take the Electron half: a PTY-embedded TUI structurally forbids diffs, images and multi-session views, which are the whole point |
| 1.4 | v1 cut-line | **Thin slice, end to end**: one session — chat, token streaming, tool cards, approvals, interrupt/steer, session sidebar. **Not diffs** | jcode's iOS v1 scope doc (`jcode/docs/IOS_APP.md:87-104`) is the same shape and explicitly defers push, voice, images, dashboards. A thin slice proves the WebSocket → daemon → codegen chain before scope grows. *Amended 2026-08-23, same day: the first draft listed diffs here while §7.3 recorded that no git integration exists anywhere in the repo. Both could not hold. The web-client architect raised it; diffs move wholly to §8 item 8, behind their own spec* |

---

## 2. Surfaces and delivery

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 2.1 | Order | **Web app first; Electron shell later, loading the identical build** | opencode's desktop is 7.6k lines of TypeScript wrapping a 139k-line web app; codex's `codex app` is an installer plus a `codex://threads/new?…` deep-link handler *(forensics: `cli/src/desktop_app/mac.rs`)*. Desktop is usually a shell, so build the thing it wraps first |
| 2.2 | Desktop shell | **Electron** | Every team ships it: Claude.app on Electron 42.9.2, Cursor 39.8.1, Antigravity 41.0.2 *(forensics)*; opencode 42, t3code 41, hermes in the corpus. **Zero Tauri across all ten harnesses.** Tauri does ship this exact shape — Cockpit Tools is Tauri v2 + a Go sidecar at 99 MB versus Claude.app's 801 MB *(forensics)* — and for a Rust author it would collapse the native layer into `#[tauri::command]`. Argued and rejected: the shell is written in the same language as the web app under Electron, and the OS-webview risk is real — the `openhuman` app in the maintainer's workspace pins every tauri crate to a `feat/cef` branch to escape WKWebView. Size is the accepted cost |
| 2.3 | Mobile | Not now. Unblocked by §3.1, not promised | jcode's iOS client is 3,685 lines of Swift *because* the daemon owns everything. The cost is low **later**, and zero **now** |
| 2.4 | Where the bundle lives | Same repo, `web/` beside `crates/`; built and **embedded in the `gateway` binary**, served from the same listener as the API | One origin, no CORS, one version, one artifact. openclaw serves `dist/control-ui/` from the gateway, deepseek's `frontend-static` plugin claims the webserver's fallback seat, opencode embeds `opencode-web-ui.gen.ts`. Claude.app ships the whole claude.ai SPA locally — 138 MB, 2350 JS files — over a custom `app://` scheme with **no localhost HTTP server** *(forensics)*; ChatGPT.app ships 4 HTML files and loads `chatgpt.com/codex` remotely. We take Claude's end: offline-capable, versioned with the binary |
| 2.5 | Framework | **React 19 + Vite + Tailwind + TypeScript** | Every project in the maintainer's workspace already uses it. t3code (React 19), hermes (React 19), deepseek (React 18) agree; opencode's SolidJS is the notable dissent, and it buys them one component library shared between browser and TUI via OpenTUI — a benefit we cannot use, because our TUI is Rust |

---

## 3. Topology

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 3.1 | Reach | **Local daemon now, remote later.** Design the wire so remote is a listener change, not a redesign | codex proves the shape with one flag: `--listen stdio:// \| unix://[PATH] \| ws://IP:PORT \| off`, which on the maintainer's machine yields local stdio, a shared local daemon at `~/.codex/ipc/ipc.sock`, and remote-over-SSH *(forensics)*. Claude Desktop, having only stdio, built an entire `ClaudeSSHManager` with downloaded per-platform binaries instead *(forensics)*. One flag, or a subsystem |
| 3.2 | Daemon scope | **One daemon per project directory.** A registry maps cwd → endpoint | Keeps `--db`'s current per-project default and keeps `SessionStore`'s single-writer rule trivially true. jcode's `~/.jcode/servers.json` is the model. opencode's machine-wide daemon (project resolved per request via `x-opencode-directory`) is the alternative and was rejected: it makes one process hold N SQLite writers and puts every project behind §3.6's one-turn bottleneck. *Amended 2026-10-02 (state-dir.md): the default stays per project folder but lives at `$HEPH_STATE_DIR/projects/<key>/hephaestus.db`, outside the folder; one daemon per folder and the single-writer reasoning are unchanged.* |
| 3.3 | Transport | **Blocking WebSocket listener, thread per connection**, in a new crate. No async runtime | CLAUDE.md's no-async invariant stands. `serve()` is already generic over `R: BufRead + Send, W: Write + Send` and `handle_emit` is already sink-shaped, so the dispatcher does not change. hermes mounts the *same dispatcher* on a WebSocket (`../hermes-agent/tui_gateway/ws.py`), which is the transferable part. Rejected: a tokio/axum bridge process outside the workspace — it escapes the invariant at the price of a second binary to ship, version and debug. *Provenance corrected 2026-08-23, same day: the first draft quoted hermes's docstring, "Identical to stdio… No framing differences." **That docstring is false against its own code** — stdio writes `json.dumps(obj) + "\n"` (`transport.py:137`), the WebSocket path writes `json.dumps(obj)` with no newline (`ws.py:122`) and additionally coalesces streaming frames. The framing does differ, correctly so, because WebSocket frames are already delimited. Caught by the gateway architect; the decision is unchanged, the citation was not load-bearing for it. `gateway-crate.md` §3 re-grounds the ruling on codex's README plus a mechanical argument* |
| 3.4 | Where the listener lives | **New `gateway` crate** — listener, auth, static assets. Depends on `server` + `protocol` + `events` | Keeps the network edge out of the crate that owns the single SQLite writer. `server` today has zero network dependencies; adding a listener, an auth path and an embedded asset store would give it three jobs. One deliberate row in `check_boundaries.py`, per the map's own discipline |
| 3.5 | How the TUI starts | **Discover-or-start, then attach.** The TUI becomes a daemon client; in-process pipes remain only as the no-daemon fallback | This is the decision that makes multi-client real, and it is the redesign opencode had to perform after shipping private sidecars: v1 forked a private server on an ephemeral port with a `randomUUID()` password; v2 (`packages/desktop/src/main/background-cli.ts`) discovers-or-starts a machine-wide daemon and reads its password via `service get password`. jcode reached the same shape independently (`jcode serve` detaches via `setsid()`, registers, and a bare `jcode` connects or spawns). Without it, a GUI and a terminal TUI open `hephaestus.db` twice — and `SessionStore` is a single non-`Sync` writer |
| 3.6 | Turn concurrency | **One turn at a time, server-wide, in v1** — and the UI says so plainly rather than queueing silently. **Superseded 2026-09-19 by [concurrent-turns.md](concurrent-turns.md), landed 2026-09-21 (concurrent-turns-plan.md Tasks 1-13): one turn per SESSION at a time, up to `[concurrency] max_turns` sessions concurrently. The dispatch thread no longer runs turns — it serves appends for N turn-runner threads and keeps sole ownership of `SessionStore`, `Subscriptions` and `Connections`, so §6.1's single-writer property is unchanged. Parallelism no longer requires two projects and two daemons.** *Appended, never replaced: the v1 ruling was right for v1, and the sentence that actually aged was the one in the rationale cell — "only one turn executes" — not the honesty rule beside it, which survives verbatim and is what the new per-session refusal (`-32010 TurnInFlight`, answered at acceptance and queued visibly by the client) implements.* | *(Re-pointed 2026-08-29, Task 20: the citation named `handle_emit`/`transport.rs:212` from the pre-multi-client single-connection loop, which Amendment A's `transport::dispatch_loop`/`spawn_connection` superseded.)* `transport::dispatch_loop` pops one inbound frame at a time off `Server`'s single inbound channel — across every connection, not per connection — and blocks inside `handle_inbound`'s call to `Server::handle_emit` for that frame's full duration, including a whole turn. Sessions may be resident together (`store.rs:109`), but only one turn executes. "Watch N agents at once" is the #1 stated reason people open a GUI across the corpus, and it is blocked on a `core`/`server` change on the scale of the reader/writer split. Parallelism in v1 comes from §3.2: two projects, two daemons. Honesty over queueing is tui-crate.md §5.7's rule applied again |

> **What per-project keying costs a packaged app** (recorded 2026-08-31, `electron-shell-plan.md`
> Amendment 5). Keying by cwd is free for every client that has one — the TUI, `hephaestus gui`,
> a browser opened by it. It is **not** free for a double-clicked `.app`, whose cwd is `/`: no
> process knows the project, so §7.6's "the process already answers" does not hold and a project
> picker becomes unavoidable. A picker is a product surface (recents, validation, first-run
> onboarding) rather than a shell one, which is why `electron-shell.md` §6 scopes the Electron
> shell's v1 to a dev-run window launched from a project directory and defers packaging behind it.
> Recorded so the deferral reads as a consequence of §3.2 rather than as a scheduling choice.

---

## 4. Clients and their boundaries

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 4.1 | Who projects | **The client projects.** The server streams raw events; the browser rebuilds the chat view, exactly as the TUI does | Keeps the protocol event-shaped and keeps the server out of presentation. The cost is a second implementation of closed-surface semantics in a language with no exhaustiveness checking — paid for by 4.2 |
| 4.2 | Type safety across the language boundary | **Types generated from Rust via `ts-rs`, output committed, with a drift test** | codex generates a TypeScript SDK matching the exact binary version (`codex app-server generate-ts --out DIR`). Committing the output means the web app builds without a Rust toolchain; the drift test means a new event variant fails CI rather than failing silently in a browser. This is the TUI's "no wildcard match arms on `SurfaceEvent`" invariant, ported across the language boundary by the only mechanism available |
| 4.3 | What the GUI deliberately lacks | A written **`NOT_PORTED`** table — every TUI affordance the GUI does not have, with a reason — enforced by a test | jcode keeps exactly this (`jcode/crates/jcode-desktop2/src/keymap.rs:645-663`), with a test that fails if a chord appears in both the ported and not-ported tables. Its honest inventory of day-one losses (`Tab` completion, `⌃T`, `⌃A`, `⌃S`, `⌃G`) is what turns drift into a reviewed decision |
| 4.4 | Session layout | **Sidebar list, one session on screen.** Rows carry live status: working / needs approval / needs input / failed / ready | design.md 4.4's linear ruling stands, and §3.6 makes split panes pointless before concurrent turns exist. claude-code, opencode and t3code all default to this. t3code's five-state, three-colour vocabulary reserves colour for "act now / in motion / broken" (`t3code/apps/web/src/components/Sidebar.logic.ts:454-498`) |
| 4.5 | Approval presentation | **Composer takeover** — the input bar is replaced by the approval until it is answered. Leads with the tool name and its full, untruncated arguments | deepseek, t3code and openclaw landed here independently (`ApprovalPanel` registers as a `conversation.composer` entry; `ComposerPendingApprovalPanel.tsx`; openclaw's `ApprovalPanel` takes the composer entirely). Impossible to miss, impossible to type past. The args-first rule is this repo's own scar: the TUI's first approval modal showed only a policy reason and a call id, and a user correctly reported not knowing what they were approving (server-crate.md §6.4.5a) |
| 4.6 | Sanitize what you render in an approval | Neutralize bidi overrides, zero-width characters, look-alike quotes and padding before display | claude-code shipped two CVE-shaped fixes for exactly this: commands "padded with tabs or invisible Unicode" hiding part of the command from the dialog, and relayed previews not neutralizing bidirectional-override characters "so tool inputs cannot visually alter the approval message" (`claude-code/CHANGELOG.md:207`, `:533`) |
| 4.7 | Testing | **Playwright end-to-end against a real daemon** — real listener, real database — mirroring the TUI's layer-2 suite | tui-crate.md §9's two-layer discipline, carried over. Catches protocol drift, not just render bugs. jcode's `--capture all` visual-state enumeration (`docs/DESKTOP2_VISUAL_CHECKLIST.md`) is the natural second layer and is **deferred**, recorded here so it is a choice |

---

## 5. Multi-client

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 5.1 | Reopening "one client per process" | **Reopened deliberately.** server-crate.md §10 Q1 ruled *one*, and named the revisit trigger: "when the TUI and the REPL want to watch one live session at once." §3.5 makes that trigger arrive | The ruling was correct when written and is superseded by evidence, not by convenience. The amendment belongs in server-crate.md §10 Q1 in the same change |
| 5.2 | Fan-out | Add a **connection dimension** to `Subscriptions`; one `stream/event` per subscribed connection | `subscriptions.rs:12-16` is one `BTreeMap<SessionId, Seq>` with no connection axis today. Every multi-client harness has this; none of them regretted it |
| 5.3 | Approvals with two clients attached | **Broadcast to every subscribed connection, first answer wins, and always emit a `resolved` notification** — including when a turn interrupt or completion clears the request | codex's exact model: `send_request_to_connections(connection_ids, …)` with one `oneshot`, then `serverRequest/resolved {threadId, requestId}` so every other client dismisses its dialog. Discovered independently by openclaw (`approvalReplay` on subscribe) and deepseek (a broadcast `approval/resolved` frame). claude-code's changelog is the cost of not having it: *"Fixed Remote Control sessions not showing a pending permission prompt … to viewers that connected after it appeared"* (`CHANGELOG.md:371`) |
| 5.4 | Pending approvals on attach | A newly-subscribed client receives any still-pending approval | Same evidence. `controls.rs:88-125` holds at most one pending approval — so the *registry* side is cheap. **The delivery side is not**, and this record was wrong to call it so: `StoreSink` holds `&mut store` + `&subs` for the whole turn (`dispatch.rs:798-815`), so a client attaching mid-turn cannot complete its handshake, and there is nothing to deliver the prompt *to*. Making this reachable means promoting `initialize` and `stream/subscribe` to the turn's seams. Found by the protocol architect and specified in `protocol-amendments-gui.md` (its Objection O2); recorded here so the cost is not lost. *Amended 2026-08-23, same day* |
| 5.5 | What we are *not* building | No session locking, no single-owner handoff verb, no presence/facepile | pi enforces exclusive attach (`attached`/`locked`/`session_locked`); claude-code built an explicit `/remote-control` handoff — but only after shipping neither and then both. Broadcast-and-first-answer-wins degrades gracefully and is the least code. Recorded so the absence is a decision |
| 5.6 | Backpressure | **Recorded gap, not solved in v1.** The dispatch→writer channel is an unbounded `mpsc` (`transport.rs:114`) | Deliberate, and sound for a colocated TUI that always reads: server-crate.md §6.4.3 chose it because a bounded channel would recreate the mid-turn deadlock the split was built to escape. It is *not* sound for a backgrounded browser tab. t3code deleted their broadcast bus because "too much data over websockets is the #1 performance regression." Revisit with a measured session; do not bound the channel without re-deriving §6.4.3 |

---

## 6. Security

| # | Decision | Choice | Provenance / rationale |
|---|---|---|---|
| 6.1 | Auth on the local listener | **Random per-boot secret** (written to the registry, read by clients) **plus a Host/Origin fence** restricted to loopback | opencode mints a `randomUUID()` password per boot and locks CORS to its own scheme; deepseek's `/api` fence checks `Host` against loopback or declared `trustedHosts`, refuses `sec-fetch-site: cross-site`, and refuses to bind `0.0.0.0` at all. A loopback socket is reachable by every other process on the machine and, via DNS rebinding, by any web page — so "it's only localhost" is not a boundary. openclaw's Ed25519 device pairing is the right answer the day remote lands, and is explicitly deferred here. *Implemented as decided, 2026-08-25: `gateway-crate.md` §5.2 (32 bytes of `/dev/urandom` per boot, 64 hex, constant-time compare, redacted `Debug`), §5.3 (checked once pre-`101`, on `Sec-WebSocket-Protocol` for `/rpc` and `Authorization: Bearer` for `/healthz` — Amendment A10), §5.4 (the four-point fence), §5.6 (the URL fragment), and §5.7 (what deferring pairing costs, priced row by row). Nothing in this row was re-decided by the implementation. **How the secret reaches the browser is settled too (2026-08-25, plan Task 15):** `hephaestus gui` (gateway-crate.md §8.2) prints `http://127.0.0.1:PORT/#k=<64 hex>` to stdout and hands it to `open`/`xdg-open`, which answers web-client.md §13 Q7 and §12.6. It is a URL **fragment**, openclaw's mechanism (`../openclaw/src/commands/control-ui-handoff.ts:143-160`, which builds `${httpUrl}#${fragment}` the same way): a fragment is never sent to the server, never lands in an access log, and never rides a `Referer` — unlike the `?token=` query-string variant opencode and jcode both shipped and then had to mitigate. What it costs — a bookmark breaks across a daemon restart, the secret sits in shell scrollback, a cross-site navigation gets an unexplained `403` — is priced in gateway-crate.md §5.6 and §5.7.* |
| 6.2 | `log/export` | **Removed from the wire** — a third option neither named here first | Not a new concern — `transport.rs:270-280` already says so: the client-supplied path "is only safe because THIS function is what puts a `Server` on the wire… If a future transport listens on anything other than a unix socket… `log/export` must become a streamed response before that transport ships." This decision is that transport arriving. *Amended 2026-08-23, same day: this record named two options, stream or path-restrict. `gateway-crate.md` §9 rules a third and better one — **delete the method** — on the argument that the streamed response being asked for already exists and is called `log/events`. `PROTOCOL_VERSION` 2→3; the change list spans `protocol`, `server`, `cli` and `tui`* |
| 6.3 | Sandboxing the app itself | Out of scope. The daemon is a local process with the user's own privileges | Neither shipped app is App Sandboxed — Claude's entitlements omit `com.apple.security.app-sandbox`, ChatGPT's sets it `false` *(forensics)*. An agent that edits arbitrary files cannot be. Both are Developer ID + notarized + hardened runtime; that is the bar for §2.2's shell, not for v1 |

---

## 7. The pre-registered protocol additions

This is the falsifiable half of §0. Anything not on this list that turns out to be necessary is a
**recorded gap**, written up before it is implemented.

### 7.1 New methods

| Method | Why | Resolves | Landed? |
|---|---|---|---|
| `models/list` | A client that is not in-process cannot see the `[models.<name>]` roster; today it is `RunOptions.models`, in-process data | tui-crate.md §12 Q6 | **Yes** — item 3, before the web client. Served in **both** capability splits (it needs no control inbox: a roster is asked before any session exists) |
| Workspace root on `Initialized` | A wire-only client has no filesystem and therefore no `cwd` to pass to `session/create` | §7.6 | **Yes** — item 3, as a **field**, `Response::Initialized.workspace: Option<String>`, not the `workspace/describe` method protocol-amendments-gui.md Q10 argued for. The shape matters: no method was added, so the web client's slot-bound set is nine rather than ten (web-client.md §10.4) |
| `session/delete` | The picker's list only grows | tui-crate.md §12 Q5 — **ruled** (§7.4) | **Yes, on the wire and in the web client** — item 8's protocol half, as `JournalEvent::SessionHidden` via `hide_session`; nothing is removed. The web client's own UI half landed 2026-09-19 (this item's own row in §8's order-of-work list): the sidebar row grows a two-step delete affordance, and `session/delete` RE-BUCKETS `NEVER → SLOT_BOUND` in web-client.md §10.4's partition — a decision, not a default, per that partition's own mechanism |
| `turn/diff` (or a `turn/diff/updated` notification) | Diff review is the second-most-cited reason to open a GUI | §7.3 | *Amended 2026-09-01, diffs-plan.md Amendment 1.* **Yes — item 9, `PROTOCOL_VERSION` 10 → 12 across two commits.** The method landed as `turn/diff`. **The notification did not, and did not need to**: diffs.md §5.1 rules that the live half rides `stream/event` as `JournalEvent::WorkspaceSnapshotted`, which fans out through machinery that already exists and rehydrates through `log/events` for free. `Notification::METHODS` is still 3. What this row did **not** predict, and what is a recorded gap of the same kind as `Capability::Blobs` and `ErrorData::UnknownBlob`: the `JournalEvent` variant itself, `Capability::Diffs`, `ErrorData::NoSnapshot`, `ObjectId`, `FileChange` and `VcsStatus` — the supporting vocabulary the ruled method could not be built without. |

**Measured against §0's hypothesis, for items 4 and 5 (2026-08-30).** The web client needed
**exactly two** of the additions above, `models/list` and the workspace root, and **zero**
unplanned protocol additions — the pre-registered list held for this scope. Two dev-only seams
were added to `server` for the test harness (`Server::set_reported_protocol_version` and the
transport method-log observer); they are recorded as **harness affordances, not protocol
growth** — no wire shape, method, or capability changed, and neither is reachable from a shipped
binary's CLI. What the client *did* need beyond §7's method list, and what the earlier items
already recorded as gaps at their own landing time, is the supporting vocabulary in
`docs/experiments/README.md`'s row: `Capability::Models`/`Capability::Blobs`,
`Notification::ApprovalResolved`, `ModelProfileView`, `SessionSummary.hidden`, `HiddenFilter`,
`ErrorData::UnknownBlob`. Items 6–9 have not run, so the hypothesis is confirmed **for this
scope** and not for the whole GUI.

### 7.2 Closed-surface change: `ContentBlock::Image`

`ContentBlock` had exactly two variants when this was written, `Text` and `Thinking`
(`crates/events/src/content.rs`) — the ruling below is what made the third —
and it is embedded in **four** of the five surface bodies — `UserMessage`, `AssistantMessage`,
`ToolResult`, and `Shadow` via both arms of `ShadowReplacement` (`crates/events/src/surface.rs:298-318`).
Only `Preamble` is free of it. Adding a variant is therefore a reviewed change to `events`,
`protocol`, and `providers`' per-dialect wire encoding, in one commit.

*Amended 2026-08-23, same day: the first draft said "three of the five" and missed `Shadow`. The
protocol architect caught it, and the miss mattered — `Shadow` is the one body whose payload
rewrites what the model sees, so an image reachable there would let compaction inject one into the
projection. `protocol-amendments-gui.md` Ruling B2 forbids images in `ShadowReplacement` by test.*

> **Ruling: `ContentBlock` gains `Image { hash, mime, width, height }`. The bytes live in a
> content-addressed BLOB table in the same database, never in the event body.**

*Landed 2026-08-29, and it landed **before** the web client rather than after it, which inverted
a prediction: web-client.md §11.3 expected the new variant to break the client's build the day it
arrived, with that failure as the notification. Instead the client shipped a three-variant total
record from day one, renders an inert placeholder for an image, and fetches nothing. See
web-client.md §11.3.*

Rationale: `events.body` is a `TEXT` column in a `STRICT` table, so an inline base64 screenshot
becomes several megabytes of JSON riding every projection and every `log/events` page. A BLOB
table keyed by hash keeps *one file is the whole truth* — the property that makes copying a
session safe (server-crate.md §6.1) and `log/export` meaningful — while keeping the body small.
openclaw's fully-external artifact store (`{artifactId, url, mime, dims}` + `artifacts.download`)
is the right answer at scale and was rejected here because it makes the truth a directory.

Image paste appears in 10 of 12 studied products. It is the first thing a terminal client never
had to solve.

### 7.3 Diffs

> **Ruling: the server computes the diff and publishes it as a snapshot, not as deltas.**

codex's `turn/diff/updated` carries "the up-to-date snapshot of the turn-level unified diff…
emitted after every FileChange item… UIs can render this to show the full 'what changed' view
without stitching individual `fileChange` items." t3code computes from git checkpoint refs;
opencode records a per-step tree hash; claude-code switched `/diff` to raw git blob content,
*ignoring the user's configured diff drivers and textconv* (`CHANGELOG.md:243`) — copy that.

**Honest note: this has no foundation in the repo yet.** There is no git integration anywhere —
no snapshotting, no checkpoint refs, no tree hashes. "Server computes diffs from git plumbing" is
a subsystem, not a method, and it is the largest single item in this document. It may warrant its
own spec and its own place in the order of work.

*Amended 2026-09-01, diffs-plan.md Amendment 2 (the honest note above is now historical; the
subsystem has a home). Landed 2026-08-30 as gui.md §8 item 9, behind its own spec,
[diffs.md](diffs.md). The subsystem is a new crate, `hephaestus-vcs`, with `ALLOWED["vcs"] =
set()` and `EXTERNAL["vcs"] = set()` — it drives the `git` binary and takes no Rust dependency,
argued in diffs.md §1.3 against this workspace's own `sha2`/`base64`/`tungstenite` precedents.
The snapshot mechanism is t3code's, not codex's: hidden refs under `refs/hephaestus/turns/`,
captured through an isolated index at the turn boundary. codex's content tracker was **rejected**
and the reason is worth carrying up here, because this record named codex as the precedent:
codex's `TurnDiffTracker` is fed by `apply_patch` deltas and never rereads the filesystem, so an
equivalent here would be blind to every change made by the `bash` tool — which, given design.md
3.3's six-tool catalog, is the ordinary case rather than the edge one. codex's* wire shape *was
copied exactly, as this ruling always said.*

### 7.4 `session/delete` — the event-sourcing ruling

tui-crate.md §12 Q5 recorded the question and refused to answer it from a UI spec: *"destructive
removal of an append-only log is a decision about the event-sourcing philosophy (the log is the
truth — does truth get deleted?), not about UI convenience."*

> **Ruling: it does not. `session/delete` appends an event marking the session hidden; the row
> and its events are never removed. `session/list` excludes hidden sessions by default and can
> be asked for them.**

This is the only answer consistent with "nothing rewrites history" (design.md 2.7) and with
`Shadow` being how anything leaves the model's view without being deleted (events-crate.md).
Deletion of the *file* remains what it always was: the user's, with `rm`.

### 7.5 Not added

Recorded so the absence is deliberate: no `fs/*` file API (codex ships one; it doubles the
attack surface the moment a listener exists, and v1's diff snapshot covers review), no terminal
PTY methods (the `bash` tool returns text, not a stream; ANSI renders client-side with a parser,
not an emulator — deepseek's `anser` approach, a tenth the complexity of `ghostty-web`), no
compaction control (`Compaction` remains `not_yet_served`, blocked on server-crate.md §4.2a), and
— fourth — **no stats method and no telemetry endpoint** for the trace tab (§8 item 12): every
figure it draws is folded client-side from events the client already receives from `Seq(0)`, so a
`stats/*` method would put presentation in the server against §4.1, would cost a capability, a
`Response` variant and a version bump, and would still leave a reconnecting client holding a number
it could not recompute (observability.md §7.2).

*Amended 2026-09-01, diffs-plan.md Amendment 6. (The diff-snapshot half of the `fs/*` argument is
no longer a forward reference: it landed as item 9, [diffs.md](diffs.md). The refusal stands and
is now cheaper to defend — a reviewer reads `turn/diff`, which returns text derived from two
object ids, and never needs a path-taking read method on a listener a browser can reach.)*

*Amended 2026-09-04, observability-plan.md Task 10 (observability.md §12 Amendment 2). The fourth
absence is the trace tab's, and it is the first entry here whose argument is that the data was
already crossing the wire — the other three refuse a capability, this one refuses a **projection**
the client can do itself.*

### 7.6 The wire-only client cannot start a session (added 2026-08-23, same day)

Raised by the web-client architect against the first draft, and correct: **`session/create` requires
`cwd` and `model`, and a browser has neither.** It cannot read a filesystem, and the model roster is
in-process `RunOptions.models` data (§7.1). The first draft's order of work put `models/list` at item
7 and the web client at item 4, so the client would have shipped unable to perform its first action.

> **Ruling: `Initialized` carries the daemon's workspace root, and `models/list` lands before the
> web client.** The daemon is per-project-directory (§3.2), so it already knows the one cwd it
> serves — a client should be told it at handshake rather than made to guess or ask. Deriving cwd
> from `session/list`, as the first draft implied, works only when a session already exists, which
> is precisely not the first run.

The alternative — a `cwd` picker in the browser — was rejected: it would ask the user a question the
process already answers, which is the exact mistake tui-crate.md §5.1 recorded and reversed.

---

## 8. Order of work

Roughly, and each stage is separately mergeable:

1. **`gateway` crate**: WebSocket listener + per-boot secret + Host/Origin fence + registry file.
   Nothing above it changes. `log/export` fixed in the same change (§6.2).
2. **Multi-client**: connection dimension on `Subscriptions`, approval broadcast + `resolved`,
   pending-approval-on-attach. Amends server-crate.md §10 Q1.
3. **`models/list` + workspace root on `Initialized`** (§7.6). Small, and the web client cannot
   create its first session without both.
4. **`ts-rs` codegen** + the drift test. Nothing renders yet; the contract is provable.
5. **Web client, thin slice**: chat, streaming, tool cards, approvals (composer takeover),
   interrupt/steer, sidebar. Playwright e2e against a real daemon — and the **dev-only scripted
   daemon that makes that possible is part of this deliverable**, not scaffolding discovered
   later: `crates/gateway/examples/scripted_daemon.rs` (web-client.md §10.2). `EchoIngredients`
   never issues a tool call, so an approval — the flow item 4.5 exists for — cannot arise against
   it, and a live provider is non-deterministic and costs money. It brings one boundary-map edit
   with it, `DEV_ALLOWED["gateway"] = {"core"}` (gateway-crate.md §1.2). *Added 2026-08-30 on
   web-client.md §12.4's own recommendation.* Also part of the deliverable: the `NOT_PORTED`
   parity table (§4.3) and the client's declared reachable-method partition, both enforced by
   tests rather than by review.
6. **TUI discover-or-start-then-attach.** Deliberately after the daemon has been exercised by a
   second client, not before.
7. **`ContentBlock::Image`** + the BLOB table.
8. **`session/delete`.** *(The Rust half landed first — see this item's own row in
   `docs/experiments/README.md`'s GUI block. The UI half landed 2026-09-19: the sidebar row grows
   a two-step inline delete affordance (`ui/Sidebar.tsx`'s `data-session-delete`/`-confirm`/
   `-cancel`, never the browser's own `confirm()`), reachable for an open or a closed session
   (§7.4: hiding a closed session is the common case); a footer "show hidden" toggle re-lists with
   `HiddenFilter::Include`, rendering hidden rows dimmed with a "(hidden)" tag. `session/delete`
   RE-BUCKETS `NEVER → SLOT_BOUND` in `web/src/runtime/methods.ts`, and `key:overlay-d-delete`
   moves `NOT_PORTED → PORTED` in `web/src/notported/tables.ts` (web-client.md §4.3's own parity
   table) — both enforced by tests, the partition mechanism and the parity table each catching an
   unbucketed/undecided affordance exactly as designed. Zero Rust changes; the protocol half
   (`Request::DeleteSession`, `Response::SessionDeleted`, `JournalEvent::SessionHidden`) already
   shipped. Twelve new vitest tests plus a Playwright spec, `web/tests/e2e/session-delete.spec.ts`,
   written against the same real `scripted_daemon` harness every other e2e spec in this suite
   uses.)*
9. **Diffs** — its own spec first (§7.3).
10. **Electron shell** around the same build — its own spec,
    [`electron-shell.md`](electron-shell.md). A `BrowserWindow` onto the daemon's own origin,
    driving `hephaestus gui --no-open` for the URL; **no preload, no packaging, no auto-update in
    v1** (its §5.2, §6). Its claim is that it needs zero changes to `crates/`, `web/`, or the
    protocol, and that claim is the item's measurement. *(Amended 2026-08-31,
    electron-shell-plan.md Amendment 1.)*
11. **The packaged mac app** around the same shell — its own spec,
    [`mac-app.md`](mac-app.md), **run**, plan
    [`mac-app-plan.md`](../plans/mac-app-plan.md). Turns item 10's dev-run shell into a
    double-clickable `.app`: a packaging config, an icon, a scoped native menu, and a read-only
    badge/notification seam, still zero changes to `crates/` or `web/`. *(Added 2026-09-03; landed
    2026-09-04 — mac-app-plan.md Tasks 1-8 all green, `git diff --stat` confirms zero lines under
    `crates/`/`web/src/`, the .app's own bundled binary byte-identical to the release build. The
    maintainer-only signing/notarization recipe (§6) and the coordinator's own eight-step hand-run
    smoke (§8.3) remain owed, listed in the plan's own "Maintainer-only items" section and Task 9's
    own report respectively — not claimed done by this line.)*
12. **Observability — the trace tab** — its own spec,
    [observability.md](observability.md), plan
    [`observability-plan.md`](../plans/observability-plan.md). A second view of the middle column,
    built entirely from events already on the wire; its claim is that it needs zero protocol
    change, and that claim is the item's measurement. *(Added 2026-09-04. The renumbering table
    below needs no edit: item 12 is appended, nothing shifts.)*

*Amended 2026-08-23, same day: `models/list` and the workspace root moved from item 7 to item 3, and
diffs left the v1 cut-line entirely (§1.4). Both defects were found by the web-client architect
reading the record against the code — which is the §0 measurement working as intended, on day one.*

**Renumbering note.** Inserting item 3 shifted every item below it by one, and the three crate specs
were written against the pre-amendment numbers. A citation in `gateway-crate.md`,
`protocol-amendments-gui.md` or `web-client.md` to an §8 item resolves through this table; the
plans correct their own citations as they go, and nothing else needs renumbering.

| Spec cites (old) | Means (current) |
|---|---|
| 1 gateway crate | 1 — unchanged |
| 2 multi-client | 2 — unchanged |
| 3 ts-rs codegen | **4** |
| 4 web client thin slice | **5** |
| 5 TUI attach | **6** |
| 6 `ContentBlock::Image` | **7** |
| 7 `session/delete`, `models/list` | **split**: `models/list` → 3, `session/delete` → 8 |
| 8 diffs | **9** |
| 9 Electron | **10** |

The three expensive items are **2** (reopens a ruling), **6** (changes how every existing client
starts), and **7** (touches the closed surface across three crates). Each amends its spec in the
same commit, per CLAUDE.md. *Renumbered 2026-08-23, same day — this sentence still named the old 5
and 6 after the insertion above; caught by the protocol plan's architect.*

**Codegen ordering (ruled 2026-08-23).** `protocol-amendments-gui.md` §7 asks for `ts-rs` codegen
*after* all four amendments, which contradicts item 4's placement here. Item 4 stands: codegen
generates types for the protocol as it exists at that point, and items 7 and 8 regenerate. This is
safe precisely because the committed output carries a drift test (§4.2) — stale generated
TypeScript fails CI rather than reaching a browser. Deferring codegen until the protocol stops
moving would also defer the web client behind two amendments it does not need.

---

## 9. Open questions

**Q1 — Does `gateway` swallow `serve_stdio`, or sit beside it? → RESOLVED: beside.**
`gateway-crate.md` rules it on four reasons — the load-bearing one being that moving `serve` would
force `server`'s and `tui`'s own suites to dev-depend on `gateway`.

**Q2 — Registry file format and location. → RESOLVED.** `gateway-crate.md` §6 (§6.1 naming, §6.3 publish, §6.4 probe, §6.6 idle shutdown — *this pointer read `§E` until 2026-08-25; that spec has numbered sections, not lettered ones*):
`~/.hephaestus/daemons/<key>.json` (state-dir.md §2), mode `0600` at create time (jcode chmods *after*
writing, a TOCTOU window), published by `hard_link` `EEXIST` — an atomic exclusive create needing
no lock file and no sleep. Liveness is an auth-gated connect-and-probe, never a PID check. Idle
shutdown at 300 s: jcode's number, not jcode's `process::exit`-over-live-work mechanism.

**Q3 — What the browser does when the daemon dies mid-turn. → RESOLVED.** `web-client.md` owns
it: eight numbered reconnect rules, each with provenance, deliberately diverging from t3code's
`EnvironmentSupervisor` in two places — t3code's ladder is a discrete `[3s, 4s, 8s, 16s]` rather
than doubling, and it carries **no jitter**, which is right for one client per environment and
wrong for N browser tabs woken by a single `online` event.

**Q5 — How a browser learns the per-boot secret. → RESOLVED.** `gateway-crate.md` §5.6, with the check itself in §5.3 (*this pointer read `§F` until 2026-08-25*): the secret
rides a **URL fragment** (openclaw's mechanism — a fragment never reaches a server, never lands in
an access log, and never rides a `Referer`), checked exactly once, pre-`101`, in
`Sec-WebSocket-Protocol`. Never per frame, never in a query string. Assets are unauthenticated.
This record never asked the question; the web-client architect raised it and the gateway spec had
already answered it.

**Q4 — Whether §3.6 survives contact.** One turn at a time is honest and cheap, and it is also
the direct denial of the most-cited reason to open a GUI. The measurement is the maintainer's own
use: if the first week produces "I want to run these two at once," concurrent turns become the
next core pipeline, not a v1.1 nicety.

> **RESOLVED 2026-09-21 — it did not survive contact, and the measurement fired exactly as this
> question predicted it would.** The maintainer's 2026-09-03 ruling was that the concurrent-turns
> pipeline is the next core milestone and background subagents are its consumer; it is specced in
> [concurrent-turns.md](concurrent-turns.md) and landed by
> [concurrent-turns-plan.md](../plans/concurrent-turns-plan.md) Tasks 1-13. §3.6 is superseded
> above, appended rather than rewritten.
>
> **The measurement, for a reader who wants the number rather than the ruling** (full record at
> concurrent-turns.md §0.2, experiments README's **Concurrent turns** row): two scripted turns of
> equal length on two sessions ran in **0.5535×** the wall clock of the same two run serially — a
> **1.807× speedup**, against a registered 1.7× target and a 1.5× falsifier — while each session's
> `log/events` replay stayed byte-identical to its serial baseline, with **zero** `tokio`, **zero**
> new crates, **zero** new protocol methods, notifications or `Capability` arms, and a wire cost of
> one new `JournalEvent`, one new `ErrorData` and one reshaped `Response`. The qualification is
> recorded there too: the number was taken on a test fixture, not on the
> `scripted_daemon` instrument §0.1 registered.
>
> **This also resolves the forward reference this question was half of.**
> [subagents.md](subagents.md) §2.4 named this pipeline as the sole trigger for background
> children; they ship as its consumer (concurrent-turns.md §6), on the same turn-runner threads
> any turn uses and with no second spawn mechanism.
