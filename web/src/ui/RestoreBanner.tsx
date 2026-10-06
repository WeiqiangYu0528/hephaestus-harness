// The restore banner (the T1c brief, 2026-10-06): above the composer of a fork a rewind created, a
// neutral card saying "N files restored to how they were before this message." with **Undo**, a
// disclosure that lists the paths (the first 20, then "+M more") and a dismiss button. Undo calls
// `workspace/undoRestore`, and the banner becomes "Undone: N files put back." with **Redo** -- the same
// call with the new label -- and keeps toggling. It lives in this tab's memory only (`runtime/forks.ts`):
// a reload forgets it, which is intended, and dismissing it only stops this tab showing it.
//
// WHAT IT SAYS and how much of the list it shows are `ui/rewindModel.ts`'s (`restoreBannerFor`); every
// path is already sanitized there. While an Undo or Redo is out the button is disabled
// (`restoreBusy`: any request holding the slot, its own included). A refusal is a tinted line inside the card (body ink on `--tint-bad`, like the
// question card's), and the card keeps its restore and its button, so the person can try again.
//
// Look: the composer's own outer wrapper (`mx-auto max-w-[800px] px-[26px]`) so it lines up with the
// card under it, a hairline-ruled `--surface-field` card -- neutral, because nothing is wrong -- 12px
// type, and the sidebar's small button geometry. `role="status"` on the sentence: it is the one thing
// that changes when the banner toggles, and a polite live region is how a screen reader hears that.
//
// Split in two like `ui/RememberedApprovals.tsx`: {@link RestoreBannerCard} is a pure function of its
// props (so a no-DOM test renders every state), {@link RestoreBanner} owns whether the list is open.
import type { ReactElement } from "react";
import { useId, useState } from "react";

import type { RestoreMemory } from "../runtime/store";
import { sanitize } from "../runtime/store";
import type { SessionId } from "../wire/generated/SessionId";
import { ICON_STROKE, IconChevronDown, IconChevronRight, IconClose } from "./icons";
import { restoreBannerFor } from "./rewindModel";
import type { RestoreBannerView } from "./rewindModel";

/** The small text buttons' geometry: a 24px pill, 12px medium type, a colour transition only. */
const TEXT_BUTTON =
  "inline-flex h-[24px] shrink-0 items-center gap-1 rounded-full px-2.5 text-[12px] font-medium transition-colors duration-(--dur-fast) ease-(--ease)";

export interface RestoreBannerCardProps {
  readonly view: RestoreBannerView;
  /** Whether an Undo or Redo would be refused right now (`restoreBusy`): its button is disabled on it. */
  readonly busy: boolean;
  /** Whether the file list is showing. */
  readonly expanded: boolean;
  readonly onToggle: () => void;
  /** Undo or Redo, whichever `view.action` says. */
  readonly onAction: () => void;
  readonly onDismiss: () => void;
}

export function RestoreBannerCard({ view, busy, expanded, onToggle, onAction, onDismiss }: RestoreBannerCardProps): ReactElement {
  const listId = useId();
  const hasList = view.paths.length > 0 || view.moreLabel !== null;
  return (
    <div className="mx-auto w-full max-w-[800px] shrink-0 px-[26px] pt-[6px]">
      <section
        aria-label="restored files"
        data-testid="restore-banner"
        data-restore-state={view.action === "undo" ? "restored" : "undone"}
        className="rounded-[12px] border border-rule bg-surface-field px-3 py-2 text-[12px] leading-[17px] text-body"
      >
        <div className="flex items-center gap-2">
          <p role="status" data-testid="restore-sentence" className="min-w-0 flex-1 [overflow-wrap:anywhere]">
            {view.sentence}
          </p>
          {hasList ? (
            <button
              type="button"
              data-restore-toggle={expanded ? "expanded" : "collapsed"}
              aria-expanded={expanded}
              aria-controls={listId}
              onClick={onToggle}
              className={TEXT_BUTTON + " text-muted hover:text-strong"}
            >
              {expanded ? (
                <IconChevronDown size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
              ) : (
                <IconChevronRight size={12} strokeWidth={ICON_STROKE} aria-hidden="true" />
              )}
              {expanded ? "Hide files" : "Show files"}
            </button>
          ) : null}
          <button
            type="button"
            data-restore-action={view.action}
            disabled={busy}
            onClick={onAction}
            className={TEXT_BUTTON + " border border-rule-strong text-body enabled:hover:bg-surface-selected disabled:text-faint"}
          >
            {view.actionLabel}
          </button>
          <button
            type="button"
            aria-label="dismiss restore notice"
            title="Dismiss"
            onClick={onDismiss}
            className="flex h-[24px] w-[24px] shrink-0 items-center justify-center rounded-full text-muted transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected hover:text-strong"
          >
            <IconClose size={13} strokeWidth={ICON_STROKE} aria-hidden="true" />
          </button>
        </div>
        {view.error === null ? null : (
          <p role="alert" data-testid="restore-error" className="mt-1.5 rounded-[8px] bg-tint-bad px-2.5 py-1.5 [overflow-wrap:anywhere]">
            {sanitize(view.error, "strict").text}
          </p>
        )}
        {hasList && expanded ? (
          <ul id={listId} data-testid="restore-files" className="slim-scroll mt-2 max-h-[200px] overflow-y-auto font-mono text-[12px] leading-[17px] text-muted">
            {view.paths.map((path, i) => (
              // A restored path has no other stable identity than its position in the daemon's list.
              <li key={i} className="[overflow-wrap:anywhere]">
                {path}
              </li>
            ))}
            {view.moreLabel === null ? null : (
              <li data-testid="restore-more" className="font-sans text-faint">
                {view.moreLabel}
              </li>
            )}
          </ul>
        ) : null}
      </section>
    </div>
  );
}

export interface RestoreBannerProps {
  readonly memory: RestoreMemory;
  readonly busy: boolean;
  /** Called with the `session` and `label` of the restore on screen: Undo while it stands, Redo once
   * it has been undone -- both are the same call. */
  readonly onAction: (session: SessionId, label: string) => void;
  readonly onDismiss: () => void;
}

export function RestoreBanner({ memory, busy, onAction, onDismiss }: RestoreBannerProps): ReactElement {
  const [expanded, setExpanded] = useState(false);
  return (
    <RestoreBannerCard
      view={restoreBannerFor(memory)}
      busy={busy}
      expanded={expanded}
      onToggle={() => setExpanded((was) => !was)}
      onAction={() => onAction(memory.restore.session, memory.restore.label)}
      onDismiss={onDismiss}
    />
  );
}
