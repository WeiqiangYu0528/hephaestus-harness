// The seam Global Constraint 14's `ui/` row names: "runtime/'s the store's read+dispatch API,"
// the ONLY module under `runtime/` that `ui/` may import (`scripts/check_boundaries.py`'s
// `UI_RUNTIME_ALLOWED_MODULES`). Everything a component needs -- `AppState`, `AppEvent`, the
// `Store` interface, and `createStore` itself -- is exported or re-exported from here so `ui/`
// never has to reach into `reducer.ts`/`effects.ts`/`connection.ts` directly.
//
// The coalescing ruling, spec §5.1, is implemented here and nowhere else: `dispatch` applies
// `update` -- and therefore mutates `state`/`snapshot` -- on EVERY call, immediately; the
// subscriber notification is what gets coalesced to at most one per animation frame. Dropping a
// notification is a repaint nobody needed; dropping an event would be a hole in the log's
// projection (spec §4.6's idempotence claim), which is why only the former ever happens.
import { initialState, update } from "./reducer";
import type { AppEvent, AppState, Effect } from "./reducer";
// Task 15's `ui/StatusPopover.tsx` needs the handshake's own `Connected` shape (capabilities,
// versions, workspace) to render the status popover -- re-exported here as a TYPE (Constraint
// 14's `ui/` row: "wire/ for TYPES only" extends, by the same reasoning, to this one non-`wire/`
// type `ui/` needs; `runtime/connection.ts` itself stays off-limits to `ui/` for anything else,
// per `UI_RUNTIME_ALLOWED_MODULES`).
export type { Connected } from "./connection";

export { elapsedRequestSeconds, subscribeToSeconds } from "./requestClock";

// Only the open session has an event subscription. While watching another
// active team in the sidebar, recheck its status every two seconds.
export function scheduleAgentRefresh(refresh: () => void): () => void {
  const timer = setTimeout(refresh, 2000);
  return () => clearTimeout(timer);
}

/** Give a burst of typing 180 ms to settle before looking through saved sessions.
 * Clearing the field invalidates the previous lookup on the next task. */
export function scheduleSessionSearch(query: string, send: (query: string) => void): () => void {
  const timer = setTimeout(() => send(query), query ? 180 : 0);
  return () => clearTimeout(timer);
}
export type { ModelActivity } from "../projection/trace";

