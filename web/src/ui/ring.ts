// THE CONTEXT RING'S PURE HALF (docs/plans/ui-mac-native-plan.md, D8 and T6). The composer's
// bottom row shows how much of the model's context window the session has used as a small
// circular progress ring. Everything that DECIDES what the ring shows -- how full, what colour
// family, what its tooltip and its spoken description say -- lives here as total pure functions
// `ring.test.ts` exercises with no DOM, the same split `ui/heat.ts` (the data) and
// `ui/menuModel.ts` (the ⋯ menu) already use: `ui/Composer.tsx`'s `ContextRing` only draws what
// this file says.
//
// The ring reads the SAME data the retired bar gauge did and decides nothing about it:
// `ui/heat.ts`'s `heatReading` still turns `(bodyTokens, bodyBudget, justCompacted)` into one of
// five states plus a fill. This file only maps that reading onto a circle. `heat.ts` is unchanged,
// and so is every honesty rule it carries: a ring with no budget to read is NOT an empty ring
// (which would read as zero percent) but a dashed one, and `null` in is `unknown` out -- never a
// fabricated fraction (Global Constraint 10).
import type { HeatReading, HeatState } from "./heat";
import { heatLabel } from "./heat";

// PROVENANCE: docs/plans/ui-mac-native-plan.md T6 (the composer brief): "a 16px SVG with a 2px
// stroke". A chosen size, not a measured one -- the reference screenshot's ring is the same order
// of size, and 16px matches `ui/icons.ts`'s `ICON_SIZE` so the ring sits on the same optical
// grid as the icons beside it.
export const RING_SIZE = 16;

// PROVENANCE: the same T6 brief line as `RING_SIZE` -- the ring's stroke is 2px.
export const RING_STROKE = 2;

/** The circle's centre, in the SVG's own 16-unit coordinate space.
 *
 * PROVENANCE: NONE -- geometry, derived: half of `RING_SIZE`, so the circle is centred in its
 * viewBox. Not a measured or tunable value. */
export const RING_CENTER = RING_SIZE / 2;

/** The circle's radius: the stroke is centred on the path, so it takes half a stroke inside the
 * viewBox on each side (`(16 - 2) / 2 = 7`), which keeps the whole 2px band inside the SVG with
 * nothing clipped at its edge. Derived from the two constants above, never typed a third time.
 *
 * PROVENANCE: NONE -- geometry, derived from `RING_SIZE` and `RING_STROKE` (themselves T6's
 * brief). Not a measured or tunable value. */
export const RING_RADIUS = (RING_SIZE - RING_STROKE) / 2;

// PROVENANCE: NONE -- a drawing choice. Eight equal dashes read clearly as "an outline with
// nothing in it" at 16px, and an even count is what lets the dashes divide the circumference
// with no ragged seam at the 12 o'clock join. Not a measured value.
export const UNKNOWN_TRACK_DASHES = 8;

// PROVENANCE: NONE -- a rounding step, not a tunable. Two decimals (a hundredth of a viewBox
// unit, far below a device pixel at any zoom this UI is used at) keeps the emitted
// `stroke-dasharray` strings short and stable, so a snapshot of the markup never churns on
// floating-point noise.
const DASH_PRECISION = 100;

/** The colour family the arc is drawn in -- `ui/Composer.tsx` maps each to a semantic stroke
 * utility. `idle` is the quiet default (`--text-muted`); `warm` is `--live` ("something is
 * happening": the window is filling); `hot` is `--danger` (the preventive compaction threshold
 * is near or past); `unknown` draws no arc at all. A closed union, so a fifth tone is a compile
 * error in the one record that styles them. */
export type RingTone = "idle" | "warm" | "hot" | "unknown";

export interface RingModel {
  /** How much of the ring is filled, `0`-`1`, or `null` when there is nothing to read -- never a
   * `0` standing in for "no budget" (that would read as an empty window). */
  readonly fraction: number | null;
  readonly tone: RingTone;
}

/** Every `heat.ts` state's tone -- a TOTAL record over `HeatState`, so a sixth state is a compile
 * error here rather than a silently unstyled ring (the discipline `ui/heat.ts`'s own doc asks of
 * every `Record<HeatState, ...>`).
 *
 * `cold` and `quenched` are both `idle`: below the warm threshold the session sits at or under
 * its post-compaction resting level, and `quenched` is "a compaction just landed" -- the pass
 * relieved the window, which the old bar showed in the same quiet colour as `cold`. (The ring
 * still draws the reading's own fraction either way: the tone is a colour, never a claim about
 * the number.) */
const TONE_FOR_STATE: { readonly [K in HeatState]: RingTone } = {
  cold: "idle",
  quenched: "idle",
  warm: "warm",
  hot: "hot",
  unknown: "unknown",
};

/** Clamps a fraction into `[0, 1]`; `null` for anything that is not a finite number (`NaN`,
 * `Infinity`), because a malformed sample must read as "nothing to show", not paint an arc of
 * undefined length -- the same defensive-but-silent convention `heat.ts`'s `usable()` uses. */
