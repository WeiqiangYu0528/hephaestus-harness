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
    <div
      role="dialog"
      aria-label="status"
      data-testid="status-popover"
      className="forge-scroll fixed top-14 right-4 z-20 max-h-[calc(100vh-4.5rem)] w-80 overflow-y-auto rounded-md border border-forge-600 bg-forge-800 p-4 text-sm shadow-xl shadow-black/50"
    >
      <div className="mb-3 flex items-center justify-between">
        <span className="font-display text-base text-forge-100">status</span>
        <button type="button" onClick={onClose} aria-label="close status" className="rounded-sm px-1.5 text-forge-400 hover:bg-forge-700 hover:text-forge-100">
          ×
        </button>
      </div>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-forge-300">
        <dt className="text-forge-500 uppercase">protocol</dt>
        <dd className="font-mono text-forge-100">{facts.protocolVersion}</dd>
        <dt className="text-forge-500 uppercase">schema</dt>
        <dd className="font-mono text-forge-100">{facts.schemaVersion}</dd>
        <dt className="text-forge-500 uppercase">server</dt>
        <dd className="font-mono text-forge-100">{facts.serverVersion}</dd>
        <dt className="text-forge-500 uppercase">workspace</dt>
        <dd className="truncate font-mono text-forge-100">{facts.workspace ?? "(none)"}</dd>
      </dl>
      <p className="mt-3 mb-1 text-xs tracking-wide text-forge-500 uppercase">capabilities served</p>
      <ul aria-label="capabilities served" role="list" className="flex flex-wrap gap-1.5">
        {facts.served.map((c) => (
          <li key={c} data-capability={c} data-capability-served="true" className="rounded-sm border border-quench/40 bg-quench/10 px-1.5 py-0.5 font-mono text-xs text-quench">
            {c}
          </li>
        ))}
      </ul>
      <p className="mt-3 mb-1 text-xs tracking-wide text-forge-500 uppercase">not yet served</p>
      <ul aria-label="capabilities not yet served" role="list" className="flex flex-wrap gap-1.5">
        {facts.notYetServed.map((c) => (
          <li key={c} data-capability={c} data-capability-served="false" className="rounded-sm border border-forge-600 bg-forge-900 px-1.5 py-0.5 font-mono text-xs text-forge-500">
            {c}
          </li>
        ))}
      </ul>
    </div>
  );
}
