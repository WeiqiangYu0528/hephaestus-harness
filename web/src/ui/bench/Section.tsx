// One section of the Bench inspector (docs/plans/ui-mac-native-plan.md, T7). The Bench is the
// hidden right-hand column `ui/BenchPanel.tsx` draws: a 44px title row, then five sections --
// Plan, Changes, Skills, MCP, Children -- stacked under hairline `--rule` dividers. Shared by
// `ui/BenchPanel.tsx` and `ui/TodoPanel.tsx`: the Plan section IS `TodoPanel`, which auto-hides
// (todo.md §6.2 item 1) and therefore has to draw its OWN chrome when it is visible, so the
// chrome lives here rather than in either file. A third home for it would be a shared component
// both import; this IS that component.
//
// The section grammar, one place:
//   - a title in 11px semibold `--text-muted`, sentence case -- no uppercase, no letter-spacing,
//     no mono face (the restyle drops the eyebrow idiom: ui-mac-native-plan.md's Type block);
//   - a figure on the right, tabular, in the same muted ink. A count is structure, and structure
//     is greyscale: of the colour roles only liveness, links, failure and the user's own voice
//     are coloured, and none of those is "a number in a heading";
//   - a `border-t border-rule` divider above each section and `px-[14px] py-[10px]` padding. The
//     first section's divider is the hairline under the title row, so the stack needs no border
//     of its own at either end.
// No card border and no fill per section: the Bench is one white column, and five nested boxes
// inside a 360px box would read as five unrelated widgets.
import type { ReactElement, ReactNode } from "react";

export interface BenchSectionProps {
  /** The section's name, written in sentence case exactly as it is shown -- nothing in the
   * stylesheet changes its case. */
  readonly label: string;
  /** The one figure this section reads, or `null` for "no reading yet" -- never a fabricated
   * `0` (Global Constraint 10; see `bench/selectors.ts`'s own figure functions). */
  readonly figure: string | null;
  /** `data-bench-panel`'s value: a stable hook for a test or a stylesheet, the same idiom
   * `data-chat-kind`/`data-vcs-status`/`data-todo-status` already establish. */
  readonly name: string;
  readonly children: ReactNode;
}

export function BenchSection({ label, figure, name, children }: BenchSectionProps): ReactElement {
  return (
    <section data-bench-panel={name} className="flex flex-col gap-2 border-t border-rule px-[14px] py-[10px]">
      <div className="flex items-baseline justify-between gap-2">
        <h3 className="text-[11px] font-semibold text-muted">{label}</h3>
        {figure !== null ? <span className="tnum shrink-0 text-[11px] text-muted">{figure}</span> : null}
      </div>
      {children}
    </section>
  );
}

/** A section with nothing to show yet. The copy rule, unchanged: an empty section says what
 * would fill it, in sentence case, with no exclamation and no apology. Faint ink at 12px --
 * quieter than a section's contents, since there are none. */
export function BenchEmpty({ children }: { readonly children: ReactNode }): ReactElement {
  return <p className="text-[12px] leading-[1.5] text-faint">{children}</p>;
}
