import { useEffect, useRef, useState, type ReactElement } from "react";
import { sanitize } from "../projection/sanitize";
import { scheduleAgentRefresh, type AppState, type TeamHistory } from "../runtime/store";
import type { TeamRunView } from "../wire/generated/TeamRunView";
import type { TeamReview } from "../wire/generated/TeamReview";
import type { TeamStep } from "../wire/generated/TeamStep";
import { IconChevronDown, IconClose } from "./icons";
import { TEAM_LABEL } from "./teams";

export interface AgentActivityProps {
  readonly history: TeamHistory | null;
  readonly live: AppState["teamActivity"];
  readonly read: ((before: number | null) => void) | undefined;
  readonly clear: () => void;
  readonly activeSession?: TeamRunView["session"] | null;
  readonly openSession?: (session: TeamRunView["session"]) => void;
  readonly startTeam?: ((run: TeamRunView, resume: boolean) => void) | undefined;
}

function name(member: string): string {
  return member.charAt(0).toUpperCase() + member.slice(1);
}

function text(value: string): string {
  return sanitize(value, "strict").text;
}

function members(run: TeamRunView): string[] {
  return run.mode === "swarm" ? ["analyst", "reviewer"] : ["lead", "analyst", "reviewer"];
}

function activity(step: TeamStep): string {
  return step.phase === "plan" ? "Planning" : step.phase === "synthesize" ? "Combining"
    : step.phase === "review" ? "Reviewing" : "Working";
}

const reviewLabel: Record<TeamReview, string> = {
  no_changes: "No edits applied",
  changes_requested: "Changes requested",
  check_failed: "Check failed",
  incomplete: "Review incomplete",
  untested: "Reviewed without tests",
  reviewed: "Reviewed",
};

function runLabel(run: TeamRunView): string {
  const stats = run.steps.at(-1)?.stats;
  if (stats?.blocked) return "Limit reached";
  if (run.status === "running" && stats?.waiting) return "Queued";
  const review = run.steps.at(-1)?.work?.review;
  return run.status === "completed" && review ? reviewLabel[review] : name(run.status);
}

function memberStatus(run: TeamRunView, member: string): string {
  const step = run.steps.findLast((s) => s.member === member);
  if (!step) return run.status === "running" ? "Waiting" : "Didn’t run";
  if (step.stats?.blocked) return "Limit reached";
  if (step.report === null) return run.status === "running" ? activity(step) : name(run.status);
  if (run.status === "running") return step.phase === "plan" ? "Waiting" : "Reported";
  return "Done";
}

