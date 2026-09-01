// `turn/diff`'s own small domain module (Task 11, diffs.md §5-§6.3): the `(session, turn)`-keyed
// store `runtime/reducer.ts` mutates on a `fetch_turn_diff` dispatch and its reply, and that
// `runtime/store.ts` re-exports so `ui/DiffPanel.tsx` (Task 12) can read it -- the same shape as
// `runtime/steering.ts`/`runtime/approvals.ts`: a plain data type plus the pure helpers that do
// not need an `AppState` or an `AppEvent` to be tested, kept out of `reducer.ts` itself for the
// same reason those are.
//
// This store is DELIBERATELY separate from `projection/chat.ts`'s `workspace_snapshotted`
// `ChatItem`: that item is a pure projection of the `WorkspaceSnapshotted` journal event (the
// manifest -- status, files, the aggregate) and never changes once projected. This map is the
// RPC-response-derived half -- whether `turn/diff` has been asked for, and what it answered --
// and the two are read together by the panel but never written by the same code path. That
// separation is what makes "a `no_snapshot` reply does not clear the manifest" (Task 11's own
// "Tests first" item 4) true by construction rather than by a rule someone has to remember: there
// is no shared field either update path could clear.
import type { NoSnapshotReason } from "../wire/generated/NoSnapshotReason";
import type { ObjectId } from "../wire/generated/ObjectId";
import type { SessionId } from "../wire/generated/SessionId";
import type { TurnId } from "../wire/generated/TurnId";

/** One resolved `turn/diff` reply, trimmed to what a diff panel renders -- `Response::TurnDiff`'s
 * own `session`/`turn` fields (diffs.md §5.2) are redundant with the map key this is stored
 * under, so they are dropped here rather than carried twice. */
export interface TurnDiffResult {
  readonly base: ObjectId;
  readonly head: ObjectId;
  /** The unified diff, raw. Never post-processed by this client (web-client.md §11.1 item 3). */
  readonly text: string;
  /** `true` when whole files were dropped to fit `MAX_DIFF_BYTES`; `text` is still a valid
   * unified diff either way (diffs.md §5.6). */
  readonly truncated: boolean;
  /** Files dropped by truncation. `0` unless `truncated`. */
  readonly omittedFiles: number;
  /** The full render's byte length, so a client can say how much it is not showing. */
  readonly totalBytes: number;
}

/** One `(session, turn)`'s `turn/diff` fetch state (diffs.md §6.3). Absent from the map (no
 * entry at all) means idle -- nothing has ever asked for this turn's diff, and the ONLY state a
 * fresh `fetch_turn_diff` may actually issue a request from. `loading` occupies the ordinary
 * slot; `loaded` and `no_snapshot` are the two terminal replies, and NEITHER re-issues the
 * request on a later fetch attempt for the same turn (Task 11's own "Tests first" item 3):
 * serving a stale `no_snapshot` forever is the correct answer, not a bug, because the refs a
 * capture named do not come back once they are gone (diffs.md §4.1's named cost) -- retrying
 * would only ever repeat the same reason. */
export type DiffFetchState =
  | { readonly kind: "loading" }
  | { readonly kind: "loaded"; readonly diff: TurnDiffResult }
  | { readonly kind: "no_snapshot"; readonly reason: NoSnapshotReason };

/** The map key: `SessionId`/`TurnId` are already-validated branded string/number wire types
 * (Global Constraint 9: no `HashMap`/nested-object identity keys -- a plain string key over a
 * `Map` is this codebase's own precedent, e.g. `blobObjectUrls`/`blobsRequested` keyed by
 * `BlobHash`). Joined with a separator no `SessionId` this client ever mints or resumes contains
 * as a literal turn-number suffix in practice, and it does not need to: this key is only ever
 * compared to itself (`Map.get`/`.set`/`.has`), never parsed back apart. */
export function diffKey(session: SessionId, turn: TurnId): string {
  return `${session}:${turn}`;
}

/** Whether a `fetch_turn_diff` for `(session, turn)` should actually go on the wire -- `false`
 * for every state already present in `diffs` (`loading`: a fetch is already outstanding and a
 * second one would double it on the wire; `loaded`/`no_snapshot`: already resolved, served from
 * the store instead) -- a fresh request is only ever sent for a turn `diffs` has never heard of.
 * Task 11's own dedup test calls this directly, with no `AppState`/reducer involved. */
export function shouldIssueDiffFetch(diffs: ReadonlyMap<string, DiffFetchState>, session: SessionId, turn: TurnId): boolean {
  return !diffs.has(diffKey(session, turn));
}
