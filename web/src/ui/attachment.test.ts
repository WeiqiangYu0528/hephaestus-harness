// The pre-send attachment strip's decision, pinned with no DOM at all (Global Constraint 13 --
// `vitest.config.ts` runs `environment: "node"`; there is no renderer at layer 1). The MARKUP is
// Playwright's territory; everything that decides WHICH of the three strip states applies, and
// with what facts, is `ui/attachment.ts`, and this file exercises it directly -- the same split
// `heat.test.ts` already applies to `heatReading`.
import { describe, expect, it } from "vitest";

import type { ChatImage } from "../runtime/store";
import type { BlobHash } from "../wire/generated/BlobHash";
import { attachmentStripStateFor } from "./attachment";
import type { AttachmentStripInput } from "./attachment";

function hash(value: string): BlobHash {
  return value as BlobHash;
}

const IMAGE: ChatImage = { hash: hash("h1"), mime: "image/png", width: 9, height: 9 };

describe("attachmentStripStateFor", () => {
  it("reads empty with nothing staged and nothing in flight", () => {
    const input: AttachmentStripInput = { pendingIntent: null, pendingAttachment: null };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "empty" });
  });

  it("reads uploading while a blob/put is in flight, carrying the CLIENT's own measured facts", () => {
    const input: AttachmentStripInput = {
      pendingIntent: { kind: "awaiting_blob_put", mime: "image/jpeg", width: 4, height: 2 },
      pendingAttachment: null,
    };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "uploading", mime: "image/jpeg", width: 4, height: 2 });
  });

  it("reads staged once a real attachment is confirmed, carrying the SERVER's own echoed image verbatim", () => {
    const input: AttachmentStripInput = { pendingIntent: null, pendingAttachment: IMAGE };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "staged", image: IMAGE });
  });

  it("an unrelated in-flight PendingIntent (e.g. a session switch) is neither uploading nor staged", () => {
    const input: AttachmentStripInput = { pendingIntent: { kind: "awaiting_close" }, pendingAttachment: null };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "empty" });
  });

  it("prefers uploading over a stale staged attachment, defensively, even though the reducer never lets both be true at once", () => {
    const input: AttachmentStripInput = {
      pendingIntent: { kind: "awaiting_blob_put", mime: "image/png", width: 1, height: 1 },
      pendingAttachment: IMAGE,
    };
    expect(attachmentStripStateFor(input)).toEqual({ kind: "uploading", mime: "image/png", width: 1, height: 1 });
  });
});
