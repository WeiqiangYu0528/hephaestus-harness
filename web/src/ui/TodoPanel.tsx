// The todo panel (todo-plan.md Task 7, docs/design/todo.md §6.2): a small, glanceable plan card
// fed straight from the store's latest `todo_updated` mirror (`AppState.todos`,
// `runtime/reducer.ts`) -- never from the transcript. `Transcript.tsx` already renders the
// `todo` tool's own call/result card (todo.md §6.2's own opening line: "the transcript already
// shows the tool call ... a second item would render the list twice"), so this component is the
// ONE OTHER place the list is ever drawn -- a persistent surface, not a transcript bubble,
// matching every harness in the corpus that ships one (todo.md §6.2's own opencode/jcode/
// hermes/t3code/deepseek-harness citations).
//
// Behaviour, v1, deliberately small (todo.md §6.2 items 1-4):
//   1. Auto-hides via `todoListIsLive` (`projection/todo.ts`, Global Constraint 19's TypeScript
//      twin of `hephaestus_events::todo_list_is_live`) -- no list, an empty list, or every item
//      done/cancelled all render nothing.
//   2. The four statuses in the panel's own visual language, semantic tokens only
//      (`web/src/ui/README.md`), verbatim from todo.md §6.2 item 2: `text-good` for completed,
//      `text-accent` for in progress, `text-muted` for pending and cancelled (cancelled
//      additionally struck through). No raw hex, no `forge-*`/`ember*`/`status-*` alias.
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
// Placement, REVISED (docs/plans/ui-product-pass.md U4): this is now the bench's PLAN panel --
// the first of the five stacked instruments in the right-hand column (`ui/BenchPanel.tsx`),
// where the original placement note's "this layout has no right-side column to prefer instead"
// no longer holds: the product pass adds exactly that column, and the plan's own Layout section
// names this component as what fills its first slot. Nothing about the DATA or the BEHAVIOUR
// changes -- same mirror, same auto-hide, same four statuses, same non-interactivity, same
// `data-todo-panel`/`data-todo-status` hooks and the same "N of M done" wording
// (`web/tests/e2e/todo.spec.ts` asserts all four, and they are load-bearing). What changes is
// the chrome: the panel now draws `bench/Section.tsx`'s shared instrument frame (mono eyebrow,
// tabular figure, soft divider) instead of its own bordered card, so it reads as one instrument
// in a stack rather than a card floating in the transcript column. No `bg-surface-card` fill any
// more, for that same reason -- the bench column is one face, and a fill per panel would draw
// five boxes inside one box.
import type { ReactElement } from "react";

import { sanitize, todoListIsLive, todoProgress } from "../runtime/store";
import type { TodoItem } from "../wire/generated/TodoItem";
import type { TodoStatus } from "../wire/generated/TodoStatus";
import { BenchSection } from "./bench/Section";

/** The panel's own glyph per status -- decorative only (`aria-hidden`), never the ASCII markers
 * `hephaestus_events::render_todo_list` prints for the model (todo.md §6.2 item 2: "not the
 * ASCII markers -- those are for the model"). A plain `Record` (not a `switch`): the same
 * "missing key is a compile error" shape `DiffPanel.tsx`'s `STATUS_LETTER` already uses for an
 * exhaustive closed set in a file that cannot import `wire/assertNever` (Constraint 14's `ui/`
 * row bars a VALUE import from `wire/`). */
const STATUS_GLYPH: Record<TodoStatus, string> = {
  pending: "☐",
  in_progress: "◐",
  completed: "☑",
  cancelled: "⊘",
};

/** Semantic-token color classes, verbatim from todo.md §6.2 item 2: `text-good` for completed,
 * `text-accent` for in progress, `text-muted` for pending and cancelled. */
const STATUS_COLOR: Record<TodoStatus, string> = {
  pending: "text-muted",
  in_progress: "text-accent",
  completed: "text-good",
  cancelled: "text-muted",
};

/** Row-level presentation beyond color -- the "quiet, glanceable plan" read: the in-progress row
 * carries a soft tinted band (the same "informational band" grammar `DiffPanel.tsx`'s `hunk`
 * class already uses for `bg-tint-accent`), a completed row dims slightly, and a cancelled row
 * dims further still and strikes through -- todo.md §6.2 item 2's own cancelled-only strike,
 * kept exactly (nothing here reassigns a color; this only adds opacity/background/text-decoration
 * on top of {@link STATUS_COLOR}'s fixed assignment). */
const ROW_EMPHASIS: Record<TodoStatus, string> = {
  pending: "",
  in_progress: "-mx-2 rounded-chip bg-tint-accent px-2 py-0.5",
  completed: "opacity-70",
  cancelled: "opacity-50 line-through",
};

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

/** One row: the status glyph, then the sanitized content. `data-todo-status` carries the raw
 * wire status for a test or a stylesheet to key off of, matching `DiffPanel.tsx`'s
 * `data-vcs-status` / `Transcript.tsx`'s `data-chat-kind` idiom. */
function TodoRow({ item }: { readonly item: TodoItem }): ReactElement {
  const safe = sanitizeTodoContent(item.content);
  return (
    <li
      data-todo-status={item.status}
      className={`flex items-start gap-2 text-[12px] leading-[1.45] ${ROW_EMPHASIS[item.status]}`}
    >
      <span aria-hidden="true" className={`${STATUS_COLOR[item.status]} shrink-0 font-label`}>
        {STATUS_GLYPH[item.status]}
      </span>
      <span className={`${STATUS_COLOR[item.status]}`} style={{ whiteSpace: "pre-wrap", overflowWrap: "anywhere" }}>
        {safe}
      </span>
    </li>
  );
}

/** The panel itself (todo.md §6.2, restyled as the bench's PLAN instrument by U4): compact,
 * auto-hiding, non-interactive. Returning `null` when the list is not live is the whole of
 * todo.md §6.2 item 1 and is what `web/tests/e2e/todo.spec.ts` asserts with
 * `expect(panel).toHaveCount(0)` -- `ui/BenchPanel.tsx` reads the SAME predicate
 * ({@link todoPanelVisible}) to decide whether to draw the panel's empty state in this slot
 * instead, so the two never both render and never both stay silent. */
export function TodoPanel({ todos }: TodoPanelProps): ReactElement | null {
  if (todos === null || !todoPanelVisible(todos)) {
    return null;
  }
  return (
    // `data-todo-panel` stays on the OUTERMOST element this component renders (the e2e spec
    // scopes its row and progress-text assertions to it) -- a wrapper around the shared
    // instrument frame, rather than an attribute threaded through `BenchSection`'s props, so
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
