// The composer's own `/` menu (skills.md §10.2, skills-plan.md Task 16): a compact popover,
// shown the instant the draft starts with `/`, listing the built-in slash commands
// (`notported/tables.ts`'s own `PORTED` table -- the SAME text `ui/ShortcutSheet.tsx`'s "ported
// from the TUI" section already renders, filtered to the ones actually pickable from this menu)
// and then the skills `skill/list` reported for the active session, skipped entries greyed with
// their reason. `ui/Composer.tsx` is the one caller: it owns the open/dismissed/highlight state
// and the keyboard wiring (↑/↓/Enter/Esc), and calls {@link buildSkillMenuEntries}/
// {@link fillTextFor} directly so this file stays pure render plus pure data-shaping, the same
// split `ui/ModelChip.tsx`'s `modelChipFacts`/`ModelChip` pair already establishes.
import type { ReactElement } from "react";

import { PORTED } from "../notported/tables";
import { SLASH_HELP } from "./slashHelp";
import type { SkillsCatalog } from "../runtime/store";

/** One row of the menu: a built-in slash command (name + `PORTED`'s own description, rendered on
 * one line), a skill `skill/list` reported (name + its frontmatter description), or a skipped
 * candidate (name + why, never selectable). A closed union, not three optional fields on one
 * shape -- {@link fillTextFor} and the component's own render switch are both exhaustive over it. */
export type SkillMenuEntry =
  | { readonly kind: "builtin"; readonly command: string; readonly description: string }
  | { readonly kind: "skill"; readonly name: string; readonly description: string }
  | { readonly kind: "skipped"; readonly name: string; readonly reason: string };

/** The built-in commands this menu offers, one row per `PORTED` slash-command key EXCEPT
 * `/skill` itself -- that form takes a required name no bare pick can supply, and the menu's own
 * skill ROWS are exactly that escape hatch's usual reason to exist (`/skill status` for a skill
 * literally named `status`, `resolveSlashLine`'s own doc). The KEYS are still sourced from
 * `PORTED` (`notported/tables.ts`) rather than a second, hand-typed list, so a future slash
 * command that lands in `PORTED` appears here automatically instead of needing a second edit --
 * the same "one array, not a hand-typed union kept in sync by discipline" reasoning
 * `notported/affordances.ts`'s own header doc states for `ALL_TUI_AFFORDANCES`. The
 * DESCRIPTION, though, is `SLASH_HELP`'s plain sentence (U-fixup item 5), not `PORTED`'s own
 * value -- this menu is a human surface exactly like `ui/ShortcutSheet.tsx`'s "ported from the
 * TUI" section, which reads from the same record for the identical reason (that file's own
 * doc). `SLASH_HELP` is a TOTAL record over every `PORTED` slash verb, so this lookup can never
 * silently fall back to nothing for a row this function actually emits. */
function builtinMenuEntries(): readonly SkillMenuEntry[] {
  return Object.keys(PORTED)
    .filter((affordance): affordance is keyof typeof SLASH_HELP => affordance.startsWith("/") && affordance !== "/skill")
    .map((affordance) => ({ kind: "builtin" as const, command: affordance.slice(1), description: SLASH_HELP[affordance] }));
}

/** The full, unfiltered row list -- builtins first, then every LISTED skill, then every SKIPPED
 * candidate (skills.md §10.2's own order: "showing name + description... skipped skills are
 * shown in the same menu, greyed, with their reason"). `skills === null` (the menu has never
 * been opened for this session yet) renders builtins alone, honestly -- never a fabricated empty
 * "no skills" row (Global Constraint 10). */
function allMenuEntries(skills: SkillsCatalog | null): readonly SkillMenuEntry[] {
  const skillRows: SkillMenuEntry[] = (skills?.listed ?? []).map((s) => ({ kind: "skill" as const, name: s.name, description: s.description }));
  const skippedRows: SkillMenuEntry[] = (skills?.skipped ?? []).map((s) => ({ kind: "skipped" as const, name: s.name, reason: s.reason }));
  return [...builtinMenuEntries(), ...skillRows, ...skippedRows];
}

/** One entry's own filter key -- its command name, with no leading `/`. */
function keyOf(entry: SkillMenuEntry): string {
  return entry.kind === "builtin" ? entry.command : entry.name;
}

/** The menu's own row list, filtered by `query` (the draft's first whitespace-delimited token,
 * lowercased, with the leading `/` already stripped -- `ui/Composer.tsx`'s own `menuQueryFor`).
 * An empty query (a bare `/`, or nothing typed after it yet) returns every row, unfiltered. */
export function buildSkillMenuEntries(query: string, skills: SkillsCatalog | null): readonly SkillMenuEntry[] {
  const all = allMenuEntries(skills);
  if (query.length === 0) {
    return all;
  }
  return all.filter((entry) => keyOf(entry).toLowerCase().startsWith(query));
}

/** A skipped row is informational only -- never reachable by ↑/↓ or Enter (`ui/Composer.tsx`'s
 * own keyboard handling calls this to build the nav order it cycles). */
export function selectableIndices(entries: readonly SkillMenuEntry[]): readonly number[] {
  return entries.flatMap((entry, index) => (entry.kind === "skipped" ? [] : [index]));
}

