//! The JSON-RPC 2.0 envelope: version validation, request/response/notification framing, and
//! the v1 capability split (docs/design/server-crate.md §5.1, §5.2).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use hephaestus_events::{Event, SessionId, ToolCallId};

use crate::error::RpcError;
use crate::request::Request;
use crate::response::Response;

/// Validating newtype: deserialization accepts ONLY the literal "2.0", so a non-JSON-RPC line
/// fails at the envelope instead of somewhere confusing downstream. Hand-written
/// `Deserialize`, same technique as `SurfaceRange` in `events` (Global Constraint 14 note).
///
/// `Serialize` is ALSO hand-written, deliberately deviating from a plain `#[derive(Serialize)]`:
/// serde's derive maps a fieldless unit struct to `serialize_unit_struct`, which `serde_json`
/// renders as JSON `null` — not the literal `"2.0"` this type exists to guarantee. A derived
/// `Serialize` here would silently produce `"jsonrpc":null` on every envelope and break the
/// very invariant the hand-written `Deserialize` enforces on the way back in.
///
/// `#[ts(type = "\"2.0\"")]` (web-client-plan.md Task 3): the hand-written `Serialize` above
/// emits the literal string `"2.0"`, not the `null` a derived `Serialize` would produce for a
/// fieldless unit struct (see that impl's own doc comment) — so a bare `#[derive(TS)]` would
/// emit a lying `type JsonRpcVersion = null` no client could actually decode against. The
/// override names the exact literal type the wire carries.
#[derive(Clone, Copy, PartialEq, Eq, Debug, TS)]
#[ts(type = "\"2.0\"")]
pub struct JsonRpcVersion;

impl JsonRpcVersion {
    /// The only value the wire format accepts.
    pub const AS_STR: &'static str = "2.0";
}

impl Serialize for JsonRpcVersion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(Self::AS_STR)
    }
}

impl<'de> Deserialize<'de> for JsonRpcVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        if s == JsonRpcVersion::AS_STR {
            Ok(JsonRpcVersion)
        } else {
            Err(serde::de::Error::custom(format!(
                "unsupported jsonrpc version {s:?}: only \"2.0\" is accepted"
            )))
        }
    }
}

/// A JSON-RPC request identifier: either form JSON-RPC 2.0 permits.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum RequestId {
    /// A numeric id.
    Number(u64),
    /// A string id.
    Text(String),
}

/// Client → server.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ClientMessage {
    /// Must be the literal `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// `None` is a client notification; v1 defines none, so dispatch answers `-32600`.
    pub id: Option<RequestId>,
    /// The method and its parameters.
    ///
    /// `#[serde(flatten)]` and `deny_unknown_fields` are INCOMPATIBLE — do not add
    /// `deny_unknown_fields` to this or any other struct in this module that flattens an
    /// adjacently-tagged enum: serde will silently stop rejecting unknown members instead of
    /// erroring, which defeats the point of "hardening" it.
    #[serde(flatten)]
    pub request: Request,
}

/// Server → client: either a response to a request or a pushed notification.
///
/// Untagged: discrimination is by shape alone (a response carries `id` + `result`/`error`, a
/// notification carries `method` + `params` and no `id`). This is the one deliberately fragile
/// spot in the envelope — see `server_message_untagged_discrimination`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(untagged)]
pub enum ServerMessage {
    /// The answer to one `ClientMessage`.
    Response(JsonRpcResponse),
    /// A server-pushed event, uncorrelated with any request.
    Notification(JsonRpcNotification),
}

/// The answer to one client request.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct JsonRpcResponse {
    /// Must be the literal `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// `None` only when the request was too malformed to recover an id.
    pub id: Option<RequestId>,
    /// The result or the error. See the flatten/`deny_unknown_fields` note on `ClientMessage`.
    #[serde(flatten)]
    pub outcome: Outcome,
}

/// A request's outcome: success or failure.
///
/// Deliberately NOT adjacently tagged like `Request`/`Notification`: its default (externally
/// tagged) representation produces exactly JSON-RPC's `{"result": …}` / `{"error": …}` shape
/// once flattened into `JsonRpcResponse`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The request succeeded.
    Result(Response),
    /// The request failed.
    Error(RpcError),
}

/// A server-pushed notification: no `id`, because nothing answers it.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct JsonRpcNotification {
    /// Must be the literal `"2.0"`.
    pub jsonrpc: JsonRpcVersion,
    /// The notification method and its parameters. See the flatten/`deny_unknown_fields` note
    /// on `ClientMessage`.
    #[serde(flatten)]
    pub notification: Notification,
}

/// One team activation. Only validated reports and explicit sends are public.
/// Model reasoning, prompts and the member's private log are never included.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamStep {
    /// Scheduler-assigned role.
    pub member: String,
    /// Plan, work, review or synthesis.
    pub phase: String,
    /// Empty while waiting for a valid answer.
    pub report: Option<String>,
    /// Accepted direct messages as recipient and body pairs.
    pub sent: Vec<(String, String)>,
    /// Snapshot after this activation's latest action. Absent in legacy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub work: Option<TeamWork>,
    /// Cumulative cost of the current run at this step. Absent for legacy runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub stats: Option<TeamStats>,
}

/// Resource counters exclude work restored from prior checkpoints.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamStats {
    /// Limits at submission time.
    pub limits: crate::TeamLimits,
    /// Number of model calls admitted.
    pub calls: u32,
    /// Total tool requests including verification and readbacks.
    pub tools: u32,
    /// Missing if any participant omitted usage.
    pub tokens: Option<u32>,
    /// Time spent on participant calls.
    pub active_ms: u32,
    /// Queued for a model slot.
    pub waiting: bool,
    /// Explanation when budget prevented further work.
    pub blocked: Option<String>,
    /// Explicit prior team, if any.
    pub continuation: Option<crate::TeamLink>,
}

/// The server owns the board and records observed tool outcomes.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamWork {
    /// Capabilities for the current run.
    pub access: crate::TeamAccess,
    /// Ordered work items shared by all members.
    pub tasks: Vec<TeamTask>,
    /// This activation's actions only. File contents stay in the tool log.
    pub actions: Vec<TeamAction>,
    /// Review disposition. Only the final workspace snapshot can certify a check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub review: Option<TeamReview>,
}

/// Independent review outcome, distinct from the turn's lifecycle.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TeamReview {
    /// No successful edit was observed.
    NoChanges,
    /// The reviewer objected to the result.
    ChangesRequested,
    /// A check exited unsuccessfully.
    CheckFailed,
    /// A read, check or explicit review decision was missing.
    Incomplete,
    /// Reviewer accepted the result without any selected commands.
    Untested,
    /// Reviewer accepted and each selected process exited zero.
    Reviewed,
}

