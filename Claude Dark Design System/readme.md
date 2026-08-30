# Claude Dark — Design System

**Claude Dark** is the visual language of a small family of self-contained, single-file **interactive study artifacts**: long-form explanatory pages about hard computer-science papers, where every idea the prose asserts has a demo beside it you can run, break, and re-run. The three things the brand is for, in its own words: **blogs**, **interactive diagrams**, **active learning**.

It reads like a dark-mode letterpress essay — warm near-black paper, warm off-white serif headings, one terracotta accent — and behaves like a lab bench: nothing auto-plays, everything is clickable, and finishing a demo marks that section "mastered" in the rail.

## Sources this system was built from

Mounted read-only codebase `artifact1/` — five sibling artifacts, each a complete standalone HTML page with an identical inline token block:

| File | Page |
| --- | --- |
| `artifact1/lec2-threads-rpc.html` | Threads & RPC, From First Principles |
| `artifact1/lec3-gfs.html` | GFS, From First Principles |
| `artifact1/lec4-paxos.html` | Paxos, From First Principles |
| `artifact1/lec5-raft.html` | Raft, From First Principles |
| `artifact1/mapreduce-deep-dive.html` | MapReduce, From First Principles |

No Figma file, no repository, no design-system definition, and **no logo or brand imagery of any kind** was provided. Every colour, size, radius and duration in `tokens/` is copied verbatim from those files' `:root` blocks — nothing was rounded or invented. Where the brand mark would go, the system renders the page title in serif type (see `Sidebar`); this is what the source itself does.

## Products / surfaces

There is exactly one surface: **the interactive note page**. It is a single scrolling document with a fixed left rail, a hero, and 6–14 numbered sections. It has no login, no navigation between pages, no chrome. See `ui_kits/interactive-notes/`.

---

## CONTENT FUNDAMENTALS

**Voice.** A brilliant TA who respects you. Explanatory but never soft; it makes claims and then defends them. Sentences are often long and clause-heavy, broken up by short declaratives that land the point: *"Split brain."* / *"That's this lecture."*

**Person.** Second person for instructions to the reader — *"Drag the slider"*, *"Try it with two servers"*, *"Be honest about what that buys you."* First-person plural for shared reasoning — *"We'd prefer an automated scheme"*, *"what we're building toward."* Never first-person singular. The system never speaks as a brand or a product.

**Casing.** Sentence case everywhere in prose and headings — *"A machine will fail. Keep serving anyway."* Never title case. UPPERCASE is reserved for mono micro-labels: eyebrows (*"03 — CAPACITY STORY"*), stat labels (*"METADATA AT THE MASTER"*), badges (*"PRIMARY"*).

**Headings** are assertions or questions, not topics. *"Why 64 MB chunks?"*, *"Component failure is the norm, not the exception"*, *"Keeping three replicas from disagreeing"* — never *"Chunk sizing"*.

**Eyebrows** always carry a two-digit index and an em-dash gloss: `01 — Why does Google need its own filesystem?`. Hero kickers use a middle dot: `Interactive companion · Lecture 5`.

**Punctuation.** Em dashes carry the rhythm and are used freely. Middle dots (·) separate metadata. Curly quotes for quoted material; `<b>` for the load-bearing term in a sentence, `<i>` for the word being stressed. Callouts open with a bolded lead-in and a colon: **"Why the master isn't a bottleneck:"**.

**Numbers and units** are always exact and always spaced: *64 MB*, *16 TB*, *9.2 s*, *3–5 replicas*. Percentages and counts are tabular mono.

**Honesty is a house rule.** The copy names what a mechanism does *not* buy you — *"Replication is good against fail-stop failures… It is much weaker against bugs and operator error."* Demos are labelled *"✕ The naive scheme (not what GFS does)"*. Feedback after a quiz is candid, not congratulatory: *"Solid. Re-skim whichever ones you missed."* The completion toast is a flat *"All sections mastered — nice work."*

**Copy the source cites its sources.** Every page opens and closes with a provenance line naming the exact files and paper it was built from.

**No emoji. Ever.** Not in copy, not in headings, not as icons. Unicode control glyphs (▶ ✓ ✕ ⚠) are functional, not decorative.

---

## VISUAL FOUNDATIONS

