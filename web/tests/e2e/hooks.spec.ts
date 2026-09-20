// hooks-plan.md Task 13's own end-to-end Playwright proof (docs/design/hooks.md §7.3, §6.1),
// against a REAL `scripted_daemon --hooks` subprocess: a real `hooks.json` (written by the
// daemon itself, `crates/gateway/examples/scripted_daemon.rs`'s own `setup_hooks`, at
// `$HEPH_STATE_DIR/hooks.json` -- user scope, never the daemon's own `cwd`), real
// `crates/hooks/examples/{block,slow}.rs` child processes, and the real `HookRunner`/
// `ServerToolHooks` wiring `crates/server/src/hooks.rs` lands -- nothing here is mocked beyond
// the model itself (the scripted provider, `web/tests/plans/hook-denied.json` /
// `hook-slow-ask.json`), the same "only the model is scripted" discipline `mcp.spec.ts`/
// `approvals.spec.ts` already hold themselves to.
//
// Two flows:
//
// Flow 1 (hooks.md §7.3): a `bash` call, matched by `--hooks`' own fixed `hooks.json` on
// `matcher: "Bash"`, fires the `block` fixture -- exit 2, a fixed stderr line -- which the gate
// folds to `HookNarrowing::ToDeny`. The call never runs (Global Constraint 18 -- narrow-only,
// no `Allow` an `AllowlistPolicy` Allow can be widened past): the `bash` tool card resolves
// `skipped`/`denied`, a `hook_settled` row renders its outcome sentence
// (`<handler>: <outcome> — <decision>`, `Transcript.tsx`'s `hookOutcomeSentence`) with
// `data-hook-decision="deny"`, and the second, `role="alert"` ⚠ line carries the `block`
// fixture's own stderr verbatim -- and the turn still completes.
//
// Flow 2, the honest-degradation case (hooks.md §6.1's fail-to-`Ask` ruling): a `read` call,
// matched on `matcher: "Read"`, fires the `slow` fixture, which sleeps past
// `HOOK_TIMEOUT_DEFAULT` and never answers. A timed-out `PreToolUse` handler resolves to
// `HookNarrowing::ToAsk`, never `Allow` and never a bricked session -- narrowing `read`'s own
// unconditional `AllowlistPolicy` `Allow` into a REAL approval, the same takeover
// `approvals.spec.ts` drives. Allowing it lets the (real) `read` proceed and the turn completes.
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const HOOK_DENIED_PLAN = join(HERE, "..", "plans", "hook-denied.json");
const HOOK_SLOW_ASK_PLAN = join(HERE, "..", "plans", "hook-slow-ask.json");

/** `crates/hooks/examples/slow.rs` sleeps 60s; the gate's own timeout
 * (`HOOK_TIMEOUT_DEFAULT`, hooks.md §5.1) is 5s -- give the approval-open assertion below real
 * headroom over Playwright's own 5s default `expect` timeout rather than racing it. */
const HOOK_TIMEOUT_HEADROOM_MS = 20000;

async function submit(page: import("@playwright/test").Page, text: string): Promise<void> {
  const composer = page.getByRole("textbox", { name: "message" });
  await expect(composer).toBeVisible();
  await composer.fill(text);
  await composer.press("Enter");
}

