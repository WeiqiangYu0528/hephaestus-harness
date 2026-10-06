// The pure half of the Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06):
// the grouping and its order, the row text, the muted second line and its age, the accessible names
// of the buttons, and what the section says when it has nothing to show. No DOM, no clock: `nowMs`
// is always an argument (`ui/sessionCard.ts`'s `relativeTime` is the helper it reads the age
// through, the one the sidebar's card tooltip uses).
import { describe, expect, it } from "vitest";

import type { RememberedApproval } from "../wire/generated/RememberedApproval";
import type { RememberedKind } from "../wire/generated/RememberedKind";
import {
  COMMAND_ELLIPSIS,
  EMPTY_TEXT,
  KIND_HEADING,
  REMEMBERED_KIND_ORDER,
  SECTION_BLURB,
  armedAmong,
  cancelName,
  confirmName,
  confirmRemoval,
  detailLine,
  groupsOf,
  removeHandlers,
  removeName,
  rowOf,
  storedInLine,
} from "./rememberedModel";
import type { Armed } from "./rememberedModel";
import { relativeTime } from "./sessionCard";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const NOW = 100 * DAY;

function entry(overrides: Partial<RememberedApproval> = {}): RememberedApproval {
  return { id: "opaque-1", kind: "bash", label: "git push", project: "/repo", pinned_at: NOW - 2 * DAY, ...overrides };
}

const BASH_1 = entry({ id: "b1", label: "git push" });
const BASH_2 = entry({ id: "b2", label: "npm run dev", pinned_at: NOW - 3 * HOUR });
const WEB_1 = entry({ id: "w1", kind: "webfetch", label: "example.com", project: null });
const WEB_2 = entry({ id: "w2", kind: "webfetch", label: "example.org:8443", project: null });
const SEARCH = entry({ id: "s1", kind: "websearch", label: "Tavily web search", project: null });

// ---------------------------------------------------------------------------------------
// The closed sets, and the copy the brief fixes word for word.
// ---------------------------------------------------------------------------------------

describe("the three kinds, their order and their headings", () => {
  it("lists the kinds in the brief's order: Commands, then Websites, then Web search", () => {
    expect([...REMEMBERED_KIND_ORDER]).toEqual(["bash", "webfetch", "websearch"]);
    expect(REMEMBERED_KIND_ORDER.map((kind) => KIND_HEADING[kind])).toEqual(["Commands", "Websites", "Web search"]);
  });

  it("KIND_HEADING is a total record over the order: no dropped kind, no extra one, no repeat", () => {
    expect(Object.keys(KIND_HEADING).sort()).toEqual([...REMEMBERED_KIND_ORDER].sort());
    expect(new Set(REMEMBERED_KIND_ORDER).size).toBe(REMEMBERED_KIND_ORDER.length);
  });

  it("headings are small sentence-case words, not eyebrows: no capital past the first letter of a word that is not a name", () => {
    for (const heading of Object.values(KIND_HEADING)) {
      expect(heading).toMatch(/^[A-Z][a-z]*(?: [a-z]+)*$/);
    }
  });
});

describe("the section's fixed copy", () => {
  it("the one line under the title, and the empty text, are the brief's own words", () => {
    expect(SECTION_BLURB).toBe("What you approved with Allow always. Remove an entry to be asked again.");
    expect(EMPTY_TEXT).toBe("Nothing is remembered yet. Choose Allow always on an approval and it appears here.");
  });

  it("the footer names the file the answer carries", () => {
    expect(storedInLine("/Users/me/.hephaestus/mcp/mcp-approvals.json")).toBe("Stored in /Users/me/.hephaestus/mcp/mcp-approvals.json.");
  });

  it("the footer's path is the daemon's text, sanitized: a bidi override in it is escaped, not drawn", () => {
    const line = storedInLine("/Users/me/‮detaerc/x.json");
    expect(line).not.toContain("‮");
    expect(line).toContain("U+202E");
  });
});

// ---------------------------------------------------------------------------------------
// The second line, read through the sidebar's own relative-time helper.
// ---------------------------------------------------------------------------------------

describe("detailLine -- the muted second line", () => {
  it("a command reads 'In this project · remembered <age>'", () => {
    expect(detailLine("bash", NOW - 2 * DAY, NOW)).toBe("In this project · remembered 2d ago");
  });

  it("a website and the search provider read 'Remembered <age>'", () => {
    expect(detailLine("webfetch", NOW - 2 * DAY, NOW)).toBe("Remembered 2d ago");
    expect(detailLine("websearch", NOW - 2 * DAY, NOW)).toBe("Remembered 2d ago");
  });

  it("the age is the sidebar's own relativeTime, at every boundary it has", () => {
    for (const age of [0, 59_000, MINUTE, 5 * MINUTE, 59 * MINUTE, HOUR, 23 * HOUR, DAY, 45 * DAY]) {
      const pinned = NOW - age;
      expect(detailLine("webfetch", pinned, NOW)).toBe(`Remembered ${relativeTime(NOW, pinned)}`);
      expect(detailLine("bash", pinned, NOW)).toBe(`In this project · remembered ${relativeTime(NOW, pinned)}`);
    }
  });

  it("an approval in the future (clock skew) reads 'just now', never negative time", () => {
    expect(detailLine("webfetch", NOW + HOUR, NOW)).toBe("Remembered just now");
    expect(detailLine("bash", NOW + HOUR, NOW)).toBe("In this project · remembered just now");
  });

  it("is a total function of the three kinds: the project line belongs to a command and to nothing else", () => {
    const kinds: readonly RememberedKind[] = REMEMBERED_KIND_ORDER;
    for (const kind of kinds) {
      expect(detailLine(kind, NOW, NOW).startsWith("In this project")).toBe(kind === "bash");
    }
  });
});

