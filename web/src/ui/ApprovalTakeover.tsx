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

import { ARGUMENT_BLOCK_STYLE, TAKEOVER_KEYDOWN_LISTENER_OPTIONS } from "../constants";
import type { PendingApproval, Sanitized } from "../runtime/store";
import { decisionForKeyEvent, escapedNoticeFor, NON_ASCII_WARNING, mergeSanitizeFlags, sanitize, singleArgumentText } from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";

/** Every server-authored string this panel renders, pre-sanitized -- the structural brand
 * boundary described in this file's header doc. `argumentText` is the WHOLE, UN-WRAPPED
 * argument (spec §7.2 item 2, F4/F3 fix, adversarial review 2026-08-29): the render path no
 * longer calls `wrap()` at all -- `ARGUMENT_BLOCK_STYLE`'s `white-space: pre-wrap` +
 * `overflow-wrap: anywhere` already wraps at the viewport with ZERO rewriting, whereas `wrap()`
 * (which splits on `/\s+/` and rejoins with single ASCII spaces) silently collapsed tabs,
 * dropped indentation, and rewrote U+00A0 to a plain space -- exactly the text a human is
 * approving. A single `Sanitized` field (rather than an array of wrapped `Sanitized` lines)
 * also removes the `as Sanitized[]` cast that used to punch through the brand here: `sanitize`
 * is the only producer of a `Sanitized` value, and nothing downstream re-casts one. */
