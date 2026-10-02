// The bench's own pure selectors (docs/plans/ui-product-pass.md U4): every figure the five
// stacked sections read -- Plan, Changes, Skills, MCP, Children -- derived from state
// the client ALREADY holds. No fetch, no request, no polling: the bench is a second reading of
// the same event log the transcript renders, exactly as `ui/TodoPanel.tsx` is a second reading
// of `AppState.todos` (todo.md §6.2's own "no method to call" ruling). If a fact is not already
// in `AppState`, this file does not invent it -- it returns `null`/an empty list and the panel
// says what would fill it (Global Constraint 10: no fabricated number, no guessed status).
//
// Pure functions over plain arrays, split out of `ui/BenchPanel.tsx` for the reason every other
// `ui/` component's logic is split out here: layer 1 has no DOM (`vitest.config.ts`'s
// `environment: "node"` ruling), so the only way to actually TEST "which server row wins when
// the same server is observed twice" or "what the frozen catalog says when `skill/list` has
// never run" is to assert it against a function, not against markup. `bench/selectors.test.ts`
// is that assertion.
//
// Constraint 14: `ui/` may import `runtime/store` (the read+dispatch API) and `wire/generated/*`
// for TYPES only -- both hold here, and nothing in this file renders.
import type { AppState, ChatItem, ChildStatus, SkillsCatalog } from "../../runtime/store";
import type { McpStatus } from "../../wire/generated/McpStatus";
import type { SessionId } from "../../wire/generated/SessionId";
import type { SkillSkippedView } from "../../wire/generated/SkillSkippedView";
import type { SkillView } from "../../wire/generated/SkillView";
import type { TodoItem } from "../../wire/generated/TodoItem";

// ---------------------------------------------------------------------------------------
// CHANGES -- the newest `workspace_snapshotted` item (diffs.md §6.1, projected with no request).
//
// WHAT `item.files`/`item.added`/`item.removed` ACTUALLY ARE (coordinator's in-product review,
// "Recorded, not fixed": investigated here rather than assumed, per the fix's own instruction to
// read the wire before choosing the words). `projection/chat.ts`'s `workspace_snapshotted` case
// carries `crates/events`' `WorkspaceSnapshotted` verbatim, and `crates/server/src/dispatch.rs`'s
// `dispatch_submit_turn` is its one producer: the BASELINE capture runs immediately before
// `Agent::new` (nothing touches the workspace between the two) and the HEAD capture runs
// immediately after the turn ends, with an explicit ruling against reuse -- "this turn's OWN base
// is captured fresh here, never reused from a previous turn's head... a user's own edits between
// turns must never be attributed to the turn that follows them" (`dispatch.rs`'s own comment).
// So this manifest genuinely IS scoped to the one turn that produced it, not to "the working
// tree" in the sense of everything currently different from the last commit -- the "working
// tree" mislabel this fix was asked to consider does not apply, and adding it would itself be
// dishonest. What DOES explain a plain-text turn (no tool call) still showing files changed:
// `hephaestus_vcs::capture` stages the WHOLE worktree (`git add -A`) on both sides, and the
// daemon's own SQLite session file (plus its `-wal`/`-shm` sidecars under WAL mode) used to live
// inside that same worktree by default (`./hephaestus.db`), and every turn writes to it -- so
// an untracked database file the agent never touched could legitimately differ between the
// turn's baseline and head captures. That was a real scoping gap (the daemon's own state should
// not be inside the snapshot it takes of the user's repository), and state-dir.md closes it for
// the DEFAULT database: it now lives under `$HEPH_STATE_DIR/projects/<key>/`, outside every
// project worktree. Measured hands-on 2026-10-02: both real turns in a scratch project reported
// "no file changes this turn" while three untracked planted database files (`hephaestus.db`
// and its `-wal`/`-shm`) sat in the worktree. An explicit `--db` that points INSIDE the worktree
// still reproduces the gap, and closing that one remains a Rust-side `crates/vcs`/`crates/server`
// fix, out of this web-only file's reach.
// ---------------------------------------------------------------------------------------

/** The one `ChatItem` variant the Changes panel reads. Named here (rather than importing
 * `ui/DiffPanel.tsx`'s identical `WorkspaceSnapshottedItem`) so this module stays render-free
 * and importable by a test that never touches a component. */
export type BenchChanges = Extract<ChatItem, { kind: "workspace_snapshotted" }>;

/** The NEWEST turn snapshot in the log, or `null` when no turn has reported one yet. Newest,
 * not first: the bench reads the current state of the workspace, while the
 * transcript is the history -- a reverse scan is also how `projection/chat.ts` itself finds the
 * item it means whenever "the latest one" is the question. */
