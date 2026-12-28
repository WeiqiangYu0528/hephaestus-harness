// One `WebSocket` per tab, owned by exactly this module (Global Constraint 17, spec §4.1) --
// the only place `new WebSocket(` may appear (`scripts/check_boundaries.py`'s
// `FORBIDDEN_OUTSIDE_RUNTIME`). `ConnectionRuntime` performs the handshake and the version gate
// (spec §4.2) over a `Slot` (`runtime/slot.ts`), the direct port of `crates/tui/src/client.rs`.
//
// The handshake is a blocking round trip in the Rust source (`client.rs:843-897`, run before
// any thread exists) -- there is no blocking read in a browser, so this is the async
// equivalent: `initialize` is sent the instant the socket opens (nothing else can call `send`
// first: `ConnectionRuntime`'s constructor is the only code that has a reference to the `Slot`
// before the caller gets one back, and JS's single-threaded event loop means no other task can
// run in between), and `handshake` is a `Promise` that settles on the first classified frame.
import { decodeFrame } from "../wire/codec";
import type { Capabilities } from "../wire/generated/Capabilities";
import type { RequestId } from "../wire/generated/RequestId";
import type { RpcError } from "../wire/generated/RpcError";
import { PROTOCOL_VERSION } from "../wire/generated/kinds";
import type { Pending, RequestBody, Routed } from "./slot";
import { Slot } from "./slot";

/** `client.rs:96-106`'s `Connected`, unchanged: everything the `initialize` reply carries that
 * outlives the handshake, in camelCase (this module's one departure from the wire's own
 * snake_case, kept consistent with every other TS-side field in this codebase). All four facts
 * are carried -- capabilities AND the three version/identity numbers -- because the status
 * surface reports the SERVER's numbers, not this build's own constants (the TUI plan gap
 * `client.rs`'s doc comment records, not repeated here). */
export interface Connected {
  readonly capabilities: Capabilities;
  readonly protocolVersion: number;
  readonly schemaVersion: number;
  readonly serverVersion: string;
  readonly workspace: string | null;
  readonly suggestedCheck?: string;
  /** The daemon's own report of the web bundle build-id it would serve (maintainer ruling
   * 2026-08-30, replacing the retired first-observed-`server_version` heuristic) --
   * `runtime/supervisor.ts`'s `checkBuildId` is the one place this is compared against
   * `import.meta.env.VITE_BUILD_ID`. `null` when the daemon was never told one (a bare test
   * server, or an embedded bundle this checkout has none of, Global Constraint 13) -- treated
   * as "no check possible," never as a mismatch. */
  readonly buildId: string | null;
}

/** The version gate's three typed, terminal states (Global Constraint 6), plus the success
 * case. No retry is ever scheduled for the three failure variants -- `ConnectionRuntime` closes
 * the socket the moment one of them is reached (`settleHandshake` below), and nothing in this
 * module schedules a reconnect (that ladder is Task 9's, deliberately out of this task's scope;
 * the seam is `ConnectionRuntime.handshake` and `onClose`, both typed events a supervisor can
 * consume later). */
export type HandshakeOutcome =
  | { readonly type: "connected"; readonly connected: Connected }
  /** `found`/`expected` swap meaning depending on `source` -- the two construction sites below
   * (`handleHandshakeFrame`) disagree, because they read two different reporters. `source:
   * "server"` (the error path, `versionMismatchFromError`) carries `ErrorData::VersionMismatch`
   * verbatim off the wire: the SERVER wrote it, from ITS OWN point of view, so `found` is what
   * the server found in the request -- this build's declared version -- and `expected` is what
   * the server itself expects. `source: "client"` (the success path, a few lines below) is
   * this module's OWN comparison of a successful reply's `protocol_version` against
   * `PROTOCOL_VERSION`, so `found` is what this build found in the reply -- the server's
   * version -- and `expected` is this build's own constant. A renderer (`runtime/supervisor.ts`)
   * MUST branch on `source` before printing either number as "this build" or "the server" --
   * treating the two sources as if they shared one convention prints them swapped for
   * whichever source does not match the assumption (a real, once-shipped bug, fixed
   * 2026-09-03). */
  | { readonly type: "version_mismatch"; readonly source: "server" | "client"; readonly found: number; readonly expected: number }
  | { readonly type: "rejected"; readonly error: RpcError }
  | { readonly type: "malformed"; readonly detail: string }
  /** Task 9's own fix for a real gap this module shipped with: before this variant existed, a
   * socket close arriving before ANY frame did (the wire shape a fenced/auth-refused connection
   * actually produces -- `crates/gateway/src/lib.rs`'s `handshake` writes a `403` and drops the
   * TCP stream before ever calling `ws::upgrade`, so the browser's `WebSocket` never fires
   * `onopen` at all) left `handshake` pending FOREVER: `settleHandshake` was only ever called
   * from `handleLine`, which a closed-with-no-frame socket never reaches. `openedBeforeClose`
   * is `runtime/supervisor.ts`'s one piece of evidence for telling "refused before the WS layer
   * ever admitted us" (auth/fence-shaped, `false`) apart from "admitted, then dropped"
   * (transport-shaped, `true`) -- see that module's own doc for why this is a HONEST heuristic,
   * not a certain classification: the WebSocket API gives JavaScript no visibility into the
   * HTTP status code a rejected upgrade actually received, by design (every browser hides it),
   * so `false` here can equally mean "wrong secret" or "no daemon listening at all". */
  | { readonly type: "closed"; readonly openedBeforeClose: boolean; readonly code: number; readonly reason: string };

