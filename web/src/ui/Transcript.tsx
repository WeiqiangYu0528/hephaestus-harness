// Renders the chat projection (`runtime/store`'s re-export of `projection/chat.ts`'s
// `ChatItem[]`) as JSX -- the one place a `ChatItem` becomes markup (Global Constraint 17).
//
// Exhaustiveness without an `assertNever` import: Constraint 14's `ui/` row restricts this
// layer to importing `wire/`/`projection/` for TYPES only, and `wire/assertNever` is a VALUE --
// so the exhaustiveness mechanism here is Global Constraint 16(a) alone (a total, mapped-type
// record over `ChatItem["kind"]`), which is already a stronger compile-time guarantee than a
// switch's residual `default` arm: a seventeenth `ChatItem` kind is a TYPE ERROR on this object
// literal, not merely an unreachable `assertNever` call.
//
// Done criterion (tui-crate-plan.md Task 11, ported): this component renders no lane/slot
// coordinate and never the wire field name `origin` as a label -- a note says what it is in
// plain words (`follow up`, `synthetic`, ...), which is what the reader needs. A row's `seq` is
// not prose either: it is the `data-seq` attribute (the trace view and the e2e suite read it),
// never a figure a reader meets in a sentence.
//
// Layout (docs/plans/ui-mac-native-plan.md, the macOS-native restyle): one centred 800px column
// of rows.
//   - Assistant text is plain prose; the user's own message is a right-aligned blue pill.
//   - A run of consecutive tool calls collapses into ONE grey work row ("Read files, Ran
//     commands" once settled, "Reading files, Running commands" while a call runs;
//     `workGroups.ts`) that opens to the tool cards. The cards stay mounted -- the
//     `hidden` attribute, never conditional rendering -- so every card's `data-chat-kind`,
//     `data-tool-name` and `data-tool-state` are in the DOM whether the row is open or not.
//   - A background agent's result arrives as a `follow_up` message; `agentMessage.ts` recognizes
//     it and this file draws it as a red "Agent message" card under a red label.
//   - Every system or meta row -- turn note, notice, compaction, hook, skill note -- is one muted
//     12px line.
//   - While a turn runs and nothing on screen says what it is doing, a muted "Thinking…" closes
//     the column.
// Every row keeps `data-seq` (its journal coordinate) and `data-live` (the one in-flight row).
// Semantic utilities only -- no raw hex (`web/src/ui/README.md`).
//
// FORK AND REWIND (the T1c brief, 2026-10-06): a human message that opened a turn carries a small ⋯
// control beside its pill (`ui/MessageActions.tsx`) with "Fork from here" and "Rewind to here…", and a
// fork's transcript carries one thin muted divider after the last event copied from its source. What
// is enabled and when is `ui/rewindModel.ts`'s; this file only draws what it decides.
import type { ReactElement, ReactNode, Ref } from "react";
import { useCallback, useLayoutEffect, useRef, useState } from "react";

import type { AnsiLine, ChatImage, ChatItem, DiffFetchState } from "../runtime/store";
import { escapedNoticeFor, renderAnsi, sanitize, turnNoteText } from "../runtime/store";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { HookDecision } from "../wire/generated/HookDecision";
import type { HookOutcome } from "../wire/generated/HookOutcome";
import type { McpStatus } from "../wire/generated/McpStatus";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { SessionId } from "../wire/generated/SessionId";
import type { ShadowCause } from "../wire/generated/ShadowCause";
import type { TurnId } from "../wire/generated/TurnId";
import type { UserOrigin } from "../wire/generated/UserOrigin";
import { agentMessageLabel, knownChildIdsOf, outcomeSuffix, parseChildResults } from "./agentMessage";
import { DiffPanel, type WorkspaceSnapshottedItem } from "./DiffPanel";
import { TestComparison, type ComparisonControl } from "./TestComparison";
import { VerificationCard } from "./VerificationCard";
import { ICON_SIZE, ICON_STROKE, IconAgents, IconChevronDown, IconChevronRight, IconClose, IconSpinner, IconWarning, IconWork } from "./icons";
import { Markdown } from "./Markdown";
import { MessageActions } from "./MessageActions";
import { capturedRoots, forkDividerIndex, messageActionsFor } from "./rewindModel";
import type { MessageActionStates } from "./rewindModel";
import { historyStart, followDecision, isNearBottom, shouldShowJumpToLatest, transcriptContentSignal } from "./scrollFollow";
import { ToolCard } from "./ToolCard";
import { ModelActivityLine, type ActivityLineProps } from "./ModelActivity";
import { failedSuffix, groupWork, resolveOpen, showThinkingIndicator, workLabel, workState } from "./workGroups";
import type { WorkState } from "./workGroups";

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
 * one caller of `Markdown.tsx`, used for `assistant`/`streaming` text and for the expanded
 * thinking text (`ThinkingRowView` below) -- never for `user`/`origin_note`, which keep the plain
 * `ProseText` above verbatim, on purpose ("what you typed is what you see" -- `Markdown.tsx`'s
 * own header doc).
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

/** Give narrative text more breathing room than metadata and command output. */
const PROSE = "text-[15px] leading-[1.55] text-body [text-align:var(--prose-align)] [overflow-wrap:anywhere]";

/** One system or meta row (session start, turn note, notice, compaction, hook, mode change, MCP
 * server): a fact, not speech -- one muted 12px line, tabular figures (`tnum`, the named utility
 * `index.css` defines for exactly this) so counts read as figures. */
const NOTE = "text-[12px] leading-[18px] text-muted tnum";

/** A light tint distinguishes the user without a large area of saturated blue. */
const USER_BUBBLE_SHAPE = "max-w-[80%] rounded-bubble bg-surface-selected px-4 py-2.5 text-[14px] leading-[21px] text-strong whitespace-pre-wrap [overflow-wrap:anywhere]";

/** The user's own message: {@link USER_BUBBLE_SHAPE}, right-aligned by an auto left margin. */
const USER_BUBBLE = `ml-auto ${USER_BUBBLE_SHAPE}`;

/** Icon sizes beside the transcript's text. PROVENANCE: chosen at the macOS-native restyle's T5,
 * not measured -- 12 beside a 12px note, 13 beside the 11px agent-message label, 14 for the work
 * row's hover chevron; the work row's own icon is `ICON_SIZE` (16), the restyle's default for an
 * icon beside 13px type. */
const NOTE_ICON_SIZE = 12;
const AGENT_ICON_SIZE = 13;
const CHEVRON_SIZE = 14;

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
function ChatImages({
  images,
  context,
  className,
}: {
  readonly images: readonly ChatImage[];
  readonly context: ImageRenderContext;
  readonly className?: string;
}): ReactElement | null {
  if (images.length === 0) {
    return null;
  }
  return (
    <div className={`flex flex-wrap gap-1.5 ${className ?? ""}`}>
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
              className="max-w-xs rounded-[10px] border border-rule"
            />
          );
        }
        return (
          <p key={i} data-chat-image="placeholder" className="text-[12px] text-muted">
            [image {image.width}x{image.height} {image.mime}]
          </p>
        );
      })}
    </div>
  );
}

