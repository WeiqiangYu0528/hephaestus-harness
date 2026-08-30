/** Bordered matrix table — mono uppercase headers on the well surface, cells on the raised surface. */
export interface DataTableProps {
  columns?: React.ReactNode[];
  rows?: React.ReactNode[][];
  /** treat the first cell of each row as a left-aligned row header */
  rowHeaders?: boolean;
}
export function DataTable(props: DataTableProps): JSX.Element;
