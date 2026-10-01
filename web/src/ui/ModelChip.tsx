// The model picker (gui.md's own follow-up finding: `/model <name>` and the roster both already
// existed -- `runtime/commands.ts`'s `resolveModel`, `runtime/entry.ts`'s `models/list` step --
// but nothing in the web client ever SURFACED either; restyled by docs/plans/ui-mac-native-plan.md
// T6). It is a borderless chip in the composer's bottom row -- a provider monogram, the current
// model's name in semibold, a chevron -- that opens an upward popover listing the roster, a check
// beside the active row. Picking the ALREADY-active model just closes it, picking a DIFFERENT one
// stages an inline confirm strip, and only the confirm button's own click ever touches the store.
//
// A session's model is FIXED at creation (CLAUDE.md: `/model` starts a new session), and the chip
// says so where it matters -- in the popover's header and the confirm strip's sentence, and in the
// trigger's tooltip -- rather than in a permanent line of text beside it, which the compact row no
// longer has room for. There is no reasoning-effort picker and so no qualifier after the name
// (ui-mac-native-plan.md D5: Hephaestus has no such feature).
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
import { ICON_SIZE, ICON_STROKE, IconCheck, IconChevronDown } from "./icons";
import { MENU_KEYDOWN_LISTENER_OPTIONS } from "./menuModel";

/** Every fact one roster row renders, and nothing else -- traced straight back to
 * `ModelProfileView` plus the two badges the design calls out ("current"/"default"), so a test
 * can assert on each independently instead of parsing a rendered row back apart (the same
 * discipline `ui/sessionCard.ts`'s `SidebarRowFields` already applies). */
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
  /** The one letter in the chip's round provider glyph -- see {@link providerMonogram}. */
  readonly currentMonogram: string;
  readonly rows: readonly ModelRowFacts[];
}

/** The letter inside the chip's provider glyph: the first character of the current model's
 * dialect (`openai (ollama)` -> `O`, `anthropic` -> `A`), upper-cased. The roster carries a
 * dialect per model and nothing like a logo, so a monogram is the honest glyph -- it names the
 * provider family without this client shipping an icon set for providers it cannot enumerate.
 * `fallback` (the model's own name) stands in when the dialect is unknown or blank -- a session
 * whose model is not in the roster at all -- and `?` when even that is empty. Counts the first
 * code POINT, not the first UTF-16 unit, so a name led by an astral character is not cut in half. */
export function providerMonogram(dialect: string | null | undefined, fallback: string): string {
  const trimmedDialect = (dialect ?? "").trim();
  const source = trimmedDialect !== "" ? trimmedDialect : fallback.trim();
  const first = Array.from(source)[0];
  return first === undefined ? "?" : first.toUpperCase();
}

