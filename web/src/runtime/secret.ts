// The auth secret lives ONLY in memory for the life of the tab (Global Constraint 1, spec
// §2.3; Amendment 1 struck `sessionStorage` as a carrier). `location.hash` is read exactly
// once -- the first call to `readSecret` or `projectMenuOffered` -- and the hash is stripped via
// `history.replaceState` immediately, before anything else can read it back off the URL bar, a
// bookmark, browser history, or a screen share. Never written to `localStorage` or
// `sessionStorage`, never sent in a query string, never logged: a `console.log` of this
// module's own return value would be the leak this file exists to prevent.
//
// The fragment has two valid shapes, `#k=<64 hex>` and `#k=<64 hex>&project-menu=1`, and nothing
// else is accepted. Only the Mac app appends the flag; the gateway never does. It carries no
// secret and no path, and it means one thing: this window can show a native project menu.
//
// No jsdom (Global Constraint 13): this reads the ambient `location`/`history` globals a real
// browser tab provides (typed via `tsconfig.json`'s `"DOM"` lib, no import needed). Plain-node
// Vitest has neither global by default -- `secret.test.ts` stands both in with
// `vi.stubGlobal`, which is exactly the seam a real browser's own globals fill in production.

const HASH_PATTERN = /^#k=([0-9a-f]{64})(&project-menu=1)?$/;

/** What one read of `location.hash` decided: the secret, and whether the Mac app's
 * `&project-menu=1` came with it. `secret` is `null` when the hash carries no usable `#k=`
 * fragment -- gateway-crate.md §5.6's "run `hephaestus gui`" screen is what renders then (the
 * assets are unauthenticated, so that much can render with no secret at all) -- and the flag is
 * never `true` without a secret. */
interface LaunchFragment {
  readonly secret: string | null;
  readonly projectMenu: boolean;
}

const NO_FRAGMENT: LaunchFragment = { secret: null, projectMenu: false };

function parseFragment(hash: string): LaunchFragment {
  const match = HASH_PATTERN.exec(hash);
  if (!match) {
    return NO_FRAGMENT;
  }
  const secret = match[1];
  if (secret === undefined) {
    return NO_FRAGMENT;
  }
  return { secret, projectMenu: match[2] !== undefined };
}

let cachedFragment: LaunchFragment | undefined;

/** The one read: the first call (from either export below) reads `location.hash` and, if it
 * carries a secret, strips the whole fragment via `history.replaceState` before returning. Every
 * later call returns the cached answer without touching `location`/`history` again --
 * idempotent by construction, so a caller never has to worry about calling it more than once, or
 * about which export it called first. */
function readFragment(): LaunchFragment {
  if (cachedFragment !== undefined) {
    return cachedFragment;
  }
  const fragment = parseFragment(location.hash);
  cachedFragment = fragment;
  if (fragment.secret !== null) {
    history.replaceState(null, "", location.pathname + location.search);
  }
  return fragment;
}

/** Reads the secret exactly once: the first call reads `location.hash` and, if it carries a
 * secret, strips it via `history.replaceState` before returning. Every later call returns the
 * cached value without touching `location`/`history` again. */
export function readSecret(): string | null {
  return readFragment().secret;
}

/** Whether the page was launched with the Mac app's `&project-menu=1` (the fragment was exactly
 * `#k=<64 hex>&project-menu=1`). Shares `readSecret`'s single read and strip, in either order:
 * whichever of the two runs first does both jobs, the other returns the cached answer. The
 * sidebar's project button is the only reader of the flag. */
export function projectMenuOffered(): boolean {
  return readFragment().projectMenu;
}

/** Test-only escape hatch, mirroring `gateway::fence::Fenced::for_test`'s precedent for a
 * test-only constructor living in production source: a real page has no way to make this
 * module forget a secret it already stripped, but each test needs a clean module-memory slate. */
export function resetForTests(): void {
  cachedFragment = undefined;
}
