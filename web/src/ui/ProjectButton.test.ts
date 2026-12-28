// The project button (`ui/ProjectButton.tsx`) at layer 1: no DOM, so the markup is read with
// `renderToStaticMarkup` (each `useState` at its initial value -- the popover closed, which is the
// state a page loads in) and the click is pinned through `activateProjectButton`, the pure half of
// the `onClick`. What a real click, a real Escape and a real click outside do is the browser's to
// show; nothing here pretends otherwise.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { ProjectButton, activateProjectButton } from "./ProjectButton";
import type { ProjectButtonProps } from "./ProjectButton";
import { Sidebar } from "./Sidebar";
import type { SidebarProps } from "./Sidebar";

const PATH = "/Users/max/code/hephaestus";

function buttonProps(overrides: Partial<ProjectButtonProps> = {}): ProjectButtonProps {
  return { workspace: PATH, menuOffered: false, onRequestMenu: () => {}, ...overrides };
}

function buttonMarkup(overrides: Partial<ProjectButtonProps> = {}): string {
  return renderToStaticMarkup(createElement(ProjectButton, buttonProps(overrides)));
}

/** The value of attribute `name` on the first tag that carries it, or `null`. */
function attribute(markup: string, name: string): string | null {
  const match = new RegExp(`\\s${name}="([^"]*)"`).exec(markup);
  return match === null ? null : (match[1] ?? null);
}

