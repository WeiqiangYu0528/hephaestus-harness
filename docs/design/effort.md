# Thinking level — a turn says how hard the model thinks

Status: **LANDED 2026-10-08** on branch `gui-design`. `PROTOCOL_VERSION` 29. Parent decisions:
[providers-crate.md](providers-crate.md) §2.1 (`RequestParams`), [provider-wiring.md](provider-wiring.md) §3.9.

---

## 1. What it is, and the ruling

The harness used to send no reasoning-effort field, so a thinking model always ran at its own default. A turn can
now name a **level** (`none`, `low`, `medium`, `xhigh`, ...) from the levels its model reports.

**The user's ruling, 2026-10-06 (binding).** They asked whether adjusting effort "just changes the prompt", given
that they have one model. It does not: the level is a field in the API request, and the prompt is untouched. They chose:

> "Picker in composer: a small control beside the model picker, showing the levels the model reports
> (for qwen: Off, Low, Medium, Xhigh). Per session, changeable between turns."

The peers send a request field too. Codex sends `reasoning: { effort }` (`codex/codex-rs/codex-api/src/common.rs`,
`struct Reasoning`). OpenCode maps one setting to each provider's option, `reasoningEffort` for OpenAI-style APIs
(`opencode/packages/opencode/src/provider/transform.ts`). Claude Code's `/effort` rides the request (changelog 2.1.251:
the API error "effort … is not supported when thinking is disabled").

## 2. The request

`RequestParams::reasoning_effort: Option<String>` (`crates/providers/src/config.rs`) holds a level **name**; the
crate keeps no list of names. A **dialect** is a wire format, and the two treat the field differently.

- **OpenAI-compatible.** `shape_openai` adds the top-level body field `"reasoning_effort": "<level>"`. `None` adds
  nothing, not even a `null`, so that request is byte-identical to one built before the field existed (a golden test
  pins it). Measured on the user's machine, 2026-10-06 (Ollama 0.34.4, `qwen3.8:27b-mlx`, `/v1/chat/completions`):
  `"none"` turned thinking off (a one-line sum took 0.5 s and 3 completion tokens, instead of about 50); `"low"`,
  `"medium"` and `"xhigh"` all kept it on.
- **Anthropic.** `shape_anthropic` drops the field (a test pins that the bytes do not change). Its doc comment says
  why: the harness does not ask Anthropic for extended thinking yet, and that needs signed thinking blocks carried
  through tool use, which the shaper drops today when they are unsigned.
- **The params digest covers it.** `params_digest_value` (`crates/providers/src/shape.rs`) hashes the request's
  non-prefix parameters into `RequestStarted.params_digest`. The level joins the hash only when set, so a request
  with no level digests as before (a test pins the old value). Both dialects share the rule.

## 3. Where levels come from

The levels are the model's own names, never a built-in list. A **profile** is one model entry in the config.

**Config.** Two optional keys on `[provider]` and each `[models.<name>]` (`ProviderProfile`,
`crates/core/src/ingredients.rs`). `reasoning_efforts = ["none", "low", "medium", "xhigh"]` lists what the model
accepts, in the order to show them. `reasoning_effort = "low"` is the level sent when a turn does not choose; omit
it to send nothing. `cli`'s loader refuses a `reasoning_effort` outside its own non-empty list, because Ollama
answers an unknown name by silently using the model's default. An explicit config is **never probed**.

**Discovery** (no config at all, provider-wiring.md §3.9). After listing Ollama's models (at most 20), it asks each
once: `POST /api/show {"model":"<tag>"}`, through the new `Transport::post_json`. The user's model answers
`"thinking":{"values":[false,"low","medium","xhigh"],"default":"medium"}`. In `values`, `false` becomes `"none"`,
`true` is skipped, and strings are kept as written and in order: here, `none, low, medium, xhigh`. That is the
profile's `reasoning_efforts`. `thinking.default` is read the same way and kept as `reported_effort_default` (not a
TOML key). Discovery never sets `reasoning_effort`: sending nothing already means the model's default.

A missing, malformed, over-1 MiB (`DISCOVERY_SHOW_MAX_BODY_BYTES`; the user's model sent 24,262 bytes) or HTTP-error
answer means "no levels" for that model, silently: an older Ollama has no such key. **No answer at all** (refused,
timed out) ends the probe, to keep startup bounded: twenty timeouts in a row would hang the launch.

**No levels, no picker.** A model that lists none gets no picker, and the server refuses any level for it (§4). If
discovery found it, it is never sent the field. An explicit profile still gets its own `reasoning_effort`, if set.

## 4. Per turn, not per session

The level rides each `turn/submit` as `effort` (§5). The server keeps no per-session level, and no method sets one.

1. **The check.** `Server::effort_refusal` (`crates/server/src/dispatch.rs`) runs after the session is read and
   before anything is appended or a provider is built. It finds the session's model in the roster (the list
   `models/list` returns) the way `resolve_profile` does, and accepts a level only if that model's `efforts` lists
   it, spelled exactly. Otherwise: `-32602`, naming the level and the model's levels; nothing is appended. `null` passes.
