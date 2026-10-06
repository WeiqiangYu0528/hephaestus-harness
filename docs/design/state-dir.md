# The state directory — Hephaestus's own files leave the project folder

Status: **LANDED 2026-10-02** (was: SPEC; the measured result is §0.1). Plan:
[docs/plans/state-dir-plan.md](../plans/state-dir-plan.md).
Branch `gui-design`, written against `db4bc5a`. Touches `cli`, `gateway`, `server` and
`electron/`; amends cli-crate.md, gateway-crate.md, gui.md, provider-wiring.md,
electron-shell.md, CLAUDE.md and README.md (exact text in §12).

**Why a standalone spec rather than dated sections in cli-crate.md and gateway-crate.md.** The
change crosses four trees. Every earlier cross-cutting change in this repo (memory, hooks, auto
mode, concurrent turns) got its own spec, with short dated pointers in the crate specs it
touched. This one does the same. §12 gives each pointer's exact text.

---

## 0. The ruling, and the answer in one paragraph

**User ruling, 2026-10-01 (binding):**

- The default database moves from `./hephaestus.db` (in the project folder, with `-wal` and
  `-shm` beside it) to **`~/.hephaestus/projects/<folder-key>/hephaestus.db`**, under
  `$HEPH_STATE_DIR` when that is set.
- `--db` keeps working as an explicit override.
- It stays **one daemon per project folder**, with a single SQLite writer per database.
- Old `./hephaestus.db` files are **left untouched**. Pre-1.0, there are no migrations.

**The answer.** Every process that opens the store now resolves the default database to
`$HEPH_STATE_DIR/projects/<key>/hephaestus.db`. The folder key `<key>` is today's registry name,
which is the canonical cwd with every `/` turned into `-`. A 64-bit FNV-1a hash of that path is
appended (§2). The registry adopts the same key in the same change, so `daemons/<key>.json` and
`projects/<key>/` name one folder identically. This closes gateway-crate.md §16 Q11 (§3).
`projects/` is guarded exactly like `daemons/`: created `0700`, and verified, not repaired (§4).
The eviction side-car directory moves too, from `./.hephaestus-evicted/` to
`projects/<key>/evicted/` (§7). When an old `./hephaestus.db` exists and no `--db` was given,
the process prints one line on stderr naming the new location and the `--db` that keeps the old
file in use (§6). Version cost: `SCHEMA_VERSION` **+0**, `PROTOCOL_VERSION` **+0**,
`DB_SCHEMA_VERSION` **+0**. `DaemonRecord` gains no field; only its file name changes (§10).

### 0.1 Result — measured at closure (plan T6, 2026-10-02)

**The ruling shipped as written, and every delta §10 predicted held.** Measured with
`git diff --numstat db4bc5a..HEAD` at `3530747`. **Every line count here leaves out
`docs/design/webfetch.md` and `docs/plans/webfetch-plan.md`**: another pipeline's docs commits,
`362368d` and `5cfac3f`, carry them and touch nothing else. T6's own edits are in no range figure.
The execution record (commits, gates, deviations) is the plan's "Result — closure"; this section
keeps what bears on the design.

