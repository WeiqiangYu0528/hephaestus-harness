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
//
// Adversarial review B (2026-10-01) put the safety wiring under test: `takeoverDecisionFor` (which
// key, which target, held keys, Shift versus Caps Lock) and `makeTakeoverKeyHandler` (WHEN a key may
// answer -- disarmed for a quiet second after the card appears and after every other keydown),
// driven with fake events; `DecisionRow` renders the disarmed look and the `data-approval-decision`
// hooks Electron's Approve menu clicks. The same claims against a REAL keyboard stream are
// `tests/e2e/approvals.spec.ts` flows 3b-3g.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { ARGUMENT_BLOCK_STYLE, KEY_ARM_DELAY_MS, TAKEOVER_KEYDOWN_LISTENER_OPTIONS } from "../constants";
import type { PendingApproval } from "../runtime/store";
import { sanitize } from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { SessionId } from "../wire/generated/SessionId";
import type { ToolCallId } from "../wire/generated/ToolCallId";
import { ApprovalPanel, ApprovalTakeover, DecisionRow, isEditableTarget, makeTakeoverKeyHandler, takeoverDecisionFor } from "./ApprovalTakeover";
import type { ApprovalPanelProps, TakeoverKeyEvent } from "./ApprovalTakeover";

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

describe("takeoverDecisionFor -- which key answers, before the arming rule is asked", () => {
  const press = (
    key: string,
    target: EventTarget | null,
    modifiers: {
      readonly ctrlKey?: boolean;
      readonly metaKey?: boolean;
      readonly altKey?: boolean;
      readonly shiftKey?: boolean;
      readonly repeat?: boolean;
    } = {},
  ) => ({ key, ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, repeat: false, target, ...modifiers });
  const body = node({ tagName: "BODY" });

  it("off any field -- the page body, a focused button, no target at all -- a / Shift+A / d / Escape answer: allow once, allow always, deny, deny", () => {
    for (const target of [body, node({ tagName: "BUTTON" }), null]) {
      expect(takeoverDecisionFor(press("a", target))).toBe("allow_once");
      expect(takeoverDecisionFor(press("A", target, { shiftKey: true }))).toBe("allow_always");
      expect(takeoverDecisionFor(press("d", target))).toBe("deny");
      expect(takeoverDecisionFor(press("Escape", target))).toBe("deny");
    }
  });

  it("allow-always follows the Shift KEY, not the letter's case: Caps Lock turns a bare `a` into `A`, and that is still allow once (review B)", () => {
    // Caps Lock on, Shift up -> `event.key === "A"`.
    expect(takeoverDecisionFor(press("A", body))).toBe("allow_once");
    // Caps Lock on, Shift held -> `event.key === "a"`, and Shift IS down.
    expect(takeoverDecisionFor(press("a", body, { shiftKey: true }))).toBe("allow_always");
    // Shift held on a plain keyboard -> "A".
    expect(takeoverDecisionFor(press("A", body, { shiftKey: true }))).toBe("allow_always");
  });

  it("a held key never answers: `event.repeat` is a quiet no-op for every key that would otherwise (review B: holding `a` answered every queued approval, unseen)", () => {
    for (const key of ["a", "A", "d", "Escape"]) {
      for (const shiftKey of [false, true]) {
        expect(takeoverDecisionFor(press(key, body, { repeat: true, shiftKey })), `${key} shift=${String(shiftKey)}`).toBeNull();
      }
    }
    // ...and the same key without the repeat flag still does, so the null above is the flag's doing.
    expect(takeoverDecisionFor(press("d", body))).toBe("deny");
  });

  it("typed into a text field, NONE of the four answers anything -- a capital A in the sidebar search is not `allow always`", () => {
    const search = node({ tagName: "INPUT", type: "search" });
    for (const key of ["a", "A", "d", "Escape"]) {
      expect(takeoverDecisionFor(press(key, search, { shiftKey: key === "A" })), key).toBeNull();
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
        expect(takeoverDecisionFor(press(key, target, { shiftKey: key === "A" })), key).toBeNull();
      }
    }
  });

  it("a checkbox or a radio in focus still answers: the carve-out is for typing, not for focus (typing a letter there types nothing)", () => {
    for (const type of ["checkbox", "radio", "range"]) {
      expect(takeoverDecisionFor(press("A", node({ tagName: "INPUT", type }), { shiftKey: true })), type).toBe("allow_always");
    }
  });

  it("Ctrl, Cmd or Alt held is still never an answer, on the page as much as off it", () => {
    for (const modifier of ["ctrlKey", "metaKey", "altKey"] as const) {
      for (const key of ["a", "A", "d", "Escape"]) {
        expect(takeoverDecisionFor(press(key, body, { [modifier]: true })), `${modifier}+${key}`).toBeNull();
        expect(takeoverDecisionFor(press(key, body, { [modifier]: true, shiftKey: true })), `${modifier}+shift+${key}`).toBeNull();
      }
    }
  });

  it("a key with no meaning here stays quiet -- Enter included, since no button is focused by default", () => {
    for (const key of ["Enter", "b", "D", " ", "Tab"]) {
      expect(takeoverDecisionFor(press(key, body)), key).toBeNull();
    }
  });
});

