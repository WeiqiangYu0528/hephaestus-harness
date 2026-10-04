import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { projectMenuOffered, readSecret, resetForTests } from "./secret";

function fakeLocation(hash: string): { hash: string; pathname: string; search: string } {
  return { hash, pathname: "/", search: "" };
}

describe("readSecret", () => {
  beforeEach(() => {
    resetForTests();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("extracts the 64-hex-char secret from a well-formed #k= hash", () => {
    const hex = "a".repeat(64);
    vi.stubGlobal("location", fakeLocation(`#k=${hex}`));
    vi.stubGlobal("history", { replaceState: vi.fn() });

    expect(readSecret()).toBe(hex);
  });

  it("strips the hash via history.replaceState before returning, exactly once", () => {
    const hex = "b".repeat(64);
    const replaceState = vi.fn();
    vi.stubGlobal("location", fakeLocation(`#k=${hex}`));
    vi.stubGlobal("history", { replaceState });

    readSecret();

    expect(replaceState).toHaveBeenCalledTimes(1);
    expect(replaceState).toHaveBeenCalledWith(null, "", "/");
  });

  it("is idempotent: a second call neither re-reads location nor calls replaceState again", () => {
    const hex = "c".repeat(64);
    const replaceState = vi.fn();
    const location = fakeLocation(`#k=${hex}`);
    vi.stubGlobal("location", location);
    vi.stubGlobal("history", { replaceState });

    expect(readSecret()).toBe(hex);
    // Mutate the fake AFTER the first read -- a second call must not notice.
    location.hash = `#k=${"d".repeat(64)}`;
    expect(readSecret()).toBe(hex);
    expect(replaceState).toHaveBeenCalledTimes(1);
  });

  it("returns null and never touches history when the hash carries no usable #k=", () => {
    const replaceState = vi.fn();
    vi.stubGlobal("location", fakeLocation("#nope"));
    vi.stubGlobal("history", { replaceState });

    expect(readSecret()).toBeNull();
    expect(replaceState).not.toHaveBeenCalled();
  });

  it("never writes to localStorage or sessionStorage", () => {
    const hex = "e".repeat(64);
    vi.stubGlobal("location", fakeLocation(`#k=${hex}`));
    vi.stubGlobal("history", { replaceState: vi.fn() });
    const localStorageSetItem = vi.fn();
    const sessionStorageSetItem = vi.fn();
    vi.stubGlobal("localStorage", { setItem: localStorageSetItem });
    vi.stubGlobal("sessionStorage", { setItem: sessionStorageSetItem });

    readSecret();

    expect(localStorageSetItem).not.toHaveBeenCalled();
    expect(sessionStorageSetItem).not.toHaveBeenCalled();
  });
});

// The Mac app appends `&project-menu=1` to the fragment it loads. The page accepts exactly two
// shapes, `#k=<64 hex>` and `#k=<64 hex>&project-menu=1`; one read of the hash decides both the
// secret and the flag, and the whole fragment is stripped in both valid cases.
describe("projectMenuOffered", () => {
  const HEX = "a".repeat(64);

  beforeEach(() => {
    resetForTests();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("is false for a plain #k= fragment, which still yields the secret and is stripped", () => {
    const replaceState = vi.fn();
    vi.stubGlobal("location", fakeLocation(`#k=${HEX}`));
    vi.stubGlobal("history", { replaceState });

    expect(projectMenuOffered()).toBe(false);
    expect(readSecret()).toBe(HEX);
    expect(replaceState).toHaveBeenCalledTimes(1);
    expect(replaceState).toHaveBeenCalledWith(null, "", "/");
  });

  it("is true for #k=<hex>&project-menu=1, which yields the bare secret and strips the whole fragment", () => {
    const replaceState = vi.fn();
    vi.stubGlobal("location", fakeLocation(`#k=${HEX}&project-menu=1`));
    vi.stubGlobal("history", { replaceState });

    expect(projectMenuOffered()).toBe(true);
    // The suffix is not part of the secret.
    expect(readSecret()).toBe(HEX);
    expect(replaceState).toHaveBeenCalledTimes(1);
    expect(replaceState).toHaveBeenCalledWith(null, "", "/");
  });

  it("keeps the path and the query when it strips", () => {
    const replaceState = vi.fn();
    vi.stubGlobal("location", { hash: `#k=${HEX}&project-menu=1`, pathname: "/app", search: "?x=1" });
    vi.stubGlobal("history", { replaceState });

    readSecret();

    expect(replaceState).toHaveBeenCalledWith(null, "", "/app?x=1");
  });

  // Every shape below is "no secret", exactly as strict as today's parse: the flag is false, the
  // secret is null, and the hash is left alone (nothing to protect, so nothing is stripped).
  const REJECTED: readonly (readonly [string, string])[] = [
    ["the flag set to 0", `#k=${HEX}&project-menu=0`],
    ["the flag with no value", `#k=${HEX}&project-menu=`],
    ["a flag value longer than 1", `#k=${HEX}&project-menu=10`],
    ["a flag value of true", `#k=${HEX}&project-menu=true`],
    ["the flag name in upper case", `#k=${HEX}&PROJECT-MENU=1`],
    ["an unknown parameter instead of the flag", `#k=${HEX}&x=1`],
    ["the flag followed by another parameter", `#k=${HEX}&project-menu=1&x=1`],
    ["the flag followed by a second k", `#k=${HEX}&project-menu=1&k=${HEX}`],
    ["the flag followed by a bare ampersand", `#k=${HEX}&project-menu=1&`],
    ["the flag before the key", `#project-menu=1&k=${HEX}`],
    ["trailing whitespace after the flag", `#k=${HEX}&project-menu=1 `],
    ["upper-case hex", `#k=${"A".repeat(64)}`],
    ["upper-case hex with the flag", `#k=${"A".repeat(64)}&project-menu=1`],
    ["a 63-character key", `#k=${"a".repeat(63)}`],
    ["a 63-character key with the flag", `#k=${"a".repeat(63)}&project-menu=1`],
    ["a 65-character key with the flag", `#k=${"a".repeat(65)}&project-menu=1`],
    ["no leading #", `k=${HEX}&project-menu=1`],
    ["the flag alone", "#project-menu=1"],
    ["an empty hash", ""],
  ];

  it.each(REJECTED)("reads %s as no secret and no flag, and leaves the hash alone", (_name, hash) => {
    const replaceState = vi.fn();
    vi.stubGlobal("location", fakeLocation(hash));
    vi.stubGlobal("history", { replaceState });

    // Flag first: the order that has no other test of its own.
    expect(projectMenuOffered()).toBe(false);
    expect(readSecret()).toBeNull();
    expect(replaceState).not.toHaveBeenCalled();
  });

  it("does the one read and the one strip when projectMenuOffered runs first", () => {
    const replaceState = vi.fn();
    const location = fakeLocation(`#k=${HEX}&project-menu=1`);
    vi.stubGlobal("location", location);
    vi.stubGlobal("history", { replaceState });

    expect(projectMenuOffered()).toBe(true);
    // Mutate the fake AFTER the first read -- neither export may notice.
    location.hash = `#k=${"d".repeat(64)}`;
    expect(readSecret()).toBe(HEX);
    expect(projectMenuOffered()).toBe(true);
    expect(replaceState).toHaveBeenCalledTimes(1);
  });

  it("does the one read and the one strip when readSecret runs first", () => {
    const replaceState = vi.fn();
    const location = fakeLocation(`#k=${HEX}&project-menu=1`);
    vi.stubGlobal("location", location);
    vi.stubGlobal("history", { replaceState });

    expect(readSecret()).toBe(HEX);
    location.hash = "";
    expect(projectMenuOffered()).toBe(true);
    expect(readSecret()).toBe(HEX);
    expect(replaceState).toHaveBeenCalledTimes(1);
  });

  it("never reads the flag back out of a hash another read already stripped", () => {
    const replaceState = vi.fn();
    const location = fakeLocation(`#k=${HEX}`);
    vi.stubGlobal("location", location);
    vi.stubGlobal("history", { replaceState });

    expect(readSecret()).toBe(HEX);
    // A later write to the hash (a script, a user pasting into the bar) is not a launch.
    location.hash = `#k=${HEX}&project-menu=1`;
    expect(projectMenuOffered()).toBe(false);
    expect(replaceState).toHaveBeenCalledTimes(1);
  });

  it("resetForTests forgets both the secret and the flag", () => {
    const replaceState = vi.fn();
    const location = fakeLocation(`#k=${HEX}&project-menu=1`);
    vi.stubGlobal("location", location);
    vi.stubGlobal("history", { replaceState });
    expect(projectMenuOffered()).toBe(true);
    expect(readSecret()).toBe(HEX);

    resetForTests();
    location.hash = `#k=${"b".repeat(64)}`;

    expect(projectMenuOffered()).toBe(false);
    expect(readSecret()).toBe("b".repeat(64));
    expect(replaceState).toHaveBeenCalledTimes(2);
  });
});
