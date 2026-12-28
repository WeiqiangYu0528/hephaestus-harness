import { describe, expect, it } from "vitest";

import {
  ARGUMENT_BLOCK_STYLE,
  answerFront,
  argumentLines,
  decisionForKey,
  decisionForKeyEvent,
  decisionLabel,
  dismissDecided,
  initialApprovalQueue,
  requestApproval,
  resolveApproval,
  singleArgumentText,
  wrap,
} from "./approvals";
import { sanitize } from "../projection/sanitize";
import type { ApprovalQueue, KeyModifiers, PendingApproval } from "./approvals";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { SessionId } from "../wire/generated/SessionId";
import type { ToolCallId } from "../wire/generated/ToolCallId";

function approvalId(n: number): ApprovalId {
  return n as ApprovalId;
}

function sessionId(id: string): SessionId {
  return id as SessionId;
}

function prompt(call: string, name = "bash", args: unknown = { command: "date" }): ApprovalPrompt {
  return { call: call as ToolCallId, name, args, summary: "not on the v1 allowlist", policy: "tool-policy" };
}

function pending(approval: number, call: string): PendingApproval {
  return { approval: approvalId(approval), session: sessionId("s1"), prompt: prompt(call) };
}

describe("requestApproval (the inbound gate, request side)", () => {
  it("refuses loudly and never queues when Approvals is unserved", () => {
    const outcome = requestApproval(initialApprovalQueue(), approvalId(0), sessionId("s1"), prompt("toolu_9"), false);
    expect(outcome.queue).toEqual([]);
    expect(outcome.banner).not.toBeNull();
    expect(outcome.banner).toContain("Approvals");
    expect(outcome.banner).toContain("without advertising");
  });

  it("queues at the tail when Approvals is served", () => {
    const outcome = requestApproval(initialApprovalQueue(), approvalId(0), sessionId("s1"), prompt("toolu_9"), true);
    expect(outcome.banner).toBeNull();
    expect(outcome.queue).toEqual([pending(0, "toolu_9")]);
  });

  it("a second request queues behind the first rather than overwriting it", () => {
    const first = requestApproval(initialApprovalQueue(), approvalId(0), sessionId("s1"), prompt("toolu_9"), true);
    const second = requestApproval(first.queue, approvalId(1), sessionId("s1"), prompt("toolu_10"), true);
    expect(second.queue).toEqual([pending(0, "toolu_9"), pending(1, "toolu_10")]);
  });
});

describe("resolveApproval (the inbound gate, resolved side)", () => {
  it("refuses loudly and changes NO dialog state when Approvals is unserved", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9")];
    const outcome = resolveApproval(queue, approvalId(0), sessionId("s1"), false);
    expect(outcome.banner).not.toBeNull();
    expect(outcome.banner).toContain("Approvals");
    expect(outcome.queue).toEqual(queue);
    expect(outcome.wasOpen).toBe(false);
  });

  it("keeps a different session's prompt even if an id or call is reused", () => {
    const a = pending(0, "read");
    const b = { ...pending(0, "read"), session: sessionId("s2") };
    const queue = [a, b];
    expect(resolveApproval(queue, b.approval, b.session, true)).toMatchObject({queue: [a], wasOpen: true});
    expect(dismissDecided(queue, b.prompt.call, b.session)).toEqual({queue: [a], wasOpen: true});
  });

  it("dismisses exactly the matching id when Approvals is served, and reports it was open", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9"), pending(1, "toolu_10")];
    const outcome = resolveApproval(queue, approvalId(0), sessionId("s1"), true);
    expect(outcome.queue).toEqual([pending(1, "toolu_10")]);
    expect(outcome.wasOpen).toBe(true);
    expect(outcome.banner).toBeNull();
  });

  it("dismissing a QUEUED (not-yet-open) id is silent -- wasOpen is false", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9"), pending(1, "toolu_10")];
    const outcome = resolveApproval(queue, approvalId(1), sessionId("s1"), true);
    expect(outcome.queue).toEqual([pending(0, "toolu_9")]);
    expect(outcome.wasOpen).toBe(false);
  });

  it("an unknown id is a silent no-op, never a banner or a throw", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9")];
    const outcome = resolveApproval(queue, approvalId(99), sessionId("s1"), true);
    expect(outcome.queue).toEqual(queue);
    expect(outcome.wasOpen).toBe(false);
    expect(outcome.banner).toBeNull();
  });
});

