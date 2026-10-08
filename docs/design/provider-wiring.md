# Provider wiring — a live turn against a real OpenAI-compatible endpoint

**Status:** design, `provider-wiring` branch (off `main` `d610762`). v1 is complete and merged
(8 crates, 885 tests). This SMALL pipeline closes the last gap between "the dialects are
implemented and unit-tested" and "`hephaestus repl` / `serve` drives one real turn against a
running model", first target a local Ollama. It also fixes a data-loss bug found by a live probe.

It is deliberately narrow: **two gaps, four tasks, no new abstractions.** Everything below is
built on seams that already exist — `AgentIngredients` (server), `OpenAiProvider<T>` /
`ProviderConfig` / `UreqTransport` (providers), the `Server::with_ingredients` constructor.

---

## 1. What is already true (do not re-derive)

A live probe against the user's Ollama (`qwen3.8:27b-mlx`, 2026-08-19) established, empirically:

- **The OpenAI dialect already works end to end.** Streamed `tool_calls` carry both `id` and
  `index`, complete `function.arguments`, `finish_reason: "tool_calls"`, a trailing `[DONE]`,
  and `usage` in a `choices: []` chunk (we always send `stream_options.include_usage`).
  `delta.role: "assistant"` arrives on chunk 1 and `model` on every chunk. The
  `live_openai_compatible_one_turn` test (`crates/providers/tests/live.rs`) **passed** against it.
- **The bug.** Ollama emits reasoning as **`delta.reasoning`**; our wire type
  (`crates/providers/src/wire/openai.rs`) declares only **`reasoning_content`**. There is no
  `deny_unknown_fields` anywhere on this wire (Global Constraint 12), so serde silently drops
  `reasoning`. A reasoning model's whole chain-of-thought (27 chunks in the probe) never reaches
  the log; the `Delta::Thinking` path never fires.
- **The narrow failure mode.** A response that is *only* reasoning and ends `stop`/`EndTurn`
  normalizes to zero content + zero calls → `is_empty_response` → `ErrorClass::Transport` →
  retried four times → aborted. (The common budget-exhaustion case gives `length` → `MaxTokens`,
  which the empty-response gate excludes, so it is safe. Only the reasoning-only-then-`EndTurn`
  shape is lost.)

The bug is purely a dropped wire field. Fixing the wire both stops the data loss **and** removes
the spurious abort, because the reasoning now populates a real `Thinking` block, so the response
is no longer empty. No `core` change is needed for the bug.

---

## 2. Gap 1 — the reasoning field, and the loud-vs-silent ruling

### 2.1 The fix (tolerance rule 7)

One line in `crates/providers/src/wire/openai.rs`:

```rust
/// The DeepSeek/vLLM reasoning-model convention (`reasoning_content`); Ollama's reasoning tags
/// spell the same field `reasoning`. Absent on OpenAI proper. Accepting both is a general
/// widening (any server using either spelling normalizes to `Delta::Thinking`), not an
/// Ollama special case — tolerance rule 7, §5.3.
#[serde(default, alias = "reasoning")]
pub reasoning_content: Option<String>,
```

`serde(alias)` routes `reasoning` into the existing field; **the whole normalizer path
downstream (`ingest_chunk` → `BlockKind::Thinking` → `Delta::Thinking`) is unchanged.** The
existing `reasoning_content.sse` fixture keeps passing; a new `reasoning_alias.sse` fixture
proves the `reasoning` spelling.

### 2.2 The ruling — is the alias enough, or must the wire self-report unknown output fields?

The alias fixes the **one** spelling we now know. A future server that streams reasoning as
`thinking_content` or `chain_of_thought` regresses **silently** in exactly the same way. The
Anthropic wire (§5.2) refuses to do this: it fails **loud** on an unknown content-bearing block,
because "ignoring it would silently drop model output, which makes the log a lie." Should the
OpenAI delta match that discipline?

**The structural asymmetry that decides it.** Anthropic can fail loud *selectively* because its
wire carries a **type tag**: `content_block.type` distinguishes a content block (fail loud on an
unknown *type*) from a top-level event (ignore an unknown *event name*). The OpenAI `delta` is a
**flat, tagless object**: a new output field (`reasoning`, a hypothetical `thinking_content`) is
indistinguishable *by shape* from a new bookkeeping field. And bookkeeping fields at this level
**can be non-empty strings too** — `delta.refusal` is a string, `system_fingerprint` is a string
one level up. So there is no structural signal to key "fail loud" on.

Two doors are therefore closed:

- **`deny_unknown_fields` / fail-loud-on-any-field is banned by GC12** — providers must tolerate
  new bookkeeping fields without an outage. Not available.
- **Promote-any-unknown-string-to-content** would misclassify a benign future string field
  (`delta.refusal`, a new status string) as model output — the *inverse* lie. Not acceptable.

