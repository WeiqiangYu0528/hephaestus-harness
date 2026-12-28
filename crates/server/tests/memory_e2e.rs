//! End-to-end proof of memory-plan.md Task 4: `Server::with_home_dir` injects the user's home
//! directory (memory.md §2.3's global root, `<home>/.config/hephaestus/` — never
//! `$HEPH_STATE_DIR`) into `finish_create_session`'s `session/create` preamble, via
//! `hephaestus_core::instructions::load_instructions`.
//!
//! Test (5), below, is memory-plan.md Task 5's own "Done" line: a hand-written
//! `.hephaestus/MEMORY.md` reaches the `Preamble` in an end-to-end `server` test, over the SAME
//! layered call `finish_create_session` now makes — `hephaestus_core::assemble_system_prompt_layered`
//! with a `PromptLayers { instructions, memory }` built from `load_instructions`/`read_memory`.
//!
//! Tests (6)-(8), below, are memory-plan.md Task 8's own three: a scripted-provider `memory`
//! tool call proving the frozen-snapshot claim (memory.md §5.3) as a passing test — the write
//! lands on disk, is invisible to `log/context` for the WRITING session, and reaches the NEXT
//! `session/create`'s `Preamble` — plus the non-git prompt-shape regression and the §3.4
//! re-read proof (a second `memory` call in the same turn sees the first call's write).
//!
//! Pure `Server::handle()` calls throughout — no real sockets or threads (the same
//! `Server::new`/`with_ingredients` bare-construction shape `diffs_e2e.rs` documents at its own
//! top, server-crate.md §6.4.6): `handle` is `(state, frame) -> Vec<ServerMessage>`, and nothing
//! in this file ever calls `std::thread::spawn` or opens a socket. `session/create` needs no
//! provider at all — it never touches `ingredients` — so every server here is the cheapest bare
//! construction, `Server::new`, with or without `.with_home_dir(..)` chained on.
//!
//! Global Constraint 6 (env reads confined to `cli`): every home directory here is a literal
//! temp-fixture `PathBuf` handed straight to `with_home_dir`, never a real `$HOME` read.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, Approver, CacheObservation, DenyingApprover, Policy, PrefixWitness, Provider,
    ProviderError, ProviderEvent, ProviderStream, RequestParams, SessionConfig, ShapedRequest,
    ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ContentBlock, Delta, DrainMode, Event, EventBody, JournalEvent, Seq, SessionId, StopReason,
    SurfaceEvent, ToolCallId, ToolCallRef, ToolOutcome, TurnEndReason,
};
use hephaestus_protocol::{
    ClientMessage, ContextView, JsonRpcVersion, Outcome, PROTOCOL_VERSION, Request, RequestId,
    Response, ServerMessage,
};
use hephaestus_server::{AgentIngredients, Server, SessionStore};

// ---------------------------------------------------------------------------------------
// Harness: a bare `Server` over an in-memory store — no ingredients, no controls, no IO
// beyond the filesystem reads `load_instructions` itself makes (mirrors `diffs_e2e.rs`'s own
// harness shape, trimmed to what `session/create` alone needs).
// ---------------------------------------------------------------------------------------

fn unique_temp_dir(tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "heph-memory-e2e-{tag}-{}-{nanos}-{count}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("create fixture dir");
    dir
}

fn bare_server() -> Server {
    Server::new(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
    )
}

fn msg(id: u64, request: Request) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    }
}

fn initialize_msg(id: u64) -> ClientMessage {
    msg(
        id,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "memory-e2e/0".to_string(),
        },
    )
}