**Palette.** Warm dark, single accent. Three surfaces: page `#131210`, raised `#1A1917`, inset well `#1E1C19` — separated by roughly 4% lightness, so hierarchy comes from the 1px rule between them, not from contrast. Ink is warm off-white at three strengths (`#F5F2EB` / `#E7E3DA` / `#A29B8F`). One accent: terracotta `#E08A5E`, hovering to `#F0A47C`. Status is olive `#B3BE7A` and rose `#E08585` — deliberately *not* saturated green/red, so they sit inside the warm palette. Syntax highlighting adds exactly two more hues (blue `#8AB4D6`, orchid `#C99FD1`); keywords reuse the brand accent.

**Type.** One webfont plus two system stacks: **Source Serif 4** for display (falling back to the system serif stack), sans and mono from the system. Serif for display (headings, big numbers, quotes, flip-card fronts), sans for body and UI, mono for every label, eyebrow, badge, tick and data value. Headings are 600 with negative tracking (-0.02em at h1, -0.014em at h2); body is 400/17px at 1.7 line-height; the reading measure is capped at 40rem for ledes and 58rem for the column. `text-wrap: balance` on headings, `pretty` on prose. Two sizes shrink below 52rem.

**Spacing.** 4px base, doubling: 4/8/12/16/24/32/48/64/96. Sections get 64px of vertical padding and a 1px top rule. Within a section the rhythm is fixed: eyebrow → 8px → h2 → 12px → lede → 32px → content.

**Backgrounds.** Flat colour only. **No images, no photography, no illustration, no gradients, no texture, no noise, no patterns** — the source contains not one raster asset. The only non-flat fill in the entire system is a 45° repeating-linear-gradient hatch used to mark padding bytes in one diagram.

**Cards** are the raised surface, a 1px `#2C2A26` rule, 8px radius, 24px padding, and **no shadow**. Elevation *is* the rule. The one exception is the completion toast, which floats on `0 8px 24px rgba(0,0,0,.18)` — the only shadow in the system.

**Corners.** 8px for cards, panels and code; 6px for buttons, inputs and small chips; 4px for inline code and badges; fully rounded (999px) for tags and pills.

**Borders** do the work: 1px subtle rules for structure, 2px strong rules for nodes holding shared state, dashed strong rules for network lanes and "bucket" containers, and a single 3px terracotta left edge — which belongs to the **Callout** and nothing else.

**Tinting instead of filling.** State is shown by mixing the state colour into the raised surface: `color-mix(in srgb, var(--accent) 12%, var(--bg-raise))`, 14% for good/bad. Borders take the full-strength colour. This is the most characteristic move in the system.

**Animation.** Short, plain `ease`, no bounce, no spring, no stagger. 150ms for hover and step dots, 200ms for node state changes, 300ms for accordions, 550ms for a packet crossing a lane or a bar growing (those use `linear`). Entry animations exist only for chips (`translateY(4px)` + fade over 300ms) and the toast. `prefers-reduced-motion` collapses every duration to 0.01ms. **Nothing auto-plays.**

**Hover.** Ghost buttons and rows fill with the well colour and take the strong rule; solid buttons lighten to `--accent-hover`; interactive cells and options swap their border to accent. Nothing scales, nothing lifts, nothing changes opacity on hover.

**Press.** There is no press state on buttons — no shrink, no darken. The only transform in the system is `scale(1.06)` pulsing a shared-state box when two threads touch it.

**Disabled** is `opacity: .4` plus `cursor: not-allowed` — never a greyed-out palette.

**Focus** is `2px solid var(--accent)` with a 2px offset and 2px radius, globally, via `:focus-visible`.

**Transparency and blur.** None. No backdrop-filter, no frosted panels, no protection gradients, no glass. Overlapping content is avoided rather than blurred; the toast sits on an opaque surface with a visible border.

**Fixed elements.** Exactly one: the 240px left rail, full height, own scroll, with a 1px right rule. Below 900px it becomes a horizontal scrolling strip at the top and the progress block disappears. Nothing else is sticky.

**Imagery.** There is none, so there is no imagery vibe to match. If imagery ever enters this system it should be warm, low-contrast and grainy rather than glossy — but treat that as an open question for the brand owner, not an established rule.

**Data display.** Numbers are serif and bold; their labels are mono uppercase. One chart type only: horizontal capsule bars, label left in sans, value right in mono, animating their width. No axes, gridlines or legends anywhere.

---

## ICONOGRAPHY

**There is no icon set.** No SVG sprite, no icon font, no PNG glyphs, no Lucide/Heroicons/Feather — the source pages ship zero image and zero icon assets, and `assets/` is therefore empty by design rather than by omission.

Everything an icon would do is done by a **Unicode glyph set in the text font**, sitting inline in button and heading text with no bounding box, no circle, no fixed size:

| Glyph | Meaning |
| --- | --- |
| ▶ | play a simulation slowly |
| ▶\| | step one beat forward |
| ◀ | step one beat back |
| ⏮ | restart the demo |
| ✓ | the correct / real scheme |
| ✕ | the naive / wrong scheme |
| ⚠ | a bad outcome banner |
| ⚡ | a network cut in a diagram |
| ⌄ | accordion chevron |
| · | metadata separator |
| — / – | em dash in prose, en dash in ranges |

**Emoji are never used.** Not in copy, not in cards, not as bullets.

Diagram "art" is not drawn either: architecture figures are composed from bordered `NodeBox` divs, dashed CSS lanes, and an 11px absolutely-positioned dot that animates its `left`. The one exception in the source is a hand-authored inline `<svg>` graph of crawlable pages in `lec2-threads-rpc.html`, whose nodes are plain `<circle>` + `<text>` styled entirely by the tokens above — SVG is used as a layout tool there, not as illustration.

**If you need an icon and none of the glyphs above fits: ask, don't invent.** Adding an icon library would be a change to the brand, not an implementation detail.

---

## Index

**Root**
- `styles.css` — the single entry point consumers link. Import lines only.
- `readme.md` — this file.
- `SKILL.md` — Agent-Skills wrapper so this folder works as a Claude Code skill.
- `thumbnail.html` — homepage tile.
- `assets/` — **intentionally empty.** The sources contain no logo, imagery or icon assets. Do not fabricate any.

**`tokens/`** — `typography.css`, `colors.css`, `spacing.css`, `radius-shadow.css`, `motion.css`, `semantic.css` (aliases + tint recipes), `base.css` (element resets).

**`guidelines/`** — 19 specimen cards feeding the Design System tab: Colors (surfaces, ink, accent, semantic, lines, syntax), Type (display, body, mono, scale), Spacing (scale, layout frame, section rhythm), Brand (corners, elevation, accent left edge, motion, interaction states, iconography).

**`components/`** — 28 primitives in 6 groups. Every directory has a `*.card.html` specimen.
- `layout/` — `Sidebar`, `Hero`, `Section` (+ `Subhead`, `Grid`), `Card` (+ `Shell`), `Footer`
- `controls/` — `Button` (+ `ButtonRow`), `StepDots`, `Pills`, `RangeControl`
- `feedback/` — `Callout`, `Banner`, `ProgressBar`, `Toast`, `ScoreCard`
- `data/` — `StatCard` (+ `StatRow`, `StatGrid`), `BarChart`, `DataTable`, `CodeBlock` (+ `Tok`), `PullQuote`
- `learning/` — `MCQ`, `FlipCard`, `PrincipleCard`, `Accordion`
- `diagram/` — `NodeBox`, `SeqDiagram`, `Chip` (+ `ChipRow`), `Badge`, `StatusGrid` (+ `EventLog`)

**`ui_kits/interactive-notes/`** — the full note-page recreation. `index.html` mounts it; see that folder's README.

**`templates/lecture-note/`** — "Interactive lecture note" starting template (`LectureNote.dc.html`): rail, hero, two demo sections and a self-test, ready to retitle and fill. Loads this system via `ds-base.js`.

### Intentional additions
The source is a set of finished pages, not a component library, so the inventory above was derived by grouping the repeated CSS blocks that appear across all five files. Three items are conveniences rather than distinct source patterns, and are flagged as such:
- `Shell` / `Grid` / `Subhead` — extracted from `.wrap--shell`, `.grid2`/`.grid3` and `h3` so consumers don't hand-roll the reading column.
- `EventLog` — the `.faillog` block, generalised beyond the failure simulator.
- `Tok` — a span wrapper for the `.tok-*` syntax classes; the source applies them by hand.

Nothing else was added. There is deliberately **no** Avatar, Tooltip, Tabs, Modal, Nav or Toast-stack — the source defines none of them.

### Known gaps / open questions
- **Fonts.** The source artifacts specify no webfonts — only system stacks. **Source Serif 4** has since been added as the shipped display serif (`tokens/fonts.css`, Google Fonts variable, 400–700), with the original `ui-serif, "Iowan Old Style", …, Georgia` stack kept behind it as fallback, so pages render as the source did if the font fails to load. Sans and mono remain system stacks by design. Swap the `@import` in `tokens/fonts.css` for self-hosted woff2 files to drop the third-party request.
- **No logo, no imagery.** Confirmed absent from all five sources; nothing was drawn or approximated.
