// `ApprovalTakeover.tsx` is a `.tsx` render (JSX) with no DOM to render into at layer 1 (Global
// Constraint 13, no jsdom -- the same rationale `ui/App.test.ts` and `ui/ConnectionBanner.tsx`'s
// own header doc state). What CAN be proven with no DOM at all is the compile-time half of the
// Sanitized-brand ruling: `ApprovalPanelProps` (this file's own import) accepts `Sanitized`
// fields only, and a raw, un-cast `string` -- exactly the shape `pending.prompt.name` arrives in
// before anyone calls `sanitize()` on it -- is a COMPILE ERROR against it. `tsc --noEmit` (part
// of `npm run check`) is what actually enforces this; if `ApprovalPanelProps` is ever loosened
// back to plain `string` fields, the `@ts-expect-error` below becomes an UNUSED directive, which
// `tsc` reports as its own error, so this fixture fails loudly either way.
//
// docs/plans/ui-mac-native-plan.md T6 restyles the card, and `react-dom/server`'s
// `renderToStaticMarkup` (no DOM, the pattern `Composer.test.ts` and `ModeChip.test.ts` use) now
// pins what the e2e suite and Electron read off it: the dialog and its accessible names, the
// `data-approval-*` hooks, the three decision buttons' `aria-label`s (which the e2e suite matches
// with the case-sensitive regexes `/allow once/`, `/allow always/` and `/deny/`), the unchanged
// arguments block, and the card's look. A static render runs no effects, so the document-level
// keydown listener below is still pinned as DATA (`TAKEOVER_KEYDOWN_LISTENER_OPTIONS`).
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { ARGUMENT_BLOCK_STYLE, TAKEOVER_KEYDOWN_LISTENER_OPTIONS } from "../constants";
import type { PendingApproval } from "../runtime/store";
import { sanitize } from "../runtime/store";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { SessionId } from "../wire/generated/SessionId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import { ApprovalPanel, ApprovalTakeover, isEditableTarget, takeoverDecisionFor } from "./ApprovalTakeover";
import type { ApprovalPanelProps } from "./ApprovalTakeover";

describe("the approval panel's props (Task 12 attack table item 8, against Task 13's real consumer)", () => {
  it("cannot be satisfied by a raw, un-sanitized string with no cast (compile-time only; see the line above this test)", () => {
    // Exactly the shape a raw wire field arrives in -- `pending.prompt.name` before `sanitize()`
    // ever touches it.
    const rawToolNameFromServer: string = "bash";

    const props: ApprovalPanelProps = {
      // @ts-expect-error -- `toolName` is branded `Sanitized`; a plain, un-cast `string` (the
      // exact shape a raw server field arrives in) is not assignable without sanitize().
      toolName: rawToolNameFromServer,
      // A REAL `Sanitized` value (via `sanitize`, the one producer) -- not a cast, and not the
      // empty-array trick the old `argumentLines: []` field used (which type-checked only
      // because an empty array has no element to check against `Sanitized`). F4's fix replaced
      // the wrapped-lines array with a single field, so this fixture needs one genuine
      // `Sanitized` string to prove the OTHER four fields are what actually fail to compile.
      argumentText: sanitize("", "strict").text,
      // @ts-expect-error -- same brand, same reasoning: `summary` accepts no raw string either.
      summary: "run `date`",
      // @ts-expect-error -- and neither does `policy`.
      policy: "tool-policy",
      // @ts-expect-error -- nor `callId`.
      callId: "toolu_9",
      queuedCount: 0,
      escapedNotice: null,
      nonAsciiWarning: false,
    };

    // Never reached: this test's whole value is the four lines above failing to compile
    // without their `@ts-expect-error` directives. The runtime assertion just keeps `props`
    // "used" for lint.
    expect(props.queuedCount).toBe(0);
  });
});

