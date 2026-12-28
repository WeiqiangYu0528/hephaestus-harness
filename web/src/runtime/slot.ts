// The direct port of `crates/tui/src/client.rs`'s `Client<W>` -- the single in-flight slot,
// the control bypass, and `route` -- kept under the SAME names so the two implementations can
// be read against each other (web-client-plan.md Task 6). Pure and socket-agnostic: this class
// knows nothing about `WebSocket`; it is handed a `WireWriter` (one method: write one line) and
// does the bookkeeping `client.rs` does. `runtime/connection.ts` is the one place that wires a
// real socket underneath it.
import type { BadFrame } from "../wire/codec";
import type { DecodedFrame } from "../wire/codec";
import type { ClientMessage } from "../wire/generated/ClientMessage";
import type { JsonRpcResponse } from "../wire/generated/JsonRpcResponse";
import type { RequestId } from "../wire/generated/RequestId";
import type { Response } from "../wire/generated/Response";
import type { SessionId } from "../wire/generated/SessionId";
import type { RpcError } from "../wire/generated/RpcError";

/** The wire method of the request occupying the slot (`client.rs:96-106`'s `Pending`). */
export interface Pending {
  readonly method: string;
  /** Correlate a late Stop error even after switching the active session. */
  readonly interruptSession?: SessionId;
  /** Only these read requests can be superseded while still in flight. */
  readonly lookup?: RequestBody;
}

/** `Result<Response, RpcError>`, spelled as a tagged object -- Rust's `Result` has no TS
 * equivalent, and this is the one place `route`'s callers need to distinguish the two. */
export type Outcome = { readonly ok: true; readonly value: Response } | { readonly ok: false; readonly error: RpcError };

/** `client.rs:111-135`'s `Routed`, unchanged in shape: a notification passes through
 * untouched; the response matching the in-flight id (main slot OR the control list) empties
 * that slot and yields the outcome; anything else is `Stray`, naming the response for the
 * banner, with the slot and control list left exactly as they were. */
export type Routed =
  | { readonly type: "notification"; readonly value: DecodedNotification }
  | { readonly type: "reply"; readonly pending: Pending; readonly outcome: Outcome }
  | { readonly type: "stray"; readonly response: JsonRpcResponse };

type DecodedNotification = Extract<DecodedFrame, { type: "notification" }>["value"];

/** What `route` accepts: a frame the codec already decoded as EITHER shape (never `BadFrame` --
 * `runtime/connection.ts` renders that as a banner without ever calling `route` on it). The
 * Rust source this ports takes the raw `ServerMessage` enum and matches both arms inline
 * (`client.rs:807-841`); the codec already did that shape discrimination for us, so `route`
 * here only does the SLOT-vs-control-vs-stray classification `client.rs`'s `route` does after
 * that match. */
export type RoutableFrame = Exclude<DecodedFrame, BadFrame>;

/** `client.rs:1150-1152`'s `is_control_method`, plus `question/respond` (the ask_user spec,
 * 2026-10-06): the control methods that bypass the slot entirely (Global Constraint 7). The reply
 * of every one of them is routed back as a `control_reply`, never an `rpc_reply`, so a method
 * missing here would have its answer mistaken for the one the ordinary slot is waiting on. The
 * list is `runtime/methods.ts`'s `CONTROL`, and `slot.test.ts` holds the two equal. */
export function isControlMethod(method: string): boolean {
  return method === "goal/control" || method === "team/activity" || method === "team/mode" || method === "turn/preview" || method === "session/search" || method === "models/warm" || method === "turn/compare" || method === "approval/respond" || method === "question/respond" || method === "turn/steer" || method === "turn/interrupt";
}

/** `client.rs:182-193`'s refusal: thrown by `Slot.send` when the slot is occupied. Carries both
 * methods so a caller can render "cannot send X: Y is still in flight" without re-deriving
 * either string. */
export class RequestInFlightError extends Error {
  readonly inFlight: string;
  readonly refused: string;

  constructor(inFlight: string, refused: string) {
    super(`cannot send \`${refused}\`: \`${inFlight}\` is still in flight`);
    this.name = "RequestInFlightError";
    this.inFlight = inFlight;
    this.refused = refused;
  }
}

/** One already-serialized line, written verbatim. Throwing here means NOTHING reached the wire
 * -- `Slot` relies on that to keep Global Constraint 7's third consequence ("a failed write
 * burns no id"): `writeRequest` only advances `nextId` and only fills the slot/control list
 * once this call returns without throwing. */
export interface WireWriter {
  write(line: string): void;
}

/** What a caller of `send`/`sendControl` supplies: a `ClientMessage` variant, minus the
 * envelope (`jsonrpc`/`id`) `Slot` mints itself. No standalone generated `Request` type exists
 * to import here -- `ClientMessage`'s method/params variants are inlined by `ts-rs` (Task 4's
 * actual generated shape, per the coordinator's Batch W3 addendum #1) -- so this is the same
 * shape, extracted structurally with `Omit`. */
export type RequestBody = Omit<ClientMessage, "jsonrpc" | "id">;

