// mcp-plan.md Task 16's own end-to-end Playwright proof (docs/design/mcp.md §11, §12's worked
// example), against a REAL `scripted_daemon --mcp` subprocess: a real `.mcp.json` (written by
// the daemon itself, `crates/gateway/examples/scripted_daemon.rs`'s own `setup_mcp`), a real
// `McpAdapter`/`PinStore` pool, and the real `crates/mcp/examples/fixture_server.rs` binary --
// nothing here is mocked beyond the model itself (the scripted provider,
// `web/tests/plans/mcp-search-then-call.json` / `mcp-dead-server.json`), the same "only the
// model is scripted" discipline `approvals.spec.ts`/`subagent.spec.ts` already hold themselves
// to.
//
// Flow 1 (the worked example, mcp.md §12): submit -> `mcp_search` tool card -> approval modal
// naming the SERVER DEFINITION (`"MCP server \"fixture\": ..."` -- `crate::mcp_pins::PinStore::
// describe`'s own two-row table, mcp.md §6.2) -> allow -> a real result on screen -> `mcp_call`
// tool card -> approval modal naming the CALL (`"MCP tool \"echo\" on server \"fixture\": ..."`)
// -> allow -> a real result on screen, echoed back by the real fixture process.
//
// Flow 2: a configured-but-dead server ("dead", a command that cannot exist) is named, with its
// own reason, in an UNSCOPED `mcp_search`'s result -- alongside "fixture", which is still
// reported honestly -- and the turn completes normally rather than stalling.
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { daemonUrl, expect, spawnDaemon, test } from "../harness";

const HERE = fileURLToPath(new URL(".", import.meta.url));
const MCP_SEARCH_THEN_CALL_PLAN = join(HERE, "..", "plans", "mcp-search-then-call.json");
const MCP_DEAD_SERVER_PLAN = join(HERE, "..", "plans", "mcp-dead-server.json");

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
// `serve`'s own entry, so every serve-driven daemon threads its turns, and
// `Server::spawn_turn_thread` never called `agent.set_mcp` -- nor applied the `PinningPolicy`
// wrap the inline path applies. On 2026-09-21 that showed as the first approval's policy line
// reading "no MCP approvals store is wired for this session" (`crates/core/src/policy.rs`)
// instead of the `PinStore::describe` server definition, and the dead-server flow's `mcp_search`
// answering "No MCP servers are configured. See .mcp.json." against a daemon whose `--mcp` had
// written a real `.mcp.json` with both servers.
//
// The recorded reason -- "`ObservingMcp`'s recorder borrows `&dyn McpOperations` for a single
// stack frame, so wiring MCP for a threaded turn would need a `Send`-safe recorder" -- had the
// boundary in the wrong place: the `Arc<dyn McpOperations>` crosses the thread, and the recorder
// is built on the far side from it, where its borrow never leaves the turn thread's own stack.
// Task 4c does exactly that, and the pin wrap is now one shared `wrap_mcp_policy` call both
// paths make (`crates/server/src/dispatch.rs`).
// `a_threaded_turn_observes_its_mcp_servers_like_an_inline_one` is the Rust-side twin.
test.describe("mcp: the worked example end to end, against a real daemon and a real fixture server (Task 16)", () => {
  test("mcp_search then mcp_call: two approvals, two real results, the SERVER DEFINITION then the CALL", async ({
    page,
  }) => {
    // `workspace: "plain"` -- a fresh, disposable temp directory, never `REPO_ROOT` (this actual
    // monorepo checkout): `--mcp` writes a real `.mcp.json` into the daemon's own `cwd`, and that
    // file must never land inside this checkout itself.
    const daemon = await spawnDaemon({ plan: MCP_SEARCH_THEN_CALL_PLAN, mcp: true, workspace: "plain" });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "search the fixture server and call echo");

      // ---- mcp_search's tool card appears, and the FIRST approval names the SERVER DEFINITION.
      const searchCard = page.locator('[data-tool-name="mcp_search"]').first();
      await expect(searchCard).toBeVisible();

      await expect(root).toHaveAttribute("data-approval", "open");
      const dialog = page.getByRole("dialog", { name: "approval required" });
      await expect(dialog).toBeVisible();
      await expect(dialog.locator('[data-approval-role="tool-name"]')).toContainText("mcp_search");
      const firstSummary = dialog.locator('[data-approval-role="policy"]');
      // The SERVER DEFINITION -- mcp.md §6.2's row for `mcp_search`'s own `Ask`, never the call
      // shape the second approval below carries.
      await expect(firstSummary).toContainText('MCP server "fixture"');
      await expect(firstSummary).not.toContainText("MCP tool");

      await page.getByRole("button", { name: /allow once/ }).click();

      // NOT a `data-approval === "none"` check here: the model's next step (`mcp_call`) asks
      // for approval again immediately, on the SAME turn, with no client-observable gap
      // guaranteed between the two -- `data-approval` can flip open -> none -> open faster than
      // a poll would ever reliably catch the middle "none". Waiting for the SECOND dialog's own
      // tool-name to change is the real, unambiguous signal that the first call has already
      // resolved (the server only asks about `mcp_call` after `mcp_search`'s own `ToolResult`
      // landed) -- and it is what mcp.md's own worked example (§12) calls the point that matters.
      const dialogToolName = dialog.locator('[data-approval-role="tool-name"]');
      await expect(dialogToolName).toContainText("mcp_call");

      // ---- a real result on screen: the fixture's own `echo` tool, matched and named --
      // `crates/tools/src/tools/mcp_search.rs`'s own renderer. (Web-client-plan.md's 3-line tool
      // card preview, `web/src/projection/tools.ts::PREVIEW_LINES`, caps what is visible here --
      // this assertion targets only what that cap guarantees survives.)
      await expect(searchCard).toHaveAttribute("data-tool-state", "ok");
      await expect(searchCard).toContainText("fixture");
      await expect(searchCard).toContainText("echo");

      // ---- mcp_call's tool card appears, and the SECOND approval names the CALL, not the
      // server definition again.
      const callCard = page.locator('[data-tool-name="mcp_call"]').first();
      await expect(callCard).toBeVisible();

      await expect(root).toHaveAttribute("data-approval", "open");
      await expect(dialog).toBeVisible();
      const secondSummary = dialog.locator('[data-approval-role="policy"]');
      // The CALL -- mcp.md §6.2's row for `mcp_call`'s own `Ask`: names the TOOL on the server,
      // not merely the server's own definition.
      await expect(secondSummary).toContainText('MCP tool "echo" on server "fixture"');

      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");

      // ---- a real result on screen: the fixture's own `echo` tool genuinely ran and returned
      // the exact text this plan sent it -- not a scripted stand-in.
      await expect(callCard).toHaveAttribute("data-tool-state", "ok");
      await expect(callCard).toContainText("hello from playwright");

      await expect(root).toHaveAttribute("data-turn", "idle");
    } finally {
      await daemon.stop();
    }
  });
});