// THE ARMING RULE (adversarial review B, finding 1). `makeTakeoverKeyHandler` is the whole of the
// document listener but its two DOM verbs, so every rule about WHEN a key may answer is driven here
// with fake events: plain objects carrying the fields it reads and a counter on the two methods it
// may call. Times are on `event.timeStamp`'s clock (milliseconds); the handler is told when the card
// mounted. A refused key must be left COMPLETELY alone -- neither `preventDefault` nor
// `stopPropagation` -- exactly like a key aimed at a text field.

type KeyOverrides = Partial<Pick<TakeoverKeyEvent, "ctrlKey" | "metaKey" | "altKey" | "shiftKey" | "repeat" | "target">>;

/** A fake `keydown` at time `at`, aimed at the page body unless `overrides` says otherwise. */
function fakeKey(key: string, at: number, overrides: KeyOverrides = {}): { readonly event: TakeoverKeyEvent; readonly counts: { prevented: number; stopped: number } } {
  const counts = { prevented: 0, stopped: 0 };
  const event: TakeoverKeyEvent = {
    key,
    timeStamp: at,
    ctrlKey: false,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    repeat: false,
    target: node({ tagName: "BODY" }),
    ...overrides,
    preventDefault: () => {
      counts.prevented += 1;
    },
    stopPropagation: () => {
      counts.stopped += 1;
    },
  };
  return { event, counts };
}

/** A handler mounted at `mountedAt`, plus the answers it gave and what it reported about arming. */
function mountedHandler(mountedAt = 0) {
  const decisions: ApprovalDecision[] = [];
  const armed: boolean[] = [];
  const handler = makeTakeoverKeyHandler({ decide: (decision) => decisions.push(decision), mountedAt, onArmedChange: (value) => armed.push(value) });
  /** Presses `key` at `at`; returns the event's two counters. */
  const press = (key: string, at: number, overrides: KeyOverrides = {}) => {
    const { event, counts } = fakeKey(key, at, overrides);
    handler(event);
    return counts;
  };
  return { press, decisions, armed };
}

const SEARCH_BOX = node({ tagName: "INPUT", type: "search" });

