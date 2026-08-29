// Flat config (ESLint 10). `switch-exhaustiveness-check` and the `dangerouslySetInnerHTML` ban
// land in Task 5 (Constraint 16(c), Constraint 22); the `waitForTimeout` ban under
// `web/tests/` lands in Task 8. Task 1 wires the skeleton: the recommended JS + TypeScript
// rules, and `eslint-plugin-react-hooks`'s flat recommended config, scoped to `**/*.{ts,tsx}`
// so `eslint.config.js` itself and `scripts/*.mjs` are not run through TypeScript-only rules.
//
// No `eslint-plugin-react-refresh`: it is not in `WEB_EXTERNAL`'s seed (web-client-plan.md
// Task 1), so it is not installed — Constraint 13 forbids adding a dependency the plan did not
// list, even one this common in a bare Vite React scaffold.
import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  { ignores: ["dist/**"] },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [js.configs.recommended, tseslint.configs.recommended, reactHooks.configs.flat.recommended],
    languageOptions: {
      ecmaVersion: 2023,
      globals: globals.browser,
    },
  },
  {
    // Vite's and Vitest's own config files run under Node, not the browser.
    files: ["vite.config.ts", "vitest.config.ts"],
    languageOptions: {
      globals: globals.node,
    },
  },
);
