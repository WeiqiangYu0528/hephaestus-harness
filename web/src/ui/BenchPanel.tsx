// The Bench (docs/plans/ui-mac-native-plan.md, T7; panels from docs/plans/ui-product-pass.md U4):
// the hidden right-hand inspector -- a 44px title row over five stacked sections, Plan, Changes,
// Skills, MCP and Children -- reading the same session the transcript narrates, but as current
// state rather than as history. The transcript answers "what happened"; the Bench answers "where
// does this stand right now." It is closed by default; the header's toggle (`ui/Header.tsx`'s
// `data-bench-toggle`) opens it.
//
// Five rules this file is built on:
//   1. ONE COLUMN, NOT CARDS. A white column, sections separated by a `--rule` hairline, each
//      with a 11px muted title and one tabular figure (`bench/Section.tsx`). No per-section fill
//      or border: five boxes inside a 360px box would read as five widgets.
//   2. COLOUR IS A ROLE, NOT DECORATION (the colour roles in ui-mac-native-plan.md). The only
//      colour on this column is `--live` on a RUNNING child's dot, `--good` on a ready server's
//      tick, and `--danger` on a failed server's mark, a failed child's dot and the
//      definition-changed alert. Everything else -- every figure, name, description and idle
//      affordance -- is greyscale.
//   3. NO INVENTED FACTS. Every figure comes from `bench/selectors.ts`, which returns `null`
//      rather than a `0` for "nothing has read this section yet" (Global Constraint 10), and
//      every section with no reading says WHAT WOULD FILL IT (the copy rule) instead of claiming
//      the underlying thing does not exist.
//   4. NO NEW WIRE TRAFFIC. Nothing here fetches, subscribes, or polls. Every section is a second
//      reading of state the client already holds for another reason -- the todo mirror, the chat
//      projection, the `skill/list` catalog the composer's `/` menu populates. The two controls
//      that DO reach the wire are the two that already existed and are handed in as props:
//      `DiffPanel`'s own "View diff" (deduped by `runtime/diffs.ts`) and "Watch child" (the
//      identical `switch_session` dispatch the `task` card's own watch control uses).
//   5. BOTH THEMES, NO RAW HEX. Semantic utilities only (`web/src/ui/README.md`).
//
// Constraint 20 (untrusted text at a render surface): skill names/descriptions and skip reasons
// are repository-controlled, MCP server names and status details are server- or config-authored,
// and a child's description is MODEL-authored -- all of them cross `sanitize(_, "strict")` here
// (`safe` below), the same profile `ui/TodoPanel.tsx`/`ui/DiffPanel.tsx`/`ui/ToolCard.tsx` apply
// to the same classes of text. No `dangerouslySetInnerHTML`, no markdown, no highlighter
// (Constraint 22).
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
import type { LivePreview } from "../projection/liveChanges";
import { DiffPanel, fileList } from "./DiffPanel";
import { ICON_STROKE, IconCheck, IconClose, IconWarning } from "./icons";
import { TodoPanel, todoPanelVisible } from "./TodoPanel";
import { TestComparison } from "./TestComparison";
import type { DiffRenderContext } from "./Transcript";
import { mcpStatusText } from "./Transcript";

export interface BenchProps extends BenchData {
  readonly onReview?: ((path: string) => void) | undefined;
  readonly liveChanges?: LivePreview | null;
  readonly changesPending?: boolean;
  /** The SAME lookup/dispatch pair `ui/Transcript.tsx` already receives (`ui/App.tsx` builds it
   * once): the Changes section mounts the existing `ui/DiffPanel.tsx` with it, so "View diff"
   * here and "View diff" in the transcript are one control against one deduped store, not two. */
  readonly diffContext: DiffRenderContext;
  /** subagents.md §10.1 item 3's watch control, reused verbatim -- `ui/App.tsx`'s `onWatchChild`
   * dispatches `switch_session`, exactly what the `task` card's own "watch" button dispatches. */
  readonly onWatchChild: (session: SessionId) => void;
  /** Whether to draw the 44px "Bench" title row. Default `true`: in the grid column that row IS
   * the Bench's header, the strip level with the window's title bar. A host that already draws a
   * titled header around the Bench -- the narrow-width sheet, `ui/App.tsx`'s `ShellSheet`, which
   * prints "Bench" and a close button above its children -- passes `false`, or the word would
   * appear twice. That host's own header also ends in a hairline, so the first section drops its
   * top one rather than stacking two. */
  readonly titled?: boolean;
}

