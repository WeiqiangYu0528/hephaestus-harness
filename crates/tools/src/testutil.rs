//! Test-only helpers shared by every tool's test module (spec §10). Not part of the public
//! API: this module is private and only reachable as `crate::testutil` from within the crate.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use crate::mcp::{CallOutcome, McpOperations, NoMcpServers, Roster};
use crate::ops::{DirEntry, ExecOperations, ExecOutcome, ExecRequest, FileMeta, FsOperations};
use crate::tool::ToolContext;
use crate::user::{AskOutcome, NoUser, Question, UserOperations};
use crate::web::{NoWeb, SearchOutcome, WebOperations, WebOutcome};

/// Temporary directory under `std::env::temp_dir()`, named from the pid and an atomic
/// counter, recursively deleted on `Drop`. Not `tempfile` — see spec §10.
pub(crate) struct TempDir {
    path: PathBuf,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    pub(crate) fn new(label: &str) -> Self {
        let pid = std::process::id();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hephaestus-tools-{label}-{pid}-{n}"));
        std::fs::create_dir_all(&path).expect("create TempDir");
        TempDir { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Creates parent directories, writes the file, returns its absolute path.
    pub(crate) fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create TempDir fixture parent");
        }
        std::fs::write(&full, contents).expect("write TempDir fixture");
        full
    }

    /// Creates parent directories and a FIFO (named pipe) at `rel` via the `mkfifo` command,
    /// returns its absolute path. `std::fs` has no FIFO constructor, so this shells out —
    /// `std::process::Command` lives here rather than in a tool's own test module because
    /// `testutil.rs` is one of the two files this crate's grep-checkable acceptance criterion
    /// exempts from the "no `std::fs`/`std::process` outside `ops/local.rs`" rule (Global
    /// Constraint 4; lib.rs:9-12). Unix-only, like the rest of this crate.
    pub(crate) fn mkfifo(&self, rel: &str) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).expect("create TempDir fixture parent");
        }
        let status = std::process::Command::new("mkfifo")
            .arg(&full)
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed");
        full
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Which operation, on which path, should fail — and how.
///
/// `Write` and `ReadDir` have no caller yet: `read` (Task 1) needs `ReadFile` and `Stat`. They
/// exist now because this module is "shared by every later task" (spec §10) and `write` and
/// directory-walking tools need them next; `#[allow(dead_code)]` on those two variants keeps
/// this file from churning every time a task starts using one.
pub(crate) enum FailOn {
    /// Fail `read_file` on this path.
    ReadFile(PathBuf, io::ErrorKind),
    /// Fail `write_file_atomic` on this path.
    #[allow(dead_code)]
    Write(PathBuf, io::ErrorKind),
    /// Fail `read_dir` on this path.
    #[allow(dead_code)]
    ReadDir(PathBuf, io::ErrorKind),
    /// Fail `stat` on this path.
    Stat(PathBuf, io::ErrorKind),
}

/// Wraps another `FsOperations` and returns a configured error for one operation on one
/// path. The fault-injection seam Global Constraint 4 requires.
pub(crate) struct FailingFs<'a> {
    inner: &'a dyn FsOperations,
    fail: FailOn,
}

impl<'a> FailingFs<'a> {
    pub(crate) fn new(inner: &'a dyn FsOperations, fail: FailOn) -> Self {
        FailingFs { inner, fail }
    }
}

