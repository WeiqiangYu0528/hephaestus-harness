// The shell: the connection banner, the `data-*` root (`constants.ts`'s `DATA_ATTRIBUTES`, spec
// §10.3 mechanism 3), and the chat-first entry sequence's own screen, the transcript, and the
// composer -- REPLACED by the approval takeover while a request is pending (Task 13's own
// ruling, spec §7.1). No gate screen, no cwd/model prompt (spec §6.1 as amended by gui.md §7.6):
// the app loads straight into a conversation, or into one of the honest-empty notices
// `runtime/entry.ts`/`runtime/reducer.ts` compute -- never a picker.
//
// `dataAttributesFor` stays a pure function of `AppState`, split out so it can be asserted on
// directly with no DOM (the coordinator's Batch W3 addendum #7); `App`'s own render is
// Playwright's territory (`web/tests/e2e/entry.spec.ts`, `chat.spec.ts`, `approvals.spec.ts`,
// `steering.spec.ts`).
import type { ReactElement } from "react";
import { useEffect, useState } from "react";

import { DATA_ATTRIBUTES } from "../constants";
import type { AppState, ParsedCommand, Store } from "../runtime/store";
import {
  attemptsOf,
  BUILTIN_SLASH_VERBS,
  blobsServed,
  canStopButton,
  diffKey,
  echoAttribute,
  entryNoticeFor,
  noComposerNoticeFor,
  resolveSlashLine,
  sessionStatus,
  turnIsRunning,
} from "../runtime/store";
import type { ApprovalDecision } from "../wire/generated/ApprovalDecision";
import type { BlobHash } from "../wire/generated/BlobHash";
import type { SessionId } from "../wire/generated/SessionId";
import { ApprovalTakeover } from "./ApprovalTakeover";
import { BenchPanel } from "./BenchPanel";
import { benchDataFor } from "./bench/selectors";
import { BuildStampBanner } from "./BuildStampBanner";
import { Composer } from "./Composer";
import { ConnectionBanner } from "./ConnectionBanner";
import { EmptyState } from "./EmptyState";
import { modelChipHandlers } from "./ModelChip";
import { SettingsSheet } from "./SettingsSheet";
import { ShortcutSheet } from "./ShortcutSheet";
import { Sidebar, sidebarHandlers } from "./Sidebar";
import { StatusBar } from "./StatusBar";
import { StatusPopover } from "./StatusPopover";
import { applyTheme, loadTheme, saveTheme } from "./theme";
import type { ThemeChoice } from "./theme";
import { Transcript } from "./Transcript";
import type { DiffRenderContext, ImageRenderContext } from "./Transcript";
import { useStore } from "./useStore";

/** The three overlay panels this shell can show, one at a time (mutually exclusive: opening any
 * one closes whichever other was open). Replaces the previous pair of independent `useState`
 * booleans (`statusOpen`/`helpOpen`) now that a third panel exists -- two independent flags
 * cannot express "at most one," three would only make that worse. */
type Panel = "status" | "help" | "settings";

export function dataAttributesFor(state: AppState): Record<string, string> {
  return {
    [DATA_ATTRIBUTES.connection]: state.connection.type,
    [DATA_ATTRIBUTES.attempts]: String(attemptsOf(state.connection)),
    // Task 15's own status vocabulary -- "none" before any session is active, the same honest
    // default `DATA_ATTRIBUTES.echo`/`.approval` already use below.
    [DATA_ATTRIBUTES.sessionStatus]: state.entry.kind === "ready" ? sessionStatus(state) : "none",
    // F9 fix (design, adversarial review 2026-08-29): `turnIsRunning`, not the raw slot flag
    // `state.turn` -- a turn another connected client started must render "running" here too
    // (it is derived from the event stream's own `TurnStarted`/`TurnEnded`, not from whether
    // THIS tab happens to have its own `turn/submit` outstanding).
    [DATA_ATTRIBUTES.turn]: turnIsRunning(state) ? "running" : "idle",
    [DATA_ATTRIBUTES.echo]: echoAttribute(state.chat),
    // Task 13's own small necessary widening of this file (neither task's file list names
    // `ui/App.tsx`, but Constraint 23 mechanism 3 lists `data-approval` as one of the hooks
    // Playwright's auto-retrying assertions target, and this is the one place `dataAttributesFor`
    // lives -- the same shape as Task 9's `SupervisorDeps` widening). `"open"` once a request is
    // queued (front or merely behind another), the honest `"none"` otherwise.
    [DATA_ATTRIBUTES.approval]: state.approvals.length > 0 ? "open" : "none",
    [DATA_ATTRIBUTES.seqHigh]: String(state.seqHigh ?? 0),
  };
}