**The middle path, evaluated.** Capture unknown delta fields into `#[serde(flatten)] unknown:
BTreeMap<String, Value>` and surface only the **non-empty string** values as a diagnostic,
leaving numeric/bool/object bookkeeping alone. This is the right *long-term* shape — it threads
between GC12 (it rejects nothing) and §5.2 (it stops silent drops of output). But shipping the
*diagnostic half* in v1 has two real costs:

1. **There is no normalize-side diagnostic channel.** The only diagnostic surface today is
   `ShapingDiagnostics` → `RecoveryApplied` (§4.5), which is **shape-side**, not stream-side.
   Emitting a stream-side "unknown output field" signal means either a new `ProviderEvent`
   variant or a new `MetricSample` — an `events` `SCHEMA_VERSION` bump, out of scope for a SMALL
   pipeline this crate does not own.
2. **The heuristic must be designed from data.** "Non-empty string ⇒ probably output" will
   misfire on `delta.refusal` and on whatever string fields real servers add next. Which fields
   real servers actually emit is exactly the kind of question the Q3 quirks-config ruling says to
   answer from evidence, not speculation.

### RULING

**v1 = the alias (tolerance rule 7) + a test-only coverage tripwire. The flatten-capture *plus
diagnostic* middle path is deferred as flagged follow-up Q4.**

Concretely, ship two things in Task 1, only the first of which changes production behavior:

1. **`#[serde(alias = "reasoning")]`** — fixes the only regression anyone can name; a strict,
   general widening; zero risk.
2. **`#[serde(flatten)] pub(crate) unknown: BTreeMap<String, Value>` on `WireDelta`, read only in
   tests.** Any spelling we do *not* alias lands in this map (the alias field is consumed before
   flatten, so `reasoning` never lands there). Production behavior is unchanged — nothing panics,
   nothing is promoted, GC12's tolerance is fully preserved. But two tests now make the bug class
   **test-detectable**:
   - `known_openai_fixtures_leave_no_unknown_delta_fields` — replays every `openai/*.sse` fixture
     and asserts the captured map is empty. When a new server's reasoning field appears, you
     record its fixture, this test fails, and the fix is **one aliased spelling**.
   - `unknown_delta_field_is_captured` — an inline frame with a bogus `delta.some_future:"x"`
     proves the capture works.

   This converts "a new reasoning field silently vanishes in production" into "a recorded fixture
   fails a test, add one alias" — a one-line, greppable fix — for the price of a `BTreeMap` field
   that heap-allocates only on chunks that actually carry an unknown field (an empty `BTreeMap`
   does not allocate). It also leaves the flatten map already in place, so the future Q4
   diagnostic is a read of existing data, not a re-plumb.

