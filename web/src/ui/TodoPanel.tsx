// The todo panel (todo-plan.md Task 7, docs/design/todo.md §6.2): a small, glanceable plan fed
// straight from the store's latest `todo_updated` mirror (`AppState.todos`, `runtime/reducer.ts`)
// -- never from the transcript. `Transcript.tsx` already renders the `todo` tool's own call/result
// card (todo.md §6.2's own opening line: "the transcript already shows the tool call ... a second
// item would render the list twice"), so this component is the ONE OTHER place the list is ever
// drawn -- a persistent surface, not a transcript bubble, matching every harness in the corpus
// that ships one (todo.md §6.2's own opencode/jcode/hermes/t3code/deepseek-harness citations).
//
// Behaviour, v1, deliberately small (todo.md §6.2 items 1-4):
//   1. Auto-hides via `todoListIsLive` (`projection/todo.ts`, Global Constraint 19's TypeScript
//      twin of `hephaestus_events::todo_list_is_live`) -- no list, an empty list, or every item
//      done/cancelled all render nothing.
//   2. The four statuses, each led by its own marker (below) -- decorative glyphs, never the ASCII
//      markers `hephaestus_events::render_todo_list` prints for the model (todo.md §6.2 item 2:
//      "not the ASCII markers -- those are for the model"). The colours follow the macOS restyle's
//      colour roles (docs/plans/ui-mac-native-plan.md), which supersede todo.md §6.2 item 2's
//      original `text-accent`-for-in-progress: `--good` for done, `--live` for the in-progress
//      spinner (it IS something happening right now), greyscale for pending and cancelled.
//   3. One progress line, "N of M done" (`projection/todo.ts`'s `todoProgress`).
//   4. Not interactive -- no checkbox, no click handler; the list is the model's own write, and
//      a human edit would be a write path with no protocol method behind it (todo.md §6.1).
//
// Constraint 20: `content` is model-authored text reaching a human-read surface, so it goes
// through the SAME sanitizer `DiffPanel.tsx`/`ToolCard.tsx` apply to server-authored text --
// `strict` profile (there is no `renderAnsi` pipeline to defer to here, the same reasoning diff
// text uses) -- before it is ever interpolated into markup. No `dangerouslySetInnerHTML`, no
// markdown, no highlighter.
//
// Placement (docs/plans/ui-mac-native-plan.md T7): this is the Bench's PLAN section -- the first
// of the five stacked sections in the right-hand inspector (`ui/BenchPanel.tsx`). Nothing about
// the DATA or the BEHAVIOUR changes -- same mirror, same auto-hide, same four statuses, same
// non-interactivity, same `data-todo-panel`/`data-todo-status` hooks and the same "N of M done"
// wording (`web/tests/e2e/todo.spec.ts` asserts all four, and they are load-bearing). The panel
// draws `bench/Section.tsx`'s shared section frame, so it reads as one section in a stack rather
// than a card floating in the transcript column.
import type { ReactElement } from "react";

import { sanitize, todoListIsLive, todoProgress } from "../runtime/store";
import type { TodoItem } from "../wire/generated/TodoItem";
import type { TodoStatus } from "../wire/generated/TodoStatus";
import { BenchSection } from "./bench/Section";
import { ICON_STROKE, IconCheck, IconClose, IconSpinner } from "./icons";

/** The glyph a row leads with: a tick, the spinner, an empty ring, or a cross. */
export type TodoMarker = "check" | "spinner" | "circle" | "cross";

export interface TodoRowStyle {
  readonly marker: TodoMarker;
  /** Classes on the marker itself -- its colour, and for the spinner its motion. */
  readonly markerClass: string;
  /** Classes on the row's text. */
  readonly textClass: string;
}

/** One style per status, a `Record` over the closed `TodoStatus` set (not a `switch`): a fifth
 * status is a compile error here, the same "missing key is a compile error" shape
 * `DiffPanel.tsx`'s `STATUS_LETTER` uses for an exhaustive set in a file that cannot import
 * `wire/assertNever` (Constraint 14's `ui/` row bars a VALUE import from `wire/`).
 *
 * - done: a `--good` tick, the text muted and struck through;
 * - in progress: the `--live` spinner (`motion-reduce:animate-none`: `index.css`'s reduced-motion
 *   rule shortens durations but cannot stop an infinite animation, so the spinner is switched off
 *   outright and the arc stays still), the text in strong ink -- it is the row to read;
 * - pending: an empty 12px ring in `--rule-strong`, the text in body ink;
 * - cancelled: a faint cross, the text muted and struck through. Done and cancelled share the
 *   text treatment on purpose and differ in the marker, which is the one place a tick and a cross
 *   cannot be confused.
 *
 * PROVENANCE: NONE -- presentation, not a tuned value; the statuses are todo.md §2's closed set
 * and the treatments are the T7 brief's (docs/plans/ui-mac-native-plan.md). */
export const TODO_ROW_STYLE: Record<TodoStatus, TodoRowStyle> = {
  pending: { marker: "circle", markerClass: "border border-rule-strong", textClass: "text-body" },
  in_progress: { marker: "spinner", markerClass: "animate-spin text-live motion-reduce:animate-none", textClass: "text-strong" },
  completed: { marker: "check", markerClass: "text-good", textClass: "text-muted line-through" },
  cancelled: { marker: "cross", markerClass: "text-faint", textClass: "text-muted line-through" },
};

