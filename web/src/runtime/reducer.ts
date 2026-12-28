// The pure reducer (Global Constraint 20): `update(state, AppEvent) -> [state, Effect[]]`, no
// IO, framework-agnostic -- the direct transliteration of `crates/tui/src/app.rs`'s
// `App::update(&mut self, AppEvent) -> Vec<Effect>` and `crates/tui/src/lib.rs`'s `run`/
// `perform_effects` seam. `runtime/store.ts` is the one place this meets a subscriber;
// `runtime/effects.ts` is the one place an `Effect` meets IO.
//
// Task 10/11 extend this file (Constraint 26: entry state and the chat projection live here,
// per the coordinator addendum's item 8) with three things `runtime/entry.ts` and
// `projection/chat.ts` do not own themselves: the `connected`/`turn` fields threading a real
// `Connected` and turn-running flag through the store, the `rpc_reply` dispatch that decides
// whether a reply belongs to the entry sequence or to an in-flight `turn/submit`, and the
// `submit_turn` intent T10's minimal composer issues.
import { assertNever } from "../wire/assertNever";
import type { Connected } from "./connection";
import { ChatLog, imagesOf } from "../projection/chat";
import type { ChatImage, ChatItem, EchoState } from "../projection/chat";
// observability-plan.md Task 5: `TraceLog` mirrors `ChatLog`'s shape and lifecycle (one mutator,
// `pushEvent`, in-place mutation, `AppState.appliedCount` is what tells `useSyncExternalStore` a
// fresh snapshot exists) -- so it is imported as a VALUE here exactly the way `ChatLog` is,
// not merely a type.
import { reconstruct, type RequestContext } from "../projection/requestContext";
import { TraceLog } from "../projection/trace";
import { sessionTitle } from "../projection/title";
import { LOG_EXPORT_PAGE_SIZE } from "../constants";
import { advance, entryNoticeFor, initialEntryState, start } from "./entry";
import type { EntryNotice, EntryState } from "./entry";
import {
  answerFront,
  decisionLabel,
  dismissDecided,
  initialApprovalQueue,
  requestApproval,
  resolveApproval,
} from "./approvals";
import type { ApprovalQueue, PendingApproval } from "./approvals";
import { beginAnswer, initialQuestionQueue, questionsOfSession, refuseAnswer, requestQuestion, resolveQuestion } from "./questions";
import type { PendingQuestion, QuestionQueue } from "./questions";
import { shouldSteer, steeringServed } from "./steering";
import type { Outcome, RequestBody } from "./slot";
import { resolveModel } from "./commands";
import { diffKey, shouldIssueDiffFetch } from "./diffs";
import type { DiffFetchState } from "./diffs";
import { effortInForce, modelOfSession } from "./thinking";
import type { ThinkingView } from "./thinking";
import {
  FORK_BUSY,
  FORK_NOT_CONNECTED,
  UNEXPECTED_FORK_REPLY,
  findRestore,
  forkFailureText,
  forksAfterFork,
  forksAfterTransportLoss,
  forksAfterUndoReply,
  forksWithDialogError,
  forksWithRestoreError,
  forksWithoutRestore,
  humanTextOfTurn,
  initialForks,
} from "./forks";
import type { ForkState } from "./forks";
import {
  INITIAL_WEB_SEARCH_KEY,
  WEB_SEARCH_KEY_BUSY,
  WEB_SEARCH_KEY_NOT_CONNECTED,
  webSearchKeyAfterReply,
} from "./webSearchKey";
import type { WebSearchKeyState } from "./webSearchKey";
import { INITIAL_MCP_SERVERS, MCP_SERVERS_BUSY, MCP_SERVERS_NOT_CONNECTED, mcpServersAfterReply } from "./mcpServers";
import type { McpServersState } from "./mcpServers";
import {
  INITIAL_REMEMBERED_APPROVALS,
  REMEMBERED_APPROVALS_BUSY,
  REMEMBERED_APPROVALS_NOT_CONNECTED,
  rememberedApprovalsAfterReply,
} from "./rememberedApprovals";
import type { RememberedApprovalsState } from "./rememberedApprovals";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { ClientMessage } from "../wire/generated/ClientMessage";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { CompactionOutcome } from "../wire/generated/CompactionOutcome";
import type { CompactionUnavailable } from "../wire/generated/CompactionUnavailable";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { ErrorData } from "../wire/generated/ErrorData";
import type { Event } from "../wire/generated/Event";
import type { HiddenFilter } from "../wire/generated/HiddenFilter";
import type { McpServersAction } from "../wire/generated/McpServersAction";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { QuestionAnswer } from "../wire/generated/QuestionAnswer";
import type { QuestionId } from "../wire/generated/QuestionId";
import type { QuestionPrompt } from "../wire/generated/QuestionPrompt";
import type { RememberedApprovalsAction } from "../wire/generated/RememberedApprovalsAction";
import type { RpcError } from "../wire/generated/RpcError";
import type { Seq } from "../wire/generated/Seq";
import type { ScannedRootView } from "../wire/generated/ScannedRootView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { SkillSkippedView } from "../wire/generated/SkillSkippedView";
import type { SkillView } from "../wire/generated/SkillView";
import type { TodoItem } from "../wire/generated/TodoItem";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";
import type { TeamLimits } from "../wire/generated/TeamLimits";
import type { TeamLink } from "../wire/generated/TeamLink";
import { setupLabel } from "../projection/setup";
import type { GoalAction } from "../wire/generated/GoalAction";
import type { GoalView } from "../wire/generated/GoalView";
import { isGoalView, isTeamLimits, isTeamRun } from "../wire/codec";
import type { TeamRunView } from "../wire/generated/TeamRunView";
import type { TeamAccess } from "../wire/generated/TeamAccess";
import type { TeamMode } from "../wire/generated/TeamMode";
import type { TurnProgress } from "../wire/generated/TurnProgress";
import type { Response } from "../wire/generated/Response";
import type { TurnId } from "../wire/generated/TurnId";
import type { WebsearchKeyAction } from "../wire/generated/WebsearchKeyAction";

/** PROVENANCE: `crates/server/src/blob.rs:49`'s `MAX_BLOB_BYTES` (12 MiB), mirrored client-side
 * so a paste far over the limit is refused before this client ever base64-encodes it or puts a
 * byte on the wire -- the same "refuse before doing the wasted work" reasoning
 * `crates/cli/src/repl.rs:264`'s own copy of this constant already states (that copy's own
 * comment: reading a 600+ MB file and base64-inflating it before the SERVER'S check ever ran
 * would cost ~677 MB of RSS for nothing). A drift between this copy and the server's real
 * constant only makes THIS refusal fire at the wrong size; the server's own `blob::
 * MAX_BLOB_BYTES` check remains the actual limit either way. */
export const MAX_BLOB_BYTES_CLIENT = 12 * 1024 * 1024;

/** PROVENANCE: no per-message image count exists on the wire -- `ContentBlock` rides inside
 * `content: Vec<ContentBlock>` (`crates/protocol`'s generated `ClientMessage.ts`), which is
 * unbounded, and neither `docs/design/gui.md` §7.2 (`ContentBlock::Image`'s own ruling) nor
 * `docs/design/web-client.md` §11.3 (the client's own image spec) names a per-message count
 * limit anywhere -- searched at this batch's own start, 2026-09-19. Set to 8 as this batch's own
 * scope decision, matching the de facto ceiling gui.md §8 item 7's own reference points (ChatGPT,
 * Claude Code desktop) use for a single message's attachments -- revisit if a real protocol limit
 * ever lands (see `docs/design/web-client.md`'s attachment section, amended in this same commit,
 * for the full note). */
export const MAX_PENDING_ATTACHMENTS = 8;

/** One image staged for the next ordinary `submit_turn` -- gui.md §8 item 7 widened from a
 * single slot to an ORDERED LIST by the 2026-09-19 multi-image batch (the single-slot batch's
 * own comment on {@link AppState.pendingAttachments}, quoted here for the record: *"a paste
 * while one is already staged simply replaces it"* -- that scope decision is what this batch
 * lifts). `localId` is a monotonic counter this reducer mints in `paste_image`
 * (`AppState.nextAttachmentLocalId`), never the array's own position (removal, or another queued
 * upload confirming first, would leave a positional id pointing at the wrong entry) and never the
 * hash (an `"uploading"` entry has none yet) -- so a `blob_stored` reply
 * ({@link advanceBlobPut}) and the strip's own remove control (`discard_pending_attachment`) can
 * both name an exact entry by IDENTITY, matching "match by hash/request id, not by position."
 * `base64` survives on an `"uploading"` entry purely so a QUEUED image (one staged while an
 * earlier upload was still in flight, Refusal 3's own widening below) has something for
 * `advanceBlobPut` to actually send once its turn comes -- it is never re-read once `status`
 * flips to `"staged"`. */
export type PendingAttachment =
  | { readonly localId: number; readonly status: "uploading"; readonly base64: string; readonly mime: string; readonly width: number; readonly height: number }
  | { readonly localId: number; readonly status: "staged"; readonly image: ChatImage };

/** The three failure states plus the two "things are fine" states a connection can be in.
 * `reconnecting`/`offline` are produced by `runtime/supervisor.ts` (Task 9); spec §8.4's three
 * disconnect sentences must be distinct and renderable independent of what drives them. */
export type ConnectionStatus =
  | { readonly type: "connecting" }
  | { readonly type: "connected" }
  | { readonly type: "reconnecting"; readonly attempt: number; readonly retryInSeconds: number }
  | { readonly type: "offline" }
  | { readonly type: "cannot_connect"; readonly reason: string };

/** The attempt count `data-attempts` reports (spec §10.3 mechanism 3) -- zero outside
 * `reconnecting`, since "0 attempts" is the honest count everywhere else (Global Constraint 10:
 * no fabricated number). */
export function attemptsOf(status: ConnectionStatus): number {
  return status.type === "reconnecting" ? status.attempt : 0;
}

/** Whether a running turn currently occupies the single ordinary-request slot (Global
 * Constraint 7). `data-turn`'s source of truth. */
export type TurnState = "idle" | "running";

/** One session's own slice of {@link AppState.turnBySession} (concurrent-turns-plan.md Task 10,
 * concurrent-turns.md §9.1 item 1). `running`/`since` are the per-session generalisation of the
 * old single `turnRunning`/`turnRunningSince` flags, fed by that session's own
 * `TurnStarted`/`TurnEnded`. `liveDetachedChildren` is a COUNT, not a boolean, of that session's
 * own `JournalEvent::ChildDetached` calls with no matching `ChildSettled` yet -- a count because
 * `max_concurrent_children` (subagents.md §6.5) lets one session detach more than one child at
 * once, and the `monitoring` status ({@link SessionStatus}) must stay true until every one of
 * them settles, which a boolean would clear on the first sibling to finish. */
export interface SessionTurnState {
  readonly running: boolean;
  readonly since: number | null;
  readonly liveDetachedChildren: number;
}

/** The honest default for a session {@link AppState.turnBySession} has no entry for -- one this
 * client has never subscribed to, so nothing about it is known live. Never mutated; shared by
 * every lookup that misses. */
const NO_TURN_STATE: SessionTurnState = { running: false, since: null, liveDetachedChildren: 0 };

/** {@link AppState.turnBySession}'s one sanctioned reader: a missing entry reads as
 * {@link NO_TURN_STATE} rather than `undefined`, so every caller gets a total, honest default
 * instead of re-deriving the same `?? fallback` at each call site. */
export function sessionTurnState(turnBySession: ReadonlyMap<SessionId, SessionTurnState>, session: SessionId): SessionTurnState {
  return turnBySession.get(session) ?? NO_TURN_STATE;
}

/** Task 15/16's own multi-step chains -- `crates/tui/src/app.rs`'s `PendingIntent` enum, ported
 * (`app.rs:152-177`; the coordinator's own codegraph excerpt). Unlike the Rust source, this port
 * spells out EVERY step a chain waits on as its own variant (mirroring `runtime/entry.ts`'s own
 * `awaiting_*` states) rather than reusing one "the next reply resumes here" catch-all -- so a
 * reply that does not match the step currently awaited is a defensive no-op, the same discipline
 * `entry.ts`'s `advance` already uses, rather than a routing table that has to remember which
 * response variant belongs to which intent. `ContinueFromList` is not ported: this client's
 * entry sequence (`runtime/entry.ts`) already does the `--continue` walk once, unconditionally,
 * as its OWN state machine -- a second one here would duplicate it. */
export type PendingIntent =
  | { readonly kind: "awaiting_unsubscribe_for_resume"; readonly target: SessionId }
  | { readonly kind: "awaiting_unsubscribe_for_create"; readonly model: string; readonly isModelSwitch: boolean }
  | { readonly kind: "awaiting_resume"; readonly fromSeq: Seq }
  | { readonly kind: "awaiting_create"; readonly isModelSwitch: boolean }
  | { readonly kind: "awaiting_subscribe"; readonly fromSeq: Seq }
  /** Task 16's reattach step 1 (spec §4.5 item 5): unlike `awaiting_resume` above, this does
   * NOT install a fresh session (`installSessionForSwitch`) -- reattaching to the SAME session
   * after a transport drop must preserve chat/turn/approvals exactly, never reset them the way
   * switching sessions does. */
  | { readonly kind: "awaiting_reattach_resume" }
  | { readonly kind: "awaiting_reattach_subscribe" }
  | { readonly kind: "awaiting_close" }
  | { readonly kind: "awaiting_refresh_sessions" }
  /** gui.md §8 item 8's own in-flight step: a `session/delete` sent from the `delete_session`
   * case occupies the SAME ordinary slot every other `PendingIntent` does (Global Constraint 7)
   * -- refused, never queued, when the slot is already busy, exactly like `awaiting_close`'s own
   * stance. `target` is carried here (not re-derived from the reply, which names only `session`/
   * `seq`) so {@link advanceIntent}'s `awaiting_delete` arm can tell whether the hidden session
   * was the one on screen without a second lookup. */
  | { readonly kind: "awaiting_delete"; readonly target: SessionId }
  /** Paste-to-attach's own in-flight step (gui.md §8 item 7, batch G2; widened to N queued
   * images by the 2026-09-19 multi-image batch): a `blob/put` sent from the `paste_image` case
   * occupies the SAME ordinary slot every other `PendingIntent` does -- no new bypass (Global
   * Constraint 7) -- so a session switch/new/close attempted mid-upload is refused by {@link
   * isOrdinarySlotBusy} exactly like it would be mid-`turn/submit`. `localId` names WHICH entry
   * of `AppState.pendingAttachments` this specific `blob/put` is for -- the array is the one
   * source of truth for that entry's own mime/width/height (and, while still queued, its
   * base64), so this intent no longer duplicates them the way the single-slot batch's own
   * `mime`/`width`/`height` fields did; `advanceBlobPut` (`runtime/reducer.ts`) is what reads
   * `localId` back out of the array on the `blob_stored` reply, matching by IDENTITY rather than
   * by position (a discard, or another queued upload finishing first, could otherwise reorder
   * the array out from under a positional match). */
  | { readonly kind: "awaiting_blob_put"; readonly localId: number }
  /** Task 11's own in-flight step (diffs.md §5.2/§6.3): a `turn/diff` sent from the
   * `fetch_turn_diff` case occupies the SAME ordinary slot every other `PendingIntent` does --
   * no new bypass (Global Constraint 7 of diffs-plan.md restates web-client.md §4.3's ruling:
   * a diff fetch cannot deadlock the way an approval can, so it is not one of the three methods
   * that bypass the slot). `session`/`turn` name which of `state.diffs`'s entries this reply
   * resolves -- carried here rather than re-derived from the reply, since an error reply may
   * carry no `session`/`turn` at all (a bare transport-level `RpcError`). */
  | { readonly kind: "awaiting_turn_diff"; readonly session: SessionId; readonly turn: TurnId }
  /** The `/compact` command's own in-flight step (compaction.md §6.4, §9.1 item 2,
   * compaction-plan.md Task 12): a `turn/compact` sent from the `compact` case occupies the SAME
   * ordinary slot every other `PendingIntent` does -- no new bypass (Global Constraint 7: §6.4
   * rules `turn/compact` is NOT one of the three control methods, so it deferred-and-ordinary
   * like any other request is exactly right, not a shortcut). No extra fields: unlike
   * `awaiting_turn_diff`, the reply carries everything this reducer needs (`Response::Compacted`
   * names the session itself), so there is nothing to remember between the request and its
   * reply. */
  | { readonly kind: "awaiting_compact" }
  /** The mode chip's own in-flight step (permission-modes-plan.md Task 9, permission-modes.md
   * §6.1/§6.2/§12.1): a `session/setMode` sent from the `set_mode` case occupies the SAME
   * ordinary slot every other `PendingIntent` does -- no new bypass (Global Constraint 4 of
   * permission-modes-plan.md: `session/setMode` performs no IO beyond the append every method
   * already performs, and `methods.ts`'s own bucketing doc states the reason it is `SLOT_BOUND`
   * rather than `CONTROL` -- nothing on the server blocks waiting for a client's answer). No
   * extra fields, mirroring `awaiting_compact`'s own shape rather than `awaiting_turn_diff`'s:
   * `Response::ModeSet` names everything this reducer needs (`mode`, the target just requested,
   * and `pending`), so there is nothing to remember between the request and its reply. */
  | { readonly kind: "awaiting_set_mode" }
  /** The composer's own `/` menu's first-open-per-open fetch (skills.md §10.2, skills-plan.md
   * Task 16): a `skill/list` sent from the `open_skill_menu` case occupies the SAME ordinary
   * slot every other `PendingIntent` does -- no new bypass (Global Constraint 7: skills.md
   * §10.2 buckets `skill/list` `SLOT_BOUND`, not `CONTROL`, for the identical "no deadlock shape"
   * reasoning `turn/diff`/`turn/compact` already state). No extra fields: the reply names
   * everything this reducer needs, mirroring `awaiting_compact`'s own shape rather than
   * `awaiting_turn_diff`'s (which has to remember which `(session, turn)` it was asked about --
   * `skill/list` takes no such correlating argument beyond the session already implied by
   * `entry.kind === "ready"`). */
  | { readonly kind: "awaiting_skills" }
  /** The Settings sheet's "Web search" key row's own in-flight step (docs/design/websearch.md): a
   * `websearch/key` sent from the `websearch_key` case occupies the SAME ordinary slot every
   * other `PendingIntent` does -- no new bypass (Global Constraint 7: `runtime/methods.ts` buckets
   * `websearch/key` `SLOT_BOUND`, not `CONTROL`, since the daemon answers `status`/`set`/`clear`
   * synchronously and nothing on the server blocks waiting for a client). No fields, and
   * deliberately none that could hold a key: the reply (`Response::WebsearchKey`) names everything
   * this reducer needs, and a `set`'s key lives in the request alone -- see
   * `runtime/webSearchKey.ts`'s own header. */
  | { readonly kind: "awaiting_websearch_key" }
  /** The Settings sheet's "MCP servers" group's own in-flight step (the MCP-in-Settings spec,
   * 2026-10-05): an `mcp/servers` sent from the `mcp_servers` case occupies the SAME ordinary slot
   * every other `PendingIntent` does -- no new bypass (Global Constraint 7: `runtime/methods.ts`
   * buckets `mcp/servers` `SLOT_BOUND`, not `CONTROL`, since the daemon answers `list`/`save`/
   * `remove` synchronously and nothing on the server blocks waiting for a client). No fields, and
   * deliberately none that could hold a secret: the reply (`Response::McpServers`) is the whole
   * roster again and names everything this reducer needs, and a `save`'s env and header values live
   * in the request alone -- see `runtime/mcpServers.ts`'s own header. */
  | { readonly kind: "awaiting_mcp_servers" }
  /** The Settings sheet's "Remembered approvals" section's own in-flight step (the T2b brief,
   * 2026-10-06): an `approval/remembered` sent from the `remembered_approvals` case occupies the SAME
   * ordinary slot every other `PendingIntent` does -- no new bypass (Global Constraint 7:
   * `runtime/methods.ts` buckets `approval/remembered` `SLOT_BOUND`, not `CONTROL`, since the daemon
   * answers `list`/`remove` synchronously and nothing on the server blocks waiting for a client). No
   * fields: the reply (`Response::RememberedApprovals`) is the whole list again and names everything
   * this reducer needs, and a `remove`'s opaque `id` lives in the request alone. */
  | { readonly kind: "awaiting_remembered_approvals" }
  /** The fork and rewind's first step (the T1c brief, 2026-10-06): a `session/fork` sent from the
   * `fork_session` case occupies the SAME ordinary slot every other `PendingIntent` does -- no new
   * bypass (Global Constraint 7: `runtime/methods.ts` buckets `session/fork` `SLOT_BOUND`; the daemon
   * answers it before it returns and nothing on the server waits on a client). `source` is the
   * session forked and `restoring` whether the files were to be put back (a rewind) -- both read by
   * the failure path, which says a different thing for each and puts it in the dialog for a rewind
   * and in the transcript for a plain fork. `draft` is the text of the message the fork is cut before
   * (`humanTextOfTurn`, read at request time because the new session's transcript will not hold it),
   * or `null` for a whole-conversation fork. */
  | { readonly kind: "awaiting_fork"; readonly source: SessionId; readonly restoring: boolean; readonly draft: string | null }
  /** The fork's second step: the new session exists and is in the roster, and the one on screen is
   * being unsubscribed so the fork can be installed and subscribed -- `awaiting_unsubscribe_for_create`'s
   * own shape, with the summary the daemon answered carried here instead of a model name. The fork was
   * made FIRST, while the source stayed subscribed: a fork the daemon refuses must not have cost the
   * person their live transcript. */
  | { readonly kind: "awaiting_unsubscribe_for_fork"; readonly summary: SessionSummary }
  /** An Undo or Redo on a fork's restore banner: `workspace/undoRestore` on the ordinary slot, the
   * same stance as every request above (`runtime/methods.ts`). `fork` names the banner the reply
   * belongs to -- the reply names the restored files, not the session the person is looking at. */
  | { readonly kind: "awaiting_undo_restore"; readonly fork: SessionId }
  /** The `Session log ⤓` export loop's own in-flight step (observability.md §4.7,
   * observability-plan.md Task 5): a `log/events` sent from the `export_session_log` case, or
   * from this SAME case advancing itself one page at a time, occupies the SAME ordinary slot
   * every other `PendingIntent` does -- no new bypass (Global Constraint 7: nothing on the
   * server blocks waiting for a client to ask for a log page, so `log/events` is bucketed
   * `SLOT_BOUND`, not `CONTROL`, the identical reasoning `turn/diff`/`turn/compact` already
   * state -- `runtime/methods.ts`'s own re-bucketing comment). Unlike `awaiting_turn_diff`
   * (whose result lives in `AppState.diffs`), the accumulator lives HERE, in the intent itself
   * -- `crates/tui/src/app.rs`'s own `ExportState`, ported: `session`/`fromSeq` rebuild the next
   * page's request, `buffer` is the JSONL text folded so far (held entirely in memory until the
   * loop ends, the SAME inherited cost `app.rs:180-197`'s own doc names and observability.md
   * §4.7 records rather than fixes), `count` is the running event count, `page` is the 1-based
   * page number `SessionLogState`'s own `busy` status reads, and `pageLimit` is the page size
   * this loop was started with (`LOG_EXPORT_PAGE_SIZE`, `constants.ts`) -- carried on the intent
   * rather than re-read from the constant on every page, the same "the constant seeds it, the
   * intent carries it forward" shape `ExportState.page_limit`'s own doc states. */
  | {
      readonly kind: "awaiting_log_export";
      readonly session: SessionId;
      readonly fromSeq: Seq;
      readonly buffer: string;
      readonly count: number;
      readonly page: number;
      readonly pageLimit: number;
    }
  | { readonly kind: "reading_context"; readonly session: SessionId; readonly seq: Seq;
      readonly fromSeq: Seq; readonly events: readonly Event[] };

/** The composer's own `/` menu's data (skills.md §7.2, §10.2, skills-plan.md Task 16): the last
 * `skill/list` reply for the ACTIVE session, verbatim -- `null` before the menu has ever been
 * opened for this session (Global Constraint 10: no fabricated "zero skills" placeholder). Reset
 * to `null` on a session switch ({@link installSessionForSwitch}), for the identical reason
 * {@link AppState.todos}/{@link AppState.tokens} already are: a stale catalog from a session no
 * longer on screen must not populate the new one's menu. */
export interface SkillsCatalog {
  readonly listed: readonly SkillView[];
  readonly skipped: readonly SkillSkippedView[];
  readonly roots: readonly ScannedRootView[];
  readonly catalogDigestAtSessionStart: string | null;
  readonly catalogDigestNow: string;
}

/** The six-state session status vocabulary (spec §6.2, gui.md §4.4; t3code's
 * `Sidebar.logic.ts:475-499`, the precedent this port keeps verbatim down to the resolution
 * order -- t3code's own comment: "the ordering is the design"). `monitoring` was deliberately
 * left out through web-client.md §6.2/§9's own text -- *"nothing in this harness backgrounds a
 * session"* -- and that sentence is reversed by concurrent-turns-plan.md Task 10
 * (concurrent-turns.md §9.1 item 2): background children now exist, so t3code's sixth state is
 * restored with its ORIGINAL meaning (`Sidebar.logic.ts:462-468`), not invented fresh. It reads
 * true for a session with no turn of its own running whose only observed activity is a still-open
 * detached child (`AppState.turnBySession`'s `liveDetachedChildren`) -- `working` still wins if a
 * turn genuinely is running, per t3code's own `:486-487` comment, restated in
 * `docs/design/web-client.md` §6.2: "a failed session outranks lingering background liveness."
 * The resolution order stays t3code's, unchanged in every other position, `monitoring` slotted in
 * where that comment puts it -- immediately above `ready`, below `failed`:
 * approval -> input -> working -> failed -> monitoring -> ready.
 *
 * Applies in FULL only to the ACTIVE session -- `approval`/`input`/`failed` read
 * `state.approvals`/`state.chat`/`state.lastTurnEndReason`, none of which are session-keyed
 * (web-client.md §6.2's own ruling stands for those three: a badge built from data belonging to
 * a DIFFERENT session would be exactly the invented fact Global Constraint 10 refuses). `working`
 * and `monitoring` are the two states this task's own per-session map (`AppState.turnBySession`)
 * makes honestly derivable for ANY session this client has data for, active or not -- see
 * {@link sessionStatusFor} for that reduced, any-session form, and `ui/Sidebar.tsx` (Task 11) for
 * where it is actually rendered. */
export type SessionStatus = "approval" | "input" | "working" | "failed" | "monitoring" | "ready";

type LocalBody<M extends "turn/compare" | "models/warm"> = Omit<Extract<ClientMessage, { method: M }>, "jsonrpc" | "id">;
export type SearchMatch = [SessionId, string, string];
export interface SessionSearch {
  readonly query: string;
  readonly pending: RequestBody | null;
  readonly remaining: readonly SessionId[];
  readonly matches: readonly SearchMatch[];
  readonly failed: boolean;
}
export interface EditPreview {
  readonly pending: RequestBody | null;
  readonly path: string | null;
  readonly diff: Extract<Response, {type: "turn_diff"}> | null;
  readonly error: string | null;
}

function searchPage(query: string, sessions: readonly SessionId[], matches: readonly SearchMatch[]): SessionSearch {
  // Page at the server limit so a long history cannot monopolize dispatch.
  return {
    query, matches, failed: false, remaining: sessions.slice(100),
    pending: sessions.length ? { method: "session/search", params: { query, sessions: sessions.slice(0, 100) } } : null,
  };
}

export type LocalRequest = LocalBody<"turn/compare"> | LocalBody<"models/warm">;
type LocalOperation<T extends LocalRequest> = {
  readonly params: T["params"];
  readonly pending: boolean;
  readonly message: string;
};

export interface TeamHistory {
  readonly revision: number;
  readonly pending: RequestBody | null;
  readonly runs: readonly TeamRunView[];
  readonly next: number | null;
  readonly before: number | null;
  readonly error: string | null;
}