/** The minimal surface `ConnectionRuntime` needs from a socket -- deliberately NOT the real DOM
 * `WebSocket` type (whose `onmessage`/`onclose` carry full `MessageEvent`/`CloseEvent` objects
 * with a dozen fields this module never reads), so a test's fake socket is a five-line object
 * literal, no jsdom involved (Global Constraint 13). `openSocket` below is the one adapter
 * between this and a real `WebSocket`. */
export interface Socket {
  send(data: string): void;
  close(): void;
  onopen: (() => void) | null;
  onmessage: ((event: { readonly data: string }) => void) | null;
  onclose: ((event: { readonly code: number; readonly reason: string }) => void) | null;
  onerror: (() => void) | null;
}

/** Derives the socket URL from `document.location` alone (Global Constraint 1): `ws:`/`wss:`
 * mirroring `http:`/`https:`, same host (host header carries the port already), path `/rpc`. */
export function socketUrl(loc: { readonly protocol: string; readonly host: string }): string {
  const scheme = loc.protocol === "https:" ? "wss:" : "ws:";
  return `${scheme}//${loc.host}/rpc`;
}

/** The two requested subprotocols (gateway-crate.md §5.3): `hephaestus.v1` always, and
 * `hephaestus.auth.<64 hex>` carrying the secret `secret.ts` read from `location.hash`. */
export function subprotocols(secret: string): string[] {
  return ["hephaestus.v1", `hephaestus.auth.${secret}`];
}

/** The ONE place `new WebSocket(` appears in this codebase. Adapts the real DOM `WebSocket` to
 * the narrow `Socket` interface above -- everything else in this module, and everything under
 * test, only ever sees `Socket`. */
