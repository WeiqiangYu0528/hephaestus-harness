// Every backoff, timeout, threshold and ladder step this client defines lives HERE and nowhere
// else, so Global Constraint 8 ("constants cite provenance") is auditable by reading one file —
// mirroring `crates/core/src/config.rs` and its test `every_constant_has_a_provenance_comment`
// (`crates/core/src/config.rs:115-158`). Each constant added here must carry a `PROVENANCE:`
// comment naming the harness, incident, or measurement it came from; where none exists, the
// comment says `PROVENANCE: NONE.` and explains the bound (`config.rs:42-48`'s precedent).
//
// The reconnect ladder (R1-R8) lands in Task 9 and will be the first NUMERIC constant this file
// holds, with its own `every_constant_has_a_provenance_comment`-style test.
//
// `DATA_ATTRIBUTES` below is not a provenance-bearing threshold (Constraint 8 is about backoff
// budgets and timeouts), but it is exactly the kind of thing Constraint 8's surrounding rule --
// "one auditable module, not scattered files" -- exists for: Task 7 declares this contract
// ONCE (spec §10.3 mechanism 3), and every later task that adds a `data-turn`/`data-echo`/
// `data-approval`/`data-seq-high` value extends the same object rather than inventing a new
// attribute name somewhere else in the tree. `ui/App.tsx` writes the shell-level attributes; a
// pane that owns its own subtree writes its own, and every name still lives here (amended,
// observability.md §4.1, §12 Amendment 11, observability-plan.md Task 5 -- five of the six
// `trace*` attributes below are written by `ui/TraceTimeline.tsx`/`ui/TraceSteps.tsx`/
// `ui/TraceStats.tsx`, not by `App.tsx`; the ORIGINAL sentence, "`ui/App.tsx` is the only place
// these are written to the DOM," was a true observation about a client that had one shell
// component and was never a rule anybody stated -- the rule this comment actually gives, one
// declaration site and no attribute name invented elsewhere in the tree, is unchanged and
// honoured either way). Task 8's Playwright suite is the only reader that matters (they are also
// what accessibility needs, per this task's own text).
/** PROVENANCE: NONE -- these are attribute NAMES, not tuned values; there is nothing to
 * measure. The names themselves are dictated by the plan text (web-client-plan.md Task 7),
 * not chosen here. */
export const DATA_ATTRIBUTES = {
  /** The connection supervisor's state (`ConnectionStatus["type"]`). */
  connection: "data-conn",
  /** The reconnect attempt count -- `0` outside `reconnecting` (`attemptsOf`). */
  attempts: "data-attempts",
  /** The running turn's status. Static `"idle"` until session/turn state exists (Task 10+). */
  turn: "data-turn",
  /** The local echo of the most recently sent message. Static `"none"` until turn submission
   * exists (Task 10+). */
  echo: "data-echo",
  /** The pending approval prompt, if any. Static `"none"` until approvals exist (a later
   * task). */
  approval: "data-approval",
  /** The highest `Seq` this client has applied. Static `"0"` until a chat log/projection
   * exists (a later task). */
  seqHigh: "data-seq-high",
  /** Task 15's own six-state session status (`sessionStatus`, widened by concurrent-turns-
   * plan.md Task 10) for the ACTIVE session -- `"none"` before any session is active, matching
   * every other honest-empty default above. `ui/Sidebar.tsx` writes the SAME attribute NAME on
   * every roster row (Task 11) -- the active row carries this full value, every other row
   * carries the reduced `"working" | "monitoring"` form `sessionStatusFor` can honestly derive
   * for a session that is not the one on screen (that file's own header doc has the full
   * ruling), or is simply absent when neither holds. */
  sessionStatus: "data-session-status",
  /** observability.md §4.1: the shell's own middle-column view, `"transcript" | "trace"` --
   * written on the shell root by `ui/App.tsx` (the one attribute of this batch's six that stays
   * a SHELL-level attribute, since the view selection is `App.tsx`'s own state). */
  view: "data-view",
  /** observability.md §4.1: the trace pane's own root, written by `ui/TracePane.tsx`. */
  tracePane: "data-trace-pane",
  /** observability.md §4.3: one per timeline lane (Input/Model/Tools), written by
   * `ui/TraceTimeline.tsx`. */
  traceLane: "data-trace-lane",
  /** observability.md §4.3: one per timeline span, written by `ui/TraceTimeline.tsx`. */
  traceSpan: "data-trace-span",
  /** observability.md §4.4: one per step-list row, written by `ui/TraceSteps.tsx`. */
  traceRow: "data-trace-row",
  /** observability.md §4.6: one per footer stats figure, written by `ui/TraceStats.tsx`. */
  traceFigure: "data-trace-figure",
} as const;