// F7 fix (adversarial review 2026-08-29, batch W6): M18 (`capture: true` -> `capture: false`
// at the takeover's own `document.addEventListener`/`removeEventListener` calls) survived
// every existing test, because nothing previously read the listener's OWN options object as
// data -- a DOM-driven test could observe it only by actually dispatching a capture-phase-vs-
// bubble-phase race, which Global Constraint 13 bans at this layer anyway (no jsdom). Pulling
// the options object out as a named export (`constants.ts`'s `TAKEOVER_KEYDOWN_LISTENER_OPTIONS`)
// turns "is this listener still registered in the capture phase" into a plain, no-DOM structural
// fact this test can assert directly -- the SAME object `ApprovalTakeover.tsx` passes to both
// calls, per that file's own comment.
//
// The keyboard-OWNERSHIP-ORDER half of Task 13's ruling (the modal outranks a future overlay or
// model picker, `session.rs:86-94`'s ordering) is NOT pinned here: neither exists yet in this
// client (Task 15's own scope), so there is nothing to race against today. Recorded rather than
// silently skipped, per the review's own note.
describe("the takeover's document-level keydown listener (F7: M18, capture:true survives)", () => {
  it("registers in the CAPTURE phase, checked before any other handler could see the key", () => {
    expect(TAKEOVER_KEYDOWN_LISTENER_OPTIONS.capture).toBe(true);
  });
});

// THE SAFETY FIX (the 2026-10-01 polish pass). The listener above sits in the CAPTURE phase, so it
// sees a key BEFORE the field it was typed into -- and it used to decide a / A / d / Escape
// whatever the target, so a capital A typed into the sidebar's search box, the Trace search or the
// Settings sheet meant "allow always". `isEditableTarget` is the pure test for "this keystroke is
// typing into something", and `takeoverDecisionFor` is the whole of what the listener decides
// with it. vitest runs in node with no DOM (Global Constraint 13), so a "node" below is a plain
// object shaped like one -- `tagName`, `type`, `isContentEditable`, `getAttribute` -- which is all
// `isEditableTarget` reads.

/** A plain object shaped like the DOM node a keydown was aimed at. `attributes` is what its
 * `getAttribute` knows; every other key is a property the real element carries. */
function node(shape: {
  readonly tagName: string;
  readonly type?: string;
  readonly isContentEditable?: boolean;
  readonly attributes?: Readonly<Record<string, string>>;
}): EventTarget {
  const { attributes = {}, ...properties } = shape;
  return { ...properties, getAttribute: (name: string): string | null => attributes[name] ?? null } as unknown as EventTarget;
}

