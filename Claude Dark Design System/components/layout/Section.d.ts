/** Numbered content section: mono eyebrow, serif h2, muted lede, then content. Rule on top except the first. */
export interface SectionProps {
  id?: string;
  /** "03 — Capacity story" */
  eyebrow?: string;
  title?: string;
  lede?: string;
  /** drop the top rule (first section on the page) */
  first?: boolean;
  children?: React.ReactNode;
}
export function Section(props: SectionProps): JSX.Element;
/** Serif h3 divider inside a Section. */
export function Subhead(props: { children?: React.ReactNode }): JSX.Element;
/** Equal-column grid; 2 cols uses 16px gap, 3+ uses 12px. */
export function Grid(props: { cols?: number; children?: React.ReactNode }): JSX.Element;
