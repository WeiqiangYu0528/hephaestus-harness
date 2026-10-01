# The state directory — implementation plan

Status: **PLANNED, 2026-10-02.** Spec: [docs/design/state-dir.md](../design/state-dir.md),
binding. Branch `gui-design`, written against `db4bc5a`. User ruling 2026-10-01: the default
database moves to `$HEPH_STATE_DIR/projects/<key>/hephaestus.db`; `--db` still overrides; one
daemon per folder, one SQLite writer per database; old `./hephaestus.db` files are untouched.

**Shape.** Six tasks in two batches plus a closure.

| Batch | Tasks | Notes |
|---|---|---|
| A | T1 `gateway` ∥ T2 `server` ∥ T5 `electron` | disjoint files |
| B | T3 `cli` source ∥ T4 `cli` end-to-end tests | disjoint files; T4 writes against spec §5's API, which T3 implements verbatim |
| — | T6 closure | |

Each task names the files it **owns**. No other task edits them.

---

## Global Constraints (binding on every task)

1. **Implementers never run `cargo` or `npm`. The coordinator gates.** Write each task's tests
   first, then the code; the coordinator runs them (§ Gates).
   - Report the exact test names you added or changed, so the coordinator can check that each
     fails before the change and passes after.
   - Do not commit; the coordinator commits after each gate.
2. **Exclusive file ownership.** Touching a file your task does not own means stop and report: it
   is a plan defect, not a judgment call.
   - A separate pipeline (webfetch) runs concurrently. Never touch `docs/design/webfetch.md` or
     `docs/plans/webfetch-plan.md`.
   - If a webfetch task owns a file listed here (likely candidates: `crates/cli/src/main.rs`,
     `crates/server/src/dispatch.rs`, `CLAUDE.md`), the coordinator runs the two tasks one after
     the other. Neither task re-applies the other's edits by hand.
3. **Versions do not move.** `events::SCHEMA_VERSION`, `protocol::PROTOCOL_VERSION` and
   `server::DB_SCHEMA_VERSION` stay at their current values. `DaemonRecord` gains no field. A task
   that finds itself bumping any of them stops and reports (spec §10).
4. **Zero lines in these trees:**
   - `crates/core`, `events`, `protocol`, `providers`, `tools`, `sandbox`, `vcs`, `mcp`, `hooks`
     and `tui`;
   - `web/`;
   - `crates/gateway/examples/`, `crates/gateway/tests/`.

   In particular, `core`'s `build_agent_parts` keeps its `.hephaestus-evicted` default; the
   production override lives in `server` (spec §7.2). A change needed in any of these is a spec
   defect to report.
5. **No new dependency,** Rust or npm. `scripts/check_boundaries.py` and `Cargo.lock` are
   untouched. FNV-1a is written out in `std` (spec §2.1). `std`'s `DefaultHasher` is **forbidden**
   for the key: its algorithm may change between Rust releases.
6. **The spec §2.3 golden vectors are a persisted format.** Assert every value literally. A
   mismatch means the implementation is wrong. **Never edit an expected value to make a test
   pass**: that re-keys every user's state (claude-code `CHANGELOG.md:2478`).
7. **No migration, ever.** No code path opens, reads, copies, moves or deletes a legacy
   `./hephaestus.db`, its `-wal`/`-shm`, or a legacy `.hephaestus-evicted/`. There are two
   sanctioned exceptions:
   - the `is_file()` check that gates the notice (spec §6);
   - an explicit `--db` naming the old database.
8. **stdout contracts.** `serve` on stdio prints NDJSON, `serve --listen` exactly one ready line,
   `gui` exactly one URL line. Every message this plan adds goes to **stderr**.
9. **No test may write under the real `$HOME`.** Every spawn of the binary sets a temp
   `HEPH_STATE_DIR`. After this change, a spawn without one and without `--db` writes into the
   developer's `~/.hephaestus/projects/`.
10. **Constants cite provenance.** `KEY_SLUG_MAX_BYTES` is a `pub const` in
    `crates/gateway/src/config.rs` with a `PROVENANCE:` comment. That is gateway-crate-plan.md
    Global Constraint 8, and its existing test checks the comment. Use spec §2.1's text. Private
    constants (the FNV parameters, `PROJECTS_DIR`, `DB_FILE_NAME`, `EVICTED_DIR_NAME`) each carry
    a one-line provenance comment.
