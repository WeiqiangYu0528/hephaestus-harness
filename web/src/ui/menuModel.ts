// The pure half of the shell's header strip and its ⋯ menu (docs/plans/ui-mac-native-plan.md,
// T3). `ui/Header.tsx` and `ui/Menu.tsx` draw what this file decides; nothing here touches React,
// the DOM or the store, so `menuModel.test.ts` can pin every decision with no renderer at all
// (Global Constraint 13: vitest runs in node, no jsdom).
//
// It also carries what the retired `ui/StatusBar.tsx` owned that is still live: the view
// vocabulary (`TRACE_VIEWS`, observability.md §4.1) and the status -> label table
// (`SESSION_STATUS_LABEL`, spec §6.2). The tablist's own keyboard model, `nextTraceView`, did not
// survive -- the two views are two radio items in the ⋯ menu now, and `nextMenuIndex` below is the
// keyboard model for every item in it.
import type { ConnectionStatus, SessionStatus } from "../runtime/store";
import type { SessionSummary } from "../wire/generated/SessionSummary";
import type { ActionState } from "./rewindModel";
import { NEEDS_ANSWER_LABEL, sanitizedTitle } from "./sessionCard";

/** PROVENANCE: NONE -- a closed vocabulary (observability.md §4.1's own two-item table, moved
 * here unchanged from the retired `ui/StatusBar.tsx`), not a measured value; there is nothing to
 * measure. `ui/App.tsx` imports the type rather than inventing a second one. */
export const TRACE_VIEWS = ["transcript", "trace"] as const;
export type TraceView = (typeof TRACE_VIEWS)[number];

/** The three overlay panels the shell can show, one at a time -- `ui/App.tsx`'s own `Panel`,
 * named here because the ⋯ menu is the one component that has to say which of them an item
 * opens. */
export type MenuPanel = "status" | "help" | "settings";

/** PROVENANCE: NONE -- display copy for the closed {@link TRACE_VIEWS} vocabulary (the words the
 * retired tablist showed, unchanged), not a tuned value. A total record, so a third view is a
 * compile error here rather than a silently unlabelled menu row. */
const VIEW_LABEL: { readonly [K in TraceView]: string } = {
  transcript: "Transcript",
  trace: "Trace",
};

/** What one menu row does when chosen: switch the middle column's view, open one of the
 * shell's overlay panels, or fork the session on screen (the T1c brief). Data, not a callback, so a
 * test can assert the mapping without a renderer -- `ui/Menu.tsx` is the one place that turns it into
 * a call. */
export type MenuAction =
  | { readonly kind: "view"; readonly view: TraceView }
  | { readonly kind: "panel"; readonly panel: MenuPanel }
  | { readonly kind: "fork" };

/** The menu's blocks, in render order: the labelled `View` radio group, then (below a separator) the
 * session's own row -- "Fork session", present only when a session is on screen -- then (below
 * another) the three plain items that open panels. */
export type MenuSection = "view" | "session" | "panels";

/** `data-menu-item`'s value: a stable hook for e2e helpers (`web/tests/e2e/helpers.ts`), so a
 * spec never has to scrape the visible copy. */
export type MenuItemId = `view-${TraceView}` | "fork" | "status" | "shortcuts" | "settings";

export interface MenuItem {
  readonly id: MenuItemId;
  readonly label: string;
  /** `menuitemradio` for the two views, `menuitem` for the panel openers (WAI-ARIA APG's menu
   * button pattern). */
  readonly role: "menuitemradio" | "menuitem";
  /** `aria-checked`'s source: whether this view is the one on screen. `null` for a plain
   * `menuitem`, which must not carry `aria-checked` at all. */
  readonly checked: boolean | null;
  readonly section: MenuSection;
  readonly action: MenuAction;
  /** Whether the row is drawn but cannot be chosen (`aria-disabled`, not `disabled`: it stays in the
   * keyboard walk and keeps its tooltip). Only "Fork session" is ever disabled, while a turn runs. */
  readonly disabled: boolean;
  /** The row's tooltip -- why it is disabled -- or `null` when it has nothing to say. */
  readonly tooltip: string | null;
}

/** The ⋯ menu's rows in on-screen order (this order IS the keyboard order -- {@link
 * nextMenuIndex} walks it): the `View` radio group naming `view` as selected, then "Fork session"
 * (the T1c brief: the whole conversation, in a new session) when `fork` says there is a session to
 * fork, then Status, Keyboard shortcuts and Settings. "Keyboard shortcuts" opens the existing help
 * panel, so its action names `help`, not a fourth panel.
 *
 * `fork` is `ui/rewindModel.ts`'s `forkSessionAction` -- whether the row can be chosen and, when it
 * cannot, its tooltip -- or `null` (the default) for no session on screen, which draws no such row at
 * all: there is nothing to fork. */
