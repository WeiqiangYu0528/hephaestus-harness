import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { expect, it } from "vitest";
import { computeBuildId } from "./build-id.mjs";

it("rebuilds after an edit to a new source in a nested web directory", () => {
  const repo = mkdtempSync(join(tmpdir(), "heph-stamp-"));
  try {
    const web = join(repo, "web");
    mkdirSync(join(web, "src"), { recursive: true });
    const git = (...args) => execFileSync("git", args, { cwd: repo });
    git("init", "-q");
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
      "-c", "core.hooksPath=/dev/null", "commit", "--no-gpg-sign", "--allow-empty", "-qm", "fixture");
    const path = join(web, "src", "New view.tsx");
    writeFileSync(path, "first");
    const first = computeBuildId(web);
    writeFileSync(path, "other");
    expect(computeBuildId(web)).not.toBe(first);
    writeFileSync(path, "first");
    expect(computeBuildId(web)).toBe(first);
  } finally {
    rmSync(repo, {recursive:true, force:true});
  }
});
