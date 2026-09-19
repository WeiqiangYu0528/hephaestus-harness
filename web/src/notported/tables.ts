// web-client-plan.md Task 17: the `PORTED`/`NOT_PORTED` tables (web-client.md §9's ruling).
// Content walked from tui-crate.md §5.3's command list, §5.5's deferral list, and
// §5.1/§5.2/§5.8's affordances, exactly as web-client.md §9's own two tables enumerate them --
// with ONE row moved against that draft: `/model` (`web-client.md §9`'s own anticipation --
// "Returns with `models/list`" -- landed before this client, Amendment 3), so it is PORTED here,
// not NOT_PORTED. This is the row expiring as designed, not a contradiction (Task 17's own
// text).
//
// `PORTED` names each affordance's web form; `NOT_PORTED` names each one's reason. The
// `Exclude`/`Record` shape below is what makes BOTH failure modes a compile error:
//   - an entry present in both tables is an EXCESS PROPERTY on `NOT_PORTED`'s `Record`
//     (`Exclude<TuiAffordance, keyof typeof PORTED>` no longer contains that key), and
//   - an entry present in NEITHER table fails `NOT_PORTED`'s `Record` for the opposite reason
//     (a required key is simply missing).
// `tables.test.ts` re-asserts both at RUNTIME (a loosened annotation -- `Record<string, string>`
// -- would still typecheck, so the type-level brace alone is not enough; Global Constraint
// 16(d)'s belt-and-braces, ported from the closed-surface census pattern to this table).
import { ALL_TUI_AFFORDANCES } from "./affordances";
import type { TuiAffordance } from "./affordances";

/** PROVENANCE: NONE -- not a measured value, a closed list walked from tui-crate.md §5.3/§5.5/
 * §5.1/§5.2/§5.8 and web-client.md §9's own two tables (this file's header doc). Thirty-five of
 * the forty-nine affordances (permission-modes-plan.md Task 9 widens both the numerator and the
 * denominator by one, most recently: `key:shift-tab-mode` is a BRAND NEW hand-declared key
 * affordance -- Task 10's own future TUI keybinding, permission-modes.md §12.2's Ruling P14 --
 * landed straight into `PORTED` rather than `NOT_PORTED`, the same "widen the denominator" shape
 * `/compact`/`/skills`/`/skill` below already established, applied to a KEY affordance instead of
 * a generated slash command this time; gui.md §8 item 8's UI half, 2026-09-19, moved
 * `key:overlay-d-delete` in from `NOT_PORTED` before that -- see that row's own comment below;
 * observability-plan.md Task 5 moved `/export` in from `NOT_PORTED`
 * too, per Amendment 3 -- see that row's own comment below; skills-plan.md Task 14/17 widened
 * both the numerator and the
 * denominator by two: `Command::Skills`/`Command::Skill` widened `TUI_SLASH_COMMANDS`, and
 * skills.md §10.1's own ruling -- "the web client gets both affordances in the same change" --
 * lands them straight into `PORTED` rather than `NOT_PORTED`, the same "widen the denominator"
 * shape batch E8 used below, applied to this table instead this time): the twenty-six
 * web-client.md §9 names directly, plus the mouse-support inversion (§9: "the inversion row is
 * included, labelled as one"), plus `/model` moved in from `NOT_PORTED` per Amendment 3 (see
 * this file's own header doc), plus `behavior:streaming-markdown` moved in from `NOT_PORTED`
 * 2026-08-30 (a SECOND inversion, same shape as mouse-support: tui-crate.md §5.5 still defers
 * the TUI's own markdown rendering,
 * `crates/tui` is untouched by this change, but web-client.md §11.2's OTHER reason for the web
 * client's own non-rendering -- "it is the HTML sink §7.3 S6 removes" -- turned out to be
 * avoidable, not inherent: `react-markdown` renders to React elements with no raw-HTML plugin
 * installed, so §7.3 S6 stays true without markdown staying unrendered), plus `/compact`
 * (compaction-plan.md Task 13, compaction.md §9.1: the TUI's `Command` enum widened by one
 * variant, so `TUI_SLASH_COMMANDS` widened by one too -- the "widening the denominator" shape
 * `key:overlay-d-delete` above already established, applied to `PORTED` rather than
 * `NOT_PORTED` this time since compaction.md §9.1 ships `/compact` in BOTH clients), plus
 * `/skills` and `/skill` (skills-plan.md Task 14/17, same shape again), plus `key:shift-tab-mode`
 * (permission-modes-plan.md Task 9, same shape a third time). Each value names the
 * web form -- the SAME column §9's own table carries. */
