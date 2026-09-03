// The reconnect supervisor (web-client-plan.md Task 9, spec §4.4's eight rules R1-R8). Owns
// EVERY reconnect decision -- `runtime/connection.ts` performs one handshake and reports its
// outcome; this module decides whether, when, and how hard to try again. Global Constraint 17:
// one supervisor per tab, constructed once at the composition root (`main.tsx`) -- nothing here
// is a second retry path layered on top of `ConnectionRuntime`'s own; `ConnectionRuntime` still
// owns none of the scheduling.
//
// Six internal phases (this module's own vocabulary, spec §4.4's "States" line):
// `connecting -> handshaking -> live -> backoff -> connecting ...`, plus `offline` and
// `blocked`. The UI's vocabulary (`runtime/reducer.ts`'s `ConnectionStatus`) is DELIBERATELY
// SMALLER (spec §8.3, §8.4) -- `connecting`/`handshaking` both read as the UI's `connecting`,
// `live` reads as `connected`, `backoff` reads as `reconnecting`, and `blocked` reads as
// `cannot_connect`. `statusFor` below is the one place that projection happens; nothing in
// `runtime/reducer.ts` changed to accommodate it (Constraint 26 -- that file is outside this
// task's list, and its existing five-case vocabulary already had a slot for each of this
// module's six phases).
import { assertNever } from "../wire/assertNever";
import {
  LIVE_RESET_MS,
  RECONNECT_LADDER_MS,
  REQUEST_DEADLINE_EXEMPT_METHODS,
  REQUEST_DEADLINE_MS,
} from "../constants";
import type { Connected, HandshakeOutcome } from "./connection";
import type { ConnectionStatus } from "./reducer";

/** Everything this module reaches for time through -- the ONE seam that makes every test in
 * `supervisor.test.ts` run with zero real waiting (Constraint 23's "no sleeps" extended to
 * layer 1's own suite, spec §10.1). `realClock` below is the one production implementation. */
export interface Clock {
  now(): number;
  setTimeout(callback: () => void, ms: number): number;
  clearTimeout(handle: number): void;
}

/** The real browser clock. The only call site in this module that reaches for the global
 * `setTimeout`/`clearTimeout` directly (Constraint 14: a retry timer may appear only under
 * `runtime/`, and `Supervisor` itself takes a `Clock` as data rather than ever calling these
 * globals inline, so this factory is the one place `check_boundaries.py`'s
 * `FORBIDDEN_OUTSIDE_RUNTIME` scan actually needs to see them). */
export function realClock(): Clock {
  return {
    now: () => Date.now(),
    setTimeout: (callback, ms) => window.setTimeout(callback, ms) as unknown as number,
    clearTimeout: (handle) => window.clearTimeout(handle),
  };
}

/** One connection attempt's observable surface -- deliberately narrower than
 * `ConnectionRuntime` itself (no `send`/`sendControl`/`inFlight`: this module schedules
 * connections, it does not carry ordinary traffic). `main.tsx` is the one production adapter
 * from a real `ConnectionRuntime` to this shape; `supervisor.test.ts` hands in a five-line fake,
 * no `WebSocket` and no DOM involved (mirroring `connection.ts`'s own `Socket` seam). */
export interface ConnectAttempt {
  /** Settles exactly once, mirroring `ConnectionRuntime.handshake`. */
  readonly handshake: Promise<HandshakeOutcome>;
  /** Set by `Supervisor`, read by the attempt: fires the instant the transport opens, before
   * the handshake settles (the `connecting -> handshaking` transition). */
  onOpen: (() => void) | null;
  /** Set by `Supervisor`, read by the attempt: fires if the transport closes, at ANY phase.
   * `Supervisor` itself is what decides whether a given close is meaningful (see `attemptConnect`'s
   * own doc on why a pre-live close is ignored here) -- this field is not otherwise filtered. */
  onClose: ((code: number, reason: string) => void) | null;
  /** Tears the attempt down without waiting for anything -- called both when a NEWER attempt
   * supersedes this one and from `Supervisor.dispose`. */
  close(): void;
}