export type { AppEvent, AppState, TeamHistory, EditPreview, SessionSearch, BannerContent, ConnectionStatus, EntryNotice, EntryState, PendingAttachment, SessionStatus, SessionTurnState, SkillsCatalog, TurnState } from "./reducer";
export {
  approvalsForActiveSession,
  attemptsOf,
  awaitingHuman,
  awaitingQuestion,
  bannerFor,
  blobsServed,
  canStopButton,
  echoAttribute,
  forkRunning,
  initialState,
  isOrdinarySlotBusy,
  mcpServersBusy,
  noComposerNoticeFor,
  questionsForActiveSession,
  rememberedApprovalsBusy,
  restoreBusy,
  sessionCaughtUpToReady,
  sessionStatus,
  sessionStatusFor,
  sessionTurnState,
  thinkingViewFor,
  turnExecutionServed,
  turnIsRunning,
  turnIsRunningFor,
  turnNoteText,
  webSearchKeyBusy,
} from "./reducer";
// The T4b brief's thinking-level picker, the same Constraint-14 reason once more: `ui/App.tsx` hands
// `ui/ThinkingChip.tsx` the reducer's own view of the active session's levels (`thinkingViewFor`,
// above, and its TYPE), and `ui/thinkingModel.ts` reads a stored choice through the SAME rule the
// reducer applies when it builds a `turn/submit` (`effortInForce`), so the chip and the wire agree.
export type { ThinkingView } from "./thinking";
export { effortInForce } from "./thinking";
// Task 15's own commands domain: `ui/App.tsx` (the composer's own `/`-command interception) and
// `ui/Composer.tsx` (its `/` menu's built-in verb list) need `runtime/commands.ts`'s pure
// classifier -- re-exported here for the same Constraint-14 reason as every other `runtime/`
// value `ui/` reaches (this file is the only legal path).
export type { ParsedCommand } from "./commands";
export { BUILTIN_SLASH_VERBS, parseCommand, resolveModel, resolveSlashLine } from "./commands";
export type { ChatImage, ChatItem, ChildInfo, ChildStatus, EchoState, ToolCard, ToolCardState } from "../projection/chat";
export { entryNoticeFor } from "./entry";
// `ui/` may reach `projection/` for TYPES only (Global Constraint 14's `ui/` row) -- `renderAnsi`
// is a VALUE, so it is re-exported here, through the one module `ui/` may import values from
// (`UI_RUNTIME_ALLOWED_MODULES`), exactly like every other pure selector on this page.
export type { AnsiLine, AnsiSegment } from "../projection/ansi";
export { CURSOR_CONTROL_NOTICE, renderAnsi } from "../projection/ansi";
// Task 12's own small necessary widening of this file (the same shape as `renderAnsi`'s row
// above, and the same precedent Task 9's `SupervisorDeps` widening set for this exact
// situation): `sanitize`/`NON_ASCII_WARNING`/`escapedNoticeFor` are VALUES `ui/ToolCard.tsx` and
// `ui/ApprovalTakeover.tsx` both need to call, and `Sanitized`/`SanitizeFlags`/`SanitizeProfile`
// are the types the approval panel's props are branded with (Task 13's own ruling) -- neither
// task's own file list names `runtime/store.ts`, but Constraint 14's `ui/` row leaves no other
// legal path for a `projection/` VALUE to reach `ui/` at all.
export { processText } from "../projection/toolExecution";
export { truncateSummary } from "../projection/tools";
export type { SanitizeFlags, SanitizeProfile, Sanitized } from "../projection/sanitize";
export { NON_ASCII_WARNING, escapedNoticeFor, mergeSanitizeFlags, sanitize } from "../projection/sanitize";
// Task 13's own approval-queue domain: `ui/ApprovalTakeover.tsx` needs the queue's own type and
// every pure decision/rendering helper `runtime/approvals.ts` computes -- re-exported here for
// the same Constraint-14 reason as the `sanitize` row above (this file is the only legal path a
// `runtime/` VALUE has into `ui/`).
export type { ApprovalQueue, PendingApproval } from "./approvals";
export { ARGUMENT_BLOCK_STYLE, argumentLines, decisionForKey, decisionForKeyEvent, decisionLabel, singleArgumentText, wrap } from "./approvals";
export type { KeyModifiers } from "./approvals";
// The ask_user question card's own queue type (the T3b brief): `ui/QuestionTakeover.tsx` renders
// one `PendingQuestion`, and the selector that picks it is exported above -- the same
// Constraint-14 reason as the approval rows just above.
export type { PendingQuestion } from "./questions";
// Task 14's own steering/interrupt domain, the same shape again.
export { escapeIntent, steeringServed, turnRunningPlaceholder } from "./steering";
export type { EscapeIntent } from "./steering";
// Task 11's own turn/diff domain (diffs.md §5-§6.3): `ui/DiffPanel.tsx` (Task 12) needs the key
// function to look up `AppState.diffs` and the two data types that map holds -- the same
// Constraint-14 reason as every other `runtime/` re-export on this page (this file is the only
// legal path a `runtime/` value has into `ui/`).
export type { DiffFetchState, TurnDiffResult } from "./diffs";
export { diffKey } from "./diffs";
// docs/design/websearch.md's Settings key row: `ui/WebSearchKey.tsx` draws the daemon's last answer
// about the key (a TYPE -- the state holds an answer, never a key) and `ui/App.tsx` hands it the
// reducer's own "would a request be refused right now" predicate (`webSearchKeyBusy`, re-exported
// above), the same Constraint-14 reason as every other `runtime/` re-export on this page.
export type { WebSearchKeyState, WebSearchKeyStatus } from "./webSearchKey";
// The MCP-in-Settings spec's Settings group, the same shape again: `ui/McpServers.tsx` draws the
// daemon's last answer about the configured servers (a TYPE -- the state holds names, never a
// secret value) and `ui/App.tsx` hands it the reducer's own "would a request be refused right now"
// predicate (`mcpServersBusy`, re-exported above).
export type { McpServersState } from "./mcpServers";
// The T2b brief's Settings section, the same shape a third time: `ui/RememberedApprovals.tsx` draws
// the daemon's last answer about what "Allow always" made it remember (a TYPE -- the entries' ids
// are opaque and only ever sent back) and `ui/App.tsx` hands it the reducer's own "would a request
// be refused right now" predicate (`rememberedApprovalsBusy`, re-exported above).
export type { RememberedApprovalsState } from "./rememberedApprovals";
// The T1c brief's fork and rewind, the same shape a fourth time: `ui/RewindDialog.tsx` and
// `ui/RestoreBanner.tsx` draw the dialog and the restore the daemon reported (TYPES -- the restore's
// `session` and `label` are opaque and only ever sent back), `ui/rewindModel.ts` reuses the one
// sentence the daemon's `no_snapshot` and the disabled "Rewind to here…" item both say, and
// `ui/App.tsx` hands them the reducer's own "is a request out" predicates (`forkRunning` and
// `restoreBusy`, re-exported above).
export type { DraftSeed, ForkState, RestoreMemory, RewindDialog } from "./forks";
export { NO_SNAPSHOT_SENTENCE } from "./forks";
// todo-plan.md Task 7 (docs/design/todo.md §6.2): `ui/TodoPanel.tsx` needs the liveness
// predicate (Global Constraint 19's TypeScript twin of `hephaestus_events::todo_list_is_live`)
// and the progress counter as VALUES -- re-exported here for the same Constraint-14 reason as
// `sanitize`/`renderAnsi` above (this file is the only legal path a `projection/` VALUE has into
// `ui/`).
export { todoListIsLive, todoProgress } from "../projection/todo";

