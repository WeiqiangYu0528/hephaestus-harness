//! `Response`: the server's success payloads (docs/design/server-crate.md §5.5).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use hephaestus_events::{
    BlobHash, CompactionStrategy, Event, FileChange, ObjectId, ParentLink, PermissionMode, Seq,
    SessionId, SteerChannel, SteerItemId, StepId, SurfaceRange, Timestamp, ToolCallId, TurnId,
};

use crate::rpc::{ApprovalId, Capabilities, QuestionId};
use crate::view::ContextView;

/// Server → client success payload, nested under `Outcome::Result`.
///
/// Internally tagged (`tag = "type"`) per Global Constraint 14 — an "alternative of one
/// concept" enum, unlike `Request`/`Notification`'s JSON-RPC method/params shape.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Answers `initialize`.
    Initialized {
        /// The protocol version this build serves.
        protocol_version: u32,
        /// This build's version string.
        server_version: String,
        /// The on-disk event schema version this build writes.
        schema_version: u32,
        /// What this build serves.
        capabilities: Capabilities,
        /// The daemon's project directory (gui.md §7.6, spec §4.6), a canonicalized absolute
        /// path. `None` on a build that was never told one (a bare `Server::handle` test
        /// server); `Some(path)` in production, set by `cli::server_for` from the
        /// canonicalized process cwd. `Option` rather than a fabricated default:
        /// `session/create` records this string in `SessionStarted { cwd, .. }` — a lie in the
        /// log, permanently (web-client.md §6.1's rejected-options table). Not
        /// capability-gated (plan Amendment 4): the gating rule binds affordances, and this is
        /// an identity fact about the server with no action attached — if a later `Initialized`
        /// field DOES carry an affordance, this field is not a precedent for leaving it
        /// ungated. `#[serde(default)]` so a pre-this-field fixture (a raw JSON literal
        /// predating this field, scattered across this workspace's own tests) still decodes.
        #[serde(default)]
        workspace: Option<String>,
        /// An editable suggestion from the workspace README. Never auto-execute it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        suggested_check: Option<String>,
        /// The build-id of the web bundle this daemon would serve (maintainer ruling
        /// 2026-08-30, after peer research: openclaw's `hello.server.buildId` is the lone
        /// live-handshake precedent). A protocol ADDITION beyond gui.md §7's pre-registered
        /// list, landed with its own gap write-up (web-client.md §4.2) — the shipped
        /// first-observed-`server_version` heuristic it replaces produced false positives on
        /// every daemon rebuild that carried no web change at all, since `server_version` is
        /// `CARGO_PKG_VERSION`, not a build stamp. `None` when this build was never told a
        /// bundle's build-id (a bare `Server::handle`/`Server::with_controls` test server, or a
        /// production daemon whose embedded `web/dist` is empty — Global Constraint 13, the
        /// same honesty `gateway::assets::ASSETS` already carries); `Some(id)` set by
        /// `cli::server_for`'s caller from either the embedded asset table's `/build-id` entry
        /// or a `--assets DIR`'s own `DIR/build-id` file. Same `Option`-not-fabricated-default
        /// and same not-capability-gated reasoning as `workspace`, above: an identity fact
        /// about the bundle, no action attached. `#[serde(default)]` so a pre-this-field
        /// fixture still decodes.
        #[serde(default)]
        build_id: Option<String>,
    },
    /// Answers `session/create`.
    SessionCreated {
        /// The newly created session's summary. Carries the WHOLE summary — not just
        /// `session`/`next_seq` — because a client that just created a session needs
        /// `last_turn` before it can append, and a second round trip to learn it would
        /// reintroduce exactly the cost this field removes.
        summary: SessionSummary,
    },
    /// Answers `session/resume`.
    SessionResumed {
        /// The resumed session's summary, for the same reason `SessionCreated` carries one.
        summary: SessionSummary,
        /// What crash recovery appended while reopening this session.
        repaired: Vec<RepairAction>,
    },
    /// Answers `session/list`.
    Sessions {
        /// The matching sessions.
        sessions: Vec<SessionSummary>,
    },
    /// Answers `session/close`.
    SessionClosed {
        /// The closed session.
        session: SessionId,
    },
    /// Answers `session/delete` (Task 18). Thin, per server-crate.md §6.4.7's precedent: the
    /// durable evidence is the `SessionHidden` event on the stream, not a second copy here.
    SessionDeleted {
        /// The session that was hidden.
        session: SessionId,
        /// The `Seq` minted for the `SessionHidden` event.
        seq: Seq,
    },
    /// Answers `log/append`.
    Appended {
        /// The session appended to.
        session: SessionId,
        /// The `Seq`s minted for the appended events, in order.
        seqs: Vec<Seq>,
        /// The `Seq` the next append will mint.
        next_seq: Seq,
    },
    /// Answers `log/events` and `log/eventsBySeq`.
    Events {
        /// The events returned.
        events: Vec<Event>,
        /// The `Seq` the next append will mint.
        next_seq: Seq,
    },
    /// Answers `log/context`.
    Context {
        /// The model-visible projection.
        context: ContextView,
    },
    /// Answers `stream/subscribe`.
    Subscribed {
        /// The session subscribed to.
        session: SessionId,
        /// Replay begins from this `Seq`.
        from_seq: Seq,
    },
    /// Answers `stream/unsubscribe`.
    Unsubscribed {
        /// The session unsubscribed from.
        session: SessionId,
    },
    /// Answers `turn/submit` (core-crate-plan.md Task 10). No wire shape for this existed
    /// before `core` landed — `TurnStarted`/`TurnEnded` are already on the log by the time this
    /// answers, so a client that wants the detail reads it back off the stream/log rather than
    /// this response carrying a second copy.
    ///
    /// **Reshaped, not added, by concurrent-turns-plan.md Task 6 (docs/design/
    /// concurrent-turns.md §2.2, §8.1): `reason` is DROPPED.** Under concurrent turns this
    /// response is emitted at ACCEPTANCE — when the turn-runner thread is spawned, not when it
    /// finishes — so there is no outcome to report here even in principle; this docstring's own
    /// claim ("a client that wants the detail reads it back off the stream/log") becomes true
    /// for the first time rather than aspirational. `Response::VARIANTS` is unaffected — a
    /// reshape, not a new variant.
    TurnSubmitted {
        /// The session the turn is running against.
        session: SessionId,
        /// The turn that was started.
        turn: TurnId,
    },
    /// Answers `turn/steer` (docs/design/server-crate.md §6.4.7). Deliberately thin — the
    /// durable evidence (`SteeringEnqueued`, then the drained `UserMessage`) travels on the
    /// event stream, not in a second copy here; this only correlates the request with the
    /// minted item.
    Steered {
        /// The session that was steered.
        session: SessionId,
        /// The steering item the server enqueued (minted by `core`'s durable enqueue path).
        item: SteerItemId,
        /// The channel the item was enqueued on.
        channel: SteerChannel,
    },
    /// Answers `turn/interrupt` (docs/design/server-crate.md §6.4.7). Thin for the same
    /// reason: the turn's actual close — `TurnEnded { reason: Aborted }` — is a stream event.
    /// **Struck by concurrent-turns-plan.md Task 6:** this docstring used to add "and
    /// `turn/submit`'s own response reports the aborted reason" — no longer true now that
    /// `Response::TurnSubmitted` has dropped `reason` (concurrent-turns.md §2.2, §8.1); the
    /// stream event is the only place the reason lives.
    Interrupted {
        /// The session that received Stop. TurnEnded reports the actual outcome.
        session: SessionId,
    },
    /// Answers `approval/respond` (docs/design/server-crate.md §6.4.7). Thin: the decision
    /// itself lands durably as `ApprovalDecided` on the stream; this only acknowledges that
    /// the response was matched to the pending request.
    ApprovalRecorded {
        /// The approval that was answered.
        approval: ApprovalId,
    },
    /// Answers `models/list` (spec §4.2, Ruling D1). **The FIRST entry is the default** — the
    /// `[provider]` profile a session created with an empty model string resolves to
    /// (provider-wiring.md §3.8 rule 1). There is deliberately no `default` field and no
    /// `is_default` flag: two sources for one fact is how a superseded tool result came to
    /// disagree with what it replaced (`ShadowReplacement`'s doc, `events::surface`). Order is
    /// the answer; a client that re-sorts loses it, and that is the client's decision to make
    /// knowingly.
    Models {
        /// The roster, default first.
        models: Vec<ModelProfileView>,
    },
    /// Answers `blob/put` (Task 15, spec §2.4, Ruling B4). Every field is DERIVED FROM THE
    /// BYTES, never taken from the client: what the client then writes into
    /// `ContentBlock::Image` is what the server measured, not what it claimed.
    BlobStored {
        /// The content address: lowercase hex sha-256 of the decoded bytes.
        hash: BlobHash,
        /// The media type, read from the image's own header.
        mime: String,
        /// Pixel width, read from the image's own header.
        width: u32,
        /// Pixel height, read from the image's own header.
        height: u32,
        /// The decoded byte length.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, web-client-plan.md Task 10/11
        /// coordinator addendum): an image this client ever renders a placeholder for is
        /// nowhere near `Number.MAX_SAFE_INTEGER` (2^53 - 1 bytes ≈ 9 petabytes) — settled
        /// as `number` at the source.
        #[ts(type = "number")]
        size: u64,
    },
    /// Answers `blob/get`.
    Blob {
        /// The content address that was requested.
        hash: BlobHash,
        /// The media type recorded at ingest.
        mime: String,
        /// Pixel width recorded at ingest.
        width: u32,
        /// Pixel height recorded at ingest.
        height: u32,
        /// The byte length of `data` once decoded.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, same reasoning as
        /// `BlobStored::size`).
        #[ts(type = "number")]
        size: u64,
        /// The image, base64 (standard alphabet, padded) — the same encoding `blob/put` accepts.
        data: String,
    },
    /// Answers `turn/diff` (docs/design/diffs.md §5.2).
    TurnDiff {
        /// The session the turn belongs to.
        session: SessionId,
        /// The turn whose diff this is.
        turn: TurnId,
        /// The baseline commit object id.
        base: ObjectId,
        /// The head commit object id.
        head: ObjectId,
        /// The unified diff, raw. Never post-processed by the client (web-client.md §11.1
        /// item 3).
        text: String,
        /// `true` when whole files were dropped to fit `MAX_DIFF_BYTES`. The text is still a
        /// VALID unified diff (diffs.md §5.6).
        truncated: bool,
        /// Files dropped by truncation. `0` unless `truncated`.
        omitted_files: u32,
        /// The full render's byte length, so a client can say how much it is not showing.
        ///
        /// `#[ts(type = "number")]` (bigint settlement, same reasoning as
        /// `BlobStored::size`).
        #[ts(type = "number")]
        total_bytes: u64,
    },
    /// Answers `turn/compact` (docs/design/compaction.md §6.2). `outcome` carries the honesty
    /// set — every non-`Compacted` member is a well-formed answer, not a failure, so this is
    /// the ONE new `Response` variant the whole compaction subsystem adds to the wire:
    /// rejection, nothing-to-do, unavailability and an illegal range are values, never
    /// `ErrorData` (`ErrorData::VARIANTS` is unchanged by this task — compaction-plan.md Task 9).
    Compacted {
        /// The session that was compacted.
        session: SessionId,
        /// What the pass did.
        outcome: CompactionOutcome,
    },
    /// Answers `skill/list` (docs/design/skills.md §7.2, verbatim field list).
    Skills {
        /// Every skill the session's project would offer, in catalog order.
        listed: Vec<SkillView>,
        /// Every candidate directory the scan found but did not list, with why.
        skipped: Vec<SkillSkippedView>,
        /// The outcome of scanning each of the six ranked roots, in rank order.
        roots: Vec<ScannedRootView>,
        /// The digest of the catalog frozen at this session's first turn (skills.md §4.5's
        /// honesty field) — `None` when the session has not had its first `turn/submit` yet
        /// (the catalog is authored there, not at `session/create`; skills.md §4.4), so there
        /// is nothing frozen to digest.
        catalog_digest_at_session_start: Option<String>,
        /// The digest of the catalog a fresh scan would render RIGHT NOW. Compared against
        /// `catalog_digest_at_session_start`, this is what lets a client say "a skill was
        /// added since this session started, and the model has not seen it yet" (skills.md
        /// §4.5, Global Constraint 19's live-vs-frozen split).
        catalog_digest_now: String,
    },
    /// Answers `session/setMode` (docs/design/permission-modes.md §6.2, Ruling P9).
    ModeSet {
        /// The session whose mode was set.
        session: SessionId,
        /// The mode now recorded.
        mode: PermissionMode,
        /// `true` when a turn was open, so `mode` is logged now and applies at the next turn
        /// (§7.1) rather than to the running one. The client renders that state rather than
        /// lying about it, which is the whole reason this field exists and is not `()`.
        pending: bool,
    },
    /// Answers `websearch/key` — all three actions, with the same shape (docs/design/websearch.md).
    /// **Never carries a key, by construction:** its members say WHETHER a key is available
    /// and WHERE it comes from, so there is no member a key could ride in, and a request that
    /// stored one is answered exactly like a status query that found it. A key goes in and
    /// never comes back out.
    WebsearchKey {
        /// The provider the key is for: `"tavily"` today. A string rather than an enum so a
        /// second provider is a new value, not a new wire type.
        provider: String,
        /// Whether a key is available to the daemon right now, from either source.
        configured: bool,
        /// Where the key the daemon would use comes from; `None` exactly when `configured` is
        /// `false`. An explicit `null` on the wire, never an omitted member.
        source: Option<WebsearchKeySource>,
    },
    /// Answers `mcp/servers` — all three actions, with the same shape (the MCP-in-Settings
    /// spec): a `save` or `remove` is answered exactly like the `list` that ran right after it,
    /// so a client re-renders from the answer and never merges. **Never carries a secret value,
    /// by construction:** each server is reported by its `env` and `headers` NAMES, so there is
    /// no member a value could ride in. A value goes in and never comes back out.
    McpServers {
        /// Absolute path of the user-scope file the `save` and `remove` actions edit
        /// (`$HEPH_STATE_DIR/mcp.json`).
        path: String,
        /// Every configured server, sorted by name then scope (user, project, flag).
        servers: Vec<McpServerView>,
    },
    /// Answers `question/respond` — for an answer and for a dismissal alike. Thin, like
    /// [`Response::ApprovalRecorded`]: what the human said lands durably as the `ask_user` tool's
    /// result on the stream; this only acknowledges that the response was matched to a pending
    /// question and accepted. A response the server refuses (a malformed answer, an unknown or
    /// already-resolved id) is an error instead, never this.
    QuestionRecorded {
        /// The question set that was answered or dismissed.
        question: QuestionId,
    },
    /// Answers `approval/remembered` — both actions, with the same shape (the T2a brief): a
    /// `remove` is answered exactly like the `list` that runs right after it, so a client
    /// re-renders from the answer and never merges. Carries what is remembered, never a command's
    /// arguments: a bash entry is a PREFIX (`git push`), not the command line that was approved.
    RememberedApprovals {
        /// Absolute path of the file the approvals are stored in
        /// (`$HEPH_STATE_DIR/mcp-approvals.json`); an empty string when the daemon has no pin
        /// store at all, in which case `items` is empty too.
        path: String,
        /// Everything remembered, each kind in its own order: this project's bash prefixes first,
        /// then webfetch hosts by scope, then the websearch provider.
        items: Vec<RememberedApproval>,
    },
    /// Answers `session/fork`: the new session, and — for a rewind — what restoring the
    /// workspace changed (the fork/rewind brief, 2026-10-06).
    SessionForked {
        /// The new session's summary: `forked_from` names the source session and the last `Seq`
        /// copied into it, `parent` is `None`, and `cwd` and `model` are the source's.
        summary: SessionSummary,
        /// `Some` exactly when the request carried `restore_files: true`; an explicit `null`
        /// otherwise, never an omitted member.
        restored: Option<RestoreSummary>,
    },
    /// Answers `workspace/undoRestore`.
    WorkspaceRestored {
        /// What this restore changed. Its `label` names the safety snapshot THIS restore took of
        /// the files as they were, so a client can undo the undo.
        restored: RestoreSummary,
    },
    /// Snapshot of residency when the explicit request finished.
    ModelWarmth {
        /// Session that requested the operation.
        session: SessionId,
        /// True only if Ollama confirmed residency after the request.
        loaded: bool,
        /// True only if this client initiated a successful load.
        warmed: bool,
    },
    /// Read-only report. Never changes the historical verification verdict.
    TestComparison {
        /// Session selected in the request.
        session: SessionId,
        /// Source turn.
        turn: TurnId,
        /// A named assertion failed before and the same test passed after.
        caught: bool,
        /// Explanation, including inconclusive results.
        detail: String,
        /// Bounded before output, empty if no command ran.
        before: String,
        /// Bounded after output, empty if no command ran.
        after: String,
    },
    /// Current objective and progress for the requested conversation.
    Goal {
        /// Owning conversation.
        session: SessionId,
        /// Absent after clearing or when no goal has been set.
        goal: Option<GoalView>,
    },
    /// Newest first, scoped to the user's current project.
    TeamActivity {
        /// One bounded page of team history.
        runs: Vec<crate::TeamRunView>,
        /// Supply to team/activity to see older runs.
        next: Option<u32>,
    },
    /// Saved preference for future team turns.
    TeamMode {
        /// Hybrid until a user chooses otherwise.
        mode: crate::TeamMode,
        /// Saved model limits for team runs.
        #[serde(default)]
        limits: crate::TeamLimits,
    },
    /// At most one excerpt per session. Excludes assistant and tool output.
    SessionMatches {
        /// Literal query for correlating responses.
        query: String,
        /// Session ID, matched source (prompt or path), and excerpt.
        matches: Vec<(SessionId, String, String)>,
    },
}