export type WakeupKind = "online" | "visible" | "manual";

export interface SupervisorDeps {
  readonly clock: Clock;
  /** `Math.random` in production, stubbed in tests to prove full jitter (R2): stubbed to `0`
   * must yield no delay at all, stubbed to `1` must yield the full, unjittered ladder step. */
  readonly random: () => number;
  /** `() => navigator.onLine` in production. */
  readonly isOnline: () => boolean;
  /** Opens a brand new attempt. Called by `Supervisor` itself, never by anything else --
   * Global Constraint 17's "one transport at a time" reduced to a single call site. */
  readonly connect: () => ConnectAttempt;
  /** The one place a `ConnectionStatus` reaches the store -- `main.tsx` wires this straight to
   * `store.dispatch({ type: "connection_status", status })`. */
  readonly onStatus: (status: ConnectionStatus) => void;
  /** A request-deadline expiry notice (R7's "Deliberately not built" section) -- optional
   * because no test in this batch requires a specific rendering surface for it yet (no
   * transcript/notice list exists before a later task); `main.tsx` logs it. */
  readonly onNotice?: (message: string) => void;
  /** This bundle's own compiled build-id (`import.meta.env.VITE_BUILD_ID`, `main.tsx`'s own
   * `buildId` constant) -- passed in rather than read here so this module stays free of any
   * Vite-specific global, the same reasoning `runtime/connection.ts`'s `clientIdentity` doc
   * already states for the identical value. The one thing `checkBuildId` compares every
   * `Connected.buildId` against (maintainer ruling 2026-08-30). */
  readonly ownBuildId: string;
  /** The non-fatal build-id check (spec §4.2, maintainer ruling 2026-08-30): fires when a
   * connection's `Connected.buildId` differs from `ownBuildId` above. See `checkBuildId`'s own
   * doc for exactly what is being compared and why -- replaces the retired
   * first-observed-`server_version` heuristic this callback used to carry a `firstObserved`
   * argument for. */
  readonly onBuildStampMismatch?: (found: string) => void;
  /** Task 10/11's own small necessary addition: fires once per successful handshake, carrying
   * the full `Connected` payload -- `onStatus`'s own `ConnectionStatus` is deliberately smaller
   * (spec §8.3) and has no room for `capabilities`/`workspace`, but `runtime/entry.ts`'s entry
   * sequence needs both. `main.tsx` wires this to `store.dispatch({ type: "connected", connected })`.
   * Optional so every existing caller/test of this module (Tasks 8-9) that never supplies it
   * keeps compiling unchanged -- this is a strict widening, not a breaking change. */
  readonly onConnected?: (connected: Connected) => void;
}

type Phase =
  | { readonly kind: "connecting" }
  | { readonly kind: "handshaking" }
  | { readonly kind: "live" }
  | { readonly kind: "backoff"; readonly retryAt: number }
  | { readonly kind: "offline" }
  | { readonly kind: "blocked"; readonly reason: string };

/** R2's ladder, clamped: `RECONNECT_LADDER_MS[min(attempt-1, length-1)]`, `attempt` counting
 * from 1. `attempt <= 0` clamps to the first step -- defensive only, `Supervisor` never calls
 * this with a non-positive attempt in practice. */
function ladderDelayMs(attempt: number): number {
  const lastIndex = RECONNECT_LADDER_MS.length - 1;
  const index = Math.min(Math.max(attempt - 1, 0), lastIndex);
  const value = RECONNECT_LADDER_MS[index];
  if (value === undefined) {
    // Unreachable given `RECONNECT_LADDER_MS`'s own four-element literal, but
    // `noUncheckedIndexedAccess` (Constraint 21) requires the check regardless.
    throw new Error("RECONNECT_LADDER_MS must not be empty");
  }
  return value;
}

