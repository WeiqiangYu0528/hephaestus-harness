/**
 * Page opener: mono kicker, serif h1, one or more muted lede paragraphs, optional rule-separated sources line.
 */
export interface HeroProps {
  /** uppercase mono eyebrow, e.g. "Interactive companion · Lecture 5" */
  kicker?: string;
  title: string;
  /** single lede paragraph */
  sub?: string;
  /** several lede paragraphs (wins over sub) */
  subs?: string[];
  /** slot between the lede and the sources line — usually a "How to use this page" Callout */
  children?: React.ReactNode;
  /** provenance line above the fold rule */
  sources?: React.ReactNode;
}
export function Hero(props: HeroProps): JSX.Element;
