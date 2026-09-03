// The model chip (gui.md's own follow-up finding: `/model <name>` and the roster both already
// existed -- `runtime/commands.ts`'s `resolveModel`, `runtime/entry.ts`'s `models/list` step --
// but nothing in the web client ever SURFACED either. The approved design (the coordinator's
// `design-model-selector/{Main,InContext}.dc.html` mockups) is a compact mono chip in the
// composer tray's lower row (an accent dot, the current model's name, a ⌄ chevron) that opens an
// upward popover listing the roster; picking the ALREADY-active model just closes it, picking a
// DIFFERENT one stages an inline confirm strip, and only the confirm button's own click ever
// touches the store.
//
// This file owns nothing about HOW a model switch actually happens -- `runtime/reducer.ts`'s
// `switch_model` case already runs the full unsubscribe -> create -> subscribe chain
// (Constraint 4) and already pushes the "switched to X -- this is a new session" transcript
// notice (`reducer.test.ts`'s own "/model switching" describe block proves both, exhaustively).
// `modelChipHandlers` below dispatches the SAME `AppEvent` that ends up creating: reusing that
// path, not building a second one, is the whole point of this component being this thin.
import type { ReactElement } from "react";
import { useEffect, useRef, useState } from "react";

import type { Store } from "../runtime/store";
import type { ModelProfileView } from "../wire/generated/ModelProfileView";

/** Every fact one roster row renders, and nothing else -- traced straight back to
 * `ModelProfileView` plus the two badges the design calls out ("current"/"default"), so a test
 * can assert on each independently instead of parsing a rendered row back apart (the same
 * discipline `ui/Sidebar.tsx`'s `SidebarRowFields` already applies). */
export interface ModelRowFacts {
  readonly name: string;
  readonly tag: string;
  readonly dialect: string;
  /** The row's own second line (coordinator finding, live-Ollama drive, 2026-08-30): `"tag ·
   * dialect"` for a NAMED `[models.<name>]` profile, where `tag` disambiguates something `name`
   * (already the row's first line) does not already say -- just `dialect` alone when `tag ===
   * name`, which is exactly the shape a discovered Ollama model's `ModelProfileView` has
   * (`ModelProfileView.name`'s own doc: an unnamed profile's key IS its own model tag). Repeating
   * the identical string right under itself ("qwen3.8:27b-mlx · qwen3.8:27b-mlx · openai") states
   * nothing new -- derived once here so the render side never has to re-decide it. */
  readonly detail: string;
  /** The row this session is actually running -- matched the same way
   * `runtime/reducer.ts`'s own `switch_model` "already on X" check does (`state.entry.summary.model`
   * against BOTH `.name` and `.model_tag`), so a row visually marked "current" is guaranteed to be
   * the same row clicking would treat as a no-op close. */
  readonly isCurrent: boolean;
  /** `runtime/reducer.ts`'s own `defaultModel` -- roster[0], nothing re-sorted here either. */
  readonly isDefault: boolean;
}

export interface ModelChipFacts {
  /** Constraint 2: no chip at all when the roster is empty -- which, transitively, is also the
   * only way `Models` being unserved ever reaches this component, since `runtime/entry.ts`'s
   * own `start()` refuses an unserved `Models` capability (and an empty `models/list` reply)
   * BEFORE `entry.kind` can ever become `"ready"` -- the one entry state `ui/App.tsx` ever
   * passes a non-empty roster down from. Mirrors `blobsServed`'s own documented shape
   * (`runtime/reducer.ts`): the `false` branch is real protocol-shape correctness, proven at
   * this pure-function level, even though no reachable production state exercises it once
   * `entry.ts`'s own gate is in place. */
  readonly visible: boolean;
  readonly currentName: string;
  readonly rows: readonly ModelRowFacts[];
}

export function modelChipFacts(models: readonly ModelProfileView[], currentName: string): ModelChipFacts {
  return {
    visible: models.length > 0,
    currentName,
    rows: models.map((m, i) => ({
      name: m.name,
      tag: m.model_tag,
      dialect: m.dialect,
      detail: m.model_tag === m.name ? m.dialect : `${m.model_tag} · ${m.dialect}`,
      isCurrent: m.name === currentName || m.model_tag === currentName,
      isDefault: i === 0,
    })),
  };
}