/** The reconnect supervisor: one instance per tab, owning the ladder, the jitter, the 30s
 * live-reset, the three wakeups, and the non-fatal build-stamp / Q5 schema checks. Every
 * public method is safe to call from any phase -- callers never need to check "is it safe to
 * call `wake` right now" themselves (Constraint 10: honesty over convenience extended to this
 * module's own API surface). */
export class Supervisor {
  private readonly deps: SupervisorDeps;
  private phase: Phase = { kind: "connecting" };
  private attempt = 0;
  private current: ConnectAttempt | null = null;
  private backoffTimer: number | null = null;
  private liveResetTimer: number | null = null;
  private disposed = false;
  /** The `schema_version` this tab first connected to, for Q5's ruling (spec §13 Q5, confirmed
   * 2026-08-30). `null` until the first successful handshake. */
  private firstSchemaVersion: number | null = null;

  constructor(deps: SupervisorDeps) {
    this.deps = deps;
  }

  /** The current phase's name, for tests and for anything that wants to log it. Not part of
   * `ConnectionStatus` -- `statusFor` is the UI-facing projection; this is the raw internal
   * state spec §4.4's own "States" line names. */
  phaseKind(): Phase["kind"] {
    return this.phase.kind;
  }

  /** How many consecutive backoff cycles have run since the ladder was last reset -- `0`
   * outside `backoff`, matching `runtime/reducer.ts`'s own `attemptsOf` convention (Constraint
   * 10: no fabricated number anywhere else in the surface either). */
  attemptCount(): number {
    return this.phase.kind === "backoff" ? this.attempt : 0;
  }

  /** Starts the very first connection attempt. Idempotent is NOT guaranteed -- `main.tsx` calls
   * this exactly once, at startup, after confirming a secret exists (Global Constraint 1: no
   * socket opens with no secret, and this module never reads `location`/`secret.ts` itself). */
  start(): void {
    this.attemptConnect();
  }

  /** The explicit user Retry click (R6's third wakeup) -- `runtime/effects.ts`'s
   * `EffectContext.reconnect` is wired to this by `main.tsx`. */
  retryNow(): void {
    this.wake("manual");
  }

  /** R6: any of the three wakeups reconnects a PARKED supervisor immediately, short-circuiting
   * an outstanding backoff timer. R8: only `"visible"` and `"manual"` -- the two
   * application-active wakeups -- reset the ladder; `"online"` (network-level) does not. A
   * wakeup arriving while already `connecting`/`handshaking`/`live` is a no-op: there is
   * nothing parked to wake. */
  wake(kind: WakeupKind): void {
    if (this.disposed) {
      return;
    }
    if (this.phase.kind === "connecting" || this.phase.kind === "handshaking" || this.phase.kind === "live") {
      return;
    }
    this.clearBackoffTimer();
    if (kind !== "online") {
      this.attempt = 0;
    }
    this.attemptConnect();
  }

  /** R5: the browser reports itself offline. Releases the socket, schedules NO timer, and
   * leaves `attempt` untouched -- offline is never counted as a failed attempt. Public because
   * `runtime/wakeups.ts` (outside this class) is what observes the real `offline` event and
   * calls this. */
  goOffline(): void {
    if (this.disposed) {
      return;
    }
    this.clearBackoffTimer();
    this.clearLiveResetTimer();
    this.current?.close();
    this.current = null;
    this.setPhase({ kind: "offline" });
  }

  /** Tears everything down: the live timer, the backoff timer, and the current attempt (if
   * any). No further callback fires after this. */
  dispose(): void {
    this.disposed = true;
    this.clearBackoffTimer();
    this.clearLiveResetTimer();
    this.current?.close();
    this.current = null;
  }