export interface AppState {
  readonly goal: {
    session: SessionId;
    view: GoalView | null;
    pending: { method: "goal/control"; params: { session: SessionId; action: GoalAction } } | null;
    error: string | null;
  } | null;
  readonly goalSignal: { session: SessionId; turn: TurnId; seq: Seq } | null;
  readonly teamHistory: TeamHistory | null;
  readonly inspected: { seq: Seq; view: RequestContext | null; error?: string } | null;
  readonly sessionSearch: SessionSearch | null;
  readonly teamMode: TeamMode | null;
  readonly teamLimits: TeamLimits | null;
  readonly teamModePending: RequestBody | null;
  readonly teamModeError: string | null;
  readonly teamActivity: (Extract<TurnProgress, { kind: "team" }> & { session: SessionId; turn: TurnId }) | null;
  readonly editPreview: EditPreview | null;
  readonly warmth: (LocalOperation<Extract<LocalRequest, {method:"models/warm"}>> & { readonly warmed: boolean }) | null;
  readonly comparison: (LocalOperation<Extract<LocalRequest, {method:"turn/compare"}>> & {
    readonly caught: boolean;
    readonly before: string;
    readonly after: string;
  }) | null;
  readonly connection: ConnectionStatus;
  readonly appliedCount: number;
  /** The handshake's own payload -- capabilities and the workspace root -- set once, on the
   * first `connected` event (Task 9's supervisor plumbs this through; see this task's
   * completion report for the small necessary widening of `SupervisorDeps`). `null` until then,
   * and also `null` for the whole lifetime of a tab that never had a usable secret
   * (`main.tsx`'s own `secret === null` branch never constructs a `Supervisor` at all). */
  readonly connected: Connected | null;
  /** The entry sequence's own state machine (`runtime/entry.ts`), driven by `connected`/
   * `rpc_reply` events. */
  readonly entry: EntryState;
  /** Whether a `turn/submit` currently occupies the slot -- the single ordinary request
   * `entry.kind === "ready"` reachable client code sends this batch (Constraint 5's
   * slot-bound set stays nine; T14 adds steer/interrupt as CONTROL methods, which bypass this
   * flag entirely per Constraint 7). */
  readonly turn: TurnState;
  /** The chat projection (Task 11) -- mutated in place by `ChatLog`'s own three sanctioned
   * mutations; the object identity changes only via a fresh `ChatLog` (never reachable in this
   * batch: a session switch is Task 15's sidebar). Kept as a *class instance* rather than a
   * plain object so `push_event`'s reverse-scan mutations stay exactly as cheap and exactly as
   * easy to diff against `chat.rs` as the module doc promises -- `appliedCount`'s own increment
   * is what tells `useSyncExternalStore` a new snapshot exists despite `chat`'s reference being
   * unchanged (see `ui/useStore.ts`; a wrapper object `{ chat, appliedCount }` would already
   * change reference every dispatch, but `AppState` itself is rebuilt every dispatch already, so
   * this is not a special case). */
  readonly chat: ChatLog;
  /** The trace tab's own projection (observability-plan.md Task 5, observability.md §4.1) --
   * mirrors `chat`'s own shape and lifecycle exactly: a *class instance*, mutated in place by
   * `TraceLog.pushEvent` (never reassigned inside `stream_event`), with `appliedCount`'s own
   * increment -- not `trace`'s own reference changing -- telling `useSyncExternalStore` a fresh
   * snapshot exists (`chat`'s own doc, restated here rather than re-derived). A fresh `TraceLog`
   * is only ever constructed at the two sites `new ChatLog()` already is
   * ({@link initialState}, {@link installSessionForSwitch}), for the identical stale-reading
   * reason: a trace from the session just left must not paint the new one's timeline. */
  readonly trace: TraceLog;
  /** The highest `Seq` this client has applied -- `data-seq-high`'s source of truth. `null`
   * before any event has arrived (rendered as `"0"`, matching the honest "nothing has happened
   * yet" default every other static placeholder in `ui/App.tsx` uses). */
  readonly seqHigh: number | null;
  /** Task 13's own queue (`crates/tui/src/screens/session.rs:67`'s `Vec<PendingApproval>`,
   * front-first) filtered by the active session before rendering or answering. */
  readonly approvals: ApprovalQueue;
  /** `crates/tui/src/app.rs`'s `answered_approvals`: the decision sent for each approval this
   * client has already answered, retired when the matching acknowledgement arrives.
   * Only the journal decision is displayed on the tool card. A plain
   * array (Global Constraint 9), scanned linearly -- it holds at most a couple of entries at
   * once, the same shape `client.rs`'s own control list keeps for the same reason. */
  readonly answeredApprovals: readonly (readonly [ApprovalId, ApprovalDecision, SessionId])[];
  /** The `ask_user` questions the server is waiting on, oldest first (the ask_user spec,
   * 2026-10-06; `runtime/questions.ts`). The approval queue's sibling, and kept whole across a
   * session switch for the same reason: a question for a session the human is not looking at is
   * still outstanding, so the READERS filter ({@link questionsForActiveSession}) and nothing is
   * dropped. UNLIKE an approval, an entry leaves only when `question/resolved` arrives -- the card
   * stays up through the round trip of its own answer, `sending`, so a refusal has somewhere to
   * show. Cleared by transport loss: the server re-sends a pending request to a client that
   * reconnects, so a card that could not be answered meanwhile is better gone than stale. */
  readonly questions: QuestionQueue;
  /** Task 14's own queue slot (`App::queued_submit`, `app.rs:738-784`): the ONE line waiting for
   * the ordinary slot to free, already echoed at queue time. `null` when nothing is queued --
   * spec §8.2's own ruling, "the queue is visible or it does not exist," applied to this field
   * too: a `null` here must always agree with there being no `pending` echo still waiting on a
   * queued (as opposed to in-flight) submit. */
  /** The session this client has put a `turn/submit` on the wire for and has not yet seen a
   * `turn_started`/`turn_ended` for -- {@link turnIsRunningFor}'s third term, and the whole of
   * what closes the acceptance gap concurrent-turns-plan.md Task 6 opened (see
   * {@link awaitingTurnStartAfter}'s own doc for the mechanism and the three symptoms). `null`
   * whenever no submit of this client's own is outstanding, which is the ordinary state. */
  readonly awaitingTurnStart: SessionId | null;
  readonly queuedSubmit: string | null;
  /** UI fix-up (2026-09-03, items 1+2 of the same batch, one root cause): the ONE draft a
   * `submit_turn` arrived with before it was safe to act on it -- either `entry.kind` was not
   * yet `"ready"` (no session known at all: item 2's defect, a submit silently swallowed while
   * the entry sequence was still in flight, with nothing ever retrying it), or it WAS `"ready"`
   * but this client's own subscription had not yet delivered the backlog that existed at the
   * moment the session became known -- the session's own opening `Preamble`/`session_start` row
   * foremost among it (item 1's defect: {@link ChatLog.pushPendingEcho} appends at the log's
   * TAIL unconditionally, so an echo pushed into that window lands ahead of a `session_start`
   * that has not arrived yet, even though it happened first on the server). `null` whenever
   * nothing is deferred. UNLIKE {@link queuedSubmit}, no echo is pushed at queue time -- pushing
   * one here is exactly the bug being fixed, since the chat log has nowhere safe to put it yet
   * ({@link sessionCaughtUpToReady}'s own doc). {@link flushQueuedBeforeReady} is the one place
   * that both pushes the (now-safe) echo and clears this field. */
  readonly queuedBeforeReady: string | null;
  /** `App::steers_in_flight` (`app.rs:982`): the text of every `turn/steer` sent whose CONTROL
   * reply has not yet landed, oldest first -- a control reply carries no correlation to which
   * text it was answering, so this is what lets a rejected steer fail the RIGHT pending echo
   * (`fail_pending_echo_matching`, matched by text, never "oldest") rather than the running
   * turn's own, older submit. */
  readonly steersInFlight: readonly string[];
  /** Transient until the subscribed session's terminal event, never a transcript line. */
  readonly stopping: SessionId | null;
  /** F9 fix (design, adversarial review 2026-08-29), SPLIT BY SESSION by concurrent-turns-
   * plan.md Task 10 (concurrent-turns.md §9.1 item 1): whether a turn is ACTUALLY running on
   * EACH session this client has data for, per the event stream's own `TurnStarted`/`TurnEnded`
   * journal frames -- `true` between the two, regardless of which CLIENT started it. Before F9,
   * `data-turn` and every steer/interrupt decision were derived from `turn` alone (this client's
   * own slot occupancy), which diverges the instant another connected tab starts a turn on the
   * same session (fan-out). F9's own fix collapsed the honest fact into ONE global flag -- which
   * was accurate only because this client has only ever subscribed to one session at a time
   * (web-client.md §6.2), so `installSessionForSwitch` could blank it on every switch and be
   * right again the instant the new session's replay caught up. Now that N sessions can each
   * have a live turn (concurrent-turns.md §2), that single flag would either lose the session
   * just switched away from (blanked to `false`, a LIE if its turn is still genuinely running)
   * or bleed a stale reading from a different one -- so the fact is keyed by session instead.
   * Entries are never cleared by {@link installSessionForSwitch}: a session left on screen keeps
   * showing its LAST KNOWN state (this file's own "honesty over freshness" precedent -- it
   * self-heals the next time this client re-subscribes and replays, never on a timer), and the
   * entry for the session switched INTO is overwritten as its own replay streams back through
   * `stream_event`, exactly like the single flag used to be, just addressed by session now. A
   * session this client has never subscribed to has no entry at all -- `session/list`'s own
   * `SessionSummary` carries no running-turn field to fall back to (checked against
   * `wire/generated/SessionSummary.ts`), so there is nothing honest to show for it; see
   * {@link sessionTurnState}'s own default. `turnIsRunning`/{@link turnIsRunningFor} below are
   * the single sources of truth every caller should read instead of `turn` directly -- they OR
   * this map's `running` bit with `turn === "running"` so THIS client's own optimistic local
   * echo (set the instant ITS OWN submit is dispatched, before any journal event could possibly
   * have streamed back) keeps working exactly as before. */
  readonly turnBySession: ReadonlyMap<SessionId, SessionTurnState>;
  /** Task 15's own sidebar source of truth: the last `session/list` reply's rows, sorted
   * (`sortSessions` below, `overlay.rs:53-59` ported: open sessions newest-first by
   * `updated_at`, closed sessions after them, also newest-first). Populated by the entry
   * sequence's own first fetch AND by every `awaiting_refresh_sessions` step thereafter (a
   * close, a "show hidden" toggle, or -- since gui.md §8 item 8's UI half -- a delete) --
   * never invented client-side (Constraint 10: rows render only what `SessionSummary` states).
   * A delete's own reply also updates this array directly, optimistically, ahead of the next
   * refresh ({@link advanceIntent}'s `awaiting_delete` arm; `applySessionHidden`). Empty before
   * the first reply ever lands. */
  readonly sessions: readonly SessionSummary[];
  /** gui.md §8 item 8's own "show hidden" toggle: the `HiddenFilter` every `session/list` this
   * reducer sends now carries, so a session hidden via `session/delete` stays reachable without
   * a second, differently-shaped request type. `"exclude"` is the default (the ordinary sidebar
   * never shows a hidden row unless asked) -- flipped to `"include"` by `toggle_hidden_sessions`
   * and back by the same action, and read by every `session/list` this file sends (the entry
   * sequence's own bootstrap fetch, `runtime/entry.ts`, stays hardcoded `"exclude"`: toggling is
   * a mid-session preference, not a cold-start default worth threading through the handshake). */
  readonly sessionListFilter: HiddenFilter;
  /** Task 15/16's own multi-step chain in progress, if any -- `null` whenever the ordinary slot
   * is free of a switch/new/model/close/reattach step (it may still be occupied by `turn/submit`,
   * tracked separately by {@link AppState.turn}; Global Constraint 7 guarantees the two are
   * never both non-idle at once, since both occupy the SAME slot). */
  readonly pendingIntent: PendingIntent | null;
  /** Stashed the instant a `/model` switch's chain actually starts, consumed by the
   * `awaiting_create` step to push the "this is a new session" notice into the fresh transcript
   * (Global Constraint 4) -- `App::model_switch`, ported (`app.rs:869`'s own comment: "consumed
   * by the `SessionCreated` arm"). `null` for a plain `/new`/sidebar-new chain, which carries no
   * such notice. */
  readonly modelSwitch: string | null;
  /** The active session's last terminal event, reset on session changes. */
  readonly lastTurnEndReason: TurnEndReason | null;
  /** Submission error or unrecoverable provider failure, cleared on the next turn. */
  readonly lastRequestFailed: boolean;
  /** Task 15's own token accumulation (`app.rs:1002-1003`, ported): `input += input + cache_read
   * + cache_write`, `output += output`, folded from every `metric { metric: "tokens" }` journal
   * event on the active session. `null` until the first sample -- Global Constraint 10's "no
   * fabricated number": a `0` would claim a fact ("zero tokens spent") this client does not yet
   * know, whereas `null` honestly says "no sample yet." Reset to `null` on a session switch, for
   * the same reason the turn-outcome fields above are. Deliberately never rendered in the
   * transcript (`token_metrics_accumulate_and_do_not_render_in_chat`, `app.rs:2585`, ported) --
   * the context ring's tooltip (`ui/ring.ts`'s `ringTitle`) and the Trace tab's stats line
   * (`ui/TraceStats.tsx`) are where these numbers may surface. */
  readonly tokens: { readonly input: number; readonly output: number } | null;
  /** The LATEST `MetricSample::Tokens` sample seen for the ACTIVE session -- distinct from
   * {@link tokens}, which is the running FOLD across every sample the session has ever produced.
   * Added for `ui-product-pass.md`'s heat gauge (`ui/heat.ts`'s `HeatInput.bodyTokens`, wired by
   * `ui/App.tsx`): the gauge wants "how big is the live context body right now," and the fold
   * instead answers "how many tokens has this session spent lifetime-to-date, cache hits counted
   * every single time" -- a strictly larger, ever-growing number that would peg the gauge at 100%
   * within a few turns of any budget arriving on the wire.
   *
   * `input`/`output`/`cache_read`/`cache_write` are the sample's own four fields
   * (`wire/generated/MetricSample.ts`'s `"tokens"` variant), carried verbatim -- no accumulation,
   * no derived arithmetic here; `ui/App.tsx` is where a sum becomes the gauge's `bodyTokens` (see
   * its own comment for the exact sum and how it compares to `crates/core/src/compaction.rs`'s
   * own `body_tokens`). `null` before the first sample lands on this session, matching every
   * other honest-absence field in this interface (Global Constraint 10). Reset to `null` on a
   * session switch, for the same reason {@link tokens} is ({@link installSessionForSwitch}), and
   * -- UNLIKE {@link tokens}, which folds any `"tokens"` metric regardless of which session it
   * names -- gated to the ACTIVE session the same way {@link todos} is: a stray fan-out sample
   * naming a session this tab does not have open must not paint this tab's gauge with a number
   * that belongs to a session no one is looking at. */
  readonly latestTokens: { readonly input: number; readonly output: number; readonly cache_read: number; readonly cache_write: number } | null;
  /** Paste-to-attach's staging list (gui.md §8 item 7, batch G2; widened from a single slot to
   * an ORDERED LIST of up to {@link MAX_PENDING_ATTACHMENTS} by the 2026-09-19 multi-image
   * batch), in paste/drop/pick order -- every image staged for the next ordinary `submit_turn`,
   * each `"uploading"` until its own `blob/put` reply confirms it `"staged"` with a real hash
   * (`PendingAttachment`'s own doc). Empty array, never `null`, when nothing is staged (this
   * batch's own choice: an empty list IS the honest-absence value, so there is no second
   * null/empty distinction to keep in sync -- unlike the single-slot batch's `ChatImage | null`).
   * A paste/drop/pick past the cap is refused outright with a notice (`paste_image`'s own Refusal
   * 4) rather than replacing anything -- the single-slot batch's "replace... with a notice" rule
   * does not carry over, since there is no longer only one slot to replace. Consumed (reset to
   * `[]`) the instant an ordinary submit actually sends it -- ALL of it, uploading entries
   * included (`submit_turn`'s branch 4's own doc explains why that is a deliberate widening, not
   * an oversight) -- never by a mid-turn steer or a queued line, which stay text-only, unchanged
   * from the single-slot batch (a scope decision, not a protocol limit: nothing in
   * `ContentBlock`/`turn/steer`'s params rules an image out, it is simply not this batch's job
   * either). */
  readonly pendingAttachments: readonly PendingAttachment[];
  /** The next `PendingAttachment.localId` this reducer will mint (`paste_image`'s own case) --
   * a plain monotonic counter, not derived from `pendingAttachments.length` (which shrinks on
   * removal and would then reissue a stale id) or from a hash (an `"uploading"` entry has none
   * yet). Reset to 0 alongside `pendingAttachments` on a session switch
   * (`installSessionForSwitch`) -- an id only ever needs to be unique WITHIN one session's own
   * staged list, never across sessions. */
  readonly nextAttachmentLocalId: number;
  /** Resolved `GET /blob/{hash}` object URLs, keyed by hash (`runtime/blobs.ts` owns the actual
   * fetch; this map is just where its result lands so `ui/Transcript.tsx` can read it through
   * the store with no IO of its own, Global Constraint 20). Never entered directly by the pure
   * reducer -- only by the `blob_fetched` event `runtime/effects.ts` dispatches once the promise
   * `fetch_blob` started actually resolves. */
  readonly blobObjectUrls: ReadonlyMap<BlobHash, string>;
  /** Every hash this client has ever asked `runtime/blobs.ts` to fetch, whether that fetch has
   * resolved yet, failed, or is still in flight -- the reducer's own dedup key, checked BEFORE
   * emitting a `fetch_blob` effect for a hash the chat projection just introduced, so the same
   * image streaming back twice (the pending echo, then its own confirming `UserMessage`) or two
   * different messages sharing a hash (content-addressed dedup, spec's own point of the scheme)
   * never issues a second request. A permanent record, never removed -- a hash that failed once
   * stays failed rather than being retried forever, the same "resolve once" shape
   * `answeredApprovals` already uses for a different bookkeeping problem. */
  readonly blobsRequested: ReadonlySet<BlobHash>;
  /** Whether this tab's own compiled `VITE_BUILD_ID` differs from the daemon's reported
   * `Connected.buildId` (maintainer ruling 2026-08-30, `runtime/supervisor.ts`'s `checkBuildId`)
   * -- drives `ui/BuildStampBanner.tsx`'s persistent, non-fatal "a newer version is available"
   * notice. Sticky once `true`: nothing in this batch ever flips it back to `false` (a page
   * reload is the only way to clear it, matching the banner's own "reload" call to action) --
   * mirroring `lastRequestFailed`'s own "reset only on the next relevant event" shape would be
   * the wrong precedent here, since there is no "next successful build-id check" that would
   * make sense to reset it on. */
  readonly buildStampStale: boolean;
  /** Task 11's own `(session, turn)`-keyed `turn/diff` store (diffs.md §6.3, `runtime/diffs.ts`).
   * Absent for a turn no one has fetched yet; permanent once an entry lands, exactly like
   * {@link blobsRequested} -- a `loading`/`loaded`/`no_snapshot` state is never removed except
   * by {@link applyTransportLoss} reverting a stuck `loading` entry back to absent so a later
   * fetch is free to retry. Never reset on a session switch: the key already carries the
   * session, so a different session's entries can never collide with it. */
  readonly diffs: ReadonlyMap<string, DiffFetchState>;
  /** todo-plan.md Task 7 (docs/design/todo.md §6.2): the newest accepted todo list for the
   * ACTIVE session, derived from the event stream the same way {@link AppState.tokens} is --
   * the newest `JournalEvent::TodoUpdated` mirror this reducer has seen, and nothing else.
   * `null` before the first mirror ever arrives, and `null` again the instant a different
   * session is installed ({@link installSessionForSwitch}), because a stale plan from a session
   * no longer on screen must not paint the new one's panel (the same reasoning
   * {@link AppState.lastTurnEndReason}'s own doc gives for the identical reset). No fetch, no
   * request, no method -- there is none to call (todo.md §6.1): this field exists purely to
   * mirror the log, exactly like {@link AppState.tokens}. `ui/TodoPanel.tsx` is the one place
   * this drives a render decision. */
  readonly todos: readonly TodoItem[] | null;
  /** The active session's standing permission posture (permission-modes-plan.md Task 9,
   * permission-modes.md §5.3/§12.1's own ruling P13): a FOLD, not a round-trip the UI trusts --
   * seeded from `SessionSummary.mode` the instant a session becomes known (the entry sequence's
   * own bootstrap AND {@link installSessionForSwitch}'s switch/new/resume chain), then advanced
   * by `JournalEvent::PermissionModeChanged` off the stream this client is already subscribed to,
   * exactly the "pure client-side fold" shape observability.md already established
   * (`AppState.todos`'s own doc, restated here for the identical reason). `null` before a
   * session's own mode is known at all (Ruling P7: `Response::SessionCreated`/`SessionResumed`
   * always carry `Some`, so this is `null` only in the brief window before either lands) --
   * {@link ModeChip} renders NOTHING for `null`, never a guessed `"ask"` (Global Constraint 10,
   * this task's own "Tests first" item 3). Per §5.3's fold rule, this value only ever advances on
   * a `PermissionModeChanged { pending: false }` -- a `pending: true` change leaves it UNCHANGED
   * ({@link modePendingTo} is where that outstanding request's own target lives instead). Reset
   * on a session switch ({@link installSessionForSwitch}), the same reason {@link todos}/
   * {@link tokens} already are: a stale mode from the session just left must not paint the new
   * one's chip. */
  readonly mode: PermissionMode | null;
  /** The target of an outstanding `PermissionModeChanged { pending: true }` on the active
   * session -- `null` whenever nothing is pending. Set either by this client's OWN
   * `awaiting_set_mode` reply (`Response::ModeSet { pending: true }`) or by the SAME fold
   * `stream_event` runs for {@link mode} (so another client's mid-turn change shows here too,
   * permission-modes.md §7.1) -- cleared the instant the turn-start capture's matching
   * `{ pending: false }` twin arrives, the same instant {@link mode} itself advances to it. Never
   * re-derived from {@link mode}: the two are deliberately separate fields because the fold rule
   * is "unchanged if pending" for `mode` while THIS field is exactly the thing that changed.
   * `ui/ModeChip.tsx`'s own `"<mode> · next turn"` label (Global Constraint 22) is the one reader.
   * Reset to `null` on a session switch, alongside {@link mode}. */
  readonly modePendingTo: PermissionMode | null;
  /** skills-plan.md Task 16 (skills.md §7.2, §10.2): the last `skill/list` reply for the ACTIVE
   * session -- see {@link SkillsCatalog}'s own doc for the `null`-before-first-open and
   * reset-on-switch rules. `ui/SkillMenu.tsx` (via `ui/Composer.tsx`) is the one place this
   * drives a render decision. */
  readonly skills: SkillsCatalog | null;
  /** A `/skill <name> [args]` (or its `/<name>` sugar) submitted while the composer's own `/`
   * menu had its own `skill/list` refresh in flight (`pendingIntent.kind === "awaiting_skills"`)
   * -- the ONE genuinely racy busy-reason `case "submit_skill"` defers rather than refuses,
   * since opening (or re-opening on every edit, skills.md §10.2) the menu that a `/`-prefixed
   * line always shows is what puts that refresh on the SAME ordinary slot (Global Constraint 7)
   * this submission also needs, and a human typing a full line quickly can easily win that race
   * against Enter -- a silent refusal there would be a submission dropped through no fault of
   * the human's own. Mirrors `queuedSubmit`'s own "one at a time, replaced not queued twice"
   * shape; consumed (reset to `null`) the instant `advanceIntent`'s own `awaiting_skills` arm
   * retries it, or a session switch/transport loss makes retrying it meaningless
   * ({@link installSessionForSwitch}, `applyTransportLoss`). `null` when nothing is deferred. */
  readonly queuedSkillSubmit: { readonly name: string; readonly arguments: string | null } | null;
  /** The Settings sheet's "Web search" key row (docs/design/websearch.md, user rulings 2026-10-03):
   * what the daemon last said about the search provider's key, and the sentence for a request it
   * could not answer -- see {@link WebSearchKeyState}. Daemon-level, not session-scoped (the key
   * belongs to the daemon's credentials file), so unlike {@link skills} nothing about a session
   * switch resets it. THE KEY ITSELF IS NEVER HERE: a typed key rides one `websearch_key` event
   * into one `websearch/key` request and is not kept by this state, this reducer or any other. */
  readonly webSearchKey: WebSearchKeyState;
  /** The Settings sheet's "MCP servers" group (the MCP-in-Settings spec, user ruling 2026-10-05):
   * the roster the daemon last reported and the sentence for a request it could not answer -- see
   * {@link McpServersState}. Daemon-level, not session-scoped (the file belongs to the daemon's
   * state directory), so nothing about a session switch resets it. THE VALUES OF A SAVED SERVER'S
   * ENV AND HEADERS ARE NEVER HERE: they ride one `mcp_servers` event into one `mcp/servers`
   * request and are kept by no state, this reducer or any other. */
  readonly mcpServers: McpServersState;
  /** A `list` asked for while the key row's own request held the ordinary slot, waiting for that
   * request's reply (`sendMcpServers`'s own doc has why). The Settings sheet asks both questions
   * the moment it opens, and the slot takes one at a time (Global Constraint 7), so the second
   * would otherwise be refused on every open. `true` only between those two replies; carries no
   * data, and in particular nothing a person typed -- a `save` or `remove` is never deferred, only
   * this one parameterless read. Cleared by transport loss ({@link applyTransportLoss}). */
  readonly queuedMcpList: boolean;
  /** The Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06): the list the
   * daemon last reported -- what "Allow always" made it remember -- and the sentence for a request it
   * could not answer; see {@link RememberedApprovalsState}. Daemon-level, not session-scoped (the
   * store belongs to the daemon's state directory), so nothing about a session switch resets it. The
   * entries' `id`s are opaque and are only ever sent back in a `remove`. */
  readonly rememberedApprovals: RememberedApprovalsState;
  /** A `list` asked for while another of the Settings sheet's own two requests (the key row's, or
   * the MCP list) held the ordinary slot, waiting for that reply -- {@link AppState.queuedMcpList}'s
   * sibling, for the same reason: the sheet asks all three questions the moment it opens and the
   * slot takes one at a time (Global Constraint 7), so the third would otherwise be refused on every
   * open. `true` only between those replies; carries no data. A `remove` is never deferred. Cleared
   * by transport loss ({@link applyTransportLoss}). */
  readonly queuedRememberedList: boolean;
  /** Fork and rewind (the T1c brief, 2026-10-06; `runtime/forks.ts`): the rewind dialog while it is
   * open, one restore banner per fork a rewind created, and the message text waiting to be put in a
   * fork's composer. In this tab's memory only -- a reload forgets all of it, which is intended. The
   * dialog is closed by every session switch ({@link installSessionForSwitch}): it asks about one
   * message of one session and means nothing in another. */
  readonly forks: ForkState;
  /** The thinking level each session's person chose (the T4b brief; `ui/ThinkingChip.tsx`), by
   * session: a level name, or `null` for an explicit Default. A session with NO entry has never been
   * chosen for, which reads as Default too -- the difference is only that {@link restore_effort} may
   * fill an absent entry from `localStorage` but never overrides a present one. Per session and in
   * this tab's memory, so nothing about a session switch resets it and a session started anew starts
   * on Default; `ui/App.tsx` saves each choice per session and restores it after a reload. The value
   * is NOT checked against the roster when it is stored: the roster can change after the choice, so
   * every reader goes through {@link effortInForce} with the model's `efforts` of that moment. */
  readonly effortBySession: ReadonlyMap<SessionId, string | null>;
}

/** THE single source of truth for "is SESSION's turn running right now" (F9 fix, generalised to
 * any session by concurrent-turns-plan.md Task 10): the union of this client's OWN optimistic
 * slot occupancy for that session (`turn === "running"` AND `session` is the one the slot is
 * actually FOR -- the active session, since the slot only ever carries `turn/submit`s this client
 * itself sends to `state.entry.summary.id`, true the instant THIS client's own `turn/submit` is
 * dispatched, before any event could have streamed back) and the event-stream-derived
 * {@link AppState.turnBySession}'s `running` bit for that session (true for ANY running turn on
 * it, including one started by another connected client, as of the last time this client was
 * subscribed to it). See {@link turnIsRunning} for the "the active session" convenience every
 * existing caller keeps using unchanged. */
export function turnIsRunningFor(
  state: Pick<AppState, "turn" | "turnBySession" | "entry" | "awaitingTurnStart">,
  session: SessionId,
): boolean {
  const ownSlot = state.turn === "running" && state.entry.kind === "ready" && state.entry.summary.id === session;
  // THE THIRD TERM (2026-09-21, {@link awaitingTurnStartAfter}'s own doc): the acceptance gap.
  // `ownSlot` goes false when `turn/submit` ANSWERS, which is now before the turn has run;
  // `turnBySession.running` goes true when `turn_started` ARRIVES, a round trip later. Without
  // this term the union is false in between, and a turn that is genuinely starting reads as no
  // turn at all.
  const startingOwnTurn = state.awaitingTurnStart === session;
  return ownSlot || startingOwnTurn || sessionTurnState(state.turnBySession, session).running;
}

/** {@link turnIsRunningFor} for the ACTIVE session -- every caller that used to read `turn`
 * directly for a "is a turn happening" decision (`shouldSteer`'s condition, `interrupt_turn`'s
 * gate, `data-turn`, the Stop button) reads this. `turn` alone stays reachable for the one thing
 * it is still authoritative for: whether THIS client's own ordinary slot is free to send another
 * `turn/submit` (the queue-vs-submit branch). Before `entry.kind === "ready"` there is no active
 * session to look up in {@link AppState.turnBySession} at all, so this falls back to the slot
 * alone -- the honest answer during the entry sequence's own bootstrap, where `turnBySession` can
 * hold no entry for a session this client does not know about yet. */
export function turnIsRunning(state: Pick<AppState, "turn" | "turnBySession" | "entry" | "awaitingTurnStart">): boolean {
  if (state.entry.kind !== "ready") {
    return state.turn === "running";
  }
  return turnIsRunningFor(state, state.entry.summary.id);
}