/// A work item has at most one owner, including after completion.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamTask {
    /// Stable within the team run.
    pub id: u32,
    /// Short description of the work.
    pub title: String,
    /// Absent before a worker claims the item.
    pub owner: Option<String>,
    /// True only after an accepted report.
    pub done: bool,
}

/// A short summary of one operation in the parent session.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamAction {
    /// Tool name.
    pub tool: String,
    /// Path, search expression or check command.
    pub subject: String,
    /// Absent while the tool is running or awaiting approval.
    pub result: Option<String>,
}

/// A desktop team indexed by the parent turn. An inspector entry is read-only.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct TeamRunView {
    /// Stable local history cursor.
    pub id: u32,
    /// Conversation that owns this run.
    pub session: hephaestus_events::SessionId,
    /// Parent turn number.
    pub turn: hephaestus_events::TurnId,
    /// Short excerpt of the initiating message.
    pub goal: String,
    /// Routing used for this run.
    pub mode: crate::TeamMode,
    /// Activations in execution order, including a pending or interrupted step.
    pub steps: Vec<TeamStep>,
    /// Current lifecycle, determined by the server's turn registry and journal.
    pub status: TeamRunStatus,
}

/// Display state of an observed run.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TeamRunStatus {
    /// A live parent still owns the run.
    Running,
    /// All participants finished normally.
    Completed,
    /// Interrupted by a person, disconnect or shutdown.
    Stopped,
    /// A worker failed or returned invalid output.
    Failed,
}

/// Transient observations for the current turn. They never enter the session log,
/// the model context, or verification. Sequence numbers refer to existing events.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnProgress {
    /// Current team participant. Private inbox contents stay in the participant log.
    Team {
        /// Routing policy in effect for this turn.
        mode: crate::TeamMode,
        /// Complete bounded snapshot, including the role currently using the model.
        steps: Vec<TeamStep>,
    },
    /// Residency reported by the local Ollama instance during a silent request.
    Ollama {
        /// RequestStarted sequence, unique even across retries of the same step.
        request: hephaestus_events::Seq,
        /// The requested model appeared in the server's running-model list.
        loaded: bool,
    },
    /// A preview relative to the original worktree, replaced by the final snapshot.
    Files {
        /// Last observed tool event when the comparison began, including a running command.
        through: hephaestus_events::Seq,
        /// A bounded list of paths and line counts. No file content.
        files: Vec<hephaestus_events::FileChange>,
        /// Files outside the preview limit.
        omitted: u32,
    },
}

/// Server-pushed events, framed as JSON-RPC notifications (docs/design/server-crate.md §5.4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "method", content = "params")]
pub enum Notification {
    /// One event appended to a subscribed session's log.
    #[serde(rename = "stream/event")]
    Event {
        /// The session the event belongs to.
        session: SessionId,
        /// The event itself.
        event: Event,
    },
    /// A live observation for subscribers. No replay or acknowledgement is required.
    #[serde(rename = "turn/progress")]
    TurnProgress {
        /// Session whose work was observed.
        session: SessionId,
        /// Never apply a late observation to a newer turn.
        turn: hephaestus_events::TurnId,
        /// Ephemeral state keyed to the event that prompted it.
        progress: TurnProgress,
    },
    /// A tool call awaiting a human decision. Nothing generates these until `core` lands
    /// (docs/design/server-crate.md §7).
    #[serde(rename = "approval/request")]
    ApprovalRequest {
        /// The approval being requested.
        approval: ApprovalId,
        /// The session the call belongs to.
        session: SessionId,
        /// What is being asked, and why.
        request: ApprovalPrompt,
    },
    /// A pending approval is over — answered, timed out, or cancelled. Sent to every connection
    /// that was sent the `approval/request`, including whichever one answered it.
    #[serde(rename = "approval/resolved")]
    ApprovalResolved {
        /// The approval that is no longer pending.
        approval: ApprovalId,
        /// The session it belonged to.
        session: SessionId,
    },
    /// The model is asking the human one to four multiple-choice questions through the
    /// `ask_user` tool, and its turn is blocked until they answer. Sent to every connection
    /// subscribed to `session` — the same set an `approval/request` for it would reach — and
    /// re-sent to a connection that subscribes while the question is still open. Answered with
    /// `question/respond`, whose `answers` hold one entry per question, in this order.
    #[serde(rename = "question/request")]
    QuestionRequest {
        /// The question set being asked. What `question/respond` and `question/resolved` both
        /// quote.
        question: QuestionId,
        /// The session whose turn is waiting.
        session: SessionId,
        /// The questions, 1 to 4, in the order the answers must come back in.
        questions: Vec<QuestionPrompt>,
    },
    /// A pending question set is over — answered, dismissed, timed out, cancelled by an
    /// interrupt, or dropped because nobody is left to hear it. Sent to every connection that was
    /// sent the `question/request`, including whichever one answered it. Thin on purpose, like
    /// `approval/resolved`: what the human said is the tool's result in the session's log, not
    /// something to carry twice.
    #[serde(rename = "question/resolved")]
    QuestionResolved {
        /// The question set that is no longer pending.
        question: QuestionId,
        /// The session it belonged to.
        session: SessionId,
    },
}

impl Notification {
    /// The method string, matching the serde rename exactly. Mirrors `Request::method()`
    /// (`crates/protocol/src/request.rs:225`); `notification_methods_census` derives its
    /// variant-to-string mapping by CALLING this accessor rather than re-typing the strings
    /// inline, so there is exactly one hand-maintained mapping instead of two that could
    /// drift together. Exhaustive, no `_` arm: adding a variant without extending this match
    /// is a compile error — the same discipline Global Constraint 2 requires of a `match` on
    /// `ContentBlock`.
    pub fn method(&self) -> &'static str {
        match self {
            Notification::Event { .. } => "stream/event",
            Notification::TurnProgress { .. } => "turn/progress",
            Notification::ApprovalRequest { .. } => "approval/request",
            Notification::ApprovalResolved { .. } => "approval/resolved",
            Notification::QuestionRequest { .. } => "question/request",
            Notification::QuestionResolved { .. } => "question/resolved",
        }
    }

    /// Every notification method this protocol version defines, in declaration order.
    /// Hand-maintained and pinned by `notification_methods_census` — the same discipline as
    /// `Request::METHODS` and `SurfaceEvent::NAMES`. It exists now because notifications are
    /// about to be decoded by a second client in a second language (gui.md §4.2's `ts-rs`
    /// drift test), and a list nothing checks is a list that drifts.
    pub const METHODS: &'static [&'static str] = &[
        "stream/event",
        "turn/progress",
        "approval/request",
        "approval/resolved",
        "question/request",
        "question/resolved",
    ];
}

