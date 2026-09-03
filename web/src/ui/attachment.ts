// THE PRE-SEND ATTACHMENT STRIP'S PURE HALF (the 2026-09-04 drag-and-drop/file-picker batch --
// the maintainer's own ask: "when we drop an image, can we review it like ChatGPT / Claude Code
// desktop does?"). Mirrors `ui/heat.ts`'s own split: `ui/Composer.tsx` renders the strip, but the
// DECISION -- empty, uploading, or staged, and with what facts -- lives here as a total pure
// function `attachment.test.ts` can exercise directly with no DOM (Global Constraint 13,
// `vitest.config.ts`'s `environment: "node"`).
//
// `AppState.pendingAttachment`/`.pendingIntent` already carry everything this needs
// (`runtime/reducer.ts`'s own doc on both fields -- `pendingAttachment` is the ONE staged
// `ChatImage`, `pendingIntent.kind === "awaiting_blob_put"` is the in-flight upload) -- this file
// adds no new state, only a narrower, UI-shaped VIEW of the same two fields, the same
// "`ui/App.tsx` narrows it, this component renders it" split `ComposerHeat` already uses one file
// over (Constraint 14).
import type { AppState } from "../runtime/store";
import type { ChatImage } from "../runtime/store";

/** Everything {@link attachmentStripStateFor} needs, and nothing else -- the same two
 * `AppState` fields `runtime/reducer.ts`'s `paste_image`/`awaiting_blob_put` cases already
 * mutate, `Pick`ed rather than restated so this stays a live view of that contract instead of a
 * second, competing description of it. */
export type AttachmentStripInput = Pick<AppState, "pendingIntent" | "pendingAttachment">;

/** The strip's own three states -- a discriminated union, not two independently-nullable flags,
 * so "nothing to show" and "what to show" are the same fact by construction (mirroring
 * `HeatReading`'s own shape one file over: `ui/heat.ts`). */
export type AttachmentStripState =
  | { readonly kind: "empty" }
  /** A `blob/put` for this image is still in flight (`runtime/reducer.ts`'s `awaiting_blob_put`
   * `PendingIntent`, its own doc) -- the strip shows the client's OWN measured facts, since the
   * server has not echoed anything back yet (Ruling B4: the confirmed facts only exist once
   * `blob_stored` answers, which is exactly what flips this state to `"staged"`). */
  | { readonly kind: "uploading"; readonly mime: string; readonly width: number; readonly height: number }
  /** A confirmed attachment, staged for the next ordinary submit -- `image` is the SAME
   * `ChatImage` `runtime/reducer.ts`'s `awaiting_blob_put` reply arm built from the server's own
   * echoed facts, never re-derived here. */
  | { readonly kind: "staged"; readonly image: ChatImage };

/** The strip's whole decision, in one total function.
 *
 * `awaiting_blob_put` is checked FIRST: the reducer never lets `pendingIntent.kind ===
 * "awaiting_blob_put"` and a non-null `pendingAttachment` from a DIFFERENT upload be true at the
 * same instant (a paste/drop/pick while one is already in flight is refused outright -- Refusal 3
 * in `runtime/reducer.ts`'s `paste_image` case -- so no second `blob/put` can ever be in flight
 * over a real one already staged), but the ordering is written explicitly anyway rather than
 * relying on that invariant silently, the same defensive-but-explicit stance `ui/heat.ts`'s own
 * `heatReading` doc takes for its own unreachable-in-practice ordering. */
export function attachmentStripStateFor({ pendingIntent, pendingAttachment }: AttachmentStripInput): AttachmentStripState {
  if (pendingIntent !== null && pendingIntent.kind === "awaiting_blob_put") {
    return { kind: "uploading", mime: pendingIntent.mime, width: pendingIntent.width, height: pendingIntent.height };
  }
  if (pendingAttachment !== null) {
    return { kind: "staged", image: pendingAttachment };
  }
  return { kind: "empty" };
}
