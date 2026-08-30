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
import { escapedNoticeFor, renderAnsi, sanitize, turnNoteText } from "../runtime/store";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import { ToolCard } from "./ToolCard";

/** Task 12 (spec §7.3): assistant/user message text is `prose` -- S1/S3(-ZWJ) still apply (a
 * bidi override or a covert zero-width channel is exactly as much a lie in a chat message as in
 * a tool argument), but S4/S5 do not (`\r`/ESC stay untouched for `renderAnsi` below to own, and
 * ordinary non-ASCII prose is the expected case, not a warning -- see `sanitize.ts`'s own header
 * doc for why competing with `renderAnsi` for the same bytes would be actively wrong here). The
 * sanitizer runs FIRST, so `renderAnsi`'s CSI/color parsing sees the same bytes it always did;
 * escaping a bidi/zero-width codepoint never forms or breaks a `\x1b[...m` sequence, since
 * neither is a character an SGR grammar consumes. */
function ProseText({ text }: { readonly text: string }): ReactElement {
  const { text: safe, flags } = sanitize(text, "prose");
  const notice = escapedNoticeFor(flags);
  return (
    <>
      <AnsiText text={safe} />
      {notice !== null ? (
        <p role="note" data-sanitize-flag="escaped">
          {notice}
        </p>
      ) : null}
    </>
  );
}

/** Per-`data-chat-kind` colour/weight -- a thin left gutter rule, the transcript's own quiet
 * rhythm (one of the three signature candidates the brief named; NOT chosen as THE signature --
 * see `index.css`'s own doc on why the ember mark won instead -- but still worth a deliberate,
 * disciplined treatment: a reader scanning a long transcript should be able to tell "who said
 * this" from the left edge alone, without reading the row). Colours drawn from the same forge
 * neutrals as everything else -- no new hues invented here, only weight and the ember/status
 * accents already established. */
const ROW_GUTTER: { readonly [K in ChatItem["kind"]]: string } = {
  user: "border-forge-500",
  origin_note: "border-forge-600",
  assistant: "border-forge-400",
  streaming: "border-ember",
  tool: "border-transparent",
  session_start: "border-transparent",
  compacted: "border-forge-600",
  turn_note: "border-forge-600",
  notice: "border-forge-600",
  warning: "border-status-amber",
  error: "border-status-red",
};

/** What `Transcript` needs to decide, per image, whether to render a real `<img>` or the
 * inert placeholder (gui.md §8 item 7, batch G2, extending Task 10/11's original placeholder-only
 * version): `served` is `blobsServed(state.connected)`, computed ONCE by `ui/App.tsx` (Constraint
 * 14: this component never imports `Connected`/`Capabilities` itself, mirroring `canStopButton`'s
 * own precomputed-boolean precedent); `getObjectUrl` reads `state.blobObjectUrls` -- a plain
 * `Map.get`, so this component still performs no IO and fetches nothing itself (Global
 * Constraint 20 stays true one layer up: the fetch already happened, or is in flight, before this
 * ever renders). */
export interface ImageRenderContext {
  readonly served: boolean;
  readonly getObjectUrl: (hash: BlobHash) => string | undefined;
}

/** One image: a real, sized `<img>` once `Blobs` is served AND its bytes have actually resolved
 * (`getObjectUrl` returns something) -- `width`/`height` attributes are set from the RECORDED
 * dimensions (never the image's own natural size, which the browser does not know before the
 * bytes arrive) specifically so the layout does not shift the instant they do (gui.md §8 item 6's
 * own reason for carrying them on the wire at all). Every other case -- unserved, or served but
 * still in flight / failed -- keeps Task 10/11's original inert placeholder line: name/dimensions
 * only, no `<img>`, and (unserved only) no fetch was ever attempted for it in the first place. */
