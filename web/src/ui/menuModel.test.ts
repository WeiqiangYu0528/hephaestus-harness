// `menuModel.ts`'s pure decisions, and `Menu.tsx`'s markup, with no DOM at all (Global Constraint
// 13, `vitest.config.ts`'s own `environment: "node"` ruling): the model is plain functions, and
// the one component under test is rendered with `react-dom/server`'s `renderToStaticMarkup` --
// the same render-to-string pattern `ModeChip.test.ts` and `Composer.test.ts` use. Effects do not
// run under that renderer, so keyboard focus and the document listeners are out of reach here by
// construction; `nextMenuIndex` (the keyboard model) and `MENU_KEYDOWN_LISTENER_OPTIONS` (the
// Escape listener's phase, asserted as data) are what this file CAN pin, and Playwright's suite
// owns the rest.
//
// The first two describe blocks are the retired `StatusBar.test.ts`'s still-live half, moved: the
// status vocabulary and the view vocabulary. Its `nextTraceView` tests died with the tablist.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { ConnectionStatus, SessionStatus } from "../runtime/store";
import { Menu } from "./Menu";
import type { MenuProps } from "./Menu";
import {
  MENU_KEYDOWN_LISTENER_OPTIONS,
  SESSION_STATUS_LABEL,
  TRACE_VIEWS,
  connectionLabel,
  cwdBasename,
  headerCopyFor,
  menuItemsFor,
  nextMenuIndex,
  statusChipFor,
} from "./menuModel";
import { cardStatusFor, sanitizedTitle } from "./sessionCard";

describe("SESSION_STATUS_LABEL (spec §6.2's own vocabulary, widened to six by concurrent-turns-plan.md Task 10)", () => {
  it("names exactly the six states, no seventh, no dropped one", () => {
    expect(Object.keys(SESSION_STATUS_LABEL).sort()).toEqual(["approval", "failed", "input", "monitoring", "ready", "working"].sort());
  });

  it("uses the spec's own words, in sentence case (the polish pass: the chip now matches the sidebar card's 'Needs approval')", () => {
    expect(SESSION_STATUS_LABEL.approval).toBe("Needs approval");
    expect(SESSION_STATUS_LABEL.input).toBe("Needs input");
    expect(SESSION_STATUS_LABEL.working).toBe("Working");
    expect(SESSION_STATUS_LABEL.failed).toBe("Failed");
    expect(SESSION_STATUS_LABEL.monitoring).toBe("Monitoring");
    expect(SESSION_STATUS_LABEL.ready).toBe("Ready");
  });

  it("is sentence case throughout: a capital first letter, and no other capital in any label", () => {
    for (const [status, label] of Object.entries(SESSION_STATUS_LABEL)) {
      expect(label, status).toMatch(/^[A-Z][a-z]*(?: [a-z]+)*$/);
    }
  });
});

describe("TRACE_VIEWS (observability.md §4.1's own two-item vocabulary)", () => {
  it("names exactly transcript and trace, in that order (Transcript first, as the menu lists them)", () => {
    expect(TRACE_VIEWS).toEqual(["transcript", "trace"]);
  });
});