export const PORTED = {
  // --- generated slash commands (6 of the 12 -- the rest are NOT_PORTED below) ---
  "/sessions": "the always-visible sidebar, §6.2",
  "/new": "survives as a command, §6.4",
  "/status": "status-bar popover, §6.4",
  "/model": "the model-picker chain in the status popover (Amendment 3 landed `models/list` before this client; §9's own draft anticipated exactly this row expiring)",
  // `turn/compact { session, range: null, strategy: null }` on the ordinary slot -- the
  // harness owns the cut (compaction.md §6.1) -- rendering every `CompactionOutcome` variant
  // as its own chat notice (`compactionOutcomeSentence`, `runtime/reducer.ts`) plus the
  // "compacting" in-progress placeholder (`projection/chat.ts`) while a pass runs. Shipped in
  // both clients deliberately (compaction.md §9.1: "shipping it into only one of two clients
  // would half-end it").
  "/compact": "the composer's own `/compact`, issuing `turn/compact` and rendering the outcome sentence + the compacting placeholder, compaction.md §9.1",
  // observability-plan.md Task 5 (observability.md §4.7, §12 Amendment 3): the row's stated
  // NOT_PORTED reason names `log/export`, which left the wire at gateway-crate.md §9
  // (`PROTOCOL_VERSION` 2->3, with a tripwire test) -- and the TUI's own `/export` has since
  // paged `log/events` from `Seq(0)` and written the file client-side, exactly the mechanism the
  // trace pane's own `Session log ⤓` button now uses (`runtime/reducer.ts`'s
  // `export_session_log` case). Both clauses of the old NOT_PORTED reason were already dead --
  // `log/export` names a method that no longer exists, and the objection it raised (a
  // client-supplied SERVER-side path) is not one a browser download has at all -- Amendment 3's
  // own finding, recorded as stale rather than smuggled in as a consequence of this move. The
  // staleness predates this item; this row simply stops repeating it.
  "/export": "the trace pane's `Session log ⤓` button -- pages `log/events` from `Seq(0)` and writes the file client-side (observability.md §4.7; Amendment 3: `log/export` left the wire at gateway-crate.md §9, and the TUI's own `/export` already does exactly this)",
  "/help": "shortcut sheet, §6.4",
  // skills-plan.md Task 14/17: both TUI skill affordances are PORTED in the same change
  // that adds them to the TUI (skills.md §10.1's own ruling: "the web client gets both
  // affordances in the same change"). `Command::Skills` widened `TUI_SLASH_COMMANDS` by two
  // rows -- the same "widening the denominator" shape `/compact` used above -- landed here
  // ahead of Task 16/17's composer wiring so the `Exclude`/`Record` proof below compiles the
  // moment the generated file does; Task 16/17 fills in the composer's own `/` menu and
  // `skill/list` plumbing without needing to revisit this table.
  "/skills": "the composer's `/` menu, populated from `skill/list` (`Capability::Skills`-gated, greyed entries carry their skip reason), skills.md §10.2",
  "/skill": "the same `/` menu resolving a chosen (or typed) name to one `SkillInvocation` on `turn/submit`, no other content, skills.md §7.1/§7.2/§10.2",
  // --- key affordances (8 -- key:shift-tab-mode joins the other seven, permission-modes-plan.md Task 9) ---
  "key:enter-send": "same, §6.3",
  "key:esc-close-overlay": "same, §6.3",
  "key:esc-interrupt": "same, plus a visible Stop button",
  "key:overlay-enter-switch": "sidebar row click, same three-request chain",
  "key:overlay-n-new": "/new and the sidebar button",
  "key:overlay-c-close": "sidebar close action",
  // gui.md §8 item 8's UI half (landed 2026-09-19), the row expiring exactly the way `/model`
  // and `/export` already did (this table's own header doc): `session/delete` RE-BUCKETED into
  // `SLOT_BOUND` (`runtime/methods.ts`), and the sidebar row grew a two-step inline delete
  // affordance (`ui/Sidebar.tsx`'s `data-session-delete` control) -- reachable by mouse or
  // keyboard, available for an open or a closed session (gui.md §7.4: hiding a closed session is
  // the common case). `NOT_PORTED`'s own former row for this key named gui.md §133's ruling as
  // the reason; that ruling is superseded here, not silently dropped (see `tables.test.ts`'s own
  // "moved from NOT_PORTED to PORTED" describe block, the same shape `/model`'s row already set).
  "key:overlay-d-delete": "the sidebar row's own delete affordance -- a two-step inline confirm (never the browser's `confirm()`), `data-session-delete`/`-confirm`/`-cancel`, available for an open or closed session, gui.md §8 item 8's UI half (landed 2026-09-19)",
  // permission-modes-plan.md Task 9 (permission-modes.md §12.1's Ruling P13): the composer
  // strip's own mode chip (`ui/ModeChip.tsx`, `data-mode-chip`/`data-mode`/`data-mode-pending`),
  // to the left of the model chip -- click or keyboard (Enter/Space, a plain `<button>`) toggles
  // Ask <-> Plan, disabled while the ordinary slot is busy. `Shift+Tab` is the TUI's OWN
  // keybinding for the identical toggle (permission-modes.md §12.2's Ruling P14, Task 10 -- not
  // yet landed at the time this row is written; the web form exists first and this row is what
  // keeps Task 10 from needing to touch this table at all).
  "key:shift-tab-mode": "the composer strip's mode chip (`ui/ModeChip.tsx`) -- click or keyboard toggles ask <-> plan, disabled while the ordinary slot is busy, permission-modes.md §12.1",
  // --- behaviour affordances (17) ---
  "behavior:chat-first-entry": "same, §6.1 -- no gate screen",
  "behavior:continue-resume": "the default on load, §6.1",
  "behavior:mid-turn-steer": "submit while running, when Steering is served",
  "behavior:approval-modal-args-first": "composer takeover, §7",
  "behavior:chat-item-projection": "§5.2",
  "behavior:tool-cards-in-place": "§5.3a",
  "behavior:stream-delta-accumulation": "§5.3b",
  "behavior:local-echo-reconciliation": "§5.3c",
  "behavior:thinking-dimmed": "§5.2",
  "behavior:journal-hidden-default": "§5.4",
  "behavior:shadow-one-line-notice": "§5.4",
  "behavior:preamble-session-started": "§5.2",
  "behavior:spinner-elapsed": "status bar, §6.2",
  "behavior:token-totals": "status bar",
  "behavior:capability-gating-both-directions": "§7.4",
  "behavior:no-provider-notice": "§8.1",
  // The inversion (tui-crate.md §5.5 defers mouse support because "mouse capture also breaks
  // terminal-native select-and-copy, a real cost for zero benefit today" -- a browser has no
  // such cost, so pointer interaction is ported here, with the TUI's own reasoning named so a
  // reader can see it was checked, not skipped).
  "behavior:mouse-support": "ordinary pointer interaction (click, drag-select, native copy) works throughout -- the TUI defers this because mouse capture there breaks terminal-native select-and-copy (tui-crate.md §5.5); a browser pays no such cost",
  // The second inversion (web-client.md §11.2, reopened 2026-08-30): assistant/streaming prose
  // now renders GFM markdown via `react-markdown`+`remark-gfm` (`ui/Markdown.tsx`), with no
  // raw-HTML plugin installed -- so it renders to React elements, never through an HTML string,
  // and Global Constraint 22's "no HTML sink" ban stays exactly as true as it was when nothing
  // was rendered at all. `crates/tui` is untouched; the TUI's own `tui-crate.md §5.5` deferral
  // (rendering machinery for bursty streaming events) still stands on the TUI side.
  "behavior:streaming-markdown":
    "assistant/streaming prose renders GFM markdown (bold/italic/inline code/fenced code/lists/headings/links/blockquotes/tables) via react-markdown+remark-gfm, `ui/Markdown.tsx` -- no raw-HTML plugin is installed, so Global Constraint 22's ban on an HTML sink stays true; user turns and origin notes are unaffected (still plain text). tui-crate.md §5.5 still defers the TUI's OWN markdown rendering -- unlike `/model`, this is an inversion like `behavior:mouse-support`, not an expired row",
} as const satisfies Partial<Record<TuiAffordance, string>>;

