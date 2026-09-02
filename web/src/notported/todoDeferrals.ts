// todo-plan.md Task 8: one committed row per todo.md §6.4 deferral ("Deferred, each with a
// reason"), following `diffDeferrals.ts`'s own established shape EXACTLY -- itself following
// `compactionDeferrals.ts`'s and, one level up, `web-client.md §9`'s: a closed list, a reason
// per member, never an empty string -- but declared as ITS OWN closed set rather than folded
// into `affordances.ts`'s `TuiAffordance` union, for the identical structural reason
// `diffDeferrals.ts`'s and `compactionDeferrals.ts`'s own header docs give: none of todo.md
// §6.4's seven rows is a TUI-parity decision. Two of the seven ARE about the TUI specifically
// (the panel and the `/todos` command), but even those are not "the TUI has this, the web client
// does not" -- it is the other direction, and todo.md §6.3's own ruling is that `crates/tui/`
// changes by ZERO lines for this item (measured, not asserted, by todo-plan.md Task 9). Folding
// any of these seven into `TuiAffordance` would force them through `tables.ts`'s
// `PORTED`/`Exclude<TuiAffordance, keyof typeof PORTED>` machinery for a partition that does not
// describe them, and would inflate `ALL_TUI_AFFORDANCES`'s committed count and `tables.ts`'s own
// committed PORTED/NOT_PORTED arithmetic for a change those numbers were never meant to describe
// -- the same reasoning `diffDeferrals.ts` established for diffs.md §6.2 and `compactionDeferrals.ts`
// re-used for compaction.md §9.2, kept as ONE precedent rather than re-argued a third time.
// `ALL_TUI_AFFORDANCES` and `tables.ts`'s committed counts are therefore UNCHANGED by this file,
// by construction rather than by discipline: nothing here imports from or is imported by
// `affordances.ts`/`tables.ts`.
//
// The `Record<TodoDeferredAffordance, string>` annotation below (not `Exclude`-shaped) is what
// makes BOTH failure modes a compile error here, for the identical reason `diffDeferrals.ts` and
// `compactionDeferrals.ts` give: there is only ONE table, not a two-table partition, since every
// member of this closed set is deferred -- there is no "ported" counterpart. `todoDeferrals.test.ts`
// re-derives both properties at runtime for the same belt-and-braces reason the two sibling test
// files do for their own tables.

/** todo.md §6.4's deferral list, in that table's own row order. PROVENANCE: NONE -- not a
 * measured value, a closed list transcribed from todo.md §6.4's table. */
export const TODO_DEFERRED_AFFORDANCES = [
  "todo:human-editable-list",
  "todo:priority",
  "todo:goals-acceptance-criteria",
  "todo:nested-subtasks",
  "todo:transcript-inline-delta",
  "todo:tui-panel-and-slash-command",
  "todo:per-subagent-catalog-policy",
] as const;

/** The closed set this file's table below partitions completely (trivially -- everything in it
 * is deferred; there is no "ported" counterpart, unlike `TuiAffordance`). */
export type TodoDeferredAffordance = (typeof TODO_DEFERRED_AFFORDANCES)[number];

/** PROVENANCE: NONE -- not a measured value, a closed list of reason strings transcribed close
 * to verbatim from todo.md §6.4's own table (quoted fragments are that table's own words, or the
 * words of the section its row cites), with an EXPIRY CONDITION appended where the spec or an
 * amendment names one -- the `/model` row's precedent (`tables.ts`), re-used by
 * `diffDeferrals.ts` and `compactionDeferrals.ts`: a reason names the condition under which it
 * stops being true, not only today's verdict, so a future task cannot let it keep being cited
 * once that condition is met. Three of the seven carry one (`priority`'s §11 Q1 revisit
 * trigger, `transcript-inline-delta`'s own "no vocabulary change" claim, and
 * `tui-panel-and-slash-command`'s §11 Q4 / Amendment 5 shared ruling); the other four do not, and
 * say so explicitly rather than by silent omission -- `todoDeferrals.test.ts` checks both halves
 * of that split by name, so an expiry condition can never be silently dropped OR silently
 * invented for a row that never had one (Global Constraint 10's "seemed reasonable is not
 * provenance," applied to a deferral reason instead of a numeric constant). */
