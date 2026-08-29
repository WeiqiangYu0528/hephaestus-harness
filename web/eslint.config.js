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
    files: ["vite.config.ts", "vitest.config.ts", "playwright.config.ts"],
    languageOptions: {
      globals: globals.node,
    },
  },
  {
    // Every file under `web/tests/` runs under Node, not the browser (harness.ts/
    // global-setup.ts spawn a real process; the specs drive a real Playwright `Page`).
    files: ["tests/**/*.{ts,tsx}"],
    languageOptions: {
      globals: globals.node,
    },
    rules: {
      // `react-hooks/rules-of-hooks` false-positives on Playwright's OWN fixture API, whose
      // second parameter is conventionally named `use` (`tests/harness.ts`'s `daemon` fixture:
      // `async ({}, use) => { ... await use(handle); ... }`) -- the rule pattern-matches on the
      // identifier name alone and cannot tell a Playwright fixture from a React hook. Nothing
      // under `web/tests/` is a React component or hook, so the whole `react-hooks` rule set is
      // inert here by construction; this just stops it from producing a false positive.
      "react-hooks/rules-of-hooks": "off",
    },
  },
  {
    // Task 8, Constraint 23: the Playwright SPECS have NO sleeps. `page.waitForTimeout` and a
    // bare `setTimeout` used to wait out an application state are banned -- five OTHER
    // mechanisms replace them (the approver blocking the turn, a keep-polling scripted
    // provider, Playwright's own auto-retrying assertions against `data-*`, real external
    // wakeups, and a real process kill for transport loss), and a spec reaching for a sixth is
    // a plan defect to raise, not a lint exception to add. Scoped to `tests/e2e/**` -- the specs
    // themselves -- and deliberately NOT `tests/harness.ts`/`tests/global-setup.ts`: the
    // harness's own bounded-deadline "signal, then kill" teardown (spec §10.2's own words) is a
    // process-lifecycle escalation racing a real `exit` event against a hard deadline, not a
    // test polling for application state with a sleep -- see `harness.ts`'s own comment on its
    // one `setTimeout` call for why that one case is not the anti-pattern this rule exists to
    // catch. `setTimeout` for a RETRY is separately banned everywhere outside `src/runtime/` by
    // `scripts/check_boundaries.py`'s `FORBIDDEN_OUTSIDE_RUNTIME` (a Python-side check that
    // never walks `web/tests/`, since it sits outside `web/src/` entirely) -- this rule is what
    // makes the discipline visible to `eslint .` for the one directory that script cannot see.
    files: ["tests/e2e/**/*.{ts,tsx}"],
    rules: {
      "no-restricted-syntax": [
        "error",
        {
          selector: "CallExpression[callee.property.name='waitForTimeout']",
          message:
            "page.waitForTimeout is banned under web/tests/e2e/ (Global Constraint 23): drive the exchange, don't wait it out. See spec §10.3's five mechanisms.",
        },
        {
          selector: "CallExpression[callee.name='setTimeout']",
          message:
            "a bare setTimeout is banned under web/tests/e2e/ (Global Constraint 23): drive the exchange, don't wait it out. See spec §10.3's five mechanisms.",
        },
      ],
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
