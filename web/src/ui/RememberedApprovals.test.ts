// The Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06): the markup of the
// presentational half rendered with `react-dom/server`'s `renderToStaticMarkup` (a real renderer that
// needs no DOM -- Global Constraint 13 bans jsdom; `ui/McpServers.test.ts` uses the same pattern) and
// `createElement`, never JSX (this file is `.ts`), the hooks the e2e suite drives, the two-step
// Remove, and the whole path through the real store: open, list, Remove, answer. The pure decisions
// (grouping, row text, the age, the names) are pinned in `ui/rememberedModel.test.ts`.
import type { ReactElement, ReactNode } from "react";
import { createElement, isValidElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { createStore } from "../runtime/store";
import type { Connected } from "../runtime/store";
import type { RememberedApproval } from "../wire/generated/RememberedApproval";
import { RememberedApprovals, RememberedApprovalsView } from "./RememberedApprovals";
import type { RememberedApprovalsViewProps } from "./RememberedApprovals";
import { EMPTY_TEXT, SECTION_BLURB } from "./rememberedModel";

// ---------------------------------------------------------------------------------------
// Fixtures, local to this file.
// ---------------------------------------------------------------------------------------

const PATH = "/Users/me/.hephaestus/mcp/mcp-approvals.json";
const NOW = 100 * 24 * 3_600_000;
const DAY = 24 * 3_600_000;

const noop = (): void => undefined;

function entry(overrides: Partial<RememberedApproval> = {}): RememberedApproval {
  return { id: "id-bash-1", kind: "bash", label: "git push", project: "/repo", pinned_at: NOW - 2 * DAY, ...overrides };
}

const BASH = entry();
const NPM = entry({ id: "id-bash-2", label: "npm run dev", pinned_at: NOW - 3_600_000 });
const SITE = entry({ id: "id-web-1", kind: "webfetch", label: "example.com", project: null });
const SEARCH = entry({ id: "id-search-1", kind: "websearch", label: "Tavily web search", project: null });
const ALL = [BASH, NPM, SITE, SEARCH];

function viewProps(overrides: Partial<RememberedApprovalsViewProps> = {}): RememberedApprovalsViewProps {
  return {
    status: "loaded",
    items: [],
    path: PATH,
    error: null,
    busy: false,
    nowMs: NOW,
    confirming: null,
    onRequestRemove: noop,
    onConfirmRemove: noop,
    onCancelRemove: noop,
    ...overrides,
  };
}

function render(overrides: Partial<RememberedApprovalsViewProps> = {}): string {
  return renderToStaticMarkup(createElement(RememberedApprovalsView, viewProps(overrides)));
}

/** Every `<button …>` opening tag in `markup`, in document order. */
function buttonTags(markup: string): string[] {
  return markup.match(/<button\b[^>]*>/g) ?? [];
}

/** The one tag of `name` whose opening tag contains `needle`, or `undefined`. */
function tagWith(markup: string, name: string, needle: string): string | undefined {
  return (markup.match(new RegExp(`<${name}\\b[^>]*>`, "g")) ?? []).find((tag) => tag.includes(needle));
}

/** Whether an opening tag carries the `disabled` attribute itself -- not merely a `disabled:`
 * Tailwind variant in its class list, which most of these buttons have. */
function isDisabled(tag: string | undefined): boolean {
  return tag !== undefined && /\sdisabled=""/.test(tag);
}

/** The inner text of the first element carrying `data-testid="<id>"`, or `undefined`. */
function textOf(markup: string, id: string): string | undefined {
  return markup.match(new RegExp(`<(\\w+)[^>]*data-testid="${id}"[^>]*>([^<]*)</\\1>`))?.[2];
}

/** Every inner text of the elements carrying `data-testid="<id>"`, in document order. */
function textsOf(markup: string, id: string): string[] {
  return [...markup.matchAll(new RegExp(`<(\\w+)[^>]*data-testid="${id}"[^>]*>([^<]*)</\\1>`, "g"))].map((m) => m[2] ?? "");
}

// ---------------------------------------------------------------------------------------
// What the section shows before, and instead of, a list.
// ---------------------------------------------------------------------------------------

describe("RememberedApprovalsView -- the states without rows", () => {
  it("carries the section hook and the one line under the title, whatever else it holds", () => {
    for (const markup of [render({ status: "idle", path: "" }), render(), render({ items: ALL })]) {
      expect(markup).toContain('data-testid="remembered-approvals"');
      expect(textOf(markup, "remembered-blurb")).toBe(SECTION_BLURB);
    }
  });

  it("before the daemon has answered it shows no list, no empty text and no path: nothing is invented", () => {
    const markup = render({ status: "idle", items: [], path: "" });
    expect(markup).not.toContain(EMPTY_TEXT);
    expect(markup).not.toContain('data-testid="remembered-empty"');
    expect(markup).not.toContain('data-testid="remembered-row"');
    expect(markup).not.toContain('data-testid="remembered-path"');
  });

  it("answered and empty, it says nothing is remembered yet and how an entry gets here", () => {
    const markup = render({ items: [] });
    expect(textOf(markup, "remembered-empty")).toBe("Nothing is remembered yet. Choose Allow always on an approval and it appears here.");
    expect(markup).not.toContain('data-testid="remembered-row"');
    expect(markup).not.toContain('data-testid="remembered-heading"');
  });

  it("the empty text is gone the moment there is a row", () => {
    expect(render({ items: [BASH] })).not.toContain('data-testid="remembered-empty"');
  });

  it("the footer shows the file path the answer carries, and none when the daemon has no store", () => {
    expect(textOf(render({ items: [BASH] }), "remembered-path")).toBe(`Stored in ${PATH}.`);
    expect(textOf(render({ items: [] }), "remembered-path")).toBe(`Stored in ${PATH}.`);
    expect(render({ items: [], path: "" })).not.toContain('data-testid="remembered-path"');
  });

  it("an error shows in the section as one danger alert line, beside whatever list was known", () => {
    const markup = render({ items: [BASH], error: "nothing is remembered under the id \"gone\"" });
    const notice = tagWith(markup, "p", 'data-testid="remembered-notice"');
    expect(notice).toBeDefined();
    expect(notice).toContain('role="alert"');
    expect(notice).toContain("text-danger");
    expect(markup).toContain("nothing is remembered under the id &quot;gone&quot;");
    expect(markup).toContain('data-testid="remembered-row"');
  });

  it("an error with no list known shows alone: the refusal, and no invented empty text", () => {
    const markup = render({ status: "idle", items: [], path: "", error: "Another request is still in flight. Try again in a moment." });
    expect(markup).toContain("Another request is still in flight. Try again in a moment.");
    expect(markup).not.toContain(EMPTY_TEXT);
  });

  it("no error, no alert", () => {
    expect(render({ items: [BASH] })).not.toContain('role="alert"');
  });

  it("the daemon's error text is sanitized: a bidi override is escaped, never drawn", () => {
    const markup = render({ error: "bad ‮id" });
    expect(markup).not.toContain("‮");
    expect(markup).toContain("U+202E");
  });
});

// ---------------------------------------------------------------------------------------
// The list.
// ---------------------------------------------------------------------------------------

describe("RememberedApprovalsView -- the rows, under their headings", () => {
  it("groups the rows under Commands, Websites and Web search, in that order", () => {
    const markup = render({ items: ALL });
    expect(textsOf(markup, "remembered-heading")).toEqual(["Commands", "Websites", "Web search"]);
    expect([...markup.matchAll(/data-testid="remembered-heading" data-remembered-kind="(\w+)"/g)].map((m) => m[1])).toEqual(["bash", "webfetch", "websearch"]);
    expect([...markup.matchAll(/data-testid="remembered-row" data-remembered-kind="(\w+)"/g)].map((m) => m[1])).toEqual(["bash", "bash", "webfetch", "websearch"]);
  });

  it("shows a heading only when it has rows", () => {
    expect(textsOf(render({ items: [SITE] }), "remembered-heading")).toEqual(["Websites"]);
    expect(textsOf(render({ items: [BASH, SEARCH] }), "remembered-heading")).toEqual(["Commands", "Web search"]);
  });

  it("each group is a named group of its own, and its heading is a heading", () => {
    const markup = render({ items: ALL });
    expect(markup).toContain('role="group" aria-label="commands"');
    expect(markup).toContain('role="group" aria-label="websites"');
    expect(markup).toContain('role="group" aria-label="web search"');
    expect(markup).toMatch(/<h4[^>]*data-testid="remembered-heading"/);
  });

  it("a command row is its label followed by ' …', in the monospace style, with 'In this project' and its age underneath", () => {
    const markup = render({ items: [BASH] });
    expect(textOf(markup, "remembered-label")).toBe("git push …");
    expect(tagWith(markup, "p", 'data-testid="remembered-label"')).toContain("font-mono");
    expect(textOf(markup, "remembered-detail")).toBe("In this project · remembered 2d ago");
    expect(tagWith(markup, "p", 'data-testid="remembered-detail"')).toContain("text-muted");
  });

  it("a website and the search provider are their label alone in the same style, and 'Remembered <age>' underneath", () => {
    const markup = render({ items: [SITE, SEARCH] });
    expect(textsOf(markup, "remembered-label")).toEqual(["example.com", "Tavily web search"]);
    expect(textsOf(markup, "remembered-detail")).toEqual(["Remembered 2d ago", "Remembered 2d ago"]);
    for (const tag of markup.match(/<p[^>]*data-testid="remembered-label"[^>]*>/g) ?? []) {
      expect(tag).toContain("font-mono");
    }
  });

  it("the age moves with the clock it is given", () => {
    expect(textOf(render({ items: [NPM], nowMs: NOW }), "remembered-detail")).toBe("In this project · remembered 1h ago");
    expect(textOf(render({ items: [NPM], nowMs: NOW + 2 * 3_600_000 }), "remembered-detail")).toBe("In this project · remembered 3h ago");
  });

  it("never draws an id: the store's key is opaque, and the markup says nothing of it", () => {
    const markup = render({ items: ALL, confirming: BASH.id });
    for (const item of ALL) {
      expect(markup).not.toContain(item.id);
    }
  });

  it("draws every label sanitized: a command prefix comes from what the model wrote", () => {
    const markup = render({ items: [entry({ label: "git ‮push" })] });
    expect(markup).not.toContain("‮");
    expect(markup).toContain("git ⟨U+202E⟩push …");
  });

  it("has no uppercase, no letter-spacing and no mono face outside the rows' labels -- headings are sentence case", () => {
    const markup = render({ items: [], error: null });
    expect(markup).not.toMatch(/\buppercase\b/);
    expect(markup).not.toContain("tracking-");
    expect(markup).not.toContain("font-label");
    expect(markup).not.toContain("font-mono");
  });
});

// ---------------------------------------------------------------------------------------
// Remove asks for a second click (the MCP rows' own two-step confirm).
// ---------------------------------------------------------------------------------------

describe("RememberedApprovalsView -- Remove asks for a second click", () => {
  it("every row offers a Remove button named for its label, with the test id the e2e suite drives", () => {
    const markup = render({ items: ALL });
    for (const label of ["remove git push", "remove npm run dev", "remove example.com", "remove Tavily web search"]) {
      const tag = tagWith(markup, "button", `aria-label="${label}"`);
      expect(tag, label).toBeDefined();
      expect(tag, label).toContain('data-testid="remembered-remove"');
    }
    expect(buttonTags(markup)).toHaveLength(4);
    expect(markup).toContain(">Remove</button>");
  });

  it("armed, the row swaps Remove for Confirm and Cancel, named for the entry", () => {
    const markup = render({ items: [BASH], confirming: BASH.id });
    expect(tagWith(markup, "button", 'aria-label="remove git push"')).toBeUndefined();
    const confirm = tagWith(markup, "button", 'aria-label="confirm remove git push"');
    const cancel = tagWith(markup, "button", 'aria-label="cancel remove git push"');
    expect(confirm).toContain('data-testid="remembered-remove-confirm"');
    expect(cancel).toContain('data-testid="remembered-remove-cancel"');
    expect(markup).toContain(">Confirm</button>");
    expect(markup).toContain(">Cancel</button>");
  });

  it("arms one row only: the others keep their Remove", () => {
    const markup = render({ items: ALL, confirming: SITE.id });
    expect(markup).toContain('aria-label="remove git push"');
    expect(markup).toContain('aria-label="remove npm run dev"');
    expect(markup).toContain('aria-label="confirm remove example.com"');
    expect(markup).not.toContain('aria-label="remove example.com"');
    expect(markup).toContain('aria-label="remove Tavily web search"');
  });

  it("an id that names no row arms nothing", () => {
    const markup = render({ items: [BASH], confirming: "no-such-id" });
    expect(markup).toContain('aria-label="remove git push"');
    expect(markup).not.toContain("confirm remove");
  });

  it("greys Remove and Confirm while a request cannot be sent, and keeps Cancel live", () => {
    const idle = render({ items: [BASH, SITE], busy: false, confirming: SITE.id });
    expect(isDisabled(tagWith(idle, "button", 'aria-label="remove git push"'))).toBe(false);
    expect(isDisabled(tagWith(idle, "button", 'aria-label="confirm remove example.com"'))).toBe(false);

    const busy = render({ items: [BASH, SITE], busy: true, confirming: SITE.id });
    expect(isDisabled(tagWith(busy, "button", 'aria-label="remove git push"'))).toBe(true);
    expect(isDisabled(tagWith(busy, "button", 'aria-label="confirm remove example.com"'))).toBe(true);
    expect(isDisabled(tagWith(busy, "button", 'aria-label="cancel remove example.com"'))).toBe(false);
  });

  it("every button is a plain type=button, so none can submit a form", () => {
    for (const tag of buttonTags(render({ items: ALL, confirming: BASH.id }))) {
      expect(tag).toContain('type="button"');
    }
  });

  it("the visible words are contained in the accessible names (WCAG 2.5.3, label in name)", () => {
    const markup = render({ items: [BASH, SITE], confirming: SITE.id });
    expect(tagWith(markup, "button", 'aria-label="remove git push"')).toBeDefined();
    expect(markup).toMatch(/aria-label="confirm remove example\.com"[^>]*>Confirm</);
    expect(markup).toMatch(/aria-label="cancel remove example\.com"[^>]*>Cancel</);
  });
});

// ---------------------------------------------------------------------------------------
// What each button's click does: the hook-free view called directly, its tree walked by hand (the
// way `Sidebar.test.ts` walks `SidebarRow`), because a static render has no clicks to make.
// ---------------------------------------------------------------------------------------

/** Every element under `node`, in document order, with each function component EXPANDED by calling
 * it -- the view and its rows hold no hooks, so that is all rendering one would do. */
function elementsOf(node: ReactNode): ReactElement<Record<string, unknown>>[] {
  const found: ReactElement<Record<string, unknown>>[] = [];
  const visit = (current: ReactNode): void => {
    if (Array.isArray(current)) {
      current.forEach(visit);
      return;
    }
    if (!isValidElement<Record<string, unknown>>(current)) {
      return;
    }
    found.push(current);
    if (typeof current.type === "function") {
      visit((current.type as (props: Record<string, unknown>) => ReactNode)(current.props));
    } else {
      visit(current.props.children as ReactNode);
    }
  };
  visit(node);
  return found;
}

/** The click handler of the button named `label` in the view rendered for `overrides`. */
function clickOf(label: string, overrides: Partial<RememberedApprovalsViewProps>): () => void {
  const tree = elementsOf(RememberedApprovalsView(viewProps(overrides)));
  const button = tree.find((element) => element.type === "button" && element.props["aria-label"] === label);
  const onClick = button?.props.onClick;
  if (typeof onClick !== "function") {
    throw new Error(`no button named "${label}" with a click handler`);
  }
  return () => (onClick as () => void)();
}

describe("RememberedApprovalsView -- what each button's click does", () => {
  function spies(): { props: Partial<RememberedApprovalsViewProps>; calls: string[] } {
    const calls: string[] = [];
    return {
      calls,
      props: {
        items: [BASH, SITE],
        onRequestRemove: (id) => calls.push(`request ${id}`),
        onConfirmRemove: (id) => calls.push(`confirm ${id}`),
        onCancelRemove: () => calls.push("cancel"),
      },
    };
  }

  it("Remove only ASKS: it hands the row's id to onRequestRemove and never to onConfirmRemove", () => {
    const { props, calls } = spies();
    clickOf("remove git push", props)();
    clickOf("remove example.com", props)();
    expect(calls).toEqual(["request id-bash-1", "request id-web-1"]);
  });

  it("Confirm is the removal: it hands the armed row's id to onConfirmRemove", () => {
    const { props, calls } = spies();
    clickOf("confirm remove example.com", { ...props, confirming: SITE.id })();
    expect(calls).toEqual(["confirm id-web-1"]);
  });

  it("Cancel backs out: onCancelRemove, and nothing else", () => {
    const { props, calls } = spies();
    clickOf("cancel remove example.com", { ...props, confirming: SITE.id })();
    expect(calls).toEqual(["cancel"]);
  });

  it("an unarmed row has no Confirm to click, and an armed one has no Remove", () => {
    const { props } = spies();
    expect(() => clickOf("confirm remove git push", props)).toThrow(/no button named/);
    expect(() => clickOf("remove git push", { ...props, confirming: BASH.id })).toThrow(/no button named/);
  });
});

// ---------------------------------------------------------------------------------------
// The stateful section.
// ---------------------------------------------------------------------------------------

describe("RememberedApprovals (the stateful section)", () => {
  const future = Date.now() + 365 * DAY;

  it("starts exactly as an un-armed view: nothing is carried in from outside", () => {
    // `pinned_at` in the far future reads "just now" against any clock, so the section's own
    // clock (`useNowMs`) and the view's argument agree whatever second this runs in.
    const items = [entry({ pinned_at: future }), entry({ id: "w", kind: "webfetch", label: "example.com", project: null, pinned_at: future })];
    const props = { status: "loaded" as const, items, path: PATH, error: null, busy: false, onRemove: noop };
    expect(renderToStaticMarkup(createElement(RememberedApprovals, props))).toBe(render({ items, nowMs: NOW }));
  });

  it("starts with the unknown state when the daemon has not answered", () => {
    const props = { status: "idle" as const, items: [], path: "", error: null, busy: false, onRemove: noop };
    expect(renderToStaticMarkup(createElement(RememberedApprovals, props))).toBe(render({ status: "idle", items: [], path: "" }));
  });
});

// ---------------------------------------------------------------------------------------
// The whole path, through the real store: open, list, Remove, answer.
// ---------------------------------------------------------------------------------------

function connectedFixture(): Connected {
  return {
    capabilities: { served: ["models", "sessions", "event_stream", "turn_execution", "approvals"], not_yet_served: [] },
    protocolVersion: 27,
    schemaVersion: 1,
    serverVersion: "test",
    workspace: "/repo",
    buildId: "test-build-id",
  };
}

/** A real store, past the handshake, with the slot free: an empty model roster ends the entry
 * sequence in `no_provider`, which asks for nothing more -- and which is exactly a state where this
 * section must still work. `sent` collects every effect the store hands out. */
function connectedStore(): { store: ReturnType<typeof createStore>; sent: unknown[] } {
  const sent: unknown[] = [];
  const store = createStore((effect) => sent.push(effect), (callback) => callback());
  store.dispatch({ type: "connection_status", status: { type: "connected" } });
  store.dispatch({ type: "connected", connected: connectedFixture() });
  store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "models", models: [] } } });
  sent.length = 0;
  return { store, sent };
}