export const TODO_NOT_PORTED = {
  "todo:human-editable-list":
    "A write path with no protocol method behind it, and no ruling on what it means for the " +
    "model's own plan to be edited underneath it while a turn may still be in flight (todo.md " +
    "§6.1, §6.4). No expiry condition named.",
  "todo:priority":
    "§2.1 refuses a second ordering that can disagree with the first -- list order alone is the " +
    "only ranking a `todo` call carries (todo.md §2.1, §6.4). Expires at the first rendered list " +
    "where reading order is visibly the wrong order -- §11 Q1's own named revisit trigger.",
  "todo:goals-acceptance-criteria":
    "Out of this spec's own scope (§0); dcode's `/goal` -- \"a persistent objective plus " +
    "acceptance criteria,\" graded by a rubric middleware with read-only repo access -- is a " +
    "materially different bet (\"what does done mean\" rather than \"what are the steps\") and a " +
    "separate experiment, not a corollary of this one (todo.md §11 Q6, §6.4). No expiry " +
    "condition named.",
  "todo:nested-subtasks":
    "Nesting needs ids (hermes's `parent` field), ids need addressing, and addressing a list by " +
    "id is exactly the merge-by-id mechanism §1.3 refuses outright for the whole tool (todo.md " +
    "§1.3, §6.4). No expiry condition named.",
  "todo:transcript-inline-delta":
    "A transcript-inline delta render (\"2 items completed since last call,\" jcode's renderer) " +
    "is presentation over data the client already has -- it is the second-best reason to have " +
    "wanted the mirror event in the first place (todo.md §6.4). Expires whenever someone wants " +
    "it enough to build it -- no vocabulary or wire change required, unlike every other row in " +
    "this table (todo.md §6.4's own words: \"it can be built later from the same data with no " +
    "vocabulary change\").",
  "todo:tui-panel-and-slash-command":
    "A pinned TUI panel and a `/todos` command are both refused: the panel would need a new " +
    "`ChatItem` variant or a new screen, and the command would force a `Command` variant, a " +
    "`crates/tui/tests/web_parity.rs` regeneration, and a `PORTED`/`NOT_PORTED` decision in " +
    "`tables.ts` -- real machinery for an experiment whose pre-registered default outcome is " +
    "removal (todo.md §6.3, §6.4). Expires once the shared TUI-parity question -- this spec's " +
    "own §11 Q4, the second instance of diffs.md §10 Q10's -- is ruled once for both capabilities " +
    "rather than deferred a third time (todo-plan.md Amendment 5).",
  "todo:per-subagent-catalog-policy":
    "Per-subagent catalog policy (opencode's `todowrite: deny`) has nothing to gate yet: " +
    "subagents do not exist, and §10.1 already excludes `todo` from a child session's catalog " +
    "outright once they do -- a coarser, already-settled ruling than a configurable per-subagent " +
    "policy would be (todo.md §10, §10.1, §6.4). No expiry condition named.",
} as const satisfies Record<TodoDeferredAffordance, string>;

/** The runtime belt to the type-level brace above (Global Constraint 16(d)'s pattern, the same
 * one `diffDeferrals.ts`/`compactionDeferrals.ts`/`tables.ts` apply to their own tables):
 * re-derives completeness and non-emptiness from the VALUES at runtime, independent of whatever
 * the type annotation currently says. `todoDeferrals.test.ts` calls this and asserts on it. */
export function todoDeferralInvariants(): {
  readonly missing: readonly string[];
  readonly emptyReasons: readonly string[];
} {
  const keys = new Set(Object.keys(TODO_NOT_PORTED));
  const missing = TODO_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
  const emptyReasons = Object.entries(TODO_NOT_PORTED)
    .filter(([, reason]) => reason.trim().length === 0)
    .map(([affordance]) => affordance);
  return { missing, emptyReasons };
}
