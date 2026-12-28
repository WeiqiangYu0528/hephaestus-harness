// Work groups: the transcript's collapse of consecutive tool calls into ONE row such as "Read
// files, Ran commands" (docs/plans/ui-mac-native-plan.md D6, following t3code's work groups --
// `t3code/apps/web/src/components/chat/MessagesTimeline.logic.ts` ~665-770). Pure functions over
// `ChatItem[]`: no React, no DOM, no IO. `ui/Transcript.tsx` renders what these decide, and
// `workGroups.test.ts` pins every decision directly (Global Constraint 13: this project's vitest
// runs in node with no DOM, so logic worth testing lives in a module like this one).
//
// What a group is NOT: it never replaces the tool cards. `Transcript.tsx` keeps every card
// mounted inside the group (collapsed with the `hidden` attribute, never conditional rendering),
// so each card's `data-chat-kind`, `data-tool-name` and `data-tool-state` stay in the DOM for the
// e2e suite and for anything else that reads them.
import type { ChatItem, ToolCard } from "../runtime/store";

/** A `tool` row of the chat projection -- the only kind a work group holds. */
export type ToolItem = Extract<ChatItem, { kind: "tool" }>;

/** What `Transcript` draws, in order: a lone item, or a work group holding a run of tool rows.
 * `id` is the first tool row's own call id (see {@link groupWork} for why not its `seq`). */
export type RenderUnit =
  | { readonly kind: "item"; readonly item: ChatItem }
  | { readonly kind: "work"; readonly id: string; readonly items: readonly ToolItem[] };

/** The `task` tool's name. PROVENANCE: `crates/core/src/config.rs::TASK_TOOL_NAME` -- a Rust
 * `core` constant, not reachable from `web/` as a shared value, so it is restated here exactly as
 * `projection/chat.ts` restates it where it stashes a `task` call's description. */
const TASK_TOOL_NAME = "task";

/** Whether a tool card is a `task` (subagent) card, which is never grouped and renders as its own
 * compact card. Matches on the tool NAME as well as on `child`: `child` stays `null` from the
 * moment the call is dispatched until its `ChildSpawned` lands (and for good when the spawn was
 * refused, so a `task` call that never spawned anything still reads as a `task` card), and a card
 * that was grouped one render and ungrouped the next, when its child arrived, would jump on
 * screen. A non-null `child` only ever belongs to a `task` call (`ToolCard.child`'s own doc), so
 * the name test subsumes it; both are checked so a card carrying a child can never be grouped
 * whatever its name says. */
export function isTaskCard(card: ToolCard): boolean {
  return card.name === TASK_TOOL_NAME || card.child !== null;
}

function isGroupable(item: ChatItem): item is ToolItem {
  return item.kind === "tool" && !isTaskCard(item.card);
}

/** Collapses `items` into render units. A RUN is a maximal sequence of consecutive groupable
 * `tool` items; every other item -- a `task` card, `workspace_snapshotted`, `hook_settled`, a
 * skill note, a message, a notice, anything -- ends the run and stands alone. A run of length 1 is
 * still a group, so the transcript looks the same whether the agent ran one command or ten.
 *
 * The group's `id` is its first tool's CALL id, not its `seq`: `seq` is the `Seq` of the journal
 * event that put the row there, and every call one `AssistantMessage` declares is projected from
 * that ONE event, so `[bash, task, bash]` declared together would give both runs the same `seq`
 * -- two groups with one id, two React keys that collide, and one open state shared between
 * them. A call id is unique per call and does not change while the run grows at its tail, which
 * is what keeps a group's open state attached to the same group. */
export function groupWork(items: readonly ChatItem[]): RenderUnit[] {
  const units: RenderUnit[] = [];
  let run: ToolItem[] = [];
  const flush = (): void => {
    const first = run[0];
    if (first !== undefined) {
      units.push({ kind: "work", id: first.card.call, items: run });
      run = [];
    }
  };
  for (const item of items) {
    if (isGroupable(item)) {
      // Approval acknowledgements no longer insert a transcript row.
      // Keep each approved command independently expandable through replay.
      const ownRow = item.card.waitingApproval || item.card.approval !== undefined;
      if (ownRow) flush();
      run.push(item);
      if (ownRow) flush();
      continue;
    }
    flush();
    units.push({ kind: "item", item });
  }
  flush();
  return units;
}

type Bucket = "read" | "edit" | "bash" | "search" | "todo" | "memory" | "mcp" | "web" | "websearch" | "ask" | "other";

/** Tool name -> the bucket whose phrase names it. A `Map`, not an object: a tool name is
 * model-chosen text, and `"constructor"` must not resolve to `Object`'s own property. `web` holds
 * the one tool, `webfetch` (webfetch.md §9.2), and `websearch` holds the one tool `websearch`
 * (docs/design/websearch.md) -- its own bucket, because a run that searched and then fetched should
 * say both: the client keys on the tool's NAME string and nothing else, so this needs no wire type
 * and no other file. `ask` holds the one tool `ask_user` (the ask_user spec, 2026-10-06), the same
 * way: a tool name restated here, never a Rust constant shared with it. */