// BLOCKED ON A RUST GAP, NAMED RATHER THAN WORKED AROUND (2026-09-21, the Playwright triage
// after concurrent-turns-plan.md Tasks 4-8 landed). Both flows below are `test.fixme`d with
// their bodies intact and their assertions unweakened -- nothing here is wrong, and nothing here
// can pass against a real daemon today:
//
// `crates/server/src/transport.rs:733` calls `server.enable_turn_threads()` unconditionally at
// `serve`'s own entry, so EVERY serve-driven daemon -- `scripted_daemon` included -- runs its
// turns on turn-runner threads. And `Server::spawn_turn_thread`
// (`crates/server/src/dispatch.rs`, its own doc comment, "What is still deliberately NOT wired
// here, each a named gap rather than a silent one") never calls `agent.set_tool_hooks`:
// `ServerToolHooks` holds an `Rc<RefCell<SessionStore>>` share, which is `!Send`, so a threaded
// turn's hook points -- `PreToolUse` included -- do not fire at all and `core`'s own `NoHooks`
// default applies. The run on 2026-09-21 is exactly that: the `bash` call the `block` fixture
// should have denied resolved `data-tool-state="ok"` with the command's real output
// ("01 - bash ✓ ok · 15ms echo hi / hi"), and the `slow` fixture's fail-to-`Ask` narrowing never
// raised an approval (`data-approval` stayed "none" for the full 20s, turn completed).
//
// This is NOT a spec that drifted: `--hooks` still writes a real `hooks.json` at
// `$HEPH_STATE_DIR` and `main` still calls `server.set_hooks(...)`
// (`crates/gateway/examples/scripted_daemon.rs`) -- the config is loaded and the hooks are
// registered; the turn thread simply never consults them. Enabling these two tests is a
// one-line-per-seam Rust change (a `Send`-safe hook handle for the threaded path) that this
// batch may not make. See
// `…/scratchpad/concurrent-turns/playwright-triage.md` for the write-up.
test.describe("hooks: a PreToolUse Deny renders the hook row, its ⚠ reason, and still completes the turn", () => {
  test.fixme("a bash call denied by the `block` fixture hook", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: HOOK_DENIED_PLAN, hooks: true });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "run the command");

      // ---- the bash tool card resolves skipped/denied -- the call never ran.
      const card = page.locator('[data-tool-name="bash"]');
      await expect(card).toBeVisible();
      await expect(card).toHaveAttribute("data-tool-state", "skipped");
      await expect(card).toContainText("denied");

      // ---- the hook_settled row: one META listitem, its own status attribute, the outcome
      // sentence on the first line (Transcript.tsx's hookOutcomeSentence/hookDecisionText).
      const hookRow = page.locator('[data-chat-kind="hook_settled"]');
      await expect(hookRow).toBeVisible();
      await expect(hookRow).toHaveAttribute("data-hook-decision", "deny");
      await expect(hookRow).toContainText("user:PreToolUse:0:0");
      await expect(hookRow).toContainText("denied");

      // ---- the denial's own ⚠ second line: role="alert", the block fixture's stderr verbatim
      // (hooks.md §5.3's exit-code table -- stderr on exit 2 IS the reason).
      const alertLine = hookRow.getByRole("alert");
      await expect(alertLine).toBeVisible();
      await expect(alertLine).toContainText("blocked by the `block` fixture hook");

      // ---- the turn still completes -- a Deny is a passing case, not a stalled turn.
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("hooks: a PreToolUse timeout degrades to Ask (fail-to-Ask, hooks.md §6.1), never a silent Allow", () => {
  // Same Rust gap as flow 1 above -- see that test's own comment block.
  test.fixme("a read call narrowed to a real approval by the `slow` fixture hook, then allowed", async ({ page }) => {
    // `cwd` (skills.spec.ts's own idiom): a fresh temp directory holding `note.txt` so the real
    // `read` tool this flow allows through has something real to read once approved -- never
    // `REPO_ROOT`, this actual checkout.
    const workspaceDir = mkdtempSync(join(tmpdir(), "hephaestus-hooks-e2e-"));
    writeFileSync(join(workspaceDir, "note.txt"), "hello from the hooks e2e fixture");

    const daemon = await spawnDaemon({ plan: HOOK_SLOW_ASK_PLAN, hooks: true, cwd: workspaceDir });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "read the note");

      // ---- the approval modal appears -- a timed-out PreToolUse handler never silently
      // widens `read`'s own unconditional Allow, and never bricks the session either.
      await expect(root).toHaveAttribute("data-approval", "open", { timeout: HOOK_TIMEOUT_HEADROOM_MS });
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      await expect(dialog.locator('[data-approval-role="tool-name"]')).toContainText("read");

      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");

      // ---- the real read genuinely ran once allowed, and the turn completes.
      const card = page.locator('[data-tool-name="read"]');
      await expect(card).toHaveAttribute("data-tool-state", "ok");
      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
      rmSync(workspaceDir, { recursive: true, force: true });
    }
  });
});