export function latestChanges(items: readonly ChatItem[]): BenchChanges | null {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const item = items[i];
    if (item !== undefined && item.kind === "workspace_snapshotted") {
      return item;
    }
  }
  return null;
}

/** The Changes section's figure -- `+A -B`, the aggregate `projection/chat.ts` already computed
 * (`aggregateOf`). `null` for every non-`Captured` status (there is no count to state, and the
 * panel prints that status's own honest sentence instead). Also `null` for a ZERO delta -- both
 * counts `0`, an empty captured manifest (the same carve-out `aggregateOf` itself makes: there a
 * zero is the truth rather than a lie) or one that only renamed files: the panel's own line below,
 * "no file changes this turn", already says it, and a `+0 -0` beside it only repeats it
 * (2026-10-01 polish pass). A one-sided zero (`+4 -0`) is a real figure and is printed. ASCII `-`,
 * not U+2212, for consistency: this figure is pinned as
 * `+A -B` here and in `ui/DiffPanel.tsx`'s own `diffCollapsedLine` (and in both tests), and it
 * is what a copied figure pastes as. It used to be for a glyph reason -- the self-hosted web
 * font this client then shipped fetched its non-ASCII glyphs from a separate lazy subset chunk,
 * which failed a real offline window in `tests/e2e/reconnect.spec.ts` -- but that reason is
 * gone: the client ships no web fonts any more (docs/plans/ui-mac-native-plan.md D3, system
 * fonts), so the minus is ASCII by convention, not because a glyph might not arrive.
 * `ui/DiffPanel.tsx`'s per-file rows, which are not pinned, do print the typographic minus
 * (`deltaFigureOf`).
 *
 * DEFECT FIX (coordinator's in-product review, "Recorded, not fixed"): this used to print `+?`/
 * `-?` for a known-unknown count -- a bare `?` reads as an error rendered wrong, not as a
 * deliberate word, and worse, the Changes figure and `ui/DiffPanel.tsx`'s own collapsed line
 * (rendered directly beneath it inside the same panel, `ui/BenchPanel.tsx`'s "changes" section)
 * printed their two independent placeholders side by side as the illegible "+? −? · N files
 * changed, ? ?". `aggregateOf`'s own doc is exact about when this happens: `added`/`removed`
 * are `null` TOGETHER, and only when EVERY file in a non-empty manifest is binary (a numstat `-`
 * column, "reporting `0` would be a lie" -- `FileChange`'s own doc) -- so "binary" is the one
 * honest word for that state, the same word `ui/DiffPanel.tsx`'s own per-file `deltaFigureOf`
 * already uses for the identical null/null shape one level down. */
export function changesFigure(item: BenchChanges | null): string | null {
  if (item === null || item.status.status !== "captured") {
    return null;
  }
  if (item.added === null || item.removed === null) {
    return "binary";
  }
  if (item.added === 0 && item.removed === 0) {
    return null;
  }
  return `+${item.added} -${item.removed}`;
}

// ---------------------------------------------------------------------------------------
// SKILLS -- the live `skill/list` catalog, or the frozen one already in the prompt.
// ---------------------------------------------------------------------------------------

/** What the Skills panel can honestly say, in descending order of knowledge:
 *  - `catalog`: `skill/list` has answered for this session (`AppState.skills`) -- names,
 *    descriptions, and skipped candidates with their reasons (skills.md §7.2, §10.2).
 *  - `frozen`: it has NOT, but the session's own `<available_skills>` message is in the
 *    transcript (skills.md §4.3), so the COUNT it froze into the prompt is knowable -- a
 *    weaker fact, stated as the weaker fact it is, never dressed up as the catalog.
 *  - `none`: neither -- the panel says how to fetch one rather than claiming there are none. */
export type BenchSkills =
  | { readonly kind: "catalog"; readonly listed: readonly SkillView[]; readonly skipped: readonly SkillSkippedView[] }
  | { readonly kind: "frozen"; readonly listed: number; readonly omitted: number }
  | { readonly kind: "none" };

/** `crates/core/src/skills/catalog.rs::render_catalog`'s own footer line, read back:
 * `- (N more skills omitted: the catalog budget is <bytes> bytes)`. Matched BEFORE the ordinary
 * `- name: description` entry test below, since it also starts with `"- "` -- counting it as a
 * skill would overstate the catalog by one and understate it by N. */
