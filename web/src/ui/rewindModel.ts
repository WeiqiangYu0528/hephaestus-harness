// The pure half of fork and rewind in the page (the T1c brief, 2026-10-06): everything `ui/` decides
// about them, with no React, no DOM and no store, so `rewindModel.test.ts` can pin each decision in
// node (Global Constraint 13: vitest runs with no DOM). `ui/MessageActions.tsx`, `ui/RewindDialog.tsx`,
// `ui/RestoreBanner.tsx`, `ui/Transcript.tsx` and the header's ⋯ menu draw what this file decides.
//
//   - WHEN the actions are available: both message actions and the header's "Fork session" are
//     disabled while this session has a running turn, and "Rewind to here…" also needs a snapshot
//     the client already holds for that message's turn (a `workspace_snapshotted` item whose status
//     is `captured` -- the same row `ui/DiffPanel.tsx` draws, and the same fact the daemon checks
//     before it touches a file). The tooltips are the brief's words.
//   - WHAT the rewind dialog says, and the one extra line when the snapshot covers more than the
//     session's folder.
//   - WHAT the restore banner says in each state, and how much of the file list it shows.
//   - WHERE the "everything above was copied" divider sits in a fork's transcript, and where a
//     message's menu opens.
//
// Every string that came from a repository or a model -- a restored file's path, the snapshot's
// root -- crosses `sanitize(_, "strict")` HERE, so what this file returns is safe to draw as it is.
import type { ChatItem, RestoreMemory } from "../runtime/store";
import { NO_SNAPSHOT_SENTENCE, sanitize } from "../runtime/store";
import type { RestoreSummary } from "../wire/generated/RestoreSummary";
import type { TurnId } from "../wire/generated/TurnId";

/** What a disabled fork or rewind says while a turn runs: the files and the conversation are both
 * changing under it.
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim ("Wait for the turn to
 * finish"); not a tuned value. */
export const WAIT_FOR_TURN_TOOLTIP = "Wait for the turn to finish";

/** What a disabled "Rewind to here…" says when the client holds no captured snapshot for that
 * message's turn. It is the daemon's own `no_snapshot` sentence (`runtime/forks.ts`), so the reason
 * reads the same before a click and after one.
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim; not a tuned value. */
export const NO_SNAPSHOT_TOOLTIP = NO_SNAPSHOT_SENTENCE;

/** One action's state: whether it can be chosen, and -- when it cannot -- why, as the tooltip. */
export interface ActionState {
  readonly enabled: boolean;
  readonly tooltip: string | null;
}

/** Both actions of one human message. */
export interface MessageActionStates {
  readonly fork: ActionState;
  readonly rewind: ActionState;
}

const ENABLED: ActionState = { enabled: true, tooltip: null };
const WAITING: ActionState = { enabled: false, tooltip: WAIT_FOR_TURN_TOOLTIP };
const UNSNAPSHOTTED: ActionState = { enabled: false, tooltip: NO_SNAPSHOT_TOOLTIP };

/** The brief's table, in full. A running turn disables both and wins the tooltip (it is the one
 * reason the person can act on, and a turn that is still running has not captured its snapshot yet
 * either); with the turn idle, fork is always available and rewind needs the captured snapshot.
 *
 * | turn    | snapshot captured | Fork from here | Rewind to here… |
 * |---------|-------------------|----------------|-----------------|
 * | running | either            | disabled: wait | disabled: wait  |
 * | idle    | yes               | enabled        | enabled         |
 * | idle    | no                | enabled        | disabled: none  | */
export function messageActionsFor(input: { readonly turnRunning: boolean; readonly snapshotCaptured: boolean }): MessageActionStates {
  if (input.turnRunning) {
    return { fork: WAITING, rewind: WAITING };
  }
  return { fork: ENABLED, rewind: input.snapshotCaptured ? ENABLED : UNSNAPSHOTTED };
}

/** The header's "Fork session" (the whole conversation): available unless a turn runs. */
export function forkSessionAction(turnRunning: boolean): ActionState {
  return turnRunning ? WAITING : ENABLED;
}

/** One row of a message's action menu. */
export interface MessageMenuItem {
  readonly id: "fork" | "rewind";
  readonly label: string;
  readonly enabled: boolean;
  readonly tooltip: string | null;
}

