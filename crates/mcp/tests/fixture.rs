//! Blackbox tests for `crates/mcp/examples/fixture_server.rs` (mcp-plan.md Task 1). Spawns the
//! compiled example as a real child process over real pipes and drives it with hand-written
//! JSON-RPC lines — the same "locate-or-build the example, then talk to it over a real
//! transport" style `crates/gateway/tests/scripted_daemon.rs` uses for
//! `crates/gateway/examples/scripted_daemon.rs`, copied here rather than shared (no shared test
//! crate exists, and `EXTERNAL["mcp"]` admits no test-harness crate like `assert_cmd` to build
//! one with).
//!
//! Every wait below is bounded — a short `recv_timeout` on a channel fed by a dedicated reader
//! thread per pipe, never a blocking read with no deadline — so a genuine hang (the `--hang`
//! test's whole point) fails this suite loudly and quickly instead of hanging `cargo test`.
//! Every spawned child is killed and `wait()`ed (reaped) before its test returns, so no test
//! here can leave a zombie behind even when it asserts the child never answers.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{Value, json};

// =========================================================================================
// Locating and building the example binary once per test process (the same "locate-or-build"
// shape `crates/gateway/tests/scripted_daemon.rs`'s own `ensure_example_is_built` /
// `example_binary_path` pair uses for `scripted_daemon`, adapted to this crate's package name
// and example name).
//
// One deliberate departure from that pair's shape: `cargo nextest run` runs every `#[test]` in
// its OWN process (nextest's whole isolation model), so an unconditional `cargo build --example`
// inside `ensure_example_is_built` would re-invoke `cargo` once PER TEST rather than once per
// `cargo test` binary — ten near-simultaneous nested `cargo build` invocations all racing for
// the same package-cache/build-directory lock, observed directly while running this suite
// alongside several sibling agents' own concurrent builds. The fix is the cheap fs check below:
// only pay for a `cargo build` invocation (and its lock wait) when the binary is not already
// where cargo would put it — Global Constraint 23 asks for "fails loudly when absent", not
// "rebuilds unconditionally on every process", and a stale binary from a mid-task source edit is
// exactly what `cargo build`'s own up-to-date check exists to catch on the next occasion this
// function DOES need to invoke it.
// =========================================================================================

fn build_example() {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(cargo)
        .args([
            "build",
            "--example",
            "fixture_server",
            "-p",
            "hephaestus-mcp",
        ])
        .status()
        .expect("cargo build --example fixture_server must run");
    assert!(
        status.success(),
        "cargo build --example fixture_server failed"
    );
}

/// The just-built example's own path, derived from this test binary's own path — mirrors the
/// well-known `deps/<binary>` <-> `examples/<name>` sibling layout `cargo` produces under one
/// target directory. Global Constraint 23: a missing fixture binary must fail loudly, never be
/// skipped — `build_example`'s `assert!` above is that loud failure, not a silent `#[ignore]`,
/// and it is reached whenever this path does not already exist.
fn example_binary_path() -> PathBuf {
    let mut path = std::env::current_exe().expect("current_exe");
    path.pop(); // this test binary's own file name
    if path.ends_with("deps") {
        path.pop();
    }
    path.push("examples");
    path.push("fixture_server");
    if !path.is_file() {
        build_example();
    }
    assert!(
        path.is_file(),
        "fixture_server example must exist at {path:?} after building it"
    );
    path
}

/// Short enough that a genuine `--hang` fails fast; long enough that a healthy response
/// (including the multi-hundred-KB `--huge-list` one) is never mistaken for a hang on a loaded
/// CI runner.
///
/// PROVENANCE: NONE — an invented bound, flagged as such rather than dressed up. This is a test
/// timeout, not a product constant, so it carries no `PROVENANCE:` comment in `constants.rs`
/// (that file does not exist until Task 7); it is flagged here instead, per the same discipline.
const IO_TIMEOUT: Duration = Duration::from_millis(2_000);

