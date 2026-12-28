// The chat projection (Task 11, spec §5.2-§5.4): the TypeScript port of
// `crates/tui/src/chat.rs`'s `ChatItem`, `ToolCardState`, `EchoState`, and `ChatLog`, member
// for member. Presentation state deterministically rebuildable from the event stream (spec
// §5.6): the log itself is never mutated here, and this module's own state (`ChatLog`) has
// exactly the three in-place mutations spec §5.3 names -- tool-card resolution, streaming-item
// growth/resolution, and local-echo reconciliation.
//
// Two deliberate divergences from `chat.rs`, both stated in spec §5.2: `ChatItem::Repairs`
// becomes one `notice` (the repair EVENTS themselves also arrive on the subscription and
// render through the ordinary projection below; rendering both would double them), and
// `ChatItem::Context`/`RawEvent` are Task 17 rows, not ported at all.
//
// Pure, no React, no IO (Global Constraint 14's `projection/` row) -- `ui/Transcript.tsx` is
// the one place a `ChatItem[]` becomes JSX.
import { setupLabel } from "./setup";
import { LiveChanges } from "./liveChanges";
import { processFailed, toolTiming, type ToolTiming } from "./toolExecution";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { CheckProcess } from "../wire/generated/CheckProcess";
import { assertNever } from "../wire/assertNever";
import { census } from "../wire/census";
import { JOURNAL_KINDS } from "../wire/generated/kinds";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { ChildOutcome } from "../wire/generated/ChildOutcome";
import type { CompactionStrategy } from "../wire/generated/CompactionStrategy";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { Event } from "../wire/generated/Event";
import type { FileChange } from "../wire/generated/FileChange";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookHandlerId } from "../wire/generated/HookHandlerId";
import type { HookOutcome } from "../wire/generated/HookOutcome";
import type { JournalEvent } from "../wire/generated/JournalEvent";
import type { McpStatus } from "../wire/generated/McpStatus";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { RpcError } from "../wire/generated/RpcError";
import type { Seq } from "../wire/generated/Seq";
import type { SessionId } from "../wire/generated/SessionId";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import type { StepId } from "../wire/generated/StepId";
import type { SurfaceEvent } from "../wire/generated/SurfaceEvent";
import type { SyntheticReason } from "../wire/generated/SyntheticReason";
import type { Timestamp } from "../wire/generated/Timestamp";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import type { ToolOutcome } from "../wire/generated/ToolOutcome";
import type { ToolResult } from "../wire/generated/ToolResult";
import type { TurnEndReason } from "../wire/generated/TurnEndReason";
import type { TurnId } from "../wire/generated/TurnId";
import type { UserOrigin } from "../wire/generated/UserOrigin";
import type { Verification } from "../wire/generated/Verification";
import type { VcsStatus } from "../wire/generated/VcsStatus";
import { recoveryWarning } from "./recovery";
import { cardSummary, isRecord, partialSearch, previewOf, splitOutput, textOf, type OutputRemainder } from "./tools";
import type { SanitizeFlags } from "./sanitize";

// ---------------------------------------------------------------------------------------
// ChatImage (chat.rs's `ChatImage`) -- mime + pixel dimensions, PLUS the hash (gui.md §8 item 7,
// batch G2): a Task 10/11 comment used to say the hash is dropped on purpose because "this
// client never calls `blob/get`" -- still true (Ruling B3a: reads go over the `GET /blob/{hash}`
// HTTP accelerator, `runtime/blobs.ts`, never the RPC method), but the accelerator needs the
// hash to know WHICH bytes to ask for, so it can no longer be dropped here. `runtime/reducer.ts`
// is what turns a `ChatImage` into an `<img>` (when `Capability::Blobs` is served) or leaves the
// inert placeholder (when it is not) -- this module stays presentation-free either way.
// ---------------------------------------------------------------------------------------

export interface ChatImage {
  readonly hash: BlobHash;
  readonly mime: string;
  readonly width: number;
  readonly height: number;
}

/** `Delta`/`ContentBlock`'s image extraction, in encounter order (`chat.rs`'s `images_of`).
 * Exported (batch G2): `runtime/reducer.ts`'s `stream_event` case walks the same blocks a second
 * time, independently of `ChatLog.pushEvent`'s own call below, to decide which hashes need a
 * `fetch_blob` effect -- see that module's own doc for why this is not a duplicated projection. */
export function imagesOf(blocks: readonly ContentBlock[]): ChatImage[] {
  const images: ChatImage[] = [];
  for (const block of blocks) {
    if (block.type === "image") {
      images.push({ hash: block.hash, mime: block.mime, width: block.width, height: block.height });
    }
  }
  return images;
}

/** Joined `ContentBlock::Thinking` text (`chat.rs`'s `thinking_of`). */
function thinkingOf(blocks: readonly ContentBlock[]): string {
  return blocks
    .filter((b): b is Extract<ContentBlock, { type: "thinking" }> => b.type === "thinking")
    .map((b) => b.text)
    .join(" ");
}

// ---------------------------------------------------------------------------------------
// ToolCardState / ToolCard (chat.rs:40-62)
// ---------------------------------------------------------------------------------------

export type ToolCardState =
  | { readonly kind: "running" }
  | { readonly kind: "ok"; readonly preview: readonly string[]; readonly partialSearch?: true }
  | { readonly kind: "failed"; readonly message: string }
  | { readonly kind: "skipped"; readonly reason: SyntheticReason; readonly message: string };

/** A child session's own status dot (subagents.md §10.1 item 2), as rendered on the `task` tool
 * card that spawned it: `"running"` from `ChildSpawned` until either `ChildDetached` or
 * `ChildSettled` arrives, then exactly `ChildOutcome`'s own three values -- "no in-flight
 * vocabulary beyond 'working'" (subagents.md §10.1 item 2's own wording, true again the instant
 * a child settles) plus TWO honest additions the wire itself does not carry as a status:
 * `"running"`, the state before anything has happened at all, and `"background"`
 * (concurrent-turns-plan.md Task 11, concurrent-turns.md §9.1 item 3), the state between
 * `ChildDetached` and `ChildSettled` -- a child that is still genuinely running, just no longer
 * one the parent's own turn is waiting on. */
export type ChildStatus = "running" | "background" | ChildOutcome;

/** The `task` tool card's child row (subagents.md §10.1 items 1-2): attached to the EXISTING
 * `ToolCard` by `ChildSpawned.call`, never a second `ChatItem` -- see `ToolCard.child`'s own doc.
 * `description` is `descriptionOf`'s own extraction of the `task` call's `description` argument
 * (subagents.md §7.2), stashed at dispatch time since `ChildSpawned` itself carries no
 * description on the wire; `session` is the child's own id, the join key a "watch" control
 * needs to switch the transcript to it (§10.1 item 3). */
export interface ChildInfo {
  readonly session: SessionId;
  readonly description: string;
  readonly status: ChildStatus;
}

export interface ToolCard {
  readonly call: ToolCallId;
  readonly step?: StepId;
  readonly slot?: number;
  readonly approval?: ApprovalDecision;
  readonly decidedElsewhere?: boolean;
  readonly name: string;
  readonly summary: string;
  readonly summaryFlags?: SanitizeFlags;
  readonly moreOutput?: OutputRemainder;
  readonly state: ToolCardState;
  /** 1-based ordinal among the tool calls dispatched within THIS card's turn, in dispatch
   * order -- resets to 1 at the first call declared by each new `TurnId` (the mockup's `01 —
   * BASH` eyebrow, `docs/design/ui-redesign-mockups/ClaudeDark.dc.html`). Assigned once, at
   * `AssistantMessage` projection time, from `surface.calls`' own declared (slot-sorted) order
   * -- the same order `ChatLog` already pushes the cards in, so this is a label on an ordering
   * the log already had, not a new one. */
  readonly index: number;
  /** Tool execution only. Approval is reported independently. */
  readonly durationMs: number | null;
  readonly waitingApproval?: boolean;
  readonly approvalMs?: number | null;
  readonly process?: CheckProcess | null;
  /** Derived only from an observed process exit, never command output. */
  readonly exitCode: number | null;
  /** `null` for every card except a `task` call that has seen its own `ChildSpawned` (subagents.md
   * §10.1 item 1) -- set once, by `applyJournal`'s `child_spawned` case, and updated in place
   * (never replaced) by `child_settled`. A card whose call is not `task` never acquires one:
   * nothing ever emits `ChildSpawned` naming a non-`task` call's id. */
  readonly child: ChildInfo | null;
  /** The per-card "ran unasked" tag (auto-mode-plan.md Task 9, auto-mode.md §8.6): `true` only
   * for a `name === "bash"` card whose own `tool_call_dispatched` fired while the mode IN FORCE
   * (the fold below, `pending: false` only -- GC 17, mode captured at turn start) was `auto`.
   * Set at `tool_call_dispatched` time -- the event this log already anchors `durationMs` to,
   * and the one `JournalEvent` this call's own dispatch is guaranteed to produce whether or not
   * it is later gated (`crates/core/src/step.rs`'s per-call flush runs BEFORE
   * `orchestrator::gate`, so `ToolCallDispatched` precedes any `ApprovalRequested` for the same
   * call, never the reverse) -- then corrected back to `false` if an `approval_requested` for
   * the SAME call id follows it, which only happens for a bash call the Auto sandbox could not
   * actually widen (spec's "exactly one widened cell," `auto_sandbox.is_enforced()` false).
   * Starts `false` at card creation, never `true` by default: a call this log has not yet seen
   * dispatched has not "run" at all, unasked or otherwise. */
  readonly ranUnaskedInAuto: boolean;
}

// ---------------------------------------------------------------------------------------
// EchoState (chat.rs:85-95) -- the local-echo lifecycle.
// ---------------------------------------------------------------------------------------

export type EchoState = "confirmed" | "pending" | "failed";

// ---------------------------------------------------------------------------------------
// ChatItem (chat.rs:100-178) -- eleven variants, member for member. `Repairs`/`Context`/
// `RawEvent` are the two named exclusions (see the module doc); `Error` exists for parity but
// `pushEvent` below never constructs one itself -- it is the app layer's (Task 13/14's own
// territory) for a failed ordinary request.
// ---------------------------------------------------------------------------------------

