// @ts-check
// The dock badge and macOS notifications (mac-app-plan.md Task 7; mac-app.md §4 in full).
// Same split as `navigation.js`'s `classifyNavigation`/`wire` and `menu.js`'s
// `menuTemplate`/`fireSlash` etc: `applyBadgeState` is PURE (two snapshots in, an action
// description out, no `app.dock`/`Notification` call inside it -- unit-tested below under plain
// `node --test`) and `pollLoop` is IMPURE (a real `setInterval` against a real
// `BrowserWindow.webContents`, exercised only by Task 8's Playwright suite, never by this file's
// own test file).
//
// mac-app.md §4.2's ruling: the main process may read the renderer's own `data-*` attributes --
// the same ones `web/tests/e2e/*.spec.ts` already reads -- via a read-only
// `webContents.executeJavaScript` on a fixed interval. Constraint 17 (mac-app-plan.md's own new
// constraint) makes the boundary explicit: this is a value read OUT of the page, never a value
// (or a global, or a listener) written INTO it -- there is no `window.X = ...` anywhere in
// `POLL_SCRIPT` below, only attribute reads.
//
// ONE setInterval in the whole app (the coordinator's brief, and this file's own header note in
// `menu.js`): this module's `pollLoop` is now that one timer. `menu.js` used to be driven by a
// second, separate `setInterval` inside `main.js`'s own `installMenu` (`MENU_STATE_POLL_MS`,
// 1000ms) -- that timer is gone; `main.js` now drives `readMenuState`'s own refresh from
// `pollLoop`'s single tick instead (see `main.js`'s `startLiveWindowPolling`). `menu.js`'s
// enabled-flag freshness moves from 1000ms to `BADGE_POLL_INTERVAL_MS` below (1500ms) -- an
// acceptable trade per `menu.js`'s OWN retired comment, which named refreshing the menu "a far
// less latency-sensitive job than a dock badge."
//
// data-turn-end-reason DOES NOT EXIST as an app-root attribute today -- verified against the
// real client (`grep -rn "data-turn-end-reason" web/src`), not assumed from mac-app.md §4.2's
// own sketch (which is explicitly marked "sketch, not final code" there). The one place that
// attribute is written is `Transcript.tsx`'s per-turn-note `<div data-chat-kind="turn_note"
// data-turn-end-reason=...>`, rendered ONLY for a non-Completed end reason
// (`projection/chat.ts`: "a TurnEnded with reason Completed is silent"). `ui/App.tsx`'s
// `dataAttributesFor` -- the one function that writes attributes onto the app root, the same
// root `data-conn`/`data-turn`/`data-approval`/`data-session-status` live on -- writes no
// end-reason attribute at all. Polling `[data-turn-end-reason]` the way the sketch shows would
// (a) miss the ordinary Completed case entirely, which is most of the ordinary "turn finished
// while you were away" case this feature exists for, and (b) require adding a new `web/src/`
// attribute to fix that, which Global Constraint 1 forbids. So this file derives "a turn just
// ended" instead from `data-turn`'s own existing two-value vocabulary (`"running"` | `"idle"`,
// `DATA_ATTRIBUTES.turn`) transitioning `running -> idle` between two consecutive polls -- the
// same read-only seam mac-app.md §4.2 rules on, just reading the attribute that actually exists
// at the root. `pollLoop` hands each tick's RAW attribute values straight to `onSnapshot`
// (matching the plan's own text: "calling `executeJavaScript` each tick and handing the result
// to `onSnapshot`"); the running->idle comparison, which needs the PREVIOUS tick and so cannot
// live inside a single stateless DOM read, is the caller's job (`main.js`'s own closure state --
// see its header comment). `applyBadgeState` itself never looks at `data-turn` at all: it takes
// an already-derived `turnEndReason` field and knows nothing about how it was produced, which is
// what keeps it a pure function of two plain snapshots, testable exactly as spec'd below.
//
// Session name: mac-app-plan.md Task 7's brief says a notification carries "the session name
// from data-* if present." No `data-*` attribute carries it. `ui/StatusBar.tsx`'s `sessionName`
// prop is rendered as plain element TEXT CONTENT, not an attribute
// (`<span>{sessionName}</span>`); `Sidebar.tsx`'s `data-session-active`/`data-session-model`/
// `data-session-parent` carry other things, not the display name. Scraping `textContent` is not
// this codebase's `data-*` convention (every other read in this file and in `menu.js` is an
// attribute, never text), so this file follows the same rule the `turnEndReason` gap above
// follows: read what is actually exposed, do not invent a new `web/src/` hook to get more.
// `applyBadgeState`'s notifications therefore carry a generic body with no session name in v1 --
// a recorded gap, not an oversight.

