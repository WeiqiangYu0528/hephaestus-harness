// Renders GFM markdown for ASSISTANT prose only -- `Transcript.tsx`'s `AssistantProseText`
// is the one caller (web-client.md §11.2, reopened 2026-08-30: the maintainer's own screenshot
// evidence showed `**Ingest**`/`` `raw/` ``/`- ` rendering as literal punctuation, which is a
// legibility bug, not a feature request the old "not rendered in v1" ruling anticipated).
// User turns and origin notes are UNCHANGED -- they keep `Transcript.tsx`'s plain `ProseText`
// path, deliberately: "what you typed is what you see" is the point of a user's own turn, not
// a limitation to lift.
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

/** design grammar (docs/plans/ui-redesign-plan.md "Design grammar"): inline code + fenced code
 * in `font-label` on `bg-surface-well`, `rounded-chip`. Applied to EVERY `<code>` uniformly --
 * inline and fenced alike share the one hast tag, and `react-markdown`'s `Components` map gives
 * this override no parent pointer to tell them apart (the "inline" boolean prop `react-markdown`
 * passed before v9 is gone; distinguishing by presence of a `language-*` className is unsound,
 * since a FENCED block with no language annotation also carries no className). The `pre`
 * override below resets these same four properties back off on the fenced case with `!`
 * (important) utilities, rather than the reverse (styling `pre` and leaving inline `code` bare)
 * -- CSS load order between two same-specificity utility classes is not something this file
 * wants to depend on, and an explicit `!` reset is what removes that dependency. */
const CODE = "rounded-chip bg-surface-well px-1 py-0.5 font-label text-[0.9em]";

/** Fenced blocks additionally get padding and horizontal scroll (design grammar), and MUST stay
 * start-aligned even under "workbench daylight"'s (light theme's) justified `--prose-align`
 * (design grammar's own carve-out -- code is data, not prose, and justifying a command would
 * insert stretched gaps into it). The
 * `[&>code]:!...` resets undo `CODE`'s inline-chip box on the nested `<code>` this `<pre>` always
 * wraps (mdast-util-to-hast never emits a bare `<pre>` for anything but a fenced/indented code
 * block), so the box is drawn exactly once, on the `<pre>`, never twice. */
const PRE =
  "overflow-x-auto rounded-chip bg-surface-well px-3 py-2 font-label text-[0.85em] leading-[1.5] [text-align:start] [&>code]:!rounded-none [&>code]:!bg-transparent [&>code]:!p-0 [&>code]:!text-[1em]";

const HEADING = "font-display text-strong font-semibold";

/** h1 in a chat bubble should read like a section heading, ~17-20px (design grammar: "not a
 * poster") -- h1 sits at the top of that range and each smaller level steps down by 1px rather
 * than the browser's usual jump to a much larger `2em`, since six drastically different heading
 * sizes inside one ~700px column would look like six different fonts, not a hierarchy. */
const HEADING_SIZE: Record<"h1" | "h2" | "h3" | "h4" | "h5" | "h6", string> = {
  h1: "text-[19px]",
  h2: "text-[18px]",
  h3: "text-[17px]",
  h4: "text-[16px]",
  h5: "text-[15px]",
  h6: "text-[15px]",
};

function heading(level: keyof typeof HEADING_SIZE): ComponentType<JSX.IntrinsicElements["h1"] & ExtraProps> {
  const Tag = level;
  const own = `${HEADING} ${HEADING_SIZE[level]}`;
  return (props) => {
    const { className, rest } = splitProps(props);
    return <Tag className={mergeClassName(own, className)} {...rest} />;
  };
}

/** The design-grammar components map (docs/plans/ui-redesign-plan.md "Design grammar"; the
 * per-element rules that section names explicitly). Everything NOT listed here (`p`'s own tag,
 * `em`, `li` beyond the list-level spacing) renders through `react-markdown`'s own intrinsic-tag
 * default, which is a bare element with no className -- exactly the "normal markers and sane
 * spacing" the grammar asks lists to keep, and prose's own `text-body`/`--prose-align` already
 * rides down from the `PROSE` wrapper `Transcript.tsx` renders this whole tree inside, since none
 * of these intrinsic tags set their own `color`/`text-align`. */
const components: Components = {
  code: (props) => {
    const { className, rest } = splitProps(props);
    return <code className={mergeClassName(CODE, className)} {...rest} />;
  },
  pre: (props) => {
    const { className, rest } = splitProps(props);
    return <pre className={mergeClassName(PRE, className)} {...rest} />;
  },
  a: (props) => {
    const { className, rest } = splitProps(props);
    return <a className={mergeClassName("text-accent underline underline-offset-2", className)} target="_blank" rel="noreferrer noopener" {...rest} />;
  },
  h1: heading("h1"),
  h2: heading("h2"),
  h3: heading("h3"),
  h4: heading("h4"),
  h5: heading("h5"),
  h6: heading("h6"),
  ul: (props) => {
    const { className, rest } = splitProps(props);
    return <ul className={mergeClassName("list-disc space-y-0.5 pl-5", className)} {...rest} />;
  },
  ol: (props) => {
    const { className, rest } = splitProps(props);
    return <ol className={mergeClassName("list-decimal space-y-0.5 pl-5", className)} {...rest} />;
  },
  // NOT the callout's 3px accent edge (design grammar: "belongs to callouts/notices and
  // nothing else") -- a plain 2px rule-colored edge, per the task's own binding.
  blockquote: (props) => {
    const { className, rest } = splitProps(props);
    return <blockquote className={mergeClassName("border-l-[2px] border-rule pl-3 text-muted", className)} {...rest} />;
  },
  hr: (props) => {
    const { className, rest } = splitProps(props);
    return <hr className={mergeClassName("border-rule", className)} {...rest} />;
  },
  // GFM tables (cheap to include per the task's own "if cheap" clause): hairline borders in
  // `border-rule`, wrapped so a wide table scrolls its own axis instead of blowing out the
  // ~700px column (`Transcript.tsx`'s reading width).
  table: (props) => {
    const { className, rest } = splitProps(props);
    return (
      <div className="overflow-x-auto">
        <table className={mergeClassName("border-collapse", className)} {...rest} />
      </div>
    );
  },
  th: (props) => {
    const { className, rest } = splitProps(props);
    return <th className={mergeClassName("border border-rule px-2 py-1 text-left font-label text-[0.85em]", className)} {...rest} />;
  },
  td: (props) => {
    const { className, rest } = splitProps(props);
    return <td className={mergeClassName("border border-rule px-2 py-1", className)} {...rest} />;
  },
  p: (props) => {
    const { className, rest } = splitProps(props);
    return <p className={mergeClassName("[&:not(:last-child)]:mb-2", className)} {...rest} />;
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