/// What a restore of the workspace did, as `session/fork` (a rewind) and `workspace/undoRestore`
/// report it (the fork/rewind brief, 2026-10-06). `session` and `label` together name the safety
/// snapshot the restore took of the files as they were just BEFORE it ran, kept under a git ref of
/// the daemon's own: send both back, unchanged, in `workspace/undoRestore` to put those files
/// back. Neither is ever a git object id — a client never names one.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct RestoreSummary {
    /// The session whose namespace holds the safety snapshot. For a rewind, the SOURCE session
    /// (the one that was forked), not the new one.
    pub session: SessionId,
    /// This restore's own name inside that namespace: unique, and safe as a ref-name segment. An
    /// opaque string to a client — it is never parsed, shown as a time or built, only sent back.
    pub label: String,
    /// What the restore changed, from the snapshot of the files as they were before it to the
    /// state it restored — the same `FileChange` a turn's `WorkspaceSnapshotted` carries, in
    /// `git`'s own order. A file the restore deleted is `Deleted`, one it brought back `Added`.
    pub files: Vec<FileChange>,
    /// `true` when `files` is not the whole list: the change set exceeded the cap and `files` is
    /// a prefix (`omitted_files` says how many are missing), or the list could not be computed at
    /// all — then `files` is empty and `omitted_files` is `0`, and the restore itself still
    /// happened.
    pub truncated: bool,
    /// How many files `files` could not carry. `0` unless `truncated`, and `0` when the list could
    /// not be computed.
    pub omitted_files: u32,
}

/// One thing "Allow always" made the daemon remember, as `approval/remembered` reports it (the T2a
/// brief). The wire view of one entry of the pin store: what a human reads (`label`), what to send
/// back to forget it (`id`), and when it was approved.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct RememberedApproval {
    /// The store's own key for this entry, opaque to the client: never parsed, shown or built,
    /// only sent back, as it was received, in `approval/remembered`'s `remove`.
    pub id: String,
    /// What kind of approval this is.
    pub kind: RememberedKind,
    /// What a human reads: `git push` for a bash prefix, `example.com` (or `example.com:8443`) for
    /// a webfetch host, `Tavily web search` for the search provider.
    pub label: String,
    /// The project directory a bash prefix was approved for: `Some` for `bash`, and an explicit
    /// `null` on the wire, never an omitted member, for every other kind.
    pub project: Option<String>,
    /// When the human said "Allow always" (milliseconds, as every `Timestamp` is).
    pub pinned_at: Timestamp,
}

/// The kinds of approval `approval/remembered` lists (the T2a brief). A fieldless, closed enum, so
/// a plain snake_case string is enough — no tag needed, the same shape `McpScope` uses. MCP
/// approvals are not here: the method is for what Settings can show a human.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum RememberedKind {
    /// A command prefix for one project: `git push` approves every later `git push` command in it.
    Bash,
    /// A host (and, for a non-default port, a port) `webfetch` may fetch from.
    Webfetch,
    /// A search provider `websearch` may send queries to.
    Websearch,
}

/// Where the web-search key the daemon would use comes from (docs/design/websearch.md), carried by
/// `Response::WebsearchKey::source`. A fieldless enum, so a plain snake_case string is enough
/// — no tag needed, the same shape `HiddenFilter` uses. The environment wins over the file
/// when both exist, so `Env` means the key in use is one `websearch/key`'s `clear` cannot
/// remove (that only removes the file's entry).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum WebsearchKeySource {
    /// The provider's environment variable in the daemon's own process (`TAVILY_API_KEY` for
    /// Tavily).
    Env,
    /// The credentials file in the daemon's state directory.
    File,
}