export interface AppProps {
  readonly store: Store;
}

/** Classifies one composer submission and carries out the non-wire halves itself (Task 15,
 * spec §6.4): `"ui"` never reaches the store at all -- opening a panel that is otherwise
 * always-visible (`sessions`, already the sidebar) or already reachable (`status`/`help`, the
 * two buttons `ui/StatusBar.tsx` renders) is presentation state, not application state a
 * layer-1 test over the wire needs to see. Every OTHER kind becomes exactly one `AppEvent`, so
 * `runtime/reducer.ts` stays the one place a chat item is ever pushed (Global Constraint 20). */
function dispatchCommand(parsed: ParsedCommand, store: Store, openPanel: (panel: "status" | "help") => void): void {
  switch (parsed.kind) {
    case "not_a_command":
      return; // unreachable from `handleSubmit` below -- kept exhaustive regardless.
    case "new":
      store.dispatch({ type: "new_session" });
      return;
    case "model":
      store.dispatch({ type: "switch_model", name: parsed.name });
      return;
    case "compact":
      store.dispatch({ type: "compact" });
      return;
    case "ui":
      // "sessions" (the always-visible sidebar) and "skills" (skills.md §10.2: the composer's
      // own `/` menu, already open the instant the draft starts with "/" -- `ui/Composer.tsx`)
      // are both presentation state this shell never owns a panel for; only `activePanel`'s own
      // two members reach `openPanel`.
      if (parsed.target !== "sessions" && parsed.target !== "skills") {
        openPanel(parsed.target);
      }
      return;
    case "skill":
      store.dispatch({ type: "submit_skill", name: parsed.name, arguments: parsed.arguments });
      return;
    case "dropped":
      store.dispatch({
        type: "command_rejected",
        text: `the /${parsed.name} command was dropped in this client (docs/design/web-client.md §6.4)`,
      });
      return;
    case "unknown":
      store.dispatch({ type: "command_rejected", text: `unknown command: ${parsed.raw}` });
      return;
  }
}