const BUCKET_OF: ReadonlyMap<string, Exclude<Bucket, "other">> = new Map([
  ["read", "read"],
  ["write", "edit"],
  ["edit", "edit"],
  ["bash", "bash"],
  ["grep", "search"],
  ["glob", "search"],
  ["todo", "todo"],
  ["memory", "memory"],
  ["mcp_search", "mcp"],
  ["mcp_call", "mcp"],
  ["webfetch", "web"],
  ["websearch", "websearch"],
  ["ask_user", "ask"],
]);

/** The two tenses a group's label is written in: `present` ("Reading files") while any call of the
 * group is still running, `past` ("Read files") once it has settled. */
type Tense = "present" | "past";

/** `[one, many]` per bucket and tense, chosen by how many calls fell in the bucket. A bucket whose
 * two forms are equal (`Searched`, `Updated the plan`, `Updated memory`) has no plural. `other` is
 * not here: its singular names the tool and its plural cannot, see {@link workLabel} and
 * {@link OTHER_VERB}.
 *
 * PROVENANCE: NONE -- display copy. The past tense is the restyle's own (the reference screenshot's
 * "Read files, Ran commands", docs/plans/ui-mac-native-plan.md D6); the present participle is the
 * 2026-10-01 polish pass's, from the coordinator's screenshot review: a group that is still running
 * should not read as finished. The `web` row (`Fetched a page` / `Fetched pages`, `Fetching a page` /
 * `Fetching pages`) is the same copy in the same two tenses for the same reason, as written in
 * docs/design/webfetch.md §9.2 (2026-10-02, webfetch-plan.md Task 15). The `websearch` row
 * (`Searched the web` / `Ran web searches`, `Searching the web` / `Running web searches`) is
 * docs/design/websearch.md's own copy (2026-10-03), in the same two tenses and for the same reason;
 * it is deliberately not `Searched`, which is `grep`/`glob`'s phrase for the local tree. The `ask`
 * row (`Asked you a question` / `Asked you questions`, `Asking you a question` / `Asking you
 * questions`) is the ask_user spec's own copy (2026-10-06), in the same two tenses for the same
 * reason: the call stays `running`, and the present participle with it, for as long as the person
 * has not answered. */
const PHRASES: { readonly [T in Tense]: { readonly [K in Exclude<Bucket, "other">]: readonly [one: string, many: string] } } = {
  past: {
    read: ["Read a file", "Read files"],
    edit: ["Edited a file", "Edited files"],
    bash: ["Ran a command", "Ran commands"],
    search: ["Searched", "Searched"],
    todo: ["Updated the plan", "Updated the plan"],
    memory: ["Updated memory", "Updated memory"],
    mcp: ["Used an MCP tool", "Used MCP tools"],
    web: ["Fetched a page", "Fetched pages"],
    websearch: ["Searched the web", "Ran web searches"],
    ask: ["Asked you a question", "Asked you questions"],
  },
  present: {
    read: ["Reading a file", "Reading files"],
    edit: ["Editing a file", "Editing files"],
    bash: ["Running a command", "Running commands"],
    search: ["Searching", "Searching"],
    todo: ["Updating the plan", "Updating the plan"],
    memory: ["Updating memory", "Updating memory"],
    mcp: ["Using an MCP tool", "Using MCP tools"],
    web: ["Fetching a page", "Fetching pages"],
    websearch: ["Searching the web", "Running web searches"],
    ask: ["Asking you a question", "Asking you questions"],
  },
};

/** The verb of the `other` bucket, per tense: `Using <name>` / `Using tools` while the group runs,
 * `Used <name>` / `Used tools` once it has settled. Same provenance as {@link PHRASES}. */
const OTHER_VERB: { readonly [T in Tense]: string } = { past: "Used", present: "Using" };

/** What {@link workLabel} needs to know about the group beyond its calls. */
export interface WorkLabelOptions {
  /** Whether any call of the group is still running -- `workState(items).running`, which includes a
   * call waiting on an approval (see {@link WorkState}). A running group's label is in the present
   * participle; a settled one's is in the past tense. */
  readonly running: boolean;
}

/** `workLabel`'s default: a settled group, which is the label every caller got before the label
 * had a tense. */
const SETTLED: WorkLabelOptions = { running: false };

