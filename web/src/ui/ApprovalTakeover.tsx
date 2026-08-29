// The approval composer-takeover (Task 13; spec §7.1, §7.2, §7.4, §7.5; gui.md §4.5;
// server-crate.md §6.4.5a). "A pending approval replaces the input bar. The composer is not
// disabled beside a dialog; it is *gone*, and the approval occupies its place until it is
// answered" -- `ui/App.tsx` is the one place that decides Composer vs this component; this file
// has no composer-awareness of its own.
//
// THE SANITIZED BRAND, STRUCTURALLY (the packet's own ruling): `ApprovalPanelProps` below is
// typed entirely in `Sanitized` for every field that carries server-authored text. There is no
// path from a raw `string` to these props except through `sanitize(_, "strict")` -- passing
// `pending.prompt.name` directly, un-sanitized, is a COMPILE ERROR, not a review catch. This is
// what `ApprovalTakeover.test.ts`'s `@ts-expect-error` fixture proves against THIS component's
// own props (Task 12's sanitize.test.ts proves the same brand abstractly, against no particular
// consumer).
import type { ReactElement } from "react";
import { useEffect } from "react";

import type { PendingApproval, Sanitized } from "../runtime/store";
import { ARGUMENT_BLOCK_STYLE, decisionForKeyEvent, escapedNoticeFor, NON_ASCII_WARNING, mergeSanitizeFlags, sanitize, singleArgumentText, wrap } from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";

/** How many columns the wrapped argument block targets. PROVENANCE: NONE -- not a measured
 * value; a fixed, generous column count that reads comfortably on a typical composer-width
 * panel without depending on a live DOM measurement this layer cannot perform anyway (Global
 * Constraint 13: no jsdom at layer 1, and `wrap`'s own contract needs a concrete number
 * regardless of viewport). The CSS (`ARGUMENT_BLOCK_STYLE`'s `overflow-wrap: anywhere`) is what
 * keeps a narrower real viewport correct regardless of this constant's exact value. */
const ARGUMENT_WRAP_WIDTH = 100;

/** Every server-authored string this panel renders, pre-sanitized -- the structural brand
 * boundary described in this file's header doc. `argumentLines` is plural because the WHAT
 * (spec §7.2 item 2) is wrapped, never a single unbroken string. */
export interface ApprovalPanelProps {
  readonly toolName: Sanitized;
  readonly argumentLines: readonly Sanitized[];
  readonly summary: Sanitized;
  readonly policy: Sanitized;
  readonly callId: Sanitized;
  readonly queuedCount: number;
  readonly escapedNotice: string | null;
  readonly nonAsciiWarning: boolean;
}

/** Pure rendering only -- no keyboard handling, no sanitizing, nothing but spec §7.2's five
 * items, IN ORDER: the tool name (prominent), the arguments (full, wrapped, scrollable, never
 * truncated), the policy summary/label (de-emphasised), the call id (dim), and the three
 * decisions in a row the layout reserves so they can never be pushed off screen. */
export function ApprovalPanel({
  toolName,
  argumentLines,
  summary,
  policy,
  callId,
  queuedCount,
  escapedNotice,
  nonAsciiWarning,
}: ApprovalPanelProps): ReactElement {
  return (
    <>
      <h2 data-approval-title="true">
        approval required{queuedCount > 0 ? ` (+${queuedCount} queued)` : ""}
      </h2>
      {/* 1. The tool name, prominent -- it is what tells a reader which argument matters. */}
      <p data-approval-role="tool-name">
        <strong>{toolName}</strong>
      </p>
      {/* 2. The arguments, in full: wrapped, scrollable, never truncated or ellipsised (S7). No
          `max-height` without a scrollbar, no `text-overflow`, no `-webkit-line-clamp` --
          `ARGUMENT_BLOCK_STYLE` is the object those three absences are asserted against
          directly, with no DOM, in `runtime/approvals.test.ts`. */}
      <pre data-approval-role="arguments" style={ARGUMENT_BLOCK_STYLE}>
        {argumentLines.join("\n")}
      </pre>
      {nonAsciiWarning ? (
        <p role="note" data-sanitize-flag="non-ascii">
          {NON_ASCII_WARNING}
        </p>
      ) : null}
      {escapedNotice !== null ? (
        <p role="note" data-sanitize-flag="escaped">
          {escapedNotice}
        </p>
      ) : null}
      {/* 3. The policy summary and label, de-emphasised -- the WHY, which does not answer "what
          would run". */}
      <p data-approval-role="policy" aria-label="policy reason">
        {summary} <em>({policy})</em>
      </p>
      {/* 4. The call id, dim -- a correlation handle and nothing more. */}
      <p data-approval-role="call-id">
        <small>{callId}</small>
      </p>
    </>
  );
}