export function menuItemsFor(view: TraceView, fork: ActionState | null = null): readonly MenuItem[] {
  const viewItems = TRACE_VIEWS.map(
    (candidate): MenuItem => ({
      id: `view-${candidate}`,
      label: VIEW_LABEL[candidate],
      role: "menuitemradio",
      checked: candidate === view,
      section: "view",
      action: { kind: "view", view: candidate },
      disabled: false,
      tooltip: null,
    }),
  );
  const forkItems: MenuItem[] =
    fork === null
      ? []
      : [
          {
            id: "fork",
            label: "Fork session",
            role: "menuitem",
            checked: null,
            section: "session",
            action: { kind: "fork" },
            disabled: !fork.enabled,
            tooltip: fork.tooltip,
          },
        ];
  const panelItem = (id: "status" | "shortcuts" | "settings", label: string, panel: MenuPanel): MenuItem => ({
    id,
    label,
    role: "menuitem",
    checked: null,
    section: "panels",
    action: { kind: "panel", panel },
    disabled: false,
    tooltip: null,
  });
  return [
    ...viewItems,
    ...forkItems,
    panelItem("status", "Status", "status"),
    panelItem("shortcuts", "Keyboard shortcuts", "help"),
    panelItem("settings", "Settings", "settings"),
  ];
}

/** The menu's keyboard model for MOVEMENT (WAI-ARIA APG, menu button): ArrowDown/ArrowUp step to
 * the next/previous row and WRAP at either end, Home/End jump to the first/last. Returns the new
 * index, or `null` for any other key so the caller leaves it unhandled (Enter/Space activate the
 * focused row through the row button's own native click; Escape and Tab are `ui/Menu.tsx`'s own
 * dismissals). `current` is the index of the focused row, or -1 when focus is not on a row yet:
 * from there ArrowDown lands on the first row and ArrowUp on the last, rather than on a row
 * relative to a position that does not exist. Pure, so the model is testable with no DOM. */
