import { describe, expect, it, vi } from "vitest";

import { performEffect } from "./effects";
import type { EffectContext } from "./effects";

function context(overrides: Partial<EffectContext> = {}): EffectContext {
  return { reconnect: vi.fn(), sendRequest: vi.fn(), sendControl: vi.fn(), fetchBlob: vi.fn(), downloadText: vi.fn(), ...overrides };
}

describe("performEffect", () => {
  it("calls context.reconnect() for a `reconnect` effect", () => {
    const reconnect = vi.fn();
    performEffect({ type: "reconnect" }, context({ reconnect }));
    expect(reconnect).toHaveBeenCalledTimes(1);
  });

  it("calls context.sendRequest(body) for a `send_request` effect", () => {
    const sendRequest = vi.fn();
    const body = { method: "models/list" as const, params: {} };
    performEffect({ type: "send_request", body }, context({ sendRequest }));
    expect(sendRequest).toHaveBeenCalledWith(body);
  });

  it("calls context.sendControl(body) for a `send_control` effect, Task 13/14's own addition", () => {
    const sendControl = vi.fn();
    const body = { method: "turn/interrupt" as const, params: { session: "s1" as never } };
    performEffect({ type: "send_control", body }, context({ sendControl }));
    expect(sendControl).toHaveBeenCalledWith(body);
  });

  it("calls context.fetchBlob(hash) for a `fetch_blob` effect (gui.md §8 item 7, batch G2)", () => {
    const fetchBlob = vi.fn();
    performEffect({ type: "fetch_blob", hash: "abc123" as never }, context({ fetchBlob }));
    expect(fetchBlob).toHaveBeenCalledWith("abc123");
  });

  it("calls context.downloadText(filename, mimeType, text) for a `download_text` effect (observability.md §4.7, observability-plan.md Task 5)", () => {
    const downloadText = vi.fn();
    performEffect(
      { type: "download_text", filename: "session-log.jsonl", mimeType: "application/x-ndjson", text: '{"seq":0}\n' },
      context({ downloadText }),
    );
    expect(downloadText).toHaveBeenCalledWith("session-log.jsonl", "application/x-ndjson", '{"seq":0}\n');
  });
});
