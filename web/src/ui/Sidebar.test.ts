import type { ReactElement, ReactNode } from "react";
import { createElement, isValidElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { Sidebar, SidebarRow, focusOnMount, sidebarHandlers } from "./Sidebar";
import type { SidebarProps, SidebarRowProps } from "./Sidebar";
import { cardTooltip, sidebarRowFields } from "./sessionCard";
import type { SessionStatus } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { SessionSummary } from "../wire/generated/SessionSummary";

/** The first element anywhere under `node` carrying `attr` as a prop key, depth-first -- the
 * identical helper `ui/ToolCard.test.ts` already established for the identical "call the
 * function component directly, walk the tree by hand" pattern (Global Constraint 13: no DOM, no
 * renderer). `SidebarRow`'s own return uses a `<>...</>` fragment for the confirm/cancel pair,
 * which `isValidElement` and a `props.children` recursion already handle with no special case --
 * a `Fragment` is a plain element whose `props.children` is itself an array. */
function findByAttr(node: ReactNode, attr: string): Record<string, unknown> | undefined {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return undefined;
  }
  if (Array.isArray(node)) {
    for (const child of node as readonly ReactNode[]) {
      const found = findByAttr(child, attr);
      if (found !== undefined) {
        return found;
      }
    }
    return undefined;
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (attr in props) {
      return props;
    }
    return findByAttr(props.children as ReactNode, attr);
  }
  return undefined;
}

/** The first element anywhere under `node` whose `aria-label` is exactly `label` -- same walk as
 * {@link findByAttr}, matching on a VALUE rather than a key's mere presence (the close button
 * carries no `data-session-*` attribute of its own to search by, unlike delete's three). */
function findByAriaLabel(node: ReactNode, label: string): Record<string, unknown> | undefined {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return undefined;
  }
  if (Array.isArray(node)) {
    for (const child of node as readonly ReactNode[]) {
      const found = findByAriaLabel(child, label);
      if (found !== undefined) {
        return found;
      }
    }
    return undefined;
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (props["aria-label"] === label) {
      return props;
    }
    return findByAriaLabel(props.children as ReactNode, label);
  }
  return undefined;
}

/** Every `<button>` element under `node`, in document order -- the card's DOM-order contract (the
 * FIRST button is the switch button) is a statement about exactly this sequence. */
function buttonsIn(node: ReactNode): ReactElement[] {
  if (node === null || node === undefined || typeof node === "boolean" || typeof node === "string" || typeof node === "number") {
    return [];
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).flatMap((child) => buttonsIn(child));
  }
  if (isValidElement(node)) {
    const own = node.type === "button" ? [node] : [];
    return [...own, ...buttonsIn((node.props as Record<string, unknown>).children as ReactNode)];
  }
  return [];
}

function propsOf(element: ReactElement | undefined): Record<string, unknown> {
  return (element?.props ?? {}) as Record<string, unknown>;
}

/** The text a screen reader would read for `node`: every text node under it EXCEPT those inside an
 * `aria-hidden="true"` subtree (the accessible-name algorithm leaves those out). `sr-only` text
 * stays in, as it does for a real reader. Siblings are space-joined so a substring match never
 * straddles two elements. */
function accessibleText(node: ReactNode): string {
  if (node === null || node === undefined || typeof node === "boolean") {
    return "";
  }
  if (typeof node === "string" || typeof node === "number") {
    return String(node);
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).map((child) => accessibleText(child)).join(" ");
  }
  if (isValidElement(node)) {
    const props = node.props as Record<string, unknown>;
    if (props["aria-hidden"] === "true") {
      return "";
    }
    return accessibleText(props.children as ReactNode);
  }
  return "";
}

function summary(overrides: Partial<SessionSummary> = {}): SessionSummary {
  return {
    id: "abcdefgh12345" as SessionId,
    cwd: "/home/me/project",
    model: "m",
    created_at: 0 as never,
    updated_at: 0 as never,
    next_seq: 0 as never,
    closed: false,
    parent: null,
    forked_from: null,
    last_turn: null,
    last_step: null,
    hidden: false,
    context_window: null,
    // ui-mac-native-plan.md T1: `SessionSummary.title`, `null` the same "not measured by this
    // fixture" default -- a fresh session has no human prompt to derive one from yet.
    title: null,
    // permission-modes-plan.md Task 5/8 (permission-modes.md §5.2, Ruling P7): `null` is the
    // honest default here too, the same "not measured by this fixture" shape `context_window`'s
    // own default already uses.
    mode: null,
    ...overrides,
  };
}

function sid(id: string): SessionId {
  return id as SessionId;
}

function rowProps(overrides: Partial<SidebarRowProps> = {}): SidebarRowProps {
  return {
    summary: summary(),
    active: false,
    status: null,
    nowMs: 0,
    turnSince: null,
    childCount: 0,
    dialect: null,
    onSwitch: () => {},
    onClose: () => {},
    confirmingDelete: false,
    onRequestDelete: () => {},
    onConfirmDelete: () => {},
    onCancelDelete: () => {},
    ...overrides,
  };
}

function rowMarkup(overrides: Partial<SidebarRowProps> = {}): string {
  return renderToStaticMarkup(createElement(SidebarRow, rowProps(overrides)));
}

describe("sidebarHandlers", () => {
  it("wires switch/new/close/delete/toggle-hidden/reveal-children to the store's dispatch API with the right AppEvent shapes", () => {
    const dispatched: unknown[] = [];
    const store = { getSnapshot: () => { throw new Error("unused"); }, subscribe: () => () => {}, dispatch: (e: unknown) => dispatched.push(e) };
    const handlers = sidebarHandlers(store);
    handlers.onSwitch("s2" as SessionId);
    handlers.onNew();
    handlers.onClose("s3" as SessionId);
    // gui.md §8 item 8's UI half (landed 2026-09-19): the two new handlers this task adds.
    handlers.onDelete("s4" as SessionId);
    handlers.onToggleHidden();
    // 2026-09-21 (the Playwright triage of run 2): the "show children" toggle's ON direction now
    // asks for the roster it is about to render -- `runtime/reducer.ts`'s `reveal_child_sessions`
    // (a child session is created mid-turn and appears in no `session/list` this client has made).
    handlers.onRevealChildren();
    expect(dispatched).toEqual([
      { type: "switch_session", target: "s2" },
      { type: "new_session" },
      { type: "close_session", target: "s3" },
      { type: "delete_session", target: "s4" },
      { type: "toggle_hidden_sessions" },
      { type: "reveal_child_sessions" },
    ]);
  });
});

