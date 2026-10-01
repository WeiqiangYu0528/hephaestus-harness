// `Markdown.tsx`'s own header doc: `react-markdown`'s `Markdown` (this module's `ReactMarkdown`
// import) is a SYNCHRONOUS component -- no `useEffect`/`useState`, unlike its sibling
// `MarkdownHooks` (verified directly against `node_modules/react-markdown/lib/index.js` at
// authoring time: `MarkdownHooks` is the only one of the three exports that calls a hook). Every
// override in this module's own `components` map is likewise a plain, hook-free function. That
// combination is what lets this file call `Markdown({ text })` directly, as an ordinary function,
// and WALK the returned React element tree by hand -- no renderer, no jsdom (Global Constraint
// 13, the same reason every other `ui/*.test.ts` in this repo stops short of mounting a DOM).
// `react-markdown`'s own `jsx()` calls only DESCRIBE a component invocation (a plain
// `{ type, props }` object); nothing actually CALLS `type(props)` until a real renderer walks the
// tree. `expand` below is that walk, done by hand: recursively invoke every function-typed
// element (react-markdown's own default output AND this module's overrides alike) until only
// intrinsic tags and strings remain.
import { Fragment, isValidElement, type ReactNode } from "react";
import { describe, expect, it } from "vitest";

import { Markdown } from "./Markdown";

interface FlatElement {
  readonly tag: string;
  readonly props: Readonly<Record<string, unknown>>;
  readonly children: readonly FlatNode[];
}
type FlatNode = FlatElement | string;

function expand(node: ReactNode): FlatNode[] {
  if (node === null || node === undefined || typeof node === "boolean") {
    return [];
  }
  if (typeof node === "string" || typeof node === "number") {
    return [String(node)];
  }
  if (Array.isArray(node)) {
    return (node as readonly ReactNode[]).flatMap((child) => expand(child));
  }
  if (isValidElement(node)) {
    const type: unknown = node.type;
    const props = node.props as Record<string, unknown>;
    if (typeof type === "function") {
      // Every function component reachable from `Markdown`'s own output is synchronous and
      // hook-free (this file's header doc) -- calling it directly is exactly what a real
      // renderer's first pass would do, just without a renderer.
      return expand((type as (p: Record<string, unknown>) => ReactNode)(props));
    }
    if (type === Fragment) {
      return expand(props.children as ReactNode);
    }
    return [{ tag: String(type), props, children: expand(props.children as ReactNode) }];
  }
  return [];
}

/** Every string leaf under `nodes`, concatenated depth-first -- "what a reader would see",
 * ignoring markup entirely. */
function text(nodes: readonly FlatNode[]): string {
  return nodes.map((n) => (typeof n === "string" ? n : text(n.children))).join("");
}

/** Every element anywhere under `nodes` whose tag is `tag`, depth-first, however deeply nested
 * (a `<pre><code>` block's `<code>` is two levels down, GFM tables nest further still). */
function findAll(nodes: readonly FlatNode[], tag: string): FlatElement[] {
  const out: FlatElement[] = [];
  for (const n of nodes) {
    if (typeof n === "string") {
      continue;
    }
    if (n.tag === tag) {
      out.push(n);
    }
    out.push(...findAll(n.children, tag));
  }
  return out;
}

function render(source: string): FlatNode[] {
  return expand(Markdown({ text: source }));
}