| §10 row | Measured |
|---|---|
| `SCHEMA_VERSION`, `PROTOCOL_VERSION`, `DB_SCHEMA_VERSION` **+0** | 10 → 10, 23 → 23, 2 → 2 |
| `DaemonRecord` **+0** fields; the file name changes | 9 fields before and after; one doc comment reworded; JSON unchanged |
| `Cargo.lock`, `scripts/check_boundaries.py`, dependencies **+0** | the first two byte-identical (`git diff --quiet`, exit 0); no `Cargo.toml`, `package.json` or lockfile among the 20 changed files |
| `events` and `protocol` surfaces **+0** | `crates/events` and `crates/protocol`: 0 files changed |
| **Zero lines:** `core`, `providers`, `tools`, `sandbox`, `vcs`, `mcp`, `hooks`, `tui`, `web/`, `gateway/examples`, `gateway/tests` | **0** each. `crates/core` was the prediction marked most at risk. It held because the override lives in `server` and is applied after `build_agent_parts` returns (§7.2) |
| **Non-zero:** `gateway/src/{registry,config}.rs` | exactly those two: +1190/-109 and +13/-0 |
| `server/src/dispatch.rs` only | exactly that file: +178/-1 |
| `cli/src/{main,lib,state}.rs`, `cli/tests/end_to_end.rs` | exactly those four: +369/-116, +6/-0, +384/-0 (new), +1160/-114 |
| `electron/src/gui.js` (the message only); four `electron/tests` files | +8/-6 (the message, `dbPath` deleted, the guard's doc re-reasoned; no logic); +67/-14, +59/-17, +15/-3, +13/-3 |
| New public API | exactly the row. The one new enum, `DbChoice`, is in the `state` module. No existing public enum in the six changed source files gained or lost a variant |

**Declared exceptions, made by the closure itself.** Three comment-only edits that the lists above do
not name. **`web/` +11/-8 comment lines, 0 code** (`ui/bench/selectors.ts`): an exception to the
plan's Global Constraint 4, because that comment recorded the in-worktree database as a scoping gap
that this change closes for the default database. `crates/gateway/src/lib.rs` +4/-2 and
`crates/cli/src/config.rs` +1/-1 are doc comments that named the old default and the old `Foreign`
rule.

**No §10 prediction came out wrong. Three claims elsewhere in this document did,** each found by use
or by review, not by counting, and each corrected in place:

1. **§3.3, as first written: a record for this folder on another database reads `Foreign`.**
   Mechanism: `Foreign` means "never overwrite" (gateway-crate.md §6.5), and `discover` compared `db`
   before it probed. So a *dead* daemon's record blocked every start on the other database, and the
   refusal told the user to stop a pid that no longer existed. Found hands-on (item 10 below).
   Fixed in `3530747`; §3.3's amendment states the rule now.
2. **§3.4, as first written: `live_legacy_record` is read-only and costs one `stat`.** Mechanism:
   true only while `daemons/` is missing. Once it exists, `verify_private_dir` → `current_uid`
   creates and unlinks `.uid-probe.<pid>` under the state root. Corrected in §3.4's bullets and in
   gateway-crate.md.
3. **§3.4's table covered every case.** It listed an old daemon running when a new build starts, and
   not the reverse. Mechanism: the guard runs in the new build, so it cannot see an **older** build
   start later. That build reads only the legacy key, where a new-build daemon never registers, so it
   finds nothing and starts a second daemon on the same file. Bounded, not corrupting: SQLite
   serializes the writes, and `PRIMARY KEY (session, seq)` refuses a second writer's append to a
   shared session. Added as the table's fourth row; no mirror record, by the coordinator's ruling.

**Hands-on, in the product** (plan T6 step 2). Run by the coordinator on 2026-10-02: the debug binary
from the `76d58a7` tree, a scratch git project holding a copy of a real `./hephaestus.db` (1 session),
a temp `HEPH_STATE_DIR`, and a real provider (Ollama `qwen3.8:27b-mlx`, Ask mode).

| # | Run | Measured |
|---|---|---|
| 1 | `gui --no-open`, no `--db` | Exit 0. Stdout is exactly 1 line, the URL. Stderr is exactly §6's notice. The key for `/private/tmp/…/smoke-statedir/proj` is 113 bytes (a 96-byte slug, the maximum); the cut lands mid-word, between "Download" and "s", as §2.1 specifies. An independent Python FNV-1a gives the same key |
| 2 | the browser pane | The client connected to the new, empty database. The planted session was absent; only the client's auto-created "New session" was listed |
| 3 | a real turn | `bash seq 1 100000`, approved once: 588,895 bytes, evicted to `<state>/projects/<key>/evicted/0-0-0.txt`. A follow-up `read` of that file ran with **no approval prompt** and returned "1, 2, 3" (§7.1 holds in the product) |
| 4 | the project folder afterwards | `git status --porcelain --ignored` shows only the 3 planted files. No `.hephaestus-evicted/`. The planted db, `-wal` and `-shm` are identical in shasum, size and mtime |
| 5 | the state tree | `projects/`, `projects/<key>/` and `daemons/` are all `0700`; `<key>/` holds `hephaestus.db`, `-wal`, `-shm` and `evicted/`. **`evicted/` itself is `0755` with `0644` files** (core's eviction write, default umask); its `0700` parent protects it (F12) |
| 6 | the Electron dev shell, driven through Playwright `_electron`, same state dir | It attached to the default daemon; the sidebar listed exactly the new session; the screenshot was read |
| 7 | idle shutdown | After 300 s the registry record was removed cleanly; only the `.log` remained |
| 8 | `gui --no-open --db ./hephaestus.db` | Exit 0, one URL line, **empty stderr** (no notice for an explicit `--db`). The browser listed the planted session ("Hi", project "temp") |
| 9 | `gui --no-open`, no `--db`, while that daemon was up | Exit 1: a refusal carrying §3.3's note, which names `--db <proj>/hephaestus.db` and the pid. The legacy notice printed first |
| 10 | a default daemon stopped with SIGTERM, then `gui --no-open --db ./hephaestus.db` | Exit 1, "…or stop pid 26321 first…", about a pid that was already dead. A signal does not clean up the record, and `discover` read the mismatched db as `Foreign` before probing: claim 1 above |

**Review and gates.**
- **Opus review of Batches A+B (2026-10-02): no blocker.** It found the golden vectors, the single
  key function, the `--db <abs>` forwarding, the fail-before-IO checks, the guard's lack of false
  positives and Global Constraints 4, 7, 8 and 9 clean (the plan's Result lists each). Its findings:
  the one-direction guard (claim 3 above, MEDIUM); a recreated `projects/` at `0755` (F10, LOW);
  client/daemon identity that depends on how the state dir is spelled (F11, LOW, plausible); and
  some stale doc spots, fixed by the fix batch and by this closure, except one in
  `docs/design/webfetch.md`, which is the webfetch pipeline's to fix.
- **Gate B** (the `76d58a7` tree): `cargo nextest run --workspace` ran 3184 tests, 3183 passed, 1
  failed, 4 skipped; fmt, clippy `-D warnings`, `check_boundaries.py` and `cargo build -p
  hephaestus-cli` green; Electron e2e 1 of 1; web e2e 80 passed, 1 skipped. The one failure is a
  pre-existing macOS-appearance test (F9).
- **Fix-batch gate**, scoped to `gateway` and `cli`: 694 of 694, the example's 6, clippy,
  boundaries and 101 Electron unit tests, all green.
- Tests: +59 added and -6 removed by name (net +53). §11.1 item 8 and §11.4 list the fix batch's.

**Follow-ups, each with its trigger.** F1-F5 are plan T6 step 4's five, with §13's text; F6-F12 came
out of the batches, the review and the hands-on. The plan's "Result — closure" carries the same list
with the detail.

| # | Follow-up | Trigger |
|---|---|---|
| F1 | **Cross-session eviction collision** (§7.3, §13.1). Pre-existing. Batch A found why it is not a one-liner: `AgentIngredients::build` has no session id. Repair: a defaulted `build_for_session(&SessionId, cwd, model)`, overridden only by `LiveIngredients`, plus four call sites (`dispatch_submit_turn_inline`, `spawn_turn_thread`, two `delegate.rs` run impls) | the first report of a body replaced across sessions, or the next change to the `AgentIngredients` trait |
| F2 | **An Electron channel for the notice** (§13.3, §16 Q4): app users see an empty list without explanation | the maintainer answers §16 Q4 (a protocol field would cost a `PROTOCOL_VERSION` bump) |
| F3 | **A `hephaestus projects` listing and cleanup verb** (§13.4): no retention sweep, and automatic deletion would be a new policy | the first time disk use under `projects/` matters, or the first hand-run `rm -rf projects/<key>` |
| F4 | **Remove the transitional guard** (§3.4, §13.7), its tests and the reverse row | 1.0, or earlier when the maintainer rules no pre-change daemon can still be running |
| F5 | **README's stale crate table** (§13.8) | the next README edit or the next new crate |
| F6 | `run_serve_ws` builds the legacy record path from a `"daemons"` literal, because `registry` has no helper for it | it goes with the guard (F4) |
| F7 | No end-to-end test for §4's "a daemon that cannot prepare its folder never publishes a record" | the next change to `run_serve_ws`'s start order |
| F8 | `target/debug/deps` holds about 1.6M entries (environment, not code) | `cargo` or Spotlight slows down, or disk pressure |
| F9 | `hephaestus-sandbox::enforcement defaults_read_still_works_in_auto_on_macos` reads `AppleInterfaceStyle`, which exists only in Dark mode. Pre-existing, unrelated, already filed separately; not fixed here | its own filing; it fails on any Light-mode host |
| F10 | Repair or create `projects/` through the private-dir helper, so a recreated directory is never `0755` (review finding 2) | the first `TooPermissive` refusal after a state-dir deletion, or the next change to `core`'s eviction write |
| F11 | Canonicalize the state root (review finding 3) | the first `Foreign` between a hand-started daemon and a client that spell the state dir differently, or the next change to `resolve_state_dir_from` |
| F12 | `evicted/` is `0755` with `0644` files under a `0700` parent (hands-on 5) | with F10, or the day `projects/<key>/` stops being the boundary (§4 lets the user symlink it to another volume) |

§13.2, §13.5 and §13.6 stay recorded gaps with no follow-up. `docs/design/webfetch.md:377` still names
`.hephaestus-evicted/`; that one is the webfetch pipeline's to fix.

**F1 closed 2026-10-06 (FX-c).** Each session saves its oversized tool outputs in its own folder: the
session id is one more path segment under the project's eviction folder,
`projects/<key>/evicted/<session id>/<t>-<s>-<slot>.txt`. A fork made the collision certain: it shares the
source's project and numbers its turns on from the cut, so its turn N replaced the file the source's turn
N had saved. The repair is not the one F1 proposed. `AgentIngredients::build` is unchanged, and
`session_eviction_dir` (`crates/server/src/dispatch.rs`) narrows `cfg.eviction_dir` in the four places that
go on to `Agent::new`: the inline and the threaded turn (top-level, forked and detached-child sessions) and
`TurnDelegate::run` and `ChannelTurnDelegate::run` in `delegate.rs` (blocking children). Store-minted ids
pass through unchanged, any other byte becomes `%XX` and an empty id `%`, so an id read back from a
database is always one relative path component. Nothing was moved or deleted: old side-cars stay where they
are and old transcripts' paths still resolve. The two `delegate.rs` call sites have no test of their own.

**§12.8 as applied.** README's "Where state lives" adds two things to §12.8's text, both from §1:
the `<key>.log` beside the registry record, and one sentence naming what stays in the project
(`hephaestus.toml`, `.mcp.json`, `.hephaestus/`). Without the second, "keeps its own state out of your
project folder" would mislead anyone who finds `.hephaestus/MEMORY.md` in their repo.

---

## 1. What moves, what stays

| Path | Before | After | Why |
|---|---|---|---|
| `./hephaestus.db`, `-wal`, `-shm` | the default database | `$HEPH_STATE_DIR/projects/<key>/hephaestus.db` (+ `-wal`/`-shm`, made there by SQLite) | the ruling |
| `./.hephaestus-evicted/<t>-<s>-<slot>.txt` | eviction side-cars, in the **session's** cwd | `$HEPH_STATE_DIR/projects/<key>/evicted/<t>-<s>-<slot>.txt` | §7 |
| `$HEPH_STATE_DIR/daemons/<key>.json`, `<key>.log` | lossy key (`/` → `-`) | the §2 key | §3 |
| `.hephaestus-tmp-<pid>-<n>` | beside the file `write_file_atomic` replaces | **unchanged** | an atomic `rename(2)` only works within one filesystem, so the temp file must sit beside its target (`crates/tools/src/ops/local.rs:63`, `:142-149`) |
| `./.hephaestus/MEMORY.md`, `./.hephaestus/skills/` | project folder | **unchanged** | curated or user-authored project content (memory.md, skills.md) — out of scope by the brief |
| `./hephaestus.toml`, `./.mcp.json`, `AGENTS.md`/`CLAUDE.md` | project folder | **unchanged** | user-authored config — where every surveyed harness keeps it |
| `.git/refs/hephaestus/turns/…` and their objects | the repo's own `.git` | **unchanged** | they are that repository's git objects (diffs.md §2.5), not working-tree files |
| `$HEPH_STATE_DIR/{mcp.json, hooks.json, mcp-approvals.json}` | state dir | **unchanged** | already there |
| an existing `./hephaestus.db` (+`-wal`/`-shm`) and `./.hephaestus-evicted/` | — | **never opened, moved or deleted** unless `--db` names the database | the ruling: no migration. Old sessions' eviction notices name absolute paths, so they keep resolving (§7.4) |

*Two additions, 2026-10-06. The `evicted/` row now has the session id before the file name,
`evicted/<session id>/<t>-<s>-<slot>.txt` (§7.3, FX-c). And a rewind's safety snapshots are refs beside the
turn refs, under `.git/refs/hephaestus/restores/` ([rewind.md](rewind.md) §5): the repository's own
objects, like the turn refs.*

**The rule this table enforces:** the project folder holds only files a human wrote or curates,
plus whatever the agent's tools are asked to edit. Hephaestus's own bookkeeping lives under one
home root. That is what every surveyed harness does:

- **claude-code:** `~/.claude/projects/<cwd with non-alphanumerics → ->/<uuid>.jsonl`, override
  `CLAUDE_CONFIG_DIR`, 30-day cleanup. Its munging rule once changed and orphaned sessions:
  `claude-code/CHANGELOG.md:2478`, "Fixed `--resume` / `--continue` not finding sessions when the
  project path contains underscores".
- **codex:** `$CODEX_HOME/sessions/YYYY/MM/DD/rollout-*.jsonl` plus one derived
  `$CODEX_HOME/state_5.sqlite` in WAL mode (`codex-rs/state/src/sqlite.rs:33`, `:282`, verified).
  There are no per-project folders; sessions carry a `cwd` column.
- **opencode:** one global `$XDG_DATA_HOME/opencode/opencode.db`; the project id is a git-remote
  hash, `.git/opencode`, the root commit, or "global".
- **pi:** `~/.pi/agent/sessions/--<cwd>--/…jsonl`, with `/ \ :` → `-`
  (`pi/packages/coding-agent/src/core/session-manager.ts:479`, verified — lossy).
- **deepseek-harness:** `$DSH_HOME/sessions/--<cwd>--/<id>/…`. **Correction to the brief:** this
  key is *not* collision-safe. Its own doc says *"Separator replacement and truncation are
  intentionally lossy"* (`packages/session/session-persistence-jsonl/src/format.ts:140-170`). `-`
  is kept, `/` becomes `-`, separator runs collapse, and the result is cut at 251 characters. Only
  the `~XXXX` escape for unsafe code units is injective.
- **hermes, deepagents, t3code, openclaw:** one global database under their home.

### 1.1 Why the in-project location costs more than tidiness

These follow from the code; none is measured.

- **The model's own searches find Hephaestus's files.** `grep` and `glob` walk the project and
  skip only `.git` (`crates/tools/src/walk.rs:15`; tools-crate.md §5.2 has no `.gitignore`
  awareness in v1). So every evicted tool output in `.hephaestus-evicted/` is a text file that
  later `grep` calls match.
- **Turn diffs and git history carry the database.** A turn snapshot stages untracked files with
  `git add -A` (diffs.md:324) into the repository's own object store. Unless the user's
  `.gitignore` covers `*.db*`, `hephaestus.db`, `-wal` and `-shm` change on every turn. They then
  show up in every `turn/diff` and are written as new blobs into `.git/objects` on each capture.
  The evicted `.txt` files arrive as new files. This repo's own `.gitignore` lists `*.db`,
  `*.db-wal` and `*.db-shm`, which is why the maintainer would not have seen it here.
- **`git status` is noisy** in every project Hephaestus has touched, for the same reason.

---

## 2. The folder key

### 2.1 The rule

```
key_for_cwd(cwd) = slug(cwd) + "-" + hex16(fnv1a_64(cwd as UTF-8 bytes))

slug(cwd)  = cwd with every '/' replaced by '-'          (today's registry rule, unchanged)
             then, if longer than KEY_SLUG_MAX_BYTES (96), its last ≤ 96 bytes,
             with the cut moved forward to the next UTF-8 character boundary
hex16(h)   = h as 16 lowercase hex digits, zero-padded
fnv1a_64   = FNV-1a, 64-bit: offset basis 0xcbf29ce484222325, prime 0x100000001b3
```

- **Input.** `cwd` is the canonical cwd string the registry already uses for identity: the output
  of `canonical_cwd()` (`crates/cli/src/main.rs:498`), passed through `to_string_lossy()`, as at
  `:1932` and `:2325`. The key is computed from exactly the string `DaemonRecord.cwd` stores.
- **Owner.** `hephaestus_gateway::registry::key_for_cwd` keeps its name and signature,
  `pub fn key_for_cwd(cwd: &str) -> String`. Only its body changes. That one function names both
  trees (§3).
- **Constant.** `KEY_SLUG_MAX_BYTES` is a `pub const` in `crates/gateway/src/config.rs`, with the
  `PROVENANCE:` comment gateway-crate-plan.md Global Constraint 8 requires:

  > PROVENANCE: filesystem name limits, not a peer default. The longest name derived from a key
  > is the registry's `<key>.json.tmp.<pid>` (gateway-crate.md §6.3). That is the slug + `-` + 16
  > hex digits + `.json.tmp.` + a pid of up to 7 digits (Linux `PID_MAX_LIMIT` is 4194304), or
  > slug + 34 bytes. The smallest name limit a supported home directory realistically sits on is
  > eCryptfs's 143 bytes (ext4 and APFS allow 255), so the slug may be at most 109 bytes. 96
  > leaves 13 bytes of slack for a future derived suffix. deepseek-harness cuts its project key at
  > 251 characters (`format.ts:168`), which fits only the 255-byte filesystems.

- **Hash constants.** The two FNV constants are private to `registry.rs`. Their provenance is
  FNV-1a's published 64-bit parameters, pinned by the three standard test vectors in §2.3.

### 2.2 Why each part

- **Collision-safe.** Two distinct canonical paths get the same key only if their 64-bit FNV-1a
  hashes are equal. The slug alone is lossy by design (`/x/a-b` and `/x/a/b` share `-x-a-b`); the
  hash is what separates them. FNV-1a is not cryptographic, and need not be: the threat is
  accidental collision between a user's own folders, and a local attacker who can pick directory
  names on this machine has easier attacks. 64 bits, not 32: when slugs are cut, many deep
  checkouts can share one 96-byte tail. A thousand of them collide with probability about
  1.2 × 10⁻⁴ at 32 bits and 2.7 × 10⁻¹⁴ at 64.
- **Readable.** Below 96 bytes the slug *is* today's registry file name, so
  `ls ~/.hephaestus/projects/` reads like `ls ~/.hephaestus/daemons/` always has. Above the cap,
  the **tail** survives, keeping the folder's own name and its nearest parents. The head
  (`-Users-alice-…`) is the part every key shares.
- **Bounded.** A key is at most 96 + 17 = 113 bytes, and the longest derived name is 130 bytes,
  under eCryptfs's 143. Today's unbounded key has a latent `ENAMETOOLONG`: a canonical cwd longer
  than about 238 bytes cannot publish a registry record at all.
- **Stable across builds.** FNV-1a is a fixed, published function. `std`'s `DefaultHasher` is
  **not usable**: its algorithm is unspecified and may change between Rust releases, which would
  silently re-key every folder on a toolchain bump.
- **std-only.** About ten lines of arithmetic; no hash crate, and no `check_boundaries.py` edit.
  This answers the first of gateway-crate.md §6.1's two original objections to hashing (*"A hash
  needs a hash crate"*). The readable slug answers the second (*"makes the directory unreadable"*).
- **Always hashed.** Short paths are hashed too. A key that grew a hash only when long would be
  two formats, and the ambiguity `-`/`/` is a short-path problem.

### 2.3 Golden vectors (a persisted format — pinned, never "updated to match")

Each value below was computed independently, with a Python FNV-1a implementation that reproduces
the published test vectors. `registry.rs`'s tests assert them **literally**.

| Input | Expected |
|---|---|
| `fnv1a_64(b"")` | `cbf29ce484222325` |
| `fnv1a_64(b"a")` | `af63dc4c8601ec8c` |
| `fnv1a_64(b"foobar")` | `85944171f73967e8` |
| `key_for_cwd("/Users/alice/src/hephaestus")` | `-Users-alice-src-hephaestus-c40097763442795b` |
| `key_for_cwd("/x/a-b")` | `-x-a-b-653e4800a015f39d` |
| `key_for_cwd("/x/a/b")` | `-x-a-b-65373800a00fb9bf` |
| `key_for_cwd("/")` | `--af63a24c860189fe` |
| `key_for_cwd(L)`, `L = format!("/home/alice/{}/app", (0..15).map(\|i\| format!("segment{i:02}")).collect::<Vec<_>>().join("/"))` (165 bytes) | `05-segment06-segment07-segment08-segment09-segment10-segment11-segment12-segment13-segment14-app-9c4a997430985a3e` (a 96-byte slug: the last 96 bytes of the flattened path) |
| `key_for_cwd(C)`, `C = format!("/Users/alice/{}/x", "项目".repeat(20))` (135 bytes) | `"目" + "项目".repeat(15) + "-x-2fb7647520d5f8c9"`. The 96-byte cut lands inside a 3-byte character and moves forward one byte, so the slug is 95 bytes |
| `key_for_cwd(&format!("/{}", "a".repeat(4095)))` | 113 bytes long; `113 + ".json.tmp.".len() + 7 == 130 <= 143` |

**A failing golden test means the implementation is wrong, never the table.** Changing the
function re-keys every folder on every machine, and orphans each one's database and registry
record. That is the claude-code underscore incident (`CHANGELOG.md:2478`) arriving by test edit.
Pre-1.0 permits a deliberate re-key ruled by the maintainer, never an accidental one.

### 2.4 Inherited properties, named rather than discovered later

- **A moved or renamed project folder gets a new key.** Its history stays under the old key. To
  recover, run with `--db <old key>/hephaestus.db`, or rename the state folder while no daemon
  runs for it. claude-code behaves the same. A key that survived moves would need a marker file
  inside the project, which is the in-project state this change removes.
- **Symlinked paths share one key,** because `canonicalize` resolves them. Bind mounts and other
  aliases that `canonicalize` does not merge get distinct keys, exactly as the registry does today.
- **A non-UTF-8 cwd** is keyed by its lossy string, inheriting the registry's existing
  `to_string_lossy` identity (`main.rs:1932`). Two folders differing only in invalid bytes
  already share a registry identity today. This change does not widen that.

---

## 3. The registry adopts the same key, in the same change

> **Ruling: yes.** `registry::key_for_cwd` gets the §2 body. Every `daemons/<key>.json`,
> `daemons/<key>.log` and `projects/<key>/` for one folder now share one name. **No registry
> format bump:** `DaemonRecord`'s fields and its JSON are byte-for-byte unchanged, and no version
> field exists for file names. Only the name moves.

### 3.1 Why now

- **One function, one golden table.** `projects/` and `daemons/` line up by construction, so a
  future `hephaestus projects` or cleanup verb can join them without reimplementing the key. A
  second key function for one of the two trees would be the duplicate that drifts.
- **It resolves gateway-crate.md §16 Q11** (open since 2026-08-25, held by the maintainer). The
  lossy key denies `hephaestus gui` *permanently* to the second of two colliding folders
  (`my-app/x` vs `my-app-x`). Q11 itself names *"hashing"* as a remedy. With this change, both
  folders get their own daemon.
- **It also fixes the latent `ENAMETOOLONG`** for long cwds (§2.2).
- **The upgrade already forces a daemon restart.** The default `--db` changes, so every
  pre-upgrade daemon's `record.db` stops matching a default-resolving client. Bundling the key
  change into the same moment costs no second disruption.

**This re-decides gateway-crate.md §6.1's ruling** *"Named by the path, not a hash"*. It is
superseded with a dated amendment, not edited silently (§12.3). §6.1's other half stands
unchanged: *"the record stores the canonical path and §6.4 compares it."* `DaemonRecord.cwd`
and `.db` are still the identity. `Discovery::Foreign` remains the defense against a hand-planted
or hash-colliding file.

### 3.2 What retires with Q11

- **The A38 diagnostic** in `discover_or_start` (`main.rs:1787-1804`) retires. It said *"these
  two paths flatten to the same registry key"*, and its trigger is now a 64-bit hash collision.
  Its unit test (`discover_or_start_foreign_names_a_registry_key_collision_when_there_is_one`,
  `main.rs:3792`) asserts the old collision as a precondition, so it is deleted. Its end-to-end
  twin (`bare_hephaestus_refuses_a_foreign_record_colliding_key_different_cwd`,
  `end_to_end.rs:1847`) becomes the positive pin: the two formerly colliding folders each get
  their own daemon and URL (§11).
- **`registry.rs`'s own collision test** (`discover_with_a_flattened_path_collision_reads_as_
  foreign_not_the_callers_own`, `:1745`) is rewritten. It now plants a record naming another cwd
  directly at *our* key, which still pins the identity check without needing a natural collision.
- **`key_for_cwd_replaces_every_slash_with_a_dash`** (`:1182`) becomes the §2.3 golden-vector test.

### 3.3 The A38 slot gets a more useful note: same folder, different database

After this change, one shape of `Foreign` gets *more* common. A user who follows §6's notice
alternates between `--db ./hephaestus.db` and the default in one folder, and gets refused with
*"…registered for this project directory, but for a different project…"*. That is wrong for this
case: it is the same project on a different database.

When `record.cwd == cwd`, the `{note}` slot A38 vacates carries this instead (exact text):

```
 (it is this folder's own daemon, on another database: run with --db {record.db} to attach to it, or stop pid {record.pid} first)
```

The surrounding sentence is unchanged. `electron/tests/gui.test.js`'s Test 5 and
`end_to_end.rs`'s foreign-db test match substrings of it, and both still pass.

> **Amended 2026-10-02 (the state-dir fix batch): a record for this same folder on another
> database is probed first. A dead one is stale and replaced; only a live one is refused with the
> note above.** As first written, `discover` classified any record whose `db` differed as
> `Foreign` *before* any liveness probe, and `Foreign` means *never overwrite* (gateway-crate.md
> §6.5). So a **dead** record for this folder on another database blocked every start until
> something else cleared it, and it failed both ways round: a dead default daemon blocked
> `--db ./hephaestus.db` (the very command §6's notice recommends), and a dead `--db` daemon
> blocked the default. After any crash, kill or reboot, the user was told to "stop" a pid that no
> longer existed.
>
> **Provenance: found hands-on by the coordinator, 2026-10-02**, in a scratch project with a
> planted `./hephaestus.db`:
>
> 1. `gui --no-open` started the default daemon (pid 26321) on
>    `<state>/projects/<key>/hephaestus.db`.
> 2. It was stopped with SIGTERM. A signal does not clean up the record, so `daemons/<key>.json`
>    stayed, naming the dead pid. (Idle shutdown does remove the record; that was measured
>    separately.)
> 3. `gui --no-open --db ./hephaestus.db` then exited 1 with the refusal above, ending *"…run with
>    --db <state>/projects/<key>/hephaestus.db to attach to it, or stop pid 26321 first) —
>    refusing to overwrite it; nothing was changed"*. Pid 26321 was already dead.
> 4. A default `gui` did recover (`attempt 0: stale registry entry; removing it and retrying`),
>    but only because that stale record's db was the default's own.
>
> **The rule now.** Once a record decodes, `discover` decides in this order:
>
> - **Its `cwd` is not ours** (a hand-planted file, or a 64-bit hash collision): `Foreign`, and
>   **never probed**. Unchanged. This is the defence against a planted or colliding file, and it
>   is why the probe's secret is never sent to a record that is not ours.
> - **Its `cwd` is ours:** the same auth-gated probe the same-database path uses, whatever the
>   record's `db`.
>   - Dead: `Stale { raw }`. The client loop's `remove_if_unchanged` + retry handles it with no
>     change: the dead record is removed, the next attempt reads `Absent`, and a daemon starts
>     on the database the user named.
>   - Live, same `db`: `Live`. Unchanged.
>   - Live, another `db`: `Foreign`, with the note above verbatim.
>
> So the note can now be printed only for a live daemon, which is when its advice ("run with
> --db … to attach to it, or stop pid {pid} first") is true.
>
> **A residual, named rather than hidden.** A live daemon too wedged to answer within
> `PROBE_TIMEOUT` (2 s) now reads as dead on this path, exactly as it already did on the
> same-database path (gateway-crate.md §6.4: liveness is connect-and-probe, never a pid check).
> Its record is then replaced. The outcome is milder here: a second daemon on a *different* file,
> where the same-database path would start a second writer on one.
>
> Pinned by `registry.rs`'s
> `discover_of_a_dead_record_for_this_cwd_on_another_db_reads_as_stale_and_is_removable`,
> `discover_with_mismatched_db_and_a_live_daemon_reads_as_foreign` and
> `discover_of_a_record_naming_another_cwd_is_never_probed`, and on the real binary by
> `a_dead_default_daemons_record_does_not_block_an_explicit_legacy_db` and
> `a_dead_legacy_db_daemons_record_does_not_block_the_default`. The end-to-end foreign-db test
> (`bare_hephaestus_refuses_a_foreign_record_different_db`) now plants a **live** daemon: its
> old fixture, a record naming a closed port, is exactly the record this amendment replaces.
> Electron's Test 5 starts a real daemon on `a.db` before it asks for `b.db`, so it already
> exercised the live case and is unchanged.

### 3.4 The upgrade window, and the one guard it needs

Daemons started by a build from before this change registered under the **old** name. This build
never looks there. Cases, with an old daemon still running for folder `P`:

| New-build invocation in `P` | Result | Single writer per database? |
|---|---|---|
| no `--db` (bare, `gui`, Electron) | new key is `Absent`, so it starts a daemon on the **new** default database | **yes.** Two daemons for one folder, on two different files, until the old one idles out (300 s after its last client) |
| `--db ./hephaestus.db`, the old daemon's own file, which is exactly what §6's notice suggests | without a guard: new key `Absent`, so it starts a **second writer on the same file** | **no** — the ruling's failure |
| `--no-daemon`, `repl`, `serve` (stdio) with that `--db` | opens the file directly, no registry consulted | **no.** Pre-existing and unchanged: these never consulted the registry, before or after (Q10's family) |
| **the reverse, added 2026-10-02:** an **older** build (bare, `gui`, `serve --listen`) started in `P` *after* a new-build daemon is already serving `./hephaestus.db` | the old build reads only its legacy key, where a new-build daemon never registers, so it finds `Absent` and starts a **second daemon on the same file**. The guard below cannot see it: it runs in the new build | **no, but bounded.** SQLite serializes the write transactions. `PRIMARY KEY (session, seq)` (`crates/server/src/schema.rs:82-94`) refuses a second writer's append to a shared session rather than corrupting it, and different sessions coexist |

> **Ruling: a transitional guard, daemon-side.** `run_serve_ws` calls
> `registry::live_legacy_record(&state_dir, &cwd, &db)` **before** `Listener::bind`. It returns
> `Some(record)` only when all of these hold:
>
> - `daemons/<legacy_key_for_cwd(cwd)>.json` exists and passes `discover`'s own file checks
>   (regular file, `0600`);
> - it decodes;
> - `record.cwd == cwd` and `record.db == db`;
> - the `/healthz` probe is live.
>
> Any other outcome returns `None`. On `Some`, the process prints this to stderr and exits
> `FAILURE` (never `EXIT_DAEMON_EXISTS`, which a client reads as a lost race,
> `lost_the_start_race`):
>
> ```
> hephaestus: refusing to start: a daemon from an older hephaestus build (pid {pid}) is still serving {db} for this folder, registered as {legacy_path}, where this build no longer looks — a second daemon would make two writers on one database; stop it (kill {pid}) and run this again
> ```
>
> A client that spawned this daemon (`gui`, bare `hephaestus`) reports it through
> `SpawnError::Died`'s log tail (`main.rs:1405-1413`), as for every other failed start (gateway-crate.md §8.5).
> Daemon-side placement covers both client spawns and a hand-run `serve --listen` with one call.

- **`live_legacy_record` leaves nothing behind, but it is not read-only.** *(Corrected
  2026-10-02. This bullet said "read-only" and "it never creates anything", and the removal
  bullet below said the cost was "one `stat` per daemon start". Neither was true once `daemons/`
  existed.)* A missing `daemons/` is `Ok(None)` and stays missing: one `stat`, nothing written. An
  existing `daemons/` must pass the same gateway-crate.md §6.7 verification `discover` applies,
  and that verification ends by learning this process's uid (`current_uid`), which creates and
  unlinks a `.uid-probe.<pid>` file directly under the state root. That is a write, and it is gone
  again before the call returns. Nothing else is created, moved or removed: no record, no
  directory. A missing legacy file is `Ok(None)`. On failure (a directory that fails the
  verification, or an I/O error writing the probe file) it returns `Err`, which `run_serve_ws`
  prints before exiting `FAILURE`; `Listener::bind` would have refused the same directory a moment
  later anyway.
- `legacy_key_for_cwd(cwd)` is the old body, `cwd.replace('/', "-")`, kept public **only** for
  the guard and its tests.
- **Removal trigger:** delete `live_legacy_record`, `legacy_key_for_cwd`, the call in
  `run_serve_ws` and their tests at 1.0, or earlier when the maintainer rules no pre-change daemon
  can still be running. Any reboot guarantees that. The cost until then, per daemon start: one
  `stat` while `daemons/` does not exist yet; otherwise that probe file's create-and-unlink, a
  `stat` of the one legacy name and, if it exists, a read and a decode of it, plus one `/healthz`
  probe only when that record names this very `cwd` and `db`. The reverse row above goes with the
  guard, on the same trigger.
- Old `daemons/<old-key>.{json,log}` files of dead daemons stay as litter. Nothing globs the
  directory, so they are inert.

**The reverse row is not guarded, by ruling (added 2026-10-02).** The guard runs in the new
build, so nothing a new build does can see an older build start beside its daemon. The cost is
bounded, as the row says: SQLite serializes the write transactions, `PRIMARY KEY (session, seq)`
(`crates/server/src/schema.rs:82-94`) refuses a second writer's append to a shared session rather
than corrupting it, and different sessions coexist.

- **Mitigation:** reinstall the CLI and rebuild the .app together. The .app's bundled binary
  wins over `$PATH` (`electron/src/gui.js`, `resolveBinary`: `$HEPHAESTUS_BIN`, then the bundled
  binary, then `$PATH`), so reinstalling the CLI alone does not replace the binary the app runs.
- **Coordinator ruling: no mirror record at the legacy key.** That is, a new-build daemon also
  registering under the old name so that an older build would find it `Live`. The window closes
  once the machine's binaries are rebuilt together, and a mirror would be a second transitional
  mechanism, with its own removal trigger, for a window that closes by itself.

---

## 4. Creation and permissions

> **Ruling: `projects/` gets `daemons/`'s gateway-crate.md §6.7 treatment, verbatim.** It is created at `0700`.
> An existing one is verified, **refused, not repaired**: not a symlink, a directory, owned by
> this uid, and no group or other bits. This uses the same code: `open_daemons_dir`
> (`registry.rs:538-639`) generalizes to a private `open_private_subdir(root, name)`, and a new
> `pub fn open_projects_dir(root: &Path) -> Result<PathBuf, RegistryError>` joins the existing
> `daemons/` caller. Its two-attempt bootstrap-race handling and `KeptDisappearing` come along
> unchanged. `RegistryError::Directory`'s `Display` is already generic (`"{path}: {reason}"`,
> `:400-402`).

- **Why `projects/` is the boundary.** The folders under it hold whole transcripts: tool outputs,
  files the agent read, pasted credentials. Suppose `$HEPH_STATE_DIR` is shared (tests point it
  at `/tmp/…`). Then a pre-planted `projects/<key>` symlink would send a user's history into
  someone else's directory and let them supply a crafted log. That is the same
  OpenSSH-`StrictModes` reasoning gateway-crate.md §6.7 applies to the secrets in `daemons/`.
- **`projects/<key>/`** is created inside the verified parent with
  `DirBuilder::new().mode(0o700).create(..)`. `AlreadyExists` is tolerated when the path is a
  directory. An existing `<key>` is used as it is, even a symlink the user made to put a large
  database on another volume. Only the owner can write into a verified-private `projects/`, so
  the parent is the boundary.
- **The root `$HEPH_STATE_DIR` keeps the existing two-tier shape:** loose root, tight
  subdirectories (`ensure_daemons_dir_exists`'s and `ensure_pins_dir_is_owner_only`'s own docs,
  `main.rs:1597-1697`). Unchanged.
- **`evicted/`** is created lazily by `core`'s existing `fs.create_dir_all(&cfg.eviction_dir)` at
  the first eviction (`crates/core/src/eviction.rs:179-181`), inside the `0700` folder. SQLite
  creates `-wal` and `-shm` there itself.

**When.** Every process that **builds a `Server`** calls the cli's
`state::ensure_project_dir(&state_dir, &cwd)` right after resolving the state directory and the
canonical cwd, and before anything opens the store. Those processes are `repl`,
`tui --no-daemon`, `serve` on stdio and `serve --listen`. It runs **whatever `--db` says**,
because the eviction side-cars live there (§7). For `serve --listen` it also runs **before
`Listener::bind`**, so a daemon that cannot prepare its folder never publishes a record. It never
runs in:

- **the attach clients** (`gui`, bare `hephaestus`). They only *compute* the default path (§5)
  and pass it as `--db <abs>` to the daemon they spawn, which prepares the folder itself;
- `--help`;
- **a refused invocation**: a bad `--listen` (`run_serve` parses it first, `main.rs:1088-1099`),
  a bad `--permission-mode` (validated in `main`/`run_serve` before any topology runs), or a bad
  `--idle-shutdown` (validated in `run_serve_ws` before the folder is ensured). *"A typo must
  never create a database"* (`run_serve`'s own doc) extends to *"…or a state folder"*.

**A small hardening, needed by this change.** `resolve_state_dir_from` (`main.rs:600-623`)
refuses a relative `$HEPH_STATE_DIR` (S5) but accepts a relative `$HOME`. Before this change that
made only the registry cwd-relative. Now it would put the database back **inside the project
folder** as `./.hephaestus/projects/…`, defeating the ruling. A relative `$HOME` is therefore
refused with S5's own reasoning, one variable over.

---

## 5. Resolving the database — one resolver, every call site

`DEFAULT_DB` (`main.rs:71`) is **deleted**. `db_path` (`:177-190`) becomes
`db_flag(args) -> Option<PathBuf>`, the same bare argv scan without a default. The default is
built in one place, the new cli library module `crates/cli/src/state.rs`. A library module, not
`main.rs`, so `tests/end_to_end.rs` can call it; that file links the library only:

```rust
pub const DB_FILE_NAME: &str = "hephaestus.db";
pub const EVICTED_DIR_NAME: &str = "evicted";

/// $state_dir/projects/<key>/hephaestus.db — pure, no IO.
pub fn default_db_path(state_dir: &Path, canonical_cwd: &str) -> PathBuf;
/// $state_dir/projects/<key>/evicted — pure, no IO.
pub fn eviction_dir(state_dir: &Path, canonical_cwd: &str) -> PathBuf;
/// Explicit(flag) when --db was given, Default(default_db_path(..)) otherwise.
pub fn resolve_db(flag: Option<PathBuf>, state_dir: &Path, canonical_cwd: &str) -> DbChoice;
pub enum DbChoice { Explicit(PathBuf), Default(PathBuf) }   // + fn path(&self) -> &Path
/// §6's line, or None. Pure: the caller passes whether <canonical_cwd>/hephaestus.db is a file.
pub fn legacy_db_notice(choice: &DbChoice, canonical_cwd: &Path, legacy_present: bool) -> Option<String>;
/// §4: open_projects_dir + create <key>/ at 0700. Returns projects/<key>/.
pub fn ensure_project_dir(state_dir: &Path, canonical_cwd: &str) -> Result<PathBuf, String>;
```

The directory names `projects/` and `<key>` belong to `gateway::registry`. It owns the state
directory's layout and permission rules, alongside `daemons/`, through
`pub fn project_dir(root: &Path, cwd: &str) -> PathBuf` (pure). `state.rs` owns only what goes
*inside* a project folder (`hephaestus.db`, `evicted/`). No path literal is written twice.

| Call site (today) | Who | New order |
|---|---|---|
| `main.rs:141` → `run_tui` (`--no-daemon`) | builds a `Server` | `canonical_cwd` → `resolve_state_dir` → `ensure_project_dir` → `resolve_db` → notice → `open_store` → … `server_for(…, eviction_dir)` |
| `main.rs:158` → `run_repl` | builds a `Server` | same (the banner still prints first) |
| `main.rs:1117` → `run_serve_stdio` | builds a `Server` | same. Its doc's *"byte-identical"* claim gets its **third** named exception, beside protocol-amendments-gui Task 9 and mcp-plan Task 12. It changes where the database lives, not the NDJSON framing or dispatch the claim is about |
| `main.rs:1226` → `run_serve_ws` | **the daemon** | `canonical_cwd` → `resolve_state_dir` → its existing argv validation (`--idle-shutdown`, `--permission-mode`, unchanged) → `ensure_project_dir` → `resolve_db` → notice → `db_abs = absolute_path(&cwd, …)` → **§3.4 guard** → `Listener::bind` → `open_store(&db_abs)` → … |
| `main.rs:1933` → `run_gui` | client | `canonical_cwd` → `resolve_state_dir` → `resolve_db` → notice → `db_abs = absolute_path(&cwd, …)` → `discover_or_start` (spawns with `--db <db_abs>`, unchanged) |
| `main.rs:2326` → `run_attach` | client | same as `run_gui` |

- **Today `run_repl`, `run_tui` and `run_serve_stdio` open the store first** and resolve the
  state directory after (`:2070`, `:2188`, `:1147`). So with `$HOME` unset, they *create*
  `./hephaestus.db` and then fail. The new order fails before creating anything.
- **The client and the daemon resolve identically, by construction and by forwarding.** Both
  call `resolve_db` with `canonical_cwd()` and `resolve_state_dir()`; a spawned child inherits the
  parent's cwd and environment. Both then apply the same `absolute_path` normalization (S1,
  `:505-529`). And the client never relies on the daemon re-deriving anything: gateway-crate.md §8.5's spawn argv
  already forwards `--db <abs>`. `discover` compares `record.db` with `!=` (`registry.rs:844`),
  so this identity is load-bearing. It is pinned end to end: a daemon started by hand **without**
  `--db` must be `Live` to a `gui` started **without** `--db` (§11.4).
- **An explicit `--db` is unchanged.** It is relative to the current directory, never creates a
  folder, and never prints the notice.
- **`absolute_path_of_the_default_db_has_no_redundant_current_dir_component`** (`main.rs:3009`)
  references the deleted `DEFAULT_DB`. It becomes `absolute_path_of_the_legacy_db_flag_has_no_
  redundant_current_dir_component`, over the literal `"./hephaestus.db"`. S1's protection moves
  to the exact `--db` value §6 tells users to type.
- **`print_help`** gains one line after `--config`'s:

  ```
  --db PATH      the event log (default $HEPH_STATE_DIR/projects/<folder key>/hephaestus.db; $HEPH_STATE_DIR defaults to ~/.hephaestus)
  ```

---

## 6. The legacy notice

**Condition.** All three hold:

- the database was **defaulted** (`DbChoice::Default`);
- `<canonical cwd>/hephaestus.db` **is a file**;
- that file is not the default path itself, which could only happen if the cwd *were* its own
  state folder.

**Text.** One line, on **stderr**, built by `state::legacy_db_notice`:

```
hephaestus: the default database moved — this folder's is now {new path}; the older ./hephaestus.db here is untouched and no longer opened by default (run with --db ./hephaestus.db to keep using it)
```

**Where.** Printed by whichever process resolved the default: bare `hephaestus`, `gui`,
`--no-daemon`, `repl`, `serve`, or `serve --listen` run by hand. A spawned daemon never prints
it, because its client hands it an explicit `--db`; so a user sees it once per invocation, never
twice. It is never written to stdout. Three stdout contracts are at stake:

- `serve` on stdio is NDJSON;
- `serve --listen` prints exactly one ready line (gateway-crate.md §6.5, Amendment A3);
- `gui` prints exactly one URL line, a machine interface the Electron shell reads (gateway-crate.md §8.2's
  2026-08-31 note).

**How often.** On every default-resolving start while the old file is there. No marker file is
written. Remembering "already told" would be new state the ruling did not ask for. Renaming or
removing the file, or passing any `--db`, silences it.

**What it never does.** It never opens, reads, copies, moves or deletes the old file or its
`-wal`/`-shm`. A test plants a non-SQLite byte string at `./hephaestus.db` and asserts the bytes
are unchanged afterwards (§11.4). Any accidental open would fail loudly on "file is not a
database".

**Named gaps.**

- **The Electron app does not show it.** The shell discards `gui`'s stderr on success and keeps
  only a tail for failures (`electron/src/gui.js:304-319`). An app user upgrading in a folder with
  history sees an empty session list. Surfacing it needs a shell-side channel or a protocol field;
  it is open question §16 Q4, not done here.
- **The TUI hides it until exit.** Like the existing `discovered:`, `mcp:` and `hooks:` startup
  lines, it prints just before the TUI takes the alternate screen, and is visible again on exit.
  Accepted: same convention, same place.

---

## 7. The eviction directory moves with the database

> **Ruling: `SessionConfig::eviction_dir` for every production session becomes
> `$HEPH_STATE_DIR/projects/<key>/evicted/`,** where `<key>` is the key of the process that built
> the `Server` — the daemon's folder. It replaces `<session cwd>/.hephaestus-evicted/`. It does so
> **whatever `--db` says**: the side-cars belong to the folder's state, and the log records each
> one by absolute path, so their location need not track the database's.

### 7.1 How the model reaches an evicted body — verified, and unaffected by the move

- **Write.** Eviction step 4 writes the full body to
  `eviction_dir/<turn>-<step>-<slot>.txt` (`crates/core/src/eviction.rs:164-197`, `:282-284`).
  The `Shadow` it then appends names that **absolute** path in both its `cause` and its preview.
  The preview reads *"[output too large: …, ~N tokens — full output saved to {path}]"*
  (`crates/tools/src/preview.rs:70-77`).
- **Read.** The model reads it back with `read`. **`read` is not confined to the project:**
  `AllowlistPolicy::decide` returns `Allow` for every tool that is not `bash`, `write`, `edit`
  or an MCP proxy (`crates/core/src/policy.rs:345-363`), and `tools::path::resolve` accepts
  absolute paths (`crates/tools/src/path.rs:17-25`). `ModePolicy` in `Plan` keeps `read`, and
  `NoAsk` passes `Allow` through. In Auto, a sandboxed `bash cat <path>` may read anywhere: the
  Seatbelt and bwrap envelopes restrict writes and network, not reads.
- **So nothing the policy would otherwise ask about is opened.** `read` never asked for any path,
  before or after. The move adds no new readable location the model could not already read. The
  model's existing reach over `$HEPH_STATE_DIR` — `daemons/*.json` secrets included — is
  unchanged; it is recorded as pre-existing in §13.
- **The one policy difference is a narrowing.** A `write` or `edit` to an evicted file used to
  be `Inside` the project, so `Allow`. Now it is `Outside`, so `Ask`
  (`crates/core/src/containment.rs`). Nothing legitimate writes there; `core` writes side-cars
  through `FsOperations`, not through the tool.

### 7.2 Mechanism — `core` changes by zero lines

`build_agent_parts` keeps its `cwd.join(".hephaestus-evicted")` default
(`crates/core/src/ingredients.rs:393`). The production ingredients override it:

- **`LiveIngredients`** (`crates/server/src/dispatch.rs:1082`) gains
  `eviction_dir: Option<PathBuf>` and `pub fn with_eviction_dir(self, dir: PathBuf) -> Self`. This
  is infallible, the same "constructor stays IO-free, a setter carries the injected value" shape
  as `with_home_dir`. When the field is `Some`, `build` (`:1162-1194`) sets
  `cfg.eviction_dir = dir.clone()` after `build_agent_parts` returns.
- **`RediscoveringNoProviders`** (`:346`) gains the same field and setter. `rediscover`
  (`:482-491`) carries it onto every `LiveIngredients` it builds, exactly as it already carries
  the MCP bundle. Missing this is the documented failure class of that type's own doc: *"a
  daemon that started provider-less used to rebuild a bare `LiveIngredients` with NO mcp pool"*.
- **`server_for`** (`main.rs:935`) gains an `eviction_dir: PathBuf` parameter, applied in both
  branches. Each of its four callers passes `state::eviction_dir(&state_dir, &cwd)`. A new
  required parameter makes forgetting it a compile error, not a silent in-project write.

Every per-session agent is built through these ingredients: inline and threaded `turn/submit`,
`turn/compact`, blocking children in `delegate.rs` and detached children. Each calls
`ingredients.build(..)` on the one `AgentIngredients` the `Server` holds, so all of them inherit
the override. No call site changes.

The other shipped implementors — `EchoIngredients`, `GatedIngredients`,
`TimedQueueIngredients` (`dispatch.rs:565`, `:734`, `:952`) and `scripted_daemon`'s
`QueueIngredients` — keep their own `.hephaestus-evicted` literal. They are test-support
ingredients, and the binary never constructs them: `crates/cli/src/main.rs` names only
`LiveIngredients` and `RediscoveringNoProviders`.

### 7.3 A pre-existing collision the move does not fix — named, filed separately

`TurnId` *"identifies one turn within a session"* (`crates/events/src/ids.rs:111-118`). So two
sessions sharing an eviction directory that both evict at the same `(turn, step, slot)` write the
**same** `<t>-<s>-<slot>.txt`, and the later one silently replaces the earlier session's body.
The earlier `Shadow` then points the model at another session's output.

- **Today** every session in one cwd shares `.hephaestus-evicted/`.
- **After the move** every session of one daemon shares `projects/<key>/evicted/`. That is the
  same set in practice: TUI, web and Electron sessions use the daemon's own folder. It is
  slightly wider for a session created with a different `cwd`, for instance via the REPL's
  `new <cwd>`.

claude-code shipped this exact class of bug: *"Fixed Bash tool output being lost when running
multiple Claude Code sessions in the same project directory"* (`CHANGELOG.md:3854`). The fix
needs a session-scoped path: a session id in `eviction_dir`, which the server knows at every
`build` site but `build`'s signature does not carry, or a content-derived file name. Either
crosses the `core`/`server` seam, which this change deliberately does not touch. **Filed as a
follow-up (§13), not fixed here.**

*Closed 2026-10-06 (FX-c; §0.1's F1 has the detail).* Each session now saves under its own folder,
`evicted/<session id>/`. `session_eviction_dir` appends the id in the four places that turn `build`'s parts
into a running session, so §7.2's "no call site changes" no longer holds for those four, and `build`'s
signature did not change. The text above is the state of 2026-10-02.

### 7.4 Old side-cars

`./.hephaestus-evicted/` is left untouched, like the old database. Old sessions' `Shadow`s name
absolute paths into it, so a session resumed with `--db ./hephaestus.db` still resolves its old
evictions. New evictions in that session go to the new folder. History is never rewritten:
`Shadow`s are append-only.

---

## 8. What does not move

- **`.hephaestus-tmp-<pid>-<n>`** stays beside its target. `write_file_atomic` creates it in the
  target's own directory and renames it over the target (`crates/tools/src/ops/local.rs:63`,
  `:142-149`). `rename(2)` is atomic only within one filesystem, and the state directory may be
  on another. It exists only for the duration of one write.
- **`.hephaestus/MEMORY.md` and `.hephaestus/skills/`** stay: agent-curated or user-authored
  project content by design (memory.md, skills.md). Out of scope.
- **`./hephaestus.toml`** stays. provider-wiring.md §3.5 (`:362-363`) called it *"the sibling of
  the existing `./hephaestus.db` default"*. It is still project-local, and that is correct on its
  own terms: it is user-authored config, which every surveyed harness keeps in the project
  (`.claude/settings*.json`, `.codex/config.toml`, AGENTS.md). Only the "sibling" phrase ages
  (§12.6).
- **`vcs` refs and objects** stay in the repository's `.git` (diffs.md §2.5).
- **One daemon per project folder** (gui.md §3.2) stays, and so does its single-writer rationale.
  §3.2's first clause, *"Keeps `--db`'s current per-project default"*, still holds in substance:
  the default is still per project folder. It just lives under `$HEPH_STATE_DIR` (§12.5).

---

## 9. Electron and the end-to-end harnesses

- **Production Electron needs no change to follow the new default.** `main.js:322` calls
  `spawnGui({ cwd, env: process.env, packaging })` with no `db`, and `gui.js:344-347` adds `--db`
  only when one is given. The shell inherits the CLI default as it is.
- **The cwd guard stays, with a corrected reason.** It still refuses `/` and `$HOME`. Its message
  (`gui.js:276-283`) says the daemon *"would open `/hephaestus.db`"*, which is now false. The
  guard's real reason is the agent's scope: with cwd `/` or `$HOME`, everything below counts as
  "inside the project", so `write` and `edit` there are unasked (auto-mode.md §10.5). New text,
  exact:

  ```js
  `refusing to start a daemon for ${what} (${JSON.stringify(resolved)}) — its agent would ` +
    `treat everything under it as the project and edit files there without asking ` +
    `(electron-shell.md §2.5)`
  ```

  `dbPath` is deleted. The guard's tests assert only `kind === "cwd-refused"`
  (`electron/tests/gui.test.js:351-372`), so no test text changes.
- **The two JS copies of the registry key are deleted, not ported.** `keyForCwd` is
  `cwd.split("/").join("-")` in `electron/tests/gui.test.js:84-86` and
  `electron/tests/e2e/harness.js:81-83`. Porting FNV-1a to JS would recreate the copy-that-drifts.
  `readRegistryRecord(stateDir, cwd)` becomes: list `daemons/*.json` in the fresh per-test
  `HEPH_STATE_DIR`, excluding `*.tmp.*`; require exactly one; parse it; assert its `cwd` equals the
  expected canonical path.
- **Two e2e assertions are inverted.** `electron/tests/e2e/shell.spec.ts:189-190` and
  `packaged.spec.ts:255-256` assert `${projectDir}/hephaestus.db` exists. They become:
  - exactly one `${stateDir}/projects/*/hephaestus.db` exists;
  - `${projectDir}/hephaestus.db` does **not** exist.
- **Electron Test 5** (`gui.test.js:426-458`, the Foreign path) passes `db: "a.db"`/`"b.db"`,
  which are explicit and project-relative. It is unchanged, and still passes: §3.3's note is
  additive.
- **`web/tests/harness.ts` is unaffected.** It always passes `--db` and its own `HEPH_STATE_DIR`
  (`:305`, `:315`), and removes `daemons/` wholesale (`:358`).
- **`crates/gateway/examples/scripted_daemon.rs` is unaffected.** It requires `--db` (`:329`) and
  reaches its record through `registry::key_for_cwd` (`:451`), so it follows the new key.
  `crates/gateway/tests/gateway_e2e.rs:195` and the `lib.rs`/`client.rs` tests call the function
  too.
- **No test may touch a real home.** Every binary spawn in `crates/cli/tests/end_to_end.rs`
  already sets a temp `HEPH_STATE_DIR` (audited 2026-10-02: fourteen spawns, none without it).
  After this change, a spawn without it and without `--db` would write into the developer's
  `~/.hephaestus/projects/`. The plan makes this a constraint.

---

## 10. Version accounting and predicted deltas

| Constant / surface | Delta |
|---|---|
| `events::SCHEMA_VERSION` | **+0** |
| `protocol::PROTOCOL_VERSION` | **+0** (nothing on the wire names a database path) |
| `server::DB_SCHEMA_VERSION` | **+0** (the file moves; its tables do not) |
| `DaemonRecord` fields / JSON | **+0** / byte-identical. **The file name changes** (§3); no version field exists for names |
| `Request::METHODS`, `Notification::METHODS`, `Capability` arms, `ErrorData`, `SurfaceEvent`, `JournalEvent` | **+0** |
| External dependencies (Rust, npm), `Cargo.lock`, `scripts/check_boundaries.py` | **+0** (FNV-1a is std-only) |
| New public API | `gateway::registry::{project_dir, open_projects_dir, legacy_key_for_cwd†, live_legacy_record†}`, `gateway::config::KEY_SLUG_MAX_BYTES`, `server::{LiveIngredients, RediscoveringNoProviders}::with_eviction_dir`, the `hephaestus_cli::state` module. † transitional (§3.4) |

**Predicted line deltas, to be measured at closure:**

- **Zero lines:**
  - `crates/events`, `protocol`, `providers`, `tools`, `sandbox`, `vcs`, `mcp`, `hooks`, `tui`;
  - **`crates/core`**. The production override lives in `server`. This is the prediction most at
    risk: an implementer who changes `build_agent_parts`' default instead falsifies it, and the
    plan forbids that;
  - `web/`;
  - `crates/gateway/examples/`, `crates/gateway/tests/`.
- **Non-zero:**
  - `crates/gateway/src/{registry.rs, config.rs}`;
  - `crates/server/src/dispatch.rs` only;
  - `crates/cli/src/{main.rs, lib.rs, state.rs (new)}`, `crates/cli/tests/end_to_end.rs`;
  - `electron/src/gui.js` (the message only);
  - `electron/tests/{gui.test.js, e2e/harness.js, e2e/shell.spec.ts, e2e/packaged.spec.ts}`.

---

## 11. Tests

All inline `#[cfg(test)]` unless they spawn the binary. Every literal in §2.3 is asserted
literally.

### 11.1 `crates/gateway/src/registry.rs`

1. `fnv1a_64_matches_the_published_vectors`: `""`, `"a"`, `"foobar"` (§2.3).
2. `key_for_cwd_golden_vectors`: every `key_for_cwd` row of §2.3, including the 165-byte and CJK
   cases. Replaces `key_for_cwd_replaces_every_slash_with_a_dash`.
3. `key_for_cwd_separates_paths_the_old_key_flattened_together`: `/x/a-b` ≠ `/x/a/b`, and
   `legacy_key_for_cwd` maps both to `-x-a-b`.
4. `key_for_cwd_is_bounded_for_any_input`: a 4096-byte path gives `len ≤ 113`, the slug is
   `≤ KEY_SLUG_MAX_BYTES`, and `len + ".json.tmp.".len() + 7 <= 143`.
5. `discover_of_a_record_naming_another_cwd_at_our_key_reads_as_foreign`: plant bytes directly at
   `daemons/<key_for_cwd(ours)>.json`. Replaces the collision test at `:1745`.
6. `open_projects_dir_creates_it_owner_only`: mode `0700`, idempotent. Then
   `…_refuses_a_symlink` and `…_refuses_a_group_or_other_bit`, mirroring the existing `daemons/`
   tests. Also `…_never_creates_daemons`: the two subtrees are independent.
7. `live_legacy_record_*`, with the existing `spawn_fake_healthz_server`/`closed_port_endpoint`
   fixtures (`:1106`, `:1121`):
   - `Some` for a live record at the legacy name with the same cwd and db;
   - `None` when absent, for another cwd, another db, a stale probe, or undecodable bytes;
   - `None` with no `daemons/` at all, and `daemons/` still absent afterwards (a missing
     `daemons/` is never created; once it exists the call is not read-only, §3.4).
8. **Added by the review-fix batch (`3530747`; §3.3's amendment and §3.4's corrections).** Fail
   before the fix:
   - `discover_of_a_dead_record_for_this_cwd_on_another_db_reads_as_stale_and_is_removable`: both
     directions (the default database's record asked for with the legacy `--db`, and the reverse).
     The record reads `Stale` carrying the exact bytes `publish` wrote, `remove_if_unchanged` clears
     it, the slot reads `Absent`, and a daemon on the database the user named can then publish.
   - `too_permissive_directory_display_names_the_path_and_the_exact_fix`: the message leads with the
     path and the mode and ends with `chmod 700 <path>`. No other `DirectoryReason` mentions `chmod`,
     because none of them is fixed by it.
   - `the_chmod_hint_quotes_a_path_a_shell_would_split`: a space, an apostrophe or a `$` gets the
     path single-quoted (an embedded `'` as `'\''`); an ordinary path stays bare.
   - `a_loose_daemons_or_projects_dir_is_refused_with_the_chmod_fix_naming_its_path`: the real
     `open_projects_dir` and `open_daemons_dir` refusals, each naming its own directory; neither is
     repaired.

   Pins, which pass before and after:
   - `discover_of_a_record_naming_another_cwd_is_never_probed`: proved with a backlog-watched
     endpoint, not by the return value, because `Foreign` is the answer whether or not a probe
     happened.
   - `live_legacy_record_with_a_daemons_dir_leaves_nothing_behind`: with `daemons/` present, only
     `daemons/` is left under the root afterwards (the uid probe file is unlinked before the call
     returns) and nothing was created inside it. This is the claim that holds where "read-only"
     did not.

   Changed: `discover_with_mismatched_db_reads_as_foreign` is renamed
   `discover_with_mismatched_db_and_a_live_daemon_reads_as_foreign`. Its dead-port fixture now reads
   `Stale`, so it plants a fake live daemon that answers one probe.

### 11.2 `crates/gateway/src/config.rs`

- `KEY_SLUG_MAX_BYTES` carries `PROVENANCE:`. The existing every-constant test covers it
  automatically.

### 11.3 `crates/server/src/dispatch.rs`

1. `live_ingredients_with_eviction_dir_overrides_the_core_default`: `build`'s `cfg.eviction_dir`
   equals the injected path.
2. `live_ingredients_without_eviction_dir_keeps_the_core_default`: equals
   `cwd.join(".hephaestus-evicted")`. Pins that `core` is untouched.
3. `rediscovered_ingredients_carry_the_injected_eviction_dir`: mirrors the MCP-bundle carry test.

### 11.4 `crates/cli`

**`src/state.rs`, unit tests:**

- `default_db_path` against the literal
  `/state/projects/-Users-alice-src-hephaestus-c40097763442795b/hephaestus.db`, and
  `eviction_dir`'s twin.
- `resolve_db`: explicit vs default.
- `legacy_db_notice`: present / absent / explicit / exact text.
- `ensure_project_dir`: creates `projects/` and `<key>/` at `0700`, refuses a `0755` `projects/`,
  accepts an existing `<key>`.

**`src/main.rs`, unit tests:**

- `db_flag`.
- `flag_scans_ignore_a_leading_verb`, updated for `db_flag`.
- the renamed S1 test (§5).
- `resolve_state_dir_from_rejects_a_relative_home`.
- `discover_or_start_foreign_same_cwd_names_the_running_database`, the §3.3 note. It replaces
  the deleted A38 test.

**`tests/end_to_end.rs`, new:**

- `default_db_lands_in_the_state_folder_and_the_project_stays_empty`. `serve`, stdin null, in an
  empty project `P`. Asserts:
  - `read_dir(P)` is empty afterwards;
  - the database is at `state::default_db_path`;
  - `projects/` and `projects/<key>/` are `0700`.
- `legacy_db_notice_prints_once_to_stderr_and_never_touches_the_old_file`. `repl` and `serve`
  with a non-SQLite `./hephaestus.db`. Asserts:
  - the line appears exactly once on stderr;
  - `serve`'s stdout is empty;
  - the old file's bytes are unchanged;
  - with `--db` set elsewhere, there is no line.
- `gui_stdout_stays_one_url_line_with_a_legacy_db_present` (gateway-crate.md §8.2's machine interface).
- `a_hand_started_default_daemon_is_live_to_a_default_gui`. `serve --listen` with no `--db`,
  then `gui --no-open` with no `--db`. Same port, one record. This pins §5's identity.
- `formerly_colliding_folders_each_get_their_own_daemon`. `<parent>/a` and `<parent>-a`. Two
  `gui --no-open` runs, two distinct URLs and two records. Replaces the A38 e2e test.
- `a_live_legacy_registered_daemon_on_the_same_db_blocks_a_second_writer`:
  - start a daemon with `--db D`;
  - rename its record to the `legacy_key_for_cwd` name;
  - run `serve --listen --db D` again, which must exit `1` with §3.4's text, with no new-key
    record and the first daemon still the only one;
  - the same with `--db D2`, which must start. The guard fires only on the actual hazard.
- `invalid_listen_value_opens_no_store_and_no_socket` gains: `projects/` was not created.
- **Added by the review-fix batch (`3530747`).**
  `a_dead_default_daemons_record_does_not_block_an_explicit_legacy_db` and
  `a_dead_legacy_db_daemons_record_does_not_block_the_default`: one helper, two directions. Start a
  daemon, `SIGKILL` it (no cleanup, so its record stays), then run `gui --no-open` on the other
  database. Each asserts exit `0`, exactly one URL line, "stale registry entry" in the retry log
  and no "refusing to overwrite it", a record now naming the database asked for (new pid, new
  secret, still one record), and `discover` reading it `Live`. Both fail before the fix.
- **Changed by the same batch:** `bare_hephaestus_refuses_a_foreign_record_different_db` now starts a
  real `serve --listen --db <other>`. Its old fixture, a record naming a closed port, is exactly the
  record §3.3's amendment replaces.

**`tests/end_to_end.rs`, updated fixtures.** Each `cwd.join("hephaestus.db")` that stood for
*the default* becomes `state::default_db_path(&state_dir, &cwd_str)`:

- the gui race test (`:1176`);
- the stale-record fixture (`:1290`, whose `db` must match `run_gui`'s string byte-for-byte);
- the attach tests (`:1462`, `:1527`);
- `no_daemon_flag_writes_no_registry_entry` (`:1588`), which also gains "the database is in the
  state folder";
- the foreign-db test's `our_default_db` (`:1824`).

`bare_hephaestus_refuses_a_protocol_version_mismatch_before_connecting` (`:1692`) starts its
daemon **without** `--db`, so the bare client reaches `version_gate` rather than `Foreign`.

### 11.5 `electron/`

- `node --test`: the real-binary Test 4 reads its record by listing (§9).
- e2e: the two inverted assertions (§9).

---

## 12. Docs to amend — exact text, applied in the commit that changes the behavior

### 12.1 `CLAUDE.md:89`

Replace *"`--db` defaults to `./hephaestus.db`."* with:

> `--db` defaults to `$HEPH_STATE_DIR/projects/<key>/hephaestus.db` (default `~/.hephaestus`;
> `<key>` is the canonical cwd with `/` → `-` plus a 16-hex FNV-1a hash —
> docs/design/state-dir.md §2). An explicit `--db` is still relative to the current directory.
> The project folder holds only user-authored files: `hephaestus.toml`, `.mcp.json`,
> `.hephaestus/` (memory and skills). An old `./hephaestus.db` is never opened unless `--db` names
> it, and a one-line stderr notice says so.

### 12.2 `CLAUDE.md:66-69`

*"keyed by canonicalized cwd in `$HEPH_STATE_DIR/daemons/`"* becomes:

> keyed by the canonicalized cwd's state key (state-dir.md §2, shared with
> `$HEPH_STATE_DIR/projects/`) in `$HEPH_STATE_DIR/daemons/`

The closure task adds the landed-result paragraph at the end of the deferred-capabilities block.

### 12.3 `gateway-crate.md`

- **§6.1:** after the existing ruling, add a block headed *"Superseded in part 2026-10-02
  (state-dir.md §2-§3)"*. It keeps the original ruling text visible and states:
  - the key gains `-<16 hex>` and a 96-byte slug cap;
  - "named by the path, not a hash" is replaced, both of its reasons answered (no crate; still
    readable);
  - the record's own `cwd` remains the identity.
  
  Update the tree diagram to show `projects/<key>/` beside `daemons/`.
- **§6.7:** add *"`projects/` (state-dir.md §4) gets this treatment verbatim."*
- **§11:** add a `KEY_SLUG_MAX_BYTES` row.
- **§16 Q11:** prefix *"→ RESOLVED 2026-10-02 by state-dir.md §3: the key is hashed; the A38
  diagnostic retired with it; formerly colliding folders now get separate daemons
  (`formerly_colliding_folders_each_get_their_own_daemon`)."*
- **§16 Q1's** *"leaves a `hephaestus.db` behind"* example: append *"(since state-dir.md, under
  `$HEPH_STATE_DIR/projects/<key>/`; the truncated-flag hazard itself is unchanged)"*.

### 12.4 `cli-crate.md` §2

After the `repl`/`serve` flag bullets, add a block headed *"Amended 2026-10-02 — where `--db`
points by default (state-dir.md)"*. It covers:

- the default and the single resolver (`state::resolve_db`);
- the new open order;
- the notice;
- `crates/cli/src/state.rs` in §6's structure listing.

### 12.5 `gui.md:77`, row 3.2

Append to the rationale cell:

> *Amended 2026-10-02 (state-dir.md): the default stays per project folder but lives at
> `$HEPH_STATE_DIR/projects/<key>/hephaestus.db`, outside the folder; one daemon per folder and
> the single-writer reasoning are unchanged.*

### 12.6 `provider-wiring.md:362-363`

After *"the sibling of the existing `./hephaestus.db` default"*, add:

> *(amended 2026-10-02: the database default moved to `$HEPH_STATE_DIR/projects/<key>/`,
> state-dir.md; `./hephaestus.toml` stays project-local because it is user-authored config)*

### 12.7 `electron-shell.md:269-271` (§2.5)

Append:

> *Amended 2026-10-02 (state-dir.md §9): the database would no longer land at `/hephaestus.db`;
> the guard stands for the agent's scope — everything under `/` or `$HOME` would count as
> "inside the project" — and its message says that instead.*

### 12.8 `README.md`

Add before `## Development`:

```markdown
## Where state lives

Hephaestus keeps its own state out of your project folder, under `$HEPH_STATE_DIR`
(default `~/.hephaestus`):

- `projects/<key>/hephaestus.db` — the event log for one project folder (`<key>` is the folder's
  path with `/` → `-`, plus a hash), with SQLite's `-wal`/`-shm` and `evicted/` (full bodies of
  oversized tool outputs) beside it.
- `daemons/<key>.json` — the running daemon's registry record (mode 0600).
- `mcp.json`, `hooks.json`, `mcp-approvals.json` — user-scope config and MCP approvals.

`--db PATH` overrides the database. An older `./hephaestus.db` is left untouched; run with
`--db ./hephaestus.db` to keep using it. In a git repository, turn snapshots live in that
repository's `.git` under `refs/hephaestus/`.
```

---

## 13. Named gaps and follow-ups

1. **Cross-session eviction file collision** (§7.3). Pre-existing, unchanged in practice by this
   move. Follow-up: a session-scoped side-car path. **Closed 2026-10-06 (FX-c):** §7.3, §0.1's F1.
2. **`--no-daemon`, `repl` and `serve` on stdio never consult the registry,** so any of them
   beside a daemon on the same `--db` is two writers. Pre-existing (gateway Q10's family) and not
   widened.
3. **The Electron app cannot show the legacy notice** (§6). Open question §16 Q4.
4. **No retention sweep.** claude-code deletes after 30 days. Hephaestus's log is the single
   source of truth, so deleting history automatically would be a new policy. Deleting
   `projects/<key>/` deletes that folder's history. A `hephaestus projects` listing and cleanup
   verb is a follow-up.
5. **A moved or renamed folder orphans its history** (§2.4).
6. **`read` is unconfined by design,** so the model can read `$HEPH_STATE_DIR/daemons/*.json`
   secrets, before and after this change. Recorded, not changed. Its practical reach is bounded:
   using a secret needs a network-capable `bash`, which asks outside Auto and is
   network-denied inside it.
7. **The transitional guard** (§3.4) has a removal trigger, not a date.
8. **README.md's crate table is stale** (no `gateway`, `tui`, `vcs`, `mcp`, `hooks`; `cli` called
   a "REPL client"). This change only adds §12.8's section.

## 14. Rejected alternatives

- **Keep the registry's lossy key; key only `projects/`.** Zero `gateway` change and no upgrade
  window, but two key schemes side by side under one root, Q11 left open, and the same window
  paid whenever the registry key does change.
- **Pure hash keys** (`projects/<16 hex>/`). Collision-safe but unreadable, which is §6.1's own
  standing objection.
- **deepseek-style escaping** (`~XXXX` per unsafe unit). Still lossy for `-`/`/` (§1), and any
  length cap reintroduces loss, so it needs a hash anyway.
- **opencode-style git identity** (root commit or remote). Two checkouts of one repository would
  share a database. Under one daemon per *folder*, that is two daemons on one file: the ruling's
  failure by design. A non-git folder has no identity at all.
- **codex-style single global database with a `cwd` column.** That is the machine-wide daemon
  gui.md §3.2 rejected: N projects' writers behind one process.
- **Leave `.hephaestus-evicted/` in the project.** It keeps every §1.1 cost for the files the
  model itself greps, and keeps machine-written state in the folder the ruling is emptying.
- **Auto-migrate, or move the old database once.** The ruling forbids it.
- **A once-only notice with a marker file.** New state for a message.

## 15. Facts verified, and corrections to the brief

Every brief fact was checked against `db4bc5a`:

- `DEFAULT_DB` is at `main.rs:71`.
- `db_path` is at `:177-190`, with callers at `:141`, `:158`, `:1117`, `:1226`, `:1933`, `:2326`.
- `absolute_path` is at `:505-529` (the brief said ~511; the function is at `:522`).
- `resolve_state_dir_from` is at `:600-623`.
- WAL is set at `schema.rs:122-126`.
- `daemons/` is created `0700` at `registry.rs:582-639`, with the cli pre-create at
  `main.rs:1610-1628`.
- The key is at `registry.rs:490-492`.
- `discover`'s `record.db != db` is at `:844`.
- `.hephaestus-evicted` is at `ingredients.rs:393`.
- `.hephaestus-tmp-*` is at `local.rs:148`.
- `gui.md:77` and `provider-wiring.md:363` say what the brief says.
- Electron passes no `--db` in production.

**Corrections:**

- **deepseek's key is lossy, not collision-safe** (§1).
- **`read` is unconfined, not project-confined** (§7.1). That is why moving side-cars outside the
  project costs nothing and opens nothing.
- **Two further in-project costs the brief did not list:** turn snapshots and `grep`/`glob`
  (§1.1).

## 16. Open questions (for the maintainer)

1. **Confirm the registry re-key** (§3). It closes Q11 and supersedes §6.1's "not a hash". The
   recommendation is yes.
2. **Keep the transitional guard** (§3.4), or accept a one-line upgrade instruction ("stop
   running daemons first") and skip it? The recommendation is keep: it is ~25 lines with a
   removal trigger, and it protects the ruling's own single-writer line on the exact path §6's
   notice advertises.
3. **Confirm the eviction move** (§7), and say whether §7.3's cross-session collision should be
   the next task.
4. **The Electron app and the notice** (§6). Accept that app users see an empty list without
   explanation, or ask for a shell-side banner later?