**Why this and not more.** The alias closes the known hole; the tripwire closes the *class* of
hole at the only place it can be closed cheaply (the crate's own test suite); and the genuinely
contestable part — a live, stream-side diagnostic and its string heuristic — is deferred to Q4
with a hypothesis, consistent with how this spec already defers the Q3 quirks config. Shipping
the diagnostic now would guess at both a new `events` surface and a heuristic before there is any
data on which fields real servers add.

### 2.3 Spec text to add to `providers-crate.md`

**§5.3, appended to the tolerance-rules list:**

> 7. **`delta.reasoning_content` is also spelled `delta.reasoning`.** Ollama's reasoning tags
>    (qwen3, deepseek-r1) stream chain-of-thought under `delta.reasoning`; DeepSeek/vLLM use
>    `delta.reasoning_content` (the wire-table row above). The wire type accepts both via
>    `#[serde(alias = "reasoning")]` — a general widening, not an Ollama special case: any server
>    using either spelling normalizes to `Delta::Thinking`. Named for the server that forced the
>    discovery: a live probe (2026-08-19, `qwen3.8:27b-mlx`) streamed 27 reasoning chunks under
>    `delta.reasoning`, every one silently dropped before this rule.
>
>    Unknown delta fields we do **not** alias are captured into a flatten map that is asserted
>    empty across every recorded fixture (`known_openai_fixtures_leave_no_unknown_delta_fields`),
>    so the next unaliased reasoning spelling fails a test rather than vanishing — see Q4.

**§10, new open question:**

> **Q4 — The OpenAI delta silently drops unknown *content-bearing* fields; the alias only fixes
> spellings we already know. → RULED: alias-per-known-name for v1, plus a test-only coverage
> tripwire; the flatten-capture *diagnostic* is the flagged follow-up.**
> Anthropic (§5.2) fails loud on an unknown content block because its wire has a `type` tag to
> key on; the OpenAI `delta` is flat and tagless, so a new output field is indistinguishable by
> shape from new bookkeeping, and bookkeeping fields can be non-empty strings too (`delta.refusal`).
> GC12 bans `deny_unknown_fields`, so fail-loud-on-any-field is unavailable; promoting any unknown
> string to content would misclassify benign fields — the inverse lie. The middle path (flatten
> the unknowns, surface non-empty strings as a diagnostic) is the right long-term shape but needs
> a stream-side diagnostic channel that does not exist (only `ShapingDiagnostics`/`RecoveryApplied`
> is shape-side, and a stream-side one is an `events` SCHEMA bump) and a heuristic that should be
> designed from data on which fields real servers add. v1 ships the alias and the flatten-map
> tripwire (production behavior unchanged; the map is read only in tests). **Hypothesis for the
> follow-up:** *a stream-side "unknown non-empty-string delta field" diagnostic catches more
> silently-dropped reasoning variants than aliasing catches, measured by dropped-reasoning rate
> across the local servers actually in use.*

---

## 3. Gap 2 — provider wiring so `serve`/`repl` run a live turn

### 3.1 The boundary constraint that shapes everything

`scripts/check_boundaries.py`:

```
core   → {events, providers, tools, sandbox}
server → {core, protocol, events}
cli    → {server, protocol, events}
```

So **`cli` cannot name any `providers` or `core` type directly**, and **`server` cannot depend on
`providers` directly**. Only `core` already depends on `providers`. Three facts follow:

- `AgentIngredients` is defined in **`server`**; its `build(cwd, model)` is called **per turn**,
  because `SessionConfig.cwd` comes from the session's own summary at turn time.
- A `core`-side function **cannot return `Box<dyn AgentIngredients>`** — `AgentIngredients` is a
  `server` trait and `core` cannot depend on `server`. It *can* return the raw parts tuple, whose
  every element (`Provider`, `Tool`, `Policy`, `Approver`, `SessionConfig`) is already a `core`
  type or `core` re-export.

### 3.2 The ruling: construction in `core`, glue in `server`, loading in `cli`

Two options were on the table (task brief):

- **(a)** Add `OpenAiProvider` / `AnthropicProvider` / `UreqTransport` / `ProviderConfig` /
  `TransportConfig` to `core`'s re-export list, then build the ingredients inside `server` by
  naming those re-exports.
- **(b)** Put provider **construction** in a `core`-side builder that takes a plain config struct
  and returns the parts, so `server`/`cli` stay dialect-agnostic.

**Ruled (b), because it is the only option that keeps all dialect knowledge in the one crate that
already depends on `providers`.** Option (a) would widen `core`'s public surface *and* teach
`server` how to spell `OpenAiProvider`, `ProviderConfig`, and the timeout constants — `server`
would learn the dialect zoo it exists to stay above. Option (b) needs **zero new `core`
re-exports** (`core` already depends on `providers`, so it names `OpenAiProvider` etc. natively)
and leaves `server` holding nothing but a four-line trait impl. This is exactly design.md §4.1:
"core supplies these from the merged config."

The three responsibilities land in three crates, each where its dependency already lives:

| Concern | Crate | Why there |
|---|---|---|
| **File read + TOML parse + env/flag precedence** | `cli` | the entrypoint already owns argv, env, and all `std::io` (GC7/10); confining the `toml` dependency here keeps it out of `core` |
| **Config struct → concrete providers** (`build_agent_parts`) | `core` | the one crate that depends on `providers`; design.md §4.1 |
| **Trait glue** (`LiveIngredients: AgentIngredients`) | `server` | `AgentIngredients` lives here; the impl just delegates |

### 3.3 `core` — `build_agent_parts` and the config struct

New module `crates/core/src/ingredients.rs`. The config struct derives `Deserialize` (serde
derive is already available workspace-wide) and **is** the TOML schema — one source of truth,
which `cli` deserializes into directly and which a future `--dump-config` can serialize back.

```rust
/// The merged, effective agent configuration `core` turns into providers (design.md §4.1).
/// Field names ARE the TOML schema. `core` reads no file and no env — `cli` fills this in and
/// hands it over, preserving `providers`' own "no file, no env" discipline one layer down.
#[derive(Clone, Debug, Deserialize)]
pub struct AgentConfig {
    pub provider: ProviderProfile,
    #[serde(default)]
    pub timeouts: Timeouts,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ProviderProfile {
    pub dialect: Dialect,          // "openai" | "anthropic"
    pub base_url: String,          // origin only, no trailing slash
    pub model: String,             // the exact tag the endpoint needs, e.g. "qwen3.8:27b-mlx"
    #[serde(default)]
    pub api_key: String,           // usually empty for local; env overlay for hosted
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,    // 4096 — see below; 256 (live.rs) is too small for reasoning
    #[serde(default)]
    pub temperature: Option<f32>,
    #[serde(default)]
    pub top_p: Option<f32>,
    #[serde(default)]
    pub stop_sequences: Vec<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Dialect { Openai, Anthropic }

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Timeouts {
    #[serde(default = "default_connect_ms")]
    pub connect_ms: u64,
    #[serde(default = "default_response_ms")]
    pub response_ms: u64,
}
impl Default for Timeouts { /* the two default fns below */ }

/// PROVENANCE (TransportConfig has NO Default — every timeout cites its incident, AGENTS.md):
/// localhost TCP/TLS connect is effectively instant; 5s is generous for a loopback or LAN
/// endpoint and fails a wrong port fast rather than hanging.
fn default_connect_ms() -> u64 { 5_000 }

/// PROVENANCE: `response_ms` is TIME-TO-HEADERS, deliberately not a body or global timeout
/// (providers spec §6, §9.1) — a turn that legitimately streams for minutes is not a failure.
/// A COLD local model load dominates it: Ollama loading an ~18GB reasoning model from disk takes
/// 10–30s before the first HTTP headers. 60s gives margin for a cold load on a busy machine
/// while still catching a truly dead endpoint. Once headers arrive, a long generation streams
/// freely under this cap.
fn default_response_ms() -> u64 { 60_000 }

/// PROVENANCE: 256 (the live test's value) truncates a reasoning model mid-thought — the probe
/// spent 27 chunks reasoning before any answer. Local generation is cheap; default high.
fn default_max_output_tokens() -> u32 { 4_096 }

/// Build the per-turn agent parts from `cfg`, for a session rooted at `cwd`. `_model` is the
/// session summary's model string; v1 sends `cfg.provider.model` on the wire (the endpoint's
/// real tag) and treats the session model as an advisory label — see §3.6. Returns `Err(String)`
/// on an unusable config (e.g. an unresolvable sandbox root), matching `AgentIngredients::build`.
pub fn build_agent_parts(
    cfg: &AgentConfig,
    cwd: &Path,
    _model: &str,
) -> Result<
    (Vec<Box<dyn Provider>>, Vec<Box<dyn Tool>>, Box<dyn Policy>, Box<dyn Approver>, SessionConfig),
    String,
> {
    let provider_cfg = ProviderConfig {
        name: match cfg.provider.dialect { Dialect::Openai => "openai", Dialect::Anthropic => "anthropic" }.to_string(),
        base_url: cfg.provider.base_url.clone(),
        api_key: cfg.provider.api_key.clone(),
        extra_headers: vec![],
    };
    let transport = UreqTransport::new(TransportConfig {
        connect_timeout_ms: cfg.timeouts.connect_ms,
        response_timeout_ms: cfg.timeouts.response_ms,
    });
    let provider: Box<dyn Provider> = match cfg.provider.dialect {
        Dialect::Openai => Box::new(OpenAiProvider::new(provider_cfg, transport)),
        Dialect::Anthropic => Box::new(AnthropicProvider::new(provider_cfg, transport)),
    };
    Ok((
        vec![provider],
        catalog(),
        Box::new(AllowlistPolicy::v1()),
        Box::new(DenyingApprover),           // v1 served-path approver; no live human channel yet
        SessionConfig {
            cwd: cwd.to_path_buf(),
            params: RequestParams {
                model: cfg.provider.model.clone(),
                max_output_tokens: cfg.provider.max_output_tokens,
                temperature: cfg.provider.temperature,
                top_p: cfg.provider.top_p,
                stop_sequences: cfg.provider.stop_sequences.clone(),
            },
            eviction_dir: cwd.join(".hephaestus-evicted"),
            drain_mode: DrainMode::OneAtATime,
        },
    ))
}
```

This is `EchoIngredients::build`'s body with `EchoProvider` swapped for a real dialect provider
and the hardcoded params read from config. `UreqTransport`, `OpenAiProvider`, `AnthropicProvider`,
`ProviderConfig`, `TransportConfig` are named natively — **no new `core` re-exports**. Re-export
`AgentConfig`, `ProviderProfile`, `Dialect`, `Timeouts`, `build_agent_parts` from `core`'s lib.

*Amended by §3.8 (2026-08-21):* `AgentConfig` gains an optional
`models: BTreeMap<String, ProviderProfile>` — the `[models.<name>]` tables — and
`build_agent_parts` resolves the session's `model` against it instead of ignoring the argument.

*Amended 2026-10-08:* `ProviderProfile` gains two optional keys, `reasoning_efforts` and `reasoning_effort`, and
`RequestParams` gains `reasoning_effort`, which `build_agent_parts` fills from the profile. See
[effort.md](effort.md) §2 and §3.

### 3.4 `server` — `LiveIngredients`

```rust
/// A real `AgentIngredients` backed by a dialect provider, built from an `AgentConfig`. Holds
/// only the config; `build` delegates to `core`, which owns all dialect knowledge (§3.2). Public
/// so `cli` — which cannot name `core`/`providers` types directly — can construct one via the
/// `AgentConfig` re-exported here.
pub struct LiveIngredients { config: AgentConfig }
impl LiveIngredients { pub fn new(config: AgentConfig) -> Self { Self { config } } }

impl AgentIngredients for LiveIngredients {
    fn build(&self, cwd: &Path, model: &str) -> Result<(/* parts */), String> {
        hephaestus_core::build_agent_parts(&self.config, cwd, model)
    }
}
```

Re-export from `server`'s lib, beside the existing `CoreClock`/`CoreSystemClock` line, so `cli`
can name them: `pub use hephaestus_core::{AgentConfig, ProviderProfile, Dialect, Timeouts};` and
`pub use dispatch::LiveIngredients;`.

### 3.5 `cli` — the config loader and the wiring

New `crates/cli/src/config.rs`. Adds the **`toml`** external dependency (boundary edit, §3.7).

- **Default file:** `./hephaestus.toml` — project-local, the sibling of the existing
  `./hephaestus.db` default *(amended 2026-10-02: the database default moved to
  `$HEPH_STATE_DIR/projects/<key>/`, state-dir.md; `./hephaestus.toml` stays project-local because
  it is user-authored config)* (`DEFAULT_DB` in `main.rs`, since deleted by state-dir.md §5).
  `--config PATH` overrides which file.
- **Precedence:** `--config` selects the *file*; per *field*, **env overlay > file value > built-in
  default**. Value-level CLI flags are out of v1 (SMALL; no `clap`, GC6). Env overlays reuse the
  names `live.rs` already reads, for continuity: `HEPH_OPENAI_BASE_URL`, `HEPH_OPENAI_MODEL`,
  `HEPH_OPENAI_API_KEY` (api_key belongs in the environment, not a checked-in file). *Amended by
  §3.8 (2026-08-21):* the overlay touches the **default profile only**, never a `[models.<name>]`
  table.
- **Loader signature:** `fn load(config_flag: Option<&Path>) -> Result<Option<AgentConfig>, String>`.
  Returns `Ok(None)` when no file exists **and** no env base_url is set — the honest "nothing
  configured" case. `Ok(Some(cfg))` when a file parsed or env supplied a base_url. `Err` only on a
  malformed TOML file the user explicitly pointed at. *Amended by §3.9 (2026-08-21):* the
  `Ok(None)` arm now runs the discovery ladder before the server falls back to no-provider —
  explicit config, when present, still wins unconditionally.

```toml
# ./hephaestus.toml — the live run against Ollama the coordinator will use
[provider]
dialect = "openai"
base_url = "http://localhost:11434"
model = "qwen3.8:27b-mlx"
# api_key omitted — local; set HEPH_OPENAI_API_KEY for a hosted endpoint
max_output_tokens = 4096

[timeouts]
connect_ms = 5000
response_ms = 60000
```

**`main.rs` changes.** Both `run_serve` and `run_repl` construct the server the same new way:

```rust
let server = match config::load(config_flag)? {
    Some(cfg) => Server::with_ingredients(store, Box::new(LiveIngredients::new(cfg)), Box::new(CoreSystemClock)),
    None => {
        eprintln!("no provider configured — create ./hephaestus.toml or set HEPH_OPENAI_BASE_URL; \
                   non-turn commands still work");
        Server::new(store)   // NoProvidersConfigured: turns fail with the existing honest error
    }
};
```

In `run_repl` the config is loaded on the main thread and the `AgentConfig` (plain `Send` data)
is `move`d into the server thread, which builds `LiveIngredients` there. The no-config case keeps
the REPL fully usable for `new`/`sessions`/`log`/`context`; only `say` (a turn) reports the honest
error. `db_path`'s bare linear scan gains a `--config PATH` twin (`db_path` is now `db_flag`,
state-dir.md §5).

