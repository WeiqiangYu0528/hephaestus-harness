import type { ClassifiedDiffLine, WorkspaceSnapshottedItem } from "./DiffPanel";

export type Location = { file: number; line: number; side: "base" | "head" };
export type ReviewFile = { path: string; start: number; test: boolean };
export type Target = { path: string; line: number };

export function isTestFile(path: string): boolean {
  return /(?:^|\/)(?:tests?|spec|__tests__)\//i.test(path) ||
    /(?:^|\/)(?:test[^/]*\.py|[^/]+[._-](?:test|spec)\.[^/]+)$/i.test(path);
}

// Display paths come from Git. Decode its double-quoted octal UTF-8 form
// without interpreting backslashes in ordinary unquoted names.
function pathFromHeader(header: string): string {
  const path = header.slice(4).replace(/\t$/, "");
  if (!path.startsWith('"')) return path.replace(/^[ab]\//, "");
  try {
    const decoded = path.replace(/(?:\\[0-7]{3})+/g, (octets) =>
      JSON.stringify(new TextDecoder("utf-8", { fatal: true }).decode(
        Uint8Array.from(octets.split("\\").slice(1), (v) => parseInt(v, 8)),
      )).slice(1, -1));
    return (JSON.parse(decoded) as string).replace(/^[ab]\//, "");
  } catch { return path; }
}

/** Use the actual rendered hunk coordinates. Truncated diffs and renames
 * make a manifest position or a grep for '+' an unreliable line address. */
export function indexReview(lines: readonly ClassifiedDiffLine[]) {
  const files: ReviewFile[] = [];
  const locations = new Map<number, Location>();
  let before = 0, after = 0, inHunk = false;
  for (const [i, line] of lines.entries()) {
    const text = line.text;
    if (line.kind === "header") {
      inHunk = false;
      if (text.startsWith("diff --git ")) {
        const path = text.slice(11).split(" b/").at(-1) || "Changed file";
        files.push({ path, start: i, test: isTestFile(path) });
      }
      const file = files.at(-1);
      if (file && (text.startsWith("+++ ") || text.startsWith("--- "))) {
        const path = pathFromHeader(text);
        if (path && path !== "/dev/null") { file.path = path; file.test = isTestFile(path); }
      }
      continue;
    }
    if (line.kind === "hunk") {
      const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(text);
      inHunk = !!match;
      if (match) { before = Number(match[1]); after = Number(match[2]); }
      continue;
    }
    if (!inHunk || !files.length || !text || line.kind === "no_newline") continue;
    const removed = line.kind === "remove";
    locations.set(i, { file: files.length - 1, line: removed ? before : after, side: removed ? "base" : "head" });
    if (!removed) after++;
    if (line.kind !== "add") before++;
  }
  return { files, locations };
}

export function assertionTargets(output: string): Target[] {
  const targets: Target[] = [];
  for (const line of output.split("\n")) {
    const match = /^\s*File "([^"]+)", line (\d+)(?:,|$)/.exec(line) ??
      /panicked at ([^:\n]+):(\d+):\d+/.exec(line) ??
      /^\s*(?:-->\s*)?([^:\n]+):(\d+):\d+/.exec(line);
    if (match?.[1] && Number(match[2]) > 0) targets.unshift({ path: match[1], line: Number(match[2]) });
  }
  return targets;
}

export function findFailure(index: ReturnType<typeof indexReview>, outputs: readonly string[]) {
  for (const output of outputs) {
    for (const target of assertionTargets(output)) {
      const paths = index.files.filter(({path}) => target.path === path || target.path.endsWith("/" + path));
      const file = paths.sort((a,b) => b.path.length - a.path.length)[0];
      if (!file || paths[1]?.path === file.path) continue;
      const i = index.files.indexOf(file);
      for (const [row, location] of index.locations) {
        if (location.file === i && location.side === "head" && location.line === target.line) return row;
      }
    }
  }
  return null;
}

export function reviewKey(item: WorkspaceSnapshottedItem): string | null {
  const status = item.status;
  return status.status === "captured" ?
    JSON.stringify(["hephaestus-review-v1", status.root, status.base, status.head, item.turn]) : null;
}

export function lineKey(file: ReviewFile, point: Location): string {
  return JSON.stringify([file.path, point.side, point.line]);
}

export function loadNotes(key: string | null): Map<string, string> {
  if (!key) return new Map();
  try {
    const saved: unknown = JSON.parse(sessionStorage.getItem(key) ?? "[]");
    if (Array.isArray(saved) && saved.every((n) => Array.isArray(n) && n.length === 2 && n.every((s) => typeof s === "string"))) {
      return new Map(saved);
    }
  } catch { /* Older notes or a blocked storage area. */ }
  return new Map();
}