export interface Store {
  /** Referentially stable across a no-op notification tick: `useSyncExternalStore`'s
   * `getSnapshot` contract requires this so React does not loop (this task's test (5)). Only
   * reassigned inside `dispatch`, when `update` actually runs. */
  getSnapshot(): AppState;
  subscribe(listener: () => void): () => void;
  dispatch(event: AppEvent): void;
}

/** The default schedule: one subscriber wake-up per animation frame (spec §5.1). Injectable so
 * `store.test.ts` can drive the coalescing rule deterministically with a stubbed
 * `requestAnimationFrame`, per this batch's own no-jsdom, no-real-timers testing rule. */
function scheduleOncePerFrame(callback: () => void): void {
  requestAnimationFrame(() => callback());
}

export function createStore(
  onEffect: (effect: Effect) => void,
  scheduleNotify: (callback: () => void) => void = scheduleOncePerFrame,
): Store {
  let state = initialState();
  const listeners = new Set<() => void>();
  let notifyScheduled = false;

  function dispatch(event: AppEvent): void {
    const [nextState, effects] = update(state, event);
    // Applied immediately, every time -- this is the half of spec §5.1's rule that is NEVER
    // coalesced. `effects` run immediately too: an effect this batch's own reconnect button
    // fires must not wait a frame to happen.
    state = nextState;
    for (const effect of effects) {
      onEffect(effect);
    }

    if (notifyScheduled) {
      return;
    }
    notifyScheduled = true;
    scheduleNotify(() => {
      notifyScheduled = false;
      for (const listener of listeners) {
        listener();
      }
    });
  }

  return {
    getSnapshot: () => state,
    subscribe(listener) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    dispatch,
  };
}