// gui.md §8 item 8's UI half (landed 2026-09-19): `SidebarRow`'s own markup, proven the same way
// `ui/ToolCard.test.ts` already proves `ToolCard`'s -- calling the hook-free function component
// directly and walking its returned element tree by hand (`findByAttr`, this file's own header
// doc), no DOM, no renderer (Global Constraint 13). The stateful two-step confirm ITSELF
// (clicking "delete" reveals "confirm"/"cancel") is `confirmDeleteId`'s own `useState` in
// `Sidebar`, one level up -- out of reach for a hook-free direct-invocation test, and Playwright's
// own job instead (`web/tests/e2e/session-delete.spec.ts`); what this level CAN prove, and does,
// is that `SidebarRow` renders the RIGHT markup for each of the two states `Sidebar` can put it
// in via `confirmingDelete`.
describe("SidebarRow markup (gui.md §8 item 8's UI half)", () => {
  it("an open, not-yet-confirming row carries a keyboard-reachable data-session-delete button, and a close button", () => {
    const shortId = summary().id.slice(0, 8);
    const tree = SidebarRow(rowProps({ summary: summary({ closed: false }) }));
    const deleteButton = findByAttr(tree, "data-session-delete");
    expect(deleteButton?.type).toBe("button");
    expect(deleteButton?.["aria-label"]).toBe(`delete session ${shortId}`);
    expect(findByAttr(tree, "data-session-delete-confirm")).toBeUndefined();
    expect(findByAriaLabel(tree, `close session ${shortId}`)?.type).toBe("button");
  });

  it("a CLOSED row still carries the delete button -- delete is not close-only (gui.md §7.4: hiding a closed session is the common case)", () => {
    const tree = SidebarRow(rowProps({ summary: summary({ closed: true }) }));
    expect(findByAttr(tree, "data-session-delete")).toBeDefined();
  });

  it("a CLOSED row has nothing left to close, so it carries no close button", () => {
    const shortId = summary().id.slice(0, 8);
    const tree = SidebarRow(rowProps({ summary: summary({ closed: true }) }));
    expect(findByAriaLabel(tree, `close session ${shortId}`)).toBeUndefined();
  });

  it("confirmingDelete swaps the single delete button for a confirm/cancel pair -- never the browser's own confirm()", () => {
    const tree = SidebarRow(rowProps({ confirmingDelete: true }));
    expect(findByAttr(tree, "data-session-delete")).toBeUndefined();
    const confirmButton = findByAttr(tree, "data-session-delete-confirm");
    const cancelButton = findByAttr(tree, "data-session-delete-cancel");
    expect(confirmButton?.type).toBe("button");
    expect(cancelButton?.type).toBe("button");
  });

  it("clicking confirm/cancel calls the matching callback, not onSwitch/onClose", () => {
    let confirmed = false;
    let cancelled = false;
    const tree = SidebarRow(rowProps({ confirmingDelete: true, onConfirmDelete: () => { confirmed = true; }, onCancelDelete: () => { cancelled = true; } }));
    const confirmButton = findByAttr(tree, "data-session-delete-confirm");
    const cancelButton = findByAttr(tree, "data-session-delete-cancel");
    (confirmButton?.onClick as () => void)();
    expect(confirmed).toBe(true);
    expect(cancelled).toBe(false);
    (cancelButton?.onClick as () => void)();
    expect(cancelled).toBe(true);
  });

  // Review B2 (2026-10-01): arming the delete unmounts the "delete" button that held focus, so focus
  // fell to the page. It goes to "cancel" -- the safe end of a two-step delete. The mechanism is a
  // callback ref, not `useRef` + `useEffect`, because `SidebarRow` is called directly here with no
  // renderer and a hook would throw; what the layer-1 suite can pin is the wiring and the identity.
  it("arming the delete moves focus to cancel: only the cancel button carries the focus-on-mount ref", () => {
    const tree = SidebarRow(rowProps({ confirmingDelete: true }));
    expect(findByAttr(tree, "data-session-delete-cancel")?.ref).toBe(focusOnMount);
    expect(findByAttr(tree, "data-session-delete-confirm")?.ref).toBeUndefined();
    expect(findByAttr(tree, "data-session-delete-confirm")).toBeDefined();
  });

  it("the ref is the SAME function on every render: React calls a callback ref again when its identity changes, which would pull focus back from confirm in the middle of a Tab", () => {
    const first = findByAttr(SidebarRow(rowProps({ confirmingDelete: true })), "data-session-delete-cancel")?.ref;
    const second = findByAttr(SidebarRow(rowProps({ confirmingDelete: true, nowMs: 3 * 60_000, status: "working" })), "data-session-delete-cancel")?.ref;
    expect(typeof first).toBe("function");
    expect(second).toBe(first);
  });

  it("focusOnMount focuses the element it is given, once, and does nothing for the null React passes at unmount", () => {
    let focused = 0;
    focusOnMount({ focus: () => { focused += 1; } } as unknown as HTMLElement);
    expect(focused).toBe(1);
    expect(() => focusOnMount(null)).not.toThrow();
    expect(focused).toBe(1);
  });

  it("a row that is not armed renders no cancel button, and nothing else on the card takes focus on mount", () => {
    const tree = SidebarRow(rowProps());
    expect(findByAttr(tree, "data-session-delete-cancel")).toBeUndefined();
    expect(buttonsIn(tree).filter((button) => propsOf(button).ref === focusOnMount)).toHaveLength(0);
  });

  it("a hidden session carries the data-session-hidden-tag annotation; a non-hidden one does not", () => {
    const hiddenTree = SidebarRow(rowProps({ summary: summary({ hidden: true }) }));
    expect(findByAttr(hiddenTree, "data-session-hidden-tag")).toBeDefined();
    const plainTree = SidebarRow(rowProps({ summary: summary({ hidden: false }) }));
    expect(findByAttr(plainTree, "data-session-hidden-tag")).toBeUndefined();
  });

  it("clicking delete calls onRequestDelete, not onSwitch/onClose", () => {
    let requested = false;
    const tree = SidebarRow(rowProps({ onRequestDelete: () => { requested = true; } }));
    const deleteButton = findByAttr(tree, "data-session-delete");
    (deleteButton?.onClick as () => void)();
    expect(requested).toBe(true);
  });
});

