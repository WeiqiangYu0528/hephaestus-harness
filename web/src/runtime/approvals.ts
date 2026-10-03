// The approval queue's pure state machine (web-client-plan.md Task 13; spec §7.1, §7.4, §7.5;
// gui.md §4.5; server-crate.md §6.4.5a). The direct port of
// `crates/tui/src/screens/approval.rs`'s `PendingApproval`/`handle_key`/`answer`/
// `decision_label` plus `crates/tui/src/app.rs`'s inbound gate on `approval/request` and
// `approval/resolved` (`app.rs:970-976`, ported VERBATIM per Global Constraint 2). Pure --
// `runtime/reducer.ts` is the only caller, exactly like `runtime/entry.ts`'s relationship to it
// (Global Constraint 20: the reducer is pure, and every helper it calls stays pure too).
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { ApprovalId } from "../wire/generated/ApprovalId";
import type { ApprovalPrompt } from "../wire/generated/ApprovalPrompt";
import type { SessionId } from "../wire/generated/SessionId";
import type { ToolCallId } from "../wire/generated/ToolCallId";

/** `crates/tui/src/screens/approval.rs:39-49`'s `PendingApproval`, member for member. */
export interface PendingApproval {
  readonly approval: ApprovalId;
  readonly session: SessionId;
  readonly prompt: ApprovalPrompt;
}

/** Front-first, exactly like the Rust `Vec<PendingApproval>` it ports (`session.rs:67`): index
 * `0` is the one on screen, everything after it is "+N queued". A plain array, never a queue
 * class of its own -- Global Constraint 9's own reasoning (no ordering that reaches a rendered
 * string may come from anything but an explicit array), and there is nothing here a `Map`/`Set`
 * would help with. */
export type ApprovalQueue = readonly PendingApproval[];

export function initialApprovalQueue(): ApprovalQueue {
  return [];
}

/** The human label for a decision (`approval.rs:87-96`'s `decision_label`, ported verbatim,
 * including the two terminal outcomes the client never SENDS but must still be able to NAME --
 * `cancelled`/`timed_out` arrive only via a journal `ApprovalDecided` naming someone else's
 * outcome, never via this client's own keypress). A total record (Constraint 16(a)'s style),
 * not a switch, since `ApprovalDecision` has no generated `kinds.ts` array to census against. */
const DECISION_LABEL: { readonly [K in ApprovalDecision]: string } = {
  allow_once: "allowed once",
  allow_always: "allowed always",
  deny: "denied",
  cancelled: "cancelled",
  timed_out: "timed out",
};

export function decisionLabel(decision: ApprovalDecision): string {
  return DECISION_LABEL[decision];
}

export interface GateOutcome {
  readonly queue: ApprovalQueue;
  /** Set when the inbound gate refused the datum -- rendered as a banner, never a modal
   * (Global Constraint 2). `null` when the gate passed. */
  readonly banner: string | null;
}

/** THE §4 GATE ON THE INBOUND PATH (`app.rs:970-976`, `an_unadvertised_approval_request_is_
 * refused_and_never_prompts`, ported verbatim): a server that never advertised `Approvals` has
 * no business driving a takeover over this transcript. Refused LOUDLY (a banner naming the
 * capability), and the prompt is NEVER queued -- not even to answer it "denied" automatically,
 * because queuing it at all would be the hole this gate exists to close from the other side. */
export function requestApproval(
  queue: ApprovalQueue,
  approval: ApprovalId,
  session: SessionId,
  prompt: ApprovalPrompt,
  approvalsServed: boolean,
): GateOutcome {
  if (!approvalsServed) {
    return {
      queue,
      banner: `server sent approval/request for ${String(approval)} without advertising the Approvals capability — refusing to prompt`,
    };
  }
  return { queue: [...queue, { approval, session, prompt }], banner: null };
}

export interface ResolvedOutcome extends GateOutcome {
  /** `true` iff the dismissed id was the FRONT of the queue -- the one actually on screen. A
   * queued-but-never-shown entry silently disappearing needs no notice (the human never saw
   * it); the one currently answering a takeover getting pulled out from under them does. */
  readonly wasOpen: boolean;
}

