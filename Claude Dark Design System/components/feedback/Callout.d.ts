/**
 * Inset aside with a 3px accent left edge — the house device for "from the paper", "why this matters", "how to use this page".
 */
export interface CalloutProps {
  tone?: 'accent' | 'good' | 'bad';
  style?: React.CSSProperties;
  children?: React.ReactNode;
}
export function Callout(props: CalloutProps): JSX.Element;