describe("isEditableTarget -- is this keystroke typing into something?", () => {
  it("is false for no target, and for anything that is not an element: document, window, a text node", () => {
    expect(isEditableTarget(null)).toBe(false);
    expect(isEditableTarget({} as unknown as EventTarget)).toBe(false);
    expect(isEditableTarget({ nodeName: "#text" } as unknown as EventTarget)).toBe(false);
    expect(isEditableTarget({ tagName: 3 } as unknown as EventTarget)).toBe(false);
  });

  it("a <textarea> and a <select> are editable, in either case of the tag name", () => {
    for (const tagName of ["TEXTAREA", "textarea", "SELECT", "select"]) {
      expect(isEditableTarget(node({ tagName })), tagName).toBe(true);
    }
  });

  it("an <input> of every text-entry type is editable: search, text, url, email, password, number, tel, and the date and time family", () => {
    for (const type of ["text", "search", "url", "email", "password", "number", "tel", "date", "time", "datetime-local", "month", "week"]) {
      expect(isEditableTarget(node({ tagName: "INPUT", type })), type).toBe(true);
    }
  });

  it("an <input> with no type reads as text, and is editable", () => {
    expect(isEditableTarget(node({ tagName: "INPUT" }))).toBe(true);
    expect(isEditableTarget(node({ tagName: "input", type: "SEARCH" }))).toBe(true);
  });

  it("an <input> of a type that takes no text is not editable: button, checkbox, radio, range, submit, reset, file, color, image, hidden", () => {
    for (const type of ["button", "checkbox", "radio", "range", "submit", "reset", "file", "color", "image", "hidden", "CHECKBOX"]) {
      expect(isEditableTarget(node({ tagName: "INPUT", type })), type).toBe(false);
    }
  });

  it("an element with a `contenteditable` attribute is editable unless its value is `false`", () => {
    for (const value of ["", "true", "plaintext-only"]) {
      expect(isEditableTarget(node({ tagName: "DIV", attributes: { contenteditable: value } })), JSON.stringify(value)).toBe(true);
    }
    for (const value of ["false", "FALSE"]) {
      expect(isEditableTarget(node({ tagName: "DIV", attributes: { contenteditable: value } })), value).toBe(false);
    }
    expect(isEditableTarget(node({ tagName: "DIV" }))).toBe(false);
  });

  it("`isContentEditable` counts too -- it is what a real element computes, an editable ancestor included", () => {
    expect(isEditableTarget(node({ tagName: "SPAN", isContentEditable: true }))).toBe(true);
    expect(isEditableTarget(node({ tagName: "SPAN", isContentEditable: false }))).toBe(false);
  });

  it('`role="textbox"` is editable, case aside and among other role tokens; any other role is not', () => {
    expect(isEditableTarget(node({ tagName: "DIV", attributes: { role: "textbox" } }))).toBe(true);
    expect(isEditableTarget(node({ tagName: "DIV", attributes: { role: "TEXTBOX" } }))).toBe(true);
    expect(isEditableTarget(node({ tagName: "DIV", attributes: { role: "presentation textbox" } }))).toBe(true);
    for (const role of ["button", "dialog", "listbox", "textbox-ish"]) {
      expect(isEditableTarget(node({ tagName: "DIV", attributes: { role } })), role).toBe(false);
    }
  });

  it("every other element is not: a button, a link, a div, the body", () => {
    for (const tagName of ["BUTTON", "A", "DIV", "SPAN", "BODY", "HTML", "svg"]) {
      expect(isEditableTarget(node({ tagName })), tagName).toBe(false);
    }
  });

  it("a node with no getAttribute at all is judged on its tag alone, and never throws", () => {
    expect(isEditableTarget({ tagName: "TEXTAREA" } as unknown as EventTarget)).toBe(true);
    expect(isEditableTarget({ tagName: "DIV" } as unknown as EventTarget)).toBe(false);
  });
});

describe("takeoverDecisionFor -- the whole of what the document listener decides", () => {
  const press = (
    key: string,
    target: EventTarget | null,
    modifiers: { readonly ctrlKey?: boolean; readonly metaKey?: boolean; readonly altKey?: boolean } = {},
  ) => ({ key, ctrlKey: false, metaKey: false, altKey: false, target, ...modifiers });
  const body = node({ tagName: "BODY" });

  it("off any field -- the page body, a focused button, no target at all -- a / A / d / Escape answer: allow once, allow always, deny, deny", () => {
    for (const target of [body, node({ tagName: "BUTTON" }), null]) {
      expect(takeoverDecisionFor(press("a", target))).toBe("allow_once");
      expect(takeoverDecisionFor(press("A", target))).toBe("allow_always");
      expect(takeoverDecisionFor(press("d", target))).toBe("deny");
      expect(takeoverDecisionFor(press("Escape", target))).toBe("deny");
    }
  });

  it("typed into a text field, NONE of the four answers anything -- a capital A in the sidebar search is not `allow always`", () => {
    const search = node({ tagName: "INPUT", type: "search" });
    for (const key of ["a", "A", "d", "Escape"]) {
      expect(takeoverDecisionFor(press(key, search)), key).toBeNull();
    }
  });

  it("the same for every other kind of editable target: a textarea, a select, a contenteditable, a textbox role", () => {
    const targets = [
      node({ tagName: "TEXTAREA" }),
      node({ tagName: "SELECT" }),
      node({ tagName: "DIV", attributes: { contenteditable: "true" } }),
      node({ tagName: "DIV", attributes: { role: "textbox" } }),
      node({ tagName: "INPUT", type: "text" }),
    ];
    for (const target of targets) {
      for (const key of ["a", "A", "d", "Escape"]) {
        expect(takeoverDecisionFor(press(key, target)), key).toBeNull();
      }
    }
  });

  it("a checkbox or a radio in focus still answers: the carve-out is for typing, not for focus (typing a letter there types nothing)", () => {
    for (const type of ["checkbox", "radio", "range"]) {
      expect(takeoverDecisionFor(press("A", node({ tagName: "INPUT", type }))), type).toBe("allow_always");
    }
  });

  it("Ctrl, Cmd or Alt held is still never an answer, on the page as much as off it", () => {
    for (const modifier of ["ctrlKey", "metaKey", "altKey"] as const) {
      for (const key of ["a", "A", "d", "Escape"]) {
        expect(takeoverDecisionFor(press(key, body, { [modifier]: true })), `${modifier}+${key}`).toBeNull();
      }
    }
  });

  it("a key with no meaning here stays quiet -- Enter included, since no button is focused by default", () => {
    for (const key of ["Enter", "b", "D", " ", "Tab"]) {
      expect(takeoverDecisionFor(press(key, body)), key).toBeNull();
    }
  });
});

