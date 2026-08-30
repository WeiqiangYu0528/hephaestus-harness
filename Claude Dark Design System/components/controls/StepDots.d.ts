/** Numbered circular step selector above a walkthrough diagram. Visited steps keep an accent ring. */
export interface StepDotsProps {
  count: number;
  /** 0-based index of the active step; -1 for "nothing clicked yet" */
  current?: number;
  /** 0-based indices already visited */
  seen?: number[];
  onSelect?: (index: number) => void;
}
export function StepDots(props: StepDotsProps): JSX.Element;
