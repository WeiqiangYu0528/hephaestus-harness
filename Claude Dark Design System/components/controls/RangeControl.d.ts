/** Full-width slider with a mono tick scale underneath — the input half of a calculator demo. */
export interface RangeControlProps {
  min?: number; max?: number; step?: number;
  value: number;
  /** tick labels spread edge to edge, e.g. ["1 MB","2","4","8","16","32","64 MB"] */
  ticks?: string[];
  onChange?: (value: number) => void;
  label?: string;
}
export function RangeControl(props: RangeControlProps): JSX.Element;