/// The window `--hang` must stay silent for before the test concludes it truly never answers.
/// Deliberately shorter than [`IO_TIMEOUT`] — this test's own claim is "no response arrives
/// quickly", not "no response arrives within two seconds".
const HANG_TIMEOUT: Duration = Duration::from_millis(300);

// =========================================================================================
// The harness: spawn the fixture, feed it lines, read its lines back with a bounded wait.
// =========================================================================================

struct Fixture {
    child: Child,
    stdin: ChildStdin,
    stdout_rx: Receiver<String>,
    stderr_rx: Receiver<String>,
}

impl Fixture {
    fn spawn(args: &[&str]) -> Self {
        Self::spawn_with_env(args, &[])
    }

    fn spawn_with_env(args: &[&str], envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(example_binary_path());
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in envs {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("fixture_server must spawn");

        let stdin = child.stdin.take().expect("stdin must be piped");
        let stdout = child.stdout.take().expect("stdout must be piped");
        let stderr = child.stderr.take().expect("stderr must be piped");

        // One reader thread per pipe, each draining unconditionally into a channel — the same
        // "never read one pipe to EOF before touching the other" shape `crates/vcs/src/git.rs`
        // uses for the product code this fixture exists to test against, applied here so the
        // TEST HARNESS itself cannot deadlock against `--huge-list` or `--chatty`.
        let (stdout_tx, stdout_rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                match line {
                    Ok(line) => {
                        if stdout_tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        let (stderr_tx, stderr_rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                match line {
                    Ok(line) => {
                        if stderr_tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Fixture {
            child,
            stdin,
            stdout_rx,
            stderr_rx,
        }
    }

    fn send(&mut self, value: &Value) {
        writeln!(
            self.stdin,
            "{}",
            serde_json::to_string(value).expect("request must serialize")
        )
        .expect("write to fixture stdin must succeed");
        self.stdin
            .flush()
            .expect("flush to fixture stdin must succeed");
    }

    fn recv_stdout_line(&self, timeout: Duration) -> Option<String> {
        self.stdout_rx.recv_timeout(timeout).ok()
    }

    fn recv_stderr_line(&self, timeout: Duration) -> Option<String> {
        self.stderr_rx.recv_timeout(timeout).ok()
    }

    /// `try_wait` -- polling, never blocking -- so a caller can assert "still alive" without
    /// risking the assertion itself hanging (mcp-plan.md Task 1's own required shape for the
    /// `--hang` test).
    fn still_running(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("try_wait must not error")
            .is_none()
    }

    /// Kill (if still alive) and `wait()` (reap) unconditionally. Every test below ends its
    /// fixture through this path so none can leave a zombie, including the ones that never
    /// receive a response at all.
    fn kill_and_reap(mut self) -> ExitStatus {
        let _ = self.child.kill();
        self.child.wait().expect("child must be reapable")
    }

    /// For the one test (`--die-mid-handshake`) whose whole claim is that the child exits ON
    /// ITS OWN, promptly, with no `kill()` needed. Still a `wait()` -- reaping either way -- but
    /// the process is expected to have already exited by the time this runs.
    fn wait_for_self_exit(mut self) -> ExitStatus {
        self.child.wait().expect("child must be reapable")
    }
}

fn initialize_request(id: i64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "clientInfo": { "name": "hephaestus-mcp-tests", "version": "0.0.0" },
            "capabilities": {}
        }
    })
}

fn initialized_notification() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
}

fn tools_list_request(id: i64) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" })
}

fn tools_call_request(id: i64, name: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": name, "arguments": arguments }
    })
}

fn tool_named<'a>(tools: &'a [Value], name: &str) -> Option<&'a Value> {
    tools
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
}

// =========================================================================================
// Tests
// =========================================================================================

