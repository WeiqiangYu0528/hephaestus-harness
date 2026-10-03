// The Settings sheet's "Web search" row (docs/design/websearch.md, user rulings 2026-10-03): the
// search provider's API key -- typed here, sent once, and never shown again. The daemon keeps it in
// its own credentials file (never in the project folder, so it can never be committed); this row is
// how a person puts one there without a terminal, and how they see whether one is there.
//
// WRITE-ONLY BY CONSTRUCTION. The status line is built from the daemon's ANSWER (`configured`,
// `source`) and nothing else -- there is no member of that answer a key could ride in, and this file
// has no way to ask for one back. The typed text lives in exactly two places and only until Save: the
// input, and the one `useState` that controls it. Save hands it to `onSave` (one `websearch_key`
// event, which the reducer turns into one request and keeps nowhere -- `runtime/webSearchKey.ts`) and
// empties the draft in the same breath, whatever the daemon later says; Escape empties it too. It is
// never put in `localStorage`, a URL, a log or a console line, and the input is not inside a `<form>`:
// a password field in a form is what makes a browser offer to save it in its own password manager,
// which would be a copy of the key this client cannot see or erase.
//
// Look (the Settings sheet's own popover family, `ui/SettingsSheet.tsx`): a 13px "Tavily" line, a
// 12px muted status line, a `bg-surface-field` input like the sidebar's search field with the same
// focus ring, and an accent "Save" pill like the composer's Send -- greyed while it cannot be used.
// Failures are the one `text-danger` line, drawn through the same strict sanitizer the transcript
// uses for every server-authored error.
//
// Split in two, like `ui/SettingsSheet.tsx`'s theme control is split from its state: {@link
// WebSearchKeyView} is a pure function of its props (so a no-DOM test can render it at any draft),
// {@link WebSearchKey} owns the draft. The pure decisions are exported for the same reason.
import type { ReactElement } from "react";
import { useState } from "react";

import { sanitize } from "../runtime/store";
import type { WebSearchKeyStatus } from "../runtime/store";

/** PROVENANCE: NONE -- display copy for the three states the daemon can report (the websearch
 * brief's own wording), not tuned values; there is nothing to measure. The second sentence is a
 * fact, not decoration: a session's tool list is fixed when the session is created, so a key saved
 * now reaches NEW sessions only (docs/design/websearch.md, "Follow-ups"). */
const STATUS_SAVED = "Key saved. New sessions can search the web.";
/** See {@link STATUS_SAVED}. Names where to get a free key, since "not set" alone is a dead end. */
const STATUS_NOT_SET = "Not set. Get a free key at tavily.com.";
/** See {@link STATUS_SAVED}. The key is in use but is not this sheet's to remove: it comes from the
 * daemon's own environment, which `websearch/key`'s `clear` cannot touch. */
const STATUS_FROM_ENV = "Using TAVILY_API_KEY from the daemon's environment.";

/** The status line's text for what the daemon last said. Empty before it has said anything -- no
 * invented "not set" for a daemon nobody has asked yet (Global Constraint 10) -- and total over
 * what the protocol can carry: a `source` with no key behind it reads as not set, a key with no
 * `source` as saved (the protocol promises neither, `source` being `null` exactly when `configured`
 * is `false`). */
export function webSearchStatusLine(status: WebSearchKeyStatus | null): string {
  if (status === null) {
    return "";
  }
  if (!status.configured) {
    return STATUS_NOT_SET;
  }
  return status.source === "env" ? STATUS_FROM_ENV : STATUS_SAVED;
}

/** Whether Save is enabled: there is a key in the draft (blanks alone are not one) and a request
 * can be sent right now. `busy` is the reducer's own refusal predicate (`webSearchKeyBusy`), so the
 * button is greyed in exactly the states a request would be declined -- the person is never offered
 * a button that spends the key they typed on a refusal. */
export function canSaveKey(draft: string, busy: boolean): boolean {
  return !busy && draft.trim() !== "";
}

/** Whether the row offers Remove: only for a key in the credentials file. A key from the daemon's
 * environment is not removable from here, and with no key there is nothing to remove. */
export function offersRemove(status: WebSearchKeyStatus | null): boolean {
  return status !== null && status.configured && status.source === "file";
}

/** One Save, in full: decide, send, and say what the input holds afterwards. When a key can be sent
 * ({@link canSaveKey}) it is handed to `send` -- trimmed, because a password field hides the blanks
 * a paste carries and a daemon would refuse them -- and the draft left behind is EMPTY, whatever
 * the daemon later answers: the key is in the request now and in the input no longer. When it
 * cannot (nothing typed, or a request would be refused) nothing is sent and the draft is returned
 * as it was, so a key is never spent on a refusal. The component stores the result as its draft,
 * which is the one line of glue this function leaves untested by a no-DOM suite. */
export function saveDraft(draft: string, busy: boolean, send: (key: string) => void): string {
  if (!canSaveKey(draft, busy)) {
    return draft;
  }
  send(draft.trim());
  return "";
}

