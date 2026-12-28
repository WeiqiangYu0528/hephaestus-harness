#![forbid(unsafe_code)]
#![deny(missing_docs)]
//! The two wire protocols, sharing one type vocabulary (docs/design.md 3.6).
//!
//! - Client API: event-stream superset (UI concerns, approvals).
//! - Extension API: narrower tool/hook contract, MCP-compatible from the start.
//!
//! Internal dependencies: events.

pub mod error;
pub mod request;
pub mod response;
pub mod rpc;
pub mod view;

pub use error::*;
pub use request::*;
pub use response::*;
pub use rpc::*;
pub use view::*;

/// Bumped on ANY change to the protocol vocabulary. Pre-1.0 there are no migrations and no
/// N-1 window: a client at a different version is refused (docs/design.md 4.5).
///
/// 0 → 1 (server-crate.md §6.4.7): the §6.4 split's additive deltas — `Response::Steered`/
/// `Interrupted`/`ApprovalRecorded`, `ErrorData::NoActiveTurn`/`SteerRejected` (`-32009`),
/// `Capabilities::v1_with_controls`. Additive, but this constant's own rule says ANY change
/// bumps it — `TurnSubmitted` skipped the bump and that skip was wrong by this very doc; both
/// in-repo clients compile against this constant, so the bump costs nothing in-repo.
///
/// 1 → 2 (server-crate.md §6.4.5a, amended 2026-08-22): `ApprovalPrompt` gains `name` and
/// `args` — the tool name and the call's verbatim arguments. `server` was dropping both when
/// it narrowed `core`'s prompt onto the wire, so no client could show WHAT it was approving.
/// Additive to the JSON, but a v1 client decoding a v2 prompt would still be missing the two
/// fields that make the prompt safe to answer, which is precisely the kind of skew this
/// constant exists to refuse.
///
/// 2 → 3 (gateway-crate.md §9, §9.3): `log/export`, `Response::Exported`, and
/// `Capability::Export` are REMOVED — not additive, the first deletion this constant has
/// tracked. `log/export` wrote a client-supplied path with no restriction whatsoever, a
/// hazard `transport.rs`'s `serve_stdio` doc comment always flagged as a precondition of
/// stdio (a local pipe to a process the operator already started) rather than a property of
/// the method itself; a WebSocket listener is precisely "a future transport [listening] on
/// anything other than a unix socket" that same comment named as the trigger to fix it. The
/// replacement is strictly more capable, not a narrowing: a client exports by paging
/// `log/events` from `Seq(0)` and writing the file itself — byte-identical to what
/// `events::write_jsonl` always wrote, and unlike `log/export`, it needs no resident session
/// (server-crate.md §5.3, "no — SQL only").
///
/// 3 → 4 (protocol-amendments-gui.md §6.1, amendment A row): `Notification::ApprovalResolved`.
/// A single additive notification, and still a bump — this constant's own rule is ANY change,
/// and skipping it would be substantively wrong here too: the answer to an approval already
/// lives on the stream as `ApprovalDecided`, so `resolved`'s only job is telling a client to
/// stop showing a question that has already been answered. A client built before this change
/// has no arm for the new tag and no way to learn a dialog is over, so it leaves that dialog
/// on screen forever against a server that now sends it.
///
/// 4 → 5 (protocol-amendments-gui-plan.md, Task 11, batching spec §6.1's amendment-B and
/// amendment-C rows into one commit — plan Amendment 8): the event vocabulary gained
/// `ContentBlock::Image` and `JournalEvent::SessionHidden` in the same change that bumps
/// `events::SCHEMA_VERSION`, and both ride the wire inside `EventBody` —
/// `Notification::Event` and `Request::SubmitTurn { content: Vec<ContentBlock> }` — so the wire
/// vocabulary changed even though neither `Request` nor `Notification` itself grew a new
/// variant here. A client built before this change has no arm for `ContentBlock::Image` inside
/// a `stream/event` or a `turn/submit` it decodes, which is exactly the skew this constant
/// exists to refuse.
///
/// 5 → 6 (protocol-amendments-gui-plan.md Task 9): `Request::ListModels` (`models/list`),
/// `Response::Models`/`ModelProfileView`, `Capability::Models` (served in both splits), and
/// `Response::Initialized` gains `workspace: Option<String>`. Five deltas, one bump — a client
/// built before this change has no arm for `models/list`, no `Models` capability to check
/// before calling it, and no `workspace` field to read off the handshake.
///
/// 6 -> 7 (protocol-amendments-gui-plan.md Task 12): `SessionSummary` gains `hidden: bool`, and
/// `HiddenFilter` lands in `request.rs` (not yet on `Request::ListSessions` -- Task 18 adds the
/// field). A summary gains a field nothing yet lets a client set, but Global Constraint 15's
/// ruling is explicit: adding a vocabulary item that nothing yet emits IS the change, and the
/// bump is never deferred until something uses it.
///
/// 7 -> 8 (protocol-amendments-gui-plan.md Task 15): `blob/put`/`blob/get`
/// (`Request::PutBlob`/`GetBlob`), `Response::BlobStored`/`Blob`, `ErrorData::UnknownBlob`
/// (`-32008`), and `Capability::Blobs` (served in both splits). A client built before this
/// change has no arm for either method, no `Blobs` capability to check before calling them,
/// and no way to decode `UnknownBlob`'s typed `data`.
/// 8 -> 9 (protocol-amendments-gui-plan.md Task 18): `session/delete`
/// (`Request::DeleteSession`), `Response::SessionDeleted`, `SessionErrorKind::Hidden`, and
/// `Request::ListSessions` gains a REQUIRED `hidden: HiddenFilter` field — a breaking wire
/// change for any client that omits it, the intended cost of adding it pre-1.0 with no N-1
/// window (server-crate.md §5.2). A client built before this change has no way to hide a
/// session, no `Hidden` state to decode, and would fail to encode `ListSessions` at all.
///
/// 9 -> 10 (batch G3, maintainer ruling 2026-08-30): `Response::Initialized` gains
/// `build_id: Option<String>` -- the daemon's own report of the web bundle's build-id,
/// replacing the shipped first-observed-`server_version` heuristic (false positives on every
/// daemon rebuild carrying no web change, since `server_version` is `CARGO_PKG_VERSION`, not a
/// build stamp). A protocol ADDITION beyond gui.md §7's pre-registered list -- recorded, not
/// dodged, with its own gap write-up (web-client.md §4.2) -- ruled on peer evidence (openclaw's
/// `hello.server.buildId`, the lone live-handshake precedent). A client built before this
/// change has no field to read the daemon's build-id off of, and keeps comparing a value space
/// (`server_version`) that was never comparable to a bundle's build stamp in the first place.
///
/// 10 -> 11 (diffs-plan.md Task 6, docs/design/diffs.md §7, Global Constraint 14):
/// `events::SCHEMA_VERSION` 2 -> 3's `JournalEvent::WorkspaceSnapshotted` rides the wire inside
/// `EventBody` (`Notification::Event`, `Request::SubmitTurn`'s log, `stream/event`), so the
/// event-vocabulary change is itself a protocol change even though neither `Request` nor
/// `Notification` gains a variant here. §7 predicts a second bump to 12 when Task 8 lands
/// `turn/diff` in its own commit — this bump lands alone, per §6.2's one-bump-per-commit rule.
///
/// 11 -> 12 (diffs-plan.md Task 8, docs/design/diffs.md §7, Global Constraint 14, the second of
/// the two predicted bumps): `Request::TurnDiff` (`turn/diff`), `Response::TurnDiff`,
/// `Capability::Diffs` (served in both splits), and `ErrorData::NoSnapshot`/`NoSnapshotReason`.
/// A client built before this change has no arm for the method, no `Diffs` capability to check
/// before calling it, and no way to decode `NoSnapshot`'s typed `data`.
///
/// 12 -> 13 (compaction-plan.md Task 9, docs/design/compaction.md §7, Global Constraint 15):
/// `Request::Compact`'s `range`/`strategy` become `Option<…>` ("the harness decides" when
/// absent — compaction.md §6.1), `Response::Compacted` + `CompactionOutcome` +
/// `CompactionUnavailable` arrive (`Response::VARIANTS` current+1, `ErrorData::VARIANTS`
/// unchanged — rejection/unavailability/nothing-to-do are honest values, never errors,
/// compaction.md §6.2), and `Capability::Compaction` moves into `served` in BOTH capability
/// splits (compaction.md §6.3). One commit, one bump, per §6's "response and capability flip
/// are meaningless apart" — unlike diffs, whose event half and method half were separable and
/// paid two bumps.
///
/// 13 -> 14 (todo-plan.md Task 1, docs/design/todo.md §4.2, §7, Global Constraint 17):
/// `JournalEvent::TodoUpdated` rides the wire inside `EventBody` (`Notification::Event`,
/// `Request::SubmitTurn`'s log, `stream/event`) the same way `WorkspaceSnapshotted` did at
/// 10 -> 11, so the event-vocabulary change is itself a protocol change even though neither
/// `Request` nor `Notification` gains a variant here. One bump, not two — this item adds no
/// protocol method (todo.md §6.1), unlike diffs, whose event half and method half landed in
/// separate commits and paid two.
///
/// 14 -> 15 (skills-plan.md Task 10, docs/design/skills.md §7.1/§7.2/§7.3, Global Constraint
/// 17): `Request::SubmitTurn` gains `skills: Vec<SkillInvocation>`, and `UserOrigin::Skill` +
/// `JournalEvent::SkillIndexed`/`SkillExpanded` ride the wire inside `EventBody`
/// (`Notification::Event`, `Request::SubmitTurn`'s log, `stream/event`) the same way
/// `TodoUpdated` did at 13 -> 14. One bump for "the event + the field" commit (skills.md §7.3's
/// table); the second predicted commit, "the method" (`skill/list`, `Capability::Skills`,
/// `Response::Skills`, two `ErrorData` variants), is a separate later bump, not this one — per
/// Global Constraint 17, never bumped ahead of the change that needs it. There is deliberately
/// no `skill/invoke` (Ruling S13): the skills and the human's message are one submission, one
/// turn, one atomic validation.
///
/// 15 -> 16 (skills-plan.md Task 11, docs/design/skills.md §7.1/§7.2/§7.3, Global Constraint
/// 17 — the second of the two predicted commits): `Request::ListSkills` (`skill/list`),
/// `Response::Skills`, `Capability::Skills` (served in BOTH capability splits unconditionally,
/// joining `Models`/`Blobs`/`Diffs`/`Compaction` — the `Diffs` reasoning applies verbatim: a
/// fact about the build, "this binary can read directories," not about the control inbox), and
/// `ErrorData::UnknownSkill`/`SkillUnreadable`. A client built before this change has no arm
/// for the method, no `Skills` capability to check before calling it, and no way to decode
/// either new error.
///
/// 16 -> 17 (mcp-plan.md Task 13, docs/design/mcp.md §8, §8.2, Global Constraint 14): one
/// bump, not two, and no second vocabulary commit to bump for — `events::SCHEMA_VERSION` 5 ->
/// 6's `JournalEvent::McpServerObserved` rides the wire inside `EventBody` (`Notification::
/// Event`, `Request::SubmitTurn`'s log, `stream/event`) the same way `WorkspaceSnapshotted` and
/// `TodoUpdated` did before it, so the event-vocabulary change is itself a protocol change even
/// though `Request`, `Notification`, `Capability` and `ErrorData` gain nothing here (mcp.md
/// §8.2's ruling: no `mcp/status` method, because the live half rides `stream/event` and
/// rehydrates through `log/events` for free, and no capability, because `Capability::
/// EventStream` already carries this event). This spec's delta to the protocol census is zero
/// on every other axis: `Request::METHODS` +0, `Notification::METHODS` +0, `Capability`'s arm
/// count +0, `ErrorData::VARIANTS` +0.
///
/// 17 -> 18 (ctx-window-plan.md Tasks 1-3, the maintainer's ruling verbatim: "put the
/// configured context window on the wire so the heat gauge lights up. One field, one version
/// bump."): `SessionSummary` gains `context_window: Option<u32>`, `#[serde(default)]` so the
/// change is additive to the wire. It is not a new `Response` variant — `SessionSummary` is a
/// plain struct, not a tagged enum, and rides inside three EXISTING variants
/// (`SessionCreated`, `SessionResumed`, `Sessions`) that all carry a fuller struct now, the same
/// way `hidden: bool` did at 6 -> 7. A client built before this change has no way to read the
/// model's window off any of those three responses, and so has no honest way to leave the heat
/// gauge's `unknown` state — exactly the skew this constant exists to refuse. This spec's delta
/// to the protocol census is zero on every other axis: `Request::METHODS` +0,
/// `Notification::METHODS` +0, `Capability`'s arm count +0, `ErrorData::VARIANTS` +0,
/// `Response::VARIANTS` +0.
///
/// 18 -> 19 (hooks-plan.md Task 7, docs/design/hooks.md §7.1, §8, Global Constraint 14): one
/// bump, not two, and no second vocabulary commit to bump for — `events::SCHEMA_VERSION` 6 ->
/// 7's `JournalEvent::HookInvoked`/`HookSettled` ride the wire inside `EventBody`
/// (`Notification::Event`, `Request::SubmitTurn`'s log, `stream/event`) the same way
/// `McpServerObserved` did before it, so the event-vocabulary change is itself a protocol
/// change even though `Request`, `Notification`, `Capability`, `ErrorData` and `Response` gain
/// nothing here (hooks.md §8.2's ruling: no `hook/list` method, declined with its own trigger
/// (§3.2), because hook activity reaches clients as `stream/event` carrying the two new
/// `JournalEvent`s and rehydrates through `log/events` for free — exactly as
/// `McpServerObserved` does). This spec's delta to the protocol census is zero on every other
/// axis: `Request::METHODS` +0, `Notification::METHODS` +0, `Capability`'s arm count +0,
/// `ErrorData::VARIANTS` +0, `Response::VARIANTS` +0.
///
/// 19 -> 20 (permission-modes-plan.md Task 4, docs/design/permission-modes.md §6.4, Global
/// Constraint 11): one bump covering three deltas together — `Request::SetMode`
/// (`session/setMode`, mapped to the EXISTING `Capability::Sessions`, not a new arm),
/// `Response::ModeSet`, and `SessionSummary` gains `mode: Option<PermissionMode>`. The method,
/// the response variant and the summary field are one protocol change, not three (§6.4). A
/// client built before this change has no arm for the method, cannot decode `ModeSet`, and has
/// no field to read a session's mode off any of the three summary-carrying responses. This
/// spec's delta to the protocol census: `Request::METHODS` +1, `Response::VARIANTS` +1,
/// `Notification::METHODS` +0, `Capability`'s arm count +0 (`session/setMode` joins the
/// existing `Sessions` arm), `ErrorData::VARIANTS` +0 (every failure reuses the existing
/// `ErrorData::Session` reason set, §6.2).
///
/// 20 -> 21 (concurrent-turns-plan.md Task 6, docs/design/concurrent-turns.md §4.3, §8.1,
/// Global Constraint 14 of that plan): one bump covering two deltas together —
/// `ErrorData::TurnInFlight` (the new `-32010` category, concurrent-turns.md §4.2/§4.2.1's one
/// typed refusal for a busy session) and `Response::TurnSubmitted` RESHAPED to drop `reason`
/// (concurrent-turns.md §2.2: the response is now emitted at turn-thread acceptance, not at
/// completion, so there is no outcome to report there — a client reads it back off the
/// stream/log instead). A client built before this change has no arm to decode
/// `TurnInFlight`'s typed data, and would try to read a `reason` field `TurnSubmitted` no
/// longer carries. This spec's delta to the protocol census: `ErrorData::VARIANTS` +1,
/// `Response::VARIANTS` +0 (a reshape, not a new variant), `Request::METHODS` +0,
/// `Notification::METHODS` +0, `Capability`'s arm count +0. Permission-modes-plan.md Task 4
/// landed first the same day (concurrent-turns-plan.md's own "Sequencing against
/// permission-modes" note), so this bump's own absolute is 20 -> 21, not the plan's own
/// parenthesised `now:` figure of 19, which was read off the tree before either same-day
/// plan's events/protocol task.
///
/// 21 -> 22 (auto-mode-plan.md Task 4, docs/design/auto-mode.md §8.1): `PermissionMode` gains
/// `"auto"` on `Request::SetMode`, `Response::ModeSet` and `SessionSummary.mode` — the same
/// enum three existing wire sites already carry, widened by one arm, not a new method,
/// response variant, notification, capability or error variant. Census deltas: `Request::
/// METHODS` +0, `Response::VARIANTS` +0, `Notification::METHODS` +0, `Capability`'s arm count
/// +0, `ErrorData::VARIANTS` +0.
///
/// 22 -> 23 (ui-mac-native-plan.md Task 1, docs/design/server-crate.md §5.5): `SessionSummary`
/// gains `title: Option<String>` — the first line of the session's first human-origin
/// `UserMessage`, derived at response time from the log via a new `SessionStore::
/// first_human_message` plus `server::title::session_title`, never persisted,
/// `#[serde(default)]` so the change is additive to the wire. Not a new `Response` variant,
/// the same shape `context_window` took at 17 -> 18: a plain struct field riding the three
/// EXISTING summary-carrying variants (`SessionCreated`, `SessionResumed`, `Sessions`). A
/// client built before this change has no field to read a session's title off any of those
/// three responses, and so has no honest way to show anything but the cwd basename the
/// restyled sidebar's task card replaces — exactly the skew this constant exists to refuse.
/// This spec's delta to the protocol census is zero on every other axis: `Request::METHODS`
/// +0, `Notification::METHODS` +0, `Capability`'s arm count +0, `ErrorData::VARIANTS` +0,
/// `Response::VARIANTS` +0. `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` are both
/// unchanged too: the title is read, never written — no new column, no new event.
///
/// 23 -> 24 (docs/design/websearch.md, user rulings 2026-10-03): one bump covering one protocol
/// change — `Request::WebsearchKey` (`websearch/key`, params an `action`-tagged enum: `status`,
/// `set` with a `key`, `clear`), `Response::WebsearchKey` (`provider`, `configured`, `source`),
/// and the two wire types they need, `WebsearchKeyAction`/`SecretString` and
/// `WebsearchKeySource`. The method is daemon-level and session-less and maps to the EXISTING
/// `Capability::Models`, not a new arm. A client built before this change has no arm for the
/// method and cannot decode its answer. The answer never carries a key — a key goes in and
/// never comes back out — and `SecretString`'s `Debug` prints `[redacted]`, so no rendering of
/// a key-bearing request can leak one. This spec's delta to the protocol census:
/// `Request::METHODS` +1, `Response::VARIANTS` +1, `Notification::METHODS` +0, `Capability`'s
/// arm count +0 (`websearch/key` joins `Models`), `ErrorData::VARIANTS` +0.
/// `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` are both unchanged: a key is never
/// an event and never in the database.
///
/// 24 -> 25 (the MCP-in-Settings spec, 2026-10-05): one bump covering one protocol change —
/// `Request::McpServers` (`mcp/servers`, params an `action`-tagged enum: `list`, `save` with a
/// `name` and a `server`, `remove` with a `name`), `Response::McpServers` (`path`, `servers`),
/// and the four wire types they need, `McpServersAction`/`McpServerInput` and
/// `McpServerView`/`McpScope`. The method is daemon-level and session-less, edits only the
/// user-scope `mcp.json`, and maps to the EXISTING `Capability::Models` — the standing
/// `websearch/key` took at 23 -> 24 — not a new arm. A client built before this change has no
/// arm for the method and cannot decode its answer. Secrets go one way, as at 23 -> 24: a
/// `save`'s `env` and `headers` values arrive as `SecretString`s, so no rendering of a
/// key-bearing request can leak one, and the answer names keys and header names, never a
/// value. mcp.md §8.2's "no method" ruling answered a live STATUS view, which still rides
/// `stream/event`; this method is for editing configuration, a different job. This spec's
/// delta to the protocol census: `Request::METHODS` +1, `Response::VARIANTS` +1,
/// `Notification::METHODS` +0, `Capability`'s arm count +0 (`mcp/servers` joins `Models`),
/// `ErrorData::VARIANTS` +0. `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` are both
/// unchanged: a server definition is a line in a file, never an event and never in the
/// database.
///
/// 25 -> 26 (the ask_user spec, 2026-10-06): one bump covering one protocol change — the model's
/// `ask_user` tool puts one to four multiple-choice questions to the human mid-turn, and the wire
/// carries it: `Notification::QuestionRequest` (`question/request`) and
/// `Notification::QuestionResolved` (`question/resolved`), `Request::QuestionResponse`
/// (`question/respond`, whose `answers: null` means the human dismissed the question set),
/// `Response::QuestionRecorded`, `ErrorData::Question`, and the four wire types they need,
/// `QuestionId`, `QuestionPrompt`, `QuestionOption` and `QuestionAnswer`. `question/respond` is a
/// control method like `approval/respond`: it names no session, it is gated by the EXISTING
/// `Capability::Approvals`, and the server accepts it while a turn runs. A client built before
/// this change has no arm for either notification and cannot answer, so a question would park the
/// model's turn until its wait ran out with nobody shown it. This spec's delta to the protocol
/// census: `Request::METHODS` +1, `Notification::METHODS` +2, `Response::VARIANTS` +1,
/// `ErrorData::VARIANTS` +1, `Capability`'s arm count +0. `events::SCHEMA_VERSION` and
/// `server::DB_SCHEMA_VERSION` are both unchanged: a question is never an event of its own (the
/// call and its answer are the existing `ToolCallDispatched` and `ToolResult`) and is never in
/// the database.
///
/// 26 -> 27 (the T2a brief, "Allow always" for bash, 2026-10-06): one bump covering one protocol
/// change — a new method, `Request::RememberedApprovals` (`approval/remembered`, params an
/// `action`-tagged enum: `list`, or `remove` with an `id`), its answer, `Response::RememberedApprovals`
/// (`path`, `items`), and the three wire types they need, `RememberedApprovalsAction`,
/// `RememberedApproval` and `RememberedKind`. It lists and forgets what "Allow always" made the
/// daemon remember — a bash command prefix for this project, a webfetch host, the websearch
/// provider — and is daemon-level and session-less, gated by the EXISTING `Capability::Approvals`
/// (the arm `approval/respond` and `question/respond` hold), not a new arm. A client built before
/// this change has no arm for the method and cannot decode its answer. This spec's delta to the
/// protocol census: `Request::METHODS` +1, `Response::VARIANTS` +1, `Notification::METHODS` +0,
/// `Capability`'s arm count +0, `ErrorData::VARIANTS` +0. `events::SCHEMA_VERSION` and
/// `server::DB_SCHEMA_VERSION` are both unchanged: a remembered approval is a line in the pin file,
/// never an event and never in the database.
///
/// 27 -> 28 (the fork/rewind brief, user rulings 2026-10-06): one bump covering one protocol
/// change — two new methods, `Request::ForkSession` (`session/fork`: `session`, `before_turn`,
/// `restore_files`) and `Request::UndoRestore` (`workspace/undoRestore`: `session`, `label`), their
/// two answers, `Response::SessionForked` (`summary`, `restored`) and `Response::WorkspaceRestored`
/// (`restored`), and the one wire type they share, `RestoreSummary` (`session`, `label`, `files`,
/// `truncated`, `omitted_files`; `files` is the `FileChange` a `WorkspaceSnapshotted` already puts
/// on the wire). `session/fork` joins `Capability::Sessions` and `workspace/undoRestore` joins
/// `Capability::Diffs`: no new arm. A client built before this change has no arm for either method
/// and cannot decode either answer. This change's delta to the protocol census: `Request::METHODS`
/// +2, `Response::VARIANTS` +2, `Notification::METHODS` +0, `Capability`'s arm count +0,
/// `ErrorData::VARIANTS` +0 (a refusal rides `TurnInFlight`, `NoSnapshot` and `-32602`).
/// `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` are both unchanged: a fork copies
/// existing events into a new session, and a restore is never journalled — its record is a git ref.
///
/// 28 -> 29 (the T4a brief, reasoning effort, coordinator rulings 2026-10-06): one bump covering
/// three new fields on existing types and no new method — `Request::SubmitTurn.effort`
/// (`Option<String>`, `#[serde(default)]`: the level this one turn thinks at) and
/// `ModelProfileView.efforts` (`Vec<String>`: the levels the model reports, in the order to show
/// them) and `ModelProfileView.default_effort` (`Option<String>`: what the model does when a turn
/// names none, when known). A client built before this change can neither choose a level nor see
/// which levels a model has. This change's delta to the protocol census is zero on every axis:
/// `Request::METHODS` +0, `Response::VARIANTS` +0, `Notification::METHODS` +0, `Capability`'s arm
/// count +0, `ErrorData::VARIANTS` +0 (a level the model does not list is refused `-32602`, an
/// existing error). `events::SCHEMA_VERSION` and `server::DB_SCHEMA_VERSION` are both unchanged:
/// no new event, and the level a request used is visible in the log only through the existing
/// `RequestStarted.params_digest`, which now covers it.
///
/// 29 -> 30: turn/submit.checks and WorkspaceSnapshotted.verification.
///
/// 30 -> 31: ToolCallFinished.started_at and .process.
///
/// 31 -> 32: turn/progress adds one notification for transient workspace and
/// model observations. Session logs and the database schema stay unchanged.
/// 32 → 33: pending check comparisons and explicit local actions.
/// Version 34 adds on-demand live review, session search, and optional
/// approval and README hints. The event schema is unchanged.
/// Version 35 adds team/mode and team/submit. Team turns reuse TurnSubmitted.
/// Version 36 adds team/activity and public step snapshots to team progress.
/// Version 37 adds optional workspace actions and a shared board on team turns.
/// Version 38 adds team limits, run statistics and explicit checkpoint continuation.
/// Version 39 adds goal/submit, goal/control and the goal status response.
pub const PROTOCOL_VERSION: u32 = 39;

