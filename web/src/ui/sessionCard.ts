// The pure half of the sidebar's session cards (docs/plans/ui-mac-native-plan.md, T4 and D9):
// everything `ui/Sidebar.tsx` decides about WHAT a card says and WHERE it sits, with no React, no
// DOM and no clock read, so `sessionCard.test.ts` can pin each decision in node (Global
// Constraint 13: vitest runs with no DOM). `ui/Sidebar.tsx` draws what this file decides and owns
// the local state (search text, show-children, the armed delete, the Settled toggle).
//
// THE CLOCK. Nothing here reads one. Every age and every "Working Nm" takes `nowMs` as an
// argument, and the one caller that has a clock is `ui/Sidebar.tsx`'s `useNowMs` -- D9's
// no-runtime-tick ruling (`runtime/steering.ts`'s own reasoning: a timer belongs to `runtime/`,
// and a live-ticking label is not worth threading one through the store). The labels therefore
// advance whenever something ELSE re-renders the tree, which during a turn is every streamed event.
//
// WHERE THE OLD ROW'S HELPERS WENT. This module also holds what used to live in `Sidebar.tsx`
// (`relativeTime`, `cwdBasename`, `seqSpanFor`, `sidebarRowFields`, `isChildSession`,
// `visibleSessions`), moved down so `groupSessions` can reuse them without an import cycle: a pure
// module may not import the component module that imports it back. They are unchanged, bar
// `sidebarRowFields` growing the facts the new card needs and `sortSessionsForDisplay` going away
// -- `groupSessions` sorts each group itself, and nothing else displayed the old open-then-closed
// order.
import type { SessionStatus } from "../runtime/store";
import { sanitize } from "../runtime/store";
import { assertNever } from "../wire/assertNever";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

/** `crates/tui/src/render.rs:1361`'s `SHORT_ID_CHARS`, ported: a session's id is never shown in
 * full, and never alongside a "model" column (`overlay.rs:179-197`'s own ruling, restated by
 * this task's packet).
 *
 * PROVENANCE: matches the TUI's own constant exactly (`crates/tui/src/render.rs:1361`) --
 * kept identical on purpose, so a session's short id reads the same in both clients. */
const SHORT_ID_CHARS = 8;

/** `overlay.rs:728-732`'s bucket boundaries, ported unchanged.
 *
 * PROVENANCE: matches `crates/tui/src/screens/overlay.rs:728-732` exactly -- plain calendar
 * arithmetic, not a measured or tunable threshold; kept identical so the humane labels
 * ("3m ago", "2h ago") read the same in both clients. */
const MINUTE_MS = 60 * 1000;
/** See {@link MINUTE_MS}. */
const HOUR_MS = 60 * MINUTE_MS;
/** See {@link MINUTE_MS}. */
const DAY_MS = 24 * HOUR_MS;
/** {@link compactAge}'s last bucket.
 *
 * PROVENANCE: NONE -- calendar arithmetic (seven days), the same kind of figure as the three
 * above. The card's age column is at most three characters wide ("13w"), so there is no month or
 * year bucket to add: a session older than a week reads in whole weeks however old it is. */
const WEEK_MS = 7 * DAY_MS;

/** The width of the clock `ui/Sidebar.tsx`'s `useNowMs` hands the render, in milliseconds.
 *
 * PROVENANCE: the 2026-10-01 review-A finding on that hook's first version. `useSyncExternalStore`
 * requires `getSnapshot` to return the SAME value when React calls it twice in a row, and
 * `() => Date.now()` does not -- React's dev build threw "Maximum update depth exceeded" on a
 * 60-row render. 15 seconds is chosen, not measured: well under the 60-second step of every label
 * the clock feeds ({@link compactAge} and {@link workingLabel} both advance by whole minutes), so
 * a label is never more than 15 seconds stale, and wide enough that the two calls inside one
 * render land in the same bucket -- except across the one boundary, where the extra re-render
 * with the next bucket is exactly the right outcome. */
