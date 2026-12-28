import { useSyncExternalStore, type ReactElement } from "react";

import type { TurnTiming } from "../projection/trace";
import { elapsedRequestSeconds, subscribeToSeconds, type ModelActivity } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import { formatDuration } from "./toolStats";

export interface ActivityLineProps {
  readonly request: ModelActivity;
  readonly provider: string;
}

/** Compatible endpoints share a dialect. Identify the provider from the configured origin,
 * never the model tag, URL credentials, or the path. */
export function providerForRequest(models: readonly ModelProfileView[], current: string, requested: string): string {
  const selected = models.find((m) => m.name === current) ?? models.find((m) => m.model_tag === current);
  const profile = selected && (selected.model_tag === requested || selected.name === requested)
    ? selected
    : models.find((m) => m.model_tag === requested || m.name === requested);
  if (!profile) return "the model";
  try {
    const url = new URL(profile.base_url);
    if (!["http:", "https:"].includes(url.protocol)) return "the model";
    const localOllama = url.port === "11434" && ["127.0.0.1", "localhost", "[::1]"].includes(url.hostname);
    if (profile.dialect === "openai (ollama)" || localOllama) return "Ollama";
    if (url.hostname === "api.openai.com") return "OpenAI";
    if (url.hostname === "api.anthropic.com") return "Anthropic";
    return url.host;
  } catch {
    return "the model";
  }
}

export function activityLabel({ phase, loaded }: ModelActivity, provider: string): string {
  switch (phase) {
    case "waiting":
      if (loaded === false) return `Waiting for ${provider} to load the model`;
      if (loaded === true) return `Model loaded · Waiting for ${provider} to respond`;
      return `Waiting for ${provider}`;
    case "thinking": return provider; // The expandable thought already says “Thinking…”.
    case "text": return `Responding · ${provider}`;
    case "tool_args": return `Preparing a tool call · ${provider}`;
  }
}

const noTicks = () => () => {};
const duration = (ms: number) => ms < 1000 ? "<1s" : formatDuration(Math.floor(ms / 1000) * 1000);

export function TurnElapsed({ timing }: { timing: TurnTiming }): ReactElement {
  const seconds = useSyncExternalStore(timing.ended === null ? subscribeToSeconds : noTicks,
    () => elapsedRequestSeconds(timing.started, timing.ended ?? Date.now()), () => 0);
  const elapsed = timing.ended === null ? seconds * 1000 : timing.ended - timing.started;
  const waiting = timing.waited + (timing.waitingSince === null ? 0 : Math.max(0, timing.started + elapsed - timing.waitingSince));
  return (
    <span role="timer" aria-label="Turn elapsed time" className="ml-2 inline-flex shrink-0 flex-col text-[11px] leading-4 text-muted tabular-nums">
      <span>Turn · {duration(elapsed)}</span>
      {(waiting > 0 || timing.waitingSince !== null) && <span>{duration(waiting)} waiting for you</span>}
    </span>
  );
}

export function ModelActivityLine({ request, provider }: ActivityLineProps): ReactElement {
  return (
    <div data-model-activity={request.phase} data-model-loaded={request.phase === "waiting" ? request.loaded : undefined}
      role="status" className="text-[13px] leading-[18px] text-muted [overflow-wrap:anywhere]">
      {activityLabel(request, provider)}
    </div>
  );
}
