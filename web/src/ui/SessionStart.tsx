import { useSyncExternalStore, type ReactElement } from "react";

import type { PermissionMode } from "../wire/generated/PermissionMode";
import type { DraftStore } from "./Composer";
import { ICON_STROKE, IconSearch, IconWork } from "./icons";

// PROVENANCE: docs/design/permission-modes.md and docs/design/auto-mode.md.
export const MODE_GUIDE: Record<PermissionMode, string> = {
  ask: "Hephaestus can edit project files. Some commands need your approval.",
  plan: "Hephaestus can read your project and suggest a plan. File edits are blocked.",
  auto: "Sandboxed commands can run without approval and change project files or local Git history.",
};

/** The desktop icon’s H and heated crossbar, with the terminals in the current ink. */
export function SessionHeading(): ReactElement {
  return (
    <div className="flex items-center justify-center gap-3 text-strong">
      <svg viewBox="216 215 592 594" aria-hidden="true" className="size-[38px] max-sm:size-8">
        <defs>
          <linearGradient id="forge" gradientUnits="userSpaceOnUse" x1="273" y1="621" x2="751" y2="403">
            <stop className="forge-start" />
            <stop offset=".5" className="forge-middle" />
            <stop offset="1" className="forge-end" />
          </linearGradient>
        </defs>
        <g transform="translate(54 0) skewX(-6)" fill="currentColor">
          <path d="M608 440V352Q608 301 653 280L714 252Q758 232 758 278V440Z" />
          <path transform="rotate(180 512 512)" d="M608 440V352Q608 301 653 280L714 252Q758 232 758 278V440Z" />
          <path fill="url(#forge)" d="M266 555L416 466L700 336C745 315 758 302 758 274V469L608 558L324 688C279 709 266 722 266 750Z" />
          <path d="M266 652V352Q266 301 311 280L372 252Q416 232 416 278V492C416 528 407 541 374 556L315 583C279 600 266 616 266 652Z" />
          <path transform="rotate(180 512 512)" d="M266 652V352Q266 301 311 280L372 252Q416 232 416 278V492C416 528 407 541 374 556L315 583C279 600 266 616 266 652Z" />
        </g>
      </svg>
      <h2 className="font-display text-[clamp(28px,3vw,34px)] leading-[1.15] font-semibold tracking-[-0.035em]">
        Hephaestus
      </h2>
    </div>
  );
}

/** Only seed the ordinary draft. Sending, attachments and checks still belong
 * to the composer. Subscribe here so typing never rerenders the whole shell. */
export function SessionStart({ draft, mode, focus }: {
  readonly draft: DraftStore;
  readonly mode: PermissionMode;
  readonly focus: () => void;
}): ReactElement | null {
  const text = useSyncExternalStore(draft.subscribe, draft.get, draft.get);
  if (text.length !== 0) return null;

  function prepare(prompt: string): void {
    if (draft.get() !== "") return;
    draft.set(prompt);
    focus();
  }

  const action = "inline-flex items-center gap-2 rounded-lg px-3 py-2 text-[13px] text-muted transition-colors hover:bg-surface-card hover:text-strong";
  return (
    <div className="flex flex-wrap justify-center gap-x-2">
      <button type="button" className={action} onClick={() => prepare(
        "Explain this project. Start with its purpose, the main entry points and how to run it. Leave the files unchanged.",
      )}>
        <IconWork size={15} strokeWidth={ICON_STROKE} aria-hidden="true" />
        Explain this project
      </button>
      <button type="button" className={action} onClick={() => prepare(mode === "plan"
        ? "Inspect the tests and suggest how to reproduce a likely failure. Leave the files unchanged."
        : "Find a failing test. Run the relevant tests, explain any failure and suggest a fix. If they pass, say so. Leave the files unchanged.",
      )}>
        <IconSearch size={15} strokeWidth={ICON_STROKE} aria-hidden="true" />
        {mode === "plan" ? "Plan a test investigation" : "Find a failing test"}
      </button>
    </div>
  );
}