/** The badge text a row's name carries (design: `"· current"`, `"· default"`, both together, or
 * neither) -- both conditions are independent (the mockups' own `InContext.dc.html` shows a
 * roster[0] that is ALSO the active model carrying both at once), so this is not an either/or
 * switch. `""` renders nothing, never a bare `"·"`. */
export function modelRowBadge(row: Pick<ModelRowFacts, "isCurrent" | "isDefault">): string {
  const parts: string[] = [];
  if (row.isCurrent) {
    parts.push("current");
  }
  if (row.isDefault) {
    parts.push("default");
  }
  return parts.length > 0 ? `· ${parts.join(" · ")}` : "";
}

/** The popover's own local, ephemeral UI state -- deliberately NOT store state (the same
 * reasoning `ui/App.tsx`'s own `statusOpen`/`helpOpen` `useState` already applies to the status
 * popover and shortcut sheet): opening/staging/cancelling a pick never puts a byte on the wire
 * by itself, so there is nothing here a layer-1 test over the wire needs to see -- only the
 * eventual CONFIRM does, and that is a plain `AppEvent` dispatch (`modelChipHandlers` below),
 * exactly like every other store-facing wiring helper in `ui/`. */
export interface ModelMenuState {
  readonly open: boolean;
  /** The staged target's `ModelProfileView.name`, or `null` before any pick, or once a pick
   * lands back on the current model (which closes instead of staging -- {@link pickModelRow}). */
  readonly pending: string | null;
}

export function initialModelMenuState(): ModelMenuState {
  return { open: false, pending: null };
}

/** The chip's own click: opens a closed menu; closes an open one (dropping any staged pick --
 * closing the menu by any means always abandons an unconfirmed pick, the same "cancel is free"
 * property {@link cancelModelSwitch} gives the confirm strip's own Cancel button). */
export function toggleModelMenu(state: ModelMenuState): ModelMenuState {
  return state.open ? initialModelMenuState() : { open: true, pending: null };
}

/** One roster row's click (`Main.dc.html`'s own `pick`, ported): the row already marked
 * {@link ModelRowFacts.isCurrent} closes the menu with NO staged pick and NO effect at all --
 * picking the choice already running is a no-op, not a confirmable action. Any other row stages
 * itself for confirmation; nothing is dispatched to the store until the confirm strip's own
 * button is clicked ({@link modelChipHandlers}). */
export function pickModelRow(row: Pick<ModelRowFacts, "name" | "isCurrent">): ModelMenuState {
  return row.isCurrent ? initialModelMenuState() : { open: true, pending: row.name };
}

/** The confirm strip's Cancel/"keep &lt;current&gt;" button: drops the staged pick, keeps the
 * menu open on the row list (`Main.dc.html`'s own `cancelSwitch`) -- no effect either. */
export function cancelModelSwitch(state: ModelMenuState): ModelMenuState {
  return { ...state, pending: null };
}

/** The confirm strip's "start new session" button, the LOCAL half only -- closes the menu the
 * instant the switch is confirmed, exactly like `Main.dc.html`'s own `confirmSwitch`. The WIRE
 * half (dispatching `switch_model`) is {@link modelChipHandlers.onSwitchModel}, called
 * alongside this, never instead of it. */
export function confirmModelSwitch(): ModelMenuState {
  return initialModelMenuState();
}

/** Esc, or a click outside the chip/popover, closes the menu the same way the chip's own toggle
 * does -- named separately from {@link toggleModelMenu} only because it is unconditional (no
 * "closed stays closed" branch to it, unlike a toggle) and is never called from a click ON the
 * chip itself. */
export function closeModelMenu(): ModelMenuState {
  return initialModelMenuState();
}

export interface ModelChipProps {
  readonly models: readonly ModelProfileView[];
  /** `state.entry.summary.model` verbatim (Constraint 10: no invented/re-derived value) --
   * `ui/App.tsx`'s one job for this component is threading that string through unchanged. */
  readonly currentModelName: string;
  readonly onSwitchModel: (name: string) => void;
}

