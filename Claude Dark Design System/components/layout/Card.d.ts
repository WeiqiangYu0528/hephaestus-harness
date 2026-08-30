/**
 * The universal container: raised surface, 1px rule, 8px radius, no shadow.
 */
export interface CardProps {
  /** use the inset code surface instead of the raised one */
  well?: boolean;
  /** dashed strong-rule border, for "bucket"/drop-target panels */
  dashed?: boolean;
  /** override padding (default 24px) */
  pad?: string;
  style?: React.CSSProperties;
  children?: React.ReactNode;
}
export function Card(props: CardProps): JSX.Element;
/** Centres content in the 58rem reading column with the standard gutter. */
export function Shell(props: { children?: React.ReactNode; style?: React.CSSProperties }): JSX.Element;
