// Fixing a 2026-09-03 regression (skills.md §10.2): `Composer.tsx`'s own `handleKeyDown` used
// to claim Enter unconditionally whenever the `/` menu was open with a selectable row, so a
// fully typed `/compact`/`/status`/`/help` plus Enter filled the composer with a PICK instead of
// ever submitting -- exactly the shape `compaction.spec.ts`/`sessions.spec.ts`/`coverage.spec.ts`
// broke on. `decideEnterAction` is the pure keyboard-policy function the fix extracts, tested
// with no DOM/renderer -- the same discipline `SkillMenu.test.ts` already applies to
// `buildSkillMenuEntries`/`fillTextFor` (`vitest.config.ts`'s `environment: "node"`, Global
// Constraint 13).
//
// The 2026-09-19 multi-image batch adds `AttachmentStrip`'s own markup coverage below, via
// `react-dom/server`'s `renderToStaticMarkup` -- a real renderer, but one that needs no DOM at
// all (it walks the element tree and produces an HTML string synchronously), so it runs cleanly
// under this file's own `environment: "node"` (Global Constraint 13 is about NOT needing jsdom/
// `@testing-library/react`, not about never rendering; `react-dom` is already a declared
// `WEB_EXTERNAL` dependency, `scripts/check_boundaries.py`'s own map). `AttachmentStrip` is
// exported from `Composer.tsx` for exactly this -- the same "pure decision in one file, its
// markup pinned directly in the OTHER file's test, with no need to thread all of `Composer`'s
// dozen-plus other props through" split `ui/heat.ts`'s `heatReading` takes from `HeatGauge`.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { AttachmentStripItem, AttachmentStripState } from "./attachment";
import { AttachmentStrip, composerPrimaryLabel, decideEnterAction } from "./Composer";
import type { ImageRenderContext } from "./Transcript";
import type { BlobHash } from "../wire/generated/BlobHash";

describe("composerPrimaryLabel -- the primary button's word, defect fix (coordinator's in-product review)", () => {
  it("reads 'Send' while idle", () => {
    expect(composerPrimaryLabel("idle")).toBe("Send");
  });

  it("reads 'Steer' while a turn is running -- the button still dispatches submit_turn either way, only the word changes", () => {
    expect(composerPrimaryLabel("running")).toBe("Steer");
  });
});

describe("decideEnterAction -- the `/` menu's Enter policy", () => {
  it("submits a fully typed line when the menu is closed, regardless of navigation", () => {
    expect(decideEnterAction({ menuOpen: false, userNavigated: false, draft: "/compact" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: false, userNavigated: true, draft: "/compact" })).toBe("submit");
  });

  it("submits a fully typed line when the menu is open but the human never navigated it -- the regression's own shape", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/compact" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/status" })).toBe("submit");
    expect(decideEnterAction({ menuOpen: true, userNavigated: false, draft: "/help" })).toBe("submit");
  });

  it("picks the highlighted row only when the menu is open AND the human explicitly navigated it", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "/co" })).toBe("pick");
  });

  it("never picks while the menu is closed, even if a stale `userNavigated` survived from a prior open menu", () => {
    expect(decideEnterAction({ menuOpen: false, userNavigated: true, draft: "" })).toBe("submit");
  });

  it("is indifferent to the draft's own text -- the decision is keyboard history, not content", () => {
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "" })).toBe("pick");
    expect(decideEnterAction({ menuOpen: true, userNavigated: true, draft: "/skill nope" })).toBe("pick");
  });
});

function hash(value: string): BlobHash {
  return value as BlobHash;
}

/** No `served` context ever needs a real object URL for this file's own markup assertions --
 * `served: true` with an empty map exercises the SAME "confirmed but not yet fetched" branch
 * every staged image starts in (the placeholder `data-chat-image="placeholder"` span), which is
 * enough to prove the chip count/order/remove-control wiring without needing `blobObjectUrls` at
 * all. */
const NO_OBJECT_URLS: ImageRenderContext = { served: true, getObjectUrl: () => undefined };