function Messages({ run, selected, onSelect, onClose }: {
  run: TeamRunView;
  selected: string | null;
  onSelect: (member: string | null) => void;
  onClose: () => void;
}): ReactElement {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const node = dialog.current;
    node?.showModal();
    return () => node?.close();
  }, []);
  let visible = 0;
  const board = run.steps.at(-1)?.work;
  const stats = run.steps.at(-1)?.stats;
  const leadStarted = run.steps.some((s) => s.phase === "synthesize");
  return (
    <dialog ref={dialog} aria-labelledby="agent-run-title" data-agent-inspector
      className="fixed inset-0 m-auto max-h-[80vh] w-[540px] max-w-[92vw] overflow-hidden rounded-[18px] border border-rule bg-surface-raised text-body shadow-popover backdrop:bg-black/20"
      onCancel={(event) => { event.preventDefault(); onClose(); }}
      onKeyDown={(event) => { if (event.key === "Escape") event.stopPropagation(); }}
      onClick={(event) => { if (event.target === event.currentTarget) onClose(); }}>
      <div className="flex max-h-[78vh] flex-col">
        <header className="border-b border-rule px-5 pt-4 pb-3">
          <div className="flex items-center justify-between">
            <h2 id="agent-run-title" className="text-[15px] font-semibold text-strong">{TEAM_LABEL[run.mode]} team</h2>
            <div className="flex items-center gap-3">
              <span className="text-[12px] text-muted" role="status">{runLabel(run)}</span>
              <button type="button" aria-label="Close agent details" onClick={onClose} className="rounded-md p-1 text-muted hover:bg-surface-field">
                <IconClose size={16} aria-hidden="true" />
              </button>
            </div>
          </div>
          <p className="mt-1 line-clamp-3 text-[13px] break-words text-muted">{text(run.goal)}</p>
          {stats && (
            <div data-team-usage className="mt-2 text-[12px] text-muted">
              {stats.continuation && <span>{stats.continuation.resume ? "Resumed" : "Continued"} from turn {stats.continuation.turn + 1} · </span>}
              {stats.calls}/{stats.limits.max_calls} calls · {stats.tools} {stats.tools === 1 ? "tool" : "tools"} · {stats.tokens === null ? "Tokens unavailable" : `${stats.tokens.toLocaleString()} tokens`} · {(stats.active_ms / 1000).toFixed(1)}s model time
              {stats.blocked && <p className="mt-1 text-body">{text(stats.blocked)}</p>}
            </div>
          )}
          <div role="group" aria-label="Filter agent messages" className="mt-3 flex flex-wrap gap-1">
            {[null, ...members(run)].map((m) => (
              <button type="button" key={m ?? "all"} aria-pressed={selected === m}
                className={"rounded-md px-2.5 py-1.5 text-[12px] " + (selected === m ? "bg-surface-selected font-medium text-strong" : "text-muted hover:bg-surface-field")}
                onClick={() => onSelect(m)}>{m ? name(m) : "All"}</button>
            ))}
          </div>
        </header>
        <div key={selected} className="slim-scroll min-h-0 overflow-y-auto px-5 pb-1">
          {board && (
            <section aria-label="Task board" className="border-b border-rule py-3">
              <h3 className="mb-1 text-[12px] font-medium text-muted">Task board · {name(board.access)}</h3>
              {board.tasks.map((task) => (
                <div key={task.id} className="flex items-baseline justify-between gap-3 py-1 text-[13px]">
                  <span className="min-w-0 break-words">{text(task.title)}</span>
                  <span className="shrink-0 text-[12px] text-muted">
                    {task.owner ? name(task.owner) + " · " : ""}
                    {task.done ? "Done" : run.status !== "running" ? "Incomplete" : task.owner ? "Working" : "Open"}
                  </span>
                </div>
              ))}
            </section>
          )}
          {run.steps.map((step, index) => {
            const own = !selected || step.member === selected;
            const brief = step.phase === "plan";
            const finalReport = leadStarted && step.member !== "lead" &&
              !run.steps.slice(index + 1).some((s) => s.member === step.member);
            const showReport = own || (brief && selected !== "lead") || (finalReport && selected === "lead");
            const sent = step.sent.filter(([to]) => own || to === selected);
            if (!showReport && !sent.length) return null;
            visible++;
            const sender = name(step.member);
            const destination = brief ? " → Analyst & Reviewer" : finalReport ? " → Lead" : "";
            const label = brief ? "Brief" : step.phase === "synthesize" ? "Summary" : step.phase === "review" ? "Review" : "Report";
            return (
              <section data-agent-step={index + 1} key={index} className="border-b border-rule py-4 last:border-none">
                {showReport && (
                  <>
                    <h3 className="text-[13px] font-medium text-strong">
                      {sender}{step.report && destination}
                      <span className="ml-2 text-[12px] font-normal text-muted">
                        {step.report ? label : memberStatus(run, step.member)}
                      </span>
                    </h3>
                    {step.work?.actions.map((action, i) => (
                      <div key={i} data-agent-action={action.tool} className="mt-1 flex items-baseline gap-2 text-[12px] text-muted">
                        <span>{action.tool === "bash" ? "Check" : name(action.tool)}</span>
                        <code className="min-w-0 grow break-all">{text(action.subject)}</code>
                        <span className="shrink-0">{action.result ?? (run.status === "running" ? "Pending" : "Incomplete")}</span>
                      </div>
                    ))}
                    {step.report && <p className="mt-1.5 text-[13px] leading-5 whitespace-pre-wrap break-words">{text(step.report)}</p>}
                  </>
                )}
                {sent.map(([to, message]) => {
                  const received = run.steps.slice(index + 1).some((s) => s.member === to);
                  return (
                    <div key={to} data-agent-message className={"border-l-2 border-rule-strong pl-3" + (showReport ? " mt-3" : "")}>
                      <h3 className="text-[13px] font-medium text-strong">{sender} → {name(to)}
                        <span className="ml-2 text-[12px] font-normal text-muted">{received ? "Message" : run.status === "running" ? "Queued" : "Undelivered"}</span>
                      </h3>
                      <p className="mt-1 text-[13px] leading-5 whitespace-pre-wrap break-words">{text(message)}</p>
                    </div>
                  );
                })}
              </section>
            );
          })}
          {!visible && <p className="py-6 text-center text-[13px] text-muted">No messages yet.</p>}
        </div>
      </div>
    </dialog>
  );
}

type TeamActions = Pick<AgentActivityProps, "startTeam" | "activeSession" | "openSession">;

