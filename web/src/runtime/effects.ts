// The one place an `Effect` (`runtime/reducer.ts`) meets IO (Global Constraint 20). Kept
// separate from the reducer so the reducer stays provably pure -- `performEffect` is never
// called BY the reducer, only by whatever drives it (`main.tsx`, via the store's effect
// callback).
import { assertNever } from "../wire/assertNever";
import type { Effect } from "./reducer";
import type { RequestBody } from "./slot";
import type { BlobHash } from "../wire/generated/BlobHash";

export interface EffectContext {
  /** Tears down any existing connection and opens a new one from scratch. A manual, user-
   * triggered retry needs no backoff ladder (Task 9's supervisor is what schedules an
   * AUTOMATIC retry with a delay); this is just "try again right now", which is safe to run as
   * many times as a human clicks the button. */
  reconnect(): void;
  /** Writes one ordinary request to the wire (Task 10/11): `main.tsx` wires this to
   * `ConnectionRuntime.send`. The reply is never returned from here -- it arrives later,
   * asynchronously, as an `rpc_reply` `AppEvent` dispatched from the connection's own
   * `onRouted` callback, exactly the way `Client::send` and `Client::route` are two separate
   * calls in `crates/tui/src/client.rs` rather than one blocking round trip. */
  sendRequest(body: RequestBody): void;
  /** Writes one CONTROL request to the wire (Task 13/14's own small necessary widening of this
   * file -- neither task's own file list names `runtime/effects.ts`, but Constraint 20's
   * `send_control` `Effect` variant has nowhere else to be carried out): `main.tsx` wires this
   * to `ConnectionRuntime.sendControl`, which never refuses on an occupied slot (Global
   * Constraint 7). The reply arrives later as a `control_reply` `AppEvent`, routed by method
   * name rather than by which of `Slot`'s two internal lists actually matched it. */
  sendControl(body: RequestBody): void;
  /** Fetches `hash` over `runtime/blobs.ts`'s `GET /blob/{hash}` accelerator and dispatches the
   * result back as a `blob_fetched`/`blob_fetch_failed` `AppEvent` (gui.md §8 item 7, batch G2)
   * -- `main.tsx` wires this to `blobs.fetchBlob(hash, secret).then(...)`. Unlike
   * `sendRequest`/`sendControl`, this never touches the wire's own `Slot` at all (the
   * `fetch_blob` effect's own doc: an HTTP fetch on the gateway's own origin, not a JSON-RPC
   * frame), which is why it gets its own method rather than reusing either of the above.
   */
  fetchBlob(hash: BlobHash): void;
  /** Hands `text` to the browser's own save path under `filename`/`mimeType` (observability.md
   * §4.7, observability-plan.md Task 5) -- `main.tsx` wires this to the one
   * `Blob`/`URL.createObjectURL`/anchor call site in the client, the object URL revoked in a
   * `finally` (Global Constraint 17: no component may construct either itself). The `Session
   * log ⤓` export's own effect, emitted exactly once, after the last `log/events` page. */
  downloadText(filename: string, mimeType: string, text: string): void;
}

export function performEffect(effect: Effect, context: EffectContext): void {
  switch (effect.type) {
    case "reconnect":
      context.reconnect();
      return;
    case "send_request":
      context.sendRequest(effect.body);
      return;
    case "send_control":
      context.sendControl(effect.body);
      return;
    case "fetch_blob":
      context.fetchBlob(effect.hash);
      return;
    case "download_text":
      context.downloadText(effect.filename, effect.mimeType, effect.text);
      return;
    default:
      assertNever(effect);
  }
}
