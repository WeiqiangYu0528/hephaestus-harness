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
// so this file has no approval-awareness of its own at all.
//
// ui-product-pass.md U2 adds the STATUS STRIP -- the plan's Layout sketch puts the heat gauge and
// the model chip on one row under the textarea, and this file owns that row. The gauge is the
// plan's second signature element; every decision it makes is in `ui/heat.ts` (pure, tested with
// no DOM), and only its markup is here. Nothing about the `/` menu, `decideEnterAction`, the
// Enter/Escape ordering or the queued-submit contract changed with it.
//
// The 2026-09-04 batch (the maintainer's ask: "when we drop an image, can we review it like
// ChatGPT / Claude Code desktop does?") widens paste-to-attach three ways -- drag-and-drop onto
// this form, a file-picker button beside Send, and a pre-send preview strip above the textarea --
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
import { useEffect, useRef, useState } from "react";

import { BUILTIN_SLASH_VERBS, turnRunningPlaceholder } from "../runtime/store";
import type { SkillsCatalog } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { AttachmentStripItem, AttachmentStripState } from "./attachment";
import type { HeatInput, HeatReading, HeatState } from "./heat";
import { heatLabel, heatReading, tokenReadout } from "./heat";
import { ModeChip } from "./ModeChip";
import { ModelChip } from "./ModelChip";
import { buildSkillMenuEntries, catalogChanged, fillTextFor, selectableIndices, SkillMenu } from "./SkillMenu";
import { StopButton } from "./StopButton";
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
/** `data-turn`'s own two values (`ui/App.tsx`'s `DATA_ATTRIBUTES.turn`, `runtime/reducer.ts`'s
 * `turnIsRunning`) -- named here, not imported from `runtime/store`'s `TurnState`, because this
 * function only ever needs the two-value shape a `boolean` already carries at every call site
 * (`Composer`'s own `running` prop) and Constraint 14 lets `ui/` read `runtime/store`'s exported
 * TYPES freely either way; spelling it out locally keeps this pure function's own signature
 * legible without a reader having to go check what `TurnState` names elsewhere. */
export type ComposerTurnState = "idle" | "running";

/** The primary button's own visible word (defect fix, coordinator's in-product review, "Recorded,
 * not fixed": "Send stays enabled during a turn (that is how steering works) without saying
 * so."). The composer's `onSubmit` already dispatches the identical `submit_turn` intent either
 * way (this file's own header doc) -- what changes here is only the WORD, so the control keeps
 * legible about which of the two things pressing it will actually do: `runtime/reducer.ts`'s own
 * `turnIsRunning` reducer branch turns an ordinary submit into a `turn/steer` the instant a turn
 * is running, and the button should say so rather than keep reading "Send" for an action that no
 * longer sends a first message. Pure and total over the same two-value shape `data-turn` itself
 * carries, so a test can pin the mapping with no DOM (`Composer.test.ts`, mirroring
 * `decideEnterAction`'s own split). The button's `aria-label` (below, at the call site) stays
 * the SAME string regardless -- a stable accessible name across a state change is the standard
 * a screen-reader user (and any test that looks a control up by role+name) can rely on; the
 * WORDING distinction lives in the visible text node instead, which sighted users already read
 * fresh on every render. */
export function composerPrimaryLabel(turnState: ComposerTurnState): string {
  return turnState === "running" ? "Steer" : "Send";
}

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

