/**
 * Readout tile: uppercase mono label over a bold serif number. Goes good/bad to editorialise a calculation.
 */
export interface StatCardProps {
  label: string;
  value: React.ReactNode;
  tone?: 'default' | 'good' | 'bad';
  /** lg = 24px figure (calculator readout), sm = 19px (reference table) */
  size?: 'lg' | 'sm';
}
export function StatCard(props: StatCardProps): JSX.Element;
/** Flex row of large StatCards. */
export function StatRow(props: { children?: React.ReactNode }): JSX.Element;
/** Grid of small StatCards. */
export function StatGrid(props: { cols?: number; children?: React.ReactNode }): JSX.Element;
