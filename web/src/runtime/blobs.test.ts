// No jsdom (Global Constraint 13, `secret.test.ts`'s own precedent): `fetch`/`URL.createObjectURL`/
// `URL.revokeObjectURL` are stubbed globals here, exactly the way that file stands in for
// `location`/`history` -- plain-node Vitest has `fetch` (global since Node 18) but not the
// `Blob`-URL half of the `URL` API, so both need a stand-in for this module's own two calls to
// stay testable with no real browser and no real network.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BlobHash } from "../wire/generated/BlobHash";
import { cachedObjectUrlForTests, fetchBlob, resetBlobCache } from "./blobs";

function hash(value: string): BlobHash {
  return value as BlobHash;
}

/** A minimal `Response`-shaped fake -- this module only ever reads `.ok`, `.status`, and calls
 * `.blob()`, so a full `Response` polyfill would be otherwise-untested surface. */
function fakeResponse(ok: boolean, status: number, body: unknown = "bytes"): { ok: boolean; status: number; blob: () => Promise<unknown> } {
  return { ok, status, blob: () => Promise.resolve(body) };
}

describe("fetchBlob", () => {
  let createObjectURLCalls: unknown[];
  let revokeObjectURLCalls: string[];
  let nextUrl: number;

  beforeEach(() => {
    resetBlobCache();
    createObjectURLCalls = [];
    revokeObjectURLCalls = [];
    nextUrl = 0;
    vi.stubGlobal("URL", {
      ...URL,
      createObjectURL: (blob: unknown) => {
        createObjectURLCalls.push(blob);
        nextUrl += 1;
        return `blob:fake-${nextUrl}`;
      },
      revokeObjectURL: (url: string) => {
        revokeObjectURLCalls.push(url);
      },
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("fetches `/blob/{hash}` with `Authorization: Bearer <secret>` and resolves to an object URL", async () => {
    const requests: { url: string; init: RequestInit | undefined }[] = [];
    vi.stubGlobal("fetch", (url: string, init: RequestInit) => {
      requests.push({ url, init });
      return Promise.resolve(fakeResponse(true, 200));
    });

    const url = await fetchBlob(hash("abc123"), "deadbeef");

    expect(requests).toHaveLength(1);
    expect(requests[0]?.url).toBe("/blob/abc123");
    expect(requests[0]?.init?.headers).toEqual({ Authorization: "Bearer deadbeef" });
    expect(url).toBe("blob:fake-1");
    expect(createObjectURLCalls).toEqual(["bytes"]);
  });

  it("caches by hash -- a second call for the same hash issues no second fetch", async () => {
    let calls = 0;
    vi.stubGlobal("fetch", () => {
      calls += 1;
      return Promise.resolve(fakeResponse(true, 200));
    });

    const first = await fetchBlob(hash("cached"), "secret");
    const second = await fetchBlob(hash("cached"), "secret");

    expect(calls).toBe(1);
    expect(second).toBe(first);
  });

  it("deduplicates a second call for the SAME hash issued before the first resolves", async () => {
    let calls = 0;
    let resolveFetch: (value: unknown) => void = () => {};
    vi.stubGlobal("fetch", () => {
      calls += 1;
      return new Promise((resolve) => {
        resolveFetch = resolve;
      });
    });

    const a = fetchBlob(hash("racing"), "secret");
    const b = fetchBlob(hash("racing"), "secret");
    resolveFetch(fakeResponse(true, 200));

    const [urlA, urlB] = await Promise.all([a, b]);
    expect(calls).toBe(1);
    expect(urlA).toBe(urlB);
  });

  it("rejects on a non-2xx response, naming the status", async () => {
    vi.stubGlobal("fetch", () => Promise.resolve(fakeResponse(false, 404)));

    await expect(fetchBlob(hash("missing"), "secret")).rejects.toThrow("404");
  });

  it("a failed fetch does not poison the cache -- a later call retries", async () => {
    let calls = 0;
    vi.stubGlobal("fetch", () => {
      calls += 1;
      return calls === 1 ? Promise.resolve(fakeResponse(false, 500)) : Promise.resolve(fakeResponse(true, 200));
    });

    await expect(fetchBlob(hash("retry"), "secret")).rejects.toThrow("500");
    const url = await fetchBlob(hash("retry"), "secret");

    expect(calls).toBe(2);
    expect(url).toBe("blob:fake-1");
  });

  it("resetBlobCache revokes every cached object URL and clears the cache", async () => {
    vi.stubGlobal("fetch", () => Promise.resolve(fakeResponse(true, 200)));

    const url = await fetchBlob(hash("evictable"), "secret");
    expect(cachedObjectUrlForTests(hash("evictable"))).toBe(url);

    resetBlobCache();

    expect(revokeObjectURLCalls).toEqual([url]);
    expect(cachedObjectUrlForTests(hash("evictable"))).toBeUndefined();
  });
});