describe("statusChipFor -- the header chip: only for a status worth saying, in the plan's colour roles", () => {
  it("is absent with no session (status null) and for an idle one (ready)", () => {
    expect(statusChipFor(null)).toBeNull();
    expect(statusChipFor("ready")).toBeNull();
  });

  it("working is the `live` register -- something is happening right now", () => {
    expect(statusChipFor("working")).toEqual({ label: "Working", tone: "live" });
  });

  it("needs approval and needs input are the `accent` register -- the thing the human must act on", () => {
    expect(statusChipFor("approval")).toEqual({ label: "Needs approval", tone: "accent" });
    expect(statusChipFor("input")).toEqual({ label: "Needs input", tone: "accent" });
  });

  // The T2b brief's second leftover from the question card: a pending `ask_user` question is the
  // `approval` STATUS (`data-session-status` and the dock badge's `data-approval` still read it), but
  // it is not an approval, so the chip's words say what it is -- in the same register.
  it("a pending QUESTION reads 'Needs your answer', in the same accent register, and the sidebar card says the same words", () => {
    expect(statusChipFor("approval", true)).toEqual({ label: "Needs your answer", tone: "accent" });
    expect(statusChipFor("approval", true)?.label).toBe(cardStatusFor("approval", 0, null, 0, true).label);
    expect(statusChipFor("approval", false)).toEqual({ label: "Needs approval", tone: "accent" });
    expect(statusChipFor("approval")).toEqual({ label: "Needs approval", tone: "accent" });
  });

  it("the question wording is for `approval` alone: every other status, and no status, reads exactly as it does without it", () => {
    const statuses: (SessionStatus | null)[] = [null, "input", "working", "failed", "monitoring", "ready"];
    for (const status of statuses) {
      expect(statusChipFor(status, true), String(status)).toEqual(statusChipFor(status, false));
    }
  });

  it("failed is the `bad` register", () => {
    expect(statusChipFor("failed")).toEqual({ label: "Failed", tone: "bad" });
  });

  it("monitoring -- the plan's `anything else` -- is the quiet `neutral` register", () => {
    expect(statusChipFor("monitoring")).toEqual({ label: "Monitoring", tone: "neutral" });
  });

  it("every chip label is in sentence case, as the sidebar card's own labels are -- the same words for the same status in both places", () => {
    const statuses: SessionStatus[] = ["approval", "input", "working", "failed", "monitoring"];
    const labels = statuses.map((status) => statusChipFor(status)?.label);
    expect(labels).toEqual(["Needs approval", "Needs input", "Working", "Failed", "Monitoring"]);
    // the card says "Needs approval" and "Monitoring" -- one status, one spelling
    expect(cardStatusFor("approval", 0, null, 0).label).toBe(statusChipFor("approval")?.label);
    expect(cardStatusFor("monitoring", 0, null, 0).label).toBe(statusChipFor("monitoring")?.label);
  });

  it("every chip's label is the spec's own word for that status -- reusing SESSION_STATUS_LABEL, never a second vocabulary", () => {
    const statuses: SessionStatus[] = ["approval", "input", "working", "failed", "monitoring", "ready"];
    for (const status of statuses) {
      const chip = statusChipFor(status);
      if (chip !== null) {
        expect(chip.label).toBe(SESSION_STATUS_LABEL[status]);
      }
    }
  });
});

describe("connectionLabel -- one label per ConnectionStatus state", () => {
  it("connected / connecting / reconnecting / offline each have their own word", () => {
    expect(connectionLabel({ type: "connected" })).toBe("Connected");
    expect(connectionLabel({ type: "connecting" })).toBe("Connecting…");
    expect(connectionLabel({ type: "reconnecting", attempt: 3, retryInSeconds: 2 })).toBe("Reconnecting…");
    expect(connectionLabel({ type: "offline" })).toBe("Offline");
  });

  it("cannot_connect (terminal: no socket was ever established) reads Offline too -- the banner is where it is told apart", () => {
    expect(connectionLabel({ type: "cannot_connect", reason: "handshake refused" })).toBe("Offline");
  });

  it("never reports a reconnect attempt number -- the label is a state, not a counter", () => {
    expect(connectionLabel({ type: "reconnecting", attempt: 9, retryInSeconds: 30 })).not.toMatch(/\d/);
  });

  it("covers every state the type has: each yields one of the four words", () => {
    const states: ConnectionStatus[] = [
      { type: "connecting" },
      { type: "connected" },
      { type: "reconnecting", attempt: 1, retryInSeconds: 1 },
      { type: "offline" },
      { type: "cannot_connect", reason: "x" },
    ];
    for (const state of states) {
      expect(["Connected", "Connecting…", "Reconnecting…", "Offline"]).toContain(connectionLabel(state));
    }
  });
});

describe("cwdBasename", () => {
  it("is the last path segment", () => {
    expect(cwdBasename("/Users/max/code/hephaestus")).toBe("hephaestus");
    expect(cwdBasename("/repo")).toBe("repo");
  });

  it("ignores trailing (and doubled) slashes", () => {
    expect(cwdBasename("/Users/max/code/")).toBe("code");
    expect(cwdBasename("/Users//max///code//")).toBe("code");
  });

  it("names the root path itself, and is empty only for an empty input", () => {
    expect(cwdBasename("/")).toBe("/");
    expect(cwdBasename("")).toBe("");
  });
});

