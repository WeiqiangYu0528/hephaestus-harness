// Tool-card duration formatting. A pure function of the projection's own `ToolCard.durationMs`
// (`web/src/projection/chat.ts`) -- no React, no wire types, no IO. Lives in `ui/`, not
// `projection/`: `projection/chat.ts`'s own header states its purpose is presentation STATE, not
// display strings, and `ui/Transcript.tsx`'s header names `ui/` as "the one place a `ChatItem[]`
// becomes JSX" -- turning a millisecond count into `"2m21s"` is exactly that kind of display
// concern, not a fact about the log.
//
// `ui/ToolCard.tsx` and the trace view's `ui/traceFormat.ts` both import `formatDuration`.

/** `123ms`, `45s`, `2m21s`, `1h01m` -- a compact duration figure, tabular-figure friendly
 * (every segment is a fixed-width zero-padded run past the leading one). Boundaries, all pinned
 * by `toolStats.test.ts`:
 *   - under 1000ms: plain milliseconds (`999` -> `"999ms"`)
 *   - under 60s: plain seconds, floor of the whole-second count (`1000` -> `"1s"`, `59000` ->
 *     `"59s"`)
 *   - under 1h: `XmYYs`, minutes unpadded, seconds always two digits (`60000` -> `"1m00s"`,
 *     `141000` -> `"2m21s"`)
 *   - 1h and over: `XhYYm`, hours unpadded, minutes always two digits (`3_660_000` (61 minutes)
 *     -> `"1h01m"`)
 * Takes a plain `number`, not a branded `Timestamp` -- callers pass an already-subtracted
 * difference (`ToolCard.durationMs`), never a point in time. Negative input is not special-cased:
 * a subtraction the log's own two timestamps produced is not this function's fact to second-guess
 * (rounds toward "ms" the same as any other sub-second magnitude, sign and all) -- if that is ever
 * observed, the honest bug is upstream in the timestamps, not in how this formats their
 * difference. */
export function formatDuration(ms: number): string {
  const magnitude = Math.abs(ms);
  const sign = ms < 0 ? "-" : "";
  if (magnitude < 1000) {
    return `${sign}${magnitude}ms`;
  }
  const totalSeconds = Math.floor(magnitude / 1000);
  if (totalSeconds < 60) {
    return `${sign}${totalSeconds}s`;
  }
  const totalMinutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  if (totalMinutes < 60) {
    return `${sign}${totalMinutes}m${String(seconds).padStart(2, "0")}s`;
  }
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  return `${sign}${hours}h${String(minutes).padStart(2, "0")}m`;
}