/** THE SEQ RAIL'S COORDINATE (docs/plans/ui-product-pass.md §Signature item 1, U3): every item
 * the transcript draws is a tick on a vertical spine, and `seq` is what the tick actually MEANS
 * -- the `Seq` of the journal event this item was projected from, the same log-wide sequence
 * number `EventLog::append` minted server-side. Not a display string and not an ordinal this
 * module invents: `ui/Transcript.tsx` renders it as `data-seq` and (on hover) as the tick's own
 * mono figure, and it is the one field that makes the rail an honest picture of the event log
 * rather than a decorative gutter.
 *
 * ABSENT (the property omitted, never a fabricated `0`) for the items this CLIENT authors, which
 * no journal event backs: a local echo before its confirming `UserMessage` lands
 * ({@link ChatLog.pushPendingEcho}), and every `notice`/`warning`/`error` `runtime/reducer.ts`
 * pushes for a request outcome. Absence -- rather than the `null` `durationMs`/`exitCode` use --
 * is deliberate here: those two are always-present fields of a card that exists either way,
 * whereas "this row is not in the log" is the same "absence, not a fourth enum member" shape
 * `runtime/diffs.ts` already established, and it is what lets `data-seq={item.seq}` simply not
 * emit the attribute (React drops an `undefined` prop) instead of printing a lie.
 *
 * WHICH event, when several touch one item: the one that PUT THE ITEM THERE -- the earliest
 * event that owns the row's position. A streamed assistant reply keeps the `seq` of the
 * `RequestStarted`/first delta that opened its streaming item, not the later `AssistantMessage`
 * that fills it in; a compaction pass's folded `compacted` row keeps its first foldable
 * `Shadow`'s. In-place resolution (a tool card flipping to `ok`, a child dot settling, an echo
 * failing) never moves an item, so it never restamps one either. That is what keeps the rail
 * MONOTONE top to bottom -- a rail whose numbers ran backwards against its own reading order
 * would be worse than no rail. The one exception is a local echo being confirmed
 * ({@link ChatLog.confirmOrPushUser}): the row stops being client-authored and becomes the
 * `UserMessage` itself, so it takes that event's coordinate rather than staying blank. */
type Stamped<T> = T extends unknown ? T & { readonly seq?: Seq | undefined } : never;

/** A `ChatItem` as a CALLER writes one -- the same fourteen variants, minus the `seq`
 * {@link ChatLog.push} stamps on it from whichever event is being projected. Distributive (the
 * `T extends unknown` in {@link Stamped} and here), so each variant keeps its own discriminated
 * shape rather than collapsing into one wide object; derived FROM `ChatItem`, so a fifteenth
 * variant is still a compile error at every construction site. This is what lets
 * `runtime/reducer.ts` keep writing `chat.push({ kind: "notice", text })` unchanged: an item this
 * client authors has no seq to supply, and `push` stamps `undefined` for it. */
export type UnstampedChatItem = ChatItem extends infer T ? (T extends ChatItem ? Omit<T, "seq"> : never) : never;

export type ChatItem = Stamped<
  /** A message the person typed. `turn` is the turn that message OPENED -- the `step.turn` of the
   * confirming `UserMessage` with `origin: "human"` -- and is how a row knows which turn "Fork from
   * here" and "Rewind to here" mean (`ui/rewindModel.ts`). ABSENT (never a guessed `0`) for every
   * row that opens no turn: a local echo not yet confirmed, a failed one, and a mid-turn steer,
   * which belongs to the turn already running and is not a place the conversation can be cut. */
  | {
      readonly kind: "user";
      readonly text: string;
      readonly echo: EchoState;
      readonly images: readonly ChatImage[];
      readonly turn?: TurnId | undefined;
    }
  | {
      readonly kind: "origin_note";
      readonly origin: UserOrigin;
      readonly text: string;
      readonly images: readonly ChatImage[];
    }
  | {
      readonly kind: "assistant";
      readonly answerTurn?: TurnId;
      /** Journal deltas kept for reading after Stop. No committed assistant message. */
      readonly partial?: true;
      readonly thinking: string;
      readonly text: string;
      readonly images: readonly ChatImage[];
    }
  | { readonly kind: "streaming"; readonly step: StepId; readonly thinking: string; readonly text: string }
  | { readonly kind: "tool"; readonly card: ToolCard }
  | { readonly kind: "session_start"; readonly tools: number }
  /** `Shadow`'s own projection (spec §5.4, compaction.md §9.1 item 4): `cause` is the shadow's
   * own `ShadowCause`, unchanged since before compaction had a production path -- `Summary`'s
   * `tokens_before`/`tokens_after` were already reachable off it. `strategy` is NEW
   * (compaction-plan.md Task 12): the pass's own `CompactionStrategy`, derived deterministically
   * from `cause` at projection time ({@link strategyOf}) rather than carried on the wire a second
   * time -- `null` for `ShadowCause::OversizedOutput`, since an eviction shadow is not a
   * compaction pass at all and has no strategy to report (honesty at field granularity: a
   * fabricated strategy for a cause that never ran one would be exactly the lie Global
   * Constraint 10 forbids). */
  | { readonly kind: "compacted"; readonly cause: ShadowCause; readonly strategy: CompactionStrategy | null }
  /** A `CompactionStarted` journal event with no matching `CompactionCompleted`/
   * `CompactionRejected` yet (compaction.md §9.1 item 3): an honest in-progress state, not a
   * lying spinner -- t3code's own ruling, copied for its own stated reason
   * (`message.status === "compacting"` reported as UI state `waiting`). Cleared by
   * `removeCompacting` the moment either terminator arrives; the underlying `Shadow`(s) a
   * successful pass appended already landed their own `compacted` items by then (compaction.md
   * §5.2's bracket order: `CompactionStarted` -> `Shadow`(s) -> `CompactionCompleted`), so this
   * item never lingers alongside the row(s) it was standing in for. */
  | { readonly kind: "compacting" }
  | { readonly kind: "turn_note"; readonly turn: TurnId; readonly reason: TurnEndReason }
  | { readonly kind: "notice"; readonly text: string }
  | { readonly kind: "warning"; readonly text: string }
  | { readonly kind: "error"; readonly error: RpcError }
  /** `JournalEvent::WorkspaceSnapshotted` (Task 11, diffs.md §4.2/§6.1 item 1): one item per
   * turn, projected at the turn's end with no request involved -- `status` alone distinguishes
   * all five `VcsStatus` variants (diffs.md §3.2), `files` is the manifest verbatim (a per-file
   * `Option<u32>`-shaped `added`/`removed`, never collapsed here), and `added`/`removed` are
   * this item's own aggregate, computed by {@link aggregateOf} -- `null` only when EVERY file's
   * own count is unknown (all binary), never a lied-about `0` (diffs.md §4.2's honesty-at-
   * field-granularity rule, restated at the aggregate). `turn/diff`'s own fetch STATE (whether
   * the text has been requested, is loading, or resolved) is deliberately NOT a field here --
   * it lives in `runtime/diffs.ts`'s own `(session, turn)`-keyed store instead, so a `no_snapshot`
   * reply can never clear or rewrite this manifest (Task 11's own "Tests first" item 4; this
   * module's own doc comment states the same separation from the other direction). */
  | {
      readonly kind: "workspace_snapshotted";
      /** Outputs only from a failed exact check in this snapshot. */
      readonly failures?: readonly string[];
      readonly verification?: Verification & {
        readonly end: TurnEndReason | null;
        readonly historical: boolean;
      };
      readonly turn: TurnId;
      readonly status: VcsStatus;
      readonly files: readonly FileChange[];
      readonly truncated: boolean;
      readonly omitted_files: number;
      readonly added: number | null;
      readonly removed: number | null;
    }
  /** `JournalEvent::McpServerObserved` (mcp-plan.md Task 15, mcp.md §5.3/§8.3): one row per
   * configured server per `mcp_search` call, honoring §5.3's "every configured server appears in
   * every footer, matched or not, healthy or not" -- the chat transcript gets the same honesty.
   * `status` is carried through verbatim (never collapsed into a pre-built string here -- Global
   * Constraint 14's `projection/` row bans presentation, so the `McpStatus` -> sentence mapping
   * is `ui/Transcript.tsx`'s `mcpStatusText`, exactly where `causeText`/`ShadowCause` already
   * live for the identical reason). `toolNames` is `tools`' names only, never the fingerprint or
   * the schema (`McpToolDigest`'s own doc: "a digest, never a schema") -- extracted here, at
   * projection time, so `ui/` never has to reach into a `McpToolDigest[]` itself to find a
   * string. `definitionChanged` is mcp.md §2.7's re-ask evidence, computed ONCE here rather than
   * re-derived at render time: `true` only when `pinned` is `Some` AND unequal to `observed` --
   * `pinned === null` (never approved, `NotApproved`'s own job to say) and `pinned === observed`
   * (approved and unchanged, honestly silent) both stay `false`. */
  | {
      readonly kind: "mcp_server_observed";
      readonly server: string;
      readonly status: McpStatus;
      readonly definitionChanged: boolean;
      readonly toolNames: readonly string[];
    }
  /** `JournalEvent::HookSettled` (hooks-plan.md Task 9, hooks.md §7.3): one row per settled
   * hook, form copied from `mcp_server_observed` immediately above -- `handler`/`outcome`/
   * `decision` are carried through verbatim (never collapsed into a pre-built string here --
   * Global Constraint 14's `projection/` row bans presentation, so the `HookOutcome`/
   * `HookDecision` -> sentence mapping is `ui/Transcript.tsx`'s job, exactly where
   * `mcpStatusText` already lives for the identical reason). `reason` is `HookSettled`'s own
   * `stderr_summary`, renamed at the projection boundary the same way this file already renames
   * other wire fields for its `ChatItem` shapes -- it is the ONLY textual explanation the wire
   * carries for why a hook's answer read `Deny` or `Ask` (hooks.md §6.3's honesty-states table:
   * a missing binary's summary names the path, a timeout's summary is empty, a `deny`'s summary
   * is the generated reason naming the handler id, a parse failure's summary names the parse
   * failure), so it is carried through unconditionally rather than only when `decision` warrants
   * it -- `ui/` is the layer that decides whether to render it (hooks.md §7.3's own "only when
   * decision is Deny or Ask" ruling is about the SECOND LINE, not about what this item carries). */
  | {
      readonly kind: "hook_settled";
      readonly handler: HookHandlerId;
      readonly outcome: HookOutcome;
      readonly decision: HookDecision;
      readonly reason: string;
    }
  /** `JournalEvent::PermissionModeChanged` (permission-modes-plan.md Task 5/8, review 1's ruling
   * "event shown in the web transcript" -- permission-modes.md §5.3/§5.4): one row per completed
   * mode change. `from`/`to` are carried through verbatim (Global Constraint 14's `projection/`
   * row bans presentation, so the `PermissionMode` -> label mapping is `ui/Transcript.tsx`'s job,
   * exactly where `mcpStatusText`/`hookOutcomeText` already live for the identical reason).
   * `pending` starts `true` when a turn was open at the moment the mode was set (so `to` is not
   * in force yet) and flips to `false` IN PLACE, on the same row, once the turn-start capture's
   * matching `pending: false` twin arrives (`pushEvent`'s own case, `findPendingModeChange`) --
   * one row, never two, for a change a person made once (spec §5.3's "collapses to one row").
   * `pending` stays `false` from the start for an ordinary between-turns change, which never has
   * a twin to wait for. */
  | {
      readonly kind: "permission_mode_changed";
      readonly from: PermissionMode;
      readonly to: PermissionMode;
      readonly pending: boolean;
    }