describe("dismissDecided (an ApprovalDecided journal event, case (b) of spec §7.5)", () => {
  it("removes the matching call and reports whether it was the open (front) one", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9"), pending(1, "toolu_10")];
    const front = dismissDecided(queue, "toolu_9" as ToolCallId, sessionId("s1"));
    expect(front.queue).toEqual([pending(1, "toolu_10")]);
    expect(front.wasOpen).toBe(true);

    const queued = dismissDecided(queue, "toolu_10" as ToolCallId, sessionId("s1"));
    expect(queued.queue).toEqual([pending(0, "toolu_9")]);
    expect(queued.wasOpen).toBe(false);
  });

  it("an unknown call is a silent no-op", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9")];
    const outcome = dismissDecided(queue, "toolu_unknown" as ToolCallId, sessionId("s1"));
    expect(outcome.queue).toEqual(queue);
    expect(outcome.wasOpen).toBe(false);
  });
});

describe("answerFront", () => {
  it("null on an empty queue", () => {
    expect(answerFront(initialApprovalQueue(), undefined)).toBeNull();
  });

  it("pops the front and opens the next merely by index 0 changing", () => {
    const queue: ApprovalQueue = [pending(0, "toolu_9"), pending(1, "toolu_10")];
    const outcome = answerFront(queue, queue[0]);
    expect(outcome).not.toBeNull();
    expect(outcome?.approval).toEqual(approvalId(0));
    expect(outcome?.queue).toEqual([pending(1, "toolu_10")]);
  });
});

describe("decisionLabel", () => {
  it("covers all five ApprovalDecision values with a distinct label", () => {
    const decisions: ApprovalDecision[] = ["allow_once", "allow_always", "deny", "cancelled", "timed_out"];
    const labels = decisions.map(decisionLabel);
    expect(new Set(labels).size).toBe(5);
    expect(decisionLabel("allow_once")).toBe("allowed once");
    expect(decisionLabel("allow_always")).toBe("allowed always");
    expect(decisionLabel("deny")).toBe("denied");
    expect(decisionLabel("cancelled")).toBe("cancelled");
    expect(decisionLabel("timed_out")).toBe("timed out");
  });
});

describe("decisionForKey (the four-key vocabulary, Constraint 2's outbound half)", () => {
  it("maps a/Shift+A/d/Escape and nothing else", () => {
    expect(decisionForKey("a", false)).toBe("allow_once");
    expect(decisionForKey("A", true)).toBe("allow_always");
    expect(decisionForKey("d", false)).toBe("deny");
    expect(decisionForKey("Escape", false)).toBe("deny");
  });

  it("allow-once versus allow-always follows the SHIFT KEY, not the letter's case (review B: Caps Lock turned a bare `a` into allow-always)", () => {
    // Caps Lock on, Shift up: the browser reports the capital letter, but nobody held Shift.
    expect(decisionForKey("A", false)).toBe("allow_once");
    // Caps Lock on, Shift held: the browser reports the LOWERCASE letter -- and Shift is down.
    expect(decisionForKey("a", true)).toBe("allow_always");
  });

  it("every other key is a quiet no-op, including Enter and the D/Ctrl+Enter variants -- with Shift up or down", () => {
    for (const shift of [false, true]) {
      for (const key of ["Enter", "D", "Tab", " ", "Backspace", "1", "y", "n", "Y", "N"]) {
        expect(decisionForKey(key, shift), `${key} shift=${String(shift)}`).toBeNull();
      }
    }
  });

  it("`d` and Escape deny whatever Shift says: their meaning did not change", () => {
    for (const shift of [false, true]) {
      expect(decisionForKey("d", shift)).toBe("deny");
      expect(decisionForKey("Escape", shift)).toBe("deny");
    }
  });
});

