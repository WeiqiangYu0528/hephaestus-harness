// The ONE React binding (Global Constraint 20: "`useSyncExternalStore` as the only React
// binding"). Everything else in `ui/` reads state via this hook and dispatches intents via
// `store.dispatch` -- never a wire frame, never a transport (Constraint 17).
import { useSyncExternalStore } from "react";

import type { AppState, Store } from "../runtime/store";

export function useStore(store: Store): AppState {
  return useSyncExternalStore(store.subscribe, store.getSnapshot);
}