export type AppEvent =
  | { readonly type: "connection_status"; readonly status: ConnectionStatus }
  /** Fired once per successful handshake (Task 9's `Supervisor.handleConnected`, via the small
   * `onConnected` seam this task adds) -- carries the `Connected` payload `runtime/entry.ts`'s
   * `start` needs and that `ConnectionStatus`'s own (deliberately smaller, spec §8.3) vocabulary
   * does not. Guarded to run the entry sequence only from `entry.kind === "idle"` -- a
   * reconnect's own re-entry handling is Task 16's, out of this batch's scope fence. */
  | { readonly type: "connected"; readonly connected: Connected }
  /** One ordinary-request reply landed on the slot -- either the entry sequence's next step or
   * `turn/submit`'s answer, decided by `state.turn` (only one of the two is ever outstanding at
   * once, Constraint 7). */
  | { readonly type: "rpc_reply"; readonly outcome: Outcome }
  /** One event arrived over the `stream/subscribe` subscription -- folded into `chat`
   * immediately (spec §5.1: the reducer applies every event immediately; only the React
   * notification is coalesced) and tracked for `data-seq-high`. */
  | { readonly type: "turn_progress"; readonly session: SessionId; readonly turn: TurnId; readonly progress: TurnProgress }
  | { readonly type: "stream_event"; readonly event: Event }
  /** The composer's Enter (Task 10 coordinator addendum item 7, REPLACED by Task 14's own
   * three-way branch, `App::submit_line` ported: mid-turn-and-`Steering`-served steers on the
   * CONTROL path; slot-occupied queues visibly (or refuses a second queued line); otherwise an
   * ordinary local-echo-then-`turn/submit`). */
  | { readonly type: "team_history"; readonly before: number | null }
  | { readonly type: "close_team_history" }
  | { readonly type: "goal_control"; readonly action: GoalAction }
  | { readonly type: "submit_goal"; readonly objective: string; readonly maxAttempts: number; readonly checks: readonly string[] }
  | { readonly type: "resume_goal"; readonly turn: TurnId }
  | { readonly type: "team_mode"; readonly mode: TeamMode | null; readonly limits?: TeamLimits }
  | { readonly type: "submit_turn"; readonly text: string; readonly checks?: readonly string[]; readonly team?: TeamMode; readonly access?: TeamAccess; readonly continuation?: TeamLink & { session: SessionId } }
  /** `Esc` while a turn is running (`ui/Composer.tsx`'s own `escapeIntent` dispatches this --
   * the served/unserved branch is decided HERE, not in `ui/`, so a layer-1 test can dispatch it
   * directly with no composer involved at all, mirroring `App::interrupt_turn`,
   * `app.rs:1001-1021`). */
  | { readonly type: "interrupt_turn" }
  | { readonly type: "search_sessions"; readonly query: string }
  | { readonly type: "preview_turn"; readonly path: string | null }
  | { readonly type: "close_preview" }
  /** An `approval/request` notification arrived (Global Constraint 2's inbound half): refused
   * with a banner and never queued when `Approvals` is unserved; queued at the tail otherwise. */
  | { readonly type: "approval_request"; readonly approval: ApprovalId; readonly session: SessionId; readonly request: ApprovalPrompt }
  /** An `approval/resolved` notification arrived (protocol-amendments-gui.md §5.3, the same
   * gate mirrored exactly): refused with a banner and changes NO dialog state when unserved;
   * dismisses the matching id otherwise (a silent no-op for an unknown one). */
  | { readonly type: "approval_resolved_notification"; readonly approval: ApprovalId; readonly session: SessionId }
  /** The takeover's own `a`/`A`/`d`/`Esc` (or an equivalent button click) answering the FRONT
   * prompt (`approval.rs:73-85`'s `answer`, ported). */
  | { readonly type: "approval_decide"; readonly card: PendingApproval | undefined; readonly decision: ApprovalDecision }
  /** A `question/request` notification arrived (the ask_user spec, 2026-10-06): queued at the
   * tail. The same id again -- the server re-sends a pending question to a client that reconnects
   * or subscribes late -- is harmless. */
  | { readonly type: "question_request"; readonly question: QuestionId; readonly session: SessionId; readonly questions: readonly QuestionPrompt[] }
  /** A `question/resolved` notification arrived: answered here or elsewhere, dismissed, timed
   * out, cancelled by an interrupt, or the turn ended. Removes the matching id (a silent no-op
   * for one this client never held). */
  | { readonly type: "question_resolved_notification"; readonly question: QuestionId; readonly session: SessionId }
  /** The question card's Send: `question/respond` on the CONTROL path with one answer per
   * question. The question stays queued, `sending`, until `question/resolved` removes it. */
  | { readonly type: "question_answer"; readonly question: QuestionId; readonly answers: QuestionAnswer[] }
  /** The question card's Skip: the same request with `answers: null`. */
  | { readonly type: "question_dismiss"; readonly question: QuestionId }
  /** One CONTROL reply landed (`approval/respond` | `question/respond` | `turn/steer` |
   * `turn/interrupt` -- Global Constraint 7's control methods, which bypass the ordinary slot
   * entirely and therefore never reach `rpc_reply`). */
  | { readonly type: "local_action"; readonly body: LocalRequest }
  | { readonly type: "control_reply"; readonly lookup?: RequestBody; readonly method: string; readonly interruptSession?: SessionId; readonly outcome: Outcome }
  /** The Retry-now button's intent (spec §8.4's `cannot_connect` sentence). */
  | { readonly type: "retry_now" }
  /** Fix 2b: the no-provider banner's "Check again" button (`ui/EmptyState.tsx`) -- pairs with
   * the daemon-side fix (`AgentIngredients::rediscover`, server-crate.md) that makes retrying
   * actually useful: starting Ollama after the daemon is already up now changes what
   * `models/list` answers, but only once something asks again. Deliberately NOT a new
   * sequence: this reuses the EXACT reconnect-time restart the `"connected"` case below already
   * runs when `entry.kind !== "ready"` (Task 16) -- `start(state.connected)` -- triggered by a
   * click instead of a fresh handshake. A no-op when there is no handshake to restart against
   * (`state.connected === null`) or the sequence has already reached `"ready"`. */
  | { readonly type: "retry_entry" }
  /** A sidebar row click, or `Enter` on the (Task 17-deferred) session switcher (spec §6.2):
   * `stream/unsubscribe` -> `session/resume` -> `stream/subscribe`, sequential
   * (`crates/tui/src/app.rs:558-579`, ported). Switching to the session already on screen is a
   * quiet no-op, exactly like the Rust source. */
  | { readonly type: "switch_session"; readonly target: SessionId }
  /** The sidebar's "new" action, or `/new` (spec §6.4): the roster-default model, in the process
   * cwd, via the same unsubscribe-if-watching -> create -> subscribe chain as a model switch. */
  | { readonly type: "new_session" }
  /** The sidebar's close action (spec §6.2): `session/close`, which keeps the list open and
   * refreshes it (`overlay.rs:117-134`, ported) -- never navigates away. */
  | { readonly type: "close_session"; readonly target: SessionId }
  /** The sidebar's own two-step delete affordance (gui.md §8 item 8's UI half, landed
   * 2026-09-19): `session/delete`, a SOFT hide -- appends `JournalEvent::SessionHidden`; the row
   * and every event survive, `session/resume` still works (gui.md §7.4). Available for an open
   * OR a closed session (hiding a closed row is the common case, `Sidebar.tsx`'s own delete
   * button doc). Deleting the ACTIVE session switches away first (see {@link advanceIntent}'s
   * `awaiting_delete` arm) rather than leaving this client subscribed to a session its own list
   * no longer shows. */
  | { readonly type: "delete_session"; readonly target: SessionId }
  /** The sidebar footer's "show hidden" toggle (gui.md §8 item 8's UI half): flips
   * {@link AppState.sessionListFilter} between `"exclude"` (the default) and `"include"`, then
   * re-issues `session/list` with the new filter -- the SAME `awaiting_refresh_sessions` reply
   * step `close_session`'s own refresh already uses, no second response-handling arm. Refused
   * (never queued) while the ordinary slot is busy, the same stance every other sidebar action in
   * this file takes. */
  | { readonly type: "toggle_hidden_sessions" }
  /** The sidebar's "show children" toggle, turning ON (subagents.md §10.1 item 4; 2026-09-21,
   * the Playwright triage of run 2): re-issues `session/list` with the CURRENT
   * {@link AppState.sessionListFilter}, reusing the same `awaiting_refresh_sessions` reply step
   * `close_session`/`toggle_hidden_sessions` already use.
   *
   * WHY THIS EXISTS AT ALL, since `ui/sessionCard.ts`'s own `visibleSessions` doc names "a
   * `session/list` request with a different filter" as a REJECTED alternative: that rejection's
   * stated reason was "this reads data already in `sessions`", and that reason stopped being
   * true on 2026-09-21. A child session is CREATED mid-turn, by `task`, in a session this client
   * is already subscribed to -- so it appears in no `session/list` this client has ever made, and
   * {@link rosterRowFromEvent} cannot invent it (Constraint 10: rows render only what a real
   * `SessionSummary` states, and `ChildSpawned` carries no summary). Until that morning the
   * background roster refresh at `TurnEnded` happened to supply it; deleting that refresh (see
   * the two `NO session/list REFRESH FIRES HERE` comments) left the toggle rendering an empty
   * children list for a session that genuinely has children -- observed in
   * `web/tests/e2e/subagent.spec.ts`'s own failure DOM, where "hide children" was pressed over a
   * one-row list.
   *
   * This is NOT the deleted background poll returning: it fires only on a HUMAN's own click, on
   * the human's own ordinary slot, at a moment they chose -- never on a timer and never at the
   * instant a turn ends. Refused (never queued) while the slot is busy, the same stance every
   * other sidebar action takes; the local `showChildren` flag still flips, so the human sees the
   * list they asked for, just possibly the stale one, with the refusal notice saying why. Only
   * the ON direction dispatches: hiding children needs no data this client lacks. */
  | { readonly type: "reveal_child_sessions" }
  /** `/model <name>` (spec §6.4, Constraint 4): resolved against the roster HERE (not by the
   * caller) so `commands.test.ts`'s `resolveModel` and this reducer's own "no such model" notice
   * share one lookup. A session's model is fixed at creation, so this is a NEW session in the
   * process cwd -- the same chain {@link AppEvent}'s `new_session` runs, with the "this is a new
   * session" notice stashed for the fresh transcript. */
  | { readonly type: "switch_model"; readonly name: string }
  /** `runtime/commands.ts`'s `"dropped"`/`"unknown"` classifications, forwarded here so the one
   * chat-mutating side effect (`ChatLog.push`) stays inside the reducer (Global Constraint 20) --
   * `ui/App.tsx` never mutates `state.chat` itself. */
  | { readonly type: "command_rejected"; readonly text: string }
  /** A paste in the composer carried an image file (gui.md §8 item 7, batch G2). `ui/Composer.tsx`
   * does the browser-only work this reducer cannot (reading the `File`, measuring its pixel
   * dimensions via `createImageBitmap`, base64-encoding it) and hands over only primitive facts,
   * so a layer-1 test can dispatch this with no `File`/`Blob`/DOM at all: `decodedByteLength` is
   * the file's own raw byte count (`File.size`, pre-base64) -- what the 12 MiB pre-check compares
   * against, mirroring `crates/cli/src/repl.rs`'s own "check the file's length before reading it"
   * shape, not a length re-derived from the base64 string here. `mime`/`width`/`height` are this
   * client's own measurement -- informational until `blob_stored` confirms it, per Ruling B4. */
  | {
      readonly type: "paste_image";
      readonly base64: string;
      readonly decodedByteLength: number;
      readonly mime: string;
      readonly width: number;
      readonly height: number;
    }
  /** The pre-send preview strip's own remove (×) control (the 2026-09-04 drag-and-drop/
   * file-picker batch; widened to name ONE of N entries by `localId` in the 2026-09-19
   * multi-image batch): discards ONE entry of `AppState.pendingAttachments`, staged or still
   * `"uploading"`, client-side only -- no wire call (the blob already sits on the server,
   * content-addressed and harmless to leave there unreferenced, the same reasoning an unused
   * `blob/put` from a discarded paste already relied on before this control existed). Pure and
   * total: an unmatched `localId` (nothing staged at all, or that entry already resolved and was
   * spliced out some other way) is a defensive no-op, the same shape every other "nothing to do"
   * case in this file takes, rather than a throw. Never touches `pendingIntent` -- discarding the
   * entry a `blob/put` is CURRENTLY in flight for still lets that upload run to completion
   * (`advanceBlobPut` simply finds no matching entry to stage and drops the confirmed image,
   * this event's own doc above restated there), which is what makes removing an `"uploading"`
   * entry safe to allow at all, unlike the single-slot batch's own stance ("the strip renders no
   * remove control while uploading"). */
  | { readonly type: "discard_pending_attachment"; readonly localId: number }
  /** `runtime/blobs.ts`'s `fetch_blob` effect resolved -- `objectUrl` is ready for `<img src>`. */
  | { readonly type: "blob_fetched"; readonly hash: BlobHash; readonly objectUrl: string }
  /** `runtime/blobs.ts`'s `fetch_blob` effect rejected (a non-2xx response or a network failure).
   * `blobsRequested` already has `hash` (set the instant the effect was emitted, not here), so
   * this never retries -- it only decides whether to say anything about the failure; today it
   * says nothing (the image this hash names simply never gets an `<img>`, the same as if
   * `Blobs` were unserved for it), a documented scope decision rather than a silent gap. */
  | { readonly type: "blob_fetch_failed"; readonly hash: BlobHash }
  /** `runtime/supervisor.ts`'s `onBuildStampMismatch` fired (maintainer ruling 2026-08-30):
   * this tab's own bundle differs from what the daemon just reported. Non-fatal -- the socket
   * stays live, and this event carries no payload the UI needs beyond "show the banner now"
   * (`ui/BuildStampBanner.tsx` never names a specific build-id, unlike the version-mismatch
   * banner, which does need the two numbers it renders). */
  | { readonly type: "build_stamp_mismatch" }
  /** Task 12's own "View diff" control's intent (diffs.md §6.1 item 3): fetch `turn/diff` for
   * `(session, turn)` through the ordinary slot. A repeat dispatch for a turn already `loading`,
   * `loaded`, or resolved to `no_snapshot` in {@link AppState.diffs} is served from that store
   * and never re-issued (Task 11's own "Tests first" item 3) -- `runtime/diffs.ts`'s
   * `shouldIssueDiffFetch` is the single source of truth for that decision, called here and
   * nowhere else. `paths` always narrows to nothing in this batch (the parameter exists on the
   * wire for the per-file lazy fetch this client does not build, diffs.md §6.2's deferred row). */
  | { readonly type: "fetch_turn_diff"; readonly session: SessionId; readonly turn: TurnId }
  /** `/compact` (compaction.md §9.1 item 2, compaction-plan.md Task 12): issues
   * `turn/compact { session, range: null, strategy: null }` on the ordinary slot -- both fields
   * `null` means "the harness decides the cut and runs the escalation" (compaction.md §6.1),
   * exactly what a `/compact` command sends per that ruling. Carries no argument: the harness
   * owns the cut, so there is nothing for a human to type. */
  | { readonly type: "compact" }
  /** The mode chip's own click/keyboard cycle (permission-modes-plan.md Task 9, auto-mode-
   * plan.md Task 9, permission-modes.md §12.1): issues `session/setMode` on the ordinary slot
   * with {@link NEXT_MODE}'s entry for {@link AppState.mode} -- `ask -> auto -> plan -> ask`, a
   * fixed three-arm cycle, not a menu of choices and not a plain "the other one" toggle now that
   * a third `PermissionMode` arm exists -- resolved HERE rather than by the caller so
   * `ui/ModeChip.tsx` stays a dumb render of whatever `AppState.mode` already says, exactly the
   * split `switch_model`'s own resolution-in-the-reducer already uses. A silent no-op with no
   * session yet, or with {@link AppState.mode} still `null` (nothing loaded to cycle from,
   * Ruling P7) -- there is nothing to send.
   *
   * `target` (ui-mac-native-plan.md T1b) is the picker form: a surface that offers the three
   * modes by name asks for one of them directly instead of stepping the cycle. It goes through
   * the SAME request path and the SAME guards as the cycle (a session, a loaded mode, a free
   * ordinary slot -- refused with the usual notice, never queued), and differs in exactly two
   * ways. The mode asked for is `target` rather than {@link NEXT_MODE}'s entry; and naming the
   * mode already in effect is a silent no-op that sends nothing. "In effect" is the EFFECTIVE
   * TARGET, `modePendingTo ?? mode`, the same overlay the server's own idempotence check uses
   * (`decide_set_mode`, Rulings P9/P9a): re-naming an outstanding `pending: true` change is the
   * no-op, while naming the mode still in force when a DIFFERENT one is pending is not -- that
   * is the cancellation the server defines, and swallowing it here would leave a picker unable
   * to take back a mid-turn choice. Omitted, the cycle runs exactly as before. */
  | { readonly type: "set_mode"; readonly target?: PermissionMode }
  /** The thinking picker's choice (the T4b brief; `ui/ThinkingChip.tsx` through `ui/App.tsx`):
   * `level` is a level name from the session's model's `efforts`, or `null` for Default. Pure client
   * state -- no request, no busy check, no notice: unlike `set_mode` there is nothing for the server
   * to agree to, because the level rides on the NEXT `turn/submit` ({@link AppState.effortBySession}).
   * So the chip is never disabled, and a choice made while a turn runs applies to the next message,
   * not the running turn. `session` is named by the caller rather than read off the state, so a
   * choice can never land on a session other than the one the person saw it made on. */
  | { readonly type: "set_effort"; readonly session: SessionId; readonly level: string | null }
  /** A choice read back from `localStorage` after a reload (`ui/App.tsx`, once per session on screen):
   * the same as {@link set_effort} except that it only FILLS a session nothing was chosen for in this
   * tab, and never overrides a choice -- Default included -- already made. Without that, switching
   * back to a session whose picker was just set to Default (a `removeItem` that the browser refused)
   * would resurrect the old level. */
  | { readonly type: "restore_effort"; readonly session: SessionId; readonly level: string }
  /** The composer's own `/` menu opening (skills.md §10.2, skills-plan.md Task 16): dispatched by
   * `ui/Composer.tsx` every time the menu transitions from closed to open (the first time the
   * draft starts with `/` for this session, and again on every re-open) -- issues `skill/list` on
   * the ordinary slot. Deliberately unconditional: this event's OWN job is only to ask; whether
   * that ask actually goes on the wire (session ready, slot free) is this reducer's decision,
   * exactly like `fetch_turn_diff`/`compact` above. */
  | { readonly type: "open_skill_menu" }
  /** `/skill <name> [args]` or its `/<name>` sugar, once RESOLVED against the known catalog by
   * `ui/App.tsx`'s own `resolveSlashLine` (skills.md §10.1, §7.1/§7.2, skills-plan.md Task 16):
   * `turn/submit` with EMPTY `content` and exactly one `SkillInvocation` -- the minimal legal
   * submission (`crates/tui/src/app.rs`'s own `submit_skill`, ported: "there is no human text to
   * locally echo... the server's confirming `UserMessage { origin: Skill }` is what renders").
   * Unlike `submit_turn`, this is its OWN event rather than a fourth branch there: a skill
   * invocation is never steered and never queued (the TUI source's own choice, restated by this
   * event's reducer case) -- there is no typed line to echo pending, so there is nothing to queue
   * either. */
  | { readonly type: "submit_skill"; readonly name: string; readonly arguments: string | null }
  /** The trace pane's `Session log ⤓` button (observability.md §4.7, observability-plan.md Task
   * 5): starts the client-side export loop -- `log/events` paged from `Seq(0)` at
   * `LOG_EXPORT_PAGE_SIZE`, folded into JSONL, one `download_text` effect emitted after the last
   * page and none before (this task's own "Tests first" list). Carries no argument: there is
   * nothing for a human to type, mirroring `compact`'s own shape ("the harness decides"; here,
   * "the whole log, from the start" is the only export this affordance offers). */
  | { readonly type: "export_session_log" }
  | { readonly type: "inspect_request"; readonly seq: Seq }
  | { readonly type: "dismiss_context" }
  /** One request about the search provider's API key (docs/design/websearch.md): the Settings sheet
   * dispatches `{ action: "status" }` when it opens, `{ action: "set", key }` from its Save button
   * and `{ action: "clear" }` from its Remove button -- the wire's own `WebsearchKeyAction`,
   * passed through as the request's `params` so the event cannot name a verb the protocol does not
   * have. Issued on the ordinary slot and REFUSED, never queued, when it is busy or there is no
   * connection (the refusal is the sheet's own notice, not a transcript row -- see
   * {@link webSearchKeyRefusal}).
   *
   * THE `set` EVENT CARRIES THE TYPED KEY, and this reducer is where it stops: it is copied into
   * the one `send_request` effect and into nothing else -- not `webSearchKey`, not `pendingIntent`,
   * not the chat, not a retry slot (a refused `set` is dropped, and the person types it again). The
   * test that pins this walks every string reachable from the state
   * (`runtime/webSearchKey.test.ts`'s `reaches`). */
  | { readonly type: "websearch_key"; readonly action: WebsearchKeyAction }
  /** One request about the configured MCP servers (the MCP-in-Settings spec, 2026-10-05): the
   * Settings sheet dispatches `{ action: "list" }` when it opens, `{ action: "save", name, server }`
   * from the form's Save and `{ action: "remove", name }` from a row's confirmed Remove -- the
   * wire's own `McpServersAction`, passed through as the request's `params` so the event cannot
   * name a verb the protocol does not have. Issued on the ordinary slot and REFUSED, never queued,
   * when it is busy or there is no connection (the refusal is the sheet's own notice, not a
   * transcript row -- see {@link mcpServersRefusal}); the one exception is a `list` asked for while
   * the key row's request is in flight, which waits for it (see {@link sendMcpServers}).
   *
   * THE `save` EVENT CARRIES THE TYPED ENV AND HEADER VALUES, and this reducer is where they stop:
   * they are copied into the one `send_request` effect and into nothing else -- not `mcpServers`,
   * not `pendingIntent`, not the chat, not a retry slot (a refused `save` is dropped, and the
   * person types it again). The test that pins this walks every string reachable from the state
   * (`runtime/mcpServers.test.ts`'s `reaches`). */
  | { readonly type: "mcp_servers"; readonly action: McpServersAction }
  /** One request about what "Allow always" made the daemon remember (the T2b brief, 2026-10-06): the
   * Settings sheet dispatches `{ action: "list" }` when it opens and `{ action: "remove", id }` from
   * a row's confirmed Remove -- the wire's own `RememberedApprovalsAction`, passed through as the
   * request's `params` so the event cannot name a verb the protocol does not have. Issued on the
   * ordinary slot and REFUSED, never queued, when it is busy or there is no connection (the refusal
   * is the sheet's own notice, not a transcript row -- see {@link rememberedApprovalsRefusal}); the
   * one exception is a `list` asked for while one of the sheet's other two requests is in flight,
   * which waits for it (see {@link sendRememberedApprovals}). The `id` of a `remove` is the opaque
   * string a previous reply listed, sent back exactly as it was received. */
  | { readonly type: "remembered_approvals"; readonly action: RememberedApprovalsAction }
  /** "Fork from here", the header's "Fork session" and the rewind dialog's Rewind (the T1c brief,
   * 2026-10-06): `session/fork` on the ordinary slot -- the wire's own three members, all sent.
   * `before_turn` is the turn the new session is cut BEFORE, `null` for the whole conversation;
   * `restore_files: true` needs one and is the rewind, which the daemon does by putting the project's
   * files back FIRST and only then forking. Refused, never queued, while the slot is busy or there is
   * no connection (the refusal is the dialog's own notice for a rewind, a transcript warning for a
   * plain fork). On `session_forked` the new session joins the roster and is switched to exactly as
   * after `session/create`: the source is unsubscribed, the fork installed, then subscribed. */
  | { readonly type: "fork_session"; readonly session: SessionId; readonly before_turn: TurnId | null; readonly restore_files: boolean }
  /** An Undo or Redo on a restore banner: `workspace/undoRestore` with the `session` and `label` of
   * the restore being reversed, exactly as a reply gave them. A pair that no banner holds is a silent
   * no-op -- there is nothing on screen to update. */
  | { readonly type: "undo_restore"; readonly session: SessionId; readonly label: string }
  /** "Rewind to here…": opens the dialog for `turn` of the session on screen. Nothing is sent. */
  | { readonly type: "open_rewind"; readonly turn: TurnId }
  /** The dialog's Cancel (or Escape): closes it. Ignored while its request is in flight -- the
   * request cannot be taken back, and the dialog has to be there to say how it ended. */
  | { readonly type: "close_rewind" }
  /** The restore banner's dismiss button: this tab stops showing it. Client-side only -- the restore
   * is not undone and its safety snapshot stays in the repository. */
  | { readonly type: "dismiss_restore"; readonly fork: SessionId }
  /** `ui/App.tsx` has moved the fork's {@link DraftSeed} into the composer's draft: forget it. */
  | { readonly type: "draft_seed_applied" };

/** What `update` hands back as data, for `runtime/effects.ts`'s `performEffect` to carry out.
 * `send_control` is Task 13/14's own addition -- the CONTROL path's analogue of `send_request`,
 * carrying the same `RequestBody` shape but routed through `Slot.sendControl` (never refused by
 * an occupied slot, Global Constraint 7) rather than `Slot.send`. */
export type Effect =
  | { readonly type: "reconnect" }
  | { readonly type: "send_request"; readonly body: RequestBody }
  | { readonly type: "send_control"; readonly body: RequestBody }
  /** Fetch `hash`'s bytes over `runtime/blobs.ts`'s `GET /blob/{hash}` accelerator and dispatch
   * `blob_fetched`/`blob_fetch_failed` with the result (gui.md §8 item 7, batch G2) -- the ONE
   * effect variant whose reply does not travel through `Slot`/the ordinary request-reply
   * mechanism at all, because it names no `RequestBody`: this is an HTTP fetch on the gateway's
   * own origin, not a JSON-RPC frame, so it cannot occupy the ordinary slot and does not need to
   * (Ruling B3a's whole point -- the accelerator exists precisely so image bytes never contend
   * with the slot the WAY `blob/get` would). */
  | { readonly type: "fetch_blob"; readonly hash: BlobHash }
  /** Hands a finished text artifact to the browser's own save path (observability.md §4.7,
   * observability-plan.md Task 5) -- the `Session log ⤓` export's ONE effect, emitted exactly
   * once, after the last `log/events` page, never before. `main.tsx` is the one legal call site
   * for the `Blob`/`URL.createObjectURL`/anchor mechanics this carries (Global Constraint 17: a
   * component may not construct either itself) -- the same `fetch_blob` shape one row up, an
   * effect that names data rather than a wire frame. */
  | { readonly type: "download_text"; readonly filename: string; readonly mimeType: string; readonly text: string };

/** What `ui/ConnectionBanner.tsx` renders, pre-computed here rather than in `ui/` (Constraint
 * 14's table). The three disconnect sentences are spec §8.4, verbatim. */
export interface BannerContent {
  readonly sentence: string | null;
  readonly showRetry: boolean;
}

const NOTHING: BannerContent = { sentence: null, showRetry: false };

export function bannerFor(status: ConnectionStatus): BannerContent {
  switch (status.type) {
    case "connecting":
    case "connected":
      return NOTHING;
    case "reconnecting":
      return {
        sentence: `reconnecting in ${status.retryInSeconds}s (attempt ${status.attempt})`,
        showRetry: true,
      };
    case "offline":
      return { sentence: "offline — waiting for the network", showRetry: false };
    case "cannot_connect":
      return { sentence: `cannot connect: ${status.reason}`, showRetry: true };
    default:
      return assertNever(status);
  }
}

/** Global Constraint 3/2: `TurnExecution` unserved means no composer at all, replaced by an
 * honest notice -- gated on the capability the handshake actually advertised, never on whether
 * a session happens to exist yet. `false` before any handshake at all. */
export function turnExecutionServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("turn_execution");
}

/** Global Constraint 2, `Approvals`-specific: gates BOTH directions -- no `approval/respond` is
 * constructible when this is `false` (outbound), and an `approval/request`/`approval/resolved`
 * is refused with a banner rather than acted on (inbound, `runtime/approvals.ts`'s own gate
 * functions). `false` before any handshake at all, the same convention every other `*Served`
 * predicate in this file uses. */
export function approvalsServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("approvals");
}

/** Global Constraint 2/3, `Blobs`-specific (gui.md §8 item 7, batch G2): gates BOTH directions,
 * the same shape every other `*Served` predicate in this file uses -- `false` refuses a paste
 * outright (the `paste_image` case, before any `blob/put` is even attempted) AND keeps
 * `ui/Transcript.tsx` on the inert placeholder instead of trying to fetch anything
 * (`runtime/reducer.ts`'s `stream_event` case checks this before ever emitting a `fetch_blob`
 * effect). In practice every real server serves `Blobs` unconditionally in both capability
 * splits (`docs/design/server-crate.md` §6.4.6) -- unlike `Approvals`/`TurnExecution`, this
 * branch's `false` side is defensive protocol-shape correctness, not a reachable production
 * state, which is why it is proven at this pure-function level rather than against a real
 * daemon (no scripted daemon can ever advertise `Blobs` unserved to exercise it end to end). */
export function blobsServed(connected: Connected | null): boolean {
  return connected !== null && connected.capabilities.served.includes("blobs");
}

/** F6 fix (MEDIUM, adversarial review 2026-08-29): `ui/App.tsx`'s Stop-button gate
 * (`state.turn === "running" && steeringServed(state.connected)`) used to be computed inline in
 * JSX, which no layer-1 test could reach at all -- every e2e steering flow runs `--plan` (where
 * `Steering` is ALWAYS served), so the `steeringServed` half of the condition was pinned by
 * nothing; a mutation deleting it (or hardcoding it `true`) survived every existing test.
 * Extracted here, named, and exported, exactly like every other `*Served`/gate predicate in this
 * file, so both halves of the AND are independently testable with no DOM at all. Uses
 * {@link turnIsRunning} (F9), not `state.turn` alone, so a bystander tab correctly offers Stop
 * for a turn another client started, provided Steering is still served. */
export function canStopButton(state: Pick<AppState, "turn" | "turnBySession" | "entry" | "connected" | "awaitingTurnStart">): boolean {
  return turnIsRunning(state) && steeringServed(state.connected);
}

/** The one honest sentence `ui/EmptyState.tsx` renders in place of a composer when
 * `TurnExecution` is unserved -- distinct from `runtime/entry.ts`'s three sentences (Constraint
 * 10: no two different missing facts share a sentence). `null` when a composer should render
 * instead. */
export function noComposerNoticeFor(connected: Connected | null, entry: EntryState): EntryNotice | null {
  if (entry.kind !== "ready") {
    return null; // entry's own three sentences already cover every other non-ready state.
  }
  if (turnExecutionServed(connected)) {
    return null;
  }
  return {
    sentence: "this server does not serve turn execution — there is nothing to send a message to",
  };
}

/** `data-echo`'s source of truth (spec §10.3 mechanism 3): the most recently sent message's
 * local-echo state, or the honest `"none"` before anything has been sent. */
export function echoAttribute(chat: ChatLog): "none" | EchoState {
  return chat.mostRecentEchoState() ?? "none";
}

/** Shared by the transcript and Trace. An orderly stop is distinct from
 * crash recovery. Provider failures carry their own explicit warning. */
export function turnNoteText(reason: TurnEndReason): string {
  switch (reason) {
    case "completed":
      return "turn completed";
    case "aborted":
      return "Stopped";
    case "interrupted":
      return "the harness stopped between steps";
    case "error":
      return "the turn ended after an error";
    case "max_steps":
      return "the turn reached its step limit";
    default:
      return assertNever(reason);
  }
}

/** `CompactionUnavailable` -> a human sentence naming WHICH fact is missing (compaction.md §2.3,
 * §9.1 item 2: "a reason, not a dead button" -- diffs.md §3.4's table shape at a second site,
 * quoted by the spec itself). Kept as its own function, mirroring `turnNoteText`'s own split for
 * `TurnEndReason`, so `compactionOutcomeSentence` below stays one switch per closed set rather
 * than nesting two. */
function compactionUnavailableSentence(reason: CompactionUnavailable): string {
  switch (reason) {
    case "no_context_window":
      return "this model has no configured context window, so compaction cannot measure a budget";
    case "no_usage_observed":
      return "no token usage has been observed yet for this session";
    case "budget_exhausted":
      return "the configured context window leaves no budget once the preamble and output reserve are subtracted";
    case "no_provider":
      return "the provider call failed";
    default:
      return assertNever(reason);
  }
}

/** `CompactionOutcome` -> one rendered sentence per variant (compaction.md §9.1 item 2,
 * compaction-plan.md Task 12): `Compacted` names the strategy, the shadow count, and -- for
 * `Summarize` only -- the `tokens_before -> tokens_after` delta the outcome already carries
 * (honesty at field granularity, the same rule `causeText`/`ui/Transcript.tsx` apply to the
 * `compacted` row itself: a `Prune` outcome's `tokens_before`/`tokens_after` are `null` on the
 * wire, so no delta is ever fabricated for it). `NothingToDo`/`Rejected`/`Unavailable`/
 * `RangeIllegal` each get their own honest sentence, `Unavailable` delegating to
 * {@link compactionUnavailableSentence} for WHICH fact is missing. Total and pure -- no `_` arm
 * (Global Constraint 10), tested per variant in `reducer.test.ts`. */
export function compactionOutcomeSentence(outcome: CompactionOutcome): string {
  switch (outcome.outcome) {
    case "compacted": {
      const count = outcome.shadows.length;
      const base = `compacted (${outcome.strategy}): ${count} shadow${count === 1 ? "" : "s"} appended`;
      if (outcome.strategy === "summarize" && outcome.tokens_before !== null && outcome.tokens_after !== null) {
        return `${base}, ${outcome.tokens_before} → ${outcome.tokens_after} tokens`;
      }
      return base;
    }
    case "nothing_to_do":
      return "nothing to compact";
    case "rejected":
      return `compaction rejected: ${outcome.reason}`;
    case "unavailable":
      return `compaction unavailable: ${compactionUnavailableSentence(outcome.reason)}`;
    case "range_illegal":
      return `compaction failed: ${outcome.detail}`;
    default:
      return assertNever(outcome);
  }
}

export function initialState(): AppState {
  return {
    connection: { type: "connecting" },
    appliedCount: 0,
    connected: null,
    sessionSearch: null,
    goal: null,
    goalSignal: null,
    teamMode: null,
    teamLimits: null,
    teamModePending: null,
    teamModeError: null,
    teamActivity: null,
    teamHistory: null,
    editPreview: null,
    warmth: null,
    comparison: null,
    entry: initialEntryState(),
    turn: "idle",
    awaitingTurnStart: null,
    chat: new ChatLog(),
    inspected: null,
    trace: new TraceLog(),
    seqHigh: null,
    approvals: initialApprovalQueue(),
    answeredApprovals: [],
    questions: initialQuestionQueue(),
    turnBySession: new Map(),
    queuedSubmit: null,
    queuedBeforeReady: null,
    stopping: null,
    steersInFlight: [],
    sessions: [],
    sessionListFilter: "exclude",
    pendingIntent: null,
    modelSwitch: null,
    lastTurnEndReason: null,
    lastRequestFailed: false,
    tokens: null,
    latestTokens: null,
    pendingAttachments: [],
    nextAttachmentLocalId: 0,
    blobObjectUrls: new Map(),
    blobsRequested: new Set(),
    buildStampStale: false,
    diffs: new Map(),
    todos: null,
    mode: null,
    modePendingTo: null,
    skills: null,
    queuedSkillSubmit: null,
    webSearchKey: INITIAL_WEB_SEARCH_KEY,
    mcpServers: INITIAL_MCP_SERVERS,
    queuedMcpList: false,
    rememberedApprovals: INITIAL_REMEMBERED_APPROVALS,
    queuedRememberedList: false,
    forks: initialForks(),
    effortBySession: new Map(),
  };
}

function requestEffects(bodies: readonly RequestBody[]): Effect[] {
  return bodies.map((body) => ({ type: "send_request", body }) as const);
}

function controlEffect(body: RequestBody): Effect[] {
  return [{ type: "send_control", body }];
}

/** One text content block, the shape a mid-turn steer and a queued line still send (neither
 * carries an attachment in this batch -- {@link contentBlocksFor}'s own doc). */
function textContent(text: string): ContentBlock[] {
  return [{ type: "text", text }];
}

/** `textContent` plus one image block per STAGED entry of `attachments`, in array order (gui.md
 * §8 item 7, batch G2; widened to N images by the 2026-09-19 multi-image batch): the shape an
 * ORDINARY `turn/submit` sends (`submit_turn`'s branch 4). Any entry still `"uploading"` at
 * submit time is silently skipped -- exactly the single-slot batch's own behaviour (its
 * `pendingAttachment` stayed `null`, and therefore contributed no block, until `blob_stored`
 * actually confirmed it), just restated over a list instead of one nullable slot. Each image
 * block echoes the CONFIRMED entry's own hash/mime/width/height back verbatim -- these are
 * ALREADY the server's own `blob_stored` values (Ruling B4), never re-measured here. A mid-turn
 * steer or a queued line still calls bare `textContent` instead: this batch's scope decision, not
 * a protocol limit (see {@link AppState.pendingAttachments}'s own doc). Text leads, images follow
 * -- unchanged from the single-slot batch's own order (`turn/submit`'s own test pins it), which
 * `submit_turn`'s branch 4 keeps deliberately rather than reordering merely because more than one
 * image can ride along now. */
function contentBlocksFor(text: string, attachments: readonly PendingAttachment[]): ContentBlock[] {
  const blocks = textContent(text);
  for (const attachment of attachments) {
    if (attachment.status === "staged") {
      const { image } = attachment;
      blocks.push({ type: "image", hash: image.hash, mime: image.mime, width: image.width, height: image.height });
    }
  }
  return blocks;
}

/** The thinking level the ACTIVE session's next `turn/submit` carries (the T4b brief): the person's
 * choice for that session while its model's `efforts` still lists it, `null` -- Default -- otherwise
 * (nothing chosen, a model that lists none, or a roster that changed under the choice; see
 * {@link effortInForce}). Read from the state at the moment the request is BUILT, not when the
 * message was typed: a line that waits in {@link AppState.queuedSubmit} or
 * {@link AppState.queuedBeforeReady} goes out with the level in force when it is sent, because "a
 * change made while a turn runs applies to the next message" and the line has not been sent yet. */
function effortForSubmit(state: Pick<AppState, "entry" | "effortBySession">): string | null {
  if (state.entry.kind !== "ready") {
    return null;
  }
  const model = modelOfSession(state.entry.models, state.entry.summary.model);
  const chosen = state.effortBySession.get(state.entry.summary.id) ?? null;
  return effortInForce(chosen, model === null ? [] : model.efforts);
}

/** What `ui/ThinkingChip.tsx` is shown for the active session: the roster's levels and default for
 * its model and the stored choice (unchecked -- the chip reads it through {@link effortInForce}
 * too). `null`, so no chip, with no session, for a session whose model is not in the roster, and for
 * a model that lists no levels. */
export function thinkingViewFor(state: Pick<AppState, "entry" | "effortBySession">): ThinkingView | null {
  if (state.entry.kind !== "ready") {
    return null;
  }
  const model = modelOfSession(state.entry.models, state.entry.summary.model);
  if (model === null || model.efforts.length === 0) {
    return null;
  }
  return {
    efforts: model.efforts,
    defaultEffort: model.default_effort,
    chosen: state.effortBySession.get(state.entry.summary.id) ?? null,
  };
}

/** THE ONE PLACE a `turn/submit` request is built (the T4b brief): every one of this file's five
 * `turn/submit` sites calls this, so none can send a turn without saying how hard to think. `effort`
 * is always present -- `null` for Default, as the generated `turn/submit` type requires -- and comes
 * from {@link effortForSubmit}. `skills` is left out of the frame entirely when absent, exactly as
 * the five literals this replaced did (the server defaults it). A steer (`turn/steer`) is built
 * elsewhere and never carries a level: it belongs to `turn/submit` only. */
function turnSubmitRequest(
  state: Pick<AppState, "entry" | "effortBySession">,
  session: SessionId,
  content: ContentBlock[],
  skills?: readonly { readonly name: string; readonly arguments: string | null }[],
  checks?: readonly string[],
): RequestBody {
  const effort = effortForSubmit(state);
  return {
    method: "turn/submit",
    params: {
      session, content, effort,
      ...(skills === undefined ? {} : { skills: [...skills] }),
      ...(checks?.length ? { checks: [...checks] } : {}),
    },
  };
}

/** Replaces `summary` in `sessions` (matched by id) or appends it -- the sidebar's own upsert
 * for a session this client just created, resumed, or reattached to. `session/list` is not the
 * ONLY way a `SessionSummary` becomes known to this client: `session/create`/`session/resume`
 * each hand back the WHOLE summary for exactly this reason (their own generated doc comments:
 * "a client that just created a session needs `last_turn` before it can append"), and the
 * sidebar must show the active row even before any `session/list` ever mentions it -- a brand
 * new session, in a brand new database, is never returned by the `session/list` call that ran
 * BEFORE it existed. */
function upsertSession(sessions: readonly SessionSummary[], summary: SessionSummary): SessionSummary[] {
  const index = sessions.findIndex((s) => s.id === summary.id);
  if (index === -1) {
    return [...sessions, summary];
  }
  const next = [...sessions];
  next[index] = summary;
  return next;
}

/** THE ROSTER ROW, DERIVED RATHER THAN POLLED (2026-09-21, the Playwright triage after
 * concurrent-turns-plan.md Tasks 4-8 landed -- see the two `NO session/list REFRESH FIRES HERE`
 * comments in `stream_event`/`rpc_reply` for the full account of what this replaces and why).
 *
 * The sidebar row shows three facts a finished turn changes -- `updated_at` ("just now"),
 * `next_seq` (`ui/sessionCard.ts`'s `seqSpanFor`) and `last_turn` (its `turns` count) -- and this
 * client already receives, in order, every event that produces them for the session it is
 * subscribed to. So it folds them here instead of spending its one ordinary slot (Global
 * Constraint 7) on a background `session/list` whose reply could only ever tell it what it had
 * already been told. Strictly more honest than the poll it replaces: it reports exactly what
 * arrived on the subscription, never a snapshot taken at whatever moment a refresh happened to
 * be answered, and it updates DURING a turn rather than only after one.
 *
 * Deliberately monotonic in each field (`max`, never assignment): a replayed backlog after a
 * reattach walks OLD seqs past a row `session/resume`'s own fresher summary already installed,
 * and a row must never move backwards because of one. Returns `sessions` unchanged -- the same
 * array, not a copy -- when the event names a session this client has no row for (a child
 * session the roster is filtering out, say) or when nothing about the row would move, so the
 * ordinary event has no allocation cost at all.
 *
 * A FOURTH fact is filled the same way (ui-mac-native-plan.md T1b): `SessionSummary.title`. The
 * server derives it from the session's first human prompt (`crates/server/src/title.rs`) and
 * answers it on `session/create`/`resume`/`list`, so a brand-new session's row arrives with
 * `title: null` and would stay untitled until some later refresh. The first human `UserMessage`
 * to stream in fills it here instead, through {@link sessionTitle} -- the same rule, ported, so
 * the next server answer agrees with what the row already says. Only `origin: "human"` counts:
 * the server's own `SessionStore::find_human_message` filters on exactly that, so a `skill`
 * catalog or expansion, a `steer`, a `follow_up` and the rest never set it (`projection/chat.ts`
 * groups `steer` with `human` for ECHO reconciliation, a different question from "whose words
 * name the session"). A non-null title is never touched, whether the server sent it or an
 * earlier event filled it, so this fold is monotonic like the other three. A first prompt with
 * no text (image-only) derives `null` and leaves the row as it was. */
