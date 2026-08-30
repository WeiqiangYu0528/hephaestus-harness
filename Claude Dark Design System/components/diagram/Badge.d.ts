/** Tiny uppercase mono role marker pinned to a node — "PRIMARY", "LEADER", "STALE". */
export interface BadgeProps {
  children?: React.ReactNode;
  tone?: 'accent' | 'good' | 'bad';
  /** outlined instead of filled — for annotations rather than live roles */
  outline?: boolean;
}
export function Badge(props: BadgeProps): JSX.Element;