/** `ui/App.tsx`'s own wiring helper (the same shape as `ui/Sidebar.tsx`'s `sidebarHandlers`):
 * dispatches the exact SAME `AppEvent` `runtime/commands.ts`'s `/model <name>` classification
 * already produced before this chip existed -- `reducer.test.ts`'s "/model switching" describe
 * block is what proves this event runs the three-request unsubscribe -> create -> subscribe
 * chain and pushes the new-session notice; this file does not re-prove that (the task's own
 * "reuse it, do not build a second path" -- duplicating it here would be a second, driftable
 * copy of the same assertion). */
export function modelChipHandlers(store: Store): Pick<ModelChipProps, "onSwitchModel"> {
  return {
    onSwitchModel: (name) => store.dispatch({ type: "switch_model", name }),
  };
}

/** A small dot marking the active roster row -- deliberately static (no glow, no animation: the
 * grammar reserves motion for genuinely mid-flight things). `--steel` when lit, the strong rule
 * colour when not: ui-product-pass.md U2 moves this dot off heat, because which model a session
 * runs is WHERE/WHAT, not something happening -- the plan's one rule for keeping the two accents
 * from muddling. (Heat in this tray belongs to the Send button and the gauge, nothing else.) */
function ModelDot({ lit }: { readonly lit: boolean }): ReactElement {
  return <span aria-hidden="true" className={"inline-block h-1.5 w-1.5 shrink-0 rounded-full " + (lit ? "bg-steel" : "bg-rule-strong")} />;
}