/// The pending shell command cannot count toward this turn's selected checks.
/// Bash always starts in the session directory. A shell `cd` is part of the command.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct CheckMismatch {
    /// Fixed session working directory used by bash.
    pub cwd: String,
    /// The exact commands chosen at submission.
    pub commands: Vec<String>,
}

/// What is being asked, and why.
///
/// Opaque strings and one opaque `Value`: `protocol` must not know about tools, sandboxes, or
/// policies. It only has to carry enough for a human to answer the question honestly.
///
/// **The WHAT and the WHY are different fields, and both are required.** Amended 2026-08-22
/// (docs/design/server-crate.md §6.4.5a): this struct originally carried only `call` +
/// `summary` + `policy`, so `server` dropped the tool name and arguments `core`'s
/// `ApprovalPrompt` already had, and a client physically could not show what it was being
/// asked to authorise — a user approving `curl …` saw only a tool-call id and the policy's
/// reason text. An approval prompt that cannot name the command is worse than no prompt: it
/// trains a human to say yes to nothing in particular.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct ApprovalPrompt {
    /// Advisory only. A selection never authorizes execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub check_mismatch: Option<CheckMismatch>,
    /// The selected command matched exactly. Execution still requires a decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub matched_check: Option<String>,
    /// The call awaiting approval — the correlation handle `approval/respond` is answered
    /// against, NOT something a human can read a command out of.
    pub call: ToolCallId,
    /// The tool's name as the model issued it (`bash`, `write`, …). Half of the WHAT: it tells
    /// the client which argument actually matters and how to present it.
    pub name: String,
    /// The call's arguments, **verbatim** — byte for byte what would be executed if the human
    /// says yes. The other half of the WHAT, and the thing actually being authorised. Servers
    /// must not summarise, elide, or truncate here: what a human approves and what runs have
    /// to be the same text. `unknown`, never `any` (spec §3.4 rule 1, same as
    /// `hephaestus_events::ToolCallRef.args`) — a malformed `args` must force a narrowing at
    /// the approval panel, not silently render as an empty command.
    #[ts(type = "unknown")]
    pub args: serde_json::Value,
    /// A human-readable summary of why the policy stopped this call — the WHY. Secondary to
    /// `name`/`args`: it explains the question, it does not answer "what would run".
    pub summary: String,
    /// The policy that triggered the approval requirement.
    pub policy: String,
}

/// Identifies one approval request, correlating a prompt with its eventual response.
///
/// Branded `number`, not `string` — same divergence as `hephaestus_events::Seq`/`TurnId`
/// (`#[serde(transparent)]` over a `u64`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number & { readonly __brand: \"ApprovalId\" }")]
pub struct ApprovalId(pub u64);

/// Identifies one `ask_user` question set, correlating a `question/request` with its eventual
/// `question/respond` and `question/resolved`. Minted by the server, strictly increasing for the
/// process's lifetime and never reused — the `ApprovalId` rule, for the same reason: under
/// multi-client attach the same id is quoted to every subscribed connection and any of them may
/// answer it.
///
/// Branded `number`, not `string` — `ApprovalId`'s own divergence (`#[serde(transparent)]` over a
/// `u64`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(type = "number & { readonly __brand: \"QuestionId\" }")]
pub struct QuestionId(pub u64);

/// One question of a `question/request`: what the model asked and the choices it offered. The
/// WIRE copy of `hephaestus_tools::Question` — a deliberate second declaration, since `protocol`
/// depends only on `events`; `server` maps between the two. The human may always answer in free
/// text instead of picking an option, so a client offers a text box whatever `options` holds.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct QuestionPrompt {
    /// The question itself. Never empty.
    pub question: String,
    /// A short label for the question (at most 12 characters), when the model gave one.
    pub header: Option<String>,
    /// The choices, 2 to 4, each `label` unique within the question. The first is the one the
    /// model recommends.
    pub options: Vec<QuestionOption>,
    /// Whether the human may pick more than one option.
    pub multiple: bool,
}

/// One choice of a [`QuestionPrompt`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct QuestionOption {
    /// What the choice is called. An answer's `selected` names it exactly.
    pub label: String,
    /// What picking it means, when the model said.
    pub description: Option<String>,
}

/// The human's answer to one [`QuestionPrompt`], as `question/respond` carries it: the options
/// they picked, text they typed, or both. The server refuses an answer with neither (a label or a
/// non-empty text is required), a label the question does not offer, and more than one label for a
/// question whose `multiple` is false.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct QuestionAnswer {
    /// The labels of the options picked, exactly as the prompt spelled them. Empty when the human
    /// typed an answer instead.
    pub selected: Vec<String>,
    /// What the human typed, when they typed anything.
    pub text: Option<String>,
}

/// What this build serves, advertised at `initialize` (docs/design/server-crate.md §5.2).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct Capabilities {
    /// Capabilities this build serves.
    pub served: Vec<Capability>,
    /// Methods this protocol version defines that this build does NOT serve. Advertised at
    /// `initialize` so a client greys out its UI instead of learning by error.
    pub not_yet_served: Vec<Capability>,
}

/// One capability named in docs/design/server-crate.md §5.3.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// `session/create`, `session/resume`, `session/list`, `session/close`, `session/delete`,
    /// `session/setMode` (docs/design/permission-modes.md §6.1's doc repair, Amendment 5 —
    /// `session/delete` had been silently omitted here since that method landed),
    /// `session/fork` (the fork/rewind brief, 2026-10-06).
    Sessions,
    /// `log/append`.
    Append,
    /// `log/events`, `log/eventsBySeq`, `stream/subscribe`, `stream/unsubscribe`.
    EventStream,
    /// `log/context`.
    Projection,
    /// `turn/submit`.
    TurnExecution,
    /// `turn/steer`, `turn/interrupt`.
    Steering,
    /// `approval/respond`.
    Approvals,
    /// `turn/compact`.
    Compaction,
    /// `models/list` (spec §4.2/§5.2), `websearch/key` (docs/design/websearch.md — daemon-level
    /// provider configuration, session-less like the roster, so it joins this arm rather than
    /// minting one the spec does not name) and `mcp/servers` (the MCP-in-Settings spec — daemon-level
    /// MCP server configuration, session-less in the same way, joining for the same reason).
    /// Its own capability rather than
    /// `Request::capability() -> None`: `None` is reserved for `initialize`, the one method
    /// that runs before capability negotiation exists — widening that hole to a second method
    /// would make "every method is gated" false.
    Models,
    /// `blob/put`, `blob/get` (Task 15, spec §2.4/§5.2). One capability covering both: splitting
    /// them across `Append` (a write) and `EventStream` (a read) would spread one client-facing
    /// affordance — paste an image — across two capability checks, so a client could not grey
    /// out one button with one test.
    Blobs,
    /// `turn/diff` (diffs-plan.md Task 8, diffs.md §5.3) and `workspace/undoRestore` (the
    /// fork/rewind brief, 2026-10-06 — it drives the same `vcs` crate, so it takes the same arm
    /// rather than minting one). Served in BOTH splits, unconditionally
    /// — the same standing as `Models` and `Blobs`: the test it passes is "a build with the
    /// `vcs` crate linked, i.e. every build", not anything about the control inbox. `turn/diff`
    /// reads two object ids out of a stored event and shells out to `git`; a bare `Server::new`
    /// answers it as honestly as a `Server::with_controls` can.
    Diffs,
    /// `skill/list` (skills-plan.md Task 11, docs/design/skills.md §7.2). Served in BOTH
    /// splits, unconditionally — the exact `Diffs` reasoning restated (skills.md §7.2 quotes
    /// it verbatim): the test this passes is "this binary can read directories," a fact about
    /// the build, not about whether the control inbox exists. A bare `Server::new` answers
    /// `skill/list` as honestly as a `Server::with_controls` does.
    Skills,
}

