import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import "./index.css";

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

// A DOM attribute, not merely a closed-over variable, so Task 9's non-fatal build-stamp check
// ("does the daemon's server_version differ from the build-id compiled into this bundle") has
// something to read without this file growing a second export.
rootElement.dataset.buildId = buildId;

// Task 1 ships no screen yet (`ui/App.tsx` lands in Task 7) — this renders nothing, on purpose,
// which is this task's own Done criterion.
createRoot(rootElement).render(<StrictMode></StrictMode>);
