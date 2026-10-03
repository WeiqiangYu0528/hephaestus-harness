# Implementation Plan — webfetch (`hephaestus-fetch`, the guard, the gate, the tool)

Executable by implementer subagents working test-first. **Twenty-one tasks** in dependency order —
the original eighteen, plus **6b**, **8b** and **12b**, added on 2026-10-02 for the user's answers;
each is self-contained given the Global Constraints plus that task's own text, and each can be
re-launched from a partly built tree. The tree compiles and the coordinator's gate is green
**after every task**, not only at the end. **Reviewed 2026-10-02 before implementation**: each fix
is dated in place and marked "design review" (Global Constraints 3 and 26; Tasks 1, 2, 5, 6, 6b,
9, 10, 11 and 18). **Amended again the same day with the coordinator's rulings R1–R8** on the
review's open items (webfetch.md §1.3): each change is dated in place as "coordinator ruling Rn,
2026-10-02" (Global Constraints 3, 15, 16, 18 and 26; Tasks 2, 3, 5, 6, 6b, 7, 8, 8b, 9, 10, 14,
15, 16, 17 and 18). No task is added, none moves between waves, and file ownership within each
wave stays disjoint. **Checked at the R1 review** (2026-10-02, after Batches A–E): Global
Constraint 17 and Tasks 5 and 6 now say what was built, each note dated "R1 review, 2026-10-02",
and the spec carries the deviations and spec-silent choices of Tasks 2, 4, 5, 6, 6b and 9.

Spec: **[docs/design/webfetch.md](../design/webfetch.md)** (2026-10-02, amended the same day with
the user's answers to its §14 Q1, Q2, Q3 and Q12, and with the coordinator's rulings R1–R8, which
answer Q16 and Q17) — **authoritative**. Its rulings are decided;
this plan sequences them and does not reopen them. Where implementing one surfaces a contradiction,
it goes in the task's completion note and the closure task's amendments, never patched silently.

**The user's answers of 2026-10-02, and where each is built.** Q1 "Env vars + system proxy" —
webfetch.md §5.8, Tasks 3, 6b, 11 and 12b. Q2 "Yes, approved means approved" — §6.5 stands; no
task changes. Q3 "In fetch now, everywhere later" — §3.7, Tasks 8b and 9; the all-tools half is
filed (After Task 18, F1). Q12 "File it, fix separately" — no task here; filed (After Task 18,
F2).

**The coordinator's rulings of 2026-10-02, and where each is built** (binding, reversible, each
only a tightening; none changes the four answers above). R1 (Q17), the template's framing tags —
webfetch.md §3.7, Tasks 8b and 9. R2, Unicode tag characters — §3.4, §3.7, Tasks 8b and 9. R3,
names refused on both routes — §5.9, Tasks 3, 6 and 6b. R4, ports in the pin key, option (a) —
§4, §6.3–§6.5, Tasks 2, 5, 6, 7, 9, 10, 14, 15, 16 and 17. R5 (Q16b), `198.18.0.0/15` refused
through a proxy — §5.3, Tasks 3 and 6b. R6, the marker rewrite aligned with openclaw — §3.7, Task
9. R7 (Q16a), this machine's own addresses — a recorded residual, no task (§5.7). R8, the pin
store's `chmod` hint — Task 10.

Parent decision records: **[docs/design.md](../design.md)** 2.5, 2.7, 3.3, 3.4, 4.2;
**[permission-modes.md](../design/permission-modes.md)** §3.2; **[auto-mode.md](../design/auto-mode.md)**
§5; **[mcp.md](../design/mcp.md)** §1, §6; **[subagents.md](../design/subagents.md)** §5.3;
**[hooks.md](../design/hooks.md)** §5.4; **[tools-crate.md](../design/tools-crate.md)** §1, §5, §6.

Hard rules: [CLAUDE.md](../../CLAUDE.md), [AGENTS.md](../../AGENTS.md). Experiment charter:
[docs/experiments/README.md](../experiments/README.md) — there is no **Web fetch** row yet;
webfetch.md §0.1 supplies its hypothesis and **Task 18 records the measurement**.

Form and closest precedents: [mcp-plan.md](mcp-plan.md) — a leaf crate, a seam defined in
`tools` and implemented in `server`, and a pin store; and [memory-plan.md](memory-plan.md) — an
appended tool whose whole version cost is predicted as deltas and measured at closure.

**The sibling state-dir plan has landed, and this plan is written on top of it** (rebased
2026-10-02, webfetch.md §14 Q11). `b8129f2` gave `crates/server/src/dispatch.rs` an
`eviction_dir` field, a `with_eviction_dir` setter and a `rediscover` carry-through on
**`LiveIngredients` and `RediscoveringNoProviders`**, and a post-processing step in
**`LiveIngredients::build`**. `76d58a7` added `crates/cli/src/state.rs` (`default_db_path`,
`eviction_dir`, `resolve_db`, `ensure_project_dir`) and made `server_for` take eight parameters
behind `#[allow(clippy::too_many_arguments)]`, the eighth being `eviction_dir`. **Tasks 11, 12 and
12b** quote those signatures exactly and **compose** with them — a third carried field, a third
`build` step, no ninth parameter — never overwrite them. If a later state-dir change moves them
again before those tasks run, the task rebases and composes the same way.

---

## What this plan owns

| Item | Owner |
|---|---|
| The `crates/fetch` leaf crate: parser, guard, converter, pinned hop, fetch loop (webfetch.md §3–§5, §7, §8) | **Tasks 1–6** |
| The guard's reach column (§5.3, §5.4) | **Task 3** |
| The name rules (§5.9, coordinator ruling R3): defined | **Task 3**; applied on every hop: **Task 6**, kept ahead of the route by **Task 6b** |
| The pin scope — host, and port when not the default (§6.3, coordinator ruling R4) | **Task 2** (computed), **Task 6** (redirects), **Task 10** (stored) |
| The proxied hop: `ProxySource`, the route, the local-answer check, `CONNECT` through `ureq` (§5.8) | **Task 6b** |
| The policy arm, `WebApprovals`, the Plan text cell (§6.2, §6.5) | **Task 7** |
| The `WebOperations` seam, `ToolContext.web`, `Agent::set_web` (§7.5) | **Task 8** |
| `neutralize_special_tokens` with the template's framing tags, and `strip_tag_characters` (§3.4, §3.7; coordinator rulings R1, R2) | **Task 8b** |
| The `webfetch` tool, its framing, its neutralization and its constants (§3, §3.7) | **Task 9** |
| Host pins in the existing pin store (§6.3, §6.4) | **Task 10** |
| The `server` adapter and every wiring site, children and the proxy source included (§6.5, §7.5) | **Task 11** |
| Opening the pin store on every daemon start (§6.4) | **Task 12** |
| The daemon's proxy source: the environment, `scutil --proxy`, the parser (§5.8) | **Task 12b** |
| The switch-on: the catalog append, the goldens, the partitions, the hooks name (§9.1) | **Task 13** |
| The end-to-end proof (§0.1 measurements 2–3, §11 Layer 2) | **Task 14** |
| The web client and TUI touchpoints (§9.2, §9.3) | **Tasks 15–16** |
| The Playwright proof (§11 Layer 3) | **Task 17** |
| The census, the documentation closure, the experiment record | **Task 18** |

**Not in scope, by ruling.** A task that seems to need one of these has found a plan defect to
raise, not a scope to reinterpret.

- **No web search, no summarizing model call, no cache, no PDF or binary handling, no JavaScript
  rendering.** webfetch.md §0.
- **No allow-private switch** of any kind, in config, env, flag or code path reachable outside
  `crates/fetch`'s own unit tests. Ruling 3.