impl Capabilities {
    /// The split as of core-crate-plan.md Task 10: `TurnExecution` moves to `served` —
    /// `turn/submit` now runs a real turn end to end. `Steering`, `Approvals`, and `Compaction`
    /// stay `not_yet_served`.
    ///
    /// Task 10's plan text called for moving `Steering` and `Approvals` here too. Both were
    /// held back — RAISED, not silently done, see `.superpowers/sdd/core-task-10-report.md`:
    /// `Server::handle` is a synchronous call that returns `Vec<ServerMessage>` only once the
    /// whole turn is over (core-crate.md §3.1's buffered-drain fan-out — notifications, turn
    /// events included, are held back and flushed only after `run_turn` returns). A client
    /// cannot answer `approval/request` before it has been shown the notification, and it
    /// cannot be shown the notification before the turn — which is waiting on that very answer
    /// — finishes. `turn/steer` mid-turn has the identical shape: the only live `core::Agent`
    /// exists on the stack inside the one `handle()` call already running the turn, so a
    /// second, concurrent `handle()` call has nothing in-memory to enqueue into. Both are
    /// genuine deadlocks under the current transport (server-crate.md's `transport.rs` module
    /// doc already flags exactly this precondition), not something a local workaround in this
    /// task can fix — the fix is the reader/writer-thread split server-crate.md §6.1
    /// specifies, which is out of a "server wiring" task's scope.
    ///
    /// *(Amended 2026-08-22: that split landed as spec §6.4 — a `Server` constructed WITH
    /// the control inbox advertises [`Capabilities::v1_with_controls`] instead. The deadlock
    /// rationale above remains correct for exactly the servers that still advertise THIS
    /// split: bare `Server::new`/`with_ingredients` builds, whose `handle` is still a
    /// synchronous collector with no reader thread behind it.)*
    pub fn v1_without_loop() -> Self {
        Capabilities {
            served: vec![
                Capability::Sessions,
                Capability::Append,
                Capability::EventStream,
                Capability::Projection,
                Capability::TurnExecution,
                // `Models` (spec §5.1/§5.2, Task 9): served in BOTH splits — `models/list`
                // depends on neither the store nor the control inbox, so a build with any
                // `ingredients` at all can honestly serve it.
                Capability::Models,
                // `Blobs` (spec §5.1/§5.2, Task 15): served in BOTH splits — neither
                // `blob/put` nor `blob/get` depends on the control inbox, and a build with the
                // `blobs` table (i.e. any build, since `DB_SCHEMA_VERSION` fails closed) can
                // serve them.
                Capability::Blobs,
                // `Diffs` (diffs.md §5.3, diffs-plan.md Task 8): served in BOTH splits — a
                // build with the `vcs` crate linked, i.e. every build, can serve `turn/diff`.
                Capability::Diffs,
                // `Compaction` (compaction.md §6.3, compaction-plan.md Task 9): served in BOTH
                // splits — the fourth capability to join `Models`/`Blobs`/`Diffs` on that axis.
                // `turn/compact` needs no control inbox: it reads a log, decides a cut, maybe
                // makes one blocking provider call, and appends — a build that can read a log
                // and reach a provider, i.e. every build. The actual blocker was
                // server-crate.md §4.2a (a `Shadow::Replace` over a step with an undispatched
                // declared call), cleared by compaction-plan.md Task 1 eight tasks before this
                // flip, not anything about threading.
                Capability::Compaction,
                // `Skills` (skills.md §7.2, skills-plan.md Task 11): served in BOTH splits —
                // the fifth capability on that axis. `skill/list` needs no control inbox: it
                // scans the ranked skill roots off the session's own cwd, a build that can read
                // a directory, i.e. every build.
                Capability::Skills,
            ],
            not_yet_served: vec![Capability::Steering, Capability::Approvals],
        }
    }

    /// The split for a `Server` constructed with a control inbox under the §6.4
    /// reader/writer split (docs/design/server-crate.md §6.4.6): `served` gains `Steering`
    /// (the whole `turn/steer` + `turn/interrupt` method family) and `Approvals`.
    /// `Compaction` now joins them (compaction.md §6.3, compaction-plan.md Task 9) — served in
    /// BOTH splits unconditionally, same reasoning as `v1_without_loop`'s copy of this
    /// comment. **`not_yet_served` is empty as of this task**: this is the first split in this
    /// project's history to serve every capability the protocol defines
    /// (compaction.md §6.3's own milestone note).
    ///
    /// Which split a `Server` advertises is decided by HOW IT WAS CONSTRUCTED (spec §6.4.6's
    /// construction-decides rule): only a `Server` actually running under the split — built
    /// with the control inbox by `serve` — advertises this; a bare `Server::new` keeps
    /// [`Capabilities::v1_without_loop`], honestly, because its served-path approver is still
    /// `DenyingApprover` and it has no channel to consume a mid-turn control frame.
    pub fn v1_with_controls() -> Self {
        Capabilities {
            served: vec![
                Capability::Sessions,
                Capability::Append,
                Capability::EventStream,
                Capability::Projection,
                Capability::TurnExecution,
                Capability::Steering,
                Capability::Approvals,
                // `Models` (spec §5.1/§5.2, Task 9): served in BOTH splits, same reasoning as
                // `v1_without_loop`'s copy of this comment.
                Capability::Models,
                // `Blobs` (Task 15): served in BOTH splits, same reasoning as
                // `v1_without_loop`'s copy of this comment.
                Capability::Blobs,
                // `Diffs` (diffs.md §5.3, diffs-plan.md Task 8): served in BOTH splits, same
                // reasoning as `v1_without_loop`'s copy of this comment.
                Capability::Diffs,
                // `Compaction` (compaction.md §6.3, compaction-plan.md Task 9): served in BOTH
                // splits, same reasoning as `v1_without_loop`'s copy of this comment.
                Capability::Compaction,
                // `Skills` (skills.md §7.2, skills-plan.md Task 11): served in BOTH splits,
                // same reasoning as `v1_without_loop`'s copy of this comment.
                Capability::Skills,
            ],
            not_yet_served: vec![],
        }
    }

