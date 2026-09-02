// compaction-plan.md Task 12: one committed row per compaction.md §9.2 deferral ("What is
// deferred, each with a reason"), following `diffDeferrals.ts`'s own established shape for
// exactly this kind of accounting -- itself following web-client.md §9's shape one level up: a
// closed list, a reason per member, never an empty string -- but declared as ITS OWN closed set
// rather than folded into `affordances.ts`'s `TuiAffordance` union, for the identical structural
// reason `diffDeferrals.ts`'s own header doc gives: none of compaction.md §9.2's six rows is a
// TUI-parity decision. Two are inherited architectural rulings with no TUI counterpart at all
// (no async runtime, no seventh tool); the other four are genuinely new client-surface scope
// decisions, but still not a "the TUI has this, the web client does not" fact -- `crates/tui`
// gains NONE of these six either (compaction-plan.md Task 13 ships exactly `/compact`, the
// compacting state, and the outcome sentences, nothing from this table). Folding them into
// `TuiAffordance` would force them through `tables.ts`'s `PORTED`/`Exclude<TuiAffordance, keyof
// typeof PORTED>` machinery for a partition that does not describe them, and would inflate
// `ALL_TUI_AFFORDANCES`'s committed count for a change those numbers were never meant to
// describe -- the same reasoning `diffDeferrals.ts` already established for diffs.md §6.2, kept
// as ONE precedent rather than re-argued a second time.
//
// `/compact` ITSELF is NOT a row in this file -- compaction.md §9.1 makes it a `PORTED` row in
// `tables.ts`, not a `NOT_PORTED`/deferred one, since this plan ships it in both clients. It is
// deliberately NOT added to `tables.ts` by THIS task, though: `tables.ts`'s `PORTED`/`NOT_PORTED`
// partition types every key against `TuiAffordance`, whose slash-command members
// (`tui-commands.generated.ts`) are GENERATED from `Command` (`crates/tui/src/command.rs`,
// `crates/tui/tests/web_parity.rs`'s own drift discipline) -- and `Command` has no `Compact`
// variant yet. Adding `"/compact"` to `PORTED` before that lands would not merely be premature,
// it would fail to COMPILE (`satisfies Partial<Record<TuiAffordance, string>>`'s own excess-
// property check, `tables.ts`'s header doc: "an entry present in both tables is an excess
// property," and the SAME mechanism rejects a key present in NEITHER the closed set NOR either
// table). compaction-plan.md Task 13 (`crates/tui`) is what ships `Command::Compact`, regenerates
// `tui-commands.generated.ts`, and is explicitly the task whose own text says so: "`/compact`
// must appear in `web/src/notported/`'s `PORTED` half or the `Exclude` proof fails to compile --
// which is the two tables working, not an obstacle." This task (web-only, `crates/**` untouched
// by its own scope fence) leaves that wiring for Task 13 to complete, rather than touching
// `crates/tui/src/command.rs` itself.
//
// The `Record<CompactionDeferredAffordance, string>` annotation below (not `Exclude`-shaped) is
// what makes BOTH failure modes a compile error here, for the identical reason `diffDeferrals.ts`
// gives: there is only ONE table, not a two-table partition, since every member of this closed
// set is deferred -- there is no "ported" counterpart. `compactionDeferrals.test.ts` re-derives
// both properties at runtime for the same belt-and-braces reason `diffDeferrals.test.ts`/
// `tables.test.ts` do for their own tables.

/** compaction.md §9.2's deferral list, in that table's own row order. PROVENANCE: NONE -- not a
 * measured value, a closed list transcribed from compaction.md §9.2's table. */
export const COMPACTION_DEFERRED_AFFORDANCES = [
  "compaction:context-visualizer",
  "compaction:extension-hooks",
  "compaction:pruned-content-retrieval",
  "compaction:background-summarization",
  "compaction:per-message-summary-detail",
  "compaction:resume-time-dialog",
] as const;

/** The closed set this file's table below partitions completely (trivially -- everything in it
 * is deferred; there is no "ported" counterpart, unlike `TuiAffordance`). */