describe("headerCopyFor -- the header's two text lines", () => {
  const connected: ConnectionStatus = { type: "connected" };

  it("a titled session: its title over `<cwd basename> · Connected`", () => {
    expect(headerCopyFor({ title: "Fix image loading", cwd: "/Users/max/code/commander" }, connected)).toEqual({
      title: "Fix image loading",
      subtitle: "commander · Connected",
    });
  });

  it("an untitled session (no human prompt in the log yet) reads `New session`", () => {
    expect(headerCopyFor({ title: null, cwd: "/repo" }, connected).title).toBe("New session");
  });

  it("no ready session: `Hephaestus` over the connection word alone -- no dangling `·`", () => {
    expect(headerCopyFor(null, connected)).toEqual({ title: "Hephaestus", subtitle: "Connected" });
    expect(headerCopyFor(null, { type: "connecting" })).toEqual({ title: "Hephaestus", subtitle: "Connecting…" });
  });

  it("the subtitle's connection word follows the connection, session or not", () => {
    expect(headerCopyFor({ title: "t", cwd: "/repo" }, { type: "reconnecting", attempt: 1, retryInSeconds: 1 }).subtitle).toBe(
      "repo · Reconnecting…",
    );
    expect(headerCopyFor({ title: "t", cwd: "/repo" }, { type: "offline" }).subtitle).toBe("repo · Offline");
  });

  it("a cwd with no folder name falls back to the connection word alone rather than ` · Connected`", () => {
    expect(headerCopyFor({ title: "t", cwd: "" }, connected).subtitle).toBe("Connected");
  });

  // The polish pass (2026-10-01): the title is text a model may have written (the first human
  // prompt; for a child session, the one the parent MODEL wrote), so the header sanitizes it the
  // way the sidebar's card does -- `sessionCard.ts`'s `sanitizedTitle`.
  it("a title written by a model is sanitized: a bidi override becomes a visible marker, never reaching the header", () => {
    const { title } = headerCopyFor({ title: "fix ‮gnp.exe", cwd: "/repo" }, connected);
    expect(title).toBe("fix ⟨U+202E⟩gnp.exe");
    expect(title).not.toContain("‮");
  });

  it("control and zero-width characters in the title are escaped, not deleted or rendered", () => {
    const { title } = headerCopyFor({ title: "a\u001b[31mb​c", cwd: "/repo" }, connected);
    expect(title).toBe("a⟨U+001B⟩[31mb⟨U+200B⟩c");
  });

  it("an ordinary title, non-ASCII included, comes through verbatim -- the header is no place for a warning line", () => {
    expect(headerCopyFor({ title: "修复图片加载 · Fix image loading", cwd: "/repo" }, connected).title).toBe("修复图片加载 · Fix image loading");
  });

  it("the header and the sidebar card show the same text for the same title", () => {
    for (const title of ["Fix image loading", "fix ‮gnp.exe", "tab\there", "a​b"]) {
      expect(headerCopyFor({ title, cwd: "/repo" }, connected).title).toBe(sanitizedTitle(title));
    }
  });

  it("a title that is blank once sanitized is no title: `New session`, exactly as the card reads", () => {
    expect(headerCopyFor({ title: "", cwd: "/repo" }, connected).title).toBe("New session");
    expect(headerCopyFor({ title: "   \t ", cwd: "/repo" }, connected).title).toBe("New session");
    expect(sanitizedTitle("   \t ")).toBeNull();
  });

  it("the subtitle is untouched by the title's sanitizing", () => {
    expect(headerCopyFor({ title: "fix ‮gnp.exe", cwd: "/Users/max/code/commander" }, connected).subtitle).toBe("commander · Connected");
  });
});

describe("menuItemsFor -- the ⋯ menu's rows, in on-screen (= keyboard) order", () => {
  it("lists View (Transcript, Trace), then Status, Keyboard shortcuts, Settings", () => {
    expect(menuItemsFor("transcript").map((item) => item.label)).toEqual(["Transcript", "Trace", "Status", "Keyboard shortcuts", "Settings"]);
  });

  it("the two views are menuitemradio rows, the three panel openers plain menuitem rows", () => {
    expect(menuItemsFor("transcript").map((item) => item.role)).toEqual([
      "menuitemradio",
      "menuitemradio",
      "menuitem",
      "menuitem",
      "menuitem",
    ]);
  });

  it("exactly the view on screen is checked; plain items carry no checked state at all (null, not false)", () => {
    expect(menuItemsFor("transcript").map((item) => item.checked)).toEqual([true, false, null, null, null]);
    expect(menuItemsFor("trace").map((item) => item.checked)).toEqual([false, true, null, null, null]);
  });

  it("the two views are one section (the labelled View group), the rest another (below the separator)", () => {
    expect(menuItemsFor("transcript").map((item) => item.section)).toEqual(["view", "view", "panels", "panels", "panels"]);
  });

  it("picking a view row names that view; the rest name the panel they open -- `Keyboard shortcuts` opens the existing `help` panel", () => {
    const items = menuItemsFor("transcript");
    expect(items.map((item) => item.action)).toEqual([
      { kind: "view", view: "transcript" },
      { kind: "view", view: "trace" },
      { kind: "panel", panel: "status" },
      { kind: "panel", panel: "help" },
      { kind: "panel", panel: "settings" },
    ]);
  });

  it("every row has its own stable id (the `data-menu-item` hook e2e helpers read)", () => {
    const ids = menuItemsFor("transcript").map((item) => item.id);
    expect(ids).toEqual(["view-transcript", "view-trace", "status", "shortcuts", "settings"]);
    expect(new Set(ids).size).toBe(ids.length);
  });
});