/** THE HEAT GAUGE (ui-product-pass.md, Signature item 2) -- the fill's colour per state.
 *
 * The plan's own words, mapped: "cool steel while idle (`cold`/`warm`), heating through orange to
 * white-hot as the preventive threshold nears (`hot`)". So `cold` is flat `--steel`; `warm` is
 * literally steel mixed halfway toward `--heat` -- the same colour ramp, sampled once, so the bar
 * has somewhere to travel rather than snapping between two hues; `hot` is the ramp's end, a
 * gradient from `--heat` into its own white-hot `--heat-core`, and the ONE place on this page
 * heat is spent on something other than the Send button and the live tick. `quenched` returns to
 * steel -- the pass just cooled it.
 *
 * `unknown` has no entry because it draws no fill at all (see the track below): a state with
 * nothing to measure gets a dashed, empty outline, not a bar in a neutral colour that a person
 * would still read as a level.
 *
 * A total record over the four fillable states, so a sixth `HeatState` is a compile error here
 * rather than a silently unstyled bar -- the same discipline `ui/StatusBar.tsx`'s own
 * `STATUS_PILL_CLASS` uses. Class strings are written out in full (never assembled at runtime)
 * because Tailwind v4 detects utilities by scanning the source text. */
const HEAT_FILL_CLASS: { readonly [K in Exclude<HeatState, "unknown">]: string } = {
  cold: "bg-steel",
  warm: "bg-[color-mix(in_srgb,var(--heat)_50%,var(--steel))]",
  hot: "bg-[linear-gradient(90deg,var(--heat),var(--heat-core))]",
  quenched: "bg-steel",
};

/** The gauge itself: a real instrument, not a decorative bar.
 *
 *   - `data-heat-gauge` + `data-heat-state` are the plan's own named hooks (Constraint 23
 *     mechanism 3: Playwright targets attributes, never scraped copy).
 *   - With a budget: a filled track whose width IS `body_tokens / body_budget`, transitioning
 *     over `--dur-slow`. That transition is the plan's "quench drop -- 300 ms": when a compaction
 *     lands, the fill's own width animates down to the new reading. No keyframes, no JS timer
 *     (`scripts/check_boundaries.py` confines timers to `runtime/`), and `prefers-reduced-motion`
 *     already collapses `--dur-slow` to 0.01 ms in `index.css` -- the reading stays exact either
 *     way, only the travel to it disappears.
 *   - With NO budget (a session on a model with no known context window, or a session with no
 *     token sample yet -- `heat.ts`'s `usable()` gate needs both): a DASHED, empty outline
 *     reading "no window". The dashes are the point -- an unfilled solid track looks like a
 *     reading of zero, and this gauge is not reading zero, it has nothing to read.
 *
 * `role="img"` with an `aria-label` naming the state in words, because the bar's meaning is
 * carried entirely by colour and width; the visible mono figure beside it is the same fact for
 * everyone else. */
function HeatGauge({ reading, readout }: { readonly reading: HeatReading; readonly readout: string | null }): ReactElement {
  const label = heatLabel(reading);
  return (
    <div
      data-heat-gauge
      data-heat-state={reading.state}
      className="flex min-w-0 shrink-0 items-center gap-2"
      role="img"
      aria-label={
        reading.percent !== null
          ? `context heat: ${label} of the context window`
          : // Defect fix (heat.ts's `UnknownReason`): the spoken description now names the SAME
            // fact the visible `label` above already switched to -- a screen reader must never
            // hear "no context window is configured" for a session that has a real, known
            // budget and is merely waiting on its first token sample.
            reading.reason === "no_window"
            ? "context heat: no context window is configured, so there is no budget to measure"
            : "context heat: a context window is configured, but no usage has been reported yet"
      }
    >
      <span className="font-label text-[10px] tracking-[0.14em] text-body uppercase">Heat</span>
      {reading.fill === null ? (
        <span aria-hidden="true" className="h-2 w-24 rounded-full border border-dashed border-rule-strong" />
      ) : (
        <span aria-hidden="true" className="h-2 w-24 overflow-hidden rounded-full bg-surface-well">
          <span
            data-heat-fill
            style={{ width: `${reading.fill * 100}%` }}
            className={"block h-full rounded-full transition-[width] duration-[var(--dur-slow)] ease-[var(--ease)] " + HEAT_FILL_CLASS[reading.state]}
          />
        </span>
      )}
      {/* The readout, tabular mono. `--text-body`, not `--text-muted`: at 11px on the page
          surface the light theme's muted ink measures about 4.0:1 (U3's finding), and a gauge
          whose number is hard to read is not an instrument. */}
      <span className="tnum shrink-0 font-label text-[11px] text-body">{label}</span>
      {readout !== null ? (
        <>
          <span aria-hidden="true" className="font-label text-[11px] text-body">
            ·
          </span>
          <span className="tnum truncate font-label text-[11px] text-body" title="tokens this session has spent, input and output (a running total, not the live context size)">
            {readout}
          </span>
        </>
      ) : null}
    </div>
  );
}

