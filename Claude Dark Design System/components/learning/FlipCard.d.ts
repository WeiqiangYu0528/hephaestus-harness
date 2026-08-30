/** Click-to-flip recall card: serif question on the raised face, muted answer on the inset face. */
export interface FlipCardProps {
  front: React.ReactNode;
  back: React.ReactNode;
  /** small outlined mono tag on the answer face, e.g. "GOTCHA" */
  flag?: string;
  flipped?: boolean;
  onFlip?: () => void;
  /** px height (190 default) */
  height?: number;
}
export function FlipCard(props: FlipCardProps): JSX.Element;
