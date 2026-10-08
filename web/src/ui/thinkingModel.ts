// The thinking-level picker's pure half (the T4b brief; user ruling 2026-10-06: "Picker in composer:
// a small control beside the model picker, showing the levels the model reports ... Per session,
// changeable between turns."): the words it uses, the rows its menu lists, and the per-session
// `localStorage` read and write. `ui/ThinkingChip.tsx` draws what this decides and decides nothing
// itself -- the same split `ui/ModeChip.tsx`'s `modeMenuRows` and `ui/ModelChip.tsx`'s `modelChipFacts`
// make -- so every rule below is testable with no renderer (`thinkingModel.test.ts`).
//
// A LEVEL IS AN OPAQUE STRING. The roster (`ModelProfileView.efforts`) names the levels a model takes,
// in the order to show them, and the client keeps no list of its own; the only thing it knows about a
// name is how to SHOW it ({@link effortLabel}). Whether a stored choice is still on offer is the
// runtime's rule, `effortInForce` -- one function, applied here to what is drawn and by
// `runtime/reducer.ts` to what is sent, so the chip and the wire cannot disagree.
import { effortInForce } from "../runtime/store";
import type { ThinkingView } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";

// PROVENANCE: NONE -- copy, the T4b brief's own tooltip for the chip.
export const THINKING_CHIP_TITLE = "How much the model reasons before it answers. Applies from your next message.";

/** A level as a person reads it. `none` is "Off" and `xhigh` is "Extra high" (the T4b brief's two
 * names that are more than a capital letter); `minimal`, `low`, `medium`, `high` and `max` are
 * capitalised; any other value is shown capitalised as it is -- the first letter only, the rest of
 * the word left alone -- because the roster, not this file, decides which names exist. A `switch`
 * rather than a lookup object, so a level named after something on `Object.prototype` cannot
 * match a "known" label. */
export function effortLabel(level: string): string {
  switch (level) {
    case "none":
      return "Off";
    case "xhigh":
      return "Extra high";
    default:
      return level.charAt(0).toUpperCase() + level.slice(1);
  }
}

/** The level the session is really on: the stored choice if the model still lists it, else `null`
 * (Default). A stale choice -- the roster changed after it was made -- therefore reads as Default
 * everywhere it is drawn, exactly as it is sent. */
export function effectiveLevel(view: ThinkingView): string | null {
  return effortInForce(view.chosen, view.efforts);
}

/** The chip's text: "Thinking" on Default, "Thinking: Low" (and so on) for a chosen level. */
export function thinkingChipLabel(level: string | null): string {
  return level === null ? "Thinking" : `Thinking: ${effortLabel(level)}`;
}

/** `data-thinking`'s value: the level itself, or "default". */
export function thinkingDataValue(level: string | null): string {
  return level ?? "default";
}

/** One menu row's every fact, and nothing else (`ui/ModeChip.tsx`'s `ModeMenuRow` discipline). */
export interface ThinkingOption {
  /** `data-thinking-option`'s value, and the React key: the level, or "default". */
  readonly id: string;
  /** The level this row chooses; `null` is the Default row. */
  readonly level: string | null;
  /** The row's name. */
  readonly label: string;
  /** On the Default row, what the model does by default when the roster knows ("Medium" for the
   * muted "· Medium" after "Default"); `null` on every other row, and on Default when it does not. */
  readonly hint: string | null;
  /** Whether this is the row the session is on, after {@link effectiveLevel}. */
  readonly checked: boolean;
}

/** The menu's rows: Default first, then each level in the roster's own order (never a fixed one).
 * A level the roster lists twice gets one row. The Default row's hint names the endpoint's own
 * default even when that is not among the levels on offer -- the roster says it is "shown as-is". */
export function thinkingOptions(view: ThinkingView): readonly ThinkingOption[] {
  const selected = effectiveLevel(view);
  const levels = view.efforts.filter((level, index) => view.efforts.indexOf(level) === index);
  return [
    {
      id: "default",
      level: null,
      label: "Default",
      hint: view.defaultEffort === null ? null : effortLabel(view.defaultEffort),
      checked: selected === null,
    },
    ...levels.map((level) => ({ id: level, level, label: effortLabel(level), hint: null, checked: selected === level })),
  ];
}

// ---------------------------------------------------------------------------------------------
// The per-viewer convenience: a choice survives a reload. `ui/theme.ts`'s and `ui/TracePane.tsx`'s
// storage shape, with one difference: the storage is handed in as a THUNK, so the accessor itself --
// `window.localStorage` throws on access in some private windows -- is called inside the `try`, not
// as a default argument evaluated before it.
// ---------------------------------------------------------------------------------------------

/** The minimal storage surface this file needs -- `Window.localStorage` satisfies it structurally,
 * and a test hands it a plain in-memory fake. */
export interface EffortStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

function realLocalStorage(): EffortStorage {
  return window.localStorage;
}

// PROVENANCE: NONE -- a key NAME, not a tuned value; shaped like `hephaestus.theme` and
// `hephaestus.trace.axis`. One entry per session: `hephaestus.thinking.<session id>`.
const STORAGE_KEY_PREFIX = "hephaestus.thinking.";

/** The level saved for `session`, or `null` for none: nothing saved, an empty entry, or storage that
 * is unavailable or throws. What comes back is NOT checked against the roster -- `effortInForce`
 * does that wherever it is used, so a level saved for a model that has since changed is harmless. */
export function loadEffort(session: SessionId, storage: () => EffortStorage = realLocalStorage): string | null {
  try {
    const raw = storage().getItem(STORAGE_KEY_PREFIX + session);
    return raw === null || raw === "" ? null : raw;
  } catch {
    return null;
  }
}

/** Saves `level` for `session`; `null` (Default) removes the entry, so nothing is kept for it.
 * Guarded like `ui/theme.ts`'s `saveTheme`: a private window's storage can throw on write, and a
 * failed save must never surface as an error the person did nothing to cause. */
export function saveEffort(session: SessionId, level: string | null, storage: () => EffortStorage = realLocalStorage): void {
  try {
    const store = storage();
    if (level === null) {
      store.removeItem(STORAGE_KEY_PREFIX + session);
    } else {
      store.setItem(STORAGE_KEY_PREFIX + session, level);
    }
  } catch {
    // Private windows / blocked storage: persistence is best-effort, never fatal.
  }
}
