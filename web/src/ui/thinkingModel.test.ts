// T4b (the thinking-level picker): the pure half -- the words the picker uses, the rows its menu
// lists, what a choice the model no longer offers reads as, and the per-session `localStorage`
// read and write. No DOM: `vitest.config.ts` runs `environment: "node"` (Global Constraint 13), and
// the component's own markup is `ThinkingChip.test.ts`.
import { describe, expect, it } from "vitest";

import type { ThinkingView } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import type { EffortStorage } from "./thinkingModel";
import {
  effectiveLevel,
  effortLabel,
  loadEffort,
  saveEffort,
  THINKING_CHIP_TITLE,
  thinkingChipLabel,
  thinkingDataValue,
  thinkingOptions,
} from "./thinkingModel";

const S1 = "s1" as SessionId;
const S2 = "s2" as SessionId;

/** What the user's own model reports (T4b brief): `none`, `low`, `medium`, `xhigh`, default `medium`. */
const QWEN: ThinkingView = { efforts: ["none", "low", "medium", "xhigh"], defaultEffort: "medium", chosen: null };

describe("effortLabel -- a level is an opaque string except for how it is shown", () => {
  it("names the two levels that are more than a capital letter: none is Off, xhigh is Extra high", () => {
    expect(effortLabel("none")).toBe("Off");
    expect(effortLabel("xhigh")).toBe("Extra high");
  });

  it("capitalises minimal, low, medium, high and max", () => {
    expect(["minimal", "low", "medium", "high", "max"].map(effortLabel)).toEqual(["Minimal", "Low", "Medium", "High", "Max"]);
  });

  it("shows any other level capitalised as it is, leaving the rest of the word alone", () => {
    expect(effortLabel("ultra")).toBe("Ultra");
    expect(effortLabel("deep-Think")).toBe("Deep-Think");
    expect(effortLabel("Medium")).toBe("Medium");
  });
});

describe("thinkingOptions -- Default first, then each level in the roster's order", () => {
  it("lists the user's own model as Default · Medium, Off, Low, Medium, Extra high", () => {
    const rows = thinkingOptions(QWEN);
    expect(rows.map((row) => row.label)).toEqual(["Default", "Off", "Low", "Medium", "Extra high"]);
    expect(rows[0]?.hint).toBe("Medium");
    expect(rows.slice(1).every((row) => row.hint === null)).toBe(true);
    expect(rows.map((row) => row.id)).toEqual(["default", "none", "low", "medium", "xhigh"]);
    expect(rows.map((row) => row.level)).toEqual([null, "none", "low", "medium", "xhigh"]);
  });

  it("keeps the roster's own order rather than a fixed one", () => {
    const rows = thinkingOptions({ efforts: ["high", "low"], defaultEffort: null, chosen: null });
    expect(rows.map((row) => row.label)).toEqual(["Default", "High", "Low"]);
  });

  it("gives every level one row, even if the roster lists it twice", () => {
    const rows = thinkingOptions({ efforts: ["low", "high", "low"], defaultEffort: null, chosen: null });
    expect(rows.map((row) => row.id)).toEqual(["default", "low", "high"]);
  });

  it("puts no suffix on Default when the roster does not know what the model does by default", () => {
    expect(thinkingOptions({ ...QWEN, defaultEffort: null })[0]?.hint).toBeNull();
  });

  it("names the endpoint's own default even when it is not one of the levels on offer", () => {
    const rows = thinkingOptions({ efforts: ["low", "high"], defaultEffort: "medium", chosen: null });
    expect(rows[0]?.hint).toBe("Medium");
  });

  it("checks Default when nothing is chosen, and the chosen level otherwise", () => {
    expect(thinkingOptions(QWEN).filter((row) => row.checked).map((row) => row.id)).toEqual(["default"]);
    expect(thinkingOptions({ ...QWEN, chosen: "low" }).filter((row) => row.checked).map((row) => row.id)).toEqual(["low"]);
  });
});

describe("a stale choice -- a level the model no longer offers -- reads as Default", () => {
  const stale: ThinkingView = { efforts: ["none", "low"], defaultEffort: null, chosen: "high" };

  it("is not the effective level", () => {
    expect(effectiveLevel(stale)).toBeNull();
    expect(effectiveLevel({ ...stale, chosen: "low" })).toBe("low");
    expect(effectiveLevel({ ...stale, chosen: null })).toBeNull();
  });

  it("checks Default in the menu and no level", () => {
    expect(thinkingOptions(stale).filter((row) => row.checked).map((row) => row.id)).toEqual(["default"]);
  });
});

describe("the chip's own words", () => {
  it("reads Thinking on Default and Thinking: <Level> otherwise", () => {
    expect(thinkingChipLabel(null)).toBe("Thinking");
    expect(thinkingChipLabel("low")).toBe("Thinking: Low");
    expect(thinkingChipLabel("none")).toBe("Thinking: Off");
    expect(thinkingChipLabel("xhigh")).toBe("Thinking: Extra high");
  });

  it("data-thinking is the level itself, or 'default'", () => {
    expect(thinkingDataValue(null)).toBe("default");
    expect(thinkingDataValue("xhigh")).toBe("xhigh");
  });

  it("the tooltip says what the setting does and when it applies", () => {
    expect(THINKING_CHIP_TITLE).toBe("How much the model reasons before it answers. Applies from your next message.");
  });
});

/** A `Storage` stand-in that remembers. `items` is readable so a test can see what was kept. */
function memoryStorage(): EffortStorage & { readonly items: Map<string, string> } {
  const items = new Map<string, string>();
  return {
    items,
    getItem: (key) => items.get(key) ?? null,
    setItem: (key, value) => {
      items.set(key, value);
    },
    removeItem: (key) => {
      items.delete(key);
    },
  };
}

describe("loadEffort / saveEffort -- the per-viewer convenience that lets a choice survive a reload", () => {
  it("round-trips a level, and one session's level is not another's", () => {
    const storage = memoryStorage();
    saveEffort(S1, "low", () => storage);
    saveEffort(S2, "xhigh", () => storage);
    expect(loadEffort(S1, () => storage)).toBe("low");
    expect(loadEffort(S2, () => storage)).toBe("xhigh");
    expect(loadEffort("s3" as SessionId, () => storage)).toBeNull();
  });

  it("stores nothing for Default: choosing it again removes what was kept", () => {
    const storage = memoryStorage();
    saveEffort(S1, "low", () => storage);
    saveEffort(S1, null, () => storage);
    expect(storage.items.size).toBe(0);
    expect(loadEffort(S1, () => storage)).toBeNull();
  });

  it("reads an empty entry as nothing chosen", () => {
    const storage = memoryStorage();
    saveEffort(S1, "low", () => storage);
    const [key] = [...storage.items.keys()];
    storage.items.set(key ?? "", "");
    expect(loadEffort(S1, () => storage)).toBeNull();
  });

  it("works without storage: every call on a throwing store is swallowed", () => {
    const hostile: EffortStorage = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("quota");
      },
      removeItem: () => {
        throw new Error("blocked");
      },
    };
    expect(loadEffort(S1, () => hostile)).toBeNull();
    expect(() => saveEffort(S1, "low", () => hostile)).not.toThrow();
    expect(() => saveEffort(S1, null, () => hostile)).not.toThrow();
  });

  it("works without storage: the accessor itself throwing (a private window) is swallowed too", () => {
    const noStorage = (): EffortStorage => {
      throw new Error("SecurityError");
    };
    expect(loadEffort(S1, noStorage)).toBeNull();
    expect(() => saveEffort(S1, "low", noStorage)).not.toThrow();
  });
});