/** The message menu's two rows, in order, with the brief's names. The ellipsis is the real
 * character, the convention for an item that opens a dialog before it does anything. */
export function messageMenuItems(states: MessageActionStates): readonly MessageMenuItem[] {
  return [
    { id: "fork", label: "Fork from here", enabled: states.fork.enabled, tooltip: states.fork.tooltip },
    { id: "rewind", label: "Rewind to here…", enabled: states.rewind.enabled, tooltip: states.rewind.tooltip },
  ];
}

/** Every turn the transcript holds a CAPTURED snapshot for, with the repository root that snapshot
 * names. A turn with no `workspace_snapshotted` row yet (it has not ended) or one whose status is
 * anything but `captured` is simply absent: the map answers "may this turn be rewound to?" and
 * nothing else. One pass over the rows, so a render that asks it for every message costs one scan,
 * not one per message. */
export function capturedRoots(items: readonly ChatItem[]): ReadonlyMap<TurnId, string> {
  const roots = new Map<TurnId, string>();
  for (const item of items) {
    if (item.kind === "workspace_snapshotted" && item.status.status === "captured") {
      roots.set(item.turn, item.status.root);
    }
  }
  return roots;
}

/** The rewind dialog's title.
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim; not a tuned value. */
export const REWIND_TITLE = "Rewind to this message?";

/** The rewind dialog's body: what a rewind touches, what it leaves alone, that it can be undone, and
 * where the person continues. One paragraph, the brief's text exactly.
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim; not a tuned value. */
export const REWIND_BODY =
  "Every file changed since this message goes back to how it was then: the agent's edits, command side effects and your own edits. " +
  "Files ignored by .gitignore are left alone. The current state is saved first, so you can undo. " +
  "You continue in a new session; this one stays in the sidebar.";

/** `path` without trailing slashes, for comparing two folders. */
function withoutTrailingSlashes(path: string): string {
  return path.replace(/\/+$/, "");
}

/** The dialog's one extra line: present when the snapshot's repository root is not the session's own
 * folder, because then the rewind reaches files outside the folder the person is working in. `null`
 * with no root (no captured snapshot, so the dialog cannot be open for a rewind at all) or when the
 * two are the same folder. Compared as written, trailing slashes aside: the page cannot resolve a
 * symlink, so a folder reached through one reads as different and gets the line -- the safe
 * direction, a warning that was not needed rather than one that is missing. */
export function rewindScopeLine(root: string | null, folder: string): string | null {
  if (root === null || withoutTrailingSlashes(root) === withoutTrailingSlashes(folder)) {
    return null;
  }
  return `This covers the whole repository at ${sanitize(root, "strict").text}, not only this folder.`;
}

/** How many paths the banner lists before it says `+M more`.
 *
 * PROVENANCE: the T1c brief ("the first 20, then '+M more'"). */
export const FILE_LIST_LIMIT = 20;

/** The banner, ready to draw. `paths` are the sanitized first {@link FILE_LIST_LIMIT} paths in the
 * daemon's own order; `more` is how many files are not among them and `moreLabel` its `+M more` (both
 * `0`/`null` when nothing is missing); `action` is the one button offered. */
export interface RestoreBannerView {
  readonly sentence: string;
  readonly action: "undo" | "redo";
  readonly actionLabel: "Undo" | "Redo";
  readonly paths: readonly string[];
  readonly more: number;
  readonly moreLabel: string | null;
  readonly error: string | null;
}

/** How many files a restore changed, or `null` when nobody knows. `files` is a prefix when the
 * change set was over the daemon's cap (`omitted_files` counts the rest), and EMPTY with
 * `truncated: true` and nothing omitted when the list could not be computed at all -- the restore
 * itself still happened (`RestoreSummary`'s own doc). That last shape is "unknown", never `0`: a
 * banner that said "0 files" over a restore that moved some would be the invented fact Global
 * Constraint 10 refuses. */
export function restoredCount(restore: RestoreSummary): number | null {
  if (restore.truncated && restore.files.length === 0 && restore.omitted_files === 0) {
    return null;
  }
  return restore.files.length + restore.omitted_files;
}

/** The banner's sentence for files that went back. */
function restoredSentence(count: number | null): string {
  if (count === null) {
    return "Files restored to how they were before this message.";
  }
  return count === 1 ? "1 file restored to how it was before this message." : `${count} files restored to how they were before this message.`;
}

