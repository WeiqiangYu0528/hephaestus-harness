export interface BarChartRow { label: string; value: number; display?: string; tone?: 'accent' | 'good' | 'bad' }
/** Horizontal capsule bars with a sans label left and a mono figure right. The system's only chart type. */
export interface BarChartProps {
  rows?: BarChartRow[];
  /** px width of the label column (150–170 in the source) */
  labelWidth?: number;
  /** fix the scale; defaults to the largest row */
  max?: number;
}
export function BarChart(props: BarChartProps): JSX.Element;