function rosterRowFromEvent(sessions: readonly SessionSummary[], event: Event): readonly SessionSummary[] {
  const index = sessions.findIndex((s) => s.id === event.session);
  const row = sessions[index];
  if (row === undefined) {
    return sessions;
  }
  const afterThisEvent = (event.seq + 1) as Seq;
  const nextSeq = afterThisEvent > row.next_seq ? afterThisEvent : row.next_seq;
  const updatedAt = event.at > row.updated_at ? event.at : row.updated_at;
  const body = event.body;
  const startedTurn = "journal" in body && body.journal.type === "turn_started" ? body.journal.turn : null;
  const lastTurn =
    startedTurn !== null && (row.last_turn === null || startedTurn > row.last_turn) ? startedTurn : row.last_turn;
  // The `row.title === null` test comes first so a titled row (the steady state) costs one
  // comparison per event and never reaches `sessionTitle`'s string work.
  const title =
    row.title === null && "surface" in body && body.surface.type === "user_message" && body.surface.origin === "human"
      ? sessionTitle(body.surface.content)
      : row.title;
  if (nextSeq === row.next_seq && updatedAt === row.updated_at && lastTurn === row.last_turn && title === row.title) {
    return sessions;
  }
  const next = [...sessions];
  next[index] = { ...row, next_seq: nextSeq, updated_at: updatedAt, last_turn: lastTurn, title };
  return next;
}

/** `crates/tui/src/screens/overlay.rs:53-59`'s `sort_sessions`, ported: open sessions
 * newest-first by `updated_at`, closed sessions after them (also newest-first), dimmed at the
 * bottom. A STABLE sort (`Array.prototype.toSorted`'s own contract) so same-timestamp rows keep
 * the server's own order, exactly like the Rust source's comment states. */
function sortedSessions(sessions: readonly SessionSummary[]): SessionSummary[] {
  return [...sessions].sort((a, b) => {
    if (a.closed !== b.closed) {
      return a.closed ? 1 : -1;
    }
    return b.updated_at - a.updated_at;
  });
}

function hideTeams(state: AppState, session: SessionId): TeamHistory | null {
  const page = state.teamHistory;
  if (!page || state.sessionListFilter !== "exclude") return page;
  return { ...page, revision: page.revision + 1, pending: null, runs: page.runs.filter((run) => run.session !== session) };
}

/** gui.md §8 item 8's shared delete-projection: what `session/delete`'s effect on
 * {@link AppState.sessions} is, independent of HOW this client learned about it -- its own
 * `session_deleted` reply ({@link advanceIntent}'s `awaiting_delete` arm) and a fan-out
 * `session_hidden` journal event for a session THIS client did not delete itself
 * (`stream_event`'s own journal handling) both call this one function, so a delete this client
 * issued and one some other client issued update the sidebar identically. Mirrors the server's
 * own default filter (`mode === "exclude"`: the row simply disappears, matching what a fresh
 * `session/list` would answer) when the "show hidden" toggle is off; leaves the row in place
 * with `hidden: true` when it is on, so a dimmed row renders with no second round trip. */
function applySessionHidden(sessions: readonly SessionSummary[], target: SessionId, mode: HiddenFilter): SessionSummary[] {
  if (mode === "exclude") {
    return sessions.filter((s) => s.id !== target);
  }
  return sessions.map((s) => (s.id === target ? { ...s, hidden: true } : s));
}

/** `app.rs:1054-1071`'s narrow no-provider predicate (Global Constraint's own inherited finding,
 * ported verbatim): `-32005` alone cannot discriminate the no-provider case (it is
 * `ErrorData::Storage`'s WHOLE family), so this matches the DATA SHAPE plus a `detail`
 * substring, and the caller applies it ONLY to a `turn/submit` reply -- never a blanket match on
 * the code, which would swallow every real storage failure into a friendly notice. */
export function isNoProvider(error: RpcError): boolean {
  const data: ErrorData | null = error.data;
  return data !== null && data.kind === "storage" && data.detail.includes("no provider");
}

/** Every per-session field a fresh session view resets (`App::set_session`, `app.rs:795-814`,
 * ported): transcript/chat/tokens/turn/queue/approvals-adjacent bookkeeping, EXCEPT the composer
 * draft, which this function never touches at all -- `ui/Composer.tsx` owns its own `text` state
 * independently of the store, so "preserving" it is simply never reaching in to clear it
 * (`set_session_preserves_the_composer_draft`, `app.rs:2870`, ported as this task's own test).
 * `models` carries over from whatever entry state existed before (a switch/new/model chain can
 * only ever start from `entry.kind === "ready"`, which already has one). */
function installSessionForSwitch(state: AppState, summary: SessionSummary, models: readonly ModelProfileView[]): AppState {
  return {
    ...state,
    entry: { kind: "ready", models, summary },
    turn: "idle",
    // The acceptance gap belongs to the session it was opened for, exactly like `turn` above
    // ({@link AppState.awaitingTurnStart}): a submit outstanding against the session just left
    // must never read as a turn starting on the one just arrived at.
    awaitingTurnStart: null,
    queuedSubmit: null,
    queuedBeforeReady: null,
    // auto-mode-plan.md Task 9: seeded from the fresh session's own `summary.mode` (set two
    // fields below), never left at the constructor's own `"ask"` fallback -- a session resumed
    // already in `auto` must tag its first bash card correctly even before any
    // `permission_mode_changed` event of its own streams back.
    chat: new ChatLog(summary.mode),
    goal: null,
    goalSignal: null,
    editPreview: null,
    inspected: null,
    trace: new TraceLog(),
    seqHigh: null,
    stopping: null,
    steersInFlight: [],
    // `turnBySession` is deliberately ABSENT from this literal (spread from `...state` above
    // keeps it as is) -- concurrent-turns-plan.md Task 10's whole point: a session switch must
    // NOT blank per-session turn state the way the old single `turnRunning`/`turnRunningSince`
    // flags were blanked here, because that would lose the FROM session's own last-known state
    // (still true, or still honestly `monitoring`) the instant this client stops watching it.
    // The TO session's own entry is overwritten as its replay streams back through
    // `stream_event` below, exactly like the single flag used to be seeded, just addressed by
    // session now instead of assumed to be "whichever session is active" (this function's own
    // whole reason for existing).
    lastTurnEndReason: null,
    lastRequestFailed: false,
    tokens: null,
    // ui-product-pass.md's heat gauge: a stale latest-sample from the session just left must not
    // paint the new one's gauge -- same reasoning as `tokens`/`lastTurnEndReason` just above.
    latestTokens: null,
    // todo-plan.md Task 7 (docs/design/todo.md §6.2): a stale plan from the session just left
    // must not paint the new one's panel -- same reasoning as `tokens`/`lastTurnEndReason` just
    // above.
    todos: null,
    // permission-modes-plan.md Task 9 (permission-modes.md §12.1's own fold, Ruling P7): SEEDED
    // from the fresh session's own summary, never left `null` the way `todos` is -- `summary.mode`
    // is `Some` by construction here (`Response::SessionCreated`/`SessionResumed` always carry
    // it), so there is no "wait for the first event" window the way `todos`'s own "no mirror yet"
    // `null` has. No outstanding pending change survives a switch either (a fresh session has no
    // in-flight `session/setMode` of its own).
    mode: summary.mode,
    modePendingTo: null,
    // skills-plan.md Task 16: a stale catalog from the session just left must not populate the
    // new one's `/` menu -- same reasoning as `todos` immediately above.
    skills: null,
    // A skill invocation deferred behind the session just left's own catalog refresh belongs to
    // that session's composer, exactly like `queuedSubmit` above -- retrying it against the NEW
    // session would invoke a skill the human never meant to send here.
    queuedSkillSubmit: null,
    pendingIntent: null,
    // A staged attachment list belongs to the composer that staged it, exactly like
    // `pendingIntent` above -- unlike the composer's own TEXT draft (`ui/Composer.tsx`'s own
    // local state, deliberately untouched by this function, per its own doc), staged images live
    // in `AppState` and would otherwise silently follow the human into a session they were never
    // meant for. `nextAttachmentLocalId` resets alongside it (its own doc: an id only needs to be
    // unique within one session's list). `blobObjectUrls`/`blobsRequested` are deliberately NOT
    // reset here: a hash names the same bytes everywhere (content addressing), so an object URL
    // already resolved for one session's transcript is still correct if the identical hash
    // appears in another.
    pendingAttachments: [],
    nextAttachmentLocalId: 0,
    // The rewind dialog asks about one message of the session just left (T1c): in another session it
    // would rewind a turn that is not on screen. The banners and the draft seed are NOT reset -- a
    // banner belongs to its fork and waits there, and a seed is for the very session being installed.
    forks: state.forks.dialog === null ? state.forks : { ...state.forks, dialog: null },
  };
}

/** Whether `runtime/entry.ts`'s own first-connect sequence has an ordinary request in flight --
 * every `awaiting_*` kind names one; `idle` (nothing started yet), the terminal notices, and
 * `ready` (the sequence finished) do not. A sidebar/`/new`/`/model`/close action racing this
 * sequence is exactly as illegal under Global Constraint 7 as racing `turn/submit` -- this
 * helper is what makes {@link isOrdinarySlotBusy} see it too, even though the entry sequence
 * tracks its own in-flight step in `entry.kind` rather than in `pendingIntent`. */
function entrySequenceInFlight(entry: EntryState): boolean {
  switch (entry.kind) {
    case "awaiting_models":
    case "awaiting_sessions":
    case "awaiting_create":
    case "awaiting_resume":
    case "awaiting_subscribe":
      return true;
    case "idle":
    case "ready":
    case "no_workspace":
    case "no_provider":
    case "failed":
      return false;
    default:
      return assertNever(entry);
  }
}

/** Whether the single ordinary-request slot (Global Constraint 7) is already occupied by
 * something OTHER than the control methods -- `turn/submit` (`state.turn`), a switch/new/
 * model/close/reattach chain step (`state.pendingIntent`), or the first-connect entry sequence
 * itself. Every sidebar/`/new`/`/model`/close action checks this before issuing its own first
 * request, mirroring `App::issue_request`'s own refuse-rather-than-queue stance for anything
 * that is not a submit. */
export function isOrdinarySlotBusy(state: Pick<AppState, "turn" | "pendingIntent" | "entry">): boolean {
  return state.turn === "running" || state.pendingIntent !== null || entrySequenceInFlight(state.entry);
}

/** Whether a fork is being made: its `session/fork` is out, or it has answered and the new session
 * is being switched to. The rewind dialog greys both buttons on exactly this, so a rewind that has
 * left cannot be sent twice or cancelled out from under the reply that says how it ended. Derived
 * from `pendingIntent` alone, so transport loss and every other place that clears it end it too. */
export function forkRunning(state: Pick<AppState, "pendingIntent">): boolean {
  const kind = state.pendingIntent?.kind;
  return kind === "awaiting_fork" || kind === "awaiting_unsubscribe_for_fork";
}

/** Why a fork or restore request cannot be sent right now, as the sentence the dialog or banner shows
 * -- or `null` when it can. The same two reasons, in the same order, as every Settings section's
 * refusal: no connection to send it on, or the ordinary slot is held ({@link isOrdinarySlotBusy}). */
function forkRefusal(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): string | null {
  if (state.connection.type !== "connected") {
    return FORK_NOT_CONNECTED;
  }
  if (isOrdinarySlotBusy(state)) {
    return FORK_BUSY;
  }
  return null;
}

/** Whether an Undo or Redo would be refused right now -- the restore banner greys its button on exactly
 * this, so a person is never offered a button the reducer will decline, and a click made in the instant
 * after the switch to a fork (while its `stream/subscribe` still holds the slot) waits for the button
 * instead of being turned away. The same function the `undo_restore` case decides with
 * ({@link forkRefusal}), so the two cannot drift -- the Settings sections' own `*Busy` predicates. */
export function restoreBusy(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): boolean {
  return forkRefusal(state) !== null;
}

/** A fork that did not happen, said where the person is looking: in the rewind dialog when the
 * request was a rewind and the dialog is open (a transcript row would be hidden behind it), in the
 * transcript otherwise. `state` is the caller's own already-`appliedCount`-bumped state, with
 * `pendingIntent` already cleared when the failure is an answer. */
function failFork(state: AppState, restoring: boolean, text: string): [AppState, Effect[]] {
  if (restoring && state.forks.dialog !== null) {
    return [{ ...state, forks: forksWithDialogError(state.forks, text) }, []];
  }
  state.chat.push({ kind: "warning", text: `Could not fork this session. ${text}` });
  return [state, []];
}

/** Why a `websearch/key` request cannot be sent right now, as the sentence the Settings sheet
 * shows -- or `null` when it can. Two reasons, checked in this order: there is no connection to
 * send it on (a request would be dropped by `main.tsx` while `pendingIntent` stayed set, wedging
 * the slot until a reconnect), or the ordinary slot is held ({@link isOrdinarySlotBusy}). NOT
 * `entry.kind === "ready"`: the key belongs to the daemon, not to a session, so it can be set
 * before a session exists and with no model provider configured. */
function webSearchKeyRefusal(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): string | null {
  if (state.connection.type !== "connected") {
    return WEB_SEARCH_KEY_NOT_CONNECTED;
  }
  if (isOrdinarySlotBusy(state)) {
    return WEB_SEARCH_KEY_BUSY;
  }
  return null;
}

/** Whether a `websearch/key` request would be refused right now -- the Settings sheet disables its
 * Save and Remove buttons on exactly this, so a person is never offered a button the reducer will
 * decline, and the key they typed is not spent on a refusal. The same function the `websearch_key`
 * case decides with, so the two cannot drift. */
export function webSearchKeyBusy(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): boolean {
  return webSearchKeyRefusal(state) !== null;
}

/** The wire half of the `websearch_key` event: the one `websearch/key` request, `action` as its
 * params, or the refusal as the sheet's notice and nothing sent. `applied` is the caller's own
 * already-`appliedCount`-bumped state. Sending clears the previous notice at once, so a stale
 * failure is never shown beside a request that is already answering it. The key in a `set` action
 * is read from `action` into the effect and from nowhere else into anything. */
function sendWebSearchKey(applied: AppState, action: WebsearchKeyAction): [AppState, Effect[]] {
  const refusal = webSearchKeyRefusal(applied);
  if (refusal !== null) {
    return [{ ...applied, webSearchKey: { ...applied.webSearchKey, notice: refusal } }, []];
  }
  return [
    {
      ...applied,
      pendingIntent: { kind: "awaiting_websearch_key" },
      webSearchKey: { ...applied.webSearchKey, notice: null },
    },
    requestEffects([{ method: "websearch/key", params: action }]),
  ];
}

/** Why an `mcp/servers` request cannot be sent right now, as the sentence the Settings sheet shows --
 * or `null` when it can. The same two reasons, in the same order, as {@link webSearchKeyRefusal}
 * (the two rows share one slot and one sheet): no connection to send it on, or the ordinary slot is
 * held ({@link isOrdinarySlotBusy}). NOT `entry.kind === "ready"` either: the file belongs to the
 * daemon's state directory, not to a session, so the group works before a session exists and with
 * no model provider configured. */
function mcpServersRefusal(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): string | null {
  if (state.connection.type !== "connected") {
    return MCP_SERVERS_NOT_CONNECTED;
  }
  if (isOrdinarySlotBusy(state)) {
    return MCP_SERVERS_BUSY;
  }
  return null;
}

/** Whether an `mcp/servers` request would be refused right now -- the Settings sheet disables its
 * Save, Edit and Remove buttons on exactly this, so a person is never offered a button the reducer
 * will decline, and the values they typed are not spent on a refusal. The same function the
 * `mcp_servers` case decides with, so the two cannot drift. */
export function mcpServersBusy(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): boolean {
  return mcpServersRefusal(state) !== null;
}

/** The wire half of the `mcp_servers` event: the one `mcp/servers` request, `action` as its params,
 * or the refusal as the sheet's notice and nothing sent. `applied` is the caller's own
 * already-`appliedCount`-bumped state. Sending clears the previous notice at once, so a stale
 * failure is never shown beside a request that is already answering it. The env and header values
 * in a `save` action are read from `action` into the effect and from nowhere else into anything.
 *
 * Two cases of `list` are not refusals, because the Settings sheet asks for one the instant it
 * opens, right behind the key row's `websearch/key` `status`, and one slot takes one request at a
 * time (Global Constraint 7) -- refusing it would show "another request is still in flight" on
 * every open and leave the list empty:
 *   - while the key row's own request is in flight, the `list` WAITS for it (`queuedMcpList`) and
 *     goes out the instant that reply lands ({@link releaseQueuedMcpList});
 *   - while an `mcp/servers` request is in flight, it is DROPPED: that reply is the whole roster
 *     again (`Response::McpServers`), so a second `list` could only repeat it.
 * `save` and `remove` are never deferred or dropped: they are refused like any other request, and
 * the sheet greys their buttons on the same predicate ({@link mcpServersBusy}). */
function sendMcpServers(applied: AppState, action: McpServersAction): [AppState, Effect[]] {
  if (action.action === "list") {
    if (applied.pendingIntent?.kind === "awaiting_mcp_servers") {
      return [applied, []];
    }
    if (applied.connection.type === "connected" && applied.pendingIntent?.kind === "awaiting_websearch_key") {
      return [{ ...applied, queuedMcpList: true, mcpServers: { ...applied.mcpServers, notice: null } }, []];
    }
  }
  const refusal = mcpServersRefusal(applied);
  if (refusal !== null) {
    return [{ ...applied, mcpServers: { ...applied.mcpServers, notice: refusal } }, []];
  }
  return [
    {
      ...applied,
      pendingIntent: { kind: "awaiting_mcp_servers" },
      mcpServers: { ...applied.mcpServers, notice: null },
    },
    requestEffects([{ method: "mcp/servers", params: action }]),
  ];
}

/** Sends the `list` that {@link sendMcpServers} deferred, if there is one, now that the key row's
 * reply has freed the slot. A no-op otherwise, which is every reply but the first after the sheet
 * opens. */
function releaseQueuedMcpList(state: AppState): [AppState, Effect[]] {
  if (!state.queuedMcpList) {
    return [state, []];
  }
  return sendMcpServers({ ...state, queuedMcpList: false }, { action: "list" });
}

/** Why an `approval/remembered` request cannot be sent right now, as the sentence the Settings sheet
 * shows -- or `null` when it can. The same two reasons, in the same order, as
 * {@link mcpServersRefusal} (the sections of one sheet share one slot): no connection to send it on,
 * or the ordinary slot is held ({@link isOrdinarySlotBusy}). NOT `entry.kind === "ready"` either:
 * what is remembered belongs to the daemon's pin store, not to a session, so the section works
 * before a session exists and with no model provider configured. */
function rememberedApprovalsRefusal(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): string | null {
  if (state.connection.type !== "connected") {
    return REMEMBERED_APPROVALS_NOT_CONNECTED;
  }
  if (isOrdinarySlotBusy(state)) {
    return REMEMBERED_APPROVALS_BUSY;
  }
  return null;
}

/** Whether an `approval/remembered` request would be refused right now -- the Settings sheet disables
 * its Remove and Confirm buttons on exactly this, so a person is never offered a button the reducer
 * will decline. The same function the `remembered_approvals` case decides with, so the two cannot
 * drift. */
export function rememberedApprovalsBusy(state: Pick<AppState, "connection" | "turn" | "pendingIntent" | "entry">): boolean {
  return rememberedApprovalsRefusal(state) !== null;
}

/** The wire half of the `remembered_approvals` event: the one `approval/remembered` request, `action`
 * as its params, or the refusal as the sheet's notice and nothing sent. `applied` is the caller's own
 * already-`appliedCount`-bumped state. Sending clears the previous notice at once, so a stale
 * failure is never shown beside a request that is already answering it. The `id` of a `remove` is
 * read from `action` into the effect and from nowhere else into anything.
 *
 * Two cases of `list` are not refusals, for the reason {@link sendMcpServers} gives: the Settings
 * sheet asks for one the instant it opens, right behind the key row's `websearch/key` `status` and
 * the MCP `list`, and one slot takes one request at a time (Global Constraint 7) -- refusing it would
 * show "another request is still in flight" on every open and leave the section empty:
 *   - while the key row's request or the MCP list is in flight, the `list` WAITS for it
 *     (`queuedRememberedList`) and goes out when the sheet's own earlier requests have all been
 *     answered ({@link releaseQueuedLists}, {@link releaseQueuedRememberedList});
 *   - while an `approval/remembered` request is in flight, it is DROPPED: that reply is the whole
 *     list again (`Response::RememberedApprovals`), so a second `list` could only repeat it.
 * A `remove` is never deferred or dropped: it is refused like any other request, and the sheet greys
 * its buttons on the same predicate ({@link rememberedApprovalsBusy}). */
function sendRememberedApprovals(applied: AppState, action: RememberedApprovalsAction): [AppState, Effect[]] {
  if (action.action === "list") {
    const holding = applied.pendingIntent?.kind;
    if (holding === "awaiting_remembered_approvals") {
      return [applied, []];
    }
    if (applied.connection.type === "connected" && (holding === "awaiting_websearch_key" || holding === "awaiting_mcp_servers")) {
      return [{ ...applied, queuedRememberedList: true, rememberedApprovals: { ...applied.rememberedApprovals, error: null } }, []];
    }
  }
  const refusal = rememberedApprovalsRefusal(applied);
  if (refusal !== null) {
    return [{ ...applied, rememberedApprovals: { ...applied.rememberedApprovals, error: refusal } }, []];
  }
  return [
    {
      ...applied,
      pendingIntent: { kind: "awaiting_remembered_approvals" },
      rememberedApprovals: { ...applied.rememberedApprovals, error: null },
    },
    requestEffects([{ method: "approval/remembered", params: action }]),
  ];
}

/** Sends the `list` that {@link sendRememberedApprovals} deferred, if there is one, now that the
 * sheet's earlier requests have freed the slot. A no-op otherwise, which is every reply but the last
 * of the three the sheet asks for when it opens. */
function releaseQueuedRememberedList(state: AppState): [AppState, Effect[]] {
  if (!state.queuedRememberedList) {
    return [state, []];
  }
  return sendRememberedApprovals({ ...state, queuedRememberedList: false }, { action: "list" });
}

/** What the key row's reply frees, in the order the sheet asked: the MCP `list` first, and -- only
 * if that did not take the slot (there was none waiting, or it was refused) -- the remembered
 * approvals' `list`. When the MCP list does go out, the remembered one stays queued and is released
 * by that reply ({@link advanceIntent}'s `awaiting_mcp_servers` arm), so each reply sends at most the
 * one request the slot has room for. */
function releaseQueuedLists(state: AppState): [AppState, Effect[]] {
  const [afterMcp, mcpEffects] = releaseQueuedMcpList(state);
  if (afterMcp.pendingIntent !== null) {
    return [afterMcp, mcpEffects];
  }
  const [afterRemembered, rememberedEffects] = releaseQueuedRememberedList(afterMcp);
  return [afterRemembered, [...mcpEffects, ...rememberedEffects]];
}

/** The mode chip's fixed cycle (auto-mode-plan.md Task 9): `ask -> auto -> plan -> ask`, ratified
 * as this exact order, not "the only possible total mapping" the way a two-arm toggle's own
 * opposite-of-the-current-value was -- a three-arm cycle has other total mappings, and this one
 * is the one this plan chose. `ui/ModeChip.tsx`'s own click/keyboard dispatches `set_mode` with
 * no payload (`AppEvent`'s own doc: resolved HERE, not by the caller); this is what resolves it
 * against {@link AppState.mode}. A mapped-type `Record`, not a ternary/chain of `if`s, so a
 * fourth `PermissionMode` arm would be a TYPE ERROR here rather than a silently wrong cycle step
 * -- the same Global Constraint 22 discipline `ui/Transcript.tsx`'s own `PERMISSION_MODE_LABEL`
 * and `ui/ModeChip.tsx`'s own label record already apply. Renamed from the two-arm era's
 * `TOGGLE_TARGET`: "toggle" implied a single OTHER value, which stopped being true the moment a
 * third arm existed. */
const NEXT_MODE: { readonly [K in PermissionMode]: PermissionMode } = {
  ask: "auto",
  auto: "plan",
  plan: "ask",
};

/** UI fix-up (2026-09-03, items 1+2): whether it is actually safe to append a NEW
 * client-authored item at the chat log's tail -- `entry.kind === "ready"` names a SESSION, but
 * says nothing about whether THIS client has finished receiving the backlog that already
 * existed when that session became known. `SessionSummary.next_seq` ("the `Seq` the next
 * append will mint") is read off `entry.summary` at the moment `entry` became ready either
 * way -- `runtime/entry.ts`'s own cold-start sequence sets it from the `session_created`/
 * `session_resumed` reply that immediately preceded the `stream/subscribe` that made it ready,
 * and `advanceIntent`'s switch/new/resume chain (`installSessionForSwitch`) sets it from that
 * SAME reply a step earlier still (before `stream/subscribe` is even sent) -- so both paths are
 * covered by the identical check, with no need to fix either's own "ready" timing: an event
 * with `seq >= next_seq` did not exist yet when the session became known, so this client is
 * caught up with everything that DID exist once its own `seqHigh` (Task 16's watermark, mirrored
 * onto `AppState` by the `stream_event` case) reaches `next_seq - 1`.
 *
 * A brand new session's own `Preamble` (the transcript's `session_start` row) is always seq 0,
 * so `next_seq` is always at least 1 by the time any client can observe the session at all --
 * catching up therefore always means seeing AT LEAST that one event first, which is exactly
 * what keeps a fresh local echo from ever landing ahead of it (item 1's own defect). Monotonic
 * once true (`seqHigh` only ever grows), so there is nothing to cache: reading `next_seq` fresh
 * off `entry.summary` each call is exactly as correct as capturing a target once. */
export function sessionCaughtUpToReady(state: Pick<AppState, "entry" | "seqHigh">): boolean {
  return state.entry.kind === "ready" && (state.seqHigh ?? -1) >= state.entry.summary.next_seq - 1;
}

/** UI fix-up (2026-09-03): sends the ONE draft a `submit_turn` deferred into
 * {@link AppState.queuedBeforeReady} because it was not yet safe to act on, the instant it
 * becomes safe -- mirrors `submit_turn`'s own ordinary-submit branch (push the pending echo,
 * fire `turn/submit`, occupy the slot) rather than duplicating a second copy of that shape.
 * A no-op (returning the two fields unchanged) when nothing is queued or {@link
 * sessionCaughtUpToReady} still reads `false` -- callers pass this straight through into their
 * own return value either way, so a still-not-safe call costs nothing beyond reading two
 * fields. Mutates `state.chat` in place on the safe path, exactly like every other branch in
 * this file that pushes an echo. */
function flushQueuedBeforeReady(state: AppState): [Pick<AppState, "queuedBeforeReady" | "turn">, Effect[]] {
  if (state.queuedBeforeReady === null || !sessionCaughtUpToReady(state) || state.entry.kind !== "ready") {
    return [{ queuedBeforeReady: state.queuedBeforeReady, turn: state.turn }, []];
  }
  const text = state.queuedBeforeReady;
  const session = state.entry.summary.id;
  state.chat.pushPendingEcho(text);
  return [
    { queuedBeforeReady: null, turn: "running" },
    // Bare `textContent`, not `contentBlocksFor`: a draft deferred here was typed before any
    // session existed, long before anything could have been staged in `pendingAttachments`
    // against one (`AppState.pendingAttachments`'s own doc -- `blob/put` needs a session to
    // attach to), the same "no attachment" shape a mid-turn steer or `queuedSubmit`'s own queued
    // line already uses for the identical reason.
    requestEffects([turnSubmitRequest(state, session, textContent(text))]),
  ];
}

/** `App::switch_session` (`app.rs:819-840`) and `App::create_session_chain`
 * (`app.rs:874-`, both ported): the shared "unsubscribe the current session if watching, then
 * `nextStep`" shape every sidebar/`/new`/`/model` action starts from. `nextStep` is either a
 * `session/resume` (switch) or a `session/create` (new/model) request, decided by the caller;
 * `whenUnsubscribed`/`whenNotSubscribed` are the two `PendingIntent`s to install depending on
 * whether an unsubscribe actually had to go on the wire first. */
function startChain(
  state: AppState,
  nextStep: RequestBody,
  whenUnsubscribed: PendingIntent,
  whenNotSubscribed: PendingIntent,
): [AppState, Effect[]] {
  if (isOrdinarySlotBusy(state)) {
    // Global Constraint 7: only one ordinary request in flight. `issue_request`'s own refusal
    // (`app.rs:738-808`), ported: refused with a notice and nothing is stashed -- unlike a
    // submit, this is never queued (there is no "queued switch" concept in this spec).
    state.chat.push({
      kind: "notice",
      text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
    });
    return [state, []];
  }
  if (state.entry.kind === "ready") {
    const session = state.entry.summary.id;
    const effects = requestEffects([{ method: "stream/unsubscribe", params: { session } }]);
    return [{ ...state, pendingIntent: whenUnsubscribed }, effects];
  }
  const effects = requestEffects([nextStep]);
  return [{ ...state, pendingIntent: whenNotSubscribed }, effects];
}

/** The wire half of `/skill <name> [args]` (or its `/<name>` sugar), already resolved against
 * the known catalog by `ui/App.tsx`'s own `resolveSlashLine` (skills.md §10.1, skills-plan.md
 * Task 16): `turn/submit` with EMPTY content and one `SkillInvocation` -- `crates/tui/src/
 * app.rs`'s own `submit_skill`, ported. Deliberately its own refuse-rather-than-steer-or-queue
 * checks (that source's own comment: "there is no human text to locally echo"), unlike
 * `submit_turn`'s three-way branch -- a skill invocation is always a FRESH ordinary submit,
 * refused outright when the slot is busy (own OR a bystander's turn, `turnIsRunning`) rather
 * than queued, since there is no pending echo for a later drain to re-send.
 *
 * Factored out of `case "submit_skill"` so a submission DEFERRED behind the composer's own `/`
 * menu's in-flight catalog refresh (`case "submit_skill"`'s own `queuedSkillSubmit` doc; the
 * race: the menu opens, and its `skill/list` refetches, the instant a `/`-prefixed draft exists
 * at all, so a fully-typed `/skill name args` line can reach Enter before that refresh's own
 * reply frees the ordinary slot, Global Constraint 7) can be retried BYTE-IDENTICALLY the moment
 * `advanceIntent`'s own `awaiting_skills` arm frees it, rather than a second, drifting copy of
 * these checks living there. `applied` is the caller's own already-`appliedCount`-bumped state
 * (this function never bumps it a second time) -- mutates `applied.chat` in place for a refusal
 * notice, exactly like every other caller in this file. */
function sendSkillInvocation(applied: AppState, name: string, args: string | null): [AppState, Effect[]] {
  if (applied.connection.type !== "connected") {
    applied.chat.push({
      kind: "notice",
      text: "not connected — nothing was sent. Your message stays in the composer; try again once reconnected.",
    });
    return [applied, []];
  }
  if (applied.entry.kind !== "ready") {
    const notice = entryNoticeFor(applied.entry);
    if (notice !== null) {
      applied.chat.push({ kind: "notice", text: notice.sentence });
    } else {
      applied.chat.push({ kind: "notice", text: "no session yet — still connecting" });
    }
    return [applied, []];
  }
  if (turnIsRunning(applied) || isOrdinarySlotBusy(applied)) {
    applied.chat.push({
      kind: "notice",
      text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
    });
    return [applied, []];
  }
  const session = applied.entry.summary.id;
  return [
    { ...applied, turn: "running" },
    requestEffects([turnSubmitRequest(applied, session, [], [{ name, arguments: args }])]),
  ];
}

/** `App::switch_session`'s own no-op guard: switching to the session already on screen does
 * nothing (`app.rs:820-822`). */
function switchSession(state: AppState, target: SessionId): [AppState, Effect[]] {
  if (state.entry.kind === "ready" && state.entry.summary.id === target) {
    return [state, []];
  }
  return startChain(
    state,
    { method: "session/resume", params: { session: target } },
    { kind: "awaiting_unsubscribe_for_resume", target },
    { kind: "awaiting_resume", fromSeq: 0 as Seq },
  );
}

/** `App::create_session_chain` (`/new`, the sidebar's "new", and `/model` switches alike): the
 * process cwd, always `connected.workspace` verbatim -- the one place this reducer originates a
 * `cwd` string, mirroring `runtime/entry.ts`'s own `session/create` step. */
function createSessionChain(state: AppState, model: string, isModelSwitch: boolean): [AppState, Effect[]] {
  const cwd = state.connected?.workspace ?? "";
  return startChain(
    state,
    { method: "session/create", params: { cwd, model, parent: null, forked_from: null } },
    { kind: "awaiting_unsubscribe_for_create", model, isModelSwitch },
    { kind: "awaiting_create", isModelSwitch },
  );
}