11. **House rules.**
    - `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]`: every new `pub` item is documented,
      and each new doc cites the spec section it implements.
    - No `HashMap`/`HashSet`; edition 2024; default `cargo fmt` style.
    - Inline `#[cfg(test)] mod tests`, except the binary-spawning tests in
      `crates/cli/tests/end_to_end.rs`.
12. **Docs in the same commit as the behavior,** using the exact text in spec §12. A doc whose
    claim becomes false in your task is your task's to fix, if your task owns it.

---

## Batch A

### T1 — `gateway`: the key, `projects/`, the transitional guard

**Owns:** `crates/gateway/src/registry.rs`, `crates/gateway/src/config.rs`,
`docs/design/gateway-crate.md`.

**Depends on:** nothing.

**Tests first** (spec §11.1-§11.2), inline in `registry.rs`:

1. `fnv1a_64_matches_the_published_vectors`.
2. `key_for_cwd_golden_vectors`: every `key_for_cwd` row of spec §2.3, literally, including the
   165-byte `L` and the CJK `C` inputs, built exactly as the table writes them. **Replaces**
   `key_for_cwd_replaces_every_slash_with_a_dash` (`:1182`).
3. `key_for_cwd_separates_paths_the_old_key_flattened_together`.
4. `key_for_cwd_is_bounded_for_any_input`.
5. `discover_of_a_record_naming_another_cwd_at_our_key_reads_as_foreign`. Write the record's
   bytes straight to `daemons/<key_for_cwd(ours)>.json`, mode `0600`, then `discover` gives
   `Foreign`. **Replaces** `discover_with_a_flattened_path_collision_reads_as_foreign_not_the_
   callers_own` (`:1745`).
6. `open_projects_dir_creates_it_owner_only` (mode `0700`, idempotent),
   `open_projects_dir_refuses_a_symlink`, `open_projects_dir_refuses_a_group_or_other_bit`, and
   `open_projects_dir_never_creates_daemons`. Mirror the existing `daemons/` tests' fixtures.
7. `project_dir_is_projects_slash_key`: pure, against a literal.
8. `live_legacy_record_*`, using the existing `spawn_fake_healthz_server` (`:1121`) and
   `closed_port_endpoint` (`:1106`). The cases:
   - `Some` for a live record at `legacy_key_for_cwd`'s name with matching `cwd` and `db`;
   - `None` for: no file; another `cwd`; another `db`; a stale probe; undecodable bytes;
   - `None` when there is no `daemons/` at all, and `daemons/` is still absent afterwards.

**Then:**

- **The key.**
  - A private `fn fnv1a_64(bytes: &[u8]) -> u64` with the published offset basis and prime.
  - `pub const KEY_SLUG_MAX_BYTES: usize = 96;` in `config.rs`, with spec §2.1's `PROVENANCE:`
    text.
  - `key_for_cwd` gets spec §2.1's body:
    - flatten `/` → `-`;
    - keep the last ≤ 96 bytes, moving the cut forward to a char boundary;
    - append `-` and the zero-padded 16-hex hash.

    Its doc cites state-dir.md §2-§3 and says it now names `projects/<key>/` too.
- **The legacy key.** `pub fn legacy_key_for_cwd(cwd: &str) -> String` is the old body. Its doc
  says it is transitional and repeats spec §3.4's removal trigger.
- **`projects/`.**
  - Generalize `open_daemons_dir`/`open_daemons_dir_once` (`:538-639`) into a private
    `open_private_subdir(root, name)`. Keep the two-attempt loop and `KeptDisappearing`. Keep
    `open_daemons_dir` as a thin caller so `publish`/`discover`/`remove_if_unchanged` are
    untouched.
  - Add `const PROJECTS_DIR: &str = "projects";`,
    `pub fn open_projects_dir(root: &Path) -> Result<PathBuf, RegistryError>`, and the pure
    `pub fn project_dir(root: &Path, cwd: &str) -> PathBuf`.
- **`pub fn live_legacy_record(root: &Path, cwd: &str, db: &str) -> Result<Option<DaemonRecord>,
  RegistryError>`**, read-only, exactly as spec §3.4 states. It reuses `discover`'s file checks
  and the crate-private `probe`; it creates nothing.