/// The response of the LAST frame in `out` — `session/create` streams nothing to a caller with
/// no subscription, so this is ordinarily the only frame, but the check is the same
/// response-last discipline `diffs_e2e.rs::expect_response` holds throughout this crate.
fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().unwrap_or_else(|| panic!("no frames returned")) {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn create_session_at(server: &mut Server, id: u64, cwd: &Path) -> hephaestus_events::SessionId {
    let out: Vec<ServerMessage> = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "unused".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

/// Reads the whole log back over the ordinary protocol (`log/events`), like every other e2e
/// file in this crate — a black-box proof, never reaching into `Server`'s private `SessionStore`.
fn all_events(server: &mut Server, id: u64, session: &hephaestus_events::SessionId) -> Vec<Event> {
    let out = server.handle(msg(
        id,
        Request::GetEvents {
            session: session.clone(),
            from_seq: Seq(0),
            limit: 10_000,
            kinds: None,
        },
    ));
    match expect_response(&out) {
        Response::Events { events, .. } => events.clone(),
        other => panic!("expected Events, got {other:?}"),
    }
}

/// concurrent-turns-plan.md Task 6: `Response::TurnSubmitted` no longer carries `reason`
/// (concurrent-turns.md §2.2, §8.1) — every call site in this file that used to read it off
/// the response now reads the durable `TurnEnded` journal event instead, exactly as the
/// response's own docstring always said a client "that wants the detail" should.
fn last_turn_ended_reason(events: &[Event]) -> TurnEndReason {
    events
        .iter()
        .rev()
        .find_map(|e| match &e.body {
            EventBody::Journal(JournalEvent::TurnEnded { reason, .. }) => Some(*reason),
            _ => None,
        })
        .expect("TurnEnded was appended durably")
}

/// The one `Preamble`'s system prompt text — panics if none was appended, since every
/// `session/create` in this file authors exactly one (spec's own invariant: "Exactly one
/// `Preamble` per session").
fn preamble_prompt(events: &[Event]) -> String {
    events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::Preamble(preamble)) => {
                Some(preamble.system_prompt.0.clone())
            }
            _ => None,
        })
        .expect("session/create must author exactly one Preamble")
}

// ---------------------------------------------------------------------------------------
// (1) Regression: no home directory injected produces exactly today's prompt for a single
//     AGENTS.md cwd — compared against `read_project_instructions`, the pre-change function
//     `load_instructions` supersedes inside `finish_create_session` (still present in
//     `crates/core/src/prompt.rs` pending the core closeout's own wrapper-removal step).
// ---------------------------------------------------------------------------------------

#[test]
fn no_home_dir_produces_todays_prompt_for_a_single_agents_md_cwd() {
    let dir = unique_temp_dir("no-home");
    std::fs::write(dir.join("AGENTS.md"), "Follow the house style.\n").expect("write AGENTS.md");

    let mut server = bare_server();
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &dir);
    let events = all_events(&mut server, 3, &session);
    let prompt = preamble_prompt(&events);

    let expected_instructions =
        hephaestus_core::read_project_instructions(&hephaestus_core::LocalFsOperations, &dir);
    let expected = hephaestus_core::assemble_system_prompt(
        hephaestus_core::HARNESS_IDENTITY,
        expected_instructions.as_deref(),
        &hephaestus_core::catalog(),
    )
    .0;
    assert_eq!(
        prompt, expected,
        "a bare Server (no with_home_dir) must reproduce read_project_instructions's own output \
         byte-for-byte — a chain that changed today's single-file behaviour would be a \
         regression (Global Constraint 17)"
    );
    // Sanity: the file's own text actually made it into the prompt, not just an empty layer.
    assert!(prompt.contains("Follow the house style."));

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (2) `with_home_dir` pointed at a temp fixture with `.config/hephaestus/AGENTS.md` merges a
//     two-file layer, global file FIRST (memory.md §2.2's outermost-first ordering).
// ---------------------------------------------------------------------------------------

