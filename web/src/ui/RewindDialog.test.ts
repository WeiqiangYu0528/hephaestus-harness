// `RewindDialog.tsx` (the T1c brief, 2026-10-06), statically rendered with `react-dom/server`'s
// `renderToStaticMarkup` (Global Constraint 13, no DOM): the dialog's words, the one extra line, the
// error note, and the buttons' names, order, styles and disabled states in each state. Escape, the
// focus trap and the scrim's click are effects and handlers out of reach of a string renderer, and
// Playwright's job (`web/tests/e2e/fork-rewind.spec.ts`).
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { RewindDialogView } from "./RewindDialog";
import type { RewindDialogViewProps } from "./RewindDialog";
import { REWIND_BODY, REWIND_TITLE } from "./rewindModel";

function markup(overrides: Partial<RewindDialogViewProps> = {}): string {
  return renderToStaticMarkup(
    createElement(RewindDialogView, { scopeLine: null, error: null, running: false, onRewind: () => {}, onCancel: () => {}, ...overrides }),
  );
}

/** The opening tag of the `<button>` whose text is `label`. */
function buttonTag(html: string, label: string): string {
  const match = new RegExp(`<button[^>]*>(?=${label}</button>)`).exec(html);
  if (match === null) {
    throw new Error(`no button labelled "${label}" in: ${html}`);
  }
  return match[0];
}

describe("RewindDialogView -- what it says", () => {
  it("is a modal dialog named by its title, described by its body", () => {
    const html = markup();
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('data-testid="rewind-dialog"');
    const labelledBy = /aria-labelledby="([^"]+)"/.exec(html)?.[1];
    const describedBy = /aria-describedby="([^"]+)"/.exec(html)?.[1];
    expect(html).toContain(`id="${labelledBy}"`);
    expect(html).toContain(`id="${describedBy}"`);
    expect(html).toContain(`id="${labelledBy}" class="text-[13px] font-semibold text-strong">Rewind to this message?</h2>`);
  });

  it("the title and the body are the brief's words exactly", () => {
    // The string renderer escapes the apostrophe as an entity; a browser shows the brief's own
    // straight one, which is what this compares.
    const html = markup().replaceAll("&#x27;", "'");
    expect(html).toContain(`>${REWIND_TITLE}</h2>`);
    expect(html).toContain(`>${REWIND_BODY}</p>`);
    expect(html).toContain("the agent's edits, command side effects and your own edits");
    expect(html).toContain("Files ignored by .gitignore are left alone.");
    expect(html).toContain("The current state is saved first, so you can undo.");
    expect(html).toContain("You continue in a new session; this one stays in the sidebar.");
  });

  it("with no scope line there is no extra paragraph", () => {
    expect(markup()).not.toContain("rewind-scope");
  });

  it("a scope line is its own paragraph after the body", () => {
    const html = markup({ scopeLine: "This covers the whole repository at /work/repo, not only this folder." });
    expect(html).toContain('data-testid="rewind-scope"');
    expect(html).toContain(">This covers the whole repository at /work/repo, not only this folder.</p>");
    expect(html.indexOf("rewind-scope")).toBeGreaterThan(html.indexOf("rewind-body"));
  });

  it("an error is a role=alert note in body ink on the bad tint, sanitized; with none there is no alert", () => {
    expect(markup()).not.toContain('role="alert"');
    const html = markup({ error: "Another session is still working. Wait for it to finish, then try again." });
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-testid="rewind-error"');
    expect(html).toContain("bg-tint-bad");
    expect(html).toContain("text-body");
    expect(html).toContain(">Another session is still working. Wait for it to finish, then try again.</p>");
    expect(markup({ error: "bad ‮gnp.exe" })).toContain("bad ⟨U+202E⟩gnp.exe");
  });
});

describe("RewindDialogView -- the buttons", () => {
  it("are Cancel then Rewind, the two and only two", () => {
    const html = markup();
    expect(html.match(/<button/g)).toHaveLength(2);
    expect(html.indexOf(">Cancel</button>")).toBeGreaterThan(-1);
    expect(html.indexOf(">Rewind</button>")).toBeGreaterThan(html.indexOf(">Cancel</button>"));
  });

  it("Rewind is the danger button: a filled --danger with white ink; Cancel is the quiet one", () => {
    const html = markup();
    const rewind = buttonTag(html, "Rewind");
    expect(rewind).toContain("bg-danger");
    expect(rewind).toContain("text-on-accent");
    const cancel = buttonTag(html, "Cancel");
    expect(cancel).not.toContain("bg-danger");
    expect(cancel).toContain("border-rule-strong");
    // never the Stop control's colour
    expect(html).not.toContain("bg-stop");
  });

  it("both are enabled while idle", () => {
    const html = markup();
    expect(buttonTag(html, "Rewind")).not.toMatch(/\sdisabled(=|\s|>)/);
    expect(buttonTag(html, "Cancel")).not.toMatch(/\sdisabled(=|\s|>)/);
  });

  it("both are disabled while the request runs", () => {
    const html = markup({ running: true });
    expect(buttonTag(html, "Rewind")).toMatch(/\sdisabled(=|\s|>)/);
    expect(buttonTag(html, "Cancel")).toMatch(/\sdisabled(=|\s|>)/);
  });

  it("an error leaves both enabled again: the dialog stays open for another try or a cancel", () => {
    const html = markup({ error: "x", running: false });
    expect(buttonTag(html, "Rewind")).not.toMatch(/\sdisabled(=|\s|>)/);
    expect(buttonTag(html, "Cancel")).not.toMatch(/\sdisabled(=|\s|>)/);
  });
});

describe("RewindDialogView -- the overlay", () => {
  it("is a window-covering modal above the sheets (z-50 over their z-40), with a window-drag carve-out", () => {
    const html = markup();
    for (const token of ["fixed", "inset-0", "z-50", "no-drag"]) {
      expect(html).toContain(token);
    }
  });

  it("the scrim is decorative and mixed from the page-surface token, not a raw colour", () => {
    const html = markup();
    expect(html).toContain('aria-hidden="true"');
    expect(html).toContain("color-mix(in_srgb,var(--surface-page)_70%,transparent)");
    expect(html).not.toMatch(/#[0-9a-fA-F]{3,6}\b/);
  });
});
