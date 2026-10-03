# Web Search — Design Spec

`webfetch` reads one page ([webfetch.md](webfetch.md)). `websearch` finds pages: the model sends one
query to a search provider and gets a short list back (title, URL, snippet); it reads a hit in full
with `webfetch`. webfetch.md left search out — "a search tool is a separate question with a
provider in it" — and this answers that question.

Parent decision records: **[webfetch.md](webfetch.md)** — §3.7 (neutralizing text), §5 (the address
guard), §6 (host pins), §7.5 (the `WebOperations` seam), §9.1 (hooks); **[mcp.md](mcp.md)**
§6.2–§6.5 (the pin store); **[permission-modes.md](permission-modes.md)** §3.2;
**[auto-mode.md](auto-mode.md)** §5; **[subagents.md](subagents.md)** §5.3;
**[hooks.md](hooks.md)** §5.4.

Status: **shipped 2026-10-03**, `PROTOCOL_VERSION` 24 (batch 1: `f136891`, branch `gui-design`).
Cost, as deltas: `PROTOCOL_VERSION` +1 (one method, `websearch/key`; no new `Capability` arm);
`events::SCHEMA_VERSION` +0 and `DB_SCHEMA_VERSION` +0 (a key is never an event or in the database);
`catalog()` +0; hooks `MAPPED` 7 → 8; new crates 0; new dependencies 0. CLAUDE.md's dispatch-thread
IO list gains entry 4.

---

## 1. The user's rulings, 2026-10-03

- **Tavily first, behind a provider seam**, so more providers can be added later (§7).
- **The user types the key** — in the app's Settings, which is write-only (a key goes in and never
  comes back out), or with `hephaestus configure web-search` in a terminal.
- **The key is never stored in the repo or the project folder**, so it can never be committed.
- **Every search sends the query to the provider**, so it asks first, once per provider. "Allow
  always" remembers the provider.
- **With no key configured, the tool is not offered to the model at all.**

## 2. Names

- Tool `websearch`; provider id `tavily`; display name `Tavily`; hooks name `WebSearch`.
- **Which spelling goes where.** The id (`tavily`) is a key: the pin file's `websearch:` key and
  the `websearch/key` answer. The display name (`Tavily`) is a word: it is what
  `SearchOutcome`'s `provider` carries, so every sentence the tool writes to the model says
  `Tavily`. Nothing branches on the display name. (A first build put the id there, and a live check
  read `tavily rejected the API key`.)
- **Pin key** `websearch:tavily` in the existing pin store (`mcp-approvals.json`). A *pin* is a
  remembered "Allow always".
- **Credentials file** `<state root>/credentials.json` (state root: `$HEPH_STATE_DIR`, else
  `~/.hephaestus`), mode `0600` in a `0700` directory, written atomically (temp file, then rename).
  Shape `{"web_search":{"tavily_api_key":"tvly-…"}}`. A missing file means no key.
- **Env override** `TAVILY_API_KEY` (trimmed; empty means unset). It wins over the file.
- **Protocol method** `websearch/key`: params `{"action":"status"}`, `{"action":"set","key":"…"}` or
  `{"action":"clear"}`; result `{"provider":"tavily","configured":bool,"source":"env"|"file"|null}`.
  It never echoes a key, and being daemon-level it is never written to any session's event log.
- **Tavily request.** `POST https://api.tavily.com/search` with `Authorization: Bearer <key>` and
  body `{"query":"…","max_results":N,"search_depth":"basic","include_answer":false,
  "include_raw_content":false}` — one credit. A 2xx answer holds `results` (title, url, content,
  score, optional published_date); 401 means the key was rejected, 429/432/433 a rate or plan limit.
- **Approval card summary** (written by the server): `Web search sends your query to Tavily
  (api.tavily.com). "Allow always" approves every later Tavily search.`

## 3. Permission

A pin is per provider, not per query: the decision depends on where the query goes, never on what
it says. `speculation_safe("websearch")` is false (an early start would skip the gate), and
`websearch` is read-only for Plan.

