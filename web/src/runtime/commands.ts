// Slash commands (web-client-plan.md Task 15; spec §6.4): what survives, what becomes UI, what
// is dropped. Pure parsing only -- no dispatch, no IO, no React (Global Constraint 20's "the
// reducer is pure" extended to every helper it, or `ui/App.tsx`, calls). `ui/App.tsx` is the one
// caller: a `/`-prefixed composer submission is classified here first, and only the "new"/
// "model"/"dropped"/"unknown" kinds ever reach `runtime/reducer.ts` as an `AppEvent` -- the "ui"
// kind (`/sessions`, `/status`, `/help`) never touches the store at all, because opening a
// panel that is otherwise always-visible (the sidebar) or already reachable (the status
// popover, the shortcut sheet) is presentation state, not application state a layer-1 test over
// the wire needs to see.
//
// spec §6.4's own table, ported exactly, plus compaction.md §9.1 item 2 (compaction-plan.md
// Task 12):
//   /new                -> survives, unchanged (kind "new")
//   /sessions           -> becomes UI: the always-visible sidebar (kind "ui", target "sessions")
//   /status             -> becomes UI: the status-bar popover (kind "ui", target "status")
//   /help               -> becomes UI: the shortcut sheet (kind "ui", target "help")
//   /model <name>       -> survives now that Task 10 landed `models/list` (kind "model")
//   /compact            -> survives (compaction.md §6.4 landed the served capability; kind
//                          "compact"), no argument -- the harness owns the cut (compaction.md
//                          §6.1), so an argument is rejected the same way `/model` with NO
//                          argument is: `unknown`, not a silent no-op
//   /context, /log,
//   /seq, /export,
//   /wire, /quit        -> dropped, each a Task 17 row (kind "dropped")
//   anything else       -> unknown (kind "unknown")
//   no leading "/"      -> not a command at all (kind "not_a_command")
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

export type ParsedCommand =
  | { readonly kind: "not_a_command" }
  | { readonly kind: "new" }
  | { readonly kind: "model"; readonly name: string }
  | { readonly kind: "compact" }
  | { readonly kind: "ui"; readonly target: "sessions" | "status" | "help" }
  | { readonly kind: "dropped"; readonly name: string }
  | { readonly kind: "unknown"; readonly raw: string };

/** spec §6.4's dropped row, named once so `parseCommand` and its own test can both point at the
 * same closed list rather than two hand-typed copies drifting apart. Not `export const` (no
 * provenance census applies: this is a closed vocabulary list, not a threshold/timeout/backoff
 * value Global Constraint 8 governs) -- kept module-private for that reason. */
const DROPPED_COMMANDS: ReadonlySet<string> = new Set(["context", "log", "seq", "export", "wire", "quit"]);

/** Splits `/model gpt-4o` into `["model", "gpt-4o"]`; `/model` alone into `["model", undefined]`.
 * Whitespace-delimited, first token lowercased for matching (`/Model` and `/model` are the same
 * command; a model NAME itself is matched case-sensitively downstream, in `resolveModel`, since
 * `ModelProfileView.name` is server-authored and this client never guesses at its casing). */
function splitCommand(text: string): { readonly name: string; readonly rest: string | undefined } {
  const withoutSlash = text.slice(1);
  const spaceIndex = withoutSlash.indexOf(" ");
  if (spaceIndex === -1) {
    return { name: withoutSlash.toLowerCase(), rest: undefined };
  }
  const rest = withoutSlash.slice(spaceIndex + 1).trim();
  return { name: withoutSlash.slice(0, spaceIndex).toLowerCase(), rest: rest.length > 0 ? rest : undefined };
}

/** Classifies one composer line. `text` is the RAW, untrimmed submission -- `ui/App.tsx` trims
 * before calling `onSubmit` already (`Composer.tsx`'s own `submit`), so this function does not
 * repeat that, but it does not assume it either: a line that trims to empty or does not start
 * with `/` after trimming is `"not_a_command"`, never a crash. */
export function parseCommand(text: string): ParsedCommand {
  const trimmed = text.trim();
  if (!trimmed.startsWith("/")) {
    return { kind: "not_a_command" };
  }
  const { name, rest } = splitCommand(trimmed);
  switch (name) {
    case "new":
      return { kind: "new" };
    case "model":
      // `/model` with no argument is not a valid switch (there is nothing to resolve against
      // the roster) -- rendered as "unknown" rather than silently doing nothing, so the human
      // sees why nothing happened.
      return rest === undefined ? { kind: "unknown", raw: trimmed } : { kind: "model", name: rest };
    case "compact":
      // The inverse of `/model`'s own rule: the harness owns the cut (compaction.md §6.1 -- both
      // `range` and `strategy` are always `null` on this command's own request), so an ARGUMENT
      // here is the thing rendered as "unknown" rather than silently ignored.
      return rest === undefined ? { kind: "compact" } : { kind: "unknown", raw: trimmed };
    case "sessions":
      return { kind: "ui", target: "sessions" };
    case "status":
      return { kind: "ui", target: "status" };
    case "help":
      return { kind: "ui", target: "help" };
    default:
      return DROPPED_COMMANDS.has(name) ? { kind: "dropped", name } : { kind: "unknown", raw: trimmed };
  }
}

/** Resolves a `/model <name>` argument against the roster `runtime/entry.ts`'s `models/list`
 * fetched at entry (spec §6.4, tui-crate.md §5.8's own `/model` lookup, ported): matched against
 * BOTH `ModelProfileView.name` (the selection key) and `.model_tag` (the underlying model,
 * offered as a convenience since two profiles can point at the SAME tag and a human is more
 * likely to remember the tag than a profile alias) -- `name` wins a tie, since it is what
 * `session/create { model }` actually sends and what a roster entry's OWN identity is keyed by.
 * `null` when nothing matches, which `runtime/reducer.ts`'s `switch_model` case renders as an
 * honest "no such model" notice rather than silently doing nothing. */
export function resolveModel(models: readonly ModelProfileView[], name: string): ModelProfileView | null {
  const byName = models.find((m) => m.name === name);
  if (byName !== undefined) {
    return byName;
  }
  return models.find((m) => m.model_tag === name) ?? null;
}
