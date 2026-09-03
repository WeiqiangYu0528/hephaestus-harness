// The Settings sheet (maintainer requirement, 2026-08-30: "a Settings page where the user sets
// the theme"): the same overlay-panel pattern `ShortcutSheet.tsx`/`StatusPopover.tsx` already
// use -- a fixed, ruled card with a ✕ close button, opened from `ui/StatusBar.tsx`'s header
// menu and wired through `ui/App.tsx` exactly like the status/help panels (one panel open at a
// time, Escape closes).
//
// Scoped to one setting today ("Theme"), but structured as a list of GROUPS rather than a
// single hand-built section, so a later settings row (the maintainer's own likely next ask) is
// a new entry in `SETTINGS_GROUPS`-shaped data, not a rework of this file's layout.
import type { ReactElement } from "react";

import type { ThemeChoice } from "./theme";
import { THEME_CHOICES } from "./theme";

/** The label/caption pair for each theme choice, as total records (this codebase's own closed-
 * set convention -- `StatusBar.tsx`'s `SESSION_STATUS_LABEL`/`STATUS_PILL_CLASS`): a dropped or
 * extra `ThemeChoice` is a compile error here, not a silently blank row. Exported so
 * `SettingsSheet.test.ts` can pin both as total records against `THEME_CHOICES`, the same
 * census discipline `ShortcutSheet.test.ts` applies to `SHORTCUTS`.
 *
 * PROVENANCE: NONE -- display copy, not a tuned value; there is nothing to measure. */
export const THEME_LABEL: { readonly [K in ThemeChoice]: string } = {
  system: "System",
  dark: "Iron at night",
  light: "Workbench daylight",
};

/** One muted line naming what each choice actually is -- sentence case, no glyph, no emoji
 * (design grammar: "no emoji, no icon library. Unicode glyphs only," and this caption is prose,
 * not a micro-label, so it carries no glyph at all).
 *
 * PROVENANCE: NONE -- display copy, not a tuned value; there is nothing to measure. */
export const THEME_CAPTION: { readonly [K in ThemeChoice]: string } = {
  system: "follows your OS",
  dark: "graphite and incandescent heat",
  light: "the same instrument in daylight",
};

export interface SettingsSheetProps {
  readonly theme: ThemeChoice;
  readonly onThemeChange: (choice: ThemeChoice) => void;
  readonly onClose: () => void;
}

/** One bordered, selectable row in the Theme group -- the grammar's own selection register:
 * `text-accent` + a full-strength accent border when selected, `border-rule`/`text-body`
 * otherwise, `hover:bg-surface-well` always. Focus-visible needs no class here: `index.css`'s
 * `:focus-visible { outline: 2px solid var(--accent) … }` is global (T1), so every focusable
 * element in this sheet already gets the ring for free. */
function ThemeOptionRow({ choice, selected, onSelect }: { readonly choice: ThemeChoice; readonly selected: boolean; readonly onSelect: () => void }): ReactElement {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      data-testid={`theme-option-${choice}`}
      onClick={onSelect}
      className={
        "flex w-full items-center justify-between gap-3 rounded-control border px-3 py-2 text-left transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-well " +
        (selected ? "border-accent text-accent" : "border-rule text-body")
      }
    >
      <span className="font-body text-sm">{THEME_LABEL[choice]}</span>
      <span className="font-label text-[11px] tracking-[0.05em] text-muted uppercase">{THEME_CAPTION[choice]}</span>
    </button>
  );
}

/** One named group of settings rows -- today only "Theme," but the shape a second group (e.g.
 * a future notification or accessibility group) slots into without touching `SettingsSheet`'s
 * own layout: a mono uppercase eyebrow heading (the grammar's "mono micro-labels" for section
 * titles, matching `ShortcutSheet.tsx`'s own `<h2>` treatment) over a `content` block. */
interface SettingsGroup {
  readonly title: string;
  readonly content: ReactElement;
}

function themeGroup(theme: ThemeChoice, onThemeChange: (choice: ThemeChoice) => void): SettingsGroup {
  return {
    title: "Theme",
    content: (
      <div role="radiogroup" aria-label="theme" className="flex flex-col gap-1.5">
        {THEME_CHOICES.map((choice) => (
          <ThemeOptionRow key={choice} choice={choice} selected={choice === theme} onSelect={() => onThemeChange(choice)} />
        ))}
      </div>
    ),
  };
}

export function SettingsSheet({ theme, onThemeChange, onClose }: SettingsSheetProps): ReactElement {
  const groups: readonly SettingsGroup[] = [themeGroup(theme, onThemeChange)];
  return (
    <div
      role="dialog"
      aria-label="settings"
      data-testid="settings-sheet"
      // Same shell as `ShortcutSheet.tsx`: no shadow (elevation is the 1px rule), a ruled card
      // on the raised surface, fixed to the same corner the other two panels use (they are
      // mutually exclusive, so the position is never contested). `bg-surface-page`, not
      // `bg-surface-card`, deliberately -- `ui/README.md`'s floating-panel convention
      // (`ui/StatusPopover.tsx`'s own documented reasoning): `--surface-card` is a filled colour
      // in both themes now, but the page surface still reads as the more neutral base for a panel
      // floating over the transcript.
      className="slim-scroll fixed inset-y-6 right-4 z-20 w-96 overflow-y-auto rounded-card border border-rule bg-surface-page p-5"
    >
      <div className="mb-4 flex items-center justify-between">
        <span className="font-display text-base text-strong">Settings</span>
        <button
          type="button"
          onClick={onClose}
          aria-label="close settings"
          className="rounded-control px-1.5 font-label text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-well hover:text-strong"
        >
          ✕
        </button>
      </div>
      {groups.map((group) => (
        <section key={group.title} aria-label={`${group.title.toLowerCase()} settings`} className="mb-5 last:mb-0">
          <h2 className="mb-2 font-label text-xs tracking-[0.07em] text-muted uppercase">{group.title}</h2>
          {group.content}
        </section>
      ))}
    </div>
  );
}
