// The Settings sheet's "Web search" key row (docs/design/websearch.md, user rulings 2026-10-03):
// the pure decisions (`webSearchStatusLine`, `canSaveKey`, `offersRemove`, `saveDraft`,
// `inputKeyAction`), the markup of the presentational half rendered with `react-dom/server`'s
// `renderToStaticMarkup` (a real renderer that needs no DOM -- Global Constraint 13 bans jsdom;
// `ui/SettingsSheet.test.ts` already uses this pattern) and `createElement`, never JSX (this file
// is `.ts`), and the one property this row exists to keep: a typed key leaves the input when it
// is submitted, goes out in one request, and is on no screen and in no store afterwards.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { createStore } from "../runtime/store";
import type { Connected, WebSearchKeyStatus } from "../runtime/store";
import { WebSearchKey, WebSearchKeyView, canSaveKey, inputKeyAction, offersRemove, saveDraft, webSearchStatusLine } from "./WebSearchKey";
import type { WebSearchKeyViewProps } from "./WebSearchKey";

const NOT_SET: WebSearchKeyStatus = { configured: false, source: null };
const FROM_FILE: WebSearchKeyStatus = { configured: true, source: "file" };
const FROM_ENV: WebSearchKeyStatus = { configured: true, source: "env" };

const SECRET = "tvly-dev-SECRET0123456789abcdef";

const noop = (): void => undefined;

function viewProps(overrides: Partial<WebSearchKeyViewProps> = {}): WebSearchKeyViewProps {
  return { status: null, notice: null, busy: false, draft: "", onDraftChange: noop, onSave: noop, onRemove: noop, ...overrides };
}

function render(overrides: Partial<WebSearchKeyViewProps> = {}): string {
  return renderToStaticMarkup(createElement(WebSearchKeyView, viewProps(overrides)));
}

/** Every `<button …>` opening tag in `markup`, in document order. */
function buttonTags(markup: string): string[] {
  return markup.match(/<button\b[^>]*>/g) ?? [];
}

/** The one button whose text is `label`, as its opening tag, or `undefined`. */
function buttonLabelled(markup: string, label: string): string | undefined {
  const match = new RegExp(`(<button\\b[^>]*>)${label}</button>`).exec(markup);
  return match?.[1];
}

/** Whether an opening tag carries the `disabled` attribute itself -- not merely a `disabled:`
 * Tailwind variant in its class list, which every one of this row's buttons has. */
function isDisabled(tag: string | undefined): boolean {
  return tag !== undefined && /\sdisabled=""/.test(tag);
}

/** The `<input …>` tag, or `undefined`. */
function inputTag(markup: string): string | undefined {
  return markup.match(/<input\b[^>]*>/)?.[0];
}

// ---------------------------------------------------------------------------------------
// The status line: three states the brief names, nothing else invented.
// ---------------------------------------------------------------------------------------

describe("webSearchStatusLine", () => {
  it("says 'Key saved. New sessions can search the web.' for a key in the credentials file", () => {
    expect(webSearchStatusLine(FROM_FILE)).toBe("Key saved. New sessions can search the web.");
  });

  it("says where to get one when none is set", () => {
    expect(webSearchStatusLine(NOT_SET)).toBe("Not set. Get a free key at tavily.com.");
  });

  it("says the key comes from the daemon's environment when it does", () => {
    expect(webSearchStatusLine(FROM_ENV)).toBe("Using TAVILY_API_KEY from the daemon's environment.");
  });

  it("says nothing before the daemon has answered: no invented 'not set'", () => {
    expect(webSearchStatusLine(null)).toBe("");
  });

  it("is total over what the protocol can say, including a source with no key behind it", () => {
    expect(webSearchStatusLine({ configured: true, source: null })).toBe("Key saved. New sessions can search the web.");
    expect(webSearchStatusLine({ configured: false, source: "file" })).toBe("Not set. Get a free key at tavily.com.");
  });
});

// ---------------------------------------------------------------------------------------
// The buttons.
// ---------------------------------------------------------------------------------------

describe("canSaveKey -- disabled while empty or pending", () => {
  it("is false for an empty draft and for one of nothing but blanks", () => {
    expect(canSaveKey("", false)).toBe(false);
    expect(canSaveKey("   ", false)).toBe(false);
    expect(canSaveKey("\t\n", false)).toBe(false);
  });

  it("is true for a draft with a key in it", () => {
    expect(canSaveKey("tvly-abc", false)).toBe(true);
    expect(canSaveKey("  tvly-abc  ", false)).toBe(true);
  });

  it("is false whenever a request cannot be sent, whatever the draft", () => {
    expect(canSaveKey("tvly-abc", true)).toBe(false);
    expect(canSaveKey("", true)).toBe(false);
  });
});