/** The group header's label: one verb phrase per kind of work, in order of first appearance,
 * joined with ", " (`Read files, Ran commands`). Singular vs plural is decided per phrase by how
 * many calls share it, so `write` and `edit` count together (`Edited files`), as do `grep` and
 * `glob` (`Searched`) and `mcp_search` and `mcp_call` (`Used MCP tools`).
 *
 * THE TENSE belongs to the whole group, not to each phrase: while ANY call is running every phrase
 * is in the present participle (`Reading files, Running a command`), and once none is it settles
 * into the past tense (`Read files, Ran a command`). A header that says "Ran" over a spinner says
 * the work is done while it is still going on.
 *
 * Every tool name this catalog does not know falls in ONE `other` bucket: `Used <name>` while it
 * is a single call, `Used tools` once there are several -- a plural cannot carry a name, so the
 * bucket spans names. The returned text can hold a model-chosen tool name; the caller sanitizes
 * it before rendering, as it does every other string a model wrote. */
export function workLabel(items: readonly ToolItem[], { running }: WorkLabelOptions = SETTLED): string {
  if (items.some(({ card }) => card.waitingApproval)) return "Waiting for approval";
  if (items.length > 0 && items.every(({ card }) => card.state.kind === "skipped")) {
    return items.length === 1 ? (items[0]?.card.name === "bash" ? "Command" : "Tool request") : "Tool requests";
  }
  const tense: Tense = running ? "present" : "past";
  let partialSearch = false;
  const buckets = new Map<Bucket, { count: number; firstName: string }>();
  for (const { card } of items) {
    if (card.state.kind === "ok" && card.state.partialSearch) partialSearch = true;
    const bucket = BUCKET_OF.get(card.name) ?? "other";
    const seen = buckets.get(bucket);
    if (seen === undefined) {
      buckets.set(bucket, { count: 1, firstName: card.name });
    } else {
      seen.count += 1;
    }
  }
  const phrases: string[] = [];
  for (const [bucket, { count, firstName }] of buckets) {
    if (bucket === "other") {
      phrases.push(count === 1 ? `${OTHER_VERB[tense]} ${firstName}` : `${OTHER_VERB[tense]} tools`);
    } else {
      const [one, many] = PHRASES[tense][bucket];
      phrases.push(count === 1 ? one : many);
    }
  }
  // The individual tool card is normally collapsed when the work settles.
  const label = phrases.join(", ");
  return partialSearch ? `${label} · some paths were unreadable` : label;
}

/** Waiting keeps a group expanded, with a static icon and a request for action. */
export interface WorkState {
  readonly waitingApproval?: boolean;
  readonly running: boolean;
  readonly failed: number;
  readonly skipped: number;
}

/** Folds the group's cards' own `state.kind` -- the field `data-tool-state` is written from. */
export function workState(items: readonly ToolItem[]): WorkState {
  let running = false;
  let failed = 0;
  let skipped = 0;
  for (const { card } of items) {
    switch (card.state.kind) {
      case "running":
        running = true;
        break;
      case "failed":
        failed += 1;
        break;
      case "skipped":
        skipped += 1;
        break;
      case "ok":
        break;
    }
  }
  const waiting = items.some(({ card }) => card.waitingApproval);
  return { running, failed, skipped, ...(waiting ? { waitingApproval: true } : {}) };
}

/** Whether a group opens on its own: while any call is running (which includes one waiting on
 * approval), and whenever something failed or was skipped, because those are the cards a person
 * has to read. An all-`ok` group stays collapsed to its one line. */
export function autoOpen(state: WorkState): boolean {
  return state.running || state.failed > 0 || state.skipped > 0;
}

/** The open state a group renders: the person's own choice once they have toggled it, the
 * automatic rule until then. `null` is "never toggled". After a toggle the person's choice wins
 * for good -- a later failure does not reopen a group they closed. */
export function resolveOpen(userChoice: boolean | null, state: WorkState): boolean {
  return userChoice ?? autoOpen(state);
}

/** The header's failure suffix, `" · 2 failed"`, or `""` when nothing failed. */
export function failedSuffix(failed: number): string {
  return failed > 0 ? ` · ${failed} failed` : "";
}

/** Whether the muted "Thinking…" line shows at the end of the transcript: the turn is running
 * but nothing on screen already says what it is doing. The newest item decides --
 *   - streaming reply text, or streamed thinking (which draws its own "Thinking…" row), says it;
 *   - a running tool call says it (the group's spinner);
 *   - a `compacting` placeholder says it, in words ("compacting context…"): this line would be a
 *     second, vaguer spinner under the honest one, which is the lying spinner `ChatItem`'s own
 *     `compacting` doc rules out.
 * Anything else -- a finished tool call, a finished message, a pending user echo, an empty
 * streaming placeholder -- is the gap between one model request and the next, and the line fills
 * it. */
export function showThinkingIndicator(items: readonly ChatItem[], running: boolean): boolean {
  if (!running) {
    return false;
  }
  const newest = items[items.length - 1];
  if (newest === undefined) {
    return true;
  }
  if (newest.kind === "streaming") {
    return newest.text.length === 0 && newest.thinking.length === 0;
  }
  if (newest.kind === "tool") {
    return newest.card.state.kind !== "running";
  }
  return newest.kind !== "compacting";
}
