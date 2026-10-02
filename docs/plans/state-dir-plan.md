# The state directory — implementation plan

Status: **LANDED 2026-10-02** (was: PLANNED; T1-T6, see "Result — closure" for what was measured
and what is owed). Spec: [docs/design/state-dir.md](../design/state-dir.md),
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
  RegistryError>`**, exactly as spec §3.4 states. It reuses `discover`'s file checks and the
  crate-private `probe`; it leaves no record or directory behind. *(Corrected at closure,
  2026-10-02: this bullet said "read-only" and "it creates nothing". Not so once `daemons/`
  exists: the §6.7 verification ends in `current_uid`, which creates and unlinks
  `.uid-probe.<pid>` under the state root. The behaviour is unchanged; only the claim was wrong.
  Spec §3.4 has the corrected text, and
  `live_legacy_record_with_a_daemons_dir_leaves_nothing_behind` pins the claim that does hold.)*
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

Measured at `3530747`, against the baseline `db4bc5a`, unless a line says otherwise. **Every line
count here leaves out `docs/design/webfetch.md` and `docs/plans/webfetch-plan.md`.** They are in the
range through two other-pipeline docs commits, `362368d` and `5cfac3f`, which touch nothing else
(+1971 and +1408 lines against the baseline). T6's own commit is in no range figure.

**Shipped.**
- Spec and plan: `3b81365` (2 files, +1345).
- Batch A, T1 gateway ∥ T2 server ∥ T5 electron: `b8129f2` (10 files, +1211/-145).
- Batch B, T3 cli source ∥ T4 cli end-to-end tests: `76d58a7` (8 files, +1746/-203).
- Review fix: `3530747` (4 files, +726/-81). A dead record for this folder on another database is
  now `Stale` and gets replaced, in both directions (see "Review fix").
- T6 closure, the commit that carries this section: `CLAUDE.md`, `README.md`, the spec's §0.1 and
  §11, this section, one `gui.md` line, and three comment-only edits (see "Line deltas").
- The range, webfetch docs left out: 20 files, +5003/-404. The per-commit figures above do not add
  up to it, because a file touched by two commits nets out.

**Version deltas (spec §10): every one held.**

| Surface | `db4bc5a` | `3530747` |
|---|---|---|
| `events::SCHEMA_VERSION` | 10 | 10 |
| `protocol::PROTOCOL_VERSION` | 23 | 23 |
| `server::DB_SCHEMA_VERSION` | 2 | 2 |
| `DaemonRecord` | 9 fields | 9 fields; one doc comment reworded, JSON unchanged |
| `Cargo.lock`, `scripts/check_boundaries.py` | | byte-identical (`git diff --quiet`, exit 0 for both) |
| `crates/events`, `crates/protocol` | | 0 files changed, so every method, notification, `Capability`, `ErrorData`, `SurfaceEvent` and `JournalEvent` count is +0 |
| Dependencies | | no `Cargo.toml`, `package.json` or lockfile among the 20 changed files |
| New public API | | exactly §10's row: four `registry` functions, `KEY_SLUG_MAX_BYTES`, two `with_eviction_dir`, the `state` module (which holds the one new enum, `DbChoice`). No existing public enum in the six changed source files gained or lost a variant |

**Line deltas by tree** (`git diff --numstat db4bc5a..HEAD -- <tree>`; spec §10, Global Constraint 4).

| Tree | Predicted | Measured |
|---|---|---|
| `crates/core` | 0, the prediction most at risk | **0**. It held because the override lives in `server`, applied after `build_agent_parts` returns (spec §7.2) |
| `events`, `protocol`, `providers`, `tools`, `sandbox`, `vcs`, `mcp`, `hooks`, `tui` | 0 | **0** each |
| `crates/gateway/examples`, `crates/gateway/tests` | 0 | **0** each |
| `web/` | 0 | **0** in the range. T6 adds one declared exception to Global Constraint 4: **`web/` +11/-8 comment lines, 0 code** (`ui/bench/selectors.ts`) |
| `crates/gateway/src` | `registry.rs`, `config.rs` | exactly those two: +1190/-109 and +13/-0. T6 adds a doc comment to `lib.rs`: +4/-2, 0 code |
| `crates/server` | `src/dispatch.rs` only | exactly that file: +178/-1 |
| `crates/cli` | `main.rs`, `lib.rs`, `state.rs` (new), `tests/end_to_end.rs` | exactly those four: +369/-116, +6/-0, +384/-0, +1160/-114. T6 adds a doc line to `src/config.rs`: +1/-1, 0 code |
| `electron/src/gui.js` | the message only | +8/-6: the message, `dbPath` deleted, and the guard's doc re-reasoned. No logic |
| `electron/tests` | `gui.test.js`, `e2e/{harness.js, shell.spec.ts, packaged.spec.ts}` | exactly those four: +67/-14, +59/-17, +15/-3, +13/-3 |

**Tests, by name.** A script read each `#[test]` and its `fn` at both revisions, so a rename counts
as one removed and one added.
- Rust: +59 added, -6 removed, net +53. `registry.rs` 41 → 67, `dispatch.rs` 195 → 198, `state.rs`
  0 → 13, `main.rs` 104 → 108, `end_to_end.rs` 21 → 28. `config.rs` stays at 1: its provenance test
  covers `KEY_SLUG_MAX_BYTES` automatically.
