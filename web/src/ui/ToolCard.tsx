// One tool-call card (spec §5 (v2)): `…` while running, resolved in place once its
// `ToolResult` lands. Pure presentation over `projection/chat.ts`'s `ToolCard` -- no wire types,
// no IO (Global Constraint 17: components never decode a frame or hold transcript state of
// their own).
import type { ReactElement } from "react";

import type { ToolCard as ToolCardModel } from "../runtime/store";

const MARK: Record<ToolCardModel["state"]["kind"], string> = {
  running: "⠋",
  ok: "✓",
  failed: "✗",
  skipped: "⊘",
};

export interface ToolCardProps {
  readonly card: ToolCardModel;
}

export function ToolCard({ card }: ToolCardProps): ReactElement {
  const { state } = card;
  return (
    <div role="status" data-chat-kind="tool" data-tool-state={state.kind} data-tool-name={card.name}>
      <span aria-hidden="true">{MARK[state.kind]}</span> <strong>{card.name}</strong>
      {card.summary.length > 0 ? <span>: {card.summary}</span> : null}
      {state.kind === "ok" ? (
        <pre>{state.preview.join("\n")}</pre>
      ) : state.kind === "failed" ? (
        <p>{state.message}</p>
      ) : state.kind === "skipped" ? (
        <p>
          skipped ({state.reason}): {state.message}
        </p>
      ) : null}
    </div>
  );
}
