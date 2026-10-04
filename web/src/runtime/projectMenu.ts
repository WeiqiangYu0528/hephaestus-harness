// The page's one request to the Mac app: "show your native project menu here" (electron-shell.md
// §5.2, amended 2026-10-04; web-client.md §6.2).
//
// It is a `window.open` of a `hephaestus-app:` URL that carries two integers, the project
// button's bottom-left corner in CSS pixels from the viewport's top-left. The app catches the
// call, pops its own menu at that point and denies the window. The page gets nothing back, and
// nothing else ever crosses: no path goes out and none comes in. A plain browser never calls this
// -- the sidebar only asks when the launch fragment carried `&project-menu=1` (`secret.ts`).

/** A point in CSS pixels, relative to the viewport -- what `getBoundingClientRect()` reports. */
export interface MenuPoint {
  readonly x: number;
  readonly y: number;
}

/** The largest coordinate written. A real viewport is thousands of pixels, so this only matters
 * for the one case it exists for: `String(1e21)` is `"1e+21"`, which is not the plain integer the
 * request promises, and `String(Number.MAX_SAFE_INTEGER)` still is. */
const MAX_COORDINATE = Number.MAX_SAFE_INTEGER;

/** One coordinate as the request carries it: a whole number, never negative. A non-finite value
 * (`NaN`, `Infinity`) is 0 -- there is no honest position in it -- and so is a negative one, which
 * is off the top or left edge of the viewport. */
function coordinate(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }
  return Math.min(MAX_COORDINATE, Math.max(0, Math.round(value)));
}

/** `hephaestus-app:project-menu?x=<X>&y=<Y>`, X and Y whole numbers from 0 up. Pure, so the whole
 * request is pinned with no `window`. */
export function projectMenuRequestUrl(point: MenuPoint): string {
  return `hephaestus-app:project-menu?x=${coordinate(point.x)}&y=${coordinate(point.y)}`;
}

/** Asks the Mac app for its native project menu at `point`. Fire and forget: the app answers
 * with its own menu and the page hears nothing back. */
export function requestProjectMenu(point: MenuPoint): void {
  window.open(projectMenuRequestUrl(point), "_blank");
}