    /// Whether this build serves `cap`.
    pub fn serves(&self, cap: Capability) -> bool {
        self.served.contains(&cap)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use hephaestus_events::{Preamble, SurfaceEvent, SystemPrompt};

    use super::*;
    use crate::error::codes;

    fn sample_event() -> Event {
        Event {
            seq: hephaestus_events::Seq(0),
            session: SessionId::new("s1"),
            at: hephaestus_events::Timestamp(0),
            body: hephaestus_events::EventBody::Surface(SurfaceEvent::Preamble(Preamble {
                system_prompt: SystemPrompt("you are a helpful agent".to_string()),
                tools: vec![],
            })),
        }
    }

    #[test]
    fn version_field_rejects_anything_but_2_0() {
        assert!(serde_json::from_str::<JsonRpcVersion>(r#""1.0""#).is_err());
        assert!(serde_json::from_str::<JsonRpcVersion>(r#""2""#).is_err());
        assert!(serde_json::from_str::<JsonRpcVersion>(r#""2.0""#).is_ok());
    }

    /// `version_field_rejects_anything_but_2_0` only exercises `JsonRpcVersion` in isolation.
    /// The `jsonrpc` field is actually decoded alongside `#[serde(flatten)]` in `ClientMessage`,
    /// and through untagged buffering + flatten in `ServerMessage` — neither path is guaranteed
    /// to preserve a hand-written `Deserialize`'s error once serde's `ContentDeserializer` is
    /// involved. This test proves rejection survives both real envelope paths, with a positive
    /// control on each to prove the rejections are about the version and not the frame shape.
    #[test]
    fn envelope_rejects_wrong_jsonrpc_version() {
        // ClientMessage: `jsonrpc` flattened alongside `Request` via `#[serde(flatten)]`.
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"jsonrpc":"1.0","id":1,"method":"initialize","params":{"protocol_version":0,"client":"c"}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"jsonrpc":"2","id":1,"method":"initialize","params":{"protocol_version":0,"client":"c"}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<ClientMessage>(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":0,"client":"c"}}"#
        )
        .is_ok());

        // ServerMessage: `jsonrpc` decoded through untagged buffering + flatten on the
        // `JsonRpcResponse` arm. `Response` is internally tagged (`tag = "type"`), so
        // `Response::Unsubscribed` serializes as `{"type":"unsubscribed","session":"s1"}`,
        // giving `"result":{"type":"unsubscribed","session":"s1"}` once flattened.
        assert!(
            serde_json::from_str::<ServerMessage>(
                r#"{"jsonrpc":"1.0","id":1,"result":{"type":"unsubscribed","session":"s1"}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<ServerMessage>(
                r#"{"jsonrpc":"2.0","id":1,"result":{"type":"unsubscribed","session":"s1"}}"#
            )
            .is_ok()
        );
    }

    #[test]
    fn request_serializes_as_method_and_params() {
        let msg = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(1)),
            request: Request::Initialize {
                protocol_version: 0,
                client: "c".to_string(),
            },
        };
        let json = serde_json::to_string(&msg).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["id", "jsonrpc", "method", "params"]);

        let round_tripped: ClientMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, msg);
    }

    #[test]
    fn request_id_accepts_numbers_and_strings() {
        let n = RequestId::Number(42);
        let json = serde_json::to_string(&n).unwrap();
        assert_eq!(json, "42");
        assert_eq!(serde_json::from_str::<RequestId>(&json).unwrap(), n);

        let t = RequestId::Text("abc".to_string());
        let json = serde_json::to_string(&t).unwrap();
        assert_eq!(json, "\"abc\"");
        assert_eq!(serde_json::from_str::<RequestId>(&json).unwrap(), t);
    }

    #[test]
    fn notification_has_no_id() {
        let note = JsonRpcNotification {
            jsonrpc: JsonRpcVersion,
            notification: Notification::Event {
                session: SessionId::new("s1"),
                event: sample_event(),
            },
        };
        let json = serde_json::to_string(&note).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(!value.as_object().unwrap().contains_key("id"));
        assert!(json.contains("\"method\":\"stream/event\""));
    }

    /// PINNED WIRE SHAPE for `approval/resolved` (protocol-amendments-gui.md §1.5, Ruling A5).
    /// Deliberately thin — `{approval, session}` and nothing else, both directions. No
    /// `outcome` field: the answer is already durable on the stream as `ApprovalDecided`, and
    /// carrying it here too would be two sources for one fact.
    #[test]
    fn approval_resolved_serde_shape() {
        let note = Notification::ApprovalResolved {
            approval: ApprovalId(3),
            session: SessionId::new("s1"),
        };

        let json = serde_json::to_string(&note).unwrap();
        assert_eq!(
            json,
            r#"{"method":"approval/resolved","params":{"approval":3,"session":"s1"}}"#
        );

        let decoded: Notification = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, note);
    }

    /// Same discipline as `Request::methods_census` (request.rs:594) — `from_variants` is
    /// derived by CALLING `Notification::method()`, never by re-typing the method strings in
    /// this test, so there is one hand-maintained mapping (the accessor's match) instead of
    /// two that could drift together while still agreeing with each other. That alone is not
    /// enough, though: a hand-maintained `method()` arm and a hand-maintained `METHODS` entry
    /// can BOTH be "fixed" to the same wrong string while the real `#[serde(rename)]` tag
    /// says something else — set equality between two hand-written lists never notices,
    /// because neither one touches serde. So every sample below is ALSO checked against
    /// `serde_json::to_value`'s actual `"method"` field — the same technique
    /// `Request::method_names_match_the_spec_table` (request.rs:427) uses to tie `method()`
    /// to the wire rather than to a second opinion of itself.
    #[test]
    fn notification_methods_census() {
        let samples: Vec<Notification> = vec![
            Notification::Event {
                session: SessionId::new("s1"),
                event: sample_event(),
            },
            Notification::TurnProgress {
                session: SessionId::new("s1"),
                turn: hephaestus_events::TurnId(0),
                progress: TurnProgress::Ollama {
                    request: hephaestus_events::Seq(1),
                    loaded: true,
                },
            },
            Notification::ApprovalRequest {
                approval: ApprovalId(0),
                session: SessionId::new("s1"),
                request: ApprovalPrompt {
                    check_mismatch: None,
                    matched_check: None,
                    call: ToolCallId::new("call_1"),
                    name: "bash".to_string(),
                    args: serde_json::json!({}),
                    summary: "why".to_string(),
                    policy: "tool-policy".to_string(),
                },
            },
            Notification::ApprovalResolved {
                approval: ApprovalId(0),
                session: SessionId::new("s1"),
            },
            Notification::QuestionRequest {
                question: QuestionId(0),
                session: SessionId::new("s1"),
                questions: vec![sample_question_prompt()],
            },
            Notification::QuestionResolved {
                question: QuestionId(0),
                session: SessionId::new("s1"),
            },
        ];

        // The serialized TRUTH, per sample. Without this loop the two assertions below would
        // compare `method()`'s opinion against `METHODS`' opinion and nothing else — a
        // variant whose wire tag drifted while both were hand-fixed to agree on some other
        // string would sail through. This is what makes it a census of the wire, not of
        // itself.
        for note in &samples {
            let value = serde_json::to_value(note).unwrap();
            let wire_method = value
                .get("method")
                .and_then(|v| v.as_str())
                .expect("Notification JSON carries a `method` field");
            assert_eq!(
                wire_method,
                note.method(),
                "Notification::method() must match the serde-serialized wire tag"
            );
        }

        let from_variants: BTreeSet<&'static str> =
            samples.iter().map(Notification::method).collect();
        let from_const: BTreeSet<&'static str> = Notification::METHODS.iter().copied().collect();
        assert_eq!(
            from_variants, from_const,
            "Notification::METHODS must agree with method() exactly, both directions"
        );
        assert_eq!(
            Notification::METHODS.len(),
            from_const.len(),
            "Notification::METHODS must contain no duplicates"
        );
        assert_eq!(
            samples.len(),
            Notification::METHODS.len(),
            "one sample per declared method, no more, no fewer"
        );
    }

    /// The one prompt every question test below builds from: two options, a header, one
    /// described and one bare, so every optional member is exercised in both states.
    fn sample_question_prompt() -> QuestionPrompt {
        QuestionPrompt {
            question: "Which database?".to_string(),
            header: Some("Database".to_string()),
            options: vec![
                QuestionOption {
                    label: "SQLite".to_string(),
                    description: Some("one file".to_string()),
                },
                QuestionOption {
                    label: "Postgres".to_string(),
                    description: None,
                },
            ],
            multiple: false,
        }
    }

    /// PINNED WIRE SHAPE for `question/request` (the ask_user spec, 2026-10-06): `{question,
    /// session, questions}` and nothing else, every optional member present as `null` rather than
    /// absent, in both directions. The web and TUI clients are written against exactly this text.
    #[test]
    fn question_request_serde_shape() {
        let note = Notification::QuestionRequest {
            question: QuestionId(4),
            session: SessionId::new("s1"),
            questions: vec![
                sample_question_prompt(),
                QuestionPrompt {
                    question: "Keep the old table?".to_string(),
                    header: None,
                    options: vec![
                        QuestionOption {
                            label: "Yes".to_string(),
                            description: None,
                        },
                        QuestionOption {
                            label: "No".to_string(),
                            description: None,
                        },
                    ],
                    multiple: true,
                },
            ],
        };

        let json = serde_json::to_string(&note).unwrap();
        assert_eq!(
            json,
            concat!(
                r#"{"method":"question/request","params":{"question":4,"session":"s1","questions":["#,
                r#"{"question":"Which database?","header":"Database","options":["#,
                r#"{"label":"SQLite","description":"one file"},"#,
                r#"{"label":"Postgres","description":null}],"multiple":false},"#,
                r#"{"question":"Keep the old table?","header":null,"options":["#,
                r#"{"label":"Yes","description":null},"#,
                r#"{"label":"No","description":null}],"multiple":true}]}}"#
            )
        );
        let decoded: Notification = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, note);
    }