describe("nextMenuIndex -- the menu's keyboard model for movement", () => {
  const COUNT = 5;

  it("ArrowDown steps to the next row", () => {
    expect(nextMenuIndex(0, "ArrowDown", COUNT)).toBe(1);
    expect(nextMenuIndex(3, "ArrowDown", COUNT)).toBe(4);
  });

  it("ArrowDown wraps from the last row to the first", () => {
    expect(nextMenuIndex(4, "ArrowDown", COUNT)).toBe(0);
  });

  it("ArrowUp steps to the previous row", () => {
    expect(nextMenuIndex(4, "ArrowUp", COUNT)).toBe(3);
    expect(nextMenuIndex(1, "ArrowUp", COUNT)).toBe(0);
  });

  it("ArrowUp wraps from the first row to the last", () => {
    expect(nextMenuIndex(0, "ArrowUp", COUNT)).toBe(4);
  });

  it("Home jumps to the first row and End to the last, from anywhere", () => {
    for (const current of [0, 2, 4]) {
      expect(nextMenuIndex(current, "Home", COUNT)).toBe(0);
      expect(nextMenuIndex(current, "End", COUNT)).toBe(4);
    }
  });

  it("with focus on no row yet (-1), ArrowDown lands on the first row and ArrowUp on the last", () => {
    expect(nextMenuIndex(-1, "ArrowDown", COUNT)).toBe(0);
    expect(nextMenuIndex(-1, "ArrowUp", COUNT)).toBe(COUNT - 1);
  });

  it("walking ArrowDown the whole way round returns to where it started", () => {
    let index = 2;
    for (let step = 0; step < COUNT; step += 1) {
      const next = nextMenuIndex(index, "ArrowDown", COUNT);
      expect(next).not.toBeNull();
      index = next ?? index;
    }
    expect(index).toBe(2);
  });

  it("is null for every key it does not own -- Enter/Space activate natively, Escape/Tab are the menu's own dismissals, the rest fall through", () => {
    for (const key of ["Enter", " ", "Escape", "Tab", "ArrowLeft", "ArrowRight", "a", "PageDown"]) {
      expect(nextMenuIndex(1, key, COUNT)).toBeNull();
    }
  });

  it("is null for an empty menu, whatever the key", () => {
    expect(nextMenuIndex(0, "ArrowDown", 0)).toBeNull();
    expect(nextMenuIndex(0, "Home", 0)).toBeNull();
  });
});

describe("MENU_KEYDOWN_LISTENER_OPTIONS -- the Escape listener's phase, as data (ModelChip's ruling, ApprovalTakeover's F7 fix)", () => {
  it("is capture-phase: a bubble-phase listener would let App's own Escape handler close a panel too", () => {
    expect(MENU_KEYDOWN_LISTENER_OPTIONS).toEqual({ capture: true });
  });
});

// ---------------------------------------------------------------------------------------
// `Menu.tsx`'s markup, statically rendered. Focus and the document listeners are effects, which
// `renderToStaticMarkup` never runs -- this block pins the structure a screen reader and a
// Playwright locator read, and the model-to-markup mapping.
// ---------------------------------------------------------------------------------------

function renderMenu(overrides: Partial<MenuProps> = {}): string {
  return renderToStaticMarkup(
    createElement(Menu, {
      view: "transcript",
      anchorRef: { current: null },
      onSelectView: () => {},
      onOpenPanel: () => {},
      onClose: () => {},
      ...overrides,
    }),
  );
}