describe("Markdown -- bold, italic, inline code, lists, and fenced code render to the right elements", () => {
  it("**bold** renders a <strong> containing the text, not literal asterisks", () => {
    const tree = render("**Ingest**");
    const strongs = findAll(tree, "strong");
    expect(strongs).toHaveLength(1);
    expect(text(strongs[0]!.children)).toBe("Ingest");
    expect(text(tree)).not.toContain("**");
  });

  it("*italic* renders an <em> containing the text", () => {
    const tree = render("*italic*");
    const ems = findAll(tree, "em");
    expect(ems).toHaveLength(1);
    expect(text(ems[0]!.children)).toBe("italic");
  });

  it("inline `code` renders a <code> with the design-grammar chip classes and no leaked `node` prop", () => {
    const tree = render("look at `raw/`");
    const codes = findAll(tree, "code");
    expect(codes).toHaveLength(1);
    const className = codes[0]!.props.className as string;
    // The macOS restyle's inline chip (ui-mac-native-plan.md T7): `rounded-[5px] bg-surface-field
    // px-1 font-mono text-[12px]`. CHANGED EXPECTATIONS vs. the previous identity: `bg-surface-well`
    // -> `bg-surface-field` and `rounded-chip` -> `rounded-[5px]` (the brief's inline-code spec, a
    // step darker than the well fenced blocks sit on), and `font-label` -> `font-mono`
    // (review A: `--font-label` is the SF Pro SANS stack now, so it is not a code face).
    expect(className).toContain("bg-surface-field");
    expect(className).toContain("rounded-[5px]");
    expect(className).toContain("px-1");
    expect(className).toContain("text-[12px]");
    expect(className).toContain("font-mono");
    // Code is monospace: the sans label face must not creep back onto a code surface.
    expect(className).not.toContain("font-label");
    // react-markdown's `post()` always sets `passNode: true` -- this module's `splitProps`
    // helper strips it before the element ever gets built, so it must be gone here too.
    expect(codes[0]!.props.node).toBeUndefined();
    expect(text(codes[0]!.children)).toBe("raw/");
    expect(text(tree)).not.toContain("`");
  });

  it("a `- ` list renders a <ul> of <li>, never literal hyphens", () => {
    const tree = render("- Ingest\n- Refine");
    expect(findAll(tree, "ul")).toHaveLength(1);
    const lis = findAll(tree, "li");
    expect(lis).toHaveLength(2);
    expect(text(lis[0]!.children)).toBe("Ingest");
    expect(text(lis[1]!.children)).toBe("Refine");
    expect(text(tree)).not.toContain("- Ingest");
  });

  it("a numbered list renders a <ol> of <li>", () => {
    const tree = render("1. one\n2. two");
    expect(findAll(tree, "ol")).toHaveLength(1);
    expect(findAll(tree, "li")).toHaveLength(2);
  });

  it("a fenced code block (no language) renders <pre><code>, well-styled and start-aligned even under justified prose", () => {
    const tree = render("```\nfn main() {}\n```");
    const pres = findAll(tree, "pre");
    expect(pres).toHaveLength(1);
    const preClassName = pres[0]!.props.className as string;
    expect(preClassName).toContain("bg-surface-well");
    expect(preClassName).toContain("overflow-x-auto");
    // The restyle's code block (ui-mac-native-plan.md T7): `rounded-[8px] bg-surface-well p-3
    // font-mono text-[12px]` -- monospace, never the sans label face.
    expect(preClassName).toContain("rounded-[8px]");
    expect(preClassName).toContain("p-3");
    expect(preClassName).toContain("font-mono");
    expect(preClassName).toContain("text-[12px]");
    expect(preClassName).not.toContain("font-label");
    // Code stays start-aligned even if a theme ever sets a justified `--prose-align` (the task's
    // own binding) -- an explicit opt-out, not an inherited default.
    expect(preClassName).toContain("[text-align:start]");
    const codes = findAll(pres[0]!.children, "code");
    expect(codes).toHaveLength(1);
    expect(text(codes[0]!.children)).toContain("fn main() {}");
  });

  it("a fenced code block WITH a language keeps its `language-*` class merged in, not clobbered", () => {
    const tree = render("```rust\nlet x = 1;\n```");
    const codes = findAll(tree, "code");
    expect(codes).toHaveLength(1);
    const className = codes[0]!.props.className as string;
    expect(className).toContain("language-rust");
    // CHANGED EXPECTATION: this pinned `bg-surface-well`, the old `CODE` constant's fill. The
    // `<code>` inside a fence still carries the inline-code classes (the `pre` resets them with
    // `!` utilities), and those are `bg-surface-field` / `font-mono` now -- the point of the
    // assertion, that the module's own classes are MERGED with `language-rust` rather than
    // clobbered by it, is unchanged.
    expect(className).toContain("bg-surface-field");
    expect(className).toContain("font-mono");
    expect(text(codes[0]!.children)).toContain("let x = 1;");
  });

  it("a blockquote gets the plain 2px rule-colored edge, NOT the callout's 3px accent edge", () => {
    const tree = render("> quoted");
    const quotes = findAll(tree, "blockquote");
    expect(quotes).toHaveLength(1);
    const className = quotes[0]!.props.className as string;
    expect(className).toContain("border-l-[2px]");
    expect(className).toContain("border-rule");
    // The restyle's quote edge is the STRONG rule colour (ui-mac-native-plan.md T7:
    // `border-l-2 border-rule-strong pl-3 text-muted`) -- `border-rule` above is also a substring
    // of it, so this is the assertion that actually pins the strong one.
    expect(className).toContain("border-rule-strong");
    expect(className).toContain("pl-3");
    expect(className).toContain("text-muted");
    expect(className).not.toContain("3px");
    expect(className).not.toContain("border-accent");
  });
});

