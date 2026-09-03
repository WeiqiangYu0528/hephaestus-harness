// skills-plan.md Task 17's own Playwright flow: a skill invocation end to end, against a REAL
// `scripted_daemon` subprocess (Global Constraint 23: no code path here is scripted or mocked
// beyond the model itself) reading a REAL directory tree on disk. Mirrors `todo.spec.ts`'s own
// shape (that file's header doc names itself as this task's precedent): small `submit*` helpers,
// `readMethodLog` for the wire-side proof, one `test.describe` per flow.
//
// THE FIXTURE: `<cwd>/.hephaestus/skills/code-review/SKILL.md`, written by this file to a fresh
// temp directory BEFORE `spawnDaemon` is ever called (`spawnDaemon`'s new `cwd` option,
// `web/tests/harness.ts`) -- `LiveSkillSource::index`/`read_body`
// (`crates/server/src/dispatch.rs`, wired into `crates/gateway/examples/scripted_daemon.rs`'s
// `QueueIngredients` this task) scan whatever is REALLY on disk, fresh, at
// `session/create`/`turn/submit` time (skills.md §4.5), so this is a real frontmatter parse, a
// real `$ARGUMENTS` substitution, and a real `<skill name="…" path="…">` wrap -- nothing here is
// a stand-in for the file format or the expansion.
//
// THE COMPOSER, as actually landed (re-verified against the source while writing this file --
// its own wiring changed mid-task, from unwired to fully wired, so this doc describes the
// CURRENT mechanics, not an assumption): `web/src/ui/Composer.tsx`'s `/` menu opens the instant
// the draft starts with `/` (`menuQueryFor`, keyed on the FIRST whitespace token only), and
// while it has at least one selectable row, Enter PICKS the highlighted row instead of
// submitting (`handleKeyDown`'s menu-first branch, checked ahead of the plain-Enter submit
// branch). For the query `"skill"` (from typing `/skill code-review …` OR `/skill nope`), the
// ONLY matching row is the built-in `/skills` (`SkillMenu.tsx`'s own `builtinMenuEntries`
// deliberately excludes `/skill` itself -- "that form takes a required name no bare pick can
// supply" -- so `"skill".startsWith("skill")` never matches a `/skill` row, only `/skills`, plus
// any skill whose OWN name starts with `"skill"`, which `code-review` does not) -- so a bare
// `fill()` + `Enter` on `/skill code-review src/auth.rs` silently REPLACES the draft with
// `/skills ` instead of submitting anything (reproduced once while writing this file, saved in
// this task's own report). Escape dismisses the menu WITHOUT touching the draft
// (`setMenuDismissed(true)`, no `preventDefault` on the text), so `{ fill, Escape, Enter }` is
// the reliable way to submit a `/`-prefixed line whose first token matches a live row --
// {@link submitSlashCommand} below.
//
// TRANSCRIPT RENDERING, also verified against the current source: a `UserOrigin::Skill` prelude
// message projects through `projection/chat.ts`'s `applySurface` exactly like every other
// non-`human`/`steer` origin -- `{ kind: "origin_note", origin: "skill", text, images }` -- and
// `ui/Transcript.tsx` has a dedicated `SkillOriginNote` component for it: COLLAPSED by default,
// `data-chat-kind="origin_note"` `data-origin="skill"` on the outer `listitem`, with a
// `<button aria-label="toggle skill: <name> (<size>)">` eyebrow (`▸`/`▾`) that reveals the full,
// sanitized body only on click -- every OTHER origin (`project_instructions`/`synthetic`/
// `follow_up`) still keeps the always-expanded generic treatment. So this spec locates
// `[data-origin="skill"]`, asserts its COLLAPSED label first (present without any click), then
// clicks the toggle button and asserts the `<skill name="code-review" …>` wrapper, the marker
// line and the substituted arguments only become visible after that click.
//
// TWO TESTS, since `[data-skill-menu]` DOES exist (`ui/SkillMenu.tsx`, checked by reading
// `web/src/ui` before writing this file, per this task's own instructions): the first drives the
// canonical, always-available `/skill <name> [args]` form directly; the second opens the `/`
// menu with an empty query, asserts the `code-review` row and its frontmatter description are
// listed, picks it (the sugar fill `/code-review `, `SkillMenu.tsx`'s own `fillTextFor` --
// `code-review` collides with no built-in verb), and completes the submission through that
// picked, un-prefixed form.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, readMethodLog, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const SKILL_INVOCATION_PLAN = join(HERE, "..", "plans", "skill-invocation.json");

