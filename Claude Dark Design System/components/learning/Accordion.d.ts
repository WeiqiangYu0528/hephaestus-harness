export interface AccordionItem { id: string; title: string; body: React.ReactNode }
/** Stack of collapsible failure/edge-case cards. Chevron rotates; body animates its max-height. */
export interface AccordionProps {
  items?: AccordionItem[];
  /** ids currently open — several may be open at once */
  openIds?: string[];
  onToggle?: (id: string) => void;
}
export function Accordion(props: AccordionProps): JSX.Element;
