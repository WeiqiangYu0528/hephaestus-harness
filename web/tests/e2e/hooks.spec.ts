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

// UNBLOCKED 2026-09-21 by concurrent-turns-plan.md Task 4c. Both flows below ran as
// `test.fixme` for exactly one day, from the Playwright triage that measured them to the Rust
// change that fixed them; their bodies and assertions are unchanged across that whole window.
//
// What was wrong: `crates/server/src/transport.rs` calls `server.enable_turn_threads()` at
// `serve`'s own entry, so EVERY serve-driven daemon -- `scripted_daemon` included -- runs its
// turns on turn-runner threads, and `Server::spawn_turn_thread` never called
// `agent.set_tool_hooks`. `core`'s `NoHooks` default applied, so no hook point fired at all: the
// 2026-09-21 run shows the `bash` call the `block` fixture should have denied resolving
// `data-tool-state="ok"` with the command's real output, and the `slow` fixture's fail-to-`Ask`
// narrowing raising no approval in 20s.
//
// The reason recorded for the gap was also false of the tree: `ServerToolHooks` holds no
// `Rc<RefCell<SessionStore>>` share and never did -- it is `Arc<HookConfig>`, a `SessionId`, a
// `String` and an `Arc<Mutex<DetachedReaper>>`, every one of them `Send`. Task 4c builds it on
// the turn thread from those same inputs, through the one `install_turn_seams` call the inline
// path also makes (`crates/server/src/dispatch.rs`), so the two paths cannot install different
// sets of seams again. `a_threaded_turn_fires_its_pre_tool_use_hook_like_an_inline_one`
// (`crates/server/src/dispatch.rs`) is the Rust-side twin of the first flow below.
test.describe("hooks: a PreToolUse Deny renders the hook row, its ⚠ reason, and still completes the turn", () => {
  test("a bash call denied by the `block` fixture hook", async ({ page }) => {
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
      await expect(card.locator('[data-action-outcome="denied"]')).toHaveText("Blocked");
      await card.getByText("Reason", { exact: true }).click();
      await expect(card.getByText("blocked by the `block` fixture hook")).toBeVisible();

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
  // Same Rust fix as flow 1 above -- see that test's own comment block.
  test("a read call narrowed to a real approval by the `slow` fixture hook, then allowed", async ({ page }) => {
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
