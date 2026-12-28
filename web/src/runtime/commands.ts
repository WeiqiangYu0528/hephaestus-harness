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
// Task 12) and skills.md §10.1/§10.2 (skills-plan.md Task 16):
//   /new                -> survives, unchanged (kind "new")
//   /sessions           -> becomes UI: the always-visible sidebar (kind "ui", target "sessions")
//   /status             -> becomes UI: the status-bar popover (kind "ui", target "status")
//   /help               -> becomes UI: the shortcut sheet (kind "ui", target "help")
//   /skills             -> becomes UI: the composer's own `/` menu (kind "ui", target "skills")
//                          -- it is already open the instant the draft starts with "/"
//                          (`ui/Composer.tsx`), so a fully-typed-and-submitted `/skills` is a
//                          quiet no-op, the same shape `/sessions` already has
//   /model <name>       -> survives now that Task 10 landed `models/list` (kind "model")
//   /compact            -> survives (compaction.md §6.4 landed the served capability; kind
//                          "compact"), no argument -- the harness owns the cut (compaction.md
//                          §6.1), so an argument is rejected the same way `/model` with NO
//                          argument is: `unknown`, not a silent no-op
//   /skill <name> [args] -> a skill invocation (kind "skill") -- the canonical, always-available
//                          form (skills.md §10.1): `<name>` is required, everything after it is
//                          the verbatim argument string, `null` when empty. Parsed unconditionally
//                          here (no `known_skill_names` needed for THIS form -- an unknown name
//                          is `ErrorData::UnknownSkill` at submit time, not a parse-time concern,
//                          mirroring `crates/tui/src/command.rs::parse_skill`)
//   /<name> [args]      -> the SAME skill invocation, when `<name>` is not a built-in verb --
//                          this sugar needs the live `skill/list` catalog, so it lives in
//                          {@link resolveSlashLine} below, never in this function (`parseCommand`
//                          stays a pure function of `text` ALONE, exactly like today)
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
  | { readonly kind: "goal"; readonly argument: string }
  | { readonly kind: "ui"; readonly target: "sessions" | "status" | "help" | "skills" }
  | { readonly kind: "dropped"; readonly name: string }
  /** skills.md §7.1/§7.2/§10.1/§10.2 (skills-plan.md Task 16): one `SkillInvocation` bound for
   * `turn/submit`'s own `skills` field, with no other content (the minimal legal submission --
   * cli-crate.md §4.1's REPL already proved the shape works). `arguments` is `null`, never
   * `""`, when the line carried none (distinct from an explicit empty string -- `SkillInvocation`
   * itself makes that same distinction, `wire/generated/SkillInvocation.ts`). */
  | { readonly kind: "skill"; readonly name: string; readonly arguments: string | null }
  | { readonly kind: "unknown"; readonly raw: string };

/** PROVENANCE: NONE -- not a measured value, a closed list (`parseCommand`'s own switch,
 * restated as a `Set` for {@link resolveSlashLine} to query -- see this comment's own next
 * paragraph for why a restatement rather than a re-derivation).
 *
 * Every verb `parseCommand`'s own switch recognizes, reserved and unconditional -- built-in
 * verbs ALWAYS win over a same-named skill (skills.md §10.1's ruling, `crates/tui/src/
 * command.rs::parse`'s own resolution order, ported verbatim: "built-in verbs first, always").
 * `"skill"`/`"skills"` are members too, for the identical reason `parse`'s own match lists them
 * ahead of its `other` catch-all: a skill literally named `status` (or `skill`) can never shadow
 * either, which is exactly why `/skill <name>` remains the escape hatch. {@link resolveSlashLine}
 * is the one caller; kept as a real `Set` (not re-derived from `parseCommand`'s own switch) so a
 * future built-in verb is a one-line addition here rather than a second parallel list to keep in
 * sync by hand -- `commands.test.ts`'s own resolution tests catch a forgotten entry the moment a
 * skill of that name would otherwise win. */
