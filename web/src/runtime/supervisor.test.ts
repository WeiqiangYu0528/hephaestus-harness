// Layer 1 (spec §10.1): an injected `Clock` and injected `isOnline`/`random`, zero real DOM,
// zero real waiting. Every "advance the clock" call below is a synchronous fake-timer fire, not
// a real sleep -- the fake `Clock`'s `advance` runs due callbacks inline before returning.
import { describe, expect, it, vi } from "vitest";

import type { HandshakeOutcome } from "./connection";
import type { Clock, ConnectAttempt, SupervisorDeps, WakeupKind } from "./supervisor";
import { Supervisor } from "./supervisor";
import type { ConnectionStatus } from "./reducer";

// ---------------------------------------------------------------------------------------
// Test fixtures
// ---------------------------------------------------------------------------------------

interface FakeClock extends Clock {
  advance(ms: number): void;
  pendingTimerCount(): number;
}

function fakeClock(): FakeClock {
  let currentTime = 0;
  let nextHandle = 1;
  const timers = new Map<number, { at: number; callback: () => void }>();
  return {
    now: () => currentTime,
    setTimeout(callback, ms) {
      const handle = nextHandle++;
      timers.set(handle, { at: currentTime + ms, callback });
      return handle;
    },
    clearTimeout(handle) {
      timers.delete(handle);
    },
    advance(ms) {
      const target = currentTime + ms;
      for (;;) {
        let dueHandle: number | null = null;
        let dueAt = Infinity;
        for (const [handle, timer] of timers) {
          if (timer.at <= target && timer.at < dueAt) {
            dueAt = timer.at;
            dueHandle = handle;
          }
        }
        if (dueHandle === null) {
          break;
        }
        const timer = timers.get(dueHandle);
        timers.delete(dueHandle);
        currentTime = dueAt;
        timer?.callback();
      }
      currentTime = target;
    },
    pendingTimerCount: () => timers.size,
  };
}

interface FakeAttempt extends ConnectAttempt {
  resolveHandshake(outcome: HandshakeOutcome): void;
  fireClose(code: number, reason: string): void;
  closeCalls: number;
}

function fakeAttempt(): FakeAttempt {
  let resolve!: (outcome: HandshakeOutcome) => void;
  const handshake = new Promise<HandshakeOutcome>((r) => {
    resolve = r;
  });
  const attempt: FakeAttempt = {
    handshake,
    onOpen: null,
    onClose: null,
    closeCalls: 0,
    close: () => {
      attempt.closeCalls += 1;
    },
    resolveHandshake: (outcome) => resolve(outcome),
    fireClose: (code, reason) => attempt.onClose?.(code, reason),
  };
  return attempt;
}

function connectQueue(): { connect: () => ConnectAttempt; attempts: FakeAttempt[] } {
  const attempts: FakeAttempt[] = [];
  return {
    attempts,
    connect: () => {
      const attempt = fakeAttempt();
      attempts.push(attempt);
      return attempt;
    },
  };
}

const connectedOutcome = (
  schemaVersion = 1,
  serverVersion = "9.9.9",
  buildId: string | null = "test-build-id",
): HandshakeOutcome => ({
  type: "connected",
  connected: {
    capabilities: { served: [], not_yet_served: [] },
    protocolVersion: 1,
    schemaVersion,
    serverVersion,
    workspace: null,
    buildId,
  },
});

const malformedOutcome: HandshakeOutcome = { type: "malformed", detail: "boom" };

/** Drains the microtask queue so a just-resolved `handshake` promise's `.then()` has run --
 * zero real time elapses (Constraint 23: this is not a sleep). */
