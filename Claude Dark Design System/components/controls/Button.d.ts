/**
 * The only button in the system: terracotta solid for the one primary action, ghost for everything else.
 */
export interface ButtonProps {
  variant?: 'solid' | 'ghost';
  /** ghost only — selected state: accent border + accent text on the well surface */
  active?: boolean;
  disabled?: boolean;
  onClick?: () => void;
  style?: React.CSSProperties;
  children?: React.ReactNode;
}
export function Button(props: ButtonProps): JSX.Element;
/** Wrapping flex row, 8px gap, 16px block margin. */
export function ButtonRow(props: { children?: React.ReactNode }): JSX.Element;
