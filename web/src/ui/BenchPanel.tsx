// The bench (docs/plans/ui-product-pass.md, U4): the right-hand column of stacked instrument
// panels -- PLAN, CHANGES, SKILLS, MCP, CHILDREN -- reading the same session the transcript
// narrates, but as current state rather than as history. The transcript answers "what happened";
// the bench answers "where does this stand right now."
//
// Five rules this file is built on, all from the plan:
//   1. INSTRUMENTS, NOT CARDS. One column face, panels separated by a soft `--rule` divider,
//      each with a mono eyebrow and one tabular-mono figure (`bench/Section.tsx`). No per-panel
//      fill, no per-panel border: five boxes inside a 280px box would read as five widgets.
//   2. HEAT MEANS HAPPENING. The only heat on this whole column is a RUNNING child's dot
//      ({@link CHILD_DOT}) and the in-progress todo row `ui/TodoPanel.tsx` already tints. Every
//      figure, link and idle affordance is `--steel`; good/bad status is verdigris/ember.
//   3. NO INVENTED FACTS. Every figure comes from `bench/selectors.ts`, which returns `null`
//      rather than a `0` for "nothing has read this instrument yet" (Global Constraint 10), and
//      every panel with no reading says WHAT WOULD FILL IT (the plan's copy rule) instead of
//      claiming the underlying thing does not exist.
//   4. NO NEW WIRE TRAFFIC. Nothing here fetches, subscribes, or polls. Every panel is a second
//      reading of state the client already holds for another reason -- the todo mirror, the chat
//      projection, the `skill/list` catalog the composer's `/` menu populates. The two controls
//      that DO reach the wire are the two that already existed and are handed in as props:
//      `DiffPanel`'s own "View diff" (deduped by `runtime/diffs.ts`) and "Watch child" (the
//      identical `switch_session` dispatch the `task` card's own watch control uses).
//   5. BOTH THEMES, NO RAW HEX. Semantic utilities only (`web/src/ui/README.md`).
//
// Constraint 20 (untrusted text at a render surface): skill names/descriptions and skip reasons
// are repository-controlled, MCP server names and status details are server- or config-authored,
// and a child's description is model-authored -- all of them cross `sanitize(_, "strict")` here,
// the same profile `ui/TodoPanel.tsx`/`ui/DiffPanel.tsx`/`ui/Transcript.tsx` apply to the same
// classes of text. No `dangerouslySetInnerHTML`, no markdown, no highlighter (Constraint 22).
//
// Constraint 14: this component holds no store and no session id. `ui/App.tsx` computes
// {@link BenchData} once (`benchDataFor`) and hands it down, the same precomputed-prop shape
// `ImageRenderContext`/`DiffRenderContext` already use for `ui/Transcript.tsx`.
import type { ReactElement } from "react";

import { sanitize } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import { BenchEmpty, BenchSection } from "./bench/Section";
import type { BenchChildRow, BenchData, BenchMcpRow, BenchSkills, McpHealth } from "./bench/selectors";
import {
  benchChildrenFigure,
  benchMcpFigure,
  benchSkillsFigure,
  changesFigure,
  mcpHealth,
} from "./bench/selectors";
import { DiffPanel } from "./DiffPanel";
import { TodoPanel, todoPanelVisible } from "./TodoPanel";
import type { DiffRenderContext } from "./Transcript";
import { mcpStatusText } from "./Transcript";

export interface BenchProps extends BenchData {
  /** The SAME lookup/dispatch pair `ui/Transcript.tsx` already receives (`ui/App.tsx` builds it
   * once): the Changes panel mounts the existing `ui/DiffPanel.tsx` with it, so "View diff" here
   * and "View diff" in the transcript are one control against one deduped store, not two. */
  readonly diffContext: DiffRenderContext;
  /** subagents.md §10.1 item 3's watch control, reused verbatim -- `ui/App.tsx`'s `onWatchChild`
   * dispatches `switch_session`, exactly what the `task` card's own "watch" button dispatches. */
  readonly onWatchChild: (session: SessionId) => void;
}