| Mode | Provider pinned | Not pinned |
|---|---|---|
| Ask (default) | runs | asks, with the summary above |
| Plan | runs | denied with a Plan text — Plan never asks |
| Auto | runs | asks — `Auto` widens nothing for search |
| A child (`NoAsk`) | runs | denied, the summary carried verbatim |

## 4. What was built, crate by crate

**`fetch`.** `Fetcher::post_json` and its outcome `Posted` (`crates/fetch/src/post.rs`): one JSON
POST with a bearer key. It is `fetch` with another request, not a second client — the same name
rules, address guard, proxy route, TLS check, deadline and byte budget. A key adds four rules:
`https` only (`Posted::NotHttps`, before any lookup); a redirect is returned as a status, never
followed; any status is an answer, so a 401's reason survives; and the key is replaced by
`[redacted]` in everything that comes back.

**`tools`.** `SearchHit`, `SearchOutcome`, a defaulted `WebOperations::search` (default:
`NotConfigured`), `CatalogFeatures.websearch`, and the tool (`crates/tools/src/tools/websearch.rs`).
`catalog()` never lists it; `catalog_with` appends it after the built-ins, before the MCP pair.
Arguments: `query` (1–400 characters) and `max_results` (1–10, default 5), nothing else. Output is
framed as untrusted web content exactly like `webfetch` (same neutralizing pipeline, same markers):
numbered hits with `URL:`, `Snippet:` and `Published:` lines, cut at a hit, never inside one.
Limits: title 300 bytes, snippet 1,000, date 64, whole result 20,000. No type here can carry a key.
The tool's own words in what it returns are plain ASCII (`Settings > Web search`, no arrows or
dashes, straight quotes): the web client flags any other character on a tool card, so only text
from the web can raise that warning. `every_fixed_message_is_plain_ascii` drives every outcome and
checks it. (The one exception is `render_call`'s `…` on a query over 80 characters, from
`webfetch`'s shared `shorten`; that card line is not returned to the model.)

**`core`.** `WEBSEARCH_TOOL_NAME`; `WebApprovals::search_status`, whose default answer is "not
pinned"; `AllowlistPolicy` asks until the provider is pinned and never reads the arguments; a Plan
cell with its own text (`plan_search_denial`).

**`hooks`.** `("websearch", "WebSearch")` in `MAPPED`. Arguments travel as written, so a claude-code
hook that reads `tool_input.query` works unchanged.

**`protocol`.** `Request::WebsearchKey(WebsearchKeyAction)`, `Response::WebsearchKey`,
`WebsearchKeySource`, and `SecretString`, whose `Debug` prints `[redacted]`. The method joins
`Capability::Models`. The generated TypeScript in `web/src/wire/generated/` follows.

**`server`.** `credentials.rs`: `CredentialStore` — the env key (read once, at daemon start) wins;
the file is read afresh per call, so a key saved from a terminal reaches the next session.
`web_ops.rs`: `WebAdapter::search` reads the key per search, builds Tavily's body, calls
`post_json` and maps `Posted` to `SearchOutcome` (`tavily_outcome`, no catch-all arm); no key means
`NotConfigured` and nothing is sent. `mcp_pins.rs`: provider pins share the host pins' file, lock
and writer, and never approve each other. `dispatch.rs`: `websearch/key`, and `catalog_features()`,
the one place both config flags are computed, so the `Preamble` (a session's fixed opening, tool
list included) and the `Agent` list the same tools; a store error there means "no key", never a
failed `session/create` — the one dispatch-thread IO this feature takes.

**`cli`.** `hephaestus configure web-search [--status | --clear]` (`crates/cli/src/configure.rs`):
a hidden prompt on `/dev/tty` (echo off, restored whatever happens), or one line from stdin when
piped. It starts no daemon and opens no project. A key given as an argument is refused.

**`tui`** shows the query on the approval and tool cards; it has no key entry. **`web`**: Settings
gains a "Web search" row (`ui/WebSearchKey.tsx`: a password field, Save, and Remove for a key in the
file) whose status reads `Key saved. New sessions can search the web.` Work rows read `Searched the
web` / `Ran web searches`.

## 5. Key handling rules

A key is never logged, printed, put in an event, put in a `Debug` string, sent to the model, passed
on a command line, or read from the project folder (`hephaestus.toml`, a repo `.env`). It is sent
only as the `Authorization` header, over https, and a key-bearing request never follows a redirect.
Any provider error text shown anywhere has the key replaced by `[redacted]` first. As built:

- **By type.** `SecretString` and the server's `ApiKey` print `[redacted]` always. No
  `CredentialError` holds text that could contain a key; a parse failure drops serde's own message.
- **Scrubbed twice.** `post_json` replaces the key in the body and every failure string;
  `tavily_outcome` scrubs each provider string again; the web client masks `tvly-…` shapes too.
- **No argv, no project.** `configure` refuses a key on the command line with a fixed sentence (argv
  lands in shell history and `ps`). The store is built only over an absolute state directory.
- **A loose file is refused, not repaired**: a symlink, a non-regular file, another owner, or any
  group or other permission bit; the message names `chmod 600 <path>`. A save refuses the same.
- **Write-only in Settings.** The typed text lives in the input and one `useState` until Save, never
  in `localStorage`, a URL or a log; the app state holds only the daemon's answer.

## 6. Reference practice, and the research it rests on

Read 2026-10-03 from `reports/` and the reference repos themselves:

- **openclaw**: about fifteen providers, picked by which key is present. Key file `0600` under the
  user's home, an env override, the key only in a header and scrubbed from error text, and **keys
  from a repo's `.env` refused** (`src/infra/dotenv.ts`). All copied but the provider count.
- **deepseek-harness**: refuses a credential file that group or world can read; its settings card
  writes the key and never reads it back; key-bearing requests never follow redirects. Copied. It
  also **trusts the project's `.env`** (`packages/boot/app-boot/src/index.ts`) — the leak path this
  design refuses: the project folder is never a source for the key.
- **hermes**: keys in `~/.hermes/.env` at `0600` (`hermes_cli/config.py`) — a home-directory file.
- **opencode**: Exa key in a URL query string (`packages/opencode/src/tool/mcp-websearch.ts`). URLs
  reach proxies, logs and error text; here the key is a header and nothing else.
- **Providers.** Brave's free tier closed to new accounts in February 2026 (now a $5/month credit);
  Tavily gives 1,000 free searches a month, which is why it is first.

## 7. Adding a second provider

The seam — a trait `tools` defines and `server` implements — is
`WebOperations::search(query, max_results) -> SearchOutcome`. A second provider is:

1. **An adapter** in `crates/server/src/web_ops.rs` beside `tavily_request_body` and
   `tavily_outcome`: one pure function builds the request, one maps `Posted` to `SearchOutcome`.
   `WebAdapter::search` reads only the Tavily key today, so it also needs a rule for choosing.
2. **A provider id and a display name**, two strings (`SEARCH_PROVIDER_ID` and
   `SEARCH_PROVIDER_NAME` in `web_ops.rs`). The `websearch/key` answer and `pin_search` already carry
   the id and `SearchOutcome` the name, so there is no new wire type.
3. **A pin key**, `websearch:<id>`; the pin file's prefix is generic. `search_status()` and the card
   summary name Tavily today and gain a provider argument.
4. **A key field**: another field under `web_search` in `credentials.json` (a store keeps fields it
   does not own), another env variable, a `provider` field on `websearch/key`'s params (one more
   `PROTOCOL_VERSION` bump) and a second Settings row.

A provider that wants another header or a GET needs a sibling of `post_json`.

## 8. Follow-ups

- **More providers** (§7). One adapter exists, so the seam has not met a second user.
- **Ctrl-C at the hidden prompt** can leave the terminal echo off until the shell redraws its
  prompt (`stty echo` fixes it).
- **A key added mid-session reaches new sessions only.** The tool list is part of the `Preamble`,
  fixed when the session is created; the env key is read when the daemon starts. Settings says so.