/** The composer text a pick fills in (skills.md §10.2's own wording, verbatim): a builtin fills
 * its own `/<command> `; a skill fills `/skill <name> ` when `name` collides with a
 * `builtins`-recognized verb (the escape hatch stays mandatory there -- a bare `/<name>` would
 * resolve to the BUILT-IN, `resolveSlashLine`'s own "built-ins first, always" rule), and the
 * shorter `/<name> ` sugar otherwise. Trailing space: the human's next keystroke is the first
 * character of the arguments, not a required extra press. */
export function fillTextFor(entry: Exclude<SkillMenuEntry, { kind: "skipped" }>, builtins: ReadonlySet<string>): string {
  if (entry.kind === "builtin") {
    return `/${entry.command} `;
  }
  return builtins.has(entry.name) ? `/skill ${entry.name} ` : `/${entry.name} `;
}

/** Whether the digest callout (skills.md §4.5's honesty field) should render: a skill was added
 * (or removed) since this session's catalog was frozen, and the session HAS had its first turn
 * (`catalogDigestAtSessionStart !== null` -- §4.5's own wording: "`None` when the session has
 * not had its first `turn/submit` yet"), so there is a real frozen digest to compare against. */
export function catalogChanged(skills: SkillsCatalog | null): boolean {
  return skills !== null && skills.catalogDigestAtSessionStart !== null && skills.catalogDigestAtSessionStart !== skills.catalogDigestNow;
}

export interface SkillMenuProps {
  readonly entries: readonly SkillMenuEntry[];
  readonly highlightIndex: number;
  readonly showCatalogChangedCallout: boolean;
  readonly onHover: (index: number) => void;
  readonly onPick: (index: number) => void;
}

/** One row's own rendering -- a plain object literal keyed by `entry.kind` rather than a
 * switch, matching `ui/Transcript.tsx`'s own "closed union -> total mapped lookup" idiom at a
 * scale where a switch would be equally clear; kept as a small local helper here since this
 * union has three members, not the dozen `ChatItem` does. */
function MenuRow({
  entry,
  index,
  highlighted,
  onHover,
  onPick,
}: {
  readonly entry: SkillMenuEntry;
  readonly index: number;
  readonly highlighted: boolean;
  readonly onHover: (index: number) => void;
  readonly onPick: (index: number) => void;
}): ReactElement {
  if (entry.kind === "skipped") {
    return (
      <div
        role="option"
        aria-disabled="true"
        aria-selected="false"
        data-skill-menu-row="skipped"
        data-skill-menu-name={entry.name}
        className="flex items-center justify-between gap-3 px-3.5 py-2 opacity-50"
      >
        <span className="truncate font-label text-[13px] text-muted">{entry.name}</span>
        {/* The right-aligned reason chip (skills.md §10.2's own wording). */}
        <span className="shrink-0 rounded-chip border border-rule bg-surface-well px-1.5 py-0.5 font-label text-[10px] text-muted">
          {entry.reason}
        </span>
      </div>
    );
  }
  const label = entry.kind === "builtin" ? `/${entry.command}` : entry.name;
  return (
    <div
      role="option"
      aria-selected={highlighted}
      data-skill-menu-row={entry.kind}
      data-skill-menu-name={entry.kind === "builtin" ? entry.command : entry.name}
      onMouseEnter={() => onHover(index)}
      onClick={() => onPick(index)}
      className={"flex cursor-pointer flex-col gap-0.5 px-3.5 py-2 transition-colors duration-(--dur-fast) ease-(--ease) " + (highlighted ? "bg-surface-well" : "hover:bg-surface-well")}
    >
      <span className="font-label text-[13px] text-body">{label}</span>
      <span className="truncate font-body text-[12px] text-muted" title={entry.description}>
        {entry.description}
      </span>
    </div>
  );
}

/** The popover itself -- positioned by the caller (`ui/Composer.tsx` wraps it in a `relative`
 * container and places this `absolute bottom-full`, the same upward-popover idiom
 * `ui/ModelChip.tsx`'s own menu already uses, since both float above a composer-row anchor).
 * No `bg-surface-card` (`ui/README.md`'s floating-panel convention -- `ui/StatusPopover.tsx`'s
 * own documented reasoning, restated here verbatim since this is the third popover to need it:
 * `--surface-card` is a filled colour in both themes now, but the page surface still reads as
 * the more neutral base for a panel floating over the transcript). */
export function SkillMenu({ entries, highlightIndex, showCatalogChangedCallout, onHover, onPick }: SkillMenuProps): ReactElement {
  return (
    <div
      data-skill-menu
      role="listbox"
      aria-label="commands and skills"
      className="slim-scroll absolute bottom-full left-0 z-20 mb-2 max-h-72 w-full min-w-[22rem] overflow-y-auto rounded-card border border-rule bg-surface-page"
    >
      {showCatalogChangedCallout ? (
        <p data-skill-menu-catalog-changed className="border-b border-rule px-3.5 py-2 font-label text-[11px] text-muted italic">
          catalog changed since the session started — new skills are invocable but not yet visible to the model
        </p>
      ) : null}
      {entries.length === 0 ? (
        <p className="px-3.5 py-2.5 font-label text-[12px] text-muted">no match</p>
      ) : (
        entries.map((entry, index) => (
          <MenuRow
            // Rows have no other stable identity than their kind + name/command.
            key={`${entry.kind}:${entry.kind === "builtin" ? entry.command : entry.name}`}
            entry={entry}
            index={index}
            highlighted={index === highlightIndex}
            onHover={onHover}
            onPick={onPick}
          />
        ))
      )}
    </div>
  );
}