export function nextMenuIndex(current: number, key: string, count: number): number | null {
  if (count <= 0) {
    return null;
  }
  const onARow = current >= 0 && current < count;
  switch (key) {
    case "ArrowDown":
      return onARow ? (current + 1) % count : 0;
    case "ArrowUp":
      return onARow ? (current - 1 + count) % count : count - 1;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

/** PROVENANCE: `ui/ModelChip.tsx`'s own Escape ruling and `ui/ApprovalTakeover.tsx`'s F7 fix
 * (adversarial review 2026-08-29) -- a document-level, CAPTURE-phase `keydown` listener that
 * `stopPropagation`s, so `ui/App.tsx`'s Escape listener (which yields to an open menu,
 * `escapeClosureFor`) never also closes a panel for the same keypress. Named as data, exactly as `TAKEOVER_KEYDOWN_LISTENER_OPTIONS` is, so a
 * test can assert `{ capture: true }` survived with no DOM: an inline literal is the shape a
 * `capture: true` -> `capture: false` edit flips with nothing noticing. */
export const MENU_KEYDOWN_LISTENER_OPTIONS = { capture: true } as const;

/** PROVENANCE: NONE -- the four words are `ConnectionStatus`'s own states in the header's
 * vocabulary (ui-mac-native-plan.md D10: "Connected | Reconnecting… | Offline"; "Connecting…" is
 * the one state D10 does not name and `runtime/reducer.ts` does have). `cannot_connect` shares
 * "Offline": it is the terminal form of the same fact (no socket), and `ui/ConnectionBanner.tsx`
 * is where the two are told apart. A total record, so a sixth `ConnectionStatus` variant is a
 * compile error here, not a missing label. */
const CONNECTION_LABEL: { readonly [K in ConnectionStatus["type"]]: string } = {
  connecting: "Connecting…",
  connected: "Connected",
  reconnecting: "Reconnecting…",
  offline: "Offline",
  cannot_connect: "Offline",
};

/** The header subtitle's connection word: one label per `ConnectionStatus` state. */
export function connectionLabel(status: ConnectionStatus): string {
  return CONNECTION_LABEL[status.type];
}

/** The human label for each status (spec §6.2's own vocabulary -- the SAME words the spec and the
 * retired status bar both used, now in SENTENCE case: "Needs approval", not "needs approval"). The
 * header chip is the only reader, and the sidebar's session cards already say "Needs approval" and
 * "Monitoring" (`sessionCard.ts`'s `cardStatusFor`), so one status reads the same in both places.
 * The words did not change, only their capital; `data-session-status` still carries the raw state
 * (`approval`, `working`, ...), which is what the e2e suite and Electron read -- never this text.
 *
 * PROVENANCE: NONE -- these are the vocabulary's own names, not tuned values; there is nothing
 * to measure. The sentence case is the 2026-10-01 polish pass's, from the coordinator's screenshot
 * review: it makes the chip match the sidebar card. A total record (Global Constraint 16(a)'s
 * style), so a seventh `SessionStatus` variant is a compile error here, not a silently-blank
 * label. */
export const SESSION_STATUS_LABEL: { readonly [K in SessionStatus]: string } = {
  approval: "Needs approval",
  input: "Needs input",
  working: "Working",
  failed: "Failed",
  // concurrent-turns-plan.md Task 10 (concurrent-turns.md §9.1 item 2): t3code's sixth state,
  // restored -- "a still-open detached child, no turn of this session's own running."
  monitoring: "Monitoring",
  ready: "Ready",
};

/** The chip's four registers, named for what they MEAN (ui-mac-native-plan.md's colour roles),
 * not for how they look -- `ui/Header.tsx` owns the class string each one maps to. `live` is
 * something happening right now; `accent` is the thing the human must act on; `bad` is failure;
 * `neutral` is a quiet background fact. */
export type StatusChipTone = "live" | "accent" | "bad" | "neutral";

export interface StatusChip {
  readonly label: string;
  readonly tone: StatusChipTone;
}

/** PROVENANCE: NONE -- a closed mapping from the status vocabulary to the plan's colour roles
 * (ui-mac-native-plan.md: `--live` is "happening", `--accent` is the primary action,
 * `--danger` is failure, structure stays greyscale), not a tuned value. `null` means "no chip":
 * `ready` is the idle state and a chip that says "ready" on every quiet session is noise. A
 * total record, so a seventh `SessionStatus` variant is a compile error, not a silently
 * unstyled chip. `monitoring` is the plan's "anything else" row: a quietly running background
 * child is not a fact that needs the human's attention the way `working`/`approval` are, so its
 * chip stays greyscale. The tone names a ROLE; `ui/Header.tsx` decides how a role is drawn (a dot
 * in the role colour, body ink on the tint -- ui-mac-native-plan.md D11). */
const STATUS_CHIP_TONE: { readonly [K in SessionStatus]: StatusChipTone | null } = {
  approval: "accent",
  input: "accent",
  working: "live",
  failed: "bad",
  monitoring: "neutral",
  ready: null,
};

/** The header's status chip, or `null` when there is nothing to say -- no session (`status` is
 * `null` before the entry sequence reaches `ready`) or an idle one. `awaitingQuestion` is whether the
 * session's `approval` status is, in fact, an `ask_user` question (`runtime/reducer.ts`'s
 * `awaitingQuestion`): the chip then reads "Needs your answer" (the sidebar card's own words,
 * `sessionCard.ts`'s `NEEDS_ANSWER_LABEL`) in the same `accent` register. It changes the words and
 * nothing else, and only for `approval` -- the status the header's `data-session-status` still
 * carries is `approval`. */
export function statusChipFor(status: SessionStatus | null, awaitingQuestion = false): StatusChip | null {
  if (status === null) {
    return null;
  }
  const tone = STATUS_CHIP_TONE[status];
  if (tone === null) {
    return null;
  }
  return { label: status === "approval" && awaitingQuestion ? NEEDS_ANSWER_LABEL : SESSION_STATUS_LABEL[status], tone };
}

/** The last path segment of `cwd`, ignoring trailing slashes (`/Users/max/code/` -> `code`); the
 * root path names itself (`/`). Empty only for an empty input. v1 is Unix-only, so `/` is the
 * only separator (CLAUDE.md: "v1 is Unix-only"). */
export function cwdBasename(cwd: string): string {
  const parts = cwd.split("/").filter((part) => part !== "");
  const last = parts.at(-1);
  if (last !== undefined) {
    return last;
  }
  return cwd.startsWith("/") ? "/" : "";
}

/** The title shown when no session is on screen -- the entry sequence has not reached `ready`
 * (or ended in one of its honest-empty states), so there is no session title to show. */
const NO_SESSION_TITLE = "Hephaestus";

/** The title shown for a session the server has not titled yet -- `SessionSummary.title` is
 * `None` until a human prompt reaches the log (docs/design/server-crate.md §5.5), which is
 * always true of a brand-new session. */
const UNTITLED_SESSION_TITLE = "New session";

export interface HeaderCopy {
  readonly title: string;
  readonly subtitle: string;
}

/** The header's two text lines (ui-mac-native-plan.md D10). With a session: its title (or "New
 * session") over `<cwd basename> · <connection>`. With none: "Hephaestus" over the connection
 * word alone -- there is no cwd to name, and a dangling "· Connected" would read as a bug.
 *
 * The title is text a model may have written -- the server derives it from the first human prompt,
 * and for a child session that prompt is the one the parent model wrote -- so it goes through the
 * same sanitizer the sidebar's card titles do (`sessionCard.ts`'s `sanitizedTitle`: `strict`, a
 * bidi override or control character becomes a visible marker). A title that is blank once
 * sanitized is no title, and reads "New session" here exactly as it does on the card. */
export function headerCopyFor(session: Pick<SessionSummary, "title" | "cwd"> | null, connection: ConnectionStatus): HeaderCopy {
  const connectionWord = connectionLabel(connection);
  if (session === null) {
    return { title: NO_SESSION_TITLE, subtitle: connectionWord };
  }
  const folder = cwdBasename(session.cwd);
  return {
    title: sanitizedTitle(session.title) ?? UNTITLED_SESSION_TITLE,
    subtitle: folder === "" ? connectionWord : `${folder} · ${connectionWord}`,
  };
}
