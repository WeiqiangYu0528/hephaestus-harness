import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { InputNode, RequestContext, RequestMarker } from "../projection/requestContext";
import { sanitize, type AppState } from "../runtime/store";
import type { ContentBlock } from "../wire/generated/ContentBlock";
import type { Seq } from "../wire/generated/Seq";

export interface InspectorControl {
  state: AppState["inspected"];
  busy: boolean;
  select: (seq: Seq) => void;
  dismiss: () => void;
}

const safe = (text: string) => sanitize(text, "strict").text;
function blocks(content: readonly ContentBlock[]) {
  return content.map((block) => {
    if (block.type === "text") return block.text;
    if (block.type === "image") return `[Image reference · ${block.mime} · ${block.width} × ${block.height} · ${block.hash}]`;
    return "[Thinking block · content omitted here]";
  }).join("\n");
}

function describe(node: InputNode): [string, () => string] {
  const s = node.surface;
  switch (s.type) {
    case "user_message": {
      const skill = node.skill;
      const first = s.content[0];
      const catalog = s.origin === "skill" && first?.type === "text" && first.text.startsWith("<available_skills>\n");
      const name = catalog ? "Skill catalog" : skill ? `Skill · ${skill.name}` : s.origin === "skill" ? "Skill · source unavailable" :
        s.origin === "human" ? "User message" : s.origin.replaceAll("_", " ");
      return [name, () => (skill ? `${skill.path}\nSHA-256 ${skill.sha256}\n\n` : "") + blocks(s.content)];
    }
    case "assistant_message":
      return [s.calls.length ? `Assistant · ${s.calls.map((c) => c.name).join(", ")}` : "Assistant",
        () => [blocks(s.content), ...s.calls.map((call) => JSON.stringify(call, null, 2))].filter(Boolean).join("\n\n")];
    case "tool_result":
      return [`Tool result · ${node.tool ?? s.call}${node.path ? ` · ${safe(node.path)}` : ""}`, () => s.outcome.status === "ok" ? blocks(s.outcome.content) : s.outcome.message];
    case "shadow":
      return [s.cause.cause === "oversized_output" ? `Tool excerpt · ${node.tool ?? node.call ?? "source unavailable"}${node.path ? ` · ${safe(node.path)}` : ""}` :
        s.cause.cause === "summary" ? "Compaction summary" : "Pruned context", () => blocks(s.replacement.content)];
  }
}

/** Opening a single row never formats all the earlier tool bodies. */
function Entry({ label, detail, read }: { label: string; detail: string; read: () => string }) {
  const [open, setOpen] = useState(false);
  return <details className="border-b border-rule py-2" onToggle={(e) => setOpen(e.currentTarget.open)}>
    <summary className="cursor-pointer [overflow-wrap:anywhere] hover:underline">
      {safe(label)} <span className="ml-1 text-[11px] text-muted">{safe(detail)}</span>
    </summary>
    {open && <pre className="slim-scroll mt-2 max-h-72 overflow-auto whitespace-pre-wrap rounded-lg bg-surface-well p-3 text-[12px] [overflow-wrap:anywhere]">{safe(read()) || "(empty)"}</pre>}
  </details>;
}

function FrozenMemory({ body }: {body: string}) {
  const [revision, setRevision] = useState("");
  useEffect(() => {
    let live = true;
    void globalThis.crypto?.subtle?.digest("SHA-256", new TextEncoder().encode(body)).then((digest) => {
      if (live) setRevision(Array.from(new Uint8Array(digest).slice(0, 6), (b) => b.toString(16).padStart(2,"0")).join(""));
    }).catch(() => {});
    return () => { live = false; };
  }, [body]);
  return <Entry label="Project memory" detail={`Frozen at session start${revision ? " · excerpt SHA-256 " + revision : ""}`} read={() => body} />;
}

