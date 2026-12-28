import type { TeamMode } from "../wire/generated/TeamMode";
import type { TurnProgress } from "../wire/generated/TurnProgress";

// PROVENANCE: docs/design/agent-teams.md lists the three choices, default first.
export const TEAM_MODES = ["hybrid", "centralized", "swarm"] as const;
// PROVENANCE: Display names for the protocol TeamMode enum.
export const TEAM_LABEL: Record<TeamMode, string> = {
  hybrid: "Hybrid",
  centralized: "Centralized",
  swarm: "Swarm",
};
// PROVENANCE: Describes the routing and result rules in crates/server/src/team.rs.
export const TEAM_DESCRIPTION: Record<TeamMode, string> = {
  hybrid: "Two agents can compare notes. A lead combines their findings into one answer.",
  centralized: "A lead assigns work to two agents. They work independently and the lead combines their reports.",
  swarm: "Two peers can exchange messages directly. Each gives you a separate answer.",
};

export type TeamActivity = Extract<TurnProgress, { kind: "team" }>;

export function teamProgressText({ steps, mode }: TeamActivity): string {
  const current = steps.at(-1);
  if (!current) return `${TEAM_LABEL[mode]} team`;
  const { member, phase } = current;
  const step = steps.length;
  const actor = member.charAt(0).toUpperCase() + member.slice(1);
  if (current.stats?.waiting) return `${TEAM_LABEL[mode]} · ${actor} is waiting for a model slot…`;
  if (current.stats?.blocked) return current.stats.blocked;
  const pending = current.work?.actions.at(-1);
  if (pending && pending.result === null) {
    const verb = pending.tool === "bash" ? "running a check" : pending.tool === "read" ? "reading a file"
      : pending.tool === "edit" ? "editing a file" : "searching the project";
    return `${TEAM_LABEL[mode]} · Step ${step} · ${actor} is ${verb}…`;
  }
  const action = phase === "plan" ? "planning" : phase === "review" ? "reviewing a message"
    : phase === "synthesize" ? "combining reports" : "working";
  return `${TEAM_LABEL[mode]} · Step ${step} · ${actor} is ${action}…`;
}
