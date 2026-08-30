// gui.md §8 item 7 (batch G2b, coordinator ruling 2026-08-30): the served path the prior batch
// (G2) could not test at all, because `GET /blob/{hash}` did not exist yet -- every image in
// that batch's own e2e coverage rendered the inert placeholder regardless of what `Capability::
// Blobs` advertised (web-client.md §11.3's own STOP). The route is real now
// (`crates/gateway/src/route.rs`'s `Route::Blob`, backed by `hephaestus_server::BlobReader`),
// so this file proves the CLIENT half end to end against a REAL daemon: paste a real image,
// submit it, and assert a real, sized `<img data-chat-image="served">` renders with the bytes
// having actually arrived over the network -- not merely that the reducer decided to render one.
//
// The unserved case (`data-chat-image="placeholder"`, no fetch ever attempted) is deliberately
// NOT re-proven here: every real daemon serves `Blobs` unconditionally (CLAUDE.md's own
// capability table), so there is no real daemon configuration this file could point at to
// exercise that branch -- it stays proven at the unit level (`src/runtime/reducer.test.ts`),
// which can fabricate an unserved `Connected` the way no real daemon ever produces one.
//
// PASTE MECHANISM: `ui/Composer.tsx`'s `pastedImageFrom` reads `event.clipboardData` off a
// native `paste` event -- there is no way to drive an OS-level clipboard paste through
// Playwright's own input API, so this test builds the same shape by hand, entirely inside the
// page: a real PNG (`canvas.toBlob`, decodable by this browser's own `createImageBitmap`, the
// same call `pastedImageFrom` itself makes) wrapped in a `File`, carried by a `DataTransfer`,
// dispatched as a real `ClipboardEvent` at the composer textarea. Nothing here mocks
// `fetch`, the WebSocket, or `blob/put`/`blob/get` -- every byte crosses the real wire.
import type { Response } from "@playwright/test";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

test.describe("flow: GET /blob/{hash} accelerator, served path (batch G2b)", () => {
  test("pasting an image, submitting it, and the served route delivering real bytes", async ({ page }) => {
    const daemon = await spawnDaemon({ echo: true });
    try {
      // Wire evidence (chat.spec.ts's own convention): every outgoing/incoming WebSocket text
      // frame, in order, so `blob/put` really left and `blob_stored` really came back before
      // this test ever presses Enter -- no sleep, no timer, an auto-retrying poll instead.
      const sentFrames: string[] = [];
      const receivedFrames: string[] = [];
      page.on("websocket", (ws) => {
        ws.on("framesent", (frame) => {
          if (typeof frame.payload === "string") {
            sentFrames.push(frame.payload);
          }
        });
        ws.on("framereceived", (frame) => {
          if (typeof frame.payload === "string") {
            receivedFrames.push(frame.payload);
          }
        });
      });

      // Every real HTTP response for `/blob/{hash}` -- the network-level proof the bytes
      // actually arrived, independent of whatever the DOM ends up rendering.
      const blobResponses: Response[] = [];
      page.on("response", (response) => {
        if (response.url().includes("/blob/")) {
          blobResponses.push(response);
        }
      });

      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await expect(composer).toBeVisible();

      // Paste a real 2x2 red PNG -- rendered by THIS browser's own canvas, decoded by THIS
      // browser's own `createImageBitmap` inside `pastedImageFrom`, exactly the shape a real
      // screenshot paste takes. `bubbles: true` matters: React's paste handler is attached via
      // event delegation, and a non-bubbling synthetic event would never reach it.
      await page.evaluate(async () => {
        const canvas = document.createElement("canvas");
        canvas.width = 2;
        canvas.height = 2;
        const context = canvas.getContext("2d");
        if (context === null) {
          throw new Error("2d canvas context unavailable");
        }
        context.fillStyle = "red";
        context.fillRect(0, 0, 2, 2);
        const blob = await new Promise<Blob>((resolve, reject) => {
          canvas.toBlob((result) => {
            if (result === null) {
              reject(new Error("canvas.toBlob returned null"));
              return;
            }
            resolve(result);
          }, "image/png");
        });
        const file = new File([blob], "pixel.png", { type: "image/png" });
        const dataTransfer = new DataTransfer();
        dataTransfer.items.add(file);
        const textarea = document.querySelector('textarea[aria-label="message"]');
        if (!(textarea instanceof HTMLTextAreaElement)) {
          throw new Error("composer textarea not found");
        }
        const pasteEvent = new ClipboardEvent("paste", { clipboardData: dataTransfer, bubbles: true, cancelable: true });
        textarea.dispatchEvent(pasteEvent);
      });

      // `blob/put` left, and the server answered `blob_stored` -- the pending-attachment
      // intent (`runtime/reducer.ts`'s `awaiting_blob_put`) has settled by the time both are
      // true, so the submit below is guaranteed to see a staged attachment, not a race against
      // it.
      await expect.poll(() => sentFrames.some((frame) => frame.includes('"blob/put"'))).toBe(true);
      await expect.poll(() => receivedFrames.some((frame) => frame.includes('"blob_stored"'))).toBe(true);

      await composer.fill("here is a screenshot");
      await composer.press("Enter");
      await expect.poll(() => sentFrames.some((frame) => frame.includes('"turn/submit"'))).toBe(true);

      // The served path: the confirmed user echo renders a REAL, sized <img>, never the
      // placeholder -- proving the object URL resolved AND that Transcript actually swapped in
      // the served rendering once `Capability::Blobs` (served unconditionally, CLAUDE.md) and
      // the fetch both came through.
      const userRow = page.locator('[data-chat-kind="user"]', { hasText: "here is a screenshot" });
      const image = userRow.locator('img[data-chat-image="served"]');
      await expect(image).toBeVisible();
      await expect(userRow.locator('[data-chat-image="placeholder"]')).toHaveCount(0);

      // The bytes actually arrived over the network: a real `GET /blob/{hash}`, `200`, with
      // the immutable Cache-Control this batch's own ruling promises -- not merely that the
      // reducer decided an <img> tag belonged on screen.
      await expect.poll(() => blobResponses.length).toBeGreaterThan(0);
      const [blobResponse] = blobResponses;
      if (blobResponse === undefined) {
        throw new Error("no /blob/ response was observed");
      }
      expect(blobResponse.status()).toBe(200);
      const headers = await blobResponse.headers();
      expect(headers["cache-control"]).toBe("public, max-age=31536000, immutable");
      expect(headers["content-type"]).toBe("image/png");

      // The <img> actually decoded real pixels -- the browser's own proof the object URL named
      // complete, real bytes, not an empty or truncated blob.
      await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalWidth)).toBe(2);
      await expect.poll(() => image.evaluate((element: HTMLImageElement) => element.naturalHeight)).toBe(2);
    } finally {
      await daemon.stop();
    }
  });
});