const UPLOADING_ITEM: AttachmentStripItem = { localId: 1, kind: "uploading", mime: "image/png", width: 4, height: 2 };
const STAGED_ITEM: AttachmentStripItem = { localId: 2, kind: "staged", image: { hash: hash("h1"), mime: "image/gif", width: 9, height: 9 } };

/** `createElement` (never JSX -- this file is `.ts`, not `.tsx`, so JSX syntax is not legal
 * here) plus `renderToStaticMarkup`, this file's own render-to-string pattern: `AttachmentStrip`
 * is a plain function component with no hooks, so invoking it through React's own element/render
 * pipeline (rather than calling it as a bare function) is what makes an "empty" `null` return
 * behave exactly as it would in the real app -- `renderToStaticMarkup` of a component that
 * renders `null` is a well-defined `""`, never a thrown error. */
function renderStrip(props: { readonly attachment: AttachmentStripState; readonly imageContext: ImageRenderContext; readonly onRemove: (localId: number) => void }): string {
  return renderToStaticMarkup(createElement(AttachmentStrip, props));
}

describe("AttachmentStrip -- the pre-send preview strip's markup (the 2026-09-19 multi-image batch)", () => {
  it("renders nothing at all for the empty state", () => {
    const markup = renderStrip({ attachment: { kind: "empty" }, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).toBe("");
  });

  it("renders data-attachment-strip/data-attachment-state on the outer element, one value each for the strip as a whole", () => {
    const attachment: AttachmentStripState = { kind: "staged", items: [STAGED_ITEM] };
    const markup = renderStrip({ attachment, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).toContain('data-attachment-strip="true"');
    expect(markup).toContain('data-attachment-state="staged"');
  });

  it("renders THREE thumbnails for three staged items, each carrying its own data-attachment-remove localId", () => {
    const items: AttachmentStripItem[] = [
      { localId: 10, kind: "staged", image: { hash: hash("a"), mime: "image/png", width: 1, height: 1 } },
      { localId: 11, kind: "staged", image: { hash: hash("b"), mime: "image/png", width: 2, height: 2 } },
      { localId: 12, kind: "staged", image: { hash: hash("c"), mime: "image/png", width: 3, height: 3 } },
    ];
    const markup = renderStrip({ attachment: { kind: "staged", items }, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup.match(/data-attachment-remove="\d+"/g) ?? []).toEqual(['data-attachment-remove="10"', 'data-attachment-remove="11"', 'data-attachment-remove="12"']);
    expect(markup.match(/data-chat-image="placeholder"/g) ?? []).toHaveLength(3);
  });

  it("the overall data-attachment-state reads 'uploading' even when only ONE of several items still is -- the rest still get their own real markup", () => {
    const attachment: AttachmentStripState = { kind: "uploading", items: [STAGED_ITEM, UPLOADING_ITEM] };
    const markup = renderStrip({ attachment, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).toContain('data-attachment-state="uploading"');
    expect(markup).toContain("uploading…"); // the one still-uploading chip's own placeholder text.
    expect(markup).toContain("image/gif"); // the OTHER (staged) chip's own caption still renders.
    expect(markup.match(/data-attachment-remove="\d+"/g) ?? []).toHaveLength(2); // both removable.
  });

  it("an uploading-only strip renders no img/placeholder markup, only the pulsing swatch and caption", () => {
    const attachment: AttachmentStripState = { kind: "uploading", items: [UPLOADING_ITEM] };
    const markup = renderStrip({ attachment, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).not.toContain("data-chat-image");
    expect(markup).toContain("4×2 image/png");
  });

  it('a served, resolved thumbnail renders a real <img data-chat-image="served">, not the placeholder', () => {
    const served: ImageRenderContext = { served: true, getObjectUrl: () => "blob:fake-1" };
    const attachment: AttachmentStripState = { kind: "staged", items: [STAGED_ITEM] };
    const markup = renderStrip({ attachment, imageContext: served, onRemove: () => {} });
    expect(markup).toContain('data-chat-image="served"');
    expect(markup).toContain('src="blob:fake-1"');
    expect(markup).not.toContain('data-chat-image="placeholder"');
  });
});