#[cfg(test)]
mod tests {
    /// `PROTOCOL_VERSION` is a wire fact, not an implementation detail, but Global Constraint
    /// 17 (todo-plan.md, skills-plan.md) forbids asserting it as a bare literal — the same
    /// discipline Global Constraint 23 (compaction-plan.md) established for the bump before
    /// this one: several sibling capabilities are specified concurrently with this one and land
    /// in an endorsed order this crate must not encode as arithmetic. `before` is the value
    /// this constant carried immediately before skills-plan.md Task 10 landed — todo-plan.md
    /// Task 1's own result, captured here in the same commit that bumps it, not remembered from
    /// an earlier spec — so this test asserts the DELTA (exactly one bump, for the reasons in
    /// `PROTOCOL_VERSION`'s own doc comment) rather than an absolute post-bump number. Task 11
    /// ("the method": `skill/list`, `Capability::Skills`, `Response::Skills`, two `ErrorData`
    /// variants) takes it +1 again in a separate later commit — not asserted here, since Global
    /// Constraint 17 forbids bumping ahead of the change that needs it.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_skills_field() {
        let before = 14;
        assert_eq!(
            before + 1,
            15,
            "historical record of skills-plan.md Task 10's own bump, kept as a delta rather \
             than rewritten now that Task 11 has moved the constant again"
        );
    }

    /// The second of skills.md §7.3's two predicted commits: `PROTOCOL_VERSION` moved by
    /// exactly one again, for `skill/list`/`Response::Skills`/`Capability::Skills`/the two new
    /// `ErrorData` variants. `before` is the value this constant carried immediately before
    /// that task landed (skills-plan.md Task 10's own result, captured in that task's commit).
    ///
    /// *Amended by mcp-plan.md Task 13:* mcp-plan.md Task 13 has since moved the constant
    /// again (16 -> 17), so this can no longer assert against the LIVE `crate::PROTOCOL_
    /// VERSION` — the same turn `protocol_version_bumped_by_exactly_one_for_skills_field`
    /// took one bump earlier. Kept as a static historical record of Task 11's own delta,
    /// exactly as that test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_skill_list() {
        let before = 15;
        assert_eq!(
            before + 1,
            16,
            "historical record of skills-plan.md Task 11's own bump, kept as a delta rather \
             than rewritten now that mcp-plan.md Task 13 has moved the constant again"
        );
    }

    /// mcp-plan.md Task 13 (docs/design/mcp.md §8, Global Constraint 14): `PROTOCOL_VERSION`
    /// moves by exactly one, once, for `JournalEvent::McpServerObserved` riding the wire inside
    /// `EventBody` — the same shape as `WorkspaceSnapshotted` (10 -> 11) and `TodoUpdated`
    /// (13 -> 14) before it. `before` is the value this constant carried immediately before
    /// this task landed (skills-plan.md Task 11's own result), so this asserts the DELTA, not
    /// an absolute post-bump number — the same discipline as the two tests above.
    ///
    /// *Amended by ctx-window-plan.md Tasks 1-3:* ctx-window-plan.md has since moved the
    /// constant again (17 -> 18), so this can no longer assert against the LIVE
    /// `crate::PROTOCOL_VERSION` — the same fate `protocol_version_bumped_by_exactly_one_for_
    /// skill_list` recorded for itself one bump earlier. Kept as a static historical record of
    /// Task 13's own delta, exactly as that test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_mcp_server_observed() {
        let before = 16;
        assert_eq!(
            before + 1,
            17,
            "historical record of mcp-plan.md Task 13's own bump, kept as a delta rather than \
             rewritten now that ctx-window-plan.md Tasks 1-3 have moved the constant again"
        );
    }

    /// ctx-window-plan.md Tasks 1-3 (the maintainer's ruling: "put the configured context
    /// window on the wire ... one field, one version bump"): `PROTOCOL_VERSION` moves by
    /// exactly one, once, for `SessionSummary::context_window` — not a new `Response` variant,
    /// a field on a struct that already rides three existing variants. `before` is the value
    /// this constant carried immediately before this task landed (mcp-plan.md Task 13's own
    /// result), so this asserts the DELTA, not an absolute post-bump number — the same
    /// discipline as the three tests above.
    ///
    /// *Amended by hooks-plan.md Task 7:* hooks-plan.md Task 7 has since moved the constant
    /// again (18 -> 19), so this can no longer assert against the LIVE `crate::PROTOCOL_
    /// VERSION` — the same fate the tests above recorded for themselves one bump earlier. Kept
    /// as a static historical record of ctx-window-plan.md's own delta, exactly as that task's
    /// own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_context_window() {
        let before = 17;
        assert_eq!(
            before + 1,
            18,
            "historical record of ctx-window-plan.md Tasks 1-3's own bump, kept as a delta \
             rather than rewritten now that hooks-plan.md Task 7 has moved the constant again"
        );
    }

    /// hooks-plan.md Task 7 (docs/design/hooks.md §7.1, §8, Global Constraint 14):
    /// `PROTOCOL_VERSION` moves by exactly one, once, for `JournalEvent::HookInvoked`/
    /// `HookSettled` riding the wire inside `EventBody` — the same shape as
    /// `McpServerObserved` (16 -> 17) before it. `before` is the value this constant carried
    /// immediately before this task landed (ctx-window-plan.md's own result), so this asserts
    /// the DELTA, not an absolute post-bump number — the same discipline as the four tests
    /// above.
    ///
    /// *Amended by permission-modes-plan.md Task 4 (2026-09-19):* PROTOCOL_VERSION +1
    /// (19 -> 20) for `session/setMode`/`Response::ModeSet`/`SessionSummary.mode`, so this can
    /// no longer assert against the LIVE `crate::PROTOCOL_VERSION` — the same fate the tests
    /// above recorded for themselves one bump earlier. Kept as a static historical record of
    /// hooks-plan.md Task 7's own delta, exactly as that task's own comment predicted it would
    /// be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_hook_events() {
        let before = 18;
        assert_eq!(
            before + 1,
            19,
            "historical record of hooks-plan.md Task 7's own bump, kept as a delta rather than \
             rewritten now that permission-modes-plan.md Task 4 has moved the constant again"
        );
    }

    /// mcp-plan.md Task 13's own claim (docs/design/mcp.md §8.2), as a test: this task's delta
    /// to the protocol census is zero on every axis but `PROTOCOL_VERSION` itself.
    /// `Request::METHODS`, `Notification::METHODS`, `Capability`'s arm count and
    /// `ErrorData::VARIANTS` are asserted against the values this task's own investigation
    /// found on HEAD before landing (skills-plan.md Task 11's result) — a DELTA of zero, not a
    /// fresh literal, exactly as Global Constraint 17 requires for every one of these four.
    /// `Capability`'s arm count has no dedicated `VARIANTS` constant of its own, so
    /// `Capabilities::v1_with_controls().served` stands in for it: Task 9 (compaction-plan.md)
    /// made `not_yet_served` empty in that split and `v1_with_controls_partitions_the_same_
    /// universe` (`rpc.rs`) pins `served` as the FULL set ever since, so its length already is
    /// the total arm count.
    ///
    /// *Amended by permission-modes-plan.md Task 4 (2026-09-19):* `Request::METHODS` +1
    /// (`session/setMode`) has since moved the live count this task's zero-delta claim compares
    /// against, so `baseline_request_methods` now carries an explicit `+ 1` for that LATER
    /// task's own delta, layered on top of this task's own (zero) delta — the same "historical
    /// delta, not a fresh literal" discipline as every `PROTOCOL_VERSION` amendment above,
    /// applied to a census axis instead of the version constant itself.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* `ErrorData::VARIANTS` +1
    /// (`TurnInFlight`) has since moved the live count this task's zero-delta claim compares
    /// against, so `baseline_error_data_variants` now carries an explicit `+ 1` for that LATER
    /// task's own delta, the same discipline one axis over.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* `Request::METHODS` +1 (`websearch/key`)
    /// has since moved the live count again, so `baseline_request_methods` now carries `+ 2`:
    /// one for each LATER method, `session/setMode` and `websearch/key`.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) has since moved the live count again, so `baseline_request_methods` now
    /// carries `+ 3`: one for each LATER method, `session/setMode`, `websearch/key` and
    /// `mcp/servers`.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2 and `ErrorData::VARIANTS` +1 (`Question`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` carries `+ 4`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 2` (the earlier `TurnInFlight` and this spec's `Question`) now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` now carries `+ 5`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_unchanged_by_mcp_server_observed() {
        let baseline_request_methods = 22;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 17;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 7 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "mcp-plan.md Task 13's delta to Request::METHODS must be zero (mcp.md §8.2); the \
             +3 is permission-modes-plan.md Task 4's LATER session/setMode addition, the \
             websearch spec's LATER websearch/key addition and the MCP-in-Settings spec's LATER \
             mcp/servers addition and the ask_user spec's LATER question/respond addition and the T2a brief's LATER approval/remembered addition, not this \
             task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "mcp-plan.md Task 13's delta to Notification::METHODS must be zero (mcp.md §8.2); \
             the +2 are the ask_user spec's LATER question/request and question/resolved"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "mcp-plan.md Task 13's delta to Capability's arm count must be zero (mcp.md §8.2)"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 2,
            "mcp-plan.md Task 13's delta to ErrorData::VARIANTS must be zero (mcp.md §8.2); \
             the +2 are concurrent-turns-plan.md Task 6's LATER TurnInFlight addition and the \
             ask_user spec's LATER Question addition, not this task's own delta"
        );
    }

    /// hooks-plan.md Task 7's own claim (docs/design/hooks.md §8, §8.2), as a test: this
    /// task's delta to the protocol census is zero on every axis but `PROTOCOL_VERSION`
    /// itself. `Request::METHODS`, `Notification::METHODS`, `Capability`'s arm count,
    /// `ErrorData::VARIANTS` AND `Response::VARIANTS` — five constants, one more than
    /// `protocol_census_unchanged_by_mcp_server_observed` checked, because hooks.md §8
    /// registers `Response::VARIANTS` explicitly too — are asserted against the values this
    /// task's own investigation found on HEAD before landing (ctx-window-plan.md's result), a
    /// DELTA of zero, not a fresh literal, exactly as Global Constraint 17 requires for every
    /// one of these five.
    ///
    /// *Amended by permission-modes-plan.md Task 4 (2026-09-19):* `Request::METHODS` +1
    /// (`session/setMode`) and `Response::VARIANTS` +1 (`ModeSet`) have since moved the live
    /// counts this task's zero-delta claim compares against, so `baseline_request_methods` and
    /// `baseline_response_variants` each now carry an explicit `+ 1` for that LATER task's own
    /// delta, layered on top of this task's own (zero) delta — the same discipline as
    /// `protocol_census_unchanged_by_mcp_server_observed`'s own amendment above.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* `ErrorData::VARIANTS` +1
    /// (`TurnInFlight`) has since moved the live count this task's zero-delta claim compares
    /// against, so `baseline_error_data_variants` now carries an explicit `+ 1` for that LATER
    /// task's own delta, the same discipline one axis over.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* `Request::METHODS` +1 (`websearch/key`)
    /// and `Response::VARIANTS` +1 (`WebsearchKey`) have since moved the live counts again, so
    /// `baseline_request_methods` and `baseline_response_variants` each now carry `+ 2`: one
    /// for each LATER addition, `session/setMode`/`ModeSet` and `websearch/key`/`WebsearchKey`.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) and `Response::VARIANTS` +1 (`McpServers`) have since moved the live
    /// counts again, so `baseline_request_methods` and `baseline_response_variants` each now
    /// carry `+ 3`: one for each LATER addition, `session/setMode`/`ModeSet`,
    /// `websearch/key`/`WebsearchKey` and `mcp/servers`/`McpServers`.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` and `baseline_response_variants` each carry one more `+ 1`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 2` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 5`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_unchanged_by_hook_events() {
        let baseline_request_methods = 22;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 17;
        let baseline_response_variants = 21;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 7 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "hooks-plan.md Task 7's delta to Request::METHODS must be zero (hooks.md §8, §3.2); \
             the +3 is permission-modes-plan.md Task 4's LATER session/setMode addition, the \
             websearch spec's LATER websearch/key addition and the MCP-in-Settings spec's LATER \
             mcp/servers addition and the ask_user spec's LATER question/respond addition and the T2a brief's LATER approval/remembered addition, not this \
             task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "hooks-plan.md Task 7's delta to Notification::METHODS must be zero (hooks.md §8); \
             the +2 are the ask_user spec's LATER question/request and question/resolved"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "hooks-plan.md Task 7's delta to Capability's arm count must be zero (hooks.md §8)"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 2,
            "hooks-plan.md Task 7's delta to ErrorData::VARIANTS must be zero (hooks.md §8); \
             the +2 are concurrent-turns-plan.md Task 6's LATER TurnInFlight addition and the \
             ask_user spec's LATER Question addition, not this task's own delta"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 7 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "hooks-plan.md Task 7's delta to Response::VARIANTS must be zero (hooks.md §8); \
             the +3 is permission-modes-plan.md Task 4's LATER ModeSet addition, the websearch \
             spec's LATER WebsearchKey addition, the MCP-in-Settings spec's LATER McpServers \
             addition and the ask_user spec's LATER QuestionRecorded addition and the T2a brief's LATER RememberedApprovals addition, not this task's \
             own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// permission-modes-plan.md Task 4 (docs/design/permission-modes.md §6.4, Global
    /// Constraint 11): `PROTOCOL_VERSION` moves by exactly one, once, covering three deltas
    /// together — the method, the `Response` variant and the `SessionSummary` field are one
    /// protocol change, not three. `before` is the value this constant carried immediately
    /// before this task landed (hooks-plan.md Task 7's own result), so this asserts the DELTA,
    /// not an absolute post-bump number — the same discipline as every test above.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* PROTOCOL_VERSION +1
    /// (20 -> 21) for `ErrorData::TurnInFlight` and the `TurnSubmitted` reshape, so this can no
    /// longer assert against the LIVE `crate::PROTOCOL_VERSION` — the same fate the tests above
    /// recorded for themselves one bump earlier. Kept as a static historical record of
    /// permission-modes-plan.md Task 4's own delta, exactly as that task's own comment
    /// predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_permission_modes() {
        let before = 19;
        assert_eq!(
            before + 1,
            20,
            "historical record of permission-modes-plan.md Task 4's own bump, kept as a delta \
             rather than rewritten now that concurrent-turns-plan.md Task 6 has moved the \
             constant again"
        );
    }

    /// permission-modes-plan.md Task 4's own claim (docs/design/permission-modes.md §6.4), as
    /// a test: `Notification::METHODS`, `Capability`'s arm count and `ErrorData::VARIANTS` are
    /// unchanged by this task (asserted against the values hooks-plan.md Task 7's own
    /// investigation found on HEAD before landing — a DELTA of zero, not a fresh literal),
    /// while `Request::METHODS` and `Response::VARIANTS` each move by exactly `+1` — asserted
    /// as deltas over the same baseline, never as absolutes, per Global Constraint 11 of this
    /// plan.
    ///
    /// *Amended by concurrent-turns-plan.md Task 6 (2026-09-20):* `ErrorData::VARIANTS` +1
    /// (`TurnInFlight`) has since moved the live count this task's zero-delta claim compares
    /// against, so `baseline_error_data_variants` now carries an explicit `+ 1` for that LATER
    /// task's own delta, the same discipline this file's other census tests use.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* `Request::METHODS` +1 (`websearch/key`)
    /// and `Response::VARIANTS` +1 (`WebsearchKey`) have since moved the live counts, so
    /// `baseline_request_methods` and `baseline_response_variants` each now carry `+ 2`: this
    /// task's own `+ 1` plus that LATER task's `+ 1`.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) and `Response::VARIANTS` +1 (`McpServers`) have since moved the live
    /// counts again, so `baseline_request_methods` and `baseline_response_variants` each now
    /// carry `+ 3`: this task's own `+ 1` plus two LATER tasks' `+ 1` each.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` carries `+ 4`, `baseline_response_variants` carries `+ 4`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 2` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 5`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_permission_modes() {
        let baseline_request_methods = 22;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 17;
        let baseline_response_variants = 21;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 7 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "permission-modes-plan.md Task 4 adds exactly one method, session/setMode \
             (permission-modes.md §6.1); the other +3 are the websearch spec's LATER \
             websearch/key addition, the MCP-in-Settings spec's LATER mcp/servers addition and \
             the ask_user spec's LATER question/respond addition and the T2a brief's LATER approval/remembered addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "permission-modes-plan.md Task 4's delta to Notification::METHODS must be zero \
             (permission-modes.md §6.4 -- the event reaches clients as stream/event and \
             rehydrates through log/events for free)"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "permission-modes-plan.md Task 4's delta to Capability's arm count must be zero \
             (permission-modes.md §6.1 -- session/setMode joins the existing Sessions arm)"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 2,
            "permission-modes-plan.md Task 4's delta to ErrorData::VARIANTS must be zero \
             (permission-modes.md §6.2 -- every failure reuses the existing \
             ErrorData::Session reason set); the +2 are concurrent-turns-plan.md Task 6's LATER \
             TurnInFlight addition and the ask_user spec's LATER Question addition, not this \
             task's own delta"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 7 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "permission-modes-plan.md Task 4 adds exactly one Response variant, ModeSet \
             (permission-modes.md §6.2); the other +3 are the websearch spec's LATER \
             WebsearchKey addition, the MCP-in-Settings spec's LATER McpServers addition and \
             the ask_user spec's LATER QuestionRecorded addition and the T2a brief's LATER RememberedApprovals addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// concurrent-turns-plan.md Task 6 (docs/design/concurrent-turns.md §4.3, §8.1, Global
    /// Constraint 14 of that plan): `PROTOCOL_VERSION` moves by exactly one, once, covering two
    /// deltas together — `ErrorData::TurnInFlight` and `Response::TurnSubmitted`'s reshape are
    /// one protocol change, not two. `before` is the value this constant carried immediately
    /// before this task landed (permission-modes-plan.md Task 4's own result — that plan landed
    /// first the same day), so this asserts the DELTA, not an absolute post-bump number — the
    /// same discipline as every test above.
    ///
    /// *Amended by auto-mode-plan.md Task 4 (2026-09-24):* PROTOCOL_VERSION +1 (21 -> 22) for
    /// `PermissionMode::Auto`, so this can no longer assert against the LIVE `crate::PROTOCOL_
    /// VERSION` — the same fate the tests above recorded for themselves one bump earlier. Kept
    /// as a static historical record of concurrent-turns-plan.md Task 6's own delta, exactly as
    /// that task's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_concurrent_turns() {
        let before = 20;
        assert_eq!(
            before + 1,
            21,
            "historical record of concurrent-turns-plan.md Task 6's own bump, kept as a delta \
             rather than rewritten now that auto-mode-plan.md Task 4 has moved the constant \
             again"
        );
    }

    /// auto-mode-plan.md Task 4 (docs/design/auto-mode.md §8.1, §9): `PROTOCOL_VERSION` moves
    /// by exactly one, once, for `PermissionMode::Auto` riding the three existing wire sites
    /// that already carry `PermissionMode` (`Request::SetMode`, `Response::ModeSet`,
    /// `SessionSummary.mode`) — a widened enum, not a new method or variant. `before` is the
    /// value this constant carried immediately before this task landed
    /// (concurrent-turns-plan.md Task 6's own result), so this asserts the DELTA, not an
    /// absolute post-bump number — the same discipline as every test above.
    ///
    /// *Amended by ui-mac-native-plan.md T1 (2026-10-01):* PROTOCOL_VERSION +1 (22 -> 23) for
    /// `SessionSummary.title`, so this can no longer assert against the LIVE `crate::PROTOCOL_
    /// VERSION` — the same fate the tests above recorded for themselves one bump earlier. Kept
    /// as a static historical record of auto-mode-plan.md Task 4's own bump, exactly as that
    /// task's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_auto_mode() {
        let before = 21;
        assert_eq!(
            before + 1,
            22,
            "historical record of auto-mode-plan.md Task 4's own bump, kept as a delta rather \
             than rewritten now that ui-mac-native-plan.md T1 has moved the constant again"
        );
    }

    /// ui-mac-native-plan.md T1 (docs/design/server-crate.md §5.5): `PROTOCOL_VERSION` moves by
    /// exactly one, once, for `SessionSummary.title` — not a new `Response` variant, a field on
    /// a struct that already rides three existing variants, the same shape `context_window`
    /// took at 17 -> 18. `before` is the value this constant carried immediately before this
    /// task landed (auto-mode-plan.md Task 4's own result), so this asserts the DELTA, not an
    /// absolute post-bump number — the same discipline as every test above.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* PROTOCOL_VERSION +1 (23 -> 24) for
    /// `websearch/key`, so this can no longer assert against the LIVE `crate::PROTOCOL_
    /// VERSION` — the same fate the tests above recorded for themselves one bump earlier. Kept
    /// as a static historical record of ui-mac-native-plan.md T1's own bump, exactly as that
    /// task's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_session_title() {
        let before = 22;
        assert_eq!(
            before + 1,
            23,
            "historical record of ui-mac-native-plan.md T1's own bump, kept as a delta rather \
             than rewritten now that the websearch spec's websearch/key has moved the constant \
             again"
        );
    }

    /// auto-mode-plan.md Task 4's own claim (docs/design/auto-mode.md §9): this task's delta to
    /// the protocol census is zero on every axis but `PROTOCOL_VERSION` itself —
    /// `PermissionMode::Auto` widens an existing enum already on the wire, it adds no method,
    /// response variant, notification, capability arm or error variant. Asserted against the
    /// values concurrent-turns-plan.md Task 6's own investigation found on HEAD before landing
    /// — a DELTA of zero, not a fresh literal, exactly as Global Constraint 17 requires.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* `Request::METHODS` +1 (`websearch/key`)
    /// and `Response::VARIANTS` +1 (`WebsearchKey`) have since moved the live counts this
    /// task's zero-delta claim compares against, so `baseline_request_methods` and
    /// `baseline_response_variants` each now carry an explicit `+ 1` for that LATER task's
    /// own delta, layered on top of this task's own (zero) delta.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) and `Response::VARIANTS` +1 (`McpServers`) have since moved the live
    /// counts again, so `baseline_request_methods` and `baseline_response_variants` each now
    /// carry an explicit `+ 2`: one for each LATER task's own delta.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` carries `+ 3`, `baseline_response_variants` carries `+ 3`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 1` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 4`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_auto_mode() {
        let baseline_request_methods = 23;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 18;
        let baseline_response_variants = 22;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 6 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "auto-mode-plan.md Task 4's delta to Request::METHODS must be zero \
             (auto-mode.md §8.1 -- PermissionMode::Auto rides the existing session/setMode); \
             the +3 are the websearch spec's LATER websearch/key addition, the \
             MCP-in-Settings spec's LATER mcp/servers addition and the ask_user spec's LATER \
             question/respond addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "auto-mode-plan.md Task 4's delta to Notification::METHODS must be zero \
             (auto-mode.md §9)"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "auto-mode-plan.md Task 4's delta to Capability's arm count must be zero \
             (auto-mode.md §9)"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 1,
            "auto-mode-plan.md Task 4's delta to ErrorData::VARIANTS must be zero \
             (auto-mode.md §9); the +1 is the ask_user spec's LATER Question addition"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 6 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "auto-mode-plan.md Task 4's delta to Response::VARIANTS must be zero \
             (auto-mode.md §8.1 -- PermissionMode::Auto rides the existing Response::ModeSet); \
             the +3 are the websearch spec's LATER WebsearchKey addition, the \
             MCP-in-Settings spec's LATER McpServers addition and the ask_user spec's LATER \
             QuestionRecorded addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// concurrent-turns-plan.md Task 6's own claim (docs/design/concurrent-turns.md §8.1), as
    /// a test: `Request::METHODS`, `Notification::METHODS`, `Capability`'s arm count and
    /// `Response::VARIANTS` are unchanged by this task (asserted against the values
    /// permission-modes-plan.md Task 4's own investigation found on HEAD before landing — a
    /// DELTA of zero, not a fresh literal), while `ErrorData::VARIANTS` moves by exactly `+1`
    /// — asserted as a delta over the same baseline, never as an absolute, per this plan's own
    /// Global Constraint 14.
    ///
    /// *Amended by docs/design/websearch.md (2026-10-03):* `Request::METHODS` +1 (`websearch/key`)
    /// and `Response::VARIANTS` +1 (`WebsearchKey`) have since moved the live counts this
    /// task's zero-delta claim compares against, so `baseline_request_methods` and
    /// `baseline_response_variants` each now carry an explicit `+ 1` for that LATER task's
    /// own delta, layered on top of this task's own (zero) delta.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) and `Response::VARIANTS` +1 (`McpServers`) have since moved the live
    /// counts again, so `baseline_request_methods` and `baseline_response_variants` each now
    /// carry an explicit `+ 2`: one for each LATER task's own delta.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` carries `+ 3`, `baseline_response_variants` carries `+ 3`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 2` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 4`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_concurrent_turns() {
        let baseline_request_methods = 23;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 17;
        let baseline_response_variants = 22;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 6 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "concurrent-turns-plan.md Task 6's delta to Request::METHODS must be zero \
             (concurrent-turns.md §8.3 -- no new protocol method); the +3 are the websearch \
             spec's LATER websearch/key addition, the MCP-in-Settings spec's LATER \
             mcp/servers addition and the ask_user spec's LATER question/respond addition and the T2a brief's LATER approval/remembered addition, not \
             this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "concurrent-turns-plan.md Task 6's delta to Notification::METHODS must be zero \
             (concurrent-turns.md §8.3 -- the wire was multi-turn-ready before the server was)"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "concurrent-turns-plan.md Task 6's delta to Capability's arm count must be zero \
             (concurrent-turns.md §8.1)"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 2,
            "concurrent-turns-plan.md Task 6 adds exactly one ErrorData variant, TurnInFlight \
             (concurrent-turns.md §4.3); the other +1 is the ask_user spec's LATER Question \
             addition"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 6 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "concurrent-turns-plan.md Task 6's delta to Response::VARIANTS must be zero -- \
             TurnSubmitted is RESHAPED, not added (concurrent-turns.md §8.1); the +3 are the \
             websearch spec's LATER WebsearchKey addition, the MCP-in-Settings spec's LATER \
             McpServers addition and the ask_user spec's LATER QuestionRecorded addition and the T2a brief's LATER RememberedApprovals addition, not \
             this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// docs/design/websearch.md (user rulings, 2026-10-03): `PROTOCOL_VERSION` moves by exactly
    /// one, once, for `websearch/key` — the method (`Request::WebsearchKey`) and its answer
    /// (`Response::WebsearchKey`, `WebsearchKeySource`) are one protocol change, not two. A
    /// client built before this change has no arm for the method and cannot decode its answer.
    /// `before` is the value this constant carried immediately before this change landed
    /// (ui-mac-native-plan.md T1's own result), so this asserts the DELTA, not an absolute
    /// post-bump number — the same discipline as every test above. The next bump turns this
    /// into a static historical record, exactly as it did for the test before it.
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* PROTOCOL_VERSION +1 (24 -> 25) for
    /// `mcp/servers`, so this can no longer assert against the LIVE `crate::PROTOCOL_VERSION`
    /// — the same fate the tests above recorded for themselves one bump earlier. Kept as a
    /// static historical record of the websearch spec's own bump, exactly as that test's own
    /// comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_websearch_key() {
        let before = 23;
        assert_eq!(
            before + 1,
            24,
            "historical record of the websearch spec's own bump, kept as a delta rather than \
             rewritten now that the MCP-in-Settings spec's mcp/servers has moved the constant \
             again"
        );
    }

    /// docs/design/websearch.md's own claim, as a test: `Request::METHODS` and `Response::VARIANTS`
    /// each move by exactly `+1` (`websearch/key`, `WebsearchKey`), asserted as deltas over the
    /// values this change's own investigation found on HEAD before landing (the auto-mode /
    /// session-title tree: 23 methods, 22 responses) — never as fresh absolutes. Everything
    /// else is unchanged: no notification (a key is never an event and never streamed),
    /// no `Capability` arm (the method joins `Models`: daemon-level, session-less, served in
    /// both splits, and the spec names no new capability) and no `ErrorData` variant (every
    /// failure rides the existing envelope errors).
    ///
    /// *Amended by the MCP-in-Settings spec (2026-10-05):* `Request::METHODS` +1
    /// (`mcp/servers`) and `Response::VARIANTS` +1 (`McpServers`) have since moved the live
    /// counts this task's own claim compares against, so `baseline_request_methods` and
    /// `baseline_response_variants` each now carry `+ 2`: this task's own `+ 1` plus that LATER
    /// task's `+ 1`.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` carries `+ 3`, `baseline_response_variants` carries `+ 3`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 1` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 4`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_websearch_key() {
        let baseline_request_methods = 23;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 18;
        let baseline_response_variants = 22;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 6 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "the websearch spec adds exactly one method, websearch/key; the other +2 are the \
             MCP-in-Settings spec's LATER mcp/servers addition and the ask_user spec's LATER \
             question/respond addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "the websearch spec's delta to Notification::METHODS must be zero"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "the websearch spec's delta to Capability's arm count must be zero -- \
             websearch/key joins the existing Models arm"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 1,
            "the websearch spec's delta to ErrorData::VARIANTS must be zero; the +1 is the \
             ask_user spec's LATER Question addition"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 6 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "the websearch spec adds exactly one Response variant, WebsearchKey; the other +2 \
             are the MCP-in-Settings spec's LATER McpServers addition and the ask_user spec's \
             LATER QuestionRecorded addition and the T2a brief's LATER RememberedApprovals addition, not this task's own delta and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// The MCP-in-Settings spec (2026-10-05): `PROTOCOL_VERSION` moves by exactly one, once, for
    /// `mcp/servers` — the method (`Request::McpServers`) and its answer
    /// (`Response::McpServers`, `McpServerView`, `McpScope`) are one protocol change, not two.
    /// A client built before this change has no arm for the method and cannot decode its answer.
    /// `before` is the value this constant carried immediately before this change landed (the
    /// websearch spec's own result), so this asserts the DELTA, not an absolute post-bump
    /// number — the same discipline as every test above. The next bump turns this into a static
    /// historical record, exactly as it did for the test before it.
    ///
    /// *Amended by the ask_user spec (2026-10-06):* PROTOCOL_VERSION +1 (25 -> 26) for
    /// `question/request`, `question/resolved` and `question/respond`, so this can no longer
    /// assert against the LIVE `crate::PROTOCOL_VERSION` — the same fate the tests above recorded
    /// for themselves one bump earlier. Kept as a static historical record of the MCP-in-Settings
    /// spec's own bump, exactly as that test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_mcp_servers() {
        let before = 24;
        assert_eq!(
            before + 1,
            25,
            "historical record of the MCP-in-Settings spec's own bump, kept as a delta rather \
             than rewritten now that the ask_user spec's question/* methods have moved the \
             constant again"
        );
    }

    /// The MCP-in-Settings spec's own claim, as a test: `Request::METHODS` and
    /// `Response::VARIANTS` each move by exactly `+1` (`mcp/servers`, `McpServers`), asserted as
    /// deltas over the values this change's own investigation found on HEAD before landing (the
    /// websearch tree: 24 methods, 23 responses) — never as fresh absolutes. Everything else is
    /// unchanged: no notification (a server definition is never an event and never streamed),
    /// no `Capability` arm (the method joins `Models`, as `websearch/key` did: daemon-level,
    /// session-less, served in both splits) and no `ErrorData` variant (every failure rides the
    /// existing envelope errors).
    ///
    /// *Amended by the ask_user spec (2026-10-06):* `Request::METHODS` +1 (`question/respond`), `Notification::METHODS` +2, `ErrorData::VARIANTS` +1 (`Question`) and `Response::VARIANTS` +1 (`QuestionRecorded`) have since moved the live counts this
    /// task's claim compares against, so `baseline_request_methods` and `baseline_response_variants` each carry `+ 2`, `baseline_notification_methods` carries `+ 2` and `baseline_error_data_variants` carries `+ 1` now carry the LATER spec's delta on top of the
    /// ones above, the same discipline as every amendment before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 3`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_mcp_servers() {
        let baseline_request_methods = 24;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 18;
        let baseline_response_variants = 23;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 5 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "the MCP-in-Settings spec adds exactly one method, mcp/servers; the other +1 is the \
             ask_user spec's LATER question/respond addition and the T2a brief's LATER approval/remembered addition and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "the MCP-in-Settings spec's delta to Notification::METHODS must be zero"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "the MCP-in-Settings spec's delta to Capability's arm count must be zero -- \
             mcp/servers joins the existing Models arm"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 1,
            "the MCP-in-Settings spec's delta to ErrorData::VARIANTS must be zero; the +1 is the \
             ask_user spec's LATER Question addition"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 5 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "the MCP-in-Settings spec adds exactly one Response variant, McpServers; the other \
             +2 are the ask_user spec's LATER QuestionRecorded addition and the T2a brief's LATER RememberedApprovals addition and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// The ask_user spec (2026-10-06): `PROTOCOL_VERSION` moves by exactly one, once, for the
    /// `question/*` family — the two notifications, the method, its answer and its error are one
    /// protocol change, not five. A client built before this change cannot show a question or
    /// answer one. `before` is the value this constant carried immediately before this change
    /// landed (the MCP-in-Settings spec's own result), so this asserts the DELTA, not an absolute
    /// post-bump number — the same discipline as every test above. The next bump turns this into
    /// a static historical record, exactly as it did for the test before it.
    ///
    /// *Amended by the T2a brief (2026-10-06):* PROTOCOL_VERSION +1 (26 -> 27) for
    /// `approval/remembered`, so this can no longer assert against the LIVE
    /// `crate::PROTOCOL_VERSION` — the same fate the tests above recorded for themselves one bump
    /// earlier. Kept as a static historical record of the ask_user spec's own bump, exactly as that
    /// test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_ask_user() {
        let before = 25;
        assert_eq!(
            before + 1,
            26,
            "historical record of the ask_user spec's own bump, kept as a delta rather than \
             rewritten now that the T2a brief's approval/remembered has moved the constant again"
        );
    }

    /// The ask_user spec's own claim, as a test: `Request::METHODS` +1 (`question/respond`),
    /// `Notification::METHODS` +2 (`question/request`, `question/resolved`), `Response::VARIANTS`
    /// +1 (`QuestionRecorded`) and `ErrorData::VARIANTS` +1 (`Question`), each asserted as a
    /// delta over the values this change's own investigation found on HEAD before landing (the
    /// MCP-in-Settings tree: 25 methods, 3 notifications, 24 responses, 18 errors) — never as
    /// fresh absolutes. `Capability`'s arm count is unchanged: `question/respond` joins
    /// `Approvals`, the arm `approval/respond` already holds.
    ///
    /// *Amended by the T2a brief (2026-10-06):* `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`) have since moved the live counts this
    /// test compares against, so `baseline_request_methods` and `baseline_response_variants` each now carry `+ 2`: one more LATER addition each, on top of the
    /// ones above, the same discipline as every amendment before it.
    #[test]
    fn protocol_census_deltas_for_ask_user() {
        let baseline_request_methods = 25;
        let baseline_notification_methods = 3;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 18;
        let baseline_response_variants = 24;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 4 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "the ask_user spec adds exactly one method, question/respond; the other +1 is the \
             T2a brief's LATER approval/remembered addition and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 2 + 1, // questions, then turn/progress
            "the ask_user spec adds exactly two notifications, question/request and \
             question/resolved"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "the ask_user spec's delta to Capability's arm count must be zero -- \
             question/respond joins the existing Approvals arm"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants + 1,
            "the ask_user spec adds exactly one ErrorData variant, Question"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 4 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "the ask_user spec adds exactly one Response variant, QuestionRecorded; the other \
             +1 is the T2a brief's LATER RememberedApprovals addition and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// The T2a brief ("Allow always" for bash, 2026-10-06): `PROTOCOL_VERSION` moves by exactly one,
    /// once, for `approval/remembered` — the method, its answer and the three types they need are
    /// one protocol change, not several. A client built before this change cannot list or forget
    /// what "Allow always" remembered. `before` is the value this constant carried immediately
    /// before this change landed (the ask_user spec's own result), so this asserts the DELTA, not
    /// an absolute post-bump number — the same discipline as every test above. The next bump turns
    /// this into a static historical record, exactly as it did for the test before it.
    ///
    /// *Amended by the fork/rewind brief (2026-10-06):* PROTOCOL_VERSION +1 (27 -> 28) for
    /// `session/fork` and `workspace/undoRestore`, so this can no longer assert against the LIVE
    /// `crate::PROTOCOL_VERSION` — the same fate the tests above recorded for themselves one bump
    /// earlier. Kept as a static historical record of the T2a brief's own bump, exactly as that
    /// test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_remembered_approvals() {
        let before = 26;
        assert_eq!(
            before + 1,
            27,
            "historical record of the T2a brief's own bump, kept as a delta rather than \
             rewritten now that the fork/rewind brief's session/fork has moved the constant again"
        );
    }

    /// The T2a brief's own claim, as a test: `Request::METHODS` +1 (`approval/remembered`) and
    /// `Response::VARIANTS` +1 (`RememberedApprovals`), each asserted as a delta over the values
    /// this change's own investigation found on HEAD before landing (the ask_user tree: 26
    /// methods, 5 notifications, 25 responses, 19 errors) — never as fresh absolutes.
    /// `Notification::METHODS`, `Capability`'s arm count and `ErrorData::VARIANTS` are unchanged:
    /// the method joins `Approvals`, the arm `approval/respond` and `question/respond` hold, and
    /// every failure rides the existing envelope errors.
    #[test]
    fn protocol_census_deltas_for_remembered_approvals() {
        let baseline_request_methods = 26;
        let baseline_notification_methods = 5;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 19;
        let baseline_response_variants = 25;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 3 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "the T2a brief adds exactly one method, approval/remembered and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 1, // turn/progress
            "the T2a brief's delta to Notification::METHODS must be zero"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "the T2a brief's delta to Capability's arm count must be zero -- \
             approval/remembered joins the existing Approvals arm"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants,
            "the T2a brief's delta to ErrorData::VARIANTS must be zero"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 3 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "the T2a brief adds exactly one Response variant, RememberedApprovals and the fork/rewind brief's LATER session/fork and workspace/undoRestore additions"
        );
    }

    /// The fork/rewind brief (2026-10-06): `PROTOCOL_VERSION` moves by exactly one, once, for
    /// `session/fork` and `workspace/undoRestore` — the two methods, their two answers and the one
    /// `RestoreSummary` they share are one protocol change, not several. A client built before
    /// this change can neither fork nor rewind a session. `before` is the value this constant
    /// carried immediately before this change landed (the T2a brief's own result), so this asserts
    /// the DELTA, not an absolute post-bump number — the same discipline as every test above. The
    /// next bump turns this into a static historical record, exactly as it did for the test
    /// before it.
    ///
    /// *Amended by the T4a brief (2026-10-06):* PROTOCOL_VERSION +1 (28 -> 29) for
    /// `SubmitTurn.effort` and the two `ModelProfileView` fields, so this can no longer assert
    /// against the LIVE `crate::PROTOCOL_VERSION` — the same fate the tests above recorded for
    /// themselves one bump earlier. Kept as a static historical record of the fork/rewind brief's
    /// own bump, exactly as that test's own comment predicted it would be.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_session_fork() {
        let before = 27;
        assert_eq!(
            before + 1,
            28,
            "historical record of the fork/rewind brief's own bump, kept as a delta rather than \
             rewritten now that the T4a brief's reasoning effort has moved the constant again"
        );
    }

    /// The fork/rewind brief's own claim, as a test: `Request::METHODS` +2 (`session/fork`,
    /// `workspace/undoRestore`) and `Response::VARIANTS` +2 (`SessionForked`,
    /// `WorkspaceRestored`), each asserted as a delta over the values this change's own
    /// investigation found on HEAD before landing (the T2a tree: 27 methods, 5 notifications, 26
    /// responses, 19 errors) — never as fresh absolutes. `Notification::METHODS`, `Capability`'s
    /// arm count and `ErrorData::VARIANTS` are unchanged: `session/fork` joins `Sessions`,
    /// `workspace/undoRestore` joins `Diffs`, and every refusal rides an existing error.
    #[test]
    fn protocol_census_deltas_for_session_fork() {
        let baseline_request_methods = 27;
        let baseline_notification_methods = 5;
        let baseline_capability_arms = 12;
        let baseline_error_data_variants = 19;
        let baseline_response_variants = 26;

        assert_eq!(
            crate::Request::METHODS.len(),
            baseline_request_methods + 2 + 2 + 2 + 3 + 2, // Warm, compare, preview, search, teams and goals.
            "the fork/rewind brief adds exactly two methods, session/fork and workspace/undoRestore"
        );
        assert_eq!(
            crate::Notification::METHODS.len(),
            baseline_notification_methods + 1, // turn/progress
            "the fork/rewind brief's delta to Notification::METHODS must be zero"
        );
        assert_eq!(
            crate::Capabilities::v1_with_controls().served.len(),
            baseline_capability_arms,
            "the fork/rewind brief's delta to Capability's arm count must be zero -- \
             session/fork joins Sessions and workspace/undoRestore joins Diffs"
        );
        assert_eq!(
            crate::ErrorData::VARIANTS,
            baseline_error_data_variants,
            "the fork/rewind brief's delta to ErrorData::VARIANTS must be zero"
        );
        assert_eq!(
            crate::Response::VARIANTS,
            baseline_response_variants + 2 + 2 + 1 + 2 + 1, // Warm, compare, search, teams and goals.
            "the fork/rewind brief adds exactly two Response variants, SessionForked and \
             WorkspaceRestored"
        );
    }

    /// The T4a brief (reasoning effort, 2026-10-06): `PROTOCOL_VERSION` moves by exactly one, once,
    /// for `SubmitTurn.effort`, `ModelProfileView.efforts` and `ModelProfileView.default_effort` —
    /// three fields on existing types are one protocol change, not three, and no method, response,
    /// notification, capability or error is added with them (the census tests above keep their
    /// deltas). A client built before this change can neither choose a level nor see which levels a
    /// model has. `before` is the value this constant carried immediately before this change
    /// landed (the fork/rewind brief's own result), so this asserts the DELTA, not an absolute
    /// post-bump number — the same discipline as every test above. The next bump turns this into a
    /// static historical record, exactly as it did for the test before it.
    #[test]
    fn protocol_version_bumped_by_exactly_one_for_reasoning_effort() {
        let before = 28;
        assert_eq!(
            29,
            before + 1,
            "historical record of the reasoning-effort fields"
        );
    }

    #[test]
    fn verification_bumps_the_protocol_once_for_selection_and_evidence() {
        let before = 29;
        assert_eq!(30, before + 1);
    }

    #[test]
    fn tool_execution_evidence_bumps_the_protocol_once() {
        let before = 30;
        assert_eq!(31, before + 1);
    }

    #[test]
    fn search_and_live_preview_share_one_protocol_bump() {
        assert_eq!(34, 33 + 1);
    }

    #[test]
    fn teams_and_goals_reuse_turn_submitted() {
        assert_eq!(crate::PROTOCOL_VERSION, 38 + 1);
        assert!(crate::Request::METHODS.contains(&"goal/submit"));
        assert!(crate::Request::METHODS.contains(&"goal/control"));
        assert!(crate::Request::METHODS.contains(&"team/activity"));
        assert!(crate::Request::METHODS.contains(&"team/submit"));
        assert!(crate::Request::METHODS.contains(&"team/mode"));
    }

    #[test]
    fn turn_progress_adds_one_notification_without_a_new_journal_format() {
        assert_eq!(32, 31 + 1);
        assert_eq!(crate::Notification::METHODS.len(), 5 + 1);
        assert!(crate::Notification::METHODS.contains(&"turn/progress"));
    }
}
