import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

// System fonts (docs/plans/ui-mac-native-plan.md — the macOS-native restyle, T2): the three
// self-hosted @fontsource webfonts (Bricolage Grotesque Variable, IBM Plex Sans, IBM Plex Mono)
// are gone, superseded by the OS's own San Francisco stack declared directly in `index.css`'s
// `@theme static` block (`--font-display`/`--font-body`/`--font-label`/`--font-mono`) — no
// webfont file to ship, no runtime import here at all, nothing to self-host.
import "./index.css";
import { fetchBlob } from "./runtime/blobs";
import { ConnectionRuntime, clientIdentity, openSocket, socketUrl, subprotocols } from "./runtime/connection";
import type { Socket } from "./runtime/connection";
import { performEffect } from "./runtime/effects";
import { requestProjectMenu } from "./runtime/projectMenu";
import { projectMenuOffered, readSecret } from "./runtime/secret";
import { isControlMethod } from "./runtime/slot";
import { createStore } from "./runtime/store";
import type { ConnectAttempt } from "./runtime/supervisor";
import { Supervisor, realClock } from "./runtime/supervisor";
import { wireWakeups } from "./runtime/wakeups";
import { App } from "./ui/App";
import { applyTheme, loadTheme } from "./ui/theme";
import { assertNever } from "./wire/assertNever";

// No-flash boot (Settings sheet, maintainer requirement 2026-08-30): apply the persisted theme
// override to `<html>` BEFORE React's first render, so a reload never paints one theme and then
// snaps to another a frame later. Guarded on top of `loadTheme`/`applyTheme`'s own internal
// try/catch (`ui/theme.ts`) -- belt and braces at the one call site nothing downstream could
// recover from if it threw before `#root` even resolves.
try {
  applyTheme(loadTheme());
} catch {
  // A private window, or a hostile embedding: the boot must never block on theme restoration.
}

// The build stamp (spec §2.3): the short git rev plus the Vite build timestamp, computed once
// in `vite.config.ts` and exposed here via Vite's ordinary `import.meta.env.VITE_*` mechanism.
// Read through a cast rather than an ambient `ImportMetaEnv` augmentation — a second file this
// task's own list does not ask for — since Vite's own `vite/client` types already carry an
// index signature permissive enough that the cast is the only thing actually doing work here.
const buildId = (import.meta.env as Record<string, string | undefined>).VITE_BUILD_ID ?? "unknown";

const rootElement = document.getElementById("root");
if (!rootElement) {
  throw new Error("#root element is missing from index.html");
}

// A DOM attribute, not merely a closed-over variable, so a later task's non-fatal build-stamp
// check ("does the daemon's server_version differ from the build-id compiled into this bundle")
// has something to read without this file growing a second export.
rootElement.dataset.buildId = buildId;

// The secret lives in memory only (Global Constraint 1) -- read, and the hash stripped, BEFORE
// the first render, exactly once (`runtime/secret.ts`'s own contract).
const secret = readSecret();

// `supervisor` is `null` for the lifetime of a tab loaded with no usable `#k=` -- Global
// Constraint 1: no socket opens with no secret, so there is nothing for a supervisor to
// schedule, and `runtime/supervisor.ts`'s own `connect` seam never runs. The "Retry now" button
// spec §8.4's `cannot_connect` banner always offers is, in this one case, honestly a no-op: a
// page that never had a secret cannot manufacture one from inside the tab (the secret rides
// `location.hash`, already stripped and gone).
let supervisor: Supervisor | null = null;

/** The ONE runtime a `send_request` effect writes to -- the currently live attempt, if any.
 * Task 9's `Supervisor` already tracks "the current attempt" internally (`this.current`); this
 * is the same single-transport-at-a-time discipline (Global Constraint 17) applied to the one
 * extra thing `main.tsx` itself needs a handle on: somewhere for `EffectContext.sendRequest` to
 * call `.send` on. Set the instant a new attempt is constructed (mirroring `Supervisor`'s own
 * "a fresh attempt is THE current one" rule) and cleared on that same attempt's close. */
let currentRuntime: ConnectionRuntime | null = null;