/** The scripted assistant reply `plans/skill-invocation.json` gives the one turn this fixture
 * lets run -- named once so the "assistant reply landed" assertion and this file's own header
 * doc comment can't drift apart. */
const ASSISTANT_REPLY = "Reviewed the skill body and the substituted arguments.";

/** A byte string inside the fixture's `SKILL.md` body that is NOT the frontmatter, NOT
 * `$ARGUMENTS`, and appears nowhere else this daemon ever emits -- proof that the EXPANDED BODY
 * (not merely the skill's name) reached the transcript. */
const MARKER = "MARKER-CODE-REVIEW-BODY-9f3c";

const ARGUMENTS_TEXT = "src/auth.rs";

const SKILL_DESCRIPTION = "Review a diff for correctness bugs and reuse cleanups.";

/** Builds `<dir>/.hephaestus/skills/code-review/SKILL.md` -- rank 0 of skills.md §3.1's six
 * ranked roots, `<project_root(cwd)>/.hephaestus/skills/`. `dir` itself is never a git
 * repository (this function never `git init`s it, unlike `spawnDaemon`'s own `workspace: "git"`
 * option), so `tools::roots::project_root(fs, dir)` falls back to `dir` itself (no `.git`
 * ancestor to find) -- exactly the `<cwd>/.hephaestus/skills/…` layout skills-plan.md Task 17's
 * own brief specifies, with no surprise ancestor directory in the way. The body deliberately
 * contains BOTH a marker line only this fixture would emit AND a `$ARGUMENTS` placeholder, so
 * one assertion proves the real body was read (not a stand-in) and a second proves the real
 * substitution ran (`core::skills::expand`, skills.md §6.2 -- textual, total, no template
 * language).
 */
function writeSkillFixture(dir: string): void {
  const skillDir = join(dir, ".hephaestus", "skills", "code-review");
  mkdirSync(skillDir, { recursive: true });
  const skillMd = [
    "---",
    "name: code-review",
    `description: ${SKILL_DESCRIPTION}`,
    "---",
    MARKER,
    "",
    "Review the following target: $ARGUMENTS",
    "",
  ].join("\n");
  writeFileSync(join(skillDir, "SKILL.md"), skillMd);
}

/** Submits a `/`-prefixed line reliably (this file's own header doc has the full mechanics):
 * fills the draft, then `{ Escape, Enter }` rather than a bare `Enter` -- the composer's own `/`
 * menu (`ui/Composer.tsx`) opens the instant the draft starts with `/`, and while it has a
 * selectable row, a bare Enter PICKS that row instead of submitting. Escape dismisses the menu
 * without touching the draft, so the following Enter reaches the plain-submit branch. Never used
 * for a non-`/`-prefixed line: Escape has a DIFFERENT meaning there (interrupt a running turn,
 * or clear the draft) that this helper deliberately does not handle. */
async function submitSlashCommand(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Escape");
  await composer.press("Enter");
}

