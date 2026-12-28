import type { UserOrigin } from "../wire/generated/UserOrigin";

/** Only known harness-injected text moves to Trace. Keep invoked skills,
 * human messages, attachments and unknown notices in the conversation. */
export function setupLabel(origin: UserOrigin, text: string): string | null {
  if (origin === "synthetic" && text.startsWith("Goal instructions for this turn\nAttempt ")) {
    return "Goal instructions";
  }
  if (origin === "synthetic" && text.startsWith("Previous turn stopped.\nAll requests above are history.")) {
    return "Previous turn stopped";
  }
  if (origin === "skill" && text.startsWith("<available_skills>\n")) return "Skill catalog";
  if (origin === "synthetic" && text.startsWith("Verification checks for this turn\nAfter editing, ")) {
    return "Verification instructions";
  }
  return null;
}