// ---------------------------------------------------------------------------------------
// One row.
// ---------------------------------------------------------------------------------------

describe("rowOf -- one remembered approval's row", () => {
  it("a command shows its label followed by ' …': the prefix covers any arguments", () => {
    const row = rowOf(BASH_1, NOW);
    expect(COMMAND_ELLIPSIS).toBe(" …");
    expect(row.text).toBe("git push …");
    expect(row.label).toBe("git push");
    expect(row.kind).toBe("bash");
    expect(row.detail).toBe("In this project · remembered 2d ago");
  });

  it("a website and the search provider show their label as it is, with no ellipsis", () => {
    expect(rowOf(WEB_1, NOW).text).toBe("example.com");
    expect(rowOf(WEB_2, NOW).text).toBe("example.org:8443");
    expect(rowOf(SEARCH, NOW).text).toBe("Tavily web search");
    expect(rowOf(SEARCH, NOW).detail).toBe("Remembered 2d ago");
  });

  it("carries the opaque id through untouched and puts it in nothing a person reads", () => {
    const id = 'bash:/repo\u0000git\u0000push "weird" {id}';
    const row = rowOf(entry({ id }), NOW);
    expect(row.id).toBe(id);
    for (const shown of [row.text, row.label, row.detail, removeName(row), confirmName(row), cancelName(row)]) {
      expect(shown).not.toContain("weird");
      expect(shown).not.toContain("bash:");
    }
  });

  it("the label is the daemon's text, sanitized: a command prefix is derived from what the MODEL wrote", () => {
    const row = rowOf(entry({ label: "git ‮push​" }), NOW);
    expect(row.label).not.toContain("‮");
    expect(row.label).not.toContain("​");
    expect(row.label).toContain("U+202E");
    expect(row.text).toBe(`${row.label} …`);
  });

  it("an ANSI introducer in a label is escaped too (the strict profile, the one the transcript uses for a command)", () => {
    const row = rowOf(entry({ kind: "webfetch", label: "ex\u001b[31mample.com", project: null }), NOW);
    expect(row.label).not.toContain("\u001b");
  });
});

describe("the buttons' accessible names are built from the label, never the id", () => {
  it("remove, confirm remove and cancel remove, each naming the entry", () => {
    const row = rowOf(BASH_1, NOW);
    expect(removeName(row)).toBe("remove git push");
    expect(confirmName(row)).toBe("confirm remove git push");
    expect(cancelName(row)).toBe("cancel remove git push");
    expect(removeName(rowOf(WEB_1, NOW))).toBe("remove example.com");
    expect(removeName(rowOf(SEARCH, NOW))).toBe("remove Tavily web search");
  });

  it("the visible word is contained in the name (WCAG 2.5.3, label in name)", () => {
    const row = rowOf(BASH_1, NOW);
    expect(removeName(row).toLowerCase()).toContain("remove");
    expect(confirmName(row).toLowerCase()).toContain("confirm");
    expect(cancelName(row).toLowerCase()).toContain("cancel");
  });
});

// ---------------------------------------------------------------------------------------
// The grouping.
// ---------------------------------------------------------------------------------------

describe("groupsOf -- Commands, Websites, Web search, a heading only when it has rows", () => {
  it("groups the daemon's list under the three headings, in order, each row in the daemon's own order", () => {
    const groups = groupsOf([BASH_1, BASH_2, WEB_1, WEB_2, SEARCH], NOW);
    expect(groups.map((group) => group.heading)).toEqual(["Commands", "Websites", "Web search"]);
    expect(groups.map((group) => group.kind)).toEqual(["bash", "webfetch", "websearch"]);
    expect(groups.map((group) => group.rows.map((row) => row.id))).toEqual([["b1", "b2"], ["w1", "w2"], ["s1"]]);
  });

  it("a kind with no rows has no group and so no heading", () => {
    expect(groupsOf([WEB_1], NOW).map((group) => group.heading)).toEqual(["Websites"]);
    expect(groupsOf([BASH_1, SEARCH], NOW).map((group) => group.heading)).toEqual(["Commands", "Web search"]);
    expect(groupsOf([SEARCH], NOW).map((group) => group.heading)).toEqual(["Web search"]);
  });

  it("an empty list has no group at all", () => {
    expect(groupsOf([], NOW)).toEqual([]);
  });

  it("a stable partition: a list that arrives interleaved is regrouped, and the order WITHIN a kind is the daemon's", () => {
    const groups = groupsOf([SEARCH, WEB_2, BASH_2, WEB_1, BASH_1], NOW);
    expect(groups.map((group) => group.heading)).toEqual(["Commands", "Websites", "Web search"]);
    expect(groups.map((group) => group.rows.map((row) => row.id))).toEqual([["b2", "b1"], ["w2", "w1"], ["s1"]]);
  });

  it("every row of a group is of that group's kind, and no entry is lost or shown twice", () => {
    const items = [BASH_1, BASH_2, WEB_1, WEB_2, SEARCH];
    const groups = groupsOf(items, NOW);
    for (const group of groups) {
      expect(group.rows.every((row) => row.kind === group.kind)).toBe(true);
    }
    expect(groups.flatMap((group) => group.rows.map((row) => row.id)).sort()).toEqual(items.map((item) => item.id).sort());
  });

  it("rows carry the age read against the clock it was given", () => {
    const [group] = groupsOf([BASH_2], NOW);
    expect(group?.rows[0]?.detail).toBe("In this project · remembered 3h ago");
    const [later] = groupsOf([BASH_2], NOW + 2 * HOUR);
    expect(later?.rows[0]?.detail).toBe("In this project · remembered 5h ago");
  });
});