function pending(overrides: Partial<PendingApproval["prompt"]> = {}): PendingApproval {
  return {
    approval: 7 as ApprovalId,
    session: "s1" as SessionId,
    prompt: {
      call: "toolu_9" as ToolCallId,
      name: "bash",
      args: { command: "rm -rf build && cargo test --workspace" },
      summary: "run `rm -rf build`",
      policy: "tool-policy",
      ...overrides,
    },
  };
}

function renderTakeover(overrides: Partial<PendingApproval["prompt"]> = {}, queuedCount = 0): string {
  return renderToStaticMarkup(createElement(ApprovalTakeover, { pending: pending(overrides), queuedCount, onDecide: () => {} }));
}

/** The three decision buttons' opening tags, in DOM order. */
function decisionButtons(markup: string): string[] {
  return markup.match(/<button[^>]*aria-label="[^"]*(?:allow once|allow always|deny)"[^>]*>[\s\S]*?<\/button>/g) ?? [];
}

describe("ApprovalTakeover -- the hooks that must survive the restyle", () => {
  const markup = renderTakeover();

  it("is a dialog named `approval required`, open, in the composer's own slot", () => {
    expect(markup).toMatch(/<section role="dialog" aria-modal="true" aria-label="approval required" data-approval-open="true"/);
    // the outer wrapper is the composer's own (`mx-auto max-w-[800px] px-[26px] ...`), so the swap moves nothing
    expect(markup).toMatch(/^<div class="mx-auto w-full max-w-\[800px\] shrink-0 px-\[26px\] pt-\[6px\] pb-\[15px\]">/);
  });

  it("keeps every data-approval-role the e2e suite reads: tool-name, arguments, policy, call-id", () => {
    for (const role of ["tool-name", "arguments", "policy", "call-id"]) {
      expect(markup.match(new RegExp(`data-approval-role="${role}"`, "g"))).toHaveLength(1);
    }
    expect(markup).toContain('data-approval-title="true"');
  });

  it("renders the tool name, the policy summary and label, and the call id", () => {
    expect(markup).toMatch(/data-approval-role="tool-name"[^>]*>bash<\/p>/);
    expect(markup).toContain("run `rm -rf build`");
    expect(markup).toContain("<em>(tool-policy)</em>");
    expect(markup).toMatch(/data-approval-role="call-id"[^>]*>toolu_9<\/p>/);
  });

  it("the policy reason keeps its accessible name", () => {
    expect(markup).toMatch(/data-approval-role="policy" aria-label="policy reason"/);
  });

  it("the three decisions sit in a group named `decision`", () => {
    expect(markup).toMatch(/<div role="group" aria-label="decision"/);
  });

  it("each button keeps the aria-label the e2e suite matches: /allow once/, /allow always/, /deny/ -- lower-case, case-sensitive", () => {
    const buttons = decisionButtons(markup);
    expect(buttons).toHaveLength(3);
    const labels = buttons.map((button) => button.match(/aria-label="([^"]*)"/)?.[1] ?? "");
    expect(labels).toEqual(["a — allow once", "A — allow always", "d/Esc — deny"]);
    expect(labels[0]).toMatch(/allow once/);
    expect(labels[1]).toMatch(/allow always/);
    expect(labels[2]).toMatch(/deny/);
    // and each regex finds EXACTLY one button -- Playwright's strict mode refuses an ambiguous match
    for (const pattern of [/allow once/, /allow always/, /deny/]) {
      expect(labels.filter((label) => pattern.test(label))).toHaveLength(1);
    }
  });

  it("no button carries autoFocus (Task 13's ruling), and every one is a plain type=button", () => {
    expect(markup).not.toContain("autofocus");
    expect(markup.match(/<button type="button"/g)).toHaveLength(3);
    expect(markup.match(/<button/g)).toHaveLength(3);
  });
});