- The six removed ones are all replaced or renamed:
  - `key_for_cwd_replaces_every_slash_with_a_dash` → `key_for_cwd_golden_vectors`.
  - `discover_with_a_flattened_path_collision_reads_as_foreign_not_the_callers_own` →
    `discover_of_a_record_naming_another_cwd_at_our_key_reads_as_foreign`.
  - `discover_or_start_foreign_names_a_registry_key_collision_when_there_is_one` (the A38
    diagnostic's test) → `discover_or_start_foreign_same_cwd_names_the_running_database`.
  - `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd` →
    `formerly_colliding_folders_each_get_their_own_daemon`.
  - `absolute_path_of_the_default_db_has_no_redundant_current_dir_component` is renamed
    `absolute_path_of_the_legacy_db_flag_has_no_redundant_current_dir_component`.
  - `discover_with_mismatched_db_reads_as_foreign` is renamed
    `discover_with_mismatched_db_and_a_live_daemon_reads_as_foreign` (the fix batch).

**Gates.**
- **Gate B** (2026-10-02 09:50-10:05, the `76d58a7` tree):
  - `cargo fmt --all --check`, `cargo clippy --all-targets -- -D warnings`,
    `python3 scripts/check_boundaries.py` and `cargo build -p hephaestus-cli`: green.
  - `cargo nextest run --workspace`: 3184 tests ran, 3183 passed, 1 failed, 4 skipped (142 s).
  - Electron e2e: 1 of 1 passed (`shell.spec.ts`). Web e2e: 80 passed, 1 skipped (2.5 min).
  - All 21 test names from T3 and T4 exist exactly once. The 10 headline ones are confirmed PASS in
    the log.
- **The one failure** is `hephaestus-sandbox::enforcement defaults_read_still_works_in_auto_on_macos`.
  It reads `AppleInterfaceStyle`, which exists only in macOS Dark mode. Pre-existing, unrelated and
  already filed separately. Not fixed here.
- **Fix-batch gate** (10:50-10:58, the tree that became `3530747`), scoped to the two crates it
  touched: `cargo fmt --all --check` green; `cargo nextest run -p hephaestus-gateway -p
  hephaestus-cli`: 694 ran, 694 passed, 0 skipped (141 s); `cargo test -p hephaestus-gateway
  --example scripted_daemon`: 6 passed; `cargo clippy -p hephaestus-gateway -p hephaestus-cli
  --all-targets -- -D warnings` green; `check_boundaries.py` green; `npm --prefix electron run test`:
  101 passed. That gate did not include the Electron or web end-to-end suites.
- `packaged.spec.ts`, whose two assertions T5 inverted, was not part of either gate. It needs the
  packaged `.app` (`npm --prefix electron run dist`, the maintainer's step).

**Hands-on (T6 step 2).** Run by the coordinator, 2026-10-02 10:07-10:20. Setup: a scratch git
project holding a copy of a real `./hephaestus.db` (`sqlite3 .backup`, 1 session); a temp
`HEPH_STATE_DIR`; the debug binary built at Gate B from the `76d58a7` tree; a real provider, Ollama
`qwen3.8:27b-mlx`, in Ask mode.
1. **`gui --no-open`, no `--db`.** Exit 0. Stdout is exactly 1 line, the URL. Stderr is exactly §6's
   notice: `hephaestus: the default database moved — this folder's is now
   <state>/projects/<key>/hephaestus.db; the older ./hephaestus.db here is untouched and no longer
   opened by default (run with --db ./hephaestus.db to keep using it)`. The key for
   `/private/tmp/…/smoke-statedir/proj` is
   `s-workspace-harness-research-51b9299b-b371-4e55-899e-a99cfa67c383-scratchpad-smoke-statedir-proj-bf341ebae9e4b2e5`,
   113 bytes, the maximum. The 96-byte cut lands mid-word ("Download|s"), as §2.1 specifies. An
   independent Python FNV-1a gives the same key.
2. **Browser pane.** The web client connected to the new, empty database. The planted session was
   absent; only the client's auto-created "New session" was listed.
3. **A real turn.** `bash seq 1 100000`, approved once, produced 588,895 bytes. That output was
   evicted to `<state>/projects/<key>/evicted/0-0-0.txt`. A follow-up turn's `read` of that file
   ran with **no approval prompt** and returned "1, 2, 3" (spec §7.1).
4. **The project folder after both turns.** `git status --porcelain --ignored` shows only the 3
   planted files. There is no `.hephaestus-evicted/`. The planted db, `-wal` and `-shm` have
   identical shasum, size and mtime.
5. **The state tree.** `projects/`, `projects/<key>/` and `daemons/` are all `0700`. `<key>/` holds
   `hephaestus.db`, `-wal`, `-shm` and `evicted/`. **Observation:** `evicted/` itself is `0755`
   with `0644` files, made by `core`'s eviction write under the default umask. Its `0700` parent is
   what protects it (follow-up F12).
6. **Electron.** The dev shell ran from the project, driven through Playwright `_electron` (not
   `npm --prefix electron start`, as step 2 wrote it), on the same state dir. It attached to the
   default daemon, the sidebar listed exactly the new session, and the screenshot was read.
7. **Idle shutdown.** After 300 s it removed the registry record cleanly. Only the `.log` remained.
8. **`gui --no-open --db ./hephaestus.db`.** Exit 0, one URL line, and empty stderr: no notice for
   an explicit `--db`. The browser listed the planted session ("Hi", project "temp").
9. **`gui --no-open`, no `--db`, while that daemon was up.** Exit 1: a refusal carrying the §3.3
   note, which names `--db <proj>/hephaestus.db` and the pid. The legacy notice prints first.
10. **A defect, found and fixed.**
    - **Trigger.** A default daemon was stopped with SIGTERM. A signal does not clean up the record.
    - **Result.** `gui --no-open --db ./hephaestus.db` refused with exit 1: "…(it is this folder's
      own daemon, on another database: … or stop pid 26321 first) — refusing to overwrite it". But
      pid 26321 was already dead.
    - **Cause.** `discover` classified a record with a mismatched db as `Foreign` before any
      liveness probe. So a stale record for the same folder blocked `--db` until a default-db `gui`
      cleared it, and that run did clear it ("attempt 0: stale registry entry; removing it and
      retrying"). Fixed in `3530747`.

**Predictions and claims that came out wrong.** None of spec §10's came out wrong. Three claims
elsewhere in the spec did, and each was found by use or by review, not by counting:
- **§3.3, as first written: a record for this folder on another database reads `Foreign`.**
  `Foreign` means "never overwrite" (gateway-crate.md §6.5) and `discover` compared `db` before it
  probed, so a *dead* daemon's record blocked every start on the other database (hands-on 10).
- **§3.4, as first written: `live_legacy_record` is read-only, one `stat` per start.** True only
  while `daemons/` is missing. Once it exists, `verify_private_dir` → `current_uid` creates and
  unlinks `.uid-probe.<pid>` under the state root.
- **§3.4's table covered every case.** It listed an old daemon running when a new build starts, and
  not the reverse. An **older** build started after a new daemon looks only at the legacy key, where
  a new-build daemon never registers, so it finds nothing and starts a second daemon on the same file.
  Bounded, not corrupting: SQLite serializes the writes, and `PRIMARY KEY (session, seq)` refuses a
  second writer's append to a shared session.

**Opus review of Batches A+B (2026-10-02): no blocker.** Checked and clean:
- All ten golden vectors match an independent Python FNV-1a. The hash is std-only, and the cut moves
  forward to a character boundary.
- One function names both `daemons/` and `projects/`.
- `gui` and bare `hephaestus` pass `--db <abs>` to the daemon they spawn.
- A relative `HEPH_STATE_DIR` or `HOME`, or a cwd that cannot be canonicalized, fails before any IO.
- The guard has no false positives.
- `projects/` and `<key>/` are `0700`, and the concurrent first-start race is tolerated.
- Global Constraints 4, 7, 8 and 9 hold. Every binary spawn in all four suites sets a temp
  `HEPH_STATE_DIR`.
- Evicted bodies stay readable: `read` is `Allow` in Ask, Plan and Auto, with no containment check
  and no sandbox read-deny, and the override reaches every ingredients path.

Findings, and what was done:
1. **MEDIUM. The guard covers one direction only** (the third claim above). Documented as a §3.4
   row by the fix batch. No mirror record at the legacy key (coordinator ruling): the window closes
   once the machine's binaries are rebuilt together, and a mirror would be a second transitional
   mechanism with its own removal trigger. Mitigation: reinstall the CLI and rebuild the .app
   together.
2. **LOW.** `rm -rf ~/.hephaestus` while a daemon runs, then an eviction, recreates `projects/` at
   `0755` (core's plain `create_dir_all`), and every later start refuses `TooPermissive`. The fix
   batch made the message name `chmod 700 <path>`. The real fix is follow-up F10.
3. **LOW, plausible.** Client/daemon identity depends on how the state dir is spelled (`/tmp/s` vs
   `/private/tmp/s`, or a symlinked `$HOME`). It only affects hand-started daemons, because `gui`
   passes `--db <abs>`. Follow-up F11.
4. **Docs.** `config.rs:3`, `gui.md:378` and `selectors.ts` are fixed in this closure.
   `live_legacy_record`'s doc comment was fixed by the fix batch. `docs/design/webfetch.md:377` still
   names `.hephaestus-evicted/`; that one is the webfetch pipeline's to fix.

**Review fix** (`3530747`: `registry.rs` +404/-43, `end_to_end.rs` +213/-31, `state-dir.md` +89/-6,
`gateway-crate.md` +20/-1).
- `discover` returns `Foreign` for a record naming another cwd **without probing**. For our cwd it
  probes once:
  - dead → `Stale`. The client loop's existing `Stale` arm removes it and retries, so `main.rs` is
    unchanged.
  - live on another db → `Foreign`, with the same message and §3.3 note.
  - live on the same db → `Live`.
- **Tests that fail before the change:** registry
  `discover_of_a_dead_record_for_this_cwd_on_another_db_reads_as_stale_and_is_removable`,
  `too_permissive_directory_display_names_the_path_and_the_exact_fix`,
  `the_chmod_hint_quotes_a_path_a_shell_would_split`,
  `a_loose_daemons_or_projects_dir_is_refused_with_the_chmod_fix_naming_its_path`; e2e
  `a_dead_default_daemons_record_does_not_block_an_explicit_legacy_db`,
  `a_dead_legacy_db_daemons_record_does_not_block_the_default`.
- **Pins** (pass before and after): `discover_of_a_record_naming_another_cwd_is_never_probed`
  (proved with a backlog-watched endpoint) and
  `live_legacy_record_with_a_daemons_dir_leaves_nothing_behind`.
- **Changed**, because their dead-port fixture now reads `Stale`:
  `discover_with_mismatched_db_reads_as_foreign` is renamed
  `discover_with_mismatched_db_and_a_live_daemon_reads_as_foreign` and plants a fake live daemon; e2e
  `bare_hephaestus_refuses_a_foreign_record_different_db` now starts a real
  `serve --listen --db <other>`.
- **The `TooPermissive` message** names the path and a shell-quoted `chmod 700 <path>`. It says
  "accessible", because the check is `mode & 0o077`.
- **The false "read-only / one stat" claims are corrected** in three registry docs, in spec §3.4, and
  in gateway-crate.md (§6.5 pointer and §8.3 row), and, in this closure, in this plan's T1 text.
- **Residual**, recorded in spec §3.3: a live daemon wedged past `PROBE_TIMEOUT` (2 s) now reads
  `Stale` on this path too, as it already did on the same-database path.

**Amended during execution.**
- **Batch A.** The per-session eviction subfolder was **not** done. `AgentIngredients::build` has no
  session id, so `evicted/` stays per project, as this plan said (follow-up F1).
- **Batch B, T3.**
  - `server_for` now takes 8 parameters, under `#[allow(clippy::too_many_arguments)]`. There is
    precedent in `core` and `server`.
  - Two private helpers: `resolve_db_with_notice` and `legacy_daemon_refusal`.
  - In `run_gui` and `run_attach` the notice prints after `--permission-mode` validation, so a
    refused invocation prints none.
  - The stale `provider-wiring.md` mentions at :363 and :407 are annotated.
- **Batch B, T4.** Added helpers `run_bounded` (60 s deadline), `start_daemon_by_hand` and
  `StateDirDaemonsGuard`. Removed `bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd`;
  `formerly_colliding_folders_each_get_their_own_daemon` replaces it.
- **Closure.**
  - The Electron run of step 2 went through Playwright `_electron`, not `npm --prefix electron start`.
  - README's section carries two additions to spec §12.8's text: the `<key>.log` beside the record,
    and one sentence on what stays in the project (`hephaestus.toml`, `.mcp.json`, `.hephaestus/`).
    Without the second, "keeps its own state out of your project folder" would mislead anyone who
    finds `.hephaestus/MEMORY.md` in their repo.
  - Both `Status:` lines moved from SPEC/PLANNED to LANDED.
  - The hands-on runs above did not include bare `hephaestus` (the TUI), `repl` or stdio `serve`.
    The end-to-end suite covers their paths.

**Owed, none of it claimed.** Each item has its trigger. F1-F5 are plan T6 step 4's five, with spec
§13's text; F6-F12 came out of the batches, the review and the hands-on.
- **F1. Cross-session eviction collision** (spec §7.3, §13.1). Two sessions of one daemon that evict
  at the same `(turn, step, slot)` write one file, and the later replaces the earlier body. Pre-existing,
  and unchanged in practice by this move. Repair: a session-scoped side-car path, which Batch A
  priced: a defaulted trait method `build_for_session(&SessionId, cwd, model)`, overridden only by
  `LiveIngredients`, plus its four call sites (`dispatch_submit_turn_inline`, `spawn_turn_thread`,
  and two `delegate.rs` run impls). *Trigger:* the first report of a body replaced across sessions,
  or the next change to the `AgentIngredients` trait, whichever comes first.
- **F2. An Electron channel for the notice** (§13.3, §16 Q4). The shell discards `gui`'s stderr on
  success, so an app user upgrading in a folder with history sees an empty list without
  explanation. *Trigger:* the maintainer answers §16 Q4: accept that, or ask for a shell-side banner
  (a protocol field would cost a `PROTOCOL_VERSION` bump).
- **F3. A `hephaestus projects` listing and cleanup verb** (§13.4). There is no retention sweep.
  claude-code deletes after 30 days, but Hephaestus's log is the single source of truth, so deleting
  history automatically would be a new policy. Deleting `projects/<key>/` deletes that folder's
  history. *Trigger:* the first time disk use under `projects/` matters, or the first
  `rm -rf projects/<key>` done by hand.
- **F4. Remove the transitional guard** (§3.4, §13.7): `live_legacy_record`, `legacy_key_for_cwd`,
  the call in `run_serve_ws`, `legacy_daemon_refusal`, the 12 `live_legacy_record_*` tests in
  `registry.rs`, `legacy_daemon_refusal_is_the_spec_text`, the end-to-end
  `a_live_legacy_registered_daemon_on_the_same_db_blocks_a_second_writer`, and the reverse row.
  *Trigger:* 1.0, or earlier when the maintainer rules no pre-change daemon can still be running (any
  reboot guarantees that).
- **F5. README's stale crate table** (§13.8): no `gateway`, `tui`, `vcs`, `mcp` or `hooks` rows, and
  `cli` is called a "REPL client". This change added only §12.8's section. *Trigger:* the next README
  edit or the next new crate, whichever comes first.
- **F6. `run_serve_ws` builds the legacy record path from a `"daemons"` literal**, because `registry`
  has no helper for it. *Trigger:* it goes with the guard (F4). Sooner only if `daemons/`'s name
  changes, which would add a pure helper beside `project_dir`.
- **F7. No end-to-end test** for spec §4's "a daemon that cannot prepare its folder never publishes a
  record". *Trigger:* the next change to `run_serve_ws`'s start order.
- **F8. `target/debug/deps` holds about 1.6M entries.** Environment, not code. *Trigger:* `cargo` or
  Spotlight slows down, or disk pressure; the remedy is `cargo clean` and one full rebuild.
- **F9. `hephaestus-sandbox::enforcement defaults_read_still_works_in_auto_on_macos` depends on the
  macOS appearance** (see Gates). Pre-existing, unrelated, already filed separately; mentioned, not
  fixed. *Trigger:* its own filing. It fails on any Light-mode host.
- **F10. Repair or create `projects/` through the private-dir helper**, so a recreated directory is
  never `0755` (review finding 2). *Trigger:* the first `TooPermissive` refusal reported after a
  state-dir deletion, or the next change to `core`'s eviction write.
- **F11. Canonicalize the state root** (review finding 3). *Trigger:* the first `Foreign` between a
  hand-started daemon and a client that spell the state dir differently, or the next change to
  `resolve_state_dir_from`.
- **F12. `evicted/` is `0755` with `0644` files under a `0700` parent** (hands-on 5): `core`'s plain
  `create_dir_all` and write, under the default umask. *Trigger:* with F10, or the day
  `projects/<key>/` stops being the boundary (spec §4 lets the user symlink it to another volume).
- **Recorded gaps with no follow-up:** `--no-daemon`, `repl` and stdio `serve` never consult the
  registry, so one beside a daemon on the same `--db` is two writers (§13.2, gateway Q10's family,
  pre-existing, not widened); a moved or renamed folder orphans its history (§13.5, §2.4); `read` is
  unconfined, so the model can read `daemons/*.json` secrets, before and after this change (§13.6).
