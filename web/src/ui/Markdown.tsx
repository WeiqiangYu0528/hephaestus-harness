// Renders GFM markdown for ASSISTANT prose only -- `Transcript.tsx`'s `AssistantProseText`
// is the one caller (web-client.md §11.2, reopened 2026-08-30: the maintainer's own screenshot
// evidence showed `**Ingest**`/`` `raw/` ``/`- ` rendering as literal punctuation, which is a
// legibility bug, not a feature request the old "not rendered in v1" ruling anticipated).
// User turns and origin notes are UNCHANGED -- they keep `Transcript.tsx`'s plain `ProseText`
// path, deliberately: "what you typed is what you see" is the point of a user's own turn, not
// a limitation to lift.
//
// Look (docs/plans/ui-mac-native-plan.md, T7): prose is 13px/18px with paragraphs 10px apart --
// the size and leading come down from the page (`index.css`'s `body`) and the transcript's own
// wrapper rather than being restated per element here, so a smaller wrapper (a thinking block's)
// is never overridden by this module. Headings are 16/14/13px at weight 600; code is `font-mono`
// 12px (`--font-label` is the sans stack now, so it is NOT a code face); links are `--link` and
// underlined at rest (the colour roles: `--accent` is the user's own voice, `--link` is
// navigation inside prose). The underline is not decoration: `--link` against `--text-body` is only
// about 2.3:1 in the light theme, so colour alone would not mark a link out of the text around it.
//
// No HTML sink (Global Constraint 22 stays true): `remark-gfm` is the only plugin, and no
// `rehype-raw`/`allowDangerousHtml` is wired in anywhere -- `react-markdown`'s default
// behaviour (its own `lib/index.js`: every hast `raw` node is rewritten to a plain TEXT node
// before rendering, unless `skipHtml` drops it instead) is to turn literal HTML found in the
// source into inert, escaped TEXT rather than an element -- so a `<script>` (or any other tag)
// typed or emitted into assistant text produces no element and no live tag at all, only the
// literal characters on screen. `Markdown.test.ts` pins this directly. `dangerouslySetInnerHTML`
// itself is unreachable here regardless (`eslint.config.js`'s `no-restricted-syntax` rule bans
// the identifier outright), but the load-bearing property this module owns is one level
// earlier: no HTML ever reaches a place that COULD set it.
//
// Renders FROM the sanitizer's own output (`projection/sanitize.ts`): `Transcript.tsx` calls
// `sanitize(text, "prose")` BEFORE this component ever sees the string, so the `⟨U+xxxx⟩`
// escape markers S1/S3 produce are already plain characters by the time `remark-parse` tokenizes
// them -- nothing here re-parses or re-escapes them, so they render as ordinary text, exactly
// like the plain-text path already did.
import type { ComponentType, JSX, ReactElement } from "react";
import ReactMarkdown, { type Components, type ExtraProps } from "react-markdown";
import remarkGfm from "remark-gfm";

/** `react-markdown`'s `post()` step always calls `toJsxRuntime` with `passNode: true` (its own
 * `lib/index.js`, unconditional -- not gated on any option this module sets), so every override
 * below receives a `node` prop (the raw hast `Element`) whether it asked for one or not. Spread
 * onto a real intrinsic tag, an object-valued `node` prop becomes an unrecognized DOM attribute
 * -- a React console warning on every rendered message, not a cosmetic one.
 *
 * Separately, several of `remark-gfm`'s OWN outputs carry a className this module did not put
 * there (a fenced ```lang block's `language-lang` on `<code>`; a GFM task list's
 * `contains-task-list`/`task-list-item` on `<ul>`/`<li>`) -- JSX attribute order makes a plain
 * `className={OURS} {...props}` spread let `props.className` silently CLOBBER `OURS` whenever
 * one is present, which is exactly backwards (design-grammar styling would only apply to the
 * elements hast happens not to have annotated). This one helper fixes both problems at each call
 * site: it hands back the incoming `className` separately (for the caller to MERGE, never just
 * drop) and a `rest` with `node` removed, via `delete` rather than a destructured-and-unused
 * binding, so neither property triggers an unused-variable lint concern. */
function splitProps<P extends ExtraProps & { readonly className?: string | undefined }>(props: P): { readonly className: string | undefined; readonly rest: Omit<P, "node" | "className"> } {
  const rest: P = { ...props };
  const className = rest.className;
  delete (rest as { node?: unknown }).node;
  delete (rest as { className?: unknown }).className;
  return { className, rest };
}