>;

/** `WorkspaceSnapshotted.files` -> one `+A -R` pair (diffs.md §6.1 item 1's "N files changed,
 * +A -R" row). A binary file's `added`/`removed` is `None` on the wire (`FileChange`'s own doc:
 * "reporting `0` would be a lie") and contributes NOTHING to the running sum -- it neither adds
 * a line count nor forces the total to `0`. The total itself is `null` only when NO file in a
 * non-empty manifest has a known count (every file is binary): an honest "unknown," never a lie
 * that nothing changed. An EMPTY manifest is the one case a `0` is the truth rather than a lie
 * (literally zero files changed), so it is returned directly rather than falling through the
 * loop below to the same answer by coincidence. */
function aggregateOf(files: readonly FileChange[]): { added: number | null; removed: number | null } {
  if (files.length === 0) {
    return { added: 0, removed: 0 };
  }
  let added: number | null = null;
  let removed: number | null = null;
  for (const file of files) {
    if (file.added !== null) {
      added = (added ?? 0) + file.added;
    }
    if (file.removed !== null) {
      removed = (removed ?? 0) + file.removed;
    }
  }
  return { added, removed };
}

function stepEq(a: StepId, b: StepId): boolean {
  return a.turn === b.turn && a.step === b.step;
}

function isUser(item: ChatItem): item is Extract<ChatItem, { kind: "user" }> {
  return item.kind === "user";
}

/** Keep previews and omitted lines separate from command status. A process
 * failure still has normal output, and timeouts can have partial output. */
function toolCardResult(name: string, outcome: ToolOutcome, process: CheckProcess | null): Pick<ToolCard, "state" | "moreOutput"> {
  switch (outcome.status) {
    case "ok": {
      if (name === "read") return { state: { kind: "ok", preview: previewOf(name, outcome.content) } };
      const text = textOf(outcome.content);
      const { preview, ...rest } = splitOutput(text);
      if (partialSearch(name, text)) {
        return { ...rest, state: { kind: "ok", preview, partialSearch: true } };
      }
      return processFailed(process)
        ? { ...rest, state: { kind: "failed", message: preview.join("\n") } }
        : { ...rest, state: { kind: "ok", preview } };
    }
    case "failed": {
      if (name !== "bash") return { state: { kind: "failed", message: outcome.message } };
      const { preview, ...rest } = splitOutput(outcome.message);
      return { ...rest, state: { kind: "failed", message: preview.join("\n") } };
    }
    case "synthetic":
      return { state: { kind: "skipped", reason: outcome.reason, message: outcome.message } };
  }
  return assertNever(outcome);
}

/** `ShadowCause` -> `CompactionStrategy | null` (compaction-plan.md Task 12): the `compacted`
 * item's `strategy` field is derived here, off the cause the `Shadow` surface event already
 * carries, rather than added as a second wire fact -- `"pruning"` is tier 1's own cause
 * (compaction.md §4.2's corrected doc comment: old TOOL OUTPUTS pruned, not steps), `"summary"`
 * is tier 2's, and `"oversized_output"` is the pre-existing, unrelated mid-turn eviction cause
 * (`eviction.rs`) that predates compaction and has no `CompactionStrategy` counterpart at all --
 * `null`, honestly, rather than a strategy this shadow never ran. */
function strategyOf(cause: ShadowCause): CompactionStrategy | null {
  switch (cause.cause) {
    case "pruning":
      return "prune";
    case "summary":
      return "summarize";
    case "oversized_output":
      return null;
  }
  return assertNever(cause);
}

/** Preserve the original description for strict validation before the card
 * adds a truncation marker. */
function descriptionOf(args: unknown): string {
  return isRecord(args) && typeof args.description === "string" ? args.description : "";
}

// ---------------------------------------------------------------------------------------
// The total record over JournalEvent (Global Constraint 16(a); spec §5.4): thirty keys (diffs-
// plan.md Task 11's `WorkspaceSnapshotted` is the 30th, `JournalEvent::VARIANTS` 29 -> 30,
// diffs.md §4.2), twenty of them explicitly `"hidden"` (was twenty-two -- see the compaction
// paragraph below). Every value is written deliberately -- adding a thirty-first `JournalEvent`
// variant without extending this object is a TYPE ERROR (the mapped type below has no room for a
// missing key), and `census` below re-checks the same claim at RUNTIME against the generated
// `JOURNAL_KINDS` array (belt-and-braces, per Constraint 16(d)).
//
// Coordinator-addendum correction: the packet's own "23 hidden" count (derived from the
// task text's stale six-exception list, itself inherited from the plan's pre-`RecoveryApplied`
// wording) undercounts by one. The REAL `crates/tui/src/chat.rs` source (verified against this
// batch's own packet, and re-derived here independently by reading every non-`_` arm of
// `ChatLog::push_event`'s journal match) shows SEVEN explicit non-hidden arms, not six:
// `TurnEnded` (conditionally), `ErrorOccurred`, `RetryScheduled`, `RecoveryApplied`,
// `StreamDelta`, `RequestStarted`, `RequestFailed`. 29 - 7 = 22 hidden, not 23. This table, and
// `pushEvent`'s switch below, are ported from the ACTUAL seven-arm source, not the packet
// prose's six-arm summary -- see this task's completion report for the full accounting.
// `WorkspaceSnapshotted` (Task 11) is an EIGHTH non-hidden arm with no `chat.rs` precedent at
// all -- it does not exist on the Rust TUI side (diffs.md §7's own asymmetry: "no TUI diff
// view", zero lines changed under `crates/tui/`) -- so 30 - 8 = 22 hidden stayed the same count,
// by coincidence of one addition to each side of the table.
//
// compaction-plan.md Task 12 (compaction.md §9.1 item 3) moves the count again, and this time
// NOT by coincidence: `compaction_started` and `compaction_rejected` each go from `"hidden"` to
// `"shown"` -- the former now pushes the `"compacting"` item, the latter now pushes a warning
// naming the rejection reason (this table's own inline comment on both, just below). That is a
// NINTH and TENTH non-hidden arm; `compaction_completed` stays hidden (it only removes the
// `"compacting"` placeholder, never pushes a new item -- the same "mutates but never pushes"
// shape `tool_call_dispatched` already has). 30 - 10 = 20 hidden, 10 shown -- both counts change
// this time, unlike `WorkspaceSnapshotted`'s coincidental wash.
//
// todo-plan.md Task 1 (docs/design/todo.md §6.2, §7): `todo_updated` is an ELEVENTH hidden
// entry (`JournalEvent::VARIANTS` 30 -> 31) -- the transcript already shows the tool card for
// the `todo` call, so a second item would render the list twice. 31 - 10 = 21 hidden, 10 shown.
//
// skills-plan.md Task 7 (docs/design/skills.md §8.2, §9): `skill_indexed` and `skill_expanded`
// are a TWELFTH and THIRTEENTH hidden entry (`JournalEvent::VARIANTS` 31 -> 33) -- neither is
// model-visible (§9's hard-constraint check) and neither has a chat-transcript role yet: the
// catalog and any expanded body already render as their own `UserMessage`/`origin_note` items,
// so a journal-event row here would duplicate what the surface already shows. 33 - 10 = 23
// hidden, 10 shown.
//
// subagents-plan.md Task 10 (subagents.md §10.1): `JournalEvent::VARIANTS` stays 33 -- both
// variants already existed, reserved as `"hidden"` placeholders "written when the variants were
// reserved and nothing produced them" (§10.1's own wording), and now both flip to `"shown"`.
// Neither pushes a new `ChatItem` -- `child_spawned` attaches to the EXISTING `task` tool card by
// its `call` id and `child_settled` updates that same card's dot in place (`ToolCard.child`'s own
// doc) -- but the table's "shown" column is "this JournalEvent causes a visible change," not
// "this JournalEvent pushes a new item": `compaction_completed`/`tool_call_dispatched` mutate an
// existing item too and stay hidden because their own mutation is invisible (clearing a
// placeholder, recording a timestamp nothing renders yet); `child_spawned`/`child_settled` mutate
// an existing item AND that mutation is exactly what makes the child row appear/change on
// screen, which is the same "shown" test `compaction_started`'s move to "shown" already applied
// (it also only ever mutates/pushes in service of one visible row). 23 - 2 = 21 hidden,
// 10 + 2 = 12 shown.
//
// mcp-plan.md Task 15 (mcp.md §5.3, §8.3): `JournalEvent::VARIANTS` 33 -> 34 --
// `mcp_server_observed` is a FOURTEENTH non-hidden arm, and the one mcp.md §8.3 itself predicted
// would cost `crates/tui/` zero lines despite being "shown" here: it has no `chat.rs` precedent
// at all (the TUI never gained an MCP status view), the same asymmetry `WorkspaceSnapshotted`
// had before it. It pushes exactly one row per event: the configured server's name plus its
// `McpStatus` as one sentence (mirrored off §5.3's own table, `ui/Transcript.tsx`'s
// `mcpStatusText`), and one further line when `pinned` is `Some` and differs from `observed`
// (§2.7's re-ask evidence). 21 hidden (unchanged), 12 + 1 = 13 shown.
//
// hooks-plan.md Task 9 (hooks.md §7.3) adds `hook_invoked` as a TWENTY-SECOND hidden entry and
// `hook_settled` as a FOURTEENTH non-hidden arm (`JournalEvent::VARIANTS` 34 -> 36) -- 22 hidden,
// 14 shown.
//
// permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4, review 1's ruling "event
// shown in the web transcript"): `permission_mode_changed` is a FIFTEENTH non-hidden arm
// (`JournalEvent::VARIANTS` 36 -> 37) -- 22 hidden (unchanged), 15 shown.
//
// concurrent-turns-plan.md Task 7 (concurrent-turns.md §8.2, §9.1 item 3): `child_detached` is a
// SIXTEENTH non-hidden arm (`JournalEvent::VARIANTS` 37 -> 38) -- 22 hidden (unchanged),
// 16 shown. Task 7's own scope was the census and one row only ("child <id> detached", the same
// standalone-`notice` shape `child_spawned`'s degraded/unrecorded-call path already renders
// below), landed as an explicit STAND-IN: the `task` tool card's own background state ("working"
// -> "running in background -- watch") was named there as Task 11's, not landed with it.
//
// concurrent-turns-plan.md Task 11 lands that background state: `child_detached` REPLACES its
// stand-in with the same mutate-in-place join `child_spawned`/`child_settled` already use
// (`findChildCard`, by the child's own `SessionId`), moving `ToolCard.child.status` from
// `"running"` to the new `"background"` value (`ChildStatus`'s own doc) instead of pushing a
// second, competing notice row. `JournalEvent::VARIANTS` is unchanged by this task (still 38, a
// web-only rendering change) and `child_detached` stays "shown" for the identical reason
// `child_spawned`/`child_settled` already are -- the mutation IS the visible change -- so the
// bucket, the count, and the census all stay exactly as Task 7 left them; only the MECHANISM
// changes, from a standalone notice to a card-row mutation.
// ---------------------------------------------------------------------------------------