export interface ApprovalTakeoverProps {
  readonly pending: PendingApproval;
  /** How many MORE approvals sit behind this one -- `queue.length - 1`, computed by the caller
   * (`ui/App.tsx`) so this component never has to know about the whole queue, only the one it
   * is showing. */
  readonly queuedCount: number;
  readonly onDecide: (decision: ApprovalDecision) => void;
}

export function ApprovalTakeover({ pending, queuedCount, onDecide }: ApprovalTakeoverProps): ReactElement {
  // THE TAKEOVER OWNS THE KEYBOARD WHILE IT IS OPEN (Task 13's ruling, `session.rs:86-94`'s
  // ordering, verbatim): a DOCUMENT-level listener in the CAPTURE phase, so it is checked
  // before any other handler in the tree could see the key -- `ui/Composer.tsx` is not even
  // mounted while this component is (`ui/App.tsx`'s own branch), but a future overlay or model
  // picker (Task 15) must still lose to this one, and capture-phase is what guarantees that
  // regardless of mount order rather than relying on React's own event bubbling.
  useEffect(() => {
    function handleKeyDown(event: KeyboardEvent): void {
      // Ctrl+C (or Cmd+C) is left ALONE -- the browser's own copy, untouched
      // (`session.rs:80-82`'s Ctrl+C carve-out, mirrored) -- `decisionForKeyEvent` is what
      // encodes "any of Ctrl/Cmd/Alt held is a no-op regardless of which key," the exhaustive
      // key×modifier sweep Global Constraint 2 asks for, restated for a browser's own modifier
      // vocabulary and pinned with no DOM in `approvals.test.ts`.
      const decision = decisionForKeyEvent(event.key, { ctrl: event.ctrlKey, meta: event.metaKey, alt: event.altKey });
      if (decision === null) {
        // Every other key is a quiet no-op -- Enter included: no button is focused by default,
        // and Enter is not bound to any decision (Task 13's own ruling).
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      onDecide(decision);
    }
    document.addEventListener("keydown", handleKeyDown, { capture: true });
    return () => document.removeEventListener("keydown", handleKeyDown, { capture: true });
  }, [onDecide]);

  const toolName = sanitize(pending.prompt.name, "strict");
  const summary = sanitize(pending.prompt.summary, "strict");
  const policy = sanitize(pending.prompt.policy, "strict");
  const callId = sanitize(pending.prompt.call, "strict");
  const rawArgument = singleArgumentText(pending.prompt.name, pending.prompt.args);
  // Sanitize BEFORE wrapping (`runtime/approvals.ts`'s `singleArgumentText` doc): wrapping after
  // sanitizing means a marker's own characters count toward the line width like any other text,
  // and a marker never gets split across two wrapped lines.
  const sanitizedArgument = sanitize(rawArgument, "strict");
  const argumentLines = sanitizedArgument.text
    .split("\n")
    .flatMap((line) => wrap(line, ARGUMENT_WRAP_WIDTH)) as Sanitized[];

  const flags = mergeSanitizeFlags([toolName.flags, summary.flags, policy.flags, callId.flags, sanitizedArgument.flags]);

  return (
    // role="dialog" for accessibility; `data-approval-open` is this component's own Playwright
    // hook (the `data-approval` attribute on the app root, Constraint 23 mechanism 3, is
    // `ui/App.tsx`'s to set from `state.approvals.length`, not this component's).
    <section role="dialog" aria-modal="true" aria-label="approval required" data-approval-open="true">
      <ApprovalPanel
        toolName={toolName.text}
        argumentLines={argumentLines}
        summary={summary.text}
        policy={policy.text}
        callId={callId.text}
        queuedCount={queuedCount}
        escapedNotice={escapedNoticeFor(flags)}
        nonAsciiWarning={flags.nonAscii}
      />
      {/* 5. The three decisions, in a row the layout reserves so they can never be pushed off
          screen -- NO button carries `autoFocus` (Task 13's ruling: auto-focusing "Allow" would
          re-open the hole from the other side, an in-flight keystroke answering a prompt the
          human never looked at). No timed "mis-click guard" either -- a magic delay would be a
          constant with no provenance (Global Constraint 8). */}
      <div role="group" aria-label="decision">
        <button type="button" onClick={() => onDecide("allow_once")}>
          a — allow once
        </button>
        <button type="button" onClick={() => onDecide("allow_always")}>
          A — allow always
        </button>
        <button type="button" onClick={() => onDecide("deny")}>
          d/Esc — deny
        </button>
      </div>
    </section>
  );
}