const OMISSION_FOOTER = /^- \((\d+) more skills omitted:/;

/** How many skills the session's frozen `<available_skills>` block names, or `null` when `text`
 * is not that block at all. Counts the rendered entry lines (`- name: description`,
 * `render_catalog`'s own format) and, separately, the omission footer's own figure -- so a
 * catalog trimmed to the byte budget reports "12 named, 3 omitted" instead of silently losing
 * the three. This is a READ of a message the model was already given; it never re-derives what
 * the skills are, only how many the prompt said there were. */
export function frozenCatalogCounts(text: string): { readonly listed: number; readonly omitted: number } | null {
  if (!text.startsWith("<available_skills>")) {
    return null;
  }
  let listed = 0;
  let omitted = 0;
  for (const line of text.split("\n")) {
    const footer = OMISSION_FOOTER.exec(line);
    if (footer !== null) {
      omitted += Number(footer[1] ?? 0);
      continue;
    }
    if (line.startsWith("- ")) {
      listed += 1;
    }
  }
  return { listed, omitted };
}

/** The newest skill-origin note in the log that IS an `<available_skills>` block (skills.md
 * §4.3's one wrapper-less skill message -- `ui/Transcript.tsx`'s `skillNoteLabel` makes the same
 * distinction from the other direction, labelling it "skill catalog"), read for its counts.
 * `null` when the session has none. */
export function frozenCatalogInChat(items: readonly ChatItem[]): { readonly listed: number; readonly omitted: number } | null {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const item = items[i];
    if (item !== undefined && item.kind === "origin_note" && item.origin === "skill") {
      const counts = frozenCatalogCounts(item.text);
      if (counts !== null) {
        return counts;
      }
    }
  }
  return null;
}

/** The Skills panel's whole input, resolved once: the live catalog if `skill/list` has answered,
 * else the frozen block's counts if the transcript carries one, else nothing. */
export function benchSkills(skills: SkillsCatalog | null, items: readonly ChatItem[]): BenchSkills {
  if (skills !== null) {
    return { kind: "catalog", listed: skills.listed, skipped: skills.skipped };
  }
  const frozen = frozenCatalogInChat(items);
  return frozen !== null ? { kind: "frozen", listed: frozen.listed, omitted: frozen.omitted } : { kind: "none" };
}

/** The Skills section's figure. `null` for `none` -- a section title with no figure beside it is
 * the honest rendering of "this section has no reading yet," never a `0` that would claim the
 * project has no skills when nothing has looked. */
export function benchSkillsFigure(skills: BenchSkills): string | null {
  switch (skills.kind) {
    case "catalog":
      return skills.skipped.length > 0
        ? `${skills.listed.length} listed · ${skills.skipped.length} skipped`
        : `${skills.listed.length} listed`;
    case "frozen":
      return skills.omitted > 0 ? `${skills.listed} named · ${skills.omitted} omitted` : `${skills.listed} named`;
    case "none":
      return null;
  }
}

// ---------------------------------------------------------------------------------------
// MCP -- one row per configured server, from the `mcp_server_observed` items already in the log.
// ---------------------------------------------------------------------------------------

export interface BenchMcpRow {
  readonly server: string;
  readonly status: McpStatus;
  /** mcp.md §2.7's re-ask evidence, computed at projection time -- carried through so the row
   * can flag it the same way the transcript's own row does. */
  readonly definitionChanged: boolean;
}

/** One row per server, NEWEST observation winning, in the order each server was first seen
 * (mcp.md §5.3: "every configured server appears in every footer, matched or not, healthy or
 * not" -- the bench keeps that promise by showing every server the log has ever named, not just
 * the ones the last call happened to touch). Stable order matters here in a way it does not in
 * the transcript: this is a panel a person's eye returns to, and rows that reshuffle on every
 * observation would be unreadable. */
export function benchMcpRows(items: readonly ChatItem[]): readonly BenchMcpRow[] {
  const order: string[] = [];
  const rows = new Map<string, BenchMcpRow>();
  for (const item of items) {
    if (item.kind !== "mcp_server_observed") {
      continue;
    }
    if (!rows.has(item.server)) {
      order.push(item.server);
    }
    rows.set(item.server, { server: item.server, status: item.status, definitionChanged: item.definitionChanged });
  }
  return order.flatMap((server) => {
    const row = rows.get(server);
    return row === undefined ? [] : [row];
  });
}

/** The three things a server row can be, for colour only: `ready` is `--good`, `down` is
 * `--danger`, and `idle` -- configured-but-off, unapproved, or nothing configured at all -- is
 * neither a success nor a failure and gets the neutral muted ink, the same middle ground
 * `aborted` already occupies on a child row (`ui/ToolCard.tsx`'s `CHILD_DOT`). A `Record`, not a
 * `switch`: a new `McpStatus` variant becomes a compile error here, which is mcp-plan.md Global
 * Constraint 17's whole point, and `ui/` may not import `wire/assertNever` (Constraint 14's `ui/`
 * row). No `--live` anywhere in this table -- an MCP server's health is where/what, not
 * something happening (the colour roles, docs/plans/ui-mac-native-plan.md). */