// THE EXHAUSTIVE KEY×MODIFIER SWEEP (Global Constraint 2:
// `approvals_unserved_produces_no_approval_effect_for_any_key`, `app.rs:2157`, restated for a
// browser's own modifier vocabulary): swept over every letter, digit, and a representative set
// of special keys, crossed with every one of the sixteen Ctrl/Meta/Alt/Shift modifier combinations
// -- proving "no key on EITHER path" rather than "not these four keys we happened to think of".
const NO_MODIFIERS: KeyModifiers = { ctrl: false, meta: false, alt: false, shift: false };
const ALL_MODIFIER_COMBINATIONS: readonly KeyModifiers[] = [false, true].flatMap((ctrl) =>
  [false, true].flatMap((meta) =>
    [false, true].flatMap((alt) => [false, true].map((shift): KeyModifiers => ({ ctrl, meta, alt, shift }))),
  ),
);
const ALL_LETTERS = Array.from({ length: 26 }, (_, i) => String.fromCharCode(97 + i)); // a..z
const ALL_DIGITS = Array.from({ length: 10 }, (_, i) => String(i));
const SPECIAL_KEYS = [
  "Enter",
  "Tab",
  " ",
  "Backspace",
  "Delete",
  "ArrowUp",
  "ArrowDown",
  "ArrowLeft",
  "ArrowRight",
  "Home",
  "End",
  "PageUp",
  "PageDown",
  "F1",
  "Shift",
  "Control",
  "Meta",
  "Alt",
  "CapsLock",
  "Insert",
];
const EVERY_SWEPT_KEY = [
  ...ALL_LETTERS,
  ...ALL_LETTERS.map((l) => l.toUpperCase()),
  ...ALL_DIGITS,
  ...SPECIAL_KEYS,
  "Escape",
];

describe("decisionForKeyEvent (the exhaustive key×modifier sweep)", () => {
  it("sweeps all sixteen Ctrl/Meta/Alt/Shift combinations, each exactly once", () => {
    expect(ALL_MODIFIER_COMBINATIONS).toHaveLength(16);
    expect(new Set(ALL_MODIFIER_COMBINATIONS.map((m) => JSON.stringify(m))).size).toBe(16);
  });

  it("with no Ctrl/Meta/Alt, Shift up or down: ONLY a/A/d/Escape produce a decision -- every other swept key is null", () => {
    const decisionKeys = new Set(["a", "A", "d", "Escape"]);
    for (const shift of [false, true]) {
      for (const key of EVERY_SWEPT_KEY) {
        const decision = decisionForKeyEvent(key, { ...NO_MODIFIERS, shift });
        if (decisionKeys.has(key)) {
          expect(decision, `${key} shift=${String(shift)}`).not.toBeNull();
        } else {
          expect(decision, `${key} shift=${String(shift)}`).toBeNull();
        }
      }
    }
  });

  it("with ANY of Ctrl/Meta/Alt held (Shift up or down), EVERY key -- including a/A/d/Escape -- produces no decision", () => {
    const modifiedCombinations = ALL_MODIFIER_COMBINATIONS.filter((m) => m.ctrl || m.meta || m.alt);
    expect(modifiedCombinations).toHaveLength(14);
    for (const modifiers of modifiedCombinations) {
      for (const key of [...EVERY_SWEPT_KEY, "a", "A", "d", "Escape"]) {
        expect(decisionForKeyEvent(key, modifiers), `${key} with ${JSON.stringify(modifiers)}`).toBeNull();
      }
    }
  });

  it("Ctrl+C specifically produces no decision, leaving the browser's own copy untouched", () => {
    expect(decisionForKeyEvent("c", { ...NO_MODIFIERS, ctrl: true })).toBeNull();
    expect(decisionForKeyEvent("c", { ...NO_MODIFIERS, meta: true })).toBeNull();
  });

  it("Shift is NOT a blocker -- it picks the answer: Shift+a allows-always, and the letter's case does not matter", () => {
    // Shift never blocks (Shift+a is how allow-always is typed), but it is no longer inferred from
    // `event.key`'s case either: with Caps Lock on, a bare `a` arrives as "A" (review B).
    expect(decisionForKeyEvent("a", { ...NO_MODIFIERS, shift: true })).toBe("allow_always");
    expect(decisionForKeyEvent("A", { ...NO_MODIFIERS, shift: true })).toBe("allow_always");
    expect(decisionForKeyEvent("a", NO_MODIFIERS)).toBe("allow_once");
    expect(decisionForKeyEvent("A", NO_MODIFIERS)).toBe("allow_once");
  });
});

