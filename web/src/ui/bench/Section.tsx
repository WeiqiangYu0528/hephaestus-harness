// One panel of the bench (docs/plans/ui-product-pass.md's Layout section: the right column is a
// stack of instrument panels, not a stack of cards). Shared by `ui/BenchPanel.tsx` and
// `ui/TodoPanel.tsx` -- the Plan panel is `TodoPanel` itself, which auto-hides (todo.md §6.2
// item 1) and therefore has to draw its OWN chrome when it is visible, so the chrome lives here
// rather than in either file. A third home for it would be a shared component both import; this
// IS that component.
//
// The instrument grammar, one place:
//   - a mono eyebrow in the label face, uppercased and letter-spaced (PLAN / CHANGES / SKILLS /
//     MCP / CHILDREN) -- `ui/Transcript.tsx`'s own `EYEBROW` idiom, one step quieter;
//   - a figure on the right, tabular mono, in `--steel` (the plan's heat/steel rule: a count is
//     WHERE/WHAT, never something happening -- the only heat on the bench is a running child,
//     and that is a dot on a row, not a figure in an eyebrow);
//   - a soft `--rule` divider between panels, never a stark hairline (the plan's third
//     self-critique).
// No card border and no fill per panel: the bench column is one instrument face, and five
// nested boxes inside a 280px column would read as five unrelated widgets.
import type { ReactElement, ReactNode } from "react";

export interface BenchSectionProps {
  /** The panel's name, written in sentence case and UPPERCASED by the stylesheet -- the same
   * split `ui/Transcript.tsx`'s eyebrows already use, so the source keeps reading as prose. */
  readonly label: string;
  /** The one figure this instrument reads, or `null` for "no reading yet" -- never a fabricated
   * `0` (Global Constraint 10; see `bench/selectors.ts`'s own figure functions). */
  readonly figure: string | null;
  /** `data-bench-panel`'s value: a stable hook for a test or a stylesheet, the same idiom
   * `data-chat-kind`/`data-vcs-status`/`data-todo-status` already establish. */
  readonly name: string;
  readonly children: ReactNode;
}

export function BenchSection({ label, figure, name, children }: BenchSectionProps): ReactElement {
  return (
    <section data-bench-panel={name} className="flex flex-col gap-2 border-b border-rule px-4 py-3.5 last:border-b-0">
      <div className="flex items-baseline justify-between gap-2">
        <h2 className="font-label text-[10px] tracking-[0.14em] text-muted uppercase">{label}</h2>
        {figure !== null ? <span className="tnum shrink-0 font-label text-[11px] text-steel">{figure}</span> : null}
      </div>
      {children}
    </section>
  );
}

/** A panel with nothing to show yet. The plan's copy rule, verbatim: "Empty bench panels say
 * what would fill them" -- so every one of these names the thing that would put a reading on
 * this instrument, in sentence case, with no exclamation and no apology. */
export function BenchEmpty({ children }: { readonly children: ReactNode }): ReactElement {
  return <p className="text-[12px] leading-[1.5] text-muted">{children}</p>;
}
