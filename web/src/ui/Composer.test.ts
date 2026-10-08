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
// dozen-plus other props through" split `ui/heat.ts`'s `heatReading` takes from `ContextRing`.
//
// The macOS-native restyle (docs/plans/ui-mac-native-plan.md T6) extends the same pattern to the
// whole composer: `Composer` itself, `ContextRing` and `StopButton` are rendered statically here
// and the hooks other code reads are pinned -- the accessible names the e2e suite and Electron
// look controls up by (`composer`, `message`, `attach image`, `send message`, `stop`,
// `remove attached image`), the `data-*` attributes (`data-heat-gauge`, `data-heat-state`,
// `data-attach-image`, `data-attachment-*`, `data-drop-active`'s home), and the bottom row's
// order. A static render runs no effects and holds the initial state (an empty draft, every menu
// closed), so what it can show is exactly the idle and running shapes; the Steer button, which
// needs a typed draft, is `composerActionsFor`'s pure matrix instead.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { turnRunningPlaceholder } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { AttachmentStripItem, AttachmentStripState } from "./attachment";
import {
  AttachmentStrip,
  Composer,
  ContextRing,
  DraftComposer,
  IDLE_PLACEHOLDER,
  STEER_BUTTON_TITLE,
  composerActionsFor,
  composerPrimaryLabel,
  createDraftStore,
  decideEnterAction,
  isFileDrop,
  placeholderFor,
} from "./Composer";
import type { ComposerHeat, ComposerProps, DraftComposerProps } from "./Composer";
import type { HeatReading } from "./heat";
import { heatReading } from "./heat";
import { RING_RADIUS, dashFor, dashedTrackFor } from "./ring";
import { StopButton } from "./StopButton";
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

describe("isFileDrop -- only a file drag is intercepted, a text drag falls through to the textarea", () => {
  it("is true when the drag carries files", () => {
    expect(isFileDrop(["Files"])).toBe(true);
    expect(isFileDrop(["text/plain", "Files"])).toBe(true);
  });

  it("is false for a text-only drag", () => {
    expect(isFileDrop(["text/plain"])).toBe(false);
    expect(isFileDrop([])).toBe(false);
  });
});

describe("placeholderFor -- the idle sentence, and the running one that says typing steers", () => {
  it("idle: 'Ask the agent to build, fix, or explain…'", () => {
    expect(IDLE_PLACEHOLDER).toBe("Ask the agent to build, fix, or explain…");
    expect(placeholderFor(false)).toBe(IDLE_PLACEHOLDER);
  });

  it("running: exactly `turnRunningPlaceholder`'s own output (`runtime/steering.ts` owns and tests that wording)", () => {
    expect(placeholderFor(true)).toBe(turnRunningPlaceholder());
  });

  it("running: 'Steer the agent while it works…' -- typing mid-turn steers it, as the Steer button says", () => {
    expect(placeholderFor(true)).toBe("Steer the agent while it works…");
    expect(composerPrimaryLabel("running")).toBe("Steer");
  });

  it("running: not the stale rule sentence, and no 'running since' clock time", () => {
    expect(placeholderFor(true)).not.toContain("one turn at a time");
    expect(placeholderFor(true)).not.toContain("(v1)");
    expect(placeholderFor(true)).not.toContain("running since");
  });
});