#[test]
fn with_home_dir_merges_global_and_project_instructions_global_first() {
    let home = unique_temp_dir("home-with-global");
    let global_dir = home.join(".config").join("hephaestus");
    std::fs::create_dir_all(&global_dir).expect("create global instructions dir");
    let global_path = global_dir.join("AGENTS.md");
    std::fs::write(&global_path, "Global house rules.\n").expect("write global AGENTS.md");

    let project = unique_temp_dir("home-with-global-project");
    let project_path = project.join("AGENTS.md");
    std::fs::write(&project_path, "Project-specific rules.\n").expect("write project AGENTS.md");

    let mut server = bare_server().with_home_dir(home.clone());
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &project);
    let events = all_events(&mut server, 3, &session);
    let prompt = preamble_prompt(&events);

    assert!(
        prompt.contains("Global house rules."),
        "expected the global file's content in the merged prompt: {prompt}"
    );
    assert!(
        prompt.contains("Project-specific rules."),
        "expected the project file's content in the merged prompt: {prompt}"
    );
    let global_index = prompt.find("Global house rules.").expect("checked above");
    let project_index = prompt
        .find("Project-specific rules.")
        .expect("checked above");
    assert!(
        global_index < project_index,
        "the global layer must render FIRST (memory.md §2.2's outermost-first order): \
         global at {global_index}, project at {project_index} in {prompt:?}"
    );
    // Both files' provenance paths appear too — the merge, not the single-file shortcut.
    assert!(prompt.contains(&global_path.display().to_string()));
    assert!(prompt.contains(&project_path.display().to_string()));

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&project);
}

// ---------------------------------------------------------------------------------------
// (3) A home directory with no `.config/hephaestus/` at all is an absence, not an error
//     (memory.md §2.7, Global Constraint 17) — the project-only single-file shortcut still
//     applies, byte-identical to having no home directory injected at all.
// ---------------------------------------------------------------------------------------

#[test]
fn home_with_no_config_hephaestus_is_an_absence_not_an_error() {
    let home = unique_temp_dir("home-without-config");
    // Deliberately no `.config/hephaestus/` under `home` at all.

    let project = unique_temp_dir("home-without-config-project");
    std::fs::write(project.join("AGENTS.md"), "Only the project file exists.\n")
        .expect("write project AGENTS.md");

    let mut with_home = bare_server().with_home_dir(home.clone());
    with_home.handle(initialize_msg(1));
    let session_a = create_session_at(&mut with_home, 2, &project);
    let events_a = all_events(&mut with_home, 3, &session_a);
    let prompt_with_home = preamble_prompt(&events_a);

    let mut without_home = bare_server();
    without_home.handle(initialize_msg(1));
    let session_b = create_session_at(&mut without_home, 2, &project);
    let events_b = all_events(&mut without_home, 3, &session_b);
    let prompt_without_home = preamble_prompt(&events_b);

    assert_eq!(
        prompt_with_home, prompt_without_home,
        "a home directory with no .config/hephaestus/ must be indistinguishable from no home \
         directory at all — an absence, not an error"
    );
    assert!(prompt_with_home.contains("Only the project file exists."));

    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&project);
}

// ---------------------------------------------------------------------------------------
// (4) `Server::handle` still returns a plain `Vec<ServerMessage>` and spawns no thread — the
//     type of `out` below is asserted structurally (a `let` binding with an explicit type,
//     which would fail to compile against anything else), and every call in this file (and this
//     whole test binary) is a synchronous `server.handle(..)` on the current thread: no
//     `std::thread::spawn`, no socket, anywhere in this file.
// ---------------------------------------------------------------------------------------

