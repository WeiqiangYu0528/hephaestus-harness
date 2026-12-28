// The footer stats strip (observability-plan.md Task 4; observability.md §4.6, §4.9). Renders
// `traceStatsLine` -- or nothing, when it is `null` (Global Constraint 10's own "null is the
// honest answer, 0 is a claim", `traceFormat.ts`'s own contract).
//
// `traceStatsLine` returns ONE joined string, but §4.6/§4.9 both ask for something finer: "Every
// figure is hoverable and every hover says where the number came from" and "each figure carries
// `title` AND `aria-describedby`" -- a single blob of text cannot carry independent hover
// targets. This file does not re-implement `traceStatsLine`'s FORMATTING (every number here is
// built by `formatDuration`/`formatTokensPerSecond`/`formatCacheHitPercent`/`formatTokenCount`,
// reused as-is, Global Constraint 10) -- it re-derives which `TraceFigure`s are
// currently GATED IN, using the identical `> 0`/`cacheReported` checks `traceStatsLine` itself
// applies (`traceFormat.ts`'s own table), so each one can carry its own `title` +
// `aria-describedby` (`traceFigureProvenance`, already built for exactly this). The top-level
// "does anything render at all" question stays answered by `traceStatsLine` itself, so the two
// never disagree about whether the strip exists.
import type { ReactElement } from "react";

import type { TraceStats as TraceStatsData } from "../projection/trace";
import { formatTokenCount } from "./heat";
import { formatDuration } from "./toolStats";
import { formatCacheHitPercent, formatTokensPerSecond, traceClockSkewSentence, traceFigureProvenance, traceStatsLine } from "./traceFormat";
import type { TraceFigure, TraceTokenTotals } from "./traceFormat";

interface FigureChip {
  readonly figure: TraceFigure;
  readonly text: string;
}

/** One array per register (§4.6's own word), ` · `-joined within a register by the caller;
 * registers themselves are ` | `-joined. Mirrors `traceStatsLine`'s five groups exactly, gate for
 * gate, so this file and that one can never render a different SET of figures for the same
 * `TraceStats`. */
function buildRegisters(stats: TraceStatsData, tokens: TraceTokenTotals | null): readonly (readonly FigureChip[])[] {
  const counts: FigureChip[] = stats.steps > 0 ? [{ figure: "turns", text: `${stats.turns} turns` }, { figure: "steps", text: `${stats.steps} steps` }] : [];

  const durations: FigureChip[] = [];
  if (stats.stepMs > 0) {
    durations.push({ figure: "stepMs", text: `steps ${formatDuration(stats.stepMs)}` });
  }
  if (stats.llmMs > 0) {
    durations.push({ figure: "llmMs", text: `LLM ${formatDuration(stats.llmMs)}` });
  }
  if (stats.approvalMs > 0) {
    durations.push({ figure: "approvalMs", text: `approval ${formatDuration(stats.approvalMs)}` });
  }
  if (stats.toolUnionMs > 0) {
    durations.push({ figure: "toolUnionMs", text: `tools ${formatDuration(stats.toolUnionMs)}` });
  }

  const speed: FigureChip[] = [];
  if (stats.ttftSamples > 0) {
    speed.push({ figure: "ttft", text: `first token ${formatDuration(Math.round(stats.ttftMs / stats.ttftSamples))} avg` });
  }
  if (stats.decodeMs > 0) {
    speed.push({ figure: "tokPerSec", text: `${formatTokensPerSecond(stats.decodeTokens / (stats.decodeMs / 1000))} tok/s` });
  }

  const cache: FigureChip[] = [];
  if (stats.cacheReported) {
    const percent = formatCacheHitPercent(stats.cacheRead, stats.cacheDenominator);
    if (percent !== null) {
      cache.push({ figure: "cache", text: `cache ${percent}%` });
    }
  }

  const tokensGroup: FigureChip[] =
    tokens !== null && (tokens.input > 0 || tokens.output > 0)
      ? [{ figure: "tokens", text: `${formatTokenCount(tokens.input)} in · ${formatTokenCount(tokens.output)} out` }]
      : [];

  return [counts, durations, speed, cache, tokensGroup].filter((register) => register.length > 0);
}

export interface TraceStatsProps {
  readonly stats: TraceStatsData;
  readonly tokens: TraceTokenTotals | null;
}

/** `null` (unmounts entirely) when every group gates out AND there is no clock-skew exclusion to
 * report -- `traceStatsLine`'s own contract, widened by one OR so a session with nothing else to
 * show but a backwards clock still gets a footer (§4.8 state 5 is not one of `traceStatsLine`'s
 * five groups; see {@link traceClockSkewSentence}'s own doc for why it stays a sibling rather
 * than a sixth). */
export function TraceStats({ stats, tokens }: TraceStatsProps): ReactElement | null {
  const line = traceStatsLine(stats, tokens);
  const clockSkewSentence = traceClockSkewSentence(stats);
  if (line === null && clockSkewSentence === null) {
    return null;
  }
  const registers = buildRegisters(stats, tokens);
  return (
    // Full-bleed hairline over the same centred column the transcript and the rest of this pane
    // use, so switching views does not move the text. 11px muted, figures in tabular numerals.
    <div className="border-t border-rule">
      <div className="mx-auto flex w-full max-w-[800px] flex-wrap items-baseline gap-x-1.5 gap-y-0.5 px-[26px] py-2 text-[11px] text-muted">
        {registers.map((register, registerIndex) => (
          // Registers are a fixed, ordered five-slot list rebuilt from `stats` every render; there
          // is no stable identity to key by other than position, the same shape `ui/Composer.tsx`'s
          // own fixed-slot rows already use.
          <span key={registerIndex} className="flex items-baseline gap-1.5">
            {registerIndex > 0 ? (
              <span aria-hidden="true" className="text-faint">
                |
              </span>
            ) : null}
            {register.map((chip, chipIndex) => (
              <span key={chip.figure} className="flex items-baseline gap-1.5">
                {chipIndex > 0 ? <span aria-hidden="true">·</span> : null}
                <span data-trace-figure={chip.figure} title={traceFigureProvenance(chip.figure, stats)} aria-describedby={`trace-figure-${chip.figure}`} className="tnum">
                  {chip.text}
                </span>
                <span id={`trace-figure-${chip.figure}`} className="sr-only">
                  {traceFigureProvenance(chip.figure, stats)}
                </span>
              </span>
            ))}
          </span>
        ))}
        {/* §4.8 state 5, rendered with the same title/aria-describedby/data-trace-figure
            conventions every other figure above uses -- the sentence itself already IS its own
            honest provenance, so the hover title and the sr-only description repeat it verbatim
            rather than appending a second "measured by the harness" phrase that would say nothing
            this sentence does not already say. */}
        {clockSkewSentence !== null ? (
          <span className="flex items-baseline gap-1.5">
            {registers.length > 0 ? (
              <span aria-hidden="true" className="text-faint">
                |
              </span>
            ) : null}
            <span data-trace-figure="clockSkew" title={clockSkewSentence} aria-describedby="trace-figure-clockSkew" className="tnum">
              {clockSkewSentence}
            </span>
            <span id="trace-figure-clockSkew" className="sr-only">
              {clockSkewSentence}
            </span>
          </span>
        ) : null}
      </div>
    </div>
  );
}