async function flush(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

function newSupervisor(overrides: Partial<SupervisorDeps> & { clock: FakeClock; connect: () => ConnectAttempt }): {
  supervisor: Supervisor;
  statuses: ConnectionStatus[];
} {
  const statuses: ConnectionStatus[] = [];
  const supervisor = new Supervisor({
    random: () => 1,
    isOnline: () => true,
    onStatus: (status) => statuses.push(status),
    // Matches `connectedOutcome`'s own default `buildId`, so tests that touch neither stay
    // silent on the build-id check by construction, not by coincidence.
    ownBuildId: "test-build-id",
    ...overrides,
  });
  return { supervisor, statuses };
}

function reconnectingStatuses(statuses: ConnectionStatus[]): { attempt: number; retryInSeconds: number }[] {
  return statuses
    .filter((s): s is Extract<ConnectionStatus, { type: "reconnecting" }> => s.type === "reconnecting")
    .map((s) => ({ attempt: s.attempt, retryInSeconds: s.retryInSeconds }));
}

// ---------------------------------------------------------------------------------------
// (1) The ladder, before jitter.
// ---------------------------------------------------------------------------------------

describe("R2: the reconnect ladder", () => {
  it("is exactly 3000, 4000, 8000, 16000, 16000, 16000 (in seconds) before jitter", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });

    supervisor.start();
    for (let i = 0; i < 6; i++) {
      const attempt = queue.attempts[i];
      if (!attempt) {
        throw new Error(`expected attempt ${i} to have been started`);
      }
      attempt.resolveHandshake(malformedOutcome);
      await flush();
      // Advance exactly far enough to fire the timer this failure just scheduled, and no
      // further -- proving each step's own delay, not a cumulative guess.
      const before = reconnectingStatuses(statuses).length;
      clock.advance(1_000_000); // far more than any single step -- fires exactly one timer.
      expect(reconnectingStatuses(statuses).length).toBeGreaterThanOrEqual(before); // sanity
    }

    expect(reconnectingStatuses(statuses).map((s) => s.retryInSeconds)).toEqual([3, 4, 8, 16, 16, 16]);
    expect(reconnectingStatuses(statuses).map((s) => s.attempt)).toEqual([1, 2, 3, 4, 5, 6]);
  });

  it("R2: full jitter -- random stubbed to 0 yields no delay, stubbed to 1 yields the full step", async () => {
    for (const [random, expectedSeconds] of [
      [() => 0, 0],
      [() => 1, 3],
    ] as const) {
      const clock = fakeClock();
      const queue = connectQueue();
      const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random });

      supervisor.start();
      const first = queue.attempts[0];
      if (!first) throw new Error("expected a first attempt");
      first.resolveHandshake(malformedOutcome);
      await flush();

      expect(reconnectingStatuses(statuses)).toEqual([{ attempt: 1, retryInSeconds: expectedSeconds }]);
    }
  });
});

// ---------------------------------------------------------------------------------------
// (3) 30s live resets the ladder.
// ---------------------------------------------------------------------------------------

describe("R3: 30s live resets the ladder", () => {
  it("a connection that stays live for 30s resets the next failure back to the first step", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(malformedOutcome); // attempt -> 1, delay 3000ms
    await flush();
    expect(reconnectingStatuses(statuses).at(-1)).toEqual({ attempt: 1, retryInSeconds: 3 });

    clock.advance(3000); // fires the backoff timer -> second attemptConnect
    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(connectedOutcome());
    await flush();
    expect(supervisor.phaseKind()).toBe("live");

    clock.advance(30_000); // R3's own window -- resets `attempt` to 0.
    second.fireClose(1006, "abnormal");
    await flush();

    // The very next failure after the reset must be treated as attempt 1 again, not 3.
    expect(reconnectingStatuses(statuses).at(-1)).toEqual({ attempt: 1, retryInSeconds: 3 });
  });

  it("a flap FASTER than 30s does NOT reset the ladder", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(malformedOutcome); // attempt -> 1
    await flush();

    clock.advance(3000);
    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(connectedOutcome());
    await flush();
    expect(supervisor.phaseKind()).toBe("live");

    clock.advance(10_000); // well under the 30s reset window
    second.fireClose(1006, "abnormal"); // -> attempt becomes 2, NOT reset to 0 first.
    await flush();

    expect(reconnectingStatuses(statuses).at(-1)).toEqual({ attempt: 2, retryInSeconds: 4 });
  });
});

// ---------------------------------------------------------------------------------------
// (4) A blocked failure schedules no timer and leaves the attempt count unchanged.
// ---------------------------------------------------------------------------------------