export const NOW_BUCKET_MS = 15_000;

/** `now` rounded DOWN to a {@link NOW_BUCKET_MS} boundary: the one value `useNowMs`'s
 * `getSnapshot` may return, because it is the same number however many times it is asked within a
 * bucket. Pure, so the stability that `useSyncExternalStore` needs is a fact a test can pin. */
export function quantizeNowMs(nowMs: number): number {
  return Math.floor(nowMs / NOW_BUCKET_MS) * NOW_BUCKET_MS;
}

/** `overlay.rs:737-748`'s `relative_time`, ported: "just now" under a minute, then "Nm ago",
 * "Nh ago", "Nd ago". A `then` in the future (clock skew) reads "just now" via a saturating
 * subtraction rather than inventing negative time. The card's tooltip uses this form; the card's
 * own age column uses {@link compactAge}. */
export function relativeTime(nowMs: number, thenMs: number): string {
  const elapsed = Math.max(0, nowMs - thenMs);
  if (elapsed < MINUTE_MS) {
    return "just now";
  }
  if (elapsed < HOUR_MS) {
    return `${Math.floor(elapsed / MINUTE_MS)}m ago`;
  }
  if (elapsed < DAY_MS) {
    return `${Math.floor(elapsed / HOUR_MS)}h ago`;
  }
  return `${Math.floor(elapsed / DAY_MS)}d ago`;
}

/** The card's age column (D9): "now" under a minute, then "4m", "1h", "3d", "2w". The same
 * boundaries as {@link relativeTime} plus a week bucket, in the shortest spelling that still
 * reads as a duration. A `then` in the future (clock skew) reads "now", never negative time. */
export function compactAge(nowMs: number, thenMs: number): string {
  const elapsed = Math.max(0, nowMs - thenMs);
  if (elapsed < MINUTE_MS) {
    return "now";
  }
  if (elapsed < HOUR_MS) {
    return `${Math.floor(elapsed / MINUTE_MS)}m`;
  }
  if (elapsed < DAY_MS) {
    return `${Math.floor(elapsed / HOUR_MS)}h`;
  }
  if (elapsed < WEEK_MS) {
    return `${Math.floor(elapsed / DAY_MS)}d`;
  }
  return `${Math.floor(elapsed / WEEK_MS)}w`;
}

/** The status column of a working card (D9): "Working" when the turn's start is unknown or under a
 * minute old, "Working 5m" from a minute up, "Working 2h" from an hour up. `sinceMs` is
 * `AppState.turnBySession`'s `since` for that session; `null` is a real state, not a gap to paper
 * over -- the acceptance gap between `turn/submit`'s reply and `turn_started` arriving, where
 * `runtime/reducer.ts`'s `turnIsRunningFor` already reads true. The roster's `updated_at` is NOT a
 * fallback for it: at exactly that moment it is the time of the PREVIOUS turn's last event, and a
 * card reading "Working 3h" for a turn that has not started is the invented figure Global
 * Constraint 10 refuses. A `since` in the future reads bare "Working", like an unknown one. */
export function workingLabel(nowMs: number, sinceMs: number | null): string {
  if (sinceMs === null) {
    return "Working";
  }
  const elapsed = Math.max(0, nowMs - sinceMs);
  if (elapsed < MINUTE_MS) {
    return "Working";
  }
  if (elapsed < HOUR_MS) {
    return `Working ${Math.floor(elapsed / MINUTE_MS)}m`;
  }
  return `Working ${Math.floor(elapsed / HOUR_MS)}h`;
}

/** `overlay.rs:750-757`'s `cwd_basename`, ported: the humane stand-in for a full path in a
 * narrow row; a cwd of `/` (no basename) shows as itself. */
