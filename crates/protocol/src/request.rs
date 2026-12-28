//! `Request`: the client -> server method vocabulary (docs/design/server-crate.md §5.3).
//!
//! Adjacently tagged (`tag = "method", content = "params"`) per Global Constraint 14's
//! documented exception — this is literally JSON-RPC's shape. Each variant's `#[serde(rename)]`
//! IS the method name: there is deliberately no separate string table to drift, and `method()`
//! below exists precisely so a change to one without the other is caught by
//! `method_names_match_the_spec_table`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use hephaestus_events::{
    ApprovalDecision, BlobHash, CompactionStrategy, ContentBlock, DrainMode, EventBody, ParentLink,
    PermissionMode, Seq, SessionEndReason, SessionId, SteerChannel, SurfaceRange, Timestamp,
    TurnId,
};

use crate::rpc::{ApprovalId, Capability, QuestionAnswer, QuestionId};

/// Client → server request payload, flattened into `ClientMessage`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "method", content = "params")]
pub enum Request {
    /// The handshake: negotiates the protocol version and identifies the client.
    #[serde(rename = "initialize")]
    Initialize {
        /// The `PROTOCOL_VERSION` the client was built against.
        protocol_version: u32,
        /// A human-readable client identifier.
        client: String,
    },

    /// Starts a brand-new session.
    #[serde(rename = "session/create")]
    CreateSession {
        /// The working directory the session runs in.
        cwd: String,
        /// The model the session starts with.
        model: String,
        /// Child-session link (docs/design.md 2.9), if this session was spawned from another.
        parent: Option<ParentLink>,
        /// Set when this session begins as a fork of another, rather than a fresh spawn.
        forked_from: Option<ParentLink>,
    },
    /// Reopens an existing session's log.
    #[serde(rename = "session/resume")]
    ResumeSession {
        /// The session to resume.
        session: SessionId,
    },
    /// Lists known sessions.
    #[serde(rename = "session/list")]
    ListSessions {
        /// The maximum number of sessions to return.
        limit: u32,
        /// Restricts the listing to sessions with this working directory.
        cwd: Option<String>,
        /// Whether hidden sessions (`session/delete`) are listed (Task 18, spec §3.3). A
        /// REQUIRED field, no `#[serde(default)]`: a client that omits it should break loudly
        /// pre-1.0, the same stance `ListSessions` gaining this field is itself an instance of
        /// (contrast `Initialized.workspace`, server -> client, where absence honestly means
        /// "never told").
        hidden: HiddenFilter,
    },
    /// Closes a session.
    #[serde(rename = "session/close")]
    CloseSession {
        /// The session to close.
        session: SessionId,
        /// Why the session is being closed.
        reason: SessionEndReason,
    },
    /// Hides a session from `session/list`'s default listing (Task 18, spec §3.3). A SOFT
    /// delete: appends `JournalEvent::SessionHidden`; the row and every event survive, and
    /// `session/resume` still works (gui.md §7.4). Ruling C5: does not close the session, and
    /// `session/close` does not hide one — the two are orthogonal. Hiding does not unsubscribe
    /// (a hidden session keeps streaming to anyone watching it) and does not affect the
    /// projection (`SessionHidden` is a journal event; `project()` is journal-blind).
    #[serde(rename = "session/delete")]
    DeleteSession {
        /// The session to hide.
        session: SessionId,
    },

    /// Appends one or more events to a session's log.
    #[serde(rename = "log/append")]
    Append {
        /// The session to append to.
        session: SessionId,
        /// The events to append, in order.
        events: Vec<EventDraft>,
    },
    /// Reads a contiguous range of a session's log.
    #[serde(rename = "log/events")]
    GetEvents {
        /// The session to read from.
        session: SessionId,
        /// The first `Seq` to return.
        from_seq: Seq,
        /// The maximum number of events to return.
        limit: u32,
        /// Restricts the result to these event kinds, when given.
        kinds: Option<Vec<String>>,
    },
    /// Reads specific events by `Seq`.
    #[serde(rename = "log/eventsBySeq")]
    GetEventsBySeq {
        /// The session to read from.
        session: SessionId,
        /// The `Seq`s to fetch.
        seqs: Vec<Seq>,
    },
    /// Reads the model-visible projection of a session's log.
    #[serde(rename = "log/context")]
    GetContext {
        /// The session to project.
        session: SessionId,
    },
    /// Subscribes to a session's live event stream.
    #[serde(rename = "stream/subscribe")]
    Subscribe {
        /// The session to subscribe to.
        session: SessionId,
        /// Replay events from this `Seq` onward before switching to live delivery.
        from_seq: Seq,
    },
    /// Unsubscribes from a session's live event stream.
    #[serde(rename = "stream/unsubscribe")]
    Unsubscribe {
        /// The session to unsubscribe from.
        session: SessionId,
    },

    /// Lists the model profiles this build can serve (spec §4.2, Ruling D1: a method, not a
    /// handshake field — a roster is deployment-scoped, `Capabilities` is version-scoped, and
    /// nothing riding on `initialize` can be capability-gated). No parameters: the roster is a
    /// property of the server, not of anything the client holds. An empty struct rather than a
    /// unit variant so `params` is `{}` and not absent, matching every other adjacently-tagged
    /// method.
    #[serde(rename = "models/list")]
    ListModels {},

    // ---- seams: real methods, `-32000 NotYetServed` until `core` lands (spec §7) ----
    /// Submits a new turn.
    #[serde(rename = "turn/submit")]
    SubmitTurn {
        /// The session the turn belongs to.
        session: SessionId,
        /// The user content that starts the turn.
        content: Vec<ContentBlock>,
        /// Skills to expand into prelude `UserMessage`s ahead of `content` (docs/design/
        /// skills.md §7.1/§7.2, Ruling S13). There is deliberately no `skill/invoke` method —
        /// the skills and the human's message are one submission, one turn, one atomic
        /// validation (§7.1). `#[serde(default)]` so an old client's frame — one built before
        /// this field existed — still deserializes into a legal request; this is ergonomics,
        /// not a compatibility promise, since `PROTOCOL_VERSION`'s bump in this same commit
        /// already refuses that old client at `initialize` before it could send one (skills.md
        /// §7.3).
        #[serde(default)]
        skills: Vec<SkillInvocation>,
        /// How hard the model thinks on THIS turn: one of the `efforts` its `ModelProfileView`
        /// lists (`models/list`), by name. `None` — `null` or absent on the wire — means the
        /// turn does not choose, and the server sends the profile's own default level, or
        /// nothing at all (the model's own default). It applies to every step of this turn
        /// only; there is no session-level setting and no method to change one. A level the
        /// session's model does not list is refused `-32602` before anything is appended, as is
        /// any level for a model that lists none. `#[serde(default)]` for the same reason
        /// `skills` has it: ergonomics for a frame built before this field existed, not a
        /// compatibility promise, since `PROTOCOL_VERSION`'s bump in this same commit already
        /// refuses such a client at `initialize`.
        #[serde(default)]
        effort: Option<String>,
        /// Exact shell commands the user requests as evidence for this turn only.
        /// No implicit execution or approval. Omitted for an ordinary turn.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checks: Option<Vec<String>>,
    },
    /// Steers a running turn, or queues a follow-up.
    #[serde(rename = "turn/steer")]
    Steer {
        /// The session being steered.
        session: SessionId,
        /// Which channel the content arrives on.
        channel: SteerChannel,
        /// How the content should be drained onto the surface.
        drain: DrainMode,
        /// The steering content.
        content: Vec<ContentBlock>,
    },
    /// Interrupts a running turn.
    #[serde(rename = "turn/interrupt")]
    Interrupt {
        /// The session to interrupt.
        session: SessionId,
    },
    /// Renders a turn's workspace diff, derived on demand from the two object ids its
    /// `WorkspaceSnapshotted` event names (docs/design/diffs.md §5.1/§5.2). Answers
    /// `Response::TurnDiff` on success, `ErrorData::NoSnapshot` when no diff can be derived.
    #[serde(rename = "turn/diff")]
    TurnDiff {
        /// The session the turn belongs to.
        session: SessionId,
        /// The turn whose diff is requested.
        turn: TurnId,
        /// Restrict to these repository-relative paths. Empty means every path in the
        /// manifest. Present in v1 because it is the escape hatch for a change set too large
        /// to return whole (diffs.md §5.6), not because a UI ships path filtering.
        paths: Vec<String>,
    },
    /// Compacts a range of a session's history.
    #[serde(rename = "turn/compact")]
    Compact {
        /// The session to compact.
        session: SessionId,
        /// The steps to compact. `None` — the ordinary case, and what a `/compact` command
        /// sends — means the harness chooses the cut (docs/design/compaction.md §3.2). An
        /// explicit range is honoured, and is what makes this method a research affordance
        /// for the replay runner rather than a second copy of the policy.
        range: Option<SurfaceRange>,
        /// `None` runs the escalation (docs/design/compaction.md §4.3). An explicit strategy
        /// runs exactly that tier and does not escalate — which is how an experiment isolates
        /// one tier's contribution.
        strategy: Option<CompactionStrategy>,
    },
    /// Responds to a pending approval request.
    #[serde(rename = "approval/respond")]
    ApprovalResponse {
        /// The approval being answered.
        approval: ApprovalId,
        /// The decision made.
        decision: ApprovalDecision,
    },

    /// Stores one image and returns the content address the client puts in a
    /// `ContentBlock::Image` (Task 15, spec §2.4, Ruling B3). Session-less: a blob is
    /// content-addressed, not scoped to any one session.
    #[serde(rename = "blob/put")]
    PutBlob {
        /// The image, base64 (standard alphabet, padded). Decoded length must not exceed
        /// `blob::MAX_BLOB_BYTES`.
        data: String,
    },
    /// Fetches one stored image by content address — how a resumed session renders.
    #[serde(rename = "blob/get")]
    GetBlob {
        /// The content address to fetch.
        hash: BlobHash,
    },

    /// Lists the skills a session's project would offer (docs/design/skills.md §7.1/§7.2,
    /// Ruling S13). Takes a `session`, never a `cwd` (Global Constraint 24 — the same lesson
    /// `log/export` cost this protocol, gateway-crate.md §9): the server reads the session's
    /// cwd off its own summary, so no client ever hands the daemon a filesystem path. Answers
    /// `Response::Skills`.
    #[serde(rename = "skill/list")]
    ListSkills {
        /// The session whose project directory is scanned.
        session: SessionId,
    },

    /// Sets a session's permission mode (docs/design/permission-modes.md §6.1, Ruling P9).
    /// `Request::Compact`'s shape is the one copied: a session id plus one meaningful enum,
    /// with the serde rename on the variant. The camelCase second segment follows the only
    /// precedent there is — `log/eventsBySeq` — recorded here so a later reviewer does not
    /// re-raise it and rename the method after it is on the wire.
    #[serde(rename = "session/setMode")]
    SetMode {
        /// The session whose mode is being set.
        session: SessionId,
        /// The mode requested.
        mode: PermissionMode,
    },

    /// Manages the web-search provider's API key — the one method of the websearch feature
    /// that carries a secret (docs/design/websearch.md, user rulings 2026-10-03). Its three actions
    /// ask whether a key is configured, store one, or remove it, and every one answers
    /// `Response::WebsearchKey`, which says WHETHER and FROM WHERE a key is configured and
    /// never carries one: a key goes in and never comes back out.
    ///
    /// Daemon-level, not session-scoped: the key belongs to the daemon's credentials file, so
    /// this names no session, can be asked before any session exists, and is never written
    /// (nor is the fact that it was asked) to any session's event log. It maps to
    /// `Capability::Models` — the standing the other session-less, deployment-scoped method
    /// already has — rather than adding a capability arm the spec does not name.
    ///
    /// The params ARE the action enum (a newtype variant over an internally tagged enum), so
    /// `params` is `{"action":"status"}`, `{"action":"set","key":"…"}` or `{"action":"clear"}`,
    /// exactly the spec's shape.
    #[serde(rename = "websearch/key")]
    WebsearchKey(WebsearchKeyAction),

