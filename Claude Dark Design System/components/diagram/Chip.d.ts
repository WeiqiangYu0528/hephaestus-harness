/** Rounded mono chip identifying an actor (client, server, term) with a coloured outline. */
export interface ChipProps {
  children?: React.ReactNode;
  /** default neutral; accent and info (blue) distinguish two concurrent clients */
  tone?: 'default' | 'accent' | 'info' | 'good' | 'bad';
  /** mono by default; set false for sentence-case labels */
  mono?: boolean;
  /** small muted second line, e.g. "term 7" */
  sub?: React.ReactNode;
}
export function Chip(props: ChipProps): JSX.Element;
/** Wrapping row of chips, 10px gap. */
export function ChipRow(props: { children?: React.ReactNode }): JSX.Element;