export type McpHealth = "ready" | "idle" | "down";

const MCP_HEALTH: Record<McpStatus["status"], McpHealth> = {
  ready: "ready",
  not_configured: "idle",
  disabled: "idle",
  not_approved: "idle",
  unreachable: "down",
  handshake_failed: "down",
  unsupported_transport: "down",
  protocol_error: "down",
  timeout: "down",
};

export function mcpHealth(status: McpStatus): McpHealth {
  return MCP_HEALTH[status.status];
}

/** The MCP section's figure: how many of the observed servers are ready. `null` when none has
 * been observed -- see {@link benchSkillsFigure} for why an absent figure, not a zero. */
export function benchMcpFigure(rows: readonly BenchMcpRow[]): string | null {
  if (rows.length === 0) {
    return null;
  }
  const ready = rows.filter((row) => mcpHealth(row.status) === "ready").length;
  return `${ready}/${rows.length} ready`;
}

// ---------------------------------------------------------------------------------------
// CHILDREN -- every child session the log has seen spawned, with its live/settled state.
// ---------------------------------------------------------------------------------------

export interface BenchChildRow {
  readonly session: SessionId;
  readonly description: string;
  readonly status: ChildStatus;
}

/** Every child session this log has seen, newest state winning, in spawn order (subagents.md
 * §10.1). Read off the `task` cards' own `ChildInfo` -- the SAME field `ui/ToolCard.tsx`'s child
 * row renders -- rather than off `AppState.sessions`: a `session/list` row carries `parent` and
 * `closed`, but not whether the child is still RUNNING, and "live or settled" is the one fact
 * this panel exists to state. Deduped by session id (a resumed session can replay the same
 * spawn), so a child is one row however many times the log names it. */
export function benchChildren(items: readonly ChatItem[]): readonly BenchChildRow[] {
  const order: SessionId[] = [];
  const rows = new Map<SessionId, BenchChildRow>();
  for (const item of items) {
    if (item.kind !== "tool" || item.card.child === null) {
      continue;
    }
    const child = item.card.child;
    if (!rows.has(child.session)) {
      order.push(child.session);
    }
    rows.set(child.session, { session: child.session, description: child.description, status: child.status });
  }
  return order.flatMap((session) => {
    const row = rows.get(session);
    return row === undefined ? [] : [row];
  });
}

/** The Children section's figure: how many are still running, when any is -- the one place on
 * the bench something is HAPPENING, and therefore the one place `ui/BenchPanel.tsx` colours a
 * row with `--live` (a running child's dot; the colour roles). `null` for no children at all. */
export function benchChildrenFigure(rows: readonly BenchChildRow[]): string | null {
  if (rows.length === 0) {
    return null;
  }
  const running = rows.filter((row) => row.status === "running").length;
  return running > 0 ? `${rows.length} · ${running} running` : `${rows.length} settled`;
}

// ---------------------------------------------------------------------------------------
// The whole bench, in one read of `AppState`.
// ---------------------------------------------------------------------------------------

/** Everything `ui/BenchPanel.tsx` renders, as DATA -- no callbacks, no store, no session id.
 * The component takes this plus the two handlers `ui/App.tsx` already owns (`onViewDiff`,
 * `onWatchChild`), the same precomputed-prop shape `ImageRenderContext`/`DiffRenderContext`
 * established for `ui/Transcript.tsx`. */
export interface BenchData {
  readonly todos: readonly TodoItem[] | null;
  readonly changes: BenchChanges | null;
  readonly skills: BenchSkills;
  readonly mcp: readonly BenchMcpRow[];
  /** Named `childSessions`, not `children`: `children` on a React component's props is the JSX
   * body slot, and a bench whose child sessions collided with its own markup would be a trap. */
  readonly childSessions: readonly BenchChildRow[];
}

/** ONE read of the store per render, in the one place that is allowed to hold `AppState`
 * (`ui/App.tsx`). Every field below already exists in state for another reason -- this function
 * adds no request and no subscription (U4's own "no new wire requests, no polling" fence). */
export function benchDataFor(state: AppState): BenchData {
  const items = state.chat.items();
  return {
    todos: state.todos,
    changes: latestChanges(items),
    skills: benchSkills(state.skills, items),
    mcp: benchMcpRows(items),
    childSessions: benchChildren(items),
  };
}
