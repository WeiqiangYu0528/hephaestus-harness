// The shortcut sheet (web-client-plan.md Task 15; spec §6.4): what `/help` used to print, now a
// panel `ui/StatusBar.tsx`'s "help" button opens. Every row here names a key this codebase
// actually implements somewhere -- `ui/Composer.tsx`'s `handleKeyDown`, `runtime/steering.ts`'s
// `escapeIntent`, `ui/ApprovalTakeover.tsx`'s own key vocabulary -- so this sheet cannot silently
// drift into documenting a shortcut nobody wired (Constraint 10 extended to documentation, not
// just data).
import type { ReactElement } from "react";

import { NOT_PORTED, PORTED } from "../notported/tables";
import { SLASH_HELP } from "./slashHelp";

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

/** `Object.entries` order over a plain-string-keyed object IS insertion order in JS, but Global
 * Constraint 9 forbids leaning on that for anything rendered regardless (it wants an EXPLICIT
 * comparator, not an implicit guarantee that survives only until someone reorders the source
 * object) -- so both tables below are sorted here, once, by the exported helper `tables.test.ts`
 * also exercises, rather than mapped over in whatever order `PORTED`/`NOT_PORTED` happen to
 * declare their keys. */
export function sortedTableEntries<T extends Record<string, string>>(table: T): readonly (readonly [string, string])[] {
  return Object.entries(table).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
}

export interface ShortcutSheetProps {
  readonly onClose: () => void;
}

/** web-client-plan.md Task 17 (spec §9): this sheet is the browser's `--keys` -- both parity
 * tables printed where a human looking for "what happened to the TUI's X" can actually find
 * them, not only readers of `web/src/notported/tables.ts`'s own source (jcode's own `--keys`
 * precedent, `../jcode/crates/jcode-desktop2/src/cli.rs:413-436`, ported to a browser panel
 * rather than a CLI flag since this client has no CLI to print from). Extends the EXISTING
 * sheet T15 built (ShortcutSheet.tsx) rather than a second, competing panel -- the coordinator
 * addendum's own instruction. */
export function ShortcutSheet({ onClose }: ShortcutSheetProps): ReactElement {
  return (
    <div
      role="dialog"
      aria-label="keyboard shortcuts"
      data-testid="shortcut-sheet"
      // No shadow (elevation IS the rule): the sheet is a ruled panel on the page surface.
      // `bg-surface-page`, not `bg-surface-card`, for the standing floating-panel convention
      // `ui/README.md` records and `ui/StatusPopover.tsx` follows.
      className="slim-scroll fixed inset-y-6 right-4 z-20 w-96 overflow-y-auto rounded-card border border-rule bg-surface-page p-5"
    >
      <div className="mb-3 flex items-center justify-between">
        <span className="font-display text-base text-strong">keyboard shortcuts</span>
        <button
          type="button"
          onClick={onClose}
          aria-label="close shortcuts"
          // `font-label`: same glyph-marker fix as `ui/StatusPopover.tsx`'s close button (T5
          // finding, `tests/e2e/reconnect.spec.ts`).
          className="rounded-control px-1.5 font-label text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-well hover:text-strong"
        >
          ✕
        </button>
      </div>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1.5 text-sm">
        {SHORTCUTS.map((s) => (
          <div key={s.keys} className="contents">
            <dt>
              <kbd className="rounded-chip bg-surface-well px-1.5 py-0.5 font-label text-xs text-body">{s.keys}</kbd>
            </dt>
            <dd className="min-w-0 font-body break-words text-muted">{s.does}</dd>
          </div>
        ))}
      </dl>
      {/* The two parity-table section headings stay mono uppercase eyebrows (the grammar's own
          "UPPERCASE only in mono micro-labels" -- a serif uppercase heading would break it);
          the sheet's one display-face heading is the title above. */}
      <section aria-label="ported from the TUI" className="mt-5 border-t border-rule pt-3">
        <h2 className="mb-2 font-label text-xs tracking-[0.07em] text-body uppercase">ported from the TUI</h2>
        {/* U-fixup item 5: STACKED rows (label, then value on its own line), not the two-column
            grid this used before -- that grid's `auto` label column sizes to the WIDEST label
            across every row it shares (CSS Grid tracks one column's width across the whole
            grid), and this table's own longest labels (`behavior:capability-gating-both-
            directions`, `key:overlay-enter-switch`, …) squeezed every row's value column down to
            a sliver, clipping "compact the context now" into a near-vertical ribbon even after
            wrapping was turned on. Stacking gives every value the sheet's FULL content width
            regardless of its own label's length -- the actual fix for "the sheet's content must
            wrap inside its width," not merely `break-words` layered onto a column too narrow to
            use it. */}
        <dl data-testid="ported-table" className="flex flex-col gap-y-2 text-sm">
          {sortedTableEntries(PORTED).map(([affordance, webForm]) => {
            // `PORTED`'s own value is the parity proof's prose -- spec citations, backticked
            // wire method names, why a row moved between tables -- fine for `tables.ts`'s own
            // reader, but not for a human here looking for what a command DOES. `SLASH_HELP`
            // (`./slashHelp.ts`) carries that one plain sentence for every slash verb; every
            // OTHER row (`key:*`/`behavior:*`, which has no plain-English verb of its own to
            // summarize) keeps rendering `PORTED`'s own value, unchanged, in the parity
            // register (`text-good`) it always has.
            const help = Object.prototype.hasOwnProperty.call(SLASH_HELP, affordance)
              ? SLASH_HELP[affordance as keyof typeof SLASH_HELP]
              : null;
            return (
              <div key={affordance}>
                <dt className="font-label text-xs text-body">{affordance}</dt>
                <dd className={"break-words " + (help !== null ? "text-body" : "text-good")}>{help ?? webForm}</dd>
              </div>
            );
          })}
        </dl>
      </section>
      <section aria-label="not ported from the TUI" className="mt-4 border-t border-rule pt-3">
        <h2 className="mb-2 font-label text-xs tracking-[0.07em] text-body uppercase">not ported</h2>
        <dl data-testid="not-ported-table" className="flex flex-col gap-y-2 text-sm">
          {sortedTableEntries(NOT_PORTED).map(([affordance, reason]) => (
            <div key={affordance}>
              <dt className="font-label text-xs text-body">{affordance}</dt>
              <dd className="break-words text-muted">{reason}</dd>
            </div>
          ))}
        </dl>
      </section>
    </div>
  );
}
