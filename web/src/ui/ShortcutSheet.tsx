// The shortcut sheet (web-client-plan.md Task 15; spec §6.4): what `/help` used to print, now a
// panel the header's ⋯ menu opens ("Keyboard shortcuts", `ui/Menu.tsx`). Every row here names a
// key this codebase actually implements somewhere -- `ui/Composer.tsx`'s `handleKeyDown`,
// `runtime/steering.ts`'s `escapeIntent`, `ui/ApprovalTakeover.tsx`'s own key vocabulary -- so
// this sheet cannot silently drift into documenting a shortcut nobody wired (Constraint 10
// extended to documentation, not just data).
//
// Look (docs/plans/ui-mac-native-plan.md, T7): the popover family -- `bg-surface-page`, a
// `--rule` border, a 12px radius, the soft popover shadow, a 13px semibold title and a 24px round
// close button. Keys are `kbd` chips; every heading is sentence case in muted ink -- no
// uppercase eyebrows, no letter-spaced mono labels. Identifiers (the parity tables' affordance
// names) are `font-mono`; prose is the system sans.
import type { ReactElement } from "react";

import { NOT_PORTED, PORTED } from "../notported/tables";
import { ICON_STROKE, IconClose } from "./icons";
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

/** The one plain line under the key table that says WHEN the approval keys (`a`, `Shift+A`,
 * `d` / `Esc`) work, because for a second after the card appears, and after any other key, they do
 * not: they could otherwise answer an approval with the next letter of a steer the person was
 * still typing (`ui/ApprovalTakeover.tsx`'s `makeTakeoverKeyHandler`; adversarial review B,
 * 2026-10-01). The buttons are never gated. "A second" is `KEY_ARM_DELAY_MS` (`constants.ts`),
 * pinned against this sentence in `ShortcutSheet.test.ts`.
 *
 * PROVENANCE: NONE -- documentation content, not a tuned value; the number behind it has its own
 * (`KEY_ARM_DELAY_MS`: Firefox's `security.dialog_enable_delay`). */
export const APPROVAL_KEYS_NOTE = "The approval keys work once you have stopped typing for a second. The buttons always work.";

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
      // A ruled panel on the page surface -- `bg-surface-page`, not `bg-surface-card`, for the
      // standing floating-panel convention `ui/README.md` records and `ui/StatusPopover.tsx`
      // follows -- lifted by the soft popover shadow. `top-14` clears the 44px header, so the
      // header's own buttons stay reachable while this is open; `bottom-4` lets the long parity
      // tables scroll inside the sheet instead of running off the window.
      className="slim-scroll fixed top-14 right-4 bottom-4 z-20 w-96 overflow-y-auto rounded-[12px] border border-rule bg-surface-page p-4 shadow-popover"
    >
      <div className="mb-3 flex items-center justify-between">
        <h2 className="text-[13px] font-semibold text-strong">Keyboard shortcuts</h2>
        <button
          type="button"
          onClick={onClose}
          aria-label="close shortcuts"
          className="flex h-6 w-6 items-center justify-center rounded-full text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-field hover:text-strong"
        >
          <IconClose size={14} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
      </div>
      <dl className="grid grid-cols-[auto_1fr] items-baseline gap-x-3 gap-y-1.5 text-[12px]">
        {SHORTCUTS.map((s) => (
          <div key={s.keys} className="contents">
            <dt>
              <kbd className="rounded-[5px] border border-rule bg-surface-field px-1.5 font-mono text-[11px] text-body">{s.keys}</kbd>
            </dt>
            <dd className="min-w-0 break-words text-body">{s.does}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-2 text-[11px] leading-[15px] text-muted">{APPROVAL_KEYS_NOTE}</p>
      {/* The two parity-table headings are small muted sentence-case titles, like every other
          section title in this client; the sheet's one display heading is the title above. */}
      <section aria-label="ported from the TUI" className="mt-4 border-t border-rule pt-3">
        <h3 className="mb-2 text-[11px] font-semibold text-muted">Ported from the TUI</h3>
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
        <dl data-testid="ported-table" className="flex flex-col gap-y-2 text-[12px]">
          {sortedTableEntries(PORTED).map(([affordance, webForm]) => {
            // `PORTED`'s own value is the parity proof's prose -- spec citations, backticked
            // wire method names, why a row moved between tables -- fine for `tables.ts`'s own
            // reader, but not for a human here looking for what a command DOES. `SLASH_HELP`
            // (`./slashHelp.ts`) carries that one plain sentence for every slash verb; every
            // OTHER row (`key:*`/`behavior:*`, which has no plain-English verb of its own to
            // summarize) keeps rendering `PORTED`'s own value, unchanged, in muted ink.
            const help = Object.prototype.hasOwnProperty.call(SLASH_HELP, affordance)
              ? SLASH_HELP[affordance as keyof typeof SLASH_HELP]
              : null;
            return (
              <div key={affordance}>
                <dt className="font-mono text-[11px] text-body">{affordance}</dt>
                <dd className={"break-words " + (help !== null ? "text-body" : "text-muted")}>{help ?? webForm}</dd>
              </div>
            );
          })}
        </dl>
      </section>
      <section aria-label="not ported from the TUI" className="mt-4 border-t border-rule pt-3">
        <h3 className="mb-2 text-[11px] font-semibold text-muted">Not ported</h3>
        <dl data-testid="not-ported-table" className="flex flex-col gap-y-2 text-[12px]">
          {sortedTableEntries(NOT_PORTED).map(([affordance, reason]) => (
            <div key={affordance}>
              <dt className="font-mono text-[11px] text-body">{affordance}</dt>
              <dd className="break-words text-muted">{reason}</dd>
            </div>
          ))}
        </dl>
      </section>
    </div>
  );
}
