// The shell: the header strip (`ui/Header.tsx`) with the connection banners under it, the
// `data-*` root (`constants.ts`'s `DATA_ATTRIBUTES`, spec §10.3 mechanism 3), and the chat-first
// entry sequence's own screen, the transcript, and the composer -- REPLACED by the approval
// takeover while a request is pending (Task 13's own ruling, spec §7.1). No gate screen, no
// cwd/model prompt (spec §6.1 as amended by gui.md §7.6): the app loads straight into a
// conversation, or into one of the honest-empty notices `runtime/entry.ts`/`runtime/reducer.ts`
// compute -- never a picker.
//
// The macOS-native restyle (docs/plans/ui-mac-native-plan.md, T3) made the shell two columns and
// an optional third -- `sidebar | main | [bench]` -- with the bench CLOSED until asked for, and
// retired the status bar: the header carries the title, the connection and the two toggles, and
// Transcript/Trace/Status/Keyboard shortcuts/Settings live in its ⋯ menu (`ui/Menu.tsx`).
//
// `dataAttributesFor` stays a pure function of `AppState`, split out so it can be asserted on
// directly with no DOM (the coordinator's Batch W3 addendum #7); so are the layout and prop
// helpers below (`shellLayoutFor`, `panelPreference`, `gridTemplateColumnsFor`,
// `activeSummaryOf`, `childSessionIdsOf`, `dialectForModel`). `App`'s own render is Playwright's
// territory (`web/tests/e2e/entry.spec.ts`, `chat.spec.ts`, `approvals.spec.ts`,
// `steering.spec.ts`).
import type { ReactElement, ReactNode } from "react";
import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, ChatItem, ChildInfo, ParsedCommand, Store } from "../runtime/store";
import {
  approvalsForActiveSession,
  attemptsOf,
  awaitingHuman,
  awaitingQuestion,
  BUILTIN_SLASH_VERBS,
  blobsServed,
  canStopButton,
  diffKey,
  echoAttribute,
  entryNoticeFor,
  forkRunning,
  isOrdinarySlotBusy,
  mcpServersBusy,
  noComposerNoticeFor,
  questionsForActiveSession,
  rememberedApprovalsBusy,
  resolveSlashLine,
  restoreBusy,
  sanitize,
  sessionStatus,
  sessionStatusFor,
  sessionTurnState,
  thinkingViewFor,
  sessionCaughtUpToReady,
  turnIsRunning,
  webSearchKeyBusy,
} from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import { LiveReview } from "./LiveReview";
import { ApprovalTakeover, isEditableTarget } from "./ApprovalTakeover";
import { attachmentStripStateFor } from "./attachment";
import { BenchPanel } from "./BenchPanel";
import { benchDataFor } from "./bench/selectors";
import { BuildStampBanner } from "./BuildStampBanner";
import { MODE_GUIDE, SessionHeading, SessionStart } from "./SessionStart";
import { createDraftStore, DraftComposer, type DraftStore } from "./Composer";
import { GoalBar } from "./GoalBar";
import { ConnectionBanner } from "./ConnectionBanner";
import { EmptyState } from "./EmptyState";
import { Header } from "./Header";
import { ICON_SIZE, ICON_STROKE, IconClose } from "./icons";
import { headerCopyFor } from "./menuModel";
import type { MenuPanel, TraceView } from "./menuModel";
import { providerForRequest, TurnElapsed } from "./ModelActivity";
import { canWarm, ModelChip, modelChipHandlers } from "./ModelChip";
import type { ProjectMenuPoint } from "./ProjectButton";
import { projectName } from "./projectName";
import { QuestionTakeover } from "./QuestionTakeover";
import { RestoreBanner } from "./RestoreBanner";
import { capturedRoots, forkDividerText, forkSessionAction, rewindScopeLine } from "./rewindModel";
import { RewindDialog } from "./RewindDialog";
import { SettingsSheet } from "./SettingsSheet";
import { ShortcutSheet } from "./ShortcutSheet";
import { Sidebar, sidebarHandlers } from "./Sidebar";
import { forkedFromName } from "./sessionCard";
import { StatusPopover } from "./StatusPopover";
import { applyTheme, loadTheme, saveTheme } from "./theme";
import type { TeamRunView } from "../wire/generated/TeamRunView";
import type { TeamAccess } from "../wire/generated/TeamAccess";
import type { TeamMode } from "../wire/generated/TeamMode";
import type { ThemeChoice } from "./theme";
import { ThinkingChip } from "./ThinkingChip";
import { loadEffort, saveEffort } from "./thinkingModel";
import { TracePane } from "./TracePane";
import type { SessionLogState } from "./TracePane";
import { Transcript } from "./Transcript";
import type { DiffRenderContext, ForkMark, ImageRenderContext, MessageActionsContext } from "./Transcript";
import { useStore } from "./useStore";

/** The three overlay panels this shell can show, one at a time (mutually exclusive: opening any
 * one closes whichever other was open). Replaces the previous pair of independent `useState`
 * booleans (`statusOpen`/`helpOpen`) now that a third panel exists -- two independent flags
 * cannot express "at most one," three would only make that worse. The ⋯ menu
 * (`ui/menuModel.ts`) is what asks to open them, so it names the same union. */
type Panel = MenuPanel;

/** Where the bench stops being a column and becomes a sheet.
 *
 * PROVENANCE: docs/plans/ui-mac-native-plan.md's Layout section ("The inspector is 360px and only
 * present when toggled") plus T3's brief ("the bench stays column-capable at >= 1100px"). The
 * 1100 itself is carried over unchanged from ui-product-pass.md's Layout ("below **1100px** the
 * bench collapses into a toggle") -- not a device width and not a measured breakpoint. Named here
 * rather than written as a Tailwind `min-[1100px]:` variant because this shell decides the layout
 * in ONE place (see {@link useMediaQuery}'s own doc for why the grid is driven from JS rather
 * than from two parallel class sets). */
const BENCH_MIN_WIDTH_PX = 1100;

/** Where the sidebar stops being a column and becomes a sheet.
 *
 * PROVENANCE: docs/plans/ui-mac-native-plan.md's Layout section ("Below 900px the sidebar becomes
 * an overlay sheet; reuse `ShellSheet`"). It was 720 under ui-product-pass.md; the plan raises it
 * to 900 without a stated reason -- a plan number, not a measured breakpoint. */
const SIDEBAR_MIN_WIDTH_PX = 900;

/** The plan's own column widths, in the grid's own units. `minmax(0, 1fr)` for the transcript --
 * NOT a bare `1fr` -- because a grid track's default `min-width: auto` refuses to shrink below
 * its content, which is the grid-layout twin of the `min-h-0` note this file's shell comment
 * already carries for flexbox: without it a long unbroken line in the transcript widens the whole
 * page instead of scrolling inside its own column.
 *
 * Keep the navigation list readable at 900px and leave room for code at larger widths. */
const SIDEBAR_COLUMN = "clamp(240px, 20vw, 280px)";
const BENCH_COLUMN = "332px";

/** Whether the bench is open when the human has not asked either way: never -- in a wide window
 * as much as a narrow one. The bench is a hidden inspector now (ui-mac-native-plan.md decision
 * 2: "closed by default and toggled by one header icon"); it used to default to open wherever it
 * fitted as a column.
 *
 * PROVENANCE: that decision, verbatim. The sidebar has no such constant: its default is its
 * regime (a column is open by default, a sheet is closed), which is why `shellLayoutFor` reads it
 * off the media query. */