/** `own` is this module's design-grammar class list; `incoming` is whatever hast/`remark-gfm`
 * attached to the same element (often nothing). Both survive -- see {@link splitProps}'s doc for
 * why silently dropping `incoming` is the wrong default. */
function mergeClassName(own: string, incoming: string | undefined): string {
  return incoming === undefined ? own : `${own} ${incoming}`;
}

/** Every block-level element but the last one in its container is followed by the 10px paragraph
 * gap (ui-mac-native-plan.md's Type block: "paragraphs 10px apart"). One constant so the rhythm is
 * the same after a paragraph, a list, a code block, a quote and a table -- before this, only a
 * paragraph carried a margin and a code block butted straight against the paragraph after it. */
const BLOCK_GAP = "[&:not(:last-child)]:mb-[10px]";

/** Inline code and fenced code, both in `font-mono` -- code is monospace, and `--font-label` is
 * the sans stack now. Applied to EVERY `<code>` uniformly -- inline and fenced alike share the
 * one hast tag, and `react-markdown`'s `Components` map gives this override no parent pointer to
 * tell them apart (the "inline" boolean prop `react-markdown` passed before v9 is gone;
 * distinguishing by presence of a `language-*` className is unsound, since a FENCED block with
 * no language annotation also carries no className). The `pre` override below resets these same
 * properties back off on the fenced case with `!` (important) utilities, rather than the reverse
 * (styling `pre` and leaving inline `code` bare) -- CSS load order between two same-specificity
 * utility classes is not something this file wants to depend on, and an explicit `!` reset is
 * what removes that dependency. A chip on `--surface-field`, a step darker than the well fenced
 * blocks sit on, so an inline chip still reads against a white page. */
const CODE = "rounded-[5px] bg-surface-field px-1 font-mono text-[12px]";

/** Fenced blocks: a rounded well with padding and horizontal scroll, and MUST stay start-aligned
 * even if a theme ever sets a justified `--prose-align` (design grammar's own carve-out -- code
 * is data, not prose, and justifying a command would insert stretched gaps into it). The
 * `[&>code]:!...` resets undo `CODE`'s inline-chip box on the nested `<code>` this `<pre>` always
 * wraps (mdast-util-to-hast never emits a bare `<pre>` for anything but a fenced/indented code
 * block), so the box is drawn exactly once, on the `<pre>`, never twice. */
const PRE = `overflow-x-auto rounded-[8px] bg-surface-well p-3 font-mono text-[12px] leading-[1.5] [text-align:start] ${BLOCK_GAP} [&>code]:!rounded-none [&>code]:!bg-transparent [&>code]:!p-0 [&>code]:!text-[1em]`;

/** Headings keep the strong ink at weight 600 and add a gap above (unless first) and a small one
 * below (unless last) -- a heading used to carry no margin at all and relied on the paragraph
 * before it, so it sat flush against the text after it. */
const HEADING = "font-display text-strong font-semibold [&:not(:first-child)]:mt-3 [&:not(:last-child)]:mb-1.5";

/** h1 16px/600, h2 14px/600, h3 13px/600 (ui-mac-native-plan.md's Type block) -- a chat message
 * is not a poster, and the steps are small so a heading reads as a heading without turning into
 * a second typeface. h4-h6 hold at 13px, the body size: a heading smaller than the text under it
 * would read as a footnote, and the weight alone marks them. Line heights are explicit so a
 * heading never pushes a taller line box than its size needs. */
const HEADING_SIZE: Record<"h1" | "h2" | "h3" | "h4" | "h5" | "h6", string> = {
  h1: "text-[16px] leading-[22px]",
  h2: "text-[14px] leading-[20px]",
  h3: "text-[13px] leading-[18px]",
  h4: "text-[13px] leading-[18px]",
  h5: "text-[13px] leading-[18px]",
  h6: "text-[13px] leading-[18px]",
};

function heading(level: keyof typeof HEADING_SIZE): ComponentType<JSX.IntrinsicElements["h1"] & ExtraProps> {
  const Tag = level;
  const own = `${HEADING} ${HEADING_SIZE[level]}`;
  return (props) => {
    const { className, rest } = splitProps(props);
    return <Tag className={mergeClassName(own, className)} {...rest} />;
  };
}

