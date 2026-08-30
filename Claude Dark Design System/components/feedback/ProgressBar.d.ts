export interface ProgressSegment { value: number; tone?: 'accent' | 'good' | 'bad' }
/** Thin capsule track used for progress, lease countdowns and good/bad trial splits. */
export interface ProgressBarProps {
  /** 0–100 */
  value?: number;
  tone?: 'accent' | 'good' | 'bad';
  /** track height in px (4 for the sidebar, 10 for a lease, 20 for trial stats) */
  height?: number;
  /** CSS duration; use var(--ease-linear) timing for countdowns */
  duration?: string;
  /** mono caption under the track */
  label?: string;
  /** two-tone split instead of a single fill */
  segments?: ProgressSegment[];
}
export function ProgressBar(props: ProgressBarProps): JSX.Element;