describe("composerActionsFor -- which of Send / Steer / Stop exist, and in what state", () => {
  it("idle with nothing typed: a DISABLED Send, no Stop", () => {
    expect(composerActionsFor({ running: false, canStop: false, draftEmpty: true })).toEqual({
      primary: { kind: "send", enabled: false, title: "Send" },
      stop: false,
    });
  });

  it("idle with a draft: an enabled Send", () => {
    expect(composerActionsFor({ running: false, canStop: false, draftEmpty: false }).primary).toEqual({ kind: "send", enabled: true, title: "Send" });
  });

  it("running with a draft: the same round button, now Steer, titled 'Steer the running turn'", () => {
    expect(STEER_BUTTON_TITLE).toBe("Steer the running turn");
    expect(composerActionsFor({ running: true, canStop: true, draftEmpty: false }).primary).toEqual({
      kind: "steer",
      enabled: true,
      title: "Steer the running turn",
    });
  });

  it("running with an empty draft: no Send/Steer button at all -- only Stop means anything then", () => {
    expect(composerActionsFor({ running: true, canStop: true, draftEmpty: true })).toEqual({ primary: null, stop: true });
  });

  it("Stop follows `canStop` alone, so Stop and Steer can show TOGETHER", () => {
    const both = composerActionsFor({ running: true, canStop: true, draftEmpty: false });
    expect(both.primary?.kind).toBe("steer");
    expect(both.stop).toBe(true);
  });

  it("running with Steering unserved: no Stop (canStop is false), but a draft can still be sent as a queued line", () => {
    expect(composerActionsFor({ running: true, canStop: false, draftEmpty: false })).toEqual({
      primary: { kind: "steer", enabled: true, title: "Steer the running turn" },
      stop: false,
    });
    expect(composerActionsFor({ running: true, canStop: false, draftEmpty: true })).toEqual({ primary: null, stop: false });
  });

  it("the Send word is `composerPrimaryLabel`'s own, not a second copy", () => {
    expect(composerActionsFor({ running: false, canStop: false, draftEmpty: false }).primary?.title).toBe(composerPrimaryLabel("idle"));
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
    expect(markup).toContain("animate-pulse");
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

describe("AttachmentStrip -- the macOS-native tile look (ui-mac-native-plan.md T6)", () => {
  const staged: AttachmentStripState = { kind: "staged", items: [STAGED_ITEM] };

  it("sits at the top of the card with `px-3 pt-3` and wraps its tiles", () => {
    const markup = renderStrip({ attachment: staged, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).toMatch(/<div[^>]*data-attachment-strip[^>]*class="[^"]*px-3 pt-3/);
    expect(markup).toContain("flex-wrap");
  });

  it("draws 48px tiles with an 8px radius, for the placeholder, the uploading swatch and a served thumbnail alike", () => {
    const placeholder = renderStrip({ attachment: staged, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    const uploading = renderStrip({ attachment: { kind: "uploading", items: [UPLOADING_ITEM] }, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    const served = renderStrip({ attachment: staged, imageContext: { served: true, getObjectUrl: () => "blob:x" }, onRemove: () => {} });
    for (const markup of [placeholder, uploading, served]) {
      expect(markup).toContain("h-12 w-12");
      expect(markup).toContain("rounded-[8px]");
    }
  });

  it("each tile carries the remove control under its established name, as a round button hanging off the corner", () => {
    const markup = renderStrip({ attachment: staged, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(markup).toMatch(/<button[^>]*data-attachment-remove="2"[^>]*aria-label="remove attached image"/);
    expect(markup).toContain('title="remove attached image"');
    expect(markup).toContain("rounded-full");
    expect(markup).toContain("absolute");
  });

  it("keeps the caption available to a screen reader (visually hidden) on the tiles that have no alt text of their own", () => {
    const placeholder = renderStrip({ attachment: staged, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(placeholder).toMatch(/<span class="sr-only">9×9 · image\/gif<\/span>/);
    const uploading = renderStrip({ attachment: { kind: "uploading", items: [UPLOADING_ITEM] }, imageContext: NO_OBJECT_URLS, onRemove: () => {} });
    expect(uploading).toMatch(/<span class="sr-only">uploading… 4×2 image\/png<\/span>/);
  });

  it("a served thumbnail is named by its alt text, so it prints no second caption", () => {
    const markup = renderStrip({ attachment: staged, imageContext: { served: true, getObjectUrl: () => "blob:x" }, onRemove: () => {} });
    expect(markup).toContain('alt="image/gif image, 9x9"');
    expect(markup).not.toContain("sr-only");
  });
});

// ---------------------------------------------------------------------------------------------
// ContextRing -- the ring's markup (its decisions are `ring.test.ts`'s)
// ---------------------------------------------------------------------------------------------

function renderRing(reading: HeatReading, readout: string | null = null): string {
  return renderToStaticMarkup(createElement(ContextRing, { reading, readout }));
}

const READING = {
  unknownNoWindow: heatReading({ bodyTokens: 5, bodyBudget: null, justCompacted: false }),
  unknownNoUsage: heatReading({ bodyTokens: null, bodyBudget: 100, justCompacted: false }),
  empty: heatReading({ bodyTokens: 0, bodyBudget: 100, justCompacted: false }),
  cold: heatReading({ bodyTokens: 30, bodyBudget: 100, justCompacted: false }),
  warm: heatReading({ bodyTokens: 62, bodyBudget: 100, justCompacted: false }),
  hot: heatReading({ bodyTokens: 90, bodyBudget: 100, justCompacted: false }),
  quenched: heatReading({ bodyTokens: 40, bodyBudget: 100, justCompacted: true }),
} as const;

describe("ContextRing -- the hooks compaction.spec.ts reads, on the ring's ROOT", () => {
  it("carries data-heat-gauge and data-heat-state with heat.ts's own state names, for all five states", () => {
    const expected = [
      [READING.unknownNoWindow, "unknown"],
      [READING.unknownNoUsage, "unknown"],
      [READING.cold, "cold"],
      [READING.warm, "warm"],
      [READING.hot, "hot"],
      [READING.quenched, "quenched"],
    ] as const;
    for (const [reading, state] of expected) {
      const markup = renderRing(reading);
      expect(markup).toMatch(new RegExp(`^<span data-heat-gauge="true" data-heat-state="${state}"`));
      // exactly one gauge root: `page.locator("[data-heat-gauge]")` must not match two elements
      expect(markup.match(/data-heat-gauge/g)).toHaveLength(1);
    }
  });

  it("is role=img, named in words: the percent, or the right one of the two unknown sentences", () => {
    expect(renderRing(READING.warm)).toContain('role="img"');
    expect(renderRing(READING.warm)).toContain('aria-label="context heat: 62% of the context window"');
    expect(renderRing(READING.unknownNoWindow)).toContain('aria-label="context heat: no context window is configured, so there is no budget to measure"');
    expect(renderRing(READING.unknownNoUsage)).toContain('aria-label="context heat: a context window is configured, but no usage has been reported yet"');
  });

  it("titles itself '62% of the context window' or 'no window', and adds the session total when there is one", () => {
    expect(renderRing(READING.warm)).toContain('title="62% of the context window"');
    expect(renderRing(READING.unknownNoWindow)).toContain('title="no window"');
    expect(renderRing(READING.unknownNoUsage)).toContain('title="no usage yet"');
    expect(renderRing(READING.warm, "12k in · 3.4k out")).toContain('title="62% of the context window · session total 12k in · 3.4k out"');
  });
});

describe("ContextRing -- the drawing", () => {
  it("is a 16px SVG with a 2px stroke, hidden from assistive tech (the root names it)", () => {
    const markup = renderRing(READING.warm);
    expect(markup).toContain('width="16"');
    expect(markup).toContain('height="16"');
    expect(markup).toContain('viewBox="0 0 16 16"');
    expect(markup).toContain('stroke-width="2"');
    expect(markup).toMatch(/<svg[^>]*aria-hidden="true"/);
  });

  it("sits in a 28px square so its hover target matches the buttons beside it", () => {
    expect(renderRing(READING.warm)).toMatch(/^<span[^>]*class="[^"]*h-\[28px\] w-\[28px\]/);
  });

  it("draws the track in --text-faint and the arc in the tone's own stroke: muted when idle, live when warm, danger when hot", () => {
    expect(renderRing(READING.cold)).toContain('class="stroke-faint"');
    expect(renderRing(READING.cold)).toMatch(/data-heat-arc[^>]*class="stroke-muted /);
    expect(renderRing(READING.quenched)).toMatch(/data-heat-arc[^>]*class="stroke-muted /);
    expect(renderRing(READING.warm)).toMatch(/data-heat-arc[^>]*class="stroke-live /);
    expect(renderRing(READING.hot)).toMatch(/data-heat-arc[^>]*class="stroke-danger /);
  });

  it("the arc's dasharray IS the reading's fraction of the circle, started at 12 o'clock", () => {
    const markup = renderRing(READING.warm);
    expect(markup).toContain(`stroke-dasharray="${dashFor(0.62, RING_RADIUS).dasharray}"`);
    expect(markup).toContain('transform="rotate(-90 8 8)"');
    expect(markup).toContain('stroke-linecap="round"');
    expect(markup).toContain('r="7"');
  });

  it("the arc transitions over --dur-slow -- the 'quench drop' when a compaction lands", () => {
    expect(renderRing(READING.hot)).toContain("transition-[stroke-dasharray]");
    expect(renderRing(READING.hot)).toContain("duration-(--dur-slow)");
  });

  it("unknown draws a DASHED track and no arc -- never an empty solid ring that would read as zero", () => {
    for (const reading of [READING.unknownNoWindow, READING.unknownNoUsage]) {
      const markup = renderRing(reading);
      expect(markup.match(/<circle/g)).toHaveLength(1);
      expect(markup).not.toContain("data-heat-arc");
      expect(markup).toContain(`stroke-dasharray="${dashedTrackFor(RING_RADIUS)}"`);
    }
  });

  it("a known 0% draws a plain solid track and no arc (a zero-length round cap would paint a dot)", () => {
    const markup = renderRing(READING.empty);
    expect(markup).toContain('data-heat-state="cold"');
    expect(markup.match(/<circle/g)).toHaveLength(1);
    expect(markup).not.toContain("stroke-dasharray");
    expect(markup).not.toContain("data-heat-arc");
  });

  it("a fillable reading draws the track AND the arc", () => {
    for (const reading of [READING.cold, READING.warm, READING.hot, READING.quenched]) {
      expect(renderRing(reading).match(/<circle/g)).toHaveLength(2);
    }
  });

  it("uses semantic stroke utilities only -- no raw colour in the markup", () => {
    for (const reading of Object.values(READING)) {
      expect(renderRing(reading)).not.toMatch(/#[0-9a-fA-F]{3,8}\b|rgb\(|hsl\(/);
    }
  });

  it("THE TRACK CAN BE SEEN (review B): every state draws it in --text-faint at full opacity, never the --rule-strong hairline (~1.1:1) it used to", () => {
    for (const reading of Object.values(READING)) {
      const markup = renderRing(reading);
      // the track is the first circle, the arc (when there is one) the second
      expect(markup.match(/<circle[^>]*>/)?.[0], reading.state).toContain('class="stroke-faint"');
      expect(markup).not.toContain("stroke-rule-strong");
      expect(markup).not.toContain("stroke-rule");
      // "at full opacity": no opacity utility or attribute on the ring's SVG at all
      expect(markup).not.toMatch(/stroke-opacity|opacity-|\bopacity=/);
    }
  });

  it("the unknown state is that same faint track, DASHED -- visible, and still not a reading of zero", () => {
    for (const reading of [READING.unknownNoWindow, READING.unknownNoUsage]) {
      const track = renderRing(reading).match(/<circle[^>]*>/)?.[0] ?? "";
      expect(track).toContain('class="stroke-faint"');
      expect(track).toContain(`stroke-dasharray="${dashedTrackFor(RING_RADIUS)}"`);
    }
  });

  it("a known 0% is the same faint track, SOLID", () => {
    const track = renderRing(READING.empty).match(/<circle[^>]*>/)?.[0] ?? "";
    expect(track).toContain('class="stroke-faint"');
    expect(track).not.toContain("stroke-dasharray");
  });
});

// ---------------------------------------------------------------------------------------------
// StopButton
// ---------------------------------------------------------------------------------------------

describe("StopButton -- a round red button with a small white square", () => {
  const markup = renderToStaticMarkup(createElement(StopButton, { onStop: () => {} }));

  it("keeps its accessible name `stop` (the e2e suite finds it with /stop/i) and a visually-hidden 'Stop'", () => {
    expect(markup).toMatch(/^<button type="button" aria-label="stop"/);
    expect(markup).toContain('<span class="sr-only">Stop</span>');
    expect("stop").toMatch(/stop/i);
  });

  it("is a 28px circle on the --stop token", () => {
    expect(markup).toContain("h-[28px] w-[28px]");
    expect(markup).toContain("rounded-full");
    expect(markup).toContain("bg-stop");
  });

  it("holds a 9px, 2px-radius square filled with the on-accent ink", () => {
    expect(markup).toMatch(/<span aria-hidden="true" class="block h-\[9px\] w-\[9px\] rounded-\[2px\] bg-on-accent"><\/span>/);
  });

  it("has no text label of its own, no border and no old danger-outline recipe", () => {
    expect(markup).not.toContain("border-bad");
    expect(markup).not.toContain("text-bad");
    expect(markup).not.toContain("font-label");
  });
});

// ---------------------------------------------------------------------------------------------
// The whole composer, statically rendered
// ---------------------------------------------------------------------------------------------

const MODEL: ModelProfileView = { name: "scripted-daemon", model_tag: "scripted-daemon", dialect: "anthropic", base_url: "http://127.0.0.1:1", efforts: [], default_effort: null };
const NO_HEAT: ComposerHeat = { bodyTokens: null, bodyBudget: null, justCompacted: false, sessionTokens: null };

function composerProps(overrides: Partial<ComposerProps> = {}): ComposerProps {
  return {
    draft: "",
    onDraftChange: () => {},
    running: false,
    canStop: false,
    onSubmit: () => true,
    onInterrupt: () => {},
    onAttachImage: () => {},
    attachment: { kind: "empty" },
    imageContext: NO_OBJECT_URLS,
    onRemoveAttachment: () => {},
    models: [MODEL],
    currentModelName: "scripted-daemon",
    onSwitchModel: () => {},
    thinking: null,
    onSetEffort: () => {},
    mode: "ask",
    modePendingTo: null,
    modeChipDisabled: false,
    onToggleMode: () => {},
    onSetMode: () => {},
    skillsCatalog: null,
    onOpenSkillMenu: () => {},
    heat: NO_HEAT,
    ...overrides,
  };
}

function renderComposer(overrides: Partial<ComposerProps> = {}): string {
  return renderToStaticMarkup(createElement(Composer, composerProps(overrides)));
}

describe("Composer -- the card's anatomy", () => {
  const markup = renderComposer();

  it("the form is the named `composer`, in the transcript's own 800px column with 26px side padding", () => {
    expect(markup).toMatch(/^<form aria-label="composer"/);
    for (const token of ["mx-auto", "w-full", "max-w-[800px]", "px-[26px]", "pt-[6px]", "pb-[15px]", "shrink-0"]) {
      expect(markup.slice(0, markup.indexOf(">"))).toContain(token);
    }
  });

  it("the card is 16px-radius surface-card with a hairline border and the composer shadow -- not clipped, so the `/` menu can hang above it", () => {
    for (const token of ["rounded-composer", "border", "border-rule-strong", "bg-surface-card", "shadow-composer", "relative"]) {
      expect(markup).toContain(token);
    }
    expect(markup).not.toContain("overflow-hidden");
  });

  it("focus shows on the CARD, as an accent-tinted border (focus-within), and the textarea draws no ring of its own", () => {
    expect(markup).toContain("focus-within:border-accent/60");
    const textarea = markup.match(/<textarea[^>]*>/)?.[0] ?? "";
    expect(textarea).toContain("outline-none");
    expect(textarea).toContain("bg-transparent");
    expect(textarea).not.toMatch(/\bborder\b/);
  });

  it("the textarea is 13px/18px with the 14px/12px padding, two rows minimum, growing with its text up to the old 160px cap", () => {
    const textarea = markup.match(/<textarea[^>]*>/)?.[0] ?? "";
    for (const token of ["text-[13px]", "leading-[18px]", "px-[14px]", "pt-[12px]", "min-h-[52px]", "max-h-40", "field-sizing-content", "resize-none"]) {
      expect(textarea).toContain(token);
    }
    expect(textarea).toContain('rows="2"');
  });

  it("the bottom row is `flex items-center gap-1 px-[8px] pb-[8px] pt-[2px]`", () => {
    const row = markup.match(/<div data-composer-strip="true" class="([^"]*)"/)?.[1] ?? "";
    for (const token of ["flex", "items-center", "gap-1", "px-[8px]", "pb-[8px]", "pt-[2px]"]) {
      expect(row).toContain(token);
    }
  });

  it("the actions sit at the far right of that row (`ml-auto`)", () => {
    expect(markup).toMatch(/<div class="ml-auto flex shrink-0 items-center gap-1\.5">/);
  });
});

describe("Composer -- the accessible names and hooks that must survive", () => {
  const markup = renderComposer();

  it("names the textarea `message` (Electron types slash commands into textarea[aria-label=\"message\"])", () => {
    expect(markup).toMatch(/<textarea[^>]*aria-label="message"/);
    expect(markup.match(/aria-label="message"/g)).toHaveLength(1);
  });

  it("the `+` is a 28px muted round button named `attach image`, with the data hook", () => {
    expect(markup).toMatch(/<button type="button" data-attach-image="true" aria-label="attach image" title="attach image"/);
    const attach = markup.match(/<button[^>]*data-attach-image[^>]*>/)?.[0] ?? "";
    for (const token of ["h-[28px]", "w-[28px]", "rounded-full", "text-muted", "hover:bg-surface-selected"]) {
      expect(attach).toContain(token);
    }
  });

  it("the hidden file input is unchanged: image/*, multiple, hidden, out of the tab order, aria-hidden", () => {
    expect(markup).toMatch(/<input[^>]*type="file"[^>]*accept="image\/\*"[^>]*multiple[^>]*hidden[^>]*tabindex="-1"[^>]*aria-hidden="true"/);
  });

  it("the Send button keeps the name `send message` and is a submit button", () => {
    expect(markup).toMatch(/<button type="submit" aria-label="send message"/);
  });

  it("carries the chip and ring hooks: data-model-chip, data-mode-chip (with data-mode / data-mode-pending), data-heat-gauge / data-heat-state", () => {
    expect(markup).toContain("data-model-chip");
    expect(markup).toMatch(/<button[^>]*data-mode-chip="true"[^>]*data-mode="ask"[^>]*data-mode-pending="false"/);
    expect(markup).toMatch(/data-heat-gauge="true" data-heat-state="unknown"/);
  });

  it("the composer is the landing focus target: `autoFocus` on the textarea, and on nothing else", () => {
    expect(markup.match(/autofocus/g)).toHaveLength(1);
    expect(markup.match(/<textarea[^>]*>/)?.[0]).toContain("autofocus");
  });
});

describe("Composer -- the bottom row's order: + , model, permission, ring, then the actions", () => {
  it("idle: attach, model picker, permission dropdown, context ring, Send", () => {
    const markup = renderComposer();
    const order = ["data-attach-image", "data-model-chip", "data-mode-chip", "data-heat-gauge", 'aria-label="send message"'].map((needle) => markup.indexOf(needle));
    expect(order.every((position) => position >= 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
  });

  it("a model that lists levels puts the thinking chip directly after the model picker (T4b); one that lists none draws no chip", () => {
    const withLevels = renderComposer({ thinking: { efforts: ["none", "low", "medium", "xhigh"], defaultEffort: "medium", chosen: null } });
    const order = ["data-attach-image", "data-model-chip", "data-thinking-chip", "data-mode-chip", "data-heat-gauge", 'aria-label="send message"'].map((needle) =>
      withLevels.indexOf(needle),
    );
    expect(order.every((position) => position >= 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    expect(renderComposer({ thinking: null })).not.toContain("data-thinking-chip");
  });

  it("running with Stop offered: the same, with Stop last (the far right); and no Send/Steer with nothing typed", () => {
    const markup = renderComposer({ running: true, canStop: true });
    const order = ["data-attach-image", "data-model-chip", "data-mode-chip", "data-heat-gauge", 'aria-label="stop"'].map((needle) => markup.indexOf(needle));
    expect(order.every((position) => position >= 0)).toBe(true);
    expect([...order].sort((a, b) => a - b)).toEqual(order);
    expect(markup).not.toContain('aria-label="send message"');
  });

  it("an unloaded mode renders no permission chip, an empty roster no model chip -- and the ring stays", () => {
    const markup = renderComposer({ mode: null, models: [] });
    expect(markup).not.toContain("data-mode-chip");
    expect(markup).not.toContain("data-model-chip");
    expect(markup).toContain("data-heat-gauge");
    expect(markup).toContain("data-attach-image");
  });
});

describe("Composer -- Send, Steer and Stop, as rendered", () => {
  it("idle with nothing typed: Send is a real `disabled` button in the quiet field fill, titled 'Send'", () => {
    const markup = renderComposer();
    const send = markup.match(/<button type="submit"[^>]*>/)?.[0] ?? "";
    expect(send).toContain('disabled=""');
    expect(send).toContain('title="Send"');
    for (const token of ["h-[28px]", "w-[28px]", "rounded-full", "bg-surface-field", "text-faint"]) {
      expect(send).toContain(token);
    }
    expect(send).not.toContain("bg-accent");
  });

  it("Stop appears only under `canStop`, and is the round red button", () => {
    expect(renderComposer({ running: true, canStop: false })).not.toContain('aria-label="stop"');
    const withStop = renderComposer({ running: true, canStop: true });
    expect(withStop).toMatch(/<button type="button" aria-label="stop"[^>]*class="[^"]*bg-stop/);
    expect(withStop.match(/aria-label="stop"/g)).toHaveLength(1);
  });

  it("while a turn runs the textarea's placeholder is `turnRunningPlaceholder` -- 'Steer the agent while it works…'; idle it is the idle sentence", () => {
    expect(renderComposer({ running: true })).toContain(`placeholder="${turnRunningPlaceholder()}"`);
    expect(renderComposer({ running: true })).toContain('placeholder="Steer the agent while it works…"');
    expect(renderComposer({ running: true })).not.toContain("one turn at a time");
    expect(renderComposer()).toContain(`placeholder="${IDLE_PLACEHOLDER}"`);
  });
});

describe("Composer -- the context ring inside the composer", () => {
  it("renders exactly one gauge root, reading the heat prop through heat.ts", () => {
    const unknown = renderComposer();
    expect(unknown.match(/data-heat-gauge/g)).toHaveLength(1);
    expect(unknown).toContain('data-heat-state="unknown"');
    const warm = renderComposer({ heat: { bodyTokens: 62, bodyBudget: 100, justCompacted: false, sessionTokens: { input: 12_000, output: 3_400 } } });
    expect(warm).toContain('data-heat-state="warm"');
    expect(warm).toContain('title="62% of the context window · session total 12k in · 3.4k out"');
  });

  it("a compaction that just landed reads `quenched`", () => {
    expect(renderComposer({ heat: { bodyTokens: 40, bodyBudget: 100, justCompacted: true, sessionTokens: null } })).toContain('data-heat-state="quenched"');
  });
});

// ---------------------------------------------------------------------------------------------
// The draft: controlled, held outside the component (adversarial review B, 2026-10-01). `App`
// replaces the composer with the approval takeover while an approval is pending, which unmounts it;
// the text a person had typed must be there when it comes back.
// ---------------------------------------------------------------------------------------------

describe("Composer -- the draft is controlled: the text in the box is the `draft` prop", () => {
  it("shows the draft it is handed in the textarea", () => {
    const markup = renderComposer({ draft: "Actually do not run that" });
    expect(markup).toMatch(/<textarea[^>]*>Actually do not run that<\/textarea>/);
    expect(renderComposer({ draft: "" })).toMatch(/<textarea[^>]*><\/textarea>/);
  });

  it("whether there is anything to send is derived from the draft: Send is a real `disabled` button on an empty or whitespace-only draft, and live on text", () => {
    for (const draft of ["", "   ", "\n\t "]) {
      expect(renderComposer({ draft }).match(/<button type="submit"[^>]*>/)?.[0], JSON.stringify(draft)).toContain('disabled=""');
    }
    const live = renderComposer({ draft: "hello" }).match(/<button type="submit"[^>]*>/)?.[0] ?? "";
    expect(live).not.toContain("disabled");
    expect(live).toContain("bg-accent");
  });

  it("a running turn with a draft offers Steer (the draft is what makes the button exist)", () => {
    expect(renderComposer({ running: true, draft: "stop and do X instead" })).toContain('title="Steer the running turn"');
    expect(renderComposer({ running: true, draft: "" })).not.toContain('aria-label="send message"');
  });

  it("the slash menu is derived from the draft too: a draft that starts with `/` has it open on the very first render", () => {
    expect(renderComposer({ draft: "/co" })).toContain('role="listbox"');
    expect(renderComposer({ draft: "co" })).not.toContain('role="listbox"');
  });
});

describe("createDraftStore -- the draft, held outside the component", () => {
  it("starts empty, or at the text it is given", () => {
    expect(createDraftStore().get()).toBe("");
    expect(createDraftStore("half a thought").get()).toBe("half a thought");
  });

  it("`set` replaces the draft and tells every subscriber, once each, with the new text already readable", () => {
    const store = createDraftStore();
    const seen: string[] = [];
    const other: string[] = [];
    store.subscribe(() => seen.push(store.get()));
    store.subscribe(() => other.push(store.get()));
    store.set("a");
    store.set("ab");
    expect(store.get()).toBe("ab");
    expect(seen).toEqual(["a", "ab"]);
    expect(other).toEqual(["a", "ab"]);
  });

  it("setting the text it already holds tells nobody (no render, no caret jump)", () => {
    const store = createDraftStore("same");
    let calls = 0;
    store.subscribe(() => {
      calls += 1;
    });
    store.set("same");
    expect(calls).toBe(0);
    store.set("");
    store.set("");
    expect(calls).toBe(1);
  });

  it("an unsubscribed listener is never called again, and one may unsubscribe while the others are being told", () => {
    const store = createDraftStore();
    const calls: string[] = [];
    const stopFirst = store.subscribe(() => calls.push("first"));
    const stopSecond = store.subscribe(() => {
      calls.push("second");
      stopFirst();
    });
    store.subscribe(() => calls.push("third"));
    store.set("x");
    expect(calls).toEqual(["first", "second", "third"]);
    store.set("xy");
    expect(calls).toEqual(["first", "second", "third", "second", "third"]);
    stopSecond();
    store.set("xyz");
    expect(calls).toEqual(["first", "second", "third", "second", "third", "third"]);
  });

  it("two stores are independent", () => {
    const one = createDraftStore();
    const two = createDraftStore();
    one.set("only here");
    expect(two.get()).toBe("");
  });
});

describe("DraftComposer -- the composer bound to the store: what was typed before an approval is there after it", () => {
  function renderBound(store: ReturnType<typeof createDraftStore>): string {
    // `composerProps()` also carries a `draft` and an `onDraftChange` of its own; `DraftComposer`
    // overrides both with the store's, which is exactly what the tests below rely on.
    const props: DraftComposerProps = { ...composerProps({ draft: "NOT THE STORE", onDraftChange: () => {} }), draftStore: store };
    return renderToStaticMarkup(createElement(DraftComposer, props));
  }

  it("renders the store's text in the textarea", () => {
    const store = createDraftStore();
    store.set("Actually do not run that");
    expect(renderBound(store)).toMatch(/<textarea[^>]*>Actually do not run that<\/textarea>/);
  });

  it("a composer mounted afresh over the same store -- the one that comes back after a takeover -- shows the same text", () => {
    const store = createDraftStore();
    expect(renderBound(store)).toMatch(/<textarea[^>]*><\/textarea>/);
    store.set("a steer typed before the approval arrived");
    // the composer unmounts for the takeover; the store, owned by `App`, is untouched by that
    const afterTheTakeover = renderBound(store);
    expect(afterTheTakeover).toContain(">a steer typed before the approval arrived</textarea>");
    store.set("");
    expect(renderBound(store)).toMatch(/<textarea[^>]*><\/textarea>/);
  });

  it("keeps every other prop of the composer: the same card, the same names", () => {
    const markup = renderBound(createDraftStore());
    expect(markup).toBe(renderComposer({ draft: "" }));
  });
});

describe("Composer -- the retired identity is gone from the markup", () => {
  const markup = renderComposer({ running: true, canStop: true, heat: { bodyTokens: 90, bodyBudget: 100, justCompacted: false, sessionTokens: null } });

  it("no heat/steel utilities, no mono-label font, no uppercase or letter-spaced eyebrow, no emoji paperclip", () => {
    expect(markup).not.toMatch(/\b(?:text|bg|border|outline|stroke)-(?:heat|heat-core|steel)\b/);
    expect(markup).not.toMatch(/var\(--(?:heat|steel)/);
    expect(markup).not.toContain("font-label");
    // no uppercase EYEBROW (a bare `uppercase` class); the mode chip's `first-letter:uppercase` is
    // the macOS capital on one word and is deliberately not matched here
    expect(markup).not.toMatch(/(?:^|[\s"])uppercase(?=[\s"])/);
    expect(markup).not.toContain("tracking-");
    expect(markup).not.toContain("📎");
  });

  it("no bar gauge: no `Heat` label and no data-heat-fill", () => {
    expect(markup).not.toContain("data-heat-fill");
    expect(markup).not.toContain(">Heat<");
  });
});
