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
import type { KeyboardEvent, ReactElement } from "react";
import { useState } from "react";

import { turnRunningPlaceholder } from "../runtime/store";
import { StopButton } from "./StopButton";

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
}

export function Composer({ running, canStop, turnRunningSince, onSubmit, onInterrupt }: ComposerProps): ReactElement {
  const [text, setText] = useState("");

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
    >
      {/* The "zero keystrokes of ceremony" Done criterion (Task 10) means the composer IS the
          landing focus target -- unaffected by Task 13's "no autofocus" ruling, which binds the
          APPROVAL TAKEOVER's own buttons only (a different component, rendered instead of this
          one, never alongside it). */}
      <textarea
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={handleKeyDown}
        placeholder={running ? turnRunningPlaceholder(turnRunningSince) : undefined}
        autoFocus
        aria-label="message"
      />
      <button type="submit">Send</button>
      {canStop ? <StopButton onStop={onInterrupt} /> : null}
    </form>
  );
}