/** The banner's sentence once the restore has been undone. */
function undoneSentence(count: number | null): string {
  if (count === null) {
    return "Undone: files put back.";
  }
  return `Undone: ${count} ${count === 1 ? "file" : "files"} put back.`;
}

/** What the banner above a fork's composer draws, for the restore the client remembers. Restored: the
 * count and **Undo**. Undone: `Undone: N files put back.` and **Redo**. The count is the files the
 * LAST call changed -- an undo's own list, not the rewind's -- since that is what the sentence is
 * about. */
export function restoreBannerFor(memory: RestoreMemory): RestoreBannerView {
  const { restore, undone } = memory;
  const count = restoredCount(restore);
  const more = Math.max(0, restore.files.length - FILE_LIST_LIMIT) + restore.omitted_files;
  return {
    sentence: undone ? undoneSentence(count) : restoredSentence(count),
    action: undone ? "redo" : "undo",
    actionLabel: undone ? "Redo" : "Undo",
    paths: restore.files.slice(0, FILE_LIST_LIMIT).map((file) => sanitize(file.path, "strict").text),
    more,
    moreLabel: more > 0 ? `+${more} more` : null,
    error: memory.error,
  };
}

/** Where a fork's divider goes in its transcript: the index of the row it sits BEFORE -- one past the
 * last row whose `seq` is at or below `at`, the last event copied from the source. A copied event
 * keeps the `Seq` it had in the source, so a row the fork's own events produced has a larger one,
 * and a row this client authored (a notice, a local echo) has none and is never a reason to move the
 * line. `null` while no copied row is on screen yet, when there is nothing above to talk about.
 * While the copied events are still replaying in, the last copied row so far is the last row and the
 * divider rides the tail, settling in place as the rest arrive. */
export function forkDividerIndex(items: readonly { readonly seq?: number | undefined }[], at: number): number | null {
  let last: number | null = null;
  for (let i = 0; i < items.length; i += 1) {
    const seq = items[i]?.seq;
    if (seq !== undefined && seq <= at) {
      last = i;
    }
  }
  return last === null ? null : last + 1;
}

/** The divider's words, for the source session's name (its title, or its short id).
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief ("Forked from <source title> · everything
 * above was copied"); not a tuned value. */
export function forkDividerText(sourceName: string): string {
  return `Forked from ${sourceName} · everything above was copied`;
}

/** A message menu's size and the room it keeps from the window's edge, in CSS pixels. The menu is two
 * 32px rows and a 4px pad each side; its width fits "Rewind to here…" at 13px with the row padding.
 *
 * PROVENANCE: NONE -- chosen to fit the two rows `ui/MessageActions.tsx` draws, not measured; the
 * 8px edge and 4px gap are the other popovers' own (`ui/Menu.tsx`'s `mt-1`, the 8px a sheet keeps
 * from the window). */
export const MESSAGE_MENU_SIZE = { width: 184, height: 80 } as const;

/** Where a message's menu opens. */
export interface MenuPlacement {
  readonly left: number;
  /** Set when the menu opens below the button; `null` when it flips above. */
  readonly top: number | null;
  /** Set when the menu flips above the button; `null` when it opens below. */
  readonly bottom: number | null;
}

const MENU_EDGE = 8;
const MENU_GAP = 4;

/** Opens the menu below the button with its right edge on the button's, and flips it above when it
 * would not fit below; it is clamped inside the window's left and right edges. The menu is
 * `position: fixed`, because the transcript's own scroll container would clip an absolutely placed
 * one at its top and bottom edges -- exactly where the first and the last message sit -- so the
 * button's rectangle is measured when the menu opens and the place is decided here. */
export function menuPlacement(
  anchor: { readonly top: number; readonly bottom: number; readonly right: number },
  viewport: { readonly width: number; readonly height: number },
  size: { readonly width: number; readonly height: number },
): MenuPlacement {
  const left = Math.max(MENU_EDGE, Math.min(anchor.right - size.width, viewport.width - size.width - MENU_EDGE));
  const fitsBelow = viewport.height - anchor.bottom - MENU_GAP >= size.height + MENU_EDGE;
  return fitsBelow
    ? { left, top: anchor.bottom + MENU_GAP, bottom: null }
    : { left, top: null, bottom: viewport.height - anchor.top + MENU_GAP };
}