/** The roster-default model for a plain `/new`/sidebar-new chain (`App::default_model`,
 * ported): the FIRST entry of whatever roster `models/list` returned at entry -- "default
 * first" is that response's own documented order (`generated/Response.ts`'s own doc comment on
 * `Response::Models`), so no re-sorting happens here. `""` when the roster is somehow empty
 * (unreachable in practice: `entry.kind === "ready"` implies a non-empty roster, since
 * `runtime/entry.ts`'s own `start` short-circuits an empty one to `no_provider` before a session
 * can ever exist) -- an honest, harmless fallback rather than a thrown exception mid-chain. */
function defaultModel(models: readonly ModelProfileView[]): string {
  return models[0]?.name ?? "";
}

/** Advances a `PendingIntent` chain by one reply -- the switch/new/model/close/reattach analogue
 * of `runtime/entry.ts`'s own `advance`, kept as a SEPARATE function (not folded into `advance`
 * itself) because it mutates session-scoped `AppState` fields `entry.ts` has no business
 * touching, and because a reply that fails mid-chain renders the RPC error and abandons the
 * chain here -- `entry.ts`'s own failure path is a different, terminal `EntryState`, which would
 * be the wrong shape for a chain that starts only once a session already exists. */
function advanceIntent(state: AppState, intent: PendingIntent, outcome: Outcome): [AppState, Effect[]] {
  if (intent.kind === "reading_context") {
    const { session, seq, fromSeq } = intent;
    const released = { ...state, pendingIntent: null };
    if (state.inspected?.seq !== seq || state.entry.kind !== "ready" || state.entry.summary.id !== session) {
      return [{ ...released, inspected: null }, []];
    }
    const unavailable = (error: string): [AppState, Effect[]] =>
      [{ ...released, inspected: {seq, view: null, error} }, []];
    if (!outcome.ok) return unavailable(outcome.error.message);
    const response = outcome.value;
    if (response.type !== "events") return unavailable("The session log is unavailable.");
    const page = response.events;
    const last = page.at(-1);
    if (!last || last.seq > seq || page.some((e, i) => e.session !== session || e.seq !== fromSeq + i)) {
      return unavailable("Incomplete history. The request cannot be reconstructed.");
    }
    const events = intent.events.concat(page.filter(({body}) => "surface" in body ||
      body.journal.type === "skill_expanded" || body.journal.type === "request_started"));
    if (last.seq === seq) {
      const view = reconstruct(events, seq);
      return view ? [{ ...released, inspected: {seq, view} }, []] : unavailable("The request marker is missing.");
    }
    const next = (last.seq + 1) as Seq;
    return [{ ...state, pendingIntent: { ...intent, events, fromSeq: next } },
      requestEffects([{method: "log/events", params: {session, from_seq: next,
        limit: Math.min(LOG_EXPORT_PAGE_SIZE, seq - last.seq), kinds: null}}])];
  }
  // `awaiting_turn_diff` is handled entirely separately (see {@link advanceTurnDiff}'s own doc
  // for why): its failure path is not the generic "push an error notice and abandon" every other
  // chain step below uses. This `if` narrows `intent` for the rest of the function, so the
  // `switch` below never needs a case for this kind at all.
  if (intent.kind === "awaiting_turn_diff") {
    return advanceTurnDiff(state, intent, outcome);
  }
  // `awaiting_blob_put` is pulled out the SAME way, and for the same reason (`advanceBlobPut`'s
  // own doc): the 2026-09-19 multi-image batch's queue means even a FAILED upload must advance to
  // whatever the human staged behind it, which the generic `!outcome.ok` branch immediately below
  // (shared by every other `PendingIntent` kind) has no way to do -- it only ever clears
  // `pendingIntent` and stops.
  if (intent.kind === "awaiting_blob_put") {
    return advanceBlobPut(state, intent, outcome);
  }
  // `awaiting_websearch_key` is pulled out the same way, for the same reason as `awaiting_turn_diff`
  // above: its failure path is not the generic "push an error row into the transcript and abandon"
  // below. A refused key request is about the Settings sheet the person is looking at, so the
  // failure becomes that sheet's notice ({@link webSearchKeyAfterReply}) and the transcript is left
  // alone -- a failed `set` must not leave a row in the chat history of whatever session is on
  // screen, which is also where a key a daemon had echoed would otherwise persist.
  if (intent.kind === "awaiting_websearch_key") {
    // The reply frees the slot for the `list`s the Settings sheet asked for right behind this
    // request, if it did ({@link sendMcpServers}, {@link sendRememberedApprovals}): the MCP one
    // goes out now, and the remembered approvals' waits for that one's reply.
    return releaseQueuedLists({
      ...state,
      pendingIntent: null,
      webSearchKey: webSearchKeyAfterReply(state.webSearchKey, outcome),
    });
  }
  // `awaiting_mcp_servers` is pulled out for the identical reason: the "MCP servers" group's own
  // failure is its notice, not a transcript row, and a refused `save` must leave nothing in the chat
  // history of whatever session is on screen -- the daemon's text may name the server definition
  // the person was typing. Its reply frees the slot for the remembered approvals' `list`, if the
  // sheet asked for one behind it.
  if (intent.kind === "awaiting_mcp_servers") {
    return releaseQueuedRememberedList({
      ...state,
      pendingIntent: null,
      mcpServers: mcpServersAfterReply(state.mcpServers, outcome),
    });
  }
  // `awaiting_remembered_approvals`, the same again: the section's failure -- a `remove` of an id
  // the store does not have is the one a person will meet -- is its notice, shown in the sheet the
  // person is looking at, never a row in the transcript of whatever session is on screen.
  if (intent.kind === "awaiting_remembered_approvals") {
    return [
      { ...state, pendingIntent: null, rememberedApprovals: rememberedApprovalsAfterReply(state.rememberedApprovals, outcome) },
      [],
    ];
  }
  // `awaiting_fork` is pulled out for the reason `awaiting_turn_diff` is: a refused fork is the
  // rewind dialog's notice, not a row in the transcript behind it ({@link advanceFork}).
  if (intent.kind === "awaiting_fork") {
    return advanceFork(state, intent, outcome);
  }
  // `awaiting_undo_restore`, the same again: an Undo or Redo the daemon refused is the banner's own
  // sentence, in the place the person clicked, and a transcript row of the daemon's text would be
  // the only record of it.
  if (intent.kind === "awaiting_undo_restore") {
    return [{ ...state, pendingIntent: null, forks: forksAfterUndoReply(state.forks, intent.fork, outcome) }, []];
  }
  if (!outcome.ok) {
    state.chat.push({ kind: "error", error: outcome.error });
    return [{ ...state, pendingIntent: null }, []];
  }
  const response = outcome.value;
  const models = state.entry.kind === "ready" ? state.entry.models : [];

  switch (intent.kind) {
    case "awaiting_unsubscribe_for_resume": {
      if (response.type !== "unsubscribed") {
        return [state, []];
      }
      const effects = requestEffects([{ method: "session/resume", params: { session: intent.target } }]);
      return [{ ...state, pendingIntent: { kind: "awaiting_resume", fromSeq: 0 as Seq } }, effects];
    }
    case "awaiting_unsubscribe_for_create": {
      if (response.type !== "unsubscribed") {
        return [state, []];
      }
      const cwd = state.connected?.workspace ?? "";
      const effects = requestEffects([
        { method: "session/create", params: { cwd, model: intent.model, parent: null, forked_from: null } },
      ]);
      return [{ ...state, pendingIntent: { kind: "awaiting_create", isModelSwitch: intent.isModelSwitch } }, effects];
    }
    case "awaiting_resume": {
      if (response.type !== "session_resumed") {
        return [state, []];
      }
      const next = installSessionForSwitch(state, response.summary, models);
      if (response.repaired.length > 0) {
        pushRepairNotice(next.chat, response.repaired.length);
      }
      const effects = requestEffects([
        { method: "stream/subscribe", params: { session: response.summary.id, from_seq: intent.fromSeq } },
      ]);
      return [
        { ...next, pendingIntent: { kind: "awaiting_subscribe", fromSeq: intent.fromSeq }, sessions: sortedSessions(upsertSession(state.sessions, response.summary)) },
        effects,
      ];
    }
    case "awaiting_create": {
      if (response.type !== "session_created") {
        return [state, []];
      }
      const next = installSessionForSwitch(state, response.summary, models);
      if (intent.isModelSwitch) {
        next.chat.push({ kind: "notice", text: `switched to ${state.modelSwitch ?? response.summary.model} — this is a new session (a session's model is fixed at creation)` });
      }
      const effects = requestEffects([
        { method: "stream/subscribe", params: { session: response.summary.id, from_seq: 0 as Seq } },
      ]);
      return [
        {
          ...next,
          pendingIntent: { kind: "awaiting_subscribe", fromSeq: 0 as Seq },
          modelSwitch: null,
          sessions: sortedSessions(upsertSession(state.sessions, response.summary)),
        },
        effects,
      ];
    }
    // The fork's second step, `awaiting_create`'s own shape: the source is unsubscribed, so the fork
    // the daemon made (its summary rode in on the intent) is installed and subscribed from the start.
    // Its copied events replay first, then the new session's own.
    case "awaiting_unsubscribe_for_fork": {
      if (response.type !== "unsubscribed") {
        return [state, []];
      }
      const next = installSessionForSwitch(state, intent.summary, models);
      const effects = requestEffects([
        { method: "stream/subscribe", params: { session: intent.summary.id, from_seq: 0 as Seq } },
      ]);
      return [
        {
          ...next,
          pendingIntent: { kind: "awaiting_subscribe", fromSeq: 0 as Seq },
          sessions: sortedSessions(upsertSession(state.sessions, intent.summary)),
        },
        effects,
      ];
    }
    case "awaiting_subscribe": {
      if (response.type !== "subscribed") {
        return [state, []];
      }
      return [{ ...state, pendingIntent: null }, []];
    }
    case "awaiting_reattach_resume": {
      if (response.type !== "session_resumed") {
        return [state, []];
      }
      // Reattach preserves the transcript -- unlike `installSessionForSwitch`, only `entry`'s
      // own summary is refreshed (Task 16, spec §4.5/§4.6).
      const refreshedEntry: AppState["entry"] = { kind: "ready", models, summary: response.summary };
      if (response.repaired.length > 0) {
        pushRepairNotice(state.chat, response.repaired.length);
      }
      const fromSeq = ((state.seqHigh ?? -1) + 1) as Seq;
      const effects = requestEffects([
        { method: "stream/subscribe", params: { session: response.summary.id, from_seq: fromSeq } },
      ]);
      return [
        {
          ...state,
          entry: refreshedEntry,
          pendingIntent: { kind: "awaiting_reattach_subscribe" },
          sessions: sortedSessions(upsertSession(state.sessions, response.summary)),
        },
        effects,
      ];
    }
    case "awaiting_reattach_subscribe": {
      if (response.type !== "subscribed") {
        return [state, []];
      }
      return [{ ...state, pendingIntent: null }, []];
    }
    case "awaiting_close": {
      if (response.type !== "session_closed") {
        return [state, []];
      }
      const effects = requestEffects([{ method: "session/list", params: { limit: 50, cwd: null, hidden: state.sessionListFilter } }]);
      return [{ ...state, pendingIntent: { kind: "awaiting_refresh_sessions" } }, effects];
    }
    case "awaiting_refresh_sessions": {
      if (response.type !== "sessions") {
        return [state, []];
      }
      return [{ ...state, sessions: sortedSessions(response.sessions), pendingIntent: null }, []];
    }
    // gui.md §8 item 8's own reply (landed 2026-09-19): `applySessionHidden` is the SAME
    // projection `stream_event`'s own `session_hidden` fan-out arm applies, so this client's own
    // delete and one it merely observes update `state.sessions` identically. `target` (from the
    // intent, not the reply -- `Response::SessionDeleted` names only `session`/`seq`) is what
    // lets this arm tell whether the row it just hid was the one on screen.
    case "awaiting_delete": {
      if (response.type !== "session_deleted") {
        return [state, []];
      }
      const target = intent.target;
      const sessions = applySessionHidden(state.sessions, target, state.sessionListFilter);
      const teamHistory = hideTeams(state, target);
      const wasActive = state.entry.kind === "ready" && state.entry.summary.id === target;
      if (!wasActive) {
        return [{ ...state, sessions, teamHistory, pendingIntent: null }, []];
      }
      // The deleted row was the one on screen: no dangling subscription (spec, this task's own
      // brief) -- hand off to the SAME switch/new chains the sidebar's own row click and "+ New
      // session" button already drive. Both start with `stream/unsubscribe` (`startChain`), so
      // clearing `pendingIntent` here and letting either run is what actually closes the
      // subscription, not a separate unsubscribe call of this arm's own.
      const cleared = { ...state, sessions, teamHistory, pendingIntent: null };
      const next = sortedSessions(sessions.filter((s) => s.id !== target))[0] ?? null;
      if (next !== null) {
        return switchSession(cleared, next.id);
      }
      // Nothing left to look at: the empty-sidebar case falls back to the exact chain "+ New
      // session" already runs, rather than inventing a fourth `entry.ts` terminal state for
      // "every session gone" -- `entry.ts`'s own three honest-empty states (`no_workspace`/
      // `no_provider`/`failed`) describe the COLD-START handshake (this task's brief scope
      // fence: zero changes to `runtime/entry.ts`), not a mid-session event this reducer already
      // has a working answer for.
      return cleared.entry.kind === "ready" ? createSessionChain(cleared, defaultModel(cleared.entry.models), false) : [cleared, []];
    }
    // `awaiting_blob_put` is handled entirely by `advanceBlobPut` above, pulled out of this
    // switch the same way `awaiting_turn_diff` already was -- there is no case for it here.
    // `/compact`'s own reply (compaction.md §9.1 item 2, compaction-plan.md Task 12): every
    // `CompactionOutcome` variant renders its own sentence ({@link compactionOutcomeSentence}) as
    // a chat notice. `Compacted`'s own `Shadow`(s) also land their own `compacted` row(s), via
    // the ordinary event-stream projection (`projection/chat.ts`'s `shadow` case) -- this notice
    // is the command's OWN confirmation, not a duplicate of that permanent row: one shows
    // immediately as feedback for the click, the other is the log's own permanent record.
    case "awaiting_compact": {
      if (response.type !== "compacted") {
        // Unreachable against a real server, the same defensive-no-op shape every other
        // `response.type !== ...` guard in this file uses (Global Constraint 7 guarantees no
        // other ordinary request can interleave with this `PendingIntent`).
        return [state, []];
      }
      state.chat.push({ kind: "notice", text: compactionOutcomeSentence(response.outcome) });
      return [{ ...state, pendingIntent: null }, []];
    }
    // The mode chip's own reply (permission-modes-plan.md Task 9, permission-modes.md §6.1/§6.2):
    // `Response::ModeSet.mode` is the mode just requested, carried back verbatim whether or not
    // it took effect immediately -- `pending` is what tells the two apart (§7.1). `pending: false`
    // advances the fold's own effective value right here, matching what the SAME change's own
    // `PermissionModeChanged { pending: false }` journal event will separately re-apply the
    // instant it streams back (idempotent -- both paths agree on the same value). `pending: true`
    // records only the outstanding target ({@link AppState.modePendingTo}) so the chip can render
    // "<mode> · next turn" until the turn-start capture appends the matching non-pending twin
    // (folded by `stream_event` above, not here) -- no chat notice either way, the same "quiet"
    // reply shape `awaiting_skills`'s own doc states for menu-populating data, since the chip
    // itself is the confirmation a human watching for one needs.
    case "awaiting_set_mode": {
      if (response.type !== "mode_set") {
        // Unreachable against a real server, the same defensive-no-op shape every other
        // `response.type !== ...` guard in this file uses (Global Constraint 7 guarantees no
        // other ordinary request can interleave with this `PendingIntent`).
        return [state, []];
      }
      return [
        {
          ...state,
          pendingIntent: null,
          mode: response.pending ? state.mode : response.mode,
          modePendingTo: response.pending ? response.mode : null,
        },
        [],
      ];
    }
    // The composer's own `/` menu's own reply (skills.md §10.2, skills-plan.md Task 16): a plain
    // passthrough into {@link AppState.skills} -- no chat item, no notice, exactly like
    // `awaiting_blob_put`'s own "quiet" reply above (this is menu-populating data, not a
    // user-visible event in its own right).
    case "awaiting_skills": {
      if (response.type !== "skills") {
        // Unreachable against a real server, the same defensive-no-op shape every other
        // `response.type !== ...` guard in this file uses.
        return [state, []];
      }
      const skills: SkillsCatalog = {
        listed: response.listed,
        skipped: response.skipped,
        roots: response.roots,
        catalogDigestAtSessionStart: response.catalog_digest_at_session_start,
        catalogDigestNow: response.catalog_digest_now,
      };
      const withCatalog: AppState = { ...state, pendingIntent: null, skills };
      // The race `case "submit_skill"`'s own `queuedSkillSubmit` doc names: THIS reply is what
      // frees the ordinary slot a deferred `/skill` submission was waiting on -- retried here,
      // byte-identically, via the SAME {@link sendSkillInvocation} `case "submit_skill"` itself
      // calls, so the human's Enter press is honored the instant it is safe to, with no second
      // keystroke required. `queuedSkillSubmit` is cleared first regardless of the outcome below
      // (a stale queue entry must never survive past its one retry, the same "consumed, not
      // re-armed" shape `submit_turn`'s own drain gives `queuedSubmit`).
      if (withCatalog.queuedSkillSubmit === null) {
        return [withCatalog, []];
      }
      const queued = withCatalog.queuedSkillSubmit;
      return sendSkillInvocation({ ...withCatalog, queuedSkillSubmit: null }, queued.name, queued.arguments);
    }
    // The `Session log ⤓` export loop's own reply (observability.md §4.7, observability-plan.md
    // Task 5): fold this page into the intent's own `buffer` (JSONL: one `JSON.stringify(event)`
    // line each, `events::write_jsonl`'s own shape, ported), advance `fromSeq` past the last
    // event actually returned (NEVER from `response.next_seq` -- "the `Seq` the next append will
    // mint," not "the next page's start," the identical correction `app.rs:204-209`'s own doc
    // makes for the TUI's port), and decide what happens next exactly the way
    // `App::on_response`'s `Response::Events` arm does: a page shorter than `pageLimit` is the
    // last one -- emit `download_text` and free the slot; otherwise request the next page and
    // stay `awaiting_log_export`. A generic `outcome.ok === false` above already handles
    // failure the honest way §4.7 asks for -- "an ordinary notice, never a silent no-op" -- by
    // pushing the RPC error to chat and clearing `pendingIntent`, which drops the partial buffer
    // exactly as the TUI's own inherited-cost note says a failed export must (nothing here
    // retries or resumes a partial page).
    case "awaiting_log_export": {
      if (response.type !== "events") {
        // Unreachable against a real server, the same defensive no-op shape every other
        // `response.type !== ...` guard in this file uses.
        return [state, []];
      }
      const jsonl = response.events.map((one) => `${JSON.stringify(one)}\n`).join("");
      const buffer = intent.buffer + jsonl;
      const count = intent.count + response.events.length;
      const lastEvent = response.events.at(-1);
      const fromSeq = lastEvent !== undefined ? ((lastEvent.seq + 1) as Seq) : intent.fromSeq;
      if (response.events.length < intent.pageLimit) {
        return [
          { ...state, pendingIntent: null },
          [{ type: "download_text", filename: `hephaestus-${intent.session}-log.jsonl`, mimeType: "application/x-ndjson", text: buffer }],
        ];
      }
      const effects = requestEffects([
        { method: "log/events", params: { session: intent.session, from_seq: fromSeq, limit: intent.pageLimit, kinds: null } },
      ]);
      return [
        {
          ...state,
          pendingIntent: { kind: "awaiting_log_export", session: intent.session, fromSeq, buffer, count, page: intent.page + 1, pageLimit: intent.pageLimit },
        },
        effects,
      ];
    }
    default:
      return assertNever(intent);
  }
}

/** `turn/diff`'s own reply handling (Task 11, diffs.md §5.5/§6.3) -- kept OUT of
 * {@link advanceIntent}'s own switch because its failure path is not the generic "push an error
 * notice and abandon" every other chain step there uses: a `no_snapshot` `ErrorData`
 * (diffs.md §5.5) is an HONEST, PERMANENT answer for this `(session, turn)` (§4.1: the refs a
 * capture named do not come back once gone), so it transitions {@link AppState.diffs}'s own
 * entry to the reason rather than rendering a chat error -- and, per Task 11's own "Tests first"
 * item 4, never touches `state.chat` at all: the `workspace_snapshotted` `ChatItem` the
 * projection already built from the log event is a separate, purely event-derived store
 * (`projection/chat.ts`'s own module doc; `runtime/diffs.ts`'s own doc restates why), and
 * nothing here clears or rewrites its manifest. Any OTHER error (a transport-level `RpcError`
 * unrelated to §5.5's typed reason) keeps the generic chat rendering AND clears the `loading`
 * entry, since that is not a resolved answer -- a later fetch of the same turn must be free to
 * try again. */
function advanceTurnDiff(
  state: AppState,
  intent: Extract<PendingIntent, { kind: "awaiting_turn_diff" }>,
  outcome: Outcome,
): [AppState, Effect[]] {
  const key = diffKey(intent.session, intent.turn);
  if (!outcome.ok) {
    const data = outcome.error.data;
    const diffs = new Map(state.diffs);
    if (data !== null && data.kind === "no_snapshot") {
      diffs.set(key, { kind: "no_snapshot", reason: data.reason });
      return [{ ...state, pendingIntent: null, diffs }, []];
    }
    diffs.delete(key);
    state.chat.push({ kind: "error", error: outcome.error });
    return [{ ...state, pendingIntent: null, diffs }, []];
  }
  const response = outcome.value;
  if (response.type !== "turn_diff") {
    // Unreachable against a real server: this `PendingIntent` is only ever installed alongside
    // the `turn/diff` request it names, and Global Constraint 7 guarantees no other ordinary
    // request can interleave with it. A defensive no-op, mirroring every other
    // `response.type !== ...` guard in this file.
    return [state, []];
  }
  const diffs = new Map(state.diffs);
  diffs.set(key, {
    kind: "loaded",
    diff: {
      base: response.base,
      head: response.head,
      text: response.text,
      truncated: response.truncated,
      omittedFiles: response.omitted_files,
      totalBytes: response.total_bytes,
    },
  });
  return [{ ...state, pendingIntent: null, diffs }, []];
}

/** `session/fork`'s own reply (the T1c brief), pulled out of {@link advanceIntent}'s switch the way
 * {@link advanceTurnDiff} is, because its failure path is not the generic "push an error row into the
 * transcript and abandon": a refused REWIND is the dialog's notice (it stays open, so the person can
 * read why and try again), and a plain fork's is a warning that says what was being done. The raw
 * `RpcError` never reaches the transcript.
 *
 * On `session_forked` the new session joins the roster at once (the daemon's summary, so its card has
 * a title, a model and `forked_from`), the dialog closes, the restore -- present exactly when files
 * were put back -- becomes the new session's banner, and the message text becomes its composer seed.
 * Then the switch, exactly as after `session/create`: unsubscribe from the session on screen
 * (`awaiting_unsubscribe_for_fork`), and on that reply install the fork and subscribe to it from the
 * start. The unsubscribe comes AFTER the fork, not before: a refused fork leaves the person on a live
 * transcript, which `awaiting_create`'s order (unsubscribe first) would not. */
function advanceFork(
  state: AppState,
  intent: Extract<PendingIntent, { kind: "awaiting_fork" }>,
  outcome: Outcome,
): [AppState, Effect[]] {
  const cleared: AppState = { ...state, pendingIntent: null };
  if (!outcome.ok) {
    return failFork(cleared, intent.restoring, forkFailureText(outcome.error, { restoring: intent.restoring, source: intent.source }));
  }
  const response = outcome.value;
  if (response.type !== "session_forked") {
    return failFork(cleared, intent.restoring, UNEXPECTED_FORK_REPLY);
  }
  const { summary, restored } = response;
  const sessions = sortedSessions(upsertSession(state.sessions, summary));
  const forks = forksAfterFork(state.forks, summary.id, restored, intent.draft);
  if (state.entry.kind !== "ready") {
    // Unreachable: a fork is asked for from a session on screen. Kept honest rather than throwing --
    // the new session is in the roster, and the person can open it from there.
    return [{ ...cleared, sessions, forks }, []];
  }
  const effects = requestEffects([{ method: "stream/unsubscribe", params: { session: state.entry.summary.id } }]);
  return [{ ...state, sessions, forks, pendingIntent: { kind: "awaiting_unsubscribe_for_fork", summary } }, effects];
}

/** `awaiting_blob_put`'s own reply arm, pulled out of `advanceIntent`'s switch the same way
 * `advanceTurnDiff` already is, and for the analogous reason: the 2026-09-19 multi-image batch's
 * queue (`paste_image`'s own widened Refusal 3) means EITHER outcome -- confirmed or failed --
 * must advance to whatever the human staged behind this one, which the generic `!outcome.ok`
 * branch `advanceIntent` uses for every other `PendingIntent` kind has no way to do (it only ever
 * clears `pendingIntent` and stops). `intent.localId` names the ONE entry of
 * `state.pendingAttachments` this specific `blob/put` was for (`PendingAttachment`'s own doc on
 * why `localId`, not position, is the match key) -- both branches below look it up by that id,
 * never by assuming it is still at any particular array index. */
function advanceBlobPut(state: AppState, intent: Extract<PendingIntent, { kind: "awaiting_blob_put" }>, outcome: Outcome): [AppState, Effect[]] {
  if (!outcome.ok) {
    state.chat.push({ kind: "error", error: outcome.error });
    // The failed entry is dropped rather than left showing "uploading" forever -- the
    // single-slot batch's own behaviour on a failed paste was exactly this (the strip reverted
    // to nothing staged, since `pendingAttachment` never left `null`); this restates it for one
    // entry of a list instead of the whole slot.
    const remaining = state.pendingAttachments.filter((a) => a.localId !== intent.localId);
    return advanceAttachmentQueue(state, remaining, []);
  }
  const response = outcome.value;
  if (response.type !== "blob_stored") {
    // Unreachable against a real server (Global Constraint 7 -- the same reasoning
    // `advanceTurnDiff`'s own sibling guard states above), kept as a defensive no-op.
    return [state, []];
  }
  // Ruling B4: the staged image is built from the SERVER's own echoed facts (hash, mime, width,
  // height), never from the entry's own client-measured ones -- unchanged from the single-slot
  // batch.
  const image: ChatImage = { hash: response.hash, mime: response.mime, width: response.width, height: response.height };
  const stillPresent = state.pendingAttachments.some((a) => a.localId === intent.localId);
  const afterConfirm: readonly PendingAttachment[] = stillPresent
    ? state.pendingAttachments.map((a): PendingAttachment => (a.localId === intent.localId ? { localId: intent.localId, status: "staged", image } : a))
    : state.pendingAttachments; // discarded mid-upload (`discard_pending_attachment`) -- the
      // confirmed image is simply dropped; the blob itself stays on the server, content-addressed
      // and harmless to leave unreferenced (that event's own long-standing reasoning, unchanged).
  // Pre-send preview strip (the 2026-09-04 drag-and-drop/file-picker batch): the strip wants a
  // real thumbnail the instant an image stages, not only once it later rides a real chat item --
  // so this fetches the SAME way `stream_event`'s own image-introduction arm does
  // (`blobsRequested`'s own dedup set, `fetch_blob` effect), reusing `ui/Transcript.tsx`'s whole
  // blob-URL path rather than growing a second one. Skipped entirely for a discarded entry --
  // nothing is left to show a thumbnail for.
  const alreadyRequested = state.blobsRequested.has(image.hash);
  const blobsRequested = !stillPresent || alreadyRequested ? state.blobsRequested : new Set(state.blobsRequested).add(image.hash);
  const fetchEffects: Effect[] = stillPresent && !alreadyRequested ? [{ type: "fetch_blob", hash: image.hash }] : [];
  return advanceAttachmentQueue(state, afterConfirm, fetchEffects, blobsRequested);
}

/** Starts the NEXT queued upload, if `attachments` still has an entry `"uploading"` with no
 * `blob/put` ever sent for it yet -- the EARLIEST such entry, in array order. `paste_image`'s own
 * widened Refusal 3 guarantees at most one entry is EVER the true in-flight one (tracked by
 * `pendingIntent.localId`) at any instant, so once that entry is resolved (by either of
 * {@link advanceBlobPut}'s two branches, success or failure) the earliest remaining
 * `"uploading"` entry is always the correct next one to send -- every OTHER `"uploading"` entry
 * in the array was, by construction, added while this one was already in flight (`paste_image`'s
 * own accept path), so none of them has been sent yet. `effects` are the caller's own
 * (`fetch_blob`, if any) -- this appends the next `blob/put`, if any, rather than replacing them,
 * so both `advanceBlobPut` branches get exactly one call site for "resolve this entry, then keep
 * the queue moving." */
function advanceAttachmentQueue(
  state: AppState,
  attachments: readonly PendingAttachment[],
  effects: Effect[],
  blobsRequested: ReadonlySet<BlobHash> = state.blobsRequested,
): [AppState, Effect[]] {
  const next = attachments.find((a): a is Extract<PendingAttachment, { status: "uploading" }> => a.status === "uploading");
  if (next === undefined) {
    return [{ ...state, pendingIntent: null, pendingAttachments: attachments, blobsRequested }, effects];
  }
  return [
    { ...state, pendingIntent: { kind: "awaiting_blob_put", localId: next.localId }, pendingAttachments: attachments, blobsRequested },
    [...effects, ...requestEffects([{ method: "blob/put", params: { data: next.base64 } }])],
  ];
}

/** Spec §8.3's crash-repair notice: ONE notice summarizing the count -- the repair EVENTS
 * themselves render through the ordinary projection once the subscribe's replay reaches them
 * (synthetic `ToolResult`s as `⊘` cards, `TurnEnded { Interrupted }` as a turn note); rendering
 * both the array and the events would double them (Task 15's own ruling). `plural` kept inline
 * rather than a shared helper -- this is the only call site in this file that needs one. */
function pushRepairNotice(chat: ChatLog, count: number): void {
  chat.push({
    kind: "notice",
    text: `resumed with ${count} repair${count === 1 ? "" : "s"} applied while this session was reopened (spec §8.3)`,
  });
}

/** spec §6.2's resolution order, t3code's, verbatim (`Sidebar.logic.ts:475-499`), WIDENED from
 * five states to six by concurrent-turns-plan.md Task 10 (concurrent-turns.md §9.1 item 2):
 * approval -> input -> working -> failed -> monitoring -> ready. "input" is web-client.md §6.2's
 * own correction to gui.md §4.4: "idle with a failed echo or an unanswered notice" -- read here
 * as the most recent local echo having failed, OR the app currently showing one of `runtime/
 * entry.ts`'s/`noComposerNoticeFor`'s honest-empty notices (both are, in effect, "something is
 * unresolved and needs the human," which is exactly what distinguishes `input` from a plain
 * `ready`). `monitoring` slots directly above `ready` and below `failed` --
 * `Sidebar.logic.ts:486-487`'s own comment, restated in web-client.md §6.2: "a failed session
 * outranks lingering background liveness." Only ever computed for the ACTIVE session
 * ({@link SessionStatus}'s own doc has why); {@link sessionStatusFor} is the reduced,
 * any-session form Task 11's roster reads for every OTHER row. */
/** THE APPROVAL QUEUE, SCOPED TO THE SESSION ON SCREEN (2026-09-21 -- CLAUDE.md's own
 * concurrent-turns "what is owed" list names this exactly: "`AppState.approvals` is **not
 * session-keyed**, a pre-existing web gap that N turns make reachable for the first time").
 *
 * {@link AppState.approvals} is a flat, front-first queue, and every `PendingApproval` has
 * carried its own `session` since it was built (`runtime/approvals.ts`) -- nothing read it. With
 * one turn at a time that was harmless: the only session that could raise an approval was the one
 * on screen. With N turns it is a real defect, and `web/tests/e2e/concurrent-turns.spec.ts`'s own
 * second flow is the proof: session A raises an approval, the human switches to session B
 * (`installSessionForSwitch` deliberately keeps `approvals` -- A's request is still genuinely
 * outstanding and must not be silently dropped), and B's screen came up with A's takeover on it
 * and NO COMPOSER AT ALL (`ui/App.tsx`'s own ruling: beside a takeover the composer is gone, not
 * disabled). A session the human is not looking at cannot be allowed to seize the session they
 * ARE looking at.
 *
 * So the queue stays whole -- nothing is dropped, and A's takeover is waiting exactly as it was
 * the moment the human switches back -- and the READERS filter. Empty before `entry.kind ===
 * "ready"`: there is no session on screen to raise a takeover over, which is the same honest
 * default `sessionStatus`'s own "none" and `data-approval`'s own "none" already carry. */
export function approvalsForActiveSession(state: Pick<AppState, "approvals" | "entry">): readonly PendingApproval[] {
  if (state.entry.kind !== "ready") {
    return [];
  }
  const active = state.entry.summary.id;
  return state.approvals.filter((pending) => pending.session === active);
}

/** THE QUESTION QUEUE, SCOPED TO THE SESSION ON SCREEN -- {@link approvalsForActiveSession}'s
 * sibling, for the same reason: the queue stays whole when the human switches away (a question for
 * another session is still outstanding) and the READERS filter. Oldest first; empty before
 * `entry.kind === "ready"`. */
export function questionsForActiveSession(state: Pick<AppState, "questions" | "entry">): readonly PendingQuestion[] {
  if (state.entry.kind !== "ready") {
    return [];
  }
  return questionsOfSession(state.questions, state.entry.summary.id);
}

