// The shell: the connection banner, the `data-*` root (`constants.ts`'s `DATA_ATTRIBUTES`, spec
// §10.3 mechanism 3), and the chat-first entry sequence's own screen, the transcript, and the
// composer -- REPLACED by the approval takeover while a request is pending (Task 13's own
// ruling, spec §7.1). No gate screen, no cwd/model prompt (spec §6.1 as amended by gui.md §7.6):
// the app loads straight into a conversation, or into one of the honest-empty notices
// `runtime/entry.ts`/`runtime/reducer.ts` compute -- never a picker.
//
// `dataAttributesFor` stays a pure function of `AppState`, split out so it can be asserted on
// directly with no DOM (the coordinator's Batch W3 addendum #7); `App`'s own render is
// Playwright's territory (`web/tests/e2e/entry.spec.ts`, `chat.spec.ts`, `approvals.spec.ts`,
// `steering.spec.ts`).
import type { ReactElement, ReactNode } from "react";
import { useCallback, useEffect, useState, useSyncExternalStore } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, ParsedCommand, Store } from "../runtime/store";
import {
  activeTurnRunningSince,
  approvalsForActiveSession,
  attemptsOf,
  BUILTIN_SLASH_VERBS,
  blobsServed,
  canStopButton,
  diffKey,
  echoAttribute,
  entryNoticeFor,
  isOrdinarySlotBusy,
  noComposerNoticeFor,
  resolveSlashLine,
  sessionStatus,
  sessionStatusFor,
  turnIsRunning,
} from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { SessionId } from "../wire/generated/SessionId";
import { ApprovalTakeover } from "./ApprovalTakeover";
import { attachmentStripStateFor } from "./attachment";
import { BenchPanel } from "./BenchPanel";
import { benchDataFor } from "./bench/selectors";
import { BuildStampBanner } from "./BuildStampBanner";
import { Composer } from "./Composer";
import { ConnectionBanner } from "./ConnectionBanner";
import { EmptyState } from "./EmptyState";
import { modelChipHandlers } from "./ModelChip";
import { SettingsSheet } from "./SettingsSheet";
import { ShortcutSheet } from "./ShortcutSheet";
import { Sidebar, sidebarHandlers } from "./Sidebar";
import { StatusBar } from "./StatusBar";
import type { TraceView } from "./StatusBar";
import { StatusPopover } from "./StatusPopover";
import { applyTheme, loadTheme, saveTheme } from "./theme";
import type { ThemeChoice } from "./theme";
import { TracePane } from "./TracePane";
import type { SessionLogState } from "./TracePane";
import { Transcript } from "./Transcript";
import type { DiffRenderContext, ImageRenderContext } from "./Transcript";
import { useStore } from "./useStore";

/** The three overlay panels this shell can show, one at a time (mutually exclusive: opening any
 * one closes whichever other was open). Replaces the previous pair of independent `useState`
 * booleans (`statusOpen`/`helpOpen`) now that a third panel exists -- two independent flags
 * cannot express "at most one," three would only make that worse. */
type Panel = "status" | "help" | "settings";

/** Where the bench stops being a column (ui-product-pass.md's Layout section: "below **1100px**
 * the bench collapses into a toggle").
 *
 * PROVENANCE: the plan's own number, verbatim -- not a device width and not a measured
 * breakpoint. Named here rather than written as a Tailwind `min-[1100px]:` variant because this
 * shell decides the layout in ONE place (see {@link useMediaQuery}'s own doc for why the grid is
 * driven from JS rather than from two parallel class sets). */
const BENCH_MIN_WIDTH_PX = 1100;

/** Where the sidebar stops being a column and becomes a sheet (the same Layout section: "below
 * **720px** the sidebar becomes a sheet").
 *
 * PROVENANCE: the plan's own number, verbatim -- see {@link BENCH_MIN_WIDTH_PX}. */
const SIDEBAR_MIN_WIDTH_PX = 720;

/** The plan's own column widths, in the grid's own units. `minmax(0, 1fr)` for the transcript --
 * NOT a bare `1fr` -- because a grid track's default `min-width: auto` refuses to shrink below
 * its content, which is the grid-layout twin of the `min-h-0` note this file's shell comment
 * already carries for flexbox: without it a long unbroken line in the transcript widens the whole
 * page instead of scrolling inside its own column.
 *
 * PROVENANCE: the plan's Layout section ("Sidebar (left, 232px)", "bench (right, 280px)"). */
const SIDEBAR_COLUMN = "232px";
/** See {@link SIDEBAR_COLUMN}. */
const BENCH_COLUMN = "280px";

/** Whether a CSS media query currently matches, as a subscription rather than a one-shot read.
 *
 * WHY JS AND NOT TWO CLASS SETS: the responsive rule this shell needs is not "hide a column" but
 * "the same panel is a grid column here and a floating sheet there, and its DEFAULT open state
 * differs between the two". A pure-CSS version would have to render the sidebar and the bench
 * TWICE -- once per regime -- which would put two `[data-testid="sidebar"]`/`[data-bench]` nodes
 * in the DOM and break every Playwright locator that assumes one (Constraint 23 mechanism 3).
 * One render, placed by a measured breakpoint, is the honest shape.
 *
 * `useSyncExternalStore` is the sanctioned way to read a live external value during render (the
 * same escape hatch `ui/Sidebar.tsx`'s own `useNowMs` uses for the clock) -- and `matchMedia`'s
 * `change` event is a genuine external store, so this needs no timer of its own
 * (`scripts/check_boundaries.py` confines `setTimeout`/`setInterval` to `runtime/`; nothing here
 * schedules anything). */
function useMediaQuery(query: string): boolean {
  const subscribe = useCallback(
    (onStoreChange: () => void) => {
      const list = window.matchMedia(query);
      list.addEventListener("change", onStoreChange);
      return () => list.removeEventListener("change", onStoreChange);
    },
    [query],
  );
  return useSyncExternalStore(subscribe, () => window.matchMedia(query).matches, () => true);
}