  /** The 30s ordinary-request deadline (spec §4.4's "Deliberately not built" section):
   * `method` in `REQUEST_DEADLINE_EXEMPT_METHODS` (`turn/submit`, an unbounded turn) gets no
   * timer at all. Every other method gets one; on expiry, `deps.onNotice` fires and NOTHING
   * else happens -- R7: a healthy transport is never torn down for this. The caller is
   * responsible for calling the returned `clear()` the moment the real request settles. */
  startRequestDeadline(method: string): { clear(): void } {
    if (REQUEST_DEADLINE_EXEMPT_METHODS.includes(method)) {
      return { clear: () => {} };
    }
    const handle = this.deps.clock.setTimeout(() => {
      this.deps.onNotice?.(
        `\`${method}\` has not answered in ${REQUEST_DEADLINE_MS / 1000}s (spec §4.4's request deadline)`,
      );
    }, REQUEST_DEADLINE_MS);
    return { clear: () => this.deps.clock.clearTimeout(handle) };
  }

  // -------------------------------------------------------------------------------------
  // internals
  // -------------------------------------------------------------------------------------

  private attemptConnect(): void {
    if (this.disposed) {
      return;
    }
    if (!this.deps.isOnline()) {
      this.goOffline();
      return;
    }
    this.setPhase({ kind: "connecting" });
    const attempt = this.deps.connect();
    this.current = attempt;

    attempt.onOpen = () => {
      if (this.current !== attempt) {
        return; // superseded -- a stale attempt's late callback.
      }
      this.setPhase({ kind: "handshaking" });
    };

    // A close arriving while this attempt is still pre-`live` is ALREADY handled by the
    // `handshake` promise settling (`HandshakeOutcome`'s own `closed` variant) -- that promise
    // always settles synchronously-before-this-callback-fires-as-a-microtask, per
    // `connection.ts`'s own ordering (`settleHandshake` before `callbacks.onClose`), so by the
    // time any interested code runs, the outcome branch below has already decided. Filtering on
    // `phase.kind === "live"` here is what stops this handler from double-scheduling a second
    // backoff for the very same event.
    attempt.onClose = (code, reason) => {
      if (this.current !== attempt) {
        return;
      }
      if (this.phase.kind !== "live") {
        return;
      }
      this.current = null;
      this.enterBackoff(`connection closed (${code}) ${reason || "no reason given"}`);
    };

    void attempt.handshake.then((outcome) => {
      if (this.current !== attempt) {
        return; // superseded or disposed.
      }
      if (outcome.type !== "connected") {
        // A `connected` outcome keeps `this.current` pointing at this SAME attempt -- it is
        // now the live transport, and `attempt.onClose`'s own guard (`phase.kind === "live"`)
        // needs `this.current === attempt` to still hold for a later transport drop to be
        // attributed correctly, and `goOffline`/`dispose` need it to still hold so they can
        // close the live socket. Every other outcome is terminal for this attempt, so it is
        // cleared here, before deciding what happens next.
        this.current = null;
      }
      this.handleHandshakeOutcome(outcome);
    });
  }

  private handleHandshakeOutcome(outcome: HandshakeOutcome): void {
    switch (outcome.type) {
      case "connected":
        this.handleConnected(outcome.connected);
        return;
      case "version_mismatch": {
        // Global Constraint 6: fail closed, no N-1 window, no retry ever scheduled.
        //
        // `found`/`expected` swap meaning by `source` (`connection.ts`'s `HandshakeOutcome` doc,
        // on the `version_mismatch` variant, has the full rationale) -- a real bug, fixed
        // 2026-09-03: this used to print `expected` as "this build" and `found` as "the server"
        // unconditionally, which is only correct for `source: "client"`. For `source: "server"`
        // (`ErrorData::VersionMismatch`, written by the SERVER from its own point of view) it is
        // backwards: `found` is what the server found in our request -- this build's version --
        // and `expected` is what the server itself expects.
        const [thisBuild, theServer] =
          outcome.source === "server" ? [outcome.found, outcome.expected] : [outcome.expected, outcome.found];
        this.enterBlocked(`protocol version mismatch: this build speaks ${thisBuild}, the server speaks ${theServer}`);
        return;
      }
      case "rejected":
        // A well-formed JSON-RPC error answering `initialize` itself -- a definitive,
        // structured rejection (R4's "auth rejection" category), never a transport ambiguity.
        this.enterBlocked(outcome.error.message);
        return;
      case "malformed":
        // Protocol confusion, not a definitive rejection -- R1: retry forever rather than give
        // up with no positive reason to believe retrying is futile.
        this.enterBackoff(`malformed handshake: ${outcome.detail}`);
        return;
      case "closed":
        this.handleClosedBeforeHandshake(outcome.openedBeforeClose, outcome.code, outcome.reason);
        return;
      default:
        assertNever(outcome);
    }
  }

