// The Settings sheet's "Remembered approvals" section (the T2b brief, 2026-10-06): what the daemon
// remembers from "Allow always" -- a command prefix for this project (`git push`, `npm run dev`), a
// webfetch host, the web-search provider -- and a Remove that makes it ask again. The rows are as the
// daemon reports them, grouped under three small headings (Commands, Websites, Web search, each
// shown only when it has rows); each row is its label in the monospace style (a command's followed
// by " …", since the prefix covers any arguments), a muted line saying when it was remembered, and a
// Remove button that asks for a second click -- the MCP rows' own two-step confirm
// (`ui/McpServers.tsx`), which is the sidebar's delete-session pattern. Every string a row shows came
// from a command the model wrote or a URL it chose, so each goes through the strict sanitizer the
// transcript uses (`ui/rememberedModel.ts`).
//
// The entries' `id` is opaque: this file never shows it, never builds one and never reads inside one.
// It is React's key for a row and the one argument `onRemove` hands back; a Remove button is named
// for the entry's label ("remove git push"), never for its id.
//
// Look (the Settings sheet's own popover family, `ui/SettingsSheet.tsx`, and the MCP rows beside
// it): 12px muted lines, 12px mono labels in strong ink, the same small row buttons, hairline
// dividers between rows, and the one danger line `ui/McpServers.tsx` draws a failure with. It has to
// fit the sheet's 288px of content and the phone-width sheet, so every flex child can shrink and
// every daemon-authored string can break.
//
// Split in two, like `ui/McpServers.tsx`: {@link RememberedApprovalsView} is a pure function of its
// props (so a no-DOM test can render the list and every state of it), {@link RememberedApprovals}
// owns the armed Remove and borrows the sidebar's clock. The pure decisions -- the grouping, the
// row text, the accessible names -- live in `ui/rememberedModel.ts`.
import type { ReactElement } from "react";
import { useState } from "react";

import { sanitize } from "../runtime/store";
import type { RememberedApprovalsState } from "../runtime/store";
import { ROW_BUTTON } from "./McpServers";
import { EMPTY_TEXT, SECTION_BLURB, armedAmong, cancelName, confirmName, groupsOf, removeHandlers, removeName, storedInLine } from "./rememberedModel";
import type { Armed, RememberedRowModel } from "./rememberedModel";
import { focusOnMount, useNowMs } from "./Sidebar";

export interface RememberedApprovalsViewProps extends RememberedApprovalsState {
  /** Whether a request cannot be sent right now (`rememberedApprovalsBusy`, computed by
   * `ui/App.tsx`): Remove and Confirm are greyed on it, so a row is never removed from a list a reply
   * in flight is about to replace. */
  readonly busy: boolean;
  /** The clock the rows' ages are read against -- `ui/rememberedModel.ts` reads none itself. */
  readonly nowMs: number;
  /** The entry whose Remove has been clicked once and awaits its second click. */
  readonly confirming: string | null;
  readonly onRequestRemove: (id: string) => void;
  readonly onConfirmRemove: (id: string) => void;
  readonly onCancelRemove: () => void;
}

interface RememberedRowProps extends Pick<RememberedApprovalsViewProps, "busy" | "onRequestRemove" | "onConfirmRemove" | "onCancelRemove"> {
  readonly row: RememberedRowModel;
  /** Whether this row's Remove has been clicked once and awaits its second click. */
  readonly confirming: boolean;
}

