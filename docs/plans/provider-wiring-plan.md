# Provider wiring — implementation plan

Spec: `docs/design/provider-wiring.md`. Branch `provider-wiring` (off `main` `d610762`).

**Shape:** four tasks, test-first, each self-contained to one crate (Task 4 also edits the
boundary map). Standard GC discipline throughout: no `deny_unknown_fields`; every timeout constant
carries a provenance comment; boundary map edited in the same commit as the dep it permits;
`#![forbid(unsafe_code)]` / `#![deny(missing_docs)]` hold; determinism preserved (offline tests
replay at all chunk sizes; live tests stay `#[ignore]`d + env-gated).

Run after every task: `cargo test --workspace`, `cargo clippy --workspace --all-targets`,
`python3 scripts/check_boundaries.py`.

---

## Task 1 — reasoning alias + unknown-field tripwire (`providers` only)

**Fixes the data-loss bug.** No boundary change. Also folds in the one uncommitted edit already on
this branch (`live.rs` reading `HEPH_OPENAI_MODEL`).

**Files**
- `crates/providers/src/wire/openai.rs` — the wire type + module doc.
- `crates/providers/tests/fixtures/openai/reasoning_alias.sse` + `.md` (new).
- `crates/providers/tests/normalize_openai.rs` — new tests.
- `crates/providers/tests/live.rs` — commit the existing `HEPH_OPENAI_MODEL` fold-in.
- `docs/design/providers-crate.md` — §5.3 rule 7, §10 Q4 (text in the spec, §2.3).

**Tests first**
1. `reasoning_alias_becomes_thinking_delta` — replays the new `reasoning_alias.sse` (which uses
   `delta.reasoning`) through `normalize_at_all_chunk_sizes`; asserts a `Delta::Thinking` fires
   and a `BlockKind::Thinking` block finishes. Mirror of the existing
   `reasoning_content_becomes_thinking_delta`.
2. `unknown_delta_field_is_captured` — inline frame `{"choices":[{"delta":{"some_future":"x"}}]}`;
   decode `WireDelta`, assert `unknown` contains `"some_future"` and that a known field
   (`reasoning`) does **not** land there.
3. `known_openai_fixtures_leave_no_unknown_delta_fields` — decode every `openai/*.sse` chunk;
   assert every `WireDelta.unknown` is empty (the coverage tripwire).
4. Regression: existing `reasoning_content_becomes_thinking_delta` stays green (proves the alias
   is additive, not a replacement).

**Then**
- `#[serde(default, alias = "reasoning")]` on `reasoning_content`; doc it as tolerance rule 7.
- `#[serde(flatten)] pub(crate) unknown: BTreeMap<String, Value>` on `WireDelta` (+ `use`s). Update
  the `let WireDelta { role, content, reasoning_content, tool_calls } = delta;` destructure in
  `normalize/openai.rs::ingest_chunk` to `.. ` (ignore `unknown` in production — it is read only
  in tests). Update the module doc (~lines 11–15) to note the flatten map and that unaliased
  fields are now test-detected, not silently dropped.
- New fixture `reasoning_alias.sse`: the `reasoning_content.sse` transcript with the two reasoning
  chunks spelled `delta.reasoning`; sibling `.md` cites Ollama `qwen3.8:27b-mlx`, 2026-08-19, live
  probe, "models the `reasoning` alias (tolerance rule 7)".
- Fold in the `live.rs` `HEPH_OPENAI_MODEL` edit as part of this commit.
- Amend `providers-crate.md` §5.3 / §10.

**Done when** all four tests pass at every chunk size, existing suite green, spec amended.

---

## Task 2 — `core::build_agent_parts` + `AgentConfig` (`core` only)

**Provider construction.** No boundary change (`core` already depends on `providers`/`tools`/
`sandbox`); no new re-exports beyond the config types.

**Files**
- `crates/core/src/ingredients.rs` (new).
- `crates/core/src/lib.rs` — `pub mod ingredients;` + re-export `AgentConfig`, `ProviderProfile`,
  `Dialect`, `Timeouts`, `build_agent_parts`.