/** What a key pressed in the input does. `save` for Enter (the input is deliberately not in a
 * `<form>`, so Enter has no submit of its own). `clear` for Escape in a field that has text: the
 * shell's own Escape listener yields to a filled field inside an overlay
 * (`ui/App.tsx`'s `isFilledFieldInOverlay`, the sidebar search's rule), so this is the handler that
 * must wipe it, and the NEXT Escape -- the field being empty -- is the shell's, and closes the
 * sheet. `null` for every other key, left to the input. */
export type InputKeyAction = "save" | "clear";

export function inputKeyAction(key: string, draft: string): InputKeyAction | null {
  if (key === "Enter") {
    return "save";
  }
  if (key === "Escape" && draft !== "") {
    return "clear";
  }
  return null;
}

export interface WebSearchKeyViewProps {
  /** The daemon's last answer; `null` before it has given one. */
  readonly status: WebSearchKeyStatus | null;
  /** The last request's failure sentence (a refusal or a daemon error), `null` when there is none. */
  readonly notice: string | null;
  /** Whether a request cannot be sent right now -- see {@link canSaveKey}. */
  readonly busy: boolean;
  /** The text in the input. */
  readonly draft: string;
  readonly onDraftChange: (draft: string) => void;
  /** Save pressed, or Enter in the input. The caller decides whether it can proceed. */
  readonly onSave: () => void;
  readonly onRemove: () => void;
}

/** One pill button's shared shape (the secondary register: `ui/EmptyState.tsx`'s and
 * `ui/DiffPanel.tsx`'s own), semantic tokens only. */
const PILL = "shrink-0 rounded-full px-3 py-1 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

/** The row, as a pure function of its props. */
export function WebSearchKeyView({ status, notice, busy, draft, onDraftChange, onSave, onRemove }: WebSearchKeyViewProps): ReactElement {
  return (
    <div data-testid="web-search-key">
      <p className="text-[13px] font-medium text-strong">Tavily</p>
      {/* A live region, always mounted (`ui/ConnectionBanner.tsx`'s own rule): a screen reader
          announces a CHANGE to a region that is already in the page, not one that arrives carrying
          its text. Empty before the daemon has answered. */}
      <p role="status" data-testid="web-search-status" className="mt-0.5 min-h-[18px] text-[12px] leading-[18px] text-muted">
        {webSearchStatusLine(status)}
      </p>
      <div className="mt-2 flex items-center gap-2">
        <label className="flex h-[28px] min-w-0 flex-1 items-center rounded-[7px] bg-surface-field px-2 focus-within:ring-2 focus-within:ring-accent">
          <input
            type="password"
            aria-label="tavily api key"
            placeholder="API key"
            autoComplete="off"
            spellCheck={false}
            value={draft}
            onChange={(event) => onDraftChange(event.target.value)}
            onKeyDown={(event) => {
              const action = inputKeyAction(event.key, draft);
              if (action === null) {
                return;
              }
              event.preventDefault();
              if (action === "clear") {
                // The key stops here: nothing outside this field should also act on this Escape.
                event.stopPropagation();
                onDraftChange("");
              } else {
                onSave();
              }
            }}
            className="min-w-0 flex-1 bg-transparent text-[13px] text-body outline-none placeholder:text-faint"
          />
        </label>
        <button
          type="button"
          data-testid="web-search-save"
          disabled={!canSaveKey(draft, busy)}
          onClick={onSave}
          className={PILL + " bg-accent text-on-accent enabled:hover:bg-accent-hover disabled:bg-surface-field disabled:text-faint"}
        >
          Save
        </button>
      </div>
      {offersRemove(status) ? (
        <button
          type="button"
          data-testid="web-search-remove"
          disabled={busy}
          onClick={onRemove}
          className={PILL + " mt-2 bg-surface-field text-body enabled:hover:bg-surface-selected disabled:opacity-40"}
        >
          Remove
        </button>
      ) : null}
      {notice !== null ? (
        <p role="alert" data-testid="web-search-notice" className="mt-2 break-words text-[12px] leading-[16px] text-danger">
          {sanitize(notice, "strict").text}
        </p>
      ) : null}
    </div>
  );
}

export interface WebSearchKeyProps {
  readonly status: WebSearchKeyStatus | null;
  readonly notice: string | null;
  /** Whether a request cannot be sent right now (`webSearchKeyBusy`, computed by `ui/App.tsx`). */
  readonly busy: boolean;
  /** Called with the trimmed key when Save (or Enter) is accepted; the draft is emptied right after,
   * whatever happens next. */
  readonly onSave: (key: string) => void;
  readonly onRemove: () => void;
}

/** The row with its draft: the only state in it, and the only place the typed key is kept. */
export function WebSearchKey({ status, notice, busy, onSave, onRemove }: WebSearchKeyProps): ReactElement {
  const [draft, setDraft] = useState("");
  return (
    <WebSearchKeyView
      status={status}
      notice={notice}
      busy={busy}
      draft={draft}
      onDraftChange={setDraft}
      onSave={() => setDraft(saveDraft(draft, busy, onSave))}
      onRemove={onRemove}
    />
  );
}
