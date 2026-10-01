// The status popover (web-client-plan.md Task 15; spec §6.4): what `/status` used to print in the
// TUI, now a panel the header's ⋯ menu opens (`ui/Menu.tsx`'s "Status" row, via `ui/App.tsx`'s
// one-panel-at-a-time state) rather than a command anyone types. Every fact comes straight off
// `Connected` (Constraint 10: no invented number) -- `statusFacts` below is a pure passthrough,
// kept separate from the component specifically so this task's own test (4) can assert
// SET-EQUALITY against `Connected` directly, with no DOM at all, the same discipline
// `tui-crate-plan.md` Task 14 already applied to the TUI's own `/status` screen.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): the popover family -- `bg-surface-page`, a
// `--rule` border, a 12px radius and the soft popover shadow, hanging under the header at the
// right. A 13px semibold title, a 24px round close button, and 12px body: keys in muted ink and
// values in body ink, in sentence case -- no uppercase eyebrows, no letter-spaced mono labels.
import type { ReactElement } from "react";

import type { Connected } from "../runtime/store";
import type { Capability } from "../wire/generated/Capability";
import { ICON_STROKE, IconClose } from "./icons";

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

/** A capability's chip -- the same one for both lists: the heading above each list says whether
 * it is served, and `data-capability-served` carries it for a test. */
const CAPABILITY_CHIP = "rounded-chip bg-surface-field px-1.5 py-0.5 text-[11px] text-muted";

/** `null` before any handshake at all -- the same "nothing to show yet" honesty every other
 * `*Served`/`*For` selector in this codebase already carries (Constraint 10): no placeholder
 * version numbers, no empty-but-rendered capability list standing in for "unknown." */
export function StatusPopover({ connected, onClose }: StatusPopoverProps): ReactElement | null {
  if (connected === null) {
    return null;
  }
  const facts = statusFacts(connected);
  return (
    // `bg-surface-page`, not `bg-surface-card`, per `ui/README.md`'s standing convention for
    // floating panels -- the page surface reads as the more neutral base under a panel hanging
    // over the transcript, and it avoids a card outline nested inside a card outline. Elevation
    // is the hairline plus the soft popover shadow. `top-14` clears the 44px header, so the
    // header's own buttons (the ⋯ menu included) stay reachable while this is open.
    <div
      role="dialog"
      aria-label="status"
      data-testid="status-popover"
      className="slim-scroll fixed top-14 right-4 z-20 max-h-[calc(100vh-4.5rem)] w-80 overflow-y-auto rounded-[12px] border border-rule bg-surface-page p-4 shadow-popover"
    >
      <div className="mb-3 flex items-center justify-between">
        <h2 className="text-[13px] font-semibold text-strong">Status</h2>
        <button
          type="button"
          onClick={onClose}
          aria-label="close status"
          className="flex h-6 w-6 items-center justify-center rounded-full text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-field hover:text-strong"
        >
          <IconClose size={14} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
      </div>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5 text-[12px]">
        <dt className="text-muted">Protocol</dt>
        <dd className="tnum text-body">{facts.protocolVersion}</dd>
        <dt className="text-muted">Schema</dt>
        <dd className="tnum text-body">{facts.schemaVersion}</dd>
        <dt className="text-muted">Server</dt>
        <dd className="tnum text-body">{facts.serverVersion}</dd>
        <dt className="text-muted">Workspace</dt>
        {/* A path is code-ish data, so it is mono; it truncates, and `title` carries the whole
            of it for a hover. */}
        <dd className="truncate font-mono text-body" title={facts.workspace ?? undefined}>
          {facts.workspace ?? "(none)"}
        </dd>
      </dl>
      <h3 className="mt-3 mb-1.5 text-[11px] font-semibold text-muted">Capabilities served</h3>
      <ul aria-label="capabilities served" role="list" className="flex flex-wrap gap-1.5">
        {facts.served.map((c) => (
          <li key={c} data-capability={c} data-capability-served="true" className={CAPABILITY_CHIP}>
            {c}
          </li>
        ))}
      </ul>
      <h3 className="mt-3 mb-1.5 text-[11px] font-semibold text-muted">Not yet served</h3>
      <ul aria-label="capabilities not yet served" role="list" className="flex flex-wrap gap-1.5">
        {facts.notYetServed.map((c) => (
          <li key={c} data-capability={c} data-capability-served="false" className={CAPABILITY_CHIP}>
            {c}
          </li>
        ))}
      </ul>
    </div>
  );
}