**Tests first** (offline; construction is lazy — `stream()` is never called, so no network)
1. `build_agent_parts_openai_constructs_provider` — an openai `AgentConfig`; assert the returned
   `providers` has len 1 and `provider.name() == "openai"`, `SessionConfig.params.model ==
   cfg.provider.model`, `cwd` threaded through, `eviction_dir == cwd/.hephaestus-evicted`.
2. `build_agent_parts_anthropic_constructs_provider` — dialect `anthropic` → `name() ==
   "anthropic"`.
3. `agent_config_defaults` — deserialize a minimal config (only `[provider]` dialect/base_url/
   model) via `serde_json::from_str` (JSON and TOML share the `Deserialize` impl; `core` has
   `serde_json`, not `toml`); assert `max_output_tokens == 4096`, `connect_ms == 5000`,
   `response_ms == 60000`.
4. `agent_config_rejects_unknown_dialect` — `"dialect":"gemini"` fails to deserialize (the enum is
   closed; this is our format, so a typo should be loud — note: this is `Dialect`'s own enum, not
   a wire tolerance surface).

**Then** write `ingredients.rs` per spec §3.3: the four structs (deriving `Deserialize`, defaults
via provenance-commented `fn`s), `Dialect` (`#[serde(rename_all = "lowercase")]`), and
`build_agent_parts` constructing `OpenAiProvider`/`AnthropicProvider` over `UreqTransport`.

**Done when** the four tests pass; `build_agent_parts`'s body matches `EchoIngredients` structurally
(same tuple shape) with real providers.

---

## Task 3 — `server::LiveIngredients` (`server` only)

**Trait glue.** No boundary change (`server` still depends only on `core`/`protocol`/`events`;
`AgentConfig` arrives as a `core` re-export).

**Files**
- `crates/server/src/dispatch.rs` — `LiveIngredients` struct + `AgentIngredients` impl.
- `crates/server/src/lib.rs` — `pub use dispatch::LiveIngredients;` and
  `pub use hephaestus_core::{AgentConfig, ProviderProfile, Dialect, Timeouts};`.

**Tests first** (offline; `build` constructs, does not stream)
1. `live_ingredients_builds_openai_parts` — `LiveIngredients::new(openai_cfg)`, call `build` with a
   real temp cwd; assert Ok, one provider named `"openai"`, `SessionConfig.cwd` == that temp dir,
   `params.model` == the config model. (This proves the `cli` → `server` → `core` construction path
   end to end without a socket or a network.)
2. `live_ingredients_is_agent_ingredients` — a type-level assertion that `LiveIngredients` satisfies
   `Box<dyn AgentIngredients>` (compiles = passes), matching how `EchoIngredients` is used.

**Then** write `LiveIngredients` per spec §3.4 (holds `AgentConfig`, `build` delegates to
`hephaestus_core::build_agent_parts`); add the re-exports.

**Done when** both tests pass and `EchoIngredients` / `NoProvidersConfigured` are untouched (the
default `Server::new` path and every existing server test stay green).

---

## Task 4 — `cli` config loader + wiring + boundary edit (`cli`)

**The entrypoint.** The one boundary edit lands here, with the dep it permits.

**Files**
- `[workspace.dependencies]` in root `Cargo.toml` — add `toml = "0.8"`.
- `crates/cli/Cargo.toml` — `toml.workspace = true`.
- `scripts/check_boundaries.py` — `EXTERNAL["cli"]` gains `"toml"` (SAME commit).
- `crates/cli/src/config.rs` (new) + `crates/cli/src/lib.rs` — `pub mod config;`.
- `crates/cli/src/main.rs` — `--config` flag; `run_serve`/`run_repl` build the server from config.

**Tests first** (`cli` integration/unit; all offline — no live turn)
1. `load_missing_file_no_env_is_none` — no file, no `HEPH_OPENAI_BASE_URL` → `Ok(None)`.
2. `load_parses_file` — write a temp `hephaestus.toml`; `load(Some(path))` → `Ok(Some(cfg))` with
   the file's `base_url`/`model`.