impl FsOperations for FailingFs<'_> {
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let FailOn::ReadFile(p, kind) = &self.fail
            && p.as_path() == path
        {
            return Err(io::Error::new(
                *kind,
                format!("injected failure reading {}", p.display()),
            ));
        }
        self.inner.read_file(path)
    }

    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if let FailOn::Write(p, kind) = &self.fail
            && p.as_path() == path
        {
            return Err(io::Error::new(
                *kind,
                format!("injected failure writing {}", p.display()),
            ));
        }
        self.inner.write_file_atomic(path, bytes)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.inner.create_dir_all(path)
    }

    fn stat(&self, path: &Path) -> io::Result<FileMeta> {
        if let FailOn::Stat(p, kind) = &self.fail
            && p.as_path() == path
        {
            return Err(io::Error::new(
                *kind,
                format!("injected failure stat {}", p.display()),
            ));
        }
        self.inner.stat(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        if let FailOn::ReadDir(p, kind) = &self.fail
            && p.as_path() == path
        {
            return Err(io::Error::new(
                *kind,
                format!("injected failure read_dir {}", p.display()),
            ));
        }
        self.inner.read_dir(path)
    }
}

/// `ExecOperations` that always errors. Lets tasks 1-4 build a `ToolContext` without the
/// exec implementation, which lands in Task 5.
pub(crate) struct NoExec;

impl ExecOperations for NoExec {
    fn run(&self, _req: ExecRequest<'_>) -> io::Result<ExecOutcome> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "NoExec: exec lands in Task 5",
        ))
    }
}

static NO_EXEC: NoExec = NoExec;
static NO_MCP: NoMcpServers = NoMcpServers;
static NO_WEB: NoWeb = NoWeb;
static NO_USER: NoUser = NoUser;

/// `ToolContext` over a `TempDir` with `LocalFsOperations`, `NoExec`, `NoMcpServers`, `NoWeb`,
/// `NoUser` and a 1 s timeout.
pub(crate) fn ctx<'a>(cwd: &'a Path, fs: &'a dyn FsOperations) -> ToolContext<'a> {
    ToolContext {
        cwd,
        fs,
        exec: &NO_EXEC,
        exec_timeout: Duration::from_secs(1),
        mcp: &NO_MCP,
        web: &NO_WEB,
        user: &NO_USER,
    }
}

/// `ToolContext` over the given `fs`/`mcp` seams, `NoExec`, `NoWeb`, and a 1 s timeout — for a
/// tool (`mcp_search`, `mcp_call`) whose test suite drives `McpOperations` directly instead of
/// through the shipped `NoMcpServers` default. `cwd` is `std::env::temp_dir()`: neither proxy
/// tool ever reads it (mcp-plan.md Task 9 — the seam is `ctx.mcp`, never `ctx.fs`), so a real
/// per-test `TempDir` would be ceremony this helper does not need.
pub(crate) fn ctx_with_mcp<'a>(
    fs: &'a dyn FsOperations,
    mcp: &'a dyn McpOperations,
) -> ToolContext<'a> {
    static CWD: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let cwd = CWD.get_or_init(std::env::temp_dir);
    ToolContext {
        cwd,
        fs,
        exec: &NO_EXEC,
        exec_timeout: Duration::from_secs(1),
        mcp,
        web: &NO_WEB,
        user: &NO_USER,
    }
}

/// `ToolContext` over the given `fs`/`web` seams, `NoExec`, `NoMcpServers`, and a 1 s timeout —
/// for the `webfetch` tool (webfetch-plan.md Task 9), whose test suite drives `WebOperations`
/// directly instead of through the shipped `NoWeb` default. `cwd` is `std::env::temp_dir()`:
/// `webfetch` never reads it (the seam is `ctx.web`, never `ctx.fs`), so a real per-test
/// `TempDir` would be ceremony this helper does not need — `ctx_with_mcp`'s own reasoning.
pub(crate) fn ctx_with_web<'a>(
    fs: &'a dyn FsOperations,
    web: &'a dyn WebOperations,
) -> ToolContext<'a> {
    static CWD: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let cwd = CWD.get_or_init(std::env::temp_dir);
    ToolContext {
        cwd,
        fs,
        exec: &NO_EXEC,
        exec_timeout: Duration::from_secs(1),
        mcp: &NO_MCP,
        web,
        user: &NO_USER,
    }
}

