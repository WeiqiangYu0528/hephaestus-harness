import type { JournalEvent } from "../wire/generated/JournalEvent";

// ShapeDiagnostics::detail in crates/providers/src/shape.rs can mix several
// observations. Their full text belongs in Trace, even when chat needs a warning.
const thinkingOnly = /^[1-9]\d* thinking block\(s\) dropped: (?:no signature|dialect does not support thinking)$/;

export function isThinkingCompatibility(event: Extract<JournalEvent, { type: "recovery_applied" }>): boolean {
  return event.recovery === "fall_back" && event.detail.split("; ").every((part) => thinkingOnly.test(part));
}

/** Keep actionable loss and terminal failures visible. The full provider
 * explanation is always available in Trace, including for mixed notices. */
export function recoveryWarning(event: Extract<JournalEvent, { type: "recovery_applied" }>): string | null {
  if (event.recovery === "abort") return event.detail;
  if (event.recovery !== "fall_back") return null;
  if (/(?:^|; )\d+ image block\(s\) dropped:/.test(event.detail)) {
    return "The model could not receive one or more images. See Trace for details.";
  }
  if (event.detail.startsWith("eviction preview write to ")) {
    return "Could not save a tool output preview. The full result is still available in the session.";
  }
  return null;
}