describe("offersRemove -- only when the key is in the file", () => {
  it("is true exactly for a configured key whose source is 'file'", () => {
    expect(offersRemove(FROM_FILE)).toBe(true);
    expect(offersRemove(FROM_ENV)).toBe(false);
    expect(offersRemove(NOT_SET)).toBe(false);
    expect(offersRemove(null)).toBe(false);
    expect(offersRemove({ configured: false, source: "file" })).toBe(false);
  });
});

// ---------------------------------------------------------------------------------------
// THE INPUT IS EMPTY AFTER A SAVE, and the key is only what was typed.
// ---------------------------------------------------------------------------------------

/** `saveDraft` with a recording `send`: what it returned, and every key it handed over. */
function save(draft: string, busy = false): { next: string; sent: string[] } {
  const sent: string[] = [];
  const next = saveDraft(draft, busy, (key) => sent.push(key));
  return { next, sent };
}

describe("saveDraft -- what one Save does: send the key, and leave the input EMPTY", () => {
  it("hands over the key once and returns an empty draft", () => {
    expect(save(SECRET)).toEqual({ next: "", sent: [SECRET] });
  });

  it("trims the blanks a paste carries (a password field hides them, a daemon would refuse them)", () => {
    expect(save("  tvly-abc \n")).toEqual({ next: "", sent: ["tvly-abc"] });
  });

  it("whatever was typed, the input is empty after a save: one key sent, nothing kept", () => {
    for (const typed of ["tvly-a", " tvly-b", "tvly-c ", "x", "a b c", "ünï-κey", "\u202Etvly-d", "tvly-".repeat(100)]) {
      const { next, sent } = save(typed);
      expect(next, JSON.stringify(typed)).toBe("");
      expect(sent, JSON.stringify(typed)).toEqual([typed.trim()]);
    }
  });

  it("sends nothing and keeps the draft when there is no key in it", () => {
    expect(save("")).toEqual({ next: "", sent: [] });
    expect(save("   ")).toEqual({ next: "   ", sent: [] });
  });

  it("sends nothing and keeps the key the person typed when a request cannot be sent: it is not spent on a refusal", () => {
    expect(save(SECRET, true)).toEqual({ next: SECRET, sent: [] });
  });
});

describe("inputKeyAction -- the field's two keys", () => {
  it("Enter saves", () => {
    expect(inputKeyAction("Enter", "tvly-abc")).toBe("save");
    expect(inputKeyAction("Enter", "")).toBe("save"); // `canSaveKey` is what refuses an empty one
  });

  it("Escape in a field with text clears the text and stops there: the shell yields to a filled field, so this is what wipes it", () => {
    expect(inputKeyAction("Escape", "tvly-abc")).toBe("clear");
  });

  it("Escape in an empty field is the shell's: it closes the sheet", () => {
    expect(inputKeyAction("Escape", "")).toBeNull();
  });

  it("every other key is left to the input", () => {
    for (const key of ["a", "A", "d", "Tab", "Backspace", " ", "ArrowLeft"]) {
      expect(inputKeyAction(key, "tvly-abc"), key).toBeNull();
    }
  });
});

// ---------------------------------------------------------------------------------------
// The markup.
// ---------------------------------------------------------------------------------------

