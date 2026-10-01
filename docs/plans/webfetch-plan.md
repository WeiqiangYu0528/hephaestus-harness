# Implementation Plan — webfetch (`hephaestus-fetch`, the guard, the gate, the tool)

Executable by implementer subagents working test-first. **Eighteen tasks** in dependency order;
each is self-contained given the Global Constraints plus that task's own text, and each can be
re-launched from a partly built tree. The tree compiles and the coordinator's gate is green
**after every task**, not only at the end.

Spec: **[docs/design/webfetch.md](../design/webfetch.md)** (2026-10-02) — **authoritative**. Its
rulings are decided; this plan sequences them and does not reopen them. Where implementing one
surfaces a contradiction, it goes in the task's completion note and the closure task's
amendments, never patched silently.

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

**A sibling plan runs at the same time, and two files overlap.** The state-dir plan
(`docs/plans/state-dir-plan.md`, written concurrently, not this plan's file) edits
`crates/cli/src/main.rs` (`server_for`) and — already visible as uncommitted work in the tree on
2026-10-02 — `crates/server/src/dispatch.rs`, adding an `eviction_dir` field, a
`with_eviction_dir` setter and a `rediscover` carry-through to **`LiveIngredients` and
`RediscoveringNoProviders`**, and a post-processing step to **`LiveIngredients::build`**. This
plan's **Task 11** adds a pin store and a web adapter to the same two structs, the same
carry-through and a policy step to the same `build`; **Task 12** edits the same `server_for`.
Neither task may run while a state-dir task holds those files; whichever lands second rebases on
the first and **composes** — two carried fields, two `build` steps — never overwrites
(webfetch.md §14 Q11).

---

## What this plan owns

| Item | Owner |
|---|---|
| The `crates/fetch` leaf crate: parser, guard, converter, pinned hop, fetch loop (webfetch.md §3–§5, §7, §8) | **Tasks 1–6** |
| The policy arm, `WebApprovals`, the Plan text cell (§6.2, §6.5) | **Task 7** |
| The `WebOperations` seam, `ToolContext.web`, `Agent::set_web` (§7.5) | **Task 8** |
| The `webfetch` tool, its framing and its constants (§3) | **Task 9** |
| Host pins in the existing pin store (§6.3, §6.4) | **Task 10** |
| The `server` adapter and every wiring site, children included (§6.5, §7.5) | **Task 11** |
| Opening the pin store on every daemon start (§6.4) | **Task 12** |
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
- **No proxy support.** `ureq` is configured with `proxy(None)` (§5.5); honouring
  `HTTP(S)_PROXY` is §14 Q1, the user's question.
- **No `[webfetch]` config table** and no `AgentConfig` field (§9.4).
- **No protocol surface.** No method, notification, capability, `ErrorData`, `Response` or
  `ApprovalPrompt` field. The host reaches the approval card through `ApprovalPrompt.summary`.
- **No journal event.** The fetch is visible in its `ToolResult`.
- **No `format` argument, no model-supplied headers, no POST, no cookies** (§3.1, §3.6).
- **No change to MCP's own behaviour**, including the child-MCP finding of §1.1 (§14 Q12).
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
- **Web-only and TUI-only tasks run in parallel with anything** (Tasks 15 and 16 may start in
  wave 1; they key on the tool's name string and nothing else).

| Wave | Tasks | Why this grouping |
|---|---|---|
| 1 | **1**, **7**, 15, 16 | Disjoint files: the new crate's scaffold, `core`'s policy, `web/`, `crates/tui` |
| 2 | **2**, **3**, **4** (one agent each), **8** | Task 1 pre-declares every `crates/fetch` module, so Tasks 2–4 never share a file; Task 8 needs Task 7 |
| 3 | **5**, **9**, **10** | Task 5 needs 2 and 3; Task 9 needs 8; Task 10 needs 2 and 7 |
| 4 | **6**, then **11** | Task 6 needs 4 and 5; Task 11 needs 6, 8, 9 and 10 |
| 5 | **12** | After 11; never concurrent with a state-dir `cli` task |
| 6 | **13** — the switch-on | After 7, 9, 11, 12 (Global Constraint 10) |
| 7 | **14**, **17** | Both need the tool in the catalog; disjoint files |
| 8 | **18** | Last |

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
   `crates/mcp/src/constants.rs` shape). The four `tools` constants carry `PROVENANCE:` comments
   beside the tool. Each comment names the peer file **and** the mechanism, as webfetch.md §3.5's
   table does; "seemed reasonable" is not provenance.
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
    (Tasks 3, 5, 6), and production wiring is complete (Tasks 11, 12). Until Task 13 the tool
    exists but no session advertises it.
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
    never parse a URL; the clients display it verbatim (webfetch.md §7.5, §9.2).
16. **The one address check.** `crates/fetch/src/guard.rs` is the only classifier. The policy
    never classifies. The loopback allowance and the table resolver exist **only** under
    `#[cfg(test)]` inside `crates/fetch`, and the allowance admits one exact `ip:port`
    (webfetch.md §7.7).
17. **`ureq`'s configuration is load-bearing**, each line pinned by a unit test on the function
    that builds it: `proxy(None)`, `max_redirects(0)`, `http_status_as_error(false)`,
    `timeout_global(remaining budget)`, the user agent of §3.6; a fresh `Agent` per hop; a
    `PinnedResolver` that answers only the approved host and only with the vetted addresses.
18. **One pin store per daemon per file.** `LiveIngredients::with_mcp` and `with_pin_store` are
    mutually exclusive; with MCP configured, `pins()` and the MCP bundle's store are the same
    `Arc` (`Arc::ptr_eq`, tested). Host pins use `webfetch:<host>` keys; a pin file in today's
    format loads unchanged.
19. **`AgentConfig` does not change, and only `cli` reads the environment.**
20. **`speculation_safe`'s list does not change.** A test pins `webfetch` to `false`.
21. **Model-facing strings in `tools` are `&'static str`** (AGENTS.md). The tool's body is runtime
    data like every tool's; its name, description, snippet and schema are not.
22. **No dispatch-thread IO.** The fetch runs inside `Tool::execute` on the turn thread; a pin is
    written inside `orchestrator::gate` on the turn thread; the store is opened by `cli` before
    the `Server` exists. CLAUDE.md's dispatch-thread IO list gains no entry.
23. **Every count is a delta.** Catalog lengths, `MAPPED`'s length, `Cargo.lock`'s package count:
    asserted relative to Task 1's baseline or to the code's own derived values, never as a total
    written into a test.

---

# Part I — `crates/fetch` (a leaf: nothing depends on it yet)

## Task 1: the scaffold, the boundary rows, the constants, the baseline

**Files:** `crates/fetch/Cargo.toml` (new), `crates/fetch/src/lib.rs` (new),
`crates/fetch/src/constants.rs` (new), stub files `crates/fetch/src/{url,guard,html,resolve,http,fetch}.rs`
(new — each holds only its module doc, so Tasks 2–6 never edit `lib.rs`), root `Cargo.toml`
(`members` gains `"crates/fetch"`), `scripts/check_boundaries.py`.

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
```

plus `every_constant_has_a_provenance_comment`, copied from `crates/mcp/src/constants.rs`.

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

**Files:** `crates/fetch/src/url.rs`. **Depends on:** Task 1. **Parallel with:** Tasks 3, 4, 8.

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
    /// The pin key (webfetch.md §6.3): lowercased ASCII name without a trailing dot, a dotted
    /// quad, or a canonical compressed IPv6 address in brackets. Scheme and port excluded.
    pub fn host_key(&self) -> String;
    pub fn same_host(&self, other: &FetchUrl) -> bool;   // host_key equality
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

The rules are webfetch.md §3.6's, all of them: trim surrounding whitespace; ≤ `MAX_URL_BYTES`;
`http`/`https` only, case-insensitive; `//` authority required; any `@` in the authority refused;
any `\` in the authority refused; host not empty, no `%`, ASCII only ("use the xn-- form"), no IPv6
zone id, LDH labels of 1–63 bytes and 253 in total (underscore allowed); **a host whose last label
is numeric must be a strict dotted quad** (`127.1`, `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`
refused); port 1–65,535; spaces and non-ASCII in path and query percent-encoded as UTF-8; any other
control character refused; the fragment dropped. Bracketed IPv6 literals parse through
`std::net::Ipv6Addr`; `host_key()` renders them compressed, in brackets.

**Tests first:** an accept/refuse table with one row per rule and a reason assertion per refusal;
normalization (`EXAMPLE.com.` → `example.com`; `[0:0:0:0:0:ffff:7f00:1]` →
`[::ffff:127.0.0.1]`); port defaults; `https://ja.wikipedia.org/wiki/東京` accepted and
percent-encoded; the fragment absent from `as_string()`; `join()` against RFC 3986 §5.4's normal
and abnormal examples (base `http://a/b/c/d;p?q`), and a join to `file:///etc/passwd` refused;
`host_key()` identical for `http://h/` and `https://h:8443/`. No network, no filesystem.

**Gate:** `cargo nextest run -p hephaestus-fetch`.

## Task 3: `guard.rs` — the address classifier

**Files:** `crates/fetch/src/guard.rs`. **Depends on:** Task 1. **Parallel with:** Tasks 2, 4, 8.

```rust
pub enum Verdict {
    Public,
    /// `range` is the CIDR text (`"127.0.0.0/8"`), `what` the human name ("a loopback address",
    /// "a cloud metadata endpoint").
    Refused { range: &'static str, what: &'static str },
}
/// The only address check in the workspace (Global Constraint 16). Pure.
pub fn classify(ip: IpAddr) -> Verdict;
```

webfetch.md §5.3 and §5.4 **as tables in the code**, in the spec's row order, so the two can be
compared line by line: the IPv4 table; the embedded-IPv4 table (extract and reclassify; refuse
`64:ff9b:1::/48` and `2001::/32` outright); the IPv6 table; then **refuse every IPv6 address
outside `2000::/3`** by default. `169.254.169.254` and `fd00:ec2::254` are named rows ahead of their
ranges, with `what = "a cloud metadata endpoint"`. Use `u32`/`u128` prefix masks, not standard
library predicates, so every range is visible.

**Tests first:** for every row, the first and last address of the range refused and one address
just outside each end admitted (where outside is public); every embedded form wrapping a refused
address (`::ffff:127.0.0.1`, `::127.0.0.1` as IPv4-compatible, `::ffff:0:a00:1` as SIIT,
`64:ff9b::a00:1`, `2002:7f00:1::`) refused and wrapping a public one (`::ffff:93.184.216.34`,
`64:ff9b::5db8:d822`) admitted; `0.0.0.0`, `255.255.255.255`, `100.100.100.200`,
`192.0.0.192`, `169.254.170.2` refused by name; `3fff::1` and `5f00::1` refused; an address in
`4000::/3` refused by the default; `2606:4700::1111` and `1.1.1.1` admitted.

**Gate:** `cargo nextest run -p hephaestus-fetch`.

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
`crates/fetch/src/testserver.rs` (new, `#[cfg(test)]`), `crates/fetch/Cargo.toml` (`ureq = "3.4"`).
**Depends on:** Tasks 2, 3.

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

`http.rs`:

```rust
/// Answers a lookup for `host` with exactly `addrs`; refuses any other host (webfetch.md §5.5).
pub(crate) struct PinnedResolver { host: String, addrs: Vec<SocketAddr> }
impl ureq::unversioned::resolver::Resolver for PinnedResolver { … }

/// The one function that builds the agent's config (Global Constraint 17).
pub(crate) fn agent_config(remaining: Duration) -> ureq::config::Config;

/// One GET to `url` over the vetted `addrs`, through a fresh `Agent`. Returns status, headers
/// and an unread body; never follows a redirect.
pub(crate) fn send(url: &FetchUrl, addrs: Vec<SocketAddr>, deadline: Instant)
    -> Result<http::Response<ureq::Body>, HopError>;

/// Reads at most `cap + 1` decoded bytes; reports whether more remained.
pub(crate) fn read_capped(body: &mut ureq::Body, cap: usize) -> Result<(Vec<u8>, bool), HopError>;
```

The headers are webfetch.md §3.6's: `User-Agent` built from `env!("CARGO_PKG_VERSION")` and
`env!("CARGO_PKG_REPOSITORY")`, the `Accept` string verbatim, nothing else beyond `ureq`'s own
`Host` and `Accept-Encoding`. `HopError` distinguishes DNS, blocked address (carrying the address
and the verdict), connect, TLS, timeout and protocol failures.

`testserver.rs`: a `TcpListener` on `127.0.0.1:0` and a thread serving a script — per request
path: a status, headers, body chunks, optional delays between chunks — recording every accepted
connection and every request head, so tests can assert what reached it and what did not.

**Tests first:** the config test (`proxy()` is `None`, `max_redirects()` is 0,
`http_status_as_error()` is false, a global timeout is set); the resolver answers its host and
refuses another; a table answer `[93.184.216.34, 127.0.0.1]` is refused as a whole and the test
server sees no connection; the production classifier refuses `127.0.0.1` on a second listener's
port while the allowance admits the test server's own; a `302` comes back as a response, not
followed; the request head carries the user agent and `Accept`, no `Cookie`, no `Authorization`;
`read_capped` stops at the cap on a body larger than it, and on a gzip body it counts **decoded**
bytes; a server that stalls after the head runs into the deadline.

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
    Blocked { host: String, address: IpAddr, range: &'static str, what: &'static str },
    Binary { content_type: String },
    TooLarge { declared: u64 },
    UnsupportedCharset { charset: String },
    TooManyRedirects { last: FetchUrl },
    Dns { host: String, detail: String },
    Connect { detail: String },
    Tls { detail: String },
    Timeout { after: Duration },
    Protocol { detail: String },
}
```

The loop is webfetch.md §4: one deadline for the whole call; 301/302/303/307/308 with a
`Location` are redirects; `from.join(location)` (a refusal is `BadRedirect`); `same_host` → resolve
and vet again and continue, counting against `MAX_REDIRECTS` (`TooManyRedirects` past it); a
different host → `Redirected`, with no request to it. Then the content gate of §3.4, **from the
headers, before reading the body**: binary types → `Binary`; a declared `Content-Length` over
`MAX_BODY_BYTES` → `TooLarge`; then `read_capped(MAX_BODY_BYTES)`; the NUL sniff over
`BINARY_SNIFF_BYTES`; the charset rules (UTF-8 lossy; a Windows-1252 table for the four
Latin-1/1252 labels; anything else `UnsupportedCharset`); BOM and control-character removal; HTML
through `html::to_markdown` with a link closure built on `join` and `MAX_LINK_URL_BYTES`; other text
cut to `max_text_bytes` at a line boundary in the second half of the budget, else at a character
boundary (jcode's `truncate_output`). The text of a non-2xx status goes through the same path into
`Status`. `received_bytes` is the decoded body length read.

**Tests first**, all against the test server: an `http` → `https`-shaped same-host redirect chain
of two followed and `requested`/`url` reported; a cross-host redirect (`a.test` → `b.test`, both
resolving to the server) returned as `Redirected` with **no** request for `b.test` recorded; six
redirects → `TooManyRedirects`; `Location: file:///etc/passwd` → `BadRedirect`; a same-host hop
whose second resolution is refused → `Blocked`; `image/png` → `Binary` with the body never read
(the server records an aborted write or no read); `Content-Length: 6000000` → `TooLarge` likewise;
an undeclared 6 MB `text/plain` body → `Page` with `truncated`; a NUL in `text/plain` → `Binary`;
`charset=windows-1252` with `0x93`/`0x94` → curly quotes; `charset=shift_jis` →
`UnsupportedCharset`; HTML with a hidden `div` → the sentinel absent; a 404 with an HTML body →
`Status` with converted text; a slow drip → `Timeout` inside the budget. And the boundary that
proves the whole crate: `Fetcher::new()` against a live loopback listener → `Blocked`, the listener
accepted zero connections.