export const BUILTIN_SLASH_VERBS: ReadonlySet<string> = new Set([
  "new",
  "model",
  "compact",
  "goal",
  "sessions",
  "status",
  "help",
  "skills",
  "skill",
  "context",
  "log",
  "seq",
  "export",
  "wire",
  "quit",
]);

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
    case "goal":
      return { kind: "goal", argument: rest && /^(pause|resume|clear|status)$/i.test(rest) ? rest.toLowerCase() : rest ?? "" };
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
    // `/skills` opens the composer's own `/` menu (skills.md §10.2) -- already open the instant
    // the draft starts with "/" (`ui/Composer.tsx`), so a fully-typed-and-submitted `/skills` is
    // a quiet no-op, the same shape `/sessions` already has (`ui/App.tsx`'s own `dispatchCommand`
    // skips `openPanel` for both targets).
    case "skills":
      return { kind: "ui", target: "skills" };
    // `/skill <name> [args]` -- the canonical, always-available skill invocation (skills.md
    // §10.1): a MISSING name is `"unknown"`, the same shape `/model`'s own missing-argument rule
    // uses (`case "model"` above), rather than a fourth `ParsedCommand` error kind this codebase
    // has no other member for.
    case "skill":
      return rest === undefined ? { kind: "unknown", raw: trimmed } : parseSkillCommand(rest);
    default:
      return DROPPED_COMMANDS.has(name) ? { kind: "dropped", name } : { kind: "unknown", raw: trimmed };
  }
}

/** Splits a `/skill <name> [args]` remainder (already trimmed, non-empty -- `splitCommand`'s own
 * `rest` never returns whitespace-only) into `{ kind: "skill" }`: the first whitespace-delimited
 * token is the name, everything after it is the verbatim argument string, `null` when empty --
 * `crates/tui/src/command.rs::parse_skill`, ported. */
function parseSkillCommand(rest: string): ParsedCommand {
  const spaceIndex = rest.indexOf(" ");
  if (spaceIndex === -1) {
    return { kind: "skill", name: rest, arguments: null };
  }
  const name = rest.slice(0, spaceIndex);
  const args = rest.slice(spaceIndex + 1).trim();
  return { kind: "skill", name, arguments: args.length > 0 ? args : null };
}

/** The `/name` sugar's own resolver (skills.md §10.1, `crates/tui/src/command.rs::parse`, ported
 * verbatim down to the resolution order): a `/`-prefixed line whose FIRST token is a `builtins`
 * member is classified by {@link parseCommand} alone, exactly as today -- a skill named after a
 * built-in verb can NEVER shadow it, which is exactly why `/skill <name>` remains the escape
 * hatch. Only once every built-in has failed to match does a `knownSkills` member rewrite the
 * line to `/skill <name> [rest]` and hand THAT to {@link parseCommand} -- so `/<name> [args]` and
 * `/skill <name> [args]` produce the byte-identical `ParsedCommand`. Neither builtins nor
 * knownSkills is read by `parseCommand` itself, which stays a pure function of `text` alone
 * (this file's own header doc) -- the catalog lookup lives ENTIRELY here, one caller,
 * `ui/App.tsx`'s own `handleSubmit`. */
export function resolveSlashLine(line: string, builtins: ReadonlySet<string>, knownSkills: readonly string[]): ParsedCommand {
  const trimmed = line.trim();
  if (!trimmed.startsWith("/")) {
    return { kind: "not_a_command" };
  }
  const { name, rest } = splitCommand(trimmed);
  if (builtins.has(name)) {
    return parseCommand(trimmed);
  }
  if (knownSkills.includes(name)) {
    return parseCommand(rest === undefined ? `/skill ${name}` : `/skill ${name} ${rest}`);
  }
  return { kind: "unknown", raw: trimmed };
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