3. `env_overlays_file` — file has one `base_url`; with `HEPH_OPENAI_BASE_URL` set, the env value
   wins (precedence env > file). Likewise `HEPH_OPENAI_MODEL` / `HEPH_OPENAI_API_KEY`.
4. `malformed_config_is_error` — a syntactically broken TOML the user pointed `--config` at → `Err`.
5. `config_flag_parsed_from_argv` — the `--config PATH` scan in `main` (mirror the existing
   `db_path` test if present).

   *Env-mutating tests set/reset the var within the test and must not run in parallel with each
   other — gate with a shared `Mutex` or `serial`-style single test, matching how `live.rs`
   already treats process env as global.*

**Then**
- `config.rs`: `load(config_flag: Option<&Path>) -> Result<Option<AgentConfig>, String>` per spec
  §3.5 — resolve file (`--config` or `./hephaestus.toml`), `toml::from_str::<AgentConfig>` if it
  exists, overlay the three `HEPH_OPENAI_*` env vars, return `None` when nothing configures a
  provider. A helper builds a bare `AgentConfig` from env alone (base_url + model + api_key) for
  the file-absent-but-env-present case.
- `main.rs`: add `config_path(&args)` twin of `db_path`; in `run_serve` and `run_repl`, replace
  `Server::new(store)` with the `match config::load(..)` in spec §3.5 (`Some` →
  `Server::with_ingredients(store, Box::new(LiveIngredients::new(cfg)), Box::new(CoreSystemClock))`,
  `None` → the honest-hint `eprintln!` + `Server::new(store)`). In `run_repl`, `move` the
  `AgentConfig` into the server thread and build `LiveIngredients` there. Import
  `hephaestus_server::{LiveIngredients, AgentConfig, CoreSystemClock}`.
- `print_help` gains the `--config PATH` line.
- Boundary edit + `toml` dep in one commit.

**Done when** the loader tests pass, `check_boundaries.py` is clean with the new `toml` entry, and
the default (no-config) `hephaestus repl` still starts and runs non-turn commands.

---

## Live acceptance (coordinator, on the user's machine — not a CI gate)

After Task 4, on the user's Ollama:

1. `HEPH_LIVE_PROVIDER_TESTS=1 HEPH_OPENAI_BASE_URL=http://localhost:11434
   HEPH_OPENAI_MODEL=qwen3.8:27b-mlx cargo test -p hephaestus-providers -- --ignored
   live_openai_compatible_one_turn` — the OpenAI path against real Ollama, reasoning now surfacing
   as `Delta::Thinking` (bug fix proven live).
2. Write the `./hephaestus.toml` from spec §3.5; `hephaestus repl`; `new . qwen3.8:27b-mlx`;
   `say read README.md` — observe a real turn in the log (a `Thinking` block + a `read` call),
   proving `Server::with_ingredients` → `LiveIngredients` → `build_agent_parts` → `OpenAiProvider`
   → Ollama.

---

## Cut / deferred (recorded, not overlooked)

- **The flatten-capture *diagnostic* (a stream-side "unknown output field" event)** — deferred to
  spec Q4; needs an `events` SCHEMA bump and a data-driven heuristic. v1 ships only the alias + the
  test-only tripwire.
- **Value-level CLI flags** (`--model`, `--base-url`, …) — out; `--config` + the three env overlays
  cover the live run without pulling `clap` (GC6). Env var names deliberately reuse `live.rs`'s.
- **The layered global+project config merge** (design.md §4.1's `~/.config/hephaestus/` →
  `.hephaestus/` → flags) and **`--dump-config`** — v1 is a single resolved file + env overlay;
  `AgentConfig` already deriving `Deserialize` (and later `Serialize`) leaves the seam open.
- **Model-routed provider selection** — `build_agent_parts` takes `model` but ignores it in v1
  (single provider); the argument is the visible seam (spec §3.6). *Executed 2026-08-21:* the
  TUI's `/model` feature landed the resolution through exactly this seam — named
  `[models.<name>]` profiles and the resolution order are spec §3.8; §3.6's ignore rule is
  retired.
- **The per-endpoint `quirks` config** — unchanged; still spec Q3's flagged follow-up.