export function modelChipFacts(models: readonly ModelProfileView[], currentName: string): ModelChipFacts {
  const rows = models.map((m, i) => ({
    name: m.name,
    tag: m.model_tag,
    dialect: m.dialect,
    detail: m.model_tag === m.name ? m.dialect : `${m.model_tag} · ${m.dialect}`,
    isCurrent: m.name === currentName || m.model_tag === currentName,
    isDefault: i === 0,
  }));
  return {
    visible: models.length > 0,
    currentName,
    currentMonogram: providerMonogram(rows.find((row) => row.isCurrent)?.dialect, currentName),
    rows,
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

export interface ModelMenuProps {
  readonly facts: ModelChipFacts;
  readonly menu: ModelMenuState;
  /** A row's click -- the caller applies {@link pickModelRow} to its own state. */
  readonly onPickRow: (row: ModelRowFacts) => void;
  /** The confirm strip's "start new session" button. */
  readonly onConfirm: () => void;
  /** The confirm strip's "keep &lt;current&gt;" button. */
  readonly onCancel: () => void;
}

/** The popover itself, as a presentational component (props in, callbacks out) so
 * `ModelChip.test.ts` can render its markup statically with no DOM -- `ModelChip` below owns the
 * state, the listeners and the focus handling, this draws a `ModelMenuState`.
 *
 * Popover look (docs/plans/ui-mac-native-plan.md T6): page surface, a hairline border, 10px
 * radius, the popover shadow; 13px rows with the name in strong ink and the detail line 12px
 * muted; a check on the current row. Each row is a real `<button role="menuitemradio">`, so the
 * list is reachable by keyboard (Tab walks it, Enter/Space picks) -- it was mouse-only as a `div`.
 * The hooks the e2e suite reads (`data-model-menu`, `data-model-row`, `data-model-current`,
 * `data-model-confirm`) and the visible "current"/"default" badge text are unchanged. */
export function ModelMenu({ facts, menu, onPickRow, onConfirm, onCancel }: ModelMenuProps): ReactElement {
  return (
    <div
      data-model-menu
      role="menu"
      aria-label="model"
      className="absolute bottom-full left-0 z-20 mb-2 w-80 max-w-[calc(100vw-2rem)] overflow-hidden rounded-[10px] border border-rule bg-surface-page shadow-popover"
    >
      <div className="px-3 pt-2 pb-1 text-[11px] leading-[14px] text-muted">model — fixed per session</div>
      <div className="px-1 pb-1">
        {facts.rows.map((row) => {
          const badge = modelRowBadge(row);
          const staged = menu.pending === row.name;
          return (
            <button
              key={row.name}
              type="button"
              role="menuitemradio"
              aria-checked={row.isCurrent}
              data-model-row={row.name}
              data-model-current={row.isCurrent ? "true" : "false"}
              onClick={() => onPickRow(row)}
              className={
                "flex w-full items-center gap-2 rounded-[6px] px-2.5 py-1.5 text-left outline-none transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected focus-visible:bg-surface-selected " +
                (staged ? "bg-surface-selected" : "")
              }
            >
              <span className="flex min-w-0 flex-1 flex-col">
                <span className="flex min-w-0 items-baseline gap-1.5">
                  <span className="truncate text-[13px] leading-[18px] text-strong">{row.name}</span>
                  {badge !== "" ? <span className="shrink-0 text-[12px] leading-[16px] text-muted">{badge}</span> : null}
                </span>
                <span className="truncate text-[12px] leading-[16px] text-muted">{row.detail}</span>
              </span>
              {row.isCurrent ? <IconCheck size={ICON_SIZE} strokeWidth={ICON_STROKE} aria-hidden="true" className="shrink-0 text-strong" /> : null}
            </button>
          );
        })}
      </div>
      {menu.pending !== null ? (
        <div data-model-confirm className="flex flex-col gap-2 border-t border-rule bg-surface-well px-3 py-2.5">
          <p className="text-[12px] leading-[17px] text-muted">
            a session's model is fixed — switching to <span className="font-medium text-strong">{menu.pending}</span> starts a{" "}
            <span className="font-medium text-strong">new session</span> in this directory
          </p>
          <div className="flex gap-2">
            {/* Confirm = the filled accent primary (the same grammar as Send and the approval
                card's Allow once); cancel = a plain hairline secondary. */}
            <button
              type="button"
              onClick={onConfirm}
              className="h-[28px] shrink-0 rounded-full bg-accent px-3 text-[12px] font-medium whitespace-nowrap text-on-accent transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-accent-hover"
            >
              start new session
            </button>
            <button
              type="button"
              onClick={onCancel}
              className="h-[28px] min-w-0 truncate rounded-full border border-rule-strong px-3 text-[12px] text-body transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected"
            >
              keep {facts.currentName}
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

export function ModelChip({ models, currentModelName, onSwitchModel }: ModelChipProps): ReactElement | null {
  const facts = modelChipFacts(models, currentModelName);
  const [menu, setMenu] = useState<ModelMenuState>(initialModelMenuState);
  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  // Click-outside-to-close, and Esc-closes-before-Composer's-own-Esc (the task's own pin):
  // a document-level, CAPTURE-phase listener, attached ONLY while the menu is open, mirroring
  // `ui/ApprovalTakeover.tsx`'s own documented reasoning for why capture-phase is what
  // guarantees "checked before any other handler in the tree could see the key" regardless of
  // mount order -- `ui/Composer.tsx`'s own `handleKeyDown` is a bubble-phase listener on the
  // textarea, so `stopPropagation` here during capture keeps it from ever seeing this Escape at
  // all, the same way that file's own listener already keeps a running turn's Escape away from
  // this popover (moot in practice: the composer, and this chip with it, is unmounted entirely
  // during an approval takeover -- Task 13's own ruling -- so the two listeners never coexist).
  // `MENU_KEYDOWN_LISTENER_OPTIONS` is the shared, test-pinned `{ capture: true }` (`menuModel.ts`).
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
        // The keyboard user opened this from the trigger; hand focus back to it.
        triggerRef.current?.focus();
      }
    }
    document.addEventListener("mousedown", handlePointerDown);
    document.addEventListener("keydown", handleKeyDown, MENU_KEYDOWN_LISTENER_OPTIONS);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
      document.removeEventListener("keydown", handleKeyDown, MENU_KEYDOWN_LISTENER_OPTIONS);
    };
  }, [menu.open]);

  if (!facts.visible) {
    return null;
  }

  function handlePickRow(row: ModelRowFacts): void {
    const next = pickModelRow(row);
    setMenu(next);
    if (!next.open) {
      // Picking the model already running closes the menu; the row that held focus is gone, so
      // put it back on the trigger rather than letting it fall to the page.
      triggerRef.current?.focus();
    }
  }

  function handleConfirm(): void {
    if (menu.pending === null) {
      return; // unreachable from the rendered confirm strip (only shown when non-null) --
      // a defensive no-op rather than dispatching a bogus switch, mirroring this codebase's
      // "ignored rather than thrown" convention for a call that should not happen.
    }
    onSwitchModel(menu.pending);
    setMenu(confirmModelSwitch());
    triggerRef.current?.focus();
  }

  return (
    <div ref={containerRef} className="relative min-w-0">
      <button
        ref={triggerRef}
        type="button"
        data-model-chip
        aria-haspopup="menu"
        aria-expanded={menu.open}
        onClick={() => setMenu(toggleModelMenu(menu))}
        // Said once, here, instead of in permanent text beside the chip: the model is fixed for
        // the life of a session, and choosing another starts a new one.
        title="model — fixed for this session; switching starts a new session"
        // The borderless chip look it shares with `ui/ModeChip.tsx`'s trigger: 28px, fully round,
        // 12px, filling on hover (and while open). `max-w-full` + the name's `truncate` keep a long
        // model tag from pushing the rest of the row out of the card.
        className={
          "flex h-[28px] max-w-full items-center gap-1.5 rounded-full px-2 text-[12px] transition-colors duration-(--dur-fast) ease-(--ease) hover:bg-surface-selected " +
          (menu.open ? "bg-surface-selected" : "")
        }
      >
        {/* The provider glyph: a 16px ring around the dialect's first letter -- the very glyph the
            sidebar's session cards draw (`ui/Sidebar.tsx`: 16px, `--rule-strong`, 10px semibold),
            so the two read as one; only the ink differs (`text-body` here, beside the name; muted
            on a card). `aria-hidden` -- the model's name beside it is the button's accessible
            name, and a stray "O" in front of it would be read as part of it. */}
        <span
          aria-hidden="true"
          className="flex h-[16px] w-[16px] shrink-0 items-center justify-center rounded-full border border-rule-strong text-[10px] leading-none font-semibold text-body"
        >
          {facts.currentMonogram}
        </span>
        <span className="min-w-0 truncate font-semibold text-strong">{facts.currentName}</span>
        <IconChevronDown
          size={12}
          strokeWidth={ICON_STROKE}
          aria-hidden="true"
          // Flips to point back down at an open, upward popover: a state change, not a hover scale.
          className={"shrink-0 text-muted transition-transform duration-(--dur-fast) ease-(--ease) " + (menu.open ? "rotate-180" : "")}
        />
      </button>
      {/* After the trigger in DOM order, so Tab from the chip walks into the rows; it is
          absolutely positioned above the chip either way. */}
      {menu.open ? (
        <ModelMenu facts={facts} menu={menu} onPickRow={handlePickRow} onConfirm={handleConfirm} onCancel={() => setMenu(cancelModelSwitch(menu))} />
      ) : null}
    </div>
  );
}
