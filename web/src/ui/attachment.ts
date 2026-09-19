// THE PRE-SEND ATTACHMENT STRIP'S PURE HALF (the 2026-09-04 drag-and-drop/file-picker batch --
// the maintainer's own ask: "when we drop an image, can we review it like ChatGPT / Claude Code
// desktop does?" -- widened from a single slot to N staged images by the 2026-09-19 multi-image
// batch). Mirrors `ui/heat.ts`'s own split: `ui/Composer.tsx` renders the strip, but the
// DECISION -- empty, uploading, or staged, and with what facts, per image -- lives here as a
// total pure function `attachment.test.ts` can exercise directly with no DOM (Global Constraint
// 13, `vitest.config.ts`'s `environment: "node"`).
//
// `AppState.pendingAttachments` already carries everything this needs (`runtime/reducer.ts`'s
// own doc on that field -- an ORDERED list of `PendingAttachment`, each `"uploading"` or
// `"staged"`) -- this file adds no new state, only a narrower, UI-shaped VIEW of it, the same
// "`ui/App.tsx` narrows it, this component renders it" split `ComposerHeat` already uses one file
// over (Constraint 14). `pendingIntent` is no longer part of this decision at all: the
// single-slot batch read `pendingIntent.kind === "awaiting_blob_put"` to know an upload was in
// flight because the client-measured facts lived nowhere else; `PendingAttachment` now carries
// those facts on the entry itself, so this file never needs to know WHICH `blob/put` (if any) is
// literally on the wire at this instant, only which entries have not yet been confirmed.
import type { AppState, ChatImage } from "../runtime/store";

/** Everything {@link attachmentStripStateFor} needs, and nothing else -- `Pick`ed rather than
 * restated so this stays a live view of `AppState.pendingAttachments`'s own contract instead of a
 * second, competing description of it. */
export type AttachmentStripInput = Pick<AppState, "pendingAttachments">;

/** One thumbnail's own decision -- `localId` is `PendingAttachment.localId` carried through
 * unchanged, so `ui/Composer.tsx` can wire the remove control (`data-attachment-remove`) to the
 * SAME identity `discard_pending_attachment` expects, with no re-derivation. */
export type AttachmentStripItem =
  | { readonly localId: number; readonly kind: "uploading"; readonly mime: string; readonly width: number; readonly height: number }
  | { readonly localId: number; readonly kind: "staged"; readonly image: ChatImage };

/** The strip's own three states -- a discriminated union, not two independently-nullable flags,
 * so "nothing to show" and "what to show" are the same fact by construction (mirroring
 * `HeatReading`'s own shape one file over: `ui/heat.ts`). Widened by the 2026-09-19 multi-image
 * batch: `"uploading"`/`"staged"` now each carry the WHOLE ordered `items` list (every staged
 * image, not only the one that decided the overall state) rather than one image's own facts --
 * `data-attachment-state` keeps exactly the same three string values it always had
 * (`"empty"`/`"uploading"`/`"staged"`), so nothing that reads that attribute needs to change,
 * only what rides alongside it. */
export type AttachmentStripState =
  | { readonly kind: "empty" }
  /** At least one entry still lacks a confirmed hash -- the overall strip reads `"uploading"`
   * even if OTHER entries in `items` are already `"staged"`, since the strip as a whole is not
   * yet ready to submit everything the human attached (mirrors "uploading while ANY is in
   * flight," this batch's own brief). */
  | { readonly kind: "uploading"; readonly items: readonly AttachmentStripItem[] }
  /** Every entry is confirmed -- `items` is never empty here (an empty `pendingAttachments`
   * reads `"empty"` above instead). */
  | { readonly kind: "staged"; readonly items: readonly AttachmentStripItem[] };

/** The strip's whole decision, in one total function: map every entry of `pendingAttachments` to
 * its own {@link AttachmentStripItem} (in the SAME order the reducer staged them, which is also
 * submit order -- `contentBlocksFor`'s own doc), then the overall state is `"uploading"` if ANY
 * item still is, else `"staged"` if there is at least one item, else `"empty"`. */
export function attachmentStripStateFor({ pendingAttachments }: AttachmentStripInput): AttachmentStripState {
  if (pendingAttachments.length === 0) {
    return { kind: "empty" };
  }
  const items: AttachmentStripItem[] = pendingAttachments.map((attachment) =>
    attachment.status === "staged"
      ? { localId: attachment.localId, kind: "staged", image: attachment.image }
      : { localId: attachment.localId, kind: "uploading", mime: attachment.mime, width: attachment.width, height: attachment.height },
  );
  const anyUploading = items.some((item) => item.kind === "uploading");
  return anyUploading ? { kind: "uploading", items } : { kind: "staged", items };
}