- **Docs inside `registry.rs`.**
  - The module doc: `"projects"` joins the path literals.
  - `RegistryError::Directory`'s field doc: "`root.join("daemons")` or `root.join("projects")`".
  - `DirectoryReason`'s variant docs: "the directory", not "`daemons/`".
  - The `key_for_cwd` "ambiguous in principle" paragraph is replaced by the hashed-key
    explanation.
- **`gateway-crate.md`**, exact text per spec §12.3:
  - §6.1 superseded-in-part block and tree;
  - §6.7 line;
  - §11 row;
  - §16 Q11 RESOLVED;
  - §16 Q1 note;
  - §1.3 module-map line for `registry.rs` gains "`projects/`'s permission boundary".

**Done when:** all eight test groups pass under the coordinator's Gate A, every pre-existing
`registry.rs` test passes unchanged except the two named replacements, and `gateway-crate.md`
carries the five amendments.

### T2 — `server`: the injected eviction directory

**Owns:** `crates/server/src/dispatch.rs`: `LiveIngredients`, `RediscoveringNoProviders` and
their tests only.

**Depends on:** nothing.

**Tests first** (spec §11.3):

1. `live_ingredients_with_eviction_dir_overrides_the_core_default`.
2. `live_ingredients_without_eviction_dir_keeps_the_core_default`. Asserts
   `cwd.join(".hephaestus-evicted")`, which pins that `core` is untouched.
3. `rediscovered_ingredients_carry_the_injected_eviction_dir`. Mirror the existing test that
   proves `rediscover` carries the MCP bundle.

**Then:**

- **`LiveIngredients`** (`:1082`): add `eviction_dir: Option<PathBuf>`; `new` sets `None`; add
  `pub fn with_eviction_dir(mut self, dir: PathBuf) -> Self`. In `build` (`:1162-1194`), bind
  `build_agent_parts`' `SessionConfig` as `mut cfg`, then set `cfg.eviction_dir = dir.clone()`
  when the field is `Some`.
- **`RediscoveringNoProviders`** (`:346`): the same field and setter. `rediscover` (`:482-491`)
  carries it onto each `LiveIngredients` it builds, next to the MCP bundle clone.
- **Doc comments** on both setters. They cite state-dir.md §7.2 and name the failure the carry
  prevents: a rediscovered daemon falling back to writing side-cars into the project folder.

**Done when:** the three tests pass under Gate A, and no other `AgentIngredients` implementor or
`build` call site changed (spec §7.2).

### T5 — Electron: the guard message, the key-free record lookup, the inverted assertions

**Owns:** `electron/src/gui.js`, `electron/tests/gui.test.js`, `electron/tests/e2e/harness.js`,
`electron/tests/e2e/shell.spec.ts`, `electron/tests/e2e/packaged.spec.ts`,
`docs/design/electron-shell.md`.

**Depends on:** nothing for the code. Its two e2e assertions only pass against a binary built
after Batch B.

**Then** (spec §9):

- **`gui.js:276-283`.** `cwdGuardMessage` gets spec §9's exact text, and `dbPath` is deleted.
  `checkCwdGuard` and the `cwd-refused` kind are unchanged.
- **The record lookup.** Delete `keyForCwd` in `gui.test.js:84-86` and `e2e/harness.js:81-83`.
  `readRegistryRecord(stateDir, cwd)` now:
  - lists `join(stateDir, "daemons")`, keeping names ending `.json` and not containing `.tmp.`;
  - requires exactly one, and throws naming what it found otherwise;
  - parses it, and asserts `record.cwd === cwd`, with `cwd` canonicalized the same way the
    helper's callers already do.

  This works against both old-key and new-key binaries, so the shell suite never needs its own
  copy of FNV-1a.
- **`shell.spec.ts:189-190` and `packaged.spec.ts:255-256`.** Replace the "default
  `./hephaestus.db` exists" assertion with two:
  - exactly one `${stateDir}/projects/*/hephaestus.db` exists;
  - `${projectDir}/hephaestus.db` does not.

  Both carry messages naming state-dir.md §1.
- **`electron-shell.md` §2.5**: the dated note from spec §12.7.