export function ModelChip({ models, currentModelName, onSwitchModel }: ModelChipProps): ReactElement | null {
  const facts = modelChipFacts(models, currentModelName);
  const [menu, setMenu] = useState<ModelMenuState>(initialModelMenuState);
  const containerRef = useRef<HTMLDivElement>(null);

  // Click-outside-to-close, and Esc-closes-before-Composer's-own-Esc (the task's own pin):
  // a document-level, CAPTURE-phase listener, attached ONLY while the menu is open, mirroring
  // `ui/ApprovalTakeover.tsx`'s own documented reasoning for why capture-phase is what
  // guarantees "checked before any other handler in the tree could see the key" regardless of
  // mount order -- `ui/Composer.tsx`'s own `handleKeyDown` is a bubble-phase listener on the
  // textarea, so `stopPropagation` here during capture keeps it from ever seeing this Escape at
  // all, the same way that file's own listener already keeps a running turn's Escape away from
  // this popover (moot in practice: the composer, and this chip with it, is unmounted entirely
  // during an approval takeover -- Task 13's own ruling -- so the two listeners never coexist).
  useEffect(() => {
    if (!menu.open) {
      return undefined;
    }
    function handlePointerDown(event: MouseEvent): void {
      if (containerRef.current !== null && !containerRef.current.contains(event.target as Node)) {
        setMenu(closeModelMenu());
      }
    }
    function handleKeyDown(event: KeyboardEvent): void {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        setMenu(closeModelMenu());
      }
    }
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown, { capture: true });
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown, { capture: true });
    };
  }, [menu.open]);

  if (!facts.visible) {
    return null;
  }

  function handleConfirm(): void {
    if (menu.pending === null) {
      return; // unreachable from the rendered confirm strip (only shown when non-null) --
      // a defensive no-op rather than dispatching a bogus switch, mirroring this codebase's
      // "ignored rather than thrown" convention for a call that should not happen.
    }
    onSwitchModel(menu.pending);
    setMenu(confirmModelSwitch());
  }

  return (
    <div ref={containerRef} className="relative flex items-center gap-3">
      {menu.open ? (
        <div
          data-model-menu
          role="menu"
          aria-label="model"
          // No shadow (elevation is the rule, not the shadow) -- the popover separates from the
          // page by its 1px `--rule` border alone. `bg-surface-page`, not `bg-surface-card`, for
          // the standing floating-panel convention `ui/README.md` records.
          className="absolute bottom-full left-0 z-20 mb-2 w-96 overflow-hidden rounded-card border border-rule bg-surface-page"
        >
          <div className="border-b border-rule px-3.5 py-2.5">
            <span className="font-display text-xs tracking-wide text-strong">model</span>{" "}
            <span className="font-label text-[11px] text-body">— fixed per session</span>
          </div>
          {facts.rows.map((row) => {
            const badge = modelRowBadge(row);
            const staged = menu.pending === row.name;
            return (
              <div
                key={row.name}
                role="menuitem"
                data-model-row={row.name}
                data-model-current={row.isCurrent ? "true" : "false"}
                onClick={() => setMenu(pickModelRow(row))}
                className={
                  "flex cursor-pointer items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-(--dur-fast) ease-(--ease) " +
                  (staged ? "bg-surface-well" : "hover:bg-surface-well")
                }
              >
                <ModelDot lit={row.isCurrent} />
                <div className="flex min-w-0 flex-col gap-0.5">
                  {/* The current row is marked in `--steel` (where/what) rather than by a
                      background fill of its own. */}
                  <span className={"font-label text-[13px] " + (row.isCurrent ? "text-steel" : "text-body")}>
                    {row.name} {badge !== "" ? <span className="text-[11px] text-body">{badge}</span> : null}
                  </span>
                  <span className="truncate font-label text-[11px] text-body">{row.detail}</span>
                </div>
              </div>
            );
          })}
          {menu.pending !== null ? (
            <div data-model-confirm className="flex flex-col gap-2.5 border-t border-rule bg-surface-well px-3.5 py-3">
              <p className="font-body text-[12.5px] leading-relaxed text-muted">
                a session's model is fixed — switching to <span className="font-label text-body">{menu.pending}</span> starts
                a <span className="text-strong">new session</span> in this directory
              </p>
              <div className="flex gap-2">
                {/* Confirm = the token-driven primary (same grammar and hover as the Send
                    button -- `ui/Composer.tsx`'s own comment explains the two-move hover);
                    cancel = a plain bordered secondary. */}
                <button
                  type="button"
                  onClick={handleConfirm}
                  className="rounded-control border border-(--btn-primary-border) bg-(--btn-primary-bg) px-3.5 py-1.5 text-[13px] font-[600] text-(--btn-primary-fg) transition-colors duration-(--dur-fast) ease-(--ease) hover:border-(--accent-hover) hover:bg-[linear-gradient(color-mix(in_srgb,var(--accent)_12%,transparent),color-mix(in_srgb,var(--accent)_12%,transparent))]"
                >
                  start new session
                </button>
                <button
                  type="button"
                  onClick={() => setMenu(cancelModelSwitch(menu))}
                  className="rounded-control border border-rule-strong px-3.5 py-1.5 text-[13px] text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:border-rule-strong hover:bg-surface-card"
                >
                  keep {facts.currentName}
                </button>
              </div>
            </div>
          ) : null}
        </div>
      ) : null}
      <button
        type="button"
        data-model-chip
        aria-haspopup="menu"
        aria-expanded={menu.open}
        onClick={() => setMenu(toggleModelMenu(menu))}
        // The mockups' mono pill: 999px radius in BOTH themes (the one deliberately shared
        // radius -- the plan's "mono pill" line), strong rule, raised card surface.
        className={
          "flex items-center gap-1.5 rounded-full border border-rule-strong px-3 py-1 font-label text-[11px] transition-colors duration-(--dur-fast) ease-(--ease) hover:text-strong " +
          (menu.open ? "bg-surface-well text-strong" : "bg-surface-card text-body")
        }
      >
        <ModelDot lit />
        {facts.currentName}
        {/* The design grammar's chevron is the plain ⌄ glyph (no icon library); it flips to
            point back down at an open, upward popover via a transform -- a state change, not a
            hover scale. */}
        <span aria-hidden="true" className={"transition-transform duration-(--dur-fast) ease-(--ease) " + (menu.open ? "rotate-180" : "")}>
          ⌄
        </span>
      </button>
      <span className="font-label text-[11px] text-body">model — fixed for this session</span>
    </div>
  );
}
