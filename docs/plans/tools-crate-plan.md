# Implementation Plan — `hephaestus-tools`

Executable by implementer subagents working test-first. Six tasks in dependency order; each is
self-contained given the Global Constraints plus that task's own text.

Spec: [docs/design/tools-crate.md](../design/tools-crate.md). Upstream:
[events-crate.md](../design/events-crate.md) (merged). Parent decisions:
[docs/design.md](../design.md) — 3.3 (six tools, tools own prompts and renderers), 3.4
(oversized-output eviction), 2.5 (policy lives in `core`'s orchestrator, **not here**), 2.3
(blocking tools, `core` overlaps them), 2.7 (cache-prefix stability). Hard rules:
[AGENTS.md](../../AGENTS.md).

---

## Global Constraints

**Binding. They apply to every task; violating one is a defect even if the tests pass.**

### Inherited — preconditions, not suggestions

1. **No policy, ever.** No allowlist, denylist, path-containment check, approval, sandbox, or
   `rm -rf` special case. No eviction threshold, no timeout constant, no retry budget, no
   context-window arithmetic. If a task seems to need one, it belongs in `core` (design.md 2.5,
   3.4, 3.5) — stop and report.
2. **Tools are stateless.** No `&mut self`, no interior mutability, no cache, no `OnceLock`
   holding filesystem or session data. `execute` is a function of `(args, ToolContext, world)`.
   Session state lives in the log (design.md 2.1) and is `core`'s to read.
3. **Full output, always.** No tool truncates or caps its own result (design.md 3.4). `read`'s
   `offset`/`limit` is paging with a stated way to get the next page, not truncation, and it is
   the only windowing in the crate.
4. **All I/O goes through the seam.** No `std::fs`, `std::process::Command`, or
   `std::env::current_dir` outside `src/ops/local.rs`. Everything else takes
   `&dyn FsOperations` / `&dyn ExecOperations`. Every fallible tool gets at least one
   fault-injection test through a fake — a seam with one implementation and no test is
   decoration.
5. **Never `std::env::set_current_dir`, never read `std::env::var` for behavior.** Both are
   process-global, and design.md 2.3 runs tool calls concurrently. A child's directory is set
   with `Command::current_dir`; its environment arrives in `EnvSpec`.
6. **Model-facing strings are compile-time constants or pure functions of the catalog.**
   Nothing is read from config, env, or a clock. This is what makes
   `CacheBreakReason::ToolCatalogChanged` mean "someone changed the code" (design.md 2.7).
7. **Renderers are pure functions of logged data** and must not panic on malformed arguments —
   the surface stores what the model *said*, including calls that never ran.
8. **Retry/timeout constants cite incidents** (AGENTS.md). This crate should contain none; a
   test-local constant (e.g. a 200 ms timeout in the `bash` timeout test) carries a comment
   saying what it is for.

### Dependencies — the answer is no

9. **`tools` depends on `hephaestus-events`, `serde`, `serde_json`** (already in
   `EXTERNAL["tools"]`) **plus `regex`, added in Task 3 with the `scripts/check_boundaries.py`
   edit in the same change** (AGENTS.md). Beyond those: no `schemars` (spec §3), no `tempfile`
   (§10 — dev-dependencies are scanned too), no `glob`/`globset`, no `walkdir`, no `ignore`, no
   `libc`, no `which`, no async runtime, no thread pool. An unlisted dependency is a plan
   defect to report, never a constraint to reinterpret.
10. **`#![forbid(unsafe_code)]`** — which is also why process-group kill is out of scope (spec
    §6); the sandbox owns process containment.

### Engineering conventions

11. **Test-first.** Write the failing test, watch it fail, then implement. Tests are inline
    `#[cfg(test)] mod tests` except `tests/catalog_snapshot.rs` (Task 6).
12. **`#![deny(missing_docs)]`**, Rust edition 2024, `cargo fmt` default style. `BTreeMap`/
    sorted `Vec`, never `HashMap`/`HashSet`, anywhere iteration order can reach output.
13. **Every task ends green on:**
    ```bash
    cargo test -p hephaestus-tools
    python3 scripts/check_boundaries.py
    ```
14. **Do not implement outside the task's listed files.** If a task needs a type from a later
    task, that is a plan bug — report it rather than inventing the type.
15. **v1 is Unix-only** (mode preservation, `/bin/bash`, signals). Say so in the crate docs;
    do not add `cfg(windows)` fallbacks nobody can test.

---

## Task 1: The trait, the seam, and `read`

**Files:** `crates/tools/src/lib.rs`, `src/tool.rs`, `src/schema.rs`, `src/path.rs`,
`src/preview.rs`, `src/ops/mod.rs`, `src/ops/local.rs`, `src/tools/mod.rs`,
`src/tools/read.rs`, `src/testutil.rs`.

### Goal

Everything a tool needs to exist, proven by the smallest real tool. After this task `core`
could — in principle — call `read` and get a `ToolOutcome`.

### API

`src/tool.rs`:

```rust
/// A tool the model can call. Stateless: `execute` is a function of its arguments, the
/// context, and the world (spec §1).
pub trait Tool: Send + Sync {
    /// Stable identifier advertised to the provider.
    fn name(&self) -> &'static str;
    /// The `description` field of the advertised schema.
    fn description(&self) -> &'static str;
    /// The JSON Schema for `args`, built with [`crate::schema`].
    fn input_schema(&self) -> serde_json::Value;
    /// System-prompt text, included only when this tool is in the active catalog.
    fn prompt_snippet(&self) -> &'static str;

    /// Run, blocking. Returns the full model-facing body, never truncated (design.md 3.4).
    fn execute(&self, ctx: &ToolContext<'_>, args: serde_json::Value)
        -> Result<String, ToolFailure>;

    /// Model-facing replacement body when `core` evicts this result (design.md 3.4).
    fn evicted_body(
        &self,
        args: &serde_json::Value,
        full: &str,
        evicted: &Eviction,
        budget: PreviewBudget,
    ) -> String {
        crate::preview::head_tail(full, evicted, budget)
    }

    /// One line describing the call, for a human. Pure; must not panic on malformed args.
    fn render_call(&self, args: &serde_json::Value) -> String;
    /// One to three lines describing the outcome, for a human. Same rules.
    fn render_result(&self, args: &serde_json::Value, result: ResultView<'_>) -> String;
}

/// Everything a tool may touch.
pub struct ToolContext<'a> {
    /// Absolute session working directory, supplied by `core`.
    pub cwd: &'a std::path::Path,
    pub fs: &'a dyn crate::ops::FsOperations,
    pub exec: &'a dyn crate::ops::ExecOperations,
    /// Wall-clock budget for one child process, chosen by `core`. Only `bash` reads it.
    pub exec_timeout: std::time::Duration,
}

/// A tool that ran and could not do the job. Maps 1:1 onto `ToolOutcome::Failed`.
#[derive(Clone, PartialEq, Debug)]
pub struct ToolFailure {
    class: hephaestus_events::ErrorClass,
    message: String,
}

impl ToolFailure {
    /// Arguments did not match the schema. -> `ErrorClass::InvalidRequest`.
    pub fn invalid_args(message: impl Into<String>) -> Self;
    /// The job could not be done. -> `ErrorClass::ToolFailure`.
    pub fn failed(message: impl Into<String>) -> Self;
    /// A child process outlived `ToolContext::exec_timeout`. -> `ErrorClass::Timeout`.
    pub fn timed_out(message: impl Into<String>) -> Self;
    pub fn class(&self) -> hephaestus_events::ErrorClass;
    pub fn message(&self) -> &str;
}

/// The one mapping from a tool's return value into the event vocabulary, so `core` does not
/// re-derive it. This crate still never appends anything.
pub fn outcome(result: Result<String, ToolFailure>) -> hephaestus_events::ToolOutcome;

/// What `core` hands a renderer.
pub enum ResultView<'a> {
    Ok { body: &'a str },
    Failed { class: hephaestus_events::ErrorClass, message: &'a str },
    Synthetic { reason: hephaestus_events::SyntheticReason, message: &'a str },
    /// Produced by the projection after a `Supersede` (events §9.4), not by a tool.
    Evicted { body: &'a str, path: &'a str, tokens: u64 },
}

/// For the three cases that are a plain outcome; `Evicted` is built by `core` from the shadow.
pub fn view(outcome: &hephaestus_events::ToolOutcome) -> ResultView<'_>;
```

`class` is private and the three constructors are the only ones: `SandboxDenied`,
`ApprovalDenied`, and every `Synthetic` reason describe things that happen *around* a tool and
belong to `core`.

`src/schema.rs`:

```rust
/// An object schema with `additionalProperties: false`.
///
/// # Panics
/// If a name in `required` is not among `properties` — a bug in a `const`-shaped call site,
/// caught by the first test that builds the schema.
pub fn object(properties: &[(&str, serde_json::Value)], required: &[&str]) -> serde_json::Value;
pub fn string(description: &str) -> serde_json::Value;
pub fn integer(description: &str, minimum: i64) -> serde_json::Value;
pub fn boolean(description: &str) -> serde_json::Value;
pub fn string_enum(description: &str, variants: &[&str]) -> serde_json::Value;
```

`src/path.rs`:

```rust
/// Resolve `path` against `cwd` and normalize `.` / `..` lexically. Touches no filesystem,
/// follows no symlink, makes no decision: `core` compares the result against its roots
/// (spec §6).
pub fn resolve(cwd: &Path, path: &str) -> PathBuf;

/// Model-facing rendering: relative to `cwd` when inside it, absolute otherwise.
pub fn display_path(path: &Path, cwd: &Path) -> String;
```

`src/preview.rs`:

```rust
/// The three facts `core` owns about an eviction. Mirrors `ShadowCause::OversizedOutput`
/// field for field.
#[derive(Clone, PartialEq, Debug)]
pub struct Eviction { pub path: String, pub bytes: u64, pub tokens: u64 }

/// How much of the body a preview may spend. Chosen by `core`; deliberately no `Default`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PreviewBudget { pub head_lines: usize, pub tail_lines: usize, pub max_bytes: usize }

/// Notice, head lines, omission marker, tail lines. Clamped to `budget.max_bytes` on a line
/// boundary. The default `Tool::evicted_body`.
pub fn head_tail(full: &str, evicted: &Eviction, budget: PreviewBudget) -> String;

/// `3.1 MB`, `812 KB`, `41 bytes`. One implementation so every notice words it identically.
pub fn human_bytes(n: u64) -> String;
```

`src/ops/mod.rs` — the full trait definitions from spec §5 (`FsOperations`, `ExecOperations`,
`FileMeta`, `FileKind`, `DirEntry`, `ExecRequest`, `EnvSpec`, `ExecOutcome`, `ExecStatus`).
`src/ops/local.rs` — `LocalFsOperations` only; `LocalExecOperations` lands in Task 5.

```rust
/// The local filesystem. The only `FsOperations` implementation in v1.
pub struct LocalFsOperations;

impl FsOperations for LocalFsOperations {
    /// Temp file in the same directory, mode copied from the existing file when present,
    /// then `rename`. No half-written file is ever observable.
    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()>;
    /// Entries sorted by name; symlinks reported as `FileKind::Symlink`, not followed.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>>;
    // read_file, create_dir_all, stat as in spec §5
}
```

`src/tools/read.rs`:

```rust
/// `read` (spec §8.1): line-numbered paging over a text file.
pub struct Read;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    offset: Option<u32>,   // 1-based; default DEFAULT_OFFSET
    limit: Option<u32>,    // default DEFAULT_LIMIT
}

/// Default window. Large enough that almost every source file arrives in one call; small
/// enough that a stray 200k-line log does not have to rely on eviction to stay sane.
const DEFAULT_LIMIT: u32 = 2000;
const DEFAULT_OFFSET: u32 = 1;
/// A NUL in this prefix means "binary"; the same sniff `grep` uses in Task 4.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
```

`Read` overrides `evicted_body` per spec §7: the notice says the content is already on disk at
the file's own path and instructs a re-read with `offset`/`limit`; it does **not** mention
`evicted.path`.

`src/testutil.rs` (`#[cfg(test)]`, shared by every later task):

```rust
/// Temporary directory under `std::env::temp_dir()`, named from the pid and an atomic
/// counter, recursively deleted on `Drop`. Not `tempfile` — see spec §10.
pub struct TempDir { path: PathBuf }
impl TempDir {
    pub fn new(label: &str) -> Self;
    pub fn path(&self) -> &Path;
    /// Creates parent directories, writes the file, returns its absolute path.
    pub fn write(&self, rel: &str, contents: &str) -> PathBuf;
}

/// Wraps another `FsOperations` and returns a configured error for one operation on one
/// path. The fault-injection seam Global Constraint 4 requires.
pub struct FailingFs<'a> { inner: &'a dyn FsOperations, fail: FailOn }
pub enum FailOn { ReadFile(PathBuf, io::ErrorKind), Write(PathBuf, io::ErrorKind), ReadDir(PathBuf, io::ErrorKind), Stat(PathBuf, io::ErrorKind) }

/// `ExecOperations` that always errors. Lets tasks 1–4 build a `ToolContext` without the
/// exec implementation, which lands in Task 5.
pub struct NoExec;

/// `ToolContext` over a `TempDir` with `LocalFsOperations`, `NoExec`, and a 1 s timeout.
pub fn ctx<'a>(cwd: &'a Path, fs: &'a dyn FsOperations) -> ToolContext<'a>;
```

### Tests (inline)

*schema*: `object` rejects (panics on) a required key absent from properties; two calls to a
tool's `input_schema()` serialize to identical strings; a built object has
`additionalProperties: false`.

*path*: `resolve("/w", "a/b")` → `/w/a/b`; `resolve("/w", "./a/../b")` → `/w/b`;
`resolve("/w", "/etc/passwd")` → `/etc/passwd` (**resolution is not containment** — the test
name says so); `resolve("/w", "../x")` → `/x`; `display_path` returns `a/b` inside `cwd` and
the absolute path outside it.

*preview*: `head_tail` puts the notice first, includes exactly `head_lines` + `tail_lines`
content lines and one omission marker naming the omitted count; a body shorter than the budget
comes back whole; `max_bytes` clamps on a line boundary; `human_bytes` at 41, 812_000,
3_251_002.

*ops*: `write_file_atomic` on an existing 0755 file leaves it 0755; on a directory that does
not exist it errors (the tool, not the seam, calls `create_dir_all` — Task 2);
no temp file remains after success; `read_dir` returns entries sorted, with a symlink reported
as `Symlink` and not followed.

*read* (against `TempDir`): whole 3-line file is numbered `%6d\t` and has no trailing note;
`offset: 2, limit: 1` returns exactly line 2; a partial read ends with the
`[showing lines … of …; call read with offset=…]` note naming the right numbers; empty file →
`[file is empty: …]`; `offset` past EOF → `Ok` with the past-the-end note; a directory →
`Err` whose message names `glob`; a missing file → `Err` naming the path; a CRLF file has no
`\r` in the body and ends with `[file uses CRLF line endings]`; a file with a NUL byte → `Err`;
unknown argument `{"path":"a","limit":1,"lines":2}` → `Err(invalid_args)` whose message names
`lines`; `{"path": 42}` → `Err(invalid_args)`.

*read fault injection*: `FailingFs` with `ReadFile(path, PermissionDenied)` → `Err(failed)`
whose message contains the path.

*read eviction*: `evicted_body` mentions the file's own path and `offset`, and does **not**
contain `evicted.path`.

*read renderers*: `render_call` on `{"path":"a.rs","offset":10,"limit":5}` →
`read a.rs:10-14`; on `{}` and on `null` it returns a non-empty string and does not panic.

*outcome mapping*: `outcome(Ok("x"))` is `ToolOutcome::Ok` with one `ContentBlock::Text`;
`outcome(Err(ToolFailure::failed("m")))` is `Failed { class: ToolFailure, message: "m" }`;
`timed_out` maps to `ErrorClass::Timeout`; `invalid_args` to `InvalidRequest`.

### Acceptance criteria

- `cargo test -p hephaestus-tools` and `python3 scripts/check_boundaries.py` green.
- `crates/tools/Cargo.toml` unchanged (deps already correct); `EXTERNAL["tools"]` untouched.
- `#![forbid(unsafe_code)]` and `#![deny(missing_docs)]` in `lib.rs`; crate docs state the
  Unix-only scope (Global Constraint 15).
- No `std::fs` or `std::process` reference outside `src/ops/local.rs` (and `testutil.rs`,
  which builds fixtures) — grep-checkable and stated in the crate docs.
- No numeric constant in the crate that is a threshold, timeout, or budget. `DEFAULT_LIMIT`
  and `BINARY_SNIFF_BYTES` are contract constants named in the advertised schema/description
  and carry the comments above.

---

## Task 2: `write` and `edit`

**Files:** `crates/tools/src/tools/write.rs`, `src/tools/edit.rs`, `src/tools/mod.rs`.

### Goal

The two mutating tools. `edit`'s exact-match-plus-uniqueness rule is the reliability payload of
this crate; the diagnostics are what make its failures one-turn recoverable.

### API

```rust
/// `write` (spec §8.2): create or replace a whole file.
pub struct Write;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs { path: String, content: String }

/// `edit` (spec §8.3): exact-match replacement, unique unless `replace_all`.
pub struct Edit;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct EditArgs {
    path: String,
    old_string: String,
    new_string: String,
    replace_all: Option<bool>,   // default false
}

/// Why an exact match failed, when a cheap re-test explains it. Classification only:
/// `edit` never edits based on a diagnostic (spec §8.3).
enum MatchDiagnostic { LineNumberPrefix, CrlfLineEndings, TrailingWhitespace }

/// Re-tests `needle` against `haystack` under three normalizations, in this order, and
/// returns the first that would have matched.
fn diagnose(haystack: &str, needle: &str) -> Option<MatchDiagnostic>;

/// Lines of context echoed around a single replacement.
const EDIT_CONTEXT_LINES: usize = 3;
/// Changed lines echoed before the body switches to a count. A 500-line replacement echoed
/// in full doubles the cost of the edit it is confirming.
const EDIT_ECHO_MAX_LINES: usize = 20;
```

`write` calls `fs.create_dir_all(parent)` before `fs.write_file_atomic` (spec §8.2 and
Open Question Q2 — if the ruling flips, this is the one line that changes). `edit` reads,
splices bytes, and writes through the same atomic path; it performs **no** normalization of
line endings, indentation, or whitespace.

### Tests (inline, against `TempDir`)

*write*: creates a new file with exact bytes and reports `[wrote a.rs: 3 lines, 24 bytes]`;
overwriting reports `[overwrote a.rs: was 30 lines, now 3]`; missing parent directories are
created; target is an existing directory → `Err`; content is empty string → succeeds and the
note says 0 lines; an existing 0755 file keeps mode 0755 (the regression that makes a rewritten
script stop running); `FailingFs` write error → `Err(failed)` naming the path.

*edit success*: single occurrence replaced, body is `[edited …: 1 replacement at line 42]` plus
the region with `EDIT_CONTEXT_LINES` lines of context, numbered from the **new** file; a
replacement that spans lines reports the first changed line; trailing newline of the file is
preserved; a file with no trailing newline still has none afterwards; `replace_all: true` with
3 occurrences reports all three line numbers and echoes no region; a >20-line replacement ends
with `[… N more changed lines]`.

*edit rejection*: 0 matches → `Err` naming the file; 3 matches without `replace_all` → `Err`
listing the three line numbers and naming `replace_all`; `old_string == new_string` → `Err`;
empty `old_string` → `Err` naming `write`; missing file → `Err` naming `write`.

*edit diagnostics*: `old_string` of `"    42\tlet x = 1;"` against a file containing
`let x = 1;` → error message mentions line-number prefixes; a CRLF file with an LF needle →
mentions CRLF; a needle missing the file's trailing spaces → mentions trailing whitespace; a
genuinely absent needle → error with **no** diagnostic clause. Also: `diagnose` returns
`LineNumberPrefix` in preference to the others when more than one would fire (fixed order,
asserted, so the message is deterministic).

*edit atomicity*: `FailingFs` write error leaves the original file byte-identical.

*renderers*: `render_call` → `write a.rs` / `edit a.rs`; `render_result` on an `Ok` body lifts
the leading `[...]` note; on `Failed` returns the message; malformed args do not panic.

### Acceptance criteria

- Both tools green on `cargo test -p hephaestus-tools`; `check_boundaries.py` green.
- No fuzzy, whitespace-insensitive, or nearest-match code path exists — `diagnose` returns a
  classification and nothing consumes it except the error message. A reviewer must be able to
  confirm this by reading one function.
- Neither tool reads session state or consults "was this file read first" (Global Constraint 2).

---

## Task 3: The walker, the glob matcher, and `glob` (lands `regex`)

**Files:** `crates/tools/src/walk.rs`, `src/tools/glob.rs`, `src/tools/mod.rs`,
`crates/tools/Cargo.toml`, `scripts/check_boundaries.py`.

### The `regex` dependency

Added here because this is the first task that needs it, with the map edit in the **same
change** (AGENTS.md):

```python
EXTERNAL: dict[str, set[str]] = {
    ...
    "tools": {"serde", "serde_json", "regex"},
    ...
}
```

plus `regex = "1"` in `[workspace.dependencies]` and `regex.workspace = true` in
`crates/tools/Cargo.toml`. The reasoning — and why not system `grep`, ripgrep-as-a-library, or
a hand-rolled matcher — is spec §5.1; the linear-time guarantee is a safety property, not a
performance note. **`regex` is the only external dependency this plan adds.**

### API

`src/walk.rs`:

```rust
/// A depth-first walk over `FsOperations`, sorted by name at every level, that never follows
/// symlinked directories (cycle safety without bookkeeping) and never descends `.git`.
pub struct Walker<'a> { fs: &'a dyn FsOperations, root: &'a Path }

impl<'a> Walker<'a> {
    pub fn new(fs: &'a dyn FsOperations, root: &'a Path) -> Self;
    /// Every file beneath `root`, in deterministic order, as paths relative to `root`.
    /// Directory read errors are collected, not fatal: an unreadable subdirectory must not
    /// lose the rest of the search.
    pub fn files(&self) -> WalkResult;
}

pub struct WalkResult { pub files: Vec<PathBuf>, pub unreadable: Vec<(PathBuf, io::Error)> }

/// A glob compiled to a regex over the relative path (spec §8.6). `**/` -> `(?:[^/]+/)*`,
/// `*` -> `[^/]*`, `?` -> `[^/]`, `[a-z]` passed through, everything else escaped. `*` does
/// not match a leading dot. No brace expansion.
pub struct GlobMatcher { re: regex::Regex }

impl GlobMatcher {
    /// `Err` carries a message naming the offending construct, suitable for the model.
    pub fn compile(pattern: &str) -> Result<Self, String>;
    pub fn is_match(&self, relative_path: &str) -> bool;
}

/// A NUL byte in the first `BINARY_SNIFF_BYTES` means "binary". Shared with `read`/`grep`.
pub fn looks_binary(prefix: &[u8]) -> bool;
```

`src/tools/glob.rs`:

```rust
/// `glob` (spec §8.6): file paths matching a pattern, lexicographically sorted.
pub struct Glob;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args { pattern: String, path: Option<String> }
```

### Tests (inline)

*matcher* (pure, no filesystem): `src/**/*.rs` matches `src/a.rs` and `src/a/b/c.rs`, not
`tests/a.rs` and not `src/a.md`; `*.rs` matches `a.rs` but not `src/a.rs`; `?.rs` matches
`a.rs` not `ab.rs`; `[ab].rs` matches `a.rs` and `b.rs` not `c.rs`; `*` does not match
`.hidden`; `**/.hidden` does; regex metacharacters in a literal segment are escaped
(`a+b.rs` matches the file literally named `a+b.rs`, not `aab.rs`); `{a,b}.rs` returns
`Err` naming brace expansion.

*walker* (against `TempDir`): nested files come back sorted and relative; `.git/config` is
never returned; a symlinked directory is not descended (and a symlink cycle therefore
terminates); an unreadable directory lands in `unreadable` while its siblings still appear.

*glob*: `src/**/*.rs` over a fixture tree returns the expected paths, sorted, followed by
`[N matches]`; no match → `[no files match … under …]`; directories are never returned;
`path` argument scopes the search; an invalid pattern → `Err(invalid_args)`; two consecutive
runs produce byte-identical output.

*fault injection*: `FailingFs` `ReadDir(root, PermissionDenied)` → `Err(failed)` naming the
root (an unreadable *root* is a failure; an unreadable *subdirectory* is not).

*renderers*: `render_call` → `glob src/**/*.rs`; malformed args do not panic.

### Acceptance criteria

- `cargo test -p hephaestus-tools` and `python3 scripts/check_boundaries.py` both green, the
  latter **with the map edit in this same commit** — a commit where the manifest and the map
  disagree must never exist.
- The crate contains exactly one glob-matching implementation and one regex engine.
- The walker's output is deterministic: asserted, not assumed.

---

## Task 4: `grep`

**Files:** `crates/tools/src/tools/grep.rs`, `src/tools/mod.rs`, `crates/tools/src/tools/read.rs`
(dedup only — Task 3 review carry-forward M9: `read.rs` still defines a private
`BINARY_SNIFF_BYTES` and inlines its own NUL check; this task points it at
`walk::{BINARY_SNIFF_BYTES, looks_binary}` instead, so the crate has exactly one binary sniff,
which is what `walk.rs`'s own "one number" doc comment already claims. No behavior change is
intended — `read`'s sniff semantics must stay identical before and after. If `walk::looks_binary`
and `read`'s inline check disagree on any input, that is a plan defect to report, not a judgment
call to resolve by picking one).

### API

```rust
/// `grep` (spec §8.5): line-oriented regex search over a tree.
pub struct Grep;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    case_insensitive: Option<bool>,   // default false
    mode: Option<Mode>,               // default Content
    context: Option<u32>,             // default 0
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode { Content, Files, Count }
```

Output formats (GNU grep's, because that is what the training data looks like):
`path:line:text` for a match, `path-line-text` for a context line, `--` between non-adjacent
groups, one path per line in `Files`, `path:N` in `Count`. A `[skipped N binary files]` note
only when `N > 0`; `[no matches for "…" under …]` when there are none.

`Grep` overrides `evicted_body` (spec §7): per-file match counts, clamped to
`budget.max_bytes`, then a `[narrow with path or glob, or use mode="files"]` line. The full
output's path and token count still appear in the notice — unlike `read`, the raw match list
exists nowhere else.

### Tests (inline, against `TempDir`)

Content mode returns `path:line:text` for each match, sorted by path then line; `context: 2`
emits `path-line-text` neighbours and `--` between non-adjacent groups; `files` mode returns
paths only, once each; `count` mode returns `path:N`; `case_insensitive` changes the result
set; `glob` narrows it; `path` pointing at a single **file** works (not just directories);
binary files are skipped and counted; `.git` is never searched; no matches produces the note
and not an empty string; an invalid pattern → `Err(invalid_args)` carrying the `regex` message;
a pattern with a lookahead (`(?=x)`) → `Err(invalid_args)` (proving the documented limitation
fails loudly rather than silently mismatching); two runs are byte-identical.

*eviction*: `evicted_body` over a 500-file result lists per-file counts, respects
`max_bytes`, ends with the narrowing advice, and names `evicted.path` and `evicted.tokens`.

*fault injection*: a file that errors on `read_file` mid-walk does not abort the search — it is
reported in a trailing note and the other files' matches are still returned. (Rationale worth a
comment: a search that dies on one unreadable file is useless in exactly the repositories where
search matters most.)

*renderers*: `render_call` → `grep "unwrap\(" in crates`; `render_result` reports the match
count from the body's own note in `files`/`count` mode and a line count otherwise; malformed
args do not panic.

### Acceptance criteria

- Green on `cargo test -p hephaestus-tools` and `check_boundaries.py`.
- No `head_limit`, no cap, no truncation anywhere in the tool (Global Constraint 3); the only
  size management is `evicted_body`, which runs when `core` asks.
- `grep` shares Task 3's `Walker`, `GlobMatcher`, and `looks_binary` — no second walk, no
  second matcher, no second binary sniff.

---

## Task 5: `bash` and `LocalExecOperations`

**Files:** `crates/tools/src/ops/local.rs`, `src/tools/bash.rs`, `src/tools/mod.rs`.

### API

```rust
/// Local process execution. Resolves the shell once, at construction, rather than looking it
/// up on `PATH` at call time (a `PATH`-injection footgun codex answers the same way).
pub struct LocalExecOperations { shell: PathBuf }

impl LocalExecOperations {
    /// `/bin/bash`. `Err` if it is missing — loud, not a silent fallback to `/bin/sh`, whose
    /// grammar would then disagree with `core`'s tree-sitter-bash policy parser
    /// (design.md 3.5, spec §8.4 and Open Question Q1).
    pub fn new() -> io::Result<Self>;
    /// For tests and for a future configured shell.
    pub fn with_shell(shell: PathBuf) -> io::Result<Self>;
}

impl ExecOperations for LocalExecOperations {
    /// Spawns `<shell> --noprofile --norc -c <command>` with `current_dir(req.cwd)` and
    /// `req.env`, drains stdout and stderr on TWO reader threads, and enforces
    /// `req.timeout`.
    ///
    /// The two threads are not optional: reading one pipe to EOF before the other deadlocks
    /// as soon as the unread pipe's buffer fills — the classic way a `cargo build` hangs a
    /// harness forever.
    ///
    /// On timeout: kill the child, join the readers, return `ExecStatus::TimedOut` WITH the
    /// output captured so far. Descendants are not killed — `#![forbid(unsafe_code)]` rules
    /// out process groups and the sandbox owns process containment (spec §6).
    fn run(&self, req: ExecRequest<'_>) -> io::Result<ExecOutcome>;
}

/// `bash` (spec §8.4).
pub struct Bash;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Args { command: String }
```

Body assembly: stdout verbatim; `[stderr]` + stderr when non-empty; `[exit N]` when the code is
non-zero; `[killed by signal N]` when signalled; `[no output; exit 0]` when a successful
command printed nothing. The command is **not** echoed (it is already in the tool-use block;
`render_call` shows it to the human). Timeout → `Err(ToolFailure::timed_out(..))` whose message
states the limit and then carries the partial output.

Never uses `ctx.fs`. Never inspects, parses, or classifies `command` (design.md 3.5).

### Tests (inline; POSIX `sh` syntax only, even though the executor is bash)

`printf 'a\nb\n'` → body is exactly `a\nb\n`; `printf 'e\n' >&2` → body has `[stderr]` then
`e`; `exit 3` → `Ok` with `[exit 3]` **and the outcome is `ToolOutcome::Ok`** (the deliberate
choice from spec §8.4 — the test name says why); `true` → `[no output; exit 0]`; `pwd` prints
the `TempDir` path (cwd honoured); `EnvSpec::Exact` with one variable makes `printf '%s' "$FOO"`
print it and `$HOME` empty (hermetic env); `kill -9 $$` → `[killed by signal 9]`.

*timeout*: `sleep 5` with a 200 ms `exec_timeout` returns `Err`, `class() == Timeout`, in well
under a second, and the message contains the partial output printed before the sleep
(`printf 'started\n'; sleep 5`). The 200 ms is a test constant with a comment saying so — it is
not a harness budget (Global Constraint 8).

*pipe pressure*: a command emitting ~2 MB (`i=0; while [ $i -lt 20000 ]; do printf '%s\n'
0123456789...; i=$((i+1)); done`) completes and returns all of it — the regression test for the
single-threaded-drain deadlock, and the demonstration that the tool does not cap its output.

*spawn failure*: `with_shell("/nonexistent/sh")` → `LocalExecOperations::new`-style `Err`;
a missing `cwd` → `Err(failed)`.

*renderers*: `render_call` on `{"command":"cargo test -q"}` → `bash $ cargo test -q`, and a
multi-line command renders as its first line plus `…`; `render_result` reports the exit note or
a line count; malformed args do not panic.

### Acceptance criteria

- Green on `cargo test -p hephaestus-tools` and `check_boundaries.py`; the suite gains no
  sleeps beyond the single timeout test and stays under a couple of seconds.
- No allowlist, denylist, or command inspection of any kind — grep the file for `rm`, `sudo`,
  `dangerous`: zero hits.
- No timeout constant in the crate: the only `Duration` is `ctx.exec_timeout`, supplied by the
  caller (tests supply their own).
- Not one `unsafe` block, and no `libc`.

---

## Task 6: The catalog, the prompt section, and the crate-wide invariants

**Files:** `crates/tools/src/lib.rs`, `src/catalog.rs`, `crates/tools/tests/catalog_snapshot.rs`,
`crates/tools/tests/catalog.snapshot.txt`.

### Goal

Assemble the six into the thing `core` actually consumes, and turn the properties this crate
claims into tests that run over all of them at once. Six invariant tests beat six hand-written
per-tool checks: a seventh tool inherits them for free, and a violation is caught by a test
whose name says which rule broke.

### API

```rust
/// The six, in design.md 3.3's order: read, write, edit, bash, grep, glob. Order is part of
/// the cache prefix (design.md 2.7) and is asserted by the snapshot test.
pub fn catalog() -> Vec<Box<dyn Tool>>;

/// `Preamble.tools` as `events` wants it.
pub fn snapshots(tools: &[Box<dyn Tool>]) -> Vec<hephaestus_events::ToolSchemaSnapshot>;

/// The tool section of the system prompt: a fixed heading plus each tool's `prompt_snippet`,
/// in catalog order, and no text of its own. Removing a tool removes exactly its lines.
pub fn prompt_section(tools: &[Box<dyn Tool>]) -> String;

/// Look a tool up by name. `core` dispatches with this; returns `None` for an unknown name so
/// the orchestrator can emit its own paired error result.
pub fn find<'a>(tools: &'a [Box<dyn Tool>], name: &str) -> Option<&'a dyn Tool>;
```

### Tests

**Inline, over `catalog()` — each is one loop, and each names the rule it protects:**

1. `schemas_are_closed_objects`: every schema is `{"type":"object", …}` with
   `additionalProperties: false`, `required` ⊆ `properties`, and every property carrying a
   non-empty `description`.
2. `schemas_are_stable`: two calls to each `input_schema()` serialize identically.
3. `names_are_unique_and_the_expected_six`: exactly `["read","write","edit","bash","grep",
   "glob"]`, in that order (design.md 3.3 — a seventh tool must edit this test and the spec).
4. `descriptions_name_their_defaults`: every optional property whose tool has a default has
   the default's value in its `description` string (spec §4).
5. `renderers_never_panic`: every tool × a fixed list of malformed arguments
   (`null`, `[]`, `{}`, `{"path":42}`, `{"unknown":"x"}`, a deeply nested object) × every
   `ResultView` variant → returns a non-empty `String`.
6. `prompt_section_is_assembly_only`: `prompt_section` over any subset contains each member's
   snippet and nothing attributable to a non-member; over the empty slice it is the heading or
   empty, never stray guidance.
7. `no_tool_touches_a_path_it_was_not_given`: for each path-taking tool, run it against a
   recording `FsOperations` and assert every path it opened is `resolve(cwd, arg)` or lies
   beneath it (spec §6's stated guarantee, which `core`'s pre-dispatch check depends on).

**`tests/catalog_snapshot.rs`** compares `serde_json::to_string_pretty(&snapshots(&catalog()))`
plus `prompt_section(&catalog())` against the committed `catalog.snapshot.txt`. On mismatch it
fails with, verbatim:

> the tool catalog changed — this invalidates the prompt-cache prefix for every existing
> session (design.md 2.7, `CacheBreakReason::ToolCatalogChanged`). If the change is intended,
> update `crates/tools/tests/catalog.snapshot.txt` in the same commit.

The guard exists so the change is *reviewed*, not prevented — the same discipline as `events`'
surface census and `check_boundaries.py`'s `ALLOWED` map.

### Acceptance criteria

- `cargo test -p hephaestus-tools` and `python3 scripts/check_boundaries.py` green.
- `catalog.snapshot.txt` is committed and human-readable; a reviewer can read the whole
  model-facing surface of this crate — six descriptions, six schemas, six prompt snippets — in
  one file.
- `lib.rs` re-exports `Tool`, `ToolContext`, `ToolFailure`, `ResultView`, `outcome`, `view`,
  `Eviction`, `PreviewBudget`, `FsOperations`, `ExecOperations`, `LocalFsOperations`,
  `LocalExecOperations`, `resolve`, `display_path`, `catalog`, `snapshots`, `prompt_section`,
  `find` — the complete surface `core` needs, with nothing internal leaking.
- The crate's public docs state, in one place, the three seams `core` must implement against:
  `outcome()` for the event mapping, the seven-step eviction sequence (spec §7), and
  `resolve()` as the basis of any containment check.

---

## After Task 6

`tools` is complete and unused: nothing calls `catalog()` until `core` lands. That is
deliberate — the same shape as `events` before `server`. The first consumer's brief inherits
three obligations from this crate, all of them written down rather than implied:

1. **The orchestrator owns policy** (design.md 2.5): approval, the parsed-bash allowlist (3.5),
   path containment on top of `resolve()`, and the sandboxed `ExecOperations` implementation.
2. **The eviction sequence** (spec §7) is core's to run — including the threshold, the eviction
   directory, the token count, and the `Supersede` append.
3. **The timeout** handed to `ToolContext::exec_timeout` is core's constant and carries the
   incident comment AGENTS.md requires.

Two v1 gaps are recorded rather than hidden: a timed-out command's descendants survive (spec
§6), and `grep`/`glob` do not read `.gitignore` (spec §5.2, an experiment stub).
