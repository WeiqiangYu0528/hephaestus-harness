// Fork and rewind, as the store sees them (the T1c brief, 2026-10-06; PROTOCOL_VERSION 28).
//
// The daemon can copy a session up to a chosen message into a new one (`session/fork`), put the
// project's files back to how they were before that message at the same time (`restore_files`, the
// rewind), and undo a restore (`workspace/undoRestore`). This file is the client's memory of the
// three, and the sentences it says about them. `runtime/reducer.ts` sends the requests and calls the
// folds below; nothing here touches a socket, the DOM or a draft.
//
// THREE THINGS THE CLIENT REMEMBERS, all in this tab's memory and none in `localStorage` -- a
// reload forgets them, which is intended:
//
//   - the rewind dialog while it is open, and the sentence for the last request it made that failed;
//   - one {@link RestoreMemory} per fork a rewind created: the session and label to undo with, the
//     file list the daemon reported, and whether the files are currently as the last undo left them.
//     It is what the banner above the fork's composer draws, and it survives switching away from the
//     fork and back;
//   - the message text the composer should be seeded with once the fork is on screen (a
//     {@link DraftSeed}). The composer's draft belongs to the page (`ui/Composer.tsx`'s `DraftStore`),
//     which the reducer cannot reach, so the reducer leaves the text here and `ui/App.tsx` moves it.
//
// `session` and `label` in a restore are OPAQUE strings: the daemon names a git ref from them and a
// client never builds, parses or shows one -- it sends back the pair it was given, unchanged.
import type { ChatItem } from "../projection/chat";
import type { RestoreSummary } from "../wire/generated/RestoreSummary";
import type { RpcError } from "../wire/generated/RpcError";
import type { SessionId } from "../wire/generated/SessionId";
import type { TurnId } from "../wire/generated/TurnId";
import type { Outcome } from "./slot";
import { WEB_SEARCH_KEY_BUSY, WEB_SEARCH_KEY_NOT_CONNECTED } from "./webSearchKey";

/** The rewind dialog while it is open. `session` is the session the rewind would cut (the one on
 * screen when it opened), `turn` the turn it would cut BEFORE, and `error` the sentence for the last
 * request it made that failed -- `null` until one does, and cleared again the moment the next is
 * sent. */
export interface RewindDialog {
  readonly session: SessionId;
  readonly turn: TurnId;
  readonly error: string | null;
}

/** What the banner above a fork's composer is about. `restore` is the restore it is about NOW: the
 * rewind's own summary at first, then the one each Undo and each Redo answered with -- every one of
 * them names the safety snapshot to send back to reverse it. `undone` is whether the files are
 * currently as the last Undo left them, and decides which of Undo and Redo the banner offers.
 * `error` is the sentence for the last Undo or Redo the daemon refused, `null` otherwise. */
export interface RestoreMemory {
  readonly fork: SessionId;
  readonly restore: RestoreSummary;
  readonly undone: boolean;
  readonly error: string | null;
}

/** Message text waiting to go into the composer: `text` is for the draft of `session`, the fork it
 * was cut for, and is applied the moment that session is the one on screen. */
export interface DraftSeed {
  readonly session: SessionId;
  readonly text: string;
}

/** `AppState.forks`. `restores` is keyed by the FORK's session id (not the source's: the banner
 * belongs to the session the person continues in). */
export interface ForkState {
  readonly dialog: RewindDialog | null;
  readonly restores: ReadonlyMap<SessionId, RestoreMemory>;
  readonly draftSeed: DraftSeed | null;
}

/** Nothing forked, nothing open, nothing to remember. A function, not a shared constant: the map is
 * a fresh object each time, so no caller can ever mutate another's. */
export function initialForks(): ForkState {
  return { dialog: null, restores: new Map(), draftSeed: null };
}

/** Why a request was not sent: there is no connection to send it on. The Settings sections' own
 * sentence, by construction -- one fact, one sentence.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const FORK_NOT_CONNECTED = WEB_SEARCH_KEY_NOT_CONNECTED;

/** Why a request was not sent: the one ordinary request slot is held by another request (Global
 * Constraint 7 -- refused, never queued). The Settings sections' own sentence, for the same reason.
 *
 * PROVENANCE: NONE -- display copy, shared with `runtime/webSearchKey.ts`; not a tuned value. */