export type CompactionDeferredAffordance = (typeof COMPACTION_DEFERRED_AFFORDANCES)[number];

/** PROVENANCE: NONE -- not a measured value, a closed list of reason strings transcribed close
 * to verbatim from compaction.md §9.2's own table (quoted fragments are that table's own words),
 * with an EXPIRY CONDITION appended where the spec names one -- the `/model` row's precedent
 * (`tables.ts`, "expired exactly as designed"): a reason names the condition under which it stops
 * being true, not only today's verdict, so a future task cannot let it keep being cited once that
 * condition is met. Two of the six carry one (`context-visualizer`'s own named trigger,
 * `resume-time-dialog`'s own "revisit when"); the other four do not, and say so explicitly rather
 * than by silent omission -- `compactionDeferrals.test.ts` checks both halves of that split by
 * name, so an expiry condition can never be silently dropped OR silently invented for a row that
 * never had one (Global Constraint 10's "seemed reasonable is not provenance," applied to a
 * deferral reason instead of a numeric constant). */
export const COMPACTION_NOT_PORTED = {
  "compaction:context-visualizer":
    "A /context budget visualiser (claude-code's /context, /usage; deepagents' /context-doctor) needs the " +
    "context window on the wire -- a field on ModelProfileView and therefore a second protocol change -- " +
    "to show a percentage (compaction.md §9.2). Until then the events say what happened and that is the " +
    "honest minimum. Expires the first time a user asks why compaction fired when it did (compaction.md " +
    "§9.2's own named trigger).",
  "compaction:extension-hooks":
    "PreCompact/PostCompact extension hooks: the extension protocol is a deferred experiment with no " +
    "activation (design.md 2.8); compaction.md §8.5 rules that when it activates it implements " +
    "CompactionHooks rather than inventing its own (compaction.md §9.2). Expires once the extension " +
    "protocol experiment activates -- at that point it implements the existing CompactionHooks seam " +
    "rather than a new PreCompact/PostCompact hook of its own.",
  "compaction:pruned-content-retrieval":
    "Model-visible retrieval of pruned content (hermes' session_search_tool) is a seventh tool, which " +
    "design.md 3.3 refuses (compaction.md §9.2, §12 Q6). No expiry condition named.",
  "compaction:background-summarization":
    "Background summarization (jcode's BackgroundStarted) needs an async runtime this workspace does not " +
    "have (compaction.md §4.7, §9.2, §12 Q4). No expiry condition named.",
  "compaction:per-message-summary-detail":
    "Per-message rendering of what a summary replaced (\"show me the 40 steps behind this line\"): the " +
    "data is in the log and log/eventsBySeq already reaches it; building the UI before anyone has asked " +
    "is scaffolding for a need that has not spoken (design.md 1.7, compaction.md §9.2). No expiry " +
    "condition named.",
  "compaction:resume-time-dialog":
    "A resume-time \"compact and continue / keep full history\" dialog (t3code's) presupposes a session " +
    "too large to resume, which SCHEMA_VERSION's fail-closed gate already refuses for a different reason " +
    "(compaction.md §9.2). Revisit when a resumable session first exceeds a window.",
} as const satisfies Record<CompactionDeferredAffordance, string>;

/** The runtime belt to the type-level brace above (Global Constraint 16(d)'s pattern, the same
 * one `diffDeferrals.ts`/`tables.ts` apply to their own tables): re-derives completeness and
 * non-emptiness from the VALUES at runtime, independent of whatever the type annotation currently
 * says. `compactionDeferrals.test.ts` calls this and asserts on it. */
export function compactionDeferralInvariants(): {
  readonly missing: readonly string[];
  readonly emptyReasons: readonly string[];
} {
  const keys = new Set(Object.keys(COMPACTION_NOT_PORTED));
  const missing = COMPACTION_DEFERRED_AFFORDANCES.filter((a) => !keys.has(a));
  const emptyReasons = Object.entries(COMPACTION_NOT_PORTED)
    .filter(([, reason]) => reason.trim().length === 0)
    .map(([affordance]) => affordance);
  return { missing, emptyReasons };
}
