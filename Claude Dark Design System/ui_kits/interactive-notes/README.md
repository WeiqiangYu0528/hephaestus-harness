# UI kit — Interactive Notes

A recreation of the one surface this brand ships: a single-page interactive lecture note. Source artifacts: `artifact1/lec2-threads-rpc.html`, `lec3-gfs.html`, `lec4-paxos.html`, `lec5-raft.html`, `mapreduce-deep-dive.html`.

## Files
- `index.html` — mounts the whole page; open it directly.
- `NoteApp.jsx` — page shell: sidebar rail, hero, section stack, footer, mastery toast.
- `HookSection.jsx` — section 01: fleet failure simulator (StatusGrid + EventLog).
- `ReadPathSection.jsx` — section 02: six-step click-through read path (StepDots + SeqDiagram).
- `ChunkCalcSection.jsx` — section 03: chunk-size calculator (RangeControl + StatCard) and throughput bars.
- `ReviewSection.jsx` — sections 04–06: failure accordion, principles, recall cards, self-test.

## Structure of a note page
1. Fixed 240px sidebar: serif brand, numbered nav, mastery progress.
2. Hero: mono kicker, serif h1, lede, "How to use this page" callout, sources line.
3. 6–14 numbered sections, each one eyebrow, then h2, then lede, then a single interactive Card.
4. Failure accordion, then principles, then recall cards, then self-test.
5. Footer naming the source files. Toast when every section is mastered.

## Interaction rules copied from the source
- Nothing auto-plays. Every simulation is behind a ▶ button.
- Playing a demo to completion marks its section mastered; the sidebar entry turns terracotta.
- Walkthroughs are step-addressable — dots stay clickable and keep an accent ring once visited.
- A verdict Banner appears only after a demo resolves, never before.