/// One configured MCP server as `mcp/servers` reports it (the MCP-in-Settings spec): the wire
/// view of one entry of one scope's file (docs/design/mcp.md §4.2). It carries the NAMES of an
/// entry's environment variables and headers and never their values — there is no member a value
/// could ride in, the rule `Response::WebsearchKey` holds for the search key. A name defined at
/// several scopes appears once per scope, the lower entries marked `overridden_by`, because
/// Settings shows what a higher scope is hiding as well as what is in effect.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct McpServerView {
    /// The server's name: its key in the file's `mcpServers` object.
    pub name: String,
    /// The scope whose file defines this entry.
    pub scope: McpScope,
    /// `Some(scope)` when a higher scope defines the same name, so this entry is not in effect
    /// (a higher scope replaces a lower one whole, docs/design/mcp.md §4.2); `None` for the
    /// entry that is. An explicit `null` on the wire, never an omitted member.
    pub overridden_by: Option<McpScope>,
    /// The stdio server's executable; `None` when the entry has none.
    pub command: Option<String>,
    /// The stdio server's arguments, in order.
    pub args: Vec<String>,
    /// The HTTP server's endpoint; `None` when the entry has none.
    pub url: Option<String>,
    /// The names of the environment variables the entry sets. Names only — a value never
    /// crosses the wire in a response.
    pub env_keys: Vec<String>,
    /// The names of the headers the entry sets. Names only, for the same reason.
    pub header_keys: Vec<String>,
    /// Why the effective entry cannot run — the `reason` of `McpStatus::Disabled`
    /// (`crates/mcp/src/config.rs`): an unset `${VAR}`, both or neither of `command` and `url`, a
    /// `"type"` that disagrees with the transport. `None` when it can, and always `None` for an
    /// overridden entry (it is not in effect, so there is nothing to run). An explicit `null` on
    /// the wire, never an omitted member.
    pub problem: Option<String>,
}

/// The scope an MCP server definition lives at (docs/design/mcp.md §4.2), carried by
/// `McpServerView::scope` and `McpServerView::overridden_by`. A fieldless enum, so a plain
/// snake_case string is enough — no tag needed, the same shape `WebsearchKeySource` and
/// `HiddenFilter` use. Declaration order IS precedence order, lowest first, and `Ord` follows
/// it: it is also the order `Response::McpServers::servers` lists one name's scopes in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum McpScope {
    /// `$HEPH_STATE_DIR/mcp.json` — the user's own file, and the only scope `mcp/servers`'s
    /// `save` and `remove` write.
    User,
    /// `.mcp.json` in the project directory.
    Project,
    /// The file `--mcp-config PATH` names.
    Flag,
}

/// One skill the session's project would offer, as `skill/list` reports it (docs/design/
/// skills.md §7.2, verbatim field list). The WIRE copy of `hephaestus_core::skills::Skill`,
/// minus nothing this layer can reach: `protocol` depends only on `events`
/// (`scripts/check_boundaries.py`'s `ALLOWED["protocol"]`), so `core::instructions::Root`
/// (`core::skills::SkillRoot`) is not nameable here — `root` is carried as its rank, `u8`, the
/// same convention `events::SkillRecord`/`ScannedRootRecord`/`SkillSkipRecord` already use for
/// the identical reason (their own doc comments, `crates/events/src/journal.rs`).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct SkillView {
    /// The frontmatter `name`, already validated against the containing directory's name and
    /// the slug regex (skills.md Ruling S3).
    pub name: String,
    /// The frontmatter `description`.
    pub description: String,
    /// Which of the six ranked roots this skill was found under, by rank (0 = highest
    /// precedence) — see this struct's own doc for why a rank, not a named enum.
    pub root: u8,
    /// The skill's own directory — `<root>/<name>/`.
    pub path: String,
    /// Every frontmatter key this skill's `SKILL.md` declared other than `name`/`description`,
    /// in the order the hand-rolled parser encountered them (skills.md §2.2, Ruling S4) — read
    /// and recorded, never interpreted (§2.3).
    pub unparsed_keys: Vec<String>,
    /// Whether `disallowed-tools` specifically was among `unparsed_keys` (skills.md Ruling
    /// S5): the key is read, recorded, and never honoured, and the harness says so loudly
    /// rather than pretending it does not exist.
    pub disallowed_tools_present: bool,
}

/// One candidate directory the scan found but did not list, and why — `skill/list`'s
/// "name-or-dirname" shape (docs/design/skills.md §7.2, verbatim field list). The WIRE copy of
/// `hephaestus_core::skills::SkillSkipped`, `reason` rendered to text the same way
/// `events::SkillSkipRecord::reason` already is (`hephaestus_core::reason_label`) — a closed
/// reason vocabulary lives in `core::skills::SkipReason`, matched exhaustively at the one
/// production call site that renders it; this wire shape carries the rendered label, not a
/// second copy of the enum.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct SkillSkippedView {
    /// The best name available for display: the frontmatter `name` when the parser reached
    /// one, otherwise the candidate directory's own name.
    pub name: String,
    /// Which of the six ranked roots this candidate was found under, by rank — see
    /// [`SkillView::root`]'s own doc.
    pub root: u8,
    /// The candidate directory's path.
    pub path: String,
    /// Why it was skipped, human-readable.
    pub reason: String,
}

/// The outcome of scanning one of the six ranked roots, as `skill/list` reports it
/// (docs/design/skills.md §3.2, §7.2, verbatim field list). The WIRE copy of
/// `hephaestus_core::skills::ScannedRoot`, minus `entries_seen` — `skill/list`'s own field
/// list (§7.2) omits it; `JournalEvent::SkillIndexed`'s `ScannedRootRecord` is where that count
/// is provenance, not a client-facing fact. A missing root directory is not a skip — it is
/// `exists: false`, a value (Global Constraint 12, skills-plan.md).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct ScannedRootView {
    /// Which of the six ranked roots this is, by rank — see [`SkillView::root`]'s own doc.
    pub root: u8,
    /// The root directory's path.
    pub path: String,
    /// Whether the directory exists at all. `false` is a value, never a skip.
    pub exists: bool,
    /// `true` when `SKILL_DIR_SCAN_MAX_ENTRIES` stopped the scan of this root before it
    /// reached the end of the directory listing — an honesty flag, not a failure.
    pub truncated: bool,
}

/// Persisted control state. Only normal turn messages enter model context.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct GoalView {
    /// Exact original objective.
    pub objective: String,
    /// Frozen verification commands.
    pub checks: Vec<String>,
    /// Reasoning effort selected at submission.
    pub effort: Option<String>,
    /// First attempt, stable across pause and resume.
    pub start: TurnId,
    /// Last charged turn.
    pub turn: TurnId,
    /// Number of attempts started.
    pub attempt: u8,
    /// Inclusive attempt limit.
    pub max_attempts: u8,
    /// Current state of the controller.
    pub status: GoalStatus,
    /// Human-readable reason for continuing or stopping.
    pub detail: String,
}

/// A completion is an agent report, with separate evidence for selected checks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    /// A live turn owns the next transition.
    Running,
    /// User or restart interrupted work.
    Paused,
    /// Needs input or permission.
    Blocked,
    /// Out of attempts.
    Exhausted,
    /// Agent reported completion and all selected checks passed.
    Complete,
}

impl Response {
    /// The number of members in the closed set (web-client-plan.md Task 10/11 coordinator
    /// addendum item 5's kinds.ts census mandate). current+1 over the pre-Task-11 value of 20
    /// (skills-plan.md Task 11, docs/design/skills.md §7.2, Global Constraint 17 — a delta,
    /// captured here rather than remembered from an earlier spec): `Skills` is the only
    /// addition.
    ///
    /// 21 -> 22 (permission-modes-plan.md Task 4, docs/design/permission-modes.md §6.2,
    /// Ruling P9 — a delta, never a literal, per Global Constraint 11): `ModeSet` is the only
    /// addition, answering `session/setMode`.
    ///
    /// 22 -> 23 (docs/design/websearch.md, 2026-10-03 — a delta, never a literal): `WebsearchKey`
    /// is the only addition, answering `websearch/key`.
    ///
    /// 23 -> 24 (the MCP-in-Settings spec, 2026-10-05 — a delta, never a literal): `McpServers`
    /// is the only addition, answering `mcp/servers`.
    ///
    /// 24 -> 25 (the ask_user spec, 2026-10-06 — a delta, never a literal): `QuestionRecorded` is
    /// the only addition, answering `question/respond`. `ApprovalRecorded` could not be reused:
    /// it carries an `ApprovalId`, and a question has its own id space.
    ///
    /// 25 -> 26 (the T2a brief, 2026-10-06 — a delta, never a literal): `RememberedApprovals` is
    /// the only addition, answering `approval/remembered`.
    ///
    /// 26 -> 28 (the fork/rewind brief, 2026-10-06 — a delta, never a literal): `SessionForked`
    /// and `WorkspaceRestored` are the two additions, answering `session/fork` and
    /// `workspace/undoRestore`.
    pub const VARIANTS: usize = 34;

    /// The wire discriminant of every member, in declaration order — the `#[serde(tag =
    /// "type")]` value each variant serializes as. Matches `response_tag_values_are_pinned`'s
    /// 23-entry list below plus `"models"` reinserted at its declared position.
    pub const NAMES: [&'static str; Self::VARIANTS] = [
        "initialized",
        "session_created",
        "session_resumed",
        "sessions",
        "session_closed",
        "session_deleted",
        "appended",
        "events",
        "context",
        "subscribed",
        "unsubscribed",
        "turn_submitted",
        "steered",
        "interrupted",
        "approval_recorded",
        "models",
        "blob_stored",
        "blob",
        "turn_diff",
        "compacted",
        "skills",
        "mode_set",
        "websearch_key",
        "mcp_servers",
        "question_recorded",
        "remembered_approvals",
        "session_forked",
        "workspace_restored",
        "model_warmth",
        "test_comparison",
        "goal",
        "team_activity",
        "team_mode",
        "session_matches",
    ];

    /// The wire discriminant of this value. Exhaustive match, no `_` arm.
    pub fn kind(&self) -> &'static str {
        match self {
            Response::Initialized { .. } => "initialized",
            Response::SessionCreated { .. } => "session_created",
            Response::SessionResumed { .. } => "session_resumed",
            Response::Sessions { .. } => "sessions",
            Response::SessionClosed { .. } => "session_closed",
            Response::SessionDeleted { .. } => "session_deleted",
            Response::Appended { .. } => "appended",
            Response::Events { .. } => "events",
            Response::Context { .. } => "context",
            Response::Subscribed { .. } => "subscribed",
            Response::Unsubscribed { .. } => "unsubscribed",
            Response::TurnSubmitted { .. } => "turn_submitted",
            Response::Steered { .. } => "steered",
            Response::Interrupted { .. } => "interrupted",
            Response::ApprovalRecorded { .. } => "approval_recorded",
            Response::Models { .. } => "models",
            Response::BlobStored { .. } => "blob_stored",
            Response::Blob { .. } => "blob",
            Response::TurnDiff { .. } => "turn_diff",
            Response::Compacted { .. } => "compacted",
            Response::Skills { .. } => "skills",
            Response::ModeSet { .. } => "mode_set",
            Response::WebsearchKey { .. } => "websearch_key",
            Response::McpServers { .. } => "mcp_servers",
            Response::QuestionRecorded { .. } => "question_recorded",
            Response::RememberedApprovals { .. } => "remembered_approvals",
            Response::SessionForked { .. } => "session_forked",
            Response::WorkspaceRestored { .. } => "workspace_restored",
            Response::ModelWarmth { .. } => "model_warmth",
            Response::TestComparison { .. } => "test_comparison",
            Response::Goal { .. } => "goal",
            Response::TeamActivity { .. } => "team_activity",
            Response::TeamMode { .. } => "team_mode",
            Response::SessionMatches { .. } => "session_matches",
        }
    }
}

