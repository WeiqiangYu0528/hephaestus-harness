// diffs-plan.md Task 13: one committed row per diffs.md §6.2 deferral ("What is deferred, each
// with a reason"), following web-client.md §9's own established shape for exactly this kind of
// accounting -- a closed list, a reason per member, never an empty string -- but declared as ITS
// OWN closed set rather than folded into `affordances.ts`'s `TuiAffordance` union.
//
// That is a deliberate departure from the §9 precedent, not an oversight, and the reason is
// structural: `TuiAffordance` exists to partition affordances the TUI HAS against ones the web
// client does or does not port (`PORTED`/`NOT_PORTED`, `tables.ts`). Every diffs.md §6.2 row is
// a diff-PANEL scope decision -- gui.md §8 item 9 predicts, and diffs.md §7 confirms, that
// `crates/tui/` changes by zero lines (there is no TUI diff view at all to have parity against).
// Adding these seven as `TuiAffordance` members would force them through `tables.ts`'s
// `PORTED`/`Exclude<TuiAffordance, keyof typeof PORTED>` machinery for a partition that does not
// describe them -- there is no "ported" counterpart for a diff-panel deferral, only "deferred"
// -- and it would also inflate `ALL_TUI_AFFORDANCES`'s count (44 -> 51) and require touching
// `tables.ts`/`tables.test.ts`'s own committed counts (29 PORTED + 16 NOT_PORTED = 45) for a
// change those numbers were never meant to describe. Keeping this set independent is what keeps
// `crates/tui/tests/web_parity.rs` (which pins ONLY the generated slash-command list against
// `Command`, `tui-commands.generated.ts`) and `tables.test.ts`'s own arithmetic assertions
// unchanged, exactly as this task's own "Tests first" list requires.
//
// One §6.2 row is deliberately ABSENT from this file: **Virtualisation**. diffs.md §6.2's own
// text for that row is "Already a committed `NOT_PORTED` row for the transcript (web-client.md
// §9). A diff panel inherits it" -- i.e. it names an EXISTING row (`behavior:search-in-scrollback`
// in `affordances.ts`/`tables.ts`) rather than a new one. Re-declaring it here would be the
// "second wording for the same fact" this codebase's own rule (this file's sibling `DiffPanel.tsx`
// header doc) argues against. Amendment 3 (diffs-plan.md, applied in Task 14) is what extends
// that EXISTING row's reason string to mention `MAX_DIFF_BYTES`/the diff panel; that is a
// documentation-only edit to `tables.ts`'s committed prose and belongs to that task, not this
// one -- this file's own header names the row so a reader does not conclude it was missed.
//
// The `Record<DiffDeferredAffordance, string>` annotation below (not `Exclude`-shaped) is what
// makes BOTH failure modes a compile error here, the same property Global Constraint 19 asks
// for, achieved more simply than `tables.ts` needs to because there is only ONE table, not a
// two-table partition: a missing key fails the `Record` for lacking a required property, and an
// extra key fails object-literal excess-property checking (`satisfies` performs the same check a
// direct type annotation does, TS 4.9+) -- `diffDeferrals.test.ts` re-derives both properties at
// runtime for the same belt-and-braces reason `tables.test.ts` does for its own table.

/** diffs.md §6.2's deferral list, minus Virtualisation (see this file's header doc for why).
 * PROVENANCE: NONE -- not a measured value, a closed list transcribed from diffs.md §6.2's table,
 * in that table's own row order. */
export const DIFF_DEFERRED_AFFORDANCES = [
  "diff:side-by-side",
  "diff:syntax-highlighting",
  "diff:word-level-diff",
  "diff:per-file-lazy-fetch",
  "diff:staging-revert-edit",
  "diff:live-mid-turn-diff",
  "diff:binary-image-visual-diff",
] as const;

/** The closed set this file's two tables below partition completely (trivially -- everything in
 * it is deferred; there is no "ported" counterpart, unlike `TuiAffordance`). */
export type DiffDeferredAffordance = (typeof DIFF_DEFERRED_AFFORDANCES)[number];