/** A panel the shell floats over the page instead of seating in the grid -- the sidebar below
 * 720px, the bench below 1100px. One component for both, mirrored by `side`, so the scrim, the
 * dialog semantics and the close affordance cannot drift apart between them.
 *
 * The scrim is a plain `aria-hidden` div: a pointer can dismiss by clicking it, and a keyboard
 * dismisses with Escape (`App`'s own document listener) or by pressing the same toggle again --
 * so the click target is a convenience, never the only way out, and does not need to be a control
 * a screen reader announces. The sheet itself carries its own labelled close button for the same
 * reason: the plan's responsive behaviour has to work from the keyboard, not only from a mouse. */
function ShellSheet({
  side,
  label,
  onClose,
  children,
}: {
  readonly side: "left" | "right";
  readonly label: string;
  readonly onClose: () => void;
  readonly children: ReactNode;
}): ReactElement {
  return (
    <>
      {/* The page surface at 70 %, mixed through a token rather than a raw rgba -- no hex in TSX
          (`ui/README.md`), and it re-tints itself in the light twin for free. */}
      <div aria-hidden="true" onClick={onClose} className="fixed inset-0 z-30 bg-[color-mix(in_srgb,var(--surface-page)_70%,transparent)]" />
      <div
        role="dialog"
        aria-label={label}
        data-shell-sheet={side}
        className={
          "fixed inset-y-0 z-40 flex w-[280px] max-w-[85vw] flex-col bg-surface-page " + (side === "left" ? "left-0" : "right-0")
        }
      >
        <div className="flex items-center justify-between border-b border-rule px-3 py-2">
          <span className="font-label text-[10px] tracking-[0.14em] text-body uppercase">{label}</span>
          <button
            type="button"
            onClick={onClose}
            aria-label={`close ${label}`}
            // `font-label` for the glyph: the mono system stack needs no network fetch (T5's own
            // finding, `ui/StatusPopover.tsx`'s close button carries the same note).
            className="rounded-chip px-1.5 font-label text-body transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-strong"
          >
            ✕
          </button>
        </div>
        <div className="min-h-0 flex-1">{children}</div>
      </div>
    </>
  );
}

/** `view` defaults to `"transcript"` (Global Constraint 4's own honest default) so every
 * PRE-EXISTING call site -- and this file's own test, which asserts every `DATA_ATTRIBUTES`
 * value is present regardless of the view -- keeps working unchanged; `App`'s own render below
 * is the one caller that ever passes a real, possibly-`"trace"` value. */
export function dataAttributesFor(state: AppState, view: TraceView = "transcript"): Record<string, string> {
  return {
    [DATA_ATTRIBUTES.view]: view,
    [DATA_ATTRIBUTES.connection]: state.connection.type,
    [DATA_ATTRIBUTES.attempts]: String(attemptsOf(state.connection)),
    // Task 15's own status vocabulary -- "none" before any session is active, the same honest
    // default `DATA_ATTRIBUTES.echo`/`.approval` already use below.
    [DATA_ATTRIBUTES.sessionStatus]: state.entry.kind === "ready" ? sessionStatus(state) : "none",
    // F9 fix (design, adversarial review 2026-08-29): `turnIsRunning`, not the raw slot flag
    // `state.turn` -- a turn another connected client started must render "running" here too
    // (it is derived from the event stream's own `TurnStarted`/`TurnEnded`, not from whether
    // THIS tab happens to have its own `turn/submit` outstanding).
    [DATA_ATTRIBUTES.turn]: turnIsRunning(state) ? "running" : "idle",
    [DATA_ATTRIBUTES.echo]: echoAttribute(state.chat),
    // Task 13's own small necessary widening of this file (neither task's file list names
    // `ui/App.tsx`, but Constraint 23 mechanism 3 lists `data-approval` as one of the hooks
    // Playwright's auto-retrying assertions target, and this is the one place `dataAttributesFor`
    // lives -- the same shape as Task 9's `SupervisorDeps` widening). `"open"` once a request is
    // queued (front or merely behind another), the honest `"none"` otherwise.
    // SCOPED TO THE ACTIVE SESSION since 2026-09-21 (`approvalsForActiveSession`'s own doc, and
    // CLAUDE.md's concurrent-turns "what is owed" list): with N turns running, an approval raised
    // by a session this tab is NOT looking at must not report `"open"` for the one it IS looking
    // at -- `web/tests/e2e/concurrent-turns.spec.ts`'s second flow is the proof. `"open"` once a
    // request for THIS session is queued (front or merely behind another), the honest `"none"`
    // otherwise.
    [DATA_ATTRIBUTES.approval]: approvalsForActiveSession(state).length > 0 ? "open" : "none",
    [DATA_ATTRIBUTES.seqHigh]: String(state.seqHigh ?? 0),
  };
}

/** `TracePane`'s own data (observability.md §4.1, observability-plan.md Task 6), computed once
 * per render from state this shell already holds -- `benchDataFor`'s own shape
 * (`ui/bench/selectors.ts`), inlined here rather than split into a second selectors file since
 * this task's own file list names only `ui/App.tsx`/`ui/StatusBar.tsx`. `state.trace`'s type
 * (`TraceLog`) and `state.tokens`'s (`TraceTokenTotals`'s own shape) are both inferred straight
 * off `AppState` -- Constraint 14's `ui/` row: "`wire/` for TYPES only" extends by the same
 * reasoning to the ONE non-`wire/` type this needs, and this function needs no `projection/
 * trace` import of its own to get it, exactly the way `bench` above needs no `projection/chat`
 * import for `ChatItem`'s own type. `sessionLog` reads the export loop's own in-flight step off
 * `pendingIntent` directly (`runtime/reducer.ts`'s `awaiting_log_export`) -- `TracePane`'s own
 * `SessionLogState` has no other production source, and a failed page renders as an ordinary
 * chat notice instead (observability.md §4.7: "an ordinary notice, never a silent no-op"), so
 * `"error"` is never constructed here; it exists on `SessionLogState` for `TracePane`'s own
 * component-level testing only. */
