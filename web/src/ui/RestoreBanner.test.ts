// `RestoreBanner.tsx` (the T1c brief, 2026-10-06), statically rendered with `react-dom/server`'s
// `renderToStaticMarkup` (Global Constraint 13, no DOM): the banner in each of its states -- restored,
// undone, busy, refused, with a long list -- and the hooks the e2e suite reads. The model it draws
// (`restoreBannerFor`: the sentences, the toggling, the 20-path cut) is `rewindModel.test.ts`'s; the
// open/closed list is `useState`, out of reach of a string renderer, so the list is rendered through
// the pure card with `expanded` given.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { RestoreMemory } from "../runtime/store";
import type { FileChange } from "../wire/generated/FileChange";
import type { SessionId } from "../wire/generated/SessionId";
import { RestoreBanner, RestoreBannerCard } from "./RestoreBanner";
import type { RestoreBannerCardProps } from "./RestoreBanner";
import { restoreBannerFor } from "./rewindModel";

function change(path: string): FileChange {
  return { path, previous_path: null, status: "modified", added: 1, removed: 0 };
}

function memory(paths: readonly string[], overrides: Partial<RestoreMemory> = {}, omitted = 0): RestoreMemory {
  return {
    fork: "s2" as SessionId,
    restore: { session: "s1" as SessionId, label: "L1", files: paths.map(change), truncated: omitted > 0, omitted_files: omitted },
    undone: false,
    error: null,
    ...overrides,
  };
}

function card(mem: RestoreMemory, overrides: Partial<RestoreBannerCardProps> = {}): string {
  return renderToStaticMarkup(
    createElement(RestoreBannerCard, {
      view: restoreBannerFor(mem),
      busy: false,
      expanded: false,
      onToggle: () => {},
      onAction: () => {},
      onDismiss: () => {},
      ...overrides,
    }),
  );
}

function buttonTag(html: string, attribute: string): string {
  const match = new RegExp(`<button[^>]*${attribute}[^>]*>`).exec(html);
  if (match === null) {
    throw new Error(`no button with ${attribute} in: ${html}`);
  }
  return match[0];
}

describe("RestoreBannerCard -- the restored state", () => {
  const html = card(memory(["src/a.ts", "src/b.ts"]));

  it("says how many files went back, in a polite status region", () => {
    expect(html).toContain('role="status"');
    expect(html).toContain('data-testid="restore-sentence"');
    expect(html).toContain(">2 files restored to how they were before this message.</p>");
    expect(html).toContain('data-restore-state="restored"');
  });

  it("offers Undo, and a dismiss button named for what it does", () => {
    expect(html).toContain('data-restore-action="undo"');
    expect(html).toContain(">Undo</button>");
    expect(html).not.toContain(">Redo</button>");
    expect(html).toContain('aria-label="dismiss restore notice"');
  });

  it("is a neutral card: the hairline and the field surface, not a failure tint", () => {
    expect(html).toContain("border-rule");
    expect(html).toContain("bg-surface-field");
    expect(html).not.toContain("bg-tint-bad");
    expect(html).not.toContain('role="alert"');
  });

  it("lines up with the composer under it: the composer's own outer wrapper classes", () => {
    for (const token of ["mx-auto", "w-full", "max-w-[800px]", "px-[26px]"]) {
      expect(html).toContain(token);
    }
  });

  it("the file list is a disclosure, closed to begin with: a toggle that says so, and no list", () => {
    expect(html).toContain('data-restore-toggle="collapsed"');
    expect(html).toContain('aria-expanded="false"');
    expect(html).toContain(">Show files</button>");
    expect(html).not.toContain('data-testid="restore-files"');
  });
});

describe("RestoreBannerCard -- the undone state", () => {
  const html = card(memory(["src/a.ts"], { undone: true }));

  it("says `Undone: N files put back.` and offers Redo", () => {
    expect(html).toContain(">Undone: 1 file put back.</p>");
    expect(html).toContain('data-restore-state="undone"');
    expect(html).toContain('data-restore-action="redo"');
    expect(html).toContain(">Redo</button>");
    expect(html).not.toContain('data-restore-action="undo"');
  });
});