2. **Which level a request uses.** The turn's choice, else the profile's `reasoning_effort`, else nothing.
   `SessionConfig::choose_reasoning_effort` (`crates/core/src/config.rs`) lays the choice over the profile's
   default, once, right after `AgentIngredients::build`, on both turn paths (inline and threaded). It holds for
   every step of that turn.
3. **Not inherited** (these use the profile's default): a child session (a background child's first turn passes no
   level), a manual `turn/compact`, and the wake-up turn the server starts when a background child settles.
   **Inherited:** an automatic compaction inside a turn. It shares the turn's `SessionConfig` and reuses
   `RequestParams` verbatim (compaction.md §4.5), so its summary request carries the turn's level. The limit is
   stated on `choose_reasoning_effort`.

## 5. The wire — `PROTOCOL_VERSION` 29

Three new fields on existing types. No method, response, notification, capability or error is added.

| Name (`crates/protocol`) | Shape |
|---|---|
| `Request::SubmitTurn.effort` (`turn/submit`) | `Option<String>`, `#[serde(default)]`. `null` or absent: the turn does not choose (the picker's Default). A string: a level the session's model lists; any other is `-32602`. |
| `ModelProfileView.efforts` | `Vec<String>`: the model's levels, in the order to show them. Empty: no picker, and any `effort` is refused. |
| `ModelProfileView.default_effort` | `Option<String>`: what the model does when a turn names none: the profile's `reasoning_effort`, else Ollama's reported default, else `null`. Shown as-is; it need not be in `efforts`. |

`ModelProfileView` (in `Response::Models`) is still a hand-built DTO, now with six fields. A server test pins exactly
those keys, so a seventh (or `api_key`) cannot be added unnoticed. The generated TypeScript types `effort` as
`string | null`, always present.

## 6. The picker

`web/src/ui/ThinkingChip.tsx` draws the chip. `web/src/ui/thinkingModel.ts` holds its words, rows and saved choice,
and `web/src/runtime/thinking.ts` the stale-choice rule.

- **Where, and when shown.** In the composer's bottom row, directly after the model picker, and only when the active
  session's model lists a level. The client finds that model the way the server does (`modelOfSession`). The chip is
  never disabled: a level picked mid-turn applies from the next message.
- **The words.** "Thinking" on Default, "Thinking: Low" on a level. `none` shows as "Off", `xhigh` as "Extra high"
  (the ruling's example said "Xhigh"), any other name with a capital first letter. The menu lists Default first, with
  the model's default as a muted suffix when known ("Default · Medium"), then the levels in the roster's order.
- **Kept per session, in the browser.** In `AppState.effortBySession` and in `localStorage` under
  `hephaestus.thinking.<session id>`, read back when the session comes on screen. Picking Default removes the entry;
  nothing else prunes one. A new session starts on Default.
- **A stale choice falls back to Default.** `effortInForce(chosen, efforts)` keeps the choice only while the model's
  current `efforts` still lists it. The chip and `turnSubmitRequest`, the one `turn/submit` builder, both use it, so
  what is shown is what is sent. A queued line carries the level in force when it is sent. A steer never carries one.

The TUI and the REPL have no control. They send `effort: null` and show no levels.

## 7. Version cost

- `PROTOCOL_VERSION` 28 → 29: one bump for the three fields. `Request::METHODS`, `Response::VARIANTS`,
  `Notification::METHODS`, `Capability` arms and `ErrorData::VARIANTS` +0.
- **No event was added**: `events::SCHEMA_VERSION` stays 10 and `DB_SCHEMA_VERSION` 2. A new event bumps
  `SCHEMA_VERSION`, and a bump makes every existing session refuse `session/resume` (rewind.md §8 made the same
  call). **The cost:** the log does not hold the level a request used. Only `RequestStarted.params_digest` covers
  it: requests at different levels digest differently, but the level is not in the log. Cache-break attribution
  cannot help: it compares a step only with the previous step of the same turn, and a level never changes inside one.
- No new crate, no new dependency in either language, no `check_boundaries.py` change, `catalog()` +0. One new seam,
  `Transport::post_json`, whose default refuses, so a fake that never POSTs JSON needed no change. `crates/tui` took two
  production lines (`effort: None`); `crates/cli` took those two, the loader check and three `env_only_config` fields.

## 8. Known gaps

- **Anthropic thinking is not wired.** An Anthropic-dialect profile that lists levels is not rejected: it shows a
  picker whose choice does nothing, because the request bytes do not change (§2).
- **The level used is not logged by value** (§7). Claude Code's transcripts do log it (changelog 2.1.212).
- **The TUI and the REPL cannot set it** (§6).
- **Discovery learns levels only from Ollama.** Any other endpoint needs `reasoning_efforts` in `hephaestus.toml`.
- **On the user's model the three "on" levels differ little** (§2), so there the real choice is Off or on.
- **Discovery makes more calls.** Ollama's rung sends up to 21 (the listing, then one `/api/show` per model). A daemon
  that started with no provider re-runs it on the dispatch thread at `models/list` (CLAUDE.md, dispatch-thread entry 1).
