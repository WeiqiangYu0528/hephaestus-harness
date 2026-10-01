// The approval composer-takeover (Task 13; spec §7.1, §7.2, §7.4, §7.5; gui.md §4.5;
// server-crate.md §6.4.5a). "A pending approval replaces the input bar. The composer is not
// disabled beside a dialog; it is *gone*, and the approval occupies its place until it is
// answered" -- `ui/App.tsx` is the one place that decides Composer vs this component; this file
// has no composer-awareness of its own.
//
// THE macOS-NATIVE CARD (docs/plans/ui-mac-native-plan.md T6): the takeover sits in the composer's
// own slot, in the composer's own outer and card classes (`mx-auto max-w-[800px] px-[26px]`, a
// 16px-radius `bg-surface-card` card with the composer shadow), so answering an approval swaps one
// card for another and nothing around it moves. A header row (a warning glyph, "Approval needed",
// the tool's name in mono), the arguments in an inset mono well, the policy's reason, and three
// round buttons -- Allow once is the one accent-filled primary. Only the presentation changed:
// the keys (a / A / d / Esc), the capture-phase listener, the Sanitized brand, the untruncated
// scrollable arguments and every `data-*` / accessible-name hook below are exactly what they were.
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
import { ICON_STROKE, IconWarning } from "./icons";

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
 * items, IN ORDER: the tool name (in the header row, beside the title), the arguments (full,
 * wrapped, scrollable, never truncated), the policy summary/label (de-emphasised), the call id
 * (dim), and -- in `ApprovalTakeover` below -- the three decisions in a row the layout reserves
 * so they can never be pushed off screen. */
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
      {/* The header row: the accent warning glyph, the title in 13px semibold, and (item 1) the
          tool's name in muted mono -- it is what tells a reader which argument matters. The
          queued count is the text this heading has always carried, unchanged. The name is NOT
          truncated: it is part of what a human is approving, so a long one wraps rather than
          hides, the same stance the arguments below take. */}
      <div className="flex items-center gap-2">
        <IconWarning size={15} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-accent" />
        <h2 data-approval-title="true" className="shrink-0 text-[13px] leading-[18px] font-semibold text-strong">
          Approval needed{queuedCount > 0 ? ` (+${queuedCount} queued)` : ""}
        </h2>
        <p data-approval-role="tool-name" className="min-w-0 font-mono text-[12px] leading-[18px] text-muted [overflow-wrap:anywhere]">
          {toolName}
        </p>
      </div>
      {/* 2. The arguments, in full: wrapped, scrollable, never truncated or ellipsised (S7). No
          `max-height` without a scrollbar, no `text-overflow`, no `-webkit-line-clamp` --
          `ARGUMENT_BLOCK_STYLE` is the object those three absences are asserted against
          directly, with no DOM, in `runtime/approvals.test.ts`. `argumentText` is rendered
          EXACTLY as `sanitize` produced it (F4 fix): no `wrap()` pass sits between them, so
          every tab, every U+00A0, and every original newline reaches the DOM byte-for-byte --
          `white-space: pre-wrap` is what turns that untouched text into a wrapped, scrollable
          block with no rewriting at all. The `className` below adds only paint (an inset well,
          mono type) -- every property `ARGUMENT_BLOCK_STYLE` sets stays an inline `style`, so
          `runtime/approvals.test.ts`'s direct assertions against that object are untouched.
          Mono because this IS a command or a path, the one code surface on this card. */}
      <pre
        data-approval-role="arguments"
        style={ARGUMENT_BLOCK_STYLE}
        className="slim-scroll mt-2 rounded-[8px] bg-surface-well px-2.5 py-2 font-mono text-[12px] text-body"
      >
        {argumentText}
      </pre>
      {/* The honesty warnings (S5): `index.css`'s `[data-sanitize-flag]` rule keeps them visible
          and bordered; these classes set the card's own look -- a tinted-red 8px-rounded note. */}
      {nonAsciiWarning ? (
        <p role="note" data-sanitize-flag="non-ascii" className="mt-2 rounded-[8px] bg-tint-bad px-2.5 py-1.5 text-[12px] text-danger">
          {NON_ASCII_WARNING}
        </p>
      ) : null}
      {escapedNotice !== null ? (
        <p role="note" data-sanitize-flag="escaped" className="mt-2 rounded-[8px] bg-tint-bad px-2.5 py-1.5 text-[12px] text-danger">
          {escapedNotice}
        </p>
      ) : null}
      {/* 3. The policy summary and label, de-emphasised -- the WHY, which does not answer "what
          would run". */}
      <p data-approval-role="policy" aria-label="policy reason" className="mt-2 text-[12px] leading-[17px] text-muted">
        {summary} <em>({policy})</em>
      </p>
      {/* 4. The call id, dim -- a correlation handle and nothing more. It is an identifier, so mono. */}
      <p data-approval-role="call-id" className="mt-0.5 font-mono text-[11px] leading-[15px] text-muted">
        {callId}
      </p>
    </>
  );
}