function ChatImages({ images, context }: { readonly images: readonly ChatImage[]; readonly context: ImageRenderContext }): ReactElement | null {
  if (images.length === 0) {
    return null;
  }
  return (
    <>
      {images.map((image, i) => {
        const objectUrl = context.served ? context.getObjectUrl(image.hash) : undefined;
        if (objectUrl !== undefined) {
          return (
            // Images have no other stable identity than their position.
            <img
              key={i}
              data-chat-image="served"
              src={objectUrl}
              width={image.width}
              height={image.height}
              alt={`${image.mime} image, ${image.width}x${image.height}`}
              className="mt-1.5 max-w-xs rounded-sm border border-forge-600"
            />
          );
        }
        return (
          <p key={i} data-chat-image="placeholder" className="mt-1 font-mono text-xs text-forge-500">
            [image {image.width}x{image.height} {image.mime}]
          </p>
        );
      })}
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

/** Builds the per-item render table fresh for each `Transcript` render, closing over `context`
 * (gui.md §8 item 7, batch G2) -- the same total, mapped-type shape `RENDER` always was
 * (Global Constraint 16(a) stays intact: a twelfth `ChatItem` kind is still a compile error on
 * this object literal), just no longer a MODULE-level constant, since the three image-bearing
 * kinds now need `context` to decide `<img>` vs placeholder. Rebuilding a handful of closures
 * once per render is the same cost every other inline JSX callback in this file already pays. */
/** The one gutter/padding treatment shared by every chat-item kind -- `ROW_GUTTER[kind]`
 * supplies the accent, this supplies the shape. Centralized so a twelfth `ChatItem` kind still
 * only needs a `ROW_GUTTER` entry (a compile error otherwise), never a second className to
 * remember here. */
function rowClass(kind: ChatItem["kind"]): string {
  return `border-l-2 py-1 pl-3 text-sm leading-relaxed ${ROW_GUTTER[kind]}`;
}

function buildRenderers(context: ImageRenderContext): Renderers {
  return {
    user: (item) => (
      <div role="listitem" data-chat-kind="user" data-echo={item.echo} className={rowClass("user") + " text-forge-100"}>
        <strong className="text-forge-300">you</strong> <ProseText text={item.text} />
        {item.echo === "pending" ? <span aria-hidden="true"> …</span> : null}
        {item.echo === "failed" ? (
          <span role="alert" className="text-status-red">
            {" "}
            (not delivered)
          </span>
        ) : null}
        <ChatImages images={item.images} context={context} />
      </div>
    ),
    origin_note: (item) => (
      <div role="listitem" data-chat-kind="origin_note" className={rowClass("origin_note") + " text-forge-400 italic"}>
        <em>[{item.origin}]</em> <ProseText text={item.text} />
        <ChatImages images={item.images} context={context} />
      </div>
    ),
    assistant: (item) => (
      <div role="listitem" data-chat-kind="assistant" className={rowClass("assistant") + " text-forge-100"}>
        {item.thinking.length > 0 ? (
          <p className="text-forge-400">
            <em>
              <ProseText text={item.thinking} />
            </em>
          </p>
        ) : null}
        <ProseText text={item.text} />
        <ChatImages images={item.images} context={context} />
      </div>
    ),
    streaming: (item) => (
      <div role="listitem" data-chat-kind="streaming" aria-busy="true" className={rowClass("streaming") + " text-forge-100"}>
        {item.thinking.length > 0 ? (
          <p className="text-forge-400">
            <em>
              <ProseText text={item.thinking} />
            </em>
          </p>
        ) : null}
        {item.text.length > 0 ? <ProseText text={item.text} /> : <span aria-hidden="true" className="ember-dot" />}
      </div>
    ),
    tool: (item) => (
      <div role="listitem" className="py-1">
        <ToolCard card={item.card} />
      </div>
    ),
    session_start: (item) => (
      <div role="listitem" data-chat-kind="session_start" className={rowClass("session_start") + " text-forge-500"}>
        session started · {item.tools} tools
      </div>
    ),
    compacted: (item) => (
      // `strict` (Task 12): `causeText` embeds a server-authored model name or filesystem path
      // for two of its three causes.
      <div role="listitem" data-chat-kind="compacted" className={rowClass("compacted") + " text-forge-500"}>
        context compacted ({sanitize(causeText(item.cause), "strict").text})
      </div>
    ),
    turn_note: (item) => (
      <div role="listitem" data-chat-kind="turn_note" data-turn-end-reason={item.reason} className={rowClass("turn_note") + " text-forge-500"}>
        {turnNoteText(item.reason)}
      </div>
    ),
    notice: (item) => (
      <div role="listitem" data-chat-kind="notice" className={rowClass("notice") + " text-forge-400"}>
        {sanitize(item.text, "strict").text}
      </div>
    ),
    warning: (item) => (
      // `strict` (Task 12): every one of these strings originates from a journal event's own
      // server-authored `error`/`detail` field -- "every error message" is one of Task 12's own
      // named `strict` surfaces, verbatim.
      <div role="listitem" data-chat-kind="warning" className={rowClass("warning")}>
        <span role="alert" className="text-status-amber">
          {sanitize(item.text, "strict").text}
        </span>
      </div>
    ),
    error: (item) => (
      <div role="listitem" data-chat-kind="error" className={rowClass("error")}>
        <span role="alert" className="text-status-red">
          {sanitize(item.error.message, "strict").text}
        </span>
      </div>
    ),
  };
}

export interface TranscriptProps {
  readonly items: readonly ChatItem[];
  /** gui.md §8 item 7 (batch G2): `ui/App.tsx` precomputes this from `state.connected`/
   * `state.blobObjectUrls` (Constraint 14: this component never imports `Connected`/
   * `Capabilities`/wire types beyond `BlobHash` itself). */
  readonly imageContext: ImageRenderContext;
}

export function Transcript({ items, imageContext }: TranscriptProps): ReactElement {
  const renderTable = buildRenderers(imageContext);
  return (
    <section aria-label="transcript" role="list" className="forge-scroll flex-1 space-y-1.5 overflow-y-auto bg-forge-950 px-4 py-3">
      {items.map((item, index) => {
        // The cast narrows `renderTable`'s per-key handler back to the general shape TypeScript
        // can call with a runtime-computed key -- `renderTable` itself stays a real mapped type
        // (Global Constraint 16(a)), so a missing/extra key is still a compile error on
        // `buildRenderers`'s own object literal; only the CALL SITE needs this widening.
        const render = renderTable[item.kind] as (i: ChatItem) => ReactElement;
        // Chat items have no stable id of their own (a tool card resolving in place keeps its
        // POSITION, not a generated key).
        return <div key={index}>{render(item)}</div>;
      })}
    </section>
  );
}