describe("WebSearchKeyView markup", () => {
  it("names the provider on a line of its own, then the status line in a live region", () => {
    const markup = render({ status: FROM_FILE });
    expect(markup).toContain(">Tavily</p>");
    expect(markup).toMatch(/<p[^>]*role="status"[^>]*>Key saved\. New sessions can search the web\.<\/p>/);
  });

  it("keeps the live region mounted, empty, before the daemon has answered", () => {
    expect(render()).toMatch(/<p[^>]*role="status"[^>]*><\/p>/);
  });

  it("is a password input named 'tavily api key', with autocomplete and spellcheck off", () => {
    const input = inputTag(render());
    expect(input).toBeDefined();
    expect(input).toContain('type="password"');
    expect(input).toContain('aria-label="tavily api key"');
    expect(input).toMatch(/autocomplete="off"/i);
    expect(input).toMatch(/spellcheck="false"/i);
    expect(input).not.toContain('type="text"');
  });

  it("is not a form: a password field inside one invites the browser to offer to save the key", () => {
    expect(render({ draft: SECRET })).not.toContain("<form");
  });

  it("starts empty", () => {
    expect(inputTag(render())).toContain('value=""');
  });

  it("disables Save while the draft is empty or blank, and enables it once there is a key", () => {
    expect(buttonLabelled(render({ draft: "" }), "Save")).toBeDefined();
    expect(isDisabled(buttonLabelled(render({ draft: "" }), "Save"))).toBe(true);
    expect(isDisabled(buttonLabelled(render({ draft: "   " }), "Save"))).toBe(true);
    expect(buttonLabelled(render({ draft: SECRET }), "Save")).toBeDefined();
    expect(isDisabled(buttonLabelled(render({ draft: SECRET }), "Save"))).toBe(false);
  });

  it("disables Save while a request cannot be sent, even with a key typed", () => {
    expect(isDisabled(buttonLabelled(render({ draft: SECRET, busy: true }), "Save"))).toBe(true);
  });

  it("offers Remove when, and only when, the key is in the file", () => {
    expect(buttonLabelled(render({ status: FROM_FILE }), "Remove")).toBeDefined();
    for (const status of [FROM_ENV, NOT_SET, null]) {
      expect(buttonLabelled(render({ status }), "Remove")).toBeUndefined();
    }
  });

  it("disables Remove while a request cannot be sent, and keeps offering it", () => {
    expect(buttonLabelled(render({ status: FROM_FILE, busy: true }), "Remove")).toBeDefined();
    expect(isDisabled(buttonLabelled(render({ status: FROM_FILE, busy: true }), "Remove"))).toBe(true);
    expect(isDisabled(buttonLabelled(render({ status: FROM_FILE, busy: false }), "Remove"))).toBe(false);
  });

  it("has exactly the buttons it needs: Save, and Remove when offered", () => {
    expect(buttonTags(render({ status: NOT_SET }))).toHaveLength(1);
    expect(buttonTags(render({ status: FROM_FILE }))).toHaveLength(2);
  });

  it("shows a failure as an alert, and nothing when there is none", () => {
    expect(render()).not.toContain('role="alert"');
    expect(render({ notice: "the credentials file is readable by other users" })).toMatch(
      /<p[^>]*role="alert"[^>]*>the credentials file is readable by other users<\/p>/,
    );
  });

  it("draws the daemon's text through the sanitizer, like every server-authored error: a bidi override becomes a visible marker", () => {
    expect(render({ notice: "bad \u202Ekey" })).toContain("bad ⟨U+202E⟩key");
  });

  it("uses semantic tokens only and no raw colour", () => {
    const markup = render({ status: FROM_FILE, notice: "x", draft: "y" });
    expect(markup).not.toMatch(/#[0-9a-fA-F]{3,8}\b/);
    expect(markup).not.toContain("rgb(");
  });
});

describe("the typed key is shown nowhere but the input it was typed into", () => {
  const STATUSES = [null, NOT_SET, FROM_FILE, FROM_ENV];
  const NOTICES = [null, "Not connected to the daemon, so nothing was sent.", "the credentials file is readable by other users"];

  it("across every status, notice and busy state, the draft appears once: as the input's value", () => {
    for (const status of STATUSES) {
      for (const notice of NOTICES) {
        for (const busy of [false, true]) {
          const markup = render({ status, notice, busy, draft: SECRET });
          const asValue = `value="${SECRET}"`;
          expect(markup.split(SECRET), `${JSON.stringify({ status, notice, busy })}`).toHaveLength(2);
          expect(markup.replace(asValue, ""), `${JSON.stringify({ status, notice, busy })}`).not.toContain(SECRET);
        }
      }
    }
  });

  it("the stateful row starts exactly as an empty, un-busy view: nothing is carried in from outside", () => {
    const props = { status: FROM_FILE, notice: null, busy: false, onSave: noop, onRemove: noop };
    expect(renderToStaticMarkup(createElement(WebSearchKey, props))).toBe(render({ status: FROM_FILE }));
  });
});

// ---------------------------------------------------------------------------------------
// The whole path, through the real store: type, Save, answer. The key is in exactly one request.
// ---------------------------------------------------------------------------------------

/** Whether `needle` appears in any string reachable from `value` -- own properties (a class
 * instance's TypeScript-`private` fields included), array elements, and the keys and values of
 * every `Map` and `Set`. The thing a leaked key would be found by. */
function reaches(value: unknown, needle: string, seen: Set<unknown> = new Set()): boolean {
  if (typeof value === "string") {
    return value.includes(needle);
  }
  if (typeof value !== "object" || value === null || seen.has(value)) {
    return false;
  }
  seen.add(value);
  if (value instanceof Map) {
    return [...value].some(([key, entry]) => reaches(key, needle, seen) || reaches(entry, needle, seen));
  }
  if (value instanceof Set) {
    return [...value].some((entry) => reaches(entry, needle, seen));
  }
  return Object.values(value).some((entry) => reaches(entry, needle, seen));
}

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution"], not_yet_served: [] },
    protocolVersion: 24,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

/** A real store, past the handshake, with the slot free: an empty model roster ends the entry
 * sequence in `no_provider`, which asks for nothing more -- and which is exactly a state where the
 * key row must still work. `sent` collects every effect the store hands out. */
function connectedStore(): { store: ReturnType<typeof createStore>; sent: unknown[] } {
  const sent: unknown[] = [];
  const store = createStore((effect) => sent.push(effect), (callback) => callback());
  store.dispatch({ type: "connection_status", status: { type: "connected" } });
  store.dispatch({ type: "connected", connected: connectedFixture() });
  store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [] } } });
  sent.length = 0;
  return { store, sent };
}

