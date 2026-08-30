/** Takeaway card: serif title, one muted paragraph, mono pill tags naming where the idea recurs. */
export interface PrincipleCardProps {
  title: string;
  children?: React.ReactNode;
  /** uppercase mono tags, e.g. ["GFS","Raft","MapReduce"] */
  tags?: string[];
}
export function PrincipleCard(props: PrincipleCardProps): JSX.Element;
