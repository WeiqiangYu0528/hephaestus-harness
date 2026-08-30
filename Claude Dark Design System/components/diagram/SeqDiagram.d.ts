export interface SeqPacket { show?: boolean; /** 0–100 across the lane */ pos?: number; lost?: boolean }
/** Columns of NodeBoxes separated by dashed network lanes carrying a travelling packet dot. */
export interface SeqDiagramProps {
  /** one array of NodeBox elements per column (2 or 3 columns in the source) */
  columns?: React.ReactNode[][];
  /** one entry per lane, i.e. columns.length - 1 */
  packets?: SeqPacket[];
  /** px width of each lane (68 for two columns, 46 for three) */
  laneWidth?: number;
}
export function SeqDiagram(props: SeqDiagramProps): JSX.Element;