/** The status glyph per MCP health -- the plan's unicode-glyph set only (`▶ ✓ ✕ ⚠ ⌄ ·`), no
 * emoji, decorative and therefore `aria-hidden` (the status SENTENCE beside it is what a screen
 * reader gets, and it says strictly more). `·` for idle: a server that is configured-but-off or
 * merely unapproved is neither a success nor a failure, and a neutral mark is the honest one. */
const MCP_GLYPH: Record<McpHealth, string> = {
  ready: "✓",
  idle: "·",
  down: "✕",
};

/** Verdigris / muted / ember (the plan's patina status tones). No heat: a server's health is
 * where/what, not something happening. */
const MCP_INK: Record<McpHealth, string> = {
  ready: "text-good",
  idle: "text-muted",
  down: "text-bad",
};

/** The child dot, `ui/ToolCard.tsx`'s own `CHILD_DOT` vocabulary carried onto the bench with one
 * deliberate change: `running` is `bg-heat` here, named directly rather than through the
 * `--accent` alias, because THIS is the plan's one sanctioned use of heat on this column -- a
 * child session that is genuinely working right now. `aborted` stays neutral (honestly neither a
 * success nor a failure), matching the tool card's own reasoning verbatim. `background`
 * (concurrent-turns-plan.md Task 11) pulses the SAME heat as `running` -- a detached child is
 * still genuinely working, just no longer one the parent's own turn is waiting on. */
const CHILD_DOT: Record<BenchChildRow["status"], string> = {
  running: "animate-pulse bg-heat",
  background: "animate-pulse bg-heat",
  completed: "bg-good",
  failed: "bg-bad",
  aborted: "bg-muted",
};

/** `ui/Sidebar.tsx`'s and `ui/ToolCard.tsx`'s shared convention: a session id is never shown in
 * full. Kept as a local literal for the same reason `ToolCard.tsx` keeps its own -- the two
 * surfaces render the id in different registers and neither depends on the other's choice. */
const CHILD_SHORT_ID_CHARS = 8;

/** Repository-, server-, or model-authored text on its way into markup (Constraint 20). One
 * helper rather than five call sites spelling out the profile, so the profile cannot drift
 * between rows of the same column. */
function safe(text: string): string {
  return sanitize(text, "strict").text;
}

/** SKILLS (skills.md §7.2, §10.2). Three honest states, in descending order of knowledge --
 * see {@link BenchSkills}: the live catalog, the count the session's frozen `<available_skills>`
 * block already put in the prompt, or nothing yet. The empty state names the gesture that would
 * fill it (`/` opens the composer's skill menu, which is what actually issues `skill/list`) --
 * this panel deliberately does NOT issue that request itself: a bench that fetched on mount
 * would put a request on the ordinary slot every time a session loaded, which is exactly the
 * behaviour U4's own fence rules out. */