const JOURNAL_TABLE: { readonly [K in JournalEvent["type"]]: "hidden" | "shown" } = {
  session_started: "hidden",
  session_ended: "hidden",
  session_hidden: "hidden",
  turn_started: "hidden",
  turn_ended: "shown",
  step_started: "hidden",
  step_ended: "hidden",
  request_started: "shown",
  request_finished: "hidden",
  request_failed: "shown",
  stream_delta: "shown",
  tool_call_dispatched: "hidden",
  tool_call_skipped: "hidden",
  tool_progress: "hidden",
  tool_call_finished: "hidden",
  approval_requested: "hidden",
  approval_decided: "hidden",
  steering_enqueued: "hidden",
  steering_drained: "hidden",
  steering_dropped: "hidden",
  error_occurred: "shown",
  retry_scheduled: "hidden", // transient status in the transcript, permanent details in Trace
  recovery_applied: "shown",
  // compaction-plan.md Task 12 (compaction.md §9.1 item 3): `compaction_started` now pushes the
  // "compacting" item, so it moves "hidden" -> "shown"; `compaction_rejected` now pushes a
  // warning naming the reason, so it moves "hidden" -> "shown" too. `compaction_completed` stays
  // "hidden" -- it never pushes a NEW item itself, only removes the "compacting" placeholder
  // (`removeCompacting`'s own doc), the same "mutates but never pushes" shape
  // `tool_call_dispatched` already has below.
  compaction_started: "shown",
  compaction_completed: "hidden",
  compaction_rejected: "shown",
  metric: "hidden",
  // subagents-plan.md Task 10 (subagents.md §10.1): both flip "hidden" -> "shown" -- see this
  // table's own header comment (the paragraph starting "subagents-plan.md Task 10") for why a
  // mutate-in-place event counts as "shown" here.
  child_spawned: "shown",
  child_settled: "shown",
  workspace_snapshotted: "shown",
  // todo-plan.md Task 1 (docs/design/todo.md §6.2): the transcript already shows the tool
  // card for the `todo` call itself, so a second item here would render the list twice.
  // Hidden, the same "mutates but never pushes" shape `tool_call_dispatched` has -- it gets
  // its own `case` below (not the shared fallthrough) purely to carry that comment beside the
  // Rust side's identical reasoning, not because it pushes anything.
  todo_updated: "hidden",
  // skills-plan.md Task 7 (docs/design/skills.md §9): never model-visible, and never a chat
  // row either -- the catalog scan and the per-invocation expansion both already have a surface
  // representation (the catalog/expanded-body `UserMessage`s themselves), so this is
  // provenance-only, the same "logged but not re-rendered" shape `todo_updated` has above.
  skill_indexed: "hidden",
  skill_expanded: "hidden",
  // mcp-plan.md Task 15 (mcp.md §5.3, §8.3): pushes one row per event -- see this table's own
  // header comment (the paragraph starting "mcp-plan.md Task 15") for the accounting.
  mcp_server_observed: "shown",
  // hooks-plan.md Task 9 (hooks.md §7.3): the same "logged but not re-rendered" bucket
  // `tool_call_dispatched`, `todo_updated`, `skill_indexed` and `skill_expanded` are in above --
  // everything `hook_invoked` says is said again by its paired `hook_settled` once the handler
  // answers, so a row here would duplicate that row.
  hook_invoked: "hidden",
  // hooks-plan.md Task 9 (hooks.md §7.3): one row per settled hook -- see this table's own
  // header comment (the paragraph starting "hooks-plan.md Task 9") for the accounting.
  hook_settled: "shown",
  // permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4): review 1's own ruling,
  // "event shown in the web transcript" -- one row per completed mode change, collapsing a
  // pending pair into one (see this table's own header comment, the paragraph starting
  // "permission-modes-plan.md Task 5/8", for the accounting).
  permission_mode_changed: "shown",
  // concurrent-turns-plan.md Task 7 landed this "shown" (a standalone `notice` row, a stand-in);
  // Task 11 replaces the mechanism with a `task` card mutation -- see this table's own header
  // comment (the paragraphs starting "concurrent-turns-plan.md Task 7"/"Task 11") for the
  // accounting and the scope line. Bucket and count both unchanged by Task 11.
  child_detached: "shown",
};
census(JOURNAL_TABLE, JOURNAL_KINDS, "chat.ts JOURNAL_TABLE");

/** The count `JOURNAL_TABLE` actually carries -- exported so a test can assert `23` without
 * re-deriving it by hand (mirroring how the Rust side derives its own count from
 * `JournalEvent::VARIANTS`/`NAMES` rather than a hand-typed literal).
 *
 * PROVENANCE: NONE -- a DERIVED count (`Object.values(JOURNAL_TABLE).filter(...).length`), not
 * a hand-chosen threshold; it moves automatically with `JOURNAL_TABLE` itself, so there is
 * nothing here to measure or tune independently. */
export const HIDDEN_JOURNAL_COUNT = Object.values(JOURNAL_TABLE).filter((v) => v === "hidden").length;
/** PROVENANCE: NONE -- see {@link HIDDEN_JOURNAL_COUNT}'s own doc; the same derived-count
 * reasoning applies here, for the complementary "shown" partition. */
export const SHOWN_JOURNAL_COUNT = Object.values(JOURNAL_TABLE).filter((v) => v === "shown").length;

// ---------------------------------------------------------------------------------------
// ChatLog (chat.rs:194-1225)
// ---------------------------------------------------------------------------------------

export class ChatLog {
  readonly liveChanges = new LiveChanges();
  private itemsArr: ChatItem[] = [];
  private pendingSnapshot: TurnId | null = null;

  /** TurnEnded can precede the workspace capture. Never reuse the previous
   * manifest during that gap. */
  awaitingSnapshot(): boolean {
    return this.pendingSnapshot !== null;
  }

  private lastEnd: { turn: TurnId; reason: TurnEndReason } | null = null;
  /** Positions into `itemsArr` of `User` items still `pending`, oldest first (chat.rs:194's
   * `Vec<usize>`, ported as an index array on purpose -- not the "porting hazard" the packet
   * names (see `removeStreaming` below), which is specifically about `remove_streaming` having
   * to fix up these indices, not about the choice of index-vs-identity itself). */
  private pendingEchoes: number[] = [];
  /** Task 16's own watermark (spec §4.6): the highest `Seq` this log has ever applied, `null`
   * before the first event. `pushEvent` below drops any event whose `seq` is not GREATER than
   * this -- belt-and-braces against a duplicate reaching the view even if a future server ever
   * emits one, and what makes this class idempotent under replay (applying a whole log twice
   * yields one transcript, item for item -- this task's headline assertion). Kept as the log's
   * OWN state, not threaded through from `runtime/reducer.ts`'s `seqHigh` field, so `ChatLog` is
   * correct in isolation: a `chat.test.ts` case never has to construct a reducer `AppState` just
   * to prove the dedup, mirroring t3code's own one-comparison-per-event scheme
   * (`../t3code/packages/client-runtime/src/state/threads.ts:342`). */
  private highWaterSeq: Seq | null = null;

  /** The permission mode currently IN FORCE, for the per-card "ran unasked" tag alone
   * (auto-mode-plan.md Task 9) -- a SEPARATE fold from `AppState.mode`
   * (`runtime/reducer.ts`), which exists for the chip, not for this. Folded from
   * `permission_mode_changed` rows with `pending === false` only, in stream order (GC 17: a
   * `pending: true` change is not in force yet, so it must not tag a card dispatched before the
   * matching turn boundary confirms it) -- see the `permission_mode_changed` case below.
   * Seeded at construction from the session's own mode ({@link ChatLog.constructor}) rather than
   * left to default `"ask"` and silently corrected by the first fold: a session resumed already
   * in `auto`, with no `PermissionModeChanged` in its replay window, must still tag its bash
   * cards correctly from the very first one. */
  private currentMode: PermissionMode;

  /** The `Seq` of the event {@link ChatLog.pushEvent} is CURRENTLY projecting, `undefined` at
   * every other moment -- so a `push` from a projection arm is stamped with that event's own
   * coordinate (the seq rail's tick, see `ChatItem`'s own `seq` doc) and a `push` from
   * `runtime/reducer.ts`, which happens outside any `pushEvent` call, is honestly stamped with
   * nothing. Held as a field rather than threaded through `applySurface`/`applyJournal` and
   * every `push` call site: the alternative is an extra argument on roughly forty construction
   * sites for a fact that is constant for the whole duration of one event's projection, and
   * `pushEvent`'s own `finally` below is what guarantees it cannot leak past that duration. */
  private currentSeq: Seq | undefined = undefined;

  /** The turn this card's index counter is currently scoped to, `null` before any tool call has
   * ever been dispatched -- part of the per-turn index (stat-line eyebrow): `nextToolIndex`
   * resets to 1 the moment a call is declared for a DIFFERENT turn than the last one that had
   * calls (see `applySurface`'s `assistant_message` case). */
  private toolTurn: TurnId | null = null;
  /** The next 1-based index `assistant_message` will hand out within `toolTurn`. */
  private nextToolIndex = 1;

  /** `call` -> the envelope `at` its own `ToolCallDispatched` journal entry carried, held only
   * until the matching `ToolResult` consumes it (`resolveTool`) -- or forever, for a call
   * whose result never arrives, bounded by the session's total call count, never growing inside
   * one open call. A plain array, not a `Map` (Global Constraint 9's array-based convention
   * through this whole file, e.g. `findStreaming`'s own comment) -- linear scan is fine at the
   * scale of concurrently open tool calls. */
  private failedCommands = new Map<string, string>();
  private dispatchedAt: Array<ToolTiming & { readonly call: ToolCallId; readonly step: StepId; readonly slot: number }> = [];

  /** `call` -> that `task` call's own `args`, held only until its `ChildSpawned` consumes it
   * (`consumeTaskDescription`, subagents.md §10.1 item 1) -- the same "consume, don't merely
   * read" shape `dispatchedAt` above uses, for the identical reason: `ChildSpawned` carries no
   * `description` on the wire (`JournalEvent`'s own shape, `child: SessionId, call: ToolCallId`
   * only), so the args have to be stashed off the ONE event that does carry them
   * (`AssistantMessage.calls`) until the join arrives. Stashed for `task` calls only -- nothing
   * else ever spawns a child, so stashing every call's args here would grow this array for no
   * reader (mirrors `dispatchedAt`'s own "bounded by the session's total call count" comment,
   * just narrowed to the one tool name that can ever be consumed). */
  private pendingTaskArgs: Array<{ readonly call: ToolCallId; readonly args: unknown }> = [];

