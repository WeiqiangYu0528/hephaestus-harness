/**
 * A machine in a diagram: bold sans name, optional mono sub-line, four states.
 */
export interface NodeBoxProps {
  label: React.ReactNode;
  /** mono second line, e.g. "chunk 2ef0 → Linux file" */
  sub?: React.ReactNode;
  state?: 'idle' | 'hot' | 'broken' | 'good';
  /** 2px border, for a node holding shared state */
  strong?: boolean;
  style?: React.CSSProperties;
}
export function NodeBox(props: NodeBoxProps): JSX.Element;