/** The components map (docs/plans/ui-redesign-plan.md "Design grammar", as restyled by
 * docs/plans/ui-mac-native-plan.md T7; the per-element rules that section names explicitly).
 * Everything NOT listed here (`em`, `li` beyond the list-level spacing) renders through
 * `react-markdown`'s own intrinsic-tag default, which is a bare element with no className --
 * exactly the "normal markers and sane spacing" the grammar asks lists to keep, and prose's own
 * `text-body`/`--prose-align` already rides down from the `PROSE` wrapper `Transcript.tsx`
 * renders this whole tree inside, since none of these intrinsic tags set their own
 * `color`/`text-align`. */
const components: Components = {
  code: (props) => {
    const { className, rest } = splitProps(props);
    return <code className={mergeClassName(CODE, className)} {...rest} />;
  },
  pre: (props) => {
    const { className, rest } = splitProps(props);
    return <pre className={mergeClassName(PRE, className)} {...rest} />;
  },
  // `--link` (never `--accent`): the colour roles keep the accent blue for the user's own voice
  // and the primary action. Underlined at rest, 1px, thickening to 2px under the pointer: link
  // against body ink is about 2.3:1 in the light theme and 1.7:1 in the dark, so the underline is
  // what tells a link from the words around it, not the hue. `underline-offset-2` keeps it clear of
  // descenders.
  a: (props) => {
    const { className, rest } = splitProps(props);
    return (
      <a
        className={mergeClassName("text-link underline decoration-1 underline-offset-2 hover:decoration-2", className)}
        target="_blank"
        rel="noreferrer noopener"
        {...rest}
      />
    );
  },
  h1: heading("h1"),
  h2: heading("h2"),
  h3: heading("h3"),
  h4: heading("h4"),
  h5: heading("h5"),
  h6: heading("h6"),
  // Lists are tight: two pixels between items, a 20px indent, the browser's own markers.
  ul: (props) => {
    const { className, rest } = splitProps(props);
    return <ul className={mergeClassName(`list-disc space-y-0.5 pl-5 ${BLOCK_GAP}`, className)} {...rest} />;
  },
  ol: (props) => {
    const { className, rest } = splitProps(props);
    return <ol className={mergeClassName(`list-decimal space-y-0.5 pl-5 ${BLOCK_GAP}`, className)} {...rest} />;
  },
  // NOT the callout's 3px accent edge (design grammar: "belongs to callouts/notices and
  // nothing else") -- a plain 2px edge in the strong rule colour, with the text muted.
  blockquote: (props) => {
    const { className, rest } = splitProps(props);
    return <blockquote className={mergeClassName(`border-l-[2px] border-rule-strong pl-3 text-muted ${BLOCK_GAP}`, className)} {...rest} />;
  },
  hr: (props) => {
    const { className, rest } = splitProps(props);
    return <hr className={mergeClassName("my-3 border-rule", className)} {...rest} />;
  },
  // GFM tables (cheap to include per the task's own "if cheap" clause): hairline borders in
  // `border-rule`, wrapped so a wide table scrolls its own axis instead of blowing out the
  // transcript's reading column (`Transcript.tsx`'s reading width).
  table: (props) => {
    const { className, rest } = splitProps(props);
    return (
      <div className={`overflow-x-auto ${BLOCK_GAP}`}>
        <table className={mergeClassName("border-collapse", className)} {...rest} />
      </div>
    );
  },
  th: (props) => {
    const { className, rest } = splitProps(props);
    return <th className={mergeClassName("border border-rule px-2 py-1 text-left font-semibold", className)} {...rest} />;
  },
  td: (props) => {
    const { className, rest } = splitProps(props);
    return <td className={mergeClassName("border border-rule px-2 py-1", className)} {...rest} />;
  },
  p: (props) => {
    const { className, rest } = splitProps(props);
    return <p className={mergeClassName(BLOCK_GAP, className)} {...rest} />;
  },
};

/** `text` is already `sanitize(..., "prose").text` -- see this module's header doc. A
 * synchronous component (`react-markdown`'s own doc on `Markdown`/`ReactMarkdown`: "This is a
 * synchronous component"; no `useEffect`/`useState`, unlike `MarkdownHooks`), which is what lets
 * `Markdown.test.ts` call it as a plain function and inspect the returned element tree with no
 * renderer and no jsdom (Global Constraint 13). */
export function Markdown({ text }: { readonly text: string }): ReactElement {
  return (
    <ReactMarkdown remarkPlugins={[remarkGfm]} components={components}>
      {text}
    </ReactMarkdown>
  );
}
