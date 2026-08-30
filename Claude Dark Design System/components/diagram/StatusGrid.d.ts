/** Grid of machine cells that flip red as failures land — the fleet-scale hook visual. */
export interface StatusGridProps {
  count?: number;
  cols?: number;
  /** 0-based indices currently failed */
  failed?: number[];
  gap?: number;
}
export function StatusGrid(props: StatusGridProps): JSX.Element;
/** Scrolling mono log that narrates a running simulation. */
export function EventLog(props: { lines?: React.ReactNode[]; maxHeight?: number }): JSX.Element;