/** The reassembly property `wrap` actually promises (the TUI's `wrap_never_drops_a_character`,
 * restated for a wrapper that also hard-splits mid-token): every NON-WHITESPACE character of the
 * input appears, in order, somewhere in the output -- word-wrapping only ever changes how much
 * horizontal whitespace separates tokens, never which tokens exist. Collapsing all whitespace on
 * both sides before comparing is what makes this robust to a hard-split line boundary landing
 * where the original text had no space at all. */
function nonWhitespace(text: string): string {
  return text.replace(/\s+/g, "");
}

describe("wrap (S7: nothing truncates)", () => {
  it("reassembles to the original text verbatim -- the whole-bash-command property", () => {
    const command = 'curl -s --max-time 10 "https://wttr.in/Vancouver?format=j1"';
    const lines = wrap(command, 20);
    expect(nonWhitespace(lines.join(""))).toBe(nonWhitespace(command));
    for (const line of lines) {
      expect(Array.from(line).length).toBeLessThanOrEqual(20);
    }
  });

  it("a very long command's tail is still present after wrapping (never ellipsised)", () => {
    const long = `bash -c ${"x".repeat(450)}`;
    const lines = wrap(long, 40);
    expect(nonWhitespace(lines.join(""))).toBe(nonWhitespace(long));
    expect(lines.join("\n")).toContain("x".repeat(10)); // the tail survived, unabridged
    expect(lines.some((l) => l.includes("…"))).toBe(false);
  });

  it("hard-splits a single token wider than the whole width (a URL, a base64 blob)", () => {
    const url = "https://example.com/" + "a".repeat(100);
    const lines = wrap(url, 20);
    expect(lines.length).toBeGreaterThan(1);
    expect(lines.join("")).toBe(url);
    for (const line of lines) {
      expect(Array.from(line).length).toBeLessThanOrEqual(20);
    }
  });

  it("preserves a blank line rather than dropping it", () => {
    expect(wrap("", 20)).toEqual([""]);
  });
});

describe("argumentLines (the WHAT, per tool, spec §7.2 item 2)", () => {
  it("bash shows its whole command, wrapped", () => {
    const lines = argumentLines("bash", { command: "echo hi" }, 40);
    expect(lines.join(" ")).toBe("echo hi");
  });

  it("read/write/edit show their path", () => {
    expect(argumentLines("read", { path: "/etc/hosts" }, 40).join(" ")).toBe("/etc/hosts");
    expect(argumentLines("write", { path: "/tmp/x" }, 40).join(" ")).toBe("/tmp/x");
    expect(argumentLines("edit", { path: "/tmp/y" }, 40).join(" ")).toBe("/tmp/y");
  });

  // Test 9: a malformed bash call (missing "command") degrades to pretty JSON, never an empty
  // box -- honest for a tool this client cannot summarize any other way.
  it("a bash call whose command key is missing degrades to pretty JSON, not an empty box", () => {
    const lines = argumentLines("bash", { notCommand: "oops" }, 60);
    const rendered = lines.join("\n");
    expect(rendered.length).toBeGreaterThan(0);
    expect(rendered).toContain("notCommand");
    expect(rendered).toContain("oops");
  });

  it("a bash call whose command is not a string also degrades to pretty JSON", () => {
    const lines = argumentLines("bash", { command: 42 }, 60);
    expect(lines.join("\n")).toContain("42");
  });

  it("an unknown tool name falls back to pretty JSON, never throws", () => {
    const lines = argumentLines("some_future_tool", { anything: [1, 2, 3] }, 60);
    expect(lines.join("\n")).toContain("anything");
  });
});