**Done when:** `npm --prefix electron run check` and `run test` pass under Gate A. The e2e runs
at Gate B.

### Gate A (coordinator)

```bash
cargo nextest run -p hephaestus-gateway -p hephaestus-server
cargo test -p hephaestus-gateway --example scripted_daemon   # the example compiles against registry
npm --prefix electron run check && npm --prefix electron run test
```

**Expected, and not a failure of Batch A.** After T1, `-p hephaestus-cli` has exactly two known
failures. Both assert the old collision, and Batch B replaces both:

- `discover_or_start_foreign_names_a_registry_key_collision_when_there_is_one` (`main.rs:3792`);
- `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd`
  (`end_to_end.rs:1847`).

Do not run the workspace gate between the batches. Commit T1, T2 and T5 after Gate A.

---

## Batch B

### T3 — `cli` source: the state module, the default, the notice, the wiring

**Owns:** `crates/cli/src/state.rs` (new), `crates/cli/src/lib.rs`, `crates/cli/src/main.rs`,
`docs/design/cli-crate.md`, `docs/design/provider-wiring.md`, `docs/design/gui.md`, and
`CLAUDE.md` (lines 66-69 and 89 only).

**Depends on:** T1 and T2.

**Tests first** (spec §11.4, unit tests):

- **`state.rs`:**
  - `default_db_path_is_the_spec_literal` (`/state/projects/-Users-alice-src-hephaestus-
    c40097763442795b/hephaestus.db`) and `eviction_dir_is_the_spec_literal`;
  - `resolve_db_prefers_the_flag` and `resolve_db_defaults_without_one`;
  - `legacy_db_notice_*`: present + defaulted gives spec §6's exact text; absent gives `None`;
    explicit gives `None`; legacy path == default gives `None`;
  - `ensure_project_dir_creates_projects_and_key_owner_only`,
    `ensure_project_dir_refuses_a_loose_projects_dir` and
    `ensure_project_dir_accepts_an_existing_key_dir`.
- **`main.rs`:**
  - `db_flag_reads_the_value_or_none`;
  - `flag_scans_ignore_a_leading_verb`, updated for `db_flag`;
  - `absolute_path_of_the_legacy_db_flag_has_no_redundant_current_dir_component`, which renames
    and re-points `:3009` from `DEFAULT_DB` to the literal `"./hephaestus.db"`;
  - `resolve_state_dir_from_rejects_a_relative_home`;
  - `discover_or_start_foreign_same_cwd_names_the_running_database` (spec §3.3), which
    **replaces** the A38 test at `:3792`.

**Then:**

- **`state.rs`.** Exactly spec §5's API: `DB_FILE_NAME`, `EVICTED_DIR_NAME`, `default_db_path`,
  `eviction_dir`, `DbChoice` (+ `path()`), `resolve_db`, `legacy_db_notice` and
  `ensure_project_dir`.
  - Directory names come from `hephaestus_gateway::registry::project_dir`; no `"projects"` literal
    in `cli`.
  - `ensure_project_dir` calls `registry::open_projects_dir`, then
    `DirBuilder::new().mode(0o700).create(..)`, tolerating `AlreadyExists` when the path is a
    directory.
  - `lib.rs` gains `pub mod state;`.
