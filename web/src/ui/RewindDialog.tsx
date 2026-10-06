// The rewind confirmation (the T1c brief, 2026-10-06): "Rewind to here…" on a message opens this before
// anything is touched. It says what a rewind does -- every file changed since that message goes back to
// how it was then, the current state is saved first so it can be undone, and the person continues in a
// new session while this one stays in the sidebar -- and, when the message's snapshot covers a whole
// repository and not only the session's folder, says that too. **Rewind** is the danger button (a filled
// `--danger` with white ink: the colour roles' "failure and the thing that cannot be taken back", with
// `--stop` reserved for the Stop control), **Cancel** the quiet one and the one focus starts on, so Enter
// backs out and the destructive choice takes a deliberate move -- the sidebar's delete confirm
// (`ui/Sidebar.tsx`'s `focusOnMount`) does the same.
//
// While the request runs both buttons are disabled and Escape and the scrim do nothing: it cannot be
// taken back, and the dialog has to be there to say how it ended. On an error the dialog stays open and
// shows the daemon's reason in the same tinted note the question card uses for its own refusals (body
// ink on `--tint-bad`: danger ink on its own tint is under 3:1 in the light theme); the person can read it
// and try again or cancel. On success the reducer closes the dialog, because the session it asked about
// is no longer the one on screen.
//
// WHAT IT SAYS is `ui/rewindModel.ts`'s (`REWIND_TITLE`, `REWIND_BODY`, `rewindScopeLine`), the brief's
// words character for character. The scope line and the error cross `sanitize(_, "strict")`: one names a
// path git reported, the other is the daemon's text.
//
// Split in two like `ui/RememberedApprovals.tsx`: {@link RewindDialogView} is a pure function of its props
// (so a no-DOM test renders every state), {@link RewindDialog} owns the keyboard.
import type { KeyboardEvent as ReactKeyboardEvent, ReactElement } from "react";
import { useEffect, useId, useRef } from "react";

import { sanitize } from "../runtime/store";
import { MENU_KEYDOWN_LISTENER_OPTIONS } from "./menuModel";
import { REWIND_BODY, REWIND_TITLE } from "./rewindModel";
import { focusOnMount } from "./Sidebar";

/** The two buttons' shared geometry -- the 28px round pill of the approval and question cards. */
const BUTTON_CLASS =
  "inline-flex h-[28px] items-center rounded-full px-3 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

export interface RewindDialogViewProps {
  /** `rewindScopeLine`'s answer, or `null` when the snapshot covers just the session's folder. */
  readonly scopeLine: string | null;
  /** The sentence for the last request that failed, or `null`. */
  readonly error: string | null;
  /** Whether the request is out (`forkRunning`): both buttons are disabled on it. */
  readonly running: boolean;
  readonly onRewind: () => void;
  readonly onCancel: () => void;
}

export function RewindDialogView({ scopeLine, error, running, onRewind, onCancel }: RewindDialogViewProps): ReactElement {
  const titleId = useId();
  const bodyId = useId();
  return (
    // `fixed inset-0`: a modal over the whole window. The scrim is a plain `aria-hidden` div, the same
    // mixed-token wash `ui/App.tsx`'s `ShellSheet` uses (no raw rgba in TSX); a pointer can dismiss by
    // clicking it, but never while the request is out. `no-drag`: the header strip under it is a
    // window-drag region, and Chromium computes drag regions from geometry, not stacking.
    <div className="no-drag fixed inset-0 z-50 flex items-center justify-center p-4">
      <div
        aria-hidden="true"
        onClick={running ? undefined : onCancel}
        className="fixed inset-0 bg-[color-mix(in_srgb,var(--surface-page)_70%,transparent)]"
      />
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={bodyId}
        data-testid="rewind-dialog"
        className="relative w-full max-w-[420px] rounded-[12px] border border-rule bg-surface-page p-4 shadow-popover"
      >
        <h2 id={titleId} className="text-[13px] font-semibold text-strong">
          {REWIND_TITLE}
        </h2>
        <p id={bodyId} data-testid="rewind-body" className="mt-2 text-[13px] leading-[18px] text-body">
          {REWIND_BODY}
        </p>
        {scopeLine === null ? null : (
          <p data-testid="rewind-scope" className="mt-2 text-[13px] leading-[18px] text-body [overflow-wrap:anywhere]">
            {scopeLine}
          </p>
        )}
        {error === null ? null : (
          <p role="alert" data-testid="rewind-error" className="mt-3 rounded-[8px] bg-tint-bad px-2.5 py-1.5 text-[12px] leading-[17px] text-body [overflow-wrap:anywhere]">
            {sanitize(error, "strict").text}
          </p>
        )}
        <div className="mt-4 flex items-center justify-end gap-2">
          <button
            type="button"
            ref={focusOnMount}
            disabled={running}
            onClick={onCancel}
            className={BUTTON_CLASS + " border border-rule-strong text-body enabled:hover:bg-surface-selected disabled:text-faint"}
          >
            Cancel
          </button>
          <button
            type="button"
            disabled={running}
            onClick={onRewind}
            className={BUTTON_CLASS + " bg-danger text-on-accent enabled:hover:opacity-90 disabled:opacity-50"}
          >
            Rewind
          </button>
        </div>
      </div>
    </div>
  );
}

export type RewindDialogProps = RewindDialogViewProps;

/** The dialog with its keyboard. Escape cancels -- from a capture-phase `window` listener that stops
 * the key, as `ui/Menu.tsx`'s does, so the same Escape does not also close a panel behind the dialog or
 * reach the composer -- and does nothing while the request is out. Tab stays inside the dialog (two
 * buttons: Tab from the last wraps to the first, Shift+Tab from the first to the last), which is what
 * `aria-modal` promises a screen reader. */
export function RewindDialog(props: RewindDialogProps): ReactElement {
  const { running, onCancel } = props;
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    function handleEscape(event: KeyboardEvent): void {
      if (event.key !== "Escape") {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      if (!running) {
        onCancel();
      }
    }
    window.addEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
    return () => window.removeEventListener("keydown", handleEscape, MENU_KEYDOWN_LISTENER_OPTIONS);
  }, [running, onCancel]);

  function handleKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (event.key !== "Tab") {
      return;
    }
    const buttons = Array.from(rootRef.current?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? []);
    const first = buttons[0];
    const last = buttons[buttons.length - 1];
    if (first === undefined || last === undefined) {
      event.preventDefault();
      return;
    }
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  }

  return (
    <div ref={rootRef} onKeyDown={handleKeyDown}>
      <RewindDialogView {...props} />
    </div>
  );
}