// concurrent-turns-plan.md Task 11 (concurrent-turns.md §9.1 item 4): THE ROSTER widened
// `data-session-status` from active-row-only to every row `Sidebar`'s own call site hands a
// non-null `status` -- `SidebarRow` itself no longer gates on `active` at all (`Sidebar.tsx`'s
// own comment on the attribute has the full argument); this is the direct-invocation proof of
// that, mirroring the "SidebarRow markup" describe block's own shape one level up.
describe("SidebarRow's data-session-status (Task 11's roster: no longer active-row-only)", () => {
  it("a NON-active row with a live status (the roster's own reduced vocabulary) carries data-session-status", () => {
    const tree = SidebarRow(rowProps({ active: false, status: "working" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("working");
  });

  it("a NON-active row's monitoring status renders too -- the sixth state is not active-row-only either", () => {
    const tree = SidebarRow(rowProps({ active: false, status: "monitoring" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("monitoring");
  });

  it("a row with no derivable status (never subscribed, or idle with nothing live) carries no data-session-status at all", () => {
    const tree = SidebarRow(rowProps({ active: false, status: null }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBeUndefined();
  });

  it("the ACTIVE row still carries its own (full-vocabulary) status exactly as before", () => {
    const tree = SidebarRow(rowProps({ active: true, status: "approval" }));
    expect(findByAttr(tree, "data-session-status")?.["data-session-status"]).toBe("approval");
  });

  it("the status stays on the card even for a closed session, whose LABEL is an age instead", () => {
    const markup = rowMarkup({ summary: summary({ closed: true }), status: "working", nowMs: 5 * 60_000, turnSince: 0 });
    expect(markup).toContain('data-session-status="working"');
    expect(markup).not.toContain("Working");
  });
});

// docs/plans/ui-mac-native-plan.md T4: the card's own anatomy. The hooks the e2e suite and the
// Electron shell read are pinned here at the markup level, since the Playwright specs that read
// them need a built bundle and a real daemon (`npm --prefix web run e2e`).
describe("SidebarRow -- the session card (ui-mac-native-plan.md T4)", () => {
  it("the FIRST button in the card is the switch button -- `button.first()` is how sessions.spec.ts and coverage.spec.ts switch", () => {
    let switched = 0;
    const onSwitch = () => {
      switched += 1;
    };
    const buttons = buttonsIn(SidebarRow(rowProps({ onSwitch })));
    expect(buttons.length).toBeGreaterThan(1);
    const first = propsOf(buttons[0]);
    expect(first.onClick).toBe(onSwitch);
    (first.onClick as () => void)();
    expect(switched).toBe(1);
    // Close and delete come after it, never before.
    expect(propsOf(buttons[1])["aria-label"]).toMatch(/^close session /);
    expect(propsOf(buttons[2])["aria-label"]).toMatch(/^delete session /);
  });

  it("the switch button is the card's whole body: every line of text lives inside it", () => {
    const buttons = buttonsIn(SidebarRow(rowProps({ summary: summary({ title: "Investigate system gaps" }), childCount: 7, dialect: "openai" })));
    const body = accessibleText(buttons[0]);
    expect(body).toContain("project");
    expect(body).toContain("Investigate system gaps");
    expect(body).toContain("7 agents");
  });

  it("the <li> carries the data-* hooks, exactly once each, and nothing else does", () => {
    const markup = rowMarkup({ active: true, status: "working", summary: summary({ id: sid("sess-1234-abcd"), parent: { session: sid("parent-9876-wxyz"), at: 1 as never }, model: "sonnet" }) });
    expect(markup.startsWith("<li ")).toBe(true);
    for (const attr of ['data-session-row="sess-1234-abcd"', 'data-session-active="true"', 'data-session-status="working"', 'data-session-parent="parent-9"', 'data-session-model="sonnet"']) {
      expect(markup.split(attr).length - 1, attr).toBe(1);
    }
    // One `<li>`, one card.
    expect(markup.match(/<li[\s>]/g)).toHaveLength(1);
  });

  it("the active card is marked current on its switch button and filled; an inactive one is neither", () => {
    const active = buttonsIn(SidebarRow(rowProps({ active: true })));
    const inactive = buttonsIn(SidebarRow(rowProps({ active: false })));
    expect(propsOf(active[0])["aria-current"]).toBe("true");
    expect(propsOf(inactive[0])["aria-current"]).toBeUndefined();
    expect(rowMarkup({ active: true })).toContain("bg-surface-selected");
    expect(rowMarkup({ active: false })).toContain("hover:bg-surface-selected/60");
  });

  it("the tooltip is the old ledger line's facts: seq range, turns, age, model, full cwd", () => {
    const s = summary({ next_seq: 12 as never, last_turn: 2 as never, model: "sonnet", cwd: "/home/me/project" });
    const buttons = buttonsIn(SidebarRow(rowProps({ summary: s, nowMs: 3 * 60_000 })));
    expect(propsOf(buttons[0]).title).toBe(cardTooltip(sidebarRowFields(s, 3 * 60_000)));
    expect(propsOf(buttons[0]).title).toBe("seq 0–11 · 3 turns · 3m ago\nsonnet\n/home/me/project");
  });

  it("row 1 names the project by the cwd's basename, in a muted truncating label -- the whole path is the tooltip's, not the card's", () => {
    const s = summary({ cwd: "/Users/me/code/Commander2" });
    const tree = SidebarRow(rowProps({ summary: s }));
    expect(accessibleText(buttonsIn(tree)[0])).toContain("Commander2");
    expect(accessibleText(buttonsIn(tree)[0])).not.toContain("/Users/me/code");
    expect(rowMarkup({ summary: s })).toContain('<span class="min-w-0 truncate text-muted">Commander2</span>');
    expect(propsOf(buttonsIn(tree)[0]).title).toContain("/Users/me/code/Commander2");
  });

  it("a titled card shows its title; an untitled one shows 'New session' to the eye and 'untitled session' to assistive tech", () => {
    const titled = SidebarRow(rowProps({ summary: summary({ title: "Cloudflare in project" }) }));
    expect(accessibleText(buttonsIn(titled)[0])).toContain("Cloudflare in project");
    expect(rowMarkup({ summary: summary({ title: "Cloudflare in project" }) })).not.toContain("New session");

    const untitled = SidebarRow(rowProps({ summary: summary({ title: null }) }));
    expect(rowMarkup({ summary: summary({ title: null }) })).toContain("New session");
    expect(accessibleText(buttonsIn(untitled)[0])).toContain("untitled session");
  });

  it("an untitled card's ACCESSIBLE name never contains 'new session', so getByRole('button', { name: 'new session' }) stays unique to the pill", () => {
    // Playwright's `name` option is a case-insensitive SUBSTRING match, and ten e2e lookups use it.
    const untitled = SidebarRow(rowProps({ summary: summary({ title: null }) }));
    expect(accessibleText(untitled).toLowerCase()).not.toContain("new session");
    for (const button of buttonsIn(untitled)) {
      expect(String(propsOf(button)["aria-label"] ?? "").toLowerCase()).not.toContain("new session");
    }
  });

  it("a title written by a model is sanitized before it reaches the card -- bidi controls become visible markers", () => {
    const markup = rowMarkup({ summary: summary({ title: "fix ‮gnp.exe" }) });
    expect(markup).toContain("fix ⟨U+202E⟩gnp.exe");
    expect(markup).not.toContain("‮");
  });

  it("a CLOSED card keeps the literal text '(closed)' somewhere inside it -- `li:has-text('(closed)')` finds it", () => {
    expect(rowMarkup({ summary: summary({ closed: true }) })).toContain("(closed)");
    expect(rowMarkup({ summary: summary({ closed: false }) })).not.toContain("(closed)");
  });

  it("a HIDDEN card is dimmed and carries a visible 'hidden' chip", () => {
    const markup = rowMarkup({ summary: summary({ hidden: true }) });
    expect(markup).toContain("opacity-60");
    expect(markup).toMatch(/<span data-session-hidden-tag="true"[^>]*>hidden<\/span>/);
    expect(markup).not.toContain("sr-only\">hidden");
    expect(rowMarkup({ summary: summary({ hidden: false }) })).not.toContain("opacity-60");
  });

  describe("the status column", () => {
    it("working shows the spinner and 'Working Nm' from the turn's start", () => {
      const markup = rowMarkup({ status: "working", turnSince: 0, nowMs: 5 * 60_000 + 20_000 });
      expect(markup).toContain("Working 5m");
      expect(markup).toContain("animate-spin");
      expect(markup).toContain("text-live");
    });

    it("working with no known turn start reads bare 'Working' -- the roster's updated_at is not a stand-in", () => {
      const markup = rowMarkup({ summary: summary({ updated_at: 0 as never }), status: "working", turnSince: null, nowMs: 3 * 3_600_000 });
      expect(markup).toContain(">Working<");
      expect(markup).not.toContain("Working 3h");
    });

    // Review B2 (2026-10-01): accent text on the selected fill is ~2.7:1 in the light theme, and
    // the active card IS the selected fill, so the label is body ink and the accent is a 6px dot.
    it("approval reads 'Needs approval' in body ink with a 6px accent dot in front, with no spinner", () => {
      const markup = rowMarkup({ status: "approval", active: true });
      expect(markup).toMatch(/<span class="ml-auto flex shrink-0 items-center gap-1\.5 font-medium text-body[^"]*"><span aria-hidden="true" class="h-\[6px\] w-\[6px\] shrink-0 rounded-full bg-accent"><\/span>Needs approval<\/span>/);
      expect(markup).not.toContain("animate-spin");
    });

    // The T2b brief's second leftover from the question card: the card's status is still `approval`
    // (`data-session-status`, the look, the sort rank), and only its words say it is a question.
    it("a pending question reads 'Needs your answer' in exactly the same look, and data-session-status still reads approval", () => {
      const markup = rowMarkup({ status: "approval", active: true, awaitsQuestion: true });
      expect(markup).toMatch(/<span class="ml-auto flex shrink-0 items-center gap-1\.5 font-medium text-body[^"]*"><span aria-hidden="true" class="h-\[6px\] w-\[6px\] shrink-0 rounded-full bg-accent"><\/span>Needs your answer<\/span>/);
      expect(markup).not.toContain("Needs approval");
      expect(markup).toMatch(/<li[^>]*data-session-status="approval"/);
      // the same markup as an approval's card, but for the words
      expect(markup.replace("Needs your answer", "Needs approval")).toBe(rowMarkup({ status: "approval", active: true }));
    });

    it("an approval card still reads 'Needs approval' when the flag is false or absent, and the flag changes no other status", () => {
      expect(rowMarkup({ status: "approval", awaitsQuestion: false })).toContain("Needs approval");
      for (const status of ["working", "monitoring", "ready", "input", "failed", null] satisfies (SessionStatus | null)[]) {
        expect(rowMarkup({ status, awaitsQuestion: true }), String(status)).toBe(rowMarkup({ status }));
      }
    });

    it("approval's label is NOT set in the accent: text on the selected fill is body ink, and the dot is the accent", () => {
      for (const active of [true, false]) {
        const markup = rowMarkup({ status: "approval", active });
        expect(markup, String(active)).not.toMatch(/\btext-accent\b/);
        expect(markup.match(/\bbg-accent\b/g)?.length, String(active)).toBe(1); // the approval dot
      }
    });

    it("the active card is the selected fill, which is where body ink is held to 4.5:1 (`tokens.test.ts`)", () => {
      expect(rowMarkup({ status: "approval", active: true })).toContain("bg-surface-selected");
    });

    it("monitoring reads 'Monitoring'", () => {
      const markup = rowMarkup({ status: "monitoring" });
      expect(markup).toContain(">Monitoring<");
      expect(markup).not.toContain("animate-spin");
    });

    it("every other state reads the compact age of the last append, in faint ink", () => {
      for (const status of ["ready", "input", "failed", null] satisfies (SessionStatus | null)[]) {
        const markup = rowMarkup({ status, summary: summary({ updated_at: 0 as never }), nowMs: 4 * 60_000 });
        expect(markup, String(status)).toContain(">4m<");
        expect(markup, String(status)).toContain("text-faint");
        expect(markup, String(status)).not.toContain("Working");
      }
    });
  });

  describe("row 3", () => {
    it("shows 'N agents' for a parent, singular for one, and nothing for none", () => {
      expect(rowMarkup({ childCount: 7 })).toContain(">7 agents<");
      expect(rowMarkup({ childCount: 1 })).toContain(">1 agent<");
      expect(rowMarkup({ childCount: 0 })).not.toContain("data-session-agents");
      expect(rowMarkup({ childCount: 0 })).not.toContain("agent");
    });

    it("shows the provider monogram with the dialect as its tooltip, and omits it for an unknown dialect", () => {
      const withDialect = rowMarkup({ dialect: "openai" });
      expect(withDialect).toMatch(/<span aria-hidden="true" title="openai" data-session-provider="openai"[^>]*>O<\/span>/);
      expect(rowMarkup({ dialect: "anthropic" })).toContain(">A<");
      expect(rowMarkup({ dialect: null })).not.toContain("data-session-provider");
    });

    it("the monogram is a 16px circle on the stronger hairline, 10px semibold and muted, centred -- not the nearly invisible 14px/9px it first shipped as", () => {
      const glyph = rowMarkup({ dialect: "openai" }).match(/<span aria-hidden="true" title="openai"[^>]*>/)?.[0] ?? "";
      for (const token of ["h-[16px]", "w-[16px]", "rounded-full", "border border-rule-strong", "text-[10px]", "font-semibold", "text-muted", "items-center", "justify-center"]) {
        expect(glyph, token).toContain(token);
      }
      expect(glyph).not.toContain("14px");
      expect(glyph).not.toContain("9px");
      expect(glyph).not.toMatch(/border-rule(?!-)/);
    });

    it("row 3 is as tall as the monogram, so the glyph never overflows it -- the same row, and the same card height, with or without one", () => {
      const row3 = (markup: string): string => markup.match(/<span class="mt-\[3px\] flex [^"]*">/)?.[0] ?? "";
      expect(row3(rowMarkup({ dialect: "openai" }))).toContain("h-[16px]");
      expect(row3(rowMarkup({ dialect: null }))).toContain("h-[16px]");
      expect(row3(rowMarkup({ dialect: "openai", confirmingDelete: true }))).toContain("h-[16px]");
    });

    it("the monogram is decorative -- out of the card's accessible name", () => {
      const buttons = buttonsIn(SidebarRow(rowProps({ dialect: "openai", summary: summary({ title: "Some title" }) })));
      expect(accessibleText(buttons[0])).not.toMatch(/\bO\b/);
    });

    it("a child session names its parent in words", () => {
      const markup = rowMarkup({ summary: summary({ parent: { session: sid("01234567-aaaa"), at: 1 as never } }) });
      expect(markup).toContain("child of 01234567");
      expect(rowMarkup({})).not.toContain("child of");
    });

    it("while the delete is armed, row 3 is empty -- the confirm/cancel pair replaces it", () => {
      const armed = rowMarkup({ confirmingDelete: true, childCount: 3, dialect: "openai", summary: summary({ parent: { session: sid("01234567-aaaa"), at: 1 as never } }) });
      expect(armed).not.toContain("agents");
      expect(armed).not.toContain("data-session-provider");
      expect(armed).not.toContain("child of");
      expect(armed).toContain("data-session-delete-confirm");
      expect(armed).toContain("data-session-delete-cancel");
      // ...and the armed card offers neither "close" nor a second "delete".
      expect(armed).not.toContain("data-session-delete=");
      expect(armed).not.toMatch(/aria-label="close session/);
    });

    it("the confirm/cancel buttons sit AFTER the switch button, so the switch stays `button.first()` while armed", () => {
      const buttons = buttonsIn(SidebarRow(rowProps({ confirmingDelete: true, onSwitch: () => {} })));
      expect(buttons).toHaveLength(3);
      expect(propsOf(buttons[1])["aria-label"]).toMatch(/^confirm delete session /);
      expect(propsOf(buttons[2])["aria-label"]).toMatch(/^cancel delete session /);
    });
  });

  it("the hover-revealed actions stay in the DOM and keyboard-reachable: opacity-0 until hover or focus-visible, never display:none", () => {
    const markup = rowMarkup({});
    const closeTag = markup.match(/<button[^>]*aria-label="close session[^>]*>/)?.[0] ?? "";
    expect(closeTag).toContain("opacity-0");
    expect(closeTag).toContain("group-hover:opacity-100");
    expect(closeTag).toContain("focus-visible:opacity-100");
    expect(closeTag).not.toMatch(/\bhidden\b|\bsr-only\b|display:none/);
  });

  it("the status label steps aside while the actions show -- for every status kind, and keyed on a focused ACTION, not on focus within the card", () => {
    for (const status of ["working", "approval", "monitoring", "ready", null] satisfies (SessionStatus | null)[]) {
      const markup = rowMarkup({ status, turnSince: 0, nowMs: 6 * 60_000 });
      expect(markup, String(status)).toContain("group-hover:opacity-0");
      expect(markup, String(status)).toContain("group-has-[[data-card-action]:focus-visible]:opacity-0");
      // The generic focus-within variant would hide the status of a card the human just clicked.
      expect(markup, String(status)).not.toContain("group-focus-within:opacity-0");
    }
    // Both actions carry the hook that rule keys on.
    const markup = rowMarkup({});
    expect(markup).toContain('data-card-action="close"');
    expect(markup).toContain('data-card-action="delete"');
  });

  it("while the delete is armed the actions are not rendered, so the status label stays put", () => {
    const markup = rowMarkup({ status: "working", turnSince: 0, nowMs: 6 * 60_000, confirmingDelete: true });
    expect(markup).toContain("Working 6m");
    expect(markup).not.toContain("group-hover:opacity-0");
    expect(markup).not.toContain("data-card-action");
  });
});

// docs/plans/ui-mac-native-plan.md T4, the whole column. `renderToStaticMarkup` is the only way to
// look at a stateful component in node with no DOM: it renders each `useState` at its initial value
// (nothing typed, Settled collapsed, no delete armed, children hidden), which is exactly the cold
// state the e2e suite starts from. `useNowMs` carries a server snapshot for this reason.
describe("Sidebar -- the column (ui-mac-native-plan.md T4)", () => {
  function sidebarProps(overrides: Partial<SidebarProps> = {}): SidebarProps {
    return {
      sessions: [],
      activeId: null,
      activeStatus: null,
      rowStatusFor: () => null,
      onSwitch: () => {},
      onNew: () => {},
      onClose: () => {},
      onDelete: () => {},
      hiddenShown: false,
      onToggleHidden: () => {},
      onRevealChildren: () => {},
      ...overrides,
    };
  }
  function markupOf(overrides: Partial<SidebarProps> = {}): string {
    return renderToStaticMarkup(createElement(Sidebar, sidebarProps(overrides)));
  }
  /** The opening tag of the first `<tag>` whose attributes contain `needle`. */
  function tagWith(markup: string, tag: string, needle: string): string {
    const found = [...markup.matchAll(new RegExp(`<${tag}[\\s>][^>]*>`, "g"))].map((m) => m[0]).find((t) => t.includes(needle));
    return found ?? "";
  }
  const count = (markup: string, pattern: RegExp): number => (markup.match(pattern) ?? []).length;
  /** The `disabled` ATTRIBUTE, not the `disabled:cursor-not-allowed` utility class the input always carries. */
  const DISABLED_ATTRIBUTE = /\sdisabled=""/;

  const roster: SessionSummary[] = [
    summary({ id: sid("live-a"), updated_at: 90 as never, title: "Alpha" }),
    summary({ id: sid("live-b"), updated_at: 80 as never, title: "Bravo" }),
    summary({ id: sid("idle-a"), updated_at: 70 as never, title: "Charlie" }),
    summary({ id: sid("idle-b"), updated_at: 60 as never, title: "Delta" }),
    summary({ id: sid("done-a"), updated_at: 50 as never, closed: true, title: "Echo" }),
    summary({ id: sid("done-b"), updated_at: 40 as never, closed: true, title: "Foxtrot" }),
    summary({ id: sid("done-c"), updated_at: 30 as never, closed: true, title: "Golf" }),
  ];
  const working = (id: SessionId): "working" | "monitoring" | null => (id === "live-a" || id === "live-b" ? "working" : null);

  it("the root is the labelled, test-id'd sidebar nav on the sidebar surface", () => {
    const markup = markupOf();
    expect(markup).toMatch(/^<nav [^>]*aria-label="sessions"/);
    expect(markup).toContain('data-testid="sidebar"');
    expect(markup).toContain("bg-surface-sidebar");
  });

  it("renders exactly ONE <li> per card -- the divider, the Settled row and the footer are not list items", () => {
    const markup = markupOf({ sessions: roster, rowStatusFor: working });
    // Two live + two idle; the three settled cards are collapsed away.
    expect(count(markup, /<li[\s>]/g)).toBe(4);
    expect(count(markup, /data-session-row=/g)).toBe(4);
    expect(count(markup, /<hr[\s>/]/g)).toBe(1);
  });

  it("lists the live group first, then the divider, then the idle group, each newest-first", () => {
    const markup = markupOf({ sessions: roster, rowStatusFor: working });
    const at = (id: string) => markup.indexOf(`data-session-row="${id}"`);
    expect(at("live-a")).toBeGreaterThan(-1);
    expect(at("live-a")).toBeLessThan(at("live-b"));
    expect(at("live-b")).toBeLessThan(markup.indexOf("<hr"));
    expect(markup.indexOf("<hr")).toBeLessThan(at("idle-a"));
    expect(at("idle-a")).toBeLessThan(at("idle-b"));
  });

  it("draws the divider only when BOTH the live and idle groups have cards", () => {
    const onlyLive = markupOf({ sessions: roster.slice(0, 2), rowStatusFor: working });
    expect(count(onlyLive, /<hr[\s>/]/g)).toBe(0);
    expect(count(onlyLive, /<li[\s>]/g)).toBe(2);
    const onlyIdle = markupOf({ sessions: roster.slice(2, 4) });
    expect(count(onlyIdle, /<hr[\s>/]/g)).toBe(0);
    expect(count(onlyIdle, /<li[\s>]/g)).toBe(2);
  });

  it("an empty roster renders no list and no divider at all", () => {
    const markup = markupOf();
    expect(count(markup, /<li[\s>]/g)).toBe(0);
    expect(markup).not.toContain("<ul");
    expect(markup).not.toContain("<hr");
    expect(markup).not.toContain("Settled");
  });

  it("closed sessions are collapsed by default under 'Settled · N' -- a button that says so, with no closed card in the DOM", () => {
    const markup = markupOf({ sessions: roster, rowStatusFor: working });
    expect(markup).toContain("Settled · 3");
    const toggle = tagWith(markup, "button", "aria-expanded");
    expect(toggle).toContain('aria-expanded="false"');
    expect(markup).not.toContain("data-session-row=\"done-a\"");
    expect(markup).not.toContain("(closed)");
  });

  it("with no closed session there is no Settled row", () => {
    expect(markupOf({ sessions: roster.slice(0, 4), rowStatusFor: working })).not.toContain("Settled");
  });

  it("the live group is decided by the status each row is handed: the ACTIVE row's full status, every other row's reduced one", () => {
    const asked: string[] = [];
    const markup = markupOf({
      sessions: roster.slice(0, 4),
      activeId: sid("idle-a"),
      activeStatus: "approval",
      rowStatusFor: (id) => {
        asked.push(id);
        return id === "live-a" ? "working" : null;
      },
    });
    // The active row is live because of its own `approval`, ahead of the working one.
    const at = (id: string) => markup.indexOf(`data-session-row="${id}"`);
    expect(at("idle-a")).toBeLessThan(at("live-a"));
    expect(markup).toContain('data-session-status="approval"');
    expect(markup).toContain("Needs approval");
    // `rowStatusFor` is never asked about the active row (`SidebarProps.rowStatusFor`'s own doc).
    expect(asked).not.toContain("idle-a");
    expect(asked).toContain("live-a");
  });

  it("a pending question: the ACTIVE card reads 'Needs your answer', still live and still data-session-status approval", () => {
    const markup = markupOf({
      sessions: roster.slice(0, 4),
      activeId: sid("idle-a"),
      activeStatus: "approval",
      activeAwaitsQuestion: true,
      rowStatusFor: (id) => (id === "live-a" ? "working" : null),
    });
    const at = (id: string) => markup.indexOf(`data-session-row="${id}"`);
    expect(at("idle-a")).toBeLessThan(at("live-a"));
    expect(tagWith(markup, "li", 'data-session-row="idle-a"')).toContain('data-session-status="approval"');
    expect(markup).toContain("Needs your answer");
    expect(markup).not.toContain("Needs approval");
    // the other rows are not touched by it
    expect(tagWith(markup, "li", 'data-session-row="live-a"')).toContain('data-session-status="working"');
    expect(count(markup, /Needs your answer/g)).toBe(1);
  });

  it("an inactive row without a live status carries no data-session-status; the active one carries 'ready'", () => {
    const markup = markupOf({ sessions: roster.slice(2, 4), activeId: sid("idle-a"), activeStatus: "ready" });
    expect(tagWith(markup, "li", 'data-session-row="idle-a"')).toContain('data-session-status="ready"');
    expect(tagWith(markup, "li", 'data-session-row="idle-b"')).not.toContain("data-session-status");
    expect(tagWith(markup, "li", 'data-session-row="idle-a"')).toContain('data-session-active="true"');
    expect(tagWith(markup, "li", 'data-session-row="idle-b"')).toContain('data-session-active="false"');
  });

  it("hides child sessions by default, but still counts them on their parent -- 'N agents' reads the whole roster", () => {
    const sessions = [
      summary({ id: sid("p"), title: "Parent" }),
      summary({ id: sid("c1"), parent: { session: sid("p"), at: 1 as never } }),
      summary({ id: sid("c2"), parent: { session: sid("p"), at: 1 as never } }),
    ];
    const markup = markupOf({ sessions });
    expect(count(markup, /<li[\s>]/g)).toBe(1);
    expect(markup).not.toContain("data-session-parent");
    expect(markup).toContain(">2 agents<");
  });

  it("the ACTIVE card takes the larger of the roster's child count and the transcript's task-card ids; other cards read the roster", () => {
    const sessions = [
      summary({ id: sid("active"), title: "Active", updated_at: 2 as never }),
      summary({ id: sid("c1"), parent: { session: sid("active"), at: 1 as never } }),
      summary({ id: sid("other"), title: "Other", updated_at: 1 as never }),
      summary({ id: sid("o1"), parent: { session: sid("other"), at: 1 as never } }),
      summary({ id: sid("o2"), parent: { session: sid("other"), at: 1 as never } }),
    ];
    const markup = markupOf({ sessions, activeId: sid("active"), activeStatus: "ready", activeChildIds: [sid("c1"), sid("c2"), sid("c3")] });
    expect(tagWith(markup, "span", 'data-session-agents="3"')).not.toBe("");
    expect(tagWith(markup, "span", 'data-session-agents="2"')).not.toBe("");
    // The transcript's ids do NOT inflate a card that is not the active one.
    expect(count(markup, /data-session-agents=/g)).toBe(2);
  });

  it("feeds each card's turn start and dialect from the lookups the shell threads in", () => {
    const sessions = [summary({ id: sid("w"), title: "Busy", model: "gpt-x" })];
    const markup = markupOf({
      sessions,
      rowStatusFor: () => "working",
      // Mid-minute on purpose: the clock the card reads is bucketed to 15 s, so 5 min 20 s elapsed
      // reads as five whole minutes whichever side of the bucket the test lands on.
      turnSinceFor: (id) => (id === "w" ? Date.now() - 5 * 60_000 - 20_000 : null),
      dialectFor: (model) => (model === "gpt-x" ? "openai" : null),
    });
    expect(markup).toContain("Working 5m");
    expect(markup).toContain('data-session-provider="openai"');
  });

  it("without the optional lookups a working card reads bare 'Working' and has no monogram", () => {
    const markup = markupOf({ sessions: [summary({ id: sid("w") })], rowStatusFor: () => "working" });
    expect(markup).toContain(">Working<");
    expect(markup).not.toContain("data-session-provider");
  });

  describe("the top strip", () => {
    it("is a 44px drag region whose left padding clears the traffic lights through the Window Controls Overlay variable", () => {
      const markup = markupOf();
      const strip = tagWith(markup, "div", "drag-region");
      expect(strip).toContain("h-[44px]");
      expect(strip).toContain("justify-end");
      expect(strip).toContain("padding-left:max(10px, env(titlebar-area-x, 0px))");
    });

    it("always offers the 'new session' command -- the accessible name ten e2e lookups use", () => {
      const markup = markupOf();
      expect(markup).toMatch(/<button[^>]*aria-label="new session"/);
      expect(count(markup, /aria-label="new session"/g)).toBe(1);
    });

    it("carries the 'hide sessions' toggle only when the shell gave it a handler", () => {
      expect(markupOf()).not.toContain("hide sessions");
      expect(markupOf({ onToggleSidebar: () => {} })).toMatch(/<button[^>]*aria-label="hide sessions"/);
    });
  });

  describe("the search field", () => {
    it("is a labelled type=search input with the 'Search' placeholder and NO autofocus", () => {
      const input = tagWith(markupOf(), "input", 'type="search"');
      expect(input).toContain('aria-label="search sessions"');
      expect(input).toContain('placeholder="Search sessions and files"');
      expect(input).not.toMatch(/autofocus/i);
      expect(input).not.toMatch(DISABLED_ATTRIBUTE);
    });

    it("starts empty -- the search is local state, no query is ever carried in", () => {
      expect(tagWith(markupOf({ sessions: roster }), "input", 'type="search"')).toContain('value=""');
    });

    // The polish pass's safety fix (`ui/ApprovalTakeover.tsx`'s `isEditableTarget`): the takeover's
    // document-level a / A / d / Escape keys no longer fire from a key typed into a text field, so
    // the workaround this field carried since the restyle's T4 -- `disabled`, dimmed, with a
    // "Decide the pending approval first" tooltip, while an approval was pending -- is gone.
    it("stays usable while the active session waits on an approval: not disabled, not dimmed, no tooltip scolding the person for searching", () => {
      for (const status of ["approval", "ready", "working", "input", "failed", "monitoring"] satisfies SessionStatus[]) {
        const markup = markupOf({ sessions: roster, activeId: sid("idle-a"), activeStatus: status });
        const input = tagWith(markup, "input", 'type="search"');
        expect(input, status).not.toMatch(DISABLED_ATTRIBUTE);
        expect(input, status).not.toContain("title=");
        expect(input, status).not.toContain("disabled:");
        expect(tagWith(markup, "label", "h-[26px]"), status).not.toContain("opacity-60");
        expect(markup, status).not.toContain("Decide the pending approval first");
      }
    });
  });

  describe("the footer", () => {
    it("carries settings and keyboard-shortcuts buttons only when the shell wired them", () => {
      const bare = markupOf();
      expect(bare).not.toContain('aria-label="settings"');
      expect(bare).not.toContain('aria-label="keyboard shortcuts"');
      const wired = markupOf({ onOpenSettings: () => {}, onOpenShortcuts: () => {} });
      expect(wired).toMatch(/<button[^>]*aria-label="settings"/);
      expect(wired).toMatch(/<button[^>]*aria-label="keyboard shortcuts"/);
    });

    it("keeps the show-children toggle's hook and state: off by default, a pressed-state button", () => {
      const toggle = tagWith(markupOf(), "button", "data-sidebar-show-children");
      expect(toggle).toContain('data-sidebar-show-children="false"');
      expect(toggle).toContain('aria-pressed="false"');
      expect(toggle).toContain('aria-label="Agents"');
      expect(toggle).toContain('title="Show teams and delegated tasks"');
    });

    it("keeps the show-hidden toggle's hook and reflects hiddenShown", () => {
      const off = tagWith(markupOf({ hiddenShown: false }), "button", "data-sidebar-show-hidden");
      expect(off).toContain('data-sidebar-show-hidden="false"');
      expect(off).toContain('aria-pressed="false"');
      const on = tagWith(markupOf({ hiddenShown: true }), "button", "data-sidebar-show-hidden");
      expect(on).toContain('data-sidebar-show-hidden="true"');
      expect(on).toContain('aria-pressed="true"');
      expect(on).toContain('aria-label="show hidden"');
    });

    it("each hook appears on exactly one element", () => {
      const markup = markupOf({ sessions: roster, onOpenSettings: () => {}, onOpenShortcuts: () => {}, onToggleSidebar: () => {} });
      expect(count(markup, /data-sidebar-show-children=/g)).toBe(1);
      expect(count(markup, /data-sidebar-show-hidden=/g)).toBe(1);
    });
  });
});

// The T1c brief (2026-10-06): a card whose summary has `forked_from` carries a small branch icon with
// the tooltip "Forked from <source title, or its short id>".
describe("SidebarRow -- a fork's branch icon (the T1c brief)", () => {
  const forkOf = (id: string): SessionSummary => summary({ forked_from: { session: sid(id), at: 7 as never } });

  it("a fork draws the icon with the tooltip it was given, naming its source session for a test", () => {
    const row = SidebarRow(rowProps({ summary: forkOf("srcsession1"), forkedFrom: "Forked from Fix the login bug" }));
    const icon = findByAttr(row, "data-session-forked");
    expect(icon?.["data-session-forked"]).toBe("srcsession1");
    expect(icon?.title).toBe("Forked from Fix the login bug");
  });

  it("the icon is decorative for assistive tech: out of the card's accessible name, which the tooltip description carries instead", () => {
    const row = SidebarRow(rowProps({ summary: forkOf("srcsession1"), forkedFrom: "Forked from Fix the login bug" }));
    expect(findByAttr(row, "data-session-forked")?.["aria-hidden"]).toBe("true");
    expect(accessibleText(row)).not.toContain("Forked from");
    expect(propsOf(buttonsIn(row)[0]).title).toContain("Forked from Fix the login bug");
  });

  it("a session that is not a fork draws no icon, and its tooltip stays three lines", () => {
    const row = SidebarRow(rowProps({ summary: summary() }));
    expect(findByAttr(row, "data-session-forked")).toBeUndefined();
    expect(String(propsOf(buttonsIn(row)[0]).title).split("\n")).toHaveLength(3);
  });

  it("an armed delete empties the row, icon included: the confirm pair sits over it", () => {
    const row = SidebarRow(rowProps({ summary: forkOf("srcsession1"), forkedFrom: "Forked from x", confirmingDelete: true }));
    expect(findByAttr(row, "data-session-forked")).toBeUndefined();
  });

  it("Sidebar names the source by its roster title, falling back to the short id, and a non-fork gets none", () => {
    const source = summary({ id: sid("srcsession1"), title: "Fix the login bug" });
    const fork = summary({ id: sid("forksession2"), forked_from: { session: sid("srcsession1"), at: 7 as never } });
    const other = summary({ id: sid("othersession3") });
    const markup = renderToStaticMarkup(
      createElement(Sidebar, {
        sessions: [source, fork, other],
        activeId: null,
        activeStatus: null,
        rowStatusFor: () => null,
        onSwitch: () => {},
        onNew: () => {},
        onClose: () => {},
        onDelete: () => {},
        hiddenShown: false,
        onToggleHidden: () => {},
        onRevealChildren: () => {},
      }),
    );
    expect(markup.match(/data-session-forked="srcsession1"/g)).toHaveLength(1);
    expect(markup).toContain('title="Forked from Fix the login bug"');
    const orphan = renderToStaticMarkup(
      createElement(Sidebar, {
        sessions: [fork],
        activeId: null,
        activeStatus: null,
        rowStatusFor: () => null,
        onSwitch: () => {},
        onNew: () => {},
        onClose: () => {},
        onDelete: () => {},
        hiddenShown: false,
        onToggleHidden: () => {},
        onRevealChildren: () => {},
      }),
    );
    expect(orphan).toContain('title="Forked from srcsessi"');
  });
});