interface SlotEntry {
  readonly id: RequestId;
  readonly pending: Pending;
}

export class Slot {
  private readonly writer: WireWriter;
  /** Mints sequential ids starting at 1, exactly like `client.rs`'s `next_id` -- a `bigint`,
   * not a `number`, because `RequestId` is `bigint | string` on the wire (`generated/
   * RequestId.ts`; see `wire/codec.ts`'s `normalizeId` for why a JSON-decoded id also becomes a
   * `bigint`, which is what makes `===` comparisons between a minted id and a decoded one
   * correct). */
  private nextId = 1n;
  /** `client.rs:149`'s ruling verbatim: an optional slot, never a map. */
  private pending: SlotEntry | null = null;
  /** `client.rs:155`'s control list: a small array, linearly scanned -- it holds at most a
   * couple of entries at once. */
  private readonly control: SlotEntry[] = [];

  constructor(writer: WireWriter) {
    this.writer = writer;
  }

  /** The request currently occupying the slot, if any (`client.rs:714-716`). */
  inFlight(): Pending | null {
    return this.pending ? this.pending.pending : null;
  }

  /** How many control requests are outstanding (`client.rs:798-800`). */
  controlInFlight(): number {
    return this.control.length;
  }

  /** `client.rs:725-736`: refuses with `RequestInFlightError` -- writing nothing and minting no
   * id -- while the slot is occupied.
   *
   * Generic over the specific request shape (`T extends RequestBody`, rather than the bare
   * union) so a caller passing an object literal infers ONE concrete member -- `RequestBody`
   * itself is a 19-way discriminated union, and spreading a value of the union type directly
   * (`{ ...request }` where `request: RequestBody`) loses the `method`/`params` correlation
   * TypeScript's object-spread does not preserve across a union; inferring `T` from a literal
   * argument sidesteps that without a cast. */
  send<T extends RequestBody>(request: T): RequestId {
    if (this.pending) {
      throw new RequestInFlightError(this.pending.pending.method, request.method);
    }
    const { id, method } = this.writeRequest(request);
    this.pending = { id, pending: { method } };
    return id;
  }

  /** `client.rs:758-762`: never refused -- a control frame has no slot to be busy (Global
   * Constraint 7's narrowing). */
  sendControl<T extends RequestBody>(request: T): RequestId {
    const { id, method } = this.writeRequest(request);
    const params = request.params;
    const pending = method === "turn/interrupt" && params && "session" in params
      ? { method, interruptSession: params.session }
      : method === "goal/control" || method === "team/activity" || method === "team/mode" || method === "turn/preview" || method === "session/search"
        ? { method, lookup: request }
        : { method };
    this.control.push({ id, pending });
    return id;
  }

  /** `client.rs:768-787`'s shared write half: the id is minted and the line handed to the
   * writer BEFORE `nextId` advances, so a throwing `writer.write` leaves the counter -- and the
   * caller's bookkeeping, since it never runs -- untouched. */
  private writeRequest<T extends RequestBody>(request: T): { id: RequestId; method: string } {
    const id: RequestId = this.nextId;
    const message = { jsonrpc: "2.0" as const, id, ...request };
    this.writer.write(JSON.stringify(message, bigIntAsNumber));
    this.nextId += 1n;
    return { id, method: request.method };
  }

  /** `client.rs:807-841`'s `route`: the main slot is matched first, then the control list,
   * before falling through to `Stray` -- the ordering that lets a control answer resolve while
   * `turn/submit` still occupies the main slot (Global Constraint 7). */
  route(frame: RoutableFrame): Routed {
    if (frame.type === "notification") {
      return { type: "notification", value: frame.value };
    }
    const response = frame.value;

    if (response.id !== null && this.pending !== null && this.pending.id === response.id) {
      const { pending } = this.pending;
      this.pending = null;
      return { type: "reply", pending, outcome: outcomeOf(response) };
    }

    if (response.id !== null) {
      const index = this.control.findIndex((entry) => entry.id === response.id);
      if (index !== -1) {
        const removed = this.control[index];
        this.control.splice(index, 1);
        if (removed) {
          return { type: "reply", pending: removed.pending, outcome: outcomeOf(response) };
        }
      }
    }

    return { type: "stray", response };
  }
}

/** `JSON.stringify` has no native `bigint` support (it throws `TypeError: Do not know how to
 * serialize a BigInt`) -- the wire's `id` field is a bare JSON integer, not a quoted string, so
 * a minted `bigint` id has to be lowered back to a `number` at the exact moment of
 * serialization. Safe for every id this client ever mints: `nextId` is a small sequential
 * counter (see `wire/codec.ts`'s `normalizeId`, which documents the same bound on the decode
 * side). */
function bigIntAsNumber(_key: string, value: unknown): unknown {
  return typeof value === "bigint" ? Number(value) : value;
}

function outcomeOf(response: JsonRpcResponse): Outcome {
  if ("result" in response) {
    return { ok: true, value: response.result };
  }
  return { ok: false, error: response.error };
}