#[test]
fn handle_still_returns_a_plain_vec_of_server_messages_with_no_thread() {
    let dir = unique_temp_dir("handle-shape");
    std::fs::write(dir.join("AGENTS.md"), "Shape check.\n").expect("write AGENTS.md");

    let mut server = bare_server().with_home_dir(unique_temp_dir("handle-shape-home"));
    let out: Vec<ServerMessage> = server.handle(initialize_msg(1));
    assert!(!out.is_empty(), "initialize must answer synchronously");

    let session = create_session_at(&mut server, 2, &dir);
    let events: Vec<Event> = all_events(&mut server, 3, &session);
    assert!(
        !events.is_empty(),
        "session/create must have appended a Preamble"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (5) memory-plan.md Task 5's server half: a hand-written `.hephaestus/MEMORY.md` in a temp
//     git repository reaches the `Preamble`'s system prompt, via `finish_create_session`'s new
//     `read_memory` + `assemble_system_prompt_layered` call. Asserted on `log/context`'s
//     Preamble (through `all_events`/`preamble_prompt`, the SAME black-box path every other
//     test in this file uses) rather than on `read_memory`'s return value directly — this is a
//     statement about what the SESSION actually carries, not about the function in isolation.
// ---------------------------------------------------------------------------------------

#[test]
fn hand_written_memory_md_in_a_git_repo_reaches_the_preamble() {
    let repo = unique_temp_dir("memory-in-git-repo");
    // A `.git` marker is enough for `project_root`'s nearest-ancestor walk (Global Constraint
    // 17's precedent, `instructions.rs`'s own tests) — no real git binary or history needed.
    std::fs::create_dir_all(repo.join(".git")).expect("create .git marker");
    let memory_dir = repo.join(".hephaestus");
    std::fs::create_dir_all(&memory_dir).expect("create .hephaestus/");
    let memory_path = memory_dir.join("MEMORY.md");
    std::fs::write(&memory_path, "- The user prefers terse commit messages.\n")
        .expect("write MEMORY.md");

    let mut server = bare_server();
    server.handle(initialize_msg(1));
    let session = create_session_at(&mut server, 2, &repo);
    let events = all_events(&mut server, 3, &session);
    let prompt = preamble_prompt(&events);

    // The separator line memory.md §10 names, built from the SAME absolute path `read_memory`
    // resolved (`crates/core/src/instructions.rs`'s `read_memory`) — not a hardcoded guess.
    let expected_separator = format!("--- memory: {} ---", memory_path.display());
    assert!(
        prompt.contains(&expected_separator),
        "expected the memory separator line {expected_separator:?} in the prompt: {prompt}"
    );
    assert!(
        prompt.contains("The user prefers terse commit messages."),
        "expected the hand-written MEMORY.md content in the prompt: {prompt}"
    );
    // The memory layer lands AFTER instructions and BEFORE the tool section (memory.md §5.2's
    // ordering) — this repo has no AGENTS.md/CLAUDE.md at all, so the harness identity sentence
    // is the thing memory must still land after; a regression that hoisted memory ahead of
    // identity would still pass the two `contains` checks above, so the order is checked too.
    let identity_index = prompt
        .find("You are Hephaestus")
        .expect("HARNESS_IDENTITY must open every prompt");
    let memory_index = prompt.find(&expected_separator).expect("checked above");
    assert!(
        identity_index < memory_index,
        "harness identity must precede the memory layer: identity at {identity_index}, memory \
         at {memory_index} in {prompt:?}"
    );

    let _ = std::fs::remove_dir_all(&repo);
}

// =========================================================================================
// Task 8: the end-to-end frozen-snapshot proof. From here down the harness grows a scripted
// `Provider` and an `AgentIngredients` that runs a real turn — `session/create` alone (above)
// never touches `ingredients` at all, but a `turn/submit` that calls the real `memory` tool
// needs a provider to script, a real `catalog()` so the real tool runs, `AllowlistPolicy::v1`
// (which never asks for `memory`'s approval — only `bash` consults the policy at all,
// `todo_e2e.rs`'s own precedent for a non-`bash` tool), and `DenyingApprover` since that
// policy answer means the approver is never consulted either. Mirrors `todo_e2e.rs`'s own
// `ScriptedProvider`/`QueueIngredients` shape line for line, with `todo` swapped for `memory`.
// =========================================================================================

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn usage() -> Option<Usage> {
    Some(Usage {
        input: 10,
        output: 5,
        cache_read: 0,
        cache_write: 0,
    })
}

fn cache() -> CacheObservation {
    CacheObservation {
        hit: false,
        unreported: false,
    }
}

/// A per-turn scripted provider: each `stream()` call pops the next step's event script — the
/// same shape `todo_e2e.rs`/`diffs_e2e.rs`/`streaming_e2e.rs` all use.
struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-memory-e2e"
    }

    fn shape(
        &self,
        _ctx: &hephaestus_events::ModelContext,
        _params: &RequestParams,
        _blobs: &dyn hephaestus_events::BlobSource,
    ) -> Result<ShapedRequest, ProviderError> {
        Ok(ShapedRequest {
            body: serde_json::json!({}),
            witness: PrefixWitness {
                provider: "scripted-memory-e2e".to_string(),
                model: "scripted-memory-e2e".to_string(),
                system_digest: 0,
                tools_digest: 0,
                params_digest: 0,
                message_digests: vec![],
            },
            diagnostics: ShapingDiagnostics::default(),
        })
    }

    fn stream<'a>(&'a self, _request: &ShapedRequest) -> Result<ProviderStream<'a>, ProviderError> {
        let script = self
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .expect("ScriptedProvider exhausted: the turn took more steps than scripted");
        Ok(Box::new(script.into_iter()))
    }
}

