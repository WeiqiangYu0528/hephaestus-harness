// THE HEAT GAUGE'S PURE HALF (docs/plans/ui-product-pass.md, "Signature" item 2, U2). The plan's
// second signature element reads one thing: how much room the session has left. Its fill is
// `body_tokens / body_budget`; its five states are `cold | warm | hot | quenched | unknown`. Since
// ui-mac-native-plan.md T6 the reading is drawn as the composer's context ring (`ui/ring.ts`);
// this file, and the "gauge" in its prose, keep the original name.
//
// WHY THIS FILE EXISTS SEPARATELY FROM THE MARKUP: `ui/Composer.tsx` draws the reading as the
// composer's context ring (`ui/ring.ts`), and this project has no DOM renderer at layer 1 (Global
// Constraint 13, `vitest.config.ts`'s `environment: "node"`) -- so the DECISION (which state,
// what fill, what the readout says) lives here, as total pure functions `heat.test.ts` can
// exercise directly, exactly the split `ui/Composer.tsx`'s own `decideEnterAction` and
// `ui/sessionCard.ts`'s `sidebarRowFields` already use.
//
// THE HONEST `unknown` (the plan's own ruling, verbatim: "the gauge never guesses a budget it
// wasn't given"). `body_budget` -- the model's configured context window -- IS on the wire now
// (ctx-window-plan.md Tasks 1-3, PROTOCOL_VERSION 17->18: `SessionSummary.context_window`), but
// it is still honestly `null` for any session on a model whose window is unconfigured or
// undiscovered -- that is the ORDINARY state for such a model, not a degraded one, and
// `ui/App.tsx` passes it straight through rather than guessing a default. When `bodyBudget` is
// `null` (or `bodyTokens` hasn't sampled yet -- no turn has run), the shipped state is `unknown`,
// rendered as a dashed outline reading "no window". That is the behaviour, not a placeholder.
// Whenever a real budget IS known, this file already computes the other four states and nothing
// about the markup changes.
//
// Global Constraint 10 applies throughout: `null` in, `unknown` out -- never a fabricated 0 %, and
// never a default 200 k window standing in for a fact the client was not told.

/** The gauge's five states (the plan's own vocabulary, verbatim). A closed union, so a sixth
 * state is a compile error at every `Record<HeatState, …>` in `ui/Composer.tsx` rather than a
 * silently unstyled bar. */
export type HeatState = "cold" | "warm" | "hot" | "quenched" | "unknown";

/** Where `warm` begins, as a percent of the body budget.
 *
 * PROVENANCE: `crates/core/src/config.rs`'s `COMPACTION_TARGET_PERCENT` (60) -- the level the
 * harness's own preventive pass compacts DOWN to (docs/design/compaction.md §2.4). Below it the
 * session sits at or under its post-compaction resting level, which is exactly what "cold" should
 * mean; at it, the body has climbed back past everything the last pass reclaimed. Not a number
 * picked to look right on a bar: both of this gauge's boundaries are the harness's own constants,
 * so the instrument reads the same thresholds the machine acts on. */
export const HEAT_WARM_PERCENT = 60;

/** Where `hot` begins, as a percent of the body budget.
 *
 * PROVENANCE: `crates/core/src/config.rs`'s `COMPACTION_TRIGGER_PERCENT` (85) -- the percent of
 * the body budget at which the preventive compaction trigger actually fires (compaction.md §2.4,
 * whose own provenance row cites deepagents' `trigger=("fraction", 0.85)`). The plan asks the
 * gauge to go "white-hot as the preventive threshold nears"; this IS that threshold. */
export const HEAT_HOT_PERCENT = 85;

/** Everything the gauge needs, and nothing else -- each member a fact `ui/App.tsx` reads off
 * `AppState`, never something this module could look up for itself (Constraint 14). */
export interface HeatInput {
  /** How many tokens the live context body currently holds, or `null` when no sample has ever
   * arrived. `ui/App.tsx` derives this from `AppState.latestTokens` -- the NEWEST
   * `MetricSample::Tokens` on the active session, not the running fold (`AppState.tokens`):
   * `runtime/reducer.ts`'s own doc on `latestTokens` explains why the fold would peg this gauge
   * hot within a few turns of any budget arriving. See `ui/App.tsx`'s own comment for the exact
   * sum and how it compares to `crates/core/src/compaction.rs`'s `body_tokens`. */
  readonly bodyTokens: number | null;
  /** The configured context window, or `null` when the client was never told one -- ordinary for
   * a model with no known window, not a degraded state (this file's own header doc). */
  readonly bodyBudget: number | null;
  /** Whether a compaction is the most recent thing that happened on this session -- the plan's
   * `quenched`: "a visible drop... when a compaction lands". Computed by `ui/App.tsx` from the
   * chat projection's own newest `compacted` row, not invented here. */
  readonly justCompacted: boolean;
}

/** WHY `unknown` HAS TWO CAUSES (defect fix, coordinator's in-product review): `heatLabel` used
 * to print the plan's own words -- "no window" -- for BOTH of `usable()`'s two failure paths
 * below, which is a lie in the second one: a session on a model WITH a known, real
 * `bodyBudget` but no token sample yet (no turn has run since connecting) has a window, it
 * simply has not been read yet. `reason` names which fact is missing, so `heatLabel` can say
 * the true one -- "no window" only when `bodyBudget` itself is `null`, "no usage yet" when the
 * budget is known and only the sample is missing. `data-heat-state` stays `"unknown"` for BOTH
 * (unchanged markup contract, on the composer's context ring, `ui/ring.ts`) -- this is a LABEL
 * distinction, not a new gauge state; the ring still draws no arc either way, for the identical
 * reason `heatReading`'s own doc gives (`unknown` outranks `quenched`: a drop needs a fill to
 * drop from, and neither cause here has one). */
