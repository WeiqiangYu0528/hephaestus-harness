// Flat config (ESLint 10). Task 1 wires the skeleton: the recommended JS + TypeScript rules,
// and `eslint-plugin-react-hooks`'s flat recommended config, scoped to `**/*.{ts,tsx}` so
// `eslint.config.js` itself and `scripts/*.mjs` are not run through TypeScript-only rules.
// Task 5 adds `switch-exhaustiveness-check` (Constraint 16(c)) and the `dangerouslySetInnerHTML`
// ban (Constraint 22); the `waitForTimeout` ban under `web/tests/` lands in Task 8.
//
// No `eslint-plugin-react-refresh`: it is not in `WEB_EXTERNAL`'s seed (web-client-plan.md
// Task 1), so it is not installed — Constraint 13 forbids adding a dependency the plan did not
// list, even one this common in a bare Vite React scaffold.
import js from "@eslint/js";
import reactHooks from "eslint-plugin-react-hooks";
import globals from "globals";
import tseslint from "typescript-eslint";

export default tseslint.config(
  {
    // `dist/**` is the build output; `eslintFixtures/*.fixture.ts` are deliberate ESLint-rule
    // violations proving a rule actually fires (Constraint 16(c)'s "Done" criterion) --
    // `wire/eslintFixtures.test.ts` lints them directly via the ESLint Node API with
    // `ignore: false`, which overrides this list for that one call, so the fixtures still get
    // linted -- just not as part of the ordinary `eslint .` pass this config governs.
    ignores: ["dist/**", "src/**/eslintFixtures/*.fixture.ts"],
  },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [js.configs.recommended, tseslint.configs.recommended, reactHooks.configs.flat.recommended],
    languageOptions: {
      ecmaVersion: 2023,
      globals: globals.browser,
    },
    rules: {
      // Constraint 22: no HTML sink exists. Matches both the JSX prop form and the object
      // (`React.createElement`) form, since both ultimately set the same DOM property.
      "no-restricted-syntax": [
        "error",
        {
          selector: "JSXAttribute[name.name='dangerouslySetInnerHTML'], Property[key.name='dangerouslySetInnerHTML']",
          message:
            "dangerouslySetInnerHTML is banned (Global Constraint 22): no HTML sink exists in this client.",
        },
      ],
    },
  },
  {
    // Vite's and Vitest's own config files run under Node, not the browser.
    files: ["vite.config.ts", "vitest.config.ts"],
    languageOptions: {
      globals: globals.node,
    },
  },
  {
    // Constraint 16(c): `switch-exhaustiveness-check` needs type-aware linting
    // (`parserOptions.projectService`), which needs a real `tsconfig` program behind it — wired
    // for `web/src/**` only, per the coordinator's Batch W3 addendum #4, so config files
    // (`eslint.config.js`, `vite.config.ts`, `vitest.config.ts`) and `scripts/*.mjs` never enter
    // the type-aware program (they are not under `src/`, so this block never matches them).
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    rules: {
      "@typescript-eslint/switch-exhaustiveness-check": "error",
    },
  },
);
