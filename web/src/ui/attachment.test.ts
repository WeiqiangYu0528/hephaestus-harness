// The pre-send attachment strip's decision, pinned with no DOM at all (Global Constraint 13 --
// `vitest.config.ts` runs `environment: "node"`; there is no renderer at layer 1). The MARKUP is
// `Composer.test.ts`'s territory (via `react-dom/server`); everything that decides WHICH of the
// three strip states applies, and with what facts per image, is `ui/attachment.ts`, and this file
// exercises it directly -- the same split `heat.test.ts` already applies to `heatReading`.
//
// Widened from a single staged image to an ORDERED LIST by the 2026-09-19 multi-image batch:
// `AttachmentStripInput` now carries only `pendingAttachments` (`PendingAttachment[]`) -- the
// single-slot batch's `pendingIntent` field is gone from this input entirely, since every fact
// this decision needs (including "is this one still uploading") now lives on the entry itself.
import { describe, expect, it } from "vitest";

import type { ChatImage, PendingAttachment } from "../runtime/store";
import type { BlobHash } from "../wire/generated/BlobHash";
import { attachmentStripStateFor } from "./attachment";
import type { AttachmentStripInput } from "./attachment";

function hash(value: string): BlobHash {
  return value as BlobHash;
}

const IMAGE: ChatImage = { hash: hash("h1"), mime: "image/png", width: 9, height: 9 };

function uploading(localId: number, overrides: Partial<Extract<PendingAttachment, { status: "uploading" }>> = {}): PendingAttachment {
  return { localId, status: "uploading", base64: "AAAA", mime: "image/jpeg", width: 4, height: 2, ...overrides };
}

function staged(localId: number, image: ChatImage = IMAGE): PendingAttachment {
  return { localId, status: "staged", image };
}

describe("attachmentStripStateFor", () => {
  it("reads empty with nothing staged", () => {
    const input: AttachmentStripInput = { pendingAttachments: [] };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "empty" });
  });

  it("reads uploading with one entry still in flight, carrying the CLIENT's own measured facts", () => {
    const input: AttachmentStripInput = { pendingAttachments: [uploading(1)] };
    expect(attachmentStripStateFor(input)).toEqual({
      kind: "uploading",
      items: [{ localId: 1, kind: "uploading", mime: "image/jpeg", width: 4, height: 2 }],
    });
  });

  it("reads staged once a real attachment is confirmed, carrying the SERVER's own echoed image verbatim", () => {
    const input: AttachmentStripInput = { pendingAttachments: [staged(1)] };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "staged", items: [{ localId: 1, kind: "staged", image: IMAGE }] });
  });

  it("reads uploading for the WHOLE strip when even one of several entries is still unconfirmed", () => {
    const input: AttachmentStripInput = { pendingAttachments: [staged(1), uploading(2), staged(3)] };
    const result = attachmentStripStateFor(input);
    expect(result.kind).toBe("uploading");
    expect(result).toEqual({
      kind: "uploading",
      items: [
        { localId: 1, kind: "staged", image: IMAGE },
        { localId: 2, kind: "uploading", mime: "image/jpeg", width: 4, height: 2 },
        { localId: 3, kind: "staged", image: IMAGE },
      ],
    });
  });

  it("reads staged only once EVERY entry is confirmed, preserving array order", () => {
    const second: ChatImage = { hash: hash("h2"), mime: "image/gif", width: 3, height: 3 };
    const input: AttachmentStripInput = { pendingAttachments: [staged(1, IMAGE), staged(2, second)] };
    expect(attachmentStripStateFor(input)).toEqual({
      kind: "staged",
      items: [
        { localId: 1, kind: "staged", image: IMAGE },
        { localId: 2, kind: "staged", image: second },
      ],
    });
  });

  it("carries every entry's own localId through unchanged, for the strip's own remove control to key off", () => {
    const input: AttachmentStripInput = { pendingAttachments: [uploading(7), staged(3)] };
    const result = attachmentStripStateFor(input);
    expect(result.kind !== "empty" && result.items.map((item) => item.localId)).toEqual([7, 3]);
  });
});