/**
 * @typedef {{
 *   approvalOpen: "true" | null,
 *   turnEndReason: string | null,
 *   connected: boolean,
 * }} BadgeSnapshot
 */

/**
 * @typedef {{
 *   badge: string | null,
 *   notify: { title: string, body: string } | null,
 * }} BadgeAction
 */

/** PROVENANCE: NONE -- mac-app.md §4.3: no measured value exists yet. 1500ms is a placeholder
 * starting point, inside F5's "a human notices > ~1s of lag" tolerance, chosen the way every
 * other `POLL_INTERVAL_MS` in this codebase was chosen -- but unlike the 20ms process-death poll
 * in `electron/tests/e2e/harness.js` (faster is free there), `executeJavaScript` briefly blocks
 * the renderer's own event loop for the call's duration, so faster is NOT free here. This number
 * is for the implementing task to measure against, not a ruling -- recorded honestly per
 * Constraint 12 rather than dressed up with a false provenance comment. */
export const BADGE_POLL_INTERVAL_MS = 1500;

// ---------------------------------------------------------------------------------------------
// applyBadgeState -- pure
// ---------------------------------------------------------------------------------------------

/**
 * Pure. Given the previous poll's snapshot (`null` if this is the very first poll ever) and the
 * current one, decides what the dock badge should read and whether a notification should fire --
 * never calling `app.dock`/`Notification` itself, exactly like `classifyNavigation` never calls
 * `shell.openExternal`.
 *
 * Badge: `"1"` while `next.approvalOpen === "true"` (gui.md §3.6's one-turn-at-a-time v1 means a
 * bare count of 0 or 1 is the whole vocabulary today), `null` (cleared) otherwise -- a plain
 * function of `next` alone, no history needed.
 *
 * Notification: fires on the TRANSITION into a non-null `turnEndReason` (`prev` is non-null AND
 * `prev.turnEndReason !== next.turnEndReason` AND `next.turnEndReason !== null`) -- never on the
 * value's mere presence, so a `turnEndReason` that stays unchanged for many ticks (the caller
 * only clears it once per real transition -- see `main.js`) produces exactly one notification,
 * not one per tick. `prev === null` (first poll ever) suppresses notification unconditionally,
 * even if `next.turnEndReason` is already non-null: a notification means "a turn just ended
 * while you were looking away," and this app cannot know that a turn "just" ended before it
 * started watching -- it can only know a turn already-ended state existed, which is not the same
 * claim. The badge has no such ambiguity (state is state, not history), so it is still computed
 * from `next` on the very first poll.
 *
 * mac-app.md §4.2: "a badge that goes stale silently is worse than one that says nothing" --
 * disconnection on EITHER snapshot (not just `next`) suppresses both outputs. A `prev` taken
 * while disconnected is stale evidence even one tick later, and a `next` taken while
 * disconnected cannot be trusted regardless of what its other fields say.
 *
 * @param {BadgeSnapshot | null} prev
 * @param {BadgeSnapshot} next
 * @returns {BadgeAction}
 */