export function cwdBasename(cwd: string): string {
  const trimmed = cwd.replace(/\/+$/, "");
  const lastSlash = trimmed.lastIndexOf("/");
  const basename = lastSlash === -1 ? trimmed : trimmed.slice(lastSlash + 1);
  return basename.length > 0 ? basename : cwd;
}

/** Thousands separators for a figure a human reads as a magnitude, done with an explicit regex
 * rather than `toLocaleString()`: the latter's output depends on the browser's locale (and on
 * whether an ICU build is present at all), which would make this row's text -- and any test over
 * it -- environment-dependent for no gain. The plan's own sketch writes `seq 0-1,204`. */
function groupDigits(value: number): string {
  return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

/** The `seq a-b` span for one session, from `SessionSummary.next_seq` alone.
 *
 * `next_seq` is "the `Seq` the next append will mint" (the wire field's own doc), and a session's
 * log starts at `Seq::ZERO` (`crates/events/src/ids.rs`: "the first sequence number in a log"),
 * so the covered span is `0` through `next_seq - 1` -- arithmetic over one field, not a second
 * request and not a number this client invented.
 *
 * `null` when `next_seq` is `0`: the log is empty, and `seq 0-(-1)` would be a lie about a range
 * that does not exist (Global Constraint 10). The card's tooltip says "no events yet" instead,
 * which is the plan's own empty-state copy rule applied to a ledger line. */
export function seqSpanFor(nextSeq: number): string | null {
  if (!Number.isFinite(nextSeq) || nextSeq <= 0) {
    return null;
  }
  return `0–${groupDigits(nextSeq - 1)}`;
}

/** The provider monogram's letter (D9: "a neutral monogram from the roster's `dialect`, not a
 * brand logo"): the dialect's first character, uppercased -- "openai" is "O", "anthropic" is "A".
 * `null` for an unknown dialect (the roster has no profile for the session's model, or none was
 * given) and for an empty one, which the card renders as no monogram at all. By code point, so an
 * astral first character is never cut in half. */
export function monogram(dialect: string | null): string | null {
  if (dialect === null) {
    return null;
  }
  const first = Array.from(dialect.trim())[0];
  if (first === undefined) {
    return null;
  }
  return Array.from(first.toUpperCase())[0] ?? null;
}

/** The child count's words: "1 agent", "7 agents". A count of zero never reaches here (the card
 * renders no agents segment for it); it would read "0 agents". */
export function agentsLabel(count: number): string {
  return `${count} ${count === 1 ? "agent" : "agents"}`;
}

/** subagents.md §10.1 item 4: "the sidebar filters `summary.parent !== null` out of the default
 * list" -- exactly that predicate, over data `SessionSummary` already carries
 * (`crates/protocol/src/response.rs:337`), so no `session/list` change, and named as its own
 * function so {@link visibleSessions}'s filter and a row's `parentShortId` caption both read off
 * the SAME fact rather than two hand-written checks that could drift apart. */
export function isChildSession(summary: SessionSummary): boolean {
  return summary.parent !== null;
}

/** The sidebar's own default-list filter (subagents.md §10.1 item 4): children hidden unless
 * `showChildren`. The two REJECTED alternatives, named so a future edit does not reintroduce
 * them: no `session/list` request with a DIFFERENT FILTER (the wire already carries child rows;
 * nothing here needs a second filter), and no `HiddenFilter`/`SessionHidden` reuse (`hidden` on `SessionSummary` means
 * "the operator removed this via `session/delete`" -- a child session the operator never touched
 * would be a lie wearing that flag). A plain array filter, composed with
 * {@link groupSessions}'s own sort at the call site rather than folded into it, so either can
 * change independently. A HIDDEN row needs no rule of its own: `session/list`'s default already
 * leaves it off the wire, and under the footer's "show hidden" toggle it is present on purpose. */
export function visibleSessions(sessions: readonly SessionSummary[], showChildren: boolean): SessionSummary[] {
  return showChildren ? [...sessions] : sessions.filter((s) => !isChildSession(s));
}

/** How many rows of `sessions` are children of `id` -- the card's "N agents" (D9). Counts the WHOLE
 * roster, not the visible rows: children are filtered out of the list by default
 * ({@link visibleSessions}) and that is exactly when the count matters. `ParentLink.session` is
 * the parent's id. Closed and hidden children count too; a count of how many agents this session
 * ever spawned is the honest figure the roster can give. */
export function childCountFor(sessions: readonly SessionSummary[], id: SessionId): number {
  let count = 0;
  for (const summary of sessions) {
    if (summary.parent?.session === id) {
      count += 1;
    }
  }
  return count;
}

/** The active card's "N agents" (D9): the larger of the roster's own count and the distinct
 * `task`-card child ids in the transcript, because the roster can lag a `task` call -- a child is
 * created mid-turn and appears in no `session/list` this client has made. Neither source is
 * complete on its own (the transcript names the children its `task` cards spawned, the roster
 * names every row it holds whose `parent` is this session), so the larger of the two is the one
 * that never under-counts. It is a max, not a union -- D9's own ruling. */
export function activeChildCount(listCount: number, activeChildIds: readonly SessionId[]): number {
  return Math.max(listCount, new Set(activeChildIds).size);
}

/** The title a card shows for a session the server has not titled yet -- `SessionSummary.title`
 * is `None` until a human prompt reaches the log (`docs/design/server-crate.md` §5.5), which is
 * always true of a brand-new session.
 *
 * PROVENANCE: NONE -- display copy fixed by docs/plans/ui-mac-native-plan.md T4 ("`title ?? "New
 * session"`"), the same words `menuModel.ts`'s header title uses for the same fact. */
export const UNTITLED_SESSION_LABEL = "New session";

/** A session's title as a card may render it, or `null` when it has none. The server derives a
 * title from the first human prompt, and for a CHILD session that prompt is the one the parent
 * MODEL wrote -- so a title is model-written text and goes through the same sanitizer the
 * transcript's own model text does (`projection/sanitize.ts`; the review-A amendment). `strict`,
 * not `prose`: a card label is plain text with no `renderAnsi` pass behind it, so a control
 * character must become a visible `⟨U+001B⟩` marker rather than ride into the DOM, and a bidi
 * override or zero-width character is escaped either way. The non-ASCII flag is ignored on
 * purpose -- a title in any script is the ordinary case, and a card has no room for a warning
 * line. A title that is blank after sanitizing is no title. */
export function sanitizedTitle(title: string | null): string | null {
  if (title === null) {
    return null;
  }
  const text: string = sanitize(title, "strict").text;
  return text.trim() === "" ? null : text;
}

/** `query` as the matcher sees it: trimmed and lower-cased (`toLowerCase`, not the locale form,
 * which would make a match depend on the browser's locale). Empty means "no search". */
function needleOf(query: string): string {
  return query.trim().toLowerCase();
}

/** Whether `summary` survives the search box (D9: "filters titles and cwd on the client"):
 * case-insensitive, matching the sanitized title or the cwd's basename. An untitled session has no
 * title to match, so the placeholder "New session" never matches a search for "new". An empty or
 * all-blank query matches everything. */
export function searchMatches(summary: SessionSummary, query: string): boolean {
  const needle = needleOf(query);
  if (needle === "") {
    return true;
  }
  const title = sanitizedTitle(summary.title);
  if (title !== null && title.toLowerCase().includes(needle)) {
    return true;
  }
  return cwdBasename(summary.cwd).toLowerCase().includes(needle);
}

/** Whether a search forces the Settled group open (D9: "auto-opens while a search has settled
 * matches"): a search is running and at least one closed session matched it. Without this a match
 * in the collapsed group would be invisible, and a search that hides its own results is broken.
 * `settledCount` is the count AFTER the query was applied. */
export function searchOpensSettled(query: string, settledCount: number): boolean {
  return needleOf(query) !== "" && settledCount > 0;
}

/** The three statuses that put a session in the live group (D9: working, monitoring, approval). */
export type LiveStatus = "approval" | "working" | "monitoring";

/** Whether `status` is one of {@link LiveStatus}. `input`, `failed` and `ready` are idle: the
 * session is open and nothing is happening. */
export function isLiveStatus(status: SessionStatus | null): status is LiveStatus {
  return status === "approval" || status === "working" || status === "monitoring";
}

/** The order WITHIN the live group: a session waiting on a human first -- the one state a card
 * exists to be noticed for -- then a running turn, then one that is only watching its background
 * children. D9 says only "working ones first" and T4 says "live by status"; this is the order
 * that keeps both true and puts a blocked session ahead of a busy one.
 *
 * PROVENANCE: NONE -- a closed ordering over the three live statuses, not a tuned value. A total
 * record, so a fourth live status is a compile error here rather than an unranked card. */
const LIVE_RANK: { readonly [K in LiveStatus]: number } = {
  approval: 0,
  working: 1,
  monitoring: 2,
};

/** The sidebar's three card groups, each already in display order. */
export interface SessionGroups {
  /** Open sessions with something happening: working, monitoring or waiting on approval. */
  readonly live: readonly SessionSummary[];
  /** Open sessions with nothing happening. */
  readonly idle: readonly SessionSummary[];
  /** Closed sessions -- the collapsed "Settled · N" group. */
  readonly settled: readonly SessionSummary[];
}

/** Splits the roster into the sidebar's three groups (D9). In order:
 *
 *  1. the child rule -- children hidden unless `showChildren` ({@link visibleSessions});
 *  2. the search -- {@link searchMatches};
 *  3. closed sessions are `settled`, whatever status this client last saw for them;
 *  4. an open session is `live` when `statusFor` says working, monitoring or approval
 *     ({@link isLiveStatus}), `idle` otherwise.
 *
 * Each group is sorted: live by {@link LIVE_RANK} and then `updated_at` newest-first, idle and
 * settled by `updated_at` newest-first. The sort is stable, so same-timestamp rows keep the
 * order the roster gave them. `statusFor` is the caller's one place that knows which row is the
 * active one (it has the full status vocabulary) and which are not (they have only
 * `working | monitoring`) -- see `ui/Sidebar.tsx`. */
export function groupSessions(
  sessions: readonly SessionSummary[],
  statusFor: (id: SessionId) => SessionStatus | null,
  query: string,
  showChildren = false,
  contentMatches?: ReadonlySet<SessionId>,
): SessionGroups {
  const live: { readonly summary: SessionSummary; readonly rank: number }[] = [];
  const idle: SessionSummary[] = [];
  const settled: SessionSummary[] = [];
  for (const summary of visibleSessions(sessions, showChildren)) {
    if (!searchMatches(summary, query) && !contentMatches?.has(summary.id)) {
      continue;
    }
    if (summary.closed) {
      settled.push(summary);
      continue;
    }
    const status = statusFor(summary.id);
    if (isLiveStatus(status)) {
      live.push({ summary, rank: LIVE_RANK[status] });
    } else {
      idle.push(summary);
    }
  }
  const newestFirst = (a: SessionSummary, b: SessionSummary): number => b.updated_at - a.updated_at;
  live.sort((a, b) => a.rank - b.rank || newestFirst(a.summary, b.summary));
  idle.sort(newestFirst);
  settled.sort(newestFirst);
  return { live: live.map((entry) => entry.summary), idle, settled };
}

/** What the right-hand end of a card's first row says. `kind` picks the look (`ui/Sidebar.tsx`
 * owns the classes), `label` is the words. */
export type CardStatusKind = "working" | "approval" | "monitoring" | "age";

export interface CardStatus {
  readonly kind: CardStatusKind;
  readonly label: string;
}

/** What the `approval` status reads when what the session is waiting on is an `ask_user` QUESTION
 * rather than an approval: the card's label and the header chip's (`ui/menuModel.ts` imports it, so
 * the two say the same words). The status itself, the card's look and every `data-*` attribute stay
 * `approval` -- only the words change.
 *
 * PROVENANCE: NONE -- display copy, not a tuned value; the T2b brief's own wording ("Needs your
 * answer"), in the sentence case the other status labels use. */
export const NEEDS_ANSWER_LABEL = "Needs your answer";

/** The card's status column (D9): "Working 5m" with a spinner, "Needs approval" (or "Needs your
 * answer" when `awaitingQuestion` says the session is waiting on a question), "Monitoring", or --
 * for every other state, `input`, `failed`, `ready` and no status at all -- the compact age of the
 * session's last append. `status` is whatever the caller resolved for this row (the active row's
 * full vocabulary, another row's reduced `working | monitoring | null`); `turnSince` is when its
 * current turn started, `updatedAt` its roster `updated_at`. `awaitingQuestion` only ever matters for
 * `approval`, which only the active row can have, and it changes the label and nothing else (the
 * kind, so the look, stays `approval`). A total switch, so a seventh `SessionStatus` is a compile
 * error here rather than a card that silently shows an age. */
export function cardStatusFor(
  status: SessionStatus | null,
  nowMs: number,
  turnSince: number | null,
  updatedAt: number,
  awaitingQuestion = false,
): CardStatus {
  switch (status) {
    case "working":
      return { kind: "working", label: workingLabel(nowMs, turnSince) };
    case "approval":
      return { kind: "approval", label: awaitingQuestion ? NEEDS_ANSWER_LABEL : "Needs approval" };
    case "monitoring":
      return { kind: "monitoring", label: "Monitoring" };
    case "input":
    case "failed":
    case "ready":
    case null:
      return { kind: "age", label: compactAge(nowMs, updatedAt) };
    default:
      return assertNever(status);
  }
}

/** Every fact a card renders from the `SessionSummary` alone, and NOTHING else -- the set-equality
 * `Sidebar.test.ts` checks against: every value here traces back to a `SessionSummary` field, and
 * there is no further field a mutation could sneak in without this type itself growing to declare
 * it. `overlay.rs:762-780`'s `row_text`, ported as structured data rather than a pre-formatted
 * string, so a test can assert on each fact independently instead of parsing a rendered line back
 * apart. The card's other inputs (status, turn start, child count, dialect) are NOT here: they are
 * not summary fields, and `SidebarRowProps` carries them by name. */
export interface SidebarRowFields {
  /** `relativeTime` of `updated_at`: the tooltip's "3m ago". */
  readonly relativeTime: string;
  /** The card's age column for a session with no live status: `compactAge` of `updated_at`. */
  readonly age: string;
  readonly turns: number;
  /** The cwd's basename: the project label on the card's first row. */
  readonly cwd: string;
  /** `SessionSummary.cwd` verbatim: the tooltip's last line. */
  readonly fullCwd: string;
  readonly shortId: string;
  readonly closed: boolean;
  /** ui-product-pass.md U2 (the Layout section's own sidebar line: "name, `seq 0-1,204`, turn
   * count, model chip"): the span of `Seq` numbers this session's log actually covers, rendered
   * as `a-b`, or `null` for a session whose log is still empty. Traces to `SessionSummary`'s
   * `next_seq` alone -- see {@link seqSpanFor} for why that one field is enough and what the
   * `null` means. Lives in the tooltip since the T4 restyle; the ledger line it used to head is
   * gone. */
  readonly seqSpan: string | null;
  /** `SessionSummary.model` verbatim -- the model this session STARTED with (the wire field's own
   * words), which is also the only model it will ever run: a session's model is fixed, and
   * switching creates a new session (`ui/ModelChip.tsx`'s own confirm strip). */
  readonly model: string;
  /** subagents-plan.md Task 10 (subagents.md §10.1 item 4): the parent's own short id, for a
   * child row's "child of …" caption -- `null` for a session with no `parent` (every session
   * this client ever showed before this task). Traces to `summary.parent.session`, the same
   * `SessionSummary` field the sidebar's own default-list filter reads ({@link isChildSession}),
   * so a row's caption and whether it was filtered out by default agree by construction rather
   * than by two separately-typed lookups. */
  readonly parentShortId: string | null;
  /** `SessionSummary.title`, sanitized ({@link sanitizedTitle}): `null` when the session has none,
   * and the card then shows {@link UNTITLED_SESSION_LABEL}. */
  readonly title: string | null;
}

/** `last_turn` is the highest COMPLETED ordinal; `+1` turns it into a count -- the same
 * derivation `overlay.rs:765` cites (`cli::session::next_turn_from`). */
export function sidebarRowFields(summary: SessionSummary, nowMs: number): SidebarRowFields {
  return {
    relativeTime: relativeTime(nowMs, summary.updated_at),
    age: compactAge(nowMs, summary.updated_at),
    turns: summary.last_turn === null ? 0 : summary.last_turn + 1,
    cwd: cwdBasename(summary.cwd),
    fullCwd: summary.cwd,
    shortId: summary.id.slice(0, SHORT_ID_CHARS),
    closed: summary.closed,
    seqSpan: seqSpanFor(summary.next_seq),
    model: summary.model,
    parentShortId: summary.parent === null ? null : summary.parent.session.slice(0, SHORT_ID_CHARS),
    title: sanitizedTitle(summary.title),
  };
}

/** The card's hover tooltip (the `title` attribute of its switch button): the facts the old
 * ledger row printed, in the old row's own strings -- `seq a–b` or "no events yet", the turn
 * count, the humane age -- and then the model and the FULL cwd, which the card no longer has room
 * for. Three lines; a `title` attribute renders a newline as a line break. A fork (the T1c brief) says
 * where it came from on a fourth, `forkedFrom` being {@link forkedFromLabel}'s answer for the row: the
 * branch icon's own tooltip, said again where a screen reader finds a card's description. */
export function cardTooltip(fields: SidebarRowFields, forkedFrom: string | null = null): string {
  const ledger = [
    fields.seqSpan !== null ? `seq ${fields.seqSpan}` : "no events yet",
    `${fields.turns} ${fields.turns === 1 ? "turn" : "turns"}`,
    fields.relativeTime,
  ].join(" · ");
  const lines = [ledger, fields.model, fields.fullCwd];
  if (forkedFrom !== null) {
    lines.push(forkedFrom);
  }
  return lines.join("\n");
}

/** What a fork calls the session it was cut from: that session's title (sanitized, like every card
 * title), or its short id while the roster has no title for it -- not loaded, untitled, or not listed at
 * all (it is hidden, or the roster has not caught up). `null` for a session that is not a fork
 * (`SessionSummary.forked_from` is how the daemon says so). `roster` is the whole roster, not the
 * visible rows: a source that is closed, a child or filtered out of the sidebar still has a name. */
export function forkedFromName(summary: SessionSummary, roster: readonly SessionSummary[]): string | null {
  const link = summary.forked_from;
  if (link === null) {
    return null;
  }
  const source = roster.find((row) => row.id === link.session);
  return (source === undefined ? null : sanitizedTitle(source.title)) ?? link.session.slice(0, SHORT_ID_CHARS);
}

/** The branch icon's tooltip on a fork's card (the T1c brief): "Forked from <source title, or its short
 * id>", or `null` for a session that is not a fork. */
export function forkedFromLabel(summary: SessionSummary, roster: readonly SessionSummary[]): string | null {
  const name = forkedFromName(summary, roster);
  return name === null ? null : `Forked from ${name}`;
}