// webfetch-plan.md Task 15, webfetch.md §9.2: a `webfetch` approval shows its URL as the card's one
// argument line, VERBATIM, the way `bash` shows its command -- and THE CLIENT DOES NOT PARSE IT. The
// browser's URL parser and the server crate's (`hephaestus_fetch::parse`) could disagree about the
// host, and a card that names a different host than the one being approved is the worst possible
// bug in an approval surface; the host (and, since coordinator ruling R4, the port) that "Allow
// always" pins is the SERVER's summary to state. So the proof is not "an ordinary URL comes back":
// it is that strings a URL parser WOULD rewrite come back exactly as written.
describe("singleArgumentText -- a webfetch call shows its url, verbatim (webfetch.md §9.2)", () => {
  // Each of these is changed by `new URL(..).href` (scheme and host lower-cased, a default port
  // dropped, dot segments resolved, a bare host given a "/", a space percent-encoded, an IDN host
  // turned into punycode, surrounding whitespace stripped) -- the first assertion below checks
  // that, so an unchanged return is this function declining to parse (or trim), not the string
  // happening to be canonical already.
  const PARSER_REWRITES = [
    "HTTPS://Example.COM:443/a/../b?q=1#frag",
    "http://example.com:80",
    "https://example.com:8443/admin?x=%7e&y=a b#top",
    "https://example.com@EVIL.test:443/",
    "https://exämple.com/ü",
    "  https://example.com/path\n",
  ];

  it("returns the url exactly as the model wrote it, including every string a URL parser would rewrite", () => {
    for (const url of PARSER_REWRITES) {
      expect(new URL(url).href, `${url} is only a useful fixture if a parser would change it`).not.toBe(url);
      expect(singleArgumentText("webfetch", { url }), url).toBe(url);
    }
  });

  it("a very long url is returned whole: nothing here truncates (CSS wraps it, the block scrolls it)", () => {
    const url = `https://example.com/${"a".repeat(300)}`;
    expect(singleArgumentText("webfetch", { url })).toBe(url);
  });

  it("a webfetch call whose url is missing or not a string degrades to pretty JSON, never to an empty box", () => {
    expect(singleArgumentText("webfetch", {})).toBe("{}");
    expect(singleArgumentText("webfetch", { notUrl: "https://example.com" })).toBe('{\n  "notUrl": "https://example.com"\n}');
    expect(singleArgumentText("webfetch", { url: 42 })).toBe('{\n  "url": 42\n}');
    expect(singleArgumentText("webfetch", { url: null })).toBe('{\n  "url": null\n}');
    expect(singleArgumentText("webfetch", { url: ["https://example.com"] })).toBe('{\n  "url": [\n    "https://example.com"\n  ]\n}');
    expect(singleArgumentText("webfetch", null)).toBe("null");
    expect(singleArgumentText("webfetch", "https://example.com")).toBe('"https://example.com"');
  });

  it("only webfetch takes the url arm: another tool's url argument is just pretty JSON", () => {
    expect(singleArgumentText("bash", { url: "https://example.com" })).toBe('{\n  "url": "https://example.com"\n}');
    expect(singleArgumentText("some_future_tool", { url: "https://example.com" })).toBe('{\n  "url": "https://example.com"\n}');
  });
});