/** One remembered approval's row. */
function RememberedRow({ row, busy, confirming, onRequestRemove, onConfirmRemove, onCancelRemove }: RememberedRowProps): ReactElement {
  return (
    <li data-testid="remembered-row" data-remembered-kind={row.kind} className="py-2 first:pt-0 last:pb-0">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p data-testid="remembered-label" className="break-words font-mono text-[12px] leading-[16px] text-strong">
            {row.text}
          </p>
          <p data-testid="remembered-detail" className="mt-0.5 break-words text-[12px] leading-[16px] text-muted">
            {row.detail}
          </p>
        </div>
        {confirming ? (
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              data-testid="remembered-remove-confirm"
              aria-label={confirmName(row)}
              disabled={busy}
              onClick={() => onConfirmRemove(row.id)}
              className={ROW_BUTTON + " bg-surface-field text-strong enabled:hover:bg-surface-selected disabled:opacity-40"}
            >
              Confirm
            </button>
            <button
              type="button"
              data-testid="remembered-remove-cancel"
              aria-label={cancelName(row)}
              ref={focusOnMount}
              onClick={onCancelRemove}
              className={ROW_BUTTON + " text-muted hover:text-strong"}
            >
              Cancel
            </button>
          </div>
        ) : (
          <div className="flex shrink-0 items-center gap-1">
            <button
              type="button"
              data-testid="remembered-remove"
              aria-label={removeName(row)}
              disabled={busy}
              onClick={() => onRequestRemove(row.id)}
              className={ROW_BUTTON + " bg-surface-field text-body enabled:hover:bg-surface-selected disabled:opacity-40"}
            >
              Remove
            </button>
          </div>
        )}
      </div>
    </li>
  );
}

/** The section, as a pure function of its props. */
export function RememberedApprovalsView(props: RememberedApprovalsViewProps): ReactElement {
  const { status, items, path, error, busy, nowMs, confirming } = props;
  const loaded = status === "loaded";
  const groups = loaded ? groupsOf(items, nowMs) : [];
  return (
    <div data-testid="remembered-approvals">
      <p data-testid="remembered-blurb" className="mb-2 text-[12px] leading-[16px] text-muted">
        {SECTION_BLURB}
      </p>
      {loaded && items.length === 0 ? (
        <p data-testid="remembered-empty" className="text-[12px] leading-[16px] text-muted">
          {EMPTY_TEXT}
        </p>
      ) : null}
      {groups.length > 0 ? (
        <div className="space-y-3">
          {groups.map((group) => (
            <div key={group.kind} role="group" aria-label={group.heading.toLowerCase()}>
              <h4 data-testid="remembered-heading" data-remembered-kind={group.kind} className="mb-1 text-[11px] text-muted">
                {group.heading}
              </h4>
              <ul role="list" className="divide-y divide-rule">
                {group.rows.map((row) => (
                  <RememberedRow
                    key={row.id}
                    row={row}
                    busy={busy}
                    confirming={confirming === row.id}
                    onRequestRemove={props.onRequestRemove}
                    onConfirmRemove={props.onConfirmRemove}
                    onCancelRemove={props.onCancelRemove}
                  />
                ))}
              </ul>
            </div>
          ))}
        </div>
      ) : null}
      {loaded && path !== "" ? (
        <p data-testid="remembered-path" className="mt-2 break-words text-[12px] leading-[16px] text-muted">
          {storedInLine(path)}
        </p>
      ) : null}
      {error !== null ? (
        <p role="alert" data-testid="remembered-notice" className="mt-2 break-words text-[12px] leading-[16px] text-danger">
          {sanitize(error, "strict").text}
        </p>
      ) : null}
    </div>
  );
}

export interface RememberedApprovalsProps extends RememberedApprovalsState {
  /** Whether a request cannot be sent right now (`rememberedApprovalsBusy`, computed by
   * `ui/App.tsx`). */
  readonly busy: boolean;
  /** Called with the entry's opaque `id` when its Remove has been confirmed. */
  readonly onRemove: (id: string) => void;
}

/** The section with its one piece of state: which Remove is armed. */
export function RememberedApprovals({ status, items, path, error, busy, onRemove }: RememberedApprovalsProps): ReactElement {
  const nowMs = useNowMs();
  const [armedId, setArmed] = useState<Armed>(null);
  // An armed Remove is honoured only while its row is still there ({@link armedAmong}).
  const confirming = armedAmong(items, armedId);
  const handlers = removeHandlers(confirming, setArmed, onRemove);
  return (
    <RememberedApprovalsView
      status={status}
      items={items}
      path={path}
      error={error}
      busy={busy}
      nowMs={nowMs}
      confirming={confirming}
      onRequestRemove={handlers.onRequestRemove}
      onConfirmRemove={handlers.onConfirmRemove}
      onCancelRemove={handlers.onCancelRemove}
    />
  );
}
