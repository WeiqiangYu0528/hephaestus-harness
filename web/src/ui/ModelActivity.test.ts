import { describe, expect, it } from "vitest";

import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import { activityLabel, providerForRequest } from "./ModelActivity";

function profile(base_url: string, name = "local"): ModelProfileView {
  return { base_url, name, model_tag: "qwen", dialect: "openai", efforts: [], default_effort: null };
}

describe("request provider", () => {
  it.each(["127.0.0.1", "localhost", "[::1]"])("recognizes Ollama on %s using the selected profile", (host) => {
    const profiles = [profile("https://example.org", "remote"), profile(`http://${host}:11434/v1`)];
    expect(providerForRequest(profiles, "local", "qwen")).toBe("Ollama");
    expect(providerForRequest(profiles, "remote", "qwen")).toBe("example.org");
  });

  it("only displays the origin host for other compatible endpoints", () => {
    const profiles = [profile("https://user:password@localhost.example.org:11434/private?token=abc")];
    expect(providerForRequest(profiles, "local", "qwen")).toBe("localhost.example.org:11434");
    expect(providerForRequest([profile("https://api.openai.com")], "local", "qwen")).toBe("OpenAI");
  });

  it("makes no provider claim for missing, stale or malformed profiles", () => {
    expect(providerForRequest([], "", "qwen")).toBe("the model");
    expect(providerForRequest([profile("invalid")], "local", "qwen")).toBe("the model");
    expect(providerForRequest([profile("http://localhost:11434")], "local", "other")).toBe("the model");
  });
});

it("distinguishes provider silence, loading and a resident model without guessing percentages", () => {
  const request = { model: "qwen", phase: "waiting" as const, startedAt: 0 as never, firstDeltaAt: null };
  expect(activityLabel(request, "Ollama")).toBe("Waiting for Ollama");
  expect(activityLabel({ ...request, loaded: false }, "Ollama")).toBe("Waiting for Ollama to load the model");
  expect(activityLabel({ ...request, loaded: true }, "Ollama")).toBe("Model loaded · Waiting for Ollama to respond");
  expect(activityLabel({ ...request, phase: "text", loaded: true }, "Ollama")).toBe("Responding · Ollama");
});