  /** Whether a `CompactionStarted` ... `CompactionCompleted`/`CompactionRejected` bracket is
   * currently open (defect fix, 2026-09-02, compaction.md §5.2's bracket invariant carried into
   * the projection). While `true`, every `Shadow` whose cause is `Pruning` or `Summary` folds
   * into the ONE `compacted` item this pass is building (`openCompactedIndex`) instead of
   * pushing a new item per shadow -- a prune pass that supersedes nine tool outputs must render
   * ONE row, not nine identical ones, since every `Shadow` in the batch carries the SAME batch
   * total (`ShadowCause.Pruning`'s own doc). Set `true` by `compaction_started`, `false` by
   * `compaction_completed`/`compaction_rejected` -- mirrors `crates/tui/src/chat.rs`'s
   * `compaction_pass_open`. */
  private compactionPassOpen = false;

  /** Index into `itemsArr` of the currently-forming `compacted` item for the open pass, or
   * `null` before the pass's first foldable `Shadow` (or when no pass is open). Reset to `null`
   * on every bracket open/close so a stale index is never read across passes -- mirrors
   * `crates/tui/src/chat.rs`'s `open_compacted_index`. */
  private openCompactedIndex: number | null = null;

  /** `initialMode` seeds {@link ChatLog.currentMode} -- the session's own `mode` at the moment
   * this log is constructed (`runtime/reducer.ts`'s `installSessionForSwitch` passes
   * `summary.mode`, which `Response::SessionCreated`/`SessionResumed` always carry `Some` for --
   * `SessionSummary.mode`'s own doc -- though the wire type stays `PermissionMode | null` to
   * cover the `Response::Sessions` row shape that same field also serves, hence the `| null`
   * accepted here rather than threaded further). Defaults to `"ask"` both for `null` and for the
   * ONE call site with no session yet at all (`initialState`'s own empty `ChatLog`, before any
   * `tool_call_dispatched` could possibly reach it) -- never a claim about what a real session's
   * mode actually is, just a value nothing observes before the real one is known. */
  constructor(initialMode: PermissionMode | null = "ask") {
    this.currentMode = initialMode ?? "ask";
  }

  items(): readonly ChatItem[] {
    return this.itemsArr;
  }

  last(): ChatItem | undefined {
    return this.itemsArr[this.itemsArr.length - 1];
  }

  length(): number {
    return this.itemsArr.length;
  }

  isEmpty(): boolean {
    return this.itemsArr.length === 0;
  }

  /** Append one local item at the tail -- EXCEPT a `notice` whose text is identical to the
   * CURRENT last item's, which does nothing (Fix 2a, the live no-provider-daemon report: a
   * client re-sending the same request against a still-provider-less daemon was stacking one
   * identical notice line per send, forever, with nothing to collapse them). Scoped to
   * `notice` only: `warning` carries per-event detail callers rely on seeing every occurrence
   * of (spec §5.4), and every other kind already has its own in-place resolution mechanism
   * (tool-card resolution, streaming growth, echo reconciliation) that a blanket tail-dedup
   * would only get in the way of. A DIFFERENT text always appends normally, even at the tail
   * -- this is exact-text dedup, never kind-based throttling.
   *
   * Stamps the seq rail's coordinate (U3): whatever event is being projected right now
   * ({@link ChatLog.currentSeq}), or nothing at all for an item this client authored. Callers
   * pass an {@link UnstampedChatItem} and never supply a seq themselves -- there is exactly one
   * place in this class that decides what an item's coordinate is, and this is it. */
  push(item: UnstampedChatItem): void {
    const last = this.itemsArr[this.itemsArr.length - 1];
    if (item.kind === "notice" && last?.kind === "notice" && last.text === item.text) {
      return;
    }
    // The assertion is the seam between `UnstampedChatItem` and `ChatItem`: TypeScript cannot
    // see that `Omit<T, "seq"> & { seq }` is `T` again for a UNION `T` (it widens the spread of
    // a union to the union of its properties), so the reconstruction is asserted rather than
    // inferred. Nothing is loosened by it -- `UnstampedChatItem` is derived from `ChatItem`, so
    // a wrong `kind` or a missing field still fails at the call site, one line up.
    this.itemsArr.push({ ...item, seq: this.currentSeq } as ChatItem);
  }

  /** INSTANT LOCAL ECHO (spec §5.3c): append `text` as a pending user item, shown immediately
   * on submit -- before any frame leaves -- and reconciled in place when its confirming
   * `UserMessage` event arrives ({@link ChatLog.pushEvent}). `images` (gui.md §8 item 7, batch
   * G2; widened to N images by the 2026-09-19 multi-image batch) defaults to none -- every
   * pre-existing call site (a plain text submit, a mid-turn steer, a queued line) still passes
   * one argument; only `runtime/reducer.ts`'s `submit_turn` branch 4 passes every STAGED entry of
   * `pendingAttachments`, each already fully resolved (hash included) by the time a submit can
   * consume it, so this is an ATTACHMENT MARKER, not a guess pending confirmation. */
  pushPendingEcho(text: string, images: readonly ChatImage[] = []): void {
    this.pendingEchoes.push(this.itemsArr.length);
    // No `seq`: nothing has been appended to the log yet -- the whole point of an instant local
    // echo is that it is on screen BEFORE the frame that will produce its `UserMessage` leaves
    // (`ChatItem`'s own `seq` doc). Its tick is drawn hollow until the confirmation arrives.
    this.itemsArr.push({ kind: "user", text, echo: "pending", images });
  }

  hasPendingEchoes(): boolean {
    return this.pendingEchoes.length > 0;
  }

  /** Whether the TAIL item (not a reverse scan past intervening items, unlike
   * {@link mostRecentEchoState}) is a pending echo of exactly `text` -- the composer's own
   * signal for "did this submission actually go somewhere" (web-client-plan.md coordinator
   * addendum item 11, batch W8): an ordinary submit, a mid-turn steer, and the FIRST queued
   * line each push one of these as their very next action; a refusal (not connected, no
   * session yet, or a SECOND queued line) pushes a `notice` instead, or nothing at all, so the
   * tail is never a matching pending echo in those cases. Checking the tail specifically --
   * not `mostRecentEchoState()`, which scans backward PAST a refusal's own notice straight to
   * an OLDER still-pending echo (the first queued line) and would misreport a refused second
   * queue attempt as accepted -- is what makes this test correctly. */
  tailIsPendingEcho(text: string): boolean {
    const tail = this.last();
    return tail !== undefined && isUser(tail) && tail.echo === "pending" && tail.text === text;
  }