describe("ApprovalTakeover -- the card's look (ui-mac-native-plan.md T6)", () => {
  const markup = renderTakeover();

  it("is the composer's card: 16px radius, surface-card, hairline border, composer shadow, with 14px padding", () => {
    const section = markup.match(/<section[^>]*>/)?.[0] ?? "";
    for (const token of ["rounded-composer", "border", "border-rule-strong", "bg-surface-card", "shadow-composer", "p-[14px]"]) {
      expect(section).toContain(token);
    }
  });

  it("the header row: a 15px accent warning glyph, `Approval needed` at 13px semibold, and the tool name in muted mono", () => {
    expect(markup).toMatch(/<svg[^>]*width="15"[^>]*class="[^"]*text-accent[^"]*"[^>]*aria-hidden="true"/);
    expect(markup).toMatch(/<h2 data-approval-title="true" class="[^"]*text-\[13px\][^"]*font-semibold[^"]*">Approval needed<\/h2>/);
    expect(markup).toMatch(/data-approval-role="tool-name" class="[^"]*font-mono[^"]*text-muted[^"]*"/);
  });

  it("the queued count is the text the heading has always carried", () => {
    expect(renderTakeover({}, 0)).toContain(">Approval needed<");
    expect(renderTakeover({}, 2)).toContain(">Approval needed (+2 queued)<");
  });

  it("the arguments are an 8px-rounded well in 12px mono -- and keep the full, untruncated, scrollable block style", () => {
    const pre = markup.match(/<pre[^>]*>/)?.[0] ?? "";
    for (const token of ["rounded-[8px]", "bg-surface-well", "font-mono", "text-[12px]", "px-2.5", "py-2"]) {
      expect(pre).toContain(token);
    }
    expect(pre).toContain("white-space:pre-wrap");
    expect(pre).toContain("overflow-wrap:anywhere");
    expect(pre).toContain("overflow-y:auto");
    expect(pre).toContain(`max-height:${ARGUMENT_BLOCK_STYLE.maxHeight}`);
    expect(pre).not.toContain("text-overflow");
    expect(pre).not.toContain("line-clamp");
  });

  it("the arguments text is the whole command, verbatim", () => {
    expect(markup).toContain(">rm -rf build &amp;&amp; cargo test --workspace</pre>");
  });

  it("every code surface is mono: the arguments, the tool name and the call id -- and nothing uses the label font", () => {
    expect(markup.match(/data-approval-role="(?:arguments|tool-name|call-id)"[^>]*class="[^"]*font-mono/g)).toHaveLength(3);
    expect(markup).not.toContain("font-label");
  });

  it("the policy reason is 12px muted", () => {
    expect(markup).toMatch(/data-approval-role="policy"[^>]*class="[^"]*text-\[12px\][^"]*text-muted/);
  });

  it("Allow once is the ONE accent-filled primary: a 28px round pill with a `a` key hint in on-accent at 70%", () => {
    const [allowOnce = "", allowAlways = "", deny = ""] = decisionButtons(markup);
    for (const token of ["rounded-full", "bg-accent", "text-on-accent", "h-[28px]", "px-3", "text-[12px]", "font-medium"]) {
      expect(allowOnce).toContain(token);
    }
    expect(allowOnce).toContain(">Allow once<kbd");
    expect(allowOnce).toMatch(/<kbd class="[^"]*text-on-accent\/70[^"]*">a<\/kbd>/);
    expect(allowAlways).not.toContain("bg-accent");
    expect(deny).not.toContain("bg-accent");
  });

  it("Allow always is a hairline secondary with the `⇧A` hint; Deny is a hairline secondary in danger ink with `d / esc`", () => {
    const [, allowAlways = "", deny = ""] = decisionButtons(markup);
    for (const button of [allowAlways, deny]) {
      expect(button).toContain("rounded-full");
      expect(button).toContain("border border-rule-strong");
      expect(button).toContain("h-[28px]");
    }
    expect(allowAlways).toContain(">Allow always<kbd");
    expect(allowAlways).toContain(">⇧A</kbd>");
    expect(deny).toContain("text-danger");
    expect(deny).toContain(">Deny<kbd");
    expect(deny).toContain(">d / esc</kbd>");
  });

  it("the visible words are contained in their aria-labels (WCAG 2.5.3, label in name)", () => {
    for (const button of decisionButtons(markup)) {
      const label = (button.match(/aria-label="([^"]*)"/)?.[1] ?? "").toLowerCase();
      const visible = (button.match(/>([A-Z][a-z]+(?: [a-z]+)?)<kbd/)?.[1] ?? "").toLowerCase();
      expect(visible).not.toBe("");
      expect(label).toContain(visible);
    }
  });

  it("has no old identity: no heat border or tint, no uppercase eyebrow, no raised-control radius, no gradient hover", () => {
    expect(markup).not.toMatch(/\b(?:text|bg|border)-(?:heat|steel|bad)\b/);
    expect(markup).not.toContain("tint-heat");
    expect(markup).not.toContain("uppercase");
    expect(markup).not.toContain("tracking-");
    expect(markup).not.toContain("rounded-control");
    expect(markup).not.toContain("btn-primary");
    expect(markup).not.toContain("linear-gradient");
  });
});