describe("ProjectButton -- what it draws", () => {
  it("draws nothing while there is no project to name: null, or an empty path", () => {
    expect(buttonMarkup({ workspace: null })).toBe("");
    expect(buttonMarkup({ workspace: "" })).toBe("");
  });

  it("is one button with the hooks the sidebar and the tests read", () => {
    const markup = buttonMarkup();
    expect(markup.match(/<button[\s>]/g)).toHaveLength(1);
    expect(markup).toContain("data-project-button");
    expect(markup).toContain('type="button"');
    expect(attribute(markup, "aria-label")).toBe("switch project");
  });

  it("shows the folder's name, truncated, and the whole path as the tooltip", () => {
    const markup = buttonMarkup();
    expect(markup).toMatch(/<span class="[^"]*\btruncate\b[^"]*">hephaestus<\/span>/);
    expect(attribute(markup, "title")).toBe(PATH);
    // The path itself is only the tooltip: the visible text is the last segment.
    expect(markup).not.toMatch(/>\/Users\/max\/code\/hephaestus</);
  });

  it("names the root path as itself, and ignores a trailing slash", () => {
    expect(buttonMarkup({ workspace: "/" })).toMatch(/\btruncate\b[^"]*">\/<\/span>/);
    expect(buttonMarkup({ workspace: "/Users/max/code/" })).toMatch(/\btruncate\b[^"]*">code<\/span>/);
  });

  it("draws a folder icon and a chevron, both decorative", () => {
    // Counted, not named: which glyphs they are is `ui/icons.ts`'s to swap.
    const markup = buttonMarkup();
    expect(markup.match(/<svg[\s>]/g)).toHaveLength(2);
    expect(markup.match(/aria-hidden="true"/g)).toHaveLength(2);
  });

  it("is a full-width 40px row in the search field's gutter, with the selected fill on hover", () => {
    const markup = buttonMarkup();
    expect(markup).toContain("mx-3");
    expect(markup).toContain("h-10");
    expect(markup).toContain("w-full");
    expect(markup).toContain("rounded-control");
    expect(markup).toContain("text-[14px]");
    expect(markup).toContain("hover:bg-surface-selected");
  });

  it("starts with the popover closed, in both modes", () => {
    for (const menuOffered of [false, true]) {
      const markup = buttonMarkup({ menuOffered });
      expect(markup).not.toContain("data-project-popover");
      expect(markup).not.toContain('role="dialog"');
      expect(markup).not.toContain("hephaestus gui");
    }
  });

  it("says what it opens: a dialog for the popover, a menu for the native menu", () => {
    const popover = buttonMarkup({ menuOffered: false });
    expect(attribute(popover, "aria-haspopup")).toBe("dialog");
    expect(attribute(popover, "aria-expanded")).toBe("false");

    const native = buttonMarkup({ menuOffered: true });
    expect(attribute(native, "aria-haspopup")).toBe("menu");
    // The page cannot see a native menu, so it does not claim to know whether one is open.
    expect(native).not.toContain("aria-expanded");
  });

  it("escapes a path that looks like markup", () => {
    const markup = buttonMarkup({ workspace: '/tmp/<script>"x"' });
    expect(markup).not.toContain("<script>");
    expect(attribute(markup, "title")).toBe("/tmp/&lt;script&gt;&quot;x&quot;");
  });

  // The e2e suite matches accessible names by case-insensitive SUBSTRING -- `new session`,
  // `/stop/i`, `status`, `close status`, `close shortcuts`, and an `exact: false` "session" would be
  // next. A second button whose name contains any of those words is a strict-mode failure in a spec
  // that never heard of this button.
  it("has an accessible name none of the e2e suite's name matches can hit", () => {
    const label = attribute(buttonMarkup(), "aria-label") ?? "";
    for (const word of ["session", "stop", "status", "close", "new"]) {
      expect(label.toLowerCase()).not.toContain(word);
    }
  });
});

describe("activateProjectButton -- what one click does", () => {
  const rect = { left: 10.4, bottom: 72.6 };

  it("with the native menu offered, asks for it at the button's bottom-left corner and nothing else", () => {
    const onRequestMenu = vi.fn();
    const togglePopover = vi.fn();

    activateProjectButton(true, rect, onRequestMenu, togglePopover);

    expect(onRequestMenu).toHaveBeenCalledTimes(1);
    // The raw rectangle: rounding and clamping are the request's own job (`runtime/projectMenu.ts`).
    expect(onRequestMenu).toHaveBeenCalledWith({ x: 10.4, y: 72.6 });
    expect(togglePopover).not.toHaveBeenCalled();
  });

  it("without it, toggles the popover and never asks the host for anything", () => {
    const onRequestMenu = vi.fn();
    const togglePopover = vi.fn();

    activateProjectButton(false, rect, onRequestMenu, togglePopover);

    expect(togglePopover).toHaveBeenCalledTimes(1);
    expect(onRequestMenu).not.toHaveBeenCalled();
  });

  it("passes no path to the host: the request carries a point and only a point", () => {
    const onRequestMenu = vi.fn();

    activateProjectButton(true, rect, onRequestMenu, () => {});

    const [point] = onRequestMenu.mock.calls[0] as [Record<string, unknown>];
    expect(Object.keys(point).sort()).toEqual(["x", "y"]);
  });
});

// The sidebar is where the button lives: between the top strip and the search field, outside every
// list, and only once there is a project to name.
describe("Sidebar -- the project button's place", () => {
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
  function sidebarMarkup(overrides: Partial<SidebarProps> = {}): string {
    return renderToStaticMarkup(createElement(Sidebar, sidebarProps(overrides)));
  }

  it("draws no button without a workspace -- absent, null or empty", () => {
    expect(sidebarMarkup()).not.toContain("data-project-button");
    expect(sidebarMarkup({ workspace: null })).not.toContain("data-project-button");
    expect(sidebarMarkup({ workspace: "" })).not.toContain("data-project-button");
  });

  it("puts New session in the window toolbar, then the project and search field", () => {
    const markup = sidebarMarkup({ workspace: PATH });
    const newSession = markup.indexOf('aria-label="new session"');
    const project = markup.indexOf("data-project-button");
    const search = markup.indexOf('aria-label="search sessions"');
    expect(newSession).toBeGreaterThan(-1);
    expect(project).toBeGreaterThan(newSession);
    expect(search).toBeGreaterThan(project);
  });

  it("draws exactly one project button, and adds no list item and no second 'new session'", () => {
    const markup = sidebarMarkup({ workspace: PATH });
    expect(markup.match(/data-project-button/g)).toHaveLength(1);
    expect(markup.match(/<li[\s>]/g)).toBeNull();
    expect(markup.match(/aria-label="new session"/g)).toHaveLength(1);
  });

  it("without a handler, the native menu is not offered: the popover mode is what the button has", () => {
    const markup = sidebarMarkup({ workspace: PATH, projectMenuOffered: true });
    expect(attribute(markup.slice(markup.indexOf("data-project-button")), "aria-haspopup")).toBe("dialog");
  });

  it("offers the native menu only when it is offered AND there is a handler to ask", () => {
    const withHandler = sidebarMarkup({ workspace: PATH, projectMenuOffered: true, onRequestProjectMenu: () => {} });
    expect(attribute(withHandler.slice(withHandler.indexOf("data-project-button")), "aria-haspopup")).toBe("menu");

    const notOffered = sidebarMarkup({ workspace: PATH, projectMenuOffered: false, onRequestProjectMenu: () => {} });
    expect(attribute(notOffered.slice(notOffered.indexOf("data-project-button")), "aria-haspopup")).toBe("dialog");
  });
});