  /** `openedBeforeClose === false` is this client's one honest signal that the WebSocket layer
   * never admitted the connection at all -- exactly the shape a wrong secret or a fenced
   * Host/Origin produces (`crates/gateway/src/lib.rs`'s `handshake`: `write_403` then drop,
   * before `ws::upgrade` ever runs, so the browser's `WebSocket` never fires `onopen`). This is
   * a HEURISTIC, not certain knowledge: the WebSocket API gives JavaScript no visibility into
   * the HTTP status a rejected upgrade received (every browser hides it by design), so the same
   * shape also covers "no daemon is listening at this address yet." R4 wins the tie for THIS
   * batch's own required flow (Task 8 flow 2: a bad secret must read `blocked`/`cannot_connect`
   * with `data-attempts` frozen at zero) -- flagged here for Task 16 (the transport-loss flow,
   * out of this task's scope) to confirm or refine when a real "daemon restarted mid-session"
   * scenario is exercised against this exact branch. */
  private handleClosedBeforeHandshake(openedBeforeClose: boolean, code: number, reason: string): void {
    if (openedBeforeClose) {
      // The WS layer already admitted us (fence + auth passed) -- whatever closed it next is a
      // genuine transport failure, not an auth/fence refusal. R1: retry forever.
      this.enterBackoff(`connection closed (${code}) ${reason || "no reason given"}`);
      return;
    }
    this.enterBlocked(
      "the connection was refused before completing the WebSocket handshake — this can mean the " +
        "URL's secret is wrong, or no daemon is listening yet at this address",
    );
  }

  private handleConnected(connected: Connected): void {
    // Q5 (spec §13 Q5, CONFIRMED -- maintainer ruling 2026-08-30): a `schema_version` change
    // across a RECONNECT (never the tab's first connection -- `firstSchemaVersion === null`
    // guards that) is treated fatal-and-reload, the same fail-closed stance Global Constraint 6
    // takes for a `protocol_version` mismatch. Implemented as an honest terminal notice (never
    // an automatic silent `location.reload()`), mirroring how `version_mismatch` itself is
    // rendered -- a tab holding a rendered projection of a vocabulary the server no longer
    // speaks is worse than asking the human to reload. The shipped shape (terminal blocked +
    // reload prompt, never auto-reload) is confirmed as-is; the spec text lands in a later batch.
    if (this.firstSchemaVersion !== null && connected.schemaVersion !== this.firstSchemaVersion) {
      this.enterBlocked(
        `the server's event schema changed across a reconnect (was ${this.firstSchemaVersion}, now ` +
          `${connected.schemaVersion}) — reload this page (spec §13 Q5)`,
      );
      return;
    }
    this.firstSchemaVersion = connected.schemaVersion;
    this.checkBuildId(connected.buildId);
    this.deps.onConnected?.(connected);
    this.enterLive();
  }