function traceDataFor(state: AppState): { traceLog: AppState["trace"]; tokens: AppState["tokens"]; sessionLog: SessionLogState } {
  const sessionLog: SessionLogState =
    state.pendingIntent?.kind === "awaiting_log_export" ? { status: "busy", page: state.pendingIntent.page } : { status: "idle" };
  return { traceLog: state.trace, tokens: state.tokens, sessionLog };
}

/** The `key` React uses to mount/remount `<Transcript>` and `<TracePane>` per active session
 * (`middleBody`'s own doc: a fresh mount is what resets scroll position / local UI state on a
 * session switch). Regression fix (2026-09-04, trace.spec.ts/subagent.spec.ts): these two keys
 * MUST be distinct even though both are keyed off the same `sessionId` -- `key` uniqueness is
 * required among ALL siblings sharing a parent, regardless of element TYPE, and the two
 * components used to share the bare `sessionId ?? "no-session"` string verbatim. React's
 * existing-children map for reconciliation is keyed by `key` alone, so building it from
 * `[<Transcript key=K/>, <TracePane key=K/>]` let `TracePane`'s entry silently overwrite
 * `Transcript`'s; on the next render with a new shared key, `Transcript`'s old fiber was
 * reachable through neither reuse nor the deletion sweep, so it never unmounted -- a second,
 * permanently frozen `<section aria-label="transcript">` accumulated beside the fresh one every
 * time the session changed (`entry.kind` reaching `"ready"`, or `onWatchChild` switching to a
 * watched child). Exported so `App.test.ts` can assert the uniqueness directly, with no DOM
 * (Global Constraint 13: no jsdom at this layer) -- the one property that actually matters here,
 * since nothing about `middleBody`'s JSX itself is otherwise testable at layer 1. */
export function sessionKeysFor(sessionId: SessionId | null): { readonly transcript: string; readonly trace: string } {
  const suffix = sessionId ?? "no-session";
  return { transcript: `transcript-${suffix}`, trace: `trace-${suffix}` };
}

export interface AppProps {
  readonly store: Store;
}

/** Classifies one composer submission and carries out the non-wire halves itself (Task 15,
 * spec §6.4): `"ui"` never reaches the store at all -- opening a panel that is otherwise
 * always-visible (`sessions`, already the sidebar) or already reachable (`status`/`help`, the
 * two buttons `ui/StatusBar.tsx` renders) is presentation state, not application state a
 * layer-1 test over the wire needs to see. Every OTHER kind becomes exactly one `AppEvent`, so
 * `runtime/reducer.ts` stays the one place a chat item is ever pushed (Global Constraint 20). */
function dispatchCommand(parsed: ParsedCommand, store: Store, openPanel: (panel: "status" | "help") => void): void {
  switch (parsed.kind) {
    case "not_a_command":
      return; // unreachable from `handleSubmit` below -- kept exhaustive regardless.
    case "new":
      store.dispatch({ type: "new_session" });
      return;
    case "model":
      store.dispatch({ type: "switch_model", name: parsed.name });
      return;
    case "compact":
      store.dispatch({ type: "compact" });
      return;
    case "ui":
      // "sessions" (the always-visible sidebar) and "skills" (skills.md §10.2: the composer's
      // own `/` menu, already open the instant the draft starts with "/" -- `ui/Composer.tsx`)
      // are both presentation state this shell never owns a panel for; only `activePanel`'s own
      // two members reach `openPanel`.
      if (parsed.target !== "sessions" && parsed.target !== "skills") {
        openPanel(parsed.target);
      }
      return;
    case "skill":
      store.dispatch({ type: "submit_skill", name: parsed.name, arguments: parsed.arguments });
      return;
    case "dropped":
      store.dispatch({
        type: "command_rejected",
        text: `the /${parsed.name} command was dropped in this client (docs/design/web-client.md §6.4)`,
      });
      return;
    case "unknown":
      store.dispatch({ type: "command_rejected", text: `unknown command: ${parsed.raw}` });
      return;
  }
}