/** The size of a status mark beside this column's 12px row text.
 *
 * PROVENANCE: a chosen value, not a measured one -- ui-mac-native-plan.md's T7 brief sets this
 * column's contents at 12-13px, and `icons.ts`'s 16px default is sized for the 13px chrome, a
 * touch heavy next to 12px type. */
const MARK_SIZE = 12;

/** The status mark per MCP health, decorative and therefore `aria-hidden` (the status SENTENCE
 * beside it is what a screen reader gets, and it says strictly more). A tick for ready, a cross
 * for down; idle -- configured-but-off or merely unapproved -- is neither a success nor a
 * failure, and a neutral dot is the honest mark for that. A `switch` over the closed
 * {@link McpHealth} set, so a fourth health is a compile error here. */
function McpMark({ health }: { readonly health: McpHealth }): ReactElement {
  switch (health) {
    case "ready":
      return <IconCheck size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-good" />;
    case "down":
      return <IconClose size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="text-danger" />;
    case "idle":
      return <span aria-hidden="true" className="block h-1.5 w-1.5 rounded-full bg-muted" />;
  }
}

/** The child dot, `ui/ToolCard.tsx`'s own `CHILD_DOT` vocabulary carried onto the Bench: a
 * RUNNING child is `--live` and pulses -- the one thing on this column that is happening right
 * now. `aborted` stays neutral (honestly neither a success nor a failure), matching the tool
 * card's own reasoning verbatim. `background` (concurrent-turns-plan.md Task 11) pulses the SAME
 * `--live` as `running` -- a detached child is still genuinely working, just no longer one the
 * parent's own turn is waiting on. `motion-reduce:animate-none`: `index.css`'s reduced-motion
 * rule shortens durations but cannot stop an infinite animation, so the pulse is switched off
 * outright and the dot stays solid. */
const CHILD_DOT: Record<BenchChildRow["status"], string> = {
  running: "animate-pulse bg-live motion-reduce:animate-none",
  background: "animate-pulse bg-live motion-reduce:animate-none",
  completed: "bg-good",
  failed: "bg-danger",
  aborted: "bg-muted",
};

/** `ui/Sidebar.tsx`'s and `ui/ToolCard.tsx`'s shared convention: a session id is never shown in
 * full. Kept as a local literal for the same reason `ToolCard.tsx` keeps its own -- the two
 * surfaces render the id in different registers and neither depends on the other's choice.
 *
 * PROVENANCE: the 8-character short id `ui/ToolCard.tsx` and `ui/Sidebar.tsx` already print. */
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
 * this section deliberately does NOT issue that request itself: a Bench that fetched on mount
 * would put a request on the ordinary slot every time a session loaded, which is exactly the
 * behaviour U4's own fence rules out. */
function SkillsBody({ skills }: { readonly skills: BenchSkills }): ReactElement {
  switch (skills.kind) {
    case "none":
      return <BenchEmpty>Type / to see project skills.</BenchEmpty>;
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
        // than pushing MCP and Children off the bottom of the column, and no row is dropped or
        // summarised away (a "+3 more" would be a fact this section then owes the reader).
        <ul className="slim-scroll flex max-h-[168px] flex-col gap-2 overflow-y-auto">
          {skills.listed.map((skill) => (
            <li key={skill.path} data-bench-skill="listed" className="flex flex-col text-[12px] leading-[1.4]">
              <span className="font-medium text-body">{safe(skill.name)}</span>
              <span className="text-muted">{safe(skill.description)}</span>
            </li>
          ))}
          {skills.skipped.map((skipped) => (
            // A skipped skill is told apart by its words ("skipped — …") and by `text-muted` on
            // the name, not by fading the whole row: opacity on top of muted ink would drop it
            // under the contrast floor.
            <li key={skipped.path} data-bench-skill="skipped" className="flex flex-col text-[12px] leading-[1.4]">
              <span className="text-muted">{safe(skipped.name)}</span>
              <span className="text-muted">skipped — {safe(skipped.reason)}</span>
            </li>
          ))}
        </ul>
      );
  }
}

