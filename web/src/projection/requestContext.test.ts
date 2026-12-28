import { expect, it } from "vitest";
import type { Event } from "../wire/generated/Event";
import type { EventBody } from "../wire/generated/EventBody";
import type { Seq } from "../wire/generated/Seq";
import type { StepId } from "../wire/generated/StepId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import { reconstruct } from "./requestContext";

const first = {turn:0,step:0} as StepId;
const next = {turn:1,step:0} as StepId;
const call = "read" as ToolCallId;
const text = (value: string) => [{type:"text" as const,text:value}];
const req = (step: StepId): EventBody => ({journal:{type:"request_started",step,model:"local",params_digest:"pd",prefix_digest:"frozen"}});

function record(...bodies: EventBody[]): Event[] {
  return bodies.map((body,i) => ({session:"s" as never,seq:i as Seq,at:0 as never,body}));
}

it("resolves the skill, tool replacement, later correction and compaction only at their request boundaries", () => {
  const log = record(
    {surface:{type:"preamble", system_prompt:"Identity\n\n--- memory: /project/MEMORY.md ---\nBlue\n\n# Tools",tools:[]}},
    {journal:{type:"skill_expanded", step:first,slot:0,name:"review",path:"SKILL.md",sha256:"ab",root_rank:0,body_bytes:5,arguments_present:false,substituted:false}},
    {surface:{type:"user_message",step:first,slot:0,origin:"skill",content:text("check")}},
    req(first),
    {surface:{type:"assistant_message",step:first,source_deltas:[],calls:[{id:call,slot:0,name:"read",args:{path:"README"}}],content:[],stop_reason:"tool_use"}},
    {surface:{type:"tool_result",step:first,call,slot:0,outcome:{status:"ok",content:text("original body")}}},
    {surface:{type:"shadow",op:{supersede:{target:{node:{step:first,lane:"results",slot:0}}}},
      cause:{cause:"oversized_output",path:"saved",bytes:100,tokens:50},replacement:{as:"tool_result",content:text("preview")}}},
    req({turn:first.turn,step:1}),
    {surface:{type:"user_message",origin:"human",step:next,slot:0,content:text("Use green")}},
    {surface:{type:"shadow",op:{replace:{range:{from:first,through:first}}},
      cause:{cause:"summary",model:"local",tokens_before:100,tokens_after:4},replacement:{as:"user",content:text("short summary")}}},
    req(next),
  );
  const view = (n:number) => reconstruct(log.slice(0,n+1),n as Seq);
  const initial = view(3);
  expect(initial?.nodes).toMatchObject([{seq:2,skill:{name:"review",sha256:"ab"}}]);
  const second = view(7);
  expect(second?.nodes.map((n)=>n.seq)).toEqual([2,4,6]);
  expect(second?.nodes.at(-1)).toMatchObject({tool:"read",path:"README",surface:{replacement:{content:text("preview")}}});
  expect(JSON.stringify(second)).not.toContain("original body");
  expect(JSON.stringify(second)).not.toContain("Use green");
  const after = view(10);
  expect(after?.nodes.map((n)=>n.seq)).toEqual([9,8]);
  expect(JSON.stringify(after)).toContain("Use green");
  expect(after?.prompt).toEqual(initial?.prompt);
  expect(after?.changes).toHaveLength(2);
  expect(reconstruct(log,3 as Seq)).toBeNull();
});

it("marks missing opening data and refuses a cross-session prefix", () => {
  const log = record(req(first),req(next));
  expect(reconstruct(log,1 as Seq)?.prompt).toBeNull();
  expect(reconstruct([...log.slice(0,1),{...log[1]!,session:"another" as never}],1 as Seq)).toBeNull();
});
