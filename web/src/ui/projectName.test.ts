import { describe, expect, it } from "vitest";

import { projectName } from "./projectName";

describe("projectName", () => {
  it("is the last segment of the path", () => {
    expect(projectName("/Users/max/code/hephaestus")).toBe("hephaestus");
    expect(projectName("/repo")).toBe("repo");
  });

  it("ignores trailing slashes, however many", () => {
    expect(projectName("/Users/max/code/")).toBe("code");
    expect(projectName("/Users/max/code///")).toBe("code");
  });

  it("skips empty segments from doubled slashes", () => {
    expect(projectName("/Users//max///code//")).toBe("code");
  });

  it("names the root path itself", () => {
    expect(projectName("/")).toBe("/");
    expect(projectName("///")).toBe("/");
  });

  it("keeps spaces, dots and non-ASCII characters exactly as they are", () => {
    expect(projectName("/Users/max/My Projects/site v2.0")).toBe("site v2.0");
    expect(projectName("/Users/max/.config")).toBe(".config");
    expect(projectName("/Users/max/项目")).toBe("项目");
  });

  it("returns a relative path's last segment too", () => {
    expect(projectName("code/hephaestus")).toBe("hephaestus");
    expect(projectName("hephaestus")).toBe("hephaestus");
  });

  it("is empty only for an empty path", () => {
    expect(projectName("")).toBe("");
  });
});