**Gate:** `cargo nextest run -p hephaestus-fetch`; `cargo clippy -p hephaestus-fetch --all-targets -- -D warnings`.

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
    Unpinned { host: String, summary: String },
    Malformed { reason: String },
}
```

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
  §6.5's text with `summary` spliced in verbatim.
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
verbatim, and "not the model"; Plan over an inner `Ask` for `bash` still gives exactly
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
    BlockedAddress { host: String, address: String, range: String, what: String },
    Binary { content_type: String },
    TooLarge { declared: u64, limit: u64 },
    UnsupportedCharset { charset: String },
    TooManyRedirects { limit: u32, last: String },
    NotConfigured,
}
pub enum WebFailure { Dns { host: String, detail: String }, Connect { detail: String },
    Tls { detail: String }, Timeout { after_ms: u64 }, Protocol { detail: String } }
```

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

## Task 9: `tools` — the `webfetch` tool

**Files:** `crates/tools/src/tools/webfetch.rs` (new), `crates/tools/src/tools/mod.rs`,
`crates/tools/src/lib.rs`, `crates/core/src/config.rs` (one test). **Depends on:** Task 8.
**Not** added to `catalog()` — that is Task 13 (Global Constraint 10).

One `Tool` impl, `name() == "webfetch"`:

- `input_schema()`: webfetch.md §3.1's schema through `schema::object`, `schema::string` and
  `schema::integer(_, 100)`; a private `#[serde(deny_unknown_fields)] Args { url: String,
  max_bytes: Option<u64> }`.