/** The opening tag of the row carrying `data-menu-item="<id>"`. */
function rowTag(markup: string, id: string): string {
  const match = new RegExp(`<button[^>]*data-menu-item="${id}"[^>]*>`).exec(markup);
  if (match === null) {
    throw new Error(`no row with data-menu-item="${id}" in: ${markup}`);
  }
  return match[0];
}

describe("Menu -- the popover's markup", () => {
  it("is a role=menu named `more`, anchored under the ⋯ button and right-aligned", () => {
    const markup = renderMenu();
    expect(markup).toContain('role="menu"');
    expect(markup).toContain('aria-label="more"');
    expect(markup).toContain("absolute");
    expect(markup).toContain("top-full");
    expect(markup).toContain("right-0");
  });

  it("carries the plan's popover styling: page surface, hairline, 10px radius, popover shadow, 208px floor", () => {
    const markup = renderMenu();
    for (const token of ["bg-surface-page", "border-rule", "rounded-[10px]", "shadow-popover", "min-w-[208px]"]) {
      expect(markup).toContain(token);
    }
  });

  it("is a window-drag carve-out (`no-drag`): it hangs off a drag-region strip", () => {
    expect(renderMenu()).toContain("no-drag");
  });

  it("draws the rows in model order: the View group's two radios, a separator, then the three plain items", () => {
    const markup = renderMenu();
    const positions = ["Transcript", "Trace", "Status", "Keyboard shortcuts", "Settings"].map((label) => markup.indexOf(`>${label}<`));
    expect(positions.every((position) => position >= 0)).toBe(true);
    expect([...positions].sort((a, b) => a - b)).toEqual(positions);
    // the separator sits between the radio group and `Status`
    const separator = markup.indexOf('role="separator"');
    expect(separator).toBeGreaterThan(positions[1] ?? Infinity);
    expect(separator).toBeLessThan(positions[2] ?? -Infinity);
  });

  it("labels the radio group `View` (a role=group named by a visible label)", () => {
    const markup = renderMenu();
    expect(markup).toContain('role="group"');
    expect(markup).toMatch(/role="group" aria-labelledby="([^"]+)"/);
    expect(markup).toContain(">View<");
  });

  it("the two views are menuitemradio rows, exactly one aria-checked=true; the other is false", () => {
    const markup = renderMenu({ view: "transcript" });
    expect(markup.match(/role="menuitemradio"/g)?.length).toBe(2);
    expect(rowTag(markup, "view-transcript")).toContain('aria-checked="true"');
    expect(rowTag(markup, "view-trace")).toContain('aria-checked="false"');
  });

  it("the check follows the view on screen", () => {
    const markup = renderMenu({ view: "trace" });
    expect(rowTag(markup, "view-transcript")).toContain('aria-checked="false"');
    expect(rowTag(markup, "view-trace")).toContain('aria-checked="true"');
  });

  it("draws the check icon on the selected row only", () => {
    expect(renderMenu({ view: "transcript" }).match(/lucide-check/g)?.length).toBe(1);
    // ...and it sits inside the selected row, not the other one
    const markup = renderMenu({ view: "trace" });
    const traceRow = markup.slice(markup.indexOf('data-menu-item="view-trace"'));
    expect(traceRow.indexOf("lucide-check")).toBeGreaterThan(-1);
    expect(traceRow.indexOf("lucide-check")).toBeLessThan(traceRow.indexOf('data-menu-item="status"'));
  });

  it("the three panel openers are plain menuitem rows with NO aria-checked", () => {
    const markup = renderMenu();
    expect(markup.match(/role="menuitem"/g)?.length).toBe(3);
    for (const id of ["status", "shortcuts", "settings"]) {
      expect(rowTag(markup, id)).toContain('role="menuitem"');
      expect(rowTag(markup, id)).not.toContain("aria-checked");
    }
  });

  it("every row is a <button type=button> kept out of the tab order (tabindex -1) -- Enter/Space activate natively, focus is managed by the menu", () => {
    const markup = renderMenu();
    for (const id of ["view-transcript", "view-trace", "status", "shortcuts", "settings"]) {
      const tag = rowTag(markup, id);
      expect(tag).toContain('type="button"');
      expect(tag).toContain('tabindex="-1"');
    }
  });

  it("rows carry the plan's row styling: 32px tall, 6px radius, 13px body ink, hover and focus fill", () => {
    const tag = rowTag(renderMenu(), "status");
    for (const token of ["h-8", "rounded-[6px]", "px-2.5", "text-[13px]", "text-body", "hover:bg-surface-selected", "focus-visible:bg-surface-selected", "outline-none"]) {
      expect(tag).toContain(token);
    }
  });
});

