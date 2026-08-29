import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./index.css";
import { ConnectionRuntime, clientIdentity, openSocket, socketUrl, subprotocols } from "./runtime/connection";
import type { Socket } from "./runtime/connection";
import { performEffect } from "./runtime/effects";
import { readSecret } from "./runtime/secret";
import { createStore } from "./runtime/store";
import type { ConnectAttempt } from "./runtime/supervisor";
import { Supervisor, realClock } from "./runtime/supervisor";
import { wireWakeups } from "./runtime/wakeups";
import { App } from "./ui/App";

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

const store = createStore((effect) => {
  performEffect(effect, { reconnect: () => supervisor?.retryNow() });
});

/** Task 9's one production adapter from a real `ConnectionRuntime` to `Supervisor`'s narrower
 * `ConnectAttempt` seam (Global Constraint 17: one transport at a time, one construction site).
 * `onRouted`/`onBadFrame` stay the same honest no-ops Tasks 5-7 left them as -- Task 9's own
 * scope fence has no chat projection or session to hand them to yet. */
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
      onRouted: () => {
        // Task 9+ (the chat projection, approvals) wires real handling; nothing in this
        // batch's scope (Tasks 5-9: the shell, the connection, the supervisor) consumes
        // post-handshake traffic yet.
      },
      onBadFrame: () => {
        // Rendered as an error banner by a later task (Constraint 6: never dropped). Out of
        // this batch's scope fence.
      },
      onClose: (code, reason) => result.onClose?.(code, reason),
    },
    clientIdentity(buildId),
  );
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
    onStatus: (status) => store.dispatch({ type: "connection_status", status }),
    onNotice: (message) => {
      // No transcript/notice surface exists yet (a later task's own scope, Global Constraint
      // 26) -- `console.warn` is the honest placeholder: never silently dropped (Constraint 10).
      console.warn(`[hephaestus] ${message}`);
    },
    onBuildStampMismatch: (found, firstObserved) => {
      // spec §4.2: non-fatal -- keep working. No dedicated banner component exists for this
      // yet (Constraint 26: not this task's file list), so the loudest honest signal available
      // without inventing new AppState is a console warning plus a DOM attribute a later task
      // (or a human inspecting the page) can act on.
      console.warn(
        `[hephaestus] a newer version of this app's daemon is running: this tab first connected to ` +
          `server_version ${firstObserved}, a reconnect now reports ${found} -- reload this page`,
      );
      document.documentElement.dataset.buildStampMismatch = "true";
    },
  });
  supervisor.start();

  wireWakeups({
    onNetworkOnline: () => supervisor?.wake("online"),
    onNetworkOffline: () => supervisor?.goOffline(),
    onVisible: () => supervisor?.wake("visible"),
  });
}

createRoot(rootElement).render(
  <StrictMode>
    <App store={store} />
  </StrictMode>,
);
