// Renders the chat projection (`runtime/store`'s re-export of `projection/chat.ts`'s
// `ChatItem[]`) as JSX -- the one place a `ChatItem` becomes markup (Global Constraint 17).
//
// Exhaustiveness without an `assertNever` import: Constraint 14's `ui/` row restricts this
// layer to importing `wire/`/`projection/` for TYPES only, and `wire/assertNever` is a VALUE --
// so the exhaustiveness mechanism here is Global Constraint 16(a) alone (a total, mapped-type
// record over `ChatItem["kind"]`), which is already a stronger compile-time guarantee than a
// switch's residual `default` arm: a twelfth `ChatItem` kind is a TYPE ERROR on this object
// literal, not merely an unreachable `assertNever` call.
//
// Done criterion (tui-crate-plan.md Task 11, ported): this component renders no `seq`, no
// lane/slot coordinate, and no literal "origin" label -- `OriginNote` shows the origin's own
// value (`"steer"`, `"follow_up"`, ...), which is what the reader needs, never the wire field
// name that carries it.
import type { ReactElement } from "react";

import type { AnsiLine, ChatImage, ChatItem } from "../runtime/store";
import { renderAnsi } from "../runtime/store";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import { ToolCard } from "./ToolCard";

/** An `INERT placeholder` line per image (coordinator addendum's Ruling for v1, Task 10/11
 * batch): name/dimensions only, no `<img>`, no fetch -- this client never calls `blob/get`
 * (the `Blobs` gate, Task 19). Renders nothing for a message that carries no images, so an
 * image-only message still gets SOMETHING on screen instead of an empty bubble. */
function ImagePlaceholders({ images }: { readonly images: readonly ChatImage[] }): ReactElement | null {
  if (images.length === 0) {
    return null;
  }
  return (
    <>
      {images.map((image, i) => (
        // Images have no other stable identity than their position.
        <p key={i} data-chat-image="placeholder">
          [image {image.width}x{image.height} {image.mime}]
        </p>
      ))}
    </>
  );
}

function AnsiText({ text }: { readonly text: string }): ReactElement {
  const { lines } = renderAnsi(text);
  return (
    <>
      {lines.map((line: AnsiLine, i) => (
        // Lines have no other stable identity than their position.
        <div key={i}>
          {line.segments.map((segment, j) => (
            <span
              // Segments have no other stable identity than their position.
              key={j}
              className={segment.decorations.map((d) => `ansi-${d}`).join(" ")}
              style={{
                color: segment.fg ? `rgb(${segment.fg})` : undefined,
                backgroundColor: segment.bg ? `rgb(${segment.bg})` : undefined,
              }}
            >
              {segment.text}
            </span>
          ))}
        </div>
      ))}
    </>
  );
}

function causeText(cause: ShadowCause): string {
  switch (cause.cause) {
    case "pruning":
      return `${cause.nodes_pruned} node(s) pruned`;
    case "summary":
      return `summarized by ${cause.model} (${cause.tokens_before} -> ${cause.tokens_after} tokens)`;
    case "oversized_output":
      return `output evicted (${cause.bytes} bytes, ${cause.tokens} tokens) -- saved to ${cause.path}`;
    default:
      return "unknown cause";
  }
}

type Renderers = { readonly [K in ChatItem["kind"]]: (item: Extract<ChatItem, { kind: K }>) => ReactElement };

const RENDER: Renderers = {
  user: (item) => (
    <div role="listitem" data-chat-kind="user" data-echo={item.echo}>
      <strong>you</strong> <AnsiText text={item.text} />
      {item.echo === "pending" ? <span aria-hidden="true"> …</span> : null}
      {item.echo === "failed" ? <span role="alert"> (not delivered)</span> : null}
      <ImagePlaceholders images={item.images} />
    </div>
  ),
  origin_note: (item) => (
    <div role="listitem" data-chat-kind="origin_note">
      <em>[{item.origin}]</em> <AnsiText text={item.text} />
      <ImagePlaceholders images={item.images} />
    </div>
  ),
  assistant: (item) => (
    <div role="listitem" data-chat-kind="assistant">
      {item.thinking.length > 0 ? (
        <p>
          <em>{item.thinking}</em>
        </p>
      ) : null}
      <AnsiText text={item.text} />
      <ImagePlaceholders images={item.images} />
    </div>
  ),
  streaming: (item) => (
    <div role="listitem" data-chat-kind="streaming" aria-busy="true">
      {item.thinking.length > 0 ? (
        <p>
          <em>{item.thinking}</em>
        </p>
      ) : null}
      {item.text.length > 0 ? <AnsiText text={item.text} /> : <span aria-hidden="true">…</span>}
    </div>
  ),
  tool: (item) => (
    <div role="listitem">
      <ToolCard card={item.card} />
    </div>
  ),
  session_start: (item) => (
    <div role="listitem" data-chat-kind="session_start">
      session started · {item.tools} tools
    </div>
  ),
  compacted: (item) => (
    <div role="listitem" data-chat-kind="compacted">
      context compacted ({causeText(item.cause)})
    </div>
  ),
  turn_note: (item) => (
    <div role="listitem" data-chat-kind="turn_note">
      turn ended: {item.reason}
    </div>
  ),
  notice: (item) => (
    <div role="listitem" data-chat-kind="notice">
      {item.text}
    </div>
  ),
  warning: (item) => (
    <div role="listitem" data-chat-kind="warning">
      <span role="alert">{item.text}</span>
    </div>
  ),
  error: (item) => (
    <div role="listitem" data-chat-kind="error">
      <span role="alert">{item.error.message}</span>
    </div>
  ),
};

export interface TranscriptProps {
  readonly items: readonly ChatItem[];
}

export function Transcript({ items }: TranscriptProps): ReactElement {
  return (
    <section aria-label="transcript" role="list">
      {items.map((item, index) => {
        // The cast narrows `RENDER`'s per-key handler back to the general shape TypeScript can
        // call with a runtime-computed key -- `RENDER` itself stays a real mapped type (Global
        // Constraint 16(a)), so a missing/extra key is still a compile error on the object
        // literal above; only the CALL SITE needs this widening.
        const render = RENDER[item.kind] as (i: ChatItem) => ReactElement;
        // Chat items have no stable id of their own (a tool card resolving in place keeps its
        // POSITION, not a generated key).
        return <div key={index}>{render(item)}</div>;
      })}
    </section>
  );
}