function viewOf(store: ReturnType<typeof createStore>, overrides: Partial<RememberedApprovalsViewProps> = {}): string {
  const { status, items, path, error } = store.getSnapshot().rememberedApprovals;
  return render({ status, items, path, error, ...overrides });
}

describe("open, list, Remove, answer -- through the real store", () => {
  it("the sheet's open: all three questions are answered one at a time, and the list shows", () => {
    const { store, sent } = connectedStore();
    // What `ui/App.tsx`'s `openPanel` does when Settings opens.
    store.dispatch({ type: "websearch_key", action: { action: "status" } });
    store.dispatch({ type: "mcp_servers", action: { action: "list" } });
    store.dispatch({ type: "remembered_approvals", action: { action: "list" } });
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({ type: "send_request", body: { method: "websearch/key", params: { action: "status" } } }),
    ]);
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "websearch_key", provider: "tavily", configured: false, source: null } } });
    expect(JSON.stringify(sent[1])).toContain('"method":"mcp/servers"');
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "mcp_servers", path: "/m.json", servers: [] } } });
    expect(sent).toHaveLength(3);
    expect(JSON.stringify(sent[2])).toContain('"method":"approval/remembered"');
    // Until the answer lands the section knows nothing and invents nothing.
    expect(viewOf(store)).not.toContain(EMPTY_TEXT);
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: ALL } } });

    const state = store.getSnapshot();
    expect(state.rememberedApprovals.error).toBeNull();
    expect(state.mcpServers.notice).toBeNull();
    expect(state.webSearchKey.notice).toBeNull();
    const markup = viewOf(store);
    expect(textsOf(markup, "remembered-heading")).toEqual(["Commands", "Websites", "Web search"]);
    expect(textsOf(markup, "remembered-label")).toEqual(["git push …", "npm run dev …", "example.com", "Tavily web search"]);
  });

  it("Confirm sends remove with the id the daemon listed, and the section shows the list the daemon answers with", () => {
    const { store, sent } = connectedStore();
    store.dispatch({ type: "remembered_approvals", action: { action: "list" } });
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: [BASH, SITE] } } });
    sent.length = 0;

    // What the Confirm button does (`RememberedApprovals`' own `onConfirmRemove`, wired the way
    // `ui/App.tsx` wires `onRemove`): the row's id goes back as the `remove` action's.
    const row = store.getSnapshot().rememberedApprovals.items[0];
    store.dispatch({ type: "remembered_approvals", action: { action: "remove", id: row?.id ?? "" } });
    expect(sent.map((effect) => JSON.stringify(effect))).toEqual([
      JSON.stringify({ type: "send_request", body: { method: "approval/remembered", params: { action: "remove", id: "id-bash-1" } } }),
    ]);
    // In flight: the buttons are greyed, the list is the one that was known.
    expect(isDisabled(tagWith(viewOf(store, { busy: true }), "button", 'aria-label="remove example.com"'))).toBe(true);

    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: [SITE] } } });
    const markup = viewOf(store);
    expect(textsOf(markup, "remembered-heading")).toEqual(["Websites"]);
    expect(markup).not.toContain("git push");
  });

  it("removing the last entry shows the empty text", () => {
    const { store } = connectedStore();
    store.dispatch({ type: "remembered_approvals", action: { action: "list" } });
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: [BASH] } } });
    store.dispatch({ type: "remembered_approvals", action: { action: "remove", id: BASH.id } });
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: [] } } });
    const markup = viewOf(store);
    expect(markup).toContain(EMPTY_TEXT);
    expect(markup).not.toContain('data-testid="remembered-row"');
  });

  it("a refused remove shows the daemon's message in the section and keeps the row", () => {
    const { store } = connectedStore();
    store.dispatch({ type: "remembered_approvals", action: { action: "list" } });
    store.dispatch({ type: "rpc_reply", outcome: { ok: true, value: { type: "remembered_approvals", path: PATH, items: [BASH] } } });
    store.dispatch({ type: "remembered_approvals", action: { action: "remove", id: BASH.id } });
    store.dispatch({
      type: "rpc_reply",
      outcome: { ok: false, error: { code: -32602, message: "nothing is remembered under the id \"id-bash-1\"", data: null } },
    });
    const markup = viewOf(store);
    expect(textOf(markup, "remembered-notice")).toBe("nothing is remembered under the id &quot;id-bash-1&quot;");
    expect(markup).toContain('data-testid="remembered-row"');
    // ...and the message is the section's, not a row in the transcript.
    expect(store.getSnapshot().chat.items().some((item) => item.kind === "error")).toBe(false);
  });
});