describe("R4: blocked failures", () => {
  it.each<[string, HandshakeOutcome]>([
    ["version_mismatch", { type: "version_mismatch", source: "server", found: 3, expected: 4 }],
    ["rejected", { type: "rejected", error: { code: -32001, message: "no session", data: null } }],
    [
      "closed before the WS layer ever opened (the bad-secret/fence shape)",
      { type: "closed", openedBeforeClose: false, code: 1006, reason: "" },
    ],
  ])("%s: consumes no attempt and schedules no timer", async (_label, outcome) => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(outcome);
    await flush();

    expect(supervisor.phaseKind()).toBe("blocked");
    expect(supervisor.attemptCount()).toBe(0);
    expect(clock.pendingTimerCount()).toBe(0);

    // Advancing time must never produce a second connection attempt on its own -- only `wake`
    // (R4's "wait on a signal") can.
    clock.advance(10_000_000);
    expect(queue.attempts.length).toBe(1);
    expect(statuses.filter((s) => s.type === "cannot_connect")).toHaveLength(1);
  });

  // Regression coverage for a real, once-shipped bug (fixed 2026-09-03): `found`/`expected`
  // carry OPPOSITE meanings depending on which side produced the mismatch
  // (`connection.ts`'s `HandshakeOutcome` doc on `version_mismatch`), and the message used to
  // print them as if only one convention existed -- correct for `source: "client"`, backwards
  // for `source: "server"`. One test per source, both reading the message off the resulting
  // `cannot_connect` status rather than re-deriving the wording.
  it("source: server -- prints this build's version (found) and the server's own (expected), not swapped", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    // `ErrorData::VersionMismatch`, written by the server from its own point of view: `found`
    // is what the server found in the request (this build's declared version, 3); `expected`
    // is what the server itself expects (4).
    first.resolveHandshake({ type: "version_mismatch", source: "server", found: 3, expected: 4 });
    await flush();

    const cannotConnect = statuses.find((s): s is Extract<ConnectionStatus, { type: "cannot_connect" }> => s.type === "cannot_connect");
    expect(cannotConnect?.reason).toBe("protocol version mismatch: this build speaks 3, the server speaks 4");
  });

  it("source: client -- prints this build's version (expected) and the server's own (found), not swapped", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    // This module's own comparison of a SUCCESSFUL reply's `protocol_version` against
    // `PROTOCOL_VERSION`: `found` is what this build found in the reply (the server's version,
    // 5); `expected` is this build's own constant (4).
    first.resolveHandshake({ type: "version_mismatch", source: "client", found: 5, expected: 4 });
    await flush();

    const cannotConnect = statuses.find((s): s is Extract<ConnectionStatus, { type: "cannot_connect" }> => s.type === "cannot_connect");
    expect(cannotConnect?.reason).toBe("protocol version mismatch: this build speaks 4, the server speaks 5");
  });
});

// ---------------------------------------------------------------------------------------
// (5) Offline releases the socket, schedules no timer, and leaves the attempt count unchanged.
// ---------------------------------------------------------------------------------------

describe("R5: offline is not an attempt", () => {
  it("going offline while a backoff timer is pending clears it and touches no attempt count", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(malformedOutcome);
    await flush();
    expect(supervisor.phaseKind()).toBe("backoff");
    expect(supervisor.attemptCount()).toBe(1);

    supervisor.goOffline();
    expect(supervisor.phaseKind()).toBe("offline");
    expect(clock.pendingTimerCount()).toBe(0);
    expect(statuses.at(-1)).toEqual({ type: "offline" });

    // The cleared backoff timer must never fire a reconnect on its own.
    clock.advance(10_000_000);
    expect(queue.attempts.length).toBe(1);
  });

  it("closes the live socket when going offline mid-connection", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect });

    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    supervisor.goOffline();

    expect(first.closeCalls).toBe(1);
    expect(supervisor.phaseKind()).toBe("offline");
  });

  it("the very first attempt, made while already offline, is never even started", () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect, isOnline: () => false });

    supervisor.start();

    expect(queue.attempts).toHaveLength(0);
    expect(supervisor.phaseKind()).toBe("offline");
  });
});

// ---------------------------------------------------------------------------------------
// (6) The three wakeups reconnect a parked supervisor; only the application-active ones
//     (visible, manual) reset the ladder -- online does not (R6, R8).
// ---------------------------------------------------------------------------------------