/// What a compaction pass did (docs/design/compaction.md §6.2). A closed set, matched
/// exhaustively with no `_` arm (Global Constraint 10). Every non-`Compacted` member is an
/// honest answer to a well-formed request, not a failure — `sandbox::confine`'s doctrine
/// (`Enforcement::Unenforced` is reported, never an `Err`) and `VcsStatus`'s shape
/// (diffs.md §3.2) at a third site.
///
/// The WIRE copy of `hephaestus_core::compaction::CompactionOutcome` — a deliberate second
/// declaration, not a shared type: `protocol` depends only on `events`
/// (`scripts/check_boundaries.py`'s `ALLOWED["protocol"]`), so no `From` impl lives here;
/// `crates/server/src/dispatch.rs` maps between the two (compaction-plan.md Task 10), the same
/// shape `vcs_map.rs` already uses for `hephaestus_vcs::VcsStatus` -> `events::VcsStatus`.
///
/// `#[serde(tag = "outcome")]`: the tag name mirrors the field it sits under
/// (`Response::Compacted::outcome`), the same convention `RepairAction`'s `tag = "repair"`
/// uses for `SessionResumed::repaired` above.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CompactionOutcome {
    /// A pass ran and appended shadows.
    Compacted {
        /// Which tier ran.
        strategy: CompactionStrategy,
        /// The steps the pass acted over.
        range: SurfaceRange,
        /// Every `Shadow` the pass appended, in append order (compaction.md §5.2's invariant,
        /// made explicit on the wire so a client need not derive it).
        shadows: Vec<Seq>,
        /// `Some` only for `Summarize`; the two counts `ShadowCause::Summary` also carries.
        tokens_before: Option<u64>,
        /// `Some` only for `Summarize`; see `tokens_before`.
        tokens_after: Option<u64>,
    },
    /// Nothing was eligible: fewer than two steps outside the retained tail, or every
    /// candidate already shadowed.
    NothingToDo,
    /// The summary was produced and refused (compaction.md §4.6), or the session's circuit
    /// breaker is open. History is intact; `reason` is the failing check.
    Rejected {
        /// Which check failed, or why the breaker refused to attempt one.
        reason: String,
    },
    /// The preventive measurement is unavailable in this session (compaction.md §2.3). Carries
    /// WHICH, so a client renders the reason rather than a dead button.
    Unavailable {
        /// Which fact is missing.
        reason: CompactionUnavailable,
    },
    /// An explicit `range` names steps this log cannot legally compact (compaction.md §3.3).
    /// The params decoded perfectly, so this is an outcome and not `-32602`.
    RangeIllegal {
        /// What made the range illegal.
        detail: String,
    },
}

/// Which fact a [`CompactionOutcome::Unavailable`] is missing (compaction.md §2.3, §4.7). The
/// WIRE copy of `hephaestus_core::compaction::CompactionUnavailable`, same reasoning as
/// `CompactionOutcome`'s own doc comment. A fieldless enum, so a plain snake_case string is
/// enough — no tag needed, the same shape `HiddenFilter` uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum CompactionUnavailable {
    /// `SessionConfig::context_window` is `None`.
    NoContextWindow,
    /// No usage has been observed yet.
    NoUsageObserved,
    /// The budget arithmetic saturated to zero.
    BudgetExhausted,
    /// The summarization request could not reach a provider — a transport error, a 401, or a
    /// stream that ended without a terminal event. Not an audit rejection (compaction.md §4.7).
    NoProvider,
}

/// One selectable model profile, as the server's configuration holds it (spec §4.2, Ruling D2:
/// carry the parts, never a rendered label — a server must not decide a client's presentation
/// string). A **hand-built DTO with exactly these six fields and no blanket conversion from
/// `hephaestus_core::ingredients::ProviderProfile`** (Ruling D3): that omission is what stops
/// `api_key` from ever crossing this seam by accident, however `ProviderProfile` grows.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize, TS)]
pub struct ModelProfileView {
    /// THE SELECTION KEY: exactly what `session/create { model }` accepts, and what
    /// `SessionSummary::model` will read back. The default profile's key is its own model tag;
    /// a named profile's key is its `[models.<name>]` table name (provider-wiring.md §3.8).
    pub name: String,
    /// The exact model tag the endpoint is sent — shown for disambiguation when two profiles
    /// point at the same family.
    pub model_tag: String,
    /// The wire dialect: `"openai"` or `"anthropic"`.
    pub dialect: String,
    /// Origin only, e.g. `"http://127.0.0.1:11434"`.
    pub base_url: String,
    /// The reasoning-effort levels this model accepts, in the order to show them (`"none"`,
    /// `"low"`, `"medium"`, ...) — the model's own names, as it reported them (Ollama's
    /// `/api/show`) or as the profile's `reasoning_efforts` lists them, never a fixed list.
    /// EMPTY means the model reports none: show no picker, and `turn/submit`'s `effort` must
    /// stay `null` (any level is refused `-32602`). A level named here is the only kind
    /// `turn/submit` accepts for a session of this model.
    pub efforts: Vec<String>,
    /// What the model does when a turn names no level, when that is known: the profile's own
    /// `reasoning_effort` (what the server sends when the turn does not choose), else the
    /// level the endpoint reported as the model's default (Ollama's `thinking.default`). `null`
    /// when neither is known — "the model's own default" is then all that can be said. Not
    /// necessarily one of `efforts`: it is what the endpoint reported, shown as-is.
    pub default_effort: Option<String>,
}

/// A summary of one session, as returned by `session/list`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
pub struct SessionSummary {
    /// The session's id.
    pub id: SessionId,
    /// The working directory the session runs in.
    pub cwd: String,
    /// The model the session started with.
    pub model: String,
    /// When the session was created.
    pub created_at: Timestamp,
    /// When the session was last appended to.
    pub updated_at: Timestamp,
    /// The `Seq` the next append will mint.
    pub next_seq: Seq,
    /// Whether the session is closed.
    pub closed: bool,
    /// Child-session link (docs/design.md 2.9), if this session was spawned from another.
    pub parent: Option<ParentLink>,
    /// Set when this session began as a fork of another, rather than a fresh spawn.
    pub forked_from: Option<ParentLink>,
    /// Highest turn opened; `None` before the first `TurnStarted`.
    pub last_turn: Option<TurnId>,
    /// Highest step opened; `None` before the first `StepStarted`. Distinct from `last_turn`
    /// because a turn can be open with no step in it yet.
    pub last_step: Option<StepId>,
    /// Whether `session/delete` hid this session (Task 18). Present on every summary, not only
    /// under `HiddenFilter::Include`, so a client rendering a mixed list does not have to infer
    /// it from which query it ran.
    pub hidden: bool,
    /// The model's context window, in tokens, when known — the same fact
    /// `SessionConfig::context_window` (`crates/core/src/config.rs`) carries, put on the wire so
    /// a client's heat gauge can compute a real budget instead of staying `unknown` forever.
    /// `None` is the ORDINARY state for a discovered model with no known window (that struct's
    /// own doc comment: "both directions of a wrong guessed window are harmful"), not a
    /// degraded or not-yet-loaded value — there is no other state to distinguish it from.
    /// `#[serde(default)]` on the field (not a container-level `deny_unknown_fields` bypass)
    /// so a JSON object built before this field existed — the two hand-typed fixtures in
    /// `crates/cli/src/session.rs` and `crates/cli/src/repl.rs` that construct a
    /// `SessionSummary` via `serde_json::from_str` rather than a struct literal — keeps
    /// deserializing to `None` unchanged, with no fixture edit required.
    #[serde(default)]
    pub context_window: Option<u32>,
    /// The first line of the first **human-origin** `UserMessage` that has any text, derived at
    /// response time from the log and never persisted — the same pattern `context_window`
    /// above already set: never read from SQL, filled in by `dispatch.rs` before any of the
    /// three summary-carrying responses is emitted (ui-mac-native-plan.md T1,
    /// docs/design/server-crate.md §5.5). A human prompt with no text (an image alone, or only
    /// whitespace) is skipped, so a later one can name the session. `None` covers two honest
    /// cases, not one: no human prompt with text has reached the log yet (always true of
    /// `Response::SessionCreated` — a brand-new session has no turn on it), or a failed read —
    /// which never fails the request itself, the same standing rule `context_window`'s own
    /// `None` already follows for a model with no known window.
    /// `#[serde(default)]`, exactly `context_window`'s shape, for the same reason: the
    /// hand-typed JSON fixtures that predate this field (`crates/cli/src/session.rs`,
    /// `crates/cli/src/repl.rs`, `crates/tui/src/screens/overlay.rs`) keep deserializing to
    /// `None` unchanged, no fixture edit required.
    #[serde(default)]
    pub title: Option<String>,
    /// The session's permission mode (docs/design/permission-modes.md §5.2, Ruling P7).
    /// `#[serde(default)]`, exactly `context_window`'s shape, with the one difference stated
    /// here rather than left for a reader to infer: `None` is not "unknown" the way
    /// `context_window`'s `None` is a model with no known window — here `None` means "this
    /// summary was not built from a loaded log". `Response::SessionCreated` and
    /// `Response::SessionResumed` always carry `Some`; `Response::Sessions` rows for sessions
    /// this process has not loaded carry `None`.
    #[serde(default)]
    pub mode: Option<PermissionMode>,
}

/// What crash recovery appended, so a UI can report what it healed (spec §4).
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize, TS)]
#[serde(tag = "repair", rename_all = "snake_case")]
pub enum RepairAction {
    /// A synthetic `ToolResult` was appended for a call that never answered.
    SyntheticResult {
        /// The call that was answered synthetically.
        call: ToolCallId,
        /// The `Seq` of the synthetic result.
        seq: Seq,
    },
    /// Case (b): the call was declared by an `AssistantMessage` and never dispatched — two
    /// appends. Distinct from `SyntheticResult` because the operator-visible difference is
    /// real: "the tool ran and we lost the result" vs "the tool never started".
    UndispatchedCall {
        /// The call that was declared but never dispatched.
        call: ToolCallId,
        /// The `Seq` of the synthetic `ToolCallSkipped`.
        skip_seq: Seq,
        /// The `Seq` of the synthetic `ToolResult`.
        result_seq: Seq,
    },
    /// A `TurnEnded { reason: Interrupted }` was appended for a turn the process died mid-way
    /// through.
    TurnInterrupted {
        /// The turn that was marked interrupted.
        turn: TurnId,
        /// The `Seq` of the `TurnEnded` event.
        seq: Seq,
    },
}

#[cfg(test)]
mod tests {
    use hephaestus_events::{EventBody, JournalEvent, SessionEndReason};

    use super::*;
    use crate::request::Request;
    use crate::rpc::Capabilities;

    fn sample_event() -> Event {
        Event {
            seq: Seq(0),
            session: SessionId::new("s1"),
            at: Timestamp(0),
            body: EventBody::Journal(JournalEvent::SessionEnded {
                reason: SessionEndReason::Closed,
            }),
        }
    }