/** THE SAME GATE, ON THE DISMISSAL SIDE (protocol-amendments-gui.md §5.3, Global Constraint 2):
 * a server that never advertised `Approvals` may not dismiss a prompt either. Passed the gate:
 * the matching id is removed (a SILENT no-op for an unknown id -- `approval/resolved` may
 * legitimately name an approval this connection was sent before it unsubscribed, spec §1.5's
 * rejected-alternative 3, so an unmatched id is never an error). */
export function resolveApproval(queue: ApprovalQueue, approval: ApprovalId, approvalsServed: boolean): ResolvedOutcome {
  if (!approvalsServed) {
    return {
      queue,
      banner: `server sent approval/resolved for ${String(approval)} without advertising the Approvals capability — refusing to dismiss`,
      wasOpen: false,
    };
  }
  const wasOpen = queue[0]?.approval === approval;
  return { queue: queue.filter((p) => p.approval !== approval), banner: null, wasOpen };
}

/** Case (b) of spec §7.5's "two clients, one approval": an `ApprovalDecided` JOURNAL event
 * (already gated by `Approvals` at the capability level the same way every journal event is --
 * this client never subscribes to a stream from a server it has not passed `initialize` gates
 * against, so there is no separate inbound-gate test for this path the way there is for the two
 * notification methods above) naming a call this queue is still holding. Matched by
 * `ToolCallId`, not `ApprovalId` (`crates/events/src/journal.rs`'s `ApprovalDecided.call` -- the
 * journal vocabulary never carries the protocol-side `ApprovalId` at all), removed wherever it
 * sits in the queue -- front or merely queued -- with the same "was it open" distinction
 * {@link resolveApproval} makes. */
export function dismissDecided(queue: ApprovalQueue, call: ToolCallId): { readonly queue: ApprovalQueue; readonly wasOpen: boolean } {
  const wasOpen = queue[0]?.prompt.call === call;
  return { queue: queue.filter((p) => p.prompt.call !== call), wasOpen };
}

export interface AnswerOutcome {
  readonly queue: ApprovalQueue;
  readonly approval: ApprovalId;
}

/** `approval.rs:73-85`'s `answer`, ported: pops the FRONT prompt (opening the next queued one
 * merely by virtue of index `0` changing -- there is no separate "open" pointer to move) and
 * hands back the id an `ApprovalResponse` control frame answers. `null` when the queue is
 * already empty (a stray key with nothing to answer -- unreachable through the UI, since the
 * takeover renders only when the queue is non-empty, but a defensive no-op rather than a throw).
 *
 * THE ENTRY LEAVES THE QUEUE HERE, not when the `ApprovalRecorded` reply arrives
 * (`approval.rs:69-71`'s own doc, verbatim reasoning): the answer is already on the wire the
 * moment this returns, so leaving the takeover up until the reply lands would invite a second
 * answer to an approval the server has already consumed. */
export function answerFront(queue: ApprovalQueue): AnswerOutcome | null {
  const front = queue[0];
  if (front === undefined) {
    return null;
  }
  return { queue: queue.slice(1), approval: front.approval };
}

/** The four-key vocabulary the takeover answers on (`approval.rs:55-65`'s `handle_key` --
 * `Enter`/`Cmd+Enter` are deliberately absent, per Task 13's own ruling that no button is focused
 * and no key defaults to a decision). Every other key is a quiet no-op. `null` for a key with no
 * meaning here.
 *
 * ALLOW ONCE VERSUS ALLOW ALWAYS IS DECIDED BY `shift`, NOT BY THE LETTER'S CASE (adversarial
 * review B, 2026-10-01). The Rust original keys off the character (`Char('a')` / `Char('A')`),
 * which is right in a terminal and wrong in a browser: with Caps Lock on, a bare `a` arrives as
 * `event.key === "A"`, so a person who only meant "yes, once" granted a standing permission. A
 * browser says whether Shift is actually down (`KeyboardEvent.shiftKey`), so the letter either
 * way answers allow-always only with it: `a`/`A` without Shift is allow once, with Shift allow
 * always. `d` and `Escape` keep their meaning unchanged (`D` -- Shift+d, or `d` under Caps Lock --
 * still means nothing, the safe answer to an ambiguous keypress). */