/// `AgentIngredients` handing each `turn/submit` the next per-turn script off a shared queue —
/// real catalog (so the real `memory` tool runs and actually touches the filesystem), real
/// `AllowlistPolicy::v1`, `DenyingApprover` (never consulted: `memory` never asks).
struct QueueIngredients {
    turns: Mutex<VecDeque<TurnScript>>,
}

impl AgentIngredients for QueueIngredients {
    #[allow(clippy::type_complexity)]
    fn build(
        &self,
        cwd: &Path,
        _model: &str,
    ) -> Result<
        (
            Vec<Box<dyn Provider>>,
            Vec<Box<dyn Tool>>,
            Box<dyn Policy>,
            Box<dyn Approver>,
            SessionConfig,
        ),
        String,
    > {
        let steps = self
            .turns
            .lock()
            .unwrap()
            .pop_front()
            .expect("QueueIngredients exhausted: more turns submitted than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(DenyingApprover),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-memory-e2e".to_string(),
                    max_output_tokens: 1024,
                    temperature: None,
                    top_p: None,
                    stop_sequences: vec![],
                    reasoning_effort: None,
                },
                eviction_dir: cwd.join(".hephaestus-evicted"),
                drain_mode: DrainMode::OneAtATime,
                context_window: None,
            },
        ))
    }

    fn roster(&self) -> Vec<hephaestus_protocol::ModelProfileView> {
        vec![]
    }

    /// ctx-window-plan.md Task 2 forced this override: the trait's default `context_window`
    /// reuses `build`, whose `pop_front` above DRAINS this fixture's scripted queue — safe once
    /// per real `turn/submit`, but every `session/create`/`session/resume`/`session/list` now
    /// also asks for this session's window before the first real turn runs, which would
    /// silently consume a scripted entry early. This fixture never configures a window, so the
    /// static `None` `build` would return anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }
}

fn server_with_turns(turns: Vec<TurnScript>) -> Server {
    Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(QueueIngredients {
            turns: Mutex::new(turns.into_iter().collect()),
        }),
        Box::new(hephaestus_core::FixedClock::new(1_700_000_000_000)),
    )
}

fn submit_turn(
    server: &mut Server,
    id: u64,
    session: &SessionId,
    text: &str,
) -> Vec<ServerMessage> {
    server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text(text)],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ))
}

/// Reads the session's model-visible projection over the ordinary protocol (`log/context`) —
/// this is the projection the frozen-snapshot claim is actually about (memory.md §5.3): step 4
/// of the Task 8 measurement asserts on THIS, not on the raw log and not on a prompt string
/// built locally.
fn get_context(server: &mut Server, id: u64, session: &SessionId) -> ContextView {
    let out = server.handle(msg(
        id,
        Request::GetContext {
            session: session.clone(),
        },
    ));
    match expect_response(&out) {
        Response::Context { context } => context.clone(),
        other => panic!("expected Context, got {other:?}"),
    }
}