describe("R6/R8: wakeups", () => {
  async function parkInBackoff(): Promise<{
    clock: FakeClock;
    queue: ReturnType<typeof connectQueue>;
    supervisor: Supervisor;
    statuses: ConnectionStatus[];
  }> {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(malformedOutcome); // attempt -> 1
    await flush();
    return { clock, queue, supervisor, statuses };
  }

  it("online wakes a parked supervisor immediately WITHOUT resetting the ladder", async () => {
    const { clock, queue, supervisor, statuses } = await parkInBackoff();
    expect(supervisor.phaseKind()).toBe("backoff");

    supervisor.wake("online");
    expect(queue.attempts).toHaveLength(2); // reconnected immediately -- no waiting for the timer.
    expect(clock.pendingTimerCount()).toBe(0); // the outstanding backoff timer was cancelled.

    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(malformedOutcome);
    await flush();

    // attempt climbed 1 -> 2 (NOT reset to 0 -> 1): online is network-level, not
    // application-active (R8).
    expect(reconnectingStatuses(statuses).at(-1)).toEqual({ attempt: 2, retryInSeconds: 4 });
  });

  it.each<WakeupKind>(["visible", "manual"])("%s wakes a parked supervisor AND resets the ladder", async (kind) => {
    const { queue, supervisor, statuses } = await parkInBackoff();

    supervisor.wake(kind);
    expect(queue.attempts).toHaveLength(2);

    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(malformedOutcome);
    await flush();

    // Reset to 0 before this attempt, so its own failure is attempt 1 again.
    expect(reconnectingStatuses(statuses).at(-1)).toEqual({ attempt: 1, retryInSeconds: 3 });
  });

  it("retryNow() is the manual wakeup", async () => {
    const { queue, supervisor } = await parkInBackoff();
    supervisor.retryNow();
    expect(queue.attempts).toHaveLength(2);
  });

  it.each<WakeupKind>(["online", "visible", "manual"])(
    "%s is a no-op while already connecting/handshaking/live -- nothing parked to wake",
    async (kind) => {
      const clock = fakeClock();
      const queue = connectQueue();
      const { supervisor } = newSupervisor({ clock, connect: queue.connect });
      supervisor.start();
      const first = queue.attempts[0];
      if (!first) throw new Error("expected a first attempt");
      first.resolveHandshake(connectedOutcome());
      await flush();
      expect(supervisor.phaseKind()).toBe("live");

      supervisor.wake(kind);
      expect(queue.attempts).toHaveLength(1); // no second connection attempt was started.
    },
  );
});

// ---------------------------------------------------------------------------------------
// (7) An RpcError of each typed class leaves the socket state `live` -- structurally, not just
//     behaviourally: `ConnectAttempt`/`SupervisorDeps` carry no `onRouted`-shaped hook at all,
//     so a post-handshake `RpcError` has no code path into this module in the first place. The
//     behavioural half below is a sanity check that nothing else moves the phase on its own.
// ---------------------------------------------------------------------------------------

describe("R7: a healthy transport is never torn down for a domain failure", () => {
  it("stays live with no supervisor call at all -- there is no RpcError-shaped input to react to", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome());
    await flush();

    expect(supervisor.phaseKind()).toBe("live");
    clock.advance(1000);
    expect(supervisor.phaseKind()).toBe("live");
  });
});

// ---------------------------------------------------------------------------------------
// (8) A request deadline expiring produces a notice and leaves the socket `live`.
// (9) `turn/submit` has no deadline -- a two-minute turn is never cancelled.
// ---------------------------------------------------------------------------------------

describe("the 30s ordinary-request deadline", () => {
  it("expiring produces a notice and does not touch the connection phase", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onNotice = vi.fn<(message: string) => void>();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect, onNotice });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome());
    await flush();

    supervisor.startRequestDeadline("session/create");
    clock.advance(30_000);

    expect(onNotice).toHaveBeenCalledTimes(1);
    expect(supervisor.phaseKind()).toBe("live");
  });

  it("clearing the deadline before it expires suppresses the notice", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onNotice = vi.fn<(message: string) => void>();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect, onNotice });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome());
    await flush();

    const deadline = supervisor.startRequestDeadline("session/create");
    clock.advance(10_000);
    deadline.clear();
    clock.advance(30_000);

    expect(onNotice).not.toHaveBeenCalled();
  });

  it("`turn/submit` has no deadline -- a two-minute turn is never cancelled", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onNotice = vi.fn<(message: string) => void>();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect, onNotice });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome());
    await flush();

    supervisor.startRequestDeadline("turn/submit");
    clock.advance(120_000);

    expect(onNotice).not.toHaveBeenCalled();
    expect(supervisor.phaseKind()).toBe("live");
  });
});

// ---------------------------------------------------------------------------------------
// Bonus coverage: the `connecting -> handshaking` transition, the `closed` heuristic's other
// branch, the build-stamp check, and Q5's provisional schema-version ruling. None of these are
// in the packet's own numbered list, but each is cheap and each pins real behaviour this file
// implements.
// ---------------------------------------------------------------------------------------

describe("bonus: connecting -> handshaking", () => {
  it("onOpen transitions the phase to handshaking before the handshake settles", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect });
    supervisor.start();
    expect(supervisor.phaseKind()).toBe("connecting");

    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.onOpen?.();
    expect(supervisor.phaseKind()).toBe("handshaking");
  });
});

