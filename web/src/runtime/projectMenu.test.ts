import { afterEach, describe, expect, it, vi } from "vitest";

import { projectMenuRequestUrl, requestProjectMenu } from "./projectMenu";

describe("projectMenuRequestUrl", () => {
  it("writes the two coordinates into the hephaestus-app: URL, x first", () => {
    expect(projectMenuRequestUrl({ x: 10, y: 120 })).toBe("hephaestus-app:project-menu?x=10&y=120");
  });

  it("writes zero as 0, not as an empty or missing value", () => {
    expect(projectMenuRequestUrl({ x: 0, y: 0 })).toBe("hephaestus-app:project-menu?x=0&y=0");
  });

  it("rounds each coordinate to the nearest whole number", () => {
    expect(projectMenuRequestUrl({ x: 10.4, y: 120.6 })).toBe("hephaestus-app:project-menu?x=10&y=121");
    expect(projectMenuRequestUrl({ x: 10.5, y: 0.49 })).toBe("hephaestus-app:project-menu?x=11&y=0");
  });

  it("clamps a negative coordinate to 0, including one that rounds to -0", () => {
    expect(projectMenuRequestUrl({ x: -5, y: -0.4 })).toBe("hephaestus-app:project-menu?x=0&y=0");
    expect(projectMenuRequestUrl({ x: -0, y: -1e9 })).toBe("hephaestus-app:project-menu?x=0&y=0");
  });

  it("reads a non-finite coordinate as 0", () => {
    expect(projectMenuRequestUrl({ x: Number.NaN, y: Number.POSITIVE_INFINITY })).toBe("hephaestus-app:project-menu?x=0&y=0");
    expect(projectMenuRequestUrl({ x: Number.NEGATIVE_INFINITY, y: 7 })).toBe("hephaestus-app:project-menu?x=0&y=7");
  });

  it("never writes exponent notation, however large the number", () => {
    const url = projectMenuRequestUrl({ x: 1e21, y: Number.MAX_VALUE });
    expect(url).toMatch(/^hephaestus-app:project-menu\?x=\d+&y=\d+$/);
  });

  it("carries exactly x and y: no path, no other parameter, and nothing after them", () => {
    const url = projectMenuRequestUrl({ x: 3, y: 4 });
    expect(url).toMatch(/^hephaestus-app:project-menu\?x=\d+&y=\d+$/);
    expect(new URL(url).searchParams.size).toBe(2);
  });
});

describe("requestProjectMenu", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("opens the request URL as a new window, once, and nothing else", () => {
    const open = vi.fn();
    vi.stubGlobal("window", { open });

    requestProjectMenu({ x: 12.4, y: 99.6 });

    expect(open).toHaveBeenCalledTimes(1);
    expect(open).toHaveBeenCalledWith("hephaestus-app:project-menu?x=12&y=100", "_blank");
  });
});