/** THE PRE-SEND PREVIEW STRIP (the 2026-09-04 batch's own brief, item 3: "review it like ChatGPT
 * / Claude Code desktop does"; widened to N thumbnails by the 2026-09-19 multi-image batch).
 * Renders above the textarea, driven entirely by `ui/attachment.ts`'s `attachmentStripStateFor`
 * decision -- this component only draws what that decision says, it decides nothing itself.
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
 * Quiet by design (the brief's own words: "heat is spent only on Send; the strip uses the
 * surface/rule tokens") -- `surface-well`/`rule`, no `--heat` or `--steel` anywhere in this
 * component. Exported (this batch) so `Composer.test.ts` can render it directly via
 * `react-dom/server`'s `renderToStaticMarkup` -- no DOM, no `@testing-library/react` (Global
 * Constraint 13), the same "pure decision, pure markup, tested separately from the rest of a
 * many-prop component" split `ui/heat.ts`/`HeatGauge` already draws one section up. */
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
    <div data-attachment-strip data-attachment-state={attachment.kind} className="flex flex-wrap items-center gap-2">
      {attachment.items.map((item) => (
        <AttachmentChip key={item.localId} item={item} imageContext={imageContext} onRemove={onRemove} />
      ))}
    </div>
  );
}

/** One strip entry -- either the "uploading…" placeholder (the client's OWN measured facts,
 * since `blob_stored` has not answered yet for this one) or a real thumbnail (`imageContext`, the
 * SAME `served`/`getObjectUrl` shape `ui/Transcript.tsx`'s `ChatImages` already renders from --
 * reused, not duplicated). Both carry the remove (×) control
 * (`data-attachment-remove={item.localId}`) -- unlike the single-slot batch, an `"uploading"`
 * entry IS removable now: `discard_pending_attachment`'s own doc explains why that is safe
 * (the in-flight `blob/put` still runs to completion; its eventual confirmation is simply
 * dropped, the same harmless-orphaned-blob reasoning that control always relied on). */
function AttachmentChip({
  item,
  imageContext,
  onRemove,
}: {
  readonly item: AttachmentStripItem;
  readonly imageContext: ImageRenderContext;
  readonly onRemove: (localId: number) => void;
}): ReactElement {
  const removeButton = (
    <button
      type="button"
      onClick={() => onRemove(item.localId)}
      data-attachment-remove={item.localId}
      aria-label="remove attached image"
      title="remove attached image"
      className="shrink-0 rounded-control border border-rule px-2 py-1 font-label text-xs text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:border-steel hover:text-body"
    >
      ×
    </button>
  );
  if (item.kind === "uploading") {
    return (
      <div className="flex items-center gap-2 rounded-card border border-dashed border-rule-strong bg-surface-well px-2 py-1.5">
        <span aria-hidden="true" className="h-10 w-10 shrink-0 animate-pulse rounded-chip bg-surface-card" />
        <span className="max-w-[9rem] truncate font-label text-xs text-muted">
          uploading… {item.width}×{item.height} {item.mime}
        </span>
        {removeButton}
      </div>
    );
  }
  const { image } = item;
  // Reuses `ui/Transcript.tsx`'s own served/unserved/in-flight decision verbatim
  // (`ChatImages`'s own doc) -- `imageContext.served` is `false` only when `Blobs` itself is
  // unserved (unreachable in practice, `blobsServed`'s own doc), and `getObjectUrl` returns
  // `undefined` for the brief window between staging and the `fetch_blob` this reducer now kicks
  // off the instant `blob_stored` confirms the attachment (`advanceBlobPut`, `runtime/reducer.ts`).
  const objectUrl = imageContext.served ? imageContext.getObjectUrl(image.hash) : undefined;
  return (
    <div className="flex items-center gap-2 rounded-card border border-rule bg-surface-well px-2 py-1.5">
      {objectUrl !== undefined ? (
        <img
          data-chat-image="served"
          src={objectUrl}
          width={image.width}
          height={image.height}
          alt={`${image.mime} image, ${image.width}x${image.height}`}
          className="h-10 w-10 shrink-0 rounded-chip border border-rule object-cover"
        />
      ) : (
        <span aria-hidden="true" data-chat-image="placeholder" className="flex h-10 w-10 shrink-0 items-center justify-center rounded-chip border border-dashed border-rule-strong font-label text-[9px] text-muted">
          img
        </span>
      )}
      <span className="max-w-[9rem] truncate font-label text-xs text-muted">
        {image.width}×{image.height} · {image.mime}
      </span>
      {removeButton}
    </div>
  );
}

