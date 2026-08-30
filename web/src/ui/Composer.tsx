// The composer (Task 10's minimal version, REPLACED by Task 13/14's own rulings): a genuine
// multiline `textarea` -- a browser textarea already owns editing, so re-implementing the TUI's
// readline over it fights the platform for no gain (Task 14's own header text). While a turn is
// running, typing is always allowed (spec §8.2): a submit becomes either a `turn/steer` or a
// visibly queued line, decided by `runtime/reducer.ts`'s own three-way branch -- this component
// only ever dispatches the SAME `submit_turn` intent either way, exactly like Task 10's original
// did, so none of that branching lives here.
//
// Task 13's own ruling (spec §7.1): a pending approval REPLACES this component entirely --
// `ui/App.tsx` is the one place that decides whether `Composer` or `ApprovalTakeover` renders,
// so this file has no approval-awareness of its own at all.
import type { ClipboardEvent, KeyboardEvent, ReactElement } from "react";
import { useState } from "react";

import { turnRunningPlaceholder } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import { ModelChip } from "./ModelChip";
import { StopButton } from "./StopButton";

/** What a pasted image resolves to before it ever reaches the reducer (gui.md §8 item 7, batch
 * G2): browser-only facts `runtime/reducer.ts`'s `paste_image` case cannot compute itself (no
 * `File`/`Blob`/DOM in a pure reducer, Global Constraint 20) -- `decodedByteLength` is the raw
 * `File.size`, exactly what the reducer's own 12 MiB pre-check compares against. */
export interface PastedImage {
  readonly base64: string;
  readonly decodedByteLength: number;
  readonly mime: string;
  readonly width: number;
  readonly height: number;
}

/** RFC 4648 standard-alphabet base64, padded -- `btoa` operates on a "binary string" (one
 * UTF-16 code unit per byte), which is exactly what iterating a `Uint8Array` one byte at a time
 * and mapping each to `String.fromCharCode` produces; a chunked join avoids `apply`'s own
 * argument-count ceiling on a 12 MiB array. Mirrors `crates/cli/src/repl.rs`'s own "hand-rolled
 * rather than a dependency" reasoning (Global Constraint 6) -- `btoa` is already a browser
 * global, so this needs no encoder of its own, only the `Uint8Array` -> binary-string step
 * `btoa` itself does not provide. */
function toBase64(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + CHUNK));
  }
  return btoa(binary);
}

/** The one image file (if any) a paste event carried, browser-only work isolated to this single
 * function so the rest of this component -- and every layer-1 test -- stays free of it. `null`
 * for a paste carrying no image (ordinary text), or one this browser's own `createImageBitmap`
 * cannot decode (treated as "not an image" rather than surfaced as an error: the paste falls
 * through to the textarea's own default handling exactly as if no image had been present). */
async function pastedImageFrom(clipboardData: DataTransfer): Promise<PastedImage | null> {
  const file = [...clipboardData.items].map((item) => item.getAsFile()).find((candidate): candidate is File => candidate !== null && candidate.type.startsWith("image/"));
  if (file === undefined) {
    return null;
  }
  let width: number;
  let height: number;
  try {
    const bitmap = await createImageBitmap(file);
    width = bitmap.width;
    height = bitmap.height;
    bitmap.close();
  } catch {
    return null;
  }
  const bytes = new Uint8Array(await file.arrayBuffer());
  return { base64: toBase64(bytes), decodedByteLength: bytes.length, mime: file.type, width, height };
}

