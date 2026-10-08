// The composer (Task 10's minimal version, REPLACED by Task 13/14's own rulings): a genuine
// multiline `textarea` -- a browser textarea already owns editing, so re-implementing the TUI's
// readline over it fights the platform for no gain (Task 14's own header text). While a turn is
// running, typing is always allowed (spec §8.2): a submit becomes either a `turn/steer` or a
// visibly queued line, decided by `runtime/reducer.ts`'s own three-way branch -- this component
// only ever dispatches the SAME `submit_turn` intent either way, exactly like Task 10's original
// did, so none of that branching lives here.
//
// Task 13's own ruling (spec §7.1): a pending approval REPLACES this component entirely --
// `ui/App.tsx` is the one place that decides whether `Composer` or `ApprovalTakeover` renders,
// so this file has no approval-awareness of its own at all. What it DOES have, since adversarial
// review B (2026-10-01), is a draft that outlives it: the text in the box is not this component's
// own state any more. It is a controlled `draft` / `onDraftChange` pair, supplied by a
// {@link DraftStore} that `ui/App.tsx` creates and keeps (see {@link DraftComposer}) -- so a
// half-typed steer is still there when the takeover goes away and the composer comes back, instead
// of vanishing with the unmounted state.
//
// THE macOS-NATIVE CARD (docs/plans/ui-mac-native-plan.md T6): one large rounded card
// (`--surface-card`, a hairline border, the soft composer shadow), centred in the transcript's own
// 800px column. Inside it, top to bottom: the pre-send attachment strip when there is one, the
// borderless textarea, and a single bottom row -- the `+` attach button, the model picker
// (`ui/ModelChip.tsx`), the permission dropdown (`ui/ModeChip.tsx`), the context ring, and at the
// far right the round Send/Steer and Stop buttons. The ring (`ContextRing`, below) replaced the
// horizontal bar gauge; every decision it makes is in `ui/ring.ts` and `ui/heat.ts` (pure, tested
// with no DOM), and only its markup is here. Nothing about the `/` menu, `decideEnterAction`, the
// Enter/Escape ordering, the paste/drop paths or the queued-submit contract changed with the
// restyle: the same elements, the same accessible names, the same `data-*` hooks.
//
// The 2026-09-04 batch (the maintainer's ask: "when we drop an image, can we review it like
// ChatGPT / Claude Code desktop does?") widens paste-to-attach three ways -- drag-and-drop onto
// this form, a file-picker button (the `+`), and a pre-send preview strip above the textarea --
// while staying INSIDE `runtime/reducer.ts`'s existing contract (one `blob/put` at a time through
// the ordinary slot, refusals unchanged). All three input methods decode down to the SAME
// `PastedImage` shape and dispatch the SAME `paste_image` event this file already had -- the
// reducer has no way to tell which produced it, and does not need to (`runtime/reducer.ts`'s own
// updated header comment on that case). The preview strip's own decision (empty/uploading/staged,
// per image) lives in `ui/attachment.ts`, the same "pure decision file beside the component that
// renders it" split `ui/heat.ts` already established one file over.
//
// The 2026-09-19 multi-image batch widens all three input methods again, from ONE file per
// gesture to N: a multi-select in the file picker (`<input multiple>`), every image file in one
// paste's `clipboardData`/one drop's `dataTransfer`, not only the first. Each decoded image still
// dispatches its OWN `paste_image` event, in the SAME order it was found -- `runtime/store.ts`'s
// own doc on `dispatch` is what makes looping safe: `update` applies synchronously on every call,
// so N sequential dispatches from one `Promise.all` resolution stage N entries in the reducer's
// `pendingAttachments`, in that exact order, with no interleaving possible from anything else.
import type { ChangeEvent, ClipboardEvent, DragEvent, KeyboardEvent, ReactElement } from "react";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";

import { BUILTIN_SLASH_VERBS, turnRunningPlaceholder } from "../runtime/store";
import type { SkillsCatalog, ThinkingView } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { AttachmentStripItem, AttachmentStripState } from "./attachment";
import type { HeatInput, HeatReading } from "./heat";
import { heatReading, tokenReadout } from "./heat";
import { ICON_SIZE, ICON_STROKE, IconClose, IconImage, IconPlus, IconSend } from "./icons";
import { ModeChip } from "./ModeChip";
import { ModelChip } from "./ModelChip";
import type { RingTone } from "./ring";
import { RING_CENTER, RING_RADIUS, RING_SIZE, RING_STROKE, dashFor, dashedTrackFor, ringAriaLabel, ringFor, ringTitle } from "./ring";
import { buildSkillMenuEntries, catalogChanged, fillTextFor, selectableIndices, SkillMenu } from "./SkillMenu";
import { StopButton } from "./StopButton";
import { ThinkingChip } from "./ThinkingChip";
import type { ImageRenderContext } from "./Transcript";

/** The draft's own leading slash-command token, lowercased -- `""` before anything is typed
 * after the `/`, `null` when the draft does not start with `/` at all (skills.md §10.2's own
 * trigger: "when the draft starts with `/`"). Only the FIRST whitespace-delimited token is ever
 * used as the menu's filter query -- once arguments follow, the query stays fixed on the command
 * already typed, which is exactly what makes a picked row's own fill text (`/<name> `) filter
 * back down to itself instead of the whole roster. */
function menuQueryFor(text: string): string | null {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("/")) {
    return null;
  }
  const firstToken = trimmed.slice(1).split(/\s/, 1)[0] ?? "";
  return firstToken.toLowerCase();
}

/** `data-turn`'s own two values (`ui/App.tsx`'s `DATA_ATTRIBUTES.turn`, `runtime/reducer.ts`'s
 * `turnIsRunning`) -- named here, not imported from `runtime/store`'s `TurnState`, because this
 * function only ever needs the two-value shape a `boolean` already carries at every call site
 * (`Composer`'s own `running` prop) and Constraint 14 lets `ui/` read `runtime/store`'s exported
 * TYPES freely either way; spelling it out locally keeps this pure function's own signature
 * legible without a reader having to go check what `TurnState` names elsewhere. */
export type ComposerTurnState = "idle" | "running";

/** The primary button's own word (defect fix, coordinator's in-product review, "Recorded, not
 * fixed": "Send stays enabled during a turn (that is how steering works) without saying so.").
 * The composer's `onSubmit` already dispatches the identical `submit_turn` intent either way
 * (this file's own header doc) -- what differs is only the WORD, so the control keeps legible
 * about which of the two things pressing it will actually do: `runtime/reducer.ts`'s own
 * `turnIsRunning` reducer branch turns an ordinary submit into a `turn/steer` the instant a turn
 * is running, and the button should say so rather than keep reading "Send" for an action that no
 * longer sends a first message. Pure and total over the same two-value shape `data-turn` itself
 * carries, so a test can pin the mapping with no DOM (`Composer.test.ts`, mirroring
 * `decideEnterAction`'s own split).
 *
 * The button is a round icon now (docs/plans/ui-mac-native-plan.md T6), so there is no visible
 * text node for the word to live in: `composerActionsFor` carries it as the idle button's
 * tooltip, and the running button's tooltip says the longer thing, "Steer the running turn". The
 * button's `aria-label` (at the call site) stays the SAME string regardless -- a stable
 * accessible name across a state change is the standard a screen-reader user (and any test that
 * looks a control up by role+name) can rely on. */
export function composerPrimaryLabel(turnState: ComposerTurnState): string {
  return turnState === "running" ? "Steer" : "Send";
}

