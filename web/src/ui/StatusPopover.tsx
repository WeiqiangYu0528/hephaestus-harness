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
    // A floating panel with NO shadow (elevation is the 1px rule -- Claude Dark reserves its one
    // shadow for a toast, and Classical's elevation "is a whisper"): the strong rule plus an
    // OPAQUE fill do the lifting. `bg-surface-page`, not `bg-surface-card`, deliberately --
    // the light twin's `--surface-card` is transparent, and a see-through floating panel over
    // the transcript would be illegible in exactly one theme.
    <div
      role="dialog"
      aria-label="status"
      data-testid="status-popover"
      className="slim-scroll fixed top-14 right-4 z-20 max-h-[calc(100vh-4.5rem)] w-80 overflow-y-auto rounded-card border border-rule-strong bg-surface-page p-4 text-sm"
    >
      <div className="mb-3 flex items-center justify-between">
        <span className="font-display text-base font-semibold text-strong">status</span>
        <button
          type="button"
          onClick={onClose}
          aria-label="close status"
          // `font-label`: a glyph marker, not prose -- the mono system stack needs no network
          // fetch (T5 finding: an inherited self-hosted body face can lazy-load a unicode
          // subset chunk for a glyph outside its base range, `tests/e2e/reconnect.spec.ts`'s
          // real `context.setOffline` window caught exactly this for `Transcript.tsx`'s own
          // `⚠`/`✕`).
          className="rounded-chip px-1.5 font-label text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-well hover:text-body"
        >
          ✕
        </button>
      </div>
      {/* Mono micro-labels for the keys, mono data values in body ink (the design grammar's
          "data values in `--font-label`"). */}
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
        <dt className="font-label text-[11px] tracking-[0.05em] text-muted uppercase">protocol</dt>
        <dd className="font-label text-body">{facts.protocolVersion}</dd>
        <dt className="font-label text-[11px] tracking-[0.05em] text-muted uppercase">schema</dt>
        <dd className="font-label text-body">{facts.schemaVersion}</dd>
        <dt className="font-label text-[11px] tracking-[0.05em] text-muted uppercase">server</dt>
        <dd className="font-label text-body">{facts.serverVersion}</dd>
        <dt className="font-label text-[11px] tracking-[0.05em] text-muted uppercase">workspace</dt>
        <dd className="truncate font-label text-body">{facts.workspace ?? "(none)"}</dd>
      </dl>
      <p className="mt-3 mb-1 font-label text-[11px] tracking-[0.09em] text-muted uppercase">capabilities served</p>
      <ul aria-label="capabilities served" role="list" className="flex flex-wrap gap-1.5">
        {facts.served.map((c) => (
          // State-is-tint: tint fill, FULL-strength `--good` border (the grammar's own rule --
          // borders take the full-strength colour, never a faded one).
          <li key={c} data-capability={c} data-capability-served="true" className="rounded-chip border border-good bg-tint-good px-1.5 py-0.5 font-label text-xs text-good">
            {c}
          </li>
        ))}
      </ul>
      <p className="mt-3 mb-1 font-label text-[11px] tracking-[0.09em] text-muted uppercase">not yet served</p>
      <ul aria-label="capabilities not yet served" role="list" className="flex flex-wrap gap-1.5">
        {facts.notYetServed.map((c) => (
          <li key={c} data-capability={c} data-capability-served="false" className="rounded-chip border border-rule bg-surface-well px-1.5 py-0.5 font-label text-xs text-muted">
            {c}
          </li>
        ))}
      </ul>
    </div>
  );
}