- **`main.rs`, in this order:**
  1. Delete `DEFAULT_DB` (`:71`). `db_path` (`:177-190`) becomes `db_flag(args) ->
     Option<PathBuf>`; fix `config_path`'s doc, which calls it "`db_path`'s twin".
  2. `resolve_state_dir_from` refuses a non-empty relative `$HOME`, with S5's reasoning (spec §4).
  3. `run_repl`, `run_tui` and `run_serve_stdio` take `db_flag: Option<PathBuf>` instead of
     `db_path: &Path`, and switch to spec §5's order: `canonical_cwd` → `resolve_state_dir` →
     `state::ensure_project_dir` → `state::resolve_db` → notice (stderr) → `open_store` → the
     rest, as today. `run_serve_stdio`'s "byte-identical" doc gains its third named exception
     (spec §5).
  4. `run_serve_ws` (`:1218`) follows spec §5's row:
     - after its existing argv validation: `ensure_project_dir` → `resolve_db` → notice →
       `db_abs`;
     - then the **guard**: `registry::live_legacy_record(&state_dir, &cwd_string, &db_string)`,
       where the two strings are the `to_string_lossy()` forms of the canonical cwd and `db_abs`
       — the same strings a `DaemonRecord` carries. On `Ok(Some(r))`, print spec §3.4's exact
       text and exit `FAILURE`; on `Err`, print it and exit `FAILURE`;
     - then `Listener::bind`, as today.
  5. `run_gui` (`:1924`) and `run_attach` (`:2317`): `resolve_db` + notice before
     `discover_or_start`; `db_abs` comes from the choice. They create nothing (spec §4).
  6. `server_for` (`:935`) gains `eviction_dir: PathBuf`. Apply `.with_eviction_dir(..)` on both
     the `LiveIngredients` and the `RediscoveringNoProviders` branches. The four callers pass
     `state::eviction_dir(&state_dir, &cwd_string)`.
  7. `discover_or_start` (`:1787-1804`): the A38 `note` becomes spec §3.3's same-folder note,
     whose condition is `record.cwd == cwd`. The surrounding sentence is unchanged.
  8. `print_help`: spec §5's `--db` line, after `--config`'s.
- **Docs:**
  - `cli-crate.md` §2 dated block and §6 structure line (spec §12.4);
  - `provider-wiring.md:362-363` (spec §12.6);
  - `gui.md:77` (spec §12.5);
  - `CLAUDE.md:66-69` and `:89` (spec §12.1-§12.2). Leave the rest of CLAUDE.md for T6.

**Done when:** the T3 unit tests pass under Gate B, `main.rs` contains no `DEFAULT_DB`, and every
`open_store` in a `Server`-building path is preceded by `ensure_project_dir`.

### T4 — `cli` end-to-end tests

**Owns:** `crates/cli/tests/end_to_end.rs`.

**Depends on:** T1, and T3's API as spec §5 fixes it; Gate B runs T3 and T4 together.

**New tests** (spec §11.4):

1. `default_db_lands_in_the_state_folder_and_the_project_stays_empty`.
2. `legacy_db_notice_prints_once_to_stderr_and_never_touches_the_old_file`. The planted
   `./hephaestus.db` is a fixed non-SQLite byte string. Cover `repl` and `serve`, plus the
   `--db elsewhere` negative.
3. `gui_stdout_stays_one_url_line_with_a_legacy_db_present`.
4. `a_hand_started_default_daemon_is_live_to_a_default_gui`: same port, one record under
   `daemons/`. This pins spec §5's client/daemon identity.
5. `formerly_colliding_folders_each_get_their_own_daemon`. **Replaces**
   `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd` (`:1847`).
6. `a_live_legacy_registered_daemon_on_the_same_db_blocks_a_second_writer`. Rename the live
   daemon's record to `gateway_registry::legacy_key_for_cwd`'s name. Then:
   - the same `--db` exits `1` with spec §3.4's text, with no new-key record;
   - a different `--db` starts.

   Kill every spawned daemon in a `Drop` guard.

**Updated fixtures:**

- Each `cwd.join("hephaestus.db")`/`project_dir.join("hephaestus.db")` that stands for *the
  default* becomes `hephaestus_cli::state::default_db_path(&state_dir, &cwd_str)`. That is
  `:1176`, `:1290` (the stale record's `db`, which must equal `run_gui`'s string byte-for-byte),
  `:1462`, `:1527` and `:1588`.
- The foreign-db test's `our_default_db` (`:1824`) changes the same way.
- `:1628` and `:1698` pass `--db` explicitly. Leave them, except as below.
- `bare_hephaestus_refuses_a_protocol_version_mismatch_before_connecting` (`:1692`): start its
  daemon **without** `--db`, so the bare client reaches `version_gate`, not `Foreign`.
- `no_daemon_flag_writes_no_registry_entry` (`:1588`) gains: the database is at the default path;
  `daemons/` is still absent.
- `invalid_listen_value_opens_no_store_and_no_socket` (`:791`) gains: `projects/` was not created.

Every spawn sets a temp `HEPH_STATE_DIR` (Global Constraint 9).

**Done when:** all of the above pass under Gate B, and no test in the file names `DEFAULT_DB` or
assumes `<project>/hephaestus.db` is the default.