// ---------------------------------------------------------------------------------------
// observability.md §4.7, observability-plan.md Task 5: the `Session log ⤓` export loop's own
// page size.
// ---------------------------------------------------------------------------------------

/** PROVENANCE: 500, from the TUI's own export loop -- a local `let page_limit: u32 = 500` in
 * `App::issue_export` (`crates/tui/src/app.rs:918`), whose own comment cites
 * gateway-crate.md §12(e)'s worked example as *its* source. Same artifact (`log/events`, paged
 * from `Seq(0)`), same mechanism (page-until-short), same page size -- the provenance chain is
 * written out here rather than re-derived. */
export const LOG_EXPORT_PAGE_SIZE = 500;

// ---------------------------------------------------------------------------------------
// Task 9: the reconnect supervisor's ladder, jitter, and timeouts (spec §4.4 R1-R8).
// `runtime/supervisor.ts` is the one place these are read.
// ---------------------------------------------------------------------------------------

/** PROVENANCE: t3code's reconnect ladder (`../t3code/.../supervisor.ts:32`, clamped at
 * `:104-106`): 3s, 4s, 8s, then a 16s cap held forever (R2). This client keeps t3code's
 * numbers unchanged; what it does NOT keep is t3code's determinism -- `runtime/supervisor.ts`
 * multiplies each step by a full-jitter factor (`random() * delay`) before scheduling it,
 * because t3code assumes one client per environment and a browser tab does not: N tabs woken
 * by the same `online` event must not all retry in lockstep against the same daemon. Index
 * `i` (0-based attempt-1) beyond this array's length clamps to the last element (R2's "then
 * 16s forever") -- `runtime/supervisor.ts`'s `ladderDelayMs` implements the clamp, not this
 * array itself, so the array stays exactly four elements long, matching the ladder as stated. */
export const RECONNECT_LADDER_MS: readonly number[] = [3000, 4000, 8000, 16000];

/** PROVENANCE: spec §4.4 R3, porting t3code's own 30s live-reset window
 * (`../t3code/.../supervisor.ts:36`) unchanged: a connection that stays live for at least this
 * long has its ladder reset to the first step on its next failure. Without this a link that
 * flaps slower than this window still degrades to the 16s cap permanently (R3's own stated
 * rationale) -- this is the threshold that keeps a merely-flaky link from being treated as
 * catastrophically broken. */
export const LIVE_RESET_MS = 30_000;

/** PROVENANCE: NONE -- no incident or peer-harness default measures this one; the bound is
 * chosen, not measured (`MAX_STEPS_PER_TURN`'s precedent, `crates/core/src/config.rs:42-48`).
 * Reasoning: it matches `LIVE_RESET_MS`'s own window rather than inventing a second unrelated
 * number, it is comfortably longer than any ordinary request this protocol defines should ever
 * take under normal load, and it is short enough that a genuinely wedged request surfaces as a
 * notice within one reconnect-ladder cycle instead of hanging silently forever. Applies to
 * every ordinary request EXCEPT the methods named in `REQUEST_DEADLINE_EXEMPT_METHODS` below --
 * a turn is unbounded by design (spec §4.4's "Deliberately not built" section), so `turn/submit`
 * must never be cancelled merely because it ran long. Expiry is a notice only (R7): it never
 * tears down the socket, which stays reported `live`. */
export const REQUEST_DEADLINE_MS = 30_000;

/** PROVENANCE: NONE -- not a measured value, a closed list. The one wire method whose own
 * contract is "unbounded" (a turn may run arbitrarily long): `REQUEST_DEADLINE_MS` must never
 * apply to it. A plain array, not a `Set` (Global Constraint 9): this is checked with
 * `.includes`, never iterated to produce an order, so a `Set`'s own determinism question never
 * arises here -- the array form is simpler and equally correct. */
export const REQUEST_DEADLINE_EXEMPT_METHODS: readonly string[] = ["turn/submit", "team/submit", "goal/submit"];

// ---------------------------------------------------------------------------------------
// Task 13: the approval takeover's own numeric/threshold and structural constants (F8 fix,
// adversarial review 2026-08-29, batch W6). Both lived in `runtime/approvals.ts` and
// `ui/ApprovalTakeover.tsx` respectively -- outside this file, unreached by the provenance
// census below until that census was widened to scan every `export const` under `web/src`
// (this file's own test, `constants.test.ts`) rather than only this module.
// ---------------------------------------------------------------------------------------