/** PROVENANCE: NONE -- not a measured value, a closed list; same source as `PORTED` above.
 * Fourteen of the forty-nine affordances (the denominator widened to forty-six when `/compact`
 * joined `PORTED` above, compaction-plan.md Task 13, again to forty-eight when `/skills`/
 * `/skill` joined `PORTED` too, skills-plan.md Task 14/17, and again to forty-nine when
 * `key:shift-tab-mode` joined `PORTED` too, permission-modes-plan.md Task 9 -- this table's own
 * count is unchanged all three times, since none of the three additions landed here; `/export`
 * then MOVED OUT to
 * `PORTED`, observability-plan.md Task 5, per Amendment 3 -- see that row's own comment; most
 * recently `key:overlay-d-delete` MOVED OUT to `PORTED` too, gui.md §8 item 8's UI half,
 * 2026-09-19, the fourth row now to expire this exact way): web-client.md §9's seventeen rows,
 * minus `/model` (moved to `PORTED` above), minus `behavior:streaming-markdown` (moved to
 * `PORTED` above, 2026-08-30 -- see that table's own comment), minus `/export` (moved to
 * `PORTED` above, observability-plan.md Task 5), minus `key:overlay-d-delete` (moved to
 * `PORTED` above, gui.md §8 item 8's UI half). Each value is
 * the REASON -- never empty (`tables.test.ts`'s own runtime assertion), because an empty string
 * would be a row without one (Task 17's own text, quoting gui.md §4.3: "turns drift into a
 * reviewed decision"). */