const BENCH_DEFAULT_OPEN = false;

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
 * 900px, the bench below 1100px. One component for both, mirrored by `side`, so the scrim, the
 * dialog semantics and the close affordance cannot drift apart between them. It wears the same
 * surface and the same hairline its column twin does (`bg-surface-sidebar` + `border-r` for the
 * sidebar, `bg-surface-page` + `border-l` for the bench) and the same width, so a panel designed
 * for its column reads the same as a sheet.
 *
 * The scrim is a plain `aria-hidden` div: a pointer can dismiss by clicking it, and a keyboard
 * dismisses with Escape (`App`'s own window-capture listener) or by pressing the same toggle again --
 * so the click target is a convenience, never the only way out, and does not need to be a control
 * a screen reader announces. The sheet itself carries its own labelled close button for the same
 * reason: the plan's responsive behaviour has to work from the keyboard, not only from a mouse.
 *
 * `no-drag` on both: the header strip under them is a window-drag region, and Chromium computes
 * drag regions from geometry, not stacking order -- without the carve-out a click on the scrim
 * over that strip would start a window drag instead of dismissing the sheet.
 *
 * THE LEFT SHEET'S HEADER sits where the window's title bar is, so under the Electron shell's
 * hidden-inset title bar the traffic lights sit on top of it (adversarial review B, 2026-10-01: the
 * "Sessions" label and its close button were drawn under them). It therefore does what the sidebar's
 * own top strip does (`ui/Sidebar.tsx`): its left padding is `env(titlebar-area-x)` -- `0px` in a
 * browser, where `max(16px, ...)` is just the gutter -- and it is a `drag-region`, so the strip the
 * lights sit in still moves the window (the close button inside stays clickable through
 * `index.css`'s base `no-drag` rule). The right sheet's header has no lights under it and stays as
 * it was. The page only reads a CSS variable; it never asks which host it is in (electron-shell.md
 * §5.2). */
export function ShellSheet({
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
      <div
        aria-hidden="true"
        onClick={onClose}
        className="no-drag fixed inset-0 z-30 bg-[color-mix(in_srgb,var(--surface-page)_70%,transparent)]"
      />
      <div
        role="dialog"
        aria-label={label}
        data-shell-sheet={side}
        // The column widths, inline for the same reason `gridTemplateColumnsFor` is: a dynamic
        // value with no colour in it.
        style={{ width: side === "left" ? SIDEBAR_COLUMN : BENCH_COLUMN }}
        className={
          "no-drag fixed inset-y-0 z-40 flex max-w-[85vw] flex-col " +
          (side === "left" ? "left-0 border-r border-rule bg-surface-sidebar" : "right-0 border-l border-rule bg-surface-page")
        }
      >
        <div
          className={"flex items-center justify-between border-b border-rule px-3 py-2" + (side === "left" ? " drag-region" : "")}
          style={side === "left" ? { paddingLeft: "max(16px, env(titlebar-area-x, 0px))" } : undefined}
        >
          <span className="text-[13px] font-semibold text-strong">{label}</span>
          <button
            type="button"
            onClick={onClose}
            aria-label={`close ${label}`}
            className="flex h-[28px] w-[28px] items-center justify-center rounded-full text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-field hover:text-strong"
          >
            <IconClose size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
        <div className="min-h-0 flex-1">{children}</div>
      </div>
    </>
  );
}

/** What the human asked for within a layout regime, as `boolean | null` where `null` means "I have
 * not asked, use the default". That third state is the whole reason a plain boolean will not do
 * (`App`'s own layout comment has the account): the sidebar's default differs by regime (a column
 * is open, a sheet is closed), so a single `false` would either take the sidebar away from every
 * wide window or open a sheet over every narrow one on load. */
export interface ShellPreferences {
  readonly benchShown: boolean | null;
  readonly sidebarShown: boolean | null;
}

/** Which regime the window is in, per panel: `true` when it is wide enough for the panel to be a
 * grid column, `false` when the same panel would be a floating sheet. */
export interface ShellRegimes {
  readonly benchRegimeIsColumn: boolean;
  readonly sidebarRegimeIsColumn: boolean;
}

/** The shell's layout, decided: for each panel whether it is open at all, and -- if so -- whether
 * it is seated in the grid (`*IsColumn`) or floated over the page (`*IsSheet`). */
export interface ShellLayout {
  readonly benchOpen: boolean;
  readonly sidebarOpen: boolean;
  readonly benchIsColumn: boolean;
  readonly sidebarIsColumn: boolean;
  readonly benchIsSheet: boolean;
  readonly sidebarIsSheet: boolean;
  readonly anySheetOpen: boolean;
  /** Whether the Bench draws its own 44px "Bench" title row (`BenchPanel`'s `titled`): yes in the
   * grid column, where that row IS the Bench's header; no in the narrow-width sheet, whose
   * {@link ShellSheet} already prints "Bench" above it -- the word would appear twice. Exactly
   * `!benchIsSheet`; a closed bench draws nothing, so its answer is moot and stays `true`. */
  readonly benchTitled: boolean;
}

/** Folds the two preferences and the two regimes into the layout. THE BENCH IS CLOSED BY DEFAULT
 * IN BOTH REGIMES ({@link BENCH_DEFAULT_OPEN}: `benchShown ?? false`); the sidebar is open by
 * default only where it fits as a column (`sidebarShown ?? sidebarRegimeIsColumn`), as before. A
 * panel is a COLUMN only when its regime says so AND it is open -- below the breakpoint the same
 * panel, same component, same `data-*` hooks, becomes a `ShellSheet`. Pure, so the default that
 * changed (the bench) is pinned with no DOM. */
export function shellLayoutFor(prefs: ShellPreferences, regimes: ShellRegimes): ShellLayout {
  const benchOpen = prefs.benchShown ?? BENCH_DEFAULT_OPEN;
  const sidebarOpen = prefs.sidebarShown ?? regimes.sidebarRegimeIsColumn;
  const benchIsColumn = benchOpen && regimes.benchRegimeIsColumn;
  const sidebarIsColumn = sidebarOpen && regimes.sidebarRegimeIsColumn;
  const benchIsSheet = benchOpen && !regimes.benchRegimeIsColumn;
  const sidebarIsSheet = sidebarOpen && !regimes.sidebarRegimeIsColumn;
  return {
    benchOpen,
    sidebarOpen,
    benchIsColumn,
    sidebarIsColumn,
    benchIsSheet,
    sidebarIsSheet,
    anySheetOpen: benchIsSheet || sidebarIsSheet,
    benchTitled: !benchIsSheet,
  };
}

/** What to store when the human asks for a panel to be shown (`next` true) or hidden (`next`
 * false) -- `null` (unpinned) whenever the answer they picked is already `regimeDefault`. That
 * normalisation is what keeps a dismissed SHEET from silently collapsing the COLUMN the same panel
 * becomes at a wider window: closing a sheet lands on `null`, which reads as "open" again the
 * moment the grid has room, while deliberately collapsing a column at a wide width stores a real
 * `false` and survives a resize. For the bench `regimeDefault` is {@link BENCH_DEFAULT_OPEN}
 * (always `false`): closing it unpins, and opening it stores `true`, which survives resizes. */
export function panelPreference(next: boolean, regimeDefault: boolean): boolean | null {
  return next === regimeDefault ? null : next;
}

/** What `App`'s Escape listener registers with: the WINDOW, in the CAPTURE phase. Both halves are
 * the point (adversarial review B, 2026-10-01). The approval takeover answers Escape ("deny") from a
 * `document` capture listener, so an overlay's Escape handler that ran later -- the bubble phase it
 * used to sit in -- never saw the key when an approval was pending: Escape on an open Status,
 * Shortcuts or Settings panel, or on a narrow sheet whose scrim hides the approval card, DENIED the
 * tool call and left the overlay open. `window`'s capture phase runs before every `document`
 * listener, so this one decides first -- and stops the event only when it actually closed something
 * (`escapeClosureFor`), otherwise letting it through to the takeover. Pulled out as a named constant
 * so `capture: true` surviving is a fact a test can assert with no DOM, the same discipline
 * `TAKEOVER_KEYDOWN_LISTENER_OPTIONS` (`constants.ts`) and `MENU_KEYDOWN_LISTENER_OPTIONS`
 * (`menuModel.ts`) follow for their own listeners.
 *
 * PROVENANCE: NONE -- `capture` is a correctness requirement (the keyboard-ordering ruling above),
 * not a tuned value; there is nothing to measure. */
export const OVERLAY_ESCAPE_LISTENER_OPTIONS = { capture: true } as const;

/** The overlays Escape may close: the three panels (they share `activePanel`) and the two
 * responsive sheets. A seated COLUMN is not here -- Escape has no business collapsing one. */
export interface OpenOverlays {
  readonly activePanel: Panel | null;
  readonly benchIsSheet: boolean;
  readonly sidebarIsSheet: boolean;
}

/** What one Escape closes -- `panel`, `benchSheet` and `sidebarSheet` each say whether to close it. */
export interface EscapeClosure {
  readonly panel: boolean;
  readonly benchSheet: boolean;
  readonly sidebarSheet: boolean;
}

/** What else may own an Escape that would otherwise close an overlay -- the two DOM facts
 * {@link escapeClosureFor} cannot read for itself. */
export interface EscapeOwners {
  /** A popover that handles its own Escape is open anywhere on the page: the header's ⋯ menu, the
   * model picker or the permission dropdown (every one is `role="menu"`), or the sidebar's project
   * popover (a `role="dialog"`, so it is found by its `data-project-popover` attribute instead). */
  readonly menuIsOpen: boolean;
  /** The key was aimed at a text field inside an overlay that has text in it
   * ({@link isFilledFieldInOverlay}). */
  readonly filledFieldInOverlay: boolean;
}

/** What one Escape should close, or `null` when it is not this shell's to handle -- in which case the
 * listener must leave the event completely alone, so it reaches whoever does own it (the approval
 * takeover, a text field, the composer).
 *
 *   - An open POPOVER owns Escape -- a `role="menu"` menu, or the sidebar's project popover
 *     (`[data-project-popover]`): each closes itself and stops the event in its own
 *     capture listener. They would otherwise lose to this one, which runs first (`window` is outside
 *     `document`) and which `stopPropagation` does not hold back from a listener on the same node;
 *     so Escape would close the panel behind the menu and, for the ⋯ menu, the menu as well, or
 *     leave a document-level menu open. One layer per key.
 *   - A FILLED TEXT FIELD INSIDE THE OVERLAY clears itself first -- the sidebar search in the narrow
 *     sessions sheet ("Escape clears a non-empty query and stops there; with nothing to clear it
 *     passes on", `ui/Sidebar.tsx`). That cascade existed while this listener was a bubble-phase one
 *     behind the field's own handler; running first, this would have closed the sheet on the first
 *     key instead. With the field empty the key is ours and the sheet closes.
 *   - Otherwise the three panels, when one is open (they are mutually exclusive).
 *   - Otherwise the two responsive sheets, together -- never a seated column.
 *
 * Pure -- the two DOM facts arrive as `owners` -- so the whole priority is pinned with no DOM. */
export function escapeClosureFor(open: OpenOverlays, owners: EscapeOwners): EscapeClosure | null {
  if (owners.menuIsOpen || owners.filledFieldInOverlay) {
    return null;
  }
  if (open.activePanel !== null) {
    return { panel: true, benchSheet: false, sidebarSheet: false };
  }
  if (open.benchIsSheet || open.sidebarIsSheet) {
    return { panel: false, benchSheet: open.benchIsSheet, sidebarSheet: open.sidebarIsSheet };
  }
  return null;
}

/** Whether `target` is a text field with text in it that sits INSIDE an overlay -- a `role="dialog"`,
 * which every panel and both sheets are. {@link escapeClosureFor} leaves such a key to the field
 * (the sidebar search in the sessions sheet clears itself on Escape). A field outside any overlay
 * is not this function's business: the composer's own Escape (interrupt the turn, clear the draft)
 * does not outrank an open panel, the panel closes first. Duck-typed on `value`/`closest`, like
 * {@link isEditableTarget} it builds on, because the layer-1 tests run with no DOM; a real element
 * carries both. */
export function isFilledFieldInOverlay(target: EventTarget | null): boolean {
  if (!isEditableTarget(target)) {
    return false;
  }
  const field = target as { readonly value?: unknown; readonly closest?: (selector: string) => unknown };
  return typeof field.value === "string" && field.value !== "" && typeof field.closest === "function" && field.closest('[role="dialog"]') !== null;
}

/** The grid's track list for a layout -- `sidebar | main | [bench]`, with the middle track always
 * present. Built here as a string, not a Tailwind class, because Tailwind v4 detects utilities by
 * SCANNING SOURCE TEXT: a class name assembled at runtime is a class name it never emits, so a
 * `grid-cols-[...]` built from these booleans would silently produce no CSS at all. An inline
 * `style` is the correct mechanism for a value this genuinely dynamic (the same reason
 * `ui/ApprovalTakeover.tsx` keeps `ARGUMENT_BLOCK_STYLE` inline), and it carries no colour, so the
 * no-raw-hex rule is untouched. */
export function gridTemplateColumnsFor(layout: Pick<ShellLayout, "sidebarIsColumn" | "benchIsColumn">): string {
  return [layout.sidebarIsColumn ? SIDEBAR_COLUMN : null, "minmax(0, 1fr)", layout.benchIsColumn ? BENCH_COLUMN : null]
    .filter((track) => track !== null)
    .join(" ");
}

/** The roster row for the session on screen -- its `title` and `cwd` are what the header shows.
 * `AppState.sessions` first (T1b keeps its titles filled from the first human message), then the
 * entry's own summary for a session the roster has not caught up with yet (a brand-new session is
 * ready before the next `session/list` lands). `null` before the entry sequence reaches `ready`:
 * there is no session on screen to describe. */
export function activeSummaryOf(state: Pick<AppState, "entry" | "sessions">): SessionSummary | null {
  const entry = state.entry;
  if (entry.kind !== "ready") {
    return null;
  }
  return state.sessions.find((session) => session.id === entry.summary.id) ?? entry.summary;
}

/** The roster title of one session -- `Transcript`'s `titleFor`: `AppState.sessions`' row for `id`,
 * or `null` while the server has none (`SessionSummary.title`, T1) or the roster does not list the
 * session at all. */
export function titleOfSession(sessions: readonly SessionSummary[], id: SessionId): string | null {
  return sessions.find((session) => session.id === id)?.title ?? null;
}

/** The distinct child-session ids in a transcript, in order of first appearance -- one per `task`
 * card that has seen its `ChildSpawned` (`ToolCard.child`'s own doc: only a `task` call ever
 * acquires a `child`, so a non-null `child` IS the `task`-card test and the tool name is not
 * re-checked). The sidebar's "N agents" count takes the larger of this and the roster's own count
 * of rows whose `parent` is the active session, because the roster can lag a `task` call
 * (docs/plans/ui-mac-native-plan.md D9). */
export function childSessionIdsOf(items: readonly ChatItem[]): readonly SessionId[] {
  return [...childInfoOf(items).keys()];
}

function childInfoOf(items: readonly ChatItem[]): Map<SessionId, ChildInfo> {
  const children = new Map<SessionId, ChildInfo>();
  for (const item of items) {
    if (item.kind === "tool" && item.card.child) children.set(item.card.child.session, item.card.child);
  }
  return children;
}

/** The wire dialect (`"openai"` / `"anthropic"`) of the roster profile a session's `model` names,
 * or `null` when the roster does not know it. `SessionSummary.model` reads back the selection key
 * -- `ModelProfileView.name` (that type's own doc: "exactly what `session/create { model }`
 * accepts, and what `SessionSummary::model` will read back") -- so the match is by name alone; a
 * session on a model since dropped from the config simply has no glyph, rather than borrowing a
 * different profile's through a shared `model_tag`. The sidebar's provider monogram reads this. */
export function dialectForModel(models: readonly ModelProfileView[], model: string): string | null {
  return models.find((profile) => profile.name === model)?.dialect ?? null;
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
    //
    // A pending `ask_user` QUESTION raises it too (the ask_user spec, 2026-10-06): the Mac app's
    // dock badge reads this attribute and nothing else (`electron/src/badge.js`), and a person
    // being asked a question is as much "waiting on you" as one being asked for approval.
    // `awaitingHuman` is the one test every such signal shares, so the badge, the header chip and
    // the sidebar card can never disagree about whether the session needs the human.
    [DATA_ATTRIBUTES.approval]: awaitingHuman(state) ? "open" : "none",
    [DATA_ATTRIBUTES.seqHigh]: String(state.seqHigh ?? 0),
  };
}

/** `TracePane`'s own data (observability.md §4.1, observability-plan.md Task 6), computed once
 * per render from state this shell already holds -- `benchDataFor`'s own shape
 * (`ui/bench/selectors.ts`), inlined here rather than split into a second selectors file since
 * that task's own file list named only `ui/App.tsx` and the status bar (retired since, by the
 * macOS-native restyle's T3). `state.trace`'s type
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
  /** Whether the Mac app offered its native project menu for this launch (the launch fragment's
   * `&project-menu=1`; `runtime/secret.ts`'s `projectMenuOffered`). `main.tsx`, the composition root,
   * supplies it (`projectMenuOffered={projectMenuOffered()}`) rather than `ui/` reading it, because
   * `ui/` may reach only the store from `runtime/` (`scripts/check_boundaries.py`'s
   * `UI_RUNTIME_ALLOWED_MODULES`) and the module that holds the launch fragment also holds the auth
   * secret. `false` or absent: no native menu, so the project button opens its in-page popover (a
   * plain browser gets `false`). */
  readonly projectMenuOffered?: boolean | undefined;
  /** Asks the Mac app for its native project menu (`runtime/projectMenu.ts`'s `requestProjectMenu`).
   * `main.tsx` supplies it too (`onRequestProjectMenu={requestProjectMenu}`), for the same reason as
   * {@link projectMenuOffered}, and it is only called when that is true. */
  readonly onRequestProjectMenu?: ((point: ProjectMenuPoint) => void) | undefined;
}

