// UI fix-up (2026-09-03, item 5): the shortcut sheet's "ported from the TUI" section and the
// composer's own `/` menu (`SkillMenu.tsx`'s `builtinMenuEntries`) both used to render
// `notported/tables.ts`'s `PORTED` values verbatim for the slash-verb rows -- but those values
// are the PARITY PROOF's own prose (spec citations, backticked wire method names, the reasoning
// for why a row moved between tables), written for a reader of that file, not for a human
// looking for what a command DOES. This is the one plain sentence per verb both human surfaces
// share instead -- `tables.ts` itself is untouched, so the parity proof still carries its own
// full reasoning.
//
// Typed as a TOTAL record over the PORTED table's own slash-verb keys (`Extract<keyof typeof
// PORTED, TuiSlashCommand>`, not a hand-typed union) -- the same "derive the type from the
// data, do not duplicate it" shape this codebase uses throughout (`notported/affordances.ts`'s
// own header doc), which is what makes a FUTURE slash verb landing in `PORTED` a `tsc` error
// here until this record grows a matching sentence, rather than a silent gap a human notices
// only by reading source.
import { PORTED } from "../notported/tables";
import type { TuiSlashCommand } from "../notported/tui-commands.generated";

/** `PORTED`'s own keys, narrowed to the ones that are slash verbs at all (`PORTED` also carries
 * `key:*`/`behavior:*` rows, which have no `/` form and so no place in this record). */
type PortedSlashVerb = Extract<keyof typeof PORTED, TuiSlashCommand>;

/** PROVENANCE: NONE -- documentation content, not a tuned value, the same footing `ui/
 * ShortcutSheet.tsx`'s own `SHORTCUTS` array already stands on. One short, plain sentence per
 * verb, sentence case, no backticks or spec citations (Constraint: this is the HUMAN surface;
 * `tables.ts`'s `PORTED` values remain the developer-facing parity proof, unchanged). */
export const SLASH_HELP: { readonly [K in PortedSlashVerb]: string } = {
  "/compact": "compact the context now",
  // observability-plan.md Task 5: `/export` moved into `PORTED` (Amendment 3), which makes this
  // TOTAL record require a matching sentence -- exactly the mechanism this file's own header doc
  // describes ("a FUTURE slash verb landing in PORTED [is] a tsc error here until this record
  // grows a matching sentence"). Outside Task 5's own file list, but required by the type
  // system: the trace pane's `Session log ⤓` button is this affordance's real UI, not a `/`
  // command, but `/export` is still one of `PORTED`'s own slash-verb keys (the TUI's own
  // `/export <path>`), so it still needs a plain sentence here.
  "/export": "download the session's full event log",
  "/help": "this sheet",
  "/model": "pick a model for a new session",
  "/new": "start a new session",
  "/sessions": "show the sessions ledger",
  "/skill": "run a project skill",
  "/skills": "list the project's skills",
  "/status": "daemon facts and capabilities",
};