/** The `/` menu's own Enter policy (skills.md §10.2, fixing a 2026-09-03 regression): a fully
 * typed command plus Enter must always execute what the human typed -- the menu claims Enter
 * for a PICK only when the human has explicitly navigated it with an arrow key (or Tab) first.
 * Before this fix, `handleKeyDown` claimed Enter unconditionally whenever the menu was open with
 * a selectable row, which meant a fully typed `/compact`/`/status`/`/help` plus Enter filled the
 * composer with the FIRST matching row's own fill text instead of ever submitting -- the exact
 * shape `compaction.spec.ts`/`sessions.spec.ts` broke on. Pure so the policy itself is testable
 * with no DOM (`Composer.test.ts`, mirroring `SkillMenu.test.ts`'s own style) -- `draft` is
 * threaded through for symmetry with the caller's own state shape even though today's rule does
 * not need its value; a future refinement (e.g. "only pick on an exact, unambiguous match") has
 * somewhere to read it from without a second parameter object. */
export function decideEnterAction({
  menuOpen,
  userNavigated,
}: {
  readonly menuOpen: boolean;
  readonly userNavigated: boolean;
  readonly draft: string;
}): "submit" | "pick" {
  return menuOpen && userNavigated ? "pick" : "submit";
}

// PROVENANCE: NONE -- copy, not a measured or tunable value: the reference screenshot's own
// composer placeholder (docs/plans/ui-mac-native-plan.md T6), shown whenever no turn is running.
export const IDLE_PLACEHOLDER = "Ask the agent to build, fix, or explain…";

/** The textarea's placeholder: the idle sentence above, or -- while a turn is running --
 * `turnRunningPlaceholder` (`runtime/steering.ts`, which owns and tests the wording). Typing while
 * a turn runs STEERS it, and the primary button already reads "Steer" (`composerPrimaryLabel`), so
 * the placeholder says "Steer the agent while it works…" -- it used to state the retired v1 rule
 * and when the turn started ("one turn at a time (v1) -- running since 8:33:53 PM"). Total over
 * the two states, so a test can pin that the running branch is exactly `turnRunningPlaceholder`'s
 * own output and nothing is re-composed here. */
export function placeholderFor(running: boolean): string {
  return running ? turnRunningPlaceholder() : IDLE_PLACEHOLDER;
}

// PROVENANCE: NONE -- copy, the plan's own tooltip for the Steer button (ui-mac-native-plan.md T6).
export const STEER_BUTTON_TITLE = "Steer the running turn";

/** Which of the bottom row's right-hand buttons exist, and in what state -- pure, so a test can
 * pin the whole matrix with no renderer (the same split `composerPrimaryLabel` and
 * `decideEnterAction` take).
 *
 *   - idle: the Send button, always there, enabled only with something to send (a whitespace-only
 *     draft is empty -- `submit` ignores it too);
 *   - running with a draft: the SAME round button, reading Steer -- the submit dispatches the same
 *     `submit_turn` either way, and the reducer decides steer, queue or refuse;
 *   - running with an empty draft: no Send/Steer button at all -- there is nothing to steer with,
 *     and the Stop button is the one control that means something then;
 *   - Stop is independent of all of that, under today's `canStop` condition alone, so Stop and
 *     Steer can show together.
 *
 * `title` is the tooltip (see `composerPrimaryLabel` on why the word lives there now). */
export interface ComposerActions {
  readonly primary: { readonly kind: "send" | "steer"; readonly enabled: boolean; readonly title: string } | null;
  readonly stop: boolean;
}

export function composerActionsFor({
  running,
  canStop,
  draftEmpty,
}: {
  readonly running: boolean;
  readonly canStop: boolean;
  readonly draftEmpty: boolean;
}): ComposerActions {
  if (!running) {
    return { primary: { kind: "send", enabled: !draftEmpty, title: composerPrimaryLabel("idle") }, stop: canStop };
  }
  return { primary: draftEmpty ? null : { kind: "steer", enabled: true, title: STEER_BUTTON_TITLE }, stop: canStop };
}

/** What a pasted image resolves to before it ever reaches the reducer (gui.md §8 item 7, batch
 * G2): browser-only facts `runtime/reducer.ts`'s `paste_image` case cannot compute itself (no
 * `File`/`Blob`/DOM in a pure reducer, Global Constraint 20) -- `decodedByteLength` is the raw
 * `File.size`, exactly what the reducer's own 12 MiB pre-check compares against. */
export interface PastedImage {
  readonly base64: string;
  readonly decodedByteLength: number;
  readonly mime: string;
  readonly width: number;
  readonly height: number;
}

/** RFC 4648 standard-alphabet base64, padded -- `btoa` operates on a "binary string" (one
 * UTF-16 code unit per byte), which is exactly what iterating a `Uint8Array` one byte at a time
 * and mapping each to `String.fromCharCode` produces; a chunked join avoids `apply`'s own
 * argument-count ceiling on a 12 MiB array. Mirrors `crates/cli/src/repl.rs`'s own "hand-rolled
 * rather than a dependency" reasoning (Global Constraint 6) -- `btoa` is already a browser
 * global, so this needs no encoder of its own, only the `Uint8Array` -> binary-string step
 * `btoa` itself does not provide. */
function toBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + CHUNK));
  }
  return btoa(binary);
}

/** Decodes one already-selected image `File` into a {@link PastedImage} -- browser-only work
 * isolated to this single function so the rest of this component -- and every layer-1 test --
 * stays free of it. `null` for a file this browser's own `createImageBitmap` cannot decode
 * (treated as "not an image" rather than surfaced as an error, mirroring the paste path's own
 * long-standing stance: a paste/drop/pick that turns out not to be a real image falls through
 * untouched rather than showing an error for something the human never asked this control to
 * handle). The shared base every one of the three input methods (paste, drag-and-drop, and the
 * file-picker button) bottoms out at, one `File` at a time -- {@link imagesFromDataTransfer} is
 * the paste/drop-specific wrapper that finds every image file inside a `DataTransfer` first and
 * calls this once per file (via {@link imagesFromFiles}); the file-picker's own `<input
 * type="file" multiple>` change handler calls {@link imagesFromFiles} directly, since it already
 * has a `FileList`. */
