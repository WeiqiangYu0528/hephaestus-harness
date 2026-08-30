// The status-bar popover (web-client-plan.md Task 15; spec §6.4): what `/status` used to print
// in the TUI, now a panel `ui/StatusBar.tsx` opens rather than a command anyone types. Every
// fact comes straight off `Connected` (Constraint 10: no invented number) -- `statusFacts` below
// is a pure passthrough, kept separate from the component specifically so this task's own test
// (4) can assert SET-EQUALITY against `Connected` directly, with no DOM at all, the same
// discipline `tui-crate-plan.md` Task 14 already applied to the TUI's own `/status` screen.
import type { ReactElement } from "react";

import type { Connected } from "../runtime/store";
import type { Capability } from "../wire/generated/Capability";

export interface StatusFacts {
  readonly served: readonly Capability[];
  readonly notYetServed: readonly Capability[];
  readonly protocolVersion: number;
  readonly schemaVersion: number;
  readonly serverVersion: string;
  readonly workspace: string | null;
}

/** A pure passthrough -- not a re-derivation. Every field here IS the corresponding `Connected`
 * field, verbatim: a hand-copied typo, a dropped capability, or a swapped version number is
 * exactly the defect `StatusPopover.test.ts`'s set-equality check exists to catch, and a
 * passthrough is the only shape that cannot drift from its own source. */
export function statusFacts(connected: Connected): StatusFacts {
  return {
    served: connected.capabilities.served,
    notYetServed: connected.capabilities.not_yet_served,
    protocolVersion: connected.protocolVersion,
    schemaVersion: connected.schemaVersion,
    serverVersion: connected.serverVersion,
    workspace: connected.workspace,
  };
}

export interface StatusPopoverProps {
  readonly connected: Connected | null;
  readonly onClose: () => void;
}

/** `null` before any handshake at all -- the same "nothing to show yet" honesty every other
 * `*Served`/`*For` selector in this codebase already carries (Constraint 10): no placeholder
 * version numbers, no empty-but-rendered capability list standing in for "unknown." */
export function StatusPopover({ connected, onClose }: StatusPopoverProps): ReactElement | null {
  if (connected === null) {
    return null;
  }
  const facts = statusFacts(connected);
  return (
    <div role="dialog" aria-label="status" data-testid="status-popover">
      <button type="button" onClick={onClose} aria-label="close status">
        ×
      </button>
      <dl>
        <dt>protocol</dt>
        <dd>{facts.protocolVersion}</dd>
        <dt>schema</dt>
        <dd>{facts.schemaVersion}</dd>
        <dt>server</dt>
        <dd>{facts.serverVersion}</dd>
        <dt>workspace</dt>
        <dd>{facts.workspace ?? "(none)"}</dd>
      </dl>
      <ul aria-label="capabilities served" role="list">
        {facts.served.map((c) => (
          <li key={c} data-capability={c} data-capability-served="true">
            {c}
          </li>
        ))}
      </ul>
      <ul aria-label="capabilities not yet served" role="list">
        {facts.notYetServed.map((c) => (
          <li key={c} data-capability={c} data-capability-served="false">
            {c}
          </li>
        ))}
      </ul>
    </div>
  );
}
