// web-client-plan.md Task 17: `TuiAffordance`, the closed set `tables.ts`'s `PORTED`/
// `NOT_PORTED` partition (web-client.md §9's ruling). Three kinds of member, one generated and
// two hand-declared:
//
//   - Slash commands (`TuiSlashCommand`, `tui-commands.generated.ts`) -- GENERATED from
//     `Command` (`crates/tui/src/command.rs`) by `crates/tui/tests/web_parity.rs` under Task 4's
//     drift discipline. Adding or renaming a TUI slash command breaks the generated file's own
//     drift test AND (via `ALL_TUI_AFFORDANCES`/`TuiAffordance` below) breaks `tables.ts`'s
//     `Record`s if the new command is not sorted into one of the two tables.
//   - Key affordances (`TuiKeyAffordance`, `TUI_KEY_AFFORDANCES` below) -- hand-declared,
//     because a ratatui keymap is not a machine-readable set (§9's own words).
//   - Behaviour affordances (`TuiBehaviorAffordance`, `TUI_BEHAVIOR_AFFORDANCES` below) --
//     hand-declared, for the same reason: rendering/protocol behaviours tui-crate.md §5.1,
//     §5.2, §5.8 describe in prose, not in any enum this repo could generate from.
//
// `ALL_TUI_AFFORDANCES` is the SINGLE source of both the runtime array (what `tables.test.ts`'s
// runtime census checks against, mirroring `wire/census.ts`'s pattern for every OTHER closed
// set in this codebase) and the `TuiAffordance` TYPE (`(typeof ALL_TUI_AFFORDANCES)[number]`) --
// one array, not a hand-typed union kept in sync with a hand-typed array by discipline alone,
// which is exactly the kind of dual-maintenance risk Global Constraint 16 exists to remove.
import { TUI_SLASH_COMMANDS } from "./tui-commands.generated";

/** PROVENANCE: NONE -- not a measured value, a closed list. Key bindings tui-crate.md
 * §5.1/§5.2/§5.3/§5.5 name, ported or not. Declared by hand (§9: "a ratatui keymap is not a
 * machine-readable set") -- each member below is named in either `tables.ts`'s `PORTED` or
 * `NOT_PORTED`, and `tables.test.ts`'s runtime census fails loudly if one is ever added here
 * without a matching table entry. */
export const TUI_KEY_AFFORDANCES = [
  // Ported (web-client.md §9's ported table, rows: "Enter sends", "Esc closes the open
  // overlay", "Esc interrupts a running turn", "overlay Enter switch chain", "overlay n new",
  // "overlay c close").
  "key:enter-send",
  "key:esc-close-overlay",
  "key:esc-interrupt",
  "key:overlay-enter-switch",
  "key:overlay-n-new",
  "key:overlay-c-close",
  // `key:overlay-d-delete` joins the ported half here, not the not-ported half below: batch E8
  // (gui.md §8 item 8's UI half) gave the TUI overlay a `d` = hide row, and gui.md §8 item 8's
  // UI half (landed 2026-09-19) now gives the web client a delete affordance of its own too --
  // `ui/Sidebar.tsx`'s `data-session-delete` row control -- so the row this comment used to cite
  // as "deliberately NOT ported per gui.md §133's ruling" moves to `PORTED` below. See
  // `tables.ts`'s own `PORTED` entry for the web form.
  "key:overlay-d-delete",
  // permission-modes-plan.md Task 9/10 (permission-modes.md §12.2's Ruling P14): `Shift+Tab`
  // cycles the mode on the TUI side (Task 10's own file, `crates/tui/src/screens/session.rs`,
  // not this plan's -- registered here NOW because §12.2 rules the affordance a KEYBINDING with
  // no `/mode` slash command, so there is no generated `Command` variant to widen
  // `TUI_SLASH_COMMANDS` the way `/compact`/`/skills` did; the `Exclude`/`Record` pair below is
  // what makes forgetting this hand-declared row a `tsc` error the moment Task 10 lands). Joins
  // the ported half here, not the not-ported half below: the web client's own mode chip
  // (`ui/ModeChip.tsx`, this task) is the web form Task 10's own TUI keybinding is ported
  // against, the same "PORTED, with the web form named" shape `key:overlay-d-delete` above set.
  "key:shift-tab-mode",
  // Not ported (§9's not-ported table).
  "key:alt-left-right",
  "key:kill-to-eol",
  "key:history-up-down",
  "key:pgup-pgdn",
  "key:bracketed-paste",
] as const;
export type TuiKeyAffordance = (typeof TUI_KEY_AFFORDANCES)[number];

/** PROVENANCE: NONE -- not a measured value, a closed list. Rendering, protocol, and
 * lifecycle behaviours tui-crate.md §5.1/§5.2/§5.4/§5.5/§5.7/§5.8 name, ported or not --
 * declared by hand for the same reason `TUI_KEY_AFFORDANCES` is. */
export const TUI_BEHAVIOR_AFFORDANCES = [
  // Ported (§9's ported table, in the doc's own row order).
  "behavior:chat-first-entry",
  "behavior:continue-resume",
  "behavior:mid-turn-steer",
  "behavior:approval-modal-args-first",
  "behavior:chat-item-projection",
  "behavior:tool-cards-in-place",
  "behavior:stream-delta-accumulation",
  "behavior:local-echo-reconciliation",
  "behavior:thinking-dimmed",
  "behavior:journal-hidden-default",
  "behavior:shadow-one-line-notice",
  "behavior:preamble-session-started",
  "behavior:spinner-elapsed",
  "behavior:token-totals",
  "behavior:capability-gating-both-directions",
  "behavior:no-provider-notice",
  // The inversion (§9: "one deferral inverts, and the inversion is a row too") -- mouse
  // support is DEFERRED in the TUI (tui-crate.md §5.5: mouse capture breaks terminal-native
  // select-and-copy) but PORTED here, because a browser has no such cost.
  "behavior:mouse-support",
  // Not ported (§9's not-ported table).
  "behavior:log-append-fallback",
  "behavior:configurable-themes",
  "behavior:split-panes",
  "behavior:search-in-scrollback",
  "behavior:streaming-markdown",
] as const;
export type TuiBehaviorAffordance = (typeof TUI_BEHAVIOR_AFFORDANCES)[number];

/** PROVENANCE: NONE -- not a measured value, a derived closed list (the concatenation of the
 * three above). The whole closed set, one array (see this file's own header doc for why a
 * single array, rather than a hand-typed union plus a hand-typed array, is what removes the
 * dual-maintenance risk). Order is GENERATED-then-hand-declared, never alphabetical or
 * object-key order (Global Constraint 9) -- irrelevant to `Record`/`Exclude` correctness, which
 * is structural, but kept deterministic anyway since this array is also what
 * `tables.test.ts`'s runtime census walks. */
export const ALL_TUI_AFFORDANCES = [...TUI_SLASH_COMMANDS, ...TUI_KEY_AFFORDANCES, ...TUI_BEHAVIOR_AFFORDANCES] as const;

/** The closed set `tables.ts`'s `PORTED`/`NOT_PORTED` partition (web-client.md §9's ruling). */
export type TuiAffordance = (typeof ALL_TUI_AFFORDANCES)[number];