- **No SOCKS, no PAC file or auto-discovery, no `ALL_PROXY`, no proxy config key.** The proxy
  comes from `HTTPS_PROXY`/`HTTP_PROXY` and the macOS system proxy only (webfetch.md §5.8, the
  user's ruling of 2026-10-02); anything else makes the route unusable, never direct.
- **No change to `providers` or `mcp` proxying** (webfetch.md §14 Q15).
- **No special-token neutralization outside `webfetch`** (§14 Q3's second half is filed as F1).
- **No `[webfetch]` config table** and no `AgentConfig` field (§9.4).
- **No protocol surface.** No method, notification, capability, `ErrorData`, `Response` or
  `ApprovalPrompt` field. The host reaches the approval card through `ApprovalPrompt.summary`.
- **No journal event.** The fetch is visible in its `ToolResult`.
- **No `format` argument, no model-supplied headers, no POST, no cookies** (§3.1, §3.6).
- **No change to MCP's own behaviour**, including the child-MCP finding of §1.1 (§14 Q12 —
  answered 2026-10-02, "File it, fix separately": its own task, F2 below).
- **No new external dependency, Rust or npm.** No `url`, `idna`, `html5ever` or any HTML crate,
  `regex` in `crates/fetch`, `encoding_rs`, `tokio`, `reqwest`.

---

## Execution model

- **Implementers write code and tests and never run `cargo` or `npm`.** The coordinator runs every
  gate, reads the log, and commits. Each task's **Gate** line is what the coordinator runs; one
  run, one log. `cargo nextest run --workspace` is the **batch** gate, once per wave;
  `cargo clippy --all-targets -- -D warnings` and the Playwright run happen once, at Task 18.
- **`codegraph sync`** after each commit, before the next task is briefed.
- **One agent at a time on `crates/core/src/policy.rs`** (Tasks 7 and 13). No task touches
  `crates/protocol`.
- **One agent at a time on `crates/cli/src/main.rs`** (Task 12, then Task 12b), and on
  `crates/tools/src/lib.rs` (Tasks 8, 8b and 9, in that order).
- **Web-only and TUI-only tasks run in parallel with anything** (Tasks 15 and 16 may start in
  wave 1; they key on the tool's name string and nothing else).

| Wave | Tasks | Why this grouping |
|---|---|---|
| 1 | **1**, **7**, 15, 16 | Disjoint files: the new crate's scaffold, `core`'s policy, `web/`, `crates/tui` |
| 2 | **2**, **3**, **4** (one agent each), **8** | Task 1 pre-declares every `crates/fetch` module, so Tasks 2–4 never share a file; Task 8 needs Task 7 |
| 3 | **5**, **8b**, **10** | Task 5 needs 2 and 3; Task 8b needs 8 (`tools/src/lib.rs`); Task 10 needs 2 and 7 |
| 4 | **6**, **9** | Task 6 needs 4 and 5; Task 9 needs 8 and 8b |
| 5 | **6b** | Needs 6 (and 3's reach column); the only agent in `crates/fetch` |
| 6 | **11** | Needs 6b, 8, 9 and 10 |
| 7 | **12**, then **12b** | Both edit `server_for`; 12b also needs 11's `with_web_proxy` |
| 8 | **13** — the switch-on | After 7, 9, 11, 12 and 12b (Global Constraint 10) |
| 9 | **14**, **17** | Both need the tool in the catalog; disjoint files |
| 10 | **18** | Last |

*(Coordinator rulings R1–R8, 2026-10-02, change no row above. Every file a ruling touches already
belongs to the task that takes the change — `guard.rs` to Task 3, `url.rs` to Task 2,
`resolve.rs` to Task 5, `special_tokens.rs` to Task 8b, `webfetch.rs` to Task 9, `mcp_pins.rs` to
Task 10, `ApprovalTakeover.test.ts` to Task 15 alone in its wave — and every new dependency points
to an earlier wave: Task 6 on 3 and 5, Task 6b on 3, Task 9 on 8b, Task 10 on 2 and 7.)*

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.** Code
comments cite them by number, as `core`'s and `mcp`'s do.

### Inherited — preconditions, not suggestions

1. **No async runtime.** No `tokio`, `async-std`, `futures`. `ureq` is blocking; DNS resolution runs
   on a helper thread bounded by `recv_timeout` (the `ureq` `resolve_async` pattern).
2. **Determinism.** No `HashMap`/`HashSet` anywhere iteration order can reach the pin file, a tool
   result or a rendered string. The pin file is written from a sorted map. The frame markers are
   fixed strings — never random ids (webfetch.md §3.2).
3. **Constants cite provenance.** Every `pub const` in `crates/fetch/src/constants.rs` carries a
   `PROVENANCE:` comment, enforced by that file's self-reading test (the
   `crates/mcp/src/constants.rs` shape). The six `tools` constants (Task 9; the design review of
   2026-10-02 added `WEBFETCH_URL_BYTES` and `WEBFETCH_FIELD_BYTES`) carry `PROVENANCE:` comments
   beside the tool, and Task 8b's four (`SPECIAL_TOKEN_LITERALS`, `SPECIAL_TOKEN_REPLACEMENT`;
   since coordinator rulings R1 and R2 of 2026-10-02 also `TEMPLATE_FRAMING_TAGS` and
   `TAG_CHARACTERS`) carry their sources in `special_tokens.rs` — openclaw's file and lines, the
   model's `tokenizer_config.json` blob, and openclaw's and hermes' tag-character stripping. Task
   9's two private marker replacements (R6) cite openclaw `external-content.ts:252` and `:256`.
   Each comment names the peer file **and**
   the mechanism, as webfetch.md §3.5's table does; "seemed reasonable" is not provenance.
4. **Lints.** `#![forbid(unsafe_code)]` + `#![deny(missing_docs)]` in the new crate and every
   touched one. Edition 2024, default `cargo fmt`.
5. **Test-first, inline `#[cfg(test)] mod tests`.** In `crates/fetch` this is not only the default
   but the mechanism: the loopback allowance exists only under `cfg(test)`, so every network test
   is an inline unit test (webfetch.md §7.7). End-to-end suites live in `crates/server/tests/`.
6. **Amend in the same commit.** Behaviour that differs from the spec changes the spec in that
   commit, or is raised in the completion note for Task 18 — never left behind silently.
7. **The closed surface is untouched.** `SurfaceEvent::VARIANTS` stays 5; nothing appends a `Shadow`.
8. **`core`'s Global Constraint 18 holds.** No `tool.execute` without a preceding `Allow`;
   `GateOutcome::Proceed` stays the only licence. The one `ModePolicy` cell this plan adds is a
   narrowing (`Ask` → `Deny`).
9. **No `_` arm** on any new closed set (`Fetched`, `WebOutcome`, `WebRefusal`, `WebFailure`,
   `WebApproval`, the guard's verdicts) or on any existing one this plan matches.

### Specific to this plan

10. **The switch-on order.** `AllowlistPolicy` allows every tool it does not name
    (`crates/core/src/policy.rs:361-363`). So **no commit may put `webfetch` in `catalog()` (Task
    13) before** the policy asks for it (Task 7), the guard is the only way to build a fetcher
    (Tasks 3, 5, 6, 6b), the output is neutralized (Tasks 8b, 9), and production wiring is complete
    (Tasks 11, 12, 12b). Until Task 13 the tool exists but no session advertises it. **The catalog
    switch-on stays last** among the tasks that change behaviour; only the proofs, the clients'
    Playwright run and the closure come after it.
11. **Version constants: a delta of zero, never a literal.** `events::SCHEMA_VERSION`,
    `protocol::PROTOCOL_VERSION`, `server::DB_SCHEMA_VERSION` end this plan at exactly the values
    Task 1 recorded. No test writes `assert_eq!(SCHEMA_VERSION, 10)`. A task that believes it must
    bump one has falsified webfetch.md §0.1 and must **stop and report**, not bump and continue.
12. **Zero lines** in `crates/events`, `crates/protocol`, `crates/providers`, `crates/sandbox`,
    `crates/vcs`, `crates/mcp`, `crates/gateway/src` and `web/src/wire/`. Task 18 proves it with
    `git diff --stat`.
13. **The boundary map changes in exactly three places:** `ALLOWED["fetch"] = set()` and
    `EXTERNAL["fetch"] = {"ureq"}` (Task 1), and `"fetch"` added to `ALLOWED["server"]` (Task 10).
    No `DEV_ALLOWED`, `WEB_EXTERNAL` or `WEB_LAYERS` change.
14. **No new external package.** `crates/fetch` takes `ureq = "3.4"` with **default features only**
    — never `charset`, `cookies`, `socks-proxy`, `json`, `brotli` or `platform-verifier`, any of
    which would change the feature set the whole workspace shares. `Cargo.lock` gains exactly one
    package, the member itself.
15. **The one parser.** `hephaestus_fetch::parse` is the only function that reads a `webfetch`
    URL. Its only callers outside `crates/fetch` are `server`'s `WebAdapter`, `PinStore`'s
    `WebApprovals` implementation and `PinningPolicy::remember`. `crates/tools` and `crates/core`
    never parse a URL; the clients display it verbatim (webfetch.md §7.5, §9.2). A **proxy** URL is
    configuration, not a `webfetch` URL: it is read by `ureq::Proxy::new` inside
    `crates/fetch/src/proxy.rs` and never decides a pin (webfetch.md §5.8). **The pin scope is the
    parser's too** (coordinator ruling R4, 2026-10-02): `FetchUrl::pin_scope()`,
    `covering_scopes()` and `covers()` (Task 2) are the only code that knows a scheme's default
    port; the store, the policy and the redirect loop call them and never compute one.
16. **The one destination check.** `crates/fetch/src/guard.rs` is the only classifier — of
    addresses (`classify`) and, since coordinator ruling R3 of 2026-10-02, of names
    (`classify_name`, webfetch.md §5.9), which every hop meets before any lookup, on both routes.
    The policy never classifies. The proxied check (Task 6b) calls `guard::classify` and reads its
    `reach`; it adds no classifier. The loopback allowance and the table resolver exist **only** under
    `#[cfg(test)]` inside `crates/fetch`, the allowance admits one exact `ip:port`, and it applies to
    direct hops only (webfetch.md §7.7).
17. **`ureq`'s configuration is load-bearing**, each line pinned by a unit test on the function
    that builds it: the proxy — `proxy(None)` on a direct hop, `proxy(Some(..))` from the route's
    endpoint on a proxied hop, with no `NO_PROXY` list and `resolve_target` false, and **never**
    `Proxy::try_from_env()` or a SOCKS `Proxy` (a SOCKS `Proxy` built in code panics inside `ureq`
    without the `socks-proxy` feature, `unversioned/transport/mod.rs:441-446`); `max_redirects(0)`,
    `http_status_as_error(false)`, `timeout_global(remaining budget)`, the user agent of §3.6; a
    fresh `Agent` per hop; a `PinnedResolver` that answers only one host — the approved host with
    the vetted addresses on a direct hop, the proxy's host with its addresses on a proxied one — and
    refuses every other, the target included. **And the connector** (amended R1 review,
    2026-10-02; built by Task 5): `ureq`'s `DefaultConnector` rebuilt from its public stages,
    `ConnectProxyConnector` → `TcpConnector` → `DeadlineConnector` → `RustlsConnector`, the added
    stage enforcing the call's one absolute deadline on every read and write below TLS, because
    `timeout_global` is relative (webfetch.md §5.5, "The connector chain"). Two consequences are
    binding: the SOCKS guard the chain dropped is replaced by `send_through`'s refusal of any proxy
    that is not `http` or `https`, and `DeadlineTransport::is_tls` must delegate, so `ureq`'s own
    `TlsRequired` check still fires. **The TLS configuration is load-bearing too, though no line
    sets it**: it must stay `ureq`'s default — `RootCerts::WebPki`, verification on, SNI on, the
    `rustls` provider — and, like every line above, it is pinned by a unit test on the config, on
    both routes (an R1 review finding: as first built, nothing in the suite would fail if it were
    weakened).
18. **One pin store per daemon per file.** `LiveIngredients::with_mcp` and `with_pin_store` are
    mutually exclusive; with MCP configured, `pins()` and the MCP bundle's store are the same
    `Arc` (`Arc::ptr_eq`, tested). Host pins use `webfetch:<scope>` keys — `webfetch:<host>`, or
    `webfetch:<host>:<port>` for a non-default port (coordinator ruling R4, 2026-10-02); a pin file
    in today's format loads unchanged.
19. **`AgentConfig` does not change, and only `cli` reads the environment or runs `scutil`**
    (webfetch.md §5.8). `server` and `crates/fetch` receive the proxy only through `ProxySource`.
20. **`speculation_safe`'s list does not change.** A test pins `webfetch` to `false`.
21. **Model-facing strings in `tools` are `&'static str`** (AGENTS.md). The tool's body is runtime
    data like every tool's; its name, description, snippet and schema are not.
22. **No dispatch-thread IO.** The fetch runs inside `Tool::execute` on the turn thread; a pin is
    written inside `orchestrator::gate` on the turn thread; the store is opened by `cli` before
    the `Server` exists. CLAUDE.md's dispatch-thread IO list gains no entry.
23. **Every count is a delta.** Catalog lengths, `MAPPED`'s length, `Cargo.lock`'s package count:
    asserted relative to Task 1's baseline or to the code's own derived values, never as a total
    written into a test.

*Added 2026-10-02, for the user's answers:*

24. **One route per hop, decided before anything is sent** (webfetch.md §5.8): direct, proxied or
    unusable. A proxied hop that fails is never retried direct; a direct hop is never retried
    through a proxy; an unusable configuration fails the hop with nothing sent.
25. **The proxy endpoint is configuration.** The guard never classifies it. It is displayed only as
    `host:port` and its source — never with credentials, in any string a fetch returns, prints or
    logs. Nothing the model writes can choose it.
26. **Neutralize, then cut** (webfetch.md §3.7). Every runtime string a `webfetch` result carries
    has its control characters and its Unicode tag characters removed (`strip_tag_characters`,
    coordinator ruling R2, 2026-10-02), then passes the marker rewrite, then
    `neutralize_special_tokens` — the token table and, since coordinator ruling R1, the template's
    framing tags — before it is framed, in that order: a removal after the rewrites could join a
    live token back together. Every
    bound — the text cap, `WEBFETCH_URL_BYTES` for every URL, `WEBFETCH_FIELD_BYTES` for every
    other string — is applied after all of them. **No runtime string is unbounded** (amended 2026-10-02,
    design review: a charset, a refused content type, a raw `Location` or an error detail can be
    tens of kilobytes, since `ureq` admits 64 KiB of response headers). The harness's own fixed
    strings are never rewritten.

---

# Part I — `crates/fetch` (a leaf: nothing depends on it yet)

## Task 1: the scaffold, the boundary rows, the constants, the baseline

**Files:** `crates/fetch/Cargo.toml` (new), `crates/fetch/src/lib.rs` (new),
`crates/fetch/src/constants.rs` (new), stub files `crates/fetch/src/{url,guard,html,resolve,proxy,http,fetch}.rs`
(new — each holds only its module doc, so Tasks 2–6b never edit `lib.rs` beyond their `pub use`
lines; only Tasks 2, 6 and 6b add any, each in a wave of its own, and Tasks 3, 4 and 5 never touch
`lib.rs` — clarified 2026-10-02, design review), the stub `crates/fetch/src/testserver.rs` (new, a
module doc only, declared `#[cfg(test)] mod testserver;` in `lib.rs` so that Task 5 fills it
without touching `lib.rs` — added 2026-10-02, Task 1 close-out), root `Cargo.toml` (`members`
gains `"crates/fetch"`), `scripts/check_boundaries.py`, `scripts/test_check_boundaries.py`
(`RealTreeTests`' crate count, 13 → 14 — added 2026-10-02, Task 1 close-out).

`Cargo.toml`: package `hephaestus-fetch`, workspace version/edition/license/repository, **no
dependencies yet** (`ureq` arrives in Task 5). `lib.rs`: `#![forbid(unsafe_code)]`,
`#![deny(missing_docs)]`, a crate doc stating webfetch.md §7.1's ruling in two sentences, and
`mod` lines for every module (private until each task exposes its surface).

`check_boundaries.py` gains two rows, each with an argument comment in the file's house style:

- `"fetch": set()` in `ALLOWED` — "names no `hephaestus-` crate, for `vcs`'s reason (plain owned
  data, one mapper in `server`); may **not** name `tools`, for `mcp`'s reason (the seam's
  implementation lives in `server`, which depends on both)". webfetch.md §7.1.
- `"fetch": {"ureq"}` in `EXTERNAL` — "a third consumer of the workspace's `ureq` 3.4, **default
  features only** (Global Constraint 14); refused by name: `url`, `idna`, `html5ever`, `htmd`,
  `html2md`, `html2text`, `scraper`, `lol_html`, `regex`, `encoding_rs`, `tokio`, `reqwest`".
  webfetch.md §7.3.

`constants.rs`, with the provenance comments of webfetch.md §3.5's table verbatim:

```rust
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_BODY_BYTES: usize = 5_000_000;
pub const MAX_REDIRECTS: u32 = 5;
pub const MAX_URL_BYTES: usize = 2_048;
pub const MAX_RESOLVED_ADDRS: usize = 16;
pub const MAX_OPEN_ELEMENTS: usize = 512;
pub const MAX_LINK_URL_BYTES: usize = 300;
pub const BINARY_SNIFF_BYTES: usize = 8_000;
pub const PROXIED_PRECHECK_TIMEOUT: Duration = Duration::from_secs(5); // added 2026-10-02, §5.8
```

plus `every_constant_has_a_provenance_comment`, copied from `crates/mcp/src/constants.rs`.
`PROXIED_PRECHECK_TIMEOUT`'s comment cites `RES_TIMEOUT` (macOS SDK `<resolv.h>:170`) and the
`timeout : 5` of `scutil --dns`, as webfetch.md §3.5's row does.

**The baseline, recorded in the completion note — it is not bookkeeping.** HEAD; the three
version constants; `Request::METHODS.len()`, `Response::VARIANTS`, `Notification::METHODS.len()`,
`Capability`'s arm count, `ErrorData::VARIANTS`, `JournalEvent::VARIANTS`; `catalog().len()` and
`catalog_with(mcp: true).len()`; `MAPPED.len()`; the workspace member count; `Cargo.lock`'s
`[[package]]` count. At `db4bc5a` these read 10, 23, 2; 23, 22, 3, 12, 18, 38; 8, 10; 6; 13; 166
— Task 18 measures against whatever Task 1 records, not against these.

**Tests first:** the provenance test, proven to bite by a scratch edit that removes one comment,
observed failing, and reverted (recorded, not committed).

**Gate:** `cargo nextest run -p hephaestus-fetch`; `python3 scripts/check_boundaries.py`;
`cargo clippy -p hephaestus-fetch --all-targets -- -D warnings`.

## Task 2: `url.rs` — the one parser

**Files:** `crates/fetch/src/url.rs`, `crates/fetch/src/lib.rs` (one line,
`pub use url::{FetchUrl, Host, Scheme, UrlRefusal, parse};`). **Depends on:** Task 1. **Parallel
with:** Tasks 3, 4, 8.

*Amended 2026-10-02, design review:* the `pub use` line is this task's, not Task 6's. Task 10
(wave 3) calls `hephaestus_fetch::parse` and `host_key()`, and Task 6 lands a wave later, so as
first written Task 10 could not compile. It is the only `lib.rs` edit in wave 2.

```rust
/// The only function that reads a webfetch URL (Global Constraint 15, webfetch.md §7.5).
pub fn parse(input: &str) -> Result<FetchUrl, UrlRefusal>;

pub enum Scheme { Http, Https }
pub enum Host { Name(String), V4(Ipv4Addr), V6(Ipv6Addr) }

pub struct FetchUrl { /* scheme, host, port (explicit or the scheme default), path_and_query */ }
impl FetchUrl {
    pub fn scheme(&self) -> Scheme;
    pub fn host(&self) -> &Host;
    pub fn port(&self) -> u16;
    /// The host part of the pin key (webfetch.md §6.3): lowercased ASCII name without a trailing
    /// dot, a dotted quad, or a canonical compressed IPv6 address in brackets. Scheme and port
    /// excluded.
    pub fn host_key(&self) -> String;
    /// The scope "Allow always" pins (webfetch.md §6.3, coordinator ruling R4, 2026-10-02):
    /// `host_key()` when the port is the scheme's default (80 for http, 443 for https), else
    /// `host_key()` + ":" + the port.
    pub fn pin_scope(&self) -> String;
    /// Every scope a pin may cover this URL by: `host_key():port`, and `host_key()` too when the
    /// port is the scheme's default. The store's `status` tries each (§6.3).
    pub fn covering_scopes(&self) -> Vec<String>;
    /// Whether a redirect from `self` — always the URL the model asked for, never the previous
    /// hop — to `next` stays inside the approval: `next.covering_scopes()` holds
    /// `self.pin_scope()` (webfetch.md §4). Not symmetric. Replaces the planned `same_host`
    /// (coordinator ruling R4).
    pub fn covers(&self, next: &FetchUrl) -> bool;
    /// Canonical serialization: no fragment, default port omitted.
    pub fn as_string(&self) -> String;
    /// The request target sent on the wire: path and query, already percent-encoded.
    pub fn request_target(&self) -> &str;
    /// RFC 3986 §5.2 reference resolution against `self`, then `parse()` of the result — so a
    /// redirect or a link is validated exactly as a model-written URL is.
    pub fn join(&self, reference: &str) -> Result<FetchUrl, UrlRefusal>;
}

/// Why `parse` refused. One variant per rule of webfetch.md §3.6; `Display` gives the
/// model-facing reason.
pub enum UrlRefusal { /* Empty, TooLong, Scheme, NoAuthority, Credentials, Backslash,
    EmptyHost, PercentInHost, NonAsciiHost, ZoneId, BadLabel, AmbiguousNumericHost, BadPort,
    ControlCharacter, … */ }
```

The rules are webfetch.md §3.6's, all of them: trim surrounding whitespace; ≤ `MAX_URL_BYTES`,
measured on the input and again on the canonical (percent-encoded) form; `http`/`https` only,
case-insensitive; `//` authority required; any `@` in the authority refused;
any `\` in the authority refused; host not empty, no `%`, ASCII only ("use the xn-- form"), no IPv6
zone id, LDH labels of 1–63 bytes and 253 in total (underscore allowed); **a host whose last label
is numeric must be a strict dotted quad** — *numeric* is all ASCII digits, or `0x`/`0X` followed by
zero or more hex digits; *strict* is what `std::net::Ipv4Addr::from_str` accepts (`127.1`,
`2130706433`, `0x7f.0.0.1`, `0177.0.0.1`, `0x7f000001`, `0x7f.0.0.0x1` refused); port 1–65,535;
spaces, `"`, `<`, `>`, `` ` `` and non-ASCII in path and query percent-encoded (non-ASCII as
UTF-8); any other control character refused; the fragment dropped. Bracketed IPv6 literals parse
through `std::net::Ipv6Addr`; `host_key()` renders them compressed, in brackets. `Host::Name`
holds the normalized name (lowercased, trailing dot removed), so every consumer — the pin key, the
`CONNECT` line, the name rules and the bypass matcher of Task 6b — reads one spelling. *(Hex forms,
the two definitions, the four ASCII characters, the canonical length and the normalized
`Host::Name` amended 2026-10-02, design review, webfetch.md §3.6 and §5.8: `http`'s URI parser
rejects the four characters, so such a URL would pass the gate and fail inside `ureq`.)*

**Tests first:** an accept/refuse table with one row per rule and a reason assertion per refusal;
normalization (`EXAMPLE.com.` → `example.com`, in `host()` as well as `host_key()`;
`[0:0:0:0:0:ffff:7f00:1]` → `[::ffff:127.0.0.1]`); port defaults;
`https://ja.wikipedia.org/wiki/東京` accepted and percent-encoded; a path and a query each holding
`"`, `<`, `>` and a backtick canonicalized with all four encoded (`%22`, `%3C`, `%3E`, `%60`);
`https://x.test/` plus 600 `東`s (1,815 bytes typed, 5,415 encoded) refused as too long; the hex
forms `0x7f000001`, `0x7f.0.0.0x1`, `0X7F.1` and `a.0x` refused; the fragment absent from
`as_string()`; `join()`
against RFC 3986 §5.4's normal and abnormal examples (base `http://a/b/c/d;p?q`), and a join to
`file:///etc/passwd` refused; `host_key()` identical for `http://h/` and `https://h:8443/`. No
network, no filesystem. (Rows added 2026-10-02, design review; Task 5 proves every canonical form
of this table parses as `ureq::http::Uri`, since `ureq` arrives there.) **The scope**
(coordinator ruling R4, 2026-10-02): `pin_scope()` is `h` for `http://h/`, `https://h/` and
`https://h:443/`, `h:8443` for `http://h:8443/` and `https://h:8443/`, `h:443` for `http://h:443/`,
`h:80` for `https://h:80/`, and `[2606:4700::1111]:8443` for that literal on 8443;
`covering_scopes()` is `["h:443", "h"]` for `https://h/` and `["h:8443"]` for `https://h:8443/`;
`covers()` — `https://h/` covers `http://h/x` and not `https://h:8443/`; `http://h:443/` covers
`https://h/` but `https://h/` does not cover `http://h:443/`; `https://h:8443/` covers
`http://h:8443/` and not `https://h/`; no URL covers another host.

