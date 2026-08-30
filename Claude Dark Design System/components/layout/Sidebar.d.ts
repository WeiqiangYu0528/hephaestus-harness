export interface SidebarNavItem { id: string; label: string; }
/**
 * Fixed 240px left rail: serif brand, numbered section nav, mastery progress bar.
 * @startingPoint section="Layout" subtitle="Fixed left rail with numbered nav and progress" viewport="700x400"
 */
export interface SidebarProps {
  /** Brand text; newlines render as line breaks. No logo mark exists in this brand. */
  brand: string;
  items?: SidebarNavItem[];
  /** id of the section currently in view */
  current?: string;
  /** ids of sections marked mastered */
  done?: string[];
  /** overrides the default "n / m mastered" label */
  progressLabel?: string;
  showProgress?: boolean;
  onNavigate?: (id: string, e: React.MouseEvent) => void;
}
export function Sidebar(props: SidebarProps): JSX.Element;
