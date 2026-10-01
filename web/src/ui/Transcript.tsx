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
// Done criterion (tui-crate-plan.md Task 11, ported), AMENDED by U3: this component renders no
// lane/slot coordinate and no literal "origin" label -- `OriginNote` shows the origin's own
// value (`"steer"`, `"follow_up"`, ...), which is what the reader needs, never the wire field
// name that carries it. The `seq` half of that criterion is deliberately lifted
// (docs/plans/ui-product-pass.md §Signature item 1): the seq rail exists precisely BECAUSE this
// client's transcript is an event log, and the number is now the thing that says so. It is
// still never prose -- it is a `data-seq` attribute and a hover figure in the rail's own gutter,
// outside every `[data-chat-kind]` element, so no reader (and no `innerText` assertion) meets a
// bare integer in the middle of a sentence.
//
// Visual language (docs/plans/ui-product-pass.md, "The Ledger and the Forge"): a centered ~700px
// column hanging off THE SEQ RAIL -- a spine at the column's left edge where every item is a
// tick at its own journal coordinate, the in-flight tick alone carrying `data-live="true"` and
// the rail's 2 s heat glow. Heat is rationed to that tick and to a running tool card; steel carries
// the rail itself, its figures and every idle affordance (`web/src/ui/README.md`'s heat/steel
// rule, binding). User turns are right-aligned raised cards; agent prose rides `--font-body`
// with `text-align: var(--prose-align)`; thinking is a mono eyebrow over a muted preview;
// system/meta rows are quiet mono micro-lines; a compaction is the strata band. Semantic
// utilities only -- no raw hex, no forge/ember legacy classes (see `web/src/ui/README.md`).
import type { ReactElement, Ref } from "react";
import { useCallback, useLayoutEffect, useRef, useState } from "react";

import type { AnsiLine, ChatImage, ChatItem, DiffFetchState } from "../runtime/store";
import { escapedNoticeFor, renderAnsi, sanitize, turnNoteText } from "../runtime/store";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookOutcome } from "../wire/generated/HookOutcome";
import type { McpStatus } from "../wire/generated/McpStatus";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { Seq } from "../wire/generated/Seq";
import type { SessionId } from "../wire/generated/SessionId";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import type { TurnId } from "../wire/generated/TurnId";
import { DiffPanel } from "./DiffPanel";
import { Markdown } from "./Markdown";
import { followDecision, isNearBottom, shouldShowJumpToLatest, transcriptContentSignal } from "./scrollFollow";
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

/** Markdown rendering (web-client.md §11.2, reopened 2026-08-30) is ASSISTANT-ONLY: this is the
 * one caller of `Markdown.tsx`, used for `assistant`/`streaming` text and (`ThinkingBlock` below)
 * the thinking preview -- never for `user`/`origin_note`, which keep the plain `ProseText` above
 * verbatim, on purpose ("what you typed is what you see" -- `Markdown.tsx`'s own header doc).
 *
 * ANSI/markdown routing: `sanitize`'s `prose` profile leaves `ESC` (U+001B) untouched (this
 * file's own `ProseText` doc, and `sanitize.ts`'s header doc on why -- `renderAnsi` owns `ESC`
 * downstream). If the sanitized text still contains one, this renders through the EXISTING,
 * already-tested `AnsiText`/`renderAnsi` path, completely unchanged -- markdown parsing never
 * touches ANSI-bearing text. Only when no `ESC` survives does this reach for `Markdown`. This is
 * a deliberate either/or, not a best-effort fallback: `ansi.ts`'s header doc already establishes
 * that "provider text" is one of the two things `anser` exists for, and a real color/cursor
 * escape sequence is far likelier to look like line noise inside a markdown fence than to BE
 * intentional GFM syntax -- so the two parsers are kept off the same text rather than composed. */
function AssistantProseText({ text }: { readonly text: string }): ReactElement {
  const { text: safe, flags } = sanitize(text, "prose");
  const notice = escapedNoticeFor(flags);
  const hasAnsiEscape = safe.includes("\u001b");
  return (
    <>
      {hasAnsiEscape ? <AnsiText text={safe} /> : <Markdown text={safe} />}
      {notice !== null ? (
        <p role="note" data-sanitize-flag="escaped">
          {notice}
        </p>
      ) : null}
    </>
  );
}

/** The tiny mono eyebrow over user/origin cards and thinking blocks -- the redesign's one
 * micro-label treatment (plan §Design grammar: `--font-label`, uppercase, tracked). */
const EYEBROW = "font-label text-[11px] tracking-[0.05em] uppercase text-muted";

/** Agent prose (assistant + streaming): body face, start-aligned under "iron at night" (dark),
 * justified under "workbench daylight" (light) -- the `--prose-align` token carries the
 * difference (ui-product-pass.md's palette table names the two identities). */
const PROSE = "font-body text-[15px] leading-[1.7] text-body [text-align:var(--prose-align)]";

/** Quiet mono meta rows (session_start / turn_note / mcp): system facts, not speech -- tabular
 * figures (`tnum`, the named utility U1 added for exactly this) so counts read as figures. */
const META = "font-label text-[12px] text-muted tnum";

/** The strata band's own sentence -- NOT `META`. A compaction row is a signature element, not a
 * quiet fact: it sits on the pleated `--surface-well` band, where muted ink would fall under
 * 4.5:1 in both themes, and what it says (how many outputs went, which model summarized them,
 * the token delta) is the one line a reader scrolling back actually needs. Body ink, mono face,
 * tabular figures. */
