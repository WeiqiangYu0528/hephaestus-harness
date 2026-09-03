import { describe, expect, it, vi } from "vitest";

import type { Routed } from "./slot";
import { PROTOCOL_VERSION } from "../wire/generated/kinds";
import type { ConnectionCallbacks, Socket } from "./connection";
import { ConnectionRuntime, socketUrl, subprotocols } from "./connection";

function fakeSocket(): { socket: Socket; sent: string[] } {
  const sent: string[] = [];
  const socket: Socket = {
    send: (data) => sent.push(data),
    close: () => {},
    onopen: null,
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  return { socket, sent };
}

function fakeCallbacks(): {
  onRouted: ReturnType<typeof vi.fn<(routed: Routed) => void>>;
  onBadFrame: ReturnType<typeof vi.fn<(raw: string, detail: string) => void>>;
  onClose: ReturnType<typeof vi.fn<(code: number, reason: string) => void>>;
} & ConnectionCallbacks {
  return {
    onRouted: vi.fn<(routed: Routed) => void>(),
    onBadFrame: vi.fn<(raw: string, detail: string) => void>(),
    onClose: vi.fn<(code: number, reason: string) => void>(),
  };
}

function oneLine(sent: string[]): Record<string, unknown> {
  expect(sent).toHaveLength(1);
  const [line] = sent;
  if (!line) {
    throw new Error("expected exactly one sent line");
  }
  return JSON.parse(line) as Record<string, unknown>;
}

function deliver(socket: Socket, payload: unknown): void {
  socket.onmessage?.({ data: JSON.stringify(payload) });
}

describe("ConnectionRuntime handshake", () => {
  it("writes nothing before the socket opens, then sends `initialize` alone, carrying kinds.ts's PROTOCOL_VERSION", () => {
    const { socket, sent } = fakeSocket();
    new ConnectionRuntime(socket, fakeCallbacks(), "test-build");

    expect(sent).toHaveLength(0); // nothing written before `initialize`

    socket.onopen?.();

    const message = oneLine(sent);
    expect(message.method).toBe("initialize");
    const params = message.params as Record<string, unknown>;
    expect(params.protocol_version).toBe(PROTOCOL_VERSION); // from kinds.ts, not a literal
    expect(params.client).toBe("hephaestus-web/test-build");
  });

  // Task 9's own regression test for a real gap this module shipped with: a SUCCESSFUL
  // `Initialized` reply's own `protocol_version` field was never compared against
  // `PROTOCOL_VERSION` -- only the error path was. `--protocol-version N`
  // (`crates/gateway/examples/scripted_daemon.rs`) changes only what a real daemon REPORTS,
  // not its gate, so this exact case (success envelope, mismatched claimed version) is real and
  // reachable, and `tests/e2e/connection.spec.ts`'s flow 10 is what first caught it missing.
  it("a SUCCESSFUL reply whose own protocol_version differs still yields VersionMismatch, never Connected", async () => {
    const { socket } = fakeSocket();
    const closeSpy = vi.spyOn(socket, "close");
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, {
      jsonrpc: "2.0",
      id: 1,
      result: {
        type: "initialized",
        protocol_version: PROTOCOL_VERSION + 1,
        server_version: "9.9.9",
        schema_version: 1,
        capabilities: { served: [], not_yet_served: [] },
        workspace: null,
      },
    });

    const outcome = await runtime.handshake;
    expect(outcome).toEqual({
      type: "version_mismatch",
      source: "client",
      found: PROTOCOL_VERSION + 1,
      expected: PROTOCOL_VERSION,
    });
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });

  it("a reply reporting a different protocol_version yields VersionMismatch, schedules nothing, and closes the socket exactly once", async () => {
    const { socket } = fakeSocket();
    const closeSpy = vi.spyOn(socket, "close");
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, {
      jsonrpc: "2.0",
      id: 1,
      error: {
        code: -32002,
        message: "version mismatch",
        data: { kind: "version_mismatch", which: "protocol", found: 3, expected: PROTOCOL_VERSION },
      },
    });

    const outcome = await runtime.handshake;
    expect(outcome).toEqual({ type: "version_mismatch", source: "server", found: 3, expected: PROTOCOL_VERSION });
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });

  it("an error reply with no version-mismatch data yields Rejected, carrying the RpcError", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, { jsonrpc: "2.0", id: 1, error: { code: -32000, message: "boom", data: null } });

    const outcome = await runtime.handshake;
    expect(outcome.type).toBe("rejected");
    if (outcome.type !== "rejected") {
      throw new Error("expected rejected");
    }
    expect(outcome.error.message).toBe("boom");
  });

  it("a structurally valid but unexpected reply variant yields Malformed, never a throw", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    expect(() => deliver(socket, { jsonrpc: "2.0", id: 1, result: { type: "sessions", sessions: [] } })).not.toThrow();

    const outcome = await runtime.handshake;
    expect(outcome.type).toBe("malformed");
  });

  it("a notification arriving before the initialize reply yields Malformed", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, {
      jsonrpc: "2.0",
      method: "approval/resolved",
      params: { approval: 0, session: "s1" },
    });

    const outcome = await runtime.handshake;
    expect(outcome.type).toBe("malformed");
  });

  it("a reply with a stray id yields Malformed instead of the initialize answer", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, { jsonrpc: "2.0", id: 99, result: { type: "unsubscribed", session: "s1" } });

    const outcome = await runtime.handshake;
    expect(outcome.type).toBe("malformed");
  });

  it("Connected carries all five facts from the Initialized reply, by set-equality against the canned reply", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    const capabilities = { served: ["sessions", "append"], not_yet_served: ["compaction"] };
    deliver(socket, {
      jsonrpc: "2.0",
      id: 1,
      result: {
        type: "initialized",
        protocol_version: PROTOCOL_VERSION,
        server_version: "9.9.9",
        schema_version: 42,
        capabilities,
        workspace: "/some/project",
        build_id: "daemon-build-42",
      },
    });

    const outcome = await runtime.handshake;
    expect(outcome).toEqual({
      type: "connected",
      connected: {
        capabilities,
        protocolVersion: PROTOCOL_VERSION,
        schemaVersion: 42,
        serverVersion: "9.9.9",
        workspace: "/some/project",
        buildId: "daemon-build-42",
      },
    });
  });

  it("Connected's buildId is null when the daemon reports none (a bare test server with no bundle)", async () => {
    const { socket } = fakeSocket();
    const runtime = new ConnectionRuntime(socket, fakeCallbacks(), "test-build");
    socket.onopen?.();

    deliver(socket, {
      jsonrpc: "2.0",
      id: 1,
      result: {
        type: "initialized",
        protocol_version: PROTOCOL_VERSION,
        server_version: "9.9.9",
        schema_version: 1,
        capabilities: { served: [], not_yet_served: [] },
        workspace: null,
        build_id: null,
      },
    });

    const outcome = await runtime.handshake;
    expect(outcome.type).toBe("connected");
    if (outcome.type !== "connected") {
      throw new Error("expected connected");
    }
    expect(outcome.connected.buildId).toBeNull();
  });
});