/// `ToolContext` over the given `fs`/`user` seams, `NoExec`, `NoMcpServers`, `NoWeb`, and a 1 s
/// timeout — for the `ask_user` tool, whose test suite drives `UserOperations` directly instead of
/// through the shipped `NoUser` default. `cwd` is `std::env::temp_dir()` for `ctx_with_mcp`'s
/// reason: `ask_user` never reads it (its one seam is `ctx.user`).
pub(crate) fn ctx_with_user<'a>(
    fs: &'a dyn FsOperations,
    user: &'a dyn UserOperations,
) -> ToolContext<'a> {
    static CWD: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let cwd = CWD.get_or_init(std::env::temp_dir);
    ToolContext {
        cwd,
        fs,
        exec: &NO_EXEC,
        exec_timeout: Duration::from_secs(1),
        mcp: &NO_MCP,
        web: &NO_WEB,
        user,
    }
}

/// `FsOperations` that records every `(method, path)` pair it is handed, in call order, then
/// delegates to a real `LocalFsOperations` backend. Spec §10's path-guarantee tests use this
/// to assert a tool hands the seam exactly `resolve(cwd, arg)` — no extra normalization, no
/// different path on a later call. Recording the method name alongside the path (rather than
/// just the path) makes an assertion like `[("stat", p), ("read_file", p)]` self-describing:
/// the test reads as which calls happened, not just how many paths were seen.
pub(crate) struct RecordingFs {
    inner: crate::ops::local::LocalFsOperations,
    calls: std::sync::Mutex<Vec<(&'static str, PathBuf)>>,
}

impl RecordingFs {
    pub(crate) fn new() -> Self {
        RecordingFs {
            inner: crate::ops::local::LocalFsOperations,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Every `(method, path)` pair handed to the seam, in call order.
    pub(crate) fn recorded_calls(&self) -> Vec<(&'static str, PathBuf)> {
        self.calls
            .lock()
            .expect("RecordingFs mutex poisoned")
            .clone()
    }

    fn record(&self, method: &'static str, path: &Path) {
        self.calls
            .lock()
            .expect("RecordingFs mutex poisoned")
            .push((method, path.to_path_buf()));
    }
}

impl FsOperations for RecordingFs {
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.record("read_file", path);
        self.inner.read_file(path)
    }

    fn write_file_atomic(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        self.record("write_file_atomic", path);
        self.inner.write_file_atomic(path, bytes)
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        self.record("create_dir_all", path);
        self.inner.create_dir_all(path)
    }

    fn stat(&self, path: &Path) -> io::Result<FileMeta> {
        self.record("stat", path);
        self.inner.stat(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.record("read_dir", path);
        self.inner.read_dir(path)
    }
}

/// `McpOperations` that records every `roster`/`call` invocation, in call order, and answers
/// each with a caller-configured response — beside `RecordingFs`. Lets an `mcp_search`/
/// `mcp_call` test (mcp-plan.md Task 9) assert exactly what the tool asked the seam for,
/// without a real transport.
pub(crate) struct RecordingMcp {
    roster: Roster,
    call_outcome: CallOutcome,
    roster_calls: std::sync::Mutex<Vec<Option<String>>>,
    call_calls: std::sync::Mutex<Vec<(String, String, serde_json::Value, Duration)>>,
}

impl RecordingMcp {
    /// A fake that answers every `roster` with `roster` and every `call` with `outcome`.
    pub(crate) fn new(roster: Roster, outcome: CallOutcome) -> Self {
        RecordingMcp {
            roster,
            call_outcome: outcome,
            roster_calls: std::sync::Mutex::new(Vec::new()),
            call_calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Every `filter` argument `roster` was called with, in call order.
    pub(crate) fn roster_calls(&self) -> Vec<Option<String>> {
        self.roster_calls
            .lock()
            .expect("RecordingMcp mutex poisoned")
            .clone()
    }

    /// Every `(server, tool, args, timeout)` tuple `call` was invoked with, in call order.
    pub(crate) fn call_calls(&self) -> Vec<(String, String, serde_json::Value, Duration)> {
        self.call_calls
            .lock()
            .expect("RecordingMcp mutex poisoned")
            .clone()
    }
}

impl McpOperations for RecordingMcp {
    fn roster(&self, filter: Option<&str>) -> Roster {
        self.roster_calls
            .lock()
            .expect("RecordingMcp mutex poisoned")
            .push(filter.map(str::to_string));
        self.roster.clone()
    }

    fn call(
        &self,
        server: &str,
        tool: &str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> CallOutcome {
        self.call_calls
            .lock()
            .expect("RecordingMcp mutex poisoned")
            .push((server.to_string(), tool.to_string(), args, timeout));
        self.call_outcome.clone()
    }
}

/// `WebOperations` that records every `fetch` invocation's `(url, max_text_bytes)` and every
/// `search` invocation's `(query, max_results)`, each in call order, and answers each kind with a
/// caller-configured outcome — beside `RecordingMcp`. Lets a `webfetch` or `websearch` test
/// (webfetch-plan.md Task 9) assert exactly what the tool asked the seam for, and drive every
/// outcome the tool must word, without a network. The two logs are separate.
pub(crate) struct RecordingWeb {
    outcome: WebOutcome,
    search_outcome: SearchOutcome,
    fetch_calls: std::sync::Mutex<Vec<(String, usize)>>,
    search_calls: std::sync::Mutex<Vec<(String, usize)>>,
}

impl RecordingWeb {
    /// A fake that answers every `fetch` with `outcome`, and every `search` with
    /// [`SearchOutcome::NotConfigured`] until [`Self::with_search`] says otherwise.
    pub(crate) fn new(outcome: WebOutcome) -> Self {
        RecordingWeb {
            outcome,
            search_outcome: SearchOutcome::NotConfigured,
            fetch_calls: std::sync::Mutex::new(Vec::new()),
            search_calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// The same fake, answering every `search` with `outcome`.
    pub(crate) fn with_search(mut self, outcome: SearchOutcome) -> Self {
        self.search_outcome = outcome;
        self
    }

    /// Every `(url, max_text_bytes)` pair `fetch` was invoked with, in call order.
    pub(crate) fn fetch_calls(&self) -> Vec<(String, usize)> {
        self.fetch_calls
            .lock()
            .expect("RecordingWeb mutex poisoned")
            .clone()
    }

    /// Every `(query, max_results)` pair `search` was invoked with, in call order.
    pub(crate) fn search_calls(&self) -> Vec<(String, usize)> {
        self.search_calls
            .lock()
            .expect("RecordingWeb mutex poisoned")
            .clone()
    }
}

impl WebOperations for RecordingWeb {
    fn fetch(&self, url: &str, max_text_bytes: usize) -> WebOutcome {
        self.fetch_calls
            .lock()
            .expect("RecordingWeb mutex poisoned")
            .push((url.to_string(), max_text_bytes));
        self.outcome.clone()
    }

    fn search(&self, query: &str, max_results: usize) -> SearchOutcome {
        self.search_calls
            .lock()
            .expect("RecordingWeb mutex poisoned")
            .push((query.to_string(), max_results));
        self.search_outcome.clone()
    }
}

/// `UserOperations` that records every `ask` invocation's questions, in call order, and answers
/// each with a caller-configured outcome — beside `RecordingWeb`. Lets an `ask_user` test assert
/// exactly what the tool put to the seam, and drive every outcome the tool must word, without a
/// human.
pub(crate) struct RecordingUser {
    outcome: AskOutcome,
    calls: std::sync::Mutex<Vec<Vec<Question>>>,
}

impl RecordingUser {
    /// A fake that answers every `ask` with `outcome`.
    pub(crate) fn new(outcome: AskOutcome) -> Self {
        RecordingUser {
            outcome,
            calls: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Every question list `ask` was invoked with, in call order.
    pub(crate) fn calls(&self) -> Vec<Vec<Question>> {
        self.calls
            .lock()
            .expect("RecordingUser mutex poisoned")
            .clone()
    }
}

impl UserOperations for RecordingUser {
    fn ask(&self, questions: &[Question]) -> AskOutcome {
        self.calls
            .lock()
            .expect("RecordingUser mutex poisoned")
            .push(questions.to_vec());
        self.outcome.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::ServerEntry;
    use crate::ops::local::LocalFsOperations;
    use crate::web::WebRefusal;

    #[test]
    fn temp_dir_write_creates_parents_and_is_readable() {
        let dir = TempDir::new("testutil-write");
        let path = dir.write("nested/a.txt", "hi");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hi");
        assert!(path.starts_with(dir.path()));
    }

    #[test]
    fn temp_dir_removes_itself_on_drop() {
        let path = {
            let dir = TempDir::new("testutil-drop");
            dir.path().to_path_buf()
        };
        assert!(!path.exists());
    }

    #[test]
    fn failing_fs_injects_configured_error_only_for_matching_path() {
        let dir = TempDir::new("testutil-failing-fs");
        let target = dir.write("a.txt", "content");
        let other = dir.write("b.txt", "content");
        let local = LocalFsOperations;
        let failing = FailingFs::new(
            &local,
            FailOn::ReadFile(target.clone(), io::ErrorKind::PermissionDenied),
        );

        let err = failing.read_file(&target).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        // A different path is untouched — the fake only fails the one path it was told to.
        assert!(failing.read_file(&other).is_ok());
    }

    #[test]
    fn recording_fs_records_calls_in_call_order_and_delegates() {
        let dir = TempDir::new("testutil-recording-fs");
        let path = dir.write("a.txt", "hi");
        let recording = RecordingFs::new();

        let out = recording.read_file(&path).unwrap();
        assert_eq!(out, b"hi");

        let stat = recording.stat(&path).unwrap();
        assert_eq!(stat.len, 2);

        assert_eq!(
            recording.recorded_calls(),
            vec![("read_file", path.clone()), ("stat", path)]
        );
    }

    #[test]
    fn temp_dir_mkfifo_creates_a_fifo_at_the_given_relative_path() {
        let dir = TempDir::new("testutil-mkfifo");
        let path = dir.mkfifo("sub/myfifo");

        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(
            std::os::unix::fs::FileTypeExt::is_fifo(&meta.file_type()),
            "mkfifo should create a FIFO"
        );
        assert!(path.starts_with(dir.path()));
    }

    #[test]
    fn no_exec_always_errors() {
        let req = ExecRequest {
            command: "true",
            cwd: Path::new("/"),
            env: crate::ops::EnvSpec::Inherit,
            timeout: Duration::from_secs(1),
        };
        assert!(NoExec.run(req).is_err());
    }

    #[test]
    fn ctx_defaults_mcp_to_no_mcp_servers() {
        let dir = TempDir::new("testutil-ctx-mcp-default");
        let local = LocalFsOperations;
        let context = ctx(dir.path(), &local);

        assert_eq!(
            context.mcp.roster(None),
            Roster {
                servers: Vec::new()
            }
        );
    }

    #[test]
    fn recording_mcp_records_calls_in_order_and_returns_the_configured_response() {
        let roster = Roster {
            servers: vec![ServerEntry {
                name: "fixture".to_string(),
                status: hephaestus_events::McpStatus::NotConfigured,
                tools: Vec::new(),
            }],
        };
        let outcome = CallOutcome::Ok {
            content: "ok".to_string(),
            is_error: false,
        };
        let recording = RecordingMcp::new(roster.clone(), outcome.clone());

        assert_eq!(recording.roster(Some("q")), roster);
        assert_eq!(
            recording.call(
                "srv",
                "tool",
                serde_json::json!({"a": 1}),
                Duration::from_secs(2)
            ),
            outcome
        );

        assert_eq!(recording.roster_calls(), vec![Some("q".to_string())]);
        assert_eq!(
            recording.call_calls(),
            vec![(
                "srv".to_string(),
                "tool".to_string(),
                serde_json::json!({"a": 1}),
                Duration::from_secs(2)
            )]
        );
    }

    #[test]
    fn ctx_defaults_web_to_no_web() {
        let dir = TempDir::new("testutil-ctx-web-default");
        let local = LocalFsOperations;
        let context = ctx(dir.path(), &local);

        assert_eq!(
            context.web.fetch("https://example.com/", 40_000),
            WebOutcome::Refused(WebRefusal::NotConfigured)
        );
    }

    #[test]
    fn ctx_with_web_hands_the_tool_the_given_seam_and_defaults_mcp_to_no_mcp_servers() {
        let local = LocalFsOperations;
        let outcome = WebOutcome::Redirected {
            from: "https://a.test/".to_string(),
            to: "https://b.test/".to_string(),
            status: 301,
        };
        let recording = RecordingWeb::new(outcome.clone());
        let context = ctx_with_web(&local, &recording);

        assert_eq!(context.web.fetch("https://a.test/", 7), outcome);
        assert_eq!(
            recording.fetch_calls(),
            vec![("https://a.test/".to_string(), 7)]
        );
        // The other seam a `ToolContext` carries is still the shipped default.
        assert_eq!(
            context.mcp.roster(None),
            Roster {
                servers: Vec::new()
            }
        );
    }

    #[test]
    fn ctx_with_mcp_defaults_web_to_no_web() {
        let local = LocalFsOperations;
        let context = ctx_with_mcp(&local, &crate::mcp::NoMcpServers);

        assert_eq!(
            context.web.fetch("https://example.com/", 40_000),
            WebOutcome::Refused(WebRefusal::NotConfigured)
        );
    }

    #[test]
    fn recording_web_records_calls_in_order_and_returns_the_configured_outcome() {
        let outcome = WebOutcome::Refused(WebRefusal::InvalidUrl {
            reason: "no scheme".to_string(),
        });
        let recording = RecordingWeb::new(outcome.clone());

        assert_eq!(recording.fetch("first", 100), outcome);
        assert_eq!(recording.fetch("second", usize::MAX), outcome);

        assert_eq!(
            recording.fetch_calls(),
            vec![
                ("first".to_string(), 100),
                ("second".to_string(), usize::MAX)
            ]
        );
    }

    #[test]
    fn recording_web_search_defaults_to_not_configured_and_records_each_call() {
        let recording = RecordingWeb::new(WebOutcome::Refused(WebRefusal::NotConfigured));

        assert_eq!(recording.search("first", 5), SearchOutcome::NotConfigured);
        assert_eq!(
            recording.search("second", usize::MAX),
            SearchOutcome::NotConfigured
        );

        assert_eq!(
            recording.search_calls(),
            vec![("first".to_string(), 5), ("second".to_string(), usize::MAX)]
        );
        assert!(
            recording.fetch_calls().is_empty(),
            "a search is not a fetch: the two logs are separate"
        );
    }

    #[test]
    fn recording_web_search_answers_the_configured_outcome_and_fetch_is_unchanged() {
        let search = SearchOutcome::Status {
            provider: "Tavily".to_string(),
            status: 432,
            detail: "plan limit".to_string(),
        };
        let fetch = WebOutcome::Refused(WebRefusal::InvalidUrl {
            reason: "no scheme".to_string(),
        });
        let recording = RecordingWeb::new(fetch.clone()).with_search(search.clone());

        assert_eq!(recording.search("q", 3), search);
        assert_eq!(recording.fetch("u", 7), fetch);
        assert_eq!(recording.search_calls(), vec![("q".to_string(), 3)]);
        assert_eq!(recording.fetch_calls(), vec![("u".to_string(), 7)]);
    }
}