export const FORK_BUSY = WEB_SEARCH_KEY_BUSY;

/** What the daemon says when a turn could not be rewound to because no snapshot of it was captured
 * (`no_snapshot`): the same words the disabled "Rewind to here…" item carries as its tooltip, so the
 * reason reads the same before a click and after one (`ui/rewindModel.ts` imports it).
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim; not a tuned value. */
export const NO_SNAPSHOT_SENTENCE = "No snapshot for this turn. The project is not a git repository, or the turn did not finish.";

/** `turn_in_flight` for a request that restores files: the daemon refuses while ANY session of the
 * project has a running turn, because the files are shared.
 *
 * PROVENANCE: NONE -- display copy fixed by the T1c brief, verbatim ("Another session is still
 * working. Wait for it to finish, then try again."); not a tuned value. */
const ANOTHER_SESSION_WORKING = "Another session is still working. Wait for it to finish, then try again.";

/** `turn_in_flight` for a plain fork of a session whose OWN turn is running: the daemon refuses
 * because the source is changing under the copy.
 *
 * PROVENANCE: NONE -- display copy; the plain-fork twin of {@link ANOTHER_SESSION_WORKING}. */
const THIS_SESSION_WORKING = "This session is still working. Wait for the turn to finish, then try again.";

/** `no_snapshot` whose snapshot was captured but whose refs git has since cleaned up.
 *
 * PROVENANCE: NONE -- display copy. */
const SNAPSHOT_GONE = "The saved snapshot for this turn is no longer in the repository.";

/** The daemon refused with an error that carried no text.
 *
 * PROVENANCE: NONE -- display copy. */
const EMPTY_REFUSAL = "The daemon refused the request.";

/** The daemon answered, but not with what the request asks for -- unreachable against a real server
 * (the reply to `session/fork` is always `session_forked`), kept as a sentence rather than a silent
 * no-op so the slot is freed and the person is told.
 *
 * PROVENANCE: NONE -- display copy. */
export const UNEXPECTED_FORK_REPLY = "The daemon answered with something other than a new session.";

/** The same, for `workspace/undoRestore`.
 *
 * PROVENANCE: NONE -- display copy. */
const UNEXPECTED_UNDO_REPLY = "The daemon answered with something other than a restore.";

/** The sentence for a request the daemon refused: the typed reason in the person's words where there
 * is one worth special words (`turn_in_flight`, `no_snapshot`), otherwise the daemon's own text, or a
 * fixed sentence when it said nothing. The raw text is kept: the dialog and the banner run it through
 * `sanitize` as they draw it, like every other server-authored string in this client.
 *
 * `restoring` is whether the request changes files (a rewind, or an undo): then ANY session's running
 * turn is the reason, and the sentence says "another". A plain fork is refused only for its own
 * source's turn, so `data.session` is compared with `source` and the sentence names which it is. */
export function forkFailureText(error: RpcError, context: { readonly restoring: boolean; readonly source: SessionId | null }): string {
  const data = error.data;
  if (data !== null && data.kind === "turn_in_flight") {
    if (context.restoring) {
      return ANOTHER_SESSION_WORKING;
    }
    return context.source !== null && data.session === context.source ? THIS_SESSION_WORKING : ANOTHER_SESSION_WORKING;
  }
  if (data !== null && data.kind === "no_snapshot") {
    return data.reason.reason === "refs_missing" ? SNAPSHOT_GONE : NO_SNAPSHOT_SENTENCE;
  }
  const text = error.message.trim();
  return text === "" ? EMPTY_REFUSAL : text;
}

/** The text of the human message that opened `turn`, or `null` when this transcript has no such
 * message (it was never confirmed, or the log the client holds does not reach it) or it was empty --
 * a message of images alone has no text to put back in the composer ("text only", the brief). The
 * fork's composer is seeded with it so the person can edit and send it again. */
export function humanTextOfTurn(items: readonly ChatItem[], turn: TurnId): string | null {
  for (const item of items) {
    if (item.kind === "user" && item.turn === turn) {
      return item.text === "" ? null : item.text;
    }
  }
  return null;
}