const store = createStore((effect) => {
  performEffect(effect, {
    reconnect: () => supervisor?.retryNow(),
    sendRequest: (body) => currentRuntime?.send(body),
    // Task 13/14's own small necessary widening of this file (neither task's own file list
    // names `main.tsx`, but Constraint 17 -- "components never construct transports... one
    // construction site" -- leaves this composition root as the only place that can reach
    // `ConnectionRuntime.sendControl` at all): the CONTROL path's send, never refused by an
    // occupied slot (Global Constraint 7).
    sendControl: (body) => currentRuntime?.sendControl(body),
    // gui.md §8 item 7 (batch G2): the ONE call site that turns a `fetch_blob` effect into a
    // real `runtime/blobs.ts` fetch. `secret` is never `null` here in practice -- a `fetch_blob`
    // effect is only ever emitted from `stream_event`/`paste_image`, both unreachable before a
    // real `connected` handshake, which itself never happens with no secret (Global Constraint
    // 1, this file's own comment above) -- but the guard stays honest rather than asserting it.
    fetchBlob: (hash) => {
      if (secret === null) {
        return;
      }
      fetchBlob(hash, secret)
        .then((objectUrl) => store.dispatch({ type: "blob_fetched", hash, objectUrl }))
        .catch(() => store.dispatch({ type: "blob_fetch_failed", hash }));
    },
    // The `Session log ⤓` export's own effect (observability.md §4.7, observability-plan.md
    // Task 5): the ONE `Blob`/`URL.createObjectURL`/anchor call site in the client (Global
    // Constraint 17 -- `ui/` may not construct either itself). The object URL is revoked in a
    // `finally` so a failed/blocked click (a popup-blocked download, say) never leaks it.
    downloadText: (filename, mimeType, text) => {
      const url = URL.createObjectURL(new Blob([text], { type: mimeType }));
      try {
        const anchor = document.createElement("a");
        anchor.href = url;
        anchor.download = filename;
        anchor.click();
      } finally {
        URL.revokeObjectURL(url);
      }
    },
  });
});

/** Task 9's one production adapter from a real `ConnectionRuntime` to `Supervisor`'s narrower
 * `ConnectAttempt` seam (Global Constraint 17: one transport at a time, one construction site).
 * Task 10/11 extend `onRouted`, a no-op through Task 9: a `stream/event` notification becomes a
 * `stream_event` AppEvent, and a reply becomes an `rpc_reply` one -- the reducer decides whether
 * a given reply is the entry sequence's next step or `turn/submit`'s answer (only one ordinary
 * request is ever in flight, Global Constraint 7). `onBadFrame` stays the honest no-op it was:
 * a rendered error banner is a later task's own file (Constraint 26). */
function connectAttempt(sessionSecret: string): ConnectAttempt {
  const socket: Socket = openSocket(socketUrl(location), subprotocols(sessionSecret));
  const result: {
    handshake: ConnectAttempt["handshake"];
    onOpen: ConnectAttempt["onOpen"];
    onClose: ConnectAttempt["onClose"];
    close: ConnectAttempt["close"];
  } = {
    handshake: undefined as unknown as ConnectAttempt["handshake"],
    onOpen: null,
    onClose: null,
    close: () => {},
  };
  const runtime = new ConnectionRuntime(
    socket,
    {
      onOpen: () => result.onOpen?.(),
      onRouted: (routed) => {
        if (routed.type === "notification") {
          switch (routed.value.method) {
            case "stream/event":
              store.dispatch({ type: "stream_event", event: routed.value.params.event });
              return;
            case "turn/progress":
              store.dispatch({ type: "turn_progress", ...routed.value.params });
              return;
            case "approval/request":
              store.dispatch({
                type: "approval_request",
                approval: routed.value.params.approval,
                session: routed.value.params.session,
                request: routed.value.params.request,
              });
              return;
            case "approval/resolved":
              store.dispatch({
                type: "approval_resolved_notification",
                approval: routed.value.params.approval,
                session: routed.value.params.session,
              });
              return;
            // The ask_user spec (2026-10-06): the question card's two notifications, the
            // approval pair's twins.
            case "question/request":
              store.dispatch({
                type: "question_request",
                question: routed.value.params.question,
                session: routed.value.params.session,
                questions: routed.value.params.questions,
              });
              return;
            case "question/resolved":
              store.dispatch({
                type: "question_resolved_notification",
                question: routed.value.params.question,
                session: routed.value.params.session,
              });
              return;
            default:
              assertNever(routed.value);
          }
          return;
        }
        if (routed.type === "reply") {
          // Task 13/14's own small necessary widening of this file: a reply's `pending.method`
          // is how a CONTROL reply is told apart from an ORDINARY one -- `Slot.route` (Global
          // Constraint 7) already matched the main slot or the control list before handing this
          // back, but it does not itself carry which list matched, only the method name that
          // was in it. `isControlMethod` is `client.rs:1150-1152`'s own control-method set (plus
          // `question/respond`), already ported to `runtime/slot.ts` for `Slot` itself to use
          // the same way.
          if (isControlMethod(routed.pending.method)) {
            store.dispatch({ type: "control_reply", ...routed.pending, outcome: routed.outcome });
          } else {
            store.dispatch({ type: "rpc_reply", outcome: routed.outcome });
          }
          return;
        }
        // `Stray`: a response naming an id this client never sent, or already resolved.
        // Rendered as a banner is a later task's own file (Constraint 26); logged loudly in the
        // meantime (Constraint 6: never silently dropped).
        console.warn(`[hephaestus] stray response: ${String(routed.response.id)}`);
      },
      onBadFrame: () => {
        // Rendered as an error banner by a later task (Constraint 6: never dropped). Out of
        // this batch's scope fence.
      },
      onClose: (code, reason) => {
        if (currentRuntime === runtime) {
          currentRuntime = null;
        }
        result.onClose?.(code, reason);
      },
    },
    clientIdentity(buildId),
  );
  currentRuntime = runtime;
  result.handshake = runtime.handshake;
  result.close = () => runtime.close();
  return result;
}