// ---------------------------------------------------------------------------------------
// The two-step Remove.
// ---------------------------------------------------------------------------------------

describe("confirmRemoval -- the second click of a pair, never a first", () => {
  it("the armed id is removed, and the state left behind is disarmed", () => {
    expect(confirmRemoval("a", "a")).toEqual({ armed: null, remove: "a" });
  });

  it("a Confirm for any other id removes nothing -- an unarmed row cannot be removed by one click", () => {
    expect(confirmRemoval(null, "a")).toEqual({ armed: null, remove: null });
    expect(confirmRemoval("a", "b")).toEqual({ armed: null, remove: null });
  });
});

describe("armedAmong -- an armed Remove is honoured only while its row is still listed", () => {
  it("keeps the armed id while its row is there, and drops it once the row has left", () => {
    expect(armedAmong([BASH_1, WEB_1], "w1")).toBe("w1");
    expect(armedAmong([BASH_1], "w1")).toBeNull();
    expect(armedAmong([], "b1")).toBeNull();
  });

  it("nothing armed stays nothing armed", () => {
    expect(armedAmong([BASH_1], null)).toBeNull();
  });

  it("an id that left and came back is not armed again: the state forgets it the moment its row is gone", () => {
    let armed: Armed = "b1";
    armed = armedAmong([WEB_1], armed); // the row left the list...
    expect(armed).toBeNull();
    expect(armedAmong([BASH_1, WEB_1], armed)).toBeNull(); // ...and came back disarmed
  });
});

describe("removeHandlers -- the click sequence, driven with no DOM", () => {
  /** A fresh armed state and removal log, and the handlers over them as of the CURRENT state. */
  function rig(): { handlers: () => ReturnType<typeof removeHandlers>; armed: () => Armed; removed: string[] } {
    let armed: Armed = null;
    const removed: string[] = [];
    return {
      handlers: () => removeHandlers(armed, (next) => { armed = next; }, (id) => removed.push(id)),
      armed: () => armed,
      removed,
    };
  }

  it("Remove arms the row and removes nothing", () => {
    const run = rig();
    run.handlers().onRequestRemove("a");
    expect(run.armed()).toBe("a");
    expect(run.removed).toEqual([]);
  });

  it("Remove then Confirm removes that row's id, once, and disarms", () => {
    const run = rig();
    run.handlers().onRequestRemove("a");
    run.handlers().onConfirmRemove("a");
    expect(run.removed).toEqual(["a"]);
    expect(run.armed()).toBeNull();
  });

  it("Confirm without a Remove before it removes nothing", () => {
    const run = rig();
    run.handlers().onConfirmRemove("a");
    expect(run.removed).toEqual([]);
    expect(run.armed()).toBeNull();
  });

  it("Remove then Cancel disarms and removes nothing, and a Confirm after that still removes nothing", () => {
    const run = rig();
    run.handlers().onRequestRemove("a");
    run.handlers().onCancelRemove();
    expect(run.armed()).toBeNull();
    run.handlers().onConfirmRemove("a");
    expect(run.removed).toEqual([]);
  });

  it("Remove on a second row moves the arming: only the last row clicked can be confirmed", () => {
    const run = rig();
    run.handlers().onRequestRemove("a");
    run.handlers().onRequestRemove("b");
    expect(run.armed()).toBe("b");
    run.handlers().onConfirmRemove("a");
    expect(run.removed).toEqual([]);
    run.handlers().onRequestRemove("b");
    run.handlers().onConfirmRemove("b");
    expect(run.removed).toEqual(["b"]);
  });

  it("the id goes out exactly as it was listed, however odd: nothing reads inside it", () => {
    const odd = 'bash:/repo\u0000git\u0000push "{x}"';
    const run = rig();
    run.handlers().onRequestRemove(odd);
    run.handlers().onConfirmRemove(odd);
    expect(run.removed).toEqual([odd]);
  });
});