function SkillsBody({ skills }: { readonly skills: BenchSkills }): ReactElement {
  switch (skills.kind) {
    case "none":
      return <BenchEmpty>No skills listed yet — type / in the composer to list this project's skills.</BenchEmpty>;
    case "frozen":
      return (
        <BenchEmpty>
          {skills.listed === 0
            ? "The session's skill catalog names none — type / in the composer for the current list."
            : `The session's frozen catalog names ${skills.listed} skill${skills.listed === 1 ? "" : "s"} — type / in the composer for the current list.`}
        </BenchEmpty>
      );
    case "catalog":
      return skills.listed.length === 0 && skills.skipped.length === 0 ? (
        <BenchEmpty>This project offers no skills — a SKILL.md under .hephaestus/skills would appear here.</BenchEmpty>
      ) : (
        // Capped in HEIGHT, never in CONTENT: a long catalog scrolls inside its own pane rather
        // than pushing MCP and CHILDREN off the bottom of the column, and no row is dropped or
        // summarised away (a "+3 more" would be a fact this panel then owes the reader).
        <ul className="slim-scroll flex max-h-[168px] flex-col gap-1.5 overflow-y-auto">
          {skills.listed.map((skill) => (
            <li key={skill.path} data-bench-skill="listed" className="flex flex-col leading-[1.4]">
              <span className="font-label text-[12px] text-body">{safe(skill.name)}</span>
              <span className="text-[11px] text-muted">{safe(skill.description)}</span>
            </li>
          ))}
          {skills.skipped.map((skipped) => (
            <li key={skipped.path} data-bench-skill="skipped" className="flex flex-col leading-[1.4] opacity-70">
              <span className="font-label text-[12px] text-muted">{safe(skipped.name)}</span>
              <span className="text-[11px] text-muted">skipped — {safe(skipped.reason)}</span>
            </li>
          ))}
        </ul>
      );
  }
}

/** MCP (mcp.md §5.3, §8.3). One row per server the log has named, its status rendered by
 * `ui/Transcript.tsx`'s own `mcpStatusText` -- imported, not re-derived, so the transcript row
 * and the bench row can never disagree about what "unreachable" says.
 *
 * The empty state says "seen", not "configured": an empty list means no `mcp_server_observed`
 * event has reached this client yet (those are emitted per `mcp_search` call, mcp.md §5.3), NOT
 * that `.mcp.json` is empty -- claiming the latter would be exactly the fabricated fact Global
 * Constraint 10 forbids. The honest "no MCP servers are configured — see .mcp.json" sentence
 * exists and is reachable: it is `mcpStatusText`'s own `not_configured` line, which appears here
 * as a ROW the moment the daemon actually says so. */
function McpBody({ rows }: { readonly rows: readonly BenchMcpRow[] }): ReactElement {
  if (rows.length === 0) {
    return <BenchEmpty>No MCP servers seen yet — each configured server is reported when a tool call reaches one.</BenchEmpty>;
  }
  return (
    <ul className="flex flex-col gap-1.5">
      {rows.map((row) => {
        const health = mcpHealth(row.status);
        return (
          <li key={row.server} data-bench-mcp={health} className="flex items-start gap-2 leading-[1.4]">
            <span aria-hidden="true" className={`shrink-0 font-label text-[12px] ${MCP_INK[health]}`}>
              {MCP_GLYPH[health]}
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="font-label text-[12px] text-body" style={{ overflowWrap: "anywhere" }}>
                {safe(row.server)}
              </span>
              <span className="text-[11px] text-muted">{safe(mcpStatusText(row.status))}</span>
              {row.definitionChanged ? (
                // mcp.md §2.7's re-ask evidence. Ember, not heat: a drifted definition is a
                // fact wanting attention, not something happening right now (the plan's rule),
                // and `⚠` is in the plan's own glyph set.
                <span role="alert" className="text-[11px] text-bad">
                  <span aria-hidden="true">⚠ </span>
                  definition changed since it was approved
                </span>
              ) : null}
            </span>
          </li>
        );
      })}
    </ul>
  );
}

/** CHILDREN (subagents.md §10.1). Every child session the log has seen, live or settled, with
 * the same watch control the spawning `task` card carries -- "Watch child" here, the plan's own
 * copy for this verb, because a bench row has no card around it to make a bare "watch"
 * unambiguous. */