export type UnknownReason = "no_window" | "no_usage";

/** What the gauge draws -- a DISCRIMINATED UNION, not a record of three independently-nullable
 * fields, so "there is no fill" and "the state is `unknown`" are the same fact by construction.
 * That is what lets the markup narrow once (`fill === null`) and then index a
 * `Record<Exclude<HeatState, "unknown">, …>` of fill colours with no cast and no unreachable
 * default: a bar with a width always has a colour, and a bar with neither is the dashed
 * "no window" outline. */
export type HeatReading =
  | { readonly state: "unknown"; readonly fill: null; readonly percent: null; readonly reason: UnknownReason }
  | {
      readonly state: Exclude<HeatState, "unknown">;
      /** `0`–`1`, clamped, for the bar's own width. */
      readonly fill: number;
      /** The same fraction as a whole percent, for the mono readout. */
      readonly percent: number;
    };

/** A number this gauge is willing to divide with: finite, non-negative, and (for a budget) not
 * zero. A `NaN`/`Infinity` slipping in from a malformed sample must read `unknown`, not paint a
 * bar of undefined width -- the same defensive-but-silent convention the rest of this codebase
 * uses for a value that "should not happen". */
function usable(value: number | null, positiveOnly: boolean): value is number {
  return value !== null && Number.isFinite(value) && (positiveOnly ? value > 0 : value >= 0);
}

/** The gauge's whole decision, in one total function.
 *
 * ORDER MATTERS, and this is the order the plan argues for: `unknown` is checked FIRST, ahead of
 * `quenched`. A compaction landing with no configured window is still a real event -- but
 * `quenched` is defined as a visible DROP of the fill, and a gauge with no budget has no fill to
 * drop. Claiming otherwise would be the exact fabrication the `unknown` state exists to refuse.
 * (`ui/Transcript.tsx`'s compacted row is where a compaction with no budget stays visible.) */
export function heatReading({ bodyTokens, bodyBudget, justCompacted }: HeatInput): HeatReading {
  // Checked as two SEPARATE gates, not one `||` (defect fix, above): `reason` needs to know
  // WHICH one failed, and `bodyBudget` is checked first because it is the more fundamental of
  // the two facts -- a model with no known window has nothing for a token sample to be a
  // fraction OF, so "no window" wins even when a stale sample happens to be present.
  if (!usable(bodyBudget, true)) {
    return { state: "unknown", fill: null, percent: null, reason: "no_window" };
  }
  if (!usable(bodyTokens, false)) {
    return { state: "unknown", fill: null, percent: null, reason: "no_usage" };
  }
  const fill = Math.min(1, bodyTokens / bodyBudget);
  const percent = Math.round(fill * 100);
  if (justCompacted) {
    return { state: "quenched", fill, percent };
  }
  if (percent >= HEAT_HOT_PERCENT) {
    return { state: "hot", fill, percent };
  }
  if (percent >= HEAT_WARM_PERCENT) {
    return { state: "warm", fill, percent };
  }
  return { state: "cold", fill, percent };
}

/** The gauge's own visible label: the percent when there is one; otherwise ONE of two honest
 * sentences, per `reading.reason` -- the plan's own words, "no window", when `bodyBudget` itself
 * is unknown, and "no usage yet" when a real window IS configured but no token sample has
 * arrived (`HeatReading`'s own doc: two different missing facts, never conflated into the same
 * sentence). Sentence case, no punctuation, no apology: it is a reading, not an error message. */
export function heatLabel(reading: HeatReading): string {
  if (reading.percent !== null) {
    return `${reading.percent}%`;
  }
  return reading.reason === "no_window" ? "no window" : "no usage yet";
}

/** A token count in the compact form the plan's own sketch uses (`200k`): whole tokens under a
 * thousand, one decimal place above, and a trailing `.0` dropped so `1000` reads `1k` rather than
 * `1.0k`. Never rounds a non-zero count down to `0` -- a session that has spent 4 tokens says
 * `4`, not `0k`. */
export function formatTokenCount(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens < 0) {
    return "—";
  }
  if (tokens < 1_000) {
    return String(Math.round(tokens));
  }
  const [value, suffix] = tokens < 1_000_000 ? [tokens / 1_000, "k"] : [tokens / 1_000_000, "M"];
  return `${value.toFixed(1).replace(/\.0$/, "")}${suffix}`;
}

/** The mono readout beside the bar: what this session has actually spent, from `AppState.tokens`,
 * the running fold of every `MetricSample::Tokens` on the active session (`runtime/reducer.ts`'s
 * own accumulation, `app.rs:1002-1003` ported) -- deliberately the fold, not `AppState.latestTokens`
 * (which feeds the bar's own fill instead, `HeatInput.bodyTokens`'s own doc): a spend-to-date total
 * and a live body size are different numbers answering different questions.
 *
 * DELIBERATELY NOT CALLED "context": this is a session TOTAL, not the live body size, and the two
 * are different numbers (the fold counts every request's input again, cache reads included).
 * `null` before the first sample -- the reducer's own honest `null`, carried through rather than
 * rendered as a zero this client cannot vouch for. */
export function tokenReadout(tokens: { readonly input: number; readonly output: number } | null): string | null {
  if (tokens === null) {
    return null;
  }
  return `${formatTokenCount(tokens.input)} in · ${formatTokenCount(tokens.output)} out`;
}