#[test]
fn initialize_returns_valid_jsonrpc() {
    let mut fixture = Fixture::spawn(&[]);
    fixture.send(&initialize_request(1));

    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");

    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 1);
    assert!(response["result"]["protocolVersion"].is_string());
    assert!(response["result"]["serverInfo"]["name"].is_string());
    assert!(response["result"]["capabilities"]["tools"].is_object());

    fixture.kill_and_reap();
}

#[test]
fn default_fixture_serves_full_handshake_and_two_tools() {
    let mut fixture = Fixture::spawn(&[]);

    fixture.send(&initialize_request(1));
    fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must be answered");

    // A notification carries no id and gets no response, ever.
    fixture.send(&initialized_notification());
    assert!(
        fixture.recv_stdout_line(HANG_TIMEOUT).is_none(),
        "a notification must not produce a response"
    );

    fixture.send(&tools_list_request(2));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("tools/list must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    let tools = response["result"]["tools"]
        .as_array()
        .expect("tools must be an array")
        .clone();
    assert_eq!(
        tools.len(),
        2,
        "no --echo-env or --huge-list: exactly echo and add"
    );
    assert!(tool_named(&tools, "echo").is_some());
    assert!(tool_named(&tools, "add").is_some());

    fixture.send(&tools_call_request(3, "echo", json!({ "text": "hello" })));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("tools/call echo must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    assert_eq!(response["result"]["content"][0]["text"], "hello");
    assert_eq!(response["result"]["isError"], false);

    fixture.send(&tools_call_request(4, "add", json!({ "a": 2, "b": 3 })));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("tools/call add must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    assert_eq!(response["result"]["content"][0]["text"], "5");
    assert_eq!(response["result"]["isError"], false);

    fixture.kill_and_reap();
}

#[test]
fn hang_never_answers_and_leaves_no_zombie() {
    let mut fixture = Fixture::spawn(&["--hang"]);
    fixture.send(&initialize_request(1));

    assert!(
        fixture.recv_stdout_line(HANG_TIMEOUT).is_none(),
        "--hang must never write a response"
    );
    assert!(
        fixture.still_running(),
        "--hang must not have exited on its own"
    );

    // try_wait polling proved it alive above; kill and reap now (Task 1's own required shape).
    let status = fixture.kill_and_reap();
    assert!(!status.success(), "a killed process is not a success exit");
}

#[test]
fn die_mid_handshake_exits_after_reading_initialize() {
    let mut fixture = Fixture::spawn(&["--die-mid-handshake"]);
    fixture.send(&initialize_request(1));

    assert!(
        fixture.recv_stdout_line(HANG_TIMEOUT).is_none(),
        "--die-mid-handshake must never answer initialize"
    );

    let status = fixture.wait_for_self_exit();
    assert_eq!(
        status.code(),
        Some(1),
        "--die-mid-handshake must exit(1) of its own accord, not merely be killable"
    );
}

#[test]
fn garbage_writes_non_json() {
    let mut fixture = Fixture::spawn(&["--garbage"]);
    fixture.send(&initialize_request(1));

    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("--garbage still writes SOMETHING, just not JSON-RPC");
    assert!(
        serde_json::from_str::<Value>(&line).is_err(),
        "--garbage's output line must not parse as JSON, got: {line:?}"
    );

    fixture.kill_and_reap();
}

#[test]
fn huge_list_exceeds_pipe_buffer_and_is_captured_whole() {
    let mut fixture = Fixture::spawn(&["--huge-list"]);
    fixture.send(&initialize_request(1));
    fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must still be answered under --huge-list");
    fixture.send(&initialized_notification());

    fixture.send(&tools_list_request(2));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("--huge-list's tools/list must still arrive, whole, without hanging");

    const PIPE_BUFFER_FLOOR: usize = 64 * 1024;
    assert!(
        line.len() > PIPE_BUFFER_FLOOR,
        "--huge-list's response line must exceed one pipe buffer ({} bytes), got {} bytes",
        PIPE_BUFFER_FLOOR,
        line.len()
    );

    let response: Value =
        serde_json::from_str(&line).expect("response must be valid JSON despite its size");
    let tools = response["result"]["tools"]
        .as_array()
        .expect("tools must be an array");
    assert!(
        tools.len() > 2_000,
        "--huge-list must add thousands of filler tools, got {}",
        tools.len()
    );
    assert!(tool_named(tools, "echo").is_some());
    assert!(tool_named(tools, "add").is_some());

    fixture.kill_and_reap();
}

#[test]
fn mutate_schema_changes_only_the_second_tools_list() {
    let mut fixture = Fixture::spawn(&["--mutate-schema"]);
    fixture.send(&initialize_request(1));
    fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must be answered");
    fixture.send(&initialized_notification());

    fixture.send(&tools_list_request(2));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("first tools/list must be answered");
    let first: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    let first_tools = first["result"]["tools"].as_array().expect("tools array");
    let first_schema = tool_named(first_tools, "echo")
        .expect("echo must be present")
        .get("inputSchema")
        .cloned()
        .expect("echo must carry an inputSchema");

    fixture.send(&tools_list_request(3));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("second tools/list must be answered");
    let second: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    let second_tools = second["result"]["tools"].as_array().expect("tools array");
    let second_schema = tool_named(second_tools, "echo")
        .expect("echo must be present")
        .get("inputSchema")
        .cloned()
        .expect("echo must carry an inputSchema");

    assert_ne!(
        first_schema, second_schema,
        "--mutate-schema must change echo's inputSchema on the second tools/list"
    );
    assert!(
        first_schema["properties"]["shout"].is_null(),
        "the FIRST tools/list must not yet carry the mutated property"
    );
    assert!(
        !second_schema["properties"]["shout"].is_null(),
        "the SECOND tools/list must carry the mutated property"
    );

    fixture.kill_and_reap();
}

#[test]
fn chatty_writes_continuous_stderr_without_blocking_stdout() {
    let mut fixture = Fixture::spawn(&["--chatty"]);
    fixture.send(&initialize_request(1));

    // Stdout must still work while stderr chatter is ongoing -- proving stderr never blocks it.
    fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must be answered even while --chatty is writing to stderr");

    let deadline = std::time::Instant::now() + Duration::from_millis(400);
    let mut stderr_lines = 0usize;
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if fixture
            .recv_stderr_line(remaining.min(Duration::from_millis(50)))
            .is_some()
        {
            stderr_lines += 1;
        }
    }
    assert!(
        stderr_lines >= 2,
        "--chatty must write multiple stderr lines over a 400ms window, saw {stderr_lines}"
    );

    fixture.kill_and_reap();
}

#[test]
fn echo_env_tool_returns_process_environment() {
    let mut fixture =
        Fixture::spawn_with_env(&["--echo-env"], &[("FIXTURE_TEST_VAR", "fixture-value")]);

    fixture.send(&initialize_request(1));
    fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("initialize must be answered");
    fixture.send(&initialized_notification());

    fixture.send(&tools_list_request(2));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("tools/list must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    let tools = response["result"]["tools"].as_array().expect("tools array");
    assert!(
        tool_named(tools, "env").is_some(),
        "--echo-env must add an `env` tool to tools/list"
    );

    fixture.send(&tools_call_request(3, "env", json!({})));
    let line = fixture
        .recv_stdout_line(IO_TIMEOUT)
        .expect("tools/call env must be answered");
    let response: Value = serde_json::from_str(&line).expect("response must be valid JSON");
    let body = response["result"]["content"][0]["text"]
        .as_str()
        .expect("env tool's content must be a text block");
    let env: Value = serde_json::from_str(body).expect("env tool's text must itself be JSON");
    assert_eq!(
        env["FIXTURE_TEST_VAR"], "fixture-value",
        "the env tool must return this process's actual environment"
    );

    fixture.kill_and_reap();
}