/** Classifies one composer submission and carries out the non-wire halves itself (Task 15,
 * spec §6.4): `"ui"` never reaches the store at all -- opening a panel that is otherwise
 * always-visible (`sessions`, already the sidebar) or already reachable (`status`/`help`, two of
 * the rows in the header's ⋯ menu, `ui/Menu.tsx`) is presentation state, not application state a
 * layer-1 test over the wire needs to see. Every OTHER kind becomes exactly one `AppEvent`, so
 * `runtime/reducer.ts` stays the one place a chat item is ever pushed (Global Constraint 20). */
function dispatchCommand(parsed: Exclude<ParsedCommand, { kind: "goal" }>, store: Store, openPanel: (panel: "status" | "help") => void): void {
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

function newDrafts(): { message: DraftStore; checks: DraftStore } {
  return { message: createDraftStore(), checks: createDraftStore() };
}

// Keep both inputs above the approval takeover. Only DraftComposer subscribes to
// keystrokes. A pending first connection may already have text typed into it.
function useSessionDrafts(session: SessionId | null): ReturnType<typeof newDrafts> {
  const [drafts, setDrafts] = useState(() => new Map([[session, newDrafts()]]));
  const saved = drafts.get(session);
  if (saved) return saved;
  const pair = drafts.get(null) ?? newDrafts();
  const next = new Map(drafts);
  next.delete(null);
  next.set(session, pair);
  setDrafts(next);
  return pair;
}

export function App({ store, projectMenuOffered, onRequestProjectMenu }: AppProps): ReactElement {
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
  // The same, for the model's `ask_user` questions: oldest first, for the session on screen only.
  // An approval comes first (below), then the oldest question.
  const activeQuestions = questionsForActiveSession(state);
  const pendingQuestion = activeQuestions[0];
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
  // Read the preference only when needed. Ordinary sessions have no extra
  // startup request. Reopening Settings refreshes changes made in another window.
  useEffect(() => {
    if (activePanel === "settings" && state.connected && state.connection.type === "connected") {
      store.dispatch({ type: "team_mode", mode: null });
    }
  }, [store, activePanel, state.connected, state.connection.type]);
  const messageRef = useRef<HTMLTextAreaElement>(null);

  // ui-product-pass.md U2, as amended by docs/plans/ui-mac-native-plan.md T3 -- THE SHELL'S
  // LAYOUT, in three values and no more.
  //
  // The two breakpoints say which REGIME the window is in; the two `*Shown` states say what the
  // human asked for WITHIN that regime, as `boolean | null` where `null` means "I have not asked,
  // use the default" (`shellLayoutFor` folds them; `ShellPreferences`' own doc has the reason a
  // plain boolean will not do). The BENCH's default is closed in both regimes; the SIDEBAR's is
  // open as a column and closed as a sheet. An explicit toggle pins the other answer and keeps it
  // across a resize, which is the behaviour a person who deliberately collapsed the sidebar (or
  // opened the bench) expects. A panel is a COLUMN only when its regime says so AND it is open;
  // below the breakpoint the same panel, same component, same `data-*` hooks, becomes a
  // `ShellSheet`.
  const benchRegimeIsColumn = useMediaQuery(`(min-width: ${BENCH_MIN_WIDTH_PX}px)`);
  const sidebarRegimeIsColumn = useMediaQuery(`(min-width: ${SIDEBAR_MIN_WIDTH_PX}px)`);
  const activeId = state.entry.kind === "ready" ? state.entry.summary.id : null;
  const [benchOwner, setBenchOwner] = useState<{ session: SessionId | null } | null>(null);
  const benchShown = benchOwner?.session === activeId ? true : null;
  const [sidebarShown, setSidebarShown] = useState<boolean | null>(null);
  const layout = shellLayoutFor({ benchShown, sidebarShown }, { benchRegimeIsColumn, sidebarRegimeIsColumn });
  const { benchOpen, sidebarOpen, benchIsColumn, sidebarIsColumn, benchIsSheet, sidebarIsSheet, anySheetOpen, benchTitled } = layout;
  /** The header's bench icon and the application menu's "Toggle Bench" (`[data-bench-toggle]`).
   * The regime default is the bench's own (closed), not its regime's, so a closed bench stays
   * unpinned and an opened one is a real `true` that survives a resize. */
  const toggleBench = () => setBenchOwner(benchOpen ? null : { session: activeId });
  /** The sidebar's own top-strip toggle (T4) AND the header's "show sessions" button, one
   * handler: at a wide width it hides/shows the column (hiding stores a real `false`), below the
   * breakpoint it opens/closes the sheet (closing lands back on the unpinned default). */
  const toggleSidebar = () => setSidebarShown(panelPreference(!sidebarOpen, sidebarRegimeIsColumn));

  // Escape closes whichever overlay is open -- the three panels (status/help/settings, which
  // share `activePanel`) and, once none of those is open, the two responsive sheets. ONE listener
  // for all five, attached only while something is open, mirroring `ui/ModelChip.tsx`'s own
  // documented reasoning for why this is a `keydown` listener on a global target rather than a
  // per-element one.
  //
  // IT IS A WINDOW, CAPTURE-PHASE LISTENER, and it stops the event ONLY WHEN IT CLOSED SOMETHING
  // (adversarial review B, 2026-10-01; `OVERLAY_ESCAPE_LISTENER_OPTIONS` has the account, `ui/Menu.tsx`
  // the precedent). It used to sit in the bubble phase, on the theory that the capture-phase handlers
  // of the takeover, the model menu and the ⋯ menu would stop a key they own before it got here. For
  // the takeover that theory was backwards: it owns Escape ("deny"), so with an approval pending an
  // Escape meant for an open panel -- or for a narrow sheet whose scrim hides the card -- denied the
  // tool call and left the overlay open. Now this runs first: an overlay of ours is closed and the
  // key stops there, and with nothing of ours to close the key is left alone and reaches the
  // takeover (which denies, armed), the composer or the field it was aimed at.
  //
  // Two things outrank it, and `escapeClosureFor` yields to both. An open POPOVER (the ⋯ menu, the
  // model picker, the permission dropdown, all `role="menu"`, and the sidebar's project popover, a
  // `role="dialog"` found by `[data-project-popover]`) owns its own Escape, so one key closes one
  // layer -- the popover -- rather than the popover and the panel or sheet behind it: in the narrow
  // sidebar sheet the first Escape closes only the project popover and the second closes the sheet.
  // And a FILLED TEXT FIELD inside the overlay itself (the sidebar search in the sessions sheet)
  // clears first, as it always did.
  useEffect(() => {
    if (activePanel === null && !anySheetOpen) {
      return undefined;
    }
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key !== "Escape" || event.defaultPrevented || document.querySelector("dialog[data-diff-review][open]")) {
        return;
      }
      const closure = escapeClosureFor(
        { activePanel, benchIsSheet, sidebarIsSheet },
        {
          menuIsOpen: document.querySelector('[role="menu"], [data-project-popover]') !== null,
          filledFieldInOverlay: isFilledFieldInOverlay(event.target),
        },
      );
      if (closure === null) {
        return;
      }
      if (closure.panel) {
        setActivePanel(null);
      }
      // Only the sheets -- never a seated column, which Escape has no business collapsing.
      if (closure.benchSheet) {
        setBenchOwner(null);
      }
      if (closure.sidebarSheet) {
        setSidebarShown(null);
      }
      event.preventDefault();
      event.stopPropagation();
    }
    window.addEventListener("keydown", handleKeyDown, OVERLAY_ESCAPE_LISTENER_OPTIONS);
    return () => window.removeEventListener("keydown", handleKeyDown, OVERLAY_ESCAPE_LISTENER_OPTIONS);
  }, [activePanel, anySheetOpen, benchIsSheet, sidebarIsSheet]);

  /** The Settings sheet's own theme row: updates the local (for re-render), the DOM attribute
   * (immediate effect, no reload), and the persisted value (survives a reload) -- in that order,
   * matching `theme.ts`'s own "state machine, then thin wrappers" split. */
  function handleThemeChange(choice: ThemeChoice): void {
    setTheme(choice);
    applyTheme(choice);
    saveTheme(choice);
  }

  /** Opens one of the overlay panels. Opening Settings also asks the daemon about the web-search key
   * (`websearch/key`, `status`), for the configured MCP servers (`mcp/servers`, `list`) and for what
   * "Allow always" made it remember (`approval/remembered`, `list`), so the sheet shows the real
   * state as soon as the replies land. Dispatched HERE, from the click, and not from an effect inside
   * the sheet: a mount effect runs twice under React's StrictMode in development (`main.tsx` uses
   * it), and the second request would be refused as one already in flight. All three requests are
   * refused the same way when the ordinary slot is busy -- the sheet then shows the refusal rather
   * than the state. The slot holds one request at a time, so each list is asked for right behind
   * the one before it and the reducer sends it the moment that one is answered
   * (`runtime/reducer.ts`'s `sendMcpServers` and `sendRememberedApprovals`), rather than refusing
   * it as one already in flight. */
  function openPanel(panel: Panel): void {
    setActivePanel(panel);
    if (panel === "settings") {
      store.dispatch({ type: "websearch_key", action: { action: "status" } });
      store.dispatch({ type: "mcp_servers", action: { action: "list" } });
      store.dispatch({ type: "remembered_approvals", action: { action: "list" } });
    }
  }

  const { message: draftStore, checks: checkStore } = useSessionDrafts(activeId);
  const [priorTeam, setPriorTeam] = useState<TeamRunView | null>(null);
  // Discard the armed follow-up before rendering another conversation.
  if (priorTeam && priorTeam.session !== activeId) setPriorTeam(null);
  const continuation = priorTeam?.session === activeId ? priorTeam : null;
  useEffect(() => {
    if (continuation) messageRef.current?.focus();
  }, [continuation]);
  const canSelectChecks = sessionCaughtUpToReady(state) && !turnIsRunning(state);
  const goalState = state.goal?.session === activeId ? state.goal : null;
  const goal = goalState?.view;
  const goalSignal = state.goalSignal?.session === activeId && sessionCaughtUpToReady(state)
    ? state.goalSignal : null;
  useEffect(() => {
    if (goalSignal && state.connection.type === "connected") {
      store.dispatch({ type: "goal_control", action: { kind: "get" } });
    }
  }, [goalSignal, state.connection.type, store]);

  function goalAction(action: "pause" | "resume" | "clear"): void {
    if (!goal) return;
    if (action === "resume") {
      store.dispatch({ type: "resume_goal", turn: goal.turn });
    } else {
      store.dispatch({ type: "goal_control", action: { kind: action, start: goal.start } });
    }
  }
  // A fork cut before a message seeds its composer with that message's text (the T1c brief), once the
  // fork is the session on screen. The draft belongs to the page (`draftStore`), which the reducer
  // cannot reach, so the reducer leaves the text in `AppState.forks.draftSeed` and this is the one place
  // that moves it -- then tells the reducer it is done, so the seed is never applied twice. Replaces
  // whatever was in the box: the person asked to edit and send THAT message again.
  const draftSeed = state.forks.draftSeed;
  useEffect(() => {
    if (draftSeed !== null && draftSeed.session === activeId) {
      draftStore.set(draftSeed.text);
      store.dispatch({ type: "draft_seed_applied" });
    }
  }, [draftSeed, activeId, draftStore, store]);
  // The thinking picker's choice survives a reload (the T4b brief): each time a session comes on screen,
  // read what was saved for it and hand it to the reducer, which fills the session in only if nothing was
  // chosen for it in this tab (`restore_effort` never overrides a choice). `handleSetEffort` below does the
  // saving. `localStorage` is a per-viewer convenience: with it blocked this finds nothing and the picker
  // starts on Default, as it does for any new session.
  useEffect(() => {
    if (activeId === null) {
      return;
    }
    const saved = loadEffort(activeId);
    if (saved !== null) {
      store.dispatch({ type: "restore_effort", session: activeId, level: saved });
    }
  }, [activeId, store]);
  const activeStatus = sessionStatus(state);
  // Whether the "approval" status above is, in words, a question (`awaitingQuestion`'s own doc): the
  // header chip and the active sidebar card read "Needs your answer" instead of "Needs approval".
  // Words only -- `activeStatus` itself, and so every `data-*` attribute, is untouched.
  const asking = awaitingQuestion(state);
  // concurrent-turns-plan.md Task 11's roster: the reduced any-session status every OTHER
  // sidebar row can honestly show, closed over `state` here rather than passed as `state` itself
  // (`ui/Sidebar.tsx` never touches `AppState`, per Global Constraint 14's `ui/` row).
  const rowStatusFor = (id: SessionId): "working" | "monitoring" | null => sessionStatusFor(state, id);
  // The header's two text lines (`menuModel.ts`'s `headerCopyFor`, pure and tested): the active
  // session's title over `<cwd basename> · <connection>`, or "Hephaestus" over the connection
  // word alone before the entry sequence reaches `ready`. Presentation-only text -- no
  // application-state meaning. The session is its roster row (T1b keeps `title` filled there),
  // or the entry's own summary until the roster catches up (`activeSummaryOf`).
  const activeSummary = activeSummaryOf(state);
  const headerCopy = headerCopyFor(activeSummary, state.connection);
  // Per-session lookups the later restyle tasks' components read, closed over `state` here for
  // the same reason `rowStatusFor` is above: `ui/Sidebar.tsx`/`ui/Transcript.tsx` never touch
  // `AppState` (Constraint 14), so the one place that holds it answers their questions. All are
  // pure reads -- nothing here dispatches. `turnSinceFor`: when that session's turn started (epoch
  // ms) while it is running, `null` otherwise or when this client has never subscribed to it --
  // the sidebar's "Working Nm". `titleFor`: the roster title, `null` while the server has none --
  // the agent-message card's label fallback. `dialectFor`: the provider monogram's source.
  const turnSinceFor = (id: SessionId): number | null => sessionTurnState(state.turnBySession, id).since;
  const titleFor = (id: SessionId): string | null => titleOfSession(state.sessions, id);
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
  const dialectFor = (model: string): string | null => dialectForModel(models, model);
  // The thinking picker (the T4b brief): the reducer's own view of the active session's levels for the
  // chip, and the one place a choice is both dispatched and saved. `null` -- no chip -- for a model that
  // lists no levels. Never gated on a running turn: a change applies from the next message.
  const thinking = thinkingViewFor(state);
  const handleSetEffort = (level: string | null): void => {
    if (activeId === null) {
      return;
    }
    store.dispatch({ type: "set_effort", session: activeId, level });
    saveEffort(activeId, level);
  };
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
  function stageChecks(commands: string[]): void {
    const existing = checkStore.get().split("\n").map((line) => line.trim()).filter(Boolean);
    checkStore.set([...new Set([...existing, ...commands])].join("\n"));
  }

  function declineAndStage(): void {
    // A different client may have answered or changed the session since render.
    const latest = store.getSnapshot();
    if (!pending?.prompt.check_mismatch || approvalsForActiveSession(latest)[0] !== pending) return;
    decide("deny");
    stageChecks(pending.prompt.check_mismatch.commands);
  }

  const localBusy = !!(state.warmth?.pending || state.comparison?.pending);
  const localDisabled = localBusy || !canSelectChecks || state.connection.type !== "connected";
  const warm = activeId && canWarm(models.find((m) => m.name === currentModelName)) ? {
    status: state.warmth?.params.session === activeId ? state.warmth : null,
    disabled: localDisabled,
    onWarm: (unload: boolean) => store.dispatch({ type: "local_action", body: { method: "models/warm", params: { session: activeId, unload } } }),
  } : undefined;
  const diffContext: DiffRenderContext = {
    comparison: activeId && !activeSummary?.parent && activeSummary?.mode !== "plan" ? {
      disabled: localDisabled,
      result: state.comparison?.params.session === activeId ? state.comparison : null,
      run: (params) => store.dispatch({ type: "local_action", body: { method: "turn/compare", params: { ...params, session: activeId } } }),
    } : undefined,
    onReuseChecks: canSelectChecks ? stageChecks : undefined,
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

  // FORK AND REWIND (the T1c brief, 2026-10-06). Everything below is decided HERE because this is the
  // one component that holds `AppState` (Constraint 14); `ui/rewindModel.ts` decides what each means.
  //   - `messageActions`: what a human message's ⋯ control does -- "Fork from here" sends the fork for
  //     that turn, "Rewind to here…" opens the dialog. Absent with no session on screen.
  //   - `forkAction`: the header ⋯ menu's "Fork session" row -- the whole conversation, disabled while
  //     a turn runs. `null` with no session on screen, which draws no row.
  //   - `forkMark`: a fork's divider -- the last `Seq` copied from its source, and the source's title
  //     (or its short id) in words. `null` for every session that is not a fork.
  //   - `restoreMemory`: the restore banner for the session on screen, if a rewind made it.
  const turnRunning = turnIsRunning(state);
  const messageActions: MessageActionsContext | undefined =
    activeId === null
      ? undefined
      : {
          onFork: (turn) => store.dispatch({ type: "fork_session", session: activeId, before_turn: turn, restore_files: false }),
          onRewind: (turn) => store.dispatch({ type: "open_rewind", turn }),
        };
  const forkAction = activeId === null ? null : forkSessionAction(turnRunning);
  const onForkSession = () => {
    if (activeId !== null) {
      store.dispatch({ type: "fork_session", session: activeId, before_turn: null, restore_files: false });
    }
  };
  const sourceName = activeSummary === null ? null : forkedFromName(activeSummary, state.sessions);
  const forkMark: ForkMark | null =
    activeSummary !== null && activeSummary.forked_from !== null && sourceName !== null
      ? { at: activeSummary.forked_from.at, label: forkDividerText(sourceName) }
      : null;
  const restoreMemory = activeId === null ? undefined : state.forks.restores.get(activeId);

  function decide(decision: ApprovalDecision): void {
    store.dispatch({ type: "approval_decide", card: pending, decision });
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
  function handleSubmit(text: string, checks: readonly string[] = [], team?: TeamMode, access?: TeamAccess, maxAttempts?: number): boolean {
    if (team) {
      store.dispatch({ type: "submit_turn", text, team, checks, ...(access && { access }),
        ...(continuation && { continuation: { session: continuation.session, turn: continuation.turn, resume: false } }),
      });
      const accepted = state.chat.tailIsPendingEcho(text);
      if (accepted) setPriorTeam(null);
      return accepted;
    }
    // skills.md §10.1 (skills-plan.md Task 16): `resolveSlashLine`, not bare `parseCommand` --
    // the `/name` sugar needs the live `skill/list` catalog (`state.skills?.listed`, `null`
    // before the composer's own `/` menu has ever opened this session, in which case the sugar
    // simply has no names to match yet -- every OTHER classification is unaffected, since
    // built-in verbs are resolved unconditionally regardless of the catalog, this function's own
    // `builtins`-first ordering).
    const knownSkills = state.skills?.listed.map((s) => s.name) ?? [];
    const parsed = resolveSlashLine(text, BUILTIN_SLASH_VERBS, knownSkills);
    if (parsed.kind === "goal") {
      const argument = parsed.argument;
      if (!argument || argument === "status") {
        store.dispatch({ type: "goal_control", action: { kind: "get" } });
        if (!goal) store.dispatch({ type: "command_rejected", text: "Type /goal followed by an objective. You can add checks and choose an attempt limit." });
        return true;
      }
      if (argument === "pause" || argument === "resume" || argument === "clear") {
        if (!goal) {
          store.dispatch({ type: "command_rejected", text: "There is no goal in this conversation." });
        } else {
          goalAction(argument);
        }
        return true;
      }
      if (maxAttempts === undefined) return false;
      store.dispatch({ type: "submit_goal", objective: argument, checks, maxAttempts });
      return state.turn === "idle" && store.getSnapshot().turn === "running";
    }
    if (parsed.kind === "not_a_command") {
      store.dispatch({ type: "submit_turn", text, checks });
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
  // `entryNotice` split below: `running`/`canStop` both read `false` in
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
  const turnTiming = state.trace.turnTiming();
  const changesPending = turnRunning || state.chat.awaitingSnapshot();
  const liveChanges = changesPending ? state.chat.liveChanges.current() : null;
  const firstPath = liveChanges?.files[0]?.path ?? liveChanges?.writes[0];
  const reviewEdits = firstPath !== undefined && state.chat.liveChanges.currentTurn() !== null
    ? (path: string | null) => store.dispatch({ type: "preview_turn", path }) : undefined;
  const pathCount = liveChanges ? liveChanges.files.length + liveChanges.writes.length + liveChanges.omitted : 0;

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
  const fresh = canSelectChecks && state.connected !== null && state.entry.kind === "ready"
    && state.entry.summary.last_turn === null && state.entry.summary.forked_from === null
    && state.entry.summary.parent === null && state.mode !== null
    && chatItems.every((item) => item.kind === "session_start" || item.kind === "permission_mode_changed");
  const welcome = fresh && view === "transcript";
  const starters = welcome && state.mode !== null
    ? <SessionStart draft={draftStore} mode={state.mode} focus={() => messageRef.current?.focus()} />
    : null;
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
  const request = activeStatus === "working" && view === "transcript" && state.connected !== null
    ? trace.traceLog.modelActivity()
    : null;
  const middleKeys = sessionKeysFor(activeId);
  const middleBody = (
    <>
      <Transcript
        key={middleKeys.transcript}
        items={chatItems}
        introduction={welcome ? <SessionHeading /> : null}
        imageContext={imageContext}
        diffContext={diffContext}
        onWatch={onWatchChild}
        running={turnRunning}
        retrying={activeStatus === "working" && trace.traceLog.isRetrying()}
        activity={request && { request, provider: providerForRequest(models, currentModelName, request.model) }}
        titleFor={titleFor}
        hidden={view !== "transcript"}
        messageActions={messageActions}
        forkMark={forkMark}
      />
      <TracePane
        key={middleKeys.trace}
        traceLog={trace.traceLog}
        tokens={trace.tokens}
        sessionLog={trace.sessionLog}
        inspector={{
          state: state.inspected,
          busy: isOrdinarySlotBusy(state) || state.connection.type !== "connected" || state.entry.kind !== "ready",
          select: (seq) => store.dispatch({ type: "inspect_request", seq }),
          dismiss: () => store.dispatch({ type: "dismiss_context" }),
        }}
        onExportSessionLog={() => store.dispatch({ type: "export_session_log" })}
        hidden={view !== "trace"}
      />
      {state.editPreview && (
        <LiveReview preview={state.editPreview} pending={pending} excerpts={state.chat.liveChanges.excerpts()}
          dismiss={() => store.dispatch({ type: "close_preview" })} />
      )}
      {!benchOpen && firstPath !== undefined ? (
        <button type="button" data-review-live-changes="" onClick={() => reviewEdits ? reviewEdits(firstPath) : toggleBench()} title="Review live workspace changes"
          className="mx-auto mb-1 flex w-full min-w-0 max-w-[800px] items-center gap-2 px-[26px] py-1 text-[12px] text-muted hover:text-body">
          <span className="shrink-0">Live changes</span>
          <span className="truncate font-mono text-body">{sanitize(firstPath, "strict").text}</span>
          {pathCount > 1 ? <span className="shrink-0">+{pathCount - 1} more</span> : null}
          <span aria-hidden="true">›</span>
        </button>
      ) : null}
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
      {goal && <GoalBar goal={goal} busy={!!goalState?.pending && goalState.pending.params.action.kind !== "get"}
        canResume={canSelectChecks && !isOrdinarySlotBusy(state)} onAction={goalAction} />}
      {goalState?.error && <p role="alert" className="mx-auto px-4 text-[12px] text-danger">{goalState.error}</p>}
      <DraftComposer
        key={`${activeId}/${continuation?.id ?? "fresh"}`}
        draftStore={draftStore}
        messageRef={messageRef}
        showGuide={welcome}
        checkStore={checkStore}
        suggestedCheck={activeSummary && activeSummary.cwd === state.connected?.workspace ? state.connected.suggestedCheck : undefined}
        canSelectChecks={canSelectChecks}
        stopping={activeId !== null && state.stopping === activeId}
        running={turnIsRunning(state)}
        canStop={canStopButton(state)}
        onSubmit={handleSubmit}
        teamMode={continuation?.mode ?? state.teamMode}
        continuedTurn={continuation ? continuation.turn + 1 : null}
        onClearContinuation={() => setPriorTeam(null)}
        teamPending={state.teamModePending !== null}
        teamActivity={state.teamActivity?.session === activeId && turnRunning ? state.teamActivity : null}
        onSelectTeam={() => {
          if (!state.teamMode) store.dispatch({ type: "team_mode", mode: null });
        }}
        onTeamSettings={() => openPanel("settings")}
        onInterrupt={() => store.dispatch({ type: "interrupt_turn" })}
        onAttachImage={(image) => store.dispatch({ type: "paste_image", ...image })}
        attachment={attachment}
        imageContext={imageContext}
        onRemoveAttachment={(localId) => store.dispatch({ type: "discard_pending_attachment", localId })}
        mode={state.mode}
        modePendingTo={state.modePendingTo}
        modeChipDisabled={isOrdinarySlotBusy(state)}
        onToggleMode={() => store.dispatch({ type: "set_mode" })}
        onSetMode={(target) => store.dispatch({ type: "set_mode", target })}
        skillsCatalog={state.skills}
        onOpenSkillMenu={() => store.dispatch({ type: "open_skill_menu" })}
        heat={heat}
      />
      {starters && <div className="start-actions">{starters}</div>}
      {welcome && state.mode !== null ? (
        <p id="permission-guide" className="mx-auto max-w-xl px-4 pb-5 text-center text-[12px] leading-[17px] text-muted">
          {!sidebarIsColumn && state.connected?.workspace ? (
            <strong className="mr-2 inline-block max-w-full truncate align-bottom font-medium" title={state.connected.workspace}>
              {projectName(state.connected.workspace)}
            </strong>
          ) : null}
          {MODE_GUIDE[state.mode]}
        </p>
      ) : null}
    </>
  );

  // gui.md §8 item 8's UI half: `hiddenShown` is a derived read of `AppState.sessionListFilter`
  // (not a `sidebarHandlers` callback -- it names no dispatch), so it is passed here directly
  // rather than folded into that helper's own `Pick<SidebarProps, ...>` return.
  //
  // The six props after it (ui-mac-native-plan.md T3) are threaded now so the Sidebar restyle
  // never has to touch this file: the three callbacks the sidebar's own top strip and footer
  // icons call, and the three lookups its cards read -- see `SidebarProps` for each one's
  // contract. `activeChildIds` is the transcript's distinct child sessions (`childSessionIdsOf`),
  // the figure the active card's "N agents" takes the larger of against the roster's own count.
  //
  // The last three are the project button's (`ui/ProjectButton.tsx`): the project folder this tab is
  // on -- the daemon's own cwd from `initialize`, `null` until the handshake -- and the two things
  // the Mac app's native menu needs, which arrive as `App`'s own props (see `AppProps`).
  const searchSessions = useCallback((query: string) => store.dispatch({ type: "search_sessions", query }), [store]);
  const readTeams = useCallback((before: number | null) => store.dispatch({ type: "team_history", before }), [store]);
  const clearTeams = useCallback(() => store.dispatch({ type: "close_team_history" }), [store]);
  const childInfo = childInfoOf(chatItems);
  const sidebar_ = (
    <Sidebar
      agents={{
        history: state.teamHistory,
        live: state.teamActivity?.session === activeId && turnRunning ? state.teamActivity : null,
        read: state.connection.type === "connected" ? readTeams : undefined,
        clear: clearTeams,
        activeSession: activeId,
        openSession: onWatchChild,
        startTeam: canSelectChecks && !isOrdinarySlotBusy(state) && !state.teamModePending &&
          state.connection.type === "connected" && attachment.kind === "empty" ? (run, resume) => {
            if (run.session !== activeId) return;
            setView("transcript");
            if (resume) {
              const access = run.steps.at(-1)?.work?.access;
              store.dispatch({ type: "submit_turn", team: run.mode, text: run.goal,
                ...(access && { access }), continuation: { turn: run.turn, session: run.session, resume: true } });
              setPriorTeam(null);
            } else {
              setPriorTeam(run);
            }
          } : undefined,
      }}
      search={state.sessionSearch}
      onSearch={state.connection.type === "connected" ? searchSessions : undefined}
      sessions={state.sessions}
      activeId={activeId}
      activeStatus={activeStatus}
      activeAwaitsQuestion={asking}
      rowStatusFor={rowStatusFor}
      hiddenShown={state.sessionListFilter !== "exclude"}
      onToggleSidebar={toggleSidebar}
      onOpenSettings={() => openPanel("settings")}
      onOpenShortcuts={() => setActivePanel("help")}
      turnSinceFor={turnSinceFor}
      dialectFor={dialectFor}
      activeChildIds={[...childInfo.keys()]}
      childInfo={childInfo}
      workspace={state.connected?.workspace ?? null}
      projectMenuOffered={projectMenuOffered}
      onRequestProjectMenu={onRequestProjectMenu}
      {...sidebar}
      onNew={() => {
        sidebar.onNew();
        if (sidebarIsSheet) setSidebarShown(null);
        setView("transcript");
        // The controlled composer usually stays mounted across sessions.
        messageRef.current?.focus();
      }}
    />
  );
  // `titled={benchTitled}`: the same one render of the Bench is seated as a column (which draws its
  // own "Bench" title row) or floated in a `ShellSheet` (which already prints "Bench" and a close
  // button above it) -- `ShellLayout.benchTitled` is what keeps the word from appearing twice.
  const bench_ = <BenchPanel onReview={reviewEdits} key={activeId} {...bench} changesPending={changesPending} liveChanges={liveChanges} diffContext={diffContext} onWatchChild={onWatchChild} titled={benchTitled} />;

  return (
    // THE SHELL (docs/plans/ui-mac-native-plan.md's Layout, over ui-product-pass.md's): a
    // fixed-height column over the plan's grid, `sidebar | main | [bench]`. `min-h-0` on every flex
    // ancestor down to the scrolling transcript is load-bearing: without it a flex child's default
    // `min-height: auto` refuses to shrink below its content and the whole page scrolls instead of
    // just the transcript pane (Chromium's own flexbox default, not a Tailwind quirk). The grid's
    // `minmax(0, 1fr)` middle track is the same fix one axis over -- see {@link SIDEBAR_COLUMN}.
    //
    // RESPONSIVE: below 1100px the bench cannot be a column and becomes a drawer the header's
    // bench icon opens; below 900px the sidebar does the same as a left sheet, opened by the
    // header's "show sessions" button. Both are ONE render of ONE component moved between two
    // placements, never a second copy (`useMediaQuery`'s own doc), so every `data-*` hook stays
    // unique on the page at every width.
    <div {...dataAttributesFor(state, view)} className="flex h-dvh flex-col bg-surface-page font-body text-body">
      <div className="grid min-h-0 flex-1" style={{ gridTemplateColumns: gridTemplateColumnsFor(layout) }}>
        {sidebarIsColumn ? sidebar_ : null}
        {/* The main column stacks the header over the banners over the scrolling workbench, so the
            header itself never scrolls with the transcript beneath it. The two banners live HERE,
            under the header, not across the top of the page: a full-width banner would run under
            the inset traffic lights. */}
        <div className="conversation flex min-h-0 min-w-0 flex-col bg-surface-page">
          <Header
            timer={turnTiming && <TurnElapsed timing={turnTiming} />}
            title={welcome ? "New session" : headerCopy.title}
            welcome={welcome}
            modelControls={models.length > 0 && pending === undefined && pendingQuestion === undefined && noComposerNotice === null ? (
              <>
                <ModelChip warm={warm} models={models} currentModelName={currentModelName} onSwitchModel={modelChip.onSwitchModel} />
                <ThinkingChip view={thinking} onSelect={handleSetEffort} />
              </>
            ) : null}
            subtitle={welcome && sidebarIsColumn ? headerCopyFor(null, state.connection).subtitle : headerCopy.subtitle}
            status={activeId !== null ? activeStatus : null}
            awaitingQuestion={asking}
            sidebarIsColumn={sidebarIsColumn}
            onShowSidebar={toggleSidebar}
            benchOpen={benchOpen}
            onToggleBench={toggleBench}
            view={view}
            onSelectView={setView}
            onOpenPanel={openPanel}
            fork={forkAction}
            onForkSession={onForkSession}
          />
          <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
          <BuildStampBanner stale={state.buildStampStale} />
          {activePanel === "status" ? <StatusPopover connected={state.connected} onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "help" ? <ShortcutSheet onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "settings" ? (
            <SettingsSheet
              theme={theme}
              onThemeChange={handleThemeChange}
              team={{
                mode: state.teamMode,
                limits: state.teamLimits,
                onLimits: (limits) => store.dispatch({ type: "team_mode", mode: null, limits }),
                pending: state.teamModePending !== null,
                error: state.teamModeError,
                onChange: (mode) => store.dispatch({ type: "team_mode", mode }),
              }}
              // The "Web search" row: the daemon's last answer about the key, the sheet's own
              // failure notice, and the reducer's own "would a request be refused right now"
              // predicate (so Save is greyed exactly then). The key a person types is handed to
              // `onSave` once and is in no state this shell holds -- `ui/WebSearchKey.tsx`.
              webSearch={{
                status: state.webSearchKey.status,
                notice: state.webSearchKey.notice,
                busy: webSearchKeyBusy(state),
                onSave: (key) => store.dispatch({ type: "websearch_key", action: { action: "set", key } }),
                onRemove: () => store.dispatch({ type: "websearch_key", action: { action: "clear" } }),
              }}
              // The "MCP servers" group, built the same way: the daemon's last answer (names, never
              // values), the sheet's own failure notice, the reducer's own busy predicate, and the two
              // actions. The env and header values a person types are handed to `onSave` once, inside
              // the `save` action, and are in no state this shell holds -- `ui/McpServers.tsx`.
              mcpServers={{
                servers: state.mcpServers.servers,
                path: state.mcpServers.path,
                notice: state.mcpServers.notice,
                busy: mcpServersBusy(state),
                onSave: (name, server) => store.dispatch({ type: "mcp_servers", action: { action: "save", name, server } }),
                onRemove: (name) => store.dispatch({ type: "mcp_servers", action: { action: "remove", name } }),
              }}
              // The "Remembered approvals" group, built the same way: the daemon's last answer, the
              // sheet's own failure notice, the reducer's own busy predicate, and the one action. A
              // removal's `id` is the opaque string a reply listed, handed back exactly as received.
              rememberedApprovals={{
                status: state.rememberedApprovals.status,
                items: state.rememberedApprovals.items,
                path: state.rememberedApprovals.path,
                error: state.rememberedApprovals.error,
                busy: rememberedApprovalsBusy(state),
                onRemove: (id) => store.dispatch({ type: "remembered_approvals", action: { action: "remove", id } }),
              }}
              onClose={() => setActivePanel(null)}
            />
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
              {/* The restore banner (the T1c brief): above whatever holds the composer's slot -- the
                  composer itself, or a takeover or notice in its place -- and only in a fork a rewind
                  made. One mount per fork, so each starts with its file list closed. */}
              {restoreMemory === undefined ? null : (
                <RestoreBanner
                  key={restoreMemory.fork}
                  memory={restoreMemory}
                  busy={restoreBusy(state)}
                  onAction={(session, label) => store.dispatch({ type: "undo_restore", session, label })}
                  onDismiss={() => store.dispatch({ type: "dismiss_restore", fork: restoreMemory.fork })}
                />
              )}
              {pending !== undefined ? (
                // Task 13's ruling: the composer is not disabled beside a takeover, it is GONE --
                // this branch is the whole enforcement of that; `Composer` is never mounted
                // alongside `ApprovalTakeover`.
                // `key`: one mount PER APPROVAL, so each queued approval gets its own fresh quiet
                // second before a key can answer it (`ApprovalTakeover`'s arming rule starts at
                // mount) -- without it the second approval would inherit the first one's clock and
                // a keystroke typed as it appeared could answer it unseen.
                <ApprovalTakeover onReview={reviewEdits && (() => reviewEdits(null))} key={pending.approval} pending={pending} queuedCount={activeApprovals.length - 1} onDecide={decide} onDeclineAndStage={declineAndStage} />
              ) : pendingQuestion !== undefined ? (
                // The model's question takes the same slot, behind any approval: one card at a
                // time, the composer gone for as long as it is up. `key`: one mount PER QUESTION,
                // so each starts with empty answers rather than inheriting the last one's.
                <QuestionTakeover
                  key={pendingQuestion.question}
                  pending={pendingQuestion}
                  queuedCount={activeQuestions.length - 1}
                  onAnswer={(answers) => store.dispatch({ type: "question_answer", question: pendingQuestion.question, answers })}
                  onDismiss={() => store.dispatch({ type: "question_dismiss", question: pendingQuestion.question })}
                />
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
            U2 seats them; the macOS-native restyle's T3 closes it until asked for). It renders
            AFTER the transcript column in DOM order deliberately: the Changes panel mounts the
            same `ui/DiffPanel.tsx` the transcript does, and `tests/e2e/diff.spec.ts` scopes its
            assertions to the FIRST `[data-chat-kind="workspace_snapshotted"]`, which stays the
            transcript's own row. */}
        {benchIsColumn ? <div className="min-h-0 min-w-0 border-l border-rule bg-surface-page">{bench_}</div> : null}
      </div>
      {/* The two responsive placements. Rendered outside the grid, as fixed overlays, so opening
          one re-flows nothing -- a sheet appearing must not reshape the transcript underneath it. */}
      {sidebarIsSheet ? (
        <ShellSheet side="left" label="Sessions" onClose={() => setSidebarShown(null)}>
          {sidebar_}
        </ShellSheet>
      ) : null}
      {benchIsSheet ? (
        <ShellSheet side="right" label="Bench" onClose={() => setBenchOwner(null)}>
          {bench_}
        </ShellSheet>
      ) : null}
      {/* The rewind confirmation (the T1c brief), above everything -- the sheets are `z-40`, this is
          `z-50`. Open while `AppState.forks.dialog` is set (`open_rewind`), closed by the reducer when
          the request succeeds or the session changes. Its extra line names the repository when the
          turn's snapshot covers more than the session's folder. */}
      {state.forks.dialog === null ? null : (
        <RewindDialog
          scopeLine={rewindScopeLine(capturedRoots(chatItems).get(state.forks.dialog.turn) ?? null, activeSummary?.cwd ?? "")}
          error={state.forks.dialog.error}
          running={forkRunning(state)}
          onRewind={() => {
            const dialog = state.forks.dialog;
            if (dialog !== null) {
              store.dispatch({ type: "fork_session", session: dialog.session, before_turn: dialog.turn, restore_files: true });
            }
          }}
          onCancel={() => store.dispatch({ type: "close_rewind" })}
        />
      )}
    </div>
  );
}