// docs/design/websearch.md: a `websearch` approval shows its QUERY as the card's one argument line,
// VERBATIM, the way `webfetch` shows its url. What a person approves is the text the model is about
// to send to a third party (the search provider), so the card must show those exact characters --
// not trimmed, not collapsed, not re-quoted -- and `max_results`, which changes how much comes
// back and not what leaves, is not what is being approved. Mirrors the `"websearch"` arm added to
// `argument_lines` in `crates/tui/src/screens/approval.rs`: a port that gains an arm its source
// lacks has drifted (webfetch.md §9.3).
describe("singleArgumentText -- a websearch call shows its query, verbatim (the websearch spec)", () => {
  it("returns the query exactly as the model wrote it: quotes, operators, blanks, newlines, non-ASCII", () => {
    for (const query of [
      "rust ownership rules",
      '"exact phrase" site:docs.rs -tokio',
      "  padded with blanks  ",
      "two\nlines",
      "tab\tseparated",
      "検索 クエリ ünïcode",
    ]) {
      expect(singleArgumentText("websearch", { query }), JSON.stringify(query)).toBe(query);
    }
  });

  it("max_results is not what a human approves: the card shows the query alone", () => {
    expect(singleArgumentText("websearch", { query: "rust ownership", max_results: 10 })).toBe("rust ownership");
  });

  it("a query at the 400-character cap is returned whole: nothing here truncates (CSS wraps it, the block scrolls it)", () => {
    const query = "q".repeat(400);
    expect(singleArgumentText("websearch", { query })).toBe(query);
  });

  it("a websearch call whose query is missing or not a string degrades to pretty JSON, never to an empty box", () => {
    expect(singleArgumentText("websearch", {})).toBe("{}");
    expect(singleArgumentText("websearch", { max_results: 3 })).toBe('{\n  "max_results": 3\n}');
    expect(singleArgumentText("websearch", { query: 42 })).toBe('{\n  "query": 42\n}');
    expect(singleArgumentText("websearch", { query: null })).toBe('{\n  "query": null\n}');
    expect(singleArgumentText("websearch", { query: ["rust"] })).toBe('{\n  "query": [\n    "rust"\n  ]\n}');
    expect(singleArgumentText("websearch", null)).toBe("null");
    expect(singleArgumentText("websearch", "rust")).toBe('"rust"');
  });

  it("only websearch takes the query arm: another tool's query argument is just pretty JSON", () => {
    expect(singleArgumentText("webfetch", { query: "rust" })).toBe('{\n  "query": "rust"\n}');
    expect(singleArgumentText("bash", { query: "rust" })).toBe('{\n  "query": "rust"\n}');
    expect(singleArgumentText("some_future_tool", { query: "rust" })).toBe('{\n  "query": "rust"\n}');
  });
});

describe("ARGUMENT_BLOCK_STYLE (the CSS ruling, asserted against the style object itself)", () => {
  it("wraps and never ellipsises or clamps -- the two unconditionally-forbidden properties", () => {
    expect(ARGUMENT_BLOCK_STYLE.whiteSpace).toBe("pre-wrap");
    expect(ARGUMENT_BLOCK_STYLE.overflowWrap).toBe("anywhere");
    expect("textOverflow" in ARGUMENT_BLOCK_STYLE).toBe(false);
    expect("WebkitLineClamp" in ARGUMENT_BLOCK_STYLE).toBe(false);
    expect("webkitLineClamp" in ARGUMENT_BLOCK_STYLE).toBe(false);
  });

  it("the ruling read literally: a maxHeight is only ever paired with a REAL scrollbar", () => {
    // "no max-height WITHOUT a visible scrollbar" forbids the COMBINATION, not maxHeight alone --
    // if this object ever declares one, `overflow`/`overflowY` must be "auto" or "scroll" (never
    // "hidden"/"visible", which would silently clip with no way to reach the rest).
    const style: Record<string, unknown> = ARGUMENT_BLOCK_STYLE;
    if ("maxHeight" in style) {
      const overflow = style.overflowY ?? style.overflow;
      expect(["auto", "scroll"]).toContain(overflow);
    }
  });
});