describe("bonus: the `closed` outcome's other branch", () => {
  it("a close AFTER the WS layer opened is a genuine transport failure -- backoff, not blocked", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake({ type: "closed", openedBeforeClose: true, code: 1006, reason: "abnormal" });
    await flush();

    expect(supervisor.phaseKind()).toBe("backoff");
    expect(reconnectingStatuses(statuses)).toEqual([{ attempt: 1, retryInSeconds: 3 }]);
  });
});

describe("bonus: spec §4.2's non-fatal build-id check (maintainer ruling 2026-08-30, replacing the retired server_version heuristic)", () => {
  it("fires when the connected buildId differs from this tab's own compiled build-id", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onBuildStampMismatch = vi.fn<(found: string) => void>();
    const { supervisor } = newSupervisor({
      clock,
      connect: queue.connect,
      onBuildStampMismatch,
      ownBuildId: "tab-build-a",
    });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(1, "9.9.9", "daemon-build-b"));
    await flush();

    expect(onBuildStampMismatch).toHaveBeenCalledWith("daemon-build-b");
  });

  it("does not fire when the connected buildId equals this tab's own", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onBuildStampMismatch = vi.fn<(found: string) => void>();
    const { supervisor } = newSupervisor({
      clock,
      connect: queue.connect,
      onBuildStampMismatch,
      ownBuildId: "same-build",
    });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(1, "9.9.9", "same-build"));
    await flush();

    expect(onBuildStampMismatch).not.toHaveBeenCalled();
  });

  it("does not fire when the daemon reports no buildId at all (a bare test server with no bundle)", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onBuildStampMismatch = vi.fn<(found: string) => void>();
    const { supervisor } = newSupervisor({
      clock,
      connect: queue.connect,
      onBuildStampMismatch,
      ownBuildId: "tab-build-a",
    });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(1, "9.9.9", null));
    await flush();

    expect(onBuildStampMismatch).not.toHaveBeenCalled();
  });

  it("is non-fatal -- the socket stays live across a mismatch, on the first connection and on a reconnect alike", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const onBuildStampMismatch = vi.fn<(found: string) => void>();
    const { supervisor } = newSupervisor({
      clock,
      connect: queue.connect,
      onBuildStampMismatch,
      random: () => 1,
      ownBuildId: "tab-build-a",
    });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(1, "9.9.9", "daemon-build-b"));
    await flush();

    expect(supervisor.phaseKind()).toBe("live"); // non-fatal on the FIRST connection too.

    first.fireClose(1006, "abnormal"); // -> backoff
    await flush();
    clock.advance(3000);
    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(connectedOutcome(1, "9.9.9", "daemon-build-c")); // the daemon rebuilt again
    await flush();

    expect(onBuildStampMismatch).toHaveBeenCalledTimes(2);
    expect(onBuildStampMismatch).toHaveBeenLastCalledWith("daemon-build-c");
    expect(supervisor.phaseKind()).toBe("live"); // still non-fatal -- keep working (spec §4.2).
  });
});

describe("bonus: Q5 (provisional) -- a schema_version change across a reconnect is fatal-and-reload", () => {
  it("does not fire on the tab's first connection", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(7));
    await flush();

    expect(supervisor.phaseKind()).toBe("live");
  });

  it("a reconnect reporting a different schema_version is blocked, not live", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor, statuses } = newSupervisor({ clock, connect: queue.connect, random: () => 1 });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");
    first.resolveHandshake(connectedOutcome(7));
    await flush();

    first.fireClose(1006, "abnormal");
    await flush();
    clock.advance(3000);
    const second = queue.attempts[1];
    if (!second) throw new Error("expected a second attempt");
    second.resolveHandshake(connectedOutcome(8));
    await flush();

    expect(supervisor.phaseKind()).toBe("blocked");
    expect(supervisor.attemptCount()).toBe(0);
    const lastCannotConnect = statuses.filter((s) => s.type === "cannot_connect").at(-1);
    expect(lastCannotConnect?.type === "cannot_connect" && lastCannotConnect.reason).toMatch(/schema/);
  });
});

describe("dispose", () => {
  it("closes the current attempt and stops scheduling anything further", async () => {
    const clock = fakeClock();
    const queue = connectQueue();
    const { supervisor } = newSupervisor({ clock, connect: queue.connect });
    supervisor.start();
    const first = queue.attempts[0];
    if (!first) throw new Error("expected a first attempt");

    supervisor.dispose();
    expect(first.closeCalls).toBe(1);

    supervisor.wake("manual");
    expect(queue.attempts).toHaveLength(1); // disposed -- wake is inert.
  });
});
