import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./index.css";
import { ConnectionRuntime, clientIdentity, openSocket, socketUrl, subprotocols } from "./runtime/connection";
import type { Socket } from "./runtime/connection";
import { performEffect } from "./runtime/effects";
import { readSecret } from "./runtime/secret";
import { createStore } from "./runtime/store";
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

const store = createStore((effect) => {
  performEffect(effect, { reconnect: connect });
});

let runtime: ConnectionRuntime | null = null;

function connect(): void {
  if (secret === null) {
    // gateway-crate.md §5.6: a page loaded with no usable `#k=` gets the "run `hephaestus gui`"
    // notice, not a connection attempt against a URL with no credentials to offer.
    store.dispatch({
      type: "connection_status",
      status: { type: "cannot_connect", reason: "no session secret in the URL — run `hephaestus gui`" },
    });
    return;
  }

  runtime?.close();

  const socket: Socket = openSocket(socketUrl(location), subprotocols(secret));
  const nextRuntime = new ConnectionRuntime(
    socket,
    {
      onRouted: () => {
        // Task 9+ (the chat projection, the supervisor) wires real handling; nothing in this
        // batch's scope (Tasks 5-7: the shell renders the banner, the data-* root, and an empty
        // transcript, per its own fence) consumes post-handshake traffic yet.
      },
      onBadFrame: () => {
        // Rendered as an error banner by a later task (Constraint 6: never dropped). Out of
        // this batch's scope fence.
      },
      onClose: (code, reason) => {
        store.dispatch({
          type: "connection_status",
          status: { type: "cannot_connect", reason: `connection closed (${code}) ${reason || "no reason given"}` },
        });
      },
    },
    clientIdentity(buildId),
  );
  runtime = nextRuntime;

  void nextRuntime.handshake.then((outcome) => {
    switch (outcome.type) {
      case "connected":
        store.dispatch({ type: "connection_status", status: { type: "connected" } });
        return;
      case "version_mismatch":
        store.dispatch({
          type: "connection_status",
          status: {
            type: "cannot_connect",
            reason: `protocol version mismatch: this build speaks ${outcome.expected}, the server speaks ${outcome.found}`,
          },
        });
        return;
      case "rejected":
        store.dispatch({
          type: "connection_status",
          status: { type: "cannot_connect", reason: outcome.error.message },
        });
        return;
      case "malformed":
        store.dispatch({
          type: "connection_status",
          status: { type: "cannot_connect", reason: outcome.detail },
        });
    }
  });
}

connect();

createRoot(rootElement).render(
  <StrictMode>
    <App store={store} />
  </StrictMode>,
);
