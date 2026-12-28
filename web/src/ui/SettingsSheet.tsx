// The Settings sheet (maintainer requirement, 2026-08-30: "a Settings page where the user sets
// the theme"): the same overlay-panel pattern `ShortcutSheet.tsx`/`StatusPopover.tsx` use -- a
// fixed, ruled panel with a round close button, opened from the header's ⋯ menu
// (`ui/Menu.tsx`'s "Settings" row) and wired through `ui/App.tsx` exactly like the status/help
// panels (one panel open at a time, Escape closes).
//
// Four groups today -- "Theme", then "Web search" (docs/design/websearch.md, 2026-10-03: the search
// provider's API key, typed here and never shown again, `ui/WebSearchKey.tsx`), then "MCP servers"
// (the MCP-in-Settings spec, 2026-10-05: the configured servers, and the form that adds, edits and
// removes the ones in `~/.hephaestus/mcp.json`, `ui/McpServers.tsx`), then "Remembered approvals"
// (the T2b brief, 2026-10-06: what "Allow always" made the daemon remember, with a Remove for each,
// `ui/RememberedApprovals.tsx`) -- structured as a list of GROUPS rather than hand-built sections,
// so each further settings row is a new entry in a `SettingsGroup`-shaped list, not a rework of
// this file's layout (the Web search, MCP servers and Remembered approvals groups are that claim
// paid out: one entry each, no layout change).
//
// Look (docs/plans/ui-mac-native-plan.md, T7): the popover family -- `bg-surface-page`, a `--rule`
// border, a 12px radius, the soft popover shadow, a 13px semibold title and a 24px round close
// button. The theme choice is a three-segment control, "System / Light / Dark": a
// `bg-surface-field` track with the selected segment lifted onto `bg-surface-page` with a small
// shadow, the macOS segmented-control register.
import type { ReactElement } from "react";

import { ICON_STROKE, IconClose, IconSystem, IconLight, IconDark } from "./icons";
import { McpServers } from "./McpServers";
import type { McpServersProps } from "./McpServers";
import { RememberedApprovals } from "./RememberedApprovals";
import type { RememberedApprovalsProps } from "./RememberedApprovals";
import type { TeamMode } from "../wire/generated/TeamMode";
import type { TeamLimits } from "../wire/generated/TeamLimits";
import { TEAM_MODES, TEAM_LABEL, TEAM_DESCRIPTION } from "./teams";
import type { ThemeChoice } from "./theme";
import { WebSearchKey } from "./WebSearchKey";
import type { WebSearchKeyProps } from "./WebSearchKey";

/** The label/caption pair for each theme choice, as total records (this codebase's own closed-
 * set convention): a dropped or extra `ThemeChoice` is a compile error here, not a silently
 * blank segment. Exported so `SettingsSheet.test.ts` can pin both as total records against
 * `THEME_CHOICES`, the same census discipline `ShortcutSheet.test.ts` applies to `SHORTCUTS`.
 *
 * PROVENANCE: NONE -- display copy, not a tuned value; there is nothing to measure. */
export const THEME_LABEL: { readonly [K in ThemeChoice]: string } = {
  system: "System",
  dark: "Dark",
  light: "Light",
};

/** One muted line naming what each choice actually looks like -- sentence case, plain words, no
 * glyph. It is shown under the control for the SELECTED choice, so the three segments stay
 * short enough to read as a control and the explanation is still one glance away.
 *
 * PROVENANCE: NONE -- display copy, not a tuned value; there is nothing to measure. The wording
 * is the macOS restyle's own (docs/plans/ui-mac-native-plan.md: light is the reference
 * screenshot, dark its macOS-derived twin). */
export const THEME_CAPTION: { readonly [K in ThemeChoice]: string } = {
  system: "Follows macOS",
  dark: "Always use dark mode",
  light: "Always use light mode",
};

/** The segments' left-to-right order: System, Light, Dark. A permutation of `THEME_CHOICES`
 * (`theme.ts` keeps its own order, `system, dark, light`, which this client's tests already pin)
 * -- `SettingsSheet.test.ts` pins that this is exactly that set, no choice dropped or repeated.
 *
 * PROVENANCE: the T7 brief (docs/plans/ui-mac-native-plan.md): "a 3-segment control, 'System /
 * Light / Dark'" -- the order macOS's own Appearance setting lists. */
export const THEME_SEGMENTS: readonly ThemeChoice[] = ["system", "light", "dark"];

