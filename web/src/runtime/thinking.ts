// The thinking-level rule the reducer and the picker share (the T4b brief; `turn/submit`'s
// `effort`, `ModelProfileView.efforts` / `default_effort`).
//
// WHY THIS LIVES IN `runtime/` AND NOT BESIDE THE PICKER: the reducer builds every `turn/submit` --
// five sites, three of them outside any UI event (a draft typed before the session was ready, a
// queued line draining, a skill invocation) -- so it has to apply "does the session's model still
// list this level?" itself, and `runtime/` may not import `ui/` (`scripts/check_boundaries.py`'s
// `WEB_LAYERS`). The picker (`ui/thinkingModel.ts`, through `runtime/store.ts`) applies the very same
// function to what it draws, so what the chip says and what the wire carries cannot drift apart.
//
// A level is an opaque string here. The server owns the vocabulary (the roster says which names a
// model takes); the client keeps no list of its own, and the only thing it knows about a name is how
// to show it (`ui/thinkingModel.ts`'s `effortLabel`).
import type { ModelProfileView } from "../wire/generated/ModelProfileView";
import { resolveModel } from "./commands";

/** What the picker is told about the active session: the roster's facts for its model, and the choice
 * stored for it. Built by `runtime/reducer.ts`'s `thinkingViewFor`, which returns `null` -- no picker
 * -- when the model lists no levels. */
export interface ThinkingView {
  /** `ModelProfileView.efforts` for the session's model, in the order the roster lists them. Never
   * empty: a model that lists none has no view at all. */
  readonly efforts: readonly string[];
  /** `ModelProfileView.default_effort`: what the model does when a turn names no level, when the
   * roster knows. Not necessarily one of {@link efforts} (the roster says it is shown as-is). */
  readonly defaultEffort: string | null;
  /** The level the person chose for this session, as stored; `null` is Default. NOT checked against
   * {@link efforts} -- the roster can change after the choice was made, so read it through
   * {@link effortInForce}. */
  readonly chosen: string | null;
}

/** The level a turn may actually carry: `chosen` while the model's `efforts` still lists it,
 * otherwise `null` (Default). A stale choice -- the roster changed under it, or the stored level was
 * for another model -- falls back to Default silently; the server refuses a level its model does not
 * list (`-32602`), so sending one anyway would turn a harmless leftover into a failed turn.
 *
 * Called with the model's `efforts` and nothing else on purpose: "no levels" is `[]`, which turns
 * every choice into Default, so a model without levels can never be sent one. */
export function effortInForce(chosen: string | null, efforts: readonly string[]): string | null {
  return chosen !== null && efforts.includes(chosen) ? chosen : null;
}

/** The session's model in the roster, resolved the way the SERVER resolves it when it checks a
 * `turn/submit`'s `effort` (`Server::effort_refusal`, itself `resolve_profile`'s rule): an empty
 * or `"none"` model is the roster's first entry (the default profile), else the entry whose
 * `name` (the selection key `SessionSummary::model` reads back) matches, else the one whose
 * `model_tag` does. The picker and the server's check must read the SAME list, or the chip could
 * offer a level the server refuses -- or hide one it would accept. `null` when the roster does
 * not name the model; such a session has no levels, so no chip and `effort: null`. */
export function modelOfSession(models: readonly ModelProfileView[], model: string): ModelProfileView | null {
  if (model === "" || model === "none") {
    return models[0] ?? null;
  }
  return resolveModel(models, model);
}