function clampFraction(value: number): number | null {
  if (!Number.isFinite(value)) {
    return null;
  }
  return Math.min(1, Math.max(0, value));
}

/** The ring's whole decision, in one total function: `heat.ts`'s reading in, how full and which
 * tone out.
 *
 * Takes the whole {@link HeatReading} (state AND fill) rather than the bare state: the fraction
 * is the reading's own `fill`, which no state name carries. `unknown` -- for either of its two
 * causes (`HeatReading`'s `reason`) -- is `{ fraction: null, tone: "unknown" }`; a fillable
 * state whose fill is somehow not a finite number degrades to the same, rather than throwing. */
export function ringFor(reading: HeatReading): RingModel {
  if (reading.state === "unknown") {
    return { fraction: null, tone: "unknown" };
  }
  const fraction = clampFraction(reading.fill);
  if (fraction === null) {
    return { fraction: null, tone: "unknown" };
  }
  return { fraction, tone: TONE_FOR_STATE[reading.state] };
}

function round(value: number): number {
  return Math.round(value * DASH_PRECISION) / DASH_PRECISION;
}

export interface RingDash {
  /** The whole circle's stroke length, `2 * pi * radius`. */
  readonly circumference: number;
  /** The visible arc's length: `fraction * circumference`. */
  readonly filled: number;
  /** A `stroke-dasharray` value drawing exactly `filled` units and leaving the rest blank:
   * `"<filled> <circumference - filled>"`. Paired with `rotate(-90)` on the circle (SVG circles
   * start at 3 o'clock) it draws the arc clockwise from 12 o'clock. */
  readonly dasharray: string;
}

/** The dash arithmetic for an arc `fraction` of a circle of `radius`. `fraction` clamps into
 * `[0, 1]` (a non-finite one counts as `0`), and a non-positive or non-finite `radius` collapses
 * the whole circle to length `0` rather than yielding `NaN` -- total over every number, so the
 * markup never carries a `NaN` attribute. The blank part is never negative: at `fraction = 1` the
 * dasharray reads `"<circumference> 0"`, a closed circle. */
export function dashFor(fraction: number, radius: number): RingDash {
  const safeRadius = Number.isFinite(radius) && radius > 0 ? radius : 0;
  const safeFraction = clampFraction(fraction) ?? 0;
  const circumference = round(2 * Math.PI * safeRadius);
  const filled = round(safeFraction * circumference);
  const rest = Math.max(0, round(circumference - filled));
  return { circumference, filled, dasharray: `${filled} ${rest}` };
}

/** The `unknown` ring's track: `count` equal dashes around a circle of `radius`, as a
 * `stroke-dasharray` value (`"<dash> <gap>"`, the two equal). The honest way to draw "nothing to
 * read" -- a SOLID track would look like a reading of zero, and this ring is not reading zero, it
 * has nothing to read (`ui/heat.ts`'s own header). A `count` below 1 draws one dash. */
export function dashedTrackFor(radius: number, count: number = UNKNOWN_TRACK_DASHES): string {
  const circumference = 2 * Math.PI * (Number.isFinite(radius) && radius > 0 ? radius : 0);
  const segment = round(circumference / (2 * Math.max(1, Math.floor(count))));
  return `${segment} ${segment}`;
}

/** The ring's `title` tooltip: the percent in words when there is one ("62% of the context
 * window"), otherwise `heat.ts`'s own honest label -- "no window" when no budget is configured,
 * "no usage yet" when one is and no token sample has arrived (two different missing facts, never
 * conflated). `sessionReadout` (`heat.ts`'s `tokenReadout`, e.g. `"12k in · 3.4k out"`) rides
 * after it when the session has spent anything, labelled as the TOTAL it is: it is the running
 * sum of every request, not the live context size, and the tooltip must not let the two numbers
 * be mistaken for one another (`tokenReadout`'s own doc). */
export function ringTitle(reading: HeatReading, sessionReadout: string | null): string {
  const label = heatLabel(reading);
  const head = reading.percent !== null ? `${label} of the context window` : label;
  return sessionReadout === null ? head : `${head} · session total ${sessionReadout}`;
}

/** The ring's spoken description (`role="img"`'s `aria-label`) -- the three sentences the bar
 * gauge carried, unchanged: the arc's meaning is colour and length, so it is named in words.
 * `unknown` has TWO sentences because it has two causes (`HeatReading`'s `reason`): a screen
 * reader must never hear "no context window is configured" for a session that has a real, known
 * budget and is merely waiting on its first token sample. */
export function ringAriaLabel(reading: HeatReading): string {
  if (reading.percent !== null) {
    return `context heat: ${heatLabel(reading)} of the context window`;
  }
  return reading.reason === "no_window"
    ? "context heat: no context window is configured, so there is no budget to measure"
    : "context heat: a context window is configured, but no usage has been reported yet";
}
