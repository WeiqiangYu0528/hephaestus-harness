//! The T2a brief ("Allow always" for bash, user ruling 2026-10-06, "Prefix, this project") — end to
//! end, on a real `Server` with a REAL pin store in a temp directory.
//!
//! `git push origin main` remembers `git push`; a later command passes when its own prefix is
//! EQUAL to a remembered one for the same project; a command with a redirect, a variable prefix or
//! a substitution always asks; and `approval/remembered` lists and removes what was remembered.
//!
//! The topology is the bare one `permission_modes_e2e.rs` and `hooks.rs` already use (a `Server`
//! driven through `.handle()`, no pipes, the turn run inline on the caller's thread): with nobody
//! attached to hear an approval, the ingredients' own `Approver` decides at once, which is what
//! lets this file script "the human said Allow always" without a second connection. The policy
//! stack under test is the production one — `wrap_pin_policy` builds `PinningPolicy` over an
//! `AllowlistPolicy` that reads the store as its `BashApprovals`, from `AgentIngredients::pins` —
//! and the commands really run (`touch`, `git init`, `printf`), so "it ran" is a file on disk,
//! not an assumption.
//!
//! `git` must be on `PATH` (every e2e suite in this crate needs it, Global Constraint 21 of
//! `diffs_e2e.rs`): a missing one fails loudly.

#![allow(clippy::too_many_lines)]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use hephaestus_core::{
    AllowlistPolicy, ApprovalPrompt, Approver, BashApprovals, CacheObservation, Policy,
    PrefixWitness, Provider, ProviderError, ProviderEvent, ProviderStream, RequestParams,
    SessionConfig, ShapedRequest, ShapingDiagnostics, Tool, Usage,
};
use hephaestus_events::{
    ApprovalDecision, ContentBlock, DrainMode, Event, EventBody, Seq, SessionId, StopReason,
    SurfaceEvent, SyntheticReason, ToolCallId, ToolCallRef, ToolOutcome,
};
use hephaestus_protocol::{
    ClientMessage, JsonRpcVersion, Outcome, PROTOCOL_VERSION, RememberedApproval,
    RememberedApprovalsAction, RememberedKind, Request, RequestId, Response, ServerMessage, codes,
};
use hephaestus_server::{AgentIngredients, PinStore, Server, SessionStore};

// ==========================================================================================
// Fixture plumbing
// ==========================================================================================

type StepScript = Vec<Result<ProviderEvent, ProviderError>>;
type TurnScript = Vec<StepScript>;

fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// A fresh, existing project directory.
fn project_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("heph-bash-remember-{tag}-{}", unique_suffix()));
    std::fs::create_dir_all(&dir).expect("create project dir");
    // The macOS temp directory is a symlink (`/var` -> `/private/var`): the daemon hands a session
    // the canonical path, so a test that compares paths does too.
    dir.canonicalize().expect("canonicalize project dir")
}

/// A pin file path whose DIRECTORY does not exist yet, so `PinStore::open` creates it at `0700`
/// (it refuses a looser one).
fn pin_file_path(tag: &str) -> PathBuf {
    std::env::temp_dir()
        .join(format!(
            "heph-bash-remember-state-{tag}-{}",
            unique_suffix()
        ))
        .join("mcp-approvals.json")
}

fn open_store(path: &Path) -> Arc<PinStore> {
    Arc::new(PinStore::open_without_mcp(path.to_path_buf()).expect("open the pin store"))
}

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