### 3.6 The session-model vs config-model rule

`new <cwd> <model>` records a model string on the session; `cfg.provider.model` is the tag the
endpoint actually needs. For single-provider v1 **`cfg.provider.model` wins on the wire** (it is
the real Ollama tag); the session's model string is an advisory label. `build_agent_parts` takes
`model` but ignores it in v1 — noted in its doc so the seam for model-routed provider selection is
visible without being built. (Documented, not hidden: a mismatch between what the user typed and
what was sent would otherwise be a silent surprise.)

*Superseded by §3.8 (2026-08-21):* the ignore rule is retired. The session's `model` string is now
resolved against the config's profiles, and an unresolvable model is a hard error — the seam this
paragraph kept visible is exactly where the resolution landed.

### 3.7 Boundary edit

`EXTERNAL["cli"]` gains `"toml"` in `scripts/check_boundaries.py`, **in the same commit** that
adds `toml` to `crates/cli/Cargo.toml` and to `[workspace.dependencies]` (standard GC discipline:
a manifest's first new external dep and the map entry that permits it land together). `cli` needs
only `toml` — the `Deserialize` impl lives on `core`'s `AgentConfig`, so `cli` does not derive and
does not need `serde` directly. No other `ALLOWED`/`EXTERNAL` entry changes: `core` already
depends on `providers`; `server` still depends only on `core`/`protocol`/`events`.

### 3.8 Named model profiles, and the end of the ignored model — amendment, 2026-08-21

*Why now: the TUI's `/model` feature (tui-crate.md §5.8) made §3.6's latent dishonesty
user-visible. While nothing surfaced a session's model, "the session model is an advisory
label" was a documented quirk; a picker that says "switched to gpt" while `build_agent_parts`
silently sends the config's model is the exact silent surprise §3.6 promised to avoid. The
honest record of the previous behavior: since Task 2 the argument was spelled `_model`, and a
session created with model X silently ran the config's model Y.*

**Config amendment.** `AgentConfig` keeps `[provider]` — the **default profile**; a
single-`[provider]` file parses unchanged — and gains optional `[models.<name>]` tables, each a
full `ProviderProfile` (dialect / base_url / model / api_key / params), held as
`BTreeMap<String, ProviderProfile>` so roster order is deterministic (name order, default
first). The `HEPH_OPENAI_*` env overlay (§3.5) touches the **default profile only** — an env
var that silently rewrote every named profile would make a checked-in `[models.gpt]` base_url
meaningless.

```toml
[provider]
dialect = "openai"
base_url = "http://127.0.0.1:11434"
model = "qwen3.8:27b-mlx"

[models.gpt]
dialect = "openai"
base_url = "https://api.openai.com"
model = "gpt-5.2"
api_key = "sk-…"
```

> **Ruling: `build_agent_parts` stops ignoring the session's model. Resolution, in order:
> `""` / `"none"` / the default profile's own model tag → the default profile; a
> `[models.<name>]` key → that profile; a profile's model tag → that profile; anything else →
> a hard error naming the requested model and listing the configured choices (surfacing to
> clients as the `-32005` detail). The session's stored `model` string thereby becomes the
> selection key — meaningful, logged, replayable — not §3.6's advisory label.**

The error arm is deliberate: a fuzzy fallback ("unknown model, using the default") would
re-create the silent mismatch this amendment exists to remove, one layer up. §3.6's original
text stands above as the record of the v1 rule it replaces.

One consequence of the resolution order is a config row that can never win: a `[models.<name>]`
key equal to the default profile's own model tag (or to the `"none"`/empty aliases) is shadowed
by the first rule, permanently. The `cli` loader rejects such a file at load time — the same
stop-hard treatment §3.5 gives a file that fails to parse — rather than shipping a silently
dead roster entry (`check_unreachable_profiles`, checked after the env overlay because
`HEPH_OPENAI_MODEL` can rewrite the default's tag into the collision).

**Amendment, 2026-09-02 — `ProviderProfile` gains an optional `context_window`**
(compaction-plan.md Tasks 3/10, [compaction.md](compaction.md) §2.3).

```toml
[provider]
dialect = "openai"
base_url = "http://127.0.0.1:11434"
model = "qwen3.8:27b-mlx"
context_window = 131072        # optional; absent by default

[models.gpt]
dialect = "openai"
base_url = "https://api.openai.com"
model = "gpt-5.2"
api_key = "sk-…"
context_window = 400000        # optional; per profile, like every other key here
```

A positive integer count of **tokens**, on the default `[provider]` profile or on any
`[models.<name>]` table, resolved by the same rules as every other profile key: whichever
profile `build_agent_parts` selects supplies the window for that session, and a profile that
omits it supplies `None`. It is **not** inherited from `[provider]` by a named profile — a
named profile is a full `ProviderProfile`, and a window silently inherited from a different
model is precisely the wrong number.

**Absent by default, and `0` is a hard error.** The `cli` loader rejects
`context_window = 0` on the default profile or on any named one
(`check_context_windows`, `crates/cli/src/config.rs`), the same stop-hard treatment §3.5 gives
an unparseable file — a zero can never describe a real model, and admitting it would arm the
preventive trigger on every step rather than leaving it honestly disabled. `None` is the
honest state; `0` is unambiguously wrong.

**Discovery never supplies one, and here is the consequence, stated where a reader will look
for it.** §3.9's zero-config path probes an endpoint for *which models it serves*; no dialect in
the corpus reports a context window uniformly (Anthropic, OpenAI-compatible, llama.cpp, Ollama
and vLLM each answer differently or not at all), so discovery has nothing honest to write here
and writes nothing. **The consequence is that the preventive compaction trigger is unavailable
on the discovery path**: `core::compaction::readiness` returns
`Unavailable { NoContextWindow }` and the session reports that state rather than guessing a
number. The reactive trigger — `ContextOverflow` at attempt 1 (core-crate.md §8.1) — still
works there, because it needs no window at all: the provider says the request was too big.
compaction.md §2.3 rules the honesty state, and §12 Q1 keeps "where should a context window
actually come from" open, with a shipped catalog, a per-dialect probe and a learned floor all
named and none free. A future task that adds a `DEFAULT_CONTEXT_WINDOW` has answered Q1 by
guessing and must raise it instead.

### 3.9 Zero-config discovery — amendment, 2026-08-21

*Why now: §3.5 made a hand-written `./hephaestus.toml` (or the `HEPH_OPENAI_*` overlay) the
price of the first turn, and the maintainer rejected that as the front door — for the majority
of TUIs in use, nobody writes a config file to get started. The corpus agrees: none of the
studied harnesses demands a hand-authored file as the entry path. codex **fetches** its model
catalog from a remote `/models` endpoint, cached with a 5-minute TTL and ETag
(reports/codex.md §4); pi ships a **generated** model catalog plus OAuth subscription login
(reports/pi.md §8 item 6); opencode's `provider` plugin hook serves custom model lists
(reports/opencode.md §6); hermes-agent's model providers are declarative `ProviderProfile`
dataclasses carrying auth type and endpoints (reports/hermes-agent.md §6). Every one of them
derives the roster from somewhere; none asks the user to author it.*

**When it runs.** Only when the §3.5 loader would return `Ok(None)` — no file and no
`HEPH_OPENAI_*` base_url. **Explicit beats discovered**: a file or the env overlay configures
providers exactly as before, and discovery never runs, never overrides, and never merges into
an explicit config. Discovery is a fallback *author* of the config the user would have
written, not a second configuration system.

**Reopened, 2026-08-30: discovery also re-runs post-startup, not just once at process start.**
The maintainer hit this live: a daemon started before `ollama serve` (or before a key was
exported into ITS own environment) stayed provider-less for its ENTIRE life under the original
ruling above, because `cli`'s `load_config` ran this ladder exactly once, at startup. "Run
Ollama locally" in the no-provider hint was therefore a lie of omission the moment the process
was already up — starting Ollama afterward changed nothing until the next restart, and every
repeated `turn/submit` (or `models/list`) just stacked another identical error. The fix:
`hephaestus_server::dispatch`'s `models/list` handler re-runs this SAME ladder
(`discover_config`, unchanged) immediately before answering, but only when the CURRENT roster
is empty (`RediscoveringNoProviders`, `cli`'s production no-config `AgentIngredients` — see
`crates/server/src/dispatch.rs`'s `AgentIngredients::rediscover`). Nothing above changes: the
ladder, the ordering, the synthesis rule, and "explicit beats discovered" all still hold
exactly as written — an explicitly-configured build (`LiveIngredients`) never has an empty
roster, so it is never even consulted. This is a dispatch-side calling change only; `discover`/
`discover_config` themselves gained no new parameter and no new behavior (see this module's own
doc, `crates/core/src/discovery.rs`, for the full rationale).

> **Ruling: the discovery ladder, in order; every source found is merged into one synthesized
> `AgentConfig`.**
>
> 1. **Local Ollama.** `GET http://127.0.0.1:11434/v1/models`, no auth — Ollama's
>    OpenAI-compatible surface (ollama.com/blog/openai-compatibility), live-verified on the
>    development machine 2026-08-21, where it returned the same `qwen3.8:27b-mlx` this spec's
>    own §1 probe (2026-08-19) ran against. Connection failure means Ollama is not running:
>    silent skip, no warning. Local is first by ruling — it costs nothing, needs no key, and
>    is this project's live-proven provider.
> 2. **`ANTHROPIC_API_KEY` set** → `GET https://api.anthropic.com/v1/models` with `x-api-key`
>    plus `anthropic-version: 2023-06-01` — the exact header pair the anthropic provider
>    already sends (`crates/providers/src/anthropic.rs`); models read from the response's
>    `data[].id`.
> 3. **`OPENAI_API_KEY` set** → `GET https://api.openai.com/v1/models` with
>    `Authorization: Bearer` (platform.openai.com/docs/api-reference/models/list); models read
>    from `data[].id`, curated to the chat families (`gpt-*` / `o<digit>*` / `chatgpt*`)
>    because the endpoint also lists embeddings, audio, and image models. Cap 20 models per
>    source — a roster, not a catalog dump.

*Amended 2026-10-08:* rung 1 also asks Ollama which thinking levels each kept model accepts, with one
`POST /api/show` per model. That is up to 21 calls on that rung, not one, and the first call that gets no
answer ends the probe. See [effort.md](effort.md) §3.

**Synthesis.** The first source's first model becomes the default `[provider]` profile; every
other discovered model becomes a `[models.<tag>]` entry keyed by its tag. One key is skipped
by construction: a tag equal to the default profile's own model tag (or the `""`/`"none"`
aliases) — §3.8's shadowed-profile guard rejects exactly that row, and a generator that
produces output its own validator refuses would be arguing with itself. The payoff is that
nothing downstream changes: §3.8's resolution, the TUI roster (tui-crate.md §5.8), and
`/model` operate on a discovered config exactly as on an authored one.

| Option | Verdict |
|---|---|
| Require a hand-written `./hephaestus.toml` (the §3.5 status quo) | **Rejected — by the maintainer, on first use.** No studied harness makes a hand-authored file the price of entry (the four citations above), and an empty-handed first run should find the local model that is demonstrably there. |
| Built-in static model catalog | **Rejected.** A compiled-in list goes stale the day a model ships — which is why codex fetches its catalog remotely with a 5-minute TTL (reports/codex.md §4) and pi generates its catalog (reports/pi.md §8 item 6) rather than hardcoding one. And the listing endpoints are free to call, so staleness buys nothing. |
| **Discovery synthesizes the `AgentConfig` the user would have written** | **Chosen.** One config shape, one resolution path: §3.8, the roster, and `/model` work unchanged on a discovered config. Discovery authors the file's contents; it does not grow a parallel system that must agree with the file forever. |

Two rules bound the ladder's failure modes:

- **A keyed source that fails to list warns, then is skipped.** `ANTHROPIC_API_KEY` set but
  the listing call failing (bad key, network down) prints a stderr warning **before the
  terminal opens** — naming the source and the error — and discovery continues down the
  ladder. A set key is a user statement; failing it silently would hide a misconfiguration
  behind a mysteriously shorter roster. (Rung 1 stays silent on connection failure: an absent
  Ollama is the normal case, not a statement.)
- **Nothing found is the honest no-provider state.** No Ollama answering, no key set — the
  server starts unconfigured exactly as §3.5's `Ok(None)` arm always did, and tui-crate.md
  §5.7's notice now names the three ways in: run Ollama, set a key, or write the file.

**Mechanism.** Every edge already exists; the boundary map does not change:

| Piece | Crate | Why there |
|---|---|---|
| `Transport::get_json` — a GET seam beside the existing streaming POST | `providers` | the transport trait lives here; a listing GET is transport, not dialect knowledge |
| `list_models(dialect, base_url, key)` | `providers` | the URL join is `{base_url}/v1/models`, the same shape as the providers' own `{base_url}/v1/chat/completions` (`crates/providers/src/openai.rs`) and `{base_url}/v1/messages` (`crates/providers/src/anthropic.rs`) |
| `discover_config(env, transport)` | `core` | env and transport are **injected** — the Clock pattern — so `core` still reads no real env and opens no socket in tests |
| re-export of `discover_config` | `server` | the corridor `AgentConfig` already travels (§3.4), so `cli` can name it |
| the call site, in the load ladder's `Ok(None)` arm | `cli` | the entrypoint owns argv, env, and stdio (GC7/10) |

**Open question — catalog caching and login.** No catalog cache in v1: every zero-config
launch re-lists, which is one to three fast HTTP calls. codex's 5-minute-TTL + ETag cache
(reports/codex.md §4) is the precedent to follow when launch latency is *measured* to hurt,
not before. Likewise deliberately not attempted: OAuth/subscription login as a key source —
pi ships it for Anthropic/Copilot/Codex-style plans (reports/pi.md §8 item 6), but that is a
whole auth flow, not a fallback rung.

---

## 4. Acceptance — how a local run proves it end to end

Live validation is env-gated and `#[ignore]`d (it needs the user's machine); it is the
acceptance proof, run by the coordinator against the user's Ollama.

1. **Deterministic (offline, CI):** `reasoning_alias.sse` normalizes to `Delta::Thinking` at all
   chunk sizes; the coverage tripwire is green; `build_agent_parts` constructs the right provider
   with the right params/timeouts; `LiveIngredients::build` returns Ok with the session cwd; the
   `cli` loader honors precedence and the no-config fallback. All in the standard `cargo test`.
2. **Live provider (the bug fix + the dialect):**
   `HEPH_LIVE_PROVIDER_TESTS=1 HEPH_OPENAI_BASE_URL=http://localhost:11434
   HEPH_OPENAI_MODEL=qwen3.8:27b-mlx cargo test -p hephaestus-providers -- --ignored
   live_openai_compatible_one_turn` — re-proves the OpenAI path against real Ollama; with the
   alias, reasoning now reaches `Delta::Thinking` instead of vanishing.
3. **Live end-to-end (the wiring):** drop the `./hephaestus.toml` above, run `hephaestus repl`,
   `new . qwen3.8:27b-mlx`, `say read README.md` — a real turn streams into the log with a
   `Thinking` block and a `read` tool call, driven through `Server::with_ingredients` →
   `LiveIngredients` → `build_agent_parts` → `OpenAiProvider` → `UreqTransport` → Ollama.

Steps 2–3 are the manual acceptance the plan's final step records; step 1 is the CI gate.