    /// PINNED WIRE SHAPE for `question/resolved`: `{question, session}` and nothing else — thin
    /// like `approval/resolved`, with no `outcome` (what the human said is the tool result in the
    /// log, and two sources for one fact is how they come to disagree).
    #[test]
    fn question_resolved_serde_shape() {
        let note = Notification::QuestionResolved {
            question: QuestionId(3),
            session: SessionId::new("s1"),
        };
        let json = serde_json::to_string(&note).unwrap();
        assert_eq!(
            json,
            r#"{"method":"question/resolved","params":{"question":3,"session":"s1"}}"#
        );
        let decoded: Notification = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, note);
    }

    /// An answer is `{selected, text}`: both required keys of the TypeScript type, `text` a
    /// `null` when nothing was typed — and a client that omits `text` still decodes (serde's
    /// `Option` default), as the REPL conformance tool will.
    #[test]
    fn question_answer_serde_shape() {
        let answer = QuestionAnswer {
            selected: vec!["SQLite".to_string()],
            text: None,
        };
        let json = serde_json::to_string(&answer).unwrap();
        assert_eq!(json, r#"{"selected":["SQLite"],"text":null}"#);
        assert_eq!(
            serde_json::from_str::<QuestionAnswer>(r#"{"selected":["SQLite"]}"#).unwrap(),
            answer
        );
        assert!(
            serde_json::from_str::<QuestionAnswer>(r#"{"text":"anything"}"#).is_err(),
            "`selected` is required: an answer is always a (possibly empty) list of labels"
        );
    }

    #[test]
    fn server_message_untagged_discrimination() {
        let response = JsonRpcResponse {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(1)),
            outcome: Outcome::Error(RpcError::invalid_request("bad")),
        };
        let response_json = serde_json::to_string(&response).unwrap();
        match serde_json::from_str::<ServerMessage>(&response_json).unwrap() {
            ServerMessage::Response(r) => assert_eq!(r, response),
            ServerMessage::Notification(_) => panic!("decoded a response as a notification"),
        }

        let notification = JsonRpcNotification {
            jsonrpc: JsonRpcVersion,
            notification: Notification::Event {
                session: SessionId::new("s1"),
                event: sample_event(),
            },
        };
        let notification_json = serde_json::to_string(&notification).unwrap();
        match serde_json::from_str::<ServerMessage>(&notification_json).unwrap() {
            ServerMessage::Notification(n) => assert_eq!(n, notification),
            ServerMessage::Response(_) => panic!("decoded a notification as a response"),
        }
    }

    #[test]
    fn v1_capabilities_split_matches_the_spec() {
        let caps = Capabilities::v1_without_loop();
        assert_eq!(
            caps.served,
            vec![
                Capability::Sessions,
                Capability::Append,
                Capability::EventStream,
                Capability::Projection,
                Capability::TurnExecution,
                Capability::Models,
                Capability::Blobs,
                Capability::Diffs,
                Capability::Compaction,
                Capability::Skills,
            ]
        );
        // Compaction moved into `served` (compaction.md §6.3, compaction-plan.md Task 9);
        // `Skills` joined it (skills.md §7.2, skills-plan.md Task 11); `Steering` and
        // `Approvals` are the only capabilities this split still owes.
        assert_eq!(
            caps.not_yet_served,
            vec![Capability::Steering, Capability::Approvals]
        );

        let all: BTreeSet<Capability> = [
            Capability::Sessions,
            Capability::Append,
            Capability::EventStream,
            Capability::Projection,
            Capability::TurnExecution,
            Capability::Steering,
            Capability::Approvals,
            Capability::Compaction,
            Capability::Models,
            Capability::Blobs,
            Capability::Diffs,
            Capability::Skills,
        ]
        .into_iter()
        .collect();

        let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
        let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();

        // Disjoint AND covering: a new `Capability` variant that is neither served nor
        // declared unserved fails the coverage half of this assertion.
        assert!(served.is_disjoint(&not_yet));
        assert_eq!(&served | &not_yet, all);
    }

    #[test]
    fn serves_predicate() {
        let caps = Capabilities::v1_without_loop();
        assert!(caps.serves(Capability::Sessions));
        assert!(caps.serves(Capability::TurnExecution));
        assert!(!caps.serves(Capability::Steering));
    }

    /// Server-split-plan Task 1: `v1_with_controls` (spec §6.4.6) partitions the SAME
    /// capability universe as `v1_without_loop` — disjoint and covering — with `Steering` and
    /// `Approvals` moved into `served`. As of compaction-plan.md Task 9, `Compaction` is no
    /// longer the exception either: it is served in both splits, so `not_yet_served` here is
    /// asserted EMPTY deliberately (compaction.md §6.3's predicted consequence) — the
    /// controls-bearing build now serves every capability the protocol defines.
    #[test]
    fn v1_with_controls_partitions_the_same_universe() {
        let with = Capabilities::v1_with_controls();
        let without = Capabilities::v1_without_loop();

        let universe = |caps: &Capabilities| -> BTreeSet<Capability> {
            caps.served
                .iter()
                .chain(caps.not_yet_served.iter())
                .copied()
                .collect()
        };
        assert_eq!(
            universe(&with),
            universe(&without),
            "both splits must partition the same capability universe"
        );

        let served: BTreeSet<Capability> = with.served.iter().copied().collect();
        let not_yet: BTreeSet<Capability> = with.not_yet_served.iter().copied().collect();
        assert!(served.is_disjoint(&not_yet));
        assert_eq!(&served | &not_yet, universe(&without));

        assert!(with.serves(Capability::Steering));
        assert!(with.serves(Capability::Approvals));
        assert!(with.serves(Capability::Compaction));
        assert!(
            with.not_yet_served.is_empty(),
            "v1_with_controls().not_yet_served must be empty as of compaction-plan.md Task 9"
        );
    }

    /// Spec §5.1's table (Task 9, extended by Task 15): `Models` and `Blobs` are both served in
    /// BOTH splits, and adding either must not break either split's disjoint-and-covering
    /// partition of `Capability`'s full set (the same census discipline
    /// `v1_with_controls_partitions_the_same_universe` above already applies).
    #[test]
    fn capabilities_partition_the_same_universe() {
        for caps in [
            Capabilities::v1_without_loop(),
            Capabilities::v1_with_controls(),
        ] {
            assert!(
                caps.serves(Capability::Models),
                "Models must be served in every split"
            );
            assert!(
                caps.serves(Capability::Blobs),
                "Blobs must be served in every split"
            );
            assert!(
                caps.serves(Capability::Diffs),
                "Diffs must be served in every split"
            );
            assert!(
                caps.serves(Capability::Compaction),
                "Compaction must be served in every split (compaction.md §6.3, Task 9)"
            );
            assert!(
                caps.serves(Capability::Skills),
                "Skills must be served in every split (skills.md §7.2, Task 11)"
            );
            let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
            let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();
            assert!(served.is_disjoint(&not_yet));
        }
    }

    /// Task 15's own named test: `Blobs` is served in both splits (spec §5.1/§5.2), and the two
    /// splits still partition the SAME `Capability` universe disjointly and completely with it
    /// added — a new capability that is served in one split and merely present via
    /// `not_yet_served` in the other would still pass a naive `serves()` check while silently
    /// widening one split's universe relative to the other's.
    #[test]
    fn blobs_capability_is_served_in_both_splits_and_the_splits_still_partition() {
        let with = Capabilities::v1_with_controls();
        let without = Capabilities::v1_without_loop();

        assert!(with.serves(Capability::Blobs));
        assert!(without.serves(Capability::Blobs));

        let universe = |caps: &Capabilities| -> BTreeSet<Capability> {
            caps.served
                .iter()
                .chain(caps.not_yet_served.iter())
                .copied()
                .collect()
        };
        assert_eq!(
            universe(&with),
            universe(&without),
            "both splits must partition the same capability universe, Blobs included"
        );

        for caps in [&with, &without] {
            let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
            let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();
            assert!(served.is_disjoint(&not_yet));
        }
    }

    /// Task 8 (diffs-plan.md), same discipline as `blobs_capability_is_served_in_both_splits_
    /// and_the_splits_still_partition`: `Diffs` is served in both splits (diffs.md §5.3), and
    /// `Diffs` never appears in `not_yet_served` in either split.
    #[test]
    fn diffs_capability_is_served_in_both_splits_and_never_not_yet_served() {
        let with = Capabilities::v1_with_controls();
        let without = Capabilities::v1_without_loop();

        assert!(with.serves(Capability::Diffs));
        assert!(without.serves(Capability::Diffs));
        assert!(!with.not_yet_served.contains(&Capability::Diffs));
        assert!(!without.not_yet_served.contains(&Capability::Diffs));

        let universe = |caps: &Capabilities| -> BTreeSet<Capability> {
            caps.served
                .iter()
                .chain(caps.not_yet_served.iter())
                .copied()
                .collect()
        };
        assert_eq!(
            universe(&with),
            universe(&without),
            "both splits must partition the same capability universe, Diffs included"
        );

        for caps in [&with, &without] {
            let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
            let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();
            assert!(served.is_disjoint(&not_yet));
        }
    }

    /// Superseded by compaction-plan.md Task 9: `Compaction` no longer stays behind when
    /// `TurnExecution` moves — both are served in `v1_without_loop` now (compaction.md §6.3).
    /// Kept as a named test, flipped rather than deleted, so the history of the ruling stays
    /// legible in the test suite the way `v1_with_controls`'s doc comment keeps it legible in
    /// prose.
    #[test]
    fn turn_execution_and_compaction_are_both_served() {
        let caps = Capabilities::v1_without_loop();
        assert!(caps.serves(Capability::TurnExecution));
        assert!(caps.serves(Capability::Compaction));
    }

    /// compaction-plan.md Task 9, same discipline as
    /// `diffs_capability_is_served_in_both_splits_and_never_not_yet_served`: `Compaction` is
    /// served in both splits (compaction.md §6.3), and `Compaction` never appears in
    /// `not_yet_served` in either split.
    #[test]
    fn compaction_capability_is_served_in_both_splits_and_never_not_yet_served() {
        let with = Capabilities::v1_with_controls();
        let without = Capabilities::v1_without_loop();

        assert!(with.serves(Capability::Compaction));
        assert!(without.serves(Capability::Compaction));
        assert!(!with.not_yet_served.contains(&Capability::Compaction));
        assert!(!without.not_yet_served.contains(&Capability::Compaction));

        let universe = |caps: &Capabilities| -> BTreeSet<Capability> {
            caps.served
                .iter()
                .chain(caps.not_yet_served.iter())
                .copied()
                .collect()
        };
        assert_eq!(
            universe(&with),
            universe(&without),
            "both splits must partition the same capability universe, Compaction included"
        );

        for caps in [&with, &without] {
            let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
            let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();
            assert!(served.is_disjoint(&not_yet));
        }
    }

    /// skills-plan.md Task 11, same discipline as
    /// `compaction_capability_is_served_in_both_splits_and_never_not_yet_served`: `Skills` is
    /// served in both splits (skills.md §7.2), and `Skills` never appears in `not_yet_served`
    /// in either split.
    #[test]
    fn skills_capability_is_served_in_both_splits_and_never_not_yet_served() {
        let with = Capabilities::v1_with_controls();
        let without = Capabilities::v1_without_loop();

        assert!(with.serves(Capability::Skills));
        assert!(without.serves(Capability::Skills));
        assert!(!with.not_yet_served.contains(&Capability::Skills));
        assert!(!without.not_yet_served.contains(&Capability::Skills));

        let universe = |caps: &Capabilities| -> BTreeSet<Capability> {
            caps.served
                .iter()
                .chain(caps.not_yet_served.iter())
                .copied()
                .collect()
        };
        assert_eq!(
            universe(&with),
            universe(&without),
            "both splits must partition the same capability universe, Skills included"
        );

        for caps in [&with, &without] {
            let served: BTreeSet<Capability> = caps.served.iter().copied().collect();
            let not_yet: BTreeSet<Capability> = caps.not_yet_served.iter().copied().collect();
            assert!(served.is_disjoint(&not_yet));
        }
    }

    /// PINNED WIRE SHAPE for `approval/request` (docs/design/server-crate.md §6.4.5a,
    /// amended 2026-08-22). The prompt carries FIVE members, and `name`/`args` are two of
    /// them: this test is the tripwire for the bug where the wire prompt was only
    /// `call`/`summary`/`policy` and a human was asked to approve a command the client had
    /// no way to display. `args` round-trips verbatim — no stringification, no truncation.
    #[test]
    fn approval_prompt_pins_name_and_verbatim_args_on_the_wire() {
        let command = "curl -s --max-time 10 \"https://wttr.in/Vancouver?format=j1\"";
        let note = JsonRpcNotification {
            jsonrpc: JsonRpcVersion,
            notification: Notification::ApprovalRequest {
                approval: ApprovalId(7),
                session: SessionId::new("s1"),
                request: ApprovalPrompt {
                    check_mismatch: None,
                    matched_check: None,
                    call: ToolCallId::new("call_yo7r2z80"),
                    name: "bash".to_string(),
                    args: serde_json::json!({ "command": command }),
                    summary: "curl: name or an argument is not a resolvable literal".to_string(),
                    policy: "tool-policy".to_string(),
                },
            },
        };

        let json = serde_json::to_string(&note).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        let request = &value["params"]["request"];
        let mut keys: Vec<&str> = request
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["args", "call", "name", "policy", "summary"]);
        assert_eq!(request["name"], "bash");
        assert_eq!(
            request["args"]["command"], command,
            "the command must survive the wire byte for byte"
        );

        let round_tripped: JsonRpcNotification = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, note);
    }

    /// A prompt missing `name`/`args` is REFUSED at decode rather than silently defaulting to
    /// an empty command — the v1 shape must not decode as a v2 prompt with nothing in it.
    #[test]
    fn a_prompt_without_name_and_args_does_not_decode() {
        assert!(
            serde_json::from_str::<ApprovalPrompt>(
                r#"{"call":"call_1","summary":"why","policy":"tool-policy"}"#
            )
            .is_err()
        );
    }

    // Keeps the `codes` import honest for this module's use of `RpcError::invalid_request`.
    #[test]
    fn invalid_request_uses_the_standard_code() {
        assert_eq!(RpcError::invalid_request("x").code, codes::INVALID_REQUEST);
    }

    /// Test 3 (web-client-plan.md Task 3): `Notification` is adjacently tagged
    /// (`tag = "method", content = "params"`) — its `TS::decl()` must be narrowable by both
    /// keys, so a `serde-compat`-off regression (the landmine spec §3.4 names) fails here.
    #[test]
    fn notification_decl_is_narrowable_by_method_and_params() {
        let decl = Notification::decl(&ts_rs::Config::default());
        assert!(decl.contains("method"), "got: {decl}");
        assert!(decl.contains("params"), "got: {decl}");
    }

    /// Numeric-newtype divergence (Task 3, coordinator addendum item 6): `ApprovalId` wraps a
    /// `u64`, so it is branded `number & {__brand}`, not `string & {__brand}`.
    #[test]
    fn approval_id_is_branded_number_not_string() {
        let decl = ApprovalId::decl(&ts_rs::Config::default());
        assert!(decl.contains("__brand"), "got: {decl}");
        assert!(decl.contains("number"), "got: {decl}");
    }

    /// `QuestionId` is `ApprovalId`'s twin: a `u64` on the wire, branded `number & {__brand}`.
    #[test]
    fn question_id_is_branded_number_not_string() {
        let decl = QuestionId::decl(&ts_rs::Config::default());
        assert!(decl.contains("__brand"), "got: {decl}");
        assert!(decl.contains("QuestionId"), "got: {decl}");
        assert!(decl.contains("number"), "got: {decl}");
        assert_eq!(serde_json::to_string(&QuestionId(9)).unwrap(), "9");
    }
}