/** Whether the session on screen is waiting on the human: an approval, or an `ask_user` question.
 * The ONE test behind every "needs you" signal -- the sidebar card's status and the header chip
 * (through {@link sessionStatus}) and the `data-approval` attribute the Mac app's dock badge reads
 * (`ui/App.tsx`'s `dataAttributesFor`) -- so a pending question raises exactly the signals a
 * pending approval does, for exactly the session an approval would. */
export function awaitingHuman(state: Pick<AppState, "approvals" | "questions" | "entry">): boolean {
  return approvalsForActiveSession(state).length > 0 || questionsForActiveSession(state).length > 0;
}

/** Whether what the session on screen is waiting on is a QUESTION: one is pending and no approval
 * is. An approval wins when both are -- its card is drawn first (`ui/App.tsx`) and the question
 * waits behind it -- so "Needs approval" stays true for as long as an approval is the card in front.
 * It changes WORDS ONLY: the header chip and the sidebar card say "Needs your answer" instead of
 * "Needs approval" while this holds, and every `data-*` attribute still reads exactly what
 * {@link awaitingHuman} and {@link sessionStatus} say (`data-approval="open"`,
 * `data-session-status="approval"`), because the Mac app's dock badge and the e2e suite read those
 * and a question raises the same signals an approval does. */
export function awaitingQuestion(state: Pick<AppState, "approvals" | "questions" | "entry">): boolean {
  return approvalsForActiveSession(state).length === 0 && questionsForActiveSession(state).length > 0;
}

export function sessionStatus(
  state: Pick<AppState, "approvals" | "questions" | "turn" | "turnBySession" | "entry" | "connected" | "chat" | "lastTurnEndReason" | "lastRequestFailed" | "awaitingTurnStart">,
): SessionStatus {
  if (awaitingHuman(state)) {
    return "approval";
  }
  const running = turnIsRunning(state);
  const idle = !running;
  if (idle && (echoAttribute(state.chat) === "failed" || entryNoticeFor(state.entry) !== null || noComposerNoticeFor(state.connected, state.entry) !== null)) {
    return "input";
  }
  if (running) {
    return "working";
  }
  if (state.lastRequestFailed || (state.lastTurnEndReason !== null &&
      state.lastTurnEndReason !== "completed" && state.lastTurnEndReason !== "aborted")) {
    return "failed";
  }
  if (state.entry.kind === "ready" && sessionTurnState(state.turnBySession, state.entry.summary.id).liveDetachedChildren > 0) {
    return "monitoring";
  }
  return "ready";
}

/** The REDUCED status a sidebar row can honestly show for ANY session this client has data for,
 * active or not (concurrent-turns-plan.md Task 10, concurrent-turns.md §9.1 item 2) -- `working`
 * and `monitoring` are the only two of {@link SessionStatus}'s six states derivable from data
 * that is actually SESSION-KEYED (`AppState.turnBySession`): a live turn, or a still-open
 * detached child with no turn of its own running. `approval`/`input`/`failed` stay active-
 * session-only ({@link sessionStatus} above) -- they read `state.approvals`/`state.chat`/
 * `state.lastTurnEndReason`, none of which are keyed by session, so applying them to another
 * session's row would be exactly the invented badge web-client.md §6.2 refuses ("a badge on an
 * unsubscribed row would be either stale or invented"). `null` when neither fact holds -- the
 * row then falls back to no live status at all, the SAME honest default a session this client has
 * no data for ever had (a missing {@link AppState.turnBySession} entry reads as
 * {@link sessionTurnState}'s own default, so this never distinguishes "never subscribed" from
 * "subscribed, nothing live to report" -- both render nothing, which is the correct behaviour for
 * both). */
export function sessionStatusFor(
  state: Pick<AppState, "turn" | "turnBySession" | "entry" | "awaitingTurnStart">,
  session: SessionId,
): "working" | "monitoring" | null {
  if (turnIsRunningFor(state, session)) {
    return "working";
  }
  if (sessionTurnState(state.turnBySession, session).liveDetachedChildren > 0) {
    return "monitoring";
  }
  return null;
}

/** Transport loss (Task 16, spec §4.5): "the client fails everything that can no longer
 * complete, keeps everything the user typed, and never queues a send across the gap." Called
 * from the `connection_status` case the instant a previously-`connected` status stops being
 * `connected` -- never from a `connected` -> `connected` no-op transition, and never before the
 * FIRST connection (there is nothing to fail yet). */
function applyTransportLoss(state: AppState): AppState {
  // (2) Every pending local echo is marked failed -- `ChatLog::fail_all_pending_echoes`
  // (`chat.rs:287-293`), ported: "leaving them pending would imply delivery." A failed echo
  // STAYS on screen (Constraint 10: never a silent drop).
  state.chat.failAllPendingEchoes();

  // (4) The pending approval panel closes with a notice -- its `ApprovalId` is dead the instant
  // the connection is (minted per connection, server-crate.md §6.4.5a). The server's OWN
  // fail-safe still resolves what it was waiting on (30-minute timeout -> deny).
  for (const pending of state.approvals) {
    state.chat.push({
      kind: "warning",
      text: `the connection dropped — approval ${String(pending.approval)} was never answered locally and is now closed`,
    });
  }

  // A switch/new/model/close/reattach chain mid-flight cannot complete either -- the same
  // "resolves to Disconnected, never silently retried" treatment as the in-flight turn below.
  let pendingIntentNotice: string | null = null;
  if (state.pendingIntent !== null) {
    pendingIntentNotice = "the connection dropped before that action finished — try again once reconnected";
  }

  // (1) The in-flight ORDINARY request resolves to a typed Disconnected outcome and is
  // rendered -- never left spinning, never silently retried (a retried `turn/submit` after an
  // unseen partial turn would double a turn). This client never fabricates a wire-shaped
  // `RpcError` for a purely local disconnect (Constraint 10: no invented fact) -- an honest
  // chat notice stands in its place instead.
  let turnNotice: string | null = null;
  if (state.turn === "running") {
    turnNotice = "the connection dropped before turn/submit answered — nothing was sent twice; try again once reconnected";
  }

  if (turnNotice !== null) {
    state.chat.push({ kind: "warning", text: turnNotice });
  }
  if (pendingIntentNotice !== null) {
    state.chat.push({ kind: "warning", text: pendingIntentNotice });
  }
  // A skill invocation deferred behind the SAME in-flight catalog refresh `pendingIntentNotice`
  // just covered (`case "submit_skill"`'s own `queuedSkillSubmit` doc) never got a pending echo
  // of its own to fail above -- "there is no human text to locally echo" for a skill invocation,
  // this file's own `submit_skill` comment -- so it needs its own honest notice rather than
  // silently vanishing when {@link AppState.queuedSkillSubmit} is reset to `null` below.
  if (state.queuedSkillSubmit !== null) {
    state.chat.push({
      kind: "warning",
      text: "the connection dropped before that skill invocation could be sent — try again once reconnected",
    });
  }
  // UI fix-up (2026-09-03): {@link AppState.queuedBeforeReady} has no pending echo of its own
  // either, the identical reason `queuedSkillSubmit` just above needs its own notice -- the
  // whole point of deferring it was that nothing was on screen for it yet.
  if (state.queuedBeforeReady !== null) {
    state.chat.push({
      kind: "warning",
      text: "the connection dropped before the session was ready — your message was not sent; try again once reconnected",
    });
  }

  // A `turn/diff` fetch mid-flight cannot complete either. Unlike `no_snapshot` (a resolved,
  // permanent answer -- `advanceTurnDiff`'s own doc), a `loading` entry is NOT resolved, so it
  // is removed rather than left stuck forever: a later `fetch_turn_diff` for the same turn must
  // be free to try again once reconnected, exactly as `shouldIssueDiffFetch` would allow for a
  // turn that had never been fetched at all.
  const diffs = new Map(state.diffs);
  for (const [key, entry] of diffs) {
    if (entry.kind === "loading") {
      diffs.delete(key);
    }
  }

  return {
    ...state,
    turn: "idle",
    // Cleared alongside `turn` for the identical reason ({@link AppState.awaitingTurnStart}):
    // the `turn/submit` this was tracking resolved to the "connection dropped before
    // turn/submit answered" warning pushed above, so nothing is starting any more as far as
    // THIS client can honestly say. (Whether the turn is still running on the daemon is exactly
    // what this client does not know -- which is why `turnBySession` is deliberately left
    // FROZEN here, unchanged by this batch, and only the client's own optimism is dropped.)
    awaitingTurnStart: null,
    queuedSubmit: null,
    queuedBeforeReady: null,
    approvals: [],
    // The question queue closes with the connection too, but silently: unlike an approval its
    // id outlives the connection, and the server re-sends a pending question to a client that
    // reattaches (`replay_pending_questions`), so the card comes back with the session. Leaving
    // it up meanwhile would offer a Send whose frame has no socket to ride.
    questions: [],
    pendingIntent: null,
    queuedSkillSubmit: null,
    // The `list` the Settings sheet deferred behind the key row's request ({@link
    // AppState.queuedMcpList}) waited for a reply that can no longer come. Nothing to tell the
    // person about it: the sheet shows the connection banner above it, and reopening the sheet asks
    // again. The remembered approvals' `list` waited behind the same requests, for the same reason.
    queuedMcpList: false,
    queuedRememberedList: false,
    // A fork request in flight cannot answer now: the dialog says so (the transcript warning above is
    // behind it), and the composer seed for a fork this client may never reach is dropped.
    forks: forksAfterTransportLoss(state.forks, state.pendingIntent?.kind === "awaiting_fork"),
    diffs,
  };
}

/** THE ACCEPTANCE GAP, CLOSED (2026-09-21). `turn/submit` answers at ACCEPTANCE now
 * (docs/design/concurrent-turns.md §2.4), so this client's own slot (`AppState.turn`) returns to
 * `"idle"` a round trip BEFORE the `turn_started` journal event that sets
 * {@link SessionTurnState.running}. Between those two facts a turn is genuinely starting and
 * neither of `turnIsRunningFor`'s two original terms is true -- a window this client would
 * otherwise render, and ACT ON, as "no turn is running":
 *
 * - the Stop button vanishes and comes back (`canStopButton`);
 * - `data-turn` reads `"idle"`, which is what made a Playwright wait for it pass before the turn
 *   it was waiting for had even begun (`web/tests/e2e/helpers.ts`'s own doc);
 * - worst, a second Enter in that window takes `submit_turn`'s Branch 4 (a FRESH ordinary
 *   submit) instead of Branch 2/3 (steer, or queue) -- and the daemon refuses it
 *   `-32010 ErrorData::TurnInFlight`, which is a real error row for what should have been an
 *   ordinary steer.
 *
 * {@link AppState.awaitingTurnStart} is the third term: the session this client has dispatched a
 * `turn/submit` for and not yet seen a `turn_started`/`turn_ended` for. It is set from the
 * EFFECTS, in exactly one place ({@link update}'s own tail below), rather than at each of the six
 * sites that optimistically set `turn: "running"` -- so a seventh submit path added later cannot
 * forget to set it, and no site can set it without actually putting a `turn/submit` on the wire.
 * Cleared by that session's own next `turn_started`/`turn_ended`, by a failed `turn/submit`
 * reply, by a session switch and by transport loss -- every place the old optimistic `turn` flag
 * is already cleared, and for the same reason. */
function awaitingTurnStartAfter(after: AppState, effects: readonly Effect[]): SessionId | null {
  const submitted = effects.some((effect) => effect.type === "send_request" && (effect.body.method === "turn/submit" || effect.body.method === "team/submit" || effect.body.method === "goal/submit"));
  if (submitted) {
    // WHICH session, read off the state rather than off the effect's own `params`: `RequestBody`
    // is `Omit<ClientMessage, ...>` over a ts-rs-INLINED union (`runtime/slot.ts`'s own doc), so
    // `Omit` flattens it and `body.method === "turn/submit"` narrows nothing -- `params.session`
    // is not reachable from here at the type level. It needs no reaching: every one of this
    // file's five `turn/submit` sites addresses `state.entry.summary.id`, the ACTIVE session, and
    // there is no other session this client could submit to (web-client.md §6.2: one subscription
    // at a time). `null` when the entry is somehow not ready -- unreachable in practice (all five
    // sites check it first) and honest rather than invented if it ever is.
    return after.entry.kind === "ready" ? after.entry.summary.id : null;
  }
  // Nothing new was dispatched, so whatever the case arm already decided stands -- the arms that
  // clear it (`stream_event`'s `turn_started`/`turn_ended`, the failed-reply path,
  // `installSessionForSwitch`, `applyTransportLoss`) have all already run by the time this is
  // called.
  return after.awaitingTurnStart;
}

/** What the transcript says when the question card a person was looking at closes without their
 * answer -- `question/resolved` arrived for it, and this client had not sent one. */
const QUESTION_CLOSED_NOTICE = "this question was closed — answered elsewhere, cancelled or timed out";

/** What the transcript says when the server refuses an answer because it no longer knows the
 * question: the answer arrived after the question had already ended. */
const QUESTION_STALE_NOTICE = "your answer arrived after the question was closed, so it was not used";

/** `question_answer` and `question_dismiss`, which differ only in what they put in `answers`
 * (`null` is a dismissal): marks the question `sending` and puts `question/respond` on the CONTROL
 * path -- never refused by an occupied slot, since the turn is parked inside `ask_user` waiting
 * for exactly this frame. Nothing is sent for a question that is not queued or whose answer is
 * already out. */
function respondToQuestion(state: AppState, question: QuestionId, answers: QuestionAnswer[] | null): [AppState, Effect[]] {
  const applied = { ...state, appliedCount: state.appliedCount + 1 };
  const questions = beginAnswer(state.questions, question);
  if (questions === null) {
    return [applied, []];
  }
  return [{ ...applied, questions }, controlEffect({ method: "question/respond", params: { question, answers } })];
}

export function update(state: AppState, event: AppEvent): [AppState, Effect[]] {
  const [next, effects] = updateInner(state, event);
  const awaitingTurnStart = awaitingTurnStartAfter(next, effects);
  return [awaitingTurnStart === next.awaitingTurnStart ? next : { ...next, awaitingTurnStart }, effects];
}