/** The three decision buttons' shared geometry -- the same 28px round pill the composer's chips and
 * the model menu's confirm buttons use, 12px medium type, a colour transition only (nothing
 * scales or lifts). Each button adds its own fill/border/ink. */
const DECISION_BUTTON_CLASS =
  "inline-flex h-[28px] items-center gap-1.5 rounded-full px-3 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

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
    // The composer's own outer wrapper, so the takeover occupies exactly the slot the composer
    // did and nothing around it moves when one replaces the other.
    <div className="mx-auto w-full max-w-[800px] shrink-0 px-[26px] pt-[6px] pb-[15px]">
      {/* role="dialog" for accessibility; `data-approval-open` is this component's own Playwright
          hook (the `data-approval` attribute on the app root, Constraint 23 mechanism 3, is
          `ui/App.tsx`'s to set from `state.approvals.length`, not this component's). The card is
          the composer's own (a 16px-radius `bg-surface-card` card with a hairline border and the
          composer shadow) with a little more padding; what says "the harness is waiting on YOU" is
          the accent warning glyph in the header row and the one accent-filled button, not a tinted
          field. */}
      <section
        role="dialog"
        aria-modal="true"
        aria-label="approval required"
        data-approval-open="true"
        className="rounded-composer border border-rule-strong bg-surface-card p-[14px] shadow-composer"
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
            screen (it wraps rather than overflowing at a narrow width) -- NO button carries
            `autoFocus` (Task 13's ruling: auto-focusing "Allow" would re-open the hole from the
            other side, an in-flight keystroke answering a prompt the human never looked at). No
            timed "mis-click guard" either -- a magic delay would be a constant with no provenance
            (Global Constraint 8).

            Allow once is the ONE accent-filled primary in view; the other two are hairline
            secondaries, and Deny's danger is its ink (`text-danger`) -- never a red fill, which
            is reserved for the Stop control. The visible words are sentence case with the key
            shown beside them; the `aria-label`s keep the strings the e2e suite and Electron's
            menu look the buttons up by (`/allow once/`, `/allow always/`, `/deny/` -- lower-case,
            case-sensitive), each of which still CONTAINS its visible word. */}
        <div role="group" aria-label="decision" className="mt-3 flex flex-wrap items-center gap-2">
          <button
            type="button"
            aria-label="a — allow once"
            onClick={() => onDecide("allow_once")}
            className={DECISION_BUTTON_CLASS + " bg-accent text-on-accent hover:bg-accent-hover"}
          >
            Allow once
            <kbd className="font-mono text-[11px] font-normal text-on-accent/70">a</kbd>
          </button>
          <button
            type="button"
            aria-label="A — allow always"
            onClick={() => onDecide("allow_always")}
            className={DECISION_BUTTON_CLASS + " border border-rule-strong text-body hover:bg-surface-selected"}
          >
            Allow always
            <kbd className="font-mono text-[11px] font-normal text-muted">⇧A</kbd>
          </button>
          <button
            type="button"
            aria-label="d/Esc — deny"
            onClick={() => onDecide("deny")}
            className={DECISION_BUTTON_CLASS + " border border-rule-strong text-danger hover:bg-tint-bad"}
          >
            Deny
            <kbd className="font-mono text-[11px] font-normal text-danger/70">d / esc</kbd>
          </button>
        </div>
      </section>
    </div>
  );
}