// F4/F3 fix (adversarial review 2026-08-29, batch W6): `ui/ApprovalTakeover.tsx`'s render path
// no longer calls `wrap()` at all -- `singleArgumentText` then `sanitize(_, "strict")` is the
// WHOLE composition now, and `ARGUMENT_BLOCK_STYLE`'s CSS (asserted above) does 100% of the
// wrapping, at render time, with zero rewriting. Unlike `wrap()`'s own tests above (a real
// word-wrapper, whose contract legitimately changes how much whitespace separates tokens at a
// wrap point -- `nonWhitespace` is the CORRECT comparator for THAT contract), this composition
// has no excuse to touch whitespace at all, so every assertion below is an EXACT, byte-for-byte
// comparison -- the ABSOLUTE requirement the review's own fix text states, restated here against
// the actual render-path function rather than against `wrap()`, which never appears in it. Every
// case names a whitespace character `wrap()`'s old `/\s+/`-split-and-rejoin used to mangle: a
// tab, a run of indentation spaces, and U+00A0 (which JavaScript's `\s` matches, and which
// `wrap()` silently rewrote to a plain ASCII space -- the exact character S5's own warning tells
// a human to "check," now gone from the screen before they can).
describe("the render path's exact preservation (F4: singleArgumentText -> sanitize, no wrap)", () => {
  function renderedArgumentText(name: string, args: unknown): string {
    return sanitize(singleArgumentText(name, args), "strict").text;
  }

  it("preserves a literal TAB between arguments, byte for byte", () => {
    const command = "printf\t'a\tb'";
    expect(renderedArgumentText("bash", { command })).toBe(command);
  });

  it("preserves multi-line indentation exactly -- no line is re-flowed or re-spaced", () => {
    const command = "bash -c 'if true; then\n    echo indented\nfi'";
    expect(renderedArgumentText("bash", { command })).toBe(command);
  });

  it("preserves U+00A0 (non-breaking space) as itself, never rewritten to an ASCII space", () => {
    const command = `echo${"\u00A0"}hello`; // U+00A0 between the tokens, NOT a plain ASCII " ".
    const rendered = renderedArgumentText("bash", { command });
    expect(rendered).toBe(command);
    expect(rendered).toContain("\u00A0");
    expect(rendered).not.toBe("echo hello"); // the ASCII-space-rewritten shape `wrap()` used to produce.
  });

  it("a command with no attack-table characters at all reassembles byte-for-byte, including its exact spacing", () => {
    const command = 'curl -s   --max-time 10  "https://wttr.in/Vancouver?format=j1"'; // irregular spacing, on purpose.
    expect(renderedArgumentText("bash", { command })).toBe(command);
  });

  it("a very long single token (a URL) survives unbroken -- CSS wraps it, this function never hard-splits it", () => {
    const url = "https://example.com/" + "a".repeat(300);
    const command = `curl ${url}`;
    expect(renderedArgumentText("bash", { command })).toBe(command);
  });

  it("a bidi override inside a webfetch url is escaped to a visible marker, not rewritten away: the sanitizer sees the url as the model wrote it", () => {
    // A parser would turn U+202E into `%E2%80%AE`, which reads as harmless noise; the card must
    // show the marker instead (webfetch.md §9.2: the client never parses the url).
    const url = "https://example.com/\u202Egpj.exe";
    expect(renderedArgumentText("webfetch", { url })).toBe("https://example.com/⟨U+202E⟩gpj.exe");
  });

  it("a bidi override inside a websearch query is escaped to a visible marker too: a query is model-written text bound for a third party, and what the card shows must be what is sent", () => {
    const query = "invoice \u202Egpj.exe";
    expect(renderedArgumentText("websearch", { query })).toBe("invoice ⟨U+202E⟩gpj.exe");
  });
});