- `description()` and `prompt_snippet()`: §3.1's texts verbatim, `&'static str`.
- `execute`: clamp `max_bytes` to `[WEBFETCH_MIN_TEXT_BYTES, WEBFETCH_MAX_TEXT_BYTES]` (default
  the maximum), call `ctx.web.fetch(&args.url, cap)`, and map **exhaustively**: `Page` → `Ok`
  with §3.2's frame; `Redirected` → `Ok` with §3.3's text; `Status` → `ToolFailure::failed` with
  the status line and the text cut to `WEBFETCH_STATUS_EXCERPT_BYTES` inside the same frame;
  `Refused(InvalidUrl)` → `invalid_args`; every other `Refused` → `failed` with §3.3's wording;
  `Failed(Timeout)` → `timed_out`; every other `Failed` → `failed`. **The tool never parses
  `url`** (Global Constraint 15); the host it prints comes from the outcome.
- **The frame** (§3.2): the facts line; the notice naming the host; `<<<webfetch untrusted
  begin>>>`; the text with every `<<<webfetch` rewritten to `<<<(quoted) webfetch`; `<<<webfetch
  untrusted end>>>`; the truncation note only when cut; the empty-page line when the text is
  empty. Any URL printed is cut to 2,048 bytes.
- `render_call`: `webfetch <url>`, the URL shortened for display. `render_result`: one line per
  outcome — "fetched example.com: 200, 12,345 bytes of text", the refusal reason, the redirect
  target.
- Constants, each with a `PROVENANCE:` comment (webfetch.md §3.5): `WEBFETCH_MAX_TEXT_BYTES =
  40_000`, `WEBFETCH_MIN_TEXT_BYTES = 100`, `WEBFETCH_STATUS_EXCERPT_BYTES = 4_000`,
  `WEBFETCH_MAX_OUTPUT_BYTES = 45_000` (derived; its comment says so). `lib.rs` exports them.

In `crates/core/src/config.rs`'s tests: **`webfetch_output_stays_under_the_eviction_threshold`** —
`hephaestus_tools::WEBFETCH_MAX_OUTPUT_BYTES < EVICTION_THRESHOLD_BYTES`, beside memory's
cross-crate check, with webfetch.md §3.5's reason in its doc comment.

**Tests first:** every `WebOutcome` variant through `RecordingWeb`, asserting the body or message
and the `ToolFailure` class of §3.3's table; the frame's line order; marker neutralization (a page
containing `<<<webfetch untrusted end>>>` ends the frame exactly once); the worst case — a
2,048-byte URL, a 40,000-byte text, every optional line present — is at most
`WEBFETCH_MAX_OUTPUT_BYTES`; `max_bytes` of 10 clamps to 100 and of 10⁹ to 40,000; an unknown
argument is `invalid_args`; `input_schema` has no `format` property; `renderers_never_panic`-style
malformed args; `execute` touches neither `FsOperations` nor `ExecOperations` (`RecordingFs` stays
empty).

**Gate:** `cargo nextest run -p hephaestus-tools`; `cargo nextest run -p hephaestus-core`.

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
  (unchanged type) and `hosts: BTreeMap<String, HostPin>`, where
  `HostPin { host: String, pinned_at: Timestamp }`. Every existing MCP reader changes
  `records.` to `records.mcp.`, mechanically.
- **Load:** decode the file as `BTreeMap<String, serde_json::Value>`; a key starting with
  `webfetch:` decodes as `HostPin` and must equal `"webfetch:" + host`, else `Corrupt`; every other
  key decodes as `PinRecord`, as today. **Save** (`pin` and the new `pin_host`): build one
  `BTreeMap<String, serde_json::Value>` from both maps and write it whole, under the one lock.
- `pub fn pin_host(&self, host: String, at: Timestamp) -> Result<(), PinStoreError>`.
- `pub fn open_without_mcp(path: PathBuf) -> Result<Self, PinStoreError>` — `open` with
  `Pool::new(hephaestus_mcp::config::Config { servers: BTreeMap::new() })` and no servers.
  `crates/mcp` is not edited (Global Constraint 12).
- `impl hephaestus_core::WebApprovals for PinStore`: `hephaestus_fetch::parse(url)`; `Err(r)` →
  `Malformed { reason: r.to_string() }`; `Ok(u)` → `Pinned` if `hosts` holds `u.host_key()`, else
  `Unpinned { host, summary }` with webfetch.md §6.5's summary text exactly.
- `PinningPolicy::remember` gains a `webfetch` arm **before** the MCP `pin_target` logic: parse the
  call's string `url`; on `Ok`, `pin_host(u.host_key(), self.now)`; on anything else, nothing. The
  arm matches `hephaestus_core::policy::WEBFETCH_TOOL_NAME`.

**Tests first:** a file in today's MCP-only format loads and saves byte-identically; a mixed file
round-trips byte-identically and sorts hex keys ahead of `webfetch:` keys; a host record under the
wrong key is `Corrupt`; `pin_host` then `status` → `Pinned` for any path and port on that host and
`Unpinned` for a subdomain; `status` of `ftp://x` → `Malformed`; `PinningPolicy::remember` on an
`AllowAlways`'d `webfetch` call pins its host, and on a malformed URL pins nothing;
`open_without_mcp` on a fresh directory creates the file `0600` in a `0700` directory; every
existing `mcp_pins.rs` test passes unedited apart from the mechanical `records.mcp` rename.