// ---------------------------------------------------------------------------------------
// The T1c brief (2026-10-06): the ⋯ menu gets "Fork session" -- the whole conversation, in a new
// session -- disabled while a turn runs.
// ---------------------------------------------------------------------------------------

describe("menuItemsFor with a session on screen -- the `Fork session` row", () => {
  const enabled = { enabled: true, tooltip: null };
  const waiting = { enabled: false, tooltip: "Wait for the turn to finish" };

  it("sits between the View group and the three panel openers", () => {
    expect(menuItemsFor("transcript", enabled).map((item) => item.label)).toEqual([
      "Transcript",
      "Trace",
      "Fork session",
      "Status",
      "Keyboard shortcuts",
      "Settings",
    ]);
    expect(menuItemsFor("transcript", enabled).map((item) => item.section)).toEqual(["view", "view", "session", "panels", "panels", "panels"]);
  });

  it("is a plain menuitem with its own stable id and an action that forks", () => {
    const row = menuItemsFor("transcript", enabled).find((item) => item.id === "fork");
    expect(row).toMatchObject({ id: "fork", role: "menuitem", checked: null, action: { kind: "fork" }, disabled: false, tooltip: null });
  });

  it("while a turn runs it is disabled and carries the tooltip -- every other row is untouched", () => {
    const items = menuItemsFor("transcript", waiting);
    expect(items.find((item) => item.id === "fork")).toMatchObject({ disabled: true, tooltip: "Wait for the turn to finish" });
    expect(items.filter((item) => item.id !== "fork").every((item) => !item.disabled && item.tooltip === null)).toBe(true);
  });

  it("with no session on screen (null, the default) there is no such row at all -- nothing to fork", () => {
    expect(menuItemsFor("transcript", null).some((item) => item.id === "fork")).toBe(false);
    expect(menuItemsFor("transcript").some((item) => item.id === "fork")).toBe(false);
  });

  it("the ids stay unique with the new row (the `data-menu-item` hook)", () => {
    const ids = menuItemsFor("transcript", enabled).map((item) => item.id);
    expect(ids).toEqual(["view-transcript", "view-trace", "fork", "status", "shortcuts", "settings"]);
    expect(new Set(ids).size).toBe(ids.length);
  });
});

describe("Menu -- the `Fork session` row's markup", () => {
  it("draws the row between two separators, with the View group above and the panel openers below", () => {
    const markup = renderMenu({ fork: { enabled: true, tooltip: null } });
    const fork = markup.indexOf('data-menu-item="fork"');
    const separators = [...markup.matchAll(/role="separator"/g)].map((match) => match.index ?? -1);
    expect(separators).toHaveLength(2);
    expect(fork).toBeGreaterThan(separators[0] ?? Infinity);
    expect(fork).toBeLessThan(separators[1] ?? -Infinity);
    expect(markup.indexOf('data-menu-item="view-trace"')).toBeLessThan(separators[0] ?? -Infinity);
    expect(markup.indexOf('data-menu-item="status"')).toBeGreaterThan(separators[1] ?? Infinity);
  });

  it("with no session there is no row and still exactly one separator, as before", () => {
    const markup = renderMenu();
    expect(markup).not.toContain('data-menu-item="fork"');
    expect(markup.match(/role="separator"/g)).toHaveLength(1);
  });

  it("an enabled row is an ordinary menuitem: no aria-disabled, no tooltip, body ink", () => {
    const tag = rowTag(renderMenu({ fork: { enabled: true, tooltip: null } }), "fork");
    expect(tag).toContain('role="menuitem"');
    expect(tag).not.toContain("aria-disabled");
    expect(tag).not.toContain("title=");
    expect(tag).toContain("text-body");
    expect(tag).toContain("hover:bg-surface-selected");
  });

  it("a disabled row says so to assistive tech (aria-disabled, not the disabled attribute) and says why on hover", () => {
    const tag = rowTag(renderMenu({ fork: { enabled: false, tooltip: "Wait for the turn to finish" } }), "fork");
    expect(tag).toContain('aria-disabled="true"');
    expect(tag).toContain('title="Wait for the turn to finish"');
    expect(tag).not.toMatch(/\sdisabled(=|\s|>)/);
    expect(tag).toContain("text-faint");
    expect(tag).not.toContain("hover:bg-surface-selected");
    expect(tag).toContain('tabindex="-1"');
  });
});
