// The auth secret lives ONLY in memory for the life of the tab (Global Constraint 1, spec
// §2.3; Amendment 1 struck `sessionStorage` as a carrier). `location.hash` is read exactly
// once -- the first call to `readSecret` -- and the hash is stripped via
// `history.replaceState` immediately, before anything else can read it back off the URL bar, a
// bookmark, browser history, or a screen share. Never written to `localStorage` or
// `sessionStorage`, never sent in a query string, never logged: a `console.log` of this
// module's own return value would be the leak this file exists to prevent.
//
// No jsdom (Global Constraint 13): this reads the ambient `location`/`history` globals a real
// browser tab provides (typed via `tsconfig.json`'s `"DOM"` lib, no import needed). Plain-node
// Vitest has neither global by default -- `secret.test.ts` stands both in with
// `vi.stubGlobal`, which is exactly the seam a real browser's own globals fill in production.

const HASH_PATTERN = /^#k=([0-9a-f]{64})$/;

/** The 64-hex-char secret in `hash`, or `null` when it carries no usable `#k=` fragment --
 * gateway-crate.md §5.6's "run `hephaestus gui`" screen is what renders on `null` (the assets
 * are unauthenticated, so that much can render with no secret at all). */
function extractSecret(hash: string): string | null {
  const match = HASH_PATTERN.exec(hash);
  if (!match) {
    return null;
  }
  return match[1] ?? null;
}

let cachedSecret: string | null | undefined;

/** Reads the secret exactly once: the first call reads `location.hash` and, if it carries a
 * secret, strips it via `history.replaceState` before returning. Every later call returns the
 * cached value without touching `location`/`history` again -- idempotent by construction, so a
 * caller never has to worry about calling it more than once. */
export function readSecret(): string | null {
  if (cachedSecret !== undefined) {
    return cachedSecret;
  }
  const secret = extractSecret(location.hash);
  cachedSecret = secret;
  if (secret !== null) {
    history.replaceState(null, "", location.pathname + location.search);
  }
  return secret;
}

/** Test-only escape hatch, mirroring `gateway::fence::Fenced::for_test`'s precedent for a
 * test-only constructor living in production source: a real page has no way to make this
 * module forget a secret it already stripped, but each test needs a clean module-memory slate. */
export function resetForTests(): void {
  cachedSecret = undefined;
}