  /** The most recently sent human message's echo state, or `null` when none has been sent yet
   * -- the `data-echo` attribute's source of truth (spec §10.3 mechanism 3). A reverse scan,
   * matching this class's other lookups (no `Map`, Global Constraint 9). */
  mostRecentEchoState(): EchoState | null {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && isUser(item)) {
        return item.echo;
      }
    }
    return null;
  }

  private setEcho(index: number, echo: EchoState): void {
    const item = this.itemsArr[index];
    if (item !== undefined && isUser(item)) {
      this.itemsArr[index] = { ...item, echo };
    }
  }

  /** Mark the OLDEST pending echo `failed` -- the in-flight submit's reply was an error.
   * Oldest is correct because echoes confirm oldest-first (chat.rs's
   * `fail_oldest_pending_echo`). */
  failOldestPendingEcho(): void {
    const index = this.pendingEchoes.shift();
    if (index !== undefined) {
      this.setEcho(index, "failed");
    }
  }

  /** Mark the oldest pending echo whose text is exactly `text` `failed`, returning whether one
   * was found. Matched BY TEXT (chat.rs's `fail_pending_echo_matching`) because a refused
   * `turn/steer`'s echo is never the oldest pending one -- the running turn's own submit is
   * older. */
  failPendingEchoMatching(text: string): boolean {
    const position = this.pendingEchoes.findIndex((index) => {
      const item = this.itemsArr[index];
      return item !== undefined && isUser(item) && item.text === text;
    });
    if (position === -1) {
      return false;
    }
    const [index] = this.pendingEchoes.splice(position, 1);
    if (index !== undefined) {
      this.setEcho(index, "failed");
    }
    return true;
  }

  /** Mark EVERY pending echo `failed` -- the transport died, so neither the in-flight submit
   * nor a queued line can ever confirm (chat.rs's `fail_all_pending_echoes`). */
  failAllPendingEchoes(): void {
    const indices = this.pendingEchoes;
    this.pendingEchoes = [];
    for (const index of indices) {
      this.setEcho(index, "failed");
    }
  }

  /** RECONCILE one arriving `UserMessage(origin Human | Steer)` against the pending echoes:
   * consume the OLDEST pending echo whose text matches -- replaced in place -- instead of
   * pushing a duplicate. No match (a resume replay, another client's message) appends normally
   * (chat.rs's `confirm_or_push_user`). */
  private confirmOrPushUser(text: string, images: readonly ChatImage[], turn: TurnId | undefined): void {
    const position = this.pendingEchoes.findIndex((index) => {
      const item = this.itemsArr[index];
      return item !== undefined && isUser(item) && item.echo === "pending" && item.text === text;
    });
    if (position === -1) {
      this.push({ kind: "user", text, echo: "confirmed", images, turn });
      return;
    }
    const [index] = this.pendingEchoes.splice(position, 1);
    if (index !== undefined) {
      // THE ONE RESTAMP (`ChatItem`'s own `seq` doc): every other in-place update keeps the
      // coordinate the row already had, but this row stops being client-authored at this exact
      // moment -- it becomes the `UserMessage` now confirming it -- so it takes that event's
      // seq rather than staying blank on the rail, and the turn that message opened.
      this.itemsArr[index] = { kind: "user", text, echo: "confirmed", images, turn, seq: this.currentSeq };
    }
  }

  /** The index of `step`'s streaming item, if one exists -- a reverse scan (no `Map`, Global
   * Constraint 9), because the live step's item is always nearest the tail. */
  private findStreaming(step: StepId): number | undefined {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "streaming" && stepEq(item.step, step)) {
        return i;
      }
    }
    return undefined;
  }

  /** Append one delta's fragments to `step`'s streaming item, creating it at the tail on the
   * step's first delta (chat.rs's `append_delta`). */
  private appendDelta(step: StepId, thinkingFragment: string, textFragment: string): void {
    let index = this.findStreaming(step);
    if (index === undefined) {
      this.push({ kind: "streaming", step, thinking: "", text: "" });
      index = this.itemsArr.length - 1;
    }
    const item = this.itemsArr[index];
    if (item !== undefined && item.kind === "streaming") {
      this.itemsArr[index] = {
        ...item,
        thinking: item.thinking + thinkingFragment,
        text: item.text + textFragment,
      };
    }
  }

  /** Remove `step`'s streaming item, if any -- the ONE removal this class performs (chat.rs's
   * `remove_streaming`). THE PORTING HAZARD the packet names: `pendingEchoes` holds POSITIONS,
   * so a removal here has to shift every pending index past the removed slot down by one, or
   * the echo bookkeeping silently points at the wrong item after the very next resolve. */
  private removeStreaming(step: StepId): void {
    const index = this.findStreaming(step);
    if (index === undefined) {
      return;
    }
    this.itemsArr.splice(index, 1);
    this.pendingEchoes = this.pendingEchoes.map((i) => (i > index ? i - 1 : i));
  }

  /** The index of the outstanding `"compacting"` item, if one exists -- a reverse scan (no
   * `Map`, Global Constraint 9), mirroring {@link findStreaming}. At most one is ever open at a
   * time: `core::compaction` runs on the single dispatch thread (compaction.md §4.7), so a
   * session never has two passes in flight to conflate. */
  private findCompacting(): number | undefined {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "compacting") {
        return i;
      }
    }
    return undefined;
  }

  /** Removes the outstanding `"compacting"` item, if any -- `CompactionCompleted`'s and
   * `CompactionRejected`'s shared cleanup (compaction.md §9.1 item 3), mirroring
   * {@link removeStreaming}'s own index-shift fix for `pendingEchoes` (THE PORTING HAZARD that
   * function's own doc names, applying identically here). A no-op if nothing is outstanding --
   * unreachable in practice (a terminator implies a starter), but a defensive no-op rather than
   * a throw for a directly-dispatched event out of order. */
  private removeCompacting(): void {
    const index = this.findCompacting();
    if (index === undefined) {
      return;
    }
    this.itemsArr.splice(index, 1);
    this.pendingEchoes = this.pendingEchoes.map((i) => (i > index ? i - 1 : i));
  }

  /** The index of the most recent outstanding `permission_mode_changed` row (`pending === true`),
   * if any -- a reverse scan (no `Map`, Global Constraint 9), mirroring {@link findCompacting}.
   * At most one is ever outstanding: Global Constraint 17 (permission-modes-plan.md) fixes the
   * mode for a whole turn, and the turn-start capture appends its `pending: false` twin before
   * that turn's own first step, so a second `session/setMode` cannot land while one is still
   * open. */
  private findPendingModeChange(): number | undefined {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "permission_mode_changed" && item.pending) {
        return i;
      }
    }
    return undefined;
  }

  /** Match the newest still-open card. Do not infer a shell exit from its text. */
  /** A ChatLog belongs to one session. The provider can reuse call IDs on
   * later turns. Only an unresolved card in the same step owns a result. */
  private resolveTool(result: ToolResult, at: Timestamp): void {
    const pending = this.dispatchedAt.findIndex((entry) => entry.call === result.call &&
      entry.step.turn === result.step.turn && entry.step.step === result.step.step && entry.slot === result.slot);
    const dispatch = pending < 0 ? undefined : this.dispatchedAt.splice(pending, 1)[0];
    let foundIndex = -1;
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "tool" && item.card.call === result.call &&
          item.card.step?.turn === result.step.turn && item.card.step.step === result.step.step &&
          item.card.slot === result.slot && item.card.state.kind === "running") {
        foundIndex = i;
        break;
      }
    }
    if (foundIndex === -1) {
      this.push({ kind: "notice", text: `tool result for undeclared call ${result.call}` });
      return;
    }
    const item = this.itemsArr[foundIndex];
    if (item === undefined || item.kind !== "tool") {
      return; // unreachable: `foundIndex` was only ever set from a `kind === "tool"` match.
    }
    const timing = dispatch && toolTiming(dispatch, at, result.outcome.status === "synthetic");
    const process = dispatch?.finished?.process ?? null;
    const output = toolCardResult(item.card.name, result.outcome, process);
    if (item.card.name === "bash" && process?.kind === "exited" && process.code !== 0 && result.outcome.status === "ok") {
      this.failedCommands.set(`${result.step.turn}/${result.step.step}`, textOf(result.outcome.content));
    }
    const durationMs = timing?.run?.ms ?? null;
    const approvalMs = timing?.approvalMs ?? null;
    const exitCode = process?.kind === "exited" ? process.code : null;
    this.itemsArr[foundIndex] = { ...item, card: {
      ...item.card, ...output, durationMs, approvalMs, waitingApproval: false, process, exitCode,
    } };
  }

  /** Consumes (removes) `call`'s stashed `task` args, if any, returning the extracted
   * `description` -- or `""` if this log never saw that call's own dispatch (subagents.md §13
   * Q10's crash scenario: a `ChildSpawned` surviving without the `AssistantMessage` that declared
   * its call). Mirrors `resolveTool`'s splice-not-read shape, immediately above. */
  private consumeTaskDescription(call: ToolCallId): string {
    const index = this.pendingTaskArgs.findIndex((entry) => entry.call === call);
    if (index === -1) {
      return "";
    }
    const [entry] = this.pendingTaskArgs.splice(index, 1);
    return entry === undefined ? "" : descriptionOf(entry.args);
  }

  /** The index of the tool card declared for `call`, in ANY state -- a reverse scan (no `Map`,
   * Global Constraint 9), mirroring {@link resolveTool}'s own scan but without its `state.kind
   * === "running"` filter: `ChildSpawned` attaches to a `task` card that is, in practice, always
   * still `running` at the moment it fires (subagents.md §7.3: the parent's `ToolResult` for the
   * `task` call arrives only once the child settles, strictly after `ChildSpawned`), but nothing
   * about the join itself depends on that ordering holding, so this does not assume it. */
  private findToolCard(call: ToolCallId): number | undefined {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "tool" && item.card.call === call) {
        return i;
      }
    }
    return undefined;
  }

  /** Approval notifications can precede or follow the journal decision.
   * Never add a second action to the transcript for an existing tool. */
  markDecidedElsewhere(call: ToolCallId): boolean {
    const index = this.findToolCard(call);
    if (index === undefined) return false;
    const item = this.itemsArr[index];
    if (item?.kind !== "tool") return false;
    this.itemsArr[index] = { ...item, card: { ...item.card, decidedElsewhere: true, waitingApproval: false } };
    return true;
  }

  /** The index of the tool card currently tracking `session` as its child, if any -- a reverse
   * scan, mirroring {@link findToolCard} immediately above. `ChildSettled` carries no `call`
   * (only the child's own `SessionId`, subagents.md §10.1 item 2), so this is the join
   * `child_spawned` used, in reverse. */
  private findChildCard(session: SessionId): number | undefined {
    for (let i = this.itemsArr.length - 1; i >= 0; i--) {
      const item = this.itemsArr[i];
      if (item !== undefined && item.kind === "tool" && item.card.child !== null && item.card.child.session === session) {
        return i;
      }
    }
    return undefined;
  }

  /** Project one wire event into the chat (spec §5, chat.rs's `push_event`). The `SurfaceEvent`
   * match names all five variants, no wildcard; the `JournalEvent` match names all
   * twenty-nine, no wildcard either -- the one place this port is STRICTER than its Rust
   * source, which keeps a `_ => {}` arm here (Global Constraint 16's whole purpose). */
  pushEvent(event: Event): void {
    // THE WATERMARK (spec §4.6, Task 16): dropped BEFORE either projection sees it, so a
    // duplicate never reaches `applySurface`/`applyJournal` at all -- not even as a no-op that
    // still runs their side effects (a `tool_result` re-resolving an already-resolved card, a
    // `stream_delta` re-appending an already-flushed fragment, would both be observable
    // corruption, not merely a wasted call). `<=`, not `<`: a re-delivered event carries the
    // SAME `seq` as one already applied, never a fresh one.
    if (this.highWaterSeq !== null && event.seq <= this.highWaterSeq) {
      return;
    }
    this.highWaterSeq = event.seq;
    this.liveChanges.apply(event);
    // The seq rail's coordinate, in scope for exactly as long as this one event is being
    // projected -- `finally`, not a trailing assignment, so a throwing arm (`assertNever`'s own
    // `throw`, on a variant this build does not know) cannot leave a stale seq to be stamped
    // onto a LATER client-authored notice.
    this.currentSeq = event.seq;
    try {
      if ("surface" in event.body) {
        this.applySurface(event.body.surface, event.at);
      } else {
        this.applyJournal(event.body.journal, event.at);
      }
    } finally {
      this.currentSeq = undefined;
    }
  }

  private applySurface(surface: SurfaceEvent, at: Timestamp): void {
    switch (surface.type) {
      case "preamble":
        this.push({ kind: "session_start", tools: surface.tools.length });
        return;
      case "user_message": {
        const text = textOf(surface.content);
        const images = imagesOf(surface.content);
        if (!images?.length && setupLabel(surface.origin, text)) return;
        // `Steer` joins `Human` (server-crate.md §6.4.5b): a mid-turn steer is the human's own
        // typed line, so it reconciles against the echo the composer already put on screen. Only
        // a `Human` message OPENS a turn (`crates/core/src/turn.rs`'s `origin_for_trigger` stamps
        // it at the turn's step 0), so only it carries the turn; a steer is inside one.
        if (surface.origin === "human" || surface.origin === "steer") {
          this.confirmOrPushUser(text, images, surface.origin === "human" ? surface.step.turn : undefined);
        } else {
          this.push({ kind: "origin_note", origin: surface.origin, text, images });
        }
        return;
      }
      case "assistant_message": {
        const thinking = thinkingOf(surface.content);
        const text = textOf(surface.content);
        const images = imagesOf(surface.content);
        const streaming = this.findStreaming(surface.step);
        const answer = surface.calls.length === 0 ? { answerTurn: surface.step.turn } : {};
        if (thinking.length > 0 || text.length > 0 || images.length > 0) {
          if (streaming !== undefined) {
            // Filled in where the streaming item already sat, KEEPING that item's own seq (see
            // `ChatItem`'s `seq` doc): the row's position was created by the `RequestStarted` or
            // first `StreamDelta` that opened it, and the rail's ticks have to read in the same
            // order as the transcript itself. The reply's tick therefore marks where the reply
            // BEGAN in the log, not where it finished -- which is also the coordinate a reader
            // scrolling back would use to find it.
            this.itemsArr[streaming] = { kind: "assistant", ...answer, thinking, text, images, seq: this.itemsArr[streaming]?.seq };
          } else {
            this.push({ kind: "assistant", ...answer, thinking, text, images });
          }
        } else if (streaming !== undefined) {
          // A call-only message never yields an empty Assistant item; a leftover streaming
          // item (a bare shimmer, or ignored ToolArgs deltas) would render as a stuck cursor.
          this.removeStreaming(surface.step);
        }
        // One card per declared call, in declared order -- also the per-turn dispatch order the
        // stat-line index (`01 — BASH`) numbers: reset to 1 at the first call of a NEW turn,
        // otherwise keep counting from wherever an earlier step in this same turn left off.
        if (surface.calls.length > 0 && this.toolTurn !== surface.step.turn) {
          this.toolTurn = surface.step.turn;
          this.nextToolIndex = 1;
        }
        for (const call of surface.calls) {
          this.push({
            kind: "tool",
            card: {
              call: call.id,
              step: surface.step,
              slot: call.slot,
              name: call.name,
              ...cardSummary(call.name, call.args),
              state: { kind: "running" },
              index: this.nextToolIndex++,
              durationMs: null,
              exitCode: null,
              child: null,
              ranUnaskedInAuto: false,
            },
          });
          // subagents.md §10.1 item 1: this call's own args are the only place `description`
          // (§7.2) ever appears -- `ChildSpawned` carries none -- so a `task` call's args are
          // stashed HERE, at dispatch time, for `child_spawned` to consume later.
          // `"task"` -- `crates/core/src/config.rs::TASK_TOOL_NAME`, not reachable from this
          // crate as a shared constant (it is a Rust `core` const, not a wire type).
          if (call.name === "task") {
            this.pendingTaskArgs.push({ call: call.id, args: call.args });
          }
        }
        return;
      }
      case "tool_result":
        this.resolveTool(surface, at);
        return;
      case "shadow": {
        // `Shadow` is how anything leaves the model's view -- rendered as a one-line notice,
        // never a silent disappearance; the shadowed item stays exactly where it was.
        //
        // Defect fix, 2026-09-02 (compaction.md §5.2's bracket invariant): a compaction pass
        // that supersedes N tool outputs appends N `Shadow` events, each carrying the SAME
        // batch-total `nodes_pruned` (`ShadowCause.Pruning`'s own doc) -- pushing one item per
        // shadow rendered N identical "context compacted" rows for what a person experiences as
        // ONE pass. While a bracket is open (`compactionPassOpen`), a `Pruning`/`Summary` shadow
        // folds into the ONE `compacted` item already open for this pass instead of pushing a
        // new one -- the first such shadow creates it (`push`, then remember its index), every
        // later one in the SAME pass overwrites it in place with the freshest cause (identical
        // in practice for `Pruning`, since every shadow in the batch already carries the same
        // total; a real update for `Summary`, whose one shadow is also its last). A `Shadow`
        // with no open pass -- a historical log replayed with no bracket in view -- and
        // `ShadowCause.OversizedOutput` (mid-turn eviction, unrelated to compaction, never
        // brackets one) both keep the old one-item-per-shadow behavior, untouched.
        const cause = surface.cause;
        const foldable = cause.cause === "pruning" || cause.cause === "summary";
        if (this.compactionPassOpen && foldable) {
          const openItem = this.openCompactedIndex !== null ? this.itemsArr[this.openCompactedIndex] : undefined;
          if (this.openCompactedIndex !== null && openItem?.kind === "compacted") {
            // Overwritten in place, keeping the FIRST foldable shadow's seq (`ChatItem`'s own
            // `seq` doc): one pass is one strata band, and the band sits at the coordinate where
            // the fold started -- restamping it to the pass's last shadow would slide the rail's
            // number forward under a row that never moved.
            this.itemsArr[this.openCompactedIndex] = { kind: "compacted", cause, strategy: strategyOf(cause), seq: openItem.seq };
          } else {
            this.push({ kind: "compacted", cause, strategy: strategyOf(cause) });
            this.openCompactedIndex = this.itemsArr.length - 1;
          }
          return;
        }
        this.push({ kind: "compacted", cause, strategy: strategyOf(cause) });
        return;
      }
    }
    // No `default` arm here (Task 11's own "Done" criterion) -- every case above returns, so
    // `surface` narrows to `never`
    // here on its own; a sixth `SurfaceEvent` variant with no matching case is a compile error
    // at THIS call, not a silently-accepted fallthrough.
    assertNever(surface);
  }

  private applyJournal(journal: JournalEvent, at: Timestamp): void {
    switch (journal.type) {
      case "turn_started":
        this.pendingSnapshot = journal.turn;
        // A past pass is evidence about a specific tree. Stop highlighting it
        // as soon as a new turn starts, even if that turn never gets a snapshot.
        for (let i = this.itemsArr.length - 1; i >= 0; i--) {
          const row = this.itemsArr[i];
          if (row?.kind === "workspace_snapshotted") {
            if (row.verification !== undefined && !row.verification.historical) {
              this.itemsArr[i] = { ...row, verification: { ...row.verification, historical: true } };
            }
            break;
          }
        }
        this.failedCommands.clear();
        this.lastEnd = null;
        return;
      case "turn_ended":
        if (journal.reason === "aborted" || journal.reason === "interrupted") {
          // Freeze the unfinished text on both live delivery and replay. Never give
          // a partial answer a verification anchor or keep a thinking spinner alive.
          const index = this.itemsArr.findLastIndex((row) => row.kind === "streaming" && row.step.turn === journal.turn);
          const row = this.itemsArr[index];
          if (row?.kind === "streaming") {
            if (!row.thinking && !row.text) this.removeStreaming(row.step);
            else this.itemsArr[index] = {
              kind: "assistant", partial: true, seq: row.seq, text: row.text, thinking: row.thinking, images: [],
            };
          }
        }
        this.lastEnd = { turn: journal.turn, reason: journal.reason };
        if (journal.reason !== "completed") {
          this.push({ kind: "turn_note", turn: journal.turn, reason: journal.reason });
        }
        return;
      case "error_occurred":
        this.push({ kind: "warning", text: journal.error.message });
        return;
      case "retry_scheduled":
        return;
      case "recovery_applied": {
        const text = recoveryWarning(journal);
        if (text !== null) this.push({ kind: "warning", text });
        return;
      }
      case "stream_delta": {
        const delta = journal.delta;
        switch (delta.type) {
          case "text":
            this.appendDelta(journal.step, "", delta.text);
            return;
          case "thinking":
            this.appendDelta(journal.step, delta.text, "");
            return;
          case "tool_args":
            return;
        }
        // No `default` arm here either -- same reasoning as `applySurface`'s tail.
        assertNever(delta);
        return;
      }
      case "request_started":
        if (this.findStreaming(journal.step) === undefined) {
          this.push({ kind: "streaming", step: journal.step, thinking: "", text: "" });
        }
        return;
      case "request_failed":
        // Retries stream from the beginning. Only a terminal failure belongs
        // in the conversation. Every attempt and backoff is recorded in Trace.
        this.removeStreaming(journal.step);
        if (journal.error.recovery === "abort") {
          this.push({ kind: "warning", text: `request failed: ${journal.error.message}` });
        }
        return;
      case "workspace_snapshotted": {
        // diffs.md §6.1 item 1: one item, at the turn's end, with no request -- `files: []` and
        // `Captured` still pushes an item (Task 11's own "Tests first" item 2: "the 'no file
        // changes' state, not an absent item"), because `push` only ever DEDUPES a `notice`
        // whose text repeats the tail, never a `workspace_snapshotted` item.
        if (this.pendingSnapshot === journal.turn) this.pendingSnapshot = null;
        const { added, removed } = aggregateOf(journal.files);
        const failures = journal.verification?.checks.flatMap(({ step, verdict }) => {
          if (!step || step.turn !== journal.turn || verdict.status !== "failed") return [];
          const text = this.failedCommands.get(`${step.turn}/${step.step}`);
          return text ? [text] : [];
        });
        this.failedCommands.clear();
        this.push({
          kind: "workspace_snapshotted",
          ...(failures?.length ? { failures } : {}),
          turn: journal.turn,
          ...(journal.verification === undefined ? {} : {
            verification: {
              ...journal.verification,
              end: this.lastEnd?.turn === journal.turn ? this.lastEnd.reason : null,
              historical: false,
            },
          }),
          status: journal.status,
          files: journal.files,
          truncated: journal.truncated,
          omitted_files: journal.omitted_files,
          added,
          removed,
        });
        return;
      }
      // subagents.md §10.1 item 1: `ChildSpawned` attaches to the EXISTING `task` tool card by
      // its `call` id -- never a second `ChatItem`. `findToolCard` joins on the call; a `call`
      // matching no card (subagents.md §13 Q10: "a log from a build that logged the event and
      // not the call is possible after a crash") degrades to a standalone `notice` rather than
      // throwing -- the same "declared but never rendered" honesty `resolveTool`'s own
      // undeclared-call branch already established, just for the opposite direction (a JOIN
      // target missing, not a RESULT's own call).
      case "child_spawned": {
        const cardIndex = this.findToolCard(journal.call);
        if (cardIndex === undefined) {
          this.push({ kind: "notice", text: `child ${journal.child} spawned by an unrecorded call ${journal.call}` });
          return;
        }
        const item = this.itemsArr[cardIndex];
        if (item === undefined || item.kind !== "tool") {
          return; // unreachable: `findToolCard` only ever returns a `kind === "tool"` index.
        }
        this.itemsArr[cardIndex] = {
          ...item,
          card: {
            ...item.card,
            child: { session: journal.child, description: this.consumeTaskDescription(journal.call), status: "running" },
          },
        };
        return;
      }
      // subagents.md §10.1 item 2: `ChildSettled` updates that same row's dot -- `completed`/
      // `failed`/`aborted` (`ChildOutcome`, verbatim). Joined by the child's own `SessionId`
      // (`findChildCard`, the reverse of `child_spawned`'s join) since this event carries no
      // `call` at all. No matching card -- the settle for a spawn this log never attached (the
      // `child_spawned` degraded-to-notice path above), or a duplicate/out-of-order terminator --
      // is a defensive no-op, the same shape `removeCompacting`'s own doc names for a terminator
      // with nothing open to close.
      case "child_settled": {
        const cardIndex = this.findChildCard(journal.child);
        if (cardIndex === undefined) {
          return;
        }
        const item = this.itemsArr[cardIndex];
        if (item === undefined || item.kind !== "tool" || item.card.child === null) {
          return; // unreachable: `findChildCard` only ever matches a card with a non-null `child`.
        }
        this.itemsArr[cardIndex] = { ...item, card: { ...item.card, child: { ...item.card.child, status: journal.outcome } } };
        return;
      }
      // Still hidden from the chat view (no `ChatItem` is ever pushed for it, so `JOURNAL_TABLE`
      // above stays correct calling it "hidden") -- but its own envelope timestamp is the
      // duration anchor the stat line needs, so it gets its own case instead of falling into the
      // shared no-op arm below. See `ToolCard.durationMs`'s own doc for why THIS event, not
      // `AssistantMessage`, is the anchor.
      case "tool_call_dispatched": {
        this.dispatchedAt.push({ call: journal.call, step: journal.step, slot: journal.slot, startAt: at, approvalRequestedAt: null, approvalDecidedAt: null });
        // auto-mode-plan.md Task 9: the per-card "ran unasked" tag -- `bash` only, tentatively
        // set from the mode IN FORCE right now (this fold's `currentMode`, never
        // `AppState.mode`'s own copy). `approval_requested` below corrects this back to `false`
        // for the one case where an Auto bash call still had to ask (the sandbox unenforced) --
        // that event, when it comes, always follows THIS one for the same call
        // (`crates/core/src/step.rs`'s per-call flush precedes `orchestrator::gate`), so setting
        // it here first and letting that case override is the correct order, not a race.
        if (journal.name === "bash") {
          const cardIndex = this.findToolCard(journal.call);
          if (cardIndex !== undefined) {
            const item = this.itemsArr[cardIndex];
            if (item !== undefined && item.kind === "tool") {
              this.itemsArr[cardIndex] = { ...item, card: { ...item.card, ranUnaskedInAuto: this.currentMode === "auto" } };
            }
          }
        }
        return;
      }
      case "tool_call_finished": {
        const pending = this.dispatchedAt.find((entry) => entry.call === journal.call);
        if (pending !== undefined) pending.finished = journal;
        return;
      }
      case "approval_requested":
      case "approval_decided": {
        const pending = this.dispatchedAt.find((entry) => entry.call === journal.call);
        const waitingApproval = journal.type === "approval_requested";
        if (pending !== undefined) {
          if (waitingApproval) pending.approvalRequestedAt = at;
          else pending.approvalDecidedAt = at;
        }
        const index = this.findToolCard(journal.call);
        if (index === undefined) return;
        const item = this.itemsArr[index];
        if (item?.kind !== "tool") return;
        if (waitingApproval && item.card.state.kind !== "running") return;
        this.itemsArr[index] = { ...item, card: {
          ...item.card, waitingApproval, ranUnaskedInAuto: false,
          ...(journal.type === "approval_decided" ? { approval: journal.decision } : {}),
        } };
        return;
      }
      // todo-plan.md Task 1 (docs/design/todo.md §6.2): a named no-op, beside
      // `tool_call_dispatched` above -- the transcript already shows the tool card for the
      // `todo` call itself, so a second item here would render the list twice. The web panel
      // (Task 7) reads the mirror straight off the event stream instead of a `ChatItem`.
      case "todo_updated":
        return;
      // skills-plan.md Task 7 (docs/design/skills.md §9): named no-ops -- the catalog and any
      // expanded skill body are `UserMessage`s the transcript already shows via `applySurface`,
      // so these two carry provenance only and push no `ChatItem` of their own.
      case "skill_indexed":
        return;
      case "skill_expanded":
        return;
      // compaction-plan.md Task 12 (compaction.md §9.1 item 3): the bracket's OPENER pushes the
      // "compacting" placeholder -- derived from events already on the wire, zero protocol cost,
      // "no lying spinner" (t3code's own ruling, `ChatItem`'s own `"compacting"` doc). At most
      // one is ever outstanding (`findCompacting`'s own doc: one dispatch thread, one pass at a
      // time).
      case "compaction_started":
        // Opens the fold bracket (defect fix, 2026-09-02): every foldable `Shadow` this pass
        // appends will land in ONE `compacted` item, built fresh starting from `null` here.
        this.compactionPassOpen = true;
        this.openCompactedIndex = null;
        this.push({ kind: "compacting" });
        return;
      // The bracket's SUCCESS terminator: removes the placeholder. Pushes nothing itself -- the
      // `Shadow`(s) this pass appended already landed their own `compacted` item(s) via
      // `applySurface`'s `shadow` case, since compaction.md §5.2's bracket order is
      // `CompactionStarted` -> `Shadow`(s) -> `CompactionCompleted` (this event names the LAST
      // shadow's `Seq`, which this projection does not need -- the shadow itself already carries
      // everything the row renders). "Hidden" in `JOURNAL_TABLE` above for exactly that reason:
      // no NEW item is ever pushed for it, the same "mutates but never pushes" shape
      // `tool_call_dispatched` has.
      case "compaction_completed":
        // Closes the fold bracket (defect fix, 2026-09-02): the pass's `compacted` item(s) --
        // exactly one per foldable cause it produced -- are already on screen; this only clears
        // the "compacting" placeholder and stops folding into that item.
        this.compactionPassOpen = false;
        this.openCompactedIndex = null;
        this.removeCompacting();
        return;
      // The bracket's FAILURE terminator: removes the placeholder AND pushes a warning naming
      // the reason -- compaction.md §4.6/Constraint 17's own honesty rule reaches the transcript
      // too: a rejection clears the "compacting" row to a REASON, never to nothing, so a human
      // watching the transcript sees why the pass did not land rather than a placeholder that
      // simply vanishes.
      case "compaction_rejected":
        // Closes the fold bracket, same as `compaction_completed` above (defect fix,
        // 2026-09-02) -- a rejected pass may still have folded prior shadows into one item
        // (e.g. tier 1 pruned before tier 2's summary was rejected); that item is left as is.
        this.compactionPassOpen = false;
        this.openCompactedIndex = null;
        this.removeCompacting();
        this.push({ kind: "warning", text: `compaction rejected: ${journal.reason}` });
        return;
      // mcp-plan.md Task 15 (mcp.md §5.3, §8.3): one row per event, every field carried through
      // verbatim -- `status`/`server`/`tools` reach `ui/Transcript.tsx` unsanitized (Global
      // Constraint 14's `projection/` row does no presentation and no escaping; Constraint 20's
      // sanitizer runs at the render surface, the same layer `causeText`'s server-authored model
      // name and path already cross it at). `definitionChanged` is the one piece of judgment this
      // projection makes: `Some(f)` with `f != observed` is mcp.md §2.7's re-ask evidence, `None`
      // (never approved) and an unequal-free `Some` (approved and unchanged) both read `false`.
      case "mcp_server_observed":
        this.push({
          kind: "mcp_server_observed",
          server: journal.server,
          status: journal.status,
          definitionChanged: journal.pinned !== null && journal.pinned !== journal.observed,
          toolNames: journal.tools.map((tool) => tool.name),
        });
        return;
      // hooks-plan.md Task 9 (hooks.md §7.3): a named no-op, beside `skill_indexed`/
      // `skill_expanded` above -- everything this event says is said again by the paired
      // `HookSettled` once the handler answers, so a second item here would duplicate that row.
      case "hook_invoked":
        return;
      // hooks-plan.md Task 9 (hooks.md §7.3, Global Constraint 22): one row per settled hook.
      // `reason` is carried through unconditionally (this `ChatItem` variant's own doc, just
      // above) -- `ui/Transcript.tsx` decides whether the second line renders, matching
      // `mcp_server_observed`'s own split of "the projection carries every field, the render
      // surface decides what to show and runs the sanitizer" (Global Constraint 14/20).
      case "hook_settled":
        this.push({
          kind: "hook_settled",
          handler: journal.handler,
          outcome: journal.outcome,
          decision: journal.decision,
          reason: journal.stderr_summary,
        });
        return;
      // permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4): a `pending: true`
      // event starts the row; the turn-start capture's matching `pending: false` twin (same `to`,
      // spec §7.1) resolves that SAME row in place rather than pushing a second one --
      // `findPendingModeChange` is the join, mirroring `findCompacting`'s bracket shape one
      // event-pair over. A `pending: false` event with nothing outstanding (an ordinary
      // between-turns mode change, no turn was open to defer it) pushes its own row directly.
      case "permission_mode_changed": {
        if (journal.pending) {
          this.push({ kind: "permission_mode_changed", from: journal.from, to: journal.to, pending: true });
          return;
        }
        // auto-mode-plan.md Task 9: the mode-in-force fold for the "ran unasked" tag -- ONLY a
        // `pending: false` row advances {@link ChatLog.currentMode}, on both branches below (a
        // deferred change resolving now, or an ordinary between-turns change with nothing
        // outstanding), mirroring GC 17's "mode captured at turn start."
        this.currentMode = journal.to;
        const pendingIndex = this.findPendingModeChange();
        if (pendingIndex === undefined) {
          this.push({ kind: "permission_mode_changed", from: journal.from, to: journal.to, pending: false });
          return;
        }
        const item = this.itemsArr[pendingIndex];
        if (item === undefined || item.kind !== "permission_mode_changed") {
          return; // unreachable: `findPendingModeChange` only ever returns a matching index.
        }
        this.itemsArr[pendingIndex] = { ...item, from: journal.from, to: journal.to, pending: false };
        return;
      }
      // concurrent-turns-plan.md Task 11 (concurrent-turns.md §9.1 item 3): moves the `task`
      // card's own child row from `"running"` to `"background"` -- the SAME join
      // `child_settled` below uses (`findChildCard`, by the child's own `SessionId`; this event
      // carries no `call` either), because `ChildDetached` streams strictly after
      // `ChildSpawned` (§8.2's own ordering: "between `ChildSpawned` and the `task` call's
      // `ToolResult`") and can therefore always find the row `child_spawned` already attached.
      // Task 7 (the census landing) gave this a standalone `notice` row as a stand-in, named
      // there as explicitly not this task's scope -- this replaces it: a `ChildDetached` this
      // client sees is no longer ALSO announced as a separate transcript line, since the card's
      // own row now says the identical fact structurally (`ToolCard.tsx`'s own
      // `data-child-status="background"`). No matching card degrades to a no-op, the same
      // defensive shape `child_settled` below already has for the identical "spawn this log
      // never attached" gap (subagents.md §13 Q10) -- never a notice for a card this client
      // cannot find, which would be a second guess piled on the first.
      case "child_detached": {
        const cardIndex = this.findChildCard(journal.child);
        if (cardIndex === undefined) {
          return;
        }
        const item = this.itemsArr[cardIndex];
        if (item === undefined || item.kind !== "tool" || item.card.child === null) {
          return; // unreachable: `findChildCard` only ever matches a card with a non-null `child`.
        }
        this.itemsArr[cardIndex] = { ...item, card: { ...item.card, child: { ...item.card.child, status: "background" } } };
        return;
      }
      // Every kind below is hidden from the chat view by ruling (`JOURNAL_TABLE` above is the
      // total record proving this list, plus `tool_call_dispatched`, `compaction_completed`,
      // `todo_updated`, `skill_indexed`, `skill_expanded` and `hook_invoked` above, is exactly
      // `HIDDEN_JOURNAL_COUNT` entries, and this switch names every one of them explicitly so a
      // 39th variant is a compile error here too).
      case "session_started":
      case "session_ended":
      case "session_hidden":
      case "step_started":
      case "step_ended":
      case "request_finished":
      case "tool_call_skipped":
      case "tool_progress":
      case "steering_enqueued":
      case "steering_drained":
      case "steering_dropped":
      case "metric":
        return;
    }
    // No `default` arm here (Task 11's own "Done" criterion) -- every case above returns (or, for
    // `stream_delta`, terminates via its own inner `assertNever`), so `journal` narrows to
    // `never` here on its own; a 35th `JournalEvent` variant is a compile error at THIS
    // call.
    assertNever(journal);
  }
}