describe("type, Save, answer: the key is in one request and nowhere after it", () => {
  it("empties the input, sends the key once, and leaves no trace in the store or on the sheet", () => {
    const { store, sent } = connectedStore();

    // What the Save button does (`WebSearchKey`'s own `onSave`, wired the way `ui/App.tsx` wires it):
    // `saveDraft` decides, hands the key to the store as a `set` event, and returns the draft the
    // input keeps.
    const typed = `  ${SECRET}  `;
    expect(canSaveKey(typed, false)).toBe(true);
    const draft = saveDraft(typed, false, (key) => store.dispatch({ type: "websearch_key", action: { action: "set", key } }));
    expect(draft).toBe("");

    // Exactly one request left, and it carries the key exactly once.
    const lines = sent.map((effect) => JSON.stringify(effect));
    expect(lines).toHaveLength(1);
    expect(lines[0]).toContain('"method":"websearch/key"');
    expect(lines[0]?.split(SECRET)).toHaveLength(2);

    // While it is in flight: the input is empty, the store holds no key, the sheet shows none.
    expect(reaches(store.getSnapshot(), SECRET)).toBe(false);
    const inFlight = store.getSnapshot();
    const duringMarkup = render({ status: inFlight.webSearchKey.status, notice: inFlight.webSearchKey.notice, busy: true, draft });
    expect(duringMarkup).not.toContain(SECRET);
    expect(inputTag(duringMarkup)).toContain('value=""');

    // The daemon answers: the status line shows the ANSWER, and still no key anywhere.
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "websearch_key", provider: "tavily", configured: true, source: "file" } },
    });
    const answered = store.getSnapshot();
    expect(answered.webSearchKey).toEqual({ status: FROM_FILE, notice: null });
    const afterMarkup = render({ status: answered.webSearchKey.status, notice: answered.webSearchKey.notice, busy: false, draft });
    expect(afterMarkup).toContain("Key saved. New sessions can search the web.");
    expect(afterMarkup).not.toContain(SECRET);
    expect(reaches(answered, SECRET)).toBe(false);
  });

  it("a refusal from the daemon empties the input all the same, and the sheet shows the daemon's sentence, not the key", () => {
    const { store, sent } = connectedStore();
    const draft = saveDraft(SECRET, false, (key) => store.dispatch({ type: "websearch_key", action: { action: "set", key } }));
    expect(draft).toBe("");
    expect(sent).toHaveLength(1);
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: false, error: { code: -32602, message: `refused ${SECRET}: not a valid key`, data: null } },
    });
    const state = store.getSnapshot();
    expect(state.webSearchKey.notice).toBe("refused [redacted]: not a valid key");
    const markup = render({ status: state.webSearchKey.status, notice: state.webSearchKey.notice, draft });
    expect(markup).toContain("refused [redacted]: not a valid key");
    expect(markup).not.toContain(SECRET);
    expect(reaches(state, SECRET)).toBe(false);
  });

  it("Remove sends clear and shows the not-set answer", () => {
    const { store, sent } = connectedStore();
    store.dispatch({ type: "websearch_key", action: { action: "clear" } });
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({ type: "send_request", body: { method: "websearch/key", params: { action: "clear" } } }),
    ]);
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: true, value: { type: "websearch_key", provider: "tavily", configured: false, source: null } },
    });
    const state = store.getSnapshot();
    expect(render({ status: state.webSearchKey.status })).toContain("Not set. Get a free key at tavily.com.");
  });
});
