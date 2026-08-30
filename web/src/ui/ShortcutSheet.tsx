// The shortcut sheet (web-client-plan.md Task 15; spec §6.4): what `/help` used to print, now a
// panel `ui/StatusBar.tsx`'s "help" button opens. Every row here names a key this codebase
// actually implements somewhere -- `ui/Composer.tsx`'s `handleKeyDown`, `runtime/steering.ts`'s
// `escapeIntent`, `ui/ApprovalTakeover.tsx`'s own key vocabulary -- so this sheet cannot silently
// drift into documenting a shortcut nobody wired (Constraint 10 extended to documentation, not
// just data).
import type { ReactElement } from "react";

export interface Shortcut {
  readonly keys: string;
  readonly does: string;
}

/** spec §6.3's own key table (the composer) plus spec §7.2's takeover vocabulary
 * (`runtime/approvals.ts`'s `decisionForKey`) -- the two places this client actually binds a
 * key to an effect. `Cmd/Ctrl+K` is listed even though Task 17 has not yet built the session
 * switcher it would focus (the sidebar is already always-visible in THIS batch, so the row
 * names what the key does TODAY: nothing bound, the sidebar needs no focusing shortcut of its
 * own) -- named here as `NOT_PORTED` rather than omitted, so a human reading the sheet is not
 * left wondering whether the key does something invisible.
 *
 * PROVENANCE: NONE -- documentation content, not a tuned value; the census scans every
 * `export const` regardless of whether Global Constraint 8's own "backoff/timeout/threshold"
 * framing applies to it. */
export const SHORTCUTS: readonly Shortcut[] = [
  { keys: "Enter", does: "send (plain text), or run a command (a leading /)" },
  { keys: "Shift+Enter", does: "newline" },
  { keys: "Esc", does: "interrupt the running turn (if Steering is served), else clear the draft" },
  { keys: "Cmd/Ctrl+K", does: "NOT_PORTED — the sidebar is already always-visible" },
  { keys: "a", does: "allow once (approval takeover only)" },
  { keys: "Shift+A", does: "allow always (approval takeover only)" },
  { keys: "d / Esc", does: "deny (approval takeover only)" },
];

export interface ShortcutSheetProps {
  readonly onClose: () => void;
}

export function ShortcutSheet({ onClose }: ShortcutSheetProps): ReactElement {
  return (
    <div role="dialog" aria-label="keyboard shortcuts" data-testid="shortcut-sheet">
      <button type="button" onClick={onClose} aria-label="close shortcuts">
        ×
      </button>
      <dl>
        {SHORTCUTS.map((s) => (
          <div key={s.keys}>
            <dt>{s.keys}</dt>
            <dd>{s.does}</dd>
          </div>
        ))}
      </dl>
    </div>
  );
}