export interface ComposerProps {
  /** `turnIsRunning(state)` (F9 fix) -- true whenever a turn is genuinely running, whether THIS
   * client's own slot is occupied or another connected client started it. */
  readonly running: boolean;
  /** `canStopButton(state)` -- precomputed by `ui/App.tsx` (Constraint 14: this component never
   * imports `Connected`/`Capabilities` itself). Gates the Stop button AND whether `Esc` mid-turn
   * actually sends anything (the reducer's own `interrupt_turn` case re-checks this
   * independently; this boolean only decides what the UI *offers*). */
  readonly canStop: boolean;
  /** `state.turnRunningSince` (F9 fix): the epoch-ms `TurnStarted` timestamp, or `null` when
   * nothing is known -- used only to compute the placeholder's elapsed-time suffix, at RENDER
   * time (`Date.now()` belongs here, not in the pure reducer). */
  readonly turnRunningSince: number | null;
  /** Enter (no modifiers): dispatches `submit_turn` -- steer, queue, or ordinary submit, all
   * decided by the reducer (spec §6.3's table). Returns whether the line actually went
   * somewhere -- `true` for a steer, the first queued line, or an ordinary submit (all three
   * push a pending echo); `false` for a refusal (not connected, no session yet, or a SECOND
   * queued line, none of which echo anything) -- coordinator addendum item 11 (batch W8):
   * this component clears the draft ONLY on `true`, so a refused submission's text survives
   * instead of vanishing into a request that never left the composer. */
  readonly onSubmit: (text: string) => boolean;
  /** `Esc` mid-turn, or the Stop button: dispatches `interrupt_turn`. */
  readonly onInterrupt: () => void;
  /** A paste carried an image file (gui.md §8 item 7, batch G2) -- dispatches `paste_image`;
   * every refusal (oversized, `Blobs` unserved, slot busy) is the REDUCER's decision
   * (`runtime/reducer.ts`'s own case), not this component's -- it always calls this the instant
   * it has a decoded image, regardless of connection/capability state. */
  readonly onAttachImage: (image: PastedImage) => void;
  /** `ui/ModelChip.tsx`'s own gate (Constraint 2): the roster `runtime/entry.ts` fetched at
   * entry, verbatim -- an empty array (unreachable in practice once `entry.kind === "ready"`,
   * `ModelChip`'s own doc explains why) renders no chip at all, never a placeholder one. */
  readonly models: readonly ModelProfileView[];
  /** `state.entry.summary.model` verbatim (Constraint 10) -- the ONLY place this client reads
   * "what model is this session on," threaded down from `ui/App.tsx`. */
  readonly currentModelName: string;
  /** The confirm strip's own "start new session" button -- dispatches the SAME `switch_model`
   * `AppEvent` `/model <name>` already produces (`ui/ModelChip.tsx`'s `modelChipHandlers`),
   * never a second path. */
  readonly onSwitchModel: (name: string) => void;
}