export interface ComposerProps {
  /** `turnIsRunning(state)` (F9 fix) -- true whenever a turn is genuinely running, whether THIS
   * client's own slot is occupied or another connected client started it. */
  readonly running: boolean;
  /** `canStopButton(state)` -- precomputed by `ui/App.tsx` (Constraint 14: this component never
   * imports `Connected`/`Capabilities` itself). Gates the Stop button AND whether `Esc` mid-turn
   * actually sends anything (the reducer's own `interrupt_turn` case re-checks this
   * independently; this boolean only decides what the UI *offers*). */
  readonly canStop: boolean;
  /** `state.turnRunningSince` (F9 fix): the epoch-ms `TurnStarted` timestamp, or `null` when
   * nothing is known -- used only to compute the placeholder's elapsed-time suffix, at RENDER
   * time (`Date.now()` belongs here, not in the pure reducer). */
  readonly turnRunningSince: number | null;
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
   * "`ui/App.tsx` narrows it, this component renders it" split `heat` above already uses
   * (Constraint 14). */
  readonly attachment: AttachmentStripState;
  /** Every staged image's own thumbnail -- the SAME `ImageRenderContext` `ui/Transcript.tsx`'s
   * `ChatImages` already reads (`served`/`getObjectUrl`), reused verbatim rather than duplicated:
   * each chip's thumbnail is resolved through the identical `fetch_blob`/`AppState.blobObjectUrls`
   * path a served image in the transcript already uses (`advanceBlobPut`, `runtime/reducer.ts`,
   * fetches it the instant EACH attachment stages, for exactly this). */
  readonly imageContext: ImageRenderContext;
  /** One chip's own remove (×) control -- dispatches `discard_pending_attachment` with that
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
  /** Dispatches `set_mode` (`runtime/reducer.ts`) -- the same `AppEvent` `ModeChip`'s own click/
   * keyboard toggle always produces, never a second path. */
  readonly onToggleMode: () => void;
  /** Picks a permission mode BY NAME (ui-mac-native-plan.md T3, D8): dispatches `set_mode` with
   * `target`, the picker form `runtime/reducer.ts` gained in T1b -- the same request path and
   * guards as the cycle above, but naming the mode already in effect is a silent no-op. OPTIONAL
   * and nothing reads it yet: the restyled mode dropdown (T6) is what calls it, and `ui/App.tsx`
   * threads it now so that task never has to touch the shell. */
  readonly onSetMode?: (target: PermissionMode) => void;
  /** skills-plan.md Task 16 (skills.md §10.2): the last `skill/list` reply for the active
   * session, `null` before the `/` menu has ever opened this session -- threaded down from
   * `state.skills` (`ui/App.tsx`, Constraint 14). */
  readonly skillsCatalog: SkillsCatalog | null;
  /** Dispatches `open_skill_menu` (`runtime/reducer.ts`) -- called every time the `/` menu
   * transitions from closed to open, never on every keystroke while it stays open (this file's
   * own `useEffect`, keyed on that transition). */
  readonly onOpenSkillMenu: () => void;
  /** ui-product-pass.md U2 (Signature item 2): everything the status strip's heat gauge reads,
   * as ONE precomputed prop -- the same "`ui/App.tsx` narrows it, this component renders it"
   * shape `models`/`skillsCatalog` already use (Constraint 14). See {@link ComposerHeat}. */
  readonly heat: ComposerHeat;
}