export interface SettingsSheetProps {
  readonly theme: ThemeChoice;
  readonly team: {
    readonly mode: TeamMode | null;
    readonly limits?: TeamLimits | null;
    readonly onLimits?: (limits: TeamLimits) => void;
    readonly pending: boolean;
    readonly error: string | null;
    readonly onChange: (mode: TeamMode | null) => void;
  };
  readonly onThemeChange: (choice: ThemeChoice) => void;
  /** The "Web search" group's own props -- the daemon's last answer about the key, the sheet's
   * failure notice, whether a request can be sent, and the two actions. `ui/App.tsx` builds it from
   * the store; the sheet never touches the store itself. */
  readonly webSearch: WebSearchKeyProps;
  /** The "MCP servers" group's own props -- the daemon's last answer about the configured servers,
   * the sheet's failure notice, whether a request can be sent, and the two actions. `ui/App.tsx`
   * builds it from the store, exactly as it does `webSearch`. */
  readonly mcpServers: McpServersProps;
  /** The "Remembered approvals" group's own props -- the daemon's last answer about what "Allow
   * always" made it remember, the sheet's failure notice, whether a request can be sent, and the
   * one action (Remove). `ui/App.tsx` builds it from the store, exactly as it does `mcpServers`. */
  readonly rememberedApprovals: RememberedApprovalsProps;
  readonly onClose: () => void;
}

/** One segment of the theme control. `role="radio"` inside the track's `radiogroup`, so a screen
 * reader hears one choice among three. Selected: lifted onto the page surface with a small
 * shadow and strong ink; otherwise muted, brightening to body ink on hover. Focus-visible needs
 * no class here: `index.css`'s `:focus-visible { outline: 2px solid var(--accent) … }` is
 * global, so every focusable element in this sheet already gets the ring for free. */
function ThemeSegment({ choice, selected, onSelect }: { readonly choice: ThemeChoice; readonly selected: boolean; readonly onSelect: () => void }): ReactElement {
  const Icon = { system: IconSystem, light: IconLight, dark: IconDark }[choice];
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      data-testid={`theme-option-${choice}`}
      onClick={onSelect}
      tabIndex={selected ? 0 : -1}
      onKeyDown={(event) => {
        const step = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
          : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
        if (step === 0) return;
        event.preventDefault();
        const index = (THEME_SEGMENTS.indexOf(choice) + step + THEME_SEGMENTS.length) % THEME_SEGMENTS.length;
        const target = event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[index];
        target?.focus();
        target?.click();
      }}
      className={
        "flex min-w-0 flex-1 items-center justify-center gap-1.5 rounded-lg px-1 py-2 text-[13px] transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] " +
        (selected ? "bg-surface-page font-medium text-strong shadow-sm" : "text-muted hover:text-body")
      }
    >
      <Icon aria-hidden="true" size={15} strokeWidth={ICON_STROKE} className={selected ? "text-accent" : undefined} />
      <span>{THEME_LABEL[choice]}</span>
    </button>
  );
}

/** One named group of settings -- "Theme", "Web search", "MCP servers" and "Remembered approvals" today, and the shape a further group
 * (e.g. a future notification or accessibility group) slots into without touching
 * `SettingsSheet`'s own layout: a small muted sentence-case heading over a `content` block. */
interface SettingsGroup {
  readonly title: string;
  readonly content: ReactElement;
}

function themeGroup(theme: ThemeChoice, onThemeChange: (choice: ThemeChoice) => void): SettingsGroup {
  return {
    title: "Theme",
    content: (
      <>
        <div role="radiogroup" aria-label="theme" className="flex gap-0.5 rounded-control bg-surface-field p-[3px]">
          {THEME_SEGMENTS.map((choice) => (
            <ThemeSegment key={choice} choice={choice} selected={choice === theme} onSelect={() => onThemeChange(choice)} />
          ))}
        </div>
        <p className="mt-2 text-[12px] text-muted">{THEME_CAPTION[theme]}</p>
      </>
    ),
  };
}

/** The "Web search" group: the Tavily key row. A component of its own (it owns the typed key), so
 * this is just its entry in the list. */
function webSearchGroup(props: WebSearchKeyProps): SettingsGroup {
  return { title: "Web search", content: <WebSearchKey {...props} /> };
}

/** The "MCP servers" group: the configured servers and the form that edits the user-scope file. A
 * component of its own (it owns the form's draft, typed secrets included), so this is just its entry
 * in the list. */
function mcpServersGroup(props: McpServersProps): SettingsGroup {
  return { title: "MCP servers", content: <McpServers {...props} /> };
}

/** The "Remembered approvals" group: what "Allow always" made the daemon remember, and a Remove for
 * each entry. A component of its own (it owns the armed Remove), so this is just its entry in the
 * list. */
function rememberedApprovalsGroup(props: RememberedApprovalsProps): SettingsGroup {
  return { title: "Remembered approvals", content: <RememberedApprovals {...props} /> };
}