test.describe("mcp: a configured-but-dead server is named honestly, and the turn still completes", () => {
  // Same Rust fix as flow 1 above -- see that test's own comment block.
  test("mcp_search's result names the dead server and its reason, alongside the live one", async ({ page }) => {
    const daemon = await spawnDaemon({ plan: MCP_DEAD_SERVER_PLAN, mcp: true, workspace: "plain" });
    try {
      await page.goto(daemonUrl(daemon));
      const root = page.locator("[data-conn]");
      await expect(root).toHaveAttribute("data-conn", "connected");

      await submit(page, "check every configured server");

      // Unscoped mcp_search always Asks (`AllowlistPolicy::decide_mcp_search`'s own ruling: "this
      // policy cannot confirm every [configured server] is pinned") -- one approval, covering
      // both servers at once.
      await expect(root).toHaveAttribute("data-approval", "open");
      await page.getByRole("button", { name: /allow once/ }).click();
      await expect(root).toHaveAttribute("data-approval", "none");

      const searchCard = page.locator('[data-tool-name="mcp_search"]').first();
      await expect(searchCard).toHaveAttribute("data-tool-state", "ok");

      // The dead server is named, with its own status word and reason -- never silently dropped,
      // never a stalled turn.
      await expect(searchCard).toContainText("dead");
      await expect(searchCard).toContainText("unreachable");
      // The live server is STILL reported honestly alongside it, in the same footer.
      await expect(searchCard).toContainText("fixture");
      await expect(searchCard).toContainText("ready");

      // The turn completed normally -- a dead server is a passing case, not a paragraph (mcp.md
      // §11's own words), and the model's own acknowledgement made it into the transcript.
      await expect(root).toHaveAttribute("data-turn", "idle");
      await expect(
        page.locator('[data-chat-kind="assistant"]', { hasText: "one server is down" }),
      ).toBeVisible();
    } finally {
      await daemon.stop();
    }
  });
});