fn bash_step(id: &str, command: &str) -> StepScript {
    vec![
        Ok(ProviderEvent::ToolCallParsed {
            block: 0,
            call: ToolCallRef {
                id: ToolCallId::new(id),
                slot: 0,
                name: "bash".to_string(),
                args: serde_json::json!({ "command": command }),
            },
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::ToolUse,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

fn end_turn_step() -> StepScript {
    vec![
        Ok(ProviderEvent::BlockFinished {
            block: 0,
            content: ContentBlock::text("done"),
        }),
        Ok(ProviderEvent::Finished {
            stop_reason: StopReason::EndTurn,
            usage: usage(),
            cache: cache(),
        }),
    ]
}

/// One turn: the model runs `command` through `bash`, then ends the turn.
fn bash_turn(call_id: &str, command: &str) -> TurnScript {
    vec![bash_step(call_id, command), end_turn_step()]
}

struct ScriptedProvider {
    steps: Mutex<VecDeque<StepScript>>,
}

impl Provider for ScriptedProvider {
    fn name(&self) -> &str {
        "scripted-bash-remember-e2e"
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
                provider: "scripted-bash-remember-e2e".to_string(),
                model: "scripted-bash-remember-e2e".to_string(),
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

/// What the human is shown and what they answer, shared between the fixture and the test: every
/// `Ask` the policy stack let through to the approver (the command and the card's summary), and a
/// queue of answers. An empty queue answers `Deny`, so an UNEXPECTED prompt is recorded and the
/// call refused rather than hanging a test.
#[derive(Clone, Default)]
struct Human {
    answers: Arc<Mutex<VecDeque<ApprovalDecision>>>,
    asked: Arc<Mutex<Vec<(String, String)>>>,
}

impl Human {
    fn answering(answers: &[ApprovalDecision]) -> Self {
        Human {
            answers: Arc::new(Mutex::new(answers.iter().copied().collect())),
            asked: Arc::default(),
        }
    }

    /// `(command, summary)` for every approval asked so far, in order.
    fn asked(&self) -> Vec<(String, String)> {
        self.asked.lock().unwrap().clone()
    }

    fn commands_asked(&self) -> Vec<String> {
        self.asked()
            .into_iter()
            .map(|(command, _)| command)
            .collect()
    }
}

impl Approver for Human {
    fn request(&mut self, prompt: ApprovalPrompt) -> ApprovalDecision {
        let command = prompt
            .call
            .args
            .get("command")
            .and_then(|value| value.as_str())
            .unwrap_or_default()
            .to_string();
        self.asked.lock().unwrap().push((command, prompt.summary));
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(ApprovalDecision::Deny)
    }
}

/// `AgentIngredients` for this file: one scripted turn per `build()` (one per `turn/submit`), the
/// real tool catalog, the real `AllowlistPolicy::v1()` (the pin stack is wrapped around it by the
/// server itself, from `pins()`), and the shared `Human` as the approver.
struct Ingredients {
    turns: Mutex<VecDeque<TurnScript>>,
    pins: Option<Arc<PinStore>>,
    human: Human,
}

impl AgentIngredients for Ingredients {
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
            .expect("Ingredients exhausted: more build() calls than scripted");
        Ok((
            vec![Box::new(ScriptedProvider {
                steps: Mutex::new(steps.into_iter().collect()),
            })],
            hephaestus_core::catalog(),
            Box::new(AllowlistPolicy::v1()),
            Box::new(self.human.clone()),
            SessionConfig {
                cwd: cwd.to_path_buf(),
                params: RequestParams {
                    model: "scripted-bash-remember-e2e".to_string(),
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

    fn catalog(&self) -> Vec<Box<dyn Tool>> {
        hephaestus_core::catalog()
    }

    /// The fixture's `build` pops its script queue, so the trait's default (which reuses `build`)
    /// would drain a turn on every `session/create`; the answer is static anyway.
    fn context_window(&self, _cwd: &Path, _model: &str) -> Option<u32> {
        None
    }

    fn pins(&self) -> Option<Arc<PinStore>> {
        self.pins.clone()
    }
}

fn server_with(
    turns: Vec<TurnScript>,
    pins: Option<Arc<PinStore>>,
    human: &Human,
    workspace: Option<&Path>,
) -> Server {
    let mut server = Server::with_ingredients(
        SessionStore::open(
            Path::new(":memory:"),
            Box::new(hephaestus_server::SystemClock),
        )
        .expect("open in-memory store"),
        Box::new(Ingredients {
            turns: Mutex::new(turns.into_iter().collect()),
            pins,
            human: human.clone(),
        }),
        Box::new(hephaestus_core::SystemClock),
    );
    if let Some(workspace) = workspace {
        server.set_workspace(workspace.to_path_buf());
    }
    server.handle(msg(
        1,
        Request::Initialize {
            protocol_version: PROTOCOL_VERSION,
            client: "bash-remember-e2e/0".to_string(),
        },
    ));
    server
}

fn msg(id: u64, request: Request) -> ClientMessage {
    ClientMessage {
        jsonrpc: JsonRpcVersion,
        id: Some(RequestId::Number(id)),
        request,
    }
}

fn expect_response(out: &[ServerMessage]) -> &Response {
    match out.last().expect("no frames returned") {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Result(resp) => resp,
            Outcome::Error(e) => panic!("expected a result, got error: {e:?}"),
        },
        other => panic!("expected the response last, got {other:?}: full out was {out:?}"),
    }
}

fn expect_error_code(out: &[ServerMessage]) -> (i32, String) {
    match out.last().expect("no frames returned") {
        ServerMessage::Response(r) => match &r.outcome {
            Outcome::Error(e) => (e.code, e.message.clone()),
            Outcome::Result(resp) => panic!("expected an error, got {resp:?}"),
        },
        other => panic!("expected the response last, got {other:?}"),
    }
}

fn create_session(server: &mut Server, id: u64, cwd: &Path) -> SessionId {
    let out = server.handle(msg(
        id,
        Request::CreateSession {
            cwd: cwd.to_string_lossy().into_owned(),
            model: "scripted-bash-remember-e2e".to_string(),
            parent: None,
            forked_from: None,
        },
    ));
    match expect_response(&out) {
        Response::SessionCreated { summary } => summary.id.clone(),
        other => panic!("expected SessionCreated, got {other:?}"),
    }
}

/// Submits one turn (the scripted model runs one bash command) and returns the session's events.
fn run_turn(server: &mut Server, id: u64, session: &SessionId) -> Vec<Event> {
    let out = server.handle(msg(
        id,
        Request::SubmitTurn {
            session: session.clone(),
            content: vec![ContentBlock::text("go")],
            effort: None,
            checks: None,
            skills: vec![],
        },
    ));
    match expect_response(&out) {
        Response::TurnSubmitted { .. } => {}
        other => panic!("expected TurnSubmitted, got {other:?}"),
    }
    let out = server.handle(msg(
        id + 1,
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

/// How many events `session`'s log holds.
fn event_count(server: &mut Server, id: u64, session: &SessionId) -> usize {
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
        Response::Events { events, .. } => events.len(),
        other => panic!("expected Events, got {other:?}"),
    }
}

/// The outcome of the tool call named `call_id`.
fn outcome_of(events: &[Event], call_id: &str) -> ToolOutcome {
    events
        .iter()
        .find_map(|event| match &event.body {
            EventBody::Surface(SurfaceEvent::ToolResult(result))
                if result.call == ToolCallId::new(call_id) =>
            {
                Some(result.outcome.clone())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no ToolResult for {call_id}"))
}

fn ran(events: &[Event], call_id: &str) -> bool {
    matches!(outcome_of(events, call_id), ToolOutcome::Ok { .. })
}

fn denied(events: &[Event], call_id: &str) -> bool {
    matches!(
        outcome_of(events, call_id),
        ToolOutcome::Synthetic {
            reason: SyntheticReason::Denied,
            ..
        }
    )
}

fn list_remembered(server: &mut Server, id: u64) -> (String, Vec<RememberedApproval>) {
    let out = server.handle(msg(
        id,
        Request::RememberedApprovals(RememberedApprovalsAction::List),
    ));
    match expect_response(&out) {
        Response::RememberedApprovals { path, items } => (path.clone(), items.clone()),
        other => panic!("expected RememberedApprovals, got {other:?}"),
    }
}

/// Sentence tails the approval card ends with, pinned verbatim.
const TOUCH_CARD: &str = "touch: not on the v1 allowlist. \"Allow always\" approves every later \
                          `touch` command in this project.";
const GIT_INIT_CARD: &str = "git: subcommand must be a bare one of [diff, log, status]. \
                             \"Allow always\" approves every later `git init` command in this \
                             project.";

// ==========================================================================================
// 1. "Allow always" remembers the prefix for this project
// ==========================================================================================

/// The ruling, end to end. A bash call asks, with a card that says what "Allow always" will do;
/// answering `AllowAlways` runs it; the same prefix with different arguments then runs with NO
/// approval; a different subcommand of the same program still asks; and the same prefix in a
/// DIFFERENT project directory still asks.
#[test]
fn allow_always_for_bash_remembers_the_prefix_for_this_project_only() {
    let pin_path = pin_file_path("prefix");
    let store = open_store(&pin_path);
    let project_a = project_dir("a");
    let project_b = project_dir("b");
    let human = Human::answering(&[
        ApprovalDecision::AllowAlways, // touch one (A)
        ApprovalDecision::AllowAlways, // git init -q (A)
        ApprovalDecision::Deny,        // git rev-parse (A): another subcommand
        ApprovalDecision::Deny,        // touch one (B): another project
    ]);
    let mut server = server_with(
        vec![
            bash_turn("t1", "touch one"),
            bash_turn("t2", "touch two three"),
            bash_turn("t3", "git init -q"),
            bash_turn("t4", "git init -q sub"),
            bash_turn("t5", "git rev-parse --git-dir"),
            bash_turn("t6", "touch one"),
        ],
        Some(Arc::clone(&store)),
        &human,
        Some(&project_a),
    );
    let session_a = create_session(&mut server, 10, &project_a);
    let session_b = create_session(&mut server, 11, &project_b);

    // 1. The first `touch` asks, and the card tells the truth about the button.
    let events = run_turn(&mut server, 20, &session_a);
    assert_eq!(
        human.asked(),
        vec![("touch one".to_string(), TOUCH_CARD.to_string())]
    );
    assert!(ran(&events, "t1"), "AllowAlways runs the command");
    assert!(project_a.join("one").exists());

    // 2. The same prefix with different arguments runs with no approval at all.
    let events = run_turn(&mut server, 30, &session_a);
    assert_eq!(human.commands_asked(), ["touch one"], "no second prompt");
    assert!(ran(&events, "t2"));
    assert!(project_a.join("two").exists() && project_a.join("three").exists());

    // 3. A program with subcommands remembers its subcommand: `git init`...
    let events = run_turn(&mut server, 40, &session_a);
    assert_eq!(
        human.asked().last().unwrap(),
        &("git init -q".to_string(), GIT_INIT_CARD.to_string())
    );
    assert!(ran(&events, "t3"));
    assert!(project_a.join(".git").exists());

    // 4. ...and then runs `git init` with other arguments unasked,
    let events = run_turn(&mut server, 50, &session_a);
    assert_eq!(human.commands_asked(), ["touch one", "git init -q"]);
    assert!(ran(&events, "t4"));
    assert!(project_a.join("sub").join(".git").exists());

    // 5. but a different subcommand of the same program still asks (and is refused here).
    let events = run_turn(&mut server, 60, &session_a);
    assert_eq!(
        human.commands_asked(),
        ["touch one", "git init -q", "git rev-parse --git-dir"]
    );
    assert!(denied(&events, "t5"), "the human said no: it did not run");

    // 6. The same prefix in a DIFFERENT project directory still asks.
    let events = run_turn(&mut server, 70, &session_b);
    assert_eq!(
        human.commands_asked().last().map(String::as_str),
        Some("touch one")
    );
    assert_eq!(human.asked().len(), 4);
    assert!(denied(&events, "t6"));
    assert!(!project_b.join("one").exists());

    // What was stored: this project's two prefixes, as words — not the commands, not B.
    let listed = store.remembered_list(&project_a);
    let labels: Vec<&str> = listed.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["git init", "touch"]);
    assert!(listed.iter().all(|item| item.kind == RememberedKind::Bash
        && item.project.as_deref() == Some(project_a.to_str().unwrap())));
    assert!(store.remembered_list(&project_b).is_empty());

    let _ = std::fs::remove_dir_all(&project_a);
    let _ = std::fs::remove_dir_all(&project_b);
    let _ = std::fs::remove_dir_all(pin_path.parent().unwrap());
}

// ==========================================================================================
// 2. A command that cannot be remembered runs once and stores nothing
// ==========================================================================================

/// A write redirection means the command always asks: "Allow always" runs it once and stores
/// nothing, the card said so beforehand, and the very same command asks again.
#[test]
fn allow_always_on_a_redirected_command_runs_it_once_and_stores_nothing() {
    let pin_path = pin_file_path("redirect");
    let store = open_store(&pin_path);
    let project = project_dir("redirect");
    let human = Human::answering(&[ApprovalDecision::AllowAlways, ApprovalDecision::Deny]);
    let mut server = server_with(
        vec![
            bash_turn("r1", "printf hi > out.txt"),
            bash_turn("r2", "printf hi > out.txt"),
        ],
        Some(Arc::clone(&store)),
        &human,
        Some(&project),
    );
    let session = create_session(&mut server, 10, &project);

    let events = run_turn(&mut server, 20, &session);
    assert_eq!(
        human.asked(),
        vec![(
            "printf hi > out.txt".to_string(),
            "printf: has a write redirection. \"Allow always\" cannot remember this command; it \
             will ask again."
                .to_string()
        )]
    );
    assert!(ran(&events, "r1"), "AllowAlways runs it once");
    assert_eq!(
        std::fs::read_to_string(project.join("out.txt")).unwrap(),
        "hi"
    );
    assert!(store.remembered_list(&project).is_empty(), "nothing stored");
    assert!(
        !std::fs::read_to_string(&pin_path)
            .unwrap()
            .contains("bash:"),
        "nothing in the file either"
    );

    // The same command asks again, and with `Deny` it does not run.
    std::fs::remove_file(project.join("out.txt")).unwrap();
    let events = run_turn(&mut server, 30, &session);
    assert_eq!(human.asked().len(), 2, "it asked again");
    assert!(denied(&events, "r2"));
    assert!(!project.join("out.txt").exists());

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_dir_all(pin_path.parent().unwrap());
}

// ==========================================================================================
// 3. approval/remembered: list, remove, and the removal holds
// ==========================================================================================

/// `List` shows the bash prefix with THIS project's path (and the other kinds); `Remove` deletes it
/// and answers with the new list; the next call asks again; after a store reopen the removal holds;
/// an unknown id is refused `-32602`.
#[test]
fn approval_remembered_lists_removes_and_the_removal_holds_after_a_reopen() {
    let pin_path = pin_file_path("list");
    let store = open_store(&pin_path);
    store
        .pin_web(
            &hephaestus_fetch::parse("https://example.com/").unwrap(),
            hephaestus_events::Timestamp(5),
        )
        .unwrap();
    store
        .pin_search("tavily", hephaestus_events::Timestamp(6))
        .unwrap();
    let project = project_dir("list");
    let human = Human::answering(&[ApprovalDecision::AllowAlways, ApprovalDecision::Deny]);
    let mut server = server_with(
        vec![bash_turn("l1", "touch one"), bash_turn("l2", "touch two")],
        Some(Arc::clone(&store)),
        &human,
        Some(&project),
    );
    let session = create_session(&mut server, 10, &project);

    // Before anything is approved: the two pre-pinned entries.
    let (_, items) = list_remembered(&mut server, 11);
    assert_eq!(
        items.iter().map(|i| i.kind).collect::<Vec<_>>(),
        [RememberedKind::Webfetch, RememberedKind::Websearch]
    );

    run_turn(&mut server, 20, &session);
    assert_eq!(human.asked().len(), 1);
    let log_before = event_count(&mut server, 21, &session);

    // After: this project's prefix first, with its path; then the host; then the provider.
    let (path, items) = list_remembered(&mut server, 30);
    assert_eq!(path, pin_path.to_string_lossy());
    assert_eq!(items.len(), 3);
    let bash = &items[0];
    assert_eq!(bash.kind, RememberedKind::Bash);
    assert_eq!(bash.label, "touch");
    assert_eq!(bash.project.as_deref(), project.to_str());
    assert!(bash.pinned_at.0 > 0, "stamped with the turn's clock");
    assert_eq!(
        (items[1].label.as_str(), items[1].project.as_ref()),
        ("example.com", None)
    );
    assert_eq!(items[2].label, "Tavily web search");

    // Remove it: the answer is the list without it.
    let out = server.handle(msg(
        31,
        Request::RememberedApprovals(RememberedApprovalsAction::Remove {
            id: bash.id.clone(),
        }),
    ));
    match expect_response(&out) {
        Response::RememberedApprovals { items: after, .. } => {
            assert_eq!(
                after,
                &items[1..],
                "the list again, without the bash prefix"
            );
        }
        other => panic!("expected RememberedApprovals, got {other:?}"),
    }

    // Daemon-level and logged nowhere: neither request put anything in the session's log.
    assert_eq!(event_count(&mut server, 32, &session), log_before);

    // The next call asks again.
    let events = run_turn(&mut server, 40, &session);
    assert_eq!(human.commands_asked(), ["touch one", "touch two"]);
    assert!(denied(&events, "l2"));

    // An unknown id, an MCP-looking key and an id that was just removed are all refused -32602.
    for unknown in [
        "nope".to_string(),
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        bash.id.clone(),
    ] {
        let out = server.handle(msg(
            50,
            Request::RememberedApprovals(RememberedApprovalsAction::Remove { id: unknown }),
        ));
        let (code, message) = expect_error_code(&out);
        assert_eq!(code, codes::INVALID_PARAMS, "{message}");
    }

    // The removal is in the file: a store opened afresh remembers no prefix, and keeps the rest.
    drop(server);
    drop(store);
    let reopened = open_store(&pin_path);
    assert!(!reopened.remembered(&project, &["touch".to_string()]));
    let labels: Vec<String> = reopened
        .remembered_list(&project)
        .into_iter()
        .map(|item| item.label)
        .collect();
    assert_eq!(labels, ["example.com", "Tavily web search"]);

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_dir_all(pin_path.parent().unwrap());
}

/// FX-b item 3, end to end. The daemon's workspace is the canonical project path, and sessions
/// reach the project through a trailing slash and through a symlink — a pin keyed by the session's
/// own spelling used to be honoured and never listed, so the human could not remove it. A pin the
/// human gave through one spelling is honoured through the other, listed by `approval/remembered`
/// (which filters by the workspace), and removable; a pin given in another directory is neither
/// honoured here nor listed.
#[test]
fn a_pin_made_through_another_spelling_of_the_project_is_honoured_listed_and_removable() {
    let pin_path = pin_file_path("spelling");
    let store = open_store(&pin_path);
    let project = project_dir("spelling");
    let other = project_dir("spelling-other");
    let holder = std::env::temp_dir().join(format!("heph-bash-remember-links-{}", unique_suffix()));
    std::fs::create_dir_all(&holder).expect("create the symlink holder");
    let link = holder.join("link");
    std::os::unix::fs::symlink(&project, &link).expect("symlink to the project");
    let slashed = PathBuf::from(format!("{}/", project.display()));
    let other_slashed = PathBuf::from(format!("{}/", other.display()));

    let human = Human::answering(&[
        ApprovalDecision::AllowAlways, // touch one, through the trailing slash
        ApprovalDecision::AllowAlways, // printf x, in the other directory
        ApprovalDecision::Deny,        // printf y, through the symlink: not this project's pin
        ApprovalDecision::Deny,        // touch three, after the removal
    ]);
    let mut server = server_with(
        vec![
            bash_turn("s1", "touch one"),
            bash_turn("s2", "touch two"),
            bash_turn("s3", "printf x"),
            bash_turn("s4", "printf y"),
            bash_turn("s5", "touch three"),
        ],
        Some(Arc::clone(&store)),
        &human,
        Some(&project),
    );
    let via_slash = create_session(&mut server, 10, &slashed);
    let via_link = create_session(&mut server, 11, &link);
    let in_other = create_session(&mut server, 12, &other_slashed);

    // 1. Approved through the trailing slash.
    let events = run_turn(&mut server, 20, &via_slash);
    assert!(ran(&events, "s1"));
    assert_eq!(human.commands_asked(), ["touch one"]);

    // 2. The same prefix through the symlink runs with no approval: one key for one directory.
    let events = run_turn(&mut server, 30, &via_link);
    assert!(ran(&events, "s2"));
    assert_eq!(human.commands_asked(), ["touch one"], "no second prompt");

    // 3. A pin given in another directory...
    let events = run_turn(&mut server, 40, &in_other);
    assert!(ran(&events, "s3"));
    assert_eq!(human.commands_asked(), ["touch one", "printf x"]);
    // 4. ...is not honoured in this project,
    let events = run_turn(&mut server, 50, &via_link);
    assert!(
        denied(&events, "s4"),
        "the pin for the other directory is not this project's"
    );
    assert_eq!(
        human.commands_asked(),
        ["touch one", "printf x", "printf y"]
    );

    // 5. ...and is not listed: this project's list holds only `touch`, under the canonical path.
    let (_, items) = list_remembered(&mut server, 60);
    let bash: Vec<&RememberedApproval> = items
        .iter()
        .filter(|item| item.kind == RememberedKind::Bash)
        .collect();
    assert_eq!(bash.len(), 1, "{items:?}");
    assert_eq!(bash[0].label, "touch");
    assert_eq!(bash[0].project.as_deref(), project.to_str());

    // 6. It is removable, from the id the listing gave.
    let out = server.handle(msg(
        61,
        Request::RememberedApprovals(RememberedApprovalsAction::Remove {
            id: bash[0].id.clone(),
        }),
    ));
    match expect_response(&out) {
        Response::RememberedApprovals { items, .. } => assert!(
            items.iter().all(|item| item.kind != RememberedKind::Bash),
            "{items:?}"
        ),
        other => panic!("expected RememberedApprovals, got {other:?}"),
    }

    // 7. Gone for every spelling: the next `touch` asks again, and with `Deny` it does not run.
    let events = run_turn(&mut server, 70, &via_slash);
    assert!(denied(&events, "s5"));
    assert!(!project.join("three").exists());
    assert_eq!(
        human.commands_asked(),
        ["touch one", "printf x", "printf y", "touch three"]
    );

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_dir_all(&other);
    let _ = std::fs::remove_dir_all(&holder);
    let _ = std::fs::remove_dir_all(pin_path.parent().unwrap());
}

/// A daemon with no pin store answers an empty list with no path, and nothing is there to remove.
#[test]
fn approval_remembered_on_a_daemon_with_no_pin_store_is_an_empty_list() {
    let human = Human::default();
    let mut server = server_with(vec![], None, &human, None);

    let (path, items) = list_remembered(&mut server, 2);
    assert_eq!(path, "");
    assert!(items.is_empty());

    let out = server.handle(msg(
        3,
        Request::RememberedApprovals(RememberedApprovalsAction::Remove {
            id: "websearch:tavily".to_string(),
        }),
    ));
    let (code, _) = expect_error_code(&out);
    assert_eq!(code, codes::INVALID_PARAMS);
}

/// Without a pin store a bash call asks and the card says "Allow always" cannot remember it
/// (the policy has no store to read), and an `AllowAlways` answer runs it and remembers nothing.
#[test]
fn without_a_pin_store_the_card_says_allow_always_cannot_remember_and_nothing_is_kept() {
    let project = project_dir("nostore");
    let human = Human::answering(&[ApprovalDecision::AllowAlways, ApprovalDecision::Deny]);
    let mut server = server_with(
        vec![bash_turn("n1", "touch one"), bash_turn("n2", "touch two")],
        None,
        &human,
        Some(&project),
    );
    let session = create_session(&mut server, 10, &project);

    let events = run_turn(&mut server, 20, &session);
    assert_eq!(
        human.asked(),
        vec![(
            "touch one".to_string(),
            "touch: not on the v1 allowlist. \"Allow always\" cannot remember this command; it \
             will ask again."
                .to_string()
        )]
    );
    assert!(ran(&events, "n1"));
    run_turn(&mut server, 30, &session);
    assert_eq!(human.commands_asked(), ["touch one", "touch two"]);

    let _ = std::fs::remove_dir_all(&project);
}