    fn sample_context() -> ContextView {
        ContextView {
            system_prompt: None,
            tools: vec![],
            nodes: vec![],
            replace_generation: 0,
        }
    }

    fn sample_session_summary() -> SessionSummary {
        SessionSummary {
            id: SessionId::new("s1"),
            cwd: "/repo".to_string(),
            model: "claude".to_string(),
            created_at: Timestamp(0),
            updated_at: Timestamp(1),
            next_seq: Seq(2),
            closed: false,
            parent: None,
            forked_from: None,
            last_turn: Some(TurnId(1)),
            last_step: Some(StepId::new(1, 0)),
            hidden: false,
            context_window: None,
            title: None,
            mode: None,
        }
    }

    /// One value of every `Response` variant, in declaration order.
    fn all_variants() -> Vec<Response> {
        vec![
            Response::Initialized {
                protocol_version: 0,
                server_version: "0.1.0".to_string(),
                schema_version: 0,
                capabilities: Capabilities::v1_without_loop(),
                workspace: None,
                suggested_check: None,
                build_id: None,
            },
            Response::SessionCreated {
                summary: sample_session_summary(),
            },
            Response::SessionResumed {
                summary: sample_session_summary(),
                repaired: vec![RepairAction::TurnInterrupted {
                    turn: TurnId(0),
                    seq: Seq(4),
                }],
            },
            Response::Sessions {
                sessions: vec![sample_session_summary()],
            },
            Response::SessionClosed {
                session: SessionId::new("s1"),
            },
            Response::SessionDeleted {
                session: SessionId::new("s1"),
                seq: Seq(3),
            },
            Response::Appended {
                session: SessionId::new("s1"),
                seqs: vec![Seq(0), Seq(1)],
                next_seq: Seq(2),
            },
            Response::Events {
                events: vec![sample_event()],
                next_seq: Seq(1),
            },
            Response::Context {
                context: sample_context(),
            },
            Response::Subscribed {
                session: SessionId::new("s1"),
                from_seq: Seq(0),
            },
            Response::Unsubscribed {
                session: SessionId::new("s1"),
            },
            Response::TurnSubmitted {
                session: SessionId::new("s1"),
                turn: TurnId(0),
            },
            Response::Steered {
                session: SessionId::new("s1"),
                item: SteerItemId::new("steer-0"),
                channel: SteerChannel::Steer,
            },
            Response::Interrupted {
                session: SessionId::new("s1"),
            },
            Response::ApprovalRecorded {
                approval: ApprovalId(3),
            },
            Response::BlobStored {
                hash: BlobHash::new("abc123"),
                mime: "image/png".to_string(),
                width: 10,
                height: 20,
                size: 1234,
            },
            Response::Blob {
                hash: BlobHash::new("abc123"),
                mime: "image/png".to_string(),
                width: 10,
                height: 20,
                size: 1234,
                data: "base64data".to_string(),
            },
            Response::TurnDiff {
                session: SessionId::new("s1"),
                turn: TurnId(0),
                base: ObjectId::new("0123456789abcdef0123456789abcdef01234567"),
                head: ObjectId::new("89abcdef0123456789abcdef0123456789abcdef"),
                text: "diff --git a/f b/f\n".to_string(),
                truncated: false,
                omitted_files: 0,
                total_bytes: 19,
            },
            Response::Compacted {
                session: SessionId::new("s1"),
                outcome: CompactionOutcome::Compacted {
                    strategy: CompactionStrategy::Prune,
                    range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 2)).unwrap(),
                    shadows: vec![Seq(3), Seq(4)],
                    tokens_before: None,
                    tokens_after: None,
                },
            },
            Response::Skills {
                listed: vec![SkillView {
                    name: "code-review".to_string(),
                    description: "Review a diff for correctness bugs.".to_string(),
                    root: 0,
                    path: "/repo/.hephaestus/skills/code-review".to_string(),
                    unparsed_keys: vec!["disallowed-tools".to_string()],
                    disallowed_tools_present: true,
                }],
                skipped: vec![SkillSkippedView {
                    name: "broken-one".to_string(),
                    root: 1,
                    path: "/repo/.claude/skills/broken-one".to_string(),
                    reason: "frontmatter has no `name`".to_string(),
                }],
                roots: vec![ScannedRootView {
                    root: 0,
                    path: "/repo/.hephaestus/skills".to_string(),
                    exists: true,
                    truncated: false,
                }],
                catalog_digest_at_session_start: Some("aaaa".to_string()),
                catalog_digest_now: "bbbb".to_string(),
            },
            Response::ModeSet {
                session: SessionId::new("s1"),
                mode: PermissionMode::Plan,
                pending: false,
            },
            Response::WebsearchKey {
                provider: "tavily".to_string(),
                configured: true,
                source: Some(WebsearchKeySource::File),
            },
            Response::McpServers {
                path: "/home/u/.hephaestus/mcp.json".to_string(),
                servers: vec![
                    sample_mcp_server_view(),
                    McpServerView {
                        scope: McpScope::Project,
                        overridden_by: None,
                        command: None,
                        args: vec![],
                        url: Some("https://mcp.example.com/rpc".to_string()),
                        env_keys: vec![],
                        header_keys: vec!["Authorization".to_string()],
                        problem: Some(
                            "environment variable \"MCP_TOKEN\" is not set and has no `:-default`"
                                .to_string(),
                        ),
                        ..sample_mcp_server_view()
                    },
                ],
            },
            Response::QuestionRecorded {
                question: QuestionId(5),
            },
            Response::RememberedApprovals {
                path: "/home/u/.hephaestus/mcp-approvals.json".to_string(),
                items: sample_remembered_approvals(),
            },
            Response::SessionForked {
                summary: sample_session_summary(),
                restored: Some(sample_restore_summary()),
            },
            Response::WorkspaceRestored {
                restored: sample_restore_summary(),
            },
            Response::ModelWarmth {
                session: SessionId::new("s1"),
                loaded: true,
                warmed: false,
            },
            Response::TestComparison {
                session: SessionId::new("s1"),
                turn: TurnId(1),
                caught: false,
                detail: "Inconclusive".into(),
                before: String::new(),
                after: String::new(),
            },
            Response::Goal {
                session: SessionId::new("s1"),
                goal: None,
            },
            Response::TeamActivity {
                runs: vec![],
                next: None,
            },
            Response::TeamMode {
                mode: crate::TeamMode::Hybrid,
                limits: Default::default(),
            },
            Response::SessionMatches {
                query: "noon".into(),
                matches: vec![(SessionId::new("s1"), "prompt".into(), "at noon".into())],
            },
        ]
    }

    /// A restore that changed one file of each interesting shape: a modified text file, and a
    /// deleted one.
    fn sample_restore_summary() -> RestoreSummary {
        RestoreSummary {
            session: SessionId::new("s1"),
            label: "1700000000000".to_string(),
            files: vec![
                FileChange {
                    path: "src/main.rs".to_string(),
                    previous_path: None,
                    status: hephaestus_events::ChangeStatus::Modified,
                    added: Some(3),
                    removed: Some(1),
                },
                FileChange {
                    path: "notes.txt".to_string(),
                    previous_path: None,
                    status: hephaestus_events::ChangeStatus::Deleted,
                    added: Some(0),
                    removed: Some(12),
                },
            ],
            truncated: false,
            omitted_files: 0,
        }
    }

    /// One entry of each kind, as the store lists them: this project's bash prefix first.
    fn sample_remembered_approvals() -> Vec<RememberedApproval> {
        vec![
            RememberedApproval {
                id: "bash:/work/p\u{0}git\u{0}push".to_string(),
                kind: RememberedKind::Bash,
                label: "git push".to_string(),
                project: Some("/work/p".to_string()),
                pinned_at: Timestamp(1_700_000_000_000),
            },
            RememberedApproval {
                id: "webfetch:example.com".to_string(),
                kind: RememberedKind::Webfetch,
                label: "example.com".to_string(),
                project: None,
                pinned_at: Timestamp(2),
            },
            RememberedApproval {
                id: "websearch:tavily".to_string(),
                kind: RememberedKind::Websearch,
                label: "Tavily web search".to_string(),
                project: None,
                pinned_at: Timestamp(3),
            },
        ]
    }

    /// A user-scope stdio entry that a project-scope entry of the same name overrides.
    fn sample_mcp_server_view() -> McpServerView {
        McpServerView {
            name: "github".to_string(),
            scope: McpScope::User,
            overridden_by: Some(McpScope::Project),
            command: Some("npx".to_string()),
            args: vec!["-y".to_string(), "server-github".to_string()],
            url: None,
            env_keys: vec!["GITHUB_TOKEN".to_string()],
            header_keys: vec![],
            problem: None,
        }
    }

    /// Pins `Response::NAMES` against every real variant's `kind()`, in TRUE declaration
    /// order — `all_variants()` above deliberately omits `Models` ("exercised separately"),
    /// so this test builds its own full 19-value vec rather than patching that one, to avoid
    /// disturbing `every_response_variant_round_trips`'s pinned length of 18.
    #[test]
    fn kind_matches_names() {
        let mut variants = all_variants();
        // `Models` is declared between `ApprovalRecorded` and `BlobStored` — insert it there
        // so this vec is in true declaration order, matching `Response::NAMES`.
        let blob_stored_index = variants
            .iter()
            .position(|v| matches!(v, Response::BlobStored { .. }))
            .expect("all_variants() carries BlobStored");
        variants.insert(
            blob_stored_index,
            Response::Models {
                models: vec![ModelProfileView {
                    name: "default".to_string(),
                    model_tag: "claude-x".to_string(),
                    dialect: "anthropic".to_string(),
                    base_url: "http://127.0.0.1:11434".to_string(),
                    efforts: Vec::new(),
                    default_effort: None,
                }],
            },
        );
        let kinds: Vec<&'static str> = variants.iter().map(Response::kind).collect();
        assert_eq!(kinds, Response::NAMES);
    }

    #[test]
    fn every_response_variant_round_trips() {
        let variants = all_variants();
        assert_eq!(
            variants.len(),
            Response::VARIANTS - 1,
            "Response has 33 variants (Models is exercised separately)"
        );
        let json = serde_json::to_string(&variants).unwrap();
        let round_tripped: Vec<Response> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, variants);
    }

    #[test]
    fn repair_actions_round_trip() {
        let actions = vec![
            RepairAction::SyntheticResult {
                call: ToolCallId::new("t1"),
                seq: Seq(3),
            },
            RepairAction::UndispatchedCall {
                call: ToolCallId::new("t2"),
                skip_seq: Seq(4),
                result_seq: Seq(5),
            },
            RepairAction::TurnInterrupted {
                turn: TurnId(2),
                seq: Seq(9),
            },
        ];
        let expected_tags = ["synthetic_result", "undispatched_call", "turn_interrupted"];
        for (action, expected_tag) in actions.iter().zip(expected_tags) {
            let value = serde_json::to_value(action).unwrap();
            assert_eq!(
                value.get("repair").and_then(|v| v.as_str()),
                Some(expected_tag),
                "expected `repair`: {expected_tag:?} in {value}"
            );
        }
        let json = serde_json::to_string(&actions).unwrap();
        let round_tripped: Vec<RepairAction> = serde_json::from_str(&json).unwrap();
        assert_eq!(round_tripped, actions);
    }

    /// A round-trip test is satisfied by any self-consistent encoding — it would not catch a
    /// rename of the `"type"` tag values. These are wire format (`docs/design/
    /// server-crate.md` §5.5), so pin the literal strings.
    #[test]
    fn response_tag_values_are_pinned() {
        let expected_tags = [
            "initialized",
            "session_created",
            "session_resumed",
            "sessions",
            "session_closed",
            "session_deleted",
            "appended",
            "events",
            "context",
            "subscribed",
            "unsubscribed",
            "turn_submitted",
            "steered",
            "interrupted",
            "approval_recorded",
            "blob_stored",
            "blob",
            "turn_diff",
            "compacted",
            "skills",
            "mode_set",
            "websearch_key",
            "mcp_servers",
            "question_recorded",
            "remembered_approvals",
            "session_forked",
            "workspace_restored",
            "model_warmth",
            "test_comparison",
            "goal",
            "team_activity",
            "team_mode",
            "session_matches",
        ];
        let variants = all_variants();
        assert_eq!(variants.len(), expected_tags.len());
        for (response, expected_tag) in variants.iter().zip(expected_tags) {
            let value = serde_json::to_value(response).unwrap();
            assert_eq!(
                value.get("type").and_then(|v| v.as_str()),
                Some(expected_tag),
                "expected `type`: {expected_tag:?} in {value}"
            );
        }
    }

    /// Server-split-plan Task 1: the three control-frame answer shapes (spec §6.4.7's delta
    /// table), pinned field-by-field on the wire — tag AND member names — not just via the
    /// self-consistent round trip above. These are dormant until the §6.4 dispatch paths land
    /// (Tasks 7–10), so this test is the only thing holding their wire shape until then.
    #[test]
    fn control_response_wire_shapes_are_pinned() {
        let steered = serde_json::to_value(Response::Steered {
            session: SessionId::new("s1"),
            item: SteerItemId::new("steer-0"),
            channel: SteerChannel::Steer,
        })
        .unwrap();
        assert_eq!(
            steered,
            serde_json::json!({
                "type": "steered",
                "session": "s1",
                "item": "steer-0",
                "channel": "steer",
            })
        );

        let interrupted = serde_json::to_value(Response::Interrupted {
            session: SessionId::new("s1"),
        })
        .unwrap();
        assert_eq!(
            interrupted,
            serde_json::json!({ "type": "interrupted", "session": "s1" })
        );

        let recorded = serde_json::to_value(Response::ApprovalRecorded {
            approval: ApprovalId(3),
        })
        .unwrap();
        assert_eq!(
            recorded,
            serde_json::json!({ "type": "approval_recorded", "approval": 3 })
        );

        // The ask_user spec's answer to `question/respond`: `{type, question}` and nothing else,
        // for an answer and a dismissal alike.
        let question_recorded = serde_json::to_value(Response::QuestionRecorded {
            question: QuestionId(5),
        })
        .unwrap();
        assert_eq!(
            question_recorded,
            serde_json::json!({ "type": "question_recorded", "question": 5 })
        );
    }

    /// PINNED WIRE SHAPE for the answer to `approval/remembered` (the T2a brief): `{type, path,
    /// items}`, each item `{id, kind, label, project, pinned_at}` with `project` an explicit `null`
    /// for every kind but bash, and `kind` one of three snake_case strings. The `id` rides as an
    /// ordinary JSON string, a bash one holding its NUL separators as `\u0000`.
    #[test]
    fn remembered_approvals_wire_shape_is_pinned() {
        let value = serde_json::to_value(Response::RememberedApprovals {
            path: "/home/u/.hephaestus/mcp-approvals.json".to_string(),
            items: sample_remembered_approvals(),
        })
        .unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "type": "remembered_approvals",
                "path": "/home/u/.hephaestus/mcp-approvals.json",
                "items": [
                    {
                        "id": "bash:/work/p\u{0}git\u{0}push",
                        "kind": "bash",
                        "label": "git push",
                        "project": "/work/p",
                        "pinned_at": 1_700_000_000_000u64,
                    },
                    {
                        "id": "webfetch:example.com",
                        "kind": "webfetch",
                        "label": "example.com",
                        "project": null,
                        "pinned_at": 2,
                    },
                    {
                        "id": "websearch:tavily",
                        "kind": "websearch",
                        "label": "Tavily web search",
                        "project": null,
                        "pinned_at": 3,
                    },
                ],
            })
        );
        let empty = serde_json::to_value(Response::RememberedApprovals {
            path: String::new(),
            items: vec![],
        })
        .unwrap();
        assert_eq!(
            empty,
            serde_json::json!({ "type": "remembered_approvals", "path": "", "items": [] })
        );
    }

    /// PINNED WIRE SHAPE for the two new answers (the fork/rewind brief, 2026-10-06):
    /// `session_forked` is `{type, summary, restored}` with `restored` an explicit `null` for a
    /// plain fork, and `workspace_restored` is `{type, restored}`; a `RestoreSummary` is
    /// `{session, label, files, truncated, omitted_files}`.
    #[test]
    fn restore_summary_wire_shape_is_pinned() {
        let restored = serde_json::to_value(sample_restore_summary()).unwrap();
        assert_eq!(
            restored,
            serde_json::json!({
                "session": "s1",
                "label": "1700000000000",
                "files": [
                    {
                        "path": "src/main.rs",
                        "previous_path": null,
                        "status": "modified",
                        "added": 3,
                        "removed": 1,
                    },
                    {
                        "path": "notes.txt",
                        "previous_path": null,
                        "status": "deleted",
                        "added": 0,
                        "removed": 12,
                    },
                ],
                "truncated": false,
                "omitted_files": 0,
            })
        );

        let undone = serde_json::to_value(Response::WorkspaceRestored {
            restored: sample_restore_summary(),
        })
        .unwrap();
        assert_eq!(undone["type"], "workspace_restored");
        assert_eq!(undone["restored"], restored);

        let plain = serde_json::to_value(Response::SessionForked {
            summary: sample_session_summary(),
            restored: None,
        })
        .unwrap();
        assert_eq!(plain["type"], "session_forked");
        assert_eq!(
            plain["restored"],
            serde_json::Value::Null,
            "a plain fork reports an explicit null, not an omitted member: {plain}"
        );
        assert_eq!(
            plain["summary"],
            serde_json::to_value(sample_session_summary()).unwrap()
        );
        let rewound = serde_json::to_value(Response::SessionForked {
            summary: sample_session_summary(),
            restored: Some(sample_restore_summary()),
        })
        .unwrap();
        assert_eq!(rewound["restored"], restored);
    }

    /// The three `kind` spellings a client matches on, pinned like `WebsearchKeySource`'s: a
    /// round trip alone would accept any consistent rename.
    #[test]
    fn remembered_kind_wire_spellings_are_pinned() {
        for (kind, spelling) in [
            (RememberedKind::Bash, "bash"),
            (RememberedKind::Webfetch, "webfetch"),
            (RememberedKind::Websearch, "websearch"),
        ] {
            let json = serde_json::to_value(kind).unwrap();
            assert_eq!(json, serde_json::json!(spelling));
            assert_eq!(
                serde_json::from_value::<RememberedKind>(json).unwrap(),
                kind
            );
        }
        assert!(serde_json::from_value::<RememberedKind>(serde_json::json!("mcp")).is_err());
    }

    /// ctx-window Task 1: `context_window: None` and `context_window: Some(200_000)` both
    /// survive `serde_json` through a bare `SessionSummary` AND through every summary-carrying
    /// `Response` variant (`SessionCreated`, `SessionResumed`, `Sessions`) — proving the field
    /// rides all three wire shapes named in `PROTOCOL_VERSION`'s 17 -> 18 paragraph. Also pins
    /// the `#[serde(default)]` choice from the other direction: a JSON object with no
    /// `"context_window"` key at all (the shape the two pre-existing `crates/cli` JSON
    /// fixtures — `session.rs`/`repl.rs` — build) still deserializes to `None`, not an error.
    #[test]
    fn context_window_round_trips_through_every_summary_carrying_response() {
        for window in [None, Some(200_000u32)] {
            let summary = SessionSummary {
                context_window: window,
                ..sample_session_summary()
            };

            let json = serde_json::to_value(&summary).unwrap();
            assert_eq!(
                json.get("context_window").cloned(),
                Some(serde_json::to_value(window).unwrap()),
                "expected context_window: {window:?} in {json}"
            );
            let round_tripped: SessionSummary = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped.context_window, window);

            let created = Response::SessionCreated {
                summary: summary.clone(),
            };
            let created_json = serde_json::to_value(&created).unwrap();
            let created_back: Response = serde_json::from_value(created_json).unwrap();
            match created_back {
                Response::SessionCreated { summary } => {
                    assert_eq!(summary.context_window, window)
                }
                other => panic!("expected SessionCreated, got {other:?}"),
            }

            let resumed = Response::SessionResumed {
                summary: summary.clone(),
                repaired: vec![],
            };
            let resumed_json = serde_json::to_value(&resumed).unwrap();
            let resumed_back: Response = serde_json::from_value(resumed_json).unwrap();
            match resumed_back {
                Response::SessionResumed { summary, .. } => {
                    assert_eq!(summary.context_window, window)
                }
                other => panic!("expected SessionResumed, got {other:?}"),
            }

            let sessions = Response::Sessions {
                sessions: vec![summary],
            };
            let sessions_json = serde_json::to_value(&sessions).unwrap();
            let sessions_back: Response = serde_json::from_value(sessions_json).unwrap();
            match sessions_back {
                Response::Sessions { sessions } => {
                    assert_eq!(sessions[0].context_window, window)
                }
                other => panic!("expected Sessions, got {other:?}"),
            }
        }
    }

    /// The other direction of the `#[serde(default)]` choice: a `SessionSummary` JSON object
    /// built with no `"context_window"` key at all — the exact shape
    /// `crates/cli/src/session.rs` and `crates/cli/src/repl.rs`'s hand-typed test fixtures use
    /// — still deserializes, defaulting the field to `None` rather than failing to parse.
    #[test]
    fn context_window_defaults_to_none_when_key_is_absent_from_json() {
        let mut json = serde_json::to_value(sample_session_summary()).unwrap();
        json.as_object_mut().unwrap().remove("context_window");
        assert!(
            json.get("context_window").is_none(),
            "key must be absent: {json}"
        );

        let summary: SessionSummary = serde_json::from_value(json).unwrap();
        assert_eq!(summary.context_window, None);
    }

    /// ui-mac-native-plan.md T1: `title: None` and `title: Some("Investigate system
    /// gaps".into())` both survive `serde_json` through a bare `SessionSummary` AND through
    /// every summary-carrying `Response` variant (`SessionCreated`, `SessionResumed`,
    /// `Sessions`) — the identical proof
    /// `context_window_round_trips_through_every_summary_carrying_response` runs immediately
    /// above, for the field this task adds beside it. Also pins the `#[serde(default)]` choice
    /// from the other direction: a JSON object with no `"title"` key at all (the shape the
    /// three pre-existing hand-typed fixtures — `crates/cli/src/session.rs`,
    /// `crates/cli/src/repl.rs`, `crates/tui/src/screens/overlay.rs` — build) still
    /// deserializes to `None`, not an error.
    #[test]
    fn title_round_trips_through_every_summary_carrying_response() {
        for title in [None, Some("Investigate system gaps".to_string())] {
            let summary = SessionSummary {
                title: title.clone(),
                ..sample_session_summary()
            };

            let json = serde_json::to_value(&summary).unwrap();
            assert_eq!(
                json.get("title").cloned(),
                Some(serde_json::to_value(&title).unwrap()),
                "expected title: {title:?} in {json}"
            );
            let round_tripped: SessionSummary = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped.title, title);

            let created = Response::SessionCreated {
                summary: summary.clone(),
            };
            let created_json = serde_json::to_value(&created).unwrap();
            let created_back: Response = serde_json::from_value(created_json).unwrap();
            match created_back {
                Response::SessionCreated { summary } => {
                    assert_eq!(summary.title, title)
                }
                other => panic!("expected SessionCreated, got {other:?}"),
            }

            let resumed = Response::SessionResumed {
                summary: summary.clone(),
                repaired: vec![],
            };
            let resumed_json = serde_json::to_value(&resumed).unwrap();
            let resumed_back: Response = serde_json::from_value(resumed_json).unwrap();
            match resumed_back {
                Response::SessionResumed { summary, .. } => {
                    assert_eq!(summary.title, title)
                }
                other => panic!("expected SessionResumed, got {other:?}"),
            }

            let sessions = Response::Sessions {
                sessions: vec![summary],
            };
            let sessions_json = serde_json::to_value(&sessions).unwrap();
            let sessions_back: Response = serde_json::from_value(sessions_json).unwrap();
            match sessions_back {
                Response::Sessions { sessions } => {
                    assert_eq!(sessions[0].title, title)
                }
                other => panic!("expected Sessions, got {other:?}"),
            }
        }
    }

    /// The other direction of the `#[serde(default)]` choice: a `SessionSummary` JSON object
    /// built with no `"title"` key at all — the exact shape
    /// `context_window_defaults_to_none_when_key_is_absent_from_json` exercises for that field
    /// — still deserializes, defaulting `title` to `None` rather than failing to parse.
    #[test]
    fn title_defaults_to_none_when_key_is_absent_from_json() {
        let mut json = serde_json::to_value(sample_session_summary()).unwrap();
        json.as_object_mut().unwrap().remove("title");
        assert!(json.get("title").is_none(), "key must be absent: {json}");

        let summary: SessionSummary = serde_json::from_value(json).unwrap();
        assert_eq!(summary.title, None);
    }

    /// permission-modes-plan.md Task 4 (docs/design/permission-modes.md §5.2, Ruling P7): the
    /// other direction of the `#[serde(default)]` choice on `SessionSummary.mode` — a JSON
    /// object with no `"mode"` key at all (the exact shape `context_window_defaults_to_none_
    /// when_key_is_absent_from_json` exercises for that field, and the shape the two
    /// hand-typed `crates/cli` fixtures build) still deserializes, defaulting to `None` rather
    /// than failing to parse.
    #[test]
    fn mode_defaults_to_none_when_key_is_absent_from_json() {
        let mut json = serde_json::to_value(sample_session_summary()).unwrap();
        json.as_object_mut().unwrap().remove("mode");
        assert!(json.get("mode").is_none(), "key must be absent: {json}");

        let summary: SessionSummary = serde_json::from_value(json).unwrap();
        assert_eq!(summary.mode, None);
    }

    /// docs/design/permission-modes.md §6.2 (Ruling P9): `Response::ModeSet`'s wire shape,
    /// pinned field-by-field — tag, session, mode's own pinned snake_case spelling, and
    /// `pending` as a plain bool.
    #[test]
    fn mode_set_wire_shape_is_pinned() {
        let response = Response::ModeSet {
            session: SessionId::new("s1"),
            mode: PermissionMode::Plan,
            pending: true,
        };
        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "type": "mode_set",
                "session": "s1",
                "mode": "plan",
                "pending": true,
            })
        );
        let round_tripped: Response = serde_json::from_value(json).unwrap();
        assert_eq!(round_tripped, response);
    }

    /// docs/design/websearch.md's `websearch/key` result, pinned literally in all three honest
    /// states: a key from the daemon's environment, a key from the credentials file, and no
    /// key at all (`source` is an explicit `null`, never an omitted member — the spec writes
    /// `"source":"env"|"file"|null`).
    #[test]
    fn websearch_key_wire_shape_is_pinned() {
        let cases = [
            (
                Some(WebsearchKeySource::Env),
                true,
                serde_json::json!({
                    "type": "websearch_key",
                    "provider": "tavily",
                    "configured": true,
                    "source": "env",
                }),
            ),
            (
                Some(WebsearchKeySource::File),
                true,
                serde_json::json!({
                    "type": "websearch_key",
                    "provider": "tavily",
                    "configured": true,
                    "source": "file",
                }),
            ),
            (
                None,
                false,
                serde_json::json!({
                    "type": "websearch_key",
                    "provider": "tavily",
                    "configured": false,
                    "source": null,
                }),
            ),
        ];
        for (source, configured, expected) in cases {
            let response = Response::WebsearchKey {
                provider: "tavily".to_string(),
                configured,
                source,
            };
            assert_eq!(response.kind(), "websearch_key");
            let json = serde_json::to_value(&response).unwrap();
            assert_eq!(json, expected);
            let round_tripped: Response = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, response);
        }
    }

    /// `websearch/key` "never echoes a key" (docs/design/websearch.md): whatever the state, the
    /// answer's members are exactly the tag plus `provider`, `configured` and `source` — there is
    /// no member a key could ride in, so no later server code can put one there without first
    /// changing this wire shape (and failing this test).
    #[test]
    fn websearch_key_response_has_no_member_a_key_could_ride_in() {
        for (configured, source) in [
            (true, Some(WebsearchKeySource::Env)),
            (true, Some(WebsearchKeySource::File)),
            (false, None),
        ] {
            let value = serde_json::to_value(Response::WebsearchKey {
                provider: "tavily".to_string(),
                configured,
                source,
            })
            .unwrap();
            let mut keys: Vec<&str> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort();
            assert_eq!(keys, vec!["configured", "provider", "source", "type"]);
        }
    }

    /// The two `source` spellings a client matches on, pinned the way `HiddenFilter`'s are.
    #[test]
    fn websearch_key_source_wire_spellings_are_pinned() {
        let variants = [
            (WebsearchKeySource::Env, "env"),
            (WebsearchKeySource::File, "file"),
        ];
        for (variant, expected) in variants {
            let json = serde_json::to_value(variant).unwrap();
            assert_eq!(json, serde_json::Value::String(expected.to_string()));
            let round_tripped: WebsearchKeySource = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, variant);
        }
    }

    /// The MCP-in-Settings spec's `mcp/servers` result, pinned literally: the tag, `path`, and
    /// `servers` carrying every `McpServerView` member explicitly. Three honest states — a
    /// user-scope stdio entry a project entry overrides (`overridden_by` set, `url` and
    /// `problem` `null`), the effective project HTTP entry that cannot run (`overridden_by`,
    /// `command` `null`, `problem` a sentence), and a daemon with no servers at all (`servers`
    /// an empty array) — each `null` an explicit member, never an omitted one.
    #[test]
    fn mcp_servers_wire_shape_is_pinned() {
        let cases = [
            (
                Response::McpServers {
                    path: "/home/u/.hephaestus/mcp.json".to_string(),
                    servers: vec![
                        sample_mcp_server_view(),
                        McpServerView {
                            scope: McpScope::Project,
                            overridden_by: None,
                            command: None,
                            args: vec![],
                            url: Some("https://mcp.example.com/rpc".to_string()),
                            env_keys: vec![],
                            header_keys: vec!["Authorization".to_string()],
                            problem: Some(
                                "environment variable \"MCP_TOKEN\" is not set".to_string(),
                            ),
                            ..sample_mcp_server_view()
                        },
                    ],
                },
                serde_json::json!({
                    "type": "mcp_servers",
                    "path": "/home/u/.hephaestus/mcp.json",
                    "servers": [
                        {
                            "name": "github",
                            "scope": "user",
                            "overridden_by": "project",
                            "command": "npx",
                            "args": ["-y", "server-github"],
                            "url": null,
                            "env_keys": ["GITHUB_TOKEN"],
                            "header_keys": [],
                            "problem": null,
                        },
                        {
                            "name": "github",
                            "scope": "project",
                            "overridden_by": null,
                            "command": null,
                            "args": [],
                            "url": "https://mcp.example.com/rpc",
                            "env_keys": [],
                            "header_keys": ["Authorization"],
                            "problem": "environment variable \"MCP_TOKEN\" is not set",
                        },
                    ],
                }),
            ),
            (
                Response::McpServers {
                    path: "/home/u/.hephaestus/mcp.json".to_string(),
                    servers: vec![],
                },
                serde_json::json!({
                    "type": "mcp_servers",
                    "path": "/home/u/.hephaestus/mcp.json",
                    "servers": [],
                }),
            ),
        ];
        for (response, expected) in cases {
            assert_eq!(response.kind(), "mcp_servers");
            let json = serde_json::to_value(&response).unwrap();
            assert_eq!(json, expected);
            let round_tripped: Response = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, response);
        }
    }

    /// `mcp/servers` "never echoes a secret value" (the MCP-in-Settings spec): whatever the
    /// state, the answer's members are exactly the tag plus `path` and `servers`, and a server's
    /// are exactly the nine named ones — `env_keys` and `header_keys` are arrays of NAMES, and
    /// nothing in the shape is a map a value could ride in. No later server code can put one
    /// there without first changing this wire shape (and failing this test).
    #[test]
    fn mcp_servers_response_has_no_member_a_secret_could_ride_in() {
        let value = serde_json::to_value(Response::McpServers {
            path: "/home/u/.hephaestus/mcp.json".to_string(),
            servers: vec![McpServerView {
                header_keys: vec!["Authorization".to_string(), "X-Api-Key".to_string()],
                ..sample_mcp_server_view()
            }],
        })
        .unwrap();
        let sorted_keys = |value: &serde_json::Value| -> Vec<String> {
            let mut keys: Vec<String> = value.as_object().unwrap().keys().cloned().collect();
            keys.sort();
            keys
        };
        assert_eq!(sorted_keys(&value), vec!["path", "servers", "type"]);

        let server = &value["servers"][0];
        assert_eq!(
            sorted_keys(server),
            vec![
                "args",
                "command",
                "env_keys",
                "header_keys",
                "name",
                "overridden_by",
                "problem",
                "scope",
                "url"
            ]
        );
        for names in [&server["env_keys"], &server["header_keys"]] {
            let names = names.as_array().expect("names are an array, not a map");
            assert!(names.iter().all(serde_json::Value::is_string));
        }
        assert_eq!(
            server["header_keys"],
            serde_json::json!(["Authorization", "X-Api-Key"])
        );
    }

    /// The three `scope` spellings a client matches on, pinned the way `WebsearchKeySource`'s and
    /// `HiddenFilter`'s are — and a spelling the protocol does not define is a decode error, not
    /// a defaulted scope.
    #[test]
    fn mcp_scope_wire_spellings_are_pinned() {
        let variants = [
            (McpScope::User, "user"),
            (McpScope::Project, "project"),
            (McpScope::Flag, "flag"),
        ];
        for (variant, expected) in variants {
            let json = serde_json::to_value(variant).unwrap();
            assert_eq!(json, serde_json::Value::String(expected.to_string()));
            let round_tripped: McpScope = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, variant);
        }
        for bad in ["User", "global", "local", ""] {
            assert!(
                serde_json::from_value::<McpScope>(serde_json::Value::String(bad.to_string()))
                    .is_err(),
                "{bad:?} must not decode as a scope"
            );
        }
    }

    /// Declaration order is precedence order, lowest first (docs/design/mcp.md §4.2: user, then
    /// project, then flag), and `McpScope`'s `Ord` is that order — so "sorted by name then scope
    /// (user, project, flag)", the order `mcp/servers` lists servers in, is exactly a sort on the
    /// `(name, scope)` pair, and "a HIGHER scope overrides" is exactly `>`.
    #[test]
    fn mcp_scope_orders_by_precedence_lowest_first() {
        assert!(McpScope::User < McpScope::Project);
        assert!(McpScope::Project < McpScope::Flag);

        let mut entries = vec![
            ("b", McpScope::Flag),
            ("a", McpScope::Project),
            ("b", McpScope::User),
            ("a", McpScope::User),
        ];
        entries.sort();
        assert_eq!(
            entries,
            vec![
                ("a", McpScope::User),
                ("a", McpScope::Project),
                ("b", McpScope::User),
                ("b", McpScope::Flag),
            ]
        );
    }

    /// Test 7 (brief): `SessionSummary` serializes `last_turn`/`last_step` (both the `None`
    /// and populated cases), and `SessionCreated`/`SessionResumed` now carry `"summary"` —
    /// the wire-shape change that eliminates the client's second round trip.
    #[test]
    fn summary_wire_pins() {
        let empty = SessionSummary {
            last_turn: None,
            last_step: None,
            ..sample_session_summary()
        };
        let json = serde_json::to_value(&empty).unwrap();
        assert_eq!(
            json.get("last_turn"),
            Some(&serde_json::Value::Null),
            "expected null last_turn in {json}"
        );
        assert_eq!(
            json.get("last_step"),
            Some(&serde_json::Value::Null),
            "expected null last_step in {json}"
        );

        let populated = SessionSummary {
            last_turn: Some(TurnId(3)),
            last_step: Some(StepId::new(3, 1)),
            ..sample_session_summary()
        };
        let json = serde_json::to_value(&populated).unwrap();
        assert_eq!(
            json.get("last_turn").and_then(|v| v.as_u64()),
            Some(3),
            "expected last_turn: 3 in {json}"
        );
        assert_eq!(
            json.get("last_step").cloned(),
            Some(serde_json::to_value(StepId::new(3, 1)).unwrap()),
            "expected last_step: StepId(3, 1) in {json}"
        );

        let created = Response::SessionCreated {
            summary: sample_session_summary(),
        };
        let created_json = serde_json::to_value(&created).unwrap();
        assert!(
            created_json.get("summary").is_some(),
            "SessionCreated must carry `summary`: {created_json}"
        );

        let resumed = Response::SessionResumed {
            summary: sample_session_summary(),
            repaired: vec![],
        };
        let resumed_json = serde_json::to_value(&resumed).unwrap();
        assert!(
            resumed_json.get("summary").is_some(),
            "SessionResumed must carry `summary`: {resumed_json}"
        );
    }

    /// compaction-plan.md Task 9: every `CompactionOutcome` variant serializes under its
    /// snake_case `"outcome"` tag — a round trip alone would not catch a rename of the tag
    /// itself (same rationale as `response_tag_values_are_pinned`, above, one type down).
    #[test]
    fn compaction_outcome_tags_are_pinned() {
        let cases = [
            (
                CompactionOutcome::Compacted {
                    strategy: CompactionStrategy::Summarize,
                    range: SurfaceRange::new(StepId::new(0, 0), StepId::new(0, 4)).unwrap(),
                    shadows: vec![Seq(7)],
                    tokens_before: Some(1000),
                    tokens_after: Some(200),
                },
                "compacted",
            ),
            (CompactionOutcome::NothingToDo, "nothing_to_do"),
            (
                CompactionOutcome::Rejected {
                    reason: "no net reclamation".to_string(),
                },
                "rejected",
            ),
            (
                CompactionOutcome::Unavailable {
                    reason: CompactionUnavailable::NoContextWindow,
                },
                "unavailable",
            ),
            (
                CompactionOutcome::RangeIllegal {
                    detail: "range crosses an unanswered call".to_string(),
                },
                "range_illegal",
            ),
        ];
        for (outcome, expected_tag) in cases {
            let value = serde_json::to_value(&outcome).unwrap();
            assert_eq!(
                value.get("outcome").and_then(|v| v.as_str()),
                Some(expected_tag),
                "expected outcome: {expected_tag:?} in {value}"
            );
            let round_tripped: CompactionOutcome = serde_json::from_value(value).unwrap();
            assert_eq!(round_tripped, outcome);
        }
    }

    /// The four `CompactionUnavailable` reasons each serialize under their own snake_case
    /// string (the shape `HiddenFilter`'s own pin test uses).
    #[test]
    fn compaction_unavailable_wire_spellings_are_pinned() {
        let variants = [
            (CompactionUnavailable::NoContextWindow, "no_context_window"),
            (CompactionUnavailable::NoUsageObserved, "no_usage_observed"),
            (CompactionUnavailable::BudgetExhausted, "budget_exhausted"),
            (CompactionUnavailable::NoProvider, "no_provider"),
        ];
        for (variant, expected) in variants {
            let json = serde_json::to_value(variant).unwrap();
            assert_eq!(json, serde_json::Value::String(expected.to_string()));
            let round_tripped: CompactionUnavailable = serde_json::from_value(json).unwrap();
            assert_eq!(round_tripped, variant);
        }
    }

    /// Test 3 (web-client-plan.md Task 3): `Response::decl()` must be narrowable by its `"type"`
    /// tag.
    #[test]
    fn response_decl_is_narrowable_by_type() {
        let decl = Response::decl(&ts_rs::Config::default());
        assert!(
            decl.contains("type"),
            "Response::decl() must be narrowable by its \"type\" tag, got: {decl}"
        );
    }

    /// T9 test 1 (spec §4.2's wire shape, both directions): `models/list` sends `params: {}`
    /// (not absent — an empty struct, not a unit variant), and `Response::Models` carries
    /// exactly the six `ModelProfileView` fields per entry (the T4a brief added `efforts` and
    /// `default_effort` to spec §4.2's original four).
    #[test]
    fn models_list_serde_shape() {
        let request_json = serde_json::to_value(Request::ListModels {}).unwrap();
        assert_eq!(
            request_json,
            serde_json::json!({"method": "models/list", "params": {}})
        );
        let round_tripped: Request = serde_json::from_value(request_json).unwrap();
        assert_eq!(round_tripped, Request::ListModels {});

        let response = Response::Models {
            models: vec![ModelProfileView {
                name: "sonnet".to_string(),
                model_tag: "claude-sonnet-4-5".to_string(),
                dialect: "anthropic".to_string(),
                base_url: "https://api.anthropic.com".to_string(),
                efforts: vec!["none".to_string(), "low".to_string()],
                default_effort: Some("low".to_string()),
            }],
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "type": "models",
                "models": [{
                    "name": "sonnet",
                    "model_tag": "claude-sonnet-4-5",
                    "dialect": "anthropic",
                    "base_url": "https://api.anthropic.com",
                    "efforts": ["none", "low"],
                    "default_effort": "low",
                }]
            })
        );
    }

    /// The T4a brief's request half: `turn/submit` carries `effort` as a plain string (or
    /// `null`), and a frame that omits it — `#[serde(default)]`, like `skills` — decodes as
    /// `None`, the turn that does not choose.
    #[test]
    fn submit_turn_effort_serde_shape() {
        let chosen = Request::SubmitTurn {
            session: SessionId::new("s1"),
            content: vec![],
            skills: vec![],
            effort: Some("low".to_string()),
            checks: None,
        };
        let json = serde_json::to_value(&chosen).unwrap();
        assert_eq!(json["params"]["effort"], "low");
        assert_eq!(serde_json::from_value::<Request>(json).unwrap(), chosen);

        let omitted: Request = serde_json::from_value(serde_json::json!({
            "method": "turn/submit",
            "params": {"session": "s1", "content": []},
        }))
        .unwrap();
        assert!(
            matches!(omitted, Request::SubmitTurn { effort: None, .. }),
            "an omitted effort is None: {omitted:?}"
        );
        let null_effort = serde_json::to_value(Request::SubmitTurn {
            session: SessionId::new("s1"),
            content: vec![],
            skills: vec![],
            effort: None,
            checks: None,
        })
        .unwrap();
        assert!(null_effort["params"]["effort"].is_null());
    }

    /// skills.md §7.1: `skill/list` sends `params: {"session": "s1"}`, and `Response::Skills`
    /// carries exactly the five fields §7.2's shape names — round-tripped both ways, and with
    /// `catalog_digest_at_session_start` proven in both its honest states (skills.md §4.5's
    /// field): `None` before the session's first turn, `Some` once one landed.
    #[test]
    fn skill_list_serde_shape() {
        let request_json = serde_json::to_value(Request::ListSkills {
            session: SessionId::new("s1"),
        })
        .unwrap();
        assert_eq!(
            request_json,
            serde_json::json!({"method": "skill/list", "params": {"session": "s1"}})
        );
        let round_tripped: Request = serde_json::from_value(request_json).unwrap();
        assert_eq!(
            round_tripped,
            Request::ListSkills {
                session: SessionId::new("s1")
            }
        );

        for catalog_digest_at_session_start in [None, Some("aaaa".to_string())] {
            let response = Response::Skills {
                listed: vec![SkillView {
                    name: "code-review".to_string(),
                    description: "Review a diff.".to_string(),
                    root: 0,
                    path: "/repo/.hephaestus/skills/code-review".to_string(),
                    unparsed_keys: vec![],
                    disallowed_tools_present: false,
                }],
                skipped: vec![],
                roots: vec![],
                catalog_digest_at_session_start: catalog_digest_at_session_start.clone(),
                catalog_digest_now: "bbbb".to_string(),
            };
            let value = serde_json::to_value(&response).unwrap();
            let mut keys: Vec<&str> = value
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    "catalog_digest_at_session_start",
                    "catalog_digest_now",
                    "listed",
                    "roots",
                    "skipped",
                    "type",
                ]
            );
            let round_tripped: Response = serde_json::from_value(value).unwrap();
            assert_eq!(round_tripped, response);
        }
    }
}