  /** Spec §4.2's non-fatal build-id check, replacing the retired first-observed-`server_version`
   * heuristic (maintainer ruling 2026-08-30, after peer research: openclaw's own
   * `hello.server.buildId` is the lone live-handshake precedent for a daemon reporting its
   * bundle's build-id directly, rather than a client inferring staleness from its own
   * connection history). What is compared: THIS bundle's own compiled
   * `import.meta.env.VITE_BUILD_ID` (`deps.ownBuildId`) against `Connected.buildId`, the
   * daemon's own report of the bundle it would serve -- unlike the retired heuristic, this
   * needs no "first connection" special case, because both sides are meaningful from the very
   * first handshake, not just a later reconnect. `connectedBuildId === null` means this daemon
   * was never told a bundle's build-id at all (a bare test server, or an embedded bundle this
   * checkout has none of, Global Constraint 13) -- honestly "no check possible," not a silent
   * pass dressed up as agreement, so it fires nothing rather than comparing against a
   * fabricated value. */
  private checkBuildId(connectedBuildId: string | null): void {
    if (connectedBuildId === null) {
      return;
    }
    if (connectedBuildId !== this.deps.ownBuildId) {
      this.deps.onBuildStampMismatch?.(connectedBuildId);
    }
  }

  private enterLive(): void {
    this.setPhase({ kind: "live" });
    this.clearLiveResetTimer();
    // R3: 30s live resets the ladder. If the connection drops before this fires, `enterBackoff`
    // (via `clearLiveResetTimer`, called from `attemptConnect`'s close handler path indirectly
    // through `enterBackoff` itself) cancels it -- a flap faster than this window must NOT reset
    // the ladder (R3's own stated rationale).
    this.liveResetTimer = this.deps.clock.setTimeout(() => {
      this.liveResetTimer = null;
      this.attempt = 0;
    }, LIVE_RESET_MS);
  }

  private enterBackoff(detail: string): void {
    this.clearLiveResetTimer();
    this.attempt += 1;
    const baseDelay = ladderDelayMs(this.attempt);
    // R2: FULL jitter -- `random() * delay`, never a fixed fudge factor. Stubbing `random` to
    // `0` must produce no delay at all; stubbing it to `1` must produce the full, unjittered
    // step (`supervisor.test.ts`'s own proof).
    const delay = baseDelay * this.deps.random();
    const retryAt = this.deps.clock.now() + delay;
    this.setPhase({ kind: "backoff", retryAt });
    this.backoffTimer = this.deps.clock.setTimeout(() => {
      this.backoffTimer = null;
      this.attemptConnect();
    }, delay);
    void detail; // carried for a future notice surface (no transcript exists yet, Constraint 26).
  }

  private enterBlocked(reason: string): void {
    // R4: consumes no attempt (never incremented here, unlike `enterBackoff`) and schedules no
    // timer (no `setTimeout` call anywhere in this branch) -- `wake` is the only way out.
    this.clearLiveResetTimer();
    this.setPhase({ kind: "blocked", reason });
  }

  private clearBackoffTimer(): void {
    if (this.backoffTimer !== null) {
      this.deps.clock.clearTimeout(this.backoffTimer);
      this.backoffTimer = null;
    }
  }

  private clearLiveResetTimer(): void {
    if (this.liveResetTimer !== null) {
      this.deps.clock.clearTimeout(this.liveResetTimer);
      this.liveResetTimer = null;
    }
  }

  private setPhase(phase: Phase): void {
    this.phase = phase;
    this.deps.onStatus(this.statusFor(phase));
  }

  /** The one place a supervisor phase becomes a `ConnectionStatus` -- spec §8.3/§8.4's
   * "deliberately smaller" UI vocabulary, projected from this module's own six-phase state
   * machine. See this file's header doc for the full mapping. */
  private statusFor(phase: Phase): ConnectionStatus {
    switch (phase.kind) {
      case "connecting":
      case "handshaking":
        return { type: "connecting" };
      case "live":
        return { type: "connected" };
      case "backoff": {
        const retryInSeconds = Math.max(0, Math.round((phase.retryAt - this.deps.clock.now()) / 1000));
        return { type: "reconnecting", attempt: this.attempt, retryInSeconds };
      }
      case "offline":
        return { type: "offline" };
      case "blocked":
        return { type: "cannot_connect", reason: phase.reason };
      default:
        return assertNever(phase);
    }
  }
}