    /// Lists, saves and removes the MCP servers the daemon is configured with — the Settings
    /// sheet's "MCP servers" group (the MCP-in-Settings spec, 2026-10-05). `list` reads every
    /// configured server at every scope (docs/design/mcp.md §4.2); `save` and `remove` edit one
    /// server in the USER-scope file only (`$HEPH_STATE_DIR/mcp.json`) — the project's
    /// `.mcp.json` and a `--mcp-config` file are the user's own files, never this method's to
    /// write. Every action answers `Response::McpServers`: the whole roster again plus the path
    /// of the file the edits go to, so a client re-renders from the answer and never merges
    /// into its own copy.
    ///
    /// The second method that carries secrets, and it holds the rule `websearch/key` holds:
    /// `save`'s `env` and `headers` values arrive as `SecretString`s, and the answer names keys
    /// and header NAMES, never a value — a value goes in and never comes back out.
    ///
    /// Daemon-level, not session-scoped: the file belongs to the daemon's state directory, so
    /// this names no session, can be asked before any session exists, and nothing about it can
    /// reach any session's event log. It maps to `Capability::Models` — the standing
    /// `models/list` and `websearch/key` already have — rather than adding a capability arm.
    ///
    /// The params ARE the action enum (a newtype variant over an internally tagged enum), so
    /// `params` is `{"action":"list"}`, `{"action":"save","name":"…","server":{…}}` or
    /// `{"action":"remove","name":"…"}`.
    #[serde(rename = "mcp/servers")]
    McpServers(McpServersAction),

    /// Answers, or dismisses, a pending `question/request` — the human's side of the model's
    /// `ask_user` tool call, whose turn is blocked until one of the two arrives (or the wait
    /// runs out, or the turn is interrupted). Answers `Response::QuestionRecorded`.
    ///
    /// **A control method, exactly like `approval/respond`:** it names no session (the
    /// `QuestionId` is how the server finds the turn), it is gated by the existing
    /// `Capability::Approvals` rather than a new arm, and it is accepted while a turn runs — the
    /// turn being parked on this very answer is the whole point. The first valid answer wins;
    /// the question is then over for every connection (`question/resolved`).
    ///
    /// The server checks `answers` against the questions it asked: one answer per question, each
    /// with at least one selected label or a non-empty text, every label one the question
    /// offered, and more than one label only for a question whose `multiple` is true. A set that
    /// fails is refused `-32602` and the question **stays pending**, so a client can correct and
    /// resend. An unknown or already-resolved `question` is `ErrorData::Question`.
    #[serde(rename = "question/respond")]
    QuestionResponse {
        /// The question set being answered.
        question: QuestionId,
        /// One answer per question, in the order the `question/request` listed them. `None` —
        /// `null` on the wire — means the human dismissed the question set without answering,
        /// which the model is told in so many words.
        answers: Option<Vec<QuestionAnswer>>,
    },

    /// Lists, and removes, what the human has told the daemon to remember with "Allow always" —
    /// the Settings sheet's "Remembered approvals" group (the T2a brief, user ruling 2026-10-06).
    /// Three kinds are listed: a bash command PREFIX for this project (`git push`), a webfetch
    /// host (`example.com`) and the websearch provider (`Tavily web search`); MCP approvals are not
    /// part of this method. Both actions answer `Response::RememberedApprovals`: the whole current
    /// list, so a client re-renders from the answer and never merges into its own copy.
    ///
    /// Daemon-level, not session-scoped: the approvals belong to the daemon's state directory, so
    /// this names no session, can be asked before any session exists, and nothing about it reaches
    /// any session's event log. **It is gated by the existing `Capability::Approvals`** — the arm
    /// `approval/respond` and `question/respond` hold — not a new one: it is about approvals, and
    /// a build that cannot answer approvals has nothing remembered to show.
    ///
    /// The params ARE the action enum (a newtype variant over an internally tagged enum), so
    /// `params` is `{"action":"list"}` or `{"action":"remove","id":"…"}`. `remove` of an `id` that
    /// is not in the list is refused `-32602`, as `mcp/servers`' `remove` of an unknown name is.
    #[serde(rename = "approval/remembered")]
    RememberedApprovals(RememberedApprovalsAction),

    /// Starts a new session that holds an existing session's conversation up to a chosen point,
    /// and optionally puts the workspace files back the way they were at that point (the
    /// fork/rewind brief, user rulings 2026-10-06). The source session is left exactly as it is.
    /// Answers `Response::SessionForked`.
    ///
    /// **Fork** (`restore_files: false`): the new session carries the source's `cwd` and model,
    /// `forked_from` naming the source and the last `Seq` copied, and every source event up to
    /// that point at the SAME `Seq` it had there. No file changes.
    ///
    /// **Rewind** (`restore_files: true`): first the workspace files are restored to how they
    /// were when `before_turn` was submitted — everything changed since, by whoever changed it
    /// (the agent, a bash side effect, the user's own edit); files `.gitignore` ignores are left
    /// alone — and then the fork is made. The files as they were just before the restore are kept
    /// under the `session`/`label` the answer names, and `workspace/undoRestore` puts them back.
    /// The restore covers the WHOLE repository the session's `cwd` is in, not only that
    /// directory.
    ///
    /// Refused `-32010 TurnInFlight` while the source has a live turn — and, for a rewind, while
    /// ANY session of the daemon has one, because the workspace is shared. A rewind of a turn with
    /// no captured snapshot is refused `-32008 NoSnapshot`, exactly as `turn/diff` is. A
    /// `before_turn` the session never had, a `restore_files` with no `before_turn`, and a cut
    /// that falls inside a background task's life are refused `-32602`.
    ///
    /// Gated by `Capability::Sessions`. Git runs on the dispatch thread, as the per-turn snapshot
    /// does.
    #[serde(rename = "session/fork")]
    ForkSession {
        /// The session to fork. It is never changed.
        session: SessionId,
        /// `Some(turn)`: fork BEFORE that turn. The new session holds every event up to the point
        /// where `turn` was submitted — the previous turn's last event and whatever was logged
        /// between the two turns (a mode change, the previous turn's snapshot) — and nothing the
        /// submission of `turn` itself appended. `None`: the whole log. Absent means `None`.
        #[serde(default)]
        before_turn: Option<TurnId>,
        /// `true` also restores the workspace to how it was when `before_turn` was submitted.
        /// Needs `before_turn`. Absent means `false`.
        #[serde(default)]
        restore_files: bool,
    },
    /// Undoes a restore: puts the workspace back the way the safety snapshot named by `session`
    /// and `label` holds it. Answers `Response::WorkspaceRestored`, whose `label` names the safety
    /// snapshot THIS restore took of the files as they are now, so the undo can itself be undone.
    ///
    /// A client never names a git object: it sends back the two strings a
    /// `RestoreSummary` gave it, and the server resolves the snapshot from its own refs. An
    /// unknown `session`/`label` is refused `-32602`; a live turn on any session is refused
    /// `-32010 TurnInFlight`, because the workspace is shared.
    ///
    /// Gated by `Capability::Diffs`, the workspace-snapshot arm `turn/diff` holds. Git runs on the
    /// dispatch thread, as the per-turn snapshot does.
    #[serde(rename = "workspace/undoRestore")]
    UndoRestore {
        /// The session the restore was made from: `RestoreSummary::session`.
        session: SessionId,
        /// Which safety snapshot of that session to restore: `RestoreSummary::label`.
        label: String,
    },
    /// Explicit, bounded preload or release of the session's local Ollama model.
    #[serde(rename = "models/warm")]
    WarmModel {
        /// The server resolves both model tag and origin.
        session: SessionId,
        /// Release a warmed model on explicit user request.
        unload: bool,
    },
    /// Run one previously verified test on disposable copies of a captured turn.
    #[serde(rename = "turn/compare")]
    CompareTest {
        /// Session owning the snapshots.
        session: SessionId,
        /// Turn whose base and head to compare.
        turn: TurnId,
        /// Exact previously passed command, confirmed by the user.
        command: String,
        /// One changed test file to overlay on the base.
        path: String,
        /// Named test whose assertion must fail before and pass after.
        test: String,
    },
    /// One read-only comparison against the running turn's original worktree.
    #[serde(rename = "turn/preview")]
    PreviewTurn {
        /// Session that owns the live turn.
        session: SessionId,
        /// Never substitute a newer turn for the one on screen.
        turn: TurnId,
    },
    /// Search human prompts and changed paths in the sidebar's listed sessions.
    #[serde(rename = "session/search")]
    SearchSessions {
        /// Literal text to find.
        query: String,
        /// Visible roster, at most one page.
        sessions: Vec<SessionId>,
    },
    /// Start or explicitly resume a bounded goal. Acknowledged with TurnSubmitted.
    #[serde(rename = "goal/submit")]
    SubmitGoal {
        /// Conversation that owns this objective.
        session: SessionId,
        /// New objective or an exact reference to a paused attempt.
        request: GoalRequest,
    },
    /// Inspect or stop a goal without waiting for its turn to return.
    #[serde(rename = "goal/control")]
    ControlGoal {
        /// Conversation that owns the goal.
        session: SessionId,
        /// Never stop a replacement goal because of a stale button.
        action: GoalAction,
    },
    /// Page the agent inspector without opening participant sessions.
    #[serde(rename = "team/activity")]
    TeamActivity {
        /// Cursor from the previous page, or null for the newest runs.
        before: Option<u32>,
        /// Include runs owned by hidden sessions when the sidebar shows them.
        include_hidden: bool,
    },
    /// Read the saved team preference or replace it for subsequent runs.
    #[serde(rename = "team/mode")]
    TeamMode {
        /// Omit to read.
        #[serde(default)]
        mode: Option<TeamMode>,
        /// Update the project limits independently of the routing preference.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        limits: Option<TeamLimits>,
    },
    /// A discussion or a workspace team, submitted like a normal user turn.
    #[serde(rename = "team/submit")]
    SubmitTeam {
        /// Parent conversation for the goal and result.
        session: SessionId,
        /// Frozen when the user sends the goal.
        mode: TeamMode,
        /// The shared goal. Prior parent chat is excluded.
        goal: String,
        /// Absent for a discussion. Workspace access applies to this turn only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        access: Option<TeamAccess>,
        /// Explicitly reuse a team checkpoint belonging to this conversation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        continuation: Option<TeamLink>,
        /// Exact user-selected verification commands, in edit mode only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        checks: Option<Vec<String>>,
        /// Optional reasoning effort for each participant.
        #[serde(default)]
        effort: Option<String>,
    },
}

/// Explicit authorization for a finite number of ordinary turns.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalRequest {
    /// Start with a new attempt budget.
    Start {
        /// What the user wants to accomplish.
        objective: String,
        /// Total turns, including the first.
        max_attempts: u8,
        /// Exact commands selected by the user.
        checks: Vec<String>,
        /// Reasoning effort for each attempt.
        effort: Option<String>,
    },
    /// Spend the remaining attempts of the displayed goal.
    Resume {
        /// Most recent attempt seen by the user.
        turn: TurnId,
    },
}

/// The initial turn identifies the goal even when an attempt advances during a click.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum GoalAction {
    /// Read the latest status.
    Get,
    /// Stop the current attempt and keep the objective.
    Pause {
        /// First turn of this goal.
        start: TurnId,
    },
    /// Disarm the goal and remove it from the active conversation view.
    Clear {
        /// First turn of this goal.
        start: TurnId,
    },
}