describe("Markdown -- no HTML sink (Global Constraint 22): raw HTML in the source never becomes an element", () => {
  it("a literal <script> tag produces no element of any kind -- only its own inert text survives", () => {
    const tree = render("before <script>alert(1)</script> after");
    expect(findAll(tree, "script")).toHaveLength(0);
    // Not silently dropped either -- the literal characters are still visible, just inert.
    expect(text(tree)).toContain("alert(1)");
  });

  it("a raw <img onerror=...> attribute payload never becomes an <img> element", () => {
    const tree = render('before <img src=x onerror="alert(1)"> after');
    expect(findAll(tree, "img")).toHaveLength(0);
  });

  it("a raw <a href=javascript:...> tag never becomes an <a> element", () => {
    const tree = render('<a href="javascript:alert(1)">click</a>');
    // Zero elements of ANY kind for this raw span -- not just zero `<a>`s -- since react-markdown
    // rewrites the whole raw node to one text node (`Markdown.tsx`'s header doc).
    expect(findAll(tree, "a")).toHaveLength(0);
  });
});

describe("Markdown -- the sanitizer's own escape markers survive rendering, verbatim", () => {
  it("a ⟨U+xxxx⟩ marker (projection/sanitize.ts's own format) renders as plain visible text", () => {
    const tree = render("rm -rf ⟨U+202E⟩ evil");
    expect(text(tree)).toContain("⟨U+202E⟩");
  });

  it("a marker survives even adjacent to real markdown syntax, in the same run", () => {
    const tree = render("**careful:** ⟨U+200B⟩ hidden");
    expect(text(tree)).toContain("⟨U+200B⟩");
    const strongs = findAll(tree, "strong");
    expect(strongs).toHaveLength(1);
  });
});

