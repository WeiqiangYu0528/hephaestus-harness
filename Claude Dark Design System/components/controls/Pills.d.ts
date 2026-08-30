export type PillItem = string | { id: string; label: string };
/** Mono pill row for switching between versions of the same artefact (v1 → v4, cluster A/B, trace 1–3). */
export interface PillsProps {
  items?: PillItem[];
  current?: string;
  seen?: string[];
  onSelect?: (id: string) => void;
}
export function Pills(props: PillsProps): JSX.Element;