export interface ApprovalPanelProps {
  readonly toolName: Sanitized;
  readonly argumentText: Sanitized;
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
  argumentText,
  summary,
  policy,
  callId,
  queuedCount,
  escapedNotice,
  nonAsciiWarning,
}: ApprovalPanelProps): ReactElement {
  return (
    <>
      {/* The armed state's eyebrow: a mono uppercase micro-label in the one attention colour
          (the redesign's grammar puts alert labels in `--font-label`, not the display serif --
          uppercase belongs to mono micro-labels only). */}
      <h2 data-approval-title="true" className="font-label text-xs tracking-[0.08em] text-heat uppercase">
        approval required{queuedCount > 0 ? ` (+${queuedCount} queued)` : ""}
      </h2>
      {/* 1. The tool name, prominent -- it is what tells a reader which argument matters. */}
      <p data-approval-role="tool-name" className="mt-2 font-label text-base">
        <strong className="text-strong">{toolName}</strong>
      </p>
      {/* 2. The arguments, in full: wrapped, scrollable, never truncated or ellipsised (S7). No
          `max-height` without a scrollbar, no `text-overflow`, no `-webkit-line-clamp` --
          `ARGUMENT_BLOCK_STYLE` is the object those three absences are asserted against
          directly, with no DOM, in `runtime/approvals.test.ts`. `argumentText` is rendered
          EXACTLY as `sanitize` produced it (F4 fix): no `wrap()` pass sits between them, so
          every tab, every U+00A0, and every original newline reaches the DOM byte-for-byte --
          `white-space: pre-wrap` is what turns that untouched text into a wrapped, scrollable
          block with no rewriting at all. The `className` below adds only paint (background,
          border, font) -- every property
          `ARGUMENT_BLOCK_STYLE` sets stays an inline `style`, so `runtime/approvals.test.ts`'s
          direct assertions against that object are untouched by this batch. */}
      <pre data-approval-role="arguments" style={ARGUMENT_BLOCK_STYLE} className="mt-2 rounded-chip border border-rule bg-surface-well p-2 font-label text-xs text-body">
        {argumentText}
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
      <p data-approval-role="policy" aria-label="policy reason" className="mt-2 font-body text-sm text-muted">
        {summary} <em>({policy})</em>
      </p>
      {/* 4. The call id, dim -- a correlation handle and nothing more. */}
      <p data-approval-role="call-id" className="mt-0.5 font-label text-xs text-body opacity-90">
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
    // `TAKEOVER_KEYDOWN_LISTENER_OPTIONS` (F7 fix, adversarial review 2026-08-29): pulled out
    // as a named, exported constant (`constants.ts`) specifically so `{ capture: true }`
    // surviving here is a fact `approvals.test.ts` can assert with NO DOM at all (Global
    // Constraint 13) -- a literal inline `{ capture: true }` at both call sites below is
    // exactly the shape a `capture: true` -> `capture: false` mutation (M18) can flip with no
    // test noticing, since nothing previously read this options object as data.
    document.addEventListener("keydown", handleKeyDown, TAKEOVER_KEYDOWN_LISTENER_OPTIONS);
    return () => document.removeEventListener("keydown", handleKeyDown, TAKEOVER_KEYDOWN_LISTENER_OPTIONS);
  }, [onDecide]);

  const toolName = sanitize(pending.prompt.name, "strict");
  const summary = sanitize(pending.prompt.summary, "strict");
  const policy = sanitize(pending.prompt.policy, "strict");
  const callId = sanitize(pending.prompt.call, "strict");
  const rawArgument = singleArgumentText(pending.prompt.name, pending.prompt.args);
  // Sanitize ONLY -- no `wrap()` pass (F4/F3 fix, adversarial review 2026-08-29): the render
  // path used to wrap AFTER sanitizing (so a marker's own characters counted toward the line
  // width and never split across two wrapped lines), but `wrap()`'s `/\s+/`-split-and-rejoin
  // silently collapsed tabs, dropped indentation, and rewrote U+00A0 to a plain ASCII space --
  // exactly the text a human is approving, and exactly the character S5's own warning tells
  // them to "check" after it has already been rewritten out from under them. `sanitize` alone
  // preserves every one of S2's protected whitespace characters (`\t`, `\n`) and every
  // codepoint it does not explicitly escape or flag verbatim; `ARGUMENT_BLOCK_STYLE`'s
  // `white-space: pre-wrap` + `overflow-wrap: anywhere` do the ONLY wrapping that happens now,
  // at render time, with zero rewriting.
  const sanitizedArgument = sanitize(rawArgument, "strict");

  const flags = mergeSanitizeFlags([toolName.flags, summary.flags, policy.flags, callId.flags, sanitizedArgument.flags]);

  return (
    // role="dialog" for accessibility; `data-approval-open` is this component's own Playwright
    // hook (the `data-approval` attribute on the app root, Constraint 23 mechanism 3, is
    // `ui/App.tsx`'s to set from `state.approvals.length`, not this component's).
    <section
      role="dialog"
      aria-modal="true"
      aria-label="approval required"
      data-approval-open="true"
      // THE ARMED STATE, as a colour field rather than a hairline: the whole takeover sits on
      // `--tint-heat` behind a full-strength `--heat` top border, so "the harness is waiting on
      // YOU" is visible in peripheral vision in both themes. ui-product-pass.md U2 names the
      // token directly (`--heat`) instead of through the `--accent` alias, because this is
      // precisely what the plan's heat rule licenses: an approval is the one thing the human must
      // DO. Same pixels, honest name.
      className="border-t-2 border-heat bg-tint-heat p-4"
    >
      <ApprovalPanel
        toolName={toolName.text}
        argumentText={sanitizedArgument.text}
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
      {/* The affirm action is the ONE token-driven primary in view (same `--btn-primary-*`
          grammar and two-move hover as the Send button -- `ui/Composer.tsx`'s comment); the
          other two are bordered secondaries, and deny's danger reads as `--bad` stroke and
          text -- never a red fill (both systems: colour-as-stroke for failure). */}
      <div role="group" aria-label="decision" className="mt-3 flex gap-2">
        <button
          type="button"
          onClick={() => onDecide("allow_once")}
          className="rounded-control border border-(--btn-primary-border) bg-(--btn-primary-bg) px-3 py-1.5 text-sm font-[600] text-(--btn-primary-fg) transition-colors duration-(--dur-fast) ease-(--ease) hover:border-(--accent-hover) hover:bg-[linear-gradient(color-mix(in_srgb,var(--accent)_12%,transparent),color-mix(in_srgb,var(--accent)_12%,transparent))]"
        >
          a — allow once
        </button>
        <button
          type="button"
          onClick={() => onDecide("allow_always")}
          className="rounded-control border border-rule-strong px-3 py-1.5 text-sm font-medium text-heat transition-colors duration-(--dur-fast) ease-(--ease) hover:border-heat"
        >
          A — allow always
        </button>
        <button
          type="button"
          onClick={() => onDecide("deny")}
          className="rounded-control border border-rule-strong px-3 py-1.5 text-sm font-medium text-bad transition-colors duration-(--dur-fast) ease-(--ease) hover:border-bad hover:bg-tint-bad"
        >
          d/Esc — deny
        </button>
      </div>
    </section>
  );
}