/** PROVENANCE: NONE -- not a measured value, a closed list of reason strings transcribed from
 * diffs.md §6.2's own table, in that table's own words (this file's header doc explains why it
 * is declared here rather than folded into `tables.ts`'s `NOT_PORTED`).
 *
 * Each deferral's reason, transcribed close to verbatim from diffs.md §6.2's table (quoted
 * fragments are that table's own words), with an EXPIRY CONDITION appended where the plan or
 * spec names one -- the `/model` row's precedent (`tables.ts`): a reason names the condition
 * under which it stops being true, not only today's verdict, so a future task cannot let it keep
 * being cited once that condition is met. Three of the seven carry one (`per-file-lazy-fetch`,
 * `staging-revert-edit`, `live-mid-turn-diff`); the other four do not, and say so explicitly
 * rather than by silent omission -- `diffDeferrals.test.ts` checks both halves of that split by
 * name, so an expiry condition can never be silently dropped OR silently invented for a row that
 * never had one (Global Constraint 10's "seemed reasonable is not provenance," applied to a
 * deferral reason instead of a numeric constant). */
export const DIFF_NOT_PORTED = {
  "diff:side-by-side":
    "Doubles the layout work and needs intra-line alignment. gui.md §1.4's thin-slice discipline: " +
    "the unified view is what `git diff` produces and what the snapshot ruling delivers " +
    "(diffs.md §6.2). No expiry condition named.",
  "diff:syntax-highlighting":
    "A grammar set, a tokenizer, and an HTML-or-elements decision -- the exact shape " +
    "web-client.md §11.2 refused for markdown. It is also the thing that makes a diff renderer " +
    "need a worker pool (t3code) (diffs.md §6.2). No expiry condition named.",
  "diff:word-level-diff":
    "Pure presentation over data we do not have; git's `--word-diff` is a different render, not " +
    "a refinement of this one (diffs.md §6.2). No expiry condition named.",
  "diff:per-file-lazy-fetch":
    "The `paths` parameter exists (diffs.md §5.2) and the UI does not use it. Building the UI " +
    "before a diff is measured too large is scaffolding for a need that has not spoken " +
    "(design.md 1.7, diffs.md §6.2). Expires once ordinary use shows a diff large enough that " +
    "the per-file affordance would actually help -- diffs.md §10 Q5's own measured-cost " +
    "question, still open (diffs-plan.md Task 14: 'cannot be closed without a week of use, and " +
    "saying so is the answer').",
  "diff:staging-revert-edit":
    "A write path. diffs.md §0 scopes this subsystem to review; revert is t3code's " +
    "`checkpoint.revert` and a different subsystem with a different risk profile (diffs.md " +
    "§6.2). Expires only if a write/revert subsystem is ever specced under its own risk review " +
    "-- diffs-plan.md's own 'After Task 14' notes name `turn/revert` as that trigger, and record " +
    "that it has not been specced.",
  "diff:live-mid-turn-diff":
    "diffs.md §2.3 captures at the turn boundary, so there is nothing to show mid-turn; codex's " +
    "per-`FileChange` cadence is deliberately not copied (diffs.md §6.2). Expires on the same " +
    "`turn/revert`-triggered per-step-capture decision as staging/revert above -- diffs-plan.md's " +
    "'What this plan owns' table names per-step snapshots (diffs.md §2.3) as 'deferred, with " +
    "`turn/revert` named as its trigger.'",
  "diff:binary-image-visual-diff":
    "`Binary files … differ` is what git says and what we show (diffs.md §6.2). No expiry " +
    "condition named -- a visual differ for binary/image content is a distinct feature, not a " +
    "corollary of anything else in this slice.",
} as const satisfies Record<DiffDeferredAffordance, string>;

/** The runtime belt to the type-level brace above (Global Constraint 16(d)'s pattern, the same
 * one `tables.ts`'s `partitionInvariants` applies to its own two-table partition): re-derives
 * completeness and non-emptiness from the VALUES at runtime, independent of whatever the type
 * annotation currently says, so a loosened annotation (e.g. `Record<string, string>`) still
 * fails something. `diffDeferrals.test.ts` calls this and asserts on it. */
export function diffDeferralInvariants(): {
  readonly missing: readonly string[];
  readonly emptyReasons: readonly string[];
} {
  const keys = new Set(Object.keys(DIFF_NOT_PORTED));
  const missing = DIFF_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
  const emptyReasons = Object.entries(DIFF_NOT_PORTED)
    .filter(([, reason]) => reason.trim().length === 0)
    .map(([affordance]) => affordance);
  return { missing, emptyReasons };
}