async function imageFromFile(file: File): Promise<PastedImage | null> {
  if (!file.type.startsWith("image/")) {
    return null;
  }
  let width: number;
  let height: number;
  try {
    const bitmap = await createImageBitmap(file);
    width = bitmap.width;
    height = bitmap.height;
    bitmap.close();
  } catch {
    return null;
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  return { base64: toBase64(bytes), decodedByteLength: bytes.length, mime: file.type, width, height };
}

/** Decodes every image `File` in `files`, in order, dropping any that fail to decode
 * (`imageFromFile`'s own doc on why that is a silent fall-through) -- the shared tail every one
 * of the three input methods (paste, drag-and-drop, the file-picker button) now funnels through,
 * the 2026-09-19 multi-image batch's own widening of what used to be a single `imageFromFile`
 * call per gesture. `Promise.all` decodes concurrently but the RESULT stays in `files`' own
 * order, which is what lets every caller below dispatch `paste_image` once per resolved image
 * and still stage them in the order the human selected/pasted/dropped them. */
async function imagesFromFiles(files: readonly File[]): Promise<PastedImage[]> {
  const decoded = await Promise.all(files.map((file) => imageFromFile(file)));
  return decoded.filter((image): image is PastedImage => image !== null);
}

/** Every image file (if any) a paste or drop carried, in order -- a native `paste` event's own
 * `clipboardData` and a native `drop` event's own `dataTransfer` are both plain `DataTransfer`
 * objects, so this single function serves both `handlePaste` and `handleDrop` below (the
 * "reuse `pastedImageFrom`'s decode path via a shared `imageFromDataTransfer(dt)`" ask the
 * single-image batch's own brief named verbatim -- this IS that function, widened from "the
 * first image file" to "every image file" by the 2026-09-19 multi-image batch). An empty array
 * for a `DataTransfer` carrying no image at all (ordinary text, or only non-image files) --
 * `imageFromFile`'s own doc explains why a non-image entry is a silent fall-through, not an
 * error. */
async function imagesFromDataTransfer(dataTransfer: DataTransfer): Promise<PastedImage[]> {
  const files = [...dataTransfer.items]
    .map((item) => item.getAsFile())
    .filter((candidate): candidate is File => candidate !== null && candidate.type.startsWith("image/"));
  return imagesFromFiles(files);
}

/** Whether a drag/drop event's `DataTransfer.types` set names a file drop worth intercepting --
 * checked BEFORE anything else, both for the drop-target styling (`handleDragOver`) and for the
 * drop handler's own `preventDefault` (`handleDrop`): a drag carrying only text (e.g. dragging a
 * text selection into the textarea) must fall through to the textarea's own default handling
 * completely untouched, never merely decoded-and-found-not-an-image the way a genuine file drop
 * that turns out not to be an image does. Pure and DOM-free -- `types` is `DataTransfer.types`,
 * a plain readonly array of strings by the time it reaches here, never the `DataTransfer`/
 * `DragEvent` itself, so `Composer.test.ts` asserts this directly with no synthetic drag event
 * at all. */
export function isFileDrop(types: readonly string[]): boolean {
  return types.includes("Files");
}

/** The arc's stroke utility per tone -- a total record over the three tones that draw an arc
 * (`unknown` draws none), so a fourth tone is a compile error here rather than a silently
 * unstyled ring. Semantic stroke utilities over the token layer, never a raw colour:
 * `--text-muted` while the window has room, `--live` as it fills (something is happening),
 * `--danger` as the preventive compaction threshold nears. Class strings are written out in full
 * (never assembled at runtime) because Tailwind v4 detects utilities by scanning the source text. */
const RING_ARC_CLASS: { readonly [K in Exclude<RingTone, "unknown">]: string } = {
  idle: "stroke-muted",
  warm: "stroke-live",
  hot: "stroke-danger",
};

/** THE CONTEXT RING (docs/plans/ui-mac-native-plan.md D8/T6; it replaced the horizontal heat
 * gauge) -- a 16px SVG circle with a 2px stroke showing how much of the context window the
 * session has used: a track with an arc over it, drawn clockwise from 12 o'clock. The track is
 * `--text-faint` at FULL opacity (`stroke-faint`). It was `--rule-strong`, a hairline colour about
 * 1.1:1 against the card, so a ring at 0% -- and the dashed one for an unknown window -- could not
 * be seen at all (adversarial review B, 2026-10-01); faint ink is the quietest ink that still
 * reads as a mark. What it shows is decided in `ui/heat.ts` (the reading) and `ui/ring.ts`
 * (fraction, tone, dash arithmetic, wording); this draws that and decides nothing.
 *
 *   - `data-heat-gauge` + `data-heat-state` are the named hooks (Constraint 23 mechanism 3:
 *     Playwright targets attributes, never scraped copy; `compaction.spec.ts` reads both), on
 *     the ring's ROOT, with the values the bar gauge carried.
 *   - With a budget: the arc's length IS `body_tokens / body_budget`, and it transitions over
 *     `--dur-slow`. That transition is the plan's "quench drop -- 300 ms": when a compaction
 *     lands, the arc animates down to the new reading. No keyframes, no JS timer (`scripts/
 *     check_boundaries.py` confines timers to `runtime/`), and `prefers-reduced-motion` already
 *     collapses `--dur-slow` to 0.01 ms in `index.css` -- the reading stays exact either way,
 *     only the travel to it disappears.
 *   - With NO budget (a session on a model with no known context window, or a session with no
 *     token sample yet -- `heat.ts`'s `usable()` gate needs both): a DASHED, empty track and no
 *     arc. The dashes are the point -- an unfilled solid track looks like a reading of zero, and
 *     this ring is not reading zero, it has nothing to read.
 *
 * `role="img"` with an `aria-label` naming the reading in words, because the arc's meaning is
 * carried entirely by colour and length; the `title` is the same fact for everyone else, plus the
 * session's token total (`readout`, `heat.ts`'s `tokenReadout`) labelled as the running total it
 * is. Exported so `Composer.test.ts` can render it directly. */
export function ContextRing({ reading, readout }: { readonly reading: HeatReading; readonly readout: string | null }): ReactElement {
  const ring = ringFor(reading);
  // No arc at 0%: a zero-length dash with round caps still paints a dot, and "nothing used yet"
  // should read as a plain track.
  const dash = ring.fraction !== null && ring.fraction > 0 ? dashFor(ring.fraction, RING_RADIUS) : null;
  return (
    <span
      data-heat-gauge
      data-heat-state={reading.state}
      role="img"
      aria-label={ringAriaLabel(reading)}
      title={ringTitle(reading, readout)}
      // 28px square so the hover target matches the buttons beside it; the SVG sits in its centre.
      className="flex h-[28px] w-[28px] shrink-0 items-center justify-center"
    >
      <svg width={RING_SIZE} height={RING_SIZE} viewBox={`0 0 ${RING_SIZE} ${RING_SIZE}`} aria-hidden="true" focusable="false">
        <circle
          cx={RING_CENTER}
          cy={RING_CENTER}
          r={RING_RADIUS}
          fill="none"
          strokeWidth={RING_STROKE}
          strokeDasharray={ring.tone === "unknown" ? dashedTrackFor(RING_RADIUS) : undefined}
          className="stroke-faint"
        />
        {dash !== null && ring.tone !== "unknown" ? (
          <circle
            data-heat-arc
            cx={RING_CENTER}
            cy={RING_CENTER}
            r={RING_RADIUS}
            fill="none"
            strokeWidth={RING_STROKE}
            strokeLinecap="round"
            strokeDasharray={dash.dasharray}
            // SVG circles start at 3 o'clock; a quarter turn back puts the start at 12.
            transform={`rotate(-90 ${RING_CENTER} ${RING_CENTER})`}
            className={RING_ARC_CLASS[ring.tone] + " transition-[stroke-dasharray] duration-(--dur-slow) ease-(--ease)"}
          />
        ) : null}
      </svg>
    </span>
  );
}

/** THE PRE-SEND PREVIEW STRIP (the 2026-09-04 batch's own brief, item 3: "review it like ChatGPT
 * / Claude Code desktop does"; widened to N thumbnails by the 2026-09-19 multi-image batch).
 * Renders at the top of the composer card, above the textarea, driven entirely by
 * `ui/attachment.ts`'s `attachmentStripStateFor` decision -- this component only draws what that
 * decision says, it decides nothing itself.
 *
 *   - `"empty"`: renders nothing at all (no empty strip taking up a row for no reason).
 *   - `"uploading"`/`"staged"`: one {@link AttachmentChip} per entry of `attachment.items`, in
 *     the SAME order they were staged (submit order, `contentBlocksFor`'s own doc) -- the OUTER
 *     `data-attachment-state` still reads exactly `"uploading"` or `"staged"` (never a fourth
 *     value; `ui/attachment.ts`'s own doc: uploading wins whenever ANY entry still is), but each
 *     chip carries its OWN uploading/staged look, independently of its neighbours -- a human who
 *     pastes three images and only two have confirmed does not have to wait for the third to see
 *     the first two's real thumbnails.
 *
 * The macOS-native look (ui-mac-native-plan.md T6): a row of 48px rounded thumbnails with a small
 * round x at each one's corner, `px-3 pt-3` inside the card -- greyscale only, no accent: a staged
 * image is not an action. Exported so `Composer.test.ts` can render it directly via
 * `react-dom/server`'s `renderToStaticMarkup` -- no DOM, no `@testing-library/react` (Global
 * Constraint 13), the same "pure decision, pure markup, tested separately from the rest of a
 * many-prop component" split `ui/heat.ts`/`ContextRing` already draws one section up. */
export function AttachmentStrip({
  attachment,
  imageContext,
  onRemove,
}: {
  readonly attachment: AttachmentStripState;
  readonly imageContext: ImageRenderContext;
  readonly onRemove: (localId: number) => void;
}): ReactElement | null {
  if (attachment.kind === "empty") {
    return null;
  }
  return (
    <div data-attachment-strip data-attachment-state={attachment.kind} className="flex flex-wrap items-center gap-2 px-3 pt-3">
      {attachment.items.map((item) => (
        <AttachmentChip key={item.localId} item={item} imageContext={imageContext} onRemove={onRemove} />
      ))}
    </div>
  );
}

/** One strip entry -- either the "uploading…" placeholder (the client's OWN measured facts,
 * since `blob_stored` has not answered yet for this one) or a real thumbnail (`imageContext`, the
 * SAME `served`/`getObjectUrl` shape `ui/Transcript.tsx`'s `ChatImages` already renders from --
 * reused, not duplicated). Both carry the remove (x) control
 * (`data-attachment-remove={item.localId}`) -- unlike the single-slot batch, an `"uploading"`
 * entry IS removable now: `discard_pending_attachment`'s own doc explains why that is safe
 * (the in-flight `blob/put` still runs to completion; its eventual confirmation is simply
 * dropped, the same harmless-orphaned-blob reasoning that control always relied on).
 *
 * The tile has no visible caption any more -- the facts it used to print (`4×2 image/png`) are
 * its tooltip, and a visually-hidden line on the tiles that have no `alt` of their own (the
 * uploading and not-yet-fetched ones), so a screen reader still hears them. */
function AttachmentChip({
  item,
  imageContext,
  onRemove,
}: {
  readonly item: AttachmentStripItem;
  readonly imageContext: ImageRenderContext;
  readonly onRemove: (localId: number) => void;
}): ReactElement {
  // Hangs off the tile's top-right corner (the tile is `relative`, deliberately NOT clipped, so
  // the button can overhang it). The accessible name and the data hook are the ones this control
  // has always carried.
  const removeButton = (
    <button
      type="button"
      onClick={() => onRemove(item.localId)}
      data-attachment-remove={item.localId}
      aria-label="remove attached image"
      title="remove attached image"
      className="absolute -top-1.5 -right-1.5 flex h-[18px] w-[18px] items-center justify-center rounded-full border border-rule-strong bg-surface-page text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:text-strong"
    >
      <IconClose size={10} strokeWidth={2.25} aria-hidden="true" />
    </button>
  );
  if (item.kind === "uploading") {
    const caption = `uploading… ${item.width}×${item.height} ${item.mime}`;
    return (
      <div className="relative h-12 w-12 shrink-0" title={caption}>
        <span
          aria-hidden="true"
          className="flex h-12 w-12 animate-pulse items-center justify-center rounded-[8px] border border-dashed border-rule-strong bg-surface-well text-faint"
        >
          <IconImage size={ICON_SIZE} strokeWidth={ICON_STROKE} />
        </span>
        <span className="sr-only">{caption}</span>
        {removeButton}
      </div>
    );
  }
  const { image } = item;
  const caption = `${image.width}×${image.height} · ${image.mime}`;
  // Reuses `ui/Transcript.tsx`'s own served/unserved/in-flight decision verbatim
  // (`ChatImages`'s own doc) -- `imageContext.served` is `false` only when `Blobs` itself is
  // unserved (unreachable in practice, `blobsServed`'s own doc), and `getObjectUrl` returns
  // `undefined` for the brief window between staging and the `fetch_blob` this reducer now kicks
  // off the instant `blob_stored` confirms the attachment (`advanceBlobPut`, `runtime/reducer.ts`).
  const objectUrl = imageContext.served ? imageContext.getObjectUrl(image.hash) : undefined;
  return (
    <div className="relative h-12 w-12 shrink-0" title={caption}>
      {objectUrl !== undefined ? (
        <img
          data-chat-image="served"
          src={objectUrl}
          width={image.width}
          height={image.height}
          alt={`${image.mime} image, ${image.width}x${image.height}`}
          className="h-12 w-12 rounded-[8px] border border-rule object-cover"
        />
      ) : (
        <>
          <span
            aria-hidden="true"
            data-chat-image="placeholder"
            className="flex h-12 w-12 items-center justify-center rounded-[8px] border border-dashed border-rule-strong bg-surface-well text-faint"
          >
            <IconImage size={ICON_SIZE} strokeWidth={ICON_STROKE} />
          </span>
          <span className="sr-only">{caption}</span>
        </>
      )}
      {removeButton}
    </div>
  );
}

export interface ComposerProps {
  /** The text in the box -- CONTROLLED, owned by `ui/App.tsx` through a {@link DraftStore} (adversarial
   * review B, 2026-10-01). It used to be this component's own `useState`, which an approval takeover
   * destroyed: App unmounts the composer for as long as an approval is pending, so a steer typed
   * before the approval arrived was gone when the composer came back. */
  readonly draft: string;
  /** Every edit to the draft: a keystroke, a slash-menu pick, Escape clearing it, and `""` once a
   * submit was accepted (and ONLY then -- a refused submit leaves the text where it is). */
  readonly onDraftChange: (text: string) => void;
  /** `turnIsRunning(state)` (F9 fix) -- true whenever a turn is genuinely running, whether THIS
   * client's own slot is occupied or another connected client started it. */
  readonly running: boolean;
  /** `canStopButton(state)` -- precomputed by `ui/App.tsx` (Constraint 14: this component never
   * imports `Connected`/`Capabilities` itself). Gates the Stop button AND whether `Esc` mid-turn
   * actually sends anything (the reducer's own `interrupt_turn` case re-checks this
   * independently; this boolean only decides what the UI *offers*). */
  readonly canStop: boolean;
  /** Enter (no modifiers): dispatches `submit_turn` -- steer, queue, or ordinary submit, all
   * decided by the reducer (spec §6.3's table). Returns whether the line actually went
   * somewhere -- `true` for a steer, the first queued line, or an ordinary submit (all three
   * push a pending echo); `false` for a refusal (not connected, no session yet, or a SECOND
   * queued line, none of which echo anything) -- coordinator addendum item 11 (batch W8):
   * this component clears the draft ONLY on `true`, so a refused submission's text survives
   * instead of vanishing into a request that never left the composer. */
  readonly onSubmit: (text: string) => boolean;
  /** `Esc` mid-turn, or the Stop button: dispatches `interrupt_turn`. */
  readonly onInterrupt: () => void;
  /** A paste, drop, or pick carried an image file (gui.md §8 item 7, batch G2) -- dispatches
   * `paste_image` once PER decoded image, in order (the 2026-09-19 multi-image batch's own
   * widening: `handlePaste`/`handleDrop`/`handleFileInputChange` all now decode a WHOLE gesture's
   * worth of files before calling this, once each, rather than only the first). Every refusal
   * (oversized, `Blobs` unserved, slot busy, over the cap) is the REDUCER's decision
   * (`runtime/reducer.ts`'s own case), not this component's -- it always calls this the instant
   * it has a decoded image, regardless of connection/capability state. */
  readonly onAttachImage: (image: PastedImage) => void;
  /** The pre-send preview strip's own state (the 2026-09-04 batch; widened to N images by the
   * 2026-09-19 multi-image batch) -- empty/uploading/staged, precomputed by `ui/App.tsx` from
   * `AppState.pendingAttachments` via `ui/attachment.ts`'s `attachmentStripStateFor`, the same
   * "`ui/App.tsx` narrows it, this component renders it" split `heat` below already uses
   * (Constraint 14). */
  readonly attachment: AttachmentStripState;
  /** Every staged image's own thumbnail -- the SAME `ImageRenderContext` `ui/Transcript.tsx`'s
   * `ChatImages` already reads (`served`/`getObjectUrl`), reused verbatim rather than duplicated:
   * each chip's thumbnail is resolved through the identical `fetch_blob`/`AppState.blobObjectUrls`
   * path a served image in the transcript already uses (`advanceBlobPut`, `runtime/reducer.ts`,
   * fetches it the instant EACH attachment stages, for exactly this). */
  readonly imageContext: ImageRenderContext;
  /** One chip's own remove (x) control -- dispatches `discard_pending_attachment` with that
   * entry's `localId` (`runtime/reducer.ts`): clears ONE staged-or-uploading entry client-side
   * only, no wire call (widened from the single-slot batch's own no-argument
   * `() => void`, since there is no longer only one entry to name). */
  readonly onRemoveAttachment: (localId: number) => void;
  /** `ui/ModelChip.tsx`'s own gate (Constraint 2): the roster `runtime/entry.ts` fetched at
   * entry, verbatim -- an empty array (unreachable in practice once `entry.kind === "ready"`,
   * `ModelChip`'s own doc explains why) renders no chip at all, never a placeholder one. */
  readonly models: readonly ModelProfileView[];
  /** `state.entry.summary.model` verbatim (Constraint 10) -- the ONLY place this client reads
   * "what model is this session on," threaded down from `ui/App.tsx`. */
  readonly currentModelName: string;
  /** The confirm strip's own "start new session" button -- dispatches the SAME `switch_model`
   * `AppEvent` `/model <name>` already produces (`ui/ModelChip.tsx`'s `modelChipHandlers`),
   * never a second path. */
  readonly onSwitchModel: (name: string) => void;
  /** `thinkingViewFor(state)` (`runtime/reducer.ts`), threaded down from `ui/App.tsx` like `models`
   * above: the active session's thinking levels, default and stored choice (the T4b brief), or `null`
   * when its model lists none -- `ThinkingChip` then renders no chip at all. */
  readonly thinking: ThinkingView | null;
  /** A thinking level was chosen (`null` is Default): `ui/App.tsx` dispatches `set_effort` and saves
   * the choice per session. Never gated on a running turn -- a change applies from the next message. */
  readonly onSetEffort: (level: string | null) => void;
  /** `AppState.mode` verbatim (permission-modes-plan.md Task 9) -- threaded down to `ModeChip`,
   * which renders nothing at all for `null` (Ruling P7's "not yet loaded" window). */
  readonly mode: PermissionMode | null;
  /** `AppState.modePendingTo` verbatim -- non-`null` while a requested mode change has not taken
   * effect yet (permission-modes.md §7.1). */
  readonly modePendingTo: PermissionMode | null;
  /** `isOrdinarySlotBusy(state)` (`runtime/reducer.ts`), precomputed by `ui/App.tsx` the same way
   * `models`/`skillsCatalog` already are (Constraint 14) -- the ONE reason `ModeChip` disables
   * itself. */
  readonly modeChipDisabled: boolean;
  /** Dispatches `set_mode` with no target (`runtime/reducer.ts`) -- the old cycle, `ask -> auto ->
   * plan -> ask`. Only the FALLBACK now: `ModeChip` calls it when `onSetMode` below is absent. */
  readonly onToggleMode: () => void;
  /** Picks a permission mode BY NAME (ui-mac-native-plan.md T3, D8): dispatches `set_mode` with
   * `target`, the picker form `runtime/reducer.ts` gained in T1b -- the same request path and
   * guards as the cycle above, but naming the mode already in effect is a silent no-op. OPTIONAL,
   * and `ModeChip`'s dropdown is what calls it (`ui/ModeChip.tsx`'s `modePickFor`); `ui/App.tsx`
   * threads it. */
  readonly onSetMode?: (target: PermissionMode) => void;
  /** skills-plan.md Task 16 (skills.md §10.2): the last `skill/list` reply for the active
   * session, `null` before the `/` menu has ever opened this session -- threaded down from
   * `state.skills` (`ui/App.tsx`, Constraint 14). */
  readonly skillsCatalog: SkillsCatalog | null;
  /** Dispatches `open_skill_menu` (`runtime/reducer.ts`) -- called every time the `/` menu
   * transitions from closed to open, never on every keystroke while it stays open (this file's
   * own `useEffect`, keyed on that transition). */
  readonly onOpenSkillMenu: () => void;
  /** Everything the context ring reads (the context-window gauge, drawn as a ring since
   * ui-mac-native-plan.md D8), as ONE precomputed prop -- the same "`ui/App.tsx` narrows it, this
   * component renders it" shape `models`/`skillsCatalog` already use (Constraint 14). See
   * {@link ComposerHeat}. */
  readonly heat: ComposerHeat;
}

/** The ring's inputs plus the one number its tooltip prints.
 *
 * `bodyTokens`/`bodyBudget`/`justCompacted` are `ui/heat.ts`'s own {@link HeatInput}, reused
 * rather than restated so the reading's contract lives in exactly one place. `sessionTokens` is
 * separate on purpose: it is NOT the ring's fill, it is `AppState.tokens` -- the running fold of
 * every `MetricSample::Tokens` on the active session -- and conflating a session total with a
 * live body size is the specific dishonesty `ui/heat.ts`'s `tokenReadout` doc exists to prevent.
 * The ring's tooltip prints it labelled as a session total (`ui/ring.ts`'s `ringTitle`). */
export interface ComposerHeat extends HeatInput {
  /** `AppState.tokens` verbatim (`runtime/reducer.ts`), `null` before the first sample. */
  readonly sessionTokens: { readonly input: number; readonly output: number } | null;
}

/** THE COMPOSER'S DRAFT, HELD OUTSIDE THE COMPONENT (adversarial review B, 2026-10-01).
 *
 * WHY IT MUST OUTLIVE `Composer`: `ui/App.tsx` replaces the composer with the approval takeover for
 * as long as an approval is pending (Task 13's ruling), which UNMOUNTS it. With the text in the
 * component's own `useState` a steer typed before the approval arrived was destroyed with it -- and,
 * with focus falling to <body>, the next keystrokes of that very steer could answer the approval
 * (`ui/ApprovalTakeover.tsx`'s arming rule is the other half of that fix).
 *
 * WHY A STORE AND NOT `useState` IN `App`: a keystroke would then re-render `App`, and with it the
 * whole transcript -- none of `ui/` is memoised, so every assistant message goes back through
 * `react-markdown` on every character typed. Measured 2026-10-01 in node on a synthetic transcript:
 * about 18 ms per full re-render at 20 messages, 27 ms at 50, 37 ms at 100, and growing -- per
 * keystroke, for a box whose text no other component reads. Here only the thing that shows the
 * draft ({@link DraftComposer}) subscribes, so typing re-renders the composer alone, exactly as it
 * did when the state was local, while `App` owns the store and so the text survives the unmount.
 *
 * It has the `subscribe`/`get` shape `useSyncExternalStore` takes (Global Constraint 20's one React
 * binding, which `ui/useStore.ts` already uses for the app store). `set` notifies synchronously and
 * only on a real change, which is what keeps a controlled `<textarea>` from jumping its caret. */
export interface DraftStore {
  /** The current draft. */
  readonly get: () => string;
  /** Replaces the draft; listeners run synchronously, and not at all when `text` is unchanged. */
  readonly set: (text: string) => void;
  /** Registers `listener`; the returned function unregisters it. */
  readonly subscribe: (listener: () => void) => () => void;
}

export function createDraftStore(initial = ""): DraftStore {
  let draft = initial;
  const listeners = new Set<() => void>();
  return {
    get: () => draft,
    set: (text) => {
      if (text === draft) {
        return;
      }
      draft = text;
      // A snapshot of the listeners: one may unsubscribe (its component unmounting) while this runs.
      for (const listener of [...listeners]) {
        listener();
      }
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  };
}

export type DraftComposerProps = Omit<ComposerProps, "draft" | "onDraftChange"> & {
  /** The store `ui/App.tsx` created and keeps for the life of the app. */
  readonly draftStore: DraftStore;
};

/** {@link Composer} bound to a {@link DraftStore}: it subscribes to the store and passes the text
 * and the setter down as the controlled pair. It is the only component the draft re-renders. The
 * third argument is the server snapshot `renderToStaticMarkup` (the layer-1 tests) asks for -- the
 * same current text, since there is no hydration here to disagree with. */
export function DraftComposer({ draftStore, ...props }: DraftComposerProps): ReactElement {
  const draft = useSyncExternalStore(draftStore.subscribe, draftStore.get, draftStore.get);
  return <Composer {...props} draft={draft} onDraftChange={draftStore.set} />;
}

export function Composer({
  draft: text,
  onDraftChange: setText,
  running,
  canStop,
  onSubmit,
  onInterrupt,
  onAttachImage,
  attachment,
  imageContext,
  onRemoveAttachment,
  models,
  currentModelName,
  onSwitchModel,
  thinking,
  onSetEffort,
  mode,
  modePendingTo,
  modeChipDisabled,
  onToggleMode,
  onSetMode,
  skillsCatalog,
  onOpenSkillMenu,
  heat,
}: ComposerProps): ReactElement {
  // `text` / `setText` are the controlled `draft` / `onDraftChange` pair (the destructuring above),
  // kept under their old names so everything below -- the slash menu's query, Enter, Escape, the
  // pick and the clear-on-accepted-submit -- reads exactly as it did when the state was local.

  // The drag-and-drop drop-target visual (`data-drop-active`, this batch's own brief) -- purely
  // local render state, the same "never store state" reasoning `menuDismissed` above already
  // gives: hovering a drag over the form puts no byte on the wire by itself, only an eventual
  // `onAttachImage` (via `handleDrop`) does.
  const [dropActive, setDropActive] = useState(false);
  // The file-picker button's own hidden `<input type="file">` -- `handleAttachClick` forwards
  // the click to it rather than this component owning any native file-picker UI of its own.
  const fileInputRef = useRef<HTMLInputElement>(null);
  // The `/` menu's own local UI state (skills.md §10.2, skills-plan.md Task 16) -- deliberately
  // NOT store state, the same reasoning `ui/ModelChip.tsx`'s own `ModelMenuState` doc gives for
  // its menu: opening/highlighting never puts a byte on the wire by itself (only the eventual
  // FETCH does, via `onOpenSkillMenu`, and the eventual SUBMIT does, via `onSubmit`'s own
  // `/skill` classification in `ui/App.tsx`) -- so there is nothing here a layer-1 test over the
  // wire needs to see beyond that fetch. `dismissed` is what lets a PICK close the popover
  // without lying about `text` no longer starting with "/" -- reset on every edit
  // (`handleChange` below), so backspacing back to a bare "/" reopens it.
  const [menuDismissed, setMenuDismissed] = useState(false);
  const [highlightIndex, setHighlightIndex] = useState(0);
  // Whether the human has explicitly moved the highlight with ↑/↓/Tab since the menu's row list
  // last reshaped -- `decideEnterAction`'s own second input. Reset everywhere the highlight
  // itself resets (the render-time block below, keyed on `menuResetKey`) plus everywhere the
  // menu closes (Escape, a pick) or is about to possibly reopen fresh (an edit) -- explicit
  // resets at every one of those sites rather than relying solely on the shared reset block,
  // since a closed menu's `menuResetKey` does not itself change when it reopens on the SAME
  // query (e.g. Escape then immediately retyping the same character).
  const [userNavigated, setUserNavigated] = useState(false);
  const menuQuery = menuQueryFor(text);
  const menuVisible = menuQuery !== null && !menuDismissed;
  const menuEntries = menuVisible ? buildSkillMenuEntries(menuQuery, skillsCatalog) : [];
  const menuSelectable = selectableIndices(menuEntries);

  // Fetches (or refreshes) the catalog every time the menu OPENS -- a closed-to-open transition,
  // never a re-render while it stays open (skills.md §10.2: "fetch... lazily on first open per
  // session... and refresh on each open"). `onOpenSkillMenu`'s own identity is deliberately left
  // out of the dependency array: it dispatches through the store (referentially stable across a
  // no-op notification tick, `runtime/store.ts`'s own `Store` doc), and including a prop that is
  // NOT the trigger this effect cares about would refire it on every unrelated re-render instead
  // of only on the transition -- the same "effect keyed on the STATE that matters, not on every
  // callback identity" shape `ui/ModelChip.tsx`'s own `useEffect` already uses for `menu.open`.
  useEffect(() => {
    if (menuVisible) {
      onOpenSkillMenu();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [menuVisible]);

  // The highlighted row resets to the first SELECTABLE entry every time the filtered list
  // changes shape -- typing narrows `menuQuery`, which narrows `menuEntries`, which can leave a
  // stale `highlightIndex` pointing at a row that no longer exists (or, worse, silently landing
  // on a DIFFERENT row at the same index). Adjusted DURING RENDER (React's own "you might not
  // need an effect" pattern -- a `setState` call here, guarded by comparing against the LAST
  // key this render actually saw, re-renders immediately before the browser paints, with no
  // effect involved at all) rather than a `useEffect`: `react-hooks/set-state-in-effect` bans
  // calling `setState` synchronously from an effect body precisely because this render-time
  // adjustment is the correct replacement for it.
  const menuResetKey = `${menuQuery ?? ""}:${menuSelectable.length}`;
  const [lastMenuResetKey, setLastMenuResetKey] = useState(menuResetKey);
  if (menuResetKey !== lastMenuResetKey) {
    setLastMenuResetKey(menuResetKey);
    setHighlightIndex(menuSelectable[0] ?? 0);
    // The row the human may have navigated to no longer means anything once the filtered list
    // itself reshaped out from under them -- further typing is not navigation (skills.md
    // §10.2's own "typing continues to filter" alongside the Enter-policy fix above).
    setUserNavigated(false);
  }

  function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>): void {
    const clipboardData = event.clipboardData;
    // Fire-and-forget: `createImageBitmap`/`file.arrayBuffer()` are both async, and a paste
    // handler cannot await before deciding whether to preventDefault a SYNCHRONOUS default paste
    // -- so this reads the clipboard's file list synchronously (`imagesFromDataTransfer` only
    // awaits decoding, never the item list itself) before anything else can clear it, and only
    // ever acts (or preventDefaults) once decoding resolves, well after the browser's own default
    // paste (plain text, if any) already ran. An image-bearing paste with no accompanying text
    // representation leaves nothing for the default handler to insert either way. Every decoded
    // image dispatches its OWN `onAttachImage` call, in order (this file's own header doc) -- a
    // multi-file paste is one gesture, but `paste_image` stays one event per image, unchanged.
    void imagesFromDataTransfer(clipboardData).then((images) => {
      for (const image of images) {
        onAttachImage(image);
      }
    });
  }

  /** The drop-target styling's own gate (this batch's own brief: "a visible drop-target state").
   * Checked before `preventDefault` -- a plain HTML5 drag needs `dragover` prevented for `drop`
   * to fire at all, but ONLY when this is actually a file drag; a text drag (e.g. dragging a
   * selection) must reach the textarea's own native drop handling completely untouched, per
   * `isFileDrop`'s own doc. */
  function handleDragOver(event: DragEvent<HTMLFormElement>): void {
    if (!isFileDrop([...event.dataTransfer.types])) {
      return;
    }
    event.preventDefault();
    setDropActive(true);
  }

  /** `dragenter`/`dragleave` fire on every element boundary crossed, not just the form's own
   * outer edge -- `relatedTarget` outside `currentTarget` is the standard DOM test for "the drag
   * actually left the form," rather than merely crossing into a child element (the skill menu,
   * the textarea, the Send button) still inside it, which would otherwise flicker the outline off
   * and back on as the pointer moves across ordinary children. */
  function handleDragLeave(event: DragEvent<HTMLFormElement>): void {
    if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) {
      setDropActive(false);
    }
  }

  function handleDrop(event: DragEvent<HTMLFormElement>): void {
    setDropActive(false);
    const dataTransfer = event.dataTransfer;
    if (!isFileDrop([...dataTransfer.types])) {
      // Not a file drop at all (e.g. dragged text) -- falls through to the browser's own default
      // handling completely untouched, this batch's own brief, item 1.
      return;
    }
    event.preventDefault();
    void imagesFromDataTransfer(dataTransfer).then((images) => {
      for (const image of images) {
        onAttachImage(image);
      }
      // A dropped file that decodes to nothing usable is the SAME silent fall-through
      // `imageFromFile`'s own doc already gives a non-image paste -- `preventDefault` above still
      // stops the browser's own "navigate to the dropped file" default, which is never wanted
      // here regardless of what any individual file turns out to be.
    });
  }

  /** The file-picker button's own click target -- forwards to the hidden `<input type="file">`
   * rather than this component building any native picker UI of its own. */
  function handleAttachClick(): void {
    fileInputRef.current?.click();
  }

  function handleFileInputChange(event: ChangeEvent<HTMLInputElement>): void {
    const files = [...(event.target.files ?? [])];
    // Reset synchronously, before the async decode below, so picking the SAME file(s) a second
    // time (e.g. re-attaching after a remove) still fires a `change` event -- the input's own
    // value otherwise would not change, and no event fires at all.
    event.target.value = "";
    if (files.length === 0) {
      return;
    }
    // `<input multiple>` (this batch's own widening below) hands back every file the human
    // selected, in the order the OS picker itself returned them -- `imagesFromFiles` decodes them
    // all and this dispatches `onAttachImage` once per decoded image, in that same order.
    void imagesFromFiles(files).then((images) => {
      for (const image of images) {
        onAttachImage(image);
      }
    });
  }

  function submit(): void {
    const trimmed = text.trim();
    if (trimmed.length === 0) {
      return;
    }
    // Coordinator addendum item 11 (batch W8, fixing a W7 report): clear the draft ONLY when
    // `onSubmit` says the line was actually accepted (echoed or queued) -- a refused submit
    // (disconnected, no session yet, or a second line queued while one is already waiting)
    // must leave the draft exactly as typed, so the human never has to retype it.
    const accepted = onSubmit(trimmed);
    if (accepted) {
      setText("");
    }
  }

  /** Fills the draft with `entries[index]`'s own text (skills.md §10.2) and dismisses the menu --
   * a PICK, never a submit: the human still has to press Enter again on the filled line (spec
   * §10.2's own wording, "selecting fills..."), exactly like `ui/ModelChip.tsx`'s own row click
   * only STAGES a pick rather than switching immediately. */
  function pickMenuEntry(index: number): void {
    const entry = menuEntries[index];
    if (entry === undefined || entry.kind === "skipped") {
      return; // a skipped row, or an out-of-range index -- never reachable from the rendered
      // menu itself (`SkillMenu.tsx`'s own `MenuRow` never wires a click to a skipped row), kept
      // as a defensive no-op rather than a throw, this codebase's own convention.
    }
    setText(fillTextFor(entry, BUILTIN_SLASH_VERBS));
    setMenuDismissed(true);
    setUserNavigated(false);
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    // The `/` menu's own keyboard vocabulary (skills.md §10.2) -- checked FIRST, ahead of the
    // ordinary Enter/Esc handling below, mirroring `session.rs:86-94`'s "an open overlay's own
    // close check belongs above" ordering this file's own Escape comment already anticipates.
    if (menuVisible && menuSelectable.length > 0) {
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        event.preventDefault();
        const direction = event.key === "ArrowDown" ? 1 : -1;
        const position = menuSelectable.indexOf(highlightIndex);
        const from = position === -1 ? 0 : position;
        const next = (from + direction + menuSelectable.length) % menuSelectable.length;
        setHighlightIndex(menuSelectable[next] ?? highlightIndex);
        setUserNavigated(true);
        return;
      }
      // Tab cycles the SAME nav order ↑/↓ does (shift reverses it) rather than doing its
      // ordinary "leave the textarea" thing while the menu is open -- `decideEnterAction`'s own
      // doc names Tab, alongside ↑/↓, as the explicit-navigation gesture that earns Enter a PICK.
      if (event.key === "Tab") {
        event.preventDefault();
        const direction = event.shiftKey ? -1 : 1;
        const position = menuSelectable.indexOf(highlightIndex);
        const from = position === -1 ? 0 : position;
        const next = (from + direction + menuSelectable.length) % menuSelectable.length;
        setHighlightIndex(menuSelectable[next] ?? highlightIndex);
        setUserNavigated(true);
        return;
      }
      if (event.key === "Enter" && !event.shiftKey && !event.ctrlKey && !event.metaKey) {
        // `decideEnterAction`'s own call site: a PICK only when the human explicitly navigated
        // this open menu first. "submit" falls through to the ordinary Enter handling below
        // (no `preventDefault`/`return` here) -- the SAME `submit()` a menu-less Enter reaches,
        // so a fully typed `/compact`/`/status`/`/help` (or any other line) plus Enter always
        // executes what was typed, exactly like `resolveSlashLine` promises.
        if (decideEnterAction({ menuOpen: menuVisible, userNavigated, draft: text }) === "pick") {
          event.preventDefault();
          pickMenuEntry(highlightIndex);
          return;
        }
      }
      if (event.key === "Escape") {
        event.preventDefault();
        setMenuDismissed(true);
        setUserNavigated(false);
        return;
      }
    }
    // Plain Enter sends; Shift+Enter is the browser-native newline (spec §6.3's table) -- left
    // entirely to the textarea's own default by simply not matching this branch.
    if (event.key === "Enter" && !event.shiftKey && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      submit();
      return;
    }
    if (event.key === "Escape") {
      // The WEB order (spec §6.3, deliberately inverted from the TUI's composer-clear-first
      // precedence): a running turn ALWAYS takes `Esc` before the draft does. The `/` menu's own
      // close check runs ABOVE this one (see this function's own top), mirroring
      // `session.rs:86-94`'s ordering.
      if (running) {
        event.preventDefault();
        onInterrupt();
        return;
      }
      if (text.length > 0) {
        event.preventDefault();
        setText("");
      }
      // Idle and empty: a quiet no-op -- no `preventDefault`, nothing to clear, nothing to send.
      return;
    }
    // Cmd/Ctrl+Enter (Task 13's ruling: "deliberately unbound," so the approval takeover -- and
    // this composer -- cannot be answered/submitted by a chord) and Cmd/Ctrl+K (Task 15's
    // session switcher, not built in this batch) both match no branch above and fall through to
    // the textarea's own default handling untouched -- for Cmd/Ctrl+Enter specifically, that
    // default is the same newline a plain Enter would insert if this handler did nothing, which
    // is an honest "does nothing special" rather than a submit shortcut in disguise.
  }

  // Whether there is anything to send -- the same trim `submit` applies, so a whitespace-only
  // draft is empty for the button exactly as it is for Enter.
  const draftEmpty = text.trim().length === 0;
  const actions = composerActionsFor({ running, canStop, draftEmpty });

  return (
    // The OUTER wrapper (`mx-auto max-w-[800px] px-[26px]`): the transcript's own column and side
    // padding, so the card lines up with the text above it. It is the form -- drag, drop and
    // submit are handled here -- but the VISIBLE box is the card inside it, so the drop-target
    // outline below sits on the card, not on the padding around it.
    <form
      aria-label="composer"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={handleDrop}
      // `data-drop-active` (this batch's own brief, mechanism 3: Playwright targets attributes,
      // never scraped copy or a class-list scan) -- present only while dragging an image over
      // this form, absent otherwise, the same "attribute presence carries the boolean" idiom
      // `data-jump-latest` already uses in `ui/Transcript.tsx`. The visual itself is on the card:
      // a dashed accent outline over an accent tint -- the user's own action, "where a drop would
      // land", in the colour the focus ring and Send already use.
      data-drop-active={dropActive || undefined}
      className="mx-auto w-full max-w-[800px] shrink-0 px-[26px] pt-[6px] pb-[15px]"
    >
      <div
        // THE CARD: 16px radius, `--surface-card`, a hairline border and the soft composer
        // shadow. `relative` anchors the `/` menu above it; NOT `overflow-hidden`, which would
        // clip that menu. Focus shows here, on the card, as an accent-tinted border
        // (`focus-within`) rather than as a ring on the textarea. The fill is swapped, not
        // layered, while a drop is active: two `bg-*` utilities on one element resolve by
        // stylesheet order, not class order.
        className={
          "relative rounded-composer border border-rule-strong shadow-composer transition-colors duration-(--dur-fast) ease-(--ease) focus-within:border-accent/60 " +
          (dropActive ? "bg-tint-accent outline-2 -outline-offset-2 outline-dashed outline-accent" : "bg-surface-card")
        }
      >
        <AttachmentStrip attachment={attachment} imageContext={imageContext} onRemove={onRemoveAttachment} />
        {/* skills.md §10.2 (skills-plan.md Task 16): the composer's own `/` menu, anchored to the
            card so it floats ABOVE the whole composer -- the same upward-popover idiom
            `ui/ModelChip.tsx`'s own menu already uses one row down. */}
        {menuVisible ? (
          <SkillMenu
            entries={menuEntries}
            highlightIndex={highlightIndex}
            showCatalogChangedCallout={catalogChanged(skillsCatalog)}
            onHover={setHighlightIndex}
            onPick={pickMenuEntry}
          />
        ) : null}
        {/* The "zero keystrokes of ceremony" Done criterion (Task 10) means the composer IS the
            landing focus target -- unaffected by Task 13's "no autofocus" ruling, which binds the
            APPROVAL TAKEOVER's own buttons only (a different component, rendered instead of this
            one, never alongside it). */}
        <textarea
          value={text}
          onChange={(event) => {
            setText(event.target.value);
            // Any edit re-arms the menu (skills.md §10.2): a human backspacing back to a bare
            // "/" after dismissing the menu with a pick expects it to reopen, not stay closed
            // forever for the rest of the session.
            setMenuDismissed(false);
            // Typing is not navigation (decideEnterAction's own doc) -- an edit right after an
            // Escape-close, on the SAME filtered query, would otherwise leave a stale
            // `userNavigated` behind for the render-time reset (keyed on `menuResetKey`) to miss.
            setUserNavigated(false);
          }}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          placeholder={placeholderFor(running)}
          autoFocus
          aria-label="message"
          rows={2}
          // Transparent, borderless and ringless: the card is the field. 13px over an 18px line;
          // `min-h-[52px]` is two rows plus the padding, and `field-sizing-content` makes the box
          // grow with its text up to `max-h-40` (160px, the cap it has always had), where it
          // scrolls instead. Where a browser does not support `field-sizing`, it stays two rows
          // and scrolls -- nothing breaks. `outline-none` quiets the global `:focus-visible` ring
          // on this one element; the card's `focus-within` border says "focused" instead. The
          // `pb-[4px]` brings the whole card to the measured ~92px (2px borders + 52px field +
          // 38px bottom row).
          className="slim-scroll block max-h-40 min-h-[52px] w-full field-sizing-content resize-none bg-transparent px-[14px] pt-[12px] pb-[4px] text-[13px] leading-[18px] text-body outline-none placeholder:text-muted"
        />
        {/* THE BOTTOM ROW, left to right: attach, model picker, thinking level, permission
            dropdown, context ring, then (`ml-auto`) the actions. Each of the three pickers returns
            `null` when it has nothing to show (`ModelChip` on an empty roster, Constraint 2;
            `ThinkingChip` on a model that lists no levels; `ModeChip` on an unloaded mode, Ruling
            P7), which simply closes the gap -- the ring is a property of the SESSION, not of the
            roster, so it stays either way. */}
        <div data-composer-strip className="flex items-center gap-1 px-[8px] pt-[2px] pb-[8px]">
          {/* The file-picker button (this batch's own brief, item 2): a plain round `+`, muted,
              filling on hover. The real picker UI is the hidden native `<input type="file">` just
              below; this button only forwards a click to it (`handleAttachClick`). Refusals
              (oversized, unserved, slot busy) are the REDUCER's decision either way, mirrored
              verbatim from paste/drop -- this button is never disabled for any of them, the same
              "always call through, let the reducer say no" stance `onAttachImage`'s own doc
              already states for paste. */}
          <button
            type="button"
            onClick={handleAttachClick}
            data-attach-image
            aria-label="attach image"
            title="attach image"
            className="flex h-[28px] w-[28px] shrink-0 items-center justify-center rounded-full text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected"
          >
            <IconPlus size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
          <input
            ref={fileInputRef}
            type="file"
            accept="image/*"
            multiple
            onChange={handleFileInputChange}
            hidden
            tabIndex={-1}
            aria-hidden="true"
          />
          <ModelChip models={models} currentModelName={currentModelName} onSwitchModel={onSwitchModel} />
          {/* The T4b brief's thinking level, directly after the model it belongs to; nothing at all
              when the session's model lists no levels (`thinking` is `null`). */}
          <ThinkingChip view={thinking} onSelect={onSetEffort} />
          {/* permission-modes-plan.md Task 9 (permission-modes.md §12.1's Ruling P13), now the
              dropdown of ui-mac-native-plan.md D8: `onSetMode` names the mode chosen; `onToggleMode`
              (the old cycle) is only its fallback. */}
          <ModeChip mode={mode} pendingTo={modePendingTo} disabled={modeChipDisabled} onToggle={onToggleMode} onSetMode={onSetMode} />
          <ContextRing reading={heatReading(heat)} readout={tokenReadout(heat.sessionTokens)} />
          <div className="ml-auto flex shrink-0 items-center gap-1.5">
            {/* Send / Steer: ONE round 28px button, the same `submit` either way
                (`composerActionsFor` decides which exists and whether it is enabled). Filled
                accent when it has something to send -- the user's own voice and the primary
                action, the plan's colour roles -- and a quiet `bg-surface-field` disc, really
                `disabled`, when it does not. The accessible name does not change with the turn:
                "send message" names what this control's ROLE in the form always is (the one
                control that dispatches the draft), stable across the state change the same way
                `aria-label="message"` on the textarea never changes either; the tooltip carries
                the word (Send / "Steer the running turn"). */}
            {actions.primary !== null ? (
              <button
                type="submit"
                aria-label="send message"
                title={actions.primary.title}
                disabled={!actions.primary.enabled}
                className={
                  "flex h-[28px] w-[28px] shrink-0 items-center justify-center rounded-full transition-colors duration-(--dur-fast) ease-(--ease) " +
                  (actions.primary.enabled ? "bg-accent text-on-accent hover:bg-accent-hover" : "bg-surface-field text-faint")
                }
              >
                <IconSend size={15} strokeWidth={ICON_STROKE} aria-hidden="true" />
              </button>
            ) : null}
            {actions.stop ? <StopButton onStop={onInterrupt} /> : null}
          </div>
        </div>
      </div>
    </form>
  );
}
