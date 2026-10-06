// The pure half of the Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06):
// everything `ui/RememberedApprovals.tsx` decides about WHAT a row says and WHICH group it sits in,
// with no React, no DOM and no clock read, so `rememberedModel.test.ts` can pin each decision in node
// (Global Constraint 13: vitest runs with no DOM). `ui/RememberedApprovals.tsx` draws what this file
// decides and owns the one piece of local state (the armed Remove).
//
// THE CLOCK. Nothing here reads one: the age on a row's second line takes `nowMs` as an argument,
// through the same `relativeTime` the sidebar's card tooltip uses (`ui/sessionCard.ts`), and the one
// caller with a clock is `ui/Sidebar.tsx`'s `useNowMs`, which the section's component borrows.
//
// THE `id` IS NEVER READ HERE. A row model carries it, as the one value the Remove buttons hand back,
// and nothing below parses it, builds one or puts it in a string a person reads. Every other string
// a row shows came from the daemon and, behind it, from a command the MODEL wrote or a URL it chose,
// so each goes through the same strict sanitizer the transcript uses (`sanitize`) before it is
// anything but data.
import { sanitize } from "../runtime/store";
import type { RememberedApproval } from "../wire/generated/RememberedApproval";
import type { RememberedKind } from "../wire/generated/RememberedKind";
import { relativeTime } from "./sessionCard";

function clean(text: string): string {
  return sanitize(text, "strict").text;
}

/** The groups' top-to-bottom order: commands, then websites, then the search provider -- the order
 * the daemon lists them in, and the order of the kind's own spelling on the wire. A total list over
 * `RememberedKind` (a test pins it against the heading record), so a kind the protocol grows is a
 * compile error in {@link KIND_HEADING} and a failing test here, not a silently unlisted group.
 *
 * PROVENANCE: the T2b brief -- "Commands (`bash`), Websites (`webfetch`), Web search (`websearch`)",
 * in that order. */
export const REMEMBERED_KIND_ORDER: readonly RememberedKind[] = ["bash", "webfetch", "websearch"];

/** What each kind's group is headed, as a total record (this codebase's closed-set convention): a
 * dropped or extra `RememberedKind` is a compile error here, not a silently blank heading.
 *
 * PROVENANCE: NONE -- display copy, not a tuned value. The three words are the brief's own. */
export const KIND_HEADING: { readonly [K in RememberedKind]: string } = {
  bash: "Commands",
  webfetch: "Websites",
  websearch: "Web search",
};

/** The one line under the section's title.
 *
 * PROVENANCE: NONE -- display copy; the brief's own wording. */
export const SECTION_BLURB = "What you approved with Allow always. Remove an entry to be asked again.";

/** Shown instead of the list when the daemon has answered and nothing is remembered.
 *
 * PROVENANCE: NONE -- display copy; the brief's own wording. */
export const EMPTY_TEXT = "Nothing is remembered yet. Choose Allow always on an approval and it appears here.";

/** What a command's row adds to its label: a command is remembered as a PREFIX (`git push`), which
 * covers any arguments after it, and the row says so.
 *
 * PROVENANCE: the T2b brief -- "for a command, the label followed by ` …`, since the prefix covers
 * any arguments". */
export const COMMAND_ELLIPSIS = " …";

/** The line under the list: where the approvals are stored. `path` is the daemon's own answer,
 * sanitized.
 *
 * PROVENANCE: NONE -- display copy; the brief asks for "a footer line [that] shows the file path the
 * answer carries, as the MCP section does", and leaves the words to this file. */
export function storedInLine(path: string): string {
  return `Stored in ${clean(path)}.`;
}

/** One list row, derived from what the daemon reported. */
export interface RememberedRowModel {
  /** The store's own key, opaque: handed back to the daemon by Remove and used as React's key, and
   * nothing else -- never parsed, shown or built. */
  readonly id: string;
  readonly kind: RememberedKind;
  /** The sanitized label alone: what the Remove button's accessible name is built from. */
  readonly label: string;
  /** What the row shows in the monospace style: the label, and for a command the label followed by
   * {@link COMMAND_ELLIPSIS}. */
  readonly text: string;
  /** The muted second line: "In this project · remembered 2d ago" for a command, "Remembered 2d ago"
   * for the others. */
  readonly detail: string;
}

/** The muted second line of a row. A command is remembered per project, and the daemon lists only the
 * project it is serving, so the line says "In this project"; a website or the search provider is
 * remembered for every project, so it says only when. `pinnedAt` is the wire's milliseconds; the age
 * is the sidebar's own `relativeTime` ("just now", "5m ago", "3h ago", "2d ago").
 *
 * PROVENANCE: NONE -- display copy; the brief's own wording, with the sidebar's age spelling. */