test.describe("skills: a real SKILL.md, expanded and submitted, against a real daemon (Task 17)", () => {
  test("`/skill code-review src/auth.rs` expands the real body, prelude-before-reply, then `/skill nope` is refused with no turn run", async ({
    page,
  }) => {
    const workspaceDir = mkdtempSync(join(tmpdir(), "hephaestus-skills-e2e-"));
    writeSkillFixture(workspaceDir);

    const daemon = await spawnDaemon({ plan: SKILL_INVOCATION_PLAN, cwd: workspaceDir, methodLog: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      // --- The successful invocation ---------------------------------------------------------
      await submitSlashCommand(page, `/skill code-review ${ARGUMENTS_TEXT}`);

      // THE WIRE-SIDE ASSERTION (skills.md §7.1/§7.2): `turn/submit` is the ONE method this
      // invocation ever puts on the wire -- no separate `skill/invoke` (there is no such
      // method), and this daemon's `--method-log` records the method name only (never params,
      // `scripted_daemon.rs`'s own `method_log_observer`), so the params-carried-`skills`
      // claim is proven through the TRANSCRIPT below instead, per this task's own instructions.
      await expect(root).toHaveAttribute("data-turn", "idle");
      const afterFirstSubmit = readMethodLog(daemon);
      expect(afterFirstSubmit.filter((m) => m === "turn/submit")).toHaveLength(1);

      // THE PRELUDE, collapsed: `UserOrigin::Skill` projects as `origin_note` (`projection/
      // chat.ts`), never as an ordinary `user` bubble (reserved for `human`/`steer`,
      // `chat.ts`'s own `applySurface`), and renders through the dedicated, collapsed
      // `SkillOriginNote` component (`ui/Transcript.tsx`). TWO `[data-origin="skill"]` items
      // appear here, not one -- a real, verified finding, not an assumption: this is the
      // session's FIRST turn against a workspace with a non-empty skill index, so skills.md
      // §4.4's table puts BOTH the frozen `<available_skills>` CATALOG (slot M) and the
      // EXPANDED skill body (slot M+1) in the prelude, and both share `origin:
      // UserOrigin::Skill` -- `SkillOriginNote`'s own `skillNoteLabel` tells them apart by
      // their collapsed label alone (`skillNameFromWrapper` finds no `<skill name=…>` in the
      // catalog's `<available_skills>` wrapper, so it falls back to "skill catalog (…)"; the
      // expansion's label is "skill: code-review (…)"), so this spec narrows to the
      // EXPANSION specifically rather than asserting `[data-origin="skill"]` resolves to one.
      const items = page.locator('[role="listitem"]');
      const catalogItem = page.locator('[data-origin="skill"]', { hasText: "skill catalog" });
      await expect(catalogItem).toBeVisible();
      const skillItem = page.locator('[data-origin="skill"]', { hasText: "skill: code-review" });
      await expect(skillItem).toBeVisible();
      // Collapsed: the label names the skill, the wrapped body is NOT in the DOM's visible
      // text yet.
      await expect(skillItem).toContainText("skill: code-review");
      await expect(skillItem).not.toContainText(MARKER);
      await expect(skillItem).not.toContainText("<skill name=");

      // Slot ordering (skills.md §4.4): the catalog, then the skill expansion, then the
      // assistant's reply -- asserted on DOM order (each `role="listitem"` sits inside its own
      // `Transcript.tsx` keyed wrapper `<div>`, `ui/Transcript.tsx`'s own `items.map`, so the
      // ORDER of the `[role="listitem"]` locator's matches -- not a shared-parent `children`
      // index -- is the thing that actually carries transcript order here). Checked BEFORE
      // expanding: the collapsed label is present in the DOM either way, and ordering must not
      // depend on interaction.
      const assistantItem = page.locator('[data-chat-kind="assistant"]', { hasText: ASSISTANT_REPLY });
      await expect(assistantItem).toBeVisible();
      const itemMeta = await items.evaluateAll((nodes) =>
        nodes.map((n) => ({ origin: n.getAttribute("data-origin"), kind: n.getAttribute("data-chat-kind"), text: n.textContent ?? "" })),
      );
      const catalogIndex = itemMeta.findIndex((m) => m.origin === "skill" && m.text.includes("skill catalog"));
      const skillIndex = itemMeta.findIndex((m) => m.origin === "skill" && m.text.includes("skill: code-review"));
      const assistantIndex = itemMeta.findIndex((m) => m.kind === "assistant" && m.text.includes(ASSISTANT_REPLY));
      expect(catalogIndex).toBeGreaterThanOrEqual(0);
      expect(skillIndex).toBeGreaterThan(catalogIndex);
      expect(assistantIndex).toBeGreaterThan(skillIndex);

      // Now expand it: the toggle button's own `aria-label` names the same collapsed summary.
      const toggle = skillItem.getByRole("button", { name: /toggle skill: code-review/ });
      await toggle.click();
      await expect(skillItem).toContainText('<skill name="code-review" path="');
      // The real body, not a stand-in.
      await expect(skillItem).toContainText(MARKER);
      // The real, textual `$ARGUMENTS` substitution (skills.md §6.2) -- the literal argument
      // string appears where the placeholder was, not the placeholder itself.
      await expect(skillItem).toContainText(`Review the following target: ${ARGUMENTS_TEXT}`);
      await expect(skillItem).not.toContainText("$ARGUMENTS");

      const itemCountAfterFirstTurn = await items.count();

      // --- The unknown-skill refusal (skills.md §5.3 item 1: the whole submission fails,
      // BEFORE any event is appended -- "the turn does not start") -------------------------
      await submitSlashCommand(page, "/skill nope");

      // The honest error notice: `ErrorData::UnknownSkill { name: "nope", known: ["code-review"] }`
      // renders through `RpcError.message` (`crates/server/src/dispatch.rs`'s `describe`:
      // `unknown skill "nope" (known: code-review)`) -- named error, named known list, both in
      // one string, per the wire's own `message` field (never re-derived client-side from
      // `data`, which `ui/Transcript.tsx`'s `error` renderer never even inspects).
      const errorItem = page.locator('[data-chat-kind="error"]');
      await expect(errorItem).toContainText("nope");
      await expect(errorItem).toContainText("code-review");

      // NO TURN RAN: `plans/skill-invocation.json` scripts exactly ONE turn -- had a second
      // turn actually started, `QueueIngredients::build` would have popped an empty queue and
      // panicked ("QueueIngredients exhausted"), which would have shown up as a dropped
      // connection here. Asserting the connection is still healthy, that the turn slot is
      // idle, and that no new transcript item was appended is the positive proof that
      // `dispatch_submit_turn`'s "no event is appended" rule held -- stronger than counting
      // method-log lines, since `turn/submit` reaching the wire (and being REFUSED) is expected
      // and correct, not an anomaly to assert away.
      await expect(root).toHaveAttribute("data-conn", "connected");
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(items).toHaveCount(itemCountAfterFirstTurn + 1);
    } finally {
      await daemon.stop();
      rmSync(workspaceDir, { recursive: true, force: true });
    }
  });

  test("the `/` menu lists the skill with its description and a pick completes the invocation", async ({ page }) => {
    const workspaceDir = mkdtempSync(join(tmpdir(), "hephaestus-skills-e2e-menu-"));
    writeSkillFixture(workspaceDir);

    const daemon = await spawnDaemon({ plan: SKILL_INVOCATION_PLAN, cwd: workspaceDir });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      const composer = page.getByRole("textbox", { name: "message" });
      await expect(composer).toBeVisible();

      // An empty query (a bare `/`) lists every row, unfiltered (`buildSkillMenuEntries`'s own
      // "an empty query... returns every row" rule) -- the menu opens the instant the draft
      // starts with `/` (`ui/Composer.tsx`'s own `menuQueryFor`/`menuVisible`).
      await composer.fill("/");
      const menu = page.locator("[data-skill-menu]");
      await expect(menu).toBeVisible();

      // The skill row: name + its OWN frontmatter description, not a built-in's.
      const skillRow = menu.locator('[data-skill-menu-row="skill"][data-skill-menu-name="code-review"]');
      await expect(skillRow).toBeVisible();
      await expect(skillRow).toContainText("code-review");
      await expect(skillRow).toContainText(SKILL_DESCRIPTION);

      // Picking it fills the sugar form (`SkillMenu.tsx`'s own `fillTextFor`: `code-review`
      // collides with no built-in verb, so the short `/code-review ` form is used, not the
      // `/skill code-review ` escape hatch) -- a PICK only, never a submit (the human still
      // presses Enter on the filled line, skills.md §10.2's own wording).
      await skillRow.click();
      await expect(menu).toBeHidden();
      await expect(composer).toHaveValue("/code-review ");

      // Complete the submission with arguments appended to the picked sugar form.
      await submitSlashCommand(page, `/code-review ${ARGUMENTS_TEXT}`);
      await expect(root).toHaveAttribute("data-turn", "idle");

      // This session's first turn again, over a non-empty index -- the SAME catalog-plus-
      // expansion duplication Test 1's own comment documents, so this narrows to the expansion
      // specifically (`hasText: "skill: code-review"`) the identical way.
      const skillItem = page.locator('[data-origin="skill"]', { hasText: "skill: code-review" });
      await expect(skillItem).toBeVisible();
      await expect(skillItem).toContainText("skill: code-review");
      const toggle = skillItem.getByRole("button", { name: /toggle skill: code-review/ });
      await toggle.click();
      await expect(skillItem).toContainText('<skill name="code-review" path="');
      await expect(skillItem).toContainText(MARKER);
      await expect(skillItem).toContainText(`Review the following target: ${ARGUMENTS_TEXT}`);
    } finally {
      await daemon.stop();
      rmSync(workspaceDir, { recursive: true, force: true });
    }
  });
});