function TeamResources({ limits, pending, onChange }: {
  limits: TeamLimits; pending: boolean; onChange: (limits: TeamLimits) => void;
}): ReactElement {
  function choice(key: keyof TeamLimits, label: string, choices: [number, string][]) {
    const selected = limits[key] ?? 0;
    return (
      <label className="flex items-center justify-between gap-2 py-1 text-[13px]">
        {label}
        <select disabled={pending} value={selected} onChange={(e) => onChange({ ...limits, [key]: Number(e.target.value) || null })}
          className="rounded-md bg-surface-field px-2 py-1 text-body">
          {!choices.some(([value]) => value === selected) && <option value={selected}>{selected}</option>}
          {choices.map(([value, title]) => <option key={value} value={value}>{title}</option>)}
        </select>
      </label>
    );
  }
  return (
    <details className="mt-3 border-t border-rule pt-2" data-team-limits>
      <summary className="cursor-pointer text-[13px] font-medium text-strong">Resource limits</summary>
      <div className="mt-2">
        {choice("slots", "Concurrent calls per model", [[1, "1 · Local"], [2, "2"], [4, "4"]])}
        {choice("max_calls", "Model calls per run", [[4, "4"], [8, "8"], [16, "16"], [24, "24"], [48, "48"]])}
        {choice("max_tokens", "Reported tokens", [[0, "No limit"], [16000, "16,000"], [64000, "64,000"], [128000, "128,000"]])}
        {choice("max_seconds", "Model time", [[0, "No limit"], [60, "1 min"], [300, "5 min"], [900, "15 min"]])}
      </div>
      <p className="mt-1 text-[12px] text-muted">Team calls share slots. Time and token limits are checked between calls. Approval waits don’t count.</p>
    </details>
  );
}

function teamGroup({ mode, pending, error, onChange, limits, onLimits }: SettingsSheetProps["team"]): SettingsGroup {
  return {
    title: "Agent teams",
    content: (
      <>
        <div role="radiogroup" aria-label="Team mode" aria-describedby="team-caption"
          className="flex gap-0.5 rounded-control bg-surface-field p-[3px]">
          {TEAM_MODES.map((choice) => (
            <label key={choice}
              className={"min-w-0 flex-1 cursor-pointer rounded-lg py-2 text-center text-[13px] has-focus-visible:ring-2 " +
                (mode === choice ? "bg-surface-page font-medium text-strong shadow-sm" : "text-muted hover:text-body")}>
              <input className="sr-only" type="radio" name="team-mode" value={choice}
                checked={mode === choice} disabled={pending || mode === null}
                onChange={() => onChange(choice)} />
              {TEAM_LABEL[choice]}
            </label>
          ))}
        </div>
        <p id="team-caption" className="mt-2 text-[12px] text-muted" aria-live="polite">
          {mode ? TEAM_DESCRIPTION[mode] : pending ? "Loading…" : "Team setting unavailable."}
        </p>
        {limits && onLimits && <TeamResources limits={limits} pending={pending} onChange={onLimits} />}
        {error && <p role="alert" className="mt-1 text-[12px] text-danger">
          {error} <button type="button" className="underline" onClick={() => onChange(null)}>Reload</button>
        </p>}
      </>
    ),
  };
}

export function SettingsSheet({ theme, onThemeChange, team, webSearch, mcpServers, rememberedApprovals, onClose }: SettingsSheetProps): ReactElement {
  const groups: readonly SettingsGroup[] = [
    themeGroup(theme, onThemeChange),
    teamGroup(team),
    webSearchGroup(webSearch),
    mcpServersGroup(mcpServers),
    rememberedApprovalsGroup(rememberedApprovals),
  ];
  return (
    <div
      role="dialog"
      aria-label="settings"
      data-testid="settings-sheet"
      // Same shell as `StatusPopover.tsx`/`ShortcutSheet.tsx`: a ruled panel on the page surface
      // (`ui/README.md`'s floating-panel convention -- the page surface reads as the more neutral
      // base for a panel floating over the transcript), lifted by the soft popover shadow, hung
      // under the 44px header at the same corner the other two use (they are mutually exclusive,
      // so the position is never contested). Auto height: a few settings do not earn a full-height
      // sheet, and `max-h` plus the scroll keeps a longer list -- the MCP servers group, with its
      // form open, is the long one, and the remembered approvals grow with use -- inside the window. `max-w` keeps the 320px sheet inside a
      // phone narrower than 352px, where `right-4` and a fixed width would push its left edge off
      // the screen.
      className="slim-scroll fixed top-14 right-4 z-20 max-h-[calc(100vh-4.5rem)] w-[376px] max-w-[calc(100vw-2rem)] overflow-y-auto rounded-[18px] border border-rule bg-surface-raised p-5 shadow-popover"
    >
      <div className="mb-3 flex items-center justify-between">
        <h2 className="text-[17px] font-semibold text-strong">Settings</h2>
        <button
          type="button"
          onClick={onClose}
          aria-label="close settings"
          className="flex h-6 w-6 items-center justify-center rounded-full text-muted transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:bg-surface-field hover:text-strong"
        >
          <IconClose size={14} strokeWidth={ICON_STROKE} aria-hidden="true" />
        </button>
      </div>
      {groups.map((group) => (
        <section key={group.title} aria-label={`${group.title.toLowerCase()} settings`} className="mt-5 border-t border-rule pt-4 first-of-type:mt-0 first-of-type:border-t-0 first-of-type:pt-2">
          <h3 className="mb-2.5 text-[13px] font-semibold text-strong">{group.title}</h3>
          {group.content}
        </section>
      ))}
    </div>
  );
}