describe("ConnectionRuntime post-handshake traffic", () => {
  async function connected(): Promise<{ socket: Socket; callbacks: ReturnType<typeof fakeCallbacks>; runtime: ConnectionRuntime }> {
    const { socket } = fakeSocket();
    const callbacks = fakeCallbacks();
    const runtime = new ConnectionRuntime(socket, callbacks, "test-build");
    socket.onopen?.();
    deliver(socket, {
      jsonrpc: "2.0",
      id: 1,
      result: {
        type: "initialized",
        protocol_version: PROTOCOL_VERSION,
        server_version: "9.9.9",
        schema_version: 1,
        capabilities: { served: [], not_yet_served: [] },
        workspace: null,
        build_id: "test-build-id",
      },
    });
    await runtime.handshake;
    return { socket, callbacks, runtime };
  }

  it("dispatches a well-formed notification to onRouted", async () => {
    const { socket, callbacks } = await connected();
    deliver(socket, {
      jsonrpc: "2.0",
      method: "approval/resolved",
      params: { approval: 0, session: "s1" },
    });
    expect(callbacks.onRouted).toHaveBeenCalledTimes(1);
    const routed = callbacks.onRouted.mock.calls[0]?.[0];
    expect(routed?.type).toBe("notification");
  });

  it("dispatches a bad frame to onBadFrame, never dropping it silently", async () => {
    const { socket, callbacks } = await connected();
    socket.onmessage?.({ data: "{not json" });
    expect(callbacks.onBadFrame).toHaveBeenCalledTimes(1);
    expect(callbacks.onBadFrame.mock.calls[0]?.[0]).toBe("{not json");
  });

  it("forwards a socket close to onClose", async () => {
    const { socket, callbacks } = await connected();
    socket.onclose?.({ code: 1006, reason: "abnormal" });
    expect(callbacks.onClose).toHaveBeenCalledWith(1006, "abnormal");
  });

  // A regression fix (2026-09-03, `tests/e2e/reconnect.spec.ts` flow 8): a browser `WebSocket`
  // may still deliver an already-in-flight frame after `.close()` is called on it -- `close`'s
  // own doc comment has the full account of why a reconnect (offline, then online) reproduces
  // this. Nothing downstream of `onRouted` carries a staleness check of its own (unlike
  // `runtime/supervisor.ts`'s guards on `onOpen`/`onClose`), so this class itself has to be the
  // one place a late frame on an already-closed instance goes nowhere.
  it("close() suppresses every later frame -- a notification delivered after close() never reaches onRouted", async () => {
    const { socket, callbacks, runtime } = await connected();
    runtime.close();
    deliver(socket, {
      jsonrpc: "2.0",
      method: "approval/resolved",
      params: { approval: 0, session: "s1" },
    });
    expect(callbacks.onRouted).not.toHaveBeenCalled();
  });

  it("close() suppresses a bad frame delivered after it too -- never reaches onBadFrame", async () => {
    const { socket, callbacks, runtime } = await connected();
    runtime.close();
    socket.onmessage?.({ data: "{not json" });
    expect(callbacks.onBadFrame).not.toHaveBeenCalled();
  });

  it("close() still closes the underlying socket exactly once", async () => {
    const { socket, runtime } = await connected();
    const closeSpy = vi.spyOn(socket, "close");
    runtime.close();
    expect(closeSpy).toHaveBeenCalledTimes(1);
  });
});

describe("socketUrl / subprotocols", () => {
  it("mirrors http/https into ws/wss on the same host, path /rpc", () => {
    expect(socketUrl({ protocol: "http:", host: "localhost:5173" })).toBe("ws://localhost:5173/rpc");
    expect(socketUrl({ protocol: "https:", host: "example.com" })).toBe("wss://example.com/rpc");
  });

  it("requests hephaestus.v1 plus hephaestus.auth.<secret>", () => {
    expect(subprotocols("a".repeat(64))).toEqual(["hephaestus.v1", `hephaestus.auth.${"a".repeat(64)}`]);
  });
});