export function openSocket(url: string, protocols: string[]): Socket {
  const raw = new WebSocket(url, protocols);
  const socket: Socket = {
    send: (data) => raw.send(data),
    close: () => raw.close(),
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  raw.onopen = () => socket.onopen?.();
  raw.onmessage = (event) => socket.onmessage?.({ data: String(event.data) });
  raw.onclose = (event) => socket.onclose?.({ code: event.code, reason: event.reason });
  raw.onerror = () => socket.onerror?.();
  return socket;
}

/** `ErrorData::VersionMismatch`'s shape, matched structurally (no generated standalone type
 * covers just this variant): a version-kind error naming the protocol specifically is what
 * turns an ordinary `Rejected` into the more specific `VersionMismatch` (server-side,
 * `crates/server/src/dispatch.rs`'s `initialize_at_seam`: an `initialize` whose declared
 * `protocol_version` disagrees with the server's own answers `-32002` with exactly this data,
 * and never sends `Initialized` at all). */
function versionMismatchFromError(error: RpcError): { found: number; expected: number } | undefined {
  const data = error.data;
  if (data && data.kind === "version_mismatch" && data.which === "protocol") {
    return { found: data.found, expected: data.expected };
  }
  return undefined;
}

/** Everything `ConnectionRuntime` reports about post-handshake traffic. One callback set,
 * supplied once at construction -- there is exactly one subscriber (the store, Task 7), so this
 * is simpler than a general pub/sub and cannot leak a second one by accident (Global
 * Constraint 17: components never construct a second runtime). */
export interface ConnectionCallbacks {
  /** Fires the instant the raw socket opens, before `initialize` is written -- optional because
   * `connection.test.ts` (Task 6) predates this hook and its `fakeCallbacks()` fixture does not
   * supply one. `runtime/supervisor.ts` is the one real consumer: it is what lets the
   * supervisor distinguish its own "connecting" phase (no TCP/WS admission yet) from
   * "handshaking" (admitted, `initialize` in flight) without polling. */
  onOpen?(): void;
  onRouted(routed: Routed): void;
  onBadFrame(raw: string, detail: string): void;
  onClose(code: number, reason: string): void;
}

/** A human client identifier for `initialize`'s `client` field, e.g.
 * `"hephaestus-web/<build-id>"` -- `client.rs:856`'s `format!("hephaestus-tui/{}", ...)`,
 * ported. The build id is `main.tsx`'s `import.meta.env.VITE_BUILD_ID` (Task 1); passed in
 * rather than read here so this module stays free of any Vite-specific global. */
export function clientIdentity(buildId: string): string {
  return `hephaestus-web/${buildId}`;
}

export class ConnectionRuntime {
  private readonly socket: Socket;
  private readonly slot: Slot;
  private readonly callbacks: ConnectionCallbacks;
  private handshakeSettled = false;
  private resolveHandshake!: (outcome: HandshakeOutcome) => void;
  readonly handshake: Promise<HandshakeOutcome>;
  /** Whether the raw socket ever reached `onopen` -- `HandshakeOutcome`'s `closed` variant's
   * `openedBeforeClose` field, tracked here because it is this class's `socket.onopen`/
   * `socket.onclose` wiring that observes both events in the first place. */
  private socketOpened = false;
  /** Set the instant `close()` is called -- a hardening fix (2026-09-03) for a gap this class
   * shipped with: a browser `WebSocket` does not guarantee `onmessage` stops firing the moment
   * `.close()` is called on it (a frame already in flight over the network can still be
   * delivered while the closing handshake completes). `tests/e2e/reconnect.spec.ts` flow 8 --
   * offline, then online, against a `keep-polling` daemon that never stops streaming --
   * reproduces exactly the shape this closes: the OLD connection is told to close
   * (`Supervisor.goOffline`) the instant the tab reports itself offline, but Playwright's
   * `context.setOffline(true)` also blocks the close frame itself from ever reaching the
   * server, so the browser-side socket can still be sitting on already-buffered inbound data
   * when `context.setOffline(false)` lets the network resume -- right as a brand NEW connection
   * (Global Constraint 17: one transport at a time) takes over and goes live. Every caller in
   * this codebase reaches this class only through `ConnectAttempt.close()`
   * (`Supervisor.goOffline`/`dispose`), but nothing downstream of `callbacks.onRouted` carries a
   * staleness check of its own the way `runtime/supervisor.ts`'s own `this.current !== attempt`
   * guards `onOpen`/`onClose`/the handshake promise -- `main.tsx`'s wiring dispatches an
   * `onRouted` frame straight to the store no matter which `ConnectionRuntime` it came from. A
   * late frame on an already-closed runtime therefore used to reach the reducer as if it were
   * live traffic on the CURRENT connection -- the observed failure mode in the flow 8 run this
   * fixes (a stray server error rendered in the transcript, immediately followed by the new,
   * genuinely-live connection dropping and re-entering backoff for no reason of its own).
   * `handleLine` below is the one gate all post-open traffic passes through, so checking this
   * flag there is sufficient -- `close()` itself does not need to touch `socket.onmessage`/
   * `onclose` directly. */
  private closed = false;

  constructor(socket: Socket, callbacks: ConnectionCallbacks, buildId: string) {
    this.socket = socket;
    this.callbacks = callbacks;
    this.slot = new Slot({ write: (line) => socket.send(line) });
    this.handshake = new Promise<HandshakeOutcome>((resolve) => {
      this.resolveHandshake = resolve;
    });

    socket.onopen = () => {
      this.socketOpened = true;
      this.callbacks.onOpen?.();
      // The first and only frame on the wire until its answer arrives (server-crate.md §5.2) --
      // nothing else has a reference to `this.slot` yet, so nothing else can send first.
      this.slot.send({
        method: "initialize",
        params: { protocol_version: PROTOCOL_VERSION, client: clientIdentity(buildId) },
      });
    };
    socket.onmessage = (event) => {
      this.handleLine(event.data);
    };
    socket.onclose = (event) => {
      // A close arriving before ANY frame did (a fenced/auth-refused connection's own shape --
      // see `HandshakeOutcome`'s `closed` variant doc) would otherwise leave `handshake` pending
      // forever: `handleLine` is the only other caller of `settleHandshake`, and a socket that
      // never delivered a message never reaches it.
      if (!this.handshakeSettled) {
        this.settleHandshake({
          type: "closed",
          openedBeforeClose: this.socketOpened,
          code: event.code,
          reason: event.reason,
        });
      }
      this.callbacks.onClose(event.code, event.reason);
    };
  }

  /** The request currently occupying the slot, if any -- for a status line and for a caller's
   * own queue-or-refuse decision (Global Constraint 7). */
  inFlight(): Pending | null {
    return this.slot.inFlight();
  }

  controlInFlight(): number {
    return this.slot.controlInFlight();
  }

  send(request: RequestBody): RequestId {
    return this.slot.send(request);
  }

  sendControl(request: RequestBody): RequestId {
    return this.slot.sendControl(request);
  }

  close(): void {
    this.closed = true;
    this.socket.close();
  }

  private handleLine(raw: string): void {
    // The `closed` guard (see its own doc comment on the field): once this instance has been
    // told to close, no further frame -- pre- or post-handshake -- is processed at all, even if
    // the underlying socket still delivers one. This is the ONE choke point every inbound frame
    // passes through, so gating here covers `handleHandshakeFrame`'s path too, not just
    // `callbacks.onRouted`'s (the specific path the reconnect regression actually reached).
    if (this.closed) {
      return;
    }
    const decoded = decodeFrame(raw);
    if (decoded.type === "bad_frame") {
      if (!this.handshakeSettled) {
        this.settleHandshake({
          type: "malformed",
          detail: `bad frame before the initialize answer: ${decoded.detail}`,
        });
        return;
      }
      this.callbacks.onBadFrame(decoded.raw, decoded.detail);
      return;
    }

    const routed = this.slot.route(decoded);
    if (!this.handshakeSettled) {
      this.handleHandshakeFrame(routed);
      return;
    }
    this.callbacks.onRouted(routed);
  }

  /** `client.rs:853-897`'s `handshake`, ported: ANY reply other than `Response::Initialized`,
   * a notification arriving first, or a stray id, is a terminal, typed non-success outcome --
   * never a throw (Global Constraint 6). */
  private handleHandshakeFrame(routed: Routed): void {
    if (routed.type === "notification") {
      this.settleHandshake({
        type: "malformed",
        detail: "a notification arrived before the initialize response",
      });
      return;
    }
    if (routed.type === "stray") {
      // `String`, not `JSON.stringify` -- a stray `id` may be a `bigint` (`RequestId`'s
      // numeric arm), which `JSON.stringify` cannot serialize at all. This is a human-readable
      // detail string, not wire JSON.
      this.settleHandshake({
        type: "malformed",
        detail: `a response with a stray id arrived instead of the initialize answer: ${String(routed.response.id)}`,
      });
      return;
    }

    if (!routed.outcome.ok) {
      const mismatch = versionMismatchFromError(routed.outcome.error);
      if (mismatch) {
        this.settleHandshake({
          type: "version_mismatch",
          source: "server",
          found: mismatch.found,
          expected: mismatch.expected,
        });
      } else {
        this.settleHandshake({ type: "rejected", error: routed.outcome.error });
      }
      return;
    }

    const response = routed.outcome.value;
    if (response.type !== "initialized") {
      this.settleHandshake({
        type: "malformed",
        detail: `unexpected response variant to initialize: ${response.type}`,
      });
      return;
    }
    // Task 9's own fix for a real gap: the ONLY version check this module had before was on
    // the ERROR path (`versionMismatchFromError`, above) -- a SUCCESSFUL `Initialized` reply's
    // own `protocol_version` field was accepted unconditionally, with nothing comparing it
    // against this build's `PROTOCOL_VERSION`. `crates/gateway/examples/scripted_daemon.rs`'s
    // `--protocol-version N` flag exists precisely to exercise this: it changes only what
    // `initialize` REPORTS (`Server::set_reported_protocol_version`), not the gate that decides
    // whether the exchange succeeds at all -- so a mismatch reachable through THIS flag can only
    // ever be caught here, never on the error path. Global Constraint 6 makes no exception for
    // "the request was otherwise accepted": a mismatch is a typed, terminal state either way.
    if (response.protocol_version !== PROTOCOL_VERSION) {
      this.settleHandshake({
        type: "version_mismatch",
        source: "client",
        found: response.protocol_version,
        expected: PROTOCOL_VERSION,
      });
      return;
    }
    this.settleHandshake({
      type: "connected",
      connected: {
        capabilities: response.capabilities,
        protocolVersion: response.protocol_version,
        schemaVersion: response.schema_version,
        serverVersion: response.server_version,
        workspace: response.workspace,
        ...(typeof response.suggested_check === "string" ? { suggestedCheck: response.suggested_check } : {}),
        buildId: response.build_id,
      },
    });
  }

  /** Settles the handshake promise exactly once. Every non-`connected` outcome closes the
   * socket -- Global Constraint 6's "no retry": a blocked gate schedules nothing, and this
   * module owns no timer at all (that is Task 9's ladder, deliberately absent here). */
  private settleHandshake(outcome: HandshakeOutcome): void {
    if (this.handshakeSettled) {
      return;
    }
    this.handshakeSettled = true;
    this.resolveHandshake(outcome);
    if (outcome.type !== "connected") {
      this.socket.close();
    }
  }
}