/// A turn script issuing one `memory` tool call per element of `calls` (each its own step, so
/// each is a genuinely separate `execute()` invocation — the shape a "does the tool re-read the
/// file" proof needs), then a final step ending the turn normally. Leading model text ahead of
/// each call keeps §8.4's empty-response normalization from mistaking any step for the
/// zero-content anomaly (`todo_e2e.rs::todo_turn_script`'s own precedent).
fn memory_turn_script(calls: Vec<(&str, serde_json::Value)>) -> TurnScript {
    let mut scripts: TurnScript = calls
        .into_iter()
        .map(|(call_id, args)| {
            vec![
                Ok(ProviderEvent::Delta {
                    block: 0,
                    delta: Delta::Text {
                        text: "updating memory".to_string(),
                    },
                }),
                Ok(ProviderEvent::BlockFinished {
                    block: 0,
                    content: ContentBlock::text("updating memory"),
                }),
                Ok(ProviderEvent::ToolCallParsed {
                    block: 1,
                    call: ToolCallRef {
                        id: ToolCallId::new(call_id),
                        slot: 0,
                        name: "memory".to_string(),
                        args,
                    },
                }),
                Ok(ProviderEvent::Finished {
                    stop_reason: StopReason::ToolUse,
                    usage: usage(),
                    cache: cache(),
                }),
            ]
        })
        .collect();
    scripts.push(vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]);
    scripts
}