/** The dialog's state after a request failed: `text` on the dialog when it is open, `forks`
 * unchanged otherwise (the caller then says it in the transcript instead). */
export function forksWithDialogError(forks: ForkState, text: string | null): ForkState {
  if (forks.dialog === null) {
    return forks;
  }
  return { ...forks, dialog: { ...forks.dialog, error: text } };
}

/** What `session/fork`'s success does to the client's memory: the dialog closes (a rewind has
 * happened), the restore the daemon reported -- present exactly when files were restored -- becomes
 * the banner for the new session, and `draft`, when there is one, becomes the text its composer is
 * seeded with. A previous banner for the same fork id cannot exist (the id is new), so the map only
 * grows. */
export function forksAfterFork(forks: ForkState, fork: SessionId, restored: RestoreSummary | null, draft: string | null): ForkState {
  const restores = restored === null ? forks.restores : new Map(forks.restores).set(fork, { fork, restore: restored, undone: false, error: null });
  return { dialog: null, restores, draftSeed: draft === null ? null : { session: fork, text: draft } };
}

/** The banner whose restore is `(session, label)` -- the pair an Undo or Redo button sends. `label` is
 * unique per restore, so this finds at most one. */
export function findRestore(forks: ForkState, session: SessionId, label: string): RestoreMemory | undefined {
  for (const memory of forks.restores.values()) {
    if (memory.restore.session === session && memory.restore.label === label) {
      return memory;
    }
  }
  return undefined;
}

/** `forks` with `fork`'s banner carrying `error` (`null` clears it). A fork with no banner is left
 * alone. */
export function forksWithRestoreError(forks: ForkState, fork: SessionId, error: string | null): ForkState {
  const memory = forks.restores.get(fork);
  if (memory === undefined || memory.error === error) {
    return forks;
  }
  return { ...forks, restores: new Map(forks.restores).set(fork, { ...memory, error }) };
}

/** Folds the reply to an Undo or a Redo into `fork`'s banner. An answer replaces the restore the
 * banner is about with the one just reported -- its label names the safety snapshot THIS call took of
 * the files as they were, which is what reverses it -- and flips `undone`, so the banner keeps
 * toggling. A refusal keeps the banner as it was and says why. */
export function forksAfterUndoReply(forks: ForkState, fork: SessionId, outcome: Outcome): ForkState {
  const memory = forks.restores.get(fork);
  if (memory === undefined) {
    return forks;
  }
  if (!outcome.ok) {
    return forksWithRestoreError(forks, fork, forkFailureText(outcome.error, { restoring: true, source: null }));
  }
  const response = outcome.value;
  if (response.type !== "workspace_restored") {
    return forksWithRestoreError(forks, fork, UNEXPECTED_UNDO_REPLY);
  }
  return { ...forks, restores: new Map(forks.restores).set(fork, { fork, restore: response.restored, undone: !memory.undone, error: null }) };
}

/** `forks` without `fork`'s banner (the dismiss button): the restore itself is not undone and its
 * safety snapshot stays in the repository; the client simply stops offering it. */
export function forksWithoutRestore(forks: ForkState, fork: SessionId): ForkState {
  if (!forks.restores.has(fork)) {
    return forks;
  }
  const restores = new Map(forks.restores);
  restores.delete(fork);
  return { ...forks, restores };
}

/** The connection dropped. A request in flight can no longer answer, so the dialog -- the person is
 * looking at it, and the reducer's transcript warning is behind it -- says so, and the seed for a
 * composer that may now never be switched to is dropped (it would otherwise overwrite whatever the
 * person types before they open that fork by hand). `forkInFlight` is whether the request the loss
 * is clearing was a `session/fork`. */
export function forksAfterTransportLoss(forks: ForkState, forkInFlight: boolean): ForkState {
  const dialog =
    forkInFlight && forks.dialog !== null
      ? { ...forks.dialog, error: "The connection dropped before that finished. Try again once you are reconnected." }
      : forks.dialog;
  return { ...forks, dialog, draftSeed: null };
}