describe("Markdown -- links get the link role colour, and an underline at rest", () => {
  // CHANGED EXPECTATION, twice. First this pinned `text-accent`: the macOS restyle's colour roles
  // (ui-mac-native-plan.md, "Colour roles (binding)") reserve `--accent` for the user's own voice
  // and the primary action, and `--link` is "navigation inside prose". Then it pinned a link that
  // was plain until hovered; review B2 restored the underline, because `--link` against the body
  // ink is only about 2.3:1 (light) and 1.7:1 (dark), so colour alone does not mark a link out.
  it("[text](url) renders an <a> with text-link, a 1px underline at rest that thickens on hover, href preserved", () => {
    const tree = render("[docs](https://example.com/raw/)");
    const links = findAll(tree, "a");
    expect(links).toHaveLength(1);
    const className = links[0]!.props.className as string;
    const tokens = className.split(/\s+/);
    expect(tokens).toContain("text-link");
    // The role split, pinned from both sides: not the accent blue ...
    expect(className).not.toContain("text-accent");
    // ... and underlined at rest: a bare `underline` token, 1px, offset clear of descenders, 2px
    // under the pointer.
    for (const wanted of ["underline", "decoration-1", "underline-offset-2", "hover:decoration-2"]) {
      expect(tokens, wanted).toContain(wanted);
    }
    // The hover cue is the thickness, not the first appearance of an underline.
    expect(tokens).not.toContain("hover:underline");
    expect(links[0]!.props.href).toBe("https://example.com/raw/");
    expect(text(links[0]!.children)).toBe("docs");
  });

  it("a link still opens in a new tab without leaking the opener", () => {
    const [link] = findAll(render("[docs](https://example.com/raw/)"), "a");
    expect(link?.props.target).toBe("_blank");
    expect(link?.props.rel).toBe("noreferrer noopener");
  });
});

// The macOS restyle's type scale (ui-mac-native-plan.md, Type block + T7 brief): headings
// 16/14/13px at weight 600, paragraphs 10px apart, tight lists. Prose's own 13px/18px comes down
// from the page and the transcript's wrapper, so it is deliberately NOT restated per element here
// -- the assertion below that no element carries a `text-[...]` size on a plain paragraph is what
// keeps a smaller wrapper (a thinking block's) from ever being overridden by this module.
describe("Markdown -- the type scale", () => {
  const HEADINGS = [
    ["h1", "# one", "text-[16px]"],
    ["h2", "## two", "text-[14px]"],
    ["h3", "### three", "text-[13px]"],
  ] as const;

  it.each(HEADINGS)("%s (from `%s`) is sized %s, at weight 600, in strong ink", (tag, source, size) => {
    const heads = findAll(render(source), tag);
    expect(heads).toHaveLength(1);
    const className = heads[0]!.props.className as string;
    expect(className).toContain(size);
    expect(className).toContain("font-semibold");
    expect(className).toContain("text-strong");
  });

  it("h4-h6 hold at the 13px body size (a heading smaller than the text under it would read as a footnote)", () => {
    for (const [tag, source] of [
      ["h4", "#### four"],
      ["h5", "##### five"],
      ["h6", "###### six"],
    ] as const) {
      const className = findAll(render(source), tag)[0]!.props.className as string;
      expect(className).toContain("text-[13px]");
      expect(className).toContain("font-semibold");
    }
  });

  it("paragraphs are 10px apart (every one but the last) and carry no size of their own", () => {
    const paragraphs = findAll(render("first\n\nsecond"), "p");
    expect(paragraphs).toHaveLength(2);
    const className = paragraphs[0]!.props.className as string;
    expect(className).toContain("[&:not(:last-child)]:mb-[10px]");
    expect(className).not.toMatch(/text-\[/);
  });

  it("lists are tight: two pixels between items, the same 10px gap after the list", () => {
    for (const source of ["- a\n- b", "1. a\n2. b"]) {
      const lists = [...findAll(render(source), "ul"), ...findAll(render(source), "ol")];
      expect(lists).toHaveLength(1);
      const className = lists[0]!.props.className as string;
      expect(className).toContain("space-y-0.5");
      expect(className).toContain("[&:not(:last-child)]:mb-[10px]");
    }
  });

  it("table headers are semibold sans -- a label, not a code surface", () => {
    const heads = findAll(render("| a | b |\n|---|---|\n| 1 | 2 |"), "th");
    expect(heads.length).toBeGreaterThan(0);
    const className = heads[0]!.props.className as string;
    expect(className).toContain("font-semibold");
    expect(className).not.toContain("font-mono");
    expect(className).not.toContain("font-label");
  });
});