/** Spec §7.2's CSS ruling, as data: the exact style object `ui/ApprovalTakeover.tsx`'s
 * arguments block applies, exported so `runtime/approvals.test.ts` can assert the ruling
 * directly against the OBJECT -- no DOM, no computed style, per Global Constraint 13. Read
 * literally: "no max-height WITHOUT a visible scrollbar" forbids the COMBINATION, not
 * `maxHeight` alone -- `maxHeight` paired with `overflowY: "auto"` (a real scrollbar the
 * instant content overflows) is exactly the "scrolling container" the ruling asks for, and is
 * what makes "the last character is reachable BY SCROLLING" (Task 13's own Done criterion) a
 * real interaction a Playwright test can drive, rather than an unbounded box nobody ever needs
 * to scroll. `text-overflow: ellipsis` and `-webkit-line-clamp` stay absent unconditionally --
 * there is no safe pairing for either; both exist ONLY to hide text.
 *
 * PROVENANCE: NONE for `"16em"` specifically -- not a measured value; a fixed, generous height
 * (roughly 16 lines of body text) chosen so an ordinary command fits with no scrolling at all
 * and only a genuinely long one needs it, the same "chosen, not measured" bound
 * `MAX_STEPS_PER_TURN` documents (`crates/core/src/config.rs:42-48`). */
export const ARGUMENT_BLOCK_STYLE = {
  whiteSpace: "pre-wrap",
  overflowWrap: "anywhere",
  overflowY: "auto",
  maxHeight: "16em",
} as const;

// ---------------------------------------------------------------------------------------
// `ui/Transcript.tsx`'s follow-live auto-scroll (defect fix, coordinator's in-product review:
// "a session opened with history starts at the top, and new turns append below the fold" -- the
// transcript had no scroll handling at all). `ui/scrollFollow.ts` is the pure decision module;
// this constant is the one number it needs.
// ---------------------------------------------------------------------------------------

/** PROVENANCE: NONE -- not a measured value, a chosen bound (`MAX_STEPS_PER_TURN`'s precedent,
 * `crates/core/src/config.rs:42-48`). How close to the scroll container's bottom edge still
 * counts as "at the bottom" for follow purposes -- generous enough that ordinary sub-pixel
 * rounding and a scrollbar's own hit-testing slop never falsely read as "the reader scrolled
 * away," small enough that it never reads as "at the bottom" while a whole extra line of text is
 * still hidden below the fold. Named directly in the plan's own text ("within ~48px"). */
export const AUTO_SCROLL_NEAR_BOTTOM_PX = 48;

/** The takeover's document-level keydown listener options (`ui/ApprovalTakeover.tsx`'s own
 * ruling, Task 13: "a DOCUMENT-level listener in the CAPTURE phase, so it is checked before any
 * other handler in the tree could see the key"). Pulled out as a named, exported constant (F7
 * fix, adversarial review 2026-08-29) specifically so `capture: true` surviving here is a fact
 * a layer-1 test can assert with no DOM at all -- an inline object literal at the
 * `addEventListener`/`removeEventListener` call sites is exactly the shape a
 * `capture: true` -> `capture: false` mutation can flip with nothing noticing, since nothing
 * previously read this options object as data (M18, the review's own mutation).
 *
 * PROVENANCE: NONE -- `capture` is a correctness requirement (the keyboard-ownership ordering
 * ruling above), not a tuned value; there is nothing to measure. */
export const TAKEOVER_KEYDOWN_LISTENER_OPTIONS = { capture: true } as const;

/** How long the keyboard must have been SILENT before the approval takeover's single-key
 * shortcuts (a / Shift+A / d / Esc) may answer: counted from the card appearing AND from the last
 * keydown of any kind (`ui/ApprovalTakeover.tsx`'s `makeTakeoverKeyHandler`). It gates keys only --
 * the three buttons, and Electron's Approve menu, which clicks them, answer at once, always. It
 * lived in `ui/ApprovalTakeover.tsx` until the 2026-10-01 closure moved it here, the F8 precedent
 * above: a threshold sits in the one auditable module, under the census in `constants.test.ts`.
 *
 * PROVENANCE: Firefox's `security.dialog_enable_delay` preference, default 1000 ms -- the delay
 * before a security-sensitive dialog's buttons take input, which exists for exactly this
 * keystroke-jacking case: a prompt that appears under someone who is already typing must not take
 * their next keystroke as its answer. Same value, same reason; nothing here is tuned. */
export const KEY_ARM_DELAY_MS = 1000;