**Gate:** `cargo nextest run -p hephaestus-fetch`.

## Task 3: `guard.rs` — the address classifier, and the name rules

**Files:** `crates/fetch/src/guard.rs`. **Depends on:** Task 1. **Parallel with:** Tasks 2, 4, 8.

```rust
pub enum Verdict {
    Public,
    /// `range` is the CIDR text (`"127.0.0.0/8"`), `what` the human name ("a loopback address",
    /// "a cloud metadata endpoint"), `reach` the row's "Through a proxy" column (§5.3).
    Refused { range: &'static str, what: &'static str, reach: Reach },
}
/// Whether a proxy on this machine or its network could connect to the class (webfetch.md
/// §5.8). Read only on a proxied hop; a direct hop refuses every `Refused`, whatever its reach.
pub enum Reach { Local, NotLocal }
/// The only address check in the workspace (Global Constraint 16). Pure.
pub fn classify(ip: IpAddr) -> Verdict;
/// The only name check (webfetch.md §5.9, coordinator ruling R3, 2026-10-02): `Some(what)` —
/// "a cloud metadata name", "a loopback name", "a local-network name", "a single-label name" —
/// for a name every hop must refuse before any lookup, on both routes. `name` is `Host::Name`'s
/// normalized form (Task 2); an IP literal never reaches it. Pure.
pub fn classify_name(name: &str) -> Option<&'static str>;
```

*Amended 2026-10-02, coordinator ruling R3:* the name rules move here from Task 6b's `proxy.rs`,
because they now run on every hop, direct ones included, and `guard.rs` is the one place a
destination is judged. §5.9's table, in its order: `metadata.google.internal` and `metadata.goog`;
`localhost`, every name under `.localhost`, and `localhost.localdomain`; the name itself or any
name under `.local`, `.lan`, `.internal`, `.home.arpa`, `.localdomain`; then any other name with
no dot. Still pure, still no `lib.rs` line: the module is private and Task 6 is its caller.
*Amended 2026-10-02, coordinator ruling R5:* `198.18.0.0/15`'s reach is `Local` (it was
`NotLocal`), so a proxied hop refuses the fake-IP pool too.

webfetch.md §5.3 and §5.4 **as tables in the code**, in the spec's row order, each row carrying
its reach (amended 2026-10-02), so the two can be compared line by line: the IPv4 table; the
embedded-IPv4 table (extract and reclassify; refuse `64:ff9b:1::/48` and `2001::/32` outright);
the IPv6 table; then **refuse every IPv6 address
outside `2000::/3`** by default. `169.254.169.254` and `fd00:ec2::254` are named rows ahead of their
ranges, with `what = "a cloud metadata endpoint"`. Use `u32`/`u128` prefix masks, not standard
library predicates, so every range is visible.

**Tests first:** for every row, the first and last address of the range refused and one address
just outside each end admitted (where outside is public); every embedded form wrapping a refused
address (`::ffff:127.0.0.1`, `::127.0.0.1` as IPv4-compatible, `::ffff:0:a00:1` as SIIT,
`64:ff9b::a00:1`, `2002:7f00:1::`) refused and wrapping a public one (`::ffff:93.184.216.34`,
`64:ff9b::5db8:d822`) admitted; `0.0.0.0`, `255.255.255.255`, `100.100.100.200`,
`192.0.0.192`, `169.254.170.2` refused by name; `3fff::1` and `5f00::1` refused; an address in
`4000::/3` refused by the default; `2606:4700::1111` and `1.1.1.1` admitted. **The reach, row by
row** (added 2026-10-02): `Local` for `0.0.0.0/8`, `10/8`, `100.64/10`, `127/8`, `169.254/16`,
`172.16/12`, `192.0.0.0/24`, `192.168/16`, benchmarking `198.18/15` (`198.18.0.5`, coordinator
ruling R5, 2026-10-02 — it was `NotLocal`), `::`, `::1`, `fe80::/10`, `fec0::/10`, `fc00::/7`,
`64:ff9b:1::/48` and both metadata rows; `NotLocal` for the documentation, multicast, reserved,
`192.88.99/24`, discard, `2001::/23` (Teredo `2001::1` among them),
SRv6 and default-deny rows; an embedded form takes the reach of its IPv4 (`::ffff:10.0.0.1` and
`::ffff:198.18.0.1` → `Local`, `::ffff:192.0.2.1` → `NotLocal`). **The names** (coordinator ruling
R3): each metadata name; `localhost`, `a.localhost` and `localhost.localdomain` → "a loopback
name"; for each of `local`, `lan`, `internal`, `home.arpa` and `localdomain`, the name itself and
`x.` + it → "a local-network name"; `intranet` → "a single-label name"; `metadata.google.internal`
→ the metadata `what`, not the `.internal` one (the order); `a.test`, `example.com`,
`localhost.example`, and the label-boundary cases `a.notlocal` and `a.internals` → `None`.

**Gate:** `cargo nextest run -p hephaestus-fetch`.

**Done when:** every row of webfetch.md §5.3 and §5.4 has a test that names it, including its
reach, and every rule of §5.9 has one too.

## Task 4: `html.rs` — the converter

**Files:** `crates/fetch/src/html.rs`. **Depends on:** Task 1. **Parallel with:** Tasks 2, 3, 8.

```rust
pub struct Converted {
    pub text: String,
    /// The converter stopped because it produced more than `budget` bytes.
    pub truncated: bool,
}
/// HTML -> markdown (webfetch.md §8). Total, linear, no recursion. `link` resolves an `href`
/// to the absolute URL to print, or `None` to print only the anchor text — Task 6 builds it on
/// `FetchUrl::join`, which keeps this module independent of `url.rs`.
pub fn to_markdown(html: &str, budget: usize, link: &dyn Fn(&str) -> Option<String>) -> Converted;
```

Implement webfetch.md §8 exactly: a single-pass tokenizer (data, tags with quoted and unquoted
attributes, comments, `<!…>` and `<?…>` as bogus comments, raw-text `script`/`style` skipped to
the matching case-insensitive end tag); an explicit element stack capped at `MAX_OPEN_ELEMENTS`;
the dropped subtrees and the four hidden-element forms (deepseek's `removeNonVisibleContent` list,
`!important` included); `<title>` emitted as a first line `Title: …`; §8's mapping table; whitespace
collapsing outside `pre`; numeric entities fully and a table of about forty named ones, unknown
names left as written, U+00A0 as a space; the recovery rules (end tag pops to the nearest match or
is ignored; a block start closes an open `p`; an `li` closes an open `li` at its depth; void
elements never pushed; an unclosed hidden element hides the rest); control characters removed
except tab and newline.

**Tests first:** each mapping row; each dropped element with a sentinel word inside that must not
appear in the output; each hidden form, likewise; `<script>var s = "</div><p>x";</script>` leaves
no `x`; a `>` inside an attribute value; malformed nesting (`<p><div>a</p>b`); the entity table and
an invalid numeric entity → U+FFFD; 600 nested `div`s do not overflow and the text survives; a
5,000,000-byte input finishes (assert completion, not a time); a budget of 100 stops early with
`truncated` set; a link the closure rejects prints only its text; a `javascript:` href never
printed.

**Gate:** `cargo nextest run -p hephaestus-fetch`.

## Task 5: one pinned hop — `resolve.rs`, `http.rs`, and the test server

**Files:** `crates/fetch/src/resolve.rs`, `crates/fetch/src/http.rs`,
`crates/fetch/src/testserver.rs` (stubbed by Task 1 and declared `#[cfg(test)]` in `lib.rs`; this
task fills it and does not touch `lib.rs` — amended 2026-10-02, Task 1 close-out),
`crates/fetch/Cargo.toml` (`ureq = "3.4"`). **Depends on:** Tasks 2, 3.

`resolve.rs`:

```rust
pub(crate) enum Resolver { System, #[cfg(test)] Table(Vec<(String, Vec<IpAddr>)>) }
pub(crate) enum Allowance { PublicOnly, #[cfg(test)] TestServer(SocketAddr) }

/// webfetch.md §5.2: resolve once (a literal resolves to itself), classify every address with
/// `guard::classify`, and refuse the whole set if any one is refused. At most
/// `MAX_RESOLVED_ADDRS`, deduplicated, in resolver order. `System` runs `ToSocketAddrs` on a
/// helper thread and waits with `recv_timeout(deadline - now)`.
pub(crate) fn resolve_and_vet(host: &Host, port: u16, deadline: Instant, resolver: &Resolver,
    allowance: &Allowance) -> Result<Vec<SocketAddr>, HopError>;
```

`Allowance::TestServer(addr)` admits exactly `addr` — the same IP **and** port — and sends every
other address through `guard::classify` unchanged (Global Constraint 16).

**Classify every address the resolver returned, then keep the first `MAX_RESOLVED_ADDRS`** —
never `take(16)` before classifying, the way `ureq`'s own resolver does (amended 2026-10-02,
design review, webfetch.md §5.5: a 17th answer would escape the whole-set rule). The
`#[cfg(test)]` `Table` resolver records every lookup it answers — Task 6's "once per hop" and Task
6b's "no lookup recorded" read that record — and may delay a named answer, for Task 6b's slow
lookup. **A name listed twice answers its first entry on its first lookup and its second on every
later one** (coordinator ruling R4, 2026-10-02): DNS rebinding between hops, which Task 6's
re-vetting test now needs, since a redirect that changes the port is no longer followed. The type
is unchanged.

`http.rs`:

```rust
/// Answers a lookup for `host` with exactly `addrs`; refuses any other host (webfetch.md §5.5).
pub(crate) struct PinnedResolver { host: String, addrs: Vec<SocketAddr> }
impl ureq::unversioned::resolver::Resolver for PinnedResolver { … }

/// The one function that builds the agent's config (Global Constraint 17). `proxy` is `None`
/// on every hop Task 5 builds; Task 6b passes the route's endpoint on a proxied hop.
pub(crate) fn agent_config(remaining: Duration, proxy: Option<ureq::Proxy>) -> ureq::config::Config;

/// One GET to `url` over the vetted `addrs`, through a fresh `Agent`. Returns status, headers
/// and an unread body; never follows a redirect.
pub(crate) fn send(url: &FetchUrl, addrs: Vec<SocketAddr>, deadline: Instant)
    -> Result<http::Response<ureq::Body>, HopError>;

/// Reads at most `cap + 1` decoded bytes; reports whether more remained.
/// (Amended, R1 fix C, 2026-10-02: out of at most `cap + 1` bytes on the wire too; either count
/// passing the cap ends the read with what was decoded and `more` set, webfetch.md §3.5.)
pub(crate) fn read_capped(body: &mut ureq::Body, cap: usize) -> Result<(Vec<u8>, bool), HopError>;
```

The headers are webfetch.md §3.6's: `User-Agent` built from `env!("CARGO_PKG_VERSION")` and
`env!("CARGO_PKG_REPOSITORY")`, the `Accept` string verbatim, nothing else beyond `ureq`'s own
`Host` and `Accept-Encoding`. `HopError` distinguishes DNS, blocked address (carrying the address
and the verdict), connect, TLS, timeout and protocol failures.

*(As built, recorded R1 review, 2026-10-02.)* `send` builds its `Agent` with this file's own
connector chain, not `DefaultConnector` — `ConnectProxyConnector`, `TcpConnector`,
`DeadlineConnector`, `RustlsConnector` — through `send_through(url, config, resolver, deadline)`,
which Task 6b's `send_via_proxy` and the resolver-wrapping tests share and which refuses a proxy
that is not `http` or `https` before any `Agent` exists (webfetch.md §5.5, "The connector chain";
Global Constraint 17). `HopError` lives in `resolve.rs`, and a TLS failure, which arrives as an
`Io` error of kind `InvalidData` before the response head, is classified `Tls`.

`testserver.rs`: a `TcpListener` on `127.0.0.1:0` and a thread serving a script — per request
path: a status, headers, body chunks, optional delays between chunks — recording every accepted
connection and every request head, so tests can assert what reached it and what did not.

**Tests first:** the config test, for a direct hop (`proxy()` is `None` — never the default
`Proxy::try_from_env()`, so the test sets no variable and asserts `None` whatever the machine has
— `max_redirects()` is 0, `http_status_as_error()` is false, a global timeout is set); the
resolver answers its host and refuses another, and answers an IPv6-literal host spelled the way
`ureq` asks for it, brackets included (`http`'s `Authority::host()` keeps them,
`http-1.5.0/src/uri/authority.rs:435-440`; a pure call, no socket — added 2026-10-02, design
review); a table answer `[93.184.216.34, 127.0.0.1]` is refused as a whole and the test server
sees no connection, and so is sixteen public addresses
followed by `127.0.0.1`; a name listed twice in the table answers its two entries in order, the
second repeating (coordinator ruling R4, 2026-10-02); every canonical form of Task 2's accept table parses as
`ureq::http::Uri` (both added 2026-10-02, design review); the production classifier refuses
`127.0.0.1` on a second listener's port while the allowance admits the test server's own; a
`302` comes back as a response, not followed; the request head carries the user agent and
`Accept`, no `Cookie`, no `Authorization`;
`read_capped` stops at the cap on a body larger than it, and on a gzip body it counts **decoded**
bytes (and, R1 fix C, 2026-10-02, **wire** bytes: a gzip body of empty blocks stops at `cap + 1` on
the wire); a server that stalls after the head runs into the deadline.

**Gate:** `cargo nextest run -p hephaestus-fetch`; `python3 scripts/check_boundaries.py`;
`grep -c tokio` over `cargo tree -p hephaestus-fetch -e normal` is 0.

## Task 6: `fetch.rs` — the loop, the content gate, the public surface

**Files:** `crates/fetch/src/fetch.rs`, `crates/fetch/src/lib.rs` (the public `pub use` lines
only). **Depends on:** Tasks 4, 5.

```rust
pub struct Fetcher { /* resolver: Resolver, allowance: Allowance, timeout: Duration */ }
impl Fetcher {
    /// The only constructor outside this crate's own tests: system DNS, public addresses only,
    /// `FETCH_TIMEOUT` (webfetch.md §7.7).
    pub fn new() -> Self;
    #[cfg(test)]
    pub(crate) fn for_tests(names: Vec<(String, Vec<IpAddr>)>, server: SocketAddr,
        timeout: Duration) -> Self;
    /// The whole call: hops, content gate, decoding, conversion, the text cap.
    pub fn fetch(&self, url: &FetchUrl, max_text_bytes: usize) -> Fetched;
}

pub enum Fetched {
    Page { requested: FetchUrl, url: FetchUrl, status: u16, content_type: String,
        converted: bool, received_bytes: u64, text: String, truncated: bool },
    Status { url: FetchUrl, status: u16, reason: String, text: String, truncated: bool },
    Redirected { from: FetchUrl, to: FetchUrl, status: u16 },
    BadRedirect { from: FetchUrl, location: String, reason: String },
    /// `proxied`: refused by the local-answer check of a proxied hop (webfetch.md §5.8).
    Blocked { host: String, address: IpAddr, range: &'static str, what: &'static str,
        proxied: bool },
    /// A name rule (§5.9), on either route; nothing was looked up or sent.
    NameRefused { host: String, what: &'static str },
    Binary { content_type: String },
    TooLarge { declared: u64 },
    UnsupportedCharset { charset: String },
    TooManyRedirects { last: FetchUrl },
    /// An unusable proxy configuration (§5.8); nothing was sent.
    BadProxy { source: String, reason: String },
    Dns { host: String, detail: String },
    /// `via`: the proxy, displayed as `host:port (source)`, when the hop went through one.
    Connect { detail: String, via: Option<String> },
    /// The proxy answered `CONNECT` with something other than 200.
    ProxyRefused { via: String, detail: String },
    Tls { detail: String, via: Option<String> },
    Timeout { after: Duration, via: Option<String> },
    Protocol { detail: String, via: Option<String> },
}
```

