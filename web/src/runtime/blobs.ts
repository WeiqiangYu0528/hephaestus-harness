// The `GET /blob/{hash}` HTTP accelerator's client half (gui.md §8 item 7; Ruling B3a,
// protocol-amendments-gui.md §2.4): "`blob/get` is the protocol's answer and stays. `GET
// /blob/{hash}` is a `gateway`-only accelerator for the one transport that has an origin." This
// module is the ONE `fetch(` site this codebase permits outside a test file
// (`scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME`, Constraint 14) -- `ui/` never
// fetches anything; it receives object URLs already resolved, through the store.
//
// AUTH: an `<img src="/blob/{hash}">` cannot carry a header, and the route is fenced behind the
// same per-boot secret every other route requires -- so this module does not hand the browser a
// bare path at all. It fetches the bytes itself, under `Authorization: Bearer <hex>` (the SAME
// carrier `auth.rs`'s `Carrier::Bearer` already checks for `GET /healthz`, spec §6.4 -- no new
// header vocabulary), and hands the CALLER an object URL to put in `<img src>` instead.
//
// CACHE: keyed by hash and never invalidated by content -- `/blob/{hash}` is immutable by
// construction (B3a's third reason: "the name IS the bytes"), so the same hash can only ever
// name the same bytes for the life of this tab. `resetBlobCache` is the one way entries leave:
// called on a session switch (`runtime/reducer.ts`'s `installSessionForSwitch`), it revokes
// every object URL this tab minted so far rather than leaking one per image for the tab's whole
// lifetime.
import type { BlobHash } from "../wire/generated/BlobHash";

const objectUrlCache = new Map<BlobHash, string>();

/** In-flight fetches, deduplicated by hash -- two renders of the same not-yet-resolved image
 * (the pending echo AND the confirming `UserMessage` replay, for instance) must not start a
 * second network request for bytes the first is already fetching. */
const inFlight = new Map<BlobHash, Promise<string>>();

function authHeader(secretHex: string): HeadersInit {
  return { Authorization: `Bearer ${secretHex}` };
}

/** Fetches `/blob/{hash}` (same-origin, gateway-crate.md §2.3 item 6) and resolves to an object
 * URL for the decoded bytes. Cached by hash -- a second call for the same hash, whether the
 * first has resolved yet or not, never issues a second HTTP request. Rejects on a non-2xx
 * response or a network failure; `runtime/effects.ts` is what turns that rejection into a
 * `blob_fetch_failed` `AppEvent` rather than an unhandled promise rejection reaching `main.tsx`. */
export function fetchBlob(hash: BlobHash, secretHex: string): Promise<string> {
  const cached = objectUrlCache.get(hash);
  if (cached !== undefined) {
    return Promise.resolve(cached);
  }
  const already = inFlight.get(hash);
  if (already !== undefined) {
    return already;
  }
  const promise = fetch(`/blob/${hash}`, { headers: authHeader(secretHex) })
    .then((response) => {
      if (!response.ok) {
        throw new Error(`GET /blob/${hash}: ${response.status}`);
      }
      return response.blob();
    })
    .then((blob) => {
      const url = URL.createObjectURL(blob);
      objectUrlCache.set(hash, url);
      inFlight.delete(hash);
      return url;
    })
    .catch((error: unknown) => {
      inFlight.delete(hash);
      throw error;
    });
  inFlight.set(hash, promise);
  return promise;
}

/** Revokes every object URL this tab has minted and clears the cache (and any still-in-flight
 * bookkeeping) -- called on a session switch, mirroring `installSessionForSwitch`'s own
 * reasoning: a fresh `ChatLog` means every previously rendered image's `<img>` node is about to
 * be discarded too, so holding its object URL alive any longer only leaks memory. */
export function resetBlobCache(): void {
  for (const url of objectUrlCache.values()) {
    URL.revokeObjectURL(url);
  }
  objectUrlCache.clear();
  inFlight.clear();
}

/** Test-only introspection, mirroring `runtime/secret.ts`'s own `resetForTests` precedent for a
 * test-only export living in production source. */
export function cachedObjectUrlForTests(hash: BlobHash): string | undefined {
  return objectUrlCache.get(hash);
}