export function detailLine(kind: RememberedKind, pinnedAtMs: number, nowMs: number): string {
  const age = relativeTime(nowMs, pinnedAtMs);
  return kind === "bash" ? `In this project · remembered ${age}` : `Remembered ${age}`;
}

/** The row for one remembered approval. */
export function rowOf(item: RememberedApproval, nowMs: number): RememberedRowModel {
  const label = clean(item.label);
  return {
    id: item.id,
    kind: item.kind,
    label,
    text: item.kind === "bash" ? `${label}${COMMAND_ELLIPSIS}` : label,
    detail: detailLine(item.kind, item.pinned_at, nowMs),
  };
}

/** One heading and the rows under it. */
export interface RememberedGroup {
  readonly kind: RememberedKind;
  readonly heading: string;
  readonly rows: readonly RememberedRowModel[];
}

/** The list as the section draws it: one group per kind that HAS rows, in {@link REMEMBERED_KIND_ORDER},
 * each row in the order the daemon gave it (a stable partition by kind, so the daemon's own order
 * within a kind -- this project's prefixes in key order, hosts by scope -- is never re-sorted here).
 * A kind with no rows has no group, so no heading is shown over nothing. */
export function groupsOf(items: readonly RememberedApproval[], nowMs: number): readonly RememberedGroup[] {
  const groups: RememberedGroup[] = [];
  for (const kind of REMEMBERED_KIND_ORDER) {
    const rows = items.filter((item) => item.kind === kind).map((item) => rowOf(item, nowMs));
    if (rows.length > 0) {
      groups.push({ kind, heading: KIND_HEADING[kind], rows });
    }
  }
  return groups;
}

// ---------------------------------------------------------------------------------------
// The two-step Remove: the MCP rows' own confirm (`ui/McpServers.tsx`), which is the sidebar's
// delete-session pattern. One click ARMS a row; only a click on its Confirm removes it.
// ---------------------------------------------------------------------------------------

/** The two-step Remove's whole state: the id whose Remove has been clicked once and awaits its second
 * click, or `null` when no row is armed. At most one row is armed at a time. */
export type Armed = string | null;

/** What a click on a row's Confirm button does: the id to send `remove` for -- the ARMED one, and
 * only it -- and the state left behind, which is always disarmed. A Confirm for any other id sends
 * nothing: removal is the second click of a pair, never a first. */
export function confirmRemoval(armed: Armed, id: string): { readonly armed: Armed; readonly remove: string | null } {
  return { armed: null, remove: armed === id ? id : null };
}

/** The armed id as the list should honour it: only while its row is still listed, so an entry that
 * left the list (this Remove's own answer, or another client's) and came back does not return
 * already armed. */
export function armedAmong(items: readonly RememberedApproval[], armed: Armed): Armed {
  return armed !== null && items.some((item) => item.id === armed) ? armed : null;
}

/** The three click handlers of the two-step Remove, over the armed state's setter and the one action
 * that removes. Hook-free, so a no-DOM test can drive the whole click sequence
 * (`ui/RememberedApprovals.tsx` hands it `useState`'s pair): Remove arms and sends nothing, Cancel
 * disarms and sends nothing, Confirm sends the armed id's removal and disarms. */
export function removeHandlers(
  armed: Armed,
  setArmed: (armed: Armed) => void,
  onRemove: (id: string) => void,
): {
  readonly onRequestRemove: (id: string) => void;
  readonly onConfirmRemove: (id: string) => void;
  readonly onCancelRemove: () => void;
} {
  return {
    onRequestRemove: (id) => setArmed(id),
    onConfirmRemove: (id) => {
      const step = confirmRemoval(armed, id);
      setArmed(step.armed);
      if (step.remove !== null) {
        onRemove(step.remove);
      }
    },
    onCancelRemove: () => setArmed(null),
  };
}

/** The Remove button's accessible name for a row: "remove git push". */
export function removeName(row: RememberedRowModel): string {
  return `remove ${row.label}`;
}

/** The armed row's Confirm button's accessible name: "confirm remove git push". */
export function confirmName(row: RememberedRowModel): string {
  return `confirm remove ${row.label}`;
}

/** The armed row's Cancel button's accessible name: "cancel remove git push". */
export function cancelName(row: RememberedRowModel): string {
  return `cancel remove ${row.label}`;
}
