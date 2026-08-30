/** Code panel with an optional mono caps header tab welded to its top edge. */
export interface CodeBlockProps {
  /** e.g. "crawler.go — one goroutine per page" */
  label?: string;
  children?: React.ReactNode;
}
export function CodeBlock(props: CodeBlockProps): JSX.Element;
/** Syntax token span: kw (terracotta), fn (blue), str (olive), num (orchid), cmt (muted italic). */
export function Tok(props: { kind: 'kw' | 'fn' | 'str' | 'cmt' | 'num'; children?: React.ReactNode }): JSX.Element;