/** The gauge's inputs plus the one number the strip prints beside it.
 *
 * `bodyTokens`/`bodyBudget`/`justCompacted` are `ui/heat.ts`'s own {@link HeatInput}, reused
 * rather than restated so the gauge's contract lives in exactly one place. `sessionTokens` is
 * separate on purpose: it is NOT the gauge's fill, it is `AppState.tokens` -- the running fold of
 * every `MetricSample::Tokens` on the active session -- and conflating a session total with a
 * live body size is the specific dishonesty `ui/heat.ts`'s `tokenReadout` doc exists to prevent. */
export interface ComposerHeat extends HeatInput {
  /** `AppState.tokens` verbatim (`runtime/reducer.ts`), `null` before the first sample. */
  readonly sessionTokens: { readonly input: number; readonly output: number } | null;
}

export function Composer({
  running,
  canStop,
  turnRunningSince,
  onSubmit,
  onInterrupt,
  onAttachImage,
  attachment,
  imageContext,
  onRemoveAttachment,
  models,
  currentModelName,
  onSwitchModel,
  mode,
  modePendingTo,
  modeChipDisabled,
  onToggleMode,
  skillsCatalog,
  onOpenSkillMenu,
  heat,
}: ComposerProps): ReactElement {
  const [text, setText] = useState("");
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

  return (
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
      // `data-jump-latest` already uses in `ui/Transcript.tsx`. The visual itself is a token-
      // styled steel dashed outline (`--steel`, `border-dashed`) plus a faint steel tint -- steel,
      // not heat: this is a "where a drop would land" affordance, not a happening/do action
      // (`ui/README.md`'s own heat rule, the same reasoning `HeatGauge`'s unknown-state dashed
      // outline already uses one file over).
      data-drop-active={dropActive || undefined}
      className={
        "flex flex-col gap-2.5 border-t border-rule bg-surface-page p-3 transition-colors duration-(--dur-fast) ease-(--ease)" +
        (dropActive ? " outline outline-2 -outline-offset-2 outline-dashed outline-steel bg-[color-mix(in_srgb,var(--steel)_6%,var(--surface-page))]" : "")
      }
    >
      <AttachmentStrip attachment={attachment} imageContext={imageContext} onRemove={onRemoveAttachment} />
      <div className="relative flex items-end gap-2">
        {/* skills.md §10.2 (skills-plan.md Task 16): the composer's own `/` menu, anchored to
            this row so it floats ABOVE the textarea -- the same upward-popover idiom
            `ui/ModelChip.tsx`'s own menu already uses one row over. */}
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
          placeholder={running ? turnRunningPlaceholder(turnRunningSince) : undefined}
          autoFocus
          aria-label="message"
          rows={1}
          // U-fixup item 3: the global `:focus-visible` ring (`index.css`) is a 2px `--heat`
          // outline -- right for a button or a link, but on a field this LARGE it read as an
          // error state (01-cold-load.png / 02-tool-card.png), and heat is reserved for
          // happening/do (`ui/README.md`'s own rule) -- a field merely being focused is neither.
          // Quieted here, on this one element, rather than in the global rule: a 1px `--steel`
          // border shift (steel is "where/what," exactly what a focused field IS) plus a soft
          // inset in the same colour, standing in for the outline this element alone suppresses.
          // Send (below) stays the one heat-filled control on this page.
          className="max-h-40 min-h-[2.5rem] flex-1 resize-none rounded-card border border-rule bg-surface-card px-3 py-2 font-body text-sm text-body transition-colors duration-(--dur-fast) ease-(--ease) placeholder:font-body placeholder:text-muted placeholder:italic focus-visible:border-steel focus-visible:shadow-[inset_0_0_0_3px_color-mix(in_srgb,var(--steel)_14%,transparent)] focus-visible:outline-none"
        />
        {/* The file-picker button (this batch's own brief, item 2): a bordered, plain control --
            same "not the primary, so not heat" stance `StopButton` already takes -- beside Send.
            The real picker UI is the hidden native `<input type="file">` just below; this button
            only forwards a click to it (`handleAttachClick`). Refusals (oversized, unserved,
            slot busy) are the REDUCER's decision either way, mirrored verbatim from paste/drop --
            this button is never disabled for any of them, the same "always call through, let the
            reducer say no" stance `onAttachImage`'s own doc already states for paste. */}
        <button
          type="button"
          onClick={handleAttachClick}
          data-attach-image
          aria-label="attach image"
          title="attach image"
          className="h-10 shrink-0 rounded-control border border-rule-strong px-3 font-label text-sm text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:border-steel hover:text-steel"
        >
          <span aria-hidden="true">📎</span>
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
        {/* THE ONE HEAT-FILLED CONTROL ON THIS PAGE (ui-product-pass.md's heat rule: heat means
            happening/do, and Send is the do). Token-driven (`--btn-primary-*`, index.css): solid
            `--heat` with this theme's own page colour as its ink, in BOTH themes, from the tokens
            alone -- no theme conditional here. Hover is two token moves: a 12 %-accent gradient
            overlay and an `--accent-hover` border (a step from `--heat` toward its own white-hot
            core). Nothing scales, nothing lifts. Every other control in this shell is bordered or
            plain, which is what keeps this one legible as the primary. */}
        <button
          type="submit"
          // The visible word switches with the turn (`composerPrimaryLabel`, above); the
          // accessible name does not -- "send message" names what this control's ROLE in the
          // form always is (the one control that dispatches the draft), stable across the state
          // change the same way `aria-label="message"` on the textarea never changes either.
          aria-label="send message"
          className="h-10 shrink-0 rounded-control border border-(--btn-primary-border) bg-(--btn-primary-bg) px-4 text-sm font-[600] text-(--btn-primary-fg) transition-colors duration-(--dur-fast) ease-(--ease) hover:border-(--accent-hover) hover:bg-[linear-gradient(color-mix(in_srgb,var(--accent)_12%,transparent),color-mix(in_srgb,var(--accent)_12%,transparent))] disabled:opacity-40"
        >
          {composerPrimaryLabel(running ? "running" : "idle")}
        </button>
        {canStop ? <StopButton onStop={onInterrupt} /> : null}
      </div>
      {/* THE STATUS STRIP (ui-product-pass.md's Layout sketch, the bottom row verbatim:
          `[ heat gauge ████████░░░░ 71% · 200k ] [ model ▾ ]`). The gauge leads it, the model
          chip follows. `ModelChip` still returns `null` on an empty roster (Constraint 2), which
          now leaves the gauge alone on the row rather than removing the row -- the gauge is a
          property of the SESSION, not of the model roster, so it does not disappear with the
          chip. Wraps at narrow widths instead of overflowing, since below 720px this row shares a
          much shorter line. */}
      <div data-composer-strip className="flex flex-wrap items-center gap-x-4 gap-y-2">
        <HeatGauge reading={heatReading(heat)} readout={tokenReadout(heat.sessionTokens)} />
        {/* permission-modes-plan.md Task 9 (permission-modes.md §12.1's Ruling P13): the mode
            chip sits to the LEFT of the model chip -- `ModeChip` returns `null` on an unloaded
            mode (Ruling P7) the same way `ModelChip` returns `null` on an empty roster
            (Constraint 2), so neither chip's own absence disturbs the other's placement. */}
        <ModeChip mode={mode} pendingTo={modePendingTo} disabled={modeChipDisabled} onToggle={onToggleMode} />
        <ModelChip models={models} currentModelName={currentModelName} onSwitchModel={onSwitchModel} />
      </div>
    </form>
  );
}