### Gate B (coordinator)

```bash
cargo nextest run -p hephaestus-cli          # T3 + T4; expect the Batch A failures gone
cargo nextest run --workspace                 # the batch gate
cargo clippy --all-targets -- -D warnings     # once per pipeline
python3 scripts/check_boundaries.py           # must be unchanged and green
cargo build -p hephaestus-cli && HEPHAESTUS_BIN=$PWD/target/debug/hephaestus npm --prefix electron run e2e
npm --prefix web run e2e                      # once per pipeline; expected unaffected (spec §9)
```

If `crates/gateway/tests/scripted_daemon.rs` or a freshly built binary times out under
`--workspace` load, re-run that file alone before believing it. CLAUDE.md records macOS
Gatekeeper's first-launch cost for fresh binaries. Commit T3 and T4 together after Gate B.

---

## T6 — Closure

**Owns:** `CLAUDE.md` (the landed-result paragraph), `README.md`,
`docs/design/state-dir.md` (a new "Result" section), and this file (a "Result — closure"
section).

1. **Measure, do not assert.**
   - Run `git diff --stat db4bc5a..HEAD` for each tree in spec §10's zero list and non-zero list.
   - Grep the three version constants against their `db4bc5a` values.
   - Confirm `Cargo.lock` and `scripts/check_boundaries.py` are byte-identical.
   - Record every prediction that came out wrong, with its mechanism, as this repo always has.
2. **Use the product** (the maintainer's standing rule: green tests are not product validation).
   Work in a scratch git project with a planted old `hephaestus.db`, copied from a real session,
   and a temp `HEPH_STATE_DIR`:
   - **Notice and URL.** Run `hephaestus gui --no-open`. Read the notice on stderr and the URL on
     stdout. Open the URL in the browser pane and screenshot it: the session list is empty.
   - **The old file.** Stop the daemon. Run `gui --no-open --db ./hephaestus.db`; the old
     sessions are listed. Run the same without `--db` while that daemon is up, and read the §3.3
     note in the refusal.
   - **The project folder.** Run one turn (a real provider or the scripted daemon). Then
     `git status --porcelain` shows nothing Hephaestus wrote, and
     `ls -la $HEPH_STATE_DIR/projects/*/` shows `0700`, the database, `-wal` and `-shm`.
   - **Electron.** `npm --prefix electron start` from the project opens the app on the new
     database.
3. **Docs:**
   - README's "Where state lives" section (spec §12.8);
   - a short CLAUDE.md paragraph at the end of the deferred-capabilities block, the restyle
     paragraph's length, saying:
     - what moved (database, side-cars), to where, and what did not;
     - the registry re-key, closing gateway Q11;
     - the transitional guard and its removal trigger;
     - the version cost: SCHEMA/PROTOCOL/DB_SCHEMA **+0**, `DaemonRecord` **+0** fields, file
       name changed;
     - spec §13's gaps;
   - the Result sections in the spec and in this file.
4. **File the follow-ups,** each with spec §13's text:
   - the cross-session eviction collision (§7.3);
   - an Electron channel for the notice (§16 Q4);
   - a `hephaestus projects` listing and cleanup verb;
   - removing the guard at its trigger;
   - README's stale crate table.

**Done when:** both Result sections exist with measured numbers, the hand-check's screenshots
have been read, and the follow-ups are filed.

---

## Risks

| Risk | Guard |
|---|---|
| A key implementation that differs by one byte orphans every user's state | Global Constraint 6; literal golden vectors from an independent implementation (spec §2.3) |
| The upgrade window puts two writers on one database | spec §3.4's guard; the remaining `--no-daemon`/`repl`/`serve` route is pre-existing and named (spec §13.2) |
| A test writes into the developer's real `~/.hephaestus` | Global Constraint 9; T4's spawns audited |
| The client and the daemon disagree on the default and every attach reads `Foreign` | one resolver (`state::resolve_db`), `--db <abs>` forwarding, and T4 test 4 |
| A rediscovered daemon silently writes side-cars into the project again | T2 test 3 |
| A shared file with the webfetch pipeline | Global Constraint 2 |
| `core` drifts because the default seemed easier to change there | Global Constraint 4; T2 test 2 |

## Result — closure

*To be written by T6.*