export function App({ store }: AppProps): ReactElement {
  const state = useStore(store);
  const entryNotice = entryNoticeFor(state.entry);
  const noComposerNotice = noComposerNoticeFor(state.connected, state.entry);
  const pending = state.approvals[0];
  const [activePanel, setActivePanel] = useState<Panel | null>(null);
  // The lazy initializer reads `localStorage` once, on mount -- `main.tsx`'s own no-flash boot
  // already applied this same value to `<html>` before React rendered at all (Global Constraint
  // 13's DOM-before-paint requirement), so this is state for the Settings sheet to READ and
  // OFFER back, not the thing that first paints the theme.
  const [theme, setTheme] = useState<ThemeChoice>(() => loadTheme());

  // Escape closes whichever panel is open (status/help/settings alike -- ONE mechanism for all
  // three now that they share `activePanel`, rather than a per-panel listener). A document-level
  // listener, attached only while a panel is open, mirrors `ui/ModelChip.tsx`'s own documented
  // reasoning for why this is a `keydown` listener on `document` rather than a per-element one.
  useEffect(() => {
    if (activePanel === null) {
      return undefined;
    }
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        setActivePanel(null);
      }
    }
    document.addEventListener("keydown", handleKeyDown);
    return () => document.removeEventListener("keydown", handleKeyDown);
  }, [activePanel]);

  /** The Settings sheet's own theme row: updates the local (for re-render), the DOM attribute
   * (immediate effect, no reload), and the persisted value (survives a reload) -- in that order,
   * matching `theme.ts`'s own "state machine, then thin wrappers" split. */
  function handleThemeChange(choice: ThemeChoice): void {
    setTheme(choice);
    applyTheme(choice);
    saveTheme(choice);
  }

  const activeId = state.entry.kind === "ready" ? state.entry.summary.id : null;
  const activeStatus = sessionStatus(state);
  // T5 (ui-redesign-plan.md T2 handoff): the mockups' header title -- the active session's cwd
  // basename, handed to `StatusBar` as presentation-only text (no application-state meaning).
  const activeSessionName = state.sessions.find((session) => session.id === activeId)?.cwd.split("/").filter(Boolean).at(-1) ?? null;
  const sidebar = sidebarHandlers(store);
  const modelChip = modelChipHandlers(store);
  // `ui/ModelChip.tsx`'s own gate (Constraint 2): an empty roster here renders no chip at all --
  // the only `entry.kind` a non-empty roster is ever attached to is `"ready"` (`runtime/entry.ts`'s
  // `start()` refuses an unserved `Models` capability, or an empty `models/list` reply, before
  // `entry.kind` can become `"ready"` at all), so this mirrors `imageContext`'s own pattern just
  // above: the one place that reads `AppState.entry` directly, handing `Composer` an already-
  // narrowed prop instead of a raw `EntryState` (Constraint 14).
  const models = state.entry.kind === "ready" ? state.entry.models : [];
  const currentModelName = state.entry.kind === "ready" ? state.entry.summary.model : "";
  // gui.md §8 item 7 (batch G2): `ui/Transcript.tsx` never imports `Connected`/`Capabilities`/
  // `AppState.blobObjectUrls` itself (Constraint 14) -- this is the one place that reads both
  // and hands the component a narrow, already-decided context instead.
  const imageContext: ImageRenderContext = {
    served: blobsServed(state.connected),
    getObjectUrl: (hash: BlobHash) => state.blobObjectUrls.get(hash),
  };
  // Task 12's own precomputed context (diffs.md §6.1 item 3): `ui/Transcript.tsx`/
  // `ui/DiffPanel.tsx` never import `AppState.diffs` or a session id themselves (Constraint 14)
  // -- this is the one place that reads both and hands the component the narrow lookup/dispatch
  // shape it actually needs. `activeId === null` (no ready session) makes both members honest
  // no-ops rather than throwing, the same defensive shape `imageContext.getObjectUrl` already
  // has for a hash that has not resolved.
  const diffContext: DiffRenderContext = {
    diffFor: (turn) => (activeId !== null ? state.diffs.get(diffKey(activeId, turn)) : undefined),
    onFetchDiff: (turn) => {
      if (activeId !== null) {
        store.dispatch({ type: "fetch_turn_diff", session: activeId, turn });
      }
    },
  };
  // subagents-plan.md Task 10 (subagents.md §10.1 item 3): the child card's "watch" control --
  // the IDENTICAL `switch_session` `AppEvent` `sidebarHandlers`' own `onSwitch` dispatches just
  // above (`Sidebar.tsx`'s `sidebarHandlers`), reused rather than reinvented: a child session is
  // a real session (`SessionStore`, same file, §3's ruling), so switching to it is not a
  // different operation from switching to any other row in the sidebar -- `switchSession`'s own
  // unsubscribe -> `session/resume` -> `stream/subscribe` chain (`runtime/reducer.ts`) needs no
  // new `PendingIntent` for this, and `ui/Transcript.tsx` needs no change at all to render
  // whatever session ends up active.
  const onWatchChild = (session: SessionId) => store.dispatch({ type: "switch_session", target: session });

  function decide(decision: ApprovalDecision): void {
    store.dispatch({ type: "approval_decide", decision });
  }

  /** Returns whether `text` was actually accepted (coordinator addendum item 11, batch W8) --
   * `ui/Composer.tsx`'s own signal for whether to clear the draft. A slash command always
   * clears (unaffected by this fix: a command is never "queued" or "refused" in the
   * submit_turn sense -- it either dispatches once or is rejected as unknown/dropped, and
   * either way there is nothing left for the human to usefully resubmit verbatim). A plain
   * message dispatches `submit_turn` and then reads `state.chat` -- mutated IN PLACE by the
   * reducer (the module doc on `AppState.chat`: "the object identity changes only via a fresh
   * ChatLog"), so checking it immediately after the synchronous `dispatch` call above sees
   * the reducer's own decision for exactly this text, with no extra store API needed. */
  function handleSubmit(text: string): boolean {
    // skills.md §10.1 (skills-plan.md Task 16): `resolveSlashLine`, not bare `parseCommand` --
    // the `/name` sugar needs the live `skill/list` catalog (`state.skills?.listed`, `null`
    // before the composer's own `/` menu has ever opened this session, in which case the sugar
    // simply has no names to match yet -- every OTHER classification is unaffected, since
    // built-in verbs are resolved unconditionally regardless of the catalog, this function's own
    // `builtins`-first ordering).
    const knownSkills = state.skills?.listed.map((s) => s.name) ?? [];
    const parsed = resolveSlashLine(text, BUILTIN_SLASH_VERBS, knownSkills);
    if (parsed.kind === "not_a_command") {
      store.dispatch({ type: "submit_turn", text });
      return state.chat.tailIsPendingEcho(text);
    }
    dispatchCommand(parsed, store, (panel) => setActivePanel(panel));
    return true;
  }

  // Maintainer ruling (2026-08-30): the composer is ALWAYS visible from cold load, whether or
  // not a model/provider/session exists -- superseding the prior behavior where `entryNotice`
  // being non-null (the three TERMINAL entry states, `no_workspace`/`no_provider`/`failed`)
  // rendered `EmptyState` INSTEAD of this component. Built once, shared by both branches of the
  // `entryNotice` split below: `running`/`canStop`/`turnRunningSince` all read `false`/`null` in
  // practice here (no session exists, so `submit_turn`'s own guard in `runtime/reducer.ts` never
  // lets `turn` leave `"idle"`), but this reuses the SAME selectors the ready branch always used
  // rather than hand-rolling a second "known idle" shape -- one composer construction, not two
  // slightly different ones. `models`/`currentModelName` are already `[]`/`""` above whenever
  // `entry.kind !== "ready"` (Constraint 2's own row this file's own comment already explains),
  // so `ModelChip` renders nothing for exactly the "model chip hidden since roster empty" half
  // of the ruling with no extra branching needed here.
  // ui-product-pass.md U4: the bench's own data, computed ONCE per render from state this shell
  // already holds -- `benchDataFor` is pure and issues nothing (`ui/bench/selectors.ts`).
  const bench = benchDataFor(state);

  const composer = (
    <>
      {/* `TodoPanel` no longer mounts here: ui-product-pass.md U4 moves it into the bench as the
          PLAN panel (`ui/BenchPanel.tsx`), which is the right-hand column todo-plan.md Task 7's
          own placement note said did not exist yet. Same component, same auto-hide, same hooks
          -- one mount, in its new home. */}
      <Composer
        running={turnIsRunning(state)}
        canStop={canStopButton(state)}
        turnRunningSince={state.turnRunningSince}
        onSubmit={handleSubmit}
        onInterrupt={() => store.dispatch({ type: "interrupt_turn" })}
        onAttachImage={(image) => store.dispatch({ type: "paste_image", ...image })}
        models={models}
        currentModelName={currentModelName}
        onSwitchModel={modelChip.onSwitchModel}
        skillsCatalog={state.skills}
        onOpenSkillMenu={() => store.dispatch({ type: "open_skill_menu" })}
      />
    </>
  );

  return (
    // The shell: a fixed-height column (banners on top) over a two-pane row (the always-visible
    // session rail, then the active workbench). `min-h-0` on every flex ancestor down to the
    // scrolling transcript is load-bearing -- without it a flex child's default `min-height:
    // auto` refuses to shrink below its content and the whole page scrolls instead of just the
    // transcript pane (Chromium's own flexbox default, not a Tailwind quirk).
    <div {...dataAttributesFor(state)} className="flex h-dvh flex-col bg-surface-page font-body text-body">
      <ConnectionBanner status={state.connection} onRetry={() => store.dispatch({ type: "retry_now" })} />
      <BuildStampBanner stale={state.buildStampStale} />
      <div className="flex min-h-0 flex-1">
        <Sidebar sessions={state.sessions} activeId={activeId} activeStatus={activeStatus} {...sidebar} />
        {/* Structural wrapper only (no new state/props) -- the right-hand column that stacks the
            status bar over the scrolling workbench, so the status bar itself never scrolls with
            the transcript beneath it. */}
        <div className="flex min-h-0 flex-1 flex-col">
          <StatusBar
            status={activeId !== null ? activeStatus : null}
            sessionName={activeId !== null ? activeSessionName : null}
            onOpenStatus={() => setActivePanel("status")}
            onOpenHelp={() => setActivePanel("help")}
            onOpenSettings={() => setActivePanel("settings")}
          />
          {activePanel === "status" ? <StatusPopover connected={state.connected} onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "help" ? <ShortcutSheet onClose={() => setActivePanel(null)} /> : null}
          {activePanel === "settings" ? (
            <SettingsSheet theme={theme} onThemeChange={handleThemeChange} onClose={() => setActivePanel(null)} />
          ) : null}
          {entryNotice !== null ? (
            // Maintainer ruling (2026-08-30), superseding the prior "EmptyState INSTEAD of the
            // composer" behavior for these three TERMINAL entry states (`no_workspace`/
            // `no_provider`/`failed`, the only ones `entryNoticeFor` renders a sentence for --
            // `idle`/`awaiting_*` fall to the OTHER branch below, unaffected by this ruling,
            // exactly as before). The notice's own wording is untouched (pinned by
            // `runtime/entry.test.ts`) and stays visible in the transcript area, ABOVE the
            // composer; `Transcript` renders alongside it so the honest `notice` chat item a
            // refused submit pushes (`runtime/reducer.ts`'s own `submit_turn` branch for
            // `entry.kind !== "ready"`) has somewhere to land instead of vanishing into a state
            // nothing ever reads. No `ApprovalTakeover` branch here: an approval cannot exist
            // without a session, and none of these three states has one.
            <>
              <EmptyState
                notice={entryNotice}
                compact
                // Fix 2b: "Check again" only for `no_provider` -- `no_workspace`/`failed` have
                // no daemon-side re-probe to retry (`runtime/reducer.ts`'s own `retry_entry`
                // doc). Reuses the T16 reconnect-restart path, not a new sequence.
                onCheckAgain={state.entry.kind === "no_provider" ? () => store.dispatch({ type: "retry_entry" }) : undefined}
              />
              <Transcript items={state.chat.items()} imageContext={imageContext} diffContext={diffContext} onWatch={onWatchChild} />
              {composer}
            </>
          ) : (
            <>
              <Transcript items={state.chat.items()} imageContext={imageContext} diffContext={diffContext} onWatch={onWatchChild} />
              {pending !== undefined ? (
                // Task 13's ruling: the composer is not disabled beside a takeover, it is GONE --
                // this branch is the whole enforcement of that; `Composer` is never mounted
                // alongside `ApprovalTakeover`.
                <ApprovalTakeover pending={pending} queuedCount={state.approvals.length - 1} onDecide={decide} />
              ) : noComposerNotice !== null ? (
                // Out of this ruling's scope (the maintainer's own fence): `TurnExecution`
                // unserved still renders `EmptyState` INSTEAD of the composer, unchanged.
                <EmptyState notice={noComposerNotice} />
              ) : (
                composer
              )}
            </>
          )}
        </div>
        {/* ui-product-pass.md U4: the bench, third column of the plan's shell. Mounted here as a
            plain flex sibling of the transcript column -- U2 replaces this row with the plan's
            real three-column grid (and the below-1100px collapse toggle); until then the panel
            carries its own `min-[1100px]:flex` gate so the narrow-window behaviour is already
            the plan's. It renders AFTER the transcript column in DOM order deliberately: the
            Changes panel mounts the same `ui/DiffPanel.tsx` the transcript does, and
            `tests/e2e/diff.spec.ts` scopes its assertions to the FIRST
            `[data-chat-kind="workspace_snapshotted"]`, which stays the transcript's own row. */}
        <BenchPanel {...bench} diffContext={diffContext} onWatchChild={onWatchChild} />
      </div>
    </div>
  );
}