/** MCP (mcp.md §5.3, §8.3). One row per server the log has named, its status rendered by
 * `ui/Transcript.tsx`'s own `mcpStatusText` -- imported, not re-derived, so the transcript row
 * and the Bench row can never disagree about what "unreachable" says.
 *
 * The empty state says "seen", not "configured": an empty list means no `mcp_server_observed`
 * event has reached this client yet (those are emitted per `mcp_search` call, mcp.md §5.3), NOT
 * that `.mcp.json` is empty -- claiming the latter would be exactly the fabricated fact Global
 * Constraint 10 forbids. The honest "no MCP servers are configured — see .mcp.json" sentence
 * exists and is reachable: it is `mcpStatusText`'s own `not_configured` line, which appears here
 * as a ROW the moment the daemon actually says so. */
function McpBody({ rows }: { readonly rows: readonly BenchMcpRow[] }): ReactElement {
  if (rows.length === 0) {
    return <BenchEmpty>No servers used yet.</BenchEmpty>;
  }
  return (
    <ul className="flex flex-col gap-2">
      {rows.map((row) => {
        const health = mcpHealth(row.status);
        return (
          <li key={row.server} data-bench-mcp={health} className="flex items-start gap-2 text-[12px] leading-[1.4]">
            {/* The mark's box is one text line tall, so the mark centres on the first line of a
                row whose status sentence wraps. */}
            <span className="flex h-[17px] w-3 shrink-0 items-center justify-center">
              <McpMark health={health} />
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="font-medium text-body" style={{ overflowWrap: "anywhere" }}>
                {safe(row.server)}
              </span>
              <span className="text-muted">{safe(mcpStatusText(row.status))}</span>
              {row.definitionChanged ? (
                // mcp.md §2.7's re-ask evidence. Danger, not live: a drifted definition is a fact
                // wanting attention, not something happening right now.
                <span role="alert" className="flex items-center gap-1 text-danger">
                  <IconWarning size={MARK_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0" />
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
 * copy for this verb, because a Bench row has no card around it to make a bare "watch"
 * unambiguous. */
function ChildrenBody({
  rows,
  onWatchChild,
}: {
  readonly rows: readonly BenchChildRow[];
  readonly onWatchChild: (session: SessionId) => void;
}): ReactElement {
  if (rows.length === 0) {
    return <BenchEmpty>No child sessions yet.</BenchEmpty>;
  }
  return (
    <ul className="flex flex-col gap-2">
      {rows.map((row) => (
        <li key={row.session} data-bench-child={row.status} className="flex items-center gap-2 text-[12px] leading-[1.4]">
          <span aria-hidden="true" className={`inline-block h-1.5 w-1.5 shrink-0 rounded-full ${CHILD_DOT[row.status]}`} />
          {/* The description is MODEL-authored (the `task` call's own argument), so it crosses
              `safe` like every other string in this column. */}
          <span className="min-w-0 flex-1 truncate text-muted">
            {safe(row.description) || "delegated task"} · {row.session.slice(0, CHILD_SHORT_ID_CHARS)}
          </span>
          <button
            type="button"
            data-bench-watch={row.status}
            onClick={() => onWatchChild(row.session)}
            className="shrink-0 rounded-chip text-muted underline-offset-2 transition-colors duration-[var(--dur-fast)] ease-[var(--ease)] hover:text-strong hover:underline"
          >
            Watch child
          </button>
        </li>
      ))}
    </ul>
  );
}

/** The Bench itself, sized and placed by the SHELL: `ui/App.tsx` owns the grid cell (360px, open
 * only when asked for, `border-l` included), the 1100px breakpoint, the collapse toggle and the
 * narrow-width sheet this column becomes. This component draws only what is inside the cell, so
 * it carries no border of its own and is `h-full w-full` -- the cell decides the width.
 *
 * The title row is a window drag region (`drag-region`, `index.css`): under the Electron shell the
 * top 44px of the window is title-bar area, and this column's strip is the right-hand part of
 * it. It holds the word "Bench" and nothing else -- the header's toggle opens and closes it. The
 * sections scroll beneath it, so the title never scrolls away. `titled={false}` drops the row for
 * a host that already titles the Bench (see {@link BenchProps.titled}). */
export function BenchPanel({
  todos,
  changes,
  changesPending = false,
  liveChanges = null,
  onReview,
  skills,
  mcp,
  childSessions,
  diffContext,
  onWatchChild,
  titled = true,
}: BenchProps): ReactElement {
  const hasChanges = changesPending
    ? !!liveChanges && (liveChanges.files.length + liveChanges.writes.length + liveChanges.omitted > 0)
    : !!changes && (changes.files.length > 0 || changes.truncated || !!changes.verification);
  const changesPanel = (
    <BenchSection name="changes" label="Changes" figure={changesPending ? (liveChanges ? "Live preview" : null) : changesFigure(changes)}>
      {changesPending ? (
        <div className="flex flex-col gap-1.5 text-[12px] text-muted" role="status">
          {liveChanges === null ? "Updating changes…" : (
            <div data-live-changes="" title="Workspace changes since the turn began" className="flex flex-col gap-1.5">
              {liveChanges.files.length > 0 ? fileList(liveChanges.files, onReview) : null}
              {liveChanges.writes.map((path) => (
                <button key={path} type="button" disabled={!onReview} onClick={() => onReview?.(path)}
                  className="text-left font-mono text-body [overflow-wrap:anywhere] enabled:hover:underline">
                  {sanitize(path, "strict").text} <span className="text-muted">written</span>
                </button>
              ))}
              {liveChanges.omitted > 0 ? <span>{liveChanges.omitted} more files</span> : null}
              {liveChanges.files.length + liveChanges.writes.length + liveChanges.omitted === 0
                ? <span>No net changes so far</span> : null}
            </div>
          )}
        </div>
      ) : changes === null ? (
        <BenchEmpty>No changes yet.</BenchEmpty>
      ) : (
        <>
          <DiffPanel
            key={changes.turn}
            item={changes}
            comparison={diffContext.comparison} onReuseChecks={diffContext.onReuseChecks}
            diffState={diffContext.diffFor(changes.turn)}
            onViewDiff={() => diffContext.onFetchDiff(changes.turn)}
          />
          <TestComparison context={diffContext} key={changes.turn} item={changes} control={diffContext.comparison} />
        </>
      )}
    </BenchSection>
  );
  const skillsPanel = (
    <BenchSection name="skills" label="Skills" figure={benchSkillsFigure(skills)}>
      <SkillsBody skills={skills} />
    </BenchSection>
  );
  const mcpPanel = (
    <BenchSection name="mcp" label="MCP" figure={benchMcpFigure(mcp)}>
      <McpBody rows={mcp} />
    </BenchSection>
  );
  const childrenPanel = (
    <BenchSection name="children" label="Children" figure={benchChildrenFigure(childSessions)}>
      <ChildrenBody rows={childSessions} onWatchChild={onWatchChild} />
    </BenchSection>
  );
  const planPanel = todoPanelVisible(todos) ? <TodoPanel todos={todos} /> : (
    <BenchSection name="plan" label="Plan" figure={null}><BenchEmpty>No plan yet.</BenchEmpty></BenchSection>
  );
  const panels = [
    { key: "changes", visible: hasChanges, panel: changesPanel },
    { key: "plan", visible: todoPanelVisible(todos), panel: planPanel },
    { key: "skills", visible: skills.kind === "catalog" ? !!(skills.listed.length || skills.skipped.length)
        : skills.kind === "frozen" && !!(skills.listed || skills.omitted), panel: skillsPanel },
    { key: "mcp", visible: mcp.length > 0, panel: mcpPanel },
    { key: "children", visible: childSessions.length > 0, panel: childrenPanel },
  ];
  return (
    <aside data-bench aria-label="Session bench" className="flex h-full w-full min-w-0 flex-col bg-surface-page">
      {titled ? (
        <div className="drag-region flex h-[56px] shrink-0 items-center px-[18px]">
          <h2 className="text-[15px] font-semibold text-strong">Bench</h2>
        </div>
      ) : null}
      <div className={"slim-scroll min-h-0 flex-1 overflow-y-auto" +
        (titled ? "" : " [&>:first-child]:border-t-0 [&>:first-child>section]:border-t-0 [&>:first-child>div>section]:border-t-0")}>
        {panels.filter((p) => p.visible).map(({ key, panel }) => <div key={key}>{panel}</div>)}
        {panels.some((p) => !p.visible) && (
          <details className="border-t border-rule">
            <summary className="cursor-pointer px-[18px] py-3 text-[12px] text-muted hover:text-body">
              {panels.some((p) => p.visible) ? "Other sections" : "All sections"}
            </summary>
            {panels.filter((p) => !p.visible).map(({ key, panel }) => <div key={key}>{panel}</div>)}
          </details>
        )}
      </div>
    </aside>
  );
}