/// A turn number is meaningful only within the submitting parent session.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TeamLink {
    /// Prior team turn in this session.
    pub turn: u32,
    /// Restore the unfinished read-only schedule instead of starting a fresh goal.
    pub resume: bool,
}

/// Per-run resource policy. Model slots are shared across active teams.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
pub struct TeamLimits {
    /// Maximum participant requests including format corrections.
    pub max_calls: u32,
    /// Optional input plus output threshold checked between calls.
    pub max_tokens: Option<u32>,
    /// Optional model time threshold, excluding time waiting for approvals or slots.
    pub max_seconds: Option<u32>,
    /// Concurrent team participants for one model on this server.
    pub slots: u32,
}

impl Default for TeamLimits {
    fn default() -> Self {
        // Eight activations, each with four operations, a report and one possible
        // format correction. Keep the previous per-turn ceiling and one local slot.
        Self {
            max_calls: 48,
            max_tokens: None,
            max_seconds: None,
            slots: 1,
        }
    }
}

/// Who can communicate and who owns the final answer.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TeamMode {
    /// A lead assigns work and synthesizes independent reports.
    Centralized,
    /// Peers communicate directly and return individual reports.
    Swarm,
    /// A lead coordinates and peers can also exchange messages.
    #[default]
    Hybrid,
}

/// Workspace capabilities requested for one team turn.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TeamAccess {
    /// Workers can search and read project files.
    Inspect,
    /// One implementer may edit previously read files. The reviewer is read-only.
    Edit,
}

/// Which sessions `session/list` returns, with respect to `session/delete` (Task 12; the
/// filtering method itself, `session/delete`, lands in Task 18). Landed here rather than
/// `response.rs` — a coordinator ruling — because it is a *request* parameter, not part of
/// anything the server hands back.
///
/// Ruling C4: a three-valued filter, not a boolean. With `hidden: bool` on `SessionSummary` and
/// a `limit`, an `include`-style listing could return `limit` visible sessions and zero hidden
/// ones — the filter and the limit interact, and a "recently deleted" view becomes impossible
/// without paging the whole table client-side. `Only` costs one enum variant and removes the
/// interaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum HiddenFilter {
    /// The default listing: hidden sessions are omitted.
    Exclude,
    /// Everything, hidden and visible.
    Include,
    /// ONLY hidden sessions — a "recently deleted" view.
    Only,
}

/// One invocation of a skill, carried on `Request::SubmitTurn.skills` (docs/design/skills.md
/// §7.2, verbatim field list). No `path` field (Global Constraint 24): the path is a
/// server-side fact, resolved by re-scanning the ranked roots fresh at `turn/submit` time
/// (Global Constraint 19) — a client names a skill, it never supplies where one lives on disk.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct SkillInvocation {
    /// The skill's frontmatter `name`, resolved against the live index at `turn/submit` time.
    /// An unknown name is `ErrorData::UnknownSkill`, not a silently-ignored invocation.
    pub name: String,
    /// Free-form arguments the model's prompt should see alongside the skill's body. `None`
    /// when the invocation carries none — distinct from `Some(String::new())`, an invocation
    /// that explicitly passed an empty string (skills.md §7.2).
    pub arguments: Option<String>,
}

/// The params of `websearch/key` (docs/design/websearch.md): an internally tagged enum, `action`
/// naming the verb. Landed here, beside `Request`, because it is a *request* parameter, not
/// part of anything the server hands back.
///
/// No validation lives on the wire type: what makes a key acceptable (length, characters) is
/// the credential store's rule, enforced where the key is written, and a malformed `params`
/// (an unknown action, a `set` with no `key`) is a decode error, never a defaulted action.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WebsearchKeyAction {
    /// Asks whether a key is configured and where it comes from. Reads nothing secret.
    Status,
    /// Stores the key the user typed, replacing any stored one.
    Set {
        /// The key. A `SecretString`, so no `Debug` rendering of this action — or of any
        /// container holding it — can put it in a log.
        key: SecretString,
    },
    /// Removes the stored key. Whatever the daemon's own environment supplies is not the
    /// protocol's to remove, and the answer says so by still reporting it.
    Clear,
}

/// A secret string — an API key on its way from a client to the daemon. A newtype so the one
/// property that matters survives every container it is put in: its `Debug` prints
/// `[redacted]`, so no `{:?}` of a `Request`, a `ClientMessage`, a `Vec` of either, a failing
/// `assert_eq!` or a stray `dbg!` can put the key in a log or a terminal. There is no
/// `Display`, no `Deref` and no `AsRef`: the only way to the text is the explicit
/// `SecretString::expose`.
///
/// Transparent on the wire (a plain JSON string, `string` in the generated TypeScript): the
/// client types a key once and the daemon reads it once, so redaction is a property of `Debug`,
/// not of the encoding. It is only ever a REQUEST member — `Response` has no member a secret
/// could ride in — and, per docs/design/websearch.md's key rules, a key is never put in an event,
/// never passed on a command line and never sent to the model.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(transparent)]
pub struct SecretString(String);

impl SecretString {
    /// Wraps `secret`. No validation: the rules for an acceptable key belong to the credential
    /// store that writes it, not to the wire type.
    pub fn new(secret: impl Into<String>) -> Self {
        SecretString(secret.into())
    }

    /// The secret text. Deliberate and greppable: every call site is a place a key leaves its
    /// wrapper.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[redacted]")
    }
}

/// The params of `mcp/servers` (the MCP-in-Settings spec): an internally tagged enum, `action`
/// naming the verb. Landed here, beside `Request`, because it is a *request* parameter, not
/// part of anything the server hands back.
///
/// No validation lives on the wire type: what makes a server usable (exactly one of `command`
/// and `url`, a name and header names the file and HTTP can carry) is the loader's rule and,
/// where a definition is written, the handler's — never this type's — and a malformed `params`
/// (an unknown action, a `save` with no `name` or no `server`) is a decode error, never a
/// defaulted action.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum McpServersAction {
    /// Lists every configured server at every scope. Reads no secret values.
    List,
    /// Creates or replaces one server in the user-scope file. The members of `server` are
    /// exactly what is stored afterwards: nothing of a replaced entry's `command`, `args`,
    /// `url`, `env` or `headers` survives except the values a `null` `env`/`headers` entry says
    /// to keep (docs/design/mcp.md §4.2's whole-replacement rule, applied one level in).
    Save {
        /// The server's name: its key in the file's `mcpServers` object, and the name the
        /// model sees.
        name: String,
        /// The definition to store.
        server: McpServerInput,
    },
    /// Deletes one server from the user-scope file. A server defined only at the project or
    /// flag scope is not this method's to delete.
    Remove {
        /// The server to delete.
        name: String,
    },
}

/// The params of `approval/remembered` (the T2a brief): an internally tagged enum, `action`
/// naming the verb. Landed here, beside `Request`, because it is a *request* parameter, not part
/// of anything the server hands back. A malformed `params` (an unknown action, a `remove` with no
/// `id`) is a decode error, never a defaulted action.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RememberedApprovalsAction {
    /// Lists every remembered approval: this project's bash prefixes, the webfetch hosts and the
    /// websearch provider.
    List,
    /// Forgets one, so the next matching call asks again.
    Remove {
        /// The `id` of an item a previous answer listed — the store's own key, opaque to the
        /// client: never parsed, shown or built, only sent back as it was received.
        id: String,
    },
}

/// One MCP server's definition as a client sends it in `mcp/servers` `save`: the user-scope
/// file's own entry shape (docs/design/mcp.md §4.2) — a stdio server (`command`, `args`, `env`)
/// or an HTTP one (`url`, `headers`). Every field is `#[serde(default)]`, so a stdio server's
/// `save` need not mention `url` or `headers` and an HTTP server's need not mention `command`.
/// `Default` is the all-absent value serde itself falls back to — not a usable server, since it
/// has neither `command` nor `url`.
///
/// No validation lives on the wire type: exactly one of `command` and `url` is the loader's
/// rule (an entry with both or neither loads as `McpStatus::Disabled`, which
/// `McpServerView::problem` reports), and what a handler does with a definition that breaks it
/// is the handler's rule, not this shape's.
///
/// The values of `env` and `headers` are `SecretString`s — tokens and API keys, credentials
/// by construction — so no `Debug` rendering of this input, of the action holding it or of any
/// container holding that can put a value in a log. The KEYS are not secret and do print, so a
/// log line can still say which variables and headers a refused save carried.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize, TS)]
pub struct McpServerInput {
    /// The stdio server's executable; `None` for an HTTP server.
    #[serde(default)]
    pub command: Option<String>,
    /// The stdio server's arguments, in order.
    #[serde(default)]
    pub args: Vec<String>,
    /// The stdio server's environment, by variable name.
    /// Value `null` = keep the value already stored for this key.
    #[serde(default)]
    pub env: BTreeMap<String, Option<SecretString>>,
    /// The HTTP server's endpoint; `None` for a stdio server.
    #[serde(default)]
    pub url: Option<String>,
    /// The headers sent with every request to an HTTP server, by header name.
    /// Value `null` = keep the value already stored for this header.
    #[serde(default)]
    pub headers: BTreeMap<String, Option<SecretString>>,
}

/// An event minus the fields the single writer owns. A client cannot express a `Seq` — the
/// protocol-level restatement of "the writer mints every `Seq`" (Global Constraint 3).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct EventDraft {
    /// When this event happened, supplied by the caller.
    pub at: Timestamp,
    /// The event's payload.
    pub body: EventBody,
}