describe("ApprovalPanel -- the honesty warnings", () => {
  function renderPanel(overrides: Partial<ApprovalPanelProps> = {}): string {
    return renderToStaticMarkup(
      createElement(ApprovalPanel, {
        toolName: sanitize("bash", "strict").text,
        argumentText: sanitize("ls", "strict").text,
        summary: sanitize("why", "strict").text,
        policy: sanitize("p", "strict").text,
        callId: sanitize("c1", "strict").text,
        queuedCount: 0,
        escapedNotice: null,
        nonAsciiWarning: false,
        ...overrides,
      }),
    );
  }

  it("renders no note at all when nothing was escaped or flagged", () => {
    expect(renderPanel()).not.toContain("data-sanitize-flag");
  });

  it("renders each note under its established hook, as a tinted-red 8px-rounded 12px note", () => {
    const markup = renderPanel({ escapedNotice: "1 character escaped", nonAsciiWarning: true });
    for (const flag of ["non-ascii", "escaped"]) {
      const note = markup.match(new RegExp(`<p role="note" data-sanitize-flag="${flag}"[^>]*>`))?.[0] ?? "";
      for (const token of ["rounded-[8px]", "bg-tint-bad", "text-danger", "text-[12px]", "px-2.5", "py-1.5"]) {
        expect(note, flag).toContain(token);
      }
    }
    expect(markup).toContain("1 character escaped");
  });

  it("a bidi override in the arguments is escaped to a visible marker before it reaches the well", () => {
    const sanitized = sanitize("echo \u202ehi", "strict");
    const markup = renderPanel({ argumentText: sanitized.text });
    expect(markup).toContain("echo ⟨U+202E⟩hi");
    expect(markup).not.toContain("\u202e");
  });
});