/** Text as lines, one `<div>` each, ANSI colour as inline style. An empty line has no segments
 * (`renderAnsi` drops empty ones), and an empty `<div>` has no height -- so a blank line a person
 * typed, or a child agent's paragraph break, would vanish. It draws a `<br>`, which gives the
 * line its height back. Exported so `Transcript.test.ts` can walk its (hook-free) output. */
export function AnsiText({ text }: { readonly text: string }): ReactElement {
  const { lines } = renderAnsi(text);
  return (
    <>
      {lines.map((line: AnsiLine, i) => (
        // Lines have no other stable identity than their position.
        <div key={i}>
          {line.segments.length === 0 ? (
            <br />
          ) : (
            line.segments.map((segment, j) => (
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
            ))
          )}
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
  readonly comparison?: ComparisonControl | undefined;
  readonly diffFor: (turn: TurnId) => DiffFetchState | undefined;
  readonly onFetchDiff: (turn: TurnId) => void;
  readonly onReuseChecks?: ((commands: string[]) => void) | undefined;
}

/** What a human message's action control does (the T1c brief): `ui/App.tsx` supplies both, as the
 * dispatches they are -- the fork sends `session/fork` for the turn, the rewind opens the dialog.
 * Whether either may be chosen right now is not decided here: `ui/rewindModel.ts`'s table is, from the
 * `running` prop and the snapshots this transcript already holds. */
export interface MessageActionsContext {
  readonly onFork: (turn: TurnId) => void;
  readonly onRewind: (turn: TurnId) => void;
}

/** The divider a fork's transcript carries: `at` is the last `Seq` copied from the source
 * (`SessionSummary.forked_from.at`) and `label` its words, already built by `ui/App.tsx` from the
 * source's title. */
export interface ForkMark {
  readonly at: number;
  readonly label: string;
}

/** What `buildRenderers` needs per human message: the two items' states for a turn, and the two
 * calls. Built once per render by {@link TranscriptList} from the props above and the transcript's own
 * rows (`capturedRoots`), so the user renderer never scans the list itself. */
interface MessageActionsRender {
  readonly statesFor: (turn: TurnId) => MessageActionStates;
  readonly onFork: (turn: TurnId) => void;
  readonly onRewind: (turn: TurnId) => void;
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
 * content either way, so this is a summary line, never a truncation of anything discarded.
 *
 * The NAME is text somebody else wrote -- a skill's own frontmatter, repository-controlled -- and
 * the label is drawn as a button's text and its accessible name, so it crosses `sanitize(_,
 * "strict")` like every other such string (a bidi override or a control character becomes a
 * visible `⟨U+202E⟩` marker; the sidebar's card titles take the same route, `sessionCard.ts`'s
 * `sanitizedTitle`). `strict`, not `prose`: this is a plain label with no `renderAnsi` pass behind
 * it. The size is computed from the RAW message, which is what it measures. */
export function skillNoteLabel(text: string): string {
  const size = formatKb(new TextEncoder().encode(text).length);
  const name = skillNameFromWrapper(text);
  return name !== null ? `skill: ${sanitize(name, "strict").text} (${size})` : `skill catalog (${size})`;
}

/** The opening tag of the one message the daemon adds to a session's first turn to tell the model
 * which MCP tools exist (mcp.md §15.2) -- `crates/core/src/mcp_catalog.rs`'s `MCP_CATALOG_OPEN_TAG`,
 * which `crates/tui/src/render.rs` spells the same way. The message is origin `synthetic`, like a
 * mode line or a hook's context, so the tag is the only thing that tells it from them. */
const MCP_TOOLS_OPEN_TAG = "<available_mcp_tools>";

/** Whether an origin note is that message: origin `synthetic` AND text that BEGINS with the tag.
 * Nothing else qualifies -- not another origin carrying the tag, not a synthetic note that mentions
 * it further in -- so every other synthetic note keeps the muted line it always had. */
export function isMcpToolsNote(origin: UserOrigin, text: string): boolean {
  return origin === "synthetic" && text.startsWith(MCP_TOOLS_OPEN_TAG);
}

/** The collapsed header for that message: `MCP tools (<size>)`, the size being the whole raw
 * message's UTF-8 byte count in `skillNoteLabel`'s own `N.N KB`. No server's or tool's name is in
 * it -- they are text a server wrote -- so unlike the skill label there is nothing here to
 * sanitize; the full text sits behind the click, through the same `prose` sanitizer every other
 * origin note body crosses. */
export function mcpToolsNoteLabel(text: string): string {
  return `MCP tools (${formatKb(new TextEncoder().encode(text).length)})`;
}

/** The header both kinds of work-row-style line share (a group of tool calls, a thinking block):
 * one full-width button -- an icon, the label, and a chevron on the right that shows on hover or
 * keyboard focus and turns a quarter when the row is open. The focus ring is the global
 * `:focus-visible` outline in `index.css`; nothing here suppresses it. A plain function, called
 * directly: its element joins the caller's own tree, so a test that walks that tree sees it. */
function workRowHeader({
  open,
  onToggle,
  icon,
  label,
}: {
  readonly open: boolean;
  readonly onToggle: () => void;
  readonly icon: ReactElement;
  readonly label: ReactNode;
}): ReactElement {
  return (
    <button
      type="button"
      aria-expanded={open}
      onClick={onToggle}
      className="group flex w-full items-center gap-2 rounded-chip px-1 py-1 text-left text-[13px] leading-[18px] text-muted"
    >
      {icon}
      <span className="min-w-0 truncate">{label}</span>
      <IconChevronRight
        size={CHEVRON_SIZE}
        strokeWidth={ICON_STROKE}
        aria-hidden="true"
        className={`ml-auto shrink-0 opacity-0 transition duration-(--dur-fast) ease-(--ease) group-hover:opacity-100 group-focus-visible:opacity-100 ${
          open ? "rotate-90" : ""
        }`}
      />
    </button>
  );
}

/** The spinner a running group or a streaming thought shows in place of its document icon:
 * `--live`, "something happening right now". `motion-safe:` because an infinite animation under
 * `prefers-reduced-motion` would only be shortened by `index.css`'s global rule, not stopped. */
function runningIcon(): ReactElement {
  return <IconSpinner size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-live motion-safe:animate-spin" />;
}

function workIcon(): ReactElement {
  return <IconWork size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0" />;
}

export interface WorkGroupViewProps {
  /** The group's id (`workGroups.ts`'s `groupWork`): the first tool's call id. */
  readonly id: string;
  /** The header text, already sanitized (`workLabel` can name a model-chosen tool). */
  readonly label: string;
  readonly state: WorkState;
  readonly open: boolean;
  readonly onToggle: () => void;
  /** Every tool row of the group. ALWAYS rendered -- see {@link WorkGroupView}. */
  readonly children: ReactNode;
}

/** A work group's markup, hook-free so `Transcript.test.ts` can call it directly. The wrapper
 * carries `data-work-group` and `data-work-open` and NEVER a `data-chat-kind`:
 * `permission-modes.spec.ts` reads the transcript's row order through `[data-chat-kind]`, and a
 * wrapper carrying one would be a row of its own. The tool rows sit in a `<div hidden>` --
 * mounted whether the group is open or not, so each card's `data-*` stays in the DOM -- and the
 * wrapper is itself ONE `listitem` of the transcript's list holding a nested list of the tool
 * rows, which keeps the list/listitem ownership the transcript's `role="list"` promises.
 *
 * The header is a `<button aria-expanded>`: a document icon (a spinner while any call is
 * running), the label, and ` · N failed` in the danger colour when something failed. */
export function WorkGroupView({ id, label, state, open, onToggle, children }: WorkGroupViewProps): ReactElement {
  return (
    <div role="listitem" data-work-group={id} data-work-open={open}>
      {workRowHeader({
        open,
        onToggle,
        icon: state.running && !state.waitingApproval ? runningIcon() : workIcon(),
        label: (
          <>
            {label}
            {state.failed > 0 ? <span className="text-danger">{failedSuffix(state.failed)}</span> : null}
          </>
        ),
      })}
      <div role="list" hidden={!open} className="mt-1 flex flex-col gap-1.5 pl-7">
        {children}
      </div>
    </div>
  );
}

/** A work group with its open state: the person's own toggle once they have made one, the
 * automatic rule (`workGroups.ts`'s `autoOpen`) until then. The state is local to this instance,
 * and `TranscriptList` keys each group by its id, so a group keeps its toggle while it grows. */
function WorkGroup({ id, label, state, children }: Omit<WorkGroupViewProps, "open" | "onToggle">): ReactElement {
  const [userChoice, setUserChoice] = useState<boolean | null>(null);
  const open = resolveOpen(userChoice, state);
  return (
    <WorkGroupView id={id} label={label} state={state} open={open} onToggle={() => setUserChoice(!open)}>
      {children}
    </WorkGroupView>
  );
}

export interface ThinkingRowViewProps {
  readonly text: string;
  /** True while the thought is still arriving: the line reads "Thinking…" with a spinner. Once
   * the answer has begun or the message has landed it reads "Thought". */
  readonly streaming: boolean;
  /** The live request clock, separate from the expandable thought and its accessible name. */
  readonly timing?: ReactElement | null;
  readonly open: boolean;
  readonly onToggle: () => void;
}

/** A thinking block as a work-row-style line: "Thinking…" while it streams, "Thought" when done,
 * opening to the thinking text at 12px in muted ink. Unlike a work group's cards, the text is
 * rendered only while open -- it is Markdown, and nothing reads a collapsed thought from the DOM.
 *
 * Nothing on the wire carries a thinking DURATION (`ChatItem`'s `assistant`/`streaming` variants
 * hold `thinking` text and nothing else, and there is no per-block timestamp pair to subtract),
 * so the label says "Thought", not "Thought for 12s": it degrades to what is true rather than
 * inventing the figure. */
export function ThinkingRowView({ text, streaming, timing, open, onToggle }: ThinkingRowViewProps): ReactElement {
  return (
    <div data-thinking-block={streaming ? "streaming" : "done"} data-thinking-open={open}>
      <div className="flex flex-wrap items-center gap-x-3">
        <div className="min-w-[120px] flex-1">
          {workRowHeader({ open, onToggle, icon: streaming ? runningIcon() : workIcon(), label: streaming ? "Thinking…" : "Thought" })}
        </div>
        {timing}
      </div>
      {open ? (
        <div className="mt-1 pl-7 text-[12px] leading-[18px] text-muted">
          <AssistantProseText text={text} />
        </div>
      ) : null}
    </div>
  );
}

function ThinkingRow(props: Pick<ThinkingRowViewProps, "text" | "streaming" | "timing">): ReactElement {
  const [open, setOpen] = useState(false);
  return <ThinkingRowView {...props} open={open} onToggle={() => setOpen((prev) => !prev)} />;
}

/** The collapsed note both origin notes that collapse share: a muted button `> <label>` and, once
 * clicked, the full SANITIZED text under it, `data-origin` naming the kind for a test. A plain
 * function, called directly (the `workRowHeader` shape): the open state lives in the two small
 * components below, each with its own `useState`, and this is only the markup they both draw. */
function collapsedOriginNote({
  origin,
  label,
  expanded,
  onToggle,
  text,
  images,
  context,
}: {
  readonly origin: "skill" | "synthetic";
  readonly label: string;
  readonly expanded: boolean;
  readonly onToggle: () => void;
  readonly text: string;
  readonly images: readonly ChatImage[];
  readonly context: ImageRenderContext;
}): ReactElement {
  return (
    <div role="listitem" data-chat-kind="origin_note" data-origin={origin} className="flex flex-col items-start gap-1">
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={expanded}
        aria-label={`toggle ${label}`}
        className={`flex items-center gap-1.5 rounded-chip text-left hover:text-body ${NOTE}`}
      >
        {/* The focus ring is the global `:focus-visible` outline in `index.css`; nothing here
            suppresses it. */}
        <IconChevronRight
          size={NOTE_ICON_SIZE}
          strokeWidth={ICON_STROKE}
          aria-hidden="true"
          className={`shrink-0 transition-transform duration-(--dur-fast) ease-(--ease) ${expanded ? "rotate-90" : ""}`}
        />
        {label}
      </button>
      {expanded ? (
        <div className="rounded-card bg-surface-card px-3 py-2 text-[12px] leading-[18px] text-muted">
          <ProseText text={text} />
          <ChatImages images={images} context={context} />
        </div>
      ) : null}
    </div>
  );
}

/** A `UserOrigin::Skill` origin note (skills.md §10.1, §10.2, skills-plan.md Task 16): renders
 * COLLAPSED by default -- a muted line `> skill: <name> (<size>)` -- with the full, SANITIZED body
 * reachable by a click, `data-origin="skill"` naming the kind for a test. The TUI's own
 * `OriginNote` arm (`crates/tui/src/render.rs`) collapses identically but has no expand
 * affordance at all (a terminal has no click); this is the web-only enhancement
 * web-client.md §7.3/skills.md §10.2 both anticipate -- a catalog or an expanded body can run to
 * hundreds of tokens, so showing it unconditionally would bury the transcript, but a GUI can
 * offer to show it on demand where a TUI cannot. The body reuses `ProseText` (the same sanitizer
 * profile every other user-authored transcript surface gets, `"prose"`) -- skill bodies are
 * untrusted repository-controlled input reaching a render surface (skills.md §10.2's own words),
 * so S1/S3(-ZWJ) apply exactly as they do to a typed message; `dangerouslySetInnerHTML` is never
 * reached (Global Constraint 22). The body is rendered only while open, so a collapsed note's
 * text is not in the DOM (`skills.spec.ts` asserts exactly that). */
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
  return collapsedOriginNote({
    origin: "skill",
    label: skillNoteLabel(text),
    expanded,
    onToggle: () => setExpanded((prev) => !prev),
    text,
    images,
    context,
  });
}

/** The MCP tool catalog (mcp.md §15.2), collapsed the way the skill catalog is: `> MCP tools
 * (<size>)`, and the whole message -- every server and tool the daemon told the model about --
 * behind the click. It is text servers wrote (descriptions, names), so it crosses the same
 * `prose` sanitizer as a skill body, and it is not in the DOM until opened. `data-origin` stays
 * `synthetic`, which is what the message's origin is; the label is what names the kind. */
function McpToolsOriginNote({
  text,
  images,
  context,
}: {
  readonly text: string;
  readonly images: readonly ChatImage[];
  readonly context: ImageRenderContext;
}): ReactElement {
  const [expanded, setExpanded] = useState(false);
  return collapsedOriginNote({
    origin: "synthetic",
    label: mcpToolsNoteLabel(text),
    expanded,
    onToggle: () => setExpanded((prev) => !prev),
    text,
    images,
    context,
  });
}

/** What the agent-message card needs to name whose message it is (`agentMessage.ts`'s
 * `agentMessageLabel`): the transcript's own items, to find the `task` card that spawned the
 * child, and `ui/App.tsx`'s roster lookup for its title. */
interface AgentLabelContext {
  readonly items: readonly ChatItem[];
  readonly titleFor: ((id: SessionId) => string | null) | undefined;
}

/** What a child-result block says when the child left no final text. */
const NO_FINAL_MESSAGE = "(no final message)";

/** A wire origin as words: `follow_up` -> `follow up`. */
function originLabel(origin: string): string {
  return origin.replaceAll("_", " ");
}

type Renderers = { readonly [K in ChatItem["kind"]]: (item: Extract<ChatItem, { kind: K }>) => ReactElement };

/** Builds the per-item render table fresh for each `Transcript` render, closing over `context`
 * (gui.md §8 item 7, batch G2) -- the same total, mapped-type shape `RENDER` always was
 * (Global Constraint 16(a) stays intact: a seventeenth `ChatItem` kind is still a compile error on
 * this object literal), just no longer a MODULE-level constant, since the three image-bearing
 * kinds now need `context` to decide `<img>` vs placeholder. Rebuilding a handful of closures
 * once per render is the same cost every other inline JSX callback in this file already pays.
 *
 * "Who said this" reads from the row's own shape: the user's turns are right-aligned blue pills,
 * agent prose is plain text on the page, a background agent's result is a red card, and meta rows
 * are quiet muted lines. Kind exhaustiveness never depended on that; this mapped type is the
 * compile-time guarantee.
 *
 * `diffContext` (Task 12) is the same shape one field over: `workspace_snapshotted` is the only
 * kind that needs it, mirroring how the three image-bearing kinds are the only ones that need
 * `context`. `onWatch` (subagents-plan.md Task 10, subagents.md §10.1 item 3) is narrower still:
 * only `tool` needs it, and unlike the two contexts above it is a bare callback, not a lookup --
 * `ui/App.tsx` already has one shape of it (`ui/Sidebar.tsx`'s own `onSwitch`, both wired to the
 * identical `switch_session` `AppEvent`), so this is that same function passed one layer deeper
 * rather than a new context object invented for a single field. `agent` serves only the
 * agent-message card's label. */
function buildRenderers(
  context: ImageRenderContext,
  diffContext: DiffRenderContext,
  onWatch: (session: SessionId) => void,
  agent: AgentLabelContext,
  messages: MessageActionsRender | undefined,
  activity: ActivityLineProps | null,
): Renderers {
  // Join by turn, never by proximity. Retain the snapshot row and its original
  // sequence coordinate, including when a turn stopped without a final answer.
  const answers = new Map<TurnId, ChatItem>();
  const evidence = new Map<ChatItem, NonNullable<WorkspaceSnapshottedItem["verification"]>>();
  for (const row of agent.items) {
    if (row.kind === "assistant" && row.answerTurn !== undefined) answers.set(row.answerTurn, row);
    if (row.kind === "workspace_snapshotted" && row.verification) {
      const answer = answers.get(row.turn);
      if (answer) evidence.set(answer, row.verification);
    }
  }
  return {
    user: (item) => {
      // FORK AND REWIND (the T1c brief): only a message that opened a turn carries `turn` -- a
      // pending or failed echo and a steer do not -- so only those get the control, and a row without
      // one is drawn exactly as it always was.
      const turn = item.turn;
      const actions =
        messages !== undefined && turn !== undefined ? (
          <MessageActions states={messages.statesFor(turn)} onFork={() => messages.onFork(turn)} onRewind={() => messages.onRewind(turn)} />
        ) : null;
      // Beside the control the row is a `justify-end` flex line, which already right-aligns the pill:
      // the pill's own auto left margin would instead swallow the free space and strand the control at
      // the far left of the column, away from the message it acts on. The wrapper is `w-full`, not
      // shrink-to-fit, for the other reason: the pill's `max-w-[75%]` is a share of ITS container, and
      // in an auto-width wrapper that share would be taken of the pill's own width and wrap every
      // message.
      const pill = actions === null ? USER_BUBBLE : USER_BUBBLE_SHAPE;
      const bubble = (
        // A pending echo trails an ellipsis at the pill's bottom edge: `ProseText` draws block
        // lines, so a bare span after them would sit alone on a line of its own.
        <div className={item.echo === "pending" ? `${pill} flex items-end gap-1` : pill}>
          <div className="min-w-0">
            <ProseText text={item.text} />
          </div>
          {item.echo === "pending" ? <span aria-hidden="true">…</span> : null}
        </div>
      );
      return (
        <div role="listitem" data-chat-kind="user" data-echo={item.echo} data-message-turn={turn} className="flex flex-col items-end gap-1.5">
          <ChatImages images={item.images} context={context} className="justify-end" />
          {actions === null ? bubble : <div className="group flex w-full items-center justify-end gap-1.5">{actions}{bubble}</div>}
          {item.echo === "failed" ? (
            <span role="alert" className="text-[11px] text-danger">
              (not delivered)
            </span>
          ) : null}
        </div>
      );
    },
    origin_note: (item) => {
      // skills.md §10.1/§10.2 (skills-plan.md Task 16): `UserOrigin::Skill` renders collapsed,
      // through its own component.
      if (item.origin === "skill") {
        return <SkillOriginNote text={item.text} images={item.images} context={context} />;
      }
      // mcp.md §15.2: the one synthetic note that is the MCP tool catalog collapses the same way.
      // Every other synthetic note falls through to the muted line below, unchanged.
      if (isMcpToolsNote(item.origin, item.text)) {
        return <McpToolsOriginNote text={item.text} images={item.images} context={context} />;
      }
      // A steer is the person's own typed line, so it is the same blue pill, captioned.
      // (`projection/chat.ts` folds `Steer` into the ordinary `user` item -- see
      // `confirmOrPushUser` -- so this arm is the one place a note could carry that origin.)
      if (item.origin === "steer") {
        return (
          <div role="listitem" data-chat-kind="origin_note" data-origin="steer" className="flex flex-col items-end gap-1.5">
            <ChatImages images={item.images} context={context} className="justify-end" />
            <div className={USER_BUBBLE}>
              <ProseText text={item.text} />
            </div>
            <span className="text-[11px] text-faint">steered</span>
          </div>
        );
      }
      // A background child's result arrives as a follow-up whose text begins with a child-result
      // header (`agentMessage.ts`): one card per child block, each under its own red label. A
      // follow-up that does not parse falls through to the muted note below, as today.
      const results = item.origin === "follow_up" ? parseChildResults(item.text, knownChildIdsOf(agent.items)) : null;
      if (results !== null) {
        return (
          <div role="listitem" data-chat-kind="origin_note" data-origin="follow_up" className="flex flex-col gap-3">
            {results.map((result, i) => {
              // The label is text a model wrote (a task description, or a title derived from the
              // prompt a model wrote for the child), so it crosses the sanitizer like every other
              // model-written string on this surface.
              const label = sanitize(agentMessageLabel(result.session, agent.items, agent.titleFor), "strict").text;
              const suffix = outcomeSuffix(result.outcome);
              return (
                // Blocks have no other stable identity than their position within one message.
                <div key={i} data-agent-message={result.session} data-agent-outcome={result.outcome} className="flex flex-col gap-1.5">
                  <div className="flex items-center gap-1.5 text-[11px] font-semibold text-danger">
                    <IconAgents size={AGENT_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0" />
                    <span className="min-w-0 truncate">
                      Agent message · {label}
                      {suffix.length > 0 ? <span className="font-normal">{suffix}</span> : null}
                    </span>
                  </div>
                  <div className="max-w-[88%] rounded-[14px] bg-danger px-[14px] py-[10px] text-on-accent whitespace-pre-wrap">
                    <ProseText text={result.body.length > 0 ? result.body : NO_FINAL_MESSAGE} />
                  </div>
                </div>
              );
            })}
          </div>
        );
      }
      // Every other origin (`synthetic`, `project_instructions`, an unparsed `follow_up`): one
      // muted line, led by what kind of message it is in plain words. No eyebrow.
      return (
        <div role="listitem" data-chat-kind="origin_note" data-origin={item.origin} className={`flex items-start gap-1.5 ${NOTE}`}>
          <span className="shrink-0 text-faint">{originLabel(item.origin)} ·</span>
          <div className="min-w-0">
            <ProseText text={item.text} />
            <ChatImages images={item.images} context={context} />
          </div>
        </div>
      );
    },
    assistant: (item) => {
      const verification = evidence.get(item);
      return (
        <div role="listitem" data-chat-kind="assistant" data-partial={item.partial} className="flex flex-col gap-2">
          {verification ? (
            <>
              <VerificationCard evidence={verification} onReuse={diffContext.onReuseChecks} />
              <span className="text-[11px] font-medium text-muted">Model response</span>
            </>
          ) : null}
          {item.thinking.length > 0 ? <ThinkingRow text={item.thinking} streaming={false} /> : null}
          {item.text.length > 0 ? (
            <div className={PROSE}>
              <AssistantProseText text={item.text} />
            </div>
          ) : null}
          <ChatImages images={item.images} context={context} />
        </div>
      );
    },
    streaming: (item) => (
      // An empty placeholder (no thinking, no text yet) is hidden by its row wrapper
      // (`isEmptyStreaming`); once thinking or text arrives it becomes a real row.
      <div role="listitem" data-chat-kind="streaming" aria-busy="true" className="flex flex-col gap-2">
        {item.thinking.length > 0 ? (
          <ThinkingRow
            text={item.thinking}
            streaming={item.text.length === 0 && activity?.request.phase !== "tool_args"}
            timing={item === agent.items.at(-1) && activity?.request.phase === "thinking" ? <ModelActivityLine {...activity} /> : null}
          />
        ) : null}
        {item.text.length > 0 ? (
          <div className={PROSE}>
            <AssistantProseText text={item.text} />
          </div>
        ) : null}
      </div>
    ),
    tool: (item) => (
      <div role="listitem">
        <ToolCard card={item.card} onWatch={onWatch} />
        {/* auto-mode-plan.md Task 9 (auto-mode.md §8.6's honesty item 6): the per-card "ran
            unasked" tag -- fixed text, never server-authored prose (so no `sanitize` call, the
            same "closed, client-authored vocabulary" reasoning `permission_mode_changed`'s own
            comment below gives for `from`/`to`/`pending`), a STANDING fact about how this call
            ran rather than something happening. `projection/chat.ts`'s
            `ToolCard.ranUnaskedInAuto` is the one field this reads; it is already scoped to
            `name === "bash"` and to the mode folded at `tool_call_dispatched` time, so this
            component makes no decision of its own beyond "render the tag when true." */}
        {item.card.ranUnaskedInAuto ? (
          <div
            data-ran-unasked-auto="true"
            className="mt-1.5 inline-flex w-fit items-center rounded-full border border-rule px-2 py-0.5 text-[11px] text-muted"
          >
            auto · sandboxed · offline
          </div>
        ) : null}
      </div>
    ),
    session_start: (item) => (
      <div role="listitem" data-chat-kind="session_start" className={NOTE}>
        session started · {item.tools} tools
      </div>
    ),
    compacted: (item) => (
      // `strict` (Task 12): `causeText` embeds a server-authored model name or filesystem path
      // for two of its three causes.
      //
      // compaction-plan.md Task 12: `data-strategy` names which tier ran ("prune"/"summarize"),
      // or "none" for the pre-existing, unrelated `oversized_output` eviction cause (`strategyOf`'s
      // own doc, `projection/chat.ts`) -- one muted line like every other meta row. The strategy
      // does not print in the visible sentence (`causeText` already says what happened in plain
      // words, so a trailing "(prune)"/"(summarize)" would be log vocabulary redundant with it);
      // it stays a `data-strategy` attribute only, for a test or a stylesheet to key off of.
      <div role="listitem" data-chat-kind="compacted" data-strategy={item.strategy ?? "none"} className={NOTE}>
        context compacted — {sanitize(causeText(item.cause), "strict").text}
      </div>
    ),
    // compaction-plan.md Task 12 (compaction.md §9.1 item 3): the quiet, honest in-progress
    // status a `CompactionStarted` with no terminator yet projects to -- the same muted-line idiom
    // as `compacted`/`session_start`, plus the app's spinner for an in-flight state. "No lying
    // spinner" (t3code's own ruling, `ChatItem`'s own `"compacting"` doc): this row says what is
    // happening, not a generic busy indicator.
    compacting: () => (
      <div role="listitem" data-chat-kind="compacting" aria-busy="true" className={`${NOTE} flex items-center gap-1.5`}>
        <IconSpinner size={NOTE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-live motion-safe:animate-spin" />
        compacting context…
      </div>
    ),
    turn_note: (item) => (
      <div role="listitem" data-chat-kind="turn_note" data-turn-end-reason={item.reason} className={NOTE}>
        {turnNoteText(item.reason)}
      </div>
    ),
    workspace_snapshotted: (item) => (
      <div role="listitem">
        <DiffPanel item={item} showVerification={!answers.has(item.turn)} comparison={diffContext.comparison} onReuseChecks={diffContext.onReuseChecks} diffState={diffContext.diffFor(item.turn)} onViewDiff={() => diffContext.onFetchDiff(item.turn)} />
        <TestComparison context={diffContext} item={item} control={diffContext.comparison} />
      </div>
    ),
    // mcp-plan.md Task 15 (mcp.md §5.3, §8.3, Constraint 20): the same muted-line idiom as
    // `session_start`/`compacted`/`turn_note` (`NOTE`) -- a system fact about a configured
    // server, not speech. `sanitize(..., "strict")` runs on BOTH lines: the first line embeds
    // `server_name`/`server_version`/`reason`/`detail` (`mcpStatusText`, all server- or config-
    // authored), and `mcpDefinitionChangedText` embeds `toolNames` -- the exact field list
    // Constraint 20 names, so every one of those crosses the sanitizer at this render surface
    // before it ever reaches markup; `dangerouslySetInnerHTML` is never reached (Constraint 20's
    // ban, unconditionally true of this whole file). The second line renders only when
    // `definitionChanged` is `true` (§2.7's re-ask evidence) -- `role="alert"` and the warning
    // icon match `warning`'s own treatment below, since a definition drift is exactly that: a
    // fact worth a person's attention, not a passive status line.
    mcp_server_observed: (item) => (
      <div role="listitem" data-chat-kind="mcp_server_observed" data-mcp-status={item.status.status} className={NOTE}>
        <div>{sanitize(`${item.server}: ${mcpStatusText(item.status)}`, "strict").text}</div>
        {item.definitionChanged ? (
          <div role="alert" className="flex items-center gap-1.5 text-body">
            <IconWarning size={NOTE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-danger" />
            {sanitize(mcpDefinitionChangedText(item.toolNames), "strict").text}
          </div>
        ) : null}
      </div>
    ),
    // hooks-plan.md Task 9 (hooks.md §7.3, Global Constraint 22): form copied from
    // `mcp_server_observed` immediately above -- the same muted-line idiom (`NOTE`), the same
    // "both lines cross the sanitizer at this render surface" discipline (a hook's stdout/stderr
    // is exactly as untrusted as an MCP server's self-reported name/detail), and the same
    // second-line gate shape (`mcp_server_observed`'s `definitionChanged` boolean here is
    // `decision === "deny" || decision === "ask"`, hooks.md §7.3's own ruling: the second line
    // appears only when the hook actually changed the outcome). `data-hook-decision` is this
    // row's status-tag attribute, mirroring `data-mcp-status` above.
    hook_settled: (item) => (
      <div role="listitem" data-chat-kind="hook_settled" data-hook-decision={item.decision} className={NOTE}>
        <div>{sanitize(`${item.handler}: ${hookOutcomeSentence(item.outcome, item.decision)}`, "strict").text}</div>
        {item.decision === "deny" || item.decision === "ask" ? (
          <div role="alert" className="flex items-center gap-1.5 text-body">
            <IconWarning size={NOTE_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-danger" />
            {sanitize(hookReasonText(item.reason), "strict").text}
          </div>
        ) : null}
      </div>
    ),
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.3, §5.4, Global Constraint 22):
    // the same muted-line idiom as `turn_note`/`session_start` (`NOTE`) -- no `sanitize`
    // call, mirroring `turn_note` immediately above rather than `hook_settled`/
    // `mcp_server_observed`: `from`/`to`/`pending` are all closed, client-authored vocabulary
    // (a three-arm wire enum and a boolean), never server-supplied prose, so there is nothing here
    // for the sanitizer to catch. `data-pending` lets a test (or a future stylesheet) key off
    // the in-force-vs-deferred state without parsing the sentence.
    permission_mode_changed: (item) => (
      <div role="listitem" data-chat-kind="permission_mode_changed" data-pending={item.pending} className={NOTE}>
        {permissionModeChangedText(item.from, item.to, item.pending)}
      </div>
    ),
    notice: (item) => (
      <div role="listitem" data-chat-kind="notice" className={NOTE}>
        {sanitize(item.text, "strict").text}
      </div>
    ),
    warning: (item) => (
      // `strict` (Task 12): every one of these strings originates from a journal event's own
      // server-authored `error`/`detail` field -- "every error message" is one of Task 12's own
      // named `strict` surfaces, verbatim.
      <div role="listitem" data-chat-kind="warning" className="text-[13px] leading-[18px]">
        {/* Severity reads from the icon and from how much of the line is coloured: a warning
            marks itself with a danger-coloured triangle and keeps its sentence in body ink; an
            `error` below takes the danger colour for the whole line. One ladder, two rungs, no
            third accent invented for the middle. */}
        <span role="alert" className="flex items-start gap-1.5 text-body">
          <IconWarning size={AGENT_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="mt-[3px] shrink-0 text-danger" />
          <span className="min-w-0">{sanitize(item.text, "strict").text}</span>
        </span>
      </div>
    ),
    error: (item) => (
      <div role="listitem" data-chat-kind="error" className="text-[13px] leading-[18px]">
        <span role="alert" className="flex items-start gap-1.5 text-danger">
          <IconClose size={AGENT_ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="mt-[3px] shrink-0" />
          <span className="min-w-0">{sanitize(item.error.message, "strict").text}</span>
        </span>
      </div>
    ),
  };
}

export interface TranscriptProps {
  readonly introduction?: ReactElement | null;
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
  // The two props below arrived with the macOS-native restyle's T3
  // (docs/plans/ui-mac-native-plan.md), threaded through `ui/App.tsx` ahead of this file's own
  // restyle so that task never had to touch the shell. Both are OPTIONAL.
  /** `turnIsRunning(state)` for the session on screen -- true whenever a turn is genuinely
   * running, whether THIS client's own slot is occupied or another connected client started it.
   * The muted "Thinking…" line closes the column while it is true and nothing on screen already
   * says what the turn is doing (`workGroups.ts`'s `showThinkingIndicator`). */
  readonly running?: boolean;
  readonly retrying?: boolean;
  readonly activity?: ActivityLineProps | null;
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
  /** The fork and rewind actions on a human message (the T1c brief). Absent: no message carries a
   * control, which is how every pre-existing caller (this file's own tests, `TranscriptList`'s direct
   * calls) renders exactly as before. Which items may be chosen is `ui/rewindModel.ts`'s table, fed by
   * {@link running} and the snapshots in {@link items}. */
  readonly messageActions?: MessageActionsContext | undefined;
  /** This session's fork divider, when it began as a fork (`SessionSummary.forked_from`); absent or
   * `null` for every other session. */
  readonly forkMark?: ForkMark | null | undefined;
}

/** WHICH ROW IS LIVE: the row carrying `data-live="true"`. Derived from the item ALONE -- no turn
 * state is threaded in -- because the three things that can honestly be called in flight are all
 * visible in the projection itself: a `streaming` reply the server has not closed, the
 * `compacting` placeholder between a `CompactionStarted` and its terminator, and a tool card still
 * `running`. Each of those is cleared by an event, so the mark goes away because the LOG says it
 * stopped, never because a timer expired.
 *
 * A pending local echo is deliberately NOT live, though it is "unresolved": nothing is happening
 * in the harness yet -- the frame may not even have left (`ChatLog.pushPendingEcho`'s own doc) --
 * and live means happening, not waiting.
 *
 * Exported so `Transcript.test.ts` can assert it directly: a total, pure function of a `ChatItem`,
 * the same shape `causeText`/`mcpStatusText` above are exported for. */
export function isInFlight(item: ChatItem): boolean {
  if (item.kind === "tool") {
    return item.card.state.kind === "running";
  }
  return item.kind === "streaming" || item.kind === "compacting";
}

/** A `streaming` row with no thinking and no text yet -- the bare placeholder between a request
 * starting and its first delta. It draws nothing, and its row wrapper is `hidden` so that even the
 * wrapper stays out of the column's spacing (an empty block is still a flex item with a gap on
 * each side): the muted "Thinking…" line at the end of the column says the turn is working, and
 * the row becomes a real one the moment thinking or text arrives. */
function isEmptyStreaming(item: ChatItem): boolean {
  return item.kind === "streaming" && item.thinking.length === 0 && item.text.length === 0;
}

/** Everything {@link TranscriptList} needs beyond {@link TranscriptProps} in order to render the
 * follow-live scroll container and the jump-to-latest button -- all three OPTIONAL, and all three
 * plain data, never a hook call. This is what keeps `TranscriptList` itself hook-free
 * (`Transcript.test.ts`'s own header doc: "calling it directly is legitimate rather than a
 * trick") while still letting the real, mounted tree get real scroll behaviour: `Transcript`
 * below owns every hook this needs and hands the RESULTS down as these three props, the same
 * "the wrapper owns state, the leaf only renders it" split `ui/Transcript.tsx`'s own
 * `ImageRenderContext`/`DiffRenderContext` already establish for `ui/App.tsx` one layer up. */
export interface TranscriptListProps extends TranscriptProps {
  readonly firstItem?: number;
  readonly showEarlier?: () => void;
  /** The scroll container's own DOM node. `undefined` in a layer-1 test (`rows()` in
   * `Transcript.test.ts`) -- React accepts `ref={undefined}` on a host element exactly as
   * happily as it accepts a real `RefObject`, so no test needs to fabricate one. */
  readonly scrollContainerRef?: Ref<HTMLElement | null> | undefined;
  /** The `<section>`'s own `onScroll`. `undefined` in a layer-1 test, for the identical reason. */
  readonly onScroll?: (() => void) | undefined;
  /** The jump-to-latest button: `visible` and its click handler, computed by `ui/scrollFollow.ts`
   * one layer up. `undefined`/`null` (a layer-1 test passes neither) renders no button at all --
   * the honest markup for a render with no real scroll container to be near the bottom of. */
  readonly jumpToLatest?: { readonly visible: boolean; readonly onClick: () => void } | undefined;
}

/** THE TRANSCRIPT'S MARKUP -- the column of rows and (when asked) the jump-to-latest button. Calls
 * NO HOOK OF ITS OWN, which is what makes `Transcript.test.ts` calling this directly as a plain
 * function (`TranscriptList({ items, imageContext, diffContext, onWatch })`, every scroll prop
 * left `undefined`) legitimate rather than a trick -- the same discipline that file's own header
 * doc already states (Global Constraint 13, `vitest.config.ts`'s `environment: "node"`). The
 * stateful pieces -- a work group's open state, a thinking row's, a skill note's -- are nested
 * COMPONENTS, referenced as elements and never called here; a group's tool rows are built HERE
 * and handed to it as children, so a test walking this function's tree meets every row's
 * `data-seq` and `data-live`. `ui/App.tsx` never renders this directly; it renders
 * {@link Transcript} below, which supplies the three scroll props from real hooks. */
export function TranscriptList({
  items,
  firstItem = 0,
  showEarlier,
  imageContext,
  diffContext,
  onWatch,
  introduction,
  running = false,
  retrying = false,
  activity,
  titleFor,
  scrollContainerRef,
  onScroll,
  jumpToLatest,
  hidden,
  messageActions,
  forkMark,
}: TranscriptListProps): ReactElement {
  // One pass over the rows for every captured snapshot (`capturedRoots`), so a render that asks about
  // every human message scans once rather than once per message. Skipped entirely with no actions.
  const roots = messageActions === undefined ? null : capturedRoots(items);
  const messages: MessageActionsRender | undefined =
    messageActions === undefined || roots === null
      ? undefined
      : {
          statesFor: (turn) => messageActionsFor({ turnRunning: running, snapshotCaptured: roots.has(turn) }),
          onFork: messageActions.onFork,
          onRewind: messageActions.onRewind,
        };
  const live = running && !hidden ? activity ?? null : null;
  const last = items.at(-1);
  const inlineTiming = live?.request.phase === "thinking" && last?.kind === "streaming" && last.thinking.length > 0;
  const renderTable = buildRenderers(imageContext, diffContext, onWatch, { items, titleFor }, messages, live);

  /** One row: a wrapper carrying the coordinate attributes, around the item's own markup. The
   * cast narrows `renderTable`'s per-key handler back to the general shape TypeScript can call
   * with a runtime-computed key -- `renderTable` itself stays a real mapped type (Global
   * Constraint 16(a)), so a missing/extra key is still a compile error on `buildRenderers`'s own
   * object literal; only the CALL SITE needs this widening. `data-seq` is simply absent for a row
   * no journal event backs (`ChatItem.seq`'s own doc: React drops an `undefined` attribute), so
   * "no coordinate" is readable in the DOM as absence rather than as a `0` that would name the
   * Preamble. `role="presentation"` keeps `role="list"` -> `role="listitem"` ownership intact
   * across the wrapper: it is pure structure, and without it the list's own children would be
   * anonymous generics rather than its items. */
  const renderRow = (item: ChatItem, key: string): ReactElement => {
    const render = renderTable[item.kind] as (i: ChatItem) => ReactElement;
    // A fresh session can contain several permission choices. Keep only the
    // latest next to the first draft. All rows return with the first turn.
    const olderChoice = !!introduction && item.kind === "permission_mode_changed" && item !== items.at(-1);
    return (
      <div key={key} role="presentation" data-seq={item.seq} data-live={isInFlight(item) ? "true" : undefined} hidden={isEmptyStreaming(item) || olderChoice}>
        {item.kind === "session_start" && introduction
          ? <div role="listitem" data-chat-kind="session_start">{introduction}</div>
          : render(item)}
      </div>
    );
  };

  // Chat items have no stable id of their own (a tool card resolving in place keeps its
  // POSITION, not a generated key): a lone item is keyed by its index in `items`, a group by its
  // first call's id, which does not move while the group grows at its tail.
  const rows: ReactElement[] = [];
  let position = firstItem;
  // THE FORK DIVIDER (the T1c brief): one thin muted line after the last row copied from the source
  // session, drawn once the first unit that reaches it has been pushed -- after a whole work group
  // rather than inside one, which a cut at a turn boundary never asks for anyway. A `role="listitem"`
  // inside the same presentation wrapper every row has, so the list's ownership stays intact; it has
  // no `data-seq` and no `data-chat-kind` (it is not a `ChatItem`), `data-fork-divider` is its hook.
  const dividerAt = forkMark === undefined || forkMark === null ? null : forkDividerIndex(items, forkMark.at);
  let dividerDrawn = dividerAt !== null && dividerAt < firstItem;
  const pushDividerIfReached = (): void => {
    if (dividerDrawn || dividerAt === null || forkMark === undefined || forkMark === null || position < dividerAt) {
      return;
    }
    dividerDrawn = true;
    rows.push(
      <div key="fork-divider" role="presentation">
        <div role="listitem" data-fork-divider={forkMark.at} className="flex items-center gap-3 text-[11px] leading-[14px] text-faint">
          <span aria-hidden="true" className="h-px min-w-4 flex-1 bg-rule" />
          {/* The label wraps rather than truncates: "everything above was copied" is the half that says what
              the line is for, and a narrow window would otherwise cut exactly that. */}
          <span className="min-w-0 text-center [overflow-wrap:anywhere]">{forkMark.label}</span>
          <span aria-hidden="true" className="h-px min-w-4 flex-1 bg-rule" />
        </div>
      </div>,
    );
  };
  if (firstItem > 0) {
    rows.push(
      <div key="earlier" role="listitem" className="text-center">
        <button type="button" className="text-[13px] text-muted hover:text-body hover:underline" onClick={showEarlier}>
          Show earlier messages
        </button>
      </div>,
    );
    pushDividerIfReached();
  }
  for (const unit of groupWork(items.slice(firstItem))) {
    if (unit.kind === "item") {
      rows.push(renderRow(unit.item, `item-${position}`));
      position += 1;
      pushDividerIfReached();
      continue;
    }
    // The label's tense follows the group: present participle while any call runs, past once none
    // does (`workLabel`'s own doc) -- the same `running` the header's spinner reads.
    const state = workState(unit.items);
    rows.push(
      <WorkGroup
        key={`work-${unit.items[0]?.seq ?? position}-${unit.id}`}
        id={unit.id}
        label={sanitize(workLabel(unit.items, { running: state.running }), "strict").text}
        state={state}
      >
        {unit.items.map((item) => renderRow(item, `${item.seq ?? position}-${item.card.call}`))}
      </WorkGroup>,
    );
    position += unit.items.length;
    pushDividerIfReached();
  }

  return (
    <section
      ref={scrollContainerRef}
      onScroll={onScroll}
      aria-label="transcript"
      role="list"
      hidden={hidden}
      className="slim-scroll flex-1 overflow-y-auto bg-surface-page"
    >
      <div className={"mx-auto flex w-full max-w-[800px] flex-col gap-[18px] px-[26px] pt-5 pb-6 max-sm:px-4" +
        (introduction ? " min-h-full justify-end text-center" : "")}>
        {rows}
        {live && !inlineTiming ? <ModelActivityLine {...live} /> : null}
        {!live && showThinkingIndicator(items, running) ? (
          <div data-thinking-indicator className="text-[13px] leading-[18px] text-muted motion-safe:animate-pulse">
            {retrying ? "Retrying…" : "Thinking…"}
          </div>
        ) : null}
      </div>
      {/* The jump-to-latest button (defect fix, follow-live auto-scroll): the reader scrolled up
          to read history, so nothing above yanked them back down (`followDecision`'s own "hold"
          branch) -- this is the one control that resumes following, appearing only once a real
          scroll-away is observed (`shouldShowJumpToLatest`'s own doc on why a fresh mount never
          flashes it) and disappearing the instant the reader is back at the bottom by hand.
          `data-jump-latest` is this affordance's own hook, mirroring every other Playwright
          target in this file (`data-seq`/`data-live`/`data-chat-kind`).

          It floats over the column: the wrapper is `sticky` to the scroll container's bottom edge
          and zero-height, so it neither takes room in the flow nor scrolls away with the content
          (an `absolute` child of a scrolling box moves WITH the content, which would carry the
          button off-screen exactly when it is wanted, after the reader has scrolled up). The
          button sits just above that edge, bottom-centre, which is just above the composer. */}
      {jumpToLatest?.visible === true ? (
        <div className="pointer-events-none sticky bottom-4 z-10 flex h-0 justify-center">
          <button
            type="button"
            data-jump-latest
            aria-label="jump to latest"
            onClick={jumpToLatest.onClick}
            className="pointer-events-auto flex h-7 w-7 -translate-y-full items-center justify-center rounded-full border border-rule bg-surface-page text-muted shadow-popover transition-colors duration-(--dur-fast) ease-(--ease) hover:text-body"
          >
            <IconChevronDown size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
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
  // Page by whole turns so a check never becomes separated from its answer.
  // Freeze the start while the reader is away from the live end.
  const [pages, setPages] = useState(1);
  const [pinned, setPinned] = useState<number | null>(null);
  const firstItem = Math.min(pinned ?? historyStart(items, pages), items.length);
  const anchor = useRef<{ height: number; top: number } | null>(null);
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
    setPinned(atBottom ? null : firstItem);
    setShowJumpToLatest(shouldShowJumpToLatest({ atBottom, userScrolledUp: userScrolledUpRef.current }));
  }, [firstItem]);

  /** Jumps to the live edge -- the jump-to-latest button's own click handler AND the mechanism
   * `followDecision === "scroll_to_bottom"` drives below. `behavior: "auto"` (an unconditional
   * instant jump) needs no `prefers-reduced-motion` branch to respect it: an instant jump has no
   * motion for a reduced-motion preference to reduce in the first place, which is the honest way
   * to satisfy that requirement rather than adding a `matchMedia` branch with nothing on the
   * other side of it. */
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
  function showEarlier(): void {
    const el = scrollRef.current;
    if (!el || firstItem === 0) return;
    anchor.current = { height: el.scrollHeight, top: el.scrollTop };
    setPages((value) => value + 1);
    setPinned(historyStart(items.slice(0, firstItem), 1));
  }
  useLayoutEffect(() => {
    const el = scrollRef.current;
    const before = anchor.current;
    if (!el || !before) return;
    el.scrollTop = before.top + el.scrollHeight - before.height;
    anchor.current = null;
    measureScroll();
  }, [firstItem, measureScroll]);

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
      firstItem={firstItem}
      showEarlier={showEarlier}
      onScroll={measureScroll}
      jumpToLatest={{ visible: showJumpToLatest, onClick: scrollToBottom }}
    />
  );
}