/** The size of the tick, spinner and cross beside the row's 13px text.
 *
 * PROVENANCE: the T7 brief (docs/plans/ui-mac-native-plan.md): the done tick is 13px, and the
 * other two glyphs match it so the three markers read as one column. */
const MARK_SIZE = 13;

export interface TodoPanelProps {
  /** The store's latest accepted list for the active session, or `null` when none exists yet
   * (`AppState.todos`, `runtime/reducer.ts`). This component holds no session id and reads no
   * store itself (Global Constraint 14) -- `ui/App.tsx` hands it the already-resolved value, the
   * same precomputed-prop shape `ImageRenderContext`/`DiffRenderContext` already use. */
  readonly todos: readonly TodoItem[] | null;
}

/** "N of M done" (todo.md §6.2 item 3). Exported so a test can assert the wording with no
 * render involved -- the same shape as `DiffPanel.tsx`'s `diffCollapsedLine`. */
export function todoProgressLine(todos: readonly TodoItem[]): string {
  const { done, total } = todoProgress(todos);
  return `${done} of ${total} done`;
}

/** Whether the panel should render anything at all for `todos` -- exported for the same reason
 * as {@link todoProgressLine}: a test asserts this with no render, no DOM. Delegates entirely to
 * `todoListIsLive` (`projection/todo.ts`, Global Constraint 19): `null` (no session, or no
 * `todo` call has ever landed) and an empty/all-resolved list are both "no." */
export function todoPanelVisible(todos: readonly TodoItem[] | null): boolean {
  return todos !== null && todoListIsLive(todos);
}

/** Constraint 20: the sanitizer, `strict` profile -- the same choice `DiffPanel.tsx`'s
 * `DiffText`/file-path rows and `ToolCard.tsx` make for server/model-authored text with no
 * `renderAnsi` pipeline of its own. Exported so a test can prove it actually runs against todo
 * content specifically (a `U+202E` bidi override, say) with no render involved. */
export function sanitizeTodoContent(content: string): string {
  return sanitize(content, "strict").text;
}

/** A row's leading marker, decorative (`aria-hidden`). Its box is one 18px text line tall and
 * 13px wide, so a 12px ring and a 13px glyph both centre on the first line of a row whose text
 * wraps. A `switch` over the closed {@link TodoMarker} set. */
function Marker({ status }: { readonly status: TodoStatus }): ReactElement {
  const { marker, markerClass } = TODO_ROW_STYLE[status];
  let glyph: ReactElement;
  switch (marker) {
    case "check":
      glyph = <IconCheck size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className={markerClass} />;
      break;
    case "spinner":
      glyph = <IconSpinner size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className={markerClass} />;
      break;
    case "cross":
      glyph = <IconClose size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className={markerClass} />;
      break;
    case "circle":
      glyph = <span aria-hidden="true" className={`block h-3 w-3 rounded-full ${markerClass}`} />;
      break;
  }
  return <span className="flex h-[18px] w-[13px] shrink-0 items-center justify-center">{glyph}</span>;
}

/** One row: the status marker, then the sanitized content. `data-todo-status` carries the raw
 * wire status for a test or a stylesheet to key off of, matching `DiffPanel.tsx`'s
 * `data-vcs-status` / `Transcript.tsx`'s `data-chat-kind` idiom. */
function TodoRow({ item }: { readonly item: TodoItem }): ReactElement {
  const safe = sanitizeTodoContent(item.content);
  return (
    <li data-todo-status={item.status} className="flex items-start gap-2 text-[13px] leading-[18px]">
      <Marker status={item.status} />
      <span className={`min-w-0 ${TODO_ROW_STYLE[item.status].textClass}`} style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
        {safe}
      </span>
    </li>
  );
}

/** The panel itself (todo.md §6.2, drawn as the Bench's PLAN section): compact, auto-hiding,
 * non-interactive. Returning `null` when the list is not live is the whole of todo.md §6.2 item 1
 * and is what `web/tests/e2e/todo.spec.ts` asserts with `expect(panel).toHaveCount(0)` --
 * `ui/BenchPanel.tsx` reads the SAME predicate ({@link todoPanelVisible}) to decide whether to
 * draw the section's empty state in this slot instead, so the two never both render and never
 * both stay silent. */
export function TodoPanel({ todos }: TodoPanelProps): ReactElement | null {
  if (todos === null || !todoPanelVisible(todos)) {
    return null;
  }
  return (
    // `data-todo-panel` stays on the OUTERMOST element this component renders (the e2e spec
    // scopes its row and progress-text assertions to it) -- a wrapper around the shared section
    // frame, rather than an attribute threaded through `BenchSection`'s props, so
    // `bench/Section.tsx` stays a frame and knows nothing about the todo domain.
    <div data-todo-panel>
      <BenchSection name="plan" label="Plan" figure={todoProgressLine(todos)}>
        <ul className="flex flex-col gap-1">
          {todos.map((item, i) => (
            // Todo items have no other stable identity than their position (todo.md §2.1: order
            // is identity, no `id`) -- the same "no id" ruling `render_todo_list`'s own 1-based
            // numbering already relies on.
            <TodoRow key={i} item={item} />
          ))}
        </ul>
      </BenchSection>
    </div>
  );
}