describe("RestoreBannerCard -- the list", () => {
  it("an open list shows each path in the daemon's order, in monospace", () => {
    const html = card(memory(["b.ts", "a.ts"]), { expanded: true });
    expect(html).toContain('data-restore-toggle="expanded"');
    expect(html).toContain('aria-expanded="true"');
    expect(html).toContain(">Hide files</button>");
    expect(html).toContain('data-testid="restore-files"');
    expect(html.indexOf(">b.ts</li>")).toBeGreaterThan(-1);
    expect(html.indexOf(">a.ts</li>")).toBeGreaterThan(html.indexOf(">b.ts</li>"));
    expect(html).toContain("font-mono");
    expect(html).not.toContain('data-testid="restore-more"');
  });

  it("the toggle controls the list it names", () => {
    const html = card(memory(["a.ts"]), { expanded: true });
    const controls = /aria-controls="([^"]+)"/.exec(html)?.[1];
    expect(controls).toBeDefined();
    expect(html).toContain(`id="${controls}"`);
  });

  it("thirty files list twenty and then `+10 more`", () => {
    const paths = Array.from({ length: 30 }, (_, i) => `f${i}.ts`);
    const html = card(memory(paths), { expanded: true });
    expect(html.match(/<li/g)).toHaveLength(21);
    expect(html).toContain(">f19.ts</li>");
    expect(html).not.toContain(">f20.ts</li>");
    expect(html).toContain('data-testid="restore-more"');
    expect(html).toContain(">+10 more</li>");
  });

  it("files the daemon could not carry are `more` too", () => {
    const paths = Array.from({ length: 20 }, (_, i) => `f${i}.ts`);
    expect(card(memory(paths, {}, 35), { expanded: true })).toContain(">+35 more</li>");
  });

  it("a list that could not be computed has no toggle at all: nothing to disclose", () => {
    const html = card(memory([], {}, 0), { expanded: true });
    expect(html).not.toContain("data-restore-toggle");
    expect(html).not.toContain('data-testid="restore-files"');
    const unknown = card({ ...memory([]), restore: { session: "s1" as SessionId, label: "L1", files: [], truncated: true, omitted_files: 0 } });
    expect(unknown).toContain(">Files restored to how they were before this message.</p>");
    expect(unknown).not.toContain("data-restore-toggle");
  });

  it("paths are drawn sanitized", () => {
    expect(card(memory(["evil‮gnp.exe"]), { expanded: true })).toContain(">evil⟨U+202E⟩gnp.exe</li>");
  });
});

describe("RestoreBannerCard -- busy and refused", () => {
  it("the Undo button is disabled while the request is out, and enabled otherwise", () => {
    expect(buttonTag(card(memory(["a.ts"]), { busy: true }), "data-restore-action")).toMatch(/\sdisabled(=|\s|>)/);
    expect(buttonTag(card(memory(["a.ts"])), "data-restore-action")).not.toMatch(/\sdisabled(=|\s|>)/);
  });

  it("a refusal is a role=alert line inside the card, sanitized, and the card keeps its button", () => {
    const html = card(memory(["a.ts"], { error: "Another session is still working. Wait for it to finish, then try again." }));
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-testid="restore-error"');
    expect(html).toContain(">Another session is still working. Wait for it to finish, then try again.</p>");
    expect(html).toContain('data-restore-action="undo"');
    expect(card(memory(["a.ts"], { error: "bad ‮x" }))).toContain("bad ⟨U+202E⟩x");
  });
});

describe("RestoreBanner -- the stateful wrapper", () => {
  it("renders the restore it was given, closed", () => {
    const html = renderToStaticMarkup(createElement(RestoreBanner, { memory: memory(["a.ts"]), busy: false, onAction: () => {}, onDismiss: () => {} }));
    expect(html).toContain("1 file restored to how it was before this message.");
    expect(html).toContain('data-restore-toggle="collapsed"');
  });
});