if (secret === null) {
  // gateway-crate.md §5.6: a page loaded with no usable `#k=` gets the "run `hephaestus gui`"
  // notice, not a connection attempt against a URL with no credentials to offer -- and, per
  // Global Constraint 1, no socket opens at all: `supervisor` is never constructed.
  store.dispatch({
    type: "connection_status",
    status: { type: "cannot_connect", reason: "no session secret in the URL — run `hephaestus gui`" },
  });
} else {
  supervisor = new Supervisor({
    clock: realClock(),
    random: () => Math.random(),
    isOnline: () => navigator.onLine,
    connect: () => connectAttempt(secret),
    ownBuildId: buildId,
    onStatus: (status) => store.dispatch({ type: "connection_status", status }),
    onConnected: (connected) => store.dispatch({ type: "connected", connected }),
    onNotice: (message) => {
      // No transcript/notice surface exists yet (a later task's own scope, Global Constraint
      // 26) -- `console.warn` is the honest placeholder: never silently dropped (Constraint 10).
      console.warn(`[hephaestus] ${message}`);
    },
    onBuildStampMismatch: (found) => {
      // spec §4.2, maintainer ruling 2026-08-30: non-fatal -- keep working. Unlike the
      // pre-ruling placeholder this replaces, a real banner exists now
      // (`ui/BuildStampBanner.tsx`, driven by `AppState.buildStampStale`) -- the console line
      // and DOM attribute stay too, for a human inspecting the page directly.
      console.warn(
        `[hephaestus] a newer version of this app's daemon is running: this tab was built as ` +
          `${buildId}, the daemon now reports ${found} -- reload this page`,
      );
      document.documentElement.dataset.buildStampMismatch = "true";
      store.dispatch({ type: "build_stamp_mismatch" });
    },
  });
  supervisor.start();

  wireWakeups({
    onNetworkOnline: () => supervisor?.wake("online"),
    onNetworkOffline: () => supervisor?.goOffline(),
    onVisible: () => supervisor?.wake("visible"),
  });
}

// The sidebar's project button (web-client.md §6.2) needs two things from `runtime/`: whether the Mac
// app offered its native project menu (`&project-menu=1` in the launch fragment) and the function
// that asks for it. They are handed to `App` as props from here, the composition root, because `ui/`
// may reach only `runtime/store` (`scripts/check_boundaries.py`) and the module holding the fragment
// also holds the auth secret. `projectMenuOffered()` runs after `readSecret()` above, though either
// order is safe: `secret.ts` does ONE read and ONE strip for both exports, whichever is called first.
createRoot(rootElement).render(
  <StrictMode>
    <App store={store} projectMenuOffered={projectMenuOffered()} onRequestProjectMenu={requestProjectMenu} />
  </StrictMode>,
);
