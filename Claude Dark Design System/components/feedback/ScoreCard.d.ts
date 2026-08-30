/** Self-test result: big serif fraction plus one line of honest feedback. */
export interface ScoreCardProps {
  score: number; total: number;
  /** e.g. "Clean sweep — you’ve genuinely got this." */
  message?: string;
  show?: boolean;
}
export function ScoreCard(props: ScoreCardProps): JSX.Element;