**Gate:** `cargo nextest run -p hephaestus-server`; `python3 scripts/check_boundaries.py`.

## Task 11: `server` — the adapter, the ingredients, the turn seam, the children

**Files:** `crates/server/src/web_ops.rs` (new), `crates/server/src/dispatch.rs`,
`crates/server/src/delegate.rs`, `crates/server/src/lib.rs`. **Depends on:** Tasks 6, 8, 9, 10.
**Coordination:** the state-dir plan edits `LiveIngredients`, `RediscoveringNoProviders` and
`LiveIngredients::build` in the same file (this plan's preamble) — not concurrently, and compose
on rebase.

- **`web_ops.rs`**: `pub struct WebAdapter { fetcher: hephaestus_fetch::Fetcher }` implementing
  `hephaestus_core::WebOperations`: `parse(url)` (`Err` → `Refused(InvalidUrl)`), then
  `self.fetcher.fetch(&u, max_text_bytes)`, then an **exhaustive** field-by-field map of every
  `Fetched` variant into `WebOutcome` (the `vcs_map.rs` precedent). No `_` arm.
- **`AgentIngredients`** gains two defaulted methods: `fn web(&self) -> Option<Arc<dyn
  WebOperations>>` and `fn pins(&self) -> Option<Arc<PinStore>>`, both `None` by default, so every
  test double compiles unchanged.
- **`LiveIngredients`** holds `web: Arc<WebAdapter>` (built in `new`, no IO — `Fetcher::new()`
  connects to nothing) and `pins: Option<Arc<PinStore>>`. `with_mcp` sets `pins` to the bundle's
  store. New `pub fn with_pin_store(self, path: PathBuf) -> Result<Self, PinStoreError>` opens
  `PinStore::open_without_mcp`; its doc states Global Constraint 18. `web()` and `pins()` answer
  `Some`. `build()` replaces the returned policy with
  `AllowlistPolicy::v1().with_web_approvals(pins)` when `pins` is `Some`, so a **child's** policy
  carries the host approvals (webfetch.md §6.5).
- **`RediscoveringNoProviders`** gains `with_pin_store` and carries the store onto every
  `LiveIngredients` its `rediscover` builds, exactly as it carries the MCP bundle — one store, never
  reopened.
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
  Their child policy needs no change beyond `build()`'s.

**Tests first:** `WebAdapter` maps a malformed URL to `InvalidUrl` with no network; with MCP
configured, `pins()` and `mcp()`'s store are `Arc::ptr_eq`; `with_pin_store` makes `pins()` `Some`;
`build()`'s policy answers `Allow` for a pinned host and `Ask` for another;
`inline_and_threaded_turns_install_the_same_three_seams` gains `agent.set_web(` in its forbidden
direct-call list and is renamed `…_install_the_same_seams`;
`channel_turn_delegate_run_does_not_wire_…` gains an assertion that `agent.set_web(` **is**
present in `ChannelTurnDelegate::run`, and a sibling asserts the same for `TurnDelegate::run`; a
`rediscover()`-built `LiveIngredients` carries the same pin store `Arc`.

**Gate:** `cargo nextest run -p hephaestus-server`; batch gate `cargo nextest run --workspace`.

## Task 12: `cli` — the pin store opens on every daemon start

**Files:** `crates/cli/src/main.rs`. **Depends on:** Task 11. **Never concurrent** with a
state-dir task on the same file.

In `server_for` (webfetch.md §6.4): `ensure_pins_dir_is_owner_only(&mcp_pin_path)` runs for every
server, not only with MCP — its doc comment is updated to say why. Then, in both branches
(`LiveIngredients` and `RediscoveringNoProviders`): MCP configured → `with_mcp` exactly as today,
including its hard failure; MCP not configured → `with_pin_store(mcp_pin_path)`, and on `Err` print
one line to stderr and continue with no store. The line comes from a pure builder,
`webfetch_pins_unavailable_warning(&PinStoreError) -> String` ("webfetch approvals cannot be
remembered: <error>; every fetch will ask"), split out like `mcp_config_ignored_warning`. The
parameter keeps its name; its doc says the file now holds host pins too.

**Tests first:** the warning builder's text; the branch choice expressed as a small pure function
(`fn pin_store_plan(mcp_configured: bool) -> PinStorePlan`) with both arms tested — this file's
tests cannot set environment variables (`std::env::set_var` is `unsafe` and the crate forbids it).

**Gate:** `cargo nextest run -p hephaestus-cli`.

---

# Part V — the switch-on

## Task 13: the catalog append, the goldens, the partitions, the hooks name

**Files:** `crates/tools/src/catalog.rs`, `crates/tools/tests/catalog.snapshot.txt`,
`crates/tools/tests/catalog_with.snapshot.txt`, `crates/core/src/policy.rs` (tests only),
`crates/hooks/src/names.rs`. **Depends on:** Tasks 7, 9, 11, 12 (Global Constraint 10).
**Exclusive:** the only agent on `policy.rs`.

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
  `lattice_auto_widens_exactly_one_cell`'s tool list (still exactly one widened cell, `bash`'s);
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

---

# Part VI — the proof, and the clients

## Task 14: `server` — the end-to-end proof

**Files:** `crates/server/tests/webfetch_e2e.rs` (new). **Depends on:** Task 13.

A real `Server`, a scripted provider issuing `webfetch` calls, a scripted `WebOperations` double,
and a real temporary pin store (`PinStore::open_without_mcp` under a temp directory) — through an
ingredients type that answers `web()` and `pins()` and builds its policy the way `LiveIngredients`
does. One named test per measurement of webfetch.md §0.1 (3), plus (2):

1. **`unpinned_host_asks_and_allow_always_pins_it`** — the first fetch appends `ApprovalRequested`
   whose summary is §6.5's text; the approver answers `AllowAlways`; the pin file now holds
   `webfetch:example.test`; a second fetch to `https://example.test:8443/other` appends **no**
   `ApprovalRequested`.
2. **`plan_mode_fetches_a_pinned_host_and_denies_another`** — after `session/setMode` to Plan, the
   pinned host's `ToolResult` is the page; another host's is `Synthetic { Denied }` carrying
   `plan_fetch_denial`'s text; no `ApprovalRequested` either way.
3. **`a_child_fetches_only_pinned_hosts`** — `[subagents] enabled`, a `task` whose child fetches the
   pinned host (a page) and another (denied, the summary inside `NoAsk`'s text).
4. **`approval_cannot_widen_the_guard`** — the production `WebAdapter` over `Fetcher::new()`, a live
   `TcpListener` on `127.0.0.1:0`, the host `127.0.0.1` pinned so the policy allows it: the result
   is `Failed` naming a loopback address, and the listener accepted **zero** connections
   (non-blocking accept after the turn).

**Gate:** `cargo nextest run -p hephaestus-server --test webfetch_e2e`.

## Task 15: `web/` — work rows, the approval card, tool cards

**Files:** `web/src/ui/workGroups.ts`, `web/src/ui/workGroups.test.ts`,
`web/src/runtime/approvals.ts`, `web/src/runtime/approvals.test.ts`, `web/src/projection/tools.ts`,
and its test file. **Depends on:** nothing — it keys on the name string. **Parallel with:**
anything.

- `workGroups.ts`: `Bucket` gains `"web"`; `BUCKET_OF` gains `["webfetch", "web"]`; `PHRASES`
  gains `web: ["Fetched a page", "Fetched pages"]` (past) and `["Fetching a page", "Fetching
  pages"]` (present). The `PHRASES` comment's provenance note covers the new copy.
- `approvals.ts`, `singleArgumentText`: `webfetch` with a string `url` returns the URL verbatim.
  **No URL parsing in the client** (webfetch.md §9.2) — a comment says why.
- `projection/tools.ts`, `argsSummary`: `webfetch` with a string `url` picks the URL. The doc
  comment's port reference names the TUI arm Task 16 adds.

**Tests first:** one and two `webfetch` calls label "Fetched a page" / "Fetched pages" settled and
"Fetching a page" / "Fetching pages" running; mixed with `bash`, first-appearance order holds;
`"webfetch"` joins the list in "every phrase differs from its past form"; `singleArgumentText` and
`argsSummary` return the URL, and fall back to JSON for a missing or non-string `url`.

**Gate:** `npm --prefix web run check`.

## Task 16: `crates/tui` — the two parity arms

**Files:** `crates/tui/src/chat.rs`, `crates/tui/src/screens/approval.rs`. **Depends on:**
nothing. **Parallel with:** anything.

`args_summary` and `argument_lines` each gain `"webfetch" => args.get("url").and_then(|v|
v.as_str())`. Doc comments name `webfetch` beside `bash` and the file tools.

**Tests first:** each function returns the URL for a `webfetch` call and pretty JSON when `url` is
missing.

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
host; "Allow once" yields a work row reading "Fetched a page"; a second fetch asks again; "Allow
always" makes the third run with no card.

**Gate:** `cargo test -p hephaestus-gateway --example scripted_daemon` (CLAUDE.md: `-p` alone never
runs an example's tests); the Playwright run belongs to Task 18.

---

# Part VII — closure

## Task 18: the census, the documentation, the experiment record

**Files:** `docs/design.md`, `docs/design/{tools-crate,mcp,permission-modes,auto-mode,hooks,subagents,core-crate,webfetch}.md`,
`CLAUDE.md`, `AGENTS.md`, `docs/experiments/README.md`, `docs/plans/webfetch-plan.md`.
**Depends on:** every task.

**The census — measured, never asserted.** Against Task 1's baseline, each with the command that
produced it, verbatim in the completion record below:

- the three version constants unchanged; `Request::METHODS`, `Response::VARIANTS`,
  `Notification::METHODS`, `Capability` arms, `ErrorData::VARIANTS`, `JournalEvent::VARIANTS`
  unchanged; `SurfaceEvent::VARIANTS == 5`;
- `catalog()` and `catalog_with(mcp: true)` each **+1**, `webfetch` last; `MAPPED` **+1**;
- `git diff --stat <baseline>..HEAD -- crates/events crates/protocol crates/providers crates/sandbox
  crates/vcs crates/mcp crates/gateway/src web/src/wire` **empty** (Global Constraint 12);
- `git diff <baseline>..HEAD -- scripts/check_boundaries.py` shows exactly the three edits of
  Global Constraint 13;
- `Cargo.lock` **+1** package, the member; `cargo tree -p hephaestus-fetch -e normal` has **zero**
  `tokio`;
- the forced-line prediction of webfetch.md §10 (8 `ToolContext` sites, 2 `install_turn_seams`
  sites, 0 forced in `crates/tui` and `crates/cli`) against the diff, each miss named as a
  falsified sub-prediction, not smoothed over.

**The pipeline gates, once:** `cargo nextest run --workspace`; `cargo clippy --all-targets -- -D
warnings`; `python3 scripts/check_boundaries.py`; `npm --prefix web run check`; `npm --prefix web
run e2e`; `cargo test -p hephaestus-gateway --example scripted_daemon`.

**The hand-check — the coordinator's, owed and never claimed by a test:** a real daemon and a real
public page; the real approval card (screenshot); "Allow always"; a second fetch with no card; in
Plan, a pinned host fetched and another denied with §6.5's text; and
`http://127.0.0.1:11434/api/tags` asked, approved and refused. Recorded with what was seen.

**The documentation:** every amendment of webfetch.md §13, each written as a dated delta over the
current text, never a replacement of a sibling's sentence. The experiments README gains the
**Web fetch** row: §0.1's hypothesis and a result block answering measurements (1)–(4) item by
item. CLAUDE.md gains the `fetch` crate-table row, `fetch` in `server`'s row, `webfetch` in `tools`'
row, and one closing paragraph in the house style naming the version cost, the boundary deltas and
every falsified sub-prediction. webfetch.md §0.1 gains its "Answered" paragraph and §14 its
closure tally — every question still open, none answered in passing (Q1, Q2 and Q3 are the
user's).

**Done:** every number above recorded with its command; every citation in every amended section
resolves; §0.1 answered item by item.

---

## After Task 18

Nothing here is scheduled. Each item has a trigger in webfetch.md §14 and is not built
pre-emptively: a proxy that keeps the guard (Q1), Auto asking for pinned hosts (Q2), special-token
neutralization (Q3), an off switch (Q4), wildcard pins (Q5), pin housekeeping (Q6), the guard's
residuals (Q7), charsets and PDFs (Q8), a cache (Q9), framing evicted results (Q10), and the
child-MCP repair (Q12).

## Open questions this plan does not answer

webfetch.md §14 holds all twelve. Three are the maintainer's to answer and **no task may answer
them in passing**: Q1 (honour a proxy?), Q2 (should Auto ask even for pinned hosts?), Q3 (where
special-token neutralization belongs). Q11 is the one coordination point with the concurrent
state-dir plan, and Task 12's own text carries it.