function ChildrenBody({
  rows,
  onWatchChild,
}: {
  readonly rows: readonly BenchChildRow[];
  readonly onWatchChild: (session: SessionId) => void;
}): ReactElement {
  if (rows.length === 0) {
    return <BenchEmpty>No child sessions — the task tool spawns one, and it appears here while it works.</BenchEmpty>;
  }
  return (
    <ul className="flex flex-col gap-1.5">
      {rows.map((row) => (
        <li key={row.session} data-bench-child={row.status} className="flex items-center gap-2 leading-[1.4]">
          <span aria-hidden="true" className={`inline-block h-1.5 w-1.5 shrink-0 rounded-full ${CHILD_DOT[row.status]}`} />
          <span className="min-w-0 flex-1 truncate font-label text-[12px] text-muted">
            {safe(row.description) || "delegated task"} · {row.session.slice(0, CHILD_SHORT_ID_CHARS)}
          </span>
          <button
            type="button"
            data-bench-watch={row.status}
            onClick={() => onWatchChild(row.session)}
            className="shrink-0 rounded-chip font-label text-[11px] text-steel underline-offset-2 hover:underline"
          >
            Watch child
          </button>
        </li>
      ))}
    </ul>
  );
}

/** The bench itself, sized and placed by the SHELL. U4 landed this component carrying its own
 * `hidden … min-[1100px]:flex` gate, with a note that the toggle belongs to the shell "since the
 * shell owns the grid the toggle would re-flow"; U2 built that grid, so the gate moved there
 * verbatim -- `ui/App.tsx` owns the 1100px breakpoint, the collapse toggle
 * (`ui/StatusBar.tsx`'s `data-bench-toggle`) and the narrow-width drawer this column becomes.
 * Nothing else in this file changed: the panels, the selectors, the empty states and every
 * `data-bench*` hook are U4's, untouched.
 *
 * `h-full w-full` because the cell decides the width now -- 280px in the grid's third column, the
 * drawer's own width below the breakpoint. */
export function BenchPanel({
  todos,
  changes,
  skills,
  mcp,
  childSessions,
  diffContext,
  onWatchChild,
}: BenchProps): ReactElement {
  return (
    <aside
      data-bench
      aria-label="Session bench"
      className="slim-scroll flex h-full w-full min-w-0 flex-col overflow-y-auto border-l border-rule bg-surface-page"
    >
      {/* PLAN. `TodoPanel` draws its own instrument frame when it has a live list and renders
          nothing at all otherwise (todo.md §6.2 item 1, asserted by `tests/e2e/todo.spec.ts`) --
          so this slot asks the SAME predicate and supplies the empty state in the other branch,
          rather than duplicating the liveness rule or letting the slot go silently blank. */}
      {todoPanelVisible(todos) ? (
        <TodoPanel todos={todos} />
      ) : (
        <BenchSection name="plan" label="Plan" figure={null}>
          <BenchEmpty>No plan yet — the agent writes one with the todo tool.</BenchEmpty>
        </BenchSection>
      )}

      {/* CHANGES. The newest turn's snapshot, mounted as the EXISTING `ui/DiffPanel.tsx` -- one
          diff renderer in this client, not a second one that would drift from it. It renders
          collapsed (its own default) and issues nothing until a person opens it. */}
      <BenchSection name="changes" label="Changes" figure={changesFigure(changes)}>
        {changes === null ? (
          <BenchEmpty>No changes yet — each turn reports the files it touched.</BenchEmpty>
        ) : (
          <DiffPanel
            item={changes}
            diffState={diffContext.diffFor(changes.turn)}
            onViewDiff={() => diffContext.onFetchDiff(changes.turn)}
          />
        )}
      </BenchSection>

      <BenchSection name="skills" label="Skills" figure={benchSkillsFigure(skills)}>
        <SkillsBody skills={skills} />
      </BenchSection>

      <BenchSection name="mcp" label="MCP" figure={benchMcpFigure(mcp)}>
        <McpBody rows={mcp} />
      </BenchSection>

      <BenchSection name="children" label="Children" figure={benchChildrenFigure(childSessions)}>
        <ChildrenBody rows={childSessions} onWatchChild={onWatchChild} />
      </BenchSection>
    </aside>
  );
}