describe("makeTakeoverKeyHandler -- the shortcuts start disarmed (review B finding 1)", () => {
  it("the delay is Firefox's `security.dialog_enable_delay` default: 1000 ms", () => {
    expect(KEY_ARM_DELAY_MS).toBe(1000);
  });

  it("within the delay of the card appearing, NO key answers -- and the refused key is left alone (no preventDefault, no stopPropagation)", () => {
    for (const [key, shiftKey] of [["a", false], ["A", true], ["d", false], ["Escape", false]] as const) {
      // a fresh card per key: the refused key is itself a keydown and would push the clock
      const { press, decisions } = mountedHandler(5_000);
      const counts = press(key, 5_000 + KEY_ARM_DELAY_MS - 1, { shiftKey });
      expect(decisions, `${key} at mount + 999 ms`).toEqual([]);
      expect(counts, `${key} is left untouched`).toEqual({ prevented: 0, stopped: 0 });
    }
    // the very first key, at the instant of mounting
    const { press, decisions } = mountedHandler(5_000);
    expect(press("a", 5_000)).toEqual({ prevented: 0, stopped: 0 });
    expect(decisions).toEqual([]);
  });

  it("at exactly the delay after mounting a key DOES answer (>=, not >), and is consumed: preventDefault and stopPropagation once each", () => {
    const { press, decisions } = mountedHandler(5_000);
    const counts = press("a", 5_000 + KEY_ARM_DELAY_MS);
    expect(decisions).toEqual(["allow_once"]);
    expect(counts).toEqual({ prevented: 1, stopped: 1 });
  });

  it("armed, each of a / Shift+A / d / Escape answers once with its own decision", () => {
    const cases = [
      ["a", false, "allow_once"],
      ["A", true, "allow_always"],
      ["d", false, "deny"],
      ["Escape", false, "deny"],
    ] as const;
    for (const [key, shiftKey, decision] of cases) {
      const { press, decisions } = mountedHandler(0);
      const counts = press(key, 10_000, { shiftKey });
      expect(decisions, key).toEqual([decision]);
      expect(counts, key).toEqual({ prevented: 1, stopped: 1 });
    }
  });

  it("Escape is gated like the letters: too early it denies nothing, armed it denies", () => {
    const early = mountedHandler(0);
    early.press("Escape", 200);
    expect(early.decisions).toEqual([]);
    const late = mountedHandler(0);
    late.press("Escape", 2_000);
    expect(late.decisions).toEqual(["deny"]);
  });

  it("within the delay of the LAST keydown nothing answers: a key just typed keeps the shortcuts disarmed (the in-flight steer)", () => {
    const { press, decisions } = mountedHandler(0);
    press("x", 5_000); // armed, but not a decision key
    press("a", 5_000 + KEY_ARM_DELAY_MS - 1);
    expect(decisions).toEqual([]);
  });

  it("every keydown while disarmed pushes the arm time forward again, so typing straight through never arms it -- and a pause does", () => {
    // the card appears 300 ms before the first letter of a steer that is already being typed
    const { press, decisions } = mountedHandler(4_700);
    // "Actually, don't" -- a key every 300 ms, a capital A first
    const typed = "Actually, don't".split("");
    typed.forEach((key, index) => press(key, 5_000 + index * 300));
    expect(decisions).toEqual([]);
    const lastAt = 5_000 + (typed.length - 1) * 300;
    // 999 ms of silence is not enough...
    press("a", lastAt + KEY_ARM_DELAY_MS - 1);
    expect(decisions).toEqual([]);
    // ...and that refused `a` was itself a keydown, so the quiet second restarts from IT
    press("a", lastAt + KEY_ARM_DELAY_MS - 1 + KEY_ARM_DELAY_MS - 1);
    expect(decisions).toEqual([]);
    press("a", lastAt + 2 * (KEY_ARM_DELAY_MS - 1) + KEY_ARM_DELAY_MS);
    expect(decisions).toEqual(["allow_once"]);
  });

  it("a held key keeps the shortcuts disarmed: its repeats are keydowns, and none of them answers", () => {
    const { press, decisions } = mountedHandler(0);
    press("a", 10_000); // armed: answers once (the first press is not a repeat)
    expect(decisions).toEqual(["allow_once"]);
    for (let step = 1; step <= 20; step += 1) {
      const counts = press("a", 10_000 + step * 33, { repeat: true });
      expect(counts, `repeat ${String(step)} is left alone`).toEqual({ prevented: 0, stopped: 0 });
    }
    // released and pressed again soon after: still inside the quiet second of the last repeat
    press("a", 10_000 + 20 * 33 + 400);
    expect(decisions).toEqual(["allow_once"]);
  });

  it("a repeat never answers even when it is the first key seen after a long silence", () => {
    const { press, decisions } = mountedHandler(0);
    const counts = press("a", 20_000, { repeat: true });
    expect(decisions).toEqual([]);
    expect(counts).toEqual({ prevented: 0, stopped: 0 });
  });

  it("two answers need a quiet second between them: letters typed straight after one decision do not answer the queued ones", () => {
    const { press, decisions } = mountedHandler(0);
    press("a", 10_000);
    press("a", 10_150);
    press("d", 10_300);
    expect(decisions).toEqual(["allow_once"]);
  });

  it("a keydown aimed at a text field is typing too: it pushes the clock, so a key on the page right after it is refused", () => {
    const { press, decisions } = mountedHandler(0);
    press("s", 5_000, { target: SEARCH_BOX });
    press("a", 5_400); // focus left the box; 400 ms after the last keystroke
    expect(decisions).toEqual([]);
    press("a", 5_400 + KEY_ARM_DELAY_MS);
    expect(decisions).toEqual(["allow_once"]);
  });

  it("a pure modifier key is not typing: Shift goes down just before the A, and Shift+A after a quiet second still answers allow-always", () => {
    const { press, decisions } = mountedHandler(0);
    const shiftDown = press("Shift", 10_000, { shiftKey: true });
    expect(shiftDown).toEqual({ prevented: 0, stopped: 0 });
    press("A", 10_060, { shiftKey: true });
    expect(decisions).toEqual(["allow_always"]);
  });

  it("...but an ordinary key IS typing: the same Shift+A fifty milliseconds after any other key is refused", () => {
    const { press, decisions } = mountedHandler(0);
    press("x", 10_000);
    press("Shift", 10_040, { shiftKey: true });
    press("A", 10_060, { shiftKey: true });
    expect(decisions).toEqual([]);
  });

  it("every modifier key is exempt from the clock, so a Control/Alt/Meta/CapsLock tap does not disarm a pause that was long enough", () => {
    for (const modifier of ["Alt", "AltGraph", "CapsLock", "Control", "Meta", "Shift"]) {
      const { press, decisions } = mountedHandler(0);
      press("x", 5_000);
      press(modifier, 6_000); // exactly one quiet second after `x` -- the modifier tap itself must not restart it
      press("a", 6_020);
      expect(decisions, modifier).toEqual(["allow_once"]);
    }
  });

  it("Ctrl, Cmd or Alt held never answers, even armed; the chord's keydown is typing, but the answer is simply null", () => {
    for (const modifier of ["ctrlKey", "metaKey", "altKey"] as const) {
      for (const [key, shiftKey] of [["a", false], ["A", true], ["d", false], ["Escape", false]] as const) {
        const { press, decisions } = mountedHandler(0);
        const counts = press(key, 10_000, { [modifier]: true, shiftKey });
        expect(decisions, `${modifier}+${key}`).toEqual([]);
        expect(counts, `${modifier}+${key}`).toEqual({ prevented: 0, stopped: 0 });
      }
    }
  });

  it("a key aimed at a text field never answers, even armed -- and the field gets it untouched", () => {
    for (const [key, shiftKey] of [["a", false], ["A", true], ["d", false], ["Escape", false]] as const) {
      const { press, decisions } = mountedHandler(0);
      const counts = press(key, 10_000, { target: SEARCH_BOX, shiftKey });
      expect(decisions, key).toEqual([]);
      expect(counts, key).toEqual({ prevented: 0, stopped: 0 });
    }
  });

  it("Caps Lock: a bare `a` that arrives as `A` (no Shift) answers allow ONCE, and Shift held over Caps Lock (`a`, Shift) answers allow always", () => {
    const capsLockOnly = mountedHandler(0);
    capsLockOnly.press("A", 10_000, { shiftKey: false });
    expect(capsLockOnly.decisions).toEqual(["allow_once"]);
    const capsLockAndShift = mountedHandler(0);
    capsLockAndShift.press("a", 10_000, { shiftKey: true });
    expect(capsLockAndShift.decisions).toEqual(["allow_always"]);
  });

  it("an event with no usable timestamp never arms (it fails closed), and is left out of the clock: the next well-formed key is judged on its own", () => {
    for (const at of [Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY]) {
      const { press, decisions } = mountedHandler(0);
      const counts = press("a", at);
      expect(decisions, String(at)).toEqual([]);
      expect(counts, String(at)).toEqual({ prevented: 0, stopped: 0 });
      press("a", 20_000); // armed: a quiet second since mounting and since any WELL-FORMED key
      expect(decisions, `${String(at)} then 20_000`).toEqual(["allow_once"]);
    }
  });

  it("keys with no meaning here stay quiet whether armed or not, and still move the clock", () => {
    const { press, decisions } = mountedHandler(0);
    for (const key of ["Enter", "b", "D", " ", "Tab"]) {
      const counts = press(key, 10_000);
      expect(counts, key).toEqual({ prevented: 0, stopped: 0 });
    }
    expect(decisions).toEqual([]);
    // Enter at 10_000 was typing: a bare `a` 500 ms later is refused
    press("a", 10_500);
    expect(decisions).toEqual([]);
  });

  it("reports, for every keydown, whether the shortcuts were armed for it -- the card's hint reads this", () => {
    const { press, armed } = mountedHandler(0);
    press("x", 100); // too early
    press("x", 5_000); // armed (long quiet second)
    press("x", 5_300); // typing resumed
    press("Shift", 9_000, { shiftKey: true }); // modifier tap after a long pause: armed
    press("a", 9_100); // answers; armed too (Shift was not typing)
    expect(armed).toEqual([false, true, false, true, true]);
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

  it("each button carries `data-approval-decision` naming its own decision -- the hook Electron's Approve menu clicks (review B)", () => {
    const buttons = decisionButtons(markup);
    const hooks = buttons.map((button) => button.match(/data-approval-decision="([^"]*)"/)?.[1] ?? "");
    expect(hooks).toEqual(["allow_once", "allow_always", "deny"]);
    // a click-through finds EXACTLY one element per selector on the page
    for (const decision of ["allow_once", "allow_always", "deny"]) {
      expect(markup.match(new RegExp(`data-approval-decision="${decision}"`, "g"))).toHaveLength(1);
    }
    expect(markup.match(/data-approval-decision=/g)).toHaveLength(3);
  });

  it("every hook is a real ApprovalDecision, and no hook is placed on anything but a button", () => {
    const decisions: readonly ApprovalDecision[] = ["allow_once", "allow_always", "deny"];
    for (const match of markup.matchAll(/<(\w+)[^>]*data-approval-decision="([^"]*)"/g)) {
      expect(match[1]).toBe("button");
      expect(decisions).toContain(match[2]);
    }
  });

  it("a freshly mounted card shows the key hints and no 'keys arm' line (the hint only appears after a refused key)", () => {
    expect(markup).not.toContain("Keys arm when you stop typing");
    expect(markup).not.toContain("keys-hint");
    expect(markup).not.toContain("invisible");
  });
});

describe("DecisionRow -- the disarmed look (review B finding 1)", () => {
  function renderRow(keysArmed: boolean): string {
    return renderToStaticMarkup(createElement(DecisionRow, { keysArmed, onDecide: () => {} }));
  }

  it("armed: the three key hints show and there is no hint line", () => {
    const markup = renderRow(true);
    expect(markup).not.toContain("invisible");
    expect(markup).not.toContain("Keys arm when you stop typing");
    expect(markup.match(/<kbd/g)).toHaveLength(3);
  });

  it("disarmed: the key hints stay in the layout but are hidden, and a quiet 11px faint line says why, under the buttons", () => {
    const markup = renderRow(false);
    expect(markup.match(/<kbd class="[^"]*\binvisible\b[^"]*"/g)).toHaveLength(3);
    const hint = markup.match(/<p[^>]*data-approval-role="keys-hint"[^>]*>[^<]*<\/p>/)?.[0] ?? "";
    expect(hint).toContain(">Keys arm when you stop typing</p>");
    for (const token of ["text-[11px]", "text-faint"]) {
      expect(hint).toContain(token);
    }
    // under the buttons: after the decision group closes, not inside it
    expect(markup.indexOf("keys-hint")).toBeGreaterThan(markup.lastIndexOf("</button>"));
  });

  it("the buttons are identical either way -- same names, same hooks, still clickable (a click is deliberate, never gated)", () => {
    for (const keysArmed of [true, false]) {
      const buttons = decisionButtons(renderRow(keysArmed));
      expect(buttons).toHaveLength(3);
      expect(buttons.map((button) => button.match(/aria-label="([^"]*)"/)?.[1])).toEqual(["a — allow once", "A — allow always", "d/Esc — deny"]);
      for (const button of buttons) {
        expect(button).not.toContain("disabled");
        expect(button).not.toContain("aria-disabled");
      }
    }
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

  // Danger ink on `--tint-bad` is about 2.8:1 in the light theme (review B2, ui-mac-native-plan.md
  // D11), and Deny's label and `d / esc` hint are danger ink -- so its hover must not put that tint
  // behind them. The hovered button answers with its border turning danger instead.
  it("Deny's hover is its border turning danger, never a tint behind its danger ink", () => {
    const [, allowAlways = "", deny = ""] = decisionButtons(markup);
    expect(deny).toContain("hover:border-danger");
    // no hover FILL of any kind (a regex, not a class-name literal: Tailwind scans test files too,
    // and a literal would emit a dead rule into the bundle)
    expect(deny).not.toMatch(/\bhover:bg-/);
    // the other secondary keeps its own hover, which has no danger ink to protect
    expect(allowAlways).toContain("hover:bg-surface-selected");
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

  // The red is the 3px left edge `index.css`'s `[data-sanitize-flag]` rule draws (the hook below is
  // what selects it); the TEXT is body ink, because danger on `--tint-bad` is about 2.8:1 in the
  // light theme (review B2, ui-mac-native-plan.md D11) and these notes name `⟨U+xxxx⟩` codepoints.
  it("renders each note under its established hook, as a tinted 8px-rounded 12px note in BODY ink (the red is the rule's left edge)", () => {
    const markup = renderPanel({ escapedNotice: "1 character escaped", nonAsciiWarning: true });
    for (const flag of ["non-ascii", "escaped"]) {
      const note = markup.match(new RegExp(`<p role="note" data-sanitize-flag="${flag}"[^>]*>`))?.[0] ?? "";
      for (const token of ["rounded-[8px]", "bg-tint-bad", "text-body", "text-[12px]", "px-2.5", "py-1.5"]) {
        expect(note, flag).toContain(token);
      }
      expect(note, flag).not.toContain("text-danger");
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

// webfetch-plan.md Task 15, coordinator ruling R4 (2026-10-02). "Allow always" on a `webfetch` card
// pins a SCOPE -- the host, and the port when it is not the scheme's default (webfetch.md §6.3) --
// and a person can read that scope in exactly one place: the card's summary line. `server`'s
// `WebApprovals` writes it with the one URL parser, and this client never parses a URL
// (webfetch.md §9.2), so it cannot work a port out for itself. `ApprovalPanel` already renders
// `summary` whole -- no clamp, no ellipsis, nothing between the server's sentence and the screen but
// `sanitize` -- so the component did not change. This pins that, because a later restyle that clamped
// the policy line to one row would hide "on port 8443" and leave the button beside it promising more
// than the card says.
//
// The two summaries are webfetch.md §6.5's two forms, character for character: a URL on a
// non-default port, and a URL on its scheme's default port.
const WEBFETCH_SCOPE_CASES = [
  {
    form: "non-default port",
    url: "https://example.com:8443/admin",
    summary: 'example.com:8443 is not an approved webfetch host and port; "Allow always" approves every later fetch from example.com on port 8443',
    scopeTail: "on port 8443",
  },
  {
    form: "default ports",
    url: "https://example.com/admin",
    summary: 'example.com is not an approved webfetch host; "Allow always" approves every later fetch from example.com on the default ports (80 for http, 443 for https)',
    scopeTail: "(80 for http, 443 for https)",
  },
] as const;

/** What React's static renderer writes for `text` between tags, so an expectation can be written as
 * the sentence it is rather than as its markup. */
function escapedText(text: string): string {
  return text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;").replaceAll("'", "&#x27;");
}

/** The markup inside the first element carrying `data-approval-role="<role>"`. */
function roleMarkup(markup: string, role: string): string {
  return markup.match(new RegExp(`<(\\w+)[^>]*data-approval-role="${role}"[^>]*>([\\s\\S]*?)</\\1>`))?.[2] ?? "";
}

describe("ApprovalTakeover -- a webfetch card names the scope Allow always pins (webfetch.md §6.5, ruling R4)", () => {
  it("shows the URL as its argument line and the server's scope sentence whole, beside the unchanged Allow always button -- for both summary forms", () => {
    const ordinaryButtons = decisionButtons(renderTakeover());
    for (const { form, url, summary, scopeTail } of WEBFETCH_SCOPE_CASES) {
      const markup = renderTakeover({ name: "webfetch", args: { url }, summary });

      // The WHAT: the tool's name, and the URL as the one argument line -- nothing around it,
      // nothing parsed out of it.
      expect(markup, form).toMatch(/data-approval-role="tool-name"[^>]*>webfetch<\/p>/);
      expect(roleMarkup(markup, "arguments"), form).toBe(escapedText(url));

      // The scope: the server's sentence, whole -- the tail that says WHICH ports included -- with
      // no ellipsis, no inline style and no clamp on the line that carries it. The class fragments
      // below are deliberately incomplete (a regex, not class-name literals): Tailwind scans test
      // files too, and a complete utility name here would emit a dead rule into the bundle.
      const policyLine = roleMarkup(markup, "policy");
      expect(policyLine, form).toContain(escapedText(summary));
      expect(policyLine, form).toContain(scopeTail);
      expect(policyLine, form).not.toContain("…");
      const policyTag = markup.match(/<p[^>]*data-approval-role="policy"[^>]*>/)?.[0] ?? "";
      expect(policyTag, form).not.toContain("style=");
      expect(policyTag, form).not.toMatch(/trunc|clamp|ellipsis|nowrap|overflow-hid/);

      // The button that sentence is read against: the very same Allow always button every other
      // card carries -- the client adds no host-specific button, which would need a parsed URL.
      const buttons = decisionButtons(markup);
      expect(buttons, form).toEqual(ordinaryButtons);
      const allowAlways = buttons[1] ?? "";
      expect(allowAlways, form).toContain('aria-label="A — allow always"');
      expect(allowAlways, form).toContain('data-approval-decision="allow_always"');
      expect(allowAlways, form).toContain(">Allow always<kbd");

      // A plain-ASCII URL and sentence trip no honesty warning.
      expect(markup, form).not.toContain("data-sanitize-flag");
    }
  });
});

// The T2b brief, section 3 (2026-10-06). "Allow always" on a `bash` card now pins a command PREFIX for
// this project (`git push`, `npm run dev`, `python3`), and the server's summary ends with one sentence
// saying which -- or that this command cannot be remembered (`crates/core/src/policy.rs`'s
// `allow_always_sentence`). A person can read what the button will remember in exactly one place: the
// card's policy line. `ApprovalPanel` renders `summary` whole -- no clamp, no ellipsis, nothing
// between the server's sentence and the screen but `sanitize` -- so the component did not change; this
// pins that for the three forms of the sentence, because a later restyle that clamped the line to one
// row would cut the sentence off and leave the button promising more than the card says. The
// summaries are the daemon's own, character for character: the rejection reasons joined by "; ", then
// the sentence, whose leading ". " is part of it.
const BASH_REMEMBER_CASES = [
  {
    form: "one prefix",
    command: "date",
    summary: 'date: not on the v1 allowlist. "Allow always" approves every later `date` command in this project.',
    sentenceTail: '"Allow always" approves every later `date` command in this project.',
  },
  {
    form: "two prefixes",
    command: "git push origin main && npm run dev",
    summary:
      'git: subcommand must be a bare one of [diff, log, status]; npm: not on the v1 allowlist. "Allow always" approves every later `git push` and `npm run dev` commands in this project.',
    sentenceTail: '"Allow always" approves every later `git push` and `npm run dev` commands in this project.',
  },
  {
    form: "nothing to remember",
    command: "sudo rm -rf build",
    summary: 'sudo: not on the v1 allowlist. "Allow always" cannot remember this command; it will ask again.',
    sentenceTail: '"Allow always" cannot remember this command; it will ask again.',
  },
] as const;

describe("ApprovalTakeover -- a bash card names what Allow always will remember (the T2b brief, section 3)", () => {
  it("shows the whole command as its argument line and the server's summary whole, last sentence included -- for all three forms", () => {
    const ordinaryButtons = decisionButtons(renderTakeover());
    for (const { form, command, summary, sentenceTail } of BASH_REMEMBER_CASES) {
      const markup = renderTakeover({ name: "bash", args: { command }, summary });

      expect(markup, form).toMatch(/data-approval-role="tool-name"[^>]*>bash<\/p>/);
      expect(roleMarkup(markup, "arguments"), form).toBe(escapedText(command));

      // The sentence the person reads the Allow always button against: whole, with no ellipsis, no
      // inline style and no clamp on the line that carries it. The class fragments below are
      // deliberately incomplete (a regex, not class-name literals): Tailwind scans test files too,
      // and a complete utility name here would emit a dead rule into the bundle.
      const policyLine = roleMarkup(markup, "policy");
      expect(policyLine, form).toContain(escapedText(summary));
      expect(policyLine, form).toContain(escapedText(sentenceTail));
      expect(policyLine, form).not.toContain("…");
      const policyTag = markup.match(/<p[^>]*data-approval-role="policy"[^>]*>/)?.[0] ?? "";
      expect(policyTag, form).not.toContain("style=");
      expect(policyTag, form).not.toMatch(/trunc|clamp|ellipsis|nowrap|overflow-hid/);

      // The button that sentence is read against is the very same Allow always button every other
      // card carries -- the client adds no bash-specific button and parses no command.
      const buttons = decisionButtons(markup);
      expect(buttons, form).toEqual(ordinaryButtons);
      expect(buttons[1] ?? "", form).toContain('data-approval-decision="allow_always"');

      // Plain-ASCII text trips no honesty warning.
      expect(markup, form).not.toContain("data-sanitize-flag");
    }
  });

  it("a long summary is not cut either: a command that does not parse is quoted in it, and the sentence still ends the line", () => {
    const command = `echo "${"x".repeat(600)}`;
    const summary = `command does not parse as bash: ${command}. "Allow always" cannot remember this command; it will ask again.`;
    const policyLine = roleMarkup(renderTakeover({ name: "bash", args: { command }, summary }), "policy");
    expect(policyLine).toContain("x".repeat(600));
    expect(policyLine).toContain(escapedText('"Allow always" cannot remember this command; it will ask again.'));
    expect(policyLine).not.toContain("…");
  });
});