const STRATA_TEXT = "font-label text-[12px] text-body tnum";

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
              className="mt-1.5 max-w-xs rounded-chip border border-rule"
            />
          );
        }
        return (
          <p key={i} data-chat-image="placeholder" className="mt-1 font-label text-xs text-muted">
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

/** What `Transcript` needs to decide, per `workspace_snapshotted` item, whether a diff has been
 * requested and what to do about a click (Task 12, diffs.md §6.1 item 3) -- the same
 * precomputed-context shape `ImageRenderContext` above already established: `DiffPanel.tsx`
 * itself holds no session id and reads no store (Global Constraint 14), so `ui/App.tsx` (the one
 * place that reads `AppState.diffs`/the active session id directly) resolves both into this
 * narrow interface before `Transcript` ever renders a row. `diffFor` returns `undefined` for a
 * turn nothing has ever fetched (`runtime/diffs.ts`'s own idle state, "absence not a fourth enum
 * member") -- including, harmlessly, when no session is active at all. */
export interface DiffRenderContext {
  readonly diffFor: (turn: TurnId) => DiffFetchState | undefined;
  readonly onFetchDiff: (turn: TurnId) => void;
}

/** Exported (compaction-plan.md Task 12) for the same reason `DiffPanel.tsx`'s own pure text
 * helpers are: no DOM at layer 1 (`vitest.config.ts`'s `environment: "node"` ruling), so the
 * honesty-at-field-granularity rule ("the `compacted` row shows the token delta for `Summary`
 * and no delta for `Pruning`") is asserted directly against this function's OWN output rather
 * than against rendered markup no test in this codebase can produce.
 *
 * Human wording, no log jargon (defect fix, 2026-09-02): a person reading the transcript never
 * sees "node(s)" or "shadow" -- those are this crate's own vocabulary for what the EVENT is, not
 * words a reader of the chat ever typed or would recognize. `pruning` names what happened to the
 * reader's own tool outputs; `summary` names the model and, when both token counts are on the
 * wire (today they always are -- `ShadowCause.summary`'s `tokens_before`/`tokens_after` are
 * plain numbers, never optional -- but the check below is written honestly rather than assumed,
 * so a future optional pair degrades to the no-delta sentence instead of printing `undefined`),
 * the before -> after delta, grouped with thousands separators to read at a glance. Mirrors
 * `crates/tui/src/render.rs`'s `shadow_cause_detail` VERBATIM (same rule in both clients, so
 * they say the exact same thing) -- `oversized_output` is untouched: the pre-existing,
 * unrelated mid-turn eviction cause never carried this jargon in the first place. */
export function causeText(cause: ShadowCause): string {
  switch (cause.cause) {
    case "pruning":
      return `${cause.nodes_pruned} tool output${cause.nodes_pruned === 1 ? "" : "s"} trimmed`;
    case "summary": {
      const bothCountsPresent = typeof cause.tokens_before === "number" && typeof cause.tokens_after === "number";
      if (!bothCountsPresent) {
        return `summarized by ${cause.model}`;
      }
      const before = cause.tokens_before.toLocaleString("en-US");
      const after = cause.tokens_after.toLocaleString("en-US");
      return `summarized by ${cause.model} (${before} → ${after} tokens)`;
    }
    case "oversized_output":
      return `output evicted (${cause.bytes} bytes, ${cause.tokens} tokens) -- saved to ${cause.path}`;
    default:
      return "unknown cause";
  }
}

/** `McpStatus` -> the status sentence an `mcp_server_observed` row shows, mirroring mcp.md
 * §5.3's table (the `mcp_search` tool result's own footer line) minus its leading `<name>: ` --
 * the row this feeds already renders the server's own configured name as a separate field
 * (`buildRenderers`'s `mcp_server_observed` arm), so repeating it inline would say the same fact
 * twice. `crates/mcp` never builds this exact string itself (§5.3's table describes a MODEL-
 * VISIBLE tool result body, a completely different surface); this is the chat transcript's own
 * rendering of the identical `McpStatus`, in the same words, so a reader who has seen one surface
 * recognizes the other. Mirrors `causeText`'s own doc shape immediately above -- a pure,
 * exported, DOM-free mapping over a closed wire enum, tested the same way (`Transcript.test.ts`).
 * No `assertNever` (this file's own header doc: `ui/` may import `wire/generated/*` for TYPES
 * only, and `wire/assertNever` is a VALUE) -- a `default` arm is the honest substitute here, the
 * same shape `causeText`'s own `default` arm immediately above already uses for the identical
 * reason. */
export function mcpStatusText(status: McpStatus): string {
  switch (status.status) {
    case "ready":
      return `ready (${status.tools} tools) — ${status.server_name} ${status.server_version}`;
    case "not_configured":
      return "no MCP servers are configured — see .mcp.json";
    case "disabled":
      return `disabled — ${status.reason}`;
    case "not_approved":
      return "not approved — call it to review and approve this server's definition";
    case "unreachable":
      return `unreachable — ${status.detail}`;
    case "handshake_failed":
      return `handshake failed — ${status.detail}`;
    case "unsupported_transport":
      return `unsupported transport — ${status.detail}`;
    case "protocol_error":
      return `protocol error — ${status.detail}`;
    case "timeout":
      return `timed out at ${status.stage}`;
    default:
      return "unknown status";
  }
}

/** The `mcp_server_observed` row's second line (mcp.md §2.7's re-ask evidence,
 * `projection/chat.ts`'s `definitionChanged`): named plainly, and naming what the server
 * currently advertises when there is anything to name, so a person deciding whether to re-approve
 * sees what they would be approving right beside the fact that prompts the question -- the same
 * "review surface" `ChatItem`'s own doc on this kind promises. `toolNames` is empty for every
 * non-`Ready` status (`JournalEvent::McpServerObserved`'s own doc: "Empty for every non-`Ready`
 * status"), so the parenthetical is omitted rather than printed as an empty `()`. */
export function mcpDefinitionChangedText(toolNames: readonly string[]): string {
  const suffix = toolNames.length > 0 ? ` (now advertises: ${toolNames.join(", ")})` : "";
  return `definition changed since it was approved${suffix}`;
}

/** `HookOutcome` -> what the handler's process actually did (hooks.md §6.3, §7.1), mirroring
 * `causeText`/`mcpStatusText`'s own shape immediately above: a pure, exported, DOM-free mapping
 * over a closed wire enum, tested the same way (`Transcript.test.ts`). No `assertNever` for the
 * same reason `mcpStatusText`'s own doc gives (this file's header doc: `ui/` may import
 * `wire/generated/*` for TYPES only, and `wire/assertNever` is a VALUE) -- a `default` arm is the
 * honest substitute. */
export function hookOutcomeText(outcome: HookOutcome): string {
  switch (outcome.outcome) {
    case "exited":
      return `exited ${outcome.code}`;
    case "missing_binary":
      return "binary not found";
    case "spawn_failed":
      return "failed to spawn";
    case "timed_out":
      return "timed out";
    case "detached":
      return "detached";
    default:
      return "unknown outcome";
  }
}

/** `HookDecision` -> what the harness took from a hook's answer (hooks.md §4.3, §5.3, §7.1) --
 * the fold's OWN vocabulary (`Deny > Ask > Allow`, Global Constraint 9's "no `ToAllow` variant"),
 * rendered plainly. Same shape as `hookOutcomeText` immediately above. */
export function hookDecisionText(decision: HookDecision): string {
  switch (decision) {
    case "no_opinion":
      return "no opinion";
    case "ask":
      return "asked for approval";
    case "deny":
      return "denied";
    case "context":
      return "added context";
    case "halt":
      return "halted the session";
    case "unparseable":
      return "unparseable answer";
    default:
      return "unknown decision";
  }
}

/** The `hook_settled` row's first line, `<handler>: <outcome sentence>` (hooks.md §7.3): composes
 * `hookOutcomeText`/`hookDecisionText` above rather than collapsing them into one switch, so
 * varying EITHER `HookOutcome` or `HookDecision` alone still changes the rendered sentence --
 * which is exactly the "every outcome and every decision projects to a distinct item" property
 * `Transcript.test.ts` asserts. */
export function hookOutcomeSentence(outcome: HookOutcome, decision: HookDecision): string {
  return `${hookOutcomeText(outcome)} — ${hookDecisionText(decision)}`;
}

/** The `hook_settled` row's second line (hooks.md §7.3, §6.3): `reason` is `HookSettled`'s own
 * `stderr_summary`, carried through the projection unconditionally
 * (`projection/chat.ts`'s `hook_settled` `ChatItem` doc) -- this function only decides what to
 * SAY when it is empty, honestly ("no reason given" rather than a blank line a reader could
 * mistake for a rendering bug), never whether to render at all (that is `buildRenderers`' own
 * `decision === "deny" || decision === "ask"` check, mirroring `mcp_server_observed`'s
 * `definitionChanged` gate immediately above it). */
export function hookReasonText(reason: string): string {
  const trimmed = reason.trim();
  return trimmed.length > 0 ? trimmed : "no reason given";
}

/** `PermissionMode` -> its label (permission-modes-plan.md Task 5/8, Global Constraint 22): a
 * total, mapped-type record over the three-arm wire enum, so a fourth `PermissionMode` arm is a
 * TYPE ERROR here, not a silently-wrong sentence -- the same compile-time guarantee `Renderers`
 * itself uses for `ChatItem["kind"]`, applied to a narrower closed set nested inside one row.
 * `ui/ModeChip.tsx` (permission-modes-plan.md Task 9) is a SEPARATE total record over the same
 * enum for its own three-label set (`ask`/`plan`/`plan · next turn`) -- this one is the
 * transcript row's own two-word vocabulary, not shared, because Constraint 22 asks for a fixed
 * closed set at EACH review surface, not one string reused across two different UI affordances. */
const PERMISSION_MODE_LABEL: { readonly [K in PermissionMode]: string } = {
  ask: "ask",
  plan: "plan",
  auto: "auto",
};

/** The `permission_mode_changed` row's text (permission-modes.md §5.3's own worked example:
 * "permission mode · ask → plan"). `pending` appends the affordance spec §7.1 requires: the mode
 * was set while a turn was open, so `to` is not in force yet -- it takes effect at the next turn
 * (`projection/chat.ts`'s own `pending` doc). Exported and tested the same way
 * `mcpStatusText`/`hookOutcomeSentence` are, immediately above. */
export function permissionModeChangedText(from: PermissionMode, to: PermissionMode, pending: boolean): string {
  const suffix = pending ? " (next turn)" : "";
  return `permission mode · ${PERMISSION_MODE_LABEL[from]} → ${PERMISSION_MODE_LABEL[to]}${suffix}`;
}

/** Pulls `name` out of a `<skill name="…" …>` wrapper's opening tag (skills.md §5.3) --
 * `crates/tui/src/render.rs::skill_name_from_wrapper`, ported. `null` for anything else (the
 * catalog message, §4.3's `<available_skills>`, carries no such wrapper; so does a malformed
 * one) -- callers treat that as "not a named body," never guess at one. */
function skillNameFromWrapper(text: string): string | null {
  const prefix = '<skill name="';
  if (!text.startsWith(prefix)) {
    return null;
  }
  const rest = text.slice(prefix.length);
  const end = rest.indexOf('"');
  return end === -1 ? null : rest.slice(0, end);
}

/** A byte count as `"N.N KB"` (skills.md §10.1's own `2.1 KB` example) -- one decimal place,
 * binary kilobytes (1024), `crates/tui/src/render.rs::format_kb` ported. The BYTE length, not
 * `string.length` (UTF-16 code units) -- `TextEncoder` is what makes this match the Rust source's
 * own `text.len()` (UTF-8 bytes) for any non-ASCII skill body. */
function formatKb(bytes: number): string {
  return `${(bytes / 1024).toFixed(1)} KB`;
}

/** The collapsed header for a `UserOrigin::Skill` origin note (skills.md §10.1, skills-plan.md
 * Task 16): `skill: <name> (<size>)` for one expanded body -- the name pulled off the wrapper --
 * or `skill catalog (<size>)` for the one `<available_skills>` message §4.3 renders (no wrapper).
 * `crates/tui/src/render.rs::skill_note_label`, ported verbatim; `text` is the message's FULL
 * content either way, so this is a summary line, never a truncation of anything discarded. */
export function skillNoteLabel(text: string): string {
  const size = formatKb(new TextEncoder().encode(text).length);
  const name = skillNameFromWrapper(text);
  return name !== null ? `skill: ${name} (${size})` : `skill catalog (${size})`;
}

/** A `UserOrigin::Skill` origin note (skills.md §10.1, §10.2, skills-plan.md Task 16): renders
 * COLLAPSED by default -- `▸ skill: <name> (<size>)` -- with the full, SANITIZED body reachable
 * by a click, `data-origin="skill"` naming the kind for a test. The TUI's own `OriginNote` arm
 * (`crates/tui/src/render.rs`) collapses identically but has no expand affordance at all (a
 * terminal has no click); this is the web-only enhancement web-client.md §7.3/skills.md §10.2
 * both anticipate -- a catalog or an expanded body can run to hundreds of tokens, so showing it
 * unconditionally would bury the transcript, but a GUI can offer to show it on demand where a
 * TUI cannot. The body reuses `ProseText` (the same sanitizer profile every other user-authored
 * transcript surface gets, `"prose"`) -- skill bodies are untrusted repository-controlled input
 * reaching a render surface (skills.md §10.2's own words), so S1/S3(-ZWJ) apply exactly as they
 * do to a typed message; `dangerouslySetInnerHTML` is never reached (Global Constraint 22). */
function SkillOriginNote({
  text,
  images,
  context,
}: {
  readonly text: string;
  readonly images: readonly ChatImage[];
  readonly context: ImageRenderContext;
}): ReactElement {
  const [expanded, setExpanded] = useState(false);
  const label = skillNoteLabel(text);
  return (
    <div role="listitem" data-chat-kind="origin_note" data-origin="skill" className="flex flex-col items-end gap-1">
      <button
        type="button"
        onClick={() => setExpanded((prev) => !prev)}
        aria-expanded={expanded}
        aria-label={`toggle ${label}`}
        className={`${EYEBROW} cursor-pointer rounded-chip hover:text-body`}
      >
        {/* Steel, not heat: an expand/collapse control is an idle affordance -- "where/what",
            the exact half of the rule `--steel` owns (`web/src/ui/README.md`). The focus ring is
            the global `:focus-visible` outline in `index.css`; nothing here suppresses it. */}
        <span aria-hidden="true" className="text-steel">
          {expanded ? "▾" : "▸"}
        </span>{" "}
        {label}
      </button>
      {expanded ? (
        <div className="max-w-[76%] rounded-card border border-rule bg-surface-card px-4 py-2.5 text-[14px] leading-[1.6] text-muted italic">
          <ProseText text={text} />
          <ChatImages images={images} context={context} />
        </div>
      ) : null}
    </div>
  );
}

/** The thinking block shared by `assistant` and `streaming`: a mono `⌄ thought` eyebrow over a
 * muted, smaller preview.
 *
 * U3 asks for `⌄ thought for Ns` and this still renders `⌄ thought`, unchanged, for the reason
 * the pre-U1 comment here already gave: NOTHING on the wire carries a thinking duration.
 * `ChatItem`'s `assistant`/`streaming` variants hold `thinking` text and nothing else, and there
 * is no per-block timestamp pair to subtract (unlike a tool card's, which has a real
 * `ToolCallDispatched` -> `ToolResult` anchor). Printing a figure here would mean timing the
 * client's own render, which is not what the label would be claiming. Same rule as
 * `ToolCard.exitCode`: the label degrades to what is true rather than inventing the segment. */
function ThinkingBlock({ text }: { readonly text: string }): ReactElement {
  return (
    <div className="flex flex-col gap-1">
      <span className={EYEBROW} aria-hidden="true">
        ⌄ thought
      </span>
      <div className="text-[13px] leading-[1.7] text-muted">
        <AssistantProseText text={text} />
      </div>
    </div>
  );
}

type Renderers = { readonly [K in ChatItem["kind"]]: (item: Extract<ChatItem, { kind: K }>) => ReactElement };

/** Builds the per-item render table fresh for each `Transcript` render, closing over `context`
 * (gui.md §8 item 7, batch G2) -- the same total, mapped-type shape `RENDER` always was
 * (Global Constraint 16(a) stays intact: a twelfth `ChatItem` kind is still a compile error on
 * this object literal), just no longer a MODULE-level constant, since the three image-bearing
 * kinds now need `context` to decide `<img>` vs placeholder. Rebuilding a handful of closures
 * once per render is the same cost every other inline JSX callback in this file already pays.
 *
 * (The forge-era uniform left-gutter rule -- `ROW_GUTTER`/`rowClass` -- is gone with the
 * redesign: "who said this" now reads from the row's own shape, per the mockups: user turns sit
 * right as cards, agent prose sits left full-width, meta rows are quiet mono lines. Kind
 * exhaustiveness never depended on it; this mapped type is the compile-time guarantee.)
 *
 * `diffContext` (Task 12) is the same shape one field over: `workspace_snapshotted` is the only
 * kind that needs it, mirroring how the three image-bearing kinds are the only ones that need
 * `context`. `onWatch` (subagents-plan.md Task 10, subagents.md §10.1 item 3) is narrower still:
 * only `tool` needs it, and unlike the two contexts above it is a bare callback, not a lookup --
 * `ui/App.tsx` already has one shape of it (`ui/Sidebar.tsx`'s own `onSwitch`, both wired to the
 * identical `switch_session` `AppEvent`), so this is that same function passed one layer deeper
 * rather than a new context object invented for a single field. */
function buildRenderers(context: ImageRenderContext, diffContext: DiffRenderContext, onWatch: (session: SessionId) => void): Renderers {
  return {
    user: (item) => (
      <div role="listitem" data-chat-kind="user" data-echo={item.echo} className="flex flex-col items-end gap-1">
        <span className={EYEBROW}>you</span>
        <div className="max-w-[76%] rounded-card border border-rule bg-surface-card px-4 py-2.5 text-[15px] leading-[1.6] text-body">
          <ProseText text={item.text} />
          {item.echo === "pending" ? <span aria-hidden="true"> …</span> : null}
          {item.echo === "failed" ? (
            <span role="alert" className="text-bad">
              {" "}
              (not delivered)
            </span>
          ) : null}
          <ChatImages images={item.images} context={context} />
        </div>
      </div>
    ),
    origin_note: (item) =>
      // skills.md §10.1/§10.2 (skills-plan.md Task 16): `UserOrigin::Skill` renders collapsed,
      // through its own component -- every OTHER origin (`project_instructions`/`synthetic`/
      // `follow_up`) keeps the generic always-expanded treatment below, unchanged.
      item.origin === "skill" ? (
        <SkillOriginNote text={item.text} images={item.images} context={context} />
      ) : (
        <div role="listitem" data-chat-kind="origin_note" className="flex flex-col items-end gap-1">
          <span className={EYEBROW}>{item.origin}</span>
          <div className="max-w-[76%] rounded-card border border-rule bg-surface-card px-4 py-2.5 text-[14px] leading-[1.6] text-muted italic">
            <ProseText text={item.text} />
            <ChatImages images={item.images} context={context} />
          </div>
        </div>
      ),
    assistant: (item) => (
      <div role="listitem" data-chat-kind="assistant" className="flex flex-col gap-2.5">
        {item.thinking.length > 0 ? <ThinkingBlock text={item.thinking} /> : null}
        <div className={PROSE}>
          <AssistantProseText text={item.text} />
        </div>
        <ChatImages images={item.images} context={context} />
      </div>
    ),
    streaming: (item) => (
      <div role="listitem" data-chat-kind="streaming" aria-busy="true" className="flex flex-col gap-2.5">
        {item.thinking.length > 0 ? <ThinkingBlock text={item.thinking} /> : null}
        {item.text.length > 0 ? (
          <div className={PROSE}>
            <AssistantProseText text={item.text} />
          </div>
        ) : (
          // The streaming cursor: a plain accent block, breathing via opacity only -- the
          // state-is-tint grammar has no glow and no gradient (plan §Design grammar), and
          // `prefers-reduced-motion` collapses the pulse via index.css's global rule.
          <span aria-hidden="true" className="inline-block h-[1em] w-2 animate-pulse rounded-[1px] bg-heat align-middle" />
        )}
      </div>
    ),
    tool: (item) => (
      <div role="listitem">
        <ToolCard card={item.card} onWatch={onWatch} />
        {/* auto-mode-plan.md Task 9 (auto-mode.md §8.6's honesty item 6): the per-card "ran
            unasked" tag -- fixed text, never server-authored prose (so no `sanitize` call, the
            same "closed, client-authored vocabulary" reasoning `permission_mode_changed`'s own
            comment above gives for `from`/`to`/`pending`), steel like the mode chip itself (a
            STANDING fact about how this call ran, not something happening -- `ModeChip.tsx`'s
            own header doc, the same rule). `projection/chat.ts`'s `ToolCard.ranUnaskedInAuto`
            is the one field this reads; it is already scoped to `name === "bash"` and to the
            mode folded at `tool_call_dispatched` time, so this component makes no decision of
            its own beyond "render the tag when true." */}
        {item.card.ranUnaskedInAuto ? (
          <div
            data-ran-unasked-auto="true"
            className="mt-1.5 inline-flex w-fit items-center rounded-full border border-rule-strong bg-surface-card px-2 py-0.5 font-label text-[10px] tracking-[0.05em] text-steel uppercase"
          >
            auto · sandboxed · offline
          </div>
        ) : null}
      </div>
    ),
    session_start: (item) => (
      <div role="listitem" data-chat-kind="session_start" className={META}>
        session started · {item.tools} tools
      </div>
    ),
    compacted: (item) => (
      // `strict` (Task 12): `causeText` embeds a server-authored model name or filesystem path
      // for two of its three causes.
      //
      // compaction-plan.md Task 12: `data-strategy` names which tier ran ("prune"/"summarize"),
      // or "none" for the pre-existing, unrelated `oversized_output` eviction cause (`strategyOf`'s
      // own doc, `projection/chat.ts`) -- a compact, readable divider-style row, matching this
      // component's existing quiet-meta-row idiom (`session_start`/`turn_note`, same `META`
      // class) rather than inventing a second visual language for one more row kind. The
      // strategy no longer prints in the visible sentence (defect fix, 2026-09-02: `causeText`
      // already says what happened in plain words, so a trailing "(prune)"/"(summarize)" was
      // log-vocabulary redundant with it) -- it stays a `data-strategy` attribute only, for a
      // test or a stylesheet to key off of.
      //
      // U3 (plan §Signature item 1): this row IS the strata band -- the one place the transcript
      // shows history compressing rather than scrolling away. The pleats and the 300 ms fold are
      // `.strata-band` (`index.css`, beside the other things a utility cannot express); the box
      // is ordinary utilities. Every word of the sentence, its `data-chat-kind` and its
      // `data-strategy` are unchanged from the quiet row this replaces -- the band is a
      // treatment, not a new message.
      <div
        role="listitem"
        data-chat-kind="compacted"
        data-strategy={item.strategy ?? "none"}
        className="strata-band overflow-hidden rounded-chip border border-rule px-3 py-2"
      >
        <span className={STRATA_TEXT}>context compacted — {sanitize(causeText(item.cause), "strict").text}</span>
      </div>
    ),
    // compaction-plan.md Task 12 (compaction.md §9.1 item 3): the quiet, honest in-progress
    // status a `CompactionStarted` with no terminator yet projects to -- the same subdued
    // meta-row idiom as `compacted`/`session_start` (`META`), plus the app's existing
    // spinner/pulse idiom for an in-flight state (`streaming`'s own cursor, just above: a plain
    // accent block breathing via opacity only, no glow, no gradient -- the state-is-tint grammar
    // this file's own header doc names; `prefers-reduced-motion` collapses it via `index.css`'s
    // global rule, same as `streaming`'s). "No lying spinner" (t3code's own ruling, `ChatItem`'s
    // own `"compacting"` doc): this row says what is happening, not a generic busy indicator.
    compacting: () => (
      <div role="listitem" data-chat-kind="compacting" aria-busy="true" className={`${META} flex items-center gap-1.5`}>
        <span aria-hidden="true" className="inline-block h-1.5 w-1.5 animate-pulse rounded-full bg-heat" />
        compacting context…
      </div>
    ),
    turn_note: (item) => (
      <div role="listitem" data-chat-kind="turn_note" data-turn-end-reason={item.reason} className={META}>
        {turnNoteText(item.reason)}
      </div>
    ),
    workspace_snapshotted: (item) => (
      <div role="listitem">
        <DiffPanel item={item} diffState={diffContext.diffFor(item.turn)} onViewDiff={() => diffContext.onFetchDiff(item.turn)} />
      </div>
    ),
    // mcp-plan.md Task 15 (mcp.md §5.3, §8.3, Constraint 20): the same quiet meta-row idiom as
    // `session_start`/`compacted`/`turn_note` (`META`) -- a system fact about a configured
    // server, not speech. `sanitize(..., "strict")` runs on BOTH lines: the first line embeds
    // `server_name`/`server_version`/`reason`/`detail` (`mcpStatusText`, all server- or config-
    // authored), and `mcpDefinitionChangedText` embeds `toolNames` -- the exact field list
    // Constraint 20 names, so every one of those crosses the sanitizer at this render surface
    // before it ever reaches markup; `dangerouslySetInnerHTML` is never reached (Constraint 20's
    // ban, unconditionally true of this whole file). The second line renders only when
    // `definitionChanged` is `true` (§2.7's re-ask evidence) -- `role="alert"` and the ⚠ glyph
    // match `warning`'s own treatment below, since a definition drift is exactly that: a fact
    // worth a person's attention, not a passive status line.
    mcp_server_observed: (item) => (
      <div role="listitem" data-chat-kind="mcp_server_observed" data-mcp-status={item.status.status} className={META}>
        <div>{sanitize(`${item.server}: ${mcpStatusText(item.status)}`, "strict").text}</div>
        {item.definitionChanged ? (
          <div role="alert" className="text-body">
            <span aria-hidden="true" className="text-bad">
              ⚠{" "}
            </span>
            {sanitize(mcpDefinitionChangedText(item.toolNames), "strict").text}
          </div>
        ) : null}
      </div>
    ),
    // hooks-plan.md Task 9 (hooks.md §7.3, Global Constraint 22): form copied from
    // `mcp_server_observed` immediately above -- the same quiet meta-row idiom (`META`), the same
    // "both lines cross the sanitizer at this render surface" discipline (a hook's stdout/stderr
    // is exactly as untrusted as an MCP server's self-reported name/detail), and the same
    // second-line gate shape (`mcp_server_observed`'s `definitionChanged` boolean here is
    // `decision === "deny" || decision === "ask"`, hooks.md §7.3's own ruling: the second line
    // appears only when the hook actually changed the outcome). `data-hook-decision` is this
    // row's status-tag attribute, mirroring `data-mcp-status` above.
    hook_settled: (item) => (
      <div role="listitem" data-chat-kind="hook_settled" data-hook-decision={item.decision} className={META}>
        <div>{sanitize(`${item.handler}: ${hookOutcomeSentence(item.outcome, item.decision)}`, "strict").text}</div>
        {item.decision === "deny" || item.decision === "ask" ? (
          <div role="alert" className="text-body">
            <span aria-hidden="true" className="text-bad">
              ⚠{" "}
            </span>
            {sanitize(hookReasonText(item.reason), "strict").text}
          </div>
        ) : null}
      </div>
    ),
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4, Global Constraint 22):
    // the same quiet meta-row idiom as `turn_note`/`session_start` (`META`) -- no `sanitize`
    // call, mirroring `turn_note` immediately above rather than `hook_settled`/
    // `mcp_server_observed`: `from`/`to`/`pending` are all closed, client-authored vocabulary
    // (a three-arm wire enum and a boolean), never server-supplied prose, so there is nothing here
    // for the sanitizer to catch. `data-pending` lets a test (or a future stylesheet) key off
    // the in-force-vs-deferred state without parsing the sentence.
    permission_mode_changed: (item) => (
      <div role="listitem" data-chat-kind="permission_mode_changed" data-pending={item.pending} className={META}>
        {permissionModeChangedText(item.from, item.to, item.pending)}
      </div>
    ),
    notice: (item) => (
      <div role="listitem" data-chat-kind="notice" className="text-[13px] leading-relaxed text-muted">
        {sanitize(item.text, "strict").text}
      </div>
    ),
    warning: (item) => (
      // `strict` (Task 12): every one of these strings originates from a journal event's own
      // server-authored `error`/`detail` field -- "every error message" is one of Task 12's own
      // named `strict` surfaces, verbatim.
      <div role="listitem" data-chat-kind="warning" className="text-[14px] leading-relaxed">
        {/* Severity reads from the GLYPH and from how much of the line is coloured, never from
            heat: `--heat` means "happening right now" and a warning is a fact that has already
            happened (`web/src/ui/README.md`'s heat/steel rule, and U3's own "heat only on the
            live tick and running tool state"). So a warning marks itself with a `--bad` ⚠ and
            keeps its sentence in body ink; an `error` below takes `--bad` for the whole line.
            One ladder, two rungs, no third accent invented for the middle. */}
        <span role="alert" className="text-body">
          {/* The glyph rides `--font-label`, whose stack ends in the platform mono
              (`index.css`'s `@theme`) -- a marker, not prose, and one that must still draw when
              a self-hosted face has not arrived. (The T5 incident that first motivated this:
              the pre-U1 identity's self-hosted serif lazy-loaded a `symbols` subset chunk for
              `⚠`/`✕`, which failed a real `context.setOffline` window in
              `tests/e2e/reconnect.spec.ts`. That face is gone with that identity; the reason to
              keep glyphs on a stack with real fallbacks is not.) */}
          <span aria-hidden="true" className="font-label text-bad">
            ⚠{" "}
          </span>
          {sanitize(item.text, "strict").text}
        </span>
      </div>
    ),
    error: (item) => (
      <div role="listitem" data-chat-kind="error" className="text-[14px] leading-relaxed">
        <span role="alert" className="text-bad">
          <span aria-hidden="true" className="font-label">
            ✕{" "}
          </span>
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
  /** Task 12's own precomputed context (diffs.md §6.1 item 3): `ui/App.tsx` resolves
   * `state.diffs`/the active session id into this narrow shape, for the same Constraint-14
   * reason as `imageContext` above. */
  readonly diffContext: DiffRenderContext;
  /** subagents-plan.md Task 10 (subagents.md §10.1 item 3): the child row's "watch" control,
   * dispatched by `ui/App.tsx` -- see {@link buildRenderers}'s own doc for why this is a bare
   * callback rather than a third context object. */
  readonly onWatch: (session: SessionId) => void;
  // The two props below arrive with the macOS-native restyle's T3 (docs/plans/ui-mac-native-plan.md),
  // threaded through `ui/App.tsx` AHEAD of the Transcript restyle (T5) so that task never has to
  // touch the shell. Both are OPTIONAL and nothing in this file reads them yet.
  /** `turnIsRunning(state)` for the session on screen -- true whenever a turn is genuinely
   * running, whether THIS client's own slot is occupied or another connected client started it.
   * The restyled transcript's muted "Thinking…" line reads it (shown while running with no
   * streamed text yet). */
  readonly running?: boolean;
  /** The roster title of the given session, or `null` while the server has none
   * (`SessionSummary.title`, T1; `ui/App.tsx` reads `AppState.sessions`). The agent-message
   * card's label falls back to it, after the matching `task` card's own description (D7). */
  readonly titleFor?: (id: SessionId) => string | null;
  /** Fix pass (observability.md §4.1, the view-switch defect): `ui/App.tsx` keeps BOTH
   * `Transcript` and `TracePane` mounted across a view switch now, toggling this instead of
   * remounting -- see that file's own `middleBody` doc. Rendered verbatim as the DOM `hidden`
   * attribute on this component's own root `<section>` (never `display:none` inline, never
   * conditional rendering: either would defeat the reason this prop exists, which is
   * PRESERVING state -- scroll position here, follow-live state, `TracePane`'s own selection --
   * across a switch, not merely hiding markup). Defaults to `false` so every pre-existing
   * caller (this file's own tests, `TranscriptList`'s direct calls) renders exactly as before. */
  readonly hidden?: boolean;
}

/** WHICH TICK IS LIVE (plan §Signature item 1: "the current/in-flight tick carries
 * `data-live="true"` and glows"). Derived from the item ALONE -- no turn state is threaded in --
 * because the three things that can honestly be called in flight are all visible in the
 * projection itself: a `streaming` reply the server has not closed, the `compacting` placeholder
 * between a `CompactionStarted` and its terminator, and a tool card still `running`. Each of
 * those is cleared by an event, so the glow stops because the LOG says it stopped, never because
 * a timer expired.
 *
 * A pending local echo is deliberately NOT live, though it is "unresolved": nothing is happening
 * in the harness yet -- the frame may not even have left (`ChatLog.pushPendingEcho`'s own doc) --
 * and heat means happening, not waiting (`web/src/ui/README.md`'s rule). Its tick is drawn
 * hollow instead, which is the truer statement: this row is not in the log yet.
 *
 * Exported so `Transcript.test.ts` can assert it directly: this is the one predicate that decides
 * where the rail's glow appears, and it is a total, pure function of a `ChatItem` -- the same
 * shape `causeText`/`mcpStatusText` above are exported for. (The older breathing-opacity dots on
 * the `streaming` cursor and the `compacting` row are untouched by U3: they are the pre-existing
 * in-flight idiom this codebase shares with `ToolCard.tsx`'s child dot and `BenchPanel.tsx`, so
 * retiring them in favour of the rail alone -- which the plan's "nothing else moves" arguably
 * asks for -- is a call for the pass's close, not for one file to make unilaterally.) */
export function isInFlight(item: ChatItem): boolean {
  if (item.kind === "tool") {
    return item.card.state.kind === "running";
  }
  return item.kind === "streaming" || item.kind === "compacting";
}

/** THE NEWEST STAMPED `Seq` in the log (defect fix, follow-live auto-scroll: the "jump to
 * latest" affordance's own "· seq N" figure, `ui/scrollFollow.ts`'s header doc). A reverse scan,
 * the same direction `bench/selectors.ts`'s `latestChanges` already scans in for the identical
 * "the newest one, not the first" reason -- `undefined` for a log with no stamped row yet (a
 * brand-new session whose only items so far are client-authored echoes, `ChatItem.seq`'s own
 * doc on why a row can lack one at all). Exported so `Transcript.test.ts` can assert it with no
 * DOM, the same shape `isInFlight` immediately above already uses. */
export function latestSeq(items: readonly ChatItem[]): Seq | undefined {
  for (let i = items.length - 1; i >= 0; i -= 1) {
    const seq = items[i]?.seq;
    if (seq !== undefined) {
      return seq;
    }
  }
  return undefined;
}

/** Everything {@link TranscriptList} needs beyond {@link TranscriptProps} in order to render the
 * follow-live scroll container and the "jump to latest" affordance -- all three OPTIONAL, and
 * all three plain data, never a hook call. This is what keeps `TranscriptList` itself hook-free
 * (`Transcript.test.ts`'s own header doc: "calling it directly is legitimate rather than a
 * trick") while still letting the real, mounted tree get real scroll behaviour: `Transcript`
 * below owns every hook this needs and hands the RESULTS down as these three props, the same
 * "the wrapper owns state, the leaf only renders it" split `ui/Transcript.tsx`'s own
 * `ImageRenderContext`/`DiffRenderContext` already establish for `ui/App.tsx` one layer up. */
export interface TranscriptListProps extends TranscriptProps {
  /** The scroll container's own DOM node. `undefined` in a layer-1 test (`rows()` in
   * `Transcript.test.ts`) -- React accepts `ref={undefined}` on a host element exactly as
   * happily as it accepts a real `RefObject`, so no test needs to fabricate one. */
  readonly scrollContainerRef?: Ref<HTMLElement | null> | undefined;
  /** The `<section>`'s own `onScroll`. `undefined` in a layer-1 test, for the identical reason. */
  readonly onScroll?: (() => void) | undefined;
  /** The "↓ latest" affordance: `visible` and its click handler, computed by `ui/scrollFollow.ts`
   * one layer up. `undefined`/`null` (a layer-1 test passes neither) renders no button at all --
   * the honest markup for a render with no real scroll container to be near the bottom of. */
  readonly jumpToLatest?: { readonly visible: boolean; readonly onClick: () => void } | undefined;
}

/** THE TRANSCRIPT'S MARKUP -- rail, rows, and (when asked) the "jump to latest" affordance. Calls
 * NO HOOK OF ITS OWN, which is what makes `Transcript.test.ts` calling this directly as a plain
 * function (`TranscriptList({ items, imageContext, diffContext, onWatch })`, every scroll prop
 * left `undefined`) legitimate rather than a trick -- the same discipline that file's own header
 * doc already states, ported onto the renamed function (Global Constraint 13,
 * `vitest.config.ts`'s `environment: "node"`). `ui/App.tsx` never renders this directly; it
 * renders {@link Transcript} below, which supplies the three scroll props from real hooks. */
export function TranscriptList({ items, imageContext, diffContext, onWatch, scrollContainerRef, onScroll, jumpToLatest, hidden }: TranscriptListProps): ReactElement {
  const renderTable = buildRenderers(imageContext, diffContext, onWatch);
  // Computed unconditionally (cheap: a reverse scan that stops at the first stamped row, the
  // same cost every other "newest one" lookup in this codebase already pays) rather than only
  // when the button is visible -- keeping it outside the JSX below is what lets the button
  // markup read the value once instead of calling `latestSeq` twice.
  const newestSeq = latestSeq(items);

  return (
    <section
      ref={scrollContainerRef}
      onScroll={onScroll}
      aria-label="transcript"
      role="list"
      hidden={hidden}
      className="slim-scroll relative flex-1 overflow-y-auto bg-surface-page px-6 py-6"
    >
      {/* The centered reading column (~700px, both themes), hanging off the seq rail: the rail
          occupies the row's own left gutter (`pl-6` = 24px, the plan's "cards hang at x + 24")
          and the spine is drawn per row rather than once for the column -- which is what makes
          it continuous through a virtualized-looking list without any row knowing its
          neighbours. Row spacing is `pb-4` INSIDE each row, not `gap-4` between them, for the
          same reason: a flex gap would cut the spine into dashes. */}
      <div className="mx-auto flex w-full max-w-[700px] flex-col">
        {items.map((item, index) => {
          // The cast narrows `renderTable`'s per-key handler back to the general shape TypeScript
          // can call with a runtime-computed key -- `renderTable` itself stays a real mapped type
          // (Global Constraint 16(a)), so a missing/extra key is still a compile error on
          // `buildRenderers`'s own object literal; only the CALL SITE needs this widening.
          const render = renderTable[item.kind] as (i: ChatItem) => ReactElement;
          const live = isInFlight(item);
          // `data-seq` is simply absent for a row no journal event backs (`ChatItem.seq`'s own
          // doc: React drops an `undefined` attribute), so "no coordinate" is readable in the
          // DOM as absence rather than as a `0` that would name the Preamble.
          return (
            // Chat items have no stable id of their own (a tool card resolving in place keeps its
            // POSITION, not a generated key).
            // `role="presentation"` keeps `role="list"` -> `role="listitem"` ownership intact
            // across the rail's wrapper: the wrapper is pure layout, and without it the list's
            // own children would be anonymous generics rather than its items.
            <div
              key={index}
              role="presentation"
              data-seq={item.seq}
              data-live={live ? "true" : undefined}
              className="group relative pb-4 pl-6"
            >
              {/* THE SPINE -- one hairline, full row height so consecutive rows join. Dashed for
                  exactly one row kind: a compaction is where the log stops being continuous in
                  the model's view (a `Shadow` range replaced by a summary), so the rail says so
                  in its own vocabulary rather than leaving the strata band to carry the whole
                  fact on its own. */}
              <span
                aria-hidden="true"
                className={`absolute top-0 bottom-0 left-[10px] ${
                  item.kind === "compacted" ? "w-0 border-l border-dashed border-rule-strong" : "w-px bg-rule"
                }`}
              />
              {/* THE TICK, at the row's first line. Three states, and each one is a fact:
                  live = heat, breathing (`.seq-tick-live`, `index.css`); in the log =
                  solid steel; authored by this client, not (yet) in the log = a hollow steel
                  ring. It yields to the figure on hover so the two never overprint. */}
              <span
                aria-hidden="true"
                className={`absolute top-[7px] left-[7px] h-1.5 w-1.5 rounded-[1px] group-hover:opacity-0 ${
                  live ? "seq-tick-live" : item.seq !== undefined ? "bg-steel" : "border border-steel bg-surface-page"
                }`}
              />
              {/* THE FIGURE: the item's own journal `Seq`, in the rail's gutter and on hover
                  only -- the transcript stays prose at rest, and the coordinate is there the
                  moment a reader goes looking for it. Steel (structure, never activity), mono,
                  tabular, and painted over the spine so it reads as a label on the rail rather
                  than a number floating beside the text. */}
              {item.seq !== undefined ? (
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute top-[2px] left-0 w-6 bg-surface-page text-center font-label text-[10px] leading-[14px] text-steel tnum opacity-0 transition-opacity group-hover:opacity-100"
                >
                  {item.seq}
                </span>
              ) : null}
              {render(item)}
            </div>
          );
        })}
      </div>
      {/* "↓ latest · seq N" (defect fix, follow-live auto-scroll): the reader scrolled up to
          read history, so nothing above yanked them back down (`followDecision`'s own "hold"
          branch) -- this is the one control that resumes following, appearing only once a real
          scroll-away is observed (`shouldShowJumpToLatest`'s own doc on why a fresh mount never
          flashes it) and disappearing the instant the reader is back at the bottom by hand.
          `data-jump-latest` is this affordance's own hook, mirroring every other Playwright
          target in this file (`data-seq`/`data-live`/`data-chat-kind`). Positioned over the
          column rather than inside it -- `absolute` against the `relative` `<section>` above --
          so it floats at a fixed spot regardless of scroll position, the same "overlay, not a
          row" treatment `ui/ApprovalTakeover.tsx` gives its own floating controls. The tick
          reuses `.seq-tick-live` VERBATIM (`index.css`) -- the exact heat glow the rail's own
          `data-live` tick draws (this file's own "THE TICK" comment above) -- rather than
          inventing a second glowing dot: "something is live at the bottom, past what you can
          see" is the identical fact either mark is making. */}
      {jumpToLatest?.visible === true ? (
        <button
          type="button"
          data-jump-latest
          onClick={jumpToLatest.onClick}
          className="absolute bottom-4 left-1/2 z-10 flex -translate-x-1/2 items-center gap-1.5 rounded-chip border border-rule-strong bg-surface-card px-3 py-1.5 font-label text-[11px] text-body shadow-sm transition-colors duration-(--dur-fast) ease-(--ease) hover:border-steel"
        >
          <span aria-hidden="true" className="seq-tick-live h-1.5 w-1.5 shrink-0 rounded-[1px]" />
          <span aria-hidden="true">↓</span> latest
          {newestSeq !== undefined ? <span className="tnum text-muted"> · seq {newestSeq}</span> : null}
        </button>
      ) : null}
    </section>
  );
}

/** THE HOOK-OWNING WRAPPER (defect fix, follow-live auto-scroll, coordinator's in-product
 * review: "`ui/Transcript.tsx` has NO scroll handling at all... a session opened with history
 * starts at the top, and new turns append below the fold"). `ui/App.tsx` renders THIS -- keyed
 * by the active session id, so a session switch mounts a fresh instance with no memory of the
 * previous one's scroll position (its own comment there has the full account) -- and
 * {@link TranscriptList} above is what every layer-1 markup test calls instead, with every
 * scroll prop left `undefined`. The decision itself is `ui/scrollFollow.ts`'s pure
 * `followDecision`; everything here is measurement and DOM plumbing, kept thin on purpose. */
export function Transcript(props: TranscriptProps): ReactElement {
  const { items, hidden = false } = props;

  // `atBottomRef`/`userScrolledUpRef` mirror `showJumpToLatest` (real React state, so ITS change
  // re-renders the button) but stay refs themselves so the arrival effect below can depend on
  // `items` ALONE: reading state inside that effect would either need `atBottom`/`userScrolledUp`
  // in its dependency array (re-running it on every scroll, not only on every arrival) or an
  // intentional lint suppression papering over a real staleness bug -- a ref read at call time is
  // neither, and is exactly the pattern `ui/Composer.tsx`'s own skill-menu effect already uses
  // for "fire on this ONE transition, read fresh state when it does" (that file's own comment on
  // `onOpenSkillMenu`'s effect). Fresh `true`/`false` on EVERY MOUNT is exactly "on session
  // switch / first load, start at the bottom" (the plan's own words) -- `ui/App.tsx`'s `key`
  // prop on `<Transcript>` is what makes that a fresh mount rather than a prop update.
  const scrollRef = useRef<HTMLElement | null>(null);
  const atBottomRef = useRef(true);
  const userScrolledUpRef = useRef(false);
  const [showJumpToLatest, setShowJumpToLatest] = useState(false);

  /** Re-measures the scroll container and updates every piece of state `scrollFollow.ts`'s pure
   * functions need -- the one place `scrollHeight`/`scrollTop`/`clientHeight` are ever read in
   * this file. Called from the DOM `onScroll` handler (a real user scroll, a wheel, a keyboard
   * PageDown, or the browser's own response to THIS component's own `scrollToBottom` call below)
   * and, once, right after `scrollToBottom` itself -- `Element.scrollTo({ behavior: "auto" })`
   * updates `scrollTop` synchronously, so calling this immediately afterward (rather than only
   * waiting on the async `scroll` event) means `atBottomRef`/`showJumpToLatest` are correct
   * before the next paint, with no separate "was this scroll mine" bookkeeping needed. */
  const measureScroll = useCallback(() => {
    const el = scrollRef.current;
    if (el === null) {
      return;
    }
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = isNearBottom(distanceFromBottom);
    atBottomRef.current = atBottom;
    // Sticky only in the sense that a `false` reading here is what SETS it -- the moment the
    // reader is back at/near the bottom, this clears it in the same measurement, matching
    // `followDecision`'s own doc on why it re-derives the "atBottom wins" precedence rather than
    // trusting a caller to have cleared this first.
    userScrolledUpRef.current = !atBottom;
    setShowJumpToLatest(shouldShowJumpToLatest({ atBottom, userScrolledUp: userScrolledUpRef.current }));
  }, []);

  /** Jumps to the live edge -- the "↓ latest" button's own click handler AND the mechanism
   * `followDecision === "scroll_to_bottom"` drives below. `behavior: "auto"` (an unconditional
   * instant jump) needs no `prefers-reduced-motion` branch to respect it: the plan's own Motion
   * section names exactly three animated things on this page (the live tick's heat glow, the
   * strata fold, the gauge's quench drop, `web/src/index.css`'s own header comment on that
   * block) and this is deliberately not a fourth -- an instant jump has no motion for a reduced-
   * motion preference to reduce in the first place, which is the honest way to satisfy that
   * requirement rather than adding a `matchMedia` branch with nothing on the other side of it. */
  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (el === null) {
      return;
    }
    el.scrollTo({ top: el.scrollHeight, behavior: "auto" });
    measureScroll();
  }, [measureScroll]);

  // THE ARRIVAL EFFECT: fires whenever the transcript's own content actually changed -- an
  // appended row, or an existing `streaming`/`compacting` row's own content growing in place
  // (both are "content changed" from a reader's point of view, `scrollFollow.ts`'s own
  // `FollowInput.newItemsArrived` doc) -- and asks the pure decision the one question it exists to
  // answer. `useLayoutEffect`, not `useEffect`: the scroll must move BEFORE the browser paints the
  // newly taller content, or a reader who is following would see one frame of the old (too-short)
  // scroll position first.
  //
  // Depends on `transcriptContentSignal(items)`, NOT `items` itself (defect fix,
  // `scrollFollow.ts`'s own header doc on `transcriptContentSignal` has the full account): `items`
  // is `AppState.chat.items()`, and `ChatLog` (`projection/chat.ts`) hands back the SAME array
  // object every time and mutates it in place, so `items` is never a new reference after the
  // first mount -- `[items]` as a dependency looked correct and silently fired exactly once,
  // which is how two full turns landed with the transcript still scrolled to the top and no
  // `[data-jump-latest]` either (the button never got a chance to appear because this effect,
  // not a scroll event, is what a reader who never scrolled needed to fire). The signal is a
  // plain string, compared by VALUE, so it survives the mutated array doing what it always does.
  // Still reads `atBottomRef`/`userScrolledUpRef` as refs rather than effect dependencies (see the
  // refs' own comment above for why) -- on the very first run (mount), the fresh-mount defaults
  // above make `followDecision` answer `"scroll_to_bottom"`, which is what makes "start at the
  // bottom" a consequence of this ONE effect rather than a second, special-cased mount effect.
  const contentSignal = transcriptContentSignal(items);
  useLayoutEffect(() => {
    const decision = followDecision({
      atBottom: atBottomRef.current,
      userScrolledUp: userScrolledUpRef.current,
      newItemsArrived: true,
      // Fix pass (observability.md §4.1, the view-switch defect): `hidden` closes over each
      // render's own current prop value (this effect's callback is a fresh closure every render;
      // only WHETHER React invokes it is gated by `[contentSignal]` -- see `scrollFollow.ts`'s own
      // `FollowInput.visible` doc for why a hidden transcript must never scroll or measure itself
      // off the back of an arrival that happened while the Trace tab was showing).
      visible: !hidden,
    });
    if (decision === "scroll_to_bottom") {
      scrollToBottom();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [contentSignal]);

  return (
    <TranscriptList
      {...props}
      scrollContainerRef={scrollRef}
      onScroll={measureScroll}
      jumpToLatest={{ visible: showJumpToLatest, onClick: scrollToBottom }}
    />
  );
}