export function Composer({
  running,
  canStop,
  turnRunningSince,
  onSubmit,
  onInterrupt,
  onAttachImage,
  models,
  currentModelName,
  onSwitchModel,
}: ComposerProps): ReactElement {
  const [text, setText] = useState("");

  function handlePaste(event: ClipboardEvent<HTMLTextAreaElement>): void {
    const clipboardData = event.clipboardData;
    // Fire-and-forget: `createImageBitmap`/`file.arrayBuffer()` are both async, and a paste
    // handler cannot await before deciding whether to preventDefault a SYNCHRONOUS default paste
    // -- so this reads the clipboard's file list synchronously (`pastedImageFrom` only awaits
    // decoding, never the item list itself) before anything else can clear it, and only ever
    // acts (or preventDefaults) once decoding resolves, well after the browser's own default
    // paste (plain text, if any) already ran. An image-bearing paste with no accompanying text
    // representation leaves nothing for the default handler to insert either way.
    void pastedImageFrom(clipboardData).then((image) => {
      if (image !== null) {
        onAttachImage(image);
      }
    });
  }

  function submit(): void {
    const trimmed = text.trim();
    if (trimmed.length === 0) {
      return;
    }
    // Coordinator addendum item 11 (batch W8, fixing a W7 report): clear the draft ONLY when
    // `onSubmit` says the line was actually accepted (echoed or queued) -- a refused submit
    // (disconnected, no session yet, or a second line queued while one is already waiting)
    // must leave the draft exactly as typed, so the human never has to retype it.
    const accepted = onSubmit(trimmed);
    if (accepted) {
      setText("");
    }
  }

  function handleKeyDown(event: KeyboardEvent<HTMLTextAreaElement>): void {
    // Plain Enter sends; Shift+Enter is the browser-native newline (spec §6.3's table) -- left
    // entirely to the textarea's own default by simply not matching this branch.
    if (event.key === "Enter" && !event.shiftKey && !event.ctrlKey && !event.metaKey) {
      event.preventDefault();
      submit();
      return;
    }
    if (event.key === "Escape") {
      // The WEB order (spec §6.3, deliberately inverted from the TUI's composer-clear-first
      // precedence): a running turn ALWAYS takes `Esc` before the draft does. There is no open
      // overlay in this batch to close first (Task 15's own scope fence) -- when one exists,
      // its own close check belongs ABOVE this one, mirroring `session.rs:86-94`'s ordering.
      if (running) {
        event.preventDefault();
        onInterrupt();
        return;
      }
      if (text.length > 0) {
        event.preventDefault();
        setText("");
      }
      // Idle and empty: a quiet no-op -- no `preventDefault`, nothing to clear, nothing to send.
      return;
    }
    // Cmd/Ctrl+Enter (Task 13's ruling: "deliberately unbound," so the approval takeover -- and
    // this composer -- cannot be answered/submitted by a chord) and Cmd/Ctrl+K (Task 15's
    // session switcher, not built in this batch) both match no branch above and fall through to
    // the textarea's own default handling untouched -- for Cmd/Ctrl+Enter specifically, that
    // default is the same newline a plain Enter would insert if this handler did nothing, which
    // is an honest "does nothing special" rather than a submit shortcut in disguise.
  }

  return (
    <form
      aria-label="composer"
      onSubmit={(event) => {
        event.preventDefault();
        submit();
      }}
      className="flex flex-col gap-2.5 border-t border-rule bg-surface-page p-3"
    >
      <div className="flex items-end gap-2">
        {/* The "zero keystrokes of ceremony" Done criterion (Task 10) means the composer IS the
            landing focus target -- unaffected by Task 13's "no autofocus" ruling, which binds the
            APPROVAL TAKEOVER's own buttons only (a different component, rendered instead of this
            one, never alongside it). */}
        <textarea
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={handleKeyDown}
          onPaste={handlePaste}
          placeholder={running ? turnRunningPlaceholder(turnRunningSince) : undefined}
          autoFocus
          aria-label="message"
          rows={1}
          className="max-h-40 min-h-[2.5rem] flex-1 resize-none rounded-card border border-rule bg-surface-card px-3 py-2 font-body text-sm text-body transition-colors duration-(--dur-fast) ease-(--ease) placeholder:font-body placeholder:text-muted placeholder:italic"
        />
        {/* The token-driven primary (`--btn-primary-*`, index.css): solid terracotta in dark,
            outlined gold in light, from the tokens alone -- no theme conditional here. Hover is
            two token moves that read correctly in BOTH themes with one class set: a 12%-accent
            gradient overlay (invisible over dark's already-solid accent; exactly the ~12%
            accent tint Classical's outlined hover asks for over light's transparent bg) plus
            an `--accent-hover` border (dark: a lighter ring on the solid; light: the readme's
            "one ramp step past the base"). Nothing scales, nothing lifts. */}
        <button
          type="submit"
          className="h-10 shrink-0 rounded-control border border-(--btn-primary-border) bg-(--btn-primary-bg) px-4 text-sm font-[600] text-(--btn-primary-fg) transition-colors duration-(--dur-fast) ease-(--ease) hover:border-(--accent-hover) hover:bg-[linear-gradient(color-mix(in_srgb,var(--accent)_12%,transparent),color-mix(in_srgb,var(--accent)_12%,transparent))] disabled:opacity-40"
        >
          Send
        </button>
        {canStop ? <StopButton onStop={onInterrupt} /> : null}
      </div>
      {/* The tray's lower row (the approved design's own placement) -- `ModelChip` itself
          returns `null` on an empty roster (Constraint 2), so this row simply does not exist
          at all in that case, rather than rendering an empty gap. */}
      <ModelChip models={models} currentModelName={currentModelName} onSwitchModel={onSwitchModel} />
    </form>
  );
}