impl Request {
    /// `None` for `initialize`, which needs no capability. Exhaustive, no `_` arm.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Request::Initialize { .. } => None,
            Request::CreateSession { .. }
            | Request::ResumeSession { .. }
            | Request::ListSessions { .. }
            | Request::SearchSessions { .. }
            | Request::CloseSession { .. }
            | Request::DeleteSession { .. }
            | Request::SetMode { .. }
            | Request::ForkSession { .. } => Some(Capability::Sessions),
            Request::Append { .. } => Some(Capability::Append),
            Request::GetEvents { .. } | Request::GetEventsBySeq { .. } => {
                Some(Capability::EventStream)
            }
            Request::GetContext { .. } => Some(Capability::Projection),
            Request::Subscribe { .. } | Request::Unsubscribe { .. } => {
                Some(Capability::EventStream)
            }
            // `websearch/key` is daemon-level provider configuration asked with no session —
            // the standing `models/list` already has — so it joins `Models` instead of adding
            // a capability arm docs/design/websearch.md does not name. `mcp/servers` is the
            // same kind of method (daemon-level MCP configuration, no session) and joins it
            // for the same reason.
            Request::ListModels {}
            | Request::WarmModel { .. }
            | Request::WebsearchKey(_)
            | Request::McpServers(_) => Some(Capability::Models),
            Request::SubmitTurn { .. }
            | Request::SubmitGoal { .. }
            | Request::ControlGoal { .. }
            | Request::SubmitTeam { .. }
            | Request::TeamMode { .. }
            | Request::TeamActivity { .. } => Some(Capability::TurnExecution),
            Request::Steer { .. } | Request::Interrupt { .. } => Some(Capability::Steering),
            // `workspace/undoRestore` is the other half of the workspace-snapshot surface
            // `turn/diff` reads — it drives the same `vcs` crate — so it joins that arm.
            Request::TurnDiff { .. }
            | Request::PreviewTurn { .. }
            | Request::CompareTest { .. }
            | Request::UndoRestore { .. } => Some(Capability::Diffs),
            Request::Compact { .. } => Some(Capability::Compaction),
            // `question/respond` is `approval/respond`'s sibling — the human answering something
            // a blocked turn asked — and joins its arm: no capability the spec does not name.
            Request::ApprovalResponse { .. } | Request::QuestionResponse { .. } => {
                Some(Capability::Approvals)
            }
            // `approval/remembered` is about approvals too — what "Allow always" stored — and
            // joins the same arm: no capability the T2a brief does not name.
            Request::RememberedApprovals(_) => Some(Capability::Approvals),
            Request::PutBlob { .. } | Request::GetBlob { .. } => Some(Capability::Blobs),
            Request::ListSkills { .. } => Some(Capability::Skills),
        }
    }

    /// The session this request is scoped to, when it names one.
    ///
    /// `None` for `initialize` and `session/list`, which are session-agnostic — AND for
    /// `session/create`, `approval/respond` and `question/respond`, which structurally carry no
    /// `SessionId`: `session/create` mints a brand-new session (the id first exists in the
    /// response, `Response::SessionCreated`), and `approval/respond` and `question/respond` are
    /// keyed by `ApprovalId`/`QuestionId`, whose session-scoping the server resolves server-side. `models/list` is likewise session-
    /// agnostic: it is asked *before* any session exists (spec §4.1). `blob/put`/`blob/get`
    /// (Task 15) are session-agnostic too: a blob is content-addressed, not scoped to any one
    /// session (spec §2.4). So is `websearch/key`: a provider key belongs to the daemon's
    /// credentials file, not to a session. So is `mcp/servers`: the user-scope server file
    /// belongs to the daemon's state directory, not to a session. Exhaustive, no `_` arm.
    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Request::Initialize { .. } => None,
            Request::CreateSession { .. } => None,
            Request::ResumeSession { session } => Some(session),
            Request::ListSessions { .. }
            | Request::SearchSessions { .. }
            | Request::TeamMode { .. }
            | Request::TeamActivity { .. } => None,
            Request::CloseSession { session, .. } => Some(session),
            Request::DeleteSession { session } => Some(session),
            Request::Append { session, .. } => Some(session),
            Request::GetEvents { session, .. } => Some(session),
            Request::GetEventsBySeq { session, .. } => Some(session),
            Request::GetContext { session } => Some(session),
            Request::Subscribe { session, .. } => Some(session),
            Request::Unsubscribe { session } => Some(session),
            Request::ListModels {} => None,
            Request::WarmModel { session, .. }
            | Request::PreviewTurn { session, .. }
            | Request::CompareTest { session, .. } => Some(session),
            Request::SubmitGoal { session, .. } | Request::ControlGoal { session, .. } => {
                Some(session)
            }
            Request::SubmitTurn { session, .. } | Request::SubmitTeam { session, .. } => {
                Some(session)
            }
            Request::Steer { session, .. } => Some(session),
            Request::Interrupt { session } => Some(session),
            Request::TurnDiff { session, .. } => Some(session),
            Request::Compact { session, .. } => Some(session),
            Request::ApprovalResponse { .. } => None,
            // Neither names a session: a blob is content-addressed, not session-scoped — the
            // same shape as `models/list` (spec §2.4).
            Request::PutBlob { .. } => None,
            Request::GetBlob { .. } => None,
            Request::ListSkills { session } => Some(session),
            Request::SetMode { session, .. } => Some(session),
            // Daemon-level: the key belongs to the daemon's credentials file, never to a
            // session, so nothing about this request reaches any session's log.
            Request::WebsearchKey(_) => None,
            // Daemon-level: the user-scope server file belongs to the daemon's state
            // directory, never to a session, for the same reason.
            Request::McpServers(_) => None,
            // Keyed by `QuestionId`, like `approval/respond` by `ApprovalId`: the server finds
            // the session.
            Request::QuestionResponse { .. } => None,
            // Daemon-level: what was remembered belongs to the daemon's state directory, never to
            // a session.
            Request::RememberedApprovals(_) => None,
            // Both name the session whose conversation or safety snapshot they act on.
            Request::ForkSession { session, .. } => Some(session),
            Request::UndoRestore { session, .. } => Some(session),
        }
    }

    /// The method string, matching the serde rename exactly.
    pub fn method(&self) -> &'static str {
        match self {
            Request::Initialize { .. } => "initialize",
            Request::CreateSession { .. } => "session/create",
            Request::ResumeSession { .. } => "session/resume",
            Request::ListSessions { .. } => "session/list",
            Request::CloseSession { .. } => "session/close",
            Request::DeleteSession { .. } => "session/delete",
            Request::Append { .. } => "log/append",
            Request::GetEvents { .. } => "log/events",
            Request::GetEventsBySeq { .. } => "log/eventsBySeq",
            Request::GetContext { .. } => "log/context",
            Request::Subscribe { .. } => "stream/subscribe",
            Request::Unsubscribe { .. } => "stream/unsubscribe",
            Request::ListModels {} => "models/list",
            Request::WarmModel { .. } => "models/warm",
            Request::CompareTest { .. } => "turn/compare",
            Request::PreviewTurn { .. } => "turn/preview",
            Request::SearchSessions { .. } => "session/search",
            Request::SubmitGoal { .. } => "goal/submit",
            Request::ControlGoal { .. } => "goal/control",
            Request::SubmitTeam { .. } => "team/submit",
            Request::TeamActivity { .. } => "team/activity",
            Request::TeamMode { .. } => "team/mode",
            Request::SubmitTurn { .. } => "turn/submit",
            Request::Steer { .. } => "turn/steer",
            Request::Interrupt { .. } => "turn/interrupt",
            Request::TurnDiff { .. } => "turn/diff",
            Request::Compact { .. } => "turn/compact",
            Request::ApprovalResponse { .. } => "approval/respond",
            Request::PutBlob { .. } => "blob/put",
            Request::GetBlob { .. } => "blob/get",
            Request::ListSkills { .. } => "skill/list",
            Request::SetMode { .. } => "session/setMode",
            Request::WebsearchKey(_) => "websearch/key",
            Request::McpServers(_) => "mcp/servers",
            Request::QuestionResponse { .. } => "question/respond",
            Request::RememberedApprovals(_) => "approval/remembered",
            Request::ForkSession { .. } => "session/fork",
            Request::UndoRestore { .. } => "workspace/undoRestore",
        }
    }

    /// Every method name this protocol version defines, in declaration order.
    /// Hand-maintained and pinned by a census test (`methods_census`) — serde exposes no
    /// variant list, and `method()` needs a value, so there is nothing to derive from. Same
    /// discipline as `SurfaceEvent::NAMES` in `events`.
    pub const METHODS: &'static [&'static str] = &[
        "initialize",
        "session/create",
        "session/resume",
        "session/list",
        "session/close",
        "session/delete",
        "log/append",
        "log/events",
        "log/eventsBySeq",
        "log/context",
        "stream/subscribe",
        "stream/unsubscribe",
        "models/list",
        "turn/submit",
        "turn/steer",
        "turn/interrupt",
        "turn/diff",
        "turn/compact",
        "approval/respond",
        "blob/put",
        "blob/get",
        "skill/list",
        "session/setMode",
        "websearch/key",
        "mcp/servers",
        "question/respond",
        "approval/remembered",
        "session/fork",
        "workspace/undoRestore",
        "models/warm",
        "turn/compare",
        "turn/preview",
        "team/activity",
        "team/mode",
        "team/submit",
        "goal/submit",
        "goal/control",
        "session/search",
    ];

    /// Membership in [`Request::METHODS`]. Transport uses this to tell `-32601` (no such
    /// method) from `-32602` (known method, bad params) STRUCTURALLY, instead of matching
    /// serde's `Display` text — which is not a stable interface, and whose use left `-32602`
    /// unreachable.
    pub fn is_known_method(method: &str) -> bool {
        Request::METHODS.contains(&method)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use hephaestus_events::{JournalEvent, StepId};

    use super::*;
    use crate::rpc::{ClientMessage, JsonRpcVersion, RequestId};

    /// One value of every `Request` variant, in declaration order, paired with the exact
    /// method string the spec table (docs/design/server-crate.md §5.3) assigns it.
    fn all_variants() -> Vec<(Request, &'static str)> {
        vec![
            (
                Request::Initialize {
                    protocol_version: 0,
                    client: "test-client".to_string(),
                },
                "initialize",
            ),
            (
                Request::CreateSession {
                    cwd: "/repo".to_string(),
                    model: "claude".to_string(),
                    parent: Some(ParentLink {
                        session: SessionId::new("parent-session"),
                        at: Seq(3),
                    }),
                    forked_from: None,
                },
                "session/create",
            ),
            (
                Request::ResumeSession {
                    session: SessionId::new("s1"),
                },
                "session/resume",
            ),
            (
                Request::ListSessions {
                    limit: 10,
                    cwd: Some("/repo".to_string()),
                    hidden: HiddenFilter::Exclude,
                },
                "session/list",
            ),
            (
                Request::CloseSession {
                    session: SessionId::new("s1"),
                    reason: SessionEndReason::Closed,
                },
                "session/close",
            ),
            (
                Request::DeleteSession {
                    session: SessionId::new("s1"),
                },
                "session/delete",
            ),
            (
                Request::Append {
                    session: SessionId::new("s1"),
                    events: vec![EventDraft {
                        at: Timestamp(1),
                        body: EventBody::Journal(JournalEvent::SessionEnded {
                            reason: SessionEndReason::Closed,
                        }),
                    }],
                },
                "log/append",
            ),
            (
                Request::GetEvents {
                    session: SessionId::new("s1"),
                    from_seq: Seq(0),
                    limit: 50,
                    kinds: Some(vec!["preamble".to_string()]),
                },
                "log/events",
            ),
            (
                Request::GetEventsBySeq {
                    session: SessionId::new("s1"),
                    seqs: vec![Seq(0), Seq(1)],
                },
                "log/eventsBySeq",
            ),
            (
                Request::GetContext {
                    session: SessionId::new("s1"),
                },
                "log/context",
            ),
            (
                Request::Subscribe {
                    session: SessionId::new("s1"),
                    from_seq: Seq(0),
                },
                "stream/subscribe",
            ),
            (
                Request::Unsubscribe {
                    session: SessionId::new("s1"),
                },
                "stream/unsubscribe",
            ),
            (Request::ListModels {}, "models/list"),
            (
                Request::SubmitGoal {
                    session: SessionId::new("s1"),
                    request: GoalRequest::Resume { turn: TurnId(0) },
                },
                "goal/submit",
            ),
            (
                Request::ControlGoal {
                    session: SessionId::new("s1"),
                    action: GoalAction::Get,
                },
                "goal/control",
            ),
            (
                Request::TeamActivity {
                    before: None,
                    include_hidden: false,
                },
                "team/activity",
            ),
            (
                Request::TeamMode {
                    mode: Some(crate::TeamMode::Swarm),
                    limits: None,
                },
                "team/mode",
            ),
            (
                Request::SubmitTeam {
                    session: SessionId::new("s1"),
                    mode: crate::TeamMode::Hybrid,
                    continuation: None,
                    access: None,
                    checks: None,
                    goal: "hi".into(),
                    effort: None,
                },
                "team/submit",
            ),
            (
                Request::SubmitTurn {
                    session: SessionId::new("s1"),
                    content: vec![ContentBlock::text("hi")],
                    effort: None,
                    checks: None,
                    skills: vec![SkillInvocation {
                        name: "code-review".to_string(),
                        arguments: Some("--strict".to_string()),
                    }],
                },
                "turn/submit",
            ),
            (
                Request::Steer {
                    session: SessionId::new("s1"),
                    channel: SteerChannel::Steer,
                    drain: DrainMode::All,
                    content: vec![ContentBlock::text("hold on")],
                },
                "turn/steer",
            ),
            (
                Request::Interrupt {
                    session: SessionId::new("s1"),
                },
                "turn/interrupt",
            ),
            (
                Request::TurnDiff {
                    session: SessionId::new("s1"),
                    turn: TurnId(0),
                    paths: vec!["src/lib.rs".to_string()],
                },
                "turn/diff",
            ),
            (
                Request::Compact {
                    session: SessionId::new("s1"),
                    range: Some(SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 3)).unwrap()),
                    strategy: Some(CompactionStrategy::Summarize),
                },
                "turn/compact",
            ),
            (
                Request::ApprovalResponse {
                    approval: ApprovalId(1),
                    decision: ApprovalDecision::AllowOnce,
                },
                "approval/respond",
            ),
            (
                Request::PutBlob {
                    data: "base64-would-go-here".to_string(),
                },
                "blob/put",
            ),
            (
                Request::GetBlob {
                    hash: BlobHash::new("abc123"),
                },
                "blob/get",
            ),
            (
                Request::ListSkills {
                    session: SessionId::new("s1"),
                },
                "skill/list",
            ),
            (
                Request::SetMode {
                    session: SessionId::new("s1"),
                    mode: PermissionMode::Plan,
                },
                "session/setMode",
            ),
            (
                Request::WebsearchKey(WebsearchKeyAction::Set {
                    key: SecretString::new("tvly-test-key"),
                }),
                "websearch/key",
            ),
            (
                Request::McpServers(McpServersAction::Save {
                    name: "github".to_string(),
                    server: McpServerInput {
                        command: Some("npx".to_string()),
                        args: vec!["-y".to_string(), "server-github".to_string()],
                        env: BTreeMap::from([
                            (
                                "GITHUB_TOKEN".to_string(),
                                Some(SecretString::new("ghp-test-token")),
                            ),
                            ("GITHUB_HOST".to_string(), None),
                        ]),
                        url: None,
                        headers: BTreeMap::new(),
                    },
                }),
                "mcp/servers",
            ),
            (
                Request::QuestionResponse {
                    question: QuestionId(1),
                    answers: Some(vec![QuestionAnswer {
                        selected: vec!["SQLite".to_string()],
                        text: None,
                    }]),
                },
                "question/respond",
            ),
            (
                Request::RememberedApprovals(RememberedApprovalsAction::Remove {
                    id: "webfetch:example.com".to_string(),
                }),
                "approval/remembered",
            ),
            (
                Request::ForkSession {
                    session: SessionId::new("s1"),
                    before_turn: Some(TurnId(2)),
                    restore_files: true,
                },
                "session/fork",
            ),
            (
                Request::UndoRestore {
                    session: SessionId::new("s1"),
                    label: "1700000000000".to_string(),
                },
                "workspace/undoRestore",
            ),
            (
                Request::WarmModel {
                    session: SessionId::new("s1"),
                    unload: false,
                },
                "models/warm",
            ),
            (
                Request::CompareTest {
                    session: SessionId::new("s1"),
                    turn: TurnId(1),
                    command: "python3 -B -m unittest -v".into(),
                    path: "test_example.py".into(),
                    test: "test_case".into(),
                },
                "turn/compare",
            ),
            (
                Request::PreviewTurn {
                    session: SessionId::new("s1"),
                    turn: TurnId(1),
                },
                "turn/preview",
            ),
            (
                Request::SearchSessions {
                    query: "noon".into(),
                    sessions: vec![SessionId::new("s1")],
                },
                "session/search",
            ),
        ]
    }

    #[test]
    fn every_request_variant_round_trips() {
        let variants = all_variants();
        assert_eq!(variants.len(), 38, "Request has 38 variants");
        let requests: Vec<Request> = variants.into_iter().map(|(r, _)| r).collect();
        let json = serde_json::to_string(&requests).unwrap();
        let round_tripped: Vec<Request> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, requests);
    }

    #[test]
    fn method_names_match_the_spec_table() {
        for (request, expected_method) in all_variants() {
            assert_eq!(request.method(), expected_method);

            // `method()` must agree with the serde rename, not just with our own expectation
            // above — serialize and read the `"method"` field back out.
            let value = serde_json::to_value(&request).unwrap();
            let wire_method = value
                .get("method")
                .and_then(|v| v.as_str())
                .expect("Request JSON carries a `method` field");
            assert_eq!(wire_method, expected_method);
            assert_eq!(wire_method, request.method());
        }
    }

    #[test]
    fn method_names_are_unique() {
        let methods: Vec<&'static str> = all_variants()
            .into_iter()
            .map(|(r, _)| r.method())
            .collect();
        let unique: BTreeSet<&'static str> = methods.iter().copied().collect();
        assert_eq!(unique.len(), methods.len(), "duplicate method() string");
    }

    #[test]
    fn capability_mapping_is_total() {
        assert_eq!(
            Request::Initialize {
                protocol_version: 0,
                client: "c".to_string()
            }
            .capability(),
            None
        );
        assert_eq!(
            Request::SubmitTurn {
                session: SessionId::new("s1"),
                content: vec![],
                effort: None,
                checks: None,
                skills: vec![],
            }
            .capability(),
            Some(Capability::TurnExecution)
        );
        assert_eq!(
            Request::Steer {
                session: SessionId::new("s1"),
                channel: SteerChannel::Steer,
                drain: DrainMode::All,
                content: vec![],
            }
            .capability(),
            Some(Capability::Steering)
        );
        assert_eq!(
            Request::Interrupt {
                session: SessionId::new("s1")
            }
            .capability(),
            Some(Capability::Steering)
        );
        assert_eq!(
            Request::Compact {
                session: SessionId::new("s1"),
                range: Some(SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 0)).unwrap()),
                strategy: Some(CompactionStrategy::Prune),
            }
            .capability(),
            Some(Capability::Compaction)
        );
        assert_eq!(
            Request::ApprovalResponse {
                approval: ApprovalId(1),
                decision: ApprovalDecision::AllowOnce,
            }
            .capability(),
            Some(Capability::Approvals)
        );
        // `question/respond` is gated by the SAME arm, never a new one: the human answering
        // something a blocked turn asked, exactly as `approval/respond` is. A dismissal (`None`)
        // and an answer take the same gate.
        for answers in [
            None,
            Some(vec![QuestionAnswer {
                selected: vec![],
                text: Some("t".to_string()),
            }]),
        ] {
            assert_eq!(
                Request::QuestionResponse {
                    question: QuestionId(1),
                    answers,
                }
                .capability(),
                Some(Capability::Approvals)
            );
        }
        // `approval/remembered` is gated by the SAME arm too, never a new one: it is about
        // approvals. Both actions take the same gate.
        for action in [
            RememberedApprovalsAction::List,
            RememberedApprovalsAction::Remove {
                id: "websearch:tavily".to_string(),
            },
        ] {
            assert_eq!(
                Request::RememberedApprovals(action).capability(),
                Some(Capability::Approvals)
            );
        }
        assert_eq!(
            Request::ListModels {}.capability(),
            Some(Capability::Models)
        );
        assert_eq!(
            Request::PutBlob {
                data: "x".to_string()
            }
            .capability(),
            Some(Capability::Blobs)
        );
        assert_eq!(
            Request::GetBlob {
                hash: BlobHash::new("h")
            }
            .capability(),
            Some(Capability::Blobs)
        );
        assert_eq!(
            Request::TurnDiff {
                session: SessionId::new("s1"),
                turn: TurnId(0),
                paths: vec![],
            }
            .capability(),
            Some(Capability::Diffs)
        );
        // `websearch/key` is daemon-level provider configuration, asked with no session —
        // the same standing as `models/list`, so it joins `Models` rather than minting a new
        // capability arm (docs/design/websearch.md names none) or squatting on `Sessions`.
        for action in [
            WebsearchKeyAction::Status,
            WebsearchKeyAction::Set {
                key: SecretString::new("k"),
            },
            WebsearchKeyAction::Clear,
        ] {
            assert_eq!(
                Request::WebsearchKey(action).capability(),
                Some(Capability::Models)
            );
        }
        // `mcp/servers` is the same kind of method — daemon-level MCP configuration, asked with
        // no session — so it takes the same standing: `Models`, no new capability arm.
        for action in [
            McpServersAction::List,
            McpServersAction::Save {
                name: "n".to_string(),
                server: McpServerInput::default(),
            },
            McpServersAction::Remove {
                name: "n".to_string(),
            },
        ] {
            assert_eq!(
                Request::McpServers(action).capability(),
                Some(Capability::Models)
            );
        }

        // The fork/rewind brief: `session/fork` is a session method and takes `Sessions`;
        // `workspace/undoRestore` drives the `vcs` crate and takes `Diffs`. No new arm.
        for (before_turn, restore_files) in [(None, false), (Some(TurnId(1)), true)] {
            assert_eq!(
                Request::ForkSession {
                    session: SessionId::new("s1"),
                    before_turn,
                    restore_files,
                }
                .capability(),
                Some(Capability::Sessions)
            );
        }
        assert_eq!(
            Request::UndoRestore {
                session: SessionId::new("s1"),
                label: "1".to_string(),
            }
            .capability(),
            Some(Capability::Diffs)
        );

        // Every other method lands in the served set (docs/design/server-crate.md §5.3):
        // `Sessions`, `Append`, `EventStream`, `Projection`, `Models`, `Blobs`, `Diffs`
        // (diffs.md §5.3 — served in BOTH splits, unconditionally, joining `Models` and
        // `Blobs` as the third such capability), and `Skills` (skills.md §7.2 — served in
        // BOTH splits unconditionally too, the same `Diffs` reasoning: a fact about the
        // build, not about the control inbox). `websearch/key` and `mcp/servers` are in this
        // set through `Models`.
        let served: BTreeSet<Capability> = [
            Capability::Sessions,
            Capability::Append,
            Capability::EventStream,
            Capability::Projection,
            Capability::Models,
            Capability::Blobs,
            Capability::Diffs,
            Capability::Skills,
        ]
        .into_iter()
        .collect();
        for (request, method) in all_variants() {
            let is_not_yet_served = matches!(
                method,
                "turn/submit"
                    | "goal/submit"
                    | "goal/control"
                    | "team/submit"
                    | "team/activity"
                    | "team/mode"
                    | "turn/steer"
                    | "turn/interrupt"
                    | "turn/compact"
                    | "approval/respond"
                    | "question/respond"
                    | "approval/remembered"
            );
            if method == "initialize" {
                assert_eq!(request.capability(), None);
            } else if !is_not_yet_served {
                assert!(
                    served.contains(&request.capability().unwrap()),
                    "{method} did not map into the served capability set"
                );
            }
        }
    }

    /// PINNED WIRE SHAPE for `question/respond` (the ask_user spec, 2026-10-06): `{question,
    /// answers}`, where `answers` is a list of `{selected, text}` — or `null`, which means the
    /// human dismissed the question set. The two are different messages on the wire, and the
    /// difference is the whole point of the `Option`.
    #[test]
    fn question_respond_serde_shape() {
        let answered = Request::QuestionResponse {
            question: QuestionId(7),
            answers: Some(vec![
                QuestionAnswer {
                    selected: vec!["SQLite".to_string(), "Postgres".to_string()],
                    text: None,
                },
                QuestionAnswer {
                    selected: vec![],
                    text: Some("neither".to_string()),
                },
            ]),
        };
        let json = serde_json::to_string(&answered).unwrap();
        assert_eq!(
            json,
            concat!(
                r#"{"method":"question/respond","params":{"question":7,"answers":["#,
                r#"{"selected":["SQLite","Postgres"],"text":null},"#,
                r#"{"selected":[],"text":"neither"}]}}"#
            )
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), answered);

        let dismissed = Request::QuestionResponse {
            question: QuestionId(7),
            answers: None,
        };
        let json = serde_json::to_string(&dismissed).unwrap();
        assert_eq!(
            json,
            r#"{"method":"question/respond","params":{"question":7,"answers":null}}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), dismissed);
        assert_ne!(answered, dismissed);
    }

    /// PINNED WIRE SHAPE for `approval/remembered` (the T2a brief, 2026-10-06): the params ARE the
    /// action enum, `{"action":"list"}` or `{"action":"remove","id":"…"}`. A malformed params is a
    /// decode error, never a defaulted action.
    #[test]
    fn approval_remembered_serde_shape() {
        let list = Request::RememberedApprovals(RememberedApprovalsAction::List);
        assert_eq!(
            serde_json::to_string(&list).unwrap(),
            r#"{"method":"approval/remembered","params":{"action":"list"}}"#
        );
        assert_eq!(
            serde_json::from_str::<Request>(
                r#"{"method":"approval/remembered","params":{"action":"list"}}"#
            )
            .unwrap(),
            list
        );

        let remove = Request::RememberedApprovals(RememberedApprovalsAction::Remove {
            id: "webfetch:example.com".to_string(),
        });
        let json = serde_json::to_string(&remove).unwrap();
        assert_eq!(
            json,
            r#"{"method":"approval/remembered","params":{"action":"remove","id":"webfetch:example.com"}}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), remove);
        assert_eq!(remove.method(), "approval/remembered");
        assert_eq!(remove.session(), None);

        for malformed in [
            r#"{"method":"approval/remembered","params":{"action":"remove"}}"#,
            r#"{"method":"approval/remembered","params":{"action":"purge"}}"#,
            r#"{"method":"approval/remembered","params":{}}"#,
            r#"{"method":"approval/remembered"}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(malformed).is_err(),
                "{malformed}"
            );
        }
    }

    /// PINNED WIRE SHAPE for `session/fork` and `workspace/undoRestore` (the fork/rewind brief,
    /// 2026-10-06). `before_turn` and `restore_files` are `#[serde(default)]`: a bare
    /// `{"session":..}` is a plain fork of the whole log with no file changes. `undoRestore` has
    /// no defaults: both strings must be present.
    #[test]
    fn session_fork_and_undo_restore_serde_shape() {
        let rewind = Request::ForkSession {
            session: SessionId::new("s1"),
            before_turn: Some(TurnId(2)),
            restore_files: true,
        };
        assert_eq!(
            serde_json::to_string(&rewind).unwrap(),
            r#"{"method":"session/fork","params":{"session":"s1","before_turn":2,"restore_files":true}}"#
        );
        let plain = Request::ForkSession {
            session: SessionId::new("s1"),
            before_turn: None,
            restore_files: false,
        };
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"method":"session/fork","params":{"session":"s1","before_turn":null,"restore_files":false}}"#
        );
        // Both fields may be left out, and mean exactly that plain fork.
        assert_eq!(
            serde_json::from_str::<Request>(
                r#"{"method":"session/fork","params":{"session":"s1"}}"#
            )
            .unwrap(),
            plain
        );
        assert_eq!(
            serde_json::from_str::<Request>(
                r#"{"method":"session/fork","params":{"session":"s1","before_turn":2,"restore_files":true}}"#
            )
            .unwrap(),
            rewind
        );
        assert!(
            serde_json::from_str::<Request>(r#"{"method":"session/fork","params":{}}"#).is_err()
        );

        let undo = Request::UndoRestore {
            session: SessionId::new("s1"),
            label: "1700000000000".to_string(),
        };
        let json = serde_json::to_string(&undo).unwrap();
        assert_eq!(
            json,
            r#"{"method":"workspace/undoRestore","params":{"session":"s1","label":"1700000000000"}}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), undo);
        for malformed in [
            r#"{"method":"workspace/undoRestore","params":{"session":"s1"}}"#,
            r#"{"method":"workspace/undoRestore","params":{"label":"1"}}"#,
            r#"{"method":"workspace/undoRestore","params":{"session":"s1","label":7}}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(malformed).is_err(),
                "{malformed}"
            );
        }
        assert_eq!(rewind.method(), "session/fork");
        assert_eq!(undo.method(), "workspace/undoRestore");
        assert_eq!(rewind.session(), Some(&SessionId::new("s1")));
        assert_eq!(undo.session(), Some(&SessionId::new("s1")));
    }

    #[test]
    fn event_draft_has_no_seq_field() {
        let draft = EventDraft {
            at: Timestamp(1),
            body: EventBody::Journal(JournalEvent::SessionEnded {
                reason: SessionEndReason::Closed,
            }),
        };
        let value = serde_json::to_value(&draft).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["at", "body"]);
    }

    /// Finding 4 (review): `HiddenFilter`'s wire spelling was unpinned — nothing asserted the
    /// exact strings a client must send/match on `session/list.hidden`. Same shape as
    /// `session_error_kinds_round_trip` (`error.rs`): serialize each variant, assert the exact
    /// literal, then round-trip it back.
    #[test]
    fn hidden_filter_wire_spellings_are_pinned() {
        let variants = [
            (HiddenFilter::Exclude, "exclude"),
            (HiddenFilter::Include, "include"),
            (HiddenFilter::Only, "only"),
        ];

        for (variant, expected) in variants {
            let json = serde_json::to_value(variant).unwrap();
            assert_eq!(json, serde_json::Value::String(expected.to_string()));
            let round_tripped: HiddenFilter = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, variant);
        }
    }

    /// docs/design/permission-modes.md §6.1: the camelCase second segment is precedented,
    /// checked here rather than assumed — `Request::METHODS` already contains
    /// `log/eventsBySeq`, the one existing method whose second segment is two words, spelled
    /// camelCase. Pinned by value, not just by inclusion in `all_variants()`, so a later
    /// reviewer who wonders whether `setMode` was a typo finds this instead of re-raising it.
    #[test]
    fn set_mode_method_name_is_camelcase_per_log_events_by_seq_precedent() {
        let request = Request::SetMode {
            session: SessionId::new("s1"),
            mode: PermissionMode::Plan,
        };
        assert_eq!(request.method(), "session/setMode");
        let value = serde_json::to_value(&request).unwrap();
        assert_eq!(
            value.get("method").and_then(|v| v.as_str()),
            Some("session/setMode")
        );
        assert!(
            Request::METHODS.contains(&"log/eventsBySeq"),
            "the precedent this method follows must itself still be in METHODS"
        );
    }

    /// docs/design/websearch.md's `websearch/key` params, pinned literally for all three actions:
    /// `{"action":"status"}`, `{"action":"set","key":"…"}`, `{"action":"clear"}` under
    /// `"method":"websearch/key"`. A round trip alone would accept any self-consistent
    /// encoding, so the exact JSON is the assertion, in both directions.
    #[test]
    fn websearch_key_wire_shapes_are_pinned() {
        let cases = [
            (
                Request::WebsearchKey(WebsearchKeyAction::Status),
                serde_json::json!({"method": "websearch/key", "params": {"action": "status"}}),
            ),
            (
                Request::WebsearchKey(WebsearchKeyAction::Set {
                    key: SecretString::new("tvly-abc"),
                }),
                serde_json::json!({
                    "method": "websearch/key",
                    "params": {"action": "set", "key": "tvly-abc"}
                }),
            ),
            (
                Request::WebsearchKey(WebsearchKeyAction::Clear),
                serde_json::json!({"method": "websearch/key", "params": {"action": "clear"}}),
            ),
        ];
        for (request, expected) in cases {
            assert_eq!(request.method(), "websearch/key");
            assert_eq!(serde_json::to_value(&request).unwrap(), expected);
            let decoded: Request = serde_json::from_value(expected).unwrap();
            assert_eq!(decoded, request);
        }
    }

    /// The same three shapes arrive through the real client envelope, where `Request` is
    /// `#[serde(flatten)]`ed into `ClientMessage` — the combination (flatten + adjacently
    /// tagged + a newtype variant holding an internally tagged enum) is the one serde corner
    /// this method adds, so it is decoded from a raw JSON-RPC line rather than assumed.
    #[test]
    fn websearch_key_decodes_inside_the_client_envelope() {
        let line = r#"{"jsonrpc":"2.0","id":7,"method":"websearch/key","params":{"action":"set","key":"tvly-abc"}}"#;
        let message: ClientMessage = serde_json::from_str(line).unwrap();
        assert_eq!(message.id, Some(RequestId::Number(7)));
        assert_eq!(
            message.request,
            Request::WebsearchKey(WebsearchKeyAction::Set {
                key: SecretString::new("tvly-abc")
            })
        );
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            serde_json::from_str::<serde_json::Value>(line).unwrap()
        );

        for (line, expected) in [
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"websearch/key","params":{"action":"status"}}"#,
                WebsearchKeyAction::Status,
            ),
            (
                r#"{"jsonrpc":"2.0","id":2,"method":"websearch/key","params":{"action":"clear"}}"#,
                WebsearchKeyAction::Clear,
            ),
        ] {
            let message: ClientMessage = serde_json::from_str(line).unwrap();
            assert_eq!(message.request, Request::WebsearchKey(expected));
        }
    }

    /// A malformed `websearch/key` is a decode error — never a silently-defaulted action, and
    /// above all never a `set` with an empty key. The method itself is KNOWN, so transport can
    /// answer `-32602` (bad params) rather than `-32601` (no such method).
    #[test]
    fn websearch_key_rejects_malformed_params() {
        assert!(Request::is_known_method("websearch/key"));
        for bad in [
            r#"{"method":"websearch/key"}"#,
            r#"{"method":"websearch/key","params":null}"#,
            r#"{"method":"websearch/key","params":"status"}"#,
            r#"{"method":"websearch/key","params":{}}"#,
            r#"{"method":"websearch/key","params":{"action":"rotate"}}"#,
            r#"{"method":"websearch/key","params":{"action":"Status"}}"#,
            r#"{"method":"websearch/key","params":{"action":"set"}}"#,
            r#"{"method":"websearch/key","params":{"action":"set","key":7}}"#,
            r#"{"method":"websearch/key","params":{"action":"set","key":null}}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(bad).is_err(),
                "must not decode: {bad}"
            );
        }
    }

    /// The key-handling rule (docs/design/websearch.md): a key is never put in a Debug string. The
    /// wire type holds it in `SecretString`, whose `Debug` prints `[redacted]`, so every container
    /// that derives `Debug` over it is safe by construction — the params enum, `Request`,
    /// `ClientMessage`, a `Vec`/`Option` of either, in plain and pretty (`{:#?}`) form. Each
    /// rendering is checked on its own, because a one-off check on `Request` alone would not
    /// notice a later hand-written `Debug` on a container that forgot the redaction. (This is
    /// also what keeps a failing `assert_eq!` on a key-bearing `Request` from printing it.)
    #[test]
    fn websearch_key_debug_never_prints_the_key() {
        const KEY: &str = "tvly-DEBUG-MUST-NOT-SHOW-THIS-0123456789";
        let secret = SecretString::new(KEY);
        let action = WebsearchKeyAction::Set {
            key: secret.clone(),
        };
        let request = Request::WebsearchKey(action.clone());
        let message = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(1)),
            request: request.clone(),
        };

        let renderings = [
            format!("{secret:?}"),
            format!("{secret:#?}"),
            format!("{action:?}"),
            format!("{action:#?}"),
            format!("{request:?}"),
            format!("{request:#?}"),
            format!("{message:?}"),
            format!("{message:#?}"),
            format!("{:?}", vec![request.clone()]),
            format!("{:?}", Some(&message)),
        ];
        for rendered in &renderings {
            assert!(
                !rendered.contains(KEY) && !rendered.contains("tvly"),
                "a Debug rendering leaked the key: {rendered}"
            );
            assert!(
                rendered.contains("[redacted]"),
                "a Debug rendering of a key-bearing value must say it was redacted: {rendered}"
            );
        }
        assert_eq!(format!("{secret:?}"), "[redacted]");

        // The two non-secret actions have nothing to redact and say so plainly.
        assert_eq!(format!("{:?}", WebsearchKeyAction::Status), "Status");
        assert_eq!(format!("{:?}", WebsearchKeyAction::Clear), "Clear");
        // `expose` is the one way out, and it is explicit.
        assert_eq!(secret.expose(), KEY);
    }

    /// `SecretString` is a transparent string on the wire (the client types a key once and the
    /// daemon reads it once), so redaction is a property of `Debug`, not of the encoding.
    #[test]
    fn secret_string_is_a_plain_string_on_the_wire() {
        let secret = SecretString::new("tvly-abc");
        assert_eq!(
            serde_json::to_value(&secret).unwrap(),
            serde_json::Value::String("tvly-abc".to_string())
        );
        let decoded: SecretString = serde_json::from_str("\"tvly-abc\"").unwrap();
        assert_eq!(decoded, secret);
        assert_eq!(decoded.expose(), "tvly-abc");
    }

    /// The MCP-in-Settings spec's `mcp/servers` params, pinned literally for all three actions
    /// (and both transports of `save`): `{"action":"list"}`, `{"action":"save","name":"…",
    /// "server":{…}}`, `{"action":"remove","name":"…"}` under `"method":"mcp/servers"`. `server`
    /// carries all five members explicitly — an `env`/`headers` value of `null` ("keep what is
    /// stored") is a `null` on the wire, never an omitted key. A round trip alone would accept
    /// any self-consistent encoding, so the exact JSON is the assertion, in both directions.
    #[test]
    fn mcp_servers_wire_shapes_are_pinned() {
        let cases = [
            (
                Request::McpServers(McpServersAction::List),
                serde_json::json!({"method": "mcp/servers", "params": {"action": "list"}}),
            ),
            (
                Request::McpServers(McpServersAction::Save {
                    name: "github".to_string(),
                    server: McpServerInput {
                        command: Some("npx".to_string()),
                        args: vec!["-y".to_string(), "server-github".to_string()],
                        env: BTreeMap::from([
                            ("GITHUB_HOST".to_string(), None),
                            (
                                "GITHUB_TOKEN".to_string(),
                                Some(SecretString::new("ghp-abc")),
                            ),
                        ]),
                        url: None,
                        headers: BTreeMap::new(),
                    },
                }),
                serde_json::json!({
                    "method": "mcp/servers",
                    "params": {
                        "action": "save",
                        "name": "github",
                        "server": {
                            "command": "npx",
                            "args": ["-y", "server-github"],
                            "env": {"GITHUB_HOST": null, "GITHUB_TOKEN": "ghp-abc"},
                            "url": null,
                            "headers": {}
                        }
                    }
                }),
            ),
            (
                Request::McpServers(McpServersAction::Save {
                    name: "remote".to_string(),
                    server: McpServerInput {
                        url: Some("https://mcp.example.com/rpc".to_string()),
                        headers: BTreeMap::from([
                            ("Authorization".to_string(), None),
                            ("X-Api-Key".to_string(), Some(SecretString::new("k-123"))),
                        ]),
                        ..McpServerInput::default()
                    },
                }),
                serde_json::json!({
                    "method": "mcp/servers",
                    "params": {
                        "action": "save",
                        "name": "remote",
                        "server": {
                            "command": null,
                            "args": [],
                            "env": {},
                            "url": "https://mcp.example.com/rpc",
                            "headers": {"Authorization": null, "X-Api-Key": "k-123"}
                        }
                    }
                }),
            ),
            (
                Request::McpServers(McpServersAction::Remove {
                    name: "github".to_string(),
                }),
                serde_json::json!({
                    "method": "mcp/servers",
                    "params": {"action": "remove", "name": "github"}
                }),
            ),
        ];
        for (request, expected) in cases {
            assert_eq!(request.method(), "mcp/servers");
            assert_eq!(serde_json::to_value(&request).unwrap(), expected);
            let decoded: Request = serde_json::from_value(expected).unwrap();
            assert_eq!(decoded, request);
        }
    }

    /// The shapes arrive through the real client envelope, where `Request` is
    /// `#[serde(flatten)]`ed into `ClientMessage` — the same serde corner `websearch/key`
    /// pinned (flatten + adjacently tagged + a newtype variant holding an internally tagged
    /// enum), now with a nested struct and two string-keyed maps whose values may be `null` inside
    /// it, so it is decoded from raw JSON-RPC lines rather than assumed.
    #[test]
    fn mcp_servers_decodes_inside_the_client_envelope() {
        let line = r#"{"jsonrpc":"2.0","id":7,"method":"mcp/servers","params":{"action":"save","name":"github","server":{"command":"npx","args":["-y"],"env":{"GITHUB_HOST":null,"GITHUB_TOKEN":"ghp-abc"},"url":null,"headers":{}}}}"#;
        let message: ClientMessage = serde_json::from_str(line).unwrap();
        assert_eq!(message.id, Some(RequestId::Number(7)));
        assert_eq!(
            message.request,
            Request::McpServers(McpServersAction::Save {
                name: "github".to_string(),
                server: McpServerInput {
                    command: Some("npx".to_string()),
                    args: vec!["-y".to_string()],
                    env: BTreeMap::from([
                        ("GITHUB_HOST".to_string(), None),
                        (
                            "GITHUB_TOKEN".to_string(),
                            Some(SecretString::new("ghp-abc"))
                        ),
                    ]),
                    url: None,
                    headers: BTreeMap::new(),
                },
            })
        );
        assert_eq!(
            serde_json::to_value(&message).unwrap(),
            serde_json::from_str::<serde_json::Value>(line).unwrap()
        );

        for (line, expected) in [
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"mcp/servers","params":{"action":"list"}}"#,
                McpServersAction::List,
            ),
            (
                r#"{"jsonrpc":"2.0","id":2,"method":"mcp/servers","params":{"action":"remove","name":"github"}}"#,
                McpServersAction::Remove {
                    name: "github".to_string(),
                },
            ),
        ] {
            let message: ClientMessage = serde_json::from_str(line).unwrap();
            assert_eq!(message.request, Request::McpServers(expected));
        }
    }

    /// Every `McpServerInput` member is `#[serde(default)]`: a `save` that names only `command`
    /// (a stdio server) or only `url` (an HTTP one) decodes with the rest empty, and an empty
    /// `server` object decodes too, to the all-absent value — a shape, not a usable server (what a
    /// handler does with one is its own rule). Raw JSON literals, so the ABSENT-key case is proven
    /// rather than an explicit empty value round-tripped.
    #[test]
    fn mcp_servers_input_members_default_when_absent() {
        let save = |server: &str| -> McpServerInput {
            let json = format!(
                r#"{{"method":"mcp/servers","params":{{"action":"save","name":"a","server":{server}}}}}"#
            );
            match serde_json::from_str::<Request>(&json).unwrap() {
                Request::McpServers(McpServersAction::Save { name, server }) => {
                    assert_eq!(name, "a");
                    server
                }
                other => panic!("expected a save, got {other:?}"),
            }
        };
        assert_eq!(
            save(r#"{"command":"npx"}"#),
            McpServerInput {
                command: Some("npx".to_string()),
                ..McpServerInput::default()
            }
        );
        assert_eq!(
            save(r#"{"url":"https://mcp.example.com"}"#),
            McpServerInput {
                url: Some("https://mcp.example.com".to_string()),
                ..McpServerInput::default()
            }
        );
        assert_eq!(save("{}"), McpServerInput::default());
        let empty = McpServerInput::default();
        assert!(empty.command.is_none() && empty.url.is_none());
        assert!(empty.args.is_empty() && empty.env.is_empty() && empty.headers.is_empty());
    }

    /// `null` in `env`/`headers` is the "keep what is stored" marker, so it has to stay distinct
    /// from an empty string and from a value, in both directions: `null` decodes to `None`, `""` to
    /// `Some` of an empty secret (what that means is the handler's call), a string to `Some`, and
    /// a `None` encodes back as `null` — present on the wire, never an omitted key.
    #[test]
    fn mcp_servers_null_env_and_header_values_stay_distinct_from_empty_ones() {
        let line = r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"env":{"KEEP":null,"EMPTY":"","NEW":"v"},"headers":{"Authorization":null}}}}"#;
        let request: Request = serde_json::from_str(line).unwrap();
        let Request::McpServers(McpServersAction::Save { server, .. }) = &request else {
            panic!("expected a save, got {request:?}");
        };
        assert_eq!(server.env.get("KEEP"), Some(&None));
        assert_eq!(server.env.get("EMPTY"), Some(&Some(SecretString::new(""))));
        assert_eq!(server.env.get("NEW"), Some(&Some(SecretString::new("v"))));
        assert_eq!(server.headers.get("Authorization"), Some(&None));
        // Absent from the map entirely is a different statement from `null` (the key is dropped,
        // not kept), and the decoded map says so.
        assert_eq!(server.env.get("ABSENT"), None);

        let json = serde_json::to_value(&request).unwrap();
        let env = json["params"]["server"]["env"].as_object().unwrap();
        assert_eq!(env.get("KEEP"), Some(&serde_json::Value::Null));
        assert_eq!(env.get("EMPTY"), Some(&serde_json::json!("")));
        assert_eq!(env.get("NEW"), Some(&serde_json::json!("v")));
        assert!(!env.contains_key("ABSENT"));
        assert_eq!(
            json["params"]["server"]["headers"]["Authorization"],
            serde_json::Value::Null
        );
        let round_tripped: Request = serde_json::from_value(json).unwrap();
        assert_eq!(round_tripped, request);
    }

    /// An action the protocol does not define is a decode error — never a silently-defaulted
    /// `list`. The method itself is KNOWN, so transport can answer `-32602` (bad params) rather
    /// than `-32601` (no such method).
    #[test]
    fn mcp_servers_unknown_action_fails_to_decode() {
        assert!(Request::is_known_method("mcp/servers"));
        for bad in [
            r#"{"method":"mcp/servers","params":{"action":"upsert","name":"a"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"restart","name":"a"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"List"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"Save","name":"a","server":{}}}"#,
            r#"{"method":"mcp/servers","params":{"action":""}}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(bad).is_err(),
                "must not decode: {bad}"
            );
        }
    }

    /// A malformed `mcp/servers` is a decode error — never a defaulted action, a `save` with an
    /// empty name, or a secret that is quietly some other type. (Whether a well-formed `save`
    /// is acceptable — a usable server, a name the file can hold — is the handler's rule and is
    /// not asked of the wire type.)
    #[test]
    fn mcp_servers_rejects_malformed_params() {
        for bad in [
            r#"{"method":"mcp/servers"}"#,
            r#"{"method":"mcp/servers","params":null}"#,
            r#"{"method":"mcp/servers","params":"list"}"#,
            r#"{"method":"mcp/servers","params":{}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","server":{}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":null}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":7,"server":{}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"command":7}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"args":"npx"}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"args":[1]}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"env":["K"]}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"env":{"K":7}}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"headers":{"H":true}}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"save","name":"a","server":{"headers":"H: v"}}}"#,
            r#"{"method":"mcp/servers","params":{"action":"remove"}}"#,
            r#"{"method":"mcp/servers","params":{"action":"remove","name":null}}"#,
            r#"{"method":"mcp/servers","params":{"action":"remove","name":7}}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(bad).is_err(),
                "must not decode: {bad}"
            );
        }
    }

    /// The secret-handling rule, restated for the second method that carries secrets: an `env`
    /// or `headers` VALUE is never put in a Debug string. The wire type holds each in a
    /// `SecretString`, whose `Debug` prints `[redacted]`, so every container that derives `Debug`
    /// over it is safe by construction — the input, the action, `Request`, `ClientMessage`, a
    /// `Vec`/`Option` of either, in plain and pretty (`{:#?}`) form. Each rendering is checked on
    /// its own, because a one-off check on `Request` alone would not notice a later hand-written
    /// `Debug` on a container that forgot the redaction. The KEYS are not secret and do print —
    /// asserted too, so a log line can still say which variables and headers a refused save
    /// carried.
    #[test]
    fn mcp_servers_debug_never_prints_a_secret_value() {
        const ENV_VALUE: &str = "ENV-VALUE-MUST-NOT-SHOW-0123456789";
        const HEADER_VALUE: &str = "Bearer HEADER-VALUE-MUST-NOT-SHOW-9876543210";
        let server = McpServerInput {
            command: Some("npx".to_string()),
            args: vec!["-y".to_string()],
            env: BTreeMap::from([
                ("API_KEY".to_string(), Some(SecretString::new(ENV_VALUE))),
                ("KEPT".to_string(), None),
            ]),
            url: Some("https://mcp.example.com".to_string()),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                Some(SecretString::new(HEADER_VALUE)),
            )]),
        };
        let action = McpServersAction::Save {
            name: "github".to_string(),
            server: server.clone(),
        };
        let request = Request::McpServers(action.clone());
        let message = ClientMessage {
            jsonrpc: JsonRpcVersion,
            id: Some(RequestId::Number(1)),
            request: request.clone(),
        };

        let renderings = [
            format!("{server:?}"),
            format!("{server:#?}"),
            format!("{action:?}"),
            format!("{action:#?}"),
            format!("{request:?}"),
            format!("{request:#?}"),
            format!("{message:?}"),
            format!("{message:#?}"),
            format!("{:?}", vec![request.clone()]),
            format!("{:?}", Some(&message)),
        ];
        for rendered in &renderings {
            assert!(
                !rendered.contains(ENV_VALUE)
                    && !rendered.contains("ENV-VALUE")
                    && !rendered.contains(HEADER_VALUE)
                    && !rendered.contains("HEADER-VALUE")
                    && !rendered.contains("Bearer"),
                "a Debug rendering leaked a secret value: {rendered}"
            );
            assert!(
                rendered.contains("[redacted]"),
                "a Debug rendering of a secret-bearing value must say it was redacted: {rendered}"
            );
            assert!(
                rendered.contains("API_KEY") && rendered.contains("Authorization"),
                "a Debug rendering names its keys: {rendered}"
            );
        }

        // The two actions with no secret in them have nothing to redact and say so plainly.
        assert_eq!(format!("{:?}", McpServersAction::List), "List");
        assert_eq!(
            format!(
                "{:?}",
                McpServersAction::Remove {
                    name: "github".to_string()
                }
            ),
            "Remove { name: \"github\" }"
        );
        // `expose` is the one way out, and it is explicit.
        assert_eq!(
            server.env["API_KEY"].as_ref().map(SecretString::expose),
            Some(ENV_VALUE)
        );
        assert_eq!(
            server.headers["Authorization"]
                .as_ref()
                .map(SecretString::expose),
            Some(HEADER_VALUE)
        );
    }

    /// `None` for `initialize`, `session/list`, `session/create`, `approval/respond` and
    /// `question/respond` — these structurally carry no `SessionId` (see the doc comment on
    /// `Request::session`).
    /// `Some` for every other variant. This is exhaustive over `all_variants()` deliberately:
    /// dispatch must not assume every request is session-bearing, and a partial spot-check
    /// here would not catch a future variant landing with the wrong shape.
    #[test]
    fn session_accessor() {
        let sessionless: BTreeSet<&'static str> = [
            "initialize",
            "session/list",
            "session/create",
            "approval/respond",
            // Keyed by `QuestionId`, like `approval/respond` by `ApprovalId`.
            "question/respond",
            "models/list",
            "blob/put",
            "blob/get",
            // Daemon-level: a provider key belongs to the daemon, never to a session.
            "websearch/key",
            // Daemon-level: the user-scope server file belongs to the daemon too.
            "mcp/servers",
            "session/search",
            "team/mode",
            "team/activity",
            // Daemon-level: what "Allow always" remembered belongs to the state directory.
            "approval/remembered",
        ]
        .into_iter()
        .collect();

        for (request, method) in all_variants() {
            if sessionless.contains(method) {
                assert_eq!(request.session(), None, "{method} should be session-less");
            } else {
                assert!(
                    request.session().is_some(),
                    "{method} should carry a session"
                );
            }
        }
    }

    /// docs/design/compaction.md §6.1's ruling: making a previously-required field optional is
    /// a wire-compatible widening, proven in both directions rather than assumed. A `Compact`
    /// with both fields absent round-trips as `null`/`null` (the ordinary `/compact` shape —
    /// "the harness chooses"), and one with both present round-trips too (the explicit,
    /// research-affordance shape). Neither field carries `#[serde(default)]`: the key must be
    /// present on the wire (as `null`), just as every other required field is.
    #[test]
    fn compact_optional_fields_round_trip_both_ways() {
        let absent = Request::Compact {
            session: SessionId::new("s1"),
            range: None,
            strategy: None,
        };
        let json = serde_json::to_value(&absent).unwrap();
        assert_eq!(
            json["params"]["range"],
            serde_json::Value::Null,
            "range must serialize as null, not be omitted: {json}"
        );
        assert_eq!(
            json["params"]["strategy"],
            serde_json::Value::Null,
            "strategy must serialize as null, not be omitted: {json}"
        );
        let round_tripped: Request = serde_json::from_value(json).unwrap();
        assert_eq!(round_tripped, absent);

        let present = Request::Compact {
            session: SessionId::new("s1"),
            range: Some(SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap()),
            strategy: Some(CompactionStrategy::Prune),
        };
        let json = serde_json::to_value(&present).unwrap();
        assert!(
            json["params"]["range"].is_object(),
            "range must serialize as an object when present: {json}"
        );
        assert_eq!(
            json["params"]["strategy"],
            serde_json::Value::String("prune".to_string()),
            "strategy must serialize under its snake_case tag: {json}"
        );
        let round_tripped: Request = serde_json::from_value(json).unwrap();
        assert_eq!(round_tripped, present);
    }

    /// skills.md §7.1/§7.2: `turn/submit.skills` carries `#[serde(default)]` so a frame built
    /// without the `skills` key at all — the exact shape a pre-this-field client would still
    /// send if `PROTOCOL_VERSION`'s bump did not already refuse it at `initialize` — decodes to
    /// an empty `Vec`, not an error. Constructed from a raw JSON literal (not
    /// `serde_json::to_value` of a `Request`) so the test proves the *absent-key* case rather
    /// than merely round-tripping an explicit empty array.
    #[test]
    fn submit_turn_without_skills_key_deserializes_to_empty_vec() {
        let json = r#"{"method":"turn/submit","params":{"session":"s1","content":[]}}"#;
        let request: Request = serde_json::from_str(json).unwrap();
        assert_eq!(
            request,
            Request::SubmitTurn {
                session: SessionId::new("s1"),
                content: vec![],
                effort: None,
                checks: None,
                skills: vec![],
            }
        );
    }

    /// A `SubmitTurn` naming two invocations round-trips in both directions — serialize then
    /// deserialize, and deserialize-from-literal then re-serialize — proving the field carries
    /// real list identity (order, count) rather than only ever exercising the empty case.
    #[test]
    fn submit_turn_with_two_skills_round_trips_both_directions() {
        let request = Request::SubmitTurn {
            session: SessionId::new("s1"),
            content: vec![ContentBlock::text("hi")],
            effort: None,
            checks: None,
            skills: vec![
                SkillInvocation {
                    name: "code-review".to_string(),
                    arguments: Some("--strict".to_string()),
                },
                SkillInvocation {
                    name: "changelog".to_string(),
                    arguments: None,
                },
            ],
        };

        let json = serde_json::to_value(&request).unwrap();
        let round_tripped: Request = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(round_tripped, request);

        let skills = json["params"]["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 2);
        assert_eq!(skills[0]["name"], "code-review");
        assert_eq!(skills[0]["arguments"], "--strict");
        assert_eq!(skills[1]["name"], "changelog");
        assert_eq!(skills[1]["arguments"], serde_json::Value::Null);
    }

    /// Global Constraint 24 ("every root path is derived server-side"): `SkillInvocation` has
    /// no `path` field, asserted as a shape test rather than left to a doc comment — a client
    /// names a skill and never supplies where one lives on disk.
    #[test]
    fn skill_invocation_has_no_path_field() {
        let invocation = SkillInvocation {
            name: "code-review".to_string(),
            arguments: Some("--strict".to_string()),
        };
        let value = serde_json::to_value(&invocation).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["arguments", "name"],
            "SkillInvocation must carry exactly name and arguments -- no path field \
             (Global Constraint 24)"
        );
    }

    /// Global Constraint 24, restated at `skill/list` itself (not just `SkillInvocation`):
    /// `Request::ListSkills` carries exactly `session` and no `cwd`/`path` field — the server
    /// reads the project directory off the session's own summary (skills.md §7.1's
    /// `log/export` lesson, gateway-crate.md §9), so a client can never hand the daemon a
    /// filesystem path here either.
    #[test]
    fn list_skills_carries_a_session_and_no_path_field() {
        let request = Request::ListSkills {
            session: SessionId::new("s1"),
        };
        let value = serde_json::to_value(&request).unwrap();
        let params = value.get("params").expect("skill/list carries params");
        let mut keys: Vec<&str> = params
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort();
        assert_eq!(
            keys,
            vec!["session"],
            "Request::ListSkills must carry exactly `session` -- no cwd/path field \
             (Global Constraint 24)"
        );
        let round_tripped: Request = serde_json::from_value(value).unwrap();
        assert_eq!(round_tripped, request);
    }

    #[test]
    fn unknown_method_fails_to_deserialize() {
        let json = r#"{"method":"nope","params":{}}"#;
        assert!(serde_json::from_str::<Request>(json).is_err());
    }

    /// Collect `method()` from one value of every variant and assert the set equals
    /// `Request::METHODS` exactly (both directions: no missing entry, no stale one). Adding a
    /// method without listing it fails here, which is the only thing keeping `is_known_method`
    /// honest.
    #[test]
    fn methods_census() {
        let from_variants: BTreeSet<&'static str> = all_variants()
            .into_iter()
            .map(|(r, _)| r.method())
            .collect();
        let from_const: BTreeSet<&'static str> = Request::METHODS.iter().copied().collect();
        assert_eq!(
            from_variants, from_const,
            "Request::METHODS must agree with method() exactly, both directions"
        );
        assert_eq!(
            Request::METHODS.len(),
            from_const.len(),
            "Request::METHODS must contain no duplicates"
        );
        // gateway-crate.md §9.3's tripwire: `log/export` left the protocol in this version
        // (PROTOCOL_VERSION 2 → 3). A half-finished deletion — the variant gone but a stray
        // `METHODS` entry or `method()` arm left behind — fails the two assertions above in
        // one direction or the other; this assertion is the one the plan names explicitly,
        // pinning the negative directly rather than leaving it merely implied by set equality.
        assert!(
            !Request::is_known_method("log/export"),
            "log/export must not be a known method — removed by gateway-crate.md §9"
        );
    }

    #[test]
    fn is_known_method_matches_the_census() {
        for method in Request::METHODS {
            assert!(
                Request::is_known_method(method),
                "{method} is in METHODS but is_known_method rejected it"
            );
        }
        for bogus in ["nope", "", "Session/Create", "log/events "] {
            assert!(
                !Request::is_known_method(bogus),
                "{bogus:?} must not be a known method"
            );
        }
    }
}