export function decisionForKey(key: string, shift: boolean): ApprovalDecision | null {
  switch (key) {
    case "a":
    case "A":
      return shift ? "allow_always" : "allow_once";
    case "d":
    case "Escape":
      return "deny";
    default:
      return null;
  }
}

/** The browser modifier keys `ui/ApprovalTakeover.tsx`'s document-level listener reads off a
 * real `KeyboardEvent` -- pulled out as data so the exhaustive key×modifier sweep Global
 * Constraint 2 asks for (`approvals_unserved_produces_no_approval_effect_for_any_key`,
 * `app.rs:2157`, restated for a browser's own modifier vocabulary) can run with no DOM at all. */
export interface KeyModifiers {
  readonly ctrl: boolean;
  readonly meta: boolean;
  readonly alt: boolean;
  /** `KeyboardEvent.shiftKey`. Unlike the three above it never blocks an answer; it CHANGES one:
   * it is what makes `a` allow-always instead of allow-once ({@link decisionForKey}). */
  readonly shift: boolean;
}

/** `decisionForKey`, gated by modifiers: Ctrl/Cmd/Alt held with ANYTHING is a quiet no-op --
 * Ctrl+A/Cmd+A ("select all") must not be read as "allow once" merely because `event.key`
 * reports the same letter a bare `a` keypress would, and Ctrl+C (copy) must reach the browser
 * untouched. Shift is NOT in that list on purpose: Shift+a is exactly how a real keyboard types
 * "Allow Always" -- blocking Shift would make that combination unreachable, not safer. It is
 * passed through instead, as the one modifier that picks between the two allow answers. */
export function decisionForKeyEvent(key: string, modifiers: KeyModifiers): ApprovalDecision | null {
  if (modifiers.ctrl || modifiers.meta || modifiers.alt) {
    return null;
  }
  return decisionForKey(key, modifiers.shift);
}

// ---------------------------------------------------------------------------------------
// argument_lines / wrap (`crates/tui/src/screens/approval.rs:861-905`, ported): the WHAT --
// the tool name's own argument, in full, wrapped rather than truncated (spec §7.2 item 2, S7).
// `ui/ApprovalTakeover.tsx` is the only caller; kept here, not inline in the component, so it
// stays a pure function `sanitize.test.ts`'s own reassembly style can test with no DOM at all.
// ---------------------------------------------------------------------------------------

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/** Greedy word wrap to `width` columns, hard-splitting a token longer than the whole width (a
 * URL, a base64 blob) rather than letting it run off screen (`approval.rs:889-905`'s `wrap`,
 * ported). TOTAL BY CONSTRUCTION: every character of `text` appears in the output -- the
 * property this panel needs (S7: nothing truncates), and the one `sanitize.test.ts`'s own
 * `reassemble` helper proves for the sanitizer's escape markers. `width` floors at 8, matching
 * the Rust source's own floor (a terminal narrower than that would make wrapping meaningless). */
export function wrap(text: string, width: number): string[] {
  const floor = Math.max(width, 8);
  const out: string[] = [];
  let current = "";
  for (let word of text.split(/\s+/).filter((w) => w.length > 0)) {
    // A single token wider than the line: emit full-width chunks until it fits.
    while (Array.from(word).length > floor) {
      if (current.length > 0) {
        out.push(current);
        current = "";
      }
      const chars = Array.from(word);
      out.push(chars.slice(0, floor).join(""));
      word = chars.slice(floor).join("");
    }
    if (current.length === 0) {
      current = word;
    } else if (Array.from(current).length + 1 + Array.from(word).length <= floor) {
      current = `${current} ${word}`;
    } else {
      out.push(current);
      current = word;
    }
  }
  // `out.length === 0` covers a genuinely blank input line: `text.split("\n")` in
  // `argumentLines` below must not DROP a blank line (that would be its own kind of
  // truncation), so an empty `text` still yields one empty line rather than zero.
  if (current.length > 0 || out.length === 0) {
    out.push(current);
  }
  return out;
}

