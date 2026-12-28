// Read-only reconstruction of the harness surface at RequestStarted.
// Mirrors crates/events/src/projection.rs walk_log. Keep one selected prefix
// only. Network payloads, provider caches and present-day files are not inputs.
import { isRecord } from "./tools";
import type { Event } from "../wire/generated/Event";
import type { JournalEvent } from "../wire/generated/JournalEvent";
import type { StepId } from "../wire/generated/StepId";
import type { SurfaceEvent } from "../wire/generated/SurfaceEvent";
import type { SurfaceKey } from "../wire/generated/SurfaceKey";
import type { Seq } from "../wire/generated/Seq";

export type RequestMarker = Extract<JournalEvent, { type: "request_started" }> & { seq: Seq };
type Key = Exclude<SurfaceKey, string>["node"];
type Skill = Extract<JournalEvent, {type:"skill_expanded"}>;
type Preamble = Extract<SurfaceEvent, {type:"preamble"}>;
export type InputNode = {
  key: Key; seq: Seq; surface: Exclude<SurfaceEvent, Preamble>;
  path?: string; tool?: string; skill?: Skill; call?: string;
};
export interface RequestContext {
  request: RequestMarker;
  prompt: (Preamble & {seq: Seq}) | null;
  nodes: InputNode[];
  changes: string[];
}

const compareSteps = (a: StepId, b: StepId) => a.turn - b.turn || a.step - b.step;
const lanes = {prelude: 0, assistant: 1, results: 2};
const compare = (a: Key, b: Key) => compareSteps(a.step,b.step) || lanes[a.lane] - lanes[b.lane] || a.slot - b.slot;
const address = ({step,slot}: Key | Skill) => `${step.turn}/${step.step}/${slot}`;

export function reconstruct(events: readonly Event[], seq: Seq): RequestContext | null {
  const end = events.at(-1);
  if (!end || end.seq !== seq || !("journal" in end.body) || end.body.journal.type !== "request_started") return null;
  const request = { ...end.body.journal, seq };
  let prompt: RequestContext["prompt"] = null;
  const skills = new Map<string, Skill>();
  const tools = new Map<string, {tool: string; path?: string}>();
  const changes: string[] = [];
  let nodes: InputNode[] = [];
  for (const event of events) {
    if (event.session !== end.session || event.seq > seq) return null;
    const {body, seq: source} = event;
    if ("journal" in body) {
      if (body.journal.type === "skill_expanded") skills.set(address(body.journal), body.journal);
      continue;
    }
    const s = body.surface;
    if (s.type === "preamble") {
      prompt = { ...s, seq: source };
      continue;
    }
    if (s.type === "shadow") {
      let key: Key;
      let original: InputNode | undefined;
      const count = nodes.length;
      if ("replace" in s.op) {
        const {from,through} = s.op.replace.range;
        key = { step: from, lane: "prelude", slot: 0 };
        nodes = nodes.filter((n) => compareSteps(n.key.step,from) < 0 || compareSteps(n.key.step,through) > 0);
      } else {
        if (s.op.supersede.target === "preamble") return null;
        key = s.op.supersede.target.node;
        original = nodes.find((n) => !compare(n.key,key));
        nodes = nodes.filter((n) => compare(n.key,key) !== 0);
      }
      const reason = s.cause.cause === "oversized_output" ? `Large tool output (${s.cause.bytes} bytes) replaced with an excerpt`
        : s.cause.cause === "summary" ? "Compacted into a summary" : "Pruned";
      changes.push(`Event ${source} · ${reason} · ${count - nodes.length} earlier entries replaced`);
      nodes.push({ key, seq: source, surface: s, ...(original?.tool ? {tool:original.tool} : {}),
        ...(original?.path ? {path: original.path} : {}),
        ...(original?.call ? {call:original.call} : {}) });
      continue;
    }
    const key: Key = { step: s.step, lane: s.type === "assistant_message" ? "assistant" : s.type === "tool_result" ? "results" : "prelude",
      slot: s.type === "assistant_message" ? 0 : s.slot };
    if (s.type === "assistant_message") {
      for (const c of s.calls) tools.set(`${s.step.turn}/${s.step.step}/${c.id}`, {
        tool: c.name, ...(isRecord(c.args) && typeof c.args.path === "string" ? {path: c.args.path} : {}),
      });
    }
    if (s.type === "tool_result") {
      const tool = tools.get(`${s.step.turn}/${s.step.step}/${s.call}`);
      nodes.push({ key, seq: source, surface:s, call:s.call, ...tool });
    } else nodes.push({ key, seq:source, surface:s });
  }
  for (const node of nodes) {
    if (node.surface.type === "user_message" && node.surface.origin === "skill") {
      const skill = skills.get(address(node.key));
      if (skill) node.skill = skill;
    }
  }
  nodes.sort((a,b) => compare(a.key,b.key));
  return {request, prompt, nodes, changes};
}