export function applyBadgeState(prev, next) {
  if (!next.connected || (prev !== null && !prev.connected)) {
    return { badge: null, notify: null };
  }

  const badge = next.approvalOpen === "true" ? "1" : null;

  /** @type {{ title: string, body: string } | null} */
  let notify = null;
  if (prev !== null && next.turnEndReason !== null && next.turnEndReason !== prev.turnEndReason) {
    notify =
      next.approvalOpen === "true"
        ? { title: "Approval needed", body: "hephaestus is waiting for your approval." }
        : { title: "Turn finished", body: "hephaestus finished the turn." };
  }

  return { badge, notify };
}

// ---------------------------------------------------------------------------------------------
// pollLoop -- impure, the ONE sanctioned poll timer
// ---------------------------------------------------------------------------------------------

/** Read-only (Constraint 17: no side effect on the page, nothing written into it) -- the app
 * root's own EXISTING `data-*` attributes (`web/src/constants.ts`'s `DATA_ATTRIBUTES`,
 * `ui/App.tsx`'s `dataAttributesFor`), the identical hooks `web/tests/e2e/*.spec.ts` already
 * reads (mac-app.md §4.2). `approval`/`turn`/`sessionStatus` are handed back RAW (their literal
 * attribute strings, defaulted the same honest way `menu.js`'s own `READ_MENU_STATE_SCRIPT`
 * defaults them) -- this module does no interpretation of them; that is `main.js`'s job (see its
 * header comment for why the running->idle comparison cannot live in a single stateless read
 * like this one). `sessionStatus` is included so this ONE tick's ONE round trip can also refresh
 * `menu.js`'s enabled flags -- `readMenuState`'s own separate `executeJavaScript` call is what
 * this replaces, not a second timer. */
const POLL_SCRIPT = `({
  connected: document.querySelector('[data-conn]')?.getAttribute('data-conn') === "connected",
  approval: document.querySelector('[data-approval]')?.getAttribute('data-approval') ?? "none",
  turn: document.querySelector('[data-turn]')?.getAttribute('data-turn') ?? "idle",
  sessionStatus: document.querySelector('[data-session-status]')?.getAttribute('data-session-status') ?? "none",
})`;

/**
 * @typedef {{
 *   connected: boolean,
 *   approval: string,
 *   turn: string,
 *   sessionStatus: string,
 * }} RawPollResult
 */

/**
 * The one sanctioned non-test `setInterval` in this app (Constraint 13's test-only exemption is
 * a different thing -- this is a genuine poll, named as such by mac-app-plan.md Task 7's own
 * text). Reads `POLL_SCRIPT` off `win` every `intervalMs` and hands the raw result straight to
 * `onSnapshot` -- no transformation, no history, no call to `applyBadgeState` here; this function
 * only relays what `executeJavaScript` returned, exactly once per tick. Returns a `stop`
 * function so the caller (`main.js`) can clear the interval on `window-all-closed`, before the
 * window it reads from is gone.
 *
 * A page mid-navigation (e.g. loading `failureDocument`'s inert `data:` page) can transiently
 * reject `executeJavaScript` -- mirrors `menu.js`'s own poll precedent exactly: skip this tick,
 * the next one recovers, no error surfaces.
 *
 * @param {import("electron").BrowserWindow} win
 * @param {number} intervalMs
 * @param {(raw: RawPollResult) => void} onSnapshot
 * @returns {() => void} stop function; clears the interval
 */
export function pollLoop(win, intervalMs, onSnapshot) {
  const interval = setInterval(() => {
    win.webContents
      .executeJavaScript(POLL_SCRIPT, false)
      .then((raw) => onSnapshot(/** @type {RawPollResult} */ (raw)))
      .catch(() => {
        // See doc above -- a transient rejection during navigation, not a real failure.
      });
  }, intervalMs);

  return () => clearInterval(interval);
}