function TeamRow({ run, initial, actions }: { run: TeamRunView; initial: boolean; actions: TeamActions }): ReactElement {
  const [expanded, setExpanded] = useState(initial);
  const [inspect, setInspect] = useState<{ member: string | null } | null>(null);
  const current = run.steps.at(-1);
  const canResume = (run.status === "failed" || run.status === "stopped") &&
    current?.work?.access !== "edit" && current?.report === null;
  const title = text(run.goal) || `Turn ${run.turn + 1}`;
  return (
    <div data-team-run={run.mode} data-team-status={run.status} className="mb-1">
      <button type="button" aria-expanded={expanded} title={title} onClick={() => setExpanded(!expanded)}
        className="flex w-full items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-left hover:bg-surface-field">
        <span className="min-w-0 grow">
          <span className="flex items-center justify-between gap-1">
            <span className="truncate text-[13px] font-medium text-strong">{TEAM_LABEL[run.mode]} team</span>
            <span className={"text-[11px] " + (run.status === "running" ? "text-live" : "text-muted")}>{runLabel(run)}</span>
          </span>
          <span className="block truncate text-[12px] text-muted">{title}</span>
        </span>
        <IconChevronDown aria-hidden="true" size={13} className={"shrink-0 text-muted" + (expanded ? "" : " -rotate-90")} />
      </button>
      {expanded && (
        <div className="ml-4 border-l border-rule pl-1.5">
          {members(run).map((member) => (
            <button type="button" data-agent-member={member} key={member} onClick={() => setInspect({ member })}
              className="flex w-full items-center justify-between rounded-md px-2 py-1.5 text-[12px] text-body hover:bg-surface-field">
              {name(member)}<span className="text-[11px] text-muted">{memberStatus(run, member)}</span>
            </button>
          ))}
          <button type="button" onClick={() => setInspect({ member: null })} className="px-2 py-1 text-[12px] text-muted hover:text-strong hover:underline">{run.steps.at(-1)?.work ? "Tasks and messages" : "View messages"}</button>
          {current?.stats && run.status !== "running" && (
            <div className="flex flex-wrap gap-x-3 px-2 py-1 text-[12px] font-medium text-body">
              {run.session !== actions.activeSession ?
                <button type="button" className="hover:underline" onClick={() => actions.openSession?.(run.session)}>Open chat</button> : (
                <>
                  <button type="button" disabled={!actions.startTeam} className="hover:underline disabled:opacity-40"
                    title="Start a follow-up using this team’s prior findings" onClick={() => actions.startTeam?.(run, false)}>Continue team</button>
                  {canResume && <button type="button" disabled={!actions.startTeam} className="hover:underline disabled:opacity-40"
                    title="Run the unfinished steps with the original goal and read-only access"
                    onClick={() => actions.startTeam?.(run, true)}>Resume</button>}
                </>
              )}
            </div>
          )}
        </div>
      )}
      {inspect && <Messages run={run} selected={inspect.member} onSelect={(member) => setInspect({ member })} onClose={() => setInspect(null)} />}
    </div>
  );
}

export function AgentActivity({ history, live, read, clear, delegated, ...actions }: AgentActivityProps & { delegated: boolean }): ReactElement {
  const [cursors, setCursors] = useState<number[]>([]);
  const cursor = cursors.at(-1) ?? null;
  const liveKey = live && `${live.session}/${live.turn}`;
  const revision = history?.revision ?? 0;
  useEffect(() => {
    read?.(cursor);
  }, [cursor, liveKey, read, revision]);
  useEffect(() => () => clear(), [clear]);
  // Only the open conversation streams live updates. Follow background teams
  // while visible without polling the daemon during ordinary chats.
  const background = history?.runs.some((r) => r.status === "running" && (r.session !== live?.session || r.turn !== live.turn));
  useEffect(() => {
    if (read && background && !history?.error && !history?.pending) return scheduleAgentRefresh(() => read(cursor));
    return undefined;
  }, [read, cursor, background, history]);
  const runs = history?.runs ?? [];
  return (
    <>
      {!read ? <p className="px-3 py-1 text-[12px] text-muted">Reconnect to view teams.</p>
        : history?.error ? <button type="button" onClick={() => read(cursor)} className="px-3 py-1 text-left text-[12px] text-muted">Couldn’t load teams. Retry</button>
        : !runs.length && !delegated ? <p className="px-3 py-1 text-[12px] text-muted">
          {history && !history.pending ? "No agents yet. Use Team beside Send or delegate a task." : "Loading agents…"}
        </p> : null}
      {runs.map((run, index) => {
        const active = live && live.session === run.session && live.turn === run.turn && run.status === "running";
        return <TeamRow key={run.id} actions={actions} run={active ? { ...run, steps: live.steps } : run} initial={index === 0 || run.status === "running"} />;
      })}
      {(cursors.length > 0 || history?.next) ? (
        <div className="flex justify-between gap-2 px-3 py-1 text-[12px] text-muted">
          {cursors.length > 0 && <button type="button" onClick={() => setCursors(cursors.slice(0, -1))}>Newer teams</button>}
          {history?.next && <button type="button" className="ml-auto" onClick={() => setCursors([...cursors, history.next!])}>Older teams</button>}
        </div>
      ) : null}
    </>
  );
}
