/**
 * Single multiple-choice question. On answer it marks the right option olive, a wrong pick red, and reveals the explanation.
 */
export interface MCQProps {
  question: string;
  options?: string[];
  /** index of the correct option */
  correct: number;
  /** index the reader picked; null before answering */
  chosen?: number | null;
  explanation?: React.ReactNode;
  onChoose?: (index: number) => void;
}
export function MCQ(props: MCQProps): JSX.Element;