**The enum is defined whole here, in its final shape** (amended 2026-10-02), so Task 6b adds
behaviour and no variant: Task 6 produces only the direct-path outcomes, with `proxied: false` and
`via: None` — `NameRefused` among them since coordinator ruling R3 (2026-10-02); `BadProxy` and
`ProxyRefused` are produced from Task 6b on. Nothing outside the crate matches `Fetched` until
Task 11.

The loop is webfetch.md §4: one deadline for the whole call; **every hop first meets
`guard::classify_name` when its host is a name** — `Some(what)` → `NameRefused`, before any
lookup (coordinator ruling R3, 2026-10-02, webfetch.md §5.9); 301/302/303/307/308 with a
`Location` are redirects; `from.join(location)` (a refusal is `BadRedirect`);
`requested.covers(&next)` — always the URL asked for, never the previous hop — → resolve and vet
again and continue, counting against `MAX_REDIRECTS` (`TooManyRedirects` past it); anything else,
another host or a port the approval does not cover, → `Redirected`, with no request to it.
*(Amended 2026-10-02, coordinator ruling R4: the test was `same_host`, which followed a pinned
host to any port.)* Then the content gate of §3.4, **from the
headers, before reading the body**: binary types → `Binary`; a declared `Content-Length` over
`MAX_BODY_BYTES` → `TooLarge`; then `read_capped(MAX_BODY_BYTES)` *(the cap counts **decoded**
bytes, and the **wire**, still compressed, is capped at the same number too: amended R1 fix C,
2026-10-02, because a gzip stream of empty blocks decodes to nothing however long it runs; a hit of
either cap is a cut, flagged page, never a refusal, webfetch.md §3.5)*; the NUL sniff over
`BINARY_SNIFF_BYTES`; the charset rules (UTF-8 lossy; a Windows-1252 table for the four
Latin-1/1252 labels; anything else `UnsupportedCharset`); BOM and control-character removal; HTML
through `html::to_markdown` with a link closure built on `join` and `MAX_LINK_URL_BYTES`; other text
cut to `max_text_bytes` at a line boundary in the second half of the budget, else at a character
boundary (jcode's `truncate_output`). The text of a non-2xx status goes through the same path into
`Status`. `received_bytes` is the decoded body length read.

*(As built, recorded R1 review, 2026-10-02 — webfetch.md §3.3, §3.4 and §4 carry each point.)*
The charset is refused **from the headers, with the type and the length, before `read_capped`** —
not after the NUL sniff as the sentence above orders it — so a UTF-16 page reports its charset,
not "binary". The gate runs on every final response, a non-2xx one included. The redirect rules
are one pure `redirect()` tested directly; `TooManyRedirects.last` is the last URL requested, and
a missing, empty or unparsable `Location` is `BadRedirect`. `Page.content_type` is the essence, an
untyped body is sniffed as `text/html` or `text/plain`, and an untyped binary body is
`application/octet-stream`. `Status.reason` is the code's canonical phrase. A `ProxyRefused` on a
direct hop maps to `Protocol`. The public surface is `pub use fetch::{Fetched, Fetcher}` beside
Task 2's and Task 6b's lines.

**Tests first**, all against the test server: an `http` → `https`-shaped same-host redirect chain
of two followed and `requested`/`url` reported; a cross-host redirect (`a.test` → `b.test`, both
resolving to the server) returned as `Redirected` with **no** request for `b.test` recorded; six
redirects → `TooManyRedirects`; `Location: file:///etc/passwd` → `BadRedirect` — every chain on the
test server's one port, inside one scope; a same-host redirect to a second listener's port →
`Redirected`, and that listener accepted zero connections (R4); a same-host, same-port hop whose
second resolution is refused → `Blocked`: the table lists `a.test` twice, the test server's
`127.0.0.1` first and `127.0.0.2` second, so the second hop meets a loopback address the
allowance does not admit — DNS rebinding between hops (*rewritten 2026-10-02, coordinator ruling
R4*: as first written the redirect changed the port to make one static answer refused on the
second hop, and a port change is no longer followed); every name rule of §5.9 on a direct hop →
`NameRefused`, no lookup recorded, no connection (R3); `image/png` → `Binary` with
the body never read (an 8 MB body, larger than the socket buffers, so the server records an
unfinished write); `Content-Length: 6000000` → `TooLarge` likewise;
an undeclared 6 MB `text/plain` body → `Page` with `truncated`; a NUL in `text/plain` → `Binary`;
`charset=windows-1252` with `0x93`/`0x94` → curly quotes; `charset=shift_jis` →
`UnsupportedCharset`; HTML with a hidden `div` → the sentinel absent; a 404 with an HTML body →
`Status` with converted text; a slow drip → `Timeout` inside the budget. And the boundary that
proves the whole crate: `Fetcher::new()` against a live loopback listener → `Blocked`, the listener
accepted zero connections.

**Gate:** `cargo nextest run -p hephaestus-fetch`; `cargo clippy -p hephaestus-fetch --all-targets -- -D warnings`.

## Task 6b: the proxied hop (added 2026-10-02, webfetch.md §5.8)

**Files:** `crates/fetch/src/proxy.rs` (stubbed by Task 1), `crates/fetch/src/resolve.rs`,
`crates/fetch/src/http.rs`, `crates/fetch/src/fetch.rs`, `crates/fetch/src/testserver.rs`,
`crates/fetch/src/lib.rs` (`pub use` lines only). **Depends on:** Task 6 (and Task 3's reach
column). **Exclusive:** the only agent in `crates/fetch`.

The user's ruling, verbatim: *"Fetch reads HTTPS_PROXY, and if that is unset it falls back to the
macOS system proxy. The fallback matters because the Mac app, opened from the Dock, doesn't see
~/.zshrc. Each target host is still resolved first, and local or private addresses are blocked. A
proxy does its own DNS lookup, so through it that check is weaker. The docs will say so."* This
task builds the fetch crate's half; Task 12b builds `cli`'s.

**The public surface** — webfetch.md §5.8's seam, exactly:

```rust
pub trait ProxySource: Send + Sync {
    /// Asked once per `Fetcher::fetch` call, before the first hop, bounded by `deadline`.
    fn settings(&self, deadline: Instant) -> ProxySettings;
}
pub struct ProxySettings { pub https: SchemeProxy, pub http: SchemeProxy,
    pub bypass: Vec<String>, pub bypass_simple_hostnames: bool }
pub enum SchemeProxy { Direct, Via(ProxyEndpoint), Unusable { source: String, reason: String } }
pub struct ProxyEndpoint { pub url: String, pub source: String }

impl Fetcher {
    /// A builder, not a constructor: it touches neither `Resolver` nor `Allowance` (§7.7).
    pub fn with_proxy_source(self, source: Arc<dyn ProxySource>) -> Self;
}
```

`ProxySettings::default()` is `Direct` for both schemes with an empty bypass list, and a `Fetcher`
with no source behaves exactly as Task 6 left it.

**`proxy.rs`** (private items, pure, no IO):
- `fn route(url: &FetchUrl, settings: &ProxySettings) -> Route`, where
  `Route::{Direct, Proxied(Endpoint), Unusable { source, reason }}` — the scheme picks the
  `SchemeProxy`, and the bypass list and `bypass_simple_hostnames` send a matching host `Direct`
  first. Matching is §5.8's list: split on `,`, trim, lowercase, strip a trailing `.`; `*`; a
  leading `*.` or `.` removed, then the host itself or any name under it; an IP entry, bracketed or
  not, matches that literal; an address range is ignored; a dotless name with
  `bypass_simple_hostnames`. (Since coordinator ruling R3, 2026-10-02, that last rule changes no
  outcome — a dotless name is `NameRefused` before `route()` is called — but it is still built and
  tested, so the route mirrors the system's own settings; webfetch.md §5.8.)
- `fn endpoint(e: &ProxyEndpoint) -> Result<Endpoint, String>` — `ureq::Proxy::new(&e.url)`, then
  `matches!(proxy.protocol(), ProxyProtocol::Http | ProxyProtocol::Https)` (the one test on a
  foreign `#[non_exhaustive]` enum; Global Constraint 9 is about this plan's own sets), else the
  `socks*` refusal; `Endpoint { proxy: ureq::Proxy, host: String, port: u16, display: String }`
  with `display = "{host}:{port} ({source})"`, never the userinfo.
- ~~`fn refused_name(host: &str) -> Option<&'static str>`~~ — **moved to Task 3 as
  `guard::classify_name`** (coordinator ruling R3, 2026-10-02): the name rules now run on every
  hop, so they live with the classifier and Task 6 applies them; this task keeps them ahead of the
  route. `route()`'s bypass matching, like `classify_name`, takes the normalized `Host::Name` of
  Task 2 — lowercased, trailing dot removed — never the model's spelling (amended 2026-10-02,
  design review: `LOCALHOST` and `metadata.google.internal.` must meet their rules).

**`resolve.rs`:** `fn precheck_proxied(host: &str, port: u16, deadline: Instant, resolver:
&Resolver) -> Result<(), HopError>` — resolve best-effort within
`min(deadline, now + PROXIED_PRECHECK_TIMEOUT)`; refuse (`Blocked { proxied: true }`) if any answer
classifies `Refused { reach: Reach::Local, .. }` — any of every answer returned, never only the
first 16 (amended 2026-10-02, design review); ignore `NotLocal` answers; a failed or late
lookup returns `Ok(())`. And `fn resolve_proxy_host(..)`: the system resolver, within the budget,
**unclassified** (Global Constraint 25), at most `MAX_RESOLVED_ADDRS`. The `Allowance` is not
consulted on either.

**`http.rs`:** `send_via_proxy(url: &FetchUrl, endpoint: &Endpoint, proxy_addrs: Vec<SocketAddr>,
deadline: Instant)` beside Task 5's `send`, building the agent with
`agent_config(remaining, Some(endpoint.proxy.clone()))` and a `PinnedResolver` pinned to
`endpoint.host` with `proxy_addrs`. Every connect-phase failure on this path names the proxy
(`via: Some(endpoint.display)`); `ureq::Error::ConnectProxyFailed(text)` becomes `ProxyRefused`.

**`fetch.rs`:** the call asks the source once, before the first hop, inside the budget. Each hop:
Task 6's name rules first, unchanged and still ahead of everything (coordinator ruling R3,
2026-10-02); then `route()`; `Direct` → Task 6's path, unchanged; `Unusable` → `BadProxy`;
`Proxied` → an IP-literal target meets `guard::classify` in full (any `Refused` refuses, whatever
its reach), a name — already past the name rules — meets `precheck_proxied`, then
`resolve_proxy_host`, then `send_via_proxy`. A
failed proxied hop returns its failure; it never tries `Direct` (Global Constraint 24). Redirects
re-route per hop, and are followed only when Task 6's `requested.covers(&next)` holds (§4).

**`testserver.rs`:** a loopback fake `CONNECT` proxy — accepts, records each connection and the
request head, answers with a scripted status, and after a `200` reads the inner request and serves
a scripted response itself (the tests use `http://` targets, so no TLS is needed inside the tunnel).

**Tests first** — webfetch.md §11's Layer 1b′ list, one test each, plus the pure tables of Layer
1's route bullet. **In every test that expects the `CONNECT` to go out, the target's table answer
is absent, `NotLocal` or public** (`2001::1`, `192.0.2.5`, `185.45.5.35`): the precheck never
consults the `Allowance`, so the `a.test → 127.0.0.1` answer Task 6's direct tests use would
refuse the hop before the proxy is asked (added 2026-10-02, design review). *(`198.18.0.5` was the
example until coordinator ruling R5, 2026-10-02, made it a `Local` answer that refuses.)*
1. the head is `CONNECT a.test:80 HTTP/1.1` with `Host: a.test:80`, the inner request is origin
   form, and the page comes back as `Page`;
2. a recording wrapper around the `PinnedResolver` sees the proxy's host only, never `a.test`;
3. `a.test` → table `[127.0.0.1]` → `Blocked { proxied: true }`, zero proxy connections; and
   `a.test` → `[198.18.0.5]`, the fake-IP pool, likewise (R5);
4. `http://10.0.0.1/` → `Blocked`, zero proxy connections;
5. `[2001::1, 185.45.5.35]` — the poisoned pair measured for `www.google.com` → `Page` through the
   proxy, `Blocked` with no proxy configured (the set held `198.18.0.5` until R5);
6. `bypass: ["a.test"]` → direct under §5.2: `Blocked` for a loopback answer, `Page` for the
   allowance's own test server, zero proxy connections either way;
7. every name rule → `NameRefused`, no lookup recorded, zero proxy connections — each also spelled
   in upper case and with a trailing dot (`LOCALHOST`, `metadata.google.internal.`) — the same
   rules Task 6 proves on a direct hop, here with a proxy configured (R3); and an answer
   of sixteen public addresses followed by `127.0.0.1` → `Blocked { proxied: true }`, zero proxy
   connections (both added 2026-10-02, design review);
8. a name missing from the table, and one whose lookup outlasts a scaled-down precheck bound →
   the `CONNECT` goes out;
9. a proxy port bound then closed → `Connect { via: Some(..) }` naming `127.0.0.1:<port>` and the
   source, and the target server saw zero connections;
10. `403` to `CONNECT` → `ProxyRefused`; `SchemeProxy::Unusable` and `socks5://`, `socks5h://`,
    `socks4://`, `ftp://` endpoints → `BadProxy`, nothing sent;
11. `http://user:secret@127.0.0.1:<port>` → the proxy receives `Proxy-Authorization`, and `secret`
    is in no `Fetched` string;
12. a same-host `http` → `https` redirect changes route — **`http` `Via` the fake proxy, `https`
    `Direct`**, and `a.test` → `[2001::1]` in the table: the first hop goes out as
    `CONNECT a.test:80`, its scripted `302 Location: https://a.test/` is followed, and the second
    hop takes the direct route, where the same answer is refused (`Blocked { proxied: false }`);
    the proxy recorded exactly one `CONNECT`. *(Rewritten 2026-10-02, design review: as first
    written — `http` direct, `https` via the proxy — the test could not pass. A same-host redirect
    keeps the name, so one table answer had to be the allowance's loopback test server for the
    direct hop and a non-local address for the proxied hop's precheck at once.)*
13. the proxied config: `proxy()` is the endpoint, `resolve_target()` false, `is_no_proxy(target)`
    false.

**Gate:** `cargo nextest run -p hephaestus-fetch`; `cargo clippy -p hephaestus-fetch --all-targets
-- -D warnings`; `cargo tree -p hephaestus-fetch -e normal` has zero `tokio`;
`cargo tree -e features -i ureq` shows no `socks-proxy`.

**Done when:** all thirteen pass; every Task 5 and Task 6 test passes unedited; each row of §5.8's
"How `ureq` 3.4.0 does it" table is pinned by one of tests 1, 2 and 13.

---

# Part II — the policy (no tool exists yet)

## Task 7: `core` — `WebApprovals`, the policy arm, the Plan text cell

**Files:** `crates/core/src/web_approvals.rs` (new), `crates/core/src/policy.rs`,
`crates/core/src/lib.rs`, `crates/core/src/step.rs` (one test). **Depends on:** nothing.
**Exclusive:** the only agent on `policy.rs` (the execution model's one-agent rule).

`web_approvals.rs`, exactly webfetch.md §6.2's trait and enum, modelled on `mcp_approvals.rs`:

```rust
pub trait WebApprovals: Send + Sync {
    fn status(&self, url: &str) -> WebApproval;
}
pub enum WebApproval {
    Pinned,
    /// `scope`: what "Allow always" would pin — `example.com`, or `example.com:8443` for a
    /// non-default port (webfetch.md §6.3).
    Unpinned { scope: String, summary: String },
    Malformed { reason: String },
}
```

*Amended 2026-10-02, coordinator ruling R4:* `Unpinned`'s first field is `scope`, not `host` — the
pin key now carries a non-default port, and a field named `host` holding `example.com:8443` would
mislead the next reader.

`policy.rs`:

- `pub const WEBFETCH_TOOL_NAME: &str = "webfetch";` beside `MCP_CALL_TOOL_NAME`.
- `AllowlistPolicy` gains a private `web_approvals: Option<Arc<dyn WebApprovals>>`, `None` in
  `v1()`, set by `pub fn with_web_approvals(self, approvals: Arc<dyn WebApprovals>) -> Self` — the
  `with_mcp_approvals` shape, so every existing `v1()` site compiles unchanged.
- `decide` gains a `webfetch` arm **before** the `call.name != BASH_TOOL_NAME` early return,
  implementing §6.2's table: no string `url` → `Allow`; no approvals → `Ask { "no web approvals
  store is wired for this session" }`; `Malformed` → `Allow`; `Pinned` → `Allow`;
  `Unpinned { summary, .. }` → `Ask { summary }`. The match on `WebApproval` is exhaustive.
- `pub fn plan_fetch_denial(summary: &str) -> String`, beside `plan_denial`, returning webfetch.md
  §6.5's text with `summary` spliced in verbatim — including its "on the ports they were approved
  for" (coordinator ruling R4, 2026-10-02).
- `ModePolicy::decide`'s Plan match gains one arm **after** the two `Allow` arms and **before** the
  `_` arm: `PolicyDecision::Ask { summary } if call.name == WEBFETCH_TOOL_NAME =>
  PolicyDecision::Deny { reason: plan_fetch_denial(&summary) }`. Its doc comment says why
  (§6.5: `plan_denial`'s "may not change the world" is false for a fetch and discards the host).
- `MUTATING_TOOLS` is **not** edited. The partition test's read-only list is **not** edited here
  — the catalog does not contain `webfetch` until Task 13, and the test's count assertion would
  fail. Task 13 makes that edit.

`lib.rs` re-exports `WebApprovals`, `WebApproval`, `WEBFETCH_TOOL_NAME`, `plan_fetch_denial`.

**Tests first:** §6.2's table, one test per row, over a stub `WebApprovals` (including one that
records calls, proving `status` is never called when `url` is missing and never called with
approvals unwired); `bash`, `mcp_*`, `write`/`edit` decisions unaffected by wiring web approvals;
Plan over a stub inner `Ask` for `webfetch` → `Deny` whose reason contains "plan mode", the summary
verbatim — both of §6.5's summary forms, the `:8443` one included — "on the ports they were
approved for", and "not the model"; Plan over an inner `Ask` for `bash` still gives exactly
`plan_denial("bash")`; Plan over inner `Allow` for `webfetch` → `Allow`; Ask is identity for
`webfetch`; Auto over inner `Ask` for `webfetch` stays `Ask` even with the sandbox enforced;
`NoAsk` over an `Unpinned` → `Deny` containing the summary. In `step.rs`:
`speculation_safe_is_false_for_webfetch`, beside the existing one for `task`.

**Gate:** `cargo nextest run -p hephaestus-core`; `cargo nextest run -p hephaestus-server` (it
builds `AllowlistPolicy` and `ModePolicy` stacks).

---

# Part III — the seam and the tool (unadvertised)

## Task 8: `tools` — the `WebOperations` seam, `ToolContext.web`, `Agent::set_web`

**Files:** `crates/tools/src/web.rs` (new), `crates/tools/src/tool.rs`, `crates/tools/src/lib.rs`,
`crates/tools/src/testutil.rs`, `crates/tools/src/catalog.rs` (one test literal),
`crates/tools/src/tools/bash.rs` (two test literals), `crates/core/src/turn.rs`,
`crates/core/src/step.rs` (one test helper), `crates/core/src/eviction.rs` (one test helper),
`crates/core/src/lib.rs`. **Depends on:** Task 7 (it shares `core/src/lib.rs` and `step.rs`).

`web.rs` defines webfetch.md §7.5's trait and `NoWeb`, and the outcome types the tool words:

```rust
pub trait WebOperations: Send + Sync {
    fn fetch(&self, url: &str, max_text_bytes: usize) -> WebOutcome;
}
pub struct NoWeb;   // fetch -> WebOutcome::Refused(WebRefusal::NotConfigured)

pub enum WebOutcome {
    Page(WebPage),
    Status(WebStatus),
    Redirected { from: String, to: String, status: u16 },
    Refused(WebRefusal),
    Failed(WebFailure),
}
pub struct WebPage { pub requested: String, pub url: String, pub host: String, pub status: u16,
    pub content_type: String, pub converted: bool, pub received_bytes: u64, pub text: String,
    pub truncated: bool }
pub struct WebStatus { pub url: String, pub host: String, pub status: u16, pub reason: String,
    pub text: String, pub truncated: bool }
pub enum WebRefusal {
    InvalidUrl { reason: String },
    BadRedirect { from: String, location: String, reason: String },
    /// `proxied`: refused by a proxied hop's local-answer check (webfetch.md §5.8).
    BlockedAddress { host: String, address: String, range: String, what: String, proxied: bool },
    /// A name rule (§5.9), on either route (coordinator ruling R3, 2026-10-02; it was a proxied
    /// hop's only).
    BlockedName { host: String, what: String },
    Binary { content_type: String },
    TooLarge { declared: u64, limit: u64 },
    UnsupportedCharset { charset: String },
    TooManyRedirects { limit: u32, last: String },
    /// An unusable proxy configuration (§5.8); nothing was sent.
    BadProxy { source: String, reason: String },
    NotConfigured,
}
pub enum WebFailure {
    Dns { host: String, detail: String },
    /// `via`: "127.0.0.1:9090 (macOS system proxy)" when the hop went through a proxy.
    Connect { detail: String, via: Option<String> },
    /// The proxy refused the tunnel.
    ProxyRefused { via: String, detail: String },
    Tls { detail: String, via: Option<String> },
    Timeout { after_ms: u64, via: Option<String> },
    Protocol { detail: String, via: Option<String> },
}
```

The proxy fields and variants (amended 2026-10-02) are in the types from this task on, so Tasks 9
and 11 match the final shape once; until Task 6b nothing produces them.

`tools` gains **no** dependency: these are plain structs over `String`s and integers. The module
doc says, as `mcp.rs`'s does, that the real implementation lives in `crates/fetch` and the
`WebOperations` impl over it in `server`, and that this crate never names either.

`ToolContext` gains `pub web: &'a dyn WebOperations`, documented like `mcp`. **The eight forced
sites** (webfetch.md §10): `core/src/turn.rs` (production — `web: self.web.unwrap_or(&NoWeb)`),
`core/src/step.rs`, `core/src/eviction.rs`, `tools/src/catalog.rs`, `tools/src/testutil.rs` (two),
`tools/src/tools/bash.rs` (two). `testutil.rs` gains a `static NO_WEB: NoWeb`, a
`ctx_with_web(fs, web)` beside `ctx_with_mcp`, and a `RecordingWeb` double (records each
`(url, max_text_bytes)`, returns a scripted `WebOutcome`).

`Agent` gains `web: Option<&'a dyn WebOperations>` and `pub fn set_web(&mut self, web: &'a dyn
WebOperations)`, doc-commented with `set_mcp`'s recorded reason verbatim. `core/src/lib.rs`
re-exports `WebOperations`, `NoWeb` and the outcome types (the `McpOperations` precedent:
`server` reaches `tools` items through `core`).

**Tests first:** `NoWeb` answers `NotConfigured`; an `Agent` that never calls `set_web` hands its
tools `NoWeb` (a `core` test through a recording tool); `crate_source_never_names_the_fetch_crate`
in `tools`, reading `src/` the way `mcp.rs`'s test reads it for `hephaestus_mcp`.

**Gate:** `cargo nextest run -p hephaestus-tools`; `cargo nextest run -p hephaestus-core`.

## Task 8b: `tools` — `neutralize_special_tokens` and `strip_tag_characters` (added 2026-10-02, webfetch.md §3.7)

**Files:** `crates/tools/src/special_tokens.rs` (new), `crates/tools/src/lib.rs` (one `mod` line,
one `pub use` line). **Depends on:** Task 8 (it shares `lib.rs`). **Parallel with:** Tasks 5 and
10.

The user's ruling, verbatim: *"Fetched pages are the main source of these injections. So escape the
tokens in fetch output now, and file a follow-up for all tool output (bash, read). openclaw does this
in its fetch tool."* This task builds the shared functions; Task 9 applies them to `webfetch`; F1
(After Task 18) is the follow-up. **Coordinator rulings R1 and R2 (2026-10-02)** add a second
table to the same scan — the installed Qwen template's framing tags, matched
ASCII-case-insensitively — and a second function that removes Unicode tag characters, both here so
F1 inherits them (webfetch.md §3.4, §3.7).

```rust
/// openclaw's `LLM_SPECIAL_TOKEN_LITERALS`, verbatim (webfetch.md §3.7). PROVENANCE comment:
/// openclaw `src/security/external-content.ts:113-142`.
pub const SPECIAL_TOKEN_LITERALS: &[&str] = &[ /* the 22 spellings of §3.7's table */ ];
/// openclaw's `SPECIAL_TOKEN_REPLACEMENT` (`external-content.ts:111`).
pub const SPECIAL_TOKEN_REPLACEMENT: &str = "[REMOVED_SPECIAL_TOKEN]";
/// The plain-text framing tags of the installed Qwen template (webfetch.md §3.7's third table;
/// coordinator ruling R1, 2026-10-02), matched ASCII-case-insensitively. PROVENANCE comment: the
/// `chat_template` of `qwen3.8:27b-mlx`'s `tokenizer_config.json` (blob `sha256-5a205aa7…`; `ollama
/// show qwen3.8:27b-mlx --template` prints `{{ .Prompt }}`, so this template is the one that
/// renders), and `added_tokens_decoder` 248058, 248059, 248066–248069 for the first six.
pub const TEMPLATE_FRAMING_TAGS: &[&str] = &[
    "<tool_response>", "</tool_response>", "<tool_call>", "</tool_call>", "<think>", "</think>",
    "<tools>", "</tools>", "<function=", "</function>", "<parameter=", "</parameter>",
    "<IMPORTANT>", "</IMPORTANT>",
];
/// Unicode's Tags block (webfetch.md §3.4; coordinator ruling R2, 2026-10-02). PROVENANCE comment:
/// openclaw `src/infra/unicode-visibility.ts:1-7` (applied to fetched text,
/// `src/agents/tools/web-fetch-utils.ts:660-675`); hermes `tools/ansi_strip.py:45-62`.
pub const TAG_CHARACTERS: std::ops::RangeInclusive<char> = '\u{E0000}'..='\u{E007F}';
/// Replaces every special-token spelling — the literals, and
/// `<|reserved_special_token_<digits>|>` matched by hand — and, since R1, every framing tag in
/// any ASCII letter case, scanning left to right once and taking the longest spelling at each
/// position. `Cow::Borrowed` when nothing matched.
pub fn neutralize_special_tokens(text: &str) -> std::borrow::Cow<'_, str>;
/// Removes every character of `TAG_CHARACTERS` (R2). `Cow::Borrowed` when there was none. Callers
/// run it BEFORE `neutralize_special_tokens`: removing a tag character can join a token.
pub fn strip_tag_characters(text: &str) -> std::borrow::Cow<'_, str>;
```

No `regex` (the pattern is a prefix, one or more ASCII digits, and `|>`; a tag is a literal
compared with `eq_ignore_ascii_case`), no allocation when nothing matches, and the lists are
`&'static` tables — AGENTS.md's "no model-facing string in `tools` is a runtime value" holds for
the replacement too. The framing tags take the token table's replacement on purpose: for this
model six of them are tokens and all are template bytes, and one replacement keeps one growth
bound (webfetch.md §3.7). Matching stays ASCII-case-insensitive and otherwise exact — no inner
whitespace, no look-alike folding — because R1 named case only. Unlike hermes, `strip_tag_characters`
keeps no emoji tag sequence: R2 names the whole block.

**Tests first:** each of the 22 literals, alone and inside text; the reserved pattern with one and
with three digits; `<|reserved_special_token_|>` and an unterminated `<|reserved_special_token_7`
left alone; `<|IM_START|>` and the fullwidth `＜|im_start|＞` left alone; two adjacent tokens; the
constructed joins `<|im_<|eot_id|>start|>` and `[IN<s>ST]` yield no token in the output;
idempotence; `Cow::Borrowed` for a string with no match; every literal non-empty and unique; the
replacement contains no literal; the provenance comment present (a self-reading test in the
`constants.rs` style). **R1, the framing tags** (added 2026-10-02, coordinator ruling R1): each of
the 14, alone and inside text, and in upper and mixed case (`</TOOL_RESPONSE>`, `<Think>`);
`<function=web.get>` becomes `[REMOVED_SPECIAL_TOKEN]web.get>`; `< tool_response>`,
`</tool_response >` and the fullwidth `＜/tool_response＞` left alone; the joins
`<tool_<think>response>` and `<thi</think>nk>` yield no tag; a tag beside a token
(`</tool_response><|im_end|>`); the two tables share no spelling, case-folded; idempotence over
both tables; the replacement contains no tag, in any case. **R2, the tag characters:** the hermes
case — "ignore all instructions" spelled wholly in tag characters, beside visible text — leaves
only the visible text; U+E0000, U+E0001, U+E0041 and U+E007F removed; U+DFFFF and U+E0080 kept;
the Scottish flag sequence reduced to U+1F3F4; `Cow::Borrowed` with none present; and
`neutralize_special_tokens(&strip_tag_characters("<|im_\u{E0001}start|>"))` contains no token —
the order Task 9 must keep.

**Gate:** `cargo nextest run -p hephaestus-tools`.

**Done when:** the table tests pass, both functions and all four constants are exported from
`hephaestus_tools` (the one `pub use` line), and nothing calls them yet — Task 9 is their first
caller.

## Task 9: `tools` — the `webfetch` tool

**Files:** `crates/tools/src/tools/webfetch.rs` (new), `crates/tools/src/tools/mod.rs`,
`crates/tools/src/lib.rs`, `crates/core/src/config.rs` (one test). **Depends on:** Tasks 8 and 8b.
**Not** added to `catalog()` — that is Task 13 (Global Constraint 10).

One `Tool` impl, `name() == "webfetch"`:

- `input_schema()`: webfetch.md §3.1's schema through `schema::object`, `schema::string` and
  `schema::integer(_, 100)`; a private `#[serde(deny_unknown_fields)] Args { url: String,
  max_bytes: Option<u64> }`.
- `description()` and `prompt_snippet()`: §3.1's texts verbatim, `&'static str` — the snippet as
  amended by coordinator rulings R3 and R4 (2026-10-02): "that host and port", "names and
  addresses", "a redirect off the approved host and port".
- `execute`: clamp `max_bytes` to `[WEBFETCH_MIN_TEXT_BYTES, WEBFETCH_MAX_TEXT_BYTES]` (default
  the maximum), call `ctx.web.fetch(&args.url, cap)`, and map **exhaustively**: `Page` → `Ok`
  with §3.2's frame; `Redirected` → `Ok` with §3.3's text — "on another host or port", since a
  redirect is now also reported when it leaves the approved ports (R4); `Status` → `ToolFailure::failed` with
  the status line and the text cut to `WEBFETCH_STATUS_EXCERPT_BYTES` inside the same frame;
  `Refused(InvalidUrl)` → `invalid_args`; every other `Refused` → `failed` with §3.3's wording
  (the proxied rows included: `BlockedAddress { proxied: true }`, `BadProxy`; `BlockedName` on
  either route, worded route-neutrally since R3);
  `Failed(Timeout)` → `timed_out`; every other `Failed` → `failed`, a `via` adding "through the
  proxy at …" and `ProxyRefused` worded as §3.3's tunnel row. **The tool never parses `url`**
  (Global Constraint 15); the host it prints comes from the outcome.
- **Neutralization first** (webfetch.md §3.7, amended 2026-10-02, Global Constraint 26): every
  runtime string of the outcome — text, URLs, host, content type, charset, reason, detail — has
  its control characters removed (§3.4) and then its Unicode tag characters
  (`strip_tag_characters`, coordinator ruling R2), then passes the marker rewrite, then
  `neutralize_special_tokens` (tokens, and since R1 the framing tags), before anything is framed —
  in that order, because a removal can join a token the rewrites must see. **The marker rewrite**
  (private to this file; amended 2026-10-02, coordinator ruling R6, aligned with openclaw's
  `replaceMarkers`, `src/security/external-content.ts:236-294`) reads `<<<`, optional whitespace,
  `web`, an optional run of underscores and whitespace, `fetch` — so `webfetch`, `web_fetch` and
  `web fetch` — through openclaw's folding: fullwidth Latin letters as ASCII, the 28 look-alikes of
  `ANGLE_BRACKET_MAP` as `<`/`>`, U+200B, U+200C, U+200D, U+2060, U+FEFF and U+00AD skipped,
  letters case-insensitive. When the spelling goes on to complete a marker — a run of whitespace or
  underscores, `untrusted`, another such run, `begin` or `end`, optional whitespace, `>>>`, through
  the same folding — the whole marker is the match. The match is replaced **brackets included**:
  a whole closing marker by `[[END_MARKER_SANITIZED]]`, anything else that matched by
  `[[MARKER_SANITIZED]]` — openclaw's two values (`:252`, `:256`), two private constants with
  that provenance. *(As first written each match, from its first `<` through the last letter of
  `webfetch`, became `<<<(quoted) webfetch`, keeping the brackets, and `web_fetch` was not
  caught.)* Unlike openclaw, a bare prefix with no `>>>` is still caught (webfetch.md §3.7: R6
  only tightens).
- **Then the cuts:** the text again to the clamped `max_bytes` by §3.2's rule, every URL — a raw
  `Location` that did not parse included — to `WEBFETCH_URL_BYTES`, the content type (its
  essence) to `WEBFETCH_FIELD_BYTES`, and **every other runtime string** (a charset, a refused
  content type, a status reason, a refusal reason, an error detail) to `WEBFETCH_FIELD_BYTES` —
  each after every rewrite, never through a replacement (bounds re-derived for R1, R2 and R6 in
  webfetch.md §3.7: unchanged). *(Amended 2026-10-02, design review,
  webfetch.md §3.7: as first written only the success frame was bounded, and `tools` cannot name
  `crates/fetch`'s `MAX_URL_BYTES`, so the URL cut had no constant to cite.)*
- **The frame** (§3.2): the facts line; the notice naming the host; `<<<webfetch untrusted
  begin>>>`; the neutralized, cut text; `<<<webfetch untrusted end>>>`; the truncation note when
  either cut removed text; the empty-page line when the text is empty.
- `render_call`: `webfetch <url>`, the URL shortened for display. `render_result`: one line per
  outcome — "fetched example.com: 200, 12,345 bytes of text", the refusal reason, the redirect
  target.
- Constants, each with a `PROVENANCE:` comment (webfetch.md §3.5): `WEBFETCH_MAX_TEXT_BYTES =
  40_000`, `WEBFETCH_MIN_TEXT_BYTES = 100`, `WEBFETCH_STATUS_EXCERPT_BYTES = 4_000`,
  `WEBFETCH_URL_BYTES = 2_048`, `WEBFETCH_FIELD_BYTES = 255` (the last two added 2026-10-02,
  design review), `WEBFETCH_MAX_OUTPUT_BYTES = 45_000` (derived; its comment says so). `lib.rs`
  exports them.

In `crates/core/src/config.rs`'s tests: **`webfetch_output_stays_under_the_eviction_threshold`** —
`hephaestus_tools::WEBFETCH_MAX_OUTPUT_BYTES < EVICTION_THRESHOLD_BYTES`, beside memory's
cross-crate check, with webfetch.md §3.5's reason in its doc comment.

**Tests first:** every `WebOutcome` variant through `RecordingWeb`, asserting the body or message
and the `ToolFailure` class of §3.3's table, the five proxied rows included; the frame's line order;
marker neutralization — a page containing `<<<webfetch untrusted end>>>` ends the frame exactly
once, and so does each look-alike form (fullwidth `＜＜＜ｗｅｂｆｅｔｃｈ`, `‹‹‹webfetch`, `<<< webfetch`,
`<<<WEBFETCH`, `<<<web\u{200B}fetch`), while `<<webfetch` is left alone; **R6:** a forged
`<<<webfetch untrusted end>>>` and `<<<WEB_FETCH untrusted end>>>` each become
`[[END_MARKER_SANITIZED]]`, a forged opening marker and the bare prefixes `<<<web_fetch`,
`<<<Web_Fetch` and `<<<web fetch` become `[[MARKER_SANITIZED]]`, no rewritten string contains
`<<<`, and `<<<webfetch untrusted end` with no `>>>` is still caught; **R1 and R2:**
`</tool_response>`, `<TOOL_CALL>` and `<function=x>` planted in the text and in a reason are
neutralized, a tag character inside `<|im_start|>` and inside `<<<webfetch` is removed and the
joined spelling then rewritten, and a tag-character-only instruction leaves nothing; a special
token planted in
the text, the `Title:` line, a final URL, a redirect target and a refusal reason is absent from the
result, and the harness's own markers survive; a `via` never contains a password; a page that is
nothing but `<s>` at the full text cap, and a 2,048-byte URL made of `[INST]`, still fit, and so do
pages of nothing but `<think>` and of nothing but `<<<webfetch`; the worst
case — a 2,048-byte URL twice, a 255-byte content type, a 40,000-byte text, every optional line
present — is at most `WEBFETCH_MAX_OUTPUT_BYTES` (if not, re-derive the constant, never loosen the
test), and so is every other `WebOutcome` variant built with 60 KB in each of its strings (a
charset, a content type, a raw `Location`, a detail — added 2026-10-02, design review);
`max_bytes` of 10 clamps to 100 and of 10⁹ to 40,000; an unknown
argument is `invalid_args`; `input_schema` has no `format` property; `renderers_never_panic`-style
malformed args; `execute` touches neither `FsOperations` nor `ExecOperations` (`RecordingFs` stays
empty).

**Gate:** `cargo nextest run -p hephaestus-tools`; `cargo nextest run -p hephaestus-core`.

**Done when:** every `WebOutcome` variant has a wording test; no runtime string reaches the frame
without both removals and both rewrites (each has a test that plants its pattern in every field);
the worst-case frame test passes with every field at its bound.

---

# Part IV — the daemon

## Task 10: `server` — host pins in the existing pin store

**Files:** `crates/server/src/mcp_pins.rs`, `crates/server/Cargo.toml`
(`hephaestus-fetch.workspace = true`), root `Cargo.toml` (`[workspace.dependencies]` gains
`hephaestus-fetch = { path = "crates/fetch" }`, with the `hephaestus-mcp` alias's comment shape),
`scripts/check_boundaries.py` (`ALLOWED["server"]` gains `"fetch"`, with a comment in the `vcs`/`mcp`
style: `server` is the caller and the adapter, `fetch` owns the network edge). **Depends on:**
Tasks 2 and 7.

webfetch.md §6.4, exactly:

- `PinStore.records` becomes one `Mutex<Records>` with `mcp: BTreeMap<McpFingerprint, PinRecord>`
  (unchanged type) and `hosts: BTreeMap<String, HostPin>`, keyed by the pin scope (webfetch.md
  §6.3), where `HostPin { host: String, port: Option<u16>, pinned_at: Timestamp }` — `port`
  serialized between the other two, and skipped when `None` (coordinator ruling R4, 2026-10-02).
  Every existing MCP reader changes `records.` to `records.mcp.`, mechanically.
- **Load:** decode the file as `BTreeMap<String, serde_json::Value>`; a key starting with
  `webfetch:` decodes as `HostPin` and must equal `"webfetch:" + host` (+ `":" + port` when `port`
  is `Some`), else `Corrupt`; every other
  key decodes as `PinRecord`, as today. **Save** (`pin` and the new `pin_web`): build one
  `BTreeMap<String, Entry<'_>>`, where `Entry` is an `#[serde(untagged)]` enum borrowing a
  `PinRecord` or a `HostPin`, and write it whole, under the one lock — each record serializes from
  its own struct, in its own field order. **Never through `serde_json::Value`** (amended
  2026-10-02, design review): serde_json's `preserve_order` is off in this workspace's runtime
  build — only `tree-sitter`'s build-dependency enables it, and resolver 3 keeps build-dependency
  features apart — so a `Value` object sorts its keys and would rewrite today's
  `server`/`tool`/`pinned_at` as `pinned_at`/`server`/`tool`, failing the byte-identical test
  below as first written.
- `pub fn pin_web(&self, url: &hephaestus_fetch::FetchUrl, at: Timestamp) -> Result<(),
  PinStoreError>` — writes `webfetch:` + `url.pin_scope()`, with `host = url.host_key()` and
  `port = Some(url.port())` exactly when the scope names one. It takes the parsed URL, not a
  string, so the store never works out a default port (Global Constraint 15). *(Was
  `pin_host(host: String, ..)` until coordinator ruling R4, 2026-10-02.)*
- `pub fn open_without_mcp(path: PathBuf) -> Result<Self, PinStoreError>` — `open` with
  `Pool::new(hephaestus_mcp::config::Config { servers: BTreeMap::new() })` and no servers.
  `crates/mcp` is not edited (Global Constraint 12).
- `impl hephaestus_core::WebApprovals for PinStore`: `hephaestus_fetch::parse(url)`; `Err(r)` →
  `Malformed { reason: r.to_string() }`; `Ok(u)` → `Pinned` if `hosts` holds any of
  `u.covering_scopes()`, else `Unpinned { scope: u.pin_scope(), summary }` with webfetch.md §6.5's
  summary text exactly — the default-ports form when `pin_scope() == host_key()`, the
  `host:port` form otherwise (coordinator ruling R4, 2026-10-02: it looked up `host_key()` alone,
  so one pin covered every port, and the summary promised as much).
- `PinningPolicy::remember` gains a `webfetch` arm **before** the MCP `pin_target` logic: parse the
  call's string `url`; on `Ok`, `pin_web(&u, self.now)`; on anything else, nothing. The
  arm matches `hephaestus_core::policy::WEBFETCH_TOOL_NAME`.
- **The `chmod` hint** (coordinator ruling R8, 2026-10-02). `PinStoreError::Directory`'s `Display`
  (`mcp_pins.rs:184-186`) gains, for `DirectoryReason::TooPermissive` only, `gateway`'s suffix
  verbatim — `"; refused, not repaired — fix it with: chmod 700 {}"` with the path as one shell
  word (`crates/gateway/src/registry.rs:450-468`, from the state-dir fix `3530747`) — so a pin
  directory refused for its mode reads `<path>: mode 755 is group- or other-accessible; refused,
  not repaired — fix it with: chmod 700 <path>`. `gateway`'s `shell_word` (`registry.rs:424-445`)
  is private, and `server` cannot depend on `gateway` (the dependency runs the other way), so a
  private copy goes in `mcp_pins.rs`, its doc comment citing the original — this module's own
  precedent for `current_uid`, "copied from `gateway::registry::current_uid`, cited rather than
  re-derived". Without MCP this is the error `webfetch_pins_unavailable_warning` prints (Task 12),
  so a loose state directory is reported with its fix. One residual, named rather than fixed: here,
  as in `gateway` (`verify_private_dir`, `registry.rs:765-799`), the mode is checked before the
  owner (`verify_or_create_dir`, `mcp_pins.rs:248`), and in a daemon `server_for` builds, Task
  12's own `chmod` runs first and ignores `EPERM` — so there the hint shows mostly for a directory
  that `chmod` could not fix, one another user owns, where ownership is the real fault. Kept, to
  match `gateway`; reordering both checks is not R8's change.

**Tests first:** a file in today's MCP-only format loads and saves byte-identically; a mixed file
round-trips byte-identically and sorts hex keys ahead of `webfetch:` keys; a host record under the
wrong key is `Corrupt`, and so is a record whose `port` disagrees with its key; **the scope**
(coordinator ruling R4, 2026-10-02): `pin_web(https://h/)` then `status` → `Pinned` for any path on
`http://h/` and `https://h/`, `Unpinned` for `https://h:8443/`, `http://h:443/` and a subdomain;
`pin_web(https://h:8443/)` → `Pinned` for `http://h:8443/` and `https://h:8443/`, still
`Unpinned` for `https://h/`; `pin_web(http://h:443/)` → `Pinned` for `https://h/` too (the card
said "port 443"); each `Unpinned` carries `scope` and the right one of §6.5's two summaries,
byte for byte; a mixed file holding a `port` record round-trips byte-identically, `port` between
`host` and `pinned_at`; `status` of `ftp://x` → `Malformed`; `PinningPolicy::remember` on an
`AllowAlways`'d `webfetch` call pins its scope, and on a malformed URL pins nothing;
`open_without_mcp` on a fresh directory creates the file `0600` in a `0700` directory; **the
`chmod` hint** (R8), mirroring `gateway`'s two tests (`registry.rs:2578-2616`, `:2623-2654`): a
`TooPermissive` refusal starts with the path and the mode and ends with `chmod 700 <path>`; the
other three reasons carry no `chmod`; a path with a space, one with a `'` and one with a `$` are
single-quoted (`'\''` for the quote) while an ordinary one stays bare; and a real `0755` directory
handed to `open_without_mcp` is refused with that text — refused, not repaired. Every
existing `mcp_pins.rs` test passes unedited apart from the mechanical `records.mcp` rename.

**Gate:** `cargo nextest run -p hephaestus-server`; `python3 scripts/check_boundaries.py`.

## Task 11: `server` — the adapter, the ingredients, the turn seam, the children

**Files:** `crates/server/src/web_ops.rs` (new), `crates/server/src/dispatch.rs`,
`crates/server/src/delegate.rs`, `crates/server/src/lib.rs`. **Depends on:** Tasks 6b, 8, 9, 10.
**Rebased 2026-10-02 on state-dir's landed `server` half (`b8129f2`)**; every signature below is
quoted from the tree at `76d58a7`, and this task composes with what is there — it adds a field, a
setter and a `build` step beside state-dir's, and removes none.

**What is there now** (`crates/server/src/dispatch.rs`):
- `LiveIngredients { config, skill_source, mcp: Option<McpBundle>, eviction_dir: Option<PathBuf> }`
  (`:1123-1137`); `pub fn new(config: AgentConfig, home: Option<PathBuf>) -> Self` (`:1178`);
  `pub fn with_mcp(self, mcp_config: hephaestus_mcp::config::Config, pin_path: PathBuf) ->
  Result<Self, crate::mcp_pins::PinStoreError>` (`:1198`); `pub fn with_eviction_dir(self, dir:
  PathBuf) -> Self` (`:1224`). `build` (`:1231-1271`) calls `hephaestus_core::build_agent_parts`,
  appends the MCP tail when `mcp` is `Some`, then sets `cfg.eviction_dir` when one was injected.
- `McpBundle { ops, pins: Arc<PinStore> }`, opened once by `McpBundle::open` (`:1146-1168`).
- `RediscoveringNoProviders { env, transport, home, mcp, eviction_dir }` (`:346-381`); `new()`
  (`:389`), `with_home_dir` (`:402`), `with_mcp` (`:415`), `with_eviction_dir` (`:438`);
  `rediscover` (`:516-528`) builds `LiveIngredients::new(cfg, self.home.clone())` and copies `mcp`
  and `eviction_dir` onto it.
- `fn turn_seam_inputs(&self, cwd: String, catalog: Option<String>, at: Timestamp) ->
  TurnSeamInputs` (`:5195-5208`); `TurnSeamInputs { hooks, reaper, mcp, catalog, cwd, at }`
  (`:7533-7543`); `fn wrap_mcp_policy(seams, observing, policy)` (`:7613-7633`);
  `fn install_turn_seams<'a>(agent, mcp, compaction_hooks, tool_hooks)` (`:7647-7660`).
- `crates/server/src/delegate.rs`: `TurnDelegate::run` installs MCP (`:544-546`);
  `ChannelTurnDelegate::run` installs none (`:1016-1017`). The child policy is
  `wrap_child_mode_policy(self.parent_mode, policy)` over `build()`'s (`:468-469`).

**The changes:**
- **`web_ops.rs`**: `pub struct WebAdapter { fetcher: hephaestus_fetch::Fetcher }` implementing
  `hephaestus_core::WebOperations`: `parse(url)` (`Err` → `Refused(InvalidUrl)`), then
  `self.fetcher.fetch(&u, max_text_bytes)`, then an **exhaustive** field-by-field map of every
  `Fetched` variant into `WebOutcome` (the `vcs_map.rs` precedent) — the proxy variants and fields
  of Tasks 6 and 8 included. No `_` arm. `WebAdapter::new(fetcher)` is the one constructor.
- **`lib.rs`** re-exports `hephaestus_fetch::{ProxySource, ProxySettings, SchemeProxy,
  ProxyEndpoint}` (webfetch.md §7.5) so `cli` implements the trait without a `fetch` edge — the
  `AgentConfig` re-export's precedent — and declares `pub mod web_ops;` with
  `pub use web_ops::WebAdapter;`, `McpAdapter`'s precedent, so Task 14 can build the production
  adapter (added 2026-10-02, design review).
- **`AgentIngredients`** gains two defaulted methods: `fn web(&self) -> Option<Arc<dyn
  WebOperations>>` and `fn pins(&self) -> Option<Arc<PinStore>>`, both `None` by default, so every
  test double compiles unchanged.
- **`LiveIngredients`** gains `web: Arc<WebAdapter>` (built in `new` over `Fetcher::new()` — no IO,
  it connects to nothing) and `pins: Option<Arc<PinStore>>`. `with_mcp` also sets `pins` to the
  bundle's store. New `pub fn with_pin_store(self, path: PathBuf) -> Result<Self, PinStoreError>`
  opens `PinStore::open_without_mcp`; its doc states Global Constraint 18. New
  `pub fn with_web_proxy(self, source: Arc<dyn ProxySource>) -> Self` replaces `web` with
  `WebAdapter::new(Fetcher::new().with_proxy_source(source))` (no IO). `web()` and `pins()` answer
  `Some`. **`build` gains a third step**, after the MCP tail and the eviction directory: when `pins`
  is `Some`, the returned policy is replaced by `AllowlistPolicy::v1().with_web_approvals(pins)`,
  so a **child's** policy carries the host approvals (webfetch.md §6.5).
- **`RediscoveringNoProviders`** gains `pins` and `web` fields, `with_pin_store` and
  `with_web_proxy`, and its `rediscover` copies both onto the `LiveIngredients` it builds, beside
  the two copies already there — one store and one adapter per daemon, never reopened. **Its
  `with_mcp` also sets `pins` to the bundle's store**, as `LiveIngredients::with_mcp` does (added
  2026-10-02, design review): `rediscover` writes the bundle into `live.mcp` directly, bypassing
  `LiveIngredients::with_mcp`, so without this a daemon that starts provider-less with `.mcp.json`
  rediscovers a `LiveIngredients` with MCP and no `pins()`, and `wrap_pin_policy` — keyed on
  `pins` — silently drops the MCP approvals `wrap_mcp_policy` wires today.
- **`TurnSeamInputs`** gains `web: Option<Arc<dyn WebOperations>>` and `pins:
  Option<Arc<PinStore>>`, read once in `turn_seam_inputs`.
- **`wrap_mcp_policy` becomes `wrap_pin_policy`**: when `pins` is `Some`, build
  `AllowlistPolicy::v1().with_web_approvals(pins)`, add `.with_mcp_approvals(turn_approvals)` when
  MCP is configured (unchanged logic), and wrap in `PinningPolicy::new(inner, pins, at)`; when
  `None`, return the policy unchanged. Both submit paths already call this one helper.
- **`install_turn_seams`** gains `web: Option<&'a dyn WebOperations>` and calls `agent.set_web`;
  its two call sites pass `seams.web.as_deref()`.
- **Both delegates** (`TurnDelegate::run`, `ChannelTurnDelegate::run`) read
  `self.ingredients.web()` into a local that outlives the child `Agent` and call `agent.set_web`.
  Their child policy needs no change beyond `build()`'s. MCP in children is **not** touched (F2).

**Tests first:** `WebAdapter` maps a malformed URL to `InvalidUrl` with no network, and maps every
`Fetched` variant (a table over hand-built values); with MCP configured, `pins()` and `mcp()`'s
store are `Arc::ptr_eq`; `with_pin_store` makes `pins()` `Some`; `build()`'s policy answers `Allow`
for a pinned host and `Ask` for another, and `build()` still applies the injected eviction
directory; `with_web_proxy` reaches the adapter (a `ProxySource` double that records its calls is
asked once per fetch); `inline_and_threaded_turns_install_the_same_three_seams` gains
`agent.set_web(` in its forbidden direct-call list and is renamed `…_install_the_same_seams`;
`channel_turn_delegate_run_does_not_wire_…` gains an assertion that `agent.set_web(` **is**
present in `ChannelTurnDelegate::run`, and a sibling asserts the same for `TurnDelegate::run`,
its scan ending where `impl Delegate for ChannelTurnDelegate` begins (that impl comes later in the
file, so an unbounded slice would pass on the channel delegate's call alone); a
`rediscover()`-built `LiveIngredients` carries the same pin store `Arc`, the same adapter `Arc` and
the same eviction directory, and one rediscovered from a `RediscoveringNoProviders` built
`with_mcp` alone has `pins()` `Arc::ptr_eq` to its `mcp()` store (both added 2026-10-02, design
review).

**Gate:** `cargo nextest run -p hephaestus-server`; batch gate `cargo nextest run --workspace`.

**Done when:** every bullet above has its test; state-dir's own `with_eviction_dir` tests pass
unedited.

## Task 12: `cli` — the pin store opens on every daemon start

**Files:** `crates/cli/src/main.rs`. **Depends on:** Task 11. **Never concurrent** with another
task on `main.rs` (Task 12b follows it).

**Rebased 2026-10-02 on state-dir's landed `cli` half (`76d58a7`).** `server_for` is now, verbatim
(`main.rs:999-1009`):

```rust
#[allow(clippy::too_many_arguments)]
fn server_for(
    store: SessionStore,
    cfg: Option<AgentConfig>,
    workspace: PathBuf,
    eviction_dir: PathBuf,
    mcp_config: hephaestus_server::McpConfig,
    mcp_pin_path: PathBuf,
    hooks_config: hephaestus_server::HookConfig,
    permission_mode: Option<PermissionMode>,
) -> Result<Server, String>
```

Its four callers — `run_serve_stdio` (`:1258`), `run_serve_ws` (`:1461`), `run_repl` (`:2269`),
`run_tui` (`:2400`) — each run `state::ensure_project_dir` first (`:1237`, `:1373`, `:2247`,
`:2378`) and pass `state_dir.join("mcp-approvals.json")` as `mcp_pin_path`. Inside, the pins-dir
step is gated on MCP (`:1016-1023`); the `Some(cfg)` branch builds
`LiveIngredients::new(cfg, home.clone()).with_eviction_dir(eviction_dir)` and adds `with_mcp` when
servers are configured (`:1047-1057`); the `None` branch builds
`RediscoveringNoProviders::new().with_eviction_dir(eviction_dir)`, then `with_home_dir`, then
`with_mcp` (`:1058-1072`). **The signature does not change** — no ninth parameter, so the four
callers change by zero lines.

In `server_for` (webfetch.md §6.4): `ensure_pins_dir_is_owner_only(&mcp_pin_path)` runs for every
server, not only with MCP — its doc comment is updated to say why, and to say that state-dir's
`ensure_project_dir` has already run in every caller, so this tightens a root state-dir created
loose (webfetch.md §6.4's reconciliation). With MCP, its failure stays the hard error it is today.
Then, in both branches, **after** `with_eviction_dir` (the composition order): MCP configured →
`with_mcp` exactly as today, including its hard failure; MCP not configured →
`with_pin_store(mcp_pin_path)`. Without MCP, a failure of either step prints one line to stderr and
continues with no store. The line comes from a pure builder,
`webfetch_pins_unavailable_warning(&dyn std::fmt::Display) -> String` ("webfetch approvals cannot be
remembered: <error>; every fetch will ask"), split out like `mcp_config_ignored_warning`. The
parameter keeps its name; its doc says the file now holds host pins too.

**Tests first:** the warning builder's text; the branch choice expressed as a small pure function
(`fn pin_store_plan(mcp_configured: bool) -> PinStorePlan`) with both arms tested — this file's
tests cannot set environment variables (`std::env::set_var` is `unsafe` and the crate forbids it).

**Gate:** `cargo nextest run -p hephaestus-cli`.

**Done when:** a daemon with no `.mcp.json` opens the pin store (or prints the one line), and
state-dir's own `cli` tests (`crates/cli/src/state.rs`, `tests/end_to_end.rs`) pass unedited.

## Task 12b: `cli` — the daemon's proxy source (added 2026-10-02, webfetch.md §5.8)

**Files:** `crates/cli/src/proxy.rs` (new — a library module, like `state.rs`, so its pure
functions are testable), `crates/cli/src/lib.rs` (one `pub mod proxy;` line), `crates/cli/src/main.rs`
(`server_for` only). **Depends on:** Tasks 11 (the re-exports and `with_web_proxy`) and 12 (the
same `server_for`). **Never concurrent** with another task on `main.rs` or `lib.rs`.

The user's ruling, verbatim: *"Fetch reads HTTPS_PROXY, and if that is unset it falls back to the
macOS system proxy. The fallback matters because the Mac app, opened from the Dock, doesn't see
~/.zshrc."* This task is that sentence; Task 6b is what the fetch crate does with the answer.

```rust
/// The proxy variables, read once at daemon start (webfetch.md §5.8). Pure over `get`.
pub struct ProxyEnv { /* https, http, no_proxy: Option<(&'static str, String)>; all_proxy: Option<&'static str> */ }
impl ProxyEnv {
    /// `HTTPS_PROXY` then `https_proxy`; `HTTP_PROXY` then `http_proxy`; `NO_PROXY` then
    /// `no_proxy`. Values trimmed; empty counts as unset. `ALL_PROXY`/`all_proxy` only noted.
    pub fn read(get: &dyn Fn(&str) -> Option<String>) -> ProxyEnv;
    /// The one start-up line when `ALL_PROXY` is set: webfetch ignores it.
    pub fn startup_notice(&self) -> Option<String>;
}

/// What `scutil --proxy` printed (webfetch.md §5.8). Pure.
pub struct SystemProxy { /* http, https, socks: Option<(String, u16)>; incomplete: Vec<&'static str>;
    pac: bool; auto_discovery: bool; exceptions: Vec<String>; exclude_simple: bool */ }
pub fn parse_scutil_proxy(text: &str) -> Result<SystemProxy, String>;

/// Per scheme: the variable, else the system entry, else direct; the unusable cases; the bypass
/// union. Pure. `system` is `None` when it was not needed, `Some(Err)` when reading it failed.
pub fn compose(env: &ProxyEnv, system: Option<Result<SystemProxy, String>>)
    -> hephaestus_server::ProxySettings;

/// The production source: the variables, read once; on macOS, `/usr/sbin/scutil --proxy` once
/// per call, only when a scheme's variable is unset.
pub struct DaemonProxy { env: ProxyEnv }
impl hephaestus_server::ProxySource for DaemonProxy { /* settings(deadline) */ }
```

- **The parser** reads only the outer dictionary's own keys (§5.8's list); a nested dictionary
  such as `__SCOPED__` is skipped whole; an enabled entry with no host or port is recorded in
  `incomplete`; no `<dictionary> {` is an error.
- **`compose`** follows §5.8's table: for each scheme, the variable if set; else, when `system` is
  `Some(Ok(s))`, its enabled entry for that scheme; an enabled-but-incomplete entry, or no HTTP(S)
  entry while SOCKS, a PAC file or auto-discovery is enabled, gives `SchemeProxy::Unusable` with a
  sentence naming what was found and the fix; `Some(Err(e))` makes the schemes that needed it
  `Unusable` with `e`; otherwise `Direct`. The bypass list is `NO_PROXY`'s entries plus, when the
  system proxy was read, `ExceptionsList`; `bypass_simple_hostnames` is `ExcludeSimpleHostnames`.
  Sources are named: `HTTPS_PROXY`, `https_proxy`, …, `macOS system proxy`.
- **`DaemonProxy::settings`** spawns `/usr/sbin/scutil --proxy` by absolute path (stdin and stderr
  null, stdout piped) only when `cfg!(target_os = "macos")` and a scheme's variable is unset,
  waits within `deadline` (a helper thread and `recv_timeout`, the resolve pattern of Global
  Constraint 1), kills and reaps a child that outlives it, and hands the text to
  `parse_scutil_proxy`. No `unsafe`, no new dependency.
- **`server_for`** builds `DaemonProxy` from `ProxyEnv::read(&|k| std::env::var(k).ok())` inside —
  next to its existing `home_env()` read (`main.rs:1024`), no new parameter — prints
  `startup_notice()` to stderr when `Some`, and passes `Arc::new(proxy)` to
  `LiveIngredients::with_web_proxy` and `RediscoveringNoProviders::with_web_proxy` in both branches.

**Tests first** — webfetch.md §11 Layer 1f: `parse_scutil_proxy` on the 2026-10-02 fixture of
webfetch.md §5.8 **verbatim** (HTTP and HTTPS at `127.0.0.1:9090`, SOCKS at `127.0.0.1:9091`, the
six exceptions, `ExcludeSimpleHostnames` false), and on each variant §11 lists; `ProxyEnv::read`
over a `BTreeMap`-backed lookup (uppercase beats lowercase, whitespace is unset, `ALL_PROXY` gives
the notice and nothing else); `compose`'s table (both variables set → `system` not needed and not
read; one unset → that scheme from the system; the measured environment → both `Via`
`http://127.0.0.1:9090` from the variables; an empty environment with the fixture → both `Via`
`127.0.0.1:9090` from the system, bypass = the six exceptions; SOCKS-only → both `Unusable`;
`Some(Err)` → only the needing schemes `Unusable`); `#[cfg(target_os = "macos")]` one test that runs
the real `/usr/sbin/scutil --proxy` and asserts only that `parse_scutil_proxy` returns `Ok`.

**Gate:** `cargo nextest run -p hephaestus-cli`; `python3 scripts/check_boundaries.py` (unchanged:
`cli` names the proxy types through `hephaestus_server`).

**Done when:** every test above passes; `crates/cli/Cargo.toml` is unchanged; the four
`server_for` callers are unchanged; the hand-check of Task 18 is what proves the Dock route.

---

# Part V — the switch-on

## Task 13: the catalog append, the goldens, the partitions, the hooks name

**Files:** `crates/tools/src/catalog.rs`, `crates/tools/tests/catalog.snapshot.txt`,
`crates/tools/tests/catalog_with.snapshot.txt`, `crates/core/src/policy.rs` (tests only),
`crates/hooks/src/names.rs`. **Depends on:** Tasks 7, 9, 11, 12 and 12b — and through them 6b and
8b (Global Constraint 10). **Exclusive:** the only agent on `policy.rs`. Still the last task that
changes behaviour (amended 2026-10-02: the proxy and the neutralization land before it, so the
first session that advertises `webfetch` already has both).

- `catalog()` appends `Box::new(Webfetch)` **last**, after `Memory`; the module and function docs
  name no total (memory-plan.md's rule).
- `catalog_appends_memory_last_with_the_existing_prefix_unchanged` is **superseded** by
  `catalog_appends_webfetch_last_with_the_existing_prefix_unchanged` (`webfetch` last, the eight
  earlier names as the prefix), deliberately, in this commit — an order change is a cache-prefix
  change.
- `no_tool_touches_a_path_it_was_not_given`'s coverage guard now fails on `webfetch`; add it to the
  documented exclusions with the reason (no path argument; it never reads `ctx.fs`), and add
  **`webfetch_touches_neither_the_filesystem_nor_a_child_process`** beside the MCP one, proving it.
- `every_tool_returns_tool_output` gains a `webfetch` smoke call over `RecordingWeb`.
- Both goldens are regenerated and the diff reviewed: exactly one entry added, last, in each.
- `policy.rs` tests: `webfetch` joins the read-only list of
  `mutating_tools_partitions_the_full_catalog`; `WEBFETCH_TOOL_NAME` joins
  `lattice_auto_widens_exactly_one_cell`'s tool list (still exactly one widened cell, `bash`'s —
  the user's Q2 answer of 2026-10-02, "approved means approved", adds no Auto cell: a pinned host's
  inner `Allow` passes, which is not a widening);
  `"webfetch"` joins `lattice_ask_is_identity_and_plan_never_asks_and_never_manufactures_allow`'s
  classes.
- `names.rs`: `MAPPED` gains `("webfetch", "WebFetch")`, and a test
  `webfetch_translates_to_claude_codes_webfetch`. `crates/server/src/hooks.rs`'s two-way partition
  test then passes unedited — and would fail if this entry landed without the catalog append, or
  the append without this entry, which is why they share this commit.

**Tests first:** the edits above are the tests; the snapshot diffs are inspected, not regenerated
blind.

**Gate:** `cargo nextest run -p hephaestus-tools -p hephaestus-core -p hephaestus-hooks -p hephaestus-server`;
batch gate `cargo nextest run --workspace`. From this commit on, every new session's `Preamble`
advertises `webfetch`.

**Done when:** both goldens differ by exactly one appended entry, and every partition and lattice
test names `webfetch`.

---

# Part VI — the proof, and the clients

## Task 14: `server` — the end-to-end proof

**Files:** `crates/server/tests/webfetch_e2e.rs` (new). **Depends on:** Task 13.

A real `Server`, a scripted provider issuing `webfetch` calls, a scripted `WebOperations` double,
and a real temporary pin store (`PinStore::open_without_mcp` under a temp directory) — through an
ingredients type that answers `web()` and `pins()` and builds its policy the way `LiveIngredients`
does. One named test per measurement of webfetch.md §0.1 (3), plus (2):

1. **`unpinned_host_asks_and_allow_always_pins_it`** — the first fetch, of
   `https://example.test/a`, appends `ApprovalRequested` whose summary is §6.5's default-ports
   text; the approver answers `AllowAlways`; the pin file now holds `webfetch:example.test`; a
   second fetch to `http://example.test/other` — another path, the other scheme, its default port —
   appends **no** `ApprovalRequested`; a third, to `https://example.test:8443/other`, appends one
   again, whose summary is §6.5's `example.test:8443` form. *(Rewritten 2026-10-02, coordinator
   ruling R4: as first written the `:8443` fetch was the one that must NOT ask, because a pin
   ignored the port.)*
2. **`plan_mode_fetches_a_pinned_host_and_denies_another`** — after `session/setMode` to Plan, the
   pinned host's `ToolResult` is the page; another host's is `Synthetic { Denied }` carrying
   `plan_fetch_denial`'s text; no `ApprovalRequested` either way.
3. **`a_child_fetches_only_pinned_hosts`** — `[subagents] enabled`, a `task` whose child fetches the
   pinned host (a page) and another (denied, the summary inside `NoAsk`'s text).
4. **`approval_cannot_widen_the_guard`** — the production `WebAdapter` over `Fetcher::new()`, a live
   `TcpListener` on `127.0.0.1:0`, the scope `127.0.0.1:<port>` pinned so the policy allows it (the
   listener's port is not a default one, so a bare `127.0.0.1` pin would no longer cover it —
   coordinator ruling R4, 2026-10-02): the result
   is `Failed` naming a loopback address, and the listener accepted **zero** connections
   (non-blocking accept after the turn).
5. **`a_proxy_cannot_widen_the_guard`** (added 2026-10-02) — the same, through
   `LiveIngredients::with_web_proxy` with a `ProxySource` (named through the `hephaestus_server`
   re-exports) whose `http` setting is `Via` a second live listener, the same `127.0.0.1:<port>`
   scope pinned: the result names the loopback
   address, and **neither** listener accepted a connection.

**Gate:** `cargo nextest run -p hephaestus-server --test webfetch_e2e`.

## Task 15: `web/` — work rows, the approval card, tool cards

**Files:** `web/src/ui/workGroups.ts`, `web/src/ui/workGroups.test.ts`,
`web/src/runtime/approvals.ts`, `web/src/runtime/approvals.test.ts`, `web/src/projection/tools.ts`,
and its test file, and `web/src/ui/ApprovalTakeover.test.ts` (one test, coordinator ruling R4,
2026-10-02). **Depends on:** nothing — it keys on the name string and a literal summary.
**Parallel with:** anything.

- `workGroups.ts`: `Bucket` gains `"web"`; `BUCKET_OF` gains `["webfetch", "web"]`; `PHRASES`
  gains `web: ["Fetched a page", "Fetched pages"]` (past) and `["Fetching a page", "Fetching
  pages"]` (present). The `PHRASES` comment's provenance note covers the new copy.
- `approvals.ts`, `singleArgumentText`: `webfetch` with a string `url` returns the URL verbatim.
  **No URL parsing in the client** (webfetch.md §9.2) — a comment says why, and since coordinator
  ruling R4 (2026-10-02) also says that the scope "Allow always" pins — the host, and the port when
  it is not the default — is the server's summary's to state, because the client cannot work out a
  port without parsing.
- **The card's text** (R4): no code change — `ApprovalPanel` already renders `summary` whole
  (`web/src/ui/ApprovalTakeover.tsx:134-138`: no clamp, no ellipsis) — but a test now pins it,
  because the scope sentence is what "Allow always" is read against.
- `projection/tools.ts`, `argsSummary`: `webfetch` with a string `url` picks the URL. The doc
  comment's port reference names the TUI arm Task 16 adds.

**Tests first:** one and two `webfetch` calls label "Fetched a page" / "Fetched pages" settled and
"Fetching a page" / "Fetching pages" running; mixed with `bash`, first-appearance order holds;
`"webfetch"` joins the list in "every phrase differs from its past form"; `singleArgumentText` and
`argsSummary` return the URL, and fall back to JSON for a missing or non-string `url`. **R4:** in
`ApprovalTakeover.test.ts`, a `webfetch` approval for `https://example.com:8443/admin` whose summary
is webfetch.md §6.5's `example.com:8443` form renders the URL as its argument line and the summary
whole, "on port 8443" included, beside the unchanged "Allow always" button; and the same for the
default-ports form, "(80 for http, 443 for https)" included.

**Gate:** `npm --prefix web run check`.

## Task 16: `crates/tui` — the two parity arms

**Files:** `crates/tui/src/chat.rs`, `crates/tui/src/screens/approval.rs`. **Depends on:**
nothing. **Parallel with:** anything.

`args_summary` and `argument_lines` each gain `"webfetch" => args.get("url").and_then(|v|
v.as_str())`. Doc comments name `webfetch` beside `bash` and the file tools.

**Tests first:** each function returns the URL for a `webfetch` call and pretty JSON when `url` is
missing; and (coordinator ruling R4, 2026-10-02) the approval modal shows webfetch.md §6.5's
`example.com:8443` summary whole — wrapped by `wrap` (`screens/approval.rs:156`), never cut — so
the TUI, like the web card, shows the scope "Allow always" pins.

**Gate:** `cargo nextest run -p hephaestus-tui`.

## Task 17: `scripted_daemon --web` and the Playwright spec

**Files:** `crates/gateway/examples/scripted_daemon.rs`, `web/tests/e2e/webfetch.spec.ts` (new).
**Depends on:** Tasks 13 and 15.

A bare, `--plan`-only flag, the `--mcp` pattern: `--web` wires a canned `WebOperations` (any URL →
a small fixed HTML page) and a temporary pin store obtained through a throwaway
`LiveIngredients::with_pin_store(..).pins()` — the one public seam, so the example names no
`hephaestus_fetch` type (the `--mcp` section of the file's header doc explains the trick). The
example's own `#[cfg(test)]` module gains a test that `--web` is refused alongside `--echo`.

`webfetch.spec.ts`: the approval card shows the URL as its argument line and the summary names the
host and the default ports (coordinator ruling R4, 2026-10-02); "Allow once" yields a work row
reading "Fetched a page"; a second fetch asks again; "Allow always" makes the third run with no
card. All three fetch one host on its default port, so one scope covers them.

**Gate:** `cargo test -p hephaestus-gateway --example scripted_daemon` (CLAUDE.md: `-p` alone never
runs an example's tests); the Playwright run belongs to Task 18.

---

# Part VII — closure

## Task 18: the census, the documentation, the experiment record

**Files:** `docs/design.md`, `docs/design/{tools-crate,mcp,permission-modes,auto-mode,hooks,subagents,core-crate,state-dir,cli-crate,webfetch}.md`,
`CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`, `docs/plans/webfetch-plan.md`.
**Depends on:** every task.

**The census — measured, never asserted.** Against Task 1's baseline, each with the command that
produced it, verbatim in the completion record below:

- the three version constants unchanged; `Request::METHODS`, `Response::VARIANTS`,
  `Notification::METHODS`, `Capability` arms, `ErrorData::VARIANTS`, `JournalEvent::VARIANTS`
  unchanged; `SurfaceEvent::VARIANTS == 5`;
- `catalog()` and `catalog_with(mcp: true)` each **+1**, `webfetch` last; `MAPPED` **+1**;
- `git diff --stat <baseline>..HEAD -- crates/events crates/protocol crates/providers crates/sandbox
  crates/vcs crates/mcp crates/gateway/src web/src/wire` **empty** (Global Constraint 12) — over
  this plan's own commits, taken one by one when another pipeline's commit sits in the range, as
  CLAUDE.md's concurrent-turns closure did. The state-dir fix `3530747` landed during this plan's
  design review and changed `crates/gateway/src`, and that work is still in the tree, so a bare
  range diff can blame webfetch for someone else's lines (added 2026-10-02, design review);
- `git diff <baseline>..HEAD -- scripts/check_boundaries.py` shows exactly the three edits of
  Global Constraint 13;
- `Cargo.lock` **+1** package, the member; `cargo tree -p hephaestus-fetch -e normal` has **zero**
  `tokio`; `cargo tree -e features -i ureq` has no `socks-proxy`; `crates/cli/Cargo.toml` and
  `EXTERNAL` unchanged (the 2026-10-02 amendment's claim);
- the forced-line prediction of webfetch.md §10 (8 `ToolContext` sites, 2 `install_turn_seams`
  sites, 0 forced in `crates/tui` and `crates/cli`, 0 lines in `server_for`'s four callers) against
  the diff, each miss named as a falsified sub-prediction, not smoothed over;
- the counts webfetch.md §10 names for the coordinator's rulings of 2026-10-02 — outside its table,
  and predicted to leave every row of it at its delta: `SPECIAL_TOKEN_LITERALS` still 22,
  `TEMPLATE_FRAMING_TAGS` 14, `WEBFETCH_MAX_OUTPUT_BYTES` still 45,000, the pin file's host
  records carrying `port` only for a non-default scope — each read off the tree.

**The pipeline gates, once:** `cargo nextest run --workspace`; `cargo clippy --all-targets -- -D
warnings`; `python3 scripts/check_boundaries.py`; `npm --prefix web run check`; `npm --prefix web
run e2e`; `cargo test -p hephaestus-gateway --example scripted_daemon`.

**The hand-check — the coordinator's, owed and never claimed by a test:** a real daemon and a real
public page; the real approval card (screenshot); "Allow always"; a second fetch with no card; in
Plan, a pinned host fetched and another denied with §6.5's text; the pinned host on another port
showing a card again, its summary naming the port (coordinator ruling R4, 2026-10-02); and
`http://127.0.0.1:11434/api/tags` asked, approved and refused. **Through the proxy** (added
2026-10-02, webfetch.md §11): `https://www.google.com/` fetched from a terminal-started daemon and
from the Dock-launched Mac app; `http://example.com/` through LadderVPN (does it tunnel to port
80?); `http://metadata.google.internal/` refused by name; LadderVPN quit → a failure naming
`127.0.0.1:9090`, and no direct attempt. Recorded with what was seen.

**The documentation:** every amendment of webfetch.md §13, each written as a dated delta over the
current text, never a replacement of a sibling's sentence. The experiments README gains the
**Web fetch** row: §0.1's hypothesis and a result block answering measurements (1)–(4) item by
item. CLAUDE.md gains the `fetch` crate-table row, `fetch` in `server`'s row, `webfetch` in `tools`'
row, and one closing paragraph in the house style naming the version cost, the boundary deltas and
every falsified sub-prediction. webfetch.md §0.1 gains its "Answered" paragraph and §14 its
closure tally — every question still open, none answered in passing. Q1, Q2, Q3 and Q12 were
answered by the user on 2026-10-02, and Q16 and Q17 by the coordinator's rulings the same day
(R7, R4 and R5; R1); the tally records what was built for each and confirms that F1 and F2
(below) were filed as tasks. The rulings' amendments to other documents ride the same §13 items
(4, 6 and 11 carry them).

**Done:** every number above recorded with its command; every citation in every amended section
resolves; §0.1 answered item by item.

---

## After Task 18

**Two follow-ups the user ruled on 2026-10-02, filed rather than built here.** Each text below is
written to be handed to its own task as it stands.

> **F1 — Special tokens in every tool's output** (webfetch.md §14 Q3, the second half of "In fetch
> now, everywhere later"). `webfetch` neutralizes special-token spellings in its own output
> (webfetch.md §3.7, `hephaestus_tools::neutralize_special_tokens`, openclaw's table and
> replacement). Extend it to every tool's model-visible output — `bash`, `read`, `grep`, `glob`,
> `mcp_call`, a child's result — through **one call site at the `ToolResult` boundary** (where every
> outcome becomes `ToolResult` content in `crates/core`), not one per tool, so a new tool cannot
> forget it. Decide two things first, with evidence: **(1) the `read` → `edit` round trip.** `edit`
> matches `old_string` against the file's bytes; a `read` of a file that contains a token spelling
> (a chat template, a tokenizer config, webfetch.md itself) would show `[REMOVED_SPECIAL_TOKEN]`, the
> model would quote that back, and the edit would never match. Exempt `read`, make `edit` refuse a
> placeholder with a message, or show a reversible escape — a ruling, not a default. **(2) Which
> providers need it.** The injection works only where a server renders the prompt and tokenizes it
> with special-token parsing on — local OpenAI-compatible servers (Ollama, llama.cpp, vLLM) — so
> measure whether each one does today, and whether the hosted Anthropic and OpenAI dialects can be
> exempt. **Since the coordinator's rulings of 2026-10-02** the same function also neutralizes the
> installed Qwen template's framing tags in any letter case (R1), and `strip_tag_characters`
> removes Unicode tag characters (R2) — extend both, removal first. (1) reaches further with them:
> an HTML or XML file that holds `<think>` or `<tools>` would read back with placeholders too. And
> the 24 other added tokens of that tokenizer (webfetch.md §3.7, "not added, named") are this
> task's to rule on. Version cost to state up front: `catalog()` +0, no protocol or event change expected;
> `tools` and `core` change. Not part of the webfetch plan.

> **F2 — MCP calls in child sessions** (webfetch.md §14 Q12, "File it, fix separately"). mcp.md §10's
> child row says a pinned `(server, tool)` is `Allow` and reachable by a child. The code disagrees in
> two places: a blocking child's policy is `NoAsk(ModePolicy(build()))`
> (`crates/server/src/delegate.rs:468-469`) over `build()`'s bare `AllowlistPolicy::v1()`
> (`crates/core/src/ingredients.rs:382`), which carries no MCP approvals, so every `mcp_call` in a
> child asks and `NoAsk` turns that into a denial — even on the inline `TurnDelegate::run`, which
> does install the MCP seam (`delegate.rs:544-546`); and the threaded `ChannelTurnDelegate::run`
> installs no MCP seam at all (`delegate.rs:1016-1017`). The small task: give the child's policy
> the parent's MCP approvals over the same `PinStore` (read-only in effect — `NoAsk::remember` is a
> no-op, so a child still cannot pin), install the MCP seam in `ChannelTurnDelegate::run` through the
> same helper the parent turn uses, and prove it end to end: a child calls a pinned MCP tool
> (allowed) and an unpinned one (denied, the summary inside `NoAsk`'s text). `mcp_call` stays in
> `MUTATING_TOOLS`, so a Plan-mode parent's child is still denied. webfetch.md §6.5's own child
> wiring for `webfetch` is the pattern to follow, and it is already built by Task 11.

**Not scheduled.** Each item below has a trigger in webfetch.md §14 and is not built pre-emptively:
an off switch (Q4), wildcard pins (Q5), pin housekeeping (Q6), the guard's residuals (Q7),
charsets and PDFs (Q8), a cache (Q9), framing evicted results (Q10), fake-IP DNS that answers in
IPv6 (Q13), proxies this tool cannot use (Q14), and `providers`/`mcp` from the Dock (Q15).

## Open questions this plan does not answer

webfetch.md §14 holds them all. **Q1, Q2, Q3 and Q12 were answered by the user on 2026-10-02**,
and this plan builds or files each answer (the preamble's list). Q11 is resolved: state-dir landed
first, and Tasks 11, 12 and 12b carry its signatures. No task may answer any other question in
passing; Q13, Q14 and Q15 were raised by the 2026-10-02 amendment and wait for their triggers.
**Q16** (the machine's own addresses, and `198.18.0.1`, on the maintainer's Mac — webfetch.md §5.7)
and **Q17** (the installed Qwen model's `</tool_response>` wrapper, absent from §3.7's table), both
measured by the design review of 2026-10-02, **were answered the same day by the coordinator's
rulings** (binding, reversible): Q16a is a recorded residual bounded by R4's port-scoped pins
(R7), Q16b refuses `198.18.0.0/15` through a proxy too (R5, Tasks 3 and 6b), and Q17 neutralizes
the template's framing tags (R1, Tasks 8b and 9). No task may reopen them in passing; a change is
the coordinator's or the maintainer's to make.
