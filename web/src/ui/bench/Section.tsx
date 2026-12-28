// Shared section chrome for the plan and the rest of the Bench.
// Section titles and figures align across the column and the narrow sheet.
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
    <section data-bench-panel={name} className="flex flex-col gap-2 border-t border-rule px-[18px] py-4">
      <div className="flex items-baseline justify-between gap-2">
        <h3 className="text-[13px] font-semibold text-strong">{label}</h3>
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
  return <p className="text-[12px] leading-[1.5] text-muted">{children}</p>;
}
