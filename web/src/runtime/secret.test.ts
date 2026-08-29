import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { readSecret, resetForTests } from "./secret";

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