export const NOT_PORTED = {
  // --- generated slash commands (5 of the 12 -- `/compact` is PORTED above) ---
  "/context": "inspector, not in gui.md §1.4's slice",
  "/log": "inspector; the REPL keeps the conformance-tool job (cli-crate.md §4.1)",
  "/seq": "inspector; the provenance walk is the REPL's",
  "/wire": "inspector; not in the slice. `/log` and `/seq` are absent for the same reason",
  "/quit": "a tab has no terminal to restore",
  // --- key affordances (5 -- key:overlay-d-delete moved to PORTED, gui.md §8 item 8's UI half) ---
  "key:alt-left-right": "the browser textarea owns editing; re-implementing readline over it fights the platform",
  "key:kill-to-eol": "same as word-wise cursor motion -- the textarea owns editing",
  "key:history-up-down": "collides with cursor movement in a multiline composer; browser undo covers the recovery case",
  "key:pgup-pgdn": "native scrolling; binding them would steal a key the platform owns",
  "key:bracketed-paste": "terminal-only concept",
  // --- behaviour affordances (5) ---
  "behavior:log-append-fallback": "a wire-only client must not mint event drafts; the composer is capability-gated instead (§6.4, Global Constraint 3)",
  "behavior:configurable-themes": "one deliberate palette first (design.md 1.7). The palette follows prefers-color-scheme; that is not a theme system",
  "behavior:split-panes": "design.md 4.4's linear ruling and gui.md §4.4; §3.6 makes it pointless before concurrent turns exist",
  // Load-bearing beyond bookkeeping (Task 17's own text): the EXPIRY CONDITION lives in the
  // reason string itself, so this row cannot silently keep being true once virtualisation
  // lands -- a reader (or a future task) sees the condition, not just the current verdict.
  "behavior:search-in-scrollback": "the browser's own find works on the rendered transcript -- while v1 does not virtualise. If virtualisation lands, this row's reason expires and the row must be re-decided (spec §13 Q6)",
} as const satisfies Record<Exclude<TuiAffordance, keyof typeof PORTED>, string>;

/** The runtime belt to the type-level `Exclude`/`Record` brace above (Global Constraint 16(d)'s
 * pattern, applied here rather than to a `SurfaceEvent`/`JournalEvent`-shaped closed set): a
 * loosened annotation on either table (`Record<string, string>`) would still typecheck, so
 * these checks re-derive both properties from the VALUES at runtime, independent of whatever
 * the type annotations currently say. `tables.test.ts` is what actually calls this and asserts
 * on it -- kept here, alongside the tables, so it travels with them if either changes shape. */
export function partitionInvariants(): { readonly overlap: readonly string[]; readonly missing: readonly string[]; readonly emptyReasons: readonly string[] } {
  const portedKeys = new Set(Object.keys(PORTED));
  const notPortedKeys = new Set(Object.keys(NOT_PORTED));
  const overlap = [...portedKeys].filter((k) => notPortedKeys.has(k));
  const missing = ALL_TUI_AFFORDANCES.filter((a) => !portedKeys.has(a) && !notPortedKeys.has(a));
  const emptyReasons = [
    ...Object.entries(PORTED).filter(([, v]) => v.trim().length === 0).map(([k]) => `PORTED.${k}`),
    ...Object.entries(NOT_PORTED).filter(([, v]) => v.trim().length === 0).map(([k]) => `NOT_PORTED.${k}`),
  ];
  return { overlap, missing, emptyReasons };
}