/** The argument text a human actually has to read (`approval.rs:864-882`'s own split: extraction
 * is separated from wrapping HERE, not in the Rust source, specifically so
 * `ui/ApprovalTakeover.tsx` can run this text through `sanitize(_, "strict")` BEFORE wrapping --
 * sanitizing after would risk splitting an escape marker across two wrapped lines, or pushing a
 * line past its width budget by the marker's own extra characters). Per-tool, because the
 * argument that matters differs by tool and burying it in pretty JSON is its own kind of hiding:
 * `bash` is its whole `command`, the file tools are their `path`, `webfetch` is its `url`,
 * `websearch` is its `query`, and anything else -- INCLUDING a call whose expected argument is
 * missing or not a string -- falls
 * back to pretty-printed JSON, which is honest for a tool this client has never heard of (test 9:
 * "a malformed bash call degrades to JSON rather than to nothing").
 *
 * THE `webfetch` ARM RETURNS THE URL VERBATIM AND NEVER PARSES IT (webfetch.md §9.2). The
 * browser's URL parser and the server crate's (`hephaestus_fetch::parse`) could disagree about
 * the host, and a card that names a different host than the one being approved is the worst
 * possible bug in an approval surface -- so there is no parser call here, no normalising, no
 * trimming: what the model wrote is what the person reads, and `sanitize` (strict) sees it
 * unrewritten. The same reasoning places the SCOPE "Allow always" pins -- the host, and the port
 * when it is not the scheme's default (webfetch.md §6.3, coordinator ruling R4, 2026-10-02) -- in
 * the server's summary, shown whole on the card's policy line: the server's `WebApprovals` writes
 * it with the one parser, and a client cannot work a port out without parsing the URL. This arm
 * mirrors the `"webfetch"` arm webfetch-plan.md Task 16 adds to `argument_lines` in
 * `crates/tui/src/screens/approval.rs`: a port that gains an arm its source lacks has drifted
 * (webfetch.md §9.3).
 *
 * THE `websearch` ARM RETURNS THE QUERY VERBATIM, UNTRIMMED (docs/design/websearch.md). The query
 * is the text the model is about to send to a third party, which is what the person is approving,
 * so it is shown as written -- `sanitize` (strict) still sees it unrewritten and escapes anything
 * invisible. `max_results` changes how much comes back, not what leaves, so it is not on the card.
 * The same "a port that gains an arm its source lacks has drifted" rule: `argument_lines` in
 * `approval.rs` gains the identical arm. */
export function singleArgumentText(name: string, args: unknown): string {
  if (name === "bash" && isRecord(args) && typeof args.command === "string") {
    return args.command;
  }
  if ((name === "read" || name === "write" || name === "edit") && isRecord(args) && typeof args.path === "string") {
    return args.path;
  }
  if (name === "webfetch" && isRecord(args) && typeof args.url === "string") {
    return args.url;
  }
  if (name === "websearch" && isRecord(args) && typeof args.query === "string") {
    return args.query;
  }
  return JSON.stringify(args, null, 2);
}

/** `argument_lines` (`approval.rs:871-882`, ported): {@link singleArgumentText} then
 * {@link wrap}, unchanged for a caller that does not need to sanitize in between. Nothing here
 * truncates; overlong text WRAPS. */
export function argumentLines(name: string, args: unknown, width: number): string[] {
  return singleArgumentText(name, args)
    .split("\n")
    .flatMap((line) => wrap(line, width));
}

// `ARGUMENT_BLOCK_STYLE` moved to `../constants.ts` (F8 fix, adversarial review 2026-08-29):
// its own `maxHeight: "16em"` is exactly the kind of numeric/threshold value Global Constraint
// 8 requires to live in the one auditable constants module, and it was the literal offender the
// review named ("ARGUMENT_BLOCK_STYLE's maxHeight:16em live outside constants.ts"). Re-exported
// here, unchanged, so every existing import site in this module's own tree keeps working.
export { ARGUMENT_BLOCK_STYLE } from "../constants";