export function App({ store }: AppProps): ReactElement {
  const state = useStore(store);
  const entryNotice = entryNoticeFor(state.entry);
  const noComposerNotice = noComposerNoticeFor(state.connected, state.entry);
  // The takeover queue for the session ON SCREEN, never the flat global one
  // (`approvalsForActiveSession`'s own doc): session A's pending approval used to hide session
  // B's composer entirely the moment the human switched, because beside a takeover the composer
  // is GONE rather than disabled (this file's own Task 13 ruling, at the render site below).
  // A's request is still outstanding and still queued -- switching back brings its takeover
  // straight up, unanswered, exactly as it was.
  const activeApprovals = approvalsForActiveSession(state);
  const pending = activeApprovals[0];
  const [activePanel, setActivePanel] = useState<Panel | null>(null);
  // observability.md §4.1, observability-plan.md Task 6: the middle column's own second view --
  // "a boolean in `ui/App.tsx` beside `activePanel`" is the spec's own words. Presentation state,
  // not application state (the same footing `activePanel` itself already stands on): switching
  // tabs reads the same store both views already subscribe to and touches no `AppState` field.
  const [view, setView] = useState<TraceView>("transcript");
  // The lazy initializer reads `localStorage` once, on mount -- `main.tsx`'s own no-flash boot
  // already applied this same value to `<html>` before React rendered at all (Global Constraint
  // 13's DOM-before-paint requirement), so this is state for the Settings sheet to READ and
  // OFFER back, not the thing that first paints the theme.
  const [theme, setTheme] = useState<ThemeChoice>(() => loadTheme());

  // ui-product-pass.md U2 -- THE SHELL'S LAYOUT, in three values and no more.
  //
  // The two breakpoints say which REGIME the window is in; the two `*Shown` states say what the
  // human asked for WITHIN that regime, as `boolean | null` where `null` means "I have not asked,
  // use this regime's default". That third state is the whole reason a plain boolean will not do:
  // the default differs by regime (a column is open by default, a sheet is closed by default), so
  // a single `false` would either take the bench away from every wide window or open a sheet over
  // every narrow one on load. `?? regime` reads the default; an explicit toggle pins the other
  // answer and keeps it across a resize, which is the behaviour a person who deliberately
  // collapsed the bench expects.
  const benchRegimeIsColumn = useMediaQuery(`(min-width: ${BENCH_MIN_WIDTH_PX}px)`);
  const sidebarRegimeIsColumn = useMediaQuery(`(min-width: ${SIDEBAR_MIN_WIDTH_PX}px)`);
  const [benchShown, setBenchShown] = useState<boolean | null>(null);
  const [sidebarShown, setSidebarShown] = useState<boolean | null>(null);
  const benchOpen = benchShown ?? benchRegimeIsColumn;
  const sidebarOpen = sidebarShown ?? sidebarRegimeIsColumn;
  // Seated in the grid, or floated over the page: a panel is a COLUMN only when its regime says
  // so AND it is open. Below the breakpoint the same panel, same component, same `data-*` hooks,
  // becomes a `ShellSheet`.
  const benchIsColumn = benchOpen && benchRegimeIsColumn;
  const sidebarIsColumn = sidebarOpen && sidebarRegimeIsColumn;
  const benchIsSheet = benchOpen && !benchRegimeIsColumn;
  const sidebarIsSheet = sidebarOpen && !sidebarRegimeIsColumn;
  const anySheetOpen = benchIsSheet || sidebarIsSheet;

  // Escape closes whichever overlay is open -- the three panels (status/help/settings, which
  // share `activePanel`) and, once none of those is open, the two responsive sheets. ONE
  // document-level listener for all five, attached only while something is open, mirroring
  // `ui/ModelChip.tsx`'s own documented reasoning for why this is a `keydown` listener on
  // `document` rather than a per-element one. It is a BUBBLE-phase listener on purpose: both
  // `ui/ApprovalTakeover.tsx` and `ui/ModelChip.tsx` register CAPTURE-phase Escape handlers that
  // `stopPropagation`, so an armed approval or an open model menu still answers Escape first and
  // this listener never sees that key -- the ordering `session.rs:86-94` fixes for the TUI,
  // preserved here by phase rather than by a priority list.
  useEffect(() => {
    if (activePanel === null && !anySheetOpen) {
      return undefined;
    }
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key !== "Escape") {
        return;
      }
      if (activePanel !== null) {
        setActivePanel(null);
        return;
      }
      // Only the sheets -- never a seated column, which Escape has no business collapsing.
      if (benchIsSheet) {
        setBenchShown(null);
      }
      if (sidebarIsSheet) {
        setSidebarShown(null);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [activePanel, anySheetOpen, benchIsSheet, sidebarIsSheet]);

  /** Records a show/hide the human actually asked for -- storing `null` (unpinned) whenever the
   * answer they picked is already this regime's own default. That normalisation is what keeps a
   * dismissed SHEET from silently collapsing the COLUMN the same panel becomes at a wider window:
   * closing a sheet lands on `null`, which reads as "open" again the moment the grid has room,
   * while deliberately collapsing a column at a wide width stores a real `false` and survives. */
  function preferPanel(set: (next: boolean | null) => void, next: boolean, regimeDefault: boolean): void {
    set(next === regimeDefault ? null : next);
  }

  /** The Settings sheet's own theme row: updates the local (for re-render), the DOM attribute
   * (immediate effect, no reload), and the persisted value (survives a reload) -- in that order,
   * matching `theme.ts`'s own "state machine, then thin wrappers" split. */
  function handleThemeChange(choice: ThemeChoice): void {
    setTheme(choice);
    applyTheme(choice);
    saveTheme(choice);
  }

  const activeId = state.entry.kind === "ready" ? state.entry.summary.id : null;
  const activeStatus = sessionStatus(state);
  // concurrent-turns-plan.md Task 11's roster: the reduced any-session status every OTHER
  // sidebar row can honestly show, closed over `state` here rather than passed as `state` itself
  // (`ui/Sidebar.tsx` never touches `AppState`, per Global Constraint 14's `ui/` row).
  const rowStatusFor = (id: SessionId): "working" | "monitoring" | null => sessionStatusFor(state, id);
  // T5 (ui-redesign-plan.md T2 handoff): the mockups' header title -- the active session's cwd
  // basename, handed to `StatusBar` as presentation-only text (no application-state meaning).
  const activeSessionName = state.sessions.find((session) => session.id === activeId)?.cwd.split("/").filter(Boolean).at(-1) ?? null;
  const sidebar = sidebarHandlers(store);
  const modelChip = modelChipHandlers(store);
  // `ui/ModelChip.tsx`'s own gate (Constraint 2): an empty roster here renders no chip at all --
  // the only `entry.kind` a non-empty roster is ever attached to is `"ready"` (`runtime/entry.ts`'s
  // `start()` refuses an unserved `Models` capability, or an empty `models/list` reply, before
  // `entry.kind` can become `"ready"` at all), so this mirrors `imageContext`'s own pattern just
  // above: the one place that reads `AppState.entry` directly, handing `Composer` an already-
  // narrowed prop instead of a raw `EntryState` (Constraint 14).
  const models = state.entry.kind === "ready" ? state.entry.models : [];
  const currentModelName = state.entry.kind === "ready" ? state.entry.summary.model : "";
  // gui.md §8 item 7 (batch G2): `ui/Transcript.tsx` never imports `Connected`/`Capabilities`/
  // `AppState.blobObjectUrls` itself (Constraint 14) -- this is the one place that reads both
  // and hands the component a narrow, already-decided context instead.
  const imageContext: ImageRenderContext = {
    served: blobsServed(state.connected),
    getObjectUrl: (hash: BlobHash) => state.blobObjectUrls.get(hash),
  };
  // The pre-send preview strip's own precomputed state (the 2026-09-04 drag-and-drop/file-picker
  // batch): the same "`ui/App.tsx` narrows it, `ui/Composer.tsx` renders it" split `imageContext`
  // just above already uses (Constraint 14) -- `ui/attachment.ts`'s `attachmentStripStateFor` is
  // the pure decision, this is its one call site. `imageContext` itself is reused verbatim for
  // the strip's own thumbnail, rather than a second `ImageRenderContext` built just for it.
  const attachment = attachmentStripStateFor(state);
  // Task 12's own precomputed context (diffs.md §6.1 item 3): `ui/Transcript.tsx`/
  // `ui/DiffPanel.tsx` never import `AppState.diffs` or a session id themselves (Constraint 14)
  // -- this is the one place that reads both and hands the component the narrow lookup/dispatch
  // shape it actually needs. `activeId === null` (no ready session) makes both members honest
  // no-ops rather than throwing, the same defensive shape `imageContext.getObjectUrl` already
  // has for a hash that has not resolved.
  const diffContext: DiffRenderContext = {
    diffFor: (turn) => (activeId !== null ? state.diffs.get(diffKey(activeId, turn)) : undefined),
    onFetchDiff: (turn) => {
      if (activeId !== null) {
        store.dispatch({ type: "fetch_turn_diff", session: activeId, turn });
      }
    },
  };
  // subagents-plan.md Task 10 (subagents.md §10.1 item 3): the child card's "watch" control --
  // the IDENTICAL `switch_session` `AppEvent` `sidebarHandlers`' own `onSwitch` dispatches just
  // above (`Sidebar.tsx`'s `sidebarHandlers`), reused rather than reinvented: a child session is
  // a real session (`SessionStore`, same file, §3's ruling), so switching to it is not a
  // different operation from switching to any other row in the sidebar -- `switchSession`'s own
  // unsubscribe -> `session/resume` -> `stream/subscribe` chain (`runtime/reducer.ts`) needs no
  // new `PendingIntent` for this, and `ui/Transcript.tsx` needs no change at all to render
  // whatever session ends up active.
  const onWatchChild = (session: SessionId) => store.dispatch({ type: "switch_session", target: session });

  function decide(decision: ApprovalDecision): void {
    store.dispatch({ type: "approval_decide", decision });
  }

  /** Returns whether `text` was actually accepted (coordinator addendum item 11, batch W8) --
   * `ui/Composer.tsx`'s own signal for whether to clear the draft. A slash command always
   * clears (unaffected by this fix: a command is never "queued" or "refused" in the
   * submit_turn sense -- it either dispatches once or is rejected as unknown/dropped, and
   * either way there is nothing left for the human to usefully resubmit verbatim). A plain
   * message dispatches `submit_turn` and then reads `state.chat` -- mutated IN PLACE by the
   * reducer (the module doc on `AppState.chat`: "the object identity changes only via a fresh
   * ChatLog"), so checking it immediately after the synchronous `dispatch` call above sees
   * the reducer's own decision for exactly this text, with no extra store API needed. */
  function handleSubmit(text: string): boolean {
    // skills.md §10.1 (skills-plan.md Task 16): `resolveSlashLine`, not bare `parseCommand` --
    // the `/name` sugar needs the live `skill/list` catalog (`state.skills?.listed`, `null`
    // before the composer's own `/` menu has ever opened this session, in which case the sugar
    // simply has no names to match yet -- every OTHER classification is unaffected, since
    // built-in verbs are resolved unconditionally regardless of the catalog, this function's own
    // `builtins`-first ordering).
    const knownSkills = state.skills?.listed.map((s) => s.name) ?? [];
    const parsed = resolveSlashLine(text, BUILTIN_SLASH_VERBS, knownSkills);
    if (parsed.kind === "not_a_command") {
      store.dispatch({ type: "submit_turn", text });
      // UI fix-up (2026-09-03, items 1+2): a submit deferred into `queuedBeforeReady` (the
      // session not ready yet, or ready but not yet caught up to its own backlog) pushes no
      // pending echo -- `tailIsPendingEcho` alone would read this as refused and leave the
      // draft sitting in the box even though the line WAS accepted, just not sendable yet. This
      // reads the reducer's own fresh decision (`store.getSnapshot()`, not the stale `state`
      // this closure captured before the dispatch above) rather than adding a second signal
      // `ui/Composer.tsx` would have to know about.
      return state.chat.tailIsPendingEcho(text) || store.getSnapshot().queuedBeforeReady === text;
    }
    dispatchCommand(parsed, store, (panel) => setActivePanel(panel));
    return true;
  }

  // Maintainer ruling (2026-08-30): the composer is ALWAYS visible from cold load, whether or
  // not a model/provider/session exists -- superseding the prior behavior where `entryNotice`
  // being non-null (the three TERMINAL entry states, `no_workspace`/`no_provider`/`failed`)
  // rendered `EmptyState` INSTEAD of this component. Built once, shared by both branches of the
  // `entryNotice` split below: `running`/`canStop`/`turnRunningSince` all read `false`/`null` in
  // practice here (no session exists, so `submit_turn`'s own guard in `runtime/reducer.ts` never
  // lets `turn` leave `"idle"`), but this reuses the SAME selectors the ready branch always used
  // rather than hand-rolling a second "known idle" shape -- one composer construction, not two
  // slightly different ones. `models`/`currentModelName` are already `[]`/`""` above whenever
  // `entry.kind !== "ready"` (Constraint 2's own row this file's own comment already explains),
  // so `ModelChip` renders nothing for exactly the "model chip hidden since roster empty" half
  // of the ruling with no extra branching needed here.
  // ui-product-pass.md U4: the bench's own data, computed ONCE per render from state this shell
  // already holds -- `benchDataFor` is pure and issues nothing (`ui/bench/selectors.ts`).
  const bench = benchDataFor(state);

  // ui-product-pass.md U2 (Signature item 2): everything the composer's heat gauge reads, decided
  // HERE because this is the one component that holds `AppState` (Constraint 14) -- `ui/heat.ts`
  // turns it into a state, `ui/Composer.tsx` draws it, and neither of those files ever touches the
  // store. Each of the three inputs is threaded as a real value rather than hard-coded downstream
  // so that this is the ONE file that changes when a new fact reaches the client:
  //
  //   - `bodyBudget` -- the configured context window. IS on the wire now (ctx-window-plan.md
  //     Tasks 1-3, PROTOCOL_VERSION 17->18): `SessionSummary.context_window: number | null`
  //     (`wire/generated/SessionSummary.ts`), threaded onto `AppState.entry.summary` and
  //     `AppState.sessions[i]` for free since both are typed straight off that generated type.
  //     `null` is the ordinary answer for a discovered model with no known window, not a
  //     degraded or not-yet-loaded value -- so the gauge still reads `unknown` ("no window") for
  //     those sessions, honestly, rather than guessing a default.
  //   - `bodyTokens` -- how much the live context body currently holds. `AppState.tokens` is NOT
  //     this number and must not be passed as it: the reducer folds every `MetricSample::Tokens`
  //     into a running SESSION TOTAL (`input += input + cache_read + cache_write`), which after a
  //     few turns exceeds any window several times over and would peg the bar permanently hot the
  //     day a budget arrived. `AppState.latestTokens` (added alongside this change,
  //     `runtime/reducer.ts`) closes that gap: it holds only the NEWEST sample, gated to the
  //     active session, reset on switch -- see that field's own doc. Below, `bodyTokens` sums its
  //     `input + cache_read + cache_write`: every token the model actually processed to serve the
  //     latest request, cache hits included, since a cached token still occupies the window even
  //     though the provider bills/reports it separately from fresh `input`.
  //
  //     THIS IS NOT the same quantity as `crates/core/src/compaction.rs`'s own `body_tokens`
  //     (`readiness()`, checked by grepping `core` for `body_tokens` before writing this): core
  //     computes `latest_input - preamble_tokens`, where `latest_input` is `MetricSample::Tokens`'
  //     bare `input` field ALONE -- Anthropic's wire `input_tokens` already excludes
  //     `cache_creation_input_tokens`/`cache_read_input_tokens` (`crates/providers/src/wire/
  //     anthropic.rs`), so core's own number never included the cache terms this sum adds -- and
  //     it then subtracts the session's frozen preamble cost, a fact this client has no wire field
  //     for (there is no client-visible `TokenHistory.preamble_tokens` equivalent). So the sum
  //     below is this client's own honest proxy for "how full the body is," not a bit-identical
  //     mirror of the server's compaction trigger: it runs a bit HOT relative to core's number
  //     (it counts the preamble's own tokens and every cache token core nets out), never cold --
  //     so the gauge goes hot AT OR BEFORE core's real trigger, never after: it can startle early,
  //     it cannot give false comfort. Named follow-up, explicitly out of scope here
  //     (ctx-window-plan.md §(b)): add a `firstTokens` companion to `AppState.latestTokens`
  //     (captured once per session, never overwritten, same reset-on-switch discipline) and swap
  //     `bodyTokens` to `latestTokens.input - firstTokens.input`, moving this proxy from "honest,
  //     documented hot bias" to bit-parity with core's own `body_tokens` arithmetic -- zero wire
  //     cost, a `runtime/reducer.ts` + `App.tsx` change only.
  //
  // `justCompacted` is real and computable today: the chat projection's newest item being a
  // `compacted` row is exactly "a compaction is the most recent thing that happened".
  const chatItems = state.chat.items();
  // observability.md §4.1: "the pane below it renders `Transcript` or `TracePane`. Nothing else
  // in the shell branches" -- computed once, here, and reused at both places `<Transcript>` used
  // to render alone (the terminal-entry-state branch and the ordinary one below), so the two can
  // never drift into rendering different things for the same `view`. Keyed by the active session
  // exactly like `Transcript` already is, for the identical reason: `TracePane` holds its own
  // session-scoped local UI state (search text, the selected span/row) that must not survive a
  // session switch any more than `Transcript`'s own scroll position does.
  //
  // Fix pass (observability.md §4.1, the view-switch defect): BOTH components stay mounted here,
  // always -- never a `view === "trace" ? <TracePane/> : <Transcript/>` ternary, which swaps one
  // component TYPE for another at the same JSX slot and forces React to unmount the whole
  // outgoing subtree regardless of any `key` (React only uses `key` to disambiguate SIBLINGS of
  // the SAME type). That unmount was the defect: `Transcript`'s own arrival effect resets to the
  // live edge on every fresh mount, so a reader who had scrolled up got yanked back down by the
  // mere act of switching tabs and switching back. The inactive one's own root carries the DOM
  // `hidden` attribute (never `display:none` inline, never conditional rendering -- both
  // component's own `hidden` prop doc has the reasoning) so its scroll position, follow-live
  // state and (for `TracePane`) search/selection all survive untouched underneath.
  //
  // BUG FIX (2026-09-04, both e2e specs that render this pane): `key` uniqueness is required
  // among ALL siblings of one parent, REGARDLESS of type -- the comment two paragraphs up got
  // this backwards, and both keys below literally read `activeId ?? "no-session"`, so
  // `Transcript` and `TracePane` collided on the exact same key string. React's own duplicate-
  // key warning is dev-only and never fired in the production e2e build; the real defect it
  // would have caught is that `reconcileChildren`'s existing-children map is keyed by `key`
  // ALONE, so building it (`<Transcript key=K/>` then `<TracePane key=K/>`, in that order)
  // overwrites `Transcript`'s map entry with `TracePane`'s. On the next render with a NEW shared
  // key (a session going `ready`, or `onWatchChild` switching to a watched child session), the
  // OLD `Transcript` fiber is no longer reachable through the map at all -- neither reused NOR
  // scheduled for deletion -- so it never unmounts: a second, permanently frozen `<section
  // aria-label="transcript">` (never `hidden`, since it belongs to no live render pass) piles up
  // beside the fresh one. `TracePane`'s old fiber, the one the map DID retain, gets replaced
  // correctly, which is why only `Transcript` ever duplicated. Two distinct key NAMESPACES (a
  // `transcript-`/`trace-` prefix ahead of the same session id) is the fix -- not a structural
  // change, since each component's own remount-per-session behavior (this comment's own
  // paragraph above) only ever needed ITS key to change when the session did, never to match its
  // sibling's.
  const trace = traceDataFor(state);
  const middleKeys = sessionKeysFor(activeId);
  const middleBody = (
    <>
      <Transcript
        key={middleKeys.transcript}
        items={chatItems}
        imageContext={imageContext}
        diffContext={diffContext}
        onWatch={onWatchChild}
        hidden={view !== "transcript"}
      />
      <TracePane
        key={middleKeys.trace}
        traceLog={trace.traceLog}
        tokens={trace.tokens}
        sessionLog={trace.sessionLog}
        onExportSessionLog={() => store.dispatch({ type: "export_session_log" })}
        hidden={view !== "trace"}
      />
    </>
  );
  const latestTokens = state.latestTokens;
  const heat = {
    bodyTokens: latestTokens === null ? null : latestTokens.input + latestTokens.cache_read + latestTokens.cache_write,
    bodyBudget: state.entry.kind === "ready" ? state.entry.summary.context_window : null,
    justCompacted: chatItems.at(-1)?.kind === "compacted",
    sessionTokens: state.tokens,
  };

  const composer = (
    <>
      {/* `TodoPanel` no longer mounts here: ui-product-pass.md U4 moves it into the bench as the
          PLAN panel (`ui/BenchPanel.tsx`), which is the right-hand column todo-plan.md Task 7's
          own placement note said did not exist yet. Same component, same auto-hide, same hooks
          -- one mount, in its new home. */}
      <Composer
        running={turnIsRunning(state)}
        canStop={canStopButton(state)}
        turnRunningSince={activeTurnRunningSince(state)}
        onSubmit={handleSubmit}
        onInterrupt={() => store.dispatch({ type: "interrupt_turn" })}
        onAttachImage={(image) => store.dispatch({ type: "paste_image", ...image })}
        attachment={attachment}
        imageContext={imageContext}
        onRemoveAttachment={(localId) => store.dispatch({ type: "discard_pending_attachment", localId })}
        models={models}
        currentModelName={currentModelName}
        onSwitchModel={modelChip.onSwitchModel}
        mode={state.mode}
        modePendingTo={state.modePendingTo}
        modeChipDisabled={isOrdinarySlotBusy(state)}
        onToggleMode={() => store.dispatch({ type: "set_mode" })}
        skillsCatalog={state.skills}
        onOpenSkillMenu={() => store.dispatch({ type: "open_skill_menu" })}
        heat={heat}
      />
    </>
  );

  // The three columns' own grid track list, built here rather than as a Tailwind class because
  // Tailwind v4 detects utilities by SCANNING SOURCE TEXT -- a class name assembled at runtime is
  // a class name it never emits, so a `grid-cols-[...]` built from these booleans would silently
  // produce no CSS at all. An inline `style` is the correct mechanism for a value this genuinely
  // dynamic (the same reason `ui/ApprovalTakeover.tsx` keeps `ARGUMENT_BLOCK_STYLE` inline), and
  // it carries no colour, so the no-raw-hex rule is untouched.
  const gridTemplateColumns = [sidebarIsColumn ? SIDEBAR_COLUMN : null, "minmax(0, 1fr)", benchIsColumn ? BENCH_COLUMN : null]
    .filter((track) => track !== null)
    .join(" ");
  // gui.md §8 item 8's UI half: `hiddenShown` is a derived read of `AppState.sessionListFilter`
  // (not a `sidebarHandlers` callback -- it names no dispatch), so it is passed here directly
  // rather than folded into that helper's own `Pick<SidebarProps, ...>` return.
  const sidebar_ = (
    <Sidebar
      sessions={state.sessions}
      activeId={activeId}
      activeStatus={activeStatus}
      rowStatusFor={rowStatusFor}
      hiddenShown={state.sessionListFilter !== "exclude"}
      {...sidebar}
    />
  );
  const bench_ = <BenchPanel {...bench} diffContext={diffContext} onWatchChild={onWatchChild} />;

  return (
    // THE SHELL (ui-product-pass.md's Layout section): a fixed-height column -- banners on top --
    // over the plan's three-column grid, `sessions | transcript | bench`. `min-h-0` on every flex
    // ancestor down to the scrolling transcript is load-bearing: without it a flex child's default
    // `min-height: auto` refuses to shrink below its content and the whole page scrolls instead of
    // just the transcript pane (Chromium's own flexbox default, not a Tailwind quirk). The grid's
    // `minmax(0, 1fr)` middle track is the same fix one axis over -- see {@link SIDEBAR_COLUMN}.
    //
    // RESPONSIVE, per the plan: below 1100px the bench leaves the grid and becomes a drawer the
    // status bar's `Bench` toggle opens; below 720px the sidebar does the same as a left sheet.
    // Both are ONE render of ONE component moved between two placements, never a second copy
    // (`useMediaQuery`'s own doc), so every `data-*` hook stays unique on the page at every width.
    <div {...dataAttributesFor(state, view)} className="flex h-dvh flex-col bg-surface-page font-body text-body">
      <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
      <BuildStampBanner stale={state.buildStampStale} />
      <div className="grid min-h-0 flex-1" style={{ gridTemplateColumns }}>
        {sidebarIsColumn ? <div className="min-h-0 min-w-0">{sidebar_}</div> : null}
        {/* The middle column stacks the status bar over the scrolling workbench, so the status
            bar itself never scrolls with the transcript beneath it. */}
        <div className="flex min-h-0 min-w-0 flex-col">
          <StatusBar
            status={activeId !== null ? activeStatus : null}
            sessionName={activeId !== null ? activeSessionName : null}
            onOpenStatus={() => setActivePanel("status")}
            onOpenHelp={() => setActivePanel("help")}
            onOpenSettings={() => setActivePanel("settings")}
            benchOpen={benchOpen}
            onToggleBench={() => preferPanel(setBenchShown, !benchOpen, benchRegimeIsColumn)}
            // Only where the sidebar is NOT already a column: at wide widths the sessions ledger
            // is on screen and there is nothing for a button to open (spec §6.4's own ruling that
            // `/sessions` "becomes the sidebar" rather than a control).
            onOpenSessions={sidebarRegimeIsColumn ? undefined : () => preferPanel(setSidebarShown, !sidebarOpen, sidebarRegimeIsColumn)}
            view={view}
            onSelectView={setView}
          />
          {activePanel === "status" ? <StatusPopover connected={state.connected} onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "help" ? <ShortcutSheet onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "settings" ? (
            <SettingsSheet theme={theme} onThemeChange={handleThemeChange} onClose={() => setActivePanel(null)} />
          ) : null}
          {entryNotice !== null ? (
            // Maintainer ruling (2026-08-30), superseding the prior "EmptyState INSTEAD of the
            // composer" behavior for these three TERMINAL entry states (`no_workspace`/
            // `no_provider`/`failed`, the only ones `entryNoticeFor` renders a sentence for --
            // `idle`/`awaiting_*` fall to the OTHER branch below, unaffected by this ruling,
            // exactly as before). The notice's own wording is untouched (pinned by
            // `runtime/entry.test.ts`) and stays visible in the transcript area, ABOVE the
            // composer; `Transcript` renders alongside it so the honest `notice` chat item a
            // refused submit pushes (`runtime/reducer.ts`'s own `submit_turn` branch for
            // `entry.kind !== "ready"`) has somewhere to land instead of vanishing into a state
            // nothing ever reads. No `ApprovalTakeover` branch here: an approval cannot exist
            // without a session, and none of these three states has one.
            <>
              <EmptyState
                notice={entryNotice}
                compact
                // Fix 2b: "Check again" only for `no_provider` -- `no_workspace`/`failed` have
                // no daemon-side re-probe to retry (`runtime/reducer.ts`'s own `retry_entry`
                // doc). Reuses the T16 reconnect-restart path, not a new sequence.
                onCheckAgain={state.entry.kind === "no_provider" ? () => store.dispatch({ type: "retry_entry" }) : undefined}
              />
              {/* `middleBody` (observability.md §4.1, observability-plan.md Task 6): `Transcript`
                  AND `TracePane`, both always mounted (fix pass: never a type-swapping ternary --
                  see `middleBody`'s own doc above), each keyed by the active session for the
                  identical reason `Transcript`'s own key comment states -- see that component's
                  doc for the scroll-position/local-UI-state reasoning this key line shares with
                  it. Which one is on screen is decided by the `hidden` prop each carries, not by
                  which one is rendered. */}
              {middleBody}
              {composer}
            </>
          ) : (
            <>
              {middleBody}
              {pending !== undefined ? (
                // Task 13's ruling: the composer is not disabled beside a takeover, it is GONE --
                // this branch is the whole enforcement of that; `Composer` is never mounted
                // alongside `ApprovalTakeover`.
                <ApprovalTakeover pending={pending} queuedCount={activeApprovals.length - 1} onDecide={decide} />
              ) : noComposerNotice !== null ? (
                // Out of this ruling's scope (the maintainer's own fence): `TurnExecution`
                // unserved still renders `EmptyState` INSTEAD of the composer, unchanged.
                <EmptyState notice={noComposerNotice} />
              ) : (
                composer
              )}
            </>
          )}
        </div>
        {/* The bench, third column of the plan's shell (ui-product-pass.md U4 built its panels;
            U2 seats them). It renders AFTER the transcript column in DOM order deliberately: the
            Changes panel mounts the same `ui/DiffPanel.tsx` the transcript does, and
            `tests/e2e/diff.spec.ts` scopes its assertions to the FIRST
            `[data-chat-kind="workspace_snapshotted"]`, which stays the transcript's own row. */}
        {benchIsColumn ? <div className="min-h-0 min-w-0">{bench_}</div> : null}
      </div>
      {/* The two responsive placements. Rendered outside the grid, as fixed overlays, so opening
          one re-flows nothing -- a sheet appearing must not reshape the transcript underneath it. */}
      {sidebarIsSheet ? (
        <ShellSheet side="left" label="Sessions" onClose={() => setSidebarShown(null)}>
          {sidebar_}
        </ShellSheet>
      ) : null}
      {benchIsSheet ? (
        <ShellSheet side="right" label="Bench" onClose={() => setBenchShown(null)}>
          {bench_}
        </ShellSheet>
      ) : null}
    </div>
  );
}