/// Asserts `call_id`'s `ToolResult` in `events` succeeded (`ToolOutcome::Ok`) and returns its
/// rendered text — panics with the failure message on `Failed`/`Synthetic`, so a scripting
/// mistake fails loudly at the call site rather than surfacing as a confusing downstream
/// "file doesn't contain the note" assertion.
fn expect_tool_ok<'a>(events: &'a [Event], call_id: &str) -> &'a str {
    let target = ToolCallId::new(call_id);
    let outcome = events
        .iter()
        .find_map(|e| match &e.body {
            EventBody::Surface(SurfaceEvent::ToolResult(r)) if r.call == target => Some(&r.outcome),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolResult for call {call_id:?} in the log: {events:?}"));
    match outcome {
        ToolOutcome::Ok { content } => content
            .iter()
            .find_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .unwrap_or(""),
        ToolOutcome::Failed { class, message } => {
            panic!("call {call_id:?} failed ({class:?}): {message}")
        }
        ToolOutcome::Synthetic { .. } => panic!("call {call_id:?} was never run (Synthetic)"),
    }
}

// ---------------------------------------------------------------------------------------
// (6) The Task 8 measurement itself, memory.md §0.1 item (2), as one named test: a session in a
//     real temp git repository submits a turn whose scripted provider issues one
//     `memory { op: "add", … }` call. The write reaches disk; `log/context` for THAT session
//     does NOT carry it (the frozen-snapshot claim, memory.md §5.3, as a passing test rather
//     than a paragraph); a fresh `session/create` in the same cwd DOES carry it, via its own
//     Preamble's system prompt.
// ---------------------------------------------------------------------------------------

#[test]
fn memory_add_write_reaches_disk_not_the_writing_sessions_frozen_context_but_the_next_sessions_preamble()
 {
    let repo = unique_temp_dir("memory-frozen-snapshot");
    // A `.git` marker is enough for `project_root`'s nearest-ancestor walk — no real git binary
    // or history needed (this file's own test (5) precedent).
    std::fs::create_dir_all(repo.join(".git")).expect("create .git marker");
    let note = "The user prefers terse commit messages.";

    let turn = memory_turn_script(vec![(
        "call-1",
        serde_json::json!({ "op": "add", "text": note }),
    )]);
    let mut server = server_with_turns(vec![turn]);
    server.handle(initialize_msg(1));

    // 1. Create a session in the real temp git repository.
    let session_a = create_session_at(&mut server, 2, &repo);

    // 2. Submit a turn whose scripted provider issues one `memory { op: "add", … }` call.
    let out = submit_turn(&mut server, 3, &session_a, "please remember this");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let events_a = all_events(&mut server, 4, &session_a);
    assert_eq!(
        last_turn_ended_reason(&events_a),
        TurnEndReason::Completed,
        "the scripted turn must run to completion"
    );
    // Sanity: the call actually succeeded (a failed call would still fail every assertion
    // below, but this pins the failure to the right cause if the tool's contract ever shifts).
    let rendered = expect_tool_ok(&events_a, "call-1");
    let memory_path = repo.join(".hephaestus").join("MEMORY.md");
    assert!(
        rendered.contains(&memory_path.display().to_string()),
        "memory.md §6.2: render_result must name the absolute path: {rendered:?}"
    );

    // 3. Assert the file on disk now contains the note.
    let on_disk = std::fs::read_to_string(&memory_path).expect("MEMORY.md must exist on disk");
    assert!(
        on_disk.contains(note),
        "expected the note on disk at {}: {on_disk:?}",
        memory_path.display()
    );

    // 4. Assert log/context for THAT session does NOT contain it — the frozen-snapshot claim.
    let context_a = get_context(&mut server, 5, &session_a);
    let prompt_a = context_a
        .system_prompt
        .as_deref()
        .expect("session_a's Preamble must have set a system prompt");
    assert!(
        !prompt_a.contains(note),
        "the WRITING session's own frozen system prompt must NOT carry a write made during its \
         own turn (memory.md §5.3): {prompt_a:?}"
    );
    assert!(
        !prompt_a.contains("--- memory:"),
        "session_a was created before MEMORY.md existed, so its frozen prompt must carry no \
         memory layer at all, not even an empty one: {prompt_a:?}"
    );

    // 5. session/create again in the same cwd; assert the NEW session's Preamble contains it,
    //    via log/context's system prompt (never a prompt string built locally).
    let session_b = create_session_at(&mut server, 6, &repo);
    let context_b = get_context(&mut server, 7, &session_b);
    let prompt_b = context_b
        .system_prompt
        .as_deref()
        .expect("session_b's Preamble must have set a system prompt");
    assert!(
        prompt_b.contains(note),
        "a fresh session/create in the SAME cwd must carry the write in its own Preamble \
         (memory.md §5.3 — visible from the NEXT session): {prompt_b:?}"
    );
    let expected_separator = format!("--- memory: {} ---", memory_path.display());
    assert!(
        prompt_b.contains(&expected_separator),
        "expected the memory separator line {expected_separator:?} in session_b's prompt: \
         {prompt_b:?}"
    );

    let _ = std::fs::remove_dir_all(&repo);
}

// ---------------------------------------------------------------------------------------
// (7) A session in a non-git temp directory produces exactly today's prompt shape (no memory
//     layer, no `--- memory:` line, since MEMORY.md does not exist yet at session/create) — and
//     a `memory add` there still writes `<cwd>/.hephaestus/MEMORY.md`, `project_root`'s
//     no-`.git`-ancestor fallback to `cwd` itself (`crates/tools/src/roots.rs`).
// ---------------------------------------------------------------------------------------

#[test]
fn non_git_cwd_produces_todays_prompt_shape_and_memory_add_still_writes_cwd_hephaestus_memory_md() {
    let dir = unique_temp_dir("memory-non-git");
    // Deliberately no `.git` anywhere under `dir` or above it in this fixture's own subtree.
    let note = "Non-git note.";

    let turn = memory_turn_script(vec![(
        "call-1",
        serde_json::json!({ "op": "add", "text": note }),
    )]);
    let mut server = server_with_turns(vec![turn]);
    server.handle(initialize_msg(1));

    let session = create_session_at(&mut server, 2, &dir);
    let events_before = all_events(&mut server, 3, &session);
    let prompt_before = preamble_prompt(&events_before);

    // Today's prompt shape: byte-identical to `read_project_instructions`'s own single-file
    // output (this file's own test (1) precedent), and in particular no memory layer at all —
    // no `.hephaestus/MEMORY.md` exists yet when this Preamble was authored.
    let expected_instructions =
        hephaestus_core::read_project_instructions(&hephaestus_core::LocalFsOperations, &dir);
    let expected = hephaestus_core::assemble_system_prompt(
        hephaestus_core::HARNESS_IDENTITY,
        expected_instructions.as_deref(),
        &hephaestus_core::catalog(),
    )
    .0;
    assert_eq!(
        prompt_before, expected,
        "a non-git cwd with no MEMORY.md must reproduce today's single-file prompt shape \
         byte-for-byte"
    );
    assert!(!prompt_before.contains("--- memory:"));

    // The write itself: submit the turn, then assert the file landed at exactly
    // `<cwd>/.hephaestus/MEMORY.md` — `project_root`'s fallback to `cwd` with no `.git`
    // ancestor anywhere.
    let out = submit_turn(&mut server, 4, &session, "please remember this");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let events_after = all_events(&mut server, 5, &session);
    assert_eq!(
        last_turn_ended_reason(&events_after),
        TurnEndReason::Completed
    );
    expect_tool_ok(&events_after, "call-1");

    let memory_path = dir.join(".hephaestus").join("MEMORY.md");
    let on_disk = std::fs::read_to_string(&memory_path).unwrap_or_else(|e| {
        panic!(
            "expected a memory add in a non-git cwd to write {}: {e}",
            memory_path.display()
        )
    });
    assert!(on_disk.contains(note));

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------------------
// (8) A second `memory` call in the SAME session sees the FIRST call's write on disk —
//     memory.md §3.4's re-read, proven by giving the second call an anchor (`find`) that only
//     exists because the first call's write already landed. If the tool cached anything between
//     calls instead of re-reading the file (§3.4), the `replace` below would fail to find its
//     anchor and this test would fail with a `ToolFailure`, not a silent wrong answer — the
//     distinction memory-plan.md Task 8 names between "the model can't see it" (correct,
//     asserted by test (6) above) and "the tool can't see it" (a bug, what this test rules out).
// ---------------------------------------------------------------------------------------

#[test]
fn a_second_memory_call_in_the_same_session_sees_the_first_calls_write_on_disk() {
    let repo = unique_temp_dir("memory-reread");
    std::fs::create_dir_all(repo.join(".git")).expect("create .git marker");
    let original = "- First note.";
    let replacement = "- Second note.";

    let turn = memory_turn_script(vec![
        (
            "call-1",
            serde_json::json!({ "op": "add", "text": "First note." }),
        ),
        (
            "call-2",
            serde_json::json!({
                "op": "replace",
                "find": "First note.",
                "text": "Second note.",
            }),
        ),
    ]);
    let mut server = server_with_turns(vec![turn]);
    server.handle(initialize_msg(1));

    let session = create_session_at(&mut server, 2, &repo);
    let out = submit_turn(&mut server, 3, &session, "remember, then correct it");
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let events = all_events(&mut server, 4, &session);
    assert_eq!(last_turn_ended_reason(&events), TurnEndReason::Completed);
    // Both calls must have succeeded — `call-2`'s success is only possible if it re-read
    // `call-1`'s write off disk, since no in-process cache carries it between `execute()`s.
    expect_tool_ok(&events, "call-1");
    expect_tool_ok(&events, "call-2");

    let memory_path = repo.join(".hephaestus").join("MEMORY.md");
    let on_disk = std::fs::read_to_string(&memory_path).expect("MEMORY.md must exist on disk");
    assert!(
        on_disk.contains(replacement),
        "expected the replaced text on disk: {on_disk:?}"
    );
    assert!(
        !on_disk.contains(original),
        "the replaced entry must be gone, not merely appended alongside: {on_disk:?}"
    );

    let _ = std::fs::remove_dir_all(&repo);
}