function ContextBody({view}: {view: RequestContext}) {
  const {prompt, request, nodes, changes} = view;
  const system = prompt?.system_prompt ?? "";
  // Layer headings are plain prompt text, not structured file versions.
  const mark = "\n\n--- memory: ";
  const start = system.lastIndexOf(mark);
  const tools = system.lastIndexOf("\n\n# Tools");
  const end = tools > start ? tools : system.length;
  const memory = start < 0 ? "" : system.slice(start + 2, end);
  const instructions = system.split("\n").filter((line) => line.startsWith("--- instructions: ") && line.endsWith(" ---"));
  return <div className="space-y-5 p-5 text-[13px]">
    <section>
      <h3 className="mb-1 font-semibold">Session instructions</h3>
      {!prompt ? <p role="status">The opening prompt is missing from this log.</p> : <>
        <Entry label="System prompt" detail={`Event ${prompt.seq} · ${instructions.length} instruction headings`} read={() => system} />
        {instructions.map((line,i) => <p className="mt-1 break-all font-mono text-[11px] text-muted" key={i}>{safe(line.slice(18,-4))}</p>)}
        {memory ? <FrozenMemory body={memory} /> :
          <p className="my-2 text-[12px] text-muted">No separate memory heading found in the recorded prompt.</p>}
        <Entry label="Available tools" detail={String(prompt.tools.length)} read={() => JSON.stringify(prompt.tools, null, 2)} />
        <p className="mt-2 text-[12px] text-muted">Headings come from the recorded prompt. Later memory writes leave the opening text unchanged.</p>
      </>}
    </section>
    {changes.length > 0 && <section>
      <h3 className="font-semibold">Context changes</h3>
      {changes.map((text,i) => <p className="mt-1 text-[12px] text-muted" key={i}>{text}</p>)}
    </section>}
    <section>
      <h3 className="font-semibold">Input in model order</h3>
      {nodes.map((node) => {
        const [label,read] = describe(node);
        return <Entry key={node.seq} label={label} detail={`Turn ${node.key.step.turn + 1} · step ${node.key.step.step} · event ${node.seq}`} read={read} />;
      })}
      {!nodes.length && <p>No input messages were recorded.</p>}
    </section>
    <Entry label="Request record" detail={`Event ${request.seq}`} read={() => JSON.stringify(request,null,2)} />
  </div>;
}

export function RequestInspector({ control, requests, selected }: {
  control: InspectorControl; requests: readonly RequestMarker[]; selected: Seq | null;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const {state,busy,select,dismiss} = control;
  const showing = state !== null;
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (!showing || !dialog) return;
    dialog.showModal();
    return () => dialog.close();
  }, [showing]);
  const active = requests.findLast((r) => selected === null || r.seq <= selected) ?? requests[0];
  return <>
    <button type="button" className="h-[26px] rounded-full bg-surface-field px-3 text-[12px] hover:bg-surface-selected disabled:opacity-50"
      disabled={!active || busy} title={!active ? "No model request recorded" : busy ? "Available after the current request finishes" : "Inspect model input"}
      onClick={() => active && select(active.seq)}>Context</button>
    {state && <dialog ref={ref} aria-label="Model input" onCancel={dismiss}
      className="m-auto w-[92vw] max-w-[720px] overflow-hidden rounded-2xl border border-rule bg-surface-page p-0 text-body shadow-xl backdrop:bg-black/25">
      <div className="flex max-h-[90dvh] flex-col">
        <header className="flex shrink-0 items-center gap-3 border-b border-rule p-4 text-[13px]">
          <h2 className="shrink-0 font-semibold">Model input</h2>
          <select className="min-w-0 flex-1 truncate rounded-lg bg-surface-field px-2 py-1" aria-label="Model request"
            disabled={busy} value={state.seq} onChange={(e) => select(Number(e.target.value) as Seq)}>
            {requests.map((r) => <option key={r.seq} value={r.seq}>Turn {r.step.turn + 1} · step {r.step.step} · event {r.seq} · {safe(r.model)}</option>)}
          </select>
          <button type="button" onClick={dismiss} className="hover:underline">Done</button>
        </header>
        <div key={state.seq} className="slim-scroll min-h-0 overflow-auto">
          {state.view ? <ContextBody view={state.view} /> : <p role="status" className="p-5 text-[13px]">{state.error ? safe(state.error) : "Reading session history…"}</p>}
        </div>
        <p className="shrink-0 border-t border-rule px-5 py-3 text-[12px] text-muted">
          Reconstructed from the session log. Provider formatting, cache contents and delivery are unknown.
        </p>
      </div>
    </dialog>}
  </>;
}