function updateInner(state: AppState, event: AppEvent): [AppState, Effect[]] {
  switch (event.type) {
    case "connection_status": {
      // Task 16 (spec §4.5): transport loss is diagnosed HERE, at the transition, not by
      // reading `state.connection.type` reactively wherever a decision needs it -- comparing
      // the OLD status against the new one is what tells "still connecting for the first time"
      // (no session existed to fail anything for yet) apart from "was live, now is not" (a real
      // drop). `event.status.type === state.connection.type` (a same-status re-dispatch, which
      // `runtime/supervisor.ts` never actually does but a defensive equality check costs
      // nothing) is deliberately not special-cased: `applyTransportLoss` is only ever entered
      // from the `state.connection.type === "connected"` guard below, so a same-status
      // "connecting" -> "connecting" tick never reaches it either way.
      const wasConnected = state.connection.type === "connected";
      const stillConnected = event.status.type === "connected";
      const applied = { ...state, connection: event.status, appliedCount: state.appliedCount + 1 };
      if (wasConnected && !stillConnected) {
        return [applyTransportLoss({ ...applied, stopping: null, inspected: null, answeredApprovals: [], comparison: null, warmth: null, editPreview: null, sessionSearch: null, goal: null, teamModePending: null, teamMode: null, teamLimits: null, teamActivity: null, teamHistory: null }), []];
      }
      return [applied, []];
    }

    case "connected": {
      const applied = { ...state, connected: event.connected, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind === "idle") {
        const [entryState, requests] = start(event.connected);
        return [{ ...applied, entry: entryState }, requestEffects(requests)];
      }

      // A RECONNECT (spec §4.5/§4.6, Task 16).
      //
      // F1 fix (HIGH, adversarial review 2026-08-29), unchanged by this task: Global
      // Constraint 2's inbound half binds a RECONNECT exactly as it binds an ordinary
      // `approval/request` -- a new handshake that no longer serves Approvals must not leave
      // an armed takeover behind it. `applyTransportLoss` (above) already closed any takeover
      // that was open AT THE MOMENT of the drop; this covers the narrower remaining case of an
      // approval that somehow re-opened between the drop and this reconnect (unreachable
      // through this client's own code today, since nothing re-opens an approval without a
      // server notification this client is not yet subscribed to receive -- kept as a second,
      // independent guard for the same reason `approvals.ts`'s own gate is checked at both the
      // request AND the keypress sites).
      let next = applied;
      if (!approvalsServed(event.connected) && state.approvals.length > 0) {
        for (const pending of state.approvals) {
          state.chat.push({
            kind: "warning",
            text: `the reconnected server no longer advertises the Approvals capability — approval ${String(pending.approval)} was never answered and is now closed`,
          });
        }
        next = { ...next, approvals: [] };
      }

      if (state.entry.kind !== "ready") {
        // Never fully attached before the drop (the entry sequence itself was mid-flight) --
        // nothing to reattach TO, so the honest move is to restart the entry sequence clean,
        // exactly like a first connect.
        const [entryState, requests] = start(event.connected);
        return [{ ...next, entry: entryState, pendingIntent: null }, requestEffects(requests)];
      }

      // REATTACHMENT (spec §4.5 item 5, §4.6): `session/resume { session }` ->
      // `stream/subscribe { session, from_seq: highestSeqSeen + 1 }`, sequential, each on the
      // slot -- `initialize` already happened (the handshake that produced THIS `connected`
      // event). `from_seq` is computed at the `awaiting_reattach_resume` step itself (from the
      // same `state.seqHigh`, which `applyTransportLoss` never touches, falling back to genesis
      // when `null` -- unreachable once `entry.kind === "ready"`, but guarded defensively) --
      // see `advanceIntent`'s own `awaiting_reattach_resume` arm.
      const target = state.entry.summary.id;
      const effects = requestEffects([{ method: "session/resume", params: { session: target } }]);
      return [{ ...next, pendingIntent: { kind: "awaiting_reattach_resume" } }, effects];
    }

    case "rpc_reply": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connected === null) {
        // Unreachable in practice (a reply implies a prior send, which implies a connection),
        // kept as an honest no-op rather than a throw.
        return [applied, []];
      }
      if (state.turn === "running") {
        // The only ordinary request in flight while `turn === "running"` is `turn/submit`
        // itself (Constraint 7) -- its own confirming `UserMessage` arrives separately, over
        // the subscription, and reconciles the pending echo there; a failed reply fails it
        // instead (chat.rs's `fail_oldest_pending_echo`).
        let lastRequestFailed = false;
        if (!event.outcome.ok) {
          lastRequestFailed = true;
          if (isNoProvider(event.outcome.error)) {
            // THE HONEST NO-PROVIDER NOTICE (spec §8.1, Task 15): a friendly inline notice --
            // what happened, that the session and its event log remain real and valid, and the
            // three ways in -- never an error wall. This client never claims the message was
            // logged (`dispatch_submit_turn` rejects BEFORE any append, per the server's own
            // ingredients-build failure path), so it says nothing about the log at all rather
            // than asserting a fact it cannot see.
            state.chat.push({
              kind: "notice",
              text:
                "no model provider is configured, so this turn could not start — the session and its " +
                "history are still here. Run Ollama locally, set ANTHROPIC_API_KEY or OPENAI_API_KEY, " +
                "or write a hephaestus.toml, then try again.",
            });
          } else {
            // Every OTHER `RpcError` -- including a storage-class error whose detail does not
            // say "no provider" -- keeps its typed rendering with the recovery hint (spec
            // §8.1's own contrast: "every other RpcError keeps its typed rendering").
            state.chat.push({ kind: "error", error: event.outcome.error });
          }
          state.chat.failOldestPendingEcho();
        }
        // `awaitingTurnStart` is cleared HERE only when the submit FAILED: a successful
        // acceptance reply says the turn was accepted and IS about to start, which is the whole
        // gap this field exists to cover ({@link awaitingTurnStartAfter}), so it must survive it
        // and be cleared by `turn_started`/`turn_ended` instead. A failure means no turn was
        // accepted at all and nothing is coming.
        const afterTurn = {
          ...applied,
          turn: "idle" as const,
          lastRequestFailed,
          stopping: lastRequestFailed ? null : applied.stopping,
          awaitingTurnStart: lastRequestFailed ? null : applied.awaitingTurnStart,
        };
        const queued = state.queuedSubmit;
        if (queued === null) {
          // NO `session/list` REFRESH FIRES HERE ANY MORE (2026-09-21, the Playwright triage
          // after concurrent-turns-plan.md Tasks 4-8 landed). The original trigger -- a
          // background `session/list` issued the instant `turn/submit` answered, so the
          // sidebar's own turn count/seq span stopped going stale after a finished turn
          // (coordinator finding, live-Ollama drive, 2026-08-30) -- rested on a premise Task 6
          // deleted: that `turn/submit` answers at COMPLETION. It answers at ACCEPTANCE now
          // (docs/design/concurrent-turns.md §2.4, "the response is emitted at acceptance, not
          // at completion"), which broke the trigger twice over:
          //
          // 1. **It fetched a roster that had not changed yet.** At acceptance the turn has not
          //    run; `last_turn`/`next_seq`/`updated_at` are exactly what the sidebar already
          //    shows. The refresh could not observe the thing it existed to observe.
          // 2. **It stole the human's one ordinary slot mid-turn** (Global Constraint 7).
          //    `pendingIntent = awaiting_refresh_sessions` makes `isOrdinarySlotBusy` true, so a
          //    sidebar/new/switch click landing in that window was REFUSED with "a request is
          //    already in flight" (observed live in `concurrent-turns.spec.ts`'s and
          //    `coverage.spec.ts`'s own failure DOM), and an ordinary submit landing there threw
          //    `RequestInFlightError` out of `Slot.send` -- the line echoed locally and NEVER
          //    reached the wire (`steering.spec.ts`/`todo.spec.ts`/`trace.spec.ts`'s stuck
          //    `data-echo="pending"`). The `turn_ended` arm below ALSO fired now that the slot
          //    is genuinely free at `TurnEnded`, so a single turn put TWO `session/list` frames
          //    on the wire (proven in `subagent.spec.ts`'s own `--method-log` diff).
          //
          // The roster fact the trigger wanted is DERIVED instead, with no wire traffic at all:
          // see {@link rosterRowFromEvent}, folded in `stream_event` from the very events this
          // client already applies. Honest by construction (it reports what actually arrived,
          // never a poll's snapshot) and it can never contend for the slot.
          return [afterTurn, []];
        }
        // THE DRAIN (`app.rs:1295-1330`, Task 14): dispatched DIRECTLY here, never by
        // re-entering `submit_turn`'s own three-way branch above -- the queued line already
        // echoed at QUEUE time (spec §5.6 (v2)'s local echo), so routing it back through
        // `submit_turn` would echo it a SECOND time. `entry.kind !== "ready"` mirrors
        // `send_say`'s own no-session refusal (`app.rs:1033-1036`): the oldest pending echo --
        // the just-drained line, since the in-flight turn's own echo was already reconciled or
        // failed above -- is failed rather than left hanging forever.
        if (state.entry.kind !== "ready") {
          state.chat.push({ kind: "notice", text: "no session yet — still connecting" });
          state.chat.failOldestPendingEcho();
          return [{ ...afterTurn, queuedSubmit: null }, []];
        }
        return [
          { ...afterTurn, queuedSubmit: null, turn: "running" },
          requestEffects([turnSubmitRequest(state, state.entry.summary.id, textContent(queued))]),
        ];
      }
      if (state.pendingIntent !== null) {
        return advanceIntent(applied, state.pendingIntent, event.outcome);
      }
      const [entryState, requests] = advance(state.entry, state.connected, event.outcome);
      // The entry sequence's OWN `session/list` step (`runtime/entry.ts`'s `awaiting_sessions`)
      // is Task 15's sidebar's first-ever data too -- captured here, alongside `entryState`,
      // rather than making `entry.ts` know about the sidebar at all (Constraint 26: that
      // module's file list is closed; this reducer is the one place both concerns meet). A
      // `session/create`/`session/resume` reply (the entry sequence's OWN fallback-to-create,
      // or its `--continue` resume) carries a summary `session/list` could never have mentioned
      // yet (see `upsertSession`'s own doc) -- upserted here for the same reason.
      let sessions = state.sessions;
      // permission-modes-plan.md Task 9's own cold-start seed (permission-modes.md §12.1): the
      // entry sequence's OWN `session/create`/`session/resume` reply is the first place this
      // client EVER learns the session's mode -- `installSessionForSwitch` seeds it too, but that
      // function is only reached from `advanceIntent`'s switch/new/resume chain, never from the
      // first-connect bootstrap `advance` (`runtime/entry.ts`) drives here. Left unchanged
      // (`state.mode`) for the OTHER two reply shapes this branch matches (`sessions` names no
      // mode for the active session at all yet -- entry is not even `"ready"` during bootstrap).
      let mode = state.mode;
      if (event.outcome.ok) {
        const response = event.outcome.value;
        if (response.type === "sessions") {
          sessions = sortedSessions(response.sessions);
        } else if (response.type === "session_created" || response.type === "session_resumed") {
          sessions = sortedSessions(upsertSession(state.sessions, response.summary));
          mode = response.summary.mode;
        }
      }
      const afterEntry: AppState = { ...applied, entry: entryState, sessions, mode, modePendingTo: null };
      // UI fix-up (2026-09-03): covers the (rare in practice, but not provably impossible) case
      // where this reply is what flips `entry.kind` to `"ready"` and this client is ALREADY
      // caught up the instant it does -- {@link flushQueuedBeforeReady} is a no-op otherwise, so
      // this costs nothing on the ordinary path where catching up still needs the backlog's own
      // `stream_event`s (`stream_event`'s own call to the same function, below).
      const [flushed, flushEffects] = flushQueuedBeforeReady(afterEntry);
      return [{ ...afterEntry, ...flushed }, [...requestEffects(requests), ...flushEffects]];
    }

    case "turn_progress": {
      // Do not advance seqHigh, acknowledge a request, or replay ephemeral observations.
      if (state.entry.kind !== "ready" || state.entry.summary.id !== event.session) return [state, []];
      if (event.progress.kind === "team") {
        if (state.chat.liveChanges.currentTurn() !== event.turn) return [state, []];
        const teamActivity = { ...event.progress, session: event.session, turn: event.turn };
        return [{ ...state, teamActivity, appliedCount: state.appliedCount + 1 }, []];
      }
      const changed = event.progress.kind === "ollama"
        ? state.trace.observeResidency(event.turn, event.progress.request, event.progress.loaded)
        : state.chat.liveChanges.observe(event.turn, event.progress);
      return changed ? [{ ...state, appliedCount: state.appliedCount + 1 }, []] : [state, []];
    }
    case "stream_event": {
      state.chat.pushEvent(event.event);
      // observability-plan.md Task 5: the trace projection is folded from the SAME event, in
      // place, right beside `chat`'s own mutation -- one `appliedCount` bump below covers both
      // (spec §5.1: the reducer applies every event immediately; only the React notification is
      // coalesced), exactly the way this task's own "Tests first" list states it.
      state.trace.pushEvent(event.event);
      const seq = event.event.seq;
      const seqHigh = state.seqHigh === null || seq > state.seqHigh ? seq : state.seqHigh;
      let approvals = state.approvals;
      const body = event.event.body;
      let turnBySession = state.turnBySession;
      let stopping = state.stopping;
      let turn = state.turn;
      let queuedSubmit = state.queuedSubmit;
      let lastTurnEndReason = state.lastTurnEndReason;
      let lastRequestFailed = state.lastRequestFailed;
      let tokens = state.tokens;
      let latestTokens = state.latestTokens;
      let todos = state.todos;
      let mode = state.mode;
      let modePendingTo = state.modePendingTo;
      let blobsRequested = state.blobsRequested;
      // `const` since 2026-09-21: the ONE arm that used to reassign this -- `turn_ended`'s own
      // background `session/list` refresh, which set `awaiting_refresh_sessions` -- is gone (see
      // that arm's own comment). Nothing in this case occupies the ordinary slot any more, which
      // is exactly the property that stopped a human's next click/Enter being refused.
      const pendingIntent = state.pendingIntent;
      let sessions: readonly SessionSummary[] = state.sessions;
      // gui.md §8 item 8's own fan-out arm: `SessionHidden` is a journal event
      // (`runtime/methods.ts`'s `session_hidden` stays "ignored"/"hidden" in `trace.ts`/
      // `chat.ts` -- no transcript row, this is a SIDEBAR fact, not a chat one), so a delete
      // issued by ANY client watching this session's stream reaches every OTHER subscribed
      // client the same way -- including this one's own delete, whose optimistic RPC-reply
      // update ({@link advanceIntent}'s `awaiting_delete` arm) this echo then finds already
      // applied (`applySessionHidden` is idempotent: filtering/marking an already-gone row is a
      // no-op). `switchAwayFrom` is set only when the hidden session is the one on screen right
      // now -- resolved after the rest of this case's own bookkeeping below, alongside the
      // `withEvent` object every other branch already builds.
      let switchAwayFrom: SessionId | null = null;
      // THE ROSTER ROW, DERIVED (2026-09-21) -- see {@link rosterRowFromEvent}'s own doc, and
      // the two `NO session/list REFRESH FIRES HERE` comments, for what this replaces. Folded
      // FIRST, ahead of `session_hidden`'s own `applySessionHidden` below, so a hidden row is
      // removed from a list this event has already advanced rather than from a stale one --
      // the order is free either way (`applySessionHidden` filters or marks by id, and this
      // function never adds or removes a row) but a reader should not have to work that out.
      sessions = rosterRowFromEvent(sessions, event.event);
      if ("journal" in body && body.journal.type === "session_hidden") {
        sessions = applySessionHidden(sessions, event.event.session, state.sessionListFilter);
        if (state.entry.kind === "ready" && state.entry.summary.id === event.event.session) {
          switchAwayFrom = event.event.session;
        }
      }
      const drainEffects: Effect[] = [];

      // gui.md §8 item 7 (batch G2): a NEW image entering the chat projection gets ONE
      // `fetch_blob` effect, deduplicated by `blobsRequested` (permanent -- see that field's own
      // doc) -- walks the SAME `content` `ChatLog.pushEvent` (just above) already applied,
      // independent of it, because `ChatLog` has no way to hand back "which images did I just
      // see" and growing one only for this reducer's own bookkeeping would be a second, competing
      // reason to touch that class (Global Constraint 26 territory). Gated on `blobsServed`: an
      // unserved `Blobs` capability means no fetch is ever attempted, mirroring `paste_image`'s
      // own outbound gate (`blobsServed`'s own doc: the inbound half of the same discipline).
      if ("surface" in body && (body.surface.type === "user_message" || body.surface.type === "assistant_message") && blobsServed(state.connected)) {
        for (const image of imagesOf(body.surface.content)) {
          if (!blobsRequested.has(image.hash)) {
            blobsRequested = new Set(blobsRequested).add(image.hash);
            drainEffects.push({ type: "fetch_blob", hash: image.hash });
          }
        }
      }

      // F9 fix (design, adversarial review 2026-08-29): `state.turn` conflated slot occupancy
      // with "a turn is running" -- diverging the instant ANOTHER client starts a turn on the
      // same session (fan-out). `TurnStarted`/`TurnEnded` are journal events on the SAME
      // subscription every connected client of a session receives, so they are the honest
      // source of truth for "is a turn running right now," independent of who started it.
      // concurrent-turns-plan.md Task 10: keyed by `event.event.session` (the event's own
      // session, the same key `applySessionHidden` above already uses) rather than assumed to be
      // the active session -- true in practice today, since this client subscribes to exactly
      // one session at a time (web-client.md §6.2), but writing it this way costs nothing and
      // means the map is keyed honestly rather than by an assumption a future multi-subscribe
      // change could silently violate.
      // The acceptance gap closes the instant the journal can speak for this session
      // ({@link AppState.awaitingTurnStart}): `turn_started` hands the fact over to
      // `turnBySession.running`, and `turn_ended` says the turn this client was waiting to see
      // start has already finished (a turn short enough that both events land in one batch, or a
      // refusal the daemon logged instead). Either way this client's own optimism has been
      // replaced by something it actually observed, which is the only thing it was standing in
      // for. Keyed by the event's own session, like every other fold in this case.
      let awaitingTurnStart = state.awaitingTurnStart;
      if ("journal" in body) {
        if (body.journal.type === "turn_started" || body.journal.type === "turn_ended") {
          if (awaitingTurnStart === event.event.session) {
            awaitingTurnStart = null;
          }
        }
        // An unrecoverable provider error also ends as Aborted. Preserve its
        // failure signal without painting an ordinary user stop red.
        if (body.journal.type === "request_failed" && body.journal.error.recovery === "abort") {
          lastRequestFailed = true;
        }
        if (body.journal.type === "turn_started") {
          lastRequestFailed = false;
          const prev = sessionTurnState(turnBySession, event.event.session);
          turnBySession = new Map(turnBySession).set(event.event.session, { ...prev, running: true, since: event.event.at });
        } else if (body.journal.type === "turn_ended") {
          const prev = sessionTurnState(turnBySession, event.event.session);
          turnBySession = new Map(turnBySession).set(event.event.session, { ...prev, running: false, since: null });
          lastTurnEndReason = body.journal.reason;
          if (stopping === event.event.session) {
            stopping = null;
            if (body.journal.reason === "completed") {
              state.chat.push({ kind: "notice", text: "The response finished before Stop took effect." });
            }
          }
          // THE NEW DRAIN (F9): a submit that queued because ANOTHER client's turn was
          // running (branch 3 of `submit_turn`, below, now keys on `turnIsRunning`) never put
          // anything on the wire, so THIS client's own slot (`turn`) may still be "idle" --
          // unlike the `rpc_reply` drain above, which only fires when OUR OWN `turn/submit`
          // reply lands. Both drains are mutually exclusive in practice (a queued line implies
          // either our own slot is busy, drained by `rpc_reply`, or it is not, drained here --
          // never both at once), and neither re-enters `submit_turn`'s own branch, for the same
          // "do not echo twice" reason `app.rs:1295-1330`'s own comment states.
          if (queuedSubmit !== null && turn === "idle" && state.entry.kind === "ready") {
            const text = queuedSubmit;
            queuedSubmit = null;
            turn = "running";
            drainEffects.push(
              ...requestEffects([turnSubmitRequest(state, state.entry.summary.id, textContent(text))]),
            );
          }
          // NO `session/list` REFRESH FIRES HERE ANY MORE EITHER (2026-09-21, the Playwright
          // triage after concurrent-turns-plan.md Tasks 4-8 landed). This arm used to cover the
          // BYSTANDER case (another client's turn ending on the session this tab has open),
          // gated on `!isOrdinarySlotBusy(state)` -- a gate that, before Task 6, excluded this
          // client's OWN turns because `TurnEnded` streamed while `turn/submit` was still
          // outstanding. `turn/submit` answers at ACCEPTANCE now, so by `TurnEnded` the slot is
          // free and this arm fired for EVERY turn: a second `session/list` on the wire
          // (`subagent.spec.ts`'s `--method-log` diff proved the pair), issued at the exact
          // instant `data-turn` flips to "idle" -- i.e. the instant a human is most likely to
          // click "+ New session" or press Enter, both of which Global Constraint 7 then
          // refuses. See the `rpc_reply` arm's own comment above for the full account; the
          // roster fact both triggers wanted is derived by {@link rosterRowFromEvent} instead.
        } else if (body.journal.type === "child_detached") {
          // concurrent-turns-plan.md Task 10 (concurrent-turns.md §9.1 item 2): `ChildDetached`
          // is appended to the PARENT's own log (§8.2), so `event.event.session` here IS the
          // session the sidebar's `monitoring` status is about -- incremented, not set to `true`,
          // because `max_concurrent_children` lets this session detach more than one child at
          // once and `monitoring` must stay true until every one of them settles
          // ({@link SessionTurnState.liveDetachedChildren}'s own doc). `projection/chat.ts`'s own
          // `child_detached` case (Task 11) is a SEPARATE, per-tool-call fold over the identical
          // event -- this one is the session-level fact the sidebar reads, that one is the `task`
          // card's own row; neither substitutes for the other (Global Constraint 26 territory,
          // the same split `blobsRequested`'s own doc names for an unrelated pair of folds).
          const prev = sessionTurnState(turnBySession, event.event.session);
          turnBySession = new Map(turnBySession).set(event.event.session, {
            ...prev,
            liveDetachedChildren: prev.liveDetachedChildren + 1,
          });
        } else if (body.journal.type === "child_settled") {
          // The settle side of the same count -- `ChildSettled` is ALSO appended to the parent's
          // log (§6.3), so `event.event.session` is the same parent again. `Math.max(0, …)` is
          // defensive floor, not an expected path: a `ChildSettled` with no matching
          // `ChildDetached` this client ever saw (e.g. a session resumed mid-way through a
          // detached child's lifetime, replay starting after the detach) must not go negative and
          // silently corrupt every later detach's count.
          const prev = sessionTurnState(turnBySession, event.event.session);
          turnBySession = new Map(turnBySession).set(event.event.session, {
            ...prev,
            liveDetachedChildren: Math.max(0, prev.liveDetachedChildren - 1),
          });
        }
      }
      // Case (b) of spec §7.5's "two clients, one approval": `orchestrator::gate` appends
      // `ApprovalDecided` after consulting the approver, naming every terminal decision --
      // including `Cancelled`/`TimedOut`, which this client never SENDS itself but must still
      // be able to render (`decisionLabel` covers all five for exactly this reason). This
      // journal kind stays "hidden" in `chat.ts`'s own projection table (a second, competing
      // rendering there would double the notice this reducer already pushes below) -- the
      // reducer inspects the same event `chat.pushEvent` just folded, rather than `chat.ts`
      // growing a second export for it.
      if ("journal" in body && body.journal.type === "approval_decided") {
        // F5 fix (MEDIUM, adversarial review 2026-08-29): protocol-amendments-gui.md §5.3's
        // rule -- "the capability that gates an affordance gates EVERY inbound datum whose
        // only use is that affordance" -- binds `ApprovalDecided` exactly like it binds
        // `approval/resolved` (already gated just below, in the `approval_resolved_
        // notification` case). This call used to have NO guard at all: a server that never
        // advertised Approvals could dismiss a takeover this client is showing merely by
        // appending a journal event, exactly the hole Constraint 2's own request-side gate
        // exists to close from the other direction.
        if (!approvalsServed(state.connected)) {
          state.chat.push({
            kind: "warning",
            text: `server sent an ApprovalDecided journal event for ${String(body.journal.call)} without advertising the Approvals capability — refusing to dismiss`,
          });
        } else {
          const outcome = dismissDecided(approvals, body.journal.call, event.event.session);
          approvals = outcome.queue;
          if (outcome.wasOpen && !state.chat.markDecidedElsewhere(body.journal.call)) {
            state.chat.push({
              kind: "notice",
              text: `this approval was decided elsewhere: ${decisionLabel(body.journal.decision)}`,
            });
          }
        }
      }
      // Task 15's own token accumulation (`app.rs:1002-1003`, ported): `input += input +
      // cache_read + cache_write`, `output += output`, folded from a `metric { metric:
      // "tokens" }` journal event -- the two other `MetricSample` shapes (`cache_prefix`,
      // `latency`) carry nothing this accumulator reads. `null` until the first sample
      // (Constraint 10: no fabricated zero); never rendered in the transcript
      // (`token_metrics_accumulate_and_do_not_render_in_chat`, ported) -- this block only ever
      // touches `tokens`, never `state.chat`.
      if ("journal" in body && body.journal.type === "metric" && body.journal.sample.metric === "tokens") {
        const sample = body.journal.sample;
        const before = tokens ?? { input: 0, output: 0 };
        tokens = { input: before.input + sample.input + sample.cache_read + sample.cache_write, output: before.output + sample.output };
      }
      // ui-product-pass.md's heat gauge (`AppState.latestTokens`'s own doc): the newest sample
      // wins, verbatim, no accumulation -- the opposite shape of the fold immediately above.
      // Gated to the ACTIVE session, the same `event.event.session === state.entry.summary.id`
      // check the `todo_updated` block just below uses (and the same precedent this file already
      // has for "a stray fan-out frame naming a session other than the one on screen must not
      // touch this tab's state"): UNLIKE `tokens` just above, which folds any `"tokens"` sample
      // regardless of session, a live gauge reading a stray sample from a session no one has open
      // would show a number that belongs to nothing on screen.
      if (
        "journal" in body &&
        body.journal.type === "metric" &&
        body.journal.sample.metric === "tokens" &&
        state.entry.kind === "ready" &&
        event.event.session === state.entry.summary.id
      ) {
        const sample = body.journal.sample;
        latestTokens = { input: sample.input, output: sample.output, cache_read: sample.cache_read, cache_write: sample.cache_write };
      }
      // todo-plan.md Task 7 (docs/design/todo.md §6.2): the newest mirror wins -- no fetch, no
      // request, no method (there is none to call). Gated to the ACTIVE session, the same
      // `event.event.session === state.entry.summary.id` check the `TurnEnded` fan-out guard
      // above already uses (this file's own precedent for "a stray frame naming a session other
      // than the one on screen must not touch this tab's state") -- a `todo_updated` for a
      // session this tab does not have open must never leak into the panel it is showing.
      if (
        "journal" in body &&
        body.journal.type === "todo_updated" &&
        state.entry.kind === "ready" &&
        event.event.session === state.entry.summary.id
      ) {
        todos = body.journal.todos;
      }
      // permission-modes-plan.md Task 9 (permission-modes.md §5.3's fold, §12.1's chip): `to` if
      // `!pending`, unchanged if `pending` -- the fold rule verbatim, applied uniformly to a
      // change issued by ANY client (this client's OWN `awaiting_set_mode` reply already applied
      // the identical value optimistically, below in `advanceIntent`; this is what re-applies it,
      // harmlessly, the instant the SAME event streams back here too, and is the ONLY path that
      // ever applies a change some OTHER client made). Gated to the ACTIVE session, the same
      // `event.event.session === state.entry.summary.id` check `todo_updated` immediately above
      // already uses: a fan-out change on a session this tab does not have open must not paint
      // this tab's chip.
      if (
        "journal" in body &&
        body.journal.type === "permission_mode_changed" &&
        state.entry.kind === "ready" &&
        event.event.session === state.entry.summary.id
      ) {
        const change = body.journal;
        mode = change.pending ? mode : change.to;
        modePendingTo = change.pending ? change.to : null;
      }
      // UI fix-up (2026-09-03, item 1): THE common flush site -- `seqHigh` (just computed above)
      // is exactly what {@link sessionCaughtUpToReady} reads, so the event that finally closes
      // the gap (ordinarily this session's own `Preamble`, seq 0, the very first event any
      // client ever sees for it) is what fires a draft deferred by `submit_turn`'s own
      // ready-but-not-caught-up branch. `chat.pushEvent(event.event)` above already applied
      // THIS event to the log first, so a flush firing here always lands the echo AFTER it --
      // never in the same tick as, let alone ahead of, the row that made it safe.
      const [flushed, flushEffects] = flushQueuedBeforeReady({ ...state, seqHigh, turn, queuedBeforeReady: state.queuedBeforeReady });
      // A fast team can start and finish between two React paints. Trigger a
      // history read on settlement even if the live indicator never rendered.
      const settledTeam = "journal" in body && body.journal.type === "turn_ended" &&
        state.teamActivity?.session === event.event.session && state.teamActivity.turn === body.journal.turn;
      // Only a goal prelude and that attempt's settlement need a control
      // read. Ordinary turns (including echo-only sessions) incur no RPCs.
      let goalSignal = state.goalSignal;
      if ("surface" in body && body.surface.type === "user_message" && body.surface.origin === "synthetic") {
        const block = body.surface.content[0];
        if (block?.type === "text" && setupLabel(body.surface.origin, block.text) === "Goal instructions") {
          goalSignal = { session: event.event.session, turn: body.surface.step.turn, seq };
        }
      } else if (goalSignal?.session === event.event.session && "journal" in body &&
          (body.journal.type === "workspace_snapshotted" ||
           (body.journal.type === "turn_ended" && body.journal.reason !== "completed")) &&
          body.journal.turn === goalSignal.turn) {
        goalSignal = { ...goalSignal, seq };
      }
      const withEvent: AppState = {
        ...state,
        goalSignal,
        teamHistory: "journal" in body && body.journal.type === "session_hidden"
          ? hideTeams(state, event.event.session)
          : settledTeam && state.teamHistory
          ? { ...state.teamHistory, revision: state.teamHistory.revision + 1 } : state.teamHistory,
        approvals,
        seqHigh,
        editPreview: state.chat.liveChanges.currentTurn() === null ? null : state.editPreview,
        teamActivity: state.teamActivity?.session === event.event.session &&
          state.teamActivity.turn === state.chat.liveChanges.currentTurn() ? state.teamActivity : null,
        turn: flushed.turn,
        awaitingTurnStart,
        turnBySession,
        stopping,
        queuedSubmit,
        queuedBeforeReady: flushed.queuedBeforeReady,
        lastTurnEndReason,
        lastRequestFailed,
        tokens,
        latestTokens,
        todos,
        mode,
        modePendingTo,
        blobsRequested,
        pendingIntent,
        sessions,
        appliedCount: state.appliedCount + 1,
      };
      const baseEffects = [...drainEffects, ...flushEffects];
      // gui.md §8 item 8: the active session was hidden out from under this client (its own
      // delete's echo, or another client's) -- hand off to the SAME switch/new chains
      // `advanceIntent`'s `awaiting_delete` arm uses, guarded by `isOrdinarySlotBusy` since,
      // unlike that arm, arriving here says nothing about whether the slot is actually free
      // (this event could interleave with an unrelated chain already in flight). Skipped, not
      // retried, when busy: the same "honesty over freshness" stance this file already takes for
      // a skipped bystander refresh above -- a stray dimmed-but-still-"active" row self-heals on
      // the next natural switch, never a background retry.
      if (switchAwayFrom !== null && !isOrdinarySlotBusy(withEvent)) {
        const next = sortedSessions(sessions.filter((s) => s.id !== switchAwayFrom))[0] ?? null;
        const cleared = { ...withEvent, pendingIntent: null };
        const [afterSwitch, switchEffects] =
          next !== null
            ? switchSession(cleared, next.id)
            : cleared.entry.kind === "ready"
              ? createSessionChain(cleared, defaultModel(cleared.entry.models), false)
              : ([cleared, []] as [AppState, Effect[]]);
        return [afterSwitch, [...baseEffects, ...switchEffects]];
      }
      // Keep the open Agents panel current for newly spawned tasks. A
      // closed panel costs no extra session reads.
      if (state.teamHistory && "journal" in body && body.journal.type === "child_spawned" &&
          !isOrdinarySlotBusy(withEvent) && sessionCaughtUpToReady(withEvent)) {
        return [{ ...withEvent, pendingIntent: { kind: "awaiting_refresh_sessions" } },
          [...baseEffects, ...requestEffects([{ method: "session/list", params: { limit: 50, cwd: null, hidden: state.sessionListFilter } }])]];
      }
      return [withEvent, baseEffects];
    }

    // `App::submit_line`'s three-way branch (`app.rs:822-868`), ported branch for branch, in
    // order (Task 14). The Rust source's FIRST branch -- `self.closed` -- is deliberately NOT
    // ported: this batch's `AppState` has no terminal "closed" boolean of its own (T16 owns
    // reconnect/disconnect handling, out of this batch's scope fence per the coordinator
    // addendum's item 9), and `state.connection.type !== "connected"` is NOT an honest
    // substitute -- an ALREADY-PASSING Task 10 test (`reducer.test.ts`'s "submit_turn while
    // ready pushes a pending echo immediately and sends turn/submit") submits successfully
    // while `connection.type` is still `"connecting"` (a `readyState()` fixture that never
    // overrides it), which a `connection.type`-based gate would have broken. Flagged here as a
    // real gap for T16 to close, not silently invented around.
    case "submit_goal":
    case "resume_goal": {
      if (state.entry.kind !== "ready" || state.connection.type !== "connected" ||
          !sessionCaughtUpToReady(state) || isOrdinarySlotBusy(state) || turnIsRunning(state) ||
          state.pendingAttachments.length > 0) {
        state.chat.push({ kind: "notice", text: "Goals need an idle, connected session and a text request." });
        return [{ ...state, appliedCount: state.appliedCount + 1 }, []];
      }
      const session = state.entry.summary.id;
      const current = state.goal?.session === session ? state.goal.view : null;
      if (event.type === "submit_goal") {
        if (current && (current.status === "running" ||
            ((current.status === "paused" || current.status === "blocked") && current.attempt < current.max_attempts))) {
          state.chat.push({ kind: "notice", text: "Resume or clear your current goal first." });
          return [{ ...state, appliedCount: state.appliedCount + 1 }, []];
        }
        state.chat.pushPendingEcho(event.objective);
      } else if (!current || current.turn !== event.turn || current.attempt >= current.max_attempts ||
                 (current.status !== "paused" && current.status !== "blocked")) {
        return [state, []];
      }
      return [{ ...state, appliedCount: state.appliedCount + 1, turn: "running", teamActivity: null }, requestEffects([{
        method: "goal/submit", params: { session, request: event.type === "submit_goal"
          ? { kind: "start", objective: event.objective, checks: [...event.checks], max_attempts: event.maxAttempts, effort: effortForSubmit(state) }
          : { kind: "resume", turn: event.turn } },
      }])];
    }
    case "submit_turn": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // The check list belongs to this new turn. A steer or a text-only queue
      // would silently discard it if the session changed while composing.
      // Team messages must never degrade to a queued solo prompt or a steer.
      if (event.team !== undefined) {
        if (state.entry.kind !== "ready" || !sessionCaughtUpToReady(state) || state.connection.type !== "connected" ||
            isOrdinarySlotBusy(state) || turnIsRunning(state) || state.teamModePending ||
            (event.continuation ? event.continuation.session !== state.entry.summary.id : state.teamMode !== event.team)) {
          state.chat.push({ kind: "notice", text: "Wait for the session and team setting to be ready. Your draft is still here." });
          return [applied, []];
        }
        if ((event.checks?.length && event.access !== "edit") || state.pendingAttachments.length || !event.text.trim()) {
          state.chat.push({ kind: "notice", text: "Enter a team goal without attachments. Checks require Edit access." });
          return [applied, []];
        }
        state.chat.pushPendingEcho(event.text);
        return [{ ...applied, turn: "running", teamActivity: null }, requestEffects([{
          method: "team/submit",
          params: { session: state.entry.summary.id, mode: event.team, goal: event.text, effort: effortForSubmit(state),
            ...(event.access && { access: event.access }),
            ...(event.continuation && { continuation: { turn: event.continuation.turn, resume: event.continuation.resume } }),
            ...(event.checks?.length && { checks: [...event.checks] }),
          },
        }])];
      }
      if (event.checks?.length && (!sessionCaughtUpToReady(state) || turnIsRunning(state))) {
        state.chat.push({ kind: "notice", text: "Wait for the session to be ready before sending verification checks." });
        return [applied, []];
      }
      // Task 16 (spec §4.5 item 3): "a submit attempted while disconnected is refused visibly.
      // It is not queued for delivery on reconnect." Checked FIRST, ahead of every other branch
      // below -- a disconnected client has no slot to occupy, no turn to steer, and nothing to
      // queue toward, so none of those branches' own wire-facing effects may run. THE GAP this
      // task closes (see the comment this branch replaces, formerly right here): a bare
      // `state.connection.type !== "connected"` gate is honest ONLY now that `readyState()`'s
      // own test fixture (and every real path into `entry.kind === "ready"`) actually reflects a
      // live connection -- `applyTransportLoss` (Task 16) is what keeps that true from here on.
      if (state.connection.type !== "connected") {
        state.chat.push({
          kind: "notice",
          text: "not connected — nothing was sent. Your message stays in the composer; try again once reconnected.",
        });
        return [applied, []];
      }
      if (state.entry.kind !== "ready") {
        // Maintainer ruling (2026-08-30): the composer is ALWAYS visible from cold load, so a
        // submit reaching this branch is no longer unreachable in practice the way the old
        // comment here ("the composer should not be visible either") assumed -- it now has to
        // decide honestly rather than stay silent. `entryNoticeFor` already renders exactly one
        // sentence for each of the three TERMINAL entry states (`no_workspace`/`no_provider`/
        // `failed`) -- these never become ready, so there is nothing to defer TOWARD, and this
        // reuses that SAME sentence verbatim (never a second, freshly-invented wording for the
        // same missing fact, Global Constraint 10) as a `notice` chat item. No `pushPendingEcho`
        // runs, so `ui/Composer.tsx`'s own accept/refuse signal (`state.chat.tailIsPendingEcho`)
        // reports a refusal and the typed draft survives.
        const notice = entryNoticeFor(state.entry);
        if (notice !== null) {
          state.chat.push({ kind: "notice", text: notice.sentence });
          return [applied, []];
        }
        // UI fix-up (2026-09-03, item 2): an IN-FLIGHT entry state (`idle`/`awaiting_*`) DOES
        // have a session arriving imminently -- the old behavior here was a silent no-op that
        // dropped the keystroke forever the instant the entry sequence had not finished a fresh
        // daemon's first few round trips yet (the failing `screenshots.spec.ts` case this batch
        // fixes: composer filled and Enter pressed the moment `data-conn` reads "connected",
        // well before `data-session-status` leaves "none"). Deferred into
        // {@link AppState.queuedBeforeReady} instead, exactly like branch 3's `queuedSubmit`
        // below queues a line that arrived while the slot was busy -- {@link
        // flushQueuedBeforeReady} sends it the instant it is finally safe to (see that
        // function's own doc for what "safe" means here). No echo yet: unlike `queuedSubmit`,
        // there is no session to hang a chat item off of at all.
        if (state.queuedBeforeReady === null) {
          return [{ ...applied, queuedBeforeReady: event.text }, []];
        }
        state.chat.push({
          kind: "notice",
          text: "a line is already queued — the session is still starting",
        });
        return [applied, []];
      }
      // UI fix-up (2026-09-03, item 1): `entry.kind === "ready"` names a session, but says
      // nothing about whether THIS client has finished receiving the backlog that already
      // existed when it became known -- including the session's own opening `Preamble`
      // (`session_start`'s own row). Submitting into that window is exactly how a local echo
      // ends up ahead of `session_start` in the transcript ({@link sessionCaughtUpToReady}'s own
      // doc): deferred into the SAME queue as the "not ready at all" case just above, for the
      // identical reason and with the identical "one at a time" notice.
      if (!sessionCaughtUpToReady(state)) {
        if (state.queuedBeforeReady === null) {
          return [{ ...applied, queuedBeforeReady: event.text }, []];
        }
        state.chat.push({
          kind: "notice",
          text: "a line is already queued — the session is still starting",
        });
        return [applied, []];
      }
      const session = state.entry.summary.id;

      // Branch 2 (`:832-836`): MID-TURN STEERING. `turnIsRunning` (F9), not `state.turn` alone
      // -- a turn another client started makes steering the right move here too, provided
      // Steering is served, even though THIS client's own slot has nothing outstanding.
      if (shouldSteer(state.connected, turnIsRunning(state), true)) {
        state.chat.pushPendingEcho(event.text);
        return [
          { ...applied, steersInFlight: [...state.steersInFlight, event.text] },
          controlEffect({
            method: "turn/steer",
            params: { session, channel: "steer", drain: "one_at_a_time", content: textContent(event.text) },
          }),
        ];
      }

      // Branch 3 (`:838-857`): a turn is running -- either OUR OWN slot is occupied by
      // `turn/submit`, or another client's turn is (F9's `turnIsRunning`, not `state.turn`
      // alone: queuing here, rather than blindly sending into a turn we know is occupied
      // elsewhere, is what makes "the queue is visible or it does not exist" (spec §8.2) true
      // for the bystander case too) -- and `Steering` is either unserved or there is no session
      // to steer. The FIRST queues visibly and echoes once; a SECOND is refused with a notice
      // and echoes NOTHING (it will never be sent, so an echo would be a lie).
      if (turnIsRunning(state)) {
        if (state.queuedSubmit === null) {
          state.chat.pushPendingEcho(event.text);
          return [{ ...applied, queuedSubmit: event.text }, []];
        }
        state.chat.push({
          kind: "notice",
          text: "a line is already queued — wait for the in-flight request (one turn at a time, v1)",
        });
        return [applied, []];
      }

      // Branch 4 (`:864-867`): otherwise, an ordinary submit. gui.md §8 item 7 (batch G2; widened
      // to N images by the 2026-09-19 multi-image batch): every STAGED entry of
      // `pendingAttachments` rides along as an image block, echoed in the pending echo too (an
      // attachment marker, not a guess -- {@link AppState.pendingAttachments}'s own doc) -- and
      // the WHOLE list is CONSUMED here, immediately, the same "optimistic, not after the reply"
      // timing `turn: "running"` already uses on this exact line. Clearing the list wholesale
      // (rather than only the `"staged"` entries `contentBlocksFor` actually sent) is a
      // deliberate widening from the single-slot batch, not an oversight: an entry still
      // `"uploading"` at submit time belongs to THIS message (the human attached it before
      // pressing Enter), not silently to whatever gets typed next, so it is dropped from the
      // composer's view the same instant everything else is -- its `blob/put` still runs to
      // completion (`pendingIntent` is untouched here), and `advanceBlobPut` finds no matching
      // entry to stage, the identical "discarded mid-upload" no-op `discard_pending_attachment`
      // already relies on.
      const attachments = state.pendingAttachments;
      const stagedImages = attachments.filter((a): a is Extract<PendingAttachment, { status: "staged" }> => a.status === "staged").map((a) => a.image);
      state.chat.pushPendingEcho(event.text, stagedImages);
      return [
        { ...applied, turn: "running", pendingAttachments: [] },
        requestEffects([turnSubmitRequest(state, session, contentBlocksFor(event.text, attachments), undefined, event.checks)]),
      ];
    }

    // Paste-to-attach (gui.md §8 item 7, batch G2), widened to drag-and-drop and the file-picker
    // button (the "review it like ChatGPT / Claude Code desktop does" ask, 2026-09-04):
    // `ui/Composer.tsx`'s paste/drop/file-input handlers all funnel into this SAME event --
    // `imageFromDataTransfer`/`imageFromFile` already measured `decodedByteLength`/`mime`/
    // `width`/`height` and base64-encoded the file by the time this reducer ever sees it, so
    // this case has no way to tell which of the three input methods produced it (nor does it
    // need to) -- everything below is refusal ordering, never IO.
    case "paste_image": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // Refusal 1: the 12 MiB pre-check (`MAX_BLOB_BYTES_CLIENT`'s own doc cites
      // `crates/server/src/blob.rs:49`). Checked BEFORE the capability/busy gates below: an
      // oversized paste is refused on its own facts alone, independent of connection state.
      if (event.decodedByteLength > MAX_BLOB_BYTES_CLIENT) {
        state.chat.push({
          kind: "warning",
          text: `image too large to attach: ${event.decodedByteLength} bytes exceeds the ${MAX_BLOB_BYTES_CLIENT}-byte limit (crates/server/src/blob.rs's MAX_BLOB_BYTES)`,
        });
        return [applied, []];
      }
      // Refusal 2: Global Constraint 2/3's outbound half -- no `blob/put` is constructible when
      // `Blobs` is unserved (see `blobsServed`'s own doc: unreachable against a real server, but
      // proven anyway, the same discipline `approval_decide`'s own F1 fix uses).
      if (!blobsServed(state.connected)) {
        state.chat.push({
          kind: "warning",
          text: "this connection does not advertise the Blobs capability — refusing to attach an image",
        });
        return [applied, []];
      }
      // Refusal 3: Global Constraint 7 -- `blob/put` occupies the SAME ordinary slot every other
      // SLOT_BOUND method does; a paste while the slot is busy for anything ELSE (a running turn,
      // a switch/new/close chain, the entry sequence itself) is refused outright, exactly like
      // `startChain`'s own refusal. Widened by the 2026-09-19 multi-image batch: an `awaiting_
      // blob_put` ALREADY in flight for an EARLIER image from this same multi-select/drop gesture
      // no longer refuses here -- it queues (the accept path below), which is the one change this
      // batch makes to this refusal's own condition. `isOrdinarySlotBusy` still fires unchanged
      // for every other kind of busy, since Global Constraint 7's single real wire slot is
      // otherwise exactly as occupied as it always was.
      const blobPutInFlight = state.pendingIntent !== null && state.pendingIntent.kind === "awaiting_blob_put";
      if (!blobPutInFlight && isOrdinarySlotBusy(state)) {
        state.chat.push({
          kind: "notice",
          text: "cannot attach an image while a request is already in flight — try again once it finishes",
        });
        return [applied, []];
      }
      // Refusal 4 (new, the multi-image batch): the cap (`MAX_PENDING_ATTACHMENTS`'s own
      // provenance doc) -- refused outright with a notice, never a silent drop and never a
      // replace (the single-slot batch's "replace... with a notice" rule does not carry over:
      // there is no longer only one slot for a new image to displace).
      if (state.pendingAttachments.length >= MAX_PENDING_ATTACHMENTS) {
        state.chat.push({
          kind: "notice",
          text: `cannot attach more than ${MAX_PENDING_ATTACHMENTS} images to one message`,
        });
        return [applied, []];
      }
      const localId = state.nextAttachmentLocalId;
      const staged: PendingAttachment = { localId, status: "uploading", base64: event.base64, mime: event.mime, width: event.width, height: event.height };
      const pendingAttachments = [...state.pendingAttachments, staged];
      if (blobPutInFlight) {
        // Queues behind the upload already in flight -- no `blob/put` sent yet for THIS entry;
        // `advanceBlobPut`'s own queue-advance is what sends it, once the current one resolves
        // (confirmed or failed, either way -- that function's own doc).
        return [{ ...applied, pendingAttachments, nextAttachmentLocalId: localId + 1 }, []];
      }
      return [
        {
          ...applied,
          pendingAttachments,
          pendingIntent: { kind: "awaiting_blob_put", localId },
          nextAttachmentLocalId: localId + 1,
        },
        requestEffects([{ method: "blob/put", params: { data: event.base64 } }]),
      ];
    }

    // The pre-send preview strip's own remove control (this event's own doc, above) -- pure,
    // client-side only, no wire call. Widened to name ONE of N entries by `localId` (the
    // 2026-09-19 multi-image batch).
    case "discard_pending_attachment": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const pendingAttachments = applied.pendingAttachments.filter((a) => a.localId !== event.localId);
      if (pendingAttachments.length === applied.pendingAttachments.length) {
        return [applied, []]; // no matching entry -- a defensive no-op (this event's own doc).
      }
      return [{ ...applied, pendingAttachments }, []];
    }

    // `runtime/blobs.ts`'s `fetch_blob` effect settled (gui.md §8 item 7, batch G2) -- neither
    // arm ever re-emits `fetch_blob` for the SAME hash (`blobsRequested` is permanent, set at
    // the emitting site in `stream_event`, never here), so a permanently-failing hash costs one
    // request, not an unbounded retry loop.
    case "blob_fetched": {
      const blobObjectUrls = new Map(state.blobObjectUrls);
      blobObjectUrls.set(event.hash, event.objectUrl);
      return [{ ...state, blobObjectUrls, appliedCount: state.appliedCount + 1 }, []];
    }

    case "blob_fetch_failed": {
      // Documented no-op (see this event's own doc): the image this hash names never gets an
      // `<img>`, and nothing on screen names the failure -- `blobsRequested` already remembers
      // not to ask again.
      return [{ ...state, appliedCount: state.appliedCount + 1 }, []];
    }

    case "build_stamp_mismatch": {
      // Non-fatal (maintainer ruling 2026-08-30): sets the sticky flag `ui/BuildStampBanner.tsx`
      // renders from and nothing else -- the socket stays live, `connection`/`entry`/`chat` are
      // all untouched, exactly like `runtime/supervisor.ts`'s own `onBuildStampMismatch` firing
      // alongside (never instead of) `enterLive`.
      return [{ ...state, buildStampStale: true, appliedCount: state.appliedCount + 1 }, []];
    }

    // `App::interrupt_turn` (`app.rs:1001-1021`), ported: `Esc` mid-turn is a real
    // `turn/interrupt` on the CONTROL path when `Steering` is served, and an honest notice --
    // never a request -- when it is not (Global Constraint 2's outbound half).
    case "interrupt_turn": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (!turnIsRunning(state)) {
        // `ui/Composer.tsx`'s own `escapeIntent` only dispatches this while a turn is running;
        // kept as a defensive no-op rather than a throw for a direct layer-1 dispatch.
        // `turnIsRunning` (F9), not `state.turn` alone -- Esc should interrupt a turn another
        // client started too, provided Steering is served (checked next).
        return [applied, []];
      }
      if (!steeringServed(state.connected)) {
        state.chat.push({
          kind: "notice",
          text: "this server does not serve steering — a running turn cannot be interrupted (tui-crate.md §4)",
        });
        return [applied, []];
      }
      // Task 16: a control frame requires a live transport just as much as an ordinary one does
      // -- the active session's `turnBySession` entry can still read `running: true` here
      // (frozen at its last known value by `applyTransportLoss`, which deliberately does not
      // fabricate a change to it), so this guard is what stops a stale "running" belief from
      // constructing a `turn/interrupt` this client has no socket to send it on.
      if (state.connection.type !== "connected") {
        state.chat.push({ kind: "notice", text: "not connected — cannot interrupt right now." });
        return [applied, []];
      }
      if (state.entry.kind !== "ready") {
        return [applied, []]; // unreachable in practice: a running turn implies a session.
      }
      const session = state.entry.summary.id;
      if (state.stopping === session) return [applied, []];
      return [{ ...applied, stopping: session }, controlEffect({ method: "turn/interrupt", params: { session } })];
    }

    // The inbound half of Global Constraint 2, request side (`app.rs:970-976`, ported
    // verbatim): refused with a banner and NEVER queued when `Approvals` is unserved.
    case "approval_request": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const outcome = requestApproval(state.approvals, event.approval, event.session, event.request, approvalsServed(state.connected));
      if (outcome.banner !== null) {
        state.chat.push({ kind: "warning", text: outcome.banner });
        return [applied, []];
      }
      if (state.entry.kind === "ready" && event.session === state.entry.summary.id) {
        state.trace.observeApproval(event.request.call, event.approval);
      }
      return [{ ...applied, approvals: outcome.queue }, []];
    }

    // The SAME gate, resolved side (protocol-amendments-gui.md §5.3): refused with a banner and
    // changes NO dialog state when unserved; dismisses the matching id otherwise.
    case "approval_resolved_notification": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const outcome = resolveApproval(state.approvals, event.approval, event.session, approvalsServed(state.connected));
      if (outcome.banner !== null) {
        state.chat.push({ kind: "warning", text: outcome.banner });
        return [applied, []];
      }
      const shown = approvalsForActiveSession(state)[0];
      if (shown?.approval === event.approval && shown.session === event.session &&
          !state.chat.markDecidedElsewhere(shown.prompt.call)) {
        state.chat.push({ kind: "notice", text: "this approval was decided elsewhere" });
      }
      return [{ ...applied, approvals: outcome.queue }, []];
    }

    // `approval.rs:73-85`'s `answer`, ported: the entry leaves the queue HERE, at the keypress
    // -- not on the later `ApprovalRecorded` reply -- so a slow reply can never leave a dead
    // takeover up.
    case "approval_decide": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // F1 fix (HIGH, adversarial review 2026-08-29): Global Constraint 2's outbound half --
      // "no approval/respond is constructible when Approvals is unserved" -- had NO guard
      // here at all. This gate stands independently of whatever cleared (or failed to clear)
      // the queue on a capability downgrade above: a keypress reaching this reducer case is
      // the one place that actually puts an `ApprovalResponse` frame on the wire, so this is
      // the last line of defense even if the queue were somehow still populated.
      if (!approvalsServed(state.connected)) {
        state.chat.push({
          kind: "warning",
          text: "this connection no longer advertises the Approvals capability — refusing to answer (Global Constraint 2)",
        });
        return [applied, []];
      }
      // The global queue may start with a background session. Never substitute
      // that prompt (or the next one) for the exact card the person saw.
      if (!event.card || state.entry.kind !== "ready" || event.card.session !== state.entry.summary.id) return [applied, []];
      const outcome = answerFront(state.approvals, event.card);
      if (outcome === null) {
        return [applied, []]; // nothing open to answer -- unreachable through the UI.
      }
      return [
        {
          ...applied,
          approvals: outcome.queue,
          answeredApprovals: [...state.answeredApprovals, [outcome.approval, event.decision, event.card.session]],
        },
        controlEffect({ method: "approval/respond", params: { approval: outcome.approval, decision: event.decision } }),
      ];
    }

    // The ask_user spec (2026-10-06). A question has no capability gate of its own to refuse
    // on (`runtime/questions.ts`'s header), so a request is simply queued; a repeat of an id
    // already queued changes nothing.
    case "question_request": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return [{ ...applied, questions: requestQuestion(state.questions, event.question, event.session, event.questions) }, []];
    }

    case "question_resolved_notification": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // The card ON SCREEN going away under a person who had not answered it is the one case
      // worth a line (an approval says "decided elsewhere" the same way): it was answered in
      // another window, timed out, was cancelled by an interrupt, or its turn ended. A question
      // behind an approval, or for another session, was never in front of them; and one this
      // client answered itself is just the reply it was waiting for.
      const open = approvalsForActiveSession(state).length === 0 ? questionsForActiveSession(state)[0] : undefined;
      if (open !== undefined && open.question === event.question && !open.sending) {
        state.chat.push({ kind: "notice", text: QUESTION_CLOSED_NOTICE });
      }
      return [{ ...applied, questions: resolveQuestion(state.questions, event.question) }, []];
    }

    case "question_answer":
      return respondToQuestion(state, event.question, event.answers);

    case "question_dismiss":
      return respondToQuestion(state, event.question, null);

    case "close_team_history":
      return [{ ...state, teamHistory: null }, []];
    case "team_history": {
      if (state.connection.type !== "connected") return [state, []];
      const before = event.before;
      const pending: RequestBody = { method: "team/activity", params: { before, include_hidden: state.sessionListFilter !== "exclude" } };
      const previous = state.teamHistory?.before === before ? state.teamHistory : null;
      const teamHistory = { pending, before, revision: state.teamHistory?.revision ?? 0, runs: previous?.runs ?? [], next: previous?.next ?? null, error: null };
      return [{ ...state, teamHistory }, controlEffect(pending)];
    }
    case "goal_control": {
      if (state.entry.kind !== "ready" || state.connection.type !== "connected") return [state, []];
      const session = state.entry.summary.id;
      const previous = state.goal?.session === session ? state.goal : null;
      if (previous?.pending && previous.pending.params.action.kind !== "get") return [state, []];
      const pending = { method: "goal/control" as const, params: { session, action: event.action } };
      return [{ ...state, goal: { session, view: previous?.view ?? null, pending, error: null } }, controlEffect(pending)];
    }
    case "team_mode": {
      if (state.connection.type !== "connected" || state.teamModePending !== null) return [state, []];
      const pending: RequestBody = { method: "team/mode", params: { mode: event.mode, ...(event.limits && { limits: event.limits }) } };
      return [{ ...state, teamModePending: pending, teamModeError: null }, controlEffect(pending)];
    }
    case "search_sessions": {
      const query = event.query.trim();
      if (!query || state.connection.type !== "connected") return [{ ...state, sessionSearch: null }, []];
      const sessionSearch = searchPage(query, state.sessions.map((s) => s.id), []);
      return [{ ...state, sessionSearch }, sessionSearch.pending ? controlEffect(sessionSearch.pending) : []];
    }
    case "close_preview":
      return [{ ...state, editPreview: null }, []];
    case "preview_turn": {
      const turn = state.chat.liveChanges.currentTurn();
      if (state.entry.kind !== "ready" || state.connection.type !== "connected" || turn === null) return [state, []];
      const pending: RequestBody = { method: "turn/preview", params: { session: state.entry.summary.id, turn } };
      return [{ ...state, editPreview: { pending, path: event.path, diff: null, error: null } }, controlEffect(pending)];
    }
    case "local_action": {
      const { body } = event;
      if (state.connected === null || state.connection.type !== "connected" ||
          state.entry.kind !== "ready" || state.entry.summary.id !== body.params.session ||
          state.warmth?.pending || state.comparison?.pending ||
          !sessionCaughtUpToReady(state) || turnIsRunning(state)) return [state, []];
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (body.method === "models/warm") {
        if (body.params.unload && (!state.warmth?.warmed || state.warmth.params.session !== body.params.session)) return [state, []];
        const message = body.params.unload ? "Releasing model…" : "Loading into memory…";
        return [{ ...applied, warmth: { params: body.params, pending: true, message, warmed: false } }, controlEffect(body)];
      }
      return [{ ...applied, comparison: {
        params: body.params, pending: true, message: "Testing both snapshots…", before: "", after: "", caught: false,
      } }, controlEffect(body)];
    }
    case "control_reply": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      switch (event.method) {
        case "goal/control": {
          const goal = state.goal;
          if (!goal?.pending || goal.pending !== event.lookup ||
              state.entry.kind !== "ready" || state.entry.summary.id !== goal.session) return [applied, []];
          const reply = event.outcome.ok ? event.outcome.value : null;
          if (reply?.type !== "goal" || reply.session !== goal.session ||
              (reply.goal !== null && !isGoalView(reply.goal))) {
            const error = event.outcome.ok ? "Could not read the goal." : event.outcome.error.message;
            return [{ ...applied, goal: { ...goal, error, pending: null } }, []];
          }
          return [{ ...applied, goal: { ...goal, view: reply.goal, pending: null, error: null } }, []];
        }
        case "team/activity": {
          const page = state.teamHistory;
          if (!page?.pending || page.pending !== event.lookup) return [applied, []];
          const reply = event.outcome.ok ? event.outcome.value : null;
          if (reply?.type !== "team_activity" || !Array.isArray(reply.runs) || !reply.runs.every(isTeamRun) ||
              !(reply.next === null || Number.isSafeInteger(reply.next))) {
            const error = event.outcome.ok ? "Could not load agent activity." : event.outcome.error.message;
            return [{ ...applied, teamHistory: { ...page, pending: null, error } }, []];
          }
          const teamHistory = { ...page, pending: null, runs: reply.runs, next: reply.next };
          return [{ ...applied, teamHistory }, []];
        }
        case "team/mode": {
          if (!state.teamModePending || event.lookup !== state.teamModePending) return [applied, []];
          const reply = event.outcome.ok ? event.outcome.value : null;
          if (reply?.type === "team_mode" && isTeamLimits(reply.limits) && ["centralized", "swarm", "hybrid"].includes(reply.mode)) {
            return [{ ...applied, teamMode: reply.mode, teamLimits: reply.limits, teamModePending: null, teamModeError: null }, []];
          }
          const teamModeError = event.outcome.ok ? "Could not read the team setting." : event.outcome.error.message;
          return [{ ...applied, teamModePending: null, teamModeError }, []];
        }
        case "session/search": {
          const search = state.sessionSearch;
          // Slot keeps the original read request by identity, including on errors.
          if (!search?.pending || search.pending !== event.lookup) return [applied, []];
          const reply = event.outcome.ok ? event.outcome.value : null;
          if (reply?.type !== "session_matches" || reply.query !== search.query ||
              !Array.isArray(reply.matches) || !reply.matches.every((m) => Array.isArray(m) &&
                m.length === 3 && m.every((v) => typeof v === "string"))) {
            return [{ ...applied, sessionSearch: { ...search, pending: null, failed: true } }, []];
          }
          const sessionSearch = searchPage(search.query, search.remaining, [...search.matches, ...reply.matches]);
          return [{ ...applied, sessionSearch }, sessionSearch.pending ? controlEffect(sessionSearch.pending) : []];
        }
        case "turn/preview": {
          const preview = state.editPreview;
          if (!preview?.pending || preview.pending !== event.lookup) return [applied, []];
          const value = event.outcome.ok ? event.outcome.value : null;
          const diff = value?.type === "turn_diff" && state.entry.kind === "ready" &&
            value.session === state.entry.summary.id && value.turn === state.chat.liveChanges.currentTurn() &&
            typeof value.text === "string" ? value : null;
          const error = event.outcome.ok ? "Could not load live edits." : event.outcome.error.message;
          return [{ ...applied, editPreview: { ...preview, pending: null, diff, error: diff ? null : error } }, []];
        }
        case "models/warm": {
          const pending = state.warmth;
          if (!pending?.pending) return [applied, []];
          const value = event.outcome.ok ? event.outcome.value : null;
          const reply = value?.type === "model_warmth" && value.session === pending.params.session &&
            typeof value.warmed === "boolean" && typeof value.loaded === "boolean" &&
            (!value.warmed || value.loaded) && (pending.params.unload ? !value.loaded : value.loaded) ? value : null;
          const message = !event.outcome.ok ? event.outcome.error.message : !reply ? "Could not confirm model state."
            : reply.warmed ? "Loaded · five-minute idle limit requested" : reply.loaded ? "Already loaded in Ollama" : "Released from memory";
          return [{ ...applied, warmth: { ...pending, pending: false, message, warmed: reply?.warmed === true } }, []];
        }
        case "turn/compare": {
          const pending = state.comparison;
          if (!pending?.pending) return [applied, []];
          const value = event.outcome.ok ? event.outcome.value : null;
          const reply = value?.type === "test_comparison" && value.session === pending.params.session &&
            value.turn === pending.params.turn && typeof value.caught === "boolean" &&
            typeof value.detail === "string" && typeof value.before === "string" && typeof value.after === "string"
            ? value : null;
          const message = event.outcome.ok ? reply?.detail ?? "Unrecognized comparison reply." : event.outcome.error.message;
          return [{ ...applied, comparison: { ...pending, pending: false, message, caught: reply?.caught === true,
            before: reply?.before ?? "", after: reply?.after ?? "" } }, []];
        }
        case "question/respond": {
          if (event.outcome.ok) {
            // `question_recorded`: the answer was heard. The entry is NOT removed here -- it
            // leaves with `question/resolved`, which follows on the same socket.
            return [applied, []];
          }
          const { error } = event.outcome;
          if (error.data !== null && error.data.kind === "question") {
            // -32007: the server no longer knows this id (answered elsewhere, timed out, or the
            // turn ended an instant before this answer arrived). The card is dead; say so only if
            // it was still up -- `question/resolved` may have taken it already.
            const stale = error.data.question;
            if (state.questions.some((pending) => pending.question === stale)) {
              state.chat.push({ kind: "notice", text: QUESTION_STALE_NOTICE });
            }
            return [{ ...applied, questions: resolveQuestion(state.questions, stale) }, []];
          }
          // Anything else -- chiefly the -32602 for answers the server will not take -- leaves the
          // question pending, so the card stays and says why.
          return [{ ...applied, questions: refuseAnswer(state.questions, error.message) }, []];
        }
        case "approval/respond": {
          if (event.outcome.ok && event.outcome.value.type === "approval_recorded") {
            const approvalId = event.outcome.value.approval;
            const index = state.answeredApprovals.findIndex(([id]) => id === approvalId);
            const entry = state.answeredApprovals[index];
            if (entry !== undefined) {
              // The acknowledgement only retires this client request. The
              // durable approval_decided event updates the original card,
              // identically on replay and when another window answers.
              return [
                { ...applied, answeredApprovals: state.answeredApprovals.filter((_, i) => i !== index) },
                [],
              ];
            }
            return [applied, []];
          }
          if (!event.outcome.ok) {
            state.chat.push({ kind: "error", error: event.outcome.error });
          }
          return [applied, []];
        }
        case "turn/interrupt": {
          // Only TurnEnded decides the outcome. An acknowledgment can even arrive
          // after that event, or while we're subscribed to a different session.
          if (event.outcome.ok || state.stopping === null ||
              (event.interruptSession !== undefined && event.interruptSession !== state.stopping)) {
            return [applied, []];
          }
          if (event.outcome.error.data?.kind === "no_active_turn") {
            if (state.lastTurnEndReason === "completed") {
              state.chat.push({ kind: "notice", text: "The response finished before Stop took effect." });
            }
          } else {
            state.chat.push({ kind: "error", error: event.outcome.error });
          }
          return [{ ...applied, stopping: null }, []];
        }
        case "turn/steer": {
          const [text, ...rest] = state.steersInFlight;
          const drained = { ...applied, steersInFlight: rest };
          if (text === undefined) {
            return [drained, []]; // unreachable: a steer reply implies a prior send.
          }
          if (!event.outcome.ok) {
            // `-32009 SteerRejected` (`crates/tui/src/chat.rs:267-281`): fails the pending echo
            // MATCHING this text, never the oldest one -- a running turn's own submit is
            // always older, so "oldest" would fail the wrong line.
            const data = event.outcome.error.data;
            const message =
              data !== null && data.kind === "steer_rejected"
                ? `${event.outcome.error.message} (requested ${data.requested}, configured ${data.configured})`
                : event.outcome.error.message;
            state.chat.push({ kind: "error", error: { ...event.outcome.error, message } });
            state.chat.failPendingEchoMatching(text);
          }
          return [drained, []];
        }
        default:
          // `is_control_method`'s set is exactly the four above (`client.rs:1150-1152`, plus
          // `question/respond`) -- a fifth method here would be a routing defect elsewhere, not
          // something to render.
          return [applied, []];
      }
    }

    case "retry_now": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connection.type !== "cannot_connect") {
        // Honesty over convenience (Constraint 10): retrying a connection that is not actually
        // blocked would be a click with no meaning.
        return [applied, []];
      }
      return [{ ...applied, connection: { type: "connecting" } }, [{ type: "reconnect" }]];
    }

    case "retry_entry": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.connected === null || state.entry.kind === "ready") {
        // Honesty over convenience (Constraint 10), same stance as `retry_now` just above:
        // nothing to restart without a handshake, and a `"ready"` sequence has nothing left to
        // retry (the button that dispatches this only ever renders for `entry.kind ===
        // "no_provider"`, but this reducer never trusts the UI alone to enforce that).
        return [applied, []];
      }
      // The EXACT restart the `"connected"` case below runs for a reconnect that never reached
      // `"ready"` (Task 16) -- `start()` re-issues `models/list` fresh, and this time
      // `AgentIngredients::rediscover` (server-crate.md) may answer with a real roster.
      const [entryState, requests] = start(state.connected);
      return [{ ...applied, entry: entryState, pendingIntent: null }, requestEffects(requests)];
    }

    case "switch_session": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return switchSession(applied, event.target);
    }

    case "new_session": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no roster/workspace confirmed yet -- nothing to create against.
      }
      return createSessionChain(applied, defaultModel(state.entry.models), false);
    }

    case "close_session": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      // `overlay.rs:117-134`, ported: NO `stream/unsubscribe` first, deliberately -- a closed
      // session can never append again, so a leftover server-side subscription is inert, and
      // skipping it keeps this a two-step chain under the one-request rule. Closing the
      // ACTIVE session is not special-cased here: it still just closes and refreshes the list --
      // `entry`/`chat`/`turn` are left exactly as they were (the same "no navigating away"
      // ruling spec §6.2 states), so a human closing the session they are looking at sees its
      // row move to the dimmed tail without the transcript underneath it changing at all.
      const effects = requestEffects([{ method: "session/close", params: { session: event.target, reason: "closed" } }]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_close" } }, effects];
    }

    // The sidebar's own delete affordance (gui.md §8 item 8's UI half, landed 2026-09-19):
    // `session/delete` on the ordinary slot, refused (never queued) when it is busy -- the same
    // stance `close_session`/`fetch_turn_diff`/`compact` above already take. Unlike
    // `close_session`, available for an OPEN session too (`Sidebar.tsx`'s own row doc): the
    // active-session handoff lives entirely in the reply ({@link advanceIntent}'s
    // `awaiting_delete` arm), not here.
    case "delete_session": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const effects = requestEffects([{ method: "session/delete", params: { session: event.target } }]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_delete", target: event.target } }, effects];
    }

    // The sidebar footer's "show hidden" toggle (gui.md §8 item 8's UI half): flips
    // `sessionListFilter` and re-issues `session/list` on the ordinary slot, reusing the SAME
    // `awaiting_refresh_sessions` reply step `close_session`'s own refresh already uses -- no
    // second response-handling arm for what is, on the wire, an ordinary re-list.
    case "toggle_hidden_sessions": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const nextFilter: HiddenFilter = state.sessionListFilter === "exclude" ? "include" : "exclude";
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const effects = requestEffects([{ method: "session/list", params: { limit: 50, cwd: null, hidden: nextFilter } }]);
      return [{ ...applied, teamHistory: null, sessionListFilter: nextFilter, pendingIntent: { kind: "awaiting_refresh_sessions" } }, effects];
    }

    // The sidebar's "show children" toggle, turning ON ({@link AppEvent}'s own
    // `reveal_child_sessions` doc has the full account of why a re-list is the honest answer
    // here and why this is not the deleted background poll returning). Byte-for-byte
    // `toggle_hidden_sessions` above minus the filter flip: a child row is absent from
    // `state.sessions` because it was CREATED after the last list, not because a filter hid it,
    // so `sessionListFilter` is carried through unchanged rather than toggled.
    case "reveal_child_sessions": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const effects = requestEffects([
        { method: "session/list", params: { limit: 50, cwd: null, hidden: state.sessionListFilter } },
      ]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_refresh_sessions" } }, effects];
    }

    case "switch_model": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no session yet -- `/model` has nothing to compare against.
      }
      const roster = state.entry.models;
      const target = resolveModel(roster, event.name);
      if (target === null) {
        const names = roster.map((m) => m.name).join(", ") || "(none)";
        state.chat.push({ kind: "notice", text: `no such model "${event.name}" — roster is: ${names}` });
        return [applied, []];
      }
      // Picking the choice the current session already runs is a local notice, no wire traffic
      // (`App::switch_model`, `app.rs:858-864`, ported).
      if (state.entry.summary.model === target.name || state.entry.summary.model === target.model_tag) {
        state.chat.push({ kind: "notice", text: `already on ${target.name}` });
        return [applied, []];
      }
      const [next, effects] = createSessionChain(applied, target.name, true);
      // Stashed only when the chain actually started (Constraint 7: a request attempted while
      // the slot is occupied is refused with the standard notice and nothing is stashed --
      // `startChain`/`createSessionChain` return `effects` empty in that case, and `issue_request`
      // has no equivalent here since `requestEffects` never fails to construct an effect list;
      // the real refusal is Task 14's existing occupied-slot handling elsewhere in this file).
      return [effects.length > 0 ? { ...next, modelSwitch: target.name } : next, effects];
    }

    case "command_rejected": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      state.chat.push({ kind: "notice", text: event.text });
      return [applied, []];
    }

    // Task 12's "View diff" control (diffs.md §6.1 item 3): `turn/diff` on the ordinary slot.
    case "fetch_turn_diff": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (!shouldIssueDiffFetch(state.diffs, event.session, event.turn)) {
        // Already loading, loaded, or resolved to `no_snapshot` -- served from the store, never
        // re-issued (Task 11's own "Tests first" item 3).
        return [applied, []];
      }
      if (isOrdinarySlotBusy(applied)) {
        // Global Constraint 7: a diff fetch is an ORDINARY request (diffs.md §6.3 -- it is not
        // one of the three CONTROL methods), so it is refused, never queued, exactly like
        // `close_session`'s own refusal above.
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const diffs = new Map(applied.diffs);
      diffs.set(diffKey(event.session, event.turn), { kind: "loading" });
      const effects = requestEffects([
        { method: "turn/diff", params: { session: event.session, turn: event.turn, paths: [] } },
      ]);
      return [
        { ...applied, diffs, pendingIntent: { kind: "awaiting_turn_diff", session: event.session, turn: event.turn } },
        effects,
      ];
    }

    // `/compact` (compaction.md §9.1 item 2, compaction-plan.md Task 12): `turn/compact` on the
    // ordinary slot, both fields `null` -- "the harness decides" (compaction.md §6.1), exactly
    // what a `/compact` command sends per that ruling. `turn/compact` is bucketed `SLOT_BOUND`
    // (`runtime/methods.ts`), not `CONTROL`: compaction.md §6.4 states there is no deadlock for a
    // bypass to solve, so this is an ORDINARY request, refused rather than queued when the slot
    // is busy -- the same stance `fetch_turn_diff`/`close_session` already take.
    case "compact": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no session yet -- nothing to compact.
      }
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const session = state.entry.summary.id;
      const effects = requestEffects([{ method: "turn/compact", params: { session, range: null, strategy: null } }]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_compact" } }, effects];
    }

    // The mode chip's own cycle (permission-modes-plan.md Task 9, auto-mode-plan.md Task 9,
    // permission-modes.md §12.1): `session/setMode` on the ordinary slot, refused (never queued)
    // when it is busy -- the same stance `compact`/`open_skill_menu` above already take, since
    // `session/setMode` is bucketed `SLOT_BOUND` too (`runtime/methods.ts`), not `CONTROL`
    // (nothing on the server blocks waiting for a client's answer to a mode change, that file's
    // own doc). A silent no-op with no session yet, or with {@link AppState.mode} still `null`
    // (Ruling P7's brief not-yet-loaded window) -- there is nothing to cycle from.
    //
    // `event.target` (ui-mac-native-plan.md T1b): the picker's direct request, through this SAME
    // path -- the session/mode guard and the busy guard both apply to it unchanged. Naming the
    // mode already in effect (`modePendingTo ?? mode`, see the event's own doc for why the
    // pending overlay is part of "in effect") sends nothing and says nothing, and is decided
    // BEFORE the busy check: a request that was never going to need the slot should not be
    // answered with "a request is already in flight".
    case "set_mode": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready" || state.mode === null) {
        return [applied, []];
      }
      if (event.target !== undefined && event.target === (state.modePendingTo ?? state.mode)) {
        return [applied, []];
      }
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const session = state.entry.summary.id;
      const target = event.target ?? NEXT_MODE[state.mode];
      const effects = requestEffects([{ method: "session/setMode", params: { session, mode: target } }]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_set_mode" } }, effects];
    }

    // The thinking picker (the T4b brief): a pure write to {@link AppState.effortBySession}. No
    // request and no `isOrdinarySlotBusy` check -- the level is read when a `turn/submit` is BUILT
    // ({@link turnSubmitRequest}), so choosing one mid-turn costs nothing and applies from the next
    // message. A fresh `Map` each time: the state is replaced, never mutated, so a subscriber sees
    // the change.
    case "set_effort": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return [{ ...applied, effortBySession: new Map(state.effortBySession).set(event.session, event.level) }, []];
    }

    // A choice read back from `localStorage`: fills an ABSENT entry only. An entry that is present --
    // a level, or the explicit `null` of "Default" -- was made in this tab and wins over a stored
    // value that is older by definition.
    case "restore_effort": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.effortBySession.has(event.session)) {
        return [applied, []];
      }
      return [{ ...applied, effortBySession: new Map(state.effortBySession).set(event.session, event.level) }, []];
    }

    // The composer's own `/` menu opening (skills.md §10.2, skills-plan.md Task 16): `skill/list`
    // on the ordinary slot, refused (never queued) when it is busy -- the same stance
    // `fetch_turn_diff`/`compact` above already take, since `skill/list` is bucketed `SLOT_BOUND`
    // too (`runtime/methods.ts`), not `CONTROL`. A silent no-op with no session yet: the menu
    // simply has nothing to show until one exists.
    case "open_skill_menu": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []];
      }
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const session = state.entry.summary.id;
      const effects = requestEffects([{ method: "skill/list", params: { session } }]);
      return [{ ...applied, pendingIntent: { kind: "awaiting_skills" } }, effects];
    }

    // `/skill <name> [args]` or its `/<name>` sugar, already resolved against the known catalog
    // by `ui/App.tsx`'s own `resolveSlashLine` (skills.md §10.1, skills-plan.md Task 16) -- the
    // wire send itself is {@link sendSkillInvocation}, shared with the deferred retry below.
    case "submit_skill": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      // THE ONE DEFERRED-RATHER-THAN-REFUSED busy reason: the composer's own `/` menu opens (and
      // its `skill/list` refetches, skills.md §10.2's "refresh on each open") the INSTANT a `/`-
      // prefixed draft exists at all -- so a fully-typed `/skill name args` line reaching Enter
      // races that refresh for the SAME ordinary slot (Global Constraint 7), and can lose even
      // though the human did nothing wrong. Recognized narrowly, by pendingIntent KIND, not by
      // `isOrdinarySlotBusy` generally: a running turn (this client's own or a bystander's) still
      // refuses outright immediately below, unchanged from before -- only the menu's own
      // background, no-user-visible-consequence-of-its-own fetch (this file's own `awaiting_skills`
      // reply doc: "no chat item, no notice") is worth waiting out rather than dropping the
      // submission and making the human notice and retype it.
      if (!turnIsRunning(applied) && applied.pendingIntent?.kind === "awaiting_skills") {
        if (applied.queuedSkillSubmit !== null) {
          // A second `/skill` line reaching Enter before the FIRST deferred one has even been
          // sent -- refused with a notice, never silently replacing it, the identical stance
          // `submit_turn`'s own "a line is already queued" branch takes for its one slot.
          applied.chat.push({
            kind: "notice",
            text: "a skill invocation is already queued — wait for the in-flight request (one request at a time, v1)",
          });
          return [applied, []];
        }
        return [{ ...applied, queuedSkillSubmit: { name: event.name, arguments: event.arguments } }, []];
      }
      return sendSkillInvocation(applied, event.name, event.arguments);
    }

    // The trace pane's `Session log ⤓` button (observability.md §4.7, observability-plan.md Task
    // 5): starts the client-side export loop, `log/events` from `Seq(0)` on the ordinary slot --
    // refused (never queued) when it is busy, the same stance `fetch_turn_diff`/`compact`/
    // `open_skill_menu` above already take, since `log/events` is bucketed `SLOT_BOUND` too
    // (`runtime/methods.ts`), not `CONTROL` (no deadlock shape for a bypass to solve). A silent
    // no-op with no session yet: there is no log to export.
    case "dismiss_context":
      return [{ ...state, inspected: null }, []];
    case "inspect_request": {
      if (state.entry.kind !== "ready" || state.connection.type !== "connected" ||
          isOrdinarySlotBusy(state) || !state.trace.modelRequests().some((r) => r.seq === event.seq)) return [state, []];
      const session = state.entry.summary.id;
      const {seq} = event;
      return [{ ...state, inspected: {seq, view: null}, pendingIntent: {
        kind: "reading_context", session, seq, fromSeq: 0 as Seq, events: [],
      } }, requestEffects([{ method: "log/events", params: {
        session, from_seq: 0 as Seq, limit: Math.min(LOG_EXPORT_PAGE_SIZE, seq + 1), kinds: null,
      } }])];
    }
    case "export_session_log": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []];
      }
      if (isOrdinarySlotBusy(applied)) {
        state.chat.push({
          kind: "notice",
          text: "a request is already in flight — try again once it finishes (one request at a time, v1)",
        });
        return [applied, []];
      }
      const session = state.entry.summary.id;
      const effects = requestEffects([
        { method: "log/events", params: { session, from_seq: 0 as Seq, limit: LOG_EXPORT_PAGE_SIZE, kinds: null } },
      ]);
      return [
        {
          ...applied,
          pendingIntent: {
            kind: "awaiting_log_export",
            session,
            fromSeq: 0 as Seq,
            buffer: "",
            count: 0,
            page: 1,
            pageLimit: LOG_EXPORT_PAGE_SIZE,
          },
        },
        effects,
      ];
    }

    // The Settings sheet's "Web search" key row (docs/design/websearch.md): `websearch/key` on the
    // ordinary slot -- `status` when the sheet opens, `set`/`clear` from its two buttons -- refused
    // (never queued) when the slot is busy or the connection is down, the same stance
    // `compact`/`set_mode`/`open_skill_menu` above take, since `websearch/key` is bucketed
    // `SLOT_BOUND` too (`runtime/methods.ts`). Unlike them it needs no session and says nothing
    // in the transcript: its refusal and its failure are the sheet's own notice.
    case "websearch_key": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return sendWebSearchKey(applied, event.action);
    }

    // The Settings sheet's "MCP servers" group (the MCP-in-Settings spec, 2026-10-05): `mcp/servers`
    // on the ordinary slot -- `list` when the sheet opens, `save`/`remove` from the form and the
    // rows -- refused (never queued) when the slot is busy or the connection is down, the same
    // stance `websearch_key` just above takes, since `mcp/servers` is bucketed `SLOT_BOUND` too
    // (`runtime/methods.ts`). Like it, it needs no session and says nothing in the transcript: its
    // refusal and its failure are the sheet's own notice. The one deferral is a `list` behind the
    // key row's own request ({@link sendMcpServers}).
    case "mcp_servers": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return sendMcpServers(applied, event.action);
    }

    // The Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06):
    // `approval/remembered` on the ordinary slot -- `list` when the sheet opens, `remove` from a
    // row's confirmed Remove -- refused (never queued) when the slot is busy or the connection is
    // down, the same stance `mcp_servers` just above takes, since `approval/remembered` is bucketed
    // `SLOT_BOUND` too (`runtime/methods.ts`). Like it, it needs no session and says nothing in the
    // transcript: its refusal and its failure are the section's own notice. The one deferral is a
    // `list` behind the sheet's own earlier requests ({@link sendRememberedApprovals}).
    case "remembered_approvals": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return sendRememberedApprovals(applied, event.action);
    }

    // "Fork from here", "Fork session" and the rewind dialog's Rewind (the T1c brief, 2026-10-06):
    // `session/fork` on the ordinary slot, refused (never queued) when it is busy or there is no
    // connection, the same stance `compact`/`set_mode` take, since `session/fork` is bucketed
    // `SLOT_BOUND` too (`runtime/methods.ts`). All three of the wire's members are sent, `before_turn`
    // as `null` for a whole-conversation fork. The text of the message the fork is cut before is read
    // NOW, off the transcript on screen, because the new session's transcript will not hold it -- the
    // composer is seeded with it once the fork is on screen ({@link advanceFork}).
    case "fork_session": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []]; // no session yet -- there is nothing to fork.
      }
      const refusal = forkRefusal(applied);
      if (refusal !== null) {
        return failFork(applied, event.restore_files, refusal);
      }
      const draft =
        event.before_turn !== null && event.session === state.entry.summary.id ? humanTextOfTurn(state.chat.items(), event.before_turn) : null;
      return [
        {
          ...applied,
          pendingIntent: { kind: "awaiting_fork", source: event.session, restoring: event.restore_files, draft },
          // The previous attempt's failure is cleared the instant the next is sent, so a stale one is
          // never shown beside a request that is already answering it.
          forks: forksWithDialogError(applied.forks, null),
        },
        requestEffects([
          { method: "session/fork", params: { session: event.session, before_turn: event.before_turn, restore_files: event.restore_files } },
        ]),
      ];
    }

    // An Undo or Redo on a restore banner: `workspace/undoRestore` on the ordinary slot, with the pair
    // the banner's own restore carries. A pair no banner holds is dropped -- there is nothing on screen
    // to say the answer on. A refusal is the banner's sentence, not a transcript row.
    case "undo_restore": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      const memory = findRestore(state.forks, event.session, event.label);
      if (memory === undefined) {
        return [applied, []];
      }
      const refusal = forkRefusal(applied);
      if (refusal !== null) {
        return [{ ...applied, forks: forksWithRestoreError(applied.forks, memory.fork, refusal) }, []];
      }
      return [
        {
          ...applied,
          pendingIntent: { kind: "awaiting_undo_restore", fork: memory.fork },
          forks: forksWithRestoreError(applied.forks, memory.fork, null),
        },
        requestEffects([{ method: "workspace/undoRestore", params: { session: event.session, label: event.label } }]),
      ];
    }

    // "Rewind to here…": the dialog opens for one turn of the session on screen. Nothing is sent
    // until its Rewind button is pressed.
    case "open_rewind": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (state.entry.kind !== "ready") {
        return [applied, []];
      }
      return [{ ...applied, forks: { ...applied.forks, dialog: { session: state.entry.summary.id, turn: event.turn, error: null } } }, []];
    }

    // The dialog's Cancel: closed, unless its request is out ({@link AppEvent}'s own doc).
    case "close_rewind": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (forkRunning(applied) || applied.forks.dialog === null) {
        return [applied, []];
      }
      return [{ ...applied, forks: { ...applied.forks, dialog: null } }, []];
    }

    case "dismiss_restore": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      return [{ ...applied, forks: forksWithoutRestore(applied.forks, event.fork) }, []];
    }

    case "draft_seed_applied": {
      const applied = { ...state, appliedCount: state.appliedCount + 1 };
      if (applied.forks.draftSeed === null) {
        return [applied, []];
      }
      return [{ ...applied, forks: { ...applied.forks, draftSeed: null } }, []];
    }

    default:
      return assertNever(event);
  }
}

export type { ChatItem, EntryState, EntryNotice };
